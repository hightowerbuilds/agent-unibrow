//! Review before dispatch, evidence before a completion claim, receipts after.
use super::*;
use agent_core::control::Plan;
use chats::operations::Operation;
use gpui::AnyElement;

fn guarded(text: &str, actions: &[&Operation]) -> String {
    if actions.iter().any(|o| o.stage() != "confirmed")
        && matches!(
            text.trim().trim_end_matches(['!', '.']).to_lowercase().as_str(),
            "done" | "all done" | "success" | "completed" | "all set"
        )
    {
        return "Completion is not confirmed. Check the receipt.".into();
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
        return match relevant.last().map(|o| o.stage()) {
            Some("declined" | "withdrawn") => "This action was declined or stopped before submission.".into(),
            Some("failed") => "The action failed. Check the receipt for details.".into(),
            _ => "This action is not confirmed. Check the destination before trying again.".into(),
        };
    }
    text.to_owned()
}

// An observed label explains what the user can see. A page can lie about
// success, so it never upgrades the receipt or restores an unsupported claim.
fn reviewed_sentence(text: &str, actions: &[&Operation], labels: &[String]) -> String {
    let checked = guarded(text, actions);
    if checked == text {
        return checked;
    }
    let matching = labels.iter().filter(|label| {
        text.split(|c: char| !c.is_alphanumeric() && c != '-').any(|s| s == label.as_str())
    }).map(String::as_str).collect::<Vec<_>>();
    let mut out = String::from(&text[..text.len() - text.trim_start().len()]);
    if !matching.is_empty() {
        out.push_str(&format!("The page displayed “{}”. ", matching.join("”, “")));
    }
    out.push_str(&checked);
    if text.ends_with('\n') { out.push('\n'); }
    out
}

fn sentence_end(text: &str) -> Option<usize> {
    text.match_indices(['.', '?', '!', '\n'])
        .find(|(i, c)| *c == "\n" || text[*i + 1..].starts_with(char::is_whitespace))
        .map(|(i, _)| i)
}

impl Shell {
    pub(super) fn stream_agent_text(&mut self, t: &str) {
        self.pending_sentence.push_str(t);
        while let Some(i) = sentence_end(&self.pending_sentence) {
            let sentence: String = self.pending_sentence.drain(..=i).collect();
            self.append_reviewed(&sentence);
        }
    }

    pub(super) fn append_reviewed(&mut self, sentence: &str) {
        let safe = self.reviewed_text(sentence);
        // Streaming can yield several unsupported assertions in succession.
        // Show the same warning only once, retaining new page references.
        if safe != sentence && let Some(previous) = self.streaming.and_then(|i| self.items.get(i))
            && previous.text.contains(safe.trim())
        {
            return;
        }
        self.append_delta(&safe);
    }

    pub(super) fn reviewed_text(&self, text: &str) -> String {
        let item = self
            .items
            .iter()
            .rev()
            .find(|i| i.kind == ItemKind::User)
            .and_then(|i| i.db);
        let actions = self.receipts.iter().filter(|a| a.item == item).collect::<Vec<_>>();
        reviewed_sentence(text, &actions, &self.page_labels)
    }

