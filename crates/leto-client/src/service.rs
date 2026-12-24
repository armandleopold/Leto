//! The engine at the service of an interface: asked with [`Request`]s, it
//! works on threads of its own and answers with [`Event`]s.
//!
//! The desktop app drives the engine this way, and so does the bridge on
//! behalf of each browser. A PC is therefore found, paired and streamed the
//! same from either, and says the same things when something goes wrong.

use std::{
    collections::VecDeque,
    iter,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use leto_core::{
    engine::{
        AppsProblem, ClipboardText, Event, ImageFile, Link, LinkKind, Rate, Request, SendEnd,
        Sending, StreamEnd, WireGuardFile,
    },
    input::Input,
    invite::Invitation,
    model::VoiceCoding,
};

use crate::{
    AudioSink, CameraLink, CameraRefusal, CameraSettings, Client, Ended, Error, HostId, InputError,
    ReturnOffer, Session, StreamSettings, VideoSink, VoiceLink,
    adaptive::{Exit, Governor, LOOKS_EVERY, Look, Way},
    files::{self, FilesRefusal},
};

/// How often the interface hears how files on their way are doing, at
/// most: it only draws a bar.
const SENDING_TOLD_EVERY: Duration = Duration::from_millis(100);

/// How many of the files and folders that arrived are named to the person.
const SHOWN_ARRIVED: usize = 3;

/// How long a search listens for PCs announcing themselves.
const LISTEN_TIME: Duration = Duration::from_secs(2);
/// How long a PC asked to wake up may take to answer: a PC that was off
/// starts its system and its streaming software first.
pub const WAKE_PATIENCE: Duration = Duration::from_secs(120);

/// How long a lost stream waits before it is asked for again: longer each
/// time, then the last for as long as it takes.
///
/// The first wait is short: most streams come back at once, a stream given
/// up for want of a first picture above all, and the person is waiting.
/// Asking a PC that does not answer takes seconds of its own anyway.
const AGAIN_AFTER: [Duration; 5] = [
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
];

/// How long a stream that connected may take to bring its first picture
/// before it is asked for again. A PC sends one as soon as a stream starts:
/// the streams measured had theirs within a second and a half, and the
/// engine asks for one again every second meanwhile.
const FIRST_PICTURE_PATIENCE: Duration = Duration::from_secs(3);

/// How many times in a row a stream without a first picture is asked for
/// again by itself. After that it waits: a PC that has nothing to show has
/// nothing more for being asked again.
const FIRST_PICTURE_TRIES: u32 = 2;

/// How often the wait for a first picture looks whether it came: often
/// enough for the log to say when to the hundredth of a second.
const PICTURE_LOOKS_EVERY: Duration = Duration::from_millis(10);

/// How many looks at what arrives pass before the system is asked again how
/// this device is connected: it may have left its Wi-Fi.
const LINK_EVERY: u32 = 10;

/// How long a file waits before each of its next 64 kB while the network
/// has more to carry than it can: the stream comes first.
const FILES_YIELD: Duration = Duration::from_millis(100);

/// How often a lost stream, waiting to be asked for again, checks that the
/// person still wants it.
const STILL_WANTED_EVERY: Duration = Duration::from_millis(100);

/// Whoever the engine works for: where its news goes, and where the streams
/// it starts end up.
pub trait Shell: Send + Sync + 'static {
    type Video: VideoSink;
    type Audio: AudioSink;

    /// News for the interface. Called from the engine's threads.
    fn tell(&self, event: Event);

    /// Where the pictures and the sound of a stream about to start go, or
    /// why this shell cannot show a stream, in words for the person.
    fn sinks(&self) -> Result<(Self::Video, Self::Audio), String>;

    /// Whether this shell can send a camera to a PC. The engine only finds
    /// out whether a PC takes one, and tells with [`Event::Camera`], for a
    /// shell that can.
    fn sends_camera(&self) -> bool {
        false
    }

    /// How many pictures wait to leave this shell for whoever shows them.
    /// Nothing waits in one that shows them itself; a browser on a slow
    /// network keeps them waiting in the bridge.
    fn waiting(&self) -> usize {
        0
    }
}

/// The stream the person is watching, or waiting for.
#[derive(Default)]
struct Watching {
    /// The attempt on screen. A stream that connects for another one is
    /// stopped at once: the person has left in the meantime.
    wanted: Option<u64>,
    /// The PC the stream comes from.
    host: Option<HostId>,
    session: Option<Session>,
    /// How many streams connected so far: each has its number.
    connected: u64,
    /// The way of this device's camera to that PC, while it sends one, and
    /// its number.
    camera: Option<(u64, CameraLink)>,
    /// How many cameras were sent so far: each has its number.
    cameras: u64,
    /// The way of this device's microphone to that PC, beside the stream.
    voice: Voice,
    /// The PC takes the microphone beside the stream as samples too,
    /// nothing compressed.
    lossless: bool,
    /// The person was told why the clipboard is not shared with this PC:
    /// once a stream is enough.
    clipboard_told: bool,
    /// The network has more to carry than it can: files on their way make
    /// room for the stream.
    crowded: bool,
    /// What the PC was asked for when the session started.
    asked: Option<StreamSettings>,
    /// What the stream on screen is to be asked for since its screen
    /// changed: see [`Request::Fit`].
    fitted: Option<StreamSettings>,
}

/// The microphone of this device on its way to a PC that takes none inside
/// a stream.
#[derive(Default)]
enum Voice {
    /// The PC takes none this way, or was not asked yet.
    #[default]
    No,
    /// The PC takes one, and nothing was sent yet.
    Offered,
    /// The PC is being asked for the way.
    Opening,
    Open(Box<VoiceLink>),
}

impl Watching {
    /// The attempt whose stream plays. One that ended by itself keeps its
    /// session until the person leaves it, and plays no more.
    fn playing(&self) -> Option<u64> {
        self.session.as_ref().filter(|session| !session.is_over()).and(self.wanted)
    }
}

/// The engine, working for one interface.
pub struct Service<S: Shell> {
    client: Arc<Client>,
    shell: Arc<S>,
    /// Counts the app lists asked for. A worker loading the covers of a list
    /// nobody looks at any more notices and stops.
    apps_asked: Arc<AtomicU64>,
    watching: Arc<Mutex<Watching>>,
    outbox: Arc<Mutex<Outbox>>,
}

