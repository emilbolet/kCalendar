//! Tasks (the calendar's to-dos): events with `type: "todo"` on the server, kept apart here (their
//! own table, list and window). What the API wants is in docs/infomaniak-api.md ("Tasks").

use anyhow::{anyhow, Result};
use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::model::local_timezone;

/// The server's `type` of a task.
pub const TODO: &str = "todo";

/// Priorities as the web app writes them (its default is 5).
pub const PRIORITY_HIGH: i32 = 1;
pub const PRIORITY_NORMAL: i32 = 5;
pub const PRIORITY_LOW: i32 = 9;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub server_id: Option<i64>,
    pub calendar_id: i64,
    pub title: String,
    pub description: String,
    /// The day it is due, if any.
    pub due: Option<NaiveDate>,
    pub done: bool,
    /// 1 (high) to 9 (low), 5 normal.
    pub priority: i32,
    /// 0-100; 100 when done.
    pub progress: i32,
}

impl Task {
    pub fn new(calendar_id: i64) -> Task {
        Task {
            server_id: None,
            calendar_id,
            title: String::new(),
            description: String::new(),
            due: None,
            done: false,
            priority: PRIORITY_NORMAL,
            progress: 0,
        }
    }

    /// A task as `GET /pim/task` or `/pim/event/{id}` gives it: `due_date` a bare date or null.
    pub fn from_api(v: &Value) -> Result<Task> {
        let id = v["id"].as_i64().ok_or_else(|| anyhow!("task without id"))?;
        let due = v["due_date"]
            .as_str()
            .map(|s| {
                let day = s.get(..10).unwrap_or(s);
                NaiveDate::parse_from_str(day, "%Y-%m-%d")
                    .map_err(|e| anyhow!("task {id}: due date {s:?}: {e}"))
            })
            .transpose()?;
        Ok(Task {
            server_id: Some(id),
            calendar_id: v["calendar_id"]
                .as_i64()
                .ok_or_else(|| anyhow!("task {id} without calendar"))?,
            title: v["title"].as_str().unwrap_or_default().to_string(),
            description: v["description"].as_str().unwrap_or_default().to_string(),
            due,
            done: v["done"].as_bool().unwrap_or(false),
            priority: v["priority"].as_i64().unwrap_or(PRIORITY_NORMAL as i64) as i32,
            progress: v["progress"].as_i64().unwrap_or(0) as i32,
        })
    }

    /// The body for POST (`base` None) or PUT (`base` the server's copy, whose unknown fields are
    /// kept). A PUT is refused without `start`/`end` (`Y-m-d H:i:s`) and the zones: they are the
    /// due day, or today for a task without one (`due_date` null then).
    pub fn to_api(&self, base: Option<&Value>) -> Value {
        let mut o: Map<String, Value> =
            base.and_then(Value::as_object).cloned().unwrap_or_default();
        o.retain(|_, v| !v.is_null());
        // read-only or server-made fields; a bare-date due_date would be refused
        for k in ["id", "created_at", "updated_at", "raw", "has_attachments"] {
            o.remove(k);
        }
        let due = self
            .due
            .map(|d| format!("{} 00:00:00", d.format("%Y-%m-%d")));
        o.insert("type".into(), json!(TODO));
        o.insert("calendar_id".into(), json!(self.calendar_id));
        o.insert("title".into(), json!(self.title));
        o.insert("description".into(), json!(self.description));
        o.insert("due_date".into(), json!(due));
        o.insert("done".into(), json!(self.done));
        o.insert("priority".into(), json!(self.priority));
        o.insert("progress".into(), json!(self.progress));
        // an empty location is refused on events ("must be a string"): left out
        if o.get("location").and_then(Value::as_str) == Some("") {
            o.remove("location");
        }
        if base.is_some() {
            let day = due.unwrap_or_else(|| {
                format!("{} 00:00:00", Local::now().date_naive().format("%Y-%m-%d"))
            });
            let tz = local_timezone();
            o.insert("start".into(), json!(day));
            o.insert("end".into(), json!(day));
            o.insert("timezone_start".into(), json!(tz));
            o.insert("timezone_end".into(), json!(tz));
            o.insert("fullday".into(), json!(true));
        }
        Value::Object(o)
    }

