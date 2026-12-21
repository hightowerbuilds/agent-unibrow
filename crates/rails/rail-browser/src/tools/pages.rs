//! page_save: a page the agent wrote (a report, a comparison, a small
//! tool), kept as an HTML file in the workspace's Pages folder and shown
//! in a tab.
//!
//! Like any new file in the workspace it needs no approval: it never
//! replaces a file, and it is listed in the chat's changes, where the
//! user can undo it.

use super::*;
use crate::bridge::TabOp;
use crate::workspace::{self, Folder};
use router::FileChange;

/// Pages bigger than this aren't saved.
const MAX_PAGE: usize = 5 * 1024 * 1024;

pub struct SavePage(pub(super) Arc<Browser>);

/// The file's bytes: `html` as UTF-8. A page that doesn't say how it is
/// encoded gets a byte-order mark, or the browser would guess and show
/// accents and symbols wrong when the file is opened from disk.
pub(super) fn page_bytes(html: &str) -> Vec<u8> {
    let head: String = html.chars().take(2048).collect::<String>().to_ascii_lowercase();
    let mut bytes = Vec::with_capacity(html.len() + 3);
    if !head.contains("charset") && !html.starts_with('\u{feff}') {
        bytes.extend_from_slice("\u{feff}".as_bytes());
    }
    bytes.extend_from_slice(html.as_bytes());
    bytes
}

/// The file name to save under, from what the agent called the page.
pub(super) fn page_stem(name: &str) -> String {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    let stem = [".html", ".htm"].iter().find(|ext| lower.ends_with(*ext)).map_or(name, |ext| &name[..name.len() - ext.len()]);
    workspace::clean_stem(stem)
}

/// SHA-256 of the saved bytes, as the change log keeps it for undo.
fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

impl Tool for SavePage {
    fn name(&self) -> &'static str {
        "page_save"
    }
    fn description(&self) -> &'static str {
        "Save an HTML page you wrote (a report, a comparison table, a summary, a chart, a small tool) as a file on \
         the user's computer, in the Pages folder of the app's workspace (~/Desktop/unibrow-workspace/Pages), and show \
         it to the user in a new tab. Give the whole document in `html`; put its styles and scripts inline so the \
         one file is the whole page. Needs no approval and never replaces a file: a name that's taken gets a number. \
         Returns the file's path and address. To change a page you saved, use file_edit on that path, or save a new \
         one."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "File name without .html, e.g. \"Laptop comparison\"."},
                "html": {"type": "string", "description": "The whole HTML document."},
                "open": {"type": "boolean", "description": "Show it in a new tab once saved (default true)."}
            },
            "required": ["name", "html"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        // A new file in the workspace, like file_write there.
        Effect::Stage
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Save page “{}”", page_stem(input["name"].as_str().unwrap_or("")))
    }
    fn call(&self, _input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("page_save needs the tool context".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["name", "html", "open"])?;
            let stem = page_stem(arg_str(&input, "name")?);
            let html = arg_str(&input, "html")?;
            if html.trim().is_empty() {
                return Err("Invalid input: `html` is empty".into());
            }
            if html.len() > MAX_PAGE {
                return Err(format!("The page is too big to save ({} MB; the limit is 5 MB).", html.len() / (1024 * 1024)));
            }
            if !ctx.approver.permitted_local("page_save", &format!("Save page {stem}")) {
                return Err("The page could not be recorded. Nothing saved.".into());
            }
            let bytes = page_bytes(html);
            let digest = hash(&bytes);
            let path = tokio::task::spawn_blocking(move || workspace::write_new(Folder::Pages, &stem, "html", &bytes))
                .await
                .map_err(|e| format!("couldn't save the page: {e}"))??;
            let address = url::Url::from_file_path(&path).map(String::from).unwrap_or_else(|_| format!("file://{}", path.display()));
            let shown = if input["open"].as_bool().unwrap_or(true) {
                match b.bridge.tabs(TabOp::New { url: Some(address.clone()), background: false, muted: false }).await {
                    Ok(_) => " It is open in a new tab.".to_string(),
                    Err(e) => format!(" It couldn't be opened in a tab ({e}); the user can open it from the Workspace tab."),
                }
            } else {
                String::new()
            };
            let mut out = ToolOutput::text(
                format!("Saved the page as {} ({address}).{shown}", path.display()),
                format!("saved {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            );
            out.changes.push(FileChange::Created { path, hash: digest });
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_file_names() {
        assert_eq!(page_stem("Laptop comparison"), "Laptop comparison");
        assert_eq!(page_stem(" report.html "), "report");
        assert_eq!(page_stem("Notes.HTM"), "Notes");
        assert_eq!(page_stem("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(page_stem("a/b\\c:d"), "a_b_c_d");
        assert_eq!(page_stem(".html"), "untitled");
    }

    #[test]
    fn pages_without_a_charset_are_marked_utf8() {
        let plain = page_bytes("<h1>Café</h1>");
        assert!(plain.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert!(plain.ends_with("<h1>Café</h1>".as_bytes()));
        let declared = "<!doctype html><meta charset=\"utf-8\"><h1>Café</h1>";
        assert_eq!(page_bytes(declared), declared.as_bytes());
        let upper = "<META CHARSET=UTF-8><p>x</p>";
        assert_eq!(page_bytes(upper), upper.as_bytes());
    }

    #[test]
    fn the_hash_matches_what_undo_checks() {
        // SHA-256 of the file's bytes in lowercase hex, as rail-files keeps.
        assert_eq!(hash(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
