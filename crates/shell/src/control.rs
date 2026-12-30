//! Review before dispatch, evidence before a completion claim, receipts after.
use super::*;
use agent_core::control::Plan;
use chats::operations::Operation;
use gpui::AnyElement;

const NOT_CONFIRMED: &str = "(Not confirmed: no receipt supports this. Check the destination before trying again.)";
const DECLINED: &str = "(Not confirmed: the receipt shows this was declined or stopped before submission.)";
const FAILED: &str = "(Not confirmed: the receipt shows the action failed. Check it for details.)";
const NOT_COMPLETE: &str = "(Completion is not confirmed. Check the receipt.)";

/// A note for a sentence that says something was paid, sent or changed
/// when this turn's receipts don't show it. The sentence itself is shown
/// as the agent wrote it; the note goes after it.
fn claim_note(text: &str, actions: &[&Operation]) -> Option<&'static str> {
    if actions.iter().any(|o| o.stage() != "confirmed")
        && matches!(
            text.trim().trim_end_matches(['!', '.']).to_lowercase().as_str(),
            "done" | "all done" | "success" | "completed" | "all set"
        )
    {
        return Some(NOT_COMPLETE);
    }
    let lower = text.to_lowercase().replace(['*', '_', '`'], "");
    // In a read-only turn, an article byline describes authorship. Remove
    // only that verb from the classifier, preserving any other claims.
    let byline = lower.split_once("written by ").is_some_and(|(prefix, author)| {
        let prefix = prefix.trim().trim_end_matches(" was").trim_end_matches(" is")
            .trim_end_matches([',', ':', '—']).trim();
        let subject = prefix.strip_prefix("the ").unwrap_or(prefix);
        let subject = [" on ", " in ", " from "].iter()
            .filter_map(|p| subject.rsplit_once(p).map(|(s, _)| s))
            .find(|s| s.ends_with(['"', '”']) || *s == "article")
            .unwrap_or(subject);
        let quoted = |s: &str| (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('“') && s.ends_with('”'));
        let article = matches!(subject, "article" | "piece" | "story" | "it")
            || quoted(subject) || subject.strip_prefix("article ").or_else(|| subject.strip_prefix("article, ")).is_some_and(|s| quoted(s.trim()));
        article && !matches!(author.split_whitespace().next().unwrap_or("").trim_end_matches(['.', ',']), "me" | "us")
    });
    let lower = if byline && actions.is_empty() {
        lower.replacen("written by ", "authored by ", 1)
    } else {
        lower
    };
    let words = lower.split(|c: char| !c.is_alphanumeric()).collect::<Vec<_>>();
    let claims = [
        (
            "payment",
            ["paid", "purchased", "ordered", "charged", "booked", "placed"],
        ),
        (
            "message",
            ["sent", "emailed", "published", "posted", "delivered", "submitted"],
        ),
        (
            "change",
            ["saved", "written", "updated", "deleted", "changed", "created"],
        ),
    ];
    for (kind, verbs) in claims {
        let claimed = verbs.iter().any(|w| words.contains(w))
            || (kind == "payment"
                && [
                    "payment successful",
                    "payment was successful",
                    "payment is successful",
                    "order confirmed",
                    "order was confirmed",
                    "booking was confirmed",
                    "reservation confirmed",
                    "your confirmation number",
                    "your order went through",
                    "booking confirmed",
                    "payment complete",
                ]
                .iter()
                .any(|s| lower.contains(s)))
            || (kind == "message" && lower.contains("delivery confirmed"));
        if !claimed {
            continue;
        }
        let relevant = actions
            .iter()
            .filter(|o| match kind {
                "payment" => o.tool == "payment",
                "message" => o.tool == "gmail_send_email" || o.tool == "browser_click",
                _ => o.tool == "page_save" || o.tool.starts_with("file_") || o.tool.starts_with("calendar_") || o.tool == "browser_click",
            })
            .collect::<Vec<_>>();
        if !relevant.is_empty() && relevant.iter().all(|o| o.stage() == "confirmed") {
            continue;
        }
        let personal = [
            "i ",
            "i've ",
            "i’m ",
            "your ",
            "we ",
            "successfully",
            "done",
            "has been",
            "was ",
            "payment",
            "order ",
            "booking",
            "email",
            "message",
            "reservation",
            "file ",
            "quote ",
            "tickets ",
        ]
        .iter()
        .any(|s| lower.contains(s))
            || verbs.iter().any(|s| lower.trim().starts_with(s))
            || lower.contains("confirmed")
            || lower.contains("successful");
        if !personal && actions.is_empty() {
            continue;
        }
        // A nearby negation only qualifies that claim. "I paid, not you"
        // and a second affirmative clause must not slip through.
        let tokens = words.iter().filter(|w| !w.is_empty()).copied().collect::<Vec<_>>();
        let mentions = tokens
            .iter()
            .enumerate()
            .filter(|(_, word)| verbs.contains(word))
            .collect::<Vec<_>>();
        if !mentions.is_empty()
            && mentions.iter().all(|(i, _)| {
                let prefix = &tokens[i.saturating_sub(4)..*i];
                prefix.iter().any(|w| {
                    matches!(
                        *w,
                        "not" | "never" | "isn" | "wasn" | "hasn" | "nothing" | "no" | "cannot" | "couldn" | "didn"
                    )
                }) && !prefix.iter().any(|w| matches!(*w, "but" | "however" | "yet"))
            })
        {
            continue;
        }
        return Some(match relevant.last().map(|o| o.stage()) {
            Some("declined" | "withdrawn") => DECLINED,
            Some("failed") => FAILED,
            _ => NOT_CONFIRMED,
        });
    }
    None
}

