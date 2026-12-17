//! Read-only order shortcuts. Reordering only prepares local text.
use super::*;
use browsing::{Browsing, site_of};

#[derive(Debug, PartialEq)]
pub enum Request {
    Status,
    Watch,
    Proposal(Option<u16>),
}

pub fn parse(text: &str) -> Option<Result<(Request, String), String>> {
    let words: Vec<_> = text.trim().trim_start_matches('/').split_whitespace().collect();
    let lower: Vec<_> = words.iter().map(|w| w.to_ascii_lowercase()).collect();
    let cmd: Vec<_> = lower.iter().map(String::as_str).collect();
    let help =
        || Err("Use track order ID, watch order ID or reorder ID [x quantity] with an exact order number.".into());
    let (action, i) = match cmd.as_slice() {
        ["track", "order", ..] | ["order", "status", ..] => (Request::Status, 2),
        ["watch", "order", ..] => (Request::Watch, 2),
        ["reorder", _, "x", q] => match q.parse::<u16>() {
            Ok(n @ 1..=999) => (Request::Proposal(Some(n)), 1),
            _ => return Some(help()),
        },
        ["reorder", ..] => (Request::Proposal(None), 1),
        _ => return None,
    };
    let Some(id) = words.get(i) else { return Some(help()) };
    let id = id.trim_end_matches('?').trim_start_matches('#');
    if (words.len() != i + 1 && !matches!(action, Request::Proposal(Some(_))))
        || id.is_empty()
        || id.len() > 64
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Some(help());
    }
    Some(Ok((action, id.into())))
}

pub async fn read(bridge: &BrowserBridge, store: &Browsing, url: &str, id: &str, terms: bool) -> Result<Value, String> {
    if !site_of(url).is_some_and(|s| store.is_focused(&s)) {
        return Err("Open the order history on a Focus site first.".into());
    }
    let state = bridge.state().await?;
    if state.loading || state.url != url {
        return Err("Wait for the order page to finish loading and try again.".into());
    }
    let args = json!({"mode":"watch","kind":"order","selector":id,"url":url,"terms":terms});
    let value = isolated_page_read(bridge, &format!("({})({args})", include_str!("extract.js"))).await?;
    if let Some(e) = value["error"].as_str() {
        return Err(e.into());
    }
    if bridge.state().await?.url != url || value["value"].as_str().is_none() {
        return Err("Check the order page again.".into());
    }
    Ok(value)
}

fn usd(s: &str) -> Option<u64> {
    let (whole, cents) = s.strip_prefix('$')?.split_once('.')?;
    if whole.is_empty()
        || whole.len() > 8
        || cents.len() != 2
        || !whole.bytes().chain(cents.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(whole.parse::<u64>().ok()? * 100 + cents.parse::<u64>().ok()?)
}

pub fn proposal(order: &Value, id: &str, qty: Option<u16>) -> Result<String, String> {
    let missing = "Check the item, variation, quantity, merchant and USD prices on the page before reordering.";
    let get = |k: &str| order[k].as_str().filter(|s| !s.is_empty()).ok_or(missing);
    let item = get("item")?;
    let variant = get("variant")?;
    if get("current_item")? != item || get("current_variant")? != variant {
        return Err("The current item or variation differs. Check the listing yourself.".into());
    }
    let merchant = get("merchant")?;
    let now = get("current_merchant")?;
    let old_qty = get("quantity")?
        .parse::<u16>()
        .ok()
        .filter(|n| (1..=999).contains(n))
        .ok_or(missing)?;
    let qty = qty.unwrap_or(old_qty);
    let old = get("price")?;
    let new = get("current_price")?;
    let cents = usd(new).ok_or(missing)?;
    let delta = cents as i64 - usd(old).ok_or(missing)? as i64;
    let total = cents * u64::from(qty);
    Ok(format!(
        "Local reorder proposal for {id}\n{item} · {variant}\nMerchant {merchant} → {now}\nQuantity {old_qty} → {qty}\nUnit price {old} → {new} ({:+.2} USD)\nSubtotal ${}.{:02} before shipping and tax. No cart change or purchase.",
        delta as f64 / 100.,
        total / 100,
        total % 100
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_command_only() {
        assert_eq!(
            parse("Track order #UB-13?").unwrap().unwrap(),
            (Request::Status, "UB-13".into())
        );
        for t in [
            "reorder UB-1 x 0",
            "track order UB-1 and reorder",
            "watch order *",
            "reorder UB-4 x 1000",
        ] {
            assert!(parse(t).unwrap().is_err())
        }
    }
    #[test]
    fn no_substitutions() {
        let mut o = json!({"item":"Nut","variant":"38mm","current_item":"Nut","current_variant":"42mm","merchant":"A","current_merchant":"B","quantity":"1","price":"$13.98","current_price":"$14.98"});
        assert!(proposal(&o, "a", None).is_err());
        o["current_variant"] = json!("38mm");
        let p = proposal(&o, "a", Some(2)).unwrap();
        assert!(p.contains("$29.96") && p.contains("A → B") && p.contains("+1.00 USD"));
        o["current_price"] = json!("sold out");
        assert!(proposal(&o, "a", None).is_err());
    }
}
