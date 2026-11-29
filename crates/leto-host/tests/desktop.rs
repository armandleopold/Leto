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

use leto_client::{Client, Counter, StreamSettings};
use leto_core::{
    engine::{Codec, Codecs},
    input::{GamepadButtons, GamepadKind, GamepadState, Input, Key, Modifiers, MouseButton},
};
use leto_host::{
    desktop::{Controlled, DESKTOP, Shared, Sharing},
    server::{Card, Controls, Tune},
};

/// What a device did, as the keyboard and the mouse of the PC would have
/// been told, and how often it was all let go.
#[derive(Debug, Default)]
struct Told {
    taken: Mutex<Vec<Input>>,
    let_go: Mutex<u32>,
}

impl Controls for Told {
    fn take(&self, input: Input) {
        self.taken.lock().unwrap().push(input);
    }

    fn let_go(&self) {
        *self.let_go.lock().unwrap() += 1;
    }
}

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
    share_with(folder, port, &Arc::new(Told::default()))
}

fn share_with<C: Controls + 'static>(folder: &Folder, port: u16, controls: &Arc<C>) -> Shared {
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
            Some(Arc::clone(controls) as Arc<dyn Controls>),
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

#[test]
fn what_a_device_does_is_handed_to_the_pc_and_let_go_when_its_stream_ends() {
    let (kept, settings) = (Folder::new("hands"), Folder::new("handy"));
    let client = Client::open(&settings.0).unwrap();
    let told = Arc::new(Told::default());
    let shared = share_with(&kept, free_port(), &told);

    let added = client.add(&shared.host().address()).unwrap();
    let pin = client.new_pin().unwrap();
    shared.host().type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();
    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        codecs: Codecs::of(Codec::H264),
    };
    let counter = Counter::default();
    let session =
        client.play(&paired.id, DESKTOP, small, counter.video(), counter.audio(), |_| {}).unwrap();

    let done = [
        Input::Key { key: Key::letter('W').unwrap(), down: true, modifiers: Modifiers::default() },
        Input::MousePosition { x: 160, y: 90, width: 320, height: 180 },
        Input::MouseButton { button: MouseButton::Left, down: true },
    ];
    for input in done {
        session.send(input).unwrap();
    }
    let asked = Instant::now();
    while told.taken.lock().unwrap().len() < done.len() {
        assert!(asked.elapsed() < Duration::from_secs(10), "the PC was told {told:?}");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*told.taken.lock().unwrap(), done);
    // Handed over, and not kept in a list that grows with the stream.
    assert!(shared.host().inputs().is_empty());
    assert_eq!(*told.let_go.lock().unwrap(), 0);

    // The device leaves with the key and the button still down.
    drop(session);
    let left = Instant::now();
    while *told.let_go.lock().unwrap() == 0 {
        assert!(left.elapsed() < Duration::from_secs(20), "nothing was let go");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_gamepads_of_a_device_are_plugged_into_the_pc_for_as_long_as_its_stream() {
    // Windows plugs gamepads through a driver that no runner of the
    // pipeline has: there the stream is only seen to live with them.
    // Elsewhere nothing is plugged, and what would be is counted.
    let plugs = !cfg!(windows) || leto_system::pads::driver();
    let (kept, settings) = (Folder::new("pads"), Folder::new("paddy"));
    let client = Client::open(&settings.0).unwrap();
    let controlled = Arc::new(Controlled::default());
    let shared = share_with(&kept, free_port(), &controlled);

    let added = client.add(&shared.host().address()).unwrap();
    let pin = client.new_pin().unwrap();
    shared.host().type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();
    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        codecs: Codecs::of(Codec::H264),
    };
    let counter = Counter::default();
    let session =
        client.play(&paired.id, DESKTOP, small, counter.video(), counter.audio(), |_| {}).unwrap();

    // Two gamepads, as two people on one device play.
    let pressed = GamepadState {
        buttons: GamepadButtons::A,
        left_stick: [0.5, -0.5],
        right_trigger: 1.0,
        ..GamepadState::default()
    };
    for number in 0..2 {
        session.send(Input::GamepadArrived { number, kind: GamepadKind::Xbox }).unwrap();
        session.send(Input::Gamepad { number, state: pressed }).unwrap();
    }
    let wait = |until: &dyn Fn(usize) -> bool, what: &str| {
        let asked = Instant::now();
        while !until(controlled.gamepads()) {
            assert!(
                asked.elapsed() < Duration::from_secs(20),
                "{what}: {} gamepads are plugged",
                controlled.gamepads()
            );
            thread::sleep(Duration::from_millis(20));
        }
    };
    if plugs {
        wait(&|plugged| plugged == 2, "two arrived");
        // One is put down.
        session.send(Input::GamepadLeft { number: 0 }).unwrap();
        wait(&|plugged| plugged == 1, "one left");
    } else {
        thread::sleep(Duration::from_millis(500));
        assert_eq!(controlled.gamepads(), 0);
    }
    // The stream goes on with or without them.
    let before = session.arrived().pictures;
    let asked = Instant::now();
    while session.arrived().pictures <= before {
        assert!(asked.elapsed() < Duration::from_secs(20), "the pictures stopped");
        thread::sleep(Duration::from_millis(20));
    }

    // The device leaves with a gamepad in hand, a button down.
    drop(session);
    wait(&|plugged| plugged == 0, "the stream ended");
}
