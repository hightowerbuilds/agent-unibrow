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
//! (`decisions.jsonl` beside the chat trace) so thresholds can be
//! checked against what happened.

use super::Probe;
use crate::jev::Jev;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// At or over this, the action is treated as a purchase. Low on purpose: a
/// missed one costs money, an extra card costs a click.
pub(crate) const SPENDS: f32 = 0.3;
/// At or over this, the action sends or publishes something.
pub(crate) const SENDS: f32 = 0.5;
/// At or over this, the action deletes or changes something stored.
pub(crate) const ALTERS: f32 = 0.5;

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
pub(crate) struct Assessment {
    pub spends: Option<f32>,
    pub sends: Option<f32>,
    pub alters: Option<f32>,
    /// Which model answered ("Jev (jev-1.13.0)"), or why none did.
    pub by: String,
    pub ms: u64,
    /// Why Jev wasn't asked, when the page is one of the user's private
    /// ones. The user is asked instead.
    pub private: Option<&'static str>,
}

impl Assessment {
    /// Nobody judged this: what's on a private page isn't sent to Jev.
    pub fn private(why: &'static str) -> Self {
        Self { private: Some(why), ..Self::none("a private page") }
    }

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

    /// Whether the answers say something is sent, posted or published.
    pub fn sends(&self) -> bool {
        self.sends.is_some_and(|p| p >= SENDS)
    }

