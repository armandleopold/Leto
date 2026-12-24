//! This PC streamed by Leto itself, with no Apollo and no Sunshine: the
//! card of "This PC" that turns it on and says how it goes, the window
//! that asks for the code of a device that wants to pair, the devices
//! paired with it, for their cards on the first screen and their pages, and
//! the apps they start: see `list`.
//! See `leto_host::desktop`.
//!
//! The host runs in the app, or apart from it in Leto's service, which
//! Windows starts with the PC before anyone signs in: see `apart`. The app
//! then shows the same card, window and devices, through the link to that
//! host.
//!
//! It is a trial beside Apollo, on ports of its own. A device watches,
//! listens, uses the keyboard and the mouse, plays with its gamepads where
//! the PC has the driver that plugs them, and sends its camera and its
//! microphone to the apps of the PC.

mod apart;
mod list;

use std::{
    collections::BTreeMap,
    io,
    net::IpAddr,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use egui::{
    Align, Align2, Event, FontId, Key, Layout, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo, vec2,
};
use leto_core::model::Pin;
use leto_host::{
    apps::Edit,
    desktop::{self, Shared, Sharing},
    invite::{LASTS, main_address},
    link::{PublicNetwork, Running, Status},
    received::Report,
    rights::{EVERY_RIGHT, RIGHTS},
    server::{Asking, Outcome, PairedDevice},
};
use leto_system::pads;

use self::apart::{Apart, Change, Changed, Changing, Seen, Service};
use self::list::List;
use super::{
    Preview, camera, card, doing, dot,
    invite::{Answer, Code, Host},
    microphone, pace, registered,
};
use crate::{
    settings::ClientIcon,
    theme,
    ui::{
        icons,
        pcs::{Client, Opened},
        settings::{LIST_WIDTH, SWITCH_WIDTH, row},
        widgets,
    },
};

/// The folder of Leto's settings that holds who this PC is as a host, and
/// the devices paired with it.
const FOLDER: &str = "host";

/// That folder, for the person this program runs as.
pub fn kept() -> Option<std::path::PathBuf> {
    apart::places().map(|(_, kept)| kept)
}

/// Locks the key an earlier Leto left there in clear, on a thread of its
/// own: once the service streams this PC, no host of the app reads it, and
/// it is the same key.
fn lock_kept() {
    if !leto_system::secret::LOCKS {
        return;
    }
    let Some(kept) = kept() else { return };
    let locking = move || apart::lock_kept(&kept);
    if let Err(error) = thread::Builder::new().name("leto-host key".to_owned()).spawn(locking) {
        log::warn!("the key of this PC as a host is not looked at: {error}");
    }
}

/// What the card says on a PC without the driver that plugs gamepads.
const NO_GAMEPADS: &str = "Gamepads are not passed on: this PC lacks the ViGEmBus driver that \
                           plugs them. Leto's installer for Windows adds it, from leto.re. Stream again once it is there.";

/// How often the card looks at what changed while nobody touches it.
const GLANCE: Duration = Duration::from_millis(250);

/// How long a pairing is given to end once its code was typed. A device
/// that is still there ends it within a second.
const ENDS_WITHIN: Duration = Duration::from_secs(8);

/// How long the window that asks for a code stays away once the person put
/// it away, whoever asks meanwhile: a device that asks again and again does
/// not keep it in the way of everything else.
const AWAY_FOR: Duration = Duration::from_secs(10);

/// How often Leto's window is put above the others for a device that asks,
/// at most: the same goes for the window itself.
const RAISED_EVERY: Duration = Duration::from_secs(10);

/// The longest name a device is given here, in letters: what a device says
/// of itself is cut to as many.
const NAME_LENGTH: usize = 40;

/// What a device paired with Leto itself is said to be, under its name.
const PAIRED_WITH_LETO: &str = "Paired with Leto itself";

enum State {
    Off,
    /// Finding out what this PC encodes, which starts each encoder once
    /// and can take a second: not on the thread that draws.
    Starting(Receiver<io::Result<Shared>>),
    /// Shared with the thread that brings Leto's window back when a device
    /// asks to pair.
    Running(Arc<Shared>),
    /// Streamed by the host apart from the app, in Leto's service.
    Apart(Arc<Apart>),
    /// Asked to, and could not: why, in words for the person.
    Stopped(String),
}

/// Where the host that streams this PC is to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Nowhere: this PC is not streamed, or the host changes hands.
    Nowhere,
    /// In the app.
    Here,
    /// In Leto's service.
    Apart,
}

/// After how long the stream of a device that does nothing ends, as the
/// advanced settings offer it: in seconds, 0 for never.
const IDLE_CHOICES: [u32; 10] =
    [0, 60, 5 * 60, 10 * 60, 30 * 60, 2 * 3600, 4 * 3600, 8 * 3600, 12 * 3600, 24 * 3600];

/// Such a time in words.
fn idle_name(seconds: u32) -> String {
    let (count, unit) = match seconds {
        0 => return "Never".to_owned(),
        hours if hours % 3600 == 0 => (hours / 3600, "hour"),
        minutes if minutes % 60 == 0 => (minutes / 60, "minute"),
        _ => (seconds, "second"),
    };
    format!("After {count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// The host that streams this PC, in the app or apart from it.
enum Hosting<'a> {
    Here(&'a Shared),
    Apart(&'a Apart),
}

impl Hosting<'_> {
    /// The host, as the card, the window and the pages show it: nothing
    /// while the host apart from the app does not stream yet.
    fn now(&self) -> Option<Running> {
        match self {
            Self::Here(shared) => Some(Running::of(shared)),
            Self::Apart(apart) => apart.now(),
        }
    }

    /// Types the code of the request `number`. Returns whether the request
    /// still waited.
    fn type_pin_for(&self, number: u64, pin: Pin, name: &str) -> bool {
        match self {
            Self::Here(shared) => shared.host().type_pin_for(number, pin, name),
            Self::Apart(apart) => apart.type_pin_for(number, pin, name),
        }
    }

    fn rename(&self, key: &str, name: &str) {
        match self {
            Self::Here(shared) => {
                shared.host().rename_device(key, name);
            }
            Self::Apart(apart) => apart.rename(key, name),
        }
    }

    /// Lets the device known as `key` do what `right` is for, or no longer.
    fn allow(&self, key: &str, right: u32, allowed: bool) {
        match self {
            Self::Here(shared) => {
                shared.host().allow_device(key, right, allowed);
            }
            Self::Apart(apart) => apart.allow(key, right, allowed),
        }
    }

    fn forget(&self, key: &str) {
        match self {
            Self::Here(shared) => {
                shared.host().forget_device(key);
            }
            Self::Apart(apart) => apart.forget(key),
        }
    }

    /// Has a device's microphone play on this sound output, or on the first
    /// virtual cable Leto knows with `None`.
    fn choose_cable(&self, output: Option<&str>) {
        match self {
            Self::Here(shared) => shared.choose_cable(output),
            Self::Apart(apart) => apart.choose_cable(output),
        }
    }

    /// Refuses the streams that are not encrypted whole, or no longer.
    fn require_encryption(&self, required: bool) {
        match self {
            Self::Here(shared) => shared.host().require_encryption(required),
            Self::Apart(apart) => apart.require_encryption(required),
        }
    }

    /// Ends the stream of a device that does nothing for so many seconds, or
    /// never with 0.
    fn end_idle_after(&self, seconds: u32) {
        match self {
            Self::Here(shared) => {
                let limit = (seconds > 0).then(|| Duration::from_secs(seconds.into()));
                shared.host().end_idle_after(limit);
            }
            Self::Apart(apart) => apart.end_idle_after(seconds),
        }
    }

    /// The last picture of the camera a device sends. The host apart from
    /// the app keeps it: the link carries no pictures.
    fn seen(&self) -> Option<Arc<leto_host::camera::Seen>> {
        match self {
            Self::Here(shared) => shared.host().seen(),
            Self::Apart(_) => None,
        }
    }

    fn end_stream_of(&self, key: &str) {
        match self {
            Self::Here(shared) => shared.host().end_stream_of(key),
            Self::Apart(apart) => apart.end_stream_of(key),
        }
    }

    /// Asks for the QR code a device pairs by, and hands it to `told`.
    fn invite(&self, told: Sender<Answer>) {
        match self {
            Self::Here(shared) => {
                let _ = told.send(shared.invite().map_err(|error| format!("{error}.")));
            }
            Self::Apart(apart) => apart.invite(told),
        }
    }

    /// The QR code is no longer on screen: it no longer works.
    fn withdraw_invitation(&self) {
        match self {
            Self::Here(shared) => shared.host().withdraw_invitation(),
            Self::Apart(apart) => apart.withdraw_invitation(),
        }
    }

    /// Changes an app of the list, or adds one, and says to `told` how it
    /// went, as the three after it do.
    fn put_app(&self, edit: Edit, told: Sender<Result<u32, String>>) {
        match self {
            Self::Here(shared) => drop(told.send(shared.apps().put(edit))),
            Self::Apart(apart) => apart.put_app(edit, told),
        }
    }

    fn remove_app(&self, id: u32, told: Sender<Result<(), String>>) {
        match self {
            Self::Here(shared) => drop(told.send(shared.apps().remove(id))),
            Self::Apart(apart) => apart.remove_app(id, told),
        }
    }

    fn take_apps(&self, told: Sender<Result<usize, String>>) {
        match self {
            Self::Here(shared) => drop(told.send(shared.apps().take_from_apollo())),
            Self::Apart(apart) => apart.take_apps(told),
        }
    }

    fn app_cover(&self, id: u32, told: Sender<Option<Vec<u8>>>) {
        match self {
            Self::Here(shared) => drop(told.send(shared.apps().cover(id))),
            Self::Apart(apart) => apart.app_cover(id, told),
        }
    }
}

/// The host that streams this PC, while one does.
fn hosting(state: &State) -> Option<Hosting<'_>> {
    match state {
        State::Running(shared) => Some(Hosting::Here(shared)),
        State::Apart(apart) => Some(Hosting::Apart(apart)),
        State::Off | State::Starting(_) | State::Stopped(_) => None,
    }
}

/// How far the window that asks for a code is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The person types the code the device shows.
    Typing,
    /// The code went to the device, at this moment.
    Sent(Instant),
    /// It is over, since this moment.
    Over(End, Instant),
}

