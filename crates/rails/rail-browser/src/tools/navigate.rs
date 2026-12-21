//! Getting to a page and reading it: browser_open, browser_read,
//! browser_wait, back/forward/reload and browser_find.

use super::*;

impl Tool for Open {
    fn name(&self) -> &'static str {
        "browser_open"
    }
    fn description(&self) -> &'static str {
        "Open a URL in the app's browser (the page the user is looking at), or search the web if given words \
         instead of a URL. Returns the page outline once it has loaded. Use this to go to a site; use \
         browser_click to follow links on the current page."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"url": {"type": "string", "description": "A URL (https://…), a host (example.com), or search words."}},
            "required": ["url"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Open {}", input["url"].as_str().unwrap_or(""))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["url"])?;
            let url = crate::normalize_address(arg_str(&input, "url")?);
            b.bridge.navigate(&url).await?;
            // Give the navigation a moment to start before waiting on it.
            tokio::time::sleep(Duration::from_millis(400)).await;
            b.after_action(format!("Opened {url}."), format!("opened {}", site(&url))).await
        })
    }
}

impl Tool for Read {
    fn name(&self) -> &'static str {
        "browser_read"
    }
    fn description(&self) -> &'static str {
        "Read the current page in the app's browser: an outline of headings, text, and every link, button and \
         field, each with a ref like [e123] to use with browser_click and browser_type. Call this before acting \
         on a page, and again after the page changes. Long pages come in parts; pass from_line to continue."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "from_line": {"type": "integer", "minimum": 0, "description": "Start at this outline line (for long pages)."},
                "max_chars": {"type": "integer", "minimum": 1000, "maximum": 60000, "description": "Size limit, default 15000."}
            },
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, _: &Value) -> String {
        "Read the page".into()
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["from_line", "max_chars"])?;
            let from = input["from_line"].as_u64().unwrap_or(0) as usize;
            let max = input["max_chars"].as_u64().unwrap_or(READ_CHARS as u64).clamp(1000, 60_000) as usize;
            let page = b.outline(from, max).await?;
            let st = b.state().await.unwrap_or_default();
            Ok(ToolOutput::text(page, format!("read {}", site(&st.url))))
        })
    }
}

impl Tool for Wait {
    fn name(&self) -> &'static str {
        "browser_wait"
    }
    fn interruptible(&self) -> bool {
        // Waiting changes nothing: it can end the moment the user steers.
        true
    }
    fn description(&self) -> &'static str {
        "Wait for the current page: until it finishes loading, until some text appears or disappears, or for a \
         fixed number of seconds. Use after actions that start slow work (searches, checkouts, uploads)."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "for": {"type": "string", "enum": ["load", "text", "text_gone", "seconds"], "description": "Default load."},
                "text": {"type": "string", "description": "Text to wait for (for text / text_gone)."},
                "seconds": {"type": "number", "minimum": 0.1, "maximum": 30, "description": "For `seconds`."},
                "timeout": {"type": "number", "minimum": 1, "maximum": 60, "description": "Give up after this many seconds. Default 15."}
            },
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        match input["for"].as_str().unwrap_or("load") {
            "text" => format!("Wait for “{}”", input["text"].as_str().unwrap_or("")),
            "text_gone" => format!("Wait for “{}” to go", input["text"].as_str().unwrap_or("")),
            "seconds" => format!("Wait {}s", input["seconds"].as_f64().unwrap_or(1.0)),
            _ => "Wait for the page to load".into(),
        }
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["for", "text", "seconds", "timeout"])?;
            let kind = input["for"].as_str().unwrap_or("load");
            let timeout = Duration::from_secs_f64(input["timeout"].as_f64().unwrap_or(15.0).clamp(1.0, 60.0));
            let start = Instant::now();
            let outcome = match kind {
                "seconds" => {
                    let s = input["seconds"].as_f64().unwrap_or(1.0).clamp(0.1, 30.0);
                    tokio::time::sleep(Duration::from_secs_f64(s)).await;
                    format!("Waited {s} seconds.")
                }
                "text" | "text_gone" => {
                    let text = arg_str(&input, "text")?.to_string();
                    let want_present = kind == "text";
                    let expr = format!(
                        "(document.body ? document.body.innerText : '').toLowerCase().includes({})",
                        serde_json::to_string(&text.to_lowercase()).unwrap_or_default()
                    );
                    loop {
                        let present = b
                            .bridge
                            .cdp("Runtime.evaluate", json!({"expression": expr, "returnByValue": true}))
                            .await
                            .ok()
                            .and_then(|r| r["result"]["value"].as_bool())
                            .unwrap_or(false);
                        if present == want_present {
                            break format!(
                                "“{text}” {} after {:.1}s.",
                                if want_present { "appeared" } else { "is gone" },
                                start.elapsed().as_secs_f64()
                            );
                        }
                        if start.elapsed() > timeout {
                            return Err(format!(
                                "Timed out after {}s: “{text}” {}.",
                                timeout.as_secs(),
                                if want_present { "never appeared" } else { "is still there" }
                            ));
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
                _ => {
                    b.settle(timeout).await;
                    format!("Page loaded after {:.1}s.", start.elapsed().as_secs_f64())
                }
            };
            b.after_action(outcome.clone(), outcome.to_lowercase()).await
        })
    }
}

