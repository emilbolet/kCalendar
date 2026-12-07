//! The tasks list in the sidebar and the tasks shown on their due day, without Slint types.

use chrono::{Datelike, Duration, NaiveDate};
use kcalendar_core::model::Calendar;
use kcalendar_core::store::StoredTask;
use kcalendar_core::task::{Task, PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL};

use crate::week::{parse_color, writable_ids, FALLBACK_COLOR};

/// One line of the sidebar list.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub local_id: i64,
    pub title: String,
    /// "Today", "Tomorrow", "Fri", "9 Jan", "" without a due day
    pub due: String,
    /// Due before today and not done: shown in red.
    pub overdue: bool,
    pub done: bool,
    pub color: (u8, u8, u8),
    /// In a writable calendar: can be ticked off and edited.
    pub editable: bool,
    /// The server refused its last change.
    pub error: bool,
}

/// The priority choice (0 High, 1 Normal, 2 Low) for a priority 1-9 (iCalendar: 1 highest, 0 none);
/// 5 is the web app's default.
pub fn priority_index(priority: i32) -> i32 {
    match priority {
        1..=4 => 0,
        6.. => 2,
        _ => 1,
    }
}

/// Back from the choice: the values the web app writes.
pub fn priority_of(index: i32) -> i32 {
    match index {
        0 => PRIORITY_HIGH,
        2 => PRIORITY_LOW,
        _ => PRIORITY_NORMAL,
    }
}

/// The tasks to show: not in a hidden calendar, and done ones only when asked for.
pub fn visible(
    tasks: &[StoredTask],
    hidden: impl Fn(i64) -> bool,
    show_done: bool,
) -> Vec<&StoredTask> {
    tasks
        .iter()
        .filter(|t| !hidden(t.task.calendar_id) && (show_done || !t.task.done))
        .collect()
}

/// The sidebar list: open tasks by due day (none last), priority and title; done ones at the end.
pub fn rows(tasks: &[&StoredTask], cals: &[Calendar], today: NaiveDate) -> Vec<Row> {
    let writable = writable_ids(cals);
    let mut sorted: Vec<&StoredTask> = tasks.to_vec();
    sorted.sort_by_key(|t| (t.task.done, t.task.order_key()));
    sorted
        .into_iter()
        .map(|t| Row {
            local_id: t.local_id,
            title: if t.task.title.trim().is_empty() {
                "(no title)".into()
            } else {
                t.task.title.clone()
            },
            due: t.task.due.map(|d| due_label(d, today)).unwrap_or_default(),
            overdue: !t.task.done && t.task.due.is_some_and(|d| d < today),
            done: t.task.done,
            color: cals
                .iter()
                .find(|c| c.id == t.task.calendar_id)
                .map(|c| parse_color(&c.color))
                .unwrap_or(FALLBACK_COLOR),
            editable: writable.contains(&t.task.calendar_id),
            error: t.error.is_some(),
        })
        .collect()
}

/// How a due day reads next to a task.
pub fn due_label(due: NaiveDate, today: NaiveDate) -> String {
    match (due - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        2..=6 => due.format("%a").to_string(),
        _ if due.year() == today.year() => due.format("%-d %b").to_string(),
        _ => due.format("%-d %b %Y").to_string(),
    }
}

/// A task's chip title in the grid: a box to tick, then its title.
pub fn chip_title(t: &StoredTask) -> String {
    let title = if t.task.title.trim().is_empty() {
        "(no title)"
    } else {
        t.task.title.as_str()
    };
    format!("{}\u{a0}{title}", if t.task.done { "■" } else { "□" })
}

/// The tasks due in `[first, first + ndays)`, with their day index.
pub fn due_in(tasks: &[&StoredTask], first: NaiveDate, ndays: usize) -> Vec<(usize, StoredTask)> {
    let last = first + Duration::days(ndays as i64);
    tasks
        .iter()
        .filter_map(|t| {
            let d = t.task.due?;
            (d >= first && d < last).then(|| ((d - first).num_days() as usize, (*t).clone()))
        })
        .collect()
}

