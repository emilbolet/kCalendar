//! What the event details card shows, without Slint types, so it is testable.

use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone};
use kcalendar_core::model::{Alarm, Calendar, When};
use kcalendar_core::reminders;
use kcalendar_core::store::StoredEvent;

/// One line per participant.
#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub symbol: &'static str,
    pub name: String,
    /// "accepted", "maybe", ... plus "organizer" when so.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    pub title: String,
    pub color: (u8, u8, u8),
    pub when: String,
    /// "Repeats every week on Mon, Wed", empty when it does not repeat.
    pub repeat: String,
    pub calendar: String,
    /// "Reminder: 10 minutes before (default)", empty when there is none.
    pub reminder: String,
    pub location: String,
    pub meet_url: String,
    pub people: Vec<Person>,
    pub description: String,
    /// "Saved on this computer – waiting to sync", or the server's refusal.
    pub status: String,
    pub status_is_error: bool,
    pub can_edit: bool,
    /// The last change was refused: offer to throw it away.
    pub can_discard: bool,
    pub recurring: bool,
    /// "This and all later ones" makes sense: the occurrence is not the first of the series.
    pub can_end_series_here: bool,
    /// On delete: "Tell the 2 participants by e-mail", empty when there is nobody to tell.
    pub notify_label: String,
}

/// The delete question's checkbox: everyone but the organizer (that is you, or the one who would send).
pub fn notify_label(attendees: &[kcalendar_core::model::Attendee]) -> String {
    match attendees
        .iter()
        .filter(|a| !a.organizer && !a.address.is_empty())
        .count()
    {
        0 => String::new(),
        1 => "Tell the participant by e-mail".into(),
        n => format!("Tell the {n} participants by e-mail"),
    }
}

/// Lines of description shown before "…".
const DESCRIPTION_LINES: usize = 8;

pub fn details(
    row: &StoredEvent,
    occurrence: &When,
    cals: &[Calendar],
    color: (u8, u8, u8),
) -> Details {
    let mut d = details_in(row, occurrence, cals, color, &Local);
    d.reminder = reminder_text(&row.event.alarms);
    d
}

/// The card's reminder line: "Reminder: 10 minutes before", "Reminders: at the start, 1 day
/// before by e-mail"; empty without any.
pub fn reminder_text(alarms: &[Alarm]) -> String {
    let mut sorted: Vec<&Alarm> = alarms.iter().collect();
    sorted.sort_by_key(|a| a.minutes);
    let parts: Vec<String> = sorted
        .iter()
        .map(|a| {
            let s = reminders::describe(a);
            match s.strip_prefix("At the start") {
                Some(rest) => format!("at the start{rest}"),
                None => s,
            }
        })
        .collect();
    match parts.len() {
        0 => String::new(),
        1 => format!("Reminder: {}", parts[0]),
        _ => format!("Reminders: {}", parts.join(", ")),
    }
}

/// [`details`] in a given zone (tests use a fixed one).
pub fn details_in<Z: TimeZone>(
    row: &StoredEvent,
    occurrence: &When,
    cals: &[Calendar],
    color: (u8, u8, u8),
    zone: &Z,
) -> Details
where
    Z::Offset: std::fmt::Display,
{
    let ev = &row.event;
    let cal = cals.iter().find(|c| c.id == ev.calendar_id);
    // an occurrence changed on its own elsewhere (the web app): its own texts
    let moved = kcalendar_core::recur::moved_at(ev, occurrence);
    let title = moved.map_or(&ev.title, |m| &m.title);
    let location = moved.map_or(&ev.location, |m| &m.location);
    let description = moved.map_or(&ev.description, |m| &m.description);
    let (status, status_is_error) = match (&row.error, row.dirty) {
        (Some(e), _) => (format!("⚠ Infomaniak refused the last change: {e}"), true),
        (None, true) => (
            "Saved on this computer – waiting to sync".to_string(),
            false,
        ),
        _ if moved.is_some() => (
            "This occurrence was changed on its own in Infomaniak. Edit and Delete here act on \
             the whole series."
                .to_string(),
            false,
        ),
        _ => (String::new(), false),
    };
    Details {
        title: if title.trim().is_empty() {
            "(no title)".into()
        } else {
            title.clone()
        },
        color,
        when: when_text(occurrence, zone),
        repeat: ev.rrule.as_deref().map(describe_rule).unwrap_or_default(),
        calendar: cal.map(|c| c.display_name()).unwrap_or_default(),
        reminder: String::new(),
        location: location.trim().to_string(),
        // only a link that is safe to open gets the Join button
        meet_url: ev
            .meet_url
            .as_deref()
            .and_then(kcalendar_core::model::meet_link)
            .unwrap_or_default()
            .to_string(),
        people: ev
            .attendees
            .iter()
            .filter(|a| !a.address.is_empty())
            .map(|a| {
                let (symbol, word) = state_label(&a.state);
                let mut note = word.to_string();
                if a.organizer {
                    note = if note.is_empty() {
                        "organizer".into()
                    } else {
                        format!("organizer, {note}")
                    };
                }
                Person {
                    symbol,
                    name: a.name.clone().unwrap_or_else(|| a.address.clone()),
                    note,
                }
            })
            .collect(),
        description: short_description(description),
        status,
        status_is_error,
        can_edit: cal.is_some_and(|c| !c.read_only),
        can_discard: row.error.is_some(),
        recurring: ev.is_recurring(),
        can_end_series_here: ev.is_recurring()
            && moved.is_none()
            && starts_later(occurrence, &ev.when),
        notify_label: notify_label(&ev.attendees),
    }
}

