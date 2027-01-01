//! ACP 2026-04-17 REST. Discovery can confirm a configured route, never grant
//! credentials or choose a payment provider. Test stores use a separate client.
use crate::ucp::{Client, Money, idempotency_key};
use futures::future::BoxFuture;
use router::{Effect, Tool, ToolContext, ToolOutput, ToolResult, args::check_keys};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use url::Url;

mod payment;
#[cfg(test)]
mod tests;

const VERSION: &str = "2026-04-17";
const CONFIG_ERROR: &str =
    "ACP disabled: check private acp.json, merchant domains and HTTPS endpoints.";
const BAD: &str = "Invalid ACP checkout. Check the merchant directly before continuing.";
const UNKNOWN: &str =
    "Order outcome unknown. Check order history. Do not resubmit or switch routes.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Merchant {
    api_base_url: String,
    bearer: String,
    payment: Option<Provider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    url: String,
    bearer: String,
    merchant_id: String,
    handler: Value,
    max_cents: u64,
}

pub(crate) struct Routes {
    http: reqwest::Client,
    merchants: BTreeMap<String, Merchant>,
    journal: PathBuf,
    #[cfg(test)]
    discovery: Option<String>,
}

fn endpoint(s: &str) -> bool {
    Url::parse(s).is_ok_and(|u| {
        u.scheme() == "https"
            && u.domain().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.fragment().is_none()
            && u.query().is_none()
            && u.as_str().trim_end_matches('/') == s.trim_end_matches('/')
    })
}

fn identifier(s: &str) -> bool {
    (1..=120).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key]
        .as_str()
        .filter(|id| identifier(id))
        .ok_or_else(|| BAD.into())
}

