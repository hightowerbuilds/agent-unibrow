//! The shell driven the way a user drives it: the real view in a GPUI test
//! window, with real layout and hit testing, and clicks sent as mouse
//! events at a button's place on screen. A button that is covered, pushed
//! out of the window or wired to nothing fails here the way it would for
//! the user. (The browser isn't started; the sidebar and the bar above the
//! tabs don't need it.)

use rail_browser::tools::JevTask;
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

fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

fn traced(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str) -> usize {
    shell.read_with(cx, |s, _| s.chat.trace.entries().iter().filter(|e| e.summary.contains(text)).count())
}

#[gpui::test]
fn frame_names_save_cancel_and_reset(cx: &mut TestAppContext) {
    let _serial = serial();
    cx.update(|cx| cx.bind_keys([gpui::KeyBinding::new("escape", StopAgent, None)]));
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1400.), px(900.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| pane.test_tabs(4, cx));
    let frames = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |pane, _| serde_json::to_value(pane.session()).unwrap()["frames"].clone())
    };
    click(cx, "icon:Split view");
    right_click(cx, "frame-0");
    cx.simulate_keystrokes("w o r k enter");
    assert_eq!(frames(cx)[0]["name"], "work");
    click(cx, "icon:New frame");
    assert_eq!(frames(cx).as_array().unwrap().len(), 2);
    right_click(cx, "frame-0");
    cx.simulate_keystrokes("x enter");
    assert_eq!(frames(cx)[0]["name"], "x");
    right_click(cx, "frame-1");
    cx.simulate_keystrokes("z escape");
    assert!(frames(cx)[1].get("name").is_none());
    right_click(cx, "frame-1");
    cx.simulate_keystrokes("n e w s");
    click(cx, "icon:Save frame name");
    assert_eq!(frames(cx)[1]["name"], "news", "{}", frames(cx));
    click(cx, "frame-label-0");
    right_click(cx, "frame-0");
    cx.simulate_keystrokes("backspace");
    click(cx, "icon:Save frame name");
    assert!(frames(cx)[0].get("name").is_none());
    assert_eq!(frames(cx)[1]["name"], "news");
}

#[gpui::test]
fn a_collapsed_frame_is_one_small_button_that_still_works(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1800.), px(950.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| {
        pane.test_tabs(5, cx);
        pane.test_sound(1, cx);
    });
    let session = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |pane, _| serde_json::to_value(pane.session()).unwrap())
    };
    // The sound and playback pictures take little of the tab.
    for name in ["icon:Mute tab", "icon:Pause"] {
        assert!(bounds(cx, name).size.width <= px(18.), "{name}");
    }
    click(cx, "icon:Mute tab");
    assert_eq!(session(cx)["muted"], serde_json::json!([1]));
    click(cx, "icon:Unmute tab");
    assert_eq!(session(cx)["active"], 0, "muting doesn't switch tabs");

    click(cx, "icon:Split view");
    let open_width = bounds(cx, "browser-tab-1").right() - bounds(cx, "browser-tab-0").left();
    let next = bounds(cx, "browser-tab-2").left();
    click(cx, "icon:Collapse frame");
    assert_eq!(session(cx)["frames"][0]["collapsed"], true);
    assert_eq!(session(cx)["split"], serde_json::json!([0, 1]), "the pages stay on screen");
    let folded = bounds(cx, "collapsed-frame-0");
    assert!(folded.size.width * 2. < open_width, "{folded:?} {open_width:?}");
    assert!(bounds(cx, "browser-tab-2").left() < next);

    click(cx, "icon:Mute frame");
    assert_eq!(session(cx)["muted"], serde_json::json!([1]));
    click(cx, "icon:Unmute frame");
    assert_eq!(session(cx)["muted"], serde_json::json!([]));

    // Leave it and come back, then add a tab by dropping it there.
    click(cx, "browser-tab-3");
    assert_eq!(session(cx)["active"], 3);
    let body = bounds(cx, "collapsed-frame-0");
    cx.simulate_click(body.origin + gpui::point(px(16.), px(14.)), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(session(cx)["active"], 0);
    let (from, to) = (bounds(cx, "browser-tab-4").center(), bounds(cx, "collapsed-frame-0").center());
    let left = gpui::MouseButton::Left;
    cx.simulate_mouse_down(from, left, Modifiers::none());
    cx.simulate_mouse_move(from + gpui::point(px(10.), px(0.)), left, Modifiers::none());
    cx.simulate_mouse_move(to, left, Modifiers::none());
    cx.simulate_mouse_up(to, left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(session(cx)["split"], serde_json::json!([0, 1, 4]));
    assert_eq!(session(cx)["frames"][0]["collapsed"], true);

    click(cx, "icon:Expand frame");
    assert!(session(cx)["frames"][0].get("collapsed").is_none());
    let title = bounds(cx, "browser-tab-1").origin + gpui::point(px(40.), px(14.));
    cx.simulate_click(title, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(session(cx)["active"], 1);
}

#[gpui::test]
fn dragging_tabs_and_pane_headers_between_frames(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1800.), px(950.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| pane.test_tabs(8, cx));
    let session = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |pane, _| serde_json::to_value(pane.session()).unwrap())
    };
    let drag = |cx: &mut VisualTestContext, from, to| {
        let start = bounds(cx, from).center();
        let end = bounds(cx, to).center();
        let left = gpui::MouseButton::Left;
        cx.simulate_mouse_down(start, left, Modifiers::none());
        cx.simulate_mouse_move(start + gpui::point(px(10.), px(0.)), left, Modifiers::none());
        cx.simulate_mouse_move(end, left, Modifiers::none());
        cx.simulate_mouse_up(end, left, Modifiers::none());
        cx.run_until_parked();
    };
    click(cx, "icon:Split view");
    click(cx, "icon:New frame");
    right_click(cx, "frame-1");
    cx.simulate_keystrokes("n e w s enter");
    drag(cx, "browser-tab-4", "frame-0");
    assert_eq!(session(cx)["split"], serde_json::json!([0, 1, 4]));
    // One row: each label, then its own tabs, wherever they were opened.
    let row = ["frame-0", "browser-tab-0", "browser-tab-1", "browser-tab-4", "frame-1", "browser-tab-2", "browser-tab-3", "browser-tab-5"]
        .map(|id| bounds(cx, id));
    assert!(row.windows(2).all(|w| w[0].right() <= w[1].left()), "{row:?}");
    browser.update(cx, |pane, cx| pane.cycle_tab(true, cx));
    assert_eq!(session(cx)["active"], 2, "after the frame's last tab comes the next frame");
    browser.update(cx, |pane, cx| pane.cycle_tab(false, cx));
    assert_eq!(session(cx)["active"], 4);
    drag(cx, "pane-header-4", "frame-1");
    assert_eq!(session(cx)["split"], serde_json::json!([2, 3, 4]));
    assert_eq!(session(cx)["frames"][0]["focused"], 0);
    // Dissolving the first frame shifts the destination's index.
    drag(cx, "browser-tab-1", "frame-1");
    assert_eq!(session(cx)["frames"][0]["name"], "news");
    assert_eq!(session(cx)["split"], serde_json::json!([2, 3, 4, 1]));
    assert_eq!(session(cx)["active"], 1);
    assert_eq!(session(cx)["urls"].as_array().unwrap().len(), 8);
    drag(cx, "browser-tab-5", "frame-0");
    click(cx, "icon:New frame");
    let before = session(cx);
    assert_eq!(before["split"], serde_json::json!([6, 7]));
    drag(cx, "browser-tab-7", "frame-0");
    assert_eq!(session(cx), before);
    drag(cx, "browser-tab-6", "frame-1");
    assert_eq!(session(cx), before);
}

