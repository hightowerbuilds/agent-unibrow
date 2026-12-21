//! The shell driven the way a user drives it: the real view in a GPUI test
//! window, with real layout and hit testing, and clicks sent as mouse
//! events at a button's place on screen. A button that is covered, pushed
//! out of the window or wired to nothing fails here the way it would for
//! the user. (The browser isn't started; the sidebar and the bar above the
//! tabs don't need it.)

use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};

use crate::browser_pane::Control;
use crate::settings_tab::SettingsSub;
use crate::*;

/// One test at a time: they share the test data folder and what's saved in it.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Everything the shell saves goes to a folder of this test run's own.
fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // The same folder every run, emptied first: nothing piles up and
        // nothing is left over from the run before.
        let dir = std::env::temp_dir().join("unibrow-ui-tests");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test data folder");
        // SAFETY: set once, under `serial()`, before a shell reads it.
        unsafe { std::env::set_var(router::instance::DATA_DIR, &dir) };
    });
}

fn open(cx: &mut TestAppContext, store: Arc<Browsing>) -> (Entity<Shell>, &mut VisualTestContext) {
    isolate();
    cx.update(|cx| {
        text_input::bind_keys(cx);
        chat_text::bind_keys(cx);
        tooltip::bind_keys(cx);
    });
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(Err("not started in tests".into()), store, window, cx));
    cx.run_until_parked();
    (shell, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.run_until_parked();
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen"))
}

fn redraw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// Whether a redraw draws a name under the pointer, and under a focused
/// button. (Bounds can't say: the test window keeps those of elements that
/// are gone.)
fn names_shown(cx: &mut VisualTestContext) -> (bool, bool) {
    redraw(cx);
    let before = tooltip::drawn();
    redraw(cx);
    let after = tooltip::drawn();
    (after.0 > before.0, after.1 > before.1)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn traced(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str) -> usize {
    shell.read_with(cx, |s, _| s.trace.entries().iter().filter(|e| e.summary.contains(text)).count())
}

#[gpui::test]
fn trial_notes_stay_in_the_trace_and_never_become_keys_or_prompts(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, cx| {
        s.trace.push(Kind::User, "Find a book", None);
        s.needs_key = true;
        for _ in 0..2 {
            s.submit("/trial helped S07-2 password: hunter2".into(), cx);
        }
        assert!(s.needs_key);
        assert!(s.items.iter().all(|i| !i.text.contains("hunter2")));
        let event = s.trace.entries().iter().find(|e| e.summary == "Trial outcome").unwrap();
        let detail = event.detail.as_deref().unwrap();
        assert!(detail.contains("S07-2") && !detail.contains("hunter2"));
    });
    assert_eq!(traced(&shell, cx, "Trial outcome"), 1);
    assert_eq!(traced(&shell, cx, "Agent turn submitted"), 0);
}

