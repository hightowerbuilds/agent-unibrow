//! Raw-HTTP client for `POST /v1/messages` with streaming.
//!
//! Rust has no official Anthropic SDK, so this speaks the wire format
//! directly. Content blocks are rebuilt from stream events exactly as the
//! server sent them (including thinking signatures) because the history is
//! echoed back unchanged on the next request.

use crate::sse::SseDecoder;
use futures::StreamExt;
use serde_json::{Map, Value, json};
use std::time::Duration;

pub(crate) const API_URL: &str = "https://api.anthropic.com/v1/messages";
pub(crate) const API_VERSION: &str = "2023-06-01";
/// Server-side refusal fallback (scalar `"default"` form) and progress-note
/// summaries for thinking blocks.
pub(crate) const BETAS: &str = "server-side-fallback-2026-07-01,thinking-display-updates-2026-08-18";

#[derive(Clone, Debug)]
pub struct ModelConfig {
    pub model: String,
    pub effort: String,
    pub max_tokens: u32,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self { model: "claude-opus-5-5".into(), effort: "high".into(), max_tokens: 64_000 }
    }
}

/// A completed assistant message.
#[derive(Debug)]
pub(crate) struct Completed {
    pub content: Vec<Value>,
    pub stop_reason: Option<String>,
    pub stop_details: Option<Value>,
    pub model: Option<String>,
    pub usage: Value,
}

/// Things worth showing while the stream is still open.
pub enum Live<'a> {
    Text(&'a str),
    /// A progress note (non-empty thinking text under `display: "updates"`).
    Note(String),
}

#[derive(Debug)]
pub(crate) enum ApiError {
    /// Retrying won't help (bad request, auth, permission).
    Fatal(String),
    /// Rate limit, overload, server error, or network failure.
    Retryable(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Fatal(m) | ApiError::Retryable(m) => f.write_str(m),
        }
    }
}

pub struct Client {
    http: reqwest::Client,
    api_key: String,
    pub config: ModelConfig,
}

impl Client {
    pub fn new(api_key: String, config: ModelConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            // Long agentic turns can run for minutes; the stream keeps the
            // connection busy, so only guard against a dead socket.
            .read_timeout(Duration::from_secs(300))
            .build()
            .expect("http client");
        Self { http, api_key, config }
    }

    fn body(&self, system: &str, tools: &[Value], messages: &[Value]) -> Value {
        json!({
            "model": self.config.model,
            "max_tokens": self.config.max_tokens,
            "stream": true,
            "system": system,
            "thinking": {"type": "adaptive", "display": "updates"},
            "output_config": {"effort": self.config.effort},
            "fallbacks": "default",
            "cache_control": {"type": "ephemeral"},
            "tools": tools,
            "messages": messages,
        })
    }

    /// Sends one request, retrying transient failures before or during the
    /// stream (see [`after_failure`]).
    pub async fn stream(
        &self,
        system: &str,
        tools: &[Value],
        messages: &[Value],
        mut on_live: impl FnMut(Live<'_>),
    ) -> Result<Completed, ApiError> {
        let body = self.body(system, tools, messages);
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            // What this attempt has put on screen.
            let mut shown = false;
            let mut text_shown = false;
            let result = match self.open(&body).await {
                Ok(response) => {
                    let mut live = |l: Live<'_>| {
                        shown = true;
                        text_shown |= matches!(l, Live::Text(t) if !t.is_empty());
                        on_live(l);
                    };
                    read_stream(response, &mut live).await
                }
                Err(e) => Err(e),
            };
            let error = match result {
                Ok(done) => return Ok(done),
                Err(e) => e,
            };
            match after_failure(error, attempt, text_shown) {
                Next::Retry(wait, m) => {
                    eprintln!("agent-core: retrying in {wait:?} after: {m}");
                    if shown {
                        // Progress notes from this attempt will show again.
                        on_live(Live::Note(format!("Retrying after an error: {m}")));
                    }
                    tokio::time::sleep(wait).await;
                }
                Next::GiveUp(e) => return Err(e),
            }
        }
    }

    async fn open(&self, body: &Value) -> Result<reqwest::Response, ApiError> {
        let resp = self
            .http
            .post(API_URL)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .header("anthropic-beta", BETAS)
            .header("content-type", "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| ApiError::Retryable(format!("network error: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        // Upstream error bodies sometimes quote submitted messages.
        let msg = format!("The provider rejected this request (HTTP {status}).");
        if status.as_u16() == 429 || status.as_u16() == 529 || status.is_server_error() {
            Err(ApiError::Retryable(msg))
        } else {
            Err(ApiError::Fatal(msg))
        }
    }
}

