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
    fn strict_focus_read(&self) -> bool { self.0 == "focus_read" }
    fn interruptible(&self) -> bool { self.0 == "browser_wait" }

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
            // Asks with nobody to remember the answer for (a calendar delete).
            if name == "nobody" && !ctx.approver.approve(name, "delete an event".into(), "deletes".into(), Vec::new(), None).await {
                return Err("declined".into());
            }
            // A page control that asks mid-call, as the browser's do.
            if let Some(kind) = ["send", "change", "delete", "jev"].into_iter().find(|k| name.strip_prefix("page_") == Some(k)) {
                let request = router::ApprovalRequest {
                    tool: "browser_click",
                    description: format!("Click a button that would {kind}"),
                    reason: "test".into(),
                    counterparties: vec!["example.org".into()],
                    image: None,
                    purchase: None,
                    kind,
                };
                if !ctx.approver.approve_request(request).await {
                    return Err("declined".into());
                }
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
        for name in ["browser_wait", "scroll", "send", "button", "in_flight", "spoof", "flagged", "browser_history", "browser_history_list", "site_map", "page_send", "page_change", "page_delete", "page_jev", "nobody"] {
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

/// No account or network. The counter is the receiving service, so a
/// response lost after acceptance is observable independently of chat.
struct Destination {
    name: &'static str,
    accepted: Arc<AtomicUsize>,
    switched: Arc<std::sync::atomic::AtomicBool>,
    sender_changed: Arc<std::sync::atomic::AtomicBool>,
}

impl Tool for Destination {
    fn approval_account(&self) -> BoxFuture<'static, Result<Option<String>, String>> {
        let account = if self.sender_changed.load(Ordering::SeqCst) { "new@example.test" } else { "owner@example.test" };
        Box::pin(async move { Ok(Some(account.into())) })
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn description(&self) -> &'static str {
        "fixture"
    }
    fn input_schema(&self) -> Value {
        json!({})
    }
    fn effect(&self) -> Effect {
        if self.name == "gmail_send_email" { Effect::Commit } else { Effect::Stage }
    }
    fn counterparties(&self, _: &Value) -> Vec<String> {
        vec![if self.switched.load(Ordering::SeqCst) { "other@example.test" } else { "ada@example.test" }.into()]
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        unreachable!()
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let (name, accepted) = (self.name, self.accepted.clone());
        Box::pin(async move {
            match name {
                "browser_click" | "shop_checkout_pay" => {
                    ctx.approver.checkout("https://store.test/?checkout=C1".into(), "https://store.test/orders".into());
                    let ok = ctx
                        .approver
                        .approve_request(ApprovalRequest {
                            tool: name,
                            description: "Pay".into(),
                            reason: "purchase".into(),
                            image: None,
                            counterparties: vec!["store.test".into()],
                            kind: "",
                            purchase: Some(router::Purchase { amount: Some(19.99), shown: Some("$19.99".into()) }),
                        })
                        .await;
                    if !ok || !ctx.approver.dispatch() {
                        return Err("No payment".into());
                    }
                }
                "file_edit"
                    if !ctx.approver.approve(name, "Edit ~/quote.txt".into(), "Change".into(), vec![], None).await => {
                        return Err("No edit".into());
                    }
                _ => (),
            }
            accepted.fetch_add(1, Ordering::SeqCst);
            if input["lost"] == true {
                return Err("connection closed".into());
            }
            let mut out = ToolOutput::text("accepted", "accepted");
            out.verification = Some(if name == "shop_checkout_pay" {
                router::Verification::MerchantOrder("order 81".into())
            } else {
                router::Verification::Confirmed("receipt 81".into())
            });
            Ok(out)
        })
    }
}

#[tokio::test]
async fn control_matrix() {
    for name in ["browser_click", "gmail_send_email", "file_edit", "shop_checkout_pay"] {
        for (decision, expected, count) in [
            ("approve", "confirmed", 1),
            ("deny", "declined", 0),
            ("stop", "withdrawn", 0),
            ("lost", "unknown", 1),
            ("swap", "withdrawn", 0),
            ("change_sender", "withdrawn", 0),
        ] {
            if matches!(decision, "swap" | "change_sender") && name != "gmail_send_email" {
                continue;
            }
            let mut registry = Registry::new();
            let accepted = Arc::new(AtomicUsize::new(0));
            let switched = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let sender_changed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            registry.add_tool(Arc::new(Destination {
                name,
                accepted: accepted.clone(),
                switched: switched.clone(),
                sender_changed: sender_changed.clone(),
            }));
            let db = Arc::new(chats::Chats::in_memory());
            let chat = db.create();
            let message = db.append(chat, "user", "test");
            let (tx, events) = async_channel::unbounded();
            let mut host = ToolHost::new(registry, Arc::new(Mutex::new(Policy::in_memory())), tx, Steering::default());
            host.control.journal = Some((db.clone(), chat));
            *host.control.quote.lock().unwrap() =
                Some(router::CheckoutQuote { url: "https://store.test/?checkout=C1".into(), terms: "Quoted $17.99".into(), total: Some((1799, 2)) });
            host.new_turn(0);
            let mut call = std::pin::pin!(host.execute(host.revision(), "call".into(), name, json!({"lost":decision=="lost"})));
            assert!(poll!(&mut call).is_pending());
            assert_eq!(db.operations(chat).unwrap()[0].stage(), "proposed");
            let (respond, description) = loop {
                if let AgentEvent::ApprovalNeeded { respond, description, .. } = events.try_recv().unwrap() {
                    break (respond, description);
                }
            };
            if name == "browser_click" {
                assert!(description.contains("amount changed"));
                assert!(description.contains("$17.99") && description.contains("$19.99"));
            }
            match decision {
                "stop" => host.steering.cancel(),
                "deny" => respond.send(Approval::Deny).unwrap(),
                _ => {
                    if name == "gmail_send_email" {
                        assert!(description.contains("owner@example.test"));
                    }
                    sender_changed.store(decision == "change_sender", Ordering::SeqCst);
                    switched.store(decision == "swap", Ordering::SeqCst);
                    respond.send(if count == 0 { Approval::AlwaysAllow } else { Approval::Approve }).unwrap();
                }
            }
            let _ = call.await;
            if matches!(decision, "swap" | "change_sender") {
                assert!(!host.policy.lock().unwrap().is_always_allowed(name, &["ada@example.test".into()]));
            }
            assert_eq!(accepted.load(Ordering::SeqCst), count);
            let ops = db.operations(chat).unwrap();
            assert_eq!(ops.len(), 1);
            let op = &ops[0];
            assert_eq!(op.item, Some(message));
            if name == "browser_click" {
                if count == 1 {
                    assert_eq!(op.stage(), "unknown");
                    let duplicate = host.execute(host.revision(), "again".into(), name, json!({})).await;
                    assert!(duplicate.is_error);
                    assert_eq!(accepted.load(Ordering::SeqCst), 1);
                    if decision == "approve" {
                        db.advance(&op.id, "confirmed", "Merchant receipt 81").unwrap();
                    }
                }
            }
            if name == "shop_checkout_pay" && decision == "approve" {
                assert_eq!(op.tool, "payment");
                assert_eq!(op.stage(), "confirmed");
                assert!(host.execute(host.revision(), "again".into(), name, json!({})).await.is_error);
            }
            if name != "browser_click" && (decision == "lost" || (name == "gmail_send_email" && decision == "approve")) {
                let mut duplicate = std::pin::pin!(host.execute(host.revision(), "again".into(), name, json!({})));
                assert!(matches!(poll!(&mut duplicate),std::task::Poll::Ready(out) if out.is_error));
                assert_eq!(accepted.load(Ordering::SeqCst), 1);
            }
            assert_eq!(db.operations(chat).unwrap()[0].stage(), expected, "{name} {decision}");
        }
    }
}

#[tokio::test]
async fn strict_reads_deny_unknown_sources_and_expire_after_one_task() {
    let mut h = Harness::new();
    h.host.policy.lock().unwrap().set_strict_reads(true).unwrap();
    for name in ["gmail_search_threads", "file_read", "browser_compare", "browser_read", "browser_open", "focus_read"] {
        h.host.registry.add_tool(Arc::new(Probe(name, h.calls.clone(), h.release.clone())));
    }
    for name in ["gmail_search_threads", "file_read", "browser_compare", "browser_read", "browser_open", "scroll"] {
        assert!(h.host.execute(h.host.revision(), "1".into(), name, json!({})).await.is_error);
    }
    assert_eq!(h.calls.load(Ordering::Relaxed), 0);
    assert!(!h.host.execute(h.host.revision(), "2".into(), "focus_read", json!({})).await.is_error);
    h.host.control.plan.lock().unwrap().read_exception = true;
    h.host.new_turn(0);
    assert!(!h.host.execute(h.host.revision(), "3".into(), "file_read", json!({})).await.is_error);
    h.host.new_turn(0);
    assert!(h.host.execute(h.host.revision(), "4".into(), "file_read", json!({})).await.is_error);
    assert_eq!(h.calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn history_requires_a_fresh_one_time_decision() {
    for name in ["browser_history", "browser_history_list", "site_map"] {
        let h = Harness::new();
        for decision in [Approval::Approve, Approval::Deny, Approval::AlwaysAllow] {
            let mut call = std::pin::pin!(h.host.execute(h.host.revision(), "1".into(), name, json!({})));
            assert!(poll!(&mut call).is_pending());
            h.approval().send(decision).unwrap();
            assert_eq!(call.await.is_error, decision != Approval::Approve);
            while h.events.try_recv().is_ok() {}
        }
        assert_eq!(h.calls.load(Ordering::Relaxed), 1);
    }
}

#[tokio::test]
async fn always_allow_is_kept_per_kind_and_never_for_deleting() {
    // Runs one call: whether the user was asked, and whether it ran.
    async fn step(h: &Harness, name: &str, answer: Approval) -> (bool, bool) {
        let rev = h.host.revision();
        let mut call = std::pin::pin!(h.host.execute(rev, "1".into(), name, json!({})));
        let first = poll!(&mut call);
        let asked = first.is_pending();
        if let std::task::Poll::Ready(out) = first {
            while h.events.try_recv().is_ok() {}
            return (false, !out.is_error);
        }
        {
            let Some(AgentEvent::ApprovalNeeded { respond, kind, .. }) =
                std::iter::from_fn(|| h.events.try_recv().ok()).find(|e| matches!(e, AgentEvent::ApprovalNeeded { .. }))
            else {
                panic!("missing approval for {name}");
            };
            assert_eq!(Some(kind), name.strip_prefix("page_"));
            respond.send(answer).unwrap();
        }
        let ran = !call.await.is_error;
        while h.events.try_recv().is_ok() {}
        (asked, ran)
    }
    let h = Harness::new();
    assert_eq!(step(&h, "page_send", Approval::AlwaysAllow).await, (true, true));
    assert_eq!(step(&h, "page_send", Approval::Deny).await, (false, true), "sending on this site was allowed for good");
    // The same site and the same tool, but another consequence: asks.
    assert_eq!(step(&h, "page_change", Approval::Deny).await, (true, false));
    // Deleting asks every time, whatever was answered before.
    assert_eq!(step(&h, "page_delete", Approval::AlwaysAllow).await, (true, true));
    assert_eq!(step(&h, "page_delete", Approval::Approve).await, (true, true));
    // So does sending a private page to Jev, where only "once" is a yes.
    assert_eq!(step(&h, "page_jev", Approval::AlwaysAllow).await, (true, false));
    assert_eq!(step(&h, "page_jev", Approval::Approve).await, (true, true));
    assert_eq!(step(&h, "page_jev", Approval::Deny).await, (true, false));
}

#[tokio::test]
async fn an_approval_with_nothing_to_remember_is_marked_as_this_once() {
    // The kind the card was given, after answering "always allow".
    async fn kind_asked(h: &Harness, name: &str) -> &'static str {
        let rev = h.host.revision();
        let mut call = std::pin::pin!(h.host.execute(rev, "1".into(), name, json!({})));
        assert!(poll!(&mut call).is_pending(), "{name} should ask");
        let Some(AgentEvent::ApprovalNeeded { respond, kind, .. }) =
            std::iter::from_fn(|| h.events.try_recv().ok()).find(|e| matches!(e, AgentEvent::ApprovalNeeded { .. }))
        else {
            panic!("missing approval for {name}");
        };
        respond.send(Approval::AlwaysAllow).unwrap();
        assert!(!call.await.is_error);
        while h.events.try_recv().is_ok() {}
        kind
    }
    let h = Harness::new();
    // No recipients or site: the card is for this once, and it asks again.
    assert_eq!(kind_asked(&h, "nobody").await, router::kind::ONCE);
    assert_eq!(kind_asked(&h, "nobody").await, router::kind::ONCE);
    // Recipients to remember it for: "always allow" is on offer.
    assert_eq!(kind_asked(&h, "send").await, "");
    assert!(router::kind::always_asks(router::kind::ONCE) && router::kind::always_asks(router::kind::DELETE));
    assert!(!router::kind::always_asks("") && !router::kind::always_asks(router::kind::SEND));
}

#[tokio::test]
async fn exhausting_the_commit_cap_denies_direct_and_mid_call_writes_but_allows_reads() {
    let h = Harness::new();
    let host = &h.host;
    let limits = host.policy.lock().unwrap().limits();
    for _ in 0..limits.max_commits_per_turn {
        host.budget().record_commit();
    }
    for name in ["send", "button"] {
        let out = host.execute(host.revision(), name.into(), name, json!({})).await;
        assert!(out.is_error && out.content.starts_with("Limit reached"), "{}", out.content);
    }
    assert_eq!(h.calls.load(Ordering::Relaxed), 0);
    assert!(!host.execute(host.revision(), "read".into(), "scroll", json!({})).await.is_error);
    host.new_turn(0);
    assert_eq!(host.budget().commits(), 0);
}

#[tokio::test]
async fn reviewed_plans_still_ask_before_sending_to_a_preapproved_recipient() {
    let mut h = Harness::new();
    let send = rail_api::gmail::SendEmail::Fixture { outbox: Default::default(), lose_reply: false };
    let name = send.name().to_owned();
    h.host.registry.add_tool(Arc::new(send));
    h.host.policy.lock().unwrap().always_allow(&name, vec!["ada@example.test".into()]);
    *h.host.control.plan.lock().unwrap() = crate::control::Plan::preview("Find the quote and email it", String::new()).unwrap();
    let input = json!({"to":["ada@example.test"], "subject":"Quote", "body":"Hello"});
    let mut call = std::pin::pin!(h.host.execute(h.host.revision(), "send".into(), &name, input));
    assert!(poll!(&mut call).is_pending());
    h.approval().send(Approval::Deny).unwrap();
    assert!(call.await.is_error);
}
