//! Experiment-only Amazon checkout rehearsal. The provider chooses sandbox
//! routing from the key. No live key, arbitrary URL or address is accepted.
use crate::ucp::idempotency_key;
use futures::future::BoxFuture;
use router::{
    ApprovalRequest, Effect, Purchase, Tool, ToolContext, ToolOutput, ToolResult, Verification,
};
use serde_json::{Value, json};
use std::time::Duration;

const API: &str = "https://api.zinc.com";

pub struct ZincSandbox;

struct Basket {
    asin: String,
    quantity: u64,
    cents: u64,
}

impl Basket {
    fn parse(v: &Value) -> Result<Self, String> {
        router::args::check_keys(v, &["asin", "quantity", "max_cents"])?;
        let asin = v["asin"]
            .as_str()
            .filter(|s| {
                s.len() == 10
                    && s.bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            })
            .ok_or("Expected a ten-character Amazon ASIN.")?;
        let quantity = v["quantity"]
            .as_u64()
            .filter(|n| (1..=10).contains(n))
            .ok_or("Choose 1–10 items.")?;
        let cents = v["max_cents"]
            .as_u64()
            .filter(|n| (1..=1_000_000).contains(n))
            .ok_or("Invalid USD ceiling.")?;
        Ok(Self {
            asin: asin.into(),
            quantity,
            cents,
        })
    }

    fn body(&self) -> Value {
        json!({"products":[{"url":format!("https://www.amazon.com/dp/{}", self.asin), "quantity":self.quantity}],
            "max_price":self.cents, "idempotency_key":idempotency_key(),
            "shipping_address":{"first_name":"Sandbox","last_name":"Agent","address_line1":"101 Market St",
            "city":"San Francisco","state":"CA","postal_code":"94105","country":"US","phone_number":"4155552671"}})
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .expect("HTTP client")
}

async fn response(request: reqwest::RequestBuilder) -> Result<Value, String> {
    let response = request
        .send()
        .await
        .map_err(|_| "Zinc sandbox unavailable. Do not repeat the request.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Zinc sandbox returned HTTP {}. Check the result before retrying.",
            response.status()
        ));
    }
    response
        .json()
        .await
        .map_err(|_| "Zinc sandbox returned an unreadable result.".into())
}

async fn submit(client: &reqwest::Client, key: &str, body: Value) -> ToolResult {
    if !key.starts_with("zn_test_") {
        return Err("Only a Zinc test key is allowed.".into());
    }
    let receipt = response(
        client
            .post(format!("{API}/orders"))
            .bearer_auth(key)
            .json(&body),
    )
    .await?;
    let id = receipt["id"]
        .as_str()
        .or_else(|| receipt["order_id"].as_str())
        .filter(|id| {
            (1..=96).contains(&id.len())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
        .ok_or("Missing sandbox order identifier. Do not resubmit.")?;
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let status = response(client.get(format!("{API}/orders/{id}")).bearer_auth(key)).await?;
        if status["id"] != id && status["order_id"] != id {
            return Err("Mismatched sandbox receipt.".into());
        }
        let (summary, verification) = match status["status"].as_str() {
            Some("order_placed") => (
                "Zinc simulation succeeded",
                Verification::Confirmed("Sandbox only".into()),
            ),
            Some("order_failed") => (
                "Zinc simulation failed",
                Verification::Failed("Sandbox order failed".into()),
            ),
            _ => continue,
        };
        let mut out = ToolOutput::text(
            format!("{summary} · {id}. No real order or charge."),
            summary,
        );
        out.verification = Some(verification);
        return Ok(out);
    }
    let mut out = ToolOutput::text(
        format!("Sandbox order {id} still pending. Do not repeat."),
        "Zinc simulation pending",
    );
    out.verification = Some(Verification::Pending);
    Ok(out)
}

impl Tool for ZincSandbox {
    fn simulates_checkout(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "shop_amazon_sandbox"
    }
    fn description(&self) -> &'static str {
        "Simulate an Amazon US order through Zinc only when the user asks for a sandbox test. The USD ceiling includes tax and delivery. No real purchase."
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"asin":{"type":"string","pattern":"^[A-Z0-9]{10}$"},
            "quantity":{"type":"integer","minimum":1,"maximum":10},
            "max_cents":{"type":"integer","minimum":1,"maximum":1000000}},
            "required":["asin","quantity","max_cents"],"additionalProperties":false})
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Sandbox simulation requires review.".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        Box::pin(async move {
            let basket = Basket::parse(&input)?;
            let usd = basket.cents as f64 / 100.;
            let label = format!(
                "Amazon US · {} × {} · Zinc sandbox only",
                basket.quantity, basket.asin
            );
            let req = ApprovalRequest {tool:"shop_amazon_sandbox", description:label,
                reason:"Send the ASIN, quantity, price ceiling and fictional address to Zinc. No real order.".into(),
                counterparties:vec!["api.zinc.com".into()],image:None,kind:"",
                purchase:Some(Purchase {amount:Some(usd), shown:Some(format!("USD ${usd:.2} maximum · simulation"))})};
            if !ctx.approver.approve_request(req).await {
                return Err("Simulation declined.".into());
            }
            let client = http();
            let credentials =
                response(client.post(format!("{API}/sandbox/keys")).json(&json!({}))).await?;
            let key = credentials["api_key"]
                .as_str()
                .filter(|k| k.starts_with("zn_test_"))
                .ok_or("No test key.")?;
            if !ctx.approver.dispatch() {
                return Err("Approval expired.".into());
            }
            submit(&client, key, basket.body()).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_orders_are_bounded() {
        let mut input = json!({"asin":"B000000001","quantity":1,"max_cents":2500});
        let basket = Basket::parse(&input).unwrap();
        assert_eq!(
            basket.body()["products"][0]["url"],
            "https://www.amazon.com/dp/B000000001"
        );
        assert_eq!(basket.body()["max_price"], 2500);
        assert_ne!(
            basket.body()["idempotency_key"],
            basket.body()["idempotency_key"]
        );
        assert!(
            submit(&http(), "zn_live_example", basket.body())
                .await
                .is_err()
        );
        for (field, value) in [
            ("quantity", json!(0)),
            ("asin", json!("../example")),
            ("max_cents", json!(-1)),
            ("url", json!("other")),
        ] {
            let mut invalid = input.clone();
            invalid[field] = value;
            assert!(Basket::parse(&invalid).is_err());
        }
        input["api_key"] = json!("fake");
        assert!(Basket::parse(&input).is_err());
    }

    #[tokio::test]
    #[ignore = "Creates two synthetic orders in the Zinc sandbox"]
    async fn zinc_sandbox_lifecycle() {
        let client = http();
        let credentials = response(client.post(format!("{API}/sandbox/keys")).json(&json!({})))
            .await
            .unwrap();
        let key = credentials["api_key"].as_str().unwrap();
        let mut body = Basket::parse(&json!({"asin":"B000000001","quantity":1,"max_cents":2500}))
            .unwrap()
            .body();
        let placed = submit(&client, key, body.clone()).await.unwrap();
        assert!(matches!(
            placed.verification,
            Some(Verification::Confirmed(_))
        ));
        body["products"][0]["url"] = json!("https://zinc.com/shop/products/test-price-exceeded");
        body["idempotency_key"] = json!(idempotency_key());
        let failed = submit(&client, key, body).await.unwrap();
        assert!(matches!(failed.verification, Some(Verification::Failed(_))));
    }
}
