//! Compare the target at approval and dispatch. Never log the comparison
//! snapshot or persist input values.
use super::{Browser, Element, Probe, ToolContext, Value};

const SNAPSHOT: &str = r#"(() => {
  const fields = [...document.querySelectorAll('input,select,textarea,button,a[href],[contenteditable=true]')];
  const history = [...document.links].find(a=>/^(my orders|orders|order history|view orders)$/i.test(a.innerText.trim()));
  return {url:location.href, doc:performance.timeOrigin,
    history:history && history.origin===location.origin ? history.href : '',
    terms:(document.body?.innerText||'').split('\n').filter(t=>/total|fee|shipping|[$€£¥₹]|\b(?:USD|EUR|GBP|CAD|AUD)\b/i.test(t)),
    targets: fields.map(e=>[e.tagName,e.type,e.id,e.name,e.href,e.formAction,e.form?.action,e.disabled,e.checked,
      e.getAttribute('aria-label'),e.innerText,
      e.matches('input[type=password],input[type=hidden],input[autocomplete^=cc-],input[autocomplete=one-time-code]')?'':e.value])};
})()"#;

pub(super) struct Terms(Value);
impl Terms {
    fn unchanged(&self, current: &Self) -> bool {
        self.0 == current.0
    }
    pub(super) async fn read(b: &Browser) -> Result<Self, String> {
        let value = b.isolated_read(SNAPSHOT).await?;
        if !value["url"].is_string() || !value["targets"].is_array() {
            return Err("Could not verify the target. No submission.".into());
        }
        Ok(Self(value))
    }
    pub(super) fn history(&self) -> String {
        self.0["history"].as_str().unwrap_or_default().to_string()
    }
    pub(super) async fn dispatch(&self, b: &Browser, ctx: &ToolContext) -> Result<(), String> {
        if !self.unchanged(&Self::read(b).await?) {
            return Err(
                "The destination, form or price changed. Review the new terms before trying again. Nothing submitted."
                    .into(),
            );
        }
        if !ctx.approver.dispatch() {
            return Err("Approval expired. Nothing submitted.".into());
        }
        Ok(())
    }
}

impl Probe {
    fn ambiguous_action(&self) -> bool {
        ["continue", "go", "proceed", "next", "ok"].iter().any(|s| {
            self.name.eq_ignore_ascii_case(s)
                || self.submit_name.eq_ignore_ascii_case(s)
                || self.nearby.iter().any(|n| n.eq_ignore_ascii_case(s))
        })
    }
    pub(super) fn charges(&self) -> bool {
        self.ambiguous_action()
            && ["will be charged", "charge your card", "payment will", "non-refundable"]
                .iter()
                .any(|s| self.context.to_lowercase().contains(s))
    }
    pub(super) fn context_risk(&self) -> Option<String> {
        if self.charges() {
            Some("The page says this step can charge your account".into())
        } else if self.ambiguous_action()
            && [
                "gets your message",
                "will be sent",
                "send your message",
                "immediately publish",
            ]
            .iter()
            .any(|s| self.context.to_lowercase().contains(s))
        {
            Some("The page says this step sends or publishes a message".into())
        } else if self.auto_saves() {
            Some("This control may save changes immediately".into())
        } else {
            None
        }
    }
    pub(super) fn auto_saves(&self) -> bool {
        self.automatic
            || [
                "automatically saved",
                "saves automatically",
                "auto-save",
                "autosave",
                "saved automatically",
                "changes take effect immediately",
                "changes are saved",
                "saves immediately",
            ]
            .iter()
            .any(|p| self.context.to_lowercase().contains(p))
    }
}

impl Browser {
    pub(super) async fn check_edit(&self, ctx: &ToolContext, el: &Element, change: &str) -> Result<(), String> {
        let probe = self.probe(el).await;
        // Describe the control only. The value being entered stays out of the gate.
        let judged = self.assess("edit", &el.role, &el.name, &probe, probe.auto_saves()).await;
        if let Some(reason) = judged.asks().or_else(|| probe.context_risk()) {
            let terms = self
                .confirm_with(
                    ctx,
                    format!("Change {} to {change}", el.label()),
                    reason,
                    &probe,
                    Some(&judged),
                )
                .await?;
            if self.probe(el).await != probe {
                return Err("The control changed. Review again.".into());
            }
            terms.dispatch(self, ctx).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn authorization_is_for_one_destination_and_quote() {
        let snapshot = |total: &str, party: &str| Terms(json!({"terms":[total],"targets":[party]}));
        let old = snapshot("$17.99 USD", "ada@example.test");
        assert!(old.unchanged(&snapshot("$17.99 USD", "ada@example.test")));
        for next in ["$19.99 USD", "$17.99 CAD", ""] {
            assert!(!old.unchanged(&snapshot(next, "ada@example.test")));
        }
        assert!(!old.unchanged(&snapshot("$17.99 USD", "other@example.test")));
    }
}