#[gpui::test]
fn frames_keep_focus_layout_and_widths_and_close_independently(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1400.), px(900.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| pane.test_tabs(6, cx));
    let session = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |pane, _| serde_json::to_value(pane.session()).unwrap())
    };
    click(cx, "icon:Split view");
    click(cx, "browser-tab-1");
    let start = bounds(cx, "split-divider-0").center();
    let left = gpui::MouseButton::Left;
    cx.simulate_mouse_down(start, left, Modifiers::none());
    for dx in [10., 100.] {
        cx.simulate_mouse_move(start + gpui::point(px(dx), px(0.)), left, Modifiers::none());
    }
    cx.simulate_mouse_up(start + gpui::point(px(100.), px(0.)), left, Modifiers::none());
    click(cx, "icon:New frame");
    assert_eq!(session(cx)["split"], serde_json::json!([2, 3]));
    click(cx, "icon:Stacked rows");
    click(cx, "browser-tab-3");
    click(cx, "frame-label-0");
    assert_eq!(session(cx)["active"], 1);
    assert_eq!(session(cx)["frames"][0]["layout"], "Columns");
    assert_eq!(bounds(cx, "split-divider-0").center().x, start.x + px(100.));
    click(cx, "frame-label-1");
    assert_eq!(session(cx)["active"], 3);
    assert_eq!(session(cx)["frames"][1]["layout"], "Rows");
    click(cx, "browser-tab-4");
    let tab = bounds(cx, "browser-tab-5").center();
    cx.simulate_click(tab, Modifiers { control: true, ..Default::default() });
    assert_eq!(session(cx)["frames"].as_array().unwrap().len(), 3);
    click(cx, "browser-tab-1");
    assert_eq!(session(cx)["split"], serde_json::json!([0, 1]));
    click(cx, "icon:Close split view");
    assert_eq!(session(cx)["urls"].as_array().unwrap().len(), 6);
    click(cx, "frame-label-1");
    let close = bounds(cx, "browser-tab-2").center();
    cx.simulate_mouse_up(close, gpui::MouseButton::Middle, Modifiers::none());
    assert_eq!(session(cx)["frames"].as_array().unwrap().len(), 1);
    assert_eq!(session(cx)["split"], serde_json::json!([3, 4]));
    assert_eq!(session(cx)["active"], 3);
}

#[gpui::test]
fn dragging_joined_pages_moves_the_boundary_without_switching_tabs(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1400.), px(900.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| pane.test_tabs(3, cx));
    let tab = bounds(cx, "browser-tab-1").center();
    cx.simulate_click(tab, Modifiers { control: true, ..Default::default() });
    // Let the page measure its new height below the frame bar.
    redraw(cx);
    let original = bounds(cx, "split-divider-0").center();
    let active = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |pane, _| serde_json::to_value(pane.session()).unwrap()["active"].as_u64().unwrap())
    };
    for delta in [110., -85.] {
        let start = bounds(cx, "split-divider-0").center();
        let end = original + gpui::point(px(delta), px(0.));
        let left = gpui::MouseButton::Left;
        cx.simulate_mouse_down(start, left, Modifiers::none());
        cx.simulate_mouse_move(start + gpui::point(px(9.), px(0.)), left, Modifiers::none());
        cx.simulate_mouse_move(end, left, Modifiers::none());
        cx.simulate_mouse_up(end, left, Modifiers::none());
        assert_eq!(bounds(cx, "split-divider-0").center(), end);
        assert_eq!(active(cx), 0);
        cx.simulate_click(end + gpui::point(px(10.), px(0.)), Modifiers::none());
        assert_eq!(active(cx), 1);
        cx.simulate_click(end - gpui::point(px(10.), px(0.)), Modifiers::none());
        assert_eq!(active(cx), 0);
        click(cx, "browser-tab-2");
        click(cx, "browser-tab-0");
        assert_eq!(bounds(cx, "split-divider-0").center(), end);
    }
}

#[gpui::test]
fn joined_tabs_keep_the_group_and_layout_controls_fit_narrow_windows(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1400.), px(900.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| pane.test_tabs(6, cx));
    let session = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |b, _| serde_json::to_value(b.session()).unwrap())
    };
    let toggle = |cx: &mut VisualTestContext, tab| {
        let at = bounds(cx, tab).center();
        cx.simulate_click(at, Modifiers { control: true, ..Default::default() });
        cx.run_until_parked();
    };

    toggle(cx, "browser-tab-1");
    click(cx, "icon:Stacked rows");
    assert_eq!(session(cx)["layouts"][0], "Rows");
    click(cx, "browser-tab-2");
    click(cx, "icon:Join group");
    assert_eq!(session(cx)["split"], serde_json::json!([0, 1, 2]));
    click(cx, "icon:Large left");
    toggle(cx, "browser-tab-3");
    toggle(cx, "browser-tab-4");
    toggle(cx, "browser-tab-5");
    assert_eq!(session(cx)["split"], serde_json::json!([0, 1, 2, 3, 4]));
    for width in [1400., 890.] {
        cx.simulate_resize(size(px(width), px(900.)));
        let area = bounds(cx, "browser-pane");
        for (button, layout) in [
            ("icon:Columns", "Columns"), ("icon:Large left", "Left"), ("icon:Large right", "Right"),
            ("icon:Large top", "Top"), ("icon:Stacked rows", "Rows"), ("icon:Grid", "Grid"),
        ] {
            let rect = bounds(cx, button);
            assert!(rect.left() >= area.left() && rect.right() <= area.right());
            click(cx, button);
            assert_eq!(session(cx)["layouts"][3], layout);
        }
    }
    let grid = browser.read_with(cx, |b, _| b.selected_layout_focus());
    cx.update(|window, _| grid.focus(window));
    cx.simulate_keystrokes("left");
    assert_eq!(session(cx)["layouts"][3], "Rows");
    cx.simulate_keystrokes("right");
    assert_eq!(session(cx)["layouts"][3], "Grid");
    click(cx, "icon:Remove from split view");
    assert_eq!(session(cx)["split"].as_array().unwrap().len(), 4);
    assert_eq!(session(cx)["layouts"][1], "Left");
}

