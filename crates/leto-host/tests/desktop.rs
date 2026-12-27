//! A PC shared by Leto itself, as a device meets it: on the ports of a real
//! host, paired by a PIN typed on the PC, and the same PC after a restart.
//! The screen and the sound are the test card and its melody here: no
//! runner of the pipeline captures either.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use leto_client::{
    CameraRefusal, CameraSettings, Client, Counter, Ended, Error, HostId, HostSummary, Permission,
    Pin, Session, StreamSettings,
    files::{self, FilesRefusal},
};
use leto_core::{
    engine::{Codec, Codecs, SoundLayout},
    input::{GamepadButtons, GamepadKind, GamepadState, Input, Key, Modifiers, MouseButton},
    invite::Invitation,
};
use leto_host::{
    desktop::{self, Controlled, DESKTOP, Shared, Sharing},
    files::FilesTo,
    rights::{AT_FIRST, EVERY_RIGHT},
    server::{
        Card, Controls, Host, Outcome, Packets, Screen, Sound, SoundAsked, Tune, permission,
        source::{Asked, Picture, Pictures, Watching},
    },
};
use leto_media::SoundEncoder;

/// What the devices did, as the keyboard and the mouse of the PC would have
/// been told, by which stream, and the streams that let it all go.
#[derive(Debug, Default)]
struct Told {
    taken: Mutex<Vec<Input>>,
    by: Mutex<Vec<u64>>,
    let_go: Mutex<Vec<u64>>,
}

impl Controls for Told {
    fn take(&self, stream: u64, input: Input) {
        self.by.lock().unwrap().push(stream);
        self.taken.lock().unwrap().push(input);
    }

    fn let_go(&self, stream: u64) {
        self.let_go.lock().unwrap().push(stream);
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
/// thirteen and twenty-one above. All below 32768: from there up, Linux hands
/// ports out to any socket that asks for none in particular (Windows and
/// macOS from 49152), and the client of another test could sit on one that
/// this host only opens as its stream starts.
fn free_port() -> u16 {
    // Each test looks from where the one before stopped: two that run at
    // once never settle on the same port.
    static NEXT: Mutex<u16> = Mutex::new(20_000);
    let mut next = NEXT.lock().unwrap();
    while *next < 26_000 {
        let port = *next;
        *next += 64;
        let free = |port: u16| TcpListener::bind(("127.0.0.1", port)).is_ok();
        if free(port) && free(port - 5) && free(port + 13) && free(port + 21) {
            return port;
        }
    }
    panic!("no room for the ports of a host");
}

fn share(folder: &Folder, port: u16) -> Shared {
    share_with(folder, port, &Arc::new(Told::default()))
}

fn share_with<C: Controls + 'static>(folder: &Folder, port: u16, controls: &Arc<C>) -> Shared {
    share_playing(folder, port, controls, Arc::new(Tune))
}

/// A PC that plays `sound`.
fn share_playing<C: Controls + 'static>(
    folder: &Folder,
    port: u16,
    controls: &Arc<C>,
    sound: Arc<dyn Sound>,
) -> Shared {
    share_as(folder, &sharing(port), controls, sound)
}

fn sharing(port: u16) -> Sharing {
    Sharing {
        name: "Bureau".to_owned(),
        port,
        interface: "127.0.0.1".to_owned(),
        announce: false,
        apps: Some(leto_host::apps::usual()),
        ..Sharing::default()
    }
}

fn share_as<C: Controls + 'static>(
    folder: &Folder,
    sharing: &Sharing,
    controls: &Arc<C>,
    sound: Arc<dyn Sound>,
) -> Shared {
    let start = Instant::now();
    loop {
        // After a restart the ports may take a moment to be free again.
        match Shared::start_with(
            &folder.0,
            sharing,
            Codecs::of(Codec::H264),
            Arc::new(Card),
            Arc::clone(&sound),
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

/// Waits until `what` holds, for ten seconds at most.
fn until(what: impl Fn() -> bool, or_else: &str) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(10), "{or_else}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Pairs with the PC, whose owner then lets every device do everything.
fn pair(client: &Client, host: &Host) -> HostSummary {
    let paired = only_pair(client, host);
    allow_everything(host);
    paired
}

fn allow_everything(host: &Host) {
    for device in host.devices() {
        assert!(host.allow_device(&device.key, EVERY_RIGHT, true));
    }
}

/// Adds the PC and pairs with it, as a person does: the device asks, and
/// its PIN is typed on the PC once the PC asks for it.
fn only_pair(client: &Client, host: &Host) -> HostSummary {
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| host.awaits_pin(), "the device never asked");
        host.type_pin(pin);
        pairing.join().unwrap().unwrap()
    })
}

/// A device that asks to pair and does nothing more: its request, which
/// waits for a PIN for as long as it is kept.
fn ask_to_pair(host: &Host) -> TcpStream {
    ask_to_pair_as(host, "roth")
}

/// The same, from a device that calls itself `name`, written as it goes
/// into an address.
fn ask_to_pair_as(host: &Host, name: &str) -> TcpStream {
    let mut asking = TcpStream::connect(("127.0.0.1", host.port())).unwrap();
    let certificate = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    let certificate: String = certificate.bytes().map(|byte| format!("{byte:02x}")).collect();
    write!(
        asking,
        "GET /pair?uniqueid=0123456789ABCDEF&devicename={name}&phrase=getservercert&salt={}\
         &clientcert={certificate} HTTP/1.1\r\nHost: pc\r\n\r\n",
        "00".repeat(16)
    )
    .unwrap();
    asking
}

/// Whether the PC answered a request to pair that it is over, within ten
/// seconds.
fn was_refused(mut asking: TcpStream) -> bool {
    asking.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut answer = String::new();
    // The PC hangs up once it has answered.
    asking.read_to_string(&mut answer).is_ok() && answer.contains("<paired>0</paired>")
}

/// What a device of Leto calls itself when it asks to pair, as the PC keeps
/// it: the name of its computer, when that says anything.
fn said_by_this_device() -> String {
    let said = gethostname::gethostname().to_string_lossy().trim().to_owned();
    let said = if said.eq_ignore_ascii_case("localhost") { String::new() } else { said };
    said.chars().take(40).collect()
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

    // The apps of a fresh Apollo, with its covers: the desktop of the PC,
    // as it is, and Steam.
    let apps = client.apps(&paired.id).unwrap();
    let titles: Vec<_> = apps.iter().map(|app| (app.id, app.title.as_str())).collect();
    assert_eq!(titles[0], (DESKTOP, "Desktop"));
    assert_eq!(titles[1].1, "Steam Big Picture");
    assert_eq!(apps.len(), 2);
    for (app, offered) in apps.iter().zip(leto_host::apps::usual()) {
        let cover = client.app_image(&paired.id, app.id).unwrap();
        assert!(cover.len() > 1000, "a cover, not a dot");
        assert_eq!(cover, offered.cover);
    }
    drop(shared);

    let shared = share(&kept, port);
    assert_eq!(shared.host().id(), id, "the same PC as before");
    assert_eq!(shared.host().paired_clients(), 1);
    assert_eq!(client.apps(&paired.id).unwrap().len(), 2);
}

