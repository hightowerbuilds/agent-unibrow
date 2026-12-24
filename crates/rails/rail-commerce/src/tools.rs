//! The shopping tools. Names start with `shop_`. Reading a store's manifest
//! and catalog is `Read`; carts and checkout sessions are `Stage` (they
//! hold items and quote totals, and can't charge anything); paying is
//! handed to the browser for UCP. ACP has a separate mid-call approval.

use crate::ucp::{Client, Currency, Money, Reply, idempotency_key};
use futures::future::BoxFuture;
use router::args::check_keys;
use router::{Effect, Tool, ToolOutput, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::acp::Routes;

pub(super) fn tools(client: Arc<Client>, acp: Option<Arc<Routes>>) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(Discover(client.clone(), acp.clone())),
        Arc::new(Search(client.clone())),
        Arc::new(Product(client.clone())),
        Arc::new(CartCreate(client.clone())),
        Arc::new(CartGet(client.clone())),
        Arc::new(CartUpdate(client.clone())),
        Arc::new(CartCancel(client.clone())),
        Arc::new(CheckoutStart(client, acp.clone())),
    ];
    if let Some(routes) = acp { tools.extend(routes.tools()); }
    tools
}

fn arg_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input[key].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("Invalid input: `{key}` is required"))
}

fn site_arg(input: &Value) -> Result<String, String> {
    Client::site_of(arg_str(input, "site")?)
}

/// `{"line_items": [{"item": {"id": variant}, "quantity": n}]}` from the
/// tool's `items`.
fn line_items(input: &Value) -> Result<Vec<Value>, String> {
    let items = input["items"].as_array().filter(|a| !a.is_empty()).ok_or("Invalid input: `items` is required: a list of {variant_id, quantity}")?;
    items
        .iter()
        .map(|it| {
            let id = it["variant_id"].as_str().filter(|s| !s.is_empty()).ok_or("Invalid input: each item needs a `variant_id` (from shop_search or shop_product)")?;
            let qty = it["quantity"].as_u64().unwrap_or(1);
            if qty == 0 {
                return Err("Invalid input: `quantity` must be at least 1 (leave an item out to remove it)".into());
            }
            let mut li = json!({"item": {"id": id}, "quantity": qty});
            if let Some(line) = it["line_id"].as_str() {
                li["id"] = json!(line);
            }
            Ok(li)
        })
        .collect()
}

/// Optional buyer hints (`context`) from the tool input.
fn context(input: &Value) -> Option<Value> {
    let mut c = serde_json::Map::new();
    for (from, to) in [("country", "address_country"), ("region", "address_region"), ("postal_code", "postal_code"), ("currency", "currency"), ("language", "language")] {
        if let Some(v) = input[from].as_str().filter(|s| !s.is_empty()) {
            c.insert(to.into(), json!(v));
        }
    }
    (!c.is_empty()).then_some(Value::Object(c))
}

fn currency_of(v: &Value) -> Option<Currency> {
    v["currency"].as_str().and_then(Currency::parse)
}

fn money(v: &Value, cur: Option<Currency>) -> String {
    Money::from_value(v, cur).map(|m| m.show()).unwrap_or_else(|| "?".into())
}

