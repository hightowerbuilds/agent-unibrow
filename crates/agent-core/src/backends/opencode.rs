//! OpenCode backend: `opencode run --format json` per turn, continuing the
//! same session afterwards. Uses whatever provider the user has signed into
//! with `opencode auth login`. (Not a Claude subscription: Anthropic doesn't
//! allow subscription sign-ins in third-party tools.)
//!
//! Locked down through a generated config file (`OPENCODE_CONFIG`): every
//! built-in tool is disabled and denied, and the only MCP server is ours.

use super::proc::{JsonLines, Line, died};
use crate::mcp::{McpServer, SERVER_NAME};
use crate::{AgentEvent, Settings, prompt, workspace_dir};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::process::Command;

const BUILTIN_TOOLS: [&str; 14] = [
    "bash", "edit", "write", "patch", "read", "glob", "grep", "list", "webfetch", "websearch", "task", "todowrite",
    "todoread", "skill",
];

pub struct OpenCode {
    model: String,
    config: String,
    mcp: McpServer,
    session_id: Option<String>,
    events: async_channel::Sender<AgentEvent>,
}

impl OpenCode {
    pub fn new(
        settings: &Settings,
        mcp: McpServer,
        events: async_channel::Sender<AgentEvent>,
        session_id: Option<String>,
    ) -> Result<Self, String> {
        if settings.opencode_model.trim().is_empty() {
            return Err("OpenCode needs a model. Sign in to a provider with `opencode auth login`, then set \
                 \"opencode_model\" (as provider/model, from `opencode models`) in \
                 ~/.config/agent-unibrow/settings.json."
                .into());
        }
        let tools: serde_json::Map<String, Value> =
            BUILTIN_TOOLS.iter().map(|t| (t.to_string(), Value::Bool(false))).collect();
        let config = json!({
            "$schema": "https://opencode.ai/config.json",
            "mcp": {
                SERVER_NAME: {
                    "type": "remote",
                    "url": mcp.url,
                    "headers": {"Authorization": format!("Bearer {}", mcp.token)},
                    "enabled": true,
                }
            },
            "tools": tools,
            "permission": {"bash": "deny", "edit": "deny", "webfetch": "deny"},
        });
        Ok(Self { model: settings.opencode_model.clone(), config: config.to_string(), mcp, session_id, events })
    }

    fn emit(&self, ev: AgentEvent) {
        let _ = self.events.try_send(ev);
    }