#[gpui::test]
fn trial_notes_stay_in_the_trace_and_never_become_keys_or_prompts(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, cx| {
        s.chat.trace.push(Kind::User, "Find a book", None);
        s.needs_key = true;
        for _ in 0..2 {
            s.submit("/trial helped S07-2 password: hunter2".into(), cx);
        }
        assert!(s.needs_key);
        assert!(s.chat.items.iter().all(|i| !i.text.contains("hunter2")));
        let event = s.chat.trace.entries().iter().find(|e| e.summary == "Trial outcome").unwrap();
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
    click(cx, "models-jev");
    assert_eq!(shell.read_with(cx, |s, _| s.tab), SidebarTab::Jev);
    click(cx, "jev-sites");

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
        s.jev.progress.insert("example.com".into(), "Starting…".into());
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
        s.jev.progress.insert("example.com".into(), "Starting…".into());
        s.jev_event(jev_worker::Event::Learned { site: "example.com".into(), result: Ok(vec!["find products"]) }, cx);
        cx.notify();
    });
    assert_eq!(shell.read_with(cx, |s, _| s.jev.notes.get("example.com").cloned()), None);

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
        s.sidebar.width = sidebar_width::MIN;
        cx.notify();
    });
    click(cx, "models-jev");
    click(cx, "jev-sites");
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
    assert_eq!(again.read_with(cx, |s, _| s.chat.settings.backend), BackendKind::Codex);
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
    let before = shell.read_with(cx, |s, _| s.sidebar.width);
    click(cx, "appearance-wider");
    assert_eq!(shell.read_with(cx, |s, _| s.sidebar.width), sidebar_width::clamp(before + 40.));
    click(cx, "appearance-width-reset");
    assert_eq!(shell.read_with(cx, |s, _| s.sidebar.width), sidebar_width::DEFAULT);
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
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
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
        assert!(shell.read_with(cx, |s, _| s.chat.stopping && s.chat.can_continue), "taking over stops the agent");
        // The backend confirms the stop (none is running a turn here).
        shell.update(cx, |s, cx| {
            s.chat.stopping = false;
            s.set_busy(false, "", cx);
        });
        assert_eq!(browser.read_with(cx, |b, _| b.control()), Some(Control::You));
        let bar = bounds(cx, "control-bar");
        let (go, keep) = (bounds(cx, "agent-continue"), bounds(cx, "control-keep"));
        assert!(inside(go, bar) && inside(keep, bar) && !go.intersects(&keep), "at {width}: {go:?} {keep:?} in {bar:?}");
        // The chat's own Continue button follows the same state.
        assert!(shell.read_with(cx, |s, _| s.chat.can_continue));
        click(cx, "control-keep");
        assert!(!shell.read_with(cx, |s, _| s.chat.can_continue));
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
    assert!(shell.read_with(cx, |s, _| s.sidebar.popped_out && s.history_sub == HistorySub::AdProfile));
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
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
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
        (s.chat.chat_id, s.chat.browser.clone())
    });
    redraw(cx);
    click(cx, "chat-new");
    shell.update(cx, |s, cx| {
        let second = s.chat.chat_id;
        assert_ne!(first, second);
        assert_ne!(pane, s.chat.browser);
        s.push(ItemKind::User, "Second chat".into());
        s.set_busy(true, "Working", cx);
        s.route_event(first, AgentEvent::TextDelta("First reply. ".into()), cx);
        let request = |respond| AgentEvent::ApprovalNeeded {
            id: "approval-1".into(), name: "browser_click".into(), reason: "Test".into(),
            description: "Test".into(), image: None, kind: "", respond,
        };
        let (one, mut answer_one) = futures::channel::oneshot::channel();
        let (two, mut answer_two) = futures::channel::oneshot::channel();
        s.route_event(first, request(one), cx);
        assert!(s.chat.approvals.is_empty());
        assert!(s.background[&first].waiting(cx));
        s.route_event(second, request(two), cx);
        let stale = s.chat.approvals[0].id.clone();
        assert!(s.chat.items.iter().all(|i| !i.text.contains("First reply")));
        s.close_chat(first, true, cx);
        assert!(s.chats.get(first).is_some());
        s.switch_chat(first, cx);
        assert_eq!(s.chat.browser, pane);
        assert!(s.chat.items.iter().any(|i| i.text.contains("First reply")));
        s.resolve(&stale, Approval::Approve, cx);
        assert_eq!(answer_one.try_recv().unwrap(), None);
        let id = s.chat.approvals[0].id.clone();
        s.resolve(&id, Approval::Deny, cx);
        assert_eq!(answer_one.try_recv().unwrap(), Some(Approval::Deny));
        assert_eq!(answer_two.try_recv().unwrap(), None);
        s.route_event(second, AgentEvent::Done {
            stop_reason: "cancelled".into(), model: None, usage: serde_json::Value::Null,
        }, cx);
        assert!(s.chat.busy);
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
    assert!(!shell.read_with(cx, |s, _| s.sidebar.open));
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
        assert!(!shell.read_with(cx, |s, _| s.sidebar.open));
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

#[gpui::test]
fn replies_stream_at_once_and_unsupported_claims_get_a_note_beside_them(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, _| {
        let reply = |s: &Shell| s.chat.streaming.map(|i| s.chat.items[i].text.clone()).unwrap_or_default();
        // Text shows before its sentence ends.
        s.stream_agent_text("Your order was pla");
        assert_eq!(reply(s), "Your order was pla");
        s.stream_agent_text("ced on March 3.");
        assert_eq!(reply(s), "Your order was placed on March 3.");
        // The sentence stays as written; the note lands after it, before
        // the text that follows.
        s.stream_agent_text(" It ships Friday.\n- Email sent.\nBye");
        let text = reply(s);
        assert!(text.starts_with("Your order was placed on March 3. (Not confirmed"), "{text}");
        assert!(text.contains(") It ships Friday.\n- Email sent.\nBye"), "{text}");
        assert_eq!(text.matches("(Not confirmed").count(), 1, "the same note shows once per reply");
        // A claim in the last sentence is checked when the reply ends.
        s.end_stream();
        s.stream_agent_text("Reference ABC-456. I paid $17.99.");
        assert_eq!(reply(s), "Reference ABC-456. I paid $17.99.");
        let last = s.chat.items.len();
        s.end_stream();
        assert!(s.chat.items[last - 1].text.starts_with("Reference ABC-456. I paid $17.99. (Not confirmed"));
    });
}

#[gpui::test]
fn replies_draw_markdown_and_new_output_leaves_a_reader_where_they_are(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, cx| {
        s.push(ItemKind::User, "Is **this** bold?".into());
        s.stream_agent_text("The total is **$24.50**. See [the order](https://shop.test/o/7).");
        s.end_stream();
        // What you type is drawn as typed; a reply's markers are applied.
        let n = s.chat.items.len();
        assert_eq!(s.chat.items[n - 2].display(), "Is **this** bold?");
        assert_eq!(s.chat.items[n - 1].display(), "The total is $24.50. See the order.");
        assert_eq!(s.chat.items[n - 1].shown().link_at(28), Some("https://shop.test/o/7"));
        assert_eq!(s.chat.items[n - 1].shown().link_at(3), None);
        // Copy message keeps the reply as the agent wrote it.
        assert!(s.chat.items[n - 1].text.contains("**$24.50**"));
        for i in 0..80 {
            s.push(ItemKind::Assistant, format!("Line {i} of a long chat."));
        }
        s.scroll_to_bottom();
        cx.notify();
    });
    redraw(cx);
    let (offset, max) = shell.read_with(cx, |s, _| (s.conv_scroll.offset().y, s.conv_scroll.max_offset().height));
    assert!(max > px(200.) && at_end(offset, max), "a long chat opens at its end ({offset:?} of {max:?})");

    // At the end: new output keeps the end in view.
    shell.update(cx, |s, cx| s.on_event(AgentEvent::TextDelta("More text.\n\nAnd more.\n\nAnd more.".into()), cx));
    redraw(cx);
    let (offset, grown) = shell.read_with(cx, |s, _| (s.conv_scroll.offset().y, s.conv_scroll.max_offset().height));
    assert!(grown > max && at_end(offset, grown));

    // Scrolled up to read: new output doesn't pull the view back down.
    let up = gpui::point(px(0.), px(-40.));
    shell.update(cx, |s, cx| {
        s.conv_scroll.set_offset(up);
        cx.notify();
    });
    redraw(cx);
    shell.update(cx, |s, cx| s.on_event(AgentEvent::TextDelta(" Still more.\n\nAnd more.".into()), cx));
    redraw(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.conv_scroll.offset()), up);
}

#[gpui::test]
fn tool_definitions_stay_within_their_budget(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    let registry = shell.update(cx, |s, _| {
        let mut registry = Registry::new();
        s.register_normal_tools(&mut registry);
        registry
    });
    // Every definition goes to the model on every turn. This is the set a
    // test profile gets (no Gmail, Calendar or shopping): 52 tools and
    // about 42,000 characters on 20 December 2026. A new tool or a longer
    // description should be a decision, so the limits sit just above that.
    let sizes: Vec<(String, usize)> = registry
        .definitions(false)
        .iter()
        .map(|d| (d["name"].as_str().unwrap_or_default().to_owned(), d.to_string().len()))
        .collect();
    // The two report tools get a separate capped allowance, including schemas.
    let report = sizes.iter().filter(|(name, _)| matches!(name.as_str(), "studio_clip" | "studio_report")).collect::<Vec<_>>();
    assert_eq!(report.len(), 2);
    let report_bytes: usize = report.iter().map(|s| s.1).sum();
    assert!(report_bytes <= 1_800, "{report_bytes} bytes of Studio report definitions");
    let total: usize = sizes.iter().map(|s| s.1).sum();
    assert!(sizes.len() - report.len() <= 54, "{} tools", sizes.len());
    assert!(total - report_bytes <= 44_000, "{total} bytes of tool definitions");
    let (longest, size) = sizes.iter().max_by_key(|s| s.1).unwrap();
    assert!(*size <= 4_000, "{longest} takes {size} characters");
}

