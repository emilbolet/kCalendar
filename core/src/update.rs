//! Is there a newer kCalendar? Asks GitHub for the latest release (at most every `CHECK_EVERY`, when the
//! preference is on) and picks the download that fits how this copy was installed. Nothing is
//! installed: the app shows a notice with a Download link.
//!
//! `KCALENDAR_UPDATE_URL` replaces GitHub's address (tests and `make run-mock` use the mock server).

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_URL: &str = "https://api.github.com/repos/emilbolet/kCalendar/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/emilbolet/kCalendar/releases";

/// Seconds between two checks (Settings → Updates → Check now asks at once).
pub const CHECK_EVERY: i64 = 6 * 3600;

/// `meta` keys in the store.
pub const META_CHECKED_AT: &str = "update_checked_at";
pub const META_AVAILABLE: &str = "update_available";
pub const META_NOTIFIED: &str = "update_notified";
pub const META_DISMISSED: &str = "update_dismissed";

pub fn url() -> String {
    std::env::var("KCALENDAR_UPDATE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_URL.to_string())
}

/// A newer release, as kept in the store (`META_AVAILABLE`) and shown by the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Available {
    pub version: String,
    /// The release page (notes).
    pub page: String,
    /// The file for this computer, or the release page when none fits.
    pub download: String,
    /// All the release's files (name, URL), for "Update now" (`selfupdate::plan`).
    #[serde(default)]
    pub assets: Vec<(String, String)>,
}

impl Available {
    pub fn release(&self) -> Release {
        Release {
            version: self.version.clone(),
            page: self.page.clone(),
            assets: self.assets.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    /// (file name, download URL)
    pub assets: Vec<(String, String)>,
}

/// GitHub's answer for a release; drafts and pre-releases don't count.
pub fn release_from_json(v: &Value) -> Option<Release> {
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let tag = v["tag_name"].as_str()?;
    parse_version(tag)?;
    let assets = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some((
                        x["name"].as_str()?.to_string(),
                        x["browser_download_url"].as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        page: v["html_url"].as_str().unwrap_or(RELEASES_PAGE).to_string(),
        assets,
    })
}

/// "v1.2.3" or "1.2.3"; None for anything else, pre-releases ("1.2.3-rc1") included.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.trim().trim_start_matches('v').split('.');
    let mut n = || it.next()?.parse::<u64>().ok();
    let v = (n()?, n()?, n()?);
    it.next().is_none().then_some(v)
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

/// Whether a check is due: never checked, a day passed, or the clock went back.
pub fn due(last_check: Option<i64>, now: i64) -> bool {
    match last_check {
        Some(t) => now - t >= CHECK_EVERY || now < t,
        None => true,
    }
}

/// How this copy of kCalendar was installed: which download replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    AppImage,
    Deb,
    WindowsZip,
    /// By the installer (packaging/windows/kcalendar.iss): its uninstaller is next to the exe.
    WindowsSetup,
    MacApp,
    /// Built from source or unknown: the release page.
    Other,
}

/// `os` / `arch` as in `std::env::consts`; `appimage`: `$APPIMAGE` is set. On Windows the
/// installer's uninstaller next to `exe` tells an installed copy from one unpacked from the zip.
pub fn install_kind(os: &str, appimage: bool, exe: &Path) -> Install {
    match os {
        "linux" if appimage => Install::AppImage,
        "linux" if exe.starts_with("/usr/") => Install::Deb,
        "windows" if exe.with_file_name("unins000.exe").is_file() => Install::WindowsSetup,
        "windows" => Install::WindowsZip,
        "macos" if exe.to_string_lossy().contains(".app/Contents/MacOS/") => Install::MacApp,
        _ => Install::Other,
    }
}

/// The file in `release` for this installation, by the names release.yml gives them.
pub fn asset_for<'a>(release: &'a Release, install: Install, arch: &str) -> Option<&'a str> {
    let wanted = |name: &str| match install {
        Install::AppImage => name.ends_with(&format!("-{arch}.AppImage")),
        Install::Deb => {
            let deb_arch = match arch {
                "x86_64" => "amd64",
                "aarch64" => "arm64",
                other => other,
            };
            name.ends_with(&format!("_{deb_arch}.deb"))
        }
        Install::WindowsZip => name.ends_with("-windows-x64.zip"),
        Install::WindowsSetup => name.ends_with("-windows-x64-setup.exe"),
        Install::MacApp => name.ends_with("-macos-universal.dmg"),
        Install::Other => false,
    };
    release
        .assets
        .iter()
        .find(|(name, _)| wanted(name))
        .map(|(_, url)| url.as_str())
}

/// The release as a notice for this installation.
pub fn available(release: &Release, install: Install, arch: &str) -> Available {
    Available {
        version: release.version.clone(),
        page: release.page.clone(),
        download: asset_for(release, install, arch)
            .unwrap_or(&release.page)
            .to_string(),
        assets: release.assets.clone(),
    }
}

