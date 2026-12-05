//! The Infomaniak API token: from `CALENDULA_TOKEN`, else the system keyring, else a private file.
//!
//! The keyring entry is the one the Python app (calendual) uses, so a token saved there is found here:
//! - Linux etc.: Secret Service item with `xdg:schema = org.calendula.Token`, `account = default`
//!   (what libsecret writes for that schema)
//! - macOS: Keychain generic password, service `org.calendula.Token`, account `default`
//! - Windows: Credential Manager generic credential `org.calendula.Token`, user `default`, UTF-16
//!
//! Never log or print the token.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const SERVICE: &str = "org.calendula.Token";
pub const ACCOUNT: &str = "default";
pub const LABEL: &str = "Calendula – Infomaniak API token";

/// A place that can hold one secret. `get` is `Ok(None)` when there simply is none yet; `Err` means
/// the store is missing, locked or refused.
pub trait Backend: Send + Sync {
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, token: &str) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
    /// Where a saved token ends up, in words for the account dialog.
    fn place(&self) -> &'static str;
}

/// Where `save` put the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Keyring,
    File,
}

pub struct Secrets {
    backend: Box<dyn Backend>,
    fallback: PathBuf,
    /// `CALENDULA_TOKEN`, read once.
    env: Option<String>,
}

impl Secrets {
    /// The system keyring, with the fallback file in `config_dir`.
    pub fn new(config_dir: &Path) -> Secrets {
        Secrets::with_backend(Box::new(platform::Store), config_dir, env_token())
    }

    /// For `api_base`: the keyring for the real Infomaniak API; for any other server (the mock, a
    /// test) only a private file in `data_dir`, so a test token never replaces the real one.
    pub fn for_api(api_base: &str, config_dir: &Path, data_dir: &Path) -> Secrets {
        if api_base == crate::config::DEFAULT_API_BASE {
            Secrets::new(config_dir)
        } else {
            Secrets::with_backend(Box::new(NoKeyring), data_dir, env_token())
        }
    }

    pub fn with_backend(
        backend: Box<dyn Backend>,
        config_dir: &Path,
        env: Option<String>,
    ) -> Secrets {
        Secrets {
            backend,
            fallback: config_dir.join("token"),
            env,
        }
    }

    /// The token to use, if there is one.
    pub fn token(&self) -> Option<String> {
        self.env.clone().or_else(|| self.saved())
    }

    /// The saved token (keyring or file), ignoring `CALENDULA_TOKEN`.
    pub fn saved(&self) -> Option<String> {
        match self.backend.get() {
            Ok(Some(t)) if !t.trim().is_empty() => return Some(t.trim().to_string()),
            Ok(_) => {}
            Err(e) => log::warn!("keyring lookup failed: {e}"),
        }
        std::fs::read_to_string(&self.fallback)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    }

    /// Whether the token comes from `CALENDULA_TOKEN` (then saving one changes nothing).
    pub fn from_env(&self) -> bool {
        self.env.is_some()
    }

    /// Keeps `token` in the keyring, or in a file only this user can read when there is no keyring.
    pub fn save(&self, token: &str) -> Result<Saved> {
        let token = token.trim();
        match self.backend.set(token) {
            Ok(()) => {
                let _ = std::fs::remove_file(&self.fallback);
                return Ok(Saved::Keyring);
            }
            Err(e) => log::warn!("keyring store failed, using a private file: {e}"),
        }
        write_private(&self.fallback, token)?;
        Ok(Saved::File)
    }

    /// Removes the token from the keyring and the file.
    pub fn forget(&self) {
        if let Err(e) = self.backend.clear() {
            log::warn!("keyring clear failed: {e}");
        }
        let _ = std::fs::remove_file(&self.fallback);
    }

    pub fn place(&self) -> &'static str {
        self.backend.place()
    }
}

/// No keyring: everything goes to the private file.
struct NoKeyring;

impl Backend for NoKeyring {
    fn get(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn set(&self, _: &str) -> Result<(), String> {
        Err("not used for a test server".into())
    }
    fn clear(&self) -> Result<(), String> {
        Ok(())
    }
    fn place(&self) -> &'static str {
        "a private file in the data folder (test server, not the keyring)"
    }
}

