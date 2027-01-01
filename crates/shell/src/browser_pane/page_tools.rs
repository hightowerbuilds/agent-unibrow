//! Toolbar buttons for everyday browsing: the ad blocker's shield and
//! filling a saved login. Both are the user's own; the agent has neither
//! (it signs in with `browser_sign_in`).

use super::*;
use rail_browser::{adblock, vault};

impl BrowserPane {
    /// How many ads were blocked on this page. A click allows this site's
    /// ads, or blocks them again, and reloads the page.
    pub(super) fn shield_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.chrome.url.starts_with("http") || !adblock::status().enabled {
            return None;
        }
        let blocking = adblock::blocks_on(&self.chrome.url);
        let n = self.chrome.blocked;
        let (label, name) = match (blocking, n) {
            (false, _) => ("Ads on".to_string(), "Ads are allowed on this site. Click to block them.".to_string()),
            (true, 0) => ("⛨".into(), "Blocking ads. Click to allow them on this site.".into()),
            (true, n) => (format!("⛨ {n}"), format!("{n} ads and trackers blocked. Click to allow them on this site.")),
        };
        Some(
            self.tool_button("shield", name, label, blocking, cx)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_shield(cx))),
        )
    }

    fn tool_button(
        &self,
        id: &'static str,
        name: impl Into<SharedString>,
        label: String,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.icons
            .button(id, name, cx)
            .flex_none()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .rounded_md()
            .text_xs()
            .text_color(rgb(if quiet { theme::MUTED } else { theme::WARN }))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme::HOVER)))
            .child(label)
    }

    pub(super) fn toggle_shield(&mut self, cx: &mut Context<Self>) {
        let url = self.chrome.url.clone();
        match adblock::allow_site(&url, adblock::blocks_on(&url)) {
            Ok(()) => {
                if let Some(v) = self.view() {
                    v.reload();
                }
            }
            Err(e) => self.notice = Some((e, Instant::now())),
        }
        cx.notify();
    }

    /// The logins saved for the page being shown.
    fn page_logins(&self) -> Rc<Vec<vault::Login>> {
        let site = site_of(&self.chrome.url).unwrap_or_default();
        self.kept_logins.get(vault::revision(), &site, || if site.is_empty() { Vec::new() } else { vault::for_host(&site) })
    }

    pub(super) fn login_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.page_logins().is_empty() {
            return None;
        }
        Some(
            self.tool_button("fill-login", "Fill your saved login", "Fill login".into(), true, cx)
                .on_click(cx.listener(|this, _, _, cx| this.fill_login_clicked(cx))),
        )
    }

    /// Fills the only login, or lists them to choose from.
    pub(super) fn fill_login_clicked(&mut self, cx: &mut Context<Self>) {
        let logins = self.page_logins();
        match logins.as_slice() {
            [] => {}
            [only] => self.fill_login(only.clone(), cx),
            _ => self.login_menu = if self.login_menu.is_some() { None } else { self.tabs.get(self.active).map(|t| t.id) },
        }
        cx.notify();
    }

    fn fill_login(&mut self, login: vault::Login, cx: &mut Context<Self>) {
        self.login_menu = None;
        let Some(t) = self.tabs.get(self.active) else { return };
        let (id, url) = (t.id, t.chrome.url.clone());
        // The keyring can take a moment, or ask to be unlocked.
        let script = cx.background_spawn(async move { vault::fill_script(&login, &url) });
        cx.spawn(async move |this, cx| {
            let script = script.await;
            let sent = this.update(cx, |pane, _| {
                let t = pane.tabs.iter().find(|t| t.id == id).ok_or("That tab was closed.")?;
                Ok::<_, String>(t.view.evaluate(&script?))
            });
            let result = match sent {
                Ok(Ok(reply)) => match reply.await {
                    Ok(Ok(v)) => match v["result"]["value"].as_str() {
                        Some("filled") => None,
                        Some("moved") => Some("The page changed, so the login wasn't filled.".to_string()),
                        Some("no form") => Some("There's no sign-in form on this page.".into()),
                        _ => Some("The login couldn't be filled on this page.".into()),
                    },
                    _ => Some("The login couldn't be filled on this page.".into()),
                },
                Ok(Err(e)) => Some(e),
                Err(_) => return,
            };
            let _ = this.update(cx, |pane, cx| {
                debug(|| format!("fill login: {}", result.as_deref().unwrap_or("filled")));
                pane.notice = result.map(|e| (e, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn login_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.login_menu.is_none() || self.login_menu != self.tabs.get(self.active).map(|t| t.id) {
            return None;
        }
        let logins = self.page_logins();
        Some(
            div()
                .id("login-menu")
                .absolute()
                .top(px(2.))
                .right(px(8.))
                .w(px(NAV_MENU_WIDTH))
                .py_1()
                .rounded_md()
                .bg(rgb(theme::RAISED))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.login_menu = None;
                    cx.notify();
                }))
                .children(logins.iter().cloned().enumerate().map(|(i, login)| {
                    div()
                        .id(("login-item", i))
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
                        .child(div().flex_1().min_w(px(0.)).child(theme::one_line(login.username.clone())))
                        .on_click(cx.listener(move |this, _, _, cx| this.fill_login(login.clone(), cx)))
                })),
        )
    }
}
