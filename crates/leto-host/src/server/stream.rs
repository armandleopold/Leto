//! The streaming half of the stand-in host.
//!
//! What a Sunshine or Apollo host does once an app is launched: the RTSP
//! handshake on a TCP port, then three UDP services for control, video and
//! audio, on ports that all the streams share ([`ports`](super::ports)). The picture is a test card and the sound a short melody, both
//! encoded for real (H.264 and Opus), so a client decodes them exactly as it
//! would decode a game.
//!
//! The handshake follows `rtsp.cpp` of Sunshine and Apollo, read at Apollo
//! commit a40b179. The packets themselves are built by moonlight-common's own
//! payloaders and control host.

use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read},
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use leto_core::{
    engine::{BITRATES_KBPS, Codec, Codecs, SoundLayout},
    input::{GamepadButtons, GamepadKind, GamepadState, Input, Key, Modifiers, MouseButton},
};
use moonlight_common::{
    ServerVersion,
    crypto::rustcrypto::RustCryptoBackend,
    stream::{
        AesIv, AesKey,
        control::{
            ActiveGamepads, ControllerButtons, ControllerType, KeyAction, KeyModifiers,
            MouseButton as ProtocolMouseButton, MouseButtonAction,
        },
        proto::{
            Instant as ProtocolInstant,
            audio::payloader::{AudioPayloader, AudioPayloaderConfig},
            control::{
                packet::{ControlPacket, ControlPacketConfig, EnetChannel, TerminationReason},
                peer::{
                    ControlEncryptionMethod, ControlHost, ControlHostConfig, ControlHostEvent,
                    ControlPeerConfig, ControlPeerId, ControlPeerRole,
                },
            },
            crypto::CryptoBackend,
            runtime::{Receive, UdpStream},
            video::payloader::{VideoPayloader, VideoPayloaderConfig, VideoPayloaderFecConfig},
        },
        video::{Primary, ServerFrameType, SunshineHdrMetadata},
    },
};

use leto_media::SoundCoding;
use leto_system::priority::{self, Class};
use opus_decoder::OpusDecoder;

use super::{
    media::Hands,
    permission,
    ports::{Open, Sockets},
    source::{Asked, Controls, SOUND_PACKET, Screen, Sound, SoundAsked, Watching},
};
use crate::{camera::Cameras, rights::needed_for};

/// The version the stand-in host reports, the one of a current Sunshine.
pub(crate) const APP_VERSION: &str = "7.1.431.-1";

/// Encryption the host can do, as bits of `x-ss-general.encryptionSupported`.
const ENCRYPT_CONTROL: u32 = 0x01;
const ENCRYPT_VIDEO: u32 = 0x02;
const ENCRYPT_AUDIO: u32 = 0x04;
/// An extension: the microphone of the client, towards the host.
const ENCRYPT_MICROPHONE: u32 = 0x08;

/// The microphone extension, as the Apollo microphone fork and Foundation
/// Sunshine speak it: the client sends one Opus frame per packet, one
/// channel at 48 kHz, behind this header.
const MICROPHONE_HEADER: usize = 12;
const MICROPHONE_PACKET: u8 = 0x61;
const MICROPHONE_MAGIC: u32 = 0x1234_5678;
const MICROPHONE_RATE: u32 = 48_000;
/// The longest frame Opus allows, in samples.
const MICROPHONE_FRAME: usize = 5760;
/// How much of what the microphone sent is kept to listen to: ten seconds.
const HEARD_LIMIT: usize = MICROPHONE_RATE as usize * 10;

/// Size of the header in front of an encrypted RTSP message: type and length,
/// sequence number, authentication tag.
const RTSP_HEADER: usize = 4 + 4 + 16;
const RTSP_ENCRYPTED: u32 = 0x8000_0000;
/// Largest RTSP message accepted from a client.
const RTSP_LIMIT: usize = 64 * 1024;

/// What `/launch` or `/resume` asked for.
pub(crate) struct Launch {
    /// Which stream of the host it is, counted from its start.
    pub number: u64,
    pub key: AesKey,
    pub key_id: AesIv,
    /// Answer RTSP encrypted, as a host does for a client that sent `corever=1`.
    pub encrypt_rtsp: bool,
    /// Offer to encrypt the pictures.
    pub encrypt_video: bool,
    /// Refuse a stream that is not encrypted whole: its owner can change it
    /// at any time.
    pub requires_encryption: Arc<AtomicBool>,
    /// Where the pictures and the sound of the stream come from.
    pub screen: Arc<dyn Screen>,
    pub sound: Arc<dyn Sound>,
    /// The PC's own speakers are to keep playing.
    pub sound_on_pc: bool,
    /// What the keyboard and the mouse of the client are handed to. Without
    /// it they are only kept, for a test to read.
    pub controls: Option<Arc<dyn Controls>>,
    /// What the client may do, as bits of [`super::permission`]: its owner
    /// can change it while the stream plays.
    pub rights: Arc<AtomicU32>,
    /// Take the microphone of a client that offers it.
    pub microphone: bool,
    /// Where the camera of a client arrives, when the host takes one: the
    /// test card shows what it sees.
    pub camera: Option<Arc<Cameras>>,
    /// The codecs the host says it encodes.
    pub encodes: Codecs,
    /// Those of them it says it encodes in HDR.
    pub encodes_in_hdr: Codecs,
    /// The client may change the bit rate while the stream plays.
    pub steered: bool,
    /// The client asked for a colour for every pixel, and the host does it.
    pub full_colour: bool,
    /// How many of a hundred packets of pictures do not leave: none, but in
    /// a test.
    pub losing: Arc<AtomicU32>,
    /// Never give up on a client that went silent.
    pub waits_for_goodbye: bool,
    /// Bring no pictures: the rest of the stream is as ever.
    pub blank: bool,
}

/// The screen a client is told HDR pictures were made for: one with every
/// colour of BT.2020 and a white of 1000 candelas a square metre. The PC's
/// own is not asked, and how bright the brightest picture is stays unsaid,
/// as zeros. The colours are in fifty-thousandths, the darkest light in
/// ten-thousandths of a candela.
const HDR_SCREEN: SunshineHdrMetadata = SunshineHdrMetadata {
    display_primaries: [
        Primary { x: 35_400, y: 14_600 },
        Primary { x: 8_500, y: 39_850 },
        Primary { x: 6_550, y: 2_300 },
    ],
    white_point: Primary { x: 15_635, y: 16_450 },
    max_display_luminance: 1000,
    min_display_luminance: 1,
    max_content_light_level: 0,
    max_frame_average_light_level: 0,
    max_full_frame_luminance: 0,
};

/// How long a host that [waits for a goodbye](Launch::waits_for_goodbye)
/// goes on asking a silent client: longer than any test.
const FOR_EVER: Duration = Duration::from_secs(24 * 3600);

/// How long a client may leave the host without an answer, at least. ENet's
/// own five seconds are soon over on a network that is full, as while the
/// client sends a file. A Leto gives its PC as long, as Moonlight does.
const ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// How long a client that takes pictures has to open the control connection,
/// before a stream that ends early ends without telling it.
const CONNECTS_WITHIN: Duration = Duration::from_secs(5);

/// How long the host may take to say that a client left
/// ([`StreamReport::client_left`]) when the client went away without a word,
/// as one that crashed or lost its network does. A client that leaves says
/// so, and the host knows at once.
///
/// The host is told nothing: it gives up on a client that stopped answering.
/// It looks at that each time its wait for an answer runs out, and doubles
/// the wait each time. It gives up the first time it looks after thirty
/// seconds, the default of ENet in `rusty_enet` 0.4.1, or after
/// [`ANSWERS_WITHIN`] once it has asked six times. The first wait is as long as the host thinks an
/// answer takes. With a client on the same computer that makes ten to twenty
/// seconds. A host that was held up for a moment as it met its client thinks
/// answers are slow: held up for 150 milliseconds, it was seen to take 29
/// seconds, and by the rule above it can take up to a minute.
pub const CLIENT_MISSED_WITHIN: Duration = Duration::from_secs(65);

/// What a test can observe of a stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamReport {
    /// The client finished the handshake and opened the control connection.
    pub connected: bool,
    /// The client said that it leaves, or stopped answering for so long that
    /// the host gave up on it: see [`CLIENT_MISSED_WITHIN`].
    pub client_left: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_encrypted: bool,
    pub audio_encrypted: bool,
    pub control_encrypted: bool,
    pub frames_sent: u64,
    pub keyframes_sent: u64,
    /// Keyframes the client asked for after the first one.
    pub keyframes_requested: u64,
    pub audio_packets_sent: u64,
    /// The speakers the client asked the sound for, and how it is encoded.
    pub sound: SoundCoding,
    /// The client set up the microphone stream, encrypted: the host listens.
    pub microphone: bool,
    /// Packets of the client's microphone that arrived and decoded.
    pub microphone_packets: u64,
    /// The codec the client asked for. The pictures are H.264 whatever it
    /// is.
    pub codec: Codec,
    /// The client asked for HDR, and the host does it in that codec.
    pub hdr: bool,
    /// What the client asks the whole stream to keep to now, in kilobits
    /// per second: what it configured, until it steers the stream.
    pub bitrate_kbps: u32,
    /// How many times it asked for another rate while the stream played.
    pub bitrate_changes: u64,
    /// It asked for the packets of a picture to be spread out.
    pub spread: bool,
}