    pub(super) fn review(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let site = site_of(&self.browser.read(cx).location().0).unwrap_or_default();
        let Some(mut plan) = Plan::preview(text, site) else {
            return false;
        };
        self.sidebar_open = true;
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
        if self.busy || self.preview.as_ref().is_none_or(|p| p.steps.iter().all(|s| !s.1)) {
            return;
        }
        self.reviewed = self.preview.take().unwrap();
        let text = self.reviewed.instruction();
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
                self.settings.backend.label(),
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
        if self.items.get(index + 1).is_some_and(|i| i.kind != ItemKind::User) {
            return vec![];
        }
        let item = self.items[..=index]
            .iter()
            .rev()
            .find(|i| i.kind == ItemKind::User)
            .and_then(|i| i.db);
        let mut out = vec![];
        for op in self.receipts.iter().filter(|o| o.item == item) {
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
                        .text_color(rgb(if op.unresolved() { theme::WARN } else { theme::FG }))
                        .child(format!("{label} · {} · {}", op.status(), op.target)),
                )
                .child(
                    div()
                        .text_color(rgb(theme::MUTED))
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
        let bridge = self.bridge.clone();
        let chat = self.chat_id;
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
                if chat != s.chat_id {
                    return;
                }
                if let Some(proof) = receipt {
                    use rail_browser::tools::PaymentEvidence;
                    let (stage, evidence) = match proof {
                        PaymentEvidence::Paid(text) => ("confirmed", text),
                        PaymentEvidence::Declined(text) => ("failed", text),
                    };
                    if s.chats.advance(&op.id, stage, &evidence).is_ok() {
                        s.trace.push(Kind::Info, format!("Operation {} {stage}", op.id), Some(evidence));
                        s.receipts = s.chats.operations(chat).unwrap_or_default();
                    }
                } else {
                    s.trace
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
    fn unverified_claims_are_never_displayed() {
        for (tool, claim) in [
            ("payment", "I paid $17.99."),
            ("payment", "Tickets booked!"),
            ("gmail_send_email", "Email sent."),
            ("file_edit", "Quote saved."),
        ] {
            assert_ne!(guarded(claim, &[]), claim);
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
                assert_ne!(guarded(claim, &[&op]), claim, "{phase}");
                assert_ne!(guarded("Done!", &[&op]), "Done!");
            }
            let mut op = Operation {
                tool: tool.into(),
                events: vec![("confirmed".into(), "receipt".into())],
                ..Default::default()
            };
            assert_eq!(guarded(claim, &[&op]), claim);
            let confirmed = op.clone();
            op.events.push(("failed".into(), String::new()));
            assert_ne!(guarded(claim, &[&confirmed, &op]), claim);
        }
    }
    #[test]
    fn reading_an_article_byline_is_not_a_write_receipt() {
        let byline = "The article was written by **Mira Castellanos**.";
        assert_eq!(guarded(byline, &[]), byline);
        for variant in [r#"The article **"Why bass necks move"** on the Unibrow Test Journal was written by **Mira Castellanos** and dated March 14, 2026."#,
                        "It was written by Mira Castellanos.", "The article, “Why bass necks move,” was written by Mira Castellanos.",
                        "“Why bass necks move” was written by Mira Castellanos.", "The article is written by Mira Castellanos."] {
            assert_eq!(guarded(variant, &[]), variant);
        }
        assert_ne!(guarded("It was written by me.", &[]), "It was written by me.");
        let titled = r#"The article **"Why bass necks move" was written by Mira Castellanos** (dated March 14, 2026)."#;
        assert_eq!(guarded(titled, &[]), titled);
        for claim in [
            "The file was written by me.",
            "The article was written by Mira and I saved your file.",
            "The article was written by Mira and the payment was successful.",
            "The article was written by Mira and I sent your email.",
        ] {
            assert_ne!(guarded(claim, &[]), claim);
        }
        let op = Operation { tool: "file_edit".into(), ..Default::default() };
        assert_ne!(guarded(byline, &[&op]), byline);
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
            assert_ne!(guarded(claim, &[&receipt]), claim);
        }
    }

    #[test]
    fn page_labels_do_not_authorize_completion() {
        let labels = ["ABC-456".into(), "DELETED".into()];
        let text = reviewed_sentence("I paid and the order was confirmed ABC-456.", &[], &labels);
        assert!(text.contains("ABC-456") && text.contains("not confirmed"));
        assert!(!text.contains("I paid") && !text.contains("DELETED"));
        assert!(!reviewed_sentence("I paid ABC-4567.", &[], &labels).contains("ABC-"));
        assert_eq!(reviewed_sentence("Reference ABC-456.", &[], &labels), "Reference ABC-456.");
    }

    #[test]
    fn streamed_fragments_hold_the_claim_and_decimal_together() {
        assert_eq!(sentence_end("I have se"), None);
        assert_eq!(sentence_end("I have sent"), None);
        assert_eq!(sentence_end("Paid $17.99."), None);
        assert_eq!(sentence_end("Paid $17.99. More"), Some(11));
        assert_ne!(guarded("I paid $20, not $21.", &[]), "I paid $20, not $21.");
        assert_eq!(guarded("The order was not placed.", &[]), "The order was not placed.");
    }
}
