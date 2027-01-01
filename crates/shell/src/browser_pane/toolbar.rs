//! The toolbar: back and forward with their history lists, the address
//! bar, find, zoom, reader view, downloads, screenshot, bookmark and focus.

use super::*;

impl BrowserPane {
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        window.focus(&self.find_input.focus_handle(cx));
        cx.notify();
    }

    /// Opens find with `words` and scrolls to where the page says them.
    pub fn show_text(&mut self, words: &str, cx: &mut Context<Self>) {
        self.show_page(cx);
        self.find_open = true;
        self.find_input.update(cx, |i, cx| i.set_text(words, cx));
        if let Some(v) = self.view() {
            v.find(words, true, false);
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn toggle_mute(&mut self, id: u32, cx: &mut Context<Self>) {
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

    pub(super) fn show_reader(&mut self, id: u32, source: String, article: Option<serde_json::Value>, cx: &mut Context<Self>) {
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

    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = |button: gpui::Stateful<gpui::Div>, label: gpui::AnyElement, enabled: bool| {
            button
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .text_sm()
                .text_color(rgb(if enabled { theme::FG } else { theme::DISABLED }))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(theme::RAISED))))
                .child(label)
        };
        let loading = self.chrome.loading;
        let navigation = div()
            .flex()
            .flex_grow()
            .flex_basis(px(420.))
            .min_w(px(0.))
            .items_center()
            .gap_1()
            .child(self.history_button(nav(self.icons.button("back", "Back", cx), "←".into_any_element(), self.chrome.can_go_back), true, cx))
            .child(self.history_button(
                nav(self.icons.button("forward", "Forward", cx), "→".into_any_element(), self.chrome.can_go_forward),
                false,
                cx,
            ))
            .child(nav(
                self.icons.button("reload", if loading { "Stop loading" } else { "Reload" }, cx),
                if loading { "✕".into_any_element() } else { tab_icons::unibrow(!self.tabs.is_empty()).into_any_element() },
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
            .children(self.shield_button(cx))
            .children(self.login_button(cx))
            .child(self.reader_button(cx))
            .child(self.screenshot_button(cx))
            .children(self.studio_stop_button(cx))
            // Nothing to bookmark, watch or focus on the app's own pages.
            .when(!rail_browser::app_pages::is_app_page(&self.chrome.url), |d| {
                d.child(self.bookmark_button(cx)).child(self.alert_button(cx)).child(self.focus_button(cx))
            })
            .children(self.downloads_button(cx));

        // Keep all arrangement choices together on the right. Give them a
        // second line before they squeeze the address field out of view.
        let pane_tools = div().flex().flex_none().items_center().gap_1()
            .child(self.split_button(cx)).children(self.layout_dots(cx));
        div()
            .key_context(crate::tooltip::CONTEXT)
            .flex()
            .when(!self.split_shown().is_empty(), |d| d.flex_wrap())
            .items_center()
            .justify_end()
            .gap_1()
            .p_2()
            .bg(theme::surface())
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(navigation)
            .child(pane_tools)
    }

    /// Back or Forward: a click goes one step; a right click or a long
    /// press lists the tab's history that way (3.3).
    pub(super) fn history_button(&self, button: gpui::Stateful<gpui::Div>, back: bool, cx: &mut Context<Self>) -> impl IntoElement {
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
    pub(super) fn open_nav_menu(&mut self, back: bool, cx: &mut Context<Self>) {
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
        self.nav_menu = (!items.is_empty()).then_some(NavMenu { back, tab_id: t.id, items });
        cx.notify();
    }

    /// Goes straight to history entry `index` of tab `tab_id`, however many
    /// steps away. DevTools numbers the entries the same way Chromium's
    /// list does and jumps by entry id.
    pub(super) fn jump_history(&mut self, tab_id: u32, index: usize, cx: &mut Context<Self>) {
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
    pub(super) fn nav_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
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
                .bg(rgb(theme::RAISED))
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
                        .hover(|s| s.bg(rgb(theme::HOVER)))
                        .on_click(cx.listener(move |this, _, _, cx| this.jump_history(tab_id, index, cx)))
                        .child(div().flex_1().min_w(px(0.)).child(theme::one_line(SharedString::from(label.clone()))))
                })),
        )
    }

    /// The page's zoom when it isn't 100%; clicking resets it.
    pub(super) fn zoom_badge(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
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
                .bg(rgb(theme::RAISED))
                .text_color(rgb(theme::MUTED))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::HOVER)).text_color(rgb(theme::FG)))
                .on_click(cx.listener(|this, _, _, cx| this.zoom(0, cx)))
                .child(SharedString::from(format!("{percent}%"))),
        )
    }

    pub(super) fn reader_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .bg(rgb(theme::RAISED))
            .text_color(rgb(if !can {
                theme::DISABLED
            } else if on {
                theme::ACCENT
            } else {
                theme::MUTED
            }))
            .when(can, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_reader(cx)))
            })
            .child(if on { "Exit reader" } else { "Reader" })
    }

    pub(super) fn downloads_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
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
                .bg(rgb(theme::RAISED))
                .text_color(rgb(if active > 0 { theme::ACCENT } else { theme::FG }))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::HOVER)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.downloads_open = !this.downloads_open;
                    cx.notify();
                }))
                .child(label),
        )
    }

    /// The find bar (Ctrl+F) and the downloads list, under the toolbar.
    pub(super) fn panels(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                        .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::FG)).child(theme::one_line(d.name)))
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
    pub(super) fn screenshot_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can = self.view().is_some();
        let ink = rgb(if can { theme::MUTED } else { theme::DISABLED });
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

    pub(super) fn bookmark_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                theme::DISABLED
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

    /// Opens the Long Cron tab, where the user picks what to hear about.
    pub(super) fn alert_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can = site_of(&self.chrome.url).is_some();
        self.icons.button("alert-me", "Alert me about this page", cx)
            .w(px(28.))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .when(can, |d| {
                d.cursor_pointer().hover(|s| s.bg(rgb(theme::RAISED))).on_click(cx.listener(|_, _, _, cx| cx.emit(AlertMe)))
            })
            .child(tab_icons::bell(can))
    }

    pub(super) fn focus_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .bg(rgb(theme::RAISED))
            .text_color(rgb(if site.is_none() {
                theme::DISABLED
            } else if focused {
                theme::ACCENT
            } else {
                theme::MUTED
            }))
            .when(site.is_some(), |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_focus_current(cx)))
            })
            .child(if focused { "● In focus" } else { "◎ Focus" })
    }
}
