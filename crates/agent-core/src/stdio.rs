//! The app's tools for any MCP client, over stdin and stdout, without the
//! app's window or browser.
//!
//! Calls go through the same [`ToolHost`] as in the app, so policy, limits
//! and approvals apply unchanged. An approval card becomes an elicitation
//! request to the client. A client that can't ask its user gets a refusal
//! for anything that needs approval: nothing is approved by default.
//!
//! There is no chat here, so no receipts ledger. Every call, result and
//! approval decision can be appended to an audit file instead.

use crate::host::ToolHost;
use crate::{AgentEvent, Approval, Steering, mcp};
use futures::channel::oneshot;
use policy::Policy;
use router::Registry;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

/// A client has no turns to report, so the per-turn caps start over once it
/// has made no call for this long: a person's next request, not a loop.
const NEW_TURN_AFTER: Duration = Duration::from_secs(60);

/// How long the user has to answer an approval the client is showing.
const ANSWER_WITHIN: Duration = Duration::from_secs(600);

/// How long calls still running get once the client has closed its end.
const CLOSING: Duration = Duration::from_secs(10);

/// Added to a refusal when the client had no way to ask.
const CANNOT_ASK: &str = "\n\n(This needs the user's approval, and this MCP client can't show approval prompts \
    (it doesn't support elicitation), so it was refused. Nothing was done. Tell the user; don't retry.)";

/// What goes to the client, and what it owes us an answer to.
struct Client {
    out: tokio::sync::mpsc::UnboundedSender<Value>,
    /// None once the input stream has closed, including for requests
    /// that reach the approval step after the client disconnected.
    waiting: Mutex<Option<HashMap<u64, oneshot::Sender<Value>>>>,
    next: AtomicU64,
    /// The client said it can ask its user (elicitation).
    can_ask: AtomicBool,
    /// An approval was refused since the last call because it can't.
    unasked: AtomicBool,
}

impl Client {
    fn send(&self, msg: Value) {
        let _ = self.out.send(msg);
    }

    /// Sends the client a request and waits for its answer's `result`.
    async fn ask(&self, method: &str, params: Value) -> Option<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.insert(id, tx);
        self.send(json!({"jsonrpc": "2.0", "id": format!("unibrow-{id}"), "method": method, "params": params}));
        let answer = tokio::time::timeout(ANSWER_WITHIN, rx).await;
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.remove(&id);
        answer.ok()?.ok()?.get("result").cloned()
    }

    /// Hands an answer from the client to whoever asked.
    fn answered(&self, msg: Value) {
        let id = msg["id"].as_str().and_then(|s| s.strip_prefix("unibrow-")).and_then(|n| n.parse::<u64>().ok());
        if let Some(tx) = id.and_then(|id| self.waiting.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.remove(&id)) {
            let _ = tx.send(msg);
        }
    }
}

/// Where the audit trail goes: one JSON object per line.
pub type Audit = Box<dyn std::io::Write + Send>;

/// Serves `registry`'s tools to the MCP client on `input` and `output`
/// until the client closes its end.
pub async fn serve<R, W>(
    input: R,
    mut output: W,
    registry: Registry,
    policy: Arc<Mutex<Policy>>,
    audit: Option<Audit>,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (events_tx, events) = async_channel::unbounded();
    let host = ToolHost::new(registry, policy, events_tx, Steering::default());
    host.new_turn(0);
    let instructions = crate::prompt::tool_notes(host.registry());

    let (out, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        // One message per line; JSON never holds a raw newline.
        while let Some(msg) = outgoing.recv().await {
            let line = format!("{msg}\n");
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let client = Arc::new(Client {
        out,
        waiting: Mutex::new(Some(HashMap::new())),
        next: AtomicU64::new(1),
        can_ask: AtomicBool::new(false),
        unasked: AtomicBool::new(false),
    });
    let follower = tokio::spawn(follow_events(events, client.clone(), audit));

    // Serialize the *whole* call including the turn reset and refusal
    // message. Only the reader handles replies to approval questions.
    let (calls, queue) = tokio::sync::mpsc::unbounded_channel();
    let mut worker = tokio::spawn(run_calls(host.clone(), client.clone(), queue));
    let mut lines = input.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            client.send(mcp::error(Value::Null, -32700, "Parse error"));
            continue;
        };
        if msg.get("method").is_none() {
            client.answered(msg);
            continue;
        }
        if msg["method"] == "initialize" {
            client.can_ask.store(msg["params"]["capabilities"]["elicitation"].is_object(), Ordering::Relaxed);
        }
        if msg["method"] == "tools/call" {
            if calls.send(msg).is_err() {
                break;
            }
        } else if let Some(reply) = mcp::rpc(&host, host.revision(), msg, Some(&instructions)).await {
            client.send(reply);
        }
    }
    // Refuse outstanding approvals. Let a dispatched call finish and
    // reach the audit file before closing the output stream.
    client.waiting.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(calls);
    if tokio::time::timeout(CLOSING, &mut worker).await.is_err() {
        worker.abort();
    }
    drop((host, client));
    let _ = tokio::time::timeout(CLOSING, follower).await;
    let _ = tokio::time::timeout(CLOSING, writer).await;
    Ok(())
}

