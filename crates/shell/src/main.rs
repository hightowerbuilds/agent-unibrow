//! agent-unibrow shell.
//!
//! The conversation sidebar docks beside the browser or floats over it.
//! The agent runs on its own thread and sends events over a channel.
//!
//! This file has the `Shell` itself: its state, `new`, the sidebar frame
//! and `render`. The rest of `impl Shell` is in modules by subject:
//! `backends` (which agent and model), `turns` (sending, steering and the
//! agent's events), `chat_view`, `history_tab`, `alerts_tab`, `settings_tab`,
//! `home_bridge` (the home page), `jev_learning`, and the smaller ones
//! declared below.

mod activity;
mod ad_profile;
mod adblock_settings;
mod backends;
mod background;
mod browser_pane;
mod chat_view;
mod alerts_tab;
mod learning_tab;
mod saved_logins;
mod history_tab;
mod home_bridge;
mod jev_learning;
mod jev_tab;
mod turns;
mod trial;
mod desktop;
#[cfg(debug_assertions)]
mod dev;
mod accessibility;
mod chat_board;
mod chat_text;
mod change_log;
mod chat_tools;
mod studio_tab;
mod report;
mod garble;
mod voice_panel;
mod sidebar_width;
mod explained;
mod full_screen;
mod home;
mod jev_worker;
mod kept;
mod markdown;
mod share;
mod safety;
mod settings_tab;
mod preferences;
mod site_icons;
mod task_plan;
mod control;
mod test_hooks;
mod text_input;
mod theme;
mod tooltip;
#[cfg(test)]
mod ui_tests;
mod watcher;
mod routes;
mod orders;

use agent_core::{AgentEvent, AgentHandle, Approval, BackendKind, Settings};
use gpui::{
    AnyView, App, Application, Bounds, Context, Entity, FocusHandle, Focusable, ScrollHandle, SharedString,
    StyleRefinement, Subscription, Task, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};
use policy::Policy;
use preferences::SidebarSide;
use router::Registry;
use agent_core::models::ModelChoice;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use browser_pane::{AgentControl, BrowserPane, BrowsingChanged, FullscreenChanged};
use rail_browser::BrowserBridge;
use browsing::{Browsing, site_of};
use text_input::{Changed, Submit, TextInput};
use trace::{Kind, Trace};

gpui::actions!(
    shell,
    [ToggleSidebar, ShowChat, ShowHistory, ShowAdProfile, ShowActivity, ShowJev, ShowTrace, ShowExplained, ShowStudio, ShowSettings, TogglePopOut, StopAgent, TakeOver, ReviewFocus, ReviewNext, ReviewChoose, LargeText, PrintPage, ReopenTabs, Quit, NewTab, CloseTab, NextTab, PrevTab, FocusAddress, FindInPage, ZoomIn, ZoomOut, ZoomReset]
);

#[cfg(debug_assertions)]
gpui::actions!(beam_workspace, [ToggleSize]);

const KEYRING_SERVICE: &str = "agent-unibrow";
const KEYRING_API_KEY: &str = "anthropic-api-key";
fn experiment() -> bool {
    router::instance::experiment()
}

fn profile_label() -> &'static str {
    if router::instance::beam_connected() { return "Elixir connected"; }
    if router::instance::beam_desktop() { return "Elixir workspace"; }
    if experiment() {
        "Experiment"
    } else if router::instance::isolated() {
        "Isolated test"
    } else {
        "Daily"
    }
}

fn model_keyring() -> &'static str {
    if router::instance::beam_desktop() { return "agent-unibrow-beam"; }
    if experiment() { "agent-unibrow-experiment" } else { KEYRING_SERVICE }
}
const DETAIL_CHARS: usize = 6000;

#[derive(Clone, Copy, PartialEq)]
enum ItemKind {
    User,
    Assistant,
    /// A page an answer was read from. Kept so chats saved by earlier
    /// versions still show their source links.
    Source,
    Note,
    Error,
    PageWarning,
    System,
    /// Typed while the agent was working (chats roadmap C3).
    Steer(SteerState),
}

#[derive(Clone, Copy, PartialEq)]
enum SteerState {
    /// Waiting for the agent's next step.
    Queued,
    Delivered,
    Late,
    /// The turn was stopped before it got there.
    NotSent,
}

impl ItemKind {
    /// How the chat store names it.
    fn key(self) -> &'static str {
        match self {
            ItemKind::User => "user",
            ItemKind::Assistant => "assistant",
            ItemKind::Source => "subq_source",
            ItemKind::Note => "note",
            ItemKind::Error => "error",
            ItemKind::PageWarning => "page_warning",
            ItemKind::System => "system",
            ItemKind::Steer(SteerState::Queued) => "steer_queued",
            ItemKind::Steer(SteerState::Delivered) => "steer",
            ItemKind::Steer(SteerState::Late) => "steer_late",
            ItemKind::Steer(SteerState::NotSent) => "steer_not_sent",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "user" => ItemKind::User,
            "assistant" => ItemKind::Assistant,
            "subq_source" => ItemKind::Source,
            "note" => ItemKind::Note,
            "error" => ItemKind::Error,
            "page_warning" => ItemKind::PageWarning,
            "steer" => ItemKind::Steer(SteerState::Delivered),
            "steer_late" => ItemKind::Steer(SteerState::Late),
            // A queued message from a session that ended never arrived.
            "steer_queued" | "steer_not_sent" => ItemKind::Steer(SteerState::NotSent),
            _ => ItemKind::System,
        }
    }
}

/// What the empty chat box says while nothing is running: it names the
/// agent that will answer.
fn idle_placeholder(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::ClaudeCode | BackendKind::AnthropicApi => "Ask Claude to do something…",
        BackendKind::Codex => "Ask Codex to do something…",
        BackendKind::OpenCode => "Ask OpenCode to do something…",
    }
}

const PAGE_WARNING: &str = "A page tried to give the agent instructions. Review any request to share information or take action.";
const BUSY_PLACEHOLDER: &str = "Steer: add to what it's doing… (Enter)";

/// The name a backend's resume handle is saved under.
fn backend_key(kind: BackendKind) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn load_items(chats: &chats::Chats, id: chats::ChatId) -> Vec<Item> {
    chats
        .items(id)
        .into_iter()
        .map(|i| Item::new(ItemKind::from_key(&i.kind), i.text, Some(i.id)))
        .collect()
}

/// Whether a list scrolled to `offset` (zero at the top, more negative
/// further down) is showing its end, give or take a line and a half.
fn at_end(offset: gpui::Pixels, max_offset: gpui::Pixels) -> bool {
    -offset >= max_offset - px(32.)
}

