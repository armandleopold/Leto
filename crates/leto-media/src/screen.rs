//! The screen of this PC, encoded for a device that watches it.
//!
//! This is the other side of [`crate::VideoDecoder`]: what a shared PC does
//! with its own screen. The pictures never leave the graphics card until
//! they are encoded: the card that shows the screen hands each picture
//! over as it shows it, turns it into brightness and colours at the size
//! the device asked for, and encodes it. What comes out is H.264, H.265 or
//! AV1 as a client of Sunshine or Apollo takes it.
//!
//! Only Windows shares its screen for now: see `screen/windows.rs`.

use std::time::Duration;

use leto_core::engine::{Codec, Codecs};

use crate::Error;

#[cfg_attr(not(windows), allow(dead_code))]
mod nals;
#[cfg_attr(not(windows), allow(dead_code))]
mod steer;
// Direct3D and Media Foundation are C interfaces.
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

/// Which numbers turn red, green and blue into brightness and colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Standard {
    /// BT.601, what pictures below high definition are written in, and what
    /// Leto asks for.
    #[default]
    Rec601,
    /// BT.709, of high definition.
    Rec709,
    /// BT.2020, of screens with more colours, whose pictures take ten bits
    /// for each number: what HDR is written in.
    Rec2020,
}

/// How many levels each number of a picture has, and what they stand for.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Depth {
    /// Eight bits for each number, as nearly all video.
    #[default]
    Eight,
    /// Ten bits, of an ordinary screen: what a device that asked for HDR
    /// is given while the screen shows none.
    Ten,
    /// Ten bits in HDR: how bright each point is, in the steps of
    /// SMPTE ST 2084 ("PQ"), and the colours of BT.2020.
    Hdr,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Depth {
    pub const fn bits(self) -> u32 {
        match self {
            Self::Eight => 8,
            Self::Ten | Self::Hdr => 10,
        }
    }
}

/// How a device wants the colours of the pictures written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Colours {
    pub standard: Standard,
    /// Brightness and colours use every value of a byte, where video keeps
    /// to 16 to 235 and 16 to 240.
    pub full: bool,
}

impl Colours {
    /// What a client of Sunshine writes in `encoderCscMode`: the standard,
    /// then one bit for the whole range.
    ///
    /// A device that asks for BT.2020 is given BT.709, and told so in the
    /// stream: BT.2020 goes with HDR, whose colours are those of
    /// [`Self::hdr`] whatever was asked.
    pub const fn from_csc_mode(mode: u32) -> Self {
        let standard = match mode >> 1 {
            1 | 2 => Standard::Rec709,
            _ => Standard::Rec601,
        };
        Self { standard, full: mode & 1 == 1 }
    }

    /// The colours of HDR, over the range this device asked for.
    #[must_use]
    pub const fn hdr(self) -> Self {
        Self { standard: Standard::Rec2020, full: self.full }
    }

    /// Three rows, for brightness and the two colours: how much of red, of
    /// green and of blue goes into each, and what is added, with everything
    /// counted from 0 to 1, the highest of the levels `bits` bits have.
    pub fn rows(self, bits: u32) -> [[f32; 4]; 3] {
        let (red, blue) = match self.standard {
            Standard::Rec601 => (0.299, 0.114),
            Standard::Rec709 => (0.2126, 0.0722),
            Standard::Rec2020 => (0.2627, 0.0593),
        };
        let green = 1.0 - red - blue;
        // How wide brightness and colours spread, and where brightness
        // starts.
        // With more bits there are as many levels between two of those
        // that eight bits have.
        let highest = ((1u32 << bits) - 1) as f32;
        let level = (1u32 << (bits - 8)) as f32 / highest;
        let (bright, coloured, black) =
            if self.full { (1.0, 1.0, 0.0) } else { (219.0 * level, 224.0 * level, 16.0 * level) };
        // A colour is how far blue, or red, is from brightness, brought
        // between minus a half and a half.
        let towards_blue = coloured / (2.0 * (1.0 - blue));
        let towards_red = coloured / (2.0 * (1.0 - red));
        let middle = 128.0 * level;
        [
            [red * bright, green * bright, blue * bright, black],
            [-red * towards_blue, -green * towards_blue, (1.0 - blue) * towards_blue, middle],
            [(1.0 - red) * towards_red, -green * towards_red, -blue * towards_red, middle],
        ]
    }

