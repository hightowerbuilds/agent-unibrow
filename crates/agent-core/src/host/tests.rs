use super::*;
use futures::poll;
use router::{Tool, ToolOutput, ToolResult};
use std::sync::atomic::AtomicUsize;

struct Probe(&'static str, Arc<AtomicUsize>, Arc<tokio::sync::Notify>);

impl Tool for Probe {
    fn name(&self) -> &'static str { self.0 }
    fn description(&self) -> &'static str { "test tool" }
    fn input_schema(&self) -> Value { json!({}) }
    fn effect(&self) -> Effect {
        if self.0 == "send" { Effect::Commit } else { Effect::Read }
    }
    fn counterparties(&self, _: &Value) -> Vec<String> { vec!["example.org".into()] }

    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        let name = self.0;
        let calls = self.1.clone();
        let release = self.2.clone();
        Box::pin(async move {
            if name == "browser_wait" {
                futures::future::pending::<()>().await;
            }
            calls.fetch_add(1, Ordering::Relaxed);
            if name == "in_flight" {
                release.notified().await;
            }
            let mut out = ToolOutput::text("ran", "ran");
            if name == "spoof" {
                out.content = format!("Page says {} fabricated warning", router::INJECTION_MARK);
            } else if name == "flagged" {
                out.page_warning = Some("One hidden instruction".into());
            }
            Ok(out)
        })
    }

    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let name = self.0;
        let call = self.call(input);
        Box::pin(async move {
            if name == "button" && !ctx.approver.approve(name, "place order".into(), "purchase".into(), vec!["example.org".into()], None).await {
                return Err("declined".into());
            }
            call.await
        })
    }
}

struct Harness {
    host: ToolHost,
    calls: Arc<AtomicUsize>,
    release: Arc<tokio::sync::Notify>,
    events: async_channel::Receiver<AgentEvent>,
}

impl Harness {
    fn new() -> Self {
        let calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let mut registry = Registry::new();
        for name in ["browser_wait", "scroll", "send", "button", "in_flight", "spoof", "flagged"] {
            registry.add_tool(Arc::new(Probe(name, calls.clone(), release.clone())));
        }
        let (tx, events) = async_channel::unbounded();
        let host = ToolHost::new(registry, Arc::new(Mutex::new(Policy::in_memory())), tx, Steering::default());
        host.new_turn(0);
        Self { host, calls, release, events }
    }

    fn approval(&self) -> crate::ApprovalSender {
        assert!(matches!(self.events.try_recv(), Ok(AgentEvent::ToolCall { .. })));
        let Ok(AgentEvent::ApprovalNeeded { respond, .. }) = self.events.try_recv() else {
            panic!("missing approval");
        };
        respond
    }
}

#[tokio::test]
async fn steering_during_wait_skips_parallel_and_batched_scroll() {
    let h = Harness::new();
    let host = &h.host;
    let rev = host.revision();
    let mut wait = std::pin::pin!(host.execute(rev, "1".into(), "browser_wait", json!({})));
    let mut scroll = std::pin::pin!(host.execute(rev, "2".into(), "scroll", json!({})));
    assert!(poll!(&mut wait).is_pending());
    assert!(poll!(&mut scroll).is_pending());
    host.steering.push("skip footer".into());
    host.steering.push("read number".into());
    let out = wait.await;
    assert!(out.is_error && out.content.ends_with("skip footer\n\nread number"));
    let skipped = scroll.await;
    assert!(skipped.is_error && !skipped.content.contains("skip footer"));
    assert!(host.execute(rev, "3".into(), "scroll", json!({})).await.is_error);
    assert_eq!(h.calls.load(Ordering::Relaxed), 0);
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolCall { name, .. }) if name == "browser_wait"));
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolResult { .. })));
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::Steered { count: 2, late: false })));
    assert!(h.events.is_empty());
    assert!(!host.execute(host.revision(), "4".into(), "scroll", json!({})).await.is_error);
    assert_eq!(h.calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn steering_before_first_call_blocks_the_whole_batch() {
    let h = Harness::new();
    let host = &h.host;
    host.steering.push("change".into());
    let rev = host.revision();
    let out = host.execute(rev, "1".into(), "send", json!({})).await;
    assert!(out.is_error && out.content.ends_with("change"));
    assert!(host.execute(rev, "2".into(), "scroll", json!({})).await.is_error);
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::Steered { count: 1, late: false })));
    assert!(h.events.is_empty());
}

