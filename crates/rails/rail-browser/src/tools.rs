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
use router::args::check_keys;
use router::{Effect, Tool, ToolContext, ToolImage, ToolOutput, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

async fn isolated_page_read(bridge: &BrowserBridge, expression: &str) -> Result<Value, String> {
    isolated_read_of(bridge, None, expression).await
}

/// Reads hidden page `page`, or the open one.
async fn isolated_read_of(bridge: &BrowserBridge, page: Option<u32>, expression: &str) -> Result<Value, String> {
    let cdp = |method: &'static str, params: Value| async move {
        match page {
            Some(id) => bridge.bg_cdp(id, method, params).await,
            None => bridge.cdp(method, params).await,
        }
    };
    let tree = cdp("Page.getFrameTree", json!({})).await?;
    let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or("No main frame to read.")?;
    let world = cdp("Page.createIsolatedWorld", json!({"frameId": frame, "worldName": "unibrow"})).await?;
    let ctx = world["executionContextId"].as_i64().ok_or("Couldn't isolate the page read.")?;
    let params = json!({"expression": expression, "contextId": ctx, "returnByValue": true, "timeout": 3000});
    let mut r = cdp("Runtime.evaluate", params).await?;
    if r.get("exceptionDetails").is_some() || r["result"]["value"].is_null() {
        return Err("Couldn't read the page text. Check that the page has finished loading.".into());
    }

    Ok(r["result"]["value"].take())
}

/// The open page's text as a person sees it (see `tools/page_text.js`),
/// read in an isolated world: `{url, title, text, truncated}`, with at
/// most `limit` characters of text. Strict reads and Jev's page answers
/// both use it, so neither sees hidden text, form values or private fields.
async fn visible_text(bridge: &BrowserBridge, limit: usize) -> Result<Value, String> {
    visible_text_of(bridge, None, limit).await
}

async fn visible_text_of(bridge: &BrowserBridge, page: Option<u32>, limit: usize) -> Result<Value, String> {
    isolated_read_of(bridge, page, &format!("({})({limit})", include_str!("tools/page_text.js"))).await
}

/// Characters of a page looked at to tell whether it's private.
const PRIVATE_CHARS: usize = 200_000;

/// What makes the page `text` was read from private, if anything.
async fn why_private(bridge: &BrowserBridge, page: Option<u32>, text: &Value) -> Option<&'static str> {
    let signed_in = isolated_read_of(bridge, page, private_page::SIGNED_IN_JS).await.ok().and_then(|v| v.as_bool());
    private_page::why_private(text["url"].as_str().unwrap_or_default(), text["text"].as_str().unwrap_or_default(), signed_in)
}

/// Characters of page outline returned after an action that left a
/// different page showing.
const AFTER_ACTION_CHARS: usize = 6_000;
/// Characters of outline returned around a change on the same page.
const NEAR_CHANGE_CHARS: usize = 2_500;
/// Outline lines shown ahead of the first changed one, for context.
const LINES_BEFORE_CHANGE: usize = 8;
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
    // The same on sites in Spanish, French, German, Portuguese, Italian
    // and Dutch. Not complete; Jev and the form rule cover what words miss.
    "comprar", "pagar", "enviar", "eliminar", "borrar", "confirmar", "publicar", "reservar", "donar",
    "realizar pedido", "finalizar compra", "suscribirse",
    "acheter", "payer", "envoyer", "supprimer", "confirmer", "publier", "commander", "réserver", "valider",
    "passer la commande", "s abonner",
    "kaufen", "jetzt kaufen", "bezahlen", "senden", "absenden", "löschen", "entfernen", "bestätigen",
    "bestellen", "zahlungspflichtig bestellen", "buchen", "veröffentlichen", "abonnieren", "überweisen",
    "excluir", "apagar", "assinar", "acquista", "acquista ora", "paga", "invia", "elimina", "conferma",
    "pubblica", "ordina", "prenota", "kopen", "betalen", "verzenden", "verwijderen", "bevestigen",
];

