//! The Long Cron tab: pages the app re-checks by itself and tells the user about. No
//! model is involved once one is set. Also History › Bookmarks.

use super::*;

/// What the user can ask to hear about without typing. Anything else goes
/// through a chat, where the agent can point at part of a page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Alert {
    Drops,
    Stock,
    Changes,
}

impl Alert {
    pub(super) const ALL: [Alert; 3] = [Alert::Drops, Alert::Stock, Alert::Changes];

    pub(super) fn id(self) -> &'static str {
        match self {
            Alert::Drops => "alert-drops",
            Alert::Stock => "alert-stock",
            Alert::Changes => "alert-changes",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Alert::Drops => "Price drops",
            Alert::Stock => "Back in stock",
            Alert::Changes => "Price changes",
        }
    }

    /// The watch's kind, and when it tells the user.
    fn rule(self) -> (&'static str, &'static str) {
        match self {
            Alert::Drops => ("price", "drops"),
            Alert::Stock => ("stock", "restocks"),
            Alert::Changes => ("price", "changes"),
        }
    }
}

/// Setting an alert: the page being read, and how the last one went.
#[derive(Default)]
pub(super) struct AlertSetup {
    reading: Option<String>,
    pub(super) said: Option<Said>,
}

#[derive(Debug)]
pub(super) struct Said {
    url: String,
    text: String,
    /// It was set, or there is nothing to wait for.
    ok: bool,
}

/// Saves the alert from what the page says now, and words the outcome.
fn save_alert(store: &Browsing, alert: Alert, url: &str, title: &str, read: Result<String, String>) -> (String, bool) {
    let (kind, when) = alert.rule();
    let value = match read {
        Ok(value) => value,
        Err(e) if e.contains("Sign in") || e.contains("sign-in") => {
            return ("This page wants you to sign in first, so no alert was set.".into(), false);
        }
        Err(_) => {
            let missing = if kind == "stock" { "whether this is in stock" } else { "one clear price on this page" };
            return (format!("I couldn't find {missing}, so no alert was set. Something else… lets you ask the agent instead."), false);
        }
    };
    if alert == Alert::Stock && value == "In stock" {
        return ("It's in stock now, so there's nothing to wait for.".into(), true);
    }
    let label = if title.trim().is_empty() { site_of(url).unwrap_or_else(|| url.into()) } else { title.trim().into() };
    let new = browsing::NewWatch {
        url: url.into(),
        label: label.chars().take(120).collect(),
        kind: kind.into(),
        when: when.into(),
        every_min: 60,
        ..Default::default()
    };
    match store.add_read_watch(&new, &value) {
        Ok(_) => (format!("Alert set. Now: {value}. Checked every hour while Unibrow is open."), true),
        Err(e) => (e, false),
    }
}

/// When a watch tells the user, in words.
fn tells(w: &browsing::Watch) -> String {
    match (w.kind.as_str(), w.when.as_str(), w.needle.as_deref()) {
        ("price", when, _) => format!("When the price {when}"),
        ("stock", ..) => "When it's back in stock".into(),
        ("order", ..) => "When the order status changes".into(),
        (_, when @ ("appears" | "disappears"), Some(words)) => format!("When “{words}” {when}"),
        (_, when, _) => format!("When it {when}"),
    }
}

impl Shell {
    /// History › Bookmarks.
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

    /// Reads the open page the way its checks will, then sets the alert.
    pub(super) fn set_alert(&mut self, alert: Alert, cx: &mut Context<Self>) {
        let (url, title) = self.chat.browser.read(cx).location();
        if self.alert.reading.is_some() || watch_origin(&url).is_none() {
            return;
        }
        self.alert.reading = Some(url.clone());
        self.alert.said = None;
        let bridge = self.watch_bridge.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let read = watcher::read_now(bridge, url.clone(), alert.rule().0);
        cx.spawn(async move |this, cx| {
            let read = read.recv().await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |s, cx| {
                s.alert.reading = None;
                let (text, ok) = save_alert(&s.store, alert, &url, &title, read);
                s.chat.trace.push(Kind::Info, format!("Alert · {}: {text}", alert.label()), Some(url.clone()));
                s.alert.said = Some(Said { url, text, ok });
                s.publish_home(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// "Tell me when this page's…", with a tap for each choice.
    fn render_alert_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (url, title) = self.chat.browser.read(cx).location();
        let card = div().flex().flex_col().flex_none().gap_2().p_3();
        if watch_origin(&url).is_none() {
            return card.child(alert_note("Open a page and Unibrow can tell you when its price drops or it's back in stock."));
        }
        let reading = self.alert.reading.is_some();
        let said = self.alert.said.as_ref().filter(|s| s.url == url);
        let can_draft = self.can_draft_watch(cx);
        card.child(div().text_sm().text_color(rgb(theme::FG)).child("Alert me about this page"))
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(theme::one_line(if title.is_empty() { url.clone() } else { title })))
            .child(div().flex().flex_wrap().gap_1().children(Alert::ALL.map(|alert| {
                Self::small_button(alert.id().into(), alert.label(), false)
                    .when(!reading, |b| b.on_click(cx.listener(move |this, _, _, cx| this.set_alert(alert, cx))))
                    .when(reading, |b| b.opacity(0.5))
            })))
            .when(reading, |d| d.child(alert_note("Reading the page…")))
            .when_some(said, |d, said| {
                d.child(
                    div()
                        .debug_selector(|| "alert-said".into())
                        .text_xs()
                        .text_color(rgb(if said.ok { theme::ACCENT } else { theme::WARN }))
                        .child(said.text.clone()),
                )
            })
            .when(can_draft, |d| {
                d.child(div().flex().child(
                    Self::small_button("watch-draft".into(), "Something else…", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            // Opens an editable prompt; the agent sets this one up.
                            if this.can_draft_watch(cx) {
                                this.use_example("Watch this page and tell me when ", window, cx);
                            }
                        },
                    )),
                ))
            })
            .child(alert_note("Unibrow checks by itself, without using a model."))
    }

    pub(super) fn render_watches(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sites = self.lists.watched_sites(&self.store);
        let permissions = rail_browser::permissions::list();
        let empty = sites.is_empty();
        div()
            .id("watched-sites")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(self.render_alert_choices(cx))
            .when(empty, |d| d.child(alert_note("Pages you ask to hear about show up here.").px_3()))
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
            .child(format!("{} · every {every}", tells(w)))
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

fn alert_note(text: &'static str) -> gpui::Div {
    div().text_xs().text_color(rgb(theme::MUTED)).child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alert_is_saved_only_when_there_is_something_to_wait_for() {
        let store = Browsing::in_memory();
        let set = |alert, read: Result<&str, &str>| {
            save_alert(&store, alert, "https://shop.test/p", "Guitar", read.map(Into::into).map_err(Into::into))
        };
        assert!(!set(Alert::Drops, Err("no price found on the page")).1);
        assert!(set(Alert::Drops, Err("Sign in again")).0.contains("sign in first"));
        assert!(set(Alert::Stock, Ok("In stock")).0.contains("nothing to wait for"));
        assert!(store.watches().is_empty());
        assert!(set(Alert::Drops, Ok("$20.00")).0.starts_with("Alert set. Now: $20.00."));
        assert_eq!(set(Alert::Drops, Ok("$20.00")), ("You already have this alert.".into(), false));
        assert!(set(Alert::Stock, Ok("Out of stock")).1);
        let told: Vec<_> = store.watches().iter().map(tells).collect();
        assert_eq!(told, ["When the price drops", "When it's back in stock"]);
    }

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