#[gpui::test]
fn a_turn_is_shown_and_recorded_from_its_first_tool_call_to_its_end(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, cx| {
        let kinds = |s: &Shell, from: usize| s.chat.trace.entries()[from..].iter().map(|e| e.kind).collect::<Vec<_>>();
        let result = |ok| AgentEvent::ToolResult {
            id: "t1".into(), name: "browser_click".into(), ok, summary: "Clicked".into(), content: "Page: Cart".into(),
            evidence: Vec::new(), page_labels: Vec::new(), changes: Vec::new(),
        };
        let ask = |id: &str, respond| AgentEvent::ApprovalNeeded {
            id: id.into(), name: "browser_click".into(), description: "Click Send".into(), reason: "This sends".into(),
            image: None, kind: router::kind::SEND, respond,
        };
        s.push(ItemKind::User, "Send it".into());
        let start = s.chat.trace.entries().len();
        s.on_event(AgentEvent::TurnStarted, cx);
        assert!(s.chat.busy, "a turn the agent starts on its own still shows as working");
        s.on_event(AgentEvent::TextDelta("Looking at the page.".into()), cx);
        s.on_event(AgentEvent::ToolCall { id: "t1".into(), name: "browser_click".into(), input: serde_json::json!({"ref": "e5"}) }, cx);
        assert_eq!(s.chat.streaming, None, "a tool call ends the reply being written");
        assert_eq!(s.chat.status.as_ref(), "Running browser_click");

        // The card waits for the user, and their answer goes to the tool.
        let (respond, mut answer) = futures::channel::oneshot::channel();
        s.on_event(ask("a1", respond), cx);
        assert_eq!(s.chat.status.as_ref(), "Waiting for your approval");
        let card = &s.chat.approvals[0];
        assert_eq!((card.kind, card.reason.as_str()), (router::kind::SEND, "This sends"));
        let id = card.id.clone();
        s.resolve(&id, Approval::Approve, cx);
        assert_eq!(answer.try_recv().unwrap(), Some(Approval::Approve));
        assert!(s.chat.approvals.is_empty());
        s.on_event(AgentEvent::ApprovalDecided { id: "a1".into(), name: "browser_click".into(), approval: Approval::Approve }, cx);
        s.on_event(result(true), cx);
        assert_eq!(s.chat.status.as_ref(), "Thinking…");

        // A request the tool gave up on leaves no card behind.
        let (respond, _answer) = futures::channel::oneshot::channel();
        s.on_event(ask("a2", respond), cx);
        assert_eq!(s.chat.approvals.len(), 1);
        s.on_event(AgentEvent::ApprovalWithdrawn { id: "a2".into() }, cx);
        assert!(s.chat.approvals.is_empty());
        s.on_event(result(false), cx);

        s.on_event(AgentEvent::TextDelta("Done.".into()), cx);
        s.on_event(AgentEvent::Done { stop_reason: "end_turn".into(), model: None, usage: serde_json::Value::Null }, cx);
        assert!(!s.chat.busy);
        assert_eq!(s.chat.streaming, None);
        let replies: Vec<_> = s.chat.items.iter().filter(|i| i.kind == ItemKind::Assistant).map(|i| i.text.as_str()).collect();
        assert_eq!(replies, ["Looking at the page.", "Done."]);
        use trace::Kind::*;
        assert_eq!(
            kinds(s, start),
            [ToolCall, ApprovalRequested, ApprovalDecision, ToolResult, ApprovalRequested, Info, Error, Assistant],
            "the audit trail has each step, and a failed tool as an error"
        );

        // An error ends the turn, and what it shows has secrets taken out.
        s.set_busy(true, "Thinking…", cx);
        s.on_event(AgentEvent::Error("Request failed. Password: NIGHTJAR-cloud".into()), cx);
        assert!(!s.chat.busy);
        let shown = &s.chat.items.last().unwrap().text;
        assert!(s.chat.items.last().unwrap().kind == ItemKind::Error && !shown.contains("NIGHTJAR"), "{shown}");
    });
}

#[gpui::test]
fn jev_is_asked_in_its_own_page_and_chats_stay_with_their_llm(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.save_jev_site("example.com", "ready", &Default::default(), &[]);
    let (shell, cx) = open(cx, store);
    let (jobs, sent) = async_channel::unbounded();
    let items = shell.update(cx, |s, _| {
        s.jev = jev_learning::JevState::new(jobs);
        s.home_keys.jev = true;
        s.chat.items.len()
    });
    // Naming a learned site in a chat no longer hands the message to Jev.
    shell.update(cx, |s, cx| s.submit("How much is it on example.com?".into(), cx));
    assert!(sent.try_recv().is_err());
    shell.update(cx, |s, cx| if s.sharing() { s.cancel_share(cx) });
    let chat_items = shell.read_with(cx, |s, _| s.chat.items.len());
    assert!(chat_items >= items);

    click(cx, "models-jev");
    cx.simulate_input("Which is warmest?");
    shell.update(cx, |s, cx| s.jev_answers.update(cx, |i, cx| i.set_text("red, blue, red", cx)));
    click(cx, "jev-ask");
    let jev_worker::Job::Ask { id, text, task, site, .. } = sent.try_recv().expect("sent to Jev") else { panic!("not a question") };
    assert_eq!((text.as_str(), task), ("Which is warmest?", JevTask::Decide(vec!["red".to_string(), "blue".into()])));
    assert!(site.is_none());
    assert!(shell.read_with(cx, |s, cx| !s.chat.busy && s.jev_input.read(cx).text().is_empty()), "the LLM chat stays free");
    shell.update(cx, |s, cx| {
        s.jev_event(jev_worker::Event::Answer { id, text: "red · 90%\nblue · 10%".into(), calls: 1, secs: 0.1, counts: Default::default() }, cx);
        assert!(s.jev.pending.is_none() && s.jev.exchanges[0].answered);
        assert_eq!(s.chat.items.len(), chat_items, "nothing lands in the chat");
    });
    bounds(cx, "jev-answer-0");

    // An example is asked as it stands, options and all.
    click(cx, "jev-example-1");
    let jev_worker::Job::Ask { task: JevTask::Decide(answers), .. } = sent.try_recv().expect("sent") else { panic!("not a decision") };
    assert_eq!(answers.len(), 3);
    shell.update(cx, |s, _| {
        s.jev.pending = None;
        s.jev.exchanges.truncate(1);
    });

    // One answer isn't a choice: the question stays and nothing is sent.
    shell.update(cx, |s, cx| {
        s.jev_answers.update(cx, |i, cx| i.set_text("red", cx));
        s.ask_jev_typed("Which?".into(), cx);
        assert_eq!(s.jev_input.read(cx).text(), "Which?");
        s.jev_answers.update(cx, |i, cx| i.set_text("", cx));
        s.ask_jev_typed("Write me a poem".into(), cx);
    });
    bounds(cx, "jev-stop");
    let jev_worker::Job::Ask { id, .. } = sent.try_recv().expect("sent") else { panic!("not a question") };
    shell.update(cx, |s, cx| s.jev_event(jev_worker::Event::CannotAnswer { id, reason: "too hard".into(), counts: Default::default() }, cx));
    click(cx, "jev-to-llm-1");
    assert!(shell.read_with(cx, |s, cx| s.tab == SidebarTab::Chat && s.input.read(cx).text() == "Write me a poem"));

    // Links it picked can be opened.
    click(cx, "models-jev");
    shell.update(cx, |s, cx| {
        assert!(s.ask_jev("The cheapest one", JevTask::Pick("https://example.com/a".into()), cx));
        let Ok(jev_worker::Job::Ask { id, .. }) = sent.try_recv() else { panic!("not sent") };
        let picks = vec![rail_browser::tools::Pick { name: "Red mug $4".into(), url: "https://example.com/mug".into(), sure: 80 }];
        s.jev_event(jev_worker::Event::Picks { id, picks, secs: 0.1, counts: Default::default() }, cx);
        assert!(!s.chat.busy && s.jev.exchanges[2].answered);
    });
    bounds(cx, "jev-open-2-0");

    // Reading the page waits for the chat's agent, and is stopped with it.
    shell.update(cx, |s, cx| {
        s.chat.busy = true;
        assert!(!s.ask_jev("Is it in stock?", JevTask::Find("https://example.com/a".into()), cx));
        s.chat.busy = false;
        assert!(s.ask_jev("Is it in stock?", JevTask::Find("https://example.com/a".into()), cx));
        assert!(s.chat.busy);
        s.stop_agent("Stopped.", cx);
        assert!(!s.chat.busy && s.jev.pending.is_none());
    });
}

