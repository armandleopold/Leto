//! The microphone a device sends, played where the apps of this PC hear a
//! microphone: a virtual cable, which the PC has to have.

use std::{
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use leto_media::{
    VoiceCoding,
    cable::{self, Cable, Found},
};
use leto_return::voice::{Coding, Frame};

use crate::camera::Cameras;

fn coding(coding: Coding) -> VoiceCoding {
    match coding {
        Coding::Opus => VoiceCoding::Opus,
        Coding::Pcm => VoiceCoding::Pcm,
    }
}

/// The name of a sound output to play the microphone on, for a cable
/// Leto does not know and for trying this out where there is none.
const CABLE: &str = "LETO_CABLE";

/// How long without a frame before the meter falls back to nothing.
const QUIET: Duration = Duration::from_millis(200);

/// How often a virtual cable is looked for while this PC has none, or
/// lost the one it had: the person may be installing one.
const SEEK_EVERY: Duration = Duration::from_secs(5);

/// What the thread tells whoever draws.
#[derive(Default)]
struct Told {
    /// The cable the microphone plays on, while there is one.
    cable: Mutex<Option<Found>>,
    /// How loud the last frame was, as the bits of an `f32`.
    level: AtomicU32,
    stop: AtomicBool,
    /// The sound output the person chose for it: `None` for the first
    /// cable Leto knows.
    chosen: Mutex<Option<String>>,
    /// The sound outputs of this PC, as last looked at.
    outputs: Mutex<Vec<String>>,
}

impl Told {
    fn chosen(&self) -> Option<String> {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// A thread that plays what arrives of a microphone into a virtual
/// cable, for as long as this lives. The PC takes a microphone while
/// it has such a cable.
pub struct Voicing {
    told: Arc<Told>,
}

impl Voicing {
    /// `chosen` is the sound output the person chose, if any.
    pub fn start(cameras: &Arc<Cameras>, chosen: Option<String>) -> Self {
        let told = Arc::new(Told { chosen: Mutex::new(chosen), ..Told::default() });
        let spawned = thread::Builder::new().name("microphone to apps".to_owned()).spawn({
            // Not kept by this thread, which can take a moment to end:
            // the port of the microphone goes with the host.
            let (told, cameras) = (Arc::clone(&told), Arc::downgrade(cameras));
            move || run(&cameras, &told)
        });
        if let Err(error) = spawned {
            log::warn!("no thread for the microphone: {error}");
        }
        Self { told }
    }

    /// The name of the microphone the apps of this PC pick, while this
    /// PC has a cable.
    pub fn heard_as(&self) -> Option<String> {
        let cable = self.told.cable.lock().unwrap_or_else(PoisonError::into_inner);
        cable.as_ref().map(|cable| cable.microphone.clone())
    }

    /// Plays on this sound output from now on, or on the first cable
    /// Leto knows with `None`.
    pub fn choose(&self, output: Option<&str>) {
        let mut chosen = self.told.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        if chosen.as_deref() != output {
            *chosen = output.map(str::to_owned);
        }
    }

    /// The sound output the person chose for it, as last told.
    pub fn chosen(&self) -> Option<String> {
        self.told.chosen()
    }

    /// The sound outputs of this PC, as last looked at.
    pub fn outputs(&self) -> Vec<String> {
        self.told.outputs.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// How loud the microphone is at this moment, from 0 to 1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.told.level.load(Ordering::Relaxed))
    }
}

impl Drop for Voicing {
    fn drop(&mut self) {
        self.told.stop.store(true, Ordering::SeqCst);
    }
}

fn run(cameras: &Weak<Cameras>, told: &Told) {
    let stopped = || told.stop.load(Ordering::SeqCst);
    let tell = |cable: Option<Found>| {
        *told.cable.lock().unwrap_or_else(PoisonError::into_inner) = cable;
    };
    // What was looked through the last time nothing was found, said
    // once in the log: the names Windows gives are what tells why.
    let mut reported: Option<(Option<String>, Vec<String>)> = None;
    while !stopped() {
        let outputs = leto_media::speakers();
        *told.outputs.lock().unwrap_or_else(PoisonError::into_inner) = outputs.clone();
        let chosen_now = told.chosen();
        let chosen = chosen_now.clone().or_else(|| std::env::var(CABLE).ok());
        let found = match &chosen {
            Some(output) => cable::named(output),
            None => cable::among(&outputs),
        };
        if found.is_none() {
            let looked = (chosen.clone(), outputs.clone());
            if reported.as_ref() != Some(&looked) {
                match &chosen {
                    Some(output) => log::warn!(
                        "no microphone for the apps of this PC: the chosen sound output \
                         \"{output}\" is not among {outputs:?}"
                    ),
                    None => log::warn!(
                        "no microphone for the apps of this PC: no virtual cable Leto \
                         knows among the sound outputs {outputs:?}"
                    ),
                }
                reported = Some(looked);
            }
        } else {
            reported = None;
        }
        // Opened here: on some systems a sound output stays on the
        // thread that opened it.
        let opened = found.and_then(|found| match Cable::open(&found.output) {
            Ok(cable) => Some((found, cable)),
            Err(error) => {
                log::warn!("the cable for the microphone did not open: {error}");
                None
            }
        });
        if let Some((found, mut cable)) = opened {
            log::info!("a device's microphone plays on \"{}\"", found.output);
            tell(Some(found));
            // From here on the PC takes a microphone, until `frames`
            // goes.
            let Some(frames) = cameras.upgrade().map(|cameras| cameras.hear()) else { return };
            play(&frames, &mut cable, told);
            tell(None);
            told.level.store(0, Ordering::Relaxed);
        }
        let sought = Instant::now();
        while !stopped() && sought.elapsed() < SEEK_EVERY && told.chosen() == chosen_now {
            thread::sleep(QUIET);
        }
    }
}

/// Plays what arrives until the cable is gone or nobody wants it.
/// Another output chosen meanwhile ends it too, for that one to open.
fn play(frames: &Receiver<Frame>, cable: &mut Cable, told: &Told) {
    let chosen = told.chosen();
    while !told.stop.load(Ordering::SeqCst) && told.chosen() == chosen {
        let loud = match frames.recv_timeout(QUIET) {
            Ok(frame) => match cable.play(coding(frame.coding), &frame.data) {
                Some(loud) => loud,
                None => {
                    log::warn!("the cable for the microphone is gone");
                    return;
                }
            },
            Err(RecvTimeoutError::Timeout) => 0.0,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        told.level.store(loud.to_bits(), Ordering::Relaxed);
    }
}
