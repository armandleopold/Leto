//! The backend of the desktop app: the client engine on worker threads.

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use leto_client::{
    CameraSettings, Client, Service, Shell, StreamSettings,
    engine::{self, Codecs, Decodable, FULL_COLOUR_PIXEL_RATE, ImageFile, full_colour_keeps_pace},
    input::Input,
    service::{explain, sentence},
};
use leto_media::{
    Camera, CameraFeed, Carrier, Encoded, Feeding, Limits, Microphone, Sending, Speaker,
    VoiceCoding,
};
use leto_system::permission::Need;

use super::{
    Chime, DeviceNames, Door, Filming, Pace, Picture, Seen, Unavailable, decode_cover, gamepad,
    leave::{Answer, Leave},
    pads::{self, Press},
    stream::{Outlet, Screen, Sound},
};
use crate::{
    settings::DeviceChoices,
    state::{Event, Request},
    stats::Counts,
};

pub struct Backend {
    /// The engine at work for this window, or why it could not start.
    service: Result<Arc<Service<Desk>>, String>,
    events: mpsc::Receiver<Event>,
    ctx: egui::Context,
    /// The camera and the microphone while the person tries them out.
    tried: RefCell<Tried>,
    /// The person's leave for each use of the camera and the microphone.
    leaves: RefCell<Leaves>,
    /// The person has A and B change places on the gamepads, and X and Y.
    swapped: Arc<AtomicBool>,
    /// What the gamepads pressed outside a stream, for the screens.
    presses: Arc<Mutex<Vec<Press>>>,
    /// The camera, microphone and speakers the person chose.
    chosen: Arc<Mutex<DeviceChoices>>,
    /// The microphones and sound outputs of this device, as last looked at.
    names: Arc<Mutex<DeviceNames>>,
    /// They are being looked at.
    looking: Arc<AtomicBool>,
    /// The test sound of the sound output.
    chime: Arc<Mutex<Chime>>,
}

/// The camera and the microphone of this device, tried out with no PC
/// involved: what they capture goes to the window and nowhere else.
#[derive(Default)]
struct Tried {
    /// The camera, and the choice it was opened for.
    camera: Option<(Camera, Option<String>)>,
    /// The picture the camera's pixels are taken into.
    picture: leto_media::Picture,
    /// The microphone, and the choice it was opened for.
    microphone: Option<(Microphone, Option<String>)>,
}

struct Leaves {
    microphone: Leave,
    camera: Leave,
    tried_microphone: Leave,
    tried_camera: Leave,
}

impl Default for Leaves {
    fn default() -> Self {
        Self {
            microphone: Leave::new(Need::Microphone),
            camera: Leave::new(Need::Camera),
            tried_microphone: Leave::new(Need::Microphone),
            tried_camera: Leave::new(Need::Camera),
        }
    }
}

/// The rate the test sound is made at.
const CHIME_RATE: u32 = 48_000;
/// How far ahead of what is heard the test sound is handed to the output,
/// which keeps little waiting and drops what is too far ahead.
const CHIME_LEAD: Duration = Duration::from_millis(40);

/// The test sound: two soft notes going up, in stereo.
fn chime() -> Vec<f32> {
    let rate = CHIME_RATE as f32;
    let length = (rate * 0.7) as usize;
    let mut samples = Vec::with_capacity(length * 2);
    for at in 0..length {
        let time = at as f32 / rate;
        let (pitch, start) = if time < 0.25 { (660.0, 0.0) } else { (880.0, 0.25) };
        // Each note fades in quickly and out slowly, so neither clicks.
        let since = time - start;
        let envelope = (since / 0.01).min(1.0) * (-since * 6.0).exp() * 0.25;
        let value = (std::f32::consts::TAU * pitch * time).sin() * envelope;
        samples.extend([value, value]);
    }
    samples
}

