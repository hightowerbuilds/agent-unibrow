//! Boundaries reviewed before an agent turn and the durable dispatch record.
use super::AgentEvent;
use chats::{ChatId, Chats, operations::Operation};
use router::{CheckoutQuote, ToolResult, Verification};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default, Debug)]
pub struct Plan {
    /// Set only from the local UI, never from model arguments.
    pub read_exception: bool,
    pub steps: Vec<(String, bool)>,
    pub site: String,
    original: String,
}

fn verb(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "email" | "mail" | "send" | "message" | "post" | "publish" | "invite" | "share" | "draft" => Some("Message"),
        "buy" | "checkout" | "pay" | "purchase" | "order" | "book" | "reserve" => Some("Purchase or booking"),
        "write" | "save" | "edit" | "delete" | "move" | "create" | "append" | "rename" | "update" | "change"
        | "file_write" | "file_edit" => Some("Change"),
        "read" | "open" | "find" | "look" | "check" | "compare" | "get" | "search" | "review" | "visit"
        | "summarize" | "report" => Some("Read"),
        _ => None,
    }
}
fn kind(text: &str) -> &'static str {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .find_map(verb)
        .unwrap_or("Read")
}

impl Plan {
    pub fn preview(text: &str, site: String) -> Option<Self> {
        // Keep quoted content intact. A conjunction in a filename, subject
        // or requested literal is not a step boundary.
        let mut start = 0;
        let mut quote = None;
        let mut steps = vec![];
        let lower = text.to_ascii_lowercase();
        for (i, ch) in text.char_indices() {
            if i < start {
                continue;
            }
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                continue;
            }
            if ch == '"' || ch == '`' || ch == '“' || (ch == '\'' && (i == 0 || text[..i].ends_with(' '))) {
                quote = Some(if ch == '“' { '”' } else { ch });
                continue;
            }
            for sep in [
                ", and then ",
                " and then ",
                ", then ",
                " then ",
                ", and ",
                " and ",
                ", ",
                "; ",
                ". ",
                "\n",
            ] {
                if !lower[i..].starts_with(sep) {
                    continue;
                }
                let next = i + sep.len();
                let first = lower[next..]
                    .trim_start_matches(|c: char| !c.is_alphabetic())
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if verb(first).is_none() {
                    continue;
                }
                let step = text[start..i].trim();
                if !step.is_empty() {
                    steps.push((step.to_owned(), true));
                }
                start = next;
                break;
            }
        }
        steps.push((text[start..].trim().to_owned(), true));
        if steps.len() < 2 {
            return None;
        }
        Some(Self {
            read_exception: false,
            steps,
            site,
            original: text.into(),
        })
    }
    pub fn label(text: &str) -> String {
        format!("{} · {text}", kind(text))
    }
    pub fn destinations(&self) -> String {
        let mut places = Vec::new();
        if !self.site.is_empty() {
            places.push(self.site.clone());
        }
        for (step, on) in &self.steps {
            if !on {
                continue;
            }
            for word in step.split_whitespace() {
                if let Ok(url) = url::Url::parse(word)
                    && let Some(host) = url.host_str()
                {
                    places.push(host.to_string());
                }
            }
            if kind(step) == "Message" {
                places.push("Mail or messaging account · verify recipients".into());
            }
            if step.to_ascii_lowercase().contains("calendar") {
                places.push("Calendar account".into());
            }
            if kind(step) == "Change" {
                places.push("Files or site changes".into());
            }
        }
        places.sort();
        places.dedup();
        if places.is_empty() {
            "No destination specified".into()
        } else {
            places.join(" · ")
        }
    }
    pub fn instruction(&self) -> String {
        if self.steps.iter().all(|s| s.1) {
            return self.original.clone();
        }
        format!(
            "Only perform the following reviewed steps. Ask before expanding scope. Normal approvals still apply.\n{}",
            self.steps
                .iter()
                .filter(|s| s.1)
                .map(|s| s.0.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
    /// Reads can support other steps, except mail reads when the user
    /// explicitly removed messaging from the plan.
    pub(crate) fn excludes(&self, tool: &dyn router::Tool) -> bool {
        !self.steps.is_empty()
            && (tool.effect() != router::Effect::Read || tool.name().starts_with("gmail_"))
            && self.omitted(tool.name(), "")
    }

    pub fn omitted(&self, name: &str, description: &str) -> bool {
        let category = if name.starts_with("gmail_") {
            "Message"
        } else if name.starts_with("file_") {
            "Change"
        } else if name.starts_with("shop_") {
            "Purchase or booking"
        } else {
            kind(description.lines().next().unwrap_or_default())
        };
        self.steps.iter().any(|(s, on)| !*on && kind(s) == category)
            && !self.steps.iter().any(|(s, on)| *on && kind(s) == category)
    }
    pub fn expanded(&self, name: &str, site: Option<&str>, input: &serde_json::Value) -> bool {
        if self.steps.is_empty() {
            return false;
        }
        let allowed = self.instruction().to_lowercase();
        let sites = allowed
            .split_whitespace()
            .filter_map(|t| {
                url::Url::parse(t.trim_matches(|c: char| matches!(c, ',' | '.' | '(' | ')')))
                    .ok()?
                    .host_str()
                    .map(str::to_owned)
            })
            .collect::<Vec<_>>();
        let new_site = |s: &str| s != self.site && !sites.iter().any(|host| host == s);
        if site.is_some_and(new_site) {
            return true;
        }
        if let Some(url) = input["url"].as_str().and_then(|u| url::Url::parse(u).ok())
            && url.host_str().is_some_and(new_site)
        {
            return true;
        }
        if name.starts_with("file_") {
            for key in ["path", "from", "to", "destination"] {
                if let Some(path) = input[key].as_str()
                    && !self
                        .instruction()
                        .split_whitespace()
                        .any(|t| t.trim_matches(|c: char| matches!(c, ',' | '.' | '\"' | '\'' | '`')) == path)
                {
                    return true;
                }
            }
        }
        if let Some(target) = input["site"].as_str()
            && new_site(target)
        {
            // UCP accepts a bare domain or URL and routes by host. A model
            // may copy the open page's origin into the site argument.
            let same_store = name.starts_with("shop_") && url::Url::parse(target).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.username().is_empty() && u.password().is_none()
                    && u.path() == "/" && u.query().is_none() && u.fragment().is_none()
                    && u.host_str().is_some_and(|host| !new_site(host))
            });
            if !same_store {
                return true;
            }
        }
        if let Some(account) = input["calendar"].as_str()
            && !allowed.contains(&account.to_lowercase())
        {
            return true;
        }
        name.starts_with("gmail_") && !self.steps.iter().any(|(s, on)| *on && kind(s) == "Message")
    }
}

