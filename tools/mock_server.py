"""A small fake of the Infomaniak calendar/kMeet API for testing kCalendar."""

import hashlib
import json
import os
import re
import threading
from datetime import datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs
from zoneinfo import ZoneInfo

from dateutil import rrule as du_rrule

TOKEN = "test-token"
NO_KMEET_TOKEN = "test-token-no-kmeet"


MAX_LIST_DAYS = 31   # real API: 31 days worked, 92 refused (exact limit unknown, stay strict)


def list_params_error(frm, to):
    """The 422 body the real API sends for a bad event-list request, or None."""
    errors = []
    for name, v in (("from", frm), ("to", to)):
        try:
            datetime.strptime(v or "", "%Y-%m-%d %H:%M:%S")
        except ValueError:
            errors.append({"code": "validation_rule_date_format",
                           "description": f"The {name} field must match the format Y-m-d H:i:s.",
                           "context": {"attribute": name}})
    if errors:
        return {"result": "error", "error": {"code": "validation_failed", "description": "Validation failed",
                                             "errors": errors}}
    a = datetime.strptime(frm, "%Y-%m-%d %H:%M:%S")
    b = datetime.strptime(to, "%Y-%m-%d %H:%M:%S")
    if b - a > timedelta(days=MAX_LIST_DAYS):
        return {"result": "error", "error": {"code": "validation_failed", "description": "Validation failed"}}
    return None


# Like the real GET (seen 2026-12-06): fields without a value come as null ...
NULL_FIELDS = ("bookable_resource_id", "color", "event_poll_id", "organizer", "origin_attendee_email",
               "parent_id", "progress", "raw", "recurrence_id", "recurrence_original_start_date",
               "rrule_hr", "scheduled_absence_uuid", "status")


ALARM_UNITS = {"minute": 1, "hour": 60, "day": 1440}


def validation(attribute, rule):
    """A 422 body as the real API sends it for one bad field."""
    return {"result": "error", "error": {"code": "validation_failed", "description": "Validation failed",
            "errors": [{"code": f"validation_rule_{rule}", "description": f"The {attribute} field is invalid.",
                        "context": {"attribute": attribute}}]}}


def alarm_out(minutes, action="DISPLAY", snooze=None, extra=None, uuid=None):
    """An alarm as the real API answers it (seen 2026-12-07)."""
    return {"minutesBefore": minutes, "date": None, "action": action, "next": None, "snooze": snooze,
            "extra": extra, "uuid": uuid or f"alarm-{minutes}-{action}", "uuidRelated": None,
            "acknowledged": None, "iGlobalUserCode": None}


def alarms_in(body):
    """The read shape of the alarms a POST/PUT sends (the write shape: number + unit + type). Like the
    real API, a body without `alarms` leaves the event with none."""
    return [alarm_out(a["number"] * ALARM_UNITS[a["unit"]], a["type"],
                      None if a.get("snooze") in (None, "", "NOSNOOZE") else a["snooze"], a.get("type_extra"))
            for a in body.get("alarms") or []]


