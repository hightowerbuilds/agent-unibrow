//! Agent tools over history, focus sites and watches. History and focus are
//! read-only: the user decides what's in focus.

use crate::{Browsing, HistoryQuery, MAX_WATCHES, NewWatch, Watch};
use futures::future::BoxFuture;
use router::{Effect, Tool, ToolOutput, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn tools(store: Arc<Browsing>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(History(store.clone())),
        Arc::new(FocusSites(store.clone())),
        Arc::new(Watches(store.clone())),
        Arc::new(SiteMapTool(store)),
    ]
}

/// What the agent knows about a focus site (roadmap 8.1).
pub(crate) struct SiteMapTool(Arc<Browsing>);

/// The site map as text for the model.
pub(crate) fn describe_site_map(map: &crate::sitemap::SiteMap) -> String {
    let visits: usize = map.pages.iter().map(|p| p.visits).sum();
    if map.pages.is_empty() && map.playbooks.is_empty() {
        return format!(
            "Nothing known about {} yet. Its map builds up from visits and from your actions while it's a focus site.",
            map.site
        );
    }
    let mut out = format!("Site map for {} (from {visits} visits and {} recorded actions).\n", map.site, map.actions);
    if !map.playbooks.is_empty() {
        out.push_str("\nPlaybooks (replay with playbook_run; they check every page and stop if anything differs):\n");
        for p in &map.playbooks {
            let params = if p.params.is_empty() { "no parameters".to_string() } else { format!("parameters: {}", p.params.join(", ")) };
            let record = if p.runs == 0 { "never run".to_string() } else { format!("ran {} times, {} finished", p.runs, p.successes) };
            out.push_str(&format!(
                "- \"{}\" (version {}; {params}; {} steps; {record}): {}\n",
                p.name,
                p.version,
                p.steps.len(),
                p.description
            ));
            if let Some(e) = &p.last_error {
                out.push_str(&format!("  Last run stopped: {e}\n"));
            }
        }
    }
    out.push_str("\nPages (URL pattern, kind, title):\n");
    for p in map.pages.iter().take(25) {
        let title = if p.title.is_empty() { String::new() } else { format!(" — “{}”", p.title.chars().take(70).collect::<String>()) };
        let visits = if p.visits == 0 { String::new() } else { format!(", {} visits", p.visits) };
        out.push_str(&format!("- {} ({}{visits}){title}\n", p.pattern, p.kind));
        if !p.elements.is_empty() {
            let used: Vec<String> = p.elements.iter().map(|(l, n)| format!("{l} ×{n}")).collect();
            out.push_str(&format!("  used here: {}\n", used.join(", ")));
        }
    }
    if !map.paths.is_empty() {
        out.push_str("\nPaths the agent has taken:\n");
        for (from, how, to, n) in map.paths.iter().take(15) {
            out.push_str(&format!("- {from} → {to} by {how} (×{n})\n"));
        }
    }
    out
}

impl Tool for SiteMapTool {
    fn name(&self) -> &'static str {
        "site_map"
    }
    fn description(&self) -> &'static str {
        "What the app knows about a focus site: its kinds of pages (as URL patterns: search, product, cart, \
         checkout, sign-in…), the buttons and fields used on each, the paths between pages, and saved playbooks \
         (routes you can replay with playbook_run). Check it before working on a focus site: a playbook that fits \
         is faster and more reliable than working it out again."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"site": {"type": "string", "description": "e.g. sweetwater.com"}},
            "required": ["site"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("{} and subdomains · up to 1,000 recent visits, all dates. Share page patterns, titles, counts, actions and playbooks.", input["site"].as_str().unwrap_or("a site"))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let store = self.0.clone();
        Box::pin(async move {
            let site = input["site"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("Invalid input: `site` is required")?;
            let site = crate::site_of(site).or_else(|| crate::site_of(&format!("https://{site}"))).unwrap_or_else(|| site.to_string());
            if site.is_empty() {
                return Err("Invalid input: expected a nonempty site".into());
            }
            let map = store.site_map(&site);
            let summary = format!("{}: {} pages, {} playbooks", map.site, map.pages.len(), map.playbooks.len());
            Ok(ToolOutput::text(describe_site_map(&map), summary))
        })
    }
}

pub struct Watches(Arc<Browsing>);

fn watch_line(w: &Watch) -> String {
    let what = match (w.kind.as_str(), &w.selector, &w.needle) {
        ("order", Some(id), _) => format!("status of order {id}"),
        ("price", Some(sel), _) => format!("price at `{sel}`"),
        ("price", None, _) => "the price".to_string(),
        ("stock", ..) => "whether it is in stock".to_string(),
        (_, _, Some(n)) => format!("whether “{n}” is on the page"),
        (_, Some(sel), None) => format!("the text at `{sel}`"),
        _ => "the page".to_string(),
    };
    let mut line = format!(
        "- #{} {} — {what}, tells the user when it {}; checked every {} min\n  {}",
        w.id, w.label, w.when, w.every_min, w.url
    );
    match (&w.last_value, &w.last_success) {
        (Some(v), Some(at)) => line.push_str(&format!("\n  Last seen: {v} ({})", at.format("%b %-d %-I:%M %p"))),
        _ => line.push_str("\n  Not checked yet."),
    }
    line.push_str(&format!("\n  {}", w.schedule()));
    if let Some(e) = &w.last_error {
        line.push_str(&format!("\n  Last check failed: {e}"));
    }
    line
}

