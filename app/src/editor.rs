//! The event editor's logic without Slint types: filling the form from an event, reading it back
//! into one, validation and the repeat presets. Times in the form are local wall clock.

use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc,
};
use kcalendar_core::model::{
    build_attendees, local_timezone, random_kmeet_url, Alarm, Attendee, Contact, Event,
    KmeetOptions, OccurrenceOp, Profile, When,
};
use kcalendar_core::model::{minutes_in_units, AlarmKind};
use kcalendar_core::store::PushRequest;
use kcalendar_core::{recur, reminders};

#[derive(Debug, Clone, PartialEq)]
pub enum Repeat {
    None,
    Daily,
    /// On the start's weekday.
    Weekly,
    Weekdays,
    /// On the start's day of the month.
    Monthly,
    Yearly,
    /// Any other rule, as text without COUNT/UNTIL.
    Custom(String),
}

/// The order of the repeat choices in the form (index = position).
pub const REPEAT_KINDS: usize = 7;

impl Repeat {
    pub fn index(&self) -> usize {
        match self {
            Repeat::None => 0,
            Repeat::Daily => 1,
            Repeat::Weekly => 2,
            Repeat::Weekdays => 3,
            Repeat::Monthly => 4,
            Repeat::Yearly => 5,
            Repeat::Custom(_) => 6,
        }
    }

