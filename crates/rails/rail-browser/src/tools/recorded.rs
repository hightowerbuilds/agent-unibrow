//! What the agent does on focus sites, kept for their site maps (roadmap
//! 8.1). [`Recorded`] wraps the page-changing tools: after each successful
//! action it logs what was done, by role and name rather than by ref (refs
//! change between visits), plus the page before and after.
//!
//! The same way of naming an element finds it again when the page
//! re-rendered and its ref went stale ([`refind`]).

use super::Browser;
use browsing::Browsing;
use browsing::sitemap::{Step, Target};
use futures::future::BoxFuture;
use router::{Effect, Tool, ToolContext, ToolResult};
use serde_json::Value;
use std::sync::Arc;

/// One element line of the outline: `[e17] link "Name" -> …`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ElementLine {
    pub r: String,
    pub role: String,
    pub name: String,
}

pub(super) fn parse_line(line: &str) -> Option<ElementLine> {
    let t = line.trim_start();
    let rest = t.strip_prefix('[')?;
    let end = rest.find(']')?;
    let r = rest[..end].to_string();
    if !r.contains('e') || !r.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let rest = rest[end + 1..].trim_start();
    let role_end = rest.find([' ', '(']).unwrap_or(rest.len());
    let role = rest[..role_end].to_string();
    let after = &rest[role_end..];
    let name = after
        .find('"')
        .and_then(|q| after[q + 1..].find('"').map(|e| after[q + 1..q + 1 + e].to_string()))
        .unwrap_or_default();
    Some(ElementLine { r, role, name })
}

fn elements(lines: &[String]) -> Vec<ElementLine> {
    lines.iter().filter_map(|l| parse_line(l)).collect()
}

/// How to find the element `r` again: its role, name, and which of the
/// elements with that role and name it is.
fn target_for(lines: &[String], r: &str) -> Option<Target> {
    let els = elements(lines);
    let at = els.iter().position(|e| e.r == r)?;
    let el = &els[at];
    let nth = els[..at].iter().filter(|e| e.role == el.role && e.name == el.name).count();
    Some(Target { role: el.role.clone(), name: el.name.clone(), nth })
}

/// The role and name `r` had in the outline `lines`.
pub(super) fn seen_as(lines: &[String], r: &str) -> Option<(String, String)> {
    target_for(lines, r).map(|t| (t.role, t.name))
}

/// Where the element `r` from the outline `before` is in the outline
/// `after`, for a ref that went stale because the page re-rendered (7.3):
/// the element with the same role and name. Only exact matches count, and
/// only when the page has as many elements with that role and name as
/// before, so "the second Save button" still means the same one. Unnamed
/// elements aren't guessed at.
pub(super) fn refind(before: &[String], after: &[String], r: &str) -> Option<String> {
    let t = target_for(before, r)?;
    if t.name.trim().is_empty() {
        return None;
    }
    let same = |lines: &[String]| -> Vec<ElementLine> {
        elements(lines).into_iter().filter(|e| e.role == t.role && e.name == t.name).collect()
    };
    let now = same(after);
    (now.len() == same(before).len()).then(|| now.get(t.nth).map(|e| e.r.clone())).flatten()
}

/// Wraps a page-changing tool so its successful actions on focus sites are
/// logged for the site map.
pub struct Recorded {
    inner: Arc<dyn Tool>,
    b: Arc<Browser>,
    store: Arc<Browsing>,
}

impl Recorded {
    pub(super) fn wrap(inner: Arc<dyn Tool>, b: Arc<Browser>, store: Arc<Browsing>) -> Arc<dyn Tool> {
        Arc::new(Self { inner, b, store })
    }
}

/// The step an action is, from its input and the outline the agent saw.
fn step_for(tool: &str, input: &Value, lines: &[String]) -> Option<Step> {
    let target = |key: &str| input[key].as_str().and_then(|r| target_for(lines, r));
    let mut step = Step { action: String::new(), ..Default::default() };
    match tool {
        "browser_open" => {
            step.action = "open".into();
            step.value = Some(crate::normalize_address(input["url"].as_str()?));
        }
        "browser_click" => {
            // Right, middle and double clicks are rare in routes; keep it simple.
            if input["button"].as_str().is_some_and(|b| b != "left") || input["double"].as_bool() == Some(true) {
                return None;
            }
            step.action = "click".into();
            step.target = Some(target("ref")?);
        }
        "browser_type" => {
            step.action = "type".into();
            step.target = Some(target("ref")?);
            step.value = Some(input["text"].as_str()?.to_string());
            step.submit = input["submit"].as_bool().unwrap_or(false);
        }
        "browser_select" => {
            step.action = "select".into();
            step.target = Some(target("ref")?);
            step.value = Some(input["option"].as_str()?.to_string());
        }
        "browser_press" => {
            step.action = "press".into();
            step.value = Some(input["keys"].as_str()?.to_string());
        }
        "browser_fill_form" => {
            step.action = "fill".into();
            for f in input["fields"].as_array()? {
                let t = f["ref"].as_str().and_then(|r| target_for(lines, r))?;
                let v = match &f["value"] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                step.fields.push((t, v));
            }
        }
        "browser_back" => step.action = "back".into(),
        _ => return None,
    }
    Some(step)
}

