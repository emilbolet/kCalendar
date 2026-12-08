//! Blocking client for the Infomaniak REST API (see docs/infomaniak-api.md). Only the sync thread and
//! the account check use it; the UI never does.

use std::time::Duration;

use serde_json::{json, Value};

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Offline, timeout, 5xx or 429: try again later, keep local changes.
    #[error("network problem: {0}")]
    Network(String),
    /// 401/403: the token is wrong, expired or lacks a scope.
    #[error("the API token was refused")]
    Auth,
    #[error("not found")]
    NotFound,
    #[error("API error {status}: {message}")]
    Api { status: u16, message: String },
}

pub type ApiResult<T> = Result<T, ApiError>;

/// The address book as `contacts()` got it.
#[derive(Debug)]
pub enum Contacts {
    /// Not changed since the ETag sent along (HTTP 304).
    Unchanged,
    /// `data[]` with `id`, `name`, `emails[]`, and the list's ETag for next time.
    List {
        items: Vec<Value>,
        etag: Option<String>,
    },
}

pub struct InfomaniakApi {
    base: String,
    token: String,
    agent: ureq::Agent,
}

/// A successful answer's `data`.
fn data(resp: ureq::Response) -> ApiResult<Value> {
    let v: Value = resp
        .into_json()
        .map_err(|e| ApiError::Network(format!("bad answer: {e}")))?;
    if v["result"] == "error" {
        return Err(ApiError::Api {
            status: 200,
            message: describe(&v.to_string()),
        });
    }
    Ok(v.get("data").cloned().unwrap_or(Value::Null))
}

/// A failed request as an `ApiError`.
fn failure(method: &str, path: &str, query: &[(&str, &str)], e: ureq::Error) -> ApiError {
    match e {
        ureq::Error::Status(code, r) => {
            let body = r.into_string().unwrap_or_default();
            log::warn!("{method} {path} {query:?}: HTTP {code} {}", describe(&body));
            match code {
                401 | 403 => ApiError::Auth,
                404 => ApiError::NotFound,
                429 | 500..=599 => ApiError::Network(format!("HTTP {code}")),
                _ => ApiError::Api {
                    status: code,
                    message: describe(&body),
                },
            }
        }
        ureq::Error::Transport(t) => ApiError::Network(t.to_string()),
    }
}

/// `{"result": "error", "error": {"description": ...}}` → a short message.
fn describe(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let err = &v["error"];
            let mut msg = err["description"].as_str()?.to_string();
            if let Some(items) = err["errors"].as_array() {
                for i in items.iter().filter_map(|i| i["description"].as_str()) {
                    msg.push(' ');
                    msg.push_str(i);
                }
            }
            Some(msg)
        })
        .unwrap_or_else(|| body.chars().take(200).collect())
}

impl InfomaniakApi {
    pub fn new(base: impl Into<String>, token: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("kCalendar/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            token: token.into(),
            agent,
        }
    }