#[gpui::test]
fn a_stopped_jev_worker_cannot_leave_a_chat_busy(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    shell.update(cx, |s, cx| {
        let (jobs, receiver) = async_channel::unbounded();
        drop(receiver);
        s.jev = jev_learning::JevState::new(jobs);
        assert!(!s.ask_jev("Is it cold?", JevTask::Decide(vec![]), cx));
        assert!(!s.chat.busy && s.jev.pending.is_none());
        assert!(s.jev.hint.as_ref().unwrap().contains("worker has stopped"));
    });
}

#[gpui::test]
fn alerts_bookmarks_and_learned_sites_have_their_places(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.add_focus("learning.test", "Learning");
    store.add_bookmark("https://saved.test/product", "My bookmark");
    let id = store.add_watch(&browsing::NewWatch {
        url: "https://shop.test/product".into(),
        label: "Watch price".into(),
        kind: "price".into(),
        when: "drops".into(),
        every_min: 60,
        ..Default::default()
    }).unwrap();
    assert_eq!(id, 1);
    let (shell, cx) = open(cx, store.clone());
    shell.update(cx, |s, cx| {
        s.sidebar.width = sidebar_width::MIN;
        s.input.update(cx, |input, cx| input.set_text("Keep this draft", cx));
        cx.notify();
    });
    let selected = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.tab);
    assert!(cx.debug_bounds("tab-workspace").is_none());
    assert!(bounds(cx, "tab-settings").right() <= px(sidebar_width::MIN));
    assert!(cx.debug_bounds("tab-focus").is_none(), "Focus is folded into Jev");
    click(cx, "tab-alerts");
    assert_eq!(selected(cx), SidebarTab::Watches);
    assert!(bounds(cx, "watch-remove-1").right() <= px(sidebar_width::MIN));
    assert!(cx.debug_bounds("focus-jev-learning.test").is_none());
    assert!(cx.debug_bounds("strict-reads").is_none());
    click(cx, "watch-pause-1");
    assert!(store.watches()[0].paused);
    click(cx, "watch-retry-1");
    assert!(!store.watches()[0].paused);
    click(cx, "tab-history");
    click(cx, "history-sub-bookmarks");
    click(cx, "icon:Remove bookmark");
    assert!(store.bookmarks().is_empty());
    click(cx, "tab-alerts");
    click(cx, "watch-remove-1");
    assert!(store.watches().is_empty());
    assert!(store.is_focused("learning.test"));

    click(cx, "tab-chat");
    click(cx, "models-jev");
    click(cx, "jev-sites");
    click(cx, "focus-view-learning.test");
    assert_eq!(shell.read_with(cx, |s, _| s.site_view.clone()).as_deref(), Some("learning.test"));
    click(cx, "site-view-back");
    click(cx, "models-permissions");
    assert_eq!(selected(cx), SidebarTab::Permissions);
    bounds(cx, "strict-reads");
    bounds(cx, "safety-focus-only");
    click(cx, "models-chat");
    assert_eq!(selected(cx), SidebarTab::Chat);
    assert_eq!(shell.read_with(cx, |s, cx| s.input.read(cx).text().to_string()), "Keep this draft");
}

#[gpui::test]
fn home_links_open_the_corresponding_sidebar_pages(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.add_focus("example.com", "Example");
    let (shell, cx) = open(cx, store);
    for (key, expected) in [
        ("site", SidebarTab::Jev),
        ("bookmarks", SidebarTab::History),
        ("focus", SidebarTab::Watches),
        ("chat", SidebarTab::Chat),
    ] {
        let cmd = home::parse_cmd(&serde_json::json!({"cmd":"show","tab":key,"site":"example.com"})).unwrap();
        shell.update(cx, |s, cx| {
            s.home_cmd(cmd, cx);
            assert_eq!(s.tab, expected);
            assert_eq!(s.site_view.as_deref(), (key == "site").then_some("example.com"));
        });
        redraw(cx);
    }
    click(cx, "tab-settings");
    click(cx, "settings-sub-credentials");
    bounds(cx, "login-add");
    click(cx, "settings-sub-preferences");
    bounds(cx, "desktop-recovery");
}

#[gpui::test]
fn studio_opens_from_sidebar_and_preserves_drafts(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    click(cx, "tab-studio");
    assert_eq!(shell.read_with(cx, |s, _| s.tab), SidebarTab::Studio);
    assert!(bounds(cx, "studio-record").right() <= px(sidebar_width::DEFAULT));
    assert!(bounds(cx, "garble-create").right() <= px(sidebar_width::DEFAULT));
    click(cx, "garble-new");
    assert!(bounds(cx, "garble-new").right() <= px(sidebar_width::DEFAULT));
    click(cx, "garble-new");
    click(cx, "studio-ask");
    assert_eq!(shell.read_with(cx, |s, _| s.tab), SidebarTab::Chat);
    assert!(shell.read_with(cx, |s, cx| s.input.read(cx).text().starts_with("Record a Studio")));
    shell.update(cx, |s, cx| s.input.update(cx, |i, cx| i.set_text("", cx)));
    click(cx, "tab-studio");
    click(cx, "studio-report");
    assert_eq!(shell.read_with(cx, |s, _| s.tab), SidebarTab::Chat);
    assert!(shell.read_with(cx, |s, cx| s.input.read(cx).text().contains("studio_report")));
    cx.simulate_keystrokes("t i d e s");
    assert!(shell.read_with(cx, |s, cx| s.input.read(cx).text().ends_with("Topic or links: tides")));
    shell.update(cx, |s, cx| s.input.update(cx, |i, cx| i.set_text("Existing draft", cx)));
    for action in ["studio-ask", "studio-report"] {
        click(cx, "tab-studio");
        click(cx, action);
        assert!(shell.read_with(cx, |s, cx| s.input.read(cx).text() == "Existing draft"));
    }
}

