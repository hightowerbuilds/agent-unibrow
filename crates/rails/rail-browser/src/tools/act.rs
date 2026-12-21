//! Acting on a page: click, type, scroll, select, hover, and answering a
//! page's dialog.

use super::*;

impl Tool for Click {
    fn name(&self) -> &'static str {
        "browser_click"
    }
    fn description(&self) -> &'static str {
        "Click an element on the current page by its ref from browser_read (e.g. e123). Scrolls it into view \
         first and returns the page afterwards. Clicking something that buys, sends, posts, deletes or \
         confirms asks the user to approve first."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": {"type": "string", "description": "Element ref from browser_read, like e123."},
                "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "Default left."},
                "double": {"type": "boolean", "description": "Double-click. Default false."},
                "expect": {"type": "string", "description": "Optional: text that should appear if this worked; it's checked and reported."}
            },
            "required": ["ref"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        // Ordinary clicks run on their own; risky ones ask mid-call.
        Effect::Read
    }
    fn site_acted_on(&self, _: &Value) -> BoxFuture<'static, Option<String>> {
        scope::current_site(&self.0)
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Click {}", input["ref"].as_str().unwrap_or(""))
    }
    fn call(&self, _input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("browser_click needs the tool context".to_string()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["ref", "button", "double", "expect"])?;
            let r = arg_str(&input, "ref")?;
            let button = input["button"].as_str().unwrap_or("left");
            if !["left", "right", "middle"].contains(&button) {
                return Err("Invalid input: `button` must be left, right or middle".into());
            }
            let clicks = if input["double"].as_bool().unwrap_or(false) { 2 } else { 1 };
            let (mut el, stale, mut r_now) = b.resolve(r).await?;
            let mut notes: Vec<String> = stale.into_iter().collect();
            // A click on a page that's still loading can land on something
            // that isn't wired up yet, or about to move: wait first (7.3).
            if b.state().await.map(|s| s.loading).unwrap_or(false) {
                b.settle(Duration::from_secs(8)).await;
                notes.push("The page was still loading; waited for it to finish before clicking.".into());
                let (e, n, rr) = b.resolve(&r_now).await?;
                (el, r_now) = (e, rr);
                notes.extend(n);
            }

            let worded = match el.role.as_str() {
                "link" => has_word(&el.name, LINK_COMMIT_WORDS),
                "button" | "menuitem" | "menuitemcheckbox" | "menuitemradio" | "tab" | "switch" | "option" | "img"
                | "image" | "generic" | "" => has_word(&el.name, COMMIT_WORDS),
                _ => false,
            };
            let probe = b.probe(&el).await;
            let submits = probe.is_submit && probe.submit_commits();
            // Something over the element (a cookie banner, a pop-up) would
            // take the click: say what, rather than click it (7.3).
            b.rect(&el).await?; // scrolls it into view first
            let info = b.target_info(&el).await;
            if let (true, Some(cover)) = (info.blocking, &info.covered) {
                return Err(format!(
                    "Not clicked: [{r_now}] {} is covered by {cover}. Close or answer that first (for a cookie \
                     banner prefer Reject or Necessary only), then click again.",
                    el.label()
                ));
            }
            // The gate (6.8): Jev's view of what the click would do, on
            // top of the word rules. Clicks into fields only focus them.
            let judged = if info.field {
                gate::Assessment::none("a text field")
            } else {
                b.assess("click", &el.role, &el.name, &probe, worded || submits).await
            };
            let gated = judged.asks().or_else(|| probe.context_risk());
            let commits = worded || submits || gated.is_some() || (probe.auto_saves() && !info.field);
            let mut terms = None;
            // What the action was expected to do, for the verify step (6.9).
            let mut expected: Option<String> = None;
            if commits {
                let why = if worded {
                    "This looks like it could buy, send, post, delete or confirm something".to_string()
                } else if submits {
                    "This submits a form that sends information".to_string()
                } else {
                    gated.clone().unwrap_or_else(|| "This control may save changes immediately".into())
                };
                if clicks > 1 {
                    return Err(format!(
                        "Not clicked: {} needs the user's approval, and a double click would press it twice. Click it once.",
                        el.label()
                    ));
                }
                terms = Some(b.confirm_with(&ctx, format!("Click {}", el.label()), why, &probe, Some(&judged)).await?);
                if !worded && !submits && gated.is_some() {
                    notes.push(format!("Asked the user first: {}.", gated.unwrap_or_default()));
                }
                expected = Some(judged.expectation().unwrap_or_else(|| {
                    format!("{} did what its label says, and the page accepted it without an error", el.label())
                }));
            }
            if let Some(cover) = info.covered.as_ref() {
                notes.push(format!("Check: {cover} is on top of {}, so the click went to it.", el.label()));
            }

            let url_before = b.state().await.map(|s| s.url).unwrap_or_default();
            let mut info = info;
            let mut retried = false;
            let mut settled = false;
            let mut attempt = 0;
            let effect = loop {
                attempt += 1;
                let rect = match b.rect(&el).await {
                    Ok(rect) => rect,
                    // Re-rendered again since it was found: once more by role and name.
                    Err(e) if commits => return Err(e),
                    Err(e) => match b.resolve(r).await {
                        Ok((fresh, Some(n), rr)) => {
                            let rect = b.rect(&fresh).await.map_err(|_| e)?;
                            (el, r_now) = (fresh, rr);
                            if !notes.iter().any(|x| x.starts_with("Retried: [")) {
                                notes.push(n);
                            }
                            rect
                        }
                        _ => return Err(e),
                    },
                };
                b.bridge.highlight(rect, format!("click {}", el.label()));
                tokio::time::sleep(Duration::from_millis(350)).await;
                // Clicks into text fields only focus them; nothing to watch.
                let base = if info.field { None } else { Some(b.watch(&el).await) };
                let (x, y) = (rect.x + rect.width * info.point.0, rect.y + rect.height * info.point.1);
                if let Some(terms) = terms.take() {
                    if b.probe(&el).await != probe || b.target_info(&el).await.covered.is_some() {
                        return Err("The approved control changed. Review the new terms. Nothing was clicked.".into());
                    }
                    terms.dispatch(&b, &ctx).await?;
                }
                if !b.click_at(x, y, button, clicks).await? {
                    break None; // a dialog opened: its notice says what happened
                }
                b.settle(Duration::from_secs(10)).await;
                settled = true;
                let Some(base) = base else { break None };
                let effect = b.click_effect(&el, &base).await;
                // Once, and only for clicks that can't do anything twice.
                let again = attempt == 1
                    && effect == verify::ClickEffect::Nothing
                    && info.young
                    && !info.disabled
                    && button == "left"
                    && clicks == 1
                    && verify::safe_to_retry(&el.role, &el.name, commits, probe.is_submit, probe.in_form, info.navigates());
                if !again {
                    break Some(effect);
                }
                b.network_quiet(Duration::from_secs(3)).await;
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Ok((e, n, rr)) = b.resolve(&r_now).await else { break Some(effect) };
                if b.rect(&e).await.is_err() {
                    break Some(effect);
                }
                let fresh = b.target_info(&e).await;
                if fresh.blocking {
                    break Some(effect);
                }
                (el, r_now, info) = (e, rr, fresh);
                notes.extend(n);
                notes.push(
                    "Retried once: the first click came while the page was still starting up and did nothing; \
                     waited for it to settle and clicked again."
                        .into(),
                );
                retried = true;
            };
            if let Some(effect) = effect {
                let form = if verify::submitish(&el.role, &el.name, probe.is_submit, probe.in_form) {
                    b.form_check(Some(&el), &url_before).await
                } else {
                    None
                };
                let errors = form.as_ref().is_some_and(|l| !l.contains("no error messages"));
                if effect == verify::ClickEffect::Nothing && !errors {
                    notes.push(verify::dead_click_line(&el.label(), &info, &url_before, retried));
                } else {
                    notes.extend(form);
                }
            }
            let expect = input["expect"].as_str().map(str::to_string);
            let judge = expect
                .clone()
                .or(expected)
                .map(|e| (format!("clicking {}", el.label()), e, url_before.clone()));
            let verify = Verify { lines: notes, settled, judge, ..Default::default() };
            b.after_action_full(format!("Clicked [{r_now}] {}.", el.label()), format!("clicked {}", el.label()), expect, verify)
                .await
        })
    }
}

