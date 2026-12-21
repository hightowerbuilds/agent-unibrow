//! MCP servers the user already has, as a rail.
//!
//! The user lists stdio MCP servers in `mcp-servers.json` in the app's
//! config folder, in the shape other MCP clients use:
//!
//! ```json
//! {"mcpServers": {"notes": {"command": "npx", "args": ["-y", "notes-mcp"], "env": {"TOKEN": "…"}}}}
//! ```
//!
//! Each server's tools are offered to the agent as `mcp_<server>_<tool>`
//! and go through the tool host like any other: a tool the server marks
//! read-only runs on its own, every other call waits for the user, and
//! "always allow" is remembered per tool. What a server says about its
//! tools, and what they return, is somebody else's text: it is clipped,
//! and the agent is told to treat it as data.

mod server;

use futures::future::BoxFuture;
use router::{Effect, Rail, Tool, ToolImage, ToolOutput, ToolResult};
use serde_json::{Value, json};
use server::Server;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How every tool from this rail is named, so the instructions about them
/// go out only when there are some.
pub const PREFIX: &str = "mcp_";

/// A server gets this long to start and list its tools.
const START_WITHIN: Duration = Duration::from_secs(20);
/// And a call this long to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(120);
/// Tools taken from one server; more would crowd out the app's own.
const MAX_TOOLS: usize = 30;
const MAX_DESCRIPTION: usize = 500;
const MAX_SCHEMA: usize = 4_000;
const MAX_RESULT: usize = 20_000;

#[derive(serde::Deserialize)]
struct Config {
    #[serde(rename = "mcpServers", default)]
    servers: BTreeMap<String, Launch>,
}

/// How one server is started.
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct Launch {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Default)]
struct Found {
    tools: Vec<Arc<dyn Tool>>,
    notes: Vec<String>,
}

/// The user's MCP servers. Cheap to clone; the servers run until the last
/// clone is dropped.
#[derive(Clone, Default)]
pub struct McpRail(Arc<Mutex<Found>>);

/// User-configured servers for this browser profile.
pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join(router::instance::integration_folder()).join("mcp-servers.json"))
}

impl McpRail {
    /// Starts the servers in the user's config file. Returns at once: each
    /// server connects on a thread of its own, and its tools are offered
    /// from the next agent start after it has answered. An isolated
    /// instance starts none except an explicitly connected Elixir workspace.
    pub fn start() -> Self {
        if router::instance::isolated() && !router::instance::beam_connected() {
            return Self::default();
        }
        let Some(text) = config_path().and_then(|p| std::fs::read_to_string(p).ok()) else {
            return Self::default();
        };
        match serde_json::from_str::<Config>(&text) {
            Ok(config) => Self::start_all(config.servers),
            Err(e) => {
                let rail = Self::default();
                rail.note(format!("MCP servers off: mcp-servers.json could not be read ({e})"));
                rail
            }
        }
    }

    fn start_all(servers: BTreeMap<String, Launch>) -> Self {
        let rail = Self::default();
        for (name, launch) in servers {
            let rail = rail.clone();
            let thread = std::thread::Builder::new().name(format!("mcp-{}", clean_name(&name)));
            let _ = thread.spawn(move || rail.connect(&name, &launch));
        }
        rail
    }

    fn note(&self, note: String) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).notes.push(note);
    }

    /// Starts one server, lists its tools and adds them.
    fn connect(&self, name: &str, launch: &Launch) {
        let label = clean_name(name);
        if label.is_empty() {
            return self.note(format!("MCP server “{name}” skipped: its name needs a letter or a digit"));
        }
        match Server::spawn(&label, launch).and_then(|server| {
            let listed = server.start(START_WITHIN)?;
            Ok((server, listed))
        }) {
            Ok((server, listed)) => self.add(name, server, &listed),
            Err(e) => self.note(format!("MCP server “{name}” is off: {e}")),
        }
    }

    /// Wraps what `tools/list` returned.
    fn add(&self, configured: &str, server: Arc<Server>, listed: &[Value]) {
        let mut found = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut taken: HashSet<_> = found.tools.iter().map(|t| t.name().to_owned()).collect();
        let (mut added, mut skipped) = (0, 0);
        for tool in listed {
            let Some(remote) = tool["name"].as_str().filter(|s| !s.trim().is_empty()) else { continue };
            let name = tool_name(&server.name, remote);
            let schema = match &tool["inputSchema"] {
                s @ Value::Object(_) if s["type"] == "object" => s.clone(),
                _ => json!({"type": "object"}),
            };
            if added == MAX_TOOLS || schema.to_string().len() > MAX_SCHEMA || !taken.insert(name.clone()) {
                skipped += 1;
                continue;
            }
            let about = clip(tool["description"].as_str().unwrap_or("").trim(), MAX_DESCRIPTION);
            let description = format!("From the user's MCP server “{}” (its own wording): {about}", server.name);
            found.tools.push(Arc::new(Remote {
                server: server.clone(),
                name,
                remote: remote.to_string(),
                // Neither spelling is shortened or normalized in the policy.
                approval_key: format!("mcp:{}", json!([configured, remote])),
                description,
                schema,
                // The server's own word for it. The user chose the server.
                read_only: tool["annotations"]["readOnlyHint"] == true,
            }));
            added += 1;
        }
        let left_out = if skipped > 0 { format!(" ({skipped} left out: too many, too large or repeated)") } else { String::new() };
        found.notes.push(format!("MCP server “{}”: {added} tools{left_out}", server.name));
    }

    pub fn tool_count(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).tools.len()
    }

    /// What happened to each server so far, for the trace.
    pub fn notes(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).notes.clone()
    }
}

