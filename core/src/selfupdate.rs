//! "Update now": downloads the release file for this installation, checks its minisign signature
//! against the public key built in (packaging/minisign.pub) and puts it in place of this copy.
//! The app then starts the new one and quits.
//!
//!   AppImage  the new file replaces `$APPIMAGE` (same name, so "Start at login" keeps working)
//!   Windows   zip: kcalendar.exe from it; the running exe is renamed to kcalendar.exe.old first
//!             (Windows lets a running exe be renamed, not overwritten); removed at the next start
//!             installer: the new one runs silently (it moves the running exe aside the same way)
//!   macOS     kCalendar.app from the dmg (hdiutil + ditto) replaces the bundle
//!   .deb      not here: /usr/bin belongs to root (the notice offers the download)
//!
//! Every release file has a `<file>.minisig` next to it, made by release.yml with the trusted
//! comment `kcalendar-release <file>`, so a signature can't be reused for another (older) file.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use minisign_verify::{PublicKey, Signature};

use crate::update::{asset_for, Install, Release};

const PUBLIC_KEY: &str = include_str!("../../packaging/minisign.pub");
pub const TRUSTED_PREFIX: &str = "kcalendar-release ";
/// No release file is near this; a bigger answer is not ours.
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

/// The key releases are signed with; None while packaging/minisign.pub holds none (then the app
/// only offers the download).
pub fn public_key() -> Option<PublicKey> {
    // trying "Update now" against the mock with a throw-away key; never in a release build
    #[cfg(debug_assertions)]
    if let Ok(k) = std::env::var("KCALENDAR_UPDATE_PUBKEY") {
        return PublicKey::from_base64(k.trim()).ok();
    }
    PublicKey::decode(PUBLIC_KEY).ok()
}

/// Whether `data` is the release file `file_name`, signed with `pk`.
pub fn verify(pk: &PublicKey, data: &[u8], signature: &str, file_name: &str) -> Result<()> {
    let sig = Signature::decode(signature).map_err(|e| anyhow!("unreadable signature: {e}"))?;
    if let Err(e) = pk.verify(data, &sig, false) {
        log::warn!("signature check: {e}");
        bail!("the download does not match its signature");
    }
    let expected = format!("{TRUSTED_PREFIX}{file_name}");
    if sig.trusted_comment() != expected {
        bail!(
            "the signature is for another file ({})",
            sig.trusted_comment()
        );
    }
    Ok(())
}

/// What "Update now" would do.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub version: String,
    pub install: Install,
    pub file: String,
    pub url: String,
    pub signature_url: String,
    /// What is replaced: the AppImage file, kcalendar.exe or kCalendar.app.
    pub target: PathBuf,
}

/// The file `install` replaces: `$APPIMAGE`, the exe, or the .app around it.
pub fn target(install: Install, exe: &Path, appimage: Option<&Path>) -> Option<PathBuf> {
    match install {
        Install::AppImage => appimage.map(Path::to_path_buf),
        Install::WindowsZip | Install::WindowsSetup => Some(exe.to_path_buf()),
        Install::MacApp => exe
            .ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .map(Path::to_path_buf),
        Install::Deb | Install::Other => None,
    }
}

/// A plan when this installation can update itself from `release`: a file and its signature.
pub fn plan(
    release: &Release,
    install: Install,
    arch: &str,
    target: Option<PathBuf>,
) -> Option<Plan> {
    let target = target?;
    let url = asset_for(release, install, arch)?;
    let (file, _) = release.assets.iter().find(|(_, u)| u == url)?;
    let sig_name = format!("{file}.minisig");
    let (_, signature_url) = release.assets.iter().find(|(n, _)| *n == sig_name)?;
    Some(Plan {
        version: release.version.clone(),
        install,
        file: file.clone(),
        url: url.to_string(),
        signature_url: signature_url.clone(),
        target,
    })
}

fn download(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    agent
        .get(url)
        .call()
        .with_context(|| format!("cannot download {url}"))?
        .into_reader()
        .take(MAX_DOWNLOAD + 1)
        .read_to_end(&mut data)
        .with_context(|| format!("download of {url} broke off"))?;
    if data.len() as u64 > MAX_DOWNLOAD {
        bail!("{url} is too big");
    }
    Ok(data)
}

