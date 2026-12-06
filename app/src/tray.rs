//! The tray icon, so kCalendar can run on with its window closed (for reminders).
//!
//! Linux / BSD: a StatusNotifierItem over D-Bus (ksni), shown by KDE, Cinnamon, XFCE, and GNOME with
//! the AppIndicator extension. Windows / macOS: not yet (see CLAUDE.md roadmap).
//! The menu runs on ksni's thread; everything that touches the UI hops to the UI thread.

// Icon and send() are used by the Linux tray only until Windows / macOS get one.
#![cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]

use crate::AppWindow;

/// What the tray asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Open,
    NewEvent,
    SyncNow,
    Quit,
}

/// Keeps the tray alive; dropping it removes the icon.
pub struct Tray {
    #[cfg(all(unix, not(target_os = "macos")))]
    handle: ksni::blocking::Handle<linux::CalTray>,
}

impl Tray {
    /// Start at login was switched elsewhere (Preferences): show it in the menu.
    pub fn refresh(&self) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.handle
            .update(|t| t.autostart = crate::autostart::is_enabled());
    }
}

/// Starts the tray icon. `None` when there is no tray to show it in.
pub fn start(ui: slint::Weak<AppWindow>, icon: Option<Icon>) -> Option<Tray> {
    platform_start(ui, icon)
}

/// The app icon as ARGB32 (network byte order), for trays that take pixels.
#[derive(Clone)]
pub struct Icon {
    pub width: i32,
    pub height: i32,
    pub argb: Vec<u8>,
}

impl Icon {
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Icon {
        let argb = rgba
            .chunks_exact(4)
            .flat_map(|p| [p[3], p[0], p[1], p[2]])
            .collect();
        Icon {
            width: width as i32,
            height: height as i32,
            argb,
        }
    }
}

fn send(ui: &slint::Weak<AppWindow>, cmd: Command) {
    let _ = ui.upgrade_in_event_loop(move |ui| ui.invoke_tray_command(cmd as i32));
}

impl Command {
    pub fn from_index(i: i32) -> Option<Command> {
        [
            Command::Open,
            Command::NewEvent,
            Command::SyncNow,
            Command::Quit,
        ]
        .get(i as usize)
        .copied()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_start(ui: slint::Weak<AppWindow>, icon: Option<Icon>) -> Option<Tray> {
    use ksni::blocking::TrayMethods;
    let tray = linux::CalTray {
        ui,
        icon,
        autostart: crate::autostart::is_enabled(),
    };
    match tray.spawn() {
        Ok(handle) => Some(Tray { handle }),
        Err(e) => {
            log::info!("no tray icon: {e}");
            None
        }
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn platform_start(_ui: slint::Weak<AppWindow>, _icon: Option<Icon>) -> Option<Tray> {
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
mod linux {
    use super::{send, Command, Icon};
    use crate::AppWindow;

    pub struct CalTray {
        pub ui: slint::Weak<AppWindow>,
        pub icon: Option<Icon>,
        pub autostart: bool,
    }

    impl ksni::Tray for CalTray {
        fn id(&self) -> String {
            "kcalendar".into()
        }
        fn title(&self) -> String {
            "kCalendar".into()
        }
        fn category(&self) -> ksni::Category {
            ksni::Category::ApplicationStatus
        }
        fn icon_name(&self) -> String {
            // trays take the name over the pixels: a theme icon only when the pixels are missing
            if self.icon.is_some() {
                String::new()
            } else {
                "x-office-calendar".into()
            }
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            self.icon
                .iter()
                .map(|i| ksni::Icon {
                    width: i.width,
                    height: i.height,
                    data: i.argb.clone(),
                })
                .collect()
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: "kCalendar".into(),
                description: "Runs on for reminders. Click to open.".into(),
                ..Default::default()
            }
        }
        // a left click
        fn activate(&mut self, _x: i32, _y: i32) {
            send(&self.ui, Command::Open);
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::*;
            let item = |label: &str, cmd: Command| -> ksni::MenuItem<Self> {
                StandardItem {
                    label: label.into(),
                    activate: Box::new(move |t: &mut Self| send(&t.ui, cmd)),
                    ..Default::default()
                }
                .into()
            };
            vec![
                item("Open kCalendar", Command::Open),
                item("New event", Command::NewEvent),
                item("Sync now", Command::SyncNow),
                MenuItem::Separator,
                CheckmarkItem {
                    label: "Start at login".into(),
                    checked: self.autostart,
                    activate: Box::new(|t: &mut Self| match crate::autostart::set(!t.autostart) {
                        Ok(()) => t.autostart = !t.autostart,
                        Err(e) => log::error!("autostart: {e:#}"),
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                item("Quit", Command::Quit),
            ]
        }
    }
}
