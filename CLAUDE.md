# kCalendar (Rust + Slint)

Cross-platform calendar (Linux, Windows, macOS) that syncs both ways with Infomaniak kSuite Calendar
through the Infomaniak REST API, works offline, and creates kMeet video meetings. Rust, UI in Slint.

This is a rewrite of the Python app (repo `calendual`: GTK 0.1.x on main, Qt port on its `cross-platform`
branch). That repo is the reference for behaviour that is already worked out: sync rules, API quirks,
UI details. Read it, don't copy its structure blindly.

## Commands

```sh
make test       # cargo test --workspace (unit tests + sync against the mock server)
make run-mock   # the app against tools/mock_server.py with throw-away data (safe for UI work)
make run        # against the REAL account: needs KCALENDAR_TOKEN
make lint       # rustfmt --check + clippy -D warnings (CI runs both)
make release    # optimised build
make deb        # .deb in target/debian/ (cargo-deb, metadata in app/Cargo.toml)
make appimage   # AppImage in target/appimage/ (packaging/linux/appimage.sh; downloads appimagetool)
make dev-deps   # apt packages for building Slint on Linux (asks for sudo)
```

## Layout

```
core/               kcalendar-core: no UI, testable headless
  src/config.rs     paths (KCALENDAR_DATA_DIR), API base (KCALENDAR_API_BASE)
  src/secrets.rs    the token: KCALENDAR_TOKEN, else keyring (org.kcalendar.Token; not the Python app's), else a 0600
                    file; a non-default API base never touches the keyring (file in the data folder)
  src/api.rs        InfomaniakApi (ureq, blocking), check_account() for the account window. ApiError: Network (offline/5xx/429), Auth (401/403), NotFound, Api;
                    contacts() sends the list's last ETag (meta `contacts_etag`): Contacts::Unchanged on a 304
  src/model.rs      Calendar, Event, When (Timed/AllDay), Alarm (the API's `alarms`: read shape in, write shape
                    out: number + unit + type), from_api / to_api; Event.color (own colour, None = the
                    calendar's: sent on every PUT in lowercase, left out it is cleared)
  src/reminders.rs  due(): which reminders to show now (the events' notification alarms; e-mail / webhook ones
                    are Infomaniak's), label() / describe(), unit-tested
  src/settings.rs   preferences as settings.json in the config folder (sync minutes, keep running, hidden
                    calendars, last view, check for updates); missing fields take defaults, unknown ones ignored
  src/update.rs     newer release on GitHub (KCALENDAR_UPDATE_URL, the mock's /_github/releases/latest), the
                    download for this installation (AppImage / .deb / zip / setup.exe (unins000.exe next to
                    the exe) / dmg by release.yml's names), due()
  src/selfupdate.rs "Update now": plan() (file + .minisig), verify() against packaging/minisign.pub (trusted
                    comment `kcalendar-release <file>`), install: AppImage over $APPIMAGE, kcalendar.exe from the
                    zip (running exe renamed .old, removed next start), the setup.exe run with /VERYSILENT,
                    .app from the dmg (hdiutil + ditto)
  src/probe.rs      `--probe`: the API's answers anonymised (redact()), written to ~/kcalendar-probe.json
  src/task.rs       Task (the calendar's to-dos: `type: "todo"`), from_api / to_api (a PUT needs start/end +
                    zones), set_done (progress follows), merge()
  src/recur.rs      occurrences() of a series in a date window (rrule crate, minus deleted / plus changed
                    occurrences), moved_at(), end_before() for "this and later"
  src/store.rs      SQLite (rusqlite, bundled): events as JSON + server_raw + dirty/deleted/error flags, revision;
                    `fired` (reminders shown); meta `default_alarms` (the account's, for new events;
                    `save_default_alarms` keeps a change in `default_alarms_dirty` until its push);
                    `contacts`; `push_request` (send invitations / make a kMeet room) until the push;
                    `occurrence_ops` (single-occurrence changes) until the push;
                    discard_local_change() goes back to server_raw; `tasks` (own table, same flags); rows from
                    0.5 without `alarms` read them from server_raw
  src/sync.rs       SyncEngine thread: push dirty rows (kMeet room via POST /1/kmeet/rooms, then PUT; a refused
                    room falls back to a plain link), pull a window (180 days back, 540 ahead, plus months
                    browsed to: request_range) in 28-day chunks, server deletions, merge(), profile + default
                    reminders (pushed first when changed here) + contacts (hourly); tasks per calendar (GET /pim/task, after its events; pushed after
                    events); interval from the preferences, 30 s retries while offline
  tests/mock_sync.rs  end-to-end sync against the mock server
app/                kcalendar: the Slint UI
  ui/app.slint      main window (toolbar, header + all-day row, time grid, status line, details popup);
                    Sidebar: drawn over the view, beside it when wide (a gap is kept in the layout), else a
                    panel opened by ☰ (settings `sidebar` = shown when wide)
  ui/theme.slint    Theme global (fixed accent, event fill / text from the event's colour) + own controls:
                    NewButton (New event + menu), SegmentedSwitch (views), IconButton, OutlineButton, AccentButton
                    (a window's main action; `danger` red), CheckBox (replaces std's: import it from here)
  ui/details.slint  the event details card (texts and flags come from details.rs)
  ui/editor.slint   the editor window (a separate window, one at a time)
  ui/task.slint     the task window (title, calendar, due day, priority, done, notes; one at a time)
  ui/settings.slint the Settings window: pages General, Reminders, Account, Updates, About (saved at
                    once by src/settings_window.rs)
  ui/timegrid.slint day / work week / week grid;  ui/month.slint month grid;  ui/minical.slint mini calendar
  src/week.rs       week layout in hours/days (lanes, all-day rows), one box per occurrence, event_color()
                    (its own, else the calendar's: views and card), unit-tested
  src/details.rs    what the details card shows (when text, rule in words, reminder, people), unit-tested
  src/tasks.rs      sidebar task rows (order, due labels, overdue), which tasks show, chips on the due day
                    (dragged: moved() shifts the due day), priority choices; unit-tested
  src/task_window.rs  opens TaskWindow and moves values between it and Task
  src/view.rs       View + Nav: range shown, stepping, title
  src/month.rs      month view chips per day cell, unit-tested
  src/minical.rs    mini calendar month grid with ISO week numbers, unit-tested
  src/editor.rs     editor Form: from/to Event, validation, repeat presets, series shift, participants
                    (suggestions, typed addresses), finish() = attendees + kMeet + PushRequest, the colour
                    swatches (EVENT_COLORS: Infomaniak's apps' presets; color_choices()); unit-tested
  src/edit_window.rs  opens EditorWindow and moves values between it and Form (Hooks: save, delete); the
                    reminder lines (editor::AlarmField, up to 5; an e-mail's repeat (ALARM_REPEATS, the
                    API's `snooze`) on a second row, not in Settings; webhooks shown, not edited)
  src/drag.rs       what a drag does: moved() (days + minutes on the local wall clock), apply() (a series
                    moves as a whole), unit-tested; the views report the deltas, main.rs asks first when
                    the event repeats or has participants
  src/settings_window.rs  the Settings window (SettingsPanel, open(Page)): every change saved at once, then
                    applied (engine, tray); the default reminders (editor's ReminderLine + AlarmField) go to
                    the store, then kSuite; the Updates page shows update::Updates::status()
  src/account.rs    Settings → Account: who (the synced profile), checks a token off the UI thread, saves or
                    forgets it
  src/tray.rs       tray icon (Linux: ksni StatusNotifierItem; Windows: tray-icon, its events read by a
                    timer on the UI thread): Open, New event, Sync now, Start at login, Quit
  src/instance.rs   one instance per data folder (interprocess local socket: on Unix a socket file in
                    $XDG_RUNTIME_DIR (Linux) / $TMPDIR (macOS) if private, else the data folder; never
                    /tmp or an abstract name, which another account could take first; a named pipe
                    on Windows); a second start shows the first;
                    wait_until_free() for --after-update (the old version is still quitting)
  src/autostart.rs  start at login with --background (.desktop / LaunchAgent / Run key via reg.exe)
  src/notify.rs     reminder notifications (notify-rust); Linux: Join kMeet / click opens the day; Windows: our
                    own AppUserModelID registered in HKCU (else toasts read "Windows PowerShell"); new version
  src/update.rs     the "new version" notice in the status line: hourly timer, asks GitHub every 6 h
                    (CHECK_EVERY) or at once (Settings → Updates → Check now, check_now()) on a thread, answer kept in the store's meta (shown at once next start), dismiss per version;
                    Update now (selfupdate on a thread, then the new one with --after-update, then quit)
  src/main.rs       wiring: Store + SyncEngine (started / switched / stopped by the token) + AppWindow callbacks
packaging/linux/  kcalendar.desktop (named like the window class, so docks match it), appimage.sh, kcalendar.png
packaging/macos/  dmg.sh (universal .app via lipo, ad-hoc signed, in a dmg), Info.plist, kcalendar.icns
packaging/windows/  kcalendar.ico (embedded in the exe by app/build.rs via winresource), kcalendar.iss (Inno
                    Setup installer: per user, %LOCALAPPDATA%\Programs\kCalendar, AppId fixed, moves a running
                    exe aside; uninstall removes this copy's Run value + AUMID key); release.yml builds it,
                    installs it silently over a running copy and uninstalls it
packaging/release-notes-install.md  appended to every GitHub release's notes
packaging/minisign.pub  the release signing key's public half, built into the app (a comment = no key yet)
packaging/linux/apt/  the APT repository: build-repo.sh (apt-ftparchive + gpg), kcalendar.sources and the
                    keyring (both in the release .deb, `cargo deb --variant apt`), index.html
tools/make-icons.py  .ico / .icns / .png from app/ui/kcalendar.svg (inkscape + Pillow); rerun after changing it
tools/release-notes.sh  a version's CHANGELOG section (the release notes); fails when there is none
.github/workflows/  ci.yml (push / PR, 3 OSes), release.yml (tag vX.Y.Z: CI, then packages, then the release)
tools/mock_server.py  fake Infomaniak API (Python + dateutil), copied from the Python repo
tools/fake_notifyd.py  stand-in notification server for Xvfb tests: logs notifications, presses an action
docs/infomaniak-api.md  what we know (and assume) about the API, keep it updated
```

