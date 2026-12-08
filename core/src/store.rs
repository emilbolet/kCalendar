//! The local SQLite database. The UI reads and writes only this; the sync engine moves changes between
//! it and the server. Events are kept as JSON (`model::Event`) next to the last server copy
//! (`server_raw`, the base for three-way merges) and the flags the sync needs.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::model::{Calendar, Contact, Event, KmeetOptions, OccurrenceOp};
use crate::task::Task;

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
-- the address book, for participant suggestions (model::Contact as JSON)
CREATE TABLE IF NOT EXISTS contacts (
    id   INTEGER PRIMARY KEY,
    data TEXT NOT NULL
);
-- what the next push of an event should also do (PushRequest), until it is pushed
CREATE TABLE IF NOT EXISTS push_request (
    local_id INTEGER PRIMARY KEY,
    notify   INTEGER NOT NULL DEFAULT 0,
    kmeet    TEXT
);
-- changes to single occurrences of a series (model::OccurrenceOp as JSON), in order, until pushed
CREATE TABLE IF NOT EXISTS occurrence_ops (
    seq      INTEGER PRIMARY KEY AUTOINCREMENT,
    local_id INTEGER NOT NULL,
    op       TEXT NOT NULL,
    notify   INTEGER NOT NULL DEFAULT 0
);
-- tasks (task::Task as JSON), synced like events
CREATE TABLE IF NOT EXISTS tasks (
    local_id    INTEGER PRIMARY KEY AUTOINCREMENT,
    server_id   INTEGER UNIQUE,
    calendar_id INTEGER NOT NULL,
    data        TEXT NOT NULL,
    server_raw  TEXT,
    dirty       INTEGER NOT NULL DEFAULT 0,
    deleted     INTEGER NOT NULL DEFAULT 0,
    error       TEXT
);
CREATE TABLE IF NOT EXISTS fired (
    key TEXT PRIMARY KEY,
    at  INTEGER NOT NULL
);
";

/// Asked for with a local change, done by its push.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PushRequest {
    /// Send invitations / updates to the participants by e-mail.
    pub notify: bool,
    /// Create a kMeet room for the new event (`POST /1/kmeet/rooms`) with these options.
    pub kmeet: Option<KmeetOptions>,
}

/// A queued [`OccurrenceOp`]: `seq` names it for [`Store::occurrence_op_done`].
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedOp {
    pub seq: i64,
    pub op: OccurrenceOp,
    /// Tell the participants by e-mail.
    pub notify: bool,
}

/// A task as stored, with the same sync flags as [`StoredEvent`].
#[derive(Debug, Clone)]
pub struct StoredTask {
    pub local_id: i64,
    pub task: Task,
    pub server_raw: Option<Value>,
    pub dirty: bool,
    pub deleted: bool,
    pub error: Option<String>,
}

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

