//! The center pane: an embedded Chromium page with a toolbar.
//!
//! Chromium renders off-screen; each new frame becomes a GPUI image painted
//! in the page area. Mouse, wheel and keyboard input on the page are
//! forwarded to Chromium. One pump loop drives CEF from the main thread.

mod sidebar_tab;
mod printing;
mod file_drop;
mod ime;
pub(crate) mod session;
mod split;

use crate::text_input::{Changed, Submit, TextInput};
use crate::theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, Corners, CursorStyle, Entity, FocusHandle, Focusable, KeyDownEvent,
    KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, ScrollDelta,
    ScrollWheelEvent, SharedString, Subscription, Task, Window, canvas, div, img, point, prelude::*, px, rgb, size,
};
use browsing::{Browsing, site_of};
use gpui::EventEmitter;
use rail_browser::bridge::Rect;
use rail_browser::bridge::{TabInfo, TabOp};
use rail_browser::{
    ContextMenuInfo, Cursor, DialogInfo, EditCommand, KeyInput, Modifiers, NavAction, Request, Visibility, WebView,
    normalize_address, zoom_factor, zoom_level_for,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The app's home page (homepage roadmap H1), on launch and in new tabs.
const HOME: &str = rail_browser::app_pages::HOME_URL;
/// Reader views are `data:` pages starting with this.
const READER_PREFIX: &str = "data:text/html;charset=utf-8;base64,";
/// How long the agent's highlight box stays on screen.
const HIGHLIGHT_FOR: Duration = Duration::from_millis(1600);
/// How often CEF gets to run. 8 ms keeps input and video smooth.
const PUMP_INTERVAL: Duration = Duration::from_millis(8);
/// Wheel "lines" to pixels. Chromium scrolls about this far per notch.
const PIXELS_PER_LINE: f32 = 40.0;
/// How soon a zoom level Chromium didn't take is applied again.
const ZOOM_RETRY: Duration = Duration::from_millis(250);
/// How often a tab that's making sound is checked for whether it stopped.
const AUDIO_CHECK: Duration = Duration::from_millis(1200);
/// A context menu Chromium asks for this soon after the user's own right
/// click is the user's; any other (the agent's CDP right click, a script)
/// is dismissed so no menu sits over the page the agent is driving.
const USER_MENU_WINDOW: Duration = Duration::from_millis(1500);
const MENU_WIDTH: f32 = 230.0;
const MENU_ITEM_HEIGHT: f32 = 26.0;
const MENU_SEPARATOR_HEIGHT: f32 = 9.0;
/// Read or change HTML media playback on this tab and its same-origin frames.
const MEDIA_JS: &str = r#"(async action => {
  const media = [];
  function scan(doc, depth) {
    media.push(...doc.querySelectorAll('audio, video'));
    if (depth < 3) for (const frame of doc.querySelectorAll('iframe')) {
      try { if (frame.contentDocument) scan(frame.contentDocument, depth + 1); } catch {}
    }
  }
  scan(document, 0);
  const playing = media.filter(m => !m.paused && !m.ended);
  if (action === 'toggle') {
    const key = Symbol.for('agent-unibrow.paused-players');
    if (playing.length) {
      window[key] = new WeakSet(playing);
      playing.forEach(m => m.pause());
    } else {
      const resume = media.filter(m => window[key]?.has(m));
      const first = media.find(m => m.controls) || media[0];
      if (resume.length) await Promise.all(resume.map(m => m.play()));
      else if (first) await first.play();
    }
  }
  return { available: media.length > 0, playing: playing.length > 0,
    audible: playing.some(m => !m.muted && m.volume > 0 && m.readyState > 2) };
})"#;

/// Logs pane events (zoom, favicons, sound, menus) for test instances.
fn debug(msg: impl FnOnce() -> String) {
    if std::env::var_os("UNIBROW_DEBUG_PANE").is_some() {
        eprintln!("pane: {}", msg());
    }
}

/// What a session's per-site zoom is keyed by: the site, or the scheme for
/// pages without one (reader pages, files).
fn zoom_key(url: &str) -> String {
    site_of(url).unwrap_or_else(|| url.split(':').next().unwrap_or("").to_string())
}

/// Page area geometry measured during layout, read by the pump loop.
#[derive(Clone, Copy, Default, PartialEq)]
struct Geometry {
    bounds: Option<Bounds<Pixels>>,
    scale: f32,
}

/// What the toolbar shows, so a change can trigger a re-render.
#[derive(Clone, Default, PartialEq)]
struct Chrome {
    url: String,
    title: String,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    cursor: Cursor,
    load_error: Option<String>,
    dialog: Option<DialogInfo>,
    /// The renderer died (why) or hung; the page area shows an overlay.
    crashed: Option<String>,
    unresponsive: bool,
    auth: Option<rail_browser::AuthRequest>,
    permission: Option<rail_browser::permissions::PermissionPrompt>,
    /// The page is this tab's reader view of this address.
    reader_of: Option<String>,
    /// An element of the page (a video) is fullscreen.
    fullscreen: bool,
}

impl Chrome {
    /// The address to show: the article's own for a reader view.
    /// What the address bar shows: the article's address in reader view,
    /// and nothing on the home page (like a new tab in Chrome).
    fn shown_url(&self) -> String {
        if rail_browser::app_pages::route(&self.url).is_some_and(|(host, _)| host == "home") {
            return String::new();
        }
        self.reader_of.clone().unwrap_or_else(|| self.url.clone())
    }
}

/// History or focus changed (a visit was recorded, focus toggled).
pub struct BrowsingChanged;

/// A page's video went fullscreen or came back: the shell hides or shows
/// everything around the page.
pub struct FullscreenChanged;

/// The user wants the agent to stop: the Stop button, or they started
/// using the page themselves while the agent was driving it.
pub enum AgentControl {
    Stop,
    TookOver,
    /// After taking over: hand the page back to the agent.
    Continue,
    /// After taking over: the user keeps the page; put the bar away.
    KeepControl,
}

/// Who has the page right now, for the bar above the tabs. One place says
/// it in both directions: the agent working, the agent waiting for the
/// user, and the user having taken the page from the agent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Control {
    /// The agent is working. `show` is its tab, when that isn't the one
    /// on screen.
    Agent { place: String, step: String, show: Option<usize> },
    /// The agent asked the user to do something and is waiting.
    YourTurn { message: String },
    /// The user took the page; the agent has stopped.
    You,
}

impl Control {
    /// Who has control, in two or three words.
    pub(crate) fn who(&self) -> &'static str {
        match self {
            Control::Agent { .. } => "Agent has control",
            Control::YourTurn { .. } => "Your turn",
            Control::You => "You have control",
        }
    }

    /// What is going on, and what the user does to pass control on.
    pub(crate) fn lines(&self) -> (String, &'static str) {
        match self {
            Control::Agent { place, step, .. } => (
                if step.is_empty() { place.clone() } else { format!("{place} · {step}") },
                "Take over to use the page yourself. Stop ends the agent's turn.",
            ),
            Control::YourTurn { message } => {
                (message.clone(), "The agent is waiting. Do this on the page, then press Done to hand it back.")
            }
            Control::You => (
                "The agent stopped when you took over the page.".into(),
                "Press Continue to hand the page back to the agent where it is now.",
            ),
        }
    }
}

/// The sidebar tab's × was clicked: the shell puts the sidebar back
/// beside the page.
pub struct DockSidebar;

/// The agent asked the user to do something on the page (browser_handoff).
struct Handoff {
    message: String,
    reply: Option<rail_browser::bridge::Reply<bool>>,
}

/// A hidden page the agent reads without touching the user's tabs.
struct BgPage {
    id: u32,
    view: WebView,
    opened: Instant,
}

/// Most background pages open at once.
const MAX_BG_PAGES: usize = 8;
/// A background page left open this long (a tool that died) is closed.
const BG_PAGE_MAX_AGE: Duration = Duration::from_secs(300);
/// Background pages lay out like a desktop window, whatever the pane size.
const BG_PAGE_SIZE: (i32, i32) = (1280, 900);
/// How long a tab the agent looked at by id stays live off screen.
const PEEK_FOR: Duration = Duration::from_secs(20);

/// A verification code on screen, and what happened to it.
struct CodeShown {
    card: rail_browser::bridge::CodeCard,
    shown: Instant,
    /// "Copied", "Filled in", "No code field found"…
    status: Option<String>,
}

/// The longest a code stays on screen.
const CODE_CARD_FOR: Duration = Duration::from_secs(10 * 60);

/// Fills a page's verification-code field: one field, or a row of
/// one-digit boxes. Values are set the way typing would (input and change
/// events) so the page's own scripts see them.
const FILL_CODE_JS: &str = r#"(function (code) {
  const vis = e => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const skip = ['hidden', 'password', 'submit', 'button', 'checkbox', 'radio', 'file', 'email'];
  const inputs = Array.from(document.querySelectorAll('input')).filter(i => vis(i) && !skip.includes(i.type) && !i.disabled);
  const set = (el, v) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, v);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const boxes = inputs.filter(i => i.maxLength === 1);
  if (boxes.length >= code.length) {
    code.split('').forEach((c, k) => { boxes[k].focus(); set(boxes[k], c); });
    return 'boxes';
  }
  const hint = i => [i.autocomplete, i.name, i.id, i.placeholder, i.getAttribute('aria-label')].join(' ');
  const field = inputs.find(i => /one-time-code/i.test(i.autocomplete))
    || inputs.find(i => /otp|code|verif|passcode|pin|token/i.test(hint(i)))
    || (document.activeElement && document.activeElement.tagName === 'INPUT' ? document.activeElement : null);
  if (!field) return 'none';
  field.focus();
  set(field, code);
  return 'field';
})"#;

/// One open tab: its own Chromium page and toolbar state.
struct Tab {
    id: u32,
    view: WebView,
    /// A popup window (`window.open`) and the tab whose page opened it.
    opener: Option<u32>,
    chrome: Chrome,
    favicon: Option<Arc<RenderImage>>,
    favicon_seq: u64,
    /// Chromium zoom level (0 = 100%).
    zoom: f64,
    /// The level last applied to Chromium, and when.
    zoom_asked: Option<(f64, Instant)>,
    audio: Audio,
    /// The reader view this tab last opened.
    reader: Option<Reader>,
    /// The page the tab opened on is in history (later ones are recorded
    /// as the address changes).
    recorded: bool,
    /// The page at the current address has finished loading. Leaving one
    /// that hasn't is a redirect, which history folds into the visit.
    loaded: bool,
    /// The tab's last frame, while it's on screen.
    image: Option<Arc<RenderImage>>,
    last_seq: u64,
    /// It has painted since it last finished loading. Until it has, the
    /// app's own pages show the app's background instead of the frame:
    /// Chromium paints a white page first (H1.1).
    painted: bool,
    /// The size it's laid out at (w, h, scale %).
    applied: (i32, i32, u32),
}

/// A tab's sound indicator.
#[derive(Default)]
struct Audio {
    available: bool,
    playing: bool,
    audible: bool,
    muted: bool,
    checking: bool,
    last_check: Option<Instant>,
}

struct Reader {
    data_url: String,
    source: String,
}

/// The tab the agent's browser tools act on, when it isn't simply the
/// active tab (roadmap 3.1).
#[derive(Clone, Copy, Debug, PartialEq)]
struct AgentTab {
    id: u32,
    /// The agent chose it (a background tab it opened or picked), so it
    /// stays the agent's tab after the turn. Otherwise it's the tab the
    /// agent started the turn in, kept for the turn so the user can switch
    /// away and keep browsing while the agent finishes there.
    chosen: bool,
}

/// How long Back or Forward must be held to show the tab's history.
const LONG_PRESS: Duration = Duration::from_millis(450);
/// Most entries in the Back/Forward history list.
const NAV_MENU_ITEMS: usize = 15;
const NAV_MENU_WIDTH: f32 = 320.0;

/// The tab's history under Back or Forward (right click or long press, 3.3).
struct NavMenu {
    back: bool,
    tab_id: u32,
    /// (history index, label), nearest first.
    items: Vec<(usize, String)>,
}

/// The app's context menu, open over a tab's page.
struct OpenMenu {
    tab_id: u32,
    info: ContextMenuInfo,
    /// Where it opens, in page-area pixels.
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuCmd {
    Back,
    Forward,
    Reload,
    OpenLink,
    CopyLink,
    OpenImage,
    CopyImage,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Print,
    SavePdf,
    SaveScreenshot,
    PinToHome,
    ViewSource,
    /// Replace the misspelled word with suggestion n.
    Replace(u8),
    AddToDictionary,
}

/// Most spelling suggestions shown.
const MAX_SUGGESTIONS: usize = 5;

/// The context menu for what was right-clicked: `None` is a separator.
fn menu_entries(info: &ContextMenuInfo, chrome: &Chrome) -> Vec<Option<(SharedString, bool, MenuCmd)>> {
    let mut out: Vec<Option<(SharedString, bool, MenuCmd)>> = Vec::new();
    if info.editable && !info.misspelled_word.is_empty() {
        if info.suggestions.is_empty() {
            out.push(Some(("No spelling suggestions".into(), false, MenuCmd::Replace(0))));
        }
        for (i, s) in info.suggestions.iter().take(MAX_SUGGESTIONS).enumerate() {
            out.push(Some((s.clone().into(), true, MenuCmd::Replace(i as u8))));
        }
        out.push(Some(("Add to dictionary".into(), true, MenuCmd::AddToDictionary)));
        out.push(None);
    }
    let mut out = MenuList(out);
    if !info.link_url.is_empty() {
        out.push(Some(("Open link in new tab", true, MenuCmd::OpenLink)));
        out.push(Some(("Copy link address", true, MenuCmd::CopyLink)));
        out.push(None);
    }
    if !info.image_url.is_empty() {
        out.push(Some(("Open image in new tab", true, MenuCmd::OpenImage)));
        out.push(Some(("Copy image address", true, MenuCmd::CopyImage)));
        out.push(None);
    }
    let has_selection = !info.selection.trim().is_empty();
    if info.editable {
        out.push(Some(("Cut", info.can_cut || has_selection, MenuCmd::Cut)));
        out.push(Some(("Copy", info.can_copy || has_selection, MenuCmd::Copy)));
        out.push(Some(("Paste", info.can_paste, MenuCmd::Paste)));
        out.push(Some(("Select all", info.can_select_all, MenuCmd::SelectAll)));
        out.push(None);
    } else if has_selection {
        out.push(Some(("Copy", true, MenuCmd::Copy)));
        out.push(None);
    }
    out.push(Some(("Back", chrome.can_go_back, MenuCmd::Back)));
    out.push(Some(("Forward", chrome.can_go_forward, MenuCmd::Forward)));
    out.push(Some(("Reload", true, MenuCmd::Reload)));
    out.push(None);
    if !info.editable {
        out.push(Some(("Select all", true, MenuCmd::SelectAll)));
    }
    out.push(Some(("Print…", true, MenuCmd::Print)));
    out.push(Some(("Save page as PDF", true, MenuCmd::SavePdf)));
    out.push(Some(("Save screenshot", true, MenuCmd::SaveScreenshot)));
    let is_web = chrome.url.starts_with("http://") || chrome.url.starts_with("https://");
    if is_web {
        out.push(Some(("Pin page to home", true, MenuCmd::PinToHome)));
    }
    out.push(Some(("View page source", is_web, MenuCmd::ViewSource)));
    out.0
}

/// Menu entries being built; takes `&'static str` labels as well.
struct MenuList(Vec<Option<(SharedString, bool, MenuCmd)>>);

impl MenuList {
    fn push(&mut self, e: Option<(&'static str, bool, MenuCmd)>) {
        self.0.push(e.map(|(l, on, c)| (l.into(), on, c)));
    }
}

/// Where a new tab goes: (shown to the user, becomes the agent's tab).
/// Opened in the foreground by the agent's tab, it becomes the agent's tab
/// (the agent follows what it opened), shown only if the agent's tab was:
/// the agent working in the background never takes over the screen.
/// Otherwise it opens as asked.
fn placement(from_agent: bool, from_active: bool, foreground: bool) -> (bool, bool) {
    if from_agent && foreground {
        (from_active, true)
    } else {
        (foreground && (from_active || !from_agent), false)
    }
}

/// A free file name in `dir` for a PDF of the page `title`.
fn pdf_path(dir: &std::path::Path, title: &str) -> std::path::PathBuf {
    let stem: String = title
        .chars()
        .map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c })
        .take(80)
        .collect();
    let stem = if stem.trim().is_empty() { "page".to_string() } else { stem.trim().to_string() };
    (0..1000)
        .map(|n| dir.join(if n == 0 { format!("{stem}.pdf") } else { format!("{stem} ({n}).pdf") }))
        .find(|p| !p.exists())
        .unwrap_or_else(|| dir.join(format!("{stem}.pdf")))
}

