//! The screen of a Windows PC, captured and encoded on its graphics card.
//!
//! A PC that has no screen gets one for the stream
//! (`leto_system::virtual_screen`).
//!
//! Three steps, each in a file of its own: Windows hands over the picture
//! the card shows (`capture.rs`), the card draws it as brightness and
//! colours at the size asked for (`convert.rs`), and an encoder takes it
//! from there: the one of an NVIDIA card, spoken to itself (`nvenc.rs`),
//! and otherwise one of Media Foundation (`encode.rs`). With the encoder
//! of the card the picture never leaves it. With Microsoft's encoder, on
//! the processor, it is read back to memory first.
//!
//! A device that takes HDR is sent it while the screen shows it, by the
//! encoder of NVIDIA alone. The screen may start or stop showing HDR on
//! the way: the pictures follow, in ten bits all along.
//!
//! Several devices may watch the screen at once: they share what captures
//! it (`shared.rs`), and each stream has its own converter and encoder.

use std::{
    collections::VecDeque,
    ffi::OsStr,
    sync::{Mutex, PoisonError, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

use leto_core::engine::{Codec, Codecs, full_colour_fits};
use leto_system::{
    clock::{self, Fine},
    virtual_screen::{self, Size},
};
use windows::Win32::Graphics::{Direct3D11::ID3D11Device, Dxgi::IDXGIOutput1};

use self::{
    convert::{Converter, Target},
    encode::Input,
    shared::Viewer,
};
use crate::{
    Error,
    screen::{Colours, Depth, Shot, Wanted},
};

mod capture;
mod convert;
mod encode;
mod nvenc;
mod priority;
mod shared;

/// What encodes the pictures of one stream: the card of NVIDIA spoken to
/// itself where there is one, as Apollo does, and otherwise what Windows
/// has for the card or for the processor.
enum Encoder {
    Nvidia(nvenc::Encoder),
    Windows(encode::Encoder),
}

impl Encoder {
    fn new(device: &ID3D11Device, wanted: &Wanted, depth: Depth) -> Result<Self, Error> {
        let ten = depth != Depth::Eight;
        // Only once the card was seen to encode two pictures that way.
        if nvenc::tried() && nvenc::proven(device, (wanted.codec, ten)) {
            match nvenc::Encoder::new(device, wanted, depth) {
                Ok(encoder) => return Ok(Self::Nvidia(encoder)),
                Err(error) => log::warn!("{error}: it is left alone for this stream"),
            }
        }
        if ten {
            return Err(Error::Screen(format!(
                "{} in ten bits is encoded by NVIDIA's own encoder alone, which does not encode \
                 it here",
                wanted.codec.name()
            )));
        }
        if wanted.codec == Codec::Av1 && av1() != Av1::Anything {
            return Err(Error::Screen(
                "AV1 is encoded by NVIDIA's own encoder alone, which does not encode it here"
                    .to_owned(),
            ));
        }
        encode::Encoder::new(device, wanted).map(Self::Windows)
    }

    fn on_card(&self) -> bool {
        match self {
            Self::Nvidia(encoder) => encoder.on_card(),
            Self::Windows(encoder) => encoder.on_card(),
        }
    }

    fn described(&self) -> String {
        match self {
            Self::Nvidia(encoder) => encoder.described(),
            Self::Windows(encoder) => encoder.described(),
        }
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), Error> {
        match self {
            Self::Nvidia(encoder) => encoder.set_bitrate(kbps),
            Self::Windows(encoder) => encoder.set_bitrate(kbps),
        }
    }

    fn encode(&mut self, input: Input<'_>, whole: bool) -> Result<(), Error> {
        match self {
            Self::Nvidia(encoder) => {
                let encoded = encoder.encode(input, whole);
                // A card that a game keeps busy is not an encoder that
                // fails: it is started again as often as it takes.
                if !encoder.overtaken() {
                    nvenc::note(encoded.is_ok());
                }
                encoded
            }
            Self::Windows(encoder) => encoder.encode(input, whole),
        }
    }

    /// Whether the picture it failed at only came too late, after many
    /// that did not.
    const fn overtaken(&self) -> bool {
        match self {
            Self::Nvidia(encoder) => encoder.overtaken(),
            Self::Windows(_) => false,
        }
    }

    fn take(&mut self) -> Option<(bool, &[u8])> {
        match self {
            Self::Nvidia(encoder) => encoder.take(),
            Self::Windows(encoder) => encoder.take(),
        }
    }

    fn has_one(&self) -> bool {
        match self {
            Self::Nvidia(encoder) => encoder.has_one(),
            Self::Windows(encoder) => encoder.has_one(),
        }
    }
}

/// What may encode the screen as AV1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Av1 {
    Nothing,
    /// The encoder of NVIDIA, once it proved itself: it is set as Apollo
    /// sets it, whose AV1 devices decode.
    Nvidia,
    /// Windows' own encoders too, which no card was seen to encode AV1
    /// with.
    Anything,
}

impl Av1 {
    /// As `LETO_HOST_AV1` says in the environment: 0 for no AV1, anything
    /// else to try Windows' own encoders as well.
    fn said(variable: Option<&OsStr>) -> Self {
        match variable {
            None => Self::Nvidia,
            Some(said) if said == "0" => Self::Nothing,
            Some(_) => Self::Anything,
        }
    }
}

fn av1() -> Av1 {
    Av1::said(std::env::var_os("LETO_HOST_AV1").as_deref())
}

/// An encoder of `codec` failed in a stream, or did not start for one. A
/// device cannot change codecs on the way, and H.265 is nearly as good:
/// AV1 is offered no more, and the device that asks again gets the next
/// best.
fn failing(codec: Codec, error: &Error) {
    if codec == Codec::Av1 && !nvenc::learnt().av1_failed.swap(true, Ordering::SeqCst) {
        log::warn!("{error}: AV1 is no longer offered until Leto is started again");
    }
}

/// Those of `found` that devices are offered now.
fn offered(found: Codecs) -> Codecs {
    if nvenc::learnt().av1_failed.load(Ordering::SeqCst) {
        found.without(Codec::Av1)
    } else {
        found
    }
}

/// A screen that stays the same is sent again this often: a device that
/// gets nothing cannot tell a still screen from a lost PC.
const STILL: Duration = Duration::from_millis(100);

/// How long a stream waits for a first picture of the screen before it
/// starts with a black one. Well within the client's patience, which asks
/// for the stream again after three seconds without a picture.
const BLACK_AFTER: Duration = Duration::from_secs(1);

/// How often a stream whose screen gives nothing looks whether the PC still
/// has a screen: an Apollo takes the one it made away when its app closes.
const LOOKED_FOR_EVERY: Duration = Duration::from_secs(1);

/// Pictures to draw into, used in turn: an encoder may still read the one
/// before while the next is drawn.
const TURNS: usize = 4;

/// How often what the screen costs is noted in the log.
const NOTED_EVERY: Duration = Duration::from_secs(60);

/// The size an encoder is tried at, to know that it works.
const TRIED: Wanted = Wanted {
    width: 1280,
    height: 720,
    fps: 60,
    bitrate_kbps: 10_000,
    codec: Codec::H264,
    colours: Colours { standard: crate::screen::Standard::Rec601, full: false },
    full_colour: false,
    hdr: false,
};

/// The codecs this PC encodes its screen in. Each encoder is started once
/// to know, then that is remembered. A PC that shows no screen at this
/// moment, or encodes nothing, is asked again the next time: it may by
/// then. AV1 is no longer among them once it failed in a stream.
pub fn encodable() -> Codecs {
    found().0
}

/// Those of them it encodes in HDR: with the encoder of NVIDIA alone, for
/// as long as that one is not given up.
pub fn encodable_in_hdr() -> Codecs {
    if nvenc::tried() { found().1 } else { Codecs::NONE }
}

/// Both.
fn found() -> (Codecs, Codecs) {
    static FOUND: Mutex<(Codecs, Codecs)> = Mutex::new((Codecs::NONE, Codecs::NONE));
    // Held while the encoders are started: whoever asks meanwhile waits
    // for the answer and starts none.
    let mut known = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    if known.0 != Codecs::NONE {
        return (offered(known.0), offered(known.1));
    }
    // A PC with none gets one for as long as the encoders are tried.
    let (found, _own) = screen(&TRIED);
    let device = match found {
        Ok((device, _)) => device,
        Err(error) => {
            log::info!("this PC has no screen to share: {}", error.message());
            return (Codecs::NONE, Codecs::NONE);
        }
    };
    let (mut found, mut in_hdr) = (Codecs::NONE, Codecs::NONE);
    for codec in Codec::BEST_FIRST {
        if codec == Codec::Av1 && av1() == Av1::Nothing {
            log::info!("LETO_HOST_AV1=0: AV1 is not offered");
            continue;
        }
        match Encoder::new(&device, &Wanted { codec, ..TRIED }, Depth::Eight) {
            Ok(_) => found = found.with(codec),
            Err(error) => log::info!("{error}"),
        }
    }
    // Once all of them are known the ordinary way: a card that fails at
    // more than it can has shown by then what it can.
    for codec in Codec::BEST_FIRST {
        if codec != Codec::H264
            && found.contains(codec)
            && nvenc::tried()
            && nvenc::proven(&device, (codec, true))
        {
            in_hdr = in_hdr.with(codec);
        }
    }
    log::info!("this PC encodes its screen as {found:?}, and in HDR as {in_hdr:?}");
    *known = (found, in_hdr);
    (offered(found), offered(in_hdr))
}

/// The screen to stream as `wanted`: the main one of this PC, or one made
/// for the stream when it has none, which is there while what comes with it
/// lives.
fn screen(
    wanted: &Wanted,
) -> (windows::core::Result<(ID3D11Device, IDXGIOutput1)>, Option<virtual_screen::Shown>) {
    let size = Size {
        width: wanted.width & !1,
        height: wanted.height & !1,
        fps: wanted.fps.clamp(1, 240),
    };
    let own = virtual_screen::show(size, wanted.hdr).unwrap_or_else(|why| {
        // The black picture of a screen that is not there still says that
        // the PC answers.
        log::warn!("this PC has no screen, and none could be made: {why}");
        None
    });
    let found = capture::screen(own.as_ref().map(virtual_screen::Shown::name));
    (found, own)
}

/// What the pictures cost, between two notes in the log.
struct Noted {
    since: Instant,
    pictures: u32,
    again: u32,
    took: Duration,
    longest: Duration,
}

impl Noted {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            pictures: 0,
            again: 0,
            took: Duration::ZERO,
            longest: Duration::ZERO,
        }
    }
}

