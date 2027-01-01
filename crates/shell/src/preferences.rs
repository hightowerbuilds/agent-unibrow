//! Profile-local UI preferences. Keep the homepage out of the model's
//! settings, which can differ between chats and are exposed on Home.
use crate::{Changed, Shell, Submit, TextInput, home, theme};
use gpui::{AppContext, Context, Entity, Subscription};
use rail_browser::app_pages::HOME_URL;
use serde_json::Value;
use std::path::{Path, PathBuf};
use url::Url;

pub(super) fn path() -> Option<PathBuf> {
    home::folder("config").map(|d| d.join("ui.json"))
}

pub(super) fn read(path: &Path) -> std::io::Result<Value> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::json!({})),
        Err(e) => return Err(e),
    };
    let data: Value = serde_json::from_slice(&bytes)?;
    if !data.is_object() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Invalid UI preferences"));
    }
    Ok(data)
}

pub(super) fn set(path: &Path, key: &str, value: Value) -> std::io::Result<()> {
    let mut data = read(path)?;
    data[key] = value;
    router::save::write_atomic(path, data.to_string())
}

/// A bare hostname uses the same scheme as the address bar. Never turn a
/// mistaken entry into a search that runs on every launch.
fn normalize(input: &str) -> Result<String, &'static str> {
    const INVALID: &str = "Enter a website address, such as example.com, or about:blank.";
    let input = input.trim();
    if input.is_empty() || input == HOME_URL || input == "unibrow://home" {
        return Ok(HOME_URL.into());
    }
    if input == "about:blank" {
        return Ok(input.into());
    }
    if input.chars().any(char::is_control) || input.contains('\\') {
        return Err(INVALID);
    }
    let explicit = input.contains("://");
    let address = if explicit {
        input.to_owned()
    } else {
        let host = input.split(['/', '?', '#']).next().unwrap_or_default();
        if !host.contains('.') && host.split(':').next() != Some("localhost") && !host.starts_with('[') {
            return Err(INVALID);
        }
        let scheme = if host.starts_with("127.") || host.split(':').next() == Some("localhost") {
            "http"
        } else {
            "https"
        };
        format!("{scheme}://{input}")
    };
    let url = Url::parse(&address).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err(INVALID);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Remove the username or password from the address.");
    }
    Ok(url.into())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum SidebarSide {
    #[default]
    Left,
    Right,
}

pub(super) struct SidebarLayout {
    pub(super) open: bool,
    /// The sidebar is in a browser tab of its own.
    pub(super) popped_out: bool,
    /// How wide the window is, for laying out a popped-out page.
    pub(super) span: f32,
    pub(super) width: f32,
    pub(super) overlay: bool,
    pub(super) side: SidebarSide,
    pub(super) save_failed: bool,
    /// A drag changed the width and the mouse is still down.
    pub(super) width_unsaved: bool,
}

impl SidebarLayout {
    pub(super) fn load() -> Self {
        Self {
            open: true,
            popped_out: false,
            span: 0.,
            width: crate::sidebar_width::load(),
            overlay: sidebar_overlay(),
            side: sidebar_side(),
            save_failed: false,
            width_unsaved: false,
        }
    }
}

pub(super) fn sidebar_side() -> SidebarSide {
    path()
        .and_then(|p| read(&p).ok())
        .and_then(|data| serde_json::from_value(data["sidebar_side"].clone()).ok())
        .unwrap_or_default()
}

pub(super) fn sidebar_overlay() -> bool {
    path()
        .and_then(|p| read(&p).ok())
        .and_then(|data| data["sidebar_overlay"].as_bool())
        .unwrap_or(false)
}

/// Agents may hand questions about pages to Jev unless the user said no.
pub(super) fn agents_ask_jev() -> bool {
    path().and_then(|p| read(&p).ok()).and_then(|data| data["agents_ask_jev"].as_bool()).unwrap_or(true)
}

