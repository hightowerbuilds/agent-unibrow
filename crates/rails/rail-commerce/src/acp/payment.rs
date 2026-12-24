//! A preconfigured wallet service holds the funding instrument. Only a
//! session-bound, short-lived credential crosses the merchant boundary.
use super::*;
use chrono::{SecondsFormat, Utc};
use router::{ApprovalRequest, Purchase, Verification};
use sha2::{Digest, Sha256};

fn fresh(v: &Value) -> bool {
    ["expires_at", "quote_expires_at"].iter().all(|key| {
        v.get(key).is_none_or(|d| {
            d.as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|t| t > Utc::now())
        })
    })
}

// The public descriptor is the only configuration shared with a seller.
// Credentials and the wallet endpoint stay local.
pub(super) fn valid_handler(h: &Value) -> bool {
    field(h, "id").is_ok()
        && h["psp"] == "stripe"
        && h["requires_delegate_payment"] == true
        && h["requires_pci_compliance"] == false
        && h["name"].as_str().is_some_and(|n| !n.is_empty())
        && h["version"].is_string()
        && h["spec"].as_str().is_some_and(endpoint)
        && h["config_schema"].as_str().is_some_and(endpoint)
        && h["instrument_schemas"]
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(|u| u.as_str().is_some_and(endpoint)))
        && h["config"].is_object()
}

pub(super) fn eligible<'a>(m: &'a Merchant, v: &Value) -> Result<(&'a Provider, Money), String> {
    let p = m
        .payment
        .as_ref()
        .ok_or("No wallet configured. Use merchant checkout.")?;
    let total = crate::tools::total_of(v).ok_or(BAD)?;
    let totals = v["totals"].as_array().ok_or(BAD)?;
    let handlers = v["capabilities"]["payment"]["handlers"]
        .as_array()
        .ok_or("No negotiated ACP payment handler.")?;
    if v["status"] != "ready_for_payment"
        || !fresh(v)
        || total.currency.code() != "USD"
        || total.amount <= 0
        || total.amount as u64 > p.max_cents
        || totals.iter().filter(|t| t["type"] == "total").count() != 1
        || v.get("presentment_currency")
            .is_some_and(|c| c != &v["currency"])
        || handlers
            .iter()
            .filter(|h| h["id"] == p.handler["id"])
            .count()
            != 1
        || !handlers.contains(&p.handler)
        || v["messages"]
            .as_array()
            .is_none_or(|a| a.iter().any(|msg| msg["type"] == "error"))
        || v.get("order").is_some_and(|o| !o.is_null())
    {
        return Err("Checkout requires merchant review or exceeds the wallet limit.".into());
    }
    Ok((p, total))
}

pub(super) fn receipt<'a>(v: &'a Value, id: &str) -> Result<&'a str, String> {
    let order = &v["order"];
    if v["status"] != "completed"
        || order["checkout_session_id"] != id
        || !matches!(
            order["status"].as_str(),
            Some("created" | "confirmed" | "processing" | "shipped" | "completed")
        )
    {
        return Err(UNKNOWN.into());
    }
    if let Some(totals) = order.get("totals")
        && totals != &v["totals"]
    {
        return Err(UNKNOWN.into());
    }
    field(order, "id").map_err(|_| UNKNOWN.into())
}

// Persist a digest so a later GET can check the approved basket across
// restarts without storing buyer details or payment credentials.
pub(super) fn fingerprint(v: &Value) -> [u8; 32] {
    let fields = [
        "id",
        "line_items",
        "currency",
        "totals",
        "fulfillment_details",
        "selected_fulfillment_options",
        "buyer",
        "fulfillment_groups",
    ];
    Sha256::digest(json!(fields.map(|k| &v[k])).to_string().as_bytes()).into()
}

impl Routes {
    pub(super) fn marker(&self, site: &str, id: &str) -> PathBuf {
        self.journal.join(site).join(id)
    }

