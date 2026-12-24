//! What the app asks of a host that runs apart from it, and what the host
//! answers: the host that Leto's service runs as the system, which has no
//! window, while the app has the window that asks for the code of a device
//! and the list of the devices paired with it. One question, one answer,
//! each a line of JSON, through `leto_system::pipe`.
//!
//! The code a person types for a device goes through it, and is never
//! logged, on either side.

use std::{
    fmt,
    io::{self, BufRead as _, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use leto_core::{invite::Invitation, model::Pin};
use leto_system::{
    networks::{self, Network},
    pipe::{self, Connection, Listener},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    apps::{Cover, Edit, Runs, Sheet},
    desktop::Shared,
    received::Report,
    server::{Asking, Outcome, PairedDevice},
    updates::Word,
};

/// The longest line either side reads: the cover of an app, written in
/// base64, with room for the rest. Anything else fits many times over.
const LONGEST: u64 = 2 * crate::apps::LARGEST_COVER as u64;

/// How long the app waits for an answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// A question of the app.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// How the host goes, and all the app shows of it.
    Status,
    /// The code the device of the request `number` shows, typed on this
    /// PC, with a name for it: see `Host::type_pin_for`.
    TypePin { number: u64, pin: String, name: String },
    /// The device known as `key` goes by another name.
    Rename { key: String, name: String },
    /// The device known as `key` may do what `right` is for, or no longer:
    /// see `Host::allow_device`.
    Allow { key: String, right: u32, allowed: bool },
    /// The device known as `key` is forgotten.
    Forget { key: String },
    /// The stream of the device known as `key` ends.
    EndStream { key: String },
    /// One device may pair by a QR code: see `desktop::Shared::invite`.
    Invite,
    /// The QR code is no longer shown, and no longer works.
    Withdraw,
    /// A device's microphone plays on this sound output: see
    /// `desktop::Shared::choose_cable`.
    Cable { output: Option<String> },
    /// Whether updates install themselves (`on`), whether the app is in use
    /// (`busy`), and whether the person asks for one now: see
    /// `updates::Word::say`.
    Updates { on: bool, busy: bool, now: bool },
    /// The app `id` is made what follows, or one is added without an `id`:
    /// see `apps::Starts::put`.
    PutApp { id: Option<u32>, title: String, runs: Runs, cover: GivenCover },
    /// The app `id` leaves the list: see `apps::Starts::remove`.
    RemoveApp { id: u32 },
    /// The apps of Apollo join the list: see
    /// `apps::Starts::take_from_apollo`.
    TakeApps,
    /// The cover of the app `id`.
    AppCover { id: u32 },
    /// Windows is to count the public network `id` as private: see
    /// `Running::unreached`.
    MakePrivate { id: String },
    /// Streams have to be encrypted whole, or no longer: see
    /// `Host::require_encryption`.
    RequireEncryption { required: bool },
    /// The stream of a device that does nothing ends after so many seconds,
    /// or never with 0: see `Host::end_idle_after`.
    EndIdleAfter { seconds: u32 },
}

/// `apps::Cover`, with its picture in base64.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GivenCover {
    Kept,
    Usual,
    Own(String),
}

impl fmt::Debug for Ask {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status => formatter.write_str("Status"),
            // Never the code itself.
            Self::TypePin { number, name, .. } => formatter
                .debug_struct("TypePin")
                .field("number", number)
                .field("name", name)
                .finish_non_exhaustive(),
            Self::Rename { key, name } => {
                formatter.debug_struct("Rename").field("key", key).field("name", name).finish()
            }
            Self::Allow { key, right, allowed } => formatter
                .debug_struct("Allow")
                .field("key", key)
                .field("right", right)
                .field("allowed", allowed)
                .finish(),
            Self::Forget { key } => formatter.debug_struct("Forget").field("key", key).finish(),
            Self::EndStream { key } => {
                formatter.debug_struct("EndStream").field("key", key).finish()
            }
            Self::Invite => formatter.write_str("Invite"),
            Self::Withdraw => formatter.write_str("Withdraw"),
            Self::Cable { output } => {
                formatter.debug_struct("Cable").field("output", output).finish()
            }
            Self::Updates { on, busy, now } => formatter
                .debug_struct("Updates")
                .field("on", on)
                .field("busy", busy)
                .field("now", now)
                .finish(),
            // What a command holds is its owner's business.
            Self::PutApp { id, title, .. } => formatter
                .debug_struct("PutApp")
                .field("id", id)
                .field("title", title)
                .finish_non_exhaustive(),
            Self::RemoveApp { id } => formatter.debug_struct("RemoveApp").field("id", id).finish(),
            Self::TakeApps => formatter.write_str("TakeApps"),
            Self::AppCover { id } => formatter.debug_struct("AppCover").field("id", id).finish(),
            Self::MakePrivate { id } => {
                formatter.debug_struct("MakePrivate").field("id", id).finish()
            }
            Self::RequireEncryption { required } => {
                formatter.debug_struct("RequireEncryption").field("required", required).finish()
            }
            Self::EndIdleAfter { seconds } => {
                formatter.debug_struct("EndIdleAfter").field("seconds", seconds).finish()
            }
        }
    }
}