/// Asks `url` for the latest release (blocking; call it off the UI thread).
pub fn fetch(url: &str) -> Result<Release> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("kCalendar/", env!("CARGO_PKG_VERSION")))
        .build();
    let v: Value = agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .with_context(|| format!("cannot ask {url}"))?
        .into_json()
        .context("not JSON")?;
    match release_from_json(&v) {
        Some(r) => Ok(r),
        None => bail!("no release in the answer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn release() -> Release {
        let names = [
            "kcalendar_0.3.0-1_amd64.deb",
            "kcalendar_0.3.0-1_arm64.deb",
            "kCalendar-0.3.0-x86_64.AppImage",
            "kCalendar-0.3.0-aarch64.AppImage",
            "kCalendar-0.3.0-windows-x64.zip",
            "kCalendar-0.3.0-windows-x64-setup.exe",
            "kCalendar-0.3.0-macos-universal.dmg",
            "SHA256SUMS",
        ];
        Release {
            version: "0.3.0".into(),
            page: "https://example.org/v0.3.0".into(),
            assets: names
                .iter()
                .map(|n| (n.to_string(), format!("https://example.org/{n}")))
                .collect(),
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(parse_version("v0.10.2"), Some((0, 10, 2)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3-rc1"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("garbage", "0.2.0"));
    }

    #[test]
    fn github_answer_read_and_drafts_or_prereleases_ignored() {
        let mut v = json!({
            "tag_name": "v0.3.0", "html_url": "https://example.org/v0.3.0",
            "draft": false, "prerelease": false,
            "assets": [{"name": "a.zip", "browser_download_url": "https://example.org/a.zip"}]
        });
        let r = release_from_json(&v).unwrap();
        assert_eq!(r.version, "0.3.0");
        assert_eq!(
            r.assets,
            vec![("a.zip".into(), "https://example.org/a.zip".into())]
        );
        v["prerelease"] = json!(true);
        assert_eq!(release_from_json(&v), None);
        assert_eq!(release_from_json(&json!({"tag_name": "nightly"})), None);
    }

    #[test]
    fn once_a_day() {
        assert!(due(None, 1000));
        assert!(!due(Some(1000), 1000 + CHECK_EVERY - 1));
        assert!(due(Some(1000), 1000 + CHECK_EVERY));
        assert!(due(Some(1000), 10), "clock went back");
    }

    #[test]
    fn the_download_fits_the_installation() {
        let p = |s: &str| PathBuf::from(s);
        let kind = |os, appimage, exe: &str| install_kind(os, appimage, &p(exe));
        assert_eq!(
            kind("linux", true, "/tmp/.mount_x/usr/bin/kcalendar"),
            Install::AppImage
        );
        assert_eq!(kind("linux", false, "/usr/bin/kcalendar"), Install::Deb);
        assert_eq!(
            kind("linux", false, "/home/me/src/target/debug/kcalendar"),
            Install::Other
        );
        assert_eq!(
            kind("windows", false, "C:\\Apps\\kCalendar\\kcalendar.exe"),
            Install::WindowsZip
        );
        // installed: the uninstaller is next to it
        let dir = std::env::temp_dir().join(format!("kcal-install-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("unins000.exe"), b"").unwrap();
        assert_eq!(
            install_kind("windows", false, &dir.join("kcalendar.exe")),
            Install::WindowsSetup
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            kind(
                "macos",
                false,
                "/Applications/kCalendar.app/Contents/MacOS/kcalendar"
            ),
            Install::MacApp
        );
        assert_eq!(
            kind("macos", false, "/Users/me/target/release/kcalendar"),
            Install::Other
        );

        let r = release();
        let file =
            |install, arch| asset_for(&r, install, arch).map(|u| u.rsplit('/').next().unwrap());
        assert_eq!(
            file(Install::Deb, "x86_64"),
            Some("kcalendar_0.3.0-1_amd64.deb")
        );
        assert_eq!(
            file(Install::Deb, "aarch64"),
            Some("kcalendar_0.3.0-1_arm64.deb")
        );
        assert_eq!(
            file(Install::AppImage, "aarch64"),
            Some("kCalendar-0.3.0-aarch64.AppImage")
        );
        assert_eq!(
            file(Install::WindowsZip, "x86_64"),
            Some("kCalendar-0.3.0-windows-x64.zip")
        );
        assert_eq!(
            file(Install::WindowsSetup, "x86_64"),
            Some("kCalendar-0.3.0-windows-x64-setup.exe")
        );
        assert_eq!(
            file(Install::MacApp, "aarch64"),
            Some("kCalendar-0.3.0-macos-universal.dmg")
        );
        assert_eq!(file(Install::Other, "x86_64"), None);
        assert_eq!(file(Install::Deb, "riscv64"), None);

        let a = available(&r, Install::Other, "x86_64");
        assert_eq!(a.download, a.page, "no fitting file: the release page");
    }
}
