//! One kCalendar per data folder. A second start hands over to the running one (which shows its
//! window) and exits. A local socket: on Unix a socket file in a folder only this user can write to
//! (`$XDG_RUNTIME_DIR` on Linux, else the data folder), so another account on the computer can't
//! take the name first and keep kCalendar from starting (an abstract socket or one in /tmp could
//! be taken); a named pipe on Windows.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::{prelude::*, ListenerOptions, Name, Stream};
#[cfg(unix)]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(not(unix))]
use interprocess::local_socket::{GenericNamespaced, ToNsName};

const ACTIVATE: &str = "activate";
/// A later start says one short line; anything longer or slower is not one.
const MAX_LINE: u64 = 64;
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// The running instance's listener; `listen` serves it.
pub struct First(interprocess::local_socket::Listener);

/// The socket name for this data folder (the mock and the real account can run side by side).
fn name(data_dir: &Path) -> std::io::Result<Name<'static>> {
    let mut h = DefaultHasher::new();
    data_dir.hash(&mut h);
    let file = format!("kcalendar-{:016x}.sock", h.finish());
    #[cfg(unix)]
    {
        socket_dir(data_dir)?
            .join(file)
            .to_fs_name::<GenericFilePath>()
    }
    #[cfg(not(unix))]
    {
        file.to_ns_name::<GenericNamespaced>()
    }
}

/// Where the socket file goes: a folder of this user's that nobody else can write to. Linux: the
/// session's runtime folder (`$XDG_RUNTIME_DIR`, tmpfs); macOS: `$TMPDIR` (per user there, under
/// /var/folders, and short: socket paths may not exceed 104 bytes). Else the data folder.
#[cfg(unix)]
fn socket_dir(data_dir: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    std::fs::create_dir_all(data_dir)?;
    // the data folder was made by this user: its owner is who we are
    let me = std::fs::metadata(data_dir)?.uid();
    let private = |dir: &Path| {
        dir.is_absolute()
            && std::fs::metadata(dir)
                .is_ok_and(|m| m.is_dir() && m.uid() == me && m.mode() & 0o022 == 0)
    };
    #[cfg(target_os = "linux")]
    let session = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from);
    #[cfg(not(target_os = "linux"))]
    let session = Some(std::env::temp_dir());
    match session {
        Some(dir) if private(&dir) => Ok(dir),
        _ => Ok(data_dir.to_path_buf()),
    }
}

/// `None` when another kCalendar runs for `data_dir`: it was asked to show itself, so exit.
/// A failure to set up the socket is not fatal: this instance then runs without one.
pub fn claim(data_dir: &Path) -> Option<Option<First>> {
    let Ok(name) = name(data_dir) else {
        return Some(None);
    };
    if let Ok(mut other) = Stream::connect(name.clone()) {
        if writeln!(other, "{ACTIVATE}").is_ok() {
            log::info!("kCalendar is running already: showing its window");
            return None;
        }
    }
    match ListenerOptions::new()
        .name(name)
        .try_overwrite(true) // a socket file left by a crash (macOS)
        .create_sync()
    {
        Ok(l) => Some(Some(First(l))),
        Err(e) => {
            log::warn!("single instance: {e}");
            Some(None)
        }
    }
}

