//! Leto's host when it runs apart from the app: in Leto's service, which
//! Windows starts with the PC (`leto_host::service`). The app is then only
//! its window: it asks the host how it goes through the link, a few times
//! a second on a thread of its own, and hands it what the person asks.
//!
//! And setting the service up, or taking it away, which this same program
//! does as an administrator, once Windows asked the person.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use leto_core::model::Pin;
use leto_host::{
    apps::Edit,
    link::{Link, Running, Status},
    server,
    service::{self, FROM, INSTALL, NO_ROOM, OWNER, TO, UNINSTALL},
};
use leto_system::service::State;

use super::{GLANCE, Raiser};
use crate::host::invite::Answer;

/// How often the app looks at what Windows says of the service.
const SERVICE_EVERY: Duration = Duration::from_secs(2);

/// How long the app waits for the host to say whether it took a code.
const TAKEN_WITHIN: Duration = Duration::from_secs(2);

/// How long a host that does not answer is said to be starting.
const STARTS_WITHIN: Duration = Duration::from_secs(15);

/// What the link last said of the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// Nothing yet: the host may be starting.
    Nothing,
    Status(Status),
    /// The host does not let this person in: the service was set up from
    /// another account of this PC.
    Refused,
    /// The host does not answer.
    Silent,
}

/// What the person asked of the host.
enum Order {
    TypePin { number: u64, pin: Pin, name: String, taken: Sender<bool> },
    Rename { key: String, name: String },
    Allow { key: String, right: u32, allowed: bool },
    Forget { key: String },
    EndStream { key: String },
    Invite { told: Sender<Answer> },
    Withdraw,
    PutApp { edit: Edit, told: Sender<Result<u32, String>> },
    RemoveApp { id: u32, told: Sender<Result<(), String>> },
    TakeApps { told: Sender<Result<usize, String>> },
    AppCover { id: u32, told: Sender<Option<Vec<u8>>> },
    MakePrivate { id: String },
    RequireEncryption { required: bool },
    EndIdleAfter { seconds: u32 },
}

/// The host apart from the app, as the app sees it.
pub struct Apart {
    seen: Mutex<(Seen, Instant)>,
    orders: Mutex<Sender<Order>>,
    since: Instant,
    /// The sound output the person chose for a device's microphone, once
    /// the app said it.
    cable: Mutex<Option<Option<String>>>,
}

impl Apart {
    /// Starts looking at the host that listens at `at`. `window` is the
    /// handle of Leto's window, which comes back when a device asks to
    /// pair.
    pub fn start(at: PathBuf, window: Option<isize>, ctx: &egui::Context) -> Arc<Self> {
        let (orders, ordered) = mpsc::channel();
        let apart = Arc::new(Self {
            seen: Mutex::new((Seen::Nothing, Instant::now())),
            orders: Mutex::new(orders),
            since: Instant::now(),
            cable: Mutex::new(None),
        });
        let looking = {
            let (apart, ctx) = (Arc::downgrade(&apart), ctx.clone());
            move || look(&apart, &ordered, &Link::new(&at), window, &ctx)
        };
        if let Err(error) = thread::Builder::new().name("leto-host apart".to_owned()).spawn(looking)
        {
            log::warn!("the app cannot reach the host of the service: {error}");
        }
        apart
    }