/// How a request to pair ended, as the window says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Paired,
    /// The code typed is not the one the device shows.
    WrongCode,
    /// The device did not go on once its code was typed.
    Silent,
    /// The device stopped asking before its code was typed.
    Left,
}

impl End {
    /// How long the window says it before it goes by itself, where it
    /// does: a window that goes while the person reaches for it hands their
    /// Enter, or their click, to the screen under it.
    const fn said_for(self) -> Option<Duration> {
        match self {
            // Nobody may be there to close it.
            Self::Left => Some(Duration::from_secs(8)),
            // The person typed a code a moment ago, and reads what came of
            // it.
            Self::Paired | Self::WrongCode | Self::Silent => None,
        }
    }
}

/// A request to pair, as the window shows it, and what was typed for it.
#[derive(Debug)]
struct Request {
    asking: Asking,
    code: String,
    name: String,
    step: Step,
    /// The code was given the keyboard, as it is once when the window
    /// opens.
    held: bool,
}

/// What the person asked of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pressed {
    Pair,
    /// Not now: the device goes on waiting.
    Away,
    Close,
}

/// The window that asks for the code of a device, from one frame to the
/// next.
#[derive(Debug, Default)]
struct Window {
    /// What it shows, while it shows.
    shown: Option<Request>,
    /// The request the person put it away on, and when. Never while it
    /// shows.
    away: Option<(u64, Instant)>,
}

impl Window {
    /// Follows the host: `asking` is the device that waits for its code,
    /// and `outcome` how the last pairing whose code was typed ended.
    /// Returns whether the window opened by itself.
    fn follow(&mut self, asking: Option<&Asking>, outcome: Option<Outcome>, now: Instant) -> bool {
        let shown = self.shown.as_ref().map(|request| request.asking.number);
        // A request the window does not show takes it, whatever it said of
        // an earlier one: the host is with the last device that asked.
        if let Some(asking) = asking.filter(|asking| Some(asking.number) != shown) {
            let away = self.away.is_some_and(|(number, at)| {
                number == asking.number || now.saturating_duration_since(at) < AWAY_FOR
            });
            if !away {
                self.open(asking);
                return true;
            }
        }
        let Some(request) = &mut self.shown else { return false };
        match request.step {
            Step::Typing => {
                if asking.is_none_or(|asking| asking.number != request.asking.number) {
                    request.step = Step::Over(End::Left, now);
                }
            }
            Step::Sent(at) => {
                let ended = outcome.filter(|outcome| outcome.number == request.asking.number);
                if let Some(outcome) = ended {
                    let end = if outcome.paired { End::Paired } else { End::WrongCode };
                    request.step = Step::Over(end, now);
                } else if now.saturating_duration_since(at) >= ENDS_WITHIN {
                    request.step = Step::Over(End::Silent, now);
                }
            }
            Step::Over(end, at) => {
                let said = end
                    .said_for()
                    .is_some_and(|said_for| now.saturating_duration_since(at) >= said_for);
                if said {
                    self.shown = None;
                }
            }
        }
        false
    }

    /// Shows the window for this request.
    fn open(&mut self, asking: &Asking) {
        self.away = None;
        self.shown = Some(Request {
            asking: asking.clone(),
            code: String::new(),
            name: asking.name.clone(),
            step: Step::Typing,
            held: false,
        });
    }

    /// The person wants the window gone. A request whose code is still to
    /// type stays away from then on, and any other for a moment.
    fn close(&mut self, now: Instant) {
        if let Some(request) = self.shown.take()
            && request.step == Step::Typing
        {
            self.away = Some((request.asking.number, now));
        }
    }

    /// When to look again for the window to open by itself: a device asks,
    /// and the person put the window away a moment ago on another request.
    fn opens_in(&self, asking: Option<&Asking>, now: Instant) -> Option<Duration> {
        let (asking, (number, at)) = (asking?, self.away?);
        if self.shown.is_some() || number == asking.number {
            return None;
        }
        Some(AWAY_FOR.saturating_sub(now.saturating_duration_since(at)))
    }
}

/// This PC as a host of its own, for as long as the app runs.
pub struct Own {
    state: State,
    /// The address of this PC on its network, for the person to type on a
    /// device.
    address: Option<IpAddr>,
    /// Whether the gamepads of a device can be plugged into this PC: true
    /// where the driver that does it answers, and where there is nothing
    /// to say about it.
    gamepads: bool,
    /// The window that asks for the code of a device that wants to pair.
    window: Window,
    /// The device whose page is open, and its name as it is typed there.
    naming: Option<(String, String)>,
    /// The device the owner is asked again about before it is forgotten.
    unpairing: Option<String>,
    /// What Windows says of Leto's service, looked at now and then.
    service: Service,
    /// Leto's service being set up or taken away, once Windows asked.
    changing: Option<Changing>,
    /// The last change of the service that was not made, and why.
    unchanged: Option<(Change, Changed)>,
    /// The QR code a device pairs by, on the page that pairs one.
    code: Code,
    /// What the camera a device sends sees, as last drawn.
    camera: Preview,
    /// The sound output chosen for a device's microphone, as last told to
    /// the host.
    cable: Option<Option<String>>,
    /// The apps devices start on this PC, as their owner changes them.
    apps: List,
    /// The handle of Leto's window, which the one that chooses a file
    /// opens over.
    handle: Option<isize>,
    /// The key of this PC as a host was looked at, see [`lock_kept`].
    key_seen: bool,
}

impl Default for Own {
    fn default() -> Self {
        Self {
            state: State::Off,
            address: None,
            gamepads: true,
            window: Window::default(),
            naming: None,
            unpairing: None,
            service: Service::default(),
            changing: None,
            unchanged: None,
            code: Code::default(),
            camera: None,
            cable: None,
            apps: List::default(),
            handle: None,
            key_seen: false,
        }
    }
}

