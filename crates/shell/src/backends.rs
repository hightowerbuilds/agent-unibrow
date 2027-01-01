//! Which agent does the work: starting a backend (Claude Code, Codex,
//! OpenCode or the API), switching between them, choosing a model, and
//! the tools a new agent is given.

use super::*;

#[derive(Default)]
pub(super) struct ModelMenu {
    pub(super) open: bool,
    /// None shows just the list of agents.
    pub(super) agent: Option<BackendKind>,
    /// Picking a model starts a chat with it instead of changing this one's.
    pub(super) new_chat: bool,
    /// Model names by agent and model, as looking them up can read a file.
    labels: std::cell::RefCell<std::collections::HashMap<(BackendKind, String), SharedString>>,
    /// Loaded on first use and shared with Settings and Home.
    pub(super) opencode_models: Option<Vec<ModelChoice>>,
}

fn kind_from_key(key: &str) -> Option<BackendKind> {
    BackendKind::ALL.into_iter().find(|k| backend_key(*k) == key)
}

/// Gives chats saved before each had its own agent and model the ones they
/// would have run with: the agent that knows the conversation, if any.
pub(super) fn adopt_models(chats: &chats::Chats, settings: &Settings) {
    for chat in chats.all().into_iter().filter(|c| c.agent.is_none()) {
        let kind = chat
            .backend
            .as_deref()
            .and_then(kind_from_key)
            .filter(|k| *k != BackendKind::AnthropicApi)
            .unwrap_or(settings.backend);
        chats.set_model(chat.id, &backend_key(kind), settings.model(kind));
    }
}

/// `settings` with the agent and model chat `id` uses.
pub(super) fn settings_for(chats: &chats::Chats, id: chats::ChatId, mut settings: Settings) -> Settings {
    if let Some(chat) = chats.get(id)
        && let Some(kind) = chat.agent.as_deref().and_then(kind_from_key)
    {
        settings.backend = kind;
        if let Some(model) = chat.model {
            settings.set_model(kind, model);
        }
    }
    settings
}

impl Shell {
    pub(super) fn chat_settings(&self, id: chats::ChatId) -> Settings {
        settings_for(&self.chats, id, self.chat.settings.clone())
    }

    /// Saves the agent and model of the chat on screen, which the next new
    /// chat also starts with.
    fn keep_model(&self) {
        let s = &self.chat.settings;
        self.chats.set_model(self.chat.chat_id, &backend_key(s.backend), s.model(s.backend));
        s.save();
    }

    /// A saved chat with the agent and model of the one on screen.
    pub(super) fn create_chat(&self) -> chats::ChatId {
        let id = self.chats.create();
        let s = &self.chat.settings;
        self.chats.set_model(id, &backend_key(s.backend), s.model(s.backend));
        id
    }

    /// A chat's agent and model, as its tab shows them.
    pub(super) fn chat_model(&self, chat: &chats::Chat) -> Option<SharedString> {
        let kind = chat.agent.as_deref().and_then(kind_from_key)?;
        let model = chat.model.clone().unwrap_or_default();
        let mut labels = self.model_menu.labels.borrow_mut();
        let label = labels.entry((kind, model)).or_insert_with_key(|(kind, model)| {
            let name = agent_core::models::label(*kind, model, self.model_menu.opencode_models.as_deref().unwrap_or(&[]));
            format!("{} · {name}", kind.label()).into()
        });
        Some(label.clone())
    }

    /// Whether the user has said anything in this chat yet.
    fn chat_started(&self) -> bool {
        self.chat.items.iter().any(|i| i.kind == ItemKind::User)
    }

    /// Starts a chat with this agent and model. A chat nothing was said in
    /// yet becomes that chat.
    pub(super) fn new_chat_with(&mut self, kind: BackendKind, model: String, window: &mut Window, cx: &mut Context<Self>) {
        self.model_menu.open = false;
        if !self.chat.busy && !self.chat_started() {
            self.chat_list_open = false;
            self.select_model(kind, model, cx);
            window.focus(&self.input.focus_handle(cx));
            return;
        }
        if self.chat.busy && !self.can_leave_running() && self.busy_guard(cx) {
            return;
        }
        let id = self.chats.create();
        self.chats.set_model(id, &backend_key(kind), &model);
        self.switch_from_strip(id, window, cx);
        if self.chat.chat_id == id {
            self.chat.settings.save();
        }
        window.focus(&self.input.focus_handle(cx));
    }

