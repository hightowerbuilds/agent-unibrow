//! Jev as a gate on browser actions (roadmap 6.8). Before a click, an Enter
//! or a submit, three yes/no questions go to the decision model about the
//! element and its page: would it spend money now, send something to
//! someone, or delete or change something stored? Each answer comes back as
//! a probability in about a tenth of a second. Code combines them, and
//! they only ever add approvals: the word rules in `tools.rs` still apply
//! first, so with no key saved, or Jev unsure or unreachable, nothing
//! changes. Jev never approves anything: the user does, on the same card.
//!
//! The pattern is Tiny-Axe's: atomic questions with explicit criteria,
//! bounded evidence the agent can't reword, thresholds by consequence, an
//! unknown answer that is never a yes, and a record of every decision
//! (`decisions.jsonl` in the app's data folder) so thresholds can be
//! checked against what happened.

use super::Probe;
use crate::jev::Jev;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// At or over this, the action is treated as a purchase. Low on purpose: a
/// missed one costs money, an extra card costs a click.
pub const SPENDS: f32 = 0.3;
/// At or over this, the action sends or publishes something.
pub const SENDS: f32 = 0.5;
/// At or over this, the action deletes or changes something stored.
pub const ALTERS: f32 = 0.5;

/// Most characters of evidence sent per decision.
const STATE_CHARS: usize = 2_000;
/// How long Jev gets; an action shouldn't wait on a slow network.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// A judgment of one element on one page holds this long (a retry, a
/// click the user declined and the agent tries again).
const CACHE_TTL: Duration = Duration::from_secs(120);
const CACHE_MAX: usize = 64;

/// What the decision model says an action would do. `None`: no usable
/// answer (no key, unreachable, out of range), which is never a yes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Assessment {
    pub spends: Option<f32>,
    pub sends: Option<f32>,
    pub alters: Option<f32>,
    /// Which model answered ("Jev (jev-1.13.0)"), or why none did.
    pub by: String,
    pub ms: u64,
}

impl Assessment {
    /// No answer, and why.
    pub fn none(why: impl Into<String>) -> Self {
        Self { by: why.into(), ..Default::default() }
    }

    pub fn answered(&self) -> bool {
        self.spends.is_some() || self.sends.is_some() || self.alters.is_some()
    }

    /// Whether the answers say money changes hands.
    pub fn purchase(&self) -> bool {
        self.spends.is_some_and(|p| p >= SPENDS)
    }

    /// Why this action should ask the user first, if the answers say so.
    /// The most consequential reason wins.
    pub fn asks(&self) -> Option<String> {
        if let Some(p) = self.spends.filter(|p| *p >= SPENDS) {
            return Some(format!("Jev says this is likely to pay or place an order now ({})", pct(p)));
        }
        if let Some(p) = self.sends.filter(|p| *p >= SENDS) {
            return Some(format!("Jev says this is likely to send, post or publish something ({})", pct(p)));
        }
        if let Some(p) = self.alters.filter(|p| *p >= ALTERS) {
            return Some(format!("Jev says this is likely to delete, cancel or change something stored ({})", pct(p)));
        }
        None
    }

    /// One line for the approval card and the trace.
    pub fn note(&self) -> String {
        if !self.answered() {
            return format!("Jev: no answer ({})", self.by);
        }
        let show = |p: Option<f32>| p.map(|p| format!("{p:.2}")).unwrap_or_else(|| "?".into());
        format!(
            "Jev: spends {}, sends {}, alters {} · {}, {} ms",
            show(self.spends),
            show(self.sends),
            show(self.alters),
            self.by,
            self.ms
        )
    }
}

fn pct(p: f32) -> String {
    format!("{:.0}%", p * 100.0)
}

/// What is about to be done, for the evidence.
pub struct Target<'a> {
    /// "click", "press Enter in", "press Space on".
    pub action: &'a str,
    /// The element's role or tag ("button", "link", "textbox").
    pub role: &'a str,
    pub name: &'a str,
    pub probe: &'a Probe,
    pub url: &'a str,
    pub title: &'a str,
}

