//! Everything in kCalendar that does not need a UI: the Infomaniak API client, the event model, the local
//! SQLite store and the sync engine. The app crate only talks to [`store::Store`] and
//! [`sync::SyncEngine`]; it never calls the API itself.

pub mod api;
pub mod config;
pub mod model;
pub mod probe;
pub mod recur;
pub mod reminders;
pub mod secrets;
pub mod selfupdate;
pub mod settings;
pub mod store;
pub mod sync;
pub mod task;
pub mod update;

pub const APP_ID: &str = "org.kcalendar.KCalendar";
pub const APP_NAME: &str = "kCalendar";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
