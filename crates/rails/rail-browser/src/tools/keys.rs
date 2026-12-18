//! browser_press: key names and combinations, and pressing them.

use super::*;

pub(super) struct KeySpec {
    pub(super) key: String,
    pub(super) code: String,
    pub(super) vk: i64,
    pub(super) text: Option<String>,
}

pub(super) const MOD_ALT: i64 = 1;
pub(super) const MOD_CTRL: i64 = 2;
pub(super) const MOD_META: i64 = 4;
pub(super) const MOD_SHIFT: i64 = 8;

/// Parses "Enter", "Control+a", "Shift+Tab", "Meta+Shift+K" into a key and
/// a CDP modifier mask.
pub(super) fn parse_keys(combo: &str) -> Result<(KeySpec, i64), String> {
    let parts: Vec<&str> = combo.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let (last, mods) = parts.split_last().ok_or("Invalid input: `keys` is empty")?;
    let mut m = 0;
    for p in mods {
        m |= match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CTRL,
            "alt" | "option" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "meta" | "cmd" | "command" | "super" => MOD_META,
            other => return Err(format!("Unknown modifier `{other}`")),
        };
    }
    let named = |key: &str, code: &str, vk: i64, text: Option<&str>| KeySpec {
        key: key.into(),
        code: code.into(),
        vk,
        text: text.map(str::to_string),
    };
    let k = match last.to_ascii_lowercase().as_str() {
        "enter" | "return" => named("Enter", "Enter", 13, Some("\r")),
        "tab" => named("Tab", "Tab", 9, None),
        "escape" | "esc" => named("Escape", "Escape", 27, None),
        "backspace" => named("Backspace", "Backspace", 8, None),
        "delete" | "del" => named("Delete", "Delete", 46, None),
        "space" => named(" ", "Space", 32, Some(" ")),
        "arrowup" | "up" => named("ArrowUp", "ArrowUp", 38, None),
        "arrowdown" | "down" => named("ArrowDown", "ArrowDown", 40, None),
        "arrowleft" | "left" => named("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => named("ArrowRight", "ArrowRight", 39, None),
        "home" => named("Home", "Home", 36, None),
        "end" => named("End", "End", 35, None),
        "pageup" => named("PageUp", "PageUp", 33, None),
        "pagedown" => named("PageDown", "PageDown", 34, None),
        f if f.len() >= 2 && f.starts_with('f') && f[1..].parse::<i64>().is_ok_and(|n| (1..=12).contains(&n)) => {
            let n: i64 = f[1..].parse().unwrap_or(1);
            named(&format!("F{n}"), &format!("F{n}"), 111 + n, None)
        }
        single if single.chars().count() == 1 => {
            let c = last.chars().next().unwrap_or(' ');
            let upper = c.to_ascii_uppercase();
            let (code, vk) = if c.is_ascii_alphabetic() {
                (format!("Key{upper}"), upper as i64)
            } else if c.is_ascii_digit() {
                (format!("Digit{c}"), c as i64)
            } else {
                (String::new(), 0)
            };
            let shown = if m & MOD_SHIFT != 0 { upper.to_string() } else { c.to_string() };
            KeySpec { key: shown.clone(), code, vk, text: Some(shown) }
        }
        other => return Err(format!("Unknown key `{other}`. Use names like Enter, Tab, Escape, ArrowDown, or one character.")),
    };
    Ok((k, m))
}

