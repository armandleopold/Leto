//! This PC, shared: Leto as the host, in the same window as the client.
//!
//! Leto streams this PC itself: see `own`, and the `leto-host` crate for the
//! host it runs. All that is set and shown about it is in the settings, in
//! the sections of "This PC"; the devices paired with it have their cards on
//! the first screen, and their pages behind them.
//!
//! While this PC is shared, closing the window puts it away and Leto goes
//! on beside the clock, on Windows, where an icon brings it back.

use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, UdpSocket},
    sync::Arc,
    time::Duration,
};

use egui::{Color32, RichText, Stroke, TextureHandle, TextureOptions, Ui, vec2};
use leto_core::model::{HostId, HostSummary};
use leto_host::{
    camera::Seen,
    received::{Given, Report},
};

use crate::{
    settings::ClientIcon,
    theme,
    ui::{
        pcs::{Client, Opened},
        widgets,
    },
};

mod invite;
mod own;
mod registered;

/// How often the screen looks at what changed while nobody touches it.
const GLANCE: Duration = Duration::from_millis(250);

/// How often it looks for a new picture while a camera is being sent:
/// more often than a camera sends them.
const PICTURE: Duration = Duration::from_millis(16);

/// The folder of the host of the app, for the person this program runs as.
pub fn kept() -> Option<std::path::PathBuf> {
    own::kept()
}

/// This PC as a host, for as long as the app runs.
#[derive(Default)]
pub struct Sharing {
    host: own::Own,
    /// The person asked for this PC to be shared, running or not.
    wanted: bool,
    /// Whether an address of the list of PCs is one of this very PC, for
    /// each one asked about.
    own: HashMap<String, bool>,
    /// The icon beside the clock, for as long as Leto runs.
    #[cfg(windows)]
    tray: Option<tray_icon::TrayIcon>,
}

impl Sharing {
    /// Shares this PC or stops, as the setting says: called every frame,
    /// and does something when the setting changed. `wanted` is the setting,
    /// which Leto's service keeps on while it streams this PC, and `cable`
    /// the one of the sound output a device's microphone plays on. `window`
    /// is the handle of Leto's window, for the icon beside the clock to
    /// bring it back.
    pub fn follow(
        &mut self,
        wanted: &mut bool,
        cable: Option<&str>,
        window: Option<isize>,
        ctx: &egui::Context,
    ) {
        self.host.follow(wanted, cable, window, ctx);
        self.wanted = *wanted;
        #[cfg(windows)]
        if self.tray.is_none() {
            self.tray = window.and_then(|window| tray::start(window, ctx));
        }
    }

    /// Whether Leto goes on once its window is closed: while the person
    /// wants this PC shared and an icon beside the clock can bring the
    /// window back.
    pub fn stays(&self) -> bool {
        #[cfg(windows)]
        return self.wanted && self.tray.is_some();
        #[cfg(not(windows))]
        false
    }

    /// The PC of the list that is this one as Leto shares it, while it does.
    pub fn shared(&self) -> Option<HostId> {
        self.host.id().map(HostId)
    }

    /// The PCs of the list that are this very one: those at an address of
    /// this computer.
    pub fn own(&mut self, hosts: &[HostSummary]) -> Vec<HostId> {
        hosts
            .iter()
            .filter(|host| {
                *self.own.entry(host.address.clone()).or_insert_with(|| is_here(&host.address))
            })
            .map(|host| host.id.clone())
            .collect()
    }

    /// The window that asks for the code of a device that wants to pair,
    /// over whatever Leto shows: see [`own::Own::ask`].
    pub fn ask_for_code(&mut self, ctx: &egui::Context) {
        self.host.ask(ctx);
    }

    /// The devices paired with this PC, for their cards on the first
    /// screen. `None` while this PC is not shared, when nothing is known of
    /// any.
    pub fn clients(&self, icons: &BTreeMap<String, ClientIcon>) -> Option<Vec<Client>> {
        self.host.clients(icons)
    }