/// Armand could not pair with his PC on 2026-11-30. A device waits ninety
/// seconds for its PIN, and the PC waited five minutes: a request the
/// device had given up was still there to take the PIN of the next.
#[test]
fn the_pin_goes_to_the_device_that_asked_last() {
    let (kept, settings) = (Folder::new("last"), Folder::new("latest"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    // Devices that ask one after the other, and wait: each is told that it
    // is over as soon as the next has asked.
    let mut waiting = ask_to_pair(host);
    until(|| host.awaits_pin(), "the PC never asked for a PIN");
    for _ in 0..4 {
        let next = ask_to_pair(host);
        assert!(was_refused(waiting), "an earlier request still waited");
        waiting = next;
    }
    assert!(host.awaits_pin(), "the last one waits");

    // The device the person holds asks in its turn: the PIN typed then is
    // its own.
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    let paired = thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        assert!(was_refused(waiting), "the request before it still waited");
        until(|| host.awaits_pin(), "the device never asked");
        host.type_pin(pin);
        pairing.join().unwrap().unwrap()
    });
    assert!(paired.paired);
    assert_eq!(host.paired_clients(), 1);
    assert!(!host.awaits_pin());
}

#[test]
fn a_device_that_hangs_up_no_longer_waits_for_its_pin() {
    let (kept, settings) = (Folder::new("hung"), Folder::new("hanging"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    let asking = ask_to_pair(host);
    until(|| host.awaits_pin(), "the PC never asked for a PIN");
    drop(asking);
    until(|| !host.awaits_pin(), "the PC still asks for the PIN of a device that left");

    // A PIN typed for nobody is not kept for the next device.
    let pin = client.new_pin().unwrap();
    let other = (0..).map(|_| client.new_pin().unwrap()).find(|other| *other != pin).unwrap();
    host.type_pin(other);
    let added = client.add(&host.address()).unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| host.awaits_pin(), "the device never asked");
        // Still waiting a moment later: the PIN typed earlier did not answer.
        thread::sleep(Duration::from_millis(200));
        assert!(host.awaits_pin() && !pairing.is_finished());
        host.type_pin(pin);
        assert!(pairing.join().unwrap().unwrap().paired);
    });
}

#[test]
fn a_pin_nobody_types_ends_the_wait() {
    let kept = Folder::new("patience");
    let sharing = Sharing {
        name: "Bureau".to_owned(),
        port: free_port(),
        interface: "127.0.0.1".to_owned(),
        announce: false,
        apps: Some(leto_host::apps::usual()),
        ..Sharing::default()
    };
    let mut options = desktop::options(
        &kept.0,
        &sharing,
        Arc::new(leto_host::apps::Starts::new(leto_host::apps::usual())),
        Codecs::of(Codec::H264),
        Arc::new(Card),
        Arc::new(Tune),
        None,
    )
    .unwrap();
    options.pin_patience = Duration::from_millis(300);
    let host = Host::start(options).unwrap();

    let asking = ask_to_pair(&host);
    until(|| host.awaits_pin(), "the PC never asked for a PIN");
    assert!(was_refused(asking));
    assert!(!host.awaits_pin(), "the PC still asks for a PIN nobody waits for");
}

/// A device starts its pairing over, as when the person cancels and asks
/// again: the PIN of the second time pairs, whatever the first left.
/// Connections that say nothing, to every port of the PC that is open
/// without a stream, more than it takes at once.
fn silent_strangers(host: &Host) -> Vec<TcpStream> {
    let ports = [host.port(), host.port() - 5, host.port() + 13];
    let connect = |port| TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), SHORT).ok();
    ports.iter().flat_map(|port| (0..150).filter_map(move |_| connect(*port))).collect()
}

const SHORT: Duration = Duration::from_secs(2);

#[test]
fn a_device_keeps_waiting_for_its_pin_however_many_others_connect() {
    let kept = Folder::new("crowd");
    let shared = share(&kept, free_port());
    let host = shared.host();
    let mut asking = ask_to_pair(host);
    until(|| host.awaits_pin(), "the device never asked");

    let strangers = silent_strangers(host);
    assert!(strangers.len() > 200, "{} connected", strangers.len());
    thread::sleep(Duration::from_millis(300));
    assert!(host.awaits_pin(), "the device was cut off");
    host.type_pin("1234".parse().unwrap());
    asking.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut answer = String::new();
    asking.read_to_string(&mut answer).unwrap();
    assert!(answer.contains("<paired>1</paired>"), "{answer}");
}

#[test]
fn a_pc_everyone_connects_to_still_answers_and_stops_at_once() {
    let (kept, settings) = (Folder::new("besieged"), Folder::new("besieger"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let paired = pair(&client, shared.host());
    let mut strangers = silent_strangers(shared.host());
    let since = Instant::now();
    assert!(!client.apps(&paired.id).unwrap().is_empty());
    assert!(since.elapsed() < Duration::from_secs(5), "{:?}", since.elapsed());

    // One more waits for a PIN: it is let go like the others.
    strangers.push(ask_to_pair(shared.host()));
    until(|| shared.host().awaits_pin(), "the device never asked");
    let since = Instant::now();
    drop(shared);
    assert!(since.elapsed() < Duration::from_secs(5), "{:?}", since.elapsed());
    for mut stranger in strangers {
        stranger.set_read_timeout(Some(SHORT)).unwrap();
        let silent = stranger.read_to_end(&mut Vec::new()).err().is_some_and(|error| {
            matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
        });
        assert!(!silent, "a connection outlived the PC that took it");
    }
}

#[test]
fn a_device_that_asks_again_pairs_with_the_pin_of_its_last_request() {
    let (kept, settings) = (Folder::new("again"), Folder::new("asking"));
    let client = Arc::new(Client::open(&settings.0).unwrap());
    let shared = share(&kept, free_port());
    let host = shared.host();
    let added = client.add(&host.address()).unwrap();

    // The first time, the device waits and nobody types: the request is
    // left to wait, as Leto leaves it when the person cancels.
    let first = client.new_pin().unwrap();
    let left = thread::spawn({
        let (client, id) = (Arc::clone(&client), added.id.clone());
        move || client.pair(&id, first)
    });
    until(|| host.awaits_pin(), "the device never asked");

    let second: Pin =
        (0..).map(|_| client.new_pin().unwrap()).find(|second| *second != first).unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, second));
        // The first request is over once the second is there.
        until(|| left.is_finished(), "the first request still waits");
        until(|| host.awaits_pin(), "the device never asked again");
        host.type_pin(second);
        assert!(pairing.join().unwrap().unwrap().paired);
    });
    assert!(left.join().unwrap().is_err());
    assert_eq!(host.paired_clients(), 1);
    assert_eq!(client.apps(&added.id).unwrap().len(), 2);
}

#[test]
fn the_pc_says_which_device_asks_to_pair() {
    let kept = Folder::new("asking");
    let shared = share(&kept, free_port());
    let host = shared.host();
    assert_eq!(host.asking(), None);

    let first = ask_to_pair_as(host, "Pixel%209%20Pro");
    until(|| host.awaits_pin(), "the PC never asked for a PIN");
    let asking = host.asking().unwrap();
    assert_eq!(asking.name, "Pixel 9 Pro");
    assert_eq!(asking.address, Some("127.0.0.1".parse().unwrap()));

    // Another device asks: it is the one the PC asks about, with a number
    // of its own.
    let second = ask_to_pair(host);
    assert!(was_refused(first));
    let then = host.asking().unwrap();
    assert!(then.number > asking.number);
    assert_eq!(then.name, "", "what every Moonlight calls itself says nothing");

    drop(second);
    until(|| host.asking().is_none(), "the PC still asks about a device that left");
}

