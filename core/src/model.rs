//! Calendars and events, and their conversion from and to the Infomaniak JSON.
//!
//! Dates: timed events keep UTC instants plus the IANA zone they were made in. All-day events are plain
//! dates with an exclusive end. The API wants wall-clock strings `"Y-m-d H:i:s"` with
//! `timezone_start`/`timezone_end` (not UTC, not ISO) and answers with ISO 8601 plus offset.

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const WALL_CLOCK: &str = "%Y-%m-%d %H:%M:%S";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Calendar {
    pub id: i64,
    pub name: String,
    /// `#rrggbb`
    pub color: String,
    pub is_default: bool,
    /// Shared or suggested calendars (`permission: "read"`): never push to them.
    pub read_only: bool,
}

impl Calendar {
    /// The name to show. Suggested public-holiday calendars are named like
    /// `PUBLIC_HOLIDAYS | suggested-locations-CH`: shown as "Public holidays (CH)".
    pub fn display_name(&self) -> String {
        match self.name.strip_prefix("PUBLIC_HOLIDAYS") {
            Some(rest) => match rest.rsplit_once('-').map(|(_, c)| c.trim()) {
                Some(c) if !c.is_empty() && c.len() <= 3 => format!("Public holidays ({c})"),
                _ => "Public holidays".to_string(),
            },
            None => self.name.clone(),
        }
    }

    pub fn from_api(v: &Value) -> Result<Self> {
        let id = v["id"]
            .as_i64()
            .ok_or_else(|| anyhow!("calendar without id"))?;
        let mut color = v["color"].as_str().unwrap_or("#3584e4").to_string();
        if !color.starts_with('#') {
            color.insert(0, '#');
        }
        Ok(Self {
            id,
            name: v["name"].as_str().unwrap_or("Calendar").to_string(),
            color,
            is_default: v["default"].as_bool().unwrap_or(false),
            read_only: matches!(v["permission"].as_str(), Some(p) if p != "owner" && p != "write"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    Timed {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        tz: String,
    },
    /// `end` is exclusive: a one-day event on the 4th ends on the 5th.
    AllDay { start: NaiveDate, end: NaiveDate },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attendee {
    pub address: String,
    pub name: Option<String>,
    /// `ACCEPTED`, `DECLINED`, `TENTATIVE`, `NEEDS-ACTION`
    pub state: String,
    pub organizer: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// `None` until the event exists on the server.
    pub server_id: Option<i64>,
    pub calendar_id: i64,
    pub title: String,
    pub description: String,
    pub location: String,
    pub when: When,
    /// RFC 5545 rule without the `RRULE:` prefix.
    pub rrule: Option<String>,
    pub meet_url: Option<String>,
    pub attendees: Vec<Attendee>,
    /// Reminders (the API's `alarms`), for the whole series.
    #[serde(default)]
    pub alarms: Vec<Alarm>,
    /// The event's own colour (`#rrggbb`); `None` = its calendar's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Single occurrences of a series deleted or changed (here or elsewhere). Changed here they are
    /// pushed as [`OccurrenceOp`]s; the series itself is not sent for them.
    #[serde(default, skip_serializing_if = "Exceptions::is_empty")]
    pub exceptions: Exceptions,
}

/// How a reminder reaches you (the API's `action` / `type`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlarmKind {
    /// A notification, shown by the apps (here: `reminders::due`).
    Display,
    /// An e-mail, sent by Infomaniak.
    Email,
    /// A webhook (`extra` = its id); made on the web, kept as it is here.
    Webhook,
}

impl AlarmKind {
    fn api(&self) -> &'static str {
        match self {
            AlarmKind::Display => "DISPLAY",
            AlarmKind::Email => "EMAIL",
            AlarmKind::Webhook => "WEBHOOK",
        }
    }

    /// Like the web app: anything unknown is a notification.
    fn from_api(s: &str) -> AlarmKind {
        match s {
            "EMAIL" => AlarmKind::Email,
            "WEBHOOK" => AlarmKind::Webhook,
            _ => AlarmKind::Display,
        }
    }
}

/// The repeats (`snooze`) the API takes besides none (docs/infomaniak-api.md, Reminders).
pub const SNOOZES: [&str; 3] = ["HOURLY", "DAILY", "WEEKLY"];

/// One reminder (docs/infomaniak-api.md, Reminders).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alarm {
    /// Before the start; all-day events: before 00:00 of the first day. 0 = at the start.
    pub minutes: i64,
    pub kind: AlarmKind,
    /// E-mail / webhook only: `HOURLY`, `DAILY`, `WEEKLY` (again until acknowledged); `None` = once.
    #[serde(default)]
    pub snooze: Option<String>,
    /// The webhook's id.
    #[serde(default)]
    pub extra: Option<String>,
}

impl Alarm {
    pub fn display(minutes: i64) -> Alarm {
        Alarm {
            minutes,
            kind: AlarmKind::Display,
            snooze: None,
            extra: None,
        }
    }

    /// From the read shape (`minutesBefore`, `action`) of an event, or the `type` of a default
    /// reminder (`GET /1/calendar/user?with=default_reminders`).
    pub fn from_api(v: &Value) -> Alarm {
        let kind = v["action"].as_str().or_else(|| v["type"].as_str());
        Alarm {
            minutes: v["minutesBefore"].as_i64().unwrap_or(0).max(0),
            kind: AlarmKind::from_api(kind.unwrap_or_default()),
            snooze: opt_str(v, "snooze").filter(|s| s != "NOSNOOZE"),
            extra: opt_str(v, "extra"),
        }
    }

    /// The write shape: the read shape sent back is refused (422), see docs/infomaniak-api.md.
    pub fn to_api(&self) -> Value {
        let (number, unit) = minutes_in_units(self.minutes);
        // only what the API takes: anything else would get every PUT of the event refused
        let snooze = match self.kind {
            AlarmKind::Display => None,
            _ => self
                .snooze
                .clone()
                .filter(|s| SNOOZES.contains(&s.as_str())),
        };
        json!({
            "uuid": "",
            "number": number,
            "unit": unit,
            "type": self.kind.api(),
            "type_extra": self.extra,
            "snooze": snooze,
        })
    }

    /// As a default reminder (`PUT /1/calendar/user/preference`): the read shape, no snooze.
    pub fn to_default_api(&self) -> Value {
        json!({
            "minutesBefore": self.minutes.max(0),
            "type": self.kind.api(),
            "extra": self.extra,
        })
    }
}

/// The largest unit the API takes (`minute`, `hour`, `day`) that divides `minutes`, as the web app
/// does: 1440 → (1, day), 90 → (90, minute).
pub fn minutes_in_units(minutes: i64) -> (i64, &'static str) {
    match minutes {
        m if m > 0 && m % 1440 == 0 => (m / 1440, "day"),
        m if m > 0 && m % 60 == 0 => (m / 60, "hour"),
        m => (m.max(0), "minute"),
    }
}

/// A series' occurrences that differ from its rule. Each is named by the start the rule gives it:
/// wall clock in the series' zone (midnight for an all-day series).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Exceptions {
    /// Deleted occurrences (`recurrence_exceptions` of the series).
    #[serde(default)]
    pub removed: Vec<NaiveDateTime>,
    /// Changed occurrences (`specific_oc` items of the list), with their own times and texts.
    #[serde(default)]
    pub moved: Vec<Moved>,
}

impl Exceptions {
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.moved.is_empty()
    }

