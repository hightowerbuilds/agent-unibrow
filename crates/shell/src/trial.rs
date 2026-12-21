//! A local annotation of the previous errand. Never add its note to chat
//! items, resumable context or the agent's steering queue.
use super::*;

fn outcome(text: &str, site: &str) -> Option<String> {
    let mut args = text.split_whitespace().skip(1);
    let status = args.next()?;
    let id = args.next()?;
    let (number, task) = id.strip_prefix('S')?.split_once('-')?;
    if !matches!(status, "done" | "helped" | "wrong" | "fail")
        || number.len() != 2
        || !number.bytes().all(|b| b.is_ascii_digit())
        || !(1..=20).contains(&number.parse::<u8>().ok()?)
        || !matches!(task, "1" | "2" | "3")
    {
        return None;
    }
    let note = args.collect::<Vec<_>>().join(" ");
    Some(serde_json::json!({"errand":id,"site":site,"outcome":status,"note":note}).to_string())
}

impl Shell {
    pub(super) fn trial_outcome(&mut self, text: &str, cx: &mut Context<Self>) {
        let site = site_of(&self.chat.browser.read(cx).location().0).unwrap_or_default();
        let has_request = self
            .chat.trace
            .entries()
            .iter()
            .rev()
            .take_while(|e| !(e.kind == Kind::Info && e.summary == "Trial outcome"))
            .any(|e| e.kind == Kind::User);
        let message = if self.chat.busy || self.jev.pending.is_some() {
            "Wait for the current task to finish before recording an outcome."
        } else if let Some(detail) = outcome(text, &site) {
            if !has_request {
                "No new errand to record in this chat."
            } else if self.chat.trace.recording() {
                self.chat.trace.push(Kind::Info, "Trial outcome", Some(detail));
                if self.chat.trace.recording() {
                    "Trial outcome saved locally."
                } else {
                    "Could not save the trial outcome."
                }
            } else {
                "Trace unavailable. No outcome saved."
            }
        } else {
            "Use /trial done S07-2 optional note. Outcomes are done, helped, fail and wrong."
        };
        self.notice(message.into());
        cx.notify();
    }
}

#[test]
fn trial_ids_are_bounded_and_notes_are_optional() {
    for s in [
        "/trial done S01-1",
        "/trial helped S20-3 my note",
        "/trial fail S03-2",
        "/trial wrong S10-2",
    ] {
        assert!(outcome(s, "example.test").is_some());
    }
    for s in [
        "/trial",
        "/trial ok S01-1",
        "/trial done S00-1",
        "/trial fail S21-3",
        "/trial fail S02-4",
    ] {
        assert!(outcome(s, "").is_none());
    }
}
