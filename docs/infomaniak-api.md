# Infomaniak API notes

> Copied from the Python app (repo `calendual`). Names like `normalize_calendar`, `parse_api_datetime`,
> `Event.to_api` and `calendula --probe` refer to that code; here the equivalents are `Calendar::from_api`,
> `model::parse_api_datetime` and `Event::to_api` (a probe command does not exist yet).

Base URL: `https://api.infomaniak.com` (override with env `KCALENDAR_API_BASE`).
Auth: `Authorization: Bearer <token>`. Token scopes: `workspace:calendar`, `user_info`, `kmeet`.
Token guide: https://faq.infomaniak.com/2582

Sources: Infomaniak's own calendar client (github.com/Infomaniak/mcp-server-calendar,
`src/calendar-client.ts`), the kMeet "Plan a conference" docs
(developer.infomaniak.com/docs/api/post/1/kmeet/rooms), and notes in github.com/nikube/kmeet.
Infomaniak's mobile calendar apps are open source too (see "What Infomaniak's own apps do" below).
They are GPL-3.0 and kCalendar is MIT: read them for behaviour, never copy their code in.

Responses are wrapped: `{"result": "success", "data": ...}`. Errors:
`{"result": "error", "error": {"code", "description"}}`.

## Endpoints used

| Method | Path | Notes |
|---|---|---|
| GET | `/2/profile` | `data.email`, `data.display_name`, `data.preferences.timezone.name` |
| GET | `/1/calendar/pim/calendar` | `data.calendars[]` with `id`, `default`, … |
| GET | `/1/calendar/pim/event?calendar_id=&from=&to=` | from/to = wall clock in profile tz, `Y-m-d H:i:s` |
| GET | `/1/calendar/pim/event/{id}` | single event |
| POST | `/1/calendar/pim/event` | create, returns `data.id` |
| PUT | `/1/calendar/pim/event/{id}` | full update (send all fields, see `Event.to_api`) |
| DELETE | `/1/calendar/pim/event/{id}?calendar_id=` | body `{"notifyAttendees": true, "imip_request": true}` to notify |
| GET | `/1/calendar/user?with=default_reminders` | `data.default_reminders[]`: the account's reminders for new events (see Reminders) |
| PUT | `/1/calendar/user/preference` | body `{"default_reminders": [...]}`: replaces them (see Reminders) |
| GET | `/1/calendar/pim/contact/all?with=emails` | `data[]` with `id`, `name`, `emails[]` |
| POST | `/1/kmeet/rooms` | creates room + calendar event. Returns `hostname`, `name` (room URL = `https://{hostname}/{name}`), `event_id` |

| GET | `/1/kmeet/rooms/{id}/settings` | a room's options (`id` = the POST answer's `id`, not its `name`); not used |

There is no DELETE for kMeet rooms: delete the calendar event instead. There is no way to change a
room's options either (see "Changing a room afterwards" below).

## Event fields (create/update body)

`calendar_id` (int), `title`, `description`, `start`, `end` (`Y-m-d H:i:s` wall clock),
`timezone_start`, `timezone_end`, `fullday` (bool, all-day uses `00:00:00` and an exclusive end), `freebusy` (`busy`),
`type` (`event`), `rrule` (RFC 5545 without `RRULE:`; `""` removes it), `location`, `meet_room_url`,
`attendees[]` (`className: "Attendee"`, `address`, `name`, `state`, `organizer`, optional `contactId`),
`notifyAttendees`, `alarms` (see Reminders). Update only: `id`, `private`, `color`, `attachments`,
`bookable_resource_id`, `parent_updated: false`, `imip_request: false`.

Attendee `state`: `ACCEPTED`, `DECLINED`, `TENTATIVE`, `NEEDS-ACTION`. The organizer is added automatically
(like the web app does).

## kMeet room body

`calendar_id`, `starting_at`, `ending_at` (wall clock in `timezone`, **not** UTC), `timezone`, `hostname`
(`kmeet.infomaniak.com`), `title`, `options{subject, start_audio_muted, enable_recording,
enable_moderator_video, start_audio_only, lobby_enabled, password_enabled, e2ee_enabled}`.
A room can also be just a URL: `https://kmeet.infomaniak.com/<unique-id>` (no API call, no options).

