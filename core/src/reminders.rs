//! Which reminders are due. They are the events' `alarms` (synced with kSuite); kCalendar shows the
//! notification ones (`AlarmKind::Display`): e-mails and webhooks are Infomaniak's to send.
//! An alarm is minutes before the start (all-day: before 00:00 of the first day).
//!
//! The app asks every half minute; a reminder is shown from its time until a little after the start
//! (`LATE_*`), once: `Due::key` goes into `Store::set_fired`.

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};

use crate::model::{minutes_in_units, Alarm, AlarmKind, When};
use crate::recur;
use crate::store::StoredEvent;

/// After the start, a missed reminder is still shown for this long (the computer was asleep).
const LATE_TIMED: i64 = 5;
const LATE_ALL_DAY: i64 = 12 * 60;
/// The most reminders an event can have (the web app's limit).
pub const MAX_ALARMS: usize = 5;

/// "At the start", "15 minutes before", "1 hour before", "2 days before".
pub fn label(minutes: i64) -> String {
    let (n, unit) = minutes_in_units(minutes);
    if n == 0 {
        return "At the start".into();
    }
    format!("{n} {unit}{} before", if n == 1 { "" } else { "s" })
}

/// "15 minutes before", "1 day before by e-mail (again every hour)", "… by webhook".
pub fn describe(a: &Alarm) -> String {
    let mut s = label(a.minutes);
    match a.kind {
        AlarmKind::Display => {}
        AlarmKind::Email => s.push_str(" by e-mail"),
        AlarmKind::Webhook => s.push_str(" by webhook"),
    }
    let again = match a.snooze.as_deref() {
        Some("HOURLY") => " (again every hour)",
        Some("DAILY") => " (again every day)",
        Some("WEEKLY") => " (again every week)",
        _ => "",
    };
    if a.kind != AlarmKind::Display {
        s.push_str(again);
    }
    s
}

#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    /// Event, occurrence start and minutes: a changed reminder or a moved event fires again.
    pub key: String,
    pub local_id: i64,
    pub title: String,
    /// "11:30–12:30 · in 10 min" / "All day", and the location on a second line.
    pub body: String,
    pub meet_url: Option<String>,
    /// The occurrence's day (local), for "Open".
    pub day: NaiveDate,
}

/// Reminders due at `now`, in the local zone `zone`, that `fired` does not know yet.
pub fn due<Z: TimeZone>(
    events: &[StoredEvent],
    now: DateTime<Utc>,
    zone: &Z,
    fired: impl Fn(&str) -> bool,
) -> Vec<Due> {
    let today = now.with_timezone(zone).date_naive();
    // all-day reminders can be a day early; a day before and after covers the late windows
    let (from, to) = (today - Duration::days(1), today + Duration::days(3));
    let mut out = Vec::new();
    for row in events.iter().filter(|r| !r.deleted) {
        let ev = &row.event;
        let mut minutes: Vec<i64> = ev
            .alarms
            .iter()
            .filter(|a| a.kind == AlarmKind::Display)
            .map(|a| a.minutes.max(0))
            .collect();
        if minutes.is_empty() {
            continue;
        }
        minutes.sort_unstable();
        minutes.dedup();
        for when in recur::occurrences(ev, from, to, zone) {
            let all_day = matches!(when, When::AllDay { .. });
            let (start, end) = match &when {
                When::Timed { start, end, .. } => (*start, *end),
                When::AllDay { start, end } => (midnight(*start, zone), midnight(*end, zone)),
            };
            let late = start + Duration::minutes(if all_day { LATE_ALL_DAY } else { LATE_TIMED });
            // the latest one due: an earlier one passed unseen (asleep) is not shown as well
            let Some(minutes) = minutes
                .iter()
                .copied()
                .find(|m| now >= start - Duration::minutes(*m) && now <= late)
            else {
                continue;
            };
            let key = format!("{}|{}|{minutes}", row.local_id, start.timestamp());
            if fired(&key) {
                continue;
            }
            let local = |t: DateTime<Utc>| t.with_timezone(zone);
            let mut body = if all_day {
                "All day".to_string()
            } else {
                let left = ((start - now).num_seconds() + 59).div_euclid(60);
                format!(
                    "{}–{} · {}",
                    local(start).naive_local().format("%H:%M"),
                    local(end).naive_local().format("%H:%M"),
                    if now >= start {
                        "now".to_string()
                    } else if left >= 60 && left % 60 == 0 {
                        format!("in {} h", left / 60)
                    } else if left >= 60 {
                        format!("in {} h {} min", left / 60, left % 60)
                    } else {
                        format!("in {left} min")
                    }
                )
            };
            if !ev.location.trim().is_empty() {
                body.push('\n');
                body.push_str(ev.location.trim());
            }
            out.push(Due {
                key,
                local_id: row.local_id,
                title: if ev.title.trim().is_empty() {
                    "(no title)".into()
                } else {
                    ev.title.clone()
                },
                body,
                meet_url: ev
                    .meet_url
                    .as_deref()
                    .and_then(crate::model::meet_link)
                    .map(str::to_string),
                day: local(start).date_naive(),
            });
        }
    }
    out
}

