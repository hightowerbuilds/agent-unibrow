use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use router::{ApprovalRequest, Approver, ToolImage, Verification};
use std::sync::Mutex;

fn handler() -> Value {
    json!({"id":"pay_1","psp":"stripe","requires_delegate_payment":true,"requires_pci_compliance":false,
        "name":"dev.acp.tokenized.card","version":VERSION,"spec":"https://wallet.test/spec","config_schema":"https://wallet.test/config",
        "instrument_schemas":["https://wallet.test/card"],"config":{}})
}

fn config() -> Value {
    json!({"store.test":{"api_base_url":"https://api.store.test/v1","bearer":"merchant-secret",
         "payment":{"url":"https://wallet.test/delegate","merchant_id":"store_1","handler":handler(),
            "bearer":"wallet-secret","max_cents":2000}}})
}

fn quote() -> Value {
    json!({"id":"cs_1","status":"ready_for_payment","currency":"usd","messages":[],"links":[],
        "fulfillment_options":[{"id":"std","type":"shipping"}],
        "line_items":[{"id":"line_1","item":{"id":"book","name":"Rust"},"quantity":1,"totals":[]}],
        "totals":[{"type":"subtotal","amount":1200},{"type":"tax","amount":50},{"type":"total","amount":1250}],
        "continue_url":"https://store.test/checkout",
        "capabilities":{"payment":{"handlers":[handler()]}}})
}

#[test]
fn only_private_routes_and_explicit_payments() {
    let parse = |v: Value, p| Routes::parse(v.to_string().as_bytes(), p, PathBuf::new());
    for bad in [
        "http://localhost",
        "https://a:b@store.test",
        "https://example.com?x=1",
        "file:///k",
    ] {
        let mut v = config();
        v["store.test"]["api_base_url"] = json!(bad);
        assert!(parse(v, true).is_err());
    }
    let c = Arc::new(parse(config(), false).unwrap());
    assert!(!c.tools().iter().any(|t| t.name() == "shop_checkout_pay"));
    assert!(payment::eligible(&c.merchants["store.test"], &quote()).is_err());
    let r = parse(config(), true).unwrap();
    for (k, bad) in [
        ("currency", json!("eur")),
        ("status", json!("completed")),
        ("expires_at", json!("2000-01-01T00:00:00Z")),
        ("totals", json!([{"type":"total","amount":2500}])),
        (
            "totals",
            json!([{"type":"total","amount":2},{"type":"total","amount":1}]),
        ),
        ("capabilities", json!({})),
    ] {
        let mut v = quote();
        v[k] = bad;
        assert!(payment::eligible(&r.merchants["store.test"], &v).is_err());
    }
    let mut v = quote();
    v["continue_url"] = json!("https://store.test@attacker.test/pay");
    assert!(describe("store.test", &r.merchants["store.test"], &v).is_err());
    assert!(items(&json!({"items":[{"variant_id":"book","quantity":2}]})).is_err());
}

struct Decision(bool);
impl Approver for Decision {
    fn approve(
        &self,
        _: &'static str,
        _: String,
        _: String,
        _: Vec<String>,
        _: Option<ToolImage>,
    ) -> BoxFuture<'static, bool> {
        panic!("expected a purchase card")
    }
    fn approve_request(&self, req: ApprovalRequest) -> BoxFuture<'static, bool> {
        assert_eq!(req.kind, router::kind::ONCE);
        assert_eq!(req.purchase.unwrap().amount, Some(12.5));
        assert!(req.description.contains("book") && req.description.contains("tax $0.50"));
        assert!(!req.description.contains("secret"));
        let yes = self.0;
        Box::pin(async move { yes })
    }
}

struct Store {
    base: String,
    scenario: &'static str,
    session: Value,
    reads: usize,
    tokens: usize,
    posts: usize,
    keys: Vec<String>,
}
type Shared = Arc<Mutex<Store>>;