/// Files the person dropped, on their way to the PC of the stream.
#[derive(Default)]
struct Outbox {
    /// What was dropped and waits its turn, a drop at a time.
    waiting: VecDeque<Vec<PathBuf>>,
    /// A worker is sending.
    sending: bool,
    /// The person asked to stop what is on its way.
    stop: bool,
}

impl<S: Shell> Service<S> {
    /// Several services may share one engine: they then share its PCs and
    /// its pairings, and each has a stream of its own.
    pub fn new(client: Arc<Client>, shell: S) -> Self {
        Self {
            client,
            shell: Arc::new(shell),
            apps_asked: Arc::new(AtomicU64::new(0)),
            watching: Arc::default(),
            outbox: Arc::default(),
        }
    }

    pub fn shell(&self) -> &S {
        &self.shell
    }

    /// Starts `request` on a worker thread. The outcome arrives as events.
    pub fn ask(&self, request: Request) {
        let client = Arc::clone(&self.client);
        let shell = Arc::clone(&self.shell);
        let apps_asked = Arc::clone(&self.apps_asked);
        let watching = Arc::clone(&self.watching);
        // The stream to stop, for `Request::Leave`.
        let mut left = None;
        match &request {
            Request::Apps(_) => {
                apps_asked.fetch_add(1, Ordering::SeqCst);
            }
            // Which stream is wanted changes at once, not when a worker gets
            // to it: the next request may already be about another one.
            Request::Play { attempt, .. } => {
                let mut watching = lock(&watching);
                watching.wanted = Some(*attempt);
                // A camera goes with one stream, and that one is over. The
                // next camera does not go to the PC it came from either.
                watching.camera = None;
                watching.voice = Voice::No;
                watching.host = None;
                watching.clipboard_told = false;
                watching.fitted = None;
            }
            Request::Leave => {
                let mut watching = lock(&watching);
                watching.wanted = None;
                watching.camera = None;
                watching.voice = Voice::No;
                left = watching.session.take();
                drop(watching);
                // Files go with the stream they were dropped on: nobody
                // would see them go any more.
                self.stop_files();
            }
            _ => {}
        }
        let name = format!("leto: {request:?}");
        let spawned = thread::Builder::new().name(name).spawn(move || match request {
            Request::Search => search(&client, &*shell),
            Request::Add(address) => {
                let added = client.add(&address).map_err(|error| explain(&error));
                shell.tell(Event::Hosts(client.hosts()));
                shell.tell(Event::Added(added));
            }
            Request::Pair { host, attempt } => pair(&client, &*shell, &host, attempt),
            Request::Join { invitation, attempt } => join(&client, &*shell, &invitation, attempt),
            Request::Apps(host) => apps(&client, &*shell, &host, &apps_asked),
            Request::Forget(host) => {
                if let Err(error) = client.forget(&host) {
                    shell.tell(Event::Notice(explain(&error)));
                }
                shell.tell(Event::Hosts(client.hosts()));
            }
            Request::Play { host, app, attempt, screen, mut choices } => {
                // It takes a higher bit rate, which is for a PC that sends
                // it: Sunshine and Apollo do not.
                if choices.full_colour && !client.sends_full_colour(&host) {
                    log::info!("the PC sends no colour for every pixel (4:4:4)");
                    choices.full_colour = false;
                }
                // A screen this device knows is filled as it is, unless the
                // person chose otherwise.
                let settings = StreamSettings::chosen(screen, choices);
                let way = {
                    let way = client.way_to(&host);
                    choices.link.map_or(way, |link| way.then(link))
                };
                let known = client.carried(&host, way.link.kind);
                let governor = Governor::new(way, settings.bitrate_kbps, known);
                let without_picture = AtomicU32::new(0);
                let stream = Stream {
                    client,
                    shell,
                    watching,
                    host,
                    app,
                    attempt,
                    settings: Mutex::new(settings),
                    adaptive: choices.adaptive_bitrate,
                    link: choices.link,
                    governor: Mutex::new(governor),
                    without_picture,
                };
                play(&Arc::new(stream));
            }
            Request::Fit { host, attempt, screen, mut choices } => {
                choices.full_colour &= client.sends_full_colour(&host);
                fit(&watching, attempt, StreamSettings::chosen(screen, choices));
            }
            Request::Leave => {
                // Winding a stream down takes a moment: not on the
                // interface's thread.
                if let Some(session) = left {
                    session.stop();
                }
            }
            Request::Quit(host) => {
                let result = client.quit_app(&host).map(|_| ()).map_err(|error| explain(&error));
                shell.tell(Event::Hosts(client.hosts()));
                shell.tell(Event::QuitEnded { host, result });
            }
            Request::Wake(host) => {
                let result = client.wake_up(&host, WAKE_PATIENCE).map_err(|error| explain(&error));
                shell.tell(Event::Hosts(client.hosts()));
                shell.tell(Event::WakeEnded { host, result });
            }
            Request::Tunnel => {
                shell.tell(Event::Tunnel { summary: client.tunnel(), refused: None })
            }
            Request::UseTunnel(file) => {
                let refused = client.use_tunnel(&file.0).err().map(|error| explain(&error));
                shell.tell(Event::Tunnel { summary: client.tunnel(), refused });
                // The PCs it leads to are looked for through it.
                search(&client, &*shell);
            }
            Request::TunnelFile => {
                shell.tell(Event::TunnelFile(client.tunnel_file().map(WireGuardFile)));
            }
            Request::RemoveTunnel => {
                let refused = client.remove_tunnel().err().map(|error| explain(&error));
                shell.tell(Event::Tunnel { summary: client.tunnel(), refused });
                search(&client, &*shell);
            }
            Request::SendClipboard(text) => {
                share_clipboard(&client, &*shell, &watching, Some(text));
            }
            Request::FetchClipboard => share_clipboard(&client, &*shell, &watching, None),
        });
        if let Err(error) = spawned {
            log::error!("could not start a worker thread: {error}");
        }
    }

    /// Passes what the person did on to the PC being watched, in order.
    pub fn input(&self, inputs: impl IntoIterator<Item = Input>) {
        let watching = lock(&self.watching);
        let Some(session) = &watching.session else { return };
        for input in inputs {
            match session.send(input) {
                // The interface says what the PC does not accept.
                Ok(()) | Err(InputError::NotAllowed) => {}
                // The news that the stream ended is on its way.
                Err(InputError::NotConnected) => break,
            }
        }
    }