/// Downloads, verifies and installs (blocking: off the UI thread). Afterwards `restart_command`
/// starts the new version.
pub fn run(plan: &Plan, pk: &PublicKey) -> Result<()> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("kCalendar/", env!("CARGO_PKG_VERSION")))
        .build();
    let signature = String::from_utf8(download(&agent, &plan.signature_url)?)
        .context("the signature is not text")?;
    let data = download(&agent, &plan.url)?;
    verify(pk, &data, &signature, &plan.file)?;
    log::info!(
        "{} verified, installing into {}",
        plan.file,
        plan.target.display()
    );
    match plan.install {
        Install::AppImage => install_appimage(&data, &plan.target),
        Install::WindowsZip => install_windows_zip(&data, &plan.target),
        Install::WindowsSetup => run_windows_setup(&data, &plan.file),
        Install::MacApp => install_mac_dmg(&data, &plan.target),
        Install::Deb | Install::Other => bail!("this installation cannot update itself"),
    }
}

/// The program to start after the update, given the plan's target.
pub fn restart_command(install: Install, target: &Path) -> PathBuf {
    match install {
        Install::MacApp => target.join("Contents/MacOS/kcalendar"),
        _ => target.to_path_buf(),
    }
}

/// `name` next to `path`, e.g. `.kCalendar.AppImage.new`.
fn beside(path: &Path, suffix: &str, hidden: bool) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| anyhow!("{} has no file name", path.display()))?
        .to_string_lossy();
    let dot = if hidden { "." } else { "" };
    Ok(path.with_file_name(format!("{dot}{name}{suffix}")))
}

fn write_new(path: &Path, data: &[u8], executable: bool) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)
        .with_context(|| format!("cannot write {} (is the folder writable?)", path.display()))?;
    f.write_all(data)?;
    f.sync_all()?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

/// The new AppImage under the old one's name; the running one keeps its mounted copy.
pub fn install_appimage(data: &[u8], target: &Path) -> Result<()> {
    let tmp = beside(target, ".new", true)?;
    write_new(&tmp, data, true)?;
    std::fs::rename(&tmp, target).with_context(|| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}", target.display())
    })
}

/// kcalendar.exe out of the release zip, in place of `exe` (which may be running).
pub fn install_windows_zip(zip: &[u8], exe: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).context("not a zip file")?;
    let index = (0..archive.len())
        .find(|&i| {
            archive.name_for_index(i).is_some_and(|n| {
                let n = n.replace('\\', "/");
                n == "kcalendar.exe" || n.ends_with("/kcalendar.exe")
            })
        })
        .ok_or_else(|| anyhow!("no kcalendar.exe in the zip"))?;
    let mut new_exe = Vec::new();
    archive
        .by_index(index)?
        .take(MAX_DOWNLOAD)
        .read_to_end(&mut new_exe)
        .context("cannot unpack kcalendar.exe")?;

    let new = beside(exe, ".new", false)?;
    let old = beside(exe, ".old", false)?;
    write_new(&new, &new_exe, true)?;
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).with_context(|| format!("cannot move {} aside", exe.display()))?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e).with_context(|| format!("cannot replace {}", exe.display()));
    }
    Ok(())
}

/// Runs the verified installer `file` silently and waits for it. It installs where the last one did
/// (same AppId) and starts nothing: `restart_command` does.
pub fn run_windows_setup(data: &[u8], file: &str) -> Result<()> {
    let dir = tempdir()?;
    let setup = dir.join(file);
    write_new(&setup, data, true)?;
    let status = std::process::Command::new(&setup)
        .args(SETUP_ARGS)
        .status()
        .with_context(|| format!("cannot start {}", setup.display()));
    let _ = std::fs::remove_dir_all(&dir);
    let status = status?;
    if !status.success() {
        bail!("the installer failed ({status})");
    }
    Ok(())
}

/// Inno Setup without a window or questions, and never a reboot.
pub const SETUP_ARGS: [&str; 4] = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"];

/// Removes what an update left behind (the old exe on Windows). Call at the start.
pub fn clean_up(exe: &Path) {
    if cfg!(windows) {
        if let Ok(old) = beside(exe, ".old", false) {
            let _ = std::fs::remove_file(old);
        }
    }
}

