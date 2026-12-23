//! The camera a device sends, handed to the apps of this PC as the virtual
//! camera of OBS Studio.

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use leto_system::vcam::{Feed, Refused};
use serde::{Deserialize, Serialize};

use crate::camera::{CameraReport, Cameras, Seen};

/// How often a new picture is looked for: far more often than a
/// camera sends them, and next to no work when there is none.
const LOOK: Duration = Duration::from_millis(4);

/// How often the virtual camera is asked for again once it was refused.
const ASK_AGAIN: Duration = Duration::from_secs(2);

/// How long a camera may take to give its first picture before the log says
/// that something is wrong. A client sends a picture that decodes on its own
/// every two seconds.
const FIRST_PICTURE: Duration = Duration::from_secs(5);

/// Whether the apps of this PC see the camera that is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Given {
    /// As the virtual camera of OBS.
    Yes,
    /// OBS writes to its virtual camera itself.
    Taken,
    /// Not on this system, or Windows refused.
    No,
}

/// The thread that hands the pictures over, for as long as this lives.
pub struct Handing {
    stop: Arc<AtomicBool>,
    given: Arc<Mutex<Given>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Handing {
    /// Starts handing what arrives in `cameras` to the virtual camera.
    /// On its own thread: the window draws nothing while it is put
    /// away, and the apps want their pictures all the same.
    pub fn start(cameras: Arc<Cameras>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let given = Arc::new(Mutex::new(Given::No));
        let spawned = thread::Builder::new().name("camera to apps".to_owned()).spawn({
            let (stop, given) = (Arc::clone(&stop), Arc::clone(&given));
            move || hand(&cameras, &stop, &given)
        });
        let thread = spawned
            .inspect_err(|error| {
                log::warn!("the camera is not handed to the apps of this PC: {error}");
            })
            .ok();
        Self { stop, given, thread }
    }

    pub fn given(&self) -> Given {
        *self.given.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Handing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // It looks every few milliseconds, and holds the port of the
        // camera until then: a host that starts again at once needs it.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn hand(cameras: &Cameras, stop: &AtomicBool, given: &Mutex<Given>) {
    let started = Instant::now();
    let mut feed: Option<Feed> = None;
    let mut refused: Option<Instant> = None;
    let mut handed = 0;
    let mut arriving = Arriving::default();
    let mut said: Option<Given> = None;
    let mut say = |now: Given| {
        *given.lock().unwrap_or_else(PoisonError::into_inner) = now;
        if said.replace(now) != Some(now) {
            log::info!("the apps of this PC see the camera that is sent: {now:?}");
        }
    };
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(LOOK);
        let report = cameras.report();
        arriving.note(&report, Instant::now());
        if !report.open {
            // The virtual camera shows its own card again.
            feed = None;
            continue;
        }
        if report.pictures == handed {
            continue;
        }
        let Some(seen) = cameras.seen() else { continue };
        handed = report.pictures;
        // Even on both sides, as NV12 needs.
        let (width, height) = (seen.width & !1, seen.height & !1);
        let size = (width as u32, height as u32);
        if feed.as_ref().is_some_and(|feed| feed.size() != size) {
            feed = None;
        }
        if feed.is_none() && refused.is_none_or(|at| at.elapsed() >= ASK_AGAIN) {
            let pace = report.asked.map_or(30, |(_, _, pace)| pace.max(1));
            match Feed::open(size.0, size.1, 10_000_000 / u64::from(pace)) {
                Ok(opened) => {
                    feed = Some(opened);
                    refused = None;
                    say(Given::Yes);
                }
                Err(why) => {
                    refused = Some(Instant::now());
                    say(if why == Refused::Taken { Given::Taken } else { Given::No });
                }
            }
        }
        if let Some(feed) = &mut feed {
            let (luma, chroma) = nv12(&seen, width, height);
            let time = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            feed.write(&luma, &chroma, time);
        }
    }
}

/// What the log was told of the camera that is being sent.
#[derive(Default)]
struct Arriving {
    /// When it was first seen, while none of its pictures arrived.
    waiting: Option<Instant>,
    open: bool,
    /// It was said that no picture arrives.
    warned: bool,
}

impl Arriving {
    /// Says in the log that a camera is sent, that its first picture arrived,
    /// or that none does: without it, a camera nobody sees leaves no trace.
    fn note(&mut self, report: &CameraReport, now: Instant) {
        if !report.open {
            *self = Self::default();
            return;
        }
        if !self.open {
            *self = Self { waiting: Some(now), open: true, warned: false };
            let (width, height, pace) = report.asked.unwrap_or_default();
            log::info!("a device sends its camera: {width} by {height}, {pace} pictures a second");
        }
        let Some(since) = self.waiting else { return };
        if report.pictures > 0 {
            self.waiting = None;
            log::info!("the first picture of the device's camera arrived");
        } else if !self.warned && now.duration_since(since) >= FIRST_PICTURE {
            self.warned = true;
            log::warn!(
                "no picture of the device's camera can be shown: {} packets arrived, {} of them \
                 refused, and {} pictures lost a piece",
                report.packets,
                report.refused,
                report.lost
            );
        }
    }
}

/// The top left `width` by `height` of a picture, both even, as NV12:
/// how bright each pixel is, then the colour of every four, in the
/// narrow range video uses. High definition has its own weights.
fn nv12(seen: &Seen, width: usize, height: usize) -> (Vec<u8>, Vec<u8>) {
    // Weights of red, green and blue, in 1/65536: BT.709 from 720
    // lines up, BT.601 under. Narrow range: 16 to 235 and 16 to 240.
    let ([yr, yg, yb], [ur, ug, ub], [vr, vg, vb]) = if height >= 720 {
        ([11_966, 40_254, 4_064], [-6_596, -22_189, 28_784], [28_784, -26_145, -2_639])
    } else {
        ([16_829, 33_039, 6_416], [-9_714, -19_070, 28_784], [28_784, -24_103, -4_681])
    };
    let pixel = |x: usize, y: usize| {
        let at = (y * seen.width + x) * 4;
        let rgb = &seen.rgba[at..at + 3];
        [i32::from(rgb[0]), i32::from(rgb[1]), i32::from(rgb[2])]
    };
    // Within 0 to 255 once clamped.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = |value: i32| value.clamp(0, 255) as u8;
    let mut luma = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let [r, g, b] = pixel(x, y);
            luma.push(byte(16 + ((yr * r + yg * g + yb * b + 32_768) >> 16)));
        }
    }
    let mut chroma = Vec::with_capacity(width * height / 2);
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            // The four pixels that share a colour, added up.
            let mut sum = [0; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let [r, g, b] = pixel(x + dx, y + dy);
                sum = [sum[0] + r, sum[1] + g, sum[2] + b];
            }
            let [r, g, b] = sum;
            chroma.push(byte(128 + ((ur * r + ug * g + ub * b + 131_072) >> 18)));
            chroma.push(byte(128 + ((vr * r + vg * g + vb * b + 131_072) >> 18)));
        }
    }
    (luma, chroma)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_whose_pictures_never_arrive_is_said_once() {
        let mut arriving = Arriving::default();
        let start = Instant::now();
        let mut report = CameraReport { open: true, ..CameraReport::default() };
        arriving.note(&report, start);
        assert!(arriving.open && !arriving.warned);
        arriving.note(&report, start + FIRST_PICTURE);
        assert!(arriving.warned);
        // It may still arrive, and another camera starts anew.
        report.pictures = 1;
        arriving.note(&report, start + FIRST_PICTURE);
        assert!(arriving.waiting.is_none());
        report.open = false;
        arriving.note(&report, start + FIRST_PICTURE);
        assert!(!arriving.open && !arriving.warned);
    }

    #[test]
    fn a_picture_becomes_nv12_in_the_narrow_range() {
        // White, black, red and grey, two pixels wide and two high each.
        let colours = [[255, 255, 255], [0, 0, 0], [255, 0, 0], [128, 128, 128]];
        let mut rgba = Vec::new();
        for _row in 0..2 {
            for colour in colours {
                for _ in 0..2 {
                    rgba.extend_from_slice(&[colour[0], colour[1], colour[2], 255]);
                }
            }
        }
        let seen = Seen { width: 8, height: 2, rgba };
        let (luma, chroma) = nv12(&seen, 8, 2);
        assert_eq!(luma.len(), 16);
        assert_eq!(chroma.len(), 8);
        // BT.601, as for every picture under 720 lines.
        assert_eq!(&luma[..8], &[235, 235, 16, 16, 81, 81, 126, 126]);
        assert_eq!(chroma, [128, 128, 128, 128, 90, 240, 128, 128]);
    }
}
