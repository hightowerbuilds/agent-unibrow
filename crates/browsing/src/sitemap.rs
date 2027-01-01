//! Site maps (roadmap Phase 8): knowing focus sites like the
//! back of its hand.
//!
//! - **Page patterns.** URLs are grouped by shape: `/dp/B0ABC12345` and
//!   `/dp/B0XYZ98765` are both `/dp/{id}`; query values are dropped, keys
//!   kept. Each pattern gets a kind (search, product, cart, checkout,
//!   sign-in…) from its URL and title.
//! - **Actions.** Every page-changing action the agent takes on a focus site
//!   is logged: which page it was on, what it clicked or typed (by role and
//!   name, not by ref), and where it ended up. Elements that matter and the
//!   paths between pages come from this log; page visits come from history.

use crate::{Browsing, site_of, when};
use chrono::{DateTime, Local};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Query keys that only track where a visit came from.
const TRACKING_KEYS: &[&str] = &[
    "ref", "ref_", "tag", "gclid", "fbclid", "msclkid", "_encoding", "crid", "sprefix", "qid", "psc", "pd_rd_r",
    "pd_rd_w", "pd_rd_wg", "pf_rd_r", "pf_rd_p", "content-id", "dib", "dib_tag", "keywords", "sr", "th", "smid",
];
/// Actions kept in the log (oldest dropped first).
const MAX_ACTIONS: i64 = 2_000;

pub(crate) fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS site_actions (
             id INTEGER PRIMARY KEY,
             site TEXT NOT NULL,
             from_url TEXT NOT NULL,
             from_pattern TEXT NOT NULL,
             step TEXT NOT NULL,
             to_url TEXT NOT NULL,
             to_pattern TEXT NOT NULL,
             at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS site_actions_site ON site_actions(site, id);
",
    )
}

/// The shape of a URL's path and query, values dropped:
/// `https://www.amazon.com/Some-Nut/dp/B0ABC12345/ref=sr_1_1?k=nut&crid=X`
/// → `/{slug}/dp/{id}?k`.
pub fn url_pattern(url: &str) -> String {
    let Ok(u) = url::Url::parse(url) else { return url.to_string() };
    let mut out = String::new();
    for seg in u.path_segments().into_iter().flatten().filter(|s| !s.is_empty()) {
        // Amazon-style `ref=…` path segments are tracking, not pages.
        if seg.starts_with("ref=") {
            continue;
        }
        out.push('/');
        out.push_str(&segment_pattern(seg));
    }
    if out.is_empty() {
        out.push('/');
    }
    let mut keys: Vec<String> = u
        .query_pairs()
        .map(|(k, _)| k.to_ascii_lowercase())
        .filter(|k| !TRACKING_KEYS.contains(&k.as_str()) && !k.starts_with("utm_"))
        .collect();
    keys.sort();
    keys.dedup();
    if !keys.is_empty() {
        out.push('?');
        out.push_str(&keys.join("&"));
    }
    out
}

fn segment_pattern(seg: &str) -> String {
    let digits = seg.chars().filter(char::is_ascii_digit).count();
    let letters = seg.chars().filter(|c| c.is_alphabetic()).count();
    if digits > 0 && letters == 0 && seg.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '_' | '.')) {
        return "{n}".into();
    }
    // Product and order ids: long, mixed letters and digits, no word breaks.
    if seg.len() >= 6 && digits >= 2 && letters > 0 && !seg.contains('-') {
        return "{id}".into();
    }
    if seg.len() >= 8 && digits >= 3 {
        return "{id}".into();
    }
    // Readable slugs ("Graph-Tech-TUSQ-XL-Jazz-Bass-Nut").
    if seg.matches('-').count() >= 3 || seg.len() > 40 {
        return "{slug}".into();
    }
    seg.to_ascii_lowercase()
}

/// What kind of page a pattern is, from its URL and title.
pub fn page_kind(pattern: &str, title: &str) -> &'static str {
    let p = pattern.to_ascii_lowercase();
    let t = title.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| p.contains(w));
    if has(&["checkout", "/payment", "/buy/"]) || t.contains("checkout") {
        "checkout"
    } else if has(&["/cart", "/basket", "/bag"]) || t.contains("shopping cart") || t.starts_with("cart") {
        "cart"
    } else if has(&["signin", "sign-in", "/login", "/ap/", "/auth"]) || t.contains("sign in") || t.contains("log in") {
        "sign-in"
    } else if has(&["/order", "/purchases", "your-orders"]) || t.contains("your orders") || t.contains("order history") {
        "orders"
    } else if has(&["/account", "/profile", "/settings"]) {
        "account"
    } else if has(&["?q", "&q", "?k", "&k", "search", "query", "/s?", "/s/"]) || t.contains("search") || t.contains("results") {
        "search"
    } else if has(&["/dp/", "/product", "/item", "/p/", "/gp/product", "/listing"]) {
        "product"
    } else if p == "/" {
        "home"
    } else {
        "page"
    }
}

