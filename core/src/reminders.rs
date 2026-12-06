//! Which reminders are due. Reminders live on this computer only (`Event::reminder_minutes`):
//! `None` = the default (timed events: the default from the preferences, `DEFAULT_MINUTES` unless
//! changed; all-day events: none),
//! `Some(-1)` = no reminder, `Some(m)` = m minutes before the start (all-day: before 00:00).
//!
//! The app asks every half minute; a reminder is shown from its time until a little after the start
//! (`LATE_*`), once: `Due::key` goes into `Store::set_fired`.

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};

use crate::model::When;
use crate::recur;
use crate::store::StoredEvent;

pub const DEFAULT_MINUTES: i32 = 10;
pub const NO_REMINDER: i32 = -1;
/// After the start, a missed reminder is still shown for this long (the computer was asleep).
const LATE_TIMED: i64 = 5;
const LATE_ALL_DAY: i64 = 12 * 60;

/// The editor's choices: value and label. `None` is the default (see [`default_label`]).
pub const CHOICES: [(Option<i32>, &str); 10] = [
    (None, "Default"),
    (Some(NO_REMINDER), "No reminder"),
    (Some(0), "At the start"),
    (Some(5), "5 minutes before"),
    (Some(10), "10 minutes before"),
    (Some(15), "15 minutes before"),
    (Some(30), "30 minutes before"),
    (Some(60), "1 hour before"),
    (Some(120), "2 hours before"),
    (Some(1440), "1 day before"),
];

/// The choices for the preferences' default: `CHOICES` without "Default".
pub fn default_choices() -> impl Iterator<Item = (i32, &'static str)> {
    CHOICES.iter().filter_map(|&(v, l)| v.map(|v| (v, l)))
}

/// "Default (10 minutes before)", "Default (none)", for a timed event with the default `default`.
pub fn default_label(default: i32) -> String {
    if default < 0 {
        "Default (none)".into()
    } else {
        format!("Default ({})", label(Some(default)))
    }
}