impl Own {
    /// Streams this PC or stops, as the setting says: called every frame.
    /// `wanted` is the setting, which stays on for as long as Leto's
    /// service streams this PC. `window` is the handle of Leto's window,
    /// which comes back when a device asks to pair, and `cable` the setting
    /// of the sound output a device's microphone plays on.
    pub fn follow(
        &mut self,
        wanted: &mut bool,
        cable: Option<&str>,
        window: Option<isize>,
        ctx: &egui::Context,
    ) {
        self.handle = window;
        if !std::mem::replace(&mut self.key_seen, true) {
            lock_kept();
        }
        self.service.look(false);
        if self.code.follow(ctx)
            && let Some(hosting) = hosting(&self.state)
        {
            hosting.withdraw_invitation();
        }
        if let Some(changing) = &self.changing
            && let Some(changed) = changing.over()
        {
            let what = changing.what;
            self.changing = None;
            self.service.look(true);
            if changed == Changed::Done {
                if what == (Change::TakeAway { then_off: true }) {
                    *wanted = false;
                }
            } else {
                // On Windows, streaming this PC is the service: without it,
                // the switch goes back off.
                if what == Change::SetUp && !self.service.hosts() {
                    *wanted = false;
                }
                self.unchanged = Some((what, changed));
            }
        }
        // The service streams this PC whatever the app does: the switch
        // says so.
        if cfg!(windows) && self.service.hosts() && self.changing.is_none() {
            *wanted = true;
        }
        let place = match self.changing.as_ref().map(|changing| changing.what) {
            // Neither the app nor the service holds the host while it
            // changes hands.
            Some(Change::SetUp | Change::TakeAway { .. }) => Place::Nowhere,
            Some(Change::Update) => Place::Apart,
            None if !*wanted => Place::Nowhere,
            None if self.service.hosts() => Place::Apart,
            None => Place::Here,
        };
        match (place, &self.state) {
            (Place::Nowhere, State::Off) | (Place::Apart, State::Apart(_)) => {}
            (Place::Nowhere, _) => self.off(),
            (Place::Apart, _) => self.go_apart(window, ctx),
            (Place::Here, State::Off) => self.start(),
            (Place::Here, State::Apart(_)) => {
                self.off();
                self.start();
            }
            (Place::Here, State::Starting(_)) => self.started(window, ctx),
            (Place::Here, State::Running(_) | State::Stopped(_)) => {}
        }
        // Told to each host once, and again when it changes.
        if self.cable.as_ref().is_none_or(|told| told.as_deref() != cable)
            && let Some(hosting) = hosting(&self.state)
        {
            hosting.choose_cable(cable);
            self.cable = Some(cable.map(str::to_owned));
        }
    }

    fn off(&mut self) {
        self.state = State::Off;
        self.window = Window::default();
        self.camera = None;
        self.cable = None;
        self.apps.forget();
    }

    /// Whether the page of an app is open, over the screen of this PC.
    pub fn edits_app(&self) -> bool {
        self.apps.editing() && hosting(&self.state).is_some_and(|hosting| hosting.now().is_some())
    }

    /// Closes the page of an app. Returns whether one was open.
    pub fn leave_app(&mut self) -> bool {
        self.apps.close()
    }

    /// The page of an app, while it is open.
    pub fn show_app(&mut self, ui: &mut Ui) {
        let Some(hosting) = hosting(&self.state) else { return };
        let Some(now) = hosting.now() else { return };
        self.apps.page(ui, &hosting, &now, self.handle);
    }

    fn start(&mut self) {
        self.address = main_address();
        let (tell, told) = mpsc::channel();
        let spawned = thread::Builder::new().name("leto-host start".to_owned()).spawn(move || {
            let started = leto_client::default_directory()
                .map_err(io::Error::other)
                .and_then(|folder| desktop::start_here(&folder.join(FOLDER), &Sharing::default()));
            let _ = tell.send(started);
        });
        match spawned {
            Ok(_) => self.state = State::Starting(told),
            Err(error) => self.stopped(&error),
        }
    }