#[derive(Clone, Default)]
pub struct Control {
    pub journal: Option<(Arc<Chats>, ChatId)>,
    pub plan: Arc<Mutex<Plan>>,
    pub quote: Arc<Mutex<Option<CheckoutQuote>>>,
}

pub struct Action {
    db: Arc<Chats>,
    sender: async_channel::Sender<AgentEvent>,
    pub id: String,
    payment: bool,
    phase: &'static str,
}

impl Control {
    pub fn unresolved(&self, tool: &str) -> bool {
        self.journal.as_ref().is_some_and(|(db, chat)| {
            db.operations(*chat)
                .map_or(true, |ops| ops.iter().any(|o| o.tool == tool && o.unresolved()))
        })
    }
    pub fn begin(&self, op: Operation, sender: &async_channel::Sender<AgentEvent>) -> Result<Option<Action>, String> {
        let Some((db, chat)) = &self.journal else {
            return Ok(None);
        };
        // The model cannot turn a lost reply into a second delivery. A new
        // user request can reopen the decision with an explicit warning.
        if op.tool == "gmail_send_email" || op.tool.starts_with("file_") {
            let item = db.last_user_item(*chat);
            let prior = db.operations(*chat).map_err(|_| "Cannot check prior submissions.")?;
            if prior.iter().any(|o| {
                o.tool == op.tool
                    && o.target == op.target
                    && o.item == item
                    && (o.unresolved() || (op.tool == "gmail_send_email" && o.stage() == "confirmed"))
            }) {
                return Err("Already submitted. Check the destination before a new request.".into());
            }
        }
        let id = db
            .propose(*chat, &op)
            .map_err(|_| "Cannot save this proposal. No action taken.")?;
        let action = Action {
            db: db.clone(),
            sender: sender.clone(),
            id,
            payment: op.tool == "payment",
            phase: "proposed",
        };
        action.notify(&format!("{} {}", op.tool, op.replay));
        Ok(Some(action))
    }
}