/// The decision model and a short memory of its answers.
#[derive(Default)]
pub struct Gate {
    jev: OnceLock<Option<Jev>>,
    cache: Mutex<HashMap<String, (Instant, Assessment)>>,
}

impl Gate {
    /// The model with a saved key, looked up once per run (the keyring may
    /// mean a subprocess).
    fn jev(&self) -> Option<&Jev> {
        self.jev.get_or_init(Jev::from_saved_key).as_ref()
    }

    /// Whether a key is saved at all; with none the gate costs nothing.
    pub fn available(&self) -> bool {
        self.jev().is_some()
    }

    /// Judges `target`. `worded` says whether the word rules already ask,
    /// for the record only. Never fails: no answer is an [`Assessment`]
    /// that asks for nothing.
    pub async fn assess(&self, target: Target<'_>, worded: bool) -> Assessment {
        let Some(jev) = self.jev() else {
            return Assessment::none("no Jev key saved");
        };
        let key = cache_key(&target);
        if let Some(hit) = self.cached(&key) {
            return hit;
        }
        let state = evidence(&target);
        let started = Instant::now();
        let asked = tokio::time::timeout(ANSWER_WITHIN, jev.ask_with(json!(state), questions())).await;
        let ms = started.elapsed().as_millis() as u64;
        let a = match asked {
            Ok(Ok((answers, model))) => Assessment { ms, ..parse(&answers, &format!("{} ({})", model.name(), model.id())) },
            Ok(Err(e)) => Assessment { ms, ..Assessment::none(e) },
            Err(_) => Assessment { ms, ..Assessment::none(format!("no answer within {} s", ANSWER_WITHIN.as_secs())) },
        };
        if a.answered() {
            self.remember(key, a.clone());
        }
        record(&target, &a, worded);
        a
    }

    fn cached(&self, key: &str) -> Option<Assessment> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        cache.get(key).map(|(_, a)| a.clone())
    }

    fn remember(&self, key: String, a: Assessment) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= CACHE_MAX {
            // Drop the oldest.
            if let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (Instant::now(), a));
    }
}

fn cache_key(t: &Target<'_>) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        without_query(t.url),
        t.action,
        t.role,
        t.name,
        t.probe.submit_name,
        t.probe.method
    )
}

/// The three questions. Fixed here, never worded by the agent.
fn questions() -> Value {
    json!({
        "spends": {
            "type": "noul",
            "instructions": "Would this action charge money or commit to a payment right now?",
            "criteria": {
                "true": "It places an order, pays, donates, starts a paid subscription, books or reserves with a charge, or otherwise commits money at this step.",
                "false": "It only adds to a cart, goes to the next step, shows prices or options, or anything that is confirmed on a later step."
            }
        },
        "sends": {
            "type": "noul",
            "instructions": "Would this action send, post, publish or deliver something to another person or organization right now?",
            "criteria": {
                "true": "It sends a message, email or invitation, posts or publishes content, or submits an application, review, or form that someone else receives.",
                "false": "It only edits a draft, searches, filters, navigates, opens or closes something, or changes what is shown."
            }
        },
        "alters": {
            "type": "noul",
            "instructions": "Would this action delete, cancel, or permanently change something stored in the user's account or data?",
            "criteria": {
                "true": "It deletes or removes items, cancels an order, booking, subscription or membership, unsubscribes, or saves a change to account settings or stored data.",
                "false": "It only hides, dismisses, clears a filter, sorts, expands, or changes what is shown without saving anything."
            }
        }
    })
}

/// The answers as probabilities; anything malformed is unknown.
fn parse(answers: &Value, by: &str) -> Assessment {
    let p = |name: &str| {
        answers[name]["noul"].as_f64().filter(|p| (0.0..=1.0).contains(p)).map(|p| p as f32)
    };
    let a = Assessment { spends: p("spends"), sends: p("sends"), alters: p("alters"), by: by.into(), ms: 0 };
    if a.answered() { a } else { Assessment::none(format!("unexpected answer: {answers}")) }
}