/// A lock that a thread which panicked holding it does not spoil.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Plays the test sound on the sound output named `speakers`, or the
/// default one, at the pace it is heard. Says why it cannot, in words for
/// the person.
fn play_chime(speakers: Option<&str>) -> Result<(), String> {
    // An output that stops as it opens is opened again: PulseAudio's does
    // every other time, through ALSA, and plays the time after.
    for _ in 0..3 {
        let mut speaker =
            Speaker::open(CHIME_RATE, 2, speakers).map_err(|error| sentence(&error.to_string()))?;
        if chimed(&mut speaker) {
            return Ok(());
        }
        log::info!("the sound output stopped during the test sound");
    }
    Err("The sound output stopped while the test sound played.".to_owned())
}

/// Hands the test sound to `speaker` at the pace it is heard. `false` when
/// the output stopped before the end: the person did not hear it all.
fn chimed(speaker: &mut Speaker) -> bool {
    let start = Instant::now();
    // 10 ms at a time, in stereo.
    let piece = CHIME_RATE as usize / 100 * 2;
    for (index, samples) in chime().chunks(piece).enumerate() {
        let due = start + Duration::from_millis(10 * index as u64);
        if let Some(early) = due.checked_duration_since(Instant::now() + CHIME_LEAD) {
            std::thread::sleep(early);
        }
        if speaker.is_lost() {
            return false;
        }
        speaker.play(samples);
    }
    // What still waits plays out before the output closes.
    std::thread::sleep(CHIME_LEAD + Duration::from_millis(200));
    !speaker.is_lost()
}

/// Set to `card` in the environment, the camera is a test card: for trying
/// the app on a device that has none. Set to the path of a picture, it is
/// that picture for as long as the camera looks for a QR code.
const CAMERA: &str = "LETO_CAMERA";

/// Whether the camera is the test card.
impl Backend {
    /// Whether the window has the focus, which a question of the system
    /// takes while it shows.
    fn focused(&self) -> bool {
        self.ctx.input(|input| input.focused)
    }
}

fn is_card() -> bool {
    std::env::var_os(CAMERA).is_some_and(|camera| camera == "card")
}

/// The picture that stands for what the camera sees, when there is one.
fn made_up() -> Option<Seen> {
    let path = std::env::var_os(CAMERA).filter(|_| !is_card())?;
    let picture = image::open(path).ok()?.to_rgba8();
    let size = [picture.width() as usize, picture.height() as usize];
    Some(Seen { picture: egui::ColorImage::from_rgba_unmultiplied(size, &picture), size })
}

/// The camera that looks for a QR code: on a phone the first on its back,
/// which the person points at the code while they see the screen.
#[cfg(target_os = "android")]
fn scanning_camera(chosen: Option<String>) -> Option<String> {
    let names = leto_system::camera::names().unwrap_or_default();
    names.into_iter().find(|name| name.starts_with("Back camera")).or(chosen)
}

/// Elsewhere the one the person chose: a computer has its camera on the
/// side of its screen, whichever it is.
#[cfg(not(target_os = "android"))]
const fn scanning_camera(chosen: Option<String>) -> Option<String> {
    chosen
}

/// What the engine works for on the desktop: this window.
struct Desk {
    events: mpsc::Sender<Event>,
    ctx: egui::Context,
    /// Where the stream on screen leaves its pictures.
    outlet: Mutex<Arc<Outlet>>,
    voice: Mutex<Voice>,
    film: Mutex<Film>,
    /// The person lets the graphics card decode the pictures.
    hardware: AtomicBool,
    /// The camera, microphone and speakers the person chose.
    chosen: Arc<Mutex<DeviceChoices>>,
}

/// The microphone of this device, which only ever captures for a stream
/// that is connected to a PC that takes one.
#[derive(Default)]
struct Voice {
    /// The stream whose PC takes a microphone, while it is connected.
    stream: Option<u64>,
    /// The microphone, while the person has it on, and the choice it was
    /// opened for.
    microphone: Option<(Microphone, Option<String>)>,
}

/// The camera of this device, which only ever captures for a stream that is
/// connected to a PC that takes one.
#[derive(Default)]
struct Film {
    /// The stream the person asked for last.
    stream: Option<u64>,
    /// How much of a camera the PC of that stream takes, once it said that
    /// it takes one.
    limits: Option<Limits>,
    /// The camera on its way there, while the person has it on, and the
    /// choice it was opened for.
    feed: Option<(CameraFeed, Option<String>)>,
}

