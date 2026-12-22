//! Reading a QR code, from the camera of this device or from a picture:
//! the one of a WireGuard file, as the WireGuard app and the servers that
//! make such files show them, and the one a PC shared by Leto shows to pair
//! a device.
//!
//! The first holds the whole file, text as written: `[Interface]` with its
//! private key, then `[Peer]`. The second is in `leto_core::invite`. What
//! either holds never shows in a log.

use std::{
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
};

use leto_core::invite::Invitation;

/// Pictures wider or taller than this are halved until they are not: a QR
/// code that fills a good part of the picture still reads, and a smaller
/// picture reads sooner.
const LARGEST_SIDE: usize = 1280;

/// Said of a picture without a code.
const NONE_FOUND: &str = "Leto found no QR code it could read in this picture.";

/// What a look at a picture found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The text of a WireGuard file.
    WireGuard(String),
    /// What a PC shows to pair a device.
    Invitation(Box<Invitation>),
    /// A QR code that holds something else.
    Other,
}

/// A picture in shades of grey, one byte a pixel, row after row.
pub struct Grey {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Grey {
    /// The picture of the camera as the window has it.
    pub fn of_colors(image: &egui::ColorImage) -> Self {
        let [width, height] = image.size;
        let pixels =
            image.pixels.iter().map(|color| luma(color.r(), color.g(), color.b())).collect();
        Self { width, height, pixels }.small_enough()
    }

    /// Halves the picture until no side is larger than [`LARGEST_SIDE`].
    fn small_enough(mut self) -> Self {
        while self.width.max(self.height) > LARGEST_SIDE {
            let Some(half) = self.halved() else { break };
            self = half;
        }
        self
    }

    /// The picture at half its width and height, each pixel the mean of
    /// four: `None` when it is too small for that.
    fn halved(&self) -> Option<Self> {
        if self.width < 2 || self.height < 2 {
            return None;
        }
        let (width, height) = (self.width / 2, self.height / 2);
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let at = |dx: usize, dy: usize| {
                    u16::from(self.pixels[(2 * y + dy) * self.width + 2 * x + dx])
                };
                let sum = at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1);
                pixels.push((sum / 4) as u8);
            }
        }
        Some(Self { width, height, pixels })
    }
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000) as u8
}

/// Looks for a QR code in `grey`: `None` when there is none it can read.
///
/// A webcam's picture is never quite sharp, the less so for a code held
/// close to it: the edges of the squares in its corners are soft. A reader
/// that wants them crisp, as rqrr did, sees no code at all there. ZXing's
/// way finds it, and reads it mirrored or turned. A picture that gives
/// nothing is tried once more at half its size, where a blur is half as
/// wide.
pub fn read(grey: &Grey) -> Option<Found> {
    if grey.width == 0 || grey.height == 0 || grey.pixels.len() < grey.width * grey.height {
        return None;
    }
    read_once(grey).or_else(|| {
        let half = grey.halved()?;
        read_once(&half)
    })
}

fn read_once(grey: &Grey) -> Option<Found> {
    let (Ok(width), Ok(height)) = (u32::try_from(grey.width), u32::try_from(grey.height)) else {
        return None;
    };
    let pixels = grey.pixels[..grey.width * grey.height].to_vec();
    // A reader that breaks on an odd picture must not take the camera's
    // thread, nor the window, with it.
    let text = std::panic::catch_unwind(move || {
        let mut hints = rxing::DecodeHints { TryHarder: Some(true), ..Default::default() };
        rxing::helpers::detect_in_luma_with_hints(
            pixels,
            width,
            height,
            Some(rxing::BarcodeFormat::QR_CODE),
            &mut hints,
        )
        .ok()
        .map(|found| found.getText().to_owned())
    })
    .ok()??;
    Some(if let Ok(invitation) = text.parse() {
        Found::Invitation(Box::new(invitation))
    } else if is_wireguard(&text) {
        Found::WireGuard(text)
    } else {
        Found::Other
    })
}

/// The text is a WireGuard file, as far as one can tell without trying it:
/// the engine says what is wrong with one that only looks like it.
fn is_wireguard(text: &str) -> bool {
    text.lines().any(|line| line.trim().eq_ignore_ascii_case("[interface]"))
}

