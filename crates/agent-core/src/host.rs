//! Runs tool calls for every backend: looks the tool up, asks policy,
//! waits for the user when policy says so, executes, and reports each step
//! as an [`AgentEvent`]. The API backend calls this directly; the CLI
//! backends reach it through the local MCP server.

use crate::control::{Action, Control};
use chats::operations::Operation;
use crate::steering::{Revision, Steering};
use crate::{AgentEvent, Approval};
use futures::channel::oneshot;
use policy::{Decision, Policy, TurnBudget};
use futures::future::BoxFuture;
use router::{ApprovalRequest, Approver, Effect, Registry, ToolContext, ToolImage};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const SUPERSEDED: &str = "Instructions changed or the turn stopped. Skip this step and reconsider the plan before taking any further action.";

/// Tools outside the per-turn call cap: they only touch the app's own
/// bookkeeping, never a site or an account.
const UNCAPPED: &[&str] = &["task_progress"];

#[derive(Clone)]
pub(crate) struct ToolHost {
    pub(crate) control: Control,
    registry: Registry,
    policy: Arc<Mutex<Policy>>,
    events: async_channel::Sender<AgentEvent>,
    read_exception: Arc<std::sync::atomic::AtomicBool>,
    next_id: Arc<AtomicU64>,
    steering: Steering,
    // MCP requests can overlap. Only one may pass the dispatch check at
    // a time, including while a wait or an approval is outstanding.
    dispatch: Arc<tokio::sync::Mutex<()>>,
    /// Calls and committing actions used this turn (6.6).
    budget: Arc<Mutex<TurnBudget>>,
}

/// What goes back to the model.
pub struct Outcome {
    pub content: String,
    pub is_error: bool,
    pub images: Vec<ToolImage>,
}

impl ToolHost {
    pub fn new(registry: Registry, policy: Arc<Mutex<Policy>>, events: async_channel::Sender<AgentEvent>, steering: Steering) -> Self {
        Self {
            control: Default::default(),
            registry,
            policy,
            events,
            read_exception: Default::default(),
            next_id: Arc::new(AtomicU64::new(1)),
            steering,
            dispatch: Arc::default(),
            budget: Arc::default(),
        }
    }

    /// A new user turn: the per-turn caps start over.
    pub(crate) fn new_turn(&self, stops: u64) {
        let once = std::mem::take(&mut self.control.plan.lock().unwrap().read_exception);
        self.read_exception.store(once, Ordering::Release);
        self.steering.start(stops);
        self.budget.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }

