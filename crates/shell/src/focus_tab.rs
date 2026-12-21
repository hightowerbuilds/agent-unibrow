//! The Focus sidebar tab: the focus sites with their Jev rows, one site's
//! page (playbooks, map, actions, history), saved logins and watches.

use super::*;

pub(super) struct LoginForm {
    open: bool,
    site: Entity<TextInput>,
    user: Entity<TextInput>,
    password: Entity<TextInput>,
    error: Option<String>,
}

impl LoginForm {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        Self {
            open: false,
            site: cx.new(|cx| TextInput::new("Site, e.g. sweetwater.com", cx)),
            user: cx.new(|cx| TextInput::new("Username or email", cx)),
            password: cx.new(|cx| {
                let mut field = TextInput::new("Password", cx);
                field.set_masked(true, cx);
                field
            }),
            error: None,
        }
    }

    fn close(&mut self, cx: &mut Context<Shell>) {
        self.open = false;
        self.error = None;
        self.password.update(cx, |i, cx| i.set_text("", cx));
    }
}

impl Shell {
    /// One earlier (or removed) version of a playbook, with Restore.
    pub(super) fn playbook_version_row(&self, v: browsing::playbook_versions::PlaybookVersion, cx: &mut Context<Self>) -> impl IntoElement {
        use browsing::playbook_versions::VersionKind;
        let how = match v.kind {
            VersionKind::Saved => "saved".to_string(),
            VersionKind::Restored => format!("restored from v{}", v.from_version.unwrap_or(0)),
            VersionKind::Removed => format!("“{}”, removed", v.name),
        };
        let label = format!("v{} · {how} · {} · {} steps", v.version, v.at.format("%b %-d, %-I:%M %p"), v.steps.len());
        let (site, name, version) = (v.site.clone(), v.name.clone(), v.version);
        div()
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .child(div().flex_1().min_w(px(0.)).truncate().child(label))
            .child(
                Self::small_button(SharedString::from(format!("playbook-restore-{site}-{name}-{version}")), "Restore", false).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if this.chat.busy {
                            this.notice("Wait for the current request to finish.".into());
                            return;
                        }
                        let line = match this.store.restore_playbook(&site, &name, version) {
                            Ok(pb) => format!("Restored playbook “{}” on {site} from v{version} (now v{})", pb.name, pb.version),
                            Err(e) => format!("Couldn't restore “{name}”: {e}"),
                        };
                        this.chat.trace.push(Kind::Info, line.clone(), None);
                        this.notice(line);
                        cx.notify();
                    }),
                ),
            )
    }

    pub(super) fn render_focus(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if let Some(site) = self.site_view.clone() {
            return self.render_site_view(&site, cx).into_any_element();
        }
        let sites = self.lists.focus_sites(&self.store);
        let (current_url, current_title) = self.chat.browser.read(cx).location();
        let current_site = site_of(&current_url);
        let current_in_focus = current_site.as_deref().is_some_and(|s| sites.iter().any(|f| f.site == s));

        let safety = self.render_safety(cx).into_any_element();
        let logins = self.render_logins(cx).into_any_element();
        let watches = self.render_watches(cx).into_any_element();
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
                (false, Some(true)) => ("Jev ✓", true),
                (false, Some(false)) => ("Jev off", false),
                (false, None) if stopped => ("Retry Jev", false),
                (false, None) => ("Learn with Jev", false),
            };
            let jev_button = Self::small_button(SharedString::from(format!("focus-jev-{}", f.site)), jev_label, jev_on)
                .on_click(cx.listener({
                    let key = key.clone();
                    move |this, _, _, cx| {
                        if learning {
                            return;
                        }
                        match ready {
                            Some(enabled) => {
                                this.store.set_jev_enabled(&key, !enabled);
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
                .child(
                    div()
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
                                .truncate()
                                .child(format!("{} · added {}", f.label, f.added.format("%b %-d"))),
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
                            Self::small_button(SharedString::from(format!("focus-remove-{}", f.site)), "Remove", false)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.remove_focus(&site);
                                    cx.notify();
                                })),
                        ),
                )
        });

        div()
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
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                        "Sites in focus are the ones agents concentrate on. The list goes along with every message, \
                         and agents can look it up with a tool.",
                    ))
                    .children(current_site.map(|site| {
                        let label = if current_title.is_empty() { site.clone() } else { current_title.clone() };
                        Self::small_button(
                            "focus-current".into(),
                            if current_in_focus { "Remove current site" } else { "Add current site" },
                            current_in_focus,
                        )
                        .child(div().text_color(rgb(theme::MUTED)).child(format!(" {site}")))
                        .flex()
                        .gap_1()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store.toggle_focus(&site, &label);
                            cx.notify();
                        }))
                    })),
            )
            .child(safety)
            .child(logins)
            .child(watches)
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
                        d.child(div().p_3().text_sm().text_color(rgb(theme::MUTED)).child(
                            "No sites in focus yet. Use ◎ Focus in the browser toolbar, or ◎ next to any page in History.",
                        ))
                    }),
            )
            .into_any_element()
    }

    /// Everything about one focus site in one place (8.6): its playbooks,
    /// the site map's pages, the agent's recent actions, and history.
    pub(super) fn render_site_view(&self, site: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.lists.site(&self.store, site);
        let (map, actions, visits) = (&page.map, &page.actions, &page.visits);
        let heading = |t: &'static str| div().pt_2().text_xs().text_color(rgb(theme::ACCENT)).child(t);
        let muted = |t: String| div().text_xs().text_color(rgb(theme::MUTED)).child(t);
        let mut col = div()
            .id("site-view")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Self::small_button("site-view-back".into(), "← Focus sites", false).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.site_view = None;
                            cx.notify();
                        },
                    )))
                    .child(div().flex_1().text_sm().text_color(rgb(theme::FG)).child(map.site.clone())),
            );
        if self.chat.routes.lines(site).next().is_some() {
            col = col
                .child(heading("RECENT REQUESTS · THIS WINDOW"))
                .children(self.chat.routes.lines(site).map(|line| muted(line.into())));
        }
        col = col.child(heading("ORDERS")).child(muted("On order history, enter track order ID, watch order ID or reorder ID x 2 in chat. Reorders create a local proposal only.".into()));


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
                    "Not learned yet. Learn with Jev explores the site in the background so Jev can handle requests \
                     about it (find, price, stock, open, cart) without Claude."
                        .into(),
                ));
            }
            (None, Some(j)) => {
                let status = match (j.status.as_str(), j.enabled) {
                    ("ready", true) => format!("Ready: {}", j.skills.abilities().join(" · ")),
                    ("ready", false) => "Learned, but off: requests go to Claude".to_string(),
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
                                cx.notify();
                            },
                        )))
                    }),
            );
        }

        col = col.child(heading("PLAYBOOKS"));
        if map.playbooks.is_empty() {
            col = col.child(muted(
                "None yet. After the agent does something here you'll want again, ask it to save that as a playbook.".into(),
            ));
        }
        for p in &map.playbooks {
            let id = p.id;
            let versions_open = self.playbook_versions_open == Some(id);
            let versions: Vec<gpui::AnyElement> = if versions_open {
                self.store
                    .playbook_versions(&p.site, &p.name)
                    .into_iter()
                    .filter(|v| v.version != p.version)
                    .map(|v| self.playbook_version_row(v, cx).into_any_element())
                    .collect()
            } else {
                Vec::new()
            };
            let record = if p.runs == 0 { "never run".to_string() } else { format!("ran {}×, {} finished", p.runs, p.successes) };
            let params = if p.params.is_empty() { String::new() } else { format!(" · needs {}", p.params.join(", ")) };
            let steps: Vec<_> = (0..p.steps.len()).map(|i| self.route_step(p, i, cx).into_any_element()).collect();
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme::RULE))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().text_sm().text_color(rgb(theme::FG)).child(format!("“{}”", p.name)))
                            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(format!("v{}", p.version)))
                            .when(p.version > 1, |d| {
                                d.child(
                                    Self::small_button(SharedString::from(format!("playbook-versions-{id}")), "Versions", versions_open)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.playbook_versions_open = if this.playbook_versions_open == Some(id) { None } else { Some(id) };
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(Self::small_button(SharedString::from(format!("playbook-remove-{id}")), "Remove", false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if this.chat.busy {
                                        this.notice("Wait for the current request to finish.".into());
                                        return;
                                    }
                                    this.store.remove_playbook(id);
                                    this.chat.trace.push(Kind::Info, format!("Removed playbook #{id}"), None);
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(muted(format!("{}{params} · {record}", p.description)))
                    .children(p.last_error.clone().map(|e| {
                        div().text_xs().text_color(rgb(theme::WARN)).child(format!("Last run stopped: {e}"))
                    }))
                    .children(steps)
                    .children(versions),
            );
        }
        let removed = &page.removed;
        if !removed.is_empty() {
            col = col.child(muted("Removed (they can come back):".into()));
            for v in removed.iter().cloned() {
                col = col.child(self.playbook_version_row(v, cx));
            }
        }

        col = col.child(heading("PAGES"));
        if map.pages.is_empty() {
            col = col.child(muted("No pages known yet.".into()));
        }
        for p in map.pages.iter().take(15) {
            let extra = if p.visits > 0 { format!(" · {} visits", p.visits) } else { String::new() };
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_sm().truncate().text_color(rgb(theme::FG)).child(format!("{} ({}){extra}", p.pattern, p.kind)))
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
                    .child(div().flex_none().text_color(rgb(theme::MUTED)).child(a.at.format("%b %-d %-I:%M %p").to_string()))
                    .child(div().flex_1().min_w(px(0.)).truncate().text_color(rgb(theme::FG)).child(format!(
                        "{} · {} → {}",
                        a.step.describe(),
                        a.step.from,
                        a.step.to
                    ))),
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
                    .child(div().flex_none().text_color(rgb(theme::MUTED)).child(v.at.format("%b %-d %-I:%M %p").to_string()))
                    .child(div().flex_1().min_w(px(0.)).truncate().text_color(rgb(theme::FG)).child(title)),
            );
        }
        col
    }

    pub(super) fn save_login(&mut self, cx: &mut Context<Self>) {
        let site = self.login.site.read(cx).text().to_string();
        let user = self.login.user.read(cx).text().to_string();
        let pass = self.login.password.read(cx).text().to_string();
        match rail_browser::vault::save(&site, &user, &pass) {
            Ok(()) => {
                self.login.close(cx);
                for input in [&self.login.site, &self.login.user] {
                    input.update(cx, |i, cx| i.set_text("", cx));
                }
                self.chat.trace.push(Kind::Info, format!("Saved a login for {}", router::site::normalize(&site)), None);
            }
            Err(e) => self.login.error = Some(e),
        }
        cx.notify();
    }

    /// Saved logins (roadmap 5.1): the agent can fill these with
    /// browser_sign_in but never sees the passwords.
    pub(super) fn render_logins(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let logins = self.lists.logins();
        let form = self.login.open.then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.login.site.clone())
                .child(self.login.user.clone())
                .child(self.login.password.clone())
                .children(self.login.error.clone().map(|e| div().text_xs().text_color(rgb(theme::ERROR)).child(e)))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Self::small_button("login-save".into(), "Save", true)
                                .on_click(cx.listener(|this, _, _, cx| this.save_login(cx))),
                        )
                        .child(Self::small_button("login-cancel".into(), "Cancel", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.login.close(cx);
                                cx.notify();
                            },
                        ))),
                )
                .child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                    "The password goes into your keyring. The agent can fill it on this site with browser_sign_in, but never sees it.",
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().text_xs().text_color(rgb(theme::ACCENT)).child("SAVED LOGINS"))
                    .when(!self.login.open, |d| {
                        d.child(Self::small_button("login-add".into(), "Add login", false).on_click(cx.listener(
                            |this, _, window, cx| {
                                let (url, _) = this.chat.browser.read(cx).location();
                                let site = site_of(&url).unwrap_or_default();
                                this.login.site.update(cx, |i, cx| i.set_text(&site, cx));
                                this.login.open = true;
                                window.focus(&this.login.user.focus_handle(cx));
                                cx.notify();
                            },
                        )))
                    }),
            )
            .when(logins.is_empty() && !self.login.open, |d| {
                d.child(div().text_xs().text_color(rgb(theme::MUTED)).child("None yet. Add one to let the agent sign in for you."))
            })
            .children(logins.iter().cloned().enumerate().map(|(i, l)| {
                let (site, user) = (l.site.clone(), l.username.clone());
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(div().flex_1().min_w(px(0.)).truncate().text_color(rgb(theme::FG)).child(format!("{} · {}", l.site, l.username)))
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child("••••••"))
                    .child(Self::small_button(SharedString::from(format!("login-remove-{i}")), "Remove", false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let _ = rail_browser::vault::remove(&site, &user);
                            this.chat.trace.push(Kind::Info, format!("Removed the saved login for {site}"), None);
                            cx.notify();
                        }),
                    ))
            }))
            .children(form)
    }

    /// Watches (roadmap 9.4): pages the app re-checks for the user. Agents
    /// add them with browser_watch; the user can remove them here.
    pub(super) fn render_watches(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let watches = self.lists.watches(&self.store);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(div().text_xs().text_color(rgb(theme::ACCENT)).child("WATCHES"))
            .when(watches.is_empty(), |d| {
                d.child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                    "None yet. Ask the agent things like \"tell me when this price drops\" or \"let me know when it's back in stock\".",
                ))
            })
            .children(watches.iter().map(|w| {
                let id = w.id;
                let url = w.url.clone();
                let mut status = match (&w.last_value, &w.last_success) {
                    (Some(v), Some(at)) => format!("{v} · checked {}", at.format("%b %-d %-I:%M %p")),
                    _ => "not checked yet".to_string(),
                };
                if let Some(e) = &w.last_error {
                    status = format!("{status} · last check failed: {e}");
                }
                let every = if w.every_min % 60 == 0 { format!("{}h", w.every_min / 60) } else { format!("{}m", w.every_min) };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("watch-open", id as usize))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.open_url(url.clone(), cx)))
                            .child(div().text_sm().truncate().text_color(rgb(theme::FG)).child(format!(
                                "{} · when it {} · every {every}",
                                w.label, w.when
                            )))
                            .child(div().text_xs().truncate().text_color(if w.last_error.is_some() {
                                rgb(theme::ERROR)
                            } else {
                                rgb(theme::MUTED)
                            }).child(status))
                            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(w.schedule())),
                    )
                    .when(!w.paused, |d|d.child(Self::small_button(format!("watch-pause-{id}").into(),"Pause",false)
                        .on_click(cx.listener(move |s,_,_,cx| {s.store.pause_watch(id,true); s.publish_home(cx); cx.notify();}))))
                    .child(Self::small_button(format!("watch-retry-{id}").into(),if w.paused {"Resume"} else {"Retry"},false)
                        .on_click(cx.listener(move |s,_,_,cx| {s.store.check_watch_soon(id); s.publish_home(cx); cx.notify();})))
                    .child(Self::small_button(SharedString::from(format!("watch-remove-{id}")), "Stop", false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.store.remove_watch(id);
                            this.chat.trace.push(Kind::Info, format!("Removed watch #{id}"), None);
                            cx.notify();
                        }),
                    ))
            }))
    }
}
