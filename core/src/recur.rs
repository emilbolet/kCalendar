//! Recurring events: one stored row per series, occurrences expanded here, locally.
//!
//! Timed series are expanded in the event's own zone, so "every Monday 09:00 Europe/Copenhagen" stays at
//! 09:00 across daylight-saving changes. All-day series are expanded on plain dates.
//!
//! Occurrences deleted or changed on their own (here or in the web app) are applied from
//! `Event::exceptions`: deleted ones are left out, changed ones show at their own times (see
//! `moved_at` for their texts). `only_this` turns a change of one occurrence into an `OccurrenceOp`.

use std::str::FromStr;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use rrule::RRuleSet;

use crate::model::{occurrence_key, Event, Moved, OccurrenceOp, When};

/// The most occurrences one series yields for one window. A daily rule shows 7 in a week view.
const LIMIT: u16 = 1000;

/// The occurrences of `ev` that overlap the days `[from, to)`, where days are in `local` (the zone the
/// UI shows). A non-recurring event is its own single occurrence. A rule that cannot be read shows
/// the event once, at its own time, so nothing silently disappears.
pub fn occurrences<Z: TimeZone>(
    ev: &Event,
    from: NaiveDate,
    to: NaiveDate,
    local: &Z,
) -> Vec<When> {
    let (a, b) = (midnight(from, local), midnight(to, local));
    let overlaps = |w: &When| match w {
        When::Timed { start, end, .. } => start < &b && (end > &a || (start == end && start >= &a)),
        When::AllDay { start, end } => *start < to && *end > from,
    };
    let Some(rule) = ev.rrule.as_deref().filter(|r| !r.trim().is_empty()) else {
        return Some(ev.when.clone()).filter(overlaps).into_iter().collect();
    };
    match expand(&ev.when, rule, from, to, a, b) {
        Ok(all) => {
            let ex = &ev.exceptions;
            let changed = |w: &When| {
                occurrence_key(w, &ev.when).is_some_and(|k| {
                    ex.removed.contains(&k) || ex.moved.iter().any(|m| m.original == k)
                })
            };
            let mut out: Vec<When> = all
                .into_iter()
                .filter(|w| !changed(w))
                .chain(ex.moved.iter().map(|m| m.when.clone()))
                .filter(overlaps)
                .collect();
            out.sort_by_key(sort_key);
            out
        }
        Err(e) => {
            log::warn!("cannot expand {:?} ({rule}): {e:#}", ev.title);
            Some(ev.when.clone()).filter(overlaps).into_iter().collect()
        }
    }
}

/// The changed occurrence of `ev` that `occ` is, if it is one: it has its own title, place and notes.
pub fn moved_at<'a>(ev: &'a Event, occ: &When) -> Option<&'a Moved> {
    ev.exceptions.moved.iter().find(|m| &m.when == occ)
}

/// What `occ`, one occurrence of the series `ev`, would be as a single-occurrence change: deleted,
/// or (`Some(new)`) given the times `new`, keeping its own texts if it was changed before.
/// `None` when it cannot be named (a zone that cannot be read).
pub fn only_this(ev: &Event, occ: &When, new: Option<&When>) -> Option<OccurrenceOp> {
    let before = moved_at(ev, occ);
    let original = match before {
        Some(m) => m.original,
        None => occurrence_key(occ, &ev.when)?,
    };
    Some(match new {
        None => OccurrenceOp::Delete { original },
        Some(when) => OccurrenceOp::Change(Moved {
            original,
            when: when.clone(),
            title: before.map_or(ev.title.clone(), |m| m.title.clone()),
            location: before.map_or(ev.location.clone(), |m| m.location.clone()),
            description: before.map_or(ev.description.clone(), |m| m.description.clone()),
        }),
    })
}

fn sort_key(w: &When) -> DateTime<Utc> {
    match w {
        When::Timed { start, .. } => *start,
        When::AllDay { start, .. } => Utc.from_utc_datetime(&start.and_time(NaiveTime::MIN)),
    }
}

