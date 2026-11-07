//! Session awareness (roadmap 5.5): notice when the user is signed out of
//! a site, or their session ended, and say so plainly in the page notes
//! instead of letting the agent fail confusingly or retry.
//!
//! Signals, all read from the page itself:
//! - a sign-in form (a visible password field), with whether a saved login
//!   exists for the site (5.1);
//! - the page saying the session ended ("Your session has expired",
//!   "You've been signed out", "Please sign in again");
//! - being sent to a sign-in page from somewhere else on the site;
//! - a "Sign out" control or "Signed in as …" text, which means signed in,
//!   remembered per site for the run so a later sign-in form reads as an
//!   expired session rather than a first visit.
//!
//! Nothing here signs in: the note says what to do (`browser_sign_in` with
//! a saved login, otherwise `browser_handoff`) and where to go back to.

use super::{Browser, site};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

/// What the page shows about the session.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Signals {
    /// A visible password field: a sign-in form.
    pub password: bool,
    /// Text saying the session ended, as shown.
    pub expired: Option<String>,
    /// A "Sign out" control or "Signed in as" text is on the page.
    pub signed_in: bool,
    /// The name or address shown next to it, if any.
    pub name: Option<String>,
}

/// What was seen on a site earlier in this run.
#[derive(Clone, Debug)]
pub(super) struct Seen {
    pub signed_in: bool,
    pub name: Option<String>,
}

/// Per-site memory for the run.
#[derive(Default)]
pub(super) struct Sessions(Mutex<HashMap<String, Seen>>);

impl Sessions {
    fn get(&self, site: &str) -> Option<Seen> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(site).cloned()
    }

    fn set(&self, site: &str, signed_in: bool, name: Option<String>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(site.to_string(), Seen { signed_in, name });
    }
}

