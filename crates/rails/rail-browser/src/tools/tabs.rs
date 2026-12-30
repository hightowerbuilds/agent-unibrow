//! `browser_tabs`: list, open, show, pick and close tabs, and show 2 to 5
//! side by side (split view). `browser_view_tabs`: look at several tabs at
//! once (a screenshot and the text of each) without switching to them.
//!
//! The browser tools act on the agent's tab. That's normally the active
//! tab, the one the user sees, but the agent can open its own tab in the
//! background (or pick an existing one) and work there while the user
//! keeps browsing theirs (roadmap 3.1). Popup windows a page opened with
//! `window.open` (sign-in popups, 3.2) show up as tabs marked with the tab
//! that opened them.

use super::{Browser, arg_str, check_keys};
use crate::bridge::{MAX_FRAME_NAME, MAX_SPLIT, PageState, PaneSource, SplitLayout, SplitPane, TabInfo, TabOp};
use futures::future::BoxFuture;
use router::{Effect, Tool, ToolImage, ToolOutput, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub struct Tabs(pub(super) Arc<Browser>);
pub(crate) struct ViewTabs(pub(super) Arc<Browser>);

/// What the list's marks mean, said once above it.
const LEGEND: &str = "Tabs (→ = the tab the user is looking at, ★ = the tab your browser tools act on):";

pub(super) fn tab_list(tabs: &[TabInfo]) -> String {
    tabs.iter()
        .map(|t| {
            let title = if t.title.is_empty() { "(untitled)" } else { &t.title };
            let popup = t.opener.map(|o| format!(" (popup window opened by tab {o})")).unwrap_or_default();
            let split = t.pane.map(|(layout, index)| {
                format!(" (on screen in split view, {} pane {})", layout.name(), index + 1)
            }).unwrap_or_default();
            let frame = t.frame.as_ref().map(|(number, name)| {
                if name.is_empty() { format!(" (Frame {number})") } else { format!(" (Frame {number} · {name:?})") }
            }).unwrap_or_default();
            let mute = if t.muted { " (muted)" } else { "" };
            let media = if t.playing { " (media playing)" } else { "" };
            format!(
                "{}{} tab {}: {title} — {}{popup}{frame}{split}{mute}{media}",
                if t.active { "→" } else { " " },
                if t.agent { "★" } else { " " },
                t.id,
                t.url
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Tool for Tabs {
    fn name(&self) -> &'static str {
        "browser_tabs"
    }
    fn description(&self) -> &'static str {
        "List, open, switch to, or close tabs in the app's browser. The other browser tools act on your tab \
         (★ in the list): normally the active tab, the one the user sees. To work without taking over the \
         user's screen, open a tab with background: true, or pick an existing tab with action use: the user \
         keeps browsing their own tab while you read, click and type in yours, and screenshots still work. \
         switch shows a tab to the user and makes the active tab yours again. split arranges 2 to 5 pages in one call. \
         Supply ordered panes with a url or tab id each. Set muted:true on each silent pane. The first is \
         focused and becomes yours. Use list to check positions, mute and playback, browser_view_tabs to \
         inspect the pages, unsplit to return to one. Open a new tab to look \
         something up without losing the current page. Popup windows a page opens (sign-in popups) are tabs \
         too, marked with the tab that opened them; they close themselves when done. \
         To name a frame, list tabs and use rename_frame with a member tab id and name. This preserves focus. For split preserve the requested pane order. Use columns or rows for 2–5 pages. For 3–5, grid fills two rows, left or right stacks the smaller panes beside a large one (large pane second for right), and top puts the first above the rest. For quiet live news, put muted:true on each stream from the start, including any new tabs used to find live videos. Verify the channel and live status. Check browser_tabs list after loading. If playback was requested and a player is paused, use action use on its tab and the ordinary browser tools to press Play without changing the focused pane. Recheck playback and report any stream still waiting for the user. A muted tab alone doesn't prove the stream is playing."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "new", "switch", "use", "close", "split", "unsplit", "rename_frame"],
                           "description": "use: work in a tab without showing it to the user. split: provide panes or tabs, plus an optional layout."},
                "url": {"type": "string", "description": "For new: what to open (default: blank)."},
                "background": {"type": "boolean", "description": "For new: open it as your own tab in the background, leaving the user on theirs."},
                "muted": {"type": "boolean", "description": "For new: mute this tab before loading the URL."},
                "layout": {"type":"string", "enum":["columns","rows","left","right","grid","top"],
                    "description":"For 2–5 panes use columns or rows. For 3–5 also use grid (top row first), left, right (second pane large) or top. Omit for the saved layout."},
                "panes": {"type":"array","minItems":2,"maxItems":MAX_SPLIT,
                    "description":"For split: one entry per position. Give exactly one of url (new tab) or tab (existing id) in each.",
                    "items":{"type":"object","additionalProperties":false,"properties":{
                        "url":{"type":"string","description":"HTTP(S) URL to open."},
                        "tab":{"type":"integer","description":"An open tab id."},
                        "muted":{"type":"boolean","description":"Mute this tab before loading. Omit to preserve existing audio settings. Does not start playback."}
                    }}},
                "tab": {"type": "integer", "description": "For switch/use/close/rename_frame: tab id from list."},
                "name": {"type":"string","maxLength":MAX_FRAME_NAME,"description":"For rename_frame. Empty resets the numbered label."},
                "tabs": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": MAX_SPLIT,
                         "description": "For split with existing tabs only: ordered tab ids instead of panes."}
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        let background = input["background"].as_bool().unwrap_or(false);
        match input["action"].as_str().unwrap_or("list") {
            "new" if background => format!("Open a background tab: {}", input["url"].as_str().unwrap_or("home")),
            "new" => format!("Open a tab: {}", input["url"].as_str().unwrap_or("home")),
            "switch" => format!("Switch to tab {}", input["tab"]),
            "use" => format!("Work in tab {} in the background", input["tab"]),
            "close" => format!("Close tab {}", input["tab"]),
            "rename_frame" => format!("Rename frame containing tab {} to {}", input["tab"], input["name"]),
            "split" => format!("Split view ({}) {}", input["layout"].as_str().unwrap_or("saved layout"),
                input.get("panes").unwrap_or(&input["tabs"])),
            "unsplit" => "Show one tab again".into(),
            _ => "List tabs".into(),
        }
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            let action = arg_str(&input, "action")?.to_string();
            match action.as_str() {
                "rename_frame" => check_keys(&input, &["action", "tab", "name"])?,
                "new" => check_keys(&input, &["action", "url", "background", "muted"])?,
                "split" => check_keys(&input, &["action", "layout", "tabs", "panes"])?,
                "list" | "unsplit" => check_keys(&input, &["action"])?,
                _ => check_keys(&input, &["action", "tab"])?,
            }
            let tab = || input["tab"].as_u64().map(|t| t as u32).ok_or("Invalid input: `tab` is required".to_string());
            let background = input["background"].as_bool().unwrap_or(false);
            let op = match action.as_str() {
                "list" => TabOp::List,
                "rename_frame" => rename_request(&input)?,
                "new" => TabOp::New { url: input["url"].as_str().map(str::to_string), background, muted: mute_requested(&input)? },
                "switch" => TabOp::Switch { id: tab()? },
                "use" => TabOp::Use { id: tab()? },
                "close" => TabOp::Close { id: tab()? },
                "split" => split_request(&input)?,
                "unsplit" => TabOp::Unsplit,
                other => return Err(format!("Unknown action `{other}`")),
            };
            let tabs = b.bridge.tabs(op).await?;
            let list = tab_list(&tabs);
            if action == "rename_frame" {
                return Ok(ToolOutput::text(format!("{LEGEND}\n{list}"), "Frame name updated"));
            }
            if action == "list" || action == "close" {
                return Ok(ToolOutput::text(format!("{LEGEND}\n{list}"), format!("{} tabs", tabs.len())));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
            let what = match (action.as_str(), background) {
                ("new", true) | ("use", _) => format!(
                    "You're now working in a background tab; the user stays on theirs. The other browser tools act \
                     on it until you switch tabs.\n{LEGEND}\n{list}"
                ),
                ("split", _) => format!(
                    "Split arranged. Your browser tools act on the focused pane (→); \
                     browser_view_tabs shows all panes. Muting does not confirm playback. Check list again after loading.\n{LEGEND}\n{list}"
                ),
                _ => format!("{LEGEND}\n{list}"),
            };
            b.after_action(what, format!("{action} tab")).await
        })
    }
}

