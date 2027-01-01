//! Keeps the agent's page tools off the app's own pages (the home page):
//! those are the user's, not a website.

use super::*;

/// Keeps the agent off the app's own pages (`unibrow://home/`): they're
/// the user's controls, and a page can't tell the agent's clicks from the
/// user's, so the check is here. Tools that act on the page that's open
/// refuse there, and no tool opens one.
pub(super) struct NotOnAppPages {
    inner: Arc<dyn Tool>,
    b: Arc<Browser>,
}

pub(super) const ON_APP_PAGE: &str = "This tab is the app's home page, which is the user's, not a website. Open a site first \
                           (browser_open), or use history_search and the focus tools to see where the user has been.";

impl NotOnAppPages {
    pub(super) fn wrap(inner: Arc<dyn Tool>, b: Arc<Browser>) -> Arc<dyn Tool> {
        Arc::new(Self { inner, b })
    }
}

/// Whether `tool` called with `input` acts on (or reads) the page that's
/// open, rather than opening another one or working elsewhere.
pub(super) fn acts_on_open_page(tool: &str, input: &Value) -> bool {
    match tool {
        "browser_open" | "browser_tabs" | "browser_back" | "browser_forward" | "browser_reload" | "browser_wait"
        | "browser_history_list" | "browser_downloads" | "browser_read_download" | "browser_compare" | "browser_view_tabs"
        | "page_save" => false,
        "browser_extract" | "browser_gather" => input["url"].as_str().is_none_or(|u| u.trim().is_empty()),
        "jev_ask" => input["urls"].as_array().is_none_or(Vec::is_empty),
        _ => true,
    }
}

/// Whether `input` names one of the app's pages as an address.
pub(super) fn names_app_page(input: &Value) -> bool {
    match input {
        Value::String(s) => crate::app_pages::is_app_page(s.trim()),
        Value::Array(a) => a.iter().any(names_app_page),
        Value::Object(o) => o.values().any(names_app_page),
        _ => false,
    }
}

impl Tool for NotOnAppPages {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }
    fn effect(&self) -> Effect {
        self.inner.effect()
    }
    fn interruptible(&self) -> bool {
        self.inner.interruptible()
    }
    fn describe_call(&self, input: &Value) -> String {
        self.inner.describe_call(input)
    }
    fn approval_account(&self) -> BoxFuture<'static, Result<Option<String>, String>> {
        self.inner.approval_account()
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

#[test]
fn the_registered_wait_can_still_be_interrupted() {
    let (bridge, _requests) = crate::bridge::channel();
    let registered = tools(bridge, Arc::new(browsing::Browsing::in_memory()), None);
    let interruptible: Vec<_> = registered.iter().filter(|t| t.interruptible()).map(|t| t.name()).collect();
    assert_eq!(interruptible, ["browser_wait"]);
}
