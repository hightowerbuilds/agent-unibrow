//! Agent tools for the embedded browser (roadmap Phase 1.3).
//!
//! The agent drives the same page the user is looking at. Elements are
//! addressed by refs from `browser_read` (`e1234`). Every action highlights
//! its target on screen, waits for the page to settle, and returns the page
//! as it is afterwards, plus a small screenshot kept for the trace.

use crate::bridge::{BrowserBridge, NavAction, PageState, Rect};
use base64::Engine;
use futures::future::BoxFuture;
use page_model::describe_single;
use router::{Effect, Tool, ToolContext, ToolImage, ToolOutput, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

async fn isolated_page_read(bridge: &BrowserBridge, expression: &str) -> Result<Value, String> {
    let tree = bridge.cdp("Page.getFrameTree", json!({})).await?;
    let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or("No main frame to read.")?;
    let world = bridge.cdp("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "unibrow"})).await?;
    let ctx = world["executionContextId"].as_i64().ok_or("Couldn't isolate the page read.")?;
    let params = json!({"expression": expression, "contextId": ctx, "returnByValue": true, "timeout": 3000});
    let mut r = bridge.cdp("Runtime.evaluate", params).await?;
    if r.get("exceptionDetails").is_some() || r["result"]["value"].is_null() {
        return Err("Couldn't read the page text. Check that the page has finished loading.".into());
    }

    Ok(r["result"]["value"].take())
}

/// Characters of page outline returned after an action.
const AFTER_ACTION_CHARS: usize = 6_000;
/// Characters returned by `browser_read` unless asked otherwise.
const READ_CHARS: usize = 15_000;
/// Bounds on the "Changes:" section after an action.
const CHANGES_LINES: usize = 30;
const CHANGES_CHARS: usize = 2_500;

/// Words on a button that mean "this does something you can't take back".
/// Clicking one asks the user first. Matched as whole words.
const COMMIT_WORDS: &[&str] = &[
    "buy", "buy now", "purchase", "pay", "pay now", "place order", "complete order", "submit order",
    "confirm order", "order now", "send", "submit", "post", "publish", "delete", "remove", "unsubscribe",
    "cancel subscription", "cancel order", "cancel membership", "confirm", "sign up", "register", "book",
    "reserve", "transfer", "donate", "subscribe", "authorize", "withdraw", "deposit",
];

/// Links usually just navigate, so only clearly destructive or final
/// wording on a link asks first.
const LINK_COMMIT_WORDS: &[&str] = &[
    "delete", "remove", "unsubscribe", "cancel subscription", "cancel order", "cancel membership", "confirm",
    "place order", "pay now", "transfer", "withdraw",
];

/// Whether `text` contains any of `words` as whole words ("pay" matches
/// "Pay now" but not "PayPal" or "payment").
fn has_word(text: &str, words: &[&str]) -> bool {
    let norm: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let padded = format!(" {} ", norm.split_whitespace().collect::<Vec<_>>().join(" "));
    words.iter().any(|w| padded.contains(&format!(" {w} ")))
}

/// Fields whose contents the agent never types or sees: passwords, payment
/// cards, government ids, one-time codes. (Roadmap 6.4.)
const SENSITIVE_SELECTOR: &str = "[data-private], input[name='client_name' i], input[name='clientName' i], input[type=password], [autocomplete^='cc-' i], [autocomplete*=' cc-' i], \
    [autocomplete='one-time-code' i], input[name*='card' i][name*='num' i], input[id*='card' i][id*='num' i], \
    input[name*='cvv' i], input[name*='cvc' i], input[id*='cvv' i], input[id*='cvc' i], input[name*='ssn' i], \
    input[id*='ssn' i], input[name*='iban' i], input[name*='security' i][name*='code' i], \
    input[name*='otp' i], input[id*='otp' i], input[maxlength='1'][inputmode='numeric'], \
    input[maxlength='1'][type='tel'], input[maxlength='1'][type='number']";

/// Run with an element as `this`: is it sensitive, and what form (if any)
/// would it submit? Values of sensitive fields come back as `[hidden]`.
const PROBE_FN: &str = r#"function(sel){
  const el = this;
  const isSensitive = (x) => { try { return x.matches && x.matches(sel); } catch (e) { return false; } };
  const tag = (el.tagName || '').toLowerCase();
  const type = ((el.getAttribute && el.getAttribute('type')) || '').toLowerCase();
  const form = el.form || (el.closest && el.closest('form')) || null;
  const isSubmit = !!form && ((tag === 'button' && (type === '' || type === 'submit')) || (tag === 'input' && (type === 'submit' || type === 'image')));
  const fields = form ? Array.from(form.elements) : [];
  const action = form ? String(form.getAttribute('action') || '') : '';
  const isSearch = !!form && (form.getAttribute('role') === 'search' || /search/i.test(action)
      || fields.some(x => (x.type || '').toLowerCase() === 'search' || /^(q|query|search|s|keywords?)$/i.test(x.name || '')));
  const values = fields
    .filter(x => !['hidden','submit','button','image','reset','fieldset'].includes((x.type || '').toLowerCase()))
    .slice(0, 25)
    .map(x => {
      const label = ((x.labels && x.labels[0] && x.labels[0].innerText) || x.getAttribute('aria-label') || x.placeholder || x.name || x.id || x.type || '').trim();
      let v = (x.type === 'checkbox' || x.type === 'radio') ? (x.checked ? 'checked' : 'unchecked')
            : (x.tagName === 'SELECT' ? ((x.selectedOptions[0] || {}).text || '') : (x.value || ''));
      if (isSensitive(x)) v = v ? '[hidden]' : '';
      return [label.slice(0, 50), String(v).slice(0, 100)];
    });
  // Enter or Space on these presses them, like a click.
  const pressable = !!(el.matches && el.matches('button, a[href], [role=button], [role=link], [role=menuitem], input[type=submit], input[type=button], input[type=image], summary'));
  const name = pressable ? String((el.getAttribute('aria-label') || el.value || el.innerText || el.textContent || '')).trim().replace(/\s+/g, ' ').slice(0, 200) : '';
  const link = pressable && el.matches('a[href], [role=link]');
  // Enter in a field submits through the form's default button.
  const dflt = form ? form.querySelector('button:not([type]), button[type=submit], input[type=submit], input[type=image]') : null;
  // A text box outside any form (a chat or comment box): the buttons
  // nearest to it, one of which Enter often presses from script.
  const textual = tag === 'textarea' || el.isContentEditable || (el.getAttribute && el.getAttribute('role') === 'textbox')
    || (tag === 'input' && !['checkbox', 'radio', 'button', 'submit', 'image', 'reset', 'file', 'hidden', 'range', 'color'].includes(type));
  const nearby = [];
  if (!form && textual) {
    for (let a = el.parentElement, i = 0; a && i < 6 && !nearby.length; a = a.parentElement, i++) {
      for (const b of a.querySelectorAll('button, [role=button], input[type=submit], input[type=button]')) {
        const r = b.getBoundingClientRect();
        if (r.width > 0 && r.height > 0) nearby.push(String(b.getAttribute('aria-label') || b.value || b.innerText || b.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 100));
        if (nearby.length >= 12) break;
      }
    }
  }
  // A box for several lines (a message, a comment): Enter there often sends.
  const multiline = tag === 'textarea' || !!el.isContentEditable || (el.getAttribute && el.getAttribute('aria-multiline') === 'true');
  const submitName = dflt ? String(dflt.getAttribute('aria-label') || dflt.value || dflt.innerText || dflt.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 200) : '';
  // For the decision gate: where a link goes (no query string), whether
  // the element is disabled, and the text around it (the nearest ancestor
  // with a paragraph's worth), which never includes field values.
  const anchor = link ? (el.closest ? el.closest('a[href]') : null) || el : null;
  const href = anchor && anchor.href ? String(anchor.href).split('?')[0].split('#')[0].slice(0, 200) : '';
  const disabled = !!(el.disabled || (el.getAttribute && el.getAttribute('aria-disabled') === 'true'));
  let context = '';
  for (let a = el.parentElement, i = 0; a && i < 6; a = a.parentElement, i++) {
    const t = (a.innerText || '').replace(/\s+/g, ' ').trim();
    if (t.length >= 40) { context = t.slice(0, 600); break; }
    if (a.tagName === 'BODY') break;
  }
  const automatic = !!el.closest?.('[data-autosave]:not([data-autosave=false]),[data-auto-save]') ||
    /submit\s*\(|requestSubmit|fetch\s*\(|save|sendBeacon/i.test((el.getAttribute('onchange')||'')+' '+(el.getAttribute('oninput')||''));
  return { automatic, tag, type, sensitive: isSensitive(el), isSubmit, inForm: !!form, pressable, name, link, submitName, nearby,
           multiline, rich: !!el.isContentEditable, href, disabled, context,
           method: form ? String(form.method || 'get').toLowerCase() : '',
           isSearch, hasSensitive: fields.some(isSensitive), values };
}"#;

/// The focused element, looking into shadow roots and same-origin frames.
/// A frame from another site can't be looked into, so it stays the frame.
const FOCUSED_JS: &str = r#"(() => {
  let e = document.activeElement;
  for (let i = 0; i < 10 && e; i++) {
    if (e.shadowRoot && e.shadowRoot.activeElement) { e = e.shadowRoot.activeElement; continue; }
    if (e.tagName === 'IFRAME' || e.tagName === 'FRAME') {
      let d = null;
      try { d = e.contentDocument; } catch (_) {}
      if (d && d.activeElement) { e = d.activeElement; continue; }
    }
    break;
  }
  return e;
})()"#;

/// What the probe found out about an element and its form.
#[derive(Default, PartialEq)]
struct Probe {
    automatic: bool,
    tag: String,
    /// A box for several lines (textarea, rich editor), and whether rich.
    multiline: bool,
    rich: bool,
    sensitive: bool,
    is_submit: bool,
    in_form: bool,
    method: String,
    is_search: bool,
    has_sensitive: bool,
    values: Vec<(String, String)>,
    /// A button or link, which Enter or Space presses.
    pressable: bool,
    /// Its text or label, when pressable.
    name: String,
    link: bool,
    /// The text of the form's default button, which Enter in a field presses.
    submit_name: String,
    /// For a text box outside any form: the buttons nearest to it.
    nearby: Vec<String>,
    /// Where a link goes, without its query string (for the gate).
    href: String,
    disabled: bool,
    /// The text around the element, up to 600 characters (for the gate).
    context: String,
}

impl Probe {
    fn from(v: &Value) -> Self {
        Self {
            automatic: v["automatic"].as_bool().unwrap_or(false),
            tag: v["tag"].as_str().unwrap_or("").to_string(),
            href: v["href"].as_str().unwrap_or("").to_string(),
            disabled: v["disabled"].as_bool().unwrap_or(false),
            context: v["context"].as_str().unwrap_or("").to_string(),
            multiline: v["multiline"].as_bool().unwrap_or(false),
            rich: v["rich"].as_bool().unwrap_or(false),
            sensitive: v["sensitive"].as_bool().unwrap_or(false),
            is_submit: v["isSubmit"].as_bool().unwrap_or(false),
            in_form: v["inForm"].as_bool().unwrap_or(false),
            method: v["method"].as_str().unwrap_or("").to_string(),
            is_search: v["isSearch"].as_bool().unwrap_or(false),
            has_sensitive: v["hasSensitive"].as_bool().unwrap_or(false),
            pressable: v["pressable"].as_bool().unwrap_or(false),
            name: v["name"].as_str().unwrap_or("").to_string(),
            link: v["link"].as_bool().unwrap_or(false),
            submit_name: v["submitName"].as_str().unwrap_or("").to_string(),
            nearby: v["nearby"].as_array().map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            values: v["values"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// Submitting this form sends something somewhere: it posts data or
    /// carries passwords/payment details, and it isn't a search. (6.1)
    fn submit_commits(&self) -> bool {
        self.in_form && !self.is_search && (self.method == "post" || self.has_sensitive)
    }

    /// The form button that Enter presses, for the approval card's label
    /// (where the spending guard also looks for words like "Checkout").
    fn pressing(&self) -> String {
        // A focused button is the one pressed; in a field, the form's own.
        let name = if self.pressable { &self.name } else { &self.submit_name };
        if name.is_empty() { String::new() } else { format!(", which presses “{name}”") }
    }

    /// A "Send"-like button next to a text box that isn't in a form: in chat
    /// and comment boxes, Enter usually does what that button does.
    fn nearby_commit(&self) -> Option<&str> {
        self.nearby.iter().find(|n| has_word(n, COMMIT_WORDS)).map(String::as_str)
    }

    /// Whether Enter in this field would press a form button worded like
    /// "Place order" or "Send", whatever the form's method.
    fn enter_presses_commit(&self) -> bool {
        self.in_form && self.tag != "textarea" && !self.pressable && has_word(&self.submit_name, COMMIT_WORDS)
    }

    /// The form's current values, one per line, sensitive ones hidden.
    fn summary(&self) -> String {
        self.values
            .iter()
            .filter(|(l, _)| !l.is_empty())
            .map(|(l, v)| format!("• {l}: {}", if v.is_empty() { "(empty)" } else { v }))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

mod extract;
mod clipboard;
mod codes;
mod forms;
mod focus_read;
mod frames;
pub use focus_read::FocusRead;
pub const PAGE_TEXT: &str = include_str!("tools/page_text.js");
mod gate;
mod history;
mod jev_sites;
pub mod orders;
#[cfg(debug_assertions)]
pub mod repeat_trial;
mod injection;
mod playbooks;
mod pointer;
mod scope;
mod screenshot;
mod scrolling;
mod session;
mod spend;
mod tabs;
mod terms;
mod verify;
pub use verify::{PaymentEvidence, order_receipt};
mod visual;

pub use extract::watch_value;
pub use jev_sites::{Handled, PageAnswer, PageStatus, handle as jev_handle, learn as jev_learn, site_words as jev_site_words};

pub use playbooks::{Decider, Decision, WordMatch};

/// The browser tools. Page-changing ones on focus sites are recorded in
/// `store` for site maps and playbooks (Phase 8).
/// `codes` is where verification codes can be read (the user's Gmail).
pub fn tools(
    bridge: BrowserBridge,
    store: Arc<browsing::Browsing>,
    codes: Option<Arc<dyn router::CodeSource>>,
) -> Vec<Arc<dyn Tool>> {
    tools_for_chat(bridge, store, codes, None)
}

pub fn tools_for_chat(
    bridge: BrowserBridge,
    store: Arc<browsing::Browsing>,
    codes: Option<Arc<dyn router::CodeSource>>,
    trace: Option<&std::path::PathBuf>,
) -> Vec<Arc<dyn Tool>> {
    let mut browser = Browser::new(bridge);
    browser.gate.log = trace.and_then(|path| {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path.with_extension("decisions.jsonl"))
            .ok()
            .map(std::sync::Mutex::new)
    });
    let b = Arc::new(browser);
    let rec = |t: Arc<dyn Tool>| playbooks::Recorded::wrap(t, b.clone(), store.clone());
    let mut all: Vec<Arc<dyn Tool>> = extract::tools(b.clone());
    all.extend::<Vec<Arc<dyn Tool>>>(vec![
        rec(Arc::new(Open(b.clone()))),
        Arc::new(Read(b.clone())),
        Arc::new(Screenshot(b.clone())),
        Arc::new(SaveScreenshot(b.clone())),
        rec(Arc::new(Click(b.clone()))),
        Arc::new(visual::ClickPoint(b.clone())),
        rec(Arc::new(Type(b.clone()))),
        rec(Arc::new(Press(b.clone()))),
        Arc::new(Scroll(b.clone())),
        Arc::new(Wait(b.clone())),
        rec(Arc::new(Select(b.clone()))),
        Arc::new(Hover(b.clone())),
        rec(Arc::new(forms::FillForm(b.clone()))),
        Arc::new(playbooks::PlaybookSave(b.clone(), store.clone())),
        Arc::new(playbooks::PlaybookRun(b.clone(), store.clone())),
        Arc::new(pointer::Drag(b.clone())),
        Arc::new(clipboard::Clipboard(b.clone())),
        Arc::new(Dialog(b.clone())),
        Arc::new(tabs::Tabs(b.clone())),
        Arc::new(tabs::ViewTabs(b.clone())),
        Arc::new(history::HistoryList(b.clone())),
        Arc::new(Find(b.clone())),
        Arc::new(Downloads(b.clone())),
        Arc::new(ReadDownload(b.clone(), store.clone())),
        Arc::new(Upload(b.clone())),
        Arc::new(SavePdf(b.clone())),
        Arc::new(SignIn(b.clone())),
        Arc::new(Handoff(b.clone())),
        Arc::new(codes::EmailCode(b.clone(), codes)),
        Arc::new(gate::VerifyTool(b.clone())),
        rec(Arc::new(History(b.clone(), NavAction::Back))),
        Arc::new(History(b.clone(), NavAction::Forward)),
        Arc::new(History(b.clone(), NavAction::Reload)),
    ]);
    all.into_iter().map(|t| NotOnAppPages::wrap(t, b.clone())).collect()
}

// ------------------------------------------------ the app's own pages (H1.4)

/// Keeps the agent off the app's own pages (`unibrow://home/`): they're
/// the user's controls, and a page can't tell the agent's clicks from the
/// user's, so the check is here. Tools that act on the page that's open
/// refuse there, and no tool opens one.
struct NotOnAppPages {
    inner: Arc<dyn Tool>,
    b: Arc<Browser>,
}

const ON_APP_PAGE: &str = "This tab is the app's home page, which is the user's, not a website. Open a site first \
                           (browser_open), or use history_search and the focus tools to see where the user has been.";

impl NotOnAppPages {
    fn wrap(inner: Arc<dyn Tool>, b: Arc<Browser>) -> Arc<dyn Tool> {
        Arc::new(Self { inner, b })
    }
}

/// Whether `tool` called with `input` acts on (or reads) the page that's
/// open, rather than opening another one or working elsewhere.
fn acts_on_open_page(tool: &str, input: &Value) -> bool {
    match tool {
        "browser_open" | "browser_tabs" | "browser_back" | "browser_forward" | "browser_reload" | "browser_wait"
        | "browser_history_list" | "browser_downloads" | "browser_read_download" | "browser_compare" | "browser_view_tabs"
        | "playbook_run"
        | "playbook_save" => false,
        "browser_extract" | "browser_gather" => input["url"].as_str().is_none_or(|u| u.trim().is_empty()),
        _ => true,
    }
}

/// Whether `input` names one of the app's pages as an address.
fn names_app_page(input: &Value) -> bool {
    match input {
        Value::String(s) => crate::app_pages::is_app_page(s.trim()),
        Value::Array(a) => a.iter().any(names_app_page),
        Value::Object(o) => o.values().any(names_app_page),
        _ => false,
    }
}

impl Tool for NotOnAppPages {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn description(&self) -> &'static str {
        self.inner.description()
    }
    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }
    fn effect(&self) -> Effect {
        self.inner.effect()
    }
    fn describe_call(&self, input: &Value) -> String {
        self.inner.describe_call(input)
    }
    fn counterparties(&self, input: &Value) -> Vec<String> {
        self.inner.counterparties(input)
    }
    fn site_acted_on(&self, input: &Value) -> BoxFuture<'static, Option<String>> {
        self.inner.site_acted_on(input)
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(injection::guard(self.inner.call(input)))
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let (inner, b) = (self.inner.clone(), self.b.clone());
        Box::pin(async move {
            if names_app_page(&input) {
                return Err("The app's own pages (unibrow://) are the user's; the agent doesn't open them.".into());
            }
            if acts_on_open_page(inner.name(), &input) {
                let url = b.state().await.map(|s| s.url).unwrap_or_default();
                if crate::app_pages::is_app_page(&url) {
                    return Err(ON_APP_PAGE.into());
                }
            }
            injection::guard(inner.call_with(input, ctx)).await
        })
    }
}

// ------------------------------------------------------------- helpers

struct Browser {
    bridge: BrowserBridge,
    /// Out-of-process frames seen in the outline (refs like `f2e45`).
    frames: std::sync::Mutex<frames::FrameRegistry>,
    /// The outline the agent last saw, to say what an action changed.
    last_seen: std::sync::Mutex<Option<Snapshot>>,
    /// The agent's own clipboard (browser_clipboard). Never the system one.
    clipboard: std::sync::Mutex<Option<String>>,
    /// Jev's judgment of actions before they run (6.8).
    gate: gate::Gate,
    /// What each site showed about being signed in, this run (5.5).
    sessions: session::Sessions,
}

/// Checks to make after an action (7.1), and what the tool already found.
#[derive(Default)]
struct Verify {
    /// Lines already worked out: retries made, a click that did nothing.
    lines: Vec<String>,
    /// The tool already waited for the page to settle.
    settled: bool,
    /// Fields typed into: (field, its ref, the text), read back afterwards.
    typed: Vec<(Element, String, String)>,
    /// A submit happened: from this element (None: the focused one), and
    /// the URL before it.
    form: Option<(Option<Element>, String)>,
    /// Ask Jev whether the action took effect (6.9): what was done
    /// ("clicking button “Place order”"), what it was expected to do, and
    /// the URL before. Set for actions the user approved and ones with an
    /// `expect`.
    judge: Option<(String, String, String)>,
}

/// A page outline as the agent saw it.
#[derive(Clone)]
struct Snapshot {
    url: String,
    title: String,
    lines: Vec<String>,
}

#[derive(Clone)]
struct Element {
    backend_id: i64,
    role: String,
    name: String,
    /// Out-of-process frame the element is in (None: the page's process).
    frame: Option<u32>,
}

impl Element {
    fn label(&self) -> String {
        match (self.role.is_empty(), self.name.is_empty()) {
            (false, false) => format!("{} \"{}\"", self.role, self.name),
            (false, true) => self.role.clone(),
            (true, false) => format!("\"{}\"", self.name),
            (true, true) => Browser::ref_text(self),
        }
    }
}

fn site(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_else(|| "this page".into())
}

fn arg_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input[key].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("Invalid input: `{key}` is required"))
}

