//! A host: what a client sees of a Sunshine or an Apollo, served by Leto.
//!
//! Before streaming: `serverinfo`, the five pairing steps, the app list and
//! app covers, over plain HTTP and over HTTPS with client certificates. The
//! pairing arithmetic follows `nvhttp.cpp` in Sunshine and Apollo, and the
//! XML is written by hand the way those hosts write it. Then `launch`,
//! `resume` and `cancel`, and the stream itself, in [`stream`].
//!
//! Where the pictures and the sound come from is not decided here: a
//! [`Screen`] and a [`Sound`] give them, already encoded ([`source`]). With
//! the screen of the PC and what it plays, this is the host of a PC that is
//! shared. With the test card and its melody, it is the stand-in the tests
//! of the clients run against (`leto-testhost`), and the knobs that only
//! tests turn are here for it: a host that is slow, busy, or an impostor.
//!
//! It also does what no Sunshine or Apollo does: it takes the camera of a
//! client. See [`crate::camera`].
//!
//! Several devices may watch at once, as on Sunshine and Apollo: the app
//! that runs and the screen are the same for all, and each has a stream of
//! its own ([`Playing`]).
//!
//! Apps are started on the PC by a [`Starter`], when it is given one. What
//! it does not do yet: make a screen for a client. See `docs/roadmap.md`.

mod media;
mod ports;
pub mod source;
mod store;
mod stream;

use std::{
    collections::HashMap,
    fmt, fs,
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::camera::{self, Access};
use leto_core::{
    engine::{Codec, Codecs},
    input::Input,
    model::Pin,
};
use moonlight_common::{
    crypto::rustcrypto::RustCryptoBackend,
    http::{
        ClientIdentifier, ClientSecret, ServerIdentifier,
        pair::{HashAlgorithm, PairingCryptoBackend, apollo_proof, leto_proof},
    },
    stream::{AesIv, AesKey},
};
use rustls::{
    DigitallySignedStruct, DistinguishedName, HandshakeKind, ServerConfig, ServerConnection,
    SignatureScheme,
    crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};

pub use crate::camera::{CameraReport, Seen};
pub use crate::files::{FilesReport, FilesTo};
use crate::{
    files::Files,
    guests::{Guest, Guests, shake_hands},
    rights,
};
pub use source::{
    Card, Clipboard, Controls, KeptText, Packets, Screen, Sound, SoundAsked, Starter, Tune,
};
pub use stream::{CLIENT_MISSED_WITHIN, StreamReport};

use store::{Opens, Paired, Store};

/// A tiny valid PNG: one transparent pixel.
pub const COVER_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// What Apollo lets its owner allow or refuse, device by device, as the bits
/// it reports in `serverinfo`. From `crypto.h` of Apollo.
pub mod permission {
    pub const GAMEPAD: u32 = 1 << 8;
    pub const TOUCH: u32 = 1 << 9;
    pub const PEN: u32 = 1 << 10;
    pub const MOUSE: u32 = 1 << 11;
    pub const KEYBOARD: u32 = 1 << 12;
    pub const LIST_APPS: u32 = 1 << 24;
    pub const VIEW_STREAMS: u32 = 1 << 25;
    pub const LAUNCH_APPS: u32 = 1 << 26;
    /// The device may put text on the clipboard of the PC.
    pub const CLIPBOARD_SET: u32 = 1 << 16;
    /// The device may read the clipboard of the PC.
    pub const CLIPBOARD_READ: u32 = 1 << 17;
    /// The device may put files on the PC. Apollo keeps this bit for it.
    pub const FILES: u32 = 1 << 18;
    /// The device may send its microphone, and its camera: Leto's own, far
    /// from the bits Apollo counts up from. Never told to a device.
    pub const MICROPHONE: u32 = 1 << 28;
    pub const CAMERA: u32 = 1 << 29;
    /// What the first device paired with Apollo gets.
    pub const ALL: u32 = 0x1F00 | 0x1F_0000 | LIST_APPS | VIEW_STREAMS | LAUNCH_APPS;
    /// What every device paired after the first gets, until the owner of the
    /// PC gives it more.
    pub const DEFAULT: u32 = LIST_APPS | VIEW_STREAMS;
}

pub const HOST_NAME: &str = "Salon";
pub const HOST_ID: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
/// The address of the host's network card, told only to a paired device
/// over HTTPS, as Apollo does. Everyone else is told zeros.
pub const HOST_CARD: &str = "00:11:22:33:44:55";

/// One app the host offers.
#[derive(Debug, Clone)]
pub struct App {
    pub id: u32,
    pub title: String,
    pub hdr: bool,
    /// The cover image, as the bytes of an image file.
    pub cover: Vec<u8>,
}

impl App {
    /// An app with the smallest possible cover.
    pub fn new(id: u32, title: &str, hdr: bool) -> Self {
        Self { id, title: title.to_owned(), hdr, cover: COVER_PNG.to_vec() }
    }
}

/// How a [`Host`] presents itself, and what it streams.
#[derive(Debug, Clone)]
pub struct Options {
    pub name: String,
    /// The unique id the host reports. Clients tell hosts apart by it.
    pub id: String,
    /// The interface to listen on: `"127.0.0.1"`, or `"0.0.0.0"` for all.
    pub interface: String,
    /// The port of the plain HTTP API, or 0 for any free port.
    pub port: u16,
    /// How long the host waits for someone to type the PIN.
    pub pin_patience: Duration,
    pub apps: Vec<App>,
    /// Encrypt the RTSP handshake for clients that can, as a real host does
    /// by default. Without it the handshake is in clear text, as a host
    /// configured to never encrypt does it.
    pub encrypt_rtsp: bool,
    /// Offer to encrypt the pictures. Apollo and Sunshine do not on a local
    /// network unless they are told to, and a client then gets them in
    /// clear whatever it asked for.
    pub encrypt_video: bool,
    /// With some bits of [`permission`], the host behaves as Apollo: it
    /// reports them and refuses what they do not cover. Without, it is a
    /// Sunshine, where a paired device may do everything.
    pub permissions: Option<u32>,
    /// Each device may do what the owner of the PC lets it do
    /// ([`Host::allow_device`]), [`rights::AT_FIRST`] until then, as on
    /// Leto's own host. Not with [`Options::permissions`], which are those of every
    /// device.
    pub rights_by_device: bool,
    /// Take the microphone of a client that offers it, the way the Apollo
    /// microphone fork and Foundation Sunshine do. Without it the host is
    /// like a stock Sunshine or Apollo, which knows nothing of microphones.
    pub microphone: bool,
    /// Take the camera of a client, the way Leto's own host will: answer
    /// Leto's API thirteen ports above `port`, and take pictures no larger
    /// than this width and height. Without it the host is like every
    /// Sunshine and Apollo, which know nothing of cameras.
    pub camera: Option<(u32, u32)>,
    /// Take the files a device puts on the PC, on Leto's API too, and put
    /// them there. Without it, like every Sunshine and Apollo, the host
    /// takes none.
    pub files: Option<FilesTo>,
    /// The codecs the host says it encodes, the way Sunshine and Apollo say
    /// it. Whichever the client asks for, the pictures are H.264: enough to
    /// see what a client chooses, as [`StreamReport::codec`] tells.
    pub encodes: Codecs,
    /// Those of them the host says it encodes in HDR, with ten bits for each
    /// number: H.265 and AV1 have such pictures, H.264 has none.
    pub encodes_in_hdr: Codecs,
    /// How long the host waits before answering a question over HTTP or
    /// HTTPS, as a PC far away seems to.
    pub answer_after: Duration,
    /// Use the ports a Sunshine or an Apollo uses, counted from `port`:
    /// HTTPS five below it, RTSP twenty-one above, pictures, control and
    /// sound nine, ten and eleven above, and the microphone twelve above.
    /// Only with a `port`. Without it every other port is any free one, so that
    /// many hosts run side by side.
    pub real_ports: bool,
    /// Never give up on a client that went silent, where a host gives up
    /// after seconds: such a host sees a client leave only when the client
    /// says so.
    pub waits_for_goodbye: bool,
    /// Where the pictures of a stream come from.
    pub screen: Arc<dyn Screen>,
    /// Where its sound comes from.
    pub sound: Arc<dyn Sound>,
    /// What the keyboard and the mouse of a client are handed to. Without
    /// it the host takes none in hand, and keeps what a client did for
    /// [`Host::inputs`], as the tests of the clients expect.
    pub controls: Option<Arc<dyn Controls>>,
    /// What starts the apps on the PC and closes them. Without it an app
    /// is only a name.
    pub starter: Option<Arc<dyn Starter>>,
    /// The folder the host keeps its certificate, its key and its paired
    /// devices in, to be the same host the next time. Without one it is a
    /// new host every time, that no device knows. A host that was kept
    /// reports the id it was kept with, not `id`.
    pub store: Option<PathBuf>,
    /// Whether the key in that folder is locked for the person this program
    /// runs as, where the system does so. The folder of Leto's service is
    /// not a person's, and only administrators open it.
    pub locks_key: bool,
    /// The address of the network card, told to paired devices so that
    /// they can wake the PC. Without one, that of this computer's own,
    /// looked up each time: a PC that starts may not be on its network yet.
    pub card: Option<String>,
    /// Forget every device when anyone asks over plain HTTP, as the tests
    /// of the clients expect. A host that is someone's PC forgets only the
    /// device that asks, and only once it has shown its certificate.
    pub forgets_for_anyone: bool,
    /// Keep a pairing its device left before the PIN was typed, with the
    /// certificate of that device, and a PIN typed before any device asked,
    /// as Sunshine and Apollo do: the next device that asks then goes on
    /// with what was kept. The tests of the clients expect it, since a
    /// client has to get past it on a real PC. A host that is someone's PC
    /// keeps neither: there every device that asks starts afresh, the
    /// pairing of a device that hung up is over, and a PIN is only for the
    /// device that waits when it is typed.
    pub keeps_attempts: bool,
    /// The host says it is Leto's own, and takes the proof of an invitation
    /// as Leto makes it ([`Host::invite`]). The PIN of a device is typed
    /// here all the same, whoever asks. Off for the stand-in, which plays a
    /// Sunshine.
    pub takes_pin: bool,
    /// The clipboard of the PC, shared with the device that streams on
    /// Apollo's `/actions/clipboard`. With [`Options::permissions`], only
    /// as far as they allow it, as Apollo does; without, with every device
    /// that may ([`Options::rights_by_device`]), and the host says so in its `serverinfo`, as Leto's own host does.
    /// Without a clipboard it has none, as Sunshine.
    pub clipboard: Option<Arc<dyn Clipboard>>,
    /// The bit rate of a stream changes while it plays, when the client
    /// asks: the host says so in its `serverinfo`, as Leto's own host does.
    /// Never with [`Options::permissions`], since no Apollo can.
    pub changes_bitrate: bool,
    /// Send a colour for every pixel (4:4:4) to a client that asks, in
    /// pictures twice as high that every decoder takes: the host says so in
    /// its `serverinfo`, as Leto's own host does. Never with
    /// [`Options::permissions`], since no Apollo can.
    pub full_colour: bool,
}

impl Options {
    /// Whether this host changes the bit rate of a stream that plays.
    fn steered(&self) -> bool {
        self.changes_bitrate && self.permissions.is_none()
    }

    /// Whether this host sends a colour for every pixel when asked.
    fn in_full_colour(&self) -> bool {
        self.full_colour && self.permissions.is_none()
    }

    /// The port `above` the host's own that a real host would use, where
    /// this one does as real hosts do: any free port otherwise.
    fn port_at(&self, above: i32) -> u16 {
        if !self.real_ports || self.port == 0 {
            return 0;
        }
        u16::try_from(i32::from(self.port) + above).unwrap_or(0)
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            name: HOST_NAME.to_owned(),
            id: HOST_ID.to_owned(),
            interface: "127.0.0.1".to_owned(),
            port: 0,
            pin_patience: Duration::from_secs(5),
            apps: vec![
                App::new(1, "Desktop", true),
                App::new(881_448_767, "Steam Big Picture", false),
            ],
            encrypt_rtsp: true,
            encrypt_video: true,
            permissions: None,
            rights_by_device: false,
            microphone: true,
            camera: Some((1920, 1080)),
            files: None,
            encodes: Codecs::of(Codec::H264),
            encodes_in_hdr: Codecs::NONE,
            answer_after: Duration::ZERO,
            real_ports: false,
            waits_for_goodbye: false,
            screen: Arc::new(Card),
            sound: Arc::new(Tune),
            controls: None,
            starter: None,
            store: None,
            locks_key: true,
            card: Some(HOST_CARD.to_owned()),
            forgets_for_anyone: true,
            keeps_attempts: true,
            takes_pin: false,
            clipboard: None,
            changes_bitrate: true,
            full_colour: true,
        }
    }
}