    /// Ticked off or not: `progress` follows (100 when done, back to 0 if it was 100).
    pub fn set_done(&mut self, done: bool) {
        self.done = done;
        if done {
            self.progress = 100;
        } else if self.progress >= 100 {
            self.progress = 0;
        }
    }

    /// Sort key for the list: by due day (none last), then priority, then title.
    pub fn order_key(&self) -> (NaiveDate, i32, String) {
        (
            self.due.unwrap_or(NaiveDate::MAX),
            self.priority,
            self.title.to_lowercase(),
        )
    }
}

/// Three-way merge of a task changed here (`local`) and on the server (`fresh`) since `base`:
/// each field the local side did not change takes the server's value.
pub fn merge(local: &Task, base: &Task, fresh: &Task) -> Task {
    fn pick<T: PartialEq + Clone>(l: &T, b: &T, f: &T) -> T {
        if l == b {
            f.clone()
        } else {
            l.clone()
        }
    }
    Task {
        server_id: fresh.server_id.or(local.server_id),
        calendar_id: pick(&local.calendar_id, &base.calendar_id, &fresh.calendar_id),
        title: pick(&local.title, &base.title, &fresh.title),
        description: pick(&local.description, &base.description, &fresh.description),
        due: pick(&local.due, &base.due, &fresh.due),
        done: pick(&local.done, &base.done, &fresh.done),
        priority: pick(&local.priority, &base.priority, &fresh.priority),
        progress: pick(&local.progress, &base.progress, &fresh.progress),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> Value {
        json!({"calendar_id": 101, "created_at": "2026-12-06T09:46:12+01:00", "description": "",
               "done": false, "due_date": "2027-01-12", "has_attachments": false, "id": 7,
               "location": "", "priority": 5, "private": false, "progress": 0, "raw": null,
               "title": "Pay invoice", "type": "todo", "updated_at": "2026-12-06T09:46:12+01:00"})
    }

    #[test]
    fn read_as_the_api_gives_it() {
        let t = Task::from_api(&raw()).unwrap();
        assert_eq!(t.due, NaiveDate::from_ymd_opt(2027, 1, 12));
        assert_eq!((t.server_id, t.calendar_id, t.done), (Some(7), 101, false));
        let mut undated = raw();
        undated["due_date"] = Value::Null;
        assert_eq!(Task::from_api(&undated).unwrap().due, None);
    }

    #[test]
    fn put_body_has_start_end_and_zones() {
        let mut t = Task::from_api(&raw()).unwrap();
        t.title = "Pay the invoice".into();
        t.set_done(true);
        let b = t.to_api(Some(&raw()));
        assert_eq!(b["start"], "2027-01-12 00:00:00");
        assert_eq!(b["end"], "2027-01-12 00:00:00");
        assert_eq!(b["due_date"], "2027-01-12 00:00:00");
        assert!(b["timezone_start"].is_string() && b["timezone_end"].is_string());
        assert_eq!(
            (b["done"].as_bool(), b["progress"].as_i64()),
            (Some(true), Some(100))
        );
        assert_eq!(b["private"], false, "unknown fields are kept");
        for gone in ["id", "created_at", "updated_at", "raw", "location"] {
            assert!(b.get(gone).is_none(), "{gone}");
        }
        // no due date: null, with start/end today
        t.due = None;
        let b = t.to_api(Some(&raw()));
        assert!(b["due_date"].is_null() && b["start"].is_string());
        // POST: no start/end
        let b = Task::new(101).to_api(None);
        assert!(b.get("start").is_none() && b["type"] == "todo");
    }

    #[test]
    fn checkbox_and_merge() {
        let base = Task::from_api(&raw()).unwrap();
        let mut ticked = base.clone();
        ticked.set_done(true);
        assert_eq!(ticked.progress, 100);
        ticked.set_done(false);
        assert_eq!(ticked.progress, 0);
        ticked.set_done(true);

        let mut fresh = base.clone();
        fresh.description = "added on the web".into();
        let m = merge(&ticked, &base, &fresh);
        assert!(m.done && m.description == "added on the web");
    }
}
