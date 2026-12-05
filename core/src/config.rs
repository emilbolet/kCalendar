//! Paths, API base URL and token lookup.
//!
//! Environment overrides (used by tests and `make run-mock`):
//! - `CALENDULA_API_BASE`  API root, default `https://api.infomaniak.com`
//! - `CALENDULA_TOKEN`     API token (until the keyring backends exist, this is the only source)
//! - `CALENDULA_DATA_DIR`  folder for the database instead of the per-user default

use std::path::PathBuf;

use anyhow::{anyhow, Result};

pub const DEFAULT_API_BASE: &str = "https://api.infomaniak.com";

/// The API root without a trailing slash.
pub fn api_base() -> String {
    std::env::var("CALENDULA_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// The API token, if one is configured. Never log or print it.
pub fn token() -> Option<String> {
    std::env::var("CALENDULA_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

pub struct Paths {
    pub data: PathBuf,
    pub config: PathBuf,
}

impl Paths {
    /// Per-user folders. While the Python app is still the one people use, the folder is called
    /// `calendula-rs` so the two never share (and break) each other's database.
    pub fn new() -> Result<Self> {
        let dirs = directories::ProjectDirs::from("org", "calendula", "calendula-rs")
            .ok_or_else(|| anyhow!("no home folder found"))?;
        let data = std::env::var_os("CALENDULA_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs.data_dir().to_path_buf());
        Ok(Self {
            data,
            config: dirs.config_dir().to_path_buf(),
        })
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("calendula.sqlite3")
    }
}