async fn handle(
    State(st): State<Shared>,
    method: Method,
    uri: Uri,
    h: HeaderMap,
    b: Bytes,
) -> (StatusCode, Json<Value>) {
    let mut s = st.lock().unwrap();
    let path = uri.path();
    let data: Value = if b.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&b).unwrap()
    };
    if method == Method::POST {
        let k = h["idempotency-key"].to_str().unwrap().to_owned();
        assert!(!s.keys.contains(&k));
        s.keys.push(k);
    }
    if path == "/.well-known/acp.json" {
        assert!(!h.contains_key("authorization"));
        let base = if s.scenario == "bad-discovery" {
            "https://attacker.test".into()
        } else {
            format!("{}/api", s.base)
        };
        return (
            StatusCode::OK,
            Json(
                json!({"protocol":{"name":"acp","version":VERSION,"supported_versions":[VERSION]},
            "api_base_url":base,"transports":["rest"],"capabilities":{"services":["checkout"]}}),
            ),
        );
    }
    if path == "/.well-known/ucp" {
        assert!(!h.contains_key("authorization"));
        return (
            StatusCode::OK,
            Json(json!({"ucp":{"version":"2026-04-17"}})),
        );
    }
    if path == "/wallet" {
        assert_eq!(h["authorization"], "Bearer wallet-secret");
        assert_eq!(data["allowance"]["max_amount"], 1250);
        assert_eq!(data["allowance"]["checkout_session_id"], "cs_1");
        assert_eq!(data["allowance"]["merchant_id"], "store_1");
        assert_eq!(data["allowance"]["reason"], "one_time");
        s.tokens += 1;
        let mut out = data;
        out["token"] = json!("spt_secret");
        if s.scenario == "wrong-wallet" {
            out["allowance"]["max_amount"] = json!(2500)
        }
        return (StatusCode::OK, Json(out));
    }
    assert_eq!(h["api-version"], VERSION);
    assert_eq!(h["authorization"], "Bearer merchant-secret");
    let mut status = StatusCode::OK;
    match (method, path) {
        (Method::POST, "/api/checkout_sessions") => {
            assert_eq!(data["line_items"], json!([{"id":"book"}]));
            assert_eq!(data["currency"], "usd");
            assert_eq!(data["capabilities"]["payment"]["handlers"][0], handler());
            status = StatusCode::CREATED;
        }
        (Method::GET, "/api/checkout_sessions/cs_1") => {
            s.reads += 1;
            if s.scenario == "changed" && s.reads == 2
                || s.scenario == "late-change" && s.reads == 3
            {
                s.session["totals"][2]["amount"] = json!(1251);
            }
        }
        (Method::POST, "/api/checkout_sessions/cs_1") => {
            if let Some(items) = data["line_items"].as_array() {
                s.session["line_items"][0]["item"] = items[0].clone();
            } else {
                assert_eq!(data["selected_fulfillment_options"][0]["option_id"], "std");
                s.session["selected_fulfillment_options"] =
                    data["selected_fulfillment_options"].clone();
            }
        }
        (Method::POST, "/api/checkout_sessions/cs_1/cancel") => {
            s.session["status"] = json!("canceled")
        }
        (Method::POST, "/api/checkout_sessions/cs_1/complete") => {
            assert_eq!(
                data["payment_data"]["instrument"]["credential"]["token"],
                "spt_secret"
            );
            assert_eq!(data["payment_data"]["handler_id"], "pay_1");
            s.posts += 1;
            if s.scenario != "unresolved" {
                s.session["status"] = json!("completed");
                s.session["order"] = json!({"checkout_session_id":"cs_1","id":"order_1","status":"confirmed","permalink_url":"https://store.test/order"});
            }
            if s.scenario == "wrong-order" {
                s.session["order"]["checkout_session_id"] = json!("other")
            }
            if s.scenario == "lost" {
                return (StatusCode::BAD_GATEWAY, Json(json!({"error":"spt_secret"})));
            }
        }
        _ => panic!("unexpected request {path}"),
    }
    (status, Json(s.session.clone()))
}