/// A product (search result or detail) as lines the agent can act on:
/// the variant ids are what carts take.
fn describe_product(p: &Value, verbose: bool) -> String {
    let title = p["title"].as_str().unwrap_or("(untitled)");
    let id = p["id"].as_str().unwrap_or("");
    let cur = currency_of(p).or_else(|| p["price"]["currency"].as_str().and_then(Currency::parse));
    let mut out = format!("• {title}");
    if !id.is_empty() {
        out.push_str(&format!(" [{id}]"));
    }
    if let Some(price) = p.get("price").filter(|v| !v.is_null()) {
        out.push_str(&format!(" {}", money(price, cur)));
    } else if let (Some(min), Some(max)) = (p["price_range"].get("min"), p["price_range"].get("max")) {
        out.push_str(&format!(" {} to {}", money(min, cur), money(max, cur)));
    }
    let variants = p["variants"].as_array().cloned().unwrap_or_default();
    let variant_avail = |v: &Value| v["available"].as_bool().or_else(|| v["availability"]["available"].as_bool());
    let avail = p["available"]
        .as_bool()
        .or_else(|| p["availability"]["available"].as_bool())
        .or_else(|| (!variants.is_empty()).then(|| variants.iter().any(|v| variant_avail(v) == Some(true))));
    if let Some(avail) = avail {
        out.push_str(if avail { " · in stock" } else { " · out of stock" });
    }
    if let Some(url) = p["url"].as_str().or_else(|| p["permalink"].as_str()) {
        out.push_str(&format!("\n  {url}"));
    }
    if verbose && let Some(d) = p["description"].as_str().filter(|d| !d.trim().is_empty()) {
        let d: String = d.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect();
        out.push_str(&format!("\n  {d}"));
    }
    let shown = if verbose { variants.len() } else { variants.len().min(6) };
    for v in variants.iter().take(shown) {
        let vid = v["id"].as_str().unwrap_or("");
        let vt = v["title"].as_str().unwrap_or("");
        let options: Vec<String> = v["options"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|o| Some(format!("{} {}", o["name"].as_str()?, o["value"].as_str().or(o["label"].as_str())?)))
                    .collect()
            })
            .unwrap_or_default();
        let name = if !options.is_empty() { options.join(", ") } else { vt.to_string() };
        let price = v.get("price").map(|pr| money(pr, cur.or_else(|| currency_of(v)))).unwrap_or_default();
        let avail = match variant_avail(v) {
            Some(true) => "in stock",
            Some(false) => "out of stock",
            None => "",
        };
        out.push_str(&format!("\n  - variant {name} {price} {avail} variant_id: {vid}").replace("  variant_id", " variant_id"));
    }
    if variants.len() > shown {
        out.push_str(&format!("\n  (+{} more variants: shop_product shows them all)", variants.len() - shown));
    }
    out
}

/// Products in whatever shape the store returned them.
fn products_in(v: &Value) -> Vec<Value> {
    for key in ["products", "items", "results"] {
        if let Some(a) = v[key].as_array() {
            return a.clone();
        }
        if let Some(a) = v["catalog"][key].as_array() {
            return a.clone();
        }
    }
    if let Some(a) = v.as_array() {
        return a.clone();
    }
    Vec::new()
}

/// A cart or checkout as the agent sees it.
fn describe_cart(kind: &str, c: &Value) -> String {
    let cur = currency_of(c);
    let id = c["id"].as_str().unwrap_or("?");
    let mut out = format!("{kind} {id}");
    if let Some(status) = c["status"].as_str() {
        out.push_str(&format!(" · status: {status}"));
    }
    out.push('\n');
    for li in c["line_items"].as_array().into_iter().flatten() {
        let title = li["item"]["title"].as_str().unwrap_or(li["item"]["id"].as_str().unwrap_or("item"));
        let qty = li["quantity"].as_u64().unwrap_or(1);
        let total = li["totals"]
            .as_array()
            .and_then(|t| t.iter().find(|x| x["type"] == "total" || x["type"] == "subtotal"))
            .map(|t| money(t, cur))
            .or_else(|| li["item"].get("price").map(|p| money(p, cur)))
            .unwrap_or_default();
        let line = li["id"].as_str().map(|l| format!(" line_id: {l}")).unwrap_or_default();
        out.push_str(&format!("• {qty} × {title} {total} (variant_id: {}){line}\n", li["item"]["id"].as_str().unwrap_or("?")));
    }
    for t in c["totals"].as_array().into_iter().flatten() {
        let label = t["display_text"].as_str().map(str::to_string).unwrap_or_else(|| t["type"].as_str().unwrap_or("").to_string());
        if !label.is_empty() {
            out.push_str(&format!("{label}: {}\n", money(t, cur)));
        }
    }
    if let Some(u) = c["continue_url"].as_str() {
        out.push_str(&format!("continue_url: {u}\n"));
    }
    if let Some(e) = c["expires_at"].as_str() {
        out.push_str(&format!("expires: {e}\n"));
    }
    out
}

