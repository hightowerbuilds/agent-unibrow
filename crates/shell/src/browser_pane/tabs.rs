//! Tabs: opening, closing and switching them, the agent's own tab, pages
//! kept in the background, sound, and the tab strip.

use super::tab_icons::{TabIcon, tab_icon};
use super::*;
#[cfg(unibrow_gpu)]
use super::gpu::create as open_browser;
#[cfg(not(unibrow_gpu))]
fn open_browser(url: &str, w: i32, h: i32, scale: f32) -> Result<WebView, String> {
    WebView::create(url, w, h, scale)
}
use rail_browser::bridge::{PaneSource, SplitPane, SplitLayout};

/// The strip and toolbar follow every selection. The pump wakes only the
/// selection that survives a burst, without a timer or task for each tab.
#[derive(Default)]
pub(super) struct TabLoad {
    selection: Option<(u32, Instant)>,
    rapid: bool,
}

impl TabLoad {
    fn select(&mut self, id: u32, now: Instant) {
        if let Some((old, at)) = self.selection {
            if old == id { return; }
            self.rapid = now.duration_since(at) < Duration::from_millis(100);
        }
        self.selection = Some((id, now));
    }

    fn waiting(&self, id: u32, cold: bool, urgent: bool, now: Instant) -> bool {
        let Some((selected, at)) = self.selection else { return false };
        if urgent || selected != id { return false; }
        // Even an isolated cold open should paint its chrome before CEF
        // starts. A live tab only waits during rapid switching.
        let ms = if cold { 100 } else if self.rapid { 32 } else { 0 };
        now.duration_since(at) < Duration::from_millis(ms)
    }
}

#[test]
fn tab_load_only_wakes_the_settled_selection() {
    let mut load = TabLoad::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    load.select(1, start);
    assert!(!load.waiting(1, false, false, start));
    for i in 2..=102 {
        let now = at(i as u64 * 10);
        load.select(i, now);
        assert!(load.waiting(i, true, false, now));
        assert!(load.waiting(i, false, false, now));
        assert!(!load.waiting(i, true, true, now));
    }
    load.select(102, at(1050)); // re-focusing must not postpone wake-up
    assert!(!load.waiting(102, false, false, at(1052)));
    assert!(load.waiting(102, true, false, at(1119)));
    assert!(!load.waiting(102, true, false, at(1120)));
    load.select(103, at(1300));
    assert!(!load.waiting(103, false, false, at(1300)));
    assert!(load.waiting(103, true, false, at(1300)));
}

/// Marks the tab the agent is working in.
pub(super) fn agent_badge() -> gpui::Div {
    div().flex_none().px_1().rounded_sm().bg(rgb(theme::ACCENT)).text_color(rgb(theme::BG)).child("agent")
}

impl Tab {
    /// Whether the tab has sound to mute, or is muted.
    pub(super) fn sounds(&self) -> bool {
        self.audio.audible || self.audio.muted || self.view.has_running_audio_context()
    }

    /// The site's icon, or a ring until there is one.
    pub(super) fn icon(&self) -> gpui::AnyElement {
        match &self.favicon {
            Some(image) => img(image.clone()).size(px(14.)).flex_none().into_any_element(),
            None => div()
                .size(px(14.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(theme::MUTED))
                .child(if self.chrome.loading { "◌" } else { "○" })
                .into_any_element(),
        }
    }

    /// Puts up a new frame. Returns the old one if the window has to release
    /// it. Nothing is drawn while the window is on another workspace or the
    /// screen is off: frames replaced then are freed here, as waiting for the
    /// next draw would keep every one of them in memory.
    fn show_image(&mut self, image: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        let drawn = std::mem::take(&mut self.image_drawn);
        self.image.replace(image).filter(|_| drawn)
    }
}

/// Something in the tab bar: a frame's label, or a tab by its index.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StripEntry {
    Frame(usize),
    Tab(usize),
}

