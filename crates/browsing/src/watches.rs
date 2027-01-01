//! Schedule from the latest attempt. Only successful, comparable readings
//! advance the baseline. A late result cannot revive a stopped watch.
use super::*;
use chrono::Duration;

pub(super) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    let cols = db
        .prepare("PRAGMA table_info(watches)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, decl) in [
        ("last_success", "INTEGER"),
        ("paused", "INTEGER NOT NULL DEFAULT 0"),
        ("revision", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !cols.iter().any(|n| n == name) {
            db.execute(&format!("ALTER TABLE watches ADD COLUMN {name} {decl}"), [])?;
        }
    }
    db.execute("UPDATE watches SET last_success=last_checked WHERE last_value IS NOT NULL AND last_error IS NULL AND last_success IS NULL",[])?;
    Ok(())
}

impl Watch {
    pub fn same_revision(&self, other: &Self) -> bool {
        self.id == other.id && self.revision == other.revision
    }

    pub fn next_check(&self) -> Option<DateTime<Local>> {
        if self.paused {
            return None;
        }
        Some(
            self.last_checked
                .map(|at| at + Duration::minutes(self.every_min.clamp(1, 10080)))
                .unwrap_or_else(Local::now),
        )
    }

    pub fn schedule(&self) -> String {
        let last = self
            .last_success
            .map(|t| t.format("%b %-d %H:%M").to_string())
            .unwrap_or_else(|| "never".into());
        let next = match self.next_check() {
            None => "paused".into(),
            Some(t) if t <= Local::now() => "due now".into(),
            Some(t) => format!("next {}", t.format("%b %-d %H:%M")),
        };
        let stale = self.paused
            || self.last_error.is_some()
            || self
                .last_success
                .is_none_or(|at| (Local::now() - at).num_minutes() >= self.every_min);
        format!("{}Last success {last} · {next}", if stale { "Stale · " } else { "" })
    }
}

fn currency(s: &str) -> String {
    let label = s
        .chars()
        .filter(|c| !c.is_ascii_digit() && !c.is_whitespace() && !matches!(c, ',' | '.'))
        .collect::<String>()
        .to_uppercase();
    match label.as_str() {
        "US$" => "USD".into(),
        "€" => "EUR".into(),
        "£" => "GBP".into(),
        "C$" => "CAD".into(),
        "A$" => "AUD".into(),
        _ => label,
    }
}

fn reading(w: &Watch, value: String) -> Result<String, String> {
    let v = value.trim();
    if v.is_empty() {
        return Err("No value found".into());
    }
    if w.kind == "price" {
        if !parse_price(v).is_some_and(|n| n.is_finite() && n >= 0.)
            || !matches!(
                currency(v).as_str(),
                "" | "$" | "USD" | "EUR" | "GBP" | "CAD" | "AUD" | "¥" | "₹" | "KR" | "ZŁ"
            )
        {
            return Err("Price missing or ambiguous".into());
        }
        if let Some(old) = &w.last_value {
            if currency(old) != currency(v) {
                return Err("Price currency changed. Check the listing.".into());
            }
            if parse_price(old) == parse_price(v) {
                return Ok(old.clone());
            }
        }
    }
    Ok(v.into())
}

impl Browsing {
    /// Saves a watch whose page has just been read, so what it compares
    /// with is known from the start. Nothing is saved for a reading it
    /// couldn't use.
    pub fn add_read_watch(&self, w: &NewWatch, value: &str) -> Result<Watch, String> {
        if self.watches().iter().any(|o| o.url == w.url && o.kind == w.kind && o.when == w.when && o.selector == w.selector) {
            return Err("You already have this alert.".into());
        }
        let id = self.add_watch(w)?;
        self.record_watch_check(id, Ok(value.into()));
        let saved = self.watches().into_iter().find(|w| w.id == id).ok_or("The alert wasn't saved.")?;
        match saved.last_error {
            Some(e) => {
                self.remove_watch(id);
                Err(e)
            }
            None => Ok(saved),
        }
    }

    pub fn pause_watch(&self, id: i64, paused: bool) -> bool {
        self.conn().execute("UPDATE watches SET paused=?2, revision=random(), last_checked=CASE WHEN ?2 THEN last_checked ELSE NULL END WHERE id=?1",params![id,paused]).is_ok_and(|n|n==1)
    }

    /// How often a watch is checked from now on.
    pub fn set_watch_every(&self, id: i64, minutes: i64) -> bool {
        self.conn()
            .execute("UPDATE watches SET every_min=?2, revision=random() WHERE id=?1", params![id, minutes.max(15)])
            .is_ok_and(|n| n == 1)
    }