/// Reads the session signals off the page: expiry wording in the visible
/// text (alerts and headings first), sign-out controls, "signed in as".
const SESSION_JS: &str = r#"(() => {
  const body = document.body;
  if (!body) return JSON.stringify({password: false});
  const vis = e => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const text = e => String(e.innerText || e.textContent || '').replace(/\s+/g, ' ').trim();
  const password = Array.from(document.querySelectorAll('input[type=password]')).some(vis);
  const expiredRe = /(session|login|log-in|sign-in)\s+(has\s+)?(expired|timed out|ended)|(you('ve| have)\s+been|you\s+were|you are now)\s+(signed|logged)\s+out|(signed|logged)\s+out\s+(due to|because of|for|after)\s+inactivity|please\s+(sign|log)\s+in\s+again|(sign|log)\s+in\s+again\s+to\s+continue|session\s+timeout|your session (is no longer|has become) (valid|active)|(sign|log)\s+in\s+to\s+continue/i;
  let expired = null;
  const first = Array.from(document.querySelectorAll('[role=alert], [role=status], [aria-live], h1, h2, h3, .alert, .error, .notice, .message, p'))
    .filter(vis).map(text).filter(t => t && t.length < 400);
  for (const t of first) { const m = expiredRe.exec(t); if (m) { expired = t.slice(0, 200); break; } }
  if (!expired) { const m = expiredRe.exec(text(body).slice(0, 8000)); if (m) expired = m[0]; }
  const outRe = /^(sign out|log out|logout|signout|sign off)$/i;
  const controls = Array.from(document.querySelectorAll('a, button, [role=button], [role=menuitem]')).filter(vis);
  const signOut = controls.some(e => outRe.test(text(e)) || outRe.test(String(e.getAttribute('aria-label') || '')));
  const asRe = /(signed|logged) in as\s+([^\s|·•]+(?:\s+[^\s|·•]+)?)|(?:^|\s)(?:hi|hello|welcome(?: back)?),?\s+([A-Z][\w.'-]+)/i;
  let name = null;
  for (const e of Array.from(document.querySelectorAll('header, nav, [role=banner], [class*="account" i], [class*="user" i], [id*="account" i], [id*="user" i]')).filter(vis)) {
    const m = asRe.exec(text(e).slice(0, 300)); if (m) { name = (m[2] || m[3] || '').trim(); break; }
  }
  const signedIn = signOut || !!name;
  return JSON.stringify({password, expired, signed_in: signedIn, name});
})()"#;

impl Signals {
    fn from(v: &Value) -> Self {
        Self {
            password: v["password"].as_bool().unwrap_or(false),
            expired: v["expired"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
            signed_in: v["signed_in"].as_bool().unwrap_or(false),
            name: v["name"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        }
    }
}

/// Whether a URL looks like a sign-in page by its path alone.
pub(super) fn sign_in_url(url: &str) -> bool {
    let path = url::Url::parse(url).map(|u| u.path().to_lowercase()).unwrap_or_default();
    ["/login", "/signin", "/sign-in", "/sign_in", "/log-in", "/log_in", "/auth", "/session/new", "/sso", "/oauth", "/account/login", "/ap/signin", "/users/sign_in"]
        .iter()
        .any(|p| path.contains(p))
}

/// How to sign in on `host`, given what's saved.
fn how_to_sign_in(saved: &[String]) -> String {
    if saved.is_empty() {
        "There's no saved login for this site: use browser_handoff so the user can sign in".to_string()
    } else {
        format!("Saved login(s) for this site: {}. Use browser_sign_in to fill it", saved.join(", "))
    }
}

/// The page note, if the page says anything about the session. Pure, so
/// it can be tested: `before` is the page the agent came from (if a
/// different one), `seen` what this run saw on the site earlier.
pub(super) fn note(
    site_name: &str,
    url: &str,
    signals: &Signals,
    before: Option<&str>,
    seen: Option<&Seen>,
    saved: &[String],
) -> Option<String> {
    let how = how_to_sign_in(saved);
    let came_from = before.filter(|b| !sign_in_url(b) && !b.is_empty());
    let back = |b: Option<&str>| b.map(|b| format!(" After signing in, go back to {b} and carry on.")).unwrap_or_default();
    if let Some(text) = &signals.expired {
        return Some(format!(
            "Session: {site_name} says the session ended (“{text}”), so the user is signed out there now. Tell the user \
             plainly instead of retrying what you were doing. {how}.{}\n",
            back(came_from)
        ));
    }
    if signals.password {
        // Sent here from another page on the site: the session ended.
        if let Some(b) = came_from.filter(|b| b != &url) {
            return Some(format!(
                "Session: {site_name} sent you to a sign-in page from {b}: the user's session there has expired or \
                 they're signed out. {how}.{}\n",
                back(Some(b))
            ));
        }
        if let Some(s) = seen.filter(|s| s.signed_in) {
            let who = s.name.as_ref().map(|n| format!(" (as {n})")).unwrap_or_default();
            return Some(format!(
                "Session: earlier you were signed in on {site_name}{who}; now it shows a sign-in form, so the session has \
                 expired. Tell the user. {how}.\n"
            ));
        }
        return Some(format!("This is a sign-in form. {how}.\n"));
    }
    if signals.signed_in {
        // Say it once per site, and again if it changes.
        let changed = seen.is_none_or(|s| !s.signed_in || s.name != signals.name);
        if changed {
            let who = signals.name.as_ref().map(|n| format!(" as {n}")).unwrap_or_default();
            return Some(format!("Session: signed in on {site_name}{who}.\n"));
        }
    }
    None
}

impl Browser {
    /// Reads the session signals; nothing on failure.
    pub(super) async fn session_signals(&self) -> Signals {
        self.bridge
            .cdp("Runtime.evaluate", json!({"expression": SESSION_JS, "returnByValue": true}))
            .await
            .ok()
            .and_then(|r| r["result"]["value"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()))
            .map(|v| Signals::from(&v))
            .unwrap_or_default()
    }

    /// The session note for `url` (5.5), remembering what was seen.
    pub(super) async fn session_note(&self, url: &str, before: Option<&str>) -> String {
        let signals = self.session_signals().await;
        let site_name = site(url);
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        let saved: Vec<String> = crate::vault::for_host(&host).into_iter().map(|l| l.username).collect();
        let seen = self.sessions.get(&site_name);
        let note = note(&site_name, url, &signals, before, seen.as_ref(), &saved);
        if signals.signed_in {
            self.sessions.set(&site_name, true, signals.name.clone());
        } else if signals.password || signals.expired.is_some() {
            self.sessions.set(&site_name, false, None);
        }
        note.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &[String] = &[];

    fn ada() -> Vec<String> {
        vec!["ada".to_string()]
    }

    #[test]
    fn sign_in_urls() {
        assert!(sign_in_url("https://shop.test/account/login?next=/orders"));
        assert!(sign_in_url("https://www.amazon.com/ap/signin"));
        assert!(!sign_in_url("https://shop.test/orders"));
    }

    #[test]
    fn expiry_text_wins_and_says_where_to_go_back() {
        let s = Signals { password: true, expired: Some("Your session has expired. Please sign in again.".into()), ..Default::default() };
        let n = note("shop.test", "https://shop.test/login", &s, Some("https://shop.test/orders"), None, &ada()).unwrap();
        assert!(n.starts_with("Session: shop.test says the session ended (“Your session has expired"));
        assert!(n.contains("Use browser_sign_in"));
        assert!(n.contains("go back to https://shop.test/orders"));
        assert!(n.contains("instead of retrying"));
    }

    #[test]
    fn redirect_to_sign_in_is_an_expired_session() {
        let s = Signals { password: true, ..Default::default() };
        let n = note("shop.test", "https://shop.test/login", &s, Some("https://shop.test/orders"), None, SAVED).unwrap();
        assert!(n.contains("sent you to a sign-in page from https://shop.test/orders"), "{n}");
        assert!(n.contains("browser_handoff"));
        // Coming from the sign-in page itself (a second read) isn't a redirect.
        let again = note("shop.test", "https://shop.test/login", &s, Some("https://shop.test/login"), None, SAVED).unwrap();
        assert!(again.starts_with("This is a sign-in form."), "{again}");
    }

    #[test]
    fn remembered_sign_in_makes_a_form_an_expiry() {
        let seen = Seen { signed_in: true, name: Some("Ada".into()) };
        let s = Signals { password: true, ..Default::default() };
        let n = note("shop.test", "https://shop.test/login", &s, None, Some(&seen), &ada()).unwrap();
        assert!(n.contains("earlier you were signed in on shop.test (as Ada)"), "{n}");
        assert!(n.contains("session has expired"));
    }

    #[test]
    fn signed_in_is_said_once() {
        let s = Signals { signed_in: true, name: Some("Ada".into()), ..Default::default() };
        assert_eq!(note("shop.test", "https://shop.test/", &s, None, None, SAVED).unwrap(), "Session: signed in on shop.test as Ada.\n");
        let seen = Seen { signed_in: true, name: Some("Ada".into()) };
        assert_eq!(note("shop.test", "https://shop.test/", &s, None, Some(&seen), SAVED), None);
        let plain = Signals::default();
        assert_eq!(note("shop.test", "https://shop.test/", &plain, None, None, SAVED), None);
    }
}