#[test]
fn a_device_goes_by_the_name_typed_with_its_pin_and_can_be_renamed_and_unpaired() {
    let (kept, settings) = (Folder::new("named"), Folder::new("naming"));
    let client = Client::open(&settings.0).unwrap();
    let port = free_port();
    let shared = share(&kept, port);
    let host = shared.host();
    assert!(host.devices().is_empty());

    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    let number = thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| host.awaits_pin(), "the device never asked");
        let number = host.asking().unwrap().number;
        host.type_pin_named(pin, "  Portable du salon ");
        assert!(pairing.join().unwrap().unwrap().paired);
        number
    });
    assert_eq!(host.outcome(), Some(Outcome { number, paired: true }));
    let devices = host.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Portable du salon");
    assert!(!devices[0].streaming);
    let key = devices[0].key.clone();

    // Renamed, and the same device under its new name after a restart.
    assert!(host.rename_device(&key, "Portable"));
    assert!(!host.rename_device("0123456789abcdef", "Nobody"));
    drop(shared);
    let shared = share(&kept, port);
    let host = shared.host();
    let devices = host.devices();
    assert_eq!((devices[0].key.as_str(), devices[0].name.as_str()), (key.as_str(), "Portable"));
    assert_eq!(client.apps(&added.id).unwrap().len(), 2);

    // Unpaired on the PC: the device is no longer let in.
    assert!(host.forget_device(&key));
    assert!(!host.forget_device(&key));
    assert!(host.devices().is_empty());
    assert!(client.apps(&added.id).is_err());
}

#[test]
fn a_device_without_a_typed_name_goes_by_what_it_calls_itself() {
    let (kept, settings) = (Folder::new("said"), Folder::new("saying"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    pair(&client, host);
    // A device of Leto gives the name of its computer.
    assert_eq!(host.devices()[0].name, said_by_this_device());

    // It pairs again, as after it forgot the PC, with a name this time:
    // the same device, under that name.
    let key = host.devices()[0].key.clone();
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| host.awaits_pin(), "the device never asked again");
        host.type_pin_named(pin, "Tour");
        assert!(pairing.join().unwrap().unwrap().paired);
    });
    let devices = host.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!((devices[0].key.as_str(), devices[0].name.as_str()), (key.as_str(), "Tour"));
}

/// The window that asks for a code is about one request: a code typed in
/// it is for that request, and not for a device that asked in the meantime.
#[test]
fn a_pin_typed_for_a_request_goes_to_that_request_and_no_other() {
    let (kept, settings) = (Folder::new("for"), Folder::new("fore"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    // A device asks, and the person starts to type its code.
    let earlier = ask_to_pair_as(host, "Pixel");
    until(|| host.awaits_pin(), "the PC never asked for a PIN");
    let first = host.asking().unwrap().number;

    // Another device asks before the code is in.
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        assert!(was_refused(earlier), "the earlier request still waited");
        until(|| host.awaits_pin(), "the device never asked");
        let second = host.asking().unwrap().number;
        assert!(second > first);

        // The code typed for the first is nobody's, even when it is the
        // code of the device that waits now.
        assert!(!host.type_pin_for(first, pin, "Pixel"));
        thread::sleep(Duration::from_millis(200));
        assert!(host.awaits_pin() && !pairing.is_finished());

        assert!(host.type_pin_for(second, pin, " Salon "));
        assert!(pairing.join().unwrap().unwrap().paired);
        // Nobody waits any more.
        assert!(!host.type_pin_for(second, pin, "Salon"));
    });
    let devices = host.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Salon");
}