## Architecture rules

- **kSuite is the only backend.** kCalendar is meant to run on computers and, later, phones, all
  against the same account, so every feature must be something kSuite itself supports and stores:
  user data is synced through the Infomaniak API, never kept only on one device. Don't build
  functionality kSuite doesn't support (no local-only subtasks, tags, notes, ...): when the API has
  no place for it, leave it out and note that in docs/infomaniak-api.md. Only device settings
  (window, view, sync interval, start at login, notifications on/off) may be local.
- **Local first.** The UI reads and writes only `Store`. It never calls the API (Settings → Account's
  token check is the one exception, on its own thread). The update check asks GitHub, not Infomaniak,
  on its own thread, only while its preference is on. A change = `store.save_local(...)` + `engine.request()`.
- **Store::revision** goes up on every write; cache view data on it.
- **Threads:** the sync engine runs on its own thread and reports only through its callback. That callback
  must hop to the UI thread with `Weak::upgrade_in_event_loop` / `slint::invoke_from_event_loop`. Never
  touch Slint objects from another thread.
- **Merging:** `sync::merge(local, base, fresh)` is field-wise three-way (base = `server_raw` at the last
  sync). There are no local-only event fields. Adding a field to `Event`: decide whether it belongs in
  `merge` and `to_api`.