/// One element the agent acted on, as it would find it again: by role and
/// accessible name (`button "Add to cart"`), the nth of that kind on the page.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Target {
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub nth: usize,
}

impl Target {
    pub fn label(&self) -> String {
        if self.name.is_empty() { self.role.clone() } else { format!("{} \"{}\"", self.role, self.name) }
    }
}

/// One recorded step.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Step {
    /// `open`, `click`, `type`, `press`, `select`, `fill`, `back`.
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    /// Typed text, chosen option, keys, or the address for `open`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// For `type`: press Enter afterwards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub submit: bool,
    /// For `fill`: each field and its value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<(Target, String)>,
    /// The page pattern the step starts on, and the one it led to.
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
}

impl Step {
    pub fn describe(&self) -> String {
        let target = match &self.target {
            Some(t) => t.label(),
            None => String::new(),
        };
        match self.action.as_str() {
            "open" => format!("open {}", self.value.as_deref().unwrap_or("")),
            "type" => format!(
                "type “{}” into {target}{}",
                self.value.as_deref().unwrap_or(""),
                if self.submit { " and press Enter" } else { "" }
            ),
            "select" => format!("choose “{}” in {target}", self.value.as_deref().unwrap_or("")),
            "press" => format!("press {}{}", self.value.as_deref().unwrap_or(""), if target.is_empty() { String::new() } else { format!(" in {target}") }),
            "fill" => format!(
                "fill {}",
                self.fields.iter().map(|(t, v)| format!("{} = “{v}”", t.label())).collect::<Vec<_>>().join(", ")
            ),
            "back" => "go back".into(),
            other => format!("{other} {target}"),
        }
    }

}

#[derive(Clone, Debug)]
pub struct RecordedAction {
    pub id: i64,
    pub site: String,
    pub from_url: String,
    pub step: Step,
    pub to_url: String,
    pub at: DateTime<Local>,
}

/// A page pattern on a site and what's known about it.
#[derive(Clone, Debug)]
pub struct MapPage {
    pub pattern: String,
    pub kind: &'static str,
    pub title: String,
    pub visits: usize,
    /// Elements the agent used here, most used first: (label, uses).
    pub elements: Vec<(String, usize)>,
}

#[derive(Clone, Debug)]
pub struct SiteMap {
    pub site: String,
    pub pages: Vec<MapPage>,
    /// (from pattern, how, to pattern, count), most common first.
    pub paths: Vec<(String, String, String, usize)>,
    pub actions: usize,
}

impl Browsing {
    /// Logs a page-changing action, if it happened on a focus site.
    pub fn record_action(&self, from_url: &str, step: &Step, to_url: &str) {
        let Some(site) = site_of(from_url).or_else(|| site_of(to_url)) else { return };
        if !self.is_focused(&site) {
            return;
        }
        let mut step = step.clone();
        step.from = url_pattern(from_url);
        step.to = url_pattern(to_url);
        let Ok(json) = serde_json::to_string(&step) else { return };
        let c = self.conn();
        let _ = c.execute(
            "INSERT INTO site_actions (site, from_url, from_pattern, step, to_url, to_pattern, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![site, from_url, step.from, json, to_url, step.to, Local::now().timestamp()],
        );
        let _ = c.execute(
            "DELETE FROM site_actions WHERE id <= (SELECT MAX(id) FROM site_actions) - ?1",
            params![MAX_ACTIONS],
        );
    }