How the app uses it: `POST /1/kmeet/rooms` makes the room and an event with just the title and times;
then a `PUT` on that event (`event_id`) adds description, location, attendees, rule and
`notifyAttendees`. A refused room (a token without the `kmeet` scope; status assumed 403, not yet seen)
falls back to a plain link. Not yet seen against the real API: whether `notifyAttendees: true` on that
PUT sends the invitations.

### The POST answer, seen against the real API (2026-12-09)

`data{id (int, the settings' id), name (the room, last part of the URL), code (10 digits), event_id,
hostname, ending_at (UTC ISO), created_at, updated_at, options{subject, start_audio_muted,
enable_moderator_video, start_audio_only, lobby_enabled, password_enabled, e2ee_enabled}}`. The
docs also list `user_id` and `options.enable_recording` / `drive_id`; neither came back. The event it
makes has `meet_room_url` = the room URL, also in `external_meet_room_urls[]`,
`has_video_conference_link: true`.

### Changing a room afterwards: not possible (tried 2026-12-09, throw-away rooms, deleted)

The developer docs (developer.infomaniak.com, kMeet) list only `POST /1/kmeet/rooms` and `GET
/1/kmeet/rooms/{room_id}/settings`. On the real API:

- `GET /1/kmeet/rooms/{id}/settings` with the POST answer's `id` → 200, the same fields plus
  `deleted_at`. With the `name` → 404.
- `PUT`, `PATCH`, `POST` on `/1/kmeet/rooms/{id}/settings` → **405** "Supported methods: GET,
  HEAD" (same with the `name`). `PUT` / `PATCH /1/kmeet/rooms/{id}` → 404 (no such route). The
  options stayed as they were.
- `POST /1/kmeet/rooms` with `event_id` of an existing event: `event_id` is ignored, a second event
  is made. So a room with options can't be given to an existing event either.
- Deleting the event deletes the room's settings too (the GET gives 404 a few seconds later).
- An event's GET has no settings id, only the URL; a room made on the web can't be looked up.

So a room's options are set once, when the meeting is made. An existing event gets a plain link.
Infomaniak's own apps don't set options at all (see below).

## Seen against the real API (2026-12-06): what POST/PUT refuse

- **An empty location**: `""`, `" "` and `null` all give `422 Validation failed: The location field
  must be a string.` (Laravel turns empty strings into null). Leave `location` out instead; on a PUT
  that clears it (the body replaces the event). An empty `description` (`""`) is accepted.
- **The null fields of a GET, sent back**: `progress` ("must be an integer") and `recurrence_id`
  ("must match the format Y-m-d H:i:s"). GET has many nulls (`bookable_resource_id`, `color`,
  `event_poll_id`, `location`, `organizer`, `origin_attendee_email`, `parent_id`, `progress`, `raw`,
  `recurrence_id`, `recurrence_original_start_date`, `rrule`, `rrule_hr`, `scheduled_absence_uuid`,
  `status`). `to_api` leaves every null of the server copy out; a PUT without them is accepted.

## All-day events (seen 2026-12-06)

The list and GET give an all-day event as bare dates with the zone UTC:
`"start": "2026-12-07", "end": "2026-12-08", "fullday": true, "timezone_start": "UTC"`. The end is
exclusive. Sent as `"2026-12-08 00:00:00"` wall clock with `fullday: true`, they are accepted.

## Checked end to end against the real API (2026-12-06)

With the app itself (scratch data folder, test events deleted afterwards): a new event without a
place, editing the title, adding and removing a place, dragging, a daily series ("Move all"), an
all-day event and dragging it, a meeting with a kMeet room, deleting each one (the series as a whole).

## Repeating events, tried against the real API (2026-12-06, on a throw-away daily series)

- **The list expands a series**: one item per occurrence, all with the series' `id` and `rrule`.
  Each has `recurrence_id` = that occurrence's start (ISO with offset) and
  `recurrence_original_start_date` = the series' first start. A GET of the id gives the series
  (first start, `recurrence_id` null). `recurrence_exceptions` was `[]` and `specific_oc` `false`.