/// What the client settled in its `ANNOUNCE`.
#[derive(Debug, Clone, Copy)]
struct Negotiated {
    width: u32,
    height: u32,
    fps: u32,
    /// Size of the video payload of a packet, before the headers.
    packet_size: usize,
    /// What the client configured for all of the stream, and the share of
    /// the pictures.
    configured_kbps: u32,
    bitrate_kbps: u32,
    min_fec_packets: usize,
    encryption: u32,
    codec: Codec,
    csc_mode: u32,
    /// Ten bits for each number, for a client that shows HDR.
    hdr: bool,
    sound: SoundCoding,
}

/// A packet, and where it came from.
type Came = (SocketAddr, Vec<u8>);

pub(crate) struct Inner {
    launch: Launch,
    version: ServerVersion,
    sockets: Arc<Sockets>,
    /// What the client must send on the video and audio ports to be found.
    pub(super) ping: [u8; 16],
    /// Where the client was found, for its pictures and for its sound.
    pub(super) pictures_to: OnceLock<SocketAddr>,
    pub(super) sound_to: OnceLock<SocketAddr>,
    /// What the client must present when it opens the control connection.
    /// It tells its packets from those of the other streams.
    pub(super) connect_data: u32,
    /// What arrived for this stream on the control port, and from where.
    pub(super) control_arrives: SyncSender<Came>,
    control: Mutex<Option<Receiver<Came>>>,
    /// What arrived on the microphone's port.
    pub(super) microphone_arrives: SyncSender<Vec<u8>>,
    microphone: Mutex<Option<Receiver<Vec<u8>>>>,
    rtsp_sequence: AtomicU32,
    stop: AtomicBool,
    /// The host itself ends the stream: tell the client before leaving.
    terminate: AtomicBool,
    /// The host cannot go on as asked: the client is let go as if it had
    /// lost the stream, and asks again.
    starts_over: AtomicBool,
    wants_keyframe: AtomicBool,
    /// How late the next picture leaves, in milliseconds, when a test asked.
    picture_held: AtomicU64,
    /// What the client last asked of a stream that plays, in kilobits per
    /// second for all of it; 0 until it does.
    steered_kbps: AtomicU32,
    bitrate_changes: AtomicU64,
    /// Send the packets of a picture a few at a time.
    spread: AtomicBool,
    /// The pictures are in HDR now: what the client is told.
    in_hdr: AtomicBool,
    negotiated: Mutex<Option<Negotiated>>,
    media: Mutex<Vec<thread::JoinHandle<()>>>,
    connected: AtomicBool,
    client_left: AtomicBool,
    frames_sent: AtomicU64,
    keyframes_sent: AtomicU64,
    keyframes_requested: AtomicU64,
    audio_packets_sent: AtomicU64,
    /// The client asked for the microphone stream with a `SETUP`.
    microphone_asked: AtomicBool,
    microphone_packets: AtomicU64,
    /// What the client's microphone sent, decoded: one channel at 48 kHz.
    heard: Mutex<VecDeque<f32>>,
    /// Everything the client did with keyboard, mouse and gamepads, in order.
    inputs: Mutex<Vec<Input>>,
    /// When someone last touched the keyboard, the mouse or a gamepad of
    /// the client, or the PC played something for them. When the stream was
    /// asked for, before that.
    used: Mutex<Instant>,
    /// What of it the test card shows.
    hands: Mutex<Hands>,
}

/// Packets that wait for a stream to take them, at most.
const WAITING: usize = 1024;

/// One stream to one client, from `/launch` until either side leaves.
pub(crate) struct Session {
    inner: Arc<Inner>,
    /// The ports it shares with the others, which close after the last.
    ports: Arc<Open>,
}

impl Session {
    /// A new stream on `ports`, which others may be using.
    pub fn start(launch: Launch, ports: Arc<Open>) -> io::Result<Self> {
        let mut random = [0u8; 12];
        fill_random(&mut random)?;
        // Sixteen printable characters, as Sunshine sends them in a header.
        let ping = hex(&random[..8]);
        let mut ping_bytes = [0u8; 16];
        ping_bytes.copy_from_slice(ping.as_bytes());

        let (control_arrives, control) = mpsc::sync_channel(WAITING);
        let (microphone_arrives, microphone) = mpsc::sync_channel(WAITING);
        let inner = Arc::new(Inner {
            launch,
            version: APP_VERSION
                .parse()
                .map_err(|_| io::Error::other("the version the host reports is not one"))?,
            sockets: Arc::clone(&ports.sockets),
            ping: ping_bytes,
            pictures_to: OnceLock::new(),
            sound_to: OnceLock::new(),
            control_arrives,
            control: Mutex::new(Some(control)),
            microphone_arrives,
            microphone: Mutex::new(Some(microphone)),
            connect_data: u32::from_le_bytes([random[8], random[9], random[10], random[11]]) | 1,
            rtsp_sequence: AtomicU32::new(0),
            stop: AtomicBool::new(false),
            terminate: AtomicBool::new(false),
            starts_over: AtomicBool::new(false),
            wants_keyframe: AtomicBool::new(false),
            picture_held: AtomicU64::new(0),
            steered_kbps: AtomicU32::new(0),
            bitrate_changes: AtomicU64::new(0),
            spread: AtomicBool::new(false),
            in_hdr: AtomicBool::new(false),
            negotiated: Mutex::new(None),
            media: Mutex::new(Vec::new()),
            connected: AtomicBool::new(false),
            client_left: AtomicBool::new(false),
            frames_sent: AtomicU64::new(0),
            keyframes_sent: AtomicU64::new(0),
            keyframes_requested: AtomicU64::new(0),
            audio_packets_sent: AtomicU64::new(0),
            microphone_asked: AtomicBool::new(false),
            microphone_packets: AtomicU64::new(0),
            heard: Mutex::new(VecDeque::new()),
            inputs: Mutex::new(Vec::new()),
            used: Mutex::new(Instant::now()),
            hands: Mutex::new(Hands::default()),
        });

        ports.add(&inner);
        Ok(Self { inner, ports })
    }

    /// The address a client finishes the handshake on, as `/launch` reports it.
    pub fn url(&self, address: IpAddr) -> String {
        let scheme = if self.inner.launch.encrypt_rtsp { "rtspenc" } else { "rtsp" };
        format!("{scheme}://{}", SocketAddr::new(address, self.ports.rtsp()))
    }

    /// Whether a client is, or may still become, connected.
    pub fn alive(&self) -> bool {
        !self.inner.client_left.load(Ordering::SeqCst) && !self.inner.stop.load(Ordering::SeqCst)
    }

    pub fn report(&self) -> StreamReport {
        let inner = &self.inner;
        let negotiated = *lock(&inner.negotiated);
        let encryption = negotiated.map_or(0, |negotiated| negotiated.encryption);
        StreamReport {
            connected: inner.connected.load(Ordering::SeqCst),
            client_left: inner.client_left.load(Ordering::SeqCst),
            width: negotiated.map_or(0, |negotiated| negotiated.width),
            height: negotiated.map_or(0, |negotiated| negotiated.height),
            fps: negotiated.map_or(0, |negotiated| negotiated.fps),
            video_encrypted: encryption & ENCRYPT_VIDEO != 0,
            audio_encrypted: encryption & ENCRYPT_AUDIO != 0,
            control_encrypted: encryption & ENCRYPT_CONTROL != 0,
            frames_sent: inner.frames_sent.load(Ordering::SeqCst),
            keyframes_sent: inner.keyframes_sent.load(Ordering::SeqCst),
            keyframes_requested: inner.keyframes_requested.load(Ordering::SeqCst),
            audio_packets_sent: inner.audio_packets_sent.load(Ordering::SeqCst),
            sound: negotiated.map_or(SoundCoding::STEREO, |negotiated| negotiated.sound),
            microphone: inner.listens(encryption),
            microphone_packets: inner.microphone_packets.load(Ordering::SeqCst),
            codec: negotiated.map_or(Codec::H264, |negotiated| negotiated.codec),
            hdr: negotiated.is_some_and(|negotiated| inner.sends_hdr(&negotiated)),
            bitrate_kbps: match inner.steered_kbps.load(Ordering::SeqCst) {
                0 => negotiated.map_or(0, |negotiated| negotiated.configured_kbps),
                steered => steered,
            },
            bitrate_changes: inner.bitrate_changes.load(Ordering::SeqCst),
            spread: inner.spread.load(Ordering::SeqCst),
        }
    }

    /// Whether the client settled a stream that is not encrypted whole.
    pub fn in_clear(&self) -> bool {
        let negotiated = *lock(&self.inner.negotiated);
        negotiated.is_some_and(|negotiated| !encrypted_whole(&self.inner, negotiated.encryption))
    }

    /// The next picture leaves `late`, once: made at its time, and kept
    /// that long before it is sent.
    pub fn hold_a_picture(&self, late: Duration) {
        let late = u64::try_from(late.as_millis()).unwrap_or(u64::MAX);
        self.inner.picture_held.store(late, Ordering::SeqCst);
    }

    /// What the client's microphone sent lately, decoded: one channel at
    /// 48 kHz, the last ten seconds at most.
    pub fn heard(&self) -> Vec<f32> {
        lock(&self.inner.heard).iter().copied().collect()
    }

    /// How long nobody has touched the keyboard, the mouse or a gamepad of
    /// the client, with nothing for them to listen to either.
    pub fn unused_for(&self) -> Duration {
        lock(&self.inner.used).elapsed()
    }

    /// What the client did with keyboard, mouse and gamepads so far.
    pub fn inputs(&self) -> Vec<Input> {
        lock(&self.inner.inputs).clone()
    }