fn with_messages(mut text: String, reply: &Reply) -> String {
    if !reply.messages.is_empty() {
        text.push_str("\nThe store says:\n");
        for m in &reply.messages {
            text.push_str(&format!("• {}\n", m.line()));
        }
    }
    text
}

/// The order total of a cart or checkout, for the approval card.
pub(crate) fn total_of(c: &Value) -> Option<Money> {
    let cur = currency_of(c);
    c["totals"].as_array()?.iter().find(|t| t["type"] == "total").and_then(|t| Money::from_value(t, cur))
}

// ---------------------------------------------------------------- tools

struct Discover(Arc<Client>, Option<Arc<Routes>>);

impl Tool for Discover {
    fn name(&self) -> &'static str {
        "shop_discover"
    }
    fn description(&self) -> &'static str {
        "Check the configured ACP checkout route first, otherwise discover UCP catalog, cart and checkout capabilities. Call before shopping."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {"site": {"type": "string", "description": "The store's domain, like allbirds.com."}}, "required": ["site"]})
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        let routes = self.1.clone();
        Box::pin(async move {
            check_keys(&input, &["site"])?;
            let site = site_arg(&input)?;
            if let Some(acp) = routes.filter(|r| r.enrolled(&site)) {
                return acp.summary(&site).await;
            }
            let m = c.manifest(&site).await?;
            let mut text = m.summary();
            if m.endpoint.is_some() {
                text.push_str(" Use shop_search and shop_product to look, shop_cart_create to hold items, and shop_checkout_start to get the page where the user pays (opened with browser_open).");
            }
            Ok(ToolOutput::text(text, format!("UCP: {site}")))
        })
    }
}

struct Search(Arc<Client>);

impl Tool for Search {
    fn name(&self) -> &'static str {
        "shop_search"
    }
    fn description(&self) -> &'static str {
        "Search a UCP store's catalog in plain words (\"wool runners men 10\"). Returns products with prices, stock \
         and their variant ids, which carts take. Optional price range in the store's minor units (cents)."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "site": {"type": "string", "description": "The store's domain."},
                "query": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 25},
                "min_price": {"type": "integer", "description": "Minor units (cents)."},
                "max_price": {"type": "integer", "description": "Minor units (cents)."},
                "country": {"type": "string", "description": "ISO 3166-1 alpha-2, for prices and availability."},
                "postal_code": {"type": "string"},
                "currency": {"type": "string"},
                "cursor": {"type": "string", "description": "From a previous result, for the next page."}
            },
            "required": ["site", "query"]
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "query", "limit", "min_price", "max_price", "country", "postal_code", "currency", "cursor"])?;
            let site = site_arg(&input)?;
            let query = arg_str(&input, "query")?.to_string();
            let mut catalog = json!({"query": query, "pagination": {"limit": input["limit"].as_u64().unwrap_or(8)}});
            if let Some(ctx) = context(&input) {
                catalog["context"] = ctx;
            }
            let mut price = serde_json::Map::new();
            if let Some(v) = input["min_price"].as_i64() {
                price.insert("min".into(), json!(v));
            }
            if let Some(v) = input["max_price"].as_i64() {
                price.insert("max".into(), json!(v));
            }
            if !price.is_empty() {
                catalog["filters"] = json!({"price": price});
            }
            if let Some(cur) = input["cursor"].as_str() {
                catalog["pagination"]["cursor"] = json!(cur);
            }
            let reply = c.call(&site, "search_catalog", json!({"catalog": catalog}), None).await?;
            let products = products_in(&reply.result);
            let mut text = if products.is_empty() {
                format!("No products on {site} for “{query}”.")
            } else {
                let mut t = format!("{} result(s) on {site} for “{query}”:\n", products.len());
                for p in &products {
                    t.push_str(&describe_product(p, false));
                    t.push('\n');
                }
                t
            };
            let page = &reply.result["pagination"];
            let more = page["has_next_page"].as_bool().unwrap_or(page["next_cursor"].is_string());
            if let Some(next) = page["cursor"].as_str().or(page["next_cursor"].as_str()).filter(|_| more) {
                text.push_str(&format!("More: pass cursor {next}\n"));
            }
            Ok(ToolOutput::text(with_messages(text, &reply), format!("searched {site} for {query}")))
        })
    }
}