    pub fn from_index(i: usize, custom: &str) -> Repeat {
        match i {
            1 => Repeat::Daily,
            2 => Repeat::Weekly,
            3 => Repeat::Weekdays,
            4 => Repeat::Monthly,
            5 => Repeat::Yearly,
            6 => Repeat::Custom(custom.to_string()),
            _ => Repeat::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ends {
    Never,
    /// Last day with an occurrence (inclusive).
    Until(NaiveDate),
    Count(u32),
}

/// What the form shows. Dates and times are local; `end_date` of an all-day event is its last day.
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub title: String,
    pub calendar_id: i64,
    pub all_day: bool,
    pub start_date: NaiveDate,
    pub start_time: String,
    pub end_date: NaiveDate,
    pub end_time: String,
    pub repeat: Repeat,
    pub ends: Ends,
    pub location: String,
    pub notes: String,
    /// Reminders (kSuite's alarms): a new event starts with the account's defaults.
    pub alarms: Vec<Alarm>,
    /// Participants' addresses, in the order shown (the organizer too, when there is one).
    pub guests: Vec<String>,
    /// A kMeet meeting: the link stays, or one is made (a room for a new event, else a plain link).
    pub kmeet: bool,
    /// For a new room.
    pub kmeet_options: KmeetOptions,
    /// Send invitations / updates by e-mail.
    pub notify: bool,
    /// The event's own colour (`#rrggbb`); `None` = its calendar's.
    pub color: Option<String>,
}

/// The colours an event can have besides its calendar's: those Infomaniak's apps offer
/// (docs/infomaniak-api.md), as the server wants them (lowercase).
pub const EVENT_COLORS: [(&str, &str); 9] = [
    ("Orange", "#f97207"),
    ("Yellow", "#ecb306"),
    ("Lime", "#83bb03"),
    ("Emerald", "#23a662"),
    ("Blue", "#0c93eb"),
    ("Purple", "#9346ff"),
    ("Magenta", "#d734cc"),
    ("Brown", "#b87138"),
    ("Gray", "#62748e"),
];

/// The editor's colour swatches: the calendar's (`None`) first, then [`EVENT_COLORS`], then
/// `current` when it is another (set on the web, say), so it can be kept. With the index of
/// `current` among them.
pub fn color_choices(current: Option<&str>) -> (Vec<Option<String>>, usize) {
    let mut choices: Vec<Option<String>> = std::iter::once(None)
        .chain(EVENT_COLORS.iter().map(|(_, hex)| Some(hex.to_string())))
        .collect();
    let Some(cur) = current.map(|c| c.trim().to_ascii_lowercase()) else {
        return (choices, 0);
    };
    let at = match choices
        .iter()
        .position(|c| c.as_deref() == Some(cur.as_str()))
    {
        Some(i) => i,
        None => {
            choices.push(Some(cur));
            choices.len() - 1
        }
    };
    (choices, at)
}

/// A swatch's name, for screen readers: "Calendar colour", a preset's name or the hex.
pub fn color_name(choice: Option<&str>) -> String {
    match choice {
        None => "Calendar colour".into(),
        Some(hex) => EVENT_COLORS
            .iter()
            .find(|(_, h)| h.eq_ignore_ascii_case(hex))
            .map(|(name, _)| name.to_string())
            .unwrap_or_else(|| hex.to_string()),
    }
}

pub fn fmt_time(t: NaiveTime) -> String {
    t.format("%H:%M").to_string()
}

/// "9", "930", "0930", "9:30", "9.30", "09 30" → 09:30. `None` when it is not a time.
pub fn parse_time(text: &str) -> Option<NaiveTime> {
    let t: String = text
        .trim()
        .chars()
        .map(|c| if c == '.' || c == ' ' { ':' } else { c })
        .collect();
    let (h, m) = match t.split_once(':') {
        Some((h, m)) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        None if !t.is_empty() && t.len() <= 2 => (t.parse().ok()?, 0),
        None if t.len() == 3 || t.len() == 4 => {
            let (h, m) = t.split_at(t.len() - 2);
            (h.parse().ok()?, m.parse().ok()?)
        }
        None => return None,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

const DAY_CODES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

/// The rule for a preset on a start date. Empty for `None`.
pub fn preset_rule(repeat: &Repeat, start: NaiveDate) -> String {
    match repeat {
        Repeat::None => String::new(),
        Repeat::Daily => "FREQ=DAILY".into(),
        Repeat::Weekly => format!(
            "FREQ=WEEKLY;BYDAY={}",
            DAY_CODES[start.weekday().num_days_from_monday() as usize]
        ),
        Repeat::Weekdays => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".into(),
        Repeat::Monthly => format!("FREQ=MONTHLY;BYMONTHDAY={}", start.day()),
        Repeat::Yearly => format!(
            "FREQ=YEARLY;BYMONTH={};BYMONTHDAY={}",
            start.month(),
            start.day()
        ),
        Repeat::Custom(rule) => normalise_custom(rule),
    }
}

fn normalise_custom(rule: &str) -> String {
    let (base, _) = split_rule(rule.trim().trim_start_matches("RRULE:"));
    base.to_ascii_uppercase()
}

/// The labels of the repeat choices, which name the start's weekday and date.
pub fn repeat_labels(start: NaiveDate) -> [String; REPEAT_KINDS] {
    [
        "Does not repeat".into(),
        "Every day".into(),
        format!("Every week on {}", start.format("%A")),
        "Every weekday (Mon–Fri)".into(),
        format!("Every month on day {}", start.day()),
        format!("Every year on {}", start.format("%-d %B")),
        "Custom rule…".into(),
    ]
}

/// A rule without COUNT and UNTIL, and how it ends.
pub fn split_rule(rule: &str) -> (String, Ends) {
    let mut base = Vec::new();
    let mut ends = Ends::Never;
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        match k.to_ascii_uppercase().as_str() {
            "COUNT" => {
                if let Ok(n) = v.parse() {
                    ends = Ends::Count(n);
                }
            }
            "UNTIL" => {
                if let Some(d) = v
                    .get(..8)
                    .and_then(|d| NaiveDate::parse_from_str(d, "%Y%m%d").ok())
                {
                    ends = Ends::Until(d);
                }
            }
            _ => base.push(part.to_string()),
        }
    }
    (base.join(";"), ends)
}

fn join_rule(base: &str, ends: &Ends) -> String {
    match ends {
        Ends::Never => base.to_string(),
        Ends::Count(n) => format!("{base};COUNT={n}"),
        Ends::Until(d) => format!("{base};UNTIL={}T235959Z", d.format("%Y%m%d")),
    }
}

/// Which preset a stored rule is, seen from the start date it is shown with.
pub fn classify(rule: Option<&str>, start: NaiveDate) -> (Repeat, Ends) {
    let Some(rule) = rule.filter(|r| !r.trim().is_empty()) else {
        return (Repeat::None, Ends::Never);
    };
    let (base, ends) = split_rule(rule.trim().trim_start_matches("RRULE:"));
    let preset = [
        Repeat::Daily,
        Repeat::Weekly,
        Repeat::Weekdays,
        Repeat::Monthly,
        Repeat::Yearly,
    ]
    .into_iter()
    .find(|p| preset_rule(p, start).eq_ignore_ascii_case(&base));
    (preset.unwrap_or(Repeat::Custom(base)), ends)
}

impl Form {
    /// A new event at `start` (local), one hour long.
    pub fn new_at(start: NaiveDateTime, calendar_id: i64) -> Form {
        let end = start + Duration::hours(1);
        Form {
            title: String::new(),
            calendar_id,
            all_day: false,
            start_date: start.date(),
            start_time: fmt_time(start.time()),
            end_date: end.date(),
            end_time: fmt_time(end.time()),
            repeat: Repeat::None,
            ends: Ends::Never,
            location: String::new(),
            notes: String::new(),
            alarms: vec![],
            guests: vec![],
            kmeet: false,
            kmeet_options: KmeetOptions::default(),
            notify: true,
            color: None,
        }
    }

    /// The form for `ev`, showing `occurrence` (the clicked one of a series) or the event itself.
    pub fn from_event<Z: TimeZone>(ev: &Event, occurrence: Option<&When>, zone: &Z) -> Form {
        let when = occurrence.unwrap_or(&ev.when);
        let (all_day, s, e) = match when {
            When::Timed { start, end, .. } => (
                false,
                start.with_timezone(zone).naive_local(),
                end.with_timezone(zone).naive_local(),
            ),
            When::AllDay { start, end } => (
                true,
                start.and_time(NaiveTime::MIN),
                // the form shows the last day
                (*end - Duration::days(1))
                    .max(*start)
                    .and_time(NaiveTime::MIN),
            ),
        };
        let (repeat, ends) = classify(ev.rrule.as_deref(), s.date());
        let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
        Form {
            title: ev.title.clone(),
            calendar_id: ev.calendar_id,
            all_day,
            start_date: s.date(),
            start_time: fmt_time(if all_day { nine } else { s.time() }),
            end_date: e.date(),
            end_time: fmt_time(if all_day {
                nine + Duration::hours(1)
            } else {
                e.time()
            }),
            repeat,
            ends,
            location: ev.location.clone(),
            notes: ev.description.clone(),
            alarms: ev.alarms.clone(),
            guests: ev.attendees.iter().map(|a| a.address.clone()).collect(),
            kmeet: ev.meet_url.is_some(),
            color: ev.color.clone(),
            kmeet_options: KmeetOptions::default(),
            notify: false,
        }
    }

    fn start(&self) -> Option<NaiveDateTime> {
        Some(self.start_date.and_time(parse_time(&self.start_time)?))
    }

    fn end(&self) -> Option<NaiveDateTime> {
        Some(self.end_date.and_time(parse_time(&self.end_time)?))
    }

    /// The start moved from `old_start`: move the end by as much, so the length stays.
    pub fn start_moved(&mut self, old_start: NaiveDateTime) {
        let (Some(new), Some(end)) = (self.start(), self.end()) else {
            return;
        };
        if self.all_day {
            let days = self.end_date - old_start.date();
            self.end_date = self.start_date + days.max(Duration::zero());
        } else {
            let end = end + (new - old_start);
            self.end_date = end.date();
            self.end_time = fmt_time(end.time());
        }
    }

    /// Where the start is now (for `start_moved` later); `None` while the time is mistyped.
    pub fn start_point(&self) -> Option<NaiveDateTime> {
        if self.all_day {
            Some(self.start_date.and_time(NaiveTime::MIN))
        } else {
            self.start()
        }
    }

    /// The event this form describes. `orig` is the event being edited (kept: server id, attendees,
    /// kMeet link, its time zone); for a series `occurrence` is the one that was opened, and
    /// the whole series moves by as much as that occurrence was moved. Times are read in `zone`.
    pub fn to_event<Z: TimeZone>(
        &self,
        orig: Option<&Event>,
        occurrence: Option<&When>,
        zone: &Z,
    ) -> Result<Event, String> {
        let base = match &self.repeat {
            Repeat::Custom(r) if !r.to_ascii_uppercase().contains("FREQ=") => {
                return Err(
                    "A custom repeat rule needs FREQ=… (RFC 5545), e.g. FREQ=WEEKLY;INTERVAL=2"
                        .into(),
                )
            }
            r => preset_rule(r, self.start_date),
        };
        if let Ends::Until(d) = self.ends {
            if !base.is_empty() && d < self.start_date {
                return Err("The repeat must end after the first time.".into());
            }
        }
        let when = if self.all_day {
            if self.end_date < self.start_date {
                return Err("The event must end after it starts.".into());
            }
            When::AllDay {
                start: self.start_date,
                end: self.end_date + Duration::days(1),
            }
        } else {
            let (Some(s), Some(e)) = (self.start(), self.end()) else {
                return Err("Please enter times as HH:MM.".into());
            };
            if e <= s {
                return Err("The event must end after it starts.".into());
            }
            let tz = match orig.map(|o| &o.when) {
                Some(When::Timed { tz, .. }) => tz.clone(),
                _ => local_timezone(),
            };
            When::Timed {
                start: instant(s, zone),
                end: instant(e, zone),
                tz,
            }
        };

        let mut ev = orig.cloned().unwrap_or_else(|| Event {
            server_id: None,
            calendar_id: self.calendar_id,
            title: String::new(),
            description: String::new(),
            location: String::new(),
            when: when.clone(),
            rrule: None,
            meet_url: None,
            attendees: vec![],
            alarms: vec![],
            color: None,
            exceptions: Default::default(),
        });
        ev.when = match (orig, occurrence) {
            (Some(o), Some(occ)) if o.is_recurring() => shift_series(&o.when, occ, &when),
            _ => when,
        };
        ev.title = match self.title.trim() {
            "" => "New event".into(),
            t => t.to_string(),
        };
        ev.calendar_id = self.calendar_id;
        ev.location = self.location.trim().to_string();
        ev.description = self.notes.clone();
        ev.alarms = self.alarms.clone();
        ev.color = self.color.clone();
        // an unchanged rule stays as written (its parameter order, a lower-case FREQ ...)
        let unchanged = orig.and_then(|o| o.rrule.as_deref()).filter(|old| {
            !base.is_empty()
                && classify(Some(old), self.start_date) == (self.repeat.clone(), self.ends.clone())
        });
        ev.rrule = match unchanged {
            Some(old) => Some(old.to_string()),
            None => (!base.is_empty()).then(|| join_rule(&base, &self.ends)),
        };
        Ok(ev)
    }
}

impl Form {
    /// Participants and meeting link of `ev` (made by `to_event`) as the form says, and what the
    /// push should also do. `orig` is the event as it was (`None` for a new one).
    pub fn finish(
        &self,
        mut ev: Event,
        orig: Option<&Event>,
        contacts: &[Contact],
        me: Option<&Profile>,
    ) -> (Event, PushRequest) {
        let before: &[Attendee] = orig.map(|o| o.attendees.as_slice()).unwrap_or(&[]);
        ev.attendees = build_attendees(&self.guests, before, contacts, me);
        let mut req = PushRequest::default();
        if !self.kmeet {
            ev.meet_url = None;
        } else if ev.meet_url.is_none() {
            if orig.is_none() {
                // the room (with its options) is made by the push
                req.kmeet = Some(self.kmeet_options);
            } else {
                ev.meet_url = Some(random_kmeet_url());
            }
        }
        req.notify = self.notify && !ev.attendees.is_empty();
        (ev, req)
    }
}

/// How many contact suggestions are shown under the participant field.
pub const MAX_SUGGESTIONS: usize = 6;

/// "Anna Jensen <anna@example.com>", or the address alone.
pub fn contact_label(name: &str, email: &str) -> String {
    if name.trim().is_empty() {
        email.to_string()
    } else {
        format!("{} <{email}>", name.trim())
    }
}

/// Contacts whose name or address contains `query` (case ignored), as (label, address); not the
/// ones in `taken`. Names starting with the query come first.
pub fn suggestions(query: &str, contacts: &[Contact], taken: &[String]) -> Vec<(String, String)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    let mut out: Vec<(bool, String, String)> = Vec::new();
    for c in contacts {
        for e in &c.emails {
            if taken.iter().any(|t| t.eq_ignore_ascii_case(e)) {
                continue;
            }
            let name = c.name.to_lowercase();
            if name.contains(&q) || e.to_lowercase().contains(&q) {
                let first = name.starts_with(&q) || e.to_lowercase().starts_with(&q);
                out.push((!first, contact_label(&c.name, e), e.clone()));
            }
        }
    }
    out.sort_by_key(|(later, _, _)| *later);
    out.into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(_, l, e)| (l, e))
        .collect()
}

/// The addresses in what was typed: "a@x.dk, b@y.dk", "Anna <anna@x.dk>"; a name or part of one
/// that matches exactly one contact gives that contact's address.
pub fn typed_addresses(text: &str, contacts: &[Contact], taken: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.split([',', ';', '\n']) {
        let part = part.trim();
        let inner = match (part.find('<'), part.rfind('>')) {
            (Some(a), Some(b)) if a < b => &part[a + 1..b],
            _ => part,
        };
        let words: Vec<&str> = inner
            .split_whitespace()
            .filter(|w| w.contains('@'))
            .collect();
        if !words.is_empty() {
            out.extend(
                words
                    .iter()
                    .map(|w| w.trim_matches(['<', '>', '"']).to_string()),
            );
        } else if !part.is_empty() {
            if let [(_, e)] = suggestions(part, contacts, taken).as_slice() {
                out.push(e.clone());
            }
        }
    }
    out
}

/// A participant line: name (or address), the address when there is a name, and the answer.
pub fn guest_line(
    address: &str,
    known: &[Attendee],
    contacts: &[Contact],
) -> (String, String, String) {
    let found = known
        .iter()
        .find(|a| a.address.eq_ignore_ascii_case(address));
    let name = found
        .and_then(|a| a.name.clone())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            contacts
                .iter()
                .find(|c| c.emails.iter().any(|e| e.eq_ignore_ascii_case(address)))
                .map(|c| c.name.clone())
                .filter(|n| !n.is_empty())
        });
    let state = match found {
        Some(a) if a.organizer => "organizer".to_string(),
        Some(a) => crate::details::state_label(&a.state).1.to_string(),
        None => "new".to_string(),
    };
    match name {
        Some(n) => (n, address.to_string(), state),
        None => (address.to_string(), String::new(), state),
    }
}