    pub(crate) async fn run_turn(&mut self, text: String) {
        self.mcp.begin_response();
        let message = if self.session_id.is_none() {
            prompt::with_instructions(&self.mcp.instructions, &prompt::stamp(&text))
        } else {
            prompt::stamp(&text)
        };
        let dir = workspace_dir();
        // Owned by this future, including when Stop drops it during a read.
        let config = match PrivateConfig::create(&dir, &self.config) {
            Ok(config) => config,
            Err(e) => return self.emit(AgentEvent::Error(format!("Could not prepare OpenCode config ({e})"))),
        };
        let mut cmd = Command::new("opencode");
        // The 2.x CLI removed --dir. Keep the isolated working directory
        // and use a private server so each turn loads its own MCP config.
        cmd.current_dir(&dir)
            .env("OPENCODE_CONFIG", &config.path)
            .args(["run", "--format", "json"])
            .arg("--standalone")
            .args(["-m", &self.model])
            .stdin(std::process::Stdio::null());
        if let Some(id) = &self.session_id {
            cmd.args(["--session", id]);
        }
        cmd.arg("--").arg(&message);

        let (mut child, mut out) = match JsonLines::spawn(&mut cmd) {
            Ok(x) => x,
            Err(e) => {
                self.emit(AgentEvent::Error(e));
                return;
            }
        };
        self.emit(AgentEvent::TurnStarted);
        let mut errored = false;
        let mut last_reason = String::new();
        loop {
            let ev = match out.next().await {
                Line::Json(v) => v,
                Line::Eof => break,
                Line::Failed(e) => {
                    // It may still be running; kill it so the wait below returns.
                    let _ = child.start_kill();
                    self.emit(AgentEvent::Info(format!("Couldn't read OpenCode's output: {e}")));
                    break;
                }
            };
            if let Some(id) = ev["sessionID"].as_str() {
                if self.session_id.is_none() {
                    self.emit(AgentEvent::Info(format!("OpenCode session {id} on {}", self.model)));
                }
                if self.session_id.as_deref() != Some(id) {
                    self.emit(AgentEvent::Resume(json!({"opencode_session": id})));
                }
                self.session_id = Some(id.to_string());
            }
            let part = &ev["part"];
            match ev["type"].as_str().unwrap_or("") {
                "text" => {
                    if let Some(t) = part["text"].as_str() {
                        self.emit(AgentEvent::TurnStarted);
                        self.emit(AgentEvent::TextDelta(t.to_string()));
                    }
                }
                "reasoning" => {
                    if let Some(t) = part["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        self.emit(AgentEvent::Note(t.trim().to_string()));
                    }
                }
                "step_start" => self.mcp.begin_response(),
                "step_finish" => {
                    last_reason = part["reason"].as_str().unwrap_or("").to_string();
                }
                "error" => {
                    errored = true;
                    let msg = ev["error"]["data"]["message"]
                        .as_str()
                        .or_else(|| ev["error"]["message"].as_str())
                        .unwrap_or("OpenCode reported an error.");
                    self.emit(AgentEvent::Error(msg.to_string()));
                }
                _ => {} // tool_use (reported by the tool host)
            }
        }
        let status = child.wait().await.ok();
        if status.is_some_and(|s| s.success()) && !errored {
            self.emit(AgentEvent::Done {
                stop_reason: if last_reason.is_empty() { "stop".into() } else { last_reason },
                model: Some(self.model.clone()),
                usage: Value::Null,
            });
        } else if !errored {
            self.emit(AgentEvent::Error(died("OpenCode", status, &out.stderr_tail())));
        } else {
            self.emit(AgentEvent::Done { stop_reason: "error".into(), model: Some(self.model.clone()), usage: Value::Null });
        }
    }
}

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

struct PrivateConfig {
    path: PathBuf,
    _lease: File,
}

impl Drop for PrivateConfig {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl PrivateConfig {
    fn create(dir: &Path, data: &str) -> io::Result<Self> {
        let directory = File::open(dir)?;
        directory.lock()?;
        let path = dir.join(format!(".opencode-unibrow-{:032x}.json", rand::random::<u128>()));
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&path)?;
        file.lock()?;
        let config = Self { path, _lease: file.try_clone()? };
        file.write_all(data.as_bytes())?;
        Ok(config)
    }
}

// A directory lock closes the create/lock gap. A live turn holds the file
// lock until it unlinks its own token. Never follow links during cleanup.
pub(crate) fn cleanup(dir: &Path) -> io::Result<()> {
    let directory = File::open(dir)?;
    directory.lock()?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let owned = name
            .strip_prefix(".opencode-unibrow-")
            .and_then(|n| n.strip_suffix(".json"))
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()));
        if (owned || name == ".opencode-unibrow.json")
            && entry.file_type()?.is_file()
            && let Ok(file) = File::open(entry.path())
            && file.try_lock().is_ok()
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn separate_sessions_cancel_and_recover() {
        let dir = std::env::temp_dir().join(format!("ub-private-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let a = PrivateConfig::create(&dir, "first").unwrap();
        let b = PrivateConfig::create(&dir, "second").unwrap();
        let path = b.path.clone();
        assert_ne!(a.path, path);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let task = tokio::spawn(async move {
            let _config = b;
            std::future::pending::<()>().await
        });
        let stale = dir.join(".opencode-unibrow-0123456789abcdef0123456789abcdef.json");
        fs::write(&stale, "old").unwrap();
        cleanup(&dir).unwrap();
        assert!(!stale.exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        task.abort();
        let _ = task.await;
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(&a.path).unwrap(), "first");
        drop(a);
        fs::remove_dir(dir).unwrap();
    }
}
