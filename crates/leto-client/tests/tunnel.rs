//! A PC that is only reachable through WireGuard: Leto opens the tunnel
//! itself, from a WireGuard file, and finds, pairs with and streams from the
//! PC through it.
//!
//! The other end of the tunnel is in this process too: an end that waits,
//! as a WireGuard server at home does, and a relay from it to a stand-in
//! host that listens on this machine only, at the ports of a real one.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use leto_client::{
    AudioSetup, AudioSink, Client, Counter, Decoded, Error, Service, Shell, StreamSettings,
    VideoFrame, VideoSetup, VideoSink,
    engine::{Choices, Codec, Codecs, Event, Request, SoundLayout},
    files,
};
use leto_testhost::{FakeHost, FilesTo, Options};
use leto_tunnel::{Config, Relay, Tunnel};

/// Addresses kept for examples, which no network leads to: the PC is there
/// for Leto, and only the tunnel knows the way.
const PC: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const LAPTOP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);

/// Local addresses these tests need: they open five doors, one after the
/// other, and a few more may come.
const DOORS: u8 = 10;

/// Thirty-two bytes of 1, and of 2, as WireGuard files write keys.
const HOME_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const LAPTOP_KEY: &str = "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=";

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
            "leto-tunnel-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// One test at a time among those that take ports: a home's stand-in host
/// opens some only when a stream starts, and a look for free ports binds,
/// for a moment, ports a home may be about to use or already uses.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A port with room around it for the others of a host: five below, twenty
/// one above.
fn free_port() -> u16 {
    loop {
        let port = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        if has_room(port) {
            return port;
        }
    }
}

/// Whether every port a host at `port` uses is free right now, each over
/// what the host uses it for: HTTPS, Leto's own API and RTSP over TCP, and
/// over UDP the pictures, control, the sound and the microphone, which the
/// host only opens once a stream starts. Another program's socket there,
/// which Windows hands out from the same range, is otherwise found then:
/// "Failed to start the stream" (os error 10013).
fn has_room(port: u16) -> bool {
    // Ports end at 65535, and Windows hands out the last ones too: one
    // that near the end has no twenty-one above it.
    if !(5..65_000).contains(&port) {
        return false;
    }
    let tcp = [port - 5, port + 13, port + 21];
    let udp = [port + 9, port + 10, port + 11, port + 13];
    tcp.iter().all(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok())
        && udp.iter().all(|port| UdpSocket::bind(("127.0.0.1", *port)).is_ok())
}

fn public_key(private: &str) -> String {
    let file = format!(
        "[Interface]\nPrivateKey = {private}\nAddress = {PC}\n\
         [Peer]\nPublicKey = {HOME_KEY}\nAllowedIPs = {LAPTOP}/32\n"
    );
    leto_tunnel::public_key(Config::parse(&file).unwrap().private_key)
}

/// A home with a PC behind WireGuard: the end of the tunnel that waits, and
/// what it lets through to the PC.
struct Home {
    host: FakeHost,
    port: u16,
    tunnel: Arc<Tunnel>,
    /// `None` once nothing gets through to the PC any more.
    relay: Option<Relay>,
    /// One home at a time: two stand-in hosts would take each other's
    /// ports, which a host opens only when a stream starts. Last, so that
    /// it is let go after the host.
    _turn: MutexGuard<'static, ()>,
}

impl Home {
    fn new() -> Self {
        Self::with(Options::default())
    }