/// Local wall clock to an instant; in a gap (spring forward) the next valid time.
pub fn instant<Z: TimeZone>(t: NaiveDateTime, zone: &Z) -> DateTime<Utc> {
    zone.from_local_datetime(&t)
        .earliest()
        .or_else(|| {
            zone.from_local_datetime(&(t + Duration::hours(1)))
                .earliest()
        })
        .map(|x| x.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&t))
}

/// A series edited through one occurrence: it moves by as much as that occurrence moved, and takes
/// the new length. Switching between timed and all-day starts the series at the new time.
pub fn shift_series(series: &When, occ: &When, new: &When) -> When {
    match (series, occ, new) {
        (
            When::Timed { start: s0, .. },
            When::Timed { start: o, .. },
            When::Timed { start, end, tz },
        ) => {
            let start2 = *s0 + (*start - *o);
            When::Timed {
                start: start2,
                end: start2 + (*end - *start),
                tz: tz.clone(),
            }
        }
        (
            When::AllDay { start: s0, .. },
            When::AllDay { start: o, .. },
            When::AllDay { start, end },
        ) => {
            let start2 = *s0 + (*start - *o);
            When::AllDay {
                start: start2,
                end: start2 + (*end - *start),
            }
        }
        _ => new.clone(),
    }
}