fn check_keys(input: &Value, allowed: &[&str]) -> Result<(), String> {
    if !(input.is_object() || input.is_null()) {
        return Err("Invalid input: expected an object".into());
    }
    for k in input.as_object().into_iter().flat_map(|o| o.keys()) {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("Invalid input: unknown field `{k}`"));
        }
    }
    Ok(())
}

impl Browser {
    fn new(bridge: BrowserBridge) -> Self {
        Self {
            bridge,
            frames: Default::default(),
            last_seen: Default::default(),
            clipboard: Default::default(),
            gate: Default::default(),
            sessions: Default::default(),
        }
    }

    /// Asks the gate (6.8) what `action` on this element would do. `worded`
    /// says whether the word rules already ask. Quick, and nothing without
    /// a saved key.
    async fn assess(&self, action: &str, role: &str, name: &str, probe: &Probe, worded: bool) -> gate::Assessment {
        if !self.gate.available() {
            return gate::Assessment::none("no Jev key saved");
        }
        let st = match self.state().await {
            Ok(st) => st,
            Err(e) => return gate::Assessment::none(e),
        };
        self.gate.assess(gate::Target { action, role, name, probe, url: &st.url, title: &st.title }, worded).await
    }

    async fn state(&self) -> Result<PageState, String> {
        self.bridge.state().await
    }