async fn run_calls(host: ToolHost, client: Arc<Client>, mut queue: tokio::sync::mpsc::UnboundedReceiver<Value>) {
    let mut last_call = Instant::now();
    while let Some(msg) = queue.recv().await {
        if last_call.elapsed() >= NEW_TURN_AFTER {
            host.new_turn(0);
        }
        let Some(mut reply) = mcp::rpc(&host, host.revision(), msg, None).await else { continue };
        last_call = Instant::now();
        if client.unasked.swap(false, Ordering::AcqRel)
            && let Some(text) = reply["result"]["content"][0]["text"].as_str()
        {
            reply["result"]["content"][0]["text"] = json!(format!("{text}{CANNOT_ASK}"));
        }
        client.send(reply);
    }
}

/// One audit line for an event worth keeping, with private values taken
/// out the way the app's own trace does.
fn audit_line(event: &AgentEvent) -> Option<Value> {
    use router::privacy::redact;
    let mut line = match event {
        AgentEvent::ToolCall { name, input, .. } => {
            let mut input = input.clone();
            router::privacy::scrub(&mut input);
            json!({"kind": "tool_call", "tool": name, "input": input})
        }
        AgentEvent::ToolResult { name, ok, summary, .. } => {
            json!({"kind": "tool_result", "tool": name, "ok": ok, "summary": redact(summary)})
        }
        AgentEvent::ApprovalNeeded { name, description, reason, .. } => {
            json!({"kind": "approval_requested", "tool": name, "reason": redact(reason), "description": redact(description)})
        }
        AgentEvent::ApprovalDecided { name, approval, .. } => {
            let decision = match approval {
                Approval::Approve => "approved",
                Approval::AlwaysAllow => "approved, always allow",
                Approval::Deny => "denied",
            };
            json!({"kind": "approval_decision", "tool": name, "decision": decision})
        }
        AgentEvent::ApprovalWithdrawn { .. } => json!({"kind": "approval_withdrawn"}),
        _ => return None,
    };
    line["at"] = json!(chrono::Local::now().to_rfc3339());
    Some(line)
}

/// Records what the host does, and puts each approval it needs to the
/// client's user.
async fn follow_events(events: async_channel::Receiver<AgentEvent>, client: Arc<Client>, mut audit: Option<Audit>) {
    while let Ok(event) = events.recv().await {
        if let Some(line) = audit_line(&event)
            && let Some(file) = audit.as_mut()
            && (writeln!(file, "{line}").is_err() || file.flush().is_err())
        {
            // An audit trail that stops being written is said once.
            eprintln!("unibrow-mcp: the audit file can't be written; continuing without it");
            audit = None;
        }
        let AgentEvent::ApprovalNeeded { description, reason, kind, respond, .. } = event else { continue };
        if !client.can_ask.load(Ordering::Relaxed) {
            client.unasked.store(true, Ordering::Release);
            let _ = respond.send(Approval::Deny);
            continue;
        }
        let answer = client.ask("elicitation/create", approval_question(&description, &reason, kind)).await;
        let _ = respond.send(decision(answer.as_ref()));
    }
}

