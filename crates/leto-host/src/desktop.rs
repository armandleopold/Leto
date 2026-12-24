//! This PC, shared by Leto itself: its screen and what it plays, to the
//! devices paired with Leto, with no Apollo and no Sunshine.
//!
//! [`server`](crate::server) speaks to the devices, and this gives it what
//! it streams: the screen as `leto-media` captures and encodes it
//! ([`Desktop`]), and the sound the same way ([`Speakers`]). [`Shared`]
//! puts them together on ports of Leto's own, so that it runs beside an
//! Apollo while it is being tried, keeps who it is and its paired devices
//! in a folder, and announces itself on the network as hosts do.
//!
//! The keyboard and the mouse of a device become the PC's own, and its
//! gamepads are plugged into the PC ([`Controlled`]). Its camera and its
//! microphone are handed to the apps of the PC
//! ([`received`](crate::received)).
//!
//! Only Windows captures its screen and its sound, lets its keyboard and
//! mouse be moved and has gamepads plugged, for now. A PC with no screen
//! gets one of the device's size (`leto_system::virtual_screen`); one that
//! has a screen shows that one. Several devices watch the same screen at
//! once, each in the size and the codec it asked for. Its apps are those of [`apps`].

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use leto_core::{
    engine::{Codec, Codecs},
    input::Input,
    invite::Invitation,
};
use leto_media::{Colours, Played, ScreenStream, Wanted};
use leto_system::{hands::Hands, pads::Pads, virtual_screen};
use ring::rand::{SecureRandom, SystemRandom};

use crate::apps::{self, Starts};
use crate::files::FilesTo;
use crate::invite;
use crate::received::{Received, Report};
use crate::server::{
    Card, Clipboard, Host, Options, Tune,
    source::{Asked, Controls, Packets, Picture, Pictures, Screen, Sound, SoundAsked, Watching},
};

/// The port a PC shared by Leto itself answers on, with the others counted
/// from it as on every host. A hundred above the one of Apollo and
/// Sunshine, whose ports end below: both run on one PC.
pub const PORT: u16 = leto_core::model::LETO_HOST_PORT;

/// The app of a PC shared by Leto that is its desktop, as it is.
pub use crate::apps::DESKTOP;

/// How long a device may wait for its PIN to be typed on the PC.
const PIN_PATIENCE: Duration = Duration::from_secs(300);

/// The largest picture of a device's camera this PC takes, as beside an
/// Apollo.
const LARGEST_CAMERA: (u32, u32) = (1920, 1080);

/// The file, beside what the host keeps, with the sound output the person
/// chose for a device's microphone: the host of the service plays on it
/// before the app is ever opened.
const CABLE: &str = "microphone-output.txt";

/// How often a screen that could not be captured is tried again: while
/// Windows asks for a password or for an administrator, it hands nothing
/// over, and nobody knows for how long.
const SCREEN_AGAIN: Duration = Duration::from_secs(1);

/// The screen of this PC.
#[derive(Debug, Clone, Copy, Default)]
pub struct Desktop;

impl Screen for Desktop {
    fn open(&self, asked: Asked) -> Option<Box<dyn Pictures>> {
        let wanted = Wanted {
            width: asked.width,
            height: asked.height,
            fps: asked.fps,
            bitrate_kbps: asked.bitrate_kbps,
            codec: asked.codec,
            colours: Colours::from_csc_mode(asked.csc_mode),
            full_colour: asked.full_colour,
            hdr: asked.hdr,
        };
        match ScreenStream::open(wanted) {
            Ok(stream) => {
                log::info!("the screen is streamed as {asked:?}, encoded by {}", stream.encoder());
                Some(Box::new(Shots {
                    wanted,
                    stream: Some(stream),
                    tried: Instant::now(),
                    said: String::new(),
                    data: Vec::new(),
                }))
            }
            Err(error) => {
                log::warn!("{error}");
                None
            }
        }
    }

    fn encodes(&self) -> Option<Codecs> {
        Some(encodes())
    }

    fn encodes_in_hdr(&self) -> Option<Codecs> {
        Some(ScreenStream::encodable_in_hdr())
    }
}

