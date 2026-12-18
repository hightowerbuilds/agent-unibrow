//! Jev, TypeSafe's decision model (roadmap 8.3), as the playbook
//! [`Decider`]: closed questions during replays ("which search result
//! matches?") get a typed answer with a probability in a fraction of a
//! second, instead of a word match.
//!
//! Jev reads a few tens of thousands of tokens. A longer request (a whole
//! long page) isn't sent: [`AskError::TooLong`] says so, and the caller
//! hands the work to the agent.
//!
//! The key comes from `JEV_API_KEY` or the keyring (service
//! `agent-unibrow-models`, account `jev`). Without one, or if Jev can't be
//! reached, decisions fall back to [`WordMatch`].

use crate::tools::{Decider, Decision, WordMatch};
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const KEYRING_SERVICE: &str = "agent-unibrow-models";
pub(crate) const KEYRING_ACCOUNT: &str = "jev";
/// How decisions are attributed in notes and the trace.
pub const NAME: &str = "Jev";
/// The model requested.
pub const MODEL: &str = "jev-latest";
/// Takes `/v1/systemone` requests: a state and named choice / noul / score
/// questions.
const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
const ENV_VAR: &str = "JEV_API_KEY";
/// The largest request sent, in estimated tokens. Jev took 18.6K tokens
/// and refused 55K.
const MAX_TOKENS: usize = 24_000;
const TIMEOUT: Duration = Duration::from_secs(8);
/// Jev allows 255 options; one is kept for "none of these".
const MAX_OPTIONS: usize = 254;
/// Below this confidence Jev's pick isn't taken.
const MIN_CONFIDENCE: f32 = 0.5;
const NONE: &str = "none";

/// Why a request got no answer.
#[derive(Debug, PartialEq)]
pub(crate) enum AskError {
    /// Over Jev's window: by the app's estimate (so never sent), or
    /// refused by Jev for its length.
    TooLong,
    Failed(String),
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::TooLong => write!(f, "too long for {NAME}"),
            AskError::Failed(e) => f.write_str(e),
        }
    }
}

/// A rough token count for a request: about four characters a token, which
/// overcounts English text a little.
fn estimate_tokens(state: &Value, questions: &Value) -> usize {
    let len = |v: &Value| match v {
        Value::String(s) => s.len(),
        v => v.to_string().len(),
    };
    (len(state) + len(questions)) / 4 + 50
}

/// The Jev key, if one is set.
pub fn api_key() -> Option<String> {
    if let Ok(k) = std::env::var(ENV_VAR) && !k.trim().is_empty() {
        return Some(k.trim().to_string());
    }
    if let Some(k) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT).ok().and_then(|e| e.get_password().ok()) {
        return Some(k);
    }
    // Stored with `secret-tool store … service agent-unibrow-models account jev`.
    let out = std::process::Command::new("secret-tool")
        .args(["lookup", "service", KEYRING_SERVICE, "account", KEYRING_ACCOUNT])
        .output()
        .ok()?;
    let k = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!k.is_empty()).then_some(k)
}

/// Jev when a key is set and this isn't an isolated test
/// instance, otherwise the word match.
pub(crate) fn decider() -> Box<dyn Decider> {
    match Jev::from_saved_key() {
        Some(jev) => Box::new(jev),
        None => Box::new(WordMatch),
    }
}

/// A connection to Jev. Clones share the usage counts.
#[derive(Clone)]
pub struct Jev {
    key: String,
    http: reqwest::Client,
    fixture_port: Option<u16>,
    usage: Arc<Usage>,
}

/// Calls made and tokens used, for "answered by Jev" notes.
#[derive(Default)]
pub(crate) struct Usage {
    pub calls: AtomicU64,
    pub input_tokens: AtomicU64,
    attempts: AtomicU64,
    reported_input: AtomicU64,
    reported_output: AtomicU64,
    output: AtomicU64,
}

#[derive(Default)]
pub struct Counts {
    pub attempts: u64,
    pub failed: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,

}

impl Jev {
    pub fn new(key: String) -> Self {
        let http = reqwest::Client::builder().build().expect("http client");
        Self { key, http, fixture_port: None, usage: Arc::new(Usage::default()) }
    }