/// What makes the pictures of a stream out of those of the screen.
struct Works {
    converter: Converter,
    encoder: Encoder,
    /// Pictures of brightness and colours, drawn into in turn.
    targets: Vec<Target>,
}

impl Works {
    /// For pictures as `wanted`, whose sizes are even, of `depth`.
    fn new(device: &ID3D11Device, wanted: &Wanted, depth: Depth) -> Result<Self, Error> {
        // A colour for every pixel makes pictures twice as high. Where they
        // are too high for the codec, or no encoder of the card takes them,
        // the device gets ordinary ones, and sees it by their height.
        let tall = Wanted { height: wanted.height * 2, ..*wanted };
        let mut full = None;
        if wanted.full_colour {
            if full_colour_fits(wanted.codec, wanted.width, wanted.height) {
                match Encoder::new(device, &tall, depth) {
                    Ok(encoder) if encoder.on_card() => full = Some(encoder),
                    // The processor is slow enough with half the samples.
                    Ok(encoder) => log::info!("not by {}", encoder.described()),
                    Err(error) => log::info!("{error}"),
                }
            }
            log::info!(
                "{} by {} in {}: {}",
                wanted.width,
                wanted.height,
                wanted.codec.name(),
                if full.is_some() {
                    "every pixel is sent its own colour (4:4:4)"
                } else {
                    "the card does not encode a colour for every pixel, and the pictures are \
                     ordinary ones (4:2:0)"
                }
            );
        }
        let size = (wanted.width, wanted.height);
        let converter = Converter::new(device, size, wanted.colours, depth, full.is_some())
            .map_err(|error| failed("the card does not prepare pictures for an encoder", &error))?;
        let targets = (0..TURNS)
            .map(|_| converter.target())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| failed("the card has no room for the pictures", &error))?;
        let encoder = match full {
            Some(encoder) => encoder,
            None => Encoder::new(device, wanted, depth)
                .inspect_err(|error| failing(wanted.codec, error))?,
        };
        Ok(Self { converter, encoder, targets })
    }
}

/// The main screen, captured and encoded.
pub struct Shown {
    device: ID3D11Device,
    wanted: Wanted,
    /// What the pictures are made in now.
    depth: Depth,
    viewer: Viewer,
    converter: Converter,
    encoder: Encoder,
    /// Pictures of brightness and colours, drawn into in turn.
    targets: Vec<Target>,
    turn: usize,
    /// The one the last picture of the screen is in.
    last: Option<usize>,
    /// The last picture read back to memory, for an encoder that takes it
    /// from there, and which one it is.
    planes: Vec<u8>,
    planes_of: Option<usize>,
    /// How long a picture lasts.
    lasts: Duration,
    /// No picture before this moment.
    due: Option<Instant>,
    /// When the encoder was last given a picture, and when each picture it
    /// has not answered yet was captured.
    given: Instant,
    captured: VecDeque<Instant>,
    noted: Noted,
    first: bool,
    /// A whole picture was asked for, and the encoder not yet. The first
    /// picture is one: an encoder starts with a whole picture by itself,
    /// but Apollo asks for its first all the same, and what Apollo asks of
    /// a card is what cards are known to do.
    owed: bool,
    /// The encoder refused another rate, and that was said.
    keeps_its_rate: bool,
    /// The screen made for this stream, when the PC has none.
    own: Option<virtual_screen::Shown>,
    /// When the PC was last seen to have a screen of its own. `None` when
    /// it had none to begin with: whether one could be made is known then.
    looked: Option<Instant>,
    _clock: Fine,
}

// SAFETY: the device was told to protect itself from several threads, which
// covers what is made from it, and everything else here was made in the
// multithreaded apartment, where COM lets any thread call it. A `Shown`
// takes `&mut self` for all it does, so no two threads call it at once.
unsafe impl Send for Shown {}

impl Shown {
    pub fn open(wanted: Wanted) -> Result<Self, Error> {
        priority::raise();
        let (found, own) = screen(&wanted);
        let (device, output) =
            found.map_err(|error| failed("this PC has no screen to share", &error))?;
        let captured = |hdr| {
            Viewer::new(&device, &output, hdr)
                .map_err(|error| failed("Windows does not hand over the screen", &error))
        };
        // A card that does not make pictures of ten bits after all, at this
        // size perhaps, makes ordinary ones of what Windows then hands over
        // without HDR.
        let in_hdr = if wanted.hdr {
            Self::with(&device, captured(true)?, wanted)
                .inspect_err(|error| log::warn!("{error}: the stream is without HDR"))
                .ok()
        } else {
            None
        };
        let mut shown = match in_hdr {
            Some(shown) => shown,
            None => Self::with(&device, captured(false)?, Wanted { hdr: false, ..wanted })?,
        };
        shown.looked = (own.is_none() && virtual_screen::any()).then(Instant::now);
        shown.own = own;
        Ok(shown)
    }

