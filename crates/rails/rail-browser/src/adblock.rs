//! Ad and tracker blocking. Chromium asks before each request a page makes
//! ([`filter`], on its IO thread); requests the filter lists match are
//! cancelled, and the boxes ads would have filled are hidden ([`hide_ads`]).
//!
//! - Matching is done here by Brave's `adblock` engine with EasyList and
//!   EasyPrivacy. No address a page asks for is sent anywhere to be checked.
//! - The lists come from easylist.to and are kept in the profile. They are
//!   data: the scripts some lists ask to run in pages never are.
//! - The page the user or the agent opens is never blocked, only what it loads.
//! - A site can be allowed to show ads, for when blocking breaks it.
//! - Tests and evals download nothing and block only with lists they supply.

use adblock::request::Request as AdRequest;
use adblock::{Engine, FilterSet, lists::ParseOptions};
use cef::sys::cef_resource_type_t as Kind;
use cef::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock};
use std::time::{Duration, SystemTime};

const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
];
/// How old a list gets before it's fetched again.
const STALE: Duration = Duration::from_secs(4 * 24 * 3600);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const MAX_LIST: usize = 20_000_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Settings {
    enabled: bool,
    /// Sites (as [`router::site`] keys) whose pages keep their ads.
    #[serde(default)]
    allowed: BTreeSet<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: !router::instance::test(), allowed: BTreeSet::new() }
    }
}

#[derive(Default)]
struct State {
    settings: Settings,
    engine: Option<Arc<Engine>>,
    /// When the oldest list in use was fetched.
    updated: Option<SystemTime>,
    problem: Option<String>,
}

static STATE: LazyLock<RwLock<State>> = LazyLock::new(Default::default);
/// What was blocked on each open page (hashes of addresses), by Chromium's
/// browser id. Addresses, not requests: Chromium asks again for a script
/// or picture its preload scanner was refused.
static COUNTS: LazyLock<Mutex<HashMap<i32, HashSet<u64>>>> = LazyLock::new(Default::default);
static UPDATING: AtomicBool = AtomicBool::new(false);

/// What Settings shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub enabled: bool,
    /// The lists are loaded and in use.
    pub ready: bool,
    pub updating: bool,
    pub updated: Option<SystemTime>,
    pub problem: Option<String>,
    pub allowed: Vec<String>,
}

fn folder() -> PathBuf {
    crate::data_dir().join("adblock")
}

fn read<T>(f: impl FnOnce(&State) -> T) -> T {
    f(&STATE.read().unwrap_or_else(|e| e.into_inner()))
}

fn write<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(&mut STATE.write().unwrap_or_else(|e| e.into_inner()))
}

fn counts() -> MutexGuard<'static, HashMap<i32, HashSet<u64>>> {
    COUNTS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn status() -> Status {
    read(|s| Status {
        enabled: s.settings.enabled,
        ready: s.engine.is_some(),
        updating: UPDATING.load(Ordering::Relaxed),
        updated: s.updated,
        problem: s.problem.clone(),
        allowed: s.settings.allowed.iter().cloned().collect(),
    })
}

