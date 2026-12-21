//! Runs tool calls for every backend: looks the tool up, asks policy,
//! waits for the user when policy says so, executes, and reports each step
//! as an [`AgentEvent`]. The API backend calls this directly; the CLI
//! backends reach it through the local MCP server.

use crate::control::{Action, Control};
use crate::steering::{Revision, Steering};
use crate::{AgentEvent, Approval};
use chats::operations::Operation;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use policy::{Policy, TurnBudget};
use router::{ApprovalRequest, Approver, Effect, Registry, Tool, ToolContext, ToolImage, ToolOutput};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

mod authorization;

const SUPERSEDED: &str = "Instructions changed or the turn stopped. Skip this step and reconsider the plan before taking any further action.";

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
        let name = name.to_owned();
        match self.run(revision, &id, &name, input, dispatched).await {
            Ok((operation, out)) => {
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
                let content = router::privacy::redact(&e);
                self.emit(AgentEvent::ToolResult {
                    id,
                    name,
                    ok: false,
                    summary: crate::first_line(&content),
                    content: content.clone(),
                    evidence: Vec::new(),
                    page_labels: Vec::new(),
                    changes: Vec::new(),
                });
                Outcome { content, is_error: true, images: Vec::new() }
            }
        }
    }

    /// Keep authorization and dispatch inside the same serialized call.
    async fn run(
        &self,
        revision: Revision,
        id: &str,
        name: &str,
        input: Value,
        dispatched: &mut bool,
    ) -> Result<(Option<String>, ToolOutput), String> {
        let tool = self.registry.get(name);
        let strict = self.policy.lock().expect("policy lock").strict_reads();
        if strict && !self.read_exception.load(Ordering::Acquire)
            && !tool.as_ref().is_some_and(|t| t.effect() == Effect::Read && t.strict_focus_read())
        {
            return Err("Strict reads allow only visible text from an open focus page.".into());
        }
        let plan = self.control.plan.lock().unwrap().clone();
        if tool.as_ref().is_some_and(|t| plan.excludes(t.as_ref())) {
            return Err("The user omitted this step. Do not perform it by any route.".into());
        }
        self.emit(AgentEvent::ToolCall { id: id.into(), name: name.into(), input: input.clone() });
        let tool = tool.ok_or_else(|| format!("No tool named {name}."))?;
        let limits = self.policy.lock().expect("policy lock").limits();
        self.check_budget(tool.as_ref(), &limits).inspect_err(|msg| self.emit(AgentEvent::Info(crate::first_line(msg))))?;
        let mut direct = self.authorize(revision, id, tool.as_ref(), &input, &plan).await?;
        let approver = Arc::new(CallApprover {
            state: Default::default(),
            host: self.clone(),
            revision,
            simulation: tool.simulates_checkout(),
            withdrawn: Default::default(),
        });
        let ctx = ToolContext { approver: approver.clone() };
        // The wait has no side effects. Never imply that dropping an
        // already dispatched write could undo it.
        let result = if tool.interruptible() {
            tokio::select! {
                biased;
                _ = self.steering.changed(revision) => return Err(SUPERSEDED.into()),
                out = tool.call_with(input, ctx) => out,
            }
        } else {
            let result = tool.call_with(input, ctx).await;
            if approver.withdrawn.load(Ordering::Relaxed) {
                return Err(SUPERSEDED.into());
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
        if result.is_err() && self.budget().take_commit_blocked() {
            // A mid-call approval refused by the cap wasn't a user refusal.
            let msg = policy::limits::commit_cap_message(&limits);
            self.emit(AgentEvent::Info(crate::first_line(&msg)));
            return Err(msg);
        }
        result.map(|out| (operation, out))
    }

    fn check_budget(&self, tool: &dyn Tool, limits: &policy::Limits) -> Result<(), String> {
        let mut budget = self.budget();
        if tool.counts_toward_cap() {
            budget.start_call(limits)?;
        }
        budget.take_commit_blocked();
        if tool.effect() == Effect::Commit {
            let result = budget.check_commit(limits);
            // Direct refusals are reported here. Only a later mid-call
            // refusal should override a tool's own error.
            budget.take_commit_blocked();
            result?;
        }
        Ok(())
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
    simulation: bool,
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
        let approval = self.approve_request(ApprovalRequest { tool, description, reason, counterparties, image, purchase: None, kind: "" });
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
        let simulation = self.simulation;
        let withdrawn = self.withdrawn.clone();
        let state = self.state.clone();
        Box::pin(async move {
            if !host.steering.current(revision) {
                withdrawn.store(true, Ordering::Relaxed);
                return false;
            }
            let ApprovalRequest { tool, mut description, mut reason, counterparties, image, purchase, kind } = req;
            // "Always allow" is kept per kind of consequence, and never
            // covers deleting.
            let allow_key = router::kind::allow_key(tool, kind);
            let always_asks = router::kind::always_asks(kind);
            let limits = host.policy.lock().expect("policy lock").limits();
            if host.budget().check_commit(&limits).is_err() {
                return false;
            }
            let (allowed, over_limit, limit) = {
                let p = host.policy.lock().expect("policy lock");
                let over = purchase.as_ref().is_some_and(|pu| p.purchase_needs_user(pu.amount));
                (p.is_always_allowed(&allow_key, &counterparties), over, p.purchase_limit())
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
            if allowed && !always_asks && !over_limit && purchase.is_none() && !retry && plan.steps.is_empty() {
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
                // A purchase is approved one at a time, and so is an
                // action with nobody to remember the answer for.
                kind: if !always_asks && (purchase.is_some() || counterparties.iter().all(|c| c.trim().is_empty())) {
                    router::kind::ONCE
                } else {
                    kind
                },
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
                    if !always_asks && purchase.is_none() {
                        host.policy.lock().expect("policy lock").always_allow(&allow_key, counterparties);
                    }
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