/// Test hook: writes a BGRA frame as a binary PPM.
fn save_ppm(path: &std::path::Path, frame: &rail_browser::Frame) {
    let mut out = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
    for px in frame.bgra.as_chunks::<4>().0 {
        out.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let r = std::fs::write(path, out);
    eprintln!("pane test: saved {} ({}x{}): {r:?}", path.display(), frame.width, frame.height);
}

/// A BGRA frame as an image GPUI can paint.
fn render_image(frame: rail_browser::Frame) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

pub struct BrowserPane {
    store: Arc<Browsing>,
    /// Requests from agent tools (DevTools commands, navigation, highlights).
    requests: async_channel::Receiver<Request>,
    /// The element the agent is about to act on, in which tab.
    highlight: Option<(u32, Rect, String, Instant)>,
    /// An agent turn is running.
    preedit: usize,
    printing: bool,
    agent_busy: bool,
    pub(super) agent_step: SharedString,
    /// ...and it has used the browser during this turn.
    agent_driving: bool,
    tabs: Vec<Tab>,
    background: Vec<BgPage>,
    active: usize,
    /// The tab the agent works in, if not the active one (3.1).
    agent_tab: Option<AgentTab>,
    /// The user closed the tab the agent was working in this turn: its
    /// page requests fail until it picks a tab, rather than land in the
    /// user's tab.
    agent_tab_gone: bool,
    /// Back/Forward history list (3.3), and a press that may become a long press.
    nav_menu: Option<NavMenu>,
    nav_press: Option<(bool, Instant)>,
    nav_long_fired: bool,
    next_tab_id: u32,
    /// Page size and scale every tab is laid out at.
    size: Option<(i32, i32, f32)>,
    /// Why Chromium couldn't start, if it couldn't.
    unavailable: Option<String>,
    /// An open dropdown list: where it goes (CSS px) and its pixels.
    popup: Option<(f32, f32, Arc<RenderImage>)>,
    /// Old frames waiting to be released from the GPU atlas.
    retired: Vec<Arc<RenderImage>>,
    geometry: Rc<Cell<Geometry>>,
    /// Tabs shown side by side (split.rs), when the active tab is one.
    split: Vec<u32>,
    /// Tabs the agent looked at by id lately (`browser_view_tabs`), kept
    /// live off screen meanwhile.
    peeked: HashMap<u32, Instant>,
    /// The tab a mouse button went down in, which gets the drag and the
    /// release.
    pressed: Option<u32>,
    /// Pop out: the shell's sidebar as a tab (sidebar_tab.rs), and whether
    /// it's the tab on screen.
    sidebar_tab: Option<gpui::AnyView>,
    sidebar_shown: bool,
    chrome: Chrome,
    address: Entity<TextInput>,
    editing_address: bool,
    /// Ctrl+F find bar.
    find_open: bool,
    find_input: Entity<TextInput>,
    /// The desktop file picker is open for a page's file field.
    file_prompt_open: bool,
    downloads_open: bool,
    /// A short notice over the page (blocked permission requests).
    notice: Option<(String, Instant)>,
    handoff: Option<Handoff>,
    /// The user took the page from the agent and can hand it back.
    user_control: bool,
    /// The icon-only buttons and their names (tooltip.rs).
    pub(super) icons: crate::tooltip::IconButtons,
    /// Whether the page is bookmarked, and whether its site is in focus,
    /// as last read from the store (see [`crate::kept`]).
    kept_marked: crate::kept::Kept<bool>,
    kept_focused: crate::kept::Kept<bool>,
    /// A verification code from the user's email, shown for them to paste (5.2).
    code_card: Option<CodeShown>,
    /// Zoom levels the user set this session, by site.
    site_zoom: HashMap<String, f64>,
    /// Ctrl+wheel distance not yet turned into a zoom step.
    zoom_wheel: f32,
    menu: Option<OpenMenu>,
    /// The user's last right click on the page: when and where.
    user_right_click: Option<(Instant, f32, f32)>,
    /// Test hook (`UNIBROW_TEST_PANE`): steps acting as the user would.
    test_steps: std::collections::VecDeque<String>,
    test_next: Instant,
    /// `shot:<name>`: the next page frame is saved under the data dir.
    test_shot: Option<String>,
    /// `agentshot:<name>`: the same for the agent's tab, shown or not.
    test_agent_shot: Option<String>,
    /// "Save screenshot": the next page frame goes to this PNG.
    save_shot: Option<std::path::PathBuf>,
    /// The active tab's site asked for an HTTP sign-in.
    auth: Option<AuthPrompt>,
    /// The page fills the window (a fullscreen video): no tabs, toolbar
    /// or sidebar. `window_fullscreened` says we also made the window
    /// fullscreen, so leaving puts it back.
    fullscreen: bool,
    window_fullscreened: bool,
    page_focus: FocusHandle,
    _pump: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowsingChanged> for BrowserPane {}
impl EventEmitter<FullscreenChanged> for BrowserPane {}
impl EventEmitter<AgentControl> for BrowserPane {}
impl EventEmitter<DockSidebar> for BrowserPane {}

impl BrowserPane {
    pub fn new(
        cef: Result<(), String>,
        store: Arc<Browsing>,
        requests: async_channel::Receiver<Request>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|cx| TextInput::new("Search or enter address", cx));
        let find_input = cx.new(|cx| TextInput::new("Find in page", cx));
        let page_focus = cx.focus_handle();
        let address_focus = address.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe(&address, |this: &mut Self, _, ev: &Submit, cx| this.navigate(&ev.0, cx)),
            cx.subscribe(&find_input, |this: &mut Self, input, _: &Changed, cx| {
                let text = input.read(cx).text().to_string();
                if let Some(v) = this.view() {
                    if text.is_empty() { v.stop_finding() } else { v.find(&text, true, false) }
                }
                cx.notify();
            }),
            cx.subscribe(&find_input, |this: &mut Self, _, ev: &Submit, cx| {
                if let Some(v) = this.view() {
                    v.find(&ev.0, true, true);
                }
                cx.notify();
            }),
            cx.on_focus(&address_focus, window, |this, _, _| this.editing_address = true),
            cx.on_blur(&address_focus, window, |this, _, cx| {
                this.editing_address = false;
                let url = this.chrome.shown_url();
                this.address.update(cx, |a, cx| a.set_text(&url, cx));
            }),
            cx.on_focus(&page_focus, window, |this, _, _| {
                if let Some(v) = this.view() {
                    v.set_focus(true);
                }
            }),
            cx.on_blur(&page_focus, window, |this, _, _| {
                this.cancel_composition();
                if let Some(v) = this.view() {
                    v.set_focus(false);
                }
            }),
        ];

        let pump = if cef.is_ok() {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PUMP_INTERVAL).await;
                    rail_browser::pump();
                    if this.update(cx, |pane, cx| pane.tick(cx)).is_err() {
                        break;
                    }
                }
            })
        } else {
            Task::ready(())
        };

        Self {
            store,
            requests,
            highlight: None,
            preedit: 0,
            printing: false,
            agent_busy: false,
            agent_step: SharedString::default(),
            agent_driving: false,
            tabs: Vec::new(),
            background: Vec::new(),
            active: 0,
            agent_tab: None,
            agent_tab_gone: false,
            nav_menu: None,
            nav_press: None,
            nav_long_fired: false,
            next_tab_id: 1,
            size: None,
            unavailable: cef.err(),
            popup: None,
            retired: Vec::new(),
            geometry: Rc::new(Cell::new(Geometry::default())),
            split: Vec::new(),
            peeked: HashMap::new(),
            pressed: None,
            sidebar_tab: None,
            sidebar_shown: false,
            chrome: Chrome::default(),
            address,
            editing_address: false,
            find_open: false,
            find_input,
            file_prompt_open: false,
            downloads_open: false,
            notice: None,
            handoff: None,
            user_control: false,
            icons: Default::default(),
            kept_marked: Default::default(),
            kept_focused: Default::default(),
            code_card: None,
            site_zoom: HashMap::new(),
            zoom_wheel: 0.0,
            menu: None,
            user_right_click: None,
            test_steps: crate::test_hooks::var("UNIBROW_TEST_PANE")
                .map(|s| s.split(';').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
                .unwrap_or_default(),
            test_next: Instant::now() + Duration::from_secs(2),
            test_shot: None,
            test_agent_shot: None,
            save_shot: None,
            auth: None,
            fullscreen: false,
            window_fullscreened: false,
            page_focus,
            _pump: pump,
            _subscriptions: subscriptions,
        }
    }

    /// One pump step: create/resize the view to fit, pick up new frames and
    /// toolbar state.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let g = self.geometry.get();
        let Some(bounds) = g.bounds else { return };
        let (w, h) = (f32::from(bounds.size.width).round() as i32, f32::from(bounds.size.height).round() as i32);
        if w < 2 || h < 2 {
            return;
        }
        let scale = if g.scale > 0.0 { g.scale } else { 1.0 };

        self.size = Some((w, h, scale));
        if self.tabs.is_empty() {
            let start = std::env::var("UNIBROW_START_URL").unwrap_or_else(|_| HOME.into());
            if let Err(e) = self.open_tab(&start, true, cx) {
                self.unavailable = Some(e);
                cx.notify();
                return;
            }
        }
        self.resize_tabs(w, h, scale);
        let before = self.peeked.len();
        self.peeked.retain(|_, at| at.elapsed() < PEEK_FOR);
        if before != self.peeked.len() {
            self.sync_visibility();
        }

        // Links that asked for new tabs, popup windows pages opened, and
        // pages that closed themselves (a sign-in popup that's done).
        let mut opens = Vec::new();
        let mut popups = Vec::new();
        let mut closed = Vec::new();
        for t in &self.tabs {
            opens.extend(t.view.take_new_tab_requests().into_iter().map(|(url, fg)| (t.id, url, fg)));
            popups.extend(t.view.take_new_popups().into_iter().map(|v| (t.id, v)));
            if t.view.closed_by_page() {
                closed.push(t.id);
            }
        }
        for (from, url, foreground) in opens {
            let _ = self.open_tab_from(from, &url, foreground, cx);
        }
        for (opener, view) in popups {
            self.adopt_popup(opener, view, cx);
        }
        for id in closed {
            if let Some(i) = self.index_of(id) {
                eprintln!("pane: tab {id} closed itself ({})", self.tabs[i].chrome.url);
                self.close_tab(i, cx);
            }
        }
        self.sync_visibility();

        let mut changed = false;
        let mut tab_ops: Vec<(TabOp, rail_browser::bridge::Reply<Vec<TabInfo>>)> = Vec::new();
        // Asked for the user's attention (a handoff): show the agent's tab.
        let mut bring_forward = false;
        while let Ok(req) = self.requests.try_recv() {
            if self.agent_busy && !req.is_background() {
                if !self.agent_driving {
                    self.agent_driving = true;
                    changed = true;
                }
                // The agent keeps the tab it started in for the turn, even
                // if the user switches tabs meanwhile.
                if self.agent_tab.is_none() && !self.agent_tab_gone {
                    if let Some(t) = self.tabs.get(self.active) {
                        self.agent_tab = Some(AgentTab { id: t.id, chosen: false });
                    }
                }
            }
            // Looking at a tab by id: keep it live (and awake) meanwhile.
            if let Request::Cdp { tab: Some(id), .. } | Request::State { tab: Some(id), .. } = &req {
                if let Some(t) = self.tabs.iter().find(|t| t.id == *id) {
                    if t.view.visibility() == Visibility::Hidden {
                        t.view.set_visibility(Visibility::Working);
                    }
                    self.peeked.insert(*id, Instant::now());
                }
            }
            // The tab the agent's page requests go to.
            let target = if self.agent_tab_gone { None } else { self.agent_index() };
            let gone = || {
                if self.agent_tab_gone {
                    "The tab you were working in was closed. Use browser_tabs to list the tabs and pick one.".to_string()
                } else {
                    "No tab is open.".to_string()
                }
            };
            let view = target.map(|i| &self.tabs[i].view);
            match req {
                Request::Cdp { tab: Some(id), method, params, reply } => match self.tabs.iter().find(|t| t.id == id) {
                    Some(t) => t.view.cdp(&method, params, reply),
                    None => {
                        let _ = reply.send(Err(format!("No tab {id}.")));
                    }
                },
                Request::Cdp { tab: None, method, params, reply } => match view {
                    Some(view) => view.cdp(&method, params, reply),
                    None => {
                        let _ = reply.send(Err(gone()));
                    }
                },
                Request::Navigate { url, reply } => {
                    let r = view.map(|v| v.navigate(&url)).ok_or_else(gone);
                    let _ = reply.send(r);
                }
                Request::Nav { action, reply } => {
                    let r = view
                        .map(|view| match action {
                            NavAction::Back => view.go_back(),
                            NavAction::Forward => view.go_forward(),
                            NavAction::Reload => view.reload(),
                        })
                        .ok_or_else(gone);
                    let _ = reply.send(r);
                }
                Request::State { tab: Some(id), reply } => {
                    let r = self.index_of(id).map(|i| {
                        let mut st = self.tabs[i].view.page_state();
                        st.tab_note = self.tab_note(i);
                        st
                    });
                    let _ = reply.send(r.ok_or_else(|| format!("No tab {id}.")));
                }
                Request::State { tab: None, reply } => {
                    let r = match (view, target) {
                        (Some(view), Some(i)) => {
                            let mut st = view.page_state();
                            st.tab_note = self.tab_note(i);
                            Ok(st)
                        }
                        _ => Err(gone()),
                    };
                    let _ = reply.send(r);
                }
                Request::Highlight { rect, label } => {
                    debug(|| {
                        let z = target.map(|i| zoom_factor(self.tabs[i].zoom)).unwrap_or(1.0);
                        format!(
                            "highlight {label:?} css ({:.0},{:.0} {:.0}x{:.0}) drawn at ({:.0},{:.0} {:.0}x{:.0}) zoom {:.0}%",
                            rect.x, rect.y, rect.width, rect.height,
                            rect.x * z, rect.y * z, rect.width * z, rect.height * z, z * 100.0
                        )
                    });
                    if let Some(i) = target {
                        self.highlight = Some((self.tabs[i].id, rect, label, Instant::now()));
                        changed = true;
                    }
                }
                Request::Dialog { accept, text, reply } => {
                    let r = match view {
                        Some(view) if view.answer_dialog(accept, text.as_deref()) => Ok(()),
                        Some(_) => Err("No dialog is open.".into()),
                        None => Err(gone()),
                    };
                    let _ = reply.send(r);
                    changed = true;
                }
                Request::Tabs { op, reply } => tab_ops.push((op, reply)),
                Request::Downloads { reply } => {
                    let all: Vec<_> = self.tabs.iter().flat_map(|t| t.view.downloads()).collect();
                    let _ = reply.send(Ok(all));
                }
                Request::SavePdf { path, done } => {
                    if let Some(view) = view {
                        view.print_to_pdf(&path, done);
                    }
                }
                Request::BgOpen { url, reply } => {
                    let r = if self.background.len() >= MAX_BG_PAGES {
                        Err(format!("{MAX_BG_PAGES} background pages are already open; wait for those to finish."))
                    } else {
                        WebView::create(&url, BG_PAGE_SIZE.0, BG_PAGE_SIZE.1, 1.0).map(|view| {
                            view.set_hidden(true);
                            view.refuse_popups();
                            let id = self.next_tab_id;
                            self.next_tab_id += 1;
                            self.background.push(BgPage { id, view, opened: Instant::now() });
                            id
                        })
                    };
                    let _ = reply.send(r);
                    changed = true;
                }
                Request::BgCdp { id, method, params, reply } => match self.background.iter().find(|p| p.id == id) {
                    Some(p) => p.view.cdp(&method, params, reply),
                    None => {
                        let _ = reply.send(Err("That background page is closed.".into()));
                    }
                },
                Request::BgState { id, reply } => {
                    let r = self.background.iter().find(|p| p.id == id).map(|p| p.view.page_state());
                    let _ = reply.send(r.ok_or_else(|| "That background page is closed.".to_string()));
                }
                Request::BgClose { id } => {
                    if let Some(i) = self.background.iter().position(|p| p.id == id) {
                        self.background.remove(i);
                        changed = true;
                    }
                }
                Request::ShowCode { card } => {
                    self.code_card = Some(CodeShown { card, shown: Instant::now(), status: None });
                    bring_forward = true;
                    changed = true;
                }
                Request::Handoff { message, reply } => {
                    // Test hook: finish handoffs automatically.
                    let auto = crate::test_hooks::var("UNIBROW_AUTOHANDOFF");
                    if let Some(answer) = auto.as_deref().filter(|a| *a == "done" || *a == "later") {
                        let _ = reply.send(Ok(answer == "done"));
                    } else {
                        if let Some(old) = self.handoff.take().and_then(|h| h.reply) {
                            let _ = old.send(Ok(false));
                        }
                        self.handoff = Some(Handoff { message, reply: Some(reply) });
                        bring_forward = true;
                        changed = true;
                    }
                }
            }
        }
        for (op, reply) in tab_ops {
            let r = self.apply_tab_op(op, cx).map(|_| self.tab_infos());
            let _ = reply.send(r);
            changed = true;
        }
        // The user is needed on the page the agent works in: show it.
        if bring_forward {
            self.show_page(cx);
            if let Some(i) = self.agent_index().filter(|i| *i != self.active) {
                debug(|| format!("handoff: showing the agent's tab {}", self.tabs[i].id));
                self.activate(i, cx);
            }
        }
        // Background pages: nobody is there to answer dialogs, pickers or
        // popups, so turn them down; close pages a tool left behind.
        for p in &self.background {
            if p.view.dialog().is_some() {
                p.view.answer_dialog(false, None);
            }
            // Sign-ins are the user's; a hung page would only time out.
            if p.view.auth_request().is_some() {
                p.view.answer_auth(None);
            }
            p.view.stop_unresponsive();
            if p.view.file_dialog().is_some() {
                p.view.answer_file_dialog(None);
            }
            let _ = p.view.take_new_tab_requests();
            let _ = p.view.take_blocked();
            if p.view.permission_prompt().is_some() {
                p.view.answer_permission(false, false);
            }
            let _ = p.view.take_frame();
        }
        let before = self.background.len();
        self.background.retain(|p| p.opened.elapsed() < BG_PAGE_MAX_AGE);
        changed |= before != self.background.len();
        if self.highlight.as_ref().is_some_and(|(_, _, _, at)| at.elapsed() > HIGHLIGHT_FOR) {
            self.highlight = None;
            changed = true;
        }
        // A page's file field opened its chooser: show the desktop picker.
        if !self.file_prompt_open {
            if let Some((tab_id, req)) = self.tabs.iter().find_map(|t| t.view.file_dialog().map(|r| (t.id, r))) {
                self.file_prompt_open = true;
                let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: req.multiple,
                    prompt: None,
                });
                cx.spawn(async move |this, cx| {
                    let picked = rx.await.ok().and_then(|r| r.ok()).flatten();
                    let _ = this.update(cx, |pane, cx| {
                        pane.file_prompt_open = false;
                        if let Some(t) = pane.tabs.iter().find(|t| t.id == tab_id) {
                            t.view.answer_file_dialog(
                                picked.map(|ps| ps.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()),
                            );
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        let blocked: Vec<String> = self.tabs.iter().flat_map(|t| t.view.take_blocked()).collect();
        if let Some(last) = blocked.last() {
            self.notice = Some((format!("Blocked: {last}"), Instant::now()));
            changed = true;
        }
        if self.code_card.as_ref().is_some_and(|c| c.shown.elapsed() > CODE_CARD_FOR) {
            self.code_card = None;
            changed = true;
        }
        if self.notice.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(6)) {
            self.notice = None;
            changed = true;
        }
        // Test hook: a frame of the agent's tab, wherever it is.
        if let Some(i) = self.test_agent_shot.as_ref().and_then(|_| self.agent_index()) {
            let view = &self.tabs[i].view;
            let frame = if i == self.active { None } else { view.take_frame() };
            if let (Some(frame), Some(name)) = (frame, self.test_agent_shot.as_ref()) {
                save_ppm(&rail_browser::data_dir().join(format!("{name}.ppm")), &frame);
                self.test_agent_shot = None;
            }
        }
        if self.tabs.get(self.active).is_none() {
            return;
        }
        let mut shown = vec![self.active];
        shown.extend(self.split_cells().into_iter().map(|(i, _)| i).filter(|i| *i != self.active));
        // Behind the sidebar tab nothing is drawn, so frames wait (and old
        // ones aren't released until the page is drawn again).
        if !self.sidebar_tab_shown() {
            for i in shown {
                changed |= self.take_tab_frame(i, cx);
            }
        }
        let view = &self.tabs[self.active].view;

        // Open dropdown list (painted separately by Chromium).
        if let Some((x, y, _w, _h, frame)) = view.take_popup_frame() {
            if let Some(buf) = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra) {
                let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                if let Some((_, _, old)) = self.popup.replace((x as f32, y as f32, img)) {
                    self.retired.push(old);
                }
                changed = true;
            }
        } else if !view.popup_visible() {
            if let Some((_, _, old)) = self.popup.take() {
                self.retired.push(old);
                changed = true;
            }
        }

        // Every tab records history; the active one drives the toolbar.
        let mut browsing_changed = false;
        for t in self.tabs.iter_mut() {
            let chrome = {
                let s = t.view.state();
                Chrome {
                    url: s.url.clone(),
                    title: s.title.clone(),
                    loading: s.loading,
                    can_go_back: s.can_go_back,
                    can_go_forward: s.can_go_forward,
                    cursor: s.cursor,
                    load_error: s.load_error.clone(),
                    dialog: s.dialog.clone(),
                    permission: s.permission_prompt.clone(),
                    reader_of: t
                        .reader
                        .as_ref()
                        .filter(|r| r.data_url == s.url || s.url.starts_with(READER_PREFIX))
                        .map(|r| r.source.clone()),
                    crashed: s.crashed.clone(),
                    unresponsive: s.unresponsive,
                    auth: s.auth.clone(),
                    fullscreen: s.fullscreen,
                }
            };
            // The first page's address doesn't change from what the tab was
            // opened with: record it once it has a title or has loaded.
            let first_page = !t.recorded && (!chrome.title.is_empty() || (!chrome.loading && chrome != t.chrome));
            if first_page {
                t.recorded = true;
                browsing_changed |= self.store.record_visit(t.id, &chrome.url, &chrome.title, false);
            }
            if chrome != t.chrome {
                if chrome.url != t.chrome.url {
                    t.audio = Audio::default();
                    t.recorded = true;
                    let redirect = !t.loaded;
                    t.loaded = false;
                    browsing_changed |= self.store.record_visit(t.id, &chrome.url, &chrome.title, redirect);
                } else if chrome.title != t.chrome.title && !chrome.title.is_empty() {
                    self.store.update_title(&chrome.url, &chrome.title);
                    browsing_changed = true;
                }
                t.chrome = chrome;
                changed = true;
            }
            t.loaded |= !t.chrome.loading;
        }
        if browsing_changed {
            cx.emit(BrowsingChanged);
            self.refresh_home();
        }
        changed |= self.tick_tabs(cx);
        if !self.test_steps.is_empty() && Instant::now() >= self.test_next {
            let loading = self.tabs.get(self.active).is_some_and(|t| t.chrome.loading);
            if !loading {
                let step = self.test_steps.pop_front().unwrap_or_default();
                self.test_next = Instant::now() + Duration::from_millis(1500);
                self.run_test_step(&step, cx);
                changed = true;
            }
        }
        changed |= self.discard_idle_tabs();
        self.sync_auth_prompt(cx);
        if let Some(active) = self.tabs.get(self.active).map(|t| t.chrome.clone()) {
            if active != self.chrome {
                if active.shown_url() != self.chrome.shown_url() && !self.editing_address {
                    let url = active.shown_url();
                    self.address.update(cx, |a, cx| a.set_text(&url, cx));
                }
                self.chrome = active;
                changed = true;
                self.follow_fullscreen(cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Picks up tab `i`'s new frame, if it painted one. The focused tab's
    /// also goes to a pending screenshot. Returns whether anything changed.
    fn take_tab_frame(&mut self, i: usize, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let (seq, loading) = {
            let st = self.tabs[i].view.state();
            (st.frame_seq, st.loading)
        };
        let t = &mut self.tabs[i];
        if loading && t.painted {
            t.painted = false;
            changed = true;
        }
        if seq == t.last_seq {
            return changed;
        }
        t.last_seq = seq;
        if !loading && !t.painted {
            t.painted = true;
            changed = true;
        }
        let Some(frame) = t.view.take_frame() else { return changed };
        if i == self.active {
            if let Some(name) = self.test_shot.take() {
                save_ppm(&rail_browser::data_dir().join(format!("{name}.ppm")), &frame);
            }
            if let Some(path) = self.save_shot.take() {
                Self::save_screenshot(path, &frame, cx);
            }
        }
        if let Some(buf) = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra) {
            // GPUI images are BGRA, which is what Chromium paints.
            let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
            if let Some(old) = self.tabs[i].image.replace(img) {
                self.retired.push(old);
            }
            changed = true;
        }
        changed
    }

    /// Per-tab upkeep: zoom, favicons, the sound indicator and context
    /// menus. Returns whether anything visible changed.
    fn tick_tabs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let now = Instant::now();
        let mut audio_checks = Vec::new();
        let mut icons_saved = false;
        let active_id = self.tabs.get(self.active).map(|t| t.id);
        for t in self.tabs.iter_mut() {
            // Zoom: the level the user chose for this site this session.
            // Re-applied when Chromium resets it (a navigation to another site).
            let want = self.site_zoom.get(&zoom_key(&t.chrome.url)).copied().unwrap_or(0.0);
            let have = t.view.zoom_level();
            // While a navigation is committing Chromium may not take the
            // level at once; don't ask again on every tick.
            let asked_lately =
                t.zoom_asked.is_some_and(|(l, at)| (l - want).abs() < 1e-6 && now.duration_since(at) < ZOOM_RETRY);
            if (have - want).abs() > 1e-6 && !asked_lately {
                t.zoom_asked = Some((want, now));
                t.view.set_zoom_level(want);
                debug(|| format!("tab {} zoom {have:.3} -> {want:.3} ({})", t.id, t.chrome.url));
            }
            if t.zoom != want {
                t.zoom = want;
                changed = true;
            }

            let seq = t.view.state().favicon_seq;
            if seq != t.favicon_seq {
                t.favicon_seq = seq;
                let icon = t.view.take_favicon();
                debug(|| format!("tab {} favicon {:?}", t.id, icon.as_ref().map(|f| (f.width, f.height))));
                // Kept per site for the History and Bookmarks lists.
                if let Some(f) = &icon {
                    let url = t.view.state().url.clone();
                    let saved = browsing::Favicon { width: f.width, height: f.height, bgra: f.bgra.clone() };
                    if self.store.save_favicon(&url, saved) {
                        debug(|| format!("saved the favicon of {url}"));
                        icons_saved = true;
                    }
                }
                if let Some(old) = std::mem::replace(&mut t.favicon, icon.and_then(render_image)) {
                    self.retired.push(old);
                }
                changed = true;
            }

            let muted = t.view.is_audio_muted();
            if muted != t.audio.muted {
                t.audio.muted = muted;
                changed = true;
            }
            if t.view.audible_hint() && !t.audio.audible {
                debug(|| format!("tab {} started making sound", t.id));
                t.audio.audible = true;
                changed = true;
            }
            // A check whose answer never came (the page navigated away
            // mid-call) doesn't block the next one for long.
            if t.audio.checking && t.audio.last_check.is_some_and(|at| now.duration_since(at) > Duration::from_secs(10)) {
                t.audio.checking = false;
            }
            let due = t.audio.last_check.is_none_or(|at| now.duration_since(at) >= AUDIO_CHECK);
            let visible_web = Some(t.id) == active_id
                && (t.chrome.url.starts_with("https://") || t.chrome.url.starts_with("http://"));
            if due && (t.audio.audible || t.audio.available || visible_web)
                && !t.view.is_discarded() && !t.audio.checking && t.chrome.dialog.is_none() {
                t.audio.checking = true;
                t.audio.last_check = Some(now);
                let args = serde_json::json!({"expression": format!("({MEDIA_JS})('read')"), "awaitPromise": true, "returnByValue": true});
                audio_checks.push((t.id, t.chrome.url.clone(), t.view.cdp_call("Runtime.evaluate", args)));
            }
        }
        if icons_saved {
            cx.emit(BrowsingChanged);
        }
        for (id, url, rx) in audio_checks {
            cx.spawn(async move |this, cx| {
                let verdict = rx.await.ok().and_then(Result::ok).and_then(|v| v["result"].get("value").cloned());
                let _ = this.update(cx, |pane, cx| pane.audio_checked(id, &url, verdict, cx));
            })
            .detach();
        }

        // Context menus: show the user's, dismiss everyone else's.
        let user_click = self.user_right_click.filter(|(at, _, _)| at.elapsed() < USER_MENU_WINDOW);
        let active_id = self.tabs.get(self.active).map(|t| t.id);
        for t in &self.tabs {
            let Some(info) = t.view.context_menu() else {
                if self.menu.as_ref().is_some_and(|m| m.tab_id == t.id) {
                    self.menu = None;
                    changed = true;
                }
                continue;
            };
            if self.menu.as_ref().is_some_and(|m| m.tab_id == t.id && m.info.seq == info.seq) {
                continue;
            }
            match user_click {
                Some((_, x, y)) if Some(t.id) == active_id => {
                    debug(|| format!("tab {} context menu {info:?}", t.id));
                    if let Some(old) = self.menu.take() {
                        if old.tab_id != t.id {
                            if let Some(o) = self.tabs.iter().find(|o| o.id == old.tab_id) {
                                o.view.close_context_menu();
                            }
                        }
                    }
                    self.user_right_click = None;
                    self.menu = Some(OpenMenu { tab_id: t.id, info, x, y });
                }
                _ => {
                    debug(|| format!("tab {} context menu not from the user: dismissed", t.id));
                    t.view.close_context_menu();
                }
            }
            changed = true;
        }
        changed
    }

    fn audio_checked(&mut self, id: u32, url: &str, verdict: Option<serde_json::Value>, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id && t.chrome.url == url) else { return };
        t.audio.checking = false;
        let Some(v) = verdict else { return };
        let available = v["available"] == true;
        let playing = v["playing"] == true;
        let hint = t.view.audible_hint();
        let web_audio = t.view.has_running_audio_context();
        let audible = v["audible"] == true || (hint && (web_audio || !available));
        if available && !audible {
            t.view.clear_audible_hint();
        }
        if (available, playing, audible) != (t.audio.available, t.audio.playing, t.audio.audible) {
            t.audio.available = available;
            t.audio.playing = playing;
            t.audio.audible = audible;
            debug(|| format!("tab {id} media available={available} playing={playing} audible={audible}"));
            cx.notify();
        }
    }

    fn toggle_playback(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        let args = serde_json::json!({"expression": format!("({MEDIA_JS})('toggle')"), "awaitPromise": true, "userGesture": true});
        let rx = t.view.cdp_call("Runtime.evaluate", args);
        cx.spawn(async move |this, cx| {
            let success = rx.await.ok().and_then(Result::ok).is_some_and(|v| v.get("exceptionDetails").is_none());
            let _ = this.update(cx, |pane, cx| {
                if let Some(t) = pane.tabs.iter_mut().find(|t| t.id == id) {
                    t.audio.last_check = None;
                }
                if !success {
                    pane.notice = Some(("The page could not change playback.".into(), Instant::now()));
                }
                cx.notify();
            });
        }).detach();
    }

    /// The active tab's page.
    fn view(&self) -> Option<&WebView> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    /// Index of the tab the agent's browser tools act on: its own tab, or
    /// the active one.
    fn agent_index(&self) -> Option<usize> {
        self.agent_tab
            .and_then(|a| self.index_of(a.id))
            .or_else(|| (self.active < self.tabs.len()).then_some(self.active))
    }

    /// The tab to mark in the tab strip as the agent's, if any.
    fn agent_marked(&self) -> Option<u32> {
        let working = self.agent_busy && self.agent_driving;
        let chosen = self.agent_tab.is_some_and(|a| a.chosen);
        if working || chosen { self.agent_index().map(|i| self.tabs[i].id) } else { None }
    }

    /// What the agent should know about the tab it works in: that the user
    /// is looking at another one, or that it's a popup.
    fn tab_note(&self, i: usize) -> Option<String> {
        let t = self.tabs.get(i)?;
        let mut notes = Vec::new();
        let user = self.tabs.get(self.active).map(|u| {
            let name = if u.chrome.title.is_empty() { u.chrome.url.clone() } else { u.chrome.title.clone() };
            format!("tab {} (“{name}”)", u.id)
        });
        if i != self.active && self.on_screen(t.id) {
            notes.push(format!(
                "Tab {}: the user sees this tab in split view, next to {}, which has the focus.",
                t.id,
                user.unwrap_or_else(|| "another tab".into())
            ));
        } else if i != self.active {
            notes.push(format!(
                "Tab {}: you're working in this tab in the background; the user is looking at {}.",
                t.id,
                user.unwrap_or_else(|| "another tab".into())
            ));
        }
        if let Some(o) = t.opener {
            notes.push(format!(
                "This tab is a popup window opened by tab {o}, and can pass its result back to it. It closes \
                 itself when it's done; you're then back in tab {o}."
            ));
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    /// The tabs on screen (the active one, and the split) are shown; the
    /// agent's tab, while it works there, and tabs it's looking at stay live
    /// off screen; every other tab is hidden.
    fn sync_visibility(&self) {
        let working = if self.agent_busy { self.agent_index() } else { None };
        for (i, t) in self.tabs.iter().enumerate() {
            let v = if self.on_screen(t.id) {
                // Behind the sidebar tab: live, but not on screen.
                if self.sidebar_shown && self.sidebar_tab.is_some() { Visibility::Working } else { Visibility::Shown }
            } else if Some(i) == working || self.peeked.contains_key(&t.id) {
                Visibility::Working
            } else {
                Visibility::Hidden
            };
            if t.view.visibility() != v {
                debug(|| format!("tab {} is now {v:?}", t.id));
            }
            t.view.set_visibility(v);
        }
    }

    /// Opens a tab at `url`. Background tabs start hidden.
    fn open_tab(&mut self, url: &str, activate: bool, cx: &mut Context<Self>) -> Result<u32, String> {
        let (w, h, scale) = self.size.ok_or("The browser isn't laid out yet.")?;
        let view = WebView::create(url, w, h, scale)?;
        Ok(self.add_tab(view, url, activate, None, cx))
    }

    /// Adds a tab for `view`. `agent` makes it the agent's tab (with
    /// whether the agent chose it), before it's shown or hidden.
    fn add_tab(&mut self, view: WebView, url: &str, activate: bool, agent: Option<bool>, cx: &mut Context<Self>) -> u32 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        if let Some(chosen) = agent {
            self.agent_tab = Some(AgentTab { id, chosen });
        }
        let chrome = Chrome { url: url.to_string(), ..Default::default() };
        self.tabs.push(Tab {
            id,
            view,
            opener: None,
            chrome,
            favicon: None,
            favicon_seq: 0,
            zoom: 0.0,
            zoom_asked: None,
            audio: Audio::default(),
            reader: None,
            recorded: false,
            loaded: false,
            image: None,
            last_seq: u64::MAX,
            painted: false,
            applied: self.size.map(|(w, h, s)| (w, h, (s * 100.0) as u32)).unwrap_or_default(),
        });
        if activate {
            self.activate(self.tabs.len() - 1, cx);
        } else {
            self.sync_visibility();
            cx.notify();
        }
        id
    }

    /// Where a tab opened by tab `from` goes; see [`placement`].
    fn placement_for(&self, from: u32, foreground: bool) -> (bool, bool) {
        let from_agent = self.agent_tab.is_some_and(|a| a.id == from);
        let from_active = self.tabs.get(self.active).is_some_and(|t| t.id == from);
        placement(from_agent, from_active, foreground)
    }

    /// A link on tab `from` asked for a new tab.
    fn open_tab_from(&mut self, from: u32, url: &str, foreground: bool, cx: &mut Context<Self>) -> Result<u32, String> {
        let (show, follow) = self.placement_for(from, foreground);
        let (w, h, scale) = self.size.ok_or("The browser isn't laid out yet.")?;
        let view = WebView::create(url, w, h, scale)?;
        let agent = self.agent_tab.filter(|_| follow).map(|a| a.chosen);
        let id = self.add_tab(view, url, show, agent, cx);
        debug(|| format!("tab {id} opened from tab {from} ({url}) shown {show} agent's {follow}"));
        Ok(id)
    }

    /// A page asked for a new window and Chromium created it with that
    /// page as its would-be opener (3.2). It becomes a tab, marked as the
    /// page's popup once the new page confirms it has a `window.opener`:
    /// links (`target=_blank`, which implies `noopener`) come this way too
    /// and stay plain tabs.
    fn adopt_popup(&mut self, opener: u32, view: WebView, cx: &mut Context<Self>) {
        let Some((w, h, scale)) = self.size else { return };
        view.resize(w, h, scale);
        let url = view.state().url.clone();
        let (show, follow) = self.placement_for(opener, true);
        let agent = self.agent_tab.filter(|_| follow).map(|a| a.chosen);
        let id = self.add_tab(view, &url, show, agent, cx);
        eprintln!("pane: tab {id} opened by tab {opener} ({url}) shown {show} agent's {follow}");
        self.check_opener(id, opener, 0, cx);
    }

    /// Asks the new page whether it has an opener; marks it as a popup if so.
    fn check_opener(&mut self, id: u32, opener: u32, attempt: u32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return };
        let rx = t.view.evaluate("window.opener !== null");
        cx.spawn(async move |this, cx| {
            let answer = rx.await.ok().and_then(Result::ok).and_then(|v| v["result"]["value"].as_bool());
            if answer.is_none() {
                cx.background_executor().timer(Duration::from_millis(300)).await;
            }
            let _ = this.update(cx, |pane, cx| match answer {
                Some(true) => {
                    let alive = pane.index_of(opener).is_some();
                    if let Some(t) = pane.tabs.iter_mut().find(|t| t.id == id) {
                        t.opener = alive.then_some(opener);
                        eprintln!("pane: tab {id} is a popup of tab {opener} (it has window.opener)");
                        cx.notify();
                    }
                }
                Some(false) => eprintln!("pane: tab {id} has no opener: a plain tab"),
                None if attempt < 10 => pane.check_opener(id, opener, attempt + 1, cx),
                None => eprintln!("pane: couldn't tell whether tab {id} has an opener"),
            });
        })
        .detach();
    }

    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if index != self.active {
            self.cancel_composition();
        }
        // Leaving a tab ends its fullscreen video.
        if index != self.active {
            if let Some(old) = self.tabs.get(self.active) {
                if old.view.is_fullscreen() {
                    old.view.exit_fullscreen();
                }
            }
        }
        self.close_menu(cx);
        self.nav_menu = None;
        self.active = index;
        // Tabs that left the screen drop their frames; the new tab shows
        // its next one.
        self.screen_changed(cx);
        let tab = &self.tabs[index];
        debug(|| format!("activate tab {}", tab.id));
        if let Some((_, _, old)) = self.popup.take() {
            self.retired.push(old);
        }
        self.chrome = tab.chrome.clone();
        self.follow_fullscreen(cx);
        if !self.editing_address {
            let url = self.chrome.shown_url();
            self.address.update(cx, |a, cx| a.set_text(&url, cx));
        }
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let closing_active = index == self.active;
        let (id, opener) = (self.tabs[index].id, self.tabs[index].opener);
        if self.menu.as_ref().is_some_and(|m| m.tab_id == id) {
            self.close_menu(cx);
        }
        if self.nav_menu.as_ref().is_some_and(|m| m.tab_id == id) {
            self.nav_menu = None;
        }
        self.tabs.remove(index); // dropping the WebView closes its page
        self.split_forget(id);
        self.peeked.remove(&id);
        // A popup that closes hands the agent back to the page that opened
        // it. Any other tab the agent was working in is gone for this turn.
        if self.agent_tab.is_some_and(|a| a.id == id) {
            match opener.filter(|o| self.index_of(*o).is_some()) {
                Some(o) => self.agent_tab = self.agent_tab.map(|a| AgentTab { id: o, ..a }),
                None => {
                    self.agent_tab = None;
                    self.agent_tab_gone = self.agent_busy;
                }
            }
        }
        if self.tabs.is_empty() {
            let _ = self.open_tab(HOME, true, cx);
            return;
        }
        if index < self.active || (closing_active && self.active >= self.tabs.len()) {
            self.active = self.active.saturating_sub(1);
        }
        if closing_active {
            // Closing a popup returns to the page that opened it; closing a
            // pane of a split, to another pane.
            let pane = self.split.first().and_then(|s| self.index_of(*s));
            let next = opener.and_then(|o| self.index_of(o)).or(pane).unwrap_or(self.active);
            self.activate(next, cx);
        }
        self.screen_changed(cx);
    }

    fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn apply_tab_op(&mut self, op: TabOp, cx: &mut Context<Self>) -> Result<(), String> {
        // Any tab choice settles where the agent works.
        let picks = !matches!(op, TabOp::List | TabOp::Close { .. });
        let r = match op {
            TabOp::List => Ok(()),
            TabOp::New { url, background } => {
                // The agent's own blank tab: it has nothing to do on home.
                let url = url.map(|u| normalize_address(&u)).unwrap_or_else(|| "about:blank".to_string());
                let (w, h, scale) = self.size.ok_or("The browser isn't laid out yet.")?;
                let view = WebView::create(&url, w, h, scale)?;
                // A background tab is the agent's own; a shown one is
                // simply the active tab, which the agent follows.
                if !background {
                    self.agent_tab = None;
                }
                self.add_tab(view, &url, !background, background.then_some(true), cx);
                Ok(())
            }
            TabOp::Switch { id } => {
                let i = self.index_of(id).ok_or_else(|| format!("No tab {id}."))?;
                self.agent_tab = None;
                self.activate(i, cx);
                Ok(())
            }
            TabOp::Use { id } => {
                let i = self.index_of(id).ok_or_else(|| format!("No tab {id}."))?;
                self.agent_tab = Some(AgentTab { id, chosen: i != self.active });
                Ok(())
            }
            TabOp::Split { ids } => {
                self.set_split(ids, cx)?;
                // Like a switch: the agent works in the focused pane.
                self.agent_tab = None;
                Ok(())
            }
            TabOp::Unsplit => {
                self.unsplit(cx);
                Ok(())
            }
            TabOp::Close { id } => {
                let i = self.index_of(id).ok_or_else(|| format!("No tab {id}."))?;
                let own = self.agent_tab.is_some_and(|a| a.id == id);
                self.close_tab(i, cx);
                // The agent closed its own tab: it's back in the active one.
                if own {
                    self.agent_tab_gone = false;
                }
                Ok(())
            }
        };
        if picks && r.is_ok() {
            self.agent_tab_gone = false;
        }
        self.sync_visibility();
        r
    }

    fn tab_infos(&self) -> Vec<TabInfo> {
        let agent = if self.agent_tab_gone { None } else { self.agent_index() };
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| TabInfo {
                id: t.id,
                title: t.chrome.title.clone(),
                url: t.chrome.url.clone(),
                active: i == self.active,
                agent: Some(i) == agent,
                opener: t.opener,
                split: self.split_shown().contains(&t.id),
            })
            .collect()
    }

    // ---------------------------------------------------- tab actions

    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(cx);
        if self.open_tab(HOME, true, cx).is_ok() {
            window.focus(&self.address.focus_handle(cx));
            self.address.update(cx, |a, cx| a.set_text("", cx));
        }
    }

    /// Opens `url` in a new tab and shows it (the home page's links that
    /// open in a new tab).
    pub fn open_in_new_tab(&mut self, url: &str, cx: &mut Context<Self>) {
        self.show_page(cx);
        let _ = self.open_tab(url, true, cx);
    }

    /// Has open home pages fetch their data again (homepage H2.3): the app
    /// pushes, the page doesn't poll.
    pub fn refresh_home(&self) {
        for t in self.tabs.iter().filter(|t| rail_browser::app_pages::is_app_page(&t.chrome.url)) {
            drop(t.view.evaluate("window.home && window.home.refresh()"));
        }
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        self.close_tab(self.active, cx);
    }

    pub fn cycle_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.show_page(cx);
        let n = self.tabs.len();
        if n > 1 {
            let next = if forward { (self.active + 1) % n } else { (self.active + n - 1) % n };
            self.activate(next, cx);
        }
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        window.focus(&self.find_input.focus_handle(cx));
        cx.notify();
    }

    fn close_find(&mut self, cx: &mut Context<Self>) {
        self.find_open = false;
        if let Some(v) = self.view() {
            v.stop_finding();
        }
        self.find_input.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();
    }

    pub(crate) fn address_focused(&self, window: &Window, cx: &App) -> bool {
        self.address.focus_handle(cx).is_focused(window)
    }

    pub fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.address.focus_handle(cx));
    }

    // ------------------------------------------------------- screenshots

    /// Saves what the page shows as a PNG and copies it to the clipboard,
    /// for the user (the agent has its own browser_screenshot).
    pub fn take_screenshot(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.view() else { return };
        let rx = v.cdp_call("Page.captureScreenshot", serde_json::json!({"format": "png"}));
        let site = site_of(&self.chrome.url).unwrap_or_else(|| "page".into());
        cx.spawn(async move |this, cx| {
            let shot = match rx.await {
                Ok(Ok(r)) => Ok(r),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("the page went away".to_string()),
            };
            let result = cx.background_executor().spawn(async move { save_screenshot(&shot?, &site) }).await;
            let text = result.unwrap_or_else(|e| format!("Couldn't take a screenshot: {e}"));
            if crate::test_hooks::var("UNIBROW_TEST_PANE").is_some() {
                eprintln!("pane test: {text}");
            }
            let _ = this.update(cx, |pane, cx| {
                pane.notice = Some((text, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------- zoom, sound, reader

    /// Zooms the active tab's site in (`direction` > 0), out (< 0) or back
    /// to 100% (0). Every tab on the site follows, for this session.
    pub fn zoom(&mut self, direction: i32, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let key = zoom_key(&t.chrome.url);
        let next = rail_browser::next_zoom(zoom_factor(t.zoom), direction);
        let level = zoom_level_for(next);
        if (next - 1.0).abs() < 1e-9 {
            self.site_zoom.remove(&key);
        } else {
            self.site_zoom.insert(key, level);
        }
        t.view.set_zoom_level(level);
        debug(|| format!("zoom {key} to {:.0}%", next * 100.0, key = zoom_key(&t.chrome.url)));
        cx.notify();
    }

    fn toggle_mute(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            let muted = !t.view.is_audio_muted();
            t.view.set_audio_muted(muted);
            t.audio.muted = muted;
            cx.notify();
        }
    }

    /// Shows the active page's article as a plain reader page, or goes back
    /// from the reader page to the original.
    pub fn toggle_reader(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.chrome.reader_of.is_some() {
            t.view.go_back();
            return;
        }
        if t.chrome.dialog.is_some() {
            return;
        }
        let (id, source) = (t.id, t.chrome.url.clone());
        let rx = t.view.evaluate(&rail_browser::reader::article_expression());
        cx.spawn(async move |this, cx| {
            let article = rx.await.ok().and_then(Result::ok).map(|v| v["result"]["value"].clone());
            let _ = this.update(cx, |pane, cx| pane.show_reader(id, source, article, cx));
        })
        .detach();
    }

    fn show_reader(&mut self, id: u32, source: String, article: Option<serde_json::Value>, cx: &mut Context<Self>) {
        let html = article.as_ref().and_then(rail_browser::reader::reader_html);
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        if t.chrome.url != source {
            return; // the tab moved on while the article was read
        }
        match html {
            Some(html) => {
                let data_url = rail_browser::reader::data_url(&html);
                debug(|| format!("reader view of {source}: {} bytes", data_url.len()));
                t.view.navigate(&data_url);
                t.reader = Some(Reader { data_url, source });
            }
            None => {
                debug(|| format!("no article on {source}: {article:?}"));
                self.notice = Some(("This page doesn't have an article to show in reader view.".into(), Instant::now()));
            }
        }
        cx.notify();
    }

    // ---------------------------------------------------- context menu

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.take() {
            if let Some(t) = self.tabs.iter().find(|t| t.id == m.tab_id) {
                t.view.close_context_menu();
            }
            cx.notify();
        }
    }

    fn run_menu(&mut self, cmd: MenuCmd, cx: &mut Context<Self>) {
        let Some(m) = self.menu.take() else { return };
        let Some(i) = self.index_of(m.tab_id) else { return };
        let (view, chrome) = (&self.tabs[i].view, self.tabs[i].chrome.clone());
        view.close_context_menu();
        debug(|| format!("menu command {cmd:?}"));
        let info = m.info;
        match cmd {
            MenuCmd::Back => view.go_back(),
            MenuCmd::Forward => view.go_forward(),
            MenuCmd::Reload => view.reload(),
            MenuCmd::PinToHome => {
                let msg = if self.store.pin(&chrome.url, &chrome.title) {
                    self.refresh_home();
                    cx.emit(BrowsingChanged);
                    "Pinned to home".to_string()
                } else {
                    format!("Already pinned or the {} home pins are full", browsing::home_pins::MAX_PINS)
                };
                self.notice = Some((msg, Instant::now()));
            }
            MenuCmd::CopyLink => cx.write_to_clipboard(ClipboardItem::new_string(info.link_url)),
            MenuCmd::CopyImage => cx.write_to_clipboard(ClipboardItem::new_string(info.image_url)),
            MenuCmd::Cut | MenuCmd::Copy => {
                // The desktop clipboard gets the text directly; Chromium's
                // own clipboard may not reach it.
                if !info.selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(info.selection));
                }
                view.edit(if cmd == MenuCmd::Cut { EditCommand::Cut } else { EditCommand::Copy });
            }
            MenuCmd::Paste => match cx.read_from_clipboard().and_then(|c| c.text()) {
                Some(text) => view.insert_text(&text),
                None => view.edit(EditCommand::Paste),
            },
            MenuCmd::SelectAll => view.edit(EditCommand::SelectAll),
            MenuCmd::Replace(i) => {
                if let Some(word) = info.suggestions.get(i as usize) {
                    debug(|| format!("replace {:?} with {word:?}", info.misspelled_word));
                    view.replace_misspelling(word);
                }
            }
            MenuCmd::AddToDictionary => view.add_to_dictionary(&info.misspelled_word),
            MenuCmd::OpenLink => {
                let _ = self.open_tab(&info.link_url, false, cx);
            }
            MenuCmd::OpenImage => {
                let _ = self.open_tab(&info.image_url, false, cx);
            }
            MenuCmd::ViewSource => {
                let _ = self.open_tab(&format!("view-source:{}", chrome.url), true, cx);
            }
            MenuCmd::SaveScreenshot => {
                let title = if chrome.title.is_empty() { site_of(&chrome.url).unwrap_or_default() } else { chrome.title };
                let stem = pdf_path(std::path::Path::new(""), &title);
                let stem = stem.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let dir = rail_browser::workspace::Folder::Screenshots.dir();
                self.save_shot = Some(chats::free_path(&dir, &format!("Screenshot of {stem}.png")));
                view.invalidate();
            }
            MenuCmd::Print => self.print_page(Some(i), cx),
            MenuCmd::SavePdf => {
                let title = if chrome.title.is_empty() { site_of(&chrome.url).unwrap_or_default() } else { chrome.title };
                let path = pdf_path(&rail_browser::workspace::Folder::Pages.dir(), &title);
                let rx = view.save_pdf(&path.to_string_lossy());
                cx.spawn(async move |this, cx| {
                    let ok = rx.await.unwrap_or(false);
                    let _ = this.update(cx, |pane, cx| {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let text = if ok { format!("Saved {name} to Pages") } else { "Couldn't save the page as a PDF".into() };
                        debug(|| format!("pdf {ok} {}", path.display()));
                        pane.notice = Some((text, Instant::now()));
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Writes `frame` (what the page shows) as a PNG, off the UI thread.
    fn save_screenshot(path: std::path::PathBuf, frame: &rail_browser::Frame, cx: &mut Context<Self>) {
        let (w, h) = (frame.width, frame.height);
        let mut rgba = frame.bgra.clone();
        cx.spawn(async move |this, cx| {
            let task_path = path.clone();
            let ok = cx
                .background_executor()
                .spawn(async move {
                    for px in rgba.chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                    image::RgbaImage::from_raw(w, h, rgba).map(|img| img.save(&task_path).is_ok()).unwrap_or(false)
                })
                .await;
            let _ = this.update(cx, |pane, cx| {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                debug(|| format!("screenshot {ok} {} ({w}x{h})", path.display()));
                pane.notice = Some((if ok { format!("Saved {name} to Screenshots") } else { "Couldn't save the screenshot".into() }, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    fn context_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        let chrome = &self.tabs.iter().find(|t| t.id == m.tab_id)?.chrome;
        let entries = menu_entries(&m.info, chrome);
        let bounds = self.geometry.get().bounds?;
        let (pw, ph) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let height: f32 =
            entries.iter().map(|e| if e.is_some() { MENU_ITEM_HEIGHT } else { MENU_SEPARATOR_HEIGHT }).sum::<f32>() + 8.0;
        // Open right and down from the pointer, flipped where it would run off.
        let x = if m.x + MENU_WIDTH > pw { (m.x - MENU_WIDTH).max(0.0) } else { m.x };
        let y = if m.y + height > ph { (m.y - height).max(0.0) } else { m.y };
        Some(
            div()
                .id("context-menu")
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(MENU_WIDTH))
                .py_1()
                .rounded_md()
                .bg(rgb(theme::PANE))
                .border_1()
                .border_color(rgb(theme::RULE))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .children(entries.into_iter().enumerate().map(|(i, e)| match e {
                    None => div()
                        .h(px(MENU_SEPARATOR_HEIGHT))
                        .flex()
                        .items_center()
                        .child(div().w_full().h(px(1.)).bg(rgb(theme::RULE)))
                        .into_any_element(),
                    Some((label, enabled, cmd)) => div()
                        .id(("menu-item", i))
                        .h(px(MENU_ITEM_HEIGHT))
                        .mx_1()
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .text_sm()
                        .text_color(rgb(if enabled { theme::FG } else { theme::RULE }))
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(rgb(theme::RAISED)))
                                .on_click(cx.listener(move |this, _, _, cx| this.run_menu(cmd, cx)))
                        })
                        .child(label)
                        .into_any_element(),
                })),
        )
    }

    fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let agent_tab = self.agent_marked();
        let split = self.split_shown().to_vec();
        div()
            .key_context(crate::tooltip::CONTEXT)
            .flex()
            .items_end()
            .gap_1()
            .px_2()
            .pt_1()
            .bg(rgb(theme::BG))
            .children(self.sidebar_tab_view(cx))
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let active = i == self.active && !self.sidebar_shown;
                let title = if t.chrome.title.is_empty() {
                    if t.chrome.loading { "Loading…".to_string() } else { t.chrome.url.clone() }
                } else {
                    t.chrome.title.clone()
                };
                let id = t.id;
                let agents = agent_tab == Some(t.id);
                // On screen in split view: looks open like the active tab.
                let paned = split.contains(&t.id) && !self.sidebar_shown;
                // A popup window shows which tab opened it.
                let title = match t.opener {
                    Some(_) => format!("⧉ {title}"),
                    None => title,
                };
                let icon = match &t.favicon {
                    Some(image) => img(image.clone()).size(px(14.)).flex_none().into_any_element(),
                    None => div()
                        .size(px(14.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(theme::MUTED))
                        .child(if t.chrome.loading { "◌" } else { "○" })
                        .into_any_element(),
                };
                let sound = (t.audio.audible || t.audio.muted || t.view.has_running_audio_context()).then(|| {
                    let muted = t.audio.muted;
                    self.icons.button(("tab-sound", t.id as usize), if muted { "Unmute tab" } else { "Mute tab" }, cx)
                        .flex_none()
                        .px_1()
                        .rounded_sm()
                        .text_color(rgb(if t.audio.audible && !muted { theme::ACCENT } else { theme::MUTED }))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::RULE)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_mute(id, cx);
                        }))
                        .child(if muted { "Unmute" } else if t.audio.audible { "♪" } else { "Mute" })
                });
                div()
                    .id(("tab", t.id as usize))
                    .group("tab")
                    .flex()
                    .items_center()
                    .gap_1()
                    .w(px(190.))
                    .min_w(px(60.))
                    .flex_shrink()
                    .pl_2()
                    .pr_1()
                    .py_1()
                    .rounded_t_md()
                    .text_xs()
                    .bg(rgb(if active || paned { theme::PANE } else { theme::BG }))
                    .text_color(rgb(if active { theme::FG } else { theme::MUTED }))
                    .border_t_2()
                    .border_color(rgb(if agents { theme::ACCENT } else if active || paned { theme::PANE } else { theme::BG }))
                    .when(!active, |d| d.cursor_pointer().hover(|s| s.bg(rgb(theme::RAISED))))
                    // Ctrl+click adds the tab to split view, or takes it out.
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        this.show_page(cx);
                        if ev.modifiers().control {
                            this.toggle_split_member(id, cx);
                        } else if let Some(i) = this.index_of(id) {
                            this.activate(i, cx);
                        }
                    }))
                    // Middle click closes, like Chrome.
                    .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.index_of(id) {
                            this.close_tab(i, cx);
                        }
                    }))
                    .child(icon)
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().truncate().child(SharedString::from(title)))
                    .when(paned, |d| d.child(div().flex_none().text_color(rgb(theme::ACCENT)).child("◫")))
                    // The tab the agent is working in.
                    .when(agents, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px_1()
                                .rounded_sm()
                                .bg(rgb(theme::ACCENT))
                                .text_color(rgb(theme::BG))
                                .child("agent"),
                        )
                    })
                    .when(t.audio.available, |row| row.child(div().id(("tab-playback", id as usize))
                        .px_1().cursor_pointer().hover(|s| s.bg(rgb(theme::RULE)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |pane, _, _, cx| { cx.stop_propagation(); pane.toggle_playback(id, cx); }))
                        .child(if t.audio.playing { "Pause" } else { "Play" })))
                    .children(sound)
                    .child(
                        self.icons.button(("tab-close", t.id as usize), "Close tab", cx)
                            .px_1()
                            .rounded_sm()
                            .text_color(rgb(theme::MUTED))
                            .hover(|s| s.bg(rgb(theme::RULE)).text_color(rgb(theme::FG)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(i) = this.index_of(id) {
                                    this.close_tab(i, cx);
                                }
                            }))
                            .child("×"),
                    )
            }))
            .child(
                self.icons.button("tab-new", "New tab", cx)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .text_color(rgb(theme::MUTED))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG)))
                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)))
                    .child("+"),
            )
    }

    pub fn navigate(&mut self, input: &str, cx: &mut Context<Self>) {
        self.show_page(cx);
        if let Some(v) = self.view() {
            v.navigate(&normalize_address(input));
        }
        cx.notify();
    }

    pub(super) fn take_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.agent_busy {
            return;
        }
        if !self.agent_tab_gone {
            if let Some(i) = self.agent_index() {
                self.show_page(cx);
                self.activate(i, cx);
                window.focus(&self.focus_handle(cx));
            }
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
    fn control_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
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
    fn user_took_over(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        let i = i.unwrap_or(self.active);
        if self.agent_busy && self.agent_driving && self.handoff.is_none() && self.agent_index() == Some(i) {
            cx.emit(AgentControl::TookOver);
        }
    }

    /// Snapshot static, rendered text from the selected tab. Read the URL and
    /// text together so a navigation cannot misattribute a different document.
    pub(super) fn subq_snapshot(&self) -> Option<futures::channel::oneshot::Receiver<Result<serde_json::Value, String>>> {
        Some(self.view()?.evaluate(rail_browser::tools::PAGE_TEXT))
    }

    /// The page's current URL and title.
    pub fn location(&self) -> (String, String) {
        (self.chrome.url.clone(), self.chrome.title.clone())
    }

    /// Bookmarks the current page, or removes its bookmark.
    pub fn toggle_bookmark_current(&mut self, cx: &mut Context<Self>) {
        let (url, title) = (self.chrome.url.clone(), self.chrome.title.clone());
        if site_of(&url).is_some() {
            let label = if title.is_empty() { url.clone() } else { title };
            self.store.toggle_bookmark(&url, &label);
            cx.emit(BrowsingChanged);
            cx.notify();
        }
    }

    /// Puts the current page's site in focus, or takes it out.
    pub fn toggle_focus_current(&mut self, cx: &mut Context<Self>) {
        if let Some(site) = site_of(&self.chrome.url) {
            let label = if self.chrome.title.is_empty() { site.clone() } else { self.chrome.title.clone() };
            self.store.toggle_focus(&site, &label);
            cx.emit(BrowsingChanged);
            cx.notify();
        }
    }

    // ---------------------------------------------------------- input

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.page_focus);
        // In split view, a click in another pane focuses it first.
        let Some((i, x, y)) = self.hit(ev.position) else { return };
        self.user_took_over(Some(i), cx);
        if i != self.active {
            self.activate(i, cx);
        }
        let Some(v) = self.view() else { return };
        v.set_focus(true);
        let Some(button) = map_button(ev.button) else { return };
        self.pressed = self.tabs.get(self.active).map(|t| t.id);
        let v = &self.tabs[self.active].view;
        v.mouse_button(x, y, button, false, ev.click_count, mods(&ev.modifiers));
        if button == rail_browser::MouseButton::Right {
            self.user_right_click = Some((Instant::now(), x, y));
        }
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        // The release goes to the tab the button went down in.
        let i = match self.pressed.take().and_then(|id| self.index_of(id)) {
            Some(i) => i,
            None => match self.hit(ev.position) {
                Some((i, ..)) => i,
                None => return,
            },
        };
        let Some(button) = map_button(ev.button) else { return };
        let (x, y) = self.local_in(i, ev.position);
        self.tabs[i].view.mouse_button(x, y, button, true, ev.click_count, mods(&ev.modifiers));
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        // A drag stays with its tab; otherwise the tab under the pointer.
        let dragging = self.pressed.filter(|_| ev.pressed_button.is_some()).and_then(|id| self.index_of(id));
        let (i, x, y) = match dragging {
            Some(i) => {
                let (x, y) = self.local_in(i, ev.position);
                (i, x, y)
            }
            None => match self.hit(ev.position) {
                Some(hit) => hit,
                None => return,
            },
        };
        self.tabs[i].view.mouse_move(x, y, mods(&ev.modifiers));
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(cx);
        let (dx, dy) = match ev.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(l) => (l.x * PIXELS_PER_LINE, l.y * PIXELS_PER_LINE),
        };
        // Ctrl+wheel zooms, a step per notch (or per notch's worth of
        // touchpad travel), like Chrome.
        if ev.modifiers.control {
            self.zoom_wheel += dy;
            if self.zoom_wheel.abs() >= PIXELS_PER_LINE {
                let dir = if self.zoom_wheel > 0.0 { 1 } else { -1 };
                self.zoom_wheel = 0.0;
                self.zoom(dir, cx);
            }
            return;
        }
        let Some((i, x, y)) = self.hit(ev.position) else { return };
        self.tabs[i].view.wheel(x, y, dx, dy, mods(&ev.modifiers));
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.user_took_over(None, cx);
        if self.menu.is_some() {
            self.close_menu(cx);
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        let Some(v) = self.view() else { return };
        let k = &ev.keystroke;
        // Off-screen pages don't leave fullscreen on Escape by themselves
        // (in Chrome the browser window does it), so the pane does.
        if k.key == "escape" && v.is_fullscreen() {
            v.exit_fullscreen();
            cx.stop_propagation();
            return;
        }
        if std::env::var_os("UNIBROW_DEBUG_KEYS").is_some() {
            eprintln!("page key down: key={:?} char={:?} mods={:?}", k.key, k.key_char, k.modifiers);
        }
        if self.preedit != 0 && k.key_char.is_some() {
            return; // GPUI commits through EntityInputHandler after key dispatch.
        }
        let handled = v.key(&KeyInput {
            layout: cx.keyboard_layout().name(),
            key: &k.key,
            text: k.key_char.as_deref(),
            modifiers: mods(&k.modifiers),
            down: true,
        });
        if handled {
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.view() else { return };
        let k = &ev.keystroke;
        if v.key(&KeyInput { layout: cx.keyboard_layout().name(), key: &k.key, text: None, modifiers: mods(&k.modifiers), down: false }) {
            cx.stop_propagation();
        }
    }

    // --------------------------------------------------------- views

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = |button: gpui::Stateful<gpui::Div>, label: &'static str, enabled: bool| {
            button
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .text_sm()
                .text_color(rgb(if enabled { theme::FG } else { theme::RULE }))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(theme::RAISED))))
                .child(label)
        };
        let loading = self.chrome.loading;
        div()
            .key_context(crate::tooltip::CONTEXT)
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_2()
            .bg(rgb(theme::PANE))
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(self.history_button(nav(self.icons.button("back", "Back", cx), "←", self.chrome.can_go_back), true, cx))
            .child(self.history_button(
                nav(self.icons.button("forward", "Forward", cx), "→", self.chrome.can_go_forward),
                false,
                cx,
            ))
            .child(nav(
                self.icons.button("reload", if loading { "Stop loading" } else { "Reload" }, cx),
                if loading { "✕" } else { "↻" },
                !self.tabs.is_empty(),
            )
            .on_click(cx.listener(
                move |this, _, _, _| {
                    if let Some(v) = this.view() {
                        if loading { v.stop() } else { v.reload() }
                    }
                },
            )))
            .child(div().flex_1().min_w(px(0.)).child(self.address.clone()))
            .children(self.zoom_badge(cx))
            .child(self.reader_button(cx))
            .child(self.screenshot_button(cx))
            .child(self.split_button(cx))
            // Nothing to bookmark or focus on the app's own pages.
            .when(!rail_browser::app_pages::is_app_page(&self.chrome.url), |d| {
                d.child(self.bookmark_button(cx)).child(self.focus_button(cx))
            })
            .children(self.downloads_button(cx))
    }

    /// Back or Forward: a click goes one step; a right click or a long
    /// press lists the tab's history that way (3.3).
    fn history_button(&self, button: gpui::Stateful<gpui::Div>, back: bool, cx: &mut Context<Self>) -> impl IntoElement {
        button
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                let at = Instant::now();
                this.nav_press = Some((back, at));
                this.nav_long_fired = false;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LONG_PRESS).await;
                    let _ = this.update(cx, |pane, cx| {
                        if pane.nav_press == Some((back, at)) {
                            pane.nav_press = None;
                            pane.nav_long_fired = true;
                            pane.open_nav_menu(back, cx);
                        }
                    });
                })
                .detach();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.nav_press = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.nav_press = None))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.open_nav_menu(back, cx)))
            .on_click(cx.listener(move |this, _, _, _| {
                // The press already showed the list.
                if std::mem::take(&mut this.nav_long_fired) {
                    return;
                }
                if let Some(v) = this.view() {
                    if back { v.go_back() } else { v.go_forward() }
                }
            }))
    }

    /// Shows the active tab's history behind (`back`) or ahead of the
    /// current page, nearest first.
    fn open_nav_menu(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let h = t.view.history();
        let label = |i: usize| {
            let e = &h.entries[i];
            let text = if e.title.trim().is_empty() { e.url.clone() } else { e.title.clone() };
            text.chars().take(80).collect::<String>()
        };
        let items: Vec<(usize, String)> = if back {
            (0..h.current.min(h.entries.len())).rev().take(NAV_MENU_ITEMS).map(|i| (i, label(i))).collect()
        } else {
            (h.current + 1..h.entries.len()).take(NAV_MENU_ITEMS).map(|i| (i, label(i))).collect()
        };
        debug(|| format!("history menu ({}) for tab {}: {} entries, current {}, items {items:?}", if back { "back" } else { "forward" }, t.id, h.entries.len(), h.current));
        self.nav_menu = (!items.is_empty()).then(|| NavMenu { back, tab_id: t.id, items });
        cx.notify();
    }

    /// Goes straight to history entry `index` of tab `tab_id`, however many
    /// steps away. DevTools numbers the entries the same way Chromium's
    /// list does and jumps by entry id.
    fn jump_history(&mut self, tab_id: u32, index: usize, cx: &mut Context<Self>) {
        self.nav_menu = None;
        let Some(t) = self.tabs.iter().find(|t| t.id == tab_id) else { return };
        let list = t.view.cdp_call("Page.getNavigationHistory", serde_json::json!({}));
        cx.spawn(async move |this, cx| {
            let entry = list.await.ok().and_then(Result::ok).and_then(|v| v["entries"].get(index)?["id"].as_i64());
            let _ = this.update(cx, |pane, cx| {
                let (Some(entry), Some(t)) = (entry, pane.tabs.iter().find(|t| t.id == tab_id)) else {
                    eprintln!("pane: history entry {index} of tab {tab_id} is gone");
                    return;
                };
                debug(|| format!("history jump in tab {tab_id} to entry {index} (id {entry})"));
                drop(t.view.cdp_call("Page.navigateToHistoryEntry", serde_json::json!({"entryId": entry})));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The Back/Forward history list, under its button.
    fn nav_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.nav_menu.as_ref()?;
        if self.tabs.get(self.active).map(|t| t.id) != Some(m.tab_id) {
            return None;
        }
        let tab_id = m.tab_id;
        Some(
            div()
                .id("history-menu")
                .absolute()
                .top(px(2.))
                .left(px(if m.back { 8. } else { 40. }))
                .w(px(NAV_MENU_WIDTH))
                .py_1()
                .rounded_md()
                .bg(rgb(theme::PANE))
                .border_1()
                .border_color(rgb(theme::RULE))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.nav_menu = None;
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .children(m.items.iter().map(|(index, label)| {
                    let index = *index;
                    div()
                        .id(("history-item", index))
                        .h(px(MENU_ITEM_HEIGHT))
                        .mx_1()
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .text_sm()
                        .text_color(rgb(theme::FG))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::RAISED)))
                        .on_click(cx.listener(move |this, _, _, cx| this.jump_history(tab_id, index, cx)))
                        .child(div().min_w(px(0.)).truncate().child(SharedString::from(label.clone())))
                })),
        )
    }

    /// The page's zoom when it isn't 100%; clicking resets it.
    fn zoom_badge(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let t = self.tabs.get(self.active)?;
        if t.zoom.abs() < 1e-6 {
            return None;
        }
        let percent = (zoom_factor(t.zoom) * 100.0).round();
        Some(
            self.icons.button("zoom-reset", "Reset zoom", cx)
                .h(px(28.))
                .flex()
                .items_center()
                .px_2()
                .rounded_md()
                .text_xs()
                .border_1()
                .border_color(rgb(theme::RULE))
                .text_color(rgb(theme::MUTED))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG)))
                .on_click(cx.listener(|this, _, _, cx| this.zoom(0, cx)))
                .child(SharedString::from(format!("{percent}%"))),
        )
    }

    fn reader_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.chrome.reader_of.is_some();
        let can = on || self.chrome.url.starts_with("http://") || self.chrome.url.starts_with("https://");
        div()
            .id("reader-view")
            .h(px(28.))
            .flex()
            .items_center()
            .px_2()
            .rounded_md()
            .text_xs()
            .border_1()
            .border_color(rgb(if on { theme::ACCENT } else { theme::RULE }))
            .text_color(rgb(if !can {
                theme::RULE
            } else if on {
                theme::ACCENT
            } else {
                theme::MUTED
            }))
            .when(can, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_reader(cx)))
            })
            .child(if on { "Exit reader" } else { "Reader" })
    }

    fn downloads_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let all: Vec<_> = self.tabs.iter().flat_map(|t| t.view.downloads()).collect();
        if all.is_empty() {
            return None;
        }
        let active = all.iter().filter(|d| !d.complete && !d.canceled).count();
        let label = if active > 0 { format!("↓ {active}") } else { format!("↓ {}", all.len()) };
        Some(
            self.icons.button("downloads", if self.downloads_open { "Hide downloads" } else { "Show downloads" }, cx)
                .h(px(28.))
                .flex()
                .items_center()
                .px_2()
                .rounded_md()
                .text_xs()
                .border_1()
                .border_color(rgb(if active > 0 { theme::ACCENT } else { theme::RULE }))
                .text_color(rgb(theme::FG))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::RAISED)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.downloads_open = !this.downloads_open;
                    cx.notify();
                }))
                .child(label),
        )
    }

    /// The find bar (Ctrl+F) and the downloads list, under the toolbar.
    fn panels(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let find = self.find_open.then(|| {
            let count = self
                .view()
                .and_then(|v| v.find_result())
                .map(|(n, i)| if n == 0 { "No matches".to_string() } else { format!("{i} of {n}") })
                .unwrap_or_default();
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .bg(rgb(theme::PANE))
                .border_b_1()
                .border_color(rgb(theme::RULE))
                .child(div().w(px(280.)).child(self.find_input.clone()))
                .child(div().text_xs().text_color(rgb(theme::MUTED)).child(count))
                .child(
                    self.icons.button("find-close", "Close find", cx)
                        .px_2()
                        .rounded_sm()
                        .text_sm()
                        .text_color(rgb(theme::MUTED))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::RAISED)))
                        .on_click(cx.listener(|this, _, _, cx| this.close_find(cx)))
                        .child("×"),
                )
        });
        let downloads = self.downloads_open.then(|| {
            let all: Vec<_> = self.tabs.iter().flat_map(|t| t.view.downloads()).collect();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .bg(rgb(theme::PANE))
                .border_b_1()
                .border_color(rgb(theme::RULE))
                .children(all.into_iter().rev().take(8).map(|d| {
                    let status = if d.complete {
                        "done".to_string()
                    } else if d.canceled {
                        "failed".to_string()
                    } else {
                        format!("{}%", d.percent.max(0))
                    };
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(div().flex_1().min_w(px(0.)).truncate().text_color(rgb(theme::FG)).child(d.name))
                        .child(div().text_color(rgb(theme::MUTED)).child(status))
                }))
                .child(
                    div()
                        .id("downloads-folder")
                        .text_xs()
                        .text_color(rgb(theme::ACCENT))
                        .cursor_pointer()
                        .on_click(|_, _, _| {
                            let _ = std::process::Command::new("xdg-open").arg(rail_browser::downloads_dir()).spawn();
                        })
                        .child(SharedString::from(format!("Open folder: {}", rail_browser::downloads_dir().display()))),
                )
        });
        div().flex().flex_col().children(find).children(downloads)
    }

    /// Saves a picture of the page (and copies it). The icon is a small
    /// camera drawn with boxes, so it doesn't depend on the font.
    fn screenshot_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can = self.view().is_some();
        let ink = rgb(if can { theme::MUTED } else { theme::RULE });
        self.icons.button("screenshot-page", "Screenshot", cx)
            .w(px(28.))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .when(can, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(|this, _, _, cx| this.take_screenshot(cx)))
            })
            .child(
                div()
                    .relative()
                    .w(px(16.))
                    .h(px(12.))
                    .border_1()
                    .border_color(ink)
                    .rounded(px(3.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().w(px(6.)).h(px(6.)).border_1().border_color(ink).rounded_full())
                    .child(div().absolute().top(px(-3.)).left(px(3.)).w(px(5.)).h(px(2.)).bg(ink).rounded_sm()),
            )
    }

    fn bookmark_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can = site_of(&self.chrome.url).is_some();
        let marked = can
            && *self.kept_marked.get(self.store.revision(), &self.chrome.url, || self.store.is_bookmarked(&self.chrome.url));
        self.icons.button("bookmark-page", if marked { "Remove bookmark" } else { "Bookmark this page" }, cx)
            .w(px(28.))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .text_base()
            .text_color(rgb(if !can {
                theme::RULE
            } else if marked {
                theme::WARN
            } else {
                theme::MUTED
            }))
            .when(can, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_bookmark_current(cx)))
            })
            .child(if marked { "★" } else { "☆" })
    }

    fn focus_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let site = site_of(&self.chrome.url);
        let focused = site
            .as_deref()
            .is_some_and(|s| *self.kept_focused.get(self.store.revision(), s, || self.store.is_focused(s)));
        div()
            .id("focus-site")
            .flex()
            .items_center()
            .gap_1()
            .h(px(28.))
            .px_2()
            .rounded_md()
            .text_xs()
            .border_1()
            .border_color(rgb(if focused { theme::ACCENT } else { theme::RULE }))
            .text_color(rgb(if site.is_none() {
                theme::RULE
            } else if focused {
                theme::ACCENT
            } else {
                theme::MUTED
            }))
            .when(site.is_some(), |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_focus_current(cx)))
            })
            .child(if focused { "● In focus" } else { "◎ Focus" })
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.retired.drain(..) {
            let _ = window.drop_image(old);
        }
        let geometry = self.geometry.clone();
        let split = !self.split_shown().is_empty();
        // The app's own pages: the app's background until a real frame of
        // the loaded page arrives, never Chromium's first white one.
        let painted = self.tabs.get(self.active).is_some_and(|t| t.painted);
        let cover = !split && rail_browser::app_pages::is_app_page(&self.chrome.url) && !painted;
        // In split view each pane paints its own tab (split.rs).
        let image = if cover || split { None } else { self.tabs.get(self.active).and_then(|t| t.image.clone()) };
        let popup = if split { None } else { self.popup.clone() };
        let cursor = match self.chrome.cursor {
            Cursor::Arrow => CursorStyle::Arrow,
            Cursor::Pointer => CursorStyle::PointingHand,
            Cursor::Text => CursorStyle::IBeam,
            Cursor::Wait => CursorStyle::Arrow,
            Cursor::Crosshair => CursorStyle::Crosshair,
            Cursor::Move => CursorStyle::ClosedHand,
            Cursor::NotAllowed => CursorStyle::OperationNotAllowed,
            Cursor::ResizeColumn => CursorStyle::ResizeLeftRight,
            Cursor::ResizeRow => CursorStyle::ResizeUpDown,
        };
        // The agent's rect is in CSS pixels; at page zoom Z each is Z of
        // ours. It's drawn over its tab wherever that is on screen.
        let lit = self.highlight.as_ref().and_then(|(tab, ..)| self.index_of(*tab)).filter(|i| self.on_screen(self.tabs[*i].id));
        let z = lit.map(|i| zoom_factor(self.tabs[i].zoom) as f32).unwrap_or(1.0);
        let (ox, oy) = lit.and_then(|i| self.page_origin(i)).unwrap_or((0.0, 0.0));
        let highlight = self.highlight.as_ref().filter(|_| lit.is_some()).map(|(_, r, label, _)| {
            let (x, y) = (ox + r.x as f32 * z, oy + r.y as f32 * z);
            let (w, h) = ((r.width as f32 * z).max(4.), (r.height as f32 * z).max(4.));
            vec![
                div()
                    .absolute()
                    .left(px(x - 2.))
                    .top(px(y - 2.))
                    .w(px(w + 4.))
                    .h(px(h + 4.))
                    .border_2()
                    .rounded_sm()
                    .border_color(rgb(theme::ACCENT))
                    .bg(gpui::rgba(0x5fc8c022))
                    .into_any_element(),
                div()
                    .absolute()
                    .left(px(x - 2.))
                    .top(px((y - 22.).max(0.)))
                    .px_1()
                    .rounded_sm()
                    .bg(rgb(theme::ACCENT))
                    .text_xs()
                    .text_color(rgb(theme::BG))
                    .child(SharedString::from(label.clone()))
                    .into_any_element(),
            ]
        });
        let input = cx.entity();
        let page_focus = self.page_focus.clone();
        div()
            .id("page")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .bg(rgb(if cover || split { theme::BG } else { 0xffffff }))
            .track_focus(&self.page_focus)
            .key_context("WebPage")
            .on_drop(cx.listener(|pane, files: &gpui::ExternalPaths, window, cx| {
                if let Some((i, x, y)) = pane.hit(window.mouse_position()) {
                    pane.drop_files(i, x, y, files.paths(), cx);
                }
            }))
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .child(
                canvas(
                    move |bounds, window, _| {
                        geometry.set(Geometry { bounds: Some(bounds), scale: window.scale_factor() });
                    },
                    // Frames are device pixels, drawn at logical size.
                    move |bounds, _, window, cx| {
                        window.handle_input(&page_focus, gpui::ElementInputHandler::new(bounds, input), cx);
                        split::paint_frame(bounds, image, popup, window);
                    },
                )
                .size_full(),
            )
            .children(self.split_panes(cx))
            .children(highlight.into_iter().flatten())
            .child({
                // The focused tab's own overlays sit over its pane.
                let mut own: Vec<gpui::AnyElement> = Vec::new();
                own.extend(self.dialog_card(cx).map(|e| e.into_any_element()));
                own.extend(self.permission_card(cx).map(|e| e.into_any_element()));
                own.extend(self.crash_overlay(cx).map(|e| e.into_any_element()));
                self.over_focused(own)
            })
            .children(self.code_card_view(cx))
            .child(self.over_focused(self.context_menu_view(cx).map(|e| e.into_any_element()).into_iter().collect()))
            .children(self.nav_menu_view(cx))
            .children(self.notice.as_ref().map(|(text, _)| {
                div()
                    .absolute()
                    .bottom(px(12.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(rgb(theme::PANE))
                            .border_1()
                            .border_color(rgb(theme::RULE))
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child(SharedString::from(text.clone())),
                    )
            }))
    }
}

