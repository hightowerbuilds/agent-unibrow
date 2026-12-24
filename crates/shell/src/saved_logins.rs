//! Saved website logins under Settings › Credentials.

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
                d.child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::MUTED))
                        .child("None yet. Add one to let the agent sign in for you."),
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
                            .truncate()
                            .text_color(rgb(theme::FG))
                            .child(format!("{} · {}", l.site, l.username)),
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