/// Words for taking something away, for [`consequence`].
const DELETE_WORDS: &[&str] = &[
    "delete", "remove", "unsubscribe", "cancel subscription", "cancel order", "cancel membership", "withdraw",
    "close account", "deactivate", "erase", "discard", "revoke", "trash",
    "eliminar", "borrar", "supprimer", "löschen", "entfernen", "excluir", "apagar", "elimina", "verwijderen",
];

/// Words for sending something out, for [`consequence`].
const SEND_WORDS: &[&str] = &[
    "send", "post", "publish", "reply", "share", "submit", "comment", "email", "tweet",
    "enviar", "publicar", "envoyer", "publier", "senden", "absenden", "veröffentlichen", "invia", "pubblica",
    "verzenden",
];

/// What kind of thing an action the user is asked about would do, from
/// its wording and Jev's answers. "Always allow" is remembered per kind:
/// allowing a site's Send button doesn't allow its Delete button, and
/// deleting asks every time.
pub(super) fn consequence(action: &str, judged: Option<&gate::Assessment>) -> &'static str {
    if has_word(action, DELETE_WORDS) {
        router::kind::DELETE
    } else if has_word(action, SEND_WORDS) || judged.is_some_and(|j| j.sends()) {
        router::kind::SEND
    } else if judged.is_some_and(|j| j.private.is_some()) {
        // It could be a payment nobody recognized: never "always allow".
        router::kind::ONCE
    } else {
        router::kind::CHANGE
    }
}