impl BrowserPane {
    fn finish_handoff(&mut self, done: bool, cx: &mut Context<Self>) {
        if let Some(reply) = self.handoff.take().and_then(|h| h.reply) {
            let _ = reply.send(Ok(done));
        }
        // The code was for this handoff; don't leave it on screen.
        self.code_card = None;
        cx.notify();
    }

    /// Puts the code into the page's code field (the user's click).
    fn fill_code(&mut self, cx: &mut Context<Self>) {
        let (Some(shown), Some(view)) = (self.code_card.as_ref(), self.view()) else { return };
        let code = serde_json::to_string(&shown.card.code).unwrap_or_default();
        let (tx, rx) = futures::channel::oneshot::channel();
        view.cdp(
            "Runtime.evaluate",
            serde_json::json!({"expression": format!("({FILL_CODE_JS})({code})"), "returnByValue": true}),
            tx,
        );
        cx.spawn(async move |this, cx| {
            let how = rx.await.ok().and_then(|r| r.ok()).and_then(|v| v["result"]["value"].as_str().map(str::to_string));
            let _ = this.update(cx, |pane, cx| {
                if let Some(shown) = pane.code_card.as_mut() {
                    shown.status = Some(match how.as_deref() {
                        Some("none") | None => "No code field found on this page. Use Copy and paste it in.".into(),
                        _ => "Filled in. Check it, submit the form, then press Done.".into(),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The code from the user's email, big enough to read, with Copy and
    /// Fill. Only the user sees it; the agent is told it was shown.
    fn code_card_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let shown = self.code_card.as_ref()?;
        let sender = shown.card.from.split('<').next().unwrap_or("").trim().trim_matches('"').to_string();
        let sender = if sender.is_empty() { shown.card.from.clone() } else { sender };
        let mins = (chrono::Utc::now().timestamp() - shown.card.received).max(0) / 60;
        let age = match mins {
            0 => "just now".to_string(),
            1 => "1 minute ago".to_string(),
            n => format!("{n} minutes ago"),
        };
        // "482913" reads as "482 913".
        let code = &shown.card.code;
        let spaced = if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.clone() };
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        let copy_code = code.clone();
        Some(
            div()
                .absolute()
                .top(px(8.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(theme::PANE))
                        .border_1()
                        .border_color(rgb(theme::ACCENT))
                        .shadow_lg()
                        .child(div().text_xs().text_color(rgb(theme::MUTED)).child(format!("Code from {sender} · {age}")))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(div().text_2xl().font_family("monospace").text_color(rgb(theme::FG)).child(spaced))
                                .child(button("code-copy", "Copy", false).on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy_code.clone()));
                                    if let Some(s) = this.code_card.as_mut() {
                                        s.status = Some("Copied. Paste it into the code field.".into());
                                    }
                                    cx.notify();
                                })))
                                .child(button("code-fill", "Fill the code field", true).on_click(cx.listener(|this, _, _, cx| this.fill_code(cx))))
                                .child(
                                    self.icons.button("code-dismiss", "Hide code", cx)
                                        .px_1()
                                        .text_color(rgb(theme::MUTED))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.code_card = None;
                                            cx.notify();
                                        }))
                                        .child("×"),
                                ),
                        )
                        .children(shown.status.clone().map(|t| div().text_xs().text_color(rgb(theme::ACCENT)).child(t))),
                ),
        )
    }

    /// A site asks for the camera, microphone, location or notifications
    /// (4.2). Only these buttons answer it; the agent has no way to.
    fn permission_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = self.chrome.permission.clone()?;
        let what = rail_browser::permissions::describe(&p.kinds);
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        let answer = |allow: bool| {
            cx.listener(move |this: &mut Self, _, _, cx| {
                if let Some(v) = this.view() {
                    v.answer_permission(allow, true);
                }
                cx.notify();
            })
        };
        Some(
            div().absolute().top(px(64.)).left_0().right_0().flex().justify_center().child(
                div()
                    .w(px(420.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_md()
                    .bg(rgb(theme::PANE))
                    .border_1()
                    .border_color(rgb(theme::WARN))
                    .shadow_lg()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::WARN))
                            .child(format!("Permission request · {} profile", crate::profile_label())),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::FG))
                            .child(SharedString::from(format!("{} wants to use your {what}.", p.origin))),
                    )
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                        "Your answer is remembered for this site; change it under Focus › Site permissions. \
                         Agents can't answer this for you.",
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(button("permission-deny", "Deny", false).on_click(answer(false)))
                            .child(button("permission-allow", "Allow", true).on_click(answer(true))),
                    ),
            ),
        )
    }

    /// The page's JavaScript dialog, shown to the user as a card.
    fn dialog_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let d = self.chrome.dialog.clone()?;
        let title = match d.kind.as_str() {
            "confirm" => "The page asks you to confirm",
            "prompt" => "The page asks for input",
            "beforeunload" => "Leave this page?",
            _ => "The page says",
        };
        let has_cancel = d.kind != "alert";
        let default_text = d.default_text.clone();
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        Some(
            div()
                .absolute()
                .top(px(64.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(420.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded_md()
                        .bg(rgb(theme::PANE))
                        .border_1()
                        .border_color(rgb(theme::WARN))
                        .shadow_lg()
                        .child(div().text_xs().text_color(rgb(theme::WARN)).child(title))
                        .child(div().text_sm().text_color(rgb(theme::FG)).child(SharedString::from(d.message.clone())))
                        .when(d.kind == "prompt" && !d.default_text.is_empty(), |c| {
                            c.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::MUTED))
                                    .child(SharedString::from(format!("OK sends: “{}”", d.default_text))),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .when(has_cancel, |r| {
                                    r.child(button("dialog-cancel", "Cancel", false).on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if let Some(v) = this.view() {
                                                v.answer_dialog(false, None);
                                            }
                                            cx.notify();
                                        },
                                    )))
                                })
                                .child(button("dialog-ok", "OK", true).on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(v) = this.view() {
                                        v.answer_dialog(true, Some(&default_text));
                                    }
                                    cx.notify();
                                }))),
                        ),
                ),
        )
    }
}

