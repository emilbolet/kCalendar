//! Preferences, kept as JSON in the config folder (`settings.json`). Missing or unreadable values
//! take their defaults, so an older or hand-edited file never stops the app.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::reminders;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Minutes before a timed event when its reminder is "Default"; `reminders::NO_REMINDER` = none.
    pub default_reminder: i32,
    /// Minutes between background syncs.
    pub sync_minutes: u32,
    /// Closing the window keeps kCalendar running (for reminders) where it can be found again.
    pub keep_running: bool,
    /// Calendars not shown (ids). Their events are still synced.
    pub hidden_calendars: Vec<i64>,
    /// The view shown last ("day", "work-week", "week", "month"), shown again at the next start.
    pub view: String,
    /// Done tasks are listed (and shown on their due day) too.
    pub show_done_tasks: bool,
    /// Ask GitHub once a day whether there is a newer kCalendar (`update`).
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_reminder: reminders::DEFAULT_MINUTES,
            sync_minutes: 5,
            keep_running: true,
            hidden_calendars: Vec::new(),
            view: "week".into(),
            show_done_tasks: false,
            check_updates: true,
        }
    }
}

pub const SYNC_MINUTES_MIN: u32 = 1;
pub const SYNC_MINUTES_MAX: u32 = 60;

impl Settings {
    pub fn file(config_dir: &Path) -> PathBuf {
        config_dir.join("settings.json")
    }

    /// The saved settings, or the defaults when there are none (or they cannot be read).
    pub fn load(path: &Path) -> Settings {
        let mut s: Settings = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log::warn!("{} not read, using defaults: {e}", path.display());
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        s.sync_minutes = s.sync_minutes.clamp(SYNC_MINUTES_MIN, SYNC_MINUTES_MAX);
        s
    }

    /// Written to a temporary file first, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    pub fn is_hidden(&self, calendar_id: i64) -> bool {
        self.hidden_calendars.contains(&calendar_id)
    }

    pub fn set_hidden(&mut self, calendar_id: i64, hidden: bool) {
        self.hidden_calendars.retain(|&c| c != calendar_id);
        if hidden {
            self.hidden_calendars.push(calendar_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_and_missing_fields_take_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = Settings::file(dir.path());
        assert_eq!(Settings::load(&path), Settings::default());

        std::fs::write(&path, r#"{"sync_minutes": 0, "unknown": 1}"#).unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.sync_minutes, SYNC_MINUTES_MIN, "clamped");
        assert_eq!(s.default_reminder, reminders::DEFAULT_MINUTES);

        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = Settings::file(&dir.path().join("sub"));
        let mut s = Settings {
            default_reminder: 30,
            view: "month".into(),
            ..Default::default()
        };
        s.set_hidden(7, true);
        s.set_hidden(8, true);
        s.set_hidden(7, false);
        s.save(&path).unwrap();
        let back = Settings::load(&path);
        assert_eq!(back, s);
        assert!(back.is_hidden(8) && !back.is_hidden(7));
    }
}