impl Tool for Type {
    fn name(&self) -> &'static str {
        "browser_type"
    }
    fn description(&self) -> &'static str {
        "Type text into a field on the current page, by its ref from browser_read. Replaces what's in the field \
         unless clear is false. Set submit to press Enter afterwards (e.g. to run a search). For several lines, put \
         them all in `text` with \\n between them: line breaks are added without pressing Enter, so a message \
         box doesn't send. Returns the page \
         afterwards."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": {"type": "string", "description": "Field ref from browser_read, like e123."},
                "text": {"type": "string"},
                "clear": {"type": "boolean", "description": "Replace existing text. Default true."},
                "submit": {"type": "boolean", "description": "Press Enter after typing. Default false."},
                "expect": {"type": "string", "description": "Optional: text that should appear if this worked; it's checked and reported."}
            },
            "required": ["ref", "text"],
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
        format!("Type into {}", input["ref"].as_str().unwrap_or(""))
    }
    fn call(&self, _input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("browser_type needs the tool context".to_string()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["ref", "text", "clear", "submit", "expect"])?;
            let r = arg_str(&input, "ref")?;
            let text = input["text"].as_str().ok_or("Invalid input: `text` is required")?.to_string();
            let clear = input["clear"].as_bool().unwrap_or(true);
            let submit = input["submit"].as_bool().unwrap_or(false);
            let (el, stale, r_now) = b.resolve(r).await?;
            let probe = b.probe(&el).await;
            if probe.sensitive {
                return Err(format!(
                    "{} is a password, payment or verification-code field. The agent doesn't type these; \
                     ask the user to fill it in, then continue.",
                    el.label()
                ));
            }
            let rect = b.rect(&el).await?;
            b.bridge.highlight(rect, format!("type into {}", el.label()));
            // Text fields get the text typed; date, time and similar inputs
            // get their value set; rich text editors get it line by line.
            b.check_edit(&ctx, &el, &text).await?;
            let note = b.type_into(&el, &text, clear).await?;
            let url_before = b.state().await.map(|s| s.url).unwrap_or_default();
            // Why the user was asked, for the verify step (6.9).
            let mut approved: Option<String> = None;
            if submit {
                let probe = b.probe(&el).await;
                let ask = if let Some(button) = probe.nearby_commit() {
                    Some((
                        format!("Press Enter in {}, next to “{button}”", el.label()),
                        format!("In a box like this, Enter usually does what “{button}” does, which could send or post something"),
                    ))
                } else if probe.enter_presses_commit() {
                    Some((
                        format!("Press Enter in {}, which presses “{}”", el.label(), probe.submit_name),
                        "Enter here presses the form's button, which looks like it could buy, send, post, delete or confirm something".into(),
                    ))
                } else if probe.submit_commits() {
                    Some((
                        format!("Submit the form from {}{}", el.label(), probe.pressing()),
                        "Pressing Enter submits a form that sends information".into(),
                    ))
                } else if probe.multiline && !probe.is_search {
                    Some((
                        format!("Press Enter in {}", el.label()),
                        "In a box for messages or comments, Enter often sends what's typed".into(),
                    ))
                } else {
                    None
                };
                // The gate (6.8): what Enter here would do, by Jev.
                let judged = b.assess("press Enter in", &el.role, &el.name, &probe, ask.is_some()).await;
                let ask = ask.or_else(|| {
                    judged
                        .asks()
                        .or_else(|| probe.context_risk())
                        .map(|why| (format!("Press Enter in {}{}", el.label(), probe.pressing()), why))
                });
                if let Some((action, why)) = ask {
                    let terms = b.confirm_with(&ctx, action, why, &probe, Some(&judged)).await?;
                    if b.probe_focused().await != probe {
                        return Err("The focused control changed. No key sent.".into());
                    }
                    terms.dispatch(&b, &ctx).await?;
                    approved = Some(judged.expectation().unwrap_or_else(|| {
                        format!("Enter in {} submitted or sent what was typed, and the page accepted it without an error", el.label())
                    }));
                }
                b.key(&parse_keys("Enter")?.0, 0).await?;
            }
            let shown: String = text.chars().take(60).collect();
            let what = format!("Typed \"{shown}\" into [{r_now}] {}{}.{note}", el.label(), if submit { " and pressed Enter" } else { "" });
            let summary = format!("typed into {}", el.label());
            // Read the field back once the page has had its say (7.1); after
            // Enter many fields clear on purpose (search, chat), so check the
            // form's response instead.
            let expect = input["expect"].as_str().map(str::to_string);
            let judge = expect.clone().or(approved).map(|e| {
                let action = if submit { format!("pressing Enter in {}", el.label()) } else { format!("typing into {}", el.label()) };
                (action, e, url_before.clone())
            });
            let verify = Verify {
                lines: stale.into_iter().collect(),
                typed: if submit { Vec::new() } else { vec![(el.clone(), r_now.clone(), text.clone())] },
                form: (submit && probe.in_form).then(|| (Some(el.clone()), url_before)),
                judge,
                ..Default::default()
            };
            b.after_action_full(what, summary, expect, verify).await
        })
    }
}