- **Reminders** are the events' `alarms`, synced like any field. Every PUT sends them in the write shape
  (`Alarm::to_api`): left out, the server deletes them; sent back as GET gave them, it refuses the PUT.
  New events start with the account's default reminders (`Store::default_alarms`, read each sync;
  changed in Preferences: `PUT /1/calendar/user/preference`, in the read shape, the list replaced whole).
- **Dates:** timed events keep UTC instants + IANA zone; all-day events are `NaiveDate`s with an exclusive
  end. The API wants wall-clock `"Y-m-d H:i:s"` plus `timezone_start/end`, not UTC or ISO; it answers ISO
  with offset. The UI works in local naive time.
- **Preserve unknown server data:** PUT bodies start from the fresh server copy (`to_api(Some(fresh))`),
  so attachments, bookable_resource_id survive. Like `alarms`, `color` is modelled and always sent
  (a PUT without it clears it).
- **Recurring events:** one row per series; `recur::occurrences` expands them locally, timed ones in the
  event's own zone (wall clock survives DST). Occurrences deleted or changed on the web are read into
  `Event::exceptions` (deleted from the series' GET, changed from the list's `specific_oc` items) and
  applied there; `recur::moved_at` gives a changed one's own texts. "Only this one" (drag question,
  card's delete, editor via `Form::only_this`) = `recur::only_this` → `Store::change_occurrence`: the exceptions change locally and
  an `OccurrenceOp` is queued (`occurrence_ops`; the row counts as dirty, `apply_server` leaves it
  alone); the push sends it with `scope: "one"` (DELETE / PUT), never the series. Without `scope`
  the server acts on the whole series. "This and later" (drag question, editor via
  `Form::this_and_later`, which builds the new series from the form) = `recur::split`: the series ends
  the day before (UNTIL), a new one is POSTed from there (COUNT reduced), later exceptions are
  queued on it as ops (they go once it has an id); saved by main.rs `save_split`. The editor's form opens from `editor::as_shown`.