/// Links usually just navigate, so only clearly destructive or final
/// wording on a link asks first.
const LINK_COMMIT_WORDS: &[&str] = &[
    "delete", "remove", "unsubscribe", "cancel subscription", "cancel order", "cancel membership", "confirm",
    "place order", "pay now", "transfer", "withdraw",
    "eliminar", "borrar", "supprimer", "löschen", "excluir", "apagar", "elimina", "verwijderen",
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

mod act;
#[cfg(test)]
mod click_tests;
mod app_pages_guard;
mod downloads;
mod extract;
mod keys;
mod navigate;
mod pages;
mod sign_in;
mod clipboard;
mod codes;
mod forms;
mod focus_read;
mod frames;
pub use focus_read::FocusRead;
mod gate;
mod history;
mod ask_jev;
mod private_page;
mod jev_sites;
pub mod orders;
mod injection;
mod pointer;
mod recorded;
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

use act::dialog_notice;
use app_pages_guard::*;
pub(crate) use downloads::file_stamp;
use keys::*;
pub use extract::watch_value;
pub use ask_jev::ask_jev_tool;
pub use jev_sites::{
    Handled, PageAnswer, PageStatus, Pick, Task as JevTask, ask as jev_ask, handle as jev_handle, learn as jev_learn,
    site_words as jev_site_words,
};

/// The browser tools. Page-changing ones on focus sites are recorded in
/// `store` for their site maps (Phase 8).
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
    let rec = |t: Arc<dyn Tool>| recorded::Recorded::wrap(t, b.clone(), store.clone());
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
        Arc::new(pages::SavePage(b.clone())),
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
    /// The last page found to be private.
    private_at: std::sync::Mutex<String>,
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

/// How the note for a page that's mostly drawn starts.
const DRAWN_PAGE_NOTE: &str = "Much of this page is drawn (a map, canvas or chart)";

/// A page as just read: the lines above the outline, and the outline with
/// its snapshot (None while a dialog is open or the page has crashed).
struct PageRead {
    head: String,
    page: Option<(page_model::PageModel, Snapshot)>,
}

/// Outline lines `from_line..` within `max_chars`.
fn outline_lines(model: &page_model::PageModel, from_line: usize, max_chars: usize) -> String {
    if model.lines.is_empty() {
        "(The page has no readable content yet. Try browser_wait or browser_screenshot.)\n".into()
    } else {
        model.render(from_line, max_chars)
    }
}

/// The outline to send after an action. The agent has the page as it last
/// read it and the "Changes" section, so on the same page it gets the part
/// around the change, or nothing when nothing changed. A different page,
/// or one that mostly changed, is sent from the top.
fn outline_after(before: Option<&Snapshot>, after: &Snapshot, model: &page_model::PageModel) -> String {
    let doc = |u: &str| u.split('#').next().unwrap_or("").to_string();
    let Some(b) = before.filter(|b| doc(&b.url) == doc(&after.url)) else {
        return outline_lines(model, 0, AFTER_ACTION_CHARS);
    };
    let diff = page_model::diff(&b.lines, &after.lines);
    if diff.mostly_new() {
        return outline_lines(model, 0, AFTER_ACTION_CHARS);
    }
    if diff.is_empty() {
        return "(The outline is as you last read it, so it isn't repeated; its refs still work. browser_read shows it again.)\n".into();
    }
    let new = |line: &str| diff.added.iter().any(|a| a == line) || diff.changed.iter().any(|(_, now)| now == line);
    let Some(first) = after.lines.iter().position(|l| new(l.trim())) else {
        return "(Lines were only removed; the rest of the outline is as you last read it. browser_read shows it again.)\n".into();
    };
    let from = first.saturating_sub(LINES_BEFORE_CHANGE);
    format!(
        "The outline from line {from}, where it changed (browser_read shows all of it):\n{}",
        outline_lines(model, from, NEAR_CHANGE_CHARS)
    )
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
        .and_then(|u| u.host_str().map(router::site::bare_host))
        .unwrap_or_else(|| "this page".into())
}

fn arg_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input[key].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("Invalid input: `{key}` is required"))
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
            private_at: Default::default(),
        }
    }

    /// What makes the open page private, if anything. One that can't be
    /// read counts as private.
    async fn private_page(&self) -> Option<&'static str> {
        let (url, why) = match visible_text(&self.bridge, PRIVATE_CHARS).await {
            Ok(page) => (page["url"].as_str().unwrap_or_default().to_string(), why_private(&self.bridge, None, &page).await),
            Err(_) => (String::new(), Some("it couldn't be checked")),
        };
        if why.is_some() {
            *self.private_at.lock().unwrap_or_else(|e| e.into_inner()) = url;
        }
        why
    }

    /// Whether the page that was at `url` before an action was private:
    /// what changed since can quote it.
    fn was_private(&self, url: &str) -> bool {
        private_page::private_address(url) || *self.private_at.lock().unwrap_or_else(|e| e.into_inner()) == url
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
        if let Some(why) = self.private_page().await {
            // Following a link, searching and filling in a field that
            // doesn't save by itself ask only where the word rules do.
            let harmless = probe.href.starts_with("http") || probe.is_search || (action == "edit" && !probe.auto_saves());
            return if harmless { gate::Assessment::none("a private page") } else { gate::Assessment::private(why) };
        }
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
        let PageRead { mut head, page } = self.read_page().await?;
        let Some((model, snap)) = page else { return Ok((head, None)) };
        head.push_str(&outline_lines(&model, from_line, max_chars));
        Ok((head, Some(snap)))
    }

    /// Reads the page: the lines above the outline (title, address, notes)
    /// and the outline itself. What was read becomes what the agent last saw.
    async fn read_page(&self) -> Result<PageRead, String> {
        // While a JavaScript dialog is open the page is frozen; asking it
        // anything would hang, and the dialog is what matters.
        let st = self.state().await?;
        if let Some(d) = st.dialog {
            return Ok(PageRead { head: dialog_notice(&d), page: None });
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
            return Ok(PageRead { head: text, page: None });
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
        let head = format!(
            "Page: {}\nURL: {}\n{}{}{}{} actionable elements. Refs like [e123] can be passed to browser_click / browser_type.\n\n",
            if st.title.is_empty() { "(untitled)" } else { &st.title },
            st.url,
            if st.loading { "Still loading.\n" } else { "" },
            st.load_error.as_ref().map(|e| format!("The page failed to load: {e}\n")).unwrap_or_default(),
            notes,
            model.interactive,
        );
        Ok(PageRead { head, page: Some((model, snap)) })
    }

    fn compare(before: Option<&Snapshot>, after: Option<&Snapshot>) -> (String, Vec<String>, bool) {
        let (Some(b), Some(a)) = (before, after) else { return Default::default() };
        let diff = page_model::diff(&b.lines, &a.lines);
        let labels = if a.url == b.url { Self::page_labels(&diff.added) } else { Vec::new() };
        let changed = a.url != b.url || a.title != b.title || !diff.is_empty();
        (Self::changes_since(b, a, &diff), labels, changed)
    }

    /// What changed since the agent last looked (roadmap 1.2), as a short
    /// "Changes:" section; empty when there's nothing to compare with.
    fn changes_since(b: &Snapshot, a: &Snapshot, c: &page_model::Changes) -> String {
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

    // Keep only brief labels in newly visible, non-interactive text. Never lift
    // form values, prose, URLs or numbers from the outline into the chat UI.
    fn page_labels(added: &[String]) -> Vec<String> {
        let mut labels = Vec::new();
        for line in added {
            let Some(text) = line.strip_prefix("text ").map(|s| s.trim_matches('"')) else { continue };
            if router::privacy::redact(text) != text {
                continue;
            }
            for word in text.split(|c: char| !c.is_alphanumeric() && c != '-') {
                let status = word == text && matches!(word, "DELETED" | "SAVED" | "SENT" | "CANCELLED" | "FAILED" | "DECLINED");
                let reference = word.split_once('-').is_some_and(|(prefix, suffix)| {
                    (2..=10).contains(&prefix.len()) && prefix.bytes().all(|c| c.is_ascii_uppercase())
                        && (2..=12).contains(&suffix.len()) && suffix.bytes().all(|c| c.is_ascii_digit())
                });
                if status || reference {
                    labels.push(word.to_owned());
                    if labels.len() == 8 { return labels; }
                }
            }
        }
        labels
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
        // Only as much outline as the change calls for: all of a new page,
        // the part around a change, nothing when nothing changed.
        let (page, after) = match self.read_page().await {
            Ok(PageRead { mut head, page: Some((model, snap)) }) => {
                head.push_str(&outline_after(before.as_ref(), &snap, &model));
                (head, Some(snap))
            }
            Ok(PageRead { head, page: None }) => (head, None),
            Err(e) => (format!("(couldn't read the page: {e})"), None),
        };
        let (changes, page_labels, changed) = Self::compare(before.as_ref(), after.as_ref());
        let judged = verify.judge.is_some();
        // Verify (6.9): Jev reads the page after an approved action and says
        // whether it took effect, failed, or can't be told yet.
        let mut verification = None;
        // Not for private pages, whose text stays here.
        let mut judge = verify.judge.filter(|_| self.gate.available());
        if let Some((_, _, url_before)) = &judge
            && (self.was_private(url_before) || self.private_page().await.is_some())
        {
            judge = None;
        }
        if let Some((action, expected, url_before)) = judge {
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
                    gate::Verdict::Succeeded if changed => {
                        router::Verification::Confirmed("Page change and positive verification".into())
                    }
                    _ => router::Verification::Pending,
                });
                lines.push(outcome.line(&action));
            }
        }
        let what = if lines.is_empty() { what } else { format!("{what}\n{}", lines.join("\n")) };
        let dialog_open = self.state().await.map(|s| s.dialog.is_some()).unwrap_or(false);
        // A frozen page can't produce a screenshot. A page whose outline is
        // exactly as it was needs no new one, unless the action was one the
        // user approved or the page is drawn rather than written.
        let same = before.is_some() && after.is_some() && !changed && !judged && !page.contains(DRAWN_PAGE_NOTE);
        let evidence = if dialog_open || same { Vec::new() } else { self.screenshot(55, 0.5).await.into_iter().collect() };
        let changes = if changes.is_empty() { String::new() } else { format!("\n\n{changes}") };
        Ok(ToolOutput { verification, page_labels, content: format!("{what}{changes}\n\n{page}"), summary, evidence, ..Default::default() })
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
            notes.push_str(DRAWN_PAGE_NOTE);
            notes.push_str(
                ", which this outline can't show. Use \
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
                kind: consequence(&action, judged),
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

// -------------------------------------------------------------- tools
//
// Each tool's `impl Tool` is in a child module: navigate (open, read, wait,
// history, find), act (click, type, scroll, select, hover, dialog), keys
// (press), downloads, sign_in, and the ones listed with the `mod` lines.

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
pub(crate) struct ReadDownload(Arc<Browser>, Arc<browsing::Browsing>);
browser_tool!(Upload);
browser_tool!(SavePdf);
browser_tool!(SaveScreenshot);
browser_tool!(SignIn);
browser_tool!(Handoff);
pub struct History(Arc<Browser>, NavAction);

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

/// Finds the visible username (`kind` = "user") or password field.
pub(crate) const LOGIN_FIELD_JS: &str = r#"(kind) => {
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

/// Decodes a base64 image (for saving trace evidence).
pub fn decode_image(img: &ToolImage) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(&img.base64).ok()
}

