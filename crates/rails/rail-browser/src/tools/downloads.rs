//! Files in and out of a page: listing and reading downloads, uploading a
//! file, and saving the page as a PDF.

use super::*;

impl Tool for Downloads {
    fn name(&self) -> &'static str {
        "browser_downloads"
    }
    fn description(&self) -> &'static str {
        "List files downloaded in the app's browser: name, where it was saved, progress, and whether it finished. \
         Downloads save automatically to the Downloads folder in the app's workspace \
         (~/Desktop/unibrow-workspace). Use browser_read_download to read one."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, _: &Value) -> String {
        "List downloads".into()
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &[])?;
            let list = b.bridge.downloads().await?;
            if list.is_empty() {
                return Ok(ToolOutput::text("No downloads yet.", "no downloads"));
            }
            let lines: Vec<String> = list
                .iter()
                .map(|d| {
                    let status = if d.complete {
                        "done".to_string()
                    } else if d.canceled {
                        "failed or cancelled".to_string()
                    } else {
                        format!("{}%", d.percent.max(0))
                    };
                    format!("- {} ({status}, {} bytes) → {}", d.name, d.received, d.path)
                })
                .collect();
            Ok(ToolOutput::text(lines.join("\n"), format!("{} downloads", list.len())))
        })
    }
}