/// Carries the pictures of the camera to the PC being watched.
struct ToPc {
    /// The engine outlives no camera: it must not be kept alive by one.
    service: Weak<Service<Desk>>,
    /// The number the engine gave this camera, once the PC agreed.
    camera: Option<u64>,
}

impl Carrier for ToPc {
    fn open(&mut self, sending: Sending) -> Result<(), String> {
        let service = self.service.upgrade().ok_or("Leto is closing.")?;
        let settings = CameraSettings {
            width: sending.width,
            height: sending.height,
            fps: sending.fps,
            bitrate_kbps: sending.bitrate_kbps,
        };
        self.camera = Some(service.camera_open(settings)?);
        Ok(())
    }

    fn carry(&mut self, at: Duration, picture: Encoded<'_>) -> Option<bool> {
        self.service.upgrade()?.camera(self.camera?, at, picture.key_frame, picture.data)
    }
}

impl Drop for ToPc {
    /// However the feed ended, the PC is told that the camera stopped.
    fn drop(&mut self) {
        if let (Some(service), Some(camera)) = (self.service.upgrade(), self.camera) {
            service.camera_close(camera);
        }
    }
}

impl Desk {
    fn outlet(&self) -> Arc<Outlet> {
        Arc::clone(&lock(&self.outlet))
    }

    fn voice(&self) -> MutexGuard<'_, Voice> {
        // Whether a microphone captures stays true even if a thread
        // panicked meanwhile.
        lock(&self.voice)
    }

    fn film(&self) -> MutexGuard<'_, Film> {
        // The same goes for a camera.
        lock(&self.film)
    }

    /// The camera, microphone and speakers the person chose.
    fn chosen(&self) -> DeviceChoices {
        lock(&self.chosen).clone()
    }
}

impl Shell for Desk {
    type Video = Screen;
    type Audio = Sound;

    fn tell(&self, event: engine::Event) {
        match &event {
            engine::Event::Playing { attempt, microphone: true, .. } => {
                self.voice().stream = Some(*attempt);
            }
            // A PC that takes it beside the stream, as Leto does beside
            // Apollo, says so after the stream plays.
            engine::Event::Microphone { attempt, taken: true } => {
                self.voice().stream = Some(*attempt);
            }
            // News of a stream the person left says nothing about the one
            // on screen.
            engine::Event::Camera { attempt, offer } => {
                let mut film = self.film();
                if film.stream == Some(*attempt) {
                    film.limits = offer.map(|offer| Limits {
                        width: offer.max_width,
                        height: offer.max_height,
                        fps: offer.max_fps,
                    });
                }
            }
            // The camera went along with the stream that was lost: it is
            // sent again once the PC says, when the stream is back, what it
            // takes. The microphone listens on, for the stream to come.
            engine::Event::Reconnecting { attempt } => {
                let mut film = self.film();
                if film.stream == Some(*attempt) {
                    film.feed = None;
                    film.limits = None;
                }
            }
            // Nobody listens or looks any more, so nothing is captured any
            // more: at once, not when the window gets to hear of it.
            engine::Event::PlayFailed { attempt, .. }
            | engine::Event::StreamEnded { attempt, .. } => {
                let mut voice = self.voice();
                if voice.stream == Some(*attempt) {
                    *voice = Voice::default();
                }
                drop(voice);
                let mut film = self.film();
                if film.stream == Some(*attempt) {
                    *film = Film::default();
                }
            }
            _ => {}
        }
        // Covers are decoded here, on the engine's thread, not while drawing.
        let event = event.with_covers(|file: ImageFile| decode_cover(&file.0));
        // The interface is gone when the app is closing.
        let _ = self.events.send(event);
        self.ctx.request_repaint();
    }

    fn sinks(&self) -> Result<(Screen, Sound), String> {
        let outlet = self.outlet();
        let screen = Screen::new(&outlet, &self.ctx, self.hardware.load(Ordering::Relaxed));
        Ok((screen, Sound::new(&outlet, self.chosen().speakers)))
    }

    fn sends_camera(&self) -> bool {
        true
    }
}

