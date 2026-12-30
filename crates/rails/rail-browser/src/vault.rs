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
use std::sync::Mutex;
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

/// Changing the list means reading it, editing it and writing it back: one
/// at a time, as an import runs beside the UI.
static CHANGING: Mutex<()> = Mutex::new(());

pub fn save(site: &str, username: &str, password: &str) -> Result<(), String> {
    // The key a page's host is matched against in `for_host`: what the
    // user typed, without scheme, path or port.
    let site = router::site::normalize(site);
    let username = username.trim().to_string();
    if site.is_empty() || username.is_empty() || password.is_empty() {
        return Err("Site, username and password are all needed.".into());
    }
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    entry(&site, &username)?.set_password(password).map_err(|e| format!("couldn't save the password: {e}"))?;
    let mut all = list();
    all.retain(|l| !(l.site == site && l.username == username));
    all.push(Login { site, username, added: chrono_now() });
    write_index(&all)
}

pub fn remove(site: &str, username: &str) -> Result<(), String> {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let _ = entry(site, username).and_then(|e| e.delete_credential().map_err(|e| e.to_string()));
    let mut all = list();
    all.retain(|l| !(l.site == site && l.username == username));
    write_index(&all)
}

/// Logins that may fill on a page whose host is `host`.
pub fn for_host(host: &str) -> Vec<Login> {
    let host = router::site::bare_host(host);
    list().into_iter().filter(|l| host == l.site || host.ends_with(&format!(".{}", l.site))).collect()
}

/// The password, for the app's own use only (never returned to a model).
pub(crate) fn password(login: &Login) -> Result<String, String> {
    entry(&login.site, &login.username)?.get_password().map_err(|_| {
        format!("The password for {} on {} is missing from the keyring.", login.username, login.site)
    })
}

// ------------------------------------------------- filling for the user

/// A script that puts `login` into the sign-in form at `page_url`, for the
/// toolbar's fill button. Reads the keyring, so call it off the UI thread.
/// The script holds the password: evaluate it and drop it, never log it.
/// It does nothing if the tab has moved to another origin meanwhile.
pub fn fill_script(login: &Login, page_url: &str) -> Result<String, String> {
    let url = url::Url::parse(page_url).map_err(|_| "This page has no sign-in form.")?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" && !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return Err("This page isn't secure (https), so the login wasn't filled.".into());
    }
    if !for_host(host).iter().any(|l| l.site == login.site && l.username == login.username) {
        return Err("That login was saved for another site.".into());
    }
    Ok(fill_expression(&url.origin().ascii_serialization(), &login.username, &password(login)?))
}

/// Evaluates to "filled", "moved" or "no form".
fn fill_expression(origin: &str, username: &str, password: &str) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    format!(
        "(() => {{ if (location.origin !== {}) return 'moved'; const find = {}; \
         const put = (e, v) => {{ e.focus(); \
         Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(e, v); \
         for (const t of ['input', 'change']) e.dispatchEvent(new Event(t, {{bubbles: true}})); }}; \
         const user = find('user'), pw = find('pw'); if (!user && !pw) return 'no form'; \
         if (user) put(user, {}); if (pw) put(pw, {}); return 'filled'; }})()",
        q(origin),
        crate::tools::LOGIN_FIELD_JS,
        q(username),
        q(password)
    )
}

// ------------------------------------------------------------- importing

/// Logins read from another browser's or password manager's CSV export.
/// Holds passwords, so it has no `Debug` and is dropped once saved.
pub struct Import {
    logins: Vec<(String, String, String)>,
    /// Rows without a website, a username or a password (notes, app logins).
    pub incomplete: usize,
    /// Rows for logins already saved here, which are left as they are.
    pub known: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Imported {
    pub saved: usize,
    pub failed: usize,
}

const MAX_CSV: u64 = 10_000_000;

impl Import {
    /// Reads an export. Nothing is saved yet.
    pub fn read(path: &std::path::Path) -> Result<Self, String> {
        let size = std::fs::metadata(path).map_err(|e| format!("Couldn't open the file ({e})."))?.len();
        if size > MAX_CSV {
            return Err("That file is too large to be a password export.".into());
        }
        let text = std::fs::read_to_string(path).map_err(|_| "That isn't a CSV text file.")?;
        Self::parse(&text, &list())
    }