/// Text from a downloaded file: text-like files directly, PDFs through
/// `pdftotext` when it's installed. Reads at most enough bytes for
/// `max_chars` characters (and one more, to tell that there's more), so a
/// huge download isn't loaded whole.
pub(super) fn read_download_text(path: &std::path::Path, max_chars: usize) -> Result<String, String> {
    use std::io::Read;
    if router::instance::private_database(path) {
        return Err("Private browser databases are off limits.".into());
    }
    let limit = (max_chars as u64 + 1) * 4;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let meta = std::fs::symlink_metadata(path).map_err(|_| "File unavailable.")?;
    if !meta.is_file() {
        return Err("That isn't a regular file.".into());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path)
        .map_err(|_| "File unavailable.")?;
    let now = file.metadata().map_err(|_| "Cannot check file.")?;
    if !now.is_file() || (now.dev(), now.ino()) != (meta.dev(), meta.ino()) || path.canonicalize().ok().as_deref() != Some(path) {
        return Err("Download changed before reading.".into());
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ext == "pdf" {
        let mut child = std::process::Command::new("pdftotext")
            .args(["-layout"])
            .arg("-")
            .arg("-")
            .stdin(file)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| "Reading PDFs needs `pdftotext` (poppler), which isn't installed.".to_string())?;
        let mut bytes = Vec::new();
        if let Some(out) = child.stdout.take() {
            let _ = out.take(limit).read_to_end(&mut bytes);
        }
        // Enough has been read: the rest of a long PDF isn't needed.
        let _ = child.kill();
        let status = child.wait().map_err(|e| e.to_string())?;
        if bytes.is_empty() && !status.success() {
            return Err("pdftotext couldn't read this PDF.".into());
        }
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(|e| format!("Couldn't read the file: {e}"))?;
    if bytes.iter().take(4096).filter(|b| **b == 0).count() > 0 {
        return Err("That file isn't text (it looks binary).".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn file_stamp(path: &std::path::Path) -> Option<(u64, u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).ok()?;
    m.is_file().then(|| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

impl Tool for ReadDownload {
    fn name(&self) -> &'static str {
        "browser_read_download"
    }
    fn description(&self) -> &'static str {
        "Read a downloaded file's text (CSV, TXT, JSON, HTML, Markdown, and PDF when pdftotext is installed), \
         by its name or path from browser_downloads, or a path to a PDF saved with browser_save_pdf. Only files \
         in the app's workspace folder (~/Desktop/unibrow-workspace) can be read. For a fresh USD item,price CSV supply quote_items to calculate a dated quote and compare with first prices in local history. Save via file_write. Draft and send only on request."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": {"type": "string", "description": "File name or path from browser_downloads."},
                "quote_items": {"type":"object","description":"Exact item names mapped to quantities","additionalProperties":{"type":"integer","minimum":1,"maximum":9999}},
                "max_chars": {"type": "integer", "minimum": 1000, "maximum": 100000, "description": "Default 20000."}
            },
            "required": ["file"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Read download {}", input["file"].as_str().unwrap_or(""))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let (b, store) = (self.0.clone(), self.1.clone());
        Box::pin(async move {
            check_keys(&input, &["file", "max_chars", "quote_items"])?;
            let file = arg_str(&input, "file")?;
            let max = input["max_chars"].as_u64().unwrap_or(20_000).clamp(1000, 100_000) as usize;
            let dir = crate::downloads_dir().canonicalize().map_err(|e| e.to_string())?;
            let workspace = crate::workspace::root().canonicalize().map_err(|e| e.to_string())?;
            let candidate = if file.contains('/') { std::path::PathBuf::from(file) } else { dir.join(file) };
            let path = candidate.canonicalize().map_err(|_| format!("No downloaded file “{file}”."))?;
            if !path.starts_with(&workspace) {
                return Err("Only files in the app's workspace folder can be read.".into());
            }
            if let Some(items) = input.get("quote_items") {
                let basket =
                    serde_json::from_value(items.clone()).map_err(|_| "Expected item names and whole quantities")?;
                let d = b
                    .bridge
                    .downloads()
                    .await?
                    .into_iter()
                    .rev()
                    .find(|d| d.complete && std::path::Path::new(&d.path) == path)
                    .ok_or("Download the current price list first")?;
                if !d.name.to_lowercase().ends_with(".csv")
                    || d.received > 400_000
                    || d.name.chars().any(char::is_control)
                {
                    return Err("Choose a small CSV price list".into());
                }
                let source =
                    if d.url.starts_with("data:") || d.url.starts_with("blob:") { &d.source_page } else { &d.url };
                let text = tokio::task::spawn_blocking(move || {
                    let text = read_download_text(&path, 100_000)?;
                    if d.file_stamp.is_none() || d.file_stamp != file_stamp(&path) || text.len() as i64 != d.received {
                        return Err("Download changed or incomplete. Download a fresh price list.".to_string());
                    }
                    Ok(text)
                })
                .await
                .map_err(|e| e.to_string())??;
                let report = store.supplier_quote(source, &d.name, d.observed, &text, &basket)?;
                return Ok(ToolOutput::text(format!("{report}\n{}", extract::UNTRUSTED), "Supplier quote calculated"));
            }
            let text = tokio::task::spawn_blocking(move || read_download_text(&path, max))
                .await
                .map_err(|e| e.to_string())??;
            let shown: String = text.chars().take(max).collect();
            let cut = text.chars().nth(max).is_some();
            let more = if cut { format!("\n… (cut at {max} characters; the file goes on)") } else { String::new() };
            Ok(ToolOutput::text(format!("{shown}{more}"), format!("read {file} ({} chars{})", shown.chars().count(), if cut { ", cut" } else { "" })))
        })
    }
}

impl Tool for Upload {
    fn name(&self) -> &'static str {
        "browser_upload"
    }
    fn description(&self) -> &'static str {
        "Attach a file from the user's computer to a file field on the page (e.g. a résumé or a photo). Give the \
         full path; the user must have told you which file. Always asks the user first. If you don't pass a ref, \
         the page's first file field is used."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Absolute path of the file to attach."},
                "ref": {"type": "string", "description": "File field ref, if you have one."}
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn site_acted_on(&self, _: &Value) -> BoxFuture<'static, Option<String>> {
        scope::current_site(&self.0)
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Upload {}", input["path"].as_str().unwrap_or(""))
    }
    fn call(&self, _input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("browser_upload needs the tool context".to_string()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["path", "ref"])?;
            let raw = arg_str(&input, "path")?;
            let expanded = match raw.strip_prefix("~/") {
                Some(rest) => dirs::home_dir().map(|h| h.join(rest)).ok_or("no home directory")?,
                None => std::path::PathBuf::from(raw),
            };
            let path = expanded.canonicalize().map_err(|_| format!("There's no file at {raw}."))?;
            if router::instance::private_database(&path) {
                return Err("Private browser databases cannot be uploaded.".into());
            }
            if !path.is_file() {
                return Err(format!("{} isn't a file.", path.display()));
            }
            // Never upload from hidden folders (~/.ssh, ~/.config, keyrings...).
            if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
                return Err("Files in hidden folders (like ~/.ssh or ~/.config) can't be uploaded.".into());
            }
            let mut field: Option<Element> = None;
            let backend_id = match input["ref"].as_str() {
                Some(r) => {
                    let el = b.element(r).await?;
                    let id = el.backend_id;
                    field = Some(el);
                    id
                }
                None => {
                    let doc = b.bridge.cdp("DOM.getDocument", json!({"depth": 0})).await?;
                    let root = doc["root"]["nodeId"].as_i64().ok_or("no document")?;
                    let q = b
                        .bridge
                        .cdp("DOM.querySelector", json!({"nodeId": root, "selector": "input[type=file]"}))
                        .await?;
                    let node = q["nodeId"].as_i64().filter(|n| *n != 0).ok_or("This page has no file field.")?;
                    let d = b.bridge.cdp("DOM.describeNode", json!({"nodeId": node})).await?;
                    d["node"]["backendNodeId"].as_i64().ok_or("file field has no id")?
                }
            };
            let st = b.state().await?;
            let place = site(&st.url);
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let ok = ctx
                .approver
                .approve(
                    "browser_upload",
                    format!("Attach {} ({size} bytes) on {place}\n{}", path.display(), st.url),
                    format!("Uploading sends this file to {place}"),
                    vec![format!("{place}:{}", path.display())],
                    b.screenshot(70, 1.0).await.ok(),
                )
                .await;
            if !ok {
                return Err(format!("The user declined uploading {}.", path.display()));
            }
            let params = json!({"files": [path.to_string_lossy()], "backendNodeId": backend_id});
            match &field {
                Some(el) => b.cdp_el(el, "DOM.setFileInputFiles", params).await,
                None => b.bridge.cdp("DOM.setFileInputFiles", params).await,
            }
                .map_err(|e| format!("Couldn't attach the file: {e}"))?;
            b.after_action(
                format!("Attached {}.", path.display()),
                format!("attached {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            )
            .await
        })
    }
}

