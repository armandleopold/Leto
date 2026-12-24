//! What an interface asks of the client engine, and what it hears back.
//!
//! The desktop app says these things to the engine inside the same program.
//! The web client says the same things to the bridge, as text, which is why
//! everything here can be written down and read back.

use std::fmt;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::{
    input::InputAllowed,
    invite::Invitation,
    model::{AppSummary, Encrypted, HostId, HostSummary, Pin, TunnelSummary},
};

/// Work for the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Check the saved PCs and look for others on the network.
    Search,
    /// Add the PC at this address.
    Add(String),
    Pair {
        host: HostId,
        attempt: u64,
    },
    /// Find the PC whose QR code this device read, and pair with it: nobody
    /// types anything. Answered with [`Event::PairingEnded`].
    Join {
        invitation: Invitation,
        attempt: u64,
    },
    /// Load the apps of a PC, then their covers.
    Apps(HostId),
    Forget(HostId),
    /// Start an app on a PC, or go back to it if it is running, and stream it.
    Play {
        host: HostId,
        app: u32,
        attempt: u64,
        /// The screen the stream is shown on, when the shell knows it: the
        /// PC is asked for a screen of its own just like it. Without it, a
        /// stream is Full HD at 60 pictures per second.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<ScreenMode>,
        /// What the person chose for their streams. A shell that offers no
        /// choice sends the defaults.
        #[serde(default)]
        choices: Choices,
    },
    /// The stream on screen is shown on another screen from now on, as when
    /// the external ones were unplugged: it is asked for again to fit that
    /// one, with the same news as a stream that was lost, unless it already
    /// does. `screen` and `choices` are as for [`Request::Play`].
    Fit {
        host: HostId,
        attempt: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<ScreenMode>,
        #[serde(default)]
        choices: Choices,
    },
    /// Stop watching. The app keeps running on the PC.
    Leave,
    /// Close the app running on a PC.
    Quit(HostId),
    /// Wake a PC that sleeps or is off, and wait for it to answer.
    Wake(HostId),
    /// Say how Leto's own WireGuard tunnel is doing.
    Tunnel,
    /// Use the tunnel that this WireGuard file describes instead of any
    /// other, and keep it.
    UseTunnel(WireGuardFile),
    /// Stop using the tunnel and forget its file.
    RemoveTunnel,
    /// Give back the WireGuard file of the tunnel, for the person to change
    /// it. Only the device the tunnel belongs to answers: it holds a
    /// private key.
    TunnelFile,
    /// Put this text on the clipboard of the PC being watched, for the
    /// person to paste there. Nothing happens when no stream plays, or the
    /// PC shares no clipboard with this device.
    SendClipboard(ClipboardText),
    /// Ask the PC being watched what is on its clipboard: answered with
    /// [`Event::Clipboard`] when there is text.
    FetchClipboard,
}

/// Text on a clipboard, on its way between this device and a PC. What was
/// copied can be anything, a password too, so it never shows in a log.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClipboardText(pub String);

impl fmt::Debug for ClipboardText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClipboardText({} bytes)", self.0.len())
    }
}

/// The text of a WireGuard file, as WireGuard apps and servers write it. It
/// holds a private key, so it never shows in a log.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireGuardFile(pub String);

impl fmt::Debug for WireGuardFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WireGuardFile(…)")
    }
}