/// The host's certificate and key, and the TLS setup made from them.
struct HostIdentity {
    certificate_pem: String,
    certificate: ServerIdentifier,
    /// The host's private key. The crypto helpers call any private key a
    /// "client secret".
    key: ClientSecret,
    tls: Arc<ServerConfig>,
}

/// The address of the network card of this computer, written as hosts write
/// it: the card a device reached it by, at `local`, or else the one it
/// reaches its network by, for a device that came through a tunnel.
fn own_card(local: IpAddr) -> Option<String> {
    let cards = if_addrs::get_if_addrs().ok()?;
    let card = [Some(local.to_canonical()), crate::invite::main_address()]
        .into_iter()
        .flatten()
        .filter_map(|address| cards.iter().find(|card| card.ip() == address))
        .find_map(|card| leto_system::link::card(&card.name, card.index))?;
    Some(card.map(|byte| format!("{byte:02x}")).join(":"))
}

/// Copies what a host keeps in the folder `from` (who it is, the devices
/// paired with it, and its list of apps) to `service`, the folder of Leto's
/// service, whose host takes it up: the same PC to every device. Returns
/// whether `from` held any.
///
/// # Errors
///
/// When a file cannot be read or written, or the key in `from` does not
/// open for the account this runs as: see [`ready_to_pass_on`].
pub fn pass_on(from: &Path, service: &Path) -> io::Result<bool> {
    copy_kept(from, service, Opens::Folder)
}

/// Copies the same back from the folder of Leto's service to `to`, that of
/// a person. The key is locked for this PC there, and for the person once
/// their Leto calls [`lock_kept`] or starts the host: this may run as an
/// administrator of another account.
///
/// # Errors
///
/// When a file cannot be read or written.
pub fn hand_back(service: &Path, to: &Path) -> io::Result<bool> {
    copy_kept(service, to, Opens::Pc)
}

/// Has the key of the host kept in `folder` open for an administrator of
/// this PC too, who is about to [`pass_on`] what is there. [`lock_kept`]
/// ends it.
///
/// # Errors
///
/// When the key does not open, or cannot be written.
pub fn ready_to_pass_on(folder: &Path) -> io::Result<()> {
    store::turn_over(folder, Opens::Pc)
}

/// Locks the key of the host kept in `folder` for the person this program
/// runs as, where the system does so. Nothing happens when there is none,
/// or when it is locked already.
///
/// # Errors
///
/// When the key does not open, or cannot be written.
pub fn lock_kept(folder: &Path) -> io::Result<()> {
    store::turn_over(folder, Opens::Person)
}

fn copy_kept(from: &Path, to: &Path, opens: Opens) -> io::Result<bool> {
    let copied = store::copy(from, to, opens)?;
    if copied {
        crate::apps::copy_kept(from, to)?;
    }
    Ok(copied)
}

/// A device that waits for its PIN to be typed on the host.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Asking {
    /// Which request it is: every request for a PIN has a number of its
    /// own, larger than the one before.
    pub number: u64,
    /// The name it goes by unless another is typed with its PIN: the one it
    /// has here when it was paired before, or else what it calls itself,
    /// when that says anything. A computer gives its name, a phone often
    /// gives none.
    pub name: String,
    /// Where it asks from.
    pub address: Option<IpAddr>,
}

/// How a pairing ended, once its PIN was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    /// The request it was: see [`Asking::number`].
    pub number: u64,
    /// The device is paired. Otherwise the PIN typed on the host was not
    /// the one the device showed.
    pub paired: bool,
}

/// A device the host is paired with.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PairedDevice {
    /// What tells it from the others, the same from one launch of the host
    /// to the next: made from its certificate.
    pub key: String,
    /// The name it goes by: the one typed with its PIN or given since, or
    /// else what it called itself. Empty when it has none.
    pub name: String,
    /// It is streaming at this moment.
    pub streaming: bool,
    /// What it may do: bits of [`rights::EVERY_RIGHT`]. `None` from a host
    /// that does not set it device by device, as one of an earlier version.
    #[serde(default)]
    pub rights: Option<u32>,
    /// It is sending its camera at this moment. A host of an earlier
    /// version takes neither this nor the next.
    #[serde(default)]
    pub sends_camera: bool,
    /// It is sending its microphone at this moment.
    #[serde(default)]
    pub sends_microphone: bool,
}

/// What a device called itself when it asked to pair, as far as it is
/// worth showing: without what a keyboard cannot type, not too long, and
/// empty for the names that say nothing. Moonlight calls every device
/// "roth", and a phone calls itself "localhost".
fn said_name(query: &HashMap<&str, &str>) -> String {
    let said = query.get("devicename").map(|said| unescape(said)).unwrap_or_default();
    let said: String = said.chars().filter(|letter| !letter.is_control()).take(40).collect();
    let said = said.trim();
    if said.eq_ignore_ascii_case("roth") || said.eq_ignore_ascii_case("localhost") {
        return String::new();
    }
    said.to_owned()
}

