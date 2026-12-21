//! Saved logins (roadmap 5.1).
//!
//! Passwords live in the desktop keyring (GNOME Keyring here), one entry per
//! login. A small index file lists which sites and usernames exist, with no
//! secrets. The agent can ask the app to fill a login, but never receives
//! the password: `browser_sign_in` types it into the page itself.
//!
//! A login only fills on the site it was saved for (or a subdomain of it),
//! so a look-alike phishing domain gets nothing.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const KEYRING_SERVICE: &str = "agent-unibrow-logins";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Login {
    /// Site as shown in history and focus (`example.com`).
    pub site: String,
    pub username: String,
    /// Unix seconds.
    pub added: i64,
}

fn index_path() -> PathBuf {
    crate::data_dir().join("logins.json")
}

fn keyring_user(site: &str, username: &str) -> String {
    format!("{site}\u{1f}{username}")
}

fn service() -> String {
    // Test instances keep their logins apart from the real ones.
    if router::instance::beam_desktop() {
        format!("{KEYRING_SERVICE}-beam")
    } else if router::instance::experiment() {
        format!("{KEYRING_SERVICE}-experiment")
    } else if router::instance::isolated() {
        format!("{KEYRING_SERVICE}-test")
    } else {
        KEYRING_SERVICE.to_string()
    }
}

fn entry(site: &str, username: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(&service(), &keyring_user(site, username)).map_err(|e| format!("keyring unavailable: {e}"))
}

/// Every saved login (no passwords).
pub fn list() -> Vec<Login> {
    std::fs::read_to_string(index_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Counts changes to the login list (see [`revision`]).
static REVISION: AtomicU64 = AtomicU64::new(0);

/// A number that changes whenever a login is saved or removed here, so
/// the UI reads the list again only then.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

fn write_index(logins: &[Login]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(logins).map_err(|e| e.to_string())?;
    let saved = router::save::write_atomic(&index_path(), json);
    // After the write: a reader that saw the old revision reads again.
    REVISION.fetch_add(1, Ordering::Relaxed);
    saved.map_err(|e| format!("couldn't save the login list: {e}"))
}

pub fn save(site: &str, username: &str, password: &str) -> Result<(), String> {
    // The key a page's host is matched against in `for_host`: what the
    // user typed, without scheme, path or port.
    let site = router::site::normalize(site);
    let username = username.trim().to_string();
    if site.is_empty() || username.is_empty() || password.is_empty() {
        return Err("Site, username and password are all needed.".into());
    }
    entry(&site, &username)?.set_password(password).map_err(|e| format!("couldn't save the password: {e}"))?;
    let mut all = list();
    all.retain(|l| !(l.site == site && l.username == username));
    all.push(Login { site, username, added: chrono_now() });
    write_index(&all)
}

pub fn remove(site: &str, username: &str) -> Result<(), String> {
    let _ = entry(site, username).and_then(|e| e.delete_credential().map_err(|e| e.to_string()));
    let mut all = list();
    all.retain(|l| !(l.site == site && l.username == username));
    write_index(&all)
}

/// Logins that may fill on a page whose host is `host`.
pub(crate) fn for_host(host: &str) -> Vec<Login> {
    let host = router::site::bare_host(host);
    list().into_iter().filter(|l| host == l.site || host.ends_with(&format!(".{}", l.site))).collect()
}

/// The password, for the app's own use only (never returned to a model).
pub(crate) fn password(login: &Login) -> Result<String, String> {
    entry(&login.site, &login.username)?.get_password().map_err(|_| {
        format!("The password for {} on {} is missing from the keyring.", login.username, login.site)
    })
}

fn chrono_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    use crate::permissions::{self, Kind};
    use std::{fs, process::Command};

    // Each profile runs in its own process as in the desktop app. No
    // credential is written to the real keyring.
    #[test]
    fn profile_storage() {
        if let Some(root) = std::env::var_os("UB_PROFILE_TEST_ROOT") {
            let profile = std::env::var("UB_PROFILE_TEST_NAME").unwrap();
            let daily = profile == "daily";
            let suffix = if daily { String::new() } else { format!("-{profile}") };
            let dir = PathBuf::from(root).join(format!("agent-unibrow{suffix}"));
            assert_eq!(crate::profile_dir(), dir.join("browser"));
            assert_eq!(index_path(), dir.join("logins.json"));
            assert_eq!(service(), format!("agent-unibrow-logins{suffix}"));
            let origin = "https://example.test";
            if std::env::var_os("UB_PROFILE_SEED").is_some() {
                assert!(list().is_empty());
                assert!(permissions::list().is_empty());
                write_index(&[Login { site: "example.test".into(), username: profile.clone(), added: 1 }]).unwrap();
                permissions::remember(origin, &[Kind::Location], daily);
            }
            assert_eq!(list().len(), 1);
            assert_eq!(list()[0].username, profile);
            assert_eq!(permissions::decision(origin, &[Kind::Location]), Some(daily));
            return;
        }
        let root = std::env::temp_dir().join(format!("ub-vault-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (profile, seed) in [("daily", true), ("experiment", true), ("beam", true), ("daily", false), ("experiment", false), ("beam", false)] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "vault::profile_tests::profile_storage"])
                .env("UB_PROFILE_TEST_ROOT", &root)
                .env("UB_PROFILE_TEST_NAME", profile)
                .env("XDG_DATA_HOME", &root)
                .env_remove(router::instance::DATA_DIR)
                .env_remove(router::instance::EXPERIMENT)
                .env_remove("UNIBROW_BEAM_DESKTOP")
                .env_remove("UB_PROFILE_SEED");
            if seed {
                cmd.env("UB_PROFILE_SEED", "1");
            }
            if profile != "daily" {
                cmd.env(router::instance::DATA_DIR, root.join(format!("agent-unibrow-{profile}")))
                    .env(router::instance::EXPERIMENT, "1");
            }
            if profile == "beam" {
                cmd.env("UNIBROW_BEAM_DESKTOP", "1");
            }
            let result = cmd.output().unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(result.status.success() && stdout.contains("1 passed"), "{stdout} {}", String::from_utf8_lossy(&result.stderr));
        }
        fs::remove_dir_all(root).unwrap();
    }
}