#[cfg(test)]
mod tests {
    fn page(url: &str, lines: &[String]) -> (super::Snapshot, page_model::PageModel) {
        let lines = lines.to_vec();
        (
            super::Snapshot { url: url.into(), title: "Shop".into(), lines: lines.clone() },
            page_model::PageModel { interactive: lines.len(), lines },
        )
    }

    #[test]
    fn approvals_are_sorted_by_what_they_would_do() {
        use router::kind::{CHANGE, DELETE, SEND};
        for (action, kind) in [
            ("Click button \"Send\"", SEND),
            ("Click button \"Post reply\"", SEND),
            ("Click button \"Delete account\"", DELETE),
            ("Click link \"Remove\"", DELETE),
            ("Press OK on: Send and then delete the draft?", DELETE),
            ("Click button \"Save settings\"", CHANGE),
            ("Click button \"Confirm\"", CHANGE),
            ("Click button \"Envoyer\"", SEND),
            ("Click button \"Konto löschen\"", DELETE),
        ] {
            assert_eq!(super::consequence(action, None), kind, "{action}");
        }
        // The same site, different consequences: different "always allow" entries.
        assert_ne!(router::kind::allow_key("browser_click", SEND), router::kind::allow_key("browser_click", CHANGE));
        assert_eq!(router::kind::allow_key("gmail_send_email", ""), "gmail_send_email");
    }

