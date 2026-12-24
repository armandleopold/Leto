//! The app's single window: a top bar and one screen at a time.

use std::time::Duration;

use egui::{Align, Id, Layout, Rect, RichText, Sense, UiBuilder, Vec2, pos2};
use leto_core::{brand, platform::Platform};
use leto_system::pane::{Hole, Pane};

use crate::{
    backend::{Backend, Door, Pace, Press, Unavailable},
    settings::{self, Settings},
    state::{Cam, Device, Devices, Event, Mic, Screen, State, Trial},
    stats::{self, Counts, Rates, TOLD_EVERY},
    theme,
    ui::{
        self,
        apps::Covers,
        card::OnCard,
        devices::Preview,
        frame, gate, icons,
        stream::{Player, Status},
        widgets,
    },
};

/// Seconds between leaving a stream because the window was closed and
/// closing it: what was sent last, the PC's pointer asked back among it,
/// gets the time to reach the PC before the app is gone.
const CLOSES_AFTER_LEAVING: f64 = 0.3;

/// Displayed size of the logo in the top bar, in points. The logo is drawn
/// from its SVG at the screen's own pixel size, so it stays sharp at any
/// scale.
const LOGO: Vec2 = Vec2::new(98.0, 28.0);

/// State of the Leto window.
pub struct LetoApp {
    backend: Backend,
    state: State,
    covers: Covers,
    player: Player,
    /// The graphics card, where it draws the stream's pictures.
    card: Option<OnCard>,
    /// The pane over the place of the pictures, while the graphics card
    /// that decodes them shows them itself.
    pane: Option<Pane>,
    /// What the window shows over the pictures there, for the card to draw
    /// it over them.
    #[cfg(not(target_arch = "wasm32"))]
    overlaid: ui::over::Overlaid,
    /// Given to that card along with the pane.
    #[cfg(not(target_arch = "wasm32"))]
    front: std::sync::Arc<leto_media::Front>,
    /// Windows opened no pane during this stream: it is not asked again
    /// before the next one.
    pane_refused: bool,
    /// What the camera shows while the person tries it out, or while it
    /// looks for the QR code of a WireGuard file.
    preview: Preview,
    /// Reads the QR codes the camera sees, while it looks for one.
    #[cfg(not(target_arch = "wasm32"))]
    scanner: Option<crate::qr::Scanner>,
    /// The code a browser types to be let in by its bridge.
    gate: gate::Form,
    /// The backend took requests in the last frame.
    was_open: bool,
    /// The page that chooses the devices was on screen in the last frame.
    was_choosing: bool,
    /// The form that adds a PC was on screen in the last frame.
    was_adding: bool,
    /// What the person chose, and what of it is kept already.
    settings: Settings,
    saved: Settings,
    /// The settings are on screen, over whatever was there: it carries on
    /// underneath, and is back when they close.
    settings_open: bool,
    /// The section of the settings that is open: `None` for the list of
    /// them, or where the list stands beside the pages, the first one.
    settings_at: Option<ui::settings::Section>,
    /// The list of sections stood beside the pages in the last frame.
    settings_beside: bool,
    /// The look the person chose, as last given to egui.
    look: Option<settings::Look>,
    /// The screen where this PC is shared is on screen, in the same way.
    host_open: bool,
    /// The page of a device that reaches this PC is on screen, or the one
    /// that pairs one more, in the same way.
    client_open: Option<ui::pcs::Opened>,
    /// This PC as a host.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    sharing: crate::host::Sharing,
    /// App time at which the window closes, once the stream it was closed
    /// on has been left.
    closes_at: Option<f64>,
    /// When the log was last told how the stream does, and the counts then.
    told: Option<(f64, Counts)>,
    /// A gamepad asked for something while nothing on screen was chosen,
    /// and the screen offered no first choice: the next frame chooses the
    /// first of what it shows, as Tab does.
    choose_first: bool,
    /// What was chosen on screen at the last frame, to bring a new choice
    /// into sight.
    focused: Option<Id>,
    /// Whether the keys, a gamepad or a remote went through the screens
    /// last, rather than a pointer or a finger: what is chosen is then
    /// ringed, as nothing else shows it.
    keys_lead: bool,
    /// Where what was just chosen is, for the page to scroll to it.
    bring_into_sight: Option<egui::Rect>,
    /// What Enter opened a list from, and whether Enter chose in that list
    /// since: the list then closes, and the choice goes back to it.
    opened_from: Option<Id>,
    chose_in_list: bool,
    /// This device's clipboard and the PC's, kept as one during a stream.
    #[cfg(not(target_arch = "wasm32"))]
    clipboard: crate::shared_clipboard::SharedClipboard,
    /// Newer versions of Leto. A browser gets its own from its bridge.
    #[cfg(not(target_arch = "wasm32"))]
    updates: crate::updates::Updates,
}