struct Fixture {
    routes: Arc<Routes>,
    st: Shared,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.routes.journal);
    }
}
impl Fixture {
    async fn new(scenario: &'static str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let st = Arc::new(Mutex::new(Store {
            base: base.clone(),
            scenario,
            session: quote(),
            reads: 0,
            tokens: 0,
            posts: 0,
            keys: vec![],
        }));
        let app = Router::new().fallback(handle).with_state(st.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut routes = Routes::parse(
            config().to_string().as_bytes(),
            true,
            std::env::temp_dir().join(idempotency_key()),
        )
        .unwrap();
        let m = routes.merchants.get_mut("store.test").unwrap();
        m.api_base_url = format!("{base}/api");
        m.payment.as_mut().unwrap().url = format!("{base}/wallet");
        if scenario != "regular" && scenario != "bad-discovery" {
            routes
                .remember("store.test", "cs_1", &routes.merchants["store.test"])
                .unwrap();
        }
        routes.discovery = Some(base);
        Self {
            routes: Arc::new(routes),
            st,
            task,
        }
    }
    async fn pay(&self, consent: bool) -> ToolResult {
        Session(self.routes.clone(), Action::Pay)
            .call_with(
                session(),
                ToolContext {
                    approver: Arc::new(Decision(consent)),
                },
            )
            .await
    }
}
fn session() -> Value {
    json!({"site":"store.test","checkout_id":"cs_1"})
}

#[tokio::test]
async fn routing_create_update_read_cancel() {
    let f = Fixture::new("regular").await;
    let ucp = Arc::new(Client::for_tests(f.routes.discovery.clone().unwrap()));
    let tools = crate::tools::tools(ucp, Some(f.routes.clone()));
    let tool = |name: &str| tools.iter().find(|t| t.name() == name).unwrap();
    for (site, route) in [("store.test", "ACP"), ("other.test", "UCP")] {
        assert!(
            tool("shop_discover")
                .call(json!({"site":site}))
                .await
                .unwrap()
                .content
                .contains(route)
        );
    }
    assert!(f.pay(true).await.is_err());
    assert_eq!(f.st.lock().unwrap().reads, 0);
    let out = tool("shop_checkout_start")
        .call(json!({"site":"store.test","items":[{"variant_id":"book"}]}))
        .await
        .unwrap();
    assert!(out.content.contains("$12.50"));
    let mut input = session();
    input["option_id"] = json!("std");
    tool("shop_checkout_update").call(input).await.unwrap();
    let mut input = session();
    input["items"] = json!([{"variant_id":"cup"}]);
    tool("shop_checkout_update").call(input).await.unwrap();
    assert!(
        tool("shop_checkout_get")
            .call(session())
            .await
            .unwrap()
            .content
            .contains("cup")
    );
    assert!(
        tool("shop_checkout_cancel")
            .call(session())
            .await
            .unwrap()
            .content
            .contains("canceled")
    );
    assert!(f.pay(true).await.is_err());
}

#[tokio::test]
async fn rejects_changed_terms_and_credentials() {
    for (scenario, consent, tokens) in [
        ("bad-discovery", true, 0),
        ("denied", false, 0),
        ("changed", true, 0),
        ("wrong-wallet", true, 1),
        ("late-change", true, 1),
    ] {
        let f = Fixture::new(scenario).await;
        assert!(f.pay(consent).await.is_err());
        let st = f.st.lock().unwrap();
        assert_eq!((st.tokens, st.posts), (tokens, 0), "{scenario}");
    }
    let f = Fixture::new("regular").await;
    for bad in [
        json!({"site":"store.test","checkout_id":"../pay"}),
        json!({"site":"store.test","checkout_id":"cs_1","token":"abc"}),
    ] {
        assert!(f.routes.session(Action::Pay, bad, None).await.is_err());
    }
    assert_eq!(f.st.lock().unwrap().reads, 0);
}