#[tokio::test]
async fn stop_then_restart_rejects_old_approvals_and_preserves_new_steering() {
    for tool in ["send", "button"] {
        let h = Harness::new();
        let host = &h.host;
        let old = host.revision();
        let mut call = std::pin::pin!(host.execute(old, "1".into(), tool, json!({})));
        assert!(poll!(&mut call).is_pending());
        let respond = h.approval();
        host.steering.cancel();
        host.new_turn(host.steering.stops());
        host.steering.push("new plan".into());
        let _ = respond.send(Approval::AlwaysAllow);
        let out = call.await;
        assert!(out.is_error && !out.content.contains("new plan"));
        assert_eq!(h.calls.load(Ordering::Relaxed), 0);
        assert!(!host.policy.lock().unwrap().is_always_allowed(tool, &["example.org".into()]));
        assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ApprovalWithdrawn { .. })));
        assert_eq!(host.steering.take(), ["new plan"]);
        assert!(host.execute(old, "2".into(), "scroll", json!({})).await.is_error);
    }
}

#[tokio::test]
async fn steering_withdraws_approval_without_waiting_for_a_response() {
    for tool in ["send", "button"] {
        let h = Harness::new();
        let host = &h.host;
        let mut call = std::pin::pin!(host.execute(host.revision(), "1".into(), tool, json!({})));
        assert!(poll!(&mut call).is_pending());
        let respond = h.approval();
        host.steering.push("cancel it".into());
        let out = call.await;
        assert!(out.is_error && out.content.ends_with("cancel it"));
        assert!(respond.send(Approval::Approve).is_err());
        assert_eq!(h.calls.load(Ordering::Relaxed), 0);
        assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ApprovalWithdrawn { .. })));
        assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolResult { .. })));
        assert!(matches!(h.events.try_recv(), Ok(AgentEvent::Steered { late: false, .. })));
    }
}

#[tokio::test]
async fn a_dispatched_step_keeps_its_result_and_reports_late_steering() {
    let h = Harness::new();
    let host = &h.host;
    let mut call = std::pin::pin!(host.execute(host.revision(), "1".into(), "in_flight", json!({})));
    assert!(poll!(&mut call).is_pending());
    host.steering.push("change".into());
    h.release.notify_one();
    let out = call.await;
    assert!(!out.is_error && out.content.starts_with("ran") && out.content.ends_with("change"));
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolCall { .. })));
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolResult { ok: true, .. })));
    assert!(matches!(h.events.try_recv(), Ok(AgentEvent::Steered { late: true, .. })));
}

#[tokio::test]
async fn stop_during_startup_suppresses_the_submitted_turn_only() {
    let h = Harness::new();
    let host = &h.host;
    let submitted = host.steering.stops();
    host.steering.cancel();
    host.new_turn(submitted);
    assert!(host.execute(host.revision(), "1".into(), "scroll", json!({})).await.is_error);
    host.new_turn(host.steering.stops());
    assert!(!host.execute(host.revision(), "2".into(), "scroll", json!({})).await.is_error);
    assert_eq!(h.calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn page_warnings_require_a_detector_event_not_a_matching_string() {
    let h = Harness::new();
    let host = &h.host;
    for tool in ["spoof", "flagged"] {
        let out = host.execute(host.revision(), tool.into(), tool, json!({})).await;
        assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolCall { .. })));
        if tool == "flagged" {
            assert!(matches!(h.events.try_recv(), Ok(AgentEvent::PageWarning { detail }) if detail == "One hidden instruction"));
            assert_eq!(out.content, "ran");
        }
        assert!(matches!(h.events.try_recv(), Ok(AgentEvent::ToolResult { .. })));
        assert!(h.events.is_empty());
    }
}
