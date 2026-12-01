//! This PC streamed by Leto itself, with no Apollo and no Sunshine: the
//! card of "This PC" that turns it on and says how it goes, the window
//! that asks for the code of a device that wants to pair, and the devices
//! paired with it, for their cards on the first screen and their pages.
//! See `leto_host::desktop`.
//!
//! It is a trial beside Apollo, on ports of its own. A device watches,
//! listens, uses the keyboard and the mouse, and plays with its gamepads
//! where the PC has the driver that plugs them.

use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, UdpSocket},
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use egui::{
    Align, Align2, Event, FontId, Key, Layout, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo, vec2,
};
use leto_core::{
    engine::{Codec, Codecs},
    model::Pin,
};
use leto_host::{
    desktop::{Shared, Sharing},
    server::{Asking, Card, Outcome, Tune},
};

use leto_system::pads;

use super::{card, dot, registered};
use crate::{
    settings::ClientIcon,
    theme,
    ui::{
        icons,
        pcs::{Client, Opened},
        widgets,
    },
};

/// The folder of Leto's settings that holds who this PC is as a host, and
/// the devices paired with it.
const FOLDER: &str = "host";

/// What the card says on a PC without the driver that plugs gamepads.
const NO_GAMEPADS: &str = "Gamepads are not passed on: this PC lacks the ViGEmBus driver that \
                           plugs them. Apollo and Sunshine install it; so does its own installer, \
                           at github.com/nefarius/ViGEmBus/releases. Stream again once it is there.";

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
    /// Asked to, and could not: why, in words for the person.
    Stopped(String),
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
        }
    }
}