/// `text` as it was before it went into an address: `%20` is a space again.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match (escaped, bytes[at]) {
            (Some(byte), _) => {
                plain.push(byte);
                at += 3;
            }
            (None, b'+') => {
                plain.push(b' ');
                at += 1;
            }
            (None, byte) => {
                plain.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

/// What tells a paired device from the others: the start of the SHA-256 of
/// its certificate, in hexadecimal.
fn key_of(certificate: &[u8]) -> String {
    hex(&sha256(certificate)[..8]).to_lowercase()
}

/// What one pairing attempt has established so far.
#[derive(Default)]
struct Pairing {
    /// Whether an attempt is under way. Like Sunshine and Apollo, the host
    /// keeps one that never got its PIN, and holds one attempt at a time:
    /// every Moonlight client sends the same unique id.
    open: bool,
    /// The last step the attempt went through, from 1 to 4.
    step: u8,
    /// The request that waits for the PIN of this attempt, by its number
    /// ([`Shared::asked`]): the last that asked. An earlier one that still
    /// waits finds another number here, and gives up.
    waits: Option<u64>,
    /// The number of the last request that asked for the PIN of this
    /// attempt, kept once the PIN is there: see [`Outcome::number`].
    number: u64,
    /// What the device that asked last calls itself: see [`said_name`].
    said_name: String,
    /// Where it asked from.
    address: Option<IpAddr>,
    /// The name typed on the host with the PIN, if one was.
    name: String,
    client_certificate: Option<pem::Pem>,
    key: [u8; 16],
    server_secret: [u8; 16],
    server_challenge: [u8; 16],
    client_hash: Vec<u8>,
}

impl Pairing {
    /// The PIN is there: the first step is done, and the key follows.
    fn begin(&mut self, salt: &[u8], pin: Pin) {
        let mut salted = salt.to_vec();
        salted.extend(pin.to_string().bytes());
        self.step = 1;
        self.key.copy_from_slice(&sha256(&salted)[..16]);
    }
}

/// An invitation the host gave: see [`Host::invite`].
struct Given {
    pin: Pin,
    secret: String,
    until: Instant,
}

struct Shared {
    identity: Mutex<HostIdentity>,
    /// The PIN typed on the host, once someone typed it, and the name
    /// typed with it for the device, or nothing.
    typed_pin: Mutex<Option<(Pin, String)>>,
    /// The invitation a device can pair by, while there is one. Locked
    /// after [`Shared::pairing`], never the other way round.
    given: Mutex<Option<Given>>,
    pairing: Mutex<Pairing>,
    /// How the last pairing that got its PIN ended.
    outcome: Mutex<Option<Outcome>>,
    /// How many requests asked for a PIN to be typed so far: each has its
    /// number, for [`Pairing::waits`].
    asked: AtomicU64,
    /// The paired devices.
    paired: Mutex<Vec<Paired>>,
    /// See [`Host::require_encryption`]. The streams look at it too.
    requires_encryption: Arc<AtomicBool>,
    /// See [`Host::end_idle_after`]. In seconds, 0 for never.
    ends_idle_after: AtomicU64,
    playing: Mutex<Playing>,
    /// See [`Options::permissions`]. The owner can change them at any time.
    permissions: Mutex<Option<u32>>,
    options: Options,
    /// The apps listed last: those of the options, or what the starter
    /// listed the last time a device asked ([`Starter::apps`]).
    apps: Mutex<Vec<App>>,
    /// The id the host reports: the one it was kept with, or the one of
    /// its options.
    id: String,
    store: Option<Store>,
    http_port: u16,
    https_port: u16,
    /// Where the camera of a client arrives, when the host takes one.
    cameras: Option<Arc<camera::Cameras>>,
    /// Where the files of a client go, when the host takes them.
    files: Option<Files>,
    /// Starts no stream for now: see [`Host::refuse_streams`].
    busy: AtomicBool,
    /// How many of the next streams bring no pictures: see
    /// [`Host::send_no_pictures`].
    blank: AtomicU32,
    /// Packets of pictures that do not leave: see [`Host::lose_packets`].
    losing: Arc<AtomicU32>,
    /// How many streams were started so far.
    streams: AtomicU64,
    stop: AtomicBool,
}

impl Shared {
    /// The codecs offered now.
    fn encodes(&self) -> Codecs {
        self.options.screen.encodes().unwrap_or(self.options.encodes)
    }

    /// Those of them offered in HDR now.
    fn encodes_in_hdr(&self) -> Codecs {
        let options = &self.options;
        options
            .screen
            .encodes_in_hdr()
            .unwrap_or(options.encodes_in_hdr)
            .shared_with(self.encodes())
    }

    /// The apps to list, read again: the PC's owner may have set up
    /// another since a device last asked.
    fn apps_now(&self) -> Vec<App> {
        let mut apps = lock(&self.apps);
        if let Some(fresh) = self.options.starter.as_ref().and_then(|starter| starter.apps()) {
            *apps = fresh;
        }
        apps.clone()
    }

    /// The app `app` closed, if one ran: what it started ends, on a thread
    /// of its own, since putting things back can take a while.
    fn closed(&self, app: Option<u32>) {
        if let (Some(app), Some(starter)) = (app, self.options.starter.clone()) {
            thread::spawn(move || starter.stop(app));
        }
    }

    /// What the paired device that shows `certificate` may do, as bits of
    /// [`permission`]: nothing once it is unpaired. `None` on a host where
    /// every device may do everything.
    fn may(&self, certificate: &[u8]) -> Option<u32> {
        if !self.options.rights_by_device {
            return *lock(&self.permissions);
        }
        let paired = lock(&self.paired);
        let known = paired.iter().find(|known| known.certificate == certificate);
        Some(known.map_or(0, |known| known.rights))
    }

    /// See [`Host::end_idle_after`].
    fn idle_limit(&self) -> Option<Duration> {
        let seconds = self.ends_idle_after.load(Ordering::SeqCst);
        (seconds > 0).then(|| Duration::from_secs(seconds))
    }

    /// Ends the streams of the devices that did nothing for too long.
    fn end_idle(&self) {
        let Some(limit) = self.idle_limit() else { return };
        let mut playing = lock(&self.playing);
        // Someone who waits for their files to arrive touches nothing.
        let sends_files = |viewer: &Viewer| {
            let device = viewer.device.as_deref();
            let quiet =
                device.zip(self.files.as_ref()).and_then(|(device, files)| files.quiet_for(device));
            quiet.is_some_and(|quiet| quiet < limit)
        };
        let over = |viewer: &Viewer| {
            viewer.session.alive() && viewer.session.unused_for() >= limit && !sends_files(viewer)
        };
        let idle: Vec<Vec<u8>> = playing
            .viewers
            .iter()
            .filter(|viewer| over(viewer))
            .filter_map(|viewer| viewer.device.clone())
            .collect();
        for device in idle {
            log::info!("a device did nothing for {} s: its stream ends", limit.as_secs());
            if let Some(cameras) = &self.cameras {
                cameras.close(&device, None);
            }
            // Before its stream ends: it asks at once whether the app runs.
            playing.sent_away.retain(|away| away.device != device);
            playing.sent_away.push(SentAway { device: device.clone(), idle: Some(Instant::now()) });
            playing.end(true, |viewer| viewer.is(&device));
        }
    }

    /// Writes the paired devices down, for a host that keeps them.
    fn keep_devices(&self) {
        let Some(store) = &self.store else { return };
        let devices = lock(&self.paired).clone();
        if let Err(error) = store.keep_devices(
            &self.id,
            &devices,
            self.requires_encryption.load(Ordering::SeqCst),
            self.ends_idle_after.load(Ordering::SeqCst),
        ) {
            log::warn!("the paired devices could not be kept: {error}");
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The app the host is running, and the streams to the devices that watch.
#[derive(Default)]
struct Playing {
    /// The running app. It keeps running when the clients leave.
    app: Option<u32>,
    /// The streams, one for each device, the last that began last.
    viewers: Vec<Viewer>,
    /// The ports they share, at each address of this computer a device
    /// asked at.
    ports: Vec<Weak<ports::Open>>,
    /// The devices whose stream this PC ended while the app goes on. They
    /// are told that no app runs: a device whose stream ends while its app
    /// runs takes it for lost, and a Leto would ask for it again by itself.
    sent_away: Vec<SentAway>,
    /// What the last stream that ended had done.
    last: Option<StreamReport>,
    /// What the client of that stream had done with its keyboard, mouse and
    /// gamepads.
    last_inputs: Vec<Input>,
    /// What its microphone had sent.
    last_heard: Vec<f32>,
    /// What the client asked of its screen when it last launched or resumed.
    screen_asked: Option<ScreenAsked>,
}

/// A device whose stream this PC ended.
struct SentAway {
    /// Its certificate.
    device: Vec<u8>,
    /// When it ended because the device did nothing for too long: it is told
    /// so for [`IDLE_TOLD_FOR`], and may then go back to the app that runs.
    /// `None` when the owner ended it while others went on watching: until
    /// the device starts a stream again.
    idle: Option<Instant>,
}

impl SentAway {
    /// Whether the device is still told that no app runs.
    fn holds(&self) -> bool {
        self.idle.is_none_or(|since| since.elapsed() < IDLE_TOLD_FOR)
    }
}

/// How long a device whose stream ended because it did nothing is told that
/// no app runs. It asks as soon as its stream ends, which it may take a
/// while to notice.
const IDLE_TOLD_FOR: Duration = Duration::from_secs(30);

/// How often the streams are looked at for devices that do nothing.
const IDLE_LOOK: Duration = Duration::from_millis(200);

/// One device that watches.
struct Viewer {
    session: stream::Session,
    /// Its certificate.
    device: Option<Vec<u8>>,
    /// What it may do now, as the stream itself looks at it.
    rights: Arc<AtomicU32>,
}

impl Viewer {
    fn is(&self, certificate: &[u8]) -> bool {
        self.device.as_deref() == Some(certificate)
    }
}

/// What a client asked of the screen of its stream when it launched an app
/// or went back to one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenAsked {
    /// The `mode` it sent: width, height and pace, as in `1920x1080x60`.
    pub mode: Option<String>,
    /// It asked for a screen of its own, as Apollo makes one.
    pub virtual_display: bool,
    /// How large text should be on that screen, in percent.
    pub scale_percent: Option<u32>,
}

impl Playing {
    /// Ends the streams that are `over`, and keeps the report of the last.
    fn end(&mut self, tell_client: bool, over: impl Fn(&Viewer) -> bool) {
        for mut viewer in self.viewers.extract_if(.., |viewer| over(viewer)) {
            let session = &mut viewer.session;
            session.stop(tell_client);
            self.last = Some(session.report());
            self.last_inputs = session.inputs();
            self.last_heard = session.heard();
        }
    }

    /// Ends every stream.
    fn end_all(&mut self, tell_client: bool) {
        self.end(tell_client, |_| true);
    }

    /// The app closes, and every stream of it ends. Returns the one that
    /// ran.
    fn close(&mut self) -> Option<u32> {
        self.end_all(true);
        self.sent_away.clear();
        self.app.take()
    }

    /// The stream that began last, of those that play.
    fn latest(&self) -> Option<&stream::Session> {
        self.viewers.last().map(|viewer| &viewer.session)
    }

    /// Whether the device that shows `certificate` is watching.
    fn watches(&self, certificate: &[u8]) -> bool {
        self.viewers.iter().any(|viewer| viewer.is(certificate) && viewer.session.alive())
    }

    /// The ports of the streams at `address`: those the others there use,
    /// or new ones.
    fn ports_at(&mut self, address: IpAddr, numbers: ports::Ports) -> io::Result<Arc<ports::Open>> {
        self.ports.retain(|open| open.strong_count() > 0);
        let open = self.ports.iter().filter_map(Weak::upgrade);
        if let Some(open) = open.into_iter().find(|open| open.address() == address) {
            return Ok(open);
        }
        let open = Arc::new(ports::Open::at(address, numbers)?);
        self.ports.push(Arc::downgrade(&open));
        Ok(open)
    }
}

/// A running host. Stops when dropped.
pub struct Host {
    shared: Arc<Shared>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl Host {
    /// Starts a host. Fails when its ports are taken, or when what an
    /// earlier host kept cannot be read.
    pub fn start(options: Options) -> io::Result<Self> {
        let store = options.store.as_deref().map(|folder| {
            Store::new(folder, if options.locks_key { Opens::Person } else { Opens::Folder })
        });
        let kept = store.as_ref().map(Store::load).transpose()?.flatten();
        let (identity, id, paired, requires_encryption, ends_idle_after) = match kept {
            Some(kept) => {
                let id = if kept.id.is_empty() { options.id.clone() } else { kept.id };
                let identity = identity_of(kept.certificate, kept.key)?;
                (identity, id, kept.devices, kept.requires_encryption, kept.ends_idle_after)
            }
            None => {
                let identity = new_identity()?;
                if let Some(store) = &store {
                    store.keep_identity(&identity.certificate.to_pem(), &identity.key.to_pem())?;
                    store.keep_devices(&options.id, &[], false, 0)?;
                }
                (identity, options.id.clone(), Vec::new(), false, 0)
            }
        };

        let (http, cameras, api) = listen(&options)?;
        let https = TcpListener::bind((options.interface.as_str(), options.port_at(-5)))?;
        let files = options.files.clone().map(Files::new);
        let shared = Arc::new(Shared {
            identity: Mutex::new(identity),
            typed_pin: Mutex::new(None),
            given: Mutex::new(None),
            pairing: Mutex::new(Pairing::default()),
            outcome: Mutex::new(None),
            asked: AtomicU64::new(0),
            paired: Mutex::new(paired),
            requires_encryption: Arc::new(AtomicBool::new(requires_encryption)),
            ends_idle_after: AtomicU64::new(ends_idle_after),
            playing: Mutex::new(Playing::default()),
            permissions: Mutex::new(options.permissions),
            apps: Mutex::new(options.apps.clone()),
            options,
            id,
            store,
            http_port: http.local_addr()?.port(),
            https_port: https.local_addr()?.port(),
            cameras,
            files,
            busy: AtomicBool::new(false),
            blank: AtomicU32::new(0),
            losing: Arc::default(),
            streams: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });

        let mut threads = vec![
            serve(http, Arc::clone(&shared), Service::Plain)?,
            serve(https, Arc::clone(&shared), Service::Secure)?,
        ];
        threads.push(thread::spawn({
            let shared = Arc::clone(&shared);
            move || {
                while !shared.stop.load(Ordering::SeqCst) {
                    shared.end_idle();
                    thread::sleep(IDLE_LOOK);
                }
            }
        }));
        if let Some(api) = api {
            threads.push(serve(api, Arc::clone(&shared), Service::LetoApi)?);
        }
        if let Some(cameras) = &shared.cameras {
            threads.push(thread::spawn({
                let (cameras, shared) = (Arc::clone(cameras), Arc::clone(&shared));
                move || cameras.receive(&shared.stop)
            }));
        }
        Ok(Self { shared, threads })
    }

    /// The id the host reports to clients.
    pub fn id(&self) -> &str {
        &self.shared.id
    }

    /// The address a person would type to add this host.
    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.shared.http_port)
    }

    /// The codecs devices are offered now.
    pub fn encodes(&self) -> Codecs {
        self.shared.encodes()
    }

    /// The port of the plain HTTP API, the one hosts announce.
    pub fn port(&self) -> u16 {
        self.shared.http_port
    }

    /// Someone types a PIN in the host's pairing page.
    pub fn type_pin(&self, pin: Pin) {
        self.type_pin_named(pin, "");
    }

    /// Someone types a PIN in the host's pairing page, with a name for the
    /// device that shows it. Without a name, the device goes by what it
    /// calls itself.
    pub fn type_pin_named(&self, pin: Pin, name: &str) {
        *lock(&self.shared.typed_pin) = Some((pin, name.trim().to_owned()));
        // Never the PIN itself.
        log::info!("a PIN was typed on this PC");
    }

    /// Someone types the PIN of one request, the one with this `number`
    /// (see [`Asking::number`]), with a name for the device that shows it.
    /// The PIN goes to that request and to no other: returns whether it
    /// still waited.
    pub fn type_pin_for(&self, number: u64, pin: Pin, name: &str) -> bool {
        // Held until the PIN is there: no other request comes in between.
        let pairing = lock(&self.shared.pairing);
        if pairing.waits != Some(number) {
            return false;
        }
        *lock(&self.shared.typed_pin) = Some((pin, name.trim().to_owned()));
        drop(pairing);
        // Never the PIN itself.
        log::info!("a PIN was typed on this PC");
        true
    }

    /// Lets one device pair without anyone typing its PIN: the first that
    /// proves, within `lasts`, that it knows `secret`, which it read on the
    /// screen of this PC. It then pairs with `pin`. An earlier invitation is
    /// over.
    pub fn invite(&self, pin: Pin, secret: &str, lasts: Duration) {
        let given = Given { pin, secret: secret.to_owned(), until: Instant::now() + lasts };
        *lock(&self.shared.given) = Some(given);
    }

    /// The invitation given last is over, whether or not it was used.
    pub fn withdraw_invitation(&self) {
        *lock(&self.shared.given) = None;
    }

    /// Whether a device can still pair by the invitation given last.
    pub fn invites(&self) -> bool {
        lock(&self.shared.given).as_ref().is_some_and(|given| given.until > Instant::now())
    }

    /// The SHA-256 of the certificate the host shows, DER encoded.
    pub fn fingerprint(&self) -> [u8; 32] {
        sha256(lock(&self.shared.identity).certificate.to_pem().contents())
    }

    /// Whether a device waits for its PIN to be typed here, at this
    /// moment: not one that asked and hung up since.
    pub fn awaits_pin(&self) -> bool {
        lock(&self.shared.pairing).waits.is_some()
    }

    /// The device that waits for its PIN to be typed here, if one does.
    pub fn asking(&self) -> Option<Asking> {
        let (number, said, address, certificate) = {
            let pairing = lock(&self.shared.pairing);
            let certificate = pairing.client_certificate.as_ref();
            (
                pairing.waits?,
                pairing.said_name.clone(),
                pairing.address,
                certificate.map(|certificate| certificate.contents().to_vec()),
            )
        };
        // A device that pairs again goes by the name it has here.
        let kept = certificate.and_then(|certificate| {
            let paired = lock(&self.shared.paired);
            let known = paired.iter().find(|known| known.certificate == certificate);
            known.map(|known| known.name.clone()).filter(|name| !name.is_empty())
        });
        Some(Asking { number, name: kept.unwrap_or(said), address })
    }

    /// How the last pairing that got its PIN ended, once it has.
    pub fn outcome(&self) -> Option<Outcome> {
        *lock(&self.shared.outcome)
    }

    /// The devices the host is paired with, in the order they paired.
    pub fn devices(&self) -> Vec<PairedDevice> {
        // The streams first, as everywhere: never both locks the other way.
        let streaming = {
            let playing = lock(&self.shared.playing);
            let alive = playing.viewers.iter().filter(|viewer| viewer.session.alive());
            alive.filter_map(|viewer| viewer.device.clone()).collect::<Vec<_>>()
        };
        let cameras = self.shared.cameras.as_ref();
        let sender = cameras.and_then(|cameras| cameras.sender());
        let speaker = cameras.and_then(|cameras| cameras.speaker());
        lock(&self.shared.paired)
            .iter()
            .map(|device| PairedDevice {
                key: key_of(&device.certificate),
                name: device.name.clone(),
                streaming: streaming.contains(&device.certificate),
                rights: self.shared.options.rights_by_device.then_some(device.rights),
                sends_camera: sender.as_deref() == Some(device.certificate.as_slice()),
                sends_microphone: speaker.as_deref() == Some(device.certificate.as_slice()),
            })
            .collect()
    }

    /// The owner gives the device known as `key` another name. Returns
    /// whether there is such a device.
    pub fn rename_device(&self, key: &str, name: &str) -> bool {
        let renamed = {
            let mut paired = lock(&self.shared.paired);
            let device = paired.iter_mut().find(|device| key_of(&device.certificate) == key);
            device.map(|device| name.trim().clone_into(&mut device.name)).is_some()
        };
        if renamed {
            self.shared.keep_devices();
        }
        renamed
    }

    /// The owner lets the device known as `key` do what `right` is for, or
    /// no longer: bits of [`rights::EVERY_RIGHT`]. What it does of it at
    /// this moment ends. Returns whether there is such a device.
    pub fn allow_device(&self, key: &str, right: u32, allowed: bool) -> bool {
        let right = right & rights::EVERY_RIGHT;
        let certificate = {
            let mut paired = lock(&self.shared.paired);
            let device = paired.iter_mut().find(|device| key_of(&device.certificate) == key);
            let Some(device) = device else { return false };
            let before = device.rights;
            device.rights = if allowed { before | right } else { before & !right };
            if device.rights == before {
                return true;
            }
            log::info!("the device {key} may now do {:#x} on this PC", device.rights);
            device.certificate.clone()
        };
        self.shared.keep_devices();

        {
            let mut playing = lock(&self.shared.playing);
            // Read again: the owner may have changed it once more since.
            let rights = self.shared.may(&certificate).unwrap_or(u32::MAX);
            for viewer in playing.viewers.iter().filter(|viewer| viewer.is(&certificate)) {
                viewer.rights.store(rights, Ordering::SeqCst);
            }
            if rights & VIEW_OR_LAUNCH == 0 {
                // The app keeps running, as on Apollo.
                playing.end(true, |viewer| viewer.is(&certificate));
            }
        }
        if let Some(cameras) = &self.shared.cameras
            && !allowed
        {
            let camera = right & permission::CAMERA != 0;
            cameras.cut(&certificate, camera, right & permission::MICROPHONE != 0);
        }
        true
    }

    /// Whether a stream has to be encrypted whole, as [`Self::require_encryption`]
    /// last said.
    pub fn requires_encryption(&self) -> bool {
        self.shared.requires_encryption.load(Ordering::SeqCst)
    }

    /// The owner takes only streams whose handshake (RTSP), control
    /// connection, pictures and sound are all encrypted, or no longer. A
    /// device that can is asked to encrypt all of it, and one that does not
    /// is refused, as Sunshine and Apollo do when encryption is mandatory.
    /// The streams that play and are not encrypted whole end.
    pub fn require_encryption(&self, required: bool) {
        // Before the look at the stream: one being settled looks after.
        if self.shared.requires_encryption.swap(required, Ordering::SeqCst) == required {
            return;
        }
        log::info!(
            "streams that are not encrypted whole are {} on this PC",
            if required { "refused" } else { "allowed" }
        );
        self.shared.keep_devices();
        if required {
            lock(&self.shared.playing).end(true, |viewer| viewer.session.in_clear());
        }
    }

    /// How long a device may do nothing before its stream ends, as
    /// [`Self::end_idle_after`] last said. `None` for as long as it likes.
    pub fn ends_idle_after(&self) -> Option<Duration> {
        self.shared.idle_limit()
    }

    /// The owner has the stream of a device end once nobody has touched its
    /// keyboard, its mouse or its gamepads, the PC has played no sound and
    /// no file of the device has been arriving for `limit`, in whole
    /// seconds, or never with `None`. Each device is looked at by itself.
    /// The app keeps running, for the person to find what they left when
    /// they come back.
    pub fn end_idle_after(&self, limit: Option<Duration>) {
        let seconds = limit.map_or(0, |limit| limit.as_secs().max(1));
        if self.shared.ends_idle_after.swap(seconds, Ordering::SeqCst) == seconds {
            return;
        }
        match limit {
            Some(_) => log::info!(
                "a stream ends after {seconds} s without a touch, a sound or a file, from now on"
            ),
            None => log::info!("a stream goes on however long nobody uses it"),
        }
        self.shared.keep_devices();
    }

    /// The owner removes the device known as `key`: its stream ends, and
    /// it has to pair again. Returns whether there was such a device.
    pub fn forget_device(&self, key: &str) -> bool {
        let forgotten = {
            let mut paired = lock(&self.shared.paired);
            let at = paired.iter().position(|device| key_of(&device.certificate) == key);
            at.map(|at| paired.remove(at))
        };
        let Some(forgotten) = forgotten else { return false };
        self.shared.keep_devices();
        // Its camera and its microphone too: what it was told to seal them
        // with no longer opens anything.
        if let Some(cameras) = &self.shared.cameras {
            cameras.close(&forgotten.certificate, None);
        }
        lock(&self.shared.playing).end(true, |viewer| viewer.is(&forgotten.certificate));
        log::info!("a device was unpaired on this PC");
        true
    }

    /// The owner ends the stream of the device known as `key`, if it has
    /// one. The app closes with it, unless others watch it: a device takes a
    /// stream that ends while its app runs for a lost one, and a Leto would
    /// take it up again by itself a moment later. With others there, this
    /// device alone is told that the app closed.
    pub fn end_stream_of(&self, key: &str) {
        let mut playing = lock(&self.shared.playing);
        let watching = |viewer: &&Viewer| {
            viewer.session.alive() && viewer.device.as_deref().is_some_and(|it| key_of(it) == key)
        };
        let Some(device) = playing.viewers.iter().find(watching).and_then(|it| it.device.clone())
        else {
            return;
        };
        if let Some(cameras) = &self.shared.cameras {
            cameras.close(&device, None);
        }
        if playing.viewers.iter().any(|viewer| viewer.session.alive() && !viewer.is(&device)) {
            // Before its stream ends: it asks at once whether the app runs.
            playing.sent_away.push(SentAway { device: device.clone(), idle: None });
            playing.end(true, |viewer| viewer.is(&device));
        } else {
            self.shared.closed(playing.close());
        }
    }

    /// The host's owner changes what paired devices may do. See
    /// [`Options::permissions`].
    pub fn set_permissions(&self, permissions: Option<u32>) {
        *lock(&self.shared.permissions) = permissions;
        if !self.shared.options.rights_by_device {
            let rights = permissions.unwrap_or(u32::MAX);
            for viewer in &lock(&self.shared.playing).viewers {
                viewer.rights.store(rights, Ordering::SeqCst);
            }
        }
    }

    /// The host's owner removes every paired device.
    pub fn forget_clients(&self) {
        lock(&self.shared.paired).clear();
        self.shared.keep_devices();
    }

    pub fn paired_clients(&self) -> usize {
        lock(&self.shared.paired).len()
    }

    /// The app the host is running, whether or not a client is watching.
    pub fn running_app(&self) -> Option<u32> {
        lock(&self.shared.playing).app
    }

    /// What the client asked of its screen when it last launched or resumed
    /// an app.
    pub fn screen_asked(&self) -> Option<ScreenAsked> {
        lock(&self.shared.playing).screen_asked.clone()
    }

    /// What the stream that began last has done so far, or the last one that
    /// ended when none plays.
    pub fn stream_report(&self) -> Option<StreamReport> {
        let playing = lock(&self.shared.playing);
        playing.latest().map(stream::Session::report).or(playing.last)
    }

    /// What the client did with its keyboard, mouse and gamepads during the
    /// current stream, in order, or during the last one if it ended.
    pub fn inputs(&self) -> Vec<Input> {
        let playing = lock(&self.shared.playing);
        match playing.latest() {
            Some(session) => session.inputs(),
            None => playing.last_inputs.clone(),
        }
    }

    /// What the client's microphone sent during the current stream, or
    /// during the last one if it ended: one channel at 48 kHz, the last ten
    /// seconds at most.
    pub fn heard(&self) -> Vec<f32> {
        let playing = lock(&self.shared.playing);
        match playing.latest() {
            Some(session) => session.heard(),
            None => playing.last_heard.clone(),
        }
    }

    /// The app closes on the host: the host tells the client and the stream
    /// ends.
    pub fn close_app(&self) {
        let closed = lock(&self.shared.playing).close();
        self.shared.closed(closed);
    }

    /// The host ends the stream but the app keeps running, as when the
    /// host's owner stops the session from the host's own interface.
    pub fn drop_stream(&self) {
        lock(&self.shared.playing).end_all(true);
    }

    /// Writes into `folder` what an Apollo keeps in its settings folder, as
    /// Apollo writes it: its certificate and private key, its port, and the
    /// devices it is paired with, each with these `permissions`
    /// ([`permission`]) or, without any, with none said, as on a Sunshine.
    /// It is what a Leto host started beside an Apollo reads to take the
    /// same devices.
    pub fn write_apollo_folder(&self, folder: &Path, permissions: Option<u32>) -> io::Result<()> {
        let credentials = folder.join("credentials");
        fs::create_dir_all(&credentials)?;
        {
            let identity = lock(&self.shared.identity);
            fs::write(credentials.join("cacert.pem"), &identity.certificate_pem)?;
            fs::write(credentials.join("cakey.pem"), identity.key.to_pem().to_string())?;
        }
        fs::write(folder.join("sunshine.conf"), format!("port = {}\n", self.shared.http_port))?;
        let devices: Vec<_> = lock(&self.shared.paired)
            .iter()
            .enumerate()
            .map(|(number, device)| {
                let certificate = pem::Pem::new("CERTIFICATE", device.certificate.clone());
                let mut device = serde_json::json!({
                    "name": format!("Device {}", number + 1),
                    "cert": pem::encode(&certificate),
                    "uuid": format!("00000000-0000-4000-8000-{number:012}"),
                });
                if let Some(permissions) = permissions {
                    device["perm"] = permissions.into();
                }
                device
            })
            .collect();
        let state = serde_json::json!({
            "root": { "uniqueid": self.shared.id, "named_devices": devices }
        });
        fs::write(folder.join("sunshine_state.json"), state.to_string())
    }

    /// The port a client asks on to send its camera, when the host takes
    /// one. See [`Options::camera`].
    pub fn camera_port(&self) -> Option<u16> {
        self.shared.cameras.as_ref().map(|cameras| cameras.port())
    }

    /// What arrived of the files devices put on the PC.
    pub fn files_report(&self) -> FilesReport {
        self.shared.files.as_ref().map(Files::report).unwrap_or_default()
    }

    /// What arrives of the cameras and the microphones of the devices, to
    /// keep and to watch, when the host takes a camera.
    pub fn cameras(&self) -> Option<&Arc<camera::Cameras>> {
        self.shared.cameras.as_ref()
    }

    /// What the camera of a client did: the one that is sending, or the last
    /// one that did.
    pub fn camera_report(&self) -> CameraReport {
        self.shared.cameras.as_ref().map(|cameras| cameras.report()).unwrap_or_default()
    }

    /// The last picture of the camera a client is sending.
    pub fn seen(&self) -> Option<Arc<Seen>> {
        self.shared.cameras.as_ref().and_then(|cameras| cameras.seen())
    }

    /// The next picture of the stream leaves `late`, once, as on a PC that
    /// was busy with something else for a moment: made at its time, and
    /// sent that much after it. For what a client makes of a late picture.
    pub fn hold_a_picture(&self, late: Duration) {
        if let Some(session) = lock(&self.shared.playing).latest() {
            session.hold_a_picture(late);
        }
    }

    /// Of a hundred packets of pictures, `percent` do not leave from now on,
    /// in this stream and the next ones: as on a network that carries less
    /// than it is given. For what a client does about it.
    pub fn lose_packets(&self, percent: u32) {
        self.shared.losing.store(percent.min(100), Ordering::SeqCst);
    }

    /// Starts no stream, for now, and says that it is busy: as a host that
    /// has not noticed yet that the client it streamed to is gone.
    pub fn refuse_streams(&self, refused: bool) {
        self.shared.busy.store(refused, Ordering::SeqCst);
    }

    /// The next `streams` streams connect and bring no pictures, as from a
    /// PC whose screen is not ready to be captured. The ones after do.
    pub fn send_no_pictures(&self, streams: u32) {
        self.shared.blank.store(streams, Ordering::SeqCst);
    }

    /// How many streams the host started so far.
    pub fn streams_started(&self) -> u64 {
        self.shared.streams.load(Ordering::SeqCst)
    }

    /// The host's owner stops letting devices send their camera, or lets
    /// them again.
    pub fn refuse_camera(&self, refused: bool) {
        if let Some(cameras) = &self.shared.cameras {
            cameras.refuse(refused);
        }
    }

    /// The host stops answering devices that ask to send their camera, as
    /// a PC that is slow would, until it is told to answer again: what
    /// waits is answered then. For what a client does in the meantime.
    pub fn hold_camera(&self, held: bool) {
        if let Some(cameras) = &self.shared.cameras {
            cameras.hold(held);
        }
    }

    /// Something else now answers on this address with the same name and id
    /// but another certificate and key: an impostor, or a reinstalled host.
    pub fn become_impostor(&self) {
        if let Ok(identity) = new_identity() {
            *lock(&self.shared.identity) = identity;
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        lock(&self.shared.playing).end_all(false);
        // A device that is kept without an answer is let go.
        if let Some(cameras) = &self.shared.cameras {
            cameras.hold(false);
        }
        for thread in self.threads.drain(..) {
            // The thread that takes the camera waits for a packet as long
            // as it takes: it is sent one, and another should that be lost.
            while !thread.is_finished() {
                if let Some(cameras) = &self.shared.cameras {
                    cameras.wake();
                }
                thread::sleep(Duration::from_millis(2));
            }
            let _ = thread.join();
        }
        // One that a last request started meanwhile.
        lock(&self.shared.playing).end_all(false);
    }
}

/// Opens the host's own port and, for a host that takes a camera or files,
/// the one of Leto's API, which clients look for thirteen ports above it,
/// with the camera's own.
type Listening = (TcpListener, Option<Arc<camera::Cameras>>, Option<TcpListener>);

fn listen(options: &Options) -> io::Result<Listening> {
    let interface = options.interface.as_str();
    loop {
        let http = TcpListener::bind((interface, options.port))?;
        let port = http.local_addr()?.port();
        let opened = match options.camera {
            Some(largest) => camera::Cameras::open(interface, port, largest)
                .map(|(cameras, api)| (Some(cameras), Some(api))),
            None if options.files.is_some() => port
                .checked_add(camera::OFFSET)
                .ok_or_else(|| io::Error::from(io::ErrorKind::AddrNotAvailable))
                .and_then(|api| TcpListener::bind((interface, api)))
                .map(|api| (None, Some(api))),
            None => return Ok((http, None, None)),
        };
        match opened {
            Ok((cameras, api)) => return Ok((http, cameras, api)),
            // A port that was asked for by number stays: when the one above
            // it is taken, the host takes neither camera nor files.
            Err(error) if options.port != 0 => {
                log::warn!(
                    "no device sends its camera, its microphone or files here: the port {} above \
                     the host's own could not be opened: {error}",
                    camera::OFFSET
                );
                return Ok((http, None, None));
            }
            // Any port would do: another one, then.
            Err(_) => {}
        }
    }
}

/// What a port of the host is for.
#[derive(Clone, Copy)]
enum Service {
    Plain,
    Secure,
    LetoApi,
}

/// A host nobody knows yet: a new key, and the certificate that goes
/// with it.
fn new_identity() -> io::Result<HostIdentity> {
    let (certificate, key) =
        RustCryptoBackend.generate_client_identity().map_err(io::Error::other)?;
    identity_of(certificate.to_pem(), key.to_pem())
}

/// The host this certificate and this key make.
fn identity_of(certificate: pem::Pem, key: pem::Pem) -> io::Result<HostIdentity> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = AnyClient { algorithms: provider.signature_verification_algorithms };
    // Never the key in an error.
    let unusable = |_| io::Error::other("the host's certificate and key do not make a host");
    let tls = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(unusable)?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(
            vec![CertificateDer::from(certificate.contents().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.contents().to_vec())),
        )
        .map_err(unusable)?;
    Ok(HostIdentity {
        certificate_pem: certificate.to_string(),
        certificate: ServerIdentifier::from_pem(certificate),
        key: ClientSecret::from_pem(key),
        tls: Arc::new(tls),
    })
}

/// Like Sunshine, accept any client certificate during the TLS handshake and
/// decide afterwards whether that client is paired.
#[derive(Debug)]
struct AnyClient {
    algorithms: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for AnyClient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// How many connections each port of the host has open at once. A device has
/// a few, for a moment each.
const AT_ONCE: usize = 64;
/// How long one may take to say what it wants, until the host knows it for
/// that of a paired device.
const ASKS_WITHIN: Duration = Duration::from_secs(10);

fn serve(
    listener: TcpListener,
    shared: Arc<Shared>,
    service: Service,
) -> io::Result<thread::JoinHandle<()>> {
    listener.set_nonblocking(true)?;
    Ok(thread::spawn(move || {
        let guests = Guests::new(AT_ONCE, ASKS_WITHIN);
        let (guests, shared) = (&guests, &*shared);
        // Every connection is over before this thread is.
        thread::scope(|scope| {
            while !shared.stop.load(Ordering::SeqCst) {
                if guests.crowded() {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let Some(guest) = guests.admit(stream) else { continue };
                // A connection no thread can be made for is closed.
                let _ = thread::Builder::new().spawn_scoped(scope, move || match service {
                    Service::Plain => handle_plain(guest, shared),
                    Service::Secure => handle_secure(guest, shared),
                    Service::LetoApi => handle_leto_api(guest, shared),
                });
            }
            guests.end_all();
        });
    }))
}

fn handle_leto_api(guest: Guest<'_>, shared: &Shared) {
    let tls = Arc::clone(&lock(&shared.identity).tls);
    // Like the rest of the host, only for a device it is paired with.
    let access = |device: &[u8]| {
        if !knows(shared, device) {
            return Access::Stranger;
        }
        // A device of the stand-in for Apollo sends all of it, whatever
        // Apollo's own permissions, which know nothing of it.
        let rights = shared.options.rights_by_device;
        let rights = rights.then(|| shared.may(device)).flatten();
        let may = |right| rights.is_none_or(|held| held & right != 0);
        Access::Paired {
            camera: may(permission::CAMERA),
            microphone: may(permission::MICROPHONE),
            files: may(permission::FILES),
        }
    };
    camera::handle(guest, tls, access, shared.cameras.as_deref(), shared.files.as_ref());
}

fn handle_plain(mut guest: Guest<'_>, shared: &Shared) {
    let Some(target) = read_request(&mut guest) else { return };
    thread::sleep(shared.options.answer_after);
    let (kind, body) = {
        let stream = guest.stream();
        let device = Caller {
            address: stream.peer_addr().ok().map(|address| address.ip()),
            hung_up: &|| hung_up(stream),
            waits: &|| guest.welcome(),
        };
        respond(shared, &target, None, local_ip(stream), &device)
    };
    write_response(&mut guest, kind, &body);
}

fn handle_secure(guest: Guest<'_>, shared: &Shared) {
    let config = Arc::clone(&lock(&shared.identity).tls);
    let Some(mut stream) = shake_hands(config, guest) else { return };
    if resumed(&stream.conn) {
        return;
    }
    let client =
        stream.conn.peer_certificates().and_then(|chain| chain.first()).map(|c| c.to_vec());
    if client.as_ref().is_some_and(|certificate| knows(shared, certificate)) {
        stream.sock.welcome();
    }
    let Some(asked) = read_asked(&mut stream) else { return };
    thread::sleep(shared.options.answer_after);
    let path = asked.target.split('?').next().unwrap_or_default();
    if path == CLIPBOARD_PATH {
        let (status, body) = clipboard(shared, &asked, client.as_deref());
        write_status(&mut stream, status, "text/plain; charset=utf-8", &body);
        stream.conn.send_close_notify();
        let _ = stream.flush();
        return;
    }
    if asked.method != "GET" {
        return;
    }
    let target = asked.target;
    let (address, local) = {
        let socket = stream.sock.stream();
        (socket.peer_addr().ok().map(|address| address.ip()), local_ip(socket))
    };
    // Nothing waits for long over HTTPS: whether the device is still there
    // is not looked at.
    let device = Caller { address, hung_up: &|| false, waits: &|| {} };
    let (kind, body) = respond(shared, &target, Some(client), local, &device);
    write_response(&mut stream, kind, &body);
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

/// Where Apollo shares the clipboard of the PC with the device that
/// streams: `GET` reads it, `POST` writes it, `?type=text` both.
const CLIPBOARD_PATH: &str = "/actions/clipboard";

/// Answers a request on [`CLIPBOARD_PATH`] as Apollo does (`nvhttp.cpp`,
/// `getClipboard` and `setClipboard`): only to a paired device allowed to,
/// only for text, and only while that device streams. What is on the
/// clipboard never goes to the log.
fn clipboard(shared: &Shared, asked: &Asked, client: Option<&[u8]>) -> (&'static str, Vec<u8>) {
    const UNAUTHORIZED: &str = "401 Unauthorized";
    let Some(clipboard) = &shared.options.clipboard else { return ("404 Not Found", Vec::new()) };
    let Some(certificate) = client.filter(|certificate| knows(shared, certificate)) else {
        return (UNAUTHORIZED, Vec::new());
    };
    let reads = asked.method == "GET";
    let needed = if reads { permission::CLIPBOARD_READ } else { permission::CLIPBOARD_SET };
    let permissions = shared.may(certificate);
    if permissions.is_some_and(|granted| granted & needed == 0 || granted & VIEW_OR_LAUNCH == 0) {
        return (UNAUTHORIZED, Vec::new());
    }
    let query = asked.target.split_once('?').map_or("", |(_, query)| query);
    if !query.split('&').any(|pair| pair == "type=text") {
        return ("400 Bad Request", Vec::new());
    }
    if !lock(&shared.playing).watches(certificate) {
        return ("403 Forbidden", Vec::new());
    }
    if reads {
        return ("200 OK", clipboard.text().unwrap_or_default().into_bytes());
    }
    let Ok(text) = std::str::from_utf8(&asked.body) else {
        return ("400 Bad Request", Vec::new());
    };
    if clipboard.set_text(text) {
        log::debug!("the device that streams put {} bytes of text on the clipboard", text.len());
        ("200 OK", Vec::new())
    } else {
        ("500 Internal Server Error", Vec::new())
    }
}

/// Whether the client picked up an earlier TLS session instead of showing
/// its certificate again. Apollo then hangs up: it asks for a certificate
/// without giving OpenSSL a session id context (Sunshine, whose code that
/// is, most likely too), and OpenSSL answers such a session with an
/// `internal_error` alert. This host hangs up too, so that a client that
/// would fail on a real PC fails here.
fn resumed(connection: &ServerConnection) -> bool {
    connection.handshake_kind() == Some(HandshakeKind::Resumed)
}

/// The address of this machine the client reached.
fn local_ip(stream: &TcpStream) -> IpAddr {
    stream.local_addr().map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |address| address.ip())
}

/// The device at the other end of a request, as far as the host looks at
/// it while it answers.
struct Caller<'a> {
    /// Its address, for the log.
    address: Option<IpAddr>,
    /// Whether it hung up since it asked.
    hung_up: &'a dyn Fn() -> bool,
    /// It waits for someone to type its PIN, for as long as that takes: its
    /// connection makes room for no other.
    waits: &'a dyn Fn(),
}

impl fmt::Display for Caller<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.address {
            Some(address) => write!(formatter, "the device at {address}"),
            None => formatter.write_str("a device"),
        }
    }
}

/// Whether the device at the other end of `stream` hung up, or went away
/// in a way the system heard of. Nothing is read: what the device may
/// still send stays where it is.
fn hung_up(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let gone = match stream.peek(&mut [0u8; 1]) {
        Ok(0) => true,
        Ok(_) => false,
        Err(error) => !matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
        ),
    };
    let _ = stream.set_nonblocking(false);
    gone
}

