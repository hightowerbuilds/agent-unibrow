//! Offering to save the login the user just signed in with.
//!
//! A click or Enter that submits a sign-in form keeps what was typed for a
//! few seconds. Once the page stops asking for a password the sign-in
//! worked, and a card offers to save it. See `rail_browser::login_offer`.

use super::*;
use rail_browser::login_offer::{self, Offer, Typed};
use rail_browser::vault;

const CHECK_EVERY: Duration = Duration::from_millis(500);
/// Checks in a row without a password field before the sign-in counts as
/// accepted: pages often hide the form while they ask the server.
const CHECKS_GONE: u32 = 3;
/// How long a sign-in gets to go through.
const SIGN_IN_FOR: Duration = Duration::from_secs(20);
/// How long a username typed on its own page waits for the password.
const USERNAME_FOR: Duration = Duration::from_secs(180);
/// How long the card stays, and the password with it.
const OFFER_FOR: Duration = Duration::from_secs(120);

/// A sign-in being watched, or offered. Holds the password.
struct Attempt {
    id: u64,
    tab: u32,
    site: String,
    typed: Typed,
    since: Instant,
    gone: u32,
    /// Accepted: being compared with the saved logins.
    comparing: bool,
    offer: Option<Offer>,
}

#[derive(Default)]
pub(super) struct LoginWatch {
    last: u64,
    attempt: Option<Attempt>,
    /// The username from the first page of a two-page sign-in.
    username: Option<(u32, String, String, Instant)>,
}

/// What a look at the page says about a sign-in.
#[derive(Debug, PartialEq)]
enum Look {
    Wait,
    Refused,
    Accepted,
}

/// `state` is (asks for a password, document), none while loading.
fn look(state: Option<(bool, f64)>, document: f64, gone: &mut u32) -> Look {
    match state {
        None => {
            *gone = 0;
            Look::Wait
        }
        // A new page that asks again: the password was wrong.
        Some((true, doc)) if doc != document => Look::Refused,
        Some((true, _)) => {
            *gone = 0;
            Look::Wait
        }
        Some((false, _)) => {
            *gone += 1;
            if *gone >= CHECKS_GONE { Look::Accepted } else { Look::Wait }
        }
    }
}

impl BrowserPane {
    /// The user clicked at `at` (pane pixels) or pressed Enter in the
    /// active page. Call it before the page gets the input.
    pub(super) fn user_may_sign_in(&mut self, at: Option<(f32, f32)>, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(page) = login_offer::page(&t.chrome.url) else { return };
        let (tab, zoom) = (t.id, zoom_factor(t.zoom) as f32);
        let reply = t.view.evaluate(&login_offer::capture_script(&page, at.map(|(x, y)| (x / zoom, y / zoom))));
        cx.spawn(async move |this, cx| {
            let Some(typed) = reply.await.ok().and_then(Result::ok).and_then(|v| login_offer::typed(&v)) else { return };
            let _ = this.update(cx, |pane, cx| pane.signing_in(tab, page.site, typed, cx));
        })
        .detach();
    }