    /// What `op` does to the occurrences, shown before it is pushed.
    pub fn apply(&mut self, op: &OccurrenceOp) {
        let original = op.original();
        self.moved.retain(|m| m.original != original);
        match op {
            OccurrenceOp::Delete { .. } => {
                if !self.removed.contains(&original) {
                    self.removed.push(original);
                }
            }
            OccurrenceOp::Change(m) => self.moved.push(m.clone()),
        }
    }
}

/// A change to one occurrence of a series ("only this one"), waiting for the push.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OccurrenceOp {
    /// Delete the occurrence the rule starts at `original` (see [`Exceptions`]).
    Delete { original: NaiveDateTime },
    /// Give it its own times and texts.
    Change(Moved),
}

impl OccurrenceOp {
    pub fn original(&self) -> NaiveDateTime {
        match self {
            OccurrenceOp::Delete { original } => *original,
            OccurrenceOp::Change(m) => m.original,
        }
    }

    /// The occurrence's name for the API: `recurrence_id` / `date`, wall clock in the series' zone.
    pub fn recurrence_id(&self) -> String {
        self.original().format(WALL_CLOCK).to_string()
    }
}

/// One occurrence of a series changed elsewhere: a copy with its own times, title, place and notes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Moved {
    /// The start the rule gives it (see [`Exceptions`]).
    pub original: NaiveDateTime,
    pub when: When,
    pub title: String,
    pub location: String,
    pub description: String,
}

/// How an occurrence of `series` is named in [`Exceptions`]: its start as wall clock in the
/// series' zone, midnight for all-day. `None` for a zone that cannot be read.
pub fn occurrence_key(occ: &When, series: &When) -> Option<NaiveDateTime> {
    match (occ, series) {
        (When::Timed { start, .. }, When::Timed { tz, .. }) => {
            Some(start.with_timezone(&parse_tz(tz).ok()?).naive_local())
        }
        (When::AllDay { start, .. }, _) => Some(start.and_time(NaiveTime::MIN)),
        (When::Timed { start, tz, .. }, When::AllDay { .. }) => Some(
            start
                .with_timezone(&parse_tz(tz).ok()?)
                .date_naive()
                .and_time(NaiveTime::MIN),
        ),
    }
}

