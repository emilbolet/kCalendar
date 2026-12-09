//! Desktop notifications for reminders (notify-rust).
//!
//! Linux / BSD (freedesktop notifications over D-Bus): "Join kMeet" and "Open" buttons; a click on
//! the notification itself opens the day too. Windows / macOS: a plain notification for now.
//! Each notification waits for its answer on a thread of its own; "Open" hops to the UI thread.

use kcalendar_core::reminders::Due;

use crate::AppWindow;

/// Shows `due` without blocking the UI thread.
pub fn show(due: Due, ui: slint::Weak<AppWindow>) {
    let spawned = std::thread::Builder::new()
        .name("notification".into())
        .spawn(move || {
            if let Err(e) = show_blocking(&due, ui) {
                log::warn!("cannot show the reminder for event {}: {e}", due.local_id);
            }
        });
    if let Err(e) = spawned {
        log::warn!("cannot start a notification thread: {e}");
    }
}

fn base(due: &Due) -> notify_rust::Notification {
    let mut n = notify_rust::Notification::new();
    n.appname("kCalendar")
        .summary(&due.title)
        .icon("x-office-calendar");
    #[cfg(windows)]
    use_app_id(&mut n);
    n
}

/// Windows names a toast's sender by its AppUserModelID. Without one notify-rust borrows
/// PowerShell's, and reminders read "Windows PowerShell". Ours is registered under HKCU (display
/// name + icon), which needs no installer. If that fails, the PowerShell name stays: an
/// unregistered ID may make Windows drop the toast.
#[cfg(windows)]
fn use_app_id(n: &mut notify_rust::Notification) {
    static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    const APP_ID: &str = "org.kcalendar.KCalendar";
    let ok = *REGISTERED.get_or_init(|| match register_app_id(APP_ID) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("cannot register the notification identity: {e}");
            false
        }
    });
    if ok {
        n.app_id(APP_ID);
    }
}

#[cfg(windows)]
fn register_app_id(id: &str) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let paths = kcalendar_core::config::Paths::new()?;
    std::fs::create_dir_all(&paths.data)?;
    let icon = paths.data.join("kcalendar.ico");
    std::fs::write(
        &icon,
        include_bytes!("../../packaging/windows/kcalendar.ico"),
    )?;
    let key = format!(r"HKCU\Software\Classes\AppUserModelId\{id}");
    for (name, value) in [
        ("DisplayName", "kCalendar".to_string()),
        ("IconUri", icon.display().to_string()),
    ] {
        let out = std::process::Command::new("reg")
            .args(["add", &key, "/v", name, "/t", "REG_SZ", "/d", &value, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "reg.exe: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn show_blocking(due: &Due, ui: slint::Weak<AppWindow>) -> Result<(), notify_rust::error::Error> {
    use chrono::Datelike;
    let mut n = base(due);
    // the body may be read as markup by the notification server
    n.body(
        &due.body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"),
    );
    if due.meet_url.is_some() {
        n.action("join", "Join kMeet");
    }
    n.action("default", "Open");
    let handle = n.show()?;
    let (url, day) = (due.meet_url.clone(), due.day);
    handle.wait_for_action(move |action| match action {
        "join" => {
            if let Some(url) = url.as_deref().and_then(kcalendar_core::model::meet_link) {
                if let Err(e) = open::that_detached(url) {
                    log::error!("cannot open the kMeet link: {e}");
                }
            }
        }
        "default" => {
            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.invoke_reveal_day(day.year(), day.month() as i32, day.day() as i32)
            });
        }
        _ => {} // closed
    });
    Ok(())
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn show_blocking(due: &Due, _ui: slint::Weak<AppWindow>) -> Result<(), notify_rust::error::Error> {
    let mut n = base(due);
    n.body(&due.body);
    n.show().map(|_| ())
}

/// "kCalendar X is available", once per version (`update.rs` keeps track). On Linux a
/// Download button opens `download`.
pub fn new_version(version: &str, download: &str) {
    let (version, download) = (version.to_string(), download.to_string());
    let spawned = std::thread::Builder::new()
        .name("notification".into())
        .spawn(move || {
            let mut n = notify_rust::Notification::new();
            n.appname("kCalendar")
                .summary(&format!("kCalendar {version} is available"))
                .body("Download it from the link in kCalendar's status line.")
                .icon("x-office-calendar");
            #[cfg(windows)]
            use_app_id(&mut n);
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                n.action("download", "Download");
                match n.show() {
                    Ok(handle) => handle.wait_for_action(|action| {
                        if action == "download" {
                            if let Err(e) = open::that_detached(&download) {
                                log::error!("cannot open {download}: {e}");
                            }
                        }
                    }),
                    Err(e) => log::warn!("cannot show the new-version notification: {e}"),
                }
            }
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            {
                let _ = &download;
                if let Err(e) = n.show() {
                    log::warn!("cannot show the new-version notification: {e}");
                }
            }
        });
    if let Err(e) = spawned {
        log::warn!("cannot start a notification thread: {e}");
    }
}
