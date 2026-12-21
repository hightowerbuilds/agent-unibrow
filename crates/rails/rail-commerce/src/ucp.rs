//! UCP discovery and the MCP shopping service.
//!
//! - `/.well-known/ucp` → [`Manifest`]: protocol version, the shopping
//!   service's MCP endpoint, capabilities, payment handlers.
//! - [`Client::call`]: one `tools/call` on that endpoint, with the agent
//!   profile in `meta`, protocol errors turned into readable messages and
//!   the store's business messages (out of stock, not found) kept.
//! - Prices are integers in the currency's minor units ([`Money`]).

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where stores fetch the app's agent profile from, unless
/// `UNIBROW_UCP_PROFILE` says otherwise.
pub(crate) const DEFAULT_PROFILE: &str = "https://www.hightowerbuilds.com/.well-known/ucp";
/// Manifests are kept this long per site.
const MANIFEST_TTL: Duration = Duration::from_secs(10 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);

/// What a store advertises at `/.well-known/ucp`, as much of it as the
/// rail uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// The site asked for (`allbirds.com`).
    pub site: String,
    pub version: String,
    /// The shopping service's MCP endpoint.
    pub endpoint: Option<String>,
    /// Capability names (`dev.ucp.shopping.checkout`, …).
    pub capabilities: Vec<String>,
    /// Payment handler ids (`dev.shopify.shop_pay`, `com.google.pay`).
    pub payment_handlers: Vec<String>,
}

impl Manifest {
    /// Parses a manifest document. `Err` when it isn't one.
    pub fn parse(site: &str, v: &Value) -> Result<Self, String> {
        let ucp = v.get("ucp").ok_or("no `ucp` object in the manifest")?;
        let version = ucp["version"].as_str().ok_or("manifest has no `ucp.version`")?.to_string();
        let endpoint = ucp["services"]["dev.ucp.shopping"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["transport"] == "mcp")
            .and_then(|s| s["endpoint"].as_str().map(str::to_string));
        let capabilities = ucp["capabilities"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
        let payment_handlers = match &ucp["payment_handlers"] {
            Value::Object(o) => o.keys().cloned().collect(),
            Value::Array(a) => a.iter().filter_map(|h| h["id"].as_str().map(str::to_string)).collect(),
            _ => Vec::new(),
        };
        Ok(Self { site: site.to_string(), version, endpoint, capabilities, payment_handlers })
    }

    pub fn can(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// One paragraph for the agent.
    pub fn summary(&self) -> String {
        let short = |c: &String| c.trim_start_matches("dev.ucp.shopping.").trim_start_matches("dev.ucp.").to_string();
        format!(
            "{} supports UCP {} ({}). Capabilities: {}. Payment handlers: {}.",
            self.site,
            self.version,
            match &self.endpoint {
                Some(e) => format!("shopping over MCP at {e}"),
                None => "no MCP shopping endpoint".to_string(),
            },
            if self.capabilities.is_empty() { "none listed".to_string() } else { self.capabilities.iter().map(short).collect::<Vec<_>>().join(", ") },
            if self.payment_handlers.is_empty() { "none (checkout finishes on the store's own pages)".to_string() } else { self.payment_handlers.join(", ") },
        )
    }
}

/// An amount in a currency's minor units, as UCP sends prices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Money {
    pub amount: i64,
    pub currency: Currency,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Currency(pub [u8; 3]);

impl Currency {
    pub fn parse(code: &str) -> Option<Self> {
        let b = code.trim().to_ascii_uppercase().into_bytes();
        (b.len() == 3).then(|| Currency([b[0], b[1], b[2]]))
    }

    pub fn code(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("???")
    }

    /// Minor-unit digits: 0 for yen, 2 for most.
    pub(crate) fn exponent(&self) -> u32 {
        match self.code() {
            "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "HUF" => 0,
            "BHD" | "KWD" | "OMR" | "JOD" | "TND" => 3,
            _ => 2,
        }
    }

    fn symbol(&self) -> Option<&'static str> {
        Some(match self.code() {
            "USD" => "$",
            "EUR" => "€",
            "GBP" => "£",
            "JPY" => "¥",
            "CAD" => "CA$",
            "AUD" => "A$",
            "INR" => "₹",
            _ => return None,
        })
    }
}

impl Money {
    /// From a UCP `{"amount": 600, "currency": "USD"}` value, or a bare
    /// amount with the checkout's currency.
    pub fn from_value(v: &Value, fallback: Option<Currency>) -> Option<Self> {
        let amount = v.get("amount").and_then(Value::as_i64).or_else(|| v.as_i64())?;
        let currency = v.get("currency").and_then(Value::as_str).and_then(Currency::parse).or(fallback)?;
        Some(Self { amount, currency })
    }