    /// What the link last said.
    pub fn seen(&self) -> Seen {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).0.clone()
    }

    /// The host, while it streams this PC.
    pub fn now(&self) -> Option<Running> {
        match self.seen() {
            Seen::Status(Status::Running(running)) => Some(*running),
            _ => None,
        }
    }

    /// Whether a host that says nothing yet may still be starting.
    pub fn may_be_starting(&self) -> bool {
        self.since.elapsed() < STARTS_WITHIN
    }

    fn order(&self, order: Order) {
        let _ = self.orders.lock().unwrap_or_else(PoisonError::into_inner).send(order);
    }

    /// Types the code of the request `number`. Returns whether the request
    /// still waited, or, when the host is slow to say, that it may have.
    pub fn type_pin_for(&self, number: u64, pin: Pin, name: &str) -> bool {
        let (taken, told) = mpsc::channel();
        self.order(Order::TypePin { number, pin, name: name.to_owned(), taken });
        told.recv_timeout(TAKEN_WITHIN).unwrap_or(true)
    }

    pub fn rename(&self, key: &str, name: &str) {
        self.order(Order::Rename { key: key.to_owned(), name: name.to_owned() });
    }

    pub fn allow(&self, key: &str, right: u32, allowed: bool) {
        self.order(Order::Allow { key: key.to_owned(), right, allowed });
    }

    pub fn forget(&self, key: &str) {
        self.order(Order::Forget { key: key.to_owned() });
    }

    /// Has a device's microphone play on this sound output. Told whenever
    /// the host plays it elsewhere: it may not have started yet, or start
    /// again.
    pub fn choose_cable(&self, output: Option<&str>) {
        *self.cable.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(output.map(str::to_owned));
    }

    pub fn end_stream_of(&self, key: &str) {
        self.order(Order::EndStream { key: key.to_owned() });
    }

    /// Has Windows count a public network as private.
    pub fn make_private(&self, id: String) {
        self.order(Order::MakePrivate { id });
    }

    /// Has the host refuse the streams that are not encrypted whole.
    pub fn require_encryption(&self, required: bool) {
        self.order(Order::RequireEncryption { required });
    }

    /// Has the host end the stream of a device that does nothing.
    pub fn end_idle_after(&self, seconds: u32) {
        self.order(Order::EndIdleAfter { seconds });
    }

    /// Asks for the QR code a device pairs by, and hands it to `told`.
    pub fn invite(&self, told: Sender<Answer>) {
        self.order(Order::Invite { told });
    }

    /// The QR code is no longer on screen.
    pub fn withdraw_invitation(&self) {
        self.order(Order::Withdraw);
    }

    /// Changes an app of the list, or adds one, and says to `told` how it
    /// went, as the three after it do.
    pub fn put_app(&self, edit: Edit, told: Sender<Result<u32, String>>) {
        self.order(Order::PutApp { edit, told });
    }

    pub fn remove_app(&self, id: u32, told: Sender<Result<(), String>>) {
        self.order(Order::RemoveApp { id, told });
    }

    pub fn take_apps(&self, told: Sender<Result<usize, String>>) {
        self.order(Order::TakeApps { told });
    }

    pub fn app_cover(&self, id: u32, told: Sender<Option<Vec<u8>>>) {
        self.order(Order::AppCover { id, told });
    }
}

/// Hands the host what the person asks, and looks at it a few times a
/// second, until the app no longer needs it.
fn look(
    apart: &Weak<Apart>,
    ordered: &Receiver<Order>,
    link: &Link,
    window: Option<isize>,
    ctx: &egui::Context,
) {
    let mut raiser = Raiser::default();
    loop {
        match ordered.recv_timeout(GLANCE) {
            Ok(order) => hand(link, order),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let seen = match link.status() {
            Ok(status) => Seen::Status(status),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Seen::Refused,
            Err(_) => Seen::Silent,
        };
        let asking = match &seen {
            Seen::Status(Status::Running(running)) => {
                running.asking.as_ref().map(|asking| asking.number)
            }
            _ => None,
        };
        // Only a host that takes a microphone knows what it plays on.
        let plays_on = match &seen {
            Seen::Status(Status::Running(running)) => {
                running.received.as_ref().map(|received| received.cable.clone())
            }
            _ => None,
        };
        // Held for the time of a look: the app lets go of the host when
        // the person turns it off, not when this thread next wakes.
        let Some(apart) = apart.upgrade() else { return };
        let changed = {
            let mut kept = apart.seen.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = kept.0 != seen;
            *kept = (seen, Instant::now());
            changed
        };
        let cable = apart.cable.lock().unwrap_or_else(PoisonError::into_inner).clone();
        drop(apart);
        if let (Some(cable), Some(plays_on)) = (cable, plays_on)
            && cable != plays_on
            && let Err(error) = link.choose_cable(cable.as_deref())
        {
            log::warn!("the host of the service did not take the output chosen: {error}");
        }
        if changed {
            ctx.request_repaint();
        }
        raiser.saw(asking, window, ctx);
    }
}

fn hand(link: &Link, order: Order) {
    let done = match order {
        Order::TypePin { number, pin, name, taken } => {
            let answer = link.type_pin(number, pin, &name);
            let _ = taken.send(*answer.as_ref().unwrap_or(&false));
            answer.map(drop)
        }
        Order::Rename { key, name } => link.rename(&key, &name).map(drop),
        Order::Allow { key, right, allowed } => link.allow(&key, right, allowed).map(drop),
        Order::Forget { key } => link.forget(&key).map(drop),
        Order::EndStream { key } => link.end_stream(&key),
        Order::Invite { told } => {
            let answer = link.invite();
            let _ = told.send(match &answer {
                Ok(invitation) => Ok(invitation.clone()),
                Err(error) => Err(format!("{error}.")),
            });
            answer.map(drop)
        }
        Order::MakePrivate { id } => link.make_private(&id).map(drop),
        Order::RequireEncryption { required } => link.require_encryption(required).map(drop),
        Order::EndIdleAfter { seconds } => link.end_idle_after(seconds).map(drop),
        Order::Withdraw => link.withdraw_invitation(),
        // Whoever waits is told by its silence when the host did not answer.
        Order::PutApp { edit, told } => link.put_app(edit).map(|put| drop(told.send(put))),
        Order::RemoveApp { id, told } => link.remove_app(id).map(|gone| drop(told.send(gone))),
        Order::TakeApps { told } => link.take_apps().map(|took| drop(told.send(took))),
        Order::AppCover { id, told } => link.app_cover(id).map(|cover| drop(told.send(cover))),
    };
    if let Err(error) = done {
        log::warn!("the host of the service did not take what was asked: {error}");
    }
}

/// What the app asks of Leto's service, as an administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Set it up: it takes over the host of the app.
    SetUp,
    /// Bring it to this copy of Leto.
    Update,
    /// Take it away: the app takes the host back, and streams this PC
    /// itself, or not at all with `then_off`.
    TakeAway { then_off: bool },
}