impl Own {
    /// Streams this PC or stops, as the setting says: called every frame.
    /// `window` is the handle of Leto's window, which comes back when a
    /// device asks to pair.
    pub fn follow(&mut self, wanted: bool, window: Option<isize>, ctx: &egui::Context) {
        match (&self.state, wanted) {
            (State::Off, true) => self.start(),
            (State::Starting(_) | State::Running(_) | State::Stopped(_), false) => {
                self.state = State::Off;
                self.window = Window::default();
            }
            (State::Starting(started), true) => match started.try_recv() {
                Ok(Ok(shared)) => {
                    self.gamepads = !pads::possible() || pads::driver();
                    if !self.gamepads {
                        log::warn!("no ViGEmBus driver on this PC: gamepads will not be plugged");
                    }
                    let shared = Arc::new(shared);
                    watch(&shared, window, ctx.clone());
                    self.state = State::Running(shared);
                }
                Ok(Err(error)) => self.stopped(&error),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.state = State::Stopped("Leto could not start streaming this PC.".into());
                }
            },
            _ => {}
        }
    }

    fn start(&mut self) {
        self.address = address_here();
        let (tell, told) = mpsc::channel();
        let spawned = thread::Builder::new().name("leto-host start".to_owned()).spawn(move || {
            let started = leto_client::default_directory()
                .map_err(io::Error::other)
                .and_then(|folder| share(&folder.join(FOLDER), &Sharing::default()));
            let _ = tell.send(started);
        });
        match spawned {
            Ok(_) => self.state = State::Starting(told),
            Err(error) => self.stopped(&error),
        }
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

    /// The card. `wanted` is the setting.
    pub fn show(&mut self, ui: &mut Ui, wanted: &mut bool) {
        let mut again = false;
        card(ui, "Stream this PC with Leto itself", |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 64.0).max(120.0));
                    ui.add(
                        egui::Label::new(widgets::dim(
                            "A trial: Leto streams the screen and the sound of this PC \
                             itself, with no Apollo and no Sunshine. It uses ports of its \
                             own, so both run side by side. A device sees the screen, hears \
                             the PC, uses its keyboard and mouse, and plays with its gamepads.",
                        ))
                        .wrap(),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::switch(ui, wanted, "Stream this PC with Leto itself");
                });
            });
            match &self.state {
                State::Off => {}
                State::Starting(_) => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for what encodes the screen of this PC…");
                    });
                    ui.ctx().request_repaint_after(GLANCE);
                }
                State::Stopped(why) => {
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(why).color(theme::problem())).wrap());
                    ui.add_space(4.0);
                    again = widgets::primary_button(ui, "Try again").clicked();
                }
                State::Running(shared) => {
                    ui.add_space(6.0);
                    // A device still asks, and its window was put away.
                    let waits = self.window.shown.is_none() && shared.host().awaits_pin();
                    if running(ui, shared, self.address, self.gamepads, waits) {
                        self.window.away = None;
                    }
                    ui.ctx().request_repaint_after(GLANCE);
                }
            }
        });
        if again {
            self.start();
        }
    }

    /// The window that asks for the code of a device that wants to pair,
    /// over whatever Leto shows. Called every frame that shows anything but
    /// a stream, before the screen: what would go back a screen goes no
    /// further than the window.
    pub fn ask(&mut self, ctx: &egui::Context) {
        let State::Running(shared) = &self.state else { return };
        let host = shared.host();
        let now = Instant::now();
        let asking = host.asking();
        let opened = self.window.follow(asking.as_ref(), host.outcome(), now);
        if opened && !ctx.input(|input| input.focused) {
            // Said on the taskbar, where another window is in front.
            let attention = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(attention));
        }
        if let Some(wait) = self.window.opens_in(asking.as_ref(), now) {
            ctx.request_repaint_after(wait);
        }
        let Some(request) = &mut self.window.shown else { return };
        // The device may leave, and the pairing ends, with nobody touching
        // anything.
        ctx.request_repaint_after(GLANCE);
        match window(ctx, request) {
            Some(Pressed::Pair) => {
                let Ok(pin) = request.code.parse::<Pin>() else { return };
                let taken = host.type_pin_for(request.asking.number, pin, &request.name);
                request.step = if taken { Step::Sent(now) } else { Step::Over(End::Left, now) };
            }
            Some(Pressed::Away | Pressed::Close) => self.window.close(now),
            None => {}
        }
    }

    /// What devices know this PC by while Leto streams it itself: the PC of
    /// that id, in the list of PCs, is this one.
    pub fn id(&self) -> Option<&str> {
        match &self.state {
            State::Running(shared) => Some(shared.host().id()),
            _ => None,
        }
    }

    /// The devices paired with Leto itself, for their cards on the first
    /// screen. `None` while Leto does not stream this PC itself.
    pub fn clients(&self, icons: &BTreeMap<String, ClientIcon>) -> Option<Vec<Client>> {
        let State::Running(shared) = &self.state else { return None };
        let devices = shared.host().devices().into_iter().map(|device| Client {
            icon: icons
                .get(&icon_key(&device.key))
                .copied()
                .unwrap_or_else(|| ClientIcon::guessed(&device.name)),
            doing: device.streaming.then(|| "Streaming".to_owned()),
            may: PAIRED_WITH_LETO.to_owned(),
            opens: Opened::Own(device.key),
            name: device.name,
        });
        Some(devices.collect())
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
        let State::Running(shared) = &self.state else { return true };
        let host = shared.host();
        let Some(device) = host.devices().into_iter().find(|device| device.key == key) else {
            return true;
        };
        let name = if device.name.is_empty() { "A device" } else { &device.name };
        let icon_key = icon_key(key);
        let icon =
            icons.get(&icon_key).copied().unwrap_or_else(|| ClientIcon::guessed(&device.name));

        let doing = device.streaming.then_some("Streaming");
        registered::heading(ui, icon, name, doing, PAIRED_WITH_LETO);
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
                    host.rename_device(key, new);
                }
            });
        });

        card(ui, "What it may do", |ui| {
            ui.add(
                egui::Label::new(
                    "See the screen of this PC, hear it, and use its keyboard, its mouse and its \
                     gamepads.",
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    widgets::dim(
                        "Leto itself does not set this device by device yet: every device \
                         paired with it may do all of it.",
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
                        host.forget_device(key);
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
                    host.end_stream_of(key);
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

/// Has Leto's window come back, and drawn again, when a device asks to
/// pair. A window that was put away draws nothing: nothing in it would see
/// the device ask. On a thread of its own, which ends with the host.
fn watch(shared: &Arc<Shared>, window: Option<isize>, ctx: egui::Context) {
    let shared = Arc::downgrade(shared);
    let watching = move || {
        let (mut seen, mut brought, mut raised) = (None, None, None::<Instant>);
        loop {
            thread::sleep(GLANCE);
            // Held for the time of a look: the host ends when the person
            // turns it off, not when this thread next wakes.
            let Some(shared) = shared.upgrade() else { return };
            let asking = shared.host().asking().map(|asking| asking.number);
            drop(shared);
            if asking != seen {
                seen = asking;
                ctx.request_repaint();
            }
            let Some(number) = asking else { continue };
            // Once for each request, and not at every one of a device that
            // asks again and again.
            if brought == Some(number) || raised.is_some_and(|at| at.elapsed() < RAISED_EVERY) {
                continue;
            }
            (brought, raised) = (Some(number), Some(Instant::now()));
            if let Some(window) = window {
                leto_system::shown::raise(window);
            }
            ctx.request_repaint();
        }
    };
    if let Err(error) = thread::Builder::new().name("leto-host asks".to_owned()).spawn(watching) {
        log::warn!("Leto's window will not come back by itself when a device asks: {error}");
    }
}

/// Streams this PC. With `LETO_HOST_SCREEN=card` in the environment, the
/// test card and its melody stand for the screen and the sound, as on the
/// stand-in host: the way to try this on a computer that captures neither.
fn share(folder: &Path, sharing: &Sharing) -> io::Result<Shared> {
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

/// What a PC that is streamed says of itself. `waits` says that a device
/// asks to pair while the window for its code is put away: returns whether
/// the person asks for that window.
fn running(
    ui: &mut Ui,
    shared: &Shared,
    address: Option<IpAddr>,
    gamepads: bool,
    waits: bool,
) -> bool {
    let host = shared.host();
    ui.horizontal(|ui| {
        dot(ui, theme::ready());
        ui.label(format!("Streaming as \u{201c}{}\u{201d} on port {}", shared.name(), host.port()));
    });
    let codecs: Vec<&str> = shared.encodes().best_first().map(|codec| codec.name()).collect();
    let paired = match host.paired_clients() {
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
            codecs.join(", ")
        )))
        .wrap(),
    );
    let reached = match address {
        Some(address) => format!(
            "On a device, Leto finds this PC on your network under that name. Elsewhere, add \
             it by its address: {address}:{}.",
            host.port()
        ),
        None => format!(
            "On a device, Leto finds this PC on your network under that name. Elsewhere, add \
             it by the address of this PC, followed by :{}.",
            host.port()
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
        ui.add(egui::Label::new(RichText::new(NO_GAMEPADS).color(theme::problem())).wrap());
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

/// Who asks, the code to type, and a name for the device.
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
            "Once paired, it sees the screen of this PC, hears it, and uses its keyboard, its \
             mouse and its gamepads.",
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
                "{name} is paired with this PC. Its card is on the first screen, under your PCs."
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

/// The address of this PC on the network it reaches the others through.
/// Nothing is sent: the system is only asked which of its addresses it
/// would use.
fn address_here() -> Option<IpAddr> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

#[cfg(test)]
mod tests {
    use egui::Modifiers;

    use super::*;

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