    /// The page outline.
    async fn outline(&self, from_line: usize, max_chars: usize) -> Result<String, String> {
        Ok(self.outline_with_snapshot(from_line, max_chars).await?.0)
    }

    /// The page outline, and the snapshot it was made from (None while a
    /// dialog is open). The snapshot becomes what the agent last saw.
    async fn outline_with_snapshot(&self, from_line: usize, max_chars: usize) -> Result<(String, Option<Snapshot>), String> {
        // While a JavaScript dialog is open the page is frozen; asking it
        // anything would hang, and the dialog is what matters.
        let st = self.state().await?;
        if let Some(d) = st.dialog {
            return Ok((dialog_notice(&d), None));
        }
        // A crashed page has nothing to read, and while a site waits for an
        // HTTP sign-in the old page is still showing: say so plainly.
        if st.crashed || st.auth.is_some() {
            let text = format!(
                "Page: {}\nURL: {}\nProblem: {}.\n",
                if st.title.is_empty() { "(untitled)" } else { &st.title },
                st.url,
                st.load_error.unwrap_or_default()
            );
            return Ok((text, None));
        }
        let model = self.page_model().await?;
        let st = self.state().await?;
        let snap = Snapshot { url: st.url.clone(), title: st.title.clone(), lines: model.lines.clone() };
        // The page the agent came from, for the session note (5.5).
        let doc = |u: &str| u.split('#').next().unwrap_or("").to_string();
        let before = self
            .last_seen
            .lock()
            .ok()
            .and_then(|l| l.as_ref().map(|s| s.url.clone()))
            .filter(|u| doc(u) != doc(&st.url));
        if let Ok(mut last) = self.last_seen.lock() {
            *last = Some(snap.clone());
        }
        let notes = format!(
            "{}{}",
            st.tab_note.as_ref().map(|n| format!("{n}\n")).unwrap_or_default(),
            self.page_notes(&st.url, before.as_deref()).await
        );
        let mut out = format!(
            "Page: {}\nURL: {}\n{}{}{}{} actionable elements. Refs like [e123] can be passed to browser_click / browser_type.\n\n",
            if st.title.is_empty() { "(untitled)" } else { &st.title },
            st.url,
            if st.loading { "Still loading.\n" } else { "" },
            st.load_error.as_ref().map(|e| format!("The page failed to load: {e}\n")).unwrap_or_default(),
            notes,
            model.interactive,
        );
        if model.lines.is_empty() {
            out.push_str("(The page has no readable content yet. Try browser_wait or browser_screenshot.)\n");
        } else {
            out.push_str(&model.render(from_line, max_chars));
        }
        Ok((out, Some(snap)))
    }