    /// Passes a frame of this device's microphone on to the PC being
    /// watched, as [`Session::send_microphone`] takes it. Returns whether it
    /// left: nothing does without a stream, or to a PC that takes none.
    ///
    /// A PC that takes the microphone beside the stream (see
    /// [`Event::Microphone`]) is asked for the way there at the first frame,
    /// and the frames until it answered do not leave.
    pub fn microphone(&self, at: Duration, frame: &[u8], coding: VoiceCoding) -> bool {
        let mut watching = lock(&self.watching);
        let Some(session) = watching.session.as_ref().filter(|session| !session.is_over()) else {
            return false;
        };
        if session.takes_microphone() {
            // Inside the stream, only Opus.
            return coding == VoiceCoding::Opus && session.send_microphone(at, frame);
        }
        if coding == VoiceCoding::Pcm && !watching.lossless {
            return false;
        }
        match &mut watching.voice {
            Voice::Open(link) => link.send(at, frame, coding),
            Voice::Offered => {
                watching.voice = Voice::Opening;
                let (stream, attempt) = (watching.connected, watching.wanted);
                if let Some(host) = watching.host.clone() {
                    drop(watching);
                    self.open_voice(host, stream, attempt);
                }
                false
            }
            Voice::No | Voice::Opening => false,
        }
    }

    /// How this device's microphone is best sent to the PC being watched:
    /// as samples, nothing lost, to a PC that takes them beside the stream,
    /// and in Opus otherwise.
    pub fn microphone_coding(&self) -> VoiceCoding {
        let watching = lock(&self.watching);
        let inside = watching.session.as_ref().is_some_and(|session| session.takes_microphone());
        if watching.lossless && !inside { VoiceCoding::Pcm } else { VoiceCoding::Opus }
    }

    /// Asks `host` for the way of the microphone, for the stream of this
    /// number, without keeping whoever captures waiting.
    fn open_voice(&self, host: HostId, stream: u64, attempt: Option<u64>) {
        let client = Arc::clone(&self.client);
        let shell = Arc::clone(&self.shell);
        let watching = Arc::clone(&self.watching);
        let asking = thread::Builder::new().name("leto: microphone".to_owned()).spawn(move || {
            let opened = client.send_microphone(&host);
            let mut watching = lock(&watching);
            if watching.connected != stream || !matches!(watching.voice, Voice::Opening) {
                // That stream is over: so is its microphone, and dropping
                // the way tells the PC.
                return;
            }
            match opened {
                Ok(link) => watching.voice = Voice::Open(Box::new(link)),
                Err(error) => {
                    watching.voice = Voice::No;
                    drop(watching);
                    log::info!("the PC did not take the microphone: {error}");
                    if let Some(attempt) = attempt {
                        shell.tell(Event::Microphone { attempt, taken: false });
                    }
                    shell.tell(Event::Notice(explain_voice(&error)));
                }
            }
        });
        if let Err(error) = asking {
            log::error!("could not start a worker thread: {error}");
        }
    }

    /// Asks the PC being watched to take this device's camera, which will
    /// send pictures like `sending`: within what [`Event::Camera`] said the
    /// PC takes. Blocks until the PC has answered, so not for a thread that
    /// draws. When the PC does not agree, says why in words for the person.
    ///
    /// Returns the number of this camera, to send its pictures and to stop
    /// it with. It stops with the stream too, and when the camera is asked
    /// for again.
    pub fn camera_open(&self, sending: CameraSettings) -> Result<u64, String> {
        const NO_STREAM: &str = "The camera goes along with a stream, and none is playing.";
        let (attempt, host) = {
            let watching = lock(&self.watching);
            match (watching.playing(), &watching.host) {
                (Some(attempt), Some(host)) => (attempt, host.clone()),
                _ => return Err(NO_STREAM.to_owned()),
            }
        };
        let link = self.client.send_camera(&host, sending).map_err(|error| explain(&error))?;
        let mut watching = lock(&self.watching);
        if watching.playing() == Some(attempt) {
            watching.cameras += 1;
            watching.camera = Some((watching.cameras, link));
            Ok(watching.cameras)
        } else {
            // The person left while the PC was answering. Dropping the way
            // there tells the PC.
            Err(NO_STREAM.to_owned())
        }
    }

    /// Passes a picture of the camera of this number on to the PC that
    /// agreed to take it, as [`CameraLink::send`] takes it. Says whether
    /// all of it left, or `None` when that camera is not being sent any
    /// more: it was stopped, or the stream is over.
    pub fn camera(
        &self,
        camera: u64,
        at: Duration,
        key_frame: bool,
        picture: &[u8],
    ) -> Option<bool> {
        let mut watching = lock(&self.watching);
        let (_, link) = watching.camera.as_mut().filter(|(number, _)| *number == camera)?;
        Some(link.send(at, key_frame, picture))
    }

    /// Stops sending the camera of this number, and tells the PC. Does not
    /// wait. A camera that was asked for since goes on.
    pub fn camera_close(&self, camera: u64) {
        let mut watching = lock(&self.watching);
        if watching.camera.as_ref().is_some_and(|(number, _)| *number == camera) {
            watching.camera = None;
        }
    }

    /// Puts what the person dropped, files and folders of this device, on
    /// the desktop of the PC of the stream, after what was dropped before.
    /// Does not wait: how they are doing comes as [`Event::Sending`].
    pub fn send_files(&self, dropped: Vec<PathBuf>) {
        if dropped.is_empty() {
            return;
        }
        let mut outbox = lock(&self.outbox);
        outbox.waiting.push_back(dropped);
        if outbox.sending {
            return;
        }
        outbox.sending = true;
        outbox.stop = false;
        drop(outbox);
        let (client, shell) = (Arc::clone(&self.client), Arc::clone(&self.shell));
        let (watching, outbox) = (Arc::clone(&self.watching), Arc::clone(&self.outbox));
        let spawned = thread::Builder::new()
            .name("leto: files".to_owned())
            .spawn(move || send_waiting(&client, &*shell, &watching, &outbox));
        if let Err(error) = spawned {
            log::error!("could not start a worker thread: {error}");
            lock(&self.outbox).sending = false;
        }
    }

    /// Stops the files on their way to the PC, and those waiting their
    /// turn. What arrived stays there; the file on its way does not.
    pub fn stop_files(&self) {
        let mut outbox = lock(&self.outbox);
        outbox.waiting.clear();
        outbox.stop = outbox.sending;
    }

    /// The attempt whose stream is connected, when one is.
    pub fn streaming(&self) -> Option<u64> {
        let watching = lock(&self.watching);
        watching.session.as_ref().and(watching.wanted)
    }