/// Label for a value, also one not in `CHOICES` (set by an older version, say).
pub fn label(minutes: Option<i32>) -> String {
    match CHOICES.iter().find(|(v, _)| *v == minutes) {
        Some((_, l)) => l.to_string(),
        None => format!("{} minutes before", minutes.unwrap_or_default()),
    }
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

/// Reminders due at `now`, in the local zone `zone`, that `fired` does not know yet. `default` is
/// the minutes for timed events with the default reminder (`NO_REMINDER` for none).
pub fn due<Z: TimeZone>(
    events: &[StoredEvent],
    now: DateTime<Utc>,
    zone: &Z,
    default: i32,
    fired: impl Fn(&str) -> bool,
) -> Vec<Due> {
    let today = now.with_timezone(zone).date_naive();
    // all-day reminders can be a day early; a day before and after covers the late windows
    let (from, to) = (today - Duration::days(1), today + Duration::days(3));
    let mut out = Vec::new();
    for row in events.iter().filter(|r| !r.deleted) {
        let ev = &row.event;
        for when in recur::occurrences(ev, from, to, zone) {
            let all_day = matches!(when, When::AllDay { .. });
            let minutes = match ev.reminder_minutes {
                Some(m) => m,
                None if all_day => NO_REMINDER,
                None => default,
            };
            if minutes < 0 {
                continue;
            }
            let (start, end) = match &when {
                When::Timed { start, end, .. } => (*start, *end),
                When::AllDay { start, end } => (midnight(*start, zone), midnight(*end, zone)),
            };
            let trigger = start - Duration::minutes(minutes as i64);
            let late = start + Duration::minutes(if all_day { LATE_ALL_DAY } else { LATE_TIMED });
            if now < trigger || now > late {
                continue;
            }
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
                meet_url: ev.meet_url.clone(),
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

    fn row(id: i64, when: When, reminder: Option<i32>) -> StoredEvent {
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
                reminder_minutes: reminder,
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

    fn keys(evs: &[StoredEvent], now: DateTime<Utc>) -> Vec<i64> {
        due(evs, now, &Copenhagen, DEFAULT_MINUTES, |_| false)
            .iter()
            .map(|d| d.local_id)
            .collect()
    }

    #[test]
    fn default_ten_minutes_before_timed_events() {
        let evs = [row(1, timed(7, 10), None)];
        assert!(keys(&evs, at(7, 9, 49)).is_empty());
        let d = due(&evs, at(7, 9, 50), &Copenhagen, DEFAULT_MINUTES, |_| false);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].body, "10:00–11:00 · in 10 min\nRoom 2");
        assert_eq!(d[0].day, NaiveDate::from_ymd_opt(2026, 12, 7).unwrap());
        // still shown just after the start (woke from sleep), not later
        assert_eq!(
            due(&evs, at(7, 10, 3), &Copenhagen, DEFAULT_MINUTES, |_| false)[0].body,
            "10:00–11:00 · now\nRoom 2"
        );
        assert!(keys(&evs, at(7, 10, 6)).is_empty());
    }

    #[test]
    fn own_minutes_none_and_fired() {
        let evs = [
            row(1, timed(7, 10), Some(60)),
            row(2, timed(7, 10), Some(NO_REMINDER)),
        ];
        assert_eq!(keys(&evs, at(7, 9, 0)), [1]);
        let d = due(&evs, at(7, 9, 0), &Copenhagen, DEFAULT_MINUTES, |_| false);
        assert_eq!(d[0].body, "10:00–11:00 · in 1 h\nRoom 2");
        let key = d[0].key.clone();
        assert!(due(&evs, at(7, 9, 1), &Copenhagen, DEFAULT_MINUTES, |k| k
            == key)
        .is_empty());
    }

    #[test]
    fn all_day_only_when_asked() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let all_day = When::AllDay {
            start: day(8),
            end: day(9),
        };
        let evs = [row(1, all_day.clone(), None), row(2, all_day, Some(1440))];
        // 1 day before: 7 December 00:00 local
        assert!(keys(&evs, at(6, 23, 59)).is_empty());
        assert_eq!(keys(&evs, at(7, 0, 0)), [2]);
        assert_eq!(keys(&evs, at(8, 11, 0)), [2]);
        assert!(keys(&evs, at(8, 12, 1)).is_empty());
    }

    #[test]
    fn every_occurrence_of_a_series() {
        let mut r = row(1, timed(1, 10), None);
        r.event.rrule = Some("FREQ=DAILY".into());
        let a = due(
            &[r.clone()],
            at(7, 9, 55),
            &Copenhagen,
            DEFAULT_MINUTES,
            |_| false,
        );
        let b = due(&[r], at(8, 9, 55), &Copenhagen, DEFAULT_MINUTES, |_| false);
        assert_eq!((a.len(), b.len()), (1, 1));
        assert_ne!(a[0].key, b[0].key);
    }

    #[test]
    fn labels() {
        assert_eq!(label(Some(15)), "15 minutes before");
        assert_eq!(label(Some(45)), "45 minutes before");
        assert_eq!(default_label(30), "Default (30 minutes before)");
        assert_eq!(default_label(NO_REMINDER), "Default (none)");
        assert_eq!(default_choices().count(), CHOICES.len() - 1);
    }

    #[test]
    fn the_default_comes_from_the_preferences() {
        let evs = [row(1, timed(7, 10), None)];
        let at_930 = |default| due(&evs, at(7, 9, 30), &Copenhagen, default, |_| false).len();
        assert_eq!(at_930(30), 1);
        assert_eq!(at_930(DEFAULT_MINUTES), 0);
        assert_eq!(
            due(&evs, at(7, 10, 0), &Copenhagen, NO_REMINDER, |_| false).len(),
            0
        );
    }
}
