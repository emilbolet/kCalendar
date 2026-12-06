//! Which view is shown and for which date: the range it covers, stepping, its title.

use chrono::{Datelike, Duration, Months, NaiveDate};

use crate::week::monday_of;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Day,
    WorkWeek,
    Week,
    Month,
}

impl View {
    /// The order of the toolbar buttons (Slint gets the index).
    pub fn index(self) -> i32 {
        match self {
            View::Day => 0,
            View::WorkWeek => 1,
            View::Week => 2,
            View::Month => 3,
        }
    }

    /// The name kept in the settings.
    pub fn name(self) -> &'static str {
        match self {
            View::Day => "day",
            View::WorkWeek => "work-week",
            View::Week => "week",
            View::Month => "month",
        }
    }

    /// Back from `name()`; anything else is the week view.
    pub fn from_name(name: &str) -> View {
        [View::Day, View::WorkWeek, View::Month]
            .into_iter()
            .find(|v| v.name() == name)
            .unwrap_or(View::Week)
    }

    pub fn from_index(i: i32) -> View {
        match i {
            0 => View::Day,
            1 => View::WorkWeek,
            3 => View::Month,
            _ => View::Week,
        }
    }
}

/// Days a month view shows: six whole weeks, so every month fits.
pub const MONTH_DAYS: usize = 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nav {
    pub view: View,
    /// A date inside what is shown; stays put when switching views.
    pub anchor: NaiveDate,
}

impl Nav {
    /// First day shown and the number of days.
    pub fn range(&self) -> (NaiveDate, usize) {
        match self.view {
            View::Day => (self.anchor, 1),
            View::WorkWeek => (monday_of(self.anchor), 5),
            View::Week => (monday_of(self.anchor), 7),
            View::Month => (monday_of(first_of_month(self.anchor)), MONTH_DAYS),
        }
    }

    /// One page back (`-1`) or forward (`1`).
    pub fn step(&mut self, direction: i32) {
        self.anchor = match self.view {
            View::Day => self.anchor + Duration::days(direction as i64),
            View::WorkWeek | View::Week => self.anchor + Duration::days(7 * direction as i64),
            View::Month => {
                let first = first_of_month(self.anchor);
                if direction >= 0 {
                    first + Months::new(direction as u32)
                } else {
                    first - Months::new(direction.unsigned_abs())
                }
            }
        };
    }

    pub fn title(&self) -> String {
        let (first, n) = self.range();
        match self.view {
            View::Day => first.format("%A %-d %B %Y").to_string(),
            View::Month => self.anchor.format("%B %Y").to_string(),
            View::WorkWeek | View::Week => {
                let last = first + Duration::days(n as i64 - 1);
                let week = first.iso_week().week();
                if first.month() == last.month() {
                    format!("{} {} · week {week}", first.format("%B"), first.year())
                } else if first.year() == last.year() {
                    format!(
                        "{} – {} {} · week {week}",
                        first.format("%b"),
                        last.format("%b"),
                        last.year()
                    )
                } else {
                    format!(
                        "{} {} – {} {} · week {week}",
                        first.format("%b"),
                        first.year(),
                        last.format("%b"),
                        last.year()
                    )
                }
            }
        }
    }

    /// Whether `d` is in the month a month view is about (the other days are greyed).
    pub fn in_focus_month(&self, d: NaiveDate) -> bool {
        d.year() == self.anchor.year() && d.month() == self.anchor.month()
    }
}

pub fn first_of_month(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap_or(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn nav(view: View, anchor: NaiveDate) -> Nav {
        Nav { view, anchor }
    }

    #[test]
    fn ranges() {
        let wed = d(2026, 12, 2);
        assert_eq!(nav(View::Day, wed).range(), (wed, 1));
        assert_eq!(nav(View::WorkWeek, wed).range(), (d(2026, 11, 30), 5));
        assert_eq!(nav(View::Week, wed).range(), (d(2026, 11, 30), 7));
        // December 2026 starts on a Tuesday: the grid starts on Monday 30 November
        assert_eq!(nav(View::Month, wed).range(), (d(2026, 11, 30), 42));
        // February 2027 starts on a Monday
        assert_eq!(
            nav(View::Month, d(2027, 2, 14)).range(),
            (d(2027, 2, 1), 42)
        );
    }

    #[test]
    fn names_round_trip() {
        for v in [View::Day, View::WorkWeek, View::Week, View::Month] {
            assert_eq!(View::from_name(v.name()), v);
            assert_eq!(View::from_index(v.index()), v);
        }
        assert_eq!(View::from_name(""), View::Week);
        assert_eq!(View::from_name("year"), View::Week);
    }

    #[test]
    fn stepping() {
        let mut n = nav(View::Day, d(2026, 12, 31));
        n.step(1);
        assert_eq!(n.anchor, d(2027, 1, 1));
        n.view = View::Week;
        n.step(-1);
        assert_eq!(n.anchor, d(2026, 12, 25));
        n.view = View::Month;
        n.step(1);
        assert_eq!(n.anchor, d(2027, 1, 1));
        n.step(-2);
        assert_eq!(n.anchor, d(2026, 11, 1));
        // from 31 January, one month on is February, not March
        let mut n = nav(View::Month, d(2027, 1, 31));
        n.step(1);
        assert_eq!(n.anchor, d(2027, 2, 1));
    }

    #[test]
    fn titles() {
        assert_eq!(
            nav(View::Week, d(2026, 12, 7)).title(),
            "December 2026 · week 50"
        );
        assert_eq!(
            nav(View::Week, d(2026, 12, 2)).title(),
            "Nov – Dec 2026 · week 49"
        );
        assert_eq!(
            nav(View::WorkWeek, d(2026, 12, 2)).title(),
            "Nov – Dec 2026 · week 49"
        );
        assert_eq!(
            nav(View::WorkWeek, d(2027, 3, 31)).title(),
            "Mar – Apr 2027 · week 13"
        );
        assert_eq!(
            nav(View::Day, d(2026, 12, 2)).title(),
            "Wednesday 2 December 2026"
        );
        assert_eq!(nav(View::Month, d(2026, 12, 2)).title(), "December 2026");
    }
}
