//! Month view layout without Slint types: which chips go in which day cell, in what order.

use std::collections::HashMap;

use chrono::{Duration, Local, NaiveDate, NaiveTime};
use kcalendar_core::model::{Calendar, When};
use kcalendar_core::recur;
use kcalendar_core::store::{StoredEvent, StoredTask};

use crate::week::{event_color, parse_color, FALLBACK_COLOR};

#[derive(Debug, Clone, PartialEq)]
pub struct Chip {
    pub local_id: i64,
    /// Index of the day cell, 0 = the first day shown.
    pub cell: usize,
    /// Position within the cell (0 first); and how many chips the cell has.
    pub index: usize,
    pub count: usize,
    pub title: String,
    /// Start time for timed events ("09:30"); empty for all-day and multi-day ones.
    pub time: String,
    /// Shown as a coloured bar (all-day, or 24 hours and longer) rather than a dot and a time.
    pub long: bool,
    pub color: (u8, u8, u8),
    pub dirty: bool,
    /// Infomaniak refused its last change.
    pub error: bool,
    /// In a writable calendar: it can be dragged to another day.
    pub editable: bool,
    pub occurrence: When,
    /// A task due that day (`local_id` is the task's), not an event.
    pub task: bool,
}

/// Chips for `ndays` days from `first`, in local time. Each day an event touches gets a chip; long
/// events come first in a cell, then the rest by start time.
pub fn layout(
    events: &[StoredEvent],
    tasks: &[&StoredTask],
    cals: &[Calendar],
    first: NaiveDate,
    ndays: usize,
) -> Vec<Chip> {
    let colors: HashMap<i64, (u8, u8, u8)> =
        cals.iter().map(|c| (c.id, parse_color(&c.color))).collect();
    let writable = crate::week::writable_ids(cals);
    let last = first + Duration::days(ndays as i64);
    // (cell, long first, start, longer first) sort key with the chip
    let mut chips: Vec<((usize, bool, chrono::NaiveDateTime, i64), Chip)> = Vec::new();

    for row in events {
        let ev = &row.event;
        let color = event_color(
            ev,
            colors
                .get(&ev.calendar_id)
                .copied()
                .unwrap_or(FALLBACK_COLOR),
        );
        let title_of = |text: &str| {
            let title = if text.trim().is_empty() {
                "(no title)".to_string()
            } else {
                text.to_string()
            };
            if ev.meet_url.is_some() {
                format!("🎥\u{a0}{title}")
            } else {
                title
            }
        };
        for when in recur::occurrences(ev, first, last, &Local) {
            // an occurrence changed elsewhere has its own title; a drag would move the whole series
            let moved = recur::moved_at(ev, &when);
            let title = title_of(moved.map_or(&ev.title, |m| &m.title));
            let (s, e, long) = match &when {
                When::Timed { start, end, .. } => {
                    let s = start.with_timezone(&Local).naive_local();
                    let e = end.with_timezone(&Local).naive_local();
                    (s, e, e - s >= Duration::hours(24))
                }
                When::AllDay { start, end } => (
                    start.and_time(NaiveTime::MIN),
                    end.and_time(NaiveTime::MIN),
                    true,
                ),
            };
            // the days it touches; an end at midnight does not touch that day
            let last_day = if e > s {
                (e - Duration::seconds(1)).date()
            } else {
                s.date()
            };
            let mut day = s.date().max(first);
            while day <= last_day && day < last {
                let cell = (day - first).num_days() as usize;
                chips.push((
                    (cell, !long, s, -(e - s).num_minutes()),
                    Chip {
                        local_id: row.local_id,
                        cell,
                        index: 0,
                        count: 0,
                        title: title.clone(),
                        time: if long {
                            String::new()
                        } else {
                            s.format("%H:%M").to_string()
                        },
                        long,
                        color,
                        dirty: row.dirty,
                        error: row.error.is_some(),
                        editable: writable.contains(&ev.calendar_id) && moved.is_none(),
                        occurrence: when.clone(),
                        task: false,
                    },
                ));
                day += Duration::days(1);
            }
        }
    }
    // tasks on their due day, after the day's all-day events
    for (cell, t) in crate::tasks::due_in(tasks, first, ndays) {
        let due = first + Duration::days(cell as i64);
        chips.push((
            (cell, false, due.and_time(NaiveTime::MIN), 0),
            Chip {
                local_id: t.local_id,
                cell,
                index: 0,
                count: 0,
                title: crate::tasks::chip_title(&t),
                time: String::new(),
                long: true,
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
            },
        ));
    }
    chips.sort_by_key(|(key, _)| *key);
    let mut per_cell = vec![0usize; ndays];
    for (_, c) in &chips {
        per_cell[c.cell] += 1;
    }
    let mut seen = vec![0usize; ndays];
    chips
        .into_iter()
        .map(|(_, mut c)| {
            c.index = seen[c.cell];
            c.count = per_cell[c.cell];
            seen[c.cell] += 1;
            c
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use kcalendar_core::model::Event;

    fn row(local_id: i64, when: When, rrule: Option<&str>) -> StoredEvent {
        StoredEvent {
            local_id,
            event: Event {
                server_id: None,
                calendar_id: 1,
                title: format!("e{local_id}"),
                description: String::new(),
                location: String::new(),
                when,
                rrule: rrule.map(str::to_string),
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

    fn timed(day: u32, h0: u32, h1: u32) -> When {
        let at = |d, h| {
            Local
                .with_ymd_and_hms(2026, 12, d, h, 0, 0)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        When::Timed {
            start: at(day, h0),
            end: at(day, h1),
            tz: "UTC".into(),
        }
    }

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    #[test]
    fn chips_per_day_long_ones_first() {
        let first = d(11, 30);
        let evs = [
            row(1, timed(2, 14, 15), None),
            row(2, timed(2, 9, 10), None),
            row(
                3,
                When::AllDay {
                    start: d(12, 2),
                    end: d(12, 4),
                },
                None,
            ),
        ];
        let chips = layout(&evs, &[], &[], first, 42);
        let wed: Vec<(i64, usize, usize, &str)> = chips
            .iter()
            .filter(|c| c.cell == 2)
            .map(|c| (c.local_id, c.index, c.count, c.time.as_str()))
            .collect();
        assert_eq!(wed, [(3, 0, 3, ""), (2, 1, 3, "09:00"), (1, 2, 3, "14:00")]);
        // the all-day event also covers Thursday, not Friday (exclusive end)
        let cells: Vec<usize> = chips
            .iter()
            .filter(|c| c.local_id == 3)
            .map(|c| c.cell)
            .collect();
        assert_eq!(cells, [2, 3]);
    }

    #[test]
    fn repeating_event_in_every_cell() {
        let evs = [row(1, timed(1, 9, 10), Some("FREQ=WEEKLY"))];
        let chips = layout(&evs, &[], &[], d(11, 30), 42);
        let cells: Vec<usize> = chips.iter().map(|c| c.cell).collect();
        // Tuesdays 1, 8, 15, 22, 29 December and 5 January
        assert_eq!(cells, [1, 8, 15, 22, 29, 36]);
    }
}