impl LetoApp {
    /// A list opened from a button, as a resolution's, closes once Enter
    /// chose in it, as a tap does, and what opened it is chosen again: egui
    /// leaves it open, and nothing chosen.
    fn close_chosen_list(&mut self, ctx: &egui::Context, raw_input: &egui::RawInput) {
        if std::mem::take(&mut self.chose_in_list) {
            egui::Popup::close_all(ctx);
            if let Some(opener) = self.opened_from.take() {
                ctx.memory_mut(|memory| memory.request_focus(opener));
            }
        }
        let enter = raw_input.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key: egui::Key::Enter, pressed: true, .. })
        });
        if !enter {
            return;
        }
        if egui::Popup::is_any_open(ctx) {
            self.chose_in_list = self.opened_from.is_some();
        } else {
            self.opened_from = ctx.memory(|memory| memory.focused());
        }
    }

    /// Called once before the first frame, with the settings kept from
    /// before.
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx);
        #[cfg(not(target_arch = "wasm32"))]
        crate::window::opened(window_of(cc));
        Self {
            backend: Backend::new(&cc.egui_ctx),
            state: State::new(),
            covers: Covers::default(),
            player: Player::default(),
            card: card(cc, settings.vsync),
            #[cfg(not(target_arch = "wasm32"))]
            updates: crate::updates::Updates::start(settings.auto_update, &cc.egui_ctx),
            pane: None,
            #[cfg(not(target_arch = "wasm32"))]
            overlaid: ui::over::Overlaid::default(),
            #[cfg(not(target_arch = "wasm32"))]
            front: std::sync::Arc::default(),
            pane_refused: false,
            preview: Preview::default(),
            #[cfg(not(target_arch = "wasm32"))]
            scanner: None,
            gate: gate::Form::default(),
            was_open: false,
            was_choosing: false,
            was_adding: false,
            saved: settings.clone(),
            settings,
            settings_open: false,
            settings_at: None,
            settings_beside: true,
            look: None,
            host_open: false,
            client_open: None,
            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
            sharing: crate::host::Sharing::default(),
            closes_at: None,
            told: None,
            choose_first: false,
            focused: None,
            keys_lead: false,
            bring_into_sight: None,
            opened_from: None,
            chose_in_list: false,
            #[cfg(not(target_arch = "wasm32"))]
            clipboard: crate::shared_clipboard::SharedClipboard::default(),
        }
    }

    /// During a stream: has the graphics card that decodes the pictures
    /// show them itself, on a pane it keeps over the place the window leaves
    /// them, with what the window shows there over them. Until the card
    /// draws that, holes in the pane show it. Where no pane opens, or the
    /// card cannot show pictures on it, the window draws them as before.
    fn place_pane(&mut self, ctx: &egui::Context, window: &eframe::Frame) {
        if self.pane.is_none() && !self.pane_refused {
            self.pane = window_of(window).and_then(Pane::open);
            self.pane_refused = self.pane.is_none();
        }
        let Some(pane) = &mut self.pane else { return };
        #[cfg(not(target_arch = "wasm32"))]
        self.backend.show_on(Some(leto_media::Pane {
            window: pane.handle(),
            torn: !self.settings.vsync,
            front: self.front.clone(),
        }));
        // Until the card has shown a picture the window leaves no place,
        // and the pane stays hidden.
        let scale = ctx.pixels_per_point();
        let place = self.player.hole().map(|hole| pixels(hole, scale));
        #[cfg(not(target_arch = "wasm32"))]
        let over = self.player.hole().and_then(|hole| self.overlaid.of(ctx, hole));
        #[cfg(not(target_arch = "wasm32"))]
        match self.front.put(over) {
            leto_media::Put::Shown => {
                pane.place(place, &[]);
                return;
            }
            // The card is at a picture, and the pane is right as it is but
            // for its place.
            leto_media::Put::Busy => {
                pane.move_to(place);
                ctx.request_repaint_after(std::time::Duration::from_millis(4));
                return;
            }
            leto_media::Put::Refused => {}
        }
        let holes: Vec<_> = self
            .player
            .hole()
            .into_iter()
            .flat_map(|hole| {
                self.player.over().iter().filter(move |over| over.rect.intersects(hole))
            })
            // Whole, for their rounded corners: what lies outside the pane
            // cuts nothing out of it.
            .map(|over| Hole {
                place: pixels(over.rect, scale),
                #[allow(clippy::cast_possible_truncation)]
                radius: (f32::from(over.radius) * scale).round() as i32,
            })
            .collect();
        pane.place(place, &holes);
    }

    /// Outside a stream, or when the person no longer asks for it: the
    /// pictures go to the window again, and the pane is closed.
    fn close_pane(&mut self) {
        self.pane_refused = false;
        if self.pane.is_some() {
            // The card hears of it before the pane is gone.
            self.backend.show_on(None);
            self.pane = None;
        }
    }
}

