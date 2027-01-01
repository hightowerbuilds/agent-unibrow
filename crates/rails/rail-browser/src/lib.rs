//! Embedded Chromium (CEF), rendered off-screen into the app's own window.
//!
//! Chromium draws each frame into a BGRA buffer ([`Frame`]); the shell
//! paints it in the content pane and forwards mouse and keyboard input back.
//! There is no separate browser window: on Wayland a native child window
//! can't be embedded in another app's surface, so off-screen rendering is
//! the only way to put the page inside the app.
//!
//! Threading: CEF runs with an external message pump. [`initialize`] and
//! every [`pump`] call happen on the main thread (the GPUI thread), so all
//! CEF callbacks arrive there too and the view state needs no locking.

pub mod adblock;
pub mod app_pages;
pub mod bridge;
pub mod jev;
mod handlers;
#[cfg(feature = "gpu-probe")]
pub mod gpu_probe;
#[cfg(feature = "gpu-probe")]
pub mod texture;
mod manual;
pub mod keys;
mod keymap;
pub mod login_offer;
pub mod permissions;
pub mod reader;
pub mod spelling;
pub mod tools;
pub mod vault;
pub mod workspace;

use cef::args::Args;
use cef::{CefString, ImplBrowser, ImplBrowserHost, ImplCommandLine, ImplFrame};
use std::cell::{Cell, Ref, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub use bridge::{BrowserBridge, NavAction, PageState, Request};
pub use keys::KeyInput;

/// One entry of a tab's back/forward history (roadmap 3.3).
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
}

/// A tab's back/forward list and where the page is in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabHistory {
    pub entries: Vec<HistoryEntry>,
    pub current: usize,
}

/// Directory holding libcef.so, the .pak resources and locales. Set by the
/// build script from the CEF download.
pub const CEF_DIR: &str = env!("UNIBROW_CEF_DIR");

/// One rendered frame, BGRA, `width * height * 4` bytes.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Pointer,
    Text,
    Wait,
    Crosshair,
    Move,
    NotAllowed,
    ResizeColumn,
    ResizeRow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

/// Modifier keys held during an input event.
#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub command: bool,
}

/// An open `<select>` list or similar, which Chromium paints separately.
pub struct PopupLayer {
    /// Position and size in view (CSS) pixels.
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub frame: Option<Frame>,
    pub frame_seq: u64,
}

/// A JavaScript dialog waiting for an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct DialogInfo {
    /// `alert`, `confirm`, `prompt` or `beforeunload` ("leave this page?").
    pub kind: String,
    pub message: String,
    pub default_text: String,
}

/// A download, as reported by Chromium.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadInfo {
    pub source_page: String,
    pub(crate) file_stamp: Option<(u64, u64, i64, i64)>,
    pub observed: chrono::DateTime<chrono::Utc>,
    pub id: u32,
    pub name: String,
    pub path: String,
    pub url: String,
    pub percent: i32,
    pub received: i64,
    pub total: i64,
    pub complete: bool,
    pub canceled: bool,
}

/// The page opened a file chooser (`<input type=file>`).
#[derive(Clone, Debug, PartialEq)]
pub struct FileDialogRequest {
    pub multiple: bool,
    pub title: String,
}

/// The CEF callback for a waiting permission request.
pub(crate) enum PendingPermission {
    Media { callback: cef::MediaAccessCallback, requested: u32 },
    Prompt { callback: cef::PermissionPromptCallback, id: u64 },
}

impl PendingPermission {
    pub(crate) fn answer(self, allow: bool) {
        use cef::{ImplMediaAccessCallback, ImplPermissionPromptCallback};
        use cef::sys::cef_permission_request_result_t as R;
        match self {
            PendingPermission::Media { callback, requested } => {
                if allow { callback.cont(requested) } else { callback.cancel() }
            }
            PendingPermission::Prompt { callback, .. } => callback.cont(cef::PermissionRequestResult::from(
                if allow { R::CEF_PERMISSION_RESULT_ACCEPT } else { R::CEF_PERMISSION_RESULT_DENY },
            )),
        }
    }
}

/// A site asked for an HTTP sign-in (basic or digest auth, or a proxy).
#[derive(Clone, Debug, PartialEq)]
pub struct AuthRequest {
    pub host: String,
    pub port: i32,
    pub realm: String,
    /// `basic`, `digest`, ...
    pub scheme: String,
    pub is_proxy: bool,
}

impl AuthRequest {
    /// "example.com", or "example.com:8080" for a non-default port.
    pub fn site(&self) -> String {
        if self.port > 0 && self.port != 80 && self.port != 443 {
            format!("{}:{}", self.host, self.port)
        } else {
            self.host.clone()
        }
    }
}

/// What was under the pointer when the page asked for a context menu
/// (right click). The UI draws its own menu from this.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextMenuInfo {
    /// Increments for every menu, so the UI can tell a new one from an old one.
    pub seq: u64,
    /// Where the page put it, in view (DIP) pixels.
    pub x: i32,
    pub y: i32,
    pub link_url: String,
    /// The image's address, for a right click on an image.
    pub image_url: String,
    pub selection: String,
    pub editable: bool,
    pub can_cut: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_select_all: bool,
    pub page_url: String,
    /// The misspelled word under the pointer in a text field, if any, and
    /// the spellchecker's suggestions for it.
    pub misspelled_word: String,
    pub suggestions: Vec<String>,
}

/// Editing commands for the frame a context menu was opened on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// Frame rate for the visible tab.
const VISIBLE_FRAME_RATE: i32 = 60;
/// A tab the agent works in while the user looks at another (3.1). It
/// stays visible to Chromium, so it lays out, animates and answers
/// screenshots and input like a shown tab, but nobody watches it.
const WORKING_FRAME_RATE: i32 = 20;
/// Hidden tabs and background pages: Chromium doesn't paint them anyway,
/// so keep the compositor's clock as slow as it goes (scripts still run).
const HIDDEN_FRAME_RATE: i32 = 1;

/// How long a tab must stay in the background before it's discarded (its
/// page closed to free memory, then reloaded when the tab is shown).
/// `UNIBROW_DISCARD_AFTER_SECS` overrides the default of 30 minutes; 0
/// turns discarding off.
pub fn discard_after() -> Option<Duration> {
    static AFTER: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *AFTER.get_or_init(|| {
        let secs = std::env::var("UNIBROW_DISCARD_AFTER_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok());
        match secs {
            Some(0) => None,
            Some(s) => Some(Duration::from_secs(s)),
            None => Some(Duration::from_secs(30 * 60)),
        }
    })
}

/// When a page went into the background, for discarding idle tabs.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Idle {
    hidden_since: Option<Instant>,
}

impl Idle {
    pub fn set_hidden(&mut self, hidden: bool, now: Instant) {
        if hidden {
            self.hidden_since.get_or_insert(now);
        } else {
            self.hidden_since = None;
        }
    }

    /// Hidden for at least `after`.
    pub fn due(&self, now: Instant, after: Duration) -> bool {
        self.hidden_since.is_some_and(|t| now.saturating_duration_since(t) >= after)
    }
}

/// Where downloads go: the workspace's Downloads folder
/// (`~/Desktop/unibrow-workspace/Downloads`).
pub fn downloads_dir() -> PathBuf {
    workspace::Folder::Downloads.dir()
}