pub(super) fn homepage() -> String {
    path()
        .and_then(|p| read(&p).ok())
        .and_then(|data| normalize(data["homepage"].as_str()?).ok())
        .unwrap_or_else(|| HOME_URL.into())
}

pub(super) struct Homepage {
    pub input: Entity<TextInput>,
    pub feedback: Option<(&'static str, u32)>,
}

impl Homepage {
    pub fn new(cx: &mut Context<Shell>) -> (Self, [Subscription; 2]) {
        let input = cx.new(|cx| {
            let mut field = TextInput::new("Unibrow Home", cx);
            let saved = homepage();
            if saved != HOME_URL {
                field.set_text(&saved, cx);
            }
            field
        });
        let submit = cx.subscribe(&input, |shell, _, ev: &Submit, cx| {
            shell.save_homepage(&ev.0, cx);
        });
        let edit = cx.subscribe(&input, |shell, _, _: &Changed, cx| {
            if shell.homepage.feedback.take().is_some() {
                cx.notify();
            }
        });
        (Self { input, feedback: None }, [submit, edit])
    }
}

impl Shell {
    fn save_sidebar_setting(&mut self, key: &str, value: Value) -> bool {
        self.sidebar.save_failed = !path().is_some_and(|p| set(&p, key, value).is_ok());
        !self.sidebar.save_failed
    }

    pub(super) fn set_agents_ask_jev(&mut self, on: bool, cx: &mut Context<Self>) {
        if path().is_some_and(|p| set(&p, "agents_ask_jev", on.into()).is_ok()) {
            self.jev.agents.store(on, std::sync::atomic::Ordering::Relaxed);
        } else {
            self.notice("Could not save that setting. Check the profile folder.".into());
        }
        cx.notify();
    }

    pub(super) fn set_sidebar_side(&mut self, side: SidebarSide, cx: &mut Context<Self>) {
        if self.save_sidebar_setting("sidebar_side", serde_json::json!(side)) {
            self.sidebar.side = side;
        }
        cx.notify();
    }

    pub(super) fn toggle_sidebar_overlay(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.sidebar.overlay;
        if self.save_sidebar_setting("sidebar_overlay", enabled.into()) {
            self.sidebar.overlay = enabled;
        }
        cx.notify();
    }

    pub(super) fn save_homepage(&mut self, input: &str, cx: &mut Context<Self>) {
        let saved = normalize(input).and_then(|url| {
            let path = path().ok_or("Could not find the profile folder.")?;
            let value = if url == HOME_URL {
                Value::Null
            } else {
                Value::String(url.clone())
            };
            set(&path, "homepage", value).map_err(|_| "Could not save the homepage. Check the profile folder.")?;
            Ok(url)
        });
        let (text, feedback) = match &saved {
            Ok(url) if url == HOME_URL => ("", ("Using Unibrow Home.", theme::OK)),
            Ok(url) => (url.as_str(), ("Homepage saved.", theme::OK)),
            Err(message) => (input, (*message, theme::WARN)),
        };
        // Enter clears a TextInput before delivering Submit. Keep the
        // address visible, including on validation errors.
        self.homepage.input.update(cx, |field, cx| field.set_text(text, cx));
        self.homepage.feedback = Some(feedback);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_addresses_are_validated_without_starting_a_search() {
        for (input, expected) in [
            ("", HOME_URL),
            ("unibrow://home", HOME_URL),
            ("about:blank", "about:blank"),
            (" example.com/path?a=b#c ", "https://example.com/path?a=b#c"),
            ("https://Example.com", "https://example.com/"),
            ("localhost:8000", "http://localhost:8000/"),
            ("http://127.0.0.1:9000/start", "http://127.0.0.1:9000/start"),
        ] {
            assert_eq!(normalize(input).unwrap(), expected);
        }
        for bad in [
            "some words",
            "search",
            "https://",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///tmp/example",
            "https://u:pass@example.org",
            "user@example.org",
            "unibrow://home/api/state",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }
}