#[gpui::test]
fn permission_drawer_keeps_its_place_and_only_answers_the_visible_request(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    let (first, mut first_rx) = futures::channel::oneshot::channel();
    let (next, mut next_rx) = futures::channel::oneshot::channel();
    let (last, mut last_rx) = futures::channel::oneshot::channel();
    let ask = |id: &str, respond, image: bool| AgentEvent::ApprovalNeeded {
        id: id.into(), name: "browser_click".into(), description: "Send draft on example.test".into(),
        reason: "Review this request. ".repeat(120),
        image: image.then(|| router::ToolImage {
            mime: "image/png".into(),
            base64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".into(),
        }),
        kind: if image { router::kind::SEND } else { router::kind::ONCE }, respond,
    };
    let up = gpui::point(px(0.), px(-45.));
    shell.update(cx, |s, cx| {
        s.sidebar.width = sidebar_width::MIN;
        for i in 0..60 { s.push(ItemKind::Assistant, format!("Message {i}")); }
        s.on_event(AgentEvent::TurnStarted, cx);
    });
    redraw(cx);
    shell.update(cx, |s, cx| {
        s.conv_scroll.set_offset(up);
        s.on_event(ask("first", first, true), cx);
        s.on_event(ask("second", next, false), cx);
        s.on_event(ask("third", last, false), cx);
    });
    redraw(cx);
    let drawer = bounds(cx, "permission-drawer");
    assert!(drawer.size.height <= px(205.), "{drawer:?}");
    assert!(drawer.bottom() <= bounds(cx, "chat-composer").top() + px(1.));
    for selector in ["permission-deny", "permission-approve", "permission-thumbnail", "permission-always"] {
        let b = bounds(cx, selector);
        assert!(b.left() >= drawer.left() && b.right() <= drawer.right());
        assert!(b.top() >= drawer.top() && b.bottom() <= drawer.bottom());
    }
    assert_eq!(shell.read_with(cx, |s, _| s.conv_scroll.offset()), up);
    assert!(shell.read_with(cx, |s, _| s.access.details.max_offset().height > px(100.)));
    click(cx, "permission-thumbnail");
    assert!(bounds(cx, "evidence-close").left() > drawer.right());
    click(cx, "permission-approve");
    assert_eq!(first_rx.try_recv().unwrap(), None, "modal blocks the buttons underneath");
    click(cx, "evidence-close");
    assert_eq!(first_rx.try_recv().unwrap(), None);
    click(cx, "permission-thumbnail");
    shell.update(cx, |s,cx| s.on_event(AgentEvent::ApprovalWithdrawn { id: "first".into() }, cx));
    redraw(cx);
    assert!(first_rx.try_recv().is_err());
    assert!(shell.read_with(cx, |s,_| s.chat.approvals[0].persistent_label().is_none()));
    click(cx, "permission-deny");
    assert_eq!(next_rx.try_recv().unwrap(), Some(Approval::Deny));
    assert_eq!(last_rx.try_recv().unwrap(), None);
    assert_eq!(shell.read_with(cx, |s,_| s.chat.status.to_string()), "Waiting for your approval");
    click(cx, "permission-approve");
    assert_eq!(last_rx.try_recv().unwrap(), Some(Approval::Approve));
    assert!(shell.read_with(cx, |s,_| s.chat.approvals.is_empty()));
}

#[gpui::test]
fn share_decisions_stay_above_the_input_for_jev_and_model(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1200.), px(680.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |b, cx| b.test_tabs(2, cx));
    shell.update(cx, |s, cx| {
        s.sidebar.width = sidebar_width::MIN;
        for i in 0..60 { s.push(ItemKind::Assistant, format!("History {i}")); }
        s.scroll_to_bottom();
        cx.notify();
    });
    redraw(cx);
    let up = gpui::point(px(0.), px(-40.));
    {
        shell.update(cx, |s, cx| {
            s.input.update(cx, |i, cx| i.set_text("", cx));
            s.conv_scroll.set_offset(up);
            s.prepare_message(share::Request {
                text: "Explain this page. ".repeat(200),
                display: None, page: Some(s.chat.browser.read(cx).location().0),
            }, cx);
        });
        redraw(cx);
        let drawer = bounds(cx, "share-drawer");
        assert!(drawer.size.height <= px(195.), "{drawer:?}");
        assert!(drawer.bottom() <= bounds(cx, "chat-composer").top() + px(1.));
        for id in ["share-stop", "share-send"] {
            let b = bounds(cx, id);
            assert!(b.left() >= drawer.left() && b.right() <= drawer.right());
            assert!(b.top() >= drawer.top() && b.bottom() <= drawer.bottom());
        }
        assert!(shell.read_with(cx, |s, _| s.share_scroll.max_offset().height > px(100.)));
        assert_eq!(shell.read_with(cx, |s, _| s.conv_scroll.offset()), up);
        click(cx, "share-stop");
        assert!(shell.read_with(cx, |s, cx| !s.sharing() && s.input.read(cx).text() == "Explain this page. ".repeat(200)));
    }
    // A change of page while this drawer is visible still invalidates the decision.
    shell.update(cx, |s, cx| {
        s.input.update(cx, |i, cx| i.set_text("", cx));
        s.prepare_message(share::Request {
            text: "Request".into(), display: Some("Original".into()),
            page: Some("https://example.test/previous".into()),
        }, cx);
    });
    click(cx, "share-send");
    assert!(shell.read_with(cx, |s, cx| !s.sharing() && !s.chat.busy && s.input.read(cx).text() == "Original"));
}

