//! Settings → Account: who kCalendar is connected as, and the token: a pasted one is checked against
//! the API (off the UI thread) and saved, or the saved one forgotten; then main.rs hears that the
//! token changed (`on_change`).

use std::rc::Rc;
use std::sync::Arc;

use kcalendar_core::api::{check_account, InfomaniakApi, TOKEN_SCOPES};
use kcalendar_core::model::Profile;
use kcalendar_core::secrets::{Saved, Secrets};
use kcalendar_core::store::Store;
use slint::ComponentHandle;

use crate::SettingsWindow;

/// 0 nothing yet, 1 checking, 2 connected, 3 error (as `state` in settings.slint).
const IDLE: i32 = 0;
const CHECKING: i32 = 1;
const CONNECTED: i32 = 2;
const FAILED: i32 = 3;

#[derive(Clone)]
pub struct Account {
    secrets: Arc<Secrets>,
    store: Arc<Store>,
    api_base: String,
    /// The saved token changed (connected or forgotten): read `secrets.token()` again.
    on_change: Rc<dyn Fn()>,
}

/// The line at the top of the page: who, from the profile the last sync read.
pub fn who_words(has_token: bool, profile: Option<&Profile>) -> String {
    if !has_token {
        return "Not connected".into();
    }
    match profile {
        Some(p) if !p.name.is_empty() && !p.email.is_empty() && p.name != p.email => {
            format!("Connected as {} ({})", p.name, p.email)
        }
        Some(p) if !p.email.is_empty() => format!("Connected as {}", p.email),
        Some(p) if !p.name.is_empty() => format!("Connected as {}", p.name),
        _ => "Connected".into(),
    }
}

impl Account {
    pub fn new(
        secrets: Arc<Secrets>,
        store: Arc<Store>,
        api_base: String,
        on_change: Rc<dyn Fn()>,
    ) -> Account {
        Account {
            secrets,
            store,
            api_base,
            on_change,
        }
    }

    /// Fills the page when the window opens (a check under way is left alone).
    pub fn show(&self, w: &SettingsWindow) {
        if w.get_state() != CHECKING {
            w.set_state(IDLE);
            w.set_message("".into());
            w.set_token("".into());
        }
        self.show_who(w);
    }

    fn show_who(&self, w: &SettingsWindow) {
        let has_token = self.secrets.token().is_some();
        let profile = self.store.profile().ok().flatten();
        w.set_connected(has_token);
        w.set_account_who(who_words(has_token, profile.as_ref()).into());
        w.set_has_saved(self.secrets.saved().is_some());
    }

    pub fn wire(&self, w: &SettingsWindow) {
        w.set_scopes(TOKEN_SCOPES.into());
        w.set_place(self.secrets.place().into());
        w.set_from_env(self.secrets.from_env());

        w.on_forget({
            let (weak, this) = (w.as_weak(), self.clone());
            move || {
                this.secrets.forget();
                (this.on_change)();
                if let Some(w) = weak.upgrade() {
                    this.show_who(&w);
                    w.set_state(IDLE);
                    w.set_message("The saved token is removed from this computer.".into());
                }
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
                (this.on_change)();
                this.show_who(&w);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who() {
        let p = |name: &str, email: &str| Profile {
            name: name.into(),
            email: email.into(),
        };
        assert_eq!(who_words(false, Some(&p("Ann", "a@x.ch"))), "Not connected");
        assert_eq!(who_words(true, None), "Connected");
        assert_eq!(
            who_words(true, Some(&p("Ann", "a@x.ch"))),
            "Connected as Ann (a@x.ch)"
        );
        assert_eq!(
            who_words(true, Some(&p("", "a@x.ch"))),
            "Connected as a@x.ch"
        );
        assert_eq!(
            who_words(true, Some(&p("a@x.ch", "a@x.ch"))),
            "Connected as a@x.ch"
        );
    }
}
