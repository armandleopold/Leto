//! What becomes of the camera and the microphone a device sends, on this
//! PC: they are handed to its apps, Teams among them, for as long as
//! [`Received`] lives. The same beside an Apollo and when Leto streams this
//! PC itself, in the app or in its service.
//!
//! The camera goes to the virtual camera of OBS Studio
//! (`leto_system::vcam`), and the microphone plays on a virtual cable
//! (`leto_media::cable`). A PC without a cable takes no microphone.

mod apps;
mod voice;

use std::{sync::Arc, time::Duration};

pub use apps::Given;
use serde::{Deserialize, Serialize};

use crate::camera::Cameras;

/// A microphone that sent something this lately is being sent.
const TALKING: Duration = Duration::from_secs(1);

/// The camera and the microphone of a device, handed to the apps of this
/// PC.
pub struct Received {
    handing: apps::Handing,
    voicing: voice::Voicing,
}

impl Received {
    /// Hands over what arrives in `cameras`. `cable` is the sound output
    /// the person chose for a microphone, or `None` for the first virtual
    /// cable Leto knows.
    pub fn start(cameras: &Arc<Cameras>, cable: Option<String>) -> Self {
        Self {
            handing: apps::Handing::start(Arc::clone(cameras)),
            voicing: voice::Voicing::start(cameras, cable),
        }
    }

    /// Plays a microphone on this sound output from now on, or on the first
    /// virtual cable Leto knows with `None`.
    pub fn choose_cable(&self, output: Option<&str>) {
        self.voicing.choose(output);
    }

    /// How it goes, for whoever shows it.
    pub fn report(&self, cameras: &Cameras) -> Report {
        let (camera, voice) = (cameras.report(), cameras.voice_report());
        let talking = voice.open && voice.heard.is_some_and(|heard| heard.elapsed() < TALKING);
        Report {
            camera: camera.open.then_some(Camera {
                size: camera.size,
                pictures: camera.pictures,
                lost: camera.lost,
            }),
            given: self.handing.given(),
            heard_as: self.voicing.heard_as(),
            // Between 0 and 1, so it fits.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            level: talking.then(|| (self.voicing.level().clamp(0.0, 1.0) * 100.0) as u8),
            cable: self.voicing.chosen(),
            outputs: self.voicing.outputs(),
        }
    }
}

/// What arrives of a camera and a microphone, and where the apps of this
/// PC find them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The camera that is being sent, while one is.
    pub camera: Option<Camera>,
    /// Whether the apps see it.
    pub given: Given,
    /// The name of the microphone the apps of this PC pick. `None` while
    /// this PC has no virtual cable, and takes no microphone.
    pub heard_as: Option<String>,
    /// How loud the microphone that is being sent is, from 0 to 100, while
    /// one is.
    pub level: Option<u8>,
    /// The sound output the person chose for it.
    pub cable: Option<String>,
    /// The sound outputs of this PC, to choose from.
    pub outputs: Vec<String>,
}

/// A camera that is being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Camera {
    /// The size of its last picture, once one arrived.
    pub size: Option<(usize, usize)>,
    /// How many pictures arrived, and how many were lost on the way.
    pub pictures: u64,
    pub lost: u64,
}
