
## Install

kCalendar is unofficial: it is not made or endorsed by Infomaniak.

| System | File |
|---|---|
| Debian, Ubuntu, Mint (64-bit PC) | `kcalendar_*_amd64.deb`: `sudo apt install ./kcalendar_*_amd64.deb` |
| Debian, Raspberry Pi OS (ARM 64-bit) | `kcalendar_*_arm64.deb` |
| Any other Linux | `kCalendar-*-x86_64.AppImage` or `-aarch64.AppImage`: make it executable and start it |
| Windows 10/11 | `kCalendar-*-windows-x64.zip`: unpack and start `kcalendar.exe` (also on ARM laptops, through Windows' emulation) |
| macOS 11 or later (Apple Silicon and Intel) | `kCalendar-*-macos-universal.dmg`: drag kCalendar to Applications |

The Linux packages need glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Mint 21 and later).

- **Linux on ARM:** built and tested automatically, not yet tried on real hardware. Reports welcome.
- **Windows:** the exe is not signed, so SmartScreen may warn: *More info → Run anyway*. Keep the
  folder where it is if you use "Start at login". There is no tray icon on Windows yet, so closing
  the window quits kCalendar.
- **macOS:** the app is not notarised. The first time, macOS refuses to open it: open *System
  Settings → Privacy & Security* and click *Open Anyway*. There is no menu bar icon on macOS yet,
  so closing the window quits kCalendar.

`SHA256SUMS` lists the checksums of all files: `sha256sum -c SHA256SUMS --ignore-missing`. Each file
also has a minisign signature (`.minisig`); the key is
[`packaging/minisign.pub`](https://github.com/emilbolet/kCalendar/blob/main/packaging/minisign.pub):
`minisign -Vm <file> -p minisign.pub`.

kCalendar 0.3.0 and later tell you about new versions. Installed from the AppImage, the Windows
zip or the macOS dmg, **Update now** in the status line installs them (checked against that key);
the .deb adds kCalendar's APT repository, so new versions come with the system's updates.
