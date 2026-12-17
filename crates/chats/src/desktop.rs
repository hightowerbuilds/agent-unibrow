//! Profile-local, opt-in recovery. Drafts belong to their chat so expiry
//! and deletion erase them through the same foreign key.
use super::{ChatId, Chats};
use rusqlite::OptionalExtension;

impl Chats {
    pub fn desktop_state(&self) -> Option<String> {
        self.conn()
            .query_row("SELECT value FROM meta WHERE key='desktop'", [], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn save_desktop(&self, state: Option<&str>) -> Result<(), String> {
        let mut db = self.conn();
        if let Some(state) = state {
            db.execute("INSERT OR REPLACE INTO meta(key,value) VALUES('desktop',?1)", [state])
                .map_err(|e| e.to_string())?;
        } else {
            let tx = db.transaction().map_err(|e| e.to_string())?;
            tx.execute_batch("DELETE FROM drafts; DELETE FROM meta WHERE key='desktop';")
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn draft(&self, chat: ChatId) -> String {
        self.conn()
            .query_row("SELECT body FROM drafts WHERE chat_id=?1", [chat], |r| r.get(0))
            .unwrap_or_default()
    }

    pub fn save_draft(&self, chat: ChatId, text: &str) -> Result<(), String> {
        let db = self.conn();
        if text.is_empty() {
            db.execute("DELETE FROM drafts WHERE chat_id=?1", [chat])
        } else {
            db.execute(
                "INSERT OR REPLACE INTO drafts(chat_id,body)
                 SELECT ?1,?2 WHERE EXISTS(SELECT 1 FROM meta WHERE key='desktop')",
                (chat, text),
            )
        }
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

#[test]
fn drafts_require_opt_in_and_follow_the_chat() {
    let db = Chats::in_memory();
    let a = db.create();
    let b = db.create();
    db.save_draft(a, "never store").unwrap();
    assert!(db.draft(a).is_empty());
    db.save_desktop(Some("{}")).unwrap();
    db.save_draft(a, "receipt").unwrap();
    db.save_draft(b, "draft 2").unwrap();
    db.delete(a).unwrap();
    assert!(db.draft(a).is_empty());
    assert_eq!(db.draft(b), "draft 2");
    db.save_desktop(None).unwrap();
    assert!(db.draft(b).is_empty() && db.desktop_state().is_none());
}
