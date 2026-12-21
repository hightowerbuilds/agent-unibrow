//! A minimal MCP server (Streamable HTTP, JSON responses) on 127.0.0.1.
//!
//! The agent CLIs connect here to get the app's tools. Every request must
//! carry the per-launch bearer token, so other local processes can't call
//! the user's Gmail through it.

use crate::host::ToolHost;
use crate::steering::Revision;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use rand::Rng;
use rand::distr::Alphanumeric;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub(crate) const SERVER_NAME: &str = "unibrow";
const DEFAULT_PROTOCOL: &str = "2025-06-18";

pub(crate) struct McpServer {
    pub url: String,
    pub token: String,
    /// The agent's instructions for the tools this server offers.
    pub instructions: String,
    state: AppState,
    task: tokio::task::JoinHandle<()>,
}

impl McpServer {
    /// Some clients submit calls from one response as separate POSTs,
    /// even waiting for a result before sending the next. Pin those
    /// requests to the same revision until a new response starts.
    pub(crate) fn begin_response(&self) {
        self.state.begin_response();
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct AppState {
    host: ToolHost,
    token: String,
    response: Arc<Mutex<Option<Revision>>>,
}

impl AppState {
    fn begin_response(&self) {
        *self.response.lock().unwrap() = Some(self.host.revision());
    }

    fn revision(&self) -> Revision {
        // Clients without a response-start event use the request boundary.
        self.response.lock().unwrap().unwrap_or_else(|| self.host.revision())
    }
}

pub async fn start(host: ToolHost) -> std::io::Result<McpServer> {
    let token: String = rand::rng().sample_iter(&Alphanumeric).take(40).map(char::from).collect();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let instructions = crate::prompt::system_prompt(host.registry());
    let state = AppState { host, token: token.clone(), response: Arc::default() };
    let app = Router::new()
        .route("/mcp", post(handle).get(no_stream).delete(no_stream))
        .with_state(state.clone());
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("agent-core: MCP server stopped: {e}");
        }
    });
    Ok(McpServer { url: format!("http://127.0.0.1:{port}/mcp"), token, instructions, state, task })
}

/// No server-initiated stream; clients fall back to plain POST.
async fn no_stream() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn handle(State(state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {}", state.token));
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // Keep one revision for the entire JSON-RPC batch, including waits.
    let revision = state.revision();
    let Ok(msg) = serde_json::from_str::<Value>(&body) else {
        return json_response(error(Value::Null, -32700, "Parse error"));
    };

    let responses: Vec<Value> = match msg {
        Value::Array(batch) => {
            let mut out = Vec::new();
            for m in batch {
                if let Some(r) = dispatch(&state, revision, m).await {
                    out.push(r);
                }
            }
            out
        }
        single => dispatch(&state, revision, single).await.into_iter().collect(),
    };

    match responses.len() {
        0 => StatusCode::ACCEPTED.into_response(),
        1 => json_response(responses.into_iter().next().expect("one")),
        _ => json_response(Value::Array(responses)),
    }
}

fn json_response(v: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

/// Handles one JSON-RPC message. Notifications (no id) get no response.
async fn dispatch(state: &AppState, revision: Revision, msg: Value) -> Option<Value> {
    rpc(&state.host, revision, msg, None).await
}

/// Answers one JSON-RPC message from `host`'s tools, over any transport.
/// `instructions` go out with `initialize`, for a client that isn't given
/// them another way.
pub(crate) async fn rpc(host: &ToolHost, revision: Revision, msg: Value, instructions: Option<&str>) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg["method"].as_str().unwrap_or("");
    let params = &msg["params"];
    let result = match method {
        "initialize" => {
            let mut hello = json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or(DEFAULT_PROTOCOL),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "agent-unibrow", "version": env!("CARGO_PKG_VERSION")},
            });
            if let Some(text) = instructions {
                hello["instructions"] = json!(text);
            }
            hello
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": host.mcp_tool_list()}),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(error(id, -32602, "tools/call needs a name"));
            };
            let args = match &params["arguments"] {
                Value::Null => json!({}),
                a => a.clone(),
            };
            let call_id = host.fresh_id("mcp");
            let out = host.execute(revision, call_id, name, args).await;
            let mut content = vec![json!({"type": "text", "text": out.content})];
            for img in out.images {
                content.push(json!({"type": "image", "data": img.base64, "mimeType": img.mime}));
            }
            json!({"content": content, "isError": out.is_error})
        }
        "resources/list" => json!({"resources": []}),
        "prompts/list" => json!({"prompts": []}),
        _ => return Some(error(id, -32601, &format!("Method not found: {method}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub(crate) fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentEvent, Steering};

    #[tokio::test]
    async fn sequential_posts_from_one_response_keep_their_original_revision() {
        let (events, rx) = async_channel::unbounded();
        let steering = Steering::default();
        let host = ToolHost::new(
            router::Registry::new(),
            Arc::new(Mutex::new(policy::Policy::in_memory())),
            events,
            steering.clone(),
        );
        host.new_turn(0);
        let state = AppState { host, token: "test".into(), response: Arc::default() };
        let post = || {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, "Bearer test".parse().unwrap());
            let body = json!({"id":1,"method":"tools/call","params":{"name":"scroll"}}).to_string();
            handle(State(state.clone()), headers, body)
        };
        state.begin_response();
        steering.push("skip the footer".into());
        assert_eq!(post().await.status(), StatusCode::OK);
        assert!(matches!(rx.try_recv(), Ok(AgentEvent::Steered { count: 1, .. })));
        assert_eq!(post().await.status(), StatusCode::OK);
        assert!(rx.is_empty(), "late sibling must not dispatch");
        state.begin_response();
        assert_eq!(post().await.status(), StatusCode::OK);
        assert!(matches!(rx.try_recv(), Ok(AgentEvent::ToolCall { .. })));
    }
}