    pub(super) fn ask_for_key(&mut self, message: &str, cx: &mut Context<Self>) {
        self.save_draft(cx);
        self.input.update(cx, |i, cx| i.set_text("", cx));
        self.needs_key = true;
        self.notice(message.to_string());
        self.input.update(cx, |i, cx| {
            i.set_masked(true, cx);
            i.set_placeholder("sk-ant-…", cx);
        });
        cx.notify();
    }

    /// Starts the selected backend, asking for an API key first if it needs one.
    /// Whether the user holds a page they took from the agent. The bar
    /// above the tabs and the chat's Continue button both follow it.
    pub(super) fn set_can_continue(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.chat.can_continue != on {
            self.chat.can_continue = on;
            self.chat.browser.update(cx, |b, cx| b.set_user_control(on, cx));
        }
    }

    /// Hands the page back after a take-over: the agent carries on from
    /// where the page is now.
    pub(super) fn continue_agent(&mut self, cx: &mut Context<Self>) {
        self.submit("I've done my part on the page. Carry on from where the page is now.".into(), cx)
    }

    /// What the chat box invites: steering while the agent works, otherwise
    /// a request to the agent chosen now. The key prompt keeps its own.
    pub(super) fn refresh_placeholder(&mut self, cx: &mut Context<Self>) {
        if self.needs_key {
            return;
        }
        let text = if self.chat.busy { BUSY_PLACEHOLDER } else { idle_placeholder(self.chat.settings.backend) };
        self.input.update(cx, |i, cx| i.set_placeholder(text, cx));
    }

    pub(super) fn start_backend(&mut self, cx: &mut Context<Self>) {
        let kind = self.chat.settings.backend;
        if kind.needs_api_key() {
            match load_api_key() {
                Some(key) => self.start_agent(Some(key), cx),
                None => self.ask_for_key("Paste your Anthropic API key and press Enter to save it in the keyring. Esc cancels setup.", cx),
            }
        } else {
            self.start_agent(None, cx);
        }
    }

    pub(super) fn switch_backend(&mut self, kind: BackendKind, cx: &mut Context<Self>) {
        if kind == self.chat.settings.backend && self.chat.agent.is_some() {
            return;
        }
        self.end_agent(cx);
        self.chat.settings.backend = kind;
        self.keep_model();
        self.refresh_placeholder(cx);
        // The chat stays; the new backend gets a recap with the next message.
        self.chat.pending_recap = self.chats.recap(self.chat.chat_id, RECAP_CHARS);
        let model = self.model_label(kind);
        if self.chat_started() {
            self.push(ItemKind::System, format!("Switched to {} · {model}. You can review any chat recap before sharing.", kind.label()));
        }
        self.chat.trace.push(Kind::Info, format!("Switched agent to {} · {model}", kind.label()), None);
        self.start_backend(cx);
        cx.notify();
    }

    /// Picks a backend and model from the model menu.
    pub(super) fn select_model(&mut self, kind: BackendKind, id: String, cx: &mut Context<Self>) {
        self.model_menu.open = false;
        if kind != self.chat.settings.backend {
            self.chat.settings.set_model(kind, id);
            self.switch_backend(kind, cx);
            return;
        }
        if self.chat.settings.model(kind) == id && self.chat.agent.is_some() {
            cx.notify();
            return;
        }
        self.end_agent(cx);
        self.chat.settings.set_model(kind, id);
        self.keep_model();
        let model = self.model_label(kind);
        if kind == BackendKind::AnthropicApi {
            // The API conversation is tied to the model that wrote it.
            self.skip_resume = true;
            self.chat.pending_recap = self.chats.recap(self.chat.chat_id, RECAP_CHARS);
            if self.chat_started() {
                self.push(ItemKind::System, format!("Switched to {model}. You can review any chat recap before sharing."));
            }
        } else if self.chat_started() {
            self.push(ItemKind::System, format!("Switched to {model}. It carries on with this chat."));
        }
        self.chat.trace.push(Kind::Info, format!("Switched model to {} · {model}", kind.label()), None);
        self.start_backend(cx);
        cx.notify();
    }

    pub(super) fn model_label(&self, kind: BackendKind) -> String {
        agent_core::models::label(kind, self.chat.settings.model(kind), self.model_menu.opencode_models.as_deref().unwrap_or(&[]))
    }

    pub(super) fn toggle_model_menu(&mut self, cx: &mut Context<Self>) {
        self.model_menu.open = !self.model_menu.open;
        self.model_menu.agent = None;
        self.model_menu.new_chat = false;
        if self.model_menu.open {
            self.load_opencode_models(cx);
        }
        cx.notify();
    }