impl Action {
    fn notify(&self, detail: &str) {
        let _ = self.sender.try_send(AgentEvent::Operation {
            id: self.id.clone(),
            phase: self.phase,
            detail: detail.to_owned(),
        });
    }
    pub fn record(&mut self, stage: &'static str, evidence: &str) -> Result<(), String> {
        self.db
            .advance(&self.id, stage, evidence)
            .map_err(|_| "Action history unavailable. Check the result before continuing.")?;
        self.phase = stage;
        self.notify(evidence);
        Ok(())
    }
    pub fn finish(&mut self, result: &ToolResult) {
        if self.phase != "submitted" {
            return;
        }
        let (stage, reason) = match result {
            Ok(out) => match &out.verification {
                Some(Verification::MerchantOrder(detail)) => ("confirmed", detail.as_str()),
                Some(Verification::Confirmed(_)) if self.payment => {
                    ("unknown", "Check the merchant receipt before retrying.")
                }
                Some(Verification::Confirmed(detail)) => ("confirmed", detail.as_str()),
                Some(Verification::Failed(detail)) => ("failed", detail.as_str()),
                Some(Verification::Pending) => ("unknown", "Still pending. Do not repeat."),
                None if !out.changes.is_empty() => ("confirmed", "Local change recorded"),
                None => ("unknown", "No independent receipt. Check the destination."),
            },
            Err(_) => ("unknown", "The response was lost or incomplete. Check before retrying."),
        };
        let _ = self.record(stage, reason);
    }
}

impl Drop for Action {
    fn drop(&mut self) {
        match self.phase {
            "approved" | "proposed" => {
                let _ = self.record("withdrawn", "No dispatch");
            }
            "submitted" => {
                let _ = self.record("unknown", "Interrupted after dispatch");
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn store_origins_follow_the_reviewed_host() {
        let p = Plan::preview("Open the store and pay once", "localhost".into()).unwrap();
        let shop = "shop_checkout_start";
        let input = json!({"site":"http://localhost:12345"});
        assert!(!p.expanded(shop, None, &input));
        assert!(p.expanded("other_tool", None, &input));
        assert!(p.expanded(shop, Some("elsewhere.test"), &input));
        for value in ["http://localhost.evil.test", "https://localhost@other.test", "https://user@localhost",
                      "file://localhost", "https://localhost/path", "https://localhost?account=2"] {
            assert!(p.expanded(shop, None, &json!({"site":value})));
        }
    }

    #[test]
    fn review_removes_email_and_detects_scope_changes() {
        let mut p = Plan::preview(
            "Find a quote, save it to ~/quote.txt, then email it to user@example.test",
            "store.test".into(),
        )
        .unwrap();
        p.steps.last_mut().unwrap().1 = false;
        assert!(p.omitted("gmail_send_email", ""));
        assert!(!p.instruction().contains("user@example.test"));
        assert!(!p.expanded("file_write", None, &json!({"path":"~/quote.txt"})));
        assert!(p.expanded("file_write", None, &json!({"path":"~/second.txt"})));
        assert!(p.expanded("browser_open", None, &json!({"url":"https://other.test/"})));
        assert!(Plan::preview("Read this page", String::new()).is_none());
        assert!(Plan::preview("Save this line: Buy oat milk and stamps", String::new()).is_none());
        assert!(Plan::preview("Write 'buy and send' to notes", String::new()).is_none());
        let raw = "Find a quote and save exactly this text: Buy oat milk and stamps";
        assert_eq!(Plan::preview(raw, String::new()).unwrap().instruction(), raw);
    }
}
