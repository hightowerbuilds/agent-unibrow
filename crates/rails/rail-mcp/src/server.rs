//! One MCP server process, spoken to over its stdin and stdout (one JSON
//! message per line).
//!
//! Reading happens on a thread of its own with ordinary blocking I/O, so
//! a call can be awaited from any runtime: each chat's agent has its own.

use crate::Launch;
use futures::channel::oneshot;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROTOCOL: &str = "2025-06-18";

type Waiting = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>>;

pub(crate) struct Server {
    /// The user's name for it, cleaned (`clean_name`).
    pub name: String,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    /// Requests the server hasn't answered. `None` once it has gone.
    waiting: Waiting,
    next: AtomicU64,
}

impl Server {
    pub fn spawn(name: &str, launch: &Launch) -> Result<Arc<Self>, String> {
        let mut child = Command::new(&launch.command)
            .args(&launch.args)
            .envs(&launch.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Its log; ours stays readable.
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{} could not be started ({e})", launch.command))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let server = Arc::new(Server {
            name: name.to_string(),
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            waiting: waiting.clone(),
            next: AtomicU64::new(1),
        });
        let reader = Arc::downgrade(&server);
        std::thread::Builder::new()
            .name(format!("mcp-read-{name}"))
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                    if msg.get("method").is_some() {
                        // The server asking us something. We offer it nothing
                        // (no sampling, no roots, no questions for the user).
                        if let (Some(id), Some(server)) = (msg.get("id"), reader.upgrade()) {
                            let reply = if msg["method"] == "ping" {
                                json!({"jsonrpc": "2.0", "id": id, "result": {}})
                            } else {
                                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Not supported"}})
                            };
                            let _ = server.write(&reply);
                        }
                        continue;
                    }
                    let asked = msg["id"].as_u64().and_then(|id| lock(&waiting).as_mut().and_then(|w| w.remove(&id)));
                    if let Some(tx) = asked {
                        let _ = tx.send(msg);
                    }
                }
                // It closed its end: nobody waiting gets an answer now.
                *lock(&waiting) = None;
            })
            .map_err(|e| e.to_string())?;
        Ok(server)
    }

    fn write(&self, msg: &Value) -> Result<(), String> {
        let mut stdin = lock(&self.stdin);
        writeln!(stdin, "{msg}").and_then(|_| stdin.flush()).map_err(|_| self.stopped())
    }

    fn stopped(&self) -> String {
        format!("The MCP server “{}” has stopped. Restart the app to start it again.", self.name)
    }

    /// Sends a request and waits for its `result`.
    pub async fn ask(&self, method: &str, params: Value, within: Duration) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match lock(&self.waiting).as_mut() {
            Some(waiting) => waiting.insert(id, tx),
            None => return Err(self.stopped()),
        };
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let answer = match tokio::time::timeout(within, rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => return Err(self.stopped()),
            Err(_) => {
                if let Some(waiting) = lock(&self.waiting).as_mut() {
                    waiting.remove(&id);
                }
                let _ = self.write(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}));
                return Err(format!("The MCP server “{}” didn't answer within {} seconds.", self.name, within.as_secs()));
            }
        };
        if let Some(message) = answer["error"]["message"].as_str() {
            return Err(format!("The MCP server “{}” refused: {}", self.name, crate::clip(message, 300)));
        }
        Ok(answer["result"].clone())
    }

    /// The opening exchange, then the server's tools. Blocks: call it off
    /// the UI thread and outside any runtime's worker.
    pub fn start(&self, within: Duration) -> Result<Vec<Value>, String> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let hello = json!({
                "protocolVersion": PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name": "agent-unibrow", "version": env!("CARGO_PKG_VERSION")},
            });
            self.ask("initialize", hello, within).await?;
            self.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
            let listed = self.ask("tools/list", json!({}), within).await?;
            Ok(listed["tools"].as_array().cloned().unwrap_or_default())
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