/// News from the engine.
///
/// `Image` is what a cover is made of. The engine hands covers over as the
/// files the PC keeps ([`ImageFile`]). A shell turns them into what it draws
/// with [`Event::with_covers`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event<Image = ImageFile> {
    /// The list of PCs changed.
    Hosts(Vec<HostSummary>),
    /// A search ended. `network_searched` is false when this device could
    /// not listen for PCs announcing themselves.
    SearchFinished {
        network_searched: bool,
    },
    Added(Result<HostSummary, String>),
    /// The PIN the person has to type on the PC.
    PinChosen {
        attempt: u64,
        pin: Pin,
    },
    PairingEnded {
        attempt: u64,
        result: Result<HostSummary, String>,
    },
    Apps {
        host: HostId,
        result: Result<Vec<AppSummary>, AppsProblem>,
    },
    /// The cover of an app, or `None` when the PC has no usable picture.
    Cover {
        host: HostId,
        app: u32,
        image: Option<Image>,
    },
    /// The stream is connected: pictures and sound are on their way, and
    /// the PC accepts `input` from this device. `microphone` says whether
    /// it takes this device's microphone too, and `encrypted` what travels
    /// encrypted between the two.
    Playing {
        attempt: u64,
        input: InputAllowed,
        microphone: bool,
        encrypted: Encrypted,
    },
    /// Whether the PC takes this device's microphone after all, beside the
    /// stream, when [`Event::Playing`] said that it takes none inside it.
    /// Told a moment later: finding out must not keep the pictures waiting.
    Microphone {
        attempt: u64,
        taken: bool,
    },
    /// Whether the PC takes this device's camera, and what it takes. Told
    /// a moment after [`Event::Playing`], to a shell that has a camera to
    /// send: finding out must not keep the pictures waiting.
    Camera {
        attempt: u64,
        offer: Option<CameraOffer>,
    },
    /// Whether the PC takes files from this device, put on its desktop.
    /// Told a moment after [`Event::Playing`], as [`Event::Camera`] is.
    Files {
        attempt: u64,
        taken: bool,
    },
    /// How files on their way to the PC are doing, told as they go and
    /// once more when they arrived or did not.
    Sending(Sending),
    /// How far a stream the person asked for got on its way, before
    /// [`Event::Playing`]: what the screen shows while the person waits.
    Starting {
        attempt: u64,
        step: StartStep,
    },
    /// The bit rate of a stream that follows its network: told when the
    /// stream starts, and each time it changes.
    Rate {
        attempt: u64,
        rate: Rate,
    },
    /// The stream did not start.
    PlayFailed {
        attempt: u64,
        message: String,
    },
    /// The stream of this attempt lost its PC, and the engine is getting it
    /// back: it tries again and again until the person leaves. Once it is
    /// back, [`Event::Playing`] comes again, and [`Event::Camera`] after it;
    /// [`Event::PlayFailed`] when the PC refuses it for good.
    Reconnecting {
        attempt: u64,
    },
    /// A stream that was playing ended without the person asking.
    StreamEnded {
        attempt: u64,
        why: StreamEnd,
    },
    /// The attempt to close the app running on a PC is over.
    QuitEnded {
        host: HostId,
        result: Result<(), String>,
    },
    /// The PC asked to wake up answers, or the engine gave up waiting.
    WakeEnded {
        host: HostId,
        result: Result<HostSummary, String>,
    },
    /// How Leto's own WireGuard tunnel is doing, or that it has none.
    /// `refused` says why a file the person gave was not used.
    Tunnel {
        summary: Option<TunnelSummary>,
        refused: Option<String>,
    },
    /// The WireGuard file of the tunnel, as kept, for the person to change
    /// it. `None` when there is none.
    TunnelFile(Option<WireGuardFile>),
    /// The text on the clipboard of the PC of this attempt's stream, for
    /// this device's own clipboard: told after [`Request::FetchClipboard`].
    Clipboard {
        attempt: u64,
        text: ClipboardText,
    },
    /// Something the person should know that belongs to no screen.
    Notice(String),
}

impl<Image> Event<Image> {
    /// The same news with covers made of something else. `convert` returns
    /// `None` for a cover it cannot use, which is then a missing cover.
    pub fn with_covers<Other>(self, convert: impl FnOnce(Image) -> Option<Other>) -> Event<Other> {
        match self {
            Self::Cover { host, app, image } => {
                Event::Cover { host, app, image: image.and_then(convert) }
            }
            Self::Hosts(hosts) => Event::Hosts(hosts),
            Self::SearchFinished { network_searched } => Event::SearchFinished { network_searched },
            Self::Added(result) => Event::Added(result),
            Self::PinChosen { attempt, pin } => Event::PinChosen { attempt, pin },
            Self::PairingEnded { attempt, result } => Event::PairingEnded { attempt, result },
            Self::Apps { host, result } => Event::Apps { host, result },
            Self::Playing { attempt, input, microphone, encrypted } => {
                Event::Playing { attempt, input, microphone, encrypted }
            }
            Self::Microphone { attempt, taken } => Event::Microphone { attempt, taken },
            Self::Camera { attempt, offer } => Event::Camera { attempt, offer },
            Self::Files { attempt, taken } => Event::Files { attempt, taken },
            Self::Sending(sending) => Event::Sending(sending),
            Self::Starting { attempt, step } => Event::Starting { attempt, step },
            Self::Rate { attempt, rate } => Event::Rate { attempt, rate },
            Self::PlayFailed { attempt, message } => Event::PlayFailed { attempt, message },
            Self::Reconnecting { attempt } => Event::Reconnecting { attempt },
            Self::StreamEnded { attempt, why } => Event::StreamEnded { attempt, why },
            Self::QuitEnded { host, result } => Event::QuitEnded { host, result },
            Self::WakeEnded { host, result } => Event::WakeEnded { host, result },
            Self::Tunnel { summary, refused } => Event::Tunnel { summary, refused },
            Self::TunnelFile(file) => Event::TunnelFile(file),
            Self::Clipboard { attempt, text } => Event::Clipboard { attempt, text },
            Self::Notice(message) => Event::Notice(message),
        }
    }
}

