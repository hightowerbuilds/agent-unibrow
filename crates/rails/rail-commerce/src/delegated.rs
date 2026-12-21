//! Protocol rehearsal for a loopback merchant with a test-only payment handler.
//! Approval binds the complete checkout. Only the handler supplies a token.
//! No model-provided endpoint, token, buyer identity or payment method.
use crate::{Client, tools::total_of, ucp::idempotency_key};
use futures::future::BoxFuture;
use router::{
    ApprovalRequest, Effect, Purchase, Tool, ToolContext, ToolOutput, ToolResult, Verification,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct TestCheckout(pub Arc<Client>);

async fn rest(client: &Client, path: &str, payload: Option<Value>) -> Result<Value, String> {
    let url = format!(
        "{}{path}",
        client
            .profile()
            .strip_suffix("/.well-known/ucp")
            .ok_or("Missing test origin")?
    );
    client.require_fixture(&url)?;
    let request = match payload {
        Some(data) => client
            .fixture_http()
            .post(url)
            .header("Idempotency-Key", idempotency_key())
            .json(&data),
        None => client.fixture_http().get(url),
    };
    request
        .header("API-Version", "2026-04-17")
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| "Test merchant unavailable.")?
        .json()
        .await
        .map_err(|_| "Invalid merchant reply.".into())
}

async fn read(client: &Client, acp: bool, id: &str) -> Result<Value, String> {
    if acp {
        rest(client, &format!("/checkout_sessions/{id}"), None).await
    } else {
        Ok(client
            .call("localhost", "get_checkout", json!({"id":id}), None)
            .await?
            .result["checkout"]
            .clone())
    }
}

async fn rehearse(client: &Client, input: Value, ctx: ToolContext) -> ToolResult {
    client.require_fixture(client.profile())?;
    router::args::check_keys(&input, &["protocol", "variant_id"])?;
    let acp = match input["protocol"].as_str() {
        Some("acp") => true,
        Some("ucp") => false,
        _ => return Err("Choose acp or ucp.".into()),
    };
    let item = input["variant_id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() < 128)
        .ok_or("Missing test variant.")?;
    let quote = if acp {
        rest(
            client,
            "/checkout_sessions",
            Some(json!({"items":[{"id":item,"quantity":1}]})),
        )
        .await?
    } else {
        let args = json!({"checkout":{"line_items":[{"item":{"id":item},"quantity":1}]}});
        client
            .call(
                "localhost",
                "create_checkout",
                args,
                Some(&idempotency_key()),
            )
            .await?
            .result["checkout"]
            .clone()
    };
    let id = quote["id"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 120
                && (!acp || s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        })
        .ok_or("Invalid session.")?;
    let amount = total_of(&quote)
        .filter(|m| m.currency.code() == "USD" && m.amount > 0 && m.amount <= 1_000_000)
        .ok_or("Missing or unsupported total.")?;
    let lines = quote["line_items"].as_array().ok_or("Missing items.")?;
    if quote["status"]
        != if acp {
            "ready_for_payment"
        } else {
            "ready_for_complete"
        }
        || lines.len() != 1
        || lines[0]["item"]["id"] != item
        || lines[0]["quantity"] != 1
    {
        return Err("Cannot verify these checkout terms.".into());
    }
    let protocol = if acp { "ACP" } else { "UCP" };
    let shown = amount.show();
    let checkout = format!("test:{protocol}:{id}");
    ctx.approver.checkout(checkout, String::new());
    if !ctx
        .approver
        .approve_request(ApprovalRequest {
            tool: "shop_test_checkout",
            description: format!("Local {protocol} simulation · 1 × {item} · {shown} USD"),
            reason: "Use a one-time test payment token. No real money.".into(),
            counterparties: vec!["localhost".into()],
            image: None,
            kind: "",
            purchase: Some(Purchase {
                amount: Some(amount.amount as f64 / 100.),
                shown: Some(shown),
            }),
        })
        .await
    {
        return Err("Test checkout declined.".into());
    }
    if read(client, acp, id).await? != quote {
        return Err("Checkout changed. Review again.".into());
    }
    // The mock provider knows a fictional instrument and authorizes one
    // exact checkout. Never forward its response or errors to the agent.
    let result = rest(
        client,
        "/test-token",
        Some(json!({"checkout_session_id":id,"max_amount":amount.amount,
        "currency":"USD","merchant_id":"localhost","protocol":protocol})),
    )
    .await?;
    let token = result["token"]
        .as_str()
        .filter(|s| s.starts_with("TEST_ONLY_"))
        .ok_or("No test token.")?;
    if !ctx.approver.dispatch() {
        return Err("Approval expired.".into());
    }
    let sent = if acp {
        rest(
            client,
            &format!("/checkout_sessions/{id}/complete"),
            Some(json!({
            "buyer":{"first_name":"Demo","last_name":"Buyer","email":"buyer@example.test"},
            "payment_data":{"provider":"test","token":token}})),
        )
        .await
        .is_ok()
    } else {
        let args = json!({"id":id,"checkout":{"payment":{"instruments":[{
            "handler_id":"test","type":"card","credential":{"type":"token","token":token}}]}}});
        client
            .call(
                "localhost",
                "complete_checkout",
                args,
                Some(&idempotency_key()),
            )
            .await
            .is_ok()
    };
    // A lost completion response is reconciled by GET, never a second POST.
    let after = read(client, acp, id)
        .await
        .map_err(|_| "Unknown simulation outcome. Do not repeat.")?;
    if after["id"] != id
        || after["line_items"] != quote["line_items"]
        || after["totals"] != quote["totals"]
        || after["status"] != "completed"
        || total_of(&after) != Some(amount)
    {
        return Err("No matching test receipt. Do not repeat.".into());
    }
    let receipt = after["order"]["id"]
        .as_str()
        .filter(|s| {
            s.starts_with("TEST-")
                && s.len() < 80
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or("No verified test order.")?;
    let summary = format!("Merchant receipt {receipt} · {protocol} simulation only");
    let mut out = ToolOutput::text(
        format!(
            "{summary}. {}No real transaction.",
            if sent {
                ""
            } else {
                "Recovered by status lookup. "
            }
        ),
        summary.clone(),
    );
    out.verification = Some(Verification::Confirmed(summary));
    Ok(out)
}

impl Tool for TestCheckout {
    fn simulates_checkout(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "shop_test_checkout"
    }
    fn description(&self) -> &'static str {
        "Rehearse one ACP or UCP delegated checkout for a variant at the local development store. Test only."
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","required":["protocol","variant_id"],"additionalProperties":false,
        "properties":{"protocol":{"enum":["ucp","acp"],"type":"string"},"variant_id":{"type":"string"}}})
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Approval required.".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let client = self.0.clone();
        Box::pin(async move { rehearse(&client, input, ctx).await })
    }
}
