//! The History sidebar tab: visits by day with search, bookmarks, and the
//! pins that put a page on the home page.

use super::*;

impl Shell {
    /// The Bookmarks sub-tab.
    pub(super) fn render_bookmarks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let marks = self.lists.bookmarks(&self.store);
        let empty = marks.is_empty();
        div()
            .id("bookmarks-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .py_1()
            .when(empty, |d| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(rgb(theme::MUTED))
                        .child("No bookmarks yet. Use ☆ in the browser toolbar to bookmark the page you're on."),
                )
            })
            .children(marks.iter().cloned().enumerate().map(|(i, m)| {
                let url = m.url.clone();
                let remove = m.url.clone();
                let title = if m.title.is_empty() { m.url.clone() } else { m.title.clone() };
                div()
                    .id(("bookmark", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(10.))
                    .pr_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
                    .child(self.site_icons.view(&self.store, &m.site))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_sm().text_color(rgb(theme::FG)).truncate().child(title))
                            .child(div().text_xs().text_color(rgb(theme::MUTED)).truncate().child(m.site)),
                    )
                    .child(
                        self.icons.button(("bookmark-remove", i), "Remove bookmark", cx)
                            .px_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(theme::ERROR)).bg(rgb(theme::PANE)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.store.remove_bookmark(&remove);
                                cx.notify();
                            }))
                            .child("✕"),
                    )
            }))
    }

    /// The History tab: History, Bookmarks and Trace sub-tabs.
    pub(super) fn render_history_tab(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let sub = self.history_sub;
        if sub == HistorySub::AdProfile { return self.render_ad_profile(cx); }
        let marks = self.lists.bookmarks(&self.store).len();
        let pill = |key: HistorySub, id: &'static str, label: String| {
            let selected = sub == key;
            div()
                .id(id)
                .px_3()
                .py(px(3.))
                .rounded_md()
                .text_xs()
                .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
                .when(selected, |d| d.bg(rgb(theme::RAISED)))
                .when(!selected, |d| d.cursor_pointer().hover(|s| s.text_color(rgb(theme::FG))))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.history_sub = key;
                    if key == HistorySub::Visits {
                        window.focus(&this.history_filter.focus_handle(cx));
                    }
                    if key == HistorySub::Trace {
                        this.trace_scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }))
                .child(label)
        };
        let count = |n: usize, label: &str| if n == 0 { label.to_string() } else { format!("{label} · {n}") };
        let bar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .flex_wrap()
            .child(pill(HistorySub::Visits, "history-sub-visits", "History".into()))
            .child(pill(HistorySub::Bookmarks, "history-sub-bookmarks", count(marks, "Bookmarks")))
            .child(pill(HistorySub::Trace, "history-sub-trace", count(self.chat.trace.entries().len(), "Trace")))
            .child(pill(HistorySub::Changes, "history-sub-changes", "Changes".into()));
        let body = match sub {
            HistorySub::AdProfile => unreachable!(),
            HistorySub::Visits => self.render_history(cx).into_any_element(),
            HistorySub::Bookmarks => self.render_bookmarks(cx).into_any_element(),
            HistorySub::Trace => self.render_trace(cx).into_any_element(),
            HistorySub::Changes => self.render_changes(cx).into_any_element(),
        };
        div().flex().flex_col().flex_1().min_h(px(0.)).child(bar).child(body).into_any_element()
    }

    pub(super) fn set_history_pin(&mut self, url: &str, title: &str, pin: bool, cx: &mut Context<Self>) {
        if pin {
            if !self.store.pin(url, title) {
                self.notice(format!("Could not pin this page. Home holds up to {} pins.", browsing::home_pins::MAX_PINS));
            }
        } else {
            self.store.unpin(url);
        }
        self.chat.browser.read(cx).refresh_home();
        cx.notify();
    }

    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pinned = self.lists.pinned(&self.store);
        let filter = self.history_filter.read(cx).text().to_string();
        let visits = self.lists.history(&self.store, &filter);
        let focused: HashSet<String> = self.lists.focus_sites(&self.store).iter().map(|f| f.site.clone()).collect();
        let today = chrono::Local::now().date_naive();

        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut last_day = None;
        for v in visits.iter().cloned() {
            let day = v.at.date_naive();
            if last_day != Some(day) {
                last_day = Some(day);
                let label = match (today - day).num_days() {
                    0 => "Today".to_string(),
                    1 => "Yesterday".to_string(),
                    _ => v.at.format("%A, %B %-d").to_string(),
                };
                rows.push(
                    div()
                        .px_3()
                        .pt_3()
                        .pb_1()
                        .text_xs()
                        .text_color(rgb(theme::ACCENT))
                        .child(label)
                        .into_any_element(),
                );
            }
            let url = v.url.clone();
            let site = v.site.clone();
            let label = if v.title.is_empty() { v.site.clone() } else { v.title.clone() };
            let is_focused = focused.contains(&v.site);
            let is_pinned = pinned.contains(&v.url);
            rows.push(
                div()
                    .id(("visit", v.id as usize))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
                    .child(
                        div()
                            .w(px(56.))
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child(v.at.format("%-I:%M %p").to_string()),
                    )
                    .child(self.site_icons.view(&self.store, &v.site))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_sm().text_color(rgb(theme::FG)).truncate().child(label))
                            .child(div().text_xs().text_color(rgb(theme::MUTED)).truncate().child(v.site.clone())),
                    )
                    .child(Self::small_button(format!("visit-pin-{}", v.id).into(),
                        if is_pinned { "Unpin" } else { "Pin" }, is_pinned)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_history_pin(&v.url, &v.title, !is_pinned, cx);
                        })))
                    .child(
                        Self::small_button(
                            SharedString::from(format!("visit-focus-{}", v.id)),
                            if is_focused { "● Focus" } else { "Focus" },
                            is_focused,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.store.toggle_focus(&site, &site);
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            );
        }
        let empty = rows.is_empty();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(rgb(theme::RULE))
                    .child(div().flex_1().child(self.history_filter.clone()))
                    .child(
                        Self::small_button("history-clear".into(), "Clear", false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ad_profile.clear_history = true;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.ad_profile.clear_history, |d| d.child(
                div().flex().flex_col().gap_2().px_3().py_2().text_sm()
                    .child(if self.ad_profile.clear_failed {
                        "Could not finish clearing local data. Retry to clear both stores."
                    } else {
                        "Clear history, saved price comparisons and ad profile observations? Collection settings stay the same."
                    })
                    .child(div().flex().gap_2()
                        .child(Self::small_button("history-confirm".into(), "Clear all", true)
                            .on_click(cx.listener(|this,_,_,cx| this.clear_browsing_data(cx))))
                        .child(Self::small_button("history-cancel".into(), "Cancel", false)
                            .on_click(cx.listener(|this,_,_,cx| { this.ad_profile.clear_history=false; this.ad_profile.clear_failed=false; cx.notify(); }))))
            ))
            .child(div().flex().px_3().pb_2().child(Self::small_button("ad-open".into(),"Ad profile dashboard",true)
                .on_click(cx.listener(|this,_,window,cx| {
                    window.focus(&this.focus_handle);
                    this.open_ad_profile(cx);
                }))))
            .child(
                div()
                    .id("history")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .pb_2()
                    .overflow_y_scroll()
                    .when(empty, |d| {
                        d.child(div().p_3().text_sm().text_color(rgb(theme::MUTED)).child(if filter.trim().is_empty() {
                            "Pages you visit in the browser show up here. Agents must ask to search this history."
                        } else {
                            "No pages match."
                        }))
                    })
                    .children(rows),
            )
    }
}
