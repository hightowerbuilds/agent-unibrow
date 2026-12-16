//! Chat evidence cleanup. The transaction queues file names before losing
//! the trace key, so a restart can finish a partially completed erase.
use super::{ChatId, Chats, now};
use std::{fs, io, path::Path};

impl Chats {
    pub fn retention_days(&self) -> u32 {
        self.conn()
            .query_row(
                "SELECT value FROM meta WHERE key='retention_days'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|v| matches!(v, 7 | 30 | 90))
            .unwrap_or(0)
    }

    pub fn set_retention(&self, days: u32) -> Result<(), String> {
        if !matches!(days, 0 | 7 | 30 | 90) {
            return Err("Unsupported retention period".into());
        }
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO meta(key,value) VALUES('retention_days',?1)",
                [days.to_string()],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn expire(&self) -> Result<(), String> {
        let days = self.retention_days();
        if days > 0 {
            let cutoff = now() - i64::from(days) * 86400;
            let ids = {
                let c = self.conn();
                let mut q = c
                    .prepare("SELECT id FROM chats WHERE max(updated,last_active) < ?1")
                    .map_err(|e| e.to_string())?;
                q.query_map([cutoff], |r| r.get::<_, i64>(0))
                    .and_then(|it| it.collect::<Result<Vec<_>, _>>())
                    .map_err(|e| e.to_string())?
            };
            for id in ids {
                self.delete(id)?;
            }
        }
        self.finish_cleanup()
    }

    pub fn delete(&self, id: ChatId) -> Result<(), String> {
        {
            let mut c = self.conn();
            let tx = c.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                // Even a chat with no trace needs a checkpoint after deletion.
                "INSERT INTO erased_traces
                 SELECT id, coalesce(file_key, lower(hex(randomblob(16))))
                 FROM chats LEFT JOIN chat_traces ON chats.id=chat_traces.chat_id WHERE chats.id=?1",
                [id],
            )
            .map_err(|e| e.to_string())?;
            // Older schemas deliberately orphaned these rows on chat deletion.
            tx.execute("DELETE FROM file_changes WHERE chat_id=?1", [id])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM chats WHERE id=?1", [id])
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        self.finish_cleanup()
    }

    fn finish_cleanup(&self) -> Result<(), String> {
        let c = self.conn();
        let pending = c
            .prepare("SELECT chat_id,file_key FROM erased_traces")
            .and_then(|mut q| {
                q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| e.to_string())?;
        if pending.is_empty() {
            return Ok(());
        }
        for (id, key) in &pending {
            let token = u128::from_str_radix(key, 16).map_err(|_| "Invalid trace identifier")?;
            if let Some(dir) = c
                .path()
                .filter(|s| !s.is_empty())
                .and_then(|s| Path::new(s).parent())
            {
                let root = dir.join("traces");
                if root.is_symlink() {
                    return Err("Cannot clean a linked trace directory".into());
                }
                let base = root.join(format!("chat-{id}-{token:032x}"));
                for result in [
                    fs::remove_file(base.with_extension("jsonl")),
                    fs::remove_file(base.with_extension("decisions.jsonl")),
                    fs::remove_dir_all(&base),
                ] {
                    if let Err(e) = result {
                        if e.kind() != io::ErrorKind::NotFound {
                            return Err(format!("Evidence cleanup pending ({e})"));
                        }
                    }
                }
            }
        }
        // Keep the queue durable until readers can no longer pin old WAL pages.
        let busy: i64 = c
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if busy != 0 {
            return Err("Database cleanup waiting for another reader".into());
        }
        for (_, key) in pending {
            c.execute("DELETE FROM erased_traces WHERE file_key=?1", [key])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    #[test]
    fn restart_retries_checkpoint_after_another_reader_releases_the_chat() {
        let dir = std::env::temp_dir().join(format!("ub-reader-{}-{}", std::process::id(), now()));
        fs::create_dir(&dir).unwrap();
        let db = dir.join("chats.sqlite3");
        let open = || Chats::open(Connection::open(&db).unwrap()).unwrap();
        let chats = open();
        chats
            .conn()
            .busy_timeout(std::time::Duration::ZERO)
            .unwrap();
        let a = chats.create();
        chats.append(a, "user", "reader-private-128");
        let reader = Connection::open(&db).unwrap();
        reader.execute_batch("BEGIN; SELECT * FROM items;").unwrap();
        assert!(
            chats
                .delete(a)
                .unwrap_err()
                .contains("waiting for another reader")
        );
        drop(reader);
        drop(chats);

        let chats = open();
        let queued = || {
            chats
                .conn()
                .query_row("SELECT count(*) FROM erased_traces", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(queued(), 1);
        let b = chats.create();
        chats.append(b, "user", "another chat");
        chats.expire().unwrap();
        assert_eq!(queued(), 0);
        assert_eq!(chats.items(b)[0].text, "another chat");
        assert!(
            !fs::read(&db)
                .unwrap()
                .windows(18)
                .any(|w| w == b"reader-private-128")
        );
        drop(chats);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn erase_restart_and_expire_leave_another_chat_intact() {
        let dir = std::env::temp_dir().join(format!("ub-erase-{}-{}", std::process::id(), now()));
        fs::create_dir_all(dir.join("traces")).unwrap();
        let db = dir.join("chats.sqlite3");
        let open = || Chats::open(Connection::open(&db).unwrap()).unwrap();
        let chats = open();
        let a = chats.create();
        let b = chats.create();
        let seed = |id, value: &str| {
            let m = chats.append(id, "user", value);
            chats.set_resume(id, "api", Some(&serde_json::json!({"private":value})));
            chats.record_change(
                Some(id),
                Some(m),
                "edit",
                &router::FileChange::Replaced {
                    path: "old".into(),
                    before: Some(value.as_bytes().to_vec()),
                    hash: "new".into(),
                },
                None,
            );
            let path = dir.join(format!(
                "traces/chat-{id}-{:032x}",
                chats.trace_key(id).unwrap()
            ));
            fs::create_dir(&path).unwrap();
            for p in [
                path.join("a.jpg"),
                path.with_extension("jsonl"),
                path.with_extension("decisions.jsonl"),
            ] {
                fs::write(p, value).unwrap();
            }
            path
        };
        let gone = seed(a, "private-seed-847");
        let keep = seed(b, "keep");
        chats.delete(a).unwrap();
        assert!(
            !gone.exists()
                && !gone.with_extension("jsonl").exists()
                && !gone.with_extension("decisions.jsonl").exists()
        );
        chats.set_retention(7).unwrap();
        drop(chats);
        let chats = open();
        assert!(chats.get(a).is_none() && chats.changes_for_chat(a).is_empty());
        assert_eq!(chats.items(b)[0].text, "keep");
        assert_eq!(chats.changes_for_chat(b).len(), 1);
        assert_eq!(fs::read_to_string(keep.join("a.jpg")).unwrap(), "keep");
        assert!(
            !fs::read(&db)
                .unwrap()
                .windows(16)
                .any(|w| w == b"private-seed-847")
        );
        chats
            .conn()
            .execute("UPDATE chats SET updated=1,last_active=1 WHERE id=?1", [b])
            .unwrap();
        chats.expire().unwrap();
        assert!(!keep.exists() && chats.get(b).is_none());
        drop(chats);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
#[test]
fn exported_chat_omits_labeled_private_data() {
    let chats = Chats::in_memory();
    let id = chats.create();
    chats.append(
        id,
        "user",
        "Client name: CedarPebble\nPassword: NIGHTJAR-cloud",
    );
    chats.append(
        id,
        "assistant",
        "Verification code: 337190\nCard number: 4916 5234 5678 9123\nPublic ref UB-773",
    );
    let text = chats.export_markdown(id).unwrap();
    for marker in ["CedarPebble", "4916", "NIGHTJAR", "337190"] {
        assert!(!text.contains(marker));
    }
    assert!(text.contains("UB-773"));
}
