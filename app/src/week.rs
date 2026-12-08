//! Week layout without Slint types, so it is testable: which boxes go where, in local time.

use std::collections::HashMap;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime};
use kcalendar_core::model::{Calendar, Event, When};
use kcalendar_core::recur;
use kcalendar_core::store::{StoredEvent, StoredTask};

pub const FALLBACK_COLOR: (u8, u8, u8) = (0x35, 0x84, 0xe4);

pub fn monday_of(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimedBox {
    pub local_id: i64,
    pub day: usize,
    /// Hours since midnight, e.g. 9.5 for 09:30.
    pub start_h: f32,
    pub end_h: f32,
    pub lane: usize,
    pub lanes: usize,
    pub title: String,
    pub subtitle: String,
    pub color: (u8, u8, u8),
    pub dirty: bool,
    /// Infomaniak refused its last change.
    pub error: bool,
    /// In a calendar this account can write to: it can be dragged.
    pub editable: bool,
    /// The occurrence this box shows (the event's own `when` unless it repeats).
    pub occurrence: When,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AllDayBox {
    pub local_id: i64,
    pub first_day: usize,
    pub span: usize,
    pub row: usize,
    pub title: String,
    pub color: (u8, u8, u8),
    pub dirty: bool,
    pub error: bool,
    pub editable: bool,
    pub occurrence: When,
    /// A task due that day (`local_id` is the task's), not an event.
    pub task: bool,
}

/// Calendars that can be written to (drag, edit): known and not read-only.
pub fn writable_ids(cals: &[Calendar]) -> std::collections::HashSet<i64> {
    cals.iter().filter(|c| !c.read_only).map(|c| c.id).collect()
}

pub fn parse_color(hex: &str) -> (u8, u8, u8) {
    try_color(hex).unwrap_or(FALLBACK_COLOR)
}

/// An event's colour: its own when it has one, else `calendar` (its calendar's).
pub fn event_color(ev: &Event, calendar: (u8, u8, u8)) -> (u8, u8, u8) {
    ev.color.as_deref().and_then(try_color).unwrap_or(calendar)
}

fn try_color(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.trim().trim_start_matches('#');
    let h: String = if h.len() == 3 {
        h.chars().flat_map(|c| [c, c]).collect()
    } else {
        h.to_string()
    };
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((p(0)?, p(2)?, p(4)?))
}

/// Dark or light text for a background, by relative luminance.
pub fn text_on((r, g, b): (u8, u8, u8)) -> (u8, u8, u8) {
    let lum = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
    if lum > 158.0 {
        (26, 26, 26)
    } else {
        (255, 255, 255)
    }
}

fn hours(t: NaiveDateTime, day: NaiveDate) -> f32 {
    (t - day.and_hms_opt(0, 0, 0).unwrap()).num_minutes() as f32 / 60.0
}

/// Lays out one week (`ndays` from `first`), in local time. A recurring event gets a box for each of
/// its occurrences in the week.
pub fn layout(
    events: &[StoredEvent],
    tasks: &[&StoredTask],
    cals: &[Calendar],
    first: NaiveDate,
    ndays: usize,
) -> (Vec<TimedBox>, Vec<AllDayBox>) {
    let colors: HashMap<i64, (u8, u8, u8)> =
        cals.iter().map(|c| (c.id, parse_color(&c.color))).collect();
    let writable = writable_ids(cals);
    let last = first + Duration::days(ndays as i64);
    let mut timed: Vec<TimedBox> = Vec::new();
    let mut allday: Vec<AllDayBox> = Vec::new();

    for row in events {
        let ev = &row.event;
        let color = event_color(
            ev,
            colors
                .get(&ev.calendar_id)
                .copied()
                .unwrap_or(FALLBACK_COLOR),
        );
        let editable = writable.contains(&ev.calendar_id);
        let error = row.error.is_some();
        let title_of = |text: &str| {
            let mut title = if text.is_empty() {
                "(no title)".to_string()
            } else {
                text.to_string()
            };
            if ev.meet_url.is_some() {
                title = format!("🎥\u{a0}{title}");
            }
            if ev.is_recurring() {
                title.push_str(" ↻");
            }
            title
        };
        for when in recur::occurrences(ev, first, last, &Local) {
            // an occurrence changed elsewhere has its own texts; a drag would move the whole series
            let moved = recur::moved_at(ev, &when);
            let title = title_of(moved.map_or(&ev.title, |m| &m.title));
            let location = moved.map_or(&ev.location, |m| &m.location);
            let editable = editable && moved.is_none();
            match &when {
                When::Timed { start, end, .. } => {
                    let s = start.with_timezone(&Local).naive_local();
                    let e = end.with_timezone(&Local).naive_local();
                    let mut sub = format!("{} – {}", s.format("%H:%M"), e.format("%H:%M"));
                    if !location.is_empty() {
                        sub.push_str(" · ");
                        sub.push_str(location);
                    }
                    for i in 0..ndays {
                        let day = first + Duration::days(i as i64);
                        let d0 = day.and_hms_opt(0, 0, 0).unwrap();
                        let d1 = d0 + Duration::days(1);
                        let (a, b) = (s.max(d0), e.min(d1));
                        if a < b || (s == e && s >= d0 && s < d1) {
                            timed.push(TimedBox {
                                local_id: row.local_id,
                                day: i,
                                start_h: hours(a, day),
                                end_h: hours(b, day).max(hours(a, day) + 0.25),
                                lane: 0,
                                lanes: 1,
                                title: title.clone(),
                                subtitle: sub.clone(),
                                color,
                                dirty: row.dirty,
                                error,
                                editable,
                                occurrence: when.clone(),
                            });
                        }
                    }
                }
                When::AllDay { start, end } => {
                    let (a, b) = ((*start).max(first), (*end).min(last));
                    if a < b {
                        allday.push(AllDayBox {
                            local_id: row.local_id,
                            first_day: (a - first).num_days() as usize,
                            span: (b - a).num_days() as usize,
                            row: 0,
                            title: title.clone(),
                            color,
                            dirty: row.dirty,
                            error,
                            editable,
                            occurrence: when.clone(),
                            task: false,
                        });
                    }
                }
            }
        }
    }
    // tasks due in the week: one-day boxes
    for (day, t) in crate::tasks::due_in(tasks, first, ndays) {
        let due = first + Duration::days(day as i64);
        allday.push(AllDayBox {
            local_id: t.local_id,
            first_day: day,
            span: 1,
            row: 0,
            title: crate::tasks::chip_title(&t),
            color: colors
                .get(&t.task.calendar_id)
                .copied()
                .unwrap_or(FALLBACK_COLOR),
            dirty: t.dirty,
            error: t.error.is_some(),
            // dragged to another day: a new due day
            editable: writable.contains(&t.task.calendar_id),
            occurrence: When::AllDay {
                start: due,
                end: due + Duration::days(1),
            },
            task: true,
        });
    }
    assign_lanes(&mut timed);
    assign_rows(&mut allday);
    (timed, allday)
}

/// Side by side columns for overlapping events of the same day: each event gets the first free lane;
/// every event in a group of overlapping events gets the group's lane count.
fn assign_lanes(boxes: &mut [TimedBox]) {
    boxes.sort_by(|a, b| (a.day, a.start_h).partial_cmp(&(b.day, b.start_h)).unwrap());
    let mut i = 0;
    while i < boxes.len() {
        // a group: events that overlap, directly or through others
        let mut j = i;
        let mut group_end = boxes[i].end_h;
        let mut lane_ends: Vec<f32> = Vec::new();
        while j < boxes.len()
            && boxes[j].day == boxes[i].day
            && (j == i || boxes[j].start_h < group_end)
        {
            let lane = lane_ends
                .iter()
                .position(|&end| end <= boxes[j].start_h)
                .unwrap_or(lane_ends.len());
            if lane == lane_ends.len() {
                lane_ends.push(boxes[j].end_h);
            } else {
                lane_ends[lane] = boxes[j].end_h;
            }
            boxes[j].lane = lane;
            group_end = group_end.max(boxes[j].end_h);
            j += 1;
        }
        for b in &mut boxes[i..j] {
            b.lanes = lane_ends.len();
        }
        i = j;
    }
}

fn assign_rows(boxes: &mut [AllDayBox]) {
    boxes.sort_by_key(|b| (b.first_day, std::cmp::Reverse(b.span)));
    let mut row_ends: Vec<usize> = Vec::new();
    for b in boxes.iter_mut() {
        let row = row_ends
            .iter()
            .position(|&end| end <= b.first_day)
            .unwrap_or(row_ends.len());
        if row == row_ends.len() {
            row_ends.push(0);
        }
        row_ends[row] = b.first_day + b.span;
        b.row = row;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use kcalendar_core::model::Event;

    fn timed(local_id: i64, day: u32, h0: u32, m0: u32, h1: u32, m1: u32) -> StoredEvent {
        let at = |h, m| {
            Local
                .with_ymd_and_hms(2026, 12, day, h, m, 0)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        StoredEvent {
            local_id,
            event: Event {
                server_id: None,
                calendar_id: 1,
                title: format!("e{local_id}"),
                description: String::new(),
                location: String::new(),
                when: When::Timed {
                    start: at(h0, m0),
                    end: at(h1, m1),
                    tz: "UTC".into(),
                },
                rrule: None,
                meet_url: None,
                attendees: vec![],
                alarms: vec![],
                color: None,
                exceptions: Default::default(),
            },
            server_raw: None,
            dirty: false,
            deleted: false,
            error: None,
        }
    }

    fn monday() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()
    }

    #[test]
    fn monday_of_week() {
        assert_eq!(
            monday_of(NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()),
            monday()
        );
        assert_eq!(monday_of(monday()), monday());
    }

    #[test]
    fn overlapping_events_share_the_column() {
        let evs = [
            timed(1, 1, 13, 0, 14, 30),
            timed(2, 1, 13, 30, 14, 0),
            timed(3, 1, 15, 0, 16, 0),
        ];
        let (boxes, _) = layout(&evs, &[], &[], monday(), 7);
        let by_id = |id| boxes.iter().find(|b| b.local_id == id).unwrap();
        assert_eq!((by_id(1).lane, by_id(1).lanes), (0, 2));
        assert_eq!((by_id(2).lane, by_id(2).lanes), (1, 2));
        assert_eq!((by_id(3).lane, by_id(3).lanes), (0, 1));
        assert_eq!(by_id(1).day, 1);
        assert_eq!(by_id(1).start_h, 13.0);
    }

    #[test]
    fn occurrence_changed_elsewhere_has_its_own_title_and_does_not_drag() {
        use kcalendar_core::model::{occurrence_key, Calendar, Moved};
        let mut ev = timed(7, 1, 9, 0, 10, 0); // Tuesday 1 December, daily
        ev.event.rrule = Some("FREQ=DAILY;COUNT=3".into());
        let wednesday = timed(0, 2, 9, 0, 10, 0).event.when;
        ev.event.exceptions.moved = vec![Moved {
            original: occurrence_key(&wednesday, &ev.event.when).unwrap(),
            when: timed(0, 2, 15, 0, 16, 0).event.when,
            title: "own".into(),
            location: "Room 9".into(),
            description: String::new(),
        }];
        let cals = [Calendar {
            id: 1,
            name: "Work".into(),
            color: String::new(),
            is_default: true,
            read_only: false,
        }];
        let (boxes, _) = layout(&[ev], &[], &cals, monday(), 7);
        let got: Vec<(usize, f32, &str, bool)> = boxes
            .iter()
            .map(|b| (b.day, b.start_h, b.title.as_str(), b.editable))
            .collect();
        assert_eq!(
            got,
            [
                (1, 9.0, "e7 ↻", true),
                (2, 15.0, "own ↻", false),
                (3, 9.0, "e7 ↻", true)
            ]
        );
        assert!(boxes[1].subtitle.ends_with("Room 9"));
    }

    #[test]
    fn recurring_event_gets_a_box_per_occurrence() {
        let mut ev = timed(7, 1, 9, 0, 9, 15); // Tuesday 1 December
        ev.event.rrule = Some("FREQ=DAILY;COUNT=10".into());
        let (boxes, _) = layout(&[ev], &[], &[], monday(), 7);
        let days: Vec<usize> = boxes.iter().map(|b| b.day).collect();
        assert_eq!(days, [1, 2, 3, 4, 5, 6]);
        assert!(boxes.iter().all(|b| b.local_id == 7 && b.start_h == 9.0));
        // the next week has the remaining 4
        let (boxes, _) = layout(
            &[timed(7, 1, 9, 0, 9, 15)].map(|mut e| {
                e.event.rrule = Some("FREQ=DAILY;COUNT=10".into());
                e
            }),
            &[],
            &[],
            monday() + Duration::days(7),
            7,
        );
        assert_eq!(boxes.len(), 4);
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#3584e4"), (0x35, 0x84, 0xe4));
        assert_eq!(parse_color("fff"), (255, 255, 255));
        assert_eq!(parse_color("nope"), FALLBACK_COLOR);
        let mut ev = timed(1, 7, 9, 0, 10, 0).event;
        let cal = (1, 2, 3);
        assert_eq!(event_color(&ev, cal), cal, "none: the calendar's");
        ev.color = Some("#f97207".into());
        assert_eq!(event_color(&ev, cal), (0xf9, 0x72, 0x07));
        ev.color = Some("bogus".into());
        assert_eq!(event_color(&ev, cal), cal, "unreadable: the calendar's");
        assert_eq!(text_on((255, 255, 255)), (26, 26, 26));
    }
}