/// kCalendar.app out of the release dmg, in place of `bundle`.
pub fn install_mac_dmg(dmg: &[u8], bundle: &Path) -> Result<()> {
    let tmp = tempdir()?;
    let image = tmp.join("kCalendar.dmg");
    let mount = tmp.join("mnt");
    std::fs::write(&image, dmg)?;
    std::fs::create_dir_all(&mount)?;
    command(
        "hdiutil",
        &[
            "attach".as_ref(),
            "-nobrowse".as_ref(),
            "-readonly".as_ref(),
            "-noautoopen".as_ref(),
            "-mountpoint".as_ref(),
            mount.as_os_str(),
            image.as_os_str(),
        ],
    )?;
    let new = beside(bundle, ".new", true)?;
    let copied = (|| {
        let src = mount.join("kCalendar.app");
        if !src.join("Contents/MacOS/kcalendar").exists() {
            bail!("no kCalendar.app in the dmg");
        }
        let _ = std::fs::remove_dir_all(&new);
        command("ditto", &[src.as_os_str(), new.as_os_str()])
    })();
    let _ = command(
        "hdiutil",
        &["detach".as_ref(), "-force".as_ref(), mount.as_os_str()],
    );
    let _ = std::fs::remove_dir_all(&tmp);
    copied?;

    let old = beside(bundle, ".old", true)?;
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(bundle, &old)
        .with_context(|| format!("cannot move {} aside", bundle.display()))?;
    if let Err(e) = std::fs::rename(&new, bundle) {
        let _ = std::fs::rename(&old, bundle);
        return Err(e).with_context(|| format!("cannot replace {}", bundle.display()));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

fn command(program: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("cannot run {program}"))?;
    if !out.status.success() {
        bail!(
            "{program} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn tempdir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!(
        "kcalendar-update-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A throw-away key pair and a signer like release.yml's.
    struct Keys {
        kp: minisign::KeyPair,
    }

    impl Keys {
        fn new() -> Keys {
            Keys {
                kp: minisign::KeyPair::generate_unencrypted_keypair().unwrap(),
            }
        }
        fn public(&self) -> PublicKey {
            PublicKey::from_base64(&self.kp.pk.to_base64()).unwrap()
        }
        fn sign(&self, data: &[u8], trusted: &str) -> String {
            minisign::sign(
                Some(&self.kp.pk),
                &self.kp.sk,
                Cursor::new(data),
                Some(trusted),
                None,
            )
            .unwrap()
            .into_string()
        }
    }

    #[test]
    fn only_a_signature_by_our_key_for_this_very_file_passes() {
        let keys = Keys::new();
        let data = b"new kcalendar";
        let file = "kCalendar-0.3.0-x86_64.AppImage";
        let good = keys.sign(data, &format!("kcalendar-release {file}"));
        assert!(verify(&keys.public(), data, &good, file).is_ok());

        assert!(
            verify(&keys.public(), b"tampered", &good, file).is_err(),
            "other data"
        );
        assert!(
            verify(
                &keys.public(),
                data,
                &good,
                "kCalendar-0.2.0-x86_64.AppImage"
            )
            .is_err(),
            "signed for another file"
        );
        let other = Keys::new().sign(data, &format!("kcalendar-release {file}"));
        assert!(
            verify(&keys.public(), data, &other, file).is_err(),
            "another key"
        );
        assert!(verify(&keys.public(), data, "garbage", file).is_err());
    }

    #[test]
    fn the_built_in_key_is_none_or_a_real_one() {
        // packaging/minisign.pub holds a comment until the release key is made
        let has_key = PUBLIC_KEY.lines().any(|l| l.starts_with("RW"));
        assert_eq!(public_key().is_some(), has_key);
    }

    fn release() -> Release {
        let names = [
            "kCalendar-0.3.0-x86_64.AppImage",
            "kCalendar-0.3.0-x86_64.AppImage.minisig",
            "kCalendar-0.3.0-windows-x64.zip",
            "kCalendar-0.3.0-windows-x64.zip.minisig",
            "kCalendar-0.3.0-windows-x64-setup.exe",
            "kCalendar-0.3.0-windows-x64-setup.exe.minisig",
            "kCalendar-0.3.0-macos-universal.dmg",
            "kcalendar_0.3.0-1_amd64.deb",
            "kcalendar_0.3.0-1_amd64.deb.minisig",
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
    fn a_plan_needs_a_target_a_file_and_its_signature() {
        let r = release();
        let p = plan(
            &r,
            Install::AppImage,
            "x86_64",
            Some("/a/k.AppImage".into()),
        )
        .unwrap();
        assert_eq!(p.file, "kCalendar-0.3.0-x86_64.AppImage");
        assert!(p.signature_url.ends_with(".AppImage.minisig"));
        let setup = plan(
            &r,
            Install::WindowsSetup,
            "x86_64",
            target(Install::WindowsSetup, Path::new("C:/k/kcalendar.exe"), None),
        )
        .unwrap();
        assert_eq!(setup.file, "kCalendar-0.3.0-windows-x64-setup.exe");
        assert_eq!(setup.target, PathBuf::from("C:/k/kcalendar.exe"));
        assert!(plan(
            &r,
            Install::WindowsZip,
            "x86_64",
            Some("C:/k/kcalendar.exe".into())
        )
        .is_some());
        assert_eq!(
            plan(
                &r,
                Install::MacApp,
                "aarch64",
                Some("/Applications/kCalendar.app".into())
            ),
            None,
            "no signature"
        );
        assert_eq!(
            plan(&r, Install::AppImage, "aarch64", Some("/a".into())),
            None,
            "no file"
        );
        assert_eq!(
            plan(&r, Install::AppImage, "x86_64", None),
            None,
            "no target"
        );

        let exe = Path::new("/Applications/kCalendar.app/Contents/MacOS/kcalendar");
        assert_eq!(
            target(Install::MacApp, exe, None),
            Some("/Applications/kCalendar.app".into())
        );
        assert_eq!(
            target(Install::Deb, Path::new("/usr/bin/kcalendar"), None),
            None
        );
        let appimage = Path::new("/home/me/kCalendar.AppImage");
        assert_eq!(
            target(Install::AppImage, exe, Some(appimage)),
            Some(appimage.into())
        );
        assert_eq!(
            restart_command(Install::MacApp, Path::new("/Applications/kCalendar.app")),
            PathBuf::from("/Applications/kCalendar.app/Contents/MacOS/kcalendar")
        );
    }

    #[test]
    fn appimage_replaced_under_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("kCalendar-0.2.0-x86_64.AppImage");
        std::fs::write(&target, b"old").unwrap();
        install_appimage(b"new", &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "executable");
        }
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "nothing left over"
        );
    }

    fn zip_with(name: &str, data: &[u8]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        w.start_file(name, opts).unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn windows_exe_swapped_and_the_old_one_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("kcalendar.exe");
        std::fs::write(&exe, b"old exe").unwrap();
        // pwsh writes "kCalendar/kcalendar.exe"; Windows PowerShell 5 used backslashes
        for name in ["kCalendar/kcalendar.exe", "kCalendar\\kcalendar.exe"] {
            install_windows_zip(&zip_with(name, b"new exe"), &exe).unwrap();
            assert_eq!(std::fs::read(&exe).unwrap(), b"new exe");
        }
        assert!(dir.path().join("kcalendar.exe.old").exists());
        assert!(install_windows_zip(&zip_with("other.txt", b"x"), &exe).is_err());
        assert!(install_windows_zip(b"not a zip", &exe).is_err());
        assert_eq!(
            std::fs::read(&exe).unwrap(),
            b"new exe",
            "untouched by a failed update"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_app_replaced_from_a_dmg() {
        let dir = tempfile::tempdir().unwrap();
        let make_app = |root: &Path, content: &[u8]| {
            let macos = root.join("kCalendar.app/Contents/MacOS");
            std::fs::create_dir_all(&macos).unwrap();
            std::fs::write(macos.join("kcalendar"), content).unwrap();
        };
        let src = dir.path().join("src");
        make_app(&src, b"new app");
        let dmg = dir.path().join("k.dmg");
        let ok = std::process::Command::new("hdiutil")
            .args([
                "create",
                "-volname",
                "kCalendar",
                "-format",
                "UDZO",
                "-srcfolder",
            ])
            .arg(&src)
            .arg(&dmg)
            .status()
            .unwrap()
            .success();
        assert!(ok, "hdiutil create");
        let installed = dir.path().join("Applications");
        make_app(&installed, b"old app");
        let bundle = installed.join("kCalendar.app");
        install_mac_dmg(&std::fs::read(&dmg).unwrap(), &bundle).unwrap();
        assert_eq!(
            std::fs::read(bundle.join("Contents/MacOS/kcalendar")).unwrap(),
            b"new app"
        );
        assert_eq!(
            std::fs::read_dir(&installed).unwrap().count(),
            1,
            "nothing left over"
        );
    }

    /// The installer is run silently, waited for, and its failure reported (a script stands in).
    #[cfg(unix)]
    #[test]
    fn the_installer_runs_silently() {
        let out = std::env::temp_dir().join(format!("kcal-setup-args-{}", std::process::id()));
        let script = format!("#!/bin/sh\necho \"$@\" > {}\n", out.display());
        run_windows_setup(script.as_bytes(), "kCalendar-9.9.9-windows-x64-setup.exe").unwrap();
        let args = std::fs::read_to_string(&out).unwrap();
        assert_eq!(args.trim(), SETUP_ARGS.join(" "));
        let _ = std::fs::remove_file(&out);
        assert!(run_windows_setup(b"#!/bin/sh\nexit 3\n", "setup.exe").is_err());
    }
}