impl Tool for Watches {
    fn name(&self) -> &'static str {
        "browser_watch"
    }
    fn description(&self) -> &'static str {
        "Watch a page and tell the user when something changes: \"tell me when this price drops\", \"let me \
         know when it's back in stock\", \"has my order shipped?\". The app re-checks the page in the background \
         on a schedule and notifies the user (desktop notification and a note in chat), even when you're not \
         running. action=add needs url, label and kind: kind=price reads the page's price (or the price inside \
         `selector`); kind=text tracks whether `text` is on the page (when=appears or disappears), or the text \
         inside `selector` (when=changes). action=list shows watches with their last value; action=remove \
         takes id. Use pause or resume with id. Check retries immediately and resumes a paused watch."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["add", "list", "remove", "check", "pause", "resume"]},
                "url": {"type": "string"},
                "label": {"type": "string", "description": "A short name the user will recognize, e.g. \"TUSQ nut on Sweetwater\"."},
                "kind": {"type": "string", "enum": ["price", "text"]},
                "selector": {"type": "string", "description": "CSS selector for the part of the page to watch (optional)."},
                "text": {"type": "string", "description": "For kind=text: the words to look for, e.g. \"In stock\" or \"Shipped\"."},
                "when": {"type": "string", "enum": ["changes", "drops", "rises", "appears", "disappears"], "description": "Default: drops for price, appears for text, changes with a selector."},
                "every_minutes": {"type": "integer", "minimum": 15, "maximum": 10080, "description": "How often to check. Default 60."},
                "id": {"type": "integer"}
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        match input["action"].as_str().unwrap_or("") {
            "add" => format!("Watch {}", input["label"].as_str().or(input["url"].as_str()).unwrap_or("a page")),
            "remove" => format!("Remove watch #{}", input["id"]),
            "pause" => format!("Pause watch #{}", input["id"]),
            "resume" | "check" => format!("Re-check watch #{}", input["id"]),
            _ => "List watches".into(),
        }
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let store = self.0.clone();
        Box::pin(async move {
            for key in input.as_object().into_iter().flat_map(|o| o.keys()) {
                if !["action", "url", "label", "kind", "selector", "text", "when", "every_minutes", "id"].contains(&key.as_str()) {
                    return Err(format!("Invalid input: unknown field `{key}`"));
                }
            }
            let text = |k: &str| input[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
            match input["action"].as_str().unwrap_or("") {
                "list" => {
                    let all = store.watches();
                    if all.is_empty() {
                        return Ok(ToolOutput::text("No watches.", "0 watches"));
                    }
                    let lines: Vec<String> = all.iter().map(watch_line).collect();
                    Ok(ToolOutput::text(lines.join("\n"), format!("{} watches", all.len())))
                }
                "remove" => {
                    let id = input["id"].as_i64().ok_or("Invalid input: `id` is required")?;
                    if store.remove_watch(id) {
                        Ok(ToolOutput::text(format!("Removed watch #{id}."), format!("removed #{id}")))
                    } else {
                        Err(format!("There's no watch #{id}."))
                    }
                }
                "pause" => {
                    let id = input["id"].as_i64().ok_or("Invalid watch ID")?;
                    if !store.pause_watch(id, true) {
                        return Err("No such watch".into());
                    }
                    Ok(ToolOutput::text(format!("Paused watch #{id}."), "Watch paused"))
                }
                "resume" | "check" => {
                    let id = input["id"].as_i64().ok_or("Invalid input: `id` is required")?;
                    if !store.watches().iter().any(|w| w.id == id) {
                        return Err(format!("There's no watch #{id}."));
                    }
                    store.check_watch_soon(id);
                    Ok(ToolOutput::text(
                        format!("Watch #{id} will re-check within a minute; the user is told if it changed."),
                        format!("re-check #{id}"),
                    ))
                }
                "add" => {
                    let url = text("url").ok_or("Invalid input: `url` is required")?;
                    if !url.starts_with("https://") && !url.starts_with("http://") {
                        return Err("Invalid input: `url` must start with https:// or http://".into());
                    }
                    let label = text("label").ok_or("Invalid input: `label` is required")?;
                    let kind = text("kind").ok_or("Invalid input: `kind` is required (price or text)")?;
                    let selector = text("selector");
                    let needle = text("text");
                    let default_when = match (kind.as_str(), &needle) {
                        ("price", _) => "drops",
                        (_, Some(_)) => "appears",
                        _ => "changes",
                    };
                    let when = text("when").unwrap_or_else(|| default_when.into());
                    let ok = match kind.as_str() {
                        "price" => ["changes", "drops", "rises"].contains(&when.as_str()),
                        "text" if needle.is_some() => ["appears", "disappears", "changes"].contains(&when.as_str()),
                        "text" if selector.is_some() => when == "changes",
                        "text" => return Err("Invalid input: a text watch needs `text` to look for or a `selector`".into()),
                        _ => return Err("Invalid input: `kind` must be price or text".into()),
                    };
                    if !ok {
                        return Err(format!("Invalid input: when={when} doesn't fit a {kind} watch"));
                    }
                    let every_min = input["every_minutes"].as_i64().unwrap_or(60).clamp(15, 10_080);
                    let id = store.add_watch(&NewWatch { url, label: label.clone(), kind, selector, needle, when, every_min })?;
                    let w = store.watches().into_iter().find(|w| w.id == id).ok_or("The watch wasn't saved.")?;
                    Ok(ToolOutput::text(
                        format!(
                            "Watching (#{id}, {} of {MAX_WATCHES} watches). The first check runs within a minute and \
                             records the current value; the user is told when it {}.\n{}",
                            store.watches().len(),
                            w.when,
                            watch_line(&w)
                        ),
                        format!("watching {label}"),
                    ))
                }
                _ => Err("Invalid input: `action` must be add, list, remove or check".into()),
            }
        })
    }
}

