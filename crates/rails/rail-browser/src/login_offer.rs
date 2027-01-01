//! Offering to save a login the user just signed in with.
//!
//! The shell asks this module for two scripts. [`capture_script`] runs as
//! the user presses a sign-in button or Enter and returns what they typed;
//! [`state_script`] runs afterwards, holds nothing secret, and tells
//! whether the page still asks for a password. Only the user's own input
//! starts it, never the agent's. The password stays in memory until the
//! user saves it, and is never logged.
//!
//! The site a login is saved for comes from the browser, not from the
//! page, so a page can't plant a login for another site.

use crate::vault;
use router::site::{bare_host, normalize};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    /// Sites the user said never to ask about.
    #[serde(default)]
    pub never: BTreeSet<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true, never: BTreeSet::new() }
    }
}

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

fn path() -> PathBuf {
    crate::data_dir().join("login-offers.json")
}

pub fn settings() -> Settings {
    let mut kept = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    kept.get_or_insert_with(|| std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
        .clone()
}

fn change(edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let mut next = settings();
    edit(&mut next);
    let json = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
    router::save::write_atomic(&path(), json).map_err(|e| format!("Couldn't save the password setting ({e})."))?;
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
    Ok(())
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    change(|s| s.enabled = on)
}

/// Stops offers on `site`, or allows them again.
pub fn set_never(site: &str, never: bool) -> Result<(), String> {
    let site = normalize(site);
    change(|s| {
        if never {
            s.never.insert(site);
        } else {
            s.never.remove(&site);
        }
    })
}

/// A page whose sign-in may be offered for saving.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub origin: String,
    /// The site key the login would be saved under.
    pub site: String,
}

/// The page at `address`, if it's secure and offers are on for its site.
pub fn page(address: &str) -> Option<Page> {
    page_with(address, &settings())
}

fn page_with(address: &str, settings: &Settings) -> Option<Page> {
    let url = url::Url::parse(address).ok()?;
    let host = url.host_str()?;
    let secure = url.scheme() == "https" || (url.scheme() == "http" && matches!(host, "localhost" | "127.0.0.1" | "[::1]"));
    let site = bare_host(host);
    (secure && settings.enabled && !settings.never.contains(&site))
        .then(|| Page { origin: url.origin().ascii_serialization(), site })
}

/// What the page's form held. Has a password in it, so no `Debug`.
#[derive(Default)]
pub struct Typed {
    pub username: String,
    pub password: String,
    /// Which load of the page it came from.
    pub document: f64,
}

/// Reads the sign-in form as the user submits it. `at` is where they
/// clicked, in CSS pixels; without it, they pressed Enter.
pub fn capture_script(page: &Page, at: Option<(f32, f32)>) -> String {
    format!(
        "({})({}, {})",
        include_str!("login_capture.js"),
        serde_json::json!(page.origin),
        serde_json::json!(at.map(|(x, y)| [x, y]))
    )
}

/// The reply to [`capture_script`]: none when the press wasn't a sign-in.
pub fn typed(reply: &Value) -> Option<Typed> {
    let v = &reply["result"]["value"];
    let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let typed = Typed { username: text("user").trim().to_string(), password: text("pass"), document: v["doc"].as_f64()? };
    let sane = typed.username.chars().count() <= 320 && typed.password.chars().count() <= 1000;
    (sane && !(typed.username.is_empty() && typed.password.is_empty())).then_some(typed)
}

/// Evaluates to `{asks, doc}`: whether a password field is showing, and
/// which load of the page this is. Null while the page is loading.
pub const STATE_SCRIPT: &str = r#"(() => {
  if (document.readyState === 'loading' || !document.body) return null;
  const asks = Array.from(document.querySelectorAll('input')).some(e => {
    const r = e.getBoundingClientRect();
    if (!r.width || !r.height || getComputedStyle(e).visibility === 'hidden') return false;
    // "Show password" turns the field into a text field.
    return e.type === 'password' || /passw|pwd/i.test(e.name + ' ' + e.id) || /(current|new)-password/i.test(e.autocomplete);
  });
  return { asks, doc: performance.timeOrigin };
})()"#;

/// The reply to [`STATE_SCRIPT`]: (asks for a password, document).
pub fn state(reply: &Value) -> Option<(bool, f64)> {
    let v = &reply["result"]["value"];
    Some((v["asks"].as_bool()?, v["doc"].as_f64()?))
}

