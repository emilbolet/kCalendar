//! The sync engine: a background thread that pushes local changes, pulls a window of events, notices
//! server-side deletions and merges concurrent edits field by field. It reports through a callback; the
//! app turns that into a UI update on the UI thread (never touch the UI from here).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Datelike, Local, Months, NaiveDate};
use serde_json::Value;

use crate::api::{ApiError, Contacts, InfomaniakApi};
use crate::model::{
    self, local_timezone, random_kmeet_url, Contact, Event, Moved, OccurrenceOp, Profile, When,
};
use crate::recur;
use crate::store::{Store, StoredEvent, StoredTask};
use crate::task::{self, Task};

/// The API refuses long ranges (31 days worked, 92 did not), so the window is fetched in chunks.
pub const CHUNK_DAYS: i64 = 28;
/// The window always synced, around today: half a year back, a year and a half ahead (as the Python
/// app). Months browsed to outside it are fetched too, from then on (`SyncEngine::request_range`).
pub const PAST_DAYS: i64 = 180;
pub const FUTURE_DAYS: i64 = 540;
/// Background sync interval when nothing asks for one (the preferences can change it).
pub const INTERVAL: Duration = Duration::from_secs(5 * 60);
/// While offline: try again this soon, so a sync follows shortly after the network comes back.
pub const OFFLINE_RETRY: Duration = Duration::from_secs(30);
/// Browsed ranges kept: the oldest is dropped beyond this.
const MAX_EXTRA_RANGES: usize = 24;

#[derive(Debug, Clone, PartialEq)]
pub enum SyncStatus {
    Syncing,
    /// When, and notes for the status line (a calendar that could not be read, a kMeet room that
    /// could not be made).
    Synced(DateTime<Local>, Vec<String>),
    Offline(String),
    AuthFailed,
    Error(String),
}

/// Field-wise three-way merge: a field changed locally (local != base) wins, otherwise the server's
/// fresh value is taken.
pub fn merge(local: &Event, base: &Event, fresh: &Event) -> Event {
    let mut out = fresh.clone();
    macro_rules! take_local_if_changed {
        ($($f:ident),*) => {$( if local.$f != base.$f { out.$f = local.$f.clone(); } )*};
    }
    take_local_if_changed!(
        calendar_id,
        title,
        description,
        location,
        when,
        rrule,
        meet_url,
        attendees,
        alarms,
        color
    );
    out.server_id = fresh.server_id.or(local.server_id);
    out
}

fn start_date(ev: &Event) -> NaiveDate {
    match &ev.when {
        When::Timed { start, .. } => start.with_timezone(&Local).date_naive(),
        When::AllDay { start, .. } => *start,
    }
}

enum Msg {
    Sync,
    /// A new token (or server): use this client from now on, and sync.
    SetApi(Box<InfomaniakApi>),
    /// Background sync interval; does not sync by itself.
    SetInterval(Duration),
    /// Days shown outside the main window: fetch them too.
    Range(NaiveDate, NaiveDate),
    Quit,
}

/// The always-synced window around `today`: `[first, last)`.
pub fn main_window(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    (
        today - chrono::Duration::days(PAST_DAYS),
        today + chrono::Duration::days(FUTURE_DAYS),
    )
}

/// `[first, last)` widened to whole months.
fn whole_months(first: NaiveDate, last: NaiveDate) -> (NaiveDate, NaiveDate) {
    let start = first.with_day(1).unwrap_or(first);
    let end_month = (last - chrono::Duration::days(1))
        .with_day(1)
        .unwrap_or(last);
    (start, end_month + Months::new(1))
}

/// Adds a browsed range (whole months) unless the main window or an earlier one covers it. Returns
/// whether something new is to be fetched.
fn add_range(
    extra: &mut Vec<(NaiveDate, NaiveDate)>,
    today: NaiveDate,
    first: NaiveDate,
    last: NaiveDate,
) -> bool {
    let (a, b) = main_window(today);
    if first >= a && last <= b {
        return false;
    }
    let r = whole_months(first, last);
    if extra.iter().any(|&(x, y)| x <= r.0 && r.1 <= y) {
        return false;
    }
    extra.push(r);
    if extra.len() > MAX_EXTRA_RANGES {
        extra.remove(0);
    }
    true
}

