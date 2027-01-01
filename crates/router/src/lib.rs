//! Tool and rail definitions, and the registry the agent draws tools from.
//!
//! Rails depend on this crate to implement [`Tool`]; this crate depends on no
//! rail. The shell constructs each rail and registers it, so dependencies
//! point one way: shell → agent-core → router ← rails.

use futures::future::BoxFuture;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Prefix for the model-facing note. Page text can imitate it, so it is
/// never used to decide whether to display an app warning.
pub const INJECTION_MARK: &str = "Prompt-injection warning:";

/// Reads that expose historical activity require a new decision for every call.
pub fn shares_history(name: &str) -> bool {
    matches!(name, "browser_history" | "browser_history_list" | "site_map")
}

/// How risky a call is. Policy decides what to do with it; tools only report it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    /// Reads data. Never needs approval.
    Read,
    /// Creates something the user can review before it matters (a draft).
    Stage,
    /// Has an external effect that can't be taken back (sending, buying).
    Commit,
}

/// An image attached to a tool result.
#[derive(Clone, Debug)]
pub struct ToolImage {
    /// `image/png` or `image/jpeg`.
    pub mime: String,
    pub base64: String,
}

/// A change a tool made to the user's files, for the change log: which
/// message caused it (blame) and how to take it back (undo). Hashes are the
/// SHA-256 of the contents, in hex.
#[derive(Clone, Debug, PartialEq)]
pub enum FileChange {
    /// A new file.
    Created { path: std::path::PathBuf, hash: String },
    /// A file's contents replaced. `before` is the old contents (`None` if
    /// it was too big to keep, which can't be undone).
    Replaced { path: std::path::PathBuf, before: Option<Vec<u8>>, hash: String },
    /// A new folder; `top` is the highest one of the folders it made.
    MadeDir { path: std::path::PathBuf, top: std::path::PathBuf },
    Moved { from: std::path::PathBuf, to: std::path::PathBuf },
    /// Moved to the Trash, to `trashed_as` (`None`: another drive's Trash,
    /// through `gio`).
    Trashed { path: std::path::PathBuf, trashed_as: Option<std::path::PathBuf> },
    /// An empty folder removed (undoing a new folder).
    RemovedDir { path: std::path::PathBuf },
}

impl FileChange {
    /// The path it leaves changed (a move's destination).
    pub fn path(&self) -> &std::path::Path {
        match self {
            FileChange::Created { path, .. }
            | FileChange::Replaced { path, .. }
            | FileChange::MadeDir { path, .. }
            | FileChange::Trashed { path, .. }
            | FileChange::RemovedDir { path } => path,
            FileChange::Moved { to, .. } => to,
        }
    }

    /// A short name for the kind of change ("created", "moved"...).
    pub fn op(&self) -> &'static str {
        match self {
            FileChange::Created { .. } => "created",
            FileChange::Replaced { .. } => "replaced",
            FileChange::MadeDir { .. } => "made_dir",
            FileChange::Moved { .. } => "moved",
            FileChange::Trashed { .. } => "trashed",
            FileChange::RemovedDir { .. } => "removed_dir",
        }
    }
}

/// What a tool hands back to the model.
#[derive(Clone, Debug, Default)]
pub struct ToolOutput {
    /// Typed evidence from the rail, separate from page or model prose.
    pub verification: Option<Verification>,
    /// Newly visible status words and reference codes, never proof of a transaction.
    pub page_labels: Vec<String>,
    pub quote: Option<CheckoutQuote>,
    /// Text returned to the model as the tool_result.
    pub content: String,
    /// One line for the trace pane.
    pub summary: String,
    /// Present only on a detector hit. The diagnostic belongs in the
    /// expanded audit entry, never in a preview or a model message.
    pub page_warning: Option<String>,
    /// Images the model should see (e.g. a screenshot it asked for).
    pub images: Vec<ToolImage>,
    /// Images kept for the trace only (before/after screenshots).
    pub evidence: Vec<ToolImage>,
    /// Changes made to the user's files, for the change log.
    pub changes: Vec<FileChange>,
}

impl ToolOutput {
    pub fn text(content: impl Into<String>, summary: impl Into<String>) -> Self {
        Self { content: content.into(), summary: summary.into(), ..Default::default() }
    }
}

