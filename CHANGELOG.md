# Changelog

## 0.14.0 (2026-12-09)

- An e-mail reminder can be sent again every hour, day or week until it is acknowledged, as in
  kSuite's web calendar: choose it under the reminder line in the event's editor. kSuite keeps this
  per event only, so the default reminders in Settings have no repeat. A notification reminder
  never repeats.

## 0.13.0 (2026-12-09)

- The editor says that a kMeet room's options (waiting room, password, …) can only be chosen when
  the meeting is made: Infomaniak offers no way to change them afterwards.
- Security: "Join kMeet" (on the event card and in reminders) opens only plain https links. A
  meeting link is written by whoever made the event (a shared calendar, an invitation), and other
  kinds of links could have started programs, especially on Windows.
- Security: on Linux and macOS another account on the same computer could keep kCalendar from
  starting by taking the name it uses to find a running copy first. That name is now a file in a
  folder only you can write to. A copy started while an older version still runs (after a .deb
  upgrade, before you log out) doesn't see the old one: quit it first or log out and in.

## 0.12.0 (2026-12-08)

- A ☰ button at the left of the toolbar shows or hides the sidebar (mini calendar, calendars,
  tasks). In a wide window the choice is remembered; in a narrow one, where the sidebar used to be
  out of reach, it opens over the calendar and closes when you click beside it, press Escape or
  pick a day.

## 0.11.0 (2026-12-08)

- **Settings**: one window (Settings… in the status line, or Ctrl+,) with pages for General (sync,
  keep running, start at login), Reminders (the default reminders), Account (who kCalendar is
  connected as, the token), Updates and About. It replaces the Preferences and "Connect
  Infomaniak" windows.
- Updates: **Check now** asks GitHub at once, and the page says when it last looked, what it found
  and how this copy is updated (installer, zip, AppImage, .deb through the system's updates,
  macOS app). The automatic look runs every 6 hours instead of once a day, so a new version shows
  up the same day.
- About: version, links to the source code, the release notes and the issue tracker, and this
  copy's data folder.

## 0.10.0 (2026-12-08)

- A new look, closer to the kSuite web calendar: a **New event** button at the top of the sidebar
  (its arrow offers a kMeet meeting or a task), Today and the arrows on the left of the toolbar,
  the views in one switch on the right, and sync as a small ↻ button. Events are drawn in a light
  tint of their colour with a stripe on the left; today's date sits in a blue circle and the
  current time line starts with a dot. The calendars' tick boxes take the calendars' colours.
  kCalendar's blue no longer follows the desktop's accent colour. In a narrow window the New
  button moves into the toolbar.
- The editor, task, Preferences and account windows and the event card use the same blue: their
  main buttons (Save, Edit, Join, Connect) and their tick boxes. Delete confirmations are red.

## 0.9.0 (2026-12-08)

