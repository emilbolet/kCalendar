//! End-to-end sync against tools/mock_server.py (the fake Infomaniak API). Never the real API.
//! Skipped (with a message) when python3 or python3-dateutil is missing.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use chrono::{Duration, Utc};
use kcalendar_core::api::InfomaniakApi;
use kcalendar_core::model::{build_attendees, Alarm, AlarmKind, Event, KmeetOptions, When};
use kcalendar_core::store::{PushRequest, Store};
use kcalendar_core::sync::{run_once, run_with};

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
    let notes = run_once(&store, &api).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("Public holidays (CH)"), "{notes:?}");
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
        alarms: vec![Alarm::display(5)],
        color: None,
        exceptions: Default::default(),
    };
    let id = store.save_local(None, &ev).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.event(id).unwrap().unwrap();
    assert!(!row.dirty, "{:?}", row.error);
    let sid = row.event.server_id.expect("got a server id");

    // push: update, the reminder kept
    let mut changed = row.event.clone();
    changed.title = "Renamed".into();
    store.save_local(Some(id), &changed).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert_eq!(row.event.title, "Renamed");
    assert_eq!(row.event.alarms, vec![Alarm::display(5)]);
    assert!(!row.dirty);

    // push: delete
    store.delete_local(row.local_id).unwrap();
    run_once(&store, &api).unwrap();
    assert!(store.by_server_id(sid).unwrap().is_none());
}