/// The day an occurrence starts on, in the event's own zone (what `recur::end_before` wants).
pub fn occurrence_day(occ: &When) -> NaiveDate {
    match occ {
        When::AllDay { start, .. } => *start,
        When::Timed { start, tz, .. } => match tz.parse::<chrono_tz::Tz>() {
            Ok(z) => start.with_timezone(&z).date_naive(),
            Err(_) => start.date_naive(),
        },
    }
}

fn starts_later(occ: &When, series: &When) -> bool {
    match (occ, series) {
        (When::Timed { start: a, .. }, When::Timed { start: b, .. }) => a > b,
        (When::AllDay { start: a, .. }, When::AllDay { start: b, .. }) => a > b,
        _ => false,
    }
}

pub fn state_label(state: &str) -> (&'static str, &'static str) {
    match state.to_ascii_uppercase().as_str() {
        "ACCEPTED" => ("✔", "accepted"),
        "DECLINED" => ("✘", "declined"),
        "TENTATIVE" => ("?", "maybe"),
        "NEEDS-ACTION" => ("…", "no answer yet"),
        "DELEGATED" => ("→", "delegated"),
        _ => ("•", ""),
    }
}

fn short_description(text: &str) -> String {
    let text = text.trim();
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > DESCRIPTION_LINES {
        format!("{} …", lines[..DESCRIPTION_LINES].join("\n"))
    } else {
        text.to_string()
    }
}

/// The date and time of one occurrence, in `zone`:
/// "Wednesday 2 December 2026\n16:00 – 17:00", or "Fri 4 Dec – Sat 5 Dec 2026 · all day".
pub fn when_text<Z: TimeZone>(occ: &When, zone: &Z) -> String
where
    Z::Offset: std::fmt::Display,
{
    match occ {
        When::AllDay { start, end } => {
            let last = (*end - Duration::days(1)).max(*start);
            if last == *start {
                format!("{} · all day", long_date(*start))
            } else {
                format!(
                    "{} – {} · all day",
                    start.format("%a %-d %b"),
                    last.format("%a %-d %b %Y")
                )
            }
        }
        When::Timed { start, end, .. } => {
            let (s, e): (DateTime<Z>, DateTime<Z>) =
                (start.with_timezone(zone), end.with_timezone(zone));
            if s.date_naive() == e.date_naive() {
                format!(
                    "{}\n{} – {}",
                    long_date(s.date_naive()),
                    s.format("%H:%M"),
                    e.format("%H:%M")
                )
            } else {
                format!(
                    "{} – {}",
                    s.format("%a %-d %b %H:%M"),
                    e.format("%a %-d %b %Y %H:%M")
                )
            }
        }
    }
}

fn long_date(d: NaiveDate) -> String {
    d.format("%A %-d %B %Y").to_string()
}