    /// Ends the stream. With `tell_client`, the host says goodbye first, as it
    /// does when the app closes or its owner stops the stream.
    pub fn stop(&mut self, tell_client: bool) {
        self.inner.terminate.store(tell_client, Ordering::SeqCst);
        self.inner.stop.store(true, Ordering::SeqCst);
        // None is started after this: see `start_media`.
        let media: Vec<_> = lock(&self.inner.media).drain(..).collect();
        for thread in media {
            let _ = thread.join();
        }
        self.ports.remove(&self.inner);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop(false);
    }
}

// ---------------------------------------------------------------------------
// RTSP
// ---------------------------------------------------------------------------

impl Inner {
    /// Whether `codec` was offered when the stream was asked for, and is no
    /// longer: its encoder failed.
    fn offers_no_more(&self, codec: Codec) -> bool {
        self.launch.encodes.contains(codec)
            && self.launch.screen.encodes().is_some_and(|now| !now.contains(codec))
    }

    /// Whether the client asked for HDR, in a codec the host does it in.
    fn sends_hdr(&self, negotiated: &Negotiated) -> bool {
        negotiated.hdr && self.launch.encodes_in_hdr.contains(negotiated.codec)
    }

    /// Ends a stream that has no pictures left in `codec`, so that the
    /// client asks again and is offered the codecs that are left.
    fn start_over(&self, codec: Codec) {
        log::warn!(
            "the stream in {} ends here, for the device to ask again in another codec",
            codec.name()
        );
        // The pictures may have failed before the client opened the control
        // connection, which is what tells it.
        let since = Instant::now();
        while !self.connected.load(Ordering::SeqCst)
            && !self.stop.load(Ordering::SeqCst)
            && since.elapsed() < CONNECTS_WITHIN
        {
            thread::sleep(Duration::from_millis(5));
        }
        self.starts_over.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Keeps the stream to `kbps` from now on, for all of it, and spreads
    /// out its pictures when `spread`: the client watches its network, and
    /// asks. Nothing on a host that said it does not do that.
    fn steer(&self, kbps: u32, spread: bool) {
        if !self.launch.steered {
            return;
        }
        let kbps = kbps.clamp(BITRATES_KBPS.0, BITRATES_KBPS.1);
        if self.steered_kbps.swap(kbps, Ordering::SeqCst) != kbps {
            self.bitrate_changes.fetch_add(1, Ordering::SeqCst);
            log::debug!("the device asks for {kbps} kbit/s");
        }
        self.spread.store(spread, Ordering::SeqCst);
    }

    /// Whether the host takes the microphone of this client, which settled
    /// on `encryption`. Like the Apollo microphone fork, it refuses one that
    /// would travel in clear.
    fn listens(&self, encryption: u32) -> bool {
        self.launch.microphone
            && self.microphone_asked.load(Ordering::SeqCst)
            && encryption & ENCRYPT_MICROPHONE != 0
    }

    /// Whether the microphone of this client is listened to now.
    pub(super) fn is_listening(&self) -> bool {
        let negotiated = *lock(&self.negotiated);
        negotiated.is_some_and(|negotiated| self.listens(negotiated.encryption))
    }
}

/// One RTSP message as it arrived.
pub(super) enum RtspMessage {
    Plain(String),
    /// Its header, and what the key of its stream opens.
    Sealed([u8; RTSP_HEADER], Vec<u8>),
}

/// One RTSP request, decrypted and split.
pub(super) struct RtspRequest {
    method: String,
    target: String,
    sequence: String,
    payload: String,
}

pub(super) fn read_rtsp(stream: &mut impl Read) -> Option<RtspMessage> {
    // An encrypted message starts with a bit no letter has.
    let mut start = [0u8; 4];
    stream.read_exact(&mut start).ok()?;
    let type_and_length = u32::from_be_bytes(start);
    if type_and_length & RTSP_ENCRYPTED != 0 {
        let mut header = [0u8; RTSP_HEADER];
        header[..4].copy_from_slice(&start);
        stream.read_exact(&mut header[4..]).ok()?;
        let length = (type_and_length & !RTSP_ENCRYPTED) as usize;
        if length > RTSP_LIMIT {
            return None;
        }
        let mut encrypted = vec![0u8; length];
        stream.read_exact(&mut encrypted).ok()?;
        return Some(RtspMessage::Sealed(header, encrypted));
    }

    let mut buffer = start.to_vec();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 || buffer.len() > RTSP_LIMIT {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let length = header_of(&head, "Content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0)
        .min(RTSP_LIMIT);
    while buffer.len() < head_end + length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    String::from_utf8(buffer).ok().map(RtspMessage::Plain)
}

/// The request in `message` when it is for this stream: its key opens it,
/// or neither is encrypted.
pub(super) fn open_rtsp(inner: &Inner, message: &RtspMessage) -> Option<RtspRequest> {
    let opened;
    let text = match message {
        RtspMessage::Plain(text) if !inner.launch.encrypt_rtsp => text,
        RtspMessage::Sealed(header, encrypted) if inner.launch.encrypt_rtsp => {
            let sequence = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
            let mut plain = vec![0u8; encrypted.len()];
            RustCryptoBackend
                .decrypt_aes_gcm(
                    &inner.launch.key,
                    &rtsp_iv(sequence, b'C'),
                    encrypted,
                    &header[8..24],
                    &mut plain,
                )
                .ok()?;
            opened = String::from_utf8(plain).ok()?;
            &opened
        }
        _ => return None,
    };

    let (head, payload) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let mut words = head.lines().next()?.split(' ');
    Some(RtspRequest {
        method: words.next()?.to_owned(),
        target: words.next()?.to_owned(),
        sequence: header_of(head, "CSeq")?.to_owned(),
        payload: payload.to_owned(),
    })
}

/// The value of header `name` in the head of an RTSP message.
fn header_of<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then_some(value.trim())
    })
}

/// The answer to one request: status line, extra headers, payload.
pub(super) struct RtspResponse {
    status: &'static str,
    sequence: String,
    headers: Vec<(&'static str, String)>,
    payload: String,
}

/// Whether nothing of a stream settled with `encryption` travels in clear.
fn encrypted_whole(inner: &Inner, encryption: u32) -> bool {
    const ALL: u32 = ENCRYPT_CONTROL | ENCRYPT_VIDEO | ENCRYPT_AUDIO;
    inner.launch.encrypt_rtsp && encryption & ALL == ALL
}

pub(super) fn answer_rtsp(inner: &Arc<Inner>, request: &RtspRequest) -> RtspResponse {
    let mut response = RtspResponse {
        status: "200 OK",
        sequence: request.sequence.clone(),
        headers: Vec::new(),
        payload: String::new(),
    };

    match request.method.as_str() {
        "OPTIONS" | "PLAY" => {}
        "DESCRIBE" => {
            let mut supported = ENCRYPT_CONTROL | ENCRYPT_AUDIO;
            if inner.launch.encrypt_video {
                supported |= ENCRYPT_VIDEO;
            }
            let mut requested = ENCRYPT_CONTROL;
            if inner.launch.requires_encryption.load(Ordering::SeqCst) {
                // Asked for too: a client that can then does it, whatever
                // its own settings say.
                supported |= ENCRYPT_VIDEO;
                requested |= ENCRYPT_VIDEO | ENCRYPT_AUDIO;
            }
            let mut microphone = String::new();
            if inner.launch.microphone {
                // The way the Apollo microphone fork says it takes one.
                supported |= ENCRYPT_MICROPHONE;
                requested |= ENCRYPT_MICROPHONE;
                let port =
                    inner.sockets.microphone.local_addr().map_or(0, |address| address.port());
                microphone = format!(
                    "m=audio {port} RTP/AVP 96\n\
                     a=rtpmap:96 opus/48000/1\n\
                     a=fmtp:96 minptime=10;useinbandfec=1\n"
                );
            }
            // The codecs beyond H.264, written as Sunshine writes them: H.265
            // as the start of a parameter set, on a line of its own.
            let mut codecs = String::new();
            if inner.launch.encodes.contains(Codec::H265) {
                codecs.push_str("sprop-parameter-sets=AAAAAU\n");
            }
            if inner.launch.encodes.contains(Codec::Av1) {
                codecs.push_str("a=rtpmap:98 AV1/90000\n");
            }
            // Stereo twice (normal and high quality), then the surround
            // layouts, in the order Sunshine writes them.
            let sound: String = SoundCoding::OFFERED
                .iter()
                .map(|coding| format!("a=fmtp:97 surround-params={}\n", coding.parameters()))
                .collect();
            response.payload = format!(
                "a=x-ss-general.featureFlags:0\n\
                 a=x-ss-general.encryptionSupported:{supported}\n\
                 a=x-ss-general.encryptionRequested:{requested}\n\
                 {codecs}\
                 {microphone}\
                 {sound}"
            );
        }
        "SETUP" => {
            // The target looks like `streamid=video/0/0`.
            let kind = request
                .target
                .split_once('=')
                .map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""));
            let (socket, extra) = match kind {
                "audio" => (&inner.sockets.audio, ("X-SS-Ping-Payload", ascii(&inner.ping))),
                "video" => (&inner.sockets.video, ("X-SS-Ping-Payload", ascii(&inner.ping))),
                "control" => {
                    (&inner.sockets.control, ("X-SS-Connect-Data", inner.connect_data.to_string()))
                }
                "mic" if inner.launch.microphone => {
                    inner.microphone_asked.store(true, Ordering::SeqCst);
                    (&inner.sockets.microphone, ("X-SS-Ping-Payload", ascii(&inner.ping)))
                }
                _ => {
                    response.status = "404 NOT FOUND";
                    return response;
                }
            };
            let port = socket.local_addr().map_or(0, |address| address.port());
            response.headers.push(("Session", "DEADBEEFCAFE;timeout = 90".to_owned()));
            response.headers.push(("Transport", format!("server_port={port}")));
            response.headers.push(extra);
        }
        "ANNOUNCE" => match parse_announce(&request.payload) {
            Some(negotiated)
                if inner.launch.requires_encryption.load(Ordering::SeqCst)
                    && !encrypted_whole(inner, negotiated.encryption) =>
            {
                log::warn!("a stream that is not encrypted whole was refused");
                response.status = "403 FORBIDDEN";
            }
            Some(negotiated) => start_media(inner, negotiated),
            None => response.status = "400 BAD REQUEST",
        },
        _ => response.status = "404 NOT FOUND",
    }
    response
}