    /// "$12.99", "¥1200", "1,299.00 SEK".
    pub fn show(&self) -> String {
        let exp = self.currency.exponent();
        let neg = self.amount < 0;
        let abs = self.amount.unsigned_abs();
        let scale = 10u64.pow(exp);
        let (whole, frac) = (abs / scale, abs % scale);
        let mut digits = whole.to_string();
        let mut grouped = String::new();
        while digits.len() > 3 {
            let tail = digits.split_off(digits.len() - 3);
            grouped = format!(",{tail}{grouped}");
        }
        let whole = format!("{digits}{grouped}");
        let number = if exp == 0 { whole } else { format!("{whole}.{frac:0width$}", width = exp as usize) };
        let sign = if neg { "-" } else { "" };
        match self.currency.symbol() {
            Some(s) => format!("{sign}{s}{number}"),
            None => format!("{sign}{number} {}", self.currency.code()),
        }
    }
}

/// A store's answer that isn't an error at the protocol level but says
/// something happened: `not_found`, `out_of_stock`, `cart_canceled`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Message {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

impl Message {
    pub fn line(&self) -> String {
        let what = if self.content.is_empty() { self.code.clone() } else { format!("{} ({})", self.content, self.code) };
        match &self.severity {
            Some(s) if s == "unrecoverable" => format!("{what}: can't be fixed in this cart."),
            _ => what,
        }
    }
}

/// Reads `messages` off a result object.
pub fn messages(v: &Value) -> Vec<Message> {
    v["messages"].as_array().map(|a| a.iter().filter_map(|m| serde_json::from_value(m.clone()).ok()).collect()).unwrap_or_default()
}

/// A call's outcome: the structured result (the `cart`, `checkout`,
/// `products`… object) and the store's messages.
#[derive(Clone, Debug)]
pub struct Reply {
    pub result: Value,
    pub messages: Vec<Message>,
}

pub struct Client {
    http: reqwest::Client,
    profile: String,
    /// Every site's manifest comes from here instead of the site itself
    /// (local fixtures in evals).
    test_base: Option<String>,
    manifests: Mutex<HashMap<String, (Instant, Manifest)>>,
}

impl Client {
    pub fn from_env() -> Self {
        let profile = std::env::var("UNIBROW_UCP_PROFILE").ok().filter(|p| !p.trim().is_empty()).unwrap_or_else(|| DEFAULT_PROFILE.into());
        Self::with_profile(profile, None)
    }

    pub fn for_tests(base: String) -> Self {
        let profile = format!("{}/.well-known/ucp", base.trim_end_matches('/'));
        Self::with_profile(profile, Some(base))
    }

    fn with_profile(profile: String, test_base: Option<String>) -> Self {
        let mut builder = reqwest::Client::builder().timeout(TIMEOUT).user_agent("agent-unibrow (UCP platform)");
        if test_base.is_some() {
            builder = builder.no_proxy().redirect(reqwest::redirect::Policy::none());
        }
        let http = builder.build().expect("http client");
        Self { http, profile, test_base, manifests: Mutex::new(HashMap::new()) }
    }

    pub(crate) fn require_fixture(&self, url: &str) -> Result<(), String> {
        if self.test_base.is_none() || !router::instance::test() {
            return Err("Simulation requires a local test merchant.".into());
        }
        self.check_fixture_url(url)
    }

    pub(crate) fn fixture_http(&self) -> &reqwest::Client { &self.http }