    /// Takes the host that started, once it did.
    fn started(&mut self, window: Option<isize>, ctx: &egui::Context) {
        let State::Starting(started) = &self.state else { return };
        match started.try_recv() {
            Ok(Ok(shared)) => {
                self.gamepads = gamepads();
                let shared = Arc::new(shared);
                watch(&shared, window, ctx.clone());
                self.state = State::Running(shared);
            }
            Ok(Err(error)) => self.stopped(&error),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.state = State::Stopped("Leto could not start streaming this PC.".into());
            }
        }
    }

    /// Leaves this PC to the host apart from the app.
    fn go_apart(&mut self, window: Option<isize>, ctx: &egui::Context) {
        self.off();
        let Some((at, _)) = apart::places() else { return };
        log::info!("this PC is streamed by the host apart from the app: the app only shows it");
        self.address = main_address();
        self.gamepads = gamepads();
        self.state = State::Apart(Apart::start(at, window, ctx));
    }

    fn stopped(&mut self, error: &io::Error) {
        let why = match error.kind() {
            io::ErrorKind::AddrInUse => format!(
                "A port Leto needs is taken ({error}). Leto may already be running on this PC: \
                 look beside the clock."
            ),
            _ => {
                let mut why = error.to_string();
                if let Some(first) = why.get(..1).map(str::to_uppercase) {
                    why.replace_range(..1, &first);
                }
                format!("{why}.")
            }
        };
        log::warn!("this PC is not streamed by Leto itself: {why}");
        self.state = State::Stopped(why);
    }

    /// Has Leto's service changed as `what` says, once Windows asked the
    /// person.
    fn change(&mut self, what: Change, ctx: &egui::Context) {
        if self.changing.is_some() {
            return;
        }
        log::info!("Leto's service is asked to change: {what:?}");
        self.unchanged = None;
        let kept = kept();
        self.changing = Some(Changing::start(what, kept, ctx));
    }

    /// The card of the settings that turns it on. `wanted` is the setting.
    pub fn show_switch(&mut self, ui: &mut Ui, wanted: &mut bool) {
        let mut change = None;
        card(ui, "Stream this PC with Leto itself", |ui| {
            let was = *wanted;
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 64.0).max(120.0));
                    ui.add(
                        egui::Label::new(widgets::dim(
                            "A trial: Leto streams the screen and the sound of this PC \
                             itself, with no Apollo and no Sunshine. It uses ports of its \
                             own, so both run side by side. A device sees the screen, hears \
                             the PC, uses its keyboard and mouse, plays with its gamepads, and \
                             sends its camera and its microphone.",
                        ))
                        .wrap(),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(self.changing.is_none(), |ui| {
                        widgets::switch(ui, wanted, "Stream this PC with Leto itself");
                    });
                });
            });
            // Leto's service streams this PC until it is taken away, which
            // Windows asks the person first.
            if was && !*wanted && cfg!(windows) && self.service.hosts() {
                *wanted = true;
                change = Some(Change::TakeAway { then_off: true });
            }
            // On Windows, the switch sets Leto's service up, which streams
            // this PC from the moment Windows starts, as Apollo's does.
            if !was && *wanted && cfg!(windows) && !self.service.hosts() {
                change = Some(Change::SetUp);
            }
            if cfg!(windows) {
                change = change.or(self.with_windows(ui));
            }
            if let Some(said) = self.said() {
                ui.add_space(4.0);
                ui.label(widgets::dim(said).size(theme::SMALL));
            }
        });
        if let Some(change) = change {
            self.change(change, ui.ctx());
        }
    }

    /// The card of the advanced settings about its streams, while it runs.
    pub fn show_advanced(&self, ui: &mut Ui) {
        let Some(hosting) = hosting(&self.state) else { return };
        let Some(now) = hosting.now() else { return };
        card(ui, "This PC, streamed by Leto itself", |ui| {
            if let Some(before) = now.ends_idle_after {
                let mut after = before;
                let about = "Ends the stream of a device whose keyboard, mouse and gamepads are \
                             not used for this long. A film or music that plays on this PC keeps \
                             the stream. What runs here stays open.";
                row(ui, "End an idle stream", about, LIST_WIDTH, |ui| {
                    egui::ComboBox::from_id_salt("end an idle stream")
                        .width(LIST_WIDTH)
                        // Most of them at once, where the window has room.
                        .height(600.0)
                        .selected_text(idle_name(before))
                        .show_ui(ui, |ui| {
                            for choice in IDLE_CHOICES {
                                ui.selectable_value(&mut after, choice, idle_name(choice));
                            }
                        });
                });
                if after != before {
                    hosting.end_idle_after(after);
                }
            }
            let Some(before) = now.requires_encryption else {
                ui.add(
                    egui::Label::new(widgets::dim(
                        "To require encryption, bring Leto's service to this version of Leto, \
                         on \"This PC\".",
                    ))
                    .wrap(),
                );
                return;
            };
            let mut required = before;
            let about = "Refuses a stream unless its commands, its picture and its sound are all \
                         encrypted. Leto always encrypts them. An older Moonlight may no longer \
                         connect, and a stream in clear ends when you turn this on.";
            row(ui, "Require encryption", about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut required, "Require encryption");
            });
            if required != before {
                hosting.require_encryption(required);
            }
        });
    }

    /// How it goes, in a few words, for the settings, while it is on.
    fn said(&self) -> Option<&'static str> {
        match &self.state {
            State::Off => None,
            State::Starting(_) => Some("Starting…"),
            State::Stopped(_) => Some("Stopped: see the This PC screen."),
            State::Running(_) | State::Apart(_) => Some("Streaming this PC."),
        }
    }

    /// The card of the screen of this PC that shows how it goes, while it
    /// is on, and those of the camera and the microphone a device sends.
    /// Returns whether the person asked to choose where the microphone
    /// plays, in the settings.
    pub fn show_state(&mut self, ui: &mut Ui) -> bool {
        if matches!(self.state, State::Off) {
            return false;
        }
        let mut again = false;
        card(ui, "Streamed by Leto itself", |ui| match &self.state {
            State::Off => {}
            State::Starting(_) => waiting(ui, "Looking for what encodes the screen of this PC…"),
            State::Stopped(why) => {
                problem(ui, why);
                ui.add_space(4.0);
                again = widgets::primary_button(ui, "Try again").clicked();
            }
            State::Running(shared) => {
                let now = Running::of(shared);
                // A device still asks, and its window was put away.
                let waits = self.window.shown.is_none() && now.asking.is_some();
                if running(ui, &now, self.address, self.gamepads, waits) {
                    self.window.away = None;
                }
                ui.ctx().request_repaint_after(GLANCE);
            }
            State::Apart(apart) => {
                let shown = self.window.shown.is_some();
                if seen_apart(ui, apart, self.address, self.gamepads, shown) {
                    self.window.away = None;
                }
                ui.ctx().request_repaint_after(GLANCE);
            }
        });
        if again {
            self.start();
        }
        self.show_sent(ui)
    }

    /// The cards of the apps a device starts, and of the camera and the
    /// microphone it sends. Returns
    /// whether the person asked to choose where the microphone plays.
    fn show_sent(&mut self, ui: &mut Ui) -> bool {
        let Some(hosting) = hosting(&self.state) else { return false };
        let Some(now) = hosting.now() else { return false };
        self.apps.show(ui, &hosting, &now);
        let Some(report) = &now.received else { return false };
        let named = |sends: fn(&PairedDevice) -> bool| {
            now.devices.iter().find(|device| sends(device)).map(|device| device.name.as_str())
        };
        let sender = named(|device| device.sends_camera);
        camera(ui, report, sender, || hosting.seen(), &mut self.camera);
        let choose = microphone(ui, report, named(|device| device.sends_microphone));
        if matches!(hosting, Hosting::Here(_)) {
            ui.ctx().request_repaint_after(pace(report));
        }
        choose
    }

    /// What arrives of the camera and the microphone of a device, while
    /// Leto streams this PC itself and takes them.
    pub fn received(&self) -> Option<Report> {
        hosting(&self.state)?.now()?.received.map(|report| *report)
    }

    /// The switch that has Leto's service stream this PC from the moment
    /// Windows starts, and how its last change went. Returns the change the
    /// person asks for.
    fn with_windows(&self, ui: &mut Ui) -> Option<Change> {
        let changing = self.changing.as_ref().map(|changing| changing.what);
        let mut asked = None;
        // Streamed by the app alone, as before the service: one click sets
        // it up.
        let here = matches!(self.state, State::Running(_) | State::Starting(_) | State::Stopped(_));
        if changing.is_none() && self.unchanged.is_none() && here && !self.service.hosts() {
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(widgets::dim(
                    "Only while Leto is open. Have Leto stream this PC from the moment Windows \
                     starts, before anyone signs in, as Apollo does: Windows asks for an \
                     administrator once.",
                ))
                .wrap(),
            );
            if widgets::primary_button(ui, "Start with Windows").clicked() {
                asked = Some(Change::SetUp);
            }
        }
        if let Some(what) = changing {
            let doing = match what {
                Change::SetUp => {
                    "Setting Leto's service up. Windows asks for an administrator first…"
                }
                Change::Update => {
                    "Bringing Leto's service to this copy of Leto. Windows asks for an \
                     administrator first…"
                }
                Change::TakeAway { .. } => {
                    "Taking Leto's service away. Windows asks for an administrator first…"
                }
            };
            waiting(ui, doing);
        } else if let Some((what, changed)) = &self.unchanged {
            ui.add_space(6.0);
            let said = match (what, changed) {
                (_, Changed::Refused) => {
                    "Nothing changed: an administrator did not allow it.".to_owned()
                }
                (Change::TakeAway { .. }, Changed::Failed(why)) => {
                    format!("Leto's service could not be taken away: {why}")
                }
                (_, Changed::Failed(why)) => format!("Leto's service could not be set up: {why}"),
                (_, Changed::Done) => String::new(),
            };
            problem(ui, &said);
        } else if self.service.stopped() {
            ui.add_space(6.0);
            problem(ui, "Leto's service is set up, and stopped. Windows starts it with the PC.");
            if widgets::quiet_button(ui, "Start it now").clicked() {
                asked = Some(Change::Update);
            }
        } else if self.service.other_copy() {
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(widgets::dim(
                    "Leto's service runs another copy of Leto than this one. Bring it to this \
                     copy for both to go together.",
                ))
                .wrap(),
            );
            if widgets::quiet_button(ui, "Bring it to this copy").clicked() {
                asked = Some(Change::Update);
            }
        }
        asked
    }

    /// The window that asks for the code of a device that wants to pair,
    /// over whatever Leto shows. Called every frame that shows anything but
    /// a stream, before the screen: what would go back a screen goes no
    /// further than the window.
    pub fn ask(&mut self, ctx: &egui::Context) {
        let Some(hosting) = hosting(&self.state) else { return };
        let Some(host) = hosting.now() else { return };
        let now = Instant::now();
        let opened = self.window.follow(host.asking.as_ref(), host.outcome, now);
        if opened && !ctx.input(|input| input.focused) {
            // Said on the taskbar, where another window is in front.
            let attention = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(attention));
        }
        if let Some(wait) = self.window.opens_in(host.asking.as_ref(), now) {
            ctx.request_repaint_after(wait);
        }
        let Some(request) = &mut self.window.shown else { return };
        // The device may leave, and the pairing ends, with nobody touching
        // anything.
        ctx.request_repaint_after(GLANCE);
        match window(ctx, request) {
            Some(Pressed::Pair) => {
                let Ok(pin) = request.code.parse::<Pin>() else { return };
                let taken = hosting.type_pin_for(request.asking.number, pin, &request.name);
                request.step = if taken { Step::Sent(now) } else { Step::Over(End::Left, now) };
            }
            Some(Pressed::Away | Pressed::Close) => self.window.close(now),
            None => {}
        }
    }

    /// What devices know this PC by while Leto streams it itself: the PC of
    /// that id, in the list of PCs, is this one.
    pub fn id(&self) -> Option<String> {
        match &self.state {
            State::Running(shared) => Some(shared.host().id().to_owned()),
            State::Apart(apart) => apart.now().map(|now| now.id),
            State::Off | State::Starting(_) | State::Stopped(_) => None,
        }
    }

    /// The devices paired with Leto itself, for their cards on the first
    /// screen. `None` while Leto does not stream this PC itself.
    pub fn clients(&self, icons: &BTreeMap<String, ClientIcon>) -> Option<Vec<Client>> {
        let now = hosting(&self.state)?.now()?;
        let devices = now.devices.into_iter().map(|device| Client {
            icon: icons
                .get(&icon_key(&device.key))
                .copied()
                .unwrap_or_else(|| ClientIcon::guessed(&device.name)),
            doing: doing(device.streaming, device.sends_camera, device.sends_microphone),
            // One that may do everything says whom it is paired with, to
            // tell it from the same device paired with Apollo.
            may: match device.rights {
                Some(held) if held != EVERY_RIGHT => registered::may(&RIGHTS, held),
                _ => PAIRED_WITH_LETO.to_owned(),
            },
            opens: Opened::Own(device.key),
            name: device.name,
        });
        Some(devices.collect())
    }

    /// The cards that pair one more device with Leto itself: by the PIN it
    /// shows, which Leto asks for when the device does, and by a QR code.
    /// Returns whether there is nothing to show: Leto does not stream this
    /// PC itself.
    pub fn pairing(&mut self, ui: &mut Ui) -> bool {
        let Some(hosting) = hosting(&self.state) else { return true };
        let Some(now) = hosting.now() else { return true };
        card(ui, "Its PIN", |ui| {
            ui.add(
                egui::Label::new(widgets::dim(
                    "On the device, in Leto, add this PC and ask to pair: Leto then comes in \
                     front here, and asks for the PIN the device shows.",
                ))
                .wrap(),
            );
        });
        // Each pairing has its number, so the last that worked is enough.
        let paired = now.outcome.filter(|outcome| outcome.paired);
        let paired = paired.map(|outcome| outcome.number.to_string()).into_iter().collect();
        let host = Host { paired: &paired, invites: now.invites, lasts: LASTS };
        self.code.show(ui, &host, |told| hosting.invite(told));
        false
    }

    /// The page of the device Leto knows as `key`. Returns whether there is
    /// nothing left to show: the device was unpaired, or Leto no longer
    /// streams this PC itself.
    pub fn page(
        &mut self,
        ui: &mut Ui,
        key: &str,
        icons: &mut BTreeMap<String, ClientIcon>,
    ) -> bool {
        let Some(hosting) = hosting(&self.state) else { return true };
        let Some(now) = hosting.now() else { return true };
        let Some(device) = now.devices.into_iter().find(|device| device.key == key) else {
            return true;
        };
        let name = if device.name.is_empty() { "A device" } else { &device.name };
        let icon_key = icon_key(key);
        let icon =
            icons.get(&icon_key).copied().unwrap_or_else(|| ClientIcon::guessed(&device.name));

        let doing = doing(device.streaming, device.sends_camera, device.sends_microphone);
        registered::heading(ui, icon, name, doing.as_deref(), PAIRED_WITH_LETO);
        if let Some(chosen) = registered::icon_card(ui, icon) {
            icons.insert(icon_key, chosen);
        }

        card(ui, "Name", |ui| {
            if self.naming.as_ref().is_none_or(|(named, _)| named != key) {
                self.naming = Some((key.to_owned(), device.name.clone()));
            }
            let Some((_, typed)) = &mut self.naming else { return };
            ui.horizontal(|ui| {
                let field = registered::field(typed, "Name of the device", 280.0);
                let field = ui.add(field.char_limit(NAME_LENGTH));
                let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                let new = typed.trim();
                let changed = !new.is_empty() && new != device.name;
                let save =
                    ui.add_enabled(changed, registered::small_button("Save", true)).clicked();
                if changed && (save || entered) {
                    hosting.rename(key, new);
                }
            });
        });

        card(ui, "What it may do", |ui| {
            if let Some(held) = device.rights {
                if let Some(right) = registered::rights(ui, &RIGHTS, held, true) {
                    hosting.allow(key, right.bit, !right.held_by(held));
                }
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        widgets::dim(
                            "What you take away stops at once. What you give during a stream may \
                             need the device to start its stream again.",
                        )
                        .size(theme::SMALL),
                    )
                    .wrap(),
                );
                if matches!(hosting, Hosting::Apart(_)) {
                    ui.add(
                        egui::Label::new(
                            widgets::dim(
                                "Leto's service streams this PC even where Windows asks for an \
                                 administrator: with the keyboard or the mouse, this device can \
                                 answer for you there. Allow them only on a device you trust.",
                            )
                            .size(theme::SMALL),
                        )
                        .wrap(),
                    );
                }
                return;
            }
            // The host of an earlier version, in a service not updated yet.
            ui.add(
                egui::Label::new(
                    "See the screen of this PC, hear it, use its keyboard, its mouse and its \
                     gamepads, and send it a camera, a microphone and files.",
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    widgets::dim(
                        "To choose it device by device, bring Leto's service to this version of \
                         Leto, on \"This PC\".",
                    )
                    .size(theme::SMALL),
                )
                .wrap(),
            );
        });

        let mut gone = false;
        card(ui, "This device", |ui| {
            ui.horizontal(|ui| {
                if self.unpairing.as_deref() == Some(key) {
                    if ui.add(registered::small_button("Unpair", true)).clicked() {
                        hosting.forget(key);
                        self.unpairing = None;
                        gone = true;
                    }
                    if ui.add(registered::small_button("Keep", false)).clicked() {
                        self.unpairing = None;
                    }
                    ui.label(widgets::dim("It will have to be paired again."));
                    return;
                }
                let ends = registered::small_button("End its stream", false);
                if device.streaming && ui.add(ends).clicked() {
                    hosting.end_stream_of(key);
                }
                if ui.add(registered::small_button("Unpair", false)).clicked() {
                    self.unpairing = Some(key.to_owned());
                }
            });
        });
        gone
    }
}