/// A deleted occurrence as `recurrence_exceptions` gives it (seen 2026-12-06):
/// `{"date": "2026-12-17 10:00:00.000000", "timezone": "Europe/Copenhagen", "timezone_type": 3}`.
/// A plain string is read as the date too.
fn removed_occurrence(x: &Value, series: &When) -> Option<NaiveDateTime> {
    let text = x["date"].as_str().or_else(|| x.as_str())?;
    let text = text.get(..19).unwrap_or(text);
    let wall = NaiveDateTime::parse_from_str(text, WALL_CLOCK)
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d").map(|d| d.and_time(NaiveTime::MIN))
        })
        .ok()?;
    match series {
        When::AllDay { .. } => Some(wall.date().and_time(NaiveTime::MIN)),
        When::Timed { tz, .. } => {
            let zone = x["timezone"].as_str().unwrap_or(tz);
            if zone == tz {
                return Some(wall);
            }
            let at = parse_tz(zone).ok()?.from_local_datetime(&wall).earliest()?;
            Some(at.with_timezone(&parse_tz(tz).ok()?).naive_local())
        }
    }
}

/// An item of the event list that is a changed occurrence of `series` (`specific_oc: true`, its
/// `recurrence_id` the start the rule gives it), as a [`Moved`].
pub fn moved_occurrence(item: &Value, series: &When) -> Option<Moved> {
    if item["specific_oc"].as_bool() != Some(true) {
        return None;
    }
    let tz = match series {
        When::Timed { tz, .. } => tz.as_str(),
        When::AllDay { .. } => "UTC",
    };
    let (at, wall) = parse_api_datetime(item["recurrence_id"].as_str()?, tz).ok()?;
    let original = match series {
        When::Timed { .. } => at.with_timezone(&parse_tz(tz).ok()?).naive_local(),
        When::AllDay { .. } => wall.date().and_time(NaiveTime::MIN),
    };
    let ev = Event::from_api(item).ok()?;
    Some(Moved {
        original,
        when: ev.when,
        title: ev.title,
        location: ev.location,
        description: ev.description,
    })
}

/// The zone this computer is in, as an IANA name (`Europe/Copenhagen`), `UTC` if unknown.
pub fn local_timezone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string())
}

fn parse_tz(name: &str) -> Result<Tz> {
    name.parse::<Tz>()
        .map_err(|e| anyhow!("unknown time zone {name:?}: {e}"))
}

/// A date-time from the API: ISO 8601 with offset (what it answers), or a `Y-m-d H:i:s` wall clock in
/// `tz` (what it accepts). Returns the instant and the wall clock as written.
pub fn parse_api_datetime(s: &str, tz: &str) -> Result<(DateTime<Utc>, NaiveDateTime)> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok((dt.with_timezone(&Utc), dt.naive_local()));
    }
    let wall = NaiveDateTime::parse_from_str(s, WALL_CLOCK)
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        // all-day events come as bare dates ("2026-12-07", zone UTC): midnight
        .or_else(|_| NaiveDate::parse_from_str(s, "%Y-%m-%d").map(|d| d.and_time(NaiveTime::MIN)))
        .with_context(|| format!("bad date {s:?}"))?;
    let zone = parse_tz(tz)?;
    let local = zone
        .from_local_datetime(&wall)
        .earliest()
        .ok_or_else(|| anyhow!("{s} does not exist in {tz}"))?;
    Ok((local.with_timezone(&Utc), wall))
}

/// Wall clock of `t` in zone `tz`, as the API wants it.
pub fn wall_clock(t: &DateTime<Utc>, tz: &str) -> Result<String> {
    Ok(t.with_timezone(&parse_tz(tz)?)
        .format(WALL_CLOCK)
        .to_string())
}