    /// How long a message takes to reach the PC streamed from and come
    /// back, when a stream plays and has measured it.
    pub fn round_trip(&self) -> Option<Duration> {
        let watching = lock(&self.watching);
        watching.session.as_ref().filter(|session| !session.is_over())?.round_trip()
    }
}

impl<S: Shell> Drop for Service<S> {
    /// Whoever was watching is gone: so is the stream. The app keeps running
    /// on the PC.
    fn drop(&mut self) {
        let mut watching = lock(&self.watching);
        watching.wanted = None;
        watching.camera = None;
        watching.voice = Voice::No;
        if let Some(session) = watching.session.take() {
            drop(watching);
            let stopping =
                thread::Builder::new().name("leto: Leave".to_owned()).spawn(|| session.stop());
            if let Err(error) = stopping {
                log::error!("could not start a worker thread: {error}");
            }
        }
    }
}

fn search(client: &Client, shell: &impl Shell) {
    // Listen on the network while the saved PCs are being checked.
    let listened = thread::scope(|scope| {
        let listening = scope.spawn(|| client.discover(LISTEN_TIME));
        client.refresh();
        shell.tell(Event::Hosts(client.hosts()));
        listening.join()
    });
    let network_searched = match listened {
        Ok(Ok(_)) => true,
        Ok(Err(error)) => {
            log::warn!("could not search the network: {error}");
            false
        }
        Err(_) => false,
    };
    shell.tell(Event::Hosts(client.hosts()));
    shell.tell(Event::SearchFinished { network_searched });
}

fn pair(client: &Client, shell: &impl Shell, host: &HostId, attempt: u64) {
    let result = client.new_pin().and_then(|pin| {
        shell.tell(Event::PinChosen { attempt, pin });
        client.pair(host, pin)
    });
    shell.tell(Event::Hosts(client.hosts()));
    shell.tell(Event::PairingEnded { attempt, result: result.map_err(|error| explain(&error)) });
}

fn join(client: &Client, shell: &impl Shell, invitation: &Invitation, attempt: u64) {
    let result = client.join(invitation).map_err(|error| match error {
        Error::Offline => format!(
            "{} did not answer. This device has to be on the same network as that PC, or reach \
             it through a VPN.",
            invitation.name
        ),
        error => explain(&error),
    });
    shell.tell(Event::Hosts(client.hosts()));
    shell.tell(Event::PairingEnded { attempt, result });
}

fn apps(client: &Client, shell: &impl Shell, host: &HostId, apps_asked: &AtomicU64) {
    let mine = apps_asked.load(Ordering::SeqCst);
    let apps = match client.apps(host) {
        Ok(apps) => apps,
        Err(error) => {
            let needs_pairing = matches!(error, Error::NotPaired);
            if needs_pairing {
                // The list of PCs should say so too.
                client.refresh();
                shell.tell(Event::Hosts(client.hosts()));
            }
            let problem = AppsProblem { message: explain(&error), needs_pairing };
            shell.tell(Event::Apps { host: host.clone(), result: Err(problem) });
            return;
        }
    };
    shell.tell(Event::Apps { host: host.clone(), result: Ok(apps.clone()) });

    for app in apps {
        if apps_asked.load(Ordering::SeqCst) != mine {
            return;
        }
        let image = match client.app_image(host, app.id) {
            Ok(bytes) => Some(ImageFile(bytes)),
            Err(error) => {
                log::debug!("no cover for {}: {error}", app.title);
                None
            }
        };
        shell.tell(Event::Cover { host: host.clone(), app: app.id, image });
    }
}

/// A stream the person asked for: all it takes to ask the PC for it, again
/// if it is lost.
struct Stream<S: Shell> {
    client: Arc<Client>,
    shell: Arc<S>,
    watching: Arc<Mutex<Watching>>,
    host: HostId,
    app: u32,
    attempt: u64,
    /// Changed when the stream comes back to another screen.
    settings: Mutex<StreamSettings>,
    /// The bit rate follows the network. Otherwise the governor only
    /// watches.
    adaptive: bool,
    /// The network the shell itself is on, when it is another.
    link: Option<Link>,
    governor: Mutex<Governor>,
    /// How many times in a row it connected and brought no picture.
    without_picture: AtomicU32,
}

/// Why a stream did not start.
enum NotStarted {
    /// The shell cannot show it, in words for the person.
    Shell(String),
    Client(Error),
}

/// Whether asking again later may change `error`: a PC that did not
/// answer, or answered in a way Leto did not expect, as one still busy with
/// the stream it lost does. Every other answer stays.
fn passing(error: &Error) -> bool {
    matches!(error, Error::Offline | Error::Protocol(_) | Error::Discovery(_))
}

impl NotStarted {
    /// In words for the person; the log gets the details.
    fn explain(&self) -> String {
        match self {
            Self::Shell(words) => words.clone(),
            Self::Client(error) => explain(error),
        }
    }
}

fn play<S: Shell>(stream: &Arc<Stream<S>>) {
    if let Err(not_started) = start(stream) {
        let message = not_started.explain();
        stream.shell.tell(Event::PlayFailed { attempt: stream.attempt, message });
    }
}

/// Has the stream of `attempt` ask for `settings` from now on. One that
/// plays with others is given up, which is heard as a lost stream: it is
/// asked for again. One that is lost already asks for them the next time.
fn fit(watching: &Mutex<Watching>, attempt: u64, settings: StreamSettings) {
    let mut watching = lock(watching);
    if watching.wanted != Some(attempt) {
        return;
    }
    watching.fitted = Some(settings);
    if watching.asked != Some(settings)
        && let Some(session) = watching.session.as_ref().filter(|session| !session.is_over())
    {
        session.give_up();
    }
}

