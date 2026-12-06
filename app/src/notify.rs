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
    n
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
            if let Some(url) = &url {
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