/// The largest body a request may bring: the text put on the clipboard.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// One request a device sent.
struct Asked {
    /// `GET` or `POST`.
    method: String,
    /// Its path and query.
    target: String,
    body: Vec<u8>,
}

/// Reads one `GET` request and returns its target (path and query).
fn read_request(stream: &mut impl Read) -> Option<String> {
    read_asked(stream).filter(|asked| asked.method == "GET").map(|asked| asked.target)
}

/// Reads one request, `GET` or `POST`, with the body a `POST` brings.
fn read_asked(stream: &mut impl Read) -> Option<Asked> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        if buffer.len() > 64 * 1024 {
            return None;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.lines();
    let mut words = lines.next()?.split(' ');
    let method = words.next()?.to_owned();
    let target = words.next()?.to_owned();
    if method != "GET" && method != "POST" {
        return None;
    }
    let length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if length > MAX_BODY {
        return None;
    }
    let mut body = buffer.split_off(head_end);
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Some(Asked { method, target, body })
}

fn write_response(stream: &mut impl Write, kind: &str, body: &[u8]) {
    write_status(stream, "200 OK", kind, body);
}

fn write_status(stream: &mut impl Write, status: &str, kind: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: \
         close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

const XML: &str = "application/xml";

fn xml(inner: &str) -> (&'static str, Vec<u8>) {
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\">{inner}</root>"
    );
    (XML, text.into_bytes())
}