/// `task` dragged `days` days on in a view: its due day moves; `None` when nothing changes.
pub fn moved(task: &Task, days: i64) -> Option<Task> {
    let due = task.due?;
    (days != 0).then(|| {
        let mut t = task.clone();
        t.due = Some(due + Duration::days(days));
        t
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    fn stored(id: i64, title: &str, due: Option<NaiveDate>, done: bool, cal: i64) -> StoredTask {
        let mut task = Task::new(cal);
        task.title = title.into();
        task.due = due;
        task.set_done(done);
        StoredTask {
            local_id: id,
            task,
            server_raw: None,
            dirty: false,
            deleted: false,
            error: None,
        }
    }

    fn cals() -> Vec<Calendar> {
        vec![
            Calendar {
                id: 1,
                name: "Personal".into(),
                color: "#3584e4".into(),
                is_default: true,
                read_only: false,
            },
            Calendar {
                id: 2,
                name: "Shared".into(),
                color: "#e66100".into(),
                is_default: false,
                read_only: true,
            },
        ]
    }

    #[test]
    fn dragging_moves_the_due_day() {
        let t = stored(1, "Pay", Some(d(12, 7)), false, 1).task;
        assert_eq!(moved(&t, 3).unwrap().due, Some(d(12, 10)));
        assert_eq!(moved(&t, -7).unwrap().due, Some(d(11, 30)));
        assert!(moved(&t, 0).is_none());
        let undated = stored(2, "Some day", None, false, 1).task;
        assert!(moved(&undated, 1).is_none());

        // its chip drags only in a writable calendar
        let all = [
            stored(1, "Pay", Some(d(12, 7)), false, 1),
            stored(2, "Shared", Some(d(12, 8)), false, 2),
        ];
        let shown: Vec<&StoredTask> = all.iter().collect();
        let (_, boxes) = crate::week::layout(&[], &shown, &cals(), d(12, 7), 7);
        let got: Vec<(i64, bool, bool)> = boxes
            .iter()
            .map(|b| (b.local_id, b.task, b.editable))
            .collect();
        assert_eq!(got, [(1, true, true), (2, true, false)]);
        let chips = crate::month::layout(&[], &shown, &cals(), d(12, 7), 7);
        let got: Vec<(i64, bool)> = chips.iter().map(|c| (c.local_id, c.editable)).collect();
        assert_eq!(got, [(1, true), (2, false)]);
    }

    #[test]
    fn priorities() {
        for (p, i) in [(1, 0), (3, 0), (5, 1), (0, 1), (6, 2), (9, 2)] {
            assert_eq!(priority_index(p), i, "{p}");
        }
        for i in 0..3 {
            assert_eq!(priority_index(priority_of(i)), i);
        }
    }

    #[test]
    fn due_labels() {
        let today = d(12, 6); // a Sunday
        assert_eq!(due_label(today, today), "Today");
        assert_eq!(due_label(d(12, 7), today), "Tomorrow");
        assert_eq!(due_label(d(12, 5), today), "Yesterday");
        assert_eq!(due_label(d(12, 9), today), "Wed");
        assert_eq!(due_label(d(12, 13), today), "13 Dec");
        assert_eq!(due_label(d(11, 2), today), "2 Nov");
        assert_eq!(
            due_label(NaiveDate::from_ymd_opt(2027, 1, 4).unwrap(), today),
            "4 Jan 2027"
        );
    }

    #[test]
    fn list_order_and_flags() {
        let today = d(12, 6);
        let all = vec![
            stored(1, "Undated", None, false, 1),
            stored(2, "Later", Some(d(12, 20)), false, 1),
            stored(3, "Late", Some(d(12, 1)), false, 1),
            stored(4, "Done late", Some(d(12, 1)), true, 1),
            stored(5, "Shared", Some(d(12, 7)), false, 2),
            stored(6, "Hidden", Some(d(12, 7)), false, 3),
        ];
        let shown = visible(&all, |c| c == 3, false);
        let r = rows(&shown, &cals(), today);
        let titles: Vec<&str> = r.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Late", "Shared", "Later", "Undated"]);
        assert!(r[0].overdue && !r[1].overdue);
        assert!(!r[1].editable, "a read-only calendar");

        let shown = visible(&all, |c| c == 3, true);
        let r = rows(&shown, &cals(), today);
        assert_eq!(r.last().unwrap().title, "Done late", "done ones last");
        assert!(!r.last().unwrap().overdue, "done is never late");

        let week = due_in(&shown, d(11, 30), 7);
        let mut got: Vec<(usize, &str)> = week
            .iter()
            .map(|(i, t)| (*i, t.task.title.as_str()))
            .collect();
        got.sort();
        // 30 Nov to 6 Dec: both due on 1 December; "Shared" (7 Dec) is the week after
        assert_eq!(got, [(1, "Done late"), (1, "Late")]);
    }
}
