//! Append-only record of every tool call, approval, and decision.
//!
//! Entries are kept in memory for the UI and appended to a JSONL file so a
//! session can be audited after the app closes. Corrections append entries.
//! Chat deletion and expiry erase the trace and its image directory.

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A message the user typed.
    User,
    /// The model finished a turn.
    Assistant,
    /// The model asked to run a tool.
    ToolCall,
    /// A tool returned a result.
    ToolResult,
    /// A tool call is waiting on the user.
    ApprovalRequested,
    /// The user approved or denied a gated call.
    ApprovalDecision,
    /// The browser detected text aimed at the agent.
    PageWarning,
    /// Something went wrong.
    Error,
    /// Informational (startup, auth, configuration).
    Info,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub at: DateTime<Local>,
    pub kind: Kind,
    /// One line, shown in the trace pane.
    pub summary: String,
    /// Full payload (tool input, result text), shown on expand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Screenshots saved alongside the trace (absolute paths).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

pub struct Trace {
    entries: Vec<Entry>,
    file: Option<File>,
    path: Option<PathBuf>,
}

impl Trace {
    /// Reopens a chat's audit trail across app restarts and chat switches.
    pub fn open_chat(id: i64, key: Option<u128>) -> Self {
        let Some(key) = key else { return Self::in_memory() };
        let root = std::env::var_os("UNIBROW_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::data_local_dir().map(|d| d.join("agent-unibrow")));
        let Some(dir) = root.map(|d| d.join("traces")) else { return Self::in_memory() };
        if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).is_err() {
            return Self::in_memory();
        }
        Self::open_file(dir.join(format!("chat-{id}-{key:032x}.jsonl")))
    }

    fn open_file(path: PathBuf) -> Self {
        let entries = File::open(&path).ok().map(|file| {
            BufReader::new(file).lines().map_while(Result::ok)
                .filter_map(|line| serde_json::from_str(&line).ok()).collect()
        }).unwrap_or_default();
        let mut file = OpenOptions::new().create(true).mode(0o600).append(true).read(true).open(&path).ok();
        // Separate a partial last record left by an interrupted write.
        if let Some(f) = file.as_mut() {
            use std::io::{Read, Seek, SeekFrom};
            let mut last = [0u8];
            if f.seek(SeekFrom::End(-1)).is_ok() && f.read_exact(&mut last).is_ok() && last != [b'\n'] {
                let _ = f.write_all(b"\n");
            }
        }
        Self { entries, file, path: Some(path) }
    }

    /// A trace that is never written to disk (tests).
    pub fn in_memory() -> Self {
        Self { entries: Vec::new(), file: None, path: None }
    }

    pub fn push(&mut self, kind: Kind, summary: impl Into<String>, detail: Option<String>) -> &Entry {
        self.push_with_images(kind, summary, detail, Vec::new())
    }

    /// Saves `images` (JPEG bytes) next to the trace file and records them
    /// with the entry.
    pub fn push_with_images(
        &mut self,
        kind: Kind,
        summary: impl Into<String>,
        detail: Option<String>,
        images: Vec<Vec<u8>>,
    ) -> &Entry {
        let mut paths = Vec::new();
        if let Some(dir) = self.path.as_ref().map(|p| p.with_extension("")) {
            if !images.is_empty() && std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).is_ok() {
                for (i, bytes) in images.iter().enumerate() {
                    let file = dir.join(format!("{}-{}-{i}.jpg", Local::now().format("%s%9f"), self.entries.len()));
                    if OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file).and_then(|mut f| f.write_all(bytes)).is_ok()
                    {
                        paths.push(file.to_string_lossy().into_owned());
                    }
                }
            }
        }
        let detail = detail.map(|s| {
            if let Ok(mut data @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) = serde_json::from_str(&s) {
                router::privacy::scrub(&mut data);
                serde_json::to_string_pretty(&data).unwrap_or_default()
            } else {
                router::privacy::redact(&s)
            }
        });
        let entry = Entry { at: Local::now(), kind, summary: router::privacy::redact(&summary.into()), detail, images: paths };
        if let Some(f) = self.file.as_mut() {
            if let Ok(line) = serde_json::to_string(&entry) {
                let _ = writeln!(f, "{line}");
            }
        }
        self.entries.push(entry);
        self.entries.last().expect("just pushed")
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopens_after_an_interrupted_write() {
        let path = std::env::temp_dir().join(format!("unibrow-trace-test-{}-{}.jsonl", std::process::id(), Local::now().format("%s%9f")));
        let mut trace = Trace::open_file(path.clone());
        trace.push(Kind::User, "first", None);
        trace.file.as_mut().unwrap().write_all(b"{").unwrap();
        drop(trace);
        Trace::open_file(path.clone()).push(Kind::Assistant, "second", None);
        let trace = Trace::open_file(path.clone());
        assert_eq!(trace.entries.iter().map(|e| e.summary.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn appends_in_order() {
        let mut t = Trace::in_memory();
        t.push(Kind::User, "hi", None);
        t.push(Kind::ToolCall, "gmail_search_threads", Some("{}".into()));
        let kinds: Vec<_> = t.entries().iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![Kind::User, Kind::ToolCall]);
    }
}

#[cfg(test)]
#[test]
fn redacts_diagnostics_before_they_reach_memory_or_disk() {
    let path = std::env::temp_dir().join(format!("ub-trace-{}-{}.jsonl", std::process::id(), Local::now().format("%s%9f")));
    let mut trace = Trace::open_file(path.clone());
    let detail = serde_json::json!({"client_name":"CedarPebble","cardNumber":"4916523456789123",
        "error":"Password: NIGHTJAR-cloud","verification_code":"337190"})
    .to_string();
    trace.push(Kind::Error, "Client name: CedarPebble", Some(detail));
    trace.push(Kind::Info, "Handoff completed", None);
    let memory = serde_json::to_string(trace.entries()).unwrap();
    drop(trace);
    let disk = std::fs::read_to_string(&path).unwrap();
    for destination in [memory, disk] {
        for marker in ["CedarPebble", "491652", "NIGHTJAR", "337190"] {
            assert!(!destination.contains(marker));
        }
        assert!(destination.contains("Handoff completed"));
    }
    std::fs::remove_file(path).unwrap();
}