    /// Brightness and the two colours of a pixel, as bytes.
    pub fn of(self, rgb: [u8; 3]) -> [u8; 3] {
        let [red, green, blue] = rgb.map(|part| f32::from(part) / 255.0);
        self.rows(8)
            .map(|[r, g, b, added]| ((red * r + green * g + blue * b + added) * 255.0).round())
            .map(|value| value.clamp(0.0, 255.0) as u8)
    }
}

/// Where a screen of `screen` pixels goes in a picture of `picture`
/// pixels: as large as fits, in the middle, on even pixels so that the
/// colours fall on whole squares. Left, top, width and height.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn fitted(screen: (u32, u32), picture: (u32, u32)) -> (u32, u32, u32, u32) {
    let (across, down) = (u64::from(screen.0.max(1)), u64::from(screen.1.max(1)));
    let (width, height) = (u64::from(picture.0), u64::from(picture.1));
    // As wide as the picture, unless that makes it too tall.
    let (fits_across, fits_down) = if width * down <= height * across {
        (width, (width * down + across / 2) / across)
    } else {
        ((height * across + down / 2) / down, height)
    };
    let even = |length: u64, most: u64| ((length + 1) & !1).clamp(2, most.max(2)) as u32;
    let (fits_across, fits_down) = (even(fits_across, width), even(fits_down, height));
    let left = (picture.0.saturating_sub(fits_across) / 2) & !1;
    let top = (picture.1.saturating_sub(fits_down) / 2) & !1;
    (left, top, fits_across, fits_down)
}

/// What a device asked of the pictures of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    pub width: u32,
    pub height: u32,
    /// Pictures a second, at most.
    pub fps: u32,
    /// Kilobits a second for the pictures themselves.
    pub bitrate_kbps: u32,
    pub codec: Codec,
    pub colours: Colours,
    /// A colour for every pixel, in pictures twice as high as `height` (see
    /// [`crate::full`]). Where the codec or the encoder takes none that
    /// high, ordinary pictures are made instead.
    pub full_colour: bool,
    /// The device takes pictures of ten bits, and shows HDR: it is sent
    /// both while the screen shows HDR. A PC whose encoder makes no such
    /// pictures sends ordinary ones.
    pub hdr: bool,
}

/// One picture of the screen, encoded.
#[derive(Debug, Clone, Copy)]
pub struct Shot<'a> {
    /// A picture that is whole by itself: a decoder can start with it.
    pub keyframe: bool,
    pub data: &'a [u8],
    /// From the moment the card handed the picture over to the moment it
    /// was encoded.
    pub took: Duration,
    /// The picture is in HDR.
    pub hdr: bool,
}

/// The screen of this PC, as a stream of encoded pictures.
///
/// It is used by one thread at a time, which may not be the one that
/// opened it.
pub struct ScreenStream {
    #[cfg(windows)]
    inner: windows::Shown,
}

impl ScreenStream {
    /// The codecs this PC encodes its screen in. Empty where it shares no
    /// screen. Looked for until a screen is there, then remembered: it
    /// starts each encoder, which can take a second.
    pub fn encodable() -> Codecs {
        #[cfg(windows)]
        return windows::encodable();
        #[cfg(not(windows))]
        Codecs::NONE
    }

    /// Those of [`Self::encodable`] this PC encodes in HDR.
    pub fn encodable_in_hdr() -> Codecs {
        #[cfg(windows)]
        return windows::encodable_in_hdr();
        #[cfg(not(windows))]
        Codecs::NONE
    }

    /// Starts capturing the main screen and encoding it as `wanted`.
    pub fn open(wanted: Wanted) -> Result<Self, Error> {
        #[cfg(windows)]
        return windows::Shown::open(wanted).map(|inner| Self { inner });
        #[cfg(not(windows))]
        {
            let _ = wanted;
            Err(Error::Screen("only Windows shares its screen for now".to_owned()))
        }
    }