/// The window proposes a name for the device that asks: the one it has on
/// this PC when it pairs again, which it keeps unless another is typed.
#[test]
fn a_device_that_pairs_again_is_asked_about_under_the_name_it_has() {
    let (kept, settings) = (Folder::new("known"), Folder::new("knowing"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    // The device asks and pairs under `name`: what the PC said of it while
    // it waited.
    let pair_under = |name: &str| {
        let added = client.add(&host.address()).unwrap();
        let pin = client.new_pin().unwrap();
        thread::scope(|scope| {
            let pairing = scope.spawn(|| client.pair(&added.id, pin));
            until(|| host.awaits_pin(), "the device never asked");
            let asking = host.asking().unwrap();
            assert!(host.type_pin_for(asking.number, pin, name));
            assert!(pairing.join().unwrap().unwrap().paired);
            asking
        })
    };

    // The first time, the PC only has what the device calls itself.
    let first = pair_under("Portable du salon");
    assert_eq!(first.name, said_by_this_device());
    assert_eq!(first.address, Some("127.0.0.1".parse().unwrap()));

    // It pairs again, and the name is left out this time.
    let again = pair_under("");
    assert!(again.number > first.number);
    assert_eq!(again.name, "Portable du salon");
    let devices = host.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Portable du salon");
}

#[test]
fn the_pc_knows_that_the_pin_typed_was_not_the_one_the_device_showed() {
    let (kept, settings) = (Folder::new("wrong"), Folder::new("wronged"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    let other = (0..).map(|_| client.new_pin().unwrap()).find(|other| *other != pin).unwrap();
    let number = thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| host.awaits_pin(), "the device never asked");
        let number = host.asking().unwrap().number;
        host.type_pin(other);
        assert!(pairing.join().unwrap().is_err());
        number
    });
    until(
        || host.outcome() == Some(Outcome { number, paired: false }),
        "the PC never heard that the pairing failed",
    );
    assert!(host.devices().is_empty());

    // The next try, with the right PIN, pairs.
    assert!(pair(&client, host).paired);
    assert_eq!(host.devices().len(), 1);
}

#[test]
fn the_pc_says_which_device_streams_and_ends_its_stream_when_it_is_unpaired() {
    let (kept, settings) = (Folder::new("streams"), Folder::new("streaming"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();
    let paired = pair(&client, host);
    let key = host.devices()[0].key.clone();

    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        sound: SoundLayout::Stereo,
        codecs: Codecs::of(Codec::H264),
        full_colour: false,
        hdr: Codecs::NONE,
    };
    let counter = Counter::default();
    let (tell, told) = std::sync::mpsc::channel();
    let ended = move |_| {
        let _ = tell.send(());
    };
    let session =
        client.play(&paired.id, DESKTOP, small, counter.video(), counter.audio(), ended).unwrap();
    until(|| host.devices()[0].streaming, "the PC never said that the device streams");

    // Unpaired while it streams: the stream ends with the pairing.
    assert!(host.forget_device(&key));
    told.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    drop(session);
    assert!(host.devices().is_empty());
    assert!(client.apps(&paired.id).is_err());
}

#[test]
fn a_stream_the_owner_ends_is_over_for_the_device() {
    let (kept, settings) = (Folder::new("ended"), Folder::new("ending"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();
    let paired = pair(&client, host);
    let key = host.devices()[0].key.clone();

    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        sound: SoundLayout::Stereo,
        codecs: Codecs::of(Codec::H264),
        full_colour: false,
        hdr: Codecs::NONE,
    };
    let counter = Counter::default();
    let (tell, told) = std::sync::mpsc::channel();
    let ended = move |why| {
        let _ = tell.send(why);
    };
    let session =
        client.play(&paired.id, DESKTOP, small, counter.video(), counter.audio(), ended).unwrap();
    until(|| host.devices()[0].streaming, "the PC never said that the device streams");

    // A stream that ends while its app runs is a lost one, which a Leto
    // takes up again by itself: the one the owner ends is over.
    host.end_stream_of(&key);
    let why = told.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    assert_eq!(why, Ended::ByHost);
    drop(session);
    // The device stays paired, and streams again when it asks.
    assert!(!host.devices()[0].streaming);
    assert!(client.apps(&paired.id).is_ok());
}

/// A device that watches the PC, and why its stream ended once it has.
struct Watcher {
    session: Session,
    counter: Counter,
    ended: Receiver<Ended>,
}

impl Watcher {
    fn new(client: &Client, id: &HostId, settings: StreamSettings) -> Self {
        let counter = Counter::default();
        let (tell, ended) = mpsc::channel();
        let ending = move |why| {
            let _ = tell.send(why);
        };
        let session = client
            .play(id, DESKTOP, settings, counter.video(), counter.audio(), ending)
            .expect("the PC streams");
        Self { session, counter, ended }
    }

    /// Waits for `more` pictures and sound: the stream plays.
    fn plays(&self, more: u64) {
        let before = self.counter.tally();
        until(
            || {
                let now = self.counter.tally();
                now.frames >= before.frames + more && now.audio_packets > before.audio_packets
            },
            "the stream stopped",
        );
        assert_eq!(self.ended.try_recv().ok(), None, "the stream ended");
    }
}

#[test]
fn several_devices_watch_the_same_pc_at_once() {
    let (kept, one, two) = (Folder::new("shared"), Folder::new("one"), Folder::new("two"));
    let told = Arc::new(Told::default());
    let shared = share_with(&kept, free_port(), &told);
    let host = shared.host();
    let laptop = Client::open(&one.0).unwrap();
    let phone = Client::open(&two.0).unwrap();
    let id = pair(&laptop, host).id;
    assert_eq!(pair(&phone, host).id, id);
    let streaming = || host.devices().iter().map(|device| device.streaming).collect::<Vec<_>>();

    // Each in a size of its own.
    let first = Watcher::new(&laptop, &id, small());
    first.plays(5);
    let other = StreamSettings { width: 480, height: 270, ..small() };
    let second = Watcher::new(&phone, &id, other);
    second.plays(5);
    first.plays(5);
    assert_eq!(streaming(), [true, true]);
    let sizes = [&first, &second]
        .map(|watcher| watcher.counter.tally().setup.expect("pictures came"))
        .map(|setup| (setup.width, setup.height));
    assert_eq!(sizes, [(320, 180), (480, 270)]);

    // What one holds stays held when the other leaves.
    for (watcher, letter) in [(&first, 'A'), (&second, 'B')] {
        let key = Key::letter(letter).unwrap();
        let held = Input::Key { key, down: true, modifiers: Modifiers::default() };
        let before = told.taken.lock().unwrap().len();
        watcher.session.send(held).unwrap();
        until(|| told.taken.lock().unwrap().len() > before, "the PC was told nothing");
        assert_eq!(told.taken.lock().unwrap().last(), Some(&held));
    }
    let by = told.by.lock().unwrap().clone();
    assert_ne!(by[0], by[1]);
    drop(first);
    until(|| streaming() == [false, true], "the PC never saw the first device leave");
    until(|| !told.let_go.lock().unwrap().is_empty(), "the key it held stayed down");
    second.plays(5);
    assert_eq!(*told.let_go.lock().unwrap(), by[..1]);

    // It comes back, and the other sees nothing of it.
    let first = Watcher::new(&laptop, &id, small());
    first.plays(5);
    second.plays(5);

    // The same device asking again takes the place of its own stream only.
    let again = Watcher::new(&laptop, &id, small());
    again.plays(5);
    second.plays(5);
    assert_eq!(streaming(), [true, true]);
    drop(first);
    again.plays(5);

    // One of them closes the app, for both.
    phone.quit_app(&id).unwrap();
    for watcher in [again, second] {
        let why = watcher.ended.recv_timeout(Duration::from_secs(20)).expect("it went on");
        assert_eq!(why, Ended::ByHost);
    }
    assert_eq!(host.running_app(), None);
}

#[test]
fn the_owner_ends_the_stream_of_one_device_and_the_others_go_on() {
    let (kept, one, two) = (Folder::new("away"), Folder::new("sent"), Folder::new("stays"));
    let shared = share(&kept, free_port());
    let host = shared.host();
    let sent = Client::open(&one.0).unwrap();
    let stays = Client::open(&two.0).unwrap();
    let id = pair(&sent, host).id;
    pair(&stays, host);
    let first = Watcher::new(&sent, &id, small());
    let second = Watcher::new(&stays, &id, small());
    first.plays(3);
    second.plays(3);

    // Over for the one, which would otherwise ask for it again by itself.
    host.end_stream_of(&host.devices()[0].key);
    let why = first.ended.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    assert_eq!(why, Ended::ByHost);
    second.plays(5);
    assert!(host.running_app().is_some());

    // The person asks for it again: it joins what runs.
    let first = Watcher::new(&sent, &id, small());
    first.plays(3);
    second.plays(3);
    assert!(host.devices().iter().all(|device| device.streaming));

    // What is taken from one is taken from that one alone.
    let watching = permission::VIEW_STREAMS | permission::LAUNCH_APPS;
    assert!(host.allow_device(&host.devices()[1].key, watching, false));
    second.ended.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    first.plays(5);
}

/// A PC that plays nothing, and says so in packets like any other.
#[derive(Debug)]
struct Silence;

struct Silent {
    encoder: SoundEncoder,
    moment: Vec<f32>,
}

impl Sound for Silence {
    fn open(&self, asked: SoundAsked) -> Option<Box<dyn Packets>> {
        let moment = vec![0.0; SoundEncoder::SAMPLES * asked.coding.layout.channels()];
        Some(Box::new(Silent { encoder: SoundEncoder::new(asked.coding).ok()?, moment }))
    }
}

impl Packets for Silent {
    fn next(&mut self) -> Option<&[u8]> {
        thread::sleep(Duration::from_millis(5));
        self.encoder.encode(&self.moment).ok()
    }

    fn loudest(&self) -> f32 {
        self.encoder.loudest()
    }
}

#[test]
fn a_film_nobody_touches_keeps_its_stream() {
    // The melody of the test card stands for the film.
    let (kept, settings) = (Folder::new("cinema"), Folder::new("couch"));
    let shared = share(&kept, free_port());
    let host = shared.host();
    // Longer than a sound goes on before it counts.
    host.end_idle_after(Some(Duration::from_secs(5)));
    let client = Client::open(&settings.0).unwrap();
    let id = pair(&client, host).id;
    let watcher = Watcher::new(&client, &id, small());
    let ended = watcher.ended.recv_timeout(Duration::from_secs(10)).ok();
    assert_eq!(ended, None, "the stream ended during the film");
    watcher.plays(3);
}

#[test]
fn the_stream_of_a_device_nobody_touches_ends_and_the_app_stays_open() {
    let (kept, one, two) = (Folder::new("idle"), Folder::new("asleep"), Folder::new("awake"));
    let shared = share_playing(&kept, free_port(), &Arc::new(Told::default()), Arc::new(Silence));
    let host = shared.host();
    let asleep = Client::open(&one.0).unwrap();
    let awake = Client::open(&two.0).unwrap();
    let id = pair(&asleep, host).id;
    pair(&awake, host);
    let first = Watcher::new(&asleep, &id, small());
    let second = Watcher::new(&awake, &id, small());
    first.plays(3);
    second.plays(3);

    // Never, until the owner says when.
    assert_eq!(host.ends_idle_after(), None);
    let move_mouse = || second.session.send(Input::MouseMove { dx: 1, dy: 0 }).unwrap();
    move_mouse();
    host.end_idle_after(Some(Duration::from_secs(3)));
    let start = Instant::now();
    let why = loop {
        if let Ok(why) = first.ended.try_recv() {
            break why;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "the stream went on");
        move_mouse();
        thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(why, Ended::Idle);
    assert_eq!(second.ended.try_recv().ok(), None, "the mouse of this one moved");
    assert!(host.running_app().is_some());

    // Nobody touches the last one either: the app stays open, and the person
    // finds it again.
    let why = second.ended.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    assert_eq!(why, Ended::Idle);
    assert!(host.running_app().is_some());
    host.end_idle_after(None);
    let first = Watcher::new(&asleep, &id, small());
    first.plays(3);
}

#[test]
fn a_device_that_sends_a_file_keeps_its_stream_until_it_arrived() {
    const LIMIT: Duration = Duration::from_secs(2);
    let (kept, settings) = (Folder::new("receiving"), Folder::new("sending"));
    let received = kept.0.join("received");
    fs::create_dir_all(&received).unwrap();
    let sharing = Sharing { files: FilesTo::folder(&received), ..sharing(free_port()) };
    let shared = share_as(&kept, &sharing, &Arc::new(Told::default()), Arc::new(Silence));
    let host = shared.host();
    let client = Client::open(&settings.0).unwrap();
    let id = pair(&client, host).id;
    let watcher = Watcher::new(&client, &id, small());
    watcher.plays(3);

    let file = settings.0.join("film.mp4");
    // More than the system takes at once, so that the PC waits for the rest.
    fs::write(&file, vec![7; 16 << 20]).unwrap();
    let outgoing = files::gather(&[file]).unwrap();
    host.end_idle_after(Some(LIMIT));
    let start = Instant::now();
    let sent = client.send_files(&id, &outgoing, &mut |progress| {
        // As on a slow network: twice the time a device may do nothing.
        if progress.bytes_done < progress.bytes && start.elapsed() < LIMIT * 2 {
            thread::sleep(Duration::from_millis(50));
        }
        true
    });
    assert_eq!(sent.unwrap(), ["film.mp4"]);
    assert!(start.elapsed() >= LIMIT * 2, "the file went too fast to tell");
    assert_eq!(watcher.ended.try_recv().ok(), None, "the stream ended during the file");

    // Nothing is on its way any more: the person has as long as ever.
    let arrived = Instant::now();
    let why = watcher.ended.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    assert_eq!(why, Ended::Idle);
    assert!(arrived.elapsed() + Duration::from_millis(500) >= LIMIT, "{:?}", arrived.elapsed());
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

    let paired = pair(&client, shared.host());
    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        sound: SoundLayout::Stereo,
        codecs: Codecs::of(Codec::H264),
        full_colour: false,
        hdr: Codecs::NONE,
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
    assert!(told.let_go.lock().unwrap().is_empty());

    // The device leaves with the key and the button still down.
    drop(session);
    let left = Instant::now();
    while told.let_go.lock().unwrap().is_empty() {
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

    let paired = pair(&client, shared.host());
    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        sound: SoundLayout::Stereo,
        codecs: Codecs::of(Codec::H264),
        full_colour: false,
        hdr: Codecs::NONE,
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

/// Stands between a device and the plain HTTP port `upstream`, and adds the
/// code of the device to its request to pair, as Leto did up to 0.2.4.
/// Returns the port to reach it at.
fn as_an_earlier_leto(upstream: String, pin: Pin) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut device in listener.incoming().flatten() {
            let upstream = upstream.clone();
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match device.read(&mut chunk) {
                        Ok(read) if read > 0 => request.extend_from_slice(&chunk[..read]),
                        _ => return,
                    }
                }
                let request = String::from_utf8(request).unwrap();
                let with_code = format!("phrase=getservercert&letopin={pin}");
                let request = request.replace("phrase=getservercert", &with_code);
                let Ok(mut host) = TcpStream::connect(&upstream) else { return };
                let mut answer = Vec::new();
                if host.write_all(request.as_bytes()).is_ok()
                    && host.read_to_end(&mut answer).is_ok()
                {
                    let _ = device.write_all(&answer);
                }
            });
        }
    });
    port
}