def body_errors(body):
    """... and like the real POST/PUT validation (seen 2026-12-06): an empty or blank location is
    refused (Laravel turns "" into null; leave the key out instead, which on PUT clears it), and so
    are the null fields of a GET sent back as they came, and alarms in the shape GET gives them
    (seen 2026-12-07: number/unit required, unit only minute/hour/day)."""
    errors = []
    for i, a in enumerate(body.get("alarms") or []):
        if not isinstance(a.get("number"), int):
            errors.append(f"The alarms.{i}.number field is required.")
        if a.get("unit") not in ALARM_UNITS:
            errors.append(f"The alarms.{i}.unit field is required." if "unit" not in a
                          else f"The selected alarms.{i}.unit is invalid.")
        if a.get("type") not in ("DISPLAY", "EMAIL", "WEBHOOK"):
            errors.append(f"The alarms.{i}.type field is required.")
        # the repeat (seen 2026-12-09): these four, null, "" or no key; case counts ("hourly" refused)
        if a.get("snooze") not in (None, "", "NOSNOOZE", "HOURLY", "DAILY", "WEEKLY"):
            errors.append(f"The selected alarms.{i}.snooze is invalid.")
    if "location" in body and not (isinstance(body["location"], str) and body["location"].strip()):
        errors.append("The location field must be a string.")
    # an event's colour (seen 2026-12-08): "#" + 6 lowercase hex digits; null and "" clear it
    if body.get("color") and not re.fullmatch(r"#[0-9a-f]{6}", str(body["color"])):
        errors.append("The color field format is invalid.")
    if "progress" in body and not isinstance(body["progress"], int):
        errors.append("The progress field must be an integer.")
    if "recurrence_id" in body:
        try:
            datetime.strptime(str(body["recurrence_id"]), "%Y-%m-%d %H:%M:%S")
        except ValueError:
            errors.append("The recurrence id field must match the format Y-m-d H:i:s.")
    if not errors:
        return None
    return {"result": "error", "error": {"code": "validation_failed", "description": "Validation failed",
                                         "errors": [{"description": e} for e in errors]}}