    fn budget(&self) -> std::sync::MutexGuard<'_, TurnBudget> {
        self.budget.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub(crate) fn fresh_id(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn emit(&self, ev: AgentEvent) {
        let _ = self.events.try_send(ev);
    }

    pub fn revision(&self) -> Revision {
        self.steering.revision()
    }

    pub async fn execute(&self, revision: Revision, id: String, name: &str, input: Value) -> Outcome {
        let _guard = self.dispatch.lock().await;
        let mut dispatched = false;
        let mut out = if self.steering.current(revision) {
            self.execute_call(revision, id, name, input, &mut dispatched).await
        } else {
            // No ToolCall, budget charge or approval for a skipped action.
            Outcome { content: SUPERSEDED.into(), is_error: true, images: Vec::new() }
        };
        let queued = self.steering.deliver(revision);
        if !queued.is_empty() {
            out.content.push_str(&crate::prompt::steer_note(&queued));
            self.emit(AgentEvent::Steered { count: queued.len(), late: dispatched });
        }
        out
    }

    async fn decision(&self, revision: Revision, id: String, name: String, rx: oneshot::Receiver<Approval>) -> Option<Approval> {
        let answer = tokio::select! {
            biased;
            _ = self.steering.changed(revision) => None,
            answer = rx => Some(answer.unwrap_or(Approval::Deny)),
        };
        if let Some(approval) = answer.filter(|_| self.steering.current(revision)) {
            self.emit(AgentEvent::ApprovalDecided { id, name, approval });
            Some(approval)
        } else {
            self.emit(AgentEvent::ApprovalWithdrawn { id });
            None
        }
    }

    async fn execute_call(&self, revision: Revision, id: String, name: &str, input: Value, dispatched: &mut bool) -> Outcome {
        let name = name.to_string();

        let fail = |content: String| {
            let content = router::privacy::redact(&content);
            self.emit(AgentEvent::ToolResult {
                id: id.clone(),
                name: name.clone(),
                ok: false,
                summary: crate::first_line(&content),
                content: content.clone(),
                evidence: Vec::new(),
                page_labels: Vec::new(),
                changes: Vec::new(),
            });
            Outcome { content, is_error: true, images: Vec::new() }
        };

        let strict = self.policy.lock().expect("policy lock").strict_reads();
        if strict && !self.read_exception.load(Ordering::Acquire) && name != "focus_read" {
            return fail("Strict reads allow only visible text from an open focus page.".into());
        }
        let Some(tool) = self.registry.get(&name) else {
            self.emit(AgentEvent::ToolCall { id: id.clone(), name: name.clone(), input: input.clone() });
            return fail(format!("No tool named {name}."));
        };

        let plan = self.control.plan.lock().unwrap().clone();
        if !plan.steps.is_empty() && plan.omitted(&name, "") && (tool.effect() != Effect::Read || name.starts_with("gmail_")) {
            return fail("The user omitted this step. Do not perform it by any route.".into());
        }
        self.emit(AgentEvent::ToolCall { id: id.clone(), name: name.clone(), input: input.clone() });
        // Per-turn caps (6.6). The task checklist stays usable after the
        // call cap, so the agent can note where it stopped (7.4).
        let limits = self.policy.lock().expect("policy lock").limits();
        if UNCAPPED.contains(&name.as_str()) {
            // Neither counted nor refused.
        } else if let Err(msg) = self.budget().start_call(&limits) {
            self.emit(AgentEvent::Info(crate::first_line(&msg)));
            return fail(msg);
        }
        self.budget().take_commit_blocked();
        let commits = tool.effect() == Effect::Commit;
        if commits && let Err(msg) = self.budget().check_commit(&limits) {
            self.budget().take_commit_blocked();
            self.emit(AgentEvent::Info(crate::first_line(&msg)));
            return fail(msg);
        }

        // Site scope (6.3): acting outside the focus sites asks.
        let site = tool.site_acted_on(&input).await;
        if !self.steering.current(revision) {
            return fail(SUPERSEDED.into());
        }
        let scope_reason =
            site.as_deref().and_then(|s| self.policy.lock().expect("policy lock").scope_check(&name, s));

        let decision = self.policy.lock().expect("policy lock").decide(tool.as_ref(), &input);
        let mut reason = match (decision, &scope_reason) {
            (Decision::Ask { reason }, Some(scope)) => Some(format!("{reason}; also {scope}")),
            (Decision::Ask { reason }, None) => Some(reason),
            (Decision::Allow, Some(scope)) => Some(scope.clone()),
            (Decision::Allow, None) => None,
        };
        if plan.expanded(&name, site.as_deref(), &input) {
            reason = Some(format!("Beyond the reviewed plan · {} ", reason.unwrap_or_else(|| "new destination".into())));
        }
        if router::shares_history(&name) {
            reason = Some(match reason {
                Some(r) => format!("Share browsing history once? {r}"),
                None => "Share browsing history once?".into(),
            });
        }
        let mut direct = None;
        if commits {
            if !plan.steps.is_empty() && name == "gmail_send_email" {
                reason = Some("Review recipients and message before sending".into());
            }
            if self.control.unresolved(&name) {
                reason = Some("An earlier submission is unresolved. Check the destination before authorizing another attempt.".into());
            }
        }
        let account = if reason.is_some() {
            match tool.approval_account().await {
                Ok(account) => account,
                Err(e) => return fail(e),
            }
        } else {
            None
        };
        if !self.steering.current(revision) {
            return fail(SUPERSEDED.into());
        }
        if commits {
            let target = if name == "gmail_send_email" {
                format!("To {} · no attachments", tool.counterparties(&input).join(", "))
            } else {
                name.clone()
            };
            direct = match self.control.begin(Operation { tool: name.clone(), target, ..Default::default() }, &self.events) {
                Ok(a) => a,
                Err(e) => return fail(e),
            };
        }
        let approved_parties = tool.counterparties(&input);
        if let Some(reason) = reason {
            let (tx, rx) = oneshot::channel();
            self.emit(AgentEvent::ApprovalNeeded {
                id: id.clone(),
                name: name.clone(),
                description: match &account {
                    Some(label) => format!("From {label}\n{}", tool.describe_call(&input)),
                    None => tool.describe_call(&input),
                },
                reason,
                image: None,
                respond: tx,
            });
            let Some(approval) = self.decision(revision, id.clone(), name.clone(), rx).await else {
                return fail(SUPERSEDED.into());
            };
            match approval {
                Approval::Deny => {
                    if let Some(action) = &mut direct {
                        let _ = action.record("declined", "User declined");
                    }
                    return fail("The user declined this action.".into());
                }
                Approval::AlwaysAllow if router::shares_history(&name) => {
                    return fail("History requires one-time approval.".into());
                }
                Approval::AlwaysAllow => {
                    let mut policy = self.policy.lock().expect("policy lock");
                    if tool.effect() == Effect::Commit {
                        policy.always_allow(&name, approved_parties.clone());
                    }
                    if let (Some(site), Some(_)) = (&site, &scope_reason) {
                        policy.allow_site(site);
                    }
                }
                Approval::Approve => {}
            }
        }
        if !self.steering.current(revision) {
            return fail(SUPERSEDED.into());
        }
        if account.is_some() && (tool.approval_account().await.ok().flatten() != account || !self.steering.current(revision)) {
            if let Some(action) = &mut direct {
                let _ = action.record("withdrawn", "Account changed or unavailable");
            }
            if router::shares_history(&name) {
                return fail("The working tab changed or became unavailable. History was not shared.".into());
            }
            return fail("The sending account changed or could not be verified. Nothing was sent.".into());
        }
        if commits {
            if tool.counterparties(&input) != approved_parties {
                return fail("Recipients changed. A new decision is required.".into());
            }
            if let Some(action) = &mut direct
                && let Err(e) =
                    action.record("approved", "Policy or explicit approval").and_then(|_| action.record("submitted", "Dispatch started"))
            {
                return fail(e);
            }
            self.budget().record_commit();
        }

        let approver = Arc::new(CallApprover { state: Default::default(), host: self.clone(), revision, withdrawn: Default::default() });
        let ctx = ToolContext { approver: approver.clone() };
        // The wait has no side effects. Never imply that dropping an
        // already dispatched write could undo it.
        let result = if name == "browser_wait" {
            tokio::select! {
                biased;
                _ = self.steering.changed(revision) => return fail(SUPERSEDED.into()),
                out = tool.call_with(input, ctx) => out,
            }
        } else {
            let result = tool.call_with(input, ctx).await;
            if approver.withdrawn.load(Ordering::Relaxed) {
                return fail(SUPERSEDED.into());
            }
            *dispatched = true;
            result
        };
        let result = result
            .map(|mut out| {
                out.content = router::privacy::redact(&out.content);
                out.summary = router::privacy::redact(&out.summary);
                out.page_warning = out.page_warning.map(|s| router::privacy::redact(&s));
                out
            })
            .map_err(|s| router::privacy::redact(&s));
        if let Some(a) = &mut direct {
            a.finish(&result);
        }
        let operation = approver.state.lock().unwrap().action.as_ref().map(|a| a.id.clone());
        approver.finish_step(&result);
        if let Some(mut run) = approver.state.lock().unwrap().run.take() {
            run.finish(&result);
        }
        match result {
            Ok(out) => {
                if let Some(quote) = out.quote {
                    *self.control.quote.lock().unwrap() = Some(quote);
                }
                let id = operation.unwrap_or(id);
                if let Some(detail) = out.page_warning {
                    self.emit(AgentEvent::PageWarning { detail });
                }
                let mut evidence = out.evidence;
                evidence.extend(out.images.iter().cloned());
                self.emit(AgentEvent::ToolResult {
                    id,
                    name,
                    ok: true,
                    summary: out.summary,
                    content: out.content.clone(),
                    evidence,
                    page_labels: out.page_labels,
                    changes: out.changes,
                });
                Outcome { content: out.content, is_error: false, images: out.images }
            }
            Err(e) => {
                // A mid-call approval refused by the commit cap: say so,
                // rather than "the user declined".
                if self.budget().take_commit_blocked() {
                    let msg = policy::limits::commit_cap_message(&limits);
                    self.emit(AgentEvent::Info(crate::first_line(&msg)));
                    return fail(msg);
                }
                fail(e)
            }
        }
    }

    /// Tool definitions in MCP `tools/list` shape.
    pub(crate) fn mcp_tool_list(&self) -> Vec<Value> {
        self.registry
            .definitions(false)
            .into_iter()
            .map(|d| {
                json!({
                    "name": d["name"],
                    "description": d["description"],
                    "inputSchema": d["input_schema"],
                })
            })
            .collect()
    }
}

// Keep the originating revision even if a tool discovers it needs
// approval only after it has inspected the page.
#[derive(Default)]
struct CallState {
    run: Option<Action>,
    action: Option<Action>,
    replay: String,
    checkout: String,
    history: String,
}
struct CallApprover {
    state: Arc<Mutex<CallState>>,
    host: ToolHost,
    revision: Revision,
    withdrawn: Arc<std::sync::atomic::AtomicBool>,
}

impl Approver for CallApprover {
    fn checkout(&self, url: String, history: String) {
        let mut state = self.state.lock().unwrap();
        state.checkout = url;
        state.history = history;
    }
    fn begin_replay(&self, version: String) -> bool {
        if !self.host.steering.current(self.revision) {
            return false;
        }
        let op = Operation { tool: "playbook_run".into(), target: "Playbook replay".into(), replay: version, ..Default::default() };
        let Ok(mut run) = self.host.control.begin(op, &self.host.events) else {
            return false;
        };
        if let Some(a) = &mut run
            && a.record("approved", "Each action checked separately").and_then(|_| a.record("submitted", "Replay started")).is_err()
        {
            return false;
        }
        self.state.lock().unwrap().run = run;
        true
    }
    fn replay(&self, version: String) {
        self.state.lock().unwrap().replay = version;
    }
    fn finish_step(&self, result: &router::ToolResult) {
        if let Some(mut action) = self.state.lock().unwrap().action.take() {
            action.finish(result);
        }
    }
    fn dispatch(&self) -> bool {
        if !self.host.steering.current(self.revision) {
            return false;
        }
        self.state.lock().unwrap().action.as_mut().is_none_or(|a| a.record("submitted", "Dispatch started").is_ok())
    }
    fn permitted_local(&self, tool: &str, description: &str) -> bool {
        if !self.host.steering.current(self.revision) {
            return false;
        }
        let op = Operation { tool: tool.into(), target: description.lines().next().unwrap_or_default().to_owned(), ..Default::default() };
        let Ok(mut action) = self.host.control.begin(op, &self.host.events) else { return false };
        if let Some(a) = &mut action
            && a.record("approved", "Local policy").is_err()
        {
            return false;
        }
        self.state.lock().unwrap().action = action;
        self.dispatch()
    }
    fn approve(
        &self,
        tool: &'static str,
        description: String,
        reason: String,
        counterparties: Vec<String>,
        image: Option<ToolImage>,
    ) -> BoxFuture<'static, bool> {
        let approval = self.approve_request(ApprovalRequest { tool, description, reason, counterparties, image, purchase: None });
        let state = self.state.clone();
        Box::pin(async move {
            approval.await && state.lock().unwrap().action.as_mut().is_none_or(|a| a.record("submitted", "Dispatch started").is_ok())
        })
    }

