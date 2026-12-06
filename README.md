# kCalendar

A calendar for Infomaniak kSuite that works offline and syncs both ways, for Linux, Windows and macOS.
Written in Rust with a [Slint](https://slint.dev) UI.

Unofficial: not made or endorsed by Infomaniak.

> A rewrite in Rust of the Python app Calendula. Views, editing, reminders, participants and kMeet
> work; packaging is next (see the roadmap in `CLAUDE.md`).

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

## Install on Debian, Ubuntu or Mint

```sh
cargo install cargo-deb   # once
make deb                  # the first optimised build takes a while
sudo apt install ./target/debian/kcalendar_*.deb
```

kCalendar is then in the menu (Office). Its tray icon has "Start at login".

## Use with your account

Create an Infomaniak API token with the scopes
`workspace:calendar`, `user_info` and `kmeet` (guide: https://faq.infomaniak.com/2582), start
kCalendar (`make run`) and paste it in the "Connect Infomaniak" window. The token is kept in the
system keyring (Secret Service on Linux, Keychain on macOS, Credential Manager on Windows), or in a
file only you can read when there is no keyring.

`KCALENDAR_TOKEN=... make run` uses a token without saving it.

If something looks wrong with your account, `kcalendar --probe` writes `~/kcalendar-probe.json`
with the API's answers, titles, names, places and e-mail addresses removed, for diagnosis.
`kcalendar --forget-token` removes the saved token.

## Using it

| Action | How |
|---|---|
| New event | **New event**, Ctrl+N or N, double-click an empty slot, or drag across empty time |
| New video meeting | **Meeting** or Ctrl+M (a kMeet room with the options you pick) |
| Move / resize | Drag an event; drag its bottom edge to change the end; in the month view, drag it to another day |
| Event details | Click an event: join kMeet, copy the link, see who accepted, edit or delete |
| Views | Day / Work week / Week / Month (D, X, W, M), ← → to page, T for today |
| Show or hide calendars | Tick boxes under the mini calendar |
| Sync now | **Sync now** or Ctrl+R (it also syncs every few minutes, and soon after the network returns) |
| Preferences | **Preferences…** in the status line or Ctrl+, |
| Quit | Ctrl+Q or the tray icon's Quit (closing the window keeps it running for reminders) |

A change Infomaniak refuses is outlined in red; its details say why and offer **Discard my change**.

## License

MIT