/// The agent and model a chat runs with, and what its tab says.
fn model_of(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (chats::ChatId, BackendKind, String, String) {
    shell.read_with(cx, |s, _| {
        let (id, settings) = (s.chat.chat_id, &s.chat.settings);
        let tab = s.chat_model(&s.chats.get(id).unwrap()).unwrap().to_string();
        (id, settings.backend, settings.model(settings.backend).to_string(), tab)
    })
}

#[gpui::test]
fn each_chat_keeps_its_own_agent_and_model(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    // An empty chat takes the model without a note about switching.
    cx.update(|window, cx| shell.update(cx, |s, cx| {
        let id = s.create_chat();
        s.switch_chat(id, cx);
        s.new_chat_with(BackendKind::ClaudeCode, "sonnet".into(), window, cx);
        assert_eq!(s.chat.chat_id, id);
        assert!(s.chat.items.iter().all(|i| !i.text.contains("Switched")));
        s.push(ItemKind::User, "Plan a trip".into());
    }));
    let first = model_of(&shell, cx);
    assert_eq!((first.1, first.2.as_str()), (BackendKind::ClaudeCode, "sonnet"));
    assert!(first.3.starts_with("Claude Code · Sonnet"), "{}", first.3);

    // The arrow beside + New offers models for another chat.
    click(cx, "chat-new-with");
    assert!(shell.read_with(cx, |s, _| s.model_menu.open && s.model_menu.new_chat));
    cx.update(|window, cx| shell.update(cx, |s, cx| s.new_chat_with(BackendKind::Codex, String::new(), window, cx)));
    let second = model_of(&shell, cx);
    assert_ne!(first.0, second.0);
    assert_eq!((second.1, second.3.as_str()), (BackendKind::Codex, "Codex · Default"));
    assert_eq!(placeholder(&shell, cx), "Ask Codex to do something…");
    shell.update(cx, |s, _| s.push(ItemKind::User, "Fix a bug".into()));

    // Idle chats change over with their own model, both ways.
    shell.update(cx, |s, cx| s.switch_chat(first.0, cx));
    assert_eq!(model_of(&shell, cx), first);
    assert_eq!(placeholder(&shell, cx), "Ask Claude to do something…");
    // Changing this one leaves the other alone.
    shell.update(cx, |s, cx| s.select_model(BackendKind::ClaudeCode, "haiku".into(), cx));
    shell.update(cx, |s, cx| s.switch_chat(second.0, cx));
    assert_eq!(model_of(&shell, cx), second);

    // A chat left working runs beside one with another model.
    cx.update(|window, cx| shell.update(cx, |s, cx| {
        s.set_busy(true, "Working", cx);
        s.switch_from_strip(first.0, window, cx);
        assert_eq!((s.chat.settings.backend, s.chat.settings.claude_model.as_str()), (BackendKind::ClaudeCode, "haiku"));
        assert!(s.background[&second.0].busy);
        assert_eq!(s.background[&second.0].settings.backend, BackendKind::Codex);
        s.route_event(second.0, AgentEvent::Done { stop_reason: "end_turn".into(), model: None, usage: serde_json::Value::Null }, cx);
        s.switch_chat(second.0, cx);
        s.prepare_exit(cx);
    }));

    // Opened again, both still have theirs.
    let (again, cx) = cx.add_window_view(|window, cx| {
        Shell::new(Err("not started in tests".into()), Arc::new(Browsing::in_memory()), window, cx)
    });
    cx.run_until_parked();
    again.update(cx, |s, cx| s.switch_chat(first.0, cx));
    assert_eq!(model_of(&again, cx).2, "haiku");
    again.update(cx, |s, cx| s.switch_chat(second.0, cx));
    assert_eq!(model_of(&again, cx), second);
    again.update(cx, |s, cx| s.switch_backend(BackendKind::ClaudeCode, cx));
}

#[test]
fn older_chats_keep_the_agent_that_knows_them() {
    let chats = chats::Chats::in_memory();
    let (codex, fresh) = (chats.create(), chats.create());
    chats.set_resume(codex, "codex", Some(&serde_json::json!({"codex_thread": "t"})));
    let settings = Settings { claude_model: "sonnet".into(), codex_model: "a-model".into(), ..Default::default() };
    backends::adopt_models(&chats, &settings);
    let used = |id| {
        let s = backends::settings_for(&chats, id, settings.clone());
        (s.backend, s.model(s.backend).to_string())
    };
    assert_eq!(used(codex), (BackendKind::Codex, "a-model".into()));
    assert_eq!(used(fresh), (BackendKind::ClaudeCode, "sonnet".into()));
    // Once chosen, later defaults don't change it.
    backends::adopt_models(&chats, &Settings { claude_model: "haiku".into(), ..Default::default() });
    assert_eq!(used(fresh).1, "sonnet");
}

#[gpui::test]
fn popped_out_chats_sit_side_by_side_and_can_be_resized(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    let ids = shell.update(cx, |s, cx| {
        for c in s.chats.open_chats() {
            s.chats.set_open(c.id, false);
        }
        let ids: Vec<_> = (0..3).map(|_| s.chats.create()).collect();
        for id in &ids {
            s.switch_chat(*id, cx);
            s.push(ItemKind::User, format!("Hello from {id}"));
        }
        ids
    });
    let column = |id| -> &'static str { Box::leak(format!("board-chat-{id}").into_boxed_str()) };
    let (a, b, c) = (column(ids[0]), column(ids[1]), column(ids[2]));
    click(cx, "pop-out");
    assert!(shell.read_with(cx, |s, _| s.board_open()));
    redraw(cx);
    let (first, second, third) = (bounds(cx, a), bounds(cx, b), bounds(cx, c));
    assert!(first.right() < second.left() && second.right() < third.left());
    assert!((first.size.width - third.size.width).abs() < px(2.), "equal to start with");

    // Dragging an edge changes the two chats beside it and no others.
    let left = gpui::MouseButton::Left;
    let edge = bounds(cx, "board-edge-1").center();
    let to = edge + gpui::point(px(60.), px(0.));
    cx.simulate_mouse_down(edge, left, Modifiers::none());
    cx.simulate_mouse_move(edge + gpui::point(px(10.), px(0.)), left, Modifiers::none());
    cx.simulate_mouse_move(to, left, Modifiers::none());
    cx.simulate_mouse_move(to, left, Modifiers::none());
    cx.simulate_mouse_up(to, left, Modifiers::none());
    redraw(cx);
    let moved = bounds(cx, a).size.width - first.size.width;
    assert!(moved > px(20.), "{moved:?}");
    assert!((bounds(cx, c).size.width - third.size.width).abs() < px(2.));

    // A click writes in that chat; every column stays where it was.
    let before = bounds(cx, b);
    click(cx, b);
    assert_eq!(shell.read_with(cx, |s, _| (s.chat.chat_id, s.board_open())), (ids[1], true));
    redraw(cx);
    assert!((bounds(cx, b).left() - before.left()).abs() < px(2.));
    cx.simulate_input("typed here");
    assert_eq!(shell.read_with(cx, |s, cx| s.input.read(cx).text().to_string()), "typed here");

    // A working chat is left running, and its column keeps up.
    shell.update(cx, |s, cx| s.set_busy(true, "Working", cx));
    click(cx, a);
    shell.update(cx, |s, cx| {
        assert!(s.board_open() && s.chat.chat_id == ids[0]);
        assert!(s.chat.browser.read(cx).sidebar_tab_shown(), "the board moved to the new chat's pages");
        assert!(s.background[&ids[1]].busy);
        assert!(!s.background[&ids[1]].browser.read(cx).sidebar_tab_shown());
        s.route_event(ids[1], AgentEvent::TextDelta("Halfway there".into()), cx);
        assert!(s.background[&ids[1]].items.iter().any(|i| i.text.contains("Halfway")));
    });
    redraw(cx);
    click(cx, b);
    assert_eq!(shell.read_with(cx, |s, cx| (s.chat.chat_id, s.input.read(cx).text().to_string())), (ids[1], "typed here".into()));
}

#[gpui::test]
fn with_too_many_tabs_the_current_one_and_new_tab_stay_in_view(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1400.), px(900.)));
    let browser = shell.read_with(cx, |s, _| s.chat.browser.clone());
    browser.update(cx, |pane, cx| pane.test_tabs(40, cx));
    for (forward, tab) in [(false, "browser-tab-39"), (true, "browser-tab-0")] {
        browser.update(cx, |pane, cx| pane.cycle_tab(forward, cx));
        redraw(cx);
        redraw(cx);
        let (tab, new) = (bounds(cx, tab), bounds(cx, "icon:New tab"));
        assert!(tab.left() >= px(420.) && tab.right() <= new.left(), "{tab:?} {new:?}");
        assert!(new.right() <= px(1400.));
    }
}

#[gpui::test]
fn activity_is_on_by_default_and_the_users_alone(cx: &mut TestAppContext) {
    use crate::activity::{Tally, Who};
    let _serial = serial();
    let path = Browsing::default_path().with_file_name("activity.sqlite3");
    let _ = std::fs::remove_file(&path);
    let store = Arc::new(Browsing::in_memory());
    store.record_visit(1, "https://earlier.test/", "Earlier", false);
    let (shell, cx) = open(cx, store.clone());
    cx.simulate_resize(size(px(1100.), px(1400.)));
    let count = |cx: &mut VisualTestContext, site: &str| {
        shell.update(cx, |s, _| s.activity.store.count(site, Who::You, Tally { millis: 1_200_000, pages: 2, blocked: 1 }))
    };
    let says = |cx: &mut VisualTestContext, words: &str| shell.read_with(cx, |s, _| s.activity_text().contains(words));
    count(cx, "activity-only.test");
    click(cx, "tab-history");
    click(cx, "history-sub-activity");
    assert!(says(cx, "on=true") && says(cx, "You opened 3 pages on 2 sites"), "counting starts on, with history's pages");

    // No tool offers it or returns it.
    let registry = shell.update(cx, |s, _| {
        let mut registry = Registry::new();
        s.register_normal_tools(&mut registry);
        registry
    });
    let definitions = serde_json::to_string(&registry.definitions(false)).unwrap();
    assert!(!definitions.contains("activity-only") && !definitions.contains("activity.sqlite3"));
    let history = futures::executor::block_on(registry.get("browser_history").unwrap().call(serde_json::json!({}))).unwrap();
    assert!(!history.content.contains("activity-only"));
    assert!(router::instance::private_database(&path));

    // A site can be left out from its own row.
    for id in ["activity-1", "activity-30", "activity-90", "activity-7", "activity-time", "activity-pages"] {
        click(cx, id);
    }
    click(cx, "activity-site-0");
    click(cx, "activity-never");
    count(cx, "activity-only.test");
    shell.update(cx, |s, cx| s.set_activity_range(crate::activity::Range::Week, cx));
    assert!(!says(cx, "activity-only.test"));

    // Settings: count it again, turn everything off, erase.
    shell.update(cx, |s, cx| {
        s.show_settings(SettingsSub::Preferences, cx);
        cx.notify();
    });
    cx.run_until_parked();
    shell.update(cx, |s, _| assert_eq!(s.activity.store.never(), ["activity-only.test"]));
    cx.simulate_resize(size(px(1100.), px(3000.)));
    cx.run_until_parked();
    click(cx, "activity-again-0");
    click(cx, "activity-toggle");
    count(cx, "while-off.test");
    shell.update(cx, |s, cx| s.set_activity_range(crate::activity::Range::Week, cx));
    assert!(says(cx, "on=false") && !says(cx, "while-off.test") && says(cx, "earlier.test"), "off keeps what was counted");
    click(cx, "activity-toggle");
    click(cx, "activity-erase");
    click(cx, "activity-erase-confirm");
    assert!(says(cx, "on=true []"));

    // Clearing history clears this too.
    count(cx, "again.test");
    click(cx, "tab-history");
    click(cx, "history-sub-visits");
    click(cx, "history-clear");
    click(cx, "history-confirm");
    assert!(says(cx, "on=true []"));
    assert!(shell.read_with(cx, |s, _| s.activity.store.rows(chrono::NaiveDate::MIN).is_empty()));
}

