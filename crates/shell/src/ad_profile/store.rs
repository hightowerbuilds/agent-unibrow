//! The shell owns this separate database. The browsing store, rails and
//! provider threads receive neither its connection nor its cached contents.
use super::rules::*;
use chrono::{Datelike, Duration, NaiveDate as Day};
use rusqlite::{Connection, Result, params};
use std::{collections::BTreeSet, os::unix::fs::OpenOptionsExt, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(super) enum Mode {
    #[default]
    Off,
    On,
    Paused,
}

#[derive(Default)]
struct Snapshot {
    mode: Mode,
    rows: Rows,
    excluded: BTreeSet<String>,
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Start,
    Pause,
    Clear,
    Delete,
    Forget(&'static str),
    Exclude(&'static str),
    Include(&'static str),
    Visit(&'static str, Kind),
    Refresh,
}

pub(super) struct Store {
    path: PathBuf,
    data: Snapshot,
    pub today: Day,
    pub failed: bool,
}

impl Store {
    pub fn new(path: PathBuf, today: Day) -> Self {
        let mut store = Self {
            path,
            data: Default::default(),
            today,
            failed: false,
        };
        store.apply(Change::Refresh, today);
        store
    }
    pub fn mode(&self) -> Mode {
        self.data.mode
    }
    pub fn rows(&self) -> &Rows {
        &self.data.rows
    }
    pub fn excluded(&self, site: &str) -> bool {
        self.data.excluded.contains(site)
    }
    pub fn collecting(&self) -> bool {
        !self.failed && self.mode() == Mode::On
    }

    // Changes are bounded to a handful of sites x 30 days x 3 kinds.
    // Finish writes in order, publish a fresh snapshot only after commit.
    pub fn apply(&mut self, change: Change, today: Day) -> bool {
        if let Change::Visit(site, kind) = change {
            if !self.collecting()
                || self.excluded(site)
                || (self.today == today && self.rows().contains(&Row { day: today, site, kind }))
            {
                return false;
            }
        }
        self.today = today;
        let result = self.write(change, today);
        self.failed = result.is_err();
        self.data = result.unwrap_or_default();
        !self.failed
    }

    fn write(&self, change: Change, today: Day) -> Result<Snapshot> {
        use Change::*;
        if !matches!(change, Start)
            && !self
                .path
                .try_exists()
                .map_err(|_| rusqlite::Error::InvalidPath(self.path.clone()))?
        {
            return Ok(Snapshot::default());
        }
        if matches!(change, Start) {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&self.path)
                .map_err(|_| rusqlite::Error::InvalidPath(self.path.clone()))?;
        }
        let mut db = Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(std::time::Duration::from_millis(50))?;
        db.execute_batch("PRAGMA secure_delete=ON;")?;
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY CHECK(id=1), paused INTEGER, rules INTEGER);
            CREATE TABLE IF NOT EXISTS excluded(site TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS activity(day INTEGER, site TEXT, kind TEXT, PRIMARY KEY(day,site,kind)) WITHOUT ROWID;")?;
        tx.execute(
            "DELETE FROM activity WHERE day <= ?1 OR day > ?2",
            params![
                (today - Duration::days(30)).num_days_from_ce(),
                today.num_days_from_ce()
            ],
        )?;
        match change {
            Start => {
                tx.execute("INSERT OR REPLACE INTO settings VALUES(1,0,1)", [])?;
            }
            Pause => {
                tx.execute("UPDATE settings SET paused=1", [])?;
            }
            Delete => tx.execute_batch("DELETE FROM settings; DELETE FROM excluded; DELETE FROM activity;")?,
            Clear => tx.execute_batch("DELETE FROM activity;")?,
            Exclude(site) | Forget(site) => {
                tx.execute("DELETE FROM activity WHERE site=?1", [site])?;
                if matches!(change, Exclude(_)) {
                    tx.execute("INSERT OR IGNORE INTO excluded VALUES(?1)", [site])?;
                }
            }
            Include(site) => {
                tx.execute("DELETE FROM excluded WHERE site=?1", [site])?;
            }
            Visit(site, kind) => {
                tx.execute(
                    "INSERT OR IGNORE INTO activity SELECT ?1,?2,?3 FROM settings
                    WHERE paused=0 AND NOT EXISTS(SELECT 1 FROM excluded WHERE site=?2)",
                    params![today.num_days_from_ce(), site, kind.label()],
                )?;
            }
            Refresh => {}
        }
        let mode = match tx.query_row("SELECT max(paused) FROM settings", [], |r| r.get::<_, Option<bool>>(0))? {
            None => Mode::Off,
            Some(true) => Mode::Paused,
            Some(false) => Mode::On,
        };
        let excluded = tx
            .prepare("SELECT site FROM excluded")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_>>()?;
        let rows = tx
            .prepare("SELECT day,site,kind FROM activity")?
            .query_map([], |r| {
                let host: String = r.get(1)?;
                let kind: String = r.get(2)?;
                let site = SITES
                    .iter()
                    .find(|s| s.0 == host)
                    .ok_or(rusqlite::Error::InvalidQuery)?
                    .0;
                let kind = [Kind::Store, Kind::Product, Kind::Cart]
                    .into_iter()
                    .find(|k| k.label() == kind)
                    .ok_or(rusqlite::Error::InvalidQuery)?;
                let day = Day::from_num_days_from_ce_opt(r.get(0)?).ok_or(rusqlite::Error::InvalidQuery)?;
                Ok(Row { day, site, kind })
            })?
            .collect::<Result<_>>()?;
        tx.commit()?;
        Ok(Snapshot { mode, rows, excluded })
    }
}
