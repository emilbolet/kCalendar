# kCalendar

A calendar for Infomaniak kSuite that works offline and syncs both ways, for Linux, Windows and macOS.
Written in Rust with a [Slint](https://slint.dev) UI.

Unofficial: not made or endorsed by Infomaniak.

> A rewrite in Rust of the Python app Calendula. Views, editing, reminders, participants, kMeet and
> tasks work; see the roadmap in `CLAUDE.md` for what is next.

## Download

Packages are on the [releases page](https://github.com/emilbolet/kCalendar/releases):

| System | File |
|---|---|
| Debian, Ubuntu, Mint | `kcalendar_*_amd64.deb` or `_arm64.deb`: `sudo apt install ./kcalendar_*.deb` |
| Any other Linux | `kCalendar-*-x86_64.AppImage` or `-aarch64.AppImage`: make it executable, start it |
| Windows 10/11 | `kCalendar-*-windows-x64-setup.exe`: installs for you (no admin needed), Start menu entry, uninstall in Settings → Apps. Or `-windows-x64.zip` to run it from a folder |
| macOS 11 or later | `kCalendar-*-macos-universal.dmg`: drag kCalendar to Applications |

The .deb adds kCalendar's [APT repository](https://emilbolet.github.io/kCalendar/apt/), so new
versions come with the system's updates (from 0.3.0 on).

Windows and macOS builds are not signed, so the system asks once before starting them (see the
release notes). Windows has a tray icon, so closing the window keeps kCalendar running for
reminders; macOS has none yet: there closing the window quits kCalendar.

## Build

You need Rust (https://rustup.rs). On Debian/Ubuntu/Mint also:

```sh
make dev-deps
```

Then:

```sh
make test       # tests, no network
make run-mock   # try it with demo data from a fake server
```

## Build a package yourself (Debian, Ubuntu or Mint)

```sh
cargo install cargo-deb   # once
make deb                  # the first optimised build takes a while
sudo apt install ./target/debian/kcalendar_*.deb
```

kCalendar is then in the menu (Office). Its tray icon has "Start at login".
`make appimage` builds an AppImage instead (in `target/appimage/`).

## Use with your account

Create an Infomaniak API token with the scopes
`workspace:calendar`, `user_info` and `kmeet` (guide: https://faq.infomaniak.com/2582), start
kCalendar (`make run`) and paste it in Settings → Account (it opens by itself while kCalendar is
not connected). The token is kept in the system keyring (Secret Service on Linux, Keychain on macOS, Credential Manager on Windows), or in a
file only you can read when there is no keyring.

`KCALENDAR_TOKEN=... make run` uses a token without saving it.

If something looks wrong with your account, `kcalendar --probe` writes `~/kcalendar-probe.json`
with the API's answers, titles, names, places and e-mail addresses removed, for diagnosis.
`kcalendar --forget-token` removes the saved token.

## Using it

| Action | How |
|---|---|
| New event | **New event**, Ctrl+N or N, double-click an empty slot, or drag across empty time |
| New video meeting | The arrow next to **New event** → Meeting, or Ctrl+M (a kMeet room with the options you pick) |
| Move / resize | Drag an event; drag its bottom edge to change the end; in the month view, drag it to another day |
| Event details | Click an event: join kMeet, copy the link, see who accepted, edit or delete |
| Views | Day / Work week / Week / Month (D, X, W, M), ← → to page, T for today |
| Show or hide calendars | Tick boxes under the mini calendar |
| Sidebar | ☰ at the left of the toolbar shows or hides it (in a narrow window it opens over the calendar) |
| Sync now | The ↻ button or Ctrl+R (it also syncs every few minutes, and soon after the network returns) |
| Settings | **Settings…** in the status line or Ctrl+,: sync, start at login, default reminders, the Infomaniak account, updates, about |
| Quit | Ctrl+Q or the tray icon's Quit (closing the window keeps it running for reminders) |

Every few hours kCalendar asks GitHub whether there is a newer version and says so in the status line;
**Settings → Updates → Check now** asks at once. Nothing is installed by itself: from the AppImage, the
Windows installer or zip, or the macOS dmg, **Update now** installs it (only if its signature matches the
key built into kCalendar) and restarts; the .deb gets new versions with the system's updates. Turn the
automatic look off in Settings → Updates.

A change Infomaniak refuses is outlined in red; its details say why and offer **Discard my change**.

## License

MIT