impl Tool for SavePdf {
    fn name(&self) -> &'static str {
        "browser_save_pdf"
    }
    fn description(&self) -> &'static str {
        "Save the current page as a PDF in the Pages folder of the app's workspace (receipts, confirmations, articles). Returns the \
         file's path."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"name": {"type": "string", "description": "File name without .pdf (default: the page title)."}},
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, _: &Value) -> String {
        "Save page as PDF".into()
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["name"])?;
            let st = b.state().await?;
            let base = input["name"].as_str().map(str::to_string).unwrap_or_else(|| {
                if st.title.is_empty() { "page".into() } else { st.title.clone() }
            });
            let clean: String =
                base.chars().map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' }).take(80).collect();
            let dir = crate::workspace::Folder::Pages.dir();
            let mut path = dir.join(format!("{}.pdf", clean.trim()));
            let mut n = 1;
            while path.exists() {
                path = dir.join(format!("{} ({n}).pdf", clean.trim()));
                n += 1;
            }
            let ok = b.bridge.save_pdf(path.to_string_lossy().into_owned()).await?;
            if !ok {
                return Err("Chromium couldn't save this page as a PDF.".into());
            }
            Ok(ToolOutput::text(format!("Saved the page as {}.", path.display()), "saved PDF"))
        })
    }
}