/// How a host goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    /// Finding out what this PC encodes its screen with.
    Starting,
    /// It could not start, and tries again in a moment: why, in words for
    /// the person.
    Failed { why: String },
    /// Streaming this PC.
    Running(Box<Running>),
}

/// A host that streams this PC, as the app shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// What devices know it by.
    pub id: String,
    /// The name devices see.
    pub name: String,
    /// The port devices ask on.
    pub port: u16,
    /// The codecs it encodes the screen in, best first, by name.
    pub encodes: Vec<String>,
    /// The device that waits for its code, if one does.
    pub asking: Option<Asking>,
    /// How the last pairing whose code was typed ended.
    pub outcome: Option<Outcome>,
    /// The devices paired with it.
    pub devices: Vec<PairedDevice>,
    /// Whether a device can pair by the QR code made last. A host of an
    /// earlier version makes none.
    #[serde(default)]
    pub invites: bool,
    /// What arrives of the camera and the microphone of a device. `None`
    /// from a host that takes neither, as one of an earlier version.
    #[serde(default)]
    pub received: Option<Box<Report>>,
    /// The apps devices start on it. `None` from a host of an earlier
    /// version, which has no list to change.
    #[serde(default)]
    pub apps: Option<Box<Apps>>,
    /// Where devices do not reach it. `None` when they do everywhere, and
    /// from a host that does not say: only the service does, which has the
    /// firewall keep them out.
    #[serde(default)]
    pub unreached: Option<Box<Unreached>>,
    /// Whether it refuses a stream that is not encrypted whole. `None` from
    /// a host of an earlier version, which refuses none.
    #[serde(default)]
    pub requires_encryption: Option<bool>,
    /// After how many seconds the stream of a device that does nothing
    /// ends, 0 for never. `None` from a host of an earlier version, which
    /// ends none.
    #[serde(default)]
    pub ends_idle_after: Option<u32>,
}

/// Where devices do not reach a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreached {
    /// The networks this PC is on that Windows counts as public.
    pub public: Vec<PublicNetwork>,
}

/// A network Windows counts as public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicNetwork {
    /// What Windows knows it by.
    pub id: String,
    /// The name the person knows it by.
    pub name: String,
}

/// The list of apps of a host, for its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Apps {
    pub list: Vec<Sheet>,
    /// An Apollo sets up apps on this PC too, which can join the list.
    pub beside_apollo: bool,
}

impl Running {
    /// What `shared` is at this moment.
    pub fn of(shared: &Shared) -> Self {
        let host = shared.host();
        Self {
            id: host.id().to_owned(),
            name: shared.name().to_owned(),
            port: host.port(),
            encodes: shared.encodes().best_first().map(|codec| codec.name().to_owned()).collect(),
            asking: host.asking(),
            outcome: host.outcome(),
            devices: host.devices(),
            invites: host.invites(),
            received: shared.received().map(Box::new),
            apps: Some(Box::new(Apps {
                list: shared.apps().sheets(),
                beside_apollo: shared.apps().beside_apollo(),
            })),
            unreached: None,
            requires_encryption: Some(host.requires_encryption()),
            ends_idle_after: Some(
                host.ends_idle_after()
                    .map_or(0, |limit| u32::try_from(limit.as_secs()).unwrap_or(u32::MAX)),
            ),
        }
    }
}

/// What came of a question that changes something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub done: bool,
}

/// What was asked, or why it was not done, in words for the person.
type Answered<T> = Result<T, String>;