#[gpui::test]
fn learn_with_jev_button_starts_learning_and_says_how_it_went(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.add_focus("example.com", "Example");
    let (shell, cx) = open(cx, store);
    click(cx, "tab-focus");
    assert_eq!(shell.read_with(cx, |s, _| s.tab), SidebarTab::Focus);

    // The click itself, on the button where it is drawn.
    let window = cx.update(|window, _| window.viewport_size());
    let button = bounds(cx, "focus-jev-example.com");
    assert!(button.right() <= window.width && button.bottom() <= window.height, "the button is inside the window: {button:?}");
    click(cx, "focus-jev-example.com");
    assert_eq!(traced(&shell, cx, "Jev is learning example.com"), 1, "the click starts learning");
    // Progress, or (no key in a test instance) why it stopped: never silence.
    let line = shell.read_with(cx, |s, _| s.jev_status_line("example.com", None));
    assert!(line.is_some_and(|l| !l.is_empty()));
    bounds(cx, "focus-jev-status-example.com");

    // Progress shows on the row while it learns.
    shell.update(cx, |s, cx| {
        s.jev_progress.insert("example.com".into(), "Starting…".into());
        s.jev_event(jev_worker::Event::Progress { site: "example.com".into(), line: "Looking for the search box".into() }, cx);
        cx.notify();
    });
    assert_eq!(
        shell.read_with(cx, |s, _| s.jev_status_line("example.com", None)).as_deref(),
        Some("Jev learning: Looking for the search box")
    );
    // A second click while it learns starts nothing more.
    click(cx, "focus-jev-example.com");
    assert_eq!(traced(&shell, cx, "Jev is learning example.com"), 1);

    // A failure says why and what to do, on the row.
    shell.update(cx, |s, cx| {
        s.jev_event(jev_worker::Event::Learned { site: "example.com".into(), result: Err("No search box found".into()) }, cx);
        cx.notify();
    });
    let line = shell.read_with(cx, |s, _| s.jev_status_line("example.com", None)).unwrap_or_default();
    assert!(line.contains("No search box found") && line.contains("Retry"), "{line}");
    let status = bounds(cx, "focus-jev-status-example.com");
    assert!(status.right() <= window.width, "the reason fits the sidebar: {status:?}");

    // The button retries.
    click(cx, "focus-jev-example.com");
    assert_eq!(traced(&shell, cx, "Jev is learning example.com"), 2, "Retry starts learning again");

    // Success replaces the error.
    shell.update(cx, |s, cx| {
        s.jev_progress.insert("example.com".into(), "Starting…".into());
        s.jev_event(jev_worker::Event::Learned { site: "example.com".into(), result: Ok(vec!["find products"]) }, cx);
        cx.notify();
    });
    assert_eq!(shell.read_with(cx, |s, _| s.jev_notes.get("example.com").cloned()), None);

    // Strict reads: the click can't start learning, and the row says so.
    shell.update(cx, |s, _| s.policy.lock().unwrap().set_strict_reads(true).expect("policy saved"));
    shell.update(cx, |_, cx| cx.notify());
    click(cx, "focus-jev-example.com");
    assert_eq!(traced(&shell, cx, "Jev is learning example.com"), 2, "nothing starts under strict reads");
    let line = shell.read_with(cx, |s, _| s.jev_status_line("example.com", None)).unwrap_or_default();
    assert!(line.contains("strict reads"), "{line}");
    bounds(cx, "focus-jev-status-example.com");
    shell.update(cx, |s, _| s.policy.lock().unwrap().set_strict_reads(false).expect("policy saved"));
}

#[gpui::test]
fn focus_row_keeps_its_buttons_in_a_narrow_sidebar(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.add_focus("a-rather-long-site-name.example.com", "A site with a long name");
    let (shell, cx) = open(cx, store);
    shell.update(cx, |s, cx| {
        s.sidebar_width = sidebar_width::MIN;
        cx.notify();
    });
    click(cx, "tab-focus");
    for selector in [
        "focus-jev-a-rather-long-site-name.example.com",
        "focus-view-a-rather-long-site-name.example.com",
        "focus-open-a-rather-long-site-name.example.com",
        "focus-remove-a-rather-long-site-name.example.com",
    ] {
        let b = bounds(cx, selector);
        assert!(b.left() >= px(0.) && b.right() <= px(sidebar_width::MIN), "{selector} is inside the sidebar: {b:?}");
    }
}

fn placeholder(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| s.input.read(cx).placeholder().to_string())
}

#[gpui::test]
fn chat_placeholder_names_the_agent_chosen_now(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, cx| s.switch_backend(BackendKind::ClaudeCode, cx));
    assert_eq!(placeholder(&shell, cx), "Ask Claude to do something…");

    // Claude to Codex, by picking a Codex model.
    let model = agent_core::models::known(BackendKind::Codex).first().map(|m| m.id.clone()).unwrap_or_default();
    shell.update(cx, |s, cx| s.select_model(BackendKind::Codex, model, cx));
    assert_eq!(placeholder(&shell, cx), "Ask Codex to do something…");

    // While it works the box steers; afterwards it names the agent again.
    shell.update(cx, |s, cx| s.set_busy(true, "Working", cx));
    assert_eq!(placeholder(&shell, cx), BUSY_PLACEHOLDER);
    shell.update(cx, |s, cx| s.set_busy(false, "", cx));
    assert_eq!(placeholder(&shell, cx), "Ask Codex to do something…");

    // Opened again, the saved choice is the one named.
    let (again, cx) = {
        let (again, cx2) = cx.add_window_view(|window, cx| {
            Shell::new(Err("not started in tests".into()), Arc::new(Browsing::in_memory()), window, cx)
        });
        cx2.run_until_parked();
        (again, cx2)
    };
    assert_eq!(again.read_with(cx, |s, _| s.settings.backend), BackendKind::Codex);
    assert_eq!(placeholder(&again, cx), "Ask Codex to do something…");

    // And back.
    again.update(cx, |s, cx| s.switch_backend(BackendKind::ClaudeCode, cx));
    assert_eq!(placeholder(&again, cx), "Ask Claude to do something…");
    again.update(cx, |s, cx| s.switch_backend(BackendKind::OpenCode, cx));
    assert_eq!(placeholder(&again, cx), "Ask OpenCode to do something…");
    again.update(cx, |s, cx| s.switch_backend(BackendKind::ClaudeCode, cx));
}