    fn parse(text: &str, saved: &[Login]) -> Result<Self, String> {
        let mut rows = csv_rows(text.trim_start_matches('\u{feff}')).into_iter();
        let header: Vec<String> = rows.next().unwrap_or_default().iter().map(|h| h.trim().to_lowercase()).collect();
        // Chrome, Edge, Brave and Firefox; Bitwarden; 1Password; LastPass.
        let column = |names: &[&str]| names.iter().find_map(|n| header.iter().position(|h| h == n));
        let (Some(site), Some(user), Some(pass)) = (
            column(&["url", "login_uri", "website", "web site", "urls"]),
            column(&["username", "login_username", "login", "user name"]),
            column(&["password", "login_password"]),
        ) else {
            return Err("This CSV has no website, username and password columns. Export passwords as CSV and try again.".into());
        };
        let mut out = Self { logins: Vec::new(), incomplete: 0, known: 0 };
        for row in rows {
            let at = |i: usize| row.get(i).map(String::as_str).unwrap_or("");
            // Bitwarden puts several addresses in one field.
            let address = at(site).split(',').next().unwrap_or("").trim();
            let web = !address.contains("://") || address.starts_with("https://") || address.starts_with("http://");
            let key = router::site::normalize(address);
            let (username, password) = (at(user).trim(), at(pass));
            if !web || key.is_empty() || username.is_empty() || password.is_empty() {
                out.incomplete += 1;
            } else if saved.iter().any(|l| l.site == key && l.username == username)
                || out.logins.iter().any(|(s, u, _)| *s == key && u == username)
            {
                out.known += 1;
            } else {
                out.logins.push((key, username.to_string(), password.to_string()));
            }
        }
        Ok(out)
    }

    pub fn len(&self) -> usize {
        self.logins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.logins.is_empty()
    }

    /// Saves them all. The keyring can be slow: call it off the UI thread.
    pub fn save(self) -> Imported {
        let mut done = Imported::default();
        for (site, username, password) in &self.logins {
            match save(site, username, password) {
                Ok(()) => done.saved += 1,
                Err(_) => done.failed += 1,
            }
        }
        done
    }
}

/// Splits CSV into rows: quoted fields may hold commas, line breaks and
/// doubled quotes, as passwords do.
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted && chars.peek() == Some(&'\n') => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r| r.iter().any(|f| !f.is_empty()));
    rows
}

#[cfg(test)]
mod import_tests {
    use super::*;

    fn read(text: &str, saved: &[Login]) -> Import {
        Import::parse(text, saved).map_err(|e| panic!("{e}")).unwrap()
    }

    #[test]
    fn reads_browser_and_manager_exports() {
        let chrome = read("name,url,username,password,note\r\nShop,https://www.shop.test/login,ada,\"a,\"\"b\"\"\nc\",\r\n", &[]);
        assert!(chrome.logins == [("shop.test".into(), "ada".into(), "a,\"b\"\nc".into())]);
        let firefox = read("\"url\",\"username\",\"password\",\"httpRealm\"\n\"https://mail.test\",\"ada\",\"pw\",\"\"\n", &[]);
        assert!(firefox.logins == [("mail.test".into(), "ada".into(), "pw".into())]);
        let bitwarden = read(
            "folder,type,name,login_uri,login_username,login_password\n,login,A,\"https://a.test,https://b.test\",ada,pw\n,note,B,,,\n",
            &[],
        );
        assert!(bitwarden.logins == [("a.test".into(), "ada".into(), "pw".into())] && bitwarden.incomplete == 1);
        let onepassword = read("\u{feff}Title,Website,Username,Password\nA,a.test,ada, spaced \n", &[]);
        assert!(onepassword.logins == [("a.test".into(), "ada".into(), " spaced ".into())]);
    }

    #[test]
    fn keeps_saved_logins_and_skips_app_entries() {
        let saved = [Login { site: "shop.test".into(), username: "ada".into(), added: 1 }];
        let got = read(
            "url,username,password\nhttps://shop.test,ada,old\nhttps://shop.test/a,bob,1\nhttps://shop.test/b,bob,2\nandroid://x@app/,ada,3\n",
            &saved,
        );
        assert!(got.logins == [("shop.test".into(), "bob".into(), "1".into())]);
        assert_eq!((got.known, got.incomplete, got.len()), (2, 1, 1));
    }

    #[test]
    fn other_csv_files_are_refused_without_quoting_them() {
        let error = Import::parse("item,price\nSECRET,1.00\n", &[]).err().unwrap();
        assert!(error.contains("columns") && !error.contains("SECRET"));
        assert!(Import::parse("", &[]).is_err());
    }

    #[test]
    fn fill_expression_quotes_the_password_and_names_the_origin() {
        let js = fill_expression("https://shop.test", "ada", "'\"\\</script>");
        assert!(js.contains(r#"location.origin !== "https://shop.test""#));
        assert!(js.contains(r#""'\"\\</script>""#), "{js}");
    }

    #[test]
    fn insecure_pages_are_refused() {
        let login = Login { site: "shop.test".into(), username: "ada".into(), added: 1 };
        assert!(fill_script(&login, "http://shop.test/").unwrap_err().contains("secure"));
    }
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