/// What happens while waiting for the next round.
enum Wake {
    Sync,
    Quit,
}

pub struct SyncEngine {
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

impl SyncEngine {
    /// Starts the thread and a first sync right away.
    pub fn spawn(
        store: Arc<Store>,
        api: InfomaniakApi,
        on_status: impl Fn(SyncStatus) + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("sync".into())
            .spawn(move || {
                let mut api = api;
                let mut interval = INTERVAL;
                let mut extra: Vec<(NaiveDate, NaiveDate)> = Vec::new();
                loop {
                    on_status(SyncStatus::Syncing);
                    let status = match run_with(&store, &api, &extra) {
                        Ok(notes) => SyncStatus::Synced(Local::now(), notes),
                        Err(e) => match e.downcast_ref::<ApiError>() {
                            Some(ApiError::Network(m)) => SyncStatus::Offline(m.clone()),
                            Some(ApiError::Auth) => SyncStatus::AuthFailed,
                            _ => {
                                log::warn!("sync failed: {e:#}");
                                SyncStatus::Error(format!("{e:#}"))
                            }
                        },
                    };
                    let offline = matches!(status, SyncStatus::Offline(_));
                    on_status(status);
                    let done = Instant::now();
                    let wait = |interval: Duration| {
                        if offline {
                            interval.min(OFFLINE_RETRY)
                        } else {
                            interval
                        }
                    };
                    // one message decides: sync now, quit, or keep waiting
                    let mut handle = |m: Msg, interval: &mut Duration| -> Option<Wake> {
                        match m {
                            Msg::Quit => Some(Wake::Quit),
                            Msg::SetApi(new) => {
                                api = *new;
                                Some(Wake::Sync)
                            }
                            Msg::SetInterval(d) => {
                                *interval = d;
                                None
                            }
                            Msg::Range(a, b) => {
                                add_range(&mut extra, Local::now().date_naive(), a, b)
                                    .then_some(Wake::Sync)
                            }
                            Msg::Sync => Some(Wake::Sync),
                        }
                    };
                    let wake = loop {
                        let left =
                            (done + wait(interval)).saturating_duration_since(Instant::now());
                        match rx.recv_timeout(left) {
                            Ok(m) => match handle(m, &mut interval) {
                                Some(w) => break w,
                                None => continue,
                            },
                            Err(RecvTimeoutError::Timeout) => break Wake::Sync,
                            Err(RecvTimeoutError::Disconnected) => break Wake::Quit,
                        }
                    };
                    if let Wake::Quit = wake {
                        return;
                    }
                    // several requests while we were busy: one sync is enough
                    while let Ok(m) = rx.try_recv() {
                        if let Some(Wake::Quit) = handle(m, &mut interval) {
                            return;
                        }
                    }
                }
            })
            .expect("cannot start the sync thread");
        Self {
            tx,
            thread: Some(thread),
        }
    }

    /// Ask for a sync soon (after a local change, or "Sync now").
    pub fn request(&self) {
        let _ = self.tx.send(Msg::Sync);
    }

    /// Use another client (a new token) from the next round on, and start that round. The same
    /// thread keeps going, so two syncs never run at once.
    pub fn set_api(&self, api: InfomaniakApi) {
        let _ = self.tx.send(Msg::SetApi(Box::new(api)));
    }

    /// The time between background syncs (from the preferences).
    pub fn set_interval(&self, interval: Duration) {
        let _ = self.tx.send(Msg::SetInterval(interval));
    }

    /// The UI shows `[first, last)`: when that is outside the main window, fetch those months too
    /// (now, and at every sync from then on).
    pub fn request_range(&self, first: NaiveDate, last: NaiveDate) {
        let (a, b) = main_window(Local::now().date_naive());
        if first < a || last > b {
            let _ = self.tx.send(Msg::Range(first, last));
        }
    }
}

impl Drop for SyncEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        // Do not wait for a slow request on quit: the thread ends after it.
        drop(self.thread.take());
    }
}

/// How often the address book is fetched again.
const CONTACTS_EVERY: i64 = 3600;

/// One full round: push, then pull. Returns notes for the status line.
pub fn run_once(store: &Store, api: &InfomaniakApi) -> Result<Vec<String>> {
    run_with(store, api, &[])
}