/// How files on their way to a PC are doing.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sending {
    /// The file on its way, as it goes on the PC: folders split by `/`.
    pub current: String,
    /// Files that arrived so far, of how many.
    pub files_done: usize,
    pub files: usize,
    /// Bytes that left so far, of how many.
    pub bytes_done: u64,
    pub bytes: u64,
    /// `None` while they go.
    pub end: Option<SendEnd>,
}

/// How files on their way to a PC ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendEnd {
    /// All of them are on the PC: `shown` is what the person sees on its
    /// desktop, the files and folders at the top, the first few of them.
    Arrived { shown: Vec<String> },
    /// They did not all arrive, in words for the person.
    Failed(String),
    /// The person stopped them.
    Stopped,
}

/// A screen of this device, as a stream should fill it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenMode {
    /// Pixels across and down.
    pub width: u32,
    pub height: u32,
    /// Pictures per second the screen shows.
    pub refresh_hz: u32,
}

/// The speakers the sound of a stream is made for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SoundLayout {
    /// Left and right.
    #[default]
    Stereo,
    /// Front left and right, centre, bass, back left and right.
    Surround51,
    /// The same, then side left and right.
    Surround71,
}

impl SoundLayout {
    pub const ALL: [Self; 3] = [Self::Stereo, Self::Surround51, Self::Surround71];

    pub const fn channels(self) -> usize {
        match self {
            Self::Stereo => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }

    /// The layout of a stream with `channels` channels, when it is one.
    pub fn of_channels(channels: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|layout| layout.channels() == channels)
    }

    /// The largest layout an output with `channels` channels plays whole.
    pub fn for_output(channels: usize) -> Self {
        match channels {
            8.. => Self::Surround71,
            6 | 7 => Self::Surround51,
            _ => Self::Stereo,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Stereo => "Stereo",
            Self::Surround51 => "5.1 surround",
            Self::Surround71 => "7.1 surround",
        }
    }
}

/// What the person chose for their streams, besides the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    /// Video bit rate, in kilobits per second. `None`: as much as the
    /// picture's size and pace call for.
    pub bitrate_kbps: Option<u32>,
    /// A PC that can make a screen of its own for the stream, as Apollo
    /// does, is asked to.
    pub virtual_display: bool,
    /// The PC may change a game's settings to suit the stream.
    pub optimize_games: bool,
    /// The PC's own speakers keep playing. Otherwise only this device does.
    pub sound_on_pc: bool,
    /// The speakers to ask the sound for. `None`: those of the output this
    /// device plays on, where it knows, and stereo elsewhere.
    pub sound: Option<SoundLayout>,
    /// The codecs this device decodes well enough for a stream. The PC
    /// picks the best of them it can encode: AV1, then H.265, then H.264.
    pub codecs: Codecs,
    /// The bit rate follows the network: `bitrate_kbps` is then the most
    /// it reaches, and it goes down before the pictures stutter.
    pub adaptive_bitrate: bool,
    /// Every pixel comes with its own colour (4:4:4), from a PC that sends
    /// that in a way every graphics card decodes: Leto's own host.
    pub full_colour: bool,
    /// The codecs this device takes in HDR, with ten bits for each number:
    /// those it decodes that way, while its screen shows HDR. A PC that
    /// encodes one of them so is asked for it, and any other sends
    /// ordinary pictures.
    pub hdr: Codecs,
    /// The network the shell itself is on, when it knows and the engine
    /// does not: a browser on a phone, whose engine runs on another
    /// computer. `None`: the engine finds out.
    pub link: Option<Link>,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            bitrate_kbps: None,
            virtual_display: true,
            optimize_games: true,
            sound_on_pc: false,
            sound: None,
            codecs: Codecs::default(),
            adaptive_bitrate: true,
            full_colour: false,
            hdr: Codecs::NONE,
            link: None,
        }
    }
}

/// How a device is connected to the network its stream comes from.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkKind {
    /// The system does not say.
    #[default]
    Unknown,
    /// A cable.
    Wired,
    Wifi,
    /// A mobile network: 4G, 5G and the like.
    Cellular,
}

