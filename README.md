# Calendula

A calendar for Infomaniak kSuite that works offline and syncs both ways, for Linux, Windows and macOS.
Written in Rust with a [Slint](https://slint.dev) UI.

Unofficial: not made or endorsed by Infomaniak.

> Early rewrite. The week view shows your events and sync works; editing, reminders and kMeet are on
> the way (see the roadmap in `CLAUDE.md`).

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

## Use with your account

Create an Infomaniak API token with the scopes
`workspace:calendar`, `user_info` and `kmeet` (guide: https://faq.infomaniak.com/2582), start
Calendula (`make run`) and paste it in the "Connect Infomaniak" window. The token is kept in the
system keyring (Secret Service on Linux, Keychain on macOS, Credential Manager on Windows), or in a
file only you can read when there is no keyring. A token saved by the Python version is found too.

`CALENDULA_TOKEN=... make run` uses a token without saving it.

## License

MIT