struct Product(Arc<Client>);

impl Tool for Product {
    fn name(&self) -> &'static str {
        "shop_product"
    }
    fn description(&self) -> &'static str {
        "Full details of one product on a UCP store: description, every variant with its options, price, stock and \
         variant id. `id` is a product or variant id from shop_search (gid://shopify/Product/… or ProductVariant/…)."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {"site": {"type": "string"}, "id": {"type": "string"}, "country": {"type": "string"}, "postal_code": {"type": "string"}, "currency": {"type": "string"}}, "required": ["site", "id"]})
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "id", "country", "postal_code", "currency"])?;
            let site = site_arg(&input)?;
            let id = arg_str(&input, "id")?.to_string();
            let mut catalog = json!({"id": id});
            if let Some(ctx) = context(&input) {
                catalog["context"] = ctx;
            }
            let reply = c.call(&site, "get_product", json!({"catalog": catalog}), None).await?;
            let p = reply.result.get("product").cloned().unwrap_or_else(|| reply.result.clone());
            let text = describe_product(&p, true);
            Ok(ToolOutput::text(with_messages(text, &reply), format!("product on {site}")))
        })
    }
}

struct CartCreate(Arc<Client>);

impl Tool for CartCreate {
    fn name(&self) -> &'static str {
        "shop_cart_create"
    }
    fn description(&self) -> &'static str {
        "Put items in a new cart on a UCP store and get its totals. Items are variant ids from shop_search or \
         shop_product with quantities. Nothing is bought: a cart holds items and quotes prices. Returns the cart id \
         for shop_cart_update and shop_checkout_start, and a continue_url that opens the cart on the store."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "site": {"type": "string"},
                "items": {"type": "array", "items": {"type": "object", "properties": {"variant_id": {"type": "string"}, "quantity": {"type": "integer", "minimum": 1}}, "required": ["variant_id"]}},
                "country": {"type": "string"}, "region": {"type": "string"}, "postal_code": {"type": "string"}, "currency": {"type": "string"}
            },
            "required": ["site", "items"]
        })
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Create a cart on {}", input["site"].as_str().unwrap_or("?"))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "items", "country", "region", "postal_code", "currency"])?;
            let site = site_arg(&input)?;
            let mut cart = json!({"line_items": line_items(&input)?});
            if let Some(ctx) = context(&input) {
                cart["context"] = ctx;
            }
            let reply = c.call(&site, "create_cart", json!({"cart": cart}), None).await?;
            let cart = reply.result.get("cart").cloned().unwrap_or_else(|| reply.result.clone());
            let text = format!("Created on {site}: {}", describe_cart("cart", &cart));
            Ok(ToolOutput::text(with_messages(text, &reply), format!("cart on {site}")))
        })
    }
}

struct CartGet(Arc<Client>);

impl Tool for CartGet {
    fn name(&self) -> &'static str {
        "shop_cart_get"
    }
    fn description(&self) -> &'static str {
        "A cart's current items and totals on a UCP store, by cart id."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {"site": {"type": "string"}, "cart_id": {"type": "string"}}, "required": ["site", "cart_id"]})
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "cart_id"])?;
            let site = site_arg(&input)?;
            let id = arg_str(&input, "cart_id")?.to_string();
            let reply = c.call(&site, "get_cart", json!({"id": id}), None).await?;
            let cart = reply.result.get("cart").cloned().unwrap_or_else(|| reply.result.clone());
            Ok(ToolOutput::text(with_messages(describe_cart("cart", &cart), &reply), format!("cart on {site}")))
        })
    }
}

struct CartUpdate(Arc<Client>);