/// Asks the PC for `stream`, and tells once it plays.
fn start<S: Shell>(stream: &Arc<Stream<S>>) -> Result<(), NotStarted> {
    let Stream { client, shell, watching, host, app, attempt, .. } = &**stream;
    let attempt = *attempt;
    // The screen may have changed since the stream was last asked for.
    let fitted = {
        let watching = lock(watching);
        watching.fitted.filter(|_| watching.wanted == Some(attempt))
    };
    if let Some(fitted) = fitted.filter(|fitted| *fitted != *lock(&stream.settings)) {
        log::info!(
            "the stream is asked for at {} by {}, {} pictures a second, to fit its screen",
            fitted.width,
            fitted.height,
            fitted.fps
        );
        *lock(&stream.settings) = fitted;
        let way = stream.way();
        let known = client.carried(host, way.link.kind);
        *lock(&stream.governor) = Governor::new(way, fitted.bitrate_kbps, known);
    }
    let mut settings = *lock(&stream.settings);
    if stream.adaptive {
        // A stream that comes back may come back over another link.
        let mut governor = lock(&stream.governor);
        governor.again(stream.way(), Instant::now());
        settings.bitrate_kbps = governor.kbps();
        let link = governor.way().link;
        log::info!(
            "the stream starts at {} of {} kbit/s: {}{}{}",
            governor.kbps(),
            governor.most(),
            link.kind.name(),
            link.speed_kbps.map_or_else(String::new, |kbps| format!(" of {} Mbit/s", kbps / 1000)),
            if governor.way().distant { ", to a PC far away" } else { "" }
        );
    }
    let asked = Instant::now();
    let (video, audio) = shell.sinks().map_err(NotStarted::Shell)?;
    let ended = {
        let stream = Arc::clone(stream);
        move |reason| ended(&stream, reason)
    };
    let mut step = |step| shell.tell(Event::Starting { attempt, step });
    let started = client.play_told(host, *app, settings, video, audio, ended, &mut step);
    // The PC is running the app now, or still runs another one.
    shell.tell(Event::Hosts(client.hosts()));
    let session = started.map_err(NotStarted::Client)?;

    let mut now = lock(watching);
    if now.wanted != Some(attempt) {
        // The person left while the PC was starting the app.
        drop(now);
        session.stop();
        return Ok(());
    }
    let (input, microphone) = (session.input_allowed(), session.takes_microphone());
    let encrypted = session.encrypted();
    let rate = {
        let mut governor = lock(&stream.governor);
        governor.connected(Instant::now(), session.steered());
        if spread(governor.way()) {
            session.set_bitrate(settings.bitrate_kbps, true);
        }
        stream.rate(&governor)
    };
    now.crowded = false;
    let before = now.session.replace(session);
    now.voice = Voice::No;
    now.lossless = false;
    now.host = Some(host.clone());
    now.connected += 1;
    let number = now.connected;
    now.asked = Some(*lock(&stream.settings));
    if now.fitted.is_some_and(|fitted| now.asked != Some(fitted))
        && let Some(session) = &now.session
    {
        // The screen changed while the stream started.
        session.give_up();
    }
    drop(now);
    // Winding down a stream waits for its threads, and one of them may be
    // waiting to say that it ended.
    drop(before);
    shell.tell(Event::Playing { attempt, input, microphone, encrypted });
    if let Some(rate) = rate {
        shell.tell(Event::Rate { attempt, rate });
    }
    // Before anything else: the wait for the first picture starts with the
    // stream, not once the PC said what else it takes, which may take
    // seconds.
    let waiting = {
        let stream = Arc::clone(stream);
        thread::Builder::new()
            .name("leto: first picture".to_owned())
            .spawn(move || first_picture(&stream, number, asked))
    };
    let following = {
        let stream = Arc::clone(stream);
        thread::Builder::new()
            .name("leto: bit rate".to_owned())
            .spawn(move || follow_network(&stream, number))
    };
    for spawned in [waiting, following] {
        if let Err(error) = spawned {
            log::error!("could not start a worker thread: {error}");
        }
    }
    {
        // After the news that the stream plays: a PC without Leto's API can
        // take seconds not to answer.
        let offer = client.return_offer(host).unwrap_or_else(|error| {
            log::debug!("nothing goes back with this stream: {error}");
            ReturnOffer::default()
        });
        shell.tell(Event::Files { attempt, taken: offer.files });
        if !microphone {
            let mut watching = lock(watching);
            let still = watching.connected == number && watching.wanted == Some(attempt);
            if still && offer.microphone {
                watching.voice = Voice::Offered;
                watching.lossless = offer.lossless_microphone;
            }
            drop(watching);
            shell.tell(Event::Microphone { attempt, taken: offer.microphone });
        }
        if shell.sends_camera() {
            shell.tell(Event::Camera { attempt, offer: offer.camera });
        }
    }
    Ok(())
}

/// Sends what was dropped, a drop at a time, until nothing waits.
fn send_waiting(
    client: &Client,
    shell: &impl Shell,
    watching: &Mutex<Watching>,
    outbox: &Mutex<Outbox>,
) {
    loop {
        let dropped = {
            let mut outbox = lock(outbox);
            match outbox.waiting.pop_front() {
                Some(dropped) => dropped,
                None => {
                    outbox.sending = false;
                    return;
                }
            }
        };
        let host = lock(watching).host.clone();
        let end = match host {
            Some(host) => send_dropped(client, shell, &host, &dropped, watching, outbox),
            None => Sending {
                end: Some(SendEnd::Failed(
                    "Files go to the PC of a stream, and none is playing.".to_owned(),
                )),
                ..Sending::default()
            },
        };
        shell.tell(Event::Sending(end));
    }
}

/// Sends one drop to `host`, telling how it goes. Returns how it ended.
fn send_dropped(
    client: &Client,
    shell: &impl Shell,
    host: &HostId,
    dropped: &[PathBuf],
    watching: &Mutex<Watching>,
    outbox: &Mutex<Outbox>,
) -> Sending {
    let mut last = Sending::default();
    let outgoing = match files::gather(dropped) {
        Ok(outgoing) if outgoing.is_empty() => {
            last.end = Some(SendEnd::Failed("There are no files in what was dropped.".to_owned()));
            return last;
        }
        Ok(outgoing) => outgoing,
        Err(error) => {
            last.end = Some(SendEnd::Failed(explain(&error)));
            return last;
        }
    };
    let mut told = Instant::now().checked_sub(SENDING_TOLD_EVERY).unwrap_or_else(Instant::now);
    let sent = client.send_files(host, &outgoing, &mut |progress| {
        let next = Sending {
            current: progress.current.clone(),
            files_done: progress.files_done,
            files: progress.files,
            bytes_done: progress.bytes_done,
            bytes: progress.bytes,
            end: None,
        };
        let new_file = next.current != last.current || next.files_done != last.files_done;
        if new_file || told.elapsed() >= SENDING_TOLD_EVERY {
            told = Instant::now();
            shell.tell(Event::Sending(next.clone()));
        }
        last = next;
        if lock(watching).crowded {
            thread::sleep(FILES_YIELD);
        }
        !lock(outbox).stop
    });
    last.end = Some(match sent {
        Ok(saved) => {
            log::info!("{} files were put on the PC", saved.len());
            let mut shown: Vec<String> = Vec::new();
            for top in saved.iter().filter_map(|path| path.split('/').next()) {
                if !shown.iter().any(|known| known == top) && shown.len() < SHOWN_ARRIVED {
                    shown.push(top.to_owned());
                }
            }
            SendEnd::Arrived { shown }
        }
        Err(Error::Files(FilesRefusal::Stopped)) => {
            lock(outbox).stop = false;
            SendEnd::Stopped
        }
        Err(error) => {
            log::info!("files did not reach the PC: {error}");
            SendEnd::Failed(explain(&error))
        }
    });
    last
}