/// An RFC 5545 rule in words, for the common cases: "Repeats every 2 weeks on Mon, Wed, until 31.12.2026".
pub fn describe_rule(rule: &str) -> String {
    let mut freq = String::new();
    let mut interval = 1u32;
    let mut byday = Vec::new();
    let mut count = None;
    let mut until = None;
    for part in rule.trim().trim_start_matches("RRULE:").split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        match k.to_ascii_uppercase().as_str() {
            "FREQ" => freq = v.to_ascii_lowercase(),
            "INTERVAL" => interval = v.parse().unwrap_or(1).max(1),
            "BYDAY" => byday = v.split(',').map(day_name).collect(),
            "COUNT" => count = v.parse::<u32>().ok(),
            "UNTIL" if v.len() >= 8 => {
                until = Some(format!("{}.{}.{}", &v[6..8], &v[4..6], &v[0..4]))
            }
            _ => {}
        }
    }
    let unit = match freq.as_str() {
        "daily" => "day",
        "weekly" => "week",
        "monthly" => "month",
        "yearly" => "year",
        _ => return "Repeats".into(),
    };
    let mut text = if interval == 1 {
        format!("Repeats every {unit}")
    } else {
        format!("Repeats every {interval} {unit}s")
    };
    if !byday.is_empty() {
        text.push_str(" on ");
        text.push_str(&byday.join(", "));
    }
    if let Some(n) = count {
        text.push_str(&format!(", {n} times"));
    } else if let Some(u) = until {
        text.push_str(&format!(", until {u}"));
    }
    text
}

