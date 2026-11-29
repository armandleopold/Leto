//! This PC streamed by Leto itself, with no Apollo and no Sunshine: the
//! card of "This PC" that turns it on, says how it goes, and takes the PIN
//! of a device that asks to pair. See `leto_host::desktop`.
//!
//! It is a trial beside Apollo, on ports of its own. A device watches,
//! listens, uses the keyboard and the mouse, and plays with its gamepads
//! where the PC has the driver that plugs them.

use std::{
    io,
    net::{IpAddr, UdpSocket},
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::Duration,
};

use egui::{Align, Layout, RichText, Ui};
use leto_core::{
    engine::{Codec, Codecs},
    model::Pin,
};
use leto_host::{
    desktop::{Shared, Sharing},
    server::{Card, Tune},
};

use leto_system::pads;

use super::{card, dot};
use crate::{theme, ui::widgets};

/// The folder of Leto's settings that holds who this PC is as a host, and
/// the devices paired with it.
const FOLDER: &str = "host";

/// What the card says on a PC without the driver that plugs gamepads.
const NO_GAMEPADS: &str = "Gamepads are not passed on: this PC lacks the ViGEmBus driver that \
                           plugs them. Apollo and Sunshine install it; so does its own installer, \
                           at github.com/nefarius/ViGEmBus/releases. Stream again once it is there.";

/// How often the card looks at what changed while nobody touches it.
const GLANCE: Duration = Duration::from_millis(250);

enum State {
    Off,
    /// Finding out what this PC encodes, which starts each encoder once
    /// and can take a second: not on the thread that draws.
    Starting(Receiver<io::Result<Shared>>),
    Running(Shared),
    /// Asked to, and could not: why, in words for the person.
    Stopped(String),
}

/// This PC as a host of its own, for as long as the app runs.
pub struct Own {
    state: State,
    /// What the person typed of a PIN so far.
    pin: String,
    /// The address of this PC on its network, for the person to type on a
    /// device.
    address: Option<IpAddr>,
    /// Whether the gamepads of a device can be plugged into this PC: true
    /// where the driver that does it answers, and where there is nothing
    /// to say about it.
    gamepads: bool,
}

impl Default for Own {
    fn default() -> Self {
        Self { state: State::Off, pin: String::new(), address: None, gamepads: true }
    }
}

impl Own {
    /// Streams this PC or stops, as the setting says: called every frame.
    pub fn follow(&mut self, wanted: bool) {
        match (&self.state, wanted) {
            (State::Off, true) => self.start(),
            (State::Starting(_) | State::Running(_) | State::Stopped(_), false) => {
                self.state = State::Off;
                self.pin.clear();
            }
            (State::Starting(started), true) => match started.try_recv() {
                Ok(Ok(shared)) => {
                    self.gamepads = !pads::possible() || pads::driver();
                    if !self.gamepads {
                        log::warn!("no ViGEmBus driver on this PC: gamepads will not be plugged");
                    }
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
                    running(ui, shared, self.address, self.gamepads, &mut self.pin);
                    ui.ctx().request_repaint_after(GLANCE);
                }
            }
        });
        if again {
            self.start();
        }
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

/// What a PC that is streamed says of itself, and the PIN of a device that
/// asks.
fn running(
    ui: &mut Ui,
    shared: &Shared,
    address: Option<IpAddr>,
    gamepads: bool,
    pin: &mut String,
) {
    let host = shared.host();
    ui.horizontal(|ui| {
        dot(ui, theme::ready());
        ui.label(format!("Streaming as \u{201c}{}\u{201d} on port {}", shared.name(), host.port()));
    });
    let codecs: Vec<&str> = shared.encodes().best_first().map(|codec| codec.name()).collect();
    let paired = match host.paired_clients() {
        0 => "No device is paired with it yet".to_owned(),
        1 => "1 device is paired with it".to_owned(),
        count => format!("{count} devices are paired with it"),
    };
    ui.add(
        egui::Label::new(widgets::dim(format!(
            "{paired}. This PC encodes its screen as {}.",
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
    if !gamepads {
        ui.add(egui::Label::new(RichText::new(NO_GAMEPADS).color(theme::problem())).wrap());
    }

    if !host.awaits_pin() {
        pin.clear();
        return;
    }
    ui.add_space(8.0);
    ui.label("A device asks to pair. Type the PIN it shows:");
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        pin.retain(|letter| letter.is_ascii_digit());
        pin.truncate(4);
        let field = ui.add(
            egui::TextEdit::singleline(pin)
                .hint_text("0000")
                .char_limit(4)
                .desired_width(80.0)
                .margin(egui::Margin::symmetric(10, 7)),
        );
        let typed = pin.parse::<Pin>().ok();
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let pressed = ui
            .add_enabled_ui(typed.is_some(), |ui| widgets::primary_button(ui, "Pair").clicked())
            .inner;
        if let Some(typed) = typed
            && (pressed || entered)
        {
            host.type_pin(typed);
            pin.clear();
        }
    });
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