    /// The next picture, once it is due: no sooner than a picture's time
    /// after the one before, and then as soon as the screen changes. A
    /// screen that stays the same is sent again ten times a second.
    /// `keyframe` asks for a picture that is whole by itself. `None` when
    /// there is no picture to send this time, which lasts a tenth of a
    /// second at most.
    pub fn next(&mut self, keyframe: bool) -> Result<Option<Shot<'_>>, Error> {
        #[cfg(windows)]
        return self.inner.next(keyframe);
        #[cfg(not(windows))]
        {
            let _ = keyframe;
            Err(Error::Screen("only Windows shares its screen for now".to_owned()))
        }
    }

    /// Gives the pictures `kbps` kilobits a second from the next one on,
    /// without starting anything again: no picture is lost, and none has to
    /// be whole. Says whether the encoder took it; one that does not goes
    /// on at the rate it had.
    pub fn set_bitrate(&mut self, kbps: u32) -> bool {
        #[cfg(windows)]
        return self.inner.set_bitrate(kbps);
        #[cfg(not(windows))]
        {
            let _ = kbps;
            false
        }
    }

    /// What encodes the pictures, in words for a person: the name of the
    /// encoder, and whether it is the graphics card's.
    pub fn encoder(&self) -> String {
        #[cfg(windows)]
        return self.inner.encoder();
        #[cfg(not(windows))]
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_black_and_the_colours_land_where_video_puts_them() {
        let video = Colours::default();
        assert_eq!(video.of([255, 255, 255]), [235, 128, 128]);
        assert_eq!(video.of([0, 0, 0]), [16, 128, 128]);
        // The numbers every table of BT.601 gives for pure colours.
        assert_eq!(video.of([255, 0, 0]), [81, 90, 240]);
        assert_eq!(video.of([0, 0, 255]), [41, 240, 110]);
        assert_eq!(video.of([0, 255, 0]), [145, 54, 34]);

        let whole = Colours { standard: Standard::Rec709, full: true };
        assert_eq!(whole.of([255, 255, 255]), [255, 128, 128]);
        assert_eq!(whole.of([0, 0, 0]), [0, 128, 128]);
        assert_eq!(whole.of([255, 0, 0]), [54, 99, 255]);
    }

    #[test]
    fn with_ten_bits_the_same_colours_land_four_times_as_high() {
        for colours in [Colours::default(), Colours::default().hdr()] {
            let [bright, blue, red] = colours.rows(10);
            let white = |row: [f32; 4]| ((row[0] + row[1] + row[2] + row[3]) * 1023.0).round();
            assert_eq!((white(bright), white(blue), white(red)), (940.0, 512.0, 512.0));
            assert_eq!((bright[3] * 1023.0).round(), 64.0);
            assert_eq!(((red[0] + red[3]) * 1023.0).round(), 960.0);
        }
        assert_eq!(Colours::default().hdr().standard, Standard::Rec2020);
        assert_eq!((Depth::Eight.bits(), Depth::Ten.bits(), Depth::Hdr.bits()), (8, 10, 10));
    }

    #[test]
    fn what_a_client_writes_says_the_standard_and_the_range() {
        assert_eq!(Colours::from_csc_mode(0), Colours::default());
        assert_eq!(Colours::from_csc_mode(1), Colours { standard: Standard::Rec601, full: true });
        assert_eq!(Colours::from_csc_mode(2), Colours { standard: Standard::Rec709, full: false });
        // BT.2020 is for pictures of ten bits: BT.709 is given in its place.
        assert_eq!(Colours::from_csc_mode(4), Colours { standard: Standard::Rec709, full: false });
        assert_eq!(Colours::from_csc_mode(5), Colours { standard: Standard::Rec709, full: true });
    }

    #[test]
    fn a_screen_of_the_same_shape_fills_the_picture() {
        assert_eq!(fitted((1920, 1080), (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(fitted((3840, 2160), (1280, 720)), (0, 0, 1280, 720));
        assert_eq!(fitted((1280, 720), (2560, 1440)), (0, 0, 2560, 1440));
    }

    #[test]
    fn a_screen_of_another_shape_is_fitted_in_the_middle_on_even_pixels() {
        // Wider than the picture: black above and below.
        assert_eq!(fitted((3440, 1440), (1920, 1080)), (0, 138, 1920, 804));
        // Taller: black on both sides.
        assert_eq!(fitted((1920, 1200), (1920, 1080)), (96, 0, 1728, 1080));
        // Nothing odd, and nothing outside, whatever the sizes.
        for screen in [(1366, 768), (1, 1), (5000, 3), (3, 5000), (1919, 1079)] {
            for picture in [(1280, 720), (2, 2), (854, 480), (1920, 1080)] {
                let (left, top, width, height) = fitted(screen, picture);
                assert!(left % 2 == 0 && top % 2 == 0 && width % 2 == 0 && height % 2 == 0);
                assert!(width >= 2 && height >= 2);
                assert!(left + width <= picture.0 && top + height <= picture.1, "{screen:?}");
            }
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_system_that_shares_no_screen_says_so() {
        assert_eq!(ScreenStream::encodable(), Codecs::NONE);
        let wanted = Wanted {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 10_000,
            codec: Codec::H264,
            colours: Colours::default(),
            full_colour: false,
            hdr: false,
        };
        assert_eq!(ScreenStream::encodable_in_hdr(), Codecs::NONE);
        assert!(ScreenStream::open(wanted).is_err());
    }
}