    fn signing_in(&mut self, tab: u32, site: String, mut typed: Typed, cx: &mut Context<Self>) {
        let watch = &mut self.login_watch;
        if typed.password.is_empty() {
            watch.username = Some((tab, site, typed.username, Instant::now()));
            return;
        }
        if typed.username.is_empty()
            && let Some((t, s, name, at)) = &watch.username
            && *t == tab
            && *s == site
            && at.elapsed() < USERNAME_FOR
        {
            typed.username = name.clone();
        }
        watch.last += 1;
        let id = watch.last;
        watch.attempt =
            Some(Attempt { id, tab, site, typed, since: Instant::now(), gone: 0, comparing: false, offer: None });
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHECK_EVERY).await;
                let Ok(Some(reply)) = this.update(cx, |pane, cx| pane.ask_sign_in_state(id, cx)) else { return };
                let state = match reply {
                    Some(reply) => reply.await.ok().and_then(Result::ok).and_then(|v| login_offer::state(&v)),
                    None => None,
                };
                if this.update(cx, |pane, cx| pane.sign_in_looked(id, state, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn attempt(&mut self, id: u64) -> Option<&mut Attempt> {
        self.login_watch.attempt.as_mut().filter(|a| a.id == id)
    }

    /// None once the attempt is over; otherwise the page's answer to
    /// come, unless it's still loading.
    #[allow(clippy::type_complexity)]
    fn ask_sign_in_state(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
    ) -> Option<Option<futures::channel::oneshot::Receiver<Result<serde_json::Value, String>>>> {
        let a = self.login_watch.attempt.as_ref().filter(|a| a.id == id)?;
        let limit = if a.comparing { OFFER_FOR } else { SIGN_IN_FOR };
        let tab = self.tabs.iter().find(|t| t.id == a.tab);
        let Some(t) = tab.filter(|t| a.since.elapsed() < limit && t.chrome.load_error.is_none() && t.chrome.crashed.is_none())
        else {
            self.end_login_offer(cx);
            return None;
        };
        Some((!t.chrome.loading).then(|| t.view.evaluate(login_offer::STATE_SCRIPT)))
    }

    fn sign_in_looked(&mut self, id: u64, state: Option<(bool, f64)>, cx: &mut Context<Self>) {
        let Some(a) = self.attempt(id) else { return };
        if a.comparing {
            // The form came back soon after the card did: it was refused.
            if a.since.elapsed() < SIGN_IN_FOR && state.is_some_and(|(asks, _)| asks) {
                self.end_login_offer(cx);
            }
            return;
        }
        match look(state, a.typed.document, &mut a.gone) {
            Look::Wait => {}
            Look::Refused => self.end_login_offer(cx),
            Look::Accepted => {
                a.comparing = true;
                a.since = Instant::now();
                let (site, user, pass) = (a.site.clone(), a.typed.username.clone(), a.typed.password.clone());
                let offer = cx.background_spawn(async move { login_offer::offer(&site, &user, &pass) });
                cx.spawn(async move |this, cx| {
                    let offer = offer.await;
                    let _ = this.update(cx, |pane, cx| {
                        let Some(a) = pane.attempt(id) else { return };
                        debug(|| format!("login offer: {offer:?}"));
                        a.offer = offer;
                        if a.offer.is_none() {
                            pane.end_login_offer(cx);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Forgets the sign-in and its password.
    pub(super) fn end_login_offer(&mut self, cx: &mut Context<Self>) {
        self.login_watch.attempt = None;
        cx.notify();
    }

    pub(super) fn accept_login_offer(&mut self, cx: &mut Context<Self>) {
        let Some(Attempt { typed, offer: Some(offer), .. }) = self.login_watch.attempt.take() else { return };
        let (Offer::Save { site, username } | Offer::Update { site, username }) = offer;
        let saving = cx.background_spawn(async move {
            vault::save(&site, &username, &typed.password).map(|()| format!("Saved your login for {site}"))
        });
        cx.spawn(async move |this, cx| {
            let text = saving.await.unwrap_or_else(|e| format!("The login wasn't saved: {e}"));
            let _ = this.update(cx, |pane, cx| {
                debug(|| text.clone());
                pane.notice = Some((text, Instant::now()));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn refuse_login_offers(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = self.login_watch.attempt.take()
            && let Err(e) = login_offer::set_never(&a.site, true)
        {
            self.notice = Some((e, Instant::now()));
        }
        cx.notify();
    }

    /// The offer, on the tab it's about.
    pub(super) fn login_offer(&self) -> Option<&Offer> {
        let a = self.login_watch.attempt.as_ref()?;
        (self.tabs.get(self.active)?.id == a.tab).then_some(a.offer.as_ref()?)
    }

    pub(super) fn login_offer_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (title, site, username, save) = match self.login_offer()? {
            Offer::Save { site, username } => (format!("Save login for {site}?"), site, username, "Save"),
            Offer::Update { site, username } => (format!("Update the password for {site}?"), site, username, "Update"),
        };
        let never = format!("Never for {site}");
        let button = |id: &'static str, label: SharedString, primary: bool| {
            theme::action(id, primary).flex_none().px_3().py_1().text_sm().child(label)
        };
        Some(
            div()
                .id("login-offer")
                .absolute()
                .top(px(8.))
                .right(px(8.))
                .w(px(NAV_MENU_WIDTH))
                .max_w_full()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .bg(rgb(theme::PANE))
                .border_1()
                .border_color(rgb(theme::RULE))
                .shadow_lg()
                .occlude()
                .child(div().text_sm().text_color(rgb(theme::FG)).child(theme::one_line(title)))
                .child(div().text_sm().text_color(rgb(theme::MUTED)).child(theme::one_line(format!("{username} · ••••••••"))))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("login-offer-save", save.into(), true)
                                .on_click(cx.listener(|this, _, _, cx| this.accept_login_offer(cx))),
                        )
                        .child(
                            button("login-offer-later", "Not now".into(), false)
                                .on_click(cx.listener(|this, _, _, cx| this.end_login_offer(cx))),
                        ),
                )
                .child(
                    div()
                        .id("login-offer-never")
                        .text_xs()
                        .text_color(rgb(theme::MUTED))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(theme::FG)))
                        .child(theme::one_line(never))
                        .on_click(cx.listener(|this, _, _, cx| this.refuse_login_offers(cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_counts_once_the_form_stays_away() {
        let mut gone = 0;
        // Still waiting for the server, on the same page.
        assert_eq!(look(Some((true, 1.0)), 1.0, &mut gone), Look::Wait);
        // The form hides, then comes back with an error.
        assert_eq!(look(Some((false, 1.0)), 1.0, &mut gone), Look::Wait);
        assert_eq!(look(Some((true, 1.0)), 1.0, &mut gone), Look::Wait);
        assert_eq!(gone, 0);
        // The next page doesn't ask for a password.
        assert_eq!(look(None, 1.0, &mut gone), Look::Wait);
        assert_eq!(look(Some((false, 2.0)), 1.0, &mut gone), Look::Wait);
        assert_eq!(look(Some((false, 2.0)), 1.0, &mut gone), Look::Wait);
        assert_eq!(look(Some((false, 2.0)), 1.0, &mut gone), Look::Accepted);
        // The next page asks again.
        assert_eq!(look(Some((true, 2.0)), 1.0, &mut gone), Look::Refused);
    }
}