/// An error the way Sunshine reports one: in the root element.
/// `text` as it may stand between the tags of XML.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn failure(code: u16, message: &str) -> (&'static str, Vec<u8>) {
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"{code}\" \
         status_message=\"{message}\"><gamesession>0</gamesession></root>"
    );
    (XML, text.into_bytes())
}

fn unauthorized(path: &str) -> (&'static str, Vec<u8>) {
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"401\" query=\"{path}\" \
         status_message=\"The client is not authorized. Certificate verification failed.\"/>"
    );
    (XML, text.into_bytes())
}

const VIEW_OR_LAUNCH: u32 = permission::VIEW_STREAMS | permission::LAUNCH_APPS;

/// Whether the host is paired with the device that shows `certificate`.
fn knows(shared: &Shared, certificate: &[u8]) -> bool {
    lock(&shared.paired).iter().any(|known| known.certificate == certificate)
}

/// Answers one request. `client` is `None` over plain HTTP, and over HTTPS it
/// is the certificate the client presented, if any.
fn respond(
    shared: &Shared,
    target: &str,
    client: Option<Option<Vec<u8>>>,
    local: IpAddr,
    device: &Caller<'_>,
) -> (&'static str, Vec<u8>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query: HashMap<&str, &str> =
        query.split('&').filter_map(|pair| pair.split_once('=')).collect();
    let secure = client.is_some();
    let client = client.flatten();
    let authorized = client.as_ref().is_some_and(|certificate| knows(shared, certificate));

    if secure && !authorized {
        return unauthorized(path);
    }
    let permissions = shared.may(client.as_deref().unwrap_or_default());
    // Whether the device may do something that needs one of `needed`.
    let allowed = |needed: u32| permissions.is_none_or(|granted| granted & needed != 0);

    match path {
        "/serverinfo" => {
            let (running, idle) = {
                let mut playing = lock(&shared.playing);
                // A client that left without a word: the app keeps running.
                playing.end(false, |viewer| !viewer.session.alive());
                playing.sent_away.retain(SentAway::holds);
                let sent_away = playing
                    .sent_away
                    .iter()
                    .find(|away| client.as_ref().is_some_and(|device| *device == away.device));
                let idle = sent_away.is_some_and(|away| away.idle.is_some());
                (playing.app.filter(|_| sent_away.is_none()), idle)
            };
            // Apollo tells a paired device what it may do, and a device it
            // does not know that it may do nothing.
            let permission = match (authorized, permissions) {
                (true, Some(granted)) if shared.options.rights_by_device => {
                    format!("<Permission>{}</Permission>", rights::as_apollo_says(granted))
                }
                (true, Some(granted)) => format!("<Permission>{granted}</Permission>"),
                (false, Some(_)) => "<Permission>0</Permission>".to_owned(),
                (_, None) => String::new(),
            };
            let mut leto =
                if shared.options.takes_pin { "<LetoPairing>1</LetoPairing>" } else { "" }
                    .to_owned();
            if shared.options.clipboard.is_some()
                && (permissions.is_none() || shared.options.rights_by_device)
            {
                leto.push_str("<LetoClipboard>1</LetoClipboard>");
            }
            if shared.options.steered() {
                leto.push_str("<LetoBitrate>1</LetoBitrate>");
            }
            if shared.options.in_full_colour() {
                leto.push_str("<LetoFullColour>1</LetoFullColour>");
            }
            if idle {
                leto.push_str("<LetoIdle>1</LetoIdle>");
            }
            let card = authorized
                .then(|| shared.options.card.clone().or_else(|| own_card(local)))
                .flatten()
                .unwrap_or_else(|| "00:00:00:00:00:00".to_owned());
            xml(&format!(
                "<appversion>{}</appversion><hostname>{}</hostname>\
             <GfeVersion>3.23.0.74</GfeVersion><uniqueid>{}</uniqueid>\
             <HttpsPort>{}</HttpsPort><ExternalPort>{}</ExternalPort>\
             <MaxLumaPixelsHEVC>1869449984</MaxLumaPixelsHEVC><mac>{card}</mac>\
             <LocalIP>{local}</LocalIP><ServerCodecModeSupport>{}</ServerCodecModeSupport>\
             <PairStatus>{}</PairStatus><currentgame>{}</currentgame>\
             <state>{}</state>{permission}{leto}",
                stream::APP_VERSION,
                shared.options.name,
                shared.id,
                shared.https_port,
                shared.http_port,
                codec_mode_support(shared.encodes(), shared.encodes_in_hdr()),
                u8::from(authorized),
                running.unwrap_or(0),
                if running.is_some() { "SUNSHINE_SERVER_BUSY" } else { "SUNSHINE_SERVER_FREE" },
            ))
        }
        "/pair" => pair(shared, &query, secure, device),
        "/unpair" if shared.options.forgets_for_anyone => {
            lock(&shared.paired).clear();
            shared.keep_devices();
            xml("")
        }
        // Only the device that asks, and only once it has shown who it is:
        // anyone on the network can send this.
        "/unpair" => {
            if let Some(certificate) = client.filter(|_| authorized) {
                lock(&shared.paired).retain(|known| known.certificate != certificate);
                shared.keep_devices();
                log::info!("{device} asked to be unpaired from this PC, and is");
            } else if !secure {
                // A device ends this way a pairing it gives up, Moonlight
                // as well as Leto. Once the PIN was typed, it gives up for
                // one reason: that PIN is not the one it showed.
                let mut pairing = lock(&shared.pairing);
                if pairing.open && (1..4).contains(&pairing.step) {
                    *lock(&shared.outcome) =
                        Some(Outcome { number: pairing.number, paired: false });
                    *pairing = Pairing::default();
                    log::warn!(
                        "{device} gave its pairing up: the PIN typed on this PC is not the one \
                         it showed"
                    );
                }
            }
            xml("")
        }
        // Apollo answers a device that may not even list the apps with one
        // app of that name.
        "/applist" if secure && !allowed(permission::LIST_APPS | VIEW_OR_LAUNCH) => {
            xml("<App><IsHdrSupported>0</IsHdrSupported><AppTitle>Permission Denied</AppTitle>\
             <ID>114514</ID></App>")
        }
        "/applist" if secure => {
            // As Sunshine says it: what the PC encodes, whatever the app.
            // Moonlight asks for no HDR from an app that is not said to
            // have it.
            let in_hdr = shared.encodes_in_hdr() != Codecs::NONE;
            let apps: String = shared
                .apps_now()
                .iter()
                .map(|app| {
                    format!(
                        "<App><IsHdrSupported>{}</IsHdrSupported><AppTitle>{}</AppTitle>\
                         <ID>{}</ID></App>",
                        u8::from(app.hdr || in_hdr),
                        escaped(&app.title),
                        app.id
                    )
                })
                .collect();
            xml(&apps)
        }
        "/launch" | "/resume" if secure => {
            // A device that may only watch can join the app that is running.
            let running = lock(&shared.playing).app;
            let wanted = query.get("appid").and_then(|id| id.parse::<u32>().ok());
            let joins = path == "/resume" || (running.is_some() && running == wanted);
            let needed = if joins { VIEW_OR_LAUNCH } else { permission::LAUNCH_APPS };
            if !allowed(needed) {
                return failure(403, "Permission denied");
            }
            if shared.busy.load(Ordering::SeqCst) {
                // As a host still busy with a client it has not missed yet.
                return failure(503, "The host is busy");
            }
            launch(shared, path == "/resume", &query, local, client)
        }
        "/cancel" if secure && !allowed(permission::LAUNCH_APPS) => {
            failure(403, "Permission denied")
        }
        "/cancel" if secure => {
            // For everyone who watches it, as on Sunshine and Apollo.
            let closed = lock(&shared.playing).close();
            shared.closed(closed);
            xml("<cancel>1</cancel>")
        }
        "/appasset" if secure && !allowed(permission::LIST_APPS | VIEW_OR_LAUNCH) => {
            ("image/png", COVER_PNG.to_vec())
        }
        "/appasset" if secure => {
            let wanted = query.get("appid").and_then(|id| id.parse::<u32>().ok());
            let app = lock(&shared.apps).iter().find(|app| Some(app.id) == wanted).cloned();
            ("image/png", app.map_or_else(|| COVER_PNG.to_vec(), |app| app.cover))
        }
        _ => unauthorized(path),
    }
}