    /// The isolated browser eval uses the regular transport with a
    /// placeholder credential. Never redirect a client with a real key.
    pub fn local_fixture(port: u16) -> Self {
        let mut client = Self::new("fixture".into());
        client.fixture_port = Some(port);
        client
    }

    /// Jev with the saved key, if there is one. Isolated test instances
    /// only use it when `UNIBROW_ALLOW_JEV=1`.
    pub fn from_saved_key() -> Option<Self> {
        let test_instance = router::instance::test() && std::env::var("UNIBROW_ALLOW_JEV").as_deref() != Ok("1");
        if test_instance {
            return None;
        }
        api_key().map(Self::new)
    }

    /// Decisions made.
    pub fn calls(&self) -> u64 {
        self.usage.calls.load(Ordering::Relaxed)
    }

    pub fn counts(&self) -> Counts {
        let u = &self.usage;
        let attempts = u.attempts.load(Ordering::Relaxed);
        Counts {
            attempts,
            failed: attempts.saturating_sub(self.calls()),
            input: (attempts == u.reported_input.load(Ordering::Relaxed)).then(|| self.input_tokens()),
            output: (attempts == u.reported_output.load(Ordering::Relaxed)).then(|| u.output.load(Ordering::Relaxed)),
        }
    }

    pub fn input_tokens(&self) -> u64 {
        self.usage.input_tokens.load(Ordering::Relaxed)
    }

    /// Asks `questions` (name → question) about `state`; returns the answers
    /// by name.
    pub async fn ask(&self, state: Value, questions: Value) -> Result<Value, String> {
        self.try_ask(state, questions).await.map_err(|e| e.to_string())
    }

    /// Like [`Self::ask`], and keeps "too long" apart from other failures.
    /// A request over the window is never sent.
    pub(crate) async fn try_ask(&self, state: Value, questions: Value) -> Result<Value, AskError> {
        if estimate_tokens(&state, &questions) > MAX_TOKENS {
            return Err(AskError::TooLong);
        }
        self.send(&state, &questions).await
    }

    async fn send(&self, state: &Value, questions: &Value) -> Result<Value, AskError> {
        let failed = |e: reqwest::Error| AskError::Failed(format!("{NAME}: {e}"));
        let mut body = json!({"model": MODEL, "state": state, "questions": questions});
        router::privacy::scrub(&mut body);
        let endpoint = self.fixture_port.map(|p| format!("http://127.0.0.1:{p}/v1/systemone"));
        let mut tries = 0;
        loop {
            tries += 1;
            self.usage.attempts.fetch_add(1, Ordering::Relaxed);
            let resp = self
                .http
                .post(endpoint.as_deref().unwrap_or(ENDPOINT))
                .bearer_auth(&self.key)
                .timeout(TIMEOUT)
                .json(&body)
                .send()
                .await
                .map_err(failed)?;
            let status = resp.status();
            // Busy: back off and try again.
            if (status.as_u16() == 429 || status.as_u16() == 529 || status.as_u16() == 503) && tries < 3 {
                tokio::time::sleep(Duration::from_millis(400 * tries)).await;
                continue;
            }
            let v: Value = resp.json().await.map_err(failed)?;
            if !status.is_success() {
                // The estimate is rough: Jev can still refuse for length.
                if v.to_string().contains("max_tokens_exceeded") {
                    return Err(AskError::TooLong);
                }
                return Err(AskError::Failed(format!("{NAME}: HTTP {status} (request failed)")));
            }
            self.usage.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(n) = v["usage"]["input_tokens"].as_u64() {
                self.usage.input_tokens.fetch_add(n, Ordering::Relaxed);
                self.usage.reported_input.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                self.usage.output.fetch_add(n, Ordering::Relaxed);
                self.usage.reported_output.fetch_add(1, Ordering::Relaxed);
            }
            return Ok(v["answers"].clone());
        }
    }

    /// Which of `options` fits `instructions`, given `state`? `None` when
    /// none does (or Jev isn't sure). Returns the index and its probability.
    pub(crate) async fn choose_one(&self, state: &str, instructions: &str, options: &[String]) -> Result<Option<(usize, f32)>, String> {
        self.choose_among(state, instructions, options, true).await
    }

    /// The best of `options`, with no "none of these" (for ranking
    /// candidates that are all plausible).
    pub(crate) async fn choose_best(&self, state: &str, instructions: &str, options: &[String]) -> Result<Option<(usize, f32)>, String> {
        if options.len() == 1 {
            return Ok(Some((0, 1.0)));
        }
        self.choose_among(state, instructions, options, false).await
    }

