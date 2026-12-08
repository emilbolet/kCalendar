//! The "new version" notice in the status line, and a notification once per version.
//!
//! While the preference is on, a check runs 30 s after the start and then every hour; it asks
//! GitHub only when `update::CHECK_EVERY` has passed since the last answer (`update::due`), or at
//! once from Settings' "Check now" (`check_now`). The answer is kept in the store, so the notice
//! shows at once at the next start, also offline. The check runs on a thread of its own and hops
//! back with `invoke_update_refresh`; `on_change` listeners (the Settings window) hear of it then.
//!
//! "Update now" (when this installation can update itself and a release key is built in, see
//! `selfupdate`): download, verify and install on a thread, then start the new version with
//! `--after-update` and quit. The new one waits until this one has let go of the instance socket.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local};

use kcalendar_core::selfupdate::{self, Plan};
use kcalendar_core::settings::Settings;
use kcalendar_core::store::Store;
use kcalendar_core::update::{self, Available};
use kcalendar_core::VERSION;
use slint::ComponentHandle;

use crate::AppWindow;

#[derive(Clone)]
pub struct Updates {
    store: Arc<Store>,
    settings: Rc<RefCell<Settings>>,
    ui: slint::Weak<AppWindow>,
    /// A check is running.
    busy: Arc<AtomicBool>,
    /// The last check failed (offline, GitHub's answer): its words, until one succeeds.
    error: Arc<Mutex<Option<String>>>,
    listeners: Listeners,
}

/// Who hears of a change (`Updates::on_change`).
type Listeners = Rc<RefCell<Vec<Box<dyn Fn()>>>>;

/// What the Settings window's Updates page shows.
pub struct Status {
    pub available: Option<Available>,
    pub can_install: bool,
    pub checking: bool,
    /// "Update now" is downloading / installing.
    pub installing: bool,
    /// The last check's or install's error.
    pub error: Option<String>,
    pub checked_at: Option<i64>,
    pub install: update::Install,
}