/// Starts an app, or goes back to the one that is running, and opens the
/// ports of a new stream. Answers as `nvhttp.cpp` does.
fn launch(
    shared: &Shared,
    resume: bool,
    query: &HashMap<&str, &str>,
    local: IpAddr,
    device: Option<Vec<u8>>,
) -> (&'static str, Vec<u8>) {
    let mut playing = lock(&shared.playing);
    let wanted = query.get("appid").and_then(|id| id.parse::<u32>().ok());
    // Another device may have started the same app since this one looked, or
    // it was told that none ran: it joins.
    let joins = resume || (playing.app.is_some() && playing.app == wanted);
    let app = match (joins, playing.app) {
        (true, Some(app)) => app,
        (true, None) => return failure(503, "No running app to resume"),
        (false, Some(_)) => return failure(400, "An app is already running on this host"),
        (false, None) => {
            // A device that launches without listing first gets what is
            // set up now too.
            let known = |apps: &[App]| apps.iter().any(|app| Some(app.id) == wanted);
            let listed_before = known(&lock(&shared.apps));
            let listed = listed_before || known(&shared.apps_now());
            match wanted.filter(|_| listed) {
                Some(app) => app,
                None => return failure(404, "Cannot find requested application"),
            }
        }
    };
    let starts = !joins;
    // Looked at again now that the stream is this request's to start: the
    // owner of the PC may have taken it away, or unpaired the device, since
    // it asked.
    let rights = shared.may(device.as_deref().unwrap_or_default()).unwrap_or(u32::MAX);
    if rights & if joins { VIEW_OR_LAUNCH } else { permission::LAUNCH_APPS } == 0 {
        return failure(403, "Permission denied");
    }
    let rights = Arc::new(AtomicU32::new(rights));

    // The key and the number every part of the stream is encrypted with.
    let key = query.get("rikey").and_then(|key| unhex(key)).and_then(|key| key.try_into().ok());
    let key_id = query.get("rikeyid").and_then(|id| id.parse::<i64>().ok());
    let (Some(key), Some(key_id)) = (key, key_id) else {
        return failure(400, "Missing a required launch parameter");
    };
    // Clients that can encrypt RTSP say so with `corever`.
    let encrypt_rtsp = shared.options.encrypt_rtsp
        && query.get("corever").and_then(|version| version.parse::<u32>().ok()) >= Some(1);
    if !encrypt_rtsp && shared.requires_encryption.load(Ordering::SeqCst) {
        log::warn!("a device that does not encrypt its streams was refused one");
        return failure(403, "Encryption is mandatory for this host but unsupported by the client");
    }
    let launch = stream::Launch {
        number: shared.streams.fetch_add(1, Ordering::SeqCst),
        key: AesKey(key),
        key_id: AesIv(key_id as u32),
        encrypt_rtsp,
        requires_encryption: Arc::clone(&shared.requires_encryption),
        encrypt_video: shared.options.encrypt_video,
        screen: Arc::clone(&shared.options.screen),
        sound: Arc::clone(&shared.options.sound),
        sound_on_pc: query.get("localAudioPlayMode") == Some(&"1"),
        controls: shared.options.controls.clone(),
        rights: Arc::clone(&rights),
        microphone: shared.options.microphone,
        camera: shared.cameras.clone(),
        encodes: shared.encodes(),
        encodes_in_hdr: shared.encodes_in_hdr(),
        steered: shared.options.steered(),
        full_colour: shared.options.in_full_colour() && query.get("letoFullColour") == Some(&"1"),
        losing: Arc::clone(&shared.losing),
        waits_for_goodbye: shared.options.waits_for_goodbye,
        blank: shared
            .blank
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
            .is_ok(),
    };

    playing.screen_asked = Some(ScreenAsked {
        mode: query.get("mode").map(|mode| (*mode).to_owned()),
        virtual_display: query.get("virtualDisplay") == Some(&"1"),
        scale_percent: query.get("scaleFactor").and_then(|scale| scale.parse().ok()),
    });
    // The same device asks again: its stream was lost, or it wants another.
    // Those of the others go on.
    let again = device.as_deref().unwrap_or_default();
    playing.end(false, |viewer| viewer.is(again) || !viewer.session.alive());
    playing.sent_away.retain(|away| away.device != again);
    let options = &shared.options;
    let ports = ports::Ports {
        rtsp: options.port_at(21),
        video: options.port_at(9),
        control: options.port_at(10),
        audio: options.port_at(11),
        // Where the microphone build of Apollo listens: a Leto beside this
        // host has the port above it.
        microphone: options.port_at(12),
    };
    // What the app runs on the PC starts before its stream, as on
    // Sunshine: Steam is on its way while the device connects.
    if let (true, Some(starter)) = (starts, &shared.options.starter)
        && let Err(error) = starter.start(app)
    {
        log::warn!("app {app} could not be started: {error}");
        return failure(503, "Failed to start the specified application");
    }
    let session =
        playing.ports_at(local, ports).and_then(|ports| stream::Session::start(launch, ports));
    let session = match session {
        Ok(session) => session,
        Err(error) => {
            if starts {
                shared.closed(Some(app));
            }
            return failure(503, &format!("Failed to start the stream: {error}"));
        }
    };
    let url = session.url(local);
    playing.app = Some(app);
    playing.viewers.push(Viewer { session, device, rights });
    log::info!("{} devices watch this PC", playing.viewers.len());
    if resume {
        xml(&format!("<sessionUrl0>{url}</sessionUrl0><resume>1</resume>"))
    } else {
        xml(&format!("<sessionUrl0>{url}</sessionUrl0><gamesession>1</gamesession>"))
    }
}

