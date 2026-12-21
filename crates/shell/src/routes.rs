//! Recent request costs for the Focus site where a turn began. Only keep
//! aggregate counters and route labels for this window, never prompts or URLs.
use super::*;
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Instant};

#[derive(Default)]
pub(super) struct Routes {
    active: Option<Turn>,
    recent: VecDeque<(String, String)>,
}

struct Turn {
    site: String,
    kind: &'static str,
    started: Instant,
    calls: u64,
    approvals: u32,
    failed: u32,
}

pub(super) fn usage_line(usage: &Value) -> String {
    let n = |key: &str| {
        usage[key]
            .as_u64()
            .map(|x| x.to_string())
            .unwrap_or_else(|| "unavailable".into())
    };
    let cost = usage["equivalent_cost_usd"]
        .as_f64()
        .map(|x| format!("${x:.5} equivalent"))
        .unwrap_or_else(|| "cost unavailable".into());
    format!(
        "in {} · out {} · cache read {} · {cost}",
        n("input_tokens"),
        n("output_tokens"),
        n("cache_read_input_tokens")
    )
}
impl Routes {
    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }
    pub(super) fn start(&mut self, site: String, kind: &'static str) {
        self.active = Some(Turn {
            site,
            kind,
            started: Instant::now(),
            calls: 0,
            approvals: 0,
            failed: 0,
        });
    }
    pub(super) fn tool(&mut self, name: &str) {
        if let Some(t) = &mut self.active {
            t.calls += 1;
            if name == "playbook_run" {
                t.kind = "Agent + saved route"
            } else if t.kind == "Agent" && name.starts_with("browser_") {
                t.kind = "Agent + browser"
            } else if t.kind == "Agent" && name.starts_with("shop_") {
                t.kind = "Agent + shop service"
            }
        }
    }
    pub(super) fn failed(&mut self) {
        if let Some(t) = &mut self.active {
            t.failed += 1
        }
    }
    pub(super) fn approval(&mut self) {
        if let Some(t) = &mut self.active {
            t.approvals += 1
        }
    }
    pub(super) fn finish(&mut self, label: &str, usage: &Value) {
        let Some(t) = self.active.take() else { return };
        let unit = match t.kind {
            "Order" => "page reads",
            "Learned site" => "provider calls",
            _ => "tool calls",
        };
        let line = format!(
            "{} · {label} · {:.2} s\n{} {unit} · {} failed · {} approvals\n{}",
            t.kind,
            t.started.elapsed().as_secs_f64(),
            t.calls,
            t.failed,
            t.approvals,
            usage_line(usage)
        );
        self.recent.push_front((t.site, line));
        self.recent.truncate(100);
    }
    pub(super) fn local(&mut self) {
        self.finish(
            "local",
            &json!({"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"equivalent_cost_usd":0}),
        )
    }
    pub(super) fn learned(&mut self, label: &str, counts: rail_browser::jev::Counts) {
        if let Some(t) = &mut self.active {
            t.calls = counts.attempts;
            t.failed = counts.failed as u32
        }
        self.finish(
            label,
            &json!({"input_tokens":counts.input,"output_tokens":counts.output}),
        );
    }
    pub(super) fn lines<'a>(&'a self, site: &'a str) -> impl Iterator<Item = &'a str> {
        self.recent
            .iter()
            .filter(move |(s, _)| s == site)
            .take(10)
            .map(|(_, v)| v.as_str())
    }
}

impl Shell {
    pub(super) fn start_metrics(&mut self, kind: &'static str, cx: &Context<Self>) {
        if let Some(site) = site_of(&self.chat.browser.read(cx).location().0).filter(|s| self.store.is_focused(s)) {
            self.chat.routes.start(site, kind)
        }
    }
}

#[test]
fn costs_distinguish_missing_data_and_failed_calls() {
    let mut r = Routes::default();
    r.start("parts.test".into(), "Agent");
    r.tool("playbook_run");
    r.failed();
    r.tool("browser_open");
    r.approval();
    r.finish("finished", &json!({"input_tokens":28,"equivalent_cost_usd":0.016}));
    let line = r.lines("parts.test").next().unwrap();
    for field in [
        "saved route",
        "2 tool calls",
        "1 failed",
        "1 approvals",
        "in 28",
        "out unavailable",
        "$0.01600",
    ] {
        assert!(line.contains(field))
    }
    assert!(r.lines("elsewhere.test").next().is_none());
    assert!(usage_line(&Value::Null).contains("cost unavailable"));
}