    pub fn record_watch_check(&self, id: i64, result: Result<String, String>) -> Option<WatchFired> {
        let w = self.watches().into_iter().find(|w| w.id == id)?;
        self.finish_watch(w, result)
    }

    pub fn finish_watch(&self, mut watch: Watch, result: Result<String, String>) -> Option<WatchFired> {
        let at = Local::now();
        let now = at.timestamp();
        let db = self.conn();
        let id = watch.id;
        match result.and_then(|v| reading(&watch, v)) {
            Ok(value) => {
                let changed = watch.last_value.as_ref().is_some_and(|old| old != &value);
                let updated = db
                    .execute(
                        "UPDATE watches SET last_value=?2,last_checked=?3,last_success=?3,last_error=NULL,
                    last_changed=CASE WHEN ?4 THEN ?3 ELSE last_changed END, revision=random()
                    WHERE id=?1 AND paused=0 AND revision=?5",
                        params![id, value, now, changed, watch.revision],
                    )
                    .ok()?;
                if updated != 1 {
                    return None;
                }
                let old = watch.last_value.replace(value.clone())?;
                watch.last_success = Some(at);
                watch.last_checked = Some(at);
                watch.last_error = None;
                watch.last_changed = Some(at);
                watch_fires(&watch.when, &old, &value).then_some(WatchFired { watch, old, new: value })
            }
            Err(e) => {
                let _ = db.execute(
                    "UPDATE watches SET last_checked=?2,last_error=?3,revision=random()
                    WHERE id=?1 AND paused=0 AND revision=?4",
                    params![id, now, e, watch.revision],
                );
                None
            }
        }
    }
}

#[test]
fn a_read_watch_starts_from_its_reading_and_is_saved_once() {
    let db = Browsing::in_memory();
    let new = |kind: &str, when: &str| NewWatch {
        url: "https://shop.test/item".into(),
        label: "Strings".into(),
        kind: kind.into(),
        when: when.into(),
        every_min: 60,
        ..Default::default()
    };
    assert!(db.add_read_watch(&new("price", "drops"), "Sign in").is_err());
    assert!(db.watches().is_empty(), "an unusable reading leaves nothing behind");
    assert_eq!(db.add_read_watch(&new("price", "drops"), "$24.99").unwrap().last_value.as_deref(), Some("$24.99"));
    assert!(db.add_read_watch(&new("price", "drops"), "$24.99").is_err());
    let id = db.add_read_watch(&new("stock", "restocks"), "Out of stock").unwrap().id;
    let read = |v: &str| db.record_watch_check(id, Ok(v.into())).is_some();
    assert!(!read("Out of stock") && read("In stock") && !read("In stock") && !read("Out of stock") && read("In stock"));
}

#[test]
fn wake_sign_out_missing_price_and_repeated_drop() {
    let db = Browsing::in_memory();
    let add = || {
        db.add_watch(&NewWatch {
            url: "https://shop.test/item".into(),
            label: "Strings".into(),
            kind: "price".into(),
            when: "drops".into(),
            every_min: 15,
            ..Default::default()
        })
        .unwrap()
    };
    let id = add();
    let read = |v: &str| db.record_watch_check(id, Ok(v.into()));
    read("$24.99");
    let last = db.watches()[0].last_success;
    let wake = Local::now().timestamp() + 86400;
    assert_eq!(db.due_watches(wake).len(), 1);
    db.record_watch_check(id, Err("Sign in again".into()));
    for v in ["", "Sign in", "Out of stock", "EUR 1.00"] {
        assert!(read(v).is_none());
        let w = &db.watches()[0];
        assert!(w.schedule().contains("Stale"));
        assert_eq!(w.last_success, last);
        assert_eq!(w.last_value.as_deref(), Some("$24.99"));
    }
    let saved = db.watches().remove(0);
    db.pause_watch(id, true);
    assert!(db.due_watches(wake).is_empty());
    db.pause_watch(id, false);
    assert!(db.finish_watch(saved, Ok("$1.00".into())).is_none());
    assert_eq!(db.due_watches(Local::now().timestamp()).len(), 1);
    let alerts: Vec<_> = (0..3).filter_map(|_| read("$19.99")).collect();
    assert_eq!(alerts.len(), 1);
    let f = &alerts[0];
    assert_eq!(
        (&*f.old, &*f.new, &*f.watch.url),
        ("$24.99", "$19.99", "https://shop.test/item")
    );
    assert!(f.watch.last_success.is_some());
    let stale = db.watches().remove(0);
    db.remove_watch(id);
    add();
    assert!(db.finish_watch(stale, Ok("$1.00".into())).is_none());
    assert!(db.watches()[0].last_value.is_none());
}