/// Waits for the first picture of the stream that connected as `number`,
/// and says in the log what came from the PC when none does. A stream that
/// stays without one is given up and asked for again, as the person would
/// by leaving it and starting it once more. `asked` is when the stream was
/// asked for, for the log.
fn first_picture<S: Shell>(stream: &Stream<S>, number: u64, asked: Instant) {
    let since = Instant::now();
    let mut waits = true;
    loop {
        let waited = since.elapsed();
        let watching = lock(&stream.watching);
        if watching.wanted != Some(stream.attempt) || watching.connected != number {
            return;
        }
        let Some(session) = watching.session.as_ref().filter(|session| !session.is_over()) else {
            return;
        };
        let arrived = session.arrived();
        if arrived.pictures > 0 {
            log::info!(
                "the first picture came {} ms after the stream connected and {} ms after it \
                 was asked for, in {} packets",
                waited.as_millis(),
                asked.elapsed().as_millis(),
                arrived.packets
            );
            stream.without_picture.store(0, Ordering::SeqCst);
            return;
        }
        if waits && waited >= FIRST_PICTURE_PATIENCE {
            waits = false;
            let again = stream.without_picture.fetch_add(1, Ordering::SeqCst) < FIRST_PICTURE_TRIES;
            log::warn!(
                "no picture {:.0} s after the stream connected: {} packets of video came from \
                 the PC, which was asked {} times for a picture to start from; the stream {}",
                waited.as_secs_f32(),
                arrived.packets,
                arrived.keyframes_asked,
                if again { "is asked for again" } else { "waits on" }
            );
            if again {
                // Heard as a lost stream, which is asked for again.
                session.give_up();
                return;
            }
        }
        drop(watching);
        thread::sleep(PICTURE_LOOKS_EVERY);
    }
}

/// Whether the pictures of a stream leave the PC a few packets at a time:
/// on every way but a cable at home, where a queue that a whole picture
/// fills holds up the sound and the input behind it.
const fn spread(way: Way) -> bool {
    way.distant || matches!(way.link.kind, LinkKind::Wifi | LinkKind::Cellular)
}

impl<S: Shell> Stream<S> {
    /// The way to its PC now, up to whoever shows the stream.
    fn way(&self) -> Way {
        let way = self.client.way_to(&self.host);
        self.link.map_or(way, |link| way.then(link))
    }

    /// What the interface is told of the bit rate, when it follows the
    /// network.
    fn rate(&self, governor: &Governor) -> Option<Rate> {
        self.adaptive.then(|| Rate {
            kbps: governor.kbps(),
            most_kbps: governor.most(),
            link: governor.way().link.kind,
            live: governor.live(),
        })
    }
}

/// Watches what arrives of the stream that connected as `number`, for as
/// long as it plays, and asks its PC for what the network carries.
fn follow_network<S: Shell>(stream: &Stream<S>, number: u64) {
    let mut asked = None;
    let mut exit = stream.client.exit_to(&stream.host);
    for looks in 1_u32.. {
        thread::sleep(LOOKS_EVERY);
        let moved = exit.as_mut().is_some_and(Exit::moved);
        // Asked of the system before anything is held.
        let way = looks.is_multiple_of(LINK_EVERY).then(|| stream.way());
        let waiting = stream.shell.waiting();

        let mut watching = lock(&stream.watching);
        if watching.wanted != Some(stream.attempt) || watching.connected != number {
            return;
        }
        let Some(session) = watching.session.as_ref().filter(|session| !session.is_over()) else {
            return;
        };
        if moved {
            log::info!(
                "this device went over to another network, where the PC does not send the \
                 stream: it is started again from there"
            );
            // Heard as a lost stream, which is asked for again.
            session.give_up();
            return;
        }
        let arrived = session.arrived();
        if arrived.pictures == 0 {
            // `first_picture` waits for that one.
            continue;
        }
        // What it took to start is told by `first_picture`.
        let asked_before = asked.replace(arrived.keyframes_asked);
        if asked_before.is_some_and(|before| arrived.keyframes_asked > before) {
            log::info!(
                "a picture was lost or late, and the PC was asked for a whole one: {} times so \
                 far, {} of {} packets missing",
                arrived.keyframes_asked,
                arrived.missing,
                arrived.packets + arrived.missing
            );
        }
        let now = Instant::now();
        let mut governor = lock(&stream.governor);
        let (before, spread_before) = (governor.way().link.kind, spread(governor.way()));
        let mut changed = way.and_then(|way| governor.moved(way, now));
        let look = Look {
            packets: arrived.packets,
            missing: arrived.missing,
            bytes: arrived.bytes,
            broken: arrived.keyframes_asked,
            round_trip: session.round_trip(),
            waiting,
        };
        if let Some(kbps) = governor.look(now, look) {
            changed = Some(kbps);
            if !governor.live() && stream.adaptive {
                log::warn!(
                    "the network loses too much of the stream, and this PC cannot change its \
                     bit rate while it plays: it is started again at {kbps} kbit/s"
                );
                stream.client.carries(&stream.host, governor.way().link.kind, kbps);
                // Heard as a lost stream, which is asked for again.
                session.give_up();
                return;
            }
        }
        let way = governor.way();
        if stream.adaptive {
            if changed.is_some() {
                let kbps = governor.kbps();
                log::info!(
                    "the bit rate is now {kbps} kbit/s: {} of {} packets missing so far, {} ms \
                     to the PC and back, {waiting} pictures waiting",
                    arrived.missing,
                    arrived.packets + arrived.missing,
                    look.round_trip.unwrap_or_default().as_millis()
                );
                session.set_bitrate(kbps, spread(way));
                stream.client.carries(&stream.host, way.link.kind, kbps);
            } else if spread(way) != spread_before {
                session.set_bitrate(governor.kbps(), spread(way));
            }
        } else if spread(way) != spread_before {
            session.set_bitrate(lock(&stream.settings).bitrate_kbps, spread(way));
        }
        let told = (changed.is_some() || way.link.kind != before).then(|| stream.rate(&governor));
        let crowded = governor.crowded();
        drop(governor);
        watching.crowded = crowded;
        drop(watching);
        if let Some(rate) = told.flatten() {
            stream.shell.tell(Event::Rate { attempt: stream.attempt, rate });
        }
    }
}