impl BrowserPane {
    /// Picks up tab `i`'s new frame, if it painted one. The focused tab's
    /// also goes to a pending screenshot. Returns whether anything changed.
    pub(super) fn take_tab_frame(&mut self, i: usize, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let t = &mut self.tabs[i];
        let (seq, loading, pending) = {
            let st = t.view.state();
            // Buffered software can retain a paint across pump ticks.
            #[cfg(debug_assertions)]
            let pending = t.meter.is_some() && st.frame.is_some();
            #[cfg(not(debug_assertions))]
            let pending = false;
            (st.frame_seq, st.loading, pending)
        };
        if loading && t.painted {
            t.painted = false;
            changed = true;
        }
        #[cfg(unibrow_gpu)]
        let pending = pending || gpu::pending(&t.view);
        if seq == t.last_seq && !pending {
            return changed;
        }
        t.last_seq = seq;
        if !loading && !t.painted {
            t.painted = true;
            changed = true;
        }
        #[cfg(unibrow_gpu)]
        if let Some(image) = gpu::take(&t.view, t.meter.as_ref()) {
            self.retired.extend(t.show_image(image));
            return true;
        }
        #[cfg(debug_assertions)]
        let frame = match &t.meter {
            Some(meter) => meter.next_frame(&t.view),
            None => t.view.take_frame(),
        };
        #[cfg(not(debug_assertions))]
        let frame = t.view.take_frame();
        let Some(frame) = frame else { return changed };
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
            let old = self.tabs[i].show_image(img);
            self.retired.extend(old);
            changed = true;
        }
        changed
    }

    /// Per-tab upkeep: zoom, favicons, the sound indicator and context
    /// menus. Returns whether anything visible changed.
    pub(super) fn tick_tabs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let now = Instant::now();
        let mut audio_checks = Vec::new();
        let mut icons_saved = false;
        let active_id = self.tabs.get(self.active).map(|t| t.id);
        let visible_split = self.split_shown().to_vec();
        for t in self.tabs.iter_mut() {
            if t.view.is_discarded() {
                let muted = t.view.is_audio_muted();
                changed |= t.audio.muted != muted;
                t.audio.muted = muted;
                continue;
            }
            // Zoom: the level the user chose for this site this session.
            // Re-applied when Chromium resets it (a navigation to another site).
            let want = if self.site_zoom.is_empty() { 0.0 } else {
                self.site_zoom.get(&zoom_key(&t.chrome.url)).copied().unwrap_or(0.0)
            };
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

            let muted = t.view.sync_audio_muted();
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
            let visible_web = (Some(t.id) == active_id || visible_split.contains(&t.id))
                && (t.chrome.url.starts_with("https://") || t.chrome.url.starts_with("http://"));
            if due && (t.audio.audible || t.audio.available || visible_web || self.playlist.tab == Some(t.id))
                && !t.audio.checking && t.chrome.dialog.is_none() {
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
                    if let Some(old) = self.menu.take()
                        && old.tab_id != t.id
                        && let Some(o) = self.tabs.iter().find(|o| o.id == old.tab_id)
                    {
                        o.view.close_context_menu();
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

    pub(super) fn audio_checked(&mut self, id: u32, url: &str, verdict: Option<serde_json::Value>, cx: &mut Context<Self>) {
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
        self.playlist_media(id, url, &v, cx);
    }

    pub(super) fn toggle_playback(&mut self, id: u32, cx: &mut Context<Self>) {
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
    pub(super) fn view(&self) -> Option<&WebView> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    /// Index of the tab the agent's browser tools act on: its own tab, or
    /// the active one.
    pub(super) fn agent_index(&self) -> Option<usize> {
        self.agent_tab
            .and_then(|a| self.index_of(a.id))
            .or_else(|| (self.active < self.tabs.len()).then_some(self.active))
    }

    /// The tab to mark in the tab strip as the agent's, if any.
    pub(super) fn agent_marked(&self) -> Option<u32> {
        let working = self.agent_busy && self.agent_driving;
        let chosen = self.agent_tab.is_some_and(|a| a.chosen);
        if working || chosen { self.agent_index().map(|i| self.tabs[i].id) } else { None }
    }

    /// What the agent should know about the tab it works in: that the user
    /// is looking at another one, or that it's a popup.
    pub(super) fn tab_note(&self, i: usize) -> Option<String> {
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

    /// Makes a tab look as if its page is playing sound.
    #[cfg(test)]
    pub(crate) fn test_sound(&mut self, index: usize, cx: &mut Context<Self>) {
        let audio = &mut self.tabs[index].audio;
        (audio.audible, audio.available, audio.playing) = (true, true, true);
        cx.notify();
    }

    /// Exercise the actual tab strip and toolbar without starting Chromium.
    #[cfg(test)]
    pub(crate) fn test_tabs(&mut self, count: usize, cx: &mut Context<Self>) {
        assert!(self.unavailable.is_some());
        self.unavailable = None;
        self.chrome_only = true;
        for i in 0..count {
            let url = format!("https://example.test/{i}");
            self.add_tab(WebView::deferred(&url, 800, 600, 1., false), &url, false, None, cx);
        }
        self.activate(0, cx);
    }

    /// The tabs on screen (the active one, and the split) are shown; the
    /// agent's tab, while it works there, and tabs it's looking at stay live
    /// off screen; every other tab is hidden.
    pub(super) fn sync_visibility(&self) {
        #[cfg(test)]
        if self.chrome_only { return; }
        let working = if self.agent_busy && !self.agent_tab_gone { self.agent_index() } else { None };
        let split = self.split_shown();
        let now = Instant::now();
        for (i, t) in self.tabs.iter().enumerate() {
            let targeted = Some(i) == working || self.peeked.contains_key(&t.id);
            let v = if i == self.active || split.contains(&t.id) {
                // Behind the sidebar tab: live, but not on screen.
                if self.sidebar_shown && self.sidebar_tab.is_some() { Visibility::Working } else { Visibility::Shown }
            } else if targeted {
                Visibility::Working
            } else {
                Visibility::Hidden
            };
            let was = t.view.visibility();
            if was == v { continue; }
            let urgent = targeted || !split.is_empty() || self.playlist.tab == Some(t.id);
            if was == Visibility::Hidden && self.tab_load.waiting(t.id, t.view.is_discarded(), urgent, now) { continue; }
            debug(|| format!("tab {} is now {v:?}", t.id));
            t.view.set_visibility(v);
            if i == self.active && v == Visibility::Shown && self.page_focused {
                t.view.set_focus(true);
            }
        }
    }

    /// Opens a tab at `url`. Background tabs start hidden.
    pub(super) fn open_tab(&mut self, url: &str, activate: bool, cx: &mut Context<Self>) -> Result<u32, String> {
        let view = self.user_tab_view(url, false)?;
        Ok(self.add_tab(view, url, activate, None, cx))
    }

    pub(super) fn user_tab_view(&self, url: &str, muted: bool) -> Result<WebView, String> {
        #[cfg(debug_assertions)]
        if self.desktop_port {
            let (w, h, scale) = self.size.ok_or("The browser isn't laid out yet.")?;
            return Ok(WebView::deferred(url, w, h, scale, muted));
        }
        self.create_tab_view(url, muted)
    }

    /// Startup and playlist playback need a real host immediately.
    pub(super) fn open_live_tab(&mut self, url: &str, cx: &mut Context<Self>) -> Result<u32, String> {
        let view = self.create_tab_view(url, false)?;
        Ok(self.add_tab(view, url, true, None, cx))
    }

    // Mute the native tab before the first website request. This also
    // covers redirects, cross-origin players and later navigations.
    pub(super) fn create_tab_view(&self, url: &str, muted: bool) -> Result<WebView, String> {
        let (w, h, scale) = self.size.ok_or("The browser isn't laid out yet.")?;
        if !muted {
            return open_browser(url, w, h, scale);
        }
        let view = open_browser("about:blank", w, h, scale)?;
        view.set_audio_muted(true);
        if !view.is_audio_muted() {
            return Err("Could not mute the tab. The page was not opened.".into());
        }
        view.navigate(url);
        Ok(view)
    }

    /// Adds a tab for `view`. `agent` makes it the agent's tab (with
    /// whether the agent chose it), before it's shown or hidden.
    pub(super) fn add_tab(&mut self, view: WebView, url: &str, activate: bool, agent: Option<bool>, cx: &mut Context<Self>) -> u32 {
        let id = next_tab_id();
        if let Some(chosen) = agent {
            self.agent_tab = Some(AgentTab { id, chosen });
        }
        let deferred = view.is_discarded();
        let chrome = Chrome { url: url.to_string(), loading: deferred, ..Default::default() };
        let muted = view.is_audio_muted();
        self.tabs.push(Tab {
            #[cfg(debug_assertions)]
            meter: None,
            id,
            view,
            opener: None,
            chrome,
            favicon: None,
            favicon_seq: 0,
            zoom: 0.0,
            zoom_asked: None,
            audio: Audio { muted, ..Default::default() },
            reader: None,
            recorded: false,
            counted_url: String::new(),
            counted_blocked: 0,
            loaded: false,
            image: None,
            image_drawn: false,
            last_seq: u64::MAX,
            painted: false,
            applied: self.size.map(|(w, h, s)| (w, h, (s * 100.0) as u32)).unwrap_or_default(),
        });
        if activate {
            self.activate(self.tabs.len() - 1, cx);
        } else {
            // Restored placeholders already start hidden. No need to walk
            // the whole session on every insertion.
            if !deferred || agent.is_some() || self.tabs.len() == 1 { self.sync_visibility(); }
            cx.notify();
        }
        id
    }

    /// Where a tab opened by tab `from` goes; see [`placement`].
    pub(super) fn placement_for(&self, from: u32, foreground: bool) -> (bool, bool) {
        let from_agent = self.agent_tab.is_some_and(|a| a.id == from);
        let from_active = self.tabs.get(self.active).is_some_and(|t| t.id == from);
        placement(from_agent, from_active, foreground)
    }

    /// A link on tab `from` asked for a new tab.
    pub(super) fn open_tab_from(&mut self, from: u32, url: &str, foreground: bool, cx: &mut Context<Self>) -> Result<u32, String> {
        let (show, follow) = self.placement_for(from, foreground);
        let view = if follow { self.create_tab_view(url, false)? } else { self.user_tab_view(url, false)? };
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
    pub(super) fn adopt_popup(&mut self, opener: u32, view: WebView, cx: &mut Context<Self>) {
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
    pub(super) fn check_opener(&mut self, id: u32, opener: u32, attempt: u32, cx: &mut Context<Self>) {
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

    pub(super) fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if index != self.active {
            self.cancel_manual();
            self.cancel_composition();
            if self.page_focused && let Some(old) = self.view() { old.set_focus(false); }
        }
        // Leaving a tab ends its fullscreen video.
        if index != self.active
            && let Some(old) = self.tabs.get(self.active)
            && old.view.is_fullscreen()
        {
            old.view.exit_fullscreen();
        }
        self.present_tab(index, index != self.active || self.tabs.len() == 1, cx);
    }

    fn present_tab(&mut self, index: usize, switched: bool, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.nav_menu = None;
        self.tab_menu = None;
        if index != self.active { self.stop_studio(cx); }
        self.active = index;
        self.focus_frame_tab(self.tabs[index].id);
        // An already-visible split pane won't get a visibility transition.
        if switched && self.page_focused && self.tabs[index].view.visibility() == Visibility::Shown {
            self.tabs[index].view.set_focus(true);
        }
        #[cfg(debug_assertions)]
        if self.desktop_port { self.tab_load.select(self.tabs[index].id, Instant::now()); }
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
        } else if switched {
            let url = self.chrome.shown_url();
            self.address.update(cx, |a, cx| a.set_text_selected(&url, cx));
        }
        cx.notify();
    }

    pub(super) fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tab_menu = None;
        let closing_active = index == self.active;
        let sibling = self.split_shown().iter().copied().find(|id| *id != self.tabs[index].id);
        let (id, opener) = (self.tabs[index].id, self.tabs[index].opener);
        if self.menu.as_ref().is_some_and(|m| m.tab_id == id) {
            self.close_menu(cx);
        }
        if self.nav_menu.as_ref().is_some_and(|m| m.tab_id == id) {
            self.nav_menu = None;
        }
        if self.playlist.tab == Some(id) { self.playlist = Default::default(); }
        if closing_active {
            self.cancel_manual();
            self.cancel_composition();
        }
        if self.pressed == Some(id) { self.pressed = None; }
        let mut closed = self.tabs.remove(index);
        // Hand the window every texture it might still have in its atlas.
        self.retired.extend(closed.image.take());
        self.retired.extend(closed.favicon.take());
        drop(closed);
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
            let _ = self.open_tab(&crate::preferences::homepage(), true, cx);
            return;
        }
        if index < self.active || (closing_active && self.active >= self.tabs.len()) {
            self.active = self.active.saturating_sub(1);
        }
        if closing_active {
            // Closing a popup returns to the page that opened it; closing a
            // pane of a split, to another pane.
            let pane = sibling.and_then(|s| self.index_of(s));
            let next = opener.and_then(|o| self.index_of(o)).or(pane).unwrap_or(self.active);
            self.present_tab(next, true, cx);
        } else {
            self.screen_changed(cx);
        }
    }

    pub(super) fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub(super) fn arrange_tabs(&mut self, panes: Vec<SplitPane>, layout: Option<SplitLayout>, cx: &mut Context<Self>) -> Result<(), String> {
        let choices = SplitLayout::choices(panes.len());
        if choices.is_empty() || layout.is_some_and(|l| !choices.iter().any(|(kind, _)| *kind == l)) {
            return Err("Invalid layout for this number of tabs.".into());
        }
        // Check every reference before creating pages or muting existing tabs.
        let mut ids = Vec::new();
        for pane in &panes {
            if let PaneSource::Tab(id) = pane.source {
                if self.index_of(id).is_none() {
                    return Err(format!("No tab {id}."));
                }
                if ids.contains(&id) {
                    return Err("Choose distinct tabs for each pane.".into());
                }
                ids.push(id);
            }
        }
        // Hold new views here until creation succeeds for the whole group.
        let mut views = Vec::new();
        for pane in &panes {
            if let PaneSource::Url(url) = &pane.source {
                views.push(self.create_tab_view(url, pane.muted)?);
            }
        }
        let mut views = views.into_iter();
        ids.clear();
        for pane in panes {
            let id = match pane.source {
                PaneSource::Tab(id) => {
                    if pane.muted {
                        let tab = &self.tabs[self.index_of(id).unwrap()];
                        tab.view.set_audio_muted(true);
                    }
                    id
                }
                PaneSource::Url(url) => self.add_tab(views.next().unwrap(), &url, false, None, cx),
            };
            ids.push(id);
        }
        self.show_page(cx);
        self.set_frame(ids, layout, cx)
    }

    pub(super) fn apply_tab_op(&mut self, op: TabOp, cx: &mut Context<Self>) -> Result<(), String> {
        // Any tab choice settles where the agent works.
        let picks = !matches!(op, TabOp::List | TabOp::Close { .. } | TabOp::RenameFrame { .. });
        let r = match op {
            TabOp::List => Ok(()),
            TabOp::RenameFrame { id, name } => self.rename_tab_frame(id, &name, cx),
            TabOp::New { url, background, muted } => {
                // The agent's own blank tab: it has nothing to do on home.
                let url = url.map(|u| normalize_address(&u)).unwrap_or_else(|| "about:blank".to_string());
                let view = self.create_tab_view(&url, muted)?;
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
            TabOp::Split { panes, layout } => {
                self.arrange_tabs(panes, layout, cx)?;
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

    pub(super) fn tab_infos(&self) -> Vec<TabInfo> {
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
                frame: self.frame_of(t.id).map(|index| (index + 1, self.frames[index].name.clone())),
                pane: self.split_shown().iter().position(|id| *id == t.id).map(|index| (self.layout(), index)),
                muted: t.view.is_audio_muted(),
                playing: t.audio.playing,
            })
            .collect()
    }

    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_user_tab(cx) {
            window.focus(&self.address.focus_handle(cx));
        }
    }

    pub(super) fn open_user_tab(&mut self, cx: &mut Context<Self>) -> bool {
        self.show_page(cx);
        if self.open_tab(&crate::preferences::homepage(), true, cx).is_err() {
            return false;
        }
        // Keep an external site's address visible, ready to type over.
        let url = self.chrome.shown_url();
        self.address.update(cx, |a, cx| a.set_text_selected(&url, cx));
        true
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
        for t in self.tabs.iter().filter(|t| !t.view.is_discarded() && rail_browser::app_pages::is_app_page(&t.chrome.url)) {
            drop(t.view.evaluate("window.home && window.home.refresh()"));
        }
    }

    /// Update the built-in page without dropping an unfinished Ask draft.
    pub(crate) fn refresh_home_theme(&self) {
        for t in self.tabs.iter().filter(|t| !t.view.is_discarded() && rail_browser::app_pages::is_app_page(&t.chrome.url)) {
            drop(t.view.evaluate(r#"document.querySelector('link[href^="/theme.css"]')?.setAttribute('href', '/theme.css?' + Date.now())"#));
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn reload_dev_pages(&self) {
        for tab in &self.tabs {
            let local = rail_browser::app_pages::is_app_page(&tab.view.state().url);
            if local {
                tab.view.reload();
                eprintln!("dev: reloaded app page in tab {}", tab.id);
            }
        }
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        self.close_tab(self.active, cx);
    }

    pub fn cycle_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.show_page(cx);
        let n = self.tabs.len();
        if n > 1 {
            // In the order they're shown, collapsed frames included.
            let order = self.tab_order();
            let at = order.iter().position(|i| *i == self.active).unwrap_or(0);
            let next = if forward { (at + 1) % n } else { (at + n - 1) % n };
            self.activate(order[next], cx);
        }
    }

    /// What the tab bar shows, in order: a frame's tabs follow its label,
    /// where its first tab is. A collapsed frame is its label alone.
    fn strip_entries(&self) -> Vec<StripEntry> {
        let mut entries = Vec::new();
        let mut seen = Vec::new();
        for (i, t) in self.tabs.iter().enumerate() {
            let Some(index) = self.frame_of(t.id) else {
                entries.push(StripEntry::Tab(i));
                continue;
            };
            if seen.contains(&index) {
                continue;
            }
            seen.push(index);
            entries.push(StripEntry::Frame(index));
            if !self.frames[index].collapsed {
                entries.extend(self.frame_members(index).map(StripEntry::Tab));
            }
        }
        entries
    }

    /// A frame's tabs, by their place in the tab list.
    fn frame_members(&self, index: usize) -> impl Iterator<Item = usize> {
        let members = &self.frames[index].tabs;
        self.tabs.iter().enumerate().filter(|(_, t)| members.contains(&t.id)).map(|(i, _)| i)
    }

    /// Every tab in the order shown, those in collapsed frames too.
    fn tab_order(&self) -> Vec<usize> {
        self.strip_entries().into_iter().flat_map(|entry| match entry {
            StripEntry::Tab(i) => vec![i],
            StripEntry::Frame(index) if self.frames[index].collapsed => self.frame_members(index).collect(),
            StripEntry::Frame(_) => Vec::new(),
        }).collect()
    }

    /// A small picture in a tab that acts without switching to the tab.
    pub(super) fn tab_icon_button(&self, id: (&'static str, usize), name: &'static str, icon: TabIcon, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        self.icons.button(id, name, cx)
            .flex_none()
            .p(px(2.))
            .rounded_sm()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme::HOVER)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(tab_icon(icon))
    }

    pub(super) fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let agent_tab = self.agent_marked();
        let entries = self.strip_entries();
        // With little room each, titles get the space: only the tab on screen
        // and the one under the pointer show their ×.
        let crowded = entries.len() > 6;
        // Keep the tab on screen in view when there are too many to fit.
        let shown = (self.tabs.get(self.active).map(|t| t.id), entries.len());
        if self.strip_shown.replace(shown) != shown {
            let at = entries.iter().position(|e| *e == StripEntry::Tab(self.active)).or_else(|| {
                let frame = self.frame_of(shown.0?)?;
                entries.iter().position(|e| *e == StripEntry::Frame(frame))
            });
            if let Some(at) = at {
                self.strip_scroll.scroll_to_item(at);
            }
        }
        div()
            .key_context(crate::tooltip::CONTEXT)
            .flex()
            .items_end()
            .gap_1()
            .px_2()
            .pt_1()
            .bg(rgb(theme::BG))
            .children(self.sidebar_tab_view(cx))
            .child(div()
                // Shrinks its tabs to a point, then scrolls.
                .id("tab-list")
                .flex()
                .items_end()
                .gap(px(2.))
                .min_w(px(0.))
                .overflow_x_scroll()
                .track_scroll(&self.strip_scroll)
                .children(entries.into_iter().map(|entry| {
                let i = match entry {
                    StripEntry::Frame(index) => return self.frame_chip(index, cx),
                    StripEntry::Tab(i) => i,
                };
                let t = &self.tabs[i];
                let active = i == self.active && !self.sidebar_shown;
                let title = if t.chrome.title.is_empty() {
                    if t.chrome.loading && !t.view.is_discarded() { "Loading…".to_string() } else { t.chrome.url.clone() }
                } else {
                    t.chrome.title.clone()
                };
                let id = t.id;
                let agents = agent_tab == Some(t.id);
                let frame = self.frame_of(id);
                let paned = frame.is_some();
                let color = frame.map_or(theme::ACCENT, |f| self.frames[f].color());
                let background = match (paned, active) {
                    (true, true) => theme::wash(color, true),
                    (true, false) => theme::wash(color, false),
                    (false, true) => theme::RAISED,
                    (false, false) => theme::BG,
                };
                // A popup window shows which tab opened it.
                let title = match t.opener {
                    Some(_) => format!("⧉ {title}"),
                    None => title,
                };
                let icon = t.icon();
                let sound = t.sounds().then(|| {
                    let icon = TabIcon::sound(t.audio.audible, t.audio.muted);
                    self.tab_icon_button(("tab-sound", id as usize), if t.audio.muted { "Unmute tab" } else { "Mute tab" }, icon, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_mute(id, cx);
                        }))
                });
                let playback = t.audio.available.then(|| {
                    let (name, icon) = if t.audio.playing { ("Pause", TabIcon::Pause) } else { ("Play", TabIcon::Play) };
                    self.tab_icon_button(("tab-playback", id as usize), name, icon, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_playback(id, cx);
                        }))
                });
                div()
                    .id(("tab", t.id as usize))
                    .debug_selector(move || format!("browser-tab-{i}"))
                    .when(!self.frames.is_empty(), |tab| {
                        tab.on_drag(frames::TabDrag::new(id, &title), frames::TabDrag::preview)
                    })
                    .group("tab")
                    .relative()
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
                    .bg(rgb(background))
                    .text_color(rgb(if active || paned { theme::FG } else { theme::MUTED }))
                    .when(agents || paned, |d| d.border_t_2().border_color(rgb(color)))
                    .when(!agents && !paned, |d| d.pt(px(6.)))
                    .when(!active, |d| d.cursor_pointer().hover(move |s| s.bg(rgb(if paned { theme::wash(color, true) } else { theme::RAISED }))))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.page_focus);
                        this.tab_menu = Some((id, ev.position));
                        cx.notify();
                    }))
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
                    .child(div().flex_1().min_w(px(0.)).child(theme::one_line(title)))
                    // The tab the agent is working in.
                    .when(agents, |d| {
                        d.child(agent_badge())
                    })
                    .children(playback)
                    .children(sound)
                    .child(
                        self.icons.button(("tab-close", t.id as usize), "Close tab", cx)
                            .px_1()
                            .rounded_sm()
                            .text_color(rgb(theme::MUTED))
                            .hover(|s| s.bg(rgb(theme::HOVER)).text_color(rgb(theme::FG)))
                            .when(crowded && !active, |d| {
                                d.absolute().right(px(2.)).bg(rgb(theme::RAISED)).invisible()
                                    .group_hover("tab", |s| s.visible())
                                    .focus(|s| s.visible())
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(i) = this.index_of(id) {
                                    this.close_tab(i, cx);
                                }
                            }))
                            .child("×"),
                    )
                    .into_any_element()
            })))
            .child(
                self.icons.button("tab-new", "New tab", cx)
                    .flex_none()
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
            .when(!self.frames.is_empty(), |d| d.child(self.new_frame_button(cx)))
    }

    /// Closes the pages of tabs that have been in the background too long
    /// (they reload when shown). Returns true if any were discarded.
    pub(super) fn discard_idle_tabs(&mut self) -> bool {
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
}