fn str_field(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl Event {
    pub fn is_recurring(&self) -> bool {
        self.rrule.is_some()
    }

    pub fn from_api(v: &Value) -> Result<Self> {
        let calendar_id = v["calendar_id"]
            .as_i64()
            .ok_or_else(|| anyhow!("event without calendar_id"))?;
        let tz_start = opt_str(v, "timezone_start")
            .or_else(|| opt_str(v, "timezone"))
            .unwrap_or_else(|| "UTC".to_string());
        let tz_end = opt_str(v, "timezone_end").unwrap_or_else(|| tz_start.clone());
        let (start, start_wall) =
            parse_api_datetime(v["start"].as_str().unwrap_or_default(), &tz_start)?;
        let (end, end_wall) = parse_api_datetime(v["end"].as_str().unwrap_or_default(), &tz_end)?;
        let when = if v["fullday"].as_bool().unwrap_or(false) {
            let s = start_wall.date();
            let e = end_wall.date().max(s.succ_opt().unwrap_or(s));
            When::AllDay { start: s, end: e }
        } else {
            if end < start {
                bail!("event ends before it starts");
            }
            When::Timed {
                start,
                end,
                tz: tz_start,
            }
        };
        let attendees = v["attendees"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        Some(Attendee {
                            address: x["address"].as_str()?.to_string(),
                            name: opt_str(x, "name"),
                            state: x["state"].as_str().unwrap_or("NEEDS-ACTION").to_string(),
                            organizer: x["organizer"].as_bool().unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let removed = v["recurrence_exceptions"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| removed_occurrence(x, &when))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            server_id: v["id"].as_i64(),
            calendar_id,
            title: str_field(v, "title"),
            description: str_field(v, "description"),
            location: str_field(v, "location"),
            when,
            rrule: opt_str(v, "rrule").map(|r| r.trim_start_matches("RRULE:").to_string()),
            meet_url: opt_str(v, "meet_room_url"),
            attendees,
            alarms: v["alarms"]
                .as_array()
                .map(|a| a.iter().map(Alarm::from_api).collect())
                .unwrap_or_default(),
            color: opt_str(v, "color").filter(|c| !c.trim().is_empty()),
            exceptions: Exceptions {
                removed,
                moved: Vec::new(),
            },
        })
    }

    /// Body for POST/PUT. Starts from `base` (the fresh server copy) so fields we do not model
    /// (attachments, bookable_resource_id, ...) are kept. `alarms` is always sent, in the
    /// write shape: left out, the server deletes them; so is `color` when there is one (left out, the
    /// calendar's), in lowercase (the server refuses capitals). Its null fields are left
    /// out: the API refuses them sent back (`progress`, `recurrence_id`, ...; a PUT without them
    /// keeps them empty).
    pub fn to_api(&self, base: Option<&Value>) -> Result<Value> {
        let mut o: Map<String, Value> =
            base.and_then(Value::as_object).cloned().unwrap_or_default();
        o.retain(|_, v| !v.is_null());
        let (start, end, tz, fullday) = match &self.when {
            When::Timed { start, end, tz } => (
                wall_clock(start, tz)?,
                wall_clock(end, tz)?,
                tz.clone(),
                false,
            ),
            When::AllDay { start, end } => (
                format!("{} 00:00:00", start.format("%Y-%m-%d")),
                format!("{} 00:00:00", end.format("%Y-%m-%d")),
                o.get("timezone_start")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(local_timezone),
                true,
            ),
        };
        o.insert("calendar_id".into(), json!(self.calendar_id));
        o.insert("title".into(), json!(self.title));
        o.insert("description".into(), json!(self.description));
        // an empty location is refused ("must be a string"): left out, which also clears it
        match self.location.trim() {
            "" => o.remove("location"),
            place => o.insert("location".into(), json!(place)),
        };
        o.insert("start".into(), json!(start));
        o.insert("end".into(), json!(end));
        o.insert("timezone_start".into(), json!(tz));
        o.insert("timezone_end".into(), json!(tz));
        o.insert("fullday".into(), json!(fullday));
        o.insert(
            "rrule".into(),
            json!(self.rrule.clone().unwrap_or_default()),
        );
        o.insert(
            "meet_room_url".into(),
            json!(self.meet_url.clone().unwrap_or_default()),
        );
        o.entry("freebusy").or_insert(json!("busy"));
        o.entry("type").or_insert(json!("event"));
        // an attendee the server has already keeps its other keys (contactId, ...)
        let known: Vec<Value> = o
            .get("attendees")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let attendees: Vec<Value> = self
            .attendees
            .iter()
            .map(|a| {
                let mut obj = known
                    .iter()
                    .find(|k| {
                        k["address"]
                            .as_str()
                            .is_some_and(|x| x.eq_ignore_ascii_case(&a.address))
                    })
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                obj.insert("className".into(), json!("Attendee"));
                obj.insert("address".into(), json!(a.address));
                obj.insert("name".into(), json!(a.name));
                obj.insert("state".into(), json!(a.state));
                obj.insert("organizer".into(), json!(a.organizer));
                Value::Object(obj)
            })
            .collect();
        o.insert("attendees".into(), Value::Array(attendees));
        o.insert(
            "alarms".into(),
            Value::Array(self.alarms.iter().map(Alarm::to_api).collect()),
        );
        match &self.color {
            Some(c) => o.insert("color".into(), json!(c.trim().to_ascii_lowercase())),
            None => o.remove("color"),
        };
        if let Some(id) = self.server_id {
            o.insert("id".into(), json!(id));
            o.insert("parent_updated".into(), json!(false));
            o.insert("imip_request".into(), json!(false));
        }
        Ok(Value::Object(o))
    }
}

/// A contact from the address book, for participant suggestions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    pub id: i64,
    pub name: String,
    pub emails: Vec<String>,
}

impl Contact {
    /// `{id, name, emails[]}`; e-mails may also come as objects with `address`/`email`/`value`.
    pub fn from_api(v: &Value) -> Option<Contact> {
        let emails: Vec<String> = v["emails"]
            .as_array()?
            .iter()
            .filter_map(|e| {
                e.as_str()
                    .or_else(|| {
                        ["address", "email", "value"]
                            .iter()
                            .find_map(|k| e[*k].as_str())
                    })
                    .map(|s| s.trim().to_string())
            })
            .filter(|e| e.contains('@'))
            .collect();
        if emails.is_empty() {
            return None;
        }
        Some(Contact {
            id: v["id"].as_i64()?,
            name: v["name"].as_str().unwrap_or("").trim().to_string(),
            emails,
        })
    }
}

/// The account's own address and name (from `/2/profile`): the organizer of invitations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub email: String,
    pub name: String,
}