    fn with(device: &ID3D11Device, viewer: Viewer, wanted: Wanted) -> Result<Self, Error> {
        // Colours are kept for squares of four pixels: even sizes only.
        let wanted = Wanted {
            width: (wanted.width & !1).max(2),
            height: (wanted.height & !1).max(2),
            fps: wanted.fps.clamp(1, 240),
            ..wanted
        };
        let depth = made_in(wanted.hdr, viewer.hdr());
        let Works { converter, encoder, targets } = Works::new(device, &wanted, depth)?;
        Ok(Self {
            device: device.clone(),
            wanted,
            depth,
            viewer,
            converter,
            encoder,
            targets,
            turn: 0,
            last: None,
            planes: Vec::new(),
            planes_of: None,
            lasts: Duration::from_secs(1) / wanted.fps,
            due: None,
            given: Instant::now(),
            captured: VecDeque::new(),
            noted: Noted::new(),
            first: true,
            owed: true,
            keeps_its_rate: false,
            own: None,
            looked: None,
            _clock: clock::fine(),
        })
    }

    pub fn encoder(&self) -> String {
        self.encoder.described()
    }

    /// As [`crate::ScreenStream::set_bitrate`].
    pub fn set_bitrate(&mut self, kbps: u32) -> bool {
        let taken = self.encoder.set_bitrate(kbps);
        if taken.is_ok() {
            // For the encoder made next, should the screen change.
            self.wanted.bitrate_kbps = kbps;
        }
        if let Err(error) = &taken {
            // Said once: the device asks again and again.
            if !std::mem::replace(&mut self.keeps_its_rate, true) {
                log::warn!("the encoder keeps the rate it was started with: {error}");
            }
        }
        taken.is_ok()
    }

    pub fn next(&mut self, keyframe: bool) -> Result<Option<Shot<'_>>, Error> {
        // Whoever asks for a whole picture asks once, and takes any picture
        // for an answer: it is owed until the encoder was asked for it.
        self.owed |= keyframe;
        // A picture the encoder held back goes first.
        if self.encoder.has_one() {
            return Ok(self.shot());
        }
        let keyframe = self.owed;
        if let Some(wait) = self.due.and_then(|due| due.checked_duration_since(Instant::now())) {
            thread::sleep(wait);
        }

        // A whole picture that was asked for does not wait for the screen
        // to change. Otherwise the screen has until it is time to send the
        // same picture again.
        let patience = if keyframe && self.last.is_some() {
            Duration::ZERO
        } else {
            STILL.saturating_sub(self.given.elapsed())
        };
        let seen = self
            .viewer
            .wait(patience)
            .map_err(|error| failed("the screen is no longer handed over", &error))?;
        let captured = Instant::now();
        let again = !seen;
        let depth = made_in(self.wanted.hdr, self.viewer.hdr());
        if depth != self.depth {
            self.change_to(depth)?;
        }
        // The first picture of an encoder that was changed is whole.
        let keyframe = keyframe || self.owed;
        if again && self.looked.is_some_and(|looked| looked.elapsed() >= LOOKED_FOR_EVERY) {
            if !virtual_screen::any() {
                return Err(Error::Screen("the screen of this PC went away".to_owned()));
            }
            self.looked = Some(Instant::now());
        }
        let turn = if seen {
            let turn = self.turn;
            let (converter, target) = (&mut self.converter, &self.targets[turn]);
            // Windows has its picture back before the encoder starts.
            self.viewer
                .draw(|seen| converter.draw(&seen.read, seen.size, seen.light, target))
                .map_err(|error| failed("the card did not prepare a picture", &error))?;
            self.turn = (turn + 1) % self.targets.len();
            self.last = Some(turn);
            turn
        } else {
            match self.last {
                Some(last) if keyframe || self.given.elapsed() >= STILL => last,
                // The screen stays still and Windows hands nothing over: a
                // black picture starts the stream, which would otherwise
                // wait for the screen to change, for ever if nobody is in
                // front of it. The screen follows as soon as it changes.
                None if self.given.elapsed() >= BLACK_AFTER => {
                    log::info!(
                        "no picture of the screen {} ms after the stream began: it starts black",
                        self.given.elapsed().as_millis()
                    );
                    let turn = self.turn;
                    self.converter.blacken(&self.targets[turn]);
                    self.turn = (turn + 1) % self.targets.len();
                    self.last = Some(turn);
                    turn
                }
                _ => return Ok(None),
            }
        };

        let input = if self.encoder.on_card() {
            Input::OnCard(&self.targets[turn].texture)
        } else {
            if self.planes_of != Some(turn) || !again {
                self.converter
                    .read(&self.targets[turn], &mut self.planes)
                    .map_err(|error| failed("a picture could not be read from the card", &error))?;
                self.planes_of = Some(turn);
            }
            Input::Planes(&self.planes)
        };
        if let Err(error) = self.encoder.encode(input, keyframe) {
            if !self.encoder.overtaken() {
                failing(self.wanted.codec, &error);
            }
            return Err(error);
        }
        self.owed = false;
        self.given = captured;
        self.captured.push_back(captured);
        // A little sooner than a picture's time: the wait for the screen
        // to change then falls just before it does, and a picture is
        // taken the moment the screen shows it.
        self.due = Some(captured + self.lasts * 19 / 20);
        self.noted.again += u32::from(again);
        Ok(self.shot())
    }

    /// Makes the pictures in `depth` from now on: the screen started to
    /// show HDR, or stopped. What the encoder had is lost with it, and the
    /// next picture is whole.
    fn change_to(&mut self, depth: Depth) -> Result<(), Error> {
        log::info!(
            "the screen {} HDR: the pictures follow",
            if depth == Depth::Hdr { "shows" } else { "no longer shows" }
        );
        let Works { converter, encoder, targets } = Works::new(&self.device, &self.wanted, depth)?;
        self.converter = converter;
        self.encoder = encoder;
        self.targets = targets;
        self.depth = depth;
        self.turn = 0;
        self.last = None;
        self.planes_of = None;
        self.captured.clear();
        self.owed = true;
        Ok(())
    }

    /// The next encoded picture, if the encoder has one.
    fn shot(&mut self) -> Option<Shot<'_>> {
        if !self.encoder.has_one() {
            return None;
        }
        let took = self.captured.pop_front().map(|captured| captured.elapsed()).unwrap_or_default();
        self.note(took);
        let (keyframe, data) = self.encoder.take()?;
        Some(Shot { keyframe, data, took, hdr: self.depth == Depth::Hdr })
    }

    /// Counts a picture, and says in the log now and then what they cost.
    fn note(&mut self, took: Duration) {
        if std::mem::take(&mut self.first) {
            log::info!(
                "the first picture of the screen was encoded {:.1} ms after the card showed it",
                took.as_secs_f64() * 1000.0
            );
        }
        let noted = &mut self.noted;
        noted.pictures += 1;
        noted.took += took;
        noted.longest = noted.longest.max(took);
        if noted.since.elapsed() >= NOTED_EVERY {
            log::info!(
                "the screen: {} pictures in {:.0} s, {} of them the same again, encoded {:.1} ms \
                 after the card showed them, {:.1} ms at most",
                noted.pictures,
                noted.since.elapsed().as_secs_f64(),
                noted.again,
                noted.took.as_secs_f64() * 1000.0 / f64::from(noted.pictures.max(1)),
                noted.longest.as_secs_f64() * 1000.0
            );
            *noted = Noted::new();
        }
    }
}

/// What pictures are made in, for a device that takes HDR or not, of a
/// screen that shows it or not.
const fn made_in(takes_hdr: bool, shows_hdr: bool) -> Depth {
    match (takes_hdr, shows_hdr) {
        (false, _) => Depth::Eight,
        (true, false) => Depth::Ten,
        (true, true) => Depth::Hdr,
    }
}