/// Tries per request, counting the first.
const MAX_ATTEMPTS: u32 = 4;

/// What to do after an attempt failed.
#[derive(Debug)]
enum Next {
    /// Wait this long, then send the request again. Carries the error.
    Retry(Duration, String),
    GiveUp(ApiError),
}

/// Retries a transient error, whether the request failed to open or the
/// stream broke afterwards, with exponential backoff. Not once reply text
/// has reached the screen, though: a retry would show it twice. The final
/// error says whether retries were made.
fn after_failure(error: ApiError, attempt: u32, text_shown: bool) -> Next {
    match error {
        ApiError::Retryable(m) if text_shown => {
            Next::GiveUp(ApiError::Retryable(format!("{m} (the reply broke off partway, so it wasn't retried)")))
        }
        ApiError::Retryable(m) if attempt < MAX_ATTEMPTS => {
            Next::Retry(Duration::from_millis(1000 * 2u64.pow(attempt - 1)), m)
        }
        ApiError::Retryable(m) if attempt > 1 => {
            Next::GiveUp(ApiError::Retryable(format!("{m} (gave up after {attempt} tries)")))
        }
        e => Next::GiveUp(e),
    }
}

async fn read_stream(
    response: reqwest::Response,
    on_live: &mut impl FnMut(Live<'_>),
) -> Result<Completed, ApiError> {
    let mut decoder = SseDecoder::default();
    let mut blocks: Vec<Value> = Vec::new();
    // Accumulated `input_json_delta` fragments, per block index.
    let mut partial_json: Vec<Option<String>> = Vec::new();
    let mut stop_reason = None;
    let mut stop_details = None;
    let mut model = None;
    let mut usage = Value::Object(Map::new());
    let mut finished = false;

    let mut bytes = response.bytes_stream();
    while let Some(chunk) = bytes.next().await {
        let chunk = chunk.map_err(|e| ApiError::Retryable(format!("stream interrupted: {e}")))?;
        for ev in decoder.push(&chunk) {
            if ev.data.is_empty() {
                continue;
            }
            let data: Value = serde_json::from_str(&ev.data)
                .map_err(|e| ApiError::Fatal(format!("bad event JSON ({e}): {}", ev.data)))?;
            match data["type"].as_str().unwrap_or(&ev.event) {
                "message_start" => {
                    model = data["message"]["model"].as_str().map(str::to_string);
                    merge(&mut usage, &data["message"]["usage"]);
                }
                "content_block_start" => {
                    let index = data["index"].as_u64().unwrap_or(0) as usize;
                    let block = data["content_block"].clone();
                    if blocks.len() <= index {
                        blocks.resize(index + 1, Value::Null);
                        partial_json.resize(index + 1, None);
                    }
                    blocks[index] = block;
                }
                "content_block_delta" => {
                    let index = data["index"].as_u64().unwrap_or(0) as usize;
                    let Some(block) = blocks.get_mut(index) else { continue };
                    let delta = &data["delta"];
                    match delta["type"].as_str() {
                        Some("text_delta") => {
                            let t = delta["text"].as_str().unwrap_or("");
                            append(block, "text", t);
                            on_live(Live::Text(t));
                        }
                        Some("thinking_delta") => append(block, "thinking", delta["thinking"].as_str().unwrap_or("")),
                        Some("signature_delta") => block["signature"] = delta["signature"].clone(),
                        Some("input_json_delta") => partial_json[index]
                            .get_or_insert_with(String::new)
                            .push_str(delta["partial_json"].as_str().unwrap_or("")),
                        Some("citations_delta") => {
                            if !block["citations"].is_array() {
                                block["citations"] = json!([]);
                            }
                            if let Some(a) = block["citations"].as_array_mut() {
                                a.push(delta["citation"].clone());
                            }
                        }
                        _ => {}
                    }
                }
                "content_block_stop" => {
                    let index = data["index"].as_u64().unwrap_or(0) as usize;
                    let Some(block) = blocks.get_mut(index) else { continue };
                    if let Some(raw) = partial_json.get_mut(index).and_then(Option::take) {
                        // Strict parse. A failure is recorded on the block so
                        // the loop can answer with an INVALID_JSON error.
                        match serde_json::from_str::<Value>(if raw.trim().is_empty() { "{}" } else { &raw }) {
                            Ok(v) => block["input"] = v,
                            Err(_) => {
                                block["input"] = json!({});
                                block["__invalid_json"] = Value::String(raw);
                            }
                        }
                    }
                    if block["type"] == "thinking"
                        && let Some(t) = block["thinking"].as_str().filter(|t| !t.trim().is_empty())
                    {
                        on_live(Live::Note(t.trim().to_string()));
                    }
                }
                "message_delta" => {
                    if let Some(r) = data["delta"]["stop_reason"].as_str() {
                        stop_reason = Some(r.to_string());
                    }
                    if !data["delta"]["stop_details"].is_null() {
                        stop_details = Some(data["delta"]["stop_details"].clone());
                    }
                    merge(&mut usage, &data["usage"]);
                }
                "message_stop" => finished = true,
                "error" => {
                    let kind = data["error"]["type"].as_str().unwrap_or("");
                    let msg = "The provider stopped the stream.".to_owned();
                    return Err(if kind == "overloaded_error" || kind == "api_error" {
                        ApiError::Retryable(msg)
                    } else {
                        ApiError::Fatal(msg)
                    });
                }
                _ => {} // ping and anything new
            }
        }
    }
    if !finished {
        return Err(ApiError::Retryable("stream ended before message_stop".into()));
    }
    blocks.retain(|b| !b.is_null());
    Ok(Completed { content: blocks, stop_reason, stop_details, model, usage })
}

/// Adds a streamed fragment to a block's text in place. A long reply
/// arrives as thousands of fragments, so it must not be copied for each.
fn append(block: &mut Value, field: &str, s: &str) {
    match &mut block[field] {
        Value::String(text) => text.push_str(s),
        other => *other = Value::String(s.to_string()),
    }
}

fn merge(into: &mut Value, from: &Value) {
    if let (Some(a), Some(b)) = (into.as_object_mut(), from.as_object()) {
        for (k, v) in b {
            if !v.is_null() {
                a.insert(k.clone(), v.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments_are_added_to_a_block_in_order() {
        let mut block = json!({"type": "text", "text": ""});
        for part in ["Hel", "lo", ", world"] {
            append(&mut block, "text", part);
        }
        assert_eq!(block["text"], "Hello, world");
        // A block that arrived without the field gains it.
        let mut thinking = json!({"type": "thinking"});
        append(&mut thinking, "thinking", "first");
        append(&mut thinking, "thinking", " second");
        assert_eq!(thinking["thinking"], "first second");
    }

    fn overloaded() -> ApiError {
        ApiError::Retryable("stream error (overloaded_error): Overloaded".into())
    }

    #[test]
    fn retries_a_mid_stream_error_before_any_text() {
        for attempt in 1..MAX_ATTEMPTS {
            match after_failure(overloaded(), attempt, false) {
                Next::Retry(wait, _) => assert_eq!(wait, Duration::from_millis(1000 << (attempt - 1))),
                other => panic!("attempt {attempt}: {other:?}"),
            }
        }
    }

    #[test]
    fn gives_up_after_the_last_try_and_says_so() {
        let Next::GiveUp(ApiError::Retryable(m)) = after_failure(overloaded(), MAX_ATTEMPTS, false) else {
            panic!("expected to give up");
        };
        assert!(m.ends_with(&format!("(gave up after {MAX_ATTEMPTS} tries)")), "{m}");
    }

    #[test]
    fn no_retry_once_text_is_on_screen() {
        let Next::GiveUp(ApiError::Retryable(m)) = after_failure(overloaded(), 1, true) else {
            panic!("expected to give up");
        };
        assert!(m.contains("wasn't retried"), "{m}");
        assert!(!m.contains("gave up after"), "{m}");
    }

    #[test]
    fn fatal_errors_pass_through() {
        let Next::GiveUp(ApiError::Fatal(m)) = after_failure(ApiError::Fatal("API 400: bad".into()), 1, false) else {
            panic!("expected a fatal error");
        };
        assert_eq!(m, "API 400: bad");
    }
}
