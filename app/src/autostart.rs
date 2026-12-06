//! Start kCalendar hidden at login (`kcalendar --background`), so reminders work.
//!
//!   Linux    $XDG_CONFIG_HOME/autostart/kcalendar.desktop
//!   macOS    ~/Library/LaunchAgents/org.kcalendar.KCalendar.plist
//!   Windows  HKCU\Software\Microsoft\Windows\CurrentVersion\Run, value "KCalendar" (via reg.exe)
//!
//! The names differ from the Python app's (calendula.desktop, org.calendula.Calendula, "Calendula"),
//! so the two never switch each other's autostart on or off.

// Only the Linux tray menu switches it so far; the Windows / macOS code waits for their tray.
#![cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const BACKGROUND_ARG: &str = "--background";

/// This program, started in the background.
fn command() -> Result<Vec<String>> {
    let exe = std::env::current_exe().context("cannot find this program's path")?;
    let exe = program(exe, std::env::var_os("APPIMAGE").map(PathBuf::from));
    Ok(vec![exe.display().to_string(), BACKGROUND_ARG.to_string()])
}

/// The file to start at login. In an AppImage the running binary sits in a mount that is gone after
/// a reboot; the runtime puts the AppImage file itself in `$APPIMAGE`.
fn program(current_exe: PathBuf, appimage: Option<PathBuf>) -> PathBuf {
    match appimage {
        Some(file) if cfg!(target_os = "linux") && file.is_absolute() => file,
        _ => current_exe,
    }
}

pub fn is_enabled() -> bool {
    platform::is_enabled()
}

pub fn set(enabled: bool) -> Result<()> {
    platform::set(enabled)
}

/// An argument for a .desktop `Exec=` line: quoted when it needs to be.
fn desktop_quote(arg: &str) -> String {
    if arg.chars().any(|c| " \t\n\"'\\><~|&;$*?#()`".contains(c)) {
        let escaped: String = arg
            .chars()
            .flat_map(|c| match c {
                '"' | '`' | '$' | '\\' => vec!['\\', c],
                c => vec![c],
            })
            .collect();
        format!("\"{escaped}\"")
    } else {
        arg.to_string()
    }
}

fn desktop_entry(cmd: &[String]) -> String {
    let exec: Vec<String> = cmd.iter().map(|a| desktop_quote(a)).collect();
    format!(
        "[Desktop Entry]\nType=Application\nName=kCalendar\nComment=Calendar reminders\n\
         Exec={}\nIcon=kcalendar\nX-GNOME-Autostart-enabled=true\nNoDisplay=false\n",
        exec.join(" ")
    )
}

fn desktop_file(config_home: &Path) -> PathBuf {
    config_home.join("autostart").join("kcalendar.desktop")
}

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".config")))
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;

    pub fn is_enabled() -> bool {
        config_home().is_some_and(|c| desktop_file(&c).exists())
    }

    pub fn set(enabled: bool) -> Result<()> {
        let path = desktop_file(&config_home().context("no home folder")?);
        if enabled {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, desktop_entry(&command()?))
                .with_context(|| format!("cannot write {}", path.display()))?;
        } else if path.exists() {
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    const LABEL: &str = "org.kcalendar.KCalendar";

    fn plist() -> Option<PathBuf> {
        directories::BaseDirs::new().map(|d| {
            d.home_dir()
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist"))
        })
    }

    fn xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    pub fn is_enabled() -> bool {
        plist().is_some_and(|p| p.exists())
    }

    pub fn set(enabled: bool) -> Result<()> {
        let path = plist().context("no home folder")?;
        if enabled {
            let args: String = command()?
                .iter()
                .map(|a| format!("<string>{}</string>", xml(a)))
                .collect();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(
                &path,
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                     <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                     \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                     <plist version=\"1.0\"><dict>\
                     <key>Label</key><string>{LABEL}</string>\
                     <key>ProgramArguments</key><array>{args}</array>\
                     <key>RunAtLoad</key><true/>\
                     <key>ProcessType</key><string>Interactive</string>\
                     </dict></plist>\n"
                ),
            )?;
        } else if path.exists() {
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "KCalendar";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg(args: &[&str]) -> std::io::Result<std::process::Output> {
        Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    }

    pub fn is_enabled() -> bool {
        reg(&["query", RUN_KEY, "/v", VALUE]).is_ok_and(|o| o.status.success())
    }

    pub fn set(enabled: bool) -> Result<()> {
        let out = if enabled {
            let cmd = command()?;
            let line = format!("\"{}\" {}", cmd[0], cmd[1]);
            reg(&[
                "add", RUN_KEY, "/v", VALUE, "/t", "REG_SZ", "/d", &line, "/f",
            ])?
        } else {
            if !is_enabled() {
                return Ok(());
            }
            reg(&["delete", RUN_KEY, "/v", VALUE, "/f"])?
        };
        anyhow::ensure!(
            out.status.success(),
            "reg.exe: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_quotes_paths_with_spaces() {
        let cmd = vec![
            "/home/me/My Apps/kcalendar".to_string(),
            BACKGROUND_ARG.to_string(),
        ];
        let entry = desktop_entry(&cmd);
        assert!(entry.contains("Exec=\"/home/me/My Apps/kcalendar\" --background\n"));
        assert_eq!(
            desktop_entry(&["/usr/bin/kcalendar".into(), BACKGROUND_ARG.into()])
                .lines()
                .find(|l| l.starts_with("Exec=")),
            Some("Exec=/usr/bin/kcalendar --background")
        );
        assert_eq!(
            desktop_file(Path::new("/x")),
            PathBuf::from("/x/autostart/kcalendar.desktop")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_appimage_starts_itself_not_its_mount() {
        let mounted = PathBuf::from("/tmp/.mount_kCalenAbc/usr/bin/kcalendar");
        let file = PathBuf::from("/home/me/Apps/kCalendar-x86_64.AppImage");
        assert_eq!(program(mounted.clone(), Some(file.clone())), file);
        assert_eq!(program(mounted.clone(), None), mounted);
        assert_eq!(program(mounted.clone(), Some("relative".into())), mounted);
    }
}