/// What the icon of a device paired with Leto itself is kept under, among
/// the icons of Apollo's devices.
fn icon_key(key: &str) -> String {
    format!("leto:{key}")
}

/// Whether the gamepads of a device can be plugged into this PC, said in
/// the log when they cannot.
fn gamepads() -> bool {
    let can = !pads::possible() || pads::driver();
    if !can {
        log::warn!("no ViGEmBus driver on this PC: gamepads will not be plugged");
    }
    can
}

/// Has Leto's window come back, and drawn again, when a device asks to
/// pair. On a thread of its own, which ends with the host.
fn watch(shared: &Arc<Shared>, window: Option<isize>, ctx: egui::Context) {
    let shared = Arc::downgrade(shared);
    let watching = move || {
        let mut raiser = Raiser::default();
        loop {
            thread::sleep(GLANCE);
            // Held for the time of a look: the host ends when the person
            // turns it off, not when this thread next wakes.
            let Some(shared) = shared.upgrade() else { return };
            let asking = shared.host().asking().map(|asking| asking.number);
            drop(shared);
            raiser.saw(asking, window, &ctx);
        }
    };
    if let Err(error) = thread::Builder::new().name("leto-host asks".to_owned()).spawn(watching) {
        log::warn!("Leto's window will not come back by itself when a device asks: {error}");
    }
}

/// Brings Leto's window back when a device asks to pair, and has it draw
/// again: a window that was put away draws nothing, and nothing in it would
/// see the device ask.
#[derive(Debug, Default)]
struct Raiser {
    seen: Option<u64>,
    brought: Option<u64>,
    raised: Option<Instant>,
}

impl Raiser {
    /// Follows the request that waits for its code, `asking`.
    fn saw(&mut self, asking: Option<u64>, window: Option<isize>, ctx: &egui::Context) {
        if asking != self.seen {
            self.seen = asking;
            ctx.request_repaint();
        }
        let Some(number) = asking else { return };
        // Once for each request, and not at every one of a device that asks
        // again and again.
        if self.brought == Some(number) || self.raised.is_some_and(|at| at.elapsed() < RAISED_EVERY)
        {
            return;
        }
        (self.brought, self.raised) = (Some(number), Some(Instant::now()));
        if let Some(window) = window {
            leto_system::shown::raise(window);
        }
        ctx.request_repaint();
    }
}