#[test]
fn the_code_a_leto_shows_is_typed_on_the_pc() {
    let (kept, settings) = (Folder::new("typed"), Folder::new("typing"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    let added = client.add(&host.address()).unwrap();
    assert_eq!(added.kind, leto_core::model::HostKind::Leto);
    let pin = client.new_pin().unwrap();
    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        until(|| host.awaits_pin(), "the device never asked");
        let asking = host.asking().unwrap();
        assert!(host.type_pin_for(asking.number, pin, "Pixel"));
        assert!(pairing.join().unwrap().unwrap().paired);
    });
    assert_eq!(host.devices()[0].name, "Pixel");
}

/// Leto up to 0.2.4 sends its code with its request. It still pairs, and
/// only once its code is typed on the PC.
#[test]
fn a_code_that_comes_with_the_request_of_an_earlier_leto_is_left_alone() {
    let (kept, settings) = (Folder::new("earlier"), Folder::new("earliest"));
    let client = Client::open(&settings.0).unwrap();
    let shared = share(&kept, free_port());
    let host = shared.host();

    let pin: Pin = "1234".parse().unwrap();
    let port = as_an_earlier_leto(host.address(), pin);
    let added = client.add(&format!("127.0.0.1:{port}")).unwrap();
    let ask = |typed: Pin| {
        thread::scope(|scope| {
            let pairing = scope.spawn(|| client.pair(&added.id, pin));
            until(|| host.awaits_pin(), "the device never asked");
            let asking = host.asking().unwrap();
            assert!(!format!("{asking:?}").contains("1234"));
            // Nothing happens by itself.
            thread::sleep(Duration::from_millis(300));
            assert!(host.awaits_pin() && host.devices().is_empty());
            assert!(host.type_pin_for(asking.number, typed, "Pixel"));
            pairing.join().unwrap()
        })
    };
    assert!(ask("4321".parse().unwrap()).is_err(), "what counts is what was typed");
    assert!(host.devices().is_empty());
    assert!(ask(pin).unwrap().paired);
    assert_eq!(host.devices().len(), 1);
}

/// Armand's PC, served by Leto itself, offered the desktop alone on
/// 2026-12-06, where Apollo offers Steam too. Starting an app runs what it
/// says on the PC, and closing it puts back what it changed.
#[cfg(unix)]
#[test]
fn an_app_runs_on_the_pc_while_it_is_open() {
    use leto_host::apps::{Offered, Preparation, Runs};

    let (kept, settings, place) =
        (Folder::new("app"), Folder::new("app-device"), Folder::new("app-place"));
    fs::create_dir_all(&place.0).unwrap();
    let game = Offered {
        id: 42,
        title: "Tom & Jerry".to_owned(),
        cover: b"\x89PNG game".to_vec(),
        runs: Runs {
            preparations: vec![Preparation {
                run: Some("echo prepared >> said".to_owned()),
                undo: Some("echo undone >> said".to_owned()),
            }],
            detached: Vec::new(),
            command: Some("echo playing >> said; sleep 60".to_owned()),
            folder: Some(place.0.clone()),
        },
    };
    let sharing = Sharing {
        name: "Bureau".to_owned(),
        port: free_port(),
        interface: "127.0.0.1".to_owned(),
        announce: false,
        apps: Some(vec![game]),
        ..Sharing::default()
    };
    let shared = Shared::start_with(
        &kept.0,
        &sharing,
        Codecs::of(Codec::H264),
        Arc::new(Card),
        Arc::new(Tune),
        None,
    )
    .unwrap();
    let host = shared.host();
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, host);
    let apps = client.apps(&paired.id).unwrap();
    assert_eq!((apps[0].id, apps[0].title.as_str()), (42, "Tom & Jerry"));
    assert_eq!(client.app_image(&paired.id, 42).unwrap(), b"\x89PNG game");

    let small = StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        virtual_display: false,
        optimize_games: true,
        sound_on_pc: false,
        sound: SoundLayout::Stereo,
        codecs: Codecs::of(Codec::H264),
        full_colour: false,
        hdr: Codecs::NONE,
    };
    let counter = Counter::default();
    let said = || fs::read_to_string(place.0.join("said")).unwrap_or_default();
    let session =
        client.play(&paired.id, 42, small, counter.video(), counter.audio(), |_| {}).unwrap();
    until(|| said() == "prepared\nplaying\n", "the app never started on the PC");

    drop(session);
    client.quit_app(&paired.id).unwrap();
    until(|| said() == "prepared\nplaying\nundone\n", "what the app changed was never put back");
}