    /// What changed since the agent last looked (roadmap 1.2), as a short
    /// "Changes:" section; empty when there's nothing to compare with.
    fn changes_since(before: Option<&Snapshot>, after: Option<&Snapshot>) -> String {
        let (Some(b), Some(a)) = (before, after) else { return String::new() };
        let mut out = String::from("Changes since you last looked at the page:\n");
        if b.url != a.url {
            out.push_str(&format!("URL: {} → {}\n", b.url, a.url));
        }
        if b.title != a.title {
            out.push_str(&format!("Title: “{}” → “{}”\n", b.title, a.title));
        }
        let doc = |u: &str| u.split('#').next().unwrap_or("").to_string();
        if doc(&b.url) != doc(&a.url) {
            out.push_str("A different page is showing now; read the outline below.\n");
            return out;
        }
        let c = page_model::diff(&b.lines, &a.lines);
        if c.is_empty() {
            out.push_str("Nothing on the page changed.\n");
        } else if c.mostly_new() {
            out.push_str(&format!(
                "Much of the page changed ({} lines added, {} removed); the outline below has all of it.\n",
                c.added.len(),
                c.removed.len()
            ));
        } else {
            out.push_str(&c.render(CHANGES_LINES, CHANGES_CHARS));
        }
        out
    }