/// Everything the UI shows about a page, updated by CEF callbacks.
#[derive(Default)]
pub struct ViewState {
    pub(crate) manual: manual::Manual,
    /// The page's favicon, BGRA, once downloaded; `favicon_seq` changes
    /// whenever it does (including when it's cleared).
    pub favicon: Option<Frame>,
    pub favicon_seq: u64,
    pub(crate) favicon_url: String,
    /// The last icon of each host this page visited, so going back (which
    /// doesn't announce icons again) still shows one.
    pub(crate) favicon_cache: std::collections::HashMap<String, (String, Frame)>,
    /// CEF reports the onset of audible output when capture is disabled.
    pub(crate) audible_since: Option<Instant>,
    pub(crate) web_audio_running: std::collections::HashSet<String>,
    /// An open context menu, waiting for the UI to show and answer it.
    pub context_menu: Option<ContextMenuInfo>,
    pub(crate) context_menu_seq: u64,
    pub(crate) context_menu_callback: Option<cef::RunContextMenuCallback>,
    pub(crate) context_menu_frame: Option<cef::Frame>,
    /// Find-in-page result: (matches, active match ordinal).
    pub find: Option<(i32, i32)>,
    pub downloads: Vec<DownloadInfo>,
    pub file_dialog: Option<FileDialogRequest>,
    pub(crate) file_dialog_callback: Option<cef::FileDialogCallback>,
    /// Permission requests the browser turned down, for a notice.
    pub blocked: Vec<String>,
    /// A camera/mic/location/notifications request waiting for the user (4.2).
    pub permission_prompt: Option<permissions::PermissionPrompt>,
    pub(crate) permission_callback: Option<PendingPermission>,
    /// Links that asked for a new tab or window: (url, open in foreground).
    pub new_tabs: Vec<(String, bool)>,
    /// Popup windows this page opened with `window.open` (3.2), created by
    /// Chromium with this page as their opener, waiting for the UI.
    pub(crate) new_popups: Vec<WebView>,
    /// Turn popups down (background pages, where nobody would see them).
    pub(crate) no_popups: bool,
    /// The live page's browser id, so a close we didn't ask for (the page
    /// called `window.close()`) can be told from ours.
    pub(crate) browser_id: i32,
    /// The page closed itself (`window.close()`); the tab should go.
    pub closed_by_page: bool,
    pub popup: Option<PopupLayer>,
    pub dialog: Option<DialogInfo>,
    pub(crate) dialog_callback: Option<cef::JsdialogCallback>,
    #[cfg(feature = "gpu-probe")]
    gpu_probe: Option<gpu_probe::Probe>,
    #[cfg(feature = "gpu-probe")]
    pub(crate) sink: Option<Box<dyn texture::Sink>>,
    pub frame: Option<Frame>,
    /// CEF may deliver paints already in flight after was_hidden(true).
    pub(crate) suppress_paints: bool,
    /// Increments on every paint, so the UI can tell a new frame arrived.
    pub frame_seq: u64,
    /// Main view paints only. frame_seq includes popups and status updates.
    #[cfg(debug_assertions)]
    pub view_paints: u64,
    #[cfg(debug_assertions)]
    pub document: u64,
    #[cfg(debug_assertions)]
    pub document_status: Option<i32>,
    #[cfg(debug_assertions)]
    pub(crate) buffer_paints: bool,
    #[cfg(debug_assertions)]
    pub(crate) previous_paint: Option<Frame>,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub cursor: Cursor,
    pub load_error: Option<String>,
    /// The page's renderer process died (crash, out of memory, killed):
    /// why, in words. Cleared by reloading or navigating.
    pub crashed: Option<String>,
    /// The renderer stopped responding (a script stuck in a loop).
    pub unresponsive: bool,
    pub(crate) unresponsive_callback: Option<cef::UnresponsiveProcessCallback>,
    /// A site asked for an HTTP sign-in; the load waits for an answer.
    pub auth: Option<AuthRequest>,
    pub(crate) auth_callback: Option<cef::AuthCallback>,
    /// The user's answer, on its way to the site.
    pub(crate) auth_fetch: Option<handlers::AuthFetch>,
    /// The tab's page was closed to save memory; showing it reloads it.
    pub discarded: bool,
    /// Tab-level mute survives site changes and a discarded Chromium host.
    pub(crate) mute_requested: bool,
    /// An element of the page (usually a video) is fullscreen.
    pub fullscreen: bool,
    /// Logical (DIP) size the page is laid out at.
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) scale: f32,
    /// Buttons currently held, for mouse-move modifier flags.
    pub(crate) buttons: u32,
}

/// Runs this process as a CEF helper (renderer, GPU, utility) if Chromium
/// launched it as one. Call first thing in `main`; if it returns
/// `Some(code)`, exit with that code immediately.
pub fn run_subprocess_if_needed() -> Option<i32> {
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let args = Args::new();
    let is_subprocess = args
        .as_cmd_line()
        .map(|cmd| cmd.has_switch(Some(&CefString::from("type"))) == 1)
        .unwrap_or(false);
    if !is_subprocess {
        return None;
    }
    let mut app = handlers::app();
    let code = cef::execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    Some(code.max(0))
}

/// Where cookies, logins and site data persist between launches.
pub fn profile_dir() -> PathBuf {
    data_dir().join("browser")
}

/// App data root: `~/.local/share/agent-unibrow`, or `$UNIBROW_DATA_DIR`
/// (used to run an isolated test instance next to the user's).
pub fn data_dir() -> PathBuf {
    router::instance::data_dir()
        .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("agent-unibrow"))
}

/// Starts CEF in the browser (main) process. Call once on the main thread,
/// before the UI starts.
///
/// Identity (roadmap 6.7): the browser presents itself as what it is,
/// Chromium. The user agent is CEF's default Chrome one (no
/// `user_agent`/`user_agent_product` override), and nothing hides or fakes
/// automation: no stealth patches to `navigator`, no fingerprint changes.
/// `navigator.webdriver` is `false`, because the agent drives pages over
/// the DevTools protocol in-process rather than with `--enable-automation`
/// or a remote-debugging pipe. We don't force it to `true`: the user browses
/// in the same profile, and marking all of their own browsing as a bot would
/// get them blocked. Honesty is enforced in behavior instead: the agent
/// never solves CAPTCHAs or bot checks (it hands them to the user), and
/// the system prompt has it say it's an AI assistant whenever a person or
/// form asks who's writing.
pub fn initialize() -> Result<(), String> {
    let root = profile_dir();
    std::fs::create_dir_all(root.join("profile")).map_err(|e| format!("can't create browser profile dir: {e}"))?;
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let cef_dir = executable.parent().ok_or("Cannot locate browser runtime")?.join("unibrow-cef");
    for asset in ["resources.pak", "icudtl.dat", "locales/en-US.pak", "v8_context_snapshot.bin"] {
        if !cef_dir.join(asset).is_file() {
            return Err(format!("Missing {asset} beside the executable. Reinstall the complete Linux package."));
        }
    }
    let settings = cef::Settings {
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        persist_session_cookies: 1,
        root_cache_path: CefString::from(root.to_string_lossy().as_ref()),
        cache_path: CefString::from(root.join("profile").to_string_lossy().as_ref()),
        resources_dir_path: CefString::from(cef_dir.to_string_lossy().as_ref()),
        locales_dir_path: CefString::from(cef_dir.join("locales").to_string_lossy().as_ref()),
        log_file: CefString::from(root.join("cef.log").to_string_lossy().as_ref()),
        log_severity: cef::LogSeverity::from(cef::sys::cef_log_severity_t::LOGSEVERITY_WARNING),
        ..Default::default()
    };
    let args = Args::new();
    let mut app = handlers::app();
    let ok = cef::initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut());
    if ok == 1 {
        Ok(())
    } else {
        Err(format!("Chromium failed to start; see {}", root.join("cef.log").display()))
    }
}

