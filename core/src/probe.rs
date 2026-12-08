//! `kcalendar --probe`: the API's answers for the account, anonymised, in one JSON file, so a problem
//! with a real account can be diagnosed without seeing anyone's data. Titles, names, places, notes
//! and e-mail addresses are replaced; ids, dates, time zones, flags and error texts are kept.

use chrono::{Duration, Local};
use serde_json::{json, Map, Value};

use crate::api::{ApiError, InfomaniakApi};
use crate::sync::CHUNK_DAYS;

/// Fields whose text is personal.
const PERSONAL: &[&str] = &[
    "title",
    "description",
    "location",
    "name",
    "address",
    "email",
    "emails",
    "display_name",
    "summary",
    "firstname",
    "lastname",
    "phone",
    "login",
    "meet_room_url",
    "url",
];

/// `value` with personal texts replaced by `<redacted>` and any e-mail address by
/// `<redacted-email>`.
pub fn redact(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let personal = PERSONAL.contains(&k.as_str());
                    let v = match v {
                        Value::String(s) if personal && !s.is_empty() => "<redacted>".into(),
                        Value::Array(items) if personal => Value::Array(
                            items
                                .iter()
                                .map(|i| match i {
                                    Value::String(_) => "<redacted>".into(),
                                    other => redact(other),
                                })
                                .collect(),
                        ),
                        other => redact(other),
                    };
                    (k.clone(), v)
                })
                .collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        Value::String(s) if s.contains('@') => "<redacted-email>".into(),
        other => other.clone(),
    }
}

fn error_info(e: &ApiError) -> Value {
    redact(&json!({ "error": e.to_string() }))
}

/// Asks the API what the sync asks, and returns the anonymised answers.
pub fn collect(api: &InfomaniakApi) -> Value {
    let mut out = Map::new();
    out.insert("generated".into(), Local::now().to_rfc3339().into());
    out.insert("version".into(), crate::VERSION.into());
    let mut attempt = |key: &str, r: Result<Value, ApiError>| -> Option<Value> {
        match r {
            Ok(v) => {
                out.insert(key.into(), redact(&v));
                Some(v)
            }
            Err(e) => {
                out.insert(key.into(), error_info(&e));
                None
            }
        }
    };
    if let Some(p) = attempt("profile", api.profile()) {
        let tz = p["preferences"]["timezone"]["name"].clone();
        attempt("profile_timezone_name", Ok(tz));
    }
    let cals = attempt("calendars", api.calendars().map(Value::from))
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    // the same range size as the sync: half before today, half after
    let today = Local::now().date_naive();
    let half = Duration::days(CHUNK_DAYS / 2);
    let fmt = |d: chrono::NaiveDate| format!("{} 00:00:00", d.format("%Y-%m-%d"));
    let (from, to) = (fmt(today - half), fmt(today + half));
    let mut per_calendar = Vec::new();
    for cal in &cals {
        let Some(id) = cal["id"].as_i64() else {
            continue;
        };
        let mut entry = Map::new();
        entry.insert("calendar_id".into(), id.into());
        match api.events(id, &from, &to) {
            Ok(items) => {
                entry.insert("events_count".into(), items.len().into());
                entry.insert(
                    "events_sample".into(),
                    redact(&Value::from(
                        items.iter().take(4).cloned().collect::<Vec<_>>(),
                    )),
                );
                if let Some(first) = items.first().and_then(|i| i["id"].as_i64()) {
                    entry.insert(
                        "event_get".into(),
                        api.event(first)
                            .map(|v| redact(&v))
                            .unwrap_or_else(|e| error_info(&e)),
                    );
                }
                let series = items
                    .iter()
                    .find(|i| i["rrule"].as_str().is_some_and(|r| !r.is_empty()))
                    .and_then(|i| i["id"].as_i64());
                if let Some(sid) = series {
                    let same: Vec<Value> = items
                        .iter()
                        .filter(|i| i["id"].as_i64() == Some(sid))
                        .take(4)
                        .cloned()
                        .collect();
                    entry.insert("recurring_list_items".into(), redact(&Value::from(same)));
                    entry.insert(
                        "recurring_get".into(),
                        api.event(sid)
                            .map(|v| redact(&v))
                            .unwrap_or_else(|e| error_info(&e)),
                    );
                }
            }
            Err(e) => {
                entry.insert("events".into(), error_info(&e));
            }
        }
        per_calendar.push(Value::Object(entry));
    }
    out.insert(
        "events".into(),
        json!({ "from": from, "to": to, "calendars": per_calendar }),
    );
    out.insert(
        "contacts_count".into(),
        match api.contacts(None) {
            Ok(crate::api::Contacts::List { items, .. }) => items.len().into(),
            Ok(crate::api::Contacts::Unchanged) => Value::Null,
            Err(e) => error_info(&e),
        },
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_texts_and_addresses_are_hidden() {
        let v = json!({
            "id": 7,
            "title": "Dentist",
            "start": "2026-12-07T10:00:00+01:00",
            "attendees": [{"address": "anna@example.com", "name": "Anna", "state": "ACCEPTED"}],
            "note": "write to bo@example.com",
            "emails": ["c@example.com"],
            "empty_title": "",
            "title_missing": null,
        });
        let r = redact(&v);
        assert_eq!(r["id"], 7);
        assert_eq!(r["title"], "<redacted>");
        assert_eq!(r["start"], "2026-12-07T10:00:00+01:00");
        assert_eq!(r["attendees"][0]["address"], "<redacted>");
        assert_eq!(r["attendees"][0]["name"], "<redacted>");
        assert_eq!(r["attendees"][0]["state"], "ACCEPTED");
        assert_eq!(r["note"], "<redacted-email>");
        assert_eq!(r["emails"][0], "<redacted>");
        let text = r.to_string();
        assert!(!text.contains("Dentist") && !text.contains("example.com"));
    }
}