    /// The page of one device that reaches this PC, or the one that pairs
    /// one more. Returns whether to go back to `back_to`: the person asked,
    /// or there is nothing left to show.
    pub fn show_client(
        &mut self,
        ui: &mut Ui,
        opened: &Opened,
        icons: &mut BTreeMap<String, ClientIcon>,
        back_to: &str,
    ) -> bool {
        let back = widgets::back_button(ui, back_to).clicked();
        ui.add_space(4.0);
        ui.ctx().request_repaint_after(GLANCE);
        let gone = match opened {
            Opened::Client(key) => self.host.page(ui, key, icons),
            Opened::Pairing => {
                widgets::title(ui, "Pair a device");
                ui.add_space(8.0);
                self.host.pairing(ui)
            }
        };
        gone || back
    }

    /// The section of the settings that shares this PC: its switch, which
    /// is the setting `wanted`, how it goes, and the rules of its streams.
    pub fn show_sharing(&mut self, ui: &mut Ui, wanted: &mut bool) {
        self.host.show_switch(ui, wanted);
        self.host.show_state(ui);
        self.host.show_rules(ui);
    }

    /// The section of the settings with the apps devices start on this PC,
    /// or the page of the one that is open.
    pub fn show_apps(&mut self, ui: &mut Ui) {
        if !self.host.show_apps(ui) {
            not_shared(
                ui,
                "The apps your devices can start on this PC show up here once it is \
                            shared, in Sharing.",
            );
        }
    }

    /// Goes back from the page of an app to their list. Returns whether one
    /// was open.
    pub fn leave_app(&mut self) -> bool {
        self.host.leave_app()
    }

    /// The section of the settings about the camera and the microphone the
    /// devices send this PC: what arrives, where its apps find them, and the
    /// sound output a microphone plays on, `cable`, which is the setting.
    pub fn show_received(&mut self, ui: &mut Ui, cable: &mut Option<String>) {
        if !self.host.show_received(ui, cable) {
            not_shared(
                ui,
                "This PC takes the camera and the microphone of your devices once it \
                            is shared, in Sharing.",
            );
        }
    }
}

/// What a section shows while this PC is not shared: `said` is what it is
/// for.
fn not_shared(ui: &mut Ui, said: &str) {
    card(ui, "Not shared", |ui| {
        ui.add(egui::Label::new(widgets::dim(said)).wrap());
    });
}

/// Where the apps of this PC see the camera a device sends.
const fn given_said(given: Given) -> &'static str {
    match given {
        Given::Yes => {
            "The apps of this PC see it as \"OBS Virtual Camera\", the camera that comes with \
             OBS Studio: choose that one in Teams."
        }
        Given::Taken => {
            "The apps of this PC do not see it: OBS is using its virtual camera itself. Stop the \
             virtual camera in OBS and Leto takes it."
        }
        Given::No => "The apps of this PC do not see it as a camera here.",
    }
}

/// Why a device's microphone is not taken, with `cable` the sound output
/// chosen for it.
fn no_cable(cable: Option<&str>) -> String {
    match cable {
        Some(output) => format!(
            "Not taken: the sound output \"{output}\" chosen for it is not on this PC now, or \
             did not open. Devices see no microphone here meanwhile."
        ),
        None => "Not taken yet: Windows needs a virtual cable for the apps of this PC to hear a \
                 device as a microphone, and Leto found none it knows. Install VB-CABLE, which \
                 is free, and Leto finds it by itself, or choose the sound output of the cable \
                 you have."
            .to_owned(),
    }
}

/// Whether `address` is one of this computer: the system only lets a
/// socket be opened on an address it has. A name is not looked up, which
/// could take seconds: the search finds PCs by their numbers. Not the
/// loopback addresses either, which the search never finds: whoever adds
/// one by hand is trying Leto against a stand-in host on the same computer.
fn is_here(address: &str) -> bool {
    address
        .parse::<IpAddr>()
        .is_ok_and(|address| !address.is_loopback() && UdpSocket::bind((address, 0)).is_ok())
}

/// What a device is doing at this moment, when it does anything: it
/// streams, and it sends its camera and its microphone, or not.
fn doing(streaming: bool, camera: bool, microphone: bool) -> Option<String> {
    let sends = match (camera, microphone) {
        (true, true) => "sending its camera and its microphone",
        (true, false) => "sending its camera",
        (false, true) => "sending its microphone",
        (false, false) => return streaming.then(|| "Streaming".to_owned()),
    };
    if streaming {
        return Some(format!("Streaming, {sends}"));
    }
    let mut said = sends.to_owned();
    if let Some(first) = said.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    Some(said)
}