#[gpui::test]
fn homepage_save_enter_validation_and_reset(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    click(cx, "tab-settings");
    click(cx, "settings-sub-preferences");
    let field = shell.read_with(cx, |s, _| s.homepage.input.clone());
    field.update(cx, |f, cx| f.set_text("example.com/news", cx));
    click(cx, "homepage-save");
    assert_eq!(preferences::homepage(), "https://example.com/news");
    click(cx, "appearance-wider");
    assert_eq!(preferences::homepage(), "https://example.com/news");
    click(cx, "appearance-width-reset");
    field.update(cx, |f, cx| f.set_text("file:///private", cx));
    click(cx, "homepage-save");
    assert_eq!(preferences::homepage(), "https://example.com/news");
    assert!(shell.read_with(cx, |s, _| s.homepage.feedback.is_some_and(|(_, color)| color == theme::WARN)));
    field.update(cx, |f, cx| f.set_text("about:blank", cx));
    click(cx, "homepage-input");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(preferences::homepage(), "about:blank");
    assert_eq!(field.read_with(cx, |f, _| f.text().to_string()), "about:blank");
    click(cx, "homepage-reset");
    assert_eq!(preferences::homepage(), rail_browser::app_pages::HOME_URL);
    assert!(field.read_with(cx, |f, _| f.text().is_empty()));
}

#[gpui::test]
fn settings_tab_holds_models_credentials_preferences_and_explained(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    click(cx, "tab-settings");
    assert_eq!(shell.read_with(cx, |s, _| (s.tab, s.settings_sub)), (SidebarTab::Settings, SettingsSub::Models));
    for (selector, sub) in [
        ("settings-sub-credentials", SettingsSub::Credentials),
        ("settings-sub-preferences", SettingsSub::Preferences),
        ("settings-sub-explained", SettingsSub::Explained),
        ("settings-sub-models", SettingsSub::Models),
    ] {
        click(cx, selector);
        assert_eq!(shell.read_with(cx, |s, _| s.settings_sub), sub, "{selector}");
    }

    // Credentials: status in words for every service, built from yes/no only.
    click(cx, "settings-sub-credentials");
    shell.update(cx, |s, _| {
        s.home_keys = home::Keys { anthropic: false, jev: true, gmail_client: false, gmail_signed_in: false }
    });
    let text = shell.read_with(cx, |s, _| s.credential_text());
    for expected in ["Claude Code", "Codex", "OpenCode", "Anthropic API key | Not saved", "Jev | Key saved", "Google"] {
        assert!(text.contains(expected), "{expected} missing from:\n{text}");
    }
    shell.update(cx, |s, _| s.home_keys.jev = false);
    let text = shell.read_with(cx, |s, _| s.credential_text());
    assert!(text.contains("Jev | No key"), "{text}");
    assert!(text.contains("account jev"), "a missing key says how to save one:\n{text}");

    // Preferences includes all the previous display controls.
    click(cx, "settings-sub-preferences");
    click(cx, "appearance-theme-light");
    assert_eq!(home::Layout::load().theme, "light");
    click(cx, "appearance-theme-dark");
    let large = shell.read_with(cx, |s, _| s.access.large);
    click(cx, "appearance-large");
    assert_ne!(shell.read_with(cx, |s, _| s.access.large), large);
    click(cx, "appearance-large");
    let before = shell.read_with(cx, |s, _| s.sidebar_width);
    click(cx, "appearance-wider");
    assert_eq!(shell.read_with(cx, |s, _| s.sidebar_width), sidebar_width::clamp(before + 40.));
    click(cx, "appearance-width-reset");
    assert_eq!(shell.read_with(cx, |s, _| s.sidebar_width), sidebar_width::DEFAULT);
    click(cx, "appearance-compact");
    assert!(home::Layout::load().compact);
    click(cx, "appearance-roomy");
    assert!(!home::Layout::load().compact);

    // Alt+5 still opens the guide, now inside Settings.
    click(cx, "tab-chat");
    cx.dispatch_action(ShowExplained);
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, _| (s.tab, s.settings_sub)), (SidebarTab::Settings, SettingsSub::Explained));
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left() && inner.right() <= outer.right() && inner.top() >= outer.top() && inner.bottom() <= outer.bottom()
}