impl LinkKind {
    /// In words for a person.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unknown => "unknown network",
            Self::Wired => "cable",
            Self::Wifi => "Wi-Fi",
            Self::Cellular => "mobile network",
        }
    }

    /// How little is to be expected of it, for [`Link::weaker`].
    const fn weakness(self) -> u8 {
        match self {
            Self::Wired => 0,
            Self::Unknown => 1,
            Self::Wifi => 2,
            Self::Cellular => 3,
        }
    }
}

/// The network link a stream goes through.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub kind: LinkKind,
    /// What the link carries towards this device at the very most, as the
    /// system says it, in kilobits per second. What really gets through is
    /// less, half of it at best over Wi-Fi.
    pub speed_kbps: Option<u32>,
}

impl Link {
    /// Of two links a stream goes through one after the other, what the
    /// whole way is like: as uncertain as the weaker, and as fast as the
    /// slower.
    #[must_use]
    pub fn weaker(self, other: Self) -> Self {
        let kind =
            if self.kind.weakness() >= other.kind.weakness() { self.kind } else { other.kind };
        let speed_kbps = match (self.speed_kbps, other.speed_kbps) {
            (Some(one), Some(two)) => Some(one.min(two)),
            (one, two) => one.or(two),
        };
        Self { kind, speed_kbps }
    }
}

/// The bit rate of a stream that follows its network, see
/// [`Choices::adaptive_bitrate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    /// The whole stream's, in kilobits per second.
    pub kbps: u32,
    /// The most it reaches: what the person chose, or what the picture's
    /// size and pace call for.
    pub most_kbps: u32,
    pub link: LinkKind,
    /// The PC changes it while the stream plays. Another PC only does when
    /// the stream is started again, which is done when nothing else helps.
    pub live: bool,
}

/// A way pictures are compressed. H.264 by default, which every PC sends
/// and every device decodes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Codec {
    #[default]
    H264,
    H265,
    Av1,
}

impl Codec {
    /// Every codec, the one that compresses best first: at the same bit
    /// rate, AV1 looks better than H.265, which looks better than H.264.
    pub const BEST_FIRST: [Self; 3] = [Self::Av1, Self::H265, Self::H264];

    pub const fn name(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265",
            Self::Av1 => "AV1",
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::H264 => 1,
            Self::H265 => 1 << 1,
            Self::Av1 => 1 << 2,
        }
    }
}

/// Some codecs. By default H.264 alone, which every PC sends and every
/// device decodes.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Codec>", into = "Vec<Codec>")]
pub struct Codecs(u8);

impl Codecs {
    pub const NONE: Self = Self(0);

    pub const fn of(codec: Codec) -> Self {
        Self(codec.bit())
    }

    #[must_use]
    pub const fn with(self, codec: Codec) -> Self {
        Self(self.0 | codec.bit())
    }

    #[must_use]
    pub const fn without(self, codec: Codec) -> Self {
        Self(self.0 & !codec.bit())
    }

    /// These codecs and those.
    #[must_use]
    pub const fn and(self, others: Self) -> Self {
        Self(self.0 | others.0)
    }

    /// The codecs that are in both.
    #[must_use]
    pub const fn shared_with(self, others: Self) -> Self {
        Self(self.0 & others.0)
    }

    pub const fn contains(self, codec: Codec) -> bool {
        self.0 & codec.bit() != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The codecs, the one that compresses best first.
    pub fn best_first(self) -> impl Iterator<Item = Codec> {
        Codec::BEST_FIRST.into_iter().filter(move |codec| self.contains(*codec))
    }

    /// The codec that compresses best, of these.
    pub fn best(self) -> Option<Codec> {
        self.best_first().next()
    }
}

impl Default for Codecs {
    fn default() -> Self {
        Self::of(Codec::H264)
    }
}

/// The codecs a device decodes: on its graphics card, and at all, on the
/// graphics card or the processor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decodable {
    pub hardware: Codecs,
    pub any: Codecs,
}

impl Decodable {
    /// H.264 on the processor, which every device decodes.
    pub const SOFTWARE: Self = Self { hardware: Codecs::NONE, any: Codecs::of(Codec::H264) };
}

impl std::fmt::Debug for Codecs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.best_first()).finish()
    }
}

impl From<Vec<Codec>> for Codecs {
    fn from(codecs: Vec<Codec>) -> Self {
        codecs.into_iter().fold(Self::NONE, Self::with)
    }
}

