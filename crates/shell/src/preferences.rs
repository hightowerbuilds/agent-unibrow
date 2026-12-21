//! Profile-local UI preferences.
use crate::{Shell, home};
use gpui::Context;
use serde_json::Value;
use std::path::{Path, PathBuf};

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

pub(super) fn sidebar_overlay() -> bool {
    path()
        .and_then(|p| read(&p).ok())
        .and_then(|data| data["sidebar_overlay"].as_bool())
        .unwrap_or(false)
}

impl Shell {
    pub(super) fn toggle_sidebar_overlay(&mut self, cx: &mut Context<Self>) {
        let enabled = !self.sidebar_overlay;
        self.overlay_save_failed = !path().is_some_and(|p| set(&p, "sidebar_overlay", enabled.into()).is_ok());
        if !self.overlay_save_failed {
            self.sidebar_overlay = enabled;
        }
        cx.notify();
    }
}