impl Updates {
    /// Wires the notice's links and starts the checks. Keep the returned timer alive.
    pub fn start(
        ui: &AppWindow,
        store: Arc<Store>,
        settings: Rc<RefCell<Settings>>,
    ) -> (Updates, slint::Timer) {
        let this = Updates {
            store,
            settings,
            ui: ui.as_weak(),
            busy: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
            listeners: Rc::new(RefCell::new(Vec::new())),
        };
        ui.on_update_refresh({
            let this = this.clone();
            move || this.refresh()
        });
        ui.on_update_download({
            let this = this.clone();
            move || this.download()
        });
        ui.on_update_notes({
            let this = this.clone();
            move || this.notes()
        });
        ui.on_update_install({
            let this = this.clone();
            move || this.install()
        });
        ui.on_update_dismiss({
            let this = this.clone();
            move || {
                if let Some(a) = this.available() {
                    let _ = this.store.set_meta(update::META_DISMISSED, &a.version);
                }
                this.refresh();
            }
        });
        this.refresh();

        slint::Timer::single_shot(Duration::from_secs(30), {
            let this = this.clone();
            move || this.check(false)
        });
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(3600), {
            let this = this.clone();
            move || this.check(false)
        });
        (this, timer)
    }

    /// The newer version found last, if it is still newer than this one.
    fn available(&self) -> Option<Available> {
        let json = self.store.meta(update::META_AVAILABLE).ok()??;
        let a: Available = serde_json::from_str(&json).ok()?;
        update::is_newer(&a.version, VERSION).then_some(a)
    }

    /// Shows or hides the notice; notifies once per version.
    pub fn refresh(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let shown = self
            .available()
            .filter(|_| self.settings.borrow().check_updates);
        if let Some(a) = &shown {
            if self
                .store
                .meta(update::META_NOTIFIED)
                .ok()
                .flatten()
                .as_deref()
                != Some(&a.version)
            {
                let _ = self.store.set_meta(update::META_NOTIFIED, &a.version);
                crate::notify::new_version(&a.version, &a.download);
            }
        }
        let dismissed = self.store.meta(update::META_DISMISSED).ok().flatten();
        let version = shown
            .filter(|a| dismissed.as_deref() != Some(&a.version))
            .map(|a| a.version)
            .unwrap_or_default();
        ui.set_update_version(version.into());
        ui.set_update_can_install(self.plan().is_some());
        for f in self.listeners.borrow().iter() {
            f();
        }
    }

    /// `f` runs after every change of what `status` gives (on the UI thread).
    pub fn on_change(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    pub fn status(&self) -> Status {
        let ui = self.ui.upgrade();
        let install_error = ui
            .as_ref()
            .map(|u| u.get_update_error().to_string())
            .filter(|e| !e.is_empty());
        Status {
            available: self.available(),
            can_install: self.plan().is_some(),
            checking: self.busy.load(Ordering::SeqCst),
            installing: ui.as_ref().is_some_and(|u| u.get_update_busy()),
            error: install_error.or_else(|| self.error.lock().ok().and_then(|e| e.clone())),
            checked_at: self
                .store
                .meta(update::META_CHECKED_AT)
                .ok()
                .flatten()
                .and_then(|s| s.parse().ok()),
            install: install(),
        }
    }

    /// "Check now": asks GitHub whether a check is due or not (the preference aside).
    pub fn check_now(&self) {
        self.check(true);
    }

    pub fn download(&self) {
        self.open(|a| &a.download);
    }

    pub fn notes(&self) {
        self.open(|a| &a.page);
    }

    /// What "Update now" would do, when this copy can update itself.
    fn plan(&self) -> Option<Plan> {
        let a = self.available()?;
        selfupdate::public_key()?;
        let exe = std::env::current_exe().ok()?;
        let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
        let kind = install();
        let target = selfupdate::target(kind, &exe, appimage.as_deref());
        selfupdate::plan(&a.release(), kind, std::env::consts::ARCH, target)
    }

    /// Downloads, verifies and installs on a thread; then restarts, or shows what went wrong.
    pub fn install(&self) {
        let (Some(plan), Some(pk), Some(ui)) =
            (self.plan(), selfupdate::public_key(), self.ui.upgrade())
        else {
            return;
        };
        if ui.get_update_busy() {
            return;
        }
        ui.set_update_busy(true);
        ui.set_update_error("".into());
        self.refresh();
        let weak = self.ui.clone();
        let spawned = std::thread::Builder::new()
            .name("update-install".into())
            .spawn(move || {
                let result = selfupdate::run(&plan, &pk).map_err(|e| format!("{e:#}"));
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    match result {
                        Ok(()) => restart(&ui, &plan),
                        Err(e) => {
                            log::error!("update to {} failed: {e}", plan.version);
                            ui.set_update_busy(false);
                            ui.set_update_error(format!("Update failed: {e}").into());
                        }
                    }
                    ui.invoke_update_refresh();
                });
            });
        if let Err(e) = spawned {
            ui.set_update_busy(false);
            ui.set_update_error(format!("Update failed: {e}").into());
            self.refresh();
        }
    }

    fn open(&self, which: impl Fn(&Available) -> &String) {
        if let Some(a) = self.available() {
            if let Err(e) = open::that_detached(which(&a)) {
                log::error!("cannot open {}: {e}", which(&a));
            }
        }
    }

    /// Asks GitHub when the preference is on and a check is due, or at once with `force`; off the
    /// UI thread.
    pub fn check(&self, force: bool) {
        if !force && !self.settings.borrow().check_updates {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let last = self
            .store
            .meta(update::META_CHECKED_AT)
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok());
        if !(force || update::due(last, now)) || self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.refresh();
        let (store, busy, ui, error) = (
            self.store.clone(),
            self.busy.clone(),
            self.ui.clone(),
            self.error.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                match update::fetch(&update::url()) {
                    Ok(release) => {
                        let found = update::is_newer(&release.version, VERSION).then(|| {
                            update::available(&release, install(), std::env::consts::ARCH)
                        });
                        log::info!(
                            "latest release {}{}",
                            release.version,
                            if found.is_some() { " (newer)" } else { "" }
                        );
                        let json = found
                            .map(|a| serde_json::to_string(&a).unwrap_or_default())
                            .unwrap_or_default();
                        let _ = store.set_meta(update::META_AVAILABLE, &json);
                        let _ = store.set_meta(update::META_CHECKED_AT, &now.to_string());
                        if let Ok(mut e) = error.lock() {
                            *e = None;
                        }
                    }
                    // offline: tried again within the hour
                    Err(e) => {
                        log::warn!("update check: {e:#}");
                        if let Ok(mut slot) = error.lock() {
                            // the details are in the log
                            *slot = Some(
                                "Could not ask GitHub for the latest version. Are you online?"
                                    .into(),
                            );
                        }
                    }
                }
                busy.store(false, Ordering::SeqCst);
                let _ = ui.upgrade_in_event_loop(|ui| ui.invoke_update_refresh());
            });
        if let Err(e) = spawned {
            self.busy.store(false, Ordering::SeqCst);
            log::warn!("cannot start the update check: {e}");
        }
    }
}

