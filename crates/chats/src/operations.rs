//! Append-only action history. A crash after dispatch never implies success
//! or failure. The last durable event controls recovery and retry.
use super::{ChatId, Chats, ItemId, now};
use rusqlite::params;

pub(super) const SCHEMA: &str = "
 CREATE TABLE IF NOT EXISTS operations (
    id TEXT PRIMARY KEY DEFAULT (lower(hex(randomblob(16)))),
    chat INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    item INTEGER, tool TEXT NOT NULL, target TEXT NOT NULL, replay TEXT NOT NULL,
    checkout TEXT NOT NULL, history TEXT NOT NULL
 );
 CREATE INDEX IF NOT EXISTS operation_chat ON operations(chat);
 CREATE TABLE IF NOT EXISTS operation_events (
    seq INTEGER PRIMARY KEY, operation TEXT NOT NULL REFERENCES operations(id) ON DELETE CASCADE,
    stage TEXT NOT NULL, evidence TEXT NOT NULL, at INTEGER NOT NULL
 );
 CREATE INDEX IF NOT EXISTS operation_time ON operation_events(operation,seq);";

#[derive(Clone, Debug, Default)]
pub struct Operation {
    pub id: String,
    pub item: Option<ItemId>,
    pub tool: String,
    pub target: String,
    pub replay: String,
    pub checkout: String,
    pub history: String,
    pub events: Vec<(String, String)>,
}

impl Operation {
    pub fn stage(&self) -> &str {
        self.events.last().map(|v| v.0.as_str()).unwrap_or("proposed")
    }
    pub fn unresolved(&self) -> bool {
        matches!(self.stage(), "submitted" | "unknown")
    }
    pub fn status(&self) -> &str {
        match self.stage() {
            "submitted" => "Submitted · awaiting evidence",
            "unknown" => "Unknown · check before retrying",
            "confirmed" => "Confirmed",
            "declined" => "Declined · no submission",
            "failed" => "Failed",
            "approved" => "Approved · no dispatch recorded",
            "withdrawn" => "Stopped before dispatch",
            _ => "Proposed · no dispatch recorded",
        }
    }
}

impl Chats {
    pub fn propose(&self, chat: ChatId, op: &Operation) -> rusqlite::Result<String> {
        if !self.record_actions {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let mut c = self.conn();
        let tx = c.transaction()?;
        let id: String = tx.query_row(
            "INSERT INTO operations(chat,item,tool,target,replay,checkout,history)
            VALUES (?1,(SELECT max(id) FROM items WHERE chat_id=?1 AND kind='user'),?2,?3,?4,?5,?6) RETURNING id",
            params![chat, op.tool, op.target, op.replay, op.checkout, op.history],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO operation_events(operation,stage,evidence,at) VALUES (?1,'proposed','',?2)",
            params![id, now()],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Compare and append under a write lock. A second dispatch or a late
    /// callback can never replace a terminal decision.
    pub fn advance(&self, id: &str, stage: &str, evidence: &str) -> rusqlite::Result<()> {
        let from = match stage {
            "approved" | "declined" => "proposed",
            "withdrawn" => "proposed,approved",
            "submitted" => "approved",
            "unknown" => "submitted",
            "confirmed" | "failed" => "submitted,unknown",
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        let n = self.conn().execute(
            "INSERT INTO operation_events(operation,stage,evidence,at)
          SELECT ?1,?2,?3,?4 WHERE instr(','||?5||',', ','||(SELECT stage FROM operation_events
          WHERE operation=?1 ORDER BY seq DESC LIMIT 1)||',') > 0",
            params![id, stage, evidence, now(), from],
        )?;
        if n != 1 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        Ok(())
    }

    pub fn operations(&self, chat: ChatId) -> rusqlite::Result<Vec<Operation>> {
        let c = self.conn();
        let mut stmt = c.prepare_cached(
            "SELECT o.id,item,tool,target,replay,checkout,history,stage,evidence
            FROM operations o JOIN operation_events e ON e.operation=o.id WHERE chat=?1 ORDER BY o.rowid,e.seq",
        )?;
        let mut rows = stmt.query([chat])?;
        let mut out: Vec<Operation> = vec![];
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            if out.last().is_none_or(|o| o.id != id) {
                out.push(Operation {
                    id,
                    item: r.get(1)?,
                    tool: r.get(2)?,
                    target: r.get(3)?,
                    replay: r.get(4)?,
                    checkout: r.get(5)?,
                    history: r.get(6)?,
                    events: vec![],
                });
            }
            out.last_mut().unwrap().events.push((r.get(7)?, r.get(8)?));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn temporary_chat_cannot_authorize_a_write() {
        let db = Chats::read_only_fallback();
        assert!(db.propose(db.create(), &Operation::default()).is_err());
    }
    #[test]
    fn crash_at_every_stage_and_late_verification() {
        let path = std::env::temp_dir().join(format!("ub-action-{}.db", std::process::id()));
        let open = || Chats::open(rusqlite::Connection::open(&path).unwrap()).unwrap();
        let chat = open().create();
        let op = Operation {
            tool: "payment".into(),
            replay: "shop v2 step 3".into(),
            ..Default::default()
        };
        let id = open().propose(chat, &op).unwrap();
        for stage in ["proposed", "approved", "submitted", "unknown", "confirmed"] {
            if stage != "proposed" {
                open().advance(&id, stage, "receipt").unwrap();
            }
            let rows = open().operations(chat).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].stage(), stage);
            assert_eq!(rows[0].id, id);
            assert!(rows[0].replay.contains("v2"));
        }
        assert!(open().advance(&id, "submitted", "").is_err());
        let other = open().propose(chat, &op).unwrap();
        assert_ne!(id, other);
        open().advance(&other, "declined", "").unwrap();
        assert!(open().advance(&other, "submitted", "").is_err());
        open().delete(chat).unwrap();
        assert!(open().operations(chat).unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