/// Lets CEF do its pending work. Call every few milliseconds on the main thread.
pub fn pump() {
    cef::do_message_loop_work();
}

/// Shuts CEF down. Call once, after every [`WebView`] is closed.
pub fn shutdown() {
    cef::shutdown();
}

/// A live Chromium page. A discarded tab has none.
struct Live {
    browser: cef::Browser,
    _cdp_registration: Option<cef::Registration>,
}

impl Live {
    fn open(
        url: &str,
        state: &Rc<RefCell<ViewState>>,
        pending: &handlers::Pending,
        events: &handlers::Events,
        rate: i32,
    ) -> Result<Self, String> {
        let window_info = cef::WindowInfo {
            windowless_rendering_enabled: 1,
            #[cfg(feature = "gpu-probe")]
            shared_texture_enabled: (state.borrow().gpu_probe.is_some() || state.borrow().sink.is_some()) as i32,
            ..Default::default()
        };
        // Opaque white, like Chrome, so pages without a background aren't
        // transparent (they'd screenshot as black).
        let browser_settings =
            cef::BrowserSettings { windowless_frame_rate: rate, background_color: 0xFFFF_FFFF, ..Default::default() };
        let mut client = handlers::client(state.clone(), pending.clone(), None);
        let browser = cef::browser_host_create_browser_sync(
            Some(&window_info),
            Some(&mut client),
            Some(&CefString::from(url)),
            Some(&browser_settings),
            None,
            None,
        )
        .ok_or("Chromium couldn't create the page view")?;
        Ok(Self::attach(browser, state, pending, events))
    }

    /// Wires up a page Chromium created: DevTools replies and events, and
    /// its id for telling its own closes from ours.
    fn attach(browser: cef::Browser, state: &Rc<RefCell<ViewState>>, pending: &handlers::Pending, events: &handlers::Events) -> Self {
        state.borrow_mut().browser_id = browser.identifier();
        let registration = browser
            .host()
            .and_then(|h| {
                h.add_dev_tools_message_observer(Some(&mut handlers::cdp_observer(pending.clone(), events.clone(), state.clone())))
            });
        Self { browser, _cdp_registration: registration }
    }
}

/// How a page is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// The tab on screen.
    Shown,
    /// Off screen, but the agent is working in it: Chromium treats it as
    /// visible (painting, timers, screenshots, input) at a lower frame rate.
    Working,
    /// A background tab: not painted, timers throttled, may be discarded.
    Hidden,
}

/// Profile settings that hold for every page: certificate warnings can't
/// be clicked through ("Proceed (unsafe)" is gone), by the user or the
/// agent. Needs a page's own request context, once it's initialized (the
/// first load), so each loading page tries until it has worked.
pub(crate) fn harden_profile(browser: &cef::Browser) {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.get()) {
        return;
    }
    use cef::{ImplPreferenceManager, ImplValue};
    let ctx = browser.host().and_then(|h| h.request_context());
    let (Some(ctx), Some(mut value)) = (ctx, cef::value_create()) else { return };
    value.set_bool(0);
    let name = CefString::from("ssl.error_override_allowed");
    // CEF wants somewhere to write an error (a null string is refused).
    let mut error = CefString::from("-");
    let r = ctx.set_preference(Some(&name), Some(&mut value), Some(&mut error));
    if r == 1 {
        DONE.with(|d| d.set(true));
    }
}

/// One embedded page.
pub struct WebView {
    live: RefCell<Option<Live>>,
    state: Rc<RefCell<ViewState>>,
    cdp_pending: handlers::Pending,
    cdp_events: handlers::Events,
    cdp_next_id: Cell<i32>,
    idle: Cell<Idle>,
    visibility: Cell<Visibility>,
}

impl WebView {
    /// Creates a page at `width` x `height` logical pixels.
    pub fn create(url: &str, width: i32, height: i32, scale: f32) -> Result<Self, String> {
        Self::open_view(Self::initial_state(url, width, height, scale))
    }

    fn initial_state(url: &str, width: i32, height: i32, scale: f32) -> ViewState {
        ViewState {
            url: url.to_string(),
            width: width.max(1),
            height: height.max(1),
            scale: if scale > 0.0 { scale } else { 1.0 },
            ..Default::default()
        }
    }

    /// A tab with a destination but no Chromium host. Showing or targeting
    /// it uses the same wake-up path as an idle tab discarded for memory.
    pub fn deferred(url: &str, width: i32, height: i32, scale: f32, muted: bool) -> Self {
        let initial = ViewState {
            loading: true,
            discarded: true,
            mute_requested: muted,
            ..Self::initial_state(url, width, height, scale)
        };
        Self::from_parts(None, Rc::new(RefCell::new(initial)), Rc::default(), Rc::default())
    }

    #[cfg(feature = "gpu-probe")]
    pub fn create_textured(url: &str, width: i32, height: i32, scale: f32, sink: Box<dyn texture::Sink>) -> Result<Self, String> {
        Self::open_view(ViewState {
            url: url.to_owned(), width: width.max(1), height: height.max(1),
            scale: if scale > 0.0 { scale } else { 1.0 },
            sink: Some(sink),
            ..Default::default()
        })
    }