impl Tool for History {
    fn name(&self) -> &'static str {
        match self.1 {
            NavAction::Back => "browser_back",
            NavAction::Forward => "browser_forward",
            NavAction::Reload => "browser_reload",
        }
    }
    fn description(&self) -> &'static str {
        match self.1 {
            NavAction::Back => "Go back to the previous page in the app's browser, like the Back button.",
            NavAction::Forward => "Go forward again after going back, like the Forward button.",
            NavAction::Reload => "Reload the current page.",
        }
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, _: &Value) -> String {
        match self.1 {
            NavAction::Back => "Go back",
            NavAction::Forward => "Go forward",
            NavAction::Reload => "Reload",
        }
        .into()
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        let action = self.1;
        Box::pin(async move {
            check_keys(&input, &[])?;
            let st = b.state().await?;
            match action {
                NavAction::Back if !st.can_go_back => return Err("There's no previous page.".into()),
                NavAction::Forward if !st.can_go_forward => return Err("There's no next page.".into()),
                _ => {}
            }
            b.bridge.nav(action).await?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            let what = match action {
                NavAction::Back => "Went back.",
                NavAction::Forward => "Went forward.",
                NavAction::Reload => "Reloaded.",
            };
            b.after_action(what.into(), what.to_lowercase()).await
        })
    }
}

impl Tool for Find {
    fn name(&self) -> &'static str {
        "browser_find"
    }
    fn description(&self) -> &'static str {
        "Find text on the current page (like Ctrl+F): how many times it appears, a snippet around each match, \
         and the page scrolled to the first one. Faster than reading a long page when you know what to look for."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"text": {"type": "string", "description": "Text to look for (not case-sensitive)."}},
            "required": ["text"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Find “{}”", input["text"].as_str().unwrap_or(""))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["text"])?;
            let text = arg_str(&input, "text")?.to_string();
            let v = b.find_text(&text, false).await?;
            let st = b.state().await?;
            injection::scan(&b, None, &st.url).await;
            let n = v["count"].as_u64().ok_or("Missing page search result.")?;
            if n == 0 {
                return Ok(ToolOutput::text(format!("“{text}” isn't on this page."), format!("“{text}”: no matches")));
            }
            let position = if let Ok(rect) = serde_json::from_value::<Rect>(v["rect"].clone()) {
                b.bridge.highlight(rect, "find");
                "; highlighted the first match"
            } else {
                ""
            };
            let snips: Vec<String> =
                v["snippets"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(|x| format!("• …{x}…")).collect();
            let more = if n as usize > snips.len() { format!("\n(and {} more)", n as usize - snips.len()) } else { String::new() };
            let evidence = b.screenshot(55, 0.5).await.into_iter().collect();
            Ok(ToolOutput {
                content: format!("“{text}” appears {n} time(s){position}.\n{}{more}", snips.join("\n")),
                summary: format!("“{text}”: {n} matches"),
                evidence,
                ..Default::default()
            })
        })
    }
}