/// How soon to draw again. A camera that is being sent moves, and so does
/// the meter of a microphone: they are shown as they come.
const fn pace(report: &Report) -> Duration {
    if report.camera.is_some() || report.level.is_some() { PICTURE } else { GLANCE }
}

/// The picture of a camera as it is drawn, and how many pictures had
/// arrived when it was last drawn.
type Preview = Option<(TextureHandle, u64)>;

/// The camera that is being sent, `from` the device of that name, and what
/// it sees where `seen` hands its last picture.
fn camera(
    ui: &mut Ui,
    report: &Report,
    from: Option<&str>,
    seen: impl FnOnce() -> Option<Arc<Seen>>,
    shown: &mut Preview,
) {
    card(ui, "Camera", |ui| {
        let Some(camera) = report.camera else {
            *shown = None;
            ui.add(
                egui::Label::new(widgets::dim(
                    "No device is sending its camera. In Leto, on the device, turn the camera \
                     on during a stream.",
                ))
                .wrap(),
            );
            return;
        };
        let from = from.filter(|name| !name.is_empty()).unwrap_or("a device");
        match camera.size {
            Some((width, height)) => ui.label(format!("From {from}, {width} by {height}")),
            None => ui.label(format!("From {from}: waiting for its first picture")),
        };
        // Drawn again only when a picture arrived since.
        if shown.as_ref().is_none_or(|(_, pictures)| *pictures != camera.pictures)
            && let Some(seen) = seen()
        {
            let image =
                egui::ColorImage::from_rgba_unmultiplied([seen.width, seen.height], &seen.rgba);
            match shown {
                Some((texture, pictures)) => {
                    texture.set(image, TextureOptions::LINEAR);
                    *pictures = camera.pictures;
                }
                None => {
                    let texture = ui.ctx().load_texture("camera", image, TextureOptions::LINEAR);
                    *shown = Some((texture, camera.pictures));
                }
            }
        }
        if let Some((texture, _)) = shown {
            let size = texture.size_vec2();
            // Small enough to leave the rest of the screen in sight.
            let width = ui.available_width().min(size.x).min(420.0);
            let image = egui::Image::new(&*texture)
                .fit_to_exact_size(vec2(width, width * size.y / size.x))
                .corner_radius(theme::CONTROL_RADIUS);
            ui.add(image);
        }
        if camera.lost > 0 {
            ui.label(
                widgets::dim(format!(
                    "{} pictures arrived, {} were lost",
                    camera.pictures, camera.lost
                ))
                .size(theme::SMALL),
            );
        }
        let said = given_said(report.given);
        ui.add(egui::Label::new(widgets::dim(said).size(theme::SMALL)).wrap());
    });
}

/// The microphone that is being sent, `from` the device of that name, where
/// the apps of this PC hear it, and the sound output it plays on, `cable`,
/// which is the setting.
fn microphone(ui: &mut Ui, report: &Report, from: Option<&str>, cable: &mut Option<String>) {
    card(ui, "Microphone", |ui| {
        if let Some(heard_as) = &report.heard_as {
            if let Some(level) = report.level {
                let from = from.filter(|name| !name.is_empty()).unwrap_or("a device");
                ui.horizontal(|ui| {
                    dot(ui, theme::sun());
                    ui.label(format!("From {from}"));
                    ui.add(
                        egui::ProgressBar::new(f32::from(level) / 100.0)
                            .desired_width(120.0)
                            .desired_height(6.0),
                    );
                });
            } else {
                ui.add(
                    egui::Label::new(widgets::dim(
                        "No device is sending its microphone. In Leto, on the device, turn the \
                         microphone on during a stream.",
                    ))
                    .wrap(),
                );
            }
            let said = format!(
                "The apps of this PC hear it as \"{heard_as}\": choose that microphone in Teams."
            );
            ui.add(egui::Label::new(widgets::dim(said).size(theme::SMALL)).wrap());
        } else {
            let said = no_cable(cable.as_deref());
            ui.add(egui::Label::new(RichText::new(said).color(theme::problem())).wrap());
            ui.hyperlink_to("vb-audio.com/Cable", "https://vb-audio.com/Cable/");
        }
        cable_picker(ui, &report.outputs, cable);
    });
}