/// The pictures of the screen, for one stream.
struct Shots {
    wanted: Wanted,
    /// `None` while the screen cannot be captured.
    stream: Option<ScreenStream>,
    /// When the screen was last asked for.
    tried: Instant,
    /// Why it did not come back, as the log was last told.
    said: String,
    /// The picture last given.
    data: Vec<u8>,
}

impl Pictures for Shots {
    fn set_bitrate(&mut self, kbps: u32) {
        // A screen that comes back is encoded at the rate of now.
        self.wanted.bitrate_kbps = kbps;
        if let Some(stream) = &mut self.stream {
            stream.set_bitrate(kbps);
        }
    }

    fn next(&mut self, keyframe: bool, _: Watching<'_>) -> Option<Picture<'_>> {
        if self.stream.is_none() {
            // The stream goes on with the last picture a device has, and
            // the screen comes back when Windows hands it over again.
            thread::sleep(Duration::from_millis(100));
            if self.tried.elapsed() < SCREEN_AGAIN {
                return None;
            }
            self.tried = Instant::now();
            match ScreenStream::open(self.wanted) {
                Ok(stream) => {
                    // By another encoder, when the one before was given up.
                    log::info!("the screen is captured again, encoded by {}", stream.encoder());
                    self.stream = Some(stream);
                    self.said.clear();
                }
                Err(error) => {
                    // Asked every second: a reason is said when it is a new
                    // one, and it may not be the one the screen was lost
                    // for.
                    let error = error.to_string();
                    if error == self.said {
                        log::debug!("still no screen: {error}");
                    } else {
                        log::warn!("still no screen: {error}");
                        self.said = error;
                    }
                    return None;
                }
            }
        }
        let stream = self.stream.as_mut()?;
        match stream.next(keyframe) {
            Ok(Some(shot)) => {
                self.data.clear();
                self.data.extend_from_slice(shot.data);
                Some(Picture {
                    keyframe: shot.keyframe,
                    data: &self.data,
                    took: Some(shot.took),
                    hdr: shot.hdr,
                })
            }
            Ok(None) => None,
            Err(error) => {
                log::warn!("{error}: the screen is asked for again every second");
                self.stream = None;
                self.tried = Instant::now();
                None
            }
        }
    }
}

/// What this PC plays, on its default sound output, or on one with as many
/// speakers as the device asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct Speakers;

impl Sound for Speakers {
    fn open(&self, asked: SoundAsked) -> Option<Box<dyn Packets>> {
        match Played::open(None, asked.coding, asked.on_pc) {
            Ok(played) => Some(Box::new(Listened(played))),
            Err(error) => {
                log::warn!("{error}");
                None
            }
        }
    }
}

struct Listened(Played);

impl Packets for Listened {
    fn next(&mut self) -> Option<&[u8]> {
        self.0.wait()
    }

    fn loudest(&self) -> f32 {
        self.0.loudest()
    }
}

/// The keyboard and the mouse of this PC, in the hands of the devices that
/// watch it, and the gamepads of those devices, plugged into this PC. Each
/// has its own: one that leaves lets go of nothing another holds.
#[derive(Debug, Default)]
pub struct Controlled {
    streams: Mutex<HashMap<u64, Held>>,
}

/// What the device of one stream holds. Dropped, it is all let go.
#[derive(Debug, Default)]
struct Held {
    hands: Hands,
    pads: Pads,
}

impl Controlled {
    /// How many gamepads of the devices are plugged into this PC.
    pub fn gamepads(&self) -> usize {
        self.held().values().map(|held| held.pads.plugged()).sum()
    }