    /// Mid-call approvals: these are committing actions (a click on "Place
    /// order"), so they count toward the per-turn cap, and a purchase over
    /// the user's limit asks even where "always allow" applies.
    fn approve_request(&self, req: ApprovalRequest) -> BoxFuture<'static, bool> {
        let host = self.host.clone();
        let revision = self.revision;
        let withdrawn = self.withdrawn.clone();
        let state = self.state.clone();
        Box::pin(async move {
            if !host.steering.current(revision) {
                withdrawn.store(true, Ordering::Relaxed);
                return false;
            }
            let ApprovalRequest { tool, mut description, mut reason, counterparties, image, purchase } = req;
            let limits = host.policy.lock().expect("policy lock").limits();
            if host.budget().check_commit(&limits).is_err() {
                return false;
            }
            let (allowed, over_limit, limit) = {
                let p = host.policy.lock().expect("policy lock");
                let over = purchase.as_ref().is_some_and(|pu| p.purchase_needs_user(pu.amount));
                (p.is_always_allowed(tool, &counterparties), over, p.purchase_limit())
            };
            if let Some(pu) = &purchase {
                let shown = pu.shown.clone().unwrap_or_else(|| "amount not found on the page".into());
                description = format!("Amount: {shown}\n{description}");
                reason = format!("Purchase: {reason}");
                if over_limit {
                    let limit = limit.map(|l| format!("${l:.2}")).unwrap_or_default();
                    if pu.amount.is_none() {
                        reason.push_str(&format!(" (unknown amount, check your {limit} limit)"));
                    } else {
                        reason.push_str(&format!(" (over your {limit} limit)"));
                    }
                }
            }
            let plan = host.control.plan.lock().unwrap().clone();
            if !plan.steps.is_empty() && plan.omitted(tool, if purchase.is_some() { "Pay" } else { &description }) {
                return false;
            }
            let (replay, checkout, history) = {
                let s = state.lock().unwrap();
                (s.replay.clone(), s.checkout.clone(), s.history.clone())
            };
            // A synthetic receipt must never authorize a claim of a real payment.
            let simulation = matches!(tool, "shop_amazon_sandbox" | "shop_test_checkout");
            let effect = if purchase.is_some() && !simulation { "payment" } else { tool };
            let retry = host.control.unresolved(effect);
            if purchase.is_some()
                && let Some((db, chat)) = &host.control.journal
            {
                let Ok(ops) = db.operations(*chat) else { return false };
                let item = db.last_user_item(*chat);
                if ops.iter().any(|o| {
                    o.tool == effect
                        && (o.unresolved() || o.stage() == "confirmed")
                        && (o.item == item || (o.stage() == "confirmed" && !checkout.is_empty() && checkout == o.checkout))
                }) {
                    host.emit(AgentEvent::Info("Duplicate checkout blocked. Check order history.".into()));
                    return false;
                }
            }
            if retry {
                reason.push_str(" · Previous result unresolved. Check before submitting again.");
            }
            if let Some(pu) = &purchase && let Some(quote) = host.control.quote.lock().unwrap().as_ref() {
                let note = quote.review(&checkout, pu);
                description = format!("{note}\n{}\nCurrent {description}", quote.terms);
            }
            let target = if purchase.is_some() {
                format!(
                    "{} · {}",
                    counterparties.join(", "),
                    purchase.as_ref().and_then(|p| p.shown.clone()).unwrap_or_else(|| "amount unknown".into())
                )
            } else {
                description.lines().next().unwrap_or(tool).chars().take(180).collect()
            };
            let Ok(mut action) = host
                .control
                .begin(Operation { tool: effect.into(), target, replay, checkout, history, ..Default::default() }, &host.events)
            else {
                return false;
            };
            if allowed && !over_limit && purchase.is_none() && !retry && plan.steps.is_empty() {
                if let Some(a) = &mut action
                    && a.record("approved", "Policy").is_err()
                {
                    return false;
                }
                state.lock().unwrap().action = action;
                host.budget().record_commit();
                return true;
            }
            let id = host.fresh_id("approval");
            let (tx, rx) = oneshot::channel();
            host.emit(AgentEvent::ApprovalNeeded {
                id: id.clone(),
                name: tool.to_string(),
                description,
                reason,
                image,
                respond: tx,
            });
            let Some(approval) = host.decision(revision, id, tool.to_string(), rx).await else {
                withdrawn.store(true, Ordering::Relaxed);
                return false;
            };
            let ok = match approval {
                Approval::Deny => false,
                Approval::Approve => true,
                Approval::AlwaysAllow => {
                    host.policy.lock().expect("policy lock").always_allow(tool, counterparties);
                    true
                }
            };
            if let Some(a) = &mut action
                && a.record(if ok { "approved" } else { "declined" }, "User decision").is_err()
            {
                return false;
            }
            state.lock().unwrap().action = action;
            if ok {
                host.budget().record_commit();
            }
            ok
        })
    }
}

#[cfg(test)]
mod tests;