impl From<Codecs> for Vec<Codec> {
    fn from(codecs: Codecs) -> Self {
        codecs.best_first().collect()
    }
}

/// The video bit rates a person can choose, in kilobits per second.
/// Moonlight offers the same.
pub const BITRATES_KBPS: (u32, u32) = (500, 150_000);

/// The video bit rate a stream of `width` by `height` pixels at `fps`
/// pictures per second calls for, in kilobits per second.
///
/// It grows with the pixels, from the 20 Mbit/s of Full HD at 60 pictures
/// per second. Beyond 60 it grows more slowly than the pace: each picture
/// differs less from the one before. Never under 2 Mbit/s.
pub fn bitrate_for(width: u32, height: u32, fps: u32) -> u32 {
    let pixels = f64::from(width) * f64::from(height) / (1920.0 * 1080.0);
    let pace = f64::from(fps) / 60.0;
    let pace = if pace > 1.0 { pace.sqrt() } else { pace };
    let bitrate = (20_000.0 * pixels * pace).round() as u32;
    bitrate.clamp(2_000, BITRATES_KBPS.1)
}

/// The same for a stream in full colour. There are twice the samples in a
/// picture, and colour changes less than brightness: half as much again.
pub fn full_colour_bitrate_for(width: u32, height: u32, fps: u32) -> u32 {
    let plain = bitrate_for(width, height, fps);
    (plain + plain / 2).min(BITRATES_KBPS.1)
}

/// Whether a picture of `width` by `height` in full colour can be sent in
/// `codec`: it goes as a picture twice as high, which has to stay within
/// what the codec, and the encoders and decoders of graphics cards, take.
pub const fn full_colour_fits(codec: Codec, width: u32, height: u32) -> bool {
    let (most_across, most_down, most_pixels) = match codec {
        // Level 5.2: 36,864 squares of 16 by 16.
        Codec::H264 => (4096, 4096, 36_864 * 256),
        // Level 6 and its like.
        Codec::H265 | Codec::Av1 => (8192, 8192, 8192 * 4320),
    };
    let down = height as u64 * 2;
    width <= most_across && down <= most_down && width as u64 * down <= most_pixels
}

/// The most pixels a second this device is asked to decode in full colour,
/// where there is a limit: on Windows on Arm, as many as 3840 by 2160 at 60
/// pictures a second.
///
/// A picture in full colour goes as one twice as high, which counts whole
/// here. The limit is a careful guess, measured on no device: the decoders
/// of the Snapdragon X are made for 2160p at that pace, and a stream of
/// 3840 by 1080 at 120 pictures a second in full colour asks twice as much.
/// Ordinary pictures that keep the pace are better than sharper ones that
/// come late.
pub const FULL_COLOUR_PIXEL_RATE: Option<u64> =
    if cfg!(all(windows, target_arch = "aarch64")) { Some(3840 * 2160 * 60) } else { None };

/// Whether pictures of `width` by `height` in full colour, `fps` times a
/// second, stay within `most` pixels a second to decode, as
/// [`FULL_COLOUR_PIXEL_RATE`] says it.
pub const fn full_colour_keeps_pace(width: u32, height: u32, fps: u32, most: Option<u64>) -> bool {
    match most {
        Some(most) => width as u64 * (height as u64 * 2) * fps as u64 <= most,
        None => true,
    }
}

/// The camera a PC takes from the device that watches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraOffer {
    /// The largest picture, in pixels.
    pub max_width: u32,
    pub max_height: u32,
    /// The most pictures a second.
    pub max_fps: u32,
}

/// What 1280 by 720 at thirty pictures a second gets, in kilobits a second.
/// Other sizes and paces get as much per pixel.
const CAMERA_BITRATE: u64 = 2500;

/// No camera is sent with less, or with more, in kilobits a second.
const CAMERA_BITRATE_RANGE: (u64, u64) = (300, 8000);

/// The smallest picture worth sending, each way.
pub const SMALLEST_PICTURE: usize = 32;

/// How often a picture may be halved to fit. A camera sixteen times too
/// large each way does not exist.
pub const HALVINGS: u32 = 4;

/// The size of a picture halved `halvings` times, even each way: what an
/// H.264 encoder takes.
pub fn halved(width: usize, height: usize, halvings: u32) -> (usize, usize) {
    ((width >> halvings) & !1, (height >> halvings) & !1)
}