/// The handle Windows gave Leto's window. `None` anywhere else.
#[cfg(not(target_arch = "wasm32"))]
fn window_of(window: &impl raw_window_handle::HasWindowHandle) -> Option<isize> {
    use raw_window_handle::RawWindowHandle;

    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// A page in a browser is no window of Windows.
#[cfg(target_arch = "wasm32")]
const fn window_of(_window: &eframe::Frame) -> Option<isize> {
    None
}

/// A place of the window in its pixels, from points.
fn pixels(place: Rect, scale: f32) -> leto_system::pane::Place {
    // Rounded first: a screen has far fewer pixels than an `i32` counts.
    #[allow(clippy::cast_possible_truncation)]
    let pixel = |points: f32| (points * scale).round() as i32;
    let (left, top) = (pixel(place.min.x), pixel(place.min.y));
    [left, top, pixel(place.max.x) - left, pixel(place.max.y) - top]
}

/// The graphics card the window draws with, where it draws the stream's
/// pictures. With `vsync`, a picture never waits behind others for the
/// screen.
#[cfg(not(target_arch = "wasm32"))]
fn card(cc: &eframe::CreationContext<'_>, vsync: bool) -> Option<OnCard> {
    OnCard::new(cc.gl.as_deref(), vsync)
}

/// A browser's page shows the pictures itself.
#[cfg(target_arch = "wasm32")]
const fn card(_cc: &eframe::CreationContext<'_>, _vsync: bool) -> Option<OnCard> {
    None
}

/// This build of Leto has the screen where this PC is shared.
const HOSTS: bool = cfg!(not(any(target_arch = "wasm32", target_os = "android")));

impl LetoApp {
    /// The sections of the settings this device has.
    fn offered(&self) -> ui::settings::Offered {
        ui::settings::Offered {
            tunnel: self.backend.has_tunnel(),
            this_pc: HOSTS,
            updates: cfg!(not(target_arch = "wasm32")),
        }
    }

    /// Puts the settings on screen at `at`, or at their list.
    fn open_settings(&mut self, at: Option<ui::settings::Section>) {
        self.settings_open = true;
        self.host_open = false;
        self.client_open = None;
        self.settings_at = at;
    }

    /// Draws the settings of `section`. `heard` is how loud the microphone
    /// being tried is.
    fn settings_section(
        &mut self,
        ui: &mut egui::Ui,
        section: ui::settings::Section,
        heard: Option<f32>,
        now: f64,
    ) {
        use ui::settings::Section;
        match section {
            Section::Picture => {
                let native = crate::window::screen(ui.ctx(), self.settings.across());
                let decodable = self.backend.decodable();
                ui::settings::picture(ui, &mut self.settings, native, decodable);
            }
            Section::Sound => {
                let (names, chime) = (self.backend.device_names(), self.backend.chime());
                let choices = ui::devices::Choices {
                    chosen: &mut self.settings.devices,
                    names: names.as_ref(),
                    chime: &chime,
                };
                let asked = ui::devices::sound(ui, choices);
                self.devices_asked(&asked);
                ui::settings::sound(ui, &mut self.settings);
            }
            Section::Devices => {
                let (names, chime) = (self.backend.device_names(), self.backend.chime());
                let choices = ui::devices::Choices {
                    chosen: &mut self.settings.devices,
                    names: names.as_ref(),
                    chime: &chime,
                };
                let devices = self.state.devices.clone();
                let asked =
                    ui::devices::show(ui, &mut self.state, &devices, &self.preview, heard, choices);
                self.devices_asked(&asked);
            }
            Section::Keyboard => ui::settings::keyboard(ui, &mut self.settings),
            Section::Gamepads => ui::settings::gamepads(ui, &mut self.settings),
            Section::RemotePc => ui::settings::remote_pc(ui, &mut self.settings),
            Section::Tunnel => {
                // The tunnel is this device's: a browser has the one of its
                // bridge, and no say.
                self.state.watch_tunnel(now);
                ui.ctx().request_repaint_after_secs(1.0);
                match ui::settings::tunnel(ui, &mut self.state.tunnel) {
                    Some(ui::tunnel::Asked::Use) => self.state.use_tunnel(),
                    Some(ui::tunnel::Asked::Remove) => self.state.remove_tunnel(),
                    Some(ui::tunnel::Asked::Edit) => self.state.edit_tunnel(),
                    None => {}
                }
            }
            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
            Section::Sharing => {
                let settings = &mut self.settings;
                let (share, stream) = (&mut settings.share_this_pc, &mut settings.stream_this_pc);
                if self.sharing.show_sharing(ui, share, stream) {
                    self.settings_open = false;
                    self.host_open = true;
                }
            }
            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
            Section::Received => self.sharing.show_received(ui, &mut self.settings.cable),
            // Only a desktop shares its PC: the list offers neither here.
            #[cfg(any(target_arch = "wasm32", target_os = "android"))]
            Section::Sharing | Section::Received => {}
            Section::Appearance => ui::settings::appearance(ui, &mut self.settings),
            #[cfg(not(target_arch = "wasm32"))]
            Section::Updates => {
                ui::updates::section(ui, &self.updates, &mut self.settings.auto_update);
            }
            #[cfg(target_arch = "wasm32")]
            Section::Updates => {}
            Section::Advanced => {
                #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                self.sharing.show_advanced(ui);
                ui::settings::advanced(ui, &mut self.settings);
            }
        }
    }

    /// Does what the cards of the devices asked for.
    fn devices_asked(&self, asked: &ui::devices::Asked) {
        if asked.look_for_devices {
            self.backend.look_for_devices();
        }
        if asked.test_sound {
            self.backend.test_sound();
        }
    }
}

impl LetoApp {
    /// The list of PCs is on screen, with no other page over it.
    fn on_the_list(&self) -> bool {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        let covered = self.host_open || self.client_open.is_some();
        #[cfg(any(target_arch = "wasm32", target_os = "android"))]
        let covered = false;
        !covered && !self.settings_open && self.state.screen == Screen::Pcs
    }

    /// The window to put away instead of closing it, while Leto goes on
    /// beside the clock because this PC is shared.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    fn put_away(&self, window: &eframe::Frame) -> Option<isize> {
        window_of(window).filter(|_| self.sharing.stays())
    }

    /// Only a desktop is shared.
    #[cfg(any(target_arch = "wasm32", target_os = "android"))]
    const fn put_away(&self, _window: &eframe::Frame) -> Option<isize> {
        None
    }

    /// Runs the camera and the microphone of this device as `tried` has
    /// them, and no further: what is not on captures nothing. Returns how
    /// loud the microphone is while it captures. `scanning` when the camera
    /// looks for a QR code instead.
    fn try_devices(&mut self, ctx: &egui::Context, tried: &Devices, scanning: bool) -> Option<f32> {
        let watching = tried.camera == Trial::On || scanning;
        match self.backend.camera(watching, scanning) {
            Ok(Some(seen)) => {
                if scanning {
                    self.scan(ctx, &seen.picture);
                }
                self.preview.show(ctx, seen);
            }
            Ok(None) => {}
            Err(why) if scanning => self.state.scan_failed(why),
            Err(why) => self.state.device_failed(Device::Camera, why),
        }
        if !watching {
            self.preview.clear();
        }
        self.read_scanned(scanning);
        let seen = self
            .preview
            .texture()
            .filter(|_| scanning)
            .map(|texture| (texture.id(), self.preview.size()));
        self.state.tunnel.camera = seen.filter(|_| self.state.tunnel.scanning);
        self.state.add.camera = seen.filter(|_| self.state.add.scanning);
        let listening = tried.microphone == Trial::On;
        let heard = self.backend.hear(listening).unwrap_or_else(|why| {
            self.state.device_failed(Device::Microphone, why);
            None
        });
        if watching || listening {
            // What they capture changes all the time, touched or not.
            ctx.request_repaint_after_secs(1.0 / 30.0);
        }
        heard
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl LetoApp {
    /// Hands what the camera sees to the reader of QR codes.
    fn scan(&mut self, ctx: &egui::Context, picture: &egui::ColorImage) {
        let scanner = self.scanner.get_or_insert_with(|| {
            let ctx = ctx.clone();
            crate::qr::Scanner::new(move || ctx.request_repaint())
        });
        scanner.offer(picture);
    }

    /// Takes in what the reader of QR codes found, and lets it go once the
    /// camera stops looking.
    fn read_scanned(&mut self, scanning: bool) {
        if !scanning {
            self.scanner = None;
            return;
        }
        let Some(found) = self.scanner.as_mut().and_then(crate::qr::Scanner::take) else { return };
        // The person may be showing the wrong code: the camera goes on
        // looking, and says so.
        if self.state.add.scanning {
            match crate::qr::invitation(Some(found)) {
                Ok(invitation) => {
                    self.state.scanned_invitation(invitation);
                    self.scanner = None;
                }
                Err(why) => self.state.add.error = Some(why),
            }
        } else {
            match crate::qr::explain(Some(found)) {
                Ok(file) => {
                    self.state.scanned_tunnel(file);
                    self.scanner = None;
                }
                Err(why) => self.state.tunnel.refused = Some(why),
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl LetoApp {
    /// A browser scans nothing: the tunnel and the paired PCs are the ones
    /// of its bridge.
    fn scan(&mut self, _ctx: &egui::Context, _picture: &egui::ColorImage) {}

    fn read_scanned(&mut self, _scanning: bool) {}
}

impl eframe::App for LetoApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        theme::hear(raw_input);
        // A text field chosen, with a remote or a finger, shows the keyboard
        // on the screen where the system has one, and puts it away once it
        // is left.
        let connected = matches!(&self.state.screen, Screen::Stream(view) if view.connected);
        crate::window::show_typing(!connected && ctx.text_edit_focused());
        // While a stream is connected the keyboard is the PC's: the
        // interface must not act on Tab, Enter or Escape itself.
        if matches!(&self.state.screen, Screen::Stream(view) if view.connected) {
            self.player.take_keyboard(raw_input);
            // A browser reports how the mouse itself moved to the page, not
            // to egui.
            #[cfg(target_arch = "wasm32")]
            raw_input
                .events
                .extend(crate::window::mouse_moves().into_iter().map(egui::Event::MouseMoved));
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            crate::clipboard::shortcuts(raw_input);
            type_on_screen(raw_input, crate::window::typed());
            let nothing_chosen = nothing_chosen(ctx);
            if std::mem::take(&mut self.choose_first) && nothing_chosen {
                raw_input.events.extend(pressed(egui::Key::Tab));
            }
            for press in self.backend.gamepad_presses() {
                gamepad_press(ctx, raw_input, press, nothing_chosen);
            }
            if nothing_chosen {
                for press in remote_presses(raw_input) {
                    gamepad_press(ctx, raw_input, press, nothing_chosen);
                }
            }
            // The settings are one column: down and up go to the next and
            // the one before, as Tab does, where egui's own way of pointing
            // skips rows for what is closer sideways.
            if self.settings_open && !ctx.text_edit_focused() && !egui::Popup::is_any_open(ctx) {
                for event in &mut raw_input.events {
                    column_step(event);
                }
            }
            self.close_chosen_list(ctx, raw_input);
            for event in &raw_input.events {
                match event {
                    egui::Event::Key { pressed: true, .. } => self.keys_lead = true,
                    egui::Event::PointerMoved(_)
                    | egui::Event::PointerButton { .. }
                    | egui::Event::Touch { .. }
                    | egui::Event::MouseWheel { .. } => self.keys_lead = false,
                    _ => {}
                }
            }
            // A choice that comes from the gamepad's first press is made
            // without a key.
            if ctx.data(|data| data.get_temp::<bool>(Id::unique(widgets::GAMEPAD_START)).is_some())
            {
                self.keys_lead = true;
            }
        }
        // Gamepads say nothing to a stream that is connected: they go to
        // the PC, on their own way.
        if matches!(&self.state.screen, Screen::Stream(view) if view.connected) {
            let _ = self.backend.gamepad_presses();
        }
    }

    /// What shows where the app paints nothing. In a browser that is the
    /// page: the pictures of a stream are there, on a canvas behind this
    /// one, and every screen paints its own ground.
    #[cfg(target_arch = "wasm32")]
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    /// What is on the graphics card goes with the window.
    #[cfg(not(target_arch = "wasm32"))]
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let (Some(card), Some(gl)) = (&self.card, gl) {
            card.destroy(gl);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, window: &mut eframe::Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        crate::window::draw_at_screen_pace();
        if !matches!(&self.state.screen, Screen::Stream(view) if view.connected) {
            self.follow_focus(ui.ctx());
        }
        let now = ui.input(|input| input.time);
        let door = self.backend.door();
        let open = door == Door::Open;
        if open != self.was_open {
            // What was on screen belongs to a backend that is gone, or was
            // never there: start from the list of PCs.
            self.was_open = open;
            self.state = State::new();
            self.gate = gate::Form::default();
        }

        for event in self.backend.events() {
            match event {
                Event::Cover { host, app, image } => {
                    self.covers.insert(ui.ctx(), host, app, image);
                }
                // What was copied on the PC, for this device's clipboard,
                // while the stream it came from is still on screen.
                #[cfg(not(target_arch = "wasm32"))]
                Event::Clipboard { attempt, text } => {
                    let watched = matches!(&self.state.screen, Screen::Stream(view) if view.attempt == attempt);
                    if watched
                        && self.settings.share_clipboard
                        && let Some(text) = self.clipboard.copied_on_pc(&text.0)
                    {
                        crate::clipboard::copy(ui.ctx(), text);
                    }
                }
                other => self.state.apply(other, now),
            }
        }
        if open {
            self.state.tick(now);
        }
        // A phone turns to landscape for a stream, as the PC's screen is.
        // A monitor stands as it stands: only a phone's own screen turns.
        leto_system::orientation::landscape(
            matches!(self.state.screen, Screen::Stream(_)) && !crate::window::on_plugged_screen(),
        );

        // The devices chosen are used from the next moment, and the page
        // that chooses them starts with the ones there are now.
        self.backend.choose_devices(&self.settings.devices);
        let section = (door == Door::Open && self.settings_open)
            .then(|| {
                let offered = self.offered();
                ui::settings::shown(self.settings_at, offered, self.settings_beside)
            })
            .flatten();
        let choosing =
            matches!(section, Some(ui::settings::Section::Devices | ui::settings::Section::Sound));
        if choosing && !self.was_choosing {
            self.backend.look_for_devices();
        }
        self.was_choosing = choosing;

        // The camera and the microphone are tried out in one section of the
        // settings, and are off everywhere else.
        if section != Some(ui::settings::Section::Devices) {
            self.state.stop_trying_devices();
        }
        let tried = self.state.devices.clone();
        // The camera looks for a QR code only while the tunnel's card, or
        // the form that adds a PC, shows that it does.
        let scanning = section == Some(ui::settings::Section::Tunnel) && self.backend.has_tunnel();
        if !scanning {
            self.state.tunnel.scanning = false;
        }
        let adding = door == Door::Open && self.on_the_list() && self.state.add.open;
        if adding && !self.was_adding {
            self.backend.look_for_cameras();
        }
        self.was_adding = adding;
        self.state.has_camera = adding && self.backend.has_camera();
        if !adding {
            self.state.add.scanning = false;
        }
        let scanning = self.state.tunnel.scanning || self.state.add.scanning;
        let heard = self.try_devices(ui.ctx(), &tried, scanning);

        // Closing the window leaves a connected stream first, as the person
        // would: the PC lets go of what was held, and draws its pointer
        // again. The window closes a moment later.
        //
        // While this PC is shared, closing the window only puts it away:
        // Leto goes on beside the clock.
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        {
            let settings = &mut self.settings;
            let (share, stream, cable) =
                (settings.share_this_pc, &mut settings.stream_this_pc, settings.cable.as_deref());
            self.sharing.follow(share, stream, cable, window_of(window), ui.ctx());
        }
        let put_away = self.put_away(window);
        let close = ui.input(|input| input.viewport().close_requested());
        if close
            && self.closes_at.is_none()
            && matches!(&self.state.screen, Screen::Stream(view) if view.connected)
        {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.player.leave_to_close();
            self.closes_at = Some(now + CLOSES_AFTER_LEAVING);
        } else if let (true, Some(window)) = (close, put_away) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            leto_system::shown::hide(window);
        }
        if let Some(at) = self.closes_at {
            if now < at {
                ui.ctx().request_repaint_after_secs((at - now) as f32);
            } else if let Some(window) = put_away {
                self.closes_at = None;
                leto_system::shown::hide(window);
            } else {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        let streaming = matches!((&door, &self.state.screen), (Door::Open, Screen::Stream(_)));
        #[cfg(not(target_arch = "wasm32"))]
        self.updates.follow(
            self.settings.auto_update,
            streaming,
            ui.input(|input| !input.events.is_empty()),
        );
        // Light or dark as the person or the system asks, and dark around a
        // stream.
        if self.look != Some(self.settings.look) {
            self.look = Some(self.settings.look);
            theme::choose(ui.ctx(), self.settings.look);
        }
        theme::follow(ui, streaming);
        match (&door, self.state.screen.clone()) {
            // A stream takes the whole window: no bar, no margins.
            (Door::Open, Screen::Stream(view)) => {
                // Only the pictures the person sees are worth the work, and
                // the battery: one a second while another window has the
                // person's attention, none while this one is out of sight.
                let pace = ui.input(|input| {
                    let window = input.viewport();
                    if window.minimized == Some(true) || window.occluded == Some(true) {
                        Pace::Hidden
                    } else if input.focused {
                        Pace::Full
                    } else {
                        Pace::Glance
                    }
                });
                self.backend.pace(pace);
                self.backend.mute(self.settings.mute_in_background && pace != Pace::Full);
                self.backend.allow_graphics_card(self.settings.decoder.hardware());
                let keeps = self.card.as_ref().is_some_and(OnCard::keeps);
                self.backend.keep_on_card(keeps);
                if let Some(picture) = self.backend.take_picture() {
                    self.player.picture(ui.ctx(), picture, self.card.as_ref());
                }
                let sound_problem = self.backend.sound_problem();
                let picture_problem = self.backend.picture_problem();
                // The microphone captures while its switch is on, and not a
                // moment longer.
                let listening = view.connected && view.microphone == Mic::On;
                let voice = self.backend.microphone(listening).unwrap_or_else(|problem| {
                    self.state.microphone_failed(problem);
                    None
                });
                // The same goes for the camera.
                let filming = view.connected && view.camera == Cam::On;
                let film = self.backend.film(filming).unwrap_or_else(|problem| {
                    self.state.camera_failed(problem);
                    None
                });
                let (counts, round_trip) = (self.backend.counts(), self.backend.round_trip());
                self.tell_the_log(now, counts, round_trip);
                // The stream screen paints its own ground: on the web the
                // pictures show through the window.
                let inputs = egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ui, |ui| {
                        let status = Status {
                            sound_problem: sound_problem.as_deref(),
                            picture_problem: picture_problem.as_deref(),
                            voice,
                            film,
                            counts,
                            round_trip,
                        };
                        let settings = &mut self.settings;
                        ui::stream::show(
                            ui,
                            &mut self.state,
                            &view,
                            &mut self.player,
                            settings,
                            status,
                        )
                    })
                    .inner;
                // What was copied on either side, for the other.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let plays =
                        view.connected && !view.reconnecting && self.settings.share_clipboard;
                    let focused = ui.input(|input| input.focused);
                    let asked = self.clipboard.frame(
                        now,
                        plays,
                        focused,
                        &inputs,
                        crate::clipboard::pasted,
                    );
                    for request in asked {
                        self.backend.send(request);
                    }
                    if let Some(wait) = self.clipboard.wake_in(now) {
                        ui.ctx().request_repaint_after_secs(wait as f32);
                    }
                }
                // Before anything else is asked of the backend: what was
                // held down is let go of before the stream is left.
                self.backend.input(inputs);
                if let Some((screen, across)) = self.player.new_screen(ui.ctx(), now) {
                    let (screen, choices) = self.settings.stream(
                        Some(screen),
                        self.backend.decodable(),
                        crate::window::shows_hdr(across),
                    );
                    self.state.fit_stream(screen, choices);
                }
                let (dropped, stop) = self.player.take_files();
                if !dropped.is_empty() || stop {
                    self.backend.send_files(dropped, stop);
                }
                self.backend.place_picture(self.player.hole());
                self.place_pane(ui.ctx(), window);
            }
            (door, screen) => {
                self.told = None;
                #[cfg(not(target_arch = "wasm32"))]
                self.clipboard.frame(now, false, false, &[], || None);
                self.player.clear(ui.ctx());
                self.backend.place_picture(None);
                self.close_pane();
                // Clear of the system's bars, where the window goes under them.
                let ppp = ui.ctx().pixels_per_point();
                let [top, bottom] = leto_system::bars::heights().map(|pixels| pixels / ppp);
                let ground = egui::Frame::new().fill(theme::ground()).inner_margin(egui::Margin {
                    top: top.round() as i8,
                    bottom: bottom.round() as i8,
                    ..egui::Margin::ZERO
                });
                // Before the screen: a key that would go back a screen goes
                // no further than the window that asks for a code.
                #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                self.sharing.ask_for_code(ui.ctx());
                egui::CentralPanel::default().frame(ground).show(ui, |ui| {
                    top_bar(ui);
                    // Going back closes the settings, as their back button
                    // does, and only them: the screen under them stays.
                    // The same goes for the screen that shares this PC.
                    if self.settings_open && widgets::back_asked(ui) {
                        // On a phone, back goes from a section to their
                        // list first.
                        if !self.settings_beside && self.settings_at.is_some() {
                            self.settings_at = None;
                        } else {
                            self.settings_open = false;
                        }
                    } else if self.host_open && widgets::back_asked(ui) {
                        // From the page of an app to the screen under it
                        // first.
                        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                        let stays = self.sharing.back();
                        #[cfg(any(target_arch = "wasm32", target_os = "android"))]
                        let stays = false;
                        self.host_open = stays;
                    } else if self.client_open.is_some() && widgets::back_asked(ui) {
                        self.client_open = None;
                    }
                    let scroll = egui::ScrollArea::vertical().auto_shrink(false);
                    // The settings and the screens scroll on their own.
                    let scroll = scroll.id_salt(if self.settings_open {
                        "settings"
                    } else if self.host_open {
                        "this-pc"
                    } else if self.client_open.is_some() {
                        "client"
                    } else {
                        "screen"
                    });
                    let sight = self.bring_into_sight.take();
                    scroll.show(ui, |ui| {
                        if let Some(sight) = sight {
                            ui.scroll_to_rect(sight, None);
                        }
                        widgets::page(ui, |ui| match (door, screen) {
                            _ if self.settings_open => {
                                self.settings_beside =
                                    ui.available_width() >= ui::settings::SIDE_LIST;
                                let back_to = back_to(&self.state.screen).to_owned();
                                let offered = self.offered();
                                let mut at = self.settings_at;
                                let asked = ui::settings::show(
                                    ui,
                                    &mut at,
                                    offered,
                                    &back_to,
                                    |ui, section| self.settings_section(ui, section, heard, now),
                                );
                                self.settings_at = at;
                                if asked.back {
                                    self.settings_open = false;
                                }
                            }
                            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                            _ if self.host_open => {
                                let back_to = back_to(&self.state.screen).to_owned();
                                let (share, stream) =
                                    (self.settings.share_this_pc, self.settings.stream_this_pc);
                                match self.sharing.show(ui, share, stream, &back_to) {
                                    crate::host::Shown::Stays => {}
                                    crate::host::Shown::Back => self.host_open = false,
                                    crate::host::Shown::Settings => {
                                        self.open_settings(Some(ui::settings::Section::Sharing));
                                    }
                                    crate::host::Shown::Received => {
                                        self.open_settings(Some(ui::settings::Section::Received));
                                    }
                                }
                            }
                            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                            _ if self.client_open.is_some() => {
                                let back_to = back_to(&self.state.screen).to_owned();
                                let icons = &mut self.settings.client_icons;
                                if let Some(opened) = &self.client_open
                                    && self.sharing.show_client(ui, opened, icons, &back_to)
                                {
                                    self.client_open = None;
                                }
                            }
                            (Door::Closed(problem), _) => out_of_order(ui, problem),
                            (Door::Opening { failed }, _) => gate::reaching(ui, *failed),
                            (Door::Code { refused, checking }, _) => {
                                let code = gate::code(ui, &mut self.gate, *refused, *checking);
                                if let Some(code) = code {
                                    self.backend.knock(&code);
                                }
                            }
                            (Door::Open, Screen::Pcs) => {
                                #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
                                let (own, shared, streamed, clients) = (
                                    self.sharing.own(&self.state.hosts),
                                    self.sharing.shared(),
                                    self.sharing.streamed(),
                                    self.sharing.clients(&self.settings.client_icons),
                                );
                                #[cfg(any(target_arch = "wasm32", target_os = "android"))]
                                let (own, shared, streamed, clients) =
                                    (Vec::new(), false, None, None::<Vec<_>>);
                                let this_pc = ui::pcs::ThisPc {
                                    own: &own,
                                    shared,
                                    streamed: streamed.as_ref(),
                                    clients: clients.as_deref(),
                                };
                                #[cfg(not(target_arch = "wasm32"))]
                                ui::updates::notice(ui, &self.updates);
                                match ui::pcs::show(ui, &mut self.state, this_pc, now) {
                                    Some(ui::pcs::Asked::Settings) => self.open_settings(None),
                                    Some(ui::pcs::Asked::Devices) => {
                                        self.open_settings(Some(ui::settings::Section::Devices));
                                    }
                                    Some(ui::pcs::Asked::ThisPc) => self.host_open = true,
                                    Some(ui::pcs::Asked::Client(opened)) => {
                                        self.client_open = Some(opened);
                                    }
                                    None => {}
                                }
                                ui.add_space(24.0);
                                ui.label(widgets::dim(build_line()).size(theme::SMALL - 1.0));
                            }
                            (Door::Open, Screen::Pairing(pairing)) => {
                                ui::pairing::show(ui, &mut self.state, &pairing, now);
                            }
                            (Door::Open, Screen::Apps(view)) => {
                                let (covers, settings) = (&self.covers, &self.settings);
                                let decodable = || self.backend.decodable();
                                ui::apps::show(
                                    ui,
                                    &mut self.state,
                                    &view,
                                    covers,
                                    settings,
                                    decodable,
                                    now,
                                );
                            }
                            // Handled above.
                            (Door::Open, Screen::Stream(_)) => {}
                        });
                    });
                    // A back that no screen took was asked on the first
                    // one, where Android's back puts the app behind the
                    // others, as it does any app's first screen.
                    let system = ui.input(|input| input.key_pressed(egui::Key::BrowserBack));
                    if system && widgets::back_asked(ui) {
                        leto_system::task::go_behind();
                    }
                });
            }
        }

        if !streaming {
            // Last, so that the pointer on an edge shows that it resizes the
            // window, whatever is under it. A stream's edges are the PC's.
            frame::edges(ui.ctx());
        }

        // Covers are only kept for the PC whose apps are on screen, or were a
        // moment ago: leaving a stream returns to them.
        let shown = match &self.state.screen {
            Screen::Apps(view) => Some(&view.host.id),
            Screen::Stream(view) => Some(&view.host.id),
            _ => None,
        };
        self.covers.keep_only(shown);

        for request in self.state.take_requests() {
            self.backend.send(request);
        }
        // Gamepads are read away from the window, and go straight to the PC.
        self.backend.swap_gamepad_buttons(self.settings.swap_gamepad_buttons);
        if self.settings != self.saved {
            // A change is kept at once: a crash loses none.
            self.saved = self.settings.clone();
            settings::save(self.settings.clone());
        }
        // What a gamepad asked that no first choice took goes to the first
        // of what the screen shows, at the next frame.
        let start = Id::unique(widgets::GAMEPAD_START);
        if ui.ctx().data_mut(|data| data.remove_temp::<bool>(start)).is_some() {
            self.choose_first = true;
            ui.ctx().request_repaint();
        }
        if open && self.state.screen == Screen::Pcs {
            // Wake up for the next search even if nobody touches the app.
            ui.ctx().request_repaint_after_secs(1.0);
        }
    }
}

impl LetoApp {
    /// Tells the log now and then how the stream does, at `now`: the numbers
    /// the statistics show over the picture, for whoever reads the log of a
    /// stream that was slow.
    fn tell_the_log(&mut self, now: f64, counts: Option<Counts>, round_trip: Option<Duration>) {
        let Some(counts) = counts else { return };
        let Some((then, before)) = self.told else {
            self.told = Some((now, counts));
            return;
        };
        // A new stream counts from nothing again.
        if counts.received < before.received {
            self.told = Some((now, counts));
        } else if now - then >= TOLD_EVERY {
            if let Some(rates) = Rates::between(&before, &counts, 0, now - then) {
                log::debug!("{}{}", rates.told(round_trip), stats::drawn(self.player.drawn()));
            }
            self.told = Some((now, counts));
        }
    }
}

/// The bar at the top: the logo and nothing else. Where Leto draws the
/// window's frame, the bar moves the window, and the buttons that minimize,
/// maximize and close it sit in its top right corner.
fn top_bar(ui: &mut egui::Ui) {
    let width = ui.available_width();
    // The logo is as far from the top of the window as from its left side,
    // where the pages under it start too.
    let margin = if width < 560.0 { 16.0 } else { 32.0 };
    let bar = Rect::from_min_size(ui.cursor().min, egui::vec2(width, margin + LOGO.y + 16.0));
    frame::drag_by(ui, bar, Id::unique("top-bar"));
    let buttons_width = 3.0 * frame::BUTTON_WIDTH;
    if frame::OWN {
        // In the corner, where the pointer stops, as Windows puts them.
        let corner = Rect::from_min_size(
            bar.right_top() - egui::vec2(buttons_width, 0.0),
            egui::vec2(buttons_width, frame::BUTTON_HEIGHT),
        );
        let layout = Layout::right_to_left(Align::Min);
        // Taking no room from the bar, which goes under them.
        let mut buttons = ui.new_child(UiBuilder::new().max_rect(corner).layout(layout));
        frame::buttons(&mut buttons, egui::vec2(frame::BUTTON_WIDTH, frame::BUTTON_HEIGHT), 0);
    }
    // The line the logo sits on.
    let line = Rect::from_center_size(
        pos2(bar.center().x, bar.top() + margin + LOGO.y / 2.0),
        egui::vec2(width, 36.0),
    );
    let mut line_ui =
        ui.new_child(UiBuilder::new().max_rect(line).layout(Layout::left_to_right(Align::Center)));
    line_ui.add_space(margin);
    // The moon of the logo is ivory by night and ink by day.
    let logo = if theme::by_day() {
        egui::include_image!("../../../assets/brand/svg/leto-logo-on-light.svg")
    } else {
        egui::include_image!("../../../assets/brand/svg/leto-logo.svg")
    };
    line_ui.add(egui::Image::new(logo).fit_to_exact_size(LOGO));
    ui.advance_cursor_after_rect(bar);
}

/// A key pressed and let go of, as a keyboard sends it.
/// Puts what the keyboard on the screen typed into `raw_input`, as a
/// keyboard would have: the chosen text field takes it.
fn type_on_screen(raw_input: &mut egui::RawInput, typed: Vec<crate::window::Typed>) {
    use crate::window::Typed;
    for typed in typed {
        match typed {
            Typed::Text(text) => raw_input.events.push(egui::Event::Text(text)),
            Typed::RubOut => raw_input.events.extend(pressed(egui::Key::Backspace)),
            Typed::Enter => raw_input.events.extend(pressed(egui::Key::Enter)),
        }
    }
}

fn pressed(key: egui::Key) -> [egui::Event; 2] {
    [true, false].map(|pressed| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    })
}

impl LetoApp {
    /// Brings what was just chosen with the keys, a gamepad or a remote into
    /// sight, scrolling the page if it was out of it, and rings it: egui
    /// moves from a choice to the next but does neither.
    fn follow_focus(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|memory| memory.focused());
        let chosen = focused.and_then(|id| ctx.read_response(id));
        if focused != self.focused {
            self.focused = focused;
            // The page's scroll area takes it, from inside.
            self.bring_into_sight = chosen.as_ref().map(|chosen| chosen.rect);
        }
        let Some(chosen) = chosen.filter(|_| self.keys_lead) else { return };
        let ring = egui::LayerId::new(egui::Order::Foreground, Id::unique("leto-chosen"));
        ctx.layer_painter(ring).rect_stroke(
            chosen.rect.expand(3.0),
            theme::CONTROL_RADIUS,
            egui::Stroke::new(2.0, theme::sun()),
            egui::StrokeKind::Outside,
        );
    }
}

/// Whether nothing on screen is chosen, for a gamepad or a remote to start
/// from the first choice of the screen. A window over the screen, as the
/// one that asks for the code of a device, counts as chosen: what is
/// pressed goes to it, and never opens what is under it.
fn nothing_chosen(ctx: &egui::Context) -> bool {
    ctx.memory(|memory| memory.focused().is_none() && memory.top_modal_layer().is_none())
}

/// What a gamepad pressed outside a stream, as the keyboard would ask it:
/// the arrows go from one choice to the next, A opens what is chosen, B
/// goes back. While `nothing_chosen`, pointing or choosing starts from the
/// first choice of the screen instead, which A opens at once.
fn gamepad_press(
    ctx: &egui::Context,
    raw_input: &mut egui::RawInput,
    press: Press,
    nothing_chosen: bool,
) {
    let key = match press {
        Press::Back => egui::Key::Escape,
        _ if nothing_chosen => {
            let open = press == Press::Choose;
            let start = Id::unique(widgets::GAMEPAD_START);
            ctx.data_mut(|data| {
                let open = open || data.get_temp::<bool>(start).unwrap_or(false);
                data.insert_temp(start, open);
            });
            return;
        }
        Press::Choose => egui::Key::Enter,
        Press::Up => egui::Key::ArrowUp,
        Press::Down => egui::Key::ArrowDown,
        Press::Left => egui::Key::ArrowLeft,
        Press::Right => egui::Key::ArrowRight,
    };
    raw_input.events.extend(pressed(key));
}

/// Down as Tab and up as Shift+Tab, in a page of one column.
fn column_step(event: &mut egui::Event) {
    if let egui::Event::Key { key, modifiers, .. } = event
        && modifiers.is_none()
    {
        match key {
            egui::Key::ArrowDown => *key = egui::Key::Tab,
            egui::Key::ArrowUp => {
                *key = egui::Key::Tab;
                *modifiers = egui::Modifiers::SHIFT;
            }
            _ => {}
        }
    }
}

/// Takes out of `raw_input` the arrows and Enter pressed while nothing is
/// chosen, for [`gamepad_press`] to start from the first choice of the
/// screen, as a gamepad does: a television's remote has only those, and
/// egui moves from a choice to the next but starts from none.
fn remote_presses(raw_input: &mut egui::RawInput) -> Vec<Press> {
    let mut presses = Vec::new();
    raw_input.events.retain(|event| {
        let egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } = event else {
            return true;
        };
        if !modifiers.is_none() {
            return true;
        }
        let press = match key {
            egui::Key::Enter => Press::Choose,
            egui::Key::ArrowUp => Press::Up,
            egui::Key::ArrowDown => Press::Down,
            egui::Key::ArrowLeft => Press::Left,
            egui::Key::ArrowRight => Press::Right,
            _ => return true,
        };
        presses.push(press);
        false
    });
    presses
}