impl Routes {
    pub(crate) fn load() -> Result<Option<Arc<Self>>, String> {
        if !router::instance::beam_connected() {
            return Ok(None);
        }
        let payments = match std::env::var("UNIBROW_BEAM_ACP").as_deref() {
            Ok("checkout") => false,
            Ok("payments") => true,
            _ => return Ok(None),
        };
        let path = dirs::config_dir()
            .ok_or(CONFIG_ERROR)?
            .join(router::instance::integration_folder())
            .join("acp.json");
        let meta = path.symlink_metadata().map_err(|_| CONFIG_ERROR)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(CONFIG_ERROR.into());
            }
        }
        if !meta.is_file() || meta.len() > 65536 {
            return Err(CONFIG_ERROR.into());
        }
        let raw = std::fs::read(path).map_err(|_| CONFIG_ERROR)?;
        let journal = router::instance::data_dir()
            .ok_or(CONFIG_ERROR)?
            .join("acp-dispatch");
        Self::parse(&raw, payments, journal).map(|r| Some(Arc::new(r)))
    }

    fn parse(raw: &[u8], payments: bool, journal: PathBuf) -> Result<Self, String> {
        let mut merchants: BTreeMap<String, Merchant> =
            serde_json::from_slice(raw).map_err(|_| CONFIG_ERROR)?;
        if merchants.is_empty() {
            return Err(CONFIG_ERROR.into());
        }
        for (site, m) in &mut merchants {
            if !site.contains('.')
                || site.len() > 253
                || site.split('.').any(|s| {
                    s.is_empty()
                        || s.len() > 63
                        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                || !endpoint(&format!("https://{site}"))
                || Client::site_of(site).as_ref() != Ok(site)
                || !endpoint(&m.api_base_url)
                || m.bearer.trim().is_empty()
            {
                return Err(CONFIG_ERROR.into());
            }
            m.api_base_url = m.api_base_url.trim_end_matches('/').into();
            if !payments {
                m.payment = None
            }
            if let Some(p) = &m.payment
                && (!endpoint(&p.url)
                    || p.bearer.trim().is_empty()
                    || !payment::valid_handler(&p.handler)
                    || !identifier(&p.merchant_id)
                    || !(1..=100_000_000).contains(&p.max_cents))
            {
                return Err(CONFIG_ERROR.into());
            }
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .user_agent("Agent/Unibrow")
            .build()
            .map_err(|_| CONFIG_ERROR)?;
        Ok(Self {
            http,
            merchants,
            journal,
            #[cfg(test)]
            discovery: None,
        })
    }

    pub(super) fn enrolled(&self, site: &str) -> bool {
        self.merchants.contains_key(site)
    }

    async fn discover(&self, site: &str) -> Result<&Merchant, String> {
        let m = self
            .merchants
            .get(site)
            .ok_or("No authorized ACP route for this merchant.")?;
        let origin = format!("https://{site}");
        #[cfg(test)]
        let origin = self.discovery.as_ref().unwrap_or(&origin);
        let v = response(self.http.get(format!("{origin}/.well-known/acp.json"))).await?;
        if v["protocol"]["name"] != "acp"
            || !contains(&v["protocol"]["supported_versions"], VERSION)
            || !contains(&v["transports"], "rest")
            || !contains(&v["capabilities"]["services"], "checkout")
            || v["api_base_url"].as_str().map(|s| s.trim_end_matches('/')) != Some(&m.api_base_url)
        {
            return Err(
                "ACP discovery mismatch. No credentials sent. Check merchant configuration.".into(),
            );
        }
        Ok(m)
    }

    pub(super) async fn summary(&self, site: &str) -> ToolResult {
        let m = self.discover(site).await?;
        let pay = if m.payment.is_some() {
            "A payment provider is configured. Completion requires a fresh approval."
        } else {
            "The user pays on the merchant site."
        };
        Ok(ToolOutput::text(
            format!(
                "ACP {VERSION} REST checkout for {site}. Use shop_checkout_start with merchant item IDs, one unit each, USD. {pay}"
            ),
            format!("ACP: {site}"),
        ))
    }

    async fn send(&self, m: &Merchant, path: &str, body: Option<Value>) -> Result<Value, String> {
        let url = format!("{}/checkout_sessions{path}", m.api_base_url);
        let request = match body {
            Some(data) => self
                .http
                .post(url)
                .header("Idempotency-Key", idempotency_key())
                .json(&data),
            None => self.http.get(url),
        };
        response(
            request
                .header("API-Version", VERSION)
                .header("Request-Id", idempotency_key())
                .bearer_auth(&m.bearer),
        )
        .await
    }

    async fn read(&self, m: &Merchant, id: &str) -> Result<Value, String> {
        let v = self.send(m, &format!("/{id}"), None).await?;
        validate(&v, Some(id))?;
        Ok(v)
    }

    pub(super) async fn start(&self, input: &Value, site: &str) -> ToolResult {
        check_keys(input, &["site", "items", "currency"])?;
        if input
            .get("currency")
            .is_some_and(|c| c != "USD" && c != "usd")
        {
            return Err("ACP currently supports USD only.".into());
        }
        let items = items(input)?;
        let m = self.discover(site).await?;
        let capabilities = match &m.payment {
            Some(p) => json!({"payment":{"handlers":[p.handler]}}),
            None => json!({}),
        };
        let co = self
            .send(
                m,
                "",
                Some(json!({"line_items":items,"currency":"usd","capabilities":capabilities})),
            )
            .await?;
        validate(&co, None)?;
        check_items(&co, &items)?;
        let out = describe(site, m, &co)?;
        self.remember(site, field(&co, "id")?, m)?;
        Ok(out)
    }

    // This private record binds a session to its original merchant API even
    // across restarts. Never let a model attach to an arbitrary session ID.
    fn session_file(&self, site: &str, id: &str) -> PathBuf {
        self.journal.join(site).join(format!("{id}.session"))
    }

    fn remember(&self, site: &str, id: &str, m: &Merchant) -> Result<(), String> {
        use std::io::Write;
        let path = self.session_file(site, id);
        let error = "Could not record a new ACP session. Verify it with the merchant.";
        std::fs::create_dir_all(self.journal.join(site)).map_err(|_| error)?;
        let mut f = std::fs::File::create_new(path).map_err(|_| error)?;
        f.write_all(m.api_base_url.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|_| error.into())
    }

    fn lock_session(&self, site: &str, id: &str, m: &Merchant) -> Result<SessionLock, String> {
        use std::io::Read;
        let err = "This ACP checkout was not created here for this merchant.";
        let file = std::fs::File::open(self.session_file(site, id)).map_err(|_| err)?;
        file.try_lock()
            .map_err(|_| "Checkout busy. Wait for the current operation.")?;
        let mut file = SessionLock(file);
        let mut base = String::new();
        file.0.read_to_string(&mut base).map_err(|_| err)?;
        if base != m.api_base_url {
            return Err(err.into());
        }
        Ok(file)
    }
}

fn contains(v: &Value, value: &str) -> bool {
    v.as_array().is_some_and(|a| a.iter().any(|s| s == value))
}

async fn response(req: reqwest::RequestBuilder) -> Result<Value, String> {
    let mut r = req
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| "ACP request failed. Verify state before retrying.")?;
    if !r.status().is_success() {
        return Err(format!(
            "ACP HTTP {}. Check merchant status before retrying.",
            r.status().as_u16()
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(|_| BAD)? {
        if buf.len() + chunk.len() > 512 * 1024 {
            return Err(BAD.into());
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf).map_err(|_| BAD.into())
}

// The pinned Item request schema has no quantity property. Never silently
// reduce a basket or guess how a merchant encodes multi-unit purchases.
fn items(v: &Value) -> Result<Vec<Value>, String> {
    let mut ids = Vec::new();
    for i in v["items"]
        .as_array()
        .filter(|a| (1..=20).contains(&a.len()))
        .ok_or("Expected 1–20 items.")?
    {
        check_keys(i, &["variant_id", "quantity"])?;
        let id = field(i, "variant_id")?;
        if i.get("quantity").is_some_and(|n| n != 1) || ids.iter().any(|x: &Value| x["id"] == id) {
            return Err("ACP supports one of each distinct item. Use merchant checkout for other quantities.".into());
        }
        ids.push(json!({"id":id}));
    }
    Ok(ids)
}

fn check_items(co: &Value, items: &[Value]) -> Result<(), String> {
    let lines = co["line_items"].as_array().ok_or(BAD)?;
    if lines.len() != items.len()
        || items.iter().any(|i| {
            !lines
                .iter()
                .any(|l| l["item"]["id"] == i["id"] && l["quantity"] == 1)
        })
    {
        return Err("Merchant returned a different basket. Stop and review.".into());
    }
    Ok(())
}

fn validate(v: &Value, expected: Option<&str>) -> Result<(), String> {
    let id = field(v, "id")?;
    field(v, "status")?;
    if expected.is_some_and(|e| e != id) || !matches!(v["currency"].as_str(), Some("USD" | "usd")) {
        return Err(BAD.into());
    }
    let lines = v["line_items"]
        .as_array()
        .filter(|a| (1..=20).contains(&a.len()))
        .ok_or(BAD)?;
    for line in lines {
        field(line, "id")?;
        field(&line["item"], "id")?;
        if line["quantity"] != 1
            || lines
                .iter()
                .filter(|l| l["id"] == line["id"] || l["item"]["id"] == line["item"]["id"])
                .count()
                != 1
        {
            return Err(BAD.into());
        }
    }
    for t in v["totals"]
        .as_array()
        .filter(|a| a.len() <= 30)
        .ok_or(BAD)?
    {
        field(t, "type")?;
        if !t["amount"].is_i64() || t.get("currency").is_some_and(|c| c != "usd" && c != "USD") {
            return Err(BAD.into());
        }
    }
    Ok(())
}

fn describe(site: &str, m: &Merchant, v: &Value) -> ToolResult {
    let id = field(v, "id")?;
    let status = field(v, "status")?;
    let mut s = format!("ACP {site} · checkout_id {id} · {status}\n{}\n", terms(v)?);
    for opt in v["fulfillment_options"]
        .as_array()
        .into_iter()
        .flatten()
        .take(20)
    {
        s.push_str(&format!(
            "{} option_id {}\n",
            field(opt, "type")?,
            field(opt, "id")?
        ));
    }
    if status == "completed" {
        s.push_str(&format!(
            "Merchant order {}. Do not repeat.",
            payment::receipt(v, id)?
        ));
    } else if matches!(
        status,
        "pending_approval" | "complete_in_progress" | "in_progress"
    ) {
        s.push_str("Pending. Check status only. Do not repeat.");
    } else if !matches!(status, "expired" | "canceled") {
        if let Some(raw) = v["continue_url"].as_str() {
            let u = Url::parse(raw).map_err(|_| BAD)?;
            if u.scheme() != "https"
                || u.username() != ""
                || u.password().is_some()
                || u.port().is_some()
                || Client::site_of(raw)? != site
            {
                return Err("Refused untrusted merchant handoff.".into());
            }
            s.push_str(&format!("User checkout: {u}\n"));
        }
        if payment::eligible(m, v).is_ok() {
            s.push_str("shop_checkout_pay can request a one-time approval.")
        } else {
            s.push_str("User must finish on the merchant site.")
        }
    }
    Ok(ToolOutput::text(s, format!("ACP {site} · {status}")))
}

fn terms(v: &Value) -> Result<String, String> {
    let mut parts = Vec::new();
    for line in v["line_items"].as_array().ok_or(BAD)? {
        let name = line["item"]["name"]
            .as_str()
            .or(line["name"].as_str())
            .unwrap_or("");
        let label: String = name
            .chars()
            .filter(|c| c.is_ascii_graphic() || *c == ' ')
            .take(60)
            .collect();
        parts.push(format!("1 × {} {label}", field(&line["item"], "id")?));
    }
    for t in v["totals"].as_array().ok_or(BAD)? {
        parts.push(format!(
            "{} {}",
            field(t, "type")?,
            Money::from_value(t, crate::ucp::Currency::parse("USD"))
                .ok_or(BAD)?
                .show()
        ));
    }
    Ok(parts.join(" · "))
}

#[derive(Clone, Copy)]
enum Action {
    Get,
    Update,
    Cancel,
    Pay,
}

/// Holds a checkout for one operation at a time. Closing the file isn't
/// enough to let go: a program started meanwhile, such as an agent, has a
/// copy of it until it gets going, and the lock lasts as long as any copy.
struct SessionLock(std::fs::File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

struct Session(Arc<Routes>, Action);

impl Routes {
    pub(super) fn tools(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        [Action::Get, Action::Update, Action::Cancel, Action::Pay]
            .into_iter()
            .filter(|a| {
                !matches!(a, Action::Pay) || self.merchants.values().any(|m| m.payment.is_some())
            })
            .map(|a| Arc::new(Session(self.clone(), a)) as Arc<dyn Tool>)
            .collect()
    }

    async fn session(&self, action: Action, input: Value, ctx: Option<ToolContext>) -> ToolResult {
        let mut allowed = vec!["site", "checkout_id"];
        if matches!(action, Action::Update) {
            allowed.extend(["items", "option_id"])
        }
        check_keys(&input, &allowed)?;
        let site = Client::site_of(input["site"].as_str().ok_or(BAD)?)?;
        let id = field(&input, "checkout_id")?;
        let m = self.discover(&site).await?;
        let _guard = self.lock_session(&site, id, m)?;
        let current = self.read(m, id).await?;
        let dispatched = self.marker(&site, id).try_exists().map_err(|_| UNKNOWN)?;
        if matches!(action, Action::Get) {
            if dispatched
                && (current["status"] != "completed"
                    || std::fs::read(self.marker(&site, id)).map_err(|_| UNKNOWN)?
                        != payment::fingerprint(&current))
            {
                return Err(UNKNOWN.into());
            }
            return describe(&site, m, &current);
        }
        if !matches!(
            current["status"].as_str(),
            Some(
                "incomplete"
                    | "not_ready_for_payment"
                    | "ready_for_payment"
                    | "requires_escalation"
            )
        ) {
            return Err("Checkout cannot be changed or submitted in its current state.".into());
        }
        if dispatched {
            return Err(UNKNOWN.into());
        }
        let co = match action {
            Action::Update => {
                let path = format!("/{id}");
                match (input.get("items"), input.get("option_id")) {
                    (Some(_), None) => {
                        let items = items(&input)?;
                        let co = self
                            .send(m, &path, Some(json!({"line_items":items})))
                            .await?;
                        check_items(&co, &items)?;
                        co
                    }
                    (None, Some(_)) => {
                        let option = field(&input, "option_id")?;
                        let opt = current["fulfillment_options"]
                            .as_array()
                            .and_then(|a| a.iter().find(|o| o["id"] == option))
                            .ok_or("Unknown fulfillment option.")?;
                        let ty = field(opt, "type")?;
                        let ids: Vec<_> = current["line_items"]
                            .as_array()
                            .ok_or(BAD)?
                            .iter()
                            .map(|l| &l["id"])
                            .collect();
                        let body = json!({"selected_fulfillment_options":[{"type":ty,"option_id":option,"item_ids":ids}]});
                        let updated = self.send(m, &path, Some(body.clone())).await?;
                        if updated["selected_fulfillment_options"]
                            != body["selected_fulfillment_options"]
                        {
                            return Err("Fulfillment choice not confirmed. Check status.".into());
                        }
                        updated
                    }
                    _ => return Err("Supply exactly one of items or option_id.".into()),
                }
            }
            Action::Cancel => {
                let v = self
                    .send(m, &format!("/{id}/cancel"), Some(json!({})))
                    .await?;
                if v["status"] != "canceled" {
                    return Err("Cancellation unconfirmed. Check status.".into());
                }
                v
            }
            Action::Pay => {
                return self
                    .pay(
                        m,
                        &site,
                        id,
                        current,
                        ctx.ok_or("Payment requires approval.")?,
                    )
                    .await;
            }
            Action::Get => unreachable!(),
        };
        validate(&co, Some(id))?;
        describe(&site, m, &co)
    }
}

impl Tool for Session {
    fn name(&self) -> &'static str {
        match self.1 {
            Action::Get => "shop_checkout_get",
            Action::Update => "shop_checkout_update",
            Action::Cancel => "shop_checkout_cancel",
            Action::Pay => "shop_checkout_pay",
        }
    }
    fn description(&self) -> &'static str {
        match self.1 {
            Action::Get => {
                "Check an ACP checkout or order status. Only read after an uncertain payment."
            }
            Action::Update => {
                "Replace an ACP basket with items, or select one offered option_id for all lines."
            }
            Action::Cancel => "Cancel an open ACP checkout session. Cannot cancel an order.",
            Action::Pay => {
                "Request one reviewed ACP payment for a ready checkout. Only when asked to buy. Never repeat or switch routes after an uncertain result."
            }
        }
    }
    fn input_schema(&self) -> Value {
        let mut props = json!({"site":{"type":"string"},"checkout_id":{"type":"string"}});
        if matches!(self.1, Action::Update) {
            props["items"] = json!({"type":"array","items":{"type":"object","properties":{"variant_id":{"type":"string"},"quantity":{"type":"integer","enum":[1]}},"required":["variant_id"],"additionalProperties":false}});
            props["option_id"] = json!({"type":"string"});
        }
        json!({"type":"object","properties":props,"required":["site","checkout_id"],"additionalProperties":false})
    }
    fn effect(&self) -> Effect {
        if matches!(self.1, Action::Get) {
            Effect::Read
        } else {
            Effect::Stage
        }
    }
    fn site_acted_on(&self, input: &Value) -> BoxFuture<'static, Option<String>> {
        let site = input["site"].as_str().and_then(|s| Client::site_of(s).ok());
        Box::pin(async move { site })
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let (r, a) = (self.0.clone(), self.1);
        Box::pin(async move {
            if matches!(a, Action::Pay) {
                return Err("Payment requires approval.".into());
            }
            r.session(a, input, None).await
        })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let (r, a) = (self.0.clone(), self.1);
        Box::pin(async move { r.session(a, input, Some(ctx)).await })
    }
}