pub struct History(Arc<Browsing>);
pub(crate) struct FocusSites(Arc<Browsing>);

impl Tool for History {
    fn name(&self) -> &'static str {
        "browser_history"
    }
    fn description(&self) -> &'static str {
        "Search the pages the user has visited in the app's browser, newest first: time, title, site and URL. \
         Call this when the user refers to something they looked at, asks what they were browsing, or when \
         past visits would tell you which store, product or page they mean. Filter by text (title or URL), \
         site, and/or the last N days."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "Words to match in the title or URL."},
                "site": {"type": "string", "description": "Only this site, e.g. amazon.com (subdomains included)."},
                "since_days": {"type": "integer", "minimum": 1, "description": "Only visits in the last N days."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200, "description": "Max results, default 30."}
            },
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        let mut parts = vec!["Search browsing history".to_string()];
        if let Some(t) = input["text"].as_str() {
            parts.push(format!("for “{t}”"));
        }
        let site = input["site"].as_str().map(router::site::bare_host).filter(|s| !s.is_empty());
        parts.push(match site {
            Some(s) => format!("on {s} and subdomains"),
            None => "on all sites".into(),
        });
        let days = input["since_days"].as_u64().map(|n| format!("last {} days", n.min(3650))).unwrap_or_else(|| "all dates".into());
        let limit = input["limit"].as_u64().unwrap_or(30).clamp(1, 200);
        parts.push(format!("· {days} · up to {limit} visits. Share times, titles, sites and URLs."));
        parts.join(" ")
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let store = self.0.clone();
        Box::pin(async move {
            if !input.is_object() && !input.is_null() {
                return Err("Invalid input: expected an object".into());
            }
            for key in input.as_object().into_iter().flat_map(|o| o.keys()) {
                if !["text", "site", "since_days", "limit"].contains(&key.as_str()) {
                    return Err(format!("Invalid input: unknown field `{key}`"));
                }
            }
            if input.get("site").is_some() && input["site"].as_str().is_none_or(|s| router::site::bare_host(s).is_empty()) {
                return Err("Invalid input: expected a nonempty site".into());
            }
            let q = HistoryQuery {
                text: input["text"].as_str().map(str::to_string),
                site: input["site"].as_str().map(str::to_string),
                since_days: input["since_days"].as_u64().map(|d| d.min(3650) as u32),
                limit: input["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize,
            };
            let visits = store.history(&q);
            if visits.is_empty() {
                return Ok(ToolOutput { content: "No matching history.".into(), summary: "0 visits".into(), ..Default::default() });
            }
            let lines: Vec<String> = visits
                .iter()
                .map(|v| {
                    let title = if v.title.is_empty() { "(untitled)" } else { &v.title };
                    format!("- {} | {} | {} | {}", v.at.format("%a %b %-d %-I:%M %p"), title, v.site, v.url)
                })
                .collect();
            Ok(ToolOutput {
                summary: format!("{} visits", visits.len()),
                content: format!("{} visit(s), newest first:\n{}", visits.len(), lines.join("\n")), ..Default::default()
            })
        })
    }
}

impl Tool for FocusSites {
    fn name(&self) -> &'static str {
        "focus_sites"
    }
    fn description(&self) -> &'static str {
        "List the sites the user has put in focus: the sites they want you to concentrate on. Prefer these \
         sites when choosing where to look, shop or act, unless the user says otherwise."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, _: &Value) -> String {
        "List focus sites".into()
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        let store = self.0.clone();
        Box::pin(async move {
            let sites = store.focus_sites();
            if sites.is_empty() {
                return Ok(ToolOutput { content: "No sites are in focus.".into(), summary: "none".into(), ..Default::default() });
            }
            let lines: Vec<String> = sites
                .iter()
                .map(|f| format!("- {} ({}), added {}", f.site, f.label, f.added.format("%b %-d")))
                .collect();
            Ok(ToolOutput { summary: format!("{} sites", sites.len()), content: lines.join("\n"), ..Default::default() })
        })
    }
}
