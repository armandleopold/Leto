//! `leto` started with no window, as Leto's service runs its host: the
//! host streams this PC apart from the app, and the app reaches it through
//! the link, to see a device ask and type its code.
//!
//! On Linux and macOS, `leto --host` with the test card for a screen. On
//! Windows, the service itself, set up and taken away as an administrator
//! does: only where `LETO_TRY_SERVICE` is set, as on the Windows of the
//! pipeline, whose runner is an administrator, since it changes the PC that
//! runs it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use leto_client::Client;
use leto_host::link::{self, Link, Status};

/// Waits until `what` gives something, for `patience` at most.
fn until<T>(patience: Duration, what: impl Fn() -> Option<T>, or_else: impl Fn() -> String) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = what() {
            return found;
        }
        assert!(start.elapsed() < patience, "{}", or_else());
        thread::sleep(Duration::from_millis(100));
    }
}

/// The host as the link shows it, while it streams.
fn running(link: &Link) -> Option<link::Running> {
    match link.status() {
        Ok(Status::Running(running)) => Some(*running),
        _ => None,
    }
}

/// A device with its settings in `settings` pairs with the host at `link`
/// through the window of the app, which the link stands for here.
fn pair_through(link: &Link, settings: &Path, port: u16) {
    let client = Client::open(settings).unwrap();
    let added = client.add(&format!("127.0.0.1:{port}")).unwrap();
    let pin = client.new_pin().unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        let asking = until(
            Duration::from_secs(20),
            || running(link).and_then(|running| running.asking),
            || "the app never saw the device ask".to_owned(),
        );
        assert!(link.type_pin(asking.number, pin, "Pipeline").unwrap());
        assert!(pairing.join().unwrap().unwrap().paired);
    });
    let now = running(link).unwrap();
    assert_eq!(now.devices.len(), 1);
    assert_eq!(now.devices[0].name, "Pipeline");
}

#[cfg(unix)]
mod apart {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::{Child, Command},
        time::Duration,
    };

    use leto_host::{link::Link, service::HOST_ALONE};

    use super::{pair_through, running, until};

    /// A fresh folder, gone with the test. Short: the path of a socket is
    /// at most a hundred letters or so.
    struct Folder(PathBuf);

    impl Folder {
        fn new(what: &str) -> Self {
            let path = Path::new("/tmp").join(format!("leto-{what}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The program, ended with the test.
    struct Ended(Child);

    impl Drop for Ended {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The first file called `name` under `folder`.
    fn find(folder: &Path, name: &str) -> Option<PathBuf> {
        for entry in fs::read_dir(folder).ok()?.flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|found| found == name) {
                return Some(path);
            }
            if path.is_dir()
                && let Some(found) = find(&path, name)
            {
                return Some(found);
            }
        }
        None
    }

    #[test]
    fn leto_started_with_no_window_streams_this_pc_apart_from_the_app() {
        let (home, device) = (Folder::new("h"), Folder::new("d"));
        // Its settings in a home of its own, wherever the system keeps them.
        let started = Command::new(env!("CARGO_BIN_EXE_leto"))
            .arg(HOST_ALONE)
            .env("HOME", &home.0)
            .env("XDG_CONFIG_HOME", home.0.join("config"))
            .env("LETO_HOST_SCREEN", "card")
            .spawn()
            .unwrap();
        let mut host = Ended(started);
        let at = until(
            Duration::from_secs(20),
            || find(&home.0, "host.sock"),
            || "the host never listened to the app".to_owned(),
        );
        let link = Link::new(&at);
        let now = until(
            Duration::from_secs(30),
            || running(&link),
            || format!("the host never streamed: {:?}", link.status()),
        );
        assert_eq!(now.encodes, ["H.264"]);
        assert!(now.asking.is_none() && now.devices.is_empty());

        pair_through(&link, &device.0, now.port);

        // Ended, it leaves this PC to the app: nobody answers there.
        let _ = host.0.kill();
        let _ = host.0.wait();
        assert!(link.status().is_err());
    }
}

#[cfg(windows)]
mod service {
    use std::{fs, path::Path, process::Command, time::Duration};

    use leto_host::{
        link::{Link, Status},
        service::{INSTALL, OWNER, UNINSTALL},
    };
    use leto_system::service::{self, LINK, State};

    use super::{pair_through, until};

    /// What the service and its host wrote in their logs.
    fn logs() -> String {
        let Ok(data) = service::data_folder() else { return String::new() };
        let Ok(entries) = fs::read_dir(data.join("logs")) else { return String::new() };
        let mut said = String::new();
        for entry in entries.flatten() {
            let text = fs::read_to_string(entry.path()).unwrap_or_default();
            said.push_str(&format!("--- {}\n{text}\n", entry.path().display()));
        }
        said
    }

    /// Takes the service away, whatever happened.
    struct TakenAway;

    impl Drop for TakenAway {
        fn drop(&mut self) {
            if service::state().is_ok_and(|state| state != State::Missing) {
                let _ = Command::new(env!("CARGO_BIN_EXE_leto")).arg(UNINSTALL).status();
            }
        }
    }

    #[test]
    fn the_service_starts_the_host_with_windows_and_the_app_reaches_it() {
        if std::env::var_os("LETO_TRY_SERVICE").is_none() {
            eprintln!("not tried: it sets a service up on this PC, which LETO_TRY_SERVICE allows");
            return;
        }
        let device = std::env::temp_dir().join(format!("leto-service-{}", std::process::id()));
        let _ = fs::remove_dir_all(&device);
        let owner = service::person().unwrap();
        let program = env!("CARGO_BIN_EXE_leto");
        let taken_away = TakenAway;

        let installed = Command::new(program).args([INSTALL, OWNER, &owner]).status().unwrap();
        assert!(installed.success(), "Leto's service was not set up ({installed}):\n{}", logs());
        assert_eq!(service::state().unwrap(), State::Running);

        // The host starts in the session on the screen, and answers.
        let link = Link::new(Path::new(LINK));
        let first = until(
            Duration::from_secs(60),
            || link.status().ok().filter(|status| *status != Status::Starting),
            || format!("the host of the service never said how it goes:\n{}", logs()),
        );
        // A PC with no encoder says why, again and again: the service and
        // its host did their part.
        let now = match first {
            Status::Running(now) => Some(*now),
            Status::Failed { .. } => until(
                Duration::from_secs(30),
                || match link.status() {
                    Ok(Status::Running(now)) => Some(Some(*now)),
                    Ok(Status::Failed { why }) => {
                        eprintln!("the host of the service does not stream this PC: {why}");
                        Some(None)
                    }
                    _ => None,
                },
                || format!("the host of the service stopped answering:\n{}", logs()),
            ),
            Status::Starting => None,
        };
        if let Some(now) = now {
            assert!(!now.encodes.is_empty());
            pair_through(&link, &device, now.port);
        }

        let removed = Command::new(program).arg(UNINSTALL).status().unwrap();
        assert!(removed.success(), "Leto's service was not taken away ({removed}):\n{}", logs());
        assert_eq!(service::state().unwrap(), State::Missing);
        assert!(!service::program_folder().unwrap().exists(), "its program stays");
        assert!(link.status().is_err(), "nobody answers once it is gone");
        drop(taken_away);
        let _ = fs::remove_dir_all(&device);
    }
}