struct Item {
    kind: ItemKind,
    text: String,
    /// Its row in the chat store; `None` for notices that aren't kept.
    db: Option<chats::ItemId>,
    /// What's drawn for `text`, made when first needed.
    shown: std::cell::OnceCell<std::rc::Rc<chat_text::Shown>>,
}

impl Item {
    fn new(kind: ItemKind, text: String, db: Option<chats::ItemId>) -> Self {
        Self { kind, text, db, shown: Default::default() }
    }

    /// Adds to the text (a reply as it streams).
    fn append(&mut self, more: &str) {
        self.text.push_str(more);
        self.shown = Default::default();
    }

    fn shown(&self) -> &std::rc::Rc<chat_text::Shown> {
        // Replies and the agent's notes are markdown; the rest is as typed.
        self.shown.get_or_init(|| chat_text::Shown::new(&self.text, matches!(self.kind, ItemKind::Assistant | ItemKind::Note)))
    }

    /// The text as drawn: what a selection covers and copies.
    fn display(&self) -> &str {
        &self.shown().text
    }
}

/// How often a streaming reply is saved while it grows.
const STREAM_SAVE_EVERY: Duration = Duration::from_secs(1);
/// Longest recap given to a model that can't resume a chat.
const RECAP_CHARS: usize = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    // Models opens directly to conversation, including approval shortcuts.
    /// Models › LLM: chats with the language models.
    Chat,
    /// Models › Jev: the decision model, asked directly (jev_tab.rs).
    Jev,
    Permissions,
    /// History, changes and trace, as sub-tabs ([`HistorySub`]).
    History,
    /// Long Cron: pages the app checks by itself (alerts_tab.rs).
    Watches,
    Studio,
    Settings,
}

/// The sub-tabs of the History tab.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HistorySub {
    Activity,
    AdProfile,
    Visits,
    Bookmarks,
    Trace,
    /// The agent's changes to files (change_log.rs).
    Changes,
}

/// Width of the bumper strip that toggles the sidebar (and, dragged,
/// resizes it: sidebar_width.rs).
const BUMPER_WIDTH: f32 = 14.;

struct PendingApproval {
    id: String,
    name: String,
    description: String,
    reason: String,
    /// Screenshot saved with the trace entry, shown on the card.
    image: Option<std::path::PathBuf>,
    /// What "always allow" would cover (`router::kind`), if narrower
    /// than the tool.
    kind: &'static str,
    respond: Option<agent_core::ApprovalSender>,
}