    /// Waits until the page has stopped loading (or `timeout` passes).
    async fn settle(&self, timeout: Duration) {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let start = Instant::now();
        while start.elapsed() < timeout {
            let st = self.state().await.unwrap_or_default();
            if st.dialog.is_some() || st.crashed || st.auth.is_some() {
                return;
            }
            let loading = st.loading;
            let ready = self
                .bridge
                .cdp("Runtime.evaluate", json!({"expression": "document.readyState", "returnByValue": true}))
                .await
                .ok()
                .and_then(|r| r["result"]["value"].as_str().map(str::to_string));
            if !loading && ready.as_deref() == Some("complete") {
                self.network_quiet(timeout.saturating_sub(start.elapsed())).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// After load, waits until the page stops fetching (no new resource
    /// entries across two checks), so content loaded by scripts is there
    /// before the agent reads the page. (Roadmap 7.2.)
    async fn network_quiet(&self, budget: Duration) {
        let start = Instant::now();
        let budget = budget.min(Duration::from_secs(4));
        let count = || async {
            self.bridge
                .cdp(
                    "Runtime.evaluate",
                    json!({"expression": "performance.getEntriesByType('resource').length", "returnByValue": true}),
                )
                .await
                .ok()
                .and_then(|r| r["result"]["value"].as_i64())
        };
        let mut last = count().await;
        let mut stable = 0;
        while start.elapsed() < budget && stable < 2 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let now = count().await;
            if now == last { stable += 1 } else { stable = 0 }
            last = now;
        }
    }

    /// JPEG of the viewport. `scale` < 1 for trace thumbnails.
    async fn screenshot(&self, quality: u32, scale: f64) -> Result<ToolImage, String> {
        let st = self.state().await?;
        let mut params = json!({"format": "jpeg", "quality": quality, "captureBeyondViewport": false});
        if scale < 1.0 {
            // The clip is in page coordinates: start where the page is
            // scrolled to, or a scrolled page gives a picture of its top.
            let at = self
                .bridge
                .cdp("Runtime.evaluate", json!({"expression": "[visualViewport.pageLeft, visualViewport.pageTop]", "returnByValue": true}))
                .await
                .ok()
                .and_then(|r| r["result"]["value"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>()));
            let (x, y) = match at.as_deref() {
                Some([x, y]) => (*x, *y),
                _ => (0.0, 0.0),
            };
            params["clip"] = json!({"x": x, "y": y, "width": st.width.max(1), "height": st.height.max(1), "scale": scale});
        }
        // Sensitive fields are masked as dots for the capture (6.4).
        let data = self.capture_masked(params).await?;
        Ok(ToolImage { mime: "image/jpeg".into(), base64: data })
    }

    /// The page after an action: outline for the model, thumbnail for the trace.
    async fn after_action(&self, what: String, summary: String) -> ToolResult {
        self.after_action_expecting(what, summary, None).await
    }

    /// Like [`Browser::after_action`], also checking that `expect` text
    /// appeared (roadmap 7.1: act, then verify).
    async fn after_action_expecting(&self, what: String, summary: String, expect: Option<String>) -> ToolResult {
        self.after_action_full(what, summary, expect, Verify::default()).await
    }

    /// The page after an action, with its checks (7.1): `verify` carries
    /// lines the tool already worked out (retries, a dead click) and what
    /// to check once the page has settled (fields typed into, a submit).
    async fn after_action_full(&self, what: String, summary: String, expect: Option<String>, verify: Verify) -> ToolResult {
        if !verify.settled {
            self.settle(Duration::from_secs(10)).await;
        }
        let mut lines = verify.lines;
        for (el, r, text) in &verify.typed {
            lines.extend(self.typed_check(el, r, text).await);
        }
        if let Some((el, url_before)) = &verify.form {
            lines.extend(self.form_check(el.as_ref(), url_before).await);
        }
        if let Some(e) = expect.as_deref().filter(|e| !e.trim().is_empty()) {
            lines.push(self.check_expect(e).await);
        }
        let before = self.last_seen.lock().ok().and_then(|l| l.clone());
        let (page, after) = self
            .outline_with_snapshot(0, AFTER_ACTION_CHARS)
            .await
            .unwrap_or_else(|e| (format!("(couldn't read the page: {e})"), None));
        let changes = Self::changes_since(before.as_ref(), after.as_ref());
        // Verify (6.9): Jev reads the page after an approved action and says
        // whether it took effect, failed, or can't be told yet.
        let mut verification = None;
        if let Some((action, expected, url_before)) = verify.judge.filter(|_| self.gate.available()) {
            let st = self.state().await.unwrap_or_default();
            let evidence = if changes.is_empty() { page.clone() } else { changes.clone() };
            let outcome = self
                .gate
                .verify(gate::Check {
                    action: &action,
                    expected: &expected,
                    url_before: &url_before,
                    url_after: &st.url,
                    title_after: &st.title,
                    changes: &evidence,
                    checks: &lines,
                })
                .await;
            if outcome.answered() {
                verification = Some(match outcome.verdict() {
                    gate::Verdict::Failed => router::Verification::Failed("The page reported a failure".into()),
                    gate::Verdict::Succeeded if !changes.is_empty() => {
                        router::Verification::Confirmed("Page change and positive verification".into())
                    }
                    _ => router::Verification::Pending,
                });
                lines.push(outcome.line(&action));
            }
        }
        let what = if lines.is_empty() { what } else { format!("{what}\n{}", lines.join("\n")) };
        let dialog_open = self.state().await.map(|s| s.dialog.is_some()).unwrap_or(false);
        // A frozen page can't produce a screenshot.
        let evidence = if dialog_open { Vec::new() } else { self.screenshot(55, 0.5).await.into_iter().collect() };
        let changes = if changes.is_empty() { String::new() } else { format!("\n\n{changes}") };
        Ok(ToolOutput { verification, content: format!("{what}{changes}\n\n{page}"), summary, evidence, ..Default::default() })
    }

    async fn element(&self, r: &str) -> Result<Element, String> {
        let (frame, backend_id) = self.parse_any_ref(r)?;
        let probe = Element { backend_id, role: String::new(), name: String::new(), frame };
        let ax = self
            .cdp_el(&probe, "Accessibility.getPartialAXTree", json!({"backendNodeId": backend_id, "fetchRelatives": false}))
            .await
            .map_err(|_| format!("[{r}] is no longer on the page. Call browser_read for fresh refs."))?;
        let (role, mut name) = describe_single(ax["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[])).unwrap_or_default();
        if name.is_empty() && matches!(role.as_str(), "group" | "generic" | "") {
            // A plain box (a draggable card): call it by its text.
            let text = self
                .call_on(&probe, "function(){ return (this.innerText || '').trim().replace(/\\s+/g, ' ').slice(0, 60); }")
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            name = text;
        }
        Ok(Element { backend_id, role, name, frame })
    }

    /// Scrolls the element into view and returns its box in viewport CSS pixels.
    async fn rect(&self, el: &Element) -> Result<Rect, String> {
        if el.frame.is_some() {
            self.scroll_frame_into_view(el.frame).await;
        }
        let _ = self.cdp_el(el, "DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": el.backend_id})).await;
        let (ox, oy) = self.frame_offset(el.frame).await?;
        let bm = self
            .cdp_el(el, "DOM.getBoxModel", json!({"backendNodeId": el.backend_id}))
            .await
            .map_err(|_| format!("{} isn't visible on the page.", el.label()))?;
        let q: Vec<f64> = bm["model"]["border"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        if q.len() < 8 {
            return Err(format!("{} has no size on the page.", el.label()));
        }
        let xs = [q[0], q[2], q[4], q[6]];
        let ys = [q[1], q[3], q[5], q[7]];
        let (x0, x1) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
        let (y0, y1) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
        Ok(Rect { x: x0 + ox, y: y0 + oy, width: x1 - x0, height: y1 - y0 })
    }

    /// Sends a command that might make the page open a dialog (a click or a
    /// key). Returns Ok(false) if a dialog opened before Chromium answered:
    /// the page is then frozen and the command finishes once the dialog is
    /// answered.
    async fn cdp_watch(&self, method: &str, params: Value) -> Result<bool, String> {
        let fut = self.bridge.cdp(method, params);
        tokio::pin!(fut);
        loop {
            tokio::select! {
                r = &mut fut => return r.map(|_| true),
                _ = tokio::time::sleep(Duration::from_millis(150)) => {
                    if self.state().await.map(|s| s.dialog.is_some()).unwrap_or(false) {
                        return Ok(false);
                    }
                }
            }
        }
    }

    /// A full click at (x, y). Returns false if a dialog interrupted it.
    async fn click_at(&self, x: f64, y: f64, button: &str, clicks: u32) -> Result<bool, String> {
        self.mouse("mouseMoved", x, y, "none", 0).await?;
        for n in 1..=clicks {
            let ev = json!({"type": "mousePressed", "x": x, "y": y, "button": button, "clickCount": n});
            if !self.cdp_watch("Input.dispatchMouseEvent", ev).await? {
                return Ok(false);
            }
            let ev = json!({"type": "mouseReleased", "x": x, "y": y, "button": button, "clickCount": n});
            if !self.cdp_watch("Input.dispatchMouseEvent", ev).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Insert a line break without sending Enter. Chromium's editing
    /// command delivers beforeinput to rich editors that maintain a model.
    async fn line_break(&self, rich: bool) -> Result<(), String> {
        if rich {
            self.bridge
                .cdp("Input.dispatchKeyEvent", json!({"type": "rawKeyDown", "commands": ["InsertLineBreak"]}))
                .await?;
            return self.bridge.cdp("Input.dispatchKeyEvent", json!({"type": "keyUp"})).await.map(|_| ());
        }
        self.bridge.cdp("Input.insertText", json!({"text": "\n"})).await.map(|_| ())
    }

    async fn mouse(&self, kind: &str, x: f64, y: f64, button: &str, clicks: u32) -> Result<(), String> {
        self.bridge
            .cdp(
                "Input.dispatchMouseEvent",
                json!({"type": kind, "x": x, "y": y, "button": button, "clickCount": clicks}),
            )
            .await
            .map(|_| ())
    }

    /// Runs `function` with the element as `this`.
    async fn call_on(&self, el: &Element, function: &str) -> Result<Value, String> {
        self.call_on_with(el, function, Vec::new()).await
    }

    /// Like [`Browser::call_on`], passing `args` (JSON values) to the function.
    async fn call_on_with(&self, el: &Element, function: &str, args: Vec<Value>) -> Result<Value, String> {
        let node = self.cdp_el(el, "DOM.resolveNode", json!({"backendNodeId": el.backend_id})).await?;
        let object_id = node["object"]["objectId"].as_str().ok_or("element has no handle")?.to_string();
        let args: Vec<Value> = args.into_iter().map(|v| json!({"value": v})).collect();
        let r = self
            .cdp_el(
                el,
                "Runtime.callFunctionOn",
                json!({"objectId": object_id, "functionDeclaration": function, "arguments": args, "returnByValue": true}),
            )
            .await;
        let _ = self.cdp_el(el, "Runtime.releaseObject", json!({"objectId": object_id})).await;
        let r = r?;
        if let Some(e) = r["exceptionDetails"].as_object() {
            let msg = e.get("exception").and_then(|x| x["description"].as_str()).unwrap_or("script error");
            return Err(msg.lines().next().unwrap_or("script error").to_string());
        }
        Ok(r["result"]["value"].clone())
    }

    /// Things the agent should know before acting: a sign-in form (and
    /// whether a saved login exists), an ended session (5.5), a
    /// verification-code field, a CAPTCHA. `before` is the page the agent
    /// came from, when this is a different one.
    async fn page_notes(&self, url: &str, before: Option<&str>) -> String {
        let probe = r#"(() => {
  const vis = e => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const pw = Array.from(document.querySelectorAll('input[type=password]')).some(vis);
  const otp = Array.from(document.querySelectorAll('input[autocomplete="one-time-code" i], input[name*="otp" i], input[id*="otp" i]')).some(vis)
    || /verification code|security code|enter the code|2-step|two-factor|authenticator/i.test(document.body ? document.body.innerText.slice(0, 5000) : '');
  const captcha = !!document.querySelector('iframe[src*="recaptcha"], iframe[src*="hcaptcha"], iframe[src*="challenges.cloudflare"], .g-recaptcha, .h-captcha, .cf-turnstile')
    || /verify you are (a )?human|i'm not a robot|are you a robot/i.test(document.body ? document.body.innerText.slice(0, 5000) : '');
  const cookie = Array.from(document.querySelectorAll('[id*="cookie" i], [class*="cookie" i], [id*="consent" i], [class*="consent" i], [aria-label*="cookie" i]'))
    .some(e => vis(e) && e.querySelector('button, a[role="button"]') && /accept|reject|agree|allow|necessary/i.test(e.innerText || ''));
  // Most of the screen drawn rather than written (a map, a canvas app):
  // the outline can't show it.
  const shown = e => { const r = e.getBoundingClientRect();
    return Math.max(0, Math.min(r.right, innerWidth) - Math.max(r.left, 0)) * Math.max(0, Math.min(r.bottom, innerHeight) - Math.max(r.top, 0)); };
  const drawn = Array.from(document.querySelectorAll('canvas, svg, iframe[src*="map" i]'))
    .reduce((m, e) => Math.max(m, shown(e)), 0) / Math.max(1, innerWidth * innerHeight);
  const visual = drawn >= 0.3;
  return JSON.stringify({pw, otp, captcha, cookie, visual});
})()"#;
        let v: Value = self
            .bridge
            .cdp("Runtime.evaluate", json!({"expression": probe, "returnByValue": true}))
            .await
            .ok()
            .and_then(|r| r["result"]["value"].as_str().and_then(|s| serde_json::from_str(s).ok()))
            .unwrap_or(Value::Null);
        injection::scan(self, None, url).await;
        let mut notes = String::new();
        // A permission request waits for the user (4.2); the agent can't answer it.
        if let Some(p) = self.state().await.ok().and_then(|s| s.permission_prompt) {
            notes.push_str(&format!(
                "The site is waiting for a permission ({p}). Only the user can answer it, on the card over the page; \
                 you can't. Tell the user if the task needs it.\n"
            ));
        }
        if v["cookie"].as_bool().unwrap_or(false) {
            notes.push_str("A cookie consent banner is showing. If it's in the way, prefer “Reject” or “Necessary only”; don't accept tracking for the user.\n");
        }
        if v["visual"].as_bool().unwrap_or(false) {
            notes.push_str(
                "Much of this page is drawn (a map, canvas or chart), which this outline can't show. Use \
                 browser_screenshot to see it, browser_hover with x and y to hover, or browser_click_point to \
                 click. Check the screenshot afterwards.\n",
            );
        }
        if v["captcha"].as_bool().unwrap_or(false) {
            notes.push_str("This page shows a CAPTCHA or bot check. Don't try to solve it: use browser_handoff to ask the user.\n");
        }
        if v["otp"].as_bool().unwrap_or(false) {
            notes.push_str(
                "This page asks for a verification code. If the site emailed it, use browser_email_code: it shows the \
                 code to the user to paste. For codes by text message or an app, use browser_handoff.\n",
            );
        }
        // Sign-in forms, ended sessions, and being signed in (5.5).
        notes.push_str(&self.session_note(url, before).await);
        notes
    }

    /// Waits up to 5 s for `text` to be on the page and says whether it is.
    async fn check_expect(&self, text: &str) -> String {
        let expr = format!(
            "(document.body ? document.body.innerText : '').toLowerCase().includes({})",
            serde_json::to_string(&text.to_lowercase()).unwrap_or_default()
        );
        let start = Instant::now();
        loop {
            if self.state().await.map(|s| s.dialog.is_some()).unwrap_or(false) {
                return format!("Expected “{text}”: can't check while a dialog is open.");
            }
            let found = self
                .bridge
                .cdp("Runtime.evaluate", json!({"expression": expr, "returnByValue": true}))
                .await
                .ok()
                .and_then(|r| r["result"]["value"].as_bool())
                .unwrap_or(false);
            if found {
                return format!("Expected “{text}”: found on the page.");
            }
            if start.elapsed() > Duration::from_secs(5) {
                return format!("Expected “{text}”: NOT on the page. The action may not have worked; check before going on.");
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn probe_object(&self, object_id: &str) -> Probe {
        self.probe_object_in(None, object_id).await
    }

    async fn probe_object_in(&self, session: Option<&str>, object_id: &str) -> Probe {
        self.cdp_in(
                session,
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": PROBE_FN,
                    "arguments": [{"value": SENSITIVE_SELECTOR}],
                    "returnByValue": true,
                }),
            )
            .await
            .map(|r| Probe::from(&r["result"]["value"]))
            .unwrap_or_default()
    }

    async fn probe(&self, el: &Element) -> Probe {
        let session = match self.route(el.frame) {
            Ok(r) => r.map(|r| r.session),
            Err(_) => return Probe::default(),
        };
        match self.cdp_in(session.as_deref(), "DOM.resolveNode", json!({"backendNodeId": el.backend_id})).await {
            Ok(n) => match n["object"]["objectId"].as_str() {
                Some(id) => self.probe_object_in(session.as_deref(), id).await,
                None => Probe::default(),
            },
            Err(_) => Probe::default(),
        }
    }

    /// The element that has keyboard focus.
    async fn probe_focused(&self) -> Probe {
        match self.bridge.cdp("Runtime.evaluate", json!({"expression": FOCUSED_JS})).await {
            Ok(r) => match r["result"]["objectId"].as_str() {
                Some(id) => self.probe_object(id).await,
                None => Probe::default(),
            },
            Err(_) => Probe::default(),
        }
    }

    /// Asks the user before an action that commits, showing the form's
    /// values and a screenshot. Returns an error if they decline. (6.2)
    async fn confirm_with(
        &self,
        ctx: &ToolContext,
        action: String,
        why: String,
        probe: &Probe,
        judged: Option<&gate::Assessment>,
    ) -> Result<terms::Terms, String> {
        let terms = terms::Terms::read(self).await?;
        let st = self.state().await?;
        let place = site(&st.url);
        let shot = self.screenshot(70, 1.0).await.ok();
        let values = probe.summary();
        let description = if values.is_empty() {
            format!("{action} on {place}\n{}", st.url)
        } else {
            format!("{action} on {place}\n{}\n\n{values}", st.url)
        };
        // Spending guard (6.6): purchases carry their amount to the card.
        let buys = spend::is_purchase(&action, probe) || probe.charges() || judged.is_some_and(|j| j.purchase());
        ctx.approver.checkout(if buys { st.url.clone() } else { String::new() }, if buys { terms.history() } else { String::new() });
        let purchase = if buys { Some(spend::detect(self, &action, probe).await) } else { None };
        let reason = match judged.filter(|j| j.answered()) {
            Some(j) => format!("{why} on {place} · {}", j.note()),
            None => format!("{why} on {place}"),
        };
        let ok = ctx
            .approver
            .approve_request(router::ApprovalRequest {
                tool: "browser_click",
                description,
                reason,
                counterparties: vec![place],
                image: shot,
                purchase,
            })
            .await;
        if ok { Ok(terms) } else { Err(format!("The user declined: {action}.")) }
    }

    async fn key(&self, key: &KeySpec, modifiers: i64) -> Result<(), String> {
        let mut down = json!({
            "type": if key.text.is_some() && modifiers & !8 == 0 { "keyDown" } else { "rawKeyDown" },
            "key": key.key, "code": key.code, "windowsVirtualKeyCode": key.vk, "modifiers": modifiers,
        });
        if let Some(t) = key.text.as_ref().filter(|_| modifiers & !8 == 0) {
            down["text"] = json!(t);
            down["unmodifiedText"] = json!(t);
        }
        if !self.cdp_watch("Input.dispatchKeyEvent", down).await? {
            return Ok(()); // a dialog opened; its card says what happened
        }
        self.cdp_watch(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": key.key, "code": key.code, "windowsVirtualKeyCode": key.vk, "modifiers": modifiers}),
        )
        .await
        .map(|_| ())
    }
}

// --------------------------------------------------------------- keys

struct KeySpec {
    key: String,
    code: String,
    vk: i64,
    text: Option<String>,
}

const MOD_ALT: i64 = 1;
const MOD_CTRL: i64 = 2;
const MOD_META: i64 = 4;
const MOD_SHIFT: i64 = 8;

/// Parses "Enter", "Control+a", "Shift+Tab", "Meta+Shift+K" into a key and
/// a CDP modifier mask.
fn parse_keys(combo: &str) -> Result<(KeySpec, i64), String> {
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

// -------------------------------------------------------------- tools

macro_rules! browser_tool {
    ($ty:ident) => {
        pub struct $ty(Arc<Browser>);
    };
}
browser_tool!(Open);
browser_tool!(Read);
browser_tool!(Screenshot);
browser_tool!(Click);
browser_tool!(Type);
browser_tool!(Press);
browser_tool!(Scroll);
browser_tool!(Wait);
browser_tool!(Select);
browser_tool!(Hover);
browser_tool!(Dialog);
browser_tool!(Find);
browser_tool!(Downloads);
/// Reads files from the workspace (downloads, saved PDFs); needs no browser access.
pub struct ReadDownload(Arc<Browser>, Arc<browsing::Browsing>);
browser_tool!(Upload);
browser_tool!(SavePdf);
browser_tool!(SaveScreenshot);
browser_tool!(SignIn);
browser_tool!(Handoff);
pub struct History(Arc<Browser>, NavAction);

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

// browser_screenshot is in tools/screenshot.rs.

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
                "button" | "menuitem" | "img" | "image" | "generic" | "" => has_word(&el.name, COMMIT_WORDS),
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
            let verify = Verify { form: in_form.then(|| (None, url_before)), judge, ..Default::default() };
            b.after_action_full(what, format!("pressed {combo}"), expect, verify).await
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

impl Tool for Wait {
    fn name(&self) -> &'static str {
        "browser_wait"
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

fn dialog_notice(d: &crate::DialogInfo) -> String {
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
                    .approve(
                        "browser_click",
                        format!("Press OK on: \"{}\"\n{}", d.message, st.url),
                        format!("The page is asking to confirm something that may not be undoable on {place}"),
                        vec![place],
                        None,
                    )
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

impl Browser {
    /// Read the agent's main frame without calling page-defined globals.
    /// If navigation invalidates the context, fail rather than running in
    /// the page's default world or reporting a misleading zero matches.
    async fn isolated_read(&self, expression: &str) -> Result<Value, String> {
        isolated_page_read(&self.bridge, expression).await
    }

    async fn find_text(&self, text: &str, copy: bool) -> Result<Value, String> {
        let script = include_str!("tools/find.js");
        self.isolated_read(&format!("({script})({}, {}, {copy})", json!(text), json!(SENSITIVE_SELECTOR))).await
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
fn read_download_text(path: &std::path::Path, max_chars: usize) -> Result<String, String> {
    use std::io::Read;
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

/// Finds the visible username (`kind` = "user") or password field.
const LOGIN_FIELD_JS: &str = r#"(kind) => {
  const vis = e => { const r = e.getBoundingClientRect(); const s = getComputedStyle(e); return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && !e.disabled; };
  const pw = Array.from(document.querySelectorAll('input[type=password]')).find(vis) || null;
  if (kind === 'pw') return pw;
  const sel = 'input[autocomplete~="username" i], input[autocomplete~="email" i], input[type=email], input[name*="user" i], input[name*="login" i], input[name*="email" i], input[id*="user" i], input[id*="email" i], input[id*="login" i]';
  const ok = e => vis(e) && !['password', 'hidden', 'submit', 'checkbox', 'radio'].includes((e.type || '').toLowerCase());
  let user = Array.from(document.querySelectorAll(sel)).find(ok) || null;
  if (!user && pw && pw.form) user = Array.from(pw.form.querySelectorAll('input[type=text], input:not([type])')).find(ok) || null;
  return user;
}"#;

impl Browser {
    /// Backend id of the visible username or password field, if any.
    async fn login_field(&self, kind: &str) -> Option<i64> {
        let expr = format!("({LOGIN_FIELD_JS})({})", serde_json::to_string(kind).ok()?);
        let r = self.bridge.cdp("Runtime.evaluate", json!({"expression": expr})).await.ok()?;
        let object_id = r["result"]["objectId"].as_str()?.to_string();
        let d = self.bridge.cdp("DOM.describeNode", json!({"objectId": object_id})).await.ok()?;
        d["node"]["backendNodeId"].as_i64()
    }

    /// Focuses a field, selects what's in it, and types `text` over it.
    /// Used for vault values: the text goes to Chromium, never to a model.
    async fn fill(&self, backend_id: i64, text: &str) -> Result<(), String> {
        self.bridge.cdp("DOM.focus", json!({"backendNodeId": backend_id})).await?;
        let el = Element { backend_id, role: String::new(), name: String::new(), frame: None };
        // Insert goes to whatever has focus: only type if it's this field.
        let focused = self
            .call_on(
                &el,
                "function(){ if (typeof this.select === 'function') this.select(); \
                 return (this.getRootNode().activeElement || document.activeElement) === this; }",
            )
            .await;
        if focused != Ok(Value::Bool(true)) {
            return Err("Couldn't put the cursor in the sign-in field, so nothing was typed.".into());
        }
        self.bridge.cdp("Input.insertText", json!({"text": text})).await.map(|_| ())
    }
}

impl Tool for SignIn {
    fn name(&self) -> &'static str {
        "browser_sign_in"
    }
    fn description(&self) -> &'static str {
        "Fill the sign-in form on the current page with a login the user saved in the app. You never see the \
         password; the app types it. Only works on the site the login was saved for. Pass username when the \
         site has more than one saved login. Then click the page's sign-in button (that asks the user first). \
         For two-step sign-ins, call it again on the password page."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"username": {"type": "string", "description": "Which saved login, if there are several."}},
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn site_acted_on(&self, _: &Value) -> BoxFuture<'static, Option<String>> {
        scope::current_site(&self.0)
    }
    fn describe_call(&self, _: &Value) -> String {
        "Fill a saved login".into()
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["username"])?;
            let st = b.state().await?;
            let parsed = url::Url::parse(&st.url).ok();
            let host = parsed.as_ref().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
            // Passwords only go over encrypted connections (the local test
            // server aside).
            let local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
            if parsed.as_ref().map(|u| u.scheme()) != Some("https") && !local {
                return Err(format!(
                    "{} isn't a secure (https) page, so the app won't type a saved login into it. Ask the user to sign in (browser_handoff).",
                    site(&st.url)
                ));
            }
            let saved = crate::vault::for_host(&host);
            let login = match (input["username"].as_str(), saved.len()) {
                (_, 0) => {
                    return Err(format!(
                        "There's no saved login for {}. Ask the user to sign in (browser_handoff), or to save a login in the Focus tab.",
                        site(&st.url)
                    ))
                }
                (Some(u), _) => saved
                    .iter()
                    .find(|l| l.username.eq_ignore_ascii_case(u))
                    .cloned()
                    .ok_or_else(|| format!("No saved login “{u}” for this site."))?,
                (None, 1) => saved[0].clone(),
                (None, _) => {
                    let names: Vec<&str> = saved.iter().map(|l| l.username.as_str()).collect();
                    return Err(format!("Several saved logins for this site: {}. Say which username.", names.join(", ")));
                }
            };
            let user_field = b.login_field("user").await;
            let pw_field = b.login_field("pw").await;
            if user_field.is_none() && pw_field.is_none() {
                return Err("There's no sign-in form on this page.".into());
            }
            let mut filled = Vec::new();
            if let Some(id) = user_field {
                b.fill(id, &login.username).await?;
                filled.push(format!("username ({})", login.username));
            }
            if let Some(id) = pw_field {
                let login2 = login.clone();
                let password = tokio::task::spawn_blocking(move || crate::vault::password(&login2))
                    .await
                    .map_err(|e| e.to_string())??;
                // Reading the keyring takes a moment: make sure the page and
                // its password field are still the ones the login is for.
                let now = b.state().await?.url;
                if now != st.url || b.login_field("pw").await != Some(id) {
                    return Err("The page changed while the saved password was being fetched, so it wasn't typed. \
                                Call browser_sign_in again."
                        .into());
                }
                b.fill(id, &password).await?;
                filled.push("password".to_string());
            }
            let next = if pw_field.is_none() {
                " There's no password field yet: continue to the next step, then call browser_sign_in again."
            } else {
                " Now click the sign-in button."
            };
            b.after_action(
                format!("Filled the saved {} for {}.{next}", filled.join(" and "), login.site),
                format!("filled saved login for {}", login.site),
            )
            .await
        })
    }
}

impl Tool for Handoff {
    fn name(&self) -> &'static str {
        "browser_handoff"
    }
    fn description(&self) -> &'static str {
        "Hand the page to the user for something only they should do: sign in without a saved login, enter a \
         verification or two-factor code, solve a CAPTCHA, or make a choice. Shows them your message and waits \
         until they click Done (up to 15 minutes), then returns the page as it is."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"message": {"type": "string", "description": "What you need them to do, in one sentence."}},
            "required": ["message"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Ask the user: {}", input["message"].as_str().unwrap_or(""))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["message"])?;
            let message = arg_str(&input, "message")?.to_string();
            let done = b.bridge.handoff(message.clone(), Duration::from_secs(15 * 60)).await?;
            if !done {
                return Err(format!("The user chose not to do this now: {message}"));
            }
            b.after_action("The user says they're done.".into(), "user finished handoff".into()).await
        })
    }
}