/// Where a new event made from the toolbar starts: the next full hour today when today is in the
/// shown week, else 09:00 on the first shown day.
pub fn new_event_start(now: NaiveDateTime, first: NaiveDate, ndays: i64) -> NaiveDateTime {
    let today = now.date();
    if today >= first && today < first + Duration::days(ndays) {
        now.date().and_time(NaiveTime::MIN) + Duration::hours(now.hour() as i64 + 1)
    } else {
        first.and_hms_opt(9, 0, 0).unwrap()
    }
}

/// Where a double-click at `hour` (fraction) on day `day` of the week starts an event: the half hour.
pub fn slot_start(first: NaiveDate, day: i64, hour: f32) -> NaiveDateTime {
    let half_hours = (hour.clamp(0.0, 23.5) * 2.0).floor() as i64;
    (first + Duration::days(day)).and_time(NaiveTime::MIN) + Duration::minutes(30 * half_hours)
}

/// The series `ev` as its occurrence `occ` shows it: an occurrence changed on its own has its own
/// title, place and notes. The editor's form starts from this.
pub fn as_shown(ev: &Event, occ: &When) -> Event {
    let mut shown = ev.clone();
    if let Some(m) = recur::moved_at(ev, occ) {
        shown.title = m.title.clone();
        shown.location = m.location.clone();
        shown.description = m.description.clone();
    }
    shown
}

/// What only one occurrence can have of its own: title, place, notes and times. The rest of the
/// form is the series'.
const SERIES_ONLY: &str = "Only this one can change the title, place, notes and times. The repeat, \
     participants, calendar, colour, meeting and reminder belong to the whole series: choose All for \
     those.";

impl Form {
    /// The form saved for the occurrence `occ` of the series `orig` alone ("only this one").
    /// `opened` is the form as it was opened; changes beyond what one occurrence can have are
    /// refused with a message.
    pub fn only_this<Z: TimeZone>(
        &self,
        opened: &Form,
        orig: &Event,
        occ: &When,
        zone: &Z,
    ) -> Result<OccurrenceOp, String> {
        #[allow(clippy::type_complexity)]
        fn series_part(
            f: &Form,
        ) -> (
            &Repeat,
            &Ends,
            i64,
            &Vec<String>,
            bool,
            &Vec<Alarm>,
            &Option<String>,
        ) {
            (
                &f.repeat,
                &f.ends,
                f.calendar_id,
                &f.guests,
                f.kmeet,
                &f.alarms,
                &f.color,
            )
        }
        if series_part(self) != series_part(opened) {
            return Err(SERIES_ONLY.into());
        }
        // with no occurrence given, `to_event` keeps the form's times as they are
        let when = self.to_event(Some(orig), None, zone)?.when;
        match recur::only_this(orig, occ, Some(&when)) {
            Some(OccurrenceOp::Change(mut m)) => {
                m.title = match self.title.trim() {
                    "" => "New event".into(),
                    t => t.to_string(),
                };
                m.location = self.location.trim().to_string();
                m.description = self.notes.clone();
                Ok(OccurrenceOp::Change(m))
            }
            _ => Err("This occurrence cannot be changed on its own.".into()),
        }
    }

    /// The form saved for the occurrence `occ` of the series `orig` and the later ones ("this and
    /// later"): the series ends the day before (`recur::split`) and a new one, as the form says,
    /// starts at the occurrence. An unchanged repeat keeps the split's rule (COUNT less the
    /// occurrences before); a changed one is taken as written, without the later exceptions. `Err`
    /// for the first occurrence (that is all of them) or one that cannot be named.
    pub fn this_and_later<Z: TimeZone>(
        &self,
        opened: &Form,
        orig: &Event,
        occ: &When,
        zone: &Z,
        contacts: &[Contact],
        me: Option<&Profile>,
    ) -> Result<(recur::Split, PushRequest), String> {
        let mut f = self.clone();
        f.keep_series_texts(opened, orig);
        // with no occurrence given, `to_event` keeps the form's times as they are
        let when = f.to_event(Some(orig), None, zone)?.when;
        let mut split = recur::split(orig, occ, &when)
            .ok_or("This is the first occurrence: choose All.".to_string())?;
        let mut after = f.to_event(Some(&split.after), None, zone)?;
        if (&f.repeat, &f.ends) == (&opened.repeat, &opened.ends) {
            after.rrule = split.after.rrule.clone();
        } else {
            split.after_ops.clear();
        }
        let (mut after, mut req) = f.finish(after, Some(orig), contacts, me);
        if f.kmeet && orig.meet_url.is_none() {
            // a meeting added: the new series is POSTed, so the push makes a real room
            after.meet_url = None;
            req.kmeet = Some(f.kmeet_options);
        }
        split.after = after;
        Ok((split, req))
    }

    /// For "All" from an occurrence that has texts of its own: texts left as opened stay the series'.
    pub fn keep_series_texts(&mut self, opened: &Form, orig: &Event) {
        if self.title == opened.title {
            self.title = orig.title.clone();
        }
        if self.location == opened.location {
            self.location = orig.location.clone();
        }
        if self.notes == opened.notes {
            self.notes = orig.description.clone();
        }
    }
}