impl BrowserPane {
    /// One `UNIBROW_TEST_PANE` step, done the way the user's input would
    /// do it, with the outcome logged to stderr. Steps: `zoom+`, `zoom-`,
    /// `zoom0`, `zoom:<percent>`, `click:X:Y`, `rclick:X:Y` (page pixels), `type:<text>`, `userclick:X:Y`
    /// (a click that counts as the user taking over), `menu:<label>`,
    /// `reader`, `mute`, `tab:<n>`, `wait`, `log`, `newtab` (Ctrl+T), `open:<address>`
    /// (typed in the address bar), `visits` (the history's URLs), `histmenu:back|forward` (the
    /// Back/Forward history list), `histpick:<n>` (its nth entry, nearest
    /// first), `shot:<name>`, `agentshot:<name>` (a frame of the agent's tab
    /// while it's in the background), and split view's `ctrltab:<n>`,
    /// `splitbutton`, `areaclick:X:Y` and `alongsideclick:X:Y` (wait for
    /// the agent to work in the other pane before clicking).
    fn run_test_step(&mut self, step: &str, cx: &mut Context<Self>) {
        let (name, arg) = step.split_once(':').unwrap_or((step, ""));
        let xy = || {
            let mut it = arg.split(':').filter_map(|v| v.parse::<f32>().ok());
            Some((it.next()?, it.next()?))
        };
        eprintln!("pane test: {step}");
        match name {
            "dropfile" => self.drop_files(self.active, 60., 60., &[arg.into()], cx),
            "print" => self.print_page(None, cx),
            "zoom+" => self.zoom(1, cx),
            "zoom-" => self.zoom(-1, cx),
            "zoom0" => self.zoom(0, cx),
            "zoom" => {
                // zoom:150 sets the active site's zoom to 150% at once.
                if let (Ok(percent), Some(t)) = (arg.parse::<f64>(), self.tabs.get(self.active)) {
                    let key = zoom_key(&t.chrome.url);
                    debug(|| format!("zoom {key} to {percent}%"));
                    self.site_zoom.insert(key, zoom_level_for(percent / 100.0));
                }
            }
            "click" | "rclick" | "userclick" => {
                // userclick: the user clicking their page while the agent
                // works, which stops the agent if it's working in that tab.
                if name == "userclick" {
                    self.user_took_over(None, cx);
                }
                if let (Some(v), Some((x, y))) = (self.view(), xy()) {
                    let b = if name == "rclick" { rail_browser::MouseButton::Right } else { rail_browser::MouseButton::Left };
                    v.set_focus(true);
                    v.mouse_move(x, y, Modifiers::default());
                    v.mouse_button(x, y, b, false, 1, Modifiers::default());
                    v.mouse_button(x, y, b, true, 1, Modifiers::default());
                    if name == "rclick" {
                        self.user_right_click = Some((Instant::now(), x, y));
                    }
                }
            }
            // clicksel:<css selector>: a left click in the middle of that
            // element of the active page, like the user's.
            "clicksel" => {
                let Some(t) = self.tabs.get(self.active) else { return };
                let (id, zoom) = (t.id, zoom_factor(t.zoom) as f32);
                let sel = serde_json::to_string(arg).unwrap_or_default();
                let rx = t.view.evaluate(&format!(
                    "(() => {{ const e = document.querySelector({sel}); if (!e) return null; \
                     const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
                ));
                let step = step.to_string();
                cx.spawn(async move |this, cx| {
                    let at = rx.await.ok().and_then(Result::ok).and_then(|v| {
                        let a = v["result"]["value"].as_array()?.clone();
                        Some((a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32))
                    });
                    let _ = this.update(cx, |pane, _| {
                        let (Some((x, y)), Some(t)) = (at, pane.tabs.iter().find(|t| t.id == id)) else {
                            eprintln!("pane test: {step}: no such element");
                            return;
                        };
                        let (x, y) = (x * zoom, y * zoom);
                        eprintln!("pane test: {step}: clicking at {x:.0},{y:.0}");
                        let m = Modifiers::default();
                        t.view.set_focus(true);
                        t.view.mouse_move(x, y, m);
                        t.view.mouse_button(x, y, rail_browser::MouseButton::Left, false, 1, m);
                        t.view.mouse_button(x, y, rail_browser::MouseButton::Left, true, 1, m);
                    });
                })
                .detach();
            }
            "menu" => {
                let found = self.menu.as_ref().and_then(|m| {
                    let chrome = &self.tabs.iter().find(|t| t.id == m.tab_id)?.chrome;
                    menu_entries(&m.info, chrome).into_iter().flatten().find(|(l, e, _)| *e && l.eq_ignore_ascii_case(arg))
                });
                match found {
                    Some((_, _, cmd)) => self.run_menu(cmd, cx),
                    None => eprintln!("pane test: no enabled menu item {arg:?} (menu open: {})", self.menu.is_some()),
                }
            }
            "playpause" => {
                if let Some(t) = self.tabs.get(self.active) { self.toggle_playback(t.id, cx); }
            }
            "reader" => self.toggle_reader(cx),
            "screenshot" => self.take_screenshot(cx),
            // Types text into the focused field (as committed keyboard input).
            "type" => {
                if let Some(v) = self.view() {
                    v.insert_text(arg);
                }
            }
            "newtab" => {
                // What Ctrl+T does, without the window focus.
                if self.open_tab(HOME, true, cx).is_ok() {
                    self.address.update(cx, |a, cx| a.set_text("", cx));
                }
                eprintln!("pane test: new tab, address bar {:?}", self.address.read(cx).text());
            }
            "open" => {
                // What typing an address and Enter does.
                self.navigate(arg, cx);
            }
            "visits" => {
                let q = browsing::HistoryQuery { text: None, site: None, since_days: None, limit: 50 };
                let urls: Vec<String> = self.store.history(&q).into_iter().map(|v| v.url).collect();
                eprintln!("pane test: visits={} {urls:?}", urls.len());
            }
            // Waits for a code card, then presses Fill.
            "fillcode" => {
                if self.code_card.is_some() {
                    self.fill_code(cx);
                } else {
                    self.test_steps.push_front(step.to_string());
                }
            }
            // Waits for a handoff, then presses Done.
            "handoffdone" => {
                if self.handoff.is_some() {
                    self.finish_handoff(true, cx);
                } else {
                    self.test_steps.push_front(step.to_string());
                }
            }
            // What Escape does over a fullscreen page.
            "esc" => {
                if let Some(v) = self.view().filter(|v| v.is_fullscreen()) {
                    v.exit_fullscreen();
                }
            }
            "js" | "jsfile" => {
                // js:<expression> evaluates in the active page and logs the
                // value (steps are split on ';', so keep it to one
                // expression); jsfile:<path> evaluates a file's script.
                let script = if name == "js" { arg.to_string() } else { std::fs::read_to_string(arg).unwrap_or_default() };
                if let Some(v) = self.view() {
                    let rx = v.evaluate(&script);
                    cx.spawn(async move |_, _| {
                        let out = match rx.await {
                            Ok(Ok(v)) => match &v["result"]["value"] {
                                serde_json::Value::String(s) => s.clone(),
                                serde_json::Value::Null => v.to_string(),
                                other => other.to_string(),
                            },
                            Ok(Err(e)) => format!("error: {e}"),
                            Err(_) => "error: no reply".into(),
                        };
                        eprintln!("pane test: js => {out}");
                    })
                    .detach();
                }
            }
            "shot" => {
                self.test_shot = Some(if arg.is_empty() { "shot".into() } else { arg.to_string() });
                if let Some(v) = self.view() {
                    v.invalidate();
                }
            }
            "agentshot" => {
                match self.agent_index().filter(|i| *i != self.active) {
                    Some(i) => {
                        self.test_agent_shot = Some(if arg.is_empty() { "agentshot".into() } else { arg.to_string() });
                        self.tabs[i].view.invalidate();
                    }
                    None => eprintln!("pane test: the agent isn't working in a background tab"),
                }
            }
            "histmenu" => {
                self.open_nav_menu(arg != "forward", cx);
                let items = self.nav_menu.as_ref().map(|m| m.items.clone());
                eprintln!("pane test: history menu {arg}: {items:?}");
            }
            "histpick" => {
                let pick = arg.parse::<usize>().ok().and_then(|n| {
                    let m = self.nav_menu.as_ref()?;
                    m.items.get(n).map(|(index, label)| (m.tab_id, *index, label.clone()))
                });
                match pick {
                    Some((tab_id, index, label)) => {
                        eprintln!("pane test: history jump to entry {index} ({label})");
                        self.jump_history(tab_id, index, cx);
                    }
                    None => eprintln!("pane test: no history menu item {arg}"),
                }
            }
            "mute" => {
                if let Some(id) = self.tabs.get(self.active).map(|t| t.id) {
                    self.toggle_mute(id, cx);
                }
            }
            "tab" => {
                if let Ok(i) = arg.parse::<usize>() {
                    self.activate(i, cx);
                }
            }
            // Split view (split.rs): ctrltab:<n> is a Ctrl+click on the nth
            // tab, splitbutton the toolbar button, areaclick:X:Y a click at
            // that point of the page area (whichever pane it's in).
            "ctrltab" => {
                if let Some(id) = arg.parse::<usize>().ok().and_then(|i| self.tabs.get(i)).map(|t| t.id) {
                    self.toggle_split_member(id, cx);
                }
            }
            "splitbutton" => self.toggle_split(cx),
            "areaclick" | "alongsideclick" => {
                let agent_in_other_pane = self.agent_index().is_some_and(|i| {
                    i != self.active && self.split_shown().contains(&self.tabs[i].id)
                });
                if name == "alongsideclick" && !(self.agent_busy && self.agent_driving && agent_in_other_pane) {
                    self.test_steps.push_front(step.to_string());
                    return;
                }
                let origin = self.geometry.get().bounds.map(|b| b.origin).unwrap_or_default();
                let Some((x, y)) = xy() else { return };
                match self.hit(point(origin.x + px(x), origin.y + px(y))) {
                    Some((i, lx, ly)) => {
                        self.user_took_over(Some(i), cx);
                        if i != self.active {
                            self.activate(i, cx);
                        }
                        let v = &self.tabs[self.active].view;
                        let b = rail_browser::MouseButton::Left;
                        v.set_focus(true);
                        v.mouse_move(lx, ly, Modifiers::default());
                        v.mouse_button(lx, ly, b, false, 1, Modifiers::default());
                        v.mouse_button(lx, ly, b, true, 1, Modifiers::default());
                        eprintln!("pane test: areaclick went to tab {} at {lx:.0},{ly:.0}", self.tabs[self.active].id);
                    }
                    None => eprintln!("pane test: areaclick hit no page"),
                }
            }
            "log" => {
                for (i, t) in self.tabs.iter().enumerate() {
                    let st = t.view.page_state();
                    let url: String = t.chrome.url.chars().take(90).collect();
                    eprintln!(
                        "pane test: tab {i} id={} active={} agent={} opener={:?} visibility={:?} url={url} title={:?} zoom={:.0}% css={}x{} favicon={:?} audible={} muted={} reader_of={:?}",
                        t.id,
                        i == self.active,
                        Some(i) == self.agent_index() && self.agent_tab.is_some(),
                        t.opener,
                        t.view.visibility(),
                        t.chrome.title,
                        zoom_factor(t.zoom) * 100.0,
                        st.width,
                        st.height,
                        t.favicon.as_ref().map(|f| f.size(0)),
                        t.audio.audible,
                        t.audio.muted,
                        t.chrome.reader_of,
                    );
                }
                let painted = self.tabs.get(self.active).is_some_and(|t| t.painted);
                eprintln!("pane test: painted_since_load={painted} split={:?}", self.split_shown());
                let menu = self.menu.as_ref().map(|m| (m.x, m.y, m.info.clone()));
                eprintln!("pane test: menu={menu:?} notice={:?}", self.notice.as_ref().map(|n| &n.0));
            }
            _ => {}
        }
    }
}

