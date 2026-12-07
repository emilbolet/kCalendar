//! The Preferences window. Every change is saved at once and handed to the app through `on_change`
//! (the sync interval to the engine, the tray's checkmark). The account's default reminders go to
//! the store (`save_default_alarms`) and kSuite with the next sync. One window, kept and reused.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use kcalendar_core::reminders::MAX_ALARMS;
use kcalendar_core::settings::{Settings, SYNC_MINUTES_MAX, SYNC_MINUTES_MIN};
use kcalendar_core::store::Store;
use slint::ComponentHandle;

use crate::edit_window::{reminder_rows, strings};
use crate::editor::{alarms_of, AlarmField, ALARM_KINDS, ALARM_UNITS};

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
    store: Arc<Store>,
    /// Push the default reminders soon.
    request_sync: Rc<dyn Fn()>,
    /// The default reminder lines as typed.
    alarms: Rc<RefCell<Vec<AlarmField>>>,
}

impl Preferences {
    pub fn new(
        settings: Rc<RefCell<Settings>>,
        file: PathBuf,
        can_keep_running: bool,
        on_change: Rc<dyn Fn()>,
        on_account: Rc<dyn Fn()>,
        store: Arc<Store>,
        request_sync: Rc<dyn Fn()>,
    ) -> Preferences {
        Preferences {
            settings,
            file,
            can_keep_running,
            window: Rc::new(RefCell::new(None)),
            on_change,
            on_account,
            store,
            request_sync,
            alarms: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn open(&self) -> Result<()> {
        if self.window.borrow().is_none() {
            *self.window.borrow_mut() = Some(self.build()?);
        }
        let slot = self.window.borrow();
        let w = slot.as_ref().expect("just made");
        let s = self.settings.borrow().clone();
        w.set_sync_minutes(s.sync_minutes as i32);
        w.set_keep_running(s.keep_running && self.can_keep_running);
        w.set_can_keep_running(self.can_keep_running);
        w.set_start_at_login(crate::autostart::is_enabled());
        w.set_check_updates(s.check_updates);
        w.set_error("".into());
        let defaults = self.store.default_alarms().unwrap_or_else(|e| {
            log::error!("cannot read the default reminders: {e:#}");
            Vec::new()
        });
        *self.alarms.borrow_mut() = defaults.iter().map(AlarmField::from_alarm).collect();
        self.show_alarms(w);
        w.set_reminder_error("".into());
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

    /// The lines, after one came or went (typing changes only `alarms`: a new model would take the
    /// focus away).
    fn show_alarms(&self, w: &PreferencesWindow) {
        let fields = self.alarms.borrow();
        w.set_reminders(reminder_rows(&fields));
        w.set_can_add_reminder(fields.len() < MAX_ALARMS);
    }

    /// Saves the lines as the default reminders when they all read and differ from the saved ones.
    fn save_alarms(&self, w: &PreferencesWindow) {
        let read = alarms_of(&self.alarms.borrow());
        match read {
            Ok(alarms) => {
                w.set_reminder_error("".into());
                if self.store.default_alarms().ok().as_ref() == Some(&alarms) {
                    return;
                }
                match self.store.save_default_alarms(&alarms) {
                    Ok(()) => (self.request_sync)(),
                    Err(e) => log::error!("cannot save the default reminders: {e:#}"),
                }
            }
            Err(e) => w.set_reminder_error(e.into()),
        }
    }

    fn build(&self) -> Result<PreferencesWindow> {
        let w = PreferencesWindow::new()?;
        w.set_reminder_units(strings(ALARM_UNITS.iter().map(|(l, _)| l.to_string())));
        w.set_reminder_kinds(strings(ALARM_KINDS.iter().map(|l| l.to_string())));
        w.on_reminder_changed({
            let (weak, this) = (w.as_weak(), self.clone());
            move |i, number, unit, kind| {
                let Some(w) = weak.upgrade() else { return };
                if let Some(a) = this.alarms.borrow_mut().get_mut(i as usize) {
                    a.number = number.into();
                    a.unit = unit.max(0) as usize;
                    a.kind = kind.max(0) as usize;
                }
                this.save_alarms(&w);
            }
        });
        w.on_reminder_added({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                this.alarms.borrow_mut().push(AlarmField::new());
                this.show_alarms(&w);
                this.save_alarms(&w);
            }
        });
        w.on_reminder_removed({
            let (weak, this) = (w.as_weak(), self.clone());
            move |i| {
                let Some(w) = weak.upgrade() else { return };
                {
                    let mut a = this.alarms.borrow_mut();
                    if (i as usize) < a.len() {
                        a.remove(i as usize);
                    }
                }
                this.show_alarms(&w);
                this.save_alarms(&w);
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