fn failed(what: &str, error: &windows::core::Error) -> Error {
    Error::Screen(format!("{what}: {}", error.message()))
}

#[cfg(test)]
mod tests {
    use std::sync::MutexGuard;

    use windows::Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::{
                D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
                D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                D3D11CreateDevice, ID3D11ShaderResourceView,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_SAMPLE_DESC,
                },
                IDXGIAdapter,
            },
        },
    };

    use super::{
        nvenc::stand_in::{self, Plan},
        *,
    };
    use crate::{
        Picture, VideoDecoder,
        screen::{Standard, nals},
    };

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    /// Windows' own card made of software, which every Windows has, the
    /// runners of the pipeline too.
    pub(super) fn software_card() -> ID3D11Device {
        let mut device = None;
        // SAFETY: a device asked of Windows, with room for it.
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                // As the card of a PC is asked.
                Some(&capture::LEVELS),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("Windows makes a card of software");
        }
        let device = device.expect("the card of software");
        capture::ready(&device);
        device
    }

    /// A screen of `size` as Windows hands one over: `left` on its left
    /// half and `right` on its right half.
    fn screen(
        device: &ID3D11Device,
        size: (u32, u32),
        left: [u8; 3],
        right: [u8; 3],
    ) -> ID3D11ShaderResourceView {
        let mut pixels = Vec::with_capacity((size.0 * size.1 * 4) as usize);
        for _ in 0..size.1 {
            for x in 0..size.0 {
                let [red, green, blue] = if x < size.0 / 2 { left } else { right };
                pixels.extend([blue, green, red, 255]);
            }
        }
        of_pixels(device, size, &pixels)
    }

    /// A screen of `size` as Windows hands one over, of these pixels: blue,
    /// green, red and an opacity.
    fn of_pixels(
        device: &ID3D11Device,
        size: (u32, u32),
        pixels: &[u8],
    ) -> ID3D11ShaderResourceView {
        of_bytes(device, size, DXGI_FORMAT_B8G8R8A8_UNORM, size.0 * 4, pixels)
    }

    /// The same in `format`, with rows of `row` bytes.
    fn of_bytes(
        device: &ID3D11Device,
        size: (u32, u32),
        format: DXGI_FORMAT,
        row: u32,
        pixels: &[u8],
    ) -> ID3D11ShaderResourceView {
        let wanted = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let first = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: row,
            SysMemSlicePitch: 0,
        };
        // SAFETY: a texture described in full, with pixels that live until
        // it has them, and a way to read it.
        unsafe {
            let mut texture = None;
            device
                .CreateTexture2D(&wanted, Some(&first), Some(&mut texture))
                .expect("a texture with a screen in it");
            let mut read = None;
            device
                .CreateShaderResourceView(&texture.expect("the texture"), None, Some(&mut read))
                .expect("a way to read the screen");
            read.expect("the way to read it")
        }
    }

    /// The brightness and the two colours of the pixel `at` of `planes`,
    /// which are `size` across and down.
    fn pixel(planes: &[u8], size: (usize, usize), at: (usize, usize)) -> [u8; 3] {
        let colours = size.0 * size.1 + (at.1 / 2) * size.0 + (at.0 / 2) * 2;
        [planes[at.1 * size.0 + at.0], planes[colours], planes[colours + 1]]
    }

    fn near(found: [u8; 3], expected: [u8; 3]) -> bool {
        found.iter().zip(expected).all(|(found, expected)| found.abs_diff(expected) <= 2)
    }

    fn wanted(width: u32, height: u32) -> Wanted {
        Wanted { width, height, fps: 30, bitrate_kbps: 4000, codec: Codec::H264, ..TRIED }
    }

    #[test]
    fn the_card_writes_a_screen_as_brightness_and_colours() {
        let device = software_card();
        let shown = screen(&device, (128, 64), RED, BLUE);
        for colours in [Colours::default(), Colours { standard: Standard::Rec709, full: true }] {
            let mut converter = Converter::new(&device, (64, 32), colours, Depth::Eight, false)
                .expect("a converter");
            let target = converter.target().expect("a picture to draw into");
            converter.draw(&shown, (128, 64), false, &target).expect("the screen is drawn");
            let mut planes = Vec::new();
            converter.read(&target, &mut planes).expect("the picture is read back");
            assert_eq!(planes.len(), 64 * 32 * 3 / 2);
            let (left, right) =
                (pixel(&planes, (64, 32), (8, 8)), pixel(&planes, (64, 32), (56, 24)));
            assert!(near(left, colours.of(RED)), "{left:?} for red as {colours:?}");
            assert!(near(right, colours.of(BLUE)), "{right:?} for blue as {colours:?}");
        }
    }

    #[test]
    fn a_screen_of_another_shape_has_black_around_it() {
        let device = software_card();
        // Twice as wide as the picture is: black above and below.
        let shown = screen(&device, (128, 32), RED, RED);
        let colours = Colours::default();
        let mut converter =
            Converter::new(&device, (64, 64), colours, Depth::Eight, false).expect("a converter");
        let target = converter.target().expect("a picture to draw into");
        converter.draw(&shown, (128, 32), false, &target).expect("the screen is drawn");
        let mut planes = Vec::new();
        converter.read(&target, &mut planes).expect("the picture is read back");
        let (above, middle) =
            (pixel(&planes, (64, 64), (32, 4)), pixel(&planes, (64, 64), (32, 32)));
        assert!(near(above, colours.of([0, 0, 0])), "{above:?} above the screen");
        assert!(near(middle, colours.of(RED)), "{middle:?} in the screen");
    }

    /// What an encoder is given for a screen in HDR: white as bright as
    /// Windows shows paper on the left, and an ordinary red on the right.
    #[test]
    fn a_screen_in_hdr_is_written_in_the_steps_of_the_standard() {
        let device = software_card();
        // One, two and a half, and none, in sixteen bits.
        const ONE: u16 = 0x3C00;
        const PAPER: u16 = 0x4100;
        let (width, height) = (64u32, 32u32);
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|at| {
                if at % width < width / 2 { [PAPER, PAPER, PAPER, ONE] } else { [ONE, 0, 0, ONE] }
            })
            .flat_map(u16::to_le_bytes)
            .collect();
        let shown =
            of_bytes(&device, (width, height), DXGI_FORMAT_R16G16B16A16_FLOAT, width * 8, &pixels);
        // What BT.2100 says of light in candelas, in the colours of BT.2020.
        let expected = |light: [f32; 3]| {
            let steps = light.map(crate::hdr::step_of);
            Colours::default().hdr().rows(10).map(|[r, g, b, added]| {
                ((steps[0] * r + steps[1] * g + steps[2] * b + added) * 1023.0).round() as i32
            })
        };
        let paper = expected([200.0; 3]);
        let red = expected([0.6274 * 80.0, 0.0691 * 80.0, 0.0164 * 80.0]);
        for full in [false, true] {
            let size = (width, height);
            let made = Converter::new(&device, size, Colours::default(), Depth::Hdr, full);
            let mut converter = match made {
                Ok(converter) => converter,
                Err(error) => {
                    println!("this card of software draws no such pictures: {}", error.message());
                    return;
                }
            };
            let target = converter.target().expect("a picture to draw into");
            converter.draw(&shown, size, true, &target).expect("the screen is drawn");
            let mut planes = Vec::new();
            converter.read(&target, &mut planes).expect("the picture is read back");
            let numbers: Vec<i32> = planes
                .chunks_exact(2)
                .map(|number| {
                    let number = u16::from_le_bytes([number[0], number[1]]);
                    assert_eq!(number & 0x3F, 0, "the ten highest bits alone are used");
                    i32::from(number >> 6)
                })
                .collect();
            let rows = converter.made().1;
            assert_eq!(numbers.len(), (width * rows * 3 / 2) as usize);
            let colours = (width * (rows + 8)) as usize;
            for (column, expected) in [(8, paper), (56, red)] {
                let bright = numbers[(width * 8) as usize + column];
                let found = [bright, numbers[colours + column], numbers[colours + column + 1]];
                let near = found.iter().zip(expected).all(|(a, b)| (a - b).abs() <= 2);
                assert!(near, "{found:?} for {expected:?} at {column}, full: {full}");
            }
            // And black where the stream starts without a screen.
            converter.blacken(&target);
            converter.read(&target, &mut planes).expect("the picture is read back");
            assert_eq!(u16::from_le_bytes([planes[0], planes[1]]) >> 6, 64);
        }
    }

    /// A device that takes HDR is sent ten bits, of a screen that shows
    /// none too.
    #[test]
    fn a_device_that_takes_hdr_is_sent_ten_bits_by_the_encoder_of_nvidia() {
        let _stood_in = stand_in::in_place(Plan::WORKS);
        let asked = Wanted { codec: Codec::H265, hdr: true, ..wanted(640, 360) };
        let Some((_turn, mut shown)) = captured(asked) else { return };
        println!("made as {:?} by {}", shown.depth, shown.encoder());
        let started = Instant::now();
        loop {
            if let Some(shot) = shown.next(false).expect("the screen is captured") {
                assert!(shot.keyframe);
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no picture came");
        }
        // The screen starts to show HDR on the way, or stops: the pictures
        // follow, from a whole one on.
        if shown.depth != Depth::Eight {
            let other = if shown.depth == Depth::Hdr { Depth::Ten } else { Depth::Hdr };
            shown.change_to(other).expect("another encoder");
            assert!(shown.owed && shown.last.is_none());
            assert!(shown.encoder().contains(if other == Depth::Hdr { "HDR" } else { "ten bits" }));
        }
        drop(shown);
        assert_eq!((stand_in::told().wrong, stand_in::held()), (Vec::new(), Vec::new()));

        // Without that encoder, the pictures are ordinary ones.
        let _again = stand_in::in_place(Plan { ten: false, ..Plan::WORKS });
        // It is still the turn of this test to capture the screen.
        let shown = Shown::open(asked).expect("ordinary pictures");
        assert_eq!(shown.depth, Depth::Eight);
    }

    /// Whether a decoded pixel is the colour `expected`, as nearly as an
    /// encoder keeps colours.
    fn shows(picture: &Picture, at: (usize, usize), expected: [u8; 3]) -> bool {
        let start = (at.1 * picture.width + at.0) * 4;
        picture.rgba[start..start + 3]
            .iter()
            .zip(expected)
            .all(|(found, expected)| found.abs_diff(expected) <= 40)
    }

    #[test]
    fn what_windows_encodes_is_read_by_a_decoder() {
        let device = software_card();
        let wanted = wanted(320, 240);
        let shown = screen(&device, (320, 240), RED, BLUE);
        let mut converter =
            Converter::new(&device, (320, 240), wanted.colours, Depth::Eight, false)
                .expect("a converter");
        let target = converter.target().expect("a picture to draw into");
        converter.draw(&shown, (320, 240), false, &target).expect("the screen is drawn");
        let mut planes = Vec::new();
        converter.read(&target, &mut planes).expect("the picture is read back");

        let mut encoder =
            Encoder::new(&device, &wanted, Depth::Eight).expect("Windows encodes H.264");
        println!("encoded by {}", encoder.described());
        let mut decoder = VideoDecoder::new().expect("a decoder");
        let mut picture = Picture::default();
        let (mut pictures, mut whole, mut decoded) = (0, 0, 0);
        for number in 0..30 {
            // The first is whole, and one more is asked for on the way.
            let asked = number == 0 || number == 12;
            let input = if encoder.on_card() {
                Input::OnCard(&target.texture)
            } else {
                Input::Planes(&planes)
            };
            if number == 20 {
                // The rate changes on the way, and a decoder notices nothing.
                encoder.set_bitrate(1500).expect("another rate is taken");
            }
            encoder.encode(input, asked).expect("a picture is encoded");
            while let Some((keyframe, data)) = encoder.take() {
                assert_eq!(keyframe, nals::starts_anew(Codec::H264, data));
                if pictures == 0 {
                    assert!(keyframe, "the first picture is whole");
                    assert!(nals::says_how(Codec::H264, data), "and says how the stream is made");
                }
                pictures += 1;
                whole += u32::from(keyframe);
                if decoder.decode(data, &mut picture).expect("the picture is decoded") {
                    decoded += 1;
                }
            }
        }
        assert!(pictures >= 25, "{pictures} pictures came out of 30");
        assert!(whole >= 2, "{whole} whole pictures: the first, and the one asked for");
        assert!(decoded >= 20, "{decoded} pictures were decoded");
        assert_eq!((picture.width, picture.height), (320, 240));
        assert!(shows(&picture, (40, 120), RED), "red on the left");
        assert!(shows(&picture, (280, 120), BLUE), "blue on the right");
    }

    /// A page of small dark letters on white, `scrolled` rows down.
    fn letters(size: (usize, usize), scrolled: usize) -> Vec<u8> {
        let mut planes = Vec::with_capacity(size.0 * size.1 * 3 / 2);
        for y in scrolled..scrolled + size.1 {
            for x in 0..size.0 {
                let letter = (x / 7 * 7919 + y / 16 * 104_729).wrapping_mul(2_654_435_761);
                let within = x % 7 < 5 && (3..12).contains(&(y % 16));
                let ink = within && (letter >> ((y % 16 * 5 + x % 7) % 29)) & 3 == 0;
                planes.push(if ink { 40 } else { 235 });
            }
        }
        planes.resize(size.0 * size.1 * 3 / 2, 128);
        planes
    }

    /// Windows' own encoder left to itself stays at its coarsest once a page
    /// has scrolled, whatever is left of the rate: letters are never to be
    /// read again, as on a PC without a graphics card that encodes.
    #[test]
    fn a_page_that_stopped_scrolling_is_clear_again_from_the_processor() {
        let (width, height) = (1280, 720);
        let device = software_card();
        let asked = Wanted { fps: 60, bitrate_kbps: 10_000, ..wanted(1280, 720) };
        let mut encoder = encode::Encoder::new(&device, &asked).expect("Windows encodes H.264");
        println!("encoded by {}", encoder.described());
        if encoder.on_card() {
            return;
        }
        let mut decoder = VideoDecoder::new().expect("a decoder");
        let mut shown = crate::convert::Planes::default();
        let mut moving = 0;
        let started = Instant::now();
        // It scrolls for a second and a half, and stays for one and a half.
        for number in 0..105_usize {
            let page = letters((width, height), number.min(90) * 11);
            // At the pace of a stream: the rate is one of time.
            let due = Duration::from_millis(if number <= 90 {
                number as u64 * 17
            } else {
                1530 + (number as u64 - 90) * 100
            });
            thread::sleep(due.saturating_sub(started.elapsed()));
            encoder.encode(Input::Planes(&page), number == 0).expect("a picture is encoded");
            let mut bytes = 0;
            while let Some((_, data)) = encoder.take() {
                bytes += data.len();
                decoder.decode_planes(data, &mut shown).expect("the picture is decoded");
            }
            if (30..=90).contains(&number) {
                moving += bytes;
            }
            if number % 10 == 0 || number > 90 {
                println!("{number}: {bytes} bytes at {} ms", started.elapsed().as_millis());
            }
        }
        // A debug build may take longer than the pictures last.
        println!("{moving} bytes for a second of scrolling");
        assert!(moving < 2_600_000, "{moving} bytes a second while it scrolls");
        let page = letters((width, height), 90 * 11);
        let wrong: f64 = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| {
                let found = f64::from(shown.luma[y * shown.stride + x]);
                (found - f64::from(page[y * width + x])).powi(2)
            })
            .sum();
        let likeness = 10.0 * (255.0f64.powi(2) * (width * height) as f64 / wrong.max(1.0)).log10();
        println!("{likeness:.1} dB");
        assert!(likeness > 34.0, "the letters are still blurred: {likeness:.1} dB");
    }

    /// A screen of `size` whose columns are red and blue in turn: what
    /// ordinary pictures make one purple of.
    fn stripes(device: &ID3D11Device, size: (u32, u32)) -> ID3D11ShaderResourceView {
        let mut pixels = Vec::with_capacity((size.0 * size.1 * 4) as usize);
        for _ in 0..size.1 {
            for x in 0..size.0 {
                let [red, green, blue] = if x % 2 == 0 { RED } else { BLUE };
                pixels.extend([blue, green, red, 255]);
            }
        }
        of_pixels(device, size, &pixels)
    }

    #[test]
    fn with_a_colour_for_every_pixel_each_is_where_a_client_looks_for_it() {
        let device = software_card();
        let (width, height) = (64, 32);
        // Every pixel another colour, and every row.
        let mut screen = Vec::new();
        for y in 0..height {
            for x in 0..width {
                screen.push([(x * 4) as u8, (y * 8) as u8, ((x * 7 + y * 13) % 256) as u8]);
            }
        }
        let pixels: Vec<u8> = screen.iter().flat_map(|&[r, g, b]| [b, g, r, 255]).collect();
        let shown = of_pixels(&device, (width, height), &pixels);
        let colours = Colours::default();
        let mut converter = Converter::new(&device, (width, height), colours, Depth::Eight, true)
            .expect("a converter");
        assert_eq!(converter.made(), (width, height * 2));
        let target = converter.target().expect("a picture to draw into");
        converter.draw(&shown, (width, height), false, &target).expect("the screen is drawn");
        let mut found = Vec::new();
        converter.read(&target, &mut found).expect("the picture is read back");

        // What the layout written once in `full.rs` gives.
        let plane =
            |part: usize| -> Vec<u8> { screen.iter().map(|&rgb| colours.of(rgb)[part]).collect() };
        let mut tall = [Vec::new(), Vec::new(), Vec::new()];
        let [luma, blue, red] = &mut tall;
        let size = (width as usize, height as usize);
        assert!(crate::full::pack(size, [&plane(0), &plane(1), &plane(2)], [luma, blue, red]));
        let [luma, blue, red] = tall;
        let colour = blue.into_iter().zip(red).flat_map(|(blue, red)| [blue, red]);
        let expected: Vec<u8> = luma.into_iter().chain(colour).collect();
        assert_eq!(found.len(), expected.len());
        for (at, (found, expected)) in found.iter().zip(&expected).enumerate() {
            assert!(found.abs_diff(*expected) <= 1, "{found} for {expected} at {at}");
        }

        // A stream that starts black is black all over, and one whose
        // screen has another shape is black around it.
        converter.blacken(&target);
        converter.read(&target, &mut found).expect("the picture is read back");
        let (luma, colour) = found.split_at((width * height * 2) as usize);
        let (bright, below) = luma.split_at((width * height) as usize);
        assert!(bright.iter().all(|&value| value.abs_diff(16) <= 1));
        assert!(below.iter().chain(colour).all(|&value| value.abs_diff(128) <= 1));
        converter.draw(&shown, (width * 2, height), false, &target).expect("the screen is drawn");
        converter.read(&target, &mut found).expect("the picture is read back");
        assert!(found[0].abs_diff(16) <= 1, "{} above the screen", found[0]);
        let under = (width * (height + 1)) as usize;
        assert!(found[under].abs_diff(128) <= 1, "{} above the screen", found[under]);
    }

    #[test]
    fn stripes_of_one_pixel_keep_their_colours_through_an_encoder_and_a_decoder() {
        let device = software_card();
        let size = (320, 240);
        let shown = stripes(&device, size);
        let ordinary = Wanted { bitrate_kbps: 20_000, ..wanted(size.0, size.1) };
        let decoded = |full: bool| {
            let mut converter = Converter::new(&device, size, ordinary.colours, Depth::Eight, full)
                .expect("a converter");
            let target = converter.target().expect("a picture to draw into");
            converter.draw(&shown, size, false, &target).expect("the screen is drawn");
            let mut planes = Vec::new();
            converter.read(&target, &mut planes).expect("the picture is read back");
            let made = Wanted { height: converter.made().1, ..ordinary };
            let mut encoder =
                Encoder::new(&device, &made, Depth::Eight).expect("Windows encodes H.264");
            let mut decoder = VideoDecoder::for_full_colour(Codec::H264, size.0, size.1, 30, false)
                .expect("a decoder");
            let mut picture = Picture::default();
            for number in 0..10 {
                let input = if encoder.on_card() {
                    Input::OnCard(&target.texture)
                } else {
                    Input::Planes(&planes)
                };
                encoder.encode(input, number == 0).expect("a picture is encoded");
                while let Some((_, data)) = encoder.take() {
                    decoder.decode(data, &mut picture).expect("the picture is decoded");
                }
            }
            // An ordinary picture comes out as one, though the other was
            // asked for.
            assert_eq!((picture.width, picture.height), (320, 240));
            picture
        };
        let picture = decoded(true);
        for at in [(40, 120), (200, 31), (318, 238)] {
            assert!(shows(&picture, at, RED), "red at {at:?}");
            assert!(shows(&picture, (at.0 + 1, at.1), BLUE), "blue beside {at:?}");
        }
        let picture = decoded(false);
        assert!(!shows(&picture, (40, 120), RED), "ordinary pictures cannot");
    }

    /// The screen of this PC captured as `wanted`, after the turn of this
    /// test to capture it, which is given back last: Windows hands a screen
    /// over to a program once at a time, and the tests run side by side.
    ///
    /// A PC without a screen, or a session Windows shows nothing of, has
    /// nothing to capture: said, and not a failure. The runners of the
    /// pipeline do hand their screen over, and are held to it.
    fn captured(wanted: Wanted) -> Option<(MutexGuard<'static, ()>, Shown)> {
        static TURN: Mutex<()> = Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        match Shown::open(wanted) {
            Ok(shown) => Some((turn, shown)),
            Err(error) if std::env::var_os("CI").is_none() => {
                println!("no screen is captured here: {error}");
                None
            }
            Err(error) => panic!("no screen is captured on the pipeline: {error}"),
        }
    }

    #[test]
    fn the_screen_of_this_pc_is_encoded_where_windows_hands_one_over() {
        let Some((_turn, mut shown)) = captured(wanted(640, 360)) else { return };
        println!("the screen is encoded by {}", shown.encoder());
        // Where the pipeline has the driver for it, the screen is one Leto
        // made.
        let made = shown.own.as_ref().map(virtual_screen::Shown::name);
        println!("the screen Leto made: {made:?}");
        if std::env::var_os("LETO_HOST_VIRTUAL_SCREEN").is_some() {
            let why = || virtual_screen::show(Size { width: 640, height: 360, fps: 60 }, false);
            assert!(made.is_some(), "Leto made no screen, and asked again: {:?}", why());
        }
        let mut decoder = VideoDecoder::new().expect("a decoder");
        let mut picture = Picture::default();
        let started = Instant::now();
        let (mut pictures, mut first) = (0, true);
        while pictures < 5 && started.elapsed() < Duration::from_secs(5) {
            let Some(shot) = shown.next(first).expect("the screen is captured") else { continue };
            if first {
                assert!(shot.keyframe, "the first picture is whole");
                first = false;
            }
            decoder.decode(shot.data, &mut picture).expect("the picture is decoded");
            pictures += 1;
        }
        assert_eq!(pictures, 5, "a still screen is sent again ten times a second");
        assert_eq!((picture.width, picture.height), (640, 360));
    }

    /// The next pictures of `shown` on its device, `count` of them.
    fn goes_on(shown: &mut Shown, count: usize, size: (usize, usize)) {
        let mut decoder = VideoDecoder::new().expect("a decoder");
        let mut picture = Picture::default();
        let started = Instant::now();
        let (mut pictures, mut first) = (0, true);
        while pictures < count {
            assert!(started.elapsed() < Duration::from_secs(10), "{pictures} in ten seconds");
            let Some(shot) = shown.next(first).expect("the screen is captured") else { continue };
            // One that was held back may go before the whole one.
            if first && !shot.keyframe {
                continue;
            }
            first = false;
            decoder.decode(shot.data, &mut picture).expect("the picture is decoded");
            pictures += 1;
        }
        assert_eq!((picture.width, picture.height), size);
    }

    #[test]
    fn several_streams_watch_the_screen_at_once_each_in_its_own_size() {
        let Some((_turn, mut one)) = captured(wanted(640, 360)) else { return };
        goes_on(&mut one, 2, (640, 360));
        let screen =
            |shown: &Shown| shown.own.as_ref().map(virtual_screen::Shown::name).map(str::to_owned);
        // Another joins while the first goes on, which its thread does.
        let mut two = thread::scope(|scope| {
            let first = scope.spawn(|| goes_on(&mut one, 8, (640, 360)));
            let mut two = Shown::open(wanted(480, 320)).expect("a second stream");
            goes_on(&mut two, 8, (480, 320));
            first.join().expect("the first goes on");
            two
        });
        assert_eq!(screen(&one), screen(&two), "both watch one screen");
        // Side by side, with nobody new, and with a third.
        let mut three = Shown::open(wanted(320, 240)).expect("a third stream");
        thread::scope(|scope| {
            scope.spawn(|| goes_on(&mut one, 5, (640, 360)));
            scope.spawn(|| goes_on(&mut two, 5, (480, 320)));
            scope.spawn(|| goes_on(&mut three, 5, (320, 240)));
        });
        // The one that came first leaves, and the others go on.
        drop(one);
        goes_on(&mut two, 5, (480, 320));
        drop(two);
        goes_on(&mut three, 5, (320, 240));
        // All gone: the screen is there for the next.
        drop(three);
        let mut next = Shown::open(wanted(640, 360)).expect("a stream after them");
        goes_on(&mut next, 2, (640, 360));
    }

    /// The black screen of a PC that has none: a screen Leto made has to
    /// show what Windows puts on it. The pipeline tries it where Leto's
    /// installer put the driver in.
    #[test]
    fn the_screen_of_this_pc_shows_a_window_when_leto_made_it() {
        if std::env::var_os("LETO_HOST_VIRTUAL_SCREEN").is_none() {
            return;
        }
        let Some((_turn, mut shown)) = captured(wanted(640, 360)) else { return };
        let name = shown.own.as_ref().expect("a screen Leto made").name().to_owned();
        // A red window over all of that screen, for half a minute at most.
        let window = format!(
            "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; \
             $screen = [Windows.Forms.Screen]::AllScreens | Where-Object DeviceName -eq '{name}'; \
             $form = New-Object Windows.Forms.Form -Property @{{ FormBorderStyle = 'None'; \
             StartPosition = 'Manual'; Bounds = $screen.Bounds; TopMost = $true; \
             BackColor = 'Red' }}; \
             $timer = New-Object Windows.Forms.Timer -Property @{{ Interval = 30000 }}; \
             $timer.add_Tick({{ $form.Close() }}); $timer.Start(); [void] $form.ShowDialog()"
        );
        let mut window = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &window])
            .spawn()
            .expect("a window is asked for");
        let mut decoder = VideoDecoder::new().expect("a decoder");
        let mut picture = Picture::default();
        let started = Instant::now();
        let (mut first, mut red) = (true, false);
        while !red && started.elapsed() < Duration::from_secs(25) {
            let Some(shot) = shown.next(first).expect("the screen is captured") else { continue };
            first = false;
            decoder.decode(shot.data, &mut picture).expect("the picture is decoded");
            // The decoder may want more than one before it gives the first.
            red = picture.width == 640 && shows(&picture, (320, 180), RED);
        }
        let _ = window.kill();
        let _ = window.wait();
        assert!(red, "{name} never showed the window: {:?}", picture.rgba.get(..4));
        println!("{name}, made by Leto, showed the window after {:?}", started.elapsed());
    }

    #[test]
    fn a_whole_picture_asked_for_while_one_was_held_back_is_made_next() {
        let Some((_turn, mut shown)) = captured(wanted(640, 360)) else { return };
        let started = Instant::now();
        let within = |what: &str| {
            assert!(started.elapsed() < Duration::from_secs(10), "no {what} in ten seconds");
        };
        while shown.next(true).expect("the screen is captured").is_none() {
            within("first picture");
        }
        // Some of Windows' encoders give a picture after the next one was
        // given to them, and so have one ready when the next is asked for.
        let Encoder::Windows(encoder) = &mut shown.encoder else {
            println!("the encoder of NVIDIA holds nothing back");
            return;
        };
        encoder.hold(false, vec![0, 0, 0, 1, 0x41, 0x9A]);
        // That one goes first, though a whole picture is asked for...
        let held = shown.next(true).expect("the screen is captured").expect("the one held back");
        assert!(!held.keyframe && held.data == [0, 0, 0, 1, 0x41, 0x9A]);
        // ...which is then made without being asked for again.
        let whole = loop {
            if let Some(shot) = shown.next(false).expect("the screen is captured") {
                break shot.keyframe && nals::starts_anew(Codec::H264, shot.data);
            }
            within("picture after the one held back");
        };
        assert!(whole, "the whole picture that was asked for was forgotten");
        // And once only.
        let again = loop {
            if let Some(shot) = shown.next(false).expect("the screen is captured") {
                break shot.keyframe;
            }
            within("picture after the whole one");
        };
        assert!(!again, "a whole picture was made twice for one asked for");
    }

    // No runner has a card of NVIDIA's. In the two tests below a stand-in
    // is in the place of its driver (`nvenc/stand_in.rs`), and all that is
    // around the driver runs as on a PC that has one: the trial before a
    // stream, the stream, and what happens when the encoder fails.

    /// How often the stand-in was asked `name`.
    fn asked(name: &str) -> usize {
        stand_in::told().calls.iter().filter(|call| **call == name).count()
    }

    #[test]
    fn the_encoder_of_nvidia_is_used_once_it_proved_itself_and_left_alone_once_it_keeps_failing() {
        let device = software_card();
        let wanted = wanted(640, 360);
        let converter = Converter::new(&device, (640, 360), wanted.colours, Depth::Eight, false)
            .expect("a converter");
        let targets: Vec<_> =
            (0..TURNS).map(|_| converter.target().expect("a picture to draw into")).collect();
        let _stood_in = stand_in::in_place(Plan::WORKS);

        // It is tried with two pictures, then given those of the stream,
        // which are drawn into in turn.
        let mut encoder = Encoder::new(&device, &wanted, Depth::Eight).expect("an encoder");
        assert!(matches!(encoder, Encoder::Nvidia(_)), "{}", encoder.described());
        assert!(encoder.on_card());
        for number in 0..6 {
            encoder
                .encode(Input::OnCard(&targets[number % TURNS].texture), number == 0)
                .expect("a picture is encoded");
            let (whole, data) = encoder.take().expect("the picture is taken");
            assert_eq!(whole, number == 0, "picture {number}");
            assert_eq!(data, stand_in::h264(whole), "picture {number}");
        }
        drop(encoder);
        assert_eq!(asked("nvEncInitializeEncoder"), 2, "the trial, then the stream");
        assert_eq!(asked("nvEncEncodePicture"), 2 + 6);
        assert_eq!(asked("nvEncRegisterResource"), 1 + TURNS);

        // The next stream does not try it again.
        drop(Encoder::new(&device, &wanted, Depth::Eight).expect("an encoder"));
        assert_eq!(asked("nvEncInitializeEncoder"), 3);

        // A card that no longer says when the second picture of a stream
        // is encoded: the stream ends there, and is started again.
        stand_in::now(Plan { late: Some(1), ..Plan::WORKS });
        for failures in 0..3 {
            let mut encoder = Encoder::new(&device, &wanted, Depth::Eight).expect("an encoder");
            assert!(
                matches!(encoder, Encoder::Nvidia(_)),
                "after {failures} failures: {}",
                encoder.described()
            );
            encoder.encode(Input::OnCard(&targets[0].texture), true).expect("a first picture");
            assert!(encoder.take().is_some());
            encoder
                .encode(Input::OnCard(&targets[1].texture), false)
                .expect_err("a picture the card never said it had encoded");
        }
        // Three times, the pictures in between forgiving nothing: Windows'
        // own encoders are used from then on, whatever the driver would
        // answer now.
        stand_in::now(Plan::WORKS);
        let encoder = Encoder::new(&device, &wanted, Depth::Eight).expect("Windows encodes H.264");
        assert!(matches!(encoder, Encoder::Windows(_)), "{}", encoder.described());
        assert_eq!(asked("nvEncInitializeEncoder"), 6);
        drop(encoder);
        assert_eq!((stand_in::told().wrong, stand_in::held()), (Vec::new(), Vec::new()));
    }

    #[test]
    fn a_card_kept_busy_by_a_game_loses_neither_its_encoder_nor_av1() {
        let device = software_card();
        let wanted = Wanted { codec: Codec::Av1, ..wanted(640, 360) };
        let converter = Converter::new(&device, (640, 360), wanted.colours, Depth::Eight, false)
            .expect("a converter");
        let target = converter.target().expect("a picture to draw into");
        // Late once the stream has run for a while, more often than an
        // encoder may fail.
        let late = nvenc::SETTLED;
        let _stood_in = stand_in::in_place(Plan { late: Some(late), ..Plan::WORKS });
        for time in 0..4 {
            let mut encoder = Encoder::new(&device, &wanted, Depth::Eight).expect("an encoder");
            assert!(matches!(encoder, Encoder::Nvidia(_)), "{}", encoder.described());
            for number in 0..late {
                encoder
                    .encode(Input::OnCard(&target.texture), number == 0)
                    .expect("a picture is encoded");
                assert!(encoder.take().is_some());
            }
            assert!(!encoder.overtaken());
            encoder.encode(Input::OnCard(&target.texture), false).expect_err("a late picture");
            assert!(encoder.overtaken(), "time {time}");
        }
        assert!(nvenc::tried(), "the encoder of NVIDIA is still used");
    }

    #[test]
    fn a_colour_for_every_pixel_goes_through_the_encoder_of_nvidia_twice_as_high() {
        let _stood_in = stand_in::in_place(Plan::WORKS);
        for codec in [Codec::Av1, Codec::H265, Codec::H264] {
            let asked = Wanted { codec, full_colour: true, ..wanted(640, 360) };
            let Some((_turn, mut shown)) = captured(asked) else { return };
            assert!(shown.encoder().starts_with("NVIDIA's own encoder"), "{}", shown.encoder());
            assert_eq!(shown.converter.made(), (640, 720), "{}", codec.name());
            let started = Instant::now();
            while shown.next(false).expect("the screen is captured").is_none() {
                assert!(started.elapsed() < Duration::from_secs(10), "no picture came");
            }
        }
        // Too high for H.264 that way: an ordinary picture is made.
        let asked = Wanted { full_colour: true, ..wanted(2560, 2160) };
        let Some((_turn, shown)) = captured(asked) else { return };
        assert_eq!(shown.converter.made(), (2560, 2160));
    }

    #[test]
    fn the_screen_of_this_pc_goes_through_the_encoder_of_nvidia() {
        let _stood_in = stand_in::in_place(Plan::WORKS);
        let Some((_turn, mut shown)) = captured(wanted(640, 360)) else { return };
        assert!(
            shown.encoder().starts_with("NVIDIA's own encoder, NVENC (H.264"),
            "{}",
            shown.encoder()
        );
        // Nobody asks for the first picture to be whole, and one is asked
        // for on the way.
        let started = Instant::now();
        let mut whole = Vec::new();
        while whole.len() < 6 && started.elapsed() < Duration::from_secs(10) {
            let ask = whole.len() == 4;
            let Some(shot) = shown.next(ask).expect("the screen is captured") else { continue };
            assert_eq!(shot.data, stand_in::h264(shot.keyframe), "picture {}", whole.len());
            whole.push(shot.keyframe);
        }
        assert_eq!(whole, [true, false, false, false, true, false]);
        drop(shown);

        // After the two pictures of the trial, the driver was given those
        // of the stream: the first asked whole, as Apollo asks its first,
        // and the one asked for on the way; each numbered, and each one of
        // the few that are drawn into in turn.
        let told = stand_in::told();
        assert_eq!(asked("nvEncInitializeEncoder"), 2, "the trial, then the stream");
        let given = &told.given[2..];
        assert_eq!(given.iter().map(|given| given.whole).collect::<Vec<_>>(), whole);
        assert!(given.iter().map(|given| given.number).eq(0..6), "{given:?}");
        assert!(given.iter().all(|given| given.shown < TURNS), "{given:?}");
        assert_eq!((told.wrong, stand_in::held()), (Vec::new(), Vec::new()));
    }

    #[test]
    fn av1_is_encoded_by_nvidia_alone_unless_the_environment_says_otherwise() {
        assert_eq!(Av1::said(None), Av1::Nvidia);
        assert_eq!(Av1::said(Some(OsStr::new("0"))), Av1::Nothing);
        assert_eq!(Av1::said(Some(OsStr::new("1"))), Av1::Anything);

        // Asked of a card of NVIDIA, it is that card's own encoder.
        let device = software_card();
        let wanted = Wanted { codec: Codec::Av1, ..wanted(640, 360) };
        let _stood_in = stand_in::in_place(Plan::WORKS);
        let encoder = Encoder::new(&device, &wanted, Depth::Eight).expect("an encoder");
        assert!(matches!(encoder, Encoder::Nvidia(_)), "{}", encoder.described());
        drop(encoder);

        // One that no longer starts leaves it to nobody.
        stand_in::now(Plan { refuses: Some("nvEncInitializeEncoder"), ..Plan::WORKS });
        let error = Encoder::new(&device, &wanted, Depth::Eight).err().expect("no encoder of AV1");
        assert!(error.to_string().contains("AV1 is encoded by NVIDIA"), "{error}");
    }

    #[test]
    fn av1_that_fails_in_a_stream_is_offered_no_more() {
        let every = Codecs::of(Codec::Av1).with(Codec::H265).with(Codec::H264);
        // A card that no longer says when the sixth picture is encoded.
        let _stood_in = stand_in::in_place(Plan { late: Some(5), ..Plan::WORKS });
        let av1 = Wanted { codec: Codec::Av1, ..wanted(640, 360) };
        let Some((_turn, mut shown)) = captured(av1) else { return };
        assert_eq!(offered(every), every, "nothing failed yet");
        let started = Instant::now();
        let mut pictures = 0;
        let error = loop {
            match shown.next(false) {
                Ok(shot) => pictures += u32::from(shot.is_some()),
                Err(error) => break error,
            }
            assert!(started.elapsed() < Duration::from_secs(20), "it never failed");
        };
        assert_eq!(pictures, 5);
        println!("{error}");
        assert_eq!(offered(every), every.without(Codec::Av1), "the next best is");
    }
}