#[gpui::test]
fn the_user_decides_whether_agents_ask_jev(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1100.), px(1400.)));
    shell.update(cx, |s, cx| {
        s.tab = SidebarTab::Jev;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.agents_ask_jev()), "on until the user says no");
    click(cx, "jev-agents");
    assert!(!shell.read_with(cx, |s, _| s.agents_ask_jev()) && !preferences::agents_ask_jev());
    assert!(!shell.read_with(cx, |s, _| s.agents_can_ask_jev()));
    click(cx, "jev-agents");
    assert!(shell.read_with(cx, |s, _| s.agents_ask_jev()) && preferences::agents_ask_jev());
}

#[gpui::test]
fn jevs_card_is_its_own_and_never_offers_always(cx: &mut TestAppContext) {
    let _serial = serial();
    let (shell, cx) = open(cx, Arc::new(Browsing::in_memory()));
    cx.simulate_resize(size(px(1100.), px(900.)));
    for (button, answer) in [("permission-deny", Approval::Deny), ("permission-approve", Approval::Approve)] {
        let (respond, mut rx) = futures::channel::oneshot::channel();
        shell.update(cx, |s, cx| {
            s.on_event(AgentEvent::TurnStarted, cx);
            s.on_event(AgentEvent::ApprovalNeeded {
                id: button.into(), name: "jev_ask".into(), description: "mail.example · your mail".into(),
                reason: "Jev runs on TypeSafe's servers".into(), image: None, kind: router::kind::JEV, respond,
            }, cx);
        });
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.chat.approvals[0].is_jev() && s.chat.approvals[0].persistent_label().is_none()));
        assert!(cx.debug_bounds("permission-always").is_none());
        click(cx, button);
        assert_eq!(rx.try_recv().unwrap(), Some(answer));
    }
}

#[gpui::test]
fn popped_out_long_cron_shows_a_list_and_the_chosen_page(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    for n in 1..=2 {
        store.add_watch(&browsing::NewWatch {
            url: format!("https://shop.test/{n}"), label: format!("Thing {n}"), kind: "price".into(), when: "drops".into(),
            every_min: 60, ..Default::default()
        }).unwrap();
    }
    let (shell, cx) = open(cx, store.clone());
    cx.simulate_resize(size(px(1400.), px(900.)));
    click(cx, "tab-alerts");
    // Not by bounds: the test window keeps those of elements that are gone.
    let full = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.full_screen());
    assert!(!full(cx), "one column in the sidebar");
    shell.update(cx, |s, cx| s.set_popped_out(true, cx));
    cx.run_until_parked();
    let (list, detail) = (bounds(cx, "watches-list"), bounds(cx, "watches-detail"));
    assert!(list.left() <= px(1.) && detail.right() >= px(1399.), "{list:?} {detail:?}");
    assert!((list.right() - detail.left()).abs() <= px(1.));
    // The first is open until another is chosen.
    bounds(cx, "watch-pause-1");
    click(cx, "watch-line-2");
    click(cx, "watch-every-360");
    click(cx, "watch-pause-2");
    let watches = store.watches();
    assert_eq!((watches[0].every_min, watches[1].every_min), (60, 360));
    assert!(!watches[0].paused && watches[1].paused);
    click(cx, "watch-remove-2");
    bounds(cx, "watch-pause-1");
    // Too narrow for two panes, and back in the sidebar: one column.
    cx.simulate_resize(size(px(800.), px(900.)));
    cx.run_until_parked();
    assert!(!full(cx));
    cx.simulate_resize(size(px(1400.), px(900.)));
    cx.run_until_parked();
    assert!(full(cx));
    shell.update(cx, |s, cx| s.set_popped_out(false, cx));
    cx.run_until_parked();
    assert!(!full(cx));
    bounds(cx, "watch-remove-1");
}

#[gpui::test]
fn popped_out_pages_fill_the_window(cx: &mut TestAppContext) {
    let _serial = serial();
    let store = Arc::new(Browsing::in_memory());
    store.record_visit(1, "https://one.test/a", "First page", false);
    store.record_visit(2, "https://two.test/b", "Second page", false);
    store.add_bookmark("https://one.test/a", "First page");
    let (shell, cx) = open(cx, store.clone());
    cx.simulate_resize(size(px(1400.), px(900.)));
    shell.update(cx, |s, cx| s.set_popped_out(true, cx));
    let fills = |cx: &mut VisualTestContext, left: &'static str, right: &'static str| {
        let (left, right) = (bounds(cx, left), bounds(cx, right));
        assert!(left.left() <= px(1.) && right.right() >= px(1399.), "{left:?} {right:?}");
    };
    click(cx, "tab-history");
    fills(cx, "full-menu", "visits-detail");
    // A click opens a visit out beside the list, without leaving the page.
    let older = store.history(&browsing::HistoryQuery { limit: 10, ..Default::default() }).last().unwrap().clone();
    shell.update(cx, |s, _| assert_eq!(s.picked.visit, None));
    let at = bounds(cx, Box::leak(format!("visit-{}", older.id).into_boxed_str())).center();
    cx.simulate_click(at, gpui::Modifiers::default());
    assert_eq!(shell.read_with(cx, |s, _| s.picked.visit), Some(older.id));
    let marked = store.is_bookmarked(&older.url);
    click(cx, "visit-bookmark");
    assert_eq!(store.is_bookmarked(&older.url), !marked);
    for sub in ["history-sub-activity", "history-sub-bookmarks", "history-sub-trace", "history-sub-changes", "history-sub-ads"] {
        click(cx, sub);
        fills(cx, "full-menu", "full-page");
    }
    assert!(shell.read_with(cx, |s, _| s.history_sub == HistorySub::AdProfile && s.sidebar.popped_out));
    click(cx, "history-sub-trace");
    fills(cx, "full-menu", "trace-detail");
    click(cx, "tab-settings");
    for sub in ["settings-sub-models", "settings-sub-credentials", "settings-sub-preferences", "settings-sub-explained"] {
        click(cx, sub);
        fills(cx, "full-menu", "full-page");
    }
    click(cx, "tab-studio");
    fills(cx, "studio-list", "studio-detail");
    store.add_focus("one.test", "One");
    store.add_focus("two.test", "Two");
    click(cx, "tab-chat");
    click(cx, "models-jev");
    fills(cx, "jev-list", "jev-detail");
    click(cx, "jev-sites");
    fills(cx, "learned-list", "learned-detail");
    click(cx, "focus-pick-two.test");
    assert_eq!(shell.read_with(cx, |s, _| s.site_view.clone()).as_deref(), Some("two.test"));
    click(cx, "focus-remove-two.test");
    assert_eq!(shell.read_with(cx, |s, _| s.site_view.clone()), None);
    click(cx, "jev-ask-page");
    bounds(cx, "jev-ask");
    click(cx, "models-permissions");
    fills(cx, "model-permissions", "model-permissions");
    // However many chats are open, they reach both edges.
    click(cx, "models-chat");
    let open = shell.read_with(cx, |s, _| s.chats.open_chats());
    let column = |c: &chats::Chat| -> &'static str { Box::leak(format!("board-chat-{}", c.id).into_boxed_str()) };
    fills(cx, column(&open[0]), column(open.last().unwrap()));
}