impl Tool for Press {
    fn name(&self) -> &'static str {
        "browser_press"
    }
    fn description(&self) -> &'static str {
        "Press a key or shortcut in the page, sent to whatever has focus: Enter, Tab, Escape, ArrowDown, \
         PageDown, Backspace, or combinations like Control+a and Shift+Tab. Use browser_type for typing text."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "keys": {"type": "string", "description": "Key name or combination, e.g. Enter or Control+a."},
                "times": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Repeat count. Default 1."},
                "expect": {"type": "string", "description": "Optional: text that should appear if this worked; it's checked and reported."}
            },
            "required": ["keys"],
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
        format!("Press {}", input["keys"].as_str().unwrap_or(""))
    }
    fn call(&self, _input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("browser_press needs the tool context".to_string()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["keys", "times", "expect"])?;
            let combo = arg_str(&input, "keys")?.to_string();
            let times = input["times"].as_u64().unwrap_or(1).clamp(1, 50);
            let (key, mods) = parse_keys(&combo)?;
            if clipboard::clipboard_shortcut(&key.key, mods) {
                return Err(format!(
                    "{combo} would use the user's system clipboard, which the agent doesn't touch. \
                     Use browser_clipboard to copy and paste."
                ));
            }
            let mut in_form = false;
            // Why the user was asked, for the verify step (6.9).
            let mut approved: Option<String> = None;
            // Enter (with or without modifiers) and Space press buttons and
            // links, and Enter submits forms: the same check as a click.
            let enter = key.key == "Enter";
            if enter || key.key == " " {
                let probe = b.probe_focused().await;
                // Shift+Enter in a box for several lines means a new line:
                // added without a key press, so a box that sends on any
                // Enter doesn't send.
                if enter && mods == MOD_SHIFT && probe.multiline {
                    for _ in 0..times {
                        b.line_break(probe.rich).await?;
                    }
                    let what = format!(
                        "Added {} (without pressing Enter, so a message box doesn't send). Next time put several \
                         lines in one browser_type text, with \\n between them.",
                        if times > 1 { format!("{times} line breaks") } else { "a line break".into() }
                    );
                    return b.after_action(what, "added a line break".into()).await;
                }
                let ask = if probe.tag == "iframe" || probe.tag == "frame" {
                    Some((
                        format!("Press {combo} in a frame"),
                        "The focus is in a frame from another site, where this could press a button or submit a form".to_string(),
                    ))
                } else if probe.pressable && has_word(&probe.name, if probe.link { LINK_COMMIT_WORDS } else { COMMIT_WORDS }) {
                    Some((
                        format!("Press {combo} on “{}”", probe.name),
                        "This presses a button that looks like it could buy, send, post, delete or confirm something".to_string(),
                    ))
                } else if enter && probe.enter_presses_commit() {
                    Some((
                        format!("Press {combo}, which presses “{}”", probe.submit_name),
                        "Enter here presses the form's button, which looks like it could buy, send, post, delete or confirm something".to_string(),
                    ))
                } else if let Some(button) = probe.nearby_commit().filter(|_| enter && mods & MOD_SHIFT == 0) {
                    Some((
                        format!("Press {combo} in a box next to “{button}”"),
                        format!("In a box like this, Enter usually does what “{button}” does, which could send or post something"),
                    ))
                } else if (enter || probe.is_submit) && probe.submit_commits() {
                    Some((format!("Submit the form ({combo}){}", probe.pressing()), "This submits a form that sends information".to_string()))
                } else if enter && probe.multiline && !probe.is_search {
                    Some((
                        format!("Press {combo} in a message box"),
                        "In a box for messages or comments, Enter often sends what's typed".to_string(),
                    ))
                } else {
                    None
                };
                // The gate (6.8): Jev's view of what the key would do here.
                let judged = if probe.tag == "iframe" || probe.tag == "frame" {
                    gate::Assessment::none("a frame from another site")
                } else {
                    let (role, name) = if probe.pressable {
                        (if probe.link { "link" } else { "button" }, probe.name.as_str())
                    } else {
                        (probe.tag.as_str(), probe.submit_name.as_str())
                    };
                    let action = format!("press {combo} {}", if probe.pressable { "on" } else { "in a field whose form button is" });
                    b.assess(&action, role, name, &probe, ask.is_some()).await
                };
                let ask = ask.or_else(|| {
                    judged.asks().or_else(|| probe.context_risk()).map(|why| (format!("Press {combo}{}", probe.pressing()), why))
                });
                if let Some((action, why)) = ask {
                    if times > 1 {
                        return Err(format!("{action} needs the user's approval; press it once, not {times} times."));
                    }
                    let terms = b.confirm_with(&ctx, action.clone(), why, &probe, Some(&judged)).await?;
                    if b.probe_focused().await != probe {
                        return Err("The focused control changed. No key sent.".into());
                    }
                    terms.dispatch(&b, &ctx).await?;
                    approved = Some(judged.expectation().unwrap_or_else(|| {
                        format!("{action} did what the button or form says, and the page accepted it without an error")
                    }));
                }
                // Enter in a text area is a new line, not a submit.
                in_form = enter && mods == 0 && probe.in_form && probe.tag != "textarea";
            }
            let url_before = b.state().await.map(|s| s.url).unwrap_or_default();
            for _ in 0..times {
                b.key(&key, mods).await?;
            }
            let what = if times > 1 { format!("Pressed {combo} {times} times.") } else { format!("Pressed {combo}.") };
            let expect = input["expect"].as_str().map(str::to_string);
            let judge = expect.clone().or(approved).map(|e| (format!("pressing {combo}"), e, url_before.clone()));
            let verify = Verify { form: in_form.then_some((None, url_before)), judge, ..Default::default() };
            b.after_action_full(what, format!("pressed {combo}"), expect, verify).await
        })
    }
}