/// The units of a reminder line, with their minutes (the API takes no others).
pub const ALARM_UNITS: [(&str, i64); 3] = [
    ("min before", 1),
    ("hours before", 60),
    ("days before", 1440),
];
/// How a reminder line reaches you; a webhook is only shown (`AlarmField::fixed`).
pub const ALARM_KINDS: [&str; 2] = ["Notification", "E-mail"];

/// An e-mail reminder's repeat until it is acknowledged (the API's `snooze`; these are all it
/// takes, docs/infomaniak-api.md). Only per event: default reminders have no repeat.
pub const ALARM_REPEATS: [(&str, Option<&str>); 4] = [
    ("Once", None),
    ("Every hour", Some("HOURLY")),
    ("Every day", Some("DAILY")),
    ("Every week", Some("WEEKLY")),
];

/// The index in `ALARM_REPEATS` of a `snooze` (an unknown one reads as once).
pub fn repeat_index(snooze: Option<&str>) -> usize {
    ALARM_REPEATS
        .iter()
        .position(|(_, s)| *s == snooze)
        .unwrap_or(0)
}

/// A reminder line of the editor, as typed.
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmField {
    pub number: String,
    /// Index in `ALARM_UNITS`.
    pub unit: usize,
    /// Index in `ALARM_KINDS`.
    pub kind: usize,
    /// Index in `ALARM_REPEATS`: e-mails only (a notification never repeats).
    pub repeat: usize,
    /// The alarm it shows: a webhook stays as it was when the line is saved.
    pub orig: Option<Alarm>,
}

impl AlarmField {
    /// A new line: 10 minutes before, a notification.
    pub fn new() -> AlarmField {
        AlarmField {
            number: "10".into(),
            unit: 0,
            kind: 0,
            repeat: 0,
            orig: None,
        }
    }

    pub fn from_alarm(a: &Alarm) -> AlarmField {
        let (number, unit) = minutes_in_units(a.minutes);
        AlarmField {
            number: number.to_string(),
            unit: ALARM_UNITS
                .iter()
                .position(|(_, m)| *m == unit_minutes(unit))
                .unwrap_or(0),
            kind: usize::from(a.kind == AlarmKind::Email),
            repeat: repeat_index(a.snooze.as_deref()),
            orig: Some(a.clone()),
        }
    }

    /// Not editable here (a webhook): the text to show instead.
    pub fn fixed(&self) -> Option<String> {
        self.orig
            .as_ref()
            .filter(|a| a.kind == AlarmKind::Webhook)
            .map(reminders::describe)
    }

    pub fn to_alarm(&self) -> Result<Alarm, String> {
        if let Some(a) = self.orig.as_ref().filter(|a| a.kind == AlarmKind::Webhook) {
            return Ok(a.clone());
        }
        let n: i64 = self
            .number
            .trim()
            .parse()
            .ok()
            .filter(|n| (0..=9999).contains(n))
            .ok_or_else(|| {
                format!(
                    "Reminder: “{}” is not a number of {}. Type a whole number.",
                    self.number.trim(),
                    ["minutes", "hours", "days"][self.unit.min(2)]
                )
            })?;
        let kind = if self.kind == 1 {
            AlarmKind::Email
        } else {
            AlarmKind::Display
        };
        // a notification never repeats (the web app sends none either)
        let snooze = match kind {
            AlarmKind::Email => ALARM_REPEATS[self.repeat.min(3)].1.map(str::to_string),
            _ => None,
        };
        Ok(Alarm {
            minutes: n * ALARM_UNITS[self.unit.min(2)].1,
            kind,
            snooze,
            extra: None,
        })
    }
}

impl Default for AlarmField {
    fn default() -> Self {
        Self::new()
    }
}

fn unit_minutes(unit: &str) -> i64 {
    match unit {
        "day" => 1440,
        "hour" => 60,
        _ => 1,
    }
}