class FakeInfomaniak:
    def __init__(self):
        self.calendars = [
            {"id": 101, "name": "Personal", "color": "#3584e4", "default": True},
            {"id": 102, "name": "Work", "color": "#e66100", "default": False},
            # Like the real one: a suggested public-holiday calendar whose event list always fails
            # with HTTP 500 (seen 2026-12-05, every range).
            {"id": 103, "name": "PUBLIC_HOLIDAYS | suggested-locations-CH", "color": "#6BBA88",
             "default": False, "permission": "read", "is_suggested": True, "user_id": -1,
             "country": "CH"},
        ]
        self.events = {}
        self.deleted = {}
        self.latest_release = "9.9.9"   # GitHub's latest kCalendar release, see /_github/releases/latest
        self.next_id = 5000
        self.clock = 0
        self.contacts = [{"id": 7, "name": "Anna Jensen", "emails": ["anna@example.com"]},
                         {"id": 8, "name": "Bo Larsen", "emails": ["bo@example.com"]}]
        # Like the real one (2026-12-08): the list's ETag changes with every change to the address
        # book (here a counter), not only with the content. For tests: how often the list went out
        # whole and how often as 304 (GET /_mock/contacts_answers), a change (PUT /_mock/contacts).
        self.contacts_changes = 0
        self.contacts_answers = {"full": 0, "not_modified": 0}
        self.profile = {"id": 1, "email": "me@example.com", "display_name": "Me Myself",
                        "preferences": {"timezone": {"name": "Europe/Copenhagen"}}}
        # the account's default reminders for new events (GET /1/calendar/user?with=default_reminders)
        self.default_reminders = [{"minutesBefore": 10, "type": "DISPLAY", "extra": None}]
        self.log = []
        self.lock = threading.Lock()

    def add(self, **ev):
        with self.lock:
            self.next_id += 1
            ev.setdefault("timezone_start", "Europe/Copenhagen")
            ev.setdefault("timezone_end", ev["timezone_start"])
            ev.setdefault("fullday", False)
            ev.setdefault("rrule", "")
            ev.setdefault("attendees", [])
            ev.setdefault("alarms", [alarm_out(15)])
            ev["id"] = self.next_id
            self.touch(ev)
            self.events[self.next_id] = ev
            return self.next_id

    def add_task(self, **t):
        """A task (`type: "todo"`), as the real POST makes one (seen 2026-12-06): no start/end."""
        with self.lock:
            return self.add_task_locked(**t)

    def add_task_locked(self, **t):
        self.next_id += 1
        t.update(id=self.next_id, type="todo")
        for k, v in (("description", ""), ("due_date", None), ("done", False), ("priority", 5),
                     ("progress", 0)):
            t.setdefault(k, v)
        self.touch(t)
        self.events[self.next_id] = t
        return self.next_id

    def task_out(self, t):
        """Like the real answer: `due_date` a bare date or null, no start/end/zones."""
        o = {k: t.get(k) for k in ("id", "calendar_id", "title", "description", "done", "priority",
                                   "progress", "created_at", "updated_at")}
        o.update(type="todo", location="", private=False, raw=None, has_attachments=False,
                 due_date=t["due_date"][:10] if t.get("due_date") else None)
        return o

    def touch(self, ev):
        """A new `updated_at`, as the real API gives one on every change (also of one occurrence)."""
        self.clock += 1
        ev["updated_at"] = (datetime(2026, 1, 1, tzinfo=ZoneInfo("UTC")) + timedelta(seconds=self.clock)).isoformat()

    def change_occurrence(self, eid, body):
        """What the web app does to one occurrence of a series (seen 2026-12-06): deleting it adds
        its start to the series' `recurrence_exceptions`; changing it keeps a copy that only the
        list shows (`specific_oc`, `recurrence_id` = its start from the rule)."""
        ev = self.events[eid]
        orig = body.get("remove") or body["change"]
        if "remove" in body:
            ev.setdefault("recurrence_exceptions", []).append(
                {"date": orig + ".000000", "timezone": ev["timezone_start"], "timezone_type": 3})
        else:
            ev.setdefault("_changed", {})[orig] = {
                k: body[k] for k in ("start", "end", "title", "location", "description") if k in body}
        self.touch(ev)

    def _iso(self, wall, tzname):
        dt = datetime.strptime(wall, "%Y-%m-%d %H:%M:%S").replace(tzinfo=ZoneInfo(tzname))
        return dt.isoformat()

    def out(self, ev, start=None, end=None):
        if ev.get("type") == "todo":
            return self.task_out(ev)
        o = dict(ev)
        o.pop("_changed", None)
        o.setdefault("recurrence_exceptions", [])
        o.setdefault("specific_oc", False)
        for k in NULL_FIELDS:
            o.setdefault(k, None)
        if not o.get("location"):
            o["location"] = None
        o["color"] = o.get("color") or None   # "" sent = cleared (seen 2026-12-08)
        if ev.get("fullday"):
            # like the real API (seen 2026-12-06): all-day events have bare dates and the zone UTC
            o["start"] = (start or ev["start"])[:10]
            o["end"] = (end or ev["end"])[:10]
            o["timezone_start"] = o["timezone_end"] = "UTC"
            return o
        o["start"] = self._iso(start or ev["start"], ev["timezone_start"])
        o["end"] = self._iso(end or ev["end"], ev["timezone_end"])
        return o

    def list(self, cal_id, frm, to):
        tz = ZoneInfo(self.profile["preferences"]["timezone"]["name"])
        a = datetime.strptime(frm, "%Y-%m-%d %H:%M:%S").replace(tzinfo=tz)
        b = datetime.strptime(to, "%Y-%m-%d %H:%M:%S").replace(tzinfo=tz)
        res = []
        for ev in self.events.values():
            if int(ev["calendar_id"]) != int(cal_id):
                continue
            if ev.get("type") == "todo":
                # like the real list: tasks due in the window are listed too
                due = ev.get("due_date")
                if due and a.date() <= datetime.strptime(due[:10], "%Y-%m-%d").date() < b.date():
                    res.append(self.task_out(ev))
                continue
            etz = ZoneInfo(ev["timezone_start"])
            s = datetime.strptime(ev["start"], "%Y-%m-%d %H:%M:%S").replace(tzinfo=etz)
            e = datetime.strptime(ev["end"], "%Y-%m-%d %H:%M:%S").replace(tzinfo=etz)
            if ev.get("rrule"):
                # like the real API: one item per occurrence, same id, recurrence_id = its start
                removed = {x["date"][:19] for x in ev.get("recurrence_exceptions", [])}
                changed = ev.get("_changed", {})
                for occ in du_rrule.rrulestr("RRULE:" + ev["rrule"], dtstart=s).between(a - (e - s), b, inc=True):
                    orig = occ.strftime("%Y-%m-%d %H:%M:%S")
                    if orig in removed:
                        continue
                    if orig in changed:
                        c = changed[orig]
                        o = self.out(dict(ev, **{k: c[k] for k in ("title", "location", "description") if k in c}),
                                     c["start"], c["end"])
                        o["specific_oc"] = True
                    else:
                        o = self.out(ev, orig, (occ + (e - s)).strftime("%Y-%m-%d %H:%M:%S"))
                    o["recurrence_id"] = self._iso(orig, ev["timezone_start"])
                    res.append(o)
            elif s < b and e > a:
                res.append(self.out(ev))
        for o in res:   # like the real API: the list has no attendees, only GET /event/{id} has them
            o.pop("attendees", None)
            o["location"] = o["location"] or ""   # "" in the list, null from GET
        return res