    fn check_fixture_url(&self, url: &str) -> Result<(), String> {
        let Some(base) = &self.test_base else { return Ok(()) };
        let valid = url::Url::parse(url).ok().zip(url::Url::parse(base).ok()).is_some_and(|(u, base)| {
            u.scheme() == "http"
                && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
                && u.origin() == base.origin()
                && u.username().is_empty()
                && u.password().is_none()
        });
        if valid { Ok(()) } else { Err("Test commerce requires the same loopback origin.".into()) }
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// `shop.example.com` from whatever the agent typed: a URL, a host,
    /// a host with `www.`.
    pub fn site_of(input: &str) -> Result<String, String> {
        let t = input.trim();
        if t.is_empty() {
            return Err("Invalid input: `site` is required (a store's domain, like allbirds.com)".into());
        }
        let with_scheme = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
        let u = url::Url::parse(&with_scheme).map_err(|_| format!("Invalid input: `{t}` isn't a site"))?;
        let host = u.host_str().ok_or_else(|| format!("Invalid input: `{t}` isn't a site"))?;
        Ok(router::site::bare_host(host))
    }

    fn manifest_url(&self, site: &str) -> String {
        match &self.test_base {
            Some(base) => format!("{}/.well-known/ucp", base.trim_end_matches('/')),
            None => format!("https://{site}/.well-known/ucp"),
        }
    }

    /// The store's manifest, fetched once per ten minutes.
    pub(crate) async fn manifest(&self, site: &str) -> Result<Manifest, String> {
        if let Some((at, m)) = self.manifests.lock().unwrap_or_else(|e| e.into_inner()).get(site)
            && at.elapsed() < MANIFEST_TTL
        {
            return Ok(m.clone());
        }
        let url = self.manifest_url(site);
        self.check_fixture_url(&url)?;
        let resp = self.http.get(&url).header("Accept", "application/json").send().await.map_err(|e| format!("Couldn't reach {site}: {e}"))?;
        if resp.status().as_u16() == 404 {
            return Err(format!("{site} doesn't publish a UCP manifest (no /.well-known/ucp), so it can't be shopped through the protocol. Use the browser tools on its site instead."));
        }
        if !resp.status().is_success() {
            return Err(format!("{site} answered HTTP {} for its UCP manifest.", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|_| format!("{site}'s /.well-known/ucp isn't JSON, so it isn't a UCP store."))?;
        let m = Manifest::parse(site, &v).map_err(|e| format!("{site}'s UCP manifest: {e}"))?;
        self.manifests.lock().unwrap_or_else(|e| e.into_inner()).insert(site.to_string(), (Instant::now(), m.clone()));
        Ok(m)
    }

    /// The endpoint to shop `site` at, or why there is none.
    async fn endpoint(&self, site: &str) -> Result<(Manifest, String), String> {
        let m = self.manifest(site).await?;
        match &m.endpoint {
            Some(e) => Ok((m.clone(), e.clone())),
            None => Err(format!("{site} publishes UCP but no MCP shopping endpoint; use the browser tools on its site.")),
        }
    }

    /// `arguments` for a tool call: the agent profile plus the call's own.
    pub fn arguments(&self, mut args: Value, idempotency: Option<&str>) -> Value {
        let mut meta = json!({"ucp-agent": {"profile": self.profile}});
        if let Some(k) = idempotency {
            meta["idempotency-key"] = json!(k);
        }
        if !args.is_object() {
            args = json!({});
        }
        args["meta"] = meta;
        args
    }

    /// One `tools/call` on the store's shopping endpoint. `result_key` is
    /// the object expected in `structuredContent` (`cart`, `checkout`…);
    /// the whole structured content is returned when it isn't there.
    pub async fn call(&self, site: &str, tool: &str, args: Value, idempotency: Option<&str>) -> Result<Reply, String> {
        let (_, endpoint) = self.endpoint(site).await?;
        self.check_fixture_url(&endpoint)?;
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": tool, "arguments": self.arguments(args, idempotency)},
        });
        let resp = self
            .http
            .post(&endpoint)
            .header("Accept", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Couldn't reach {site}'s shopping endpoint: {e}"))?;
        let status = resp.status();
        let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
        let text = resp.text().await.map_err(|e| format!("{site}: {e}"))?;
        if status.as_u16() == 429 {
            return Err(format!(
                "{site} is rate-limiting shopping calls{}. Wait before trying again.",
                retry_after.map(|r| format!(" (retry after {r} s)")).unwrap_or_default()
            ));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| format!("{site} answered HTTP {status} with something that isn't JSON-RPC."))?;
        let reply=parse_reply(site, &v, self.profile())?;
        for key in ["checkout","cart"] {
            if let Some(url)=reply.result.get(key).unwrap_or(&reply.result)["continue_url"].as_str(){
                self.check_fixture_url(url)?;
            }
        }
        Ok(reply)
    }
}

/// Turns a JSON-RPC response into a [`Reply`] or a readable error.
pub(crate) fn parse_reply(site: &str, v: &Value, profile: &str) -> Result<Reply, String> {
    if let Some(err) = v.get("error") {
        let code = err["code"].as_i64().unwrap_or(0);
        let data_code = err["data"]["code"].as_str().unwrap_or("");
        let detail = err["data"]["content"].as_str().or(err["message"].as_str()).unwrap_or("");
        return Err(match (code, data_code) {
            (-32001, "profile_unreachable" | "invalid_profile_url") => format!(
                "{site} couldn't fetch this app's UCP agent profile at {profile} ({detail}). The profile has to be \
                 reachable on the public web before stores will answer; tell the user, and use the browser tools on \
                 the site meanwhile."
            ),
            (-32001, _) => format!("{site} refused the call at discovery ({data_code}: {detail})."),
            (-32000, _) => format!("{site}'s shopping endpoint refused the call ({detail})."),
            _ => format!("{site} answered an error ({code}: {detail})."),
        });
    }
    let result = &v["result"];
    if result["isError"].as_bool().unwrap_or(false) {
        let text = result["content"]
            .as_array()
            .and_then(|c| c.iter().find_map(|x| x["text"].as_str()))
            .unwrap_or("the store reported an error");
        return Err(format!("{site}: {text}"));
    }
    let structured = result.get("structuredContent").cloned().unwrap_or(Value::Null);
    // Some servers only answer with text content holding JSON.
    let structured = if structured.is_null() {
        result["content"]
            .as_array()
            .and_then(|c| c.iter().find_map(|x| x["text"].as_str()))
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .unwrap_or(Value::Null)
    } else {
        structured
    };
    if structured.is_null() {
        return Err(format!("{site} answered without any content."));
    }
    // Messages live on the inner object (`cart.messages`) or at the top.
    let mut msgs = messages(&structured);
    for key in ["cart", "checkout", "order", "catalog", "product"] {
        if let Some(inner) = structured.get(key) {
            msgs.extend(messages(inner));
        }
    }
    Ok(Reply { result: structured, messages: msgs })
}

/// A fresh idempotency key (a UUID v4).
pub(crate) fn idempotency_key() -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = |s: &[u8]| s.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", h(&b[0..4]), h(&b[4..6]), h(&b[6..8]), h(&b[8..10]), h(&b[10..16]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allbirds() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/allbirds-manifest.json")).unwrap()
    }

    #[test]
    fn reads_a_shopify_manifest() {
        let m = Manifest::parse("allbirds.com", &allbirds()).unwrap();
        assert_eq!(m.version, "2026-08-25");
        assert_eq!(m.endpoint.as_deref(), Some("https://weareallbirds.myshopify.com/api/ucp/mcp"));
        assert!(m.can("dev.ucp.shopping.cart"));
        assert!(m.can("dev.ucp.shopping.checkout"));
        let s = m.summary();
        assert!(s.starts_with("allbirds.com supports UCP 2026-08-25 (shopping over MCP at https://weareallbirds.myshopify.com/api/ucp/mcp)"), "{s}");
        assert!(s.contains("checkout"), "{s}");
        assert!(Manifest::parse("x.test", &json!({"hello": 1})).is_err());
    }

    #[test]
    fn money_shows_in_the_currency() {
        let usd = Money::from_value(&json!({"amount": 129900, "currency": "USD"}), None).unwrap();
        assert_eq!(usd.show(), "$1,299.00");
        let yen = Money::from_value(&json!({"amount": 1200, "currency": "JPY"}), None).unwrap();
        assert_eq!(yen.show(), "¥1,200");
        let sek = Money::from_value(&json!(5), Currency::parse("sek")).unwrap();
        assert_eq!(sek.show(), "0.05 SEK");
        let neg = Money { amount: -250, currency: Currency::parse("EUR").unwrap() };
        assert_eq!(neg.show(), "-€2.50");
        assert!(Money::from_value(&json!({"amount": 1}), None).is_none(), "no currency anywhere");
    }

    #[test]
    fn sites_are_normalized() {
        assert_eq!(Client::site_of("https://www.Allbirds.com/products/x?y=1").unwrap(), "allbirds.com");
        assert_eq!(Client::site_of("allbirds.com").unwrap(), "allbirds.com");
        assert!(Client::site_of("").is_err());
    }

    #[test]
    fn arguments_carry_the_profile() {
        let c = Client::with_profile("https://p.test/.well-known/ucp".into(), None);
        let a = c.arguments(json!({"catalog": {"query": "socks"}}), Some("k1"));
        assert_eq!(a["meta"]["ucp-agent"]["profile"], "https://p.test/.well-known/ucp");
        assert_eq!(a["meta"]["idempotency-key"], "k1");
        assert_eq!(a["catalog"]["query"], "socks");
        assert!(c.arguments(json!({}), None)["meta"].get("idempotency-key").is_none());
    }

    #[test]
    fn discovery_errors_are_explained() {
        let v = json!({"jsonrpc": "2.0", "id": 3, "error": {"code": -32001, "message": "UCP discovery failed",
            "data": {"code": "profile_unreachable", "content": "Unable to fetch agent profile: Http error", "continue_url": "https://x/"}}});
        let e = parse_reply("allbirds.com", &v, "https://p.test/.well-known/ucp").unwrap_err();
        assert!(e.contains("couldn't fetch this app's UCP agent profile at https://p.test/.well-known/ucp"), "{e}");
        assert!(e.contains("browser tools"));
        let other = json!({"error": {"code": -32000, "message": "throttled", "data": {}}});
        assert!(parse_reply("s.test", &other, "p").unwrap_err().contains("refused the call"));
    }

    #[test]
    fn replies_keep_the_stores_messages() {
        let v = json!({"result": {"structuredContent": {"cart": {"id": "gid://shopify/Cart/1", "currency": "USD",
            "messages": [{"type": "warning", "code": "quantity_adjusted", "content": "Only 2 left", "path": "$.line_items[0]"}]}}}});
        let r = parse_reply("s.test", &v, "p").unwrap();
        assert_eq!(r.result["cart"]["id"], "gid://shopify/Cart/1");
        assert_eq!(r.messages.len(), 1);
        assert_eq!(r.messages[0].line(), "Only 2 left (quantity_adjusted)");
        let gone = json!({"result": {"structuredContent": {"cart": {"messages": [{"type": "error", "code": "not_found", "severity": "unrecoverable"}]}}}});
        assert!(parse_reply("s.test", &gone, "p").unwrap().messages[0].line().contains("can't be fixed"));
        // Text content holding JSON, and tool errors.
        let text = json!({"result": {"content": [{"type": "text", "text": "{\"products\": []}"}]}});
        assert_eq!(parse_reply("s.test", &text, "p").unwrap().result["products"], json!([]));
        let err = json!({"result": {"isError": true, "content": [{"type": "text", "text": "Variant not found"}]}});
        assert_eq!(parse_reply("s.test", &err, "p").unwrap_err(), "s.test: Variant not found");
    }

    /// Calls the real Allbirds store with the hosted profile: manifest,
    /// a search, and a cart (nothing is bought). Run with
    /// `cargo test -p rail-commerce live -- --ignored`.
    #[test]
    #[ignore]
    fn live_allbirds() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let c = Client::from_env();
        rt.block_on(async {
            let m = c.manifest("allbirds.com").await.expect("manifest");
            assert!(m.endpoint.as_deref().unwrap_or("").ends_with("/api/ucp/mcp"), "{m:?}");
            let r = c.call("allbirds.com", "search_catalog", json!({"catalog": {"query": "wool runner", "pagination": {"limit": 2}}}), None).await.expect("search");
            let products = r.result["products"].as_array().expect("products");
            assert!(!products.is_empty());
            let variant = products
                .iter()
                .flat_map(|p| p["variants"].as_array().cloned().unwrap_or_default())
                .find(|v| v["availability"]["available"] == true)
                .expect("an in-stock variant");
            let cart = c
                .call("allbirds.com", "create_cart", json!({"cart": {"line_items": [{"item": {"id": variant["id"]}, "quantity": 1}], "context": {"address_country": "US"}}}), None)
                .await
                .expect("cart");
            assert!(cart.result["id"].as_str().unwrap_or("").starts_with("gid://shopify/Cart/"), "{}", cart.result);
            assert!(cart.result["continue_url"].is_string());
        });
    }

    #[test]
    fn idempotency_keys_are_uuids() {
        let k = idempotency_key();
        assert_eq!(k.len(), 36);
        assert_eq!(k.as_bytes()[14], b'4');
        assert_ne!(k, idempotency_key());
    }
}

#[test]
fn sandbox_handoffs_stay_local() {
    let c = Client::for_tests("http://localhost:8080".into());
    assert!(c.check_fixture_url("http://localhost:8080/pay").is_ok());
    for url in ["https://example.test", "http://localhost:8000/pay", "http://localhost.example.test:8080"] {
        assert!(c.check_fixture_url(url).is_err());
    }
    assert!(Client::for_tests("http://shop.test".into()).check_fixture_url("http://shop.test/api").is_err());
}