/// After "Update now": the old kCalendar is quitting. Waits (at most `limit`) until it no longer
/// answers, without asking it to show itself, so `claim` then takes over.
pub fn wait_until_free(data_dir: &Path, limit: std::time::Duration) {
    let Ok(name) = name(data_dir) else { return };
    let until = std::time::Instant::now() + limit;
    while std::time::Instant::now() < until {
        match Stream::connect(name.clone()) {
            // dropped without a word: the old one reads nothing and ignores it
            Ok(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
            Err(_) => return,
        }
    }
    log::warn!("the previous kCalendar is still running");
}

/// Serves later starts on a thread of its own: `on_activate` for each.
///
/// Each caller is read on a short thread of its own, so a silent or endless one can't hold up the
/// next start. The read timeout ends such a thread on Unix; Windows' named pipes have none, so
/// there it waits until that caller goes away. The readers report to one thread that calls
/// `on_activate`.
pub fn listen(first: First, on_activate: impl Fn() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let accept = move || {
        for conn in first.0.incoming().filter_map(Result::ok) {
            let tx = tx.clone();
            let _ = std::thread::Builder::new()
                .name("instance-read".into())
                .spawn(move || {
                    let _ = conn.set_recv_timeout(Some(READ_TIMEOUT));
                    let mut line = String::new();
                    let read = BufReader::new(conn.take(MAX_LINE)).read_line(&mut line);
                    if read.is_ok() && line.trim() == ACTIVATE {
                        let _ = tx.send(());
                    }
                });
        }
    };
    let spawned = std::thread::Builder::new()
        .name("instance".into())
        .spawn(accept)
        .and_then(|_| {
            std::thread::Builder::new()
                .name("instance-activate".into())
                .spawn(move || rx.iter().for_each(|()| on_activate()))
        });
    if let Err(e) = spawned {
        log::warn!("single instance: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// The listeners of these tests live on in their threads: take their socket files away.
    fn remove_socket(dir: &Path) {
        #[cfg(not(unix))]
        let _ = dir;
        #[cfg(unix)]
        for d in [dir, &dir.join("other")] {
            let mut h = DefaultHasher::new();
            d.hash(&mut h);
            if let Ok(sd) = socket_dir(d) {
                let _ =
                    std::fs::remove_file(sd.join(format!("kcalendar-{:016x}.sock", h.finish())));
            }
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn second_start_activates_the_first() {
        let dir =
            std::env::temp_dir().join(format!("kcalendar-instance-test-{}", std::process::id()));
        let first = claim(&dir).expect("nothing runs yet").expect("socket");
        let (tx, rx) = mpsc::channel();
        listen(first, move || tx.send(()).unwrap());
        assert!(claim(&dir).is_none(), "the second start hands over");
        rx.recv_timeout(Duration::from_secs(5)).expect("activated");
        // another data folder is another instance
        assert!(claim(&dir.join("other")).is_some());
        remove_socket(&dir);
    }

    #[test]
    fn a_silent_or_endless_caller_does_not_block_the_next_start() {
        let dir = std::env::temp_dir().join(format!("kcalendar-slow-test-{}", std::process::id()));
        let first = claim(&dir).expect("nothing runs yet").expect("socket");
        let (tx, rx) = mpsc::channel();
        listen(first, move || tx.send(()).unwrap());
        let name = name(&dir).unwrap();
        let _silent = Stream::connect(name.clone()).unwrap();
        let mut endless = Stream::connect(name).unwrap();
        let _ = endless.write_all(&[b'x'; 4096]);
        assert!(claim(&dir).is_none(), "the next start still hands over");
        rx.recv_timeout(READ_TIMEOUT * 3).expect("activated");
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "only once"
        );
        remove_socket(&dir);
    }

    /// The socket file is not in a folder others can write to (/tmp), and no abstract name.
    #[cfg(unix)]
    #[test]
    fn the_socket_lives_in_a_private_folder() {
        let dir = std::env::temp_dir().join(format!("kcalendar-where-test-{}", std::process::id()));
        use std::os::unix::fs::MetadataExt;
        let path = socket_dir(&dir).unwrap();
        assert_ne!(path, std::path::Path::new("/tmp"));
        let m = std::fs::metadata(&path).unwrap();
        let me = std::fs::metadata(&dir).unwrap().uid();
        assert_eq!(m.uid(), me, "our own folder");
        if path != dir {
            assert_eq!(m.mode() & 0o022, 0, "nobody else may write there");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_for_the_old_one_does_not_wake_it() {
        let dir = std::env::temp_dir().join(format!("kcalendar-wait-test-{}", std::process::id()));
        let free = std::time::Instant::now();
        wait_until_free(&dir.join("nobody"), Duration::from_secs(5));
        assert!(
            free.elapsed() < Duration::from_secs(1),
            "nothing runs: no wait"
        );

        let first = claim(&dir).expect("nothing runs yet").expect("socket");
        let (tx, rx) = mpsc::channel();
        listen(first, move || tx.send(()).unwrap());
        let busy = std::time::Instant::now();
        wait_until_free(&dir, Duration::from_millis(600));
        assert!(
            busy.elapsed() >= Duration::from_millis(500),
            "waited for it"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "not activated"
        );
        remove_socket(&dir);
    }
}
