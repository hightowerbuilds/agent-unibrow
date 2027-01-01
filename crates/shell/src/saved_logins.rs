//! Saved website logins under Settings › Credentials.

use super::*;
use rail_browser::login_offer;
use rail_browser::vault::Import;

pub(super) struct LoginForm {
    open: bool,
    site: Entity<TextInput>,
    user: Entity<TextInput>,
    password: Entity<TextInput>,
    error: Option<String>,
    import: ImportStep,
}

/// Where a password import has got to.
#[derive(Default)]
enum ImportStep {
    #[default]
    None,
    /// Read, and waiting for the user to say yes.
    Ready(Import),
    Saving(usize),
    Said(String),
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
            import: ImportStep::None,
        }
    }

    fn close(&mut self, cx: &mut Context<Shell>) {
        self.open = false;
        self.error = None;
        self.password.update(cx, |i, cx| i.set_text("", cx));
    }
}

impl Shell {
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
                self.chat
                    .trace
                    .push(Kind::Info, format!("Saved a login for {}", router::site::normalize(&site)), None);
            }
            Err(e) => self.login.error = Some(e),
        }
        cx.notify();
    }

    /// Asks for a CSV export and reads it; nothing is saved until the user
    /// has seen how many logins it holds.
    fn choose_import(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next()) else { return };
            let read = cx.background_spawn(async move { Import::read(&path) }).await;
            let _ = this.update(cx, |this, cx| {
                this.login.import = match read {
                    Ok(found) => ImportStep::Ready(found),
                    Err(e) => ImportStep::Said(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn save_import(&mut self, cx: &mut Context<Self>) {
        let ImportStep::Ready(found) = std::mem::take(&mut self.login.import) else { return };
        self.login.import = ImportStep::Saving(found.len());
        let saving = cx.background_spawn(async move { found.save() });
        cx.spawn(async move |this, cx| {
            let done = saving.await;
            let _ = this.update(cx, |this, cx| {
                let failed = if done.failed > 0 { format!(" {} couldn't be saved to the keyring.", done.failed) } else { String::new() };
                this.login.import = ImportStep::Said(format!(
                    "Imported {} logins.{failed} Now delete the CSV file: it holds your passwords in plain text.",
                    done.saved
                ));
                this.chat.trace.push(Kind::Info, format!("Imported {} saved logins", done.saved), None);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_import(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let note = |text: String| div().text_xs().text_color(rgb(theme::MUTED)).child(text);
        Some(match &self.login.import {
            ImportStep::None => return None,
            ImportStep::Said(text) => note(text.clone()),
            ImportStep::Saving(n) => note(format!("Saving {n} logins to your keyring…")),
            ImportStep::Ready(found) => {
                let mut text = format!("Found {} new logins.", found.len());
                if found.known > 0 {
                    text += &format!(" {} are already saved or repeated and will be left as they are.", found.known);
                }
                if found.incomplete > 0 {
                    text += &format!(" {} without a website, username or password will be skipped.", found.incomplete);
                }
                div().flex().flex_col().gap_2().child(note(text)).child(
                    div()
                        .flex()
                        .gap_2()
                        .when(!found.is_empty(), |d| {
                            d.child(
                                Self::small_button("login-import-save".into(), "Import", true)
                                    .on_click(cx.listener(|this, _, _, cx| this.save_import(cx))),
                            )
                        })
                        .child(Self::small_button("login-import-cancel".into(), "Cancel", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.login.import = ImportStep::None;
                                cx.notify();
                            },
                        ))),
                )
            }
        })
    }

    fn login_offers_change(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(e) = result {
            self.notice(e);
        }
        cx.notify();
    }

    /// Whether to offer to save logins, and the sites told never to.
    fn render_login_offers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = login_offer::settings();
        let on = s.enabled;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_sm().text_color(rgb(theme::FG)).child("Offer to save logins"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::MUTED))
                                    .child("Asks after you sign in to a site. Nothing is saved until you say so."),
                            ),
                    )
                    .child(
                        Self::small_button("login-offers-toggle".into(), if on { "● On" } else { "Off" }, on)
                            .on_click(cx.listener(move |this, _, _, cx| this.login_offers_change(login_offer::set_enabled(!on), cx))),
                    ),
            )
            .children(s.never.into_iter().filter(|_| on).enumerate().map(|(i, site)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).text_sm().child(theme::one_line(format!("Never asks on {site}"))))
                    .child(
                        Self::small_button(SharedString::from(format!("login-offers-ask-{i}")), "Ask again", false).on_click(
                            cx.listener(move |this, _, _, cx| this.login_offers_change(login_offer::set_never(&site, false), cx)),
                        ),
                    )
            }))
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
                .children(
                    self.login
                        .error
                        .clone()
                        .map(|e| div().text_xs().text_color(rgb(theme::ERROR)).child(e)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Self::small_button("login-save".into(), "Save", true)
                                .on_click(cx.listener(|this, _, _, cx| this.save_login(cx))),
                        )
                        .child(
                            Self::small_button("login-cancel".into(), "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                                this.login.close(cx);
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::MUTED))
                        .child("Your keyring stores the password. The agent can fill it on this site without seeing it."),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!self.full_screen(), |d| d.p_3().border_b_1().border_color(rgb(theme::RULE)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().text_xs().text_color(rgb(theme::ACCENT)).child("SAVED LOGINS"))
                    .gap_2()
                    .when(!self.login.open, |d| {
                        d.when(!matches!(self.login.import, ImportStep::Saving(_)), |d| {
                            d.child(
                                Self::small_button("login-import".into(), "Import CSV", false)
                                    .on_click(cx.listener(|this, _, _, cx| this.choose_import(cx))),
                            )
                        })
                        .child(Self::small_button("login-add".into(), "Add login", false).on_click(cx.listener(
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
            .children(self.render_import(cx))
            .child(self.render_login_offers(cx))
            .when(logins.is_empty() && !self.login.open, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::MUTED))
                        .child("None yet. Add one, or import a CSV exported from your browser or password manager."),
                )
            })
            .children(logins.iter().cloned().enumerate().map(|(i, l)| {
                let (site, user) = (l.site.clone(), l.username.clone());
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(rgb(theme::FG))
                            .child(theme::one_line(format!("{} · {}", l.site, l.username))),
                    )
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child("••••••"))
                    .child(
                        Self::small_button(SharedString::from(format!("login-remove-{i}")), "Remove", false).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let _ = rail_browser::vault::remove(&site, &user);
                                this.chat
                                    .trace
                                    .push(Kind::Info, format!("Removed the saved login for {site}"), None);
                                cx.notify();
                            },
                        )),
                    )
            }))
            .children(form)
    }
}
