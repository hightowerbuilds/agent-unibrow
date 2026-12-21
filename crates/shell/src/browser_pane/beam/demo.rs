//! A closed set of local fixture operations. No page-provided scripts, selectors,
//! paths or text are accepted as commands.
use super::*;

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    Open,
    Observe,
    Lookup { snapshot: Snapshot },
    Apply { snapshot: Snapshot },
    CloseQuote { id: u32 },
    CrashQuote { snapshot: Snapshot },
    RecoverQuote { id: u32 },
}

#[derive(Deserialize, serde::Serialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    ids: [u32; 3],
    docs: [u64; 3],
    input: u64,
}

impl BrowserPane {
    pub(super) fn demo(
        &mut self,
        command: Command,
        send: mpsc::Sender<Value>,
        cx: &mut Context<Self>,
    ) {
        use Command::*;
        if crate::test_hooks::var("UNIBROW_LOCAL_DEMO").as_deref() != Some("1") {
            let _ = send.send(json!("disabled"));
            return;
        }
        let result = match command {
            Open => self.open_demo(cx),
            CloseQuote { id } => self.close_quote(id, cx),
            CrashQuote { snapshot }
                if recovery_enabled() && self.demo_snapshot().as_ref() == Some(&snapshot) =>
            {
                // Test-only, disposable fixture renderer. Never accept a process ID.
                self.tabs[2].view.navigate("chrome://kill");
                json!("accepted")
            }
            RecoverQuote { id }
                if recovery_enabled()
                    && self.active == 0
                    && self.tabs.len() == 3
                    && self.tabs[2].id == id =>
            {
                let view = &self.tabs[2].view;
                if view.state().url != format!("{}?symbol=AST", fixture("quote.html")) {
                    json!("stale")
                } else if view.state().crashed.is_none() {
                    json!("waiting")
                } else {
                    view.reload();
                    json!("recovering")
                }
            }
            Observe => {
                let Some(snapshot) = self.demo_snapshot() else {
                    let _ = send.send(json!("waiting"));
                    return;
                };
                let video = self.tabs[0].view.evaluate(
                    "[videoMetrics().total,window.trialCaption?.[0],window.trialCaption?.[1],window.inputCount?.() ?? 0]");
                let quote = self.tabs[2]
                    .view
                    .cdp_call("Accessibility.getFullAXTree", json!({}));
                let legend = self.tabs[1]
                    .view
                    .cdp_call("Accessibility.getFullAXTree", json!({}));
                let chart = self.tabs[1]
                    .view
                    .evaluate("[trialSeries(),legend.children.length,chartFrames]");
                cx.spawn(async move |pane, cx| {
                    let (Ok(Ok(v)),Ok(Ok(q)),Ok(Ok(c)),Ok(Ok(l))) = futures::join!(video, quote, chart, legend) else {
                        let _ = send.send(json!("unavailable"));
                        return;
                    };
                    let valid = pane.update(cx, |p,_| p.demo_snapshot().as_ref() == Some(&snapshot)).unwrap_or(false);
                    if !valid {
                        let _ = send.send(json!("stale"));
                        return;
                    }
                    let v = &v["result"]["value"];
                    let c = &c["result"]["value"];
                    let caption = match v[1].as_str() {
                        Some("Aster Labs") => Some("Aster Labs"),
                        Some("Mercury") => Some("Mercury"),
                        _ => None,
                    };
                    let _ = send.send(json!({
                        "snapshot": snapshot, "caption": caption, "at": v[2].as_u64(),
                        "quote": (contains_text(&q, "AST") && contains_text(&q,"Aster Labs")).then_some("AST"),
                        "verified": contains_text(&l, "AST · Aster Labs · local video at 00:01"),
                        "series": c[0].as_u64(), "full": c[1].as_u64().is_none_or(|n| n>=2),
                        "chart_frames": c[2].as_u64(), "frames": v[0].as_u64(), "characters": v[3].as_u64()
                    }));
                }).detach();
                return;
            }
            Lookup { snapshot } if self.demo_snapshot().as_ref() == Some(&snapshot) => {
                self.tabs[2]
                    .view
                    .navigate(&format!("{}?symbol=AST", fixture("quote.html")));
                json!("accepted")
            }
            Apply { snapshot } if self.demo_snapshot().as_ref() == Some(&snapshot) => {
                if self.tabs[2].view.state().url != format!("{}?symbol=AST", fixture("quote.html"))
                {
                    json!("stale")
                } else {
                    // Match the local URL again inside the renderer. A command may race navigation.
                    let url = json!(fixture("chart.html"));
                    let rx = self.tabs[1].view.evaluate(&format!(
                        "location.href === {url} && window.addTrialSeries()"
                    ));
                    cx.spawn(async move |_, _| {
                        let status = match rx.await {
                            Ok(Ok(r)) if r["result"]["value"] == true => "applied",
                            Ok(Ok(r)) if r["result"]["value"] == false => "declined",
                            _ => "review",
                        };
                        let _ = send.send(json!(status));
                    })
                    .detach();
                    return;
                }
            }
            _ => json!("stale"),
        };
        let _ = send.send(result);
    }