/// The list to choose the sound output a device's microphone plays on.
fn cable_picker(ui: &mut Ui, outputs: &[String], cable: &mut Option<String>) {
    const AUTOMATIC: &str = "Automatic: the first virtual cable Leto knows";
    ui.add_space(4.0);
    ui.label(widgets::dim("Plays on").size(theme::SMALL));
    let selected = cable.clone().unwrap_or_else(|| AUTOMATIC.to_owned());
    let width = ui.available_width().min(420.0);
    egui::ComboBox::from_id_salt("cable").width(width).truncate().selected_text(selected).show_ui(
        ui,
        |ui| {
            ui.set_max_width(width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.selectable_value(cable, None, AUTOMATIC);
            for output in outputs {
                ui.selectable_value(cable, Some(output.clone()), output).on_hover_text(output);
            }
            if let Some(gone) = cable.clone().filter(|output| !outputs.contains(output)) {
                ui.selectable_value(cable, Some(gone.clone()), format!("{gone} (not there)"));
            }
        },
    );
    ui.add(
        egui::Label::new(
            widgets::dim(
                "Not your speakers: whatever plays there is what the apps hear, and a voice \
                 played on your speakers is heard by everyone in the room.",
            )
            .size(theme::SMALL),
        )
        .wrap(),
    );
}

/// A group of things, under its name.
fn card(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::line()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(name).size(18.0));
            ui.add_space(2.0);
            add(ui);
        });
    ui.add_space(12.0);
}

/// The dot that says something is going well.
fn dot(ui: &mut Ui, colour: Color32) {
    let (place, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(place.center(), 5.0, colour);
}

/// The icon beside the clock, on Windows.
#[cfg(windows)]
mod tray {
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem},
    };

    /// Puts Leto's icon beside the clock. A click on it, or "Open Leto" in
    /// its menu, brings back the window with this handle; "Quit" ends Leto.
    ///
    /// The icon lives as long as what is returned. It has to be made by the
    /// thread that runs the window, which is where Windows sends its clicks.
    pub fn start(window: isize, ctx: &egui::Context) -> Option<TrayIcon> {
        let icon =
            image::load_from_memory(include_bytes!("../../../assets/brand/png/leto-icon-32.png"))
                .ok()?
                .into_rgba8();
        let (width, height) = icon.dimensions();
        let icon = Icon::from_rgba(icon.into_raw(), width, height).ok()?;

        let open = MenuItem::new("Open Leto", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &quit]).ok()?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("Leto")
            .with_menu(Box::new(menu))
            // A click opens the window, and the other button the menu.
            .with_menu_on_left_click(false)
            .build()
            .ok()?;

        let bring_back = {
            let ctx = ctx.clone();
            move || {
                leto_system::shown::show(window);
                ctx.request_repaint();
            }
        };
        let (open, quit) = (open.id().clone(), quit.id().clone());
        MenuEvent::set_event_handler(Some({
            let bring_back = bring_back.clone();
            move |event: MenuEvent| {
                if event.id == open {
                    bring_back();
                } else if event.id == quit {
                    // The settings are kept as they change: nothing is left
                    // to put away.
                    std::process::exit(0);
                }
            }
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                bring_back();
            }
        }));
        Some(tray)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_of_this_computer_is_here_and_not_the_loopback() {
        // An address of this computer, as the network knows it.
        let here = UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| socket.connect("192.0.2.1:9").and_then(|()| socket.local_addr()))
            .map(|address| address.ip());
        if let Ok(here) = here
            && !here.is_loopback()
        {
            assert!(is_here(&here.to_string()));
        }
        // An address kept for documentation, which no computer has.
        assert!(!is_here("192.0.2.1"));
        assert!(!is_here("127.0.0.1"));
        assert!(!is_here("armand-desktop"));
    }
}