impl Rail for McpRail {
    fn name(&self) -> &'static str {
        "mcp"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).tools.clone()
    }
}

/// Letters, digits and dashes of a server's name, lowercased.
fn clean_name(name: &str) -> String {
    let cleaned: String =
        name.trim().chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    cleaned.trim_matches('-').chars().take(20).collect()
}

/// `mcp_<server>_<tool>`, within what a tool may be called (64 of
/// `[a-zA-Z0-9_-]`).
fn tool_name(server: &str, remote: &str) -> String {
    let remote: String = remote.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    format!("{PREFIX}{server}_{remote}").chars().take(64).collect()
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
}

/// One tool on one server.
struct Remote {
    server: Arc<Server>,
    name: String,
    /// The server's name for it.
    remote: String,
    approval_key: String,
    description: String,
    schema: Value,
    read_only: bool,
}

impl Tool for Remote {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn input_schema(&self) -> Value {
        self.schema.clone()
    }
    fn effect(&self) -> Effect {
        if self.read_only { Effect::Read } else { Effect::Commit }
    }
    fn describe_call(&self, input: &Value) -> String {
        let args = serde_json::to_string_pretty(input).unwrap_or_default();
        format!("{} on the MCP server “{}”\n{}", self.remote, self.server.name, clip(&args, 600))
    }
    fn approval_key(&self) -> &str {
        &self.approval_key
    }
    /// "Always allow" is remembered for this tool on this server.
    fn counterparties(&self, _: &Value) -> Vec<String> {
        vec![format!("mcp server {}", self.server.name)]
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let server = self.server.clone();
        let remote = self.remote.clone();
        Box::pin(async move {
            let params = json!({"name": remote, "arguments": input});
            let result = server.ask("tools/call", params, ANSWER_WITHIN).await?;
            if !result["content"].is_array() && !result["structuredContent"].is_object() {
                return Err(format!("The MCP server returned no valid result for {remote}. Check before retrying."));
            }
            let (text, images) = contents(&result);
            if result["isError"] == true {
                return Err(if text.is_empty() { format!("{remote} failed on the MCP server.") } else { text });
            }
            let summary = clip(text.lines().next().unwrap_or("done"), 80);
            Ok(ToolOutput { content: text, summary, images, ..Default::default() })
        })
    }
}

/// The text and images of a `tools/call` result.
fn contents(result: &Value) -> (String, Vec<ToolImage>) {
    let mut text = Vec::new();
    let mut images = Vec::new();
    for part in result["content"].as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("text") => text.extend(part["text"].as_str()),
            Some("image") => {
                if let (Some(data), Some(mime)) = (part["data"].as_str(), part["mimeType"].as_str())
                    && matches!(mime, "image/png" | "image/jpeg")
                {
                    images.push(ToolImage { mime: mime.into(), base64: data.into() });
                }
            }
            _ => {}
        }
    }
    let mut text = text.join("\n");
    if text.is_empty() && !result["structuredContent"].is_null() {
        text = result["structuredContent"].to_string();
    }
    if text.chars().count() > MAX_RESULT {
        text = clip(&text, MAX_RESULT) + "\n(The rest was left out: the result was too long.)";
    }
    (text, images)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server written in sh: it answers `initialize`, lists two tools
    /// and answers calls, taking the request's id from the line.
    const NOTES_SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"notes","version":"1"}}}\n' "$id" ;;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"find","description":"Find notes.","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}},"annotations":{"readOnlyHint":true}},{"name":"save.note","description":"Save a note.","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"save.note"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Saved as note 7."}],"isError":false}}\n' "$id" ;;
    *'"find"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"No such note."}],"isError":true}}\n' "$id" ;;
  esac
