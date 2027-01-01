//! A click from tool call to mouse event, against a stand-in for the
//! browser pane: what asks the user first, and what a refusal or a page
//! that changed under the approval card stops.

use super::*;
use crate::bridge::{PageState, Request};
use std::sync::Mutex;

/// What happened, in order: "asked: …" when the user was asked, and each
/// mouse event the page was sent.
type Log = Arc<Mutex<Vec<String>>>;

/// A checkout page with one button, `[e5]`, and an order total.
#[derive(Clone)]
struct Page {
    button: &'static str,
    total: Arc<Mutex<String>>,
    log: Log,
}

impl Page {
    fn new(button: &'static str) -> Self {
        Page { button, total: Arc::new(Mutex::new("Total $20.00".into())), log: Default::default() }
    }

    fn cdp(&self, method: &str, params: &Value) -> Value {
        let button = || json!({"nodeId": "2", "parentId": "1", "ignored": false, "backendDOMNodeId": 5, "childIds": [],
            "role": {"type": "role", "value": "button"}, "name": {"type": "computedString", "value": self.button}});
        match method {
            "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main"}}}),
            "Page.createIsolatedWorld" => json!({"executionContextId": 7}),
            "Runtime.evaluate" => {
                let script = params["expression"].as_str().unwrap_or("");
                let value = if script.contains("readyState") {
                    json!("complete")
                } else if script.contains("getEntriesByType") {
                    json!(0)
                } else if script.contains("timeOrigin") {
                    // The terms an approval is bound to (`terms::SNAPSHOT`).
                    json!({"url": "https://shop.example/checkout", "doc": 1, "history": "",
                        "terms": [self.total.lock().unwrap().clone()], "targets": [["BUTTON", "submit", self.button]]})
                } else {
                    Value::Null
                };
                json!({"result": {"value": value}})
            }
            "Accessibility.getPartialAXTree" => json!({"nodes": [button()]}),
            "Accessibility.getFullAXTree" => json!({"nodes": [
                {"nodeId": "1", "ignored": false, "backendDOMNodeId": 1, "childIds": ["2"],
                 "role": {"type": "role", "value": "RootWebArea"}, "name": {"type": "computedString", "value": "Checkout"}},
                button(),
            ]}),
            "DOM.resolveNode" => json!({"object": {"objectId": "button"}}),
            "Runtime.callFunctionOn" => json!({"result": {"value": null}}),
            "DOM.getBoxModel" => json!({"model": {"border": [10, 10, 110, 10, 110, 40, 10, 40]}}),
            "Input.dispatchMouseEvent" => {
                self.log.lock().unwrap().push(params["type"].as_str().unwrap_or("").to_string());
                json!({})
            }
            _ => json!({}),
        }
    }

    /// Answers the bridge until the tool is dropped.
    fn serve(&self, requests: async_channel::Receiver<Request>) {
        let page = self.clone();
        tokio::spawn(async move {
            while let Ok(request) = requests.recv().await {
                match request {
                    Request::State { reply, .. } => {
                        let _ = reply.send(Ok(PageState {
                            url: "https://shop.example/checkout".into(),
                            title: "Checkout".into(),
                            width: 1200,
                            height: 800,
                            ..Default::default()
                        }));
                    }
                    Request::Cdp { method, params, reply, .. } => {
                        let _ = reply.send(Ok(page.cdp(&method, &params)));
                    }
                    _ => {}
                }
            }
        });
    }
}