/// Recovery packets added to those of each picture, for a hundred of them.
const RECOVERY_PERCENT: u32 = 20;

/// What the encoder is asked for when a device configured `kbps`. A device
/// that sends `x-ml-video.configuredBitrateKbps` means all of its stream,
/// and leaves it to the host to keep the pictures to their share of it. The
/// shares are those Sunshine and Apollo count (`rtsp.cpp`): the recovery
/// packets first, then the sound, which is 96 kbit/s for each channel to
/// them, 128 in high quality, and a fifth at most, then what wraps every packet, 500 kbit/s and
/// a tenth at most.
fn encoded_kbps(configured: u32, sound: SoundCoding) -> u32 {
    let pictures = u64::from(configured) * u64::from(100 - RECOVERY_PERCENT) / 100;
    // No more than what was configured, so it fits.
    let mut kbps = u32::try_from(pictures).unwrap_or(configured);
    let each = if sound.high { 128 } else { 96 };
    kbps -= (each * sound.layout.channels() as u32).min(kbps / 5);
    kbps -= 500.min(kbps / 10);
    // Next to nothing configured is still not nothing.
    kbps.max(1)
}

/// Reads the settings a client announces. Returns `None` when one the stream
/// cannot start without is missing.
fn parse_announce(payload: &str) -> Option<Negotiated> {
    let attributes: HashMap<&str, &str> = payload
        .lines()
        .filter_map(|line| line.trim().strip_prefix("a=")?.split_once(':'))
        .map(|(key, value)| (key, value.trim()))
        .collect();
    let number = |key: &str| attributes.get(key).and_then(|value| value.parse::<u32>().ok());
    let rate = |key: &str| number(key).filter(|kbps| *kbps > 0);

    // Any other number of speakers gets the two every device has.
    let layout = number("x-nv-audio.surround.numChannels")
        .and_then(|channels| SoundLayout::of_channels(channels as usize))
        .unwrap_or_default();
    let sound = SoundCoding {
        layout,
        high: layout != SoundLayout::Stereo
            && number("x-nv-audio.surround.AudioQuality") == Some(1),
    };

    // What a device configured is shared out here. The other number is what
    // it worked out for the pictures alone, and none is no number.
    let configured = rate("x-ml-video.configuredBitrateKbps");
    let bitrate_kbps = configured
        .map(|kbps| encoded_kbps(kbps, sound))
        .or_else(|| rate("x-nv-vqos[0].bw.maximumBitrateKbps"))
        .unwrap_or(10_000);
    Some(Negotiated {
        width: number("x-nv-video[0].clientViewportWd")?,
        height: number("x-nv-video[0].clientViewportHt")?,
        fps: number("x-nv-video[0].maxFPS")?.clamp(1, 240),
        packet_size: number("x-nv-video[0].packetSize")? as usize,
        configured_kbps: configured.unwrap_or(bitrate_kbps),
        bitrate_kbps,
        min_fec_packets: number("x-nv-vqos[0].fec.minRequiredFecPackets").unwrap_or(2) as usize,
        encryption: number("x-ss-general.encryptionEnabled").unwrap_or(0),
        // Written for H.265 and AV1 only.
        codec: match number("x-nv-vqos[0].bitStreamFormat") {
            Some(1) => Codec::H265,
            Some(2) => Codec::Av1,
            _ => Codec::H264,
        },
        csc_mode: number("x-nv-video[0].encoderCscMode").unwrap_or(0),
        hdr: number("x-nv-video[0].dynamicRangeMode") == Some(1),
        sound,
    })
}

/// `response` as it goes back to the client of this stream.
pub(super) fn sealed_rtsp(inner: &Inner, response: &RtspResponse) -> Option<Vec<u8>> {
    let mut message = format!("RTSP/1.0 {}\r\nCSeq: {}\r\n", response.status, response.sequence);
    for (name, value) in &response.headers {
        message.push_str(&format!("{name}: {value}\r\n"));
    }
    message.push_str("\r\n");
    message.push_str(&response.payload);

    if inner.launch.encrypt_rtsp {
        let sequence = inner.rtsp_sequence.fetch_add(1, Ordering::SeqCst);
        let mut encrypted = vec![0u8; message.len()];
        let mut tag = [0u8; 16];
        if RustCryptoBackend
            .encrypt_aes_gcm(
                &inner.launch.key,
                &rtsp_iv(sequence, b'H'),
                message.as_bytes(),
                &mut encrypted,
                &mut tag,
            )
            .is_err()
        {
            return None;
        }
        let mut framed = Vec::with_capacity(RTSP_HEADER + encrypted.len());
        framed.extend_from_slice(&(message.len() as u32 | RTSP_ENCRYPTED).to_be_bytes());
        framed.extend_from_slice(&sequence.to_be_bytes());
        framed.extend_from_slice(&tag);
        framed.extend_from_slice(&encrypted);
        Some(framed)
    } else {
        Some(message.into_bytes())
    }
}

/// The nonce of an RTSP message: its sequence number, and who wrote it
/// (`C` for the client, `H` for the host).
fn rtsp_iv(sequence: u32, origin: u8) -> [u8; 12] {
    let mut iv = [0u8; 12];
    iv[..4].copy_from_slice(&sequence.to_le_bytes());
    iv[10] = origin;
    iv[11] = b'R';
    iv
}

// ---------------------------------------------------------------------------
// Control, video, audio
// ---------------------------------------------------------------------------

/// Starts the services once the client has announced its settings.
fn start_media(inner: &Arc<Inner>, negotiated: Negotiated) {
    // A stream that ends takes this after it set `stop`.
    let mut media = lock(&inner.media);
    if inner.stop.load(Ordering::SeqCst) {
        return;
    }
    {
        let mut slot = lock(&inner.negotiated);
        if slot.is_some() {
            return;
        }
        *slot = Some(negotiated);
    }
    for service in [serve_control, serve_video, serve_audio, serve_microphone] {
        let inner = Arc::clone(inner);
        media.push(thread::spawn(move || service(&inner, negotiated)));
    }
}

/// The rights that are about what a client does by hand.
const INPUTS: u32 = permission::KEYBOARD | permission::MOUSE | permission::GAMEPAD;

