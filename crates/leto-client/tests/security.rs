//! What someone on the network, paired with nothing, must not be able to do
//! to a device and its PC.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use leto_client::{
    Client, Counter, StreamSettings,
    engine::{Codec, Codecs, SoundLayout},
};
use leto_testhost::{FakeHost, Options};

const SMALL: StreamSettings = StreamSettings {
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

/// A fresh settings folder per test.
struct Settings(PathBuf);

impl Settings {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "leto-security-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }

    fn open(&self) -> Client {
        Client::open(&self.0).unwrap()
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A port whose neighbours are free too, up to that of the RTSP handshake
/// twenty-one above. All below 32768: from there up, Linux hands ports out
/// to any socket that asks for none in particular.
fn free_ports() -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let step = std::process::id().wrapping_add(NEXT.fetch_add(1, Ordering::SeqCst)) % 90;
        let base = 27_000 + step as u16 * 64;
        if (base - 5..=base + 21).all(|port| TcpListener::bind(("127.0.0.1", port)).is_ok()) {
            return base;
        }
    }
}

/// Everything that crossed the network in clear between a device and a host.
type Overheard = Arc<Mutex<Vec<String>>>;

/// Stands between a device and the plain HTTP port of `host`: keeps every
/// request, and adds `slipped_in` to what the host says of itself. Returns
/// the port to reach it at.
fn between(host: &FakeHost, slipped_in: &'static str) -> (u16, Overheard) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let overheard = Overheard::default();
    let (upstream, kept) = (host.address(), Arc::clone(&overheard));
    thread::spawn(move || {
        for device in listener.incoming().flatten() {
            let (upstream, kept) = (upstream.clone(), Arc::clone(&kept));
            thread::spawn(move || relay(device, &upstream, &kept, slipped_in));
        }
    });
    (port, overheard)
}

fn relay(mut device: TcpStream, upstream: &str, kept: &Overheard, slipped_in: &str) {
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match device.read(&mut chunk) {
            Ok(read) if read > 0 => request.extend_from_slice(&chunk[..read]),
            _ => return,
        }
    }
    let asked = String::from_utf8_lossy(&request).into_owned();
    let about_itself = asked.contains("/serverinfo");
    kept.lock().unwrap().push(asked);

    let Ok(mut host) = TcpStream::connect(upstream) else { return };
    let mut answer = Vec::new();
    if host.write_all(&request).is_err() || host.read_to_end(&mut answer).is_err() {
        return;
    }
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let Some((_, body)) = answer.split_once("\r\n\r\n") else { return };
    let mut body = body.to_owned();
    if about_itself {
        body = body.replace("</root>", &format!("{slipped_in}</root>"));
    }
    let _ = write!(
        device,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Pairs a device with `host` through [`between`], and fails if its code
/// could be read on the way.
fn the_code_stays_on_the_device(host: &FakeHost, slipped_in: &'static str) {
    let (port, overheard) = between(host, slipped_in);
    let settings = Settings::new();
    let client = settings.open();
    let added = client.add(&format!("127.0.0.1:{port}")).unwrap();
    let pin = client.new_pin().unwrap();

    thread::scope(|scope| {
        let pairing = scope.spawn(|| client.pair(&added.id, pin));
        // Typed once the device asks: a host may drop one typed before.
        let since = Instant::now();
        while !host.awaits_pin() && !pairing.is_finished() {
            assert!(since.elapsed() < Duration::from_secs(4), "the device never asked");
            thread::sleep(Duration::from_millis(5));
        }
        host.type_pin(pin);
        // Whether it pairs is not what is looked at here.
        let _ = pairing.join().unwrap();
    });

    let overheard = overheard.lock().unwrap();
    assert!(overheard.iter().any(|request| request.contains("getservercert")), "it asked to pair");
    let told = overheard.iter().any(|request| {
        request.contains("letopin=")
            || request.contains(&format!("={pin}&"))
            || request.contains(&format!("={pin} "))
    });
    assert!(!told, "the code of the pairing went over the network in clear");
}

/// The code is typed on the PC, and only there.
#[test]
fn the_code_of_a_pairing_never_goes_in_clear_to_a_host_of_letos_own() {
    let host = FakeHost::start_with(Options {
        takes_pin: true,
        keeps_attempts: false,
        forgets_for_anyone: false,
        rights_by_device: true,
        ..Options::default()
    });
    the_code_stays_on_the_device(&host, "");
}

/// What a host says of itself before it is paired with proves nothing.
#[test]
fn a_host_made_to_look_like_letos_own_is_not_given_the_code() {
    let host = FakeHost::start();
    the_code_stays_on_the_device(&host, "<LetoPairing>1</LetoPairing>");
}

/// Connections that say nothing, from someone the host does not know, do
/// not keep a paired device from its stream.
#[test]
fn strangers_that_say_nothing_do_not_hold_up_a_stream() {
    // The ports a real host uses, so that the one of the handshake is known.
    let base = free_ports();
    let host = FakeHost::start_with(Options { port: base, real_ports: true, ..Options::default() });
    let settings = Settings::new();
    let client = settings.open();
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    host.type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();

    let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let strangers = thread::spawn({
        let over = Arc::clone(&over);
        move || {
            let mut silent = Vec::new();
            while !over.load(Ordering::SeqCst) {
                // The port opens with the stream.
                if silent.len() < 40
                    && let Ok(connection) = TcpStream::connect(("127.0.0.1", base + 21))
                {
                    silent.push(connection);
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    });

    let counter = Counter::default();
    let session = client.play(&paired.id, 1, SMALL, counter.video(), counter.audio(), |_| {});
    let since = Instant::now();
    while session.is_ok() && counter.tally().frames < 4 && since.elapsed() < Duration::from_secs(10)
    {
        thread::sleep(Duration::from_millis(10));
    }
    let frames = counter.tally().frames;
    over.store(true, Ordering::SeqCst);
    strangers.join().unwrap();
    assert!(session.is_ok(), "the stream did not start: {:?}", session.err());
    assert!(frames >= 4, "{frames} pictures arrived");
}

/// How the control connection of a stream is opened (`protocol.h` of ENet),
/// by someone who does not know the secret of the stream.
fn knock() -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend(0x8fff_u16.to_be_bytes()); // Nobody yet, and the time follows.
    packet.extend([0, 0]);
    packet.extend([0x82, 0xff, 0, 1]); // Connect, answered, the first of its kind.
    packet.extend([0, 0, 0xff, 0xff]);
    let numbers = [1392, 65_536, 1, 0, 0, 5000, 2, 2, 0x1234_5678, 0xdead_beef_u32];
    packet.extend(numbers.iter().flat_map(|number| number.to_be_bytes()));
    packet
}

/// The one place at the control connection of a stream is for the device
/// that streams, whoever else asks for it, and however early.
#[test]
fn a_stranger_does_not_take_the_place_of_the_device_that_streams() {
    let base = free_ports();
    let host = FakeHost::start_with(Options { port: base, real_ports: true, ..Options::default() });
    let settings = Settings::new();
    let client = settings.open();
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    host.type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();

    let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stranger = thread::spawn({
        let over = Arc::clone(&over);
        move || {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            while !over.load(Ordering::SeqCst) {
                let _ = socket.send_to(&knock(), ("127.0.0.1", base + 10));
                thread::sleep(Duration::from_micros(200));
            }
        }
    });

    let counter = Counter::default();
    let session = client.play(&paired.id, 1, SMALL, counter.video(), counter.audio(), |_| {});
    let since = Instant::now();
    while session.is_ok() && counter.tally().frames < 4 && since.elapsed() < Duration::from_secs(10)
    {
        thread::sleep(Duration::from_millis(10));
    }
    let frames = counter.tally().frames;
    over.store(true, Ordering::SeqCst);
    stranger.join().unwrap();
    assert!(session.is_ok(), "the stream did not start: {:?}", session.err());
    assert!(frames >= 4, "{frames} pictures arrived");
}