/// [`run_once`], also pulling the `extra` ranges (browsed outside the main window).
pub fn run_with(
    store: &Store,
    api: &InfomaniakApi,
    extra: &[(NaiveDate, NaiveDate)],
) -> Result<Vec<String>> {
    let mut notes = push(store, api)?;
    notes.extend(pull(store, api, extra)?);
    Ok(notes)
}

/// Network and auth errors abort the round (try again later); other API errors are stored on the row
/// and the next row is tried.
fn push(store: &Store, api: &InfomaniakApi) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    let read_only: HashSet<i64> = store
        .calendars()?
        .iter()
        .filter(|c| c.read_only)
        .map(|c| c.id)
        .collect();
    for row in store.dirty_events()? {
        if read_only.contains(&row.event.calendar_id) {
            store.mark_error(row.local_id, "This calendar is read-only")?;
            continue;
        }
        match push_one(store, api, &row) {
            Ok(note) => notes.extend(note),
            Err(e) => match e.downcast_ref::<ApiError>() {
                Some(ApiError::Network(_)) | Some(ApiError::Auth) => return Err(e),
                _ => store.mark_error(row.local_id, &format!("{e:#}"))?,
            },
        }
    }
    if let Some(alarms) = store.default_alarms_to_push()? {
        let list: Vec<_> = alarms.iter().map(|a| a.to_default_api()).collect();
        match api.set_default_reminders(&list) {
            Ok(()) => store.default_alarms_pushed(&alarms)?,
            Err(e @ (ApiError::Network(_) | ApiError::Auth)) => return Err(e.into()),
            // refused: the pull puts the server's back
            Err(e) => {
                log::warn!("default reminders refused: {e}");
                notes.push(format!("Default reminders not saved: {e}"));
                store.default_alarms_pushed(&alarms)?;
            }
        }
    }
    for row in store.dirty_tasks()? {
        if read_only.contains(&row.task.calendar_id) {
            store.mark_task_error(row.local_id, "This calendar is read-only")?;
            continue;
        }
        if let Err(e) = push_task(store, api, &row) {
            match e.downcast_ref::<ApiError>() {
                Some(ApiError::Network(_)) | Some(ApiError::Auth) => return Err(e),
                _ => store.mark_task_error(row.local_id, &format!("{e:#}"))?,
            }
        }
    }
    Ok(notes)
}

/// One row to push: the event itself when it changed, then its single-occurrence changes. A note
/// comes back when it was pushed with less than asked (no kMeet room).
fn push_one(store: &Store, api: &InfomaniakApi, row: &StoredEvent) -> Result<Option<String>> {
    let ev = &row.event;
    if row.deleted {
        let req = store.push_request(row.local_id)?;
        if let Some(id) = ev.server_id {
            api.delete_event(id, ev.calendar_id, req.notify && !ev.attendees.is_empty())?;
        }
        store.forget(row.local_id)?;
        return Ok(None);
    }
    let note = if row.dirty {
        push_event(store, api, row)?
    } else {
        None
    };
    push_occurrences(store, api, row.local_id)?;
    Ok(note)
}