/// The question an approval card asks, as an elicitation. Accepting
/// approves; declining or closing it refuses.
fn approval_question(description: &str, reason: &str, kind: &str) -> Value {
    // Offered only where the host would remember it: never for deleting,
    // buying, or an action with nobody to remember it for.
    let properties = if router::kind::always_asks(kind) {
        json!({})
    } else {
        json!({"always_allow": {
            "type": "boolean",
            "title": "Always allow this",
            "description": "Don't ask again for the same kind of action with the same recipients or site.",
            "default": false,
        }})
    };
    let question = if kind == router::kind::JEV { "Send a private page to Jev?" } else { "Approve this action?" };
    json!({
        "message": format!("{question}\n\n{description}\n\nWhy it asks: {reason}"),
        "requestedSchema": {"type": "object", "properties": properties},
    })
}

/// Only an explicit accept approves.
fn decision(answer: Option<&Value>) -> Approval {
    match answer {
        Some(a) if a["action"] == "accept" => {
            if a["content"]["always_allow"] == true { Approval::AlwaysAllow } else { Approval::Approve }
        }
        _ => Approval::Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::BoxFuture;
    use router::{Effect, Tool, ToolOutput, ToolResult};
    use tokio::io::{BufReader, DuplexStream};
    use std::sync::atomic::AtomicUsize;

    /// A tool that sends something, so every call needs approval.
    struct Send(Arc<AtomicUsize>);

    impl Tool for Send {
        fn name(&self) -> &'static str {
            "note_send"
        }
        fn description(&self) -> &'static str {
            "Send a note."
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"to": {"type": "string"}}})
        }
        fn effect(&self) -> Effect {
            Effect::Commit
        }
        fn counterparties(&self, input: &Value) -> Vec<String> {
            input["to"].as_str().map(str::to_string).into_iter().collect()
        }
        fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(ToolOutput::text("Sent.", "Sent")) })
        }
    }

    /// An audit file kept in memory.
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Session {
        to_server: DuplexStream,
        from_server: tokio::io::Lines<BufReader<DuplexStream>>,
        sent: Arc<AtomicUsize>,
        audit: Kept,
    }

    impl Session {
        fn start() -> Self {
            let sent = Arc::new(AtomicUsize::new(0));
            let mut registry = Registry::new();
            registry.add_tool(Arc::new(Send(sent.clone())));
            let (to_server, server_in) = tokio::io::duplex(64 * 1024);
            let (server_out, from_server) = tokio::io::duplex(64 * 1024);
            let policy = Arc::new(Mutex::new(Policy::in_memory()));
            let audit = Kept::default();
            tokio::spawn(serve(BufReader::new(server_in), server_out, registry, policy, Some(Box::new(audit.clone()))));
            Session { to_server, from_server: BufReader::new(from_server).lines(), sent, audit }
        }

        async fn say(&mut self, msg: Value) {
            self.to_server.write_all(format!("{msg}\n").as_bytes()).await.unwrap();
        }

        async fn hear(&mut self) -> Value {
            let line = tokio::time::timeout(Duration::from_secs(5), self.from_server.next_line()).await;
            serde_json::from_str(&line.expect("an answer in time").unwrap().expect("a line")).unwrap()
        }

        async fn hello(&mut self, capabilities: Value) -> Value {
            self.say(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": capabilities}})).await;
            self.hear().await
        }

        async fn call(&mut self, id: u64) {
            let params = json!({"name": "note_send", "arguments": {"to": "ana@example.com"}});
            self.say(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params})).await;
        }
    }

    #[tokio::test]
    async fn an_approval_is_put_to_the_clients_user_and_only_a_yes_runs_the_tool() {
        let mut s = Session::start();
        let hello = s.hello(json!({"elicitation": {}})).await;
        assert!(hello["result"]["instructions"].is_string());
        s.say(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
        assert_eq!(s.hear().await["result"]["tools"][0]["name"], "note_send");

        // Declined: the tool never runs.
        s.call(3).await;
        let question = s.hear().await;
        assert_eq!(question["method"], "elicitation/create");
        assert!(question["params"]["message"].as_str().unwrap().contains("ana@example.com"), "{question}");
        s.say(json!({"jsonrpc": "2.0", "id": question["id"], "result": {"action": "decline"}})).await;
        let refused = s.hear().await;
        assert_eq!((refused["id"].as_u64(), refused["result"]["isError"].as_bool()), (Some(3), Some(true)));
        assert_eq!(s.sent.load(Ordering::Relaxed), 0);

        // Accepted: it runs once.
        s.call(4).await;
        let question = s.hear().await;
        s.say(json!({"jsonrpc": "2.0", "id": question["id"], "result": {"action": "accept", "content": {}}})).await;
        let done = s.hear().await;
        assert_eq!((done["id"].as_u64(), done["result"]["isError"].as_bool()), (Some(4), Some(false)));
        assert_eq!(s.sent.load(Ordering::Relaxed), 1);

        // Accepted with "always allow": the next call to the same person
        // doesn't ask.
        s.call(5).await;
        let question = s.hear().await;
        let yes = json!({"action": "accept", "content": {"always_allow": true}});
        s.say(json!({"jsonrpc": "2.0", "id": question["id"], "result": yes})).await;
        assert_eq!(s.hear().await["id"], 5);
        s.call(6).await;
        assert_eq!(s.hear().await["id"], 6);
        assert_eq!(s.sent.load(Ordering::Relaxed), 3);

        // Each step is in the audit trail, in order.
        let audit = String::from_utf8(s.audit.0.lock().unwrap().clone()).unwrap();
        let kinds: Vec<String> = audit
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .map(|l| match l["decision"].as_str() {
                Some(d) => d.to_string(),
                None => l["kind"].as_str().unwrap().to_string(),
            })
            .collect();
        assert_eq!(kinds[..4], ["tool_call", "approval_requested", "denied", "tool_result"], "{audit}");
        assert!(kinds.contains(&"approved".to_string()) && kinds.contains(&"approved, always allow".to_string()), "{audit}");
    }

    #[tokio::test]
    async fn a_client_that_cannot_ask_gets_a_refusal_that_says_why() {
        let mut s = Session::start();
        s.hello(json!({})).await;
        s.call(2).await;
        let refused = s.hear().await;
        assert_eq!(refused["result"]["isError"], true);
        let text = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("can't show approval prompts"), "{text}");
        assert_eq!(s.sent.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn overlapping_calls_keep_their_own_approval_and_refusal() {
        let mut s = Session::start();
        s.hello(json!({})).await;
        s.call(2).await;
        s.say(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"missing"}})).await;
        let refused = s.hear().await;
        assert_eq!(refused["id"], 2);
        assert!(refused["result"]["content"][0]["text"].as_str().unwrap().contains("can't show approval prompts"));
        let missing = s.hear().await;
        assert_eq!(missing["id"], 3);
        assert_eq!(missing["result"]["content"][0]["text"], "No tool named missing.");
    }

    #[tokio::test]
    async fn disconnect_during_approval_does_not_leave_the_next_call_waiting() {
        let mut s = Session::start();
        s.hello(json!({"elicitation": {}})).await;
        s.call(2).await;
        s.call(3).await;
        assert_eq!(s.hear().await["method"], "elicitation/create");
        s.to_server.shutdown().await.unwrap();
        for id in [2, 3] {
            let reply = s.hear().await;
            assert_eq!(reply["id"], id);
            assert_eq!(reply["result"]["isError"], true);
        }
        assert_eq!(s.sent.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn only_an_explicit_accept_approves() {
        assert_eq!(decision(None), Approval::Deny);
        assert_eq!(decision(Some(&json!({"action": "cancel"}))), Approval::Deny);
        assert_eq!(decision(Some(&json!({"action": "decline", "content": {"always_allow": true}}))), Approval::Deny);
        assert_eq!(decision(Some(&json!({"action": "accept"}))), Approval::Approve);
        assert_eq!(decision(Some(&json!({"action": "accept", "content": {"always_allow": true}}))), Approval::AlwaysAllow);
        let delete = approval_question("Delete a.txt", "This deletes", router::kind::DELETE);
        assert_eq!(delete["requestedSchema"]["properties"], json!({}));
    }
}