/// Reminders are kSuite's `alarms`: read, sent back in the write shape (the read shape is refused:
/// before 0.6 every change to an event with a reminder failed), and never lost by a PUT.
#[test]
fn reminders_sync_both_ways() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    assert_eq!(
        store.default_alarms().unwrap(),
        vec![Alarm::display(10)],
        "the account's default reminders"
    );
    let dentist = store
        .events()
        .unwrap()
        .into_iter()
        .find(|e| e.event.title == "Dentist")
        .unwrap();
    let email = Alarm {
        minutes: 1440,
        kind: AlarmKind::Email,
        snooze: Some("HOURLY".into()),
        extra: None,
    };
    assert_eq!(
        dentist.event.alarms,
        vec![Alarm::display(60), email.clone()]
    );

    // a change elsewhere on the event keeps the reminders
    let sid = dentist.event.server_id.unwrap();
    let mut ev = dentist.event.clone();
    ev.title = "Dentist (moved)".into();
    store.save_local(Some(dentist.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert!(row.error.is_none(), "{:?}", row.error);
    assert!(!row.dirty);
    let server = api.event(sid).unwrap();
    assert_eq!(server["title"], "Dentist (moved)");
    assert_eq!(server["alarms"].as_array().unwrap().len(), 2);

    // changed here: on the server
    let mut ev = row.event.clone();
    ev.alarms = vec![Alarm::display(0), email];
    store.save_local(Some(row.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    let server = api.event(sid).unwrap();
    assert_eq!(server["alarms"][0]["minutesBefore"], 0);
    assert_eq!(server["alarms"][1]["snooze"], "HOURLY");

    // changed on the server (the web app): here
    let mut body = Event::from_api(&server)
        .unwrap()
        .to_api(Some(&server))
        .unwrap();
    body["alarms"] = serde_json::json!([{"uuid": "", "number": 2, "unit": "hour", "type": "DISPLAY",
                                         "type_extra": null, "snooze": null}]);
    api.update_event(sid, &body).unwrap();
    // and the account's defaults
    ureq::put(&format!("{}/_mock/default_reminders", mock.url))
        .set("Authorization", "Bearer test-token")
        .send_json(serde_json::json!([]))
        .unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert_eq!(row.event.alarms, vec![Alarm::display(120)]);
    assert!(store.default_alarms().unwrap().is_empty());

    // all removed here: none there
    let mut ev = row.event.clone();
    ev.alarms.clear();
    store.save_local(Some(row.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    assert_eq!(api.event(sid).unwrap()["alarms"], serde_json::json!([]));
}

/// An event's own colour: read, changed and cleared here, changed on the server, kept through
/// other changes (a PUT without `color` clears it), and on a new event.
#[test]
fn event_colour_syncs_both_ways() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    let find = |title: &str| {
        store
            .events()
            .unwrap()
            .into_iter()
            .find(|e| e.event.title == title)
            .unwrap()
    };
    let dinner = find("Dinner with Sofie");
    assert_eq!(dinner.event.color.as_deref(), Some("#23a662"));
    assert_eq!(find("Dentist").event.color, None, "the calendar's");

    // another change keeps it
    let sid = dinner.event.server_id.unwrap();
    let mut ev = dinner.event.clone();
    ev.title = "Dinner with Sofie and Bo".into();
    store.save_local(Some(dinner.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert!(row.error.is_none(), "{:?}", row.error);
    assert_eq!(api.event(sid).unwrap()["color"], "#23a662");

    // changed here (in any case: the server takes lowercase only)
    let mut ev = row.event.clone();
    ev.color = Some("#F97207".into());
    store.save_local(Some(row.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert!(row.error.is_none(), "{:?}", row.error);
    assert_eq!(api.event(sid).unwrap()["color"], "#f97207");

    // changed on the server while the title changes here: both kept
    let server = api.event(sid).unwrap();
    let mut body = Event::from_api(&server)
        .unwrap()
        .to_api(Some(&server))
        .unwrap();
    body["color"] = serde_json::json!("#9346ff");
    api.update_event(sid, &body).unwrap();
    let mut ev = row.event.clone();
    ev.title = "Dinner".into();
    store.save_local(Some(row.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(sid).unwrap().unwrap();
    assert_eq!(row.event.color.as_deref(), Some("#9346ff"));
    let server = api.event(sid).unwrap();
    assert_eq!(
        (&server["title"], &server["color"]),
        (&"Dinner".into(), &"#9346ff".into())
    );

    // cleared here: the calendar's again
    let mut ev = row.event.clone();
    ev.color = None;
    store.save_local(Some(row.local_id), &ev).unwrap();
    run_once(&store, &api).unwrap();
    assert!(api.event(sid).unwrap()["color"].is_null());
    assert_eq!(store.by_server_id(sid).unwrap().unwrap().event.color, None);

    // a new event with its own colour
    let mut new = meeting("Coloured");
    new.attendees.clear();
    new.color = Some("#0c93eb".into());
    let local = store.save_local(None, &new).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.event(local).unwrap().unwrap();
    assert!(row.error.is_none(), "{:?}", row.error);
    assert_eq!(
        api.event(row.event.server_id.unwrap()).unwrap()["color"],
        "#0c93eb"
    );
}

/// The account's default reminders, changed here: saved to kSuite (read shape), kept here until then.
#[test]
fn default_reminders_are_saved() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    assert_eq!(store.default_alarms().unwrap(), vec![Alarm::display(10)]);

    let email = Alarm {
        kind: AlarmKind::Email,
        ..Alarm::display(1440)
    };
    let mine = vec![Alarm::display(60), email];
    store.save_default_alarms(&mine).unwrap();
    // a server copy read before the push does not undo the change
    store.set_default_alarms(&[]).unwrap();
    assert_eq!(store.default_alarms().unwrap(), mine);

    run_once(&store, &api).unwrap();
    let there = api.default_reminders().unwrap();
    assert_eq!(there[0]["minutesBefore"], 60);
    assert_eq!(there[1]["type"], "EMAIL");
    assert!(store.default_alarms_to_push().unwrap().is_none());
    assert_eq!(store.default_alarms().unwrap(), mine);

    // none at all
    store.save_default_alarms(&[]).unwrap();
    run_once(&store, &api).unwrap();
    assert!(api.default_reminders().unwrap().is_empty());
    assert!(store.default_alarms().unwrap().is_empty());
}

/// The address book is pulled with the last ETag: unchanged, the server answers 304 and the copy here
/// stays; changed, it comes whole again.
#[test]
fn contacts_pulled_again_only_when_changed() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    let answers = || -> (u64, u64) {
        let v: serde_json::Value = ureq::get(&format!("{}/_mock/contacts_answers", mock.url))
            .set("Authorization", "Bearer test-token")
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        let n = |k: &str| v["data"][k].as_u64().unwrap();
        (n("full"), n("not_modified"))
    };
    // the hourly pull, due again
    let next_hour = || store.set_meta("contacts_at", "0").unwrap();

    run_once(&store, &api).unwrap();
    assert_eq!(answers(), (1, 0));
    assert_eq!(store.contacts().unwrap().len(), 2);

    next_hour();
    run_once(&store, &api).unwrap();
    assert_eq!(answers(), (1, 1), "unchanged: 304");
    assert_eq!(store.contacts().unwrap().len(), 2, "the copy here stays");

    ureq::put(&format!("{}/_mock/contacts", mock.url))
        .set("Authorization", "Bearer test-token")
        .send_json(serde_json::json!([
            {"id": 7, "name": "Anna Jensen", "emails": ["anna@example.com"]},
            {"id": 9, "name": "Cai Holm", "emails": ["cai@example.com"]},
        ]))
        .unwrap();
    next_hour();
    run_once(&store, &api).unwrap();
    assert_eq!(answers(), (2, 1), "changed: the whole list");
    let names: Vec<String> = store
        .contacts()
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["Anna Jensen", "Cai Holm"]);

    // a copy here that went missing is not kept empty by a 304
    store.replace_contacts(&[]).unwrap();
    next_hour();
    run_once(&store, &api).unwrap();
    assert_eq!(answers(), (3, 1));
    assert_eq!(store.contacts().unwrap().len(), 2);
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
        alarms: vec![],
        color: None,
        exceptions: Default::default(),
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
    use kcalendar_core::api::check_account;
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

fn meeting(title: &str) -> Event {
    let start = Utc::now() + Duration::days(2);
    Event {
        server_id: None,
        calendar_id: 101,
        title: title.into(),
        description: "Agenda".into(),
        location: String::new(),
        when: When::Timed {
            start,
            end: start + Duration::hours(1),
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

/// A new meeting with a kMeet room and an invited contact: the room API makes the room and the
/// event, a PUT adds the rest and asks Infomaniak to send the invitations.
#[test]
fn kmeet_meeting_with_invitations() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    let me = store.profile().unwrap().expect("profile kept");
    assert_eq!(me.email, "me@example.com");
    let contacts = store.contacts().unwrap();
    assert_eq!(contacts.len(), 2, "address book pulled");

    let mut ev = meeting("Kickoff");
    ev.attendees = build_attendees(&["anna@example.com".into()], &[], &contacts, Some(&me));
    let opts = KmeetOptions {
        lobby: true,
        ..Default::default()
    };
    let id = store
        .save_local_with(
            None,
            &ev,
            &PushRequest {
                notify: true,
                kmeet: Some(opts),
            },
        )
        .unwrap();
    let notes = run_once(&store, &api).unwrap();
    assert!(!notes.iter().any(|n| n.contains("kMeet")), "{notes:?}");
    let row = store.event(id).unwrap().unwrap();
    assert!(!row.dirty, "{:?}", row.error);
    let url = row.event.meet_url.clone().unwrap();
    assert!(
        url.starts_with("https://kmeet.infomaniak.com/room-"),
        "{url}"
    );
    let raw = api.event(row.event.server_id.unwrap()).unwrap();
    assert_eq!(raw["options"]["lobby_enabled"], true, "room options sent");
    assert_eq!(raw["notifyAttendees"], true);
    assert_eq!(raw["description"], "Agenda", "the PUT added the rest");
    let people: Vec<(&str, bool)> = raw["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["address"].as_str().unwrap(),
                a["organizer"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        people,
        [("anna@example.com", false), ("me@example.com", true)]
    );
    // one event, not a second one from a create
    let same_title = store
        .events()
        .unwrap()
        .iter()
        .filter(|e| e.event.title == "Kickoff")
        .count();
    assert_eq!(same_title, 1);
}

/// Without the kmeet scope the room API is refused: the event still goes up, with a plain link.
#[test]
fn kmeet_refused_falls_back_to_a_plain_link() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token-no-kmeet");
    let store = Store::open_in_memory().unwrap();
    let id = store
        .save_local_with(
            None,
            &meeting("No scope"),
            &PushRequest {
                notify: false,
                kmeet: Some(KmeetOptions::default()),
            },
        )
        .unwrap();
    let notes = run_once(&store, &api).unwrap();
    assert!(notes.iter().any(|n| n.contains("kmeet scope")), "{notes:?}");
    let row = store.event(id).unwrap().unwrap();
    assert!(!row.dirty, "{:?}", row.error);
    let url = row.event.meet_url.unwrap();
    assert!(
        url.starts_with("https://kmeet.infomaniak.com/cal-"),
        "{url}"
    );
    let raw = api.event(row.event.server_id.unwrap()).unwrap();
    assert_eq!(raw["meet_room_url"], url.as_str());
    assert_eq!(raw["notifyAttendees"], false);
}

/// Deleting a meeting: the participants hear about it only when the user said so.
#[test]
fn delete_tells_participants_only_when_asked() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    let me = store.profile().unwrap();
    let mut ids = vec![];
    for title in ["Told", "Not told"] {
        let mut ev = meeting(title);
        ev.attendees = build_attendees(&["anna@example.com".into()], &[], &[], me.as_ref());
        ids.push(store.save_local(None, &ev).unwrap());
    }
    run_once(&store, &api).unwrap();
    let sids: Vec<i64> = ids
        .iter()
        .map(|id| store.event(*id).unwrap().unwrap().event.server_id.unwrap())
        .collect();
    store.delete_local_with(ids[0], true).unwrap();
    store.delete_local_with(ids[1], false).unwrap();
    run_once(&store, &api).unwrap();
    let deleted = |sid: i64| {
        let r: serde_json::Value = ureq::get(&format!("{}/_mock/deleted/{sid}", mock.url))
            .set("Authorization", "Bearer test-token")
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        r["data"]["notifyAttendees"].clone()
    };
    assert_eq!(deleted(sids[0]), true);
    assert_eq!(deleted(sids[1]), false);
}

/// Events far outside the main window come when their months are browsed to, and go when deleted
/// on the server while those months are synced.
#[test]
fn browsed_months_outside_the_window_are_synced() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let maker = Store::open_in_memory().unwrap();
    run_once(&maker, &api).unwrap();
    let start = Utc::now() + Duration::days(3 * 365);
    let far = Event {
        server_id: None,
        calendar_id: 101,
        title: "Far away".into(),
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
        alarms: vec![],
        color: None,
        exceptions: Default::default(),
    };
    let id = maker.save_local(None, &far).unwrap();
    run_once(&maker, &api).unwrap();
    assert!(!maker.event(id).unwrap().unwrap().dirty);

    let store = Store::open_in_memory().unwrap();
    let has = |s: &Store| {
        s.events()
            .unwrap()
            .iter()
            .any(|e| e.event.title == "Far away")
    };
    run_once(&store, &api).unwrap();
    assert!(!has(&store), "outside the main window");
    let day = start.date_naive();
    let shown = [(day - Duration::days(3), day + Duration::days(4))];
    run_with(&store, &api, &shown).unwrap();
    assert!(has(&store), "fetched once browsed to");

    maker.delete_local(id).unwrap();
    run_once(&maker, &api).unwrap();
    run_with(&store, &api, &shown).unwrap();
    assert!(!has(&store), "deleted on the server");
}

/// `--probe`: the answers come back with nothing personal in them.
#[test]
fn probe_is_anonymised() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let out = kcalendar_core::probe::collect(&api);
    let text = out.to_string();
    assert!(
        out["calendars"].as_array().is_some_and(|c| c.len() == 3),
        "{text}"
    );
    assert_eq!(out["profile_timezone_name"], "Europe/Copenhagen");
    assert!(
        out["events"]["calendars"][1]["events_count"]
            .as_u64()
            .unwrap()
            > 0,
        "{text}"
    );
    for personal in [
        "Dentist",
        "Anna",
        "example.com",
        "Nørrebrogade",
        "kmeet.infomaniak.com/",
    ] {
        assert!(!text.contains(personal), "{personal} in {text}");
    }
}

/// The real API refuses an empty location and the null fields of its own GET (seen 2026-12-06):
/// a new event without a place, then edits of it (renamed, a place added, the place removed), all
/// go through.
#[test]
fn empty_location_and_null_fields_are_accepted() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    let start = Utc::now() + Duration::days(2);
    let ev = Event {
        server_id: None,
        calendar_id: 101,
        title: "No place".into(),
        description: "some notes".into(),
        location: String::new(),
        when: When::Timed {
            start,
            end: start + Duration::hours(1),
            tz: "Europe/Copenhagen".into(),
        },
        rrule: None,
        meet_url: None,
        attendees: vec![],
        alarms: vec![],
        color: None,
        exceptions: Default::default(),
    };
    let id = store.save_local(None, &ev).unwrap();
    let pushed = |store: &Store| {
        run_once(store, &api).unwrap();
        let row = store.event(id).unwrap().unwrap();
        assert!(
            row.error.is_none() && !row.dirty,
            "refused: {:?}",
            row.error
        );
        api.event(row.event.server_id.unwrap()).unwrap()
    };
    assert!(pushed(&store)["location"].is_null());

    let edit = |f: &dyn Fn(&mut Event)| {
        let mut e = store.event(id).unwrap().unwrap().event;
        f(&mut e);
        store.save_local(Some(id), &e).unwrap();
    };
    edit(&|e| e.title = "Renamed".into());
    assert_eq!(pushed(&store)["title"], "Renamed");
    edit(&|e| e.location = "Room 4".into());
    assert_eq!(pushed(&store)["location"], "Room 4");
    edit(&|e| e.location = "  ".into());
    assert!(pushed(&store)["location"].is_null(), "the place is removed");
}

/// The real API gives all-day events as bare dates with the zone UTC (seen 2026-12-06): one made
/// elsewhere is read, and one moved here is sent.
#[test]
fn all_day_events_are_read_and_moved() {
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    let day = (Utc::now() + Duration::days(3)).date_naive();
    let ymd = |d: chrono::NaiveDate| format!("{} 00:00:00", d.format("%Y-%m-%d"));
    let id = api
        .create_event(&serde_json::json!({
            "calendar_id": 101, "title": "Made on the web", "fullday": true,
            "start": ymd(day), "end": ymd(day + Duration::days(1)),
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
        }))
        .unwrap();
    assert_eq!(
        api.event(id).unwrap()["start"],
        day.format("%Y-%m-%d").to_string()
    );
    run_once(&store, &api).unwrap();
    let row = store
        .by_server_id(id)
        .unwrap()
        .expect("the all-day event is read");
    assert_eq!(
        row.event.when,
        When::AllDay {
            start: day,
            end: day + Duration::days(1)
        }
    );

    let mut moved = row.event.clone();
    moved.when = When::AllDay {
        start: day + Duration::days(1),
        end: day + Duration::days(2),
    };
    store.save_local(Some(row.local_id), &moved).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.event(row.local_id).unwrap().unwrap();
    assert!(
        row.error.is_none() && !row.dirty,
        "refused: {:?}",
        row.error
    );
    let on_server = api.event(id).unwrap();
    assert_eq!(
        on_server["start"],
        (day + Duration::days(1)).format("%Y-%m-%d").to_string()
    );
    assert_eq!(on_server["fullday"], true);
}

/// Occurrences deleted or changed on their own in the web app (seen 2026-12-06): read, shown as
/// such, and kept when the series is edited here.
#[test]
fn occurrences_changed_elsewhere_are_shown() {
    use kcalendar_core::recur;
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    let monday = {
        let t = (Utc::now() + Duration::days(14)).date_naive();
        t - Duration::days(chrono::Datelike::weekday(&t).num_days_from_monday() as i64)
    };
    let wall = |days: i64, hm: &str| format!("{} {hm}:00", monday + Duration::days(days));
    let id = api
        .create_event(&serde_json::json!({
            "calendar_id": 101, "title": "Daily", "fullday": false, "rrule": "FREQ=DAILY;COUNT=5",
            "start": wall(0, "10:00"), "end": wall(0, "11:00"),
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
        }))
        .unwrap();
    let web = |body: serde_json::Value| {
        ureq::post(&format!("{}/_mock/occurrence/{id}", mock.url))
            .set("Authorization", "Bearer test-token")
            .send_json(body)
            .unwrap();
    };
    // Wednesday moved to 16:00 with its own title, Thursday deleted
    web(
        serde_json::json!({"change": wall(2, "10:00"), "start": wall(2, "16:00"),
                           "end": wall(2, "17:00"), "title": "Daily (moved)"}),
    );
    web(serde_json::json!({"remove": wall(3, "10:00")}));

    let shown = |store: &Store| -> Vec<(String, String)> {
        let row = store.by_server_id(id).unwrap().expect("the series is read");
        recur::occurrences(
            &row.event,
            monday,
            monday + Duration::days(7),
            &chrono_tz::Europe::Copenhagen,
        )
        .iter()
        .map(|w| {
            let title =
                recur::moved_at(&row.event, w).map_or(row.event.title.clone(), |m| m.title.clone());
            match w {
                When::Timed { start, .. } => (
                    start
                        .with_timezone(&chrono_tz::Europe::Copenhagen)
                        .format("%a %H:%M")
                        .to_string(),
                    title,
                ),
                _ => panic!("timed"),
            }
        })
        .collect()
    };
    let expected = |series: &str| {
        vec![
            ("Mon 10:00".to_string(), series.to_string()),
            ("Tue 10:00".to_string(), series.to_string()),
            ("Wed 16:00".to_string(), "Daily (moved)".to_string()),
            ("Fri 10:00".to_string(), series.to_string()),
        ]
    };
    run_once(&store, &api).unwrap();
    assert_eq!(shown(&store), expected("Daily"));

    // renamed here: the series is sent, the web app's changes stay
    let row = store.by_server_id(id).unwrap().unwrap();
    let mut ev = row.event.clone();
    ev.title = "Daily stand-up".into();
    store.save_local(Some(row.local_id), &ev).unwrap();
    assert_eq!(shown(&store), expected("Daily stand-up"), "before the push");
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(id).unwrap().unwrap();
    assert!(
        row.error.is_none() && !row.dirty,
        "refused: {:?}",
        row.error
    );
    assert_eq!(shown(&store), expected("Daily stand-up"), "after the push");
    run_once(&store, &api).unwrap();
    assert_eq!(
        shown(&store),
        expected("Daily stand-up"),
        "after the next pull"
    );
}

/// "Only this one" here: one occurrence moved and retitled, one deleted. Shown at once, pushed with
/// `scope: "one"` (the series stays), and read back the same by the next pull.
#[test]
fn occurrences_changed_here_are_pushed() {
    use kcalendar_core::model::{Moved, OccurrenceOp};
    use kcalendar_core::recur;
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    let cph = chrono_tz::Europe::Copenhagen;
    let monday = {
        let t = (Utc::now() + Duration::days(14)).date_naive();
        t - Duration::days(chrono::Datelike::weekday(&t).num_days_from_monday() as i64)
    };
    let naive = |days: i64, h: u32| {
        (monday + Duration::days(days))
            .and_hms_opt(h, 0, 0)
            .unwrap()
    };
    let wall = |days: i64, h: u32| naive(days, h).format("%Y-%m-%d %H:%M:%S").to_string();
    let id = api
        .create_event(&serde_json::json!({
            "calendar_id": 101, "title": "Daily", "fullday": false, "rrule": "FREQ=DAILY;COUNT=5",
            "start": wall(0, 10), "end": wall(0, 11),
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
        }))
        .unwrap();
    run_once(&store, &api).unwrap();
    let local_id = store.by_server_id(id).unwrap().unwrap().local_id;

    let at = |days: i64, h: u32| {
        chrono::TimeZone::from_local_datetime(&cph, &naive(days, h))
            .unwrap()
            .with_timezone(&Utc)
    };
    let moved = OccurrenceOp::Change(Moved {
        original: naive(2, 10),
        when: When::Timed {
            start: at(2, 16),
            end: at(2, 17),
            tz: "Europe/Copenhagen".into(),
        },
        title: "Daily (moved here)".into(),
        location: "Room 2".into(),
        description: "".into(),
    });
    store.change_occurrence(local_id, &moved, false).unwrap();
    store
        .change_occurrence(
            local_id,
            &OccurrenceOp::Delete {
                original: naive(3, 10),
            },
            false,
        )
        .unwrap();

    let shown = |store: &Store| -> Vec<(String, String, String)> {
        let row = store
            .by_server_id(id)
            .unwrap()
            .expect("the series is still there");
        recur::occurrences(&row.event, monday, monday + Duration::days(7), &cph)
            .iter()
            .map(|w| {
                let m = recur::moved_at(&row.event, w);
                let When::Timed { start, .. } = w else {
                    panic!("timed")
                };
                (
                    start.with_timezone(&cph).format("%a %H:%M").to_string(),
                    m.map_or(row.event.title.clone(), |m| m.title.clone()),
                    m.map_or(String::new(), |m| m.location.clone()),
                )
            })
            .collect()
    };
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    let expected = vec![
        s("Mon 10:00", "Daily", ""),
        s("Tue 10:00", "Daily", ""),
        s("Wed 16:00", "Daily (moved here)", "Room 2"),
        s("Fri 10:00", "Daily", ""),
    ];
    assert_eq!(shown(&store), expected, "before the push");
    assert_eq!(
        store.dirty_events().unwrap().len(),
        1,
        "waiting for the push"
    );

    // the pull before the push must not undo them
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(id).unwrap().unwrap();
    assert!(row.error.is_none(), "refused: {:?}", row.error);
    assert!(store.occurrence_ops(local_id).unwrap().is_empty(), "pushed");
    assert!(store.dirty_events().unwrap().is_empty());
    assert_eq!(shown(&store), expected, "after the push and pull");

    // on the server: the series is there, the occurrences changed (as the list says)
    let series = api.event(id).unwrap();
    assert_eq!(series["title"], "Daily", "the series itself is unchanged");
    assert_eq!(
        series["recurrence_exceptions"][0]["date"],
        format!("{}.000000", wall(3, 10))
    );
    let fresh = Store::open_in_memory().unwrap();
    run_once(&fresh, &api).unwrap();
    assert_eq!(shown(&fresh), expected, "what another computer reads");
}

/// "This and later" moved two hours from Wednesday: the series ends on Tuesday, a new one (POST)
/// starts Wednesday at 12:00 and keeps a later occurrence deleted (queued before it has an id).
#[test]
fn series_split_this_and_later() {
    use kcalendar_core::model::OccurrenceOp;
    use kcalendar_core::recur;
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    let cph = chrono_tz::Europe::Copenhagen;
    let monday = {
        let t = (Utc::now() + Duration::days(14)).date_naive();
        t - Duration::days(chrono::Datelike::weekday(&t).num_days_from_monday() as i64)
    };
    let naive = |days: i64, h: u32| {
        (monday + Duration::days(days))
            .and_hms_opt(h, 0, 0)
            .unwrap()
    };
    let wall = |days: i64, h: u32| naive(days, h).format("%Y-%m-%d %H:%M:%S").to_string();
    let id = api
        .create_event(&serde_json::json!({
            "calendar_id": 101, "title": "Split me", "fullday": false, "rrule": "FREQ=DAILY;COUNT=5",
            "start": wall(0, 10), "end": wall(0, 11),
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
        }))
        .unwrap();
    run_once(&store, &api).unwrap();
    let row = store.by_server_id(id).unwrap().unwrap();
    // Thursday deleted on its own first
    store
        .change_occurrence(
            row.local_id,
            &OccurrenceOp::Delete {
                original: naive(3, 10),
            },
            false,
        )
        .unwrap();
    run_once(&store, &api).unwrap();

    let row = store.by_server_id(id).unwrap().unwrap();
    let week = recur::occurrences(&row.event, monday, monday + Duration::days(7), &cph);
    assert_eq!(week.len(), 4);
    let at = |days: i64, h: u32| {
        chrono::TimeZone::from_local_datetime(&cph, &naive(days, h))
            .unwrap()
            .with_timezone(&Utc)
    };
    let new = When::Timed {
        start: at(2, 12),
        end: at(2, 13),
        tz: "Europe/Copenhagen".into(),
    };
    let split = recur::split(&row.event, &week[2], &new).expect("not the first");
    // as the app's save_split does
    store
        .save_local_with(Some(row.local_id), &split.before, &PushRequest::default())
        .unwrap();
    let new_id = store
        .save_local_with(None, &split.after, &PushRequest::default())
        .unwrap();
    for op in &split.after_ops {
        store.change_occurrence(new_id, op, false).unwrap();
    }
    run_once(&store, &api).unwrap();
    assert!(store.dirty_events().unwrap().is_empty(), "all pushed");

    let shown: Vec<String> = {
        let mut all: Vec<(chrono::DateTime<Utc>, String)> = Vec::new();
        for r in store.events().unwrap() {
            if !r.event.title.starts_with("Split me") {
                continue;
            }
            assert!(r.error.is_none(), "refused: {:?}", r.error);
            for w in recur::occurrences(&r.event, monday, monday + Duration::days(7), &cph) {
                let When::Timed { start, .. } = w else {
                    panic!("timed")
                };
                all.push((start, r.event.server_id.unwrap().to_string()));
            }
        }
        all.sort();
        all.iter()
            .map(|(s, _)| s.with_timezone(&cph).format("%a %H:%M").to_string())
            .collect()
    };
    assert_eq!(shown, ["Mon 10:00", "Tue 10:00", "Wed 12:00", "Fri 12:00"]);
    // what another computer reads
    let fresh = Store::open_in_memory().unwrap();
    run_once(&fresh, &api).unwrap();
    let series: Vec<_> = fresh
        .events()
        .unwrap()
        .into_iter()
        .filter(|r| r.event.title == "Split me")
        .collect();
    assert_eq!(series.len(), 2, "two series on the server");
    let mut starts: Vec<String> = series
        .iter()
        .flat_map(|r| recur::occurrences(&r.event, monday, monday + Duration::days(7), &cph))
        .map(|w| match w {
            When::Timed { start, .. } => start.with_timezone(&cph).format("%a %H:%M").to_string(),
            _ => panic!("timed"),
        })
        .collect();
    starts.sort_by_key(|s| {
        ["Mon", "Tue", "Wed", "Thu", "Fri"]
            .iter()
            .position(|d| s.starts_with(d))
    });
    assert_eq!(starts, ["Mon 10:00", "Tue 10:00", "Wed 12:00", "Fri 12:00"]);
}

/// Tasks: all pulled from the task list (dated or not, not twice through the event list), and
/// created, renamed, ticked off, given no due date and deleted here.
#[test]
fn tasks_both_ways() {
    use kcalendar_core::task::Task;
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let api = InfomaniakApi::new(&mock.url, "test-token");
    let store = Store::open_in_memory().unwrap();
    run_once(&store, &api).unwrap();
    let titles = |store: &Store| {
        let mut t: Vec<String> = store
            .tasks()
            .unwrap()
            .iter()
            .map(|r| r.task.title.clone())
            .collect();
        t.sort();
        t
    };
    assert_eq!(
        titles(&store),
        [
            "Book train tickets",
            "Pay the electricity bill",
            "Read the quarterly report",
            "Renew passport",
            "Send the slides to Anna"
        ]
    );
    assert!(
        store
            .events()
            .unwrap()
            .iter()
            .all(|e| e.event.title != "Send the slides to Anna"),
        "tasks are not read as events"
    );
    let undated = store
        .tasks()
        .unwrap()
        .into_iter()
        .find(|r| r.task.title == "Read the quarterly report")
        .unwrap();
    assert_eq!(undated.task.due, None);

    // new, then changed before and after the push
    let mut t = Task::new(101);
    t.title = "Water the plants".into();
    t.due = Some(Utc::now().date_naive() + Duration::days(3));
    let id = store.save_task_local(None, &t).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.task(id).unwrap().unwrap();
    assert!(!row.dirty && row.error.is_none(), "{:?}", row.error);
    let sid = row.task.server_id.expect("created on the server");

    let mut t = row.task.clone();
    t.title = "Water all the plants".into();
    t.set_done(true);
    t.due = None;
    store.save_task_local(Some(id), &t).unwrap();
    run_once(&store, &api).unwrap();
    let row = store.task(id).unwrap().unwrap();
    assert!(row.error.is_none(), "refused: {:?}", row.error);
    let on_server = Task::from_api(&api.event(sid).unwrap()).unwrap();
    assert_eq!(
        (
            on_server.title.as_str(),
            on_server.done,
            on_server.progress,
            on_server.due
        ),
        ("Water all the plants", true, 100, None)
    );

    // an undated task from the server, given a due date here
    let mut r = undated.task.clone();
    r.due = Some(Utc::now().date_naive());
    store.save_task_local(Some(undated.local_id), &r).unwrap();
    run_once(&store, &api).unwrap();
    let on_server = Task::from_api(&api.event(undated.task.server_id.unwrap()).unwrap()).unwrap();
    assert_eq!(on_server.due, r.due);

    // deleted here: gone there; another computer reads the rest
    store.delete_task_local(id).unwrap();
    run_once(&store, &api).unwrap();
    assert!(matches!(
        api.event(sid),
        Err(kcalendar_core::api::ApiError::NotFound)
    ));
    let fresh = Store::open_in_memory().unwrap();
    run_once(&fresh, &api).unwrap();
    assert_eq!(titles(&fresh), titles(&store));
    assert_eq!(fresh.tasks().unwrap().len(), 5);
}

#[test]
fn update_check_reads_the_latest_release() {
    use kcalendar_core::update::{self, Install};
    let Some(mock) = start_mock() else {
        eprintln!("skipped: python3 with dateutil is needed for tools/mock_server.py");
        return;
    };
    let release = update::fetch(&format!("{}/_github/releases/latest", mock.url)).unwrap();
    assert_eq!(release.version, "9.9.9");
    assert!(update::is_newer(&release.version, kcalendar_core::VERSION));
    let a = update::available(&release, Install::Deb, "x86_64");
    assert!(
        a.download.ends_with("/kcalendar_9.9.9-1_amd64.deb"),
        "{a:?}"
    );
    assert!(a.page.ends_with("/tag/v9.9.9"));
    assert!(update::fetch(&format!("{}/_github/nothing", mock.url)).is_err());
}