    // Reserve before dispatch. A crash after reservation may need manual
    // reconciliation, but another chat or restart must never repeat the POST.
    fn reserve(&self, site: &str, id: &str, quote: &Value) -> Result<(), String> {
        use std::io::Write;
        let dir = self.journal.join(site);
        std::fs::create_dir_all(&dir).map_err(|_| UNKNOWN)?;
        std::fs::File::create_new(self.marker(site, id))
            .and_then(|mut f| {
                f.write_all(&fingerprint(quote))?;
                f.sync_all()
            })
            .map_err(|_| UNKNOWN)?;
        std::fs::File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| UNKNOWN.into())
    }

    pub(super) async fn pay(
        &self,
        m: &Merchant,
        site: &str,
        id: &str,
        quote: Value,
        ctx: ToolContext,
    ) -> ToolResult {
        let (p, total) = eligible(m, &quote)?;
        let wallet = Url::parse(&p.url).map_err(|_| CONFIG_ERROR)?;
        let origin = wallet.origin().ascii_serialization();
        let label = total.show();
        let mut description = format!(
            "ACP · {site} · session {id}\n{}\nWallet {origin} · merchant {}",
            terms(&quote)?,
            p.merchant_id
        );
        for key in [
            "buyer",
            "fulfillment_details",
            "selected_fulfillment_options",
            "fulfillment_groups",
        ] {
            if let Some(value) = quote.get(key) {
                description.push_str(&format!("\n{key} · {value}"));
            }
        }
        if description.len() > 1600 {
            return Err("Use merchant checkout to review all details.".into());
        }
        ctx.approver
            .checkout(format!("acp:{site}:{id}"), String::new());
        let req = ApprovalRequest {
            tool: "shop_checkout_pay",
            description,
            reason: "Authorize one payment from the configured wallet for these exact terms?"
                .into(),
            counterparties: vec![site.into(), origin],
            image: None,
            kind: router::kind::ONCE,
            purchase: Some(Purchase {
                amount: Some(total.amount as f64 / 100.),
                shown: Some(format!("{label} USD")),
            }),
        };
        if !ctx.approver.approve_request(req).await {
            return Err("Payment declined.".into());
        }
        let changed = "Checkout changed or expired. Review again.";
        if self.read(m, id).await? != quote || !fresh(&quote) {
            return Err(changed.into());
        }
        let expires = Utc::now() + chrono::Duration::seconds(60);
        let allowance = json!({"reason":"one_time","merchant_id":p.merchant_id,"checkout_session_id":id,
            "currency":"usd","max_amount":total.amount,"expires_at":expires.to_rfc3339_opts(SecondsFormat::Secs,true)});
        let reply = response(
            self.http
                .post(&p.url)
                .bearer_auth(&p.bearer)
                .header("Idempotency-Key", idempotency_key())
                .json(&json!({"allowance":allowance,"handler_id":p.handler["id"]})),
        )
        .await
        .map_err(|_| "Wallet unavailable. No completion submitted.")?;
        let token = reply["token"]
            .as_str()
            .filter(|t| t.starts_with("spt_") && t.len() > 4 && identifier(t))
            .ok_or("Wallet did not issue a shared payment token.")?;
        if reply["allowance"] != allowance || reply["handler_id"] != p.handler["id"] {
            return Err("Wallet authorization does not match this checkout.".into());
        }
        if self.read(m, id).await? != quote || !fresh(&quote) || Utc::now() >= expires {
            return Err(changed.into());
        }
        self.reserve(site, id, &quote)?;
        if !ctx.approver.dispatch() {
            return Err("Approval expired. No completion submitted.".into());
        }
        let body = json!({"payment_data":{"handler_id":p.handler["id"],"instrument":{"type":"card",
            "credential":{"type":"spt","token":token}}}});
        let result = self.send(m, &format!("/{id}/complete"), Some(body)).await;
        // Even on timeout, confirm using a separate authenticated read.
        let after = self.read(m, id).await.map_err(|_| UNKNOWN)?;
        let order = receipt(&after, id)?;
        if fingerprint(&after) != fingerprint(&quote)
            || result
                .as_ref()
                .is_ok_and(|r| r["id"] != id || r["order"].get("id").is_some_and(|n| n != order))
        {
            return Err(UNKNOWN.into());
        }
        let summary = format!("ACP {site} · order {order} · {label} USD");
        let mut out = ToolOutput::text(
            format!("{summary}. Merchant confirmed the order. Do not repeat."),
            summary.clone(),
        );
        out.verification = Some(Verification::MerchantOrder(summary));
        Ok(out)
    }
}