- **Read-only calendars** (`permission` not owner/write): never push to them.
- **Links from event data** are written by others too (shared calendars, invitations): open them only
  through `model::meet_link` (plain `https://`); `open::that` hands anything to the system, and
  Windows runs programs, paths and other URL schemes.
- Slint: keep pixel maths in `.slint`, logic and layout decisions in Rust (`week.rs`), tested.
- Drags (timegrid.slint, month.slint): a press becomes a drag after 5 px; the box stays put and a
  ghost shows where it lands; on release the view reports days/minutes (`move-event`), never times.
  In the time grid a drag held near the top/bottom edge scrolls it (a Timer); distances count the
  scrolling once (`track()`: `mouse-y` inside the scrolled content already includes it).
- **Tasks** live apart from events (own table, list, window). In the grid a task's chip is an all-day box /
  month chip with `task: true`; Slint gets `occ = -1 - task id`, so a click opens the task window, not the card,
  and a drag (`move-event` with a negative occ) moves the due day. The server has no subtasks and no task
  reminders (docs/infomaniak-api.md): see "kSuite is the only backend".
- Colours come from Slint's `Palette`, so light and dark both work. Check both. The accent is ours
  (`Theme.accent` in theme.slint, not `Palette.accent-background`), so kCalendar looks the same
  on every desktop: std widgets mix the desktop's accent hue in, and Slint has no public way to
  override it, so main buttons are `AccentButton` and tick boxes theme.slint's `CheckBox` (a text
  field's focus line still follows the desktop); event boxes take `Theme.event-fill` / `event-text` of the event's colour. The look
  follows kSuite's web calendar (layout, tinted events), but never its logos or marks: kCalendar is
  an unofficial client.

## Testing rules

- Never let tests talk to the real Infomaniak API. Use `tools/mock_server.py` (`KCALENDAR_API_BASE`,
  `KCALENDAR_TOKEN=test-token`, `KCALENDAR_DATA_DIR` in a temp folder).
- When real API behaviour is learned: `docs/infomaniak-api.md` → `tools/mock_server.py` (make the fake
  behave like the real thing) → a test that fails → the fix.
- `make test` and `make lint` must pass before committing.
- "Update now" end to end without the real key: a debug build takes `KCALENDAR_UPDATE_PUBKEY` (base64
  minisign key; release builds ignore it), the mock serves `KCALENDAR_MOCK_RELEASE_DIR`'s files as the
  latest release, `APPIMAGE=<a scratch file>` makes the running copy an "AppImage" to replace.
- UI changes: run `make run-mock` and look at the result (light and dark). For clicks and drags
  without touching the real desktop: Xvfb on its own display, `dbus-run-session`, a scratch
  `XDG_CONFIG_HOME` and `KCALENDAR_DATA_DIR` (no tray icon, notification or autostart file escapes).
  Notifications there: start `tools/fake_notifyd.py <action> <log>` inside the same `dbus-run-session`.

## Releasing

Signing (once): releases are signed with minisign; the secret key is the GitHub secret
`MINISIGN_SECRET_KEY` (release.yml refuses to publish without it), the public key is
packaging/minisign.pub (built into the app: "Update now" only installs files it verifies). Make it with
`minisign -G -W -f -p packaging/minisign.pub -s <somewhere outside the repo>`, then
`gh secret set MINISIGN_SECRET_KEY < <that file>` and commit the .pub. Losing the key = a new one, and
copies with the old key built in can't update themselves (they still show the download).

