//! Where the pictures and the sound of a stream come from.
//!
//! The host asks a [`Screen`] for the pictures of each stream and a
//! [`Sound`] for what goes with them, already encoded, and hands a
//! [`Controls`] what the client does with its keyboard and mouse. On a PC that is
//! shared they are its screen and what it plays. The test card and its
//! melody ([`Card`], [`Tune`]) are what a host without either streams, and
//! what the tests of the clients watch.

use std::{
    fmt,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use leto_core::{
    engine::{Codec, Codecs},
    input::Input,
};

use leto_media::{PLAYED_RATE, SoundCoding};

use super::media::{Hands, Melody, TestCard};
use crate::camera::Seen;

/// How long the sound of one packet lasts. Hosts send five milliseconds at
/// a time unless a client asks otherwise, and Leto's clients do not.
pub const SOUND_PACKET: Duration = Duration::from_millis(5);
/// Samples a second, of each channel.
pub const SOUND_RATE: u32 = PLAYED_RATE;

/// What a client asked of the sound of its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundAsked {
    /// The speakers it is for, and how it is encoded.
    pub coding: SoundCoding,
    /// The PC's own speakers are to keep playing.
    pub on_pc: bool,
}

/// What a client asked of the pictures of its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    pub width: u32,
    pub height: u32,
    /// Pictures a second.
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: Codec,
    /// How the colours are to be written, as the number a client of
    /// Sunshine sends in `encoderCscMode`: the standard, then one bit for
    /// the whole range. 0, BT.601 in the narrow range, when it sent none.
    pub csc_mode: u32,
    /// A colour for every pixel, laid out in pictures twice as high as
    /// `leto_media::full` says. A source that cannot sends ordinary ones.
    pub full_colour: bool,
    /// Pictures of ten bits for each number, and in HDR while the source
    /// shows it. A source that cannot sends ordinary ones.
    pub hdr: bool,
}

/// One encoded picture.
#[derive(Debug, Clone, Copy)]
pub struct Picture<'a> {
    /// It can be decoded on its own.
    pub keyframe: bool,
    /// The picture as the codec's stream carries it, with start codes for
    /// H.264 and H.265.
    pub data: &'a [u8],
    /// How long the PC took over it, from the moment the screen changed to
    /// the encoded picture: clients show it. `None` where nobody measured.
    pub took: Option<Duration>,
    /// The picture is in HDR: the client is told each time this changes.
    pub hdr: bool,
}

/// What the client of a stream is doing, for a source that shows it.
#[derive(Clone, Copy, Default)]
pub struct Watching<'a> {
    pub(crate) hands: Hands,
    pub(crate) camera: Option<&'a Seen>,
}

impl fmt::Debug for Watching<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Watching").finish_non_exhaustive()
    }
}

/// The pictures of one stream.
pub trait Pictures: Send {
    /// Waits for the next picture and encodes it. `keyframe` asks for one
    /// that can be decoded on its own. `None` when there is none this time:
    /// nothing changed on the screen, or the encoder kept it. Never waits
    /// much longer than a tenth of a second, so that a stream that ends is
    /// noticed.
    fn next(&mut self, keyframe: bool, watching: Watching<'_>) -> Option<Picture<'_>>;

    /// The pictures get `kbps` kilobits a second from the next one on: the
    /// client's network carries less than it did, or more again. A source
    /// that cannot change goes on as it was.
    fn set_bitrate(&mut self, _kbps: u32) {}
}

/// Something to stream the pictures of.
pub trait Screen: fmt::Debug + Send + Sync {
    /// Starts the pictures of one stream. `None` when there is nothing to
    /// show, or no way to encode it as `asked`.
    fn open(&self, asked: Asked) -> Option<Box<dyn Pictures>>;

    /// The codecs to offer now, where that can change: a codec whose
    /// encoder failed is offered no more, and a stream in it that has no
    /// picture left ends as a lost one, for the device to ask again. Nothing
    /// keeps those of [`Options::encodes`](super::Options::encodes).
    fn encodes(&self) -> Option<Codecs> {
        None
    }

