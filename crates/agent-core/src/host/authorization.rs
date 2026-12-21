//! Checks made before a tool starts. A tool that only learns the
//! consequence while it runs asks separately through CallApprover.

use super::{Action, AgentEvent, Approval, Effect, Operation, Revision, SUPERSEDED, Tool, ToolHost, Value, oneshot};
use policy::Decision;
use crate::control::Plan;

struct Review {
    reason: Option<String>,
    /// Only remember a site if the scope check itself asked about it.
    outside_site: Option<String>,
    once: bool,
}

impl ToolHost {
    fn review(&self, tool: &dyn Tool, input: &Value, plan: &Plan, site: Option<String>) -> Review {
        let name = tool.name();
        let commits = tool.effect() == Effect::Commit;
        let (decision, scope) = {
            let policy = self.policy.lock().expect("policy lock");
            (policy.decide(tool, input), site.as_deref().and_then(|s| policy.scope_check(name, s)))
        };
        let mut reason = match (decision, &scope) {
            (Decision::Ask { reason }, Some(scope)) => Some(format!("{reason}; also {scope}")),
            (Decision::Ask { reason }, None) => Some(reason),
            (Decision::Allow, _) => scope.clone(),
        };
        let mut once = scope.is_none() && (!commits || tool.counterparties(input).iter().all(|p| p.trim().is_empty()));
        if plan.expanded(name, site.as_deref(), input) {
            reason = Some(format!("Beyond the reviewed plan · {} ", reason.unwrap_or_else(|| "new destination".into())));
            once = true;
        }
        if router::shares_history(name) {
            reason = Some(match reason {
                Some(r) => format!("Share browsing history once? {r}"),
                None => "Share browsing history once?".into(),
            });
            once = true;
        }
        if commits {
            if !plan.steps.is_empty() && let Some(review) = tool.plan_review_reason() {
                reason = Some(review.into());
            }
            if self.control.unresolved(name) {
                reason = Some("An earlier submission is unresolved. Check the destination before authorizing another attempt.".into());
                once = true;
            }
        }
        Review { reason, outside_site: scope.and(site), once }
    }

    pub(super) async fn authorize(
        &self,
        revision: Revision,
        id: &str,
        tool: &dyn Tool,
        input: &Value,
        plan: &Plan,
    ) -> Result<Option<Action>, String> {
        let name = tool.name();
        let site = tool.site_acted_on(input).await;
        if !self.steering.current(revision) {
            return Err(SUPERSEDED.into());
        }
        let Review { reason, outside_site, once } = self.review(tool, input, plan, site);
        let account = if reason.is_some() { tool.approval_account().await? } else { None };
        if !self.steering.current(revision) {
            return Err(SUPERSEDED.into());
        }
        let commits = tool.effect() == Effect::Commit;
        let mut direct = if commits {
            let target = tool.operation_target(input).unwrap_or_else(|| name.into());
            self.control.begin(Operation { tool: name.into(), target, ..Default::default() }, &self.events)?
        } else {
            None
        };
        let parties = tool.counterparties(input);
        let mut remember = false;
        if let Some(reason) = reason {
            let (tx, rx) = oneshot::channel();
            self.emit(AgentEvent::ApprovalNeeded {
                id: id.into(),
                name: name.into(),
                description: match &account {
                    Some(label) => format!("From {label}\n{}", tool.describe_call(input)),
                    None => tool.describe_call(input),
                },
                reason,
                image: None,
                kind: if once { router::kind::ONCE } else { "" },
                respond: tx,
            });
            match self.decision(revision, id.into(), name.into(), rx).await.ok_or(SUPERSEDED)? {
                Approval::Deny => {
                    if let Some(action) = &mut direct {
                        let _ = action.record("declined", "User declined");
                    }
                    return Err("The user declined this action.".into());
                }
                Approval::AlwaysAllow if router::shares_history(name) => {
                    return Err("History requires one-time approval.".into());
                }
                Approval::AlwaysAllow => remember = !once,
                Approval::Approve => {}
            }
        }
        // Recheck before persisting a grant as well as before dispatch.
        if !self.steering.current(revision) {
            return Err(SUPERSEDED.into());
        }
        if account.is_some() && (tool.approval_account().await.ok().flatten() != account || !self.steering.current(revision)) {
            if let Some(action) = &mut direct {
                let _ = action.record("withdrawn", "Account changed or unavailable");
            }
            if router::shares_history(name) {
                return Err("The working tab changed or became unavailable. History was not shared.".into());
            }
            return Err("The sending account changed or could not be verified. Nothing was sent.".into());
        }
        if commits && tool.counterparties(input) != parties {
            return Err("Recipients changed. A new decision is required.".into());
        }
        if remember {
            let mut policy = self.policy.lock().expect("policy lock");
            if commits {
                policy.always_allow(tool.approval_key(), parties);
            }
            if let Some(site) = outside_site {
                policy.allow_site(&site);
            }
        }
        if commits {
            if let Some(action) = &mut direct {
                action.record("approved", "Policy or explicit approval")?;
                action.record("submitted", "Dispatch started")?;
            }
            self.budget().record_commit();
        }
        Ok(direct)
    }
}