    #[cfg(feature = "gpu-probe")]
    pub fn with_sink<T: texture::Sink, R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        let mut state = self.state.borrow_mut();
        let sink: &mut dyn std::any::Any = state.sink.as_deref_mut()?;
        Some(f(sink.downcast_mut()?))
    }

    fn open_view(initial: ViewState) -> Result<Self, String> {
        let url = initial.url.clone();
        let state = Rc::new(RefCell::new(initial));
        let cdp_pending: handlers::Pending = Rc::default();
        let cdp_events: handlers::Events = Rc::default();
        let live = Live::open(&url, &state, &cdp_pending, &cdp_events, VISIBLE_FRAME_RATE)?;
        Ok(Self::from_parts(Some(live), state, cdp_pending, cdp_events))
    }

    /// A popup page Chromium created for an opener (`window.open`).
    pub(crate) fn adopt(
        browser: cef::Browser,
        state: Rc<RefCell<ViewState>>,
        pending: handlers::Pending,
        events: handlers::Events,
    ) -> Self {
        let live = Live::attach(browser, &state, &pending, &events);
        Self::from_parts(Some(live), state, pending, events)
    }

    fn from_parts(live: Option<Live>, state: Rc<RefCell<ViewState>>, cdp_pending: handlers::Pending, cdp_events: handlers::Events) -> Self {
        let visibility = if live.is_some() { Visibility::Shown } else { Visibility::Hidden };
        let view = Self {
            live: RefCell::new(live),
            state,
            cdp_pending,
            cdp_events,
            cdp_next_id: Cell::new(1),
            idle: Cell::new(Idle::default()),
            visibility: Cell::new(visibility),
        };
        if !view.is_discarded() { view.observe_web_audio(); }
        view
    }

    fn observe_web_audio(&self) {
        drop(self.cdp_call("WebAudio.enable", serde_json::json!({})));
    }

    fn browser(&self) -> Option<cef::Browser> {
        self.live.borrow().as_ref().map(|l| l.browser.clone())
    }

    /// Sends a DevTools Protocol command; `reply` gets the `result` object.
    ///
    /// Two extensions for the agent tools, so the bridge stays a plain
    /// method/params channel: a `__session` param sends the command to a
    /// child session (an out-of-process iframe), and the local method
    /// `Unibrow.takeEvents` (`{"method": prefix}`) hands over the kept
    /// DevTools events whose method starts with `prefix`.
    pub fn cdp(&self, method: &str, mut params: serde_json::Value, reply: bridge::Reply<serde_json::Value>) {
        if method == "Unibrow.takeEvents" {
            let prefix = params["method"].as_str().unwrap_or("").to_string();
            let mut kept = self.cdp_events.borrow_mut();
            let (taken, rest): (Vec<_>, Vec<_>) =
                kept.drain(..).partition(|e| e["method"].as_str().is_some_and(|m| m.starts_with(&prefix)));
            kept.extend(rest);
            let _ = reply.send(Ok(serde_json::json!({ "events": taken })));
            return;
        }
        let session = params.as_object_mut().and_then(|o| o.remove("__session"));
        let id = self.cdp_next_id.get();
        self.cdp_next_id.set(id.wrapping_add(1).max(1));
        if let Some(why) = self.state.borrow().crashed.as_ref() {
            let _ = reply.send(Err(format!("the page crashed ({why}); reload it to recover")));
            return;
        }
        let mut msg = serde_json::json!({"id": id, "method": method, "params": params});
        if let Some(s) = session.filter(|s| s.is_string()) {
            msg["sessionId"] = s;
        }
        let msg = msg.to_string();
        let Some(host) = self.host() else {
            let _ = reply.send(Err("the page is closed".into()));
            return;
        };
        {
            let mut pending = self.cdp_pending.borrow_mut();
            // Callers that gave up waiting (the bridge's timeout) dropped
            // their end: forget those instead of keeping them forever.
            pending.retain(|_, r| !r.is_canceled());
            pending.insert(id, reply);
        }
        if host.send_dev_tools_message(Some(msg.as_bytes())) == 0
            && let Some(reply) = self.cdp_pending.borrow_mut().remove(&id)
        {
            let _ = reply.send(Err("Chromium rejected the DevTools message".into()));
        }
    }

    /// The page state tools can read without a DevTools round trip.
    pub fn page_state(&self) -> PageState {
        // The view is laid out in DIPs; at page zoom Z a CSS pixel is Z DIPs.
        let zoom = zoom_factor(self.zoom_level());
        let s = self.state.borrow();
        PageState {
            url: s.url.clone(),
            title: s.title.clone(),
            loading: s.loading,
            can_go_back: s.can_go_back,
            can_go_forward: s.can_go_forward,
            width: (s.width as f64 / zoom).round().max(1.0) as i32,
            height: (s.height as f64 / zoom).round().max(1.0) as i32,
            dialog: s.dialog.clone(),
            load_error: page_problem(&s).or_else(|| s.load_error.clone()),
            crashed: s.crashed.is_some(),
            auth: s.auth.as_ref().map(|a| a.site()),
            permission_prompt: s.permission_prompt.as_ref().map(|p| format!("{} asks for {}", p.origin, permissions::describe(&p.kinds))),
            tab_note: None,
        }
    }

    /// A site's request for the camera, microphone, location or
    /// notifications, waiting for the user's Allow or Deny.
    pub fn permission_prompt(&self) -> Option<permissions::PermissionPrompt> {
        self.state.borrow().permission_prompt.clone()
    }

    /// Answers the waiting permission request. `remember` keeps the answer
    /// for the site. Call only for the user's click (or to turn down a
    /// request nobody can see, without remembering).
    pub fn answer_permission(&self, allow: bool, remember: bool) {
        let (prompt, cb) = {
            let mut s = self.state.borrow_mut();
            (s.permission_prompt.take(), s.permission_callback.take())
        };
        if let (Some(p), true) = (&prompt, remember) {
            permissions::remember(&p.origin, &p.kinds, allow);
        }
        if let Some(cb) = cb {
            cb.answer(allow);
        }
    }

    pub fn state(&self) -> Ref<'_, ViewState> {
        self.state.borrow()
    }

    /// Takes the newest popup-layer frame (open dropdown list), if any.
    pub fn take_popup_frame(&self) -> Option<(i32, i32, i32, i32, Frame)> {
        let mut s = self.state.borrow_mut();
        let p = s.popup.as_mut()?;
        let f = p.frame.take()?;
        Some((p.x, p.y, p.width, p.height, f))
    }

    pub fn popup_visible(&self) -> bool {
        self.state.borrow().popup.is_some()
    }

    pub fn dialog(&self) -> Option<DialogInfo> {
        self.state.borrow().dialog.clone()
    }

    /// Answers the open JavaScript dialog: OK (`accept`) or Cancel, with
    /// `text` for prompts.
    pub fn answer_dialog(&self, accept: bool, text: Option<&str>) -> bool {
        let cb = {
            let mut s = self.state.borrow_mut();
            s.dialog = None;
            s.dialog_callback.take()
        };
        match cb {
            Some(cb) => {
                use cef::ImplJsdialogCallback;
                cb.cont(accept as i32, text.map(CefString::from).as_ref());
                true
            }
            None => false,
        }
    }

    /// A/B trial only. Retain at most one extra frame, without another pixel copy.
    #[cfg(debug_assertions)]
    pub fn buffer_trial_paints(&self, enabled: bool) {
        let mut state = self.state.borrow_mut();
        state.buffer_paints = enabled;
        if !enabled {
            state.previous_paint = None;
        }
    }

    #[cfg(debug_assertions)]
    pub fn take_trial_paint(&self) -> Option<(u64, Frame)> {
        let mut state = self.state.borrow_mut();
        if let Some(frame) = state.previous_paint.take() {
            return Some((state.view_paints - 1, frame));
        }
        let frame = state.frame.take()?;
        Some((state.view_paints, frame))
    }

    /// Takes the newest frame, if one arrived since the last call.
    pub fn take_frame(&self) -> Option<Frame> {
        self.state.borrow_mut().frame.take()
    }

    fn host(&self) -> Option<cef::BrowserHost> {
        self.browser().and_then(|b| b.host())
    }

    /// A reload or navigation starts a new renderer after a crash.
    fn clear_crash(&self) {
        self.state.borrow_mut().crashed = None;
        // A hung renderer's question has to be answered; the new load decides.
        self.wait_unresponsive();
    }

    pub fn navigate(&self, url: &str) {
        self.clear_crash();
        self.state.borrow_mut().load_error = None;
        if self.is_discarded() {
            // A user may submit the address before the tab has a renderer.
            // Keep only the newest destination, even across a session save.
            let mut s = self.state.borrow_mut();
            s.url = url.to_string();
            s.title.clear();
            s.loading = true;
            #[cfg(debug_assertions)]
            { s.document_status = None; }
            drop(s);
            if self.visibility.get() != Visibility::Hidden { self.restore(); }
            return;
        }
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.load_url(Some(&CefString::from(url)));
        }
    }

    pub fn go_back(&self) {
        self.clear_crash();
        if let Some(b) = self.browser() {
            b.go_back();
        }
    }

    pub fn go_forward(&self) {
        self.clear_crash();
        if let Some(b) = self.browser() {
            b.go_forward();
        }
    }

    pub fn reload(&self) {
        let crashed = self.state.borrow().crashed.is_some();
        self.clear_crash();
        if self.is_discarded() && self.visibility.get() != Visibility::Hidden {
            self.restore();
            return;
        }
        let Some(b) = self.browser() else { return };
        if crashed {
            // Chromium may not keep a committed entry for a renderer that died
            // mid-load; loading the URL again always brings it back.
            let url = self.state.borrow().url.clone();
            match b.main_frame().filter(|_| !url.is_empty()) {
                Some(frame) => frame.load_url(Some(&CefString::from(url.as_str()))),
                None => b.reload(),
            }
        } else {
            b.reload();
        }
    }

    pub fn stop(&self) {
        if let Some(b) = self.browser() {
            b.stop_load();
        }
    }

    /// Re-lays out the page for a new size or display scale.
    pub fn resize(&self, width: i32, height: i32, scale: f32) {
        let changed_scale = {
            let mut s = self.state.borrow_mut();
            let changed_scale = (s.scale - scale).abs() > f32::EPSILON;
            #[cfg(feature = "gpu-probe")]
            if (s.width, s.height) != (width, height) || changed_scale {
                if let Some(sink) = &mut s.sink { sink.invalidate(false); }
            }
            s.width = width.max(1);
            s.height = height.max(1);
            if scale > 0.0 {
                s.scale = scale;
            }
            changed_scale
        };
        if let Some(h) = self.host() {
            if changed_scale {
                h.notify_screen_info_changed();
            }
            h.was_resized();
        }
    }

    /// Find in page (the user's Ctrl+F). `find_next` continues the same search.
    pub fn find(&self, text: &str, forward: bool, find_next: bool) {
        if let Some(h) = self.host() {
            h.find(Some(&CefString::from(text)), forward as i32, 0, find_next as i32);
        }
    }

    pub fn stop_finding(&self) {
        if let Some(h) = self.host() {
            h.stop_finding(1);
        }
        self.state.borrow_mut().find = None;
    }

    pub fn find_result(&self) -> Option<(i32, i32)> {
        self.state.borrow().find
    }

    pub fn downloads(&self) -> Vec<DownloadInfo> {
        self.state.borrow().downloads.clone()
    }

    pub fn file_dialog(&self) -> Option<FileDialogRequest> {
        self.state.borrow().file_dialog.clone()
    }

    /// Answers the page's file chooser: the chosen paths, or `None` to cancel.
    pub fn answer_file_dialog(&self, paths: Option<Vec<String>>) {
        let cb = {
            let mut s = self.state.borrow_mut();
            s.file_dialog = None;
            s.file_dialog_callback.take()
        };
        if let Some(cb) = cb {
            use cef::ImplFileDialogCallback;
            match paths {
                Some(paths) if !paths.is_empty() => {
                    let mut list = cef::CefStringList::new();
                    for p in &paths {
                        list.append(p);
                    }
                    cb.cont(Some(&mut list));
                }
                _ => cb.cancel(),
            }
        }
    }

    pub fn take_blocked(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().blocked)
    }

    /// Saves the page as a PDF at `path`; `done` gets whether it worked.
    pub fn print_to_pdf(&self, path: &str, done: futures::channel::oneshot::Sender<bool>) {
        if let Some(h) = self.host() {
            let settings = cef::PdfPrintSettings { print_background: 1, ..Default::default() };
            let mut cb = handlers::pdf_callback(done);
            h.print_to_pdf(Some(&CefString::from(path)), Some(&settings), Some(&mut cb));
        }
    }

    /// Asks Chromium to paint the whole view again.
    pub fn invalidate(&self) {
        if let Some(h) = self.host() {
            h.invalidate(cef::PaintElementType::from(cef::sys::cef_paint_element_type_t::PET_VIEW));
        }
    }

    /// Background tabs are hidden: Chromium stops painting them and
    /// throttles their timers, and their frame rate drops to the minimum.
    /// Showing a discarded tab loads its page again.
    pub fn set_hidden(&self, hidden: bool) {
        self.apply_visibility(if hidden { Visibility::Hidden } else { Visibility::Shown }, true);
    }

    /// Shows, hides, or keeps the page working off screen. Does nothing
    /// if it's already that way.
    pub fn set_visibility(&self, v: Visibility) {
        self.apply_visibility(v, false);
    }

    pub fn visibility(&self) -> Visibility {
        self.visibility.get()
    }

    fn apply_visibility(&self, v: Visibility, always: bool) {
        let hidden = v == Visibility::Hidden;
        if !hidden {
            self.restore();
        }
        let was = self.visibility.replace(v);
        if was == v && !always {
            return;
        }
        let mut idle = self.idle.get();
        idle.set_hidden(hidden, Instant::now());
        self.idle.set(idle);
        {
            let mut s = self.state.borrow_mut();
            s.suppress_paints = hidden;
            if hidden {
                s.frame = None;
                #[cfg(debug_assertions)]
                { s.previous_paint = None; }
                if let Some(popup) = &mut s.popup { popup.frame = None; }
            }
        }
        if let Some(h) = self.host() {
            match v {
                Visibility::Shown => h.set_windowless_frame_rate(VISIBLE_FRAME_RATE),
                Visibility::Working => h.set_windowless_frame_rate(WORKING_FRAME_RATE),
                Visibility::Hidden => {}
            }
            h.was_hidden(hidden as i32);
            if hidden {
                h.set_windowless_frame_rate(HIDDEN_FRAME_RATE);
            } else if was == Visibility::Hidden {
                // Paint once now, so a screenshot taken straight away has a frame.
                h.invalidate(cef::PaintElementType::from(cef::sys::cef_paint_element_type_t::PET_VIEW));
            }
        }
    }

    /// An element of the page (usually a video) asked to be fullscreen.
    pub fn is_fullscreen(&self) -> bool {
        self.state.borrow().fullscreen
    }

    /// Takes the page out of fullscreen, as the page's own exit button would.
    pub fn exit_fullscreen(&self) {
        if let Some(h) = self.host() {
            // Not "will cause resize": Chromium would hold the exit until
            // the view's size changes, and it may not (the window can stay
            // fullscreen, or be hidden).
            h.exit_fullscreen(0);
        }
    }

    // ------------------------------------------------ crashes, sign-ins

    /// The renderer is hung: give up on it, which shows the crash overlay
    /// (and Reload). Returns false if it wasn't hung.
    pub fn stop_unresponsive(&self) -> bool {
        let cb = {
            let mut s = self.state.borrow_mut();
            s.unresponsive = false;
            s.unresponsive_callback.take()
        };
        match cb {
            Some(cb) => {
                use cef::ImplUnresponsiveProcessCallback;
                cb.terminate();
                true
            }
            None => false,
        }
    }

    /// The renderer is hung: keep waiting for it.
    pub fn wait_unresponsive(&self) {
        let cb = {
            let mut s = self.state.borrow_mut();
            s.unresponsive = false;
            s.unresponsive_callback.take()
        };
        if let Some(cb) = cb {
            use cef::ImplUnresponsiveProcessCallback;
            cb.wait();
        }
    }

    pub fn auth_request(&self) -> Option<AuthRequest> {
        self.state.borrow().auth.clone()
    }

    /// Answers the site's HTTP sign-in: `(username, password)` from the
    /// user, or `None` to cancel (the site then shows its error page).
    pub fn answer_auth(&self, credentials: Option<(&str, &str)>) {
        let (cb, req) = {
            let mut s = self.state.borrow_mut();
            (s.auth_callback.take(), s.auth.take())
        };
        if let (None, Some(req)) = (credentials, &req) {
            self.state.borrow_mut().load_error = Some(format!(
                "{} needs a sign-in (HTTP {} authentication), which was cancelled. Only the user can \
                 sign in here: in the user's tab, use browser_handoff and reload the page so they get the prompt",
                req.site(),
                req.scheme
            ));
        }
        match (cb, credentials) {
            (Some(cb), Some((user, pass))) => {
                use cef::ImplAuthCallback;
                cb.cont(Some(&CefString::from(user)), Some(&CefString::from(pass)));
            }
            (Some(cb), None) => {
                use cef::ImplAuthCallback;
                cb.cancel();
            }
            // A main-frame sign-in (no callback): load the page again with
            // DevTools answering the site's challenge with these.
            (None, Some((user, pass))) => {
                let Some(req) = req else { return };
                let url = self.state.borrow().url.clone();
                self.state.borrow_mut().auth_fetch = Some(handlers::AuthFetch {
                    host: req.host,
                    username: user.to_string(),
                    password: pass.to_string(),
                    answered: false,
                    saw_loading: false,
                    next_id: handlers::AUTH_MESSAGE_IDS,
                });
                let ignore = || futures::channel::oneshot::channel().0;
                self.cdp(
                    "Fetch.enable",
                    serde_json::json!({"handleAuthRequests": true, "patterns": [{"urlPattern": "*"}]}),
                    ignore(),
                );
                self.cdp("Page.navigate", serde_json::json!({"url": url}), ignore());
            }
            (None, None) => {}
        }
        self.state.borrow_mut().frame_seq += 1;
    }

    /// Once the page loaded with the user's sign-in, stop intercepting:
    /// Chromium's auth cache has it for the rest of the session. Call from
    /// the pump loop.
    pub fn finish_auth(&self) {
        let done = {
            let mut s = self.state.borrow_mut();
            let loading = s.loading;
            let pending_auth = s.auth.is_some();
            match s.auth_fetch.as_mut() {
                Some(f) if loading => {
                    f.saw_loading = true;
                    false
                }
                // Loaded, or the site asked again (wrong password).
                Some(f) => f.saw_loading || pending_auth,
                None => false,
            }
        };
        if done {
            self.state.borrow_mut().auth_fetch = None;
            self.cdp("Fetch.disable", serde_json::json!({}), futures::channel::oneshot::channel().0);
        }
    }

    // ------------------------------------------------------- discarding

    pub fn is_discarded(&self) -> bool {
        self.live.borrow().is_none()
    }

    /// Something on the page would be lost or left hanging if it closed:
    /// an open dialog, file chooser or sign-in, or a download in progress.
    fn busy(&self) -> bool {
        let s = self.state.borrow();
        s.dialog.is_some()
            || s.file_dialog.is_some()
            || s.auth.is_some()
            || s.downloads.iter().any(|d| !d.complete && !d.canceled)
    }

    /// Discards the page if it has been hidden for `after` and nothing on
    /// it is in progress. Returns true if it was discarded now.
    pub fn discard_if_idle(&self, after: Duration) -> bool {
        if self.visibility.get() != Visibility::Hidden || self.is_discarded() || !self.idle.get().due(Instant::now(), after) || self.busy() {
            return false;
        }
        self.discard();
        true
    }

    /// Closes the Chromium page to free its memory, keeping the URL and
    /// title. [`set_hidden`](Self::set_hidden)`(false)` brings it back.
    pub fn discard(&self) {
        let Some(live) = self.live.borrow_mut().take() else { return };
        self.state.borrow_mut().browser_id = 0;
        if let Some(h) = live.browser.host() {
            h.close_browser(1);
        }
        for (_, reply) in self.cdp_pending.borrow_mut().drain() {
            let _ = reply.send(Err("the tab was put to sleep to save memory".into()));
        }
        let mut s = self.state.borrow_mut();
        s.discarded = true;
        s.fullscreen = false;
        s.frame = None;
        #[cfg(debug_assertions)]
        { s.previous_paint = None; }
        s.popup = None;
        s.loading = false;
        s.cursor = Cursor::Arrow;
        s.crashed = None;
        s.unresponsive = false;
        s.unresponsive_callback = None;
    }

    /// Recreates a discarded page at its last URL.
    fn restore(&self) {
        if !self.is_discarded() {
            return;
        }
        let url = {
            let s = self.state.borrow();
            if s.url.is_empty() { "about:blank".to_string() } else { s.url.clone() }
        };
        let rate = match self.visibility.get() {
            Visibility::Shown => VISIBLE_FRAME_RATE,
            Visibility::Working => WORKING_FRAME_RATE,
            Visibility::Hidden => HIDDEN_FRAME_RATE,
        };
        let muted = self.state.borrow().mute_requested;
        let start = if muted { "about:blank" } else { &url };
        match Live::open(start, &self.state, &self.cdp_pending, &self.cdp_events, rate) {
            Ok(live) => {
                *self.live.borrow_mut() = Some(live);
                self.observe_web_audio();
                if muted {
                    self.set_audio_muted(true);
                    if !self.is_audio_muted() {
                        self.discard();
                        let mut s = self.state.borrow_mut();
                        s.url = url;
                        s.load_error = Some("Could not mute the tab. The page was not opened.".into());
                        return;
                    }
                    self.navigate(&url);
                }
                let mut s = self.state.borrow_mut();
                s.discarded = false;
                s.load_error = None;
                s.loading = true;
            }
            Err(e) => {
                let mut s = self.state.borrow_mut();
                s.loading = false;
                s.load_error = Some(format!("couldn't reopen the tab: {e}"));
            }
        }
    }

    /// New-tab requests from links on this page since the last call.
    pub fn take_new_tab_requests(&self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.state.borrow_mut().new_tabs)
    }

    /// New windows this page opened since the last call that Chromium
    /// created through its popup path (3.2): live pages that may have this
    /// one as their `window.opener` (script-opened windows do; links that
    /// imply `noopener` don't).
    pub fn take_new_popups(&self) -> Vec<WebView> {
        std::mem::take(&mut self.state.borrow_mut().new_popups)
    }

    /// Turns down this page's popups and new-tab requests (a hidden page).
    pub fn refuse_popups(&self) {
        self.state.borrow_mut().no_popups = true;
    }

    /// The page closed itself with `window.close()`.
    pub fn closed_by_page(&self) -> bool {
        self.state.borrow().closed_by_page
    }

    /// The tab's back/forward list (3.3), from Chromium's navigation
    /// entries. Empty for a discarded tab.
    pub fn history(&self) -> TabHistory {
        let out = Rc::new(RefCell::new(TabHistory::default()));
        if let Some(h) = self.host() {
            let mut visitor = handlers::history_visitor(out.clone());
            // On the UI thread Chromium visits every entry before returning.
            h.navigation_entries(Some(&mut visitor), 0);
        }
        out.take()
    }

    /// A DevTools command whose `result` arrives on the receiver.
    pub fn cdp_call(&self, method: &str, params: serde_json::Value) -> futures::channel::oneshot::Receiver<Result<serde_json::Value, String>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        self.cdp(method, params, tx);
        rx
    }

    pub fn set_focus(&self, focused: bool) {
        if let Some(h) = self.host() {
            h.set_focus(focused as i32);
        }
    }

    fn mouse_event(&self, x: f32, y: f32, m: Modifiers) -> cef::MouseEvent {
        let buttons = self.state.borrow().buttons;
        cef::MouseEvent { x: x.round() as i32, y: y.round() as i32, modifiers: keys::flags(m) | buttons }
    }

    pub fn mouse_move(&self, x: f32, y: f32, m: Modifiers) {
        let ev = self.mouse_event(x, y, m);
        if let Some(h) = self.host() {
            h.send_mouse_move_event(Some(&ev), 0);
        }
    }

    pub fn mouse_button(&self, x: f32, y: f32, button: MouseButton, up: bool, click_count: usize, m: Modifiers) {
        let (kind, flag) = match button {
            MouseButton::Left => (cef::sys::cef_mouse_button_type_t::MBT_LEFT, keys::LEFT_BUTTON),
            MouseButton::Middle => (cef::sys::cef_mouse_button_type_t::MBT_MIDDLE, keys::MIDDLE_BUTTON),
            MouseButton::Right => (cef::sys::cef_mouse_button_type_t::MBT_RIGHT, keys::RIGHT_BUTTON),
        };
        {
            let mut s = self.state.borrow_mut();
            if up {
                s.buttons &= !flag;
            } else {
                s.buttons |= flag;
            }
        }
        let ev = self.mouse_event(x, y, m);
        if let Some(h) = self.host() {
            h.send_mouse_click_event(
                Some(&ev),
                cef::MouseButtonType::from(kind),
                up as i32,
                click_count.clamp(1, 3) as i32,
            );
        }
    }

    /// Scrolls by `dx`, `dy` pixels (positive `dy` scrolls the page up).
    pub fn wheel(&self, x: f32, y: f32, dx: f32, dy: f32, m: Modifiers) {
        let ev = self.mouse_event(x, y, m);
        if let Some(h) = self.host() {
            h.send_mouse_wheel_event(Some(&ev), dx.round() as i32, dy.round() as i32);
        }
    }

    /// Sends a key press or release. Returns false for keys it can't map.
    pub fn key(&self, input: &KeyInput<'_>) -> bool {
        let Some(events) = keys::translate(input) else { return false };
        if let Some(h) = self.host() {
            for ev in &events {
                h.send_key_event(Some(ev));
            }
        }
        true
    }

    // CEF requires a non-null range pointer even when replacing the
    // current composition. This is CefRange::InvalidRange().
    const IME_CURRENT: cef::Range = cef::Range { from: u32::MAX, to: u32::MAX };

    pub fn commit_text(&self, text: &str) {
        if let Some(host) = self.host() {
            host.ime_commit_text(Some(&CefString::from(text)), Some(&Self::IME_CURRENT), 0);
        }
    }

    pub fn preedit(&self, text: &str, selection: std::ops::Range<usize>) {
        if let Some(host) = self.host() {
            if text.is_empty() {
                host.ime_cancel_composition();
                return;
            }
            let len = text.encode_utf16().count();
            let cursor = cef::Range { from: selection.start.min(len) as u32, to: selection.end.min(len) as u32 };
            host.ime_set_composition(Some(&CefString::from(text)), None, Some(&Self::IME_CURRENT), Some(&cursor));
        }
    }

    /// Types text as if from the keyboard (used for IME commits and pastes).
    pub fn insert_text(&self, text: &str) {
        if let Some(h) = self.host() {
            for ev in keys::text_events(text) {
                h.send_key_event(Some(&ev));
            }
        }
    }

    /// Chromium's zoom level for this page: 0 is 100%, each step is 1.2x.
    pub fn zoom_level(&self) -> f64 {
        self.host().map(|h| h.zoom_level()).unwrap_or(0.0)
    }

    pub fn set_zoom_level(&self, level: f64) {
        if let Some(h) = self.host() {
            h.set_zoom_level(level);
        }
    }

    /// Takes the downloaded favicon (`None` if the page has none or it was
    /// cleared). Check `state().favicon_seq` to know when to call this.
    pub fn take_favicon(&self) -> Option<Frame> {
        self.state.borrow_mut().favicon.take()
    }

    pub fn audible_hint(&self) -> bool {
        // A running Web Audio graph may produce silence for the rest of
        // the page's life. Only describe a recent onset as audible.
        self.state.borrow().audible_since.is_some_and(|at| at.elapsed() < Duration::from_secs(6))
    }

    pub fn has_running_audio_context(&self) -> bool {
        !self.state.borrow().web_audio_running.is_empty()
    }

    pub fn clear_audible_hint(&self) {
        self.state.borrow_mut().audible_since = None;
    }

    pub fn set_audio_muted(&self, muted: bool) {
        self.state.borrow_mut().mute_requested = muted;
        if let Some(h) = self.host() {
            h.set_audio_muted(muted as i32);
        }
    }

    pub fn is_audio_muted(&self) -> bool {
        self.host().map(|h| h.is_audio_muted() == 1).unwrap_or_else(|| self.state.borrow().mute_requested)
    }

    /// Chromium can reset audio when replacing a renderer. Reconcile with
    /// the tab setting on the UI tick as well as at navigation commit.
    pub fn sync_audio_muted(&self) -> bool {
        if self.state.borrow().mute_requested && !self.is_audio_muted() {
            self.set_audio_muted(true);
        }
        self.is_audio_muted()
    }

    /// Ads and trackers blocked on the page being shown.
    pub fn blocked_ads(&self) -> u32 {
        adblock::blocked(self.state.borrow().browser_id)
    }

    /// Evaluates `expression` in the page (DevTools `Runtime.evaluate`, by
    /// value). The receiver gets the `result` object.
    pub fn evaluate(
        &self,
        expression: &str,
    ) -> futures::channel::oneshot::Receiver<Result<serde_json::Value, String>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        let params = serde_json::json!({"expression": expression, "returnByValue": true, "timeout": 15000});
        self.cdp("Runtime.evaluate", params, tx);
        rx
    }

    /// Like [`WebView::print_to_pdf`], returning a receiver for the outcome.
    pub fn save_pdf(&self, path: &str) -> futures::channel::oneshot::Receiver<bool> {
        let (tx, rx) = futures::channel::oneshot::channel();
        self.print_to_pdf(path, tx);
        rx
    }

    /// The page's open context menu request, if any.
    pub fn context_menu(&self) -> Option<ContextMenuInfo> {
        self.state.borrow().context_menu.clone()
    }

    /// Dismisses the context menu request (the UI's menu closed or ran a
    /// command itself). Returns false if none was open.
    pub fn close_context_menu(&self) -> bool {
        let cb = {
            let mut s = self.state.borrow_mut();
            s.context_menu = None;
            s.context_menu_callback.take()
        };
        // Outside the borrow: cancelling calls back into the handler.
        match cb {
            Some(cb) => {
                use cef::ImplRunContextMenuCallback;
                cb.cancel();
                true
            }
            None => false,
        }
    }

    /// Replaces the misspelled word the context menu was opened on.
    pub fn replace_misspelling(&self, word: &str) {
        if let Some(b) = self.browser() {
            spelling::replace(&b, word);
        }
    }

    /// Adds `word` to the profile's dictionary (it stops being flagged).
    pub fn add_to_dictionary(&self, word: &str) {
        if let Some(b) = self.browser() {
            spelling::add_to_dictionary(&b, word);
        }
    }

    /// Cut, copy, paste or select all in the frame the last context menu
    /// was opened on (or the focused frame).
    pub fn edit(&self, command: EditCommand) {
        let frame = self.state.borrow().context_menu_frame.clone().or_else(|| self.browser().and_then(|b| b.focused_frame()));
        if let Some(f) = frame {
            match command {
                EditCommand::Cut => f.cut(),
                EditCommand::Copy => f.copy(),
                EditCommand::Paste => f.paste(),
                EditCommand::SelectAll => f.select_all(),
            }
        }
    }

    pub fn close(&self) {
        // Our close, not the page's.
        {
            let mut s = self.state.borrow_mut();
            s.browser_id = 0;
            s.suppress_paints = true;
        }
        if let Some(h) = self.host() {
            h.close_browser(1);
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        self.close();
    }
}