    fn held(&self) -> MutexGuard<'_, HashMap<u64, Held>> {
        self.streams.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Controls for Controlled {
    fn take(&self, stream: u64, input: Input) {
        let mut streams = self.held();
        let held = streams.entry(stream).or_default();
        match input {
            Input::GamepadArrived { .. } | Input::Gamepad { .. } | Input::GamepadLeft { .. } => {
                held.pads.take(input);
            }
            Input::Key { .. }
            | Input::MouseMove { .. }
            | Input::MousePosition { .. }
            | Input::MouseButton { .. }
            | Input::Scroll { .. } => held.hands.take(input),
        }
    }

    fn let_go(&self, stream: u64) {
        self.held().remove(&stream);
    }
}

/// The codecs this PC encodes its screen in. Empty where Leto shares no
/// screen itself, and while this PC shows none. Looked for until a screen
/// is there, which can take a second, then remembered.
pub fn encodes() -> Codecs {
    ScreenStream::encodable()
}

/// How a PC is shared by Leto itself.
#[derive(Debug, Clone)]
pub struct Sharing {
    /// The name devices see.
    pub name: String,
    /// The port devices ask on, with the others counted from it.
    pub port: u16,
    /// The address of this computer to listen on: every one, or this
    /// computer alone for a test.
    pub interface: String,
    /// Say on the network that this PC is there, as hosts do.
    pub announce: bool,
    /// The apps offered, when they are not those of Leto's own list
    /// ([`Starts::kept_in`]): what the tests offer.
    pub apps: Option<Vec<apps::Offered>>,
    /// Where the files devices send go: the desktop of the person signed
    /// in, or the folder `LETO_HOST_FILES` names in the environment.
    pub files: FilesTo,
    /// See [`Options::locks_key`].
    pub locks_key: bool,
}

impl Default for Sharing {
    fn default() -> Self {
        Self {
            name: computer_name(),
            port: PORT,
            interface: "0.0.0.0".to_owned(),
            announce: true,
            apps: None,
            files: match std::env::var_os("LETO_HOST_FILES") {
                Some(folder) if !folder.is_empty() => FilesTo::folder(folder),
                _ => FilesTo::desktop(),
            },
            locks_key: true,
        }
    }
}

/// The name of this computer, as its system knows it.
pub fn computer_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().trim().to_owned();
    if name.is_empty() { "Leto".to_owned() } else { name }
}

/// The options of a host that is someone's PC: what it keeps is in
/// `folder`, a paired device may do what the owner of the PC lets it do,
/// everything at first, and only the device that asks is forgotten. It offers the apps of `starts`.
pub fn options(
    folder: &Path,
    sharing: &Sharing,
    starts: Arc<Starts>,
    encodes: Codecs,
    screen: Arc<dyn Screen>,
    sound: Arc<dyn Sound>,
    controls: Option<Arc<dyn Controls>>,
) -> io::Result<Options> {
    Ok(Options {
        name: sharing.name.clone(),
        // Kept with the rest the first time: a host that was kept reports
        // the id it has there.
        id: new_id()?,
        interface: sharing.interface.clone(),
        port: sharing.port,
        real_ports: true,
        pin_patience: PIN_PATIENCE,
        apps: starts.listed(),
        encrypt_rtsp: true,
        encrypt_video: true,
        permissions: None,
        rights_by_device: true,
        // The microphone is asked for on Leto's API, like the camera, and
        // not inside the stream: see `Received`.
        microphone: false,
        camera: Some(LARGEST_CAMERA),
        // On the desktop of the person signed in, from any paired device.
        files: Some(sharing.files.clone()),
        encodes,
        // The screen says it itself, where it is this PC's.
        encodes_in_hdr: Codecs::NONE,
        answer_after: Duration::ZERO,
        waits_for_goodbye: false,
        screen,
        sound,
        controls,
        starter: Some(starts),
        store: Some(folder.to_owned()),
        locks_key: sharing.locks_key,
        // This computer's own.
        card: None,
        forgets_for_anyone: false,
        // Whoever asks to pair is the device the person holds now.
        keeps_attempts: false,
        takes_pin: true,
        clipboard: Some(Arc::new(PcClipboard)),
        changes_bitrate: true,
        full_colour: true,
    })
}

/// The clipboard of this PC, shared with the device that streams it.
#[derive(Debug, Clone, Copy, Default)]
pub struct PcClipboard;

impl Clipboard for PcClipboard {
    fn text(&self) -> Option<String> {
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
            Ok(text) => Some(text),
            Err(arboard::Error::ContentNotAvailable) => None,
            Err(error) => {
                log::debug!("the clipboard of this PC cannot be read: {error}");
                None
            }
        }
    }

    fn set_text(&self, text: &str) -> bool {
        // Some programs of Windows break lines only where they find both.
        let text = if cfg!(windows) { with_returns(text) } else { text.to_owned() };
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text))
            .inspect_err(|error| log::warn!("the clipboard of this PC cannot be written: {error}"))
            .is_ok()
    }
}