/// Something under way, with a spinner.
fn waiting(ui: &mut Ui, doing: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spinner();
        ui.add(egui::Label::new(doing).wrap());
    });
    ui.ctx().request_repaint_after(GLANCE);
}

/// Something that went wrong, in words for the person.
fn problem(ui: &mut Ui, said: &str) {
    ui.add(egui::Label::new(RichText::new(said).color(theme::problem())).wrap());
}

/// What the host apart from the app says of itself. `shown` is whether the
/// window that asks for a code shows: returns whether the person asks for
/// it, as [`running`] does.
fn seen_apart(
    ui: &mut Ui,
    apart: &Apart,
    address: Option<IpAddr>,
    gamepads: bool,
    shown: bool,
) -> bool {
    match apart.seen() {
        Seen::Status(Status::Running(now)) => {
            ui.add_space(6.0);
            let asked = running(ui, &now, address, gamepads, !shown && now.asking.is_some());
            if let Some(id) = now.unreached.and_then(|networks| unreached(ui, &networks.public)) {
                apart.make_private(id);
            }
            let said = if cfg!(windows) {
                "Started with Windows: devices reach this PC even before anyone signs in. Leto \
                 has to be open on this PC for a new device to pair."
            } else {
                "Streamed by the host started apart from the app. Leto has to be open on this PC \
                 for a new device to pair."
            };
            ui.add(egui::Label::new(widgets::dim(said).size(theme::SMALL)).wrap());
            return asked;
        }
        Seen::Status(Status::Starting) | Seen::Nothing => {
            waiting(ui, "Leto's service starts, and looks for what encodes the screen…");
        }
        Seen::Silent if apart.may_be_starting() => waiting(ui, "Leto's service starts…"),
        Seen::Status(Status::Failed { why }) => {
            ui.add_space(6.0);
            problem(
                ui,
                &format!(
                    "Leto's service does not stream this PC yet: {why}. It tries again by \
                     itself."
                ),
            );
        }
        Seen::Refused => {
            ui.add_space(6.0);
            problem(
                ui,
                "Leto's service was set up from another account of this PC: only that account \
                 sees it here.",
            );
        }
        Seen::Silent => {
            ui.add_space(6.0);
            let logs = apart::logs();
            let said = if cfg!(windows) {
                format!(
                    "Leto's service does not answer. Windows starts it again by itself, and \
                     what it went through is in {logs}."
                )
            } else {
                format!("The host started apart from the app does not answer: see {logs}.")
            };
            problem(ui, &said);
        }
    }
    false
}

/// Says why devices on the `public` networks do not reach this PC, and what
/// to do. Returns the one the person makes private.
fn unreached(ui: &mut Ui, public: &[PublicNetwork]) -> Option<String> {
    let mut asked = None;
    for network in public {
        ui.add_space(6.0);
        problem(
            ui,
            &format!(
                "Devices on the network \u{201c}{}\u{201d} cannot reach this PC: Windows counts it as \
                 public, as in a caf\u{e9} or a hotel, and Leto stays closed there.",
                network.name
            ),
        );
        ui.add(egui::Label::new(widgets::dim("At home, make it private.")).wrap());
        ui.add_space(4.0);
        if widgets::quiet_button(ui, "Make it private").clicked() {
            asked = Some(network.id.clone());
        }
    }
    asked
}

/// What a PC that is streamed says of itself. `waits` says that a device
/// asks to pair while the window for its code is put away: returns whether
/// the person asks for that window.
fn running(
    ui: &mut Ui,
    now: &Running,
    address: Option<IpAddr>,
    gamepads: bool,
    waits: bool,
) -> bool {
    ui.horizontal(|ui| {
        dot(ui, theme::ready());
        ui.label(format!("Streaming as \u{201c}{}\u{201d} on port {}", now.name, now.port));
    });
    let paired = match now.devices.len() {
        0 => "No device is paired with it yet.".to_owned(),
        1 => "1 device is paired with it: its card is on the first screen, under your PCs."
            .to_owned(),
        count => format!(
            "{count} devices are paired with it: their cards are on the first screen, under \
             your PCs."
        ),
    };
    ui.add(
        egui::Label::new(widgets::dim(format!(
            "{paired} This PC encodes its screen as {}.",
            now.encodes.join(", ")
        )))
        .wrap(),
    );
    let reached = match address {
        Some(address) => format!(
            "On a device, Leto finds this PC on your network under that name. Elsewhere, add \
             it by its address: {address}:{}.",
            now.port
        ),
        None => format!(
            "On a device, Leto finds this PC on your network under that name. Elsewhere, add \
             it by the address of this PC, followed by :{}.",
            now.port
        ),
    };
    ui.add(egui::Label::new(widgets::dim(reached)).wrap());
    ui.add(
        egui::Label::new(widgets::dim(
            "When a device asks to pair, Leto comes in front and asks for the code the device \
             shows.",
        ))
        .wrap(),
    );
    if !gamepads {
        problem(ui, NO_GAMEPADS);
    }
    if !waits {
        return false;
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        dot(ui, theme::sun());
        ui.label("A device asks to pair.");
        ui.add(registered::small_button("Type its code", true)).clicked()
    })
    .inner
}

/// The window that asks for the code of a device, and says how its pairing
/// ended. Returns what the person asked of it.
fn window(ctx: &egui::Context, request: &mut Request) -> Option<Pressed> {
    let frame = egui::Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::line()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(28));
    let width = (ctx.content_rect().width() - 96.0).clamp(200.0, 400.0);
    egui::Modal::new(egui::Id::unique("leto-host-code"))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(150))
        .show(ctx, |ui| {
            ui.set_width(width);
            // Escape puts the window away. Whatever else goes back a screen
            // is taken here too, and does nothing: the screen under the
            // window stays as it is, and a Backspace beside the code does
            // not lose the window.
            let escaped = ui.input(|input| input.key_pressed(Key::Escape));
            let _ = widgets::back_asked(ui);
            let pressed = ui
                .vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    match request.step {
                        Step::Typing => typing(ui, request),
                        Step::Sent(_) => {
                            ui.add_space(8.0);
                            ui.add(egui::Spinner::new().size(22.0).color(theme::sun()));
                            ui.label(RichText::new("Pairing…").size(20.0));
                            ui.add_space(8.0);
                            None
                        }
                        Step::Over(end, _) => over(ui, end, request),
                    }
                })
                .inner;
            pressed.or(match request.step {
                Step::Typing if escaped => Some(Pressed::Away),
                Step::Over(..) if escaped => Some(Pressed::Close),
                _ => None,
            })
        })
        .inner
}

/// Who asks, the code to type, and a name for the device. The code is typed
/// whatever asks, a Leto too: it never comes over the network.
fn typing(ui: &mut Ui, request: &mut Request) -> Option<Pressed> {
    ui.label(RichText::new("A device asks to pair").size(22.0));
    centred(ui, widgets::dim(who(&request.asking)));
    ui.add_space(10.0);
    let mut entered = code(ui, &mut request.code, &mut request.held);
    ui.label(widgets::dim("Type the code the device shows.").size(theme::SMALL));
    ui.add_space(10.0);

    let field = registered::field(&mut request.name, "A name for the device", 276.0);
    let named = ui.add(field.char_limit(NAME_LENGTH));
    entered |= named.lost_focus() && pressed_once(ui, Key::Enter);
    ui.label(widgets::dim("The name it goes by on this PC.").size(theme::SMALL));
    ui.add_space(6.0);
    centred(
        ui,
        widgets::dim(
            "A new device only sees the apps of this PC and watches what already runs. Its card \
             then lets you allow more: start apps, use the keyboard and the mouse, share its \
             camera...",
        )
        .size(theme::SMALL),
    );
    ui.add_space(10.0);

    let ready = request.code.len() == 4;
    let (mut pair, mut away) = (false, false);
    // Two buttons side by side, centred as a pair.
    let size = vec2(140.0 * 2.0 + 10.0, 40.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        away = ui.add_sized([140.0, 40.0], widgets::quiet("Not now")).clicked();
        pair = ui
            .add_enabled_ui(ready, |ui| ui.add_sized([140.0, 40.0], widgets::primary("Pair")))
            .inner
            .clicked();
    });
    if ready && (pair || entered) { Some(Pressed::Pair) } else { away.then_some(Pressed::Away) }
}

