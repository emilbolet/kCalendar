//! The "Connect Infomaniak" window: checks a pasted token against the API (off the UI thread), saves
//! it, and tells main.rs that the token changed. One window, kept and reused.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use kcalendar_core::api::{check_account, InfomaniakApi, TOKEN_SCOPES};
use kcalendar_core::secrets::{Saved, Secrets};
use slint::ComponentHandle;

use crate::AccountWindow;

/// 0 nothing yet, 1 checking, 2 connected, 3 error (as `state` in account.slint).
const IDLE: i32 = 0;
const CHECKING: i32 = 1;
const CONNECTED: i32 = 2;
const FAILED: i32 = 3;

#[derive(Clone)]
pub struct Account {
    secrets: Arc<Secrets>,
    api_base: String,
    window: Rc<RefCell<Option<AccountWindow>>>,
    /// The saved token changed (connected or forgotten): read `secrets.token()` again.
    on_change: Rc<dyn Fn()>,
}

impl Account {
    pub fn new(secrets: Arc<Secrets>, api_base: String, on_change: Rc<dyn Fn()>) -> Account {
        Account {
            secrets,
            api_base,
            window: Rc::new(RefCell::new(None)),
            on_change,
        }
    }

    pub fn open(&self) -> Result<()> {
        if self.window.borrow().is_none() {
            *self.window.borrow_mut() = Some(self.build()?);
        }
        let slot = self.window.borrow();
        let w = slot.as_ref().expect("just made");
        if w.get_state() != CHECKING {
            w.set_state(IDLE);
            w.set_message("".into());
            w.set_token("".into());
        }
        w.set_has_saved(self.secrets.saved().is_some());
        w.show()?;
        Ok(())
    }

    fn build(&self) -> Result<AccountWindow> {
        let w = AccountWindow::new()?;
        w.set_scopes(TOKEN_SCOPES.into());
        w.set_place(self.secrets.place().into());
        w.set_from_env(self.secrets.from_env());

        w.on_open_url(|url| {
            if let Err(e) = open::that_detached(url.as_str()) {
                log::error!("cannot open {url}: {e}");
            }
        });
        w.on_cancel({
            let weak = w.as_weak();
            move || {
                if let Some(w) = weak.upgrade() {
                    let _ = w.hide();
                }
            }
        });
        w.on_forget({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                this.secrets.forget();
                if let Some(w) = weak.upgrade() {
                    w.set_has_saved(false);
                    w.set_state(IDLE);
                    w.set_message("The saved token is removed from this computer.".into());
                }
                (this.on_change)();
            }
        });
        w.on_connect({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                if w.get_state() == CHECKING {
                    return;
                }
                let token = w.get_token().trim().to_string();
                if token.is_empty() {
                    w.set_state(FAILED);
                    w.set_message("Paste a token first.".into());
                    return;
                }
                w.set_state(CHECKING);
                w.set_message("Checking the token with Infomaniak…".into());
                let (secrets, base, weak) = (this.secrets.clone(), this.api_base.clone(), w.as_weak());
                // the check and the keyring write both block: not on the UI thread
                std::thread::spawn(move || {
                    let (ok, msg) = match check_account(&InfomaniakApi::new(base, token.as_str())) {
                        Ok(m) => match secrets.save(&token) {
                            Ok(Saved::Keyring) => (true, m),
                            Ok(Saved::File) => (
                                true,
                                format!("{m} There is no keyring, so the token is kept in a private file."),
                            ),
                            Err(e) => (false, format!("{m} But it could not be saved: {e:#}")),
                        },
                        Err(m) => (false, m),
                    };
                    let _ = weak.upgrade_in_event_loop(move |w| w.invoke_checked(ok, msg.into()));
                });
            }
        });
        // back on the UI thread with the result
        w.on_checked({
            let (weak, this) = (w.as_weak(), self.clone());
            move |ok, msg| {
                let Some(w) = weak.upgrade() else { return };
                w.set_message(msg);
                if !ok {
                    w.set_state(FAILED);
                    return;
                }
                w.set_state(CONNECTED);
                w.set_token("".into());
                w.set_has_saved(true);
                (this.on_change)();
                let weak = w.as_weak();
                slint::Timer::single_shot(Duration::from_millis(1500), move || {
                    if let Some(w) = weak.upgrade() {
                        if w.get_state() == CONNECTED {
                            let _ = w.hide();
                        }
                    }
                });
            }
        });
        Ok(w)
    }
}