fn midnight<Z: TimeZone>(d: NaiveDate, zone: &Z) -> DateTime<Utc> {
    let t = d.and_time(NaiveTime::MIN);
    zone.from_local_datetime(&t)
        .earliest()
        // a zone that skips midnight (rare DST rules): an hour later exists
        .or_else(|| {
            zone.from_local_datetime(&(t + Duration::hours(1)))
                .earliest()
        })
        .map(|x| x.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&t))
}

fn expand(
    when: &When,
    rule: &str,
    from: NaiveDate,
    to: NaiveDate,
    a: DateTime<Utc>,
    b: DateTime<Utc>,
) -> Result<Vec<When>> {
    let utc = rrule::Tz::UTC;
    match when {
        When::Timed { start, end, tz } => {
            let zone: Tz = tz.parse().map_err(|e| anyhow!("time zone {tz:?}: {e}"))?;
            let dur = *end - *start;
            let wall = start.with_timezone(&zone).naive_local();
            let text = format!(
                "DTSTART;TZID={tz}:{}\nRRULE:{}",
                wall.format("%Y%m%dT%H%M%S"),
                normalise_until(rule, Some(&zone))
            );
            let set = RRuleSet::from_str(&text)?
                .after((a - dur).with_timezone(&utc))
                .before(b.with_timezone(&utc));
            Ok(set
                .all(LIMIT)
                .dates
                .into_iter()
                .map(|s| {
                    let s = s.with_timezone(&Utc);
                    When::Timed {
                        start: s,
                        end: s + dur,
                        tz: tz.clone(),
                    }
                })
                .collect())
        }
        When::AllDay { start, end } => {
            let days = *end - *start;
            let text = format!(
                "DTSTART:{}T000000Z\nRRULE:{}",
                start.format("%Y%m%d"),
                normalise_until(rule, None)
            );
            let at = |d: NaiveDate| Utc.from_utc_datetime(&d.and_time(NaiveTime::MIN));
            let set = RRuleSet::from_str(&text)?
                .after(at(from - days).with_timezone(&utc))
                .before(at(to).with_timezone(&utc));
            Ok(set
                .all(LIMIT)
                .dates
                .into_iter()
                .map(|s| {
                    let s = s.date_naive();
                    When::AllDay {
                        start: s,
                        end: s + days,
                    }
                })
                .collect())
        }
    }
}

