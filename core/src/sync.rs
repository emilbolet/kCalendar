//! The sync engine: a background thread that pushes local changes, pulls a window of events, notices
//! server-side deletions and merges concurrent edits field by field. It reports through a callback; the
//! app turns that into a UI update on the UI thread (never touch the UI from here).

use std::collections::HashSet;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Local, NaiveDate};
use serde_json::Value;

use crate::api::{ApiError, InfomaniakApi};
use crate::model::{local_timezone, random_kmeet_url, Contact, Event, Profile, When};
use crate::recur;
use crate::store::{Store, StoredEvent};

/// The API refuses long ranges (31 days worked, 92 did not), so the window is fetched in chunks.
pub const CHUNK_DAYS: i64 = 28;
pub const PAST_DAYS: i64 = 56;
pub const FUTURE_DAYS: i64 = 365;
/// Background sync interval when nothing asks for one.
pub const INTERVAL: Duration = Duration::from_secs(5 * 60);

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
/// fresh value is taken. Local-only fields always come from `local`.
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
        attendees
    );
    out.reminder_minutes = local.reminder_minutes;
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
                loop {
                    on_status(SyncStatus::Syncing);
                    on_status(match run_once(&store, &api) {
                        Ok(notes) => SyncStatus::Synced(Local::now(), notes),
                        Err(e) => match e.downcast_ref::<ApiError>() {
                            Some(ApiError::Network(m)) => SyncStatus::Offline(m.clone()),
                            Some(ApiError::Auth) => SyncStatus::AuthFailed,
                            _ => {
                                log::warn!("sync failed: {e:#}");
                                SyncStatus::Error(format!("{e:#}"))
                            }
                        },
                    });
                    let first = match rx.recv_timeout(INTERVAL) {
                        Ok(m) => m,
                        Err(RecvTimeoutError::Timeout) => Msg::Sync,
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    // several requests while we were busy: one sync is enough
                    for m in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok()))
                    {
                        match m {
                            Msg::Quit => return,
                            Msg::SetApi(new) => api = *new,
                            Msg::Sync => {}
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
    let mut notes = push(store, api)?;
    notes.extend(pull(store, api)?);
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
    Ok(notes)
}

/// One dirty row. A note comes back when it was pushed with less than asked (no kMeet room).
fn push_one(store: &Store, api: &InfomaniakApi, row: &StoredEvent) -> Result<Option<String>> {
    let ev = &row.event;
    let req = store.push_request(row.local_id)?;
    if row.deleted {
        if let Some(id) = ev.server_id {
            api.delete_event(id, ev.calendar_id, req.notify && !ev.attendees.is_empty())?;
        }
        store.forget(row.local_id)?;
        return Ok(None);
    }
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
        let merged = match row.server_raw.as_ref().map(Event::from_api).transpose()? {
            Some(base) => merge(ev, &base, &fresh_ev),
            None => ev.clone(),
        };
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
fn pull(store: &Store, api: &InfomaniakApi) -> Result<Vec<String>> {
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
    log::debug!("profile time zone {tz}");
    let today = Local::now().date_naive();
    let first = today - chrono::Duration::days(PAST_DAYS);
    let last = today + chrono::Duration::days(FUTURE_DAYS);

    let mut unreadable = Vec::new();
    for cal in &cals {
        match pull_calendar(store, api, cal, first, last) {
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
    match api.contacts() {
        Ok(list) => {
            let contacts: Vec<Contact> = list.iter().filter_map(Contact::from_api).collect();
            store.replace_contacts(&contacts)?;
        }
        Err(ApiError::Network(m)) => return Err(ApiError::Network(m).into()),
        Err(e) => log::warn!("contacts not fetched: {e}"),
    }
    store.set_meta("contacts_at", &now.to_string())
}

fn is_auth(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<ApiError>(), Some(ApiError::Auth))
}

/// One calendar's events in `[first, last)`, and the ones gone from the server.
fn pull_calendar(
    store: &Store,
    api: &InfomaniakApi,
    cal: &crate::model::Calendar,
    first: NaiveDate,
    last: NaiveDate,
) -> Result<()> {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut from = first;
    while from < last {
        let to = (from + chrono::Duration::days(CHUNK_DAYS)).min(last);
        let fmt = |d: NaiveDate| format!("{} 00:00:00", d.format("%Y-%m-%d"));
        for item in api.events(cal.id, &fmt(from), &fmt(to))? {
            let Some(id) = item["id"].as_i64() else {
                continue;
            };
            // recurring events come once per occurrence with the same id
            if !seen.insert(id) {
                continue;
            }
            let known = store.by_server_id(id)?;
            let unchanged = known
                .as_ref()
                .and_then(|k| k.server_raw.as_ref())
                .is_some_and(|raw| {
                    !item["updated_at"].is_null() && raw["updated_at"] == item["updated_at"]
                });
            if unchanged {
                continue;
            }
            // the list has no attendees and gives occurrences, not the series: fetch the event
            let full = match api.event(id) {
                Ok(v) => v,
                Err(ApiError::NotFound) => continue,
                Err(e) => return Err(e.into()),
            };
            match Event::from_api(&full) {
                Ok(ev) => store.apply_server(&ev, &full)?,
                Err(e) => log::warn!("skipping event {id}: {e:#}"),
            }
        }
        from = to;
    }
    // gone from the server: clean rows inside the window that the server no longer lists
    for row in store.synced_events(cal.id)? {
        let sid = row.event.server_id.unwrap_or_default();
        if row.dirty || seen.contains(&sid) {
            continue;
        }
        if !row.event.is_recurring() {
            let d = start_date(&row.event);
            if d >= first && d < last {
                store.forget(row.local_id)?;
            }
            continue;
        }
        // A series can start long before the window. Unlisted while it still has occurrences in
        // the window: deleted, or changed elsewhere (e.g. ended earlier). Ask to tell which.
        if recur::occurrences(&row.event, first, last, &Local).is_empty() {
            continue;
        }
        match api.event(sid) {
            Err(ApiError::NotFound) => store.forget(row.local_id)?,
            Ok(full) => match Event::from_api(&full) {
                Ok(ev) => store.apply_server(&ev, &full)?,
                Err(e) => log::warn!("skipping event {sid}: {e:#}"),
            },
            Err(e) => return Err(e.into()),
        }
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
            reminder_minutes: None,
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
    fn merge_local_wins_on_conflict() {
        let base = ev("A", "");
        let m = merge(&ev("Local", ""), &base, &ev("Server", ""));
        assert_eq!(m.title, "Local");
    }
}
