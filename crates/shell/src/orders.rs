//! Focus shortcuts never delegate to a model or click a merchant control.
use super::*;
use rail_browser::tools::orders::{self, Request};

const PROPOSAL: &str = "reorder_proposal";

impl Shell {
    fn read_order(
        &self,
        url: String,
        id: String,
        terms: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<serde_json::Value, String>> {
        let bridge = self.chat.bridge.clone();
        let store = self.store.clone();
        cx.background_spawn(async move {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(orders::read(&bridge, &store, &url, &id, terms))
        })
    }

    pub(super) fn order_shortcut(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let request = orders::parse(text);
        if request.is_none() && self.order_task.is_none() {
            return false;
        }
        if self.chat.busy || self.preview.is_some() || self.order_task.is_some() {
            self.input.update(cx, |i, cx| i.set_text(text, cx));
            self.notice("Finish or stop the current request first.".into());
            return true;
        }
        self.chat.can_continue = false;
        self.chat_list_open = false;
        self.chat.trace.push(Kind::User, "Local order request", None);
        self.push(ItemKind::User, text.to_owned());
        let (action, id) = match request.unwrap() {
            Ok(r) => r,
            Err(e) => {
                self.end_order(e, cx);
                return true;
            }
        };
        if self.strict_reads() && action != Request::Status {
            self.end_order("Strict reads allow order status only. No changes made.".into(), cx);
            return true;
        }
        let url = self.chat.browser.read(cx).location().0;
        if !site_of(&url).is_some_and(|s| self.store.is_focused(&s)) {
            self.end_order("Open the order history on a Focus site first.".into(), cx);
            return true;
        }
        self.start_metrics("Order", cx);
        self.chat.routes.tool("order_read");
        self.set_busy(true, "Reading order history…", cx);
        let job = self.read_order(url.clone(), id.clone(), matches!(action, Request::Proposal(_)), cx);
        self.order_task = Some(cx.spawn(async move |this, cx| {
            let snapshot = job.await;
            let Ok(Some((op, answer, before, description))) = this.update(cx, |s, cx| {
                let order = match snapshot {
                    Ok(v) if s.order_page(&url, cx) => v,
                    Err(e) => {
                        s.chat.routes.failed();
                        s.end_order(e, cx);
                        return None;
                    }
                    _ => {
                        s.end_order("Page changed. Check the order again.".into(), cx);
                        return None;
                    }
                };
                let status = order["value"].as_str().unwrap();
                let Request::Proposal(qty) = action else {
                    let mut message = format!("Order {id} · {status}\n{url}");
                    if action == Request::Watch {
                        let result = s.watch_order(&url, &id, status).unwrap_or_else(|e| e);
                        message.push_str(&format!("\n{result}"));
                    }
                    s.end_order(message, cx);
                    return None;
                };
                let proposal = match orders::proposal(&order, &id, qty) {
                    Ok(p) => p,
                    Err(e) => {
                        s.end_order(e, cx);
                        return None;
                    }
                };
                let description = router::privacy::redact(&format!("{proposal}\n{url}"));
                let Ok(op) = s.chats.propose(
                    s.chat.chat_id,
                    &chats::operations::Operation {
                        tool: PROPOSAL.into(),
                        target: description.clone(),
                        ..Default::default()
                    },
                ) else {
                    s.end_order("Action history is unavailable. No proposal saved.".into(), cx);
                    return None;
                };
                s.order_operation = Some(op.clone());
                let (respond, answer) = futures::channel::oneshot::channel();
                s.on_event(
                    AgentEvent::ApprovalNeeded {
                        id: op.clone(),
                        name: PROPOSAL.into(),
                        description: description.clone(),
                        reason: "Save this proposal in chat only? Review merchant, price and quantity.".into(),
                        image: None,
                        kind: "",
                        respond,
                    },
                    cx,
                );
                Some((op, answer, order, description))
            }) else {
                return;
            };
            let approval = answer.await.unwrap_or(Approval::Deny);
            let Ok(Some(recheck)) = this.update(cx, |s, cx| {
                // Stop drops the sender. Its late callback must not finish twice.
                if s.order_operation.as_ref() != Some(&op) {
                    return None;
                }
                s.on_event(
                    AgentEvent::ApprovalDecided {
                        id: op.clone(),
                        name: PROPOSAL.into(),
                        approval,
                    },
                    cx,
                );
                if !matches!(approval, Approval::Approve) {
                    let _ = s.chats.advance(&op, "declined", "");
                    s.end_order("Proposal declined. No order placed.".into(), cx);
                    return None;
                }
                if !s.order_page(&url, cx) || s.chats.advance(&op, "approved", "").is_err() {
                    s.end_order("Review the order again. No proposal saved.".into(), cx);
                    return None;
                }
                s.chat.routes.tool("order_read");
                Some(s.read_order(url.clone(), id, true, cx))
            }) else {
                return;
            };
            let after = recheck.await;
            let _ = this.update(cx, |s, cx| {
                if s.order_operation.as_ref() != Some(&op) {
                    return;
                }
                if !s.order_page(&url, cx) || after.as_ref().ok() != Some(&before) {
                    s.end_order(
                        "The order page or terms changed. Review them again. No purchase.".into(),
                        cx,
                    );
                    return;
                }
                if s.chats
                    .advance(&op, "submitted", "Local proposal only")
                    .and_then(|_| {
                        s.chats
                            .advance(&op, "confirmed", "Local proposal saved in action history. No purchase.")
                    })
                    .is_err()
                {
                    s.end_order("Check action history. No purchase.".into(), cx);
                    return;
                }
                s.end_order(description, cx);
            });
        }));
        true
    }

    fn watch_order(&self, url: &str, id: &str, status: &str) -> Result<String, String> {
        if self
            .store
            .watches()
            .iter()
            .any(|w| w.kind == "order" && w.url == url && w.selector.as_deref() == Some(id))
        {
            return Ok("Watch already saved. Manage it in Long Cron.".into());
        }
        let key = self.store.add_watch(&browsing::NewWatch {
            url: url.into(),
            label: format!("Order {id}"),
            kind: "order".into(),
            selector: Some(id.into()),
            needle: None,
            when: "changes".into(),
            every_min: 60,
        })?;
        self.store.record_watch_check(key, Ok(status.into()));
        Ok("Watching status hourly.".into())
    }

    fn order_page(&self, url: &str, cx: &Context<Self>) -> bool {
        self.chat.browser.read(cx).location().0 == url && site_of(url).is_some_and(|s| self.store.is_focused(&s))
    }

    pub(super) fn end_order(&mut self, message: String, cx: &mut Context<Self>) {
        self.chat.routes.local();
        self.order_task = None;
        if let Some(op) = self.order_operation.take() {
            self.chat.approvals.retain(|a| a.id != op);
            if self.chats.advance(&op, "withdrawn", "No purchase").is_ok() {
                self.chat.trace.push(Kind::Info, "Approval withdrawn", None);
            }
            self.chat.receipts = self.chats.operations(self.chat.chat_id).unwrap_or_default();
        }
        let message = router::privacy::redact(&message);
        self.chat.trace
            .push(Kind::Assistant, "Turn finished (local order)", Some(message.clone()));
        self.push(ItemKind::Assistant, message);
        self.set_busy(false, "", cx);
        self.scroll_to_bottom();
        cx.notify()
    }
}