- Events can have a colour of their own: the editor offers the calendar's colour and the nine
  colours of Infomaniak's apps. It is saved in kSuite, so the web app and your other devices show it,
  and colours set there show here (one that isn't among the nine can be kept). The week, month and
  day views and the event card use it. In a repeating event it belongs to the whole series.
- The hourly look at your address book downloads it only when it changed (the server says
  "unchanged" otherwise), which matters for large address books.

## 0.8.0 (2026-12-07)

- Preferences: **Default reminders** can be changed here (up to five, notification or e-mail, in
  minutes, hours or days before). They are saved in your kSuite calendar settings, so new events
  start with them here, on the web and on your other devices. Changed while offline, they are saved
  at the next sync.

## 0.7.0 (2026-12-07)

- Windows: an installer (`kCalendar-*-windows-x64-setup.exe`). It installs kCalendar for you alone,
  without asking for admin rights, adds it to the Start menu (a desktop icon if you like) and to
  *Settings → Apps* with its version and publisher, and uninstalls cleanly ("Start at login" and the
  notification registration go too; your calendar data and token stay). **Update now** in an
  installed copy runs the next installer silently. The zip stays, for running from a folder.

## 0.6.0 (2026-12-07)

- Reminders are saved in kSuite with the event, so the web app, phones and every computer running
  kCalendar have the same ones. An event can have up to 5, each a notification or an e-mail, some
  minutes, hours or days before; the editor lists them, the event card shows them all.
- New events start with the default reminders of your kSuite calendar settings (on the web). The
  local "Default reminder" in Preferences is gone, and so are reminders kept only on this computer.
- All-day events can have reminders too (counted from midnight, as in kSuite).
- Fixed: changing an event that had a reminder set on the web failed ("alarms.0.number field is
  required"), and saving one could remove its reminders.

## 0.5.0 (2026-12-07)

- Windows: a tray icon (Open, New event, Sync now, Start at login, Quit). Closing the window now
  keeps kCalendar running, so reminders keep coming; Quit in the tray menu or Ctrl+Q ends it.
- Windows: reminders and the new-version notice come from "kCalendar" with its icon, no longer from
  "Windows PowerShell".
- Windows: symbols the system font lacks (repeat, task and close marks) no longer show as empty
  boxes.
- Windows: kcalendar.exe's file properties name its company, Bolet.io.

## 0.4.0 (2026-12-07)

- Drag a task's chip to another day in the week or month view to change its due day.
- The event card shows the event's reminder ("🔔 Reminder: 10 minutes before (default)").

## 0.3.0 (2026-12-07)

- Tells you about new versions: once a day kCalendar asks GitHub for the latest release and shows
  "kCalendar X is available" in the status line (Download, What's new, ✕ to hide it for that
  version), plus one notification. The download fits how kCalendar was installed (.deb, AppImage,
  Windows zip, macOS dmg). Off in Preferences: "Tell me about new versions".
- **Update now** (AppImage, Windows, macOS): downloads the new version, checks its signature
  against the key built into kCalendar, puts it in place and restarts. A file that doesn't match
  is refused. The .deb keeps the Download link. Releases come with minisign signatures (`.minisig`).
- An APT repository (https://emilbolet.github.io/kCalendar/apt): the release .deb adds it, so new
  versions come with Debian's, Ubuntu's or Mint's own updates.

## 0.2.0 (2026-12-06)

- Released on GitHub: .deb and AppImage for Linux (x86_64 and arm64), a zip for Windows (x64) and a
  dmg with a universal app for macOS, built by a workflow when a version is tagged.
- Named kCalendar (it was a rewrite of Calendula). Unofficial: not made by Infomaniak. Its own data
  folder (`kcalendar`) and keyring entry: connect once with your token.
- New start in Rust with a Slint UI, for Linux, Windows and macOS.
- Week view with all-day row, overlapping events side by side, now line.
- Two-way sync with Infomaniak (pull in 28-day chunks, push create/update/delete, field-wise merge,
  server-side deletions), offline-first SQLite store.
- Recurring events show every occurrence (expanded locally in the event's own time zone, so they keep
  their wall-clock time across daylight saving). A series deleted on the server is removed here even
  when it started before the sync window.
- Event details card on click: time, repeat rule, calendar, location, kMeet join button and link,
  participants and their answers, description, sync state. Delete from it; for a repeating event
  either all of it or "this and later" (ends the series the day before).
- Event editor: title, calendar, all day, start and end (the end follows the start), repeat presets
  or a custom rule ending never / on a date / after a number of times, location, notes. Opened from
  the card's Edit button, by double-click on an empty slot, the New event button or the N key.
  Editing one occurrence of a series moves the whole series by as much.
- Meetings: "kMeet video meeting" in the editor. A new event gets a kMeet room on Infomaniak with
  options (waiting room, password, muted microphones, end-to-end encryption); an existing one gets a
  kMeet link. Without the kmeet scope a plain link is added and the status line says so.
- Participants: add people by name or e-mail with suggestions from the Infomaniak address book;
  their answers are shown. "Send invitations / updates by e-mail" (on for new events and when
  someone is added); you are added as organizer like the web app does.
- A .deb package (`make deb`) with a menu entry and the icon.
- Deleting an event with participants asks whether to tell them by e-mail (ticked by default).
- The editor scrolls when it is long; the buttons stay in view.
- Runs on with its window closed, so reminders keep coming: a tray icon (Linux: KDE, Cinnamon, XFCE,
  GNOME with the AppIndicator extension) with Open, New event, Sync now, Start at login and Quit.
  Ctrl+Q quits. Starting kCalendar again shows the running one. "Start at login" starts it hidden.
  Windows and macOS have no tray icon yet: there closing the window still quits.
- Reminders: a desktop notification before an event (default 10 minutes before timed events, none
  for all-day ones; per event in the editor: none, at the start, 5 minutes to 1 day before). Kept on
  this computer only, never synced; each shows once, also after a restart. On Linux it has a
  "Join kMeet" button and a click opens the event's day. Reminders run while kCalendar is open.
- A read-only calendar that Infomaniak cannot list (the suggested public-holiday calendar answers
  HTTP 500) no longer stops the sync of the others; the status line names it.
- "Connect Infomaniak" window: how to make a token, paste it, checked against the API before it is
  saved. The token is kept in the system keyring (Secret Service / Keychain / Credential Manager),
  the same entry as the Python version, or a private file without a keyring. A bar under the toolbar
  says when kCalendar is not connected or the token was refused; "Account…" in the status line opens
  the window, which can also forget the token. KCALENDAR_TOKEN still overrides it.
- Day, work week, week and month views (toolbar or D / X / W / M). The month shows six weeks with
  all-day bars and timed events as dot, time and title, "+n more" when a day is full; a day number
  opens that day. Mini calendar sidebar with week numbers (hidden in narrow windows); the editor's
  date fields use the same calendar, with weeks from Monday.
- Repeating events: occurrences deleted or changed on their own in the Infomaniak web app show as
  such here (a deleted one is gone, a moved one at its new time with its own title and place). They
  survive edits of the series here. Changing a single occurrence here is not possible yet.
- Fixed: all-day events from Infomaniak were not read (they come as bare dates), and moving one made
  in kCalendar was refused.
- Fixed: Infomaniak refused new events without a location ("The location field must be a string")
  and every edit of an existing event (the empty fields of its own copy, sent back, were refused).
  Checked against the real API.
- Drag and drop: drag an event to move it (to another day too), its bottom edge to change the end,
  across empty time to make a new event for that range; in the month view drag it to another day;
  all-day events move along the all-day row. A ghost shows where it lands and the new times. A
  repeating event asks "Move all?", one with participants asks whether to tell them.
- Preferences (link in the status line, Ctrl+,): the default reminder, how often to sync, keep
  running when closed, start at login. Saved at once in `settings.json` in the config folder.
- Show or hide calendars with the tick boxes under the mini calendar (they keep syncing).
- A change Infomaniak refuses is outlined in red; its card says why and has "Discard my change",
  which goes back to the server's copy (a new event that never reached the server is removed).
- Delete in the editor, with the same "tell the participants" question as the card.
- Meeting button and Ctrl+M: a new event with a kMeet room ticked. Ctrl+N new event, Ctrl+R sync.
- The sync covers half a year back and a year and a half ahead (it was 8 weeks and a year), plus
  any months browsed to outside that. While offline it tries again every 30 seconds, so it syncs
  soon after the network comes back.
- `kcalendar --probe` writes `~/kcalendar-probe.json`, the API's answers with titles, names, places
  and e-mail addresses removed, to diagnose a problem with a real account. `--forget-token` removes
  the saved token; `--help` lists the options.