fn sentence_end(text: &str) -> Option<usize> {
    text.match_indices(['.', '?', '!', '\n'])
        .find(|(i, c)| *c == "\n" || text[*i + 1..].starts_with(char::is_whitespace))
        .map(|(i, _)| i)
}

/// `text` with its note, if it needs one, placed after it (before a
/// closing line break).
fn with_note(text: &str, actions: &[&Operation]) -> String {
    let Some(note) = claim_note(text, actions) else { return text.to_owned() };
    let body = text.trim_end();
    format!("{body} {note}{}", &text[body.len()..])
}

impl Shell {
    /// Shows reply text as it arrives. When a sentence completes, it is
    /// checked against the turn's receipts and a note follows it if it
    /// claims something they don't show.
    pub(super) fn stream_agent_text(&mut self, t: &str) {
        let mut rest = t;
        while !rest.is_empty() {
            let held = self.chat.pending_sentence.len();
            self.chat.pending_sentence.push_str(rest);
            let Some(end) = sentence_end(&self.chat.pending_sentence) else {
                self.append_delta(rest);
                return;
            };
            // How much of `rest` belongs to the sentence that just ended.
            let cut = (end + 1).saturating_sub(held);
            let sentence: String = self.chat.pending_sentence[..=end].to_owned();
            self.chat.pending_sentence.clear();
            let line_break = sentence.ends_with('\n') && cut > 0;
            self.append_delta(&rest[..cut - usize::from(line_break)]);
            self.append_note_for(&sentence);
            if line_break {
                self.append_delta("\n");
            }
            rest = &rest[cut..];
        }
    }

    /// Adds the note for `sentence`, which is already on screen. The same
    /// note appears once per reply.
    pub(super) fn append_note_for(&mut self, sentence: &str) {
        let Some(note) = self.claim_note(sentence) else { return };
        if self.chat.streaming.and_then(|i| self.chat.items.get(i)).is_some_and(|item| item.text.contains(note)) {
            return;
        }
        self.append_delta(&format!(" {note}"));
    }