/// The occurrence changes of a series ("only this one"), in order: a DELETE or a PUT with
/// `scope: "one"` and the occurrence's `recurrence_id` (see docs/infomaniak-api.md). The pull after
/// the push reads back what the server made of them.
fn push_occurrences(store: &Store, api: &InfomaniakApi, local_id: i64) -> Result<()> {
    let ops = store.occurrence_ops(local_id)?;
    if ops.is_empty() {
        return Ok(());
    }
    let Some(id) = store.event(local_id)?.and_then(|r| r.event.server_id) else {
        return Ok(()); // the series is not on the server yet: the next round
    };
    let fresh_raw = match api.event(id) {
        Ok(v) => v,
        // the series was deleted on the server: nothing left to change
        Err(ApiError::NotFound) => {
            for q in ops {
                store.occurrence_op_done(q.seq)?;
            }
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let series = Event::from_api(&fresh_raw)?;
    for q in ops {
        let notify = q.notify && !series.attendees.is_empty();
        match &q.op {
            OccurrenceOp::Delete { .. } => {
                api.delete_occurrence(id, series.calendar_id, &q.op.recurrence_id(), notify)?
            }
            OccurrenceOp::Change(m) => {
                let mut occ = series.clone();
                occ.when = m.when.clone();
                occ.title = m.title.clone();
                occ.location = m.location.clone();
                occ.description = m.description.clone();
                let mut body = occ.to_api(Some(&fresh_raw))?;
                body["scope"] = Value::from("one");
                body["recurrence_id"] = Value::from(q.op.recurrence_id());
                body["notifyAttendees"] = Value::Bool(notify);
                api.update_event(id, &body)?;
            }
        }
        store.occurrence_op_done(q.seq)?;
    }
    Ok(())
}

/// A changed (or new) event: PUT on the server's copy, merged; or POST (with a kMeet room if asked).
fn push_event(store: &Store, api: &InfomaniakApi, row: &StoredEvent) -> Result<Option<String>> {
    let ev = &row.event;
    let req = store.push_request(row.local_id)?;
    let notify = |body: &mut Value, ev: &Event| {
        body["notifyAttendees"] = Value::Bool(req.notify && !ev.attendees.is_empty());
    };
    let fresh = match ev.server_id {
        Some(id) => match api.event(id) {
            Ok(v) => Some(v),
            Err(ApiError::NotFound) => None, // deleted on the server while edited here: create it again
            Err(e) => return Err(e.into()),
        },
        None => None,
    };
    if let Some(fresh_raw) = fresh {
        let fresh_ev = Event::from_api(&fresh_raw)?;
        let mut merged = match row.server_raw.as_ref().map(Event::from_api).transpose()? {
            Some(base) => merge(ev, &base, &fresh_ev),
            None => ev.clone(),
        };
        // the series' GET does not have its changed occurrences: keep the ones the list gave
        merged.exceptions.moved = ev.exceptions.moved.clone();
        let mut body = merged.to_api(Some(&fresh_raw))?;
        notify(&mut body, &merged);
        api.update_event(fresh_ev.server_id.unwrap_or_default(), &body)?;
        store.mark_pushed(row.local_id, &merged, &body)?;
        return Ok(None);
    }

    let mut new = ev.clone();
    new.server_id = None;
    let mut note = None;
    // a new kMeet meeting: the room API makes the room and its event; the rest is a PUT on it
    if let (Some(opts), None, When::Timed { .. }) = (req.kmeet, &new.meet_url, &new.when) {
        let times = new.to_api(None)?;
        let field = |k: &str| times[k].as_str().unwrap_or_default().to_string();
        let title = if new.title.trim().is_empty() {
            "Meeting"
        } else {
            new.title.as_str()
        };
        match api.create_kmeet_room(
            new.calendar_id,
            title,
            (&field("start"), &field("end"), &field("timezone_start")),
            &opts,
        ) {
            Ok((url, event_id)) => {
                new.meet_url = Some(url);
                if let Some(id) = event_id {
                    new.server_id = Some(id);
                    store.room_created(row.local_id, &new)?;
                    let fresh = api.event(id).ok();
                    let mut body = new.to_api(fresh.as_ref())?;
                    notify(&mut body, &new);
                    api.update_event(id, &body)?;
                    store.mark_pushed(row.local_id, &new, &body)?;
                    return Ok(None);
                }
            }
            Err(ApiError::Network(m)) => return Err(ApiError::Network(m).into()),
            // a token without the kmeet scope is refused here (and only here)
            Err(e) => {
                log::warn!("kMeet room for event {} not made: {e}", row.local_id);
                note = Some(
                    "Infomaniak did not make a kMeet room (does the token have the kmeet scope?): \
                     a plain kMeet link was added instead"
                        .to_string(),
                );
            }
        }
    }
    if req.kmeet.is_some() && new.meet_url.is_none() {
        new.meet_url = Some(random_kmeet_url());
    }
    let mut body = new.to_api(None)?;
    notify(&mut body, &new);
    let id = api.create_event(&body)?;
    new.server_id = Some(id);
    let raw = api.event(id).unwrap_or(body);
    store.mark_pushed(row.local_id, &new, &raw)?;
    Ok(note)
}

/// The calendars that could not be read are returned by name.
fn pull(
    store: &Store,
    api: &InfomaniakApi,
    extra: &[(NaiveDate, NaiveDate)],
) -> Result<Vec<String>> {
    let cals: Vec<_> = api
        .calendars()?
        .iter()
        .filter_map(|v| crate::model::Calendar::from_api(v).ok())
        .collect();
    store.replace_calendars(&cals)?;

    let profile = api.profile().ok();
    if let Some(p) = &profile {
        let me = Profile {
            email: p["email"].as_str().unwrap_or_default().to_string(),
            name: p["display_name"].as_str().unwrap_or_default().to_string(),
        };
        if !me.email.is_empty() {
            store.set_meta("profile", &serde_json::to_string(&me)?)?;
        }
    }
    let tz = profile
        .as_ref()
        .and_then(|p| {
            p["preferences"]["timezone"]["name"]
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_else(local_timezone);
    pull_contacts(store, api)?;
    pull_default_alarms(store, api)?;
    log::debug!("profile time zone {tz}");
    let mut windows = vec![main_window(Local::now().date_naive())];
    windows.extend(extra.iter().copied());

    let mut unreadable = Vec::new();
    for cal in &cals {
        match pull_calendar(store, api, cal, &windows).and_then(|_| pull_tasks(store, api, cal)) {
            // Some read-only calendars cannot be listed at all (the suggested public-holiday one
            // answers HTTP 500 for any range): skip them, so the other calendars still sync.
            Err(e) if cal.read_only && !is_auth(&e) => {
                log::warn!(
                    "calendar {} ({}) could not be read: {e:#}",
                    cal.id,
                    cal.name
                );
                unreadable.push(cal.display_name());
            }
            r => r?,
        }
    }
    Ok(if unreadable.is_empty() {
        vec![]
    } else {
        vec![format!(
            "Infomaniak could not give the events of {} (tried again at the next sync)",
            unreadable.join(", ")
        )]
    })
}

/// Every task of `cal` (the task list has no date range), and the ones gone from the server.
fn pull_tasks(store: &Store, api: &InfomaniakApi, cal: &crate::model::Calendar) -> Result<()> {
    let mut seen = HashSet::new();
    for raw in api.tasks(cal.id)? {
        match Task::from_api(&raw) {
            Ok(t) => {
                seen.extend(t.server_id);
                store.apply_server_task(&t, &raw)?;
            }
            Err(e) => log::warn!("skipping a task: {e:#}"),
        }
    }
    for row in store.synced_tasks(cal.id)? {
        if !row.dirty && row.task.server_id.is_some_and(|id| !seen.contains(&id)) {
            store.forget_task(row.local_id)?;
        }
    }
    Ok(())
}

/// The tasks changed here: DELETE, POST, or PUT on the server's copy (merged, see `task::merge`).
fn push_task(store: &Store, api: &InfomaniakApi, row: &StoredTask) -> Result<()> {
    let t = &row.task;
    if row.deleted {
        if let Some(id) = t.server_id {
            api.delete_event(id, t.calendar_id, false)?;
        }
        return store.forget_task(row.local_id);
    }
    let fresh = match t.server_id {
        Some(id) => match api.event(id) {
            Ok(v) => Some(v),
            Err(ApiError::NotFound) => None, // deleted on the server meanwhile: made again
            Err(e) => return Err(e.into()),
        },
        None => None,
    };
    match fresh {
        Some(fresh_raw) => {
            let fresh_t = Task::from_api(&fresh_raw)?;
            let merged = match row.server_raw.as_ref().map(Task::from_api).transpose()? {
                Some(base) => task::merge(t, &base, &fresh_t),
                None => t.clone(),
            };
            let id = fresh_t.server_id.unwrap_or_default();
            api.update_event(id, &merged.to_api(Some(&fresh_raw)))?;
            let raw = api.event(id).unwrap_or(fresh_raw);
            store.mark_task_pushed(row.local_id, &merged, &raw)?;
        }
        None => {
            let mut new = t.clone();
            new.server_id = None;
            let id = api.create_event(&new.to_api(None))?;
            new.server_id = Some(id);
            let raw = api.event(id).unwrap_or(Value::Null);
            store.mark_task_pushed(row.local_id, &new, &raw)?;
        }
    }
    Ok(())
}

/// The account's default reminders, for new events. Only a network problem stops the round.
fn pull_default_alarms(store: &Store, api: &InfomaniakApi) -> Result<()> {
    match api.default_reminders() {
        Ok(list) => {
            let alarms: Vec<crate::model::Alarm> =
                list.iter().map(crate::model::Alarm::from_api).collect();
            if store.default_alarms()? != alarms {
                store.set_default_alarms(&alarms)?;
            }
        }
        Err(ApiError::Network(m)) => return Err(ApiError::Network(m).into()),
        Err(e) => log::warn!("default reminders not fetched: {e}"),
    }
    Ok(())
}

/// The address book, at most once an hour. Only a network problem stops the round.
fn pull_contacts(store: &Store, api: &InfomaniakApi) -> Result<()> {
    let now = Local::now().timestamp();
    let last: i64 = store
        .meta("contacts_at")?
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    if now - last < CONTACTS_EVERY {
        return Ok(());
    }
    // the list's last ETag: unchanged since, the server answers 304 (only while the copy here is
    // there to keep)
    let etag = store
        .meta("contacts_etag")?
        .filter(|e| !e.is_empty() && !store.contacts().is_ok_and(|c| c.is_empty()));
    match api.contacts(etag.as_deref()) {
        Ok(Contacts::Unchanged) => {}
        Ok(Contacts::List { items, etag }) => {
            let contacts: Vec<Contact> = items.iter().filter_map(Contact::from_api).collect();
            store.replace_contacts(&contacts)?;
            store.set_meta("contacts_etag", etag.as_deref().unwrap_or(""))?;
        }
        Err(ApiError::Network(m)) => return Err(ApiError::Network(m).into()),
        Err(e) => log::warn!("contacts not fetched: {e}"),
    }
    store.set_meta("contacts_at", &now.to_string())
}

fn is_auth(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<ApiError>(), Some(ApiError::Auth))
}

/// What the list said about one event: its first item, and the occurrences changed elsewhere
/// (`specific_oc`; a series' GET does not have them).
struct Listed {
    item: Value,
    changed: Vec<Value>,
}

/// One calendar's events in the `windows` (each `[first, last)`), and the ones gone from the server.
fn pull_calendar(
    store: &Store,
    api: &InfomaniakApi,
    cal: &crate::model::Calendar,
    windows: &[(NaiveDate, NaiveDate)],
) -> Result<()> {
    let mut listed: Vec<(i64, Listed)> = Vec::new();
    let mut index: HashMap<i64, usize> = HashMap::new();
    for &(first, last) in windows {
        list_window(api, cal, first, last, &mut listed, &mut index)?;
    }
    for (id, l) in &listed {
        pull_one(store, api, *id, l)?;
    }
    let inside = |d: NaiveDate| windows.iter().any(|&(a, b)| d >= a && d < b);
    // gone from the server: clean rows inside a window that the server no longer lists
    for row in store.synced_events(cal.id)? {
        let sid = row.event.server_id.unwrap_or_default();
        if row.dirty || index.contains_key(&sid) {
            continue;
        }
        if !row.event.is_recurring() {
            if inside(start_date(&row.event)) {
                store.forget(row.local_id)?;
            }
            continue;
        }
        // A series can start long before the window. Unlisted while it still has occurrences in
        // the window: deleted, or changed elsewhere (e.g. ended earlier). Ask to tell which.
        let (first, last) = windows[0];
        if recur::occurrences(&row.event, first, last, &Local).is_empty() {
            continue;
        }
        match api.event(sid) {
            Err(ApiError::NotFound) => store.forget(row.local_id)?,
            Ok(full) => match Event::from_api(&full) {
                Ok(mut ev) => {
                    ev.exceptions.moved = row.event.exceptions.moved.clone();
                    store.apply_server(&ev, &full)?
                }
                Err(e) => log::warn!("skipping event {sid}: {e:#}"),
            },
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// The changed occurrences of `series` among the list's items, one per occurrence.
fn moved_of(changed: &[Value], series: &When) -> Vec<Moved> {
    let mut out: Vec<Moved> = Vec::new();
    for m in changed
        .iter()
        .filter_map(|i| model::moved_occurrence(i, series))
    {
        if !out.iter().any(|o| o.original == m.original) {
            out.push(m);
        }
    }
    out.sort_by_key(|m| m.original);
    out
}

/// One listed event: fetched (the list has no attendees and gives occurrences, not the series)
/// unless it is unchanged since the last sync.
fn pull_one(store: &Store, api: &InfomaniakApi, id: i64, l: &Listed) -> Result<()> {
    let known = store.by_server_id(id)?;
    let unchanged = known.as_ref().is_some_and(|k| {
        k.server_raw.as_ref().is_some_and(|raw| {
            !l.item["updated_at"].is_null() && raw["updated_at"] == l.item["updated_at"]
        }) && moved_of(&l.changed, &k.event.when) == k.event.exceptions.moved
    });
    if unchanged {
        return Ok(());
    }
    let full = match api.event(id) {
        Ok(v) => v,
        Err(ApiError::NotFound) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    match Event::from_api(&full) {
        Ok(mut ev) => {
            ev.exceptions.moved = moved_of(&l.changed, &ev.when);
            store.apply_server(&ev, &full)?
        }
        Err(e) => log::warn!("skipping event {id}: {e:#}"),
    }
    Ok(())
}

/// The events listed in `[first, last)`, fetched in chunks, added to `listed` (a series once).
fn list_window(
    api: &InfomaniakApi,
    cal: &crate::model::Calendar,
    first: NaiveDate,
    last: NaiveDate,
    listed: &mut Vec<(i64, Listed)>,
    index: &mut HashMap<i64, usize>,
) -> Result<()> {
    let mut from = first;
    while from < last {
        let to = (from + chrono::Duration::days(CHUNK_DAYS)).min(last);
        let fmt = |d: NaiveDate| format!("{} 00:00:00", d.format("%Y-%m-%d"));
        for item in api.events(cal.id, &fmt(from), &fmt(to))? {
            let Some(id) = item["id"].as_i64() else {
                continue;
            };
            // tasks due in the window are listed too: they come from the task list (pull_tasks)
            if item["type"].as_str() == Some(task::TODO) {
                continue;
            }
            // recurring events come once per occurrence with the same id
            let i = *index.entry(id).or_insert_with(|| {
                listed.push((
                    id,
                    Listed {
                        item: item.clone(),
                        changed: Vec::new(),
                    },
                ));
                listed.len() - 1
            });
            if item["specific_oc"].as_bool() == Some(true) {
                listed[i].1.changed.push(item);
            }
        }
        from = to;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn ev(title: &str, location: &str) -> Event {
        Event {
            server_id: Some(1),
            calendar_id: 101,
            title: title.into(),
            description: String::new(),
            location: location.into(),
            when: When::Timed {
                start: Utc.with_ymd_and_hms(2026, 12, 3, 15, 0, 0).unwrap(),
                end: Utc.with_ymd_and_hms(2026, 12, 3, 16, 0, 0).unwrap(),
                tz: "Europe/Copenhagen".into(),
            },
            rrule: None,
            meet_url: None,
            attendees: vec![],
            alarms: vec![],
            color: None,
            exceptions: Default::default(),
        }
    }

    #[test]
    fn merge_keeps_both_sides_changes() {
        let base = ev("Dentist", "Room 1");
        let local = ev("Dentist (moved)", "Room 1");
        let fresh = ev("Dentist", "Room 2");
        let m = merge(&local, &base, &fresh);
        assert_eq!(m.title, "Dentist (moved)");
        assert_eq!(m.location, "Room 2");
    }

    #[test]
    fn browsed_ranges_are_whole_months_outside_the_main_window() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        let today = d(2026, 12, 6);
        let mut extra = vec![];
        // inside the main window: nothing to add
        assert!(!add_range(
            &mut extra,
            today,
            d(2026, 12, 7),
            d(2026, 12, 14)
        ));
        // two years ahead: that month
        assert!(add_range(
            &mut extra,
            today,
            d(2028, 12, 4),
            d(2028, 12, 11)
        ));
        assert_eq!(extra, [(d(2028, 12, 1), d(2029, 1, 1))]);
        // a week inside it: already there
        assert!(!add_range(
            &mut extra,
            today,
            d(2028, 12, 18),
            d(2028, 12, 25)
        ));
        // a month view across two months
        assert!(add_range(&mut extra, today, d(2023, 1, 30), d(2023, 3, 13)));
        assert_eq!(extra[1], (d(2023, 1, 1), d(2023, 4, 1)));
    }

    #[test]
    fn merge_local_wins_on_conflict() {
        let base = ev("A", "");
        let m = merge(&ev("Local", ""), &base, &ev("Server", ""));
        assert_eq!(m.title, "Local");
    }
}