/// The reminders of the lines, or the first line's mistake.
pub fn alarms_of(fields: &[AlarmField]) -> Result<Vec<Alarm>, String> {
    fields.iter().map(AlarmField::to_alarm).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn cet() -> FixedOffset {
        FixedOffset::east_opt(3600).unwrap()
    }

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    fn at(m: u32, day: u32, h: u32, min: u32) -> DateTime<Utc> {
        cet()
            .with_ymd_and_hms(2026, m, day, h, min, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn event(rrule: Option<&str>) -> Event {
        Event {
            server_id: Some(7),
            calendar_id: 101,
            title: "Stand-up".into(),
            description: "notes".into(),
            location: "Room 2".into(),
            when: When::Timed {
                start: at(11, 30, 9, 30),
                end: at(11, 30, 9, 45),
                tz: "Europe/Copenhagen".into(),
            },
            rrule: rrule.map(str::to_string),
            meet_url: Some("https://kmeet.infomaniak.com/x".into()),
            attendees: vec![],
            alarms: vec![Alarm::display(5)],
            color: None,
            exceptions: Default::default(),
        }
    }

    #[test]
    fn times_are_read_leniently() {
        let t = |h, m| Some(NaiveTime::from_hms_opt(h, m, 0).unwrap());
        assert_eq!(parse_time("9"), t(9, 0));
        assert_eq!(parse_time("930"), t(9, 30));
        assert_eq!(parse_time("0930"), t(9, 30));
        assert_eq!(parse_time(" 9:30 "), t(9, 30));
        assert_eq!(parse_time("9.30"), t(9, 30));
        assert_eq!(parse_time("23 45"), t(23, 45));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("9:75"), None);
        assert_eq!(parse_time("soon"), None);
        assert_eq!(parse_time(""), None);
    }

    #[test]
    fn presets_round_trip() {
        let wed = d(12, 2);
        for r in [
            Repeat::Daily,
            Repeat::Weekly,
            Repeat::Weekdays,
            Repeat::Monthly,
            Repeat::Yearly,
        ] {
            let rule = preset_rule(&r, wed);
            assert_eq!(classify(Some(&rule), wed), (r, Ends::Never), "{rule}");
        }
        assert_eq!(preset_rule(&Repeat::Weekly, wed), "FREQ=WEEKLY;BYDAY=WE");
        assert_eq!(
            classify(Some("FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=4"), wed),
            (
                Repeat::Custom("FREQ=WEEKLY;BYDAY=MO,WE,FR".into()),
                Ends::Count(4)
            )
        );
        assert_eq!(
            classify(Some("FREQ=DAILY;UNTIL=20261231T235959Z"), wed),
            (Repeat::Daily, Ends::Until(d(12, 31)))
        );
        assert_eq!(classify(None, wed), (Repeat::None, Ends::Never));
        assert_eq!(repeat_labels(wed)[2], "Every week on Wednesday");
    }

    #[test]
    fn edit_keeps_what_the_form_does_not_show() {
        let ev = event(None);
        let mut f = Form::from_event(&ev, None, &cet());
        assert_eq!(
            (f.start_time.as_str(), f.end_time.as_str()),
            ("09:30", "09:45")
        );
        f.title = "  Daily sync ".into();
        f.end_time = "10:00".into();
        let out = f.to_event(Some(&ev), None, &cet()).unwrap();
        assert_eq!(out.title, "Daily sync");
        assert_eq!(out.server_id, Some(7));
        assert_eq!(out.meet_url, ev.meet_url);
        assert_eq!(out.alarms, vec![Alarm::display(5)]);
        assert_eq!(
            out.when,
            When::Timed {
                start: at(11, 30, 9, 30),
                end: at(11, 30, 10, 0),
                tz: "Europe/Copenhagen".into()
            }
        );
        assert_eq!(out.rrule, None);
    }

    #[test]
    fn colour_choices_and_round_trip() {
        // the calendar's first, then the nine presets
        let (choices, i) = color_choices(None);
        assert_eq!((choices.len(), i), (10, 0));
        assert_eq!(choices[0], None);
        assert_eq!(choices[1].as_deref(), Some("#f97207"));
        // a preset, in any case: its swatch
        assert_eq!(color_choices(Some("#D734CC")).1, 7);
        // another colour (set on the web): an extra swatch, last, so it can be kept
        let (choices, i) = color_choices(Some("#123456"));
        assert_eq!((choices.len(), i), (11, 10));
        assert_eq!(choices[10].as_deref(), Some("#123456"));
        assert_eq!(color_name(None), "Calendar colour");
        assert_eq!(color_name(Some("#23A662")), "Emerald");
        assert_eq!(color_name(Some("#123456")), "#123456");

        let mut ev = event(None);
        ev.color = Some("#9346ff".into());
        let mut f = Form::from_event(&ev, None, &cet());
        assert_eq!(f.color.as_deref(), Some("#9346ff"));
        f.title = "Renamed".into();
        let out = f.to_event(Some(&ev), None, &cet()).unwrap();
        assert_eq!(out.color.as_deref(), Some("#9346ff"), "kept");
        f.color = None;
        assert_eq!(f.to_event(Some(&ev), None, &cet()).unwrap().color, None);
        assert_eq!(Form::new_at(at(1, 1, 9, 0).naive_local(), 101).color, None);
    }

    #[test]
    fn new_event_and_validation() {
        let start = d(12, 2).and_hms_opt(14, 0, 0).unwrap();
        let mut f = Form::new_at(start, 101);
        assert_eq!(
            (f.start_time.as_str(), f.end_time.as_str()),
            ("14:00", "15:00")
        );
        let ev = f.to_event(None, None, &cet()).unwrap();
        assert_eq!(ev.title, "New event");
        assert_eq!(ev.server_id, None);

        f.end_time = "13:00".into();
        assert_eq!(
            f.to_event(None, None, &cet()).unwrap_err(),
            "The event must end after it starts."
        );
        f.end_time = "lunch".into();
        assert_eq!(
            f.to_event(None, None, &cet()).unwrap_err(),
            "Please enter times as HH:MM."
        );
        f.end_time = "15:00".into();
        f.repeat = Repeat::Custom("BYDAY=MO".into());
        assert!(f.to_event(None, None, &cet()).unwrap_err().contains("FREQ"));
        f.repeat = Repeat::Daily;
        f.ends = Ends::Until(d(12, 1));
        assert!(f.to_event(None, None, &cet()).is_err());
        f.ends = Ends::Count(3);
        assert_eq!(
            f.to_event(None, None, &cet()).unwrap().rrule.as_deref(),
            Some("FREQ=DAILY;COUNT=3")
        );
    }

    #[test]
    fn all_day_form_shows_the_last_day() {
        let mut ev = event(None);
        ev.when = When::AllDay {
            start: d(12, 4),
            end: d(12, 6),
        };
        let f = Form::from_event(&ev, None, &cet());
        assert!(f.all_day);
        assert_eq!((f.start_date, f.end_date), (d(12, 4), d(12, 5)));
        let out = f.to_event(Some(&ev), None, &cet()).unwrap();
        assert_eq!(out.when, ev.when);
    }

    #[test]
    fn end_follows_the_start() {
        let mut f = Form::new_at(d(12, 2).and_hms_opt(23, 0, 0).unwrap(), 1);
        let old = f.start_point().unwrap();
        f.start_time = "23:30".into();
        f.start_moved(old);
        assert_eq!((f.end_date, f.end_time.as_str()), (d(12, 3), "00:30"));
        let old = f.start_point().unwrap();
        f.start_date = d(12, 5);
        f.start_moved(old);
        assert_eq!((f.end_date, f.end_time.as_str()), (d(12, 6), "00:30"));
    }

    #[test]
    fn editing_an_occurrence_moves_the_series() {
        let ev = event(Some("FREQ=DAILY"));
        // the occurrence of Wednesday 2 December, moved from 09:30 to 10:00 and made 30 minutes long
        let occ = When::Timed {
            start: at(12, 2, 9, 30),
            end: at(12, 2, 9, 45),
            tz: "Europe/Copenhagen".into(),
        };
        let mut f = Form::from_event(&ev, Some(&occ), &cet());
        assert_eq!(
            f.start_date,
            d(12, 2),
            "the form shows the clicked occurrence"
        );
        f.start_time = "10:00".into();
        f.end_time = "10:30".into();
        let out = f.to_event(Some(&ev), Some(&occ), &cet()).unwrap();
        assert_eq!(
            out.when,
            When::Timed {
                start: at(11, 30, 10, 0),
                end: at(11, 30, 10, 30),
                tz: "Europe/Copenhagen".into()
            },
            "the series still starts on 30 November"
        );
        assert_eq!(out.rrule.as_deref(), Some("FREQ=DAILY"));
    }

    #[test]
    fn unchanged_custom_rule_is_kept_as_written() {
        let ev = event(Some("BYDAY=MO,WE;FREQ=WEEKLY"));
        let f = Form::from_event(&ev, None, &cet());
        assert_eq!(f.repeat, Repeat::Custom("BYDAY=MO,WE;FREQ=WEEKLY".into()));
        let out = f.to_event(Some(&ev), None, &cet()).unwrap();
        assert_eq!(out.rrule.as_deref(), Some("BYDAY=MO,WE;FREQ=WEEKLY"));
    }

    #[test]
    fn where_new_events_start() {
        let now = d(12, 2).and_hms_opt(14, 20, 0).unwrap();
        assert_eq!(
            new_event_start(now, d(11, 30), 7),
            d(12, 2).and_hms_opt(15, 0, 0).unwrap()
        );
        assert_eq!(
            new_event_start(now, d(12, 7), 7),
            d(12, 7).and_hms_opt(9, 0, 0).unwrap()
        );
        assert_eq!(
            slot_start(d(11, 30), 2, 14.7),
            d(12, 2).and_hms_opt(14, 30, 0).unwrap()
        );
    }

    fn contacts() -> Vec<Contact> {
        vec![
            Contact {
                id: 7,
                name: "Anna Jensen".into(),
                emails: vec!["anna@example.com".into()],
            },
            Contact {
                id: 8,
                name: "Bo Larsen".into(),
                emails: vec!["bo@example.com".into(), "bo@work.dk".into()],
            },
        ]
    }

    #[test]
    fn contact_suggestions() {
        let c = contacts();
        let labels = |q: &str, taken: &[String]| -> Vec<String> {
            suggestions(q, &c, taken)
                .into_iter()
                .map(|(l, _)| l)
                .collect()
        };
        assert_eq!(labels("ann", &[]), ["Anna Jensen <anna@example.com>"]);
        // "bo" starts Bo's name: before Anna, whose address does not contain it
        assert_eq!(
            labels("bo", &[]),
            ["Bo Larsen <bo@example.com>", "Bo Larsen <bo@work.dk>"]
        );
        assert_eq!(
            labels("bo", &["bo@example.com".into()]),
            ["Bo Larsen <bo@work.dk>"]
        );
        assert!(labels(" ", &[]).is_empty());
    }

    #[test]
    fn typed_participants() {
        let c = contacts();
        assert_eq!(
            typed_addresses("x@y.dk; Anna Jensen <anna@example.com>", &c, &[]),
            ["x@y.dk", "anna@example.com"]
        );
        // one contact matches: that one; two match: nothing (pick from the list)
        assert_eq!(typed_addresses("anna", &c, &[]), ["anna@example.com"]);
        assert!(typed_addresses("bo", &c, &[]).is_empty());
        assert!(typed_addresses("nobody", &c, &[]).is_empty());
    }

    #[test]
    fn finish_adds_people_and_meetings() {
        let me = Profile {
            email: "me@example.com".into(),
            name: "Me".into(),
        };
        let start = NaiveDate::from_ymd_opt(2026, 12, 7)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap();
        let mut f = Form::new_at(start, 1);
        f.guests = vec!["anna@example.com".into()];
        f.kmeet = true;
        f.kmeet_options.lobby = true;
        let ev = f.to_event(None, None, &Utc).unwrap();
        let (ev, req) = f.finish(ev, None, &contacts(), Some(&me));
        assert_eq!(ev.attendees.len(), 2, "guest and organizer");
        assert_eq!(ev.meet_url, None, "the push makes the room");
        assert!(req.notify);
        assert!(req.kmeet.is_some_and(|k| k.lobby));

        // an existing event without a link gets a plain one; unticking removes it
        let orig = ev.clone();
        let mut f = Form::from_event(&orig, None, &Utc);
        f.kmeet = true;
        let edited = f.to_event(Some(&orig), None, &Utc).unwrap();
        let (with_link, req) = f.finish(edited, Some(&orig), &[], Some(&me));
        assert!(with_link
            .meet_url
            .as_deref()
            .is_some_and(|u| u.contains("/cal-")));
        assert_eq!(req, PushRequest::default(), "no e-mail unless asked");
        f.kmeet = false;
        let edited = f.to_event(Some(&with_link), None, &Utc).unwrap();
        assert_eq!(
            f.finish(edited, Some(&with_link), &[], None).0.meet_url,
            None
        );
    }

    #[test]
    fn guest_lines() {
        let known = [Attendee {
            address: "me@example.com".into(),
            name: Some("Me".into()),
            state: "ACCEPTED".into(),
            organizer: true,
        }];
        assert_eq!(
            guest_line("me@example.com", &known, &[]),
            ("Me".into(), "me@example.com".into(), "organizer".into())
        );
        assert_eq!(
            guest_line("anna@example.com", &known, &contacts()),
            (
                "Anna Jensen".into(),
                "anna@example.com".into(),
                "new".into()
            )
        );
        assert_eq!(
            guest_line("x@y.dk", &known, &[]),
            ("x@y.dk".into(), String::new(), "new".into())
        );
    }

    #[test]
    fn only_this_occurrence_from_the_form() {
        let ev = event(Some("FREQ=DAILY"));
        let wed = When::Timed {
            start: at(12, 2, 9, 30),
            end: at(12, 2, 9, 45),
            tz: "Europe/Copenhagen".into(),
        };
        let opened = Form::from_event(&as_shown(&ev, &wed), Some(&wed), &cet());
        let mut f = opened.clone();
        f.title = "Stand-up (moved)".into();
        f.start_time = "11:00".into();
        f.end_time = "11:15".into();
        let Ok(OccurrenceOp::Change(m)) = f.only_this(&opened, &ev, &wed, &cet()) else {
            panic!("a change")
        };
        assert_eq!(
            m.original,
            d(12, 2).and_hms_opt(9, 30, 0).unwrap(),
            "named by its start from the rule"
        );
        assert_eq!(m.title, "Stand-up (moved)");
        assert_eq!(m.location, "Room 2");
        assert_eq!(
            m.when,
            When::Timed {
                start: at(12, 2, 11, 0),
                end: at(12, 2, 11, 15),
                tz: "Europe/Copenhagen".into()
            }
        );

        // the repeat is the series': refused; so is the colour
        let mut g = f.clone();
        g.repeat = Repeat::Weekly;
        assert!(g.only_this(&opened, &ev, &wed, &cet()).is_err());
        let mut g = f.clone();
        g.color = Some("#f97207".into());
        assert!(g.only_this(&opened, &ev, &wed, &cet()).is_err());

        // opened again, it shows its own title; "All" with that title untouched keeps the series'
        let mut ev2 = ev.clone();
        ev2.exceptions.apply(&OccurrenceOp::Change(m.clone()));
        let reopened = Form::from_event(&as_shown(&ev2, &m.when), Some(&m.when), &cet());
        assert_eq!(reopened.title, "Stand-up (moved)");
        let mut all = reopened.clone();
        all.notes = "new notes".into();
        all.keep_series_texts(&reopened, &ev2);
        assert_eq!(
            (all.title.as_str(), all.notes.as_str()),
            ("Stand-up", "new notes")
        );
    }

    #[test]
    fn this_and_later_from_the_form() {
        let ev = event(Some("FREQ=DAILY;COUNT=10"));
        let wed = When::Timed {
            start: at(12, 2, 9, 30),
            end: at(12, 2, 9, 45),
            tz: "Europe/Copenhagen".into(),
        };
        let opened = Form::from_event(&as_shown(&ev, &wed), Some(&wed), &cet());
        let mut f = opened.clone();
        f.title = "Stand-up, new room".into();
        f.location = "Room 5".into();
        f.start_time = "10:00".into();
        f.end_time = "10:15".into();
        let (split, req) = f
            .this_and_later(&opened, &ev, &wed, &cet(), &[], None)
            .unwrap();
        // the series ends on Tuesday, as it was
        assert_eq!(
            split.before.rrule.as_deref(),
            Some("FREQ=DAILY;UNTIL=20261201T235959Z")
        );
        assert_eq!(
            (split.before.title.as_str(), split.before.server_id),
            ("Stand-up", Some(7))
        );
        // a new series from Wednesday on, as the form says: 8 of the 10 left
        let a = &split.after;
        assert_eq!(a.server_id, None);
        assert_eq!(a.rrule.as_deref(), Some("FREQ=DAILY;COUNT=8"));
        assert_eq!(
            (a.title.as_str(), a.location.as_str()),
            ("Stand-up, new room", "Room 5")
        );
        assert_eq!(
            a.when,
            When::Timed {
                start: at(12, 2, 10, 0),
                end: at(12, 2, 10, 15),
                tz: "Europe/Copenhagen".into()
            }
        );
        assert_eq!(a.meet_url, ev.meet_url, "the series' meeting link");
        assert_eq!(req, PushRequest::default());

        // a new repeat is taken as written
        let mut g = f.clone();
        g.repeat = Repeat::Weekly;
        let (split, _) = g
            .this_and_later(&opened, &ev, &wed, &cet(), &[], None)
            .unwrap();
        assert!(split.after.rrule.unwrap().contains("FREQ=WEEKLY"));

        // from the first occurrence that is the whole series
        let first = ev.when.clone();
        let opened = Form::from_event(&ev, Some(&first), &cet());
        let mut f = opened.clone();
        f.title = "x".into();
        assert!(f
            .this_and_later(&opened, &ev, &first, &cet(), &[], None)
            .is_err());
    }

    #[test]
    fn reminder_lines() {
        let line = |n: &str, unit, kind| AlarmField {
            number: n.into(),
            unit,
            kind,
            repeat: 0,
            orig: None,
        };
        assert_eq!(AlarmField::new().to_alarm(), Ok(Alarm::display(10)));
        assert_eq!(line("2", 1, 0).to_alarm(), Ok(Alarm::display(120)));
        let mail = line(" 1 ", 2, 1).to_alarm().unwrap();
        assert_eq!((mail.minutes, mail.kind), (1440, AlarmKind::Email));
        assert_eq!(line("0", 0, 0).to_alarm(), Ok(Alarm::display(0)));
        assert!(line("x", 0, 0).to_alarm().is_err());
        assert!(line("-5", 0, 0).to_alarm().is_err());
        assert!(alarms_of(&[AlarmField::new(), line("", 1, 0)])
            .unwrap_err()
            .contains("hours"));

        // shown in the largest unit; an e-mail keeps its repeat, unless it becomes a notification
        let repeating = Alarm {
            minutes: 2880,
            kind: AlarmKind::Email,
            snooze: Some("DAILY".into()),
            extra: None,
        };
        let mut f = AlarmField::from_alarm(&repeating);
        assert_eq!(
            (f.number.as_str(), f.unit, f.kind, f.repeat),
            ("2", 2, 1, 2)
        );
        assert_eq!(f.to_alarm(), Ok(repeating.clone()));
        f.kind = 0;
        assert_eq!(f.to_alarm(), Ok(Alarm::display(2880)));
        // ... and back: the repeat chosen is still there
        f.kind = 1;
        assert_eq!(f.to_alarm(), Ok(repeating.clone()));

        // the repeat is chosen on the line: each choice is one the API takes
        let mut mail = line("1", 2, 1);
        let sent: Vec<_> = (0..ALARM_REPEATS.len())
            .map(|r| {
                mail.repeat = r;
                mail.to_alarm().unwrap().snooze
            })
            .collect();
        assert_eq!(
            sent,
            [
                None,
                Some("HOURLY".into()),
                Some("DAILY".into()),
                Some("WEEKLY".into())
            ]
        );
        assert_eq!(repeat_index(Some("WEEKLY")), 3);
        assert_eq!(repeat_index(Some("MONTHLY")), 0);
        assert_eq!(repeat_index(None), 0);
        let f = AlarmField::from_alarm(&Alarm::display(90));
        assert_eq!((f.number.as_str(), f.unit), ("90", 0));

        // a webhook is shown, not edited, and kept
        let hook = Alarm {
            minutes: 30,
            kind: AlarmKind::Webhook,
            snooze: None,
            extra: Some("77".into()),
        };
        let f = AlarmField::from_alarm(&hook);
        assert_eq!(f.fixed().as_deref(), Some("30 minutes before by webhook"));
        assert_eq!(f.to_alarm(), Ok(hook));
        assert_eq!(AlarmField::new().fixed(), None);
    }
}