    #[test]
    fn buttons_in_other_languages_ask_too() {
        for name in ["Comprar ahora", "Passer la commande", "Jetzt kaufen", "Zahlungspflichtig bestellen", "Acquista ora", "Eliminar", "S'abonner", "Betalen"] {
            assert!(super::has_word(name, super::COMMIT_WORDS), "{name}");
        }
        for name in ["Jetzt kaufen", "Comprar", "Payer", "Acquista ora"] {
            assert!(super::has_word(name, super::spend::PURCHASE_WORDS), "{name}");
        }
        // Ordinary navigation in those languages still doesn't ask.
        for name in ["Weiter", "Suivant", "Ver detalles", "Mostra altro", "Zoeken"] {
            assert!(!super::has_word(name, super::COMMIT_WORDS), "{name}");
        }
    }

    #[test]
    fn after_an_action_only_the_changed_part_of_the_outline_is_sent() {
        let rows: Vec<String> = (0..60).map(|i| format!("  [e{i}] link \"Product {i}\"")).collect();
        let (before, _) = page("https://shop.test/list", &rows);

        // Nothing changed: the outline isn't sent again.
        let (same, model) = page("https://shop.test/list#top", &rows);
        let out = super::outline_after(Some(&before), &same, &model);
        assert!(out.starts_with("(The outline is as you last read it") && !out.contains("Product"), "{out}");

        // One line changed far down: the part around it, not the top.
        let mut edited = rows.clone();
        edited[40] = "  [e40] link \"Product 40 (in cart)\"".into();
        edited.insert(41, "  text \"Added to cart\"".into());
        let (after, model) = page("https://shop.test/list", &edited);
        let out = super::outline_after(Some(&before), &after, &model);
        assert!(out.starts_with("The outline from line 32, where it changed"), "{out}");
        assert!(out.contains("Product 40 (in cart)") && out.contains("Added to cart") && out.contains("Product 32"));
        assert!(!out.contains("\"Product 5\"") && out.len() < super::NEAR_CHANGE_CHARS + 200, "{out}");

        // Lines only went away: the Changes section has them.
        let (after, model) = page("https://shop.test/list", &rows[..58]);
        assert!(super::outline_after(Some(&before), &after, &model).starts_with("(Lines were only removed"));

        // Another page, a page that mostly changed, or a first look: from the top.
        let other: Vec<String> = (0..60).map(|i| format!("  [e{}] button \"Option {i}\"", i + 100)).collect();
        for (url, earlier) in [("https://shop.test/cart", Some(&before)), ("https://shop.test/list", Some(&before)), ("https://shop.test/list", None)] {
            let (after, model) = page(url, &other);
            let out = super::outline_after(earlier, &after, &model);
            assert!(out.starts_with("  [e100] button \"Option 0\""), "{url}: {out}");
        }
    }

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
        let out = Browser::compare(Some(&a), Some(&b)).0;
        assert!(out.contains("+ text \"1 item\"") && out.contains("- text \"Cart is empty\""), "{out}");
        let c = snap("https://shop.test/checkout", &["text \"Pay\""]);
        let out = Browser::compare(Some(&a), Some(&c)).0;
        assert!(out.contains("URL: https://shop.test/cart → https://shop.test/checkout"), "{out}");
        assert!(out.contains("A different page"), "{out}");
        assert!(Browser::compare(None, Some(&a)).0.is_empty());
        assert!(Browser::compare(Some(&a), Some(&a)).0.contains("Nothing on the page changed"));
    }

    #[test]
    fn observations_are_limited_to_new_non_field_text_on_the_same_page() {
        let before = Snapshot { url: "https://store.test/".into(), title: String::new(),
            lines: vec![r#"text "OLD-123""#.into()] };
        let mut after = before.clone();
        after.lines.extend([
            r#"text "New reference ABC-345""#.into(), r#"[e1] textbox "X" value="FIELD-456""#.into(),
            r#"text "SAVED""#.into(), r#"text "Code 123456""#.into(), r#"text "I sent the money""#.into(),
        ]);
        assert_eq!(Browser::compare(Some(&before), Some(&after)).1, ["ABC-345", "SAVED"]);
        after.url.push_str("elsewhere");
        assert!(Browser::compare(Some(&before), Some(&after)).1.is_empty());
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

/// Run the normal agent capture against a single bound tab in the disposable trial.
/// Pixels stay in the native process. The caller checks the synthetic swatch.
#[cfg(debug_assertions)]
pub async fn trial_capture(bridge: BrowserBridge, tab: u32, masked: bool) -> Result<String, String> {
    if !router::instance::test() || std::env::var("UNIBROW_VERIFY_TEXTURES").as_deref() != Ok("1") {
        return Err("capture check disabled".into());
    }
    let bridge = bridge.for_tab(tab);
    let params = json!({"format":"png","captureBeyondViewport":false});
    if masked {
        Browser::new(bridge).capture_masked(params).await
    } else {
        bridge.cdp("Page.captureScreenshot", params).await?["data"]
            .as_str().map(str::to_owned).ok_or("no screenshot".into())
    }
}