impl BrowserPane {
    /// Whether the page fills the window (a fullscreen video).
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Follows the active tab into and out of fullscreen.
    fn follow_fullscreen(&mut self, cx: &mut Context<Self>) {
        let want = self.chrome.fullscreen;
        if want != self.fullscreen {
            debug(|| format!("page fullscreen {want}"));
            self.fullscreen = want;
            cx.emit(FullscreenChanged);
        }
    }

    /// The window goes fullscreen with the page (unless it already was)
    /// and comes back after.
    fn sync_window_fullscreen(&mut self, window: &mut Window) {
        if self.fullscreen && !self.window_fullscreened && !window.is_fullscreen() {
            self.window_fullscreened = true;
            window.toggle_fullscreen();
        } else if !self.fullscreen && std::mem::take(&mut self.window_fullscreened) && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }
}

impl Focusable for BrowserPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.page_focus.clone()
    }
}

impl Render for BrowserPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .debug_selector(|| "browser-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .bg(rgb(theme::BG));
        root = root.children(self.control_bar(cx));
        if let Some(reason) = &self.unavailable {
            return root.child(
                div().flex().flex_1().justify_center().items_center().child(
                    div()
                        .max_w(px(520.))
                        .p_4()
                        .text_sm()
                        .text_color(rgb(theme::ERROR))
                        .child(SharedString::from(format!("The browser couldn't start: {reason}"))),
                ),
            );
        }
        self.sync_window_fullscreen(window);
        if self.fullscreen {
            return root.child(self.page(window, cx));
        }
        root = root.child(self.tab_strip(cx));
        // Popped out and selected: the sidebar in place of the page.
        if let Some(body) = self.sidebar_tab_body() {
            return root.child(body);
        }
        root = root.child(self.toolbar(cx)).child(self.panels(cx));
        if let Some(err) = &self.chrome.load_error {
            root = root.child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .bg(rgb(theme::RAISED))
                    .text_color(rgb(theme::ERROR))
                    .child(SharedString::from(format!("Couldn't load the page: {err}"))),
            );
        }
        root.children(self.auth_bar(cx)).child(self.page(window, cx))
    }
}