    /// The model menu, to start a chat with the model picked.
    pub(super) fn open_new_chat_menu(&mut self, cx: &mut Context<Self>) {
        self.model_menu.open = true;
        self.model_menu.agent = Some(self.chat.settings.backend);
        self.model_menu.new_chat = true;
        self.load_opencode_models(cx);
        cx.notify();
    }

    /// Asks OpenCode for its models, once (the Model menu and Settings).
    pub(super) fn load_opencode_models(&mut self, cx: &mut Context<Self>) {
        if self.model_menu.opencode_models.is_none() {
            self.model_menu.opencode_models = Some(vec![]);
            let task = cx.background_spawn(async { agent_core::models::opencode_models() });
            cx.spawn(async move |this, cx| {
                let models = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.model_menu.opencode_models = Some(models);
                    this.model_menu.labels.borrow_mut().clear();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Ends the running agent before another starts.
    pub(super) fn end_agent(&mut self, cx: &mut Context<Self>) {
        // Dropping the handle ends the old agent; dropping pending approval
        // senders answers them with Deny.
        self.recap_preview = None;
        self.read_exception = false;
        self.drop_queued_steering();
        self.chat.agent = None;
        self.chat._events = None;
        self.chat.approvals.clear();
        self.end_stream();
        self.set_busy(false, "", cx);
        if self.needs_key {
            self.needs_key = false;
            self.input.update(cx, |i, cx| i.set_masked(false, cx));
            self.refresh_placeholder(cx);
            self.load_draft(cx);
        }
    }

    pub(super) fn register_normal_tools(&mut self, registry: &mut Registry) {
        // Isolated test instances never get the user's real Gmail: they'd
        // be signed in through the shared keyring otherwise.
        let test_instance = if experiment() {
            !router::instance::beam_connected()
        } else {
            router::instance::isolated() && std::env::var("UNIBROW_ALLOW_GMAIL").as_deref() != Ok("1")
        };
        let mut codes: Option<Arc<dyn router::CodeSource>> = None;
        let mut notes = if test_instance {
            // Test hook: a fake inbox file stands in for Gmail's codes.
            if let Some(path) = test_hooks::var("UNIBROW_TEST_INBOX") {
                codes = Some(Arc::new(rail_api::codes::FileCodes(path.into())));
            }
            if let Some(mode) = test_hooks::var("UNIBROW_TEST_OUTBOX") {
                if mode == "draft" {
                    registry.add_tool(Arc::new(rail_api::gmail::CreateDraft::Fixture(
                        chats::Chats::default_path().with_file_name("test-draft.json"),
                    )));
                }
                registry.add_tool(Arc::new(rail_api::gmail::SendEmail::Fixture {
                    outbox: chats::Chats::default_path().with_file_name("test-outbox"),
                    lose_reply: mode == "disconnect",
                }));
            }
            // ...and a calendar file for Google Calendar.
            if let Some(path) = test_hooks::var("UNIBROW_TEST_CALENDAR") {
                registry.add_rail(&rail_api::ApiRail::test_calendar(path.into()));
            }
            vec![if experiment() { "Gmail tools off in the experiment profile" } else { "Gmail tools off in this test instance" }.to_string()]
        } else {
            let (rail, mut notes) = rail_api::ApiRail::from_config();
            registry.add_rail(&rail);
            codes = rail.code_source();
            // MCP servers the user added (mcp-servers.json).
            registry.add_rail(&self.mcp);
            notes.extend(self.mcp.notes());
            notes
        };
        self.chat.mcp_offered = registry.count(rail_mcp::PREFIX);
        for tool in browsing::tools(self.store.clone()) {
            registry.add_tool(tool);
        }
        for tool in rail_browser::tools::tools_for_chat(self.chat.bridge.clone(), self.store.clone(), codes, self.chat.trace.path()) {
            registry.add_tool(tool);
        }
        if self.agents_can_ask_jev() {
            registry.add_tool(rail_browser::tools::ask_jev_tool(
                self.chat.bridge.clone(),
                self.jev.agents.clone(),
                test_hooks::decision_port(),
            ));
        }
        // Shopping over UCP (M3). Test instances get their stores from a
        // local fixture server, never the real web.
        match test_hooks::var("UNIBROW_TEST_UCP") {
            Some(base) => {
                if test_hooks::var("UNIBROW_TEST_DELEGATE").as_deref() == Some("1") {
                    let client = Arc::new(rail_commerce::Client::for_tests(base.clone()));
                    registry.add_tool(Arc::new(rail_commerce::delegated::TestCheckout(client)));
                }
                registry.add_rail(&rail_commerce::CommerceRail::for_tests(base));
            }
            None if !test_instance => match rail_commerce::CommerceRail::configured() {
                Ok(rail) => registry.add_rail(&rail),
                Err(note) => notes.push(note),
            },
            None => {}
        }
        if experiment() && !router::instance::beam_connected() {
            registry.add_tool(Arc::new(rail_commerce::zinc::ZincSandbox));
        }
        // Files on the user's computer (a sandbox folder in test instances).
        registry.add_rail(&rail_files::FilesRail::new((*self.files_cfg).clone()));
        registry.add_tool(chats::TaskProgress::new(self.chats.clone(), self.chat.chat_id));
        registry.add_tool(Arc::new(home::Customize));
        registry.add_tool(Arc::new(browser_pane::playlist::Compile));
        registry.add_tool(Arc::new(crate::garble::Narrate));
        registry.add_tool(Arc::new(crate::report::Report));
        registry.add_tool(Arc::new(browser_pane::studio::Clip(self.chat.bridge.clone())));
        registry.add_tool(Arc::new(browser_pane::studio::Record(self.chat.bridge.clone())));
        for n in &notes {
            self.chat.trace.push(Kind::Info, n.clone(), None);
        }
        if !test_instance && notes.iter().any(|n| n.starts_with("Gmail tools off")) {
            let path = rail_api::client_secret_path().map(|p| p.display().to_string()).unwrap_or_default();
            self.notice(format!(
                "Gmail isn't connected yet. Save a Google OAuth client (Desktop app) as {path} and restart to enable it."
            ));
        }
    }

    pub(super) fn start_agent(&mut self, api_key: Option<String>, cx: &mut Context<Self>) {
        let mut registry = Registry::new();
        let strict = self.strict_reads();
        if strict && !self.read_exception {
            registry.add_tool(Arc::new(rail_browser::tools::FocusRead(self.chat.bridge.clone(), self.store.clone())));
        } else {
            self.register_normal_tools(&mut registry);
        }
        self.chat.trace.push(Kind::Info, format!("Starting {}", self.chat.settings.backend.label()), None);
        // Pick the chat up where it left off (C1.2), or recap it for a
        // backend that has never seen it.
        let backend_key = backend_key(self.chat.settings.backend);
        let chat = self.chats.get(self.chat.chat_id);
        // Resuming provider state can bring back a stale tool call from a
        // checkout interrupted before confirmation. Keep the local history
        // and receipt, but leave the earlier instructions out of recovery.
        let recovering = self.chat.receipts.iter().any(|op| op.unresolved());
        let fresh = std::mem::take(&mut self.skip_resume) || strict || recovering;
        if recovering {
            self.chat.trace.push(Kind::Info, "Fresh agent session for an unresolved action", None);
        }
        let resume = chat.as_ref().filter(|c| !fresh && c.backend.as_deref() == Some(backend_key.as_str())).and_then(|c| c.resume.clone());
        // A chat saved by an earlier version can end on an answer its agent
        // session never saw; the recap carries it over.
        let unseen_answer = self.chat.items.iter().rev().take_while(|i| i.kind != ItemKind::User).any(|i| i.kind == ItemKind::Source);
        if strict || recovering {
            self.chat.pending_recap = None;
        } else if self.chat.pending_recap.is_none() && (resume.is_none() || unseen_answer) {
            self.chat.pending_recap = self.chats.recap(self.chat.chat_id, RECAP_CHARS);
        }
        let (handle, events) = agent_core::spawn_in_chat(
            self.chat.settings.clone(),
            api_key,
            registry,
            self.policy.clone(),
            resume,
            Some((self.chats.clone(), self.chat.chat_id)),
        );
        self.chat.agent = Some(handle);
        let owner = self.chat.chat_id;
        self.chat._events = Some(cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                if this.update(cx, |shell, cx| shell.route_event(owner, ev, cx)).is_err() {
                    break;
                }
            }
        }));
        // On restart inspect only the open page, never navigate or resubmit.
        for op in self.chat.receipts.clone().into_iter().filter(|o| o.tool == "payment" && o.unresolved()) {
            let chat = self.chat.chat_id;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |s, cx| {
                    if s.chat.chat_id == chat {
                        s.check_receipt(op, cx)
                    }
                });
            })
            .detach();
        }
        self.publish_home(cx);
        cx.notify();
    }
}