/// What a device pairs by, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Invited {
    invitation: Option<Invitation>,
    #[serde(default)]
    why: String,
}

/// A host as it answers through the link, from its start.
#[derive(Default)]
pub struct Served(Mutex<Serving>, Word, Mutex<Vec<PublicNetwork>>);

#[derive(Default)]
enum Serving {
    #[default]
    Starting,
    Failed(String),
    Running(Arc<Shared>),
}

impl Served {
    /// The host could not start: why, in words for the person.
    pub fn failed(&self, why: String) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Serving::Failed(why);
    }

    /// The host streams this PC.
    pub fn running(&self, shared: Shared) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Serving::Running(Arc::new(shared));
    }

    /// The networks this PC is on that count as public.
    pub fn on_public(&self, networks: Vec<Network>) {
        *self.public() = networks
            .into_iter()
            .map(|network| PublicNetwork { id: network.id, name: network.name })
            .collect();
    }

    fn public(&self) -> MutexGuard<'_, Vec<PublicNetwork>> {
        self.2.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has Windows count one of those as private, and no other network.
    fn make_private(&self, id: &str) -> bool {
        let Some(asked) = self.public().iter().find(|network| network.id == id).cloned() else {
            return false;
        };
        match networks::make_private(id) {
            Ok(made) => {
                if made {
                    log::info!(
                        "the network \u{201c}{}\u{201d} is private now, as asked",
                        asked.name
                    );
                }
                self.public().retain(|network| network.id != id);
                made
            }
            Err(error) => {
                log::warn!("Windows does not make the network private: {error}");
                false
            }
        }
    }

    /// What the app says of updates.
    pub const fn word(&self) -> &Word {
        &self.1
    }

    /// Whether a device streams this PC.
    pub fn streaming(&self) -> bool {
        self.shared()
            .is_some_and(|shared| shared.host().devices().iter().any(|device| device.streaming))
    }

    /// The host, once it streams this PC.
    fn shared(&self) -> Option<Arc<Shared>> {
        match &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            Serving::Running(shared) => Some(Arc::clone(shared)),
            _ => None,
        }
    }

    /// The answer to `ask`.
    fn answer(&self, ask: Ask) -> String {
        let shared = self.shared();
        let done = |done: bool| to_line(&Done { done });
        match (ask, shared) {
            (Ask::Status, Some(shared)) => {
                let public = self.public().clone();
                let unreached = (!public.is_empty()).then(|| Box::new(Unreached { public }));
                to_line(&Status::Running(Box::new(Running { unreached, ..Running::of(&shared) })))
            }
            (Ask::Status, None) => {
                let status = match &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
                    Serving::Failed(why) => Status::Failed { why: why.clone() },
                    _ => Status::Starting,
                };
                to_line(&status)
            }
            (Ask::TypePin { number, pin, name }, Some(shared)) => {
                let Ok(pin) = pin.parse::<Pin>() else { return done(false) };
                done(shared.host().type_pin_for(number, pin, &name))
            }
            (Ask::Rename { key, name }, Some(shared)) => {
                done(shared.host().rename_device(&key, &name))
            }
            (Ask::Allow { key, right, allowed }, Some(shared)) => {
                done(shared.host().allow_device(&key, right, allowed))
            }
            (Ask::Forget { key }, Some(shared)) => done(shared.host().forget_device(&key)),
            (Ask::EndStream { key }, Some(shared)) => {
                shared.host().end_stream_of(&key);
                done(true)
            }
            (Ask::RequireEncryption { required }, Some(shared)) => {
                shared.host().require_encryption(required);
                done(true)
            }
            (Ask::EndIdleAfter { seconds }, Some(shared)) => {
                let limit = (seconds > 0).then(|| Duration::from_secs(seconds.into()));
                shared.host().end_idle_after(limit);
                done(true)
            }
            (Ask::Invite, Some(shared)) => to_line(&match shared.invite() {
                Ok(invitation) => Invited { invitation: Some(invitation), why: String::new() },
                Err(error) => Invited { invitation: None, why: error.to_string() },
            }),
            (Ask::Withdraw, Some(shared)) => {
                shared.host().withdraw_invitation();
                done(true)
            }
            (Ask::Cable { output }, Some(shared)) => {
                shared.choose_cable(output.as_deref());
                done(true)
            }
            // Before the host runs too: a new version may be what it needs.
            (Ask::Updates { on, busy, now }, _) => {
                self.word().say(on, busy, now);
                done(true)
            }
            (Ask::Invite, None) => {
                to_line(&Invited { invitation: None, why: "the host is not running".to_owned() })
            }
            (Ask::PutApp { id, title, runs, cover }, Some(shared)) => {
                let put = cover
                    .into_cover()
                    .and_then(|cover| shared.apps().put(Edit { id, title, runs, cover }));
                to_line(&put)
            }
            (Ask::RemoveApp { id }, Some(shared)) => to_line(&shared.apps().remove(id)),
            (Ask::TakeApps, Some(shared)) => to_line(&shared.apps().take_from_apollo()),
            (Ask::AppCover { id }, Some(shared)) => {
                to_line(&shared.apps().cover(id).map(|cover| STANDARD.encode(cover)))
            }
            (Ask::PutApp { .. } | Ask::RemoveApp { .. } | Ask::TakeApps, None) => {
                to_line(&Answered::<u32>::Err("This PC is not streamed yet.".to_owned()))
            }
            (Ask::MakePrivate { id }, _) => done(self.make_private(&id)),
            (Ask::AppCover { .. }, None) => to_line(&None::<String>),
            // Nothing to change before the host runs.
            (_, None) => done(false),
        }
    }
}