fn midnight<Z: TimeZone>(d: NaiveDate, zone: &Z) -> DateTime<Utc> {
    let t = d.and_time(NaiveTime::MIN);
    zone.from_local_datetime(&t)
        .earliest()
        .map(|x| x.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Event;
    use chrono_tz::Europe::Copenhagen;

    fn row(id: i64, when: When, alarms: Vec<Alarm>) -> StoredEvent {
        StoredEvent {
            local_id: id,
            event: Event {
                server_id: None,
                calendar_id: 1,
                title: format!("e{id}"),
                description: String::new(),
                location: "Room 2".into(),
                when,
                rrule: None,
                meet_url: None,
                attendees: vec![],
                alarms,
                color: None,
                exceptions: Default::default(),
            },
            server_raw: None,
            dirty: false,
            deleted: false,
            error: None,
        }
    }

    fn at(d: u32, h: u32, m: u32) -> DateTime<Utc> {
        Copenhagen
            .with_ymd_and_hms(2026, 12, d, h, m, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn timed(d: u32, h: u32) -> When {
        When::Timed {
            start: at(d, h, 0),
            end: at(d, h + 1, 0),
            tz: "Europe/Copenhagen".into(),
        }
    }

    fn now(evs: &[StoredEvent], t: DateTime<Utc>) -> Vec<Due> {
        due(evs, t, &Copenhagen, |_| false)
    }

    fn keys(evs: &[StoredEvent], t: DateTime<Utc>) -> Vec<i64> {
        now(evs, t).iter().map(|d| d.local_id).collect()
    }

    #[test]
    fn a_notification_before_a_timed_event() {
        let evs = [row(1, timed(7, 10), vec![Alarm::display(10)])];
        assert!(keys(&evs, at(7, 9, 49)).is_empty());
        let d = now(&evs, at(7, 9, 50));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].body, "10:00–11:00 · in 10 min\nRoom 2");
        assert_eq!(d[0].day, NaiveDate::from_ymd_opt(2026, 12, 7).unwrap());
        // still shown just after the start (woke from sleep), not later
        assert_eq!(now(&evs, at(7, 10, 3))[0].body, "10:00–11:00 · now\nRoom 2");
        assert!(keys(&evs, at(7, 10, 6)).is_empty());
    }

    #[test]
    fn no_alarm_no_reminder_and_only_notifications() {
        let email = Alarm {
            kind: AlarmKind::Email,
            ..Alarm::display(60)
        };
        let evs = [
            row(1, timed(7, 10), vec![]),
            row(2, timed(7, 10), vec![email]),
        ];
        assert!(keys(&evs, at(7, 9, 59)).is_empty());
    }

    #[test]
    fn each_of_several_fires_once() {
        let evs = [row(
            1,
            timed(7, 10),
            vec![Alarm::display(10), Alarm::display(60)],
        )];
        let hour = now(&evs, at(7, 9, 0));
        assert_eq!(hour[0].body, "10:00–11:00 · in 1 h\nRoom 2");
        let key = hour[0].key.clone();
        assert!(due(&evs, at(7, 9, 1), &Copenhagen, |k| k == key).is_empty());
        // the 10-minute one is another reminder
        let ten = due(&evs, at(7, 9, 50), &Copenhagen, |k| k == key);
        assert_eq!(ten.len(), 1);
        assert_ne!(ten[0].key, key);
    }

    #[test]
    fn all_day_counts_from_midnight() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let all_day = When::AllDay {
            start: day(8),
            end: day(9),
        };
        let evs = [
            row(1, all_day.clone(), vec![]),
            row(2, all_day.clone(), vec![Alarm::display(1440)]),
            // 900 = 15 h before = 09:00 the day before (as the web app sets it)
            row(3, all_day, vec![Alarm::display(900)]),
        ];
        assert!(keys(&evs, at(6, 23, 59)).is_empty());
        assert_eq!(keys(&evs, at(7, 0, 0)), [2]);
        assert_eq!(keys(&evs, at(7, 9, 0)), [2, 3]);
        assert_eq!(keys(&evs, at(8, 11, 0)), [2, 3]);
        assert!(keys(&evs, at(8, 12, 1)).is_empty());
    }

    #[test]
    fn every_occurrence_of_a_series() {
        let mut r = row(1, timed(1, 10), vec![Alarm::display(10)]);
        r.event.rrule = Some("FREQ=DAILY".into());
        let a = now(&[r.clone()], at(7, 9, 55));
        let b = now(&[r], at(8, 9, 55));
        assert_eq!((a.len(), b.len()), (1, 1));
        assert_ne!(a[0].key, b[0].key);
    }

    #[test]
    fn labels() {
        assert_eq!(label(0), "At the start");
        assert_eq!(label(15), "15 minutes before");
        assert_eq!(label(1), "1 minute before");
        assert_eq!(label(60), "1 hour before");
        assert_eq!(label(90), "90 minutes before");
        assert_eq!(label(2880), "2 days before");
        let mail = Alarm {
            kind: AlarmKind::Email,
            snooze: Some("HOURLY".into()),
            ..Alarm::display(1440)
        };
        assert_eq!(describe(&mail), "1 day before by e-mail (again every hour)");
        assert_eq!(describe(&Alarm::display(10)), "10 minutes before");
    }
}