impl Tool for Scroll {
    fn name(&self) -> &'static str {
        "browser_scroll"
    }
    fn description(&self) -> &'static str {
        "Scroll the current page, or bring an element into view by its ref. Use it to see more of a long page. \
         For feeds and results that load as you scroll (infinite scroll), set load_more: it keeps scrolling to \
         the end until nothing new appears (or until min_items entries are there) and says how much loaded."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "direction": {"type": "string", "enum": ["down", "up", "left", "right"], "description": "Default down."},
                "pages": {"type": "number", "minimum": 0.1, "maximum": 20, "description": "How far, in screenfuls. Default 1."},
                "ref": {"type": "string", "description": "Scroll this element into view instead."},
                "to": {"type": "string", "enum": ["top", "bottom"], "description": "Jump to the top or bottom of the page."},
                "load_more": {"type": "boolean", "description": "Keep scrolling to the end until no new content loads."},
                "min_items": {"type": "integer", "minimum": 1, "description": "With load_more: stop once this many entries are on the page."},
                "max_rounds": {"type": "integer", "minimum": 1, "maximum": 40, "description": "With load_more: most scrolls to the end. Default 12."}
            },
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        if input["load_more"].as_bool().unwrap_or(false) || input["min_items"].is_u64() {
            return "Scroll to load more".into();
        }
        match (input["ref"].as_str(), input["to"].as_str()) {
            (Some(r), _) => format!("Scroll to {r}"),
            (_, Some(t)) => format!("Scroll to the {t}"),
            _ => format!("Scroll {}", input["direction"].as_str().unwrap_or("down")),
        }
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["direction", "pages", "ref", "to", "load_more", "min_items", "max_rounds"])?;
            let st = b.state().await?;
            let what;
            if input["load_more"].as_bool().unwrap_or(false) || input["min_items"].is_u64() {
                let rounds = input["max_rounds"].as_u64().unwrap_or(scrolling::LOAD_ROUNDS).clamp(1, scrolling::MAX_LOAD_ROUNDS);
                let report = b.load_more(input["min_items"].as_u64(), rounds).await;
                return b.after_action(report, "scrolled to load more".into()).await;
            } else if let Some(r) = input["ref"].as_str() {
                let el = b.element(r).await?;
                let rect = b.rect(&el).await?;
                b.bridge.highlight(rect, el.label());
                what = format!("Scrolled [{r}] {} into view.", el.label());
            } else if let Some(to) = input["to"].as_str() {
                let y = if to == "top" { "0" } else { "document.documentElement.scrollHeight" };
                b.bridge
                    .cdp("Runtime.evaluate", json!({"expression": format!("window.scrollTo(0, {y})")}))
                    .await?;
                what = format!("Scrolled to the {to}.");
            } else {
                let dir = input["direction"].as_str().unwrap_or("down");
                let pages = input["pages"].as_f64().unwrap_or(1.0).clamp(0.1, 20.0);
                let (dx, dy) = match dir {
                    "up" => (0.0, -(st.height as f64) * 0.85 * pages),
                    "left" => (-(st.width as f64) * 0.85 * pages, 0.0),
                    "right" => ((st.width as f64) * 0.85 * pages, 0.0),
                    _ => (0.0, (st.height as f64) * 0.85 * pages),
                };
                b.bridge
                    .cdp(
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mouseWheel", "x": st.width as f64 / 2.0, "y": st.height as f64 / 2.0,
                            "deltaX": dx, "deltaY": dy,
                        }),
                    )
                    .await?;
                what = format!("Scrolled {dir} {pages} screen(s).");
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let pos = b
                .bridge
                .cdp(
                    "Runtime.evaluate",
                    json!({
                        "expression": "JSON.stringify([Math.round(scrollY), Math.round(document.documentElement.scrollHeight - innerHeight)])",
                        "returnByValue": true,
                    }),
                )
                .await
                .ok()
                .and_then(|r| r["result"]["value"].as_str().map(str::to_string))
                .and_then(|s| serde_json::from_str::<Vec<i64>>(&s).ok())
                .map(|v| format!(" Scroll position {} of {} px.", v[0], v[1].max(0)))
                .unwrap_or_default();
            b.after_action(format!("{what}{pos}"), what.to_lowercase()).await
        })
    }
}