/// The Updates page's line: (words, an error?). `latest`: this version, when no newer one is known.
pub fn status_words(st: &Status, version: &str) -> (String, bool) {
    if let Some(e) = &st.error {
        return (e.clone(), true);
    }
    if st.installing {
        if let Some(a) = &st.available {
            return (format!("Updating to kCalendar {}…", a.version), false);
        }
    }
    match (&st.available, st.checked_at) {
        (Some(a), _) if st.can_install => (format!("kCalendar {} is available.", a.version), false),
        (Some(a), _) if st.install == update::Install::Deb => (
            format!(
                "kCalendar {} is available: it comes with your system's software updates.",
                a.version
            ),
            false,
        ),
        (Some(a), _) => (
            format!(
                "kCalendar {} is available: download it to update.",
                a.version
            ),
            false,
        ),
        (None, Some(_)) => (format!("kCalendar {version} is the latest version."), false),
        (None, None) => (String::new(), false),
    }
}

/// "Last checked today at 09:12" / "yesterday at" / "on 6 Dec 2026 at", in local time.
pub fn checked_words(checked_at: Option<i64>, now: DateTime<Local>) -> String {
    let Some(t) = checked_at.and_then(|t| DateTime::from_timestamp(t, 0)) else {
        return String::new();
    };
    let t = t.with_timezone(&Local);
    let days = (now.date_naive() - t.date_naive()).num_days();
    let day = match days {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        _ => format!("on {}", t.format("%-d %b %Y")),
    };
    format!("Last checked {day} at {}", t.format("%H:%M"))
}

/// How a copy installed this way gets new versions, in words.
pub fn how_words(install: update::Install) -> &'static str {
    use update::Install::*;
    match install {
        WindowsSetup => "Installed with the Windows installer: Update now downloads the new installer and runs it.",
        WindowsZip => "Unpacked from the Windows zip: Update now replaces kcalendar.exe in its folder.",
        AppImage => "Running as an AppImage: Update now replaces the AppImage file.",
        Deb => "Installed from the .deb: new versions come with your system's software updates (kCalendar's APT repository).",
        MacApp => "Installed as a macOS app: Update now replaces kCalendar.app.",
        Other => "Built from source or started from an unknown place: new versions are on the release page.",
    }
}

/// How this copy was installed, for the download that replaces it.
fn install() -> update::Install {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::new());
    update::install_kind(
        std::env::consts::OS,
        std::env::var_os("APPIMAGE").is_some(),
        &exe,
    )
}

/// Starts the version just installed and quits this one.
fn restart(ui: &AppWindow, plan: &Plan) {
    let program = selfupdate::restart_command(plan.install, &plan.target);
    log::info!(
        "kCalendar {} installed, starting {}",
        plan.version,
        program.display()
    );
    match std::process::Command::new(&program)
        .arg(crate::AFTER_UPDATE_ARG)
        .spawn()
    {
        Ok(_) => {
            let _ = slint::quit_event_loop();
        }
        Err(e) => {
            log::error!("cannot start {}: {e}", program.display());
            ui.set_update_busy(false);
            ui.set_update_error(
                format!(
                    "kCalendar {} is installed: quit and start kCalendar again.",
                    plan.version
                )
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn status(available: Option<&str>, checked: Option<i64>) -> Status {
        Status {
            available: available.map(|v| Available {
                version: v.into(),
                download: "https://example.org/d".into(),
                page: "https://example.org/p".into(),
                assets: Vec::new(),
            }),
            can_install: false,
            checking: false,
            installing: false,
            error: None,
            checked_at: checked,
            install: update::Install::WindowsSetup,
        }
    }

    #[test]
    fn words_for_the_updates_page() {
        assert_eq!(
            status_words(&status(None, None), "0.10.0"),
            (String::new(), false)
        );
        assert_eq!(
            status_words(&status(None, Some(1)), "0.10.0").0,
            "kCalendar 0.10.0 is the latest version."
        );
        let mut st = status(Some("0.11.0"), Some(1));
        st.can_install = true;
        assert_eq!(
            status_words(&st, "0.10.0").0,
            "kCalendar 0.11.0 is available."
        );
        st.can_install = false;
        assert!(status_words(&st, "0.10.0").0.contains("download it"));
        st.install = update::Install::Deb;
        assert!(status_words(&st, "0.10.0").0.contains("software updates"));
        st.error = Some("offline".into());
        assert_eq!(status_words(&st, "0.10.0"), ("offline".into(), true));
    }

    #[test]
    fn when_it_was_checked() {
        let now = Local.with_ymd_and_hms(2026, 12, 8, 15, 0, 0).unwrap();
        let at = |d, h, m| {
            Local
                .with_ymd_and_hms(2026, 12, d, h, m, 0)
                .unwrap()
                .timestamp()
        };
        assert_eq!(checked_words(None, now), "");
        assert_eq!(
            checked_words(Some(at(8, 9, 5)), now),
            "Last checked today at 09:05"
        );
        assert_eq!(
            checked_words(Some(at(7, 23, 0)), now),
            "Last checked yesterday at 23:00"
        );
        assert_eq!(
            checked_words(Some(at(5, 8, 0)), now),
            "Last checked on 5 Dec 2026 at 08:00"
        );
    }
}