/// Participants for `emails`, in that order: people already invited keep their answer, new ones
/// wait for one (`NEEDS-ACTION`). With guests, the organizer (`me`) is added like the web app does.
pub fn build_attendees(
    emails: &[String],
    existing: &[Attendee],
    contacts: &[Contact],
    me: Option<&Profile>,
) -> Vec<Attendee> {
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    let contact_name = |addr: &str| {
        contacts
            .iter()
            .find(|c| c.emails.iter().any(|e| same(e, addr)))
            .map(|c| c.name.clone())
            .filter(|n| !n.is_empty())
    };
    let is_me = |addr: &str| me.is_some_and(|p| same(&p.email, addr));
    let mut out: Vec<Attendee> = Vec::new();
    for addr in emails.iter().map(|e| e.trim()).filter(|e| e.contains('@')) {
        if out.iter().any(|a| same(&a.address, addr)) {
            continue;
        }
        out.push(match existing.iter().find(|a| same(&a.address, addr)) {
            Some(a) => a.clone(),
            None => Attendee {
                address: addr.to_string(),
                name: contact_name(addr)
                    .or_else(|| me.filter(|_| is_me(addr)).map(|p| p.name.clone())),
                state: if is_me(addr) {
                    "ACCEPTED"
                } else {
                    "NEEDS-ACTION"
                }
                .into(),
                organizer: is_me(addr),
            },
        });
    }
    if let Some(me) = me.filter(|p| !p.email.is_empty()) {
        if !out.is_empty() && !out.iter().any(|a| a.organizer) {
            out.push(
                existing
                    .iter()
                    .find(|a| same(&a.address, &me.email))
                    .cloned()
                    .map(|mut a| {
                        a.organizer = true;
                        a
                    })
                    .unwrap_or_else(|| Attendee {
                        address: me.email.clone(),
                        name: Some(me.name.clone()).filter(|n| !n.is_empty()),
                        state: "ACCEPTED".into(),
                        organizer: true,
                    }),
            );
        }
    }
    out
}

pub const KMEET_HOST: &str = "kmeet.infomaniak.com";

/// Options for a new kMeet room (`POST /1/kmeet/rooms`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmeetOptions {
    /// Waiting room: the host lets people in.
    pub lobby: bool,
    pub password: bool,
    /// Microphones muted when people join.
    pub muted: bool,
    /// End-to-end encryption.
    pub e2ee: bool,
}

/// The meeting link to offer for opening, or None. The field comes from the server and may have
/// been written by someone else (a shared calendar, an invitation), and opening hands it to the
/// system (ShellExecute on Windows runs programs, paths and other URL schemes): only a plain
/// `https://` link with a host passes.
pub fn meet_link(url: &str) -> Option<&str> {
    let u = url.trim();
    let https = u
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    let host = u.get(8..).and_then(|rest| rest.chars().next());
    let plain = !u
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '<' | '>'));
    (https && plain && host.is_some_and(|c| c.is_alphanumeric())).then_some(u)
}