/// The codecs a host encodes, as `serverinfo` says them: bits of
/// `ServerCodecModeSupport`, with one more for each of those it encodes
/// `in_hdr`.
fn codec_mode_support(encodes: Codecs, in_hdr: Codecs) -> u32 {
    // H.264 as the stand-in has always said it.
    let mut bits = 0b11;
    if encodes.contains(Codec::H265) {
        bits |= 1 << 8;
    }
    if in_hdr.contains(Codec::H265) {
        bits |= 1 << 9;
    }
    if encodes.contains(Codec::Av1) {
        bits |= 1 << 16;
    }
    if in_hdr.contains(Codec::Av1) {
        bits |= 1 << 17;
    }
    bits
}

/// The answer to the first step of a pairing: the certificate of the host.
fn shown_certificate(shared: &Shared) -> (&'static str, Vec<u8>) {
    let plain = lock(&shared.identity).certificate_pem.replace("\r\n", "\n");
    xml(&format!("<paired>1</paired><plaincert>{}</plaincert>", hex(plain.as_bytes())))
}

/// The PIN to pair with, for a device that comes with the proof that it was
/// invited ([`Host::invite`]), or what to answer when the proof is no good.
/// Nothing for a device that brings none.
///
/// Leto's own host takes a proof made over the certificate of the device
/// too; the stand-in for an Apollo takes the one of Apollo's one-time PIN,
/// and answers a bad one as Apollo does, as if a wrong PIN had been typed.
fn by_invitation(
    shared: &Shared,
    query: &HashMap<&str, &str>,
    salt: &[u8],
    certificate: &[u8],
) -> Option<Result<Pin, (&'static str, Vec<u8>)>> {
    let by_leto = shared.options.takes_pin;
    let proof = query.get(if by_leto { "letoinvite" } else { "otpauth" })?;
    let mut given = lock(&shared.given);
    if given.as_ref().is_some_and(|given| given.until <= Instant::now()) {
        *given = None;
    }
    let proven = given.as_ref().is_some_and(|given| {
        let expected = if by_leto {
            leto_proof(&RustCryptoBackend, &given.secret, salt, certificate)
        } else {
            apollo_proof(&RustCryptoBackend, &given.pin.to_string(), salt, &given.secret)
        };
        // Told apart by their sums, so that the time it takes says nothing
        // of how close a guess came.
        expected.is_ok_and(|expected| sha256(expected.as_bytes()) == sha256(proof.as_bytes()))
    });
    if proven {
        // It works once.
        return given.take().map(|given| Ok(given.pin));
    }
    if by_leto {
        return Some(Err(failure(503, "This invitation is over.")));
    }
    let mut random = [0; 4];
    let pin = RustCryptoBackend.random_bytes(&mut random).map(|()| Pin::from_bytes(random));
    Some(pin.map_err(|_| failure(503, "OTP auth not available.")))
}