impl GivenCover {
    fn into_cover(self) -> Result<Cover, String> {
        Ok(match self {
            Self::Kept => Cover::Kept,
            Self::Usual => Cover::Usual,
            Self::Own(text) => Cover::Own(
                STANDARD.decode(text).map_err(|_| "The cover did not arrive whole.".to_owned())?,
            ),
        })
    }
}

impl From<Cover> for GivenCover {
    fn from(cover: Cover) -> Self {
        match cover {
            Cover::Kept => Self::Kept,
            Cover::Usual => Self::Usual,
            Cover::Own(bytes) => Self::Own(STANDARD.encode(bytes)),
        }
    }
}

fn to_line(value: &impl Serialize) -> String {
    let mut line = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned());
    line.push('\n');
    line
}

/// Answers whoever connects to `listener` about the host in `served`, each
/// on a thread of its own, for as long as this program runs.
pub fn serve(listener: &Listener, served: &Arc<Served>) {
    loop {
        let connection = match listener.accept() {
            Ok(connection) => connection,
            Err(error) => {
                log::warn!("the app could not connect to the host: {error}");
                // Not in a tight loop, in case it lasts.
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        let served = Arc::clone(served);
        let spawned = thread::Builder::new()
            .name("leto-host link".to_owned())
            .spawn(move || answer(connection, &served));
        if let Err(error) = spawned {
            log::warn!("the host cannot answer the app: {error}");
        }
    }
}

/// Answers the questions of one connection until it ends.
fn answer(connection: Connection, served: &Served) {
    let mut reader = BufReader::new(connection);
    loop {
        let mut line = String::new();
        match (&mut reader).take(LONGEST).read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let answer = match serde_json::from_str::<Ask>(&line) {
            Ok(ask) => served.answer(ask),
            Err(error) => {
                log::warn!("the host was asked what it does not know: {error}");
                return;
            }
        };
        if reader.get_mut().write_all(answer.as_bytes()).is_err() {
            return;
        }
    }
}

/// The app's end of the link to a host.
#[derive(Debug, Clone)]
pub struct Link {
    at: PathBuf,
}

impl Link {
    /// The host that listens at `at`.
    pub fn new(at: &Path) -> Self {
        Self { at: at.to_owned() }
    }

    /// How the host goes.
    ///
    /// # Errors
    ///
    /// When no host listens, this program may not connect, or the host
    /// does not answer.
    pub fn status(&self) -> io::Result<Status> {
        self.ask(&Ask::Status)
    }

    /// Types the code of the request `number`, with a name for the device.
    /// Returns whether the request still waited.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn type_pin(&self, number: u64, pin: Pin, name: &str) -> io::Result<bool> {
        let ask = Ask::TypePin { number, pin: pin.to_string(), name: name.to_owned() };
        Ok(self.ask::<Done>(&ask)?.done)
    }

    /// Gives the device known as `key` another name.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn rename(&self, key: &str, name: &str) -> io::Result<bool> {
        let ask = Ask::Rename { key: key.to_owned(), name: name.to_owned() };
        Ok(self.ask::<Done>(&ask)?.done)
    }

    /// Lets the device known as `key` do what `right` is for, or no longer.
    /// Only for a host that says what its devices may do
    /// ([`PairedDevice::rights`]): an earlier one does not know the question.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn allow(&self, key: &str, right: u32, allowed: bool) -> io::Result<bool> {
        Ok(self.ask::<Done>(&Ask::Allow { key: key.to_owned(), right, allowed })?.done)
    }

    /// Forgets the device known as `key`.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn forget(&self, key: &str) -> io::Result<bool> {
        Ok(self.ask::<Done>(&Ask::Forget { key: key.to_owned() })?.done)
    }

    /// Ends the stream of the device known as `key`.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn end_stream(&self, key: &str) -> io::Result<()> {
        self.ask::<Done>(&Ask::EndStream { key: key.to_owned() }).map(drop)
    }

    /// Has Windows count the public network known as `id` as private. Returns
    /// whether it does.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn make_private(&self, id: &str) -> io::Result<bool> {
        Ok(self.ask::<Done>(&Ask::MakePrivate { id: id.to_owned() })?.done)
    }

    /// Has the host refuse the streams that are not encrypted whole, or no
    /// longer. Only for a host that says whether it does
    /// ([`Running::requires_encryption`]).
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn require_encryption(&self, required: bool) -> io::Result<bool> {
        Ok(self.ask::<Done>(&Ask::RequireEncryption { required })?.done)
    }

    /// Has the host end the stream of a device that does nothing for so many
    /// seconds, or never with 0. Only for a host that says when it does
    /// ([`Running::ends_idle_after`]).
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn end_idle_after(&self, seconds: u32) -> io::Result<bool> {
        Ok(self.ask::<Done>(&Ask::EndIdleAfter { seconds })?.done)
    }

    /// Lets one device pair by the QR code that holds the answer.
    ///
    /// # Errors
    ///
    /// As [`Link::status`], and when the PC is on no network.
    pub fn invite(&self) -> io::Result<Invitation> {
        let Invited { invitation, why } = self.ask(&Ask::Invite)?;
        invitation.ok_or_else(|| io::Error::other(why))
    }

    /// Changes an app of the list, or adds one. Returns its id, or why it
    /// was not done. Only for a host that has a list ([`Running::apps`]).
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn put_app(&self, edit: Edit) -> io::Result<Result<u32, String>> {
        let Edit { id, title, runs, cover } = edit;
        self.ask(&Ask::PutApp { id, title, runs, cover: cover.into() })
    }

    /// Takes an app off the list, or says why not.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn remove_app(&self, id: u32) -> io::Result<Result<(), String>> {
        self.ask(&Ask::RemoveApp { id })
    }

    /// Has the apps of Apollo join the list. Returns how many did, or why
    /// none could.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn take_apps(&self) -> io::Result<Result<usize, String>> {
        self.ask(&Ask::TakeApps)
    }

    /// The cover of an app of the list, as a PNG file.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn app_cover(&self, id: u32) -> io::Result<Option<Vec<u8>>> {
        let cover: Option<String> = self.ask(&Ask::AppCover { id })?;
        cover.map(|text| STANDARD.decode(text).map_err(io::Error::other)).transpose()
    }

    /// The QR code is no longer shown: it no longer works.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn withdraw_invitation(&self) -> io::Result<()> {
        self.ask::<Done>(&Ask::Withdraw).map(drop)
    }

    /// Has a device's microphone play on this sound output, or on the first
    /// virtual cable Leto knows with `None`. Only for a host that says what
    /// it receives ([`Running::received`]): an earlier one does not know
    /// the question.
    ///
    /// # Errors
    ///
    /// As [`Link::status`].
    pub fn choose_cable(&self, output: Option<&str>) -> io::Result<()> {
        self.ask::<Done>(&Ask::Cable { output: output.map(str::to_owned) }).map(drop)
    }

    /// Says whether updates install themselves, whether the app is in use,
    /// and whether the person asks for one `now`.
    ///
    /// # Errors
    ///
    /// As [`Link::status`], and from a host of an earlier version.
    pub fn updates(&self, on: bool, busy: bool, now: bool) -> io::Result<()> {
        self.ask::<Done>(&Ask::Updates { on, busy, now }).map(drop)
    }

    fn ask<T: DeserializeOwned>(&self, ask: &Ask) -> io::Result<T> {
        let mut connection = pipe::connect(&self.at)?;
        connection.set_patience(Some(PATIENCE))?;
        connection.write_all(to_line(ask).as_bytes())?;
        let mut line = String::new();
        BufReader::new(connection).take(LONGEST).read_line(&mut line)?;
        if line.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the host said nothing"));
        }
        serde_json::from_str(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::received::{Camera, Given};

    #[test]
    fn a_question_and_its_answers_are_lines_both_sides_read() {
        let asks = [
            Ask::Status,
            Ask::TypePin { number: 3, pin: "1234".to_owned(), name: "Pixel".to_owned() },
            Ask::Rename { key: "ab12".to_owned(), name: "Salon".to_owned() },
            Ask::Allow { key: "ab12".to_owned(), right: 1 << 12, allowed: false },
            Ask::Forget { key: "ab12".to_owned() },
            Ask::EndStream { key: "ab12".to_owned() },
            Ask::Invite,
            Ask::Withdraw,
            Ask::Cable { output: Some("CABLE Input".to_owned()) },
            Ask::Cable { output: None },
            Ask::Updates { on: true, busy: false, now: true },
            Ask::PutApp {
                id: None,
                title: "Doom".to_owned(),
                runs: Runs { command: Some("doom.exe".to_owned()), ..Runs::default() },
                cover: Cover::Own(vec![1, 2, 3]).into(),
            },
            Ask::RemoveApp { id: 7 },
            Ask::TakeApps,
            Ask::AppCover { id: 7 },
            Ask::MakePrivate { id: "{12}".to_owned() },
            Ask::RequireEncryption { required: true },
            Ask::EndIdleAfter { seconds: 7200 },
        ];
        for ask in asks {
            let line = to_line(&ask);
            assert!(line.ends_with('\n') && !line.trim_end().contains('\n'));
            assert_eq!(serde_json::from_str::<Ask>(&line).expect("read back"), ask);
        }
        let running = Status::Running(Box::new(Running {
            id: "id".to_owned(),
            name: "Bureau (Leto)".to_owned(),
            port: 48_089,
            encodes: vec!["H.264".to_owned()],
            asking: Some(Asking {
                number: 4,
                name: "Pixel".to_owned(),
                address: Some("192.168.1.42".parse().expect("an address")),
            }),
            outcome: Some(Outcome { number: 3, paired: true }),
            devices: vec![PairedDevice {
                key: "ab12".to_owned(),
                name: "Salon".to_owned(),
                streaming: true,
                rights: Some(1 << 24),
                sends_camera: true,
                sends_microphone: false,
            }],
            invites: true,
            received: Some(Box::new(Report {
                camera: Some(Camera { size: Some((1280, 720)), pictures: 12, lost: 1 }),
                given: Given::Yes,
                heard_as: Some("CABLE Output".to_owned()),
                level: Some(40),
                cable: None,
                outputs: vec!["CABLE Input".to_owned()],
            })),
            apps: Some(Box::new(Apps {
                list: vec![Sheet {
                    id: 1,
                    title: "Desktop".to_owned(),
                    runs: Runs::default(),
                    cover: 5,
                    own_cover: false,
                }],
                beside_apollo: true,
            })),
            unreached: Some(Box::new(Unreached {
                public: vec![PublicNetwork { id: "{12}".to_owned(), name: "Livebox".to_owned() }],
            })),
            requires_encryption: Some(true),
            ends_idle_after: Some(7200),
        }));
        for status in [Status::Starting, Status::Failed { why: "No screen.".to_owned() }, running] {
            assert_eq!(serde_json::from_str::<Status>(&to_line(&status)).expect("read"), status);
        }
    }

    #[test]
    fn only_a_network_the_app_was_told_of_is_made_private() {
        let served = Served::default();
        served.on_public(vec![Network { id: "{12}".to_owned(), name: "Livebox".to_owned() }]);
        let answer = served.answer(Ask::MakePrivate { id: "{34}".to_owned() });
        assert_eq!(answer, to_line(&Done { done: false }));
        assert_eq!(served.public().len(), 1);
    }

    #[test]
    fn the_code_of_a_device_is_never_written_out() {
        let ask = Ask::TypePin { number: 3, pin: "8642".to_owned(), name: "Pixel".to_owned() };
        assert!(!format!("{ask:?}").contains("8642"));
    }
}