/// How a change went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    Done,
    /// The person did not let Windows do it.
    Refused,
    /// It failed: why, in words for the person.
    Failed(String),
}

/// A change under way, on a thread of its own: Windows asks the person
/// first, for as long as they take.
pub struct Changing {
    pub what: Change,
    done: Receiver<Changed>,
}

impl Changing {
    /// Has this same program make `what` as an administrator. `kept` is the
    /// folder of the app's own host.
    pub fn start(what: Change, kept: Option<PathBuf>, ctx: &egui::Context) -> Self {
        let (tell, done) = mpsc::channel();
        let ctx = ctx.clone();
        let changing = move || {
            let changed = change(what, kept.as_ref());
            if let Changed::Failed(why) = &changed {
                log::warn!("Leto's service was not changed: {why}");
            }
            let _ = tell.send(changed);
            ctx.request_repaint();
        };
        if let Err(error) =
            thread::Builder::new().name("leto-service change".to_owned()).spawn(changing)
        {
            let (tell, failed) = mpsc::channel();
            let _ = tell.send(Changed::Failed(error.to_string()));
            return Self { what, done: failed };
        }
        Self { what, done }
    }

    /// How it went, once it is over.
    pub fn over(&self) -> Option<Changed> {
        match self.done.try_recv() {
            Ok(changed) => Some(changed),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Changed::Failed("Leto stopped before it was done.".to_owned()))
            }
        }
    }
}

fn change(what: Change, kept: Option<&PathBuf>) -> Changed {
    // The administrator may be of another account, who does not open what
    // is locked for this one.
    if let (Change::SetUp, Some(kept)) = (what, kept)
        && let Err(error) = server::ready_to_pass_on(kept)
    {
        return Changed::Failed(format!("what this PC is known by is not passed on: {error}."));
    }
    let changed = asked(what, kept);
    if let Some(kept) = kept {
        lock_kept(kept);
    }
    changed
}

/// Locks the key of the app's own host for the person again, whether the
/// service has it now or gave it back.
pub(super) fn lock_kept(kept: &Path) {
    if let Err(error) = server::lock_kept(kept) {
        log::warn!("the key of this PC as a host is not locked: {error}");
    }
}