/// What to offer for a login that worked.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    Save { site: String, username: String },
    Update { site: String, username: String },
}

/// Compares a login with the saved ones. None when it's already saved as
/// it is, or there's no username to save it under. Reads the keyring, so
/// call it off the UI thread.
pub fn offer(site: &str, username: &str, password: &str) -> Option<Offer> {
    decide(site, username, &vault::for_host(site), |l| vault::password(l).is_ok_and(|saved| saved == password))
}

fn decide(site: &str, username: &str, saved: &[vault::Login], same: impl Fn(&vault::Login) -> bool) -> Option<Offer> {
    let known = match (username, saved) {
        // A "change password" page rarely shows the username.
        ("", [only]) => Some(only),
        ("", _) => return None,
        _ => saved.iter().find(|l| l.username == username),
    };
    match known {
        Some(l) if same(l) => None,
        Some(l) => Some(Offer::Update { site: l.site.clone(), username: l.username.clone() }),
        None => Some(Offer::Save { site: site.to_string(), username: username.to_string() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn login(site: &str, username: &str) -> vault::Login {
        vault::Login { site: site.into(), username: username.into(), added: 1 }
    }

    #[test]
    fn only_secure_pages_on_sites_not_refused() {
        let mut s = Settings::default();
        let page = page_with("https://www.shop.test:8443/login?a=1", &s).unwrap();
        assert_eq!((page.origin.as_str(), page.site.as_str()), ("https://www.shop.test:8443", "shop.test"));
        assert!(page_with("http://localhost:9000/", &s).is_some());
        for no in ["http://shop.test/", "file:///tmp/a.html", "about:blank", "unibrow://home/", "ftp://localhost/"] {
            assert!(page_with(no, &s).is_none(), "{no}");
        }
        s.never.insert("shop.test".into());
        assert!(page_with("https://shop.test/", &s).is_none());
        assert!(page_with("https://other.test/", &s).is_some());
        s.enabled = false;
        assert!(page_with("https://other.test/", &s).is_none());
    }

    #[test]
    fn offers_new_logins_and_changed_passwords_only() {
        let saved = [login("shop.test", "ada")];
        let save = |u: &str| Some(Offer::Save { site: "my.shop.test".into(), username: u.into() });
        let update = Some(Offer::Update { site: "shop.test".into(), username: "ada".into() });
        assert_eq!(decide("my.shop.test", "ada", &saved, |_| true), None);
        assert_eq!(decide("my.shop.test", "ada", &saved, |_| false), update);
        assert_eq!(decide("my.shop.test", "bob", &saved, |_| false), save("bob"));
        // No username on the page: only the one saved login can be meant.
        assert_eq!(decide("my.shop.test", "", &saved, |_| false), update);
        assert_eq!(decide("my.shop.test", "", &[], |_| false), None);
        assert_eq!(decide("my.shop.test", "", &[login("shop.test", "ada"), login("shop.test", "bob")], |_| false), None);
    }

    #[test]
    fn reads_replies() {
        let reply = |v: Value| json!({"result": {"value": v}});
        let t = typed(&reply(json!({"user": " ada ", "pass": " spaced ", "doc": 5.0}))).unwrap();
        assert!(t.username == "ada" && t.password == " spaced " && t.document == 5.0);
        assert!(typed(&reply(Value::Null)).is_none());
        assert!(typed(&reply(json!({"user": "", "pass": "", "doc": 5.0}))).is_none());
        assert!(typed(&reply(json!({"user": "a", "pass": "x".repeat(1001), "doc": 5.0}))).is_none());
        assert_eq!(state(&reply(json!({"asks": true, "doc": 5.0}))), Some((true, 5.0)));
        assert_eq!(state(&reply(Value::Null)), None);
    }

    #[test]
    fn the_script_names_the_origin_and_place() {
        let page = page_with("https://shop.test/", &Settings::default()).unwrap();
        assert!(capture_script(&page, Some((1.5, 2.0))).ends_with(r#"("https://shop.test", [1.5,2.0])"#));
        assert!(capture_script(&page, None).ends_with(r#"("https://shop.test", null)"#));
        assert!(!STATE_SCRIPT.contains(".value"));
    }
}