impl Tool for Select {
    fn name(&self) -> &'static str {
        "browser_select"
    }
    fn description(&self) -> &'static str {
        "Choose an option in a dropdown (<select>) by its visible label or value, by the dropdown's ref from \
         browser_read. For custom dropdowns that aren't real <select> elements, click the dropdown and then \
         click the option instead."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": {"type": "string", "description": "The dropdown's ref, like e123."},
                "option": {"type": "string", "description": "Option label (or value) to select."}
            },
            "required": ["ref", "option"],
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
        format!("Select “{}” in {}", input["option"].as_str().unwrap_or(""), input["ref"].as_str().unwrap_or(""))
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Selection requires an approval context".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["ref", "option"])?;
            let r = arg_str(&input, "ref")?;
            let option = arg_str(&input, "option")?.to_string();
            let (el, stale, r) = b.resolve(r).await?;
            let r = r.as_str();
            let rect = b.rect(&el).await?;
            b.bridge.highlight(rect, format!("select “{option}”"));
            b.check_edit(&ctx, &el, &option).await?;
            let f = format!(
                r#"function(){{
  if (this.tagName !== 'SELECT') return {{ok:false, error:'not a <select>'}};
  const want = {want}.trim().toLowerCase();
  const opts = Array.from(this.options);
  let o = opts.find(x => x.text.trim().toLowerCase() === want) || opts.find(x => x.value.toLowerCase() === want)
       || opts.find(x => x.text.trim().toLowerCase().includes(want));
  if (!o) return {{ok:false, error:'no option matching', options: opts.map(x => x.text.trim()).slice(0, 40)}};
  if (o.disabled) return {{ok:false, error:'that option is disabled'}};
  this.focus(); this.value = o.value;
  this.dispatchEvent(new Event('input', {{bubbles:true}}));
  this.dispatchEvent(new Event('change', {{bubbles:true}}));
  return {{ok:true, chosen:o.text.trim()}};
}}"#,
                want = serde_json::to_string(&option).unwrap_or_default()
            );
            let v = b.call_on(&el, &f).await?;
            if !v["ok"].as_bool().unwrap_or(false) {
                let err = v["error"].as_str().unwrap_or("couldn't select");
                if err == "not a <select>" {
                    return Err(format!(
                        "{} isn't a native dropdown. Click it to open it, then click the option.",
                        el.label()
                    ));
                }
                let opts = v["options"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" | "))
                    .unwrap_or_default();
                return Err(format!("{err} “{option}”. Options: {opts}"));
            }
            let chosen = v["chosen"].as_str().unwrap_or(&option).to_string();
            let what = format!("Selected “{chosen}” in [{r}] {}.", el.label());
            let verify = Verify { lines: stale.into_iter().collect(), ..Default::default() };
            b.after_action_full(what, format!("selected {chosen}"), None, verify).await
        })
    }
}

