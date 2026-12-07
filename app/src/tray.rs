//! The tray icon, so kCalendar can run on with its window closed (for reminders).
//!
//! Linux / BSD: a StatusNotifierItem over D-Bus (ksni), shown by KDE, Cinnamon, XFCE, and GNOME with
//! the AppIndicator extension. Windows: a notification-area icon (tray-icon). macOS: not yet (see
//! CLAUDE.md roadmap).
//! Linux: the menu runs on ksni's thread; everything that touches the UI hops to the UI thread.
//! Windows: the icon lives on the UI thread; a timer there reads the tray's event channels.

// Icon and send() are used by the Linux and Windows trays only until macOS gets one.
#![cfg_attr(
    not(any(all(unix, not(target_os = "macos")), windows)),
    allow(dead_code)
)]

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
    #[cfg(windows)]
    windows: windows::WinTray,
}

impl Tray {
    /// Start at login was switched elsewhere (Preferences): show it in the menu.
    pub fn refresh(&self) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.handle
            .update(|t| t.autostart = crate::autostart::is_enabled());
        #[cfg(windows)]
        self.windows.refresh();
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

#[cfg(windows)]
fn platform_start(ui: slint::Weak<AppWindow>, icon: Option<Icon>) -> Option<Tray> {
    match windows::WinTray::start(ui, icon) {
        Ok(windows) => Some(Tray { windows }),
        Err(e) => {
            log::info!("no tray icon: {e}");
            None
        }
    }
}

#[cfg(not(any(all(unix, not(target_os = "macos")), windows)))]
fn platform_start(_ui: slint::Weak<AppWindow>, _icon: Option<Icon>) -> Option<Tray> {
    None
}

#[cfg(windows)]
mod windows {
    use super::{send, Command, Icon};
    use crate::AppWindow;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    /// The icon, the "Start at login" item (to keep its check in step) and the timer that reads
    /// the tray's events. Dropping it removes the icon.
    pub struct WinTray {
        _icon: TrayIcon,
        autostart: CheckMenuItem,
        _timer: slint::Timer,
    }

    impl WinTray {
        pub fn start(ui: slint::Weak<AppWindow>, icon: Option<Icon>) -> Result<WinTray, String> {
            let icon = icon.ok_or("the app icon has no pixels")?;
            let rgba: Vec<u8> = icon
                .argb
                .chunks_exact(4)
                .flat_map(|p| [p[1], p[2], p[3], p[0]])
                .collect();
            let icon = tray_icon::Icon::from_rgba(rgba, icon.width as u32, icon.height as u32)
                .map_err(|e| e.to_string())?;

            let open = MenuItem::new("Open kCalendar", true, None);
            let new_event = MenuItem::new("New event", true, None);
            let sync = MenuItem::new("Sync now", true, None);
            let autostart =
                CheckMenuItem::new("Start at login", true, crate::autostart::is_enabled(), None);
            let quit = MenuItem::new("Quit", true, None);
            let menu = Menu::new();
            menu.append_items(&[
                &open,
                &new_event,
                &sync,
                &PredefinedMenuItem::separator(),
                &autostart,
                &PredefinedMenuItem::separator(),
                &quit,
            ])
            .map_err(|e| e.to_string())?;
            let commands: Vec<(MenuId, Command)> = vec![
                (open.id().clone(), Command::Open),
                (new_event.id().clone(), Command::NewEvent),
                (sync.id().clone(), Command::SyncNow),
                (quit.id().clone(), Command::Quit),
            ];

            let tray = TrayIconBuilder::new()
                .with_icon(icon)
                .with_tooltip("kCalendar: runs on for reminders. Click to open.")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()
                .map_err(|e| e.to_string())?;

            // The menu items are not Send, so no callbacks: the events wait in channels and this
            // timer, on the UI thread, passes them on.
            let autostart_id = autostart.id().clone();
            let check = autostart.clone();
            let timer = slint::Timer::default();
            timer.start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_millis(100),
                move || {
                    while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = e
                        {
                            send(&ui, Command::Open);
                        }
                    }
                    while let Ok(e) = MenuEvent::receiver().try_recv() {
                        if e.id == autostart_id {
                            // the click already flipped the check: make the setting match it,
                            // then show what is true
                            if let Err(err) = crate::autostart::set(check.is_checked()) {
                                log::error!("autostart: {err:#}");
                            }
                            check.set_checked(crate::autostart::is_enabled());
                        } else if let Some((_, cmd)) = commands.iter().find(|(id, _)| *id == e.id) {
                            send(&ui, *cmd);
                        }
                    }
                },
            );
            Ok(WinTray {
                _icon: tray,
                autostart,
                _timer: timer,
            })
        }

        /// Start at login was switched elsewhere (Preferences): show it in the menu.
        pub fn refresh(&self) {
            self.autostart.set_checked(crate::autostart::is_enabled());
        }
    }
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