fn rename_request(input: &Value) -> Result<TabOp, String> {
    let id = input["tab"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("Provide a member tab id from list.")?;
    let name = input["name"].as_str().ok_or("Provide the new frame name.")?;
    if name.chars().any(char::is_control) || name.chars().count() > MAX_FRAME_NAME {
        return Err(format!("Use a single line of up to {MAX_FRAME_NAME} characters."));
    }
    Ok(TabOp::RenameFrame { id, name: name.trim().to_owned() })
}

fn mute_requested(input: &Value) -> Result<bool, String> {
    match input.get("muted") {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err("Invalid input: muted must be a boolean".into()),
    }
}

fn split_request(input: &Value) -> Result<TabOp, String> {
    let panes: Vec<SplitPane> = match (input.get("tabs"), input.get("panes")) {
        (Some(Value::Array(tabs)), None) => {
            let ids = tab_ids(&input["tabs"], 2)?;
            if ids.len() != tabs.len() {
                return Err("Choose distinct tabs for each pane.".into());
            }
            ids.into_iter().map(|id| SplitPane { source: PaneSource::Tab(id), muted: false }).collect()
        }
        (None, Some(Value::Array(items))) if (2..=MAX_SPLIT).contains(&items.len()) => {
            let mut panes = Vec::new();
            for item in items {
                check_keys(item, &["tab", "url", "muted"])?;
                let source = match (item.get("tab"), item.get("url")) {
                    (Some(tab), None) => {
                        let id = tab.as_u64().and_then(|i| u32::try_from(i).ok()).ok_or("Invalid tab id.")?;
                        if panes.iter().any(|p: &SplitPane| p.source == PaneSource::Tab(id)) {
                            return Err("Choose distinct tabs for each pane.".into());
                        }
                        PaneSource::Tab(id)
                    }
                    (None, Some(Value::String(raw))) => {
                        let url = url::Url::parse(raw.trim()).map_err(|_| "Expected an HTTP(S) URL.")?;
                        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
                            return Err("Use an HTTP(S) URL without credentials.".into());
                        }
                        PaneSource::Url(url.into())
                    }
                    _ => return Err("Give exactly one url or tab per pane.".into()),
                };
                panes.push(SplitPane { source, muted: mute_requested(item)? });
            }
            panes
        }
        _ => return Err("For split, provide either panes or tabs with 2 to 5 entries.".into()),
    };
    let choices = SplitLayout::choices(panes.len());
    let layout = match input.get("layout") {
        None => None,
        Some(name) => Some(choices.iter().map(|(l, _)| *l).find(|l| name == l.name()).ok_or_else(|| {
            let valid = choices.iter().map(|(l, _)| l.name()).collect::<Vec<_>>().join(", ");
            format!("For {} panes choose {valid}.", panes.len())
        })?),
    };
    Ok(TabOp::Split { panes, layout })
}