#[gpui::test]
fn control_bar_says_who_has_the_page_and_passes_it_both_ways(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    let browser = shell.read_with(cx, |s, _| s.browser.clone());
    assert_eq!(browser.read_with(cx, |b, _| b.control()), None);

    let message = "Sign in to your account on this page with your own password, then come back here.";
    for width in [760., 1920.] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        let pane = bounds(cx, "browser-pane");
        assert!(pane.left() >= px(0.) && pane.right() <= px(width), "the page's column is inside the window at {width}: {pane:?}");

        // Agent to user: the agent asks, and waits.
        let mut answer = browser.update(cx, |b, cx| b.test_handoff(message, cx));
        assert_eq!(browser.read_with(cx, |b, _| b.control()), Some(Control::YourTurn { message: message.into() }));
        let bar = bounds(cx, "control-bar");
        // Across the top of the page's column, as wide as it is and no wider.
        assert!(bar.top() == pane.top() && bar.left() == pane.left() && bar.right() == pane.right(), "at {width}: {bar:?} in {pane:?}");
        let parts = ["control-who", "control-text", "handoff-done", "handoff-later", "agent-stop"].map(|s| bounds(cx, s));
        for (i, a) in parts.iter().enumerate() {
            assert!(inside(*a, bar), "part {i} is inside the bar at {width}: {a:?} in {bar:?}");
            for b in &parts[i + 1..] {
                assert!(!a.intersects(b), "parts don't overlap at {width}: {a:?} {b:?}");
            }
        }
        // User to agent: Done hands the page back and the bar goes.
        click(cx, "handoff-done");
        assert_eq!(answer.try_recv(), Ok(Some(Ok(true))), "Done tells the agent to carry on");
        assert_eq!(browser.read_with(cx, |b, _| b.control()), None, "and the bar goes");

        // "Not now" answers the other way.
        let mut answer = browser.update(cx, |b, cx| b.test_handoff(message, cx));
        click(cx, "handoff-later");
        assert_eq!(answer.try_recv(), Ok(Some(Ok(false))));

        // The agent working: taking over stops it and gives the user the page.
        shell.update(cx, |s, cx| s.set_busy(true, "Reading the page", cx));
        assert!(matches!(browser.read_with(cx, |b, _| b.control()), Some(Control::Agent { .. })));
        let bar = bounds(cx, "control-bar");
        for selector in ["agent-takeover", "agent-stop"] {
            assert!(inside(bounds(cx, selector), bar), "{selector} at {width}");
        }
        click(cx, "agent-takeover");
        assert!(shell.read_with(cx, |s, _| s.stopping && s.can_continue), "taking over stops the agent");
        // The backend confirms the stop (none is running a turn here).
        shell.update(cx, |s, cx| {
            s.stopping = false;
            s.set_busy(false, "", cx);
        });
        assert_eq!(browser.read_with(cx, |b, _| b.control()), Some(Control::You));
        let bar = bounds(cx, "control-bar");
        let (go, keep) = (bounds(cx, "agent-continue"), bounds(cx, "control-keep"));
        assert!(inside(go, bar) && inside(keep, bar) && !go.intersects(&keep), "at {width}: {go:?} {keep:?} in {bar:?}");
        // The chat's own Continue button follows the same state.
        assert!(shell.read_with(cx, |s, _| s.can_continue));
        click(cx, "control-keep");
        assert!(!shell.read_with(cx, |s, _| s.can_continue));
        assert_eq!(browser.read_with(cx, |b, _| b.control()), None);
    }
}