/// RFC 5545 wants UNTIL in UTC when DTSTART has a zone, and servers are not strict about it. Makes
/// any UNTIL a UTC date-time: a bare date means the end of that day, a wall clock is read in `zone`
/// (timed series) or as UTC (all-day series, expanded on UTC midnights).
fn normalise_until(rule: &str, zone: Option<&Tz>) -> String {
    rule.trim()
        .trim_start_matches("RRULE:")
        .split(';')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let Some(v) = p
                .strip_prefix("UNTIL=")
                .or_else(|| p.strip_prefix("until="))
            else {
                return p.to_string();
            };
            if v.ends_with('Z') {
                return format!("UNTIL={v}");
            }
            let wall = if v.len() == 8 {
                NaiveDate::parse_from_str(v, "%Y%m%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(23, 59, 59))
            } else {
                chrono::NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()
            };
            let Some(wall) = wall else {
                return p.to_string(); // let the parser report it
            };
            let utc = match zone {
                Some(z) => z
                    .from_local_datetime(&wall)
                    .earliest()
                    .map(|t| t.with_timezone(&Utc).naive_utc())
                    .unwrap_or(wall),
                None => wall,
            };
            format!("UNTIL={}Z", utc.format("%Y%m%dT%H%M%S"))
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// "This and all later ones": the rule of `ev` ended just before the occurrence starting on
/// `occurrence_day` (a date in the event's own zone for timed events). COUNT is dropped; UNTIL is the
/// end of the previous day, written like the Infomaniak web app does (`UNTIL=YYYYMMDDT235959Z`).
/// Returns `None` when nothing would be left (the occurrence is the first one).
pub fn end_before(ev: &Event, occurrence_day: NaiveDate) -> Option<String> {
    let rule = ev.rrule.as_deref()?;
    let first_day = match &ev.when {
        When::Timed { start, tz, .. } => match tz.parse::<Tz>() {
            Ok(z) => start.with_timezone(&z).date_naive(),
            Err(_) => start.date_naive(),
        },
        When::AllDay { start, .. } => *start,
    };
    if occurrence_day <= first_day {
        return None;
    }
    let last = occurrence_day.pred_opt()?;
    let mut parts: Vec<String> = rule
        .trim()
        .trim_start_matches("RRULE:")
        .split(';')
        .filter(|p| {
            let k = p.split('=').next().unwrap_or_default().to_ascii_uppercase();
            !p.is_empty() && k != "COUNT" && k != "UNTIL"
        })
        .map(str::to_string)
        .collect();
    parts.push(format!("UNTIL={}T235959Z", last.format("%Y%m%d")));
    Some(parts.join(";"))
}

/// A series cut in two at one occurrence ("this and later"), see [`split`].
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    /// The series, now ending the day before the occurrence.
    pub before: Event,
    /// A new series (no server id yet) from the moved occurrence on.
    pub after: Event,
    /// The later occurrences deleted or changed on their own, for the new series: to queue once it
    /// is stored (a POST cannot carry them).
    pub after_ops: Vec<OccurrenceOp>,
}

/// "This and later" for the occurrence `occ` of the series `ev`, moved to `new`: the series ends the
/// day before (`end_before`) and a new one starts at the moved occurrence with the same rule (a
/// COUNT less the occurrences before), the later exceptions moved along by as much. The server
/// does the same for `scope: "next"` (docs/infomaniak-api.md). `None` for the first occurrence
/// (that is the whole series) or one that cannot be named.
pub fn split(ev: &Event, occ: &When, new: &When) -> Option<Split> {
    let original = match moved_at(ev, occ) {
        Some(m) => m.original,
        None => occurrence_key(occ, &ev.when)?,
    };
    let cut = original.date();
    let before_rule = end_before(ev, cut)?;
    // how far it moves, on the wall clock of the series' zone
    let (when, shift) = match (&ev.when, occ, new) {
        (When::Timed { tz, .. }, When::Timed { start: o, .. }, When::Timed { start, end, .. }) => {
            let z: Tz = tz.parse().ok()?;
            let shift = start.with_timezone(&z).naive_local() - o.with_timezone(&z).naive_local();
            let first = z
                .from_local_datetime(&(original + shift))
                .earliest()?
                .with_timezone(&Utc);
            let when = When::Timed {
                start: first,
                end: first + (*end - *start),
                tz: tz.clone(),
            };
            (when, shift)
        }
        (When::AllDay { .. }, When::AllDay { start: o, .. }, When::AllDay { start, end }) => {
            let shift = *start - *o;
            let first = cut + shift;
            let when = When::AllDay {
                start: first,
                end: first + (*end - *start),
            };
            (when, shift)
        }
        _ => return None,
    };
    let after_rule = rule_from(ev, cut)?;

    let mut before = ev.clone();
    before.rrule = Some(before_rule);
    before.exceptions.removed.retain(|r| r.date() < cut);
    before.exceptions.moved.retain(|m| m.original.date() < cut);

    let mut after = ev.clone();
    after.server_id = None;
    after.when = when;
    after.rrule = Some(after_rule);
    after.exceptions = Default::default();
    let mut after_ops: Vec<OccurrenceOp> = ev
        .exceptions
        .removed
        .iter()
        .filter(|r| r.date() >= cut)
        .map(|r| OccurrenceOp::Delete {
            original: *r + shift,
        })
        .collect();
    // the moved occurrence itself starts the new series
    after_ops.extend(
        ev.exceptions
            .moved
            .iter()
            .filter(|m| m.original.date() >= cut && m.original != original)
            .map(|m| {
                OccurrenceOp::Change(Moved {
                    original: m.original + shift,
                    ..m.clone()
                })
            }),
    );
    Some(Split {
        before,
        after,
        after_ops,
    })
}

/// The rule of `ev` for a series starting on `cut`: a COUNT less the occurrences before (deleted
/// ones count: they are still the rule's). `None` when none are left.
fn rule_from(ev: &Event, cut: NaiveDate) -> Option<String> {
    let rule = ev.rrule.as_deref()?.trim().trim_start_matches("RRULE:");
    let mut parts: Vec<String> = Vec::new();
    for p in rule.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        if !k.eq_ignore_ascii_case("COUNT") {
            parts.push(p.to_string());
            continue;
        }
        let count: usize = v.trim().parse().ok()?;
        let mut plain = ev.clone();
        plain.exceptions = Default::default();
        let (first, zone) = match &ev.when {
            When::Timed { start, tz, .. } => {
                let z: Tz = tz.parse().ok()?;
                (start.with_timezone(&z).date_naive(), z)
            }
            When::AllDay { start, .. } => (*start, Tz::UTC),
        };
        let done = occurrences(&plain, first, cut, &zone)
            .iter()
            .filter(|w| occurrence_key(w, &ev.when).is_some_and(|k| k.date() < cut))
            .count();
        let left = count.checked_sub(done).filter(|n| *n > 0)?;
        parts.push(format!("{k}={left}"));
    }
    Some(parts.join(";"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    fn cph() -> Tz {
        "Europe/Copenhagen".parse().unwrap()
    }

    /// A timed event at `h:m` wall clock in Copenhagen on 2026-`m`-`day`, lasting `mins`.
    fn timed(m: u32, day: u32, h: u32, mins: i64, rrule: Option<&str>) -> Event {
        let start = cph()
            .with_ymd_and_hms(2026, m, day, h, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        Event {
            server_id: Some(1),
            calendar_id: 1,
            title: "x".into(),
            description: String::new(),
            location: String::new(),
            when: When::Timed {
                start,
                end: start + Duration::minutes(mins),
                tz: "Europe/Copenhagen".into(),
            },
            rrule: rrule.map(str::to_string),
            meet_url: None,
            attendees: vec![],
            alarms: vec![],
            color: None,
            exceptions: Default::default(),
        }
    }

    fn all_day(start: NaiveDate, days: i64, rrule: &str) -> Event {
        Event {
            when: When::AllDay {
                start,
                end: start + Duration::days(days),
            },
            ..timed(1, 1, 0, 0, Some(rrule))
        }
    }

    /// Local wall-clock (Copenhagen) starts, as "MM-DD HH:MM".
    fn starts(ws: &[When]) -> Vec<String> {
        ws.iter()
            .map(|w| match w {
                When::Timed { start, .. } => start
                    .with_timezone(&cph())
                    .format("%m-%d %H:%M")
                    .to_string(),
                When::AllDay { start, .. } => start.format("%m-%d").to_string(),
            })
            .collect()
    }

    #[test]
    fn single_event_is_its_own_occurrence() {
        let ev = timed(12, 2, 10, 60, None);
        assert_eq!(
            starts(&occurrences(&ev, d(11, 30), d(12, 7), &cph())),
            ["12-02 10:00"]
        );
        assert!(occurrences(&ev, d(12, 7), d(12, 14), &cph()).is_empty());
    }

    #[test]
    fn weekly_by_day_in_one_week() {
        let ev = timed(11, 2, 7, 45, Some("FREQ=WEEKLY;BYDAY=MO,WE,FR"));
        assert_eq!(
            starts(&occurrences(&ev, d(11, 30), d(12, 7), &cph())),
            ["11-30 07:00", "12-02 07:00", "12-04 07:00"]
        );
    }

    #[test]
    fn wall_clock_survives_daylight_saving() {
        // Copenhagen leaves summer time on 25 October 2026: still 09:00 local afterwards.
        let ev = timed(10, 19, 9, 30, Some("FREQ=WEEKLY"));
        assert_eq!(
            starts(&occurrences(&ev, d(10, 19), d(11, 3), &cph())),
            ["10-19 09:00", "10-26 09:00", "11-02 09:00"]
        );
    }

    #[test]
    fn occurrence_running_into_the_window_is_included() {
        // daily 23:00 for 2 hours: Sunday's runs into Monday 30 Nov
        let ev = timed(11, 1, 23, 120, Some("FREQ=DAILY"));
        let got = starts(&occurrences(&ev, d(11, 30), d(12, 1), &cph()));
        assert_eq!(got, ["11-29 23:00", "11-30 23:00"]);
    }

    #[test]
    fn count_and_until_end_the_series() {
        let ev = timed(11, 30, 9, 15, Some("FREQ=DAILY;COUNT=3"));
        assert_eq!(occurrences(&ev, d(11, 30), d(12, 7), &cph()).len(), 3);
        // a date-only UNTIL (no Z), as some clients write it: includes that day
        let ev = timed(11, 30, 9, 15, Some("FREQ=DAILY;UNTIL=20261202"));
        assert_eq!(occurrences(&ev, d(11, 30), d(12, 7), &cph()).len(), 3);
        let ev = timed(11, 30, 9, 15, Some("FREQ=DAILY;UNTIL=20261202T235959Z"));
        assert_eq!(occurrences(&ev, d(11, 30), d(12, 7), &cph()).len(), 3);
    }

    #[test]
    fn all_day_series() {
        // a two-day event every week from Friday 4 December
        let ev = all_day(d(12, 4), 2, "FREQ=WEEKLY");
        let got = occurrences(&ev, d(12, 7), d(12, 14), &cph());
        // last week's Fri–Sat does not reach into this week; this week's does
        assert_eq!(
            got,
            [When::AllDay {
                start: d(12, 11),
                end: d(12, 13)
            }]
        );
        let ev = all_day(d(1, 1), 1, "FREQ=YEARLY");
        assert_eq!(
            starts(&occurrences(&ev, d(12, 28), d(12, 31), &cph())),
            Vec::<String>::new()
        );
    }

    #[test]
    fn bad_rule_shows_the_event_once() {
        let ev = timed(12, 2, 10, 60, Some("FREQ=SOMETIMES"));
        assert_eq!(
            starts(&occurrences(&ev, d(11, 30), d(12, 7), &cph())),
            ["12-02 10:00"]
        );
    }

    #[test]
    fn this_and_later_sets_until() {
        let ev = timed(11, 2, 7, 45, Some("FREQ=WEEKLY;BYDAY=MO,WE;COUNT=20"));
        let rule = end_before(&ev, d(12, 2)).unwrap();
        assert_eq!(rule, "FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261201T235959Z");
        let cut = Event {
            rrule: Some(rule),
            ..ev.clone()
        };
        assert_eq!(
            starts(&occurrences(&cut, d(11, 30), d(12, 7), &cph())),
            ["11-30 07:00"]
        );
        assert_eq!(
            end_before(&ev, d(11, 2)),
            None,
            "nothing left before the first"
        );
        assert_eq!(end_before(&timed(11, 2, 7, 45, None), d(12, 2)), None);
    }

    #[test]
    fn deleted_and_changed_occurrences() {
        use crate::model::{Exceptions, Moved};
        let mut ev = timed(12, 14, 10, 60, Some("FREQ=DAILY;COUNT=5"));
        let at = |day: u32, h: u32| d(12, day).and_hms_opt(h, 0, 0).unwrap();
        let moved = timed(12, 16, 16, 60, None).when;
        ev.exceptions = Exceptions {
            removed: vec![at(17, 10)],
            moved: vec![Moved {
                original: at(16, 10),
                when: moved.clone(),
                title: "moved".into(),
                location: String::new(),
                description: String::new(),
            }],
        };
        let week = occurrences(&ev, d(12, 14), d(12, 21), &cph());
        let hours: Vec<String> = week
            .iter()
            .map(|w| match w {
                When::Timed { start, .. } => {
                    start.with_timezone(&cph()).format("%d %H").to_string()
                }
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(hours, ["14 10", "15 10", "16 16", "18 10"]);
        assert_eq!(
            moved_at(&ev, &week[2]).map(|m| m.title.as_str()),
            Some("moved")
        );
        assert!(moved_at(&ev, &week[0]).is_none());
        // a changed occurrence shows on its new day even when its old day is outside the window
        let mut later = ev.clone();
        later.exceptions.moved[0].when = timed(12, 22, 9, 60, None).when;
        assert_eq!(occurrences(&later, d(12, 21), d(12, 28), &cph()).len(), 1);
        assert_eq!(occurrences(&later, d(12, 14), d(12, 21), &cph()).len(), 3);
    }

    #[test]
    fn deleted_occurrence_of_an_all_day_series() {
        let mut ev = all_day(d(12, 14), 1, "FREQ=DAILY;COUNT=3");
        ev.exceptions.removed = vec![d(12, 15).and_hms_opt(0, 0, 0).unwrap()];
        let got: Vec<When> = occurrences(&ev, d(12, 14), d(12, 21), &cph());
        assert_eq!(got.len(), 2);
        assert!(!got.contains(&When::AllDay {
            start: d(12, 15),
            end: d(12, 16)
        }));
    }

    #[test]
    fn only_this_names_the_occurrence_by_its_rule_start() {
        let ev = timed(12, 1, 10, 60, Some("FREQ=DAILY;COUNT=5"));
        let occs = occurrences(&ev, d(11, 30), d(12, 7), &cph());
        let wed = d(12, 2).and_hms_opt(10, 0, 0).unwrap();
        assert_eq!(
            only_this(&ev, &occs[1], None),
            Some(OccurrenceOp::Delete { original: wed })
        );
        // moved to 16:00 and retitled
        let later = timed(12, 2, 16, 60, None).when;
        let Some(OccurrenceOp::Change(m)) = only_this(&ev, &occs[1], Some(&later)) else {
            panic!("a change")
        };
        assert_eq!((m.original, &m.when, m.title.as_str()), (wed, &later, "x"));
        let mut ev2 = ev.clone();
        ev2.exceptions.moved.push(Moved {
            title: "own".into(),
            ..m
        });
        // the moved one, moved again: still named by the rule's start, keeps its own title
        let shown = occurrences(&ev2, d(11, 30), d(12, 7), &cph());
        assert_eq!(starts(&shown)[1], "12-02 16:00");
        let evening = timed(12, 2, 18, 60, None).when;
        let Some(OccurrenceOp::Change(m)) = only_this(&ev2, &shown[1], Some(&evening)) else {
            panic!("a change")
        };
        assert_eq!((m.original, m.title.as_str()), (wed, "own"));
    }

    #[test]
    fn split_this_and_later() {
        // daily 10:00, 5 times from Tuesday 1 December; Thursday deleted, Friday moved to 16:00
        let mut ev = timed(12, 1, 10, 60, Some("FREQ=DAILY;COUNT=5"));
        ev.exceptions
            .removed
            .push(d(12, 3).and_hms_opt(10, 0, 0).unwrap());
        let friday = timed(12, 4, 16, 60, None).when;
        ev.exceptions.moved.push(Moved {
            original: d(12, 4).and_hms_opt(10, 0, 0).unwrap(),
            when: friday.clone(),
            title: "own".into(),
            location: String::new(),
            description: String::new(),
        });
        let occs = occurrences(&ev, d(11, 30), d(12, 7), &cph());
        assert_eq!(
            starts(&occs),
            ["12-01 10:00", "12-02 10:00", "12-04 16:00", "12-05 10:00"]
        );
        assert!(
            split(&ev, &occs[0], &timed(12, 1, 12, 60, None).when).is_none(),
            "the first: all"
        );

        // Wednesday and later two hours later
        let sp = split(&ev, &occs[1], &timed(12, 2, 12, 60, None).when).unwrap();
        assert_eq!(
            sp.before.rrule.as_deref(),
            Some("FREQ=DAILY;UNTIL=20261201T235959Z")
        );
        assert!(
            sp.before.exceptions.is_empty(),
            "the later exceptions go with the new series"
        );
        assert_eq!(
            starts(&occurrences(&sp.before, d(11, 30), d(12, 7), &cph())),
            ["12-01 10:00"]
        );
        assert_eq!(sp.after.server_id, None);
        assert_eq!(sp.after.rrule.as_deref(), Some("FREQ=DAILY;COUNT=4"));
        let mut after = sp.after.clone();
        for op in &sp.after_ops {
            after.exceptions.apply(op);
        }
        assert_eq!(
            starts(&occurrences(&after, d(11, 30), d(12, 7), &cph())),
            ["12-02 12:00", "12-04 16:00", "12-05 12:00"],
            "Thursday still deleted, Friday still at its own time"
        );
        assert_eq!(after.exceptions.moved[0].title, "own");
    }
}
