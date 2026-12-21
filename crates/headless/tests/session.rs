//! The built `unibrow-mcp` binary, driven the way an MCP client drives it,
//! in an isolated instance (a calendar kept in a file, no real accounts).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Session {
    child: Child,
    to_server: Option<ChildStdin>,
    from_server: BufReader<ChildStdout>,
    dir: std::path::PathBuf,
    next: u64,
}

impl Session {
    fn start(name: &str, capabilities: Value) -> Self {
        let dir = std::env::temp_dir().join(format!("unibrow-mcp-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_unibrow-mcp"))
            .env(router::instance::DATA_DIR, &dir)
            .env_remove(router::instance::EXPERIMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let to_server = child.stdin.take();
        let from_server = BufReader::new(child.stdout.take().unwrap());
        let mut s = Session { child, to_server, from_server, dir, next: 1 };
        s.say(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"capabilities": capabilities}}));
        assert_eq!(s.hear()["result"]["serverInfo"]["name"], "agent-unibrow");
        s
    }

    fn say(&mut self, msg: Value) {
        writeln!(self.to_server.as_mut().unwrap(), "{msg}").unwrap();
    }

    /// The next message from the server. Everything on stdout must be one.
    fn hear(&mut self) -> Value {
        let mut line = String::new();
        self.from_server.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not a message: {line:?} ({e})"))
    }

    /// Starts a tool call; the next message is its result or a question.
    fn call(&mut self, name: &str, arguments: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        self.say(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}));
        id
    }

    fn text(result: &Value) -> String {
        result["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()
    }

    /// Closes the client's end and returns the audit trail the server left.
    fn finish(mut self) -> Vec<Value> {
        drop(self.to_server.take());
        assert!(self.child.wait().unwrap().success());
        let audit = std::fs::read_to_string(self.dir.join("unibrow-mcp-audit.jsonl")).unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
        audit.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn a_delete_waits_for_the_user_and_everything_is_audited() {
    let mut s = Session::start("ask", json!({"elicitation": {}}));
    // The user's own event needs no approval.
    s.call("calendar_create_event", json!({"title": "Dentist", "start": "2027-01-12T09:00", "end": "2027-01-12T10:00"}));
    let added = s.hear();
    assert!(Session::text(&added).contains("event_id=evt1"), "{added}");

    // Deleting asks. Declined: the event stays.
    let id = s.call("calendar_delete_event", json!({"event_id": "evt1"}));
    let question = s.hear();
    assert_eq!(question["method"], "elicitation/create", "{question}");
    assert!(question["params"]["message"].as_str().unwrap().contains("Dentist"), "{question}");
    assert_eq!(question["params"]["requestedSchema"]["properties"], json!({}), "deleting is never 'always allow'");
    s.say(json!({"jsonrpc": "2.0", "id": question["id"], "result": {"action": "decline"}}));
    let refused = s.hear();
    assert_eq!((refused["id"].as_u64(), refused["result"]["isError"].as_bool()), (Some(id), Some(true)), "{refused}");
    s.call("calendar_events", json!({"from": "2027-01-12", "to": "2027-01-13"}));
    assert!(Session::text(&s.hear()).contains("Dentist"));

    // Approved: it goes.
    s.call("calendar_delete_event", json!({"event_id": "evt1"}));
    let question = s.hear();
    s.say(json!({"jsonrpc": "2.0", "id": question["id"], "result": {"action": "accept", "content": {}}}));
    let deleted = s.hear();
    assert_eq!(deleted["result"]["isError"], false, "{deleted}");
    s.call("calendar_events", json!({"from": "2027-01-12", "to": "2027-01-13"}));
    assert!(!Session::text(&s.hear()).contains("Dentist"));

    let audit = s.finish();
    let decisions: Vec<&str> = audit.iter().filter_map(|l| l["decision"].as_str()).collect();
    assert_eq!(decisions, ["denied", "approved"]);
    let calls = audit.iter().filter(|l| l["kind"] == "tool_call").count();
    let results = audit.iter().filter(|l| l["kind"] == "tool_result").count();
    assert_eq!((calls, results), (5, 5), "{audit:?}");
}

#[test]
fn without_a_way_to_ask_a_delete_is_refused() {
    let mut s = Session::start("no-ask", json!({}));
    s.call("calendar_create_event", json!({"title": "Dentist", "start": "2027-01-12T09:00"}));
    assert!(Session::text(&s.hear()).contains("event_id=evt1"));
    s.call("calendar_delete_event", json!({"event_id": "evt1"}));
    let refused = s.hear();
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(Session::text(&refused).contains("can't show approval prompts"), "{refused}");
    s.call("calendar_events", json!({"from": "2027-01-12", "to": "2027-01-13"}));
    assert!(Session::text(&s.hear()).contains("Dentist"));
    let audit = s.finish();
    assert!(audit.iter().any(|l| l["decision"] == "denied"));
}
