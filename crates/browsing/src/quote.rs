//! First observed unit prices for an explicit supplier quote. A quote has
//! no side effects outside this profile. Saving or emailing uses other rails.
use crate::Browsing;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;

fn cents(s: &str) -> Option<i64> {
    let (whole, part) = s.trim().strip_prefix('$').unwrap_or(s.trim()).split_once('.')?;
    if whole.is_empty()
        || whole.len() > 8
        || part.len() != 2
        || !whole.bytes().chain(part.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(whole.parse::<i64>().ok()? * 100 + part.parse::<i64>().ok()?)
}
fn usd(n: i64) -> String {
    format!(
        "{}${}.{:02}",
        if n < 0 { "-" } else { "" },
        n.abs() / 100,
        n.abs() % 100
    )
}

impl Browsing {
    /// Deliberately narrow item,price CSV. Reject extra columns, duplicate
    /// names and ambiguous units rather than inferring a price or currency.
    pub fn supplier_quote(
        &self,
        source: &str,
        file: &str,
        at: DateTime<Utc>,
        csv: &str,
        items: &BTreeMap<String, u64>,
    ) -> Result<String, String> {
        let mut url = url::Url::parse(source).map_err(|_| "Missing source")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
        {
            return Err("Quote tracking needs a stable supplier URL without credentials or query parameters".into());
        }
        url.set_fragment(None);
        let source = url.as_str();
        if items.is_empty() || items.len() > 50 || csv.len() > 400_000 {
            return Err("Use 1–50 lines and a CSV up to 400 KB".into());
        }
        let mut rows = csv.trim_start_matches('\u{feff}').lines();
        if !rows.next().is_some_and(|h| h.trim().eq_ignore_ascii_case("item,price")) {
            return Err("Expected item,price header in USD".into());
        }
        let mut prices = BTreeMap::new();
        for line in rows.filter(|s| !s.trim().is_empty()) {
            let (name, price) = line.split_once(',').ok_or("Expected two columns")?;
            let name = name.trim();
            if name.is_empty()
                || name.len() > 180
                || name.contains('"')
                || name.chars().any(char::is_control)
                || prices
                    .insert(name, cents(price).ok_or("Expected a USD price with two decimals")?)
                    .is_some()
            {
                return Err("Duplicate or invalid item. Use simple two-column CSV.".into());
            }
        }
        let time = at.to_rfc3339();
        let mut out = format!("Supplier quote · USD\nSource: {source}\nFile: {file}\nDownloaded: {time}\n");
        let mut db = self.conn();
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let (mut before, mut total) = (0, 0);
        for (name, &qty) in items {
            let unit = *prices
                .get(name.as_str())
                .ok_or("A requested item was not found exactly")?;
            if !(1..=9999).contains(&qty) {
                return Err("Use 1–9999 units".into());
            }
            tx.execute(
                "INSERT OR IGNORE INTO quote_prices(source,item,cents,observed) VALUES(?1,?2,?3,?4)",
                rusqlite::params![source, name, unit, time],
            )
            .map_err(|e| e.to_string())?;
            let (first, when): (i64, String) = tx
                .query_row(
                    "SELECT cents,observed FROM quote_prices WHERE source=?1 AND item=?2",
                    [source, name],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            total += unit * qty as i64;
            before += first * qty as i64;
            out.push_str(&format!(
                "{qty} × {name} at {} = {} · first {} on {when} · change per unit {}\n",
                usd(unit),
                usd(unit * qty as i64),
                usd(first),
                usd(unit - first)
            ));
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(format!(
            "{out}First prices at these quantities: {}\nChange: {}\nExcludes shipping and tax.\nTotal: {}",
            usd(before),
            usd(total - before),
            usd(total)
        ))
    }
}

#[test]
fn repeat_supplier_quote() {
    let db = Browsing::in_memory();
    let items = BTreeMap::from([("TUSQ XL Jazz Bass nut".to_string(), 2), ("Bone saddle".to_string(), 3)]);
    let old = "item,price\nTUSQ XL Jazz Bass nut,13.98\nBone saddle,9.50\n";
    let q = |day: &str, text: &str| {
        db.supplier_quote(
            "https://shop.test/prices",
            "prices.csv",
            day.parse().unwrap(),
            text,
            &items,
        )
    };
    let one = "2026-12-16T10:00:00Z";
    let two = "2026-12-17T10:00:00Z";
    assert!(q(one, &format!("{old}Bone saddle,1.00")).is_err());
    assert!(q(one, &old.replace("13.98", "-1.00")).is_err());
    assert!(q(one, old).unwrap().contains("Total: $56.46"));
    let new = old.replace("9.50", "8.50");
    let r = q(two, &new).unwrap();
    for check in [
        "Total: $53.46",
        "Change: -$3.00",
        "first $9.50 on 2026-12-16",
        "Downloaded: 2026-12-17",
        "https://shop.test/prices",
    ] {
        assert!(r.contains(check), "{r}")
    }
    db.clear_history();
    assert!(q(two, &new).unwrap().contains("Change: $0.00"));
}