#[gpui::test]
fn icon_buttons_say_their_name_on_hover_and_on_keyboard_focus(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.add_bookmark("https://example.com/a", "Example A");
    store.add_bookmark("https://example.com/b", "Example B");
    let (shell, cx) = open(cx, store.clone());
    shell.update(cx, |s, cx| {
        s.tab = SidebarTab::History;
        s.history_sub = HistorySub::Bookmarks;
        cx.notify();
    });
    let button = bounds(cx, "icon:Remove bookmark");
    assert_eq!(names_shown(cx), (false, false));

    // Pointer over it: the name shows after GPUI's delay, and goes when the pointer leaves.
    cx.simulate_mouse_move(button.center(), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(800));
    assert_eq!(names_shown(cx), (true, false), "the name shows under the pointer");
    let name = bounds(cx, tooltip::HOVER_NAME);
    let window = cx.update(|window, _| window.viewport_size());
    assert!(name.right() <= window.width && name.bottom() <= window.height, "the name is inside the window: {name:?}");
    cx.simulate_mouse_move(gpui::point(px(40.), px(600.)), None, Modifiers::none());
    assert_eq!(names_shown(cx), (false, false), "the name goes when the pointer leaves");

    // Keyboard focus on it: the same name, under the button.
    let focus = shell.read_with(cx, |s, _| s.icons.focus_handle(("bookmark-remove", 1usize))).expect("the button can take focus");
    let other = shell.read_with(cx, |s, _| s.icons.focus_handle(("bookmark-remove", 0usize))).expect("and the one before it");
    cx.update(|window, _| focus.focus(window));
    assert_eq!(names_shown(cx), (false, true), "the name shows under the focused button");
    let name = bounds(cx, tooltip::FOCUS_NAME);
    assert!(name.top() >= button.bottom() - px(1.), "under the button: {name:?} {button:?}");
    assert!(name.right() <= window.width && name.left() >= px(0.), "inside the window: {name:?}");

    // Focus elsewhere: gone.
    let input = shell.read_with(cx, |s, cx| s.input.focus_handle(cx));
    cx.update(|window, _| input.focus(window));
    assert_eq!(names_shown(cx), (false, false), "the name goes when focus leaves");

    // Tab reaches the button from the keyboard, and Shift+Tab leaves it.
    cx.update(|window, _| focus.focus(window));
    cx.simulate_keystrokes("shift-tab");
    assert!(cx.update(|window, _| other.is_focused(window)), "Shift+Tab moves to the button before");
    assert!(names_shown(cx).1, "which shows its own name");
    cx.simulate_keystrokes("tab");
    assert!(cx.update(|window, _| focus.is_focused(window)), "Tab comes back to it");
    assert!(names_shown(cx).1);
    cx.update(|window, _| input.focus(window));

    // A click doesn't leave focus (and a lingering name) on the button; it just acts.
    click(cx, "icon:Remove bookmark");
    assert_eq!(store.bookmarks().len(), 1, "the click removes that bookmark");
    assert!(!cx.update(|window, _| focus.is_focused(window)), "the click leaves focus where it was");
}