/// Armand, 2026-12-21: an app set up on the PC after the device paired
/// never showed on the device, however often it opened the PC again. The
/// PC lists its apps as they are when the device asks, not as they were
/// when Leto started.
#[test]
fn an_app_set_up_while_the_pc_is_shared_is_listed() {
    use leto_host::apps::{Cover, Edit, Runs};

    let (kept, settings) = (Folder::new("set-up"), Folder::new("set-up-device"));
    let shared = share(&kept, free_port());
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, shared.host());
    let titles = |client: &Client| -> Vec<String> {
        client.apps(&paired.id).unwrap().into_iter().map(|app| app.title).collect()
    };
    assert_eq!(titles(&client), ["Desktop", "Steam Big Picture"]);

    // The owner adds an app, with its own cover, while the PC is shared.
    let game = Edit {
        id: None,
        title: "New game".to_owned(),
        runs: Runs { command: Some("game".to_owned()), ..Runs::default() },
        cover: Cover::Own(b"\x89PNG new game".to_vec()),
    };
    let id = shared.apps().put(game).unwrap();
    assert_eq!(titles(&client), ["Desktop", "Steam Big Picture", "New game"]);
    assert_eq!(client.app_image(&paired.id, id).unwrap(), b"\x89PNG new game");

    // And an app taken away is gone, for a device that opens the PC again
    // too: what it remembers of the PC does not keep it.
    shared.apps().remove(id).unwrap();
    let again = Client::open(&settings.0).unwrap();
    assert_eq!(titles(&again), ["Desktop", "Steam Big Picture"]);
}

/// Without Apollo, only Leto can tell a device what wakes this PC.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_paired_device_is_told_the_card_that_wakes_this_pc() {
    // A computer with no network card, or only a tunnel, has none to tell.
    let has_one = leto_host::invite::main_address().is_some_and(|main| {
        if_addrs::get_if_addrs().unwrap().iter().any(|card| {
            card.ip() == main && leto_system::link::card(&card.name, card.index).is_some()
        })
    });
    let (kept, settings) = (Folder::new("card"), Folder::new("card-device"));
    let shared = share(&kept, free_port());
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, shared.host());
    assert_eq!(paired.wakeable, has_one);
}

/// The invitation of `shared` as a device of these tests can use it: they
/// share on this very computer only.
fn invited_by(shared: &Shared) -> Invitation {
    let mut invitation: Invitation = shared.invite().unwrap().to_string().parse().unwrap();
    assert!(!invitation.addresses.is_empty());
    invitation.addresses = vec!["127.0.0.1".parse().unwrap()];
    invitation
}

#[test]
fn a_device_that_reads_the_qr_code_pairs_without_anyone_typing_its_pin() {
    let (folder, device) = (Folder::new("invite"), Folder::new("invite-device"));
    let shared = share(&folder, free_port());
    let client = Client::open(&device.0).unwrap();
    assert!(!shared.host().invites());

    let invitation = invited_by(&shared);
    assert!(shared.host().invites());
    let paired = client.join(&invitation).unwrap();

    assert!(paired.paired);
    assert_eq!(paired.id.0, shared.host().id());
    assert!(shared.host().asking().is_none(), "nobody is asked for a PIN");
    assert!(shared.host().outcome().unwrap().paired);
    let devices = shared.host().devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, said_by_this_device());
    assert!(!client.apps(&paired.id).unwrap().is_empty());

    // Read again by the same device, it is the same PC: nothing to do.
    assert!(!shared.host().invites());
    assert!(client.join(&invitation).unwrap().paired);
    assert_eq!(shared.host().devices().len(), 1);

    // And it is kept, as any paired PC.
    drop(client);
    assert!(Client::open(&device.0).unwrap().hosts()[0].paired);
}

#[test]
fn a_qr_code_works_once_and_no_longer_once_put_away_or_replaced() {
    let (folder, first) = (Folder::new("once"), Folder::new("once-first"));
    let second = Folder::new("once-second");
    let shared = share(&folder, free_port());
    let first = (Client::open(&first.0).unwrap(), first);
    let second = (Client::open(&second.0).unwrap(), second);
    let over = |result: Result<HostSummary, Error>| {
        assert!(matches!(result, Err(Error::InvitationOver)), "{result:?}");
    };

    let used = invited_by(&shared);
    first.0.join(&used).unwrap();
    over(second.0.join(&used));

    let replaced = invited_by(&shared);
    let put_away = invited_by(&shared);
    over(second.0.join(&replaced));
    shared.host().withdraw_invitation();
    over(second.0.join(&put_away));

    // Too old.
    let old = invited_by(&shared);
    shared.host().invite(old.pin, &old.secret, Duration::ZERO);
    over(second.0.join(&old));
    assert_eq!(shared.host().devices().len(), 1);
}

#[test]
fn a_qr_code_pairs_with_the_pc_that_shows_it_and_no_other() {
    let (folder, device) = (Folder::new("other"), Folder::new("other-device"));
    let shared = share(&folder, free_port());
    let client = Client::open(&device.0).unwrap();

    // The PC answers with another certificate than the one of the code: a
    // machine that took its address, and its id. It gets no further.
    let mut invitation = invited_by(&shared);
    invitation.fingerprint[0] ^= 1;
    let refused = client.join(&invitation);
    assert!(matches!(refused, Err(Error::OtherHost)), "{refused:?}");
    assert!(shared.host().devices().is_empty());

    // Another PC altogether answers there.
    let mut invitation = invited_by(&shared);
    invitation.id = "7c9e6679-7425-40de-944b-e07fc1f90ae8".to_owned();
    let refused = client.join(&invitation);
    assert!(matches!(refused, Err(Error::OtherHost)), "{refused:?}");
    assert!(shared.host().invites(), "it was not even asked");

    // Nobody answers.
    drop(shared);
    let refused = client.join(&invitation);
    assert!(matches!(refused, Err(Error::Offline)), "{refused:?}");
}

#[test]
fn a_bad_proof_leaves_the_device_that_waits_for_its_pin_alone() {
    let (folder, device) = (Folder::new("proof"), Folder::new("proof-device"));
    let shared = share(&folder, free_port());
    let waiting = ask_to_pair_as(shared.host(), "Pixel");
    until(|| shared.host().asking().is_some(), "the device asks");
    let number = shared.host().asking().unwrap().number;

    let mut invitation = invited_by(&shared);
    invitation.secret = "AAAAAAAAAAAAAAAAAAAAAA".to_owned();
    let client = Client::open(&device.0).unwrap();
    assert!(matches!(client.join(&invitation), Err(Error::InvitationOver)));

    // The invitation is still good for the device that has the right one.
    assert!(shared.host().invites());
    assert_eq!(shared.host().asking().map(|asking| asking.number), Some(number));
    drop(waiting);
}

/// The test card on a PC whose encoder of AV1 gives up after some pictures,
/// or does not even start.
#[derive(Debug)]
struct Weary {
    lasts: u32,
    gave_up: Arc<AtomicBool>,
}

struct WearyPictures {
    card: Box<dyn Pictures>,
    left: Option<u32>,
    gave_up: Arc<AtomicBool>,
}

impl Screen for Weary {
    fn open(&self, asked: Asked) -> Option<Box<dyn Pictures>> {
        let left = (asked.codec == Codec::Av1).then_some(self.lasts);
        if left == Some(0) {
            self.gave_up.store(true, Ordering::SeqCst);
            return None;
        }
        let gave_up = Arc::clone(&self.gave_up);
        Some(Box::new(WearyPictures { card: Card.open(asked)?, left, gave_up }))
    }

    fn encodes(&self) -> Option<Codecs> {
        let left = Codecs::of(Codec::H265).with(Codec::H264);
        Some(if self.gave_up.load(Ordering::SeqCst) { left } else { left.with(Codec::Av1) })
    }
}