    fn with(options: Options) -> Self {
        let turn = turn();
        // The PC is on this machine, at the ports of a real one, and so is
        // the door that leads to it: each needs a local address of its own.
        // Every door these tests open takes the next address, and one that
        // finds none falls back on the PC's own, where its port is taken.
        for number in 1..=DOORS {
            let address = Ipv4Addr::new(127, 77, 0, number);
            assert!(
                UdpSocket::bind((address, 0)).is_ok(),
                "this machine has no local address {address} for a door of the tunnel: \
                 on macOS, add it with `sudo ifconfig lo0 alias {address}`"
            );
        }
        let port = free_port();
        let host = FakeHost::start_with(Options { port, real_ports: true, ..options });
        let file = format!(
            "[Interface]\nPrivateKey = {HOME_KEY}\nAddress = {PC}/24\n\n\
             [Peer]\nPublicKey = {}\nAllowedIPs = {LAPTOP}/32\n",
            public_key(LAPTOP_KEY)
        );
        let tunnel = Arc::new(Tunnel::start(Config::parse(&file).unwrap()).unwrap());
        // What a firewall at home would let through to the PC.
        let tcp = [port, port - 5, port + 13, port + 21];
        let udp = [port + 9, port + 10, port + 11, port + 13];
        let relay = Relay::start(&tunnel, Ipv4Addr::LOCALHOST, &tcp, &udp).unwrap();
        Self { host, port, tunnel, relay: Some(relay), _turn: turn }
    }

    /// The WireGuard file the owner of this home hands to the laptop.
    fn file(&self) -> String {
        let endpoint = self.tunnel.local_address().unwrap().port();
        format!(
            "[Interface]\nPrivateKey = {LAPTOP_KEY}\nAddress = {LAPTOP}/24\nDNS = 192.0.2.1\n\n\
             [Peer]\nPublicKey = {}\nAllowedIPs = 192.0.2.0/24\n\
             Endpoint = 127.0.0.1:{endpoint}\nPersistentKeepalive = 25\n",
            public_key(HOME_KEY)
        )
    }

    fn address(&self) -> String {
        format!("{PC}:{}", self.port)
    }
}

#[test]
fn files_reach_a_pc_behind_wireguard_through_leto_s_tunnel() {
    let settings = Settings::new();
    let desktop = settings.0.with_extension("desktop");
    let here = settings.0.with_extension("here");
    fs::create_dir_all(&desktop).unwrap();
    fs::create_dir_all(&here).unwrap();
    let home = Home::with(Options { files: Some(FilesTo::folder(&desktop)), ..Options::default() });
    let client = Client::open(&settings.0).unwrap();
    client.use_tunnel(&home.file()).unwrap();
    let added = client.add(&home.address()).unwrap();
    let pin = client.new_pin().unwrap();
    home.host.type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();
    assert!(paired.tunnel);

    let report: Vec<u8> = (0..700_000u32).map(|at| (at % 253) as u8).collect();
    fs::write(here.join("report.pdf"), &report).unwrap();
    let outgoing = files::gather(&[here.join("report.pdf")]).unwrap();
    let saved = client.send_files(&paired.id, &outgoing, &mut |_| true).unwrap();
    assert_eq!(saved, ["report.pdf"]);
    assert_eq!(fs::read(desktop.join("report.pdf")).unwrap(), report);
    let _ = fs::remove_dir_all(&desktop);
    let _ = fs::remove_dir_all(&here);
}