    /// Like [`Self::choose_one`], but says what Jev picked even when it
    /// isn't sure: `(Some(index), probability)`, or `(None, probability)`
    /// when it picked "none of these".
    pub async fn pick(&self, state: &str, instructions: &str, options: &[String]) -> Result<(Option<usize>, f32), String> {
        if options.is_empty() {
            return Ok((None, 1.0));
        }
        let mut criteria = Map::new();
        for (i, o) in options.iter().take(MAX_OPTIONS).enumerate() {
            criteria.insert(i.to_string(), Value::String(o.chars().take(300).collect()));
        }
        criteria.insert(NONE.into(), Value::String("None of these".into()));
        let a = self
            .ask(json!(state), json!({"pick": {"type": "choice", "instructions": instructions, "criteria": criteria}}))
            .await?;
        let choice = a["pick"]["choice"].as_str().ok_or_else(|| format!("unexpected answer: {a}"))?;
        let p = a["pick"]["probabilities"][choice].as_f64().unwrap_or(0.0) as f32;
        Ok((choice.parse::<usize>().ok().filter(|i| *i < options.len()), p))
    }

    async fn choose_among(&self, state: &str, instructions: &str, options: &[String], none: bool) -> Result<Option<(usize, f32)>, String> {
        if options.is_empty() {
            return Ok(None);
        }
        let mut criteria = Map::new();
        for (i, o) in options.iter().take(MAX_OPTIONS).enumerate() {
            criteria.insert(i.to_string(), Value::String(o.chars().take(300).collect()));
        }
        if none {
            criteria.insert(NONE.into(), Value::String("None of these".into()));
        }
        let answers = self
            .ask(json!(state), json!({"pick": {"type": "choice", "instructions": instructions, "criteria": criteria}}))
            .await?;
        let resp = json!({"answers": answers});
        let floor = if none { MIN_CONFIDENCE } else { 0.0 };
        Ok(answer_above(&resp, options.len().min(MAX_OPTIONS), floor)?.map(|d| (d.index, d.confidence)))
    }

    /// The probability Jev gives that `instructions` (a yes/no question) is
    /// true of `state`.
    pub async fn yes(&self, state: &str, instructions: &str) -> Result<f32, String> {
        let answers = self.ask(json!(state), json!({"q": {"type": "noul", "instructions": instructions}})).await?;
        answers["q"]["noul"].as_f64().map(|p| p as f32).ok_or_else(|| format!("unexpected answer: {answers}"))
    }
}

/// The request for "which of `options` is `wanted`?".
fn request(question: &str, wanted: &str, options: &[String]) -> Value {
    let mut criteria = Map::new();
    for (i, o) in options.iter().take(MAX_OPTIONS).enumerate() {
        criteria.insert(i.to_string(), Value::String(o.clone()));
    }
    criteria.insert(NONE.into(), Value::String("None of these is a good match".into()));
    json!({
        "state": format!("On a web page, looking for: {wanted}"),
        "questions": {
            "pick": {
                "type": "choice",
                "instructions": format!("{question} The one that is (or best matches) “{wanted}”."),
                "criteria": criteria,
            }
        }
    })
}

/// Jev's answer as a decision: `Ok(None)` when it says none match or isn't
/// sure enough.
fn answer(resp: &Value, options: usize) -> Result<Option<Decision>, String> {
    answer_above(resp, options, MIN_CONFIDENCE)
}

fn confidence(pick: &Value, choice: &str) -> f32 {
    pick["probabilities"][choice].as_f64().or(pick["confidence"].as_f64()).unwrap_or(0.0) as f32
}

fn replay_answer(resp: &Value, options: usize, fallback: Option<&Decision>) -> Result<Option<Decision>, String> {
    let pick = &resp["answers"]["pick"];
    if pick["choice"] == NONE && confidence(pick, NONE) >= MIN_CONFIDENCE {
        return Ok(None);
    }
    Ok(answer(resp, options)?.or_else(|| fallback.cloned()))
}