impl Backend {
    pub fn new(ctx: &egui::Context) -> Self {
        crate::window::watch(ctx);
        let (sender, events) = mpsc::channel();
        let chosen = Arc::new(Mutex::new(DeviceChoices::default()));
        let desk = Desk {
            events: sender,
            ctx: ctx.clone(),
            outlet: Mutex::default(),
            voice: Mutex::default(),
            film: Mutex::default(),
            hardware: AtomicBool::new(true),
            chosen: Arc::clone(&chosen),
        };
        // Finding out what this device decodes takes a moment on Windows,
        // better spent now than when the person asks for a stream.
        let _ =
            std::thread::Builder::new().name("leto-decoders".into()).spawn(leto_media::decodable);
        let service = Client::open_default()
            .map(|client| Arc::new(Service::new(Arc::new(client), desk)))
            .map_err(|error| explain(&error));
        let swapped = Arc::new(AtomicBool::new(false));
        let presses = Arc::new(Mutex::new(Vec::new()));
        match &service {
            Ok(service) => {
                // Gamepads go to the stream that is connected, whichever it
                // is, as the person chose.
                let (asked, sent) = (Arc::clone(service), Arc::clone(service));
                let chosen = Arc::clone(&swapped);
                let (pressed, woken) = (Arc::clone(&presses), ctx.clone());
                gamepad::watch(
                    move || asked.streaming(),
                    move |input| {
                        sent.input([pads::as_chosen(input, chosen.load(Ordering::Relaxed))]);
                    },
                    move |press| {
                        // Only the window in front is led by a gamepad, as
                        // by a keyboard. Behind another, or put away beside
                        // the clock, Leto would act on what is played in a
                        // game: with the gamepads of a device plugged into
                        // this PC, on what that device plays. And a window
                        // put away draws nothing, so the presses would wait
                        // for it to come back.
                        if !leto_system::shown::in_front() {
                            return;
                        }
                        pressed.lock().unwrap_or_else(PoisonError::into_inner).push(press);
                        woken.request_repaint();
                    },
                );
            }
            Err(error) => log::error!("the client engine did not start: {error}"),
        }
        Self {
            service,
            events,
            ctx: ctx.clone(),
            tried: RefCell::default(),
            leaves: RefCell::default(),
            swapped,
            presses,
            chosen,
            names: Arc::default(),
            looking: Arc::default(),
            chime: Arc::default(),
        }
    }

    /// The engine here can run a WireGuard tunnel of its own.
    pub fn has_tunnel(&self) -> bool {
        true
    }

    /// Open when the engine started, closed for good when it did not.
    pub fn door(&self) -> Door {
        match &self.service {
            Ok(_) => Door::Open,
            Err(explanation) => Door::Closed(Unavailable {
                title: "Leto could not start",
                explanation: explanation.clone(),
            }),
        }
    }

    /// Nobody asks the desktop app for a code.
    pub fn knock(&self, _code: &str) {}