/// Lets a tool ask the user to approve something it only discovers while
/// running (for example, that the button it was asked to click says
/// "Place order"). Implemented by the agent's tool host.
pub trait Approver: Send + Sync {
    fn permitted_local(&self, _tool: &str, _description: &str) -> bool {
        true
    }
    fn finish_step(&self, _result: &ToolResult) {}
    /// Browser approval is provisional until the target is checked again.
    fn dispatch(&self) -> bool {
        true
    }
    fn checkout(&self, _url: String, _history: String) {}
    /// Resolves to true if the user approves (or has pre-approved this tool
    /// for these counterparties).
    /// `image` is shown on the approval card (e.g. a screenshot of the form
    /// about to be submitted).
    fn approve(
        &self,
        tool: &'static str,
        description: String,
        reason: String,
        counterparties: Vec<String>,
        image: Option<ToolImage>,
    ) -> BoxFuture<'static, bool>;

    /// Like [`Approver::approve`], with more detail (a purchase amount, so
    /// a spending limit can override "always allow").
    fn approve_request(&self, req: ApprovalRequest) -> BoxFuture<'static, bool> {
        self.approve(req.tool, req.description, req.reason, req.counterparties, req.image)
    }
}

/// A purchase or payment an approval is for (roadmap 6.6). The amount is
/// what the tool could read off the page, the button or the form.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Purchase {
    /// The amount in the page's currency, if one was found.
    pub amount: Option<f64>,
    /// The amount as shown ("$129.00"), with where it came from.
    pub shown: Option<String>,
}

/// Everything an approval card needs. See [`Approver::approve_request`].
#[derive(Clone, Debug)]
pub struct ApprovalRequest {
    pub tool: &'static str,
    pub description: String,
    pub reason: String,
    pub counterparties: Vec<String>,
    pub image: Option<ToolImage>,
    /// Set when the action buys or pays for something.
    pub purchase: Option<Purchase>,
    /// What kind of consequence this is ([`kind`]), when the tool can
    /// tell. "Always allow" is remembered per kind, so allowing sends on a
    /// site doesn't allow other things there. Empty: per tool.
    pub kind: &'static str,
}

/// Kinds of consequence an approval can be for.
pub mod kind {
    /// Sends, posts or publishes something.
    pub const SEND: &str = "send";
    /// Deletes, removes or cancels something. Always asks.
    pub const DELETE: &str = "delete";
    /// Saves or changes something stored.
    pub const CHANGE: &str = "change";
    /// Asked every time for another reason: a purchase, a request with
    /// nobody to remember it for, one outside the reviewed plan.
    pub const ONCE: &str = "once";
    /// Sends a private page's text to Jev, which another company runs.
    /// Changes nothing, and is asked every time on a card of its own.
    pub const JEV: &str = "jev";

    /// Whether an approval of this kind is for this once only, so "always
    /// allow" has nothing to offer.
    pub fn always_asks(kind: &str) -> bool {
        kind == DELETE || kind == ONCE || kind == JEV
    }

    /// The name "always allow" is kept under for `tool` and `kind`.
    pub fn allow_key(tool: &str, kind: &str) -> String {
        if kind.is_empty() { tool.to_owned() } else { format!("{tool}:{kind}") }
    }
}

/// A verification code found in the user's email.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeEmail {
    pub code: String,
    pub from: String,
    pub subject: String,
    /// Unix seconds.
    pub received: i64,
}

/// Somewhere the app can look for verification codes the user was just
/// sent (their Gmail). Implemented by the API rail, used by the browser
/// rail; codes go to the user's screen, never to the model.
pub trait CodeSource: Send + Sync {
    /// Codes in messages received at or after `since` (Unix seconds),
    /// newest first. `hint` is the site asking (`netflix.com`) to rank its
    /// sender first.
    fn recent_codes(&self, since: i64, hint: Option<String>) -> BoxFuture<'static, Result<Vec<CodeEmail>, String>>;
}

/// Passed to [`Tool::call_with`].
#[derive(Clone)]
pub struct ToolContext {
    pub approver: std::sync::Arc<dyn Approver>,
}

pub type ToolResult = Result<ToolOutput, String>;