/// A kMeet link without the room API (no options): `https://kmeet.infomaniak.com/cal-<16 random>`.
pub fn random_kmeet_url() -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        // no OS randomness: still unpredictable enough for a meeting link
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes = t.to_le_bytes();
    }
    let slug: String = bytes
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect();
    format!("https://{KMEET_HOST}/cal-{slug}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_display_names() {
        let cal = |name: &str| Calendar {
            id: 1,
            name: name.into(),
            color: String::new(),
            is_default: false,
            read_only: true,
        };
        assert_eq!(
            cal("PUBLIC_HOLIDAYS | suggested-locations-CH").display_name(),
            "Public holidays (CH)"
        );
        assert_eq!(cal("PUBLIC_HOLIDAYS").display_name(), "Public holidays");
        assert_eq!(cal("Work").display_name(), "Work");
    }

    fn sample() -> Value {
        json!({
            "id": 42, "calendar_id": 101, "title": "Dentist", "description": "", "location": "Nørrebrogade 12",
            "start": "2026-12-03T16:00:00+01:00", "end": "2026-12-03T17:00:00+01:00",
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
            "fullday": false, "rrule": null, "color": "#ff0000",
            // as the real GET gives them (2026-12-07, trimmed)
            "alarms": [{"minutesBefore": 15, "action": "DISPLAY", "snooze": null, "extra": null, "uuid": "a1",
                        "date": null, "next": null, "acknowledged": null},
                       {"minutesBefore": 1440, "action": "EMAIL", "snooze": "HOURLY", "extra": null, "uuid": "a2"}]
        })
    }

    #[test]
    fn parses_timed_event() {
        let ev = Event::from_api(&sample()).unwrap();
        assert_eq!(ev.server_id, Some(42));
        assert_eq!(ev.rrule, None);
        match ev.when {
            When::Timed { start, end, ref tz } => {
                assert_eq!(start.to_rfc3339(), "2026-12-03T15:00:00+00:00");
                assert_eq!((end - start).num_minutes(), 60);
                assert_eq!(tz, "Europe/Copenhagen");
            }
            _ => panic!("expected timed"),
        }
    }

    /// The series and the changed occurrence as the real API gave them (2026-12-06, trimmed).
    #[test]
    fn reads_occurrences_changed_in_the_web_app() {
        let series = json!({
            "id": 9, "calendar_id": 101, "title": "Daily", "rrule": "FREQ=DAILY;COUNT=5", "fullday": false,
            "start": "2026-12-14T10:00:00+01:00", "end": "2026-12-14T11:00:00+01:00",
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
            "recurrence_exceptions": [{"date": "2026-12-17 10:00:00.000000",
                                       "timezone": "Europe/Copenhagen", "timezone_type": 3}]
        });
        let ev = Event::from_api(&series).unwrap();
        let wall = |s: &str| NaiveDateTime::parse_from_str(s, WALL_CLOCK).unwrap();
        assert_eq!(ev.exceptions.removed, vec![wall("2026-12-17 10:00:00")]);

        let mut item = series.clone();
        item["start"] = json!("2026-12-16T16:00:00+01:00");
        item["end"] = json!("2026-12-16T17:00:00+01:00");
        item["recurrence_id"] = json!("2026-12-16T10:00:00+01:00");
        item["title"] = json!("Daily (moved)");
        assert!(
            moved_occurrence(&item, &ev.when).is_none(),
            "only specific_oc items"
        );
        item["specific_oc"] = json!(true);
        let m = moved_occurrence(&item, &ev.when).unwrap();
        assert_eq!(m.original, wall("2026-12-16 10:00:00"));
        assert_eq!(m.title, "Daily (moved)");
        assert_eq!(
            m.when,
            When::Timed {
                start: Utc.with_ymd_and_hms(2026, 12, 16, 15, 0, 0).unwrap(),
                end: Utc.with_ymd_and_hms(2026, 12, 16, 16, 0, 0).unwrap(),
                tz: "Europe/Copenhagen".into(),
            }
        );
    }

    #[test]
    fn parses_all_day_event_with_bare_dates() {
        // as the real API answers (2026-12-06)
        let raw = json!({
            "id": 7, "calendar_id": 101, "title": "Off", "fullday": true,
            "start": "2026-12-07", "end": "2026-12-08", "timezone_start": "UTC", "timezone_end": "UTC"
        });
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert_eq!(
            Event::from_api(&raw).unwrap().when,
            When::AllDay {
                start: d("2026-12-07"),
                end: d("2026-12-08")
            }
        );
    }

    #[test]
    fn to_api_leaves_out_nulls_and_an_empty_location() {
        let mut raw = sample();
        raw["progress"] = Value::Null;
        raw["recurrence_id"] = Value::Null;
        let mut ev = Event::from_api(&raw).unwrap();
        let body = ev.to_api(Some(&raw)).unwrap();
        assert!(body.get("progress").is_none() && body.get("recurrence_id").is_none());
        assert_eq!(body["color"], "#ff0000", "values are kept");
        assert_eq!(body["location"], "Nørrebrogade 12");
        ev.location = " ".into();
        let body = ev.to_api(Some(&raw)).unwrap();
        assert!(body.get("location").is_none(), "left out, which clears it");
        assert_eq!(body["description"], "", "an empty description is fine");
    }

    #[test]
    fn to_api_sends_wall_clock_and_keeps_unknown_fields() {
        let raw = sample();
        let ev = Event::from_api(&raw).unwrap();
        let body = ev.to_api(Some(&raw)).unwrap();
        assert_eq!(body["start"], "2026-12-03 16:00:00");
        assert_eq!(body["end"], "2026-12-03 17:00:00");
        assert_eq!(body["timezone_start"], "Europe/Copenhagen");
        assert_eq!(body["color"], "#ff0000");
        assert_eq!(body["rrule"], "");
    }

    #[test]
    fn alarms_are_read_and_sent_in_the_write_shape() {
        let raw = sample();
        let mut ev = Event::from_api(&raw).unwrap();
        assert_eq!(
            ev.alarms,
            vec![
                Alarm::display(15),
                Alarm {
                    minutes: 1440,
                    kind: AlarmKind::Email,
                    snooze: Some("HOURLY".into()),
                    extra: None
                }
            ]
        );
        // the read shape sent back is refused (422): number + unit + type instead
        let body = ev.to_api(Some(&raw)).unwrap();
        assert_eq!(
            body["alarms"],
            json!([
                {"uuid": "", "number": 15, "unit": "minute", "type": "DISPLAY", "type_extra": null, "snooze": null},
                {"uuid": "", "number": 1, "unit": "day", "type": "EMAIL", "type_extra": null, "snooze": "HOURLY"}
            ])
        );
        // none: an empty list, never left out (a PUT without alarms deletes them, but say so)
        ev.alarms.clear();
        assert_eq!(ev.to_api(Some(&raw)).unwrap()["alarms"], json!([]));
        assert_eq!(ev.to_api(None).unwrap()["alarms"], json!([]));
    }

    #[test]
    fn alarm_units_and_odd_values() {
        assert_eq!(minutes_in_units(0), (0, "minute"));
        assert_eq!(minutes_in_units(90), (90, "minute"));
        assert_eq!(minutes_in_units(120), (2, "hour"));
        assert_eq!(minutes_in_units(2880), (2, "day"));
        assert_eq!(minutes_in_units(-5), (0, "minute"));
        // a default reminder (`type`, not `action`), a webhook, an unknown action, a NOSNOOZE
        let d = Alarm::from_api(&json!({"minutesBefore": 10, "type": "DISPLAY", "extra": null}));
        assert_eq!(d, Alarm::display(10));
        let w = Alarm::from_api(&json!({"minutesBefore": 5, "action": "WEBHOOK", "extra": "77"}));
        assert_eq!(
            (w.kind.clone(), w.extra.as_deref()),
            (AlarmKind::Webhook, Some("77"))
        );
        assert_eq!(w.to_api()["type_extra"], "77");
        let odd =
            Alarm::from_api(&json!({"minutesBefore": 5, "action": "SMS", "snooze": "NOSNOOZE"}));
        assert_eq!(odd, Alarm::display(5));
        // a notification never repeats (the web sends null for DISPLAY)
        let mut n = Alarm::display(5);
        n.snooze = Some("DAILY".into());
        assert_eq!(n.to_api()["snooze"], Value::Null);
        // an e-mail sends its repeat, but only one the API takes (422 for the rest)
        let mut mail = Alarm {
            kind: AlarmKind::Email,
            snooze: Some("WEEKLY".into()),
            ..Alarm::display(60)
        };
        assert_eq!(mail.to_api()["snooze"], "WEEKLY");
        mail.snooze = Some("hourly".into());
        assert_eq!(mail.to_api()["snooze"], Value::Null);
    }

    #[test]
    fn all_day_has_exclusive_end() {
        let mut raw = sample();
        raw["fullday"] = json!(true);
        raw["start"] = json!("2026-12-04T00:00:00+01:00");
        raw["end"] = json!("2026-12-06T00:00:00+01:00");
        let ev = Event::from_api(&raw).unwrap();
        assert_eq!(
            ev.when,
            When::AllDay {
                start: NaiveDate::from_ymd_opt(2026, 12, 4).unwrap(),
                end: NaiveDate::from_ymd_opt(2026, 12, 6).unwrap()
            }
        );
        let body = ev.to_api(Some(&raw)).unwrap();
        assert_eq!(body["start"], "2026-12-04 00:00:00");
        assert_eq!(body["end"], "2026-12-06 00:00:00");
        assert_eq!(body["fullday"], true);
    }

    #[test]
    fn wall_clock_input_is_read_in_its_zone() {
        let (utc, wall) = parse_api_datetime("2026-07-01 12:00:00", "Europe/Copenhagen").unwrap();
        assert_eq!(utc.to_rfc3339(), "2026-07-01T10:00:00+00:00");
        assert_eq!(wall.to_string(), "2026-07-01 12:00:00");
    }

    fn att(address: &str, state: &str, organizer: bool) -> Attendee {
        Attendee {
            address: address.into(),
            name: None,
            state: state.into(),
            organizer,
        }
    }

    #[test]
    fn attendees_keep_answers_and_get_an_organizer() {
        let me = Profile {
            email: "me@example.com".into(),
            name: "Me Myself".into(),
        };
        let contacts = [Contact {
            id: 7,
            name: "Anna Jensen".into(),
            emails: vec!["anna@example.com".into()],
        }];
        let existing = [att("bo@example.com", "ACCEPTED", false)];
        let out = build_attendees(
            &[
                "Bo@example.com".into(),
                "anna@example.com".into(),
                "nope".into(),
            ],
            &existing,
            &contacts,
            Some(&me),
        );
        let got: Vec<(&str, Option<&str>, &str, bool)> = out
            .iter()
            .map(|a| {
                (
                    a.address.as_str(),
                    a.name.as_deref(),
                    a.state.as_str(),
                    a.organizer,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("bo@example.com", None, "ACCEPTED", false),
                (
                    "anna@example.com",
                    Some("Anna Jensen"),
                    "NEEDS-ACTION",
                    false
                ),
                ("me@example.com", Some("Me Myself"), "ACCEPTED", true),
            ]
        );
        // nobody invited: no organizer either
        assert!(build_attendees(&[], &existing, &contacts, Some(&me)).is_empty());
    }

    #[test]
    fn put_keeps_attendee_keys_the_server_has() {
        let mut ev = Event::from_api(&json!({
            "id": 5, "calendar_id": 1, "title": "x",
            "start": "2026-12-03T11:30:00+01:00", "end": "2026-12-03T12:30:00+01:00",
            "timezone_start": "Europe/Copenhagen", "timezone_end": "Europe/Copenhagen",
        }))
        .unwrap();
        ev.attendees = vec![att("anna@example.com", "ACCEPTED", false)];
        let base = json!({"attendees": [{"address": "ANNA@example.com", "contactId": 7, "state": "NEEDS-ACTION"}]});
        let body = ev.to_api(Some(&base)).unwrap();
        assert_eq!(body["attendees"][0]["contactId"], 7);
        assert_eq!(body["attendees"][0]["state"], "ACCEPTED");
    }

    #[test]
    fn only_plain_https_meeting_links_are_opened() {
        for ok in [
            "https://kmeet.infomaniak.com/abc-def",
            "  HTTPS://kmeet.infomaniak.com/x  ",
            "https://meet.example.org/room?x=1#y",
        ] {
            assert_eq!(meet_link(ok), Some(ok.trim()), "{ok}");
        }
        for bad in [
            "",
            "file:///home/me/run.sh",
            "C:\\Windows\\System32\\calc.exe",
            "\\\\host\\share\\x.exe",
            "ms-settings:",
            "search-ms:query=x",
            "http://kmeet.infomaniak.com/plain",
            "javascript:alert(1)",
            "https://",
            "https:///etc/passwd",
            "https://host/a b",
            "https://host/\"quoted\"",
            "https://host/\\..\\x",
            "https://host/\nnext",
        ] {
            assert_eq!(meet_link(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn contacts_and_meeting_links() {
        let c = Contact::from_api(
            &json!({"id": 3, "name": "Bo", "emails": ["bo@x.dk", {"address": "b@y.dk"}, "nope"]}),
        );
        assert_eq!(c.unwrap().emails, ["bo@x.dk", "b@y.dk"]);
        assert!(Contact::from_api(&json!({"id": 4, "name": "No mail", "emails": []})).is_none());
        let (a, b) = (random_kmeet_url(), random_kmeet_url());
        assert!(
            a.starts_with("https://kmeet.infomaniak.com/cal-") && a.len() == 49,
            "{a}"
        );
        assert_ne!(a, b);
    }

    #[test]
    fn default_reminders_go_in_the_read_shape() {
        let email = Alarm {
            kind: AlarmKind::Email,
            snooze: Some("HOURLY".into()),
            ..Alarm::display(1440)
        };
        assert_eq!(
            email.to_default_api(),
            json!({"minutesBefore": 1440, "type": "EMAIL", "extra": null})
        );
        let back = Alarm::from_api(&email.to_default_api());
        assert_eq!((back.minutes, back.kind), (1440, AlarmKind::Email));
    }
}