    /// The news that arrived since the last call.
    pub fn events(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// The latest picture of the stream that nobody has shown yet.
    pub fn take_picture(&self) -> Option<Picture> {
        let outlet = self.service.as_ref().ok()?.shell().outlet();
        // Pictures the graphics card shows itself only say how large they
        // are, when that changes.
        outlet
            .take_picture()
            .map(Picture::Planes)
            .or_else(|| outlet.take_straight().map(Picture::Behind))
    }

    /// The window draws the pictures itself, or places the pane they are
    /// shown on itself: nothing to place here.
    pub fn place_picture(&self, _place: Option<egui::Rect>) {}

    /// Has the graphics card that decodes the pictures show them itself on
    /// the pane with this handle, torn or not, or no longer for `None`.
    pub fn show_on(&self, pane: Option<(isize, bool)>) {
        if let Ok(service) = &self.service {
            let pane = pane.map(|(window, torn)| leto_media::Pane { window, torn });
            service.shell().outlet().set_pane(pane);
        }
    }

    /// Why the stream has no sound, when it has none.
    pub fn sound_problem(&self) -> Option<String> {
        let outlet = self.service.as_ref().ok()?.shell().outlet();
        outlet.sound_problem()
    }

    /// Why the stream has no pictures, when it has none.
    pub fn picture_problem(&self) -> Option<String> {
        self.service.as_ref().ok()?.shell().outlet().picture_problem()
    }

    /// Makes as many pictures of the stream into pixels as the person sees.
    pub fn pace(&self, pace: Pace) {
        if let Ok(service) = &self.service {
            service.shell().outlet().set_pace(pace);
        }
    }

    /// Lets pictures decoded on the graphics card stay there, for a window
    /// that draws them from it, or has them read back into memory.
    pub fn keep_on_card(&self, keep: bool) {
        if let Ok(service) = &self.service {
            service.shell().outlet().set_kept(keep);
        }
    }

    /// Silences the stream, or lets it be heard again.
    pub fn mute(&self, mute: bool) {
        if let Ok(service) = &self.service {
            service.shell().outlet().set_muted(mute);
        }
    }

    /// Has A and B change places on the gamepads, and X and Y, or not.
    pub fn swap_gamepad_buttons(&self, swap: bool) {
        self.swapped.store(swap, Ordering::Relaxed);
    }

    /// What the gamepads pressed for Leto's own screens since last asked.
    pub fn gamepad_presses(&self) -> Vec<Press> {
        std::mem::take(&mut *self.presses.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The codecs this device decodes, on its graphics card and at all.
    pub fn decodable(&self) -> Decodable {
        leto_media::decodable()
    }

    /// Lets the graphics card decode the pictures of the next streams, or
    /// leaves them to the processor.
    pub fn allow_graphics_card(&self, allowed: bool) {
        if let Ok(service) = &self.service {
            service.shell().hardware.store(allowed, Ordering::Relaxed);
        }
    }

    /// What happened to the pictures of the stream so far.
    pub fn counts(&self) -> Option<Counts> {
        Some(self.service.as_ref().ok()?.shell().outlet().counts())
    }

    /// How long a message takes to reach the PC and come back, once the
    /// stream has measured it.
    pub fn round_trip(&self) -> Option<Duration> {
        self.service.as_ref().ok()?.round_trip()
    }

    /// Puts the files and folders dropped on the stream on the desktop of
    /// its PC, after what was dropped before, and stops those on their way
    /// when `stop`. How they do comes as news.
    pub fn send_files(&self, dropped: Vec<std::path::PathBuf>, stop: bool) {
        let Ok(service) = &self.service else { return };
        if stop {
            service.stop_files();
        }
        service.send_files(dropped);
    }

    /// Captures the microphone for the PC being watched while `on`, and
    /// stops capturing when it is not. Returns how loud it is while it
    /// captures, from 0 to 1, or why it cannot, in words for the person.
    ///
    /// Asked every frame. The microphone is opened the first time, which is
    /// when the system may ask the person whether Leto may listen.
    pub fn microphone(&self, on: bool) -> Result<Option<f32>, String> {
        let Ok(service) = &self.service else { return Ok(None) };
        let mut voice = service.shell().voice();
        if !on || voice.stream.is_none() {
            voice.microphone = None;
            self.leaves.borrow_mut().microphone.forget();
            return Ok(None);
        }
        if voice.microphone.as_ref().is_some_and(|(microphone, _)| microphone.is_lost()) {
            voice.microphone = None;
            return Err("The microphone stopped. It may have been unplugged.".to_owned());
        }
        // Another microphone chosen meanwhile is the one heard from now on,
        // and one the PC takes otherwise coded is opened again.
        let chosen = self.chosen().microphone;
        let coding = service.microphone_coding();
        if voice.microphone.as_ref().is_some_and(|(microphone, opened_for)| {
            *opened_for != chosen || microphone.coding() != coding
        }) {
            voice.microphone = None;
        }
        if voice.microphone.is_none() {
            match self.leaves.borrow_mut().microphone.check(self.focused()) {
                Answer::Allowed => {}
                Answer::Waiting => return Ok(None),
                Answer::Refused(why) => return Err(why),
            }
            // The engine outlives no microphone: it must not be kept alive
            // by one.
            let listener = Arc::downgrade(service);
            let opened = Microphone::open(chosen.as_deref(), coding, move |at, frame| {
                if let Some(service) = listener.upgrade() {
                    service.microphone(at, frame, coding);
                }
            });
            let opened = opened.map_err(|error| sentence(&error.to_string()))?;
            voice.microphone = Some((opened, chosen));
        }
        Ok(voice.microphone.as_ref().map(|(microphone, _)| microphone.level()))
    }

    /// Sends the camera of this device to the PC being watched while `on`,
    /// and stops capturing when it is not. Returns how that is going while
    /// it captures, or why it cannot, in words for the person.
    ///
    /// Asked every frame. The camera is opened the first time, and the PC
    /// asked once it gave a picture: until then nothing leaves.
    pub fn film(&self, on: bool) -> Result<Option<Filming>, String> {
        let Ok(service) = &self.service else { return Ok(None) };
        let mut film = service.shell().film();
        let Some(limits) = film.limits.filter(|_| on) else {
            film.feed = None;
            self.leaves.borrow_mut().camera.forget();
            return Ok(None);
        };
        // Another camera chosen meanwhile is the one sent from now on.
        let chosen = self.chosen().camera;
        if film.feed.as_ref().is_some_and(|(_, opened_for)| *opened_for != chosen) {
            film.feed = None;
        }
        if film.feed.is_none() && !is_card() {
            match self.leaves.borrow_mut().camera.check(self.focused()) {
                Answer::Allowed => {}
                Answer::Waiting => return Ok(Some(Filming::Opening)),
                Answer::Refused(why) => return Err(why),
            }
        }
        let (feed, _) = film.feed.get_or_insert_with(|| {
            let carrier = ToPc { service: Arc::downgrade(service), camera: None };
            let ctx = self.ctx.clone();
            let news = move || ctx.request_repaint();
            let feed = if is_card() {
                CameraFeed::test_card(limits, carrier, news)
            } else {
                CameraFeed::open(chosen.clone(), limits, carrier, news)
            };
            (feed, chosen)
        });
        let problem = match feed.state() {
            Feeding::Starting => return Ok(Some(Filming::Opening)),
            Feeding::Sending(sending) => {
                return Ok(Some(Filming::Sending([sending.width, sending.height])));
            }
            Feeding::Over => "The stream ended, and the camera with it.".to_owned(),
            Feeding::Lost(why) => sentence(&why),
            Feeding::Refused(why) => why,
        };
        film.feed = None;
        Err(problem)
    }

    /// Captures the camera of this device while `on`, for the person to
    /// look at, and stops capturing when it is not. Returns what it shows
    /// when that is news, or why it cannot be used, in words for the person.
    ///
    /// Asked every frame. The camera is opened the first time, which takes
    /// it a moment: until then there is no picture. `scanning` when it
    /// looks for a QR code: a phone turns the one on its back to it.
    pub fn camera(&self, on: bool, scanning: bool) -> Result<Option<Seen>, String> {
        let mut tried = self.tried.borrow_mut();
        let Tried { camera, picture, .. } = &mut *tried;
        if !on {
            *camera = None;
            self.leaves.borrow_mut().tried_camera.forget();
            return Ok(None);
        }
        if scanning && let Some(seen) = made_up() {
            return Ok(Some(seen));
        }
        let chosen = self.chosen().camera;
        let chosen = if scanning { scanning_camera(chosen) } else { chosen };
        if camera.as_ref().is_some_and(|(_, opened_for)| *opened_for != chosen) {
            *camera = None;
        }
        if camera.is_none() && !is_card() {
            match self.leaves.borrow_mut().tried_camera.check(self.focused()) {
                Answer::Allowed => {}
                Answer::Waiting => return Ok(None),
                Answer::Refused(why) => return Err(why),
            }
        }
        let (capturing, _) = camera.get_or_insert_with(|| {
            let ctx = self.ctx.clone();
            let news = move || ctx.request_repaint();
            let capturing = if is_card() {
                Camera::test_card(news)
            } else {
                Camera::open_named(chosen.clone(), news)
            };
            (capturing, chosen)
        });
        match capturing.take(picture) {
            Ok(true) => {
                let size = [picture.width, picture.height];
                let pixels = egui::ColorImage::from_rgba_premultiplied(size, &picture.rgba);
                Ok(Some(Seen { picture: pixels, size }))
            }
            Ok(false) => Ok(None),
            Err(error) => {
                *camera = None;
                Err(sentence(&error.to_string()))
            }
        }
    }

    /// Listens to the microphone of this device while `on`, for the person
    /// to see that it hears them, and stops when it is not. Returns how
    /// loud it is, from 0 to 1, or why it cannot be used.
    ///
    /// Asked every frame. Nothing of what it hears is kept or sent.
    pub fn hear(&self, on: bool) -> Result<Option<f32>, String> {
        let mut tried = self.tried.borrow_mut();
        if !on {
            tried.microphone = None;
            self.leaves.borrow_mut().tried_microphone.forget();
            return Ok(None);
        }
        if tried.microphone.as_ref().is_some_and(|(microphone, _)| microphone.is_lost()) {
            tried.microphone = None;
            return Err("The microphone stopped. It may have been unplugged.".to_owned());
        }
        let chosen = self.chosen().microphone;
        if tried.microphone.as_ref().is_some_and(|(_, opened_for)| *opened_for != chosen) {
            tried.microphone = None;
        }
        if tried.microphone.is_none() {
            match self.leaves.borrow_mut().tried_microphone.check(self.focused()) {
                Answer::Allowed => {}
                Answer::Waiting => return Ok(None),
                Answer::Refused(why) => return Err(why),
            }
            let opened = Microphone::open(chosen.as_deref(), VoiceCoding::Opus, |_, _| {});
            let opened = opened.map_err(|error| sentence(&error.to_string()))?;
            tried.microphone = Some((opened, chosen));
        }
        Ok(tried.microphone.as_ref().map(|(microphone, _)| microphone.level()))
    }

    /// Plays a short sound on the sound output the person chose, for them
    /// to hear where sound goes. [`Backend::chime`] says how it went.
    pub fn test_sound(&self) {
        {
            let mut chime = lock(&self.chime);
            if *chime == Chime::Playing {
                return;
            }
            *chime = Chime::Playing;
        }
        let (chime, ctx, speakers) =
            (Arc::clone(&self.chime), self.ctx.clone(), self.chosen().speakers);
        let play = move || {
            let ended = match play_chime(speakers.as_deref()) {
                Ok(()) => Chime::Silent,
                Err(why) => Chime::Failed(why),
            };
            *lock(&chime) = ended;
            ctx.request_repaint();
        };
        if std::thread::Builder::new().name("leto-chime".into()).spawn(play).is_err() {
            *lock(&self.chime) = Chime::Failed("Leto could not play the test sound.".to_owned());
        }
    }

    /// How the test sound went.
    pub fn chime(&self) -> Chime {
        lock(&self.chime).clone()
    }

    /// Uses the camera, microphone and speakers in `chosen` from now on: at
    /// once for those that are on, for the speakers from the next stream.
    pub fn choose_devices(&self, chosen: &DeviceChoices) {
        let mut kept = lock(&self.chosen);
        if *kept != *chosen {
            log::info!("the devices chosen are now {chosen:?}");
            *kept = chosen.clone();
        }
    }

    fn chosen(&self) -> DeviceChoices {
        lock(&self.chosen).clone()
    }

    /// The cameras, microphones and sound outputs of this device, as last
    /// looked at.
    pub fn device_names(&self) -> Option<DeviceNames> {
        let mut names = lock(&self.names).clone();
        names.cameras = leto_media::camera_names();
        Some(names)
    }

    /// Looks again at which cameras this device has: see
    /// [`Backend::has_camera`].
    pub fn look_for_cameras(&self) {
        let ctx = self.ctx.clone();
        leto_media::look_for_cameras(move || ctx.request_repaint());
    }

    /// This device has a camera that can read a QR code, as last looked at.
    pub fn has_camera(&self) -> bool {
        std::env::var_os(CAMERA).is_some()
            || leto_media::camera_names().is_some_and(|names| !names.is_empty())
    }

    /// Looks again at which cameras, microphones and sound outputs this
    /// device has. Takes a moment: [`Backend::device_names`] knows once the
    /// window is drawn again.
    pub fn look_for_devices(&self) {
        let ctx = self.ctx.clone();
        leto_media::look_for_cameras(move || ctx.request_repaint());
        if self.looking.swap(true, Ordering::SeqCst) {
            return;
        }
        let (names, looking, ctx) =
            (Arc::clone(&self.names), Arc::clone(&self.looking), self.ctx.clone());
        let look = move || {
            let found = DeviceNames {
                cameras: None,
                microphones: leto_media::microphones(),
                speakers: leto_media::speakers(),
            };
            *lock(&names) = found;
            looking.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        };
        if std::thread::Builder::new().name("leto-devices".into()).spawn(look).is_err() {
            self.looking.store(false, Ordering::SeqCst);
        }
    }

    /// Passes what the person did on to the PC being watched, in order.
    pub fn input(&self, inputs: Vec<Input>) {
        if let Ok(service) = &self.service {
            service.input(inputs);
        }
    }

    /// Starts `request` on a worker thread. The outcome arrives as events.
    pub fn send(&self, mut request: Request) {
        let Ok(service) = &self.service else { return };
        let desk = service.shell();
        if let Request::Play { choices, .. } | Request::Fit { choices, .. } = &mut request
            && choices.hdr != Codecs::NONE
        {
            choices.hdr = choices.hdr.shared_with(leto_media::decodable_in_ten_bits());
            if choices.hdr == Codecs::NONE {
                log::info!("HDR is not asked for: the graphics card here decodes no ten bits");
            }
        }
        if let Request::Play { screen, choices, .. } | Request::Fit { screen, choices, .. } =
            &mut request
            && choices.full_colour
        {
            let asked = StreamSettings::chosen(*screen, *choices);
            choices.full_colour = full_colour_keeps_pace(
                asked.width,
                asked.height,
                asked.fps,
                FULL_COLOUR_PIXEL_RATE,
            );
            if !choices.full_colour {
                log::info!(
                    "a colour for every pixel (4:4:4) is not asked for: {} by {} at {} pictures a \
                     second may be more than the graphics card here decodes in time that way",
                    asked.width,
                    asked.height,
                    asked.fps
                );
            }
        }
        if let Request::Play { screen, choices, .. } | Request::Fit { screen, choices, .. } =
            &mut request
            && choices.full_colour
        {
            // Better ordinary pictures than none.
            let asked = StreamSettings::chosen(*screen, *choices);
            let hardware = desk.hardware.load(Ordering::Relaxed);
            let decodes = |codecs, ten| {
                let (width, height) = (asked.width, asked.height);
                leto_media::decodes_full_colour(codecs, width, height, hardware, ten)
            };
            choices.full_colour = decodes(asked.codecs, false);
            if !choices.full_colour {
                log::info!(
                    "a colour for every pixel (4:4:4) is not asked for: the graphics card here \
                     does not decode {} by {} that way",
                    asked.width,
                    asked.height
                );
            } else if asked.hdr != Codecs::NONE && !decodes(asked.hdr, true) {
                log::info!("HDR is not asked for: the graphics card here has no 4:4:4 with it");
                choices.hdr = Codecs::NONE;
            }
        }
        if let Request::Play { choices, .. } | Request::Fit { choices, .. } = &mut request
            && choices.sound.is_none()
        {
            choices.sound = Some(leto_media::output_layout(desk.chosen().speakers.as_deref()));
        }
        if matches!(request, Request::Play { .. }) {
            // A new stream leaves its pictures in a place of its own: what
            // an earlier one left is not for this one.
            *desk.outlet.lock().unwrap_or_else(PoisonError::into_inner) = Arc::default();
        }
        if matches!(request, Request::Play { .. } | Request::Leave) {
            // No stream, or a new one: the microphone is off, and so is the
            // camera.
            *desk.voice() = Voice::default();
            let stream = match &request {
                Request::Play { attempt, .. } => Some(*attempt),
                _ => None,
            };
            *desk.film() = Film { stream, ..Film::default() };
        }
        service.ask(request);
    }
}