    pub(super) fn demo_snapshot(&self) -> Option<Snapshot> {
        let [video, chart, quote] = self.tabs.as_slice() else {
            return None;
        };
        let ids = [video.id, quote.id, chart.id];
        if self.active != 0 || self.split_shown() != ids {
            return None;
        }
        let mut docs = [0; 3];
        for (i, (tab, name)) in [
            (video, "video.html"),
            (quote, "quote.html"),
            (chart, "chart.html"),
        ]
        .iter()
        .enumerate()
        {
            let state = tab.view.state();
            let expected = fixture(name);
            if state.url != expected && !(i == 1 && state.url == format!("{expected}?symbol=AST")) {
                return None;
            }
            if state.loading
                || state.load_error.is_some()
                || state.crashed.is_some()
                || !tab.painted
                || state.document == 0
            {
                return None;
            }
            docs[i] = state.document;
        }
        Some(Snapshot {
            ids,
            docs,
            input: self.trial_input,
        })
    }

    fn open_demo(&mut self, cx: &mut Context<Self>) -> Value {
        let [video, chart] = self.tabs.as_slice() else {
            return json!("unexpected_tabs");
        };
        if self.active != 0
            || self.split_shown() != [video.id, chart.id]
            || video.view.state().url != fixture("video.html")
            || chart.view.state().url != fixture("chart.html")
        {
            return json!("stale");
        }
        let (video, chart) = (video.id, chart.id);
        let Ok(quote) = self.open_tab(&fixture("quote.html"), false, cx) else {
            return json!("open_failed");
        };
        if self.set_split(vec![video, quote, chart], cx).is_err() {
            return json!("split_failed");
        }
        json!({"video":video,"quote":quote,"chart":chart})
    }

    fn close_quote(&mut self, id: u32, cx: &mut Context<Self>) -> Value {
        if self.tabs.len() != 3
            || self.tabs[2].id != id
            || self.active != 0
            || !matches!(self.tabs[2].view.state().url.split('?').next(), Some(s) if s == fixture("quote.html"))
        {
            return json!("stale");
        }
        self.close_tab(2, cx);
        json!({"closed":id,"active":self.tabs[self.active].id})
    }
}

fn recovery_enabled() -> bool {
    crate::test_hooks::var("UNIBROW_TRIAL_RECOVERY").as_deref() == Some("1")
}

// Only fixed, expected labels cross the adapter. Ignore inaccessible content
// and refuse observations that would require resolving a child frame.
fn contains_text(tree: &Value, expected: &str) -> bool {
    let Some(nodes) = tree["nodes"].as_array() else {
        return false;
    };
    if nodes.len() > 256
        || nodes.iter().any(|node| {
            matches!(
                node["role"]["value"].as_str(),
                Some("Iframe" | "IframePresentational")
            )
        })
    {
        return false;
    }
    nodes.iter().any(|node| {
        node["ignored"] == false
            && node["role"]["value"] == "StaticText"
            && node["name"]["value"] == expected
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_known_labels_on_single_frame_fixtures() {
        let label = json!({"ignored":false, "role":{"value":"StaticText"},"name":{"value":"AST"}});
        assert!(contains_text(&json!({"nodes":[label]}), "AST"));
        assert!(!contains_text(
            &json!({"nodes":[label,{"role":{"value":"Iframe"}}]}),
            "AST"
        ));
        assert!(!contains_text(&json!({"nodes":[label]}), "A"));
    }
}