impl Pictures for WearyPictures {
    fn next(&mut self, keyframe: bool, watching: Watching<'_>) -> Option<Picture<'_>> {
        if self.left == Some(0) {
            self.gave_up.store(true, Ordering::SeqCst);
            return None;
        }
        let picture = self.card.next(keyframe, watching)?;
        self.left = self.left.map(|left| left - 1);
        Some(picture)
    }
}

#[test]
fn a_stream_whose_encoder_gives_up_is_lost_and_comes_back_in_the_next_best_codec() {
    for lasts in [10, 0] {
        let folder = Folder::new(&format!("weary-{lasts}"));
        let sharing = Sharing {
            name: "Bureau".to_owned(),
            port: free_port(),
            interface: "127.0.0.1".to_owned(),
            announce: false,
            apps: Some(leto_host::apps::usual()),
            ..Sharing::default()
        };
        let shared = Shared::start_with(
            &folder.0,
            &sharing,
            Codecs::of(Codec::H264),
            Arc::new(Weary { lasts, gave_up: Arc::default() }),
            Arc::new(Tune),
            None,
        )
        .unwrap();
        assert!(shared.encodes().contains(Codec::Av1));
        let settings = Folder::new(&format!("weary-client-{lasts}"));
        let client = Client::open(&settings.0).unwrap();
        let paired = pair(&client, shared.host());
        let asked = StreamSettings {
            width: 320,
            height: 180,
            fps: 30,
            bitrate_kbps: 2000,
            codecs: Codecs::of(Codec::Av1).with(Codec::H265).with(Codec::H264),
            ..StreamSettings::default()
        };

        let counter = Counter::default();
        let (tell, told) = std::sync::mpsc::channel();
        let ended = move |why| {
            let _ = tell.send(why);
        };
        let session = client
            .play(&paired.id, DESKTOP, asked, counter.video(), counter.audio(), ended)
            .unwrap();
        // A lost stream, which a Leto takes up again by itself, and lost at
        // once: not when the client is tired of waiting for a picture.
        let why = told.recv_timeout(Duration::from_secs(4)).expect("the stream went on");
        assert_eq!(why, Ended::ConnectionLost, "after {lasts} pictures");
        assert_eq!(counter.tally().setup.unwrap().codec, Codec::Av1);
        drop(session);

        assert!(!shared.encodes().contains(Codec::Av1));
        let counter = Counter::default();
        let session = client
            .play(&paired.id, DESKTOP, asked, counter.video(), counter.audio(), |_| {})
            .unwrap();
        until(|| counter.tally().frames > 3, "no picture in the next best codec");
        assert_eq!(counter.tally().setup.unwrap().codec, Codec::H265);
        session.stop();
    }
}

/// What the devices of these tests ask to send of their camera.
const FILM: CameraSettings = CameraSettings { width: 320, height: 240, fps: 30, bitrate_kbps: 500 };

#[test]
fn a_device_sends_its_camera_and_its_microphone_to_a_pc_shared_by_leto() {
    let (settings, folder) = (Folder::new("sends-settings"), Folder::new("sends"));
    let shared = share(&folder, free_port());
    let host = shared.host();
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, host);

    let offer = client.return_offer(&paired.id).unwrap();
    assert!(offer.camera.is_some(), "a camera is taken");
    assert!(offer.files, "beside files");
    assert_eq!(shared.received().expect("both are taken").camera, None);

    let camera = client.send_camera(&paired.id, FILM).unwrap();
    assert!(shared.received().unwrap().camera.is_some());
    let device = host.devices().remove(0);
    assert!(device.sends_camera && !device.sends_microphone);

    // As when a virtual cable is there to play it on.
    let frames = host.cameras().expect("the host takes a camera").hear();
    assert!(client.return_offer(&paired.id).unwrap().microphone);
    let mut microphone = client.send_microphone(&paired.id).unwrap();
    assert!(host.devices().remove(0).sends_microphone);
    assert!(microphone.send(Duration::ZERO, &[1, 2, 3], leto_media::VoiceCoding::Opus));
    let frame = frames.recv_timeout(Duration::from_secs(10)).expect("a frame arrives");
    assert_eq!(frame.data, [1, 2, 3]);

    drop(camera);
    until(|| shared.received().unwrap().camera.is_none(), "the camera never ended");
    drop(microphone);
    until(|| !host.devices().remove(0).sends_microphone, "the microphone never ended");
}

#[test]
fn a_device_unpaired_on_the_pc_no_longer_sends_its_camera() {
    let (settings, folder) = (Folder::new("unsent-settings"), Folder::new("unsent"));
    let shared = share(&folder, free_port());
    let host = shared.host();
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, host);
    let camera = client.send_camera(&paired.id, FILM).unwrap();

    assert!(host.forget_device(&host.devices().remove(0).key));
    assert_eq!(shared.received().unwrap().camera, None);
    assert!(!matches!(
        client.send_camera(&paired.id, FILM),
        Ok(_) | Err(Error::Camera(CameraRefusal::Busy))
    ));
    drop(camera);
}

#[test]
fn the_output_chosen_for_a_microphone_is_remembered() {
    let folder = Folder::new("cable");
    let port = free_port();
    let shared = share(&folder, port);
    assert_eq!(shared.received().unwrap().cable, None);
    shared.choose_cable(Some("CABLE Input (VB-Audio)"));
    assert_eq!(shared.received().unwrap().cable.as_deref(), Some("CABLE Input (VB-Audio)"));
    drop(shared);

    // Started again at once, on the ports it had: the camera's is free too.
    let shared = share(&folder, port);
    let received = shared.received().expect("both are taken again");
    assert_eq!(received.cable.as_deref(), Some("CABLE Input (VB-Audio)"));
    shared.choose_cable(None);
    drop(shared);
    assert_eq!(share(&folder, port).received().unwrap().cable, None);
}

/// A small stream, as the devices of these tests ask for one.
fn small() -> StreamSettings {
    StreamSettings {
        width: 320,
        height: 180,
        fps: 30,
        bitrate_kbps: 2000,
        codecs: Codecs::of(Codec::H264),
        ..StreamSettings::default()
    }
}

#[test]
fn what_a_device_may_do_is_its_own_and_is_kept() {
    let folder = Folder::new("rights");
    let (one, other) = (Folder::new("rights-one"), Folder::new("rights-other"));
    let port = free_port();
    let shared = share(&folder, port);
    let host = shared.host();
    let (first, second) = (Client::open(&one.0).unwrap(), Client::open(&other.0).unwrap());
    let (pc, same_pc) = (only_pair(&first, host), only_pair(&second, host));
    let rights = |host: &Host| host.devices().iter().map(|d| d.rights.unwrap()).collect::<Vec<_>>();
    // A new device, the first one too, sees the apps and starts none.
    assert_eq!(rights(host), [AT_FIRST; 2]);
    assert!(first.apps(&pc.id).is_ok());
    let counter = Counter::default();
    let refused = first.play(&pc.id, DESKTOP, small(), counter.video(), counter.audio(), |_| {});
    assert!(matches!(refused, Err(Error::NotAllowed(Permission::LaunchApps))));
    allow_everything(host);
    assert_eq!(rights(host), [EVERY_RIGHT; 2]);

    // Watching goes with starting apps: nothing is left of a stream.
    let key = host.devices()[0].key.clone();
    let apps = permission::LIST_APPS | permission::VIEW_STREAMS | permission::LAUNCH_APPS;
    assert!(host.allow_device(&key, permission::LAUNCH_APPS, false));
    assert!(first.apps(&pc.id).is_ok());
    let counter = Counter::default();
    let refused = first.play(&pc.id, DESKTOP, small(), counter.video(), counter.audio(), |_| {});
    assert!(matches!(refused, Err(Error::NotAllowed(Permission::LaunchApps))));
    assert_eq!(host.running_app(), None);
    assert!(host.allow_device(&key, apps, false));
    assert!(matches!(first.apps(&pc.id), Err(Error::NotAllowed(Permission::ListApps))));
    assert!(second.apps(&same_pc.id).is_ok(), "the other device lost nothing");
    assert!(!host.allow_device("nobody", apps, false));
    // A bit that is no right is not one.
    assert!(host.allow_device(&key, 1 << 31, true));
    assert_eq!(rights(host), [EVERY_RIGHT & !apps, EVERY_RIGHT]);
    drop(shared);

    let shared = share(&folder, port);
    assert_eq!(rights(shared.host()), [EVERY_RIGHT & !apps, EVERY_RIGHT], "kept");
    // Pairing again gives nothing back, and takes nothing away.
    only_pair(&first, shared.host());
    only_pair(&second, shared.host());
    assert_eq!(rights(shared.host()), [EVERY_RIGHT & !apps, EVERY_RIGHT]);
    // Unpaired and paired anew, it is a new device.
    let key = shared.host().devices()[1].key.clone();
    assert!(shared.host().forget_device(&key));
    only_pair(&second, shared.host());
    assert_eq!(rights(shared.host()), [EVERY_RIGHT & !apps, AT_FIRST]);
}