pub trait Tool: Send + Sync {
    /// Name the model calls the tool by. Must match `^[a-zA-Z0-9_-]{1,64}$`.
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON Schema for the input object.
    fn input_schema(&self) -> Value;
    fn effect(&self) -> Effect;
    /// A one-line description of a specific call, shown on approval cards.
    fn describe_call(&self, input: &Value) -> String {
        format!("{} {}", self.name(), input)
    }
    /// Identity supplied by the integration, never by model arguments.
    fn approval_account(&self) -> BoxFuture<'static, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }
    /// The identity used for remembered approvals. A shortened display
    /// name can represent more than one external tool over time.
    fn approval_key(&self) -> &str {
        self.name()
    }
    /// Recipients or counterparties of a call, for policy allowlists.
    fn counterparties(&self, _input: &Value) -> Vec<String> {
        Vec::new()
    }
    /// The site (host without `www.`) this call acts on: clicks, typing and
    /// form fills on the current page. `None` for calls that only read or
    /// navigate, or don't touch a website. The user's site scope (6.3)
    /// applies to calls that return a site; browser tools that change a page
    /// must implement this.
    fn site_acted_on(&self, _input: &Value) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }
    /// Opt in only for a read limited to visible text on an open focus page.
    fn strict_focus_read(&self) -> bool {
        false
    }
    /// Require a fresh review during a user-reviewed plan, even when
    /// policy would normally allow this commit.
    fn plan_review_reason(&self) -> Option<&'static str> {
        None
    }
    /// A simulated purchase gets a separate receipt from a real payment.
    fn simulates_checkout(&self) -> bool {
        false
    }
    /// Whether a call counts toward the per-turn cap on tool calls. False
    /// for tools that only touch the app's own bookkeeping (the task
    /// checklist), so the agent can still note where it stopped.
    fn counts_toward_cap(&self) -> bool {
        true
    }
    /// Whether a call may be dropped while it runs when the user steers
    /// or stops. Only for calls with no side effects (a wait): dropping
    /// anything else could leave an action half done.
    fn interruptible(&self) -> bool {
        false
    }
    /// What a committing call acts on, as its receipt shows it ("To
    /// ada@example.org"). `None`: the tool's name.
    fn operation_target(&self, _input: &Value) -> Option<String> {
        None
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult>;
    /// Like [`Tool::call`], with access to mid-call approval. Tools that only
    /// need up-front policy can ignore this.
    fn call_with(&self, input: Value, _ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        self.call(input)
    }
}

/// A source of tools: an API rail, a commerce protocol, the browser.
pub trait Rail: Send + Sync {
    fn name(&self) -> &'static str;
    fn tools(&self) -> Vec<Arc<dyn Tool>>;
}

#[derive(Default, Clone)]
pub struct Registry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rail(&mut self, rail: &dyn Rail) {
        for tool in rail.tools() {
            self.add_tool(tool);
        }
    }

    pub fn add_tool(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.name();
        assert!(!self.tools.contains_key(name), "two tools registered as {name}");
        self.tools.insert(name.to_owned(), tool);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Tool definitions for the Messages API, in a stable order so the
    /// request prefix stays cacheable.
    pub fn definitions(&self, eager_input_streaming: bool) -> Vec<Value> {
        self.tools
            .values()
            .map(|t| {
                let mut def = serde_json::json!({
                    "name": t.name(),
                    "description": t.description(),
                    "input_schema": t.input_schema(),
                });
                if eager_input_streaming {
                    def["eager_input_streaming"] = Value::Bool(true);
                }
                def
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Whether a tool whose name starts with `prefix` is registered.
    pub fn offers(&self, prefix: &str) -> bool {
        self.count(prefix) > 0
    }

    /// How many tools have a name starting with `prefix`.
    pub fn count(&self, prefix: &str) -> usize {
        self.tools.keys().filter(|name| name.starts_with(prefix)).count()
    }
}

#[derive(Clone, Debug)]
pub enum Verification {
    /// Order verified by a separate, authenticated merchant status read.
    MerchantOrder(String),
    Confirmed(String),
    Failed(String),
    Pending,
}

#[derive(Clone, Debug)]
pub struct CheckoutQuote {
    pub url: String,
    pub terms: String,
    /// Quoted minor units and the currency's decimal places, when known.
    pub total: Option<(i64, u32)>,
}

impl CheckoutQuote {
    /// The browser can extract a number without identifying the currency.
    /// Flag discrepancies, never use agreement to authorize a purchase.
    pub fn review(&self, checkout: &str, purchase: &Purchase) -> &'static str {
        if checkout.is_empty() || checkout != self.url {
            return "Different checkout · verify merchant and terms";
        }
        let Some(((minor, places), amount)) = self.total.zip(purchase.amount) else {
            return "Quoted checkout · total unverified";
        };
        let scaled = amount * 10_f64.powi(places as i32);
        if !scaled.is_finite() || scaled.abs() >= (1u64 << 53) as f64 {
            "Quoted checkout · total unverified"
        } else if (scaled - minor as f64).abs() > 0.000001 {
            "Quoted checkout · amount changed · review before paying"
        } else {
            "Quoted checkout · verify currency and terms"
        }
    }
}
pub mod args;
pub mod instance;
pub mod privacy;
pub mod save;
pub mod site;