impl Tool for Hover {
    fn name(&self) -> &'static str {
        "browser_hover"
    }
    fn description(&self) -> &'static str {
        "Move the pointer without pressing any button. For menus, tooltips and hidden controls, use a ref \
         from browser_read. If there is no ref, take a browser_screenshot and pass x and y in viewport CSS \
         pixels instead. Returns the updated page and, for a point, a screenshot. Never click to simulate hover."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "ref": {"type": "string", "description": "Element ref like e123. Omit when using x and y."},
                "x": {"type": "number", "minimum": 0, "description": "CSS pixels from the left of the visible page. Requires y."},
                "y": {"type": "number", "minimum": 0, "description": "CSS pixels from the top of the visible page. Requires x."}
            },
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        match input["ref"].as_str() {
            Some(r) => format!("Hover over {r}"),
            None => format!("Hover at ({}, {})", input["x"], input["y"]),
        }
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["ref", "x", "y"])?;
            let by_ref = input.get("ref").is_some();
            let mut verify = Verify::default();
            let (x, y, rect, target) = if by_ref {
                if input.get("x").is_some() || input.get("y").is_some() {
                    return Err("Invalid input: give either `ref` or both `x` and `y`.".into());
                }
                let (el, stale, r) = b.resolve(arg_str(&input, "ref")?).await?;
                verify.lines.extend(stale);
                let rect = b.rect(&el).await?;
                let info = b.target_info(&el).await;
                if let Some(cover) = info.covered {
                    return Err(format!("Cannot hover over [{r}]: covered by {cover}."));
                }
                let x = rect.x + rect.width * info.point.0;
                let y = rect.y + rect.height * info.point.1;
                (x, y, rect, format!("over [{r}] {}", el.label()))
            } else {
                let (x, y) = visual::point_input(&input)?;
                let rect = Rect { x: x - 6.0, y: y - 6.0, width: 12.0, height: 12.0 };
                (x, y, rect, format!("at ({x}, {y})"))
            };
            visual::check_viewport(&b.state().await?, x, y)?;
            if !by_ref {
                let point = json!({"x": x.floor() as i64, "y": y.floor() as i64});
                let hit = b.bridge.cdp("DOM.getNodeForLocation", point).await?;
                if hit["backendNodeId"].as_i64().is_none() {
                    return Err("No target at that point. Check a fresh screenshot.".into());
                }
            }
            b.bridge.highlight(rect, format!("hover {target}"));
            b.mouse("mouseMoved", x, y, "none", 0).await?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            let mut out = b.after_action_full(format!("Hovered {target}."), format!("hovered {target}"), None, verify).await?;
            if !by_ref {
                out.images.extend(b.screenshot(70, 1.0).await.ok());
            }
            Ok(out)
        })
    }
}