#[test]
fn a_pc_behind_wireguard_is_found_paired_and_streamed_through_leto_s_tunnel() {
    let settings = Settings::new();
    let home = Home::new();
    let client = Client::open(&settings.0).unwrap();

    // Without the tunnel nothing leads to the PC.
    assert!(client.tunnel().is_none());
    assert!(client.add(&home.address()).is_err());

    let tunnel = client.use_tunnel(&home.file()).unwrap();
    assert_eq!(tunnel.address, LAPTOP.to_string());
    assert_eq!(tunnel.covers, ["192.0.2.0/24"]);
    assert_eq!(tunnel.public_key, public_key(LAPTOP_KEY));
    assert!(tunnel.running && tunnel.problem.is_none(), "{tunnel:?}");

    // The PC is known by its address at home, and reached through the
    // tunnel.
    let added = client.add(&home.address()).unwrap();
    assert_eq!(added.address, PC.to_string());
    assert!(added.tunnel && !added.lan);
    // It is one of the tunnel's peers: its address there is shown.
    assert_eq!(added.tunnel_address.as_deref(), Some(PC.to_string().as_str()));
    let pin = client.new_pin().unwrap();
    home.host.type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();
    assert!(paired.paired && paired.tunnel);
    assert!(client.tunnel().unwrap().handshake.is_some());
    assert_eq!(client.apps(&paired.id).unwrap().len(), 2);

    // Pictures and sound come through it, and what the person does goes
    // back.
    let counter = Counter::default();
    let session =
        client.play(&paired.id, 1, SMALL, counter.video(), counter.audio(), |_| {}).unwrap();
    wait_for("pictures and sound", || {
        let tally = counter.tally();
        tally.frames >= 15 && tally.audio_packets >= 40
    });
    // Pictures are sent before the control connection is up, which takes
    // longer through the tunnel on a slow runner.
    wait_for("the host to see the client's control connection", || {
        home.host.stream_report().is_some_and(|report| report.connected)
    });
    let report = home.host.stream_report().expect("the host is streaming");
    assert_eq!((report.width, report.height), (320, 180));
    session.stop();
    wait_for("the stream to wind down", || counter.tally().stopped);

    // The tunnel is kept: a Leto that starts again still has it, and
    // still knows the PC it paired with through it.
    drop(client);
    let client = Client::open(&settings.0).unwrap();
    let kept = client.tunnel().expect("the tunnel is kept");
    assert_eq!(kept.address, LAPTOP.to_string());
    let again = client.add(&home.address()).unwrap();
    assert!(again.tunnel && again.paired, "{again:?}");

    // Removed, nothing leads to the PC's address at home any more.
    client.remove_tunnel().unwrap();
    assert!(client.tunnel().is_none());
    assert!(!settings.0.join("wireguard.conf").exists());
    assert!(client.add(&home.address()).is_err());
}

/// A shell that keeps the news in a queue and counts what a stream carries.
struct Desk {
    news: Mutex<mpsc::Sender<Event>>,
    counter: Counter,
}

/// The counter's sinks have types without a name: boxed, they have one.
struct Pictures(Box<dyn VideoSink>);
struct Sound(Box<dyn AudioSink>);

impl Shell for Desk {
    type Video = Pictures;
    type Audio = Sound;

    fn tell(&self, event: Event) {
        let _ = self.news.lock().unwrap().send(event);
    }

    fn sinks(&self) -> Result<(Pictures, Sound), String> {
        Ok((Pictures(Box::new(self.counter.video())), Sound(Box::new(self.counter.audio()))))
    }
}

impl VideoSink for Pictures {
    fn setup(&mut self, setup: VideoSetup) {
        self.0.setup(setup);
    }
    fn frame(&mut self, frame: VideoFrame<'_>) -> Decoded {
        self.0.frame(frame)
    }
    fn stop(&mut self) {
        self.0.stop();
    }
}

impl AudioSink for Sound {
    fn setup(&mut self, setup: AudioSetup) {
        self.0.setup(setup);
    }
    fn packet(&mut self, opus: &[u8]) {
        self.0.packet(opus);
    }
    fn stop(&mut self) {
        self.0.stop();
    }
}