/// The control connection: where the client asks for keyframes and sends
/// input, and where the host says the stream is over.
fn serve_control(inner: &Inner, negotiated: Negotiated) {
    // However this ends, a key the client held does not stay down.
    let _let_go = LetGo(&inner.launch);
    let Some(arrives) = lock(&inner.control).take() else { return };
    let clock = Instant::now();
    let now = || ProtocolInstant::from_std(clock);
    let encrypted = negotiated.encryption & ENCRYPT_CONTROL != 0;
    let (Ok(mut host), Some(packets)) = (
        ControlHost::new(
            now(),
            ControlHostConfig { peer_count: 1, peer_channel_count: EnetChannel::CHANNEL_COUNT },
            Arc::new(RustCryptoBackend),
        ),
        ControlPacketConfig::new(inner.version, encrypted),
    ) else {
        return;
    };
    let socket = &inner.sockets.control;
    let mut peer: Option<ControlPeerId> = None;
    let mut marked = None;
    // Once the host has said goodbye, how long it still waits for the
    // goodbye to arrive.
    let mut leaving: Option<Instant> = None;
    // A client takes the pictures for ordinary ones until it is told.
    let mut told_hdr = false;
    let mut rights = inner.launch.rights.load(Ordering::SeqCst);

    loop {
        let before = std::mem::replace(&mut rights, inner.launch.rights.load(Ordering::SeqCst));
        if before & !rights & INPUTS != 0
            && let Some(controls) = &inner.launch.controls
        {
            // A key it held does not stay down once it may not use it. A
            // gamepad it may still use is plugged again as it moves.
            controls.let_go(inner.launch.number);
        }
        if let Ok((source, packet)) = arrives.recv_timeout(Duration::from_millis(5)) {
            let _ = host.handle_receive(now(), Receive { source, data: &packet });
            if marked.is_none() {
                marked = Some(priority::mark(socket, source.ip(), Class::Input));
            }
        }
        let _ = host.handle_timeout(now());

        while let Some(event) = host.poll_event() {
            match event {
                ControlHostEvent::Connected { id, sunshine_connect_data } => {
                    // A client that does not know this session's secret is
                    // not the one that launched it.
                    if sunshine_connect_data != Some(inner.connect_data) {
                        let _ = host.disconnect_now(id, 0);
                        continue;
                    }
                    let config = ControlPeerConfig {
                        role: ControlPeerRole::Server,
                        encryption: encrypted
                            .then_some((ControlEncryptionMethod::Sunshine, inner.launch.key)),
                        packets: packets.clone(),
                    };
                    if host.configure_peer(id, config).is_ok() {
                        if inner.launch.waits_for_goodbye {
                            host.set_peer_timeout(id, FOR_EVER, FOR_EVER, FOR_EVER);
                        } else {
                            // The limit and the maximum stay ENet's.
                            let usual = Duration::ZERO;
                            host.set_peer_timeout(id, usual, ANSWERS_WITHIN, usual);
                        }
                        peer = Some(id);
                        inner.connected.store(true, Ordering::SeqCst);
                    }
                }
                ControlHostEvent::Receive { packet, .. } => {
                    if matches!(
                        packet,
                        ControlPacket::RequestIdr | ControlPacket::InvalidateReferenceFrames { .. }
                    ) {
                        inner.wants_keyframe.store(true, Ordering::SeqCst);
                        inner.keyframes_requested.fetch_add(1, Ordering::SeqCst);
                    } else if let ControlPacket::LetoPace { kbps, spread } = packet {
                        inner.steer(kbps, spread);
                    } else if let Some(input) = understood(&packet) {
                        // Someone is there, whatever the device may do.
                        if by_hand(&input) {
                            *lock(&inner.used) = Instant::now();
                        }
                        if rights & needed_for(&input) == 0 {
                            continue;
                        }
                        lock(&inner.hands).follow(input, negotiated.width, negotiated.height);
                        match &inner.launch.controls {
                            Some(controls) => controls.take(inner.launch.number, input),
                            // A list that grows for as long as the stream
                            // lasts: for the streams of a test only.
                            None => lock(&inner.inputs).push(input),
                        }
                    }
                }
                ControlHostEvent::Disconnected { id } => {
                    if peer == Some(id) {
                        inner.client_left.store(true, Ordering::SeqCst);
                        inner.stop.store(true, Ordering::SeqCst);
                    }
                }
            }
        }

        let in_hdr = inner.in_hdr.load(Ordering::SeqCst);
        if let Some(id) = peer
            && in_hdr != told_hdr
        {
            let packet = ControlPacket::HdrMode { enabled: in_hdr, sunshine: Some(HDR_SCREEN) };
            let (channel, kind) = packet.channel(inner.version);
            match host.send(id, channel, kind, packet) {
                Ok(()) => log::info!(
                    "the pictures are {}",
                    if in_hdr { "in HDR" } else { "no longer in HDR" }
                ),
                Err(error) => log::warn!("the device was not told about HDR: {error}"),
            }
            told_hdr = in_hdr;
        }

        if inner.stop.load(Ordering::SeqCst) && leaving.is_none() {
            if let (true, Some(id)) = (inner.terminate.load(Ordering::SeqCst), peer) {
                let packet =
                    ControlPacket::ServerTermination { reason: TerminationReason::GRACEFUL };
                let (channel, kind) = packet.channel(inner.version);
                let _ = host.send(id, channel, kind, packet);
                let _ = host.disconnect(id, 0);
            } else if let (true, Some(id)) = (inner.starts_over.load(Ordering::SeqCst), peer) {
                // Without a goodbye: that would say the app closed.
                let _ = host.disconnect(id, 0);
            }
            leaving = Some(Instant::now());
        }

        while let Some(transmit) = host.poll_transmit() {
            let _ = socket.send_to(&transmit.data, transmit.destination);
        }

        if leaving.is_some_and(|since| since.elapsed() > Duration::from_millis(150)) {
            break;
        }
    }
}

/// Lets go of what a client held, when its stream ends.
struct LetGo<'a>(&'a Launch);

impl Drop for LetGo<'_> {
    fn drop(&mut self) {
        if let Some(controls) = &self.0.controls {
            controls.let_go(self.0.number);
        }
    }
}

/// How far a stick or a trigger goes before a hand is on it: one that is let
/// go rarely rests at zero, and a worn one moves by itself.
const HAND_MOVES: f32 = 0.25;

/// Whether `input` says that someone is there. A gamepad that is plugged in,
/// or that trembles at rest, says nothing.
fn by_hand(input: &Input) -> bool {
    match input {
        Input::Key { .. }
        | Input::MouseMove { .. }
        | Input::MousePosition { .. }
        | Input::MouseButton { .. }
        | Input::Scroll { .. } => true,
        Input::Gamepad { state, .. } => {
            let [left_x, left_y] = state.left_stick;
            let [right_x, right_y] = state.right_stick;
            state.buttons != GamepadButtons::NONE
                || [left_x, left_y, right_x, right_y, state.left_trigger, state.right_trigger]
                    .iter()
                    .any(|moved| moved.abs() > HAND_MOVES)
        }
        Input::GamepadArrived { .. } | Input::GamepadLeft { .. } => false,
    }
}

/// What a packet of the client says about its keyboard, mouse or gamepads.
fn understood(packet: &ControlPacket) -> Option<Input> {
    Some(match *packet {
        ControlPacket::Keyboard { action, key_code, modifiers, .. } => Input::Key {
            key: Key(key_code.0 as u16),
            down: action == KeyAction::Down,
            modifiers: Modifiers {
                shift: modifiers.contains(KeyModifiers::SHIFT),
                ctrl: modifiers.contains(KeyModifiers::CTRL),
                alt: modifiers.contains(KeyModifiers::ALT),
                meta: modifiers.contains(KeyModifiers::META),
            },
        },
        ControlPacket::MouseMoveRelative { delta_x, delta_y } => {
            Input::MouseMove { dx: delta_x, dy: delta_y }
        }
        ControlPacket::MouseMoveAbsolute { x, y, reference_width, reference_height, .. } => {
            Input::MousePosition { x, y, width: reference_width, height: reference_height }
        }
        ControlPacket::MouseButton { action, button } => Input::MouseButton {
            button: match button {
                ProtocolMouseButton::Left => MouseButton::Left,
                ProtocolMouseButton::Middle => MouseButton::Middle,
                ProtocolMouseButton::Right => MouseButton::Right,
                ProtocolMouseButton::X1 => MouseButton::Back,
                ProtocolMouseButton::X2 => MouseButton::Forward,
            },
            down: action == MouseButtonAction::Press,
        },
        ControlPacket::MouseScroll { scroll_amount_1, .. } => {
            Input::Scroll { horizontal: 0, vertical: scroll_amount_1 }
        }
        ControlPacket::MouseHorizontalScroll { scroll_amount } => {
            Input::Scroll { horizontal: scroll_amount, vertical: 0 }
        }
        ControlPacket::ControllerArrival { controller_number, ty, .. } => Input::GamepadArrived {
            number: controller_number,
            kind: match ty {
                ControllerType::Xbox => GamepadKind::Xbox,
                ControllerType::PlayStation => GamepadKind::PlayStation,
                ControllerType::Nintendo => GamepadKind::Nintendo,
                ControllerType::Unknown | ControllerType::Steam => GamepadKind::Unknown,
            },
        },
        ControlPacket::ControllerState {
            controller_number,
            active_gamepad_mask,
            button_flags,
            button_flags_2,
            left_trigger,
            right_trigger,
            left_stick_x,
            left_stick_y,
            right_stick_x,
            right_stick_y,
            ..
        } => {
            let number = u8::try_from(controller_number).ok()?;
            // A gamepad that is no longer among the active ones was unplugged.
            if !active_gamepad_mask.contains(ActiveGamepads::from_id(number)?) {
                return Some(Input::GamepadLeft { number });
            }
            let held = ControllerButtons::from_bits_truncate(
                u32::from(button_flags as u16) | u32::from(button_flags_2 as u16) << 16,
            );
            let mut buttons = GamepadButtons::NONE;
            for (theirs, ours) in [
                (ControllerButtons::A, GamepadButtons::A),
                (ControllerButtons::B, GamepadButtons::B),
                (ControllerButtons::X, GamepadButtons::X),
                (ControllerButtons::Y, GamepadButtons::Y),
                (ControllerButtons::UP, GamepadButtons::UP),
                (ControllerButtons::DOWN, GamepadButtons::DOWN),
                (ControllerButtons::LEFT, GamepadButtons::LEFT),
                (ControllerButtons::RIGHT, GamepadButtons::RIGHT),
                (ControllerButtons::LB, GamepadButtons::LEFT_SHOULDER),
                (ControllerButtons::RB, GamepadButtons::RIGHT_SHOULDER),
                (ControllerButtons::PLAY, GamepadButtons::START),
                (ControllerButtons::BACK, GamepadButtons::BACK),
                (ControllerButtons::LS_CLK, GamepadButtons::LEFT_STICK),
                (ControllerButtons::RS_CLK, GamepadButtons::RIGHT_STICK),
                (ControllerButtons::SPECIAL, GamepadButtons::GUIDE),
            ] {
                buttons.set(ours, held.contains(theirs));
            }
            let stick = |value: i16| f32::from(value) / f32::from(i16::MAX);
            Input::Gamepad {
                number,
                state: GamepadState {
                    buttons,
                    left_trigger: f32::from(left_trigger) / 255.0,
                    right_trigger: f32::from(right_trigger) / 255.0,
                    left_stick: [stick(left_stick_x), stick(left_stick_y)],
                    right_stick: [stick(right_stick_x), stick(right_stick_y)],
                },
            }
        }
        _ => return None,
    })
}

/// Waits until the client was `found`, and returns its address.
fn wait_for_client(inner: &Inner, found: &OnceLock<SocketAddr>) -> Option<SocketAddr> {
    while !inner.stop.load(Ordering::SeqCst) {
        if let Some(client) = found.get() {
            return Some(*client);
        }
        thread::sleep(Duration::from_millis(2));
    }
    None
}