/// The sign-in a site asked for (HTTP basic/digest auth), answered by the
/// user in a bar above the page. The agent is only told it's there.
struct AuthPrompt {
    tab_id: u32,
    request: rail_browser::AuthRequest,
    user: Entity<TextInput>,
    pass: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

// Robustness: crashed and hung pages, HTTP sign-ins, discarding idle tabs.
impl BrowserPane {
    /// Closes the pages of tabs that have been in the background too long
    /// (they reload when shown). Returns true if any were discarded.
    fn discard_idle_tabs(&mut self) -> bool {
        let Some(after) = rail_browser::discard_after() else { return false };
        let mut any = false;
        for (i, t) in self.tabs.iter().enumerate() {
            if i != self.active && !self.on_screen(t.id) && t.view.discard_if_idle(after) {
                eprintln!("discarded idle tab {} ({})", t.id, t.chrome.url);
                any = true;
            }
        }
        any
    }

    /// Shows the sign-in bar while the active tab's site waits for one.
    fn sync_auth_prompt(&mut self, cx: &mut Context<Self>) {
        for t in &self.tabs {
            t.view.finish_auth();
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (tab_id, request) = (tab.id, tab.chrome.auth.clone());
        let current = self.auth.as_ref().map(|a| (a.tab_id, a.request.clone()));
        match request {
            None if self.auth.is_some() => {
                self.auth = None;
                cx.notify();
            }
            Some(req) if current != Some((tab_id, req.clone())) => {
                let user = cx.new(|cx| TextInput::new("Username", cx));
                let pass = cx.new(|cx| {
                    let mut t = TextInput::new("Password", cx);
                    t.set_masked(true, cx);
                    t
                });
                let subs = vec![
                    cx.subscribe(&user, |this: &mut Self, _, _: &Submit, cx| this.answer_auth(true, cx)),
                    cx.subscribe(&pass, |this: &mut Self, _, _: &Submit, cx| this.answer_auth(true, cx)),
                ];
                self.auth = Some(AuthPrompt { tab_id, request: req, user: user.clone(), pass: pass.clone(), _subscriptions: subs });
                // Test hook: sign in as `user:password` without the UI.
                if let Some((u, p)) = crate::test_hooks::var("UNIBROW_TEST_AUTH").as_deref().and_then(|v| v.split_once(':')) {
                    user.update(cx, |t, cx| t.set_text(u, cx));
                    pass.update(cx, |t, cx| t.set_text(p, cx));
                    self.answer_auth(true, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn answer_auth(&mut self, sign_in: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.auth.take() else { return };
        if let Some(t) = self.tabs.iter().find(|t| t.id == prompt.tab_id) {
            if sign_in {
                let user = prompt.user.read(cx).text().to_string();
                let pass = prompt.pass.read(cx).text().to_string();
                t.view.answer_auth(Some((&user, &pass)));
            } else {
                t.view.answer_auth(None);
            }
        }
        cx.notify();
    }

    /// "example.com asks you to sign in", with username and password
    /// fields. Outside the page area, so typing here never reaches the page.
    fn auth_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let prompt = self.auth.as_ref()?;
        if self.tabs.get(self.active).map(|t| t.id) != Some(prompt.tab_id) {
            return None;
        }
        let r = &prompt.request;
        let who = if r.is_proxy { format!("The proxy {}", r.site()) } else { r.site() };
        let mut label = format!("{who} asks you to sign in");
        if !r.realm.is_empty() {
            label.push_str(&format!(" (“{}”)", r.realm));
        }
        if !r.is_proxy && self.chrome.url.starts_with("http://") {
            label.push_str(" · not a secure connection");
        }
        let button = |id: &'static str, text: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py(px(2.))
                .rounded_md()
                .text_xs()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .child(text)
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(rgb(theme::RAISED))
                .border_b_1()
                .border_color(rgb(theme::WARN))
                .child(div().text_xs().text_color(rgb(theme::WARN)).child(SharedString::from(label)))
                .child(div().w(px(180.)).child(prompt.user.clone()))
                .child(div().w(px(180.)).child(prompt.pass.clone()))
                .child(button("auth-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| this.answer_auth(false, cx))))
                .child(button("auth-sign-in", "Sign in", true).on_click(cx.listener(|this, _, _, cx| this.answer_auth(true, cx)))),
        )
    }

    /// "This page crashed" (or isn't responding) over the page area.
    fn crash_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let crashed = self.chrome.crashed.clone();
        if crashed.is_none() && !self.chrome.unresponsive {
            return None;
        }
        let (title, detail) = match &crashed {
            Some(why) => ("This page crashed".to_string(), format!("Chromium's page process stopped: {why}.")),
            None => ("This page isn't responding".to_string(), "A script on the page may be stuck.".to_string()),
        };
        let button = |id: &'static str, text: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(text)
        };
        let actions = match crashed {
            Some(_) => div().flex().gap_2().child(button("crash-reload", "Reload", true).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(v) = this.view() {
                        v.reload();
                    }
                    cx.notify();
                },
            ))),
            None => div()
                .flex()
                .gap_2()
                .child(button("hung-wait", "Wait", false).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(v) = this.view() {
                        v.wait_unresponsive();
                    }
                    cx.notify();
                })))
                .child(button("hung-stop", "Stop page", true).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(v) = this.view() {
                        v.stop_unresponsive();
                    }
                    cx.notify();
                }))),
        };
        Some(
            div()
                .id("crash-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .bg(rgb(theme::BG))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .child(div().text_xl().text_color(rgb(theme::FG)).child(SharedString::from(title)))
                .child(div().text_sm().text_color(rgb(theme::MUTED)).child(SharedString::from(detail)))
                .child(div().text_xs().text_color(rgb(theme::MUTED)).child(SharedString::from(self.chrome.url.clone())))
                .child(actions),
        )
    }
}