    fn request(&self, method: &str, path: &str, query: &[(&str, &str)]) -> ureq::Request {
        let mut req = self
            .agent
            .request(method, &format!("{}{}", self.base, path))
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/json");
        for (k, v) in query {
            req = req.query(k, v);
        }
        // method, path and query only: never the headers (the token is in them)
        log::debug!("{method} {path} {query:?}");
        req
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> ApiResult<Value> {
        let req = self.request(method, path, query);
        let resp = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        data(resp.map_err(|e| failure(method, path, query, e))?)
    }

    pub fn profile(&self) -> ApiResult<Value> {
        self.call("GET", "/2/profile", &[], None)
    }

    /// The account's default reminders for new events (`data.default_reminders[]`, read shape with
    /// `type` for `action`): see docs/infomaniak-api.md, Reminders.
    pub fn default_reminders(&self) -> ApiResult<Vec<Value>> {
        let data = self.call(
            "GET",
            "/1/calendar/user",
            &[("with", "default_reminders")],
            None,
        )?;
        Ok(data["default_reminders"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// The calendar list is `data.calendars[]` in the docs; accept a bare `data[]` too.
    /// Replaces the account's default reminders (`{minutesBefore, type, extra}` each; the other
    /// preferences stay as they are).
    pub fn set_default_reminders(&self, list: &[Value]) -> ApiResult<()> {
        self.call(
            "PUT",
            "/1/calendar/user/preference",
            &[],
            Some(&serde_json::json!({ "default_reminders": list })),
        )?;
        Ok(())
    }

    pub fn calendars(&self) -> ApiResult<Vec<Value>> {
        let data = self.call("GET", "/1/calendar/pim/calendar", &[], None)?;
        let list = data.get("calendars").unwrap_or(&data);
        Ok(list.as_array().cloned().unwrap_or_default())
    }

    /// Events in `[from, to)`; both wall clock `Y-m-d H:i:s` in the profile's zone. The API refuses
    /// ranges longer than about a month, so callers ask in chunks (`sync::CHUNK_DAYS`).
    pub fn events(&self, calendar_id: i64, from: &str, to: &str) -> ApiResult<Vec<Value>> {
        let id = calendar_id.to_string();
        let data = self.call(
            "GET",
            "/1/calendar/pim/event",
            &[("calendar_id", &id), ("from", from), ("to", to)],
            None,
        )?;
        let list = data.get("events").unwrap_or(&data);
        Ok(list.as_array().cloned().unwrap_or_default())
    }

    /// One event, with attendees (the list leaves them out).
    pub fn event(&self, id: i64) -> ApiResult<Value> {
        self.call("GET", &format!("/1/calendar/pim/event/{id}"), &[], None)
    }

    /// Returns the new server id.
    pub fn create_event(&self, body: &Value) -> ApiResult<i64> {
        let data = self.call("POST", "/1/calendar/pim/event", &[], Some(body))?;
        data["id"]
            .as_i64()
            .or_else(|| data.as_i64())
            .ok_or_else(|| ApiError::Api {
                status: 200,
                message: "create answered without an id".into(),
            })
    }

    pub fn update_event(&self, id: i64, body: &Value) -> ApiResult<()> {
        self.call(
            "PUT",
            &format!("/1/calendar/pim/event/{id}"),
            &[],
            Some(body),
        )
        .map(|_| ())
    }

    /// Every task of a calendar, dated or not (no date range).
    pub fn tasks(&self, calendar_id: i64) -> ApiResult<Vec<Value>> {
        let cal = calendar_id.to_string();
        let data = self.call(
            "GET",
            "/1/calendar/pim/task",
            &[("calendar_id", &cal)],
            None,
        )?;
        Ok(data.as_array().cloned().unwrap_or_default())
    }

    /// Deletes one occurrence of the series `id` (`recurrence_id`: its start from the rule, wall
    /// clock in the series' zone). Without `scope` the server would delete the whole series.
    pub fn delete_occurrence(
        &self,
        id: i64,
        calendar_id: i64,
        recurrence_id: &str,
        notify: bool,
    ) -> ApiResult<()> {
        let cal = calendar_id.to_string();
        let body =
            json!({"recurrence_id": recurrence_id, "scope": "one", "notifyAttendees": notify});
        self.call(
            "DELETE",
            &format!("/1/calendar/pim/event/{id}"),
            &[("calendar_id", &cal)],
            Some(&body),
        )
        .map(|_| ())
    }

    pub fn delete_event(&self, id: i64, calendar_id: i64, notify: bool) -> ApiResult<()> {
        let cal = calendar_id.to_string();
        let body = json!({"notifyAttendees": notify, "imip_request": notify});
        match self.call(
            "DELETE",
            &format!("/1/calendar/pim/event/{id}"),
            &[("calendar_id", &cal)],
            Some(&body),
        ) {
            Ok(_) | Err(ApiError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

impl InfomaniakApi {
    /// The address book, unless it is unchanged since `etag` (the list's ETag of the last time).
    pub fn contacts(&self, etag: Option<&str>) -> ApiResult<Contacts> {
        let (path, query) = ("/1/calendar/pim/contact/all", &[("with", "emails")]);
        let mut req = self.request("GET", path, query);
        if let Some(e) = etag {
            req = req.set("If-None-Match", e);
        }
        let resp = req.call().map_err(|e| failure("GET", path, query, e))?;
        if resp.status() == 304 {
            return Ok(Contacts::Unchanged);
        }
        let etag = resp.header("etag").map(str::to_string);
        let items = data(resp)?.as_array().cloned().unwrap_or_default();
        Ok(Contacts::List { items, etag })
    }

    /// Creates a kMeet room and its calendar event. `start`/`end` are wall clock `Y-m-d H:i:s` in
    /// `tz`. Returns the room URL and the new event's id (when the answer has one).
    pub fn create_kmeet_room(
        &self,
        calendar_id: i64,
        title: &str,
        (start, end, tz): (&str, &str, &str),
        opts: &crate::model::KmeetOptions,
    ) -> ApiResult<(String, Option<i64>)> {
        let host = crate::model::KMEET_HOST;
        let body = json!({
            "calendar_id": calendar_id,
            "starting_at": start,
            "ending_at": end,
            "timezone": tz,
            "hostname": host,
            "title": title,
            "options": {
                "subject": title,
                "start_audio_muted": opts.muted,
                "enable_recording": false,
                "enable_moderator_video": true,
                "start_audio_only": false,
                "lobby_enabled": opts.lobby,
                "password_enabled": opts.password,
                "e2ee_enabled": opts.e2ee,
            },
        });
        let data = self.call("POST", "/1/kmeet/rooms", &[], Some(&body))?;
        let name = data["name"].as_str().ok_or_else(|| ApiError::Api {
            status: 200,
            message: "kMeet answered without a room name".into(),
        })?;
        let host = data["hostname"].as_str().unwrap_or(host);
        Ok((format!("https://{host}/{name}"), data["event_id"].as_i64()))
    }
}

/// The scopes a token needs, as the Infomaniak Manager names them.
pub const TOKEN_SCOPES: &str = "workspace:calendar, user_info, kmeet";

/// Checks a token the way the account dialog does: the profile and the calendar list. `Ok` is a line
/// for the user ("Connected as …: 2 calendars found."), `Err` says what is wrong in words.
pub fn check_account(api: &InfomaniakApi) -> Result<String, String> {
    let words = |e: ApiError| match e {
        ApiError::Auth => {
            format!("Infomaniak refused this token. Check that it has the scopes {TOKEN_SCOPES}.")
        }
        ApiError::Network(m) => format!("Could not reach Infomaniak – are you online? ({m})"),
        e => format!("Unexpected answer from Infomaniak: {e}"),
    };
    let profile = api.profile().map_err(words)?;
    let calendars = api.calendars().map_err(words)?;
    let who = ["email", "display_name", "login"]
        .iter()
        .find_map(|k| profile[*k].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("your account")
        .to_string();
    let n = calendars.len();
    Ok(format!(
        "Connected as {who}: {n} calendar{} found.",
        if n == 1 { "" } else { "s" }
    ))
}