fn serve_video(inner: &Inner, negotiated: Negotiated) {
    let socket = &inner.sockets.video;
    let Some(client) = wait_for_client(inner, &inner.pictures_to) else { return };
    let _marked = priority::mark(socket, client.ip(), Class::Picture);

    let encrypted = negotiated.encryption & ENCRYPT_VIDEO != 0;
    let mut payloader = VideoPayloader::new(
        VideoPayloaderConfig {
            server_version: inner.version,
            // The client announces the payload size. The packet adds the RTP
            // header and, when encrypted, the encryption header.
            packet_size: negotiated.packet_size + 16 + if encrypted { 32 } else { 0 },
            max_data_shards_per_block: 90,
            fec: Some(VideoPayloaderFecConfig {
                min_required_fec_packets: negotiated.min_fec_packets,
                fec_percentage: RECOVERY_PERCENT as usize,
            }),
            encryption: encrypted.then_some((inner.launch.key, inner.launch.key_id)),
        },
        Arc::new(RustCryptoBackend),
    );
    let asked = Asked {
        width: negotiated.width,
        height: negotiated.height,
        fps: negotiated.fps,
        bitrate_kbps: negotiated.bitrate_kbps,
        codec: negotiated.codec,
        csc_mode: negotiated.csc_mode,
        full_colour: inner.launch.full_colour,
        hdr: inner.sends_hdr(&negotiated),
    };
    let Some(mut pictures) = inner.launch.screen.open(asked) else {
        log::warn!("no pictures for this stream: nothing to show as {asked:?}");
        if inner.offers_no_more(asked.codec) {
            inner.start_over(asked.codec);
        }
        return;
    };

    let started = Instant::now();
    let mut kbps = negotiated.bitrate_kbps;
    let mut packets = Vec::new();
    let mut thinner = Thinner::default();
    while !inner.stop.load(Ordering::SeqCst) {
        let steered = inner.steered_kbps.load(Ordering::SeqCst);
        if steered > 0 && encoded_kbps(steered, negotiated.sound) != kbps {
            kbps = encoded_kbps(steered, negotiated.sound);
            pictures.set_bitrate(kbps);
        }
        let keyframe = inner.wants_keyframe.swap(false, Ordering::SeqCst);
        let hands = *lock(&inner.hands);
        let seen = inner.launch.camera.as_ref().and_then(|cameras| cameras.seen());
        let watching = Watching { hands, camera: seen.as_deref() };
        let Some(picture) = pictures.next(keyframe, watching) else {
            if keyframe {
                // Still owed: the source had no picture this time.
                inner.wants_keyframe.store(true, Ordering::SeqCst);
            }
            if inner.offers_no_more(asked.codec) {
                inner.start_over(asked.codec);
                return;
            }
            continue;
        };
        if inner.launch.blank {
            continue;
        }
        inner.in_hdr.store(picture.hdr, Ordering::SeqCst);
        let kind = if picture.keyframe { ServerFrameType::Idr } else { ServerFrameType::PFrame };
        // Video time counts in ninetieths of a millisecond.
        let timestamp = (started.elapsed().as_micros() * 9 / 100) as u32;
        // Made as it was due, and late all the same when a test asks: a
        // keyframe asked for in the meantime is the next picture.
        let late = inner.picture_held.swap(0, Ordering::SeqCst);
        if late > 0 {
            thread::sleep(Duration::from_millis(late));
        }
        if let Err(error) = payloader.push_frame(timestamp, picture.took, kind, picture.data) {
            // The next pictures are made from this one, which the client
            // never gets: they are worth nothing before a whole one.
            log::warn!("a picture was not sent: {error}");
            inner.wants_keyframe.store(true, Ordering::SeqCst);
        } else {
            if inner.spread.load(Ordering::SeqCst) {
                packets.clear();
                while let Some(packet) = payloader.poll_packet() {
                    if thinner.keeps(&inner.launch.losing) {
                        packets.push(packet);
                    }
                }
                let size = packets.iter().map(|packet| packet.len()).sum();
                let over = spread_over(size, kbps, negotiated.fps);
                send_spread(socket, &packets, client, over);
            } else {
                while let Some(packet) = payloader.poll_packet() {
                    if thinner.keeps(&inner.launch.losing) {
                        send(socket, &packet, client);
                    }
                }
            }
            inner.frames_sent.fetch_add(1, Ordering::SeqCst);
            if picture.keyframe {
                inner.keyframes_sent.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

/// Loses the packets a test wants lost, evenly.
#[derive(Default)]
struct Thinner(u32);

impl Thinner {
    fn keeps(&mut self, losing: &AtomicU32) -> bool {
        self.0 += losing.load(Ordering::Relaxed);
        let lost = self.0 >= 100;
        self.0 %= 100;
        !lost
    }
}

/// Packets of a picture that leave together when it is spread out: about
/// what a Wi-Fi card sends in one go.
const TOGETHER: usize = 12;

/// How long a picture of `size` bytes takes to leave when it is spread out.
/// Sent at once, it fills the queue of the access point or of the mobile
/// network, where the sound and the input wait behind it, and what does not
/// fit is lost. At four times the rate of the stream an ordinary picture is
/// gone in a quarter of its time. A whole one, many times larger, takes
/// three quarters of it at most, so that the next is not kept waiting.
fn spread_over(size: usize, kbps: u32, fps: u32) -> Duration {
    let lasts = Duration::from_secs(1) / fps.max(1);
    // Bits by kilobits a second make milliseconds.
    let at_rate = size as f64 * 8.0 / (f64::from(kbps.max(1)) * 4.0);
    Duration::from_secs_f64(at_rate / 1000.0).min(lasts * 3 / 4)
}

/// Sends the packets of one picture a few at a time, the last ones `over`
/// after the first.
fn send_spread(
    socket: &UdpSocket,
    packets: &[impl AsRef<[u8]>],
    client: SocketAddr,
    over: Duration,
) {
    let started = Instant::now();
    let groups = packets.len().div_ceil(TOGETHER).max(1) as u32;
    for (number, group) in packets.chunks(TOGETHER).enumerate() {
        let due = over * number as u32 / groups;
        // The system does not wait for less than about a millisecond:
        // what is due sooner than that goes now.
        if let Some(wait) = due.checked_sub(started.elapsed())
            && wait >= Duration::from_millis(1)
        {
            thread::sleep(wait);
        }
        for packet in group {
            send(socket, packet.as_ref(), client);
        }
    }
}

/// The quietest sound that counts as one, of 1: about -54 dB. Under it is
/// the noise of a sound card that plays nothing.
const QUIET: f32 = 0.002;
/// How long a sound goes on before someone may be listening to it. The chime
/// of a message is shorter, and would keep a stream for ever.
const LISTENED_FROM: Duration = Duration::from_secs(3);
/// The longest silence inside one sound, as between two sentences.
const BREATH: Duration = Duration::from_secs(2);

/// Tells a film or music from the noises a PC makes by itself.
#[derive(Default)]
struct Listening {
    /// When the sound that plays began, and when it was last loud enough.
    plays: Option<(Instant, Instant)>,
}

impl Listening {
    /// The packet of `now` gets as loud as `loudest`. Says whether it is part
    /// of something one may listen to.
    fn goes_on(&mut self, loudest: f32, now: Instant) -> bool {
        if loudest <= QUIET {
            return false;
        }
        let began = match self.plays {
            Some((began, last)) if now.saturating_duration_since(last) <= BREATH => began,
            _ => now,
        };
        self.plays = Some((began, now));
        now.saturating_duration_since(began) >= LISTENED_FROM
    }
}

fn serve_audio(inner: &Inner, negotiated: Negotiated) {
    let socket = &inner.sockets.audio;
    let Some(client) = wait_for_client(inner, &inner.sound_to) else { return };
    let _marked = priority::mark(socket, client.ip(), Class::Sound);

    let Some(mut sound) = inner
        .launch
        .sound
        .open(SoundAsked { coding: negotiated.sound, on_pc: inner.launch.sound_on_pc })
    else {
        log::warn!("no sound for this stream");
        return;
    };
    let encrypted = negotiated.encryption & ENCRYPT_AUDIO != 0;
    let packet_bytes = negotiated.sound.packet_bytes();
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            // A real host always adds recovery packets, encrypted or not.
            fec: true,
            frame_len: packet_bytes,
            encryption: encrypted.then_some((inner.launch.key, inner.launch.key_id)),
        },
        Arc::new(RustCryptoBackend),
    );

    let mut number: u32 = 0;
    let mut tune = Listening::default();
    while !inner.stop.load(Ordering::SeqCst) {
        if let Some(packet) = sound.next()
            && packet.len() == packet_bytes
            && payloader.push_frame(SOUND_PACKET * number, packet).is_ok()
        {
            while let Some(packet) = payloader.poll_packet() {
                send(socket, &packet, client);
            }
            inner.audio_packets_sent.fetch_add(1, Ordering::SeqCst);
            let now = Instant::now();
            if tune.goes_on(sound.loudest(), now) {
                // A film is watched with no hand on the mouse.
                *lock(&inner.used) = now;
            }
        }
        number = number.wrapping_add(1);
    }
}

/// The microphone of the client: the one part of a stream that flows towards
/// the host. What arrives is decoded and kept, and the test card shows how
/// loud it is.
fn serve_microphone(inner: &Inner, negotiated: Negotiated) {
    if !inner.listens(negotiated.encryption) {
        return;
    }
    let Some(arrives) = lock(&inner.microphone).take() else { return };
    let Ok(mut decoder) = OpusDecoder::new(MICROPHONE_RATE, 1) else { return };
    let mut samples = vec![0f32; MICROPHONE_FRAME];
    lock(&inner.hands).voice = Some(0.0);

    while !inner.stop.load(Ordering::SeqCst) {
        let Ok(packet) = arrives.recv_timeout(Duration::from_millis(20)) else { continue };
        let Some(frame) = open_microphone_packet(&inner.launch, &packet) else {
            continue;
        };
        let Ok(decoded) = decoder.decode_float(&frame, &mut samples, false) else { continue };
        let decoded = &samples[..decoded.min(samples.len())];
        inner.microphone_packets.fetch_add(1, Ordering::SeqCst);

        let loudness = loudness(decoded);
        {
            let now = Instant::now();
            let mut hands = lock(&inner.hands);
            // Up at once, down slowly: easier to follow by eye.
            let before = hands.voice_at(now).unwrap_or_default();
            hands.voice = Some(loudness.max(before * 0.85));
            hands.voice_heard = Some(now);
        }
        let mut heard = lock(&inner.heard);
        heard.extend(decoded);
        let extra = heard.len().saturating_sub(HEARD_LIMIT);
        heard.drain(..extra);
    }
}

/// The Opus frame inside a microphone packet, or `None` for anything else
/// that reaches the port.
fn open_microphone_packet(launch: &Launch, packet: &[u8]) -> Option<Vec<u8>> {
    let (header, encrypted) = packet.split_at_checked(MICROPHONE_HEADER)?;
    let magic = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    if header[1] != MICROPHONE_PACKET || magic != MICROPHONE_MAGIC || encrypted.is_empty() {
        return None;
    }
    // Every packet has a nonce of its own: the number of the key plus the
    // number of the packet.
    let sequence = u16::from_le_bytes([header[2], header[3]]);
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&launch.key_id.0.wrapping_add(u32::from(sequence)).to_be_bytes());
    let mut frame = vec![0u8; encrypted.len() + 16];
    let length = RustCryptoBackend.decrypt_aes_cbc(&launch.key, &iv, encrypted, &mut frame).ok()?;
    frame.truncate(length);
    Some(frame)
}

/// How loud `samples` are, from 0 for silence to 1 for as loud as it gets.
fn loudness(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mean = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    // A full sine has a mean square of a half.
    (mean * 2.0).sqrt().min(1.0)
}

/// Sends one packet, waiting a little when the system's buffer is full.
fn send(socket: &UdpSocket, packet: &[u8], client: SocketAddr) {
    for _ in 0..50 {
        match socket.send_to(packet, client) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_micros(200));
            }
            _ => return,
        }
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Fills `bytes` from the system's random numbers.
pub(crate) fn fill_random(bytes: &mut [u8]) -> io::Result<()> {
    use moonlight_common::http::pair::PairingCryptoBackend;
    RustCryptoBackend
        .random_bytes(bytes)
        .map_err(|_| io::Error::other("the system gave no random numbers"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn ascii(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;

    use moonlight_common::stream::{
        proto::control::stream::{ControlStream, ControlStreamConfig},
        proto::video::depayloader::{VideoDepayloader, VideoDepayloaderConfig},
        video::{FrameIndex, VideoFormat},
    };

    use super::{super::ports::Ports, *};

    /// What a device announces, with `rates` among it.
    fn announced(rates: &str) -> String {
        format!(
            "v=0\r\na=x-nv-video[0].clientViewportWd:1920 \r\n\
             a=x-nv-video[0].clientViewportHt:1080 \r\na=x-nv-video[0].maxFPS:60 \r\n\
             a=x-nv-video[0].packetSize:1392 \r\n{rates}"
        )
    }

    /// A stream as a device launches one, by default as one that encrypts.
    fn launched(encrypt_rtsp: bool, required: bool) -> Session {
        let launch = Launch {
            number: 1,
            key: AesKey([7; 16]),
            key_id: AesIv(1),
            encrypt_rtsp,
            encrypt_video: false,
            requires_encryption: Arc::new(AtomicBool::new(required)),
            screen: Arc::new(super::super::Card),
            sound: Arc::new(super::super::Tune),
            sound_on_pc: false,
            controls: None,
            rights: Arc::new(AtomicU32::new(u32::MAX)),
            microphone: false,
            camera: None,
            encodes: Codecs::of(Codec::H264),
            encodes_in_hdr: Codecs::NONE,
            steered: false,
            full_colour: false,
            losing: Arc::default(),
            waits_for_goodbye: false,
            blank: false,
        };
        let ports = Open::at(IpAddr::from([127, 0, 0, 1]), Ports::default()).expect("they open");
        Session::start(launch, Arc::new(ports)).expect("it starts")
    }

    fn asked(session: &Session, method: &str, payload: String) -> RtspResponse {
        let request = RtspRequest {
            method: method.to_owned(),
            target: "streamid=control/13/0".to_owned(),
            sequence: "1".to_owned(),
            payload,
        };
        answer_rtsp(&session.inner, &request)
    }

    #[test]
    fn a_stream_with_anything_in_clear_is_refused_once_encryption_is_required() {
        let all = ENCRYPT_CONTROL | ENCRYPT_VIDEO | ENCRYPT_AUDIO;
        let settles = |encrypt_rtsp, required, encryption: Option<u32>| {
            let mut session = launched(encrypt_rtsp, required);
            let said = encryption
                .map(|bits| format!("a=x-ss-general.encryptionEnabled:{bits} \r\n"))
                .unwrap_or_default();
            let status = asked(&session, "ANNOUNCE", announced(&said)).status;
            let settled = lock(&session.inner.negotiated).is_some();
            let in_clear = session.in_clear();
            session.stop(false);
            assert_eq!(settled, status == "200 OK", "a stream refused starts nothing");
            (settled, in_clear)
        };
        for bits in 0..=all {
            assert_eq!(settles(true, true, Some(bits)), (bits == all, false), "{bits:#x}");
        }
        assert_eq!(settles(true, true, None), (false, false), "one that says nothing");
        assert_eq!(settles(false, true, Some(all)), (false, false), "the handshake in clear");
        // Not required, it is as before, and known for what it is.
        assert_eq!(settles(true, false, Some(ENCRYPT_CONTROL)), (true, true));
        assert_eq!(settles(false, false, Some(all)), (true, true));
        assert_eq!(settles(true, false, Some(all)), (true, false));
    }

    /// The network of a device can be full for a while, with a file on its
    /// way to this PC for one: what it answers then waits behind the file.
    #[test]
    fn a_device_that_stops_answering_is_given_the_time_it_gives_this_pc() {
        let mut session = launched(true, false);
        let said = announced("a=x-ss-general.encryptionEnabled:0 \r\n");
        assert_eq!(asked(&session, "ANNOUNCE", said).status, "200 OK");
        let negotiated = (*lock(&session.inner.negotiated)).expect("the stream is settled");
        let inner = Arc::clone(&session.inner);
        let serving = thread::spawn(move || serve_control(&inner, negotiated));

        let clock = Instant::now();
        let now = || ProtocolInstant::from_std(clock);
        let pc = session.inner.sockets.control.local_addr().expect("an address");
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a port");
        socket.set_nonblocking(true).expect("it does not wait");
        let config = ControlStreamConfig {
            server_version: session.inner.version,
            addr: pc,
            sunshine_connect_data: Some(session.inner.connect_data),
            encryption: None,
            apollo_permissions: None,
        };
        let mut device = ControlStream::new(now(), config, Arc::new(RustCryptoBackend))
            .expect("a device that connects");
        let answers_for = Duration::from_secs(1);
        let mut packet = [0; 2048];
        while clock.elapsed() < answers_for {
            while let Ok((length, source)) = socket.recv_from(&mut packet) {
                let _ = device.handle_receive(now(), Receive { source, data: &packet[..length] });
            }
            let _ = device.handle_timeout(now());
            while device.poll_event().is_some() {}
            while let Some(transmit) = device.poll_transmit() {
                let _ = socket.send_to(&transmit.data, transmit.destination);
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(session.report().connected, "the device never connected");

        let silent = Instant::now();
        while session.alive() && silent.elapsed() < CLIENT_MISSED_WITHIN {
            thread::sleep(Duration::from_millis(20));
        }
        let missed = silent.elapsed();
        assert!(session.report().client_left, "a device that is gone is never missed");
        assert!(missed >= Duration::from_secs(9), "given up on after {missed:?}");
        session.stop(false);
        serving.join().expect("it ends");
    }

    #[test]
    fn a_device_is_asked_to_encrypt_all_of_a_stream_once_it_is_required() {
        let offered = |required| {
            let mut session = launched(true, required);
            let said = asked(&session, "DESCRIBE", String::new()).payload;
            session.stop(false);
            let bits = |name: &str| {
                said.lines()
                    .find_map(|line| {
                        line.strip_prefix(name)?.strip_prefix(':')?.parse::<u32>().ok()
                    })
                    .expect("the host says it")
            };
            [bits("a=x-ss-general.encryptionSupported"), bits("a=x-ss-general.encryptionRequested")]
        };
        let all = ENCRYPT_CONTROL | ENCRYPT_VIDEO | ENCRYPT_AUDIO;
        assert_eq!(offered(false), [ENCRYPT_CONTROL | ENCRYPT_AUDIO, ENCRYPT_CONTROL]);
        assert_eq!(offered(true), [all, all]);
    }

    // The numbers of Sunshine and Apollo, worked out by hand from their
    // `rtsp.cpp`: 20000 / 1.25 = 16000, less 192 for the sound, less 500.
    #[test]
    fn a_film_is_listened_to_and_a_chime_is_not() {
        let start = Instant::now();
        // What counts of a sound as loud as `volume` says at each tenth of a
        // second, for so many seconds.
        let counts = |seconds: u32, volume: &dyn Fn(u32) -> f32| {
            let mut listening = Listening::default();
            (0..seconds * 10)
                .filter(|tenth| {
                    listening.goes_on(volume(*tenth), start + Duration::from_millis(100) * *tenth)
                })
                .count()
        };
        assert_eq!(counts(10, &|_| 0.1), 70, "all but the first three seconds");
        assert_eq!(counts(10, &|_| 0.0), 0);
        assert_eq!(counts(10, &|_| 0.000_3), 0, "the noise of a sound card");
        // A sentence of one second, then a breath as long.
        assert_eq!(counts(10, &|tenth| if tenth % 20 < 10 { 0.1 } else { 0.0 }), 30);
        // A chime of a second and a half, every ten seconds.
        assert_eq!(counts(60, &|tenth| if tenth % 100 < 15 { 0.5 } else { 0.0 }), 0);
    }

    #[test]
    fn a_gamepad_at_rest_is_in_nobody_s_hands() {
        let rest = GamepadState {
            buttons: GamepadButtons::NONE,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick: [0.08, -0.12],
            right_stick: [0.0, 0.0],
        };
        let held = |state| by_hand(&Input::Gamepad { number: 0, state });
        assert!(!held(rest));
        assert!(!by_hand(&Input::GamepadArrived { number: 0, kind: GamepadKind::Xbox }));
        assert!(held(GamepadState { buttons: GamepadButtons::A, ..rest }));
        assert!(held(GamepadState { left_stick: [0.0, -0.6], ..rest }));
        assert!(held(GamepadState { right_trigger: 1.0, ..rest }));
        assert!(by_hand(&Input::MouseMove { dx: 1, dy: 0 }));
    }

    #[test]
    fn the_pictures_get_their_share_of_what_a_device_configured() {
        assert_eq!(encoded_kbps(20_000, SoundCoding::STEREO), 15_308);
        // 150000 / 1.25 = 120000, less 192, less 500.
        assert_eq!(encoded_kbps(150_000, SoundCoding::STEREO), 119_308);
        // The sound takes a fifth at most, and what wraps the packets a
        // tenth: 1000 / 1.25 = 800, less 160, less 64.
        assert_eq!(encoded_kbps(1000, SoundCoding::STEREO), 576);
        assert_eq!(encoded_kbps(1, SoundCoding::STEREO), 1);
        assert_eq!(encoded_kbps(u32::MAX, SoundCoding::STEREO), 3_435_973_144);
        // 7.1 in high quality takes 1024 of the 16000.
        let sound = SoundCoding { layout: SoundLayout::Surround71, high: true };
        assert_eq!(encoded_kbps(20_000, sound), 14_476);
    }

    #[test]
    fn a_device_gets_the_speakers_it_announces_and_two_when_it_names_none() {
        let sound = |lines: &str| parse_announce(&announced(lines)).expect("it is read").sound;
        assert_eq!(sound(""), SoundCoding::STEREO);
        let asked = |channels: u32, high: u32| {
            sound(&format!(
                "a=x-nv-audio.surround.numChannels:{channels} \r\n\
                 a=x-nv-audio.surround.AudioQuality:{high} \r\n"
            ))
        };
        assert_eq!(asked(2, 0), SoundCoding::STEREO);
        assert_eq!(asked(2, 1), SoundCoding::STEREO);
        let surround = |layout, high| SoundCoding { layout, high };
        assert_eq!(asked(6, 0), surround(SoundLayout::Surround51, false));
        assert_eq!(asked(6, 1), surround(SoundLayout::Surround51, true));
        assert_eq!(asked(8, 1), surround(SoundLayout::Surround71, true));
        assert_eq!(asked(5, 1), SoundCoding::STEREO);
    }

    // A whole picture of a screen full of text, twice as high for a colour
    // for every pixel, was 841 kB from the encoder of Windows.
    #[test]
    fn a_large_picture_arrives_as_it_was_sent() {
        const PACKET: usize = 1392 + 16;
        let backend = Arc::new(RustCryptoBackend);
        let mut payloader = VideoPayloader::new(
            VideoPayloaderConfig {
                server_version: APP_VERSION.parse().expect("a version"),
                packet_size: PACKET,
                max_data_shards_per_block: 90,
                fec: Some(VideoPayloaderFecConfig {
                    min_required_fec_packets: 2,
                    fec_percentage: RECOVERY_PERCENT as usize,
                }),
                encryption: None,
            },
            backend.clone(),
        );
        let mut depayloader = VideoDepayloader::new(
            VideoDepayloaderConfig {
                packet_size: PACKET,
                format: VideoFormat::H265,
                server_version: APP_VERSION.parse().expect("a version"),
                encryption: None,
            },
            backend,
        );
        // The numbers of the pictures start at one.
        let sizes = [900, 100_000, 490_000, 510_000, 675_000, 841_000, 1_390_000];
        for (number, size) in (1..).zip(sizes) {
            let sent: Vec<u8> =
                (0..size as u32).map(|at| (at.wrapping_mul(0x9E37_79B1) >> 24) as u8 | 1).collect();
            payloader.push_frame(0, None, ServerFrameType::Idr, &sent).expect("it is sent");
            let mut count = 0;
            while let Some(packet) = payloader.poll_packet() {
                count += 1;
                // One in twenty is lost, as long as there is room for as
                // much recovery as usual.
                if count % 20 != 0 || size > 1_000_000 {
                    depayloader.handle_packet(&packet).expect("it is understood");
                }
            }
            let arrived = depayloader.take_frame(FrameIndex(number)).expect("a picture");
            // Followed by the zeros that fill its last packet.
            let (data, rest) = arrived.raw().split_at(size);
            assert!(data == sent, "a picture of {size} bytes came out of order");
            assert!(rest.len() < PACKET && rest.iter().all(|&byte| byte == 0));
        }

        // More than the packets can number: said, and its number is used,
        // which tells the client that a picture is missing.
        assert!(payloader.push_frame(0, None, ServerFrameType::Idr, &[1; 1_500_000]).is_err());
        assert!(payloader.poll_packet().is_none());
        payloader.push_frame(0, None, ServerFrameType::Idr, &[1; 10]).expect("it is sent");
        while let Some(packet) = payloader.poll_packet() {
            depayloader.handle_packet(&packet).expect("it is understood");
        }
        assert!(depayloader.is_frame_available(FrameIndex(sizes.len() as u32 + 2)));
    }

    #[test]
    fn a_picture_is_spread_over_a_part_of_its_time() {
        // At 10 Mbit/s and 60 pictures a second an ordinary one is 21 kB:
        // a quarter of its sixteen milliseconds.
        let ordinary = spread_over(20_833, 10_000, 60);
        assert!((4.0..4.4).contains(&(ordinary.as_secs_f64() * 1000.0)), "{ordinary:?}");
        // A whole one, ten times larger, is gone before the next is due.
        assert_eq!(spread_over(208_330, 10_000, 60), Duration::from_secs(1) / 60 * 3 / 4);
        assert_eq!(spread_over(0, 0, 0), Duration::ZERO);
    }

    #[test]
    fn a_picture_that_is_spread_out_arrives_whole_and_in_order() {
        let here = UdpSocket::bind("127.0.0.1:0").expect("a socket");
        let there = UdpSocket::bind("127.0.0.1:0").expect("a socket");
        there.set_read_timeout(Some(Duration::from_secs(5))).expect("a limit");
        let packets: Vec<[u8; 1]> = (0..40).map(|number| [number]).collect();
        let started = Instant::now();
        let to = there.local_addr().expect("an address");
        send_spread(&here, &packets, to, Duration::from_millis(40));
        // Four groups: the last leaves at three quarters.
        assert!(started.elapsed() >= Duration::from_millis(29), "{:?}", started.elapsed());
        let mut read = [0; 8];
        for number in 0..40 {
            assert_eq!(there.recv(&mut read).expect("a packet"), 1);
            assert_eq!(read[0], number);
        }
    }

    #[test]
    fn what_a_device_configured_is_shared_out_and_what_it_worked_out_is_taken() {
        let both = announced(
            "a=x-nv-vqos[0].bw.maximumBitrateKbps:16000 \r\n\
             a=x-ml-video.configuredBitrateKbps:20000 \r\n",
        );
        let negotiated = parse_announce(&both).expect("a stream");
        assert_eq!((negotiated.width, negotiated.height, negotiated.fps), (1920, 1080, 60));
        assert_eq!(negotiated.bitrate_kbps, 15_308);

        // A device that says nothing of what was configured worked out the
        // share of the pictures itself.
        let worked_out = announced("a=x-nv-vqos[0].bw.maximumBitrateKbps:16000 \r\n");
        assert_eq!(parse_announce(&worked_out).expect("a stream").bitrate_kbps, 16_000);

        // None configured is said as nothing, and is not a stream of nothing.
        let none = announced(
            "a=x-nv-vqos[0].bw.maximumBitrateKbps:16000 \r\n\
             a=x-ml-video.configuredBitrateKbps:0 \r\n",
        );
        assert_eq!(parse_announce(&none).expect("a stream").bitrate_kbps, 16_000);
        assert_eq!(parse_announce(&announced("")).expect("a stream").bitrate_kbps, 10_000);
    }
}