/// `text` with every line break written as Windows writes it, `\r\n`.
fn with_returns(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// An id no other host has, written as hosts write theirs.
fn new_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("the system gave no random numbers"))?;
    // The marks of an id made of random numbers.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

/// This PC, shared by Leto itself, for as long as this lives.
pub struct Shared {
    /// The camera and the microphone of a device, on their way to the apps
    /// of this PC. Goes before the host does.
    received: Option<Received>,
    /// The folder of what the host keeps.
    folder: PathBuf,
    host: Host,
    /// The apps of this PC, and their list.
    apps: Arc<Starts>,
    name: String,
    /// Dropping it withdraws the announcement.
    _announced: Option<mdns_sd::ServiceDaemon>,
}

impl Shared {
    /// Shares the screen of this PC and what it plays. Fails where Leto
    /// captures neither, when the PC has nothing to encode its screen with,
    /// when the ports are taken, or when what was kept in `folder` cannot
    /// be read.
    pub fn start(folder: &Path, sharing: &Sharing) -> io::Result<Self> {
        // One left behind would pass for a screen of the PC's own.
        virtual_screen::clear();
        // And the PC would stay silent on the output of a stream that broke.
        leto_media::put_sound_output_back();
        let encodes = encodes();
        if encodes == Codecs::NONE {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                if cfg!(windows) {
                    "this PC has no screen to share at this moment, or nothing to encode it with"
                } else {
                    "only a Windows PC shares its screen through Leto itself for now"
                },
            ));
        }
        let controlled: Arc<dyn Controls> = Arc::new(Controlled::default());
        Self::start_with(
            folder,
            sharing,
            encodes,
            Arc::new(Desktop),
            Arc::new(Speakers),
            Some(controlled),
        )
    }

    /// The same with pictures and sound from elsewhere: what the tests
    /// stream, on a computer that captures nothing.
    pub fn start_with(
        folder: &Path,
        sharing: &Sharing,
        encodes: Codecs,
        screen: Arc<dyn Screen>,
        sound: Arc<dyn Sound>,
        controls: Option<Arc<dyn Controls>>,
    ) -> io::Result<Self> {
        let apps = Arc::new(match &sharing.apps {
            Some(apps) => Starts::new(apps.clone()),
            None => Starts::kept_in(folder)?,
        });
        let host = Host::start(options(
            folder,
            sharing,
            Arc::clone(&apps),
            encodes,
            screen,
            sound,
            controls,
        )?)?;
        let received = host.cameras().map(|cameras| Received::start(cameras, kept_cable(folder)));
        let announced = sharing.announce.then(|| announce(&sharing.name, host.port())).flatten();
        log::info!(
            "this PC is shared by Leto itself as \"{}\" on port {}, encoding {encodes:?}",
            sharing.name,
            host.port()
        );
        Ok(Self {
            received,
            folder: folder.to_owned(),
            host,
            apps,
            name: sharing.name.clone(),
            _announced: announced,
        })
    }

    /// The host that answers the devices: its PIN, its paired devices, its
    /// stream.
    pub fn host(&self) -> &Host {
        &self.host
    }

    /// The apps devices start on this PC, for their owner to change.
    pub fn apps(&self) -> &Starts {
        &self.apps
    }

    /// Lets one device pair by the QR code that holds the answer, without
    /// anyone typing a PIN: once, and for a few minutes. The code shown
    /// before no longer works.
    ///
    /// # Errors
    ///
    /// When this PC is on no network.
    pub fn invite(&self) -> io::Result<Invitation> {
        let host = &self.host;
        let invitation = invite::to(
            host.id().to_owned(),
            self.name.clone(),
            host.port(),
            host.fingerprint(),
            invite::secrets()?,
        )?;
        host.invite(invitation.pin, &invitation.secret, invite::LASTS);
        Ok(invitation)
    }

    /// What arrives of the camera and the microphone of a device. `None`
    /// when the port they come to was taken: this PC takes neither then.
    pub fn received(&self) -> Option<Report> {
        let (received, cameras) = (self.received.as_ref()?, self.host.cameras()?);
        Some(received.report(cameras))
    }

    /// Plays a device's microphone on this sound output from now on, or on
    /// the first virtual cable Leto knows with `None`, and remembers it.
    pub fn choose_cable(&self, output: Option<&str>) {
        let Some(received) = &self.received else { return };
        if kept_cable(&self.folder).as_deref() != output {
            let kept = self.folder.join(CABLE);
            let done = match output {
                Some(output) => fs::write(&kept, output),
                None => fs::remove_file(&kept),
            };
            if let Err(error) = done {
                log::warn!("the output for the microphone is not remembered: {error}");
            }
        }
        received.choose_cable(output);
    }

    /// The name devices see.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The codecs devices are offered now.
    pub fn encodes(&self) -> Codecs {
        self.host.encodes()
    }
}