/// How the pairing ended, and a button to say it was read.
fn over(ui: &mut Ui, end: End, request: &Request) -> Option<Pressed> {
    let (title, said) = match end {
        End::Paired => {
            let name = match (request.name.trim(), request.asking.name.as_str()) {
                ("", "") => "The device".to_owned(),
                ("", said) => format!("\u{201c}{said}\u{201d}"),
                (typed, _) => format!("\u{201c}{typed}\u{201d}"),
            };
            let said = format!(
                "{name} is paired with this PC. Its card, on the first screen under your PCs, \
                 says what it may do, and lets you choose more."
            );
            ("Paired", said)
        }
        End::WrongCode => (
            "Not paired",
            "That is not the code the device shows. Ask again from the device: it shows a new \
             code, and this window comes back."
                .to_owned(),
        ),
        End::Silent => (
            "Not paired",
            "The device did not go on once its code was typed. Ask again from the device."
                .to_owned(),
        ),
        End::Left => (
            "The device no longer asks",
            "It gave up, or its code was not typed in time. Ask again from the device: this \
             window comes back."
                .to_owned(),
        ),
    };
    let (tile, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
    match end {
        End::Paired => {
            ui.painter().circle_filled(tile.center(), 23.0, theme::ready());
            icons::check(ui.painter(), tile.shrink(13.0), theme::surface());
        }
        End::WrongCode | End::Silent => {
            icons::warning(ui.painter(), tile.shrink(5.0), theme::problem());
        }
        // Nothing went wrong: the device changed its mind.
        End::Left => icons::info(ui.painter(), tile.shrink(5.0), theme::dim()),
    }
    ui.label(RichText::new(title).size(22.0));
    centred(ui, widgets::dim(said));
    ui.add_space(10.0);
    let ok = ui.add_sized([140.0, 40.0], widgets::primary("OK")).clicked();
    (ok || pressed_once(ui, Key::Enter)).then_some(Pressed::Close)
}

/// Who asks: what the device goes by, and where it asks from.
fn who(asking: &Asking) -> String {
    let from = asking.address.map(|address| address.to_string());
    match (asking.name.as_str(), from) {
        ("", Some(from)) => format!("A device at {from} wants to reach this PC."),
        ("", None) => "A device wants to reach this PC.".to_owned(),
        (name, Some(from)) => {
            format!("\u{201c}{name}\u{201d}, at {from}, wants to reach this PC.")
        }
        (name, None) => format!("\u{201c}{name}\u{201d} wants to reach this PC."),
    }
}

/// A wrapped, centred paragraph.
fn centred(ui: &mut Ui, text: RichText) {
    ui.add(egui::Label::new(text).wrap().halign(Align::Center));
}

/// Whether `key` went down in this frame: once for a key that is held, so
/// that the Enter that types a code does not also close what comes next.
fn pressed_once(ui: &Ui, key: Key) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, Event::Key { key: pressed, pressed: true, repeat: false, .. }
                if *pressed == key)
        })
    })
}

/// The four digits of the code, each in its tile as the device shows them,
/// typed on the keyboard. `held` is whether they were given the keyboard
/// yet. Returns whether Enter was pressed on them.
fn code(ui: &mut Ui, code: &mut String, held: &mut bool) -> bool {
    const TILE: Vec2 = vec2(62.0, 78.0);
    const GAP: f32 = 12.0;
    let size = vec2(TILE.x * 4.0 + GAP * 3.0, TILE.y);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    // The keyboard is the code's when the window opens, and whenever
    // nothing else in the window has it.
    let nobody = ui.memory(|memory| memory.focused().is_none());
    if !std::mem::replace(held, true) || nobody || response.clicked() {
        response.request_focus();
    }
    let typing = response.has_focus();
    let mut entered = false;
    if typing {
        let (typed, erased, enter) = ui.input(|input| digits(&input.events));
        for _ in 0..erased.min(code.len()) {
            code.pop();
        }
        code.extend(typed.chars().take(4_usize.saturating_sub(code.len())));
        entered = enter;
    }
    response.widget_info(|| {
        WidgetInfo::labeled(Role::TextInput, true, format!("Code the device shows: {code}"))
    });

    let painter = ui.painter();
    for index in 0..4 {
        let min = rect.min + vec2((TILE.x + GAP) * index as f32, 0.0);
        let tile = Rect::from_min_size(min, TILE);
        let digit = code.get(index..=index);
        // Where the next digit goes.
        let next = typing && index == code.len();
        let border = match (next, digit) {
            (true, _) => Stroke::new(2.0, theme::sun()),
            (false, Some(_)) => Stroke::new(1.5, theme::sun().gamma_multiply(0.8)),
            (false, None) => Stroke::new(1.0, theme::line()),
        };
        painter.rect(tile, theme::CARD_RADIUS, theme::ground(), border, StrokeKind::Inside);
        if let Some(digit) = digit {
            let font = FontId::proportional(42.0);
            painter.text(tile.center(), Align2::CENTER_CENTER, digit, font, theme::text());
        } else if next {
            let caret = Rect::from_center_size(tile.center(), vec2(2.0, 34.0));
            painter.rect_filled(caret, 1, theme::sun());
        }
    }
    entered
}

/// What the keyboard typed of a code in a frame: the digits, how many
/// times it erased, and whether Enter went down.
///
/// A digit is a digit however it is typed. On the keyboards where the row
/// of digits types them only with Shift, as the French one does, the key
/// alone counts as its digit: nothing but digits goes in a code.
fn digits(events: &[Event]) -> (String, usize, bool) {
    let (mut typed, mut erased, mut entered) = (String::new(), 0, false);
    // The digit of the key that went down last, until the text it typed
    // comes, when it types any.
    let mut key_digit: Option<char> = None;
    for event in events {
        match event {
            Event::Key { key, physical_key, pressed: true, repeat, modifiers } => {
                typed.extend(key_digit.take());
                match key {
                    Key::Backspace => {
                        // What was typed in this frame goes first.
                        if typed.pop().is_none() {
                            erased += 1;
                        }
                    }
                    Key::Enter => entered |= !repeat,
                    // A key held with these types no digit.
                    _ if modifiers.ctrl || modifiers.alt || modifiers.command => {}
                    _ => key_digit = digit_of(physical_key.unwrap_or(*key)).or(digit_of(*key)),
                }
            }
            Event::Text(text) | Event::Paste(text) => {
                let said: String = text.chars().filter(char::is_ascii_digit).collect();
                if said.is_empty() {
                    typed.extend(key_digit.take());
                } else {
                    key_digit = None;
                    typed.push_str(&said);
                }
            }
            _ => {}
        }
    }
    typed.extend(key_digit);
    (typed, erased, entered)
}

