//! The local SQLite database. The UI reads and writes only this; the sync engine moves changes between
//! it and the server. Events are kept as JSON (`model::Event`) next to the last server copy
//! (`server_raw`, the base for three-way merges) and the flags the sync needs.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::model::{Calendar, Event};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS calendars (
    id   INTEGER PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    local_id    INTEGER PRIMARY KEY AUTOINCREMENT,
    server_id   INTEGER UNIQUE,
    calendar_id INTEGER NOT NULL,
    data        TEXT NOT NULL,
    server_raw  TEXT,
    dirty       INTEGER NOT NULL DEFAULT 0,
    deleted     INTEGER NOT NULL DEFAULT 0,
    error       TEXT
);
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
-- reminders already shown (see reminders::Due::key), with the time in Unix seconds
CREATE TABLE IF NOT EXISTS fired (
    key TEXT PRIMARY KEY,
    at  INTEGER NOT NULL
);
";

#[derive(Debug, Clone)]
pub struct StoredEvent {
    pub local_id: i64,
    pub event: Event,
    /// The server's JSON at the last sync: base for merges and for PUT bodies.
    pub server_raw: Option<Value>,
    /// Changed locally, not yet pushed.
    pub dirty: bool,
    /// Deleted locally, the server delete is still to do.
    pub deleted: bool,
    /// Last push error, shown in the UI.
    pub error: Option<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
    revision: AtomicU64,
}

/// One `events` row as read: local_id, data, server_raw, dirty, deleted, error.
type RawRow = (i64, String, Option<String>, bool, bool, Option<String>);

fn row_to_event(row: &rusqlite::Row) -> rusqlite::Result<RawRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