/// The name of the screen under the settings, for their back button.
fn back_to(screen: &Screen) -> &str {
    match screen {
        Screen::Pcs => "PCs",
        Screen::Pairing(_) => "Pairing",
        Screen::Apps(view) => &view.host.name,
        Screen::Stream(_) => "Stream",
    }
}

/// Shown instead of every screen when the backend cannot work at all.
fn out_of_order(ui: &mut egui::Ui, problem: &Unavailable) {
    ui.add_space((ui.available_height() * 0.16).clamp(16.0, 120.0));
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        icons::monitor(ui.painter(), rect, theme::line());
        ui.add_space(6.0);
        ui.label(RichText::new(problem.title).size(20.0));
        ui.scope(|ui| {
            ui.set_max_width(460.0_f32.min(ui.available_width()));
            let text = widgets::dim(problem.explanation.as_str());
            ui.add(egui::Label::new(text).wrap().halign(Align::Center));
        });
        ui.add_space(18.0);
        ui.label(widgets::dim(build_line()).size(theme::SMALL - 1.0));
    });
}

/// The small line at the bottom: version and platform.
fn build_line() -> String {
    let name = Platform::current().map_or("unsupported platform", Platform::name);
    format!("{} {} · {name}", brand::NAME, leto_core::VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remotes_arrows_and_enter_start_from_the_first_choice() {
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut raw = egui::RawInput {
            events: vec![
                key(egui::Key::ArrowDown, egui::Modifiers::NONE),
                key(egui::Key::Enter, egui::Modifiers::NONE),
                key(egui::Key::ArrowLeft, egui::Modifiers::ALT),
                key(egui::Key::A, egui::Modifiers::NONE),
            ],
            ..egui::RawInput::default()
        };
        assert_eq!(remote_presses(&mut raw), [Press::Down, Press::Choose]);
        // Alt+Left goes back, and a letter is no remote's.
        assert_eq!(raw.events.len(), 2);
    }

    /// Runs one frame of what was pressed, taken as the app takes it, with
    /// a window over the screen when `over`: nothing in it is chosen, as in
    /// the window that says how a pairing ended. Returns whether the first
    /// choice of the screen, under the window, opened, and whether the
    /// window heard Enter.
    fn frame_under_a_window(
        ctx: &egui::Context,
        events: &[egui::Event],
        over: bool,
    ) -> (bool, bool) {
        let mut raw = egui::RawInput { events: events.to_vec(), ..egui::RawInput::default() };
        let nothing_chosen = nothing_chosen(ctx);
        if nothing_chosen {
            for press in remote_presses(&mut raw) {
                gamepad_press(ctx, &mut raw, press, nothing_chosen);
            }
        }
        let (mut opened, mut heard) = (false, false);
        let mut output = ctx.run_ui(raw, |ui| {
            if over {
                egui::Modal::new(Id::unique("over the screen")).show(ui.ctx(), |ui| {
                    ui.label("Paired");
                    heard = ui.input(|input| input.key_pressed(egui::Key::Enter));
                });
            }
            let first = ui.button("First choice");
            opened = widgets::first_choice(ui, &first) || first.clicked();
        });
        output.textures_delta.clear();
        (opened, heard)
    }

    #[test]
    fn a_window_over_the_screen_hears_enter_and_opens_nothing_under_it() {
        let ctx = egui::Context::default();
        frame_under_a_window(&ctx, &[], true);
        assert_eq!(frame_under_a_window(&ctx, &pressed(egui::Key::Enter), true), (false, true));
        // Once it is gone, Enter starts from the screen's first choice again.
        frame_under_a_window(&ctx, &[], false);
        assert_eq!(frame_under_a_window(&ctx, &pressed(egui::Key::Enter), false), (true, false));
    }

    /// Runs one frame with what a gamepad pressed, over two buttons, the
    /// first of which is the screen's first choice. Returns which button
    /// was clicked, and which is chosen after the frame.
    fn pads_frame(ctx: &egui::Context, presses: &[Press]) -> (Option<usize>, Option<usize>) {
        let mut raw = egui::RawInput::default();
        let nothing_chosen = nothing_chosen(ctx);
        for press in presses {
            gamepad_press(ctx, &mut raw, *press, nothing_chosen);
        }
        let (mut clicked, mut ids) = (None, Vec::new());
        let mut output = ctx.run_ui(raw, |ui| {
            for index in 0..2 {
                let button = ui.button(format!("Choice {index}"));
                let open = index == 0 && widgets::first_choice(ui, &button);
                if button.clicked() || open {
                    clicked = Some(index);
                }
                ids.push(button.id);
            }
        });
        output.textures_delta.clear();
        let chosen = ctx.memory(|memory| memory.focused());
        (clicked, ids.iter().position(|id| Some(*id) == chosen))
    }

    #[test]
    fn a_gamepad_chooses_and_opens_as_a_keyboard_would() {
        let ctx = egui::Context::default();
        pads_frame(&ctx, &[]);
        // Nothing chosen yet: A opens the first choice at once.
        assert_eq!(pads_frame(&ctx, &[Press::Choose]), (Some(0), Some(0)));
        // Then the arrows go from one choice to the next, and A opens it.
        assert_eq!(pads_frame(&ctx, &[Press::Down]), (None, Some(1)));
        assert_eq!(pads_frame(&ctx, &[Press::Choose]), (Some(1), Some(1)));
        // B is Escape: back, and nothing chosen any more.
        assert_eq!(pads_frame(&ctx, &[Press::Back]), (None, None));
        // Pointing while nothing is chosen chooses the first, and opens
        // nothing.
        assert_eq!(pads_frame(&ctx, &[Press::Right]), (None, Some(0)));
    }

    #[test]
    fn a_place_in_points_is_the_same_place_in_pixels() {
        let place = Rect::from_min_max(pos2(10.0, 20.4), pos2(110.0, 70.4));
        assert_eq!(pixels(place, 1.0), [10, 20, 100, 50]);
        // Each edge goes to the nearest pixel: two places side by side
        // stay side by side.
        assert_eq!(pixels(place, 1.5), [15, 31, 150, 75]);
        let beside = Rect::from_min_max(pos2(110.0, 20.4), pos2(200.0, 70.4));
        assert_eq!(pixels(beside, 1.5)[0], 15 + 150);
    }
}