/// Loads the settings and lists, and keeps the lists fresh. Call once,
/// when the browser starts.
pub fn start() {
    let saved = std::fs::read_to_string(folder().join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    write(|s| s.settings = saved.unwrap_or_default());
    let spawned = std::thread::Builder::new().name("adblock".into()).spawn(|| {
        load();
        loop {
            if read(|s| s.settings.enabled) && stale() {
                update();
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
    if let Err(e) = spawned {
        write(|s| s.problem = Some(format!("Couldn't start the ad blocker ({e}).")));
    }
}

fn change(edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
    write(|s| {
        let mut next = s.settings.clone();
        edit(&mut next);
        let json = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
        router::save::write_atomic(&folder().join("settings.json"), json)
            .map_err(|e| format!("Couldn't save the ad blocker setting ({e})."))?;
        s.settings = next;
        Ok(())
    })
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    change(|s| s.enabled = on)?;
    if on && stale() {
        update_now();
    }
    Ok(())
}

/// Whether ads are blocked on `url`'s site (as far as settings go).
pub fn blocks_on(url: &str) -> bool {
    let site = router::site::normalize(url);
    read(|s| s.settings.enabled && !s.settings.allowed.contains(&site))
}

/// Lets a site show ads, or blocks them there again.
pub fn allow_site(url: &str, allow: bool) -> Result<(), String> {
    let site = router::site::normalize(url);
    if site.is_empty() {
        return Ok(());
    }
    change(|s| {
        if allow { s.allowed.insert(site) } else { s.allowed.remove(&site) };
    })
}

// ----------------------------------------------------------------- lists

fn stale() -> bool {
    !router::instance::test()
        && LISTS.iter().any(|(name, _)| {
            let at = std::fs::metadata(folder().join(name)).and_then(|m| m.modified());
            at.map_or(true, |at| at.elapsed().is_ok_and(|age| age > STALE))
        })
}

fn build(lists: impl IntoIterator<Item = String>) -> Engine {
    let mut set = FilterSet::new(false);
    for list in lists {
        set.add_filter_list(list, ParseOptions::default());
    }
    Engine::new_with_filter_set(set)
}

/// Reads the saved lists into a new engine. The old one stays in use if
/// there are none.
fn load() {
    let paths = LISTS.iter().map(|(name, _)| folder().join(name));
    let found: Vec<_> = paths
        .filter_map(|p| Some((std::fs::read_to_string(&p).ok()?, std::fs::metadata(&p).and_then(|m| m.modified()).ok())))
        .collect();
    if found.is_empty() {
        return;
    }
    let updated = found.iter().filter_map(|(_, at)| *at).min();
    let engine = Arc::new(build(found.into_iter().map(|(text, _)| text)));
    write(|s| {
        s.engine = Some(engine);
        s.updated = updated;
    });
}

/// Fetches the lists in the background.
pub fn update_now() {
    if !router::instance::test() {
        let _ = std::thread::Builder::new().name("adblock-update".into()).spawn(update);
    }
}

fn update() {
    if UPDATING.swap(true, Ordering::SeqCst) {
        return;
    }
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|rt| rt.block_on(fetch()));
    // Whatever arrived is worth using, even if another list failed.
    load();
    write(|s| s.problem = result.err().map(|e| format!("Couldn't update the ad lists: {e}")));
    UPDATING.store(false, Ordering::SeqCst);
}

async fn fetch() -> Result<(), String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let mut failed = None;
    for (name, url) in LISTS {
        let got = async {
            let r = client.get(*url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
            if r.content_length().is_some_and(|n| n > MAX_LIST as u64) {
                return Err("the list is too large".to_string());
            }
            let text = r.text().await.map_err(|e| e.to_string())?;
            if !is_filter_list(&text) {
                return Err("the answer wasn't a filter list".into());
            }
            router::save::write_atomic(&folder().join(name), text).map_err(|e| e.to_string())
        };
        if let Err(e) = got.await {
            failed = Some(format!("{name}: {e}"));
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Not a sign-in page from the network, an error page or half a file.
fn is_filter_list(text: &str) -> bool {
    text.starts_with("[Adblock") && (10_000..=MAX_LIST).contains(&text.len())
}

// -------------------------------------------------------------- requests

/// The filter lists' name for what is being loaded. `None`: never blocked.
fn kind_name(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::RT_MAIN_FRAME | Kind::RT_NAVIGATION_PRELOAD_MAIN_FRAME | Kind::RT_FAVICON => return None,
        Kind::RT_SUB_FRAME | Kind::RT_NAVIGATION_PRELOAD_SUB_FRAME => "sub_frame",
        Kind::RT_STYLESHEET => "stylesheet",
        Kind::RT_SCRIPT | Kind::RT_WORKER | Kind::RT_SHARED_WORKER | Kind::RT_SERVICE_WORKER => "script",
        Kind::RT_IMAGE => "image",
        Kind::RT_FONT_RESOURCE => "font",
        Kind::RT_OBJECT | Kind::RT_PLUGIN_RESOURCE => "object",
        Kind::RT_MEDIA => "media",
        Kind::RT_XHR => "xmlhttprequest",
        Kind::RT_PING => "ping",
        Kind::RT_CSP_REPORT => "csp_report",
        _ => "other",
    })
}

fn matches(engine: &Engine, url: &str, source: &str, kind: &str, method: &str) -> bool {
    AdRequest::new(url, source, kind, method).is_ok_and(|r| engine.check_network_request(&r).should_block())
}

/// Whether to cancel this request. `page` is the address of the whole page,
/// `source` what asked for it (a frame's origin).
fn blocks(url: &str, source: &str, page: &str, kind: Kind, method: &str) -> bool {
    let Some(kind) = kind_name(kind) else { return false };
    if !page.starts_with("http") || !blocks_on(page) {
        return false;
    }
    let Some(engine) = read(|s| s.engine.clone()) else { return false };
    let source = if source.starts_with("http") { source } else { page };
    matches(&engine, url, source, kind, method)
}

wrap_resource_request_handler! {
    struct FilterBuilder {
        source: String,
    }

    impl ResourceRequestHandler {
        // On Chromium's IO thread: only shared, locked state is used here.
        fn on_before_resource_load(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let go = ReturnValue::from(cef::sys::cef_return_value_t::RV_CONTINUE);
            let (Some(browser), Some(request)) = (browser, request) else { return go };
            let text = |s: CefStringUserfree| CefString::from(&s).to_string();
            let page = browser.main_frame().map(|f| text(f.url())).unwrap_or_default();
            let kind = *request.resource_type().as_ref();
            let url = text(request.url());
            if !blocks(&url, &self.source, &page, kind, &text(request.method())) {
                return go;
            }
            count(browser.identifier(), &url);
            ReturnValue::from(cef::sys::cef_return_value_t::RV_CANCEL)
        }
    }
}

/// The filter for one request a page makes. `source` is the origin that
/// asked for it.
pub(crate) fn filter(source: String) -> ResourceRequestHandler {
    FilterBuilder::new(source)
}

fn count(browser: i32, url: &str) {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    counts().entry(browser).or_default().insert(hasher.finish());
}

/// How many ads and trackers were blocked on the page a browser is showing.
pub(crate) fn blocked(browser: i32) -> u32 {
    counts().get(&browser).map_or(0, |seen| seen.len() as u32)
}

/// The browser is going to a new page, or closed.
pub(crate) fn reset(browser: i32) {
    counts().remove(&browser);
}

// ---------------------------------------------------------------- hiding

/// Hides the page's ad boxes. Call as a page or frame starts loading.
pub(crate) fn hide_ads(browser: &Browser, frame: &Frame) {
    let text = |s: CefStringUserfree| CefString::from(&s).to_string();
    let url = text(frame.url());
    let page = browser.main_frame().map(|f| text(f.url())).unwrap_or_default();
    if !url.starts_with("http") || !blocks_on(&page) {
        return;
    }
    let Some(engine) = read(|s| s.engine.clone()) else { return };
    let selectors: BTreeSet<String> = engine.url_cosmetic_resources(&url).hide_selectors.into_iter().collect();
    if !selectors.is_empty() {
        frame.execute_java_script(Some(&hide_script(&selectors).as_str().into()), None, 0);
    }
}

/// A constructed style sheet works on pages whose security policy refuses
/// added `<style>` elements. One rule per selector, so one that Chromium
/// doesn't know can't take the others with it.
fn hide_script(selectors: &BTreeSet<String>) -> String {
    let list = serde_json::to_string(selectors).unwrap_or_else(|_| "[]".into());
    format!(
        "(()=>{{const s=new CSSStyleSheet();for(const q of {list})try{{s.insertRule(q+'{{display:none!important}}')}}catch{{}}\
         document.adoptedStyleSheets=[...document.adoptedStyleSheets,s]}})()"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        build(["||ads.test^\n/banner/*$image\n@@||ads.test/needed.js$script\n||tracker.test^$third-party\nshop.test##.promo\n".into()])
    }

    #[test]
    fn blocks_ads_and_keeps_exceptions() {
        let e = engine();
        let page = "https://news.test/story";
        assert!(matches(&e, "https://ads.test/a.js", page, "script", "GET"));
        assert!(matches(&e, "https://cdn.ads.test/a.js", page, "script", "GET"));
        assert!(!matches(&e, "https://ads.test/needed.js", page, "script", "GET"));
        assert!(!matches(&e, "https://news.test/app.js", page, "script", "GET"));
        assert!(!matches(&e, "https://notads.test/a.js", page, "script", "GET"));
        // Only pictures, by the rule's own option.
        assert!(matches(&e, "https://news.test/banner/1.png", page, "image", "GET"));
        assert!(!matches(&e, "https://news.test/banner/1.js", page, "script", "GET"));
        // A site's own requests to itself aren't third-party.
        assert!(matches(&e, "https://tracker.test/t", page, "xmlhttprequest", "POST"));
        assert!(!matches(&e, "https://tracker.test/t", "https://tracker.test/", "xmlhttprequest", "POST"));
    }

    #[test]
    fn never_blocks_the_page_itself() {
        assert_eq!(kind_name(Kind::RT_MAIN_FRAME), None);
        assert_eq!(kind_name(Kind::RT_NAVIGATION_PRELOAD_MAIN_FRAME), None);
        assert_eq!(kind_name(Kind::RT_SUB_FRAME), Some("sub_frame"));
        assert!(!matches(&engine(), "not a url", "https://news.test/", "script", "GET"));
    }

    #[test]
    fn hides_only_on_the_named_site_and_quotes_selectors() {
        let e = engine();
        let on = |url: &str| e.url_cosmetic_resources(url).hide_selectors.contains(".promo");
        assert!(on("https://shop.test/") && !on("https://news.test/"));
        let script = hide_script(&BTreeSet::from([r#"a[title="x"]"#.to_string()]));
        assert!(script.contains(r#"["a[title=\"x\"]"]"#), "{script}");
    }

    #[test]
    fn counts_each_address_once_per_page() {
        // Ids no real page uses, as the counts are shared.
        for url in ["https://ads.test/a.js", "https://ads.test/a.js", "https://ads.test/b.js"] {
            count(-7, url);
        }
        count(-8, "https://ads.test/a.js");
        assert_eq!((blocked(-7), blocked(-8)), (2, 1));
        reset(-7);
        assert_eq!((blocked(-7), blocked(-8)), (0, 1));
    }

    #[test]
    fn refuses_things_that_are_not_lists() {
        assert!(!is_filter_list("<!doctype html><title>Sign in</title>"));
        assert!(!is_filter_list("[Adblock Plus 2.0]\n"));
        assert!(is_filter_list(&format!("[Adblock Plus 2.0]\n{}", "||ads.test^\n".repeat(1000))));
    }
}