    fn turn_receipts(&self) -> Vec<&Operation> {
        let item = self
            .chat.items
            .iter()
            .rev()
            .find(|i| i.kind == ItemKind::User)
            .and_then(|i| i.db);
        self.chat.receipts.iter().filter(|a| a.item == item).collect()
    }

    fn claim_note(&self, text: &str) -> Option<&'static str> {
        claim_note(text, &self.turn_receipts())
    }

    /// A whole piece of text (a progress note) with its note, if any.
    pub(super) fn reviewed_text(&self, text: &str) -> String {
        with_note(text, &self.turn_receipts())
    }

    pub(super) fn review(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let site = site_of(&self.chat.browser.read(cx).location().0).unwrap_or_default();
        let Some(mut plan) = Plan::preview(text, site) else {
            return false;
        };
        self.sidebar.open = true;
        self.tab = SidebarTab::Chat;
        self.chat_list_open = false;
        let test = test_hooks::var("UNIBROW_TEST_PLAN");
        if let Some(omit) = test.as_deref().and_then(|s| s.strip_prefix("omit:")) {
            for (step, on) in &mut plan.steps {
                if step.to_lowercase().contains(omit) {
                    *on = false;
                }
            }
        }
        self.preview = Some(plan);
        self.scroll_to_bottom();
        if test.is_some() {
            self.begin_reviewed(cx);
        }
        cx.notify();
        true
    }

    fn begin_reviewed(&mut self, cx: &mut Context<Self>) {
        if self.chat.busy || self.preview.as_ref().is_none_or(|p| p.steps.iter().all(|s| !s.1)) {
            return;
        }
        self.chat.reviewed = self.preview.take().unwrap();
        let text = self.chat.reviewed.instruction();
        self.prepare_message(share::Request { display: Some(text.clone()), text, page: None, site: None }, cx);
        self.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn preview_card(&self, plan: &Plan, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .text_sm()
            .rounded_md()
            .bg(rgb(theme::RAISED))
            .child("Review the plan")
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(format!(
                "{} · {}",
                self.chat.settings.backend.label(),
                plan.destinations()
            )));
        for (i, (step, on)) in plan.steps.iter().enumerate() {
            card = card.child(
                div()
                    .id(("plan-step", i))
                    .cursor_pointer()
                    .text_color(rgb(if *on { theme::FG } else { theme::MUTED }))
                    .child(format!("{}  {}", if *on { "✓" } else { "○" }, Plan::label(step)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.preview.as_mut().and_then(|p| p.steps.get_mut(i)) {
                            s.1 = !s.1;
                        }
                        cx.notify();
                    })),
            );
        }
        let selected = plan.steps.iter().any(|s| s.1);
        card.child(
            div()
                .text_xs()
                .text_color(rgb(theme::MUTED))
                .child("Select a step to omit it. Sending and payment still require separate decisions."),
        )
        .child(
            div()
                .flex()
                .gap_3()
                .when(selected, |d| {
                    d.child(
                        div()
                            .id("begin-plan")
                            .cursor_pointer()
                            .text_color(rgb(theme::ACCENT))
                            .child("Start selected steps")
                            .on_click(cx.listener(|this, _, _, cx| this.begin_reviewed(cx))),
                    )
                })
                .child(
                    div()
                        .id("drop-plan")
                        .cursor_pointer()
                        .child("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview = None;
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
    }

    pub(super) fn receipt_cards(&self, index: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.chat.items.get(index + 1).is_some_and(|i| i.kind != ItemKind::User) {
            return vec![];
        }
        let item = self.chat.items[..=index]
            .iter()
            .rev()
            .find(|i| i.kind == ItemKind::User)
            .and_then(|i| i.db);
        let mut out = vec![];
        for op in self.chat.receipts.iter().filter(|o| o.item == item) {
            let id = op.id.clone();
            let evidence = op.events.last().map(|v| v.1.clone()).unwrap_or_default();
            let hint = if op.tool == "payment" {
                "Check the merchant’s orders"
            } else if op.tool.starts_with("gmail_") {
                "Check Gmail Sent"
            } else if op.tool.starts_with("file_") {
                "Check Files or Changes"
            } else {
                "Check the destination"
            };
            let label = match op.tool.as_str() {
                "payment" => "Payment",
                "gmail_send_email" => "Email",
                "file_edit" => "Edit",
                "file_write" => "File",
                "browser_click" => "Browser action",
                "playbook_run" => "Replay",
                _ => "Change",
            };
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(rgb(theme::PANE))
                .text_xs()
                .child(
                    div()
                        .text_color(rgb(if op.unresolved() { theme::WARN } else { theme::chat::BODY }))
                        .child(format!("{label} · {} · {}", op.status(), op.target)),
                )
                .child(
                    div()
                        .text_color(rgb(theme::chat::SECONDARY))
                        .child(format!("{evidence} · {hint}")),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("evidence-{id}")))
                        .cursor_pointer()
                        .text_color(rgb(theme::ACCENT))
                        .child(format!("Evidence · {} {}", &id[..8], op.replay))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.history_sub = HistorySub::Trace;
                            this.operation_filter = Some(id.clone());
                            this.show_tab(SidebarTab::History, window, cx)
                        })),
                );
            if !op.history.is_empty() {
                let url = op.history.clone();
                card = card.child(
                    div()
                        .id(SharedString::from(format!("orders-{}", op.id)))
                        .cursor_pointer()
                        .child("Order history ↗")
                        .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx))),
                );
            }
            if op.tool == "payment" && op.unresolved() {
                let op = op.clone();
                card = card.child(
                    div()
                        .id(SharedString::from(format!("check-{}", op.id)))
                        .cursor_pointer()
                        .child("Check the open page for a receipt")
                        .on_click(cx.listener(move |this, _, _, cx| this.check_receipt(op.clone(), cx))),
                );
            }
            out.push(card.into_any_element());
        }
        out
    }

    pub(super) fn check_receipt(&mut self, op: Operation, cx: &mut Context<Self>) {
        let bridge = self.chat.bridge.clone();
        let chat = self.chat.chat_id;
        let job = cx.background_spawn(async move {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            rt.block_on(rail_browser::tools::order_receipt(&bridge, &op.checkout, &op.history))
        });
        cx.spawn(async move |this, cx| {
            let receipt = job.await;
            let _ = this.update(cx, |s, cx| {
                if chat != s.chat.chat_id {
                    return;
                }
                if let Some(proof) = receipt {
                    use rail_browser::tools::PaymentEvidence;
                    let (stage, evidence) = match proof {
                        PaymentEvidence::Paid(text) => ("confirmed", text),
                        PaymentEvidence::Declined(text) => ("failed", text),
                    };
                    if s.chats.advance(&op.id, stage, &evidence).is_ok() {
                        s.chat.trace.push(Kind::Info, format!("Operation {} {stage}", op.id), Some(evidence));
                        s.chat.receipts = s.chats.operations(chat).unwrap_or_default();
                    }
                } else {
                    s.chat.trace
                        .push(Kind::Info, format!("Operation {} still unresolved", op.id), None);
                    s.notice("No matching receipt on this page. Check order history before retrying.".into());
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unverified_claims_get_a_note() {
        for (tool, claim) in [
            ("payment", "I paid $17.99."),
            ("payment", "Tickets booked!"),
            ("gmail_send_email", "Email sent."),
            ("file_edit", "Quote saved."),
        ] {
            assert!(claim_note(claim, &[]).is_some());
            for phase in [
                "proposed",
                "approved",
                "submitted",
                "declined",
                "unknown",
                "failed",
                "withdrawn",
            ] {
                let op = Operation {
                    tool: tool.into(),
                    events: vec![(phase.into(), String::new())],
                    ..Default::default()
                };
                assert!(claim_note(claim, &[&op]).is_some());
                assert!(claim_note("Done!", &[&op]).is_some());
            }
            let mut op = Operation {
                tool: tool.into(),
                events: vec![("confirmed".into(), "receipt".into())],
                ..Default::default()
            };
            assert!(claim_note(claim, &[&op]).is_none());
            let confirmed = op.clone();
            op.events.push(("failed".into(), String::new()));
            assert!(claim_note(claim, &[&confirmed, &op]).is_some());
        }
    }
    #[test]
    fn reading_an_article_byline_is_not_a_write_receipt() {
        let byline = "The article was written by **Mira Castellanos**.";
        assert!(claim_note(byline, &[]).is_none());
        for variant in [r#"The article **"Why bass necks move"** on the Unibrow Test Journal was written by **Mira Castellanos** and dated March 14, 2026."#,
                        "It was written by Mira Castellanos.", "The article, “Why bass necks move,” was written by Mira Castellanos.",
                        "“Why bass necks move” was written by Mira Castellanos.", "The article is written by Mira Castellanos."] {
            assert!(claim_note(variant, &[]).is_none());
        }
        assert!(claim_note("It was written by me.", &[]).is_some());
        let titled = r#"The article **"Why bass necks move" was written by Mira Castellanos** (dated March 14, 2026)."#;
        assert!(claim_note(titled, &[]).is_none());
        for claim in [
            "The file was written by me.",
            "The article was written by Mira and I saved your file.",
            "The article was written by Mira and the payment was successful.",
            "The article was written by Mira and I sent your email.",
        ] {
            assert!(claim_note(claim, &[]).is_some());
        }
        let op = Operation { tool: "file_edit".into(), ..Default::default() };
        assert!(claim_note(byline, &[&op]).is_some());
    }

    #[test]
    fn unrelated_receipts_do_not_confirm_payments_or_messages() {
        for (tool, claim) in [
            ("calendar_create", "I paid for the booking."),
            ("gmail_create_draft", "I sent your email."),
            ("file_write", "Your confirmation number is A-123."),
        ] {
            let receipt = Operation {
                tool: tool.into(),
                events: vec![("confirmed".into(), "receipt".into())],
                ..Default::default()
            };
            assert!(claim_note(claim, &[&receipt]).is_some());
        }
    }

    #[test]
    fn the_sentence_is_kept_and_the_note_follows_it() {
        let text = with_note("I paid and the order was confirmed ABC-456.", &[]);
        assert!(text.starts_with("I paid and the order was confirmed ABC-456. (Not confirmed"));
        // The note goes before a closing line break, not on the next line.
        let line = with_note("- Email sent.\n", &[]);
        assert!(line.starts_with("- Email sent. (Not confirmed") && line.ends_with(")\n"));
        assert_eq!(with_note("Reference ABC-456.", &[]), "Reference ABC-456.");
        let failed = Operation { tool: "payment".into(), events: vec![("failed".into(), String::new())], ..Default::default() };
        assert!(with_note("I paid $20.", &[&failed]).contains("the action failed"));
        let declined = Operation { tool: "payment".into(), events: vec![("declined".into(), String::new())], ..Default::default() };
        assert!(with_note("I paid $20.", &[&declined]).contains("declined or stopped"));
    }

    #[test]
    fn streamed_fragments_hold_the_claim_and_decimal_together() {
        assert_eq!(sentence_end("I have se"), None);
        assert_eq!(sentence_end("I have sent"), None);
        assert_eq!(sentence_end("Paid $17.99."), None);
        assert_eq!(sentence_end("Paid $17.99. More"), Some(11));
        assert!(claim_note("I paid $20, not $21.", &[]).is_some());
        assert!(claim_note("The order was not placed.", &[]).is_none());
    }
}