/// The five pairing steps, as `nvhttp.cpp` does them.
fn pair(
    shared: &Shared,
    query: &HashMap<&str, &str>,
    secure: bool,
    device: &Caller<'_>,
) -> (&'static str, Vec<u8>) {
    let crypto = RustCryptoBackend;
    let failed = || xml("<paired>0</paired>");

    // Step 5, over HTTPS: the client proves it can reach the host as a paired
    // device. `respond` already checked its certificate.
    if secure {
        return if query.get("phrase") == Some(&"pairchallenge") {
            xml("<paired>1</paired>")
        } else {
            failed()
        };
    }

    // Step 1: the client sends a salt and its certificate, then waits for the
    // PIN to be typed on the host.
    if query.get("phrase") == Some(&"getservercert") {
        let (Some(salt), Some(certificate)) = (
            query.get("salt").and_then(|hex| unhex(hex)),
            query.get("clientcert").and_then(|hex| unhex(hex)),
        ) else {
            return failed();
        };
        // A device that read the code this PC shows proves it, and nobody
        // is asked for its PIN.
        let invited = match by_invitation(shared, query, &salt, &certificate) {
            None => None,
            Some(Ok(pin)) => Some(pin),
            Some(Err(answer)) => {
                log::warn!("{device} tried to pair by a QR code that is not valid, or no longer");
                return answer;
            }
        };
        let Ok(certificate) = pem::parse(certificate) else { return failed() };
        let keeps = shared.options.keeps_attempts;
        let mine = shared.asked.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut pairing = lock(&shared.pairing);
            if keeps {
                if pairing.open && pairing.step != 0 {
                    *pairing = Pairing::default();
                    log::info!("{device} asked to pair in the middle of a pairing: both are over");
                    return failed();
                }
                // An attempt that never got its PIN stays, with its
                // certificate: this one goes on with it, as on Sunshine and
                // Apollo.
                if !pairing.open {
                    *pairing = Pairing {
                        open: true,
                        client_certificate: Some(certificate),
                        ..Pairing::default()
                    };
                }
            } else {
                // The device that asks now is the one the person holds:
                // whatever an earlier attempt left is over, and a PIN typed
                // before this one asked was not typed for it.
                *pairing = Pairing {
                    open: true,
                    client_certificate: Some(certificate),
                    ..Pairing::default()
                };
                *lock(&shared.typed_pin) = None;
            }
            if let Some(pin) = invited {
                pairing.waits = None;
                pairing.number = mine;
                pairing.said_name = said_name(query);
                pairing.address = device.address;
                pairing.begin(&salt, pin);
                log::info!("{device} pairs with this PC by the QR code it shows");
                return shown_certificate(shared);
            }
            // The PIN answers the last request that asked for it, as on
            // Sunshine and Apollo: an earlier one that still waits is over.
            pairing.waits = Some(mine);
            pairing.number = mine;
            pairing.said_name = said_name(query);
            pairing.address = device.address;
        }
        log::info!("{device} asks to pair with this PC, and waits for its PIN to be typed here");

        (device.waits)();
        let deadline = Instant::now() + shared.options.pin_patience;
        loop {
            if shared.stop.load(Ordering::SeqCst) {
                return failed();
            }
            {
                let mut pairing = lock(&shared.pairing);
                if pairing.waits != Some(mine) {
                    log::info!(
                        "{device} no longer waits for its PIN: it asked again, another device \
                         asked, or a step came out of order"
                    );
                    return failed();
                }
                if let Some((pin, name)) = lock(&shared.typed_pin).take() {
                    pairing.waits = None;
                    pairing.name = name;
                    pairing.begin(&salt, pin);
                    log::info!("the PIN typed on this PC goes to {device}");
                    break;
                }
                let gave_up = !keeps && (device.hung_up)();
                if gave_up || Instant::now() > deadline {
                    pairing.waits = None;
                    if !keeps {
                        *pairing = Pairing::default();
                    }
                    if gave_up {
                        log::info!("{device} gave up before its PIN was typed on this PC");
                    } else {
                        log::info!(
                            "nobody typed the PIN of {device} on this PC within {:?}",
                            shared.options.pin_patience
                        );
                    }
                    return failed();
                }
            }
            thread::sleep(Duration::from_millis(10));
        }

        return shown_certificate(shared);
    }

    let mut pairing = lock(&shared.pairing);
    let identity = lock(&shared.identity);

    // Without an attempt under way, the host does not know the client; a
    // step out of order ends the attempt.
    if !pairing.open {
        return failed();
    }
    let step = if query.contains_key("clientchallenge") {
        2
    } else if query.contains_key("serverchallengeresp") {
        3
    } else if query.contains_key("clientpairingsecret") {
        4
    } else {
        return failed();
    };
    if pairing.step + 1 != step {
        // A client of Leto starts every pairing with such a step, to end
        // what an earlier one may have left.
        log::info!(
            "{device} sent step {step} of a pairing that was at step {}: that pairing is over",
            pairing.step
        );
        *pairing = Pairing::default();
        return failed();
    }
    pairing.step = step;
    if step == 4 {
        pairing.open = false;
    }

    // Step 2: the client sends a random challenge, encrypted with the key
    // both sides derived from the PIN.
    if let Some(challenge) = query.get("clientchallenge").and_then(|hex| unhex(hex)) {
        let Ok(challenge) = crypto.decrypt_aes(&pairing.key, &challenge) else { return failed() };
        let Pairing { server_secret, server_challenge, .. } = &mut *pairing;
        let (Ok(()), Ok(()), Ok(signature)) = (
            crypto.random_bytes(server_secret),
            crypto.random_bytes(server_challenge),
            crypto.server_signature(&identity.certificate),
        ) else {
            return failed();
        };

        let mut proof = challenge;
        proof.extend(signature);
        proof.extend(pairing.server_secret);
        let mut plain = sha256(&proof).to_vec();
        plain.extend(pairing.server_challenge);

        let Ok(answer) = crypto.encrypt_aes(&pairing.key, &plain) else { return failed() };
        return xml(&format!(
            "<paired>1</paired><challengeresponse>{}</challengeresponse>",
            hex(&answer)
        ));
    }

    // Step 3: the client answers the host's challenge. The host reveals its
    // secret, signed with its private key.
    if let Some(answer) = query.get("serverchallengeresp").and_then(|hex| unhex(hex)) {
        let Ok(client_hash) = crypto.decrypt_aes(&pairing.key, &answer) else { return failed() };
        pairing.client_hash = client_hash;

        let Ok(signature) = crypto.sign_data(&identity.key, &pairing.server_secret) else {
            return failed();
        };
        let mut secret = pairing.server_secret.to_vec();
        secret.extend(signature);
        return xml(&format!("<pairingsecret>{}</pairingsecret><paired>1</paired>", hex(&secret)));
    }

    // Step 4: the client reveals its secret, signed. The host checks it
    // against the answer from step 3, which only works if the PINs matched.
    if let Some(secret) = query.get("clientpairingsecret").and_then(|hex| unhex(hex)) {
        let Some(certificate) = pairing.client_certificate.clone() else { return failed() };
        if secret.len() <= 16 {
            return failed();
        }
        let (client_secret, signature) = secret.split_at(16);

        let Ok(of_certificate) =
            crypto.client_signature(&ClientIdentifier::from_pem(certificate.clone()))
        else {
            return failed();
        };
        let mut proof = pairing.server_challenge.to_vec();
        proof.extend(of_certificate);
        proof.extend(client_secret);
        let pin_matched = pairing.client_hash.get(..32) == Some(&sha256(&proof)[..]);

        // The helper that checks a signature against a certificate calls that
        // certificate a "server identifier", whoever it belongs to.
        let signed = crypto
            .verify_signature(
                client_secret,
                signature,
                &ServerIdentifier::from_pem(certificate.clone()),
            )
            .unwrap_or(false);

        *lock(&shared.outcome) =
            Some(Outcome { number: pairing.number, paired: pin_matched && signed });
        if pin_matched && signed {
            let known = {
                let mut paired = lock(&shared.paired);
                let certificate = certificate.contents().to_vec();
                // The name typed with the PIN, or else what the device
                // calls itself. A device that pairs again keeps the name it
                // had, unless one was typed this time.
                let again = paired.iter_mut().find(|known| known.certificate == certificate);
                match again {
                    Some(known) if pairing.name.is_empty() => {
                        if known.name.is_empty() {
                            known.name.clone_from(&pairing.said_name);
                        }
                    }
                    Some(known) => known.name.clone_from(&pairing.name),
                    None => {
                        let name = if pairing.name.is_empty() {
                            pairing.said_name.clone()
                        } else {
                            pairing.name.clone()
                        };
                        let rights = if shared.options.rights_by_device {
                            rights::AT_FIRST
                        } else {
                            rights::EVERY_RIGHT
                        };
                        paired.push(Paired { certificate, name, rights });
                    }
                }
                paired.len()
            };
            shared.keep_devices();
            log::info!("{device} is paired with this PC, which now knows {known} devices");
            return xml("<paired>1</paired>");
        }
        if pin_matched {
            log::warn!("{device} is not paired: it did not sign with the key of its certificate");
        } else {
            log::warn!("{device} is not paired: the PIN typed on this PC is not the one it showed");
        }
        return failed();
    }

    failed()
}

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    // SHA-256 of bytes in memory has no way to fail. Should it, the zeros
    // match nothing a client sends.
    let _ = RustCryptoBackend.hash(HashAlgorithm::Sha256, data, &mut out);
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(name: &str) -> String {
        said_name(&HashMap::from([("devicename", name)]))
    }

    #[test]
    fn a_device_is_called_what_it_says_when_that_says_anything() {
        assert_eq!(said("armand-laptop"), "armand-laptop");
        assert_eq!(said("Pixel%209%20Pro"), "Pixel 9 Pro");
        assert_eq!(said("Salon+du+bas"), "Salon du bas");
        assert_eq!(said("T%C3%A9l%C3%A9"), "T\u{e9}l\u{e9}");
        // What every Moonlight says, and what a phone says.
        assert_eq!(said("roth"), "");
        assert_eq!(said("Localhost"), "");
        assert_eq!(said_name(&HashMap::new()), "");
    }

    #[test]
    fn a_name_a_device_gives_is_shown_as_plain_short_text() {
        assert_eq!(said("%20%20Bureau%0A%09"), "Bureau");
        assert_eq!(said(&"a".repeat(200)).len(), 40);
        // What is no escape stays as it is.
        assert_eq!(said("100%"), "100%");
        assert_eq!(said("%zz%4"), "%zz%4");
        assert_eq!(said("50%\u{e9}"), "50%\u{e9}");
    }

    #[test]
    fn apollo_is_given_the_proof_its_source_asks_for() {
        // SHA-256 of the PIN, the salt as the request writes it and the
        // passphrase, computed apart from Leto.
        let salt: [u8; 16] = std::array::from_fn(|at| at as u8);
        let proof = apollo_proof(&RustCryptoBackend, "0482", &salt, "open sesame");
        assert_eq!(
            proof.expect("a proof"),
            "69EE63F894B19B7876A4C662B795A89573BC14C60A69511CAAF534E1FA840794"
        );
    }

    #[test]
    fn a_device_is_known_by_its_certificate() {
        let (one, other) = (key_of(&[1, 2, 3]), key_of(&[1, 2, 4]));
        assert_eq!(one.len(), 16);
        assert!(
            one.bytes().all(|letter| letter.is_ascii_hexdigit() && !letter.is_ascii_uppercase())
        );
        assert_ne!(one, other);
        assert_eq!(one, key_of(&[1, 2, 3]));
    }
}