impl Tool for CartUpdate {
    fn name(&self) -> &'static str {
        "shop_cart_update"
    }
    fn description(&self) -> &'static str {
        "Replace a cart's items on a UCP store. Send the COMPLETE list you want in the cart: anything left out is \
         removed (the protocol replaces the whole cart). Include line_id from shop_cart_get for lines you keep."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "site": {"type": "string"},
                "cart_id": {"type": "string"},
                "items": {"type": "array", "items": {"type": "object", "properties": {"variant_id": {"type": "string"}, "quantity": {"type": "integer", "minimum": 1}, "line_id": {"type": "string"}}, "required": ["variant_id"]}},
                "country": {"type": "string"}, "region": {"type": "string"}, "postal_code": {"type": "string"}, "currency": {"type": "string"}
            },
            "required": ["site", "cart_id", "items"]
        })
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Update a cart on {}", input["site"].as_str().unwrap_or("?"))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "cart_id", "items", "country", "region", "postal_code", "currency"])?;
            let site = site_arg(&input)?;
            let id = arg_str(&input, "cart_id")?.to_string();
            let mut cart = json!({"line_items": line_items(&input)?});
            if let Some(ctx) = context(&input) {
                cart["context"] = ctx;
            }
            let reply = c.call(&site, "update_cart", json!({"id": id, "cart": cart}), None).await?;
            let cart = reply.result.get("cart").cloned().unwrap_or_else(|| reply.result.clone());
            Ok(ToolOutput::text(with_messages(format!("Updated: {}", describe_cart("cart", &cart)), &reply), format!("updated cart on {site}")))
        })
    }
}

struct CartCancel(Arc<Client>);

impl Tool for CartCancel {
    fn name(&self) -> &'static str {
        "shop_cart_cancel"
    }
    fn description(&self) -> &'static str {
        "Discard a cart on a UCP store."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {"site": {"type": "string"}, "cart_id": {"type": "string"}}, "required": ["site", "cart_id"]})
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "cart_id"])?;
            let site = site_arg(&input)?;
            let id = arg_str(&input, "cart_id")?.to_string();
            let key = idempotency_key();
            let reply = c.call(&site, "cancel_cart", json!({"id": id}), Some(&key)).await?;
            Ok(ToolOutput::text(with_messages(format!("Cancelled cart {id} on {site}."), &reply), format!("cancelled cart on {site}")))
        })
    }
}