/// `stream` ended without the person asking. A stream that lost its PC
/// while the person watches it is asked for again until they leave.
fn ended<S: Shell>(stream: &Arc<Stream<S>>, reason: Ended) {
    let (shell, attempt) = (&stream.shell, stream.attempt);
    let wanted = lock(&stream.watching).wanted == Some(attempt);
    let why = match reason {
        Ended::ByHost => StreamEnd::AppClosed,
        Ended::Idle => StreamEnd::Idle,
        Ended::ConnectionLost => StreamEnd::ConnectionLost,
        Ended::HostError(code) => StreamEnd::HostError(code),
    };
    let again = wanted && why == StreamEnd::ConnectionLost;
    if again {
        log::info!("the stream was lost, and is asked for again until the person leaves it");
        // Before the camera's way goes: a shell stops the camera it sends
        // rather than find that way gone, and sends it again once the
        // stream is back.
        shell.tell(Event::Reconnecting { attempt });
    }
    {
        // The camera went along with this stream.
        let mut watching = lock(&stream.watching);
        if watching.wanted == Some(attempt) {
            watching.camera = None;
            watching.voice = Voice::No;
        }
    }
    shell.tell(Event::Hosts(stream.client.hosts()));
    if again {
        let stream = Arc::clone(stream);
        let spawned = thread::Builder::new()
            .name("leto: reconnect".to_owned())
            .spawn(move || reconnect(&stream));
        match spawned {
            Ok(_) => return,
            Err(error) => log::error!("could not start a worker thread: {error}"),
        }
    }
    shell.tell(Event::StreamEnded { attempt, why });
}

/// Asks the PC for a lost stream again and again, until it plays, the
/// person leaves it, or the PC refuses it for good.
fn reconnect<S: Shell>(stream: &Arc<Stream<S>>) {
    // What is left of the lost stream goes first: its pictures and its
    // sound make way for the next ones.
    let lost = {
        let mut watching = lock(&stream.watching);
        if watching.wanted != Some(stream.attempt) {
            return;
        }
        watching.session.take()
    };
    if let Some(lost) = lost {
        lost.stop();
    }
    let last = AGAIN_AFTER[AGAIN_AFTER.len() - 1];
    let waits = AGAIN_AFTER.into_iter().chain(iter::repeat(last));
    for (tried, wait) in (1_u64..).zip(waits) {
        if !still_wanted_after(stream, wait) {
            log::info!("the person left the lost stream");
            return;
        }
        // This device may have lost the network it reached the PC over, and
        // reach it another way now: over Wi-Fi once the cable is out, or
        // through the tunnel once away from home.
        let found = stream.client.find_again(&stream.host).map_err(NotStarted::Client);
        match found.and_then(|()| start(stream)) {
            Ok(()) => {
                log::info!("the lost stream is back, asked for {tried} times");
                return;
            }
            Err(NotStarted::Client(error)) if passing(&error) => {
                log::debug!("the lost stream is not back yet: {error}");
            }
            Err(not_started) => {
                let message = not_started.explain();
                if still_wanted_after(stream, Duration::ZERO) {
                    stream.shell.tell(Event::PlayFailed { attempt: stream.attempt, message });
                }
                return;
            }
        }
    }
}

/// Waits `wait`, unless the person leaves `stream` meanwhile. Says whether
/// they still want it.
fn still_wanted_after<S: Shell>(stream: &Stream<S>, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    loop {
        if lock(&stream.watching).wanted != Some(stream.attempt) {
            return false;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(STILL_WANTED_EVERY));
    }
}

fn lock<T>(watching: &Mutex<T>) -> MutexGuard<'_, T> {
    // What is being watched stays true even if a thread panicked meanwhile.
    watching.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The largest text put on the clipboard of a PC. A PC takes more, but a
/// clipboard that large is a mistake more often than a wish.
pub const CLIPBOARD_LIMIT: usize = 1024 * 1024;

/// Puts `text` on the clipboard of the PC being watched, or with `None`
/// tells what is on it. A PC that shares no clipboard with this device says
/// why once a stream; anything else that goes wrong only goes to the log:
/// the person did not ask for it.
fn share_clipboard<S: Shell>(
    client: &Client,
    shell: &S,
    watching: &Mutex<Watching>,
    text: Option<ClipboardText>,
) {
    let (host, attempt) = {
        let watching = lock(watching);
        match (watching.host.clone(), watching.playing()) {
            (Some(host), Some(attempt)) => (host, attempt),
            _ => return,
        }
    };
    let result = match text {
        Some(text) if text.0.len() > CLIPBOARD_LIMIT => {
            log::info!(
                "{} bytes on the clipboard are too many for the PC: kept here",
                text.0.len()
            );
            return;
        }
        Some(text) => client.send_clipboard(&host, &text.0).map(|()| {
            log::debug!("{} bytes of text put on the clipboard of the PC", text.0.len());
        }),
        None => client.pc_clipboard(&host).map(|text| {
            if !text.is_empty() && lock(watching).playing() == Some(attempt) {
                shell.tell(Event::Clipboard { attempt, text: ClipboardText(text) });
            }
        }),
    };
    match result {
        Ok(()) => {}
        Err(error @ (Error::NotAllowed(_) | Error::NoClipboard)) => {
            let told = std::mem::replace(&mut lock(watching).clipboard_told, true);
            if told {
                return;
            }
            if matches!(error, Error::NoClipboard) {
                // Sunshine: nothing to do about it, nothing to say.
                log::info!("{}", words(&error));
            } else {
                shell.tell(Event::Notice(explain(&error)));
            }
        }
        Err(error) => log::debug!("the clipboard was not shared with the PC: {error:?}"),
    }
}

/// Says what went wrong and what to do about it, for the person. The log
/// gets the details too, which the words leave out.
pub fn explain(error: &Error) -> String {
    let words = words(error);
    log::warn!("{words} ({error:?})");
    words
}

