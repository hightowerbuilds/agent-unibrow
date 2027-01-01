//! A running chat retains its own browser request channel, pane and agent.
//! GPUI delivers events serially. Bind the owning chat for the duration of
//! one event so foreground and background use the same receipt and audit code.
use super::*;

/// Everything that belongs to one chat while it runs: its agent, page,
/// conversation and the state of the turn in progress. The shell holds the
/// chat on screen in `Shell::chat` and the others in `Shell::background`;
/// switching chats, or handling a background chat's event, swaps whole
/// sessions, so a field added here can't be left behind.
pub(super) struct ChatSession {
    pub(super) chat_id: chats::ChatId,
    pub(super) browser: Entity<BrowserPane>,
    pub(super) bridge: BrowserBridge,
    pub(super) agent: Option<AgentHandle>,
    /// How many MCP server tools the agent was started with; more may
    /// have connected since.
    pub(super) mcp_offered: usize,
    pub(super) _events: Option<Task<()>>,
    pub(super) settings: Settings,
    /// The chat's messages.
    pub(super) items: Vec<Item>,
    pub(super) approvals: Vec<PendingApproval>,
    pub(super) trace: Trace,
    /// The agent's checklist for this chat (7.4), shown above the messages.
    pub(super) task_plan: Option<chats::TaskPlan>,
    pub(super) receipts: Vec<chats::operations::Operation>,
    pub(super) reviewed: agent_core::control::Plan,
    /// The reply's current sentence, until it ends and can be checked.
    pub(super) pending_sentence: String,
    /// Index of the assistant item currently receiving streamed text.
    pub(super) streaming: Option<usize>,
    pub(super) stream_saved: Instant,
    /// Context for a model that couldn't resume this chat; goes with the
    /// next message.
    pub(super) pending_recap: Option<String>,
    /// The last message sent, for resending after a failed resume.
    pub(super) last_sent: Option<String>,
    pub(super) status: SharedString,
    pub(super) busy: bool,
    pub(super) routes: routes::Routes,
    /// The user took over the page; offer to hand it back.
    pub(super) can_continue: bool,
    /// The agent's file changes, with undo and blame (change_log.rs).
    pub(super) change_log: change_log::ChangeLog,
    /// Stop was pressed and the agent hasn't finished stopping yet.
    pub(super) stopping: bool,
    /// Interrupt was pressed: send the queued steering once stopped.
    pub(super) interrupt_pending: bool,
    /// How many of the newest queued messages came from Interrupt (or were
    /// typed while stopping) and so were never handed to the agent.
    pub(super) interrupt_unsent: usize,
}

impl ChatSession {
    /// A chat that isn't running anything yet.
    pub(super) fn idle(
        chat_id: chats::ChatId,
        browser: Entity<BrowserPane>,
        bridge: BrowserBridge,
        change_log: change_log::ChangeLog,
        settings: Settings,
        chats: &Arc<chats::Chats>,
    ) -> Self {
        Self {
            chat_id,
            browser,
            bridge,
            change_log,
            settings,
            trace: Trace::open_chat(chat_id, chats.clone()),
            items: load_items(chats, chat_id),
            receipts: chats.operations(chat_id).unwrap_or_default(),
            task_plan: chats.plan(chat_id),
            agent: None,
            _events: None,
            approvals: Vec::new(),
            reviewed: Default::default(),
            pending_sentence: String::new(),
            streaming: None,
            stream_saved: Instant::now(),
            pending_recap: None,
            last_sent: None,
            status: "".into(),
            busy: false,
            routes: Default::default(),
            can_continue: false,
            stopping: false,
            mcp_offered: 0,
            interrupt_pending: false,
            interrupt_unsent: 0,
        }
    }

    fn exchange(&mut self, shell: &mut Shell) {
        std::mem::swap(self, &mut shell.chat);
    }
}