- **What did not make an exception** (each accepted with 200, none changed a single occurrence;
  the missing piece was `scope`, see below):
  - `recurrence_exceptions: ["…"]` on a PUT of the series, as wall clock, ISO or a date: ignored,
    still `[]` afterwards.
  - A POST with `parent_id` + `recurrence_id`: made a separate, unrelated event; both fields came
    back null and the series still had the occurrence.
  - A PUT of the series with `recurrence_id` (wall clock) and new times, with or without
    `specific_oc: true`: **moved the whole series**.
  - **DANGER: `DELETE /1/calendar/pim/event/{id}` with `recurrence_id` (query and body) deleted the
    whole series**, not the one occurrence. Never send it hoping to remove one occurrence.
- **How the web app stores them** (an occurrence moved and one deleted there, "only this event"):
  - **Deleted**: the series gets `"recurrence_exceptions": [{"date": "2026-12-17 10:00:00.000000",
    "timezone": "Europe/Copenhagen", "timezone_type": 3}]` (a PHP DateTime: the start the rule gives
    it, wall clock in that zone). The list leaves that occurrence out.
  - **Changed** (moved, possibly retitled): no event of its own. Only the list shows it: an item with
    the series' `id`, `"specific_oc": true`, `recurrence_id` = the start the rule gives it, and its own
    `start`/`end`/`title`/... . GET of the series does not show it, but
    `GET /1/calendar/pim/event/{id}?recurrence_id=2026-12-16 10:00:00` (wall clock; ISO gives 422)
    returns that occurrence alone.
  - **A PUT of the whole series keeps both** (tried: renamed the series as kCalendar does; the deleted
    one stayed deleted, the changed one stayed changed and kept its own old title). Both bump the
    series' `updated_at`.
