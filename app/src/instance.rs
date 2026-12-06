//! One kCalendar per data folder. A second start hands over to the running one (which shows its
//! window) and exits. A local socket: abstract namespace on Linux, a named pipe on Windows, a socket
//! file in the temp folder on macOS.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use interprocess::local_socket::{
    prelude::*, GenericNamespaced, ListenerOptions, Name, Stream, ToNsName,
};

const ACTIVATE: &str = "activate";

/// The running instance's listener; `listen` serves it.
pub struct First(interprocess::local_socket::Listener);

/// The socket name for this data folder (the mock and the real account can run side by side).
fn name(data_dir: &Path) -> std::io::Result<Name<'static>> {
    let mut h = DefaultHasher::new();
    data_dir.hash(&mut h);
    format!("kcalendar-{:016x}.sock", h.finish()).to_ns_name::<GenericNamespaced>()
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
pub fn listen(first: First, on_activate: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            for conn in first.0.incoming().filter_map(Result::ok) {
                let mut line = String::new();
                if BufReader::new(conn).read_line(&mut line).is_ok() && line.trim() == ACTIVATE {
                    on_activate();
                }
            }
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
    }
}