/// The file is a picture, by its name: what a person drops on the window
/// is either a WireGuard file or a picture of its code.
pub fn is_picture(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| {
        ["png", "jpg", "jpeg"].iter().any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Reads the QR code of the picture at `path`, if it shows one. Says why the
/// picture itself cannot be read, in words for the person.
pub fn read_picture(path: &Path) -> Result<Option<Found>, String> {
    let picture = image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.decode().ok())
        .ok_or_else(|| "Leto could not open this picture.".to_owned())?;
    let picture = picture.to_luma8();
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let grey = Grey { width, height, pixels: picture.into_raw() }.small_enough();
    Ok(read(&grey))
}

/// The text of a WireGuard file found, or why there is none, in words for
/// the person.
pub fn explain(found: Option<Found>) -> Result<String, String> {
    match found {
        Some(Found::WireGuard(text)) => Ok(text),
        Some(Found::Invitation(_)) => {
            Err("This QR code pairs a PC. Scan it from \u{201c}Add a PC\u{201d}.".to_owned())
        }
        Some(Found::Other) => Err("This QR code holds no WireGuard file.".to_owned()),
        None => Err(NONE_FOUND.to_owned()),
    }
}

/// The invitation of a PC found, or why there is none, in words for the
/// person.
pub fn invitation(found: Option<Found>) -> Result<Invitation, String> {
    match found {
        Some(Found::Invitation(invitation)) => Ok(*invitation),
        Some(Found::WireGuard(_)) => Err("This QR code holds a WireGuard file. Scan it in the \
                                          settings, under WireGuard tunnel."
            .to_owned()),
        Some(Found::Other) => Err("This QR code is not one of a PC. On the PC, in Leto, open \
                                   \u{201c}Pair a device\u{201d}."
            .to_owned()),
        None => Err(NONE_FOUND.to_owned()),
    }
}

/// Reads the pictures of a camera on a thread of its own, one at a time:
/// a picture that comes while one is read is left out, and the camera
/// never waits.
pub struct Scanner {
    pictures: SyncSender<Grey>,
    found: Receiver<Option<Found>>,
    /// A picture is being read.
    reading: bool,
}

impl Scanner {
    pub fn new(news: impl Fn() + Send + 'static) -> Self {
        let (pictures, taken) = mpsc::sync_channel::<Grey>(1);
        let (tell, found) = mpsc::channel();
        let reader = move || {
            for grey in taken {
                if tell.send(read(&grey)).is_err() {
                    break;
                }
                news();
            }
        };
        if let Err(error) = thread::Builder::new().name("leto-qr".to_owned()).spawn(reader) {
            log::warn!("no thread to read QR codes on: {error}");
        }
        Self { pictures, found, reading: false }
    }

    /// Hands the reader `picture`, unless it is still at the one before.
    pub fn offer(&mut self, picture: &egui::ColorImage) {
        if !self.reading && self.pictures.try_send(Grey::of_colors(picture)).is_ok() {
            self.reading = true;
        }
    }

    /// What the last picture read holds, once it is read.
    pub fn take(&mut self) -> Option<Found> {
        match self.found.try_recv() {
            Ok(found) => {
                self.reading = false;
                found
            }
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use qrcode::{EcLevel, QrCode};

    use super::*;

    const FILE: &str = "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\n\
                        Address = 10.8.0.5/24\nDNS = 1.1.1.1\n\n[Peer]\n\
                        PublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\n\
                        PresharedKey = 4y3QYM3FnQGpSU5lP6y6eY0SXbKu5RfOePdtaN1M8tc=\n\
                        AllowedIPs = 0.0.0.0/0, ::/0\nPersistentKeepalive = 25\n\
                        Endpoint = home.example.org:51820\n";

    /// The code of `text` drawn as a camera would see it: `module` pixels
    /// a square, at (`left`, `top`) of a grey picture of `width` by
    /// `height`, with some noise.
    fn photo(
        text: &str,
        module: usize,
        left: usize,
        top: usize,
        size: [usize; 2],
    ) -> egui::ColorImage {
        let code =
            QrCode::with_error_correction_level(text, EcLevel::M).expect("the text fits a code");
        let modules = code.width();
        let colors = code.to_colors();
        let [width, height] = size;
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let inside = x >= left && y >= top;
                let (mx, my) = ((x.wrapping_sub(left)) / module, (y.wrapping_sub(top)) / module);
                let dark = inside
                    && mx < modules
                    && my < modules
                    && colors[my * modules + mx] == qrcode::Color::Dark;
                // A paper that is not quite white, a print not quite black.
                let noise = ((x * 7 + y * 13) % 23) as u8;
                let level = if dark { 30 + noise } else { 200 + noise };
                pixels.push(egui::Color32::from_rgb(level, level, level.saturating_sub(10)));
            }
        }
        egui::ColorImage::new(size, pixels)
    }

    #[test]
    fn a_wireguard_file_is_read_from_the_picture_of_its_code() {
        let picture = photo(FILE, 6, 300, 80, [1280, 720]);
        let found = read(&Grey::of_colors(&picture));
        assert_eq!(found, Some(Found::WireGuard(FILE.to_owned())));
    }

    /// `picture` as a webcam sees a code held close to it: soft, each
    /// pixel the mean of those up to `reach` away, and maybe mirrored.
    fn soft(picture: &egui::ColorImage, reach: usize, mirrored: bool) -> egui::ColorImage {
        let [width, height] = picture.size;
        let grey: Vec<u32> = picture.pixels.iter().map(|color| u32::from(color.r())).collect();
        // Twice a box: close to the blur of a lens out of focus.
        let mut blurred = grey;
        for _ in 0..2 {
            let mut across = vec![0; width * height];
            for y in 0..height {
                for x in 0..width {
                    let (from, to) = (x.saturating_sub(reach), (x + reach).min(width - 1));
                    let sum: u32 = (from..=to).map(|x| blurred[y * width + x]).sum();
                    across[y * width + x] = sum / (to - from + 1) as u32;
                }
            }
            for y in 0..height {
                for x in 0..width {
                    let (from, to) = (y.saturating_sub(reach), (y + reach).min(height - 1));
                    let sum: u32 = (from..=to).map(|y| across[y * width + x]).sum();
                    blurred[y * width + x] = sum / (to - from + 1) as u32;
                }
            }
        }
        let pixels = (0..width * height)
            .map(|at| {
                let (x, y) = (at % width, at / width);
                let x = if mirrored { width - 1 - x } else { x };
                let level = blurred[y * width + x] as u8;
                egui::Color32::from_rgb(level, level, level)
            })
            .collect();
        egui::ColorImage::new(picture.size, pixels)
    }

    #[test]
    fn a_soft_webcam_picture_of_the_code_still_reads() {
        // What Armand saw: the camera shows the code in the frame, and
        // nothing happens. rqrr found no code in any of these.
        let sharp = photo(FILE, 7, 340, 60, [1280, 720]);
        for (reach, mirrored) in [(1, false), (2, false), (3, false), (2, true)] {
            let picture = soft(&sharp, reach, mirrored);
            assert_eq!(
                read(&Grey::of_colors(&picture)),
                Some(Found::WireGuard(FILE.to_owned())),
                "blurred {reach} pixels, mirrored: {mirrored}"
            );
        }
    }

    #[test]
    fn a_large_picture_is_made_smaller_and_still_reads() {
        let picture = photo(FILE, 12, 900, 400, [3000, 2200]);
        let grey = Grey::of_colors(&picture);
        assert!(grey.width <= LARGEST_SIDE && grey.height <= LARGEST_SIDE);
        assert_eq!(read(&grey), Some(Found::WireGuard(FILE.to_owned())));
    }

    #[test]
    fn another_code_or_none_is_told_apart() {
        let link = photo("https://leto.re", 8, 100, 100, [640, 480]);
        assert_eq!(read(&Grey::of_colors(&link)), Some(Found::Other));
        assert!(
            explain(Some(Found::Other))
                .expect_err("another code is no file")
                .contains("no WireGuard file")
        );
        assert!(invitation(Some(Found::Other)).is_err_and(|why| why.contains("not one of a PC")));
        let file = Some(Found::WireGuard(FILE.to_owned()));
        assert!(invitation(file).is_err_and(|why| why.contains("WireGuard tunnel")));
        let blank = egui::ColorImage::new([640, 480], vec![egui::Color32::WHITE; 640 * 480]);
        assert_eq!(read(&Grey::of_colors(&blank)), None);
        assert!(explain(None).is_err());
    }

    #[test]
    fn a_picture_file_of_the_code_is_read() {
        let folder = std::env::temp_dir().join(format!("leto-qr-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder to write in");
        let code = QrCode::new(FILE).expect("the file fits a code");
        let modules = code.width();
        let colors = code.to_colors();
        let (module, margin) = (5, 20);
        let side = (modules * module + 2 * margin) as u32;
        let picture = image::GrayImage::from_fn(side, side, |x, y| {
            let (x, y) = (x as usize, y as usize);
            let inside = (margin..margin + modules * module).contains(&x)
                && (margin..margin + modules * module).contains(&y);
            let dark = inside
                && colors[(y - margin) / module * modules + (x - margin) / module]
                    == qrcode::Color::Dark;
            image::Luma([if dark { 0 } else { 255 }])
        });
        let path = folder.join("wireguard.png");
        picture.save(&path).expect("the picture is written");
        assert!(is_picture(&path));
        assert!(!is_picture(&folder.join("wg0.conf")));
        assert_eq!(read_picture(&path), Ok(Some(Found::WireGuard(FILE.to_owned()))));

        let text = folder.join("not-a-picture.png");
        std::fs::write(&text, "[Interface]").expect("the file is written");
        assert!(read_picture(&text).is_err());
        std::fs::remove_dir_all(&folder).expect("the folder goes");
    }

    #[test]
    fn the_scanner_reads_on_its_own_thread_one_picture_at_a_time() {
        let mut scanner = Scanner::new(|| {});
        let picture = photo(FILE, 6, 300, 80, [1280, 720]);
        scanner.offer(&picture);
        // Still at the first: this one is left out.
        scanner.offer(&picture);
        let start = Instant::now();
        let found = loop {
            if let Some(found) = scanner.take() {
                break found;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "the scanner never answered");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(found, Found::WireGuard(FILE.to_owned()));
        // Free again for the next.
        scanner.offer(&egui::ColorImage::new([64, 64], vec![egui::Color32::WHITE; 64 * 64]));
        assert!(scanner.reading);
    }
}
