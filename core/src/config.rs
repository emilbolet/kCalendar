//! Paths and the API base URL. The token: see [`crate::secrets`].
//!
//! Environment overrides (used by tests and `make run-mock`):
//! - `KCALENDAR_API_BASE`  API root, default `https://api.infomaniak.com`
//! - `KCALENDAR_TOKEN`     API token, used instead of the saved one (see `secrets`)
//! - `KCALENDAR_DATA_DIR`  folder for the database instead of the per-user default

use std::path::PathBuf;

use anyhow::{anyhow, Result};

pub const DEFAULT_API_BASE: &str = "https://api.infomaniak.com";

/// The API root without a trailing slash.
pub fn api_base() -> String {
    std::env::var("KCALENDAR_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
        .trim_end_matches('/')
        .to_string()
}

pub struct Paths {
    pub data: PathBuf,
    pub config: PathBuf,
}

impl Paths {
    /// Per-user folders: `kcalendar`, apart from the Python app's `calendula` (and the
    /// `calendula-rs` of this app before it was renamed, left alone).
    pub fn new() -> Result<Self> {
        let dirs = directories::ProjectDirs::from("org", "kcalendar", "kcalendar")
            .ok_or_else(|| anyhow!("no home folder found"))?;
        let data = std::env::var_os("KCALENDAR_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs.data_dir().to_path_buf());
        Ok(Self {
            data,
            config: dirs.config_dir().to_path_buf(),
        })
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("kcalendar.sqlite3")
    }
}