/// Has this same program make `what` as an administrator, once Windows
/// asked the person.
fn asked(what: Change, kept: Option<&PathBuf>) -> Changed {
    let kept = kept.map(|kept| kept.to_string_lossy().into_owned());
    let mut arguments: Vec<String> = Vec::new();
    match what {
        Change::SetUp | Change::Update => {
            arguments.push(INSTALL.to_owned());
            match leto_system::service::person() {
                Ok(person) => arguments.extend([OWNER.to_owned(), person]),
                Err(error) => {
                    return Changed::Failed(format!("Windows does not say who you are: {error}."));
                }
            }
            arguments.extend(kept.map(|kept| [FROM.to_owned(), kept]).into_iter().flatten());
        }
        Change::TakeAway { .. } => {
            arguments.push(UNINSTALL.to_owned());
            arguments.extend(kept.map(|kept| [TO.to_owned(), kept]).into_iter().flatten());
        }
    }
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let folder = leto_system::service::data_folder()
        .map_or_else(|_| r"C:\ProgramData\Leto".to_owned(), |folder| folder.display().to_string());
    match leto_system::elevate::run_as_administrator(&arguments) {
        Ok(Some(0)) => Changed::Done,
        Ok(Some(code)) if code == u32::from(NO_ROOM) => {
            Changed::Failed(format!("its folder, {folder}, could not be made."))
        }
        Ok(Some(code)) => Changed::Failed(format!(
            "it ended with the code {code}. What went wrong is in {folder}\\logs\\leto-install.txt."
        )),
        Ok(None) => Changed::Refused,
        Err(error) => Changed::Failed(format!("Windows could not start it: {error}.")),
    }
}

/// What the app knows of the host apart from it, looked at now and then.
#[derive(Debug)]
pub struct Service {
    state: State,
    looked: Option<Instant>,
    /// The service runs another copy of Leto than this one.
    other_copy: bool,
    /// Windows did not say once already: it is not said again.
    unsaid: bool,
}

impl Default for Service {
    fn default() -> Self {
        Self { state: State::Missing, looked: None, other_copy: false, unsaid: false }
    }
}

impl Service {
    /// Looks again when it is time, or at once with `now`.
    pub fn look(&mut self, now: bool) {
        if !now && self.looked.is_some_and(|at| at.elapsed() < SERVICE_EVERY) {
            return;
        }
        self.looked = Some(Instant::now());
        let Ok(settings) = leto_client::default_directory() else { return };
        self.state = match service::state(&settings) {
            Ok(state) => state,
            Err(error) => {
                if !std::mem::replace(&mut self.unsaid, true) {
                    log::warn!("Windows does not say whether Leto's service is set up: {error}");
                }
                State::Missing
            }
        };
        self.other_copy = self.state != State::Missing && other_copy();
    }

    /// Whether a host apart from the app streams this PC, or will: the app
    /// leaves the PC to it.
    pub fn hosts(&self) -> bool {
        self.state != State::Missing
    }

    /// Whether the service is set up, and stopped.
    pub fn stopped(&self) -> bool {
        self.state == State::Stopped
    }

    pub const fn other_copy(&self) -> bool {
        self.other_copy
    }
}

/// Whether the program of the service is another copy of Leto than this
/// one: not of the same size, or not from the same moment.
fn other_copy() -> bool {
    if !cfg!(windows) {
        return false;
    }
    let (Ok(here), Ok(there)) = (std::env::current_exe(), leto_system::service::program_folder())
    else {
        return false;
    };
    let about = |path: &std::path::Path| {
        std::fs::metadata(path).ok().map(|about| (about.len(), about.modified().ok()))
    };
    match (about(&here), about(&there.join("leto.exe"))) {
        (Some(here), Some(there)) => here != there,
        _ => false,
    }
}

/// Where the host apart from the app listens, and the folder of the app's
/// own host.
pub fn places() -> Option<(PathBuf, PathBuf)> {
    let settings = leto_client::default_directory().ok()?;
    Some((service::link_at(&settings), settings.join(super::FOLDER)))
}

/// The folder of the logs of the host apart from the app, for the person.
pub fn logs() -> String {
    leto_client::default_directory()
        .ok()
        .and_then(|settings| service::folder(&settings).ok())
        .map_or_else(
            || "the folder of Leto's logs".to_owned(),
            |folder| leto_client::logs::folder(&folder).display().to_string(),
        )
}
