//! The app and a host that runs apart from it, as Leto's service runs one:
//! through the link, the app sees how the host goes, sees a device ask to
//! pair, types its code, and renames and forgets the devices. The screen
//! and the sound are the test card and its melody here.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use leto_client::Client;
use leto_core::engine::{Codec, Codecs};
use leto_host::{
    apps::{Cover, Edit, Runs},
    desktop::{Shared, Sharing},
    link::{self, Link, Served, Status},
    rights::EVERY_RIGHT,
    server::{Card, Tune, permission},
};
use leto_system::pipe::Listener;

/// A fresh folder, gone with the test.
struct Folder(PathBuf);

impl Folder {
    fn new(what: &str) -> Self {
        let path = std::env::temp_dir().join(format!("leto-link-{what}-{}", std::process::id()));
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

/// A port with room around it for the others of a host, below those the
/// system hands out by itself: see `desktop.rs`.
fn free_port() -> u16 {
    static NEXT: Mutex<u16> = Mutex::new(26_100);
    let mut next = NEXT.lock().unwrap();
    while *next < 32_000 {
        let port = *next;
        *next += 64;
        let free = |port: u16| TcpListener::bind(("127.0.0.1", port)).is_ok();
        if free(port) && free(port - 5) && free(port + 13) && free(port + 21) {
            return port;
        }
    }
    panic!("no room for the ports of a host");
}

/// Where this test's host listens to the app, and who may connect there.
fn line(folder: &Folder) -> (PathBuf, Option<String>) {
    if cfg!(windows) {
        let pipe = format!(r"\\.\pipe\leto-link-test-{}", std::process::id());
        (PathBuf::from(pipe), Some(leto_system::service::person().unwrap()))
    } else {
        (folder.0.join("host.sock"), None)
    }
}

/// The host as the link shows it, once it streams.
fn running(link: &Link) -> link::Running {
    match link.status().unwrap() {
        Status::Running(running) => running,
        other => panic!("the host does not stream: {other:?}"),
    }
}

/// Waits until `what` holds, for ten seconds at most.
fn until(what: impl Fn() -> bool, or_else: &str) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(10), "{or_else}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_app_pairs_renames_and_forgets_a_device_of_a_host_apart_from_it() {
    let (kept, settings) = (Folder::new("host"), Folder::new("client"));
    let (at, owner) = line(&kept);
    let listener = Listener::bind(&at, owner.as_deref()).unwrap();
    let served = Arc::new(Served::default());
    thread::spawn({
        let served = Arc::clone(&served);
        move || link::serve(&listener, &served)
    });
    let link = Link::new(&at);

    // Before it streams, the app is told how it goes.
    assert_eq!(link.status().unwrap(), Status::Starting);
    served.failed("this PC has no screen to share at this moment".to_owned());
    assert_eq!(
        link.status().unwrap(),
        Status::Failed { why: "this PC has no screen to share at this moment".to_owned() }
    );
    assert!(!link.forget("ab12").unwrap(), "nothing changes before the host runs");

    let port = free_port();
    let sharing = Sharing {
        name: "Bureau (Leto)".to_owned(),
        port,
        interface: "127.0.0.1".to_owned(),
        announce: false,
        apps: Some(leto_host::apps::usual()),
        ..Sharing::default()
    };
    let shared = Shared::start_with(
        &kept.0.join("host"),
        &sharing,
        Codecs::of(Codec::H264),
        Arc::new(Card),
        Arc::new(Tune),
        None,
    )
    .unwrap();
    let address = shared.host().address();
    served.running(shared);
    let now = running(&link);
    assert_eq!((now.name.as_str(), now.port), ("Bureau (Leto)", port));
    assert_eq!(now.encodes, ["H.264"]);
    assert!(now.asking.is_none() && now.devices.is_empty());

    // A device asks; the app sees it, and types its code.
    let client = Client::open(&settings.0).unwrap();
    let added = client.add(&address).unwrap();
    let pin = client.new_pin().unwrap();
    let paired = thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| running(&link).asking.is_some(), "the app never saw the device ask");
        let asking = running(&link).asking.unwrap();
        assert!(link.type_pin(asking.number, pin, "Salon").unwrap());
        // The same request takes no second code.
        let paired = pairing.join().unwrap().unwrap();
        assert!(!link.type_pin(asking.number, pin, "Salon").unwrap());
        (paired, asking.number)
    });
    assert!(paired.0.paired);
    let now = running(&link);
    assert_eq!(now.outcome.map(|outcome| (outcome.number, outcome.paired)), Some((paired.1, true)));
    assert_eq!(now.devices.len(), 1);
    assert_eq!((now.devices[0].name.as_str(), now.devices[0].streaming), ("Salon", false));
    let key = now.devices[0].key.clone();

    // The output for its microphone, as the person chose it in the app.
    let plays_on = || running(&link).received.expect("it takes a camera").cable;
    assert_eq!(plays_on(), None);
    link.choose_cable(Some("CABLE Input")).unwrap();
    assert_eq!(plays_on().as_deref(), Some("CABLE Input"));

    // The apps, changed from the app: a host apart from it keeps them.
    let apps = || running(&link).apps.expect("it has a list").list;
    assert_eq!(apps().len(), 2);
    // As large as a cover gets: it crosses the link whole.
    let cover = [b"\x89PNG".to_vec(), vec![7; leto_host::apps::LARGEST_COVER - 4]].concat();
    let game = Edit {
        id: None,
        title: "Jeu \u{201c}é\u{201d}".to_owned(),
        runs: Runs { command: Some(r#""C:\Jeux\jeu.exe" -x"#.to_owned()), ..Runs::default() },
        cover: Cover::Own(cover.clone()),
    };
    let id = link.put_app(game.clone()).unwrap().unwrap();
    assert_eq!((apps()[2].title.clone(), apps()[2].runs.clone()), (game.title.clone(), game.runs));
    assert_eq!(link.app_cover(id).unwrap(), Some(cover));
    let nameless =
        Edit { id: Some(id), title: String::new(), runs: Runs::default(), cover: Cover::Kept };
    assert!(link.put_app(nameless).unwrap().is_err(), "the app is told why not");
    link.remove_app(id).unwrap().unwrap();
    assert_eq!(apps().len(), 2);
    assert_eq!(link.app_cover(id).unwrap(), None);

    // Renamed, then forgotten.
    assert!(link.rename(&key, "Bureau").unwrap());
    assert_eq!(running(&link).devices[0].name, "Bureau");
    // What it may do, chosen in the app.
    let rights = || running(&link).devices[0].rights;
    assert_eq!(rights(), Some(EVERY_RIGHT));
    assert!(link.allow(&key, permission::CAMERA, false).unwrap());
    assert_eq!(rights(), Some(EVERY_RIGHT & !permission::CAMERA));
    assert!(!link.allow("ab12", permission::CAMERA, false).unwrap(), "no such device");
    link.end_stream(&key).unwrap();
    assert!(link.forget(&key).unwrap());
    assert!(running(&link).devices.is_empty());
    assert!(!link.forget(&key).unwrap(), "it is gone already");
}

#[test]
fn nobody_answers_where_no_host_listens() {
    let kept = Folder::new("nobody");
    let (at, _) = line(&kept);
    assert!(Link::new(&at).status().is_err());
}