#[tokio::test]
async fn one_completion_even_on_missing_or_wrong_receipt() {
    for scenario in ["approved", "lost", "unresolved", "wrong-order"] {
        let f = Fixture::new(scenario).await;
        let result = f.pay(true).await;
        if matches!(scenario, "approved" | "lost") {
            let out = result.unwrap();
            assert!(matches!(
                out.verification,
                Some(Verification::MerchantOrder(_))
            ));
            assert!(out.content.contains("order_1") && !out.content.contains("secret"));
        } else {
            assert_eq!(result.err().unwrap(), UNKNOWN);
        }
        assert!(f.pay(true).await.is_err());
        let st = f.st.lock().unwrap();
        assert_eq!((st.tokens, st.posts), (1, 1));
    }
}

#[tokio::test]
async fn checkout_lock_and_receipt_survive_client_recreation() {
    let f = Fixture::new("approved").await;
    let m = &f.routes.merchants["store.test"];
    let guard = f.routes.lock_session("store.test", "cs_1", m).unwrap();
    assert!(f.pay(true).await.is_err());
    // As when a program starting up still has a copy of the lock's file.
    let copy = guard.0.try_clone().unwrap();
    drop(guard);
    f.pay(true).await.unwrap();
    drop(copy);
    let mut restarted = Routes::parse(
        config().to_string().as_bytes(),
        true,
        f.routes.journal.clone(),
    )
    .unwrap();
    restarted.discovery = f.routes.discovery.clone();
    restarted
        .merchants
        .get_mut("store.test")
        .unwrap()
        .api_base_url = m.api_base_url.clone();
    assert!(
        restarted
            .session(Action::Get, session(), None)
            .await
            .unwrap()
            .content
            .contains("order_1")
    );
    f.st.lock().unwrap().session["totals"][2]["amount"] = json!(1299);
    assert_eq!(
        restarted
            .session(Action::Get, session(), None)
            .await
            .err()
            .unwrap(),
        UNKNOWN
    );
    f.st.lock().unwrap().session = quote();
    assert!(
        restarted
            .session(
                Action::Pay,
                session(),
                Some(ToolContext {
                    approver: Arc::new(Decision(true))
                })
            )
            .await
            .is_err()
    );
    assert_eq!(f.st.lock().unwrap().posts, 1);
}

// Registration is environment dependent. Run the real loader in child
// processes so parallel tests never see another test's profile or flags.
#[cfg(all(unix, debug_assertions))]
#[test]
fn connected_registration() {
    use router::Rail;
    use std::{os::unix::fs::PermissionsExt, process::Command};

    const CHILD: &str = "UNIBROW_TEST_ACP_EXPECTED";
    if let Ok(expected) = std::env::var(CHILD) {
        let rail = crate::CommerceRail::configured();
        if expected == "invalid" {
            assert!(rail.is_err());
            return;
        }
        let tools = rail.unwrap().tools();
        let has = |name: &str| tools.iter().any(|t| t.name() == name);
        assert_eq!(has("shop_checkout_get"), expected != "off");
        assert_eq!(has("shop_checkout_pay"), expected == "payments");
        for t in tools {
            assert!(!t.input_schema().to_string().contains("secret"));
        }
        return;
    }
    let root = std::env::temp_dir().join(idempotency_key());
    let dir = root.join("agent-unibrow-beam");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("acp.json");
    std::fs::write(&file, config().to_string()).unwrap();
    for (connected, mode, permissions, expected) in [
        ("0", "payments", 0o600, "off"),
        ("1", "off", 0o600, "off"),
        ("1", "checkout", 0o600, "checkout"),
        ("1", "payments", 0o600, "payments"),
        ("1", "payments", 0o644, "invalid"),
    ] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(permissions)).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "acp::tests::connected_registration"])
            .env(CHILD, expected)
            .env("XDG_CONFIG_HOME", &root)
            .env("UNIBROW_DATA_DIR", &root)
            .env("UNIBROW_BEAM_DESKTOP", "1")
            .env("UNIBROW_EXPERIMENT_PROFILE", "1")
            .env("UNIBROW_BEAM_CONNECTED", connected)
            .env("UNIBROW_BEAM_ACP", mode)
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