/// The `tabs` input: `min` to [`MAX_SPLIT`] different tab ids.
fn tab_ids(v: &Value, min: usize) -> Result<Vec<u32>, String> {
    let list = v.as_array().ok_or("Invalid input: `tabs` must be a list of tab ids")?;
    let mut ids = Vec::new();
    for x in list {
        let id = x.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("Invalid input: `tabs` must be a list of tab ids")?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.len() < min || ids.len() > MAX_SPLIT {
        return Err(format!("Invalid input: `tabs` needs {min} to {MAX_SPLIT} different tab ids"));
    }
    Ok(ids)
}

/// The page's text as it reads (`innerText`), blank lines folded.
const TEXT_JS: &str = r#"(() => {
  const t = document.body ? document.body.innerText : '';
  return t.replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
})()"#;

/// How long to wait for a tab that was asleep (or still loading) to load.
const VIEW_LOAD_WAIT: Duration = Duration::from_secs(8);

/// Waits for tab `tb` to finish loading (up to [`VIEW_LOAD_WAIT`]).
async fn loaded_state(tb: &Browser) -> Result<PageState, String> {
    let start = std::time::Instant::now();
    loop {
        let st = tb.state().await?;
        if !st.loading || start.elapsed() > VIEW_LOAD_WAIT {
            return Ok(st);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

impl Tool for ViewTabs {
    fn name(&self) -> &'static str {
        "browser_view_tabs"
    }
    fn description(&self) -> &'static str {
        "Look at several open tabs at once without switching to them: for each tab id (1 to 5, from \
         browser_tabs), a screenshot of what it shows plus its title, address and text. Use it to compare \
         pages open side by side, or to check another tab while you work in yours. It doesn't change which tab \
         the user sees or which tab your other tools act on. Sensitive fields are masked in the screenshots."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "tabs": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "maxItems": MAX_SPLIT,
                         "description": "Tab ids from browser_tabs."},
                "text": {"type": "boolean", "description": "Include each page's text (default true)."},
                "max_chars": {"type": "integer", "minimum": 500, "maximum": 10000, "description": "Most text per tab (default 3000)."}
            },
            "required": ["tabs"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Look at tabs {}", input["tabs"])
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["tabs", "text", "max_chars"])?;
            let ids = tab_ids(&input["tabs"], 1)?;
            let with_text = input["text"].as_bool().unwrap_or(true);
            let max = input["max_chars"].as_u64().unwrap_or(3000).clamp(500, 10_000) as usize;
            let all = b.bridge.tabs(TabOp::List).await?;
            let mut parts = Vec::new();
            let mut images = Vec::new();
            let mut pictured = Vec::new();
            for id in ids {
                let Some(info) = all.iter().find(|t| t.id == id) else {
                    parts.push(format!("Tab {id}: there's no such tab."));
                    continue;
                };
                if crate::app_pages::is_app_page(&info.url) {
                    parts.push(format!("Tab {id}: the app's home page, which is the user's, not a website; not shown."));
                    continue;
                }
                let tb = Browser::new(b.bridge.for_tab(id));
                let st = match loaded_state(&tb).await {
                    Ok(st) => st,
                    Err(e) => {
                        parts.push(format!("Tab {id}: couldn't look at it: {e}"));
                        continue;
                    }
                };
                let marks = match (info.active, info.pane.is_some(), info.agent) {
                    (true, _, _) => " (the tab the user is looking at)",
                    (false, true, _) => " (on screen in split view)",
                    (false, false, true) => " (your tab, in the background)",
                    _ => " (in the background)",
                };
                let title = if st.title.is_empty() { "(untitled)" } else { st.title.as_str() };
                let mut part = format!("Tab {id}{marks}: {title} — {} ({}x{} CSS px)", st.url, st.width, st.height);
                if st.loading {
                    part.push_str("\nIt's still loading.");
                }
                let shot = json!({"format": "jpeg", "quality": 70, "captureBeyondViewport": false});
                match tb.capture_masked(shot).await {
                    Ok(data) => {
                        images.push(ToolImage { mime: "image/jpeg".into(), base64: data });
                        pictured.push(id.to_string());
                    }
                    Err(e) => part.push_str(&format!("\n(No screenshot: {e})")),
                }
                if with_text {
                    let r = tb.bridge.cdp("Runtime.evaluate", json!({"expression": TEXT_JS, "returnByValue": true, "timeout": 5000})).await;
                    let text = r.ok().and_then(|v| v["result"]["value"].as_str().map(str::to_string)).unwrap_or_default();
                    let shown: String = text.chars().take(max).collect();
                    let more = if text.chars().nth(max).is_some() { "\n[…cut; raise max_chars or use browser_read in that tab for more]" } else { "" };
                    part.push_str(&format!("\nText:\n{shown}{more}"));
                }
                super::injection::scan(&tb, None, &st.url).await;
                parts.push(part);
            }
            let mut content = parts.join("\n\n");
            if !pictured.is_empty() {
                content.push_str(&format!("\n\nScreenshots, in order: tab {}.", pictured.join(", tab ")));
            }
            content.push_str(&format!("\n{}", super::extract::UNTRUSTED));
            Ok(ToolOutput { content, summary: format!("looked at {} tabs", parts.len()), images, ..Default::default() })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_marks_user_agent_and_popup_tabs() {
        let tab = |id, active, agent, opener, split| TabInfo {
            id,
            title: format!("T{id}"),
            url: format!("http://x/{id}"),
            active,
            agent,
            opener,
            frame: None,
            pane: if split { Some((SplitLayout::Columns, usize::from(!active))) } else { None },
            muted: split && !active,
            playing: split && !active,
        };
        let got = tab_list(&[
            tab(1, true, false, None, true),
            tab(2, false, true, None, false),
            tab(3, false, false, Some(2), false),
            tab(4, false, false, None, true),
        ]);
        assert_eq!(
            got,
            "→  tab 1: T1 — http://x/1 (on screen in split view, columns pane 1)\n ★ tab 2: T2 — http://x/2\n   tab 3: T3 — http://x/3 (popup window opened by tab 2)\n   tab 4: T4 — http://x/4 (on screen in split view, columns pane 2) (muted) (media playing)"
        );
    }

    #[test]
    fn frame_names_are_listed_for_background_tabs_and_renamed_by_member_id() {
        let member = TabInfo {
            id: 42, title: "A".into(), url: "https://example.test".into(), active: false,
            agent: false, opener: None, pane: None, frame: Some((3, "Research".into())),
            muted: false, playing: false,
        };
        let list = tab_list(&[member]);
        assert!(list.contains(r#"Frame 3 · "Research""#));
        assert!(!list.contains("on screen"));
        for name in ["", "Market news", "明".repeat(MAX_FRAME_NAME).as_str()] {
            let op = rename_request(&json!({"tab":42,"name":name})).unwrap();
            assert!(matches!(op, TabOp::RenameFrame {id:42, name: value} if value == name));
        }
        for invalid in [
            json!({"name":"A"}), json!({"tab":42}), json!({"tab":-1,"name":"A"}),
            json!({"tab":4294967338u64,"name":"A"}), json!({"tab":42,"name":"two\nlines"}),
            json!({"tab":42,"name":"x".repeat(MAX_FRAME_NAME+1)}),
        ] {
            assert!(rename_request(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn split_accepts_exactly_the_picker_layouts_in_order() {
        for n in 2..=MAX_SPLIT {
            let ids: Vec<_> = (1..=n).rev().collect();
            for name in ["rows", "columns", "left", "right", "grid", "top", "unknown"] {
                let result = split_request(&json!({"tabs":ids, "layout":name}));
                let valid = SplitLayout::choices(n).iter().any(|(l, _)| l.name() == name);
                assert_eq!(result.is_ok(), valid, "{n} {name}");
                if let Ok(TabOp::Split { panes, layout }) = result {
                    assert_eq!(layout.unwrap().name(), name);
                    for (pane, id) in panes.iter().zip(&ids) {
                        assert_eq!(pane.source, PaneSource::Tab(*id as u32));
                    }
                }
            }
        }
        assert!(matches!(split_request(&json!({"tabs":[2,1]})), Ok(TabOp::Split { layout: None, .. })));
    }

    #[test]
    fn split_can_keep_the_article_and_open_two_silent_streams() {
        let request = json!({"layout":"left","panes":[{"tab":9},
            {"url":"https://example.com/a","muted":true},{"url":"https://example.com/b","muted":true}]});
        let TabOp::Split { panes, layout } = split_request(&request).unwrap() else { panic!() };
        assert_eq!(layout, Some(SplitLayout::Left));
        assert_eq!(panes[0], SplitPane { source: PaneSource::Tab(9), muted: false });
        assert_eq!(panes[1], SplitPane { source: PaneSource::Url("https://example.com/a".into()), muted: true });
        assert!(panes[2].muted);
    }

    #[test]
    fn invalid_split_is_rejected_before_opening_any_pages() {
        for bad in [
            json!({"tab":1}), json!({"url":"file:///tmp/a"}), json!({"url":"unibrow://home/"}),
            json!({"url":"https://user:pw@example.com"}), json!({"tab":2,"url":"https://example.com"}),
            json!({"tab":2,"muted":"true"}), json!({"tab":2,"mute":true}), json!({}),
        ] {
            assert!(split_request(&json!({"panes":[{"tab":1},bad]})).is_err());
        }
        assert!(split_request(&json!({"tabs":[1,2,2]})).is_err());
        assert!(split_request(&json!({"tabs":[1,2],"panes":[]})).is_err());
    }

    #[test]
    fn tab_ids_are_checked() {
        assert_eq!(tab_ids(&json!([3, 5, 3]), 2).unwrap(), vec![3, 5]);
        assert!(tab_ids(&json!([3]), 2).is_err());
        assert!(tab_ids(&json!([1, 2, 3, 4, 5]), 1).is_ok());
        assert!(tab_ids(&json!([1, 2, 3, 4, 5, 6]), 1).is_err());
        assert!(tab_ids(&json!(["3"]), 1).is_err());
        assert!(tab_ids(&json!(7), 1).is_err());
    }
}