APT repository (once): GitHub Pages with source "GitHub Actions", and the github-pages environment
must allow tags `v*` to deploy. Signing key: `gpg --quick-gen-key "kCalendar APT repository" ed25519
sign never` (no passphrase), `gpg --export <fpr> > packaging/linux/apt/kcalendar-archive-keyring.gpg`
(committed; the release .deb installs it), `gpg --export-secret-keys --armor <fpr> | gh secret set
APT_GPG_PRIVATE_KEY`. release.yml's `apt` job rebuilds the repository from the last three releases'
.debs on every tag. The release .deb is `--variant apt` (needs that keyring file); `make deb` isn't.
Try it locally: packaging/linux/apt/build-repo.sh with a scratch GNUPGHOME and
KCALENDAR_APT_KEYRING, served with `python3 -m http.server`, read by `apt-get` with -o Dir::* options.

Before the first tag of a version, try the packages: Actions → Release → Run workflow builds them
all as the run's artifacts and publishes nothing. Then bump `[workspace.package] version` in Cargo.toml and rename the CHANGELOG's "## Unreleased (X.Y.Z)"
heading to "## X.Y.Z (date)" in one "Release X.Y.Z" commit; then `git tag -a vX.Y.Z`, push main and
the tag. release.yml refuses a tag that doesn't match Cargo.toml or has no CHANGELOG section. Linux
packages are built on Ubuntu 22.04 (glibc 2.35): don't move them to a newer runner without reason.

## Gotchas

- The app was called Calendula (like the Python app) until 2026-12-05; it is kCalendar now, an
  unofficial client: never present it as an Infomaniak product, no Infomaniak/kSuite logos. Data
  folder `kcalendar` (the Python app's is `calendula`, the old one here `calendula-rs`).
- Closing the main window only hides it (Linux, or wherever a tray icon is up): the app runs on for
  reminders. Ctrl+Q or the tray's Quit end it. `make run*` started while one runs just shows that one.
- Autostart, keyring and the single-instance socket use names apart from the Python app's
  (kcalendar.desktop, org.kcalendar.KCalendar, KCalendar, org.kcalendar.Token): never touch the
  Python app's (calendula.desktop, org.calendula.*).
- Secrets: never print, log or commit the token. zbus logs raw D-Bus bytes at info: keep it at `warn`.
- `make run-mock` sets KCALENDAR_TOKEN; to try Settings → Account run without it (the mock token is
  `test-token`). Testing against the mock never writes to the real keyring entry.
- `make test` / `make lint` do not rebuild `target/debug/kcalendar`: `cargo build -p kcalendar` before
  starting that binary by hand, or you are looking at the old one.
- Debug builds are slow at building Slint views (a view switch ~1 s); judge speed on `make release`
  (~50 ms). The first release build takes ~17 minutes (LTO).
- Slint's default style differs per OS (fluent / cupertino). `SLINT_STYLE=fluent|material|cupertino|cosmic`
  overrides it, **at build time** (`SLINT_STYLE=fluent-dark cargo build` to check dark mode; Cinnamon doesn't
  report a dark preference to Slint). Rebuild without it afterwards.

## Not done yet (roadmap, roughly in order)

1. Tray on macOS (`tray-icon` crate, as on Windows; until then closing the window quits there).
   Windows/macOS notifications have no buttons yet.
2. Updates: first real run of Update now on macOS (only unit-tested in CI so far). Done: check
   + notice, Update now, the APT repository (0.4.0 → 0.5.0 through it on Linux Mint), Update now on
   Windows (0.11.0 → 0.12.0 on a real machine).
3. Packaging: Windows code signing, macOS signing/notarisation, Flatpak. Done: GitHub releases
   (release.yml) with .deb + AppImage (x86_64, arm64), Windows installer (Inno Setup, unsigned) + zip,
   unsigned macOS dmg. The installer is not built locally (no Inno Setup on Linux): try it with the
   Release workflow's manual run.

Not possible (tried, docs/infomaniak-api.md): changing a kMeet room's options after it is made, or
giving an existing event a room with options (the API can only make a room together with a new event);
a repeat for the default reminders (kSuite keeps none: only an event's e-mail reminder repeats).