impl ChatSession {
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
        browser.update(cx, |b, _| b.count_activity(self.activity.store.clone()));
        let control_sub = cx.subscribe(browser, |this: &mut Self, pane, ev: &AgentControl, cx| {
            if pane != this.chat.browser { return; }
            match ev {
                AgentControl::Stop => this.stop_agent("Stopped.", cx),
                AgentControl::TookOver => {
                    this.chat.trace.push(Kind::Info, "User took over", None);
                    this.chat.interrupt_pending = false;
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
        let alert_sub = cx.subscribe(browser, |this: &mut Self, pane, _: &browser_pane::AlertMe, cx| {
            this.tab = SidebarTab::Watches;
            this.sidebar.open = true;
            if this.sidebar.popped_out {
                pane.update(cx, |b, cx| b.show_sidebar_tab(cx));
            }
            cx.notify();
        });
        let browsing_sub = cx.subscribe(browser, |this: &mut Self, _, _: &BrowsingChanged, cx| {
            if matches!(this.tab, SidebarTab::History | SidebarTab::Watches | SidebarTab::Jev | SidebarTab::Permissions)
                || (this.tab == SidebarTab::Settings && this.settings_sub == crate::settings_tab::SettingsSub::Preferences)
            {
                cx.notify();
            }
        });
        let fullscreen_sub = cx.subscribe(browser, |_: &mut Self, _, _: &FullscreenChanged, cx| {
            cx.notify()
        });
        let studio_sub = cx.subscribe(browser, |this: &mut Self, _, ev: &browser_pane::studio::Changed, cx| {
            if this.tab == SidebarTab::Studio {
                if ev.saved { this.refresh_videos(cx); }
                cx.notify();
            }
        });
        self._subscriptions
            .extend([control_sub, dock_sub, alert_sub, browsing_sub, fullscreen_sub, studio_sub]);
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
        if self.chat.chat_id == id {
            self.on_event(event, cx);
            return;
        }
        let Some(mut chat) = self.background.remove(&id) else {
            return;
        };
        // The whole session changes places, its stop and interrupt state
        // included, so the event is handled as that chat's own.
        let follows = self.board.follows(id);
        chat.exchange(self);
        self.background_event = true;
        self.on_event(event, cx);
        self.background_event = false;
        chat.exchange(self);
        self.background.insert(id, chat);
        if follows {
            self.board.follow(id);
        }
        cx.notify();
    }

    pub(super) fn can_leave_running(&self) -> bool {
        !self.chat.stopping
            && !self.chat.interrupt_pending
            && !self.jev.browsing()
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
        if self.chat.chat_id == id || !self.chat.busy || self.background.contains_key(&id) {
            self.switch_chat(id, cx);
            return;
        }
        if !self.can_leave_running() {
            self.busy_guard(cx);
            return;
        }
        let (bridge, requests) = rail_browser::bridge::channel();
        let cef = self.chat.browser.read(cx).availability();
        let browser = cx.new(|cx| BrowserPane::new(cef, self.store.clone(), requests, window, cx));
        self.subscribe_pane(&browser, cx);
        let change_log = change_log::ChangeLog::new(cx);
        self._subscriptions
            .push(cx.subscribe(&change_log.filter, |_, _, _: &Changed, cx| cx.notify()));
        self.background.insert(
            id,
            ChatSession::idle(id, browser, bridge, change_log, self.chat_settings(id), &self.chats),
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
        // Each running chat has its own pages: a popped-out sidebar moves
        // to the strip of the chat it now shows.
        let popped = self.sidebar.popped_out;
        self.set_popped_out(false, cx);
        self.chat.browser
            .update(cx, |b, _| b.park(true));
        incoming.exchange(self);
        self.chat.browser.update(cx, |b, _| b.park(false));
        self.set_popped_out(popped, cx);
        self.background.insert(incoming.chat_id, incoming);
        *self.watch_bridge.lock().unwrap() = self.chat.bridge.clone();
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
        if self.chat.agent.is_none() && !self.chat.busy {
            self.start_backend(cx);
        }
        self.publish_home(cx);
        self.scroll_to_bottom();
        cx.notify();
    }
}
