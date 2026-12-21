//! A running chat retains its own browser request channel, pane and agent.
//! GPUI delivers events serially. Bind the owning chat for the duration of
//! one event so foreground and background use the same receipt and audit code.
use super::*;

macro_rules! chat_state {
    ($($field:ident: $ty:ty),* $(,)?) => {
        pub(super) struct LiveChat {
            $(pub(super) $field: $ty,)*
        }

        impl LiveChat {
            fn exchange(&mut self, shell: &mut Shell) {
                $(std::mem::swap(&mut self.$field, &mut shell.$field);)*
            }
        }
    }
}

chat_state! {
    chat_id: chats::ChatId,
    browser: Entity<BrowserPane>,
    bridge: BrowserBridge,
    agent: Option<AgentHandle>,
    _events: Option<Task<()>>,
    settings: Settings,
    items: Vec<Item>,
    approvals: Vec<PendingApproval>,
    trace: Trace,
    task_plan: Option<chats::TaskPlan>,
    receipts: Vec<chats::operations::Operation>,
    reviewed: agent_core::control::Plan,
    pending_sentence: String,
    page_labels: Vec<String>,
    streaming: Option<usize>,
    stream_saved: Instant,
    pending_recap: Option<String>,
    last_sent: Option<String>,
    jev_context: Vec<String>,
    status: SharedString,
    busy: bool,
    routes: routes::Routes,
    can_continue: bool,
    change_log: change_log::ChangeLog,
}

impl LiveChat {
    pub(super) fn waiting(&self, cx: &App) -> bool {
        !self.approvals.is_empty()
            || matches!(
                self.browser.read(cx).control(),
                Some(browser_pane::Control::YourTurn { .. })
            )
    }
}

impl Shell {
    pub(super) fn subscribe_pane(&mut self, browser: &Entity<BrowserPane>, cx: &mut Context<Self>) {
        let control_sub = cx.subscribe(browser, |this: &mut Self, pane, ev: &AgentControl, cx| {
            if pane != this.browser { return; }
            match ev {
                AgentControl::Stop => this.stop_agent("Stopped.", cx),
                AgentControl::TookOver => {
                    this.trace.push(Kind::Info, "User took over", None);
                    this.interrupt_pending = false;
                    this.stop_agent("You took over the page. Press Continue when you want the agent to pick up from there.", cx);
                    this.set_can_continue(true, cx);
                }
                AgentControl::Continue => this.continue_agent(cx),
                AgentControl::KeepControl => {
                    this.set_can_continue(false, cx);
                    cx.notify();
                }
            }
        });
        // The sidebar tab's ×: back beside the page.
        let dock_sub = cx.subscribe(
            browser,
            |this: &mut Self, _, _: &browser_pane::DockSidebar, cx| this.set_popped_out(false, cx),
        );
        let browsing_sub = cx.subscribe(browser, |this: &mut Self, _, _: &BrowsingChanged, cx| {
            if matches!(this.tab, SidebarTab::History | SidebarTab::Focus) {
                cx.notify();
            }
        });
        let fullscreen_sub = cx.subscribe(browser, |_: &mut Self, _, _: &FullscreenChanged, cx| {
            cx.notify()
        });
        self._subscriptions
            .extend([control_sub, dock_sub, browsing_sub, fullscreen_sub]);
        self.observe_profile_pane(browser, cx);
    }

    pub(super) fn background_running(&self) -> bool {
        self.background.values().any(|chat| chat.busy)
    }

    pub(super) fn route_event(
        &mut self,
        id: chats::ChatId,
        event: AgentEvent,
        cx: &mut Context<Self>,
    ) {
        if self.chat_id == id {
            self.on_event(event, cx);
            return;
        }
        let Some(mut chat) = self.background.remove(&id) else {
            return;
        };
        chat.exchange(self);
        self.background_event = true;
        let stopped = std::mem::take(&mut self.stopping);
        let interrupt = std::mem::take(&mut self.interrupt_pending);
        let unsent = std::mem::take(&mut self.interrupt_unsent);
        self.on_event(event, cx);
        self.stopping = stopped;
        self.interrupt_pending = interrupt;
        self.interrupt_unsent = unsent;
        self.background_event = false;
        chat.exchange(self);
        self.background.insert(id, chat);
        cx.notify();
    }

    pub(super) fn can_leave_running(&self) -> bool {
        !self.stopping
            && !self.interrupt_pending
            && self.jev_pending.is_none()
            && self.order_task.is_none()
            && !self.needs_key
            && !self.sharing()
            && self.preview.is_none()
            && !self.read_exception
    }

    pub(super) fn switch_from_strip(
        &mut self,
        id: chats::ChatId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_id == id || !self.busy || self.background.contains_key(&id) {
            self.switch_chat(id, cx);
            return;
        }
        if !self.can_leave_running() {
            self.busy_guard(cx);
            return;
        }
        let (bridge, requests) = rail_browser::bridge::channel();
        let cef = self.browser.read(cx).availability();
        let browser = cx.new(|cx| BrowserPane::new(cef, self.store.clone(), requests, window, cx));
        self.subscribe_pane(&browser, cx);
        let change_log = change_log::ChangeLog::new(cx);
        self._subscriptions
            .push(cx.subscribe(&change_log.filter, |_, _, _: &Changed, cx| cx.notify()));
        self.background.insert(
            id,
            LiveChat {
                chat_id: id,
                browser,
                bridge,
                change_log,
                trace: Trace::open_chat(id, self.chats.clone()),
                settings: self.settings.clone(),
                items: load_items(&self.chats, id),
                receipts: self.chats.operations(id).unwrap_or_default(),
                task_plan: self.chats.plan(id),
                agent: None,
                _events: None,
                approvals: Vec::new(),
                reviewed: Default::default(),
                pending_sentence: String::new(),
                page_labels: Vec::new(),
                streaming: None,
                stream_saved: Instant::now(),
                pending_recap: None,
                last_sent: None,
                jev_context: Vec::new(),
                status: "".into(),
                busy: false,
                routes: Default::default(),
                can_continue: false,
            },
        );
        self.activate_live(id, cx);
        window.focus(&self.input.focus_handle(cx));
    }

    pub(super) fn activate_live(&mut self, id: chats::ChatId, cx: &mut Context<Self>) {
        if !self.can_leave_running() {
            self.notice(
                "Finish the pending review, handoff or local task before switching.".into(),
            );
            cx.notify();
            return;
        }
        let Some(mut incoming) = self.background.remove(&id) else {
            return;
        };
        self.save_draft(cx);
        self.set_popped_out(false, cx);
        self.browser
            .update(cx, |b, _| b.park(true));
        incoming.exchange(self);
        self.browser.update(cx, |b, _| b.park(false));
        self.background.insert(incoming.chat_id, incoming);
        *self.watch_bridge.lock().unwrap() = self.bridge.clone();
        self.sync_collection(cx);
        self.chats.mark_active(id);
        self.load_draft(cx);
        self.reload_changes();
        self.chat_list_open = false;
        self.confirm_delete = None;
        self.expanded.clear();
        self.chat_select.clear();
        self.operation_filter = None;
        self.focus_chat_pending = true;
        self.tab = SidebarTab::Chat;
        self.refresh_placeholder(cx);
        if self.agent.is_none() && !self.busy {
            self.start_backend(cx);
        }
        self.publish_home(cx);
        self.scroll_to_bottom();
        cx.notify();
    }
}