fn mods(m: &gpui::Modifiers) -> Modifiers {
    Modifiers { shift: m.shift, control: m.control, alt: m.alt, command: m.platform }
}

fn map_button(b: MouseButton) -> Option<rail_browser::MouseButton> {
    match b {
        MouseButton::Left => Some(rail_browser::MouseButton::Left),
        MouseButton::Middle => Some(rail_browser::MouseButton::Middle),
        MouseButton::Right => Some(rail_browser::MouseButton::Right),
        MouseButton::Navigate(_) => None,
    }
}

/// Writes a `Page.captureScreenshot` result to the workspace's Screenshots
/// folder and copies it (not from a test instance). Returns what to tell the
/// user.
fn save_screenshot(shot: &serde_json::Value, site: &str) -> Result<String, String> {
    use base64::Engine;
    use rail_browser::workspace;
    let data = shot["data"].as_str().ok_or("the page sent no picture")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
    let path = workspace::write_new(workspace::Folder::Screenshots, &workspace::stamped(site), "png", &bytes)?;
    // Never the user's clipboard from a test instance.
    let copied = !router::instance::test() && copy_png(&bytes);
    let shown = match dirs::home_dir().and_then(|h| path.strip_prefix(&h).ok().map(|p| p.to_path_buf())) {
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    };
    Ok(format!("Screenshot saved to {shown}{}", if copied { " and copied" } else { "" }))
}

