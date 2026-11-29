//! A PC shared by Leto itself, as a device meets it: on the ports of a real
//! host, paired by a PIN typed on the PC, and the same PC after a restart.
//! The screen and the sound are the test card and its melody here: no
//! runner of the pipeline captures either.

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
    desktop::{DESKTOP, Shared, Sharing},
    server::{Card, Tune},
};

/// A fresh folder, gone with the test.
struct Folder(PathBuf);

impl Folder {
    fn new(what: &str) -> Self {
        let path = std::env::temp_dir().join(format!("leto-desktop-{what}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A port with room around it for the others of a host: five below, and
/// twenty-one above.
fn free_port() -> u16 {
    // Each test looks from where the one before stopped: two that run at
    // once never settle on the same port.
    static NEXT: Mutex<u16> = Mutex::new(42_000);
    let mut next = NEXT.lock().unwrap();
    while *next < 52_000 {
        let port = *next;
        *next += 64;
        let free = |port: u16| TcpListener::bind(("127.0.0.1", port)).is_ok();
        if free(port) && free(port - 5) && free(port + 21) {
            return port;
        }
    }
    panic!("no room for the ports of a host");
}

fn share(folder: &Folder, port: u16) -> Shared {
    let sharing = Sharing {
        name: "Bureau".to_owned(),
        port,
        interface: "127.0.0.1".to_owned(),
        announce: false,
    };
    let start = Instant::now();
    loop {
        // After a restart the ports may take a moment to be free again.
        match Shared::start_with(
            &folder.0,
            &sharing,
            Codecs::of(Codec::H264),
            Arc::new(Card),
            Arc::new(Tune),
        ) {
            Ok(shared) => return shared,
            Err(error) if start.elapsed() < Duration::from_secs(20) => {
                eprintln!("the ports are taken for now: {error}");
                thread::sleep(Duration::from_millis(100));
            }
            Err(error) => panic!("the PC is not shared: {error}"),
        }
    }
}

#[test]
fn a_device_pairs_with_a_pc_shared_by_leto_and_finds_it_again_after_a_restart() {
    let (kept, settings) = (Folder::new("host"), Folder::new("client"));
    let client = Client::open(&settings.0).unwrap();
    let port = free_port();

    let shared = share(&kept, port);
    assert_eq!(shared.host().port(), port);
    assert_eq!(shared.name(), "Bureau");
    let id = shared.host().id().to_owned();

    let added = client.add(&shared.host().address()).unwrap();
    assert_eq!(added.name, "Bureau");
    let pin = client.new_pin().unwrap();
    // The device asks, and waits for its PIN to be typed on the PC.
    let pairing = thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        let asked = Instant::now();
        while !shared.host().awaits_pin() {
            assert!(asked.elapsed() < Duration::from_secs(10), "the device never asked");
            thread::sleep(Duration::from_millis(20));
        }
        shared.host().type_pin(pin);
        pairing.join().unwrap()
    });
    let paired = pairing.unwrap();
    assert!(paired.paired);
    assert_eq!(shared.host().paired_clients(), 1);

    // One app: the desktop of the PC, as it is.
    let apps = client.apps(&paired.id).unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!((apps[0].id, apps[0].title.as_str()), (DESKTOP, "Desktop"));
    drop(shared);

    let shared = share(&kept, port);
    assert_eq!(shared.host().id(), id, "the same PC as before");
    assert_eq!(shared.host().paired_clients(), 1);
    assert_eq!(client.apps(&paired.id).unwrap().len(), 1);
}

#[test]
fn two_pcs_shared_by_leto_are_told_apart() {
    let (first, second) = (Folder::new("first"), Folder::new("second"));
    let one = share(&first, free_port());
    // The first holds its ports: the next free ones are others.
    let other = share(&second, free_port());
    assert_ne!(one.host().id(), other.host().id());
}