/// An `events` row's event. Rows written before reminders were synced (0.5 and older) have no
/// `alarms`: they take the server copy's, so the merge does not read "all deleted here".
fn event_from_row(data: &str, server_raw: Option<&Value>) -> Result<Event> {
    let v: Value = serde_json::from_str(data)?;
    let mut ev: Event = serde_json::from_value(v.clone())?;
    if v.get("alarms").is_none() {
        if let Some(raw) = server_raw {
            ev.alarms = Event::from_api(raw)?.alarms;
        }
    }
    Ok(ev)
}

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
                let server_raw: Option<Value> =
                    raw.map(|s| serde_json::from_str(&s)).transpose()?;
                out.push(StoredEvent {
                    local_id,
                    event: event_from_row(&data, server_raw.as_ref())?,
                    server_raw,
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

    /// Rows with local changes to push, deletions and changed occurrences included.
    pub fn dirty_events(&self) -> Result<Vec<StoredEvent>> {
        self.load(
            "dirty = 1 OR local_id IN (SELECT local_id FROM occurrence_ops)",
            [],
        )
    }

    /// Rows that came from the server, for detecting server-side deletions.
    pub fn synced_events(&self, calendar_id: i64) -> Result<Vec<StoredEvent>> {
        self.load("server_id IS NOT NULL AND calendar_id = ?1", [calendar_id])
    }

    /// A change made in the UI: insert (`local_id` None) or update, and mark it for the next push.
    pub fn save_local(&self, local_id: Option<i64>, ev: &Event) -> Result<i64> {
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

    /// `delete_local`, telling the participants by e-mail or not (the answer to the question).
    pub fn delete_local_with(&self, local_id: i64, notify: bool) -> Result<()> {
        self.delete_local(local_id)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO push_request (local_id, notify, kmeet)
                 SELECT local_id, ?2, NULL FROM events WHERE local_id = ?1
                 ON CONFLICT(local_id) DO UPDATE SET notify = excluded.notify, kmeet = NULL",
                params![local_id, notify],
            )?;
            Ok(())
        })
    }

    /// Deleted in the UI. Never synced: just drop it. Otherwise keep a tombstone for the push.
    pub fn delete_local(&self, local_id: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM push_request WHERE local_id = ?1
                 AND local_id IN (SELECT local_id FROM events WHERE server_id IS NULL)",
                [local_id],
            )?;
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

    /// Only one occurrence of the series `local_id` changes ("only this one"): shown at once (the
    /// series' exceptions), pushed as `op` without sending the series itself.
    pub fn change_occurrence(&self, local_id: i64, op: &OccurrenceOp, notify: bool) -> Result<()> {
        let Some(row) = self.event(local_id)? else {
            return Ok(());
        };
        let mut ev = row.event;
        ev.exceptions.apply(op);
        let data = serde_json::to_string(&ev)?;
        let text = serde_json::to_string(op)?;
        self.with(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "UPDATE events SET data = ?2, error = NULL WHERE local_id = ?1",
                params![local_id, data],
            )?;
            // an occurrence changed again: only the last change is sent
            for old in Self::ops_in(&tx, local_id)? {
                if old.op.original() == op.original() {
                    tx.execute("DELETE FROM occurrence_ops WHERE seq = ?1", [old.seq])?;
                }
            }
            tx.execute(
                "INSERT INTO occurrence_ops (local_id, op, notify) VALUES (?1, ?2, ?3)",
                params![local_id, text, notify],
            )?;
            tx.commit()?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    fn ops_in(c: &Connection, local_id: i64) -> Result<Vec<QueuedOp>> {
        let mut st = c.prepare(
            "SELECT seq, op, notify FROM occurrence_ops WHERE local_id = ?1 ORDER BY seq",
        )?;
        let rows = st.query_map([local_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (seq, text, notify) = r?;
            out.push(QueuedOp {
                seq,
                op: serde_json::from_str(&text)?,
                notify,
            });
        }
        Ok(out)
    }

    /// The occurrence changes of `local_id` still to push, oldest first.
    pub fn occurrence_ops(&self, local_id: i64) -> Result<Vec<QueuedOp>> {
        self.with(|c| Self::ops_in(c, local_id))
    }

    /// The occurrence change `seq` was pushed (or its series is gone).
    pub fn occurrence_op_done(&self, seq: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM occurrence_ops WHERE seq = ?1", [seq])?;
            Ok(())
        })
    }

    /// `save_local`, and what its push should also do. Requests add up until the push: an earlier
    /// "notify" or kMeet room is not dropped by a later edit.
    pub fn save_local_with(
        &self,
        local_id: Option<i64>,
        ev: &Event,
        req: &PushRequest,
    ) -> Result<i64> {
        let id = self.save_local(local_id, ev)?;
        if *req != PushRequest::default() {
            let old = self.push_request(id)?;
            let kmeet = req
                .kmeet
                .or(old.kmeet)
                .map(|k| serde_json::to_string(&k))
                .transpose()?;
            self.with(|c| {
                c.execute(
                    "INSERT INTO push_request (local_id, notify, kmeet) VALUES (?1, ?2, ?3)
                     ON CONFLICT(local_id) DO UPDATE SET notify = excluded.notify, kmeet = excluded.kmeet",
                    params![id, req.notify || old.notify, kmeet],
                )?;
                Ok(())
            })?;
        }
        Ok(id)
    }

    /// A kMeet room (and its server event) was made for `local_id`: keep the server id and the link,
    /// and do not make another room. The row stays dirty: the rest still has to be pushed.
    pub fn room_created(&self, local_id: i64, ev: &Event) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE events SET server_id = ?2, data = ?3 WHERE local_id = ?1",
                params![local_id, ev.server_id, serde_json::to_string(ev)?],
            )?;
            c.execute(
                "UPDATE push_request SET kmeet = NULL WHERE local_id = ?1",
                [local_id],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// The account's address and name, kept by the sync.
    pub fn profile(&self) -> Result<Option<crate::model::Profile>> {
        Ok(self
            .meta("profile")?
            .and_then(|p| serde_json::from_str(&p).ok()))
    }

    /// The account's default reminders for new events: as the last sync read them (none before), or
    /// as changed here and not pushed yet.
    pub fn default_alarms(&self) -> Result<Vec<crate::model::Alarm>> {
        Ok(self
            .meta("default_alarms")?
            .and_then(|p| serde_json::from_str(&p).ok())
            .unwrap_or_default())
    }

    /// From the server: ignored while a change made here waits for its push.
    pub fn set_default_alarms(&self, alarms: &[crate::model::Alarm]) -> Result<()> {
        if self.default_alarms_to_push()?.is_some() {
            return Ok(());
        }
        self.set_meta("default_alarms", &serde_json::to_string(alarms)?)
    }

    /// Changed in the preferences: kept, and pushed by the next sync.
    pub fn save_default_alarms(&self, alarms: &[crate::model::Alarm]) -> Result<()> {
        let json = serde_json::to_string(alarms)?;
        self.set_meta("default_alarms", &json)?;
        self.set_meta("default_alarms_dirty", &json)?;
        self.bump();
        Ok(())
    }

    /// The default reminders waiting for their push.
    pub fn default_alarms_to_push(&self) -> Result<Option<Vec<crate::model::Alarm>>> {
        Ok(self
            .meta("default_alarms_dirty")?
            .filter(|j| !j.is_empty())
            .and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// `sent` was pushed (or refused): unless they changed again meanwhile, nothing waits now.
    pub fn default_alarms_pushed(&self, sent: &[crate::model::Alarm]) -> Result<()> {
        if self.meta("default_alarms_dirty")?.as_deref() == Some(&serde_json::to_string(sent)?) {
            self.set_meta("default_alarms_dirty", "")?;
        }
        Ok(())
    }

    pub fn push_request(&self, local_id: i64) -> Result<PushRequest> {
        let row: Option<(bool, Option<String>)> = self.with(|c| {
            Ok(c.query_row(
                "SELECT notify, kmeet FROM push_request WHERE local_id = ?1",
                [local_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
        })?;
        Ok(match row {
            Some((notify, kmeet)) => PushRequest {
                notify,
                kmeet: kmeet.as_deref().and_then(|k| serde_json::from_str(k).ok()),
            },
            None => PushRequest::default(),
        })
    }

    /// The push of `local_id` succeeded: the server copy is now `raw`.
    pub fn mark_pushed(&self, local_id: i64, ev: &Event, raw: &Value) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM push_request WHERE local_id = ?1", [local_id])?;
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

    /// Throws away the local change of `local_id` (one the server keeps refusing): back to the last
    /// server copy. An event never synced (or without a server copy yet) is
    /// dropped; the next pull brings back what the server has.
    pub fn discard_local_change(&self, local_id: i64) -> Result<()> {
        let Some(row) = self.event(local_id)? else {
            return Ok(());
        };
        let server = match &row.server_raw {
            Some(raw) if row.event.server_id.is_some() => Some(Event::from_api(raw)?),
            _ => None,
        };
        let Some(ev) = server else {
            return self.forget(local_id);
        };
        self.with(|c| {
            c.execute("DELETE FROM push_request WHERE local_id = ?1", [local_id])?;
            c.execute("DELETE FROM occurrence_ops WHERE local_id = ?1", [local_id])?;
            c.execute(
                "UPDATE events SET data = ?2, calendar_id = ?3, dirty = 0, deleted = 0, error = NULL
                 WHERE local_id = ?1",
                params![local_id, serde_json::to_string(&ev)?, ev.calendar_id],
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
            c.execute("DELETE FROM push_request WHERE local_id = ?1", [local_id])?;
            c.execute("DELETE FROM occurrence_ops WHERE local_id = ?1", [local_id])?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// A server copy arrived. Clean rows are replaced; dirty rows, and rows
    /// with occurrence changes still to push, are left to the sync.
    pub fn apply_server(&self, ev: &Event, raw: &Value) -> Result<()> {
        let Some(server_id) = ev.server_id else {
            return Ok(());
        };
        let existing = self.by_server_id(server_id)?;
        if let Some(e) = &existing {
            if e.dirty || !self.occurrence_ops(e.local_id)?.is_empty() {
                return Ok(());
            }
        }
        let changed = existing
            .as_ref()
            .is_none_or(|old| old.event != *ev || old.server_raw.as_ref() != Some(raw));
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

    // -- tasks -----------------------------------------------------------------------------------

    fn load_tasks(&self, sql_where: &str, args: impl rusqlite::Params) -> Result<Vec<StoredTask>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT local_id, data, server_raw, dirty, deleted, error FROM tasks
                 WHERE {sql_where} ORDER BY local_id"
            ))?;
            let rows = st.query_map(args, |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (local_id, data, raw, dirty, deleted, error) = r?;
                out.push(StoredTask {
                    local_id,
                    task: serde_json::from_str(&data)?,
                    server_raw: raw.map(|s| serde_json::from_str(&s)).transpose()?,
                    dirty,
                    deleted,
                    error,
                });
            }
            Ok(out)
        })
    }

    /// Every task not deleted, for the views.
    pub fn tasks(&self) -> Result<Vec<StoredTask>> {
        self.load_tasks("deleted = 0", [])
    }

    pub fn task(&self, local_id: i64) -> Result<Option<StoredTask>> {
        Ok(self.load_tasks("local_id = ?1", [local_id])?.pop())
    }

    pub fn task_by_server_id(&self, server_id: i64) -> Result<Option<StoredTask>> {
        Ok(self.load_tasks("server_id = ?1", [server_id])?.pop())
    }

    pub fn dirty_tasks(&self) -> Result<Vec<StoredTask>> {
        self.load_tasks("dirty = 1", [])
    }

    pub fn synced_tasks(&self, calendar_id: i64) -> Result<Vec<StoredTask>> {
        self.load_tasks("server_id IS NOT NULL AND calendar_id = ?1", [calendar_id])
    }

    /// A task changed in the UI (`local_id` None: a new one), marked for the push.
    pub fn save_task_local(&self, local_id: Option<i64>, task: &Task) -> Result<i64> {
        let data = serde_json::to_string(task)?;
        let id = self.with(|c| match local_id {
            Some(id) => {
                c.execute(
                    "UPDATE tasks SET data = ?2, calendar_id = ?3, dirty = 1, error = NULL
                     WHERE local_id = ?1",
                    params![id, data, task.calendar_id],
                )?;
                Ok(id)
            }
            None => {
                c.execute(
                    "INSERT INTO tasks (server_id, calendar_id, data, dirty) VALUES (?1, ?2, ?3, 1)",
                    params![task.server_id, task.calendar_id, data],
                )?;
                Ok(c.last_insert_rowid())
            }
        })?;
        self.bump();
        Ok(id)
    }

    /// Deleted in the UI: dropped if never synced, else kept as a tombstone for the push.
    pub fn delete_task_local(&self, local_id: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM tasks WHERE local_id = ?1 AND server_id IS NULL",
                [local_id],
            )?;
            c.execute(
                "UPDATE tasks SET deleted = 1, dirty = 1 WHERE local_id = ?1",
                [local_id],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    pub fn mark_task_pushed(&self, local_id: i64, task: &Task, raw: &Value) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tasks SET server_id = ?2, data = ?3, server_raw = ?4, dirty = 0, error = NULL
                 WHERE local_id = ?1",
                params![local_id, task.server_id, serde_json::to_string(task)?, raw.to_string()],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    pub fn mark_task_error(&self, local_id: i64, message: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tasks SET error = ?2 WHERE local_id = ?1",
                params![local_id, message],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// Back to the server's copy (a change the server keeps refusing); never synced: dropped.
    pub fn discard_task_change(&self, local_id: i64) -> Result<()> {
        let Some(row) = self.task(local_id)? else {
            return Ok(());
        };
        let server = match &row.server_raw {
            Some(raw) if row.task.server_id.is_some() => Some(Task::from_api(raw)?),
            _ => None,
        };
        let Some(task) = server else {
            return self.forget_task(local_id);
        };
        self.with(|c| {
            c.execute(
                "UPDATE tasks SET data = ?2, calendar_id = ?3, dirty = 0, deleted = 0, error = NULL
                 WHERE local_id = ?1",
                params![local_id, serde_json::to_string(&task)?, task.calendar_id],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    pub fn forget_task(&self, local_id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM tasks WHERE local_id = ?1", [local_id])?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    /// A server copy arrived: clean rows are replaced, dirty ones left to the push's merge.
    pub fn apply_server_task(&self, task: &Task, raw: &Value) -> Result<()> {
        let Some(server_id) = task.server_id else {
            return Ok(());
        };
        let existing = self.task_by_server_id(server_id)?;
        if existing.as_ref().is_some_and(|e| e.dirty) {
            return Ok(());
        }
        if existing
            .as_ref()
            .is_some_and(|old| old.task == *task && old.server_raw.as_ref() == Some(raw))
        {
            return Ok(());
        }
        let data = serde_json::to_string(task)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO tasks (server_id, calendar_id, data, server_raw, dirty, deleted)
                 VALUES (?1, ?2, ?3, ?4, 0, 0)
                 ON CONFLICT(server_id) DO UPDATE SET
                   calendar_id = excluded.calendar_id, data = excluded.data,
                   server_raw = excluded.server_raw, error = NULL",
                params![server_id, task.calendar_id, data, raw.to_string()],
            )?;
            Ok(())
        })?;
        self.bump();
        Ok(())
    }

    // -- contacts --------------------------------------------------------------------------------

    pub fn replace_contacts(&self, contacts: &[Contact]) -> Result<()> {
        self.with(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM contacts", [])?;
            for ct in contacts {
                tx.execute(
                    "INSERT OR REPLACE INTO contacts (id, data) VALUES (?1, ?2)",
                    params![ct.id, serde_json::to_string(ct)?],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// By name (case ignored), then e-mail.
    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let rows: Vec<String> = self.with(|c| {
            let mut st = c.prepare("SELECT data FROM contacts")?;
            let rows = st
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(rows)
        })?;
        let mut out: Vec<Contact> = rows
            .iter()
            .filter_map(|d| serde_json::from_str(d).ok())
            .collect();
        out.sort_by_key(|c| (c.name.to_lowercase(), c.emails.first().cloned()));
        Ok(out)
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
    use crate::model::{Alarm, When};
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
            alarms: vec![Alarm::display(10)],
            color: None,
            exceptions: Default::default(),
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
    fn apply_server_replaces_clean_rows_and_skips_dirty_rows() {
        let s = Store::open_in_memory().unwrap();
        let mut ev = event("Old");
        ev.server_id = Some(9);
        s.apply_server(&ev, &serde_json::json!({"id": 9})).unwrap();

        let mut fresh = event("New");
        fresh.server_id = Some(9);
        fresh.alarms = vec![];
        s.apply_server(&fresh, &serde_json::json!({"id": 9, "v": 2}))
            .unwrap();
        let row = s.by_server_id(9).unwrap().unwrap();
        assert_eq!(row.event.title, "New");
        assert!(
            row.event.alarms.is_empty(),
            "reminders come from the server"
        );

        let mut local = row.event.clone();
        local.title = "Mine".into();
        s.save_local(Some(row.local_id), &local).unwrap();
        s.apply_server(&fresh, &serde_json::json!({"id": 9, "v": 3}))
            .unwrap();
        assert_eq!(s.by_server_id(9).unwrap().unwrap().event.title, "Mine");
    }

    #[test]
    fn a_reminder_change_is_pushed() {
        let store = Store::open_in_memory().unwrap();
        let mut ev = event("Stand-up");
        ev.server_id = Some(7);
        store
            .apply_server(&ev, &serde_json::json!({"id": 7}))
            .unwrap();
        let id = store.by_server_id(7).unwrap().unwrap().local_id;
        let mut changed = ev.clone();
        changed.alarms = vec![Alarm::display(30)];
        store.save_local(Some(id), &changed).unwrap();
        let row = store.event(id).unwrap().unwrap();
        assert_eq!(row.event.alarms, vec![Alarm::display(30)]);
        assert!(row.dirty);
    }

    /// Rows written by 0.5 have no `alarms` (they had a local `reminder_minutes`): the server
    /// copy's reminders are read instead, so a merge does not take them for deleted here.
    #[test]
    fn old_rows_take_the_server_copys_reminders() {
        let store = Store::open_in_memory().unwrap();
        let mut ev = event("Old");
        ev.server_id = Some(7);
        let mut raw = ev.to_api(None).unwrap();
        raw["id"] = serde_json::json!(7);
        raw["alarms"] = serde_json::json!([{"minutesBefore": 30, "action": "DISPLAY"}]);
        store
            .apply_server(&Event::from_api(&raw).unwrap(), &raw)
            .unwrap();
        let id = store.by_server_id(7).unwrap().unwrap().local_id;
        // as 0.5 wrote it
        let mut old = serde_json::to_value(&ev).unwrap();
        old.as_object_mut().unwrap().remove("alarms");
        old["reminder_minutes"] = serde_json::json!(5);
        store
            .with(|c| {
                c.execute(
                    "UPDATE events SET data = ?2, dirty = 1 WHERE local_id = ?1",
                    params![id, old.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            store.event(id).unwrap().unwrap().event.alarms,
            vec![Alarm::display(30)]
        );
    }

    #[test]
    fn discarding_goes_back_to_the_server_copy() {
        let store = Store::open_in_memory().unwrap();
        let mut ev = event("Server title");
        ev.server_id = Some(7);
        let raw = ev.to_api(None).unwrap();
        let mut raw = raw;
        raw["id"] = serde_json::json!(7);
        let ev = Event::from_api(&raw).unwrap();
        store.apply_server(&ev, &raw).unwrap();
        let id = store.by_server_id(7).unwrap().unwrap().local_id;

        let mut mine = ev.clone();
        mine.title = "Refused".into();
        mine.alarms = vec![Alarm::display(30)];
        store
            .save_local_with(
                Some(id),
                &mine,
                &PushRequest {
                    notify: true,
                    kmeet: None,
                },
            )
            .unwrap();
        store.mark_error(id, "nope").unwrap();
        store.discard_local_change(id).unwrap();
        let row = store.event(id).unwrap().unwrap();
        assert_eq!(row.event.title, "Server title");
        assert_eq!(row.event.alarms, ev.alarms, "the server's reminders");
        assert!(!row.dirty && row.error.is_none());
        assert_eq!(store.push_request(id).unwrap(), PushRequest::default());

        // a refused delete comes back
        store.delete_local(id).unwrap();
        store.discard_local_change(id).unwrap();
        assert_eq!(store.events().unwrap().len(), 1);

        // never on the server: gone
        let new = store.save_local(None, &event("New")).unwrap();
        store.discard_local_change(new).unwrap();
        assert!(store.event(new).unwrap().is_none());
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

    #[test]
    fn push_requests_add_up_until_pushed() {
        let store = Store::open_in_memory().unwrap();
        let kmeet = KmeetOptions {
            lobby: true,
            ..Default::default()
        };
        let id = store
            .save_local_with(
                None,
                &event("Kickoff"),
                &PushRequest {
                    notify: true,
                    kmeet: Some(kmeet),
                },
            )
            .unwrap();
        // a later edit without a request keeps the earlier one
        store
            .save_local_with(Some(id), &event("Kickoff 2"), &PushRequest::default())
            .unwrap();
        assert_eq!(
            store.push_request(id).unwrap(),
            PushRequest {
                notify: true,
                kmeet: Some(kmeet)
            }
        );
        let mut ev = event("Kickoff 2");
        ev.server_id = Some(9);
        store.mark_pushed(id, &ev, &serde_json::json!({})).unwrap();
        assert_eq!(store.push_request(id).unwrap(), PushRequest::default());
    }

    #[test]
    fn contacts_sorted_by_name() {
        let store = Store::open_in_memory().unwrap();
        let c = |id, name: &str| Contact {
            id,
            name: name.into(),
            emails: vec![format!("{id}@x.dk")],
        };
        store.replace_contacts(&[c(1, "bo"), c(2, "Anna")]).unwrap();
        let names: Vec<String> = store
            .contacts()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Anna", "bo"]);
    }

    #[test]
    fn default_alarms_changed_here_wait_for_their_push() {
        use crate::model::Alarm;
        let store = Store::open_in_memory().unwrap();
        store.set_default_alarms(&[Alarm::display(10)]).unwrap();
        assert!(store.default_alarms_to_push().unwrap().is_none());
        let r = store.revision();
        store.save_default_alarms(&[Alarm::display(30)]).unwrap();
        assert!(store.revision() > r);
        store.set_default_alarms(&[Alarm::display(10)]).unwrap();
        assert_eq!(store.default_alarms().unwrap(), [Alarm::display(30)]);
        // changed again while the first was being pushed: still waiting
        store.save_default_alarms(&[Alarm::display(45)]).unwrap();
        store.default_alarms_pushed(&[Alarm::display(30)]).unwrap();
        assert_eq!(
            store.default_alarms_to_push().unwrap(),
            Some(vec![Alarm::display(45)])
        );
        store.default_alarms_pushed(&[Alarm::display(45)]).unwrap();
        assert!(store.default_alarms_to_push().unwrap().is_none());
        store.set_default_alarms(&[]).unwrap();
        assert!(store.default_alarms().unwrap().is_empty());
    }

    #[test]
    fn occurrence_changes_are_queued_shown_and_discarded() {
        use crate::model::{Moved, OccurrenceOp};
        let store = Store::open_in_memory().unwrap();
        let mut ev = event("Daily");
        ev.server_id = Some(7);
        ev.rrule = Some("FREQ=DAILY;COUNT=5".into());
        let raw = ev.to_api(None).unwrap();
        store.apply_server(&ev, &raw).unwrap();
        let id = store.by_server_id(7).unwrap().unwrap().local_id;
        let original = chrono::NaiveDate::from_ymd_opt(2026, 12, 4)
            .unwrap()
            .and_hms_opt(16, 0, 0)
            .unwrap();
        let change = |title: &str| {
            OccurrenceOp::Change(Moved {
                original,
                when: ev.when.clone(),
                title: title.into(),
                location: String::new(),
                description: String::new(),
            })
        };
        store
            .change_occurrence(id, &change("first"), false)
            .unwrap();
        store
            .change_occurrence(id, &change("second"), true)
            .unwrap();
        let ops = store.occurrence_ops(id).unwrap();
        assert_eq!(
            ops.len(),
            1,
            "only the last change of an occurrence is sent"
        );
        assert_eq!((ops[0].op.clone(), ops[0].notify), (change("second"), true));
        let row = store.event(id).unwrap().unwrap();
        assert!(!row.dirty, "the series itself is not sent");
        assert_eq!(row.event.exceptions.moved.len(), 1);
        assert_eq!(row.event.exceptions.moved[0].title, "second");
        assert_eq!(store.dirty_events().unwrap().len(), 1, "but it is pushed");

        // a server copy arriving before the push does not undo it
        store.apply_server(&ev, &raw).unwrap();
        assert_eq!(
            store
                .event(id)
                .unwrap()
                .unwrap()
                .event
                .exceptions
                .moved
                .len(),
            1
        );

        // deleting the changed occurrence replaces the change
        store
            .change_occurrence(id, &OccurrenceOp::Delete { original }, false)
            .unwrap();
        let row = store.event(id).unwrap().unwrap();
        assert!(row.event.exceptions.moved.is_empty());
        assert_eq!(row.event.exceptions.removed, vec![original]);
        assert_eq!(store.occurrence_ops(id).unwrap().len(), 1);

        store.discard_local_change(id).unwrap();
        assert!(store.occurrence_ops(id).unwrap().is_empty());
        assert!(store
            .event(id)
            .unwrap()
            .unwrap()
            .event
            .exceptions
            .is_empty());
        assert!(store.dirty_events().unwrap().is_empty());
    }
}
