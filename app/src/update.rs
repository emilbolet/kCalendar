//! The "new version" notice in the status line, and a notification once per version.
//!
//! While the preference is on, a check runs 30 s after the start and then every hour; it asks
//! GitHub only when a day has passed since the last answer (`update::due`). The answer is kept in
//! the store, so the notice shows at once at the next start, also offline. The check runs on a
//! thread of its own and hops back with `invoke_update_refresh`.
//!
//! "Update now" (when this installation can update itself and a release key is built in, see
//! `selfupdate`): download, verify and install on a thread, then start the new version with
//! `--after-update` and quit. The new one waits until this one has let go of the instance socket.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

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
    busy: Arc<AtomicBool>,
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
        };
        ui.on_update_refresh({
            let this = this.clone();
            move || this.refresh()
        });
        ui.on_update_download({
            let this = this.clone();
            move || this.open(|a| &a.download)
        });
        ui.on_update_notes({
            let this = this.clone();
            move || this.open(|a| &a.page)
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
            move || this.check()
        });
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(3600), {
            let this = this.clone();
            move || this.check()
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
    fn install(&self) {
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
        let weak = self.ui.clone();
        let spawned = std::thread::Builder::new()
            .name("update-install".into())
            .spawn(move || {
                let result = selfupdate::run(&plan, &pk).map_err(|e| format!("{e:#}"));
                let _ = weak.upgrade_in_event_loop(move |ui| match result {
                    Ok(()) => restart(&ui, &plan),
                    Err(e) => {
                        log::error!("update to {} failed: {e}", plan.version);
                        ui.set_update_busy(false);
                        ui.set_update_error(format!("Update failed: {e}").into());
                    }
                });
            });
        if let Err(e) = spawned {
            ui.set_update_busy(false);
            ui.set_update_error(format!("Update failed: {e}").into());
        }
    }

    fn open(&self, which: impl Fn(&Available) -> &String) {
        if let Some(a) = self.available() {
            if let Err(e) = open::that_detached(which(&a)) {
                log::error!("cannot open {}: {e}", which(&a));
            }
        }
    }

    /// Asks GitHub when the preference is on and a day has passed; off the UI thread.
    pub fn check(&self) {
        if !self.settings.borrow().check_updates {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let last = self
            .store
            .meta(update::META_CHECKED_AT)
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok());
        if !update::due(last, now) || self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (store, busy, ui) = (self.store.clone(), self.busy.clone(), self.ui.clone());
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
                    }
                    // offline: tried again within the hour
                    Err(e) => log::warn!("update check: {e:#}"),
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