#[gpui::test]
fn ad_dashboard_is_native_and_opt_in(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.record_visit(1, "https://unrelated.example/", "Earlier", false);
    let (shell, cx) = open(cx, store.clone());
    cx.simulate_resize(size(px(1100.), px(1100.)));
    click(cx, "tab-history");
    click(cx, "ad-open");
    assert!(shell.read_with(cx, |s, _| s.popped_out && s.history_sub == HistorySub::AdProfile));
    let path = Browsing::default_path().with_file_name("ad-profile.sqlite3");
    assert!(!path.exists());
    cx.simulate_resize(size(px(760.), px(920.)));
    for id in ["ad-dashboard", "ad-privacy", "ad-activity", "ad-back", "ad-cart"] {
        let button = bounds(cx, id);
        assert!(
            button.left() >= px(0.) && button.right() <= px(760.) && button.bottom() <= px(920.),
            "{id}"
        );
    }
    cx.simulate_resize(size(px(1100.), px(1100.)));
    cx.run_until_parked();
    click(cx, "ad-cart");
    bounds(cx, "ad-reset");
    click(cx, "ad-why-0");
    click(cx, "ad-setup");
    click(cx, "ad-enable");
    let count = || {
        rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("SELECT count(*) FROM activity", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(count(), 0, "no backfill");
    let browser = shell.read_with(cx, |s, _| s.browser.clone());
    let visit = |cx: &mut VisualTestContext| {
        browser.update(cx, |_, cx| {
            cx.emit(ad_profile::Observation::from_url("https://reverb.com/cart").unwrap())
        });
        cx.run_until_parked();
    };
    click(cx, "ad-pause");
    visit(cx);
    assert_eq!(count(), 0);
    click(cx, "ad-resume");
    visit(cx);
    assert_eq!(count(), 1);
    click(cx, "ad-activity");
    let registry = shell.update(cx, |s, _| {
        let mut registry = Registry::new();
        s.register_normal_tools(&mut registry);
        registry
    });
    let definitions = serde_json::to_string(&registry.definitions(false)).unwrap();
    assert!(!definitions.contains("ad_profile") && !definitions.contains("strings.example"));
    let history =
        futures::executor::block_on(registry.get("browser_history").unwrap().call(serde_json::json!({}))).unwrap();
    assert!(history.content.contains("unrelated.example"));
    assert!(!history.content.contains("reverb.com"));
    click(cx, "ad-privacy");
    click(cx, "ad-site-reverb.com");
    visit(cx);
    assert_eq!(count(), 0);
    click(cx, "ad-site-reverb.com");
    visit(cx);
    assert_eq!(count(), 1);
    click(cx, "ad-back");
    click(cx, "history-clear");
    click(cx, "history-confirm");
    assert_eq!(count(), 0);
    assert!(store.history(&Default::default()).is_empty());
    click(cx, "ad-open");
    click(cx, "ad-privacy");
    click(cx, "ad-delete");
    click(cx, "ad-confirm-delete");
    visit(cx);
    assert_eq!(count(), 0);
    assert_eq!(traced(&shell, cx, "strings.example"), 0);
    assert_eq!(traced(&shell, cx, "reverb.com"), 0);
}

#[gpui::test]
fn running_chats_keep_separate_pages_replies_and_approvals(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    let (first, pane) = shell.update(cx, |s, cx| {
        s.push(ItemKind::User, "First chat".into());
        s.set_busy(true, "Reading", cx);
        (s.chat_id, s.browser.clone())
    });
    redraw(cx);
    click(cx, "chat-new");
    shell.update(cx, |s, cx| {
        let second = s.chat_id;
        assert_ne!(first, second);
        assert_ne!(pane, s.browser);
        s.push(ItemKind::User, "Second chat".into());
        s.set_busy(true, "Working", cx);
        s.route_event(first, AgentEvent::TextDelta("First reply. ".into()), cx);
        let request = |respond| AgentEvent::ApprovalNeeded {
            id: "approval-1".into(), name: "browser_click".into(), reason: "Test".into(),
            description: "Test".into(), image: None, respond,
        };
        let (one, mut answer_one) = futures::channel::oneshot::channel();
        let (two, mut answer_two) = futures::channel::oneshot::channel();
        s.route_event(first, request(one), cx);
        assert!(s.approvals.is_empty());
        assert!(s.background[&first].waiting(cx));
        s.route_event(second, request(two), cx);
        let stale = s.approvals[0].id.clone();
        assert!(s.items.iter().all(|i| !i.text.contains("First reply")));
        s.close_chat(first, true, cx);
        assert!(s.chats.get(first).is_some());
        s.switch_chat(first, cx);
        assert_eq!(s.browser, pane);
        assert!(s.items.iter().any(|i| i.text.contains("First reply")));
        s.resolve(&stale, Approval::Approve, cx);
        assert_eq!(answer_one.try_recv().unwrap(), None);
        let id = s.approvals[0].id.clone();
        s.resolve(&id, Approval::Deny, cx);
        assert_eq!(answer_one.try_recv().unwrap(), Some(Approval::Deny));
        assert_eq!(answer_two.try_recv().unwrap(), None);
        s.route_event(second, AgentEvent::Done {
            stop_reason: "cancelled".into(), model: None, usage: serde_json::Value::Null,
        }, cx);
        assert!(s.busy);
        assert!(!s.background[&second].busy);
        s.prepare_exit(cx);
    });
}

#[gpui::test]
fn sidebar_overlay_keeps_the_page_width_and_remembers_the_choice(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1300.), px(950.)));
    let docked = bounds(cx, "unavailable-page");
    assert_eq!(docked.left(), px(sidebar_width::DEFAULT + BUMPER_WIDTH));
    click(cx, "tab-settings");
    click(cx, "settings-sub-preferences");
    click(cx, "appearance-overlay");
    assert!(preferences::sidebar_overlay());
    let overlay = bounds(cx, "unavailable-page");
    assert_eq!(overlay.left(), px(BUMPER_WIDTH));
    assert_eq!(overlay.right(), docked.right());

    click(cx, "appearance-wider");
    assert_eq!(bounds(cx, "sidebar-bumper").left(), px(sidebar_width::DEFAULT + 40.));
    assert_eq!(bounds(cx, "unavailable-page"), overlay);
    assert!(preferences::sidebar_overlay());
    click(cx, "sidebar-bumper");
    assert!(!shell.read_with(cx, |s, _| s.sidebar_open));
    assert_eq!(bounds(cx, "sidebar-bumper").left(), px(0.));
    assert_eq!(bounds(cx, "unavailable-page"), overlay);
    click(cx, "sidebar-bumper");
    click(cx, "appearance-width-reset");
    click(cx, "appearance-overlay");
    assert!(!preferences::sidebar_overlay());
    assert_eq!(bounds(cx, "unavailable-page"), docked);
}