impl CameraOffer {
    /// How pictures of `width` by `height`, taken `fps` times a second, are
    /// sent to the PC that made this offer. They are halved until they fit,
    /// and an odd size loses its last row or column. `None` for a picture
    /// that is too small to send, or that halving does not bring down to
    /// what the PC takes.
    ///
    /// Every client sends by this rule, whatever encodes its pictures.
    pub fn fit(&self, width: usize, height: usize, fps: u32) -> Option<CameraSettings> {
        let halvings = (0..=HALVINGS).find(|halvings| {
            (width >> halvings) <= self.max_width as usize
                && (height >> halvings) <= self.max_height as usize
        })?;
        let (width, height) = halved(width, height, halvings);
        let fps = fps.min(self.max_fps);
        if width < SMALLEST_PICTURE || height < SMALLEST_PICTURE || fps == 0 {
            return None;
        }
        let pixels = (width * height) as u64 * u64::from(fps);
        let bitrate = CAMERA_BITRATE * pixels / (1280 * 720 * 30);
        Some(CameraSettings {
            width: width as u32,
            height: height as u32,
            fps,
            bitrate_kbps: bitrate.clamp(CAMERA_BITRATE_RANGE.0, CAMERA_BITRATE_RANGE.1) as u32,
        })
    }
}

/// What a device says it will send of its camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraSettings {
    pub width: u32,
    pub height: u32,
    /// Pictures a second.
    pub fps: u32,
    pub bitrate_kbps: u32,
}

/// What a stream is waiting for, on its way to its first picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum StartStep {
    /// Asking the PC whether it is there and what it runs.
    Reaching,
    /// The PC starts the app, or goes back to it, and makes its screen.
    Launching,
    /// The stream itself opens: its keys are agreed and its ways open.
    Connecting,
}

/// Why a stream ended on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamEnd {
    /// The app closed on the PC.
    AppClosed,
    /// Nobody touched this device, and the PC played nothing, for as long as
    /// its owner allows.
    /// The app may still be running.
    Idle,
    /// The stream broke. The app may still be running.
    ConnectionLost,
    /// The PC ended the stream with this error code.
    HostError(u32),
}

/// Why the apps of a PC could not be listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppsProblem {
    pub message: String,
    /// The PC no longer knows this device: pairing again fixes it.
    pub needs_pairing: bool,
}

/// An image as the PC keeps it: the bytes of a PNG or JPEG file.
///
/// Written down as base64, so that it travels as text with the rest.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageFile(pub Vec<u8>);

impl fmt::Debug for ImageFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ImageFile({} bytes)", self.0.len())
    }
}

