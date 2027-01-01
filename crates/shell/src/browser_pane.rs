//! The center pane: an embedded Chromium page with a toolbar.
//!
//! Chromium renders off-screen; each new frame becomes a GPUI image painted
//! in the page area. Mouse, wheel and keyboard input on the page are
//! forwarded to Chromium. One pump loop drives CEF from the main thread.
//!
//! This file has the pane itself: its state, the pump loop (`tick`), the
//! page area and `render`. The rest of `impl BrowserPane` is in the child
//! modules: `tabs`, `toolbar`, `menu`, `control_bar`, `cards`, `input`,
//! `split`, `sidebar_tab`, `printing`, `file_drop`, `ime` and `session`.

mod cards;
#[cfg(unibrow_gpu)]
mod gpu;
pub(crate) mod playlist;
pub(crate) mod studio;
mod control_bar;
mod input;
mod menu;
mod sidebar_tab;
mod overlay;
mod tabs;
#[cfg(debug_assertions)]
pub(crate) mod beam;
#[cfg(debug_assertions)]
pub(crate) mod desktop_port;
mod test_steps;
mod activity_meter;
mod page_tools;
mod save_login;
mod toolbar;
mod printing;
mod file_drop;
mod ime;
pub(crate) mod session;
mod split;
mod frames;
mod tab_icons;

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