- kCalendar reads both (`Event::exceptions`, applied in `recur::occurrences`).
- **What the web app sends** (read from its JavaScript, calendar.infomaniak.com bundle of 2026-12,
  `CalendarApiService`; its base is `…/pim`, ours `/1/calendar/pim`). Every change to a repeating
  event carries a **`scope`**: `"one"` (only this occurrence), `"next"` (this and later), `"all"`.
  Without `scope` the server acts on the whole series (which is what the DELETE above did).
  - Delete: `DELETE /pim/event/{id}`, JSON body `{"recurrence_id": "<start>", "scope": "one",
    "notifyAttendees": bool}`.
  - Edit in the form: `PUT /pim/event/{id}`, the whole event body plus `"scope"`,
    `"recurrence_id": "Y-m-d H:i:s"` (the occurrence's start) and `notifyAttendees`.
  - Drag: `PUT /pim/event/{id}/move`, body `{"day_delta": n, "minute_delta": n, "date": "Y-m-d H:i:s"
    (the occurrence's old start), "scope": "one", "notifyAttendees": bool}`; resize: `PUT
    /pim/event/{id}/resize`, the same with the END's deltas and `date` = the occurrence's start.
    Without `scope`/`date` (an event that does not repeat) they move or resize the event.
  - `date` / `recurrence_id` are formatted from the browser's local wall clock (Luxon `fromJSDate`).
- **Tried against the real API (2026-12-06, throw-away daily series of 5, Europe/Copenhagen; wall
  clock in the event's zone for `date` / `recurrence_id`)**, all with `notifyAttendees: false`:
  - `PUT …/event/{id}/move` `{"day_delta":0,"minute_delta":60,"date":"2027-01-12 10:00:00",
    "scope":"one"}` → `{"data": true}`; the list then has that occurrence at 11:00 with
    `specific_oc: true`, `recurrence_id` still 10:00 (the start the rule gives).
  - `DELETE …/event/{id}` body `{"recurrence_id":"2027-01-13 10:00:00","scope":"one"}` → `data: null`;
    the occurrence is gone, the series' `recurrence_exceptions` has `{"date":"2027-01-13 10:00:00.000000",
    "timezone":"Europe/Copenhagen","timezone_type":3}`, the rest stays.
  - `PUT …/event/{id}` with the series' GET body (nulls dropped), new `title`/`start`/`end`, `"scope":
    "one"`, `"recurrence_id":"2027-01-14 10:00:00"` → answers the SERIES (unchanged first start); the
    list shows that occurrence alone retitled and at 11:00, `specific_oc: true`.
  - `PUT …/event/{id}/resize` `{"day_delta":0,"minute_delta":30,"date":"2027-01-15 10:00:00",
    "scope":"one"}` → that occurrence ends 30 min later, `specific_oc: true`.
  - `PUT …/event/{id}/move` with `"scope":"next"` on the 3rd of 5 (+120 min) → **splits the series**:
    the old one gets `rrule` `FREQ=DAILY;COUNT=2`, a NEW event (new id) holds occurrences 3-5 at
    12:00 with its own `recurrence_id`s. A sync sees a new event appear and the old one shortened.
  - A plain `DELETE` of the series afterwards deletes it with its changed occurrences (GET → 404).
  - Other endpoints seen there: `POST /pim/event/{id}/restore` (`recurrence_id`), `POST
    /pim/event/{id}/reply` (`reply`, `message`, `recurrence_id`), `GET /pim/calendar/meet-room`.

## Reminders (`alarms`), tried against the real API (2026-12-07, throw-away events, deleted afterwards)

Format from the web app's JS (calendar.infomaniak.com `main.*.js` / `937.*.js`), then checked:

- **Read** (GET, list and single, and the POST/PUT answers): `alarms: [{"minutesBefore": 15, "action":
  "DISPLAY", "snooze": null, "extra": null, "uuid": "…", "date": null, "next": null, "uuidRelated":
  null, "acknowledged": null, "iGlobalUserCode": …}]`.
- **Write** (POST/PUT): `alarms: [{"uuid": "", "number": 15, "unit": "minute", "type": "DISPLAY",
  "type_extra": null, "snooze": null}]`. `unit`: only `minute`, `hour`, `day` (`week` → 422).
  The web app picks the largest unit that divides the minutes (1440 → 1 day, 90 → 90 minutes);
  `number: 0` = at the start. Each PUT gives every alarm a new `uuid`, sent ones too.
- **The read shape sent back is refused**: 422 `alarms.0.number field is required`. So a PUT that
  echoes the server copy's alarms fails (kCalendar before 0.6 did exactly that).
- **A PUT without `alarms` deletes them all** (as does `alarms: []`). Every PUT must send the list.
- `action`/`type`: `DISPLAY` (a notification: the apps show it; the web app only while open),
  `EMAIL` (Infomaniak sends it), `WEBHOOK` (`type_extra` / `extra` = the webhook's id), `SMS` exists in
  the JS but is not offered. `snooze` (`NOSNOOZE`/null, `HOURLY`, `DAILY`, `WEEKLY`): repeat until
  acknowledged, e-mail and webhook only (the web sends null for DISPLAY).
- **`snooze` on the real API** (tried 2026-12-09, a throw-away event, deleted afterwards):
  `HOURLY`, `DAILY`, `WEEKLY` are stored and read back as sent; `NOSNOOZE`, `""`, null and a
  missing key all store null (= once). Anything else is refused: 422 `The selected alarms.0.snooze
  is invalid` (`BOGUS`, `MONTHLY`, and lowercase `hourly`). The server also stores a `snooze` on a
  DISPLAY alarm; the web app never sends one and kCalendar doesn't either (what an app should do
  with a repeating notification is not defined). Default reminders have no `snooze` (below), so a
  repeat can only be set per event. kCalendar offers it on e-mail lines of the editor; a webhook's
  repeat is kept as it is.
- The web form allows 5 alarms (the server error text says 10: `maximum_alarm_reached`).
- All-day events: `minutesBefore` counts from 00:00 of the first day (900 = 09:00 the day before).
- Alarms belong to the whole series (no per-occurrence alarms seen).
- **Default reminders** (the web settings): `GET /1/calendar/user?with=default_reminders` →
  `data.default_reminders[]` of `{"uuid", "minutesBefore", "type", "extra"}`; the web app gives them
  to new events. `/1/calendar/pim/user` answers 401.
- **Saving them** (tried 2026-12-07 on the real account, put back to `[]` afterwards; the web app
  uses `PUT /api/user/preference`): `PUT /1/calendar/user/preference` with
  `{"default_reminders": [{"minutesBefore": 15, "type": "DISPLAY", "extra": null}]}` → `data: true`.
  - The **read shape**, unlike event alarms: the write shape (`number`/`unit`) → 422
    `default_reminders.0.minutesBefore field is required`. No `snooze`.
  - The list is replaced whole (each save gives new `uuid`s); `[]` removes them all.
  - `type` is checked: `DISPLAY` and `EMAIL` were accepted, `BOGUS` → 422 `validation_rule_enum`.
  - Negative `minutesBefore` is accepted (`-5` was stored); kCalendar sends 0 and up only.
  - The other preferences (in `data.preferences` of the GET) stay as they were.

## Event colour (`color`), tried against the real API (2026-12-08, a throw-away event, deleted afterwards)

- An event's own colour; `null` = the calendar's. In the list, GET and the POST/PUT answers.
- **Format: `#` and 6 lowercase hex digits** (`#f97207`). `#F97207`, `f97207` and `#abc` → 422
  `validation_rule_regex` ("The color field format is invalid."). Any such colour is accepted
  (`#123456` too), not only the apps' presets (see "What Infomaniak's own apps do").
- POST takes it as well as PUT.
- **A PUT without `color` clears it**, as do `null` and `""`. Like `alarms`: every PUT must send it.
- Infomaniak's apps offer the calendar's colour ("Default") and nine presets: `#f97207` orange,
  `#ecb306` yellow, `#83bb03` lime, `#23a662` emerald, `#0c93eb` blue, `#9346ff` purple, `#d734cc`
  magenta, `#b87138` brown, `#62748e` gray.

## Tasks (to-dos), tried against the real API (2026-12-06, throw-away tasks, deleted afterwards)

- **What the web app does** (its JS): a task is an event with `"type": "todo"` (other types:
  `"event"`, `"event_poll"`) and the fields `done` (bool), `progress` (0-100), `priority` (default 5;
  1 was accepted) and `due_date`. It reads them per calendar with `GET /1/calendar/pim/task?calendar_id=…`
  and writes them through the event endpoints; the checkbox is
  `PUT /1/calendar/pim/event/{id}/todo-progression` `{"progression": 100, "completed": true}`.
- **Read**: `GET …/pim/task?calendar_id=` lists ALL tasks of the calendar (no date range), dated or
  not, `created_at`/`updated_at` null there. The event list (`GET …/pim/event` with from/to) includes
  only tasks DUE in the window, as items with `type: "todo"`. `GET …/event/{id}` gives one task.
  A task has **no `start`/`end`/zones**: `due_date` is a bare date (`"2027-01-12"`) or null; plus
  `done`, `progress`, `priority`, `description`, `location` (`""`), `private`, `has_attachments`.
- **Create**: `POST …/pim/event` with `calendar_id`, `type: "todo"`, `title`, `description`, `due_date`
  (`"Y-m-d H:i:s"` or null), `priority`, `progress`, `done` → the task (no start/end needed).
- **Update** (`PUT …/event/{id}`): only accepted with `start` and `end` as `"Y-m-d H:i:s"` (the web
  app sends them equal to the due date) and `timezone_start`/`timezone_end`; without them HTTP 500
  (without the zones too), bare dates or null start/end give 422. `due_date: null` with start/end
  present clears the due date; an undated task is edited the same way (start/end = any day, due
  null). `done`/`progress` change through PUT as well. `fullday` is optional. The GET body sent
  back is refused (500: no start/end).
- `todo-progression` answers the task (`done: true`, `progress: 100`, new `updated_at`).
- **Not there** (the web app's JS, 2026-12-07): its task form has only title, description,
  calendar, due date, priority and progress. No alarms for tasks (so kCalendar has no task
  reminders) and no subtasks: `parent_id` is about invitations (`origin_attendee_email`,
  `parent_updated`), never set for tasks. The due date is a day; a time sent with it is not kept.
- **Rate limit**: writes (PUT) answer **429** `too_many_request` with `context.limit: 10`,
  `retry_after` seconds, after ~10 quick PUTs. The sync treats 429 as "try again later".

## Seen in a real probe (2026-12-03)

- `GET /2/profile`: has `email`, `display_name`, `first_name`, `last_name`, `id` and
  `preferences.timezone{id, name, gmt}` (`gmt` like `"01:00"`). `preferences.language.locale` (`en_GB`).
- `GET /1/calendar/pim/calendar`: each calendar has `id` (int), `name`, `color` (`"#rrggbb"` with `#`),
  `default` (bool), `permission` (`"owner"` for your own, `"read"` for a read-only one), `ctag` (int),
  `uuid`, `is_shared`, `displayed`, `activated`, `bookable_resource_id`. `normalize_calendar` handles these.
  Suggested/public calendars (e.g. national holidays) show up in the list with `user_id: -1`,
  `permission: "read"`, `is_suggested: true`, `country`. Read-only means the app must not push to them.
- **The event list of a suggested holiday calendar fails** (seen 2026-12-05): `GET /1/calendar/pim/event`
  with the `calendar_id` of `PUBLIC_HOLIDAYS | suggested-locations-CH` answers `500 {"error": {"description":
  "An unexpected error occurred"}}` for every range tried (1 day to 28 days). Own calendars list fine.
  The sync skips a read-only calendar that cannot be listed and says so in the status line; the mock's
  calendar 103 does the same. How the web app gets the holidays is not known yet.
- `GET /1/calendar/pim/contact/all?with=emails`: works and returns a list.
- **Event list range limit.** `GET /1/calendar/pim/event?calendar_id=&from=&to=` answers
  `422 {"error": {"code": "validation_failed", "description": "Validation failed"}}` (no field details) when the
  range is too long. 7 and 31 days worked; 92 and 180 days failed. The exact limit is unknown (it may be
  "one month"), so the sync asks for 28-day chunks (`CHUNK_DAYS`).
- **`from`/`to` must be exactly `Y-m-d H:i:s`.** `2026-12-03T00:00:00` and `2026-12-03` are refused with
  `422` and `error.errors[]` items `{"code": "validation_rule_date_format", "description": "The from field must
  match the format Y-m-d H:i:s.", "context": {"attribute": "from"}}`.
- **Dates in answers are ISO 8601 with offset**: `"start": "2026-12-03T11:30:00+01:00"`, plus
  `timezone_start`/`timezone_end` and `timezone`. The event's zone can differ from the profile's
  (events in `Europe/Zurich`, profile `Europe/Copenhagen`). `parse_api_datetime` handles this.
- **The list does not include `attendees` (and no `organizer`)**; `GET /1/calendar/pim/event/{id}` does.
  Attendees look like `{"address", "name" (may be null), "organizer": bool, "state": "ACCEPTED",
  "optional": bool, "user_id"}`. So the sync fetches each new or changed event with GET.
  `description` is in the list (`""`). `location` is `""` in the list but `null` from GET.
- Other event fields seen: `type`, `alarms` (`[]`), `fullday`, `private`, `freebusy` (`busy`/`free`),
  `rrule` (`null` when not repeating), `rrule_hr`, `recurrence_id`, `recurrence_original_start_date`,
  `recurrence_exceptions` (`[]`), `specific_oc`, `parent_id`, `parent_updated`, `imip_request`,
  `has_video_conference_link`, `meet_room_url` (`https://kmeet.infomaniak.com/xxxx-xxxx-xxxx-xxxx`),
  `external_meet_room_urls[]`, `color`, `attachments`, `has_attachments`, `bookable_resource_id`,
  `sequence`, `status`, `done`, `progress`, `event_poll_id`, `scheduled_absence_uuid`, `created_at`,
  `updated_at`.

## What Infomaniak's own apps do (read from their code 2026-12-08, not tried here yet)

Repos on github.com/Infomaniak: `multiplatform-calendar` (shared core, Kotlin Multiplatform),
`android-calendar` and `ios-calendar` (the apps on top of it), `mcp-server-calendar`,
`mcp-server-contact`. Read at their commits of 2026-12-08.

- **Events go over CalDAV, not this REST API.** The core logs in with OAuth, then makes an application
  password with `POST https://api.infomaniak.com/2/profile/applications/passwords` `{"name":
  "calendar - <date>"}` → `data{id, name, password}`, and talks CalDAV (Basic auth, the login from
  `GET /2/profile` `data.login`) to `https://sync.infomaniak.com` (a SabreDAV server). Their Rust crate
  `CalendarKmpDav/rust/caldav_bridge` (fast-dav-rs + icalendar) does it. So the apps teach us little
  about `/pim/event` itself; kCalendar stays on REST (see CLAUDE.md).
- **The REST fields as iCalendar properties** (what CalDAV shows of an event): `X-INFOMANIAK-MEET-ROOM-URL`
  (`meet_room_url`), `X-INFOMANIAK-BOOKABLE` (`bookable_resource_id`, a resource UUID),
  `X-INFOMANIAK-COLOR` (`color`, always `#RRGGBB`), `X-INFOMANIAK-ATTACH` (`attachments`), `CLASS`
  (`private`), `TRANSP` (`freebusy`), VALARMs (`alarms`). Only `DISPLAY`, `AUDIO` and `EMAIL` alarms
  are editable there; others (webhooks) are kept as they are, as kCalendar does.
- **Read-only calendars over CalDAV**: the server reports the calendar home's owner as `DAV:owner` of
  every collection, shares included; only `current-user-privilege-set` tells read-only apart. (REST:
  `permission`, as above.)
- **Their REST calls** go to the product hosts with OAuth: `https://calendar.infomaniak.com/api/…`
  (the web app's base), `https://mail.infomaniak.com/api/…`, `https://api.infomaniak.com/1|2/…`. JSON
  is snake_case. Our token works on `https://api.infomaniak.com/1/calendar/pim/…`; that the same paths
  answer there (as `/pim/event` did) is likely, not tried:
  - **kMeet link**: `GET pim/calendar/meet-room` → `data.meet_room_url`. That is all the apps do for
    kMeet: a URL, no room options. Nothing in the three repos sets or edits options of a room
    (roadmap item 2 gets no help here).
  - **Contacts**: `GET https://mail.infomaniak.com/api/pim/contact/all?with=emails,details,others,contacted_times&filters=has_email`,
    with `If-None-Match: <the last ETag>` → **304** when nothing changed. Items: `name`, `emails[]`,
    `avatar`, `other` (true = an address collected from mail, not saved in an address book),
    `contacted_times` (map). `mcp-server-contact` uses `https://contacts.infomaniak.com/api/pim/contact/all?with=emails,phones,others,user_id`.
    **Tried on the real account (2026-12-08, GETs only, an address book of 2 contacts)** with our
    token on `GET /1/calendar/pim/contact/all?with=emails`:
    - The answer carries `ETag: <40 hex digits>` (no quotes; `cache-control: no-cache, private`, no
      `Last-Modified`). The same request again gives the same ETag.
    - Sent back as `If-None-Match` → **304, empty body**, same ETag. A wrong one → 200 with the full list.
    - Each query string has its own ETag (`with=emails` vs `…&filters=has_email` differ); `If-None-Match`
      works on the apps' long query too.
    - `filters=has_email` and `with=…,others,contacted_times` are accepted; `contacted_times` appears as
      a field, no `other: true` item showed up on this account. Items also have `id`, `uuid`,
      `addressbook_id`, `firstname`, `lastname`, `nickname`, `organization`, `note`, `categories`,
      `favorite`, `hidden`, `color`, `avatar`.
    - `https://mail.infomaniak.com/api/pim/contact/all` accepts our token as well (same answer).
    - **The ETag follows changes** (2026-12-08, a throw-away contact in the own address book, deleted
      afterwards): adding it, renaming it and deleting it each gave a new ETag, and the old one then
      got 200 with the new list. After the delete the list was as before but the ETag was not the
      morning's: it is not a hash of the visible content alone. So a 304 means "unchanged", a 200 may
      be a list we already have.
    - Address books: `GET /1/calendar/pim/addressbook` → `data{addressbooks[], default}` (`default`
      was null); each has `id`, `uuid`, `name`, `permission` (`owner`, `admin` for a shared one),
      `is_shared`, `ctag` (int, +1 on every change to a contact in it), `account_id`, `principal_uri`, ….
    - Create: `POST /1/calendar/pim/contact` `{"addressbookId": n, "firstname", "lastname", "emails":
      [{"value", "type"}]}` (camelCase `addressbookId`: required, 422 without it) → 201, `data` = the
      new id. An email `type: "work"` came back as `{"type": "CUSTOM", "custom": "work"}`.
    - `GET /1/calendar/pim/contact/{id}` (`with=emails`) gives one; `PUT` the same path with the create
      body edits it (200, the contact).
    - Delete: `DELETE /1/calendar/pim/addressbook/{book}/contact/{id}` → `data: true`. `DELETE
      /1/calendar/pim/contact/{id}` does not exist (404 `method_not_found`).
  - **Bookable resources** (meeting rooms, equipment): `GET pim/bookable-resources/all` (mcp server:
    `?with[]=permission`) → `data[]` of `{uuid, name, color, category ("meeting_room", …),
    description, location, floor, capacity, equipments[]}`. An event's `bookable_resource_id` is that
    `uuid`. Free or not: `POST pim/bookable-resources/availability` (all) or
    `POST pim/bookable-resources/{uuid}/availability`, body `{start, end ("Y-m-d H:i:s"),
    timezone_start, timezone_end, rrule}` → `data{<uuid>: bool}`. Busy times: `POST
    pim/event/bookable-availability` `{bookable_resource_uuids[], from, to}` → `data{"bookable#<uuid>":
    [{start, end (ISO), fullday, title, organizer, is_owner}]}`.
    **Tried on the real account (2026-12-08, queries only; this account has no resources)** with our
    token, base `/1/calendar/pim`:
    - `GET …/bookable-resources/all` (with or without `?with[]=permission`) → 200, `data: []`.
      `GET …/bookable-resources` (no `/all`) → 403 `access_denied`.
    - `POST …/bookable-resources/availability` with the body above → 200 `data: []`; without `start`
      / `end` → 422 `validation_rule_required` for each (the zones and `rrule` are optional there).
      `POST …/bookable-resources/{uuid}/availability` with an unknown uuid → 404 `object_not_found`
      (`model: BookableResource`).
    - `POST …/event/bookable-availability` `{"bookable_resource_uuids": [], "from", "to"}` (`Y-m-d
      H:i:s`) → 200 `data: []`; an unknown uuid in the list → also `[]`, no error; without `from` /
      `to` → 422 required.
    - **An empty map comes as `[]`** (PHP's empty array), where a filled one is an object keyed by
      uuid (`bookable#<uuid>` for busy times): read both.
    - Not seen yet: a real resource, a filled availability answer, how an event with
      `bookable_resource_id` books it (needs an account with resources; they are set up by an
      organisation admin).
  - **Organisations**: `GET https://api.infomaniak.com/1/accounts` → `data[]{id, name}`.
- **Event colours** offered by the apps (the calendar's colour first, as "Default"): Orange `#F97207`,
  Yellow `#ECB306`, Lime `#83BB03`, Emerald `#23A662`, Blue `#0C93EB`, Purple `#9346FF`, Magenta
  `#D734CC`, Brown `#B87138`, Gray `#62748E`. An event's own colour is `color`; kCalendar keeps it
  (`to_api` starts from the server copy) but shows and edits only the calendar's.
- `mcp-server-calendar`'s `updateEvent` sends `alarms` back as GET gave them, which the server refuses
  (see Reminders): that client is not proof of what works.

## Unverified (assumptions in the code, confirm with the Python app's `calendula --probe`)

- The exact largest `from`–`to` range (between 31 and 92 days).
- Whether the calendar list is `data.calendars[]` or `data[]` (`api.calendars` accepts both).
- UNTIL: written as `UNTIL=YYYYMMDDT235959Z` (the day before the cut), as the Python app did against
  the real API. Read leniently: a bare date or a wall clock without `Z` is normalised to UTC.