def make_handler(fake):
    class H(BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def _send(self, code, obj, headers=()):
            raw = json.dumps(obj).encode() if code != 304 else b""
            self.send_response(code)
            for k, v in headers:
                self.send_header(k, v)
            if code != 304:
                self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _body(self):
            n = int(self.headers.get("Content-Length") or 0)
            return json.loads(self.rfile.read(n)) if n else {}

        def _handle(self, method):
            if self.path == "/_github/releases/latest":
                # GitHub's latest release (KCALENDAR_UPDATE_URL), no token: always a newer one.
                # With KCALENDAR_MOCK_RELEASE_DIR its files are that folder's, served from here
                # (to try "Update now"); else names like release.yml's, linking to GitHub.
                v = fake.latest_release
                rdir = os.environ.get("KCALENDAR_MOCK_RELEASE_DIR")
                if rdir:
                    files = sorted(os.listdir(rdir))
                    base = f"http://{self.headers['Host']}/_github/download"
                else:
                    files = [f"kcalendar_{v}-1_amd64.deb", f"kcalendar_{v}-1_arm64.deb",
                             f"kCalendar-{v}-x86_64.AppImage", f"kCalendar-{v}-aarch64.AppImage",
                             f"kCalendar-{v}-windows-x64.zip", f"kCalendar-{v}-macos-universal.dmg",
                             "SHA256SUMS"]
                    base = f"https://github.com/emilbolet/kCalendar/releases/download/v{v}"
                return self._send(200, {
                    "tag_name": f"v{v}", "html_url": f"https://github.com/emilbolet/kCalendar/releases/tag/v{v}",
                    "draft": False, "prerelease": False,
                    "assets": [{"name": f, "browser_download_url": f"{base}/{f}"} for f in files]})
            if self.path.startswith("/_github/download/") and os.environ.get("KCALENDAR_MOCK_RELEASE_DIR"):
                name = os.path.basename(self.path)
                try:
                    with open(os.path.join(os.environ["KCALENDAR_MOCK_RELEASE_DIR"], name), "rb") as f:
                        raw = f.read()
                except OSError:
                    return self._send(404, {"message": "Not Found"})
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
                return
            auth = self.headers.get("Authorization")
            # NO_KMEET_TOKEN: a token without the kmeet scope (403 on /1/kmeet/rooms only)
            if auth not in (f"Bearer {TOKEN}", f"Bearer {NO_KMEET_TOKEN}"):
                return self._send(401, {"result": "error", "error": {"code": "not_authorized",
                                                                       "description": "Invalid token"}})
            u = urlparse(self.path)
            q = {k: v[0] for k, v in parse_qs(u.query).items()}
            body = self._body() if method in ("POST", "PUT", "DELETE") else None
            fake.log.append((method, u.path, q, body))
            ok = lambda d: self._send(200, {"result": "success", "data": d})
            p = u.path
            with fake.lock:
                if p == "/2/profile":
                    return ok(fake.profile)
                if p == "/1/calendar/user":
                    # like the real one (2026-12-07): infos + preferences, the reminders when asked
                    d = {"infos": {"id": 1, "email": fake.profile["email"], "timezone": "Europe/Copenhagen"},
                         "preferences": {"calendar_default_event_duration": 60}}
                    if "default_reminders" in q.get("with", ""):
                        d["default_reminders"] = fake.default_reminders
                    return ok(d)
                if p == "/1/calendar/user/preference" and method == "PUT":
                    # like the real one (2026-12-07): the list replaced whole, read shape only
                    if "default_reminders" in body:
                        new = []
                        for i, r in enumerate(body["default_reminders"]):
                            at = f"default_reminders.{i}"
                            if not isinstance(r.get("minutesBefore"), int):
                                return self._send(422, validation(f"{at}.minutesBefore", "required"))
                            if r.get("type") not in ("DISPLAY", "EMAIL", "WEBHOOK"):
                                return self._send(422, validation(f"{at}.type", "enum"))
                            new.append({"uuid": f"default-{i}", "minutesBefore": r["minutesBefore"],
                                        "type": r["type"], "extra": r.get("extra")})
                        fake.default_reminders = new
                    return ok(True)
                if p == "/_mock/default_reminders" and method == "PUT":   # for tests
                    fake.default_reminders = body
                    return ok(True)
                if p == "/1/calendar/pim/calendar":
                    return ok({"calendars": fake.calendars})
                if p == "/1/calendar/pim/contact/all":
                    # like the real one (2026-12-08): an ETag per query string (40 hex digits, no
                    # quotes); a matching If-None-Match gets 304 without a body
                    seed = f"{u.query}|{fake.contacts_changes}|{json.dumps(fake.contacts)}"
                    etag = hashlib.sha1(seed.encode()).hexdigest()
                    headers = [("ETag", etag), ("Cache-Control", "no-cache, private")]
                    if self.headers.get("If-None-Match") == etag:
                        fake.contacts_answers["not_modified"] += 1
                        return self._send(304, None, headers)
                    fake.contacts_answers["full"] += 1
                    return self._send(200, {"result": "success", "data": fake.contacts}, headers)
                if p == "/_mock/contacts" and method == "PUT":   # for tests: the address book changed
                    fake.contacts = body
                    fake.contacts_changes += 1
                    return ok(True)
                if p == "/_mock/contacts_answers":   # for tests
                    return ok(fake.contacts_answers)
                if p == "/1/calendar/pim/event" and method == "GET":
                    if q.get("calendar_id") == "103":
                        return self._send(500, {"result": "error", "error": {
                            "code": "internal_error", "description": "An unexpected error occurred"}})
                    err = list_params_error(q.get("from"), q.get("to"))
                    if err:
                        return self._send(422, err)
                    return ok(fake.list(q["calendar_id"], q["from"], q["to"]))
                if p == "/1/calendar/pim/task" and method == "GET":
                    return ok([fake.task_out(t) for t in fake.events.values()
                               if t.get("type") == "todo" and int(t["calendar_id"]) == int(q["calendar_id"])])
                if p == "/1/calendar/pim/event" and method == "POST" and body.get("type") == "todo":
                    t = {k: v for k, v in body.items() if k not in ("type",)}
                    return ok(fake.task_out(fake.events[fake.add_task_locked(**t)]))
                if p == "/1/calendar/pim/event" and method == "POST":
                    err = body_errors(body)
                    if err:
                        return self._send(422, err)
                    for k in ("title", "start", "end", "calendar_id"):
                        if k not in body:
                            return self._send(422, {"result": "error", "error": {"description": f"{k} missing"}})
                    fake.next_id += 1
                    ev = dict(body, id=fake.next_id, alarms=alarms_in(body))
                    ev.setdefault("timezone_end", ev.get("timezone_start"))
                    fake.touch(ev)
                    fake.events[fake.next_id] = ev
                    return ok({"id": fake.next_id})
                m = re.fullmatch(r"/_mock/occurrence/(\d+)", p)
                if m and method == "POST":   # for tests: what the web app does to one occurrence
                    fake.change_occurrence(int(m.group(1)), body)
                    return ok(True)
                m = re.fullmatch(r"/_mock/deleted/(\d+)", p)
                if m:
                    return ok(fake.deleted.get(int(m.group(1))))
                m = re.fullmatch(r"/1/calendar/pim/event/(\d+)", p)
                if m:
                    eid = int(m.group(1))
                    if eid not in fake.events:
                        return self._send(404, {"result": "error", "error": {"description": "not found"}})
                    if method == "GET":
                        return ok(fake.out(fake.events[eid]))
                    scope = (body or {}).get("scope")
                    if method == "PUT" and fake.events[eid].get("type") == "todo":
                        # like the real API (2026-12-06): start/end (Y-m-d H:i:s) and the zones are
                        # required; without them HTTP 500, other formats 422
                        if not body.get("timezone_start") or not body.get("timezone_end") \
                                or "start" not in body or "end" not in body:
                            return self._send(500, {"result": "error", "error": {
                                "code": "unexpected_error", "description": "An unexpected error occurred"}})
                        for k in ("start", "end"):
                            try:
                                datetime.strptime(str(body[k]), "%Y-%m-%d %H:%M:%S")
                            except ValueError:
                                return self._send(422, {"result": "error", "error": {
                                    "code": "validation_failed", "description": "Validation failed"}})
                        t = fake.events[eid]
                        for k in ("calendar_id", "title", "description", "due_date", "done", "priority", "progress"):
                            if k in body:
                                t[k] = body[k]
                        fake.touch(t)
                        return ok(fake.task_out(t))
                    if method == "PUT":
                        err = body_errors(body)
                        if err:
                            return self._send(422, err)
                        if scope == "one":
                            # like the real API (2026-12-06): only that occurrence changes; answers the series
                            fake.change_occurrence(eid, dict(body, change=body["recurrence_id"]))
                            return ok(fake.out(fake.events[eid]))
                        if scope is not None and scope != "all":
                            return self._send(422, {"result": "error", "error": {
                                "description": f"scope {scope} not in the mock"}})
                        # the body replaces the event: a field left out is gone; changed occurrences stay
                        ev = dict(body, alarms=alarms_in(body))
                        if "_changed" in fake.events[eid]:
                            ev["_changed"] = fake.events[eid]["_changed"]
                        fake.touch(ev)
                        ev["id"] = eid
                        fake.events[eid] = ev
                        return ok({"id": eid})
                    if method == "DELETE":
                        if scope == "one":
                            # like the real API (2026-12-06): that occurrence becomes a recurrence_exception
                            fake.change_occurrence(eid, {"remove": body["recurrence_id"]})
                            return ok(None)
                        # without scope the whole series goes, recurrence_id or not (seen 2026-12-06)
                        del fake.events[eid]
                        fake.deleted[eid] = body   # for tests: GET /_mock/deleted/<id>
                        return ok(True)
                if p == "/1/kmeet/rooms" and method == "POST":
                    if auth == f"Bearer {NO_KMEET_TOKEN}":
                        return self._send(403, {"result": "error", "error": {
                            "code": "forbidden", "description": "Insufficient scope"}})
                    fake.next_id += 1
                    name = f"room-{fake.next_id}"
                    fake.events[fake.next_id] = {
                        "id": fake.next_id, "calendar_id": body["calendar_id"], "title": body["title"],
                        "start": body["starting_at"], "end": body["ending_at"],
                        "timezone_start": body["timezone"], "timezone_end": body["timezone"],
                        "fullday": False, "rrule": "", "attendees": [], "options": body["options"],
                        "meet_room_url": f"https://{body['hostname']}/{name}"}
                    return ok({"hostname": body["hostname"], "name": name, "event_id": fake.next_id})
            return self._send(404, {"result": "error", "error": {"description": "no route " + p}})

        def do_GET(self):
            self._handle("GET")

        def do_POST(self):
            self._handle("POST")

        def do_PUT(self):
            self._handle("PUT")

        def do_DELETE(self):
            self._handle("DELETE")
    return H


def serve(fake, port=0):
    srv = ThreadingHTTPServer(("127.0.0.1", port), make_handler(fake))
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}"