impl Tool for Recorded {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }
    fn effect(&self) -> Effect {
        self.inner.effect()
    }
    fn describe_call(&self, input: &Value) -> String {
        self.inner.describe_call(input)
    }
    fn counterparties(&self, input: &Value) -> Vec<String> {
        self.inner.counterparties(input)
    }
    fn site_acted_on(&self, input: &Value) -> BoxFuture<'static, Option<String>> {
        self.inner.site_acted_on(input)
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        self.inner.call(input)
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let (inner, b, store) = (self.inner.clone(), self.b.clone(), self.store.clone());
        Box::pin(async move {
            let before = b.state().await.map(|s| s.url).unwrap_or_default();
            let lines = b.last_seen.lock().ok().and_then(|s| s.as_ref().map(|s| s.lines.clone())).unwrap_or_default();
            let step = step_for(inner.name(), &input, &lines);
            let out = inner.call_with(input, ctx).await;
            if let (Ok(_), Some(step)) = (&out, step) {
                let after = b.state().await.map(|s| s.url).unwrap_or_default();
                store.record_action(&before, &step, &after);
            }
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines() -> Vec<String> {
        [
            "heading(1) \"Bass nuts\"",
            "  [e5] searchbox \"Search\"",
            "  [e17] link \"TUSQ XL Jazz Bass nut\" -> http://x/p-tusq.html",
            "  [e24] link \"Bone Jazz Bass nut\" -> http://x/p-bone.html",
            "  [f1e8] button \"Add to cart\"",
            "  [e30] button \"Add to cart\"",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    #[test]
    fn lines_parse() {
        assert_eq!(
            parse_line("  [e17] link \"TUSQ\" -> http://x").unwrap(),
            ElementLine { r: "e17".into(), role: "link".into(), name: "TUSQ".into() }
        );
        assert_eq!(parse_line("[f1e8] button \"Go\"").unwrap().r, "f1e8");
        assert_eq!(parse_line("[e3] heading(2) \"Specs\"").unwrap().role, "heading");
        assert!(parse_line("text \"hello\"").is_none());
    }

    #[test]
    fn targets_record_nth() {
        let t = target_for(&lines(), "e30").unwrap();
        assert_eq!((t.role.as_str(), t.name.as_str(), t.nth), ("button", "Add to cart", 1));
    }

    #[test]
    fn stale_refs_are_found_again_by_role_and_name() {
        // The page re-rendered: same elements, new refs.
        let after: Vec<String> = lines().iter().map(|l| l.replace("[e", "[e10")).collect();
        assert_eq!(refind(&lines(), &after, "e24").as_deref(), Some("e1024"));
        assert_eq!(refind(&lines(), &after, "e30").as_deref(), Some("e1030"), "the second Add to cart stays the second");
        // One of two same-named buttons gone: which one is ambiguous.
        let fewer: Vec<String> = after.iter().filter(|l| !l.contains("[e1030]")).cloned().collect();
        assert!(refind(&lines(), &fewer, "e30").is_none());
        // Gone entirely, or renamed: no guessing.
        let renamed: Vec<String> = after.iter().map(|l| l.replace("Bone Jazz", "Bone Precision")).collect();
        assert!(refind(&lines(), &renamed, "e24").is_none());
        assert!(refind(&lines(), &after, "e99").is_none(), "never seen");
    }

    #[test]
    fn actions_become_steps() {
        let s = step_for("browser_type", &json!({"ref": "e5", "text": "TUSQ", "submit": true}), &lines()).unwrap();
        assert_eq!(s.action, "type");
        assert!(s.submit, "Enter after typing is part of the step");
        assert_eq!(s.target.unwrap().name, "Search");
        assert!(step_for("browser_click", &json!({"ref": "e99"}), &lines()).is_none(), "unknown ref");
        assert!(step_for("browser_click", &json!({"ref": "e17", "button": "right"}), &lines()).is_none());
        let f = step_for("browser_fill_form", &json!({"fields": [{"ref": "e5", "value": "x"}]}), &lines()).unwrap();
        assert_eq!(f.fields.len(), 1);
    }
}