/// The digit on a key of the row of digits, or of the number pad.
const fn digit_of(key: Key) -> Option<char> {
    Some(match key {
        Key::Num0 => '0',
        Key::Num1 => '1',
        Key::Num2 => '2',
        Key::Num3 => '3',
        Key::Num4 => '4',
        Key::Num5 => '5',
        Key::Num6 => '6',
        Key::Num7 => '7',
        Key::Num8 => '8',
        Key::Num9 => '9',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use egui::Modifiers;

    use super::*;

    #[test]
    fn the_times_an_idle_stream_may_last_are_said_in_words() {
        let said = IDLE_CHOICES.map(idle_name);
        assert_eq!(said[..3], ["Never", "After 1 minute", "After 5 minutes"]);
        assert_eq!(said[5..], [2, 4, 8, 12, 24].map(|hours| format!("After {hours} hours")));
        assert_eq!(idle_name(3600), "After 1 hour");
    }

    fn asking(number: u64) -> Asking {
        Asking { number, name: "Pixel".to_owned(), address: None }
    }

    fn step(window: &Window) -> Option<Step> {
        window.shown.as_ref().map(|request| request.step)
    }

    fn shown(window: &Window) -> Option<u64> {
        window.shown.as_ref().map(|request| request.asking.number)
    }

    fn key(key: Key, physical: Option<Key>) -> Event {
        Event::Key {
            key,
            physical_key: physical,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn text(text: &str) -> Event {
        Event::Text(text.to_owned())
    }

    #[test]
    fn the_window_opens_for_a_device_that_asks_with_the_name_it_goes_by() {
        let (mut window, now) = (Window::default(), Instant::now());
        assert!(!window.follow(None, None, now));
        assert_eq!(shown(&window), None);

        assert!(window.follow(Some(&asking(1)), None, now));
        let request = window.shown.as_ref().expect("the window shows");
        assert_eq!((request.asking.number, request.step), (1, Step::Typing));
        assert_eq!((request.name.as_str(), request.code.as_str()), ("Pixel", ""));
        // Nothing new the next frame.
        assert!(!window.follow(Some(&asking(1)), None, now));
        assert_eq!(step(&window), Some(Step::Typing));
    }

    #[test]
    fn the_window_says_how_a_pairing_ended_until_it_is_read() {
        let (mut window, now) = (Window::default(), Instant::now());
        window.follow(Some(&asking(4)), None, now);
        window.shown.as_mut().expect("the window shows").step = Step::Sent(now);
        // The device no longer waits for its code: it has it.
        window.follow(None, None, now);
        assert_eq!(step(&window), Some(Step::Sent(now)));
        // How an earlier pairing ended says nothing of this one.
        window.follow(None, Some(Outcome { number: 3, paired: true }), now);
        assert_eq!(step(&window), Some(Step::Sent(now)));

        let later = now + Duration::from_millis(300);
        window.follow(None, Some(Outcome { number: 4, paired: true }), later);
        assert_eq!(step(&window), Some(Step::Over(End::Paired, later)));
        window.follow(
            None,
            Some(Outcome { number: 4, paired: true }),
            later + Duration::from_secs(3600),
        );
        assert_eq!(step(&window), Some(Step::Over(End::Paired, later)));
        // Read, and closed: nothing is put away for that.
        window.close(later + Duration::from_secs(3600));
        assert_eq!((shown(&window), window.away), (None, None));
    }

    #[test]
    fn a_wrong_code_and_a_device_that_says_nothing_more_are_said_until_read() {
        let (mut window, now) = (Window::default(), Instant::now());
        window.follow(Some(&asking(1)), None, now);
        window.shown.as_mut().expect("the window shows").step = Step::Sent(now);
        window.follow(None, Some(Outcome { number: 1, paired: false }), now);
        assert_eq!(step(&window), Some(Step::Over(End::WrongCode, now)));
        window.follow(None, None, now + Duration::from_secs(3600));
        assert_eq!(step(&window), Some(Step::Over(End::WrongCode, now)));
        // The device asks again: the window is for its new code.
        assert!(window.follow(Some(&asking(2)), None, now + Duration::from_secs(3601)));
        assert_eq!((shown(&window), step(&window)), (Some(2), Some(Step::Typing)));

        window.shown.as_mut().expect("the window shows").step = Step::Sent(now);
        window.follow(None, None, now + ENDS_WITHIN - Duration::from_millis(1));
        assert_eq!(step(&window), Some(Step::Sent(now)));
        window.follow(None, None, now + ENDS_WITHIN);
        assert_eq!(step(&window), Some(Step::Over(End::Silent, now + ENDS_WITHIN)));
        // Read, and closed: nothing is put away for that.
        window.close(now + ENDS_WITHIN);
        assert_eq!((shown(&window), window.away), (None, None));
    }

    #[test]
    fn a_device_that_stops_asking_is_said_for_a_moment() {
        let (mut window, now) = (Window::default(), Instant::now());
        window.follow(Some(&asking(1)), None, now);
        window.follow(None, None, now);
        assert_eq!(step(&window), Some(Step::Over(End::Left, now)));
        window.follow(None, None, now + Duration::from_secs(7));
        assert_eq!(shown(&window), Some(1));
        window.follow(None, None, now + Duration::from_secs(8));
        assert_eq!(shown(&window), None);
    }

    #[test]
    fn another_device_that_asks_takes_the_window() {
        let (mut window, now) = (Window::default(), Instant::now());
        window.follow(Some(&asking(1)), None, now);
        window.shown.as_mut().expect("the window shows").code = "12".to_owned();
        assert!(window.follow(Some(&asking(2)), None, now));
        let request = window.shown.as_ref().expect("the window shows");
        assert_eq!((request.asking.number, request.code.as_str()), (2, ""));
    }

    #[test]
    fn a_window_put_away_stays_away_for_its_request_and_a_moment_for_any_other() {
        let (mut window, now) = (Window::default(), Instant::now());
        window.follow(Some(&asking(1)), None, now);
        window.close(now);
        assert_eq!((shown(&window), window.away), (None, Some((1, now))));
        // The same request, however long it waits.
        assert!(!window.follow(Some(&asking(1)), None, now + Duration::from_secs(60)));
        assert_eq!(shown(&window), None);
        assert_eq!(window.opens_in(Some(&asking(1)), now), None);

        // Another one, a moment later and not before.
        let soon = now + Duration::from_secs(4);
        assert!(!window.follow(Some(&asking(2)), None, soon));
        assert_eq!(window.opens_in(Some(&asking(2)), soon), Some(Duration::from_secs(6)));
        assert!(window.follow(Some(&asking(2)), None, now + AWAY_FOR));
        assert_eq!((shown(&window), window.away), (Some(2), None));
        assert_eq!(window.opens_in(Some(&asking(2)), now + AWAY_FOR), None);
    }

    #[test]
    fn a_digit_is_a_digit_however_the_keyboard_types_it() {
        // The row of digits, and the number pad, type the digit.
        let plain = [key(Key::Num1, Some(Key::Num1)), text("1")];
        assert_eq!(digits(&plain), ("1".to_owned(), 0, false));
        // A French keyboard types "&" with the key of 1, and 1 with Shift.
        let french = [key(Key::Num1, Some(Key::Num1)), text("&"), key(Key::Num2, None), text("é")];
        assert_eq!(digits(&french), ("12".to_owned(), 0, false));
        // A key that says nothing of what it typed.
        assert_eq!(digits(&[key(Key::Num7, None)]).0, "7");
        // Letters are no part of a code, and what is pasted keeps its digits.
        let mixed = [key(Key::A, Some(Key::A)), text("a"), Event::Paste("PIN 4 0-9".to_owned())];
        assert_eq!(digits(&mixed).0, "409");
    }

    #[test]
    fn backspace_erases_and_enter_is_heard_once() {
        let events = [
            key(Key::Num1, Some(Key::Num1)),
            text("1"),
            key(Key::Backspace, Some(Key::Backspace)),
            key(Key::Backspace, Some(Key::Backspace)),
            key(Key::Enter, Some(Key::Enter)),
        ];
        // The digit of this frame, then one from before.
        assert_eq!(digits(&events), (String::new(), 1, true));
        let held = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: Modifiers::NONE,
        };
        assert!(!digits(&[held]).2);
        // Ctrl+1 is no digit.
        let with_ctrl = Event::Key {
            key: Key::Num1,
            physical_key: Some(Key::Num1),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL,
        };
        assert_eq!(digits(&[with_ctrl]).0, "");
    }

    #[test]
    fn who_asks_is_said_with_what_is_known_of_it() {
        let address = Some("192.168.1.42".parse().expect("an address"));
        let named = Asking { number: 1, name: "Pixel".to_owned(), address };
        assert_eq!(who(&named), "\u{201c}Pixel\u{201d}, at 192.168.1.42, wants to reach this PC.");
        let unnamed = Asking { number: 1, name: String::new(), address };
        assert_eq!(who(&unnamed), "A device at 192.168.1.42 wants to reach this PC.");
        let unknown = Asking { number: 1, name: String::new(), address: None };
        assert_eq!(who(&unknown), "A device wants to reach this PC.");
    }
}