impl Serialize for ImageFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for ImageFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        STANDARD.decode(text.as_bytes()).map(Self).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back<T: Serialize + for<'de> Deserialize<'de>>(value: &T) -> T {
        let text = serde_json::to_string(value).expect("these types have no map keys to refuse");
        serde_json::from_str(&text).expect("what was just written reads back")
    }

    #[test]
    fn full_colour_stays_within_what_a_device_decodes_in_time() {
        let most = Some(3840 * 2160 * 60);
        // Twice 1080 lines at 120 is just as many, and one more picture a
        // second or two more lines too many.
        assert!(full_colour_keeps_pace(1920, 1080, 120, most));
        assert!(!full_colour_keeps_pace(1920, 1080, 121, most));
        assert!(!full_colour_keeps_pace(1920, 1082, 120, most));
        // Two such screens side by side, at 60 and at 120.
        assert!(full_colour_keeps_pace(3840, 1080, 60, most));
        assert!(!full_colour_keeps_pace(3840, 1080, 120, most));
        // Without a limit, everything.
        assert!(full_colour_keeps_pace(7680, 4320, 240, None));
        let limited = cfg!(all(windows, target_arch = "aarch64"));
        assert_eq!(FULL_COLOUR_PIXEL_RATE.is_some(), limited);
    }

    #[test]
    fn full_colour_takes_a_picture_twice_as_high_and_half_as_much_again() {
        assert_eq!(full_colour_bitrate_for(1920, 1080, 60), 30_000);
        assert_eq!(full_colour_bitrate_for(8000, 8000, 60), BITRATES_KBPS.1);
        assert!(full_colour_fits(Codec::H264, 1920, 1200));
        assert!(!full_colour_fits(Codec::H264, 3840, 2160));
        for codec in [Codec::H265, Codec::Av1] {
            assert!(full_colour_fits(codec, 3840, 2160));
            assert!(!full_colour_fits(codec, 2560, 4320));
        }
    }

    #[test]
    fn a_request_survives_being_written_down() {
        let requests = [
            Request::Search,
            Request::Add("192.168.1.20:47989".into()),
            Request::Pair { host: HostId("salon".into()), attempt: 3 },
            Request::Play {
                host: HostId("salon".into()),
                app: 881_448_767,
                attempt: 4,
                screen: None,
                choices: Choices::default(),
            },
            Request::Play {
                host: HostId("salon".into()),
                app: 1,
                attempt: 5,
                screen: Some(ScreenMode { width: 2560, height: 1440, refresh_hz: 144 }),
                choices: Choices {
                    bitrate_kbps: Some(50_000),
                    virtual_display: false,
                    optimize_games: false,
                    sound_on_pc: true,
                    sound: Some(SoundLayout::Surround71),
                    codecs: Codecs::of(Codec::H265).with(Codec::H264),
                    adaptive_bitrate: false,
                    full_colour: true,
                    hdr: Codecs::of(Codec::H265),
                    link: Some(Link { kind: LinkKind::Cellular, speed_kbps: Some(10_000) }),
                },
            },
            Request::Leave,
            Request::Tunnel,
            Request::UseTunnel(WireGuardFile("[Interface]\nPrivateKey = x\n".into())),
            Request::RemoveTunnel,
        ];
        for request in requests {
            assert_eq!(there_and_back(&request), request);
        }
    }

    #[test]
    fn a_wireguard_file_never_shows_in_a_log() {
        let request = Request::UseTunnel(WireGuardFile("PrivateKey = secret".into()));
        let shown = format!("{request:?}");
        assert!(!shown.contains("secret"), "{shown}");
        // Written down for the bridge, it is all there.
        let text = serde_json::to_string(&request).expect("written");
        assert_eq!(text, r#"{"UseTunnel":"PrivateKey = secret"}"#);
    }

    #[test]
    fn a_play_request_from_a_shell_that_knows_no_screen_still_reads() {
        // What a page of an older bridge says: no screen, no choices.
        let text = r#"{"Play":{"host":"salon","app":1,"attempt":2}}"#;
        let request: Request = serde_json::from_str(text).expect("an older request reads");
        assert_eq!(
            request,
            Request::Play {
                host: HostId("salon".into()),
                app: 1,
                attempt: 2,
                screen: None,
                choices: Choices::default()
            }
        );
    }

    #[test]
    fn codecs_read_and_write_as_a_list_and_the_best_comes_first() {
        let codecs = Codecs::of(Codec::H264).with(Codec::Av1);
        assert_eq!(serde_json::to_string(&codecs).expect("codecs write"), r#"["Av1","H264"]"#);
        let read: Codecs = serde_json::from_str(r#"["H264","H265"]"#).expect("codecs read");
        assert_eq!(read.best(), Some(Codec::H265));
        assert!(!read.contains(Codec::Av1));
        assert_eq!(Codecs::NONE.best(), None);
        // An older page says nothing of codecs: H.264, as before.
        let choices: Choices = serde_json::from_str("{}").expect("no choice reads");
        assert_eq!(choices.codecs, Codecs::of(Codec::H264));
    }

    #[test]
    fn a_choice_left_out_is_its_default() {
        // A page that knows only of the bit rate.
        let choices: Choices =
            serde_json::from_str(r#"{"bitrate_kbps":8000}"#).expect("part of the choices reads");
        assert_eq!(choices, Choices { bitrate_kbps: Some(8000), ..Choices::default() });
    }

    #[test]
    fn two_links_in_a_row_are_as_good_as_the_weaker_one() {
        let cable = Link { kind: LinkKind::Wired, speed_kbps: Some(1_000_000) };
        let phone = Link { kind: LinkKind::Cellular, speed_kbps: Some(10_000) };
        let wifi = Link { kind: LinkKind::Wifi, speed_kbps: None };
        assert_eq!(cable.weaker(phone), phone);
        assert_eq!(phone.weaker(cable), phone);
        assert_eq!(cable.weaker(wifi), Link { kind: LinkKind::Wifi, speed_kbps: Some(1_000_000) });
        assert_eq!(Link::default().weaker(cable).kind, LinkKind::Unknown);
    }

    #[test]
    fn a_camera_is_sent_as_large_and_as_fast_as_the_pc_takes() {
        let fit = |width, height, fps, largest: (u32, u32), fastest| {
            CameraOffer { max_width: largest.0, max_height: largest.1, max_fps: fastest }
                .fit(width, height, fps)
                .map(|sending| (sending.width, sending.height, sending.fps, sending.bitrate_kbps))
        };
        let full_hd = (1920, 1080);
        // What Leto captures at when the camera has it.
        assert_eq!(fit(1280, 720, 30, full_hd, 30), Some((1280, 720, 30, 2500)));
        assert_eq!(fit(640, 480, 30, full_hd, 30), Some((640, 480, 30, 833)));
        assert_eq!(fit(1920, 1080, 30, full_hd, 30), Some((1920, 1080, 30, 5625)));
        // A PC that takes less gets less.
        assert_eq!(fit(1920, 1080, 30, (1280, 720), 30), Some((960, 540, 30, 1406)));
        assert_eq!(fit(3840, 2160, 60, (1280, 720), 30), Some((960, 540, 30, 1406)));
        assert_eq!(fit(1280, 720, 30, full_hd, 15), Some((1280, 720, 15, 1250)));
        // An odd size loses its last row and column.
        assert_eq!(fit(161, 91, 30, full_hd, 30), Some((160, 90, 30, 300)));
        // The bit rate stays within what a camera is worth.
        assert_eq!(fit(160, 120, 10, full_hd, 30), Some((160, 120, 10, 300)));
        assert_eq!(fit(3840, 2160, 60, (3840, 2160), 60), Some((3840, 2160, 60, 8000)));
        // Nothing to send: no picture, no pace, or one that no halving
        // brings down to what the PC takes.
        assert_eq!(fit(0, 0, 30, full_hd, 30), None);
        assert_eq!(fit(40, 30, 30, full_hd, 30), None);
        assert_eq!(fit(1280, 720, 0, full_hd, 30), None);
        assert_eq!(fit(1280, 720, 30, full_hd, 0), None);
        assert_eq!(fit(1280, 720, 30, (16, 16), 30), None);
        assert_eq!(fit(100_000, 100_000, 30, (1280, 720), 30), None);
    }

    #[test]
    fn news_survives_being_written_down_failures_included() {
        let offer = CameraOffer { max_width: 1920, max_height: 1080, max_fps: 30 };
        let events: [Event; 11] = [
            Event::Rate {
                attempt: 2,
                rate: Rate { kbps: 8000, most_kbps: 20_000, link: LinkKind::Wifi, live: true },
            },
            Event::Added(Err("The PC did not answer.".into())),
            Event::Playing {
                attempt: 2,
                input: InputAllowed::ALL,
                microphone: true,
                encrypted: Encrypted { picture: false, sound: true, input: true },
            },
            Event::Camera { attempt: 2, offer: Some(offer) },
            Event::Camera { attempt: 2, offer: None },
            Event::PinChosen { attempt: 1, pin: Pin::from_bytes([0, 9, 0, 5]) },
            Event::Apps {
                host: HostId("salon".into()),
                result: Err(AppsProblem { message: "Pair again.".into(), needs_pairing: true }),
            },
            Event::Reconnecting { attempt: 2 },
            Event::Starting { attempt: 2, step: StartStep::Connecting },
            Event::StreamEnded { attempt: 2, why: StreamEnd::HostError(0x8003_0023) },
            Event::QuitEnded { host: HostId("salon".into()), result: Ok(()) },
        ];
        for event in events {
            assert_eq!(there_and_back(&event), event);
        }
    }

    #[test]
    fn a_cover_travels_as_text() {
        let file = ImageFile((0..=255).collect());
        let cover: Event =
            Event::Cover { host: HostId("salon".into()), app: 7, image: Some(file.clone()) };
        let text = serde_json::to_string(&cover).expect("a cover can be written down");
        assert!(text.is_ascii());
        assert_eq!(serde_json::from_str::<Event>(&text).expect("and read back"), cover);

        // What is not base64 is refused, not read as an empty picture.
        let broken = text.replace("AAEC", "*");
        assert!(serde_json::from_str::<Event>(&broken).is_err());
    }

    #[test]
    fn a_shell_makes_covers_of_what_it_draws_with() {
        let host = HostId("salon".into());
        let cover: Event =
            Event::Cover { host: host.clone(), app: 7, image: Some(ImageFile(vec![1, 2, 3])) };
        assert_eq!(
            cover.clone().with_covers(|file| Some(file.0.len())),
            Event::Cover { host: host.clone(), app: 7, image: Some(3) }
        );
        // A file the shell cannot read is a missing cover.
        assert_eq!(
            cover.with_covers(|_| None::<usize>),
            Event::Cover { host, app: 7, image: None }
        );
        // Everything else passes through as it is.
        let other: Event = Event::Notice("Hello.".into());
        assert_eq!(other.with_covers(|_| None::<()>), Event::Notice("Hello.".into()));
    }
}