#[test]
fn a_device_that_may_only_watch_joins_what_runs() {
    let folder = Folder::new("watch");
    let (one, other) = (Folder::new("watch-one"), Folder::new("watch-other"));
    let shared = share(&folder, free_port());
    let host = shared.host();
    let (first, second) = (Client::open(&one.0).unwrap(), Client::open(&other.0).unwrap());
    let (pc, same_pc) = (pair(&first, host), pair(&second, host));
    host.allow_device(&host.devices()[1].key, permission::LAUNCH_APPS, false);

    let counter = Counter::default();
    let session =
        first.play(&pc.id, DESKTOP, small(), counter.video(), counter.audio(), |_| {}).unwrap();
    session.stop();
    let counter = Counter::default();
    let session = second
        .play(&same_pc.id, DESKTOP, small(), counter.video(), counter.audio(), |_| {})
        .unwrap();
    until(|| counter.tally().frames > 0, "it does not see the screen");
    session.stop();
    // Not its to close.
    assert!(second.quit_app(&same_pc.id).is_err());
    assert_eq!(host.running_app(), Some(DESKTOP));
}

#[test]
fn what_is_taken_from_a_device_that_streams_stops_at_once() {
    let (folder, settings) = (Folder::new("taken"), Folder::new("taken-client"));
    let client = Client::open(&settings.0).unwrap();
    let told = Arc::new(Told::default());
    let shared = share_with(&folder, free_port(), &told);
    let host = shared.host();
    let paired = pair(&client, host);
    let key = host.devices()[0].key.clone();
    let (tell, ended) = std::sync::mpsc::channel();
    let counter = Counter::default();
    let end = move |why| drop(tell.send(why));
    let session =
        client.play(&paired.id, DESKTOP, small(), counter.video(), counter.audio(), end).unwrap();

    // A key of its own each time: a client says once that a key is down.
    let press = |letter| Input::Key {
        key: Key::letter(letter).unwrap(),
        down: true,
        modifiers: Modifiers::default(),
    };
    let w = press('W');
    let click = Input::MouseButton { button: MouseButton::Left, down: true };
    session.send(w).unwrap();
    until(|| told.taken.lock().unwrap().len() == 1, "the key never came");

    // The device still believes it may type: it is the PC that refuses.
    host.allow_device(&key, permission::KEYBOARD, false);
    until(|| told.let_go.lock().unwrap().len() == 1, "the key it held stayed down");
    session.send(press('E')).unwrap();
    session.send(click).unwrap();
    until(|| told.taken.lock().unwrap().contains(&click), "the mouse went with the keyboard");
    // Long enough for the key to arrive too, which goes apart from the mouse.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(*told.taken.lock().unwrap(), [w, click]);

    // Given back, it types again, once the stream has seen it.
    host.allow_device(&key, permission::KEYBOARD, true);
    thread::sleep(Duration::from_millis(300));
    session.send(press('A')).unwrap();
    until(|| told.taken.lock().unwrap().contains(&press('A')), "the keyboard did not come back");

    // No longer to watch at all: its stream ends, and does not come back.
    let apps = permission::VIEW_STREAMS | permission::LAUNCH_APPS;
    host.allow_device(&key, apps, false);
    ended.recv_timeout(Duration::from_secs(20)).expect("the stream went on");
    drop(session);
    let counter = Counter::default();
    let again = client.play(&paired.id, DESKTOP, small(), counter.video(), counter.audio(), |_| {});
    assert!(matches!(again, Err(Error::NotAllowed(Permission::ViewStreams))));
}

#[test]
fn a_device_sends_only_what_its_owner_lets_it() {
    let (folder, settings) = (Folder::new("sent"), Folder::new("sent-client"));
    let shared = share(&folder, free_port());
    let host = shared.host();
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, host);
    let key = host.devices()[0].key.clone();
    let _frames = host.cameras().expect("the host takes a camera").hear();
    let sent = || {
        let device = host.devices().remove(0);
        (device.sends_camera, device.sends_microphone)
    };
    let refused =
        |error: Option<Error>| matches!(error, Some(Error::Camera(CameraRefusal::NotAllowed)));

    let camera = client.send_camera(&paired.id, FILM).unwrap();
    let microphone = client.send_microphone(&paired.id).unwrap();
    assert_eq!(sent(), (true, true));
    // Each has a right of its own, and the one taken away ends.
    host.allow_device(&key, permission::CAMERA, false);
    assert_eq!(sent(), (false, true));
    assert!(refused(client.send_camera(&paired.id, FILM).err()));
    host.allow_device(&key, permission::CAMERA, true);
    host.allow_device(&key, permission::MICROPHONE, false);
    assert_eq!(sent(), (false, false));
    assert!(refused(client.send_microphone(&paired.id).err()));
    let again = client.send_camera(&paired.id, FILM).unwrap();
    assert_eq!(sent(), (true, false));
    drop((camera, microphone, again));

    host.allow_device(&key, permission::FILES, false);
    let file = settings.0.join("note.txt");
    fs::write(&file, "a note").unwrap();
    let sent = client.send_files(&paired.id, &files::gather(&[file]).unwrap(), &mut |_| true);
    assert!(matches!(sent, Err(Error::Files(FilesRefusal::NotAllowed))));
}

#[test]
fn the_clipboard_is_read_and_written_by_the_devices_that_may() {
    let (folder, settings) = (Folder::new("pasted"), Folder::new("pasted-client"));
    let shared = share(&folder, free_port());
    let host = shared.host();
    let client = Client::open(&settings.0).unwrap();
    let paired = pair(&client, host);
    let key = host.devices()[0].key.clone();
    let clipboard = permission::CLIPBOARD_SET | permission::CLIPBOARD_READ;
    // Before the device asks: this computer's own clipboard is not touched.
    host.allow_device(&key, clipboard, false);
    let counter = Counter::default();
    let session = client
        .play(&paired.id, DESKTOP, small(), counter.video(), counter.audio(), |_| {})
        .unwrap();
    assert!(matches!(
        client.send_clipboard(&paired.id, "no"),
        Err(Error::NotAllowed(Permission::SetClipboard))
    ));
    assert!(matches!(
        client.pc_clipboard(&paired.id),
        Err(Error::NotAllowed(Permission::ReadClipboard))
    ));
    session.stop();
}