/// "MO" → "Mon"; "1MO" / "-1FR" (monthly positions) → "1st Mon" / "last Fri".
fn day_name(code: &str) -> String {
    let code = code.trim();
    let split = code.len().saturating_sub(2);
    let (pos, day) = code.split_at(split);
    let name = match day.to_ascii_uppercase().as_str() {
        "MO" => "Mon",
        "TU" => "Tue",
        "WE" => "Wed",
        "TH" => "Thu",
        "FR" => "Fri",
        "SA" => "Sat",
        "SU" => "Sun",
        _ => return code.to_string(),
    };
    match pos {
        "" => name.to_string(),
        "1" | "+1" => format!("1st {name}"),
        "2" | "+2" => format!("2nd {name}"),
        "3" | "+3" => format!("3rd {name}"),
        "-1" => format!("last {name}"),
        p => format!("{p}th {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};
    use kcalendar_core::model::{AlarmKind, Attendee, Event};

    fn cet() -> FixedOffset {
        FixedOffset::east_opt(3600).unwrap()
    }

    fn at(day: u32, h: u32) -> DateTime<Utc> {
        cet()
            .with_ymd_and_hms(2026, 12, day, h, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn row(rrule: Option<&str>) -> StoredEvent {
        StoredEvent {
            local_id: 1,
            event: Event {
                server_id: Some(9),
                calendar_id: 101,
                title: "Stand-up".into(),
                description: String::new(),
                location: " Room 2 ".into(),
                when: When::Timed {
                    start: at(1, 9),
                    end: at(1, 10),
                    tz: "Europe/Copenhagen".into(),
                },
                rrule: rrule.map(str::to_string),
                meet_url: None,
                attendees: vec![
                    Attendee {
                        address: "a@x.ch".into(),
                        name: Some("Anna".into()),
                        state: "ACCEPTED".into(),
                        organizer: true,
                    },
                    Attendee {
                        address: "b@x.ch".into(),
                        name: None,
                        state: "NEEDS-ACTION".into(),
                        organizer: false,
                    },
                ],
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

    fn cal(read_only: bool) -> Vec<Calendar> {
        vec![Calendar {
            id: 101,
            name: "Work".into(),
            color: "#e66100".into(),
            is_default: true,
            read_only,
        }]
    }

    #[test]
    fn reminder_line() {
        assert_eq!(reminder_text(&[]), "");
        assert_eq!(
            reminder_text(&[Alarm::display(60)]),
            "Reminder: 1 hour before"
        );
        let mail = Alarm {
            kind: AlarmKind::Email,
            ..Alarm::display(1440)
        };
        assert_eq!(
            reminder_text(&[mail, Alarm::display(0)]),
            "Reminders: at the start, 1 day before by e-mail"
        );
    }

    #[test]
    fn join_only_for_an_https_meeting_link() {
        let mut r = row(None);
        let card = |r: &StoredEvent| details_in(r, &r.event.when, &cal(false), (0, 0, 0), &cet());
        r.event.meet_url = Some("https://kmeet.infomaniak.com/abc".into());
        assert_eq!(card(&r).meet_url, "https://kmeet.infomaniak.com/abc");
        // someone else's event (a shared calendar, an invitation) could hold anything
        for bad in ["\\\\host\\share\\x.exe", "file:///tmp/x.sh", "ms-settings:"] {
            r.event.meet_url = Some(bad.into());
            assert_eq!(card(&r).meet_url, "", "no Join button for {bad}");
        }
    }

    #[test]
    fn card_for_a_timed_event() {
        let r = row(None);
        let d = details_in(&r, &r.event.when, &cal(false), (0, 0, 0), &cet());
        assert_eq!(d.when, "Tuesday 1 December 2026\n09:00 – 10:00");
        assert_eq!(d.calendar, "Work");
        assert_eq!(d.location, "Room 2");
        assert_eq!(d.repeat, "");
        assert!(d.can_edit && !d.recurring && !d.can_end_series_here);
        assert_eq!(
            d.people,
            [
                Person {
                    symbol: "✔",
                    name: "Anna".into(),
                    note: "organizer, accepted".into()
                },
                Person {
                    symbol: "…",
                    name: "b@x.ch".into(),
                    note: "no answer yet".into()
                },
            ]
        );
    }

    #[test]
    fn later_occurrence_of_a_series_can_end_it() {
        let r = row(Some("FREQ=WEEKLY;BYDAY=MO,WE"));
        let first = details_in(&r, &r.event.when, &cal(false), (0, 0, 0), &cet());
        assert!(first.recurring && !first.can_end_series_here);
        assert_eq!(first.repeat, "Repeats every week on Mon, Wed");
        let later = When::Timed {
            start: at(8, 9),
            end: at(8, 10),
            tz: "Europe/Copenhagen".into(),
        };
        let d = details_in(&r, &later, &cal(false), (0, 0, 0), &cet());
        assert!(d.can_end_series_here);
        assert_eq!(d.when, "Tuesday 8 December 2026\n09:00 – 10:00");
    }

    #[test]
    fn read_only_calendar_and_sync_state() {
        let mut r = row(None);
        r.dirty = true;
        let d = details_in(&r, &r.event.when, &cal(true), (0, 0, 0), &cet());
        assert!(!d.can_edit && !d.can_discard);
        assert_eq!(d.status, "Saved on this computer – waiting to sync");
        r.error = Some("400 bad date".into());
        let d = details_in(&r, &r.event.when, &cal(true), (0, 0, 0), &cet());
        assert!(d.status_is_error && d.status.contains("400 bad date"));
        assert!(d.can_discard, "a refused change can be thrown away");
    }

    #[test]
    fn when_texts() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let one = When::AllDay {
            start: d(12, 4),
            end: d(12, 5),
        };
        assert_eq!(when_text(&one, &cet()), "Friday 4 December 2026 · all day");
        let two = When::AllDay {
            start: d(12, 4),
            end: d(12, 6),
        };
        assert_eq!(
            when_text(&two, &cet()),
            "Fri 4 Dec – Sat 5 Dec 2026 · all day"
        );
        let overnight = When::Timed {
            start: at(4, 22),
            end: at(5, 2),
            tz: "UTC".into(),
        };
        assert_eq!(
            when_text(&overnight, &cet()),
            "Fri 4 Dec 22:00 – Sat 5 Dec 2026 02:00"
        );
    }

    #[test]
    fn rules_in_words() {
        assert_eq!(describe_rule("FREQ=DAILY"), "Repeats every day");
        assert_eq!(
            describe_rule("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU;COUNT=5"),
            "Repeats every 2 weeks on Tue, 5 times"
        );
        assert_eq!(
            describe_rule("FREQ=MONTHLY;BYDAY=-1FR;UNTIL=20271231T235959Z"),
            "Repeats every month on last Fri, until 31.12.2027"
        );
        assert_eq!(describe_rule("FREQ=WHENEVER"), "Repeats");
    }

    #[test]
    fn long_descriptions_are_cut() {
        let text = (1..=12)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(short_description(&text), "1\n2\n3\n4\n5\n6\n7\n8 …");
        assert_eq!(short_description("  short \n"), "short");
    }

    #[test]
    fn delete_asks_about_guests_only() {
        use kcalendar_core::model::Attendee;
        let a = |addr: &str, organizer: bool| Attendee {
            address: addr.into(),
            name: None,
            state: "NEEDS-ACTION".into(),
            organizer,
        };
        assert_eq!(notify_label(&[]), "");
        assert_eq!(notify_label(&[a("me@x.ch", true)]), "", "only me");
        assert_eq!(
            notify_label(&[a("me@x.ch", true), a("anna@x.ch", false)]),
            "Tell the participant by e-mail"
        );
        assert_eq!(
            notify_label(&[a("anna@x.ch", false), a("bo@x.ch", false), a("", false)]),
            "Tell the 2 participants by e-mail"
        );
    }
}
