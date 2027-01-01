//! What the user's browsing adds up to: seconds, pages and blocked ads by
//! hour and site. No addresses, titles or moments are kept here.
//!
//! The shell owns this separate database. Agents, tools and the home page
//! receive neither its connection nor its contents, and agents' file tools
//! refuse to open it (`router::instance::private_database`).

use chrono::{DateTime, Datelike, Duration as Days, Local, NaiveDate as Day, Timelike};
use rusqlite::{Connection, Result, params};
use std::collections::{BTreeSet, HashMap};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Long enough to compare the longest view with the time before it.
pub const KEEP_DAYS: i64 = 180;
/// Counts wait in memory this long between writes.
const WRITE_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Who {
    You,
    Agent,
    /// Pages from history, which doesn't say who opened them.
    Before,
}

impl Who {
    fn from_id(id: i64) -> Self {
        match id {
            0 => Self::You,
            1 => Self::Agent,
            _ => Self::Before,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub millis: u64,
    pub pages: u64,
    pub blocked: u64,
}

impl Tally {
    pub fn add(&mut self, t: Tally) {
        self.millis += t.millis;
        self.pages += t.pages;
        self.blocked += t.blocked;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Slot {
    day: Day,
    hour: u32,
    site: String,
    who: Who,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub day: Day,
    pub hour: u32,
    pub site: String,
    pub who: Who,
    pub tally: Tally,
}

struct Inner {
    db: Option<Connection>,
    enabled: bool,
    never: BTreeSet<String>,
    /// The day counting started.
    since: Day,
    waiting: HashMap<Slot, Tally>,
    written: Instant,
}

pub struct Store(Mutex<Inner>);

impl Store {
    /// Opens the counts. The first time, pages already in history are
    /// counted once through `earlier`, so there is something to show.
    pub fn open(path: &Path, earlier: impl FnOnce() -> Vec<(String, DateTime<Local>)>) -> Self {
        let today = Local::now().date_naive();
        let db = Self::connect(path).and_then(|db| Self::set_up(db, today, earlier));
        let inner = match db {
            Ok(inner) => inner,
            Err(e) => {
                eprintln!("agent-unibrow: activity can't be counted: {e}");
                Inner {
                    db: None,
                    enabled: false,
                    never: BTreeSet::new(),
                    since: today,
                    waiting: HashMap::new(),
                    written: Instant::now(),
                }
            }
        };
        Self(Mutex::new(inner))
    }

    fn connect(path: &Path) -> Result<Connection> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(|_| rusqlite::Error::InvalidPath(path.into()))?;
        Connection::open(path)
    }

    fn set_up(mut db: Connection, today: Day, earlier: impl FnOnce() -> Vec<(String, DateTime<Local>)>) -> Result<Inner> {
        db.busy_timeout(Duration::from_millis(200))?;
        db.execute_batch("PRAGMA secure_delete=ON;")?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL, since INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS never(site TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS activity(
                 day INTEGER NOT NULL, hour INTEGER NOT NULL, site TEXT NOT NULL, who INTEGER NOT NULL,
                 millis INTEGER NOT NULL, pages INTEGER NOT NULL, blocked INTEGER NOT NULL,
                 PRIMARY KEY(day, hour, site, who)) WITHOUT ROWID;",
        )?;
        let first = tx.execute("INSERT OR IGNORE INTO settings VALUES(1, 1, ?1)", [today.num_days_from_ce()])? > 0;
        if first {
            for (site, at) in earlier() {
                let slot = Slot { day: at.date_naive(), hour: at.hour(), site, who: Who::Before };
                write(&tx, &slot, &Tally { pages: 1, ..Default::default() })?;
            }
        }
        forget_old(&tx, today)?;
        let (enabled, since) = tx.query_row("SELECT enabled, since FROM settings", [], |r| Ok((r.get(0)?, r.get::<_, i32>(1)?)))?;
        let never = tx.prepare("SELECT site FROM never")?.query_map([], |r| r.get(0))?.collect::<Result<_>>()?;
        tx.commit()?;
        let since = Day::from_num_days_from_ce_opt(since).unwrap_or(today);
        Ok(Inner { db: Some(db), enabled, never, since, waiting: HashMap::new(), written: Instant::now() })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn working(&self) -> bool {
        self.inner().db.is_some()
    }

    pub fn enabled(&self) -> bool {
        self.inner().enabled
    }

    pub fn since(&self) -> Day {
        self.inner().since
    }

    pub fn never(&self) -> Vec<String> {
        self.inner().never.iter().cloned().collect()
    }

    /// Counts `tally` for `site` now, if counting is on.
    pub fn count(&self, site: &str, who: Who, tally: Tally) {
        let mut inner = self.inner();
        if !inner.enabled || inner.never.contains(site) || tally == Tally::default() {
            return;
        }
        let now = Local::now();
        let slot = Slot { day: now.date_naive(), hour: now.hour(), site: site.into(), who };
        inner.waiting.entry(slot).or_default().add(tally);
        if inner.written.elapsed() >= WRITE_EVERY {
            inner.flush();
        }
    }

    /// Everything counted from `from` on.
    pub fn rows(&self, from: Day) -> Vec<Row> {
        let mut inner = self.inner();
        inner.flush();
        let Some(db) = &inner.db else { return Vec::new() };
        let read = || -> Result<Vec<Row>> {
            db.prepare_cached("SELECT day, hour, site, who, millis, pages, blocked FROM activity WHERE day >= ?1")?
                .query_map([from.num_days_from_ce()], |r| {
                    Ok(Row {
                        day: Day::from_num_days_from_ce_opt(r.get(0)?).unwrap_or(from),
                        hour: r.get::<_, u32>(1)?.min(23),
                        site: r.get(2)?,
                        who: Who::from_id(r.get(3)?),
                        tally: Tally { millis: r.get(4)?, pages: r.get(5)?, blocked: r.get(6)? },
                    })
                })?
                .collect()
        };
        read().unwrap_or_default()
    }

    /// Turning it off keeps what was counted.
    pub fn set_enabled(&self, on: bool) -> std::result::Result<(), String> {
        let mut inner = self.inner();
        inner.flush();
        inner.change(|tx| tx.execute("UPDATE settings SET enabled = ?1", [on]).map(drop))?;
        inner.enabled = on;
        Ok(())
    }

    /// Forgets `site` and stops counting it, or counts it again from now.
    pub fn set_never(&self, site: &str, never: bool) -> std::result::Result<(), String> {
        let mut inner = self.inner();
        if never {
            inner.waiting.retain(|slot, _| slot.site != site);
            inner.change(|tx| {
                tx.execute("DELETE FROM activity WHERE site = ?1", [site])?;
                tx.execute("INSERT OR IGNORE INTO never VALUES(?1)", [site]).map(drop)
            })?;
            inner.never.insert(site.into());
        } else {
            inner.change(|tx| tx.execute("DELETE FROM never WHERE site = ?1", [site]).map(drop))?;
            inner.never.remove(site);
        }
        Ok(())
    }

    /// Erases every count. The settings stay.
    pub fn clear(&self) -> std::result::Result<(), String> {
        let mut inner = self.inner();
        inner.waiting.clear();
        let today = Local::now().date_naive();
        inner.change(|tx| {
            tx.execute("DELETE FROM activity", [])?;
            tx.execute("UPDATE settings SET since = ?1", [today.num_days_from_ce()]).map(drop)
        })?;
        inner.since = today;
        Ok(())
    }

    pub fn flush(&self) {
        self.inner().flush();
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.flush();
    }
}

impl Inner {
    fn change(&mut self, edit: impl FnOnce(&rusqlite::Transaction) -> Result<()>) -> std::result::Result<(), String> {
        let db = self.db.as_mut().ok_or("Activity storage isn't available.")?;
        let run = || -> Result<()> {
            let tx = db.transaction()?;
            edit(&tx)?;
            tx.commit()
        };
        run().map_err(|e| format!("Couldn't save the activity setting ({e})."))
    }

    fn flush(&mut self) {
        self.written = Instant::now();
        if self.waiting.is_empty() {
            return;
        }
        let waiting = std::mem::take(&mut self.waiting);
        let saved = self.change(|tx| {
            for (slot, tally) in &waiting {
                write(tx, slot, tally)?;
            }
            forget_old(tx, Local::now().date_naive())
        });
        if saved.is_err() && self.db.is_some() {
            self.waiting = waiting;
        }
    }
}

fn write(tx: &rusqlite::Transaction, slot: &Slot, t: &Tally) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO activity VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(day, hour, site, who) DO UPDATE SET
         millis = millis + excluded.millis, pages = pages + excluded.pages, blocked = blocked + excluded.blocked",
    )?
    .execute(params![slot.day.num_days_from_ce(), slot.hour, slot.site, slot.who as i64, t.millis, t.pages, t.blocked])
    .map(drop)
}

fn forget_old(tx: &rusqlite::Transaction, today: Day) -> Result<()> {
    tx.execute("DELETE FROM activity WHERE day <= ?1", [(today - Days::days(KEEP_DAYS)).num_days_from_ce()]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ub-activity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("activity.sqlite3")
    }

    const PAGE: Tally = Tally { millis: 1500, pages: 1, blocked: 2 };

    #[test]
    fn counts_add_up_and_survive_a_restart() {
        let path = file("restart");
        let long_ago = Local::now() - Days::days(KEEP_DAYS + 5);
        let store = Store::open(&path, || vec![("old.test".into(), Local::now()), ("gone.test".into(), long_ago)]);
        assert!(store.enabled() && store.working(), "counting is on from the start");
        store.count("shop.test", Who::You, PAGE);
        store.count("shop.test", Who::You, PAGE);
        store.count("shop.test", Who::Agent, PAGE);
        drop(store);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let store = Store::open(&path, || panic!("history is counted once"));
        let rows = store.rows(Day::MIN);
        let find = |site: &str, who| rows.iter().filter(|r| r.site == site && r.who == who).fold(Tally::default(), |mut t, r| { t.add(r.tally); t });
        assert_eq!(find("shop.test", Who::You), Tally { millis: 3000, pages: 2, blocked: 4 });
        assert_eq!(find("shop.test", Who::Agent), PAGE);
        assert_eq!(find("old.test", Who::Before).pages, 1);
        assert!(!rows.iter().any(|r| r.site == "gone.test"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn off_excluded_and_cleared_mean_what_they_say() {
        let path = file("controls");
        let store = Store::open(&path, Vec::new);
        store.count("shop.test", Who::You, PAGE);
        store.set_enabled(false).unwrap();
        store.count("shop.test", Who::You, PAGE);
        assert_eq!(store.rows(Day::MIN)[0].tally, PAGE, "off keeps what was counted and adds nothing");
        drop(store);
        let store = Store::open(&path, Vec::new);
        assert!(!store.enabled(), "off stays off");
        store.set_enabled(true).unwrap();
        store.count("bank.test", Who::You, PAGE);
        store.set_never("bank.test", true).unwrap();
        store.count("bank.test", Who::You, PAGE);
        assert!(store.rows(Day::MIN).iter().all(|r| r.site != "bank.test"));
        store.count("shop.test", Who::You, PAGE);
        store.clear().unwrap();
        assert!(store.rows(Day::MIN).is_empty(), "nothing waiting comes back");
        assert_eq!(store.never(), ["bank.test"]);
        drop(store);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_broken_file_counts_nothing() {
        let path = file("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not a database, long enough to be read as one".repeat(40)).unwrap();
        let store = Store::open(&path, Vec::new);
        store.count("shop.test", Who::You, PAGE);
        assert!(!store.working() && !store.enabled() && store.rows(Day::MIN).is_empty());
        assert!(store.set_enabled(true).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