pub(super) fn dialog_notice(d: &crate::DialogInfo) -> String {
    let what = match d.kind.as_str() {
        "confirm" => "A confirm dialog is open (OK / Cancel)",
        "prompt" => "A prompt dialog is open (asks for text)",
        "beforeunload" => "The page is asking whether to leave",
        _ => "An alert dialog is open",
    };
    let mut s = format!("{what}. The page is frozen until it's answered.\nMessage: \"{}\"", d.message);
    if d.kind == "prompt" && !d.default_text.is_empty() {
        s.push_str(&format!("\nDefault text: \"{}\"", d.default_text));
    }
    s.push_str("\nAnswer it with browser_dialog.");
    s
}

impl Tool for Dialog {
    fn name(&self) -> &'static str {
        "browser_dialog"
    }
    fn description(&self) -> &'static str {
        "Answer a JavaScript dialog the page opened (alert, confirm, prompt, or 'leave this page?'). While one \
         is open the page is frozen. accept=true presses OK, false presses Cancel; text answers a prompt. \
         Accepting a confirm that deletes, pays or sends asks the user first."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "accept": {"type": "boolean", "description": "OK (true) or Cancel (false)."},
                "text": {"type": "string", "description": "Text for a prompt dialog."}
            },
            "required": ["accept"],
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
        if input["accept"].as_bool().unwrap_or(false) { "Answer dialog: OK".into() } else { "Answer dialog: Cancel".into() }
    }
    fn call(&self, _input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("browser_dialog needs the tool context".to_string()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["accept", "text"])?;
            let accept = input["accept"].as_bool().ok_or("Invalid input: `accept` is required")?;
            let text = input["text"].as_str().map(str::to_string);
            let st = b.state().await?;
            let d = st.dialog.ok_or("No dialog is open.")?;
            if accept && d.kind == "confirm" && has_word(&d.message, COMMIT_WORDS) {
                let place = site(&st.url);
                let ok = ctx
                    .approver
                    .approve_request(router::ApprovalRequest {
                        tool: "browser_click",
                        description: format!("Press OK on: \"{}\"\n{}", d.message, st.url),
                        reason: format!("The page is asking to confirm something that may not be undoable on {place}"),
                        counterparties: vec![place],
                        image: None,
                        purchase: None,
                        kind: super::consequence(&d.message, None),
                    })
                    .await;
                if !ok {
                    return Err("The user declined confirming this dialog. Answer it with accept=false.".into());
                }
            }
            b.bridge.answer_dialog(accept, text).await?;
            let what = format!("Answered the {} dialog with {}.", d.kind, if accept { "OK" } else { "Cancel" });
            b.after_action(what.clone(), what.to_lowercase()).await
        })
    }
}
