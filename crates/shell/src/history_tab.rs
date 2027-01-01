//! The History sidebar tab: visits by day with search and the
//! pins that put a page on the home page.

use super::*;

impl Shell {
    /// The History tab: History, Changes and Trace sub-tabs.
    pub(super) fn render_history_tab(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let sub = self.history_sub;
        let full = self.full_screen();
        if sub == HistorySub::AdProfile && !full { return self.render_ad_profile(cx); }
        let pill = |key: HistorySub, id: &'static str, label: String| {
            full_screen::page_tab(id, label, sub == key, full)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.history_sub = key;
                    if key == HistorySub::Activity {
                        window.focus(&this.focus_handle);
                        this.open_activity(false, cx);
                    }
                    if key == HistorySub::Visits {
                        window.focus(&this.history_filter.focus_handle(cx));
                    }
                    if key == HistorySub::Trace {
                        this.trace_scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }))
        };
        let count = |n: usize, label: &str| if n == 0 { label.to_string() } else { format!("{label} · {n}") };
        let mut tabs = vec![
            pill(HistorySub::Visits, "history-sub-visits", "History".into()),
            pill(HistorySub::Activity, "history-sub-activity", "Activity".into()),
            pill(HistorySub::Bookmarks, "history-sub-bookmarks", "Bookmarks".into()),
            pill(HistorySub::Trace, "history-sub-trace", count(self.chat.trace.entries().len(), "Trace")),
            pill(HistorySub::Changes, "history-sub-changes", "Changes".into()),
        ];
        if full {
            tabs.push(
                full_screen::page_tab("history-sub-ads", "Ad profile", sub == HistorySub::AdProfile, full)
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle);
                        this.open_ad_profile(cx);
                    })),
            );
        }
        let body = match sub {
            HistorySub::AdProfile => self.render_ad_profile(cx),
            HistorySub::Activity => self.render_activity(cx),
            HistorySub::Visits => self.render_history(cx).into_any_element(),
            HistorySub::Bookmarks => self.render_bookmarks(cx).into_any_element(),
            HistorySub::Trace if full => self.render_trace_full(cx),
            HistorySub::Changes if full => self.render_changes_full(cx),
            HistorySub::Trace => self.render_trace(cx).into_any_element(),
            HistorySub::Changes => self.render_changes(cx).into_any_element(),
        };
        full_screen::pages(full, tabs, body)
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

    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> gpui::Div {
        let pinned = self.lists.pinned(&self.store);
        let filter = self.history_filter.read(cx).text().to_string();
        let visits = self.lists.history(&self.store, &filter);
        let focused: HashSet<String> = self.lists.focus_sites(&self.store).iter().map(|f| f.site.clone()).collect();
        let today = chrono::Local::now().date_naive();
        let full = self.full_screen();
        let chosen = visits.iter().find(|v| Some(v.id) == self.picked.visit).or(visits.first()).cloned();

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
            let id = v.id;
            let row = if full {
                // One click shows it alongside; two open it.
                full_screen::line(("visit", id as usize), chosen.as_ref().is_some_and(|c| c.id == id)).on_click(cx.listener(
                    move |this, event: &gpui::ClickEvent, _, cx| {
                        this.picked.visit = Some(id);
                        if event.click_count() > 1 {
                            this.open_url(url.clone(), cx);
                        }
                        cx.notify();
                    },
                ))
            } else {
                div()
                    .id(("visit", id as usize))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
            };
            rows.push(
                row.debug_selector(move || format!("visit-{id}"))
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
                            .child(div().text_sm().text_color(rgb(theme::FG)).child(theme::one_line(label)))
                            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(theme::one_line(v.site.clone()))),
                    )
                    .when(!full, |d| d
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
                    ))
                    .into_any_element(),
            );
        }
        let empty = rows.is_empty();

        let list = div()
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
                        "Could not finish clearing local data. Retry to clear everything."
                    } else {
                        "Clear history, your activity charts, saved price comparisons and ad profile observations? Collection settings stay the same."
                    })
                    .child(div().flex().gap_2()
                        .child(Self::small_button("history-confirm".into(), "Clear all", true)
                            .on_click(cx.listener(|this,_,_,cx| this.clear_browsing_data(cx))))
                        .child(Self::small_button("history-cancel".into(), "Cancel", false)
                            .on_click(cx.listener(|this,_,_,cx| { this.ad_profile.clear_history=false; this.ad_profile.clear_failed=false; cx.notify(); }))))
            ))
            .when(!full, |d| d.child(div().flex().px_3().pb_2().child(Self::small_button("ad-open".into(),"Ad profile dashboard",true)
                .on_click(cx.listener(|this,_,window,cx| {
                    window.focus(&this.focus_handle);
                    this.open_ad_profile(cx);
                })))))
            .child(
                div()
                    .id("history")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .pb_2()
                    .when(full, |d| d.px_2())
                    .overflow_y_scroll()
                    .when(empty, |d| {
                        d.child(div().p_3().text_sm().text_color(rgb(theme::MUTED)).child(if filter.trim().is_empty() {
                            "Pages you visit in the browser show up here. Agents must ask to search this history."
                        } else {
                            "No pages match."
                        }))
                    })
                    .children(rows),
            );
        if !full {
            return list;
        }
        let key = chosen.as_ref().map_or(0, |v| v.id);
        let detail = match &chosen {
            Some(v) => self.visit_detail(v, pinned.contains(&v.url), focused.contains(&v.site), cx),
            None => full_screen::note("Pick a page to see it here."),
        };
        full_screen::panes("visits", key, list, detail)
    }

    /// The chosen visit: its page, what to do with it, and the site's others.
    fn visit_detail(&self, v: &browsing::Visit, pinned: bool, focused: bool, cx: &mut Context<Self>) -> gpui::Div {
        use full_screen::{fact, note, panel, title};
        let site = self.lists.site(&self.store, &v.site);
        let marked = self.store.is_bookmarked(&v.url);
        let (open, pin, focus, mark) = (v.url.clone(), v.clone(), v.site.clone(), v.clone());
        let others: Vec<_> = site.visits.iter().filter(|o| o.id != v.id).take(15).cloned().collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title(if v.title.is_empty() { v.site.clone() } else { v.title.clone() }))
            .child(note(v.url.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(Self::small_button("visit-open".into(), "Open page", true).on_click(cx.listener(move |this, _, _, cx| this.open_url(open.clone(), cx))))
                    .child(Self::small_button("visit-bookmark".into(), if marked { "Remove bookmark" } else { "Bookmark" }, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.store.toggle_bookmark(&mark.url, &mark.title);
                            this.publish_home(cx);
                            cx.notify();
                        }),
                    ))
                    .child(Self::small_button("visit-pin".into(), if pinned { "Unpin from home" } else { "Pin to home" }, false).on_click(
                        cx.listener(move |this, _, _, cx| this.set_history_pin(&pin.url, &pin.title, !pinned, cx)),
                    ))
                    .child(Self::small_button("visit-focus".into(), if focused { "● Focus" } else { "Focus" }, focused).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.store.toggle_focus(&focus, &focus);
                            cx.notify();
                        }),
                    )),
            )
            .child(
                panel()
                    .child(fact("Opened", v.at.format("%A, %B %-d at %-I:%M %p").to_string()))
                    .child(fact("Site", v.site.clone())),
            )
            .child(
                panel()
                    .child(div().text_sm().text_color(rgb(theme::FG)).child(format!("More from {}", v.site)))
                    .when(others.is_empty(), |d| d.child(note("No other visits.")))
                    .children(others.into_iter().enumerate().map(|(i, o)| {
                        let url = o.url.clone();
                        div()
                            .id(("visit-other", i))
                            .flex()
                            .gap_3()
                            .text_sm()
                            .cursor_pointer()
                            .text_color(rgb(theme::FG))
                            .hover(|s| s.text_color(rgb(theme::ACCENT)))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
                            .child(note(o.at.format("%b %-d, %-I:%M %p").to_string()).w(px(110.)).flex_none())
                            .child(div().flex_1().min_w(px(0.)).child(theme::one_line(if o.title.is_empty() { o.url } else { o.title })))
                    })),
            )
    }
}
