//! What a drag in the views does to an event, without Slint types, so it is testable. The views
//! report whole days and minutes (snapped to 15); times move on the local wall clock, so an event
//! dragged across a daylight-saving change keeps its time of day.

use chrono::{Duration, TimeZone};
use kcalendar_core::model::{Event, When};

use crate::editor::{instant, shift_series};

/// The shortest a resize leaves an event.
pub const MIN_MINUTES: i64 = 15;

/// The occurrence `occ` moved by `days`, its start by `start_min` and its end by `end_min` minutes
/// (a move: both the same; a resize: start 0). All-day events move by whole days only. `None` when
/// nothing changes.
pub fn moved<Z: TimeZone>(
    occ: &When,
    days: i64,
    start_min: i64,
    end_min: i64,
    zone: &Z,
) -> Option<When> {
    let new = match occ {
        When::Timed { start, end, tz } => {
            let s = start.with_timezone(zone).naive_local();
            let e = end.with_timezone(zone).naive_local();
            let s2 = s + Duration::days(days) + Duration::minutes(start_min);
            let e2 = (e + Duration::days(days) + Duration::minutes(end_min))
                .max(s2 + Duration::minutes(MIN_MINUTES));
            When::Timed {
                start: instant(s2, zone),
                end: instant(e2, zone),
                tz: tz.clone(),
            }
        }
        When::AllDay { start, end } => When::AllDay {
            start: *start + Duration::days(days),
            end: *end + Duration::days(days),
        },
    };
    (new != *occ).then_some(new)
}

/// `ev` with its occurrence `occ` changed to `new`: the event itself, or for a series the whole
/// series moved by as much (as the editor does).
pub fn apply(ev: &Event, occ: &When, new: &When) -> Event {
    let mut out = ev.clone();
    out.when = if ev.is_recurring() {
        shift_series(&ev.when, occ, new)
    } else {
        new.clone()
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, Utc};
    use chrono_tz::Europe::Copenhagen;

    fn at(m: u32, d: u32, h: u32, min: u32) -> chrono::DateTime<Utc> {
        Copenhagen
            .with_ymd_and_hms(2026, m, d, h, min, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn timed(m: u32, d: u32, h0: u32, h1: u32) -> When {
        When::Timed {
            start: at(m, d, h0, 0),
            end: at(m, d, h1, 0),
            tz: "Europe/Copenhagen".into(),
        }
    }

    #[test]
    fn move_keeps_the_length_and_crosses_days() {
        let occ = timed(12, 2, 9, 10);
        let new = moved(&occ, 1, 90, 90, &Copenhagen).unwrap();
        assert_eq!(
            new,
            When::Timed {
                start: at(12, 3, 10, 30),
                end: at(12, 3, 11, 30),
                tz: "Europe/Copenhagen".into()
            }
        );
        assert_eq!(moved(&occ, 0, 0, 0, &Copenhagen), None, "no change");
    }

    #[test]
    fn resize_moves_the_end_only_and_keeps_a_minimum() {
        let occ = timed(12, 2, 9, 10);
        let longer = moved(&occ, 0, 0, 45, &Copenhagen).unwrap();
        assert!(matches!(longer, When::Timed { start, end, .. }
            if start == at(12, 2, 9, 0) && end == at(12, 2, 10, 45)));
        let tiny = moved(&occ, 0, 0, -120, &Copenhagen).unwrap();
        assert!(matches!(tiny, When::Timed { start, end, .. }
            if start == at(12, 2, 9, 0) && end == at(12, 2, 9, 15)));
    }

    #[test]
    fn across_daylight_saving_the_wall_clock_stays() {
        // Saturday 24 October 09:00 (summer time) to Monday 26 October (winter time): still 09:00
        let occ = When::Timed {
            start: at(10, 24, 9, 0),
            end: at(10, 24, 10, 0),
            tz: "Europe/Copenhagen".into(),
        };
        let new = moved(&occ, 2, 0, 0, &Copenhagen).unwrap();
        assert!(matches!(new, When::Timed { start, .. } if start == at(10, 26, 9, 0)));
    }

    #[test]
    fn all_day_moves_by_days() {
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        let occ = When::AllDay {
            start: d(4),
            end: d(6),
        };
        assert_eq!(
            moved(&occ, -2, 0, 0, &Copenhagen),
            Some(When::AllDay {
                start: d(2),
                end: d(4)
            })
        );
    }

    #[test]
    fn a_series_moves_as_a_whole() {
        let ev = Event {
            server_id: Some(1),
            calendar_id: 1,
            title: "Stand-up".into(),
            description: String::new(),
            location: String::new(),
            when: timed(12, 1, 9, 10),
            rrule: Some("FREQ=DAILY".into()),
            meet_url: None,
            attendees: vec![],
            alarms: vec![],
            color: None,
            exceptions: Default::default(),
        };
        // the occurrence of 3 December, dragged half an hour later
        let occ = timed(12, 3, 9, 10);
        let new = moved(&occ, 0, 30, 30, &Copenhagen).unwrap();
        let out = apply(&ev, &occ, &new);
        assert!(matches!(out.when, When::Timed { start, end, .. }
            if start == at(12, 1, 9, 30) && end == at(12, 1, 10, 30)));
        // a single event takes the new time as it is
        let mut single = ev.clone();
        single.rrule = None;
        assert_eq!(apply(&single, &occ, &new).when, new);
    }
}
