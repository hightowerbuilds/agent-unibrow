//! Who has the page: the bar that says whether the agent or the user is
//! in control, and passing control either way.

use super::*;

impl BrowserPane {
    pub(crate) fn take_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.agent_busy {
            return;
        }
        if !self.agent_tab_gone && let Some(i) = self.agent_index() {
            self.show_page(cx);
            self.activate(i, cx);
            window.focus(&self.focus_handle(cx));
        }
        cx.emit(AgentControl::TookOver);
    }

    /// Who has the page now, if the agent is involved at all.
    pub(crate) fn control(&self) -> Option<Control> {
        if let Some(h) = self.handoff.as_ref() {
            return Some(Control::YourTurn { message: h.message.clone() });
        }
        if !self.agent_busy {
            return self.user_control.then_some(Control::You);
        }
        let target = self.agent_index().filter(|_| !self.agent_tab_gone);
        let place = target
            .map(|i| {
                let t = &self.tabs[i];
                let site = site_of(&t.chrome.url).unwrap_or_else(|| t.chrome.title.clone());
                format!("Tab {} · {}", i + 1, site)
            })
            .unwrap_or_else(|| "Tab closed".into());
        let step = match self.background.len() {
            0 => self.agent_step.to_string(),
            n if self.agent_step.is_empty() => format!("{n} background"),
            n => format!("{} · {n} background", self.agent_step),
        };
        Some(Control::Agent { place, step, show: target.filter(|i| *i != self.active || self.sidebar_tab_shown()) })
    }

    /// The control bar: who has the page, what the user needs to do, and
    /// the buttons that pass control either way. A row of its own above
    /// the tabs, so it never covers the page, the toolbar or the
    /// popped-out sidebar; in a narrow pane the buttons wrap under the text.
    pub(super) fn control_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let control = self.control()?;
        let (text, hint) = control.lines();
        let color = rgb(if matches!(control, Control::Agent { .. }) { theme::ACCENT } else { theme::WARN });
        let button = |id: &'static str, name: &'static str, primary: bool| {
            div()
                .id(id)
                .debug_selector(|| id.to_string())
                .flex_none()
                .rounded_md()
                .px_2()
                .py_1()
                .cursor_pointer()
                .when(primary, |d| d.bg(rgb(theme::ACCENT)).text_color(rgb(theme::BG)).hover(|s| s.opacity(0.85)))
                .when(!primary, |d| d.bg(rgb(theme::RAISED)).hover(|s| s.bg(rgb(theme::RULE))))
                .child(name)
        };
        let stop = || {
            button("agent-stop", "Stop · Esc", false)
                .text_color(rgb(theme::ERROR))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(AgentControl::Stop)))
        };
        // Not `flex_none`: in a narrow pane the buttons wrap among themselves
        // instead of running off the edge.
        let buttons = div().debug_selector(|| "control-buttons".into()).flex().flex_wrap().max_w_full().gap_2();
        let buttons = match &control {
            Control::Agent { show, .. } => buttons
                .when_some(*show, |d, i| {
                    d.child(button("agent-show-tab", "Show", false).on_click(cx.listener(move |pane, _, _, cx| {
                        pane.show_page(cx);
                        pane.activate(i, cx);
                    })))
                })
                .child(
                    button("agent-takeover", "Take over · Alt+T", false)
                        .on_click(cx.listener(|pane, _, window, cx| pane.take_over(window, cx))),
                )
                .child(stop()),
            Control::YourTurn { .. } => buttons
                .child(
                    button("handoff-done", "Done: hand back to the agent", true)
                        .on_click(cx.listener(|pane, _, _, cx| pane.finish_handoff(true, cx))),
                )
                .child(
                    button("handoff-later", "Not now", false)
                        .on_click(cx.listener(|pane, _, _, cx| pane.finish_handoff(false, cx))),
                )
                .child(stop()),
            Control::You => buttons
                .child(
                    button("agent-continue", "Continue: hand back to the agent", true)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(AgentControl::Continue))),
                )
                .child(
                    button("control-keep", "Keep control", false)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(AgentControl::KeepControl))),
                ),
        };
        Some(
            div()
                .id("control-bar")
                .debug_selector(|| "control-bar".into())
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap_x_2()
                .gap_y_1()
                .px_2()
                .py_1()
                .bg(rgb(theme::PANE))
                .border_b_2()
                .border_color(color)
                .text_color(rgb(theme::FG))
                .text_xs()
                .child(
                    div()
                        .debug_selector(|| "control-who".into())
                        .flex_none()
                        .px_2()
                        .py(px(2.))
                        .rounded_sm()
                        .bg(color)
                        .text_color(rgb(theme::BG))
                        .child(control.who()),
                )
                .child(
                    div()
                        .debug_selector(|| "control-text".into())
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(200.))
                        .child(div().child(text))
                        .child(div().text_color(rgb(theme::MUTED)).child(hint)),
                )
                .child(buttons),
        )
    }

    /// A handoff as the agent's tool starts one; the answer comes back on
    /// the returned channel.
    #[cfg(test)]
    pub(crate) fn test_handoff(
        &mut self,
        message: &str,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<Result<bool, String>> {
        let (reply, answer) = futures::channel::oneshot::channel();
        self.handoff = Some(Handoff { message: message.into(), reply: Some(reply) });
        cx.notify();
        answer
    }

    /// The user took the page from the agent (or gave it back): the bar
    /// offers Continue until they do.
    pub fn set_user_control(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.user_control != on {
            self.user_control = on;
            cx.notify();
        }
    }

    /// Tells the pane whether an agent turn is running (for the agent bar).
    pub fn set_agent_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        // Bind at submission, before a slow provider makes its first browser call.
        if busy && !self.agent_busy && self.agent_tab.is_none() {
            self.agent_tab = self.tabs.get(self.active).map(|t| AgentTab { id: t.id, chosen: false });
        }
        self.cancel_manual();
        self.agent_busy = busy;
        if !busy {
            self.agent_driving = false;
            self.agent_tab_gone = false;
            // The tab the agent happened to start in was only its tab for
            // the turn; a background tab it chose stays its own.
            if self.agent_tab.is_some_and(|a| !a.chosen) {
                self.agent_tab = None;
            }
            self.highlight = None;
            if let Some(reply) = self.handoff.take().and_then(|h| h.reply) {
                let _ = reply.send(Ok(false));
            }
        }
        cx.notify();
    }

    /// The user is acting on the page while the agent drives it. (Not
    /// during a handoff: then the agent is waiting for exactly that.)
    /// The user's input went to tab `i` (the focused one by default): if
    /// that's where the agent is working, the user has taken over.
    /// Browsing another tab while the agent works in its own is fine,
    /// including another pane of a split.
    pub(super) fn user_took_over(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        { self.trial_input += 1; }
        let i = i.unwrap_or(self.active);
        if self.agent_busy && self.agent_driving && self.handoff.is_none() && self.agent_index() == Some(i) {
            cx.emit(AgentControl::TookOver);
        }
    }

    pub(super) fn finish_handoff(&mut self, done: bool, cx: &mut Context<Self>) {
        if let Some(reply) = self.handoff.take().and_then(|h| h.reply) {
            let _ = reply.send(Ok(done));
        }
        // The code was for this handoff; don't leave it on screen.
        self.code_card = None;
        cx.notify();
    }
}