/// The sound output chosen for a device's microphone, as kept in `folder`.
fn kept_cable(folder: &Path) -> Option<String> {
    let kept = fs::read_to_string(folder.join(CABLE)).ok()?;
    Some(kept.trim().to_owned()).filter(|output| !output.is_empty())
}

/// Shares this PC as [`Shared::start`] does. With `LETO_HOST_SCREEN=card`
/// in the environment, the test card and its melody stand for the screen
/// and the sound, as on the stand-in host: the way to try a PC shared by
/// Leto itself on a computer that captures neither.
///
/// # Errors
///
/// As [`Shared::start`].
pub fn start_here(folder: &Path, sharing: &Sharing) -> io::Result<Shared> {
    if std::env::var("LETO_HOST_SCREEN").as_deref() == Ok("card") {
        return Shared::start_with(
            folder,
            sharing,
            Codecs::of(Codec::H264),
            Arc::new(Card),
            Arc::new(Tune),
            None,
        );
    }
    Shared::start(folder, sharing)
}

/// Says on the network that a host is at `port`, the way Sunshine and
/// Apollo say it. A PC nobody hears of is still reached by its address.
///
/// The address it gives is under a name of its own, ending in `-leto`: the
/// computer's name alone is its system's to answer for.
fn announce(name: &str, port: u16) -> Option<mdns_sd::ServiceDaemon> {
    let said = || -> Result<mdns_sd::ServiceDaemon, mdns_sd::Error> {
        let daemon = mdns_sd::ServiceDaemon::new()?;
        let service = mdns_sd::ServiceInfo::new(
            "_nvstream._tcp.local.",
            name,
            &format!("{}.local.", network_name(&format!("{name} leto"))),
            "",
            port,
            None,
        )?
        .enable_addr_auto();
        daemon.register(service)?;
        Ok(daemon)
    };
    match said() {
        Ok(daemon) => Some(daemon),
        Err(error) => {
            log::warn!("this PC is not announced on the network: {error}");
            None
        }
    }
}

/// `name` as a computer is called on a network: letters, digits and
/// hyphens.
fn network_name(name: &str) -> String {
    let mut written = String::new();
    for letter in name.chars() {
        if letter.is_ascii_alphanumeric() {
            written.push(letter.to_ascii_lowercase());
        } else if !written.ends_with('-') {
            written.push('-');
        }
    }
    let written = written.trim_matches('-');
    if written.is_empty() { "leto".to_owned() } else { written.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_written_as_hosts_write_theirs_and_is_new_each_time() {
        let id = new_id().expect("random numbers");
        let parts: Vec<usize> = id.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12]);
        assert!(id.chars().all(|letter| letter == '-' || letter.is_ascii_hexdigit()));
        assert_eq!(&id[14..15], "4");
        assert_ne!(id, new_id().expect("random numbers"));
    }

    #[test]
    fn the_name_on_the_network_is_made_of_letters_digits_and_hyphens() {
        assert_eq!(network_name("PC de Armand"), "pc-de-armand");
        assert_eq!(network_name("  Salon__2 "), "salon-2");
        assert_eq!(network_name("DESKTOP-4F2K"), "desktop-4f2k");
        assert_eq!(network_name("éè"), "leto");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_computer_that_captures_nothing_says_so_instead_of_sharing() {
        let folder = std::env::temp_dir().join(format!("leto-desktop-{}", std::process::id()));
        let sharing =
            Sharing { announce: false, interface: "127.0.0.1".to_owned(), ..Sharing::default() };
        let error = Shared::start(&folder, &sharing).err().expect("nothing to share");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(!folder.exists(), "nothing is kept for a host that never started");
    }
}
