//! Models › Jev's scheduled page watches and bookmarks.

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
                        .child("Use ☆ to bookmark a page."),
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
                            .child(div().text_sm().text_color(rgb(theme::FG)).child(theme::one_line(title)))
                            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(theme::one_line(m.site))),
                    )
                    .child(
                        self.icons
                            .button(("bookmark-remove", i), "Remove bookmark", cx)
                            .px_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(theme::ERROR)).bg(rgb(theme::PANE)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.store.remove_bookmark(&remove);
                                this.publish_home(cx);
                                cx.notify();
                            }))
                            .child("✕"),
                    )
            }))
    }
}

pub(super) fn watch_origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

impl Shell {
    fn can_draft_watch(&self, cx: &App) -> bool {
        !self.needs_key
            && !self.chat.busy
            && !self.strict_reads()
            && self.input.read(cx).text().is_empty()
            && watch_origin(&self.chat.browser.read(cx).location().0).is_some()
    }

    pub(super) fn render_watches(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sites = self.lists.watched_sites(&self.store);
        let permissions = rail_browser::permissions::list();
        let can_draft = self.can_draft_watch(cx);
        div()
            .id("watched-sites")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .when(can_draft || sites.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(rgb(theme::MUTED))
                                .child(if sites.is_empty() {
                                    "Ask in Models → LLM to watch a page."
                                } else {
                                    "Page alerts"
                                }),
                        )
                        .when(can_draft, |d| {
                            d.child(
                                Self::small_button("watch-draft".into(), "Watch this page", false).on_click(cx.listener(
                                    |this, _, window, cx| {
                                        // Open an editable prompt. A click never starts a background check.
                                        if this.can_draft_watch(cx) {
                                            this.use_example("Watch this page and tell me when ", window, cx);
                                        }
                                    },
                                )),
                            )
                        }),
                )
            })
            .children(sites.iter().map(|(origin, watches)| {
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .p_3()
                    .border_t_1()
                    .border_color(rgb(theme::RULE))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::ACCENT))
                            .child(origin.clone().unwrap_or_else(|| "Unknown site".into())),
                    )
                    .children(watches.iter().map(|w| self.watch_row(w, cx)))
                    .when_some(origin.as_deref(), |d, origin| {
                        d.child(div().text_xs().text_color(rgb(theme::FG)).child("Site permissions"))
                            .child(self.render_site_permissions(&permissions, Some(origin), cx))
                    })
            }))
    }

    fn watch_row(&self, w: &browsing::Watch, cx: &mut Context<Self>) -> gpui::Div {
        let id = w.id;
        let url = w.url.clone();
        let every = if w.every_min % 60 == 0 {
            format!("{}h", w.every_min / 60)
        } else {
            format!("{}m", w.every_min)
        };
        let check = if w.paused {
            "Resume"
        } else if w.last_error.is_some() {
            "Retry"
        } else {
            "Check now"
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .child(
                div()
                    .id(("watch-open", id as usize))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(theme::FG))
                    .hover(|s| s.text_color(rgb(theme::ACCENT)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
                    .child(w.label.clone()),
            )
            .child(format!("When it {} · every {every}", w.when))
            .when_some(w.last_value.clone(), |d, value| d.child(div().child(theme::one_line(value))))
            .child(w.schedule())
            .when_some(w.last_error.clone(), |d, error| {
                d.child(div().text_color(rgb(theme::WARN)).child(error))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(!w.paused, |d| {
                        d.child(
                            Self::small_button(format!("watch-pause-{id}").into(), "Pause", false).on_click(cx.listener(
                                move |s, _, _, cx| {
                                    s.store.pause_watch(id, true);
                                    s.publish_home(cx);
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(
                        Self::small_button(format!("watch-retry-{id}").into(), check, false).on_click(cx.listener(
                            move |s, _, _, cx| {
                                s.store.check_watch_soon(id);
                                s.publish_home(cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        Self::small_button(format!("watch-remove-{id}").into(), "Stop", false).on_click(cx.listener(
                            move |s, _, _, cx| {
                                s.store.remove_watch(id);
                                s.publish_home(cx);
                                s.chat.trace.push(Kind::Info, format!("Removed watch #{id}"), None);
                                cx.notify();
                            },
                        )),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_permissions_use_only_the_web_origin() {
        assert_eq!(
            watch_origin("https://SHOP.test:443/p?secret=abc").as_deref(),
            Some("https://shop.test")
        );
        assert_eq!(
            watch_origin("https://www.shop.test:8443/p").as_deref(),
            Some("https://www.shop.test:8443")
        );
        assert_ne!(watch_origin("http://shop.test"), watch_origin("https://shop.test"));
        assert!(watch_origin("file:///tmp/private").is_none());
        assert!(watch_origin("bad address").is_none());
    }
}