/// Decodes a base64 image (for saving trace evidence).
pub fn decode_image(img: &ToolImage) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(&img.base64).ok()
}

#[cfg(test)]
mod tests {

    #[test]
    fn app_pages_are_off_limits() {
        assert!(names_app_page(&json!({"url": "unibrow://home/"})));
        assert!(names_app_page(&json!({"urls": ["https://a.com", " UNIBROW://home"]})));
        assert!(!names_app_page(&json!({"url": "https://unibrow.example/"})));
        assert!(acts_on_open_page("browser_click", &json!({"ref": "e1"})));
        assert!(acts_on_open_page("browser_read", &json!({})));
        assert!(acts_on_open_page("browser_extract", &json!({"what": "links"})));
        assert!(!acts_on_open_page("browser_extract", &json!({"url": "https://a.com"})));
        assert!(!acts_on_open_page("browser_open", &json!({"url": "https://a.com"})));
        assert!(!acts_on_open_page("browser_back", &json!({})));
    }

    use super::*;

    #[tokio::test]
    async fn hover_rejects_ambiguous_or_incomplete_targets_before_dispatch() {
        let (bridge, requests) = crate::bridge::channel();
        let hover = Hover(Arc::new(Browser::new(bridge)));
        for input in [
            json!({}), json!({"ref":"e4","x":1,"y":2}), json!({"x":1}), json!({"y":1}),
            json!({"x":"1","y":2}), json!({"x":1,"y":2,"button":"left"}),
        ] {
            let error = hover.call(input).await.unwrap_err();
            assert!(error.starts_with("Invalid input"), "{error}");
        }
        assert!(requests.is_empty());
    }