    /// Recorded actions on `site`, oldest first (the last `limit`).
    pub fn site_actions(&self, site: &str, limit: usize) -> Vec<RecordedAction> {
        let c = self.conn();
        let Ok(mut stmt) = c.prepare_cached(
            "SELECT id, site, from_url, step, to_url, at FROM site_actions WHERE site = ?1 ORDER BY id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let mut out: Vec<RecordedAction> = stmt
            .query_map(params![site, limit as i64], |r| {
                let step: String = r.get(3)?;
                Ok(RecordedAction {
                    id: r.get(0)?,
                    site: r.get(1)?,
                    from_url: r.get(2)?,
                    step: serde_json::from_str(&step).unwrap_or_default(),
                    to_url: r.get(4)?,
                    at: when(r.get(5)?),
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        out.reverse();
        out
    }

    /// Everything known about a site (8.1).
    pub fn site_map(&self, site: &str) -> SiteMap {
        let site = router::site::bare_host(site);
        // Pages from history (the user's visits and the agent's).
        let visits = self.history(&crate::HistoryQuery { site: Some(site.clone()), limit: 2_000, ..Default::default() });
        let mut pages: BTreeMap<String, MapPage> = BTreeMap::new();
        for v in &visits {
            let pattern = url_pattern(&v.url);
            let page = pages.entry(pattern.clone()).or_insert_with(|| MapPage {
                kind: page_kind(&pattern, &v.title),
                pattern,
                title: v.title.clone(),
                visits: 0,
                elements: Vec::new(),
            });
            page.visits += 1;
            if page.title.is_empty() {
                page.title = v.title.clone();
            }
        }
        // Elements and paths from the agent's actions.
        let actions = self.site_actions(&site, MAX_ACTIONS as usize);
        let mut used: BTreeMap<(String, String), usize> = BTreeMap::new();
        let mut paths: BTreeMap<(String, String, String), usize> = BTreeMap::new();
        for a in &actions {
            let how = a.step.describe();
            if let Some(t) = &a.step.target {
                *used.entry((a.step.from.clone(), t.label())).or_default() += 1;
            }
            for (t, _) in &a.step.fields {
                *used.entry((a.step.from.clone(), t.label())).or_default() += 1;
            }
            pages.entry(a.step.from.clone()).or_insert_with(|| MapPage {
                kind: page_kind(&a.step.from, ""),
                pattern: a.step.from.clone(),
                title: String::new(),
                visits: 0,
                elements: Vec::new(),
            });
            if a.step.from != a.step.to {
                let how = if a.step.action == "type" || a.step.action == "fill" { a.step.action.clone() } else { how };
                *paths.entry((a.step.from.clone(), how, a.step.to.clone())).or_default() += 1;
            }
        }
        for ((pattern, label), n) in used {
            if let Some(p) = pages.get_mut(&pattern) {
                p.elements.push((label, n));
            }
        }
        let mut pages: Vec<MapPage> = pages.into_values().collect();
        for p in pages.iter_mut() {
            p.elements.sort_by_key(|e| std::cmp::Reverse(e.1));
            p.elements.truncate(8);
        }
        pages.sort_by_key(|p| std::cmp::Reverse(p.visits + p.elements.len()));
        let mut paths: Vec<(String, String, String, usize)> =
            paths.into_iter().map(|((f, h, t), n)| (f, h, t, n)).collect();
        paths.sort_by_key(|p| std::cmp::Reverse(p.3));
        SiteMap { site, pages, paths, actions: actions.len() }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_group_urls() {
        assert_eq!(
            url_pattern("https://www.amazon.com/Graph-Tech-TUSQ-XL-Nut/dp/B0ABC12345/ref=sr_1_1?k=nut&crid=X&qid=1"),
            "/{slug}/dp/{id}?k"
        );
        assert_eq!(url_pattern("https://www.amazon.com/dp/B0XYZ98765"), "/dp/{id}");
        assert_eq!(url_pattern("https://shop.example/orders/1234"), "/orders/{n}");
        assert_eq!(url_pattern("https://duckduckgo.com/?q=bass&ia=web"), "/?ia&q");
        assert_eq!(url_pattern("https://shop.example/"), "/");
        assert_eq!(url_pattern("https://shop.example/cart?utm_source=x"), "/cart");
    }

    #[test]
    fn kinds() {
        assert_eq!(page_kind("/s?k", "Amazon.com : nut"), "search");
        assert_eq!(page_kind("/{slug}/dp/{id}", "Graph Tech nut"), "product");
        assert_eq!(page_kind("/gp/cart/view.html", ""), "cart");
        assert_eq!(page_kind("/checkout", ""), "checkout");
        assert_eq!(page_kind("/ap/signin", ""), "sign-in");
        assert_eq!(page_kind("/", "Home"), "home");
    }

    fn step(action: &str, role: &str, name: &str, value: Option<&str>) -> Step {
        Step {
            action: action.into(),
            target: (!role.is_empty()).then(|| Target { role: role.into(), name: name.into(), ..Default::default() }),
            value: value.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn actions_are_recorded_on_focus_sites_only() {
        let b = Browsing::in_memory();
        let search = step("type", "searchbox", "Search", Some("TUSQ nut"));
        b.record_action("https://shop.example/", &search, "https://shop.example/");
        assert!(b.site_actions("shop.example", 10).is_empty(), "not a focus site yet");

        b.add_focus("shop.example", "Shop");
        b.record_action("https://shop.example/", &search, "https://shop.example/");
        b.record_action("https://shop.example/", &step("press", "", "", Some("Enter")), "https://shop.example/search?q=TUSQ+nut");
        b.record_action(
            "https://shop.example/search?q=TUSQ+nut",
            &step("click", "link", "TUSQ nut XL", None),
            "https://shop.example/item/AB12345",
        );
        assert_eq!(b.site_actions("shop.example", 10).len(), 3);

        let map = b.site_map("shop.example");
        assert!(map.paths.iter().any(|(f, _, t, _)| f == "/search?q" && t == "/item/{id}"));
        assert!(map.pages.iter().any(|p| p.pattern == "/search?q" && p.kind == "search"));
    }
}