#[gpui::test]
fn right_sidebar_resizes_from_its_inner_edge_in_both_layouts(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1300.), px(950.)));
    click(cx, "tab-settings");
    click(cx, "settings-sub-preferences");
    click(cx, "sidebar-right");
    assert_eq!(preferences::sidebar_side(), SidebarSide::Right);
    for overlay in [false, true] {
        if overlay {
            click(cx, "appearance-overlay");
        }
        let page = bounds(cx, "unavailable-page");
        assert_eq!(page.left(), px(0.));
        assert_eq!(page.right(), px(1300. - BUMPER_WIDTH - if overlay { 0. } else { 420. }));
        let handle = bounds(cx, "sidebar-bumper");
        assert_eq!(handle.right(), px(880.));
        assert!(bounds(cx, "tab-chat").left() >= handle.right());

        let start = handle.center();
        let end = start - gpui::point(px(60.), px(0.));
        let left = gpui::MouseButton::Left;
        cx.simulate_mouse_down(start, left, Modifiers::none());
        cx.simulate_mouse_move(start - gpui::point(px(8.), px(0.)), left, Modifiers::none());
        cx.simulate_mouse_move(end, left, Modifiers::none());
        cx.simulate_mouse_up(end, left, Modifiers::none());
        assert_eq!(bounds(cx, "sidebar-bumper").right(), px(820.));
        assert_eq!(sidebar_width::load(), 480.);
        let resized = bounds(cx, "unavailable-page");
        assert_eq!(resized.right(), page.right() - px(if overlay { 0. } else { 60. }));
        click(cx, "sidebar-bumper");
        assert!(!shell.read_with(cx, |s, _| s.sidebar_open));
        assert_eq!(bounds(cx, "sidebar-bumper").right(), px(1300.));
        assert_eq!(bounds(cx, "unavailable-page").right(), px(1300. - BUMPER_WIDTH));
        click(cx, "sidebar-bumper");
        click(cx, "appearance-width-reset");
    }
    click(cx, "sidebar-left");
    assert_eq!(preferences::sidebar_side(), SidebarSide::Left);
    assert!(preferences::sidebar_overlay());
    assert_eq!(bounds(cx, "sidebar-bumper").left(), px(420.));
    click(cx, "appearance-overlay");
}
