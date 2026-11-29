//! The screen of a Windows PC, captured and encoded on its graphics card.
//!
//! Three steps, each in a file of its own: Windows hands over the picture
//! the card shows (`capture.rs`), the card draws it as brightness and
//! colours at the size asked for (`convert.rs`), and an encoder takes it
//! from there: the one of an NVIDIA card, spoken to itself (`nvenc.rs`),
//! and otherwise one of Media Foundation (`encode.rs`). With the encoder
//! of the card the picture never leaves it. With Microsoft's encoder, on
//! the processor, it is read back to memory first.

use std::{
    collections::VecDeque,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use leto_core::engine::{Codec, Codecs};
use leto_system::clock::{self, Fine};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use self::{
    capture::Capture,
    convert::{Converter, Target},
    encode::Input,
};
use crate::{
    Error,
    screen::{Colours, Shot, Wanted},
};

mod capture;
mod convert;
mod encode;
mod nvenc;

/// What encodes the pictures of one stream: the card of NVIDIA spoken to
/// itself where there is one, as Apollo does, and otherwise what Windows
/// has for the card or for the processor.
enum Encoder {
    Nvidia(nvenc::Encoder),
    Windows(encode::Encoder),
}

impl Encoder {
    fn new(device: &ID3D11Device, wanted: &Wanted) -> Result<Self, Error> {
        // Only once the card was seen to encode two pictures that way.
        if nvenc::tried() && nvenc::proven(device, wanted.codec) {
            match nvenc::Encoder::new(device, wanted) {
                Ok(encoder) => return Ok(Self::Nvidia(encoder)),
                Err(error) => log::warn!("{error}: Windows' own encoders are tried instead"),
            }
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

    fn encode(&mut self, input: Input<'_>, whole: bool) -> Result<(), Error> {
        match self {
            Self::Nvidia(encoder) => {
                let encoded = encoder.encode(input, whole);
                nvenc::note(encoded.is_ok());
                encoded
            }
            Self::Windows(encoder) => encoder.encode(input, whole),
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

/// A screen that stays the same is sent again this often: a device that
/// gets nothing cannot tell a still screen from a lost PC.
const STILL: Duration = Duration::from_millis(100);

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
};

/// The codecs this PC encodes its screen in. Each encoder is started once
/// to know, then that is remembered.
pub fn encodable() -> Codecs {
    static FOUND: OnceLock<Codecs> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let device = match capture::main_screen() {
            Ok((device, _)) => device,
            Err(error) => {
                log::info!("this PC has no screen to share: {}", error.message());
                return Codecs::NONE;
            }
        };
        let mut found = Codecs::NONE;
        for codec in Codec::BEST_FIRST {
            // AV1 has not been tried from a real card yet: only when asked.
            if codec == Codec::Av1 && std::env::var_os("LETO_HOST_AV1").is_none() {
                continue;
            }
            match Encoder::new(&device, &Wanted { codec, ..TRIED }) {
                Ok(_) => found = found.with(codec),
                Err(error) => log::info!("{error}"),
            }
        }
        log::info!("this PC encodes its screen as {found:?}");
        found
    })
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

/// The main screen, captured and encoded.
pub struct Shown {
    capture: Capture,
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
    _clock: Fine,
}

// SAFETY: the device was told to protect itself from several threads, which
// covers what is made from it, and everything else here was made in the
// multithreaded apartment, where COM lets any thread call it. A `Shown`
// takes `&mut self` for all it does, so no two threads call it at once.
unsafe impl Send for Shown {}

impl Shown {
    pub fn open(wanted: Wanted) -> Result<Self, Error> {
        let (device, output) = capture::main_screen()
            .map_err(|error| failed("this PC has no screen to share", &error))?;
        let capture = Capture::new(&device, &output)
            .map_err(|error| failed("Windows does not hand over the screen", &error))?;
        Self::with(&device, capture, wanted)
    }

    fn with(device: &ID3D11Device, capture: Capture, wanted: Wanted) -> Result<Self, Error> {
        // Colours are kept for squares of four pixels: even sizes only.
        let wanted = Wanted {
            width: (wanted.width & !1).max(2),
            height: (wanted.height & !1).max(2),
            fps: wanted.fps.clamp(1, 240),
            ..wanted
        };
        let converter = Converter::new(device, (wanted.width, wanted.height), wanted.colours)
            .map_err(|error| failed("the card does not prepare pictures for an encoder", &error))?;
        let targets = (0..TURNS)
            .map(|_| converter.target())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| failed("the card has no room for the pictures", &error))?;
        let encoder = Encoder::new(device, &wanted)?;
        Ok(Self {
            capture,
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
            _clock: clock::fine(),
        })
    }

    pub fn encoder(&self) -> String {
        self.encoder.described()
    }

    pub fn next(&mut self, keyframe: bool) -> Result<Option<Shot<'_>>, Error> {
        // A picture the encoder held back goes first.
        if self.encoder.has_one() {
            return Ok(self.shot());
        }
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
            .capture
            .next(patience)
            .map_err(|error| failed("the screen is no longer handed over", &error))?;
        let captured = Instant::now();
        let again = seen.is_none();
        let turn = match seen {
            Some(seen) => {
                let turn = self.turn;
                let drawn = self.converter.draw(&seen.read, seen.size, &self.targets[turn]);
                drop(seen);
                // Windows has its picture back before the encoder starts.
                self.capture.release();
                drawn.map_err(|error| failed("the card did not prepare a picture", &error))?;
                self.turn = (turn + 1) % self.targets.len();
                self.last = Some(turn);
                turn
            }
            None => match self.last {
                Some(last) if keyframe || self.given.elapsed() >= STILL => last,
                _ => return Ok(None),
            },
        };

        if self.encoder.on_card() {
            self.encoder.encode(Input::OnCard(&self.targets[turn].texture), keyframe)?;
        } else {
            if self.planes_of != Some(turn) || !again {
                self.converter
                    .read(&self.targets[turn], &mut self.planes)
                    .map_err(|error| failed("a picture could not be read from the card", &error))?;
                self.planes_of = Some(turn);
            }
            self.encoder.encode(Input::Planes(&self.planes), keyframe)?;
        }
        self.given = captured;
        self.captured.push_back(captured);
        // A little sooner than a picture's time: the wait for the screen
        // to change then falls just before it does, and a picture is
        // taken the moment the screen shows it.
        self.due = Some(captured + self.lasts * 19 / 20);
        self.noted.again += u32::from(again);
        Ok(self.shot())
    }

    /// The next encoded picture, if the encoder has one.
    fn shot(&mut self) -> Option<Shot<'_>> {
        if !self.encoder.has_one() {
            return None;
        }
        let took = self.captured.pop_front().map(|captured| captured.elapsed()).unwrap_or_default();
        self.note(took);
        let (keyframe, data) = self.encoder.take()?;
        Some(Shot { keyframe, data, took })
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

fn failed(what: &str, error: &windows::core::Error) -> Error {
    Error::Screen(format!("{what}: {}", error.message()))
}

#[cfg(test)]
mod tests {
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
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIAdapter,
            },
        },
    };

    use super::*;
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
                None,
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
        let wanted = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let first = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: size.0 * 4,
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
            let mut converter = Converter::new(&device, (64, 32), colours).expect("a converter");
            let target = converter.target().expect("a picture to draw into");
            converter.draw(&shown, (128, 64), &target).expect("the screen is drawn");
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
        let mut converter = Converter::new(&device, (64, 64), colours).expect("a converter");
        let target = converter.target().expect("a picture to draw into");
        converter.draw(&shown, (128, 32), &target).expect("the screen is drawn");
        let mut planes = Vec::new();
        converter.read(&target, &mut planes).expect("the picture is read back");
        let (above, middle) =
            (pixel(&planes, (64, 64), (32, 4)), pixel(&planes, (64, 64), (32, 32)));
        assert!(near(above, colours.of([0, 0, 0])), "{above:?} above the screen");
        assert!(near(middle, colours.of(RED)), "{middle:?} in the screen");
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
            Converter::new(&device, (320, 240), wanted.colours).expect("a converter");
        let target = converter.target().expect("a picture to draw into");
        converter.draw(&shown, (320, 240), &target).expect("the screen is drawn");
        let mut planes = Vec::new();
        converter.read(&target, &mut planes).expect("the picture is read back");

        let mut encoder = Encoder::new(&device, &wanted).expect("Windows encodes H.264");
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

    #[test]
    fn the_screen_of_this_pc_is_encoded_where_windows_hands_one_over() {
        // A PC without a screen, or a session Windows shows nothing of,
        // has nothing to capture: said, and not a failure. The runners of
        // the pipeline do hand their screen over, and are held to it.
        let mut shown = match Shown::open(wanted(640, 360)) {
            Ok(shown) => shown,
            Err(error) if std::env::var_os("CI").is_none() => {
                println!("no screen is captured here: {error}");
                return;
            }
            Err(error) => panic!("no screen is captured on the pipeline: {error}"),
        };
        println!("the screen is encoded by {}", shown.encoder());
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
}