fn answer_above(resp: &Value, options: usize, floor: f32) -> Result<Option<Decision>, String> {
    let a = &resp["answers"]["pick"];
    let choice = a["choice"].as_str().ok_or_else(|| format!("unexpected answer: {resp}"))?;
    // The pick's probability; Jev's own `confidence` runs low whenever
    // "none" is a close second, even for a clear pick.
    let confidence = confidence(a, choice);
    if choice == NONE || confidence < floor {
        return Ok(None);
    }
    let index: usize = choice.parse().map_err(|_| format!("unknown option {choice}"))?;
    if index >= options {
        return Err(format!("option {index} out of range"));
    }
    let model = resp["model"].as_str().unwrap_or(MODEL);
    Ok(Some(Decision { index, confidence, by: format!("{NAME} ({model})") }))
}

impl Decider for Jev {
    fn choose(&self, question: &str, wanted: &str, options: &[String]) -> BoxFuture<'static, Option<Decision>> {
        let fallback = WordMatch.choose(question, wanted, options);
        if options.is_empty() || wanted.trim().is_empty() {
            return fallback;
        }
        let body = request(question, wanted, options);
        let (jev, n) = (self.clone(), options.len().min(MAX_OPTIONS));
        Box::pin(async move {
            let fallback = fallback.await;
            let asked = async {
                let answers = jev.ask(body["state"].clone(), body["questions"].clone()).await?;
                replay_answer(&json!({"answers": answers, "model": MODEL}), n, fallback.as_ref())
            };
            match asked.await {
                Ok(d) => d,
                // Unreachable: the word match decides instead.
                Err(e) => fallback.map(|d| Decision { by: format!("{} (decision model unavailable: {e})", d.by), ..d }),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_a_closed_question_with_a_way_out() {
        let r = request("Which search result matches?", "bone jazz nut", &["TUSQ nut".into(), "Bone nut".into()]);
        let c = &r["questions"]["pick"]["criteria"];
        assert_eq!(c["0"], "TUSQ nut");
        assert_eq!(c["1"], "Bone nut");
        assert!(c[NONE].is_string());
        assert_eq!(r["questions"]["pick"]["type"], "choice");
    }

    #[test]
    fn reads_answers() {
        let v = json!({"model": "jev-1.13.0", "answers": {"pick": {"type": "choice", "choice": "1", "confidence": 0.97}}});
        let d = answer(&v, 2).unwrap().unwrap();
        assert_eq!((d.index, d.by.as_str()), (1, "Jev (jev-1.13.0)"));
        let none = json!({"answers": {"pick": {"choice": "none", "confidence": 0.99}}});
        assert!(answer(&none, 2).unwrap().is_none());
        let unsure = json!({"answers": {"pick": {"choice": "0", "confidence": 0.3}}});
        assert!(answer(&unsure, 2).unwrap().is_none());
        let word_match = Decision { index: 1, confidence: 1.0, by: "word match".into() };
        assert_eq!(replay_answer(&unsure, 2, Some(&word_match)).unwrap().unwrap().index, 1);
        assert!(replay_answer(&none, 2, Some(&word_match)).unwrap().is_none());
        assert!(answer(&json!({"answers": {"pick": {"choice": "7", "confidence": 1.0}}}), 2).is_err());
    }

    #[test]
    fn long_requests_are_not_sent() {
        let long = json!("word ".repeat(40_000));
        assert!(estimate_tokens(&long, &json!({})) > MAX_TOKENS);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let jev = Jev::new("j".into());
        assert_eq!(rt.block_on(jev.try_ask(long.clone(), json!({}))), Err(AskError::TooLong));
        assert_eq!(rt.block_on(jev.ask(long, json!({}))).unwrap_err(), "too long for Jev");
        assert_eq!(jev.counts().attempts, 0, "nothing reached the network");
    }

    /// Calls the real Jev; run with `cargo test -p rail-browser jev_live -- --ignored`.
    #[test]
    #[ignore]
    fn jev_live() {
        let key = api_key().expect("a Jev key in the keyring");
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let options = vec!["Fender Jazz Bass nut, bone".to_string(), "TUSQ XL jazz bass nut".into(), "Guitar strap".into()];
        let d = rt.block_on(Jev::new(key).choose("Which search result matches?", "tusq jazz bass nut", &options));
        let d = d.expect("a pick");
        assert_eq!(d.index, 1);
        assert!(d.by.starts_with("Jev"), "{}", d.by);
    }
}