if __name__ == "__main__":
    import sys
    from datetime import date
    fake = FakeInfomaniak()
    today = date.today()
    monday = today - timedelta(days=today.weekday())
    d = lambda off, hm: f"{monday + timedelta(days=off)} {hm}:00"
    fake.add(calendar_id=101, title="Morning run", start=d(0, "07:30"), end=d(0, "08:15"), rrule="FREQ=WEEKLY;BYDAY=MO,WE,FR")
    fake.add(calendar_id=102, title="Team stand-up", start=d(0, "09:30"), end=d(0, "09:45"),
             rrule="FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR", meet_room_url="https://kmeet.infomaniak.com/standup-demo")
    fake.add(calendar_id=102, title="Project review", start=d(1, "13:00"), end=d(1, "14:30"), location="Room 2",
             attendees=[{"className": "Attendee", "address": "anna@example.com", "name": "Anna Jensen", "state": "ACCEPTED", "organizer": False},
                        {"className": "Attendee", "address": "bo@example.com", "name": "Bo Larsen", "state": "TENTATIVE", "organizer": False},
                        {"className": "Attendee", "address": "me@example.com", "name": "Me Myself", "state": "ACCEPTED", "organizer": True}],
             meet_room_url="https://kmeet.infomaniak.com/review-demo", description="Quarterly status and next steps.")
    fake.add(calendar_id=102, title="Client call", start=d(1, "13:30"), end=d(1, "14:00"))
    fake.add(calendar_id=101, title="Dentist", start=d(2, "16:00"), end=d(2, "17:00"), location="Nørrebrogade 12",
             alarms=[alarm_out(60), alarm_out(1440, "EMAIL", "HOURLY")])
    fake.add(calendar_id=101, title="Christmas market", start=d(4, "00:00"), end=d(6, "00:00"), fullday=True)
    fake.add(calendar_id=102, title="Planning workshop", start=d(3, "10:00"), end=d(3, "12:00"))
    fake.add(calendar_id=101, title="Dinner with Sofie", start=d(4, "18:30"), end=d(4, "21:00"),
             color="#23a662")   # its own colour, not the calendar's
    fake.add(calendar_id=102, title="1:1 with Anna", start=d(2, "11:00"), end=d(2, "11:30"), meet_room_url="https://kmeet.infomaniak.com/oneonone")
    fake.add(calendar_id=101, title="Birthday Mum", start=d(9, "00:00"), end=d(10, "00:00"), fullday=True)
    day = lambda off: f"{today + timedelta(days=off)} 00:00:00"
    fake.add_task(calendar_id=101, title="Pay the electricity bill", due_date=day(-2), priority=1)
    fake.add_task(calendar_id=102, title="Send the slides to Anna", due_date=day(1))
    fake.add_task(calendar_id=101, title="Renew passport", due_date=day(12), description="Photo first.")
    fake.add_task(calendar_id=102, title="Read the quarterly report")
    fake.add_task(calendar_id=101, title="Book train tickets", due_date=day(0), done=True, progress=100)
    srv, url = serve(fake, int(sys.argv[1]) if len(sys.argv) > 1 else 8765)
    print(url, flush=True)
    threading.Event().wait()