/// The built-in page, used by default and for safe session recovery.
const HOME: &str = rail_browser::app_pages::HOME_URL;
/// Reader views are `data:` pages starting with this.
const READER_PREFIX: &str = "data:text/html;charset=utf-8;base64,";
/// How long the agent's highlight box stays on screen.
const HIGHLIGHT_FOR: Duration = Duration::from_millis(1600);
/// How often CEF gets to run. 8 ms keeps input and video smooth.
const PUMP_INTERVAL: Duration = Duration::from_millis(8);
/// How often while the agent's tools are talking to the page. One action
/// is dozens of requests, each answered a step or two after it's sent, so
/// at 8 ms a step the waiting alone came to about a second.
const WORKING_PUMP_INTERVAL: Duration = Duration::from_millis(2);
/// How long after a tool's last request the faster steps go on.
const WORKING_FOR: Duration = Duration::from_millis(40);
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
  // Some players keep an empty audio element beside the loaded track.
  const sourced = media.filter(m => m.currentSrc || m.src || m.srcObject || m.querySelector('source[src]'));
  const primary = sourced.find(m => m.controls) || sourced.find(m => !m.paused)
    || sourced.find(m => m.ended) || sourced[0] || media.find(m => m.controls) || media[0];
  if (action === 'play' && primary?.paused) await primary.play().catch(() => {});
  if (action === 'pause') primary?.pause();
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
  return { location: location.href, ended: !!primary?.ended, error: !!primary?.error,
    primaryPlaying: !!primary && !primary.paused && !primary.ended,
    available: media.length > 0, playing: playing.length > 0,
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
    /// Ads and trackers blocked on the page.
    blocked: u32,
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

/// The bell was clicked: the shell offers alerts for the open page.
pub struct AlertMe;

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
    #[cfg(debug_assertions)]
    meter: Option<beam::Meter>,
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
    /// The page and the blocked ads already in the activity counts.
    counted_url: String,
    counted_blocked: u32,
    /// The page at the current address has finished loading. Leaving one
    /// that hasn't is a redirect, which history folds into the visit.
    loaded: bool,
    /// The tab's last frame, while it's on screen.
    image: Option<Arc<RenderImage>>,
    /// The window may have drawn `image`, so its atlas has to let go of it.
    image_drawn: bool,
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

#[derive(Clone)]
pub(super) struct SidebarOverlay {
    pub view: gpui::AnyView,
    pub width: f32,
    pub side: crate::SidebarSide,
}

pub struct BrowserPane {
    playlist: playlist::Playlist,
    studio: studio::Studio,
    parked: bool,
    manual_enabled: bool,
    foreground: bool,
    store: Arc<Browsing>,
    /// Requests from agent tools (DevTools commands, navigation, highlights).
    requests: async_channel::Receiver<Request>,
    /// When a tool last asked for something, to step faster while it works.
    last_request: Option<Instant>,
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
    tab_load: tabs::TabLoad,
    /// The tab the agent works in, if not the active one (3.1).
    agent_tab: Option<AgentTab>,
    /// The user closed the tab the agent was working in this turn: its
    /// page requests fail until it picks a tab, rather than land in the
    /// user's tab.
    agent_tab_gone: bool,
    /// Back/Forward history list (3.3), and a press that may become a long press.
    nav_menu: Option<NavMenu>,
    /// The tab whose saved logins are listed to choose from.
    login_menu: Option<u32>,
    login_watch: save_login::LoginWatch,
    meter: activity_meter::ActivityMeter,
    nav_press: Option<(bool, Instant)>,
    nav_long_fired: bool,

    /// Page size and scale every tab is laid out at.
    size: Option<(i32, i32, f32)>,
    /// Why Chromium couldn't start, if it couldn't.
    unavailable: Option<String>,
    #[cfg(test)]
    chrome_only: bool,
    /// An open dropdown list: where it goes (CSS px) and its pixels.
    popup: Option<(f32, f32, Arc<RenderImage>)>,
    /// Old frames waiting to be released from the GPU atlas.
    retired: Vec<Arc<RenderImage>>,
    geometry: Rc<Cell<Geometry>>,
    frames: Vec<frames::Frame<u32>>,
    /// Last selected frame, also the target of Join group from a solo tab.
    selected_frame: usize,
    frame_name: Entity<TextInput>,
    renaming_frame: Option<usize>,
    strip_scroll: gpui::ScrollHandle,
    /// The tab and number of entries the tab bar last scrolled to.
    strip_shown: std::cell::Cell<(Option<u32>, usize)>,
    #[cfg(debug_assertions)]
    trial_inset: bool,
    #[cfg(debug_assertions)]
    trial_input: u64,
    #[cfg(debug_assertions)]
    resize_guard: beam::ResizeGuard,
    #[cfg(debug_assertions)]
    desktop_port: bool,
    layouts: rail_browser::bridge::Layouts,
    tab_menu: Option<(u32, gpui::Point<Pixels>)>,
    /// Tabs the agent looked at by id lately (`browser_view_tabs`), kept
    /// live off screen meanwhile.
    peeked: HashMap<u32, Instant>,
    /// The tab a mouse button went down in, which gets the drag and the
    /// release.
    pressed: Option<u32>,
    /// Pop out: the shell's sidebar as a tab (sidebar_tab.rs), and whether
    /// it's the tab on screen.
    sidebar_tab: Option<gpui::AnyView>,
    pub(super) sidebar_overlay: Option<SidebarOverlay>,
    backdrops: Vec<overlay::Strip>,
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
    kept_logins: crate::kept::Kept<Vec<rail_browser::vault::Login>>,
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
    page_focused: bool,
    _pump: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowsingChanged> for BrowserPane {}
impl EventEmitter<FullscreenChanged> for BrowserPane {}
impl EventEmitter<AgentControl> for BrowserPane {}
impl EventEmitter<DockSidebar> for BrowserPane {}
impl EventEmitter<AlertMe> for BrowserPane {}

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
        let frame_name = cx.new(|cx| TextInput::new("Frame name", cx));
        let page_focus = cx.focus_handle();
        let address_focus = address.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe_in(&frame_name, window, |this: &mut Self, _, ev: &Submit, window, cx| {
                this.finish_frame_name(Some(&ev.0), window, cx);
            }),
            cx.on_blur(&frame_name.focus_handle(cx), window, |this: &mut Self, _, cx| {
                if this.renaming_frame.take().is_some() {
                    cx.notify();
                }
            }),
            cx.observe_window_activation(window, |this: &mut Self, window, _| {
                this.foreground = window.is_window_active();
                if !this.foreground { this.cancel_manual(); }
            }),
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
                this.page_focused = true;
                if let Some(v) = this.view() {
                    v.set_focus(true);
                }
            }),
            cx.on_blur(&page_focus, window, |this, _, _| {
                this.page_focused = false;
                this.cancel_composition();
                if let Some(v) = this.view() {
                    v.set_focus(false);
                }
            }),
        ];

        let pump = if cef.is_ok() {
            cx.spawn(async move |this, cx| {
                let mut wait = PUMP_INTERVAL;
                loop {
                    cx.background_executor().timer(wait).await;
                    rail_browser::pump();
                    let Ok(next) = this.update(cx, |pane, cx| {
                        pane.tick(cx);
                        pane.pump_interval()
                    }) else {
                        break;
                    };
                    wait = next;
                }
            })
        } else {
            Task::ready(())
        };

        Self {
            playlist: Default::default(),
            studio: Default::default(),
            parked: false,
            manual_enabled: false,
            foreground: window.is_window_active(),
            store,
            requests,
            last_request: None,
            highlight: None,
            preedit: 0,
            printing: false,
            agent_busy: false,
            agent_step: SharedString::default(),
            agent_driving: false,
            tabs: Vec::new(),
            background: Vec::new(),
            active: 0,
            tab_load: tabs::TabLoad::default(),
            agent_tab: None,
            agent_tab_gone: false,
            nav_menu: None,
            login_menu: None,
            login_watch: Default::default(),
            meter: Default::default(),
            nav_press: None,
            nav_long_fired: false,

            size: None,
            unavailable: cef.err(),
            #[cfg(test)]
            chrome_only: false,
            popup: None,
            retired: Vec::new(),
            geometry: Rc::new(Cell::new(Geometry::default())),
            frames: Vec::new(),
            selected_frame: 0,
            frame_name,
            renaming_frame: None,
            strip_scroll: gpui::ScrollHandle::new(),
            strip_shown: Default::default(),
            #[cfg(debug_assertions)]
            trial_inset: false,
            #[cfg(debug_assertions)]
            trial_input: 0,
            #[cfg(debug_assertions)]
            resize_guard: Default::default(),
            #[cfg(debug_assertions)]
            desktop_port: router::instance::beam_desktop(),
            layouts: split::DEFAULT_LAYOUTS,
            tab_menu: None,
            peeked: HashMap::new(),
            pressed: None,
            sidebar_tab: None,
            sidebar_overlay: None,
            backdrops: Vec::new(),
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
            kept_logins: Default::default(),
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
            page_focused: false,
            _pump: pump,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn availability(&self) -> Result<(), String> {
        self.unavailable.clone().map_or(Ok(()), Err)
    }

    pub(crate) fn park(&mut self, parked: bool) {
        self.parked = parked;
        if parked {
            self.observe_manual_loads(false);
        }
    }

    pub(crate) fn observe_manual_loads(&mut self, enabled: bool) {
        self.cancel_manual();
        self.manual_enabled = enabled;
    }

    fn cancel_manual(&self) {
        for t in &self.tabs { t.view.cancel_manual(); }
    }

    fn can_observe(&self) -> bool {
        self.manual_enabled && self.foreground && !self.agent_busy && !self.sidebar_tab_shown()
    }

    /// How soon the next pump step should come.
    fn pump_interval(&self) -> Duration {
        #[cfg(debug_assertions)]
        if self.tabs.iter().any(|t| t.meter.is_some()) {
            return Duration::from_millis(4);
        }
        match self.last_request {
            Some(at) if at.elapsed() < WORKING_FOR => WORKING_PUMP_INTERVAL,
            _ => PUMP_INTERVAL,
        }
    }

    /// One pump step: create/resize the view to fit, pick up new frames and
    /// toolbar state.
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.tick_studio(cx);
        let g = self.geometry.get();
        let Some(bounds) = g.bounds else { return };
        let (w, h) = (f32::from(bounds.size.width).round() as i32, f32::from(bounds.size.height).round() as i32);
        if w < 2 || h < 2 {
            return;
        }
        let scale = if g.scale > 0.0 { g.scale } else { 1.0 };

        self.size = Some((w, h, scale));
        if self.tabs.is_empty() {
            let start = std::env::var("UNIBROW_START_URL").unwrap_or_else(|_| crate::preferences::homepage());
            if let Err(e) = self.open_live_tab(&start, cx) {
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
            if t.view.is_discarded() { continue; }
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
            // Left waiting past its tool's patience (a busy page, a stopped
            // turn): a click or a navigation must not happen late.
            if req.abandoned() {
                continue;
            }
            self.last_request = Some(Instant::now());
            if self.manual_enabled && !req.is_background() { self.cancel_manual(); }
            if self.agent_busy && !req.is_background() {
                if !self.agent_driving {
                    self.agent_driving = true;
                    changed = true;
                }
                // The agent keeps the tab it started in for the turn, even
                // if the user switches tabs meanwhile.
                if self.agent_tab.is_none() && !self.agent_tab_gone
                    && let Some(t) = self.tabs.get(self.active)
                {
                    self.agent_tab = Some(AgentTab { id: t.id, chosen: false });
                }
            }
            // Looking at a tab by id: keep it live (and awake) meanwhile.
            if let Request::Cdp { tab: Some(id), .. } | Request::State { tab: Some(id), .. } = &req
                && let Some(t) = self.tabs.iter().find(|t| t.id == *id)
            {
                if t.view.visibility() == Visibility::Hidden {
                    t.view.set_visibility(Visibility::Working);
                }
                self.peeked.insert(*id, Instant::now());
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
            if let Some(v) = view
                && v.is_discarded()
                && matches!(req, Request::Cdp { tab: None, .. } | Request::State { tab: None, .. }
                    | Request::Nav { .. } | Request::SavePdf { .. })
            {
                v.set_visibility(Visibility::Working);
            }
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
                    let r = view.map(|v| {
                        // Replace a deferred destination before starting Chromium.
                        v.navigate(&url);
                        if v.is_discarded() && v.visibility() == Visibility::Hidden {
                            v.set_visibility(Visibility::Working);
                        }
                    }).ok_or_else(gone);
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
                Request::Studio { op, reply } => self.studio_request(op, reply, cx),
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
                            let id = next_tab_id();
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
        if !self.file_prompt_open
            && let Some((tab_id, req)) = self.tabs.iter().find_map(|t| t.view.file_dialog().map(|r| (t.id, r)))
        {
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
        if !self.parked && !self.sidebar_tab_shown() {
            for i in shown {
                changed |= self.take_tab_frame(i, cx);
            }
        }
        let view = &self.tabs[self.active].view;

        // Open dropdown list (painted separately by Chromium).
        #[cfg(unibrow_gpu)]
        if !self.parked && let Some(layer) = gpu::popup(view) {
            if let Some((_, _, old)) = self.popup.replace(layer) { self.retired.push(old); }
            changed = true;
        }
        if !self.parked && let Some((x, y, _w, _h, frame)) = view.take_popup_frame() {
            if let Some(buf) = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra) {
                let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                if let Some((_, _, old)) = self.popup.replace((x as f32, y as f32, img)) {
                    self.retired.push(old);
                }
                changed = true;
            }
        } else if !view.popup_visible() && let Some((_, _, old)) = self.popup.take() {
            self.retired.push(old);
            changed = true;
        }

        if self.manual_enabled && let Some(v) = self.view()
            && v.take_manual_load() && self.can_observe()
            && let Some(load) = crate::ad_profile::Observation::from_url(&v.state().url)
        {
            cx.emit(load);
        }

        // Every tab records history; the active one drives the toolbar.
        let mut browsing_changed = false;
        for t in self.tabs.iter_mut() {
            let chrome = {
                let s = t.view.state();
                if s.discarded && s.loading {
                    // A pending address is session state, not a visit yet.
                    if t.chrome.url != s.url || !t.chrome.loading {
                        t.chrome = Chrome { url: s.url.clone(), loading: true, ..Default::default() };
                        t.recorded = false;
                        t.loaded = false;
                        changed = true;
                    }
                    continue;
                }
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
                    blocked: t.view.blocked_ads(),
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
        self.meter_time();
        self.meter_pages();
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
        if let Some(active) = self.tabs.get(self.active).map(|t| t.chrome.clone()) && active != self.chrome {
            if active.shown_url() != self.chrome.shown_url() && !self.editing_address {
                let url = active.shown_url();
                self.address.update(cx, |a, cx| a.set_text(&url, cx));
            }
            self.chrome = active;
            changed = true;
            self.follow_fullscreen(cx);
        }
        if changed {
            cx.notify();
        }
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

    /// Writes `frame` (what the page shows) as a PNG, off the UI thread.
    fn save_screenshot(path: std::path::PathBuf, frame: &rail_browser::Frame, cx: &mut Context<Self>) {
        let (w, h) = (frame.width, frame.height);
        let mut rgba = frame.bgra.clone();
        cx.spawn(async move |this, cx| {
            let task_path = path.clone();
            let ok = cx
                .background_executor()
                .spawn(async move {
                    for px in rgba.as_chunks_mut::<4>().0 {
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

    pub fn navigate(&mut self, input: &str, cx: &mut Context<Self>) {
        self.show_page(cx);
        if let Some(v) = self.view() {
            let url = normalize_address(input);
            if self.can_observe() { v.manual_input(Some(&url)); }
            v.navigate(&url);
        }
        cx.notify();
    }

    /// The page's current URL and title.
    pub fn location(&self) -> (String, String) {
        (self.chrome.url.clone(), self.chrome.title.clone())
    }

    // --------------------------------------------------------- views

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let geometry = self.geometry.clone();
        let split = !self.split_shown().is_empty();
        // Keep requesting presentation for the continuous trial, including solo transitions.
        // Headless Weston can stop frame callbacks after an idle surface commit.
        #[cfg(debug_assertions)]
        if !self.desktop_port && self.tabs.iter().any(|t| t.meter.is_some()) {
            window.request_animation_frame();
        }
        // The app's own pages: the app's background until a real frame of
        // the loaded page arrives, never Chromium's first white one.
        let painted = self.tabs.get(self.active).is_some_and(|t| t.painted);
        let cover = !split && rail_browser::app_pages::is_app_page(&self.chrome.url) && !painted;
        // In split view each pane paints its own tab (split.rs).
        let image = if cover || split { None } else { self.tabs.get(self.active).and_then(|t| t.image.clone()) };
        #[cfg(debug_assertions)]
        let solo_probe = image.as_ref().and_then(|img| {
            self.tabs.get(self.active)?.meter.as_ref().map(|m| m.snapshot(img))
        });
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
                    .bg(theme::tint(theme::ACCENT, 0x22))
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
            .on_drag_move(cx.listener(Self::resize_split))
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
                        let measured = Geometry { bounds: Some(bounds), scale: window.scale_factor() };
                        // The frame bar can change the page height before a
                        // Chromium paint arrives. Relayout using the new bounds.
                        if geometry.replace(measured) != measured && split {
                            window.request_animation_frame();
                        }
                    },
                    // Frames are device pixels, drawn at logical size.
                    move |bounds, _, window, cx| {
                        window.handle_input(&page_focus, gpui::ElementInputHandler::new(bounds, input), cx);
                        if split::paint_frame(bounds, image, popup, window) {
                            #[cfg(debug_assertions)]
                            if let Some(mark) = solo_probe { mark(); }
                        }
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
            .children(self.login_offer_card(cx))
            .children(self.login_menu_view(cx))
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
                            .bg(rgb(theme::RAISED))
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child(SharedString::from(text.clone())),
                    )
            }))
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
        for old in self.retired.drain(..) {
            let _ = window.drop_image(old);
        }
        for t in &mut self.tabs {
            t.image_drawn = true;
        }
        if self.sidebar_overlay.as_ref().is_none_or(|overlay| overlay.width == 0.) {
            for strip in self.backdrops.drain(..) {
                let _ = window.drop_image(strip.image);
            }
        }
        let mut root = div()
            .debug_selector(|| "browser-pane".into())
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .bg(rgb(theme::BG));
        #[cfg(debug_assertions)]
        if self.trial_inset {
            root = root.pr(px(160.)).pb(px(80.));
        }
        root = root.children(self.control_bar(cx));
        if let Some(reason) = &self.unavailable && !self.sidebar_tab_shown() {
            let message = div()
                .debug_selector(|| "unavailable-page".into())
                .flex().flex_1().justify_center().items_center()
                .child(
                    div()
                        .max_w(px(520.))
                        .p_4()
                        .text_sm()
                        .text_color(rgb(theme::ERROR))
                        .child(SharedString::from(format!("The browser couldn't start: {reason}"))),
                );
            return root.child(self.with_sidebar(message, window));
        }
        self.sync_window_fullscreen(window);
        if self.fullscreen {
            return root.child(self.page(window, cx));
        }
        root = root.child(self.tab_strip(cx)).children(self.tab_menu_view(cx));
        // Popped out and selected: the sidebar in place of the page.
        if let Some(body) = self.sidebar_tab_body() {
            return root.child(body);
        }
        root = root.child(self.toolbar(cx)).children(self.playlist_bar(cx)).child(self.panels(cx));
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
        let page = self.page(window, cx).into_any_element();
        root.children(self.auth_bar(cx)).child(self.with_sidebar(page, window))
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


// Redirect history and download ownership use ids across panes.
fn next_tab_id() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