/// Chromium's zoom presets, as page zoom factors (like Chrome's menu).
pub(crate) const ZOOM_STEPS: [f64; 17] =
    [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

/// Page zoom factor for a Chromium zoom level (each level is 1.2x).
pub fn zoom_factor(level: f64) -> f64 {
    1.2f64.powf(level)
}

/// The Chromium zoom level for a zoom factor.
pub fn zoom_level_for(factor: f64) -> f64 {
    if factor <= 0.0 { 0.0 } else { factor.ln() / 1.2f64.ln() }
}

/// The next preset zoom factor in `direction` (+1 in, -1 out) from `factor`.
pub fn next_zoom(factor: f64, direction: i32) -> f64 {
    const EPS: f64 = 0.005;
    if direction > 0 {
        ZOOM_STEPS.iter().copied().find(|z| *z > factor + EPS).unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else if direction < 0 {
        ZOOM_STEPS.iter().rev().copied().find(|z| *z < factor - EPS).unwrap_or(ZOOM_STEPS[0])
    } else {
        1.0
    }
}

/// What's wrong with the page beyond a failed load, worded for the agent.
fn page_problem(s: &ViewState) -> Option<String> {
    if let Some(why) = &s.crashed {
        return Some(format!(
            "the page crashed ({why}). Its content is gone; reload it with browser_reload (or browser_open the URL again) to recover"
        ));
    }
    if let Some(a) = &s.auth {
        let realm = if a.realm.is_empty() { String::new() } else { format!(", realm “{}”", a.realm) };
        let who = if a.is_proxy { format!("The proxy {}", a.site()) } else { a.site() };
        return Some(format!(
            "{who} asks for a username and password (HTTP {} sign-in{realm}). You can't enter these: use \
             browser_handoff so the user signs in with the prompt shown above the page",
            a.scheme
        ));
    }
    if s.unresponsive {
        return Some("the page stopped responding (a script may be stuck); wait a little, or reload it".into());
    }
    None
}

/// Turns what the user typed in the address bar into a URL: adds `https://`
/// to things that look like hosts, and searches everything else.
pub fn normalize_address(input: &str) -> String {
    let s = input.trim();
    if s.contains("://") || s.starts_with("about:") || s.starts_with("data:") {
        return s.to_string();
    }
    let looks_like_host = !s.contains(' ')
        && (s.contains('.') || s.starts_with("localhost"))
        && !s.ends_with('.');
    if looks_like_host {
        let scheme = if s.starts_with("localhost") || s.starts_with("127.") { "http" } else { "https" };
        format!("{scheme}://{s}")
    } else {
        let mut url = url::Url::parse("https://duckduckgo.com/").expect("static url");
        url.query_pairs_mut().append_pair("q", s);
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{AuthRequest, Idle, next_zoom, normalize_address, zoom_factor, zoom_level_for};
    use std::time::{Duration, Instant};

    #[test]
    fn deferred_tab_keeps_the_last_navigation_without_starting_cef() {
        let view = super::WebView::deferred("about:blank", 0, 0, 0., true);
        assert!(view.is_audio_muted());
        assert_eq!(view.visibility(), super::Visibility::Hidden);
        assert_eq!(view.state().width, 1);
        view.set_visibility(super::Visibility::Hidden);
        view.navigate("https://example.org/one");
        view.navigate("https://example.org/two");
        view.set_audio_muted(false);
        assert!(view.is_discarded());
        assert!(!view.is_audio_muted());
        let s = view.state();
        assert_eq!(s.url, "https://example.org/two");
        assert!(s.loading && s.discarded && s.frame.is_none());
        #[cfg(debug_assertions)]
        assert_eq!((s.document, s.document_status), (0, None));
    }

    #[test]
    fn hidden_tab_releases_queued_page_and_popup_paints() {
        let view = super::WebView::deferred("about:blank", 1, 1, 1., false);
        let frame = super::Frame { width: 1, height: 1, bgra: vec![0; 4] };
        {
            let mut s = view.state.borrow_mut();
            s.frame = Some(frame.clone());
            #[cfg(debug_assertions)]
            { s.previous_paint = Some(frame.clone()); }
            s.popup = Some(super::PopupLayer { x: 0, y: 0, width: 1, height: 1, frame: Some(frame), frame_seq: 1 });
        }
        view.set_hidden(true);
        let s = view.state();
        assert!(s.suppress_paints);
        assert!(s.frame.is_none());
        assert!(s.popup.as_ref().unwrap().frame.is_none());
        #[cfg(debug_assertions)]
        assert!(s.previous_paint.is_none());
    }

    #[test]
    fn zoom_steps() {
        assert_eq!(next_zoom(1.0, 1), 1.1);
        assert_eq!(next_zoom(1.0, -1), 0.9);
        assert_eq!(next_zoom(1.0, 0), 1.0);
        assert_eq!(next_zoom(5.0, 1), 5.0);
        assert_eq!(next_zoom(0.25, -1), 0.25);
        // Off-preset factors (from Chromium's own 1.2x levels) snap to the next preset.
        assert_eq!(next_zoom(1.2, 1), 1.25);
        assert_eq!(next_zoom(1.2, -1), 1.1);
        for z in [0.5, 1.0, 1.25, 3.0] {
            assert!((zoom_factor(zoom_level_for(z)) - z).abs() < 1e-9);
        }
        assert_eq!(zoom_level_for(1.0), 0.0);
    }

    #[test]
    fn idle_tabs_come_due() {
        let t0 = Instant::now();
        let after = Duration::from_secs(60);
        let mut idle = Idle::default();
        assert!(!idle.due(t0 + after * 2, after), "a visible tab is never due");
        idle.set_hidden(true, t0);
        assert!(!idle.due(t0 + Duration::from_secs(59), after));
        assert!(idle.due(t0 + after, after));
        // Hiding again doesn't restart the clock.
        idle.set_hidden(true, t0 + Duration::from_secs(30));
        assert!(idle.due(t0 + after, after));
        // Showing it does.
        idle.set_hidden(false, t0 + Duration::from_secs(61));
        assert!(!idle.due(t0 + after * 10, after));
        idle.set_hidden(true, t0 + Duration::from_secs(100));
        assert!(!idle.due(t0 + Duration::from_secs(150), after));
        assert!(idle.due(t0 + Duration::from_secs(160), after));
        // A clock that goes backwards doesn't panic.
        assert!(!idle.due(t0, after));
    }

    #[test]
    fn auth_sites() {
        let mut a = AuthRequest { host: "example.com".into(), port: 443, realm: String::new(), scheme: "basic".into(), is_proxy: false };
        assert_eq!(a.site(), "example.com");
        a.port = 8080;
        assert_eq!(a.site(), "example.com:8080");
    }

    #[test]
    fn addresses() {
        assert_eq!(normalize_address("example.com"), "https://example.com");
        assert_eq!(normalize_address("localhost:3000"), "http://localhost:3000");
        assert_eq!(normalize_address("https://a.b/c"), "https://a.b/c");
        assert!(normalize_address("bass guitar nut").starts_with("https://duckduckgo.com/?q=bass+guitar+nut"));
    }
}
