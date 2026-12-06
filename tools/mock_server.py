"""A small fake of the Infomaniak calendar/kMeet API for testing kCalendar."""

import json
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


def body_errors(body):
    """... and like the real POST/PUT validation (seen 2026-12-06): an empty or blank location is
    refused (Laravel turns "" into null; leave the key out instead, which on PUT clears it), and so
    are the null fields of a GET sent back as they came."""
    errors = []
    if "location" in body and not (isinstance(body["location"], str) and body["location"].strip()):
        errors.append("The location field must be a string.")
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
        self.next_id = 5000
        self.clock = 0
        self.contacts = [{"id": 7, "name": "Anna Jensen", "emails": ["anna@example.com"]},
                         {"id": 8, "name": "Bo Larsen", "emails": ["bo@example.com"]}]
        self.profile = {"id": 1, "email": "me@example.com", "display_name": "Me Myself",
                        "preferences": {"timezone": {"name": "Europe/Copenhagen"}}}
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
            ev.setdefault("alarms", [{"trigger": "-PT15M"}])
            ev["id"] = self.next_id
            self.touch(ev)
            self.events[self.next_id] = ev
            return self.next_id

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
        o = dict(ev)
        o.pop("_changed", None)
        o.setdefault("recurrence_exceptions", [])
        o.setdefault("specific_oc", False)
        for k in NULL_FIELDS:
            o.setdefault(k, None)
        if not o.get("location"):
            o["location"] = None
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

        def _send(self, code, obj):
            raw = json.dumps(obj).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _body(self):
            n = int(self.headers.get("Content-Length") or 0)
            return json.loads(self.rfile.read(n)) if n else {}

        def _handle(self, method):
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
                if p == "/1/calendar/pim/calendar":
                    return ok({"calendars": fake.calendars})
                if p == "/1/calendar/pim/contact/all":
                    return ok(fake.contacts)
                if p == "/1/calendar/pim/event" and method == "GET":
                    if q.get("calendar_id") == "103":
                        return self._send(500, {"result": "error", "error": {
                            "code": "internal_error", "description": "An unexpected error occurred"}})
                    err = list_params_error(q.get("from"), q.get("to"))
                    if err:
                        return self._send(422, err)
                    return ok(fake.list(q["calendar_id"], q["from"], q["to"]))
                if p == "/1/calendar/pim/event" and method == "POST":
                    err = body_errors(body)
                    if err:
                        return self._send(422, err)
                    for k in ("title", "start", "end", "calendar_id"):
                        if k not in body:
                            return self._send(422, {"result": "error", "error": {"description": f"{k} missing"}})
                    fake.next_id += 1
                    ev = dict(body, id=fake.next_id)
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
                        ev = dict(body)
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
    fake.add(calendar_id=101, title="Dentist", start=d(2, "16:00"), end=d(2, "17:00"), location="Nørrebrogade 12")
    fake.add(calendar_id=101, title="Christmas market", start=d(4, "00:00"), end=d(6, "00:00"), fullday=True)
    fake.add(calendar_id=102, title="Planning workshop", start=d(3, "10:00"), end=d(3, "12:00"))
    fake.add(calendar_id=101, title="Dinner with Sofie", start=d(4, "18:30"), end=d(4, "21:00"))
    fake.add(calendar_id=102, title="1:1 with Anna", start=d(2, "11:00"), end=d(2, "11:30"), meet_room_url="https://kmeet.infomaniak.com/oneonone")
    fake.add(calendar_id=101, title="Birthday Mum", start=d(9, "00:00"), end=d(10, "00:00"), fullday=True)
    srv, url = serve(fake, int(sys.argv[1]) if len(sys.argv) > 1 else 8765)
    print(url, flush=True)
    threading.Event().wait()
