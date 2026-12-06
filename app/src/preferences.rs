//! The Preferences window. Every change is saved at once and handed to the app through `on_change`
//! (the sync interval to the engine, the tray's checkmark). One window, kept and reused.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use anyhow::Result;
use kcalendar_core::reminders;
use kcalendar_core::settings::{Settings, SYNC_MINUTES_MAX, SYNC_MINUTES_MIN};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::PreferencesWindow;

#[derive(Clone)]
pub struct Preferences {
    settings: Rc<RefCell<Settings>>,
    file: PathBuf,
    /// Whether "keep running" can work here (a tray icon, or Linux where a second start shows it).
    can_keep_running: bool,
    window: Rc<RefCell<Option<PreferencesWindow>>>,
    /// Something changed (settings or start at login): apply it.
    on_change: Rc<dyn Fn()>,
    on_account: Rc<dyn Fn()>,
}

/// The default-reminder choices: (minutes, label).
fn choices() -> Vec<(i32, &'static str)> {
    reminders::default_choices().collect()
}

impl Preferences {
    pub fn new(
        settings: Rc<RefCell<Settings>>,
        file: PathBuf,
        can_keep_running: bool,
        on_change: Rc<dyn Fn()>,
        on_account: Rc<dyn Fn()>,
    ) -> Preferences {
        Preferences {
            settings,
            file,
            can_keep_running,
            window: Rc::new(RefCell::new(None)),
            on_change,
            on_account,
        }
    }

    pub fn open(&self) -> Result<()> {
        if self.window.borrow().is_none() {
            *self.window.borrow_mut() = Some(self.build()?);
        }
        let slot = self.window.borrow();
        let w = slot.as_ref().expect("just made");
        let s = self.settings.borrow().clone();
        let mut options = choices();
        if !options.iter().any(|(m, _)| *m == s.default_reminder) {
            // a value set by hand in settings.json: keep it as a choice
            options.push((s.default_reminder, ""));
        }
        let labels: Vec<SharedString> = options
            .iter()
            .map(|(m, _)| reminders::label(Some(*m)).into())
            .collect();
        w.set_reminder_options(ModelRc::new(VecModel::from(labels)));
        w.set_reminder_index(
            options
                .iter()
                .position(|(m, _)| *m == s.default_reminder)
                .unwrap_or(0) as i32,
        );
        w.set_sync_minutes(s.sync_minutes as i32);
        w.set_keep_running(s.keep_running && self.can_keep_running);
        w.set_can_keep_running(self.can_keep_running);
        w.set_start_at_login(crate::autostart::is_enabled());
        w.set_check_updates(s.check_updates);
        w.set_error("".into());
        w.show()?;
        Ok(())
    }

    /// Changes the settings, saves them and tells the app.
    fn change(&self, f: impl FnOnce(&mut Settings)) {
        {
            let mut s = self.settings.borrow_mut();
            f(&mut s);
            if let Err(e) = s.save(&self.file) {
                log::error!("cannot save the preferences: {e:#}");
            }
        }
        (self.on_change)();
    }

    fn build(&self) -> Result<PreferencesWindow> {
        let w = PreferencesWindow::new()?;
        w.on_reminder_changed({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                let i = w.get_reminder_index().max(0) as usize;
                // past the choices: the hand-set value, unchanged
                let current = this.settings.borrow().default_reminder;
                let minutes = choices().get(i).map(|(m, _)| *m).unwrap_or(current);
                this.change(|s| s.default_reminder = minutes);
            }
        });
        w.on_sync_minutes_changed({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                let m =
                    (w.get_sync_minutes().max(0) as u32).clamp(SYNC_MINUTES_MIN, SYNC_MINUTES_MAX);
                this.change(|s| s.sync_minutes = m);
            }
        });
        w.on_keep_running_changed({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                let on = w.get_keep_running();
                this.change(|s| s.keep_running = on);
            }
        });
        w.on_start_at_login_changed({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                let on = w.get_start_at_login();
                match crate::autostart::set(on) {
                    Ok(()) => w.set_error("".into()),
                    Err(e) => {
                        w.set_error(format!("Could not change the login item: {e:#}").into());
                        w.set_start_at_login(crate::autostart::is_enabled());
                    }
                }
                (this.on_change)();
            }
        });
        w.on_check_updates_changed({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                let on = w.get_check_updates();
                this.change(|s| s.check_updates = on);
            }
        });
        w.on_account({
            let this = self.clone();
            move || (this.on_account)()
        });
        w.on_done({
            let weak = w.as_weak();
            move || {
                if let Some(w) = weak.upgrade() {
                    let _ = w.hide();
                }
            }
        });
        Ok(w)
    }
}