    #[test]
    fn key_parsing() {
        let (k, m) = parse_keys("Enter").unwrap();
        assert_eq!((k.key.as_str(), k.vk, m), ("Enter", 13, 0));
        let (k, m) = parse_keys("Control+a").unwrap();
        assert_eq!((k.code.as_str(), k.vk, m), ("KeyA", 65, MOD_CTRL));
        let (k, m) = parse_keys("Shift+Tab").unwrap();
        assert_eq!((k.key.as_str(), m), ("Tab", MOD_SHIFT));
        assert!(parse_keys("Hyper+x").is_err());
        assert!(parse_keys("Bogus").is_err());
    }

    #[test]
    fn system_clipboard_shortcuts_are_caught() {
        let blocked = |combo: &str| {
            let (k, m) = parse_keys(combo).unwrap();
            clipboard::clipboard_shortcut(&k.key, m)
        };
        assert!(blocked("Control+v"));
        assert!(blocked("Control+Shift+V"));
        assert!(blocked("Meta+c"));
        assert!(blocked("Control+x"));
        assert!(!blocked("Control+a"));
        assert!(!blocked("v"));
        assert!(!blocked("Shift+V"));
    }

    #[test]
    fn changes_section_reports_url_and_lines() {
        let snap = |url: &str, lines: &[&str]| Snapshot {
            url: url.into(),
            title: "Shop".into(),
            lines: lines.iter().map(|s| s.to_string()).collect(),
        };
        let a = snap("https://shop.test/cart", &["[e1] button \"Add\"", "text \"Cart is empty\""]);
        let b = snap("https://shop.test/cart", &["[e1] button \"Add\"", "text \"1 item\""]);
        let out = Browser::changes_since(Some(&a), Some(&b));
        assert!(out.contains("+ text \"1 item\"") && out.contains("- text \"Cart is empty\""), "{out}");
        let c = snap("https://shop.test/checkout", &["text \"Pay\""]);
        let out = Browser::changes_since(Some(&a), Some(&c));
        assert!(out.contains("URL: https://shop.test/cart → https://shop.test/checkout"), "{out}");
        assert!(out.contains("A different page"), "{out}");
        assert!(Browser::changes_since(None, Some(&a)).is_empty());
        assert!(Browser::changes_since(Some(&a), Some(&a)).contains("Nothing on the page changed"));
    }

    #[test]
    fn commit_words_catch_risky_buttons() {
        let risky = |n: &str| has_word(n, COMMIT_WORDS);
        assert!(risky("Place order"));
        assert!(risky("Send"));
        assert!(risky("Pay $13.98"));
        assert!(!risky("Add payment method"));
        assert!(!risky("Proceed to checkout"));
        assert!(!risky("Accept all cookies"));
        assert!(!risky("Preview"));
        assert!(!risky("Next page"));
        let link = |n: &str| has_word(n, LINK_COMMIT_WORDS);
        assert!(!link("Open checkout in a new tab"));
        assert!(!link("Buy now"));
        assert!(link("Delete account"));
    }
}