fn env_token() -> Option<String> {
    std::env::var("CALENDULA_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// A file readable by this user only (0600 on Unix; the profile folder is private on Windows).
fn write_private(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    let mut f = opts
        .open(path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::collections::HashMap;

    use secret_service::blocking::SecretService;
    use secret_service::EncryptionType;

    use super::{ACCOUNT, LABEL, SERVICE};

    pub struct Store;

    fn attributes() -> HashMap<&'static str, &'static str> {
        HashMap::from([("xdg:schema", SERVICE), ("account", ACCOUNT)])
    }

    fn connect() -> Result<SecretService<'static>, String> {
        SecretService::connect(EncryptionType::Dh).map_err(|e| e.to_string())
    }

    impl super::Backend for Store {
        fn get(&self) -> Result<Option<String>, String> {
            let ss = connect()?;
            let found = ss.search_items(attributes()).map_err(|e| e.to_string())?;
            let Some(item) = found.unlocked.first().or(found.locked.first()) else {
                return Ok(None);
            };
            if item.is_locked().map_err(|e| e.to_string())? {
                item.unlock().map_err(|e| e.to_string())?;
            }
            let secret = item.get_secret().map_err(|e| e.to_string())?;
            String::from_utf8(secret)
                .map(Some)
                .map_err(|_| "the saved token is not text".to_string())
        }

        fn set(&self, token: &str) -> Result<(), String> {
            let ss = connect()?;
            let collection = ss.get_default_collection().map_err(|e| e.to_string())?;
            if collection.is_locked().map_err(|e| e.to_string())? {
                collection.unlock().map_err(|e| e.to_string())?;
            }
            collection
                .create_item(LABEL, attributes(), token.as_bytes(), true, "text/plain")
                .map(|_| ())
                .map_err(|e| e.to_string())
        }

        fn clear(&self) -> Result<(), String> {
            let ss = connect()?;
            let found = ss.search_items(attributes()).map_err(|e| e.to_string())?;
            for item in found.unlocked.iter().chain(found.locked.iter()) {
                item.delete().map_err(|e| e.to_string())?;
            }
            Ok(())
        }

        fn place(&self) -> &'static str {
            "your desktop keyring (the same place as your Wi-Fi passwords)"
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod platform {
    use keyring::Entry;

    use super::{ACCOUNT, SERVICE};

    pub struct Store;

    fn entry() -> Result<Entry, String> {
        // on Windows the credential's name is the target: the same name the Python app used
        #[cfg(windows)]
        let e = Entry::new_with_target(SERVICE, SERVICE, ACCOUNT);
        #[cfg(not(windows))]
        let e = Entry::new(SERVICE, ACCOUNT);
        e.map_err(|e| e.to_string())
    }

    impl super::Backend for Store {
        fn get(&self) -> Result<Option<String>, String> {
            match entry()?.get_password() {
                Ok(t) => Ok(Some(t)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }

        fn set(&self, token: &str) -> Result<(), String> {
            entry()?.set_password(token).map_err(|e| e.to_string())
        }

        fn clear(&self) -> Result<(), String> {
            match entry()?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }

        fn place(&self) -> &'static str {
            if cfg!(windows) {
                "the Windows Credential Manager"
            } else {
                "your macOS Keychain"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A keyring in memory; `broken` makes every call fail like a missing or locked keyring.
    struct Fake {
        value: Mutex<Option<String>>,
        broken: bool,
    }

    impl Backend for Fake {
        fn get(&self) -> Result<Option<String>, String> {
            if self.broken {
                return Err("no keyring".into());
            }
            Ok(self.value.lock().unwrap().clone())
        }
        fn set(&self, token: &str) -> Result<(), String> {
            if self.broken {
                return Err("no keyring".into());
            }
            *self.value.lock().unwrap() = Some(token.into());
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            *self.value.lock().unwrap() = None;
            Ok(())
        }
        fn place(&self) -> &'static str {
            "a test"
        }
    }

    fn secrets(dir: &Path, broken: bool, env: Option<&str>) -> Secrets {
        Secrets::with_backend(
            Box::new(Fake {
                value: Mutex::new(None),
                broken,
            }),
            dir,
            env.map(str::to_string),
        )
    }

    #[test]
    fn keyring_first() {
        let dir = tempfile::tempdir().unwrap();
        let s = secrets(dir.path(), false, None);
        assert_eq!(s.token(), None);
        assert_eq!(s.save(" abc \n").unwrap(), Saved::Keyring);
        assert_eq!(s.token().as_deref(), Some("abc"));
        assert!(!dir.path().join("token").exists());
        s.forget();
        assert_eq!(s.token(), None);
    }

    #[test]
    fn private_file_without_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let s = secrets(&dir.path().join("cfg"), true, None);
        assert_eq!(s.save("abc").unwrap(), Saved::File);
        assert_eq!(s.token().as_deref(), Some("abc"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("cfg/token"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        s.forget();
        assert_eq!(s.token(), None);
    }

    #[test]
    fn environment_wins() {
        let dir = tempfile::tempdir().unwrap();
        let s = secrets(dir.path(), false, Some("from-env"));
        s.save("saved").unwrap();
        assert_eq!(s.token().as_deref(), Some("from-env"));
        assert_eq!(s.saved().as_deref(), Some("saved"));
        assert!(s.from_env());
    }

    #[test]
    fn test_server_never_uses_the_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let s = Secrets::for_api(
            "http://127.0.0.1:8765",
            dir.path(),
            &dir.path().join("data"),
        );
        assert_eq!(s.save("test-token").unwrap(), Saved::File);
        assert!(dir.path().join("data/token").exists());
        assert_eq!(s.saved().as_deref(), Some("test-token"));
    }
}
