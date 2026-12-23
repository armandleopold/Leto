//! What someone on the network, paired with nothing, must not be able to do
//! to a device and its PC.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use leto_client::Client;
use leto_testhost::{FakeHost, Options};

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
