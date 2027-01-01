//! Models › Jev › Learned sites. Preferred sites, learning progress and site details.

use super::*;

impl Shell {
    pub(super) fn render_learning(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let full = self.full_screen();
        if let Some(site) = self.site_view.clone().filter(|_| !full) {
            return self.render_site_view(&site, cx).into_any_element();
        }
        let sites = self.lists.focus_sites(&self.store);
        // Filling the window, one site is always open beside the list.
        let chosen = self.site_view.clone().or_else(|| sites.first().map(|f| f.site.clone())).filter(|_| full);
        let (current_url, current_title) = self.chat.browser.read(cx).location();
        let current_site = site_of(&current_url);
        let current_in_focus = current_site.as_deref().is_some_and(|s| sites.iter().any(|f| f.site == s));

        let jev = self.lists.jev_sites(&self.store);
        let rows = sites.iter().map(|f| {
            let site = f.site.clone();
            let key = router::site::bare_host(&f.site);
            let learned = jev.get(&key).cloned();
            let learning = self.jev.progress.contains_key(&key);
            let ready = learned.as_ref().filter(|j| j.status == "ready").map(|j| j.enabled);
            // Learning that failed or was turned away can be tried again.
            let stopped = self.jev.notes.contains_key(&key) || learned.as_ref().is_some_and(|j| j.status == "failed");
            let jev_line = self.jev_status_line(&key, learned.as_ref());
            let (jev_label, jev_on) = match (learning, ready) {
                (true, _) => ("Learning…", true),
                (false, Some(true)) => ("Jev on", true),
                (false, Some(false)) => ("Jev off", false),
                (false, None) if stopped => ("Retry", false),
                (false, None) => ("Learn", false),
            };
            let jev_button =
                Self::small_button(SharedString::from(format!("focus-jev-{}", f.site)), jev_label, jev_on).on_click(cx.listener({
                    let key = key.clone();
                    move |this, _, _, cx| {
                        if learning {
                            return;
                        }
                        match ready {
                            Some(enabled) => {
                                this.store.set_jev_enabled(&key, !enabled);
                                this.publish_home(cx);
                                cx.notify();
                            }
                            None => this.learn_with_jev(key.clone(), cx),
                        }
                    }
                }));
            // The site, then what Jev is doing there in full, then the
            // buttons on a line of their own: nothing is squeezed out of
            // sight in a narrow sidebar.
            div()
                .id(SharedString::from(format!("focus-{}", f.site)))
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(theme::RULE))
                .when(chosen.as_ref() == Some(&f.site), |d| d.bg(rgb(theme::RAISED)))
                .child(
                    div()
                        .id(SharedString::from(format!("focus-pick-{}", f.site)))
                        .debug_selector(|| format!("focus-pick-{}", f.site))
                        .when(full, |d| {
                            let site = site.clone();
                            d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                this.site_view = Some(site.clone());
                                cx.notify();
                            }))
                        })
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_color(rgb(theme::ACCENT)).child("●"))
                        .child(div().text_sm().text_color(rgb(theme::FG)).child(f.site.clone()))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(rgb(theme::MUTED))
                                .child(theme::one_line(format!("{} · added {}", f.label, f.added.format("%b %-d")))),
                        ),
                )
                .children(jev_line.map(|l| {
                    div()
                        .id(SharedString::from(format!("focus-jev-status-{}", f.site)))
                        .debug_selector(|| format!("focus-jev-status-{}", f.site))
                        .pl(px(20.))
                        .text_xs()
                        .text_color(rgb(if stopped && !learning { theme::WARN } else { theme::ACCENT }))
                        .child(l)
                }))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .pl(px(20.))
                        .child(jev_button)
                        .child(
                            Self::small_button(SharedString::from(format!("focus-view-{}", f.site)), "View", false).on_click(
                                cx.listener({
                                    let site = site.clone();
                                    move |this, _, _, cx| {
                                        this.site_view = Some(site.clone());
                                        cx.notify();
                                    }
                                }),
                            ),
                        )
                        .child(
                            Self::small_button(SharedString::from(format!("focus-open-{}", f.site)), "Open", false).on_click(
                                cx.listener({
                                    let site = site.clone();
                                    move |this, _, _, cx| this.open_url(format!("https://{site}"), cx)
                                }),
                            ),
                        )
                        .child(
                            Self::small_button(SharedString::from(format!("focus-remove-{}", f.site)), "Remove", false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.store.remove_focus(&site);
                                    this.site_view = None;
                                    this.publish_home(cx);
                                    cx.notify();
                                }),
                            ),
                        ),
                )
        });

        let list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(rgb(theme::RULE))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child("Learn lets Jev explore a site, so you can ask it to search or check prices there. LLM chats see these sites too."),
                    )
                    .children(current_site.map(|site| {
                        let label = if current_title.is_empty() {
                            site.clone()
                        } else {
                            current_title.clone()
                        };
                        Self::small_button(
                            "focus-current".into(),
                            if current_in_focus {
                                "Remove current site"
                            } else {
                                "Add current site"
                            },
                            current_in_focus,
                        )
                        .child(div().text_color(rgb(theme::MUTED)).child(format!(" {site}")))
                        .flex()
                        .gap_1()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store.toggle_focus(&site, &label);
                            this.publish_home(cx);
                            cx.notify();
                        }))
                    })),
            )
            .child(
                div()
                    .id("focus-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .children(rows)
                    .when(sites.is_empty(), |d| {
                        d.child(
                            div()
                                .p_3()
                                .text_sm()
                                .text_color(rgb(theme::MUTED))
                                .child("Use ◎ Focus to add a site."),
                        )
                    }),
            );
        if !full {
            return list.into_any_element();
        }
        let key = chosen.clone().unwrap_or_default();
        let detail = match chosen {
            Some(site) => self.render_site_view(&site, cx).into_any_element(),
            None => full_screen::note("Sites you add show up here.").into_any_element(),
        };
        full_screen::panes("learned", key, list, detail).into_any_element()
    }

    /// Everything about one focus site in one place (8.6): the
    /// site map's pages, the agent's recent actions, and history.
    pub(super) fn render_site_view(&self, site: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.lists.site(&self.store, site);
        let (map, actions, visits) = (&page.map, &page.actions, &page.visits);
        let heading = |t: &'static str| div().pt_2().text_xs().text_color(rgb(theme::ACCENT)).child(t);
        let muted = |t: String| div().text_xs().text_color(rgb(theme::MUTED)).child(t);
        let full = self.full_screen();
        let mut col = div()
            .id("site-view")
            .flex()
            .flex_col()
            .when(!full, |d| d.flex_1().min_h(px(0.)).overflow_y_scroll().p_3())
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(!full, |d| {
                        d.child(Self::small_button("site-view-back".into(), "← Learned sites", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.site_view = None;
                                cx.notify();
                            },
                        )))
                    })
                    .child(if full { full_screen::title(map.site.clone()) } else { div().flex_1().text_sm().text_color(rgb(theme::FG)).child(map.site.clone()) }),
            );
        if self.chat.routes.lines(site).next().is_some() {
            col = col
                .child(heading("RECENT REQUESTS · THIS WINDOW"))
                .children(self.chat.routes.lines(site).map(|line| muted(line.into())));
        }
        col = col.child(heading("ORDERS")).child(muted(
            "On order history, enter track order ID, watch order ID or reorder ID x 2 in chat. Reorders create a local proposal only."
                .into(),
        ));

        col = col.child(heading("JEV"));
        let key = router::site::bare_host(site);
        if let Some(note) = self.jev.notes.get(&key).filter(|_| !self.jev.progress.contains_key(&key)) {
            col = col.child(div().text_xs().text_color(rgb(theme::WARN)).child(note.clone()));
        }
        let jev_site = self.lists.jev_sites(&self.store).get(&key).cloned();
        match (self.jev.progress.get(&key), jev_site.clone()) {
            (Some(p), _) => col = col.child(muted(format!("Learning… {p}"))),
            (None, None) => {
                col = col.child(muted(
                    "Jev can explore this site in the background to answer questions \
                     about prices, stock and your cart."
                        .into(),
                ));
            }
            (None, Some(j)) => {
                let status = match (j.status.as_str(), j.enabled) {
                    ("ready", true) => format!("Ready: {}", j.skills.abilities().join(" · ")),
                    ("ready", false) => "Jev is off for this site.".to_string(),
                    _ => "Learning failed".to_string(),
                };
                col = col.child(div().text_sm().text_color(rgb(theme::FG)).child(status));
                for (label, value) in [
                    ("Search", j.skills.search_url.clone()),
                    ("Results", j.skills.result_pattern.clone()),
                    ("Products", j.skills.product_pattern.clone()),
                    ("Cart", j.skills.cart_url.clone()),
                ] {
                    col = col.child(muted(format!("{label}: {}", value.unwrap_or_else(|| "—".into()))));
                }
                for line in &j.log {
                    col = col.child(div().pl_2().text_xs().text_color(rgb(theme::MUTED)).child(format!("· {line}")));
                }
            }
        }
        {
            let (k1, k2) = (key.clone(), key.clone());
            let learned = jev_site.is_some();
            col = col.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Self::small_button("site-jev-learn".into(), if learned { "Relearn" } else { "Learn with Jev" }, false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.jev.progress.contains_key(&k1) {
                                    this.learn_with_jev(k1.clone(), cx);
                                }
                            })),
                    )
                    .when(learned, |d| {
                        d.child(Self::small_button("site-jev-forget".into(), "Forget", false).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.store.remove_jev_site(&k2);
                                this.publish_home(cx);
                                cx.notify();
                            },
                        )))
                    }),
            );
        }

        col = col.child(heading("PAGES"));
        if map.pages.is_empty() {
            col = col.child(muted("No pages known yet.".into()));
        }
        for p in map.pages.iter().take(15) {
            let extra = if p.visits > 0 {
                format!(" · {} visits", p.visits)
            } else {
                String::new()
            };
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::FG))
                            .child(theme::one_line(format!("{} ({}){extra}", p.pattern, p.kind))),
                    )
                    .when(!p.elements.is_empty(), |d| {
                        d.child(muted(format!(
                            "used: {}",
                            p.elements.iter().map(|(l, n)| format!("{l} ×{n}")).collect::<Vec<_>>().join(", ")
                        )))
                    }),
            );
        }

        col = col.child(heading("AGENT'S RECENT ACTIONS"));
        if actions.is_empty() {
            col = col.child(muted("None recorded. Actions are recorded while a site is in focus.".into()));
        }
        for a in actions.iter().rev() {
            col = col.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(theme::MUTED))
                            .child(a.at.format("%b %-d %-I:%M %p").to_string()),
                    )
                    .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::FG)).child(theme::one_line(format!(
                        "{} · {} → {}",
                        a.step.describe(),
                        a.step.from,
                        a.step.to
                    )))),
            );
        }

        col = col.child(heading("HISTORY ON THIS SITE"));
        if visits.is_empty() {
            col = col.child(muted("No visits yet.".into()));
        }
        for v in visits.iter().cloned() {
            let url = v.url.clone();
            let title = if v.title.is_empty() { v.url.clone() } else { v.title.clone() };
            col = col.child(
                div()
                    .id(SharedString::from(format!("site-visit-{}", v.id)))
                    .flex()
                    .gap_2()
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(theme::ACCENT)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(theme::MUTED))
                            .child(v.at.format("%b %-d %-I:%M %p").to_string()),
                    )
                    .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::FG)).child(theme::one_line(title))),
            );
        }
        col
    }
}