/// Puts a PNG on the clipboard with wl-copy (Wayland) or xclip (X11). GPUI's
/// own clipboard only offers text on Linux.
fn copy_png(bytes: &[u8]) -> bool {
    use std::io::Write;
    let (cmd, args): (&str, &[&str]) = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        ("wl-copy", &["--type", "image/png"])
    } else {
        ("xclip", &["-selection", "clipboard", "-t", "image/png", "-i"])
    };
    let Ok(mut child) = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let wrote = child.stdin.take().is_some_and(|mut i| i.write_all(bytes).is_ok());
    child.wait().map(|s| s.success()).unwrap_or(false) && wrote
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(info: &ContextMenuInfo, chrome: &Chrome) -> Vec<String> {
        menu_entries(info, chrome)
            .into_iter()
            .map(|e| match e {
                None => "-".to_string(),
                Some((l, enabled, _)) => if enabled { l.to_string() } else { format!("({l})") },
            })
            .collect()
    }

    #[test]
    fn page_menu() {
        let chrome = Chrome { url: "https://example.com/".into(), can_go_back: true, ..Default::default() };
        let got = labels(&ContextMenuInfo::default(), &chrome);
        assert_eq!(
            got,
            ["Back", "(Forward)", "Reload", "-", "Select all", "Print…", "Save page as PDF", "Save screenshot", "Pin page to home", "View page source"]
        );
    }

    #[test]
    fn link_image_and_selection_menu() {
        let chrome = Chrome { url: "data:text/html,x".into(), ..Default::default() };
        let info = ContextMenuInfo {
            link_url: "https://a.example/".into(),
            image_url: "https://a.example/i.png".into(),
            selection: "hello".into(),
            ..Default::default()
        };
        let got = labels(&info, &chrome);
        assert_eq!(&got[..7], ["Open link in new tab", "Copy link address", "-", "Open image in new tab", "Copy image address", "-", "Copy"]);
        assert_eq!(got.last().unwrap(), "(View page source)");
    }

    #[test]
    fn editable_menu() {
        let chrome = Chrome::default();
        let info = ContextMenuInfo { editable: true, can_paste: true, can_select_all: true, ..Default::default() };
        let got = labels(&info, &chrome);
        assert_eq!(&got[..5], ["(Cut)", "(Copy)", "Paste", "Select all", "-"]);
        // No second "Select all" further down for an editable field.
        assert_eq!(got.iter().filter(|l| l.contains("Select all")).count(), 1);
    }

    #[test]
    fn new_tab_placement() {
        // The user's own links and popups open as asked.
        assert_eq!(placement(false, true, true), (true, false));
        assert_eq!(placement(false, true, false), (false, false));
        assert_eq!(placement(false, false, true), (true, false));
        // The agent working in the user's tab: the user sees what it opens.
        assert_eq!(placement(true, true, true), (true, true));
        // The agent working in a background tab: it follows quietly.
        assert_eq!(placement(true, false, true), (false, true));
        // A background-tab request (Ctrl+click) stays one.
        assert_eq!(placement(true, true, false), (false, false));
    }

    #[test]
    fn spelling_menu() {
        let chrome = Chrome::default();
        let info = ContextMenuInfo {
            editable: true,
            misspelled_word: "sentense".into(),
            suggestions: (1..=7).map(|i| format!("s{i}")).collect(),
            ..Default::default()
        };
        let got = labels(&info, &chrome);
        assert_eq!(&got[..7], ["s1", "s2", "s3", "s4", "s5", "Add to dictionary", "-"]);
        assert_eq!(menu_entries(&info, &chrome)[1].as_ref().unwrap().2, MenuCmd::Replace(1));
        let none = ContextMenuInfo { suggestions: vec![], ..info.clone() };
        assert_eq!(&labels(&none, &chrome)[..2], ["(No spelling suggestions)", "Add to dictionary"]);
        // Outside a text field there's nothing to fix.
        let page = ContextMenuInfo { editable: false, ..info };
        assert!(!labels(&page, &chrome).iter().any(|l| l == "s1"));
    }

    #[test]
    fn zoom_keys() {
        assert_eq!(zoom_key("https://www.example.com/a"), "example.com");
        assert_eq!(zoom_key("http://localhost:8000/x.html"), "localhost");
        assert_eq!(zoom_key("data:text/html;base64,xyz"), "data");
    }

    #[test]
    fn pdf_names_are_safe() {
        let dir = std::env::temp_dir().join(format!("unibrow-pdf-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = pdf_path(&dir, "a/b\\c");
        assert_eq!(p.file_name().unwrap().to_string_lossy(), "a_b_c.pdf");
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(pdf_path(&dir, "a/b\\c").file_name().unwrap().to_string_lossy(), "a_b_c (1).pdf");
        assert_eq!(pdf_path(&dir, "  ").file_name().unwrap().to_string_lossy(), "page.pdf");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