/// A laptop that leaves the network its stream came over, as one whose dock
/// had the cable, reaches the PC another way: the stream goes on that way by
/// itself, and does not wait at an address that leads nowhere any more.
#[test]
fn a_stream_that_loses_its_way_to_the_pc_comes_back_over_another() {
    let settings = Settings::new();
    let mut home = Home::new();
    let client = Arc::new(Client::open(&settings.0).unwrap());
    client.use_tunnel(&home.file()).unwrap();
    let added = client.add(&home.address()).unwrap();
    let pin = client.new_pin().unwrap();
    home.host.type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();
    assert!(paired.tunnel);

    let (sender, news) = mpsc::channel();
    let desk = Desk { news: Mutex::new(sender), counter: Counter::default() };
    let service = Service::new(Arc::clone(&client), desk);
    let wait = |wanted: fn(&Event) -> bool| {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let event = news.recv_timeout(left).expect("the news never came");
            if let Event::PlayFailed { message, .. } = &event {
                panic!("{message}");
            }
            assert!(!matches!(event, Event::StreamEnded { .. }), "{event:?}");
            if wanted(&event) {
                return;
            }
        }
    };
    service.ask(Request::Play {
        host: paired.id.clone(),
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    wait(|event| matches!(event, Event::Playing { .. }));

    // The tunnel no longer leads to the PC, which is at the address it told,
    // on this machine.
    home.relay = None;
    home.host.drop_stream();
    wait(|event| matches!(event, Event::Reconnecting { .. }));
    wait(|event| matches!(event, Event::Playing { .. }));
    let now = client.hosts().into_iter().find(|host| host.id == paired.id).unwrap();
    assert!(!now.tunnel && now.paired, "{now:?}");
    wait_for("the stream to connect again", || {
        home.host.stream_report().is_some_and(|report| report.connected)
    });
    drop(service);
}

#[test]
fn a_port_has_no_room_while_another_program_has_one_of_the_ports_above_it() {
    let _turn = turn();
    let port = free_port();
    // What the pictures of a stream would be sent from, taken by another.
    let taken = UdpSocket::bind(("127.0.0.1", port + 9)).unwrap();
    assert!(!has_room(port));
    drop(taken);
    assert!(has_room(port));
    // And no room at the very end of the ports, or at their start.
    assert!(!has_room(65_530) && !has_room(3));
}

#[test]
fn a_file_that_is_no_wireguard_file_is_refused_and_changes_nothing() {
    let settings = Settings::new();
    let client = Client::open(&settings.0).unwrap();
    let refused = client.use_tunnel("[Interface]\nAddress = 10.8.0.2/24\n");
    assert!(matches!(refused, Err(Error::Tunnel(_))), "{refused:?}");
    assert!(client.tunnel().is_none());
    assert!(!settings.0.join("wireguard.conf").exists());
}

/// A PC paired with is known by addresses that lead nowhere any more, as
/// its address at home seen from outside: Leto looks for it inside the
/// tunnel, finds it at its own address there, and keeps that address.
#[test]
fn a_pc_known_only_by_its_address_at_home_is_found_inside_the_tunnel() {
    let settings = Settings::new();
    let home = Home::new();
    let client = Client::open(&settings.0).unwrap();
    client.use_tunnel(&home.file()).unwrap();
    // The file in use is given back as it was, to be changed.
    assert_eq!(client.tunnel_file().as_deref(), Some(home.file().as_str()));
    let added = client.add(&home.address()).unwrap();
    let pin = client.new_pin().unwrap();
    home.host.type_pin(pin);
    let paired = client.pair(&added.id, pin).unwrap();
    drop(client);

    // Leto knew it only at home, at an address no network here leads to.
    let path = settings.0.join("client.json");
    let mut saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for host in saved["hosts"].as_array_mut().unwrap() {
        host["address"] = "198.51.100.7".into();
        host.as_object_mut().unwrap().remove("other_addresses");
    }
    fs::write(&path, serde_json::to_string(&saved).unwrap()).unwrap();

    let client = Client::open(&settings.0).unwrap();
    let start = Instant::now();
    let found = client.refresh().into_iter().find(|host| host.id == paired.id).unwrap();
    assert!(found.paired && found.tunnel, "{found:?}");
    assert_eq!(found.address, PC.to_string());
    assert_eq!(found.tunnel_address.as_deref(), Some(PC.to_string().as_str()));
    assert!(start.elapsed() < Duration::from_secs(30), "took {:?}", start.elapsed());

    // Kept, for the next look.
    drop(client);
    let kept = fs::read_to_string(&path).unwrap();
    assert!(kept.contains(&format!("\"{PC}\"")), "{kept}");
}