done
"#;

    fn launch(script: &str) -> Launch {
        Launch { command: "sh".into(), args: vec!["-c".into(), script.into()], env: BTreeMap::new() }
    }

    /// Connects the way the app does: on a thread of its own.
    fn connect(rail: &McpRail, name: &'static str, launch: Launch) {
        let rail = rail.clone();
        std::thread::spawn(move || rail.connect(name, &launch)).join().unwrap();
    }

    #[tokio::test]
    async fn a_servers_tools_are_offered_under_its_name_and_called_through_it() {
        let rail = McpRail::default();
        connect(&rail, "Notes!", launch(NOTES_SERVER));
        assert_eq!(rail.notes(), ["MCP server “notes”: 2 tools"]);
        let tools = rail.tools();
        let names: Vec<_> = tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["mcp_notes_find", "mcp_notes_save_note"]);
        // Read-only by the server's word runs on its own; the rest asks,
        // and "always allow" is kept for the tool on that server.
        assert_eq!((tools[0].effect(), tools[1].effect()), (Effect::Read, Effect::Commit));
        assert_eq!(tools[1].counterparties(&json!({})), ["mcp server notes"]);
        assert!(tools[1].description().starts_with("From the user's MCP server “notes”"));
        assert!(tools[1].describe_call(&json!({"text": "milk"})).starts_with("save.note on the MCP server “notes”"));

        let saved = tools[1].call(json!({"text": "milk"})).await.unwrap();
        assert_eq!((saved.content.as_str(), saved.summary.as_str()), ("Saved as note 7.", "Saved as note 7."));
        // What the server reports as an error is one here too.
        assert_eq!(tools[0].call(json!({"q": "x"})).await.unwrap_err(), "No such note.");
    }

    #[test]
    fn aliases_cannot_transfer_approval_between_servers_or_tools() {
        let tool = |name, script| {
            let rail = McpRail::default();
            connect(&rail, name, launch(script));
            rail.tools().pop().unwrap()
        };
        let original = tool("Notes!", NOTES_SERVER);
        let renamed = tool("notes", NOTES_SERVER);
        let different = tool("Notes!", &NOTES_SERVER.replace("save.note", "save_note"));
        for other in [renamed, different] {
            assert_eq!(original.name(), other.name());
            assert_ne!(original.approval_key(), other.approval_key());
        }
    }

    #[tokio::test]
    async fn malformed_results_do_not_report_success() {
        let rail = McpRail::default();
        let script = NOTES_SERVER.replace(r#""content":[{"type":"text","text":"Saved as note 7."}]"#, r#""unexpected":true"#);
        connect(&rail, "notes", launch(&script));
        let save = rail.tools().pop().unwrap();
        assert!(save.call(json!({})).await.unwrap_err().contains("no valid result"));
    }

    #[tokio::test]
    async fn a_server_that_fails_is_noted_and_offers_nothing() {
        let rail = McpRail::default();
        connect(&rail, "gone", Launch { command: "/nonexistent/mcp-server".into(), args: Vec::new(), env: BTreeMap::new() });
        // Starts, then exits without answering.
        connect(&rail, "quiet", launch("exit 0"));
        assert!(rail.tools().is_empty());
        let notes = rail.notes();
        assert!(notes[0].starts_with("MCP server “gone” is off: "), "{notes:?}");
        assert!(notes[1].starts_with("MCP server “quiet” is off: "), "{notes:?}");
    }

    #[tokio::test]
    async fn a_call_to_a_server_that_has_gone_fails_at_once() {
        // Lists one tool, then exits on the next line it reads.
        let script = r#"
IFS= read -r line; printf '{"jsonrpc":"2.0","id":1,"result":{}}\n'
IFS= read -r line
IFS= read -r line; printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"once","inputSchema":{"type":"object"}}]}}\n'
IFS= read -r line
"#;
        let rail = McpRail::default();
        connect(&rail, "brief", launch(script));
        let tool = rail.tools().pop().expect("one tool");
        let error = tool.call(json!({})).await.unwrap_err();
        assert!(error.contains("stopped"), "{error}");
    }

    #[test]
    fn names_and_text_from_a_server_are_kept_within_bounds() {
        assert_eq!(clean_name("  My Notes (v2) "), "my-notes--v2");
        assert_eq!(clean_name("…"), "");
        assert_eq!(tool_name("notes", "save note/now"), "mcp_notes_save_note_now");
        assert_eq!(tool_name("notes", &"x".repeat(100)).len(), 64);
        assert_eq!(clip("abcdef", 4), "abc…");
        let long = json!({"content": [{"type": "text", "text": "y".repeat(MAX_RESULT + 50)}]});
        assert!(contents(&long).0.ends_with("(The rest was left out: the result was too long.)"));
        let config: Config =
            serde_json::from_str(r#"{"mcpServers": {"notes": {"command": "npx", "args": ["-y", "notes-mcp"]}}}"#).unwrap();
        assert_eq!(config.servers["notes"].args, ["-y", "notes-mcp"]);
    }
}