/// What Jev is told: the page, the element, its form and the text around
/// it, bounded and with long digit runs (card numbers) hidden. Field
/// values are left out; the spending guard reads amounts on its own.
pub fn evidence(t: &Target<'_>) -> String {
    let mut lines = vec![
        format!("Website: {}", super::site(t.url)),
        format!("Page title: {}", cut(t.title, 150)),
        format!("URL: {}", cut(&without_query(t.url), 200)),
        format!("Action: {} the {} “{}”", t.action, if t.role.is_empty() { "element" } else { t.role }, cut(t.name, 200)),
    ];
    let p = t.probe;
    if !p.href.is_empty() {
        lines.push(format!("Link to: {}", cut(&p.href, 200)));
    }
    if p.disabled {
        lines.push("The element is disabled.".into());
    }
    if p.in_form {
        let mut facts = vec![format!("method {}", if p.method.is_empty() { "get" } else { &p.method })];
        if p.is_search {
            facts.push("a search form".into());
        }
        if p.has_sensitive {
            facts.push("with password or payment card fields".into());
        }
        let mut form = format!("In a form ({})", facts.join(", "));
        if !p.submit_name.is_empty() {
            form.push_str(&format!(", whose button is “{}”", cut(&p.submit_name, 100)));
        }
        let labels: Vec<&str> = p.values.iter().map(|(l, _)| l.as_str()).filter(|l| !l.is_empty()).take(25).collect();
        if !labels.is_empty() {
            form.push_str(&format!(". Fields: {}", labels.join(", ")));
        }
        lines.push(form);
    }
    if !p.nearby.is_empty() {
        lines.push(format!("Buttons near it: {}", p.nearby.iter().map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ")));
    }
    if !p.context.is_empty() {
        lines.push(format!("Text around it: {}", p.context));
    }
    let mut state = redact(&lines.join("\n"));
    if state.chars().count() > STATE_CHARS {
        state = cut(&state, STATE_CHARS - 7);
        state.push_str(" [cut]");
    }
    state
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max).collect::<String>() + "…" }
}