    /// Those of them to offer in HDR now, where that can change. Nothing
    /// keeps those of
    /// [`Options::encodes_in_hdr`](super::Options::encodes_in_hdr).
    fn encodes_in_hdr(&self) -> Option<Codecs> {
        None
    }
}

/// The sound of one stream.
pub trait Packets: Send {
    /// Waits until the next [`SOUND_PACKET`] of sound is there, and gives it
    /// encoded: Opus at [`SOUND_RATE`], as [`SoundAsked::coding`] says, in
    /// exactly [`SoundCoding::packet_bytes`] bytes. `None` when there is none this time.
    fn next(&mut self) -> Option<&[u8]>;

    /// How loud the packet [`Self::next`] gave last gets, of 1.
    fn loudest(&self) -> f32;
}

/// Something to stream the sound of.
pub trait Sound: fmt::Debug + Send + Sync {
    /// Starts the sound of one stream. `None` when there is none to send.
    fn open(&self, asked: SoundAsked) -> Option<Box<dyn Packets>>;
}

/// What the keyboard, the mouse and the gamepads of the devices are handed
/// to: on a PC that is shared, its own keyboard and mouse. Several devices
/// may watch at once: each stream has a number no other has.
pub trait Controls: fmt::Debug + Send + Sync {
    /// The device that watches this stream did this.
    fn take(&self, stream: u64, input: Input);
    /// That stream ended: nothing its device pressed may stay held, and what
    /// the others hold stays.
    fn let_go(&self, stream: u64);
}

/// What starts the apps of a host on the PC, and closes them. Without it
/// an app is only a name, as on the stand-in host.
pub trait Starter: fmt::Debug + Send + Sync {
    /// A device starts the app `app`: what it runs is started before the
    /// stream opens. An error refuses the launch, with what it says.
    fn start(&self, app: u32) -> Result<(), String>;
    /// The app `app` closes, whoever closed it: what it started ends, and
    /// what was changed for it is put back.
    fn stop(&self, app: u32);
    /// The apps to list now, read again when a device asks for them: the
    /// owner of the PC may have set up another since the host started.
    /// Nothing keeps those of [`Options::apps`](super::Options::apps).
    fn apps(&self) -> Option<Vec<super::App>> {
        None
    }
}

/// The clipboard of the PC, shared with the device that streams it: what
/// it copies there, the device can paste, and the other way round. Text
/// only, as Apollo shares it.
pub trait Clipboard: fmt::Debug + Send + Sync {
    /// The text on it, when there is some and it can be read.
    fn text(&self) -> Option<String>;
    /// Puts `text` on it. Returns whether it is there.
    fn set_text(&self, text: &str) -> bool;
}

/// A clipboard that is only a place in memory: the stand-in host's, which
/// the tests of the clients read and write.
#[derive(Debug, Default)]
pub struct KeptText(Mutex<Option<String>>);

impl Clipboard for KeptText {
    fn text(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set_text(&self, text: &str) -> bool {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(text.to_owned());
        true
    }
}

/// The test card: a sun that passes behind a moon, colour bars, and what
/// the client does with its keyboard, mouse, gamepad, microphone and
/// camera. It is H.264 whatever was asked, and says it is in HDR when that
/// was asked: enough to see what a client makes of it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Card;

impl Screen for Card {
    fn open(&self, asked: Asked) -> Option<Box<dyn Pictures>> {
        let Asked { width, height, fps, bitrate_kbps, full_colour, hdr, .. } = asked;
        let mut card = TestCard::new(width, height, fps, bitrate_kbps, full_colour)?;
        card.in_hdr = hdr;
        Some(Box::new(card))
    }
}

/// The melody that goes with the test card: it repeats every two seconds.
/// With more than two speakers, each note plays on the next one around.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tune;

impl Sound for Tune {
    fn open(&self, asked: SoundAsked) -> Option<Box<dyn Packets>> {
        Some(Box::new(Melody::new(asked.coding)?))
    }
}