fn checkout_terms(site: &str, co: &Value) -> router::CheckoutQuote {
    let quantity = co["line_items"].as_array().into_iter().flatten().filter_map(|i| i["quantity"].as_u64()).sum::<u64>();
    let currency = currency_of(co);
    let fees = co["totals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] != "total" && t["type"] != "subtotal")
        .map(|t| format!("{} {}", t["type"].as_str().unwrap_or("charge"), money(t, currency)))
        .collect::<Vec<_>>();
    let quoted = total_of(co);
    let total = quoted.as_ref().map(|m| m.show()).unwrap_or_else(|| "unknown".into());
    let code = currency.as_ref().map(|c| c.code()).unwrap_or("unknown");
    let charges = if fees.is_empty() { "none listed".to_owned() } else { fees.join(", ") };
    router::CheckoutQuote {
        total: quoted.map(|m| (m.amount, m.currency.exponent())),
        url: co["continue_url"].as_str().unwrap_or_default().into(),
        terms: format!("Merchant · {site}\nQuantity · {quantity}\nCurrency · {code}\nFees · {charges}\nQuoted total · {total}"),
    }
}

struct CheckoutStart(Arc<Client>, Option<Arc<Routes>>);

impl Tool for CheckoutStart {
    fn name(&self) -> &'static str {
        "shop_checkout_start"
    }
    fn description(&self) -> &'static str {
        "Stage a checkout without paying. Use shop_discover first. ACP takes site, items and optional USD currency only. UCP can also take buyer hints and returns a merchant checkout page."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "site": {"type": "string"},
                "items": {"type": "array", "items": {"type": "object", "properties": {"variant_id": {"type": "string"}, "quantity": {"type": "integer", "minimum": 1}}, "required": ["variant_id"]}},
                "email": {"type": "string"},
                "country": {"type": "string"}, "region": {"type": "string"}, "postal_code": {"type": "string"}, "currency": {"type": "string"}
            },
            "required": ["site", "items"]
        })
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn site_acted_on(&self, input: &Value) -> BoxFuture<'static, Option<String>> {
        let site = site_arg(input).ok();
        Box::pin(async move { site })
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Start a checkout on {}", input["site"].as_str().unwrap_or("?"))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let c = self.0.clone();
        let routes = self.1.clone();
        Box::pin(async move {
            check_keys(&input, &["site", "items", "email", "country", "region", "postal_code", "currency"])?;
            let site = site_arg(&input)?;
            if let Some(acp) = routes.filter(|r| r.enrolled(&site)) {
                return acp.start(&input, &site).await;
            }
            let mut checkout = json!({"line_items": line_items(&input)?});
            if let Some(ctx) = context(&input) {
                checkout["context"] = ctx;
            }
            if let Some(email) = input["email"].as_str().filter(|e| e.contains('@')) {
                checkout["buyer"] = json!({"email": email});
            }
            let reply = c.call(&site, "create_checkout", json!({"checkout": checkout}), None).await?;
            let co = reply.result.get("checkout").cloned().unwrap_or_else(|| reply.result.clone());
            let mut text = format!("Started on {site}: {}", describe_cart("checkout", &co));
            match (co["status"].as_str().unwrap_or(""), co["continue_url"].as_str()) {
                ("completed", _) => text.push_str("The store reports this checkout as completed already.\n"),
                ("canceled", _) => text.push_str("The store cancelled this checkout.\n"),
                (_, Some(url)) => text.push_str(&format!(
                    "To pay: browser_open {url} and let the user finish on the store's checkout (it will ask before \
                     any order is placed). The app doesn't pay over the protocol.\n"
                )),
                (_, None) => text.push_str("The store gave no page to pay on; the user can finish the purchase on the store's site.\n"),
            }
            if let Some(t) = total_of(&co) {
                text.push_str(&format!("Order total quoted: {}\n", t.show()));
            }
            let mut out = ToolOutput::text(with_messages(text, &reply), format!("checkout on {site}"));
            out.quote = Some(checkout_terms(&site, &co));
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_quote_carries_exact_terms() {
        let q = checkout_terms(
            "store.test",
            &json!({"currency":"USD","line_items":[{"quantity":2}],
            "totals":[{"type":"shipping","amount":500},{"type":"total","amount":1799}],
            "continue_url":"https://store.test/pay"}),
        );
        for term in ["store.test", "Quantity · 2", "USD", "shipping $5.00", "Quoted total · $17.99"] {
            assert!(q.terms.contains(term), "{}", q.terms);
        }
        assert_eq!(q.url, "https://store.test/pay");
        assert_eq!(q.total, Some((1799, 2)));
        let purchase = |amount| router::Purchase { amount, shown: None };
        assert!(q.review(&q.url, &purchase(Some(17.99))).contains("verify currency"));
        assert!(q.review(&q.url, &purchase(Some(18.00))).contains("amount changed"));
        assert!(q.review(&q.url, &purchase(None)).contains("unverified"));
        assert!(q.review("https://other.test", &purchase(Some(17.99))).contains("Different checkout"));
    }

    #[test]
    fn items_become_line_items() {
        let li = line_items(&json!({"items": [{"variant_id": "gid://shopify/ProductVariant/1", "quantity": 2}, {"variant_id": "gid://shopify/ProductVariant/2", "line_id": "gid://shopify/CartLine/9"}]})).unwrap();
        assert_eq!(li[0], json!({"item": {"id": "gid://shopify/ProductVariant/1"}, "quantity": 2}));
        assert_eq!(li[1]["quantity"], 1);
        assert_eq!(li[1]["id"], "gid://shopify/CartLine/9");
        assert!(line_items(&json!({"items": []})).is_err());
        assert!(line_items(&json!({"items": [{"variant_id": "x", "quantity": 0}]})).is_err());
        assert!(line_items(&json!({"items": [{"quantity": 1}]})).is_err());
    }

    #[test]
    fn products_are_described_with_variant_ids() {
        let p = json!({
            "id": "gid://shopify/Product/1", "title": "Wool Runner", "currency": "USD",
            "price_range": {"min": {"amount": 9800, "currency": "USD"}, "max": {"amount": 11000, "currency": "USD"}},
            "url": "https://www.allbirds.com/products/wool-runner",
            "variants": [
                {"id": "gid://shopify/ProductVariant/10", "title": "Natural Grey / 10", "price": {"amount": 9800, "currency": "USD"}, "available": true,
                 "options": [{"name": "Color", "value": "Natural Grey"}, {"name": "Size", "value": "10"}]},
                {"id": "gid://shopify/ProductVariant/11", "title": "Natural Grey / 11", "price": {"amount": 9800, "currency": "USD"}, "available": false}
            ]
        });
        let d = describe_product(&p, false);
        assert!(d.starts_with("• Wool Runner [gid://shopify/Product/1] $98.00 to $110.00 · in stock"), "{d}");
        assert!(d.contains("- variant Color Natural Grey, Size 10 $98.00 in stock variant_id: gid://shopify/ProductVariant/10"), "{d}");
        assert!(d.contains("- variant Natural Grey / 11 $98.00 out of stock variant_id: gid://shopify/ProductVariant/11"), "{d}");
        assert!(d.contains("https://www.allbirds.com/products/wool-runner"));
        // Shopify's live shape: availability as an object, options with labels.
        let live = json!({"id": "gid://shopify/Product/2", "title": "Runner NZ", "price_range": {"min": {"amount": 11000, "currency": "USD"}, "max": {"amount": 11000, "currency": "USD"}},
            "variants": [{"id": "gid://shopify/ProductVariant/41", "title": "8", "price": {"amount": 11000, "currency": "USD"}, "availability": {"available": false}, "options": [{"name": "Size", "label": "8"}]}]});
        let d = describe_product(&live, false);
        assert!(d.contains("· out of stock"), "{d}");
        assert!(d.contains("- variant Size 8 $110.00 out of stock variant_id: gid://shopify/ProductVariant/41"), "{d}");
    }

    #[test]
    fn carts_show_lines_totals_and_where_to_continue() {
        let c = json!({
            "id": "gid://shopify/Cart/abc", "currency": "USD",
            "line_items": [{"id": "gid://shopify/CartLine/1", "quantity": 2, "item": {"id": "gid://shopify/ProductVariant/10", "title": "Wool Runner", "price": {"amount": 9800}},
                            "totals": [{"type": "subtotal", "amount": 19600}]}],
            "totals": [{"type": "subtotal", "display_text": "Subtotal", "amount": 19600}, {"type": "total", "display_text": "Total", "amount": 21200}],
            "continue_url": "https://www.allbirds.com/cart/c/abc", "expires_at": "2026-11-08T00:00:00Z"
        });
        let d = describe_cart("cart", &c);
        assert!(d.starts_with("cart gid://shopify/Cart/abc\n• 2 × Wool Runner $196.00 (variant_id: gid://shopify/ProductVariant/10) line_id: gid://shopify/CartLine/1\n"), "{d}");
        assert!(d.contains("Subtotal: $196.00\nTotal: $212.00\ncontinue_url: https://www.allbirds.com/cart/c/abc\n"), "{d}");
        assert_eq!(total_of(&c).unwrap().show(), "$212.00");
    }

    #[test]
    fn context_hints_are_renamed() {
        let c = context(&json!({"country": "US", "postal_code": "94105", "region": "CA"})).unwrap();
        assert_eq!(c, json!({"address_country": "US", "address_region": "CA", "postal_code": "94105"}));
        assert!(context(&json!({})).is_none());
    }

    #[test]
    fn tool_names_and_effects() {
        let client = Arc::new(Client::for_tests("http://localhost:1".into()));
        let all = tools(client, None);
        let names: Vec<&str> = all.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["shop_discover", "shop_search", "shop_product", "shop_cart_create", "shop_cart_get", "shop_cart_update", "shop_cart_cancel", "shop_checkout_start"]);
        // Nothing here commits: paying is the browser's, behind its approval card.
        assert!(all.iter().all(|t| t.effect() != Effect::Commit));
    }
}