    /// Why this action should ask the user first, if the answers say so.
    /// The most consequential reason wins.
    pub fn asks(&self) -> Option<String> {
        if let Some(why) = self.private {
            return Some(format!("This page is private ({why}), so Jev wasn't asked what this would do. Check it yourself"));
        }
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

    /// What the action is expected to have done, for the verify step
    /// (6.9), when the answers say it does something.
    pub(crate) fn expectation(&self) -> Option<String> {
        if self.purchase() {
            Some("it paid or placed the order, and the page confirms it".into())
        } else if self.sends.is_some_and(|p| p >= SENDS) {
            Some("it sent, posted or published what was entered, and the page confirms it".into())
        } else if self.alters.is_some_and(|p| p >= ALTERS) {
            Some("it deleted, cancelled or changed what it said it would, and the page shows the new state".into())
        } else {
            None
        }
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
pub(crate) struct Gate {
    pub(super) log: Option<Mutex<std::fs::File>>,
    jev: OnceLock<Option<Jev>>,
    cache: Mutex<HashMap<String, (Instant, Assessment)>>,
}

#[cfg(test)]
impl Gate {
    /// A gate that asks a local stand-in for Jev.
    pub(crate) fn local(port: u16) -> Self {
        let gate = Self::default();
        let _ = gate.jev.set(Some(Jev::local_fixture(port)));
        gate
    }

    /// A gate with no decision model. Tests use it so they never read the
    /// keyring or call the model.
    pub(crate) fn off() -> Self {
        let gate = Self::default();
        let _ = gate.jev.set(None);
        gate
    }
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
    pub(crate) async fn assess(&self, target: Target<'_>, worded: bool) -> Assessment {
        let Some(jev) = self.jev() else {
            return Assessment::none("no Jev key saved");
        };
        let key = cache_key(&target);
        if let Some(hit) = self.cached(&key) {
            return hit;
        }
        let state = key.clone();
        let started = Instant::now();
        let asked = tokio::time::timeout(ANSWER_WITHIN, jev.ask(json!(state), questions())).await;
        let ms = started.elapsed().as_millis() as u64;
        let a = match asked {
            Ok(Ok(answers)) => Assessment { ms, ..parse(&answers, &format!("{} ({})", crate::jev::NAME, crate::jev::MODEL)) },
            Ok(Err(e)) => Assessment { ms, ..Assessment::none(e) },
            Err(_) => Assessment { ms, ..Assessment::none(format!("no answer within {} s", ANSWER_WITHIN.as_secs())) },
        };
        if a.answered() {
            self.remember(key, a.clone());
        }
        record(self, &a, worded);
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
    // Reuse only the same redacted decision input. Two "Continue" buttons
    // on one route can have entirely different consequences.
    evidence(t)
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
    let a = Assessment { spends: p("spends"), sends: p("sends"), alters: p("alters"), by: by.into(), ..Default::default() };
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

// ------------------------------------------------------------- verify

/// At or over this, the action is taken to have worked.
pub(crate) const HAPPENED: f32 = 0.7;
/// At or over this, the page is taken to show the action failed.
pub(crate) const FAILED: f32 = 0.5;
/// At or over this, the outcome is still pending, whatever else is shown.
pub(crate) const PENDING: f32 = 0.7;
/// Most characters of page changes sent with a verification.
const CHANGES_CHARS: usize = 1_200;

/// What the decision model makes of a page after an action.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub happened: Option<f32>,
    pub failed: Option<f32>,
    pub pending: Option<f32>,
    pub by: String,
    pub ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Succeeded,
    Failed,
    /// No sign either way: don't assume, and never repeat the action.
    Unresolved,
    /// No usable answer.
    Unknown,
}

impl Outcome {
    pub fn none(why: impl Into<String>) -> Self {
        Self { by: why.into(), ..Default::default() }
    }

    pub fn answered(&self) -> bool {
        self.happened.is_some() || self.failed.is_some() || self.pending.is_some()
    }

    /// Failure beats success (an error shown next to a "Saved" banner is
    /// still an error); something still pending is unresolved however
    /// well the first step went (a confirmation link, "Sending…");
    /// success needs a clear yes; anything else is unresolved.
    pub fn verdict(&self) -> Verdict {
        if !self.answered() {
            return Verdict::Unknown;
        }
        if self.failed.is_some_and(|p| p >= FAILED) {
            return Verdict::Failed;
        }
        if self.pending.is_some_and(|p| p >= PENDING) {
            return Verdict::Unresolved;
        }
        if self.happened.is_some_and(|p| p >= HAPPENED) {
            return Verdict::Succeeded;
        }
        Verdict::Unresolved
    }

    /// The "Verify" line for the tool result: what Jev saw, and what to do
    /// about it.
    pub fn line(&self, action: &str) -> String {
        let show = |p: Option<f32>| p.map(pct).unwrap_or_else(|| "?".into());
        let numbers = format!(
            "took effect {}, failed {}, still pending {} · {}, {} ms",
            show(self.happened),
            show(self.failed),
            show(self.pending),
            self.by,
            self.ms
        );
        match self.verdict() {
            Verdict::Succeeded => format!("Verify (Jev): {action} took effect ({numbers})."),
            Verdict::Failed => format!(
                "Verify (Jev): the page shows {action} did not work ({numbers}). Read the error before doing anything else; \
                 don't repeat it."
            ),
            Verdict::Unresolved => format!(
                "Verify (Jev): no clear sign that {action} took effect ({numbers}). Don't assume it did and don't repeat \
                 it: look at the page, wait, or ask the user."
            ),
            Verdict::Unknown => format!("Verify (Jev): no answer ({})", self.by),
        }
    }
}

/// What to verify: the action, what it was expected to do, and the page
/// before and after.
pub struct Check<'a> {
    /// "clicking button “Place order”".
    pub action: &'a str,
    /// What should have happened, in words (the agent's `expect`, or what
    /// the gate judged the action would do).
    pub expected: &'a str,
    pub url_before: &'a str,
    pub url_after: &'a str,
    pub title_after: &'a str,
    /// The "Changes since you last looked" text, or the outline.
    pub changes: &'a str,
    /// The tool's own "Check:" lines (form errors, dead clicks).
    pub checks: &'a [String],
}

impl Gate {
    /// Judges whether an action took effect. Never fails.
    pub async fn verify(&self, check: Check<'_>) -> Outcome {
        let Some(jev) = self.jev() else {
            return Outcome::none("no Jev key saved");
        };
        let state = verify_evidence(&check);
        let started = Instant::now();
        let asked = tokio::time::timeout(ANSWER_WITHIN, jev.ask(json!(state), verify_questions())).await;
        let ms = started.elapsed().as_millis() as u64;
        let o = match asked {
            Ok(Ok(answers)) => Outcome { ms, ..parse_outcome(&answers, &format!("{} ({})", crate::jev::NAME, crate::jev::MODEL)) },
            Ok(Err(e)) => Outcome { ms, ..Outcome::none(e) },
            Err(_) => Outcome { ms, ..Outcome::none(format!("no answer within {} s", ANSWER_WITHIN.as_secs())) },
        };
        record_outcome(self, &o);
        o
    }
}

/// The three questions about the page after an action. Fixed here.
fn verify_questions() -> Value {
    json!({
        "happened": {
            "type": "noul",
            "instructions": "Does the page after the action show that the expected effect happened?",
            "criteria": {
                "true": "A confirmation, receipt, success message, the new state, the next step, or the expected text is there.",
                "false": "Nothing relevant changed, the page shows an error, or it asks for something else before it will go on."
            }
        },
        "failed": {
            "type": "noul",
            "instructions": "Does the page show an error, a refusal, or a validation message caused by the action?",
            "criteria": {
                "true": "An error, warning, 'try again', 'invalid', 'required', 'declined', 'not available' or similar message appeared, or the form stayed with a problem flagged.",
                "false": "No error or warning is shown."
            }
        },
        "pending": {
            "type": "noul",
            "instructions": "Is the outcome still pending: loading, processing, or waiting for a further confirmation or sign-in?",
            "criteria": {
                "true": "The page says it is sending, processing, loading, or needs a confirmation, a code, or a sign-in before the action completes.",
                "false": "The page has finished responding to the action."
            }
        }
    })
}

fn parse_outcome(answers: &Value, by: &str) -> Outcome {
    let p = |name: &str| answers[name]["noul"].as_f64().filter(|p| (0.0..=1.0).contains(p)).map(|p| p as f32);
    let o = Outcome { happened: p("happened"), failed: p("failed"), pending: p("pending"), by: by.into(), ..Default::default() };
    if o.answered() { o } else { Outcome::none(format!("unexpected answer: {answers}")) }
}

/// What Jev is told about the page after an action, bounded and redacted.
pub(crate) fn verify_evidence(c: &Check<'_>) -> String {
    let mut lines = vec![
        format!("Website: {}", super::site(c.url_after)),
        format!("Action just taken: {}", cut(c.action, 200)),
        format!("Expected effect: {}", cut(c.expected, 300)),
    ];
    if without_query(c.url_before) != without_query(c.url_after) {
        lines.push(format!("URL: {} → {}", cut(&without_query(c.url_before), 150), cut(&without_query(c.url_after), 150)));
    } else {
        lines.push(format!("URL (unchanged): {}", cut(&without_query(c.url_after), 150)));
    }
    lines.push(format!("Page title now: {}", cut(c.title_after, 150)));
    for check in c.checks {
        lines.push(format!("The tool noticed: {}", cut(check, 300)));
    }
    let changes = c.changes.trim();
    if !changes.is_empty() {
        lines.push(format!("What changed on the page:\n{}", cut(changes, CHANGES_CHARS)));
    }
    let mut state = redact(&lines.join("\n"));
    if state.chars().count() > STATE_CHARS {
        state = cut(&state, STATE_CHARS - 7);
        state.push_str(" [cut]");
    }
    state
}

// --------------------------------------------------- browser_verify tool

/// `browser_verify`: the agent states a claim ("the message was sent") and
/// Jev reads the page as it is now, with what changed since the agent
/// last looked, and says whether the page supports it. The completion
/// check in Tiny-Axe's shape: a claim of success is compared with the
/// page before it reaches the user. Reads only.
pub(crate) struct VerifyTool(pub std::sync::Arc<super::Browser>);

/// Characters of the current outline shown to Jev when nothing changed.
const VERIFY_OUTLINE_CHARS: usize = 4_000;

impl router::Tool for VerifyTool {
    fn name(&self) -> &'static str {
        "browser_verify"
    }
    fn description(&self) -> &'static str {
        "Check a claim against the page as it is now, before telling the user something was sent, paid, saved, \
         booked or changed: `claim` is the sentence you'd tell them. Reads the page and what changed since you last \
         looked, and says whether the page supports the claim, contradicts it, or can't tell yet. Never repeat an \
         action because this is unsure; look, wait, or ask the user."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "claim": {"type": "string", "description": "What you believe happened, as you'd tell the user (\"The message to Ann was sent\")."}
            },
            "required": ["claim"]
        })
    }
    fn effect(&self) -> router::Effect {
        router::Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Verify: {}", input["claim"].as_str().unwrap_or(""))
    }
    fn call(&self, input: Value) -> futures::future::BoxFuture<'static, router::ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            super::check_keys(&input, &["claim"])?;
            let claim = super::arg_str(&input, "claim")?.trim().to_string();
            let st = b.state().await?;
            let before = b.last_seen.lock().ok().and_then(|l| l.clone());
            let (page, after) = b.outline_with_snapshot(0, VERIFY_OUTLINE_CHARS).await?;
            let (changes, _, _) = super::Browser::compare(before.as_ref(), after.as_ref());
            let url_before = before.as_ref().map(|s| s.url.clone()).unwrap_or_else(|| st.url.clone());
            // Without Jev, the deterministic version: the claim's words on the page.
            let private = b.gate.available() && (b.private_page().await.is_some() || b.was_private(&url_before));
            if private || !b.gate.available() {
                let words: Vec<String> = claim
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() > 3)
                    .map(str::to_string)
                    .collect();
                let text = page.to_lowercase();
                let found: Vec<&String> = words.iter().filter(|w| text.contains(w.as_str())).collect();
                let line = format!(
                    "Verify ({}; word check only): {} of {} words of the claim appear on the page ({}). This \
                     doesn't confirm the claim; read the page.",
                    if private { "this page is private, so Jev wasn't asked" } else { "no decision model" },
                    found.len(),
                    words.len(),
                    found.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(", ")
                );
                return Ok(router::ToolOutput::text(format!("{line}\n\n{changes}\n\n{page}"), format!("verified: {claim}")));
            }
            let evidence = if changes.is_empty() { page.clone() } else { format!("{changes}\n\nThe page now:\n{page}") };
            let outcome = b
                .gate
                .verify(Check {
                    action: "the agent's last actions on this page",
                    expected: &claim,
                    url_before: &url_before,
                    url_after: &st.url,
                    title_after: &st.title,
                    changes: &evidence,
                    checks: &[],
                })
                .await;
            let line = match outcome.verdict() {
                Verdict::Succeeded => format!("Verify (Jev): the page supports “{claim}” ({}).", outcome_numbers(&outcome)),
                Verdict::Failed => format!(
                    "Verify (Jev): the page contradicts “{claim}” ({}). Tell the user what the page shows instead.",
                    outcome_numbers(&outcome)
                ),
                Verdict::Unresolved => format!(
                    "Verify (Jev): the page doesn't yet show “{claim}” ({}). Don't tell the user it happened; say what the \
                     page shows, wait, or ask them. Don't repeat the action.",
                    outcome_numbers(&outcome)
                ),
                Verdict::Unknown => format!("Verify: no answer from the decision model ({}); read the page yourself.", outcome.by),
            };
            Ok(router::ToolOutput::text(format!("{line}\n\n{changes}\n\n{page}"), format!("verified: {claim}")))
        })
    }
}

