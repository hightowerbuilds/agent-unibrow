//! The Chat sidebar tab: the conversation, approval cards, the chat strip,
//! the model bar and menu, and the trace.

use super::*;

impl Shell {
    pub(super) fn render_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Refilled as this frame's message texts prepaint.
        self.chat_select.registry.clear();
        let approvals: Vec<_> = self.chat.approvals.iter().map(|a| self.render_approval(a, cx).into_any_element()).collect();
        let mut items = Vec::new();
        for (i, item) in self.chat.items.iter().enumerate() {
            items.push(self.render_item(i, item, cx).into_any_element());
            // A turn that changed files ends with what it changed.
            items.extend(self.changes_after(i, cx));
            items.extend(self.receipt_cards(i, cx));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(self.render_chat_strip(cx))
            .when(self.chat_list_open, |d| d.child(self.render_chat_list(cx)))
            .when_some(self.chat.task_plan.as_ref().filter(|_| !self.chat_list_open), |d, p| d.child(task_plan::render(p)))
            .when(!self.chat_list_open, |d| {
                d.child(
                    div()
                        .id("conversation")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .gap_3()
                        .p_3()
                        .overflow_y_scroll()
                        .track_scroll(&self.conv_scroll)
                        .track_focus(&self.chat_focus)
                        .key_context(chat_text::CONTEXT)
                        .on_action(cx.listener(Self::copy_chat_selection))
                        .on_action(cx.listener(Self::select_all_chat))
                        .on_action(cx.listener(Self::paste_into_chat_input))
                        .on_key_down(cx.listener(Self::chat_key_down))
                        .on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::chat_mouse_down))
                        .on_mouse_down(gpui::MouseButton::Right, cx.listener(Self::chat_right_click))
                        .when(self.chat.items.iter().all(|i| i.kind == ItemKind::System), |d| {
                            d.child(
                                div()
                                    .id("explained-hint")
                                    .text_sm()
                                    .text_color(rgb(theme::MUTED))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(rgb(theme::ACCENT)))
                                    .on_click(cx.listener(|this, _, _, cx| this.show_settings(settings_tab::SettingsSub::Explained, cx)))
                                    .child("New here? See how to get the most out of the agent → Settings · Explained (Alt+5)"),
                            )
                        })
                        .children(items)
                        .children(approvals)
                        .when(self.sharing(), |d| d.child(self.share_card(cx)))
                        .when_some(self.preview.as_ref(), |d, p| d.child(self.preview_card(p, cx)))
                        .child(self.chat_drag_tracker(cx)),
                )
            })
            .when_some(self.chat_select.menu, |d, (at, item)| d.child(self.render_chat_menu(at, item, cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_t_1()
                    .border_color(rgb(theme::RULE))
                    .when(self.chat.can_continue && !self.chat.busy, |d| {
                        d.child(
                            div()
                                .id("continue-agent")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(theme::ACCENT))
                                .text_sm()
                                .text_color(rgb(theme::BG))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.85))
                                .on_click(cx.listener(|this, _, _, cx| this.continue_agent(cx)))
                                .child("Continue: hand the page back to the agent"),
                        )
                    })
                    .when(self.strict_reads() && !self.chat.busy, |d| {
                        d.child(div().text_xs().text_color(rgb(theme::WARN)).child(if self.read_exception {
                            "Next agent task · Normal reads enabled once"
                        } else {
                            "Strict reads · Open focus page only"
                        }))
                    })
                    .child(self.input.clone())
                    .when(self.chat.busy, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().text_xs().text_color(rgb(theme::MUTED)).child(
                                    "Enter adds to what it's doing; it reads it at its next step.",
                                ))
                                .child(
                                    Self::small_button("interrupt".into(), "Interrupt & send", false)
                                        .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
                                ),
                        )
                    }),
            )
    }

    pub(super) fn render_trace(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .chat.trace
            .entries()
            .iter()
            .enumerate()
            .filter(|(_, e)| self.operation_filter.as_ref().is_none_or(|id| e.summary.contains(id)))
            .map(|(i, e)| self.render_trace_row(i, e, cx).into_any_element())
            .collect();
        div()
            .id("trace")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .py_2()
            .overflow_y_scroll()
            .track_scroll(&self.trace_scroll)
            .when_some(self.operation_filter.as_ref(), |d, id| {
                d.child(div().id("all-actions").text_xs().p_2().cursor_pointer().child(format!("← All activity · {}", &id[..8])).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.operation_filter = None;
                        cx.notify();
                    }),
                ))
            })
            .when_some(self.operation_filter.as_ref().and_then(|id| self.chat.receipts.iter().find(|o| &o.id == id)), |d, op| {
                // The synchronous journal survives a crash before the queued
                // event could reach the trace pane.
                d.child(div().p_2().text_sm().child(op.target.clone()))
                    .children(op.events.iter().map(|(phase, proof)| div().px_2().py_1().text_xs().child(format!("{phase}  {proof}"))))
            })
            .children(rows)
    }

    /// The Model button: which agent and model, opening the model menu.
    pub(super) fn render_model_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.chat.settings.backend;
        let status: Option<SharedString> = (!self.chat.status.is_empty()).then(|| self.chat.status.clone());
        let open = self.model_menu.open;
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .flex_none()
            .border_t_1()
            .border_color(rgb(theme::RULE))
            .child(
                div()
                    .id("model-button")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .rounded_md()
                    .text_xs()
                    .border_1()
                    .border_color(rgb(if open { theme::ACCENT } else { theme::RULE }))
                    .bg(rgb(theme::RAISED))
                    .cursor_pointer()
                    .hover(|s| s.border_color(rgb(theme::ACCENT)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_model_menu(cx)))
                    .child(div().text_color(rgb(theme::MUTED)).child("Model"))
                    .child(
                        div()
                            .text_color(rgb(theme::FG))
                            .child(format!("{} · {}", kind.label(), self.model_label(kind))),
                    )
                    .child(div().text_color(rgb(theme::MUTED)).child(if open { "▾" } else { "▴" })),
            )
            .child(div().flex_1())
            .children(status.map(|s| div().text_xs().text_color(rgb(theme::MUTED)).child(s)))
    }

    /// The agents; clicking one shows its models, and picking a model
    /// switches to it.
    pub(super) fn render_model_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = (self.chat.settings.backend, self.chat.settings.model(self.chat.settings.backend).to_string());
        let mut rows: Vec<gpui::AnyElement> = vec![];
        // The API-key backend is left out of the menu for now.
        for kind in BackendKind::ALL.into_iter().filter(|k| *k != BackendKind::AnthropicApi) {
            let expanded = self.model_menu.agent == Some(kind);
            let in_use = current.0 == kind;
            let plan = match kind {
                BackendKind::ClaudeCode => "Your Claude plan",
                BackendKind::Codex => "Your ChatGPT plan",
                BackendKind::OpenCode => "Your providers",
                BackendKind::AnthropicApi => "Billed to your API key",
            };
            let summary = if in_use { format!("In use · {}", self.model_label(kind)) } else { plan.to_string() };
            rows.push(
                div()
                    .id(SharedString::from(format!("model-agent-{}", kind.label())))
                    .mx_1()
                    .px_2()
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(expanded, |d| d.bg(rgb(theme::RAISED)))
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model_menu.agent = if this.model_menu.agent == Some(kind) { None } else { Some(kind) };
                        cx.notify();
                    }))
                    .child(div().w(px(12.)).text_xs().text_color(rgb(theme::MUTED)).child(if expanded { "▾" } else { "▸" }))
                    .child(div().text_sm().text_color(rgb(if in_use { theme::ACCENT } else { theme::FG })).child(kind.label()))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child(summary))
                    .into_any_element(),
            );
            if !expanded {
                continue;
            }
            let models = match kind {
                BackendKind::OpenCode => self.model_menu.opencode_models.clone().unwrap_or_default(),
                _ => agent_core::models::known(kind),
            };
            if models.is_empty() {
                let note = if kind == BackendKind::OpenCode {
                    "Loading… (or none yet: sign in with `opencode auth login`)"
                } else {
                    "No models found"
                };
                rows.push(div().pl(px(36.)).pr_3().py_1().text_xs().italic().text_color(rgb(theme::MUTED)).child(note).into_any_element());
            }
            for m in models {
                let selected = in_use && current.1 == m.id;
                let id = m.id.clone();
                rows.push(
                    div()
                        .id(SharedString::from(format!("model-{}-{}", kind.label(), m.id)))
                        .mx_1()
                        .pl(px(28.))
                        .pr_2()
                        .py(px(4.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_sm()
                        .text_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::RAISED)))
                        .on_click(cx.listener(move |this, _, _, cx| this.select_model(kind, id.clone(), cx)))
                        .child(div().w(px(12.)).text_color(rgb(theme::ACCENT)).child(if selected { "✓" } else { "" }))
                        .child(div().text_color(rgb(if selected { theme::ACCENT } else { theme::FG })).child(m.label))
                        .child(div().flex_1())
                        .child(div().text_xs().text_color(rgb(theme::MUTED)).child(m.note))
                        .into_any_element(),
                );
            }
        }
        div()
            .id("model-menu")
            .absolute()
            .left(px(8.))
            .right(px(8.))
            .bottom(px(48.))
            .max_h(px(520.))
            .overflow_y_scroll()
            .py_1()
            .rounded_md()
            .bg(rgb(theme::PANE))
            .border_1()
            .border_color(rgb(theme::RULE))
            .shadow_lg()
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .children(rows)
    }

    pub(super) fn render_item(&self, ix: usize, item: &Item, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div().text_sm().line_height(px(20.)).cursor_text();
        let shown = item.shown().clone();
        let selected = self.chat_select.range_for(ix, &shown.text);
        let text = chat_text::selectable(ix, shown, selected, self.chat_select.registry.clone());
        match item.kind {
            ItemKind::User => div().flex().justify_end().child(
                base.max_w(px(360.))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(theme::RAISED))
                    .text_color(rgb(theme::FG))
                    .child(text),
            ),
            ItemKind::Assistant => {
                let group = SharedString::from(format!("chat-item-{ix}"));
                let copied = self.chat_select.copied == Some(ix);
                // Reaches up into the gap above (same layout), so the
                // button there stays inside the hovered area.
                div()
                    .relative()
                    .mt(px(-12.))
                    .pt(px(12.))
                    .group(group.clone())
                    .child(base.text_color(rgb(theme::FG)).child(text))
                    .child(
                        // Shown on hover: copies the whole reply.
                        div()
                            .id(SharedString::from(format!("copy-item-{ix}")))
                            .absolute()
                            .top_0()
                            .right_0()
                            .px_2()
                            .py(px(1.))
                            .rounded_md()
                            .text_xs()
                            .border_1()
                            .border_color(rgb(theme::RULE))
                            .bg(rgb(theme::PANE))
                            .text_color(rgb(if copied { theme::ACCENT } else { theme::MUTED }))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG)))
                            .when(!copied, |d| d.invisible().group_hover(group, |s| s.visible()))
                            .on_click(cx.listener(move |this, _, _, cx| this.copy_message(ix, cx)))
                            .child(if copied { "Copied" } else { "Copy" }),
                    )
            }
            ItemKind::Source => {
                let url = item.text.clone();
                div().child(div().id(("source", ix)).text_xs().text_color(rgb(theme::ACCENT))
                    .cursor_pointer().child(format!("Source · {url}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if site_of(&url).is_some() { this.open_url(url.clone(), cx); }
                    })))
            }
            ItemKind::Note => base.text_xs().italic().text_color(rgb(theme::MUTED)).child(text),
            ItemKind::PageWarning => div()
                .flex().flex_col().gap_1()
                .px_3().py_2()
                .rounded_md().border_1().border_color(rgb(theme::WARN))
                .child(div().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(theme::WARN)).child("Page warning"))
                .child(base.text_color(rgb(theme::FG)).child(text)),
            ItemKind::Error => base.text_color(rgb(theme::ERROR)).child(text),
            ItemKind::System => base
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(theme::RULE))
                .text_color(rgb(theme::MUTED))
                .child(text),
            ItemKind::Steer(state) => {
                let (label, color) = match state {
                    SteerState::Queued => ("Queued · waiting for the next step", theme::WARN),
                    SteerState::Delivered => ("While it worked · delivered", theme::ACCENT),
                    SteerState::Late => ("Delivered · too late for the previous step", theme::WARN),
                    SteerState::NotSent => ("While it worked · not sent (stopped)", theme::MUTED),
                };
                div().flex().flex_col().items_end().gap_1().child(
                    base.max_w(px(360.))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(color))
                        .bg(rgb(theme::RAISED))
                        .text_color(rgb(theme::FG))
                        .child(text),
                )
                .child(div().text_xs().text_color(rgb(color)).child(label))
            }
        }
    }

    /// Why the agent can't leave its chat right now, if it can't.
    pub(super) fn busy_guard(&mut self, cx: &mut Context<Self>) -> bool {
        if self.chat.busy {
            self.notice("The agent is working in this chat. Let it finish, or press Stop, before switching chats.".into());
            self.chat_list_open = false;
            self.scroll_to_bottom();
            cx.notify();
            return true;
        }
        false
    }

    /// Shows chat `id` and points the agent at it (C2.3).
    pub(super) fn switch_chat(&mut self, id: chats::ChatId, cx: &mut Context<Self>) {
        if id == self.chat.chat_id {
            self.chat_list_open = false;
            cx.notify();
            return;
        }
        if self.background.contains_key(&id) {
            self.activate_live(id, cx);
            return;
        }
        if self.busy_guard(cx) {
            return;
        }
        if self.needs_key {
            self.end_agent(cx);
        }
        self.end_stream();
        self.recap_preview = None;
        self.read_exception = false;
        self.save_draft(cx);
        self.chat.chat_id = id;
        self.load_draft(cx);
        self.chat.jev_context.clear();
        self.chat.change_log.told_agent.clear();
        self.chat.trace = Trace::open_chat(id, self.chats.clone());
        self.expanded.clear();
        self.chats.mark_active(id);
        self.chat.items = load_items(&self.chats, id);
        self.reload_changes();
        self.chat_select.clear();
        self.chat.task_plan = self.chats.plan(id);
        self.preview = None;
        self.chat.reviewed = Default::default();
        self.chat.receipts = self.chats.operations(id).unwrap_or_default();
        self.operation_filter = None;
        self.chat_list_open = false;
        self.confirm_delete = None;
        self.set_can_continue(false, cx);
        self.chat.pending_recap = None;
        self.chat.last_sent = None;
        // A fresh agent on this chat's saved conversation.
        self.chat.agent = None;
        self.chat._events = None;
        self.chat.approvals.clear();
        let title = self.chats.get(id).map(|c| c.title).unwrap_or_default();
        self.chat.trace.push(Kind::Info, format!("Opened chat “{title}”"), None);
        self.start_backend(cx);
        self.scroll_to_bottom();
        self.publish_home(cx);
        cx.notify();
    }

    pub(super) fn new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An empty chat is already a new chat.
        if !self.chat.busy && self.chat.items.iter().all(|i| i.db.is_none()) && self.input.read(cx).text().is_empty() {
            self.chat_list_open = false;
            window.focus(&self.input.focus_handle(cx));
            cx.notify();
            return;
        }
        if self.chat.busy && !self.can_leave_running() && self.busy_guard(cx) { return; }
        let id = self.chats.create();
        self.switch_from_strip(id, window, cx);
        window.focus(&self.input.focus_handle(cx));
    }

    /// Takes a chat out of the strip (it stays in All chats), or deletes it.
    pub(super) fn close_chat(&mut self, id: chats::ChatId, delete: bool, cx: &mut Context<Self>) {
        if self.background.get(&id).is_some_and(|chat| chat.busy) {
            self.notice("Open the running chat and stop it before closing it.".into());
            cx.notify();
            return;
        }
        if id == self.chat.chat_id && self.busy_guard(cx) {
            return;
        }
        if id == self.chat.chat_id {
            self.save_draft(cx);
        }
        let empty = self.chats.get(id).is_some_and(|c| c.items == 0) && self.chats.draft(id).is_empty()
            && !self.recovery.memory.contains_key(&id);
        if id == self.chat.chat_id {
            let open: Vec<chats::ChatId> = self.chats.open_chats().iter().map(|c| c.id).filter(|c| *c != id).collect();
            let next = open.last().copied().unwrap_or_else(|| self.chats.create());
            self.switch_chat(next, cx);
        }
        if id == self.chat.chat_id { return; }
        self.background.remove(&id);
        if delete || empty {
            match self.chats.delete(id) {
                Ok(()) => {
                    self.recovery.memory.remove(&id);
                    self.chat.trace.push(Kind::Info, "Deleted a chat and its evidence", None);
                }
                Err(e) => self.notice(format!("Chat cleanup incomplete ({e})")),
            }
            self.publish_home(cx);
        } else {
            self.chats.set_open(id, false);
        }
        self.confirm_delete = None;
        cx.notify();
    }

    /// Open chats as tabs, with new chat and All chats (C2.1).
    pub(super) fn render_chat_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.lists.open_chats(&self.chats);
        let chip = |id: SharedString| {
            div().id(id).flex().items_center().gap_1().px_2().py(px(3.)).rounded_md().text_xs().border_1()
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(
                div()
                    .id("chat-tabs")
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_1()
                    .overflow_x_scroll()
                    .children(open.iter().map(|c| {
                        let active = c.id == self.chat.chat_id;
                        let id = c.id;
                        let title: String = if c.title.chars().count() > 22 {
                            c.title.chars().take(21).collect::<String>() + "…"
                        } else {
                            c.title.clone()
                        };
                        chip(SharedString::from(format!("chat-{id}")))
                            .flex_none()
                            .border_color(rgb(if active { theme::ACCENT } else { theme::RULE }))
                            .bg(rgb(if active { theme::RAISED } else { theme::PANE }))
                            .text_color(rgb(if active { theme::FG } else { theme::MUTED }))
                            .when(!active, |d| d.cursor_pointer().hover(|s| s.text_color(rgb(theme::FG))))
                            // Double-click the title to rename the chat.
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                if ev.click_count() >= 2 {
                                    this.start_rename(id, false, window, cx);
                                } else {
                                    this.switch_from_strip(id, window, cx);
                                }
                            }))
                            .when(self.background.get(&id).is_some_and(|chat| chat.waiting(cx)), |d|
                                d.child(div().text_color(rgb(theme::WARN)).child("Your turn")))
                            .when((active && self.chat.busy) || self.background.get(&id).is_some_and(|chat| chat.busy), |d| d.child(div().text_color(rgb(theme::ACCENT)).child("●")))
                            .child(self.strip_title(id, title, cx))
                            .child(
                                self.icons.button(SharedString::from(format!("chat-close-{id}")), "Close chat", cx)
                                    .px(px(3.))
                                    .rounded_sm()
                                    .text_color(rgb(theme::MUTED))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(theme::RULE)).text_color(rgb(theme::FG)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_chat(id, false, cx);
                                    }))
                                    .child("×"),
                            )
                    })),
            )
            .child(
                chip("chat-new".into()).debug_selector(|| "chat-new".into())
                    .flex_none()
                    .border_color(rgb(theme::RULE))
                    .text_color(rgb(theme::FG))
                    .cursor_pointer()
                    .hover(|s| s.border_color(rgb(theme::ACCENT)))
                    .on_click(cx.listener(|this, _, window, cx| this.new_chat(window, cx)))
                    .child("+ New"),
            )
            .child(
                chip("chat-all".into())
                    .flex_none()
                    .border_color(rgb(if self.chat_list_open { theme::ACCENT } else { theme::RULE }))
                    .text_color(rgb(if self.chat_list_open { theme::ACCENT } else { theme::FG }))
                    .cursor_pointer()
                    .hover(|s| s.border_color(rgb(theme::ACCENT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat_list_open = !this.chat_list_open;
                        this.confirm_delete = None;
                        cx.notify();
                    }))
                    .child("All chats"),
            )
    }

    pub(super) fn render_approval(&self, a: &PendingApproval, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: String, label: &'static str, primary: bool| {
            div()
                .id(SharedString::from(id))
                .px_3()
                .py_1()
                .rounded_md()
                .text_xs()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .hover(|s| s.opacity(0.85))
                .child(label)
        };
        let (id1, id2, id3) = (a.id.clone(), a.id.clone(), a.id.clone());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme::WARN))
            .bg(rgb(theme::RAISED))
            .child(div().text_xs().text_color(rgb(theme::WARN)).child(format!("Approve {}? · F6 to review", a.name)))
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(a.reason.clone()))
            .child(
                div()
                    .p_2()
                    .rounded_sm()
                    .bg(rgb(theme::BG))
                    .text_sm()
                    .text_color(rgb(theme::FG))
                    .child(a.description.clone()),
            )
            .children(a.image.clone().map(|p| {
                gpui::img(p).w_full().rounded_sm().border_1().border_color(rgb(theme::RULE))
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button(format!("approve-{}", a.id), "Approve", true)
                            .on_click(cx.listener(move |this, _, _, cx| this.resolve(&id1, Approval::Approve, cx))),
                    )
                    .when(
                        !router::shares_history(&a.name)
                            && !a.reason.starts_with("Purchase:")
                            && !a.reason.contains("unresolved")
                            && !a.reason.starts_with("Beyond the reviewed")
                            && a.name != "reorder_proposal"
                            // Deleting, and anything with nothing to
                            // remember the answer for, asks every time.
                            && !router::kind::always_asks(a.kind)
                            && !a.name.starts_with("file_"),
                        |d| {
                            d.child(
                                button(
                                    format!("always-{}", a.id),
                                    // Says what it will cover from now on.
                                    if a.kind == router::kind::SEND {
                                        "Always allow sending on this site"
                                    } else if a.kind == router::kind::CHANGE {
                                        "Always allow changes on this site"
                                    } else if a.name.starts_with("browser_") {
                                        "Always allow on this site"
                                    } else if a.name.starts_with(rail_mcp::PREFIX) {
                                        "Always allow this tool"
                                    } else {
                                        "Always allow these recipients"
                                    },
                                    false,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| this.resolve(&id2, Approval::AlwaysAllow, cx))),
                            )
                        },
                    )
                    .child(
                        button(format!("deny-{}", a.id), "Deny", false)
                            .on_click(cx.listener(move |this, _, _, cx| this.resolve(&id3, Approval::Deny, cx))),
                    ),
            )
    }

    pub(super) fn render_trace_row(&self, i: usize, e: &trace::Entry, cx: &mut Context<Self>) -> impl IntoElement {
        let (label, color) = match e.kind {
            Kind::User => ("YOU", theme::FG),
            Kind::Assistant => ("MODEL", theme::MUTED),
            Kind::ToolCall => ("CALL", theme::ACCENT),
            Kind::ToolResult => ("RESULT", theme::OK),
            Kind::ApprovalRequested => ("ASK", theme::WARN),
            Kind::ApprovalDecision => ("DECIDED", theme::WARN),
            Kind::PageWarning => ("WARNING", theme::WARN),
            Kind::Error => ("ERROR", theme::ERROR),
            Kind::Info => ("INFO", theme::MUTED),
        };
        let open = self.expanded.contains(&i);
        let thumbs: Vec<_> = if open {
            e.images
                .iter()
                .map(|p| {
                    gpui::img(std::path::PathBuf::from(p))
                        .w(px(340.))
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(theme::RULE))
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };
        let has_images = !e.images.is_empty();
        let detail = e.detail.clone().filter(|_| open).map(|d| {
            let d = if d.chars().count() > DETAIL_CHARS {
                d.chars().take(DETAIL_CHARS).collect::<String>() + "\n…"
            } else {
                d
            };
            div()
                .mt_1()
                .p_2()
                .rounded_sm()
                .bg(rgb(theme::BG))
                .text_xs()
                .text_color(rgb(theme::MUTED))
                .child(d)
        });
        div()
            .id(("trace-row", i))
            .flex()
            .flex_col()
            .px_3()
            .py_1()
            .when(e.detail.is_some() || has_images, |d| d.cursor_pointer().hover(|s| s.bg(rgb(theme::RAISED))))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded.remove(&i) {
                    this.expanded.insert(i);
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(rgb(theme::MUTED)).child(e.at.format("%H:%M:%S").to_string()))
                    .child(div().w(px(52.)).flex_none().text_color(rgb(color)).child(label))
                    .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::FG)).child(e.summary.clone())),
            )
            .children(thumbs.into_iter().map(|t| div().mt_1().child(t)))
            .children(detail)
    }
}