const EVENT_COLUMNS: &str = "local_id, data, server_raw, dirty, deleted, error";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let conn =
            Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
            revision: AtomicU64::new(1),
        })
    }

    /// Goes up on every write; views cache on it.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        f(&conn)
    }

    // -- calendars -----------------------------------------------------------------------------

    pub fn replace_calendars(&self, cals: &[Calendar]) -> Result<()> {
        self.with(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM calendars", [])?;
            for cal in cals {
                tx.execute(
                    "INSERT INTO calendars (id, data) VALUES (?1, ?2)",
                    params![cal.id, serde_json::to_string(cal)?],
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    pub fn calendars(&self) -> Result<Vec<Calendar>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT data FROM calendars ORDER BY id")?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
        })
    }

    // -- events --------------------------------------------------------------------------------

    fn load(&self, sql_where: &str, args: impl rusqlite::Params) -> Result<Vec<StoredEvent>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {EVENT_COLUMNS} FROM events WHERE {sql_where} ORDER BY local_id"
            ))?;
            let rows = st.query_map(args, row_to_event)?;
            let mut out = Vec::new();
            for r in rows {
                let (local_id, data, raw, dirty, deleted, error) = r?;
                out.push(StoredEvent {
                    local_id,
                    event: serde_json::from_str(&data)?,
                    server_raw: raw.map(|s| serde_json::from_str(&s)).transpose()?,
                    dirty,
                    deleted,
                    error,
                });
            }
            Ok(out)
        })
    }

    /// Everything that is not deleted, for the views.
    pub fn events(&self) -> Result<Vec<StoredEvent>> {
        self.load("deleted = 0", [])
    }

    pub fn event(&self, local_id: i64) -> Result<Option<StoredEvent>> {
        Ok(self.load("local_id = ?1", [local_id])?.pop())
    }

    pub fn by_server_id(&self, server_id: i64) -> Result<Option<StoredEvent>> {
        Ok(self.load("server_id = ?1", [server_id])?.pop())
    }

    /// Rows with local changes to push, deletions included.
    pub fn dirty_events(&self) -> Result<Vec<StoredEvent>> {
        self.load("dirty = 1", [])
    }

    /// Rows that came from the server, for detecting server-side deletions.
    pub fn synced_events(&self, calendar_id: i64) -> Result<Vec<StoredEvent>> {
        self.load("server_id IS NOT NULL AND calendar_id = ?1", [calendar_id])
    }

    /// A change made in the UI: insert (`local_id` None) or update, and mark it for the next push.
    /// A change made in the UI. It is marked for the push, unless only local-only fields changed
    /// (the reminder): those never go to the server.
    pub fn save_local(&self, local_id: Option<i64>, ev: &Event) -> Result<i64> {
        if let Some(old) = local_id.map(|id| self.event(id)).transpose()?.flatten() {
            let mut same = old.event.clone();
            same.reminder_minutes = ev.reminder_minutes;
            if same == *ev && !old.deleted {
                self.set_local_only(old.local_id, ev)?;
                return Ok(old.local_id);
            }
        }
        let data = serde_json::to_string(ev)?;
        let id = self.with(|c| {
            match local_id {
                Some(id) => {
                    c.execute(
                        "UPDATE events SET data = ?2, calendar_id = ?3, dirty = 1, error = NULL WHERE local_id = ?1",
                        params![id, data, ev.calendar_id],
                    )?;
                    Ok(id)
                }
                None => {
                    c.execute(
                        "INSERT INTO events (server_id, calendar_id, data, dirty) VALUES (?1, ?2, ?3, 1)",
                        params![ev.server_id, ev.calendar_id, data],
                    )?;
                    Ok(c.last_insert_rowid())
                }
            }
        })?;
        self.bump();
        Ok(id)
    }

    /// Deleted in the UI. Never synced: just drop it. Otherwise keep a tombstone for the push.
    pub fn delete_local(&self, local_id: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM events WHERE local_id = ?1 AND server_id IS NULL",
                [local_id],
            )?;
            c.execute(
                "UPDATE events SET deleted = 1, dirty = 1 WHERE local_id = ?1",
                [local_id],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// The push of `local_id` succeeded: the server copy is now `raw`.
    pub fn mark_pushed(&self, local_id: i64, ev: &Event, raw: &Value) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE events SET server_id = ?2, data = ?3, server_raw = ?4, dirty = 0, error = NULL
                 WHERE local_id = ?1",
                params![local_id, ev.server_id, serde_json::to_string(ev)?, raw.to_string()],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    pub fn mark_error(&self, local_id: i64, message: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE events SET error = ?2 WHERE local_id = ?1",
                params![local_id, message],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// Remove a row for good (pushed delete, or deleted on the server).
    pub fn forget(&self, local_id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM events WHERE local_id = ?1", [local_id])?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// A server copy arrived. Clean rows are replaced (local-only fields kept); dirty rows are left
    /// to the sync's merge.
    pub fn apply_server(&self, ev: &Event, raw: &Value) -> Result<()> {
        let Some(server_id) = ev.server_id else {
            return Ok(());
        };
        let existing = self.by_server_id(server_id)?;
        if existing.as_ref().is_some_and(|e| e.dirty) {
            return Ok(());
        }
        let mut ev = ev.clone();
        if let Some(old) = &existing {
            ev.reminder_minutes = old.event.reminder_minutes;
        }
        let changed = existing
            .as_ref()
            .is_none_or(|old| old.event != ev || old.server_raw.as_ref() != Some(raw));
        if !changed {
            return Ok(());
        }
        let data = serde_json::to_string(&ev)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO events (server_id, calendar_id, data, server_raw, dirty, deleted)
                 VALUES (?1, ?2, ?3, ?4, 0, 0)
                 ON CONFLICT(server_id) DO UPDATE SET
                   calendar_id = excluded.calendar_id, data = excluded.data, server_raw = excluded.server_raw,
                   error = NULL",
                params![server_id, ev.calendar_id, data, raw.to_string()],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// Writes the event without touching the sync flags.
    fn set_local_only(&self, local_id: i64, ev: &Event) -> Result<()> {
        let data = serde_json::to_string(ev)?;
        self.with(|c| {
            c.execute(
                "UPDATE events SET data = ?2 WHERE local_id = ?1",
                params![local_id, data],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    // -- reminders already shown ---------------------------------------------------------------

    pub fn was_fired(&self, key: &str) -> Result<bool> {
        self.with(|c| {
            Ok(
                c.query_row("SELECT 1 FROM fired WHERE key = ?1", [key], |_| Ok(()))
                    .optional()?
                    .is_some(),
            )
        })
    }

    pub fn set_fired(&self, key: &str, at: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT OR REPLACE INTO fired (key, at) VALUES (?1, ?2)",
                params![key, at],
            )?;
            Ok(())
        })
    }

    /// Forgets reminders shown before `before` (Unix seconds).
    pub fn prune_fired(&self, before: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM fired WHERE at < ?1", [before])?;
            Ok(())
        })
    }

    // -- meta ----------------------------------------------------------------------------------

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            Ok(
                c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
                    .optional()?,
            )
        })
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::When;
    use chrono::{TimeZone, Utc};

    fn event(title: &str) -> Event {
        Event {
            server_id: None,
            calendar_id: 101,
            title: title.into(),
            description: String::new(),
            location: String::new(),
            when: When::Timed {
                start: Utc.with_ymd_and_hms(2026, 12, 3, 15, 0, 0).unwrap(),
                end: Utc.with_ymd_and_hms(2026, 12, 3, 16, 0, 0).unwrap(),
                tz: "Europe/Copenhagen".into(),
            },
            rrule: None,
            meet_url: None,
            attendees: vec![],
            reminder_minutes: Some(10),
        }
    }

    #[test]
    fn local_save_is_dirty_and_bumps_revision() {
        let s = Store::open_in_memory().unwrap();
        let r0 = s.revision();
        let id = s.save_local(None, &event("Dentist")).unwrap();
        assert!(s.revision() > r0);
        let dirty = s.dirty_events().unwrap();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].local_id, id);
    }

    #[test]
    fn unsynced_delete_drops_the_row_synced_delete_keeps_a_tombstone() {
        let s = Store::open_in_memory().unwrap();
        let a = s.save_local(None, &event("A")).unwrap();
        s.delete_local(a).unwrap();
        assert!(s.event(a).unwrap().is_none());

        let mut ev = event("B");
        ev.server_id = Some(7);
        s.apply_server(&ev, &serde_json::json!({"id": 7})).unwrap();
        let b = s.by_server_id(7).unwrap().unwrap().local_id;
        s.delete_local(b).unwrap();
        let row = s.event(b).unwrap().unwrap();
        assert!(row.deleted && row.dirty);
        assert!(s.events().unwrap().is_empty());
    }

    #[test]
    fn apply_server_keeps_local_only_fields_and_skips_dirty_rows() {
        let s = Store::open_in_memory().unwrap();
        let mut ev = event("Old");
        ev.server_id = Some(9);
        s.apply_server(&ev, &serde_json::json!({"id": 9})).unwrap();

        let mut fresh = event("New");
        fresh.server_id = Some(9);
        fresh.reminder_minutes = None;
        s.apply_server(&fresh, &serde_json::json!({"id": 9, "v": 2}))
            .unwrap();
        let row = s.by_server_id(9).unwrap().unwrap();
        assert_eq!(row.event.title, "New");
        assert_eq!(row.event.reminder_minutes, Some(10));

        let mut local = row.event.clone();
        local.title = "Mine".into();
        s.save_local(Some(row.local_id), &local).unwrap();
        s.apply_server(&fresh, &serde_json::json!({"id": 9, "v": 3}))
            .unwrap();
        assert_eq!(s.by_server_id(9).unwrap().unwrap().event.title, "Mine");
    }

    #[test]
    fn reminder_only_change_is_not_pushed() {
        let store = Store::open_in_memory().unwrap();
        let mut ev = event("Stand-up");
        ev.server_id = Some(7);
        store
            .apply_server(&ev, &serde_json::json!({"id": 7}))
            .unwrap();
        let id = store.by_server_id(7).unwrap().unwrap().local_id;
        let mut changed = ev.clone();
        changed.reminder_minutes = Some(30);
        store.save_local(Some(id), &changed).unwrap();
        let row = store.event(id).unwrap().unwrap();
        assert_eq!(row.event.reminder_minutes, Some(30));
        assert!(!row.dirty);
        changed.title = "Daily".into();
        store.save_local(Some(id), &changed).unwrap();
        assert!(store.event(id).unwrap().unwrap().dirty);
    }

    #[test]
    fn fired_reminders() {
        let store = Store::open_in_memory().unwrap();
        assert!(!store.was_fired("a").unwrap());
        store.set_fired("a", 100).unwrap();
        store.set_fired("b", 300).unwrap();
        assert!(store.was_fired("a").unwrap());
        store.prune_fired(200).unwrap();
        assert!(!store.was_fired("a").unwrap());
        assert!(store.was_fired("b").unwrap());
    }
}