/// The user at the approval card.
struct User {
    approves: bool,
    /// What the page's total becomes while the card is up.
    meanwhile: Option<(Arc<Mutex<String>>, &'static str)>,
    log: Log,
}

impl router::Approver for User {
    fn approve(&self, _: &'static str, description: String, _: String, _: Vec<String>, _: Option<ToolImage>) -> BoxFuture<'static, bool> {
        self.log.lock().unwrap().push(format!("asked: {}", description.lines().next().unwrap_or("")));
        if let Some((total, new)) = &self.meanwhile {
            *total.lock().unwrap() = new.to_string();
        }
        let ok = self.approves;
        Box::pin(async move { ok })
    }
}

async fn click(page: &Page, approves: bool, new_total: Option<&'static str>) -> (ToolResult, Vec<String>) {
    let (bridge, requests) = crate::bridge::channel();
    page.serve(requests);
    let browser = Browser { gate: gate::Gate::off(), ..Browser::new(bridge) };
    let user = User { approves, meanwhile: new_total.map(|t| (page.total.clone(), t)), log: page.log.clone() };
    let result = Click(Arc::new(browser)).call_with(json!({"ref": "e5"}), ToolContext { approver: Arc::new(user) }).await;
    (result, std::mem::take(&mut *page.log.lock().unwrap()))
}

const PRESS: &str = "mousePressed";

#[tokio::test(start_paused = true)]
async fn a_click_that_commits_asks_first_and_is_sent_once_approved() {
    let (result, log) = click(&Page::new("Place order"), true, None).await;
    assert!(result.is_ok(), "{:?}", result.err());
    let asked = log.iter().position(|l| l.starts_with("asked: Click button")).expect("the user was asked");
    let pressed = log.iter().position(|l| l == PRESS).expect("the click was sent");
    assert!(asked < pressed, "{log:?}");
    assert_eq!(log.iter().filter(|l| *l == PRESS).count(), 1, "{log:?}");
}

#[tokio::test(start_paused = true)]
async fn a_declined_click_is_never_sent() {
    let (result, log) = click(&Page::new("Place order"), false, None).await;
    assert!(result.unwrap_err().contains("declined"));
    assert!(log.iter().any(|l| l.starts_with("asked:")));
    assert!(!log.iter().any(|l| l == PRESS), "{log:?}");
}

#[tokio::test(start_paused = true)]
async fn an_approval_does_not_cover_a_total_that_changed_while_it_was_up() {
    let (result, log) = click(&Page::new("Place order"), true, Some("Total $200.00")).await;
    let error = result.unwrap_err();
    assert!(error.contains("changed") && error.contains("Nothing submitted"), "{error}");
    assert!(!log.iter().any(|l| l == PRESS), "{log:?}");
}

#[tokio::test(start_paused = true)]
async fn an_ordinary_click_is_sent_without_asking() {
    let (result, log) = click(&Page::new("Show details"), true, None).await;
    assert!(result.is_ok(), "{:?}", result.err());
    assert!(!log.iter().any(|l| l.starts_with("asked:")), "{log:?}");
    assert_eq!(log.iter().filter(|l| *l == PRESS).count(), 1, "{log:?}");
}

/// Clicks with a stand-in for Jev, on a page with or without a way to sign
/// out. Returns what happened and whether Jev was contacted.
async fn click_with_jev(signed_in: bool, approves: bool) -> (Vec<String>, bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let jev = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = jev.local_addr().unwrap().port();
    let reached = Arc::new(AtomicBool::new(false));
    let seen = reached.clone();
    tokio::spawn(async move {
        while jev.accept().await.is_ok() {
            seen.store(true, Ordering::SeqCst);
        }
    });
    let page = Page::new("Show details");
    let (bridge, requests) = crate::bridge::channel();
    let (inner, outer) = async_channel::unbounded();
    page.serve(outer);
    tokio::spawn(async move {
        while let Ok(request) = requests.recv().await {
            match request {
                Request::Cdp { method, params, reply, .. }
                    if method == "Runtime.evaluate" && params["expression"].as_str().is_some_and(|s| s.contains("createTreeWalker") && s.contains("truncated")) =>
                {
                    let value = json!({"url": "https://inn.example/", "title": "Inn", "text": "Hello", "truncated": false});
                    let _ = reply.send(Ok(json!({"result": {"value": value}})));
                }
                Request::Cdp { params, reply, .. } if params["expression"] == private_page::SIGNED_IN_JS => {
                    let _ = reply.send(Ok(json!({"result": {"value": signed_in}})));
                }
                other => {
                    let _ = inner.send(other).await;
                }
            }
        }
    });
    let browser = Browser { gate: gate::Gate::local(port), ..Browser::new(bridge) };
    let user = User { approves, meanwhile: None, log: page.log.clone() };
    let _ = Click(Arc::new(browser)).call_with(json!({"ref": "e5"}), ToolContext { approver: Arc::new(user) }).await;
    let log = std::mem::take(&mut *page.log.lock().unwrap());
    (log, reached.load(Ordering::SeqCst))
}

#[tokio::test]
async fn on_a_private_page_the_user_judges_a_click_and_jev_hears_nothing() {
    for approves in [true, false] {
        let (log, reached) = click_with_jev(true, approves).await;
        assert!(!reached, "before or after the click");
        assert!(log[0].starts_with("asked:"), "{log:?}");
        assert_eq!(log.iter().any(|l| l == PRESS), approves, "{log:?}");
    }
    let (log, reached) = click_with_jev(false, true).await;
    assert!(reached, "elsewhere Jev is still asked");
    assert!(!log.iter().any(|l| l.starts_with("asked:")), "{log:?}");
}