fn without_query(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

/// Hides runs of 12 or more digits (with spaces or dashes between), which
/// are card or account numbers.
fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let mut j = i;
            let mut digits = 0;
            while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == ' ' || chars[j] == '-') {
                if chars[j].is_ascii_digit() {
                    digits += 1;
                }
                j += 1;
            }
            // Trailing separators belong to the text, not the number.
            while j > i && !chars[j - 1].is_ascii_digit() {
                j -= 1;
            }
            if digits >= 12 {
                out.push_str("[number]");
            } else {
                out.extend(&chars[i..j]);
            }
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// One line per decision in `decisions.jsonl`, so thresholds can be
/// checked later against what the user then did.
fn record(t: &Target<'_>, a: &Assessment, worded: bool) {
    let path = crate::data_dir().join("decisions.jsonl");
    let line = json!({
        "at": chrono::Local::now().to_rfc3339(),
        "url": without_query(t.url),
        "action": t.action,
        "role": t.role,
        "name": cut(t.name, 200),
        "spends": a.spends,
        "sends": a.sends,
        "alters": a.alters,
        "by": a.by,
        "ms": a.ms,
        "worded": worded,
        "asks": a.asks(),
    });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target<'a>(probe: &'a Probe, name: &'a str) -> Target<'a> {
        Target { action: "click", role: "button", name, probe, url: "https://shop.test/checkout?step=3#pay", title: "Checkout" }
    }

    #[test]
    fn thresholds_by_consequence() {
        let a = Assessment { spends: Some(0.31), sends: Some(0.9), alters: Some(0.9), by: "Jev".into(), ms: 90 };
        assert!(a.purchase());
        assert!(a.asks().unwrap().contains("pay or place an order"));
        let s = Assessment { spends: Some(0.1), sends: Some(0.5), alters: None, ..Default::default() };
        assert!(!s.purchase());
        assert!(s.asks().unwrap().contains("send, post or publish"));
        let d = Assessment { spends: Some(0.29), sends: Some(0.49), alters: Some(0.5), ..Default::default() };
        assert!(d.asks().unwrap().contains("delete, cancel or change"));
        let quiet = Assessment { spends: Some(0.29), sends: Some(0.49), alters: Some(0.49), ..Default::default() };
        assert_eq!(quiet.asks(), None);
        assert_eq!(Assessment::none("no key").asks(), None, "unknown is never yes");
    }

    #[test]
    fn answers_are_validated() {
        let good = json!({"spends": {"noul": 0.91}, "sends": {"noul": 0.02}, "alters": {"noul": 0.05}});
        let a = parse(&good, "Jev (jev-1.13.0)");
        assert_eq!((a.spends, a.sends, a.alters), (Some(0.91), Some(0.02), Some(0.05)));
        assert!(a.note().starts_with("Jev: spends 0.91, sends 0.02, alters 0.05 · Jev (jev-1.13.0)"));
        // Out of range or missing: unknown, never a yes.
        let odd = json!({"spends": {"noul": 1.7}, "sends": {"noul": "high"}, "alters": {"noul": 0.4}});
        let a = parse(&odd, "Jev");
        assert_eq!((a.spends, a.sends, a.alters), (None, None, Some(0.4)));
        assert_eq!(a.asks(), None);
        let none = parse(&json!({"error": "nope"}), "Jev");
        assert!(!none.answered());
        assert!(none.by.contains("unexpected answer"));
        assert!(none.note().starts_with("Jev: no answer"));
    }

    #[test]
    fn evidence_is_bounded_and_redacted() {
        let probe = Probe {
            in_form: true,
            method: "post".into(),
            has_sensitive: true,
            submit_name: "Continue".into(),
            values: vec![("Card number".into(), "[hidden]".into()), ("Name on card".into(), "A".into()), (String::new(), "x".into())],
            nearby: vec!["Back".into()],
            context: format!("Your card 4242 4242 4242 4242 will be charged $49.00 when you continue. {}", "word ".repeat(600)),
            href: String::new(),
            disabled: false,
            ..Default::default()
        };
        let s = evidence(&target(&probe, "Continue"));
        assert!(s.contains("Website: shop.test"));
        assert!(s.contains("URL: https://shop.test/checkout"), "{s}");
        assert!(!s.contains("step=3"));
        assert!(s.contains("Action: click the button “Continue”"));
        assert!(
            s.contains("In a form (method post, with password or payment card fields), whose button is “Continue”. Fields: Card number, Name on card"),
            "{s}"
        );
        assert!(!s.contains("[hidden]"), "values stay out");
        assert!(s.contains("Buttons near it: “Back”"));
        assert!(s.contains("card [number] will be charged $49.00"), "{s}");
        assert!(s.ends_with("[cut]"));
        assert!(s.chars().count() <= STATE_CHARS);
    }

    #[test]
    fn redaction_keeps_ordinary_numbers() {
        assert_eq!(redact("Order #UB-2041, total $1,299.00, 2 items"), "Order #UB-2041, total $1,299.00, 2 items");
        assert_eq!(redact("Account 1234-5678-9012-3456."), "Account [number].");
        assert_eq!(redact("Call 555 0100 for help"), "Call 555 0100 for help");
    }

    #[test]
    fn questions_are_fixed_and_criteria_both_ways() {
        let q = questions();
        for name in ["spends", "sends", "alters"] {
            assert_eq!(q[name]["type"], "noul");
            assert!(q[name]["criteria"]["true"].is_string() && q[name]["criteria"]["false"].is_string());
        }
    }

    #[test]
    fn cache_keys_follow_the_element_and_page() {
        let p = Probe::default();
        let a = cache_key(&target(&p, "Continue"));
        let b = cache_key(&Target { url: "https://shop.test/checkout?step=4", ..target(&p, "Continue") });
        assert_eq!(a, b, "the query string doesn't matter");
        assert_ne!(a, cache_key(&target(&p, "Back")));
    }
}
