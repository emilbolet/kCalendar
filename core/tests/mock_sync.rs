//! End-to-end sync against tools/mock_server.py (the fake Infomaniak API). Never the real API.
//! Skipped (with a message) when python3 or python3-dateutil is missing.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use calendula_core::api::InfomaniakApi;
use calendula_core::model::{Event, When};
use calendula_core::store::Store;
use calendula_core::sync::run_once;
use chrono::{Duration, Utc};

struct Mock {
    child: Child,
    url: String,
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_mock() -> Option<Mock> {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/mock_server.py");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut child = Command::new(python)
        .args([script, "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut line = String::new();
    BufReader::new(child.stdout.take()?)
        .read_line(&mut line)
        .ok()?;
    let url = line.trim().to_string();
    if !url.starts_with("http") {
        let _ = child.kill();
        return None;
    }
    Some(Mock { child, url })
}

#[test]
fn pull_then_push_create_update_delete() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();

    // pull: calendars and the demo week
    // the suggested holiday calendar answers 500 like the real one: skipped, the others sync
    assert_eq!(run_once(&store, &api).unwrap(), ["Public holidays (CH)"]);
    assert_eq!(store.calendars().unwrap().len(), 3);
    let events = store.events().unwrap();
    assert!(
        events.iter().any(|e| e.event.title == "Dentist"),
        "demo events pulled"
    );
    let review = events
        .iter()
        .find(|e| e.event.title == "Project review")
        .unwrap();
    assert_eq!(
        review.event.attendees.len(),
        3,
        "attendees come from GET /event/{{id}}"
    );
    let standup = events
        .iter()
        .filter(|e| e.event.title == "Team stand-up")
        .count();
    assert_eq!(standup, 1, "a recurring series is one row");

    // push: create
    let start = Utc::now() + Duration::days(1);
    let ev = Event {
        server_id: None,
        calendar_id: 101,
        title: "Made locally".into(),
        description: String::new(),
        location: String::new(),
        when: When::Timed {
            start,
            end: start + Duration::hours(1),
            tz: "Europe/Copenhagen".into(),
        },
        rrule: None,
        meet_url: None,
        attendees: vec![],
        reminder_minutes: Some(5),
    };
    let id = store.save_local(None, &ev).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.event(id).unwrap().unwrap();
    assert!(!row.dirty, "{:?}", row.error);
    let sid = row.event.server_id.expect("got a server id");

    // push: update, local-only field kept
    let mut changed = row.event.clone();
    changed.title = "Renamed".into();
    store.save_local(Some(id), &changed).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert_eq!(row.event.title, "Renamed");
    assert_eq!(row.event.reminder_minutes, Some(5));
    assert!(!row.dirty);

    // push: delete
    store.delete_local(row.local_id).unwrap();
    run_once(&store, &api).unwrap();
    assert!(store.by_server_id(sid).unwrap().is_none());
}

/// A series that began long before the sync window still has occurrences in it. When it is deleted on
/// the server (say in the web app), the next pull must drop it here too.
#[test]
fn old_series_deleted_on_server_goes_away() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();

    let start = Utc::now() - Duration::days(365);
    let series = Event {
        server_id: None,
        calendar_id: 101,
        title: "Old weekly".into(),
        description: String::new(),
        location: String::new(),
        when: When::Timed {
            start,
            end: start + Duration::hours(1),
            tz: "Europe/Copenhagen".into(),
        },
        rrule: Some("FREQ=WEEKLY".into()),
        meet_url: None,
        attendees: vec![],
        reminder_minutes: None,
    };
    let sid = api.create_event(&series.to_api(None).unwrap()).unwrap();
    run_once(&store, &api).unwrap();
    assert!(
        store.by_server_id(sid).unwrap().is_some(),
        "pulled through its occurrences in the window"
    );

    api.delete_event(sid, 101, false).unwrap();
    run_once(&store, &api).unwrap();
    assert!(
        store.by_server_id(sid).unwrap().is_none(),
        "deleted on the server, so gone here"
    );
}

/// The account dialog's check: a good token, a refused one, and no server at all.
#[test]
fn account_check() {
    use calendula_core::api::check_account;
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    assert_eq!(
        check_account(&InfomaniakApi::new(&mock.url, "test-token")).unwrap(),
        "Connected as me@example.com: 3 calendars found."
    );
    let refused = check_account(&InfomaniakApi::new(&mock.url, "wrong")).unwrap_err();
    assert!(refused.contains("refused"), "{refused}");
    let offline = check_account(&InfomaniakApi::new("http://127.0.0.1:9", "x")).unwrap_err();
    assert!(offline.contains("online"), "{offline}");
}
