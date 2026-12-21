//! Files of a device put on a stand-in PC that takes them, as Leto's own
//! host does: on Leto's API, inside the TLS of the pairing, onto a folder
//! that stands for the PC's desktop.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use leto_client::{
    Client, Error, HostSummary,
    files::{self, FilesRefusal, Progress},
};
use leto_testhost::{FakeHost, FilesTo, Options};

/// A fresh folder per test, gone with it.
struct Folder(PathBuf);

impl Folder {
    fn new(what: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "leto-files-test-{what}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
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

fn pair(client: &Client, host: &FakeHost) -> HostSummary {
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    host.type_pin(pin);
    client.pair(&added.id, pin).unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A file of `length` bytes that are not all the same.
fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at * 7 % 251) as u8).collect()
}

#[test]
fn files_and_folders_dropped_land_on_the_pc_s_desktop_whole() {
    let (settings, desktop, here) =
        (Folder::new("settings"), Folder::new("desktop"), Folder::new("here"));
    let host = FakeHost::start_with(Options {
        camera: None,
        files: Some(FilesTo::folder(&desktop.0)),
        ..Options::default()
    });
    let client = Client::open(&settings.0).unwrap();
    let pc = pair(&client, &host);
    assert!(client.return_offer(&pc.id).unwrap().files);

    let big = bytes(3 * 1024 * 1024 + 17);
    fs::write(here.0.join("film.mp4"), &big).unwrap();
    fs::create_dir_all(here.0.join("Docs/sub")).unwrap();
    fs::write(here.0.join("Docs/a.txt"), b"a").unwrap();
    fs::write(here.0.join("Docs/sub/b.txt"), b"").unwrap();
    // Already on the PC: kept as it is.
    fs::create_dir(desktop.0.join("Docs")).unwrap();
    fs::write(desktop.0.join("film.mp4"), b"older").unwrap();

    let outgoing = files::gather(&[here.0.join("film.mp4"), here.0.join("Docs")]).unwrap();
    let mut heard: Vec<Progress> = Vec::new();
    let saved = client
        .send_files(&pc.id, &outgoing, &mut |progress| {
            heard.push(progress.clone());
            true
        })
        .unwrap();

    assert_eq!(saved, ["film (2).mp4", "Docs (2)/a.txt", "Docs (2)/sub/b.txt"]);
    assert_eq!(fs::read(desktop.0.join("film (2).mp4")).unwrap(), big);
    assert_eq!(fs::read(desktop.0.join("film.mp4")).unwrap(), b"older");
    assert_eq!(fs::read(desktop.0.join("Docs (2)/a.txt")).unwrap(), b"a");
    assert_eq!(names(&desktop.0), ["Docs", "Docs (2)", "film (2).mp4", "film.mp4"]);
    assert!(names(&desktop.0.join("Docs")).is_empty());

    // The bar moves forward and ends full.
    let last = heard.last().unwrap();
    assert_eq!((last.files_done, last.files), (3, 3));
    assert_eq!(last.bytes_done, last.bytes);
    assert_eq!(last.bytes, big.len() as u64 + 1);
    assert!(heard.windows(2).all(|pair| pair[0].bytes_done <= pair[1].bytes_done));
    assert!(heard.iter().filter(|progress| progress.current == "film.mp4").count() > 2);
    assert_eq!(host.files_report().saved, saved);
}

#[test]
fn a_file_stopped_halfway_leaves_nothing_on_the_pc() {
    let (settings, desktop, here) =
        (Folder::new("settings"), Folder::new("desktop"), Folder::new("here"));
    let host = FakeHost::start_with(Options {
        camera: None,
        files: Some(FilesTo::folder(&desktop.0)),
        ..Options::default()
    });
    let client = Client::open(&settings.0).unwrap();
    let pc = pair(&client, &host);
    fs::write(here.0.join("big.bin"), bytes(4 * 1024 * 1024)).unwrap();

    let outgoing = files::gather(&[here.0.join("big.bin")]).unwrap();
    let stopped =
        client.send_files(&pc.id, &outgoing, &mut |progress| progress.bytes_done < 1024 * 1024);
    assert!(matches!(stopped, Err(Error::Files(FilesRefusal::Stopped))), "{stopped:?}");
    // The PC sees the file end early, and takes it away.
    let start = std::time::Instant::now();
    while host.files_report().failed == 0 {
        assert!(start.elapsed().as_secs() < 15, "the PC never saw the file stop");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(names(&desktop.0).is_empty(), "{:?}", names(&desktop.0));
}

#[test]
fn a_pc_that_takes_no_files_says_so_before_any_leaves() {
    let (settings, here) = (Folder::new("settings"), Folder::new("here"));
    // Like every Sunshine and Apollo, with a Leto beside it for the camera.
    let host = FakeHost::start();
    let client = Client::open(&settings.0).unwrap();
    let pc = pair(&client, &host);
    assert!(!client.return_offer(&pc.id).unwrap().files);
    fs::write(here.0.join("a.txt"), b"a").unwrap();
    let outgoing = files::gather(&[here.0.join("a.txt")]).unwrap();
    let mut asked = false;
    let refused = client.send_files(&pc.id, &outgoing, &mut |_| {
        asked = true;
        true
    });
    assert!(matches!(refused, Err(Error::Files(FilesRefusal::NotTaken))), "{refused:?}");
    assert!(!asked, "nothing left");

    // And nothing at all on Leto's API: refused all the same.
    let stock = FakeHost::start_with(Options { camera: None, ..Options::default() });
    let pc = pair(&client, &stock);
    let refused = client.send_files(&pc.id, &outgoing, &mut |_| true);
    assert!(matches!(refused, Err(Error::Files(FilesRefusal::NotTaken))), "{refused:?}");
}

#[test]
fn nobody_signed_in_on_the_pc_is_told() {
    let (settings, here) = (Folder::new("settings"), Folder::new("here"));
    let host = FakeHost::start_with(Options {
        files: Some(FilesTo(std::sync::Arc::new(|| {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "nobody is signed in"))
        }))),
        ..Options::default()
    });
    let client = Client::open(&settings.0).unwrap();
    let pc = pair(&client, &host);
    fs::write(here.0.join("a.txt"), b"a").unwrap();
    let outgoing = files::gather(&[here.0.join("a.txt")]).unwrap();
    let refused = client.send_files(&pc.id, &outgoing, &mut |_| true);
    assert!(matches!(refused, Err(Error::Files(FilesRefusal::NowhereToPut))), "{refused:?}");
}