struct Shell {
    background: std::collections::HashMap<chats::ChatId, background::ChatSession>,
    background_event: bool,
    /// The chat on screen: its agent, page, conversation and turn state.
    chat: background::ChatSession,
    watch_bridge: Arc<Mutex<BrowserBridge>>,
    alert: alerts_tab::AlertSetup,
    ad_profile: ad_profile::Dashboard,
    activity: activity::Activity,
    focus_handle: FocusHandle,
    input: Entity<TextInput>,
    store: Arc<Browsing>,
    history_filter: Entity<TextInput>,
    login: saved_logins::LoginForm,
    /// Jev learning is showing one site's view (roadmap 8.6).
    site_view: Option<String>,
    /// Saved chats (chats roadmap C1/C2).
    chats: Arc<chats::Chats>,
    /// The All chats list is showing instead of the conversation.
    chat_list_open: bool,
    model_menu: backends::ModelMenu,
    /// Start the next agent without resuming the saved conversation (the
    /// API model changed, and a conversation can't move between models).
    skip_resume: bool,
    /// The color each open chat is marked with ([`theme::MARKS`]).
    chat_marks: std::cell::RefCell<std::collections::BTreeMap<chats::ChatId, u8>>,
    jev: jev_learning::JevState,
    /// Models › Jev: the question, and the answers to choose between.
    jev_input: Entity<TextInput>,
    jev_answers: Entity<TextInput>,
    jev_scroll: ScrollHandle,
    recap_preview: Option<share::Request>,
    share_scroll: ScrollHandle,
    read_exception: bool,
    order_task: Option<Task<()>>,
    order_operation: Option<String>,
    /// A chat whose Delete was clicked once and awaits the confirm click.
    confirm_delete: Option<chats::ChatId>,
    /// Rename, search and export (chat_tools.rs).
    chat_tools: chat_tools::ChatTools,
    /// Where the file tools may work: for the files rail and for undo.
    files_cfg: Arc<rail_files::paths::Config>,
    /// MCP servers from the user's config file, offered as tools.
    mcp: rail_mcp::McpRail,
    videos: studio_tab::Library,
    /// What is opened out beside each list, when popped out.
    picked: full_screen::Picked,
    voice: voice_panel::VoicePanel,
    preview: Option<agent_core::control::Plan>,
    operation_filter: Option<String>,
    expanded: HashSet<usize>,
    policy: Arc<Mutex<Policy>>,
    /// Which keys are saved, for the home page (never the keys).
    home_keys: home::Keys,
    /// The home page asked for the chat box: focus it on the next render.
    focus_chat_pending: bool,
    sidebar: preferences::SidebarLayout,
    /// The open chats side by side, while the sidebar is popped out.
    board: chat_board::Board,
    /// The sidebar, as its own cached view (see [`SidebarView`]).
    sidebar_view: Option<Entity<SidebarView>>,
    /// The icon-only buttons and their names (tooltip.rs).
    icons: tooltip::IconButtons,
    /// The stores' lists as last read (see [`kept`]).
    lists: kept::Lists,
    tab: SidebarTab,
    history_sub: HistorySub,
    /// Settings: its sub-tab, the Explained guide's page, and what its
    /// pages last looked up.
    settings_sub: settings_tab::SettingsSub,
    explained_page: usize,
    home_layout: Option<home::Layout>,
    homepage: preferences::Homepage,
    commands: Option<settings_tab::Commands>,
    /// Favicons for History and Bookmarks rows.
    site_icons: site_icons::SiteIcons,
    needs_key: bool,
    recovery: desktop::Recovery,
    access: accessibility::Access,
    conv_scroll: ScrollHandle,
    tabs_scroll: ScrollHandle,
    /// The chat and number of tabs last scrolled to.
    shown_tab: std::cell::Cell<(chats::ChatId, usize)>,
    /// Text selection in the conversation, and its focus (for Ctrl+C).
    chat_select: chat_text::ChatSelect,
    chat_focus: FocusHandle,
    trace_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    fn new(cef: Result<(), String>, store: Arc<Browsing>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chats = Arc::new(chats::Chats::open_default().unwrap_or_else(|e| {
            eprintln!("agent-unibrow: chats unavailable ({e}); using a temporary store");
            chats::Chats::read_only_fallback()
        }));
        if let Err(e) = agent_core::clean_temporary_credentials() {
            eprintln!("OpenCode credential cleanup failed ({e})");
        }
        let cleanup_error = chats.expire().err();
        // Reopen the chat used last (C1.3).
        let chat_id = chats
            .last_active()
            .or_else(|| chats.open_chats().last().map(|c| c.id))
            .unwrap_or_else(|| chats.create());
        chats.mark_active(chat_id);
        let settings = Settings::load();
        backends::adopt_models(&chats, &settings);
        let settings = backends::settings_for(&chats, chat_id, settings);
        let input = cx.new(|cx| {
            let mut t = TextInput::new(idle_placeholder(BackendKind::ClaudeCode), cx)
                .with_colors(theme::chat::USER, theme::chat::SECONDARY);
            t.set_wrap(true, cx);
            t
        });
        let (bridge, requests) = rail_browser::bridge::channel();
        let (jev_jobs, jev_events) = jev_worker::spawn(store.clone());
        let browser = cx.new(|cx| BrowserPane::new(cef, store.clone(), requests, window, cx));
        let history_filter = cx.new(|cx| TextInput::new("Search history", cx));
        let subscription = cx.subscribe(&input, |this: &mut Self, _, ev: &Submit, cx| this.submit(ev.0.clone(), cx));
        let filter_sub = cx.subscribe(&history_filter, |_: &mut Self, _, _: &Changed, cx| cx.notify());
        window.focus(&input.focus_handle(cx));
        let (jev_input, jev_answers, jev_subs) = jev_tab::inputs(cx);
        let (homepage, homepage_subs) = preferences::Homepage::new(cx);
        let (chat_tools, chat_tools_subs) = chat_tools::ChatTools::new(window, cx);

        // Site scope (6.3) checks against the focus sites.
        let mut policy = Policy::load();
        if let Some(mode) = test_hooks::var("UNIBROW_TEST_STRICT") {
            policy.set_strict_reads(mode != "off").expect("isolated test policy");
        }
        let focus = store.clone();
        policy.set_focus_source(Arc::new(move || focus.focus_sites().into_iter().map(|f| f.site).collect()));
        let policy = Arc::new(Mutex::new(policy));

        let mut chat = background::ChatSession::idle(
            chat_id,
            browser,
            bridge.clone(),
            change_log::ChangeLog::new(cx),
            settings,
            &chats,
        );
        if let Some(err) = cleanup_error {
            chat.trace.push(Kind::Error, format!("Chat cleanup needs attention ({err})"), None);
        }
        let (activity, activity_sub) = activity::Activity::new(&store, cx);
        let mut shell = Self {
            chat,
            background: Default::default(),
            background_event: false,
            alert: Default::default(),
            watch_bridge: Arc::new(Mutex::new(bridge.clone())),
            ad_profile: ad_profile::Dashboard::new(),
            activity,
            focus_handle: cx.focus_handle(),
            input,
            store,
            history_filter,
            login: saved_logins::LoginForm::new(cx),
            site_view: None,
            chats,
            chat_list_open: false,
            model_menu: Default::default(),
            skip_resume: false,
            chat_marks: Default::default(),
            jev: jev_learning::JevState::new(jev_jobs),
            jev_input,
            jev_answers,
            jev_scroll: ScrollHandle::new(),
            recap_preview: None,
            share_scroll: ScrollHandle::new(),
            read_exception: test_hooks::var("UNIBROW_TEST_STRICT").as_deref() == Some("once"),
            confirm_delete: None,
            order_task: None,
            order_operation: None,
            chat_tools,
            mcp: rail_mcp::McpRail::start(),
            videos: Default::default(),
            picked: Default::default(),
            voice: voice_panel::VoicePanel::new(cx),
            files_cfg: Arc::new(rail_files::paths::Config::from_env(
                rail_browser::workspace::ensure(),
                rail_browser::workspace::Folder::Files.dir(),
            )),
            preview: None,
            operation_filter: None,
            expanded: HashSet::new(),
            policy,
            home_keys: home::Keys::default(),
            focus_chat_pending: false,
            sidebar: preferences::SidebarLayout::load(),
            board: Default::default(),
            sidebar_view: None,
            icons: Default::default(),
            lists: Default::default(),
            tab: SidebarTab::Chat,
            history_sub: HistorySub::Visits,
            settings_sub: Default::default(),
            explained_page: 0,
            home_layout: None,
            homepage,
            commands: None,
            site_icons: Default::default(),
            needs_key: false,
            recovery: desktop::Recovery::default(),
            access: accessibility::Access::new(window,cx),
            conv_scroll: ScrollHandle::new(),
            tabs_scroll: ScrollHandle::new(),
            shown_tab: Default::default(),
            chat_select: Default::default(),
            chat_focus: cx.focus_handle(),
            trace_scroll: ScrollHandle::new(),
            _subscriptions: vec![subscription, filter_sub],
        };
        shell.subscribe_pane(&shell.chat.browser.clone(), cx);
        shell.init_ad_profile(cx);
        shell.init_activity(cx);
        shell._subscriptions.push(activity_sub);
        shell._subscriptions.extend(jev_subs);
        shell._subscriptions.extend(homepage_subs);
        shell._subscriptions.extend(chat_tools_subs);
        shell.refresh_placeholder(cx);
        shell.reload_changes();
        let filter = shell.chat.change_log.filter.clone();
        shell._subscriptions.push(cx.subscribe(&filter, |_: &mut Self, _, _: &Changed, cx| cx.notify()));
        shell.begin_recovery(window, cx);
        #[cfg(debug_assertions)]
        if router::instance::beam_desktop() {
            // OTP owns workspace persistence. Keep the normal Home, Jev,
            // watch and chat startup below, including the existing ToolHost.
            browser_pane::desktop_port::listen(window, cx);
        }
        #[cfg(debug_assertions)]
        if test_hooks::var("UNIBROW_BEAM_TRIAL").as_deref() == Some("1") {
            shell.sidebar.open = false;
            window.focus(&shell.chat.browser.focus_handle(cx));
            browser_pane::beam::listen(window, cx);
            return shell;
        }
        #[cfg(debug_assertions)]
        if !router::instance::beam_desktop() { dev::listen(window, cx); }
        shell.spawn_chat_test(window, cx);
        if let Some(p) = shell.chat.trace.path().cloned() {
            shell.chat.trace.push(Kind::Info, "Trace file opened", Some(p.display().to_string()));
        }
        // Test hook: saved chats to start with, "title|message;title|message".
        if let Some(spec) = test_hooks::var("UNIBROW_TEST_CHATS") {
            for (title, text) in spec.split(';').filter_map(|c| c.split_once('|')) {
                let id = shell.create_chat();
                shell.chats.append(id, "user", text);
                shell.chats.rename(id, title);
            }
        }
        // The home page (homepage H2) reads the stores and the shell's status.
        home::attach(shell.store.clone(), shell.chats.clone());
        shell.check_home_keys(cx);
        let home_cmds = home::commands();
        cx.spawn(async move |this, cx| {
            while let Ok(cmd) = home_cmds.recv().await {
                if this.update(cx, |s, cx| s.home_cmd(cmd, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Watches (9.4): changes arrive from the checker thread.
        let fired = watcher::spawn(shell.store.clone(), shell.watch_bridge.clone());
        cx.spawn(async move |this, cx| {
            while let Ok(f) = fired.recv().await {
                let ok = this.update(cx, |s, cx| {
                    match f {
                        Some(f) => s.watch_fired(f, cx),
                        None if matches!(s.tab, SidebarTab::Watches) => cx.notify(),
                        None => {}
                    }
                    s.publish_home(cx);
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = jev_events.recv().await {
                if this.update(cx, |s, cx| s.jev_event(ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        shell.start_backend(cx);
        // Test hook: press Stop this many seconds after the first message.
        if let Some(secs) = test_hooks::var("UNIBROW_AUTOSTOP_SECS").and_then(|s| s.parse::<u64>().ok()) {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    if this.update(cx, |s, _| s.chat.busy).unwrap_or(false) {
                        break;
                    }
                }
                cx.background_executor().timer(std::time::Duration::from_secs(secs)).await;
                let _ = this.update(cx, |s, cx| s.stop_agent("Stopped.", cx));
            })
            .detach();
        }
        // In wait cases, start the clock when browser_wait runs so
        // provider startup time cannot move the test before the wait.
        if let Some(spec) = test_hooks::var("UNIBROW_AUTOSTEER") {
            let on_wait = spec.starts_with("wait+");
            let spec = spec.strip_prefix("wait+").unwrap_or(&spec);
            if let Some((secs, text)) = spec.split_once('|').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.to_string()))) {
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                        if this.update(cx, |s, _| s.chat.busy && (!on_wait || s.chat.status.as_str() == "Running browser_wait")).unwrap_or(false) {
                            break;
                        }
                    }
                    cx.background_executor().timer(std::time::Duration::from_secs(secs)).await;
                    let _ = this.update(cx, |s, cx| s.submit(text, cx));
                })
                .detach();
            }
        }
        // Test hook: learn a site with Jev first, as "site|start address";
        // an automatic task waits for it.
        let jev_learn = test_hooks::var("UNIBROW_TEST_JEV_LEARN")
            .and_then(|v| v.split_once('|').map(|(a, b)| (a.to_string(), b.to_string())));
        if let Some((site, start)) = jev_learn.clone() {
            shell.learn_with_jev_from(site, Some(start), cx);
        }
        // Test hook: send a task automatically once the page has loaded.
        if let Some(task) = test_hooks::var("UNIBROW_AUTOSEND") {
            let learning = jev_learn.map(|(site, _)| site);
            cx.spawn(async move |this, cx| {
                if let Some(site) = learning {
                    for _ in 0..720 {
                        cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                        if !this.update(cx, |s, _| s.jev.progress.contains_key(&site)).unwrap_or(false) {
                            break;
                        }
                    }
                }
                for _ in 0..80 {
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    let ready = this
                        .update(cx, |s, cx| !s.chat.browser.read(cx).location().0.is_empty())
                        .unwrap_or(false);
                    if ready {
                        break;
                    }
                }
                let _ = this.update(cx, |s, cx| {
                    if s.needs_key {
                        s.chat.trace.push(Kind::Error, "Missing API key for this test backend", None);
                    } else if test_hooks::var("UNIBROW_TEST_JEV_ASK").is_some() {
                        // As asked with Find in Models › Jev.
                        let page = s.chat.browser.read(cx).location().0;
                        s.ask_jev(&task, rail_browser::tools::JevTask::Find(page), cx);
                    } else {
                        s.submit(task, cx);
                    }
                });
            })
            .detach();
        }
        shell
    }

    fn scroll_to_bottom(&self) {
        self.conv_scroll.scroll_to_bottom();
        self.trace_scroll.scroll_to_bottom();
    }

    /// For new output from the agent: a list showing its end keeps showing
    /// it. One the user has scrolled up in stays where they are reading.
    fn follow_output(&self) {
        for list in [&self.conv_scroll, &self.trace_scroll] {
            if at_end(list.offset().y, list.max_offset().height) {
                list.scroll_to_bottom();
            }
        }
    }

    // ------------------------------------------------------------- views

    /// Pops the sidebar out into a tab of its own in the tab strip (shown
    /// at once), or back in beside the page.
    fn set_popped_out(&mut self, popped: bool, cx: &mut Context<Self>) {
        if self.sidebar.popped_out == popped {
            return;
        }
        let view = self.sidebar_view(cx);
        self.sidebar.popped_out = popped;
        self.sidebar.open = true;
        let tab = popped.then(|| AnyView::from(view));
        self.chat.browser.update(cx, |b, cx| b.set_sidebar_tab(tab, cx));
        cx.notify();
    }

    /// The sidebar's cached view, made the first time it's needed.
    fn sidebar_view(&mut self, cx: &mut Context<Self>) -> Entity<SidebarView> {
        if let Some(v) = &self.sidebar_view {
            return v.clone();
        }
        let shell = cx.entity();
        let v = cx.new(|cx| SidebarView { _observe: cx.observe(&shell, |_, _, cx| cx.notify()), shell: shell.downgrade() });
        self.sidebar_view = Some(v.clone());
        v
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Out of the popped-out view, back to the sidebar beside the page.
        if self.sidebar.popped_out {
            self.set_popped_out(false, cx);
            return;
        }
        self.sidebar.open = !self.sidebar.open;
        if self.sidebar.open && self.tab == SidebarTab::Chat {
            window.focus(&self.input.focus_handle(cx));
        } else if !self.sidebar.open {
            // The focused chat input is going away; hand focus to the page.
            window.focus(&self.chat.browser.focus_handle(cx));
        }
        cx.notify();
    }

    /// Puts an example request from the guide in the chat box.
    fn use_example(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = SidebarTab::Chat;
        self.sidebar.open = true;
        self.input.update(cx, |i, cx| i.set_draft(text, cx));
        window.focus(&self.input.focus_handle(cx));
        cx.notify();
    }

    /// Opens the sidebar (if closed) on `tab`.
    fn show_tab(&mut self, tab: SidebarTab, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.open = true;
        self.select_tab(tab, window, cx);
    }

    fn select_tab(&mut self, tab: SidebarTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        match tab {
            SidebarTab::Chat => window.focus(&self.input.focus_handle(cx)),
            SidebarTab::History if self.history_sub == HistorySub::Visits => {
                window.focus(&self.history_filter.focus_handle(cx))
            }
            SidebarTab::History if self.history_sub == HistorySub::Activity => self.open_activity(false, cx),
            SidebarTab::Jev if !self.jev.sites_open => window.focus(&self.jev_input.focus_handle(cx)),
            SidebarTab::Studio => self.refresh_videos(cx),
            // Loads what the open page shows.
            SidebarTab::Settings => self.show_settings(self.settings_sub, cx),
            _ => {}
        }
        self.scroll_to_bottom();
        cx.notify();
    }

    /// The sidebar tabs (Models, History, Long Cron, Studio, Settings).
    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |id: &'static str, label: String, selected: bool, badge: Option<String>| {
            div()
                .id(id)
                .debug_selector(|| id.to_string())
                .flex()
                .items_center()
                .gap_1()
                .px(if self.sidebar.width < 400. { px(4.) } else { px(9.) })
                .py_2()
                .text_xs()
                .border_b_2()
                .border_color(theme::tint(theme::ACCENT, if selected { 255 } else { 0 }))
                .when(selected, |d| d.bg(rgb(theme::RAISED)))
                .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
                .when(!selected, |d| d.cursor_pointer().hover(|s| s.text_color(rgb(theme::FG))))
                .child(label)
                .children(badge.map(|b| {
                    div()
                        .px_1()
                        .rounded_sm()
                        .bg(rgb(theme::WARN))
                        .text_color(rgb(theme::BG))
                        .child(b)
                }))
        };
        let pending = (!self.chat.approvals.is_empty() && self.tab != SidebarTab::Chat).then(|| self.chat.approvals.len().to_string());
        div()
            .flex()
            .items_end()
            .justify_between()
            .pr_3()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(
                div()
                    .flex()
                    .child(tab("tab-chat", "Models".into(), matches!(self.tab, SidebarTab::Chat | SidebarTab::Jev | SidebarTab::Permissions), pending).on_click(
                        cx.listener(|this, _, window, cx| this.select_tab(SidebarTab::Chat, window, cx)),
                    ))
                    .child(tab("tab-history", "History".into(), self.tab == SidebarTab::History, None).on_click(
                        cx.listener(|this, _, window, cx| this.select_tab(SidebarTab::History, window, cx)),
                    ))
                    .child(tab("tab-alerts", "Long Cron".into(), self.tab == SidebarTab::Watches, None).on_click(
                        cx.listener(|this, _, window, cx| this.select_tab(SidebarTab::Watches, window, cx)),
                    ))
                    .child(tab("tab-studio", "Studio".into(), self.tab == SidebarTab::Studio, None).on_click(
                        cx.listener(|this, _, window, cx| this.select_tab(SidebarTab::Studio, window, cx)),
                    ))
                    .child(tab("tab-settings", "Settings".into(), self.tab == SidebarTab::Settings, None).on_click(
                        cx.listener(|this, _, window, cx| this.select_tab(SidebarTab::Settings, window, cx)),
                    )),
            )
            .when(!self.sidebar.popped_out, |d| d.child(self.pop_out_button(cx)))
    }

    /// Pop out: the sidebar becomes a tab in the tab strip (whose × puts
    /// it back).
    fn pop_out_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("pop-out")
            .debug_selector(|| "pop-out".into())
            .mb(px(3.))
            .p(px(4.))
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme::HOVER)))
            .on_click(cx.listener(|this, _, _, cx| this.set_popped_out(true, cx)))
            .child(chat_board::pop_out_icon())
    }

    fn finish_sidebar_resize(&mut self, _: &gpui::MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if std::mem::take(&mut self.sidebar.width_unsaved) {
            sidebar_width::save(self.sidebar.width);
        }
    }

    /// The strip on the sidebar's edge that opens and closes it.
    fn render_bumper(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.sidebar.open;
        let attention = !open && !self.chat.approvals.is_empty();
        div()
            .id("sidebar-bumper")
            .debug_selector(|| "sidebar-bumper".into())
            .group("bumper")
            .w(px(BUMPER_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::sidebar(self.sidebar.overlay))
            .when(self.sidebar.side == SidebarSide::Left, |d| d.border_r_1())
            .when(self.sidebar.side == SidebarSide::Right, |d| d.border_l_1())
            .border_color(rgb(theme::RULE))
            .when(open, |d| d.cursor(gpui::CursorStyle::ResizeLeftRight))
            .when(!open, |d| d.cursor_pointer())
            .hover(|s| s.bg(rgb(theme::RAISED)))
            // A click opens or closes the sidebar; a drag resizes it.
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)))
            .when(open, |d| {
                // An overlay occludes the shell's drop target. Finish the drag
                // on release, including when the pointer went past a width limit.
                d.on_drag(sidebar_width::Resize, |_, _, _, cx| cx.new(|_| sidebar_width::Ghost))
                    .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::finish_sidebar_resize))
                    .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::finish_sidebar_resize))
            })
            .child(
                div()
                    .w(px(4.))
                    .h(px(44.))
                    .rounded_full()
                    .bg(rgb(if attention { theme::WARN } else { theme::RULE }))
                    .group_hover("bumper", |s| s.bg(rgb(theme::ACCENT))),
            )
    }

    fn watch_fired(&mut self, f: browsing::WatchFired, cx: &mut Context<Self>) {
        let line = watcher::describe(&f);
        self.push(ItemKind::System, format!("◷ Alert: {line}\n{}", f.watch.url));
        self.chat.trace.push(Kind::Info, format!("Watch fired: {line}"), Some(f.watch.url.clone()));
        cx.notify();
    }

    fn open_url(&mut self, url: String, cx: &mut Context<Self>) {
        // Shows the page, also when the sidebar is a tab.
        self.chat.browser.update(cx, |b, cx| b.navigate(&url, cx));
    }

    fn small_button(id: SharedString, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
        theme::action(id.clone(), active)
            .debug_selector(|| id.to_string())
            .flex_none()
            .px_2()
            .py(px(3.))
            .text_xs()
            .child(label)
    }

    fn sidebar_pages(
        &self,
        pages: &[(SidebarTab, &'static str, &'static str)],
        body: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let bar = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .children(pages.iter().map(|&(page, id, label)| {
                Self::small_button(id.into(), label, self.tab == page)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if page == SidebarTab::Jev {
                            this.site_view = None;
                            this.jev.sites_open = false;
                        }
                        this.select_tab(page, window, cx);
                    }))
            }));
        div().flex().flex_col().flex_1().min_h(px(0.)).child(bar).child(body).into_any_element()
    }

    /// The sidebar's contents. Rendered by [`SidebarView`].
    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let board = self.board_open();
        if board {
            self.prepare_board();
        }
        let body = match self.tab {
            SidebarTab::Chat | SidebarTab::Jev | SidebarTab::Permissions => {
                let page = match self.tab {
                    SidebarTab::Jev => self.render_jev(cx),
                    SidebarTab::Permissions => self.render_safety(cx).into_any_element(),
                    _ if board => self.render_board(cx),
                    _ => self.render_chat(cx).into_any_element(),
                };
                self.sidebar_pages(&[
                    (SidebarTab::Chat, "models-chat", "LLM"),
                    (SidebarTab::Jev, "models-jev", "Jev"),
                    (SidebarTab::Permissions, "models-permissions", "Permissions"),
                ], page, cx)
            }
            SidebarTab::History => self.render_history_tab(cx),
            SidebarTab::Watches if self.full_screen() => self.render_watches_full(cx).into_any_element(),
            SidebarTab::Watches => self.render_watches(cx).into_any_element(),
            SidebarTab::Studio => {
                if self.full_screen() {
                    self.load_video_frame(cx);
                }
                self.render_studio(cx)
            }
            SidebarTab::Settings => self.render_settings(cx),
        };
        let column = div()
            .key_context(tooltip::CONTEXT)
            .flex()
            .flex_col()
            .h_full()
            .bg(theme::sidebar(self.sidebar.overlay && !self.sidebar.popped_out))
            .relative()
            // Popped out it's as wide as the window.
            .when(self.sidebar.popped_out, |d| d.w_full())
            .when(!self.sidebar.popped_out, |d| d.w(px(self.sidebar.width)).flex_none())
            .child(self.render_tabs(cx))
            .child(div().flex().flex_col().flex_1().min_h(px(0.)).child(body))
            // Jev isn't one of the chat models and alerts use none, so there
            // is no model to pick.
            // On the board it's under the chat it belongs to.
            .when(!board && (!self.full_screen() || self.tab == SidebarTab::Chat) && !matches!(self.tab, SidebarTab::Jev | SidebarTab::Watches) && (self.tab != SidebarTab::History || !matches!(self.history_sub, HistorySub::AdProfile | HistorySub::Activity)), |v| v.child(self.render_model_bar(cx)))
            .when(self.model_menu.open, |d| {
                d.child(
                    // Clicking anywhere else closes the menu.
                    div()
                        .id("model-menu-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.model_menu.open = false;
                            cx.notify();
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.model_menu.open = false;
                            cx.notify();
                        })),
                )
                .when(!board || self.model_menu.new_chat, |d| d.child(self.render_model_menu(cx)))
            });
        if !self.sidebar.popped_out {
            return column.into_any_element();
        }
        div().size_full().flex().justify_center().bg(rgb(theme::BG)).child(column).into_any_element()
    }

    // ------------------------------------------------------------- chats
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.site_icons.release(window);
        self.update_access(window, cx);
        if self.chat.busy && self.chat.browser.read(cx).agent_step != self.chat.status {
            self.chat.browser.update(cx, |b, cx| {
                b.agent_step = self.chat.status.clone();
                cx.notify();
            });
        }
        if std::mem::take(&mut self.focus_chat_pending) {
            window.focus(&self.input.focus_handle(cx));
        }
        let view = self.sidebar_view(cx);
        // Cached: page frames redraw the browser pane (and so this view),
        // but the sidebar only re-renders when the shell itself changes.
        // A fullscreen video gets the whole window.
        let fullscreen = self.chat.browser.read(cx).is_fullscreen();
        // Popped out, the sidebar is a tab in the browser pane instead.
        let dockable = !fullscreen && !self.sidebar.popped_out;
        let beside = dockable && !self.sidebar.overlay;
        let overlay = (dockable && self.sidebar.overlay).then(|| {
            let width = if self.sidebar.open { self.sidebar.width } else { 0. };
            let style = StyleRefinement::default().w(px(width + BUMPER_WIDTH)).h_full();
            browser_pane::SidebarOverlay {
                view: AnyView::from(view.clone()).cached(style),
                width,
                side: self.sidebar.side,
            }
        });
        // The active pane can change when switching chats.
        self.chat.browser.update(cx, |pane, _| pane.sidebar_overlay = overlay);
        let sidebar = (self.sidebar.open && beside).then(|| {
            AnyView::from(view).cached(StyleRefinement::default().w(px(self.sidebar.width)).h_full().flex_none())
        });

        let root = div();
        #[cfg(debug_assertions)]
        let root = root.on_action(cx.listener(|this, _: &ToggleSize, window, cx| {
            if router::instance::beam_desktop() {
                this.chat.browser.read(cx).toggle_size(window, cx);
            }
        }));
        let content = root.track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|this, _: &ReviewFocus, window, cx| this.review_focus(window,cx)))
            .on_action(cx.listener(|this, _: &LargeText, window, cx| this.toggle_large(window,cx)))
            .on_action(cx.listener(|this, _: &PrintPage, _, cx| {
                this.chat.browser.update(cx, |b, cx| b.print_page(None, cx));
            }))
            .on_action(cx.listener(|this, _: &ReopenTabs, _, cx| this.answer_recovery(true, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                this.prepare_exit(cx);
                window.remove_window();
            }))
            .on_action(cx.listener(|this, _: &TakeOver, window, cx| {
                this.chat.browser.update(cx, |b, cx| b.take_over(window, cx))
            }))
            .on_action(cx.listener(|this, _: &StopAgent, _, cx| {
                if this.chat.busy || this.sharing() {
                    this.stop_agent("Stopped.", cx);
                } else if this.needs_key {
                    this.end_agent(cx);
                    this.notice("Setup cancelled. Choose an agent in the model menu when ready.".into());
                    cx.notify();
                } else {
                    // Not ours: let Escape reach the page or the focused field.
                    cx.propagate();
                }
            }))
            .on_action(|_: &tooltip::FocusNext, window, _| window.focus_next())
            .on_action(|_: &tooltip::FocusPrev, window, _| window.focus_prev())
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.chat.browser.update(cx, |b, cx| b.new_tab(window, cx))))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| this.chat.browser.update(cx, |b, cx| b.close_active_tab(cx))))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.chat.browser.update(cx, |b, cx| b.cycle_tab(true, cx))))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.chat.browser.update(cx, |b, cx| b.cycle_tab(false, cx))))
            .on_action(cx.listener(|this, _: &FindInPage, window, cx| this.chat.browser.update(cx, |b, cx| b.open_find(window, cx))))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.chat.browser.update(cx, |b, cx| b.zoom(1, cx))))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.chat.browser.update(cx, |b, cx| b.zoom(-1, cx))))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.chat.browser.update(cx, |b, cx| b.zoom(0, cx))))
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| {
                this.chat.browser.update(cx, |b, cx| b.focus_address(window, cx))
            }))
            .on_action(cx.listener(|this, _: &ShowChat, window, cx| this.show_tab(SidebarTab::Chat, window, cx)))
            .on_action(cx.listener(|this, _: &ShowAdProfile, window, cx| {
                window.focus(&this.focus_handle);
                this.open_ad_profile(cx);
            }))
            .on_action(cx.listener(|this, _: &ShowActivity, window, cx| {
                window.focus(&this.focus_handle);
                this.open_activity(true, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| this.show_tab(SidebarTab::History, window, cx)))
            .on_action(cx.listener(|this, _: &ShowJev, window, cx| this.show_tab(SidebarTab::Jev, window, cx)))
            .on_action(cx.listener(|this, _: &ShowTrace, window, cx| {
                this.history_sub = HistorySub::Trace;
                this.show_tab(SidebarTab::History, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowExplained, _, cx| {
                this.sidebar.open = true;
                this.show_settings(settings_tab::SettingsSub::Explained, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowStudio, window, cx| this.show_tab(SidebarTab::Studio, window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.show_tab(SidebarTab::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &TogglePopOut, _, cx| this.set_popped_out(!this.sidebar.popped_out, cx)))
            // Dragging the bumper: the sidebar's edge follows the pointer.
            .on_drag_move(cx.listener(|this, e: &gpui::DragMoveEvent<sidebar_width::Resize>, window, cx| {
                let distance = match this.sidebar.side {
                    SidebarSide::Left => e.event.position.x,
                    SidebarSide::Right => window.viewport_size().width - e.event.position.x,
                };
                let w = sidebar_width::clamp(f32::from(distance) - BUMPER_WIDTH / 2.);
                if w != this.sidebar.width {
                    this.sidebar.width = w;
                    this.sidebar.width_unsaved = true;
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::FG))
            .children(self.recovery_bar(cx))
            .child(
                div().flex().flex_1().min_h(px(0.)).w_full()
                    .when(beside && self.sidebar.side == SidebarSide::Right, |d| d.flex_row_reverse())
                    .children(sidebar)
                    .when(beside, |d| d.child(self.render_bumper(cx)))
                    .child(self.chat.browser.clone()),
            );
        // A sibling focus path keeps page and approval shortcuts out of the image viewer.
        div().relative().size_full().font_family(theme::SANS).child(content).children(self.evidence_modal(window, cx))
    }
}

/// A backend's settings name ("claude_code"), as the home page sends it.
fn backend_id(kind: BackendKind) -> String {
    serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn load_api_key() -> Option<String> {
    if let Ok(k) = std::env::var("ANTHROPIC_API_KEY") && !k.trim().is_empty() {
        return Some(k.trim().to_string());
    }
    keyring::Entry::new(model_keyring(), KEYRING_API_KEY).ok()?.get_password().ok()
}

fn store_api_key(key: &str) -> Result<(), String> {
    keyring::Entry::new(model_keyring(), KEYRING_API_KEY)
        .and_then(|e| e.set_password(key.trim()))
        .map_err(|e| e.to_string())
}

fn delete_api_key() -> Result<(), String> {
    keyring::Entry::new(model_keyring(), KEYRING_API_KEY)
        .and_then(|e| e.delete_credential())
        .map_err(|e| e.to_string())
}

fn first_line(s: &str) -> String {
    router::args::first_line(s, 90)
}

/// Short single-line rendering of a tool input for the trace row.
fn compact(v: &serde_json::Value) -> String {
    let s = v.to_string();
    if s == "{}" { String::new() } else { first_line(&s) }
}

fn platform_label() -> String {
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
    format!("{} ({session})", std::env::consts::OS)
}

/// `agent-unibrow --google-signin`: run Google's consent flow from the
/// terminal and save the token, without opening the app window.
fn google_signin() -> std::process::ExitCode {
    let auth = match rail_api::GoogleAuth::from_client_file() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Can't sign in: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    match rt.block_on(auth.sign_in()) {
        Ok(()) => {
            println!("Signed in to Gmail. The token is saved in your keyring; the app will use it on its next Gmail call.");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Sign-in failed: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The sidebar as its own view, so it can be cached. GPUI redraws every
/// view above one that changed; without this, each frame the web page
/// paints would rebuild the whole sidebar (history rows and all). It
/// renders through the shell, which owns the state, and re-renders when
/// the shell notifies.
struct SidebarView {
    shell: WeakEntity<Shell>,
    _observe: Subscription,
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let span = f32::from(window.viewport_size().width);
        self.shell
            .update(cx, |shell, cx| {
                shell.sidebar.span = span;
                if shell.sidebar.overlay && !shell.sidebar.popped_out {
                    div().flex().size_full()
                        .when(shell.sidebar.side == SidebarSide::Right, |d| d.flex_row_reverse())
                        .when(shell.sidebar.open, |d| d.child(shell.render_sidebar(cx)))
                        .child(shell.render_bumper(cx))
                        .into_any_element()
                } else {
                    shell.render_sidebar(cx).into_any_element()
                }
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

fn main() -> std::process::ExitCode {
    // Chromium re-runs this binary for its renderer/GPU/utility processes.
    // Those must hand off to CEF before anything else starts.
    if let Some(code) = rail_browser::run_subprocess_if_needed() {
        return std::process::ExitCode::from(code.clamp(0, 255) as u8);
    }
    if std::env::args_os().skip(1).any(|arg| arg == "--experiment") {
        use std::os::unix::process::CommandExt;
        let (Some(data), Ok(exe)) = (dirs::data_local_dir(), std::env::current_exe()) else {
            eprintln!("agent-unibrow: cannot locate the experiment profile or executable");
            return std::process::ExitCode::FAILURE;
        };
        let mut cmd = std::process::Command::new(exe);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("UNIBROW_") {
                cmd.env_remove(name);
            }
        }
        let err = cmd.env(router::instance::DATA_DIR, data.join("agent-unibrow-experiment"))
            .env(router::instance::EXPERIMENT, "1")
            .env("UNIBROW_APP_ID", "agent-unibrow-experiment").exec();
        eprintln!("agent-unibrow: could not start the experiment profile: {err}");
        return std::process::ExitCode::FAILURE;
    }
    if std::env::args().any(|a| a == "--google-signin") {
        return google_signin();
    }
    let store = Arc::new(Browsing::open_default().unwrap_or_else(|e| {
        eprintln!("agent-unibrow: history unavailable ({e}); using a temporary store");
        Browsing::in_memory()
    }));
    if test_hooks::decision_port().is_some() {
        store.save_jev_site("localhost", "ready", &browsing::jev_sites::JevSkills::default(), &[]);
    }
    // Test hooks: pre-save a login, "site|user|password"; put sites in
    // focus, "site,site".
    if let Some(sites) = test_hooks::var("UNIBROW_TEST_FOCUS") {
        for site in sites.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            store.add_focus(site, site);
        }
    }
    // A watch that has been checked once: "url|label|value".
    if let Some(spec) = test_hooks::var("UNIBROW_TEST_WATCH") {
        let parts: Vec<&str> = spec.splitn(3, '|').collect();
        if let [url, label, value] = parts[..] {
            let w = browsing::NewWatch {
                url: url.into(),
                label: label.into(),
                kind: "text".into(),
                when: "changes".into(),
                every_min: 60,
                ..Default::default()
            };
            match store.add_watch(&w) {
                Ok(id) => {
                    store.record_watch_check(id, Ok(value.to_string()));
                }
                Err(e) => eprintln!("agent-unibrow: test watch not added: {e}"),
            }
        }
    }
    if let Some(spec) = test_hooks::var("UNIBROW_TEST_LOGIN") {
        let parts: Vec<&str> = spec.splitn(3, '|').collect();
        if let [site, user, pass] = parts[..] && let Err(e) = rail_browser::vault::save(site, user, pass) {
            eprintln!("agent-unibrow: test login not saved: {e}");
        }
    }
    let cef = rail_browser::initialize();
    match &cef {
        Err(e) => eprintln!("agent-unibrow: browser unavailable: {e}"),
        Ok(()) => {
            rail_browser::adblock::start();
            if let Err(e) = rail_browser::app_pages::serve(Arc::new(home::Home)) {
                eprintln!("agent-unibrow: {e}");
            }
        }
    }
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        }).detach();
        #[cfg(debug_assertions)]
        if router::instance::beam_desktop() {
            cx.bind_keys([gpui::KeyBinding::new("ctrl-shift-m", ToggleSize, None)]);
        }
        theme::load_fonts(cx);
        text_input::bind_keys(cx);
        chat_text::bind_keys(cx);
        tooltip::bind_keys(cx);
        cx.bind_keys([
            gpui::KeyBinding::new("ctrl-b", ToggleSidebar, None),
            gpui::KeyBinding::new("escape", StopAgent, None),
            gpui::KeyBinding::new("alt-t", TakeOver, None),
            gpui::KeyBinding::new("alt-r", ReopenTabs, None),
            gpui::KeyBinding::new("ctrl-q", Quit, None),
            gpui::KeyBinding::new("ctrl-p", PrintPage, None),
            gpui::KeyBinding::new("f6", ReviewFocus, None),
            gpui::KeyBinding::new("f8", LargeText, None),
            gpui::KeyBinding::new("tab", ReviewNext, Some("ApprovalReview")),
            gpui::KeyBinding::new("shift-tab", ReviewNext, Some("ApprovalReview")),
            gpui::KeyBinding::new("enter", ReviewChoose, Some("ApprovalReview")),
            gpui::KeyBinding::new("space", ReviewChoose, Some("ApprovalReview")),
            gpui::KeyBinding::new("ctrl-t", NewTab, None),
            gpui::KeyBinding::new("ctrl-w", CloseTab, None),
            gpui::KeyBinding::new("ctrl-tab", NextTab, None),
            gpui::KeyBinding::new("ctrl-shift-tab", PrevTab, None),
            gpui::KeyBinding::new("ctrl-l", FocusAddress, None),
            gpui::KeyBinding::new("ctrl-f", FindInPage, None),
            // Ctrl+Shift+= arrives as ctrl-+; the keypad keys as add/subtract.
            gpui::KeyBinding::new("ctrl-=", ZoomIn, None),
            gpui::KeyBinding::new("ctrl-+", ZoomIn, None),
            gpui::KeyBinding::new("ctrl-add", ZoomIn, None),
            gpui::KeyBinding::new("ctrl--", ZoomOut, None),
            gpui::KeyBinding::new("ctrl-subtract", ZoomOut, None),
            gpui::KeyBinding::new("ctrl-0", ZoomReset, None),
            gpui::KeyBinding::new("alt-1", ShowChat, None),
            gpui::KeyBinding::new("alt-2", ShowHistory, None),
            gpui::KeyBinding::new("alt-8", ShowAdProfile, None),
            gpui::KeyBinding::new("alt-9", ShowActivity, None),
            gpui::KeyBinding::new("alt-3", ShowJev, None),
            gpui::KeyBinding::new("alt-4", ShowTrace, None),
            gpui::KeyBinding::new("alt-5", ShowExplained, None),
            gpui::KeyBinding::new("alt-6", ShowStudio, None),
            gpui::KeyBinding::new("alt-7", ShowSettings, None),
            gpui::KeyBinding::new("ctrl-shift-b", TogglePopOut, None),
        ]);
        let bounds = Bounds::centered(None, size(px(1400.), px(860.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Agent-Unibrow".into()), ..Default::default() }),
                // A test instance can run under its own class (window rules).
                app_id: Some(std::env::var("UNIBROW_APP_ID").unwrap_or_else(|_| "agent-unibrow".into())),
                ..Default::default()
            },
            |window, cx| {
                // TitlebarOptions alone doesn't reach the Wayland toplevel title.
                window.set_window_title(if experiment() { "Agent-Unibrow · Experiment" } else { "Agent-Unibrow" });
                cx.new(|cx| Shell::new(cef.clone(), store.clone(), window, cx))
            },
        )
        .expect("failed to open window");
        cx.activate(true);
        eprintln!("agent-unibrow: window opened on {}", platform_label());
    });
    eprintln!("agent-unibrow: desktop event loop ended, shutting down the browser");
    rail_browser::shutdown();
    std::process::ExitCode::SUCCESS
}
