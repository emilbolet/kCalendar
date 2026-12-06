//! The mini calendar: one month as six weeks from Monday, with ISO week numbers.

use chrono::{Datelike, Duration, NaiveDate};

use crate::view::first_of_month;
use crate::week::monday_of;

#[derive(Debug, Clone, PartialEq)]
pub struct MiniCell {
    pub date: NaiveDate,
    pub in_month: bool,
    pub today: bool,
    /// Inside the range the main view shows (or the date being picked).
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MiniMonth {
    /// "December 2026"
    pub title: String,
    /// 42 days, Monday first.
    pub days: Vec<MiniCell>,
    /// ISO week number of each of the six rows.
    pub weeks: Vec<u32>,
}

/// The month containing `month`, marking `today` and the `selected` days `[from, from + n)`.
pub fn month(month: NaiveDate, today: NaiveDate, from: NaiveDate, n: usize) -> MiniMonth {
    let first = monday_of(first_of_month(month));
    let to = from + Duration::days(n as i64);
    let days = (0..42)
        .map(|i| {
            let date = first + Duration::days(i);
            MiniCell {
                date,
                in_month: date.month() == month.month(),
                today: date == today,
                selected: date >= from && date < to,
            }
        })
        .collect();
    MiniMonth {
        title: month.format("%B %Y").to_string(),
        days,
        weeks: (0..6)
            .map(|r| (first + Duration::days(7 * r)).iso_week().week())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn december_2026() {
        let m = month(d(2026, 12, 15), d(2026, 12, 5), d(2026, 11, 30), 7);
        assert_eq!(m.title, "December 2026");
        assert_eq!(m.days.len(), 42);
        assert_eq!(m.days[0].date, d(2026, 11, 30));
        assert!(!m.days[0].in_month && m.days[1].in_month);
        assert!(m.days[5].today);
        let selected: Vec<_> = m
            .days
            .iter()
            .filter(|x| x.selected)
            .map(|x| x.date)
            .collect();
        assert_eq!(selected.len(), 7);
        assert_eq!(m.weeks, [49, 50, 51, 52, 53, 1]);
    }
}
