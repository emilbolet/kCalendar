//! Everything in Calendula that does not need a UI: the Infomaniak API client, the event model, the local
//! SQLite store and the sync engine. The app crate only talks to [`store::Store`] and
//! [`sync::SyncEngine`]; it never calls the API itself.

pub mod api;
pub mod config;
pub mod model;
pub mod recur;
pub mod reminders;
pub mod secrets;
pub mod store;
pub mod sync;

pub const APP_ID: &str = "org.calendula.Calendula";
pub const APP_NAME: &str = "Calendula";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