/// Why a PC that said it takes the microphone did not, in words for the
/// person.
fn explain_voice(error: &Error) -> String {
    match error {
        Error::Camera(CameraRefusal::NotAllowed) => {
            "This PC does not let this device send its microphone. Its owner can allow it on the \
             PC."
            .to_owned()
        }
        Error::Camera(CameraRefusal::Busy) => {
            "Another device is sending its microphone to this PC. Turn that one off first."
                .to_owned()
        }
        Error::Camera(CameraRefusal::NotTaken | CameraRefusal::Unsuitable) => {
            "This PC no longer takes a microphone.".to_owned()
        }
        other => format!("The microphone did not reach the PC. {}", explain(other)),
    }
}

fn words(error: &Error) -> String {
    match error {
        Error::BadAddress(address) => {
            format!("\"{address}\" does not look like an address. Try something like 192.168.1.20.")
        }
        Error::Offline => "The PC did not answer. Check that it is on, that Leto, Apollo or \
                           Sunshine shares it, and that the address is right."
            .to_owned(),
        Error::WrongPin => "The code did not match. Try again with a new code.".to_owned(),
        Error::PinTimeout => "Nobody typed the code on the PC in time.".to_owned(),
        Error::PairingBusy => {
            "Another device is pairing with this PC right now. Try again in a moment.".to_owned()
        }
        Error::PairingFailed => "The PC refused the pairing.".to_owned(),
        Error::InvitationOver => "This QR code was used already, or is too old. Scan the one the \
                                  PC shows now."
            .to_owned(),
        Error::OtherHost => "A PC answered, but it is not the one that shows this QR code. \
                             Check that this device is on the same network as that PC."
            .to_owned(),
        Error::NotPaired => {
            "This PC no longer knows this device. Pair again to continue.".to_owned()
        }
        Error::UnknownHost => "Leto no longer knows this PC.".to_owned(),
        Error::OtherAppRunning => {
            "Another app is running on this PC. Close it first, then start this one.".to_owned()
        }
        Error::NotAllowed(permission) => format!(
            "This PC does not let this device {permission}. Its owner can allow it on the PC: in \
             Leto, on the card of this device, or on Apollo's PIN page, under Device Management, \
             as \"{}\".",
            permission.apollo_name()
        ),
        Error::Unsupported(reason) => format!("This PC cannot stream to Leto yet: {reason}."),
        Error::Camera(CameraRefusal::NotTaken) => {
            "This PC takes no camera. It needs Leto on the PC, which shares it.".to_owned()
        }
        Error::Camera(CameraRefusal::NotAllowed) => {
            "This PC does not let this device send its camera. Its owner can allow it on the PC."
                .to_owned()
        }
        Error::Camera(CameraRefusal::Busy) => {
            "Another device is sending its camera to this PC. Turn that one off first.".to_owned()
        }
        Error::Camera(CameraRefusal::Unsuitable) => {
            "This PC cannot take the pictures of this camera.".to_owned()
        }
        Error::Files(refused) => files_words(refused),
        Error::Storage(error) => format!("Leto could not read or write its settings: {error}"),
        Error::CannotWake => "Leto cannot wake this PC yet. It learns how the next time the PC \
                              is on, once it is paired."
            .to_owned(),
        Error::WakeNotSent(why) => {
            format!("Leto could not send the signal that wakes this PC: {why}.")
        }
        Error::DidNotWake(seconds) => format!(
            "The PC did not wake up within {seconds} seconds. Check that Wake-on-LAN is on in \
             its BIOS and in the settings of its network card, and that this device is on the \
             same network as the PC."
        ),
        Error::Tunnel(why) => format!(
            "Leto cannot use this WireGuard file: {why}. Paste the whole file the WireGuard \
             app exports for this device."
        ),
        Error::NoClipboard => "This PC does not share its clipboard: Apollo and Leto do, \
                               Sunshine does not."
            .to_owned(),
        Error::Discovery(_) | Error::Protocol(_) => sentence(&error.to_string()),
    }
}

/// Why files did not reach the PC, in words for the person.
fn files_words(refused: &FilesRefusal) -> String {
    match refused {
        FilesRefusal::NotTaken => "This PC takes no files. It needs Leto's own host, with \
                                   \"Stream this PC with Leto itself\" on."
            .to_owned(),
        FilesRefusal::NotAllowed => {
            "This PC does not let this device send files. Its owner can allow it on the PC."
                .to_owned()
        }
        FilesRefusal::NowhereToPut => {
            "Nobody is signed in on the PC, so there is no desktop to put the files on. Sign in \
             on the PC first."
                .to_owned()
        }
        FilesRefusal::NoRoom => "The PC has no room left for these files.".to_owned(),
        FilesRefusal::BadName(name) => format!("The PC cannot name a file \"{name}\"."),
        FilesRefusal::Unreadable(name) => {
            format!("Leto could not read \"{name}\" on this device.")
        }
        FilesRefusal::Stopped => "The files were stopped.".to_owned(),
    }
}

/// Makes a sentence of an error message: a capital first, a full stop last.
pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|letter| letter.to_uppercase().to_string());
    format!("{}{}.", first.unwrap_or_default(), letters.as_str().trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Permission;

    #[test]
    fn sentences_get_a_capital_and_one_full_stop() {
        assert_eq!(sentence("the PC did not answer"), "The PC did not answer.");
        assert_eq!(sentence("It may have been disconnected."), "It may have been disconnected.");
    }

    #[test]
    fn explanations_are_full_sentences() {
        let errors = [
            Error::BadAddress("my pc".into()),
            Error::Offline,
            Error::WrongPin,
            Error::PinTimeout,
            Error::PairingBusy,
            Error::PairingFailed,
            Error::InvitationOver,
            Error::OtherHost,
            Error::NotPaired,
            Error::UnknownHost,
            Error::OtherAppRunning,
            Error::NotAllowed(Permission::LaunchApps),
            Error::Unsupported("the host is too old".into()),
            Error::Camera(CameraRefusal::NotTaken),
            Error::Camera(CameraRefusal::NotAllowed),
            Error::Camera(CameraRefusal::Busy),
            Error::Camera(CameraRefusal::Unsuitable),
            Error::Files(FilesRefusal::NotTaken),
            Error::Files(FilesRefusal::NowhereToPut),
            Error::Files(FilesRefusal::BadName("a.txt".into())),
            Error::Discovery("no network interface".into()),
            Error::Protocol("unexpected answer".into()),
        ];
        for error in errors {
            let text = explain(&error);
            assert!(text.starts_with(|letter: char| letter.is_uppercase() || letter == '"'));
            assert!(text.ends_with('.'), "{text}");
        }
    }
}