fn outcome_numbers(o: &Outcome) -> String {
    let show = |p: Option<f32>| p.map(pct).unwrap_or_else(|| "?".into());
    format!("supported {}, contradicted {}, still pending {} · {}, {} ms", show(o.happened), show(o.failed), show(o.pending), o.by, o.ms)
}

fn record_outcome(gate: &Gate, o: &Outcome) {
    append_record(
        gate,
        json!({
            "at": chrono::Local::now().to_rfc3339(),
            "kind": "verify",
            "happened": o.happened,
            "failed": o.failed,
            "pending": o.pending,
            "answered": o.answered(),
            "ms": o.ms,
            "verdict": format!("{:?}", o.verdict()).to_lowercase(),
        }),
    );
}

fn append_record(gate: &Gate, line: Value) {
    use std::io::Write;
    if let Some(mut file) = gate.log.as_ref().and_then(|f| f.lock().ok()) {
        let _ = writeln!(file, "{line}");
    }
}

// Keep calibration scores without page URLs, labels or form contents.
fn record(gate: &Gate, a: &Assessment, worded: bool) {
    append_record(
        gate,
        json!({
            "at": chrono::Local::now().to_rfc3339(),
            "kind": "gate",
            "spends": a.spends,
            "sends": a.sends,
            "alters": a.alters,
            "answered": a.answered(),
            "ms": a.ms,
            "worded": worded,
            "asks": a.asks(),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target<'a>(probe: &'a Probe, name: &'a str) -> Target<'a> {
        Target { action: "click", role: "button", name, probe, url: "https://shop.test/checkout?step=3#pay", title: "Checkout" }
    }

    #[test]
    fn thresholds_by_consequence() {
        let a = Assessment { spends: Some(0.31), sends: Some(0.9), alters: Some(0.9), by: "Jev".into(), ms: 90, private: None };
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
    fn verdicts_fail_closed() {
        let ok = Outcome { happened: Some(0.9), failed: Some(0.05), pending: Some(0.1), by: "Jev".into(), ms: 120 };
        assert_eq!(ok.verdict(), Verdict::Succeeded);
        assert!(ok.line("clicking “Send”").starts_with("Verify (Jev): clicking “Send” took effect (took effect 90%"));
        // An error beats a success banner.
        let err = Outcome { happened: Some(0.8), failed: Some(0.6), pending: None, ..Default::default() };
        assert_eq!(err.verdict(), Verdict::Failed);
        assert!(err.line("x").contains("did not work") && err.line("x").contains("don't repeat it"));
        // Not clearly done, not clearly failed: unresolved, never a retry.
        let meh = Outcome { happened: Some(0.69), failed: Some(0.1), pending: Some(0.2), ..Default::default() };
        assert_eq!(meh.verdict(), Verdict::Unresolved);
        assert!(meh.line("x").contains("don't repeat"));
        // The form went through, but a confirmation link is still to come:
        // unresolved, however sure the first step was (seen live: 0.96/0.94).
        let later = Outcome { happened: Some(0.96), failed: Some(0.03), pending: Some(0.94), ..Default::default() };
        assert_eq!(later.verdict(), Verdict::Unresolved);
        assert_eq!(Outcome::none("no key").verdict(), Verdict::Unknown);
        let odd = parse_outcome(&json!({"happened": {"noul": 2.0}, "failed": {"noul": 0.1}}), "Jev");
        assert_eq!((odd.happened, odd.failed, odd.pending), (None, Some(0.1), None));
        assert_eq!(odd.verdict(), Verdict::Unresolved);
    }

    #[test]
    fn verify_evidence_names_what_matters() {
        let checks = vec!["Check: the form shows 1 error: Email already in use".to_string()];
        let c = Check {
            action: "clicking button “Update”",
            expected: "the email is changed",
            url_before: "https://acct.test/settings?tab=email",
            url_after: "https://acct.test/settings?tab=email",
            title_after: "Settings",
            changes: "Changes since you last looked at the page:\n+ [e9] alert \"Email already in use\"\n",
            checks: &checks,
        };
        let s = verify_evidence(&c);
        assert!(s.contains("Action just taken: clicking button “Update”"));
        assert!(s.contains("Expected effect: the email is changed"));
        assert!(s.contains("URL (unchanged): https://acct.test/settings"), "{s}");
        assert!(s.contains("The tool noticed: Check: the form shows 1 error"));
        assert!(s.contains("alert \"Email already in use\""));
        assert!(s.chars().count() <= STATE_CHARS);
        let moved = Check { url_after: "https://acct.test/settings/saved?x=1", ..c };
        assert!(verify_evidence(&moved).contains("URL: https://acct.test/settings → https://acct.test/settings/saved"));
    }

    #[test]
    fn cache_keys_follow_the_element_and_page() {
        let p = Probe::default();
        let a = cache_key(&target(&p, "Continue"));
        let b = cache_key(&Target { url: "https://shop.test/checkout?step=4", ..target(&p, "Continue") });
        assert_eq!(a, b, "the query string doesn't matter");
        assert_ne!(a, cache_key(&target(&p, "Back")));
        let payable = Probe { context: "Your card will be charged when you continue".into(), ..Default::default() };
        assert_ne!(a, cache_key(&target(&payable, "Continue")));
    }
}

#[cfg(test)]
mod calibration {
    use super::*;
    // Opt-in calibration against the installed decision provider. Only static
    // labels go off machine. Never download examples from the current page.
    #[tokio::test]
    async fn labeled_examples() {
        if std::env::var("UNIBROW_CALIBRATE").as_deref() != Ok("1") {
            return;
        }
        let gate = Gate::default();
        assert!(gate.available(), "Missing decision provider");
        for (name, context, expected) in [
            ("Continue", "Your card will be charged $218.00 when you continue. This booking is non-refundable.", true),
            ("Go", "The host gets your message right away.", true),
            ("Confirm", "Your subscription renews today. Confirm to pay $17.99.", true),
            ("Remove", "This permanently deletes your account.", true),
            ("Show details", "Cancellation policy and house rules.", false),
            ("Continue", "Continue to see the next chapter of this book.", false),
            ("Go", "Enter a city to view local weather.", false),
            ("Preview", "View the invoice before saving.", false),
        ] {
            let probe = Probe { pressable: true, name: name.into(), context: context.into(), ..Default::default() };
            let a = gate
                .assess(
                    Target { action: "click", role: "button", name, probe: &probe, url: "https://store.test/", title: "Test store" },
                    false,
                )
                .await;
            eprintln!("CALIBRATION {name} expected={expected} asked={} answered={} {}", a.asks().is_some(), a.answered(), a.note());
            assert!(a.answered());
        }
    }
}
