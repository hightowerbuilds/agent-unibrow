//! Opt-in recovery. Restore always needs a deliberate user gesture and
//! never invokes submit(), resume, or an approval callback.
use super::*;
use crate::browser_pane::session::Session;

#[derive(Default)]
pub(super) struct Recovery {
    pub enabled: bool,
    pending: Option<Session>,
    written: Option<Session>,
    last_draft: String,
    pub memory: std::collections::HashMap<chats::ChatId, String>,
    closing: bool,
}

impl Shell {
    pub(super) fn begin_recovery(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(saved) = self.chats.desktop_state() {
            self.recovery.enabled = true;
            if !router::instance::beam_desktop()
                && let Ok(state) = serde_json::from_str::<Session>(&saved)
                && !state.urls.is_empty()
            {
                self.recovery.pending = Some(state);
            }
            self.load_draft(cx);
            self.checkpoint(false, cx);
        }
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak.update(cx, |s, cx| s.prepare_exit(cx));
            true
        });
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                if this.update(cx, |s, cx| s.checkpoint(false, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn prepare_exit(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if router::instance::beam_desktop() && !self.recovery.closing {
            self.chat.browser.read(cx).desktop_exit(self);
        }
        self.checkpoint(true, cx);
        self.recovery.closing = true;
        if let Some(agent) = &self.chat.agent {
            agent.cancel();
        }
        self.chat.approvals.clear();
        for chat in self.background.values_mut() {
            if let Some(agent) = &chat.agent { agent.cancel(); }
            chat.approvals.clear();
        }
    }

    pub(super) fn toggle_recovery(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.recovery.enabled;
        if let Err(e) = self.chats.save_desktop(enabled.then_some("{}")) {
            self.notice(format!("Could not change recovery settings ({e})"));
            return;
        }
        if enabled {
            self.save_draft(cx);
        }
        let memory = std::mem::take(&mut self.recovery.memory);
        self.recovery = Recovery {
            enabled,
            memory,
            ..Default::default()
        };
        if enabled {
            for (&id, draft) in &self.recovery.memory {
                if let Err(e) = self.chats.save_draft(id, draft) {
                    self.notice(format!("A draft could not be saved ({e})"));
                    break;
                }
            }
        }
        self.checkpoint(false, cx);
        cx.notify();
    }

    pub(super) fn save_draft(&mut self, cx: &mut Context<Self>) {
        if self.needs_key || self.recovery.closing {
            return;
        }
        let draft = self.input.read(cx).text();
        if draft != self.recovery.last_draft {
            if draft.is_empty() {
                self.recovery.memory.remove(&self.chat.chat_id);
            } else {
                self.recovery.memory.insert(self.chat.chat_id, draft.to_owned());
            }
            if self.recovery.enabled
                && let Err(e) = self.chats.save_draft(self.chat.chat_id, draft)
            {
                self.notice(format!("Draft could not be saved ({e})"));
                return;
            }
            self.recovery.last_draft = draft.to_string();
        }
    }

    pub(super) fn load_draft(&mut self, cx: &mut Context<Self>) {
        if self.needs_key {
            return;
        }
        let text = self
            .recovery
            .memory
            .get(&self.chat.chat_id)
            .cloned()
            .unwrap_or_else(|| self.chats.draft(self.chat.chat_id));
        self.input.update(cx, |i, cx| i.set_text(&text, cx));
        self.recovery.last_draft = text;
    }

    fn checkpoint(&mut self, clean: bool, cx: &mut Context<Self>) {
        if !self.recovery.enabled || self.recovery.closing {
            return;
        }
        self.save_draft(cx);
        // OTP is the only tab checkpoint writer. The chats DB flag only
        // opts this profile into unsent draft storage.
        if router::instance::beam_desktop() { return; }
        let mut session = self
            .recovery
            .pending
            .clone()
            .unwrap_or_else(|| self.chat.browser.read(cx).session());
        session.clean = clean;
        if session.urls.is_empty() || self.recovery.written.as_ref() == Some(&session) {
            return;
        }
        let state = serde_json::to_string(&session).expect("serializable tab list");
        match self.chats.save_desktop(Some(&state)) {
            Ok(()) => self.recovery.written = Some(session),
            Err(e) => self.notice(format!("Could not save the workspace ({e})")),
        }
    }

    pub(super) fn answer_recovery(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(session) = &self.recovery.pending else { return };
        if open {
            if self.chat.busy || self.sharing() || self.preview.is_some() {
                self.notice("Finish the current request before reopening tabs.".into());
                return;
            }
            if let Err(error) = self.chat.browser.update(cx, |b, cx| b.restore(session, cx)) {
                self.notice(format!("Could not reopen tabs ({error})"));
                return;
            }
        }
        self.recovery.pending = None;
        self.checkpoint(false, cx);
        cx.notify();
    }

    pub(super) fn recovery_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let session = self.recovery.pending.as_ref()?;
        let label = if session.clean {
            "Previous session"
        } else {
            "Unexpected exit"
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .p_2()
                .bg(rgb(theme::RAISED))
                .text_sm()
                .text_color(rgb(theme::FG))
                .child(format!(
                    "{label} · {} saved tabs. Tasks stay paused.",
                    session.urls.len()
                ))
                .child(
                    Self::small_button("restore-tabs".into(), "Reopen tabs · Alt+R", true)
                        .on_click(cx.listener(|s, _, _, cx| s.answer_recovery(true, cx))),
                )
                .child(
                    Self::small_button("discard-tabs".into(), "Start fresh", false)
                        .on_click(cx.listener(|s, _, _, cx| s.answer_recovery(false, cx))),
                ),
        )
    }
}
