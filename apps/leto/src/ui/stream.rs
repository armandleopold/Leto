//! An app of a PC, streamed: the picture fills the window, and the keyboard
//! and the mouse of this device go to the PC.

use egui::{
    Align, Align2, Color32, CursorIcon, Event, FontId, Id, Key, Layout, Margin, MouseWheelUnit,
    Order, PointerButton, Pos2, Rect, RichText, Sense, Stroke, TextFormat, TextureHandle, Ui,
    UiBuilder, Vec2,
    text::{LayoutJob, TextWrapping},
    vec2,
};
use std::{path::PathBuf, time::Duration};

use leto_core::{
    engine::{Codec, LinkKind, Rate, ScreenMode, SendEnd, Sending},
    input::Input,
    model::{Encrypted, HostKind, Way},
};

use super::{arrival, card::OnCard, frame, icons, widgets};
use crate::{
    backend::{Filming, Picture},
    input::{Controls, HAS_POINTER, PC_POINTER_KEYS, Shortcut, hides_its_pointer},
    settings::Settings,
    state::{Cam, Mic, State, StreamView},
    stats::{Counts, Rates},
    theme,
    touch::{Gesture, Touches},
    window::{self, Unspannable},
};

/// Seconds the bar stays when a stream starts, to say how to get out of it.
const BAR_STAYS: f64 = 6.0;
/// Seconds the bar comes back for when it has something new to say.
const BAR_RETURNS: f64 = 4.0;
/// Seconds a second back leaves the stream for, after the first: the bar
/// says so for as long.
const BACK_WAITS: f64 = 8.0;
/// Seconds the bar says why a stream is on one screen and not on several.
const SCREENS_SAID: f64 = 10.0;
/// Seconds the screen under a stream has to stay the same before the stream
/// is asked to fit it. Screens go one after the other when a dock is
/// unplugged, and the window goes from one to the next.
const SCREEN_SETTLES: f64 = 1.5;
/// Seconds the grip that opens the bar stays after the pointer last moved.
const GRIP_STAYS: f32 = 2.5;
/// Resting the pointer here, at the top of the window, opens the bar.
const GRIP_ZONE: Vec2 = Vec2::new(150.0, 16.0);
/// The pointer still counts as over the bar this close to it.
const BAR_MARGIN: f32 = 10.0;

/// The system shows a keyboard on the screen only when asked, and the bar
/// has a button for it: a phone or a tablet has no other.
const ON_SCREEN_KEYBOARD: bool = cfg!(target_os = "android");

/// Android's back gesture and button are the system's, not a key of the
/// PC: during a stream they ask to leave it. A keyboard's back key, on a
/// computer, is the PC's like every other key.
const SYSTEM_BACK: bool = cfg!(target_os = "android");

/// A browser fills the screen with F11 on its own, without telling the
/// page: there, F11 is not Leto's to act on.
const F11_FILLS: bool = cfg!(not(target_arch = "wasm32"));
/// A stream fills the screen as soon as it connects, as in Moonlight, unless
/// the person chose otherwise. A browser only lets a page fill the screen
/// right after a click.
const FILLS_ON_CONNECT: bool = cfg!(not(target_arch = "wasm32"));
/// Seconds between two updates of the statistics.
const STATISTICS_EVERY: f64 = 1.0;
/// Seconds without a picture after which a stream says that it lost its
/// PC. A PC sends pictures several times a second, but on a network that
/// comes and goes, as in a moving train, pictures stop for a few seconds
/// and come again: until then the stream shows what arrives, without a
/// sign. Ten seconds is also how long the PC and Moonlight wait before
/// they give a silent connection up.
const LOST_AFTER: f64 = 10.0;

/// The quietest sound the microphone's meter shows, in decibels below the
/// loudest a microphone captures.
const METER_FLOOR: f32 = -50.0;

/// A key that went down or came up while a stream had the keyboard.
enum KeyStroke {
    /// As the window heard of it.
    Window {
        /// The key by what the layout prints on it.
        printed: Key,
        /// The key by where it sits, when the system says.
        place: Option<Key>,
        down: bool,
    },
    /// Taken from the system before it acted on it: the Windows key,
    /// Alt+Tab and every other key, which the window never hears of.
    System(window::Stroke),
}

/// What the pictures of the stream are shown on.
// A browser shows them behind the window, and never draws them.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Surface {
    /// The graphics card turns them into pixels as the window draws them,
    /// this large.
    Card(OnCard, [usize; 2]),
    /// The window draws them from pixels.
    Texture(TextureHandle),
    /// The backend shows them behind the window, this large: the window
    /// leaves a hole.
    Behind([usize; 2]),
}

impl Surface {
    /// Width and height of the pictures.
    fn size(&self) -> [usize; 2] {
        match self {
            Self::Texture(texture) => texture.size(),
            Self::Card(_, size) | Self::Behind(size) => *size,
        }
    }
}

/// The stream on screen: its picture, and what the person does to it.
#[derive(Default)]
pub struct Player {
    surface: Option<Surface>,
    /// Where the window lets pictures shown behind it through.
    hole: Option<Rect>,
    /// The size of the pictures and of what they were last drawn on, both
    /// in pixels: the same when a pixel of the PC is one of this screen.
    drawn: Option<([usize; 2], [u32; 2])>,
    /// What the window shows over the pictures in this frame: the bar, the
    /// statistics, a sign. Pictures the backend shows over the window
    /// leave these free.
    over: Vec<Over>,
    /// The stream screen made the window fill the screen, so leaving the
    /// stream gives the window back.
    filled_screen: bool,
    controls: Controls,
    /// The fingers on a touch screen, for the right button and the wheel.
    touches: Touches,
    /// The keyboard on the screen shows, for the PC.
    typing: bool,
    /// Keys taken from the interface before it acted on them.
    strokes: Vec<KeyStroke>,
    /// The mouse turns the view of a game instead of moving a pointer.
    game_mouse: bool,
    /// The pointer is being kept inside the window, for the game mouse.
    pointer_kept: bool,
    /// App time until which the bar stays although nobody asks for it.
    /// `None` until the stream connects.
    bar_until: Option<f64>,
    /// Where the bar was in the last frame, when it was there.
    bar: Option<Rect>,
    /// The microphone as it was in the last frame of this stream, and
    /// whether it was capturing.
    microphone_was: Option<Mic>,
    captured: bool,
    /// The same for the camera, and how it was doing.
    camera_was: Option<Cam>,
    filmed: Option<Filming>,
    /// What the last thing worth a line in the bar was about, when it was
    /// about something this device sends.
    talks_of: Option<Told>,
    /// The keyboard and the mouse are this device's again: the PC hears
    /// nothing of them until the person gives them back.
    released: bool,
    /// Every key was the stream's in the last frame, the system's
    /// shortcuts included where the system lets go of them.
    keyboard_kept: bool,
    /// A key pressed reached the window meanwhile all the same.
    slipped: bool,
    /// Pictures the window was given to show so far.
    shown: u64,
    /// How many pictures had arrived when that last changed, and when.
    arrived: Option<(u64, f64)>,
    /// The statistics over the picture, while they show.
    statistics: Option<Statistics>,
    /// The window is closing: the stream is left without closing the app
    /// on the PC, whatever the settings say.
    closing: bool,
    /// Android's back gesture or button, since the last frame: it is
    /// Leto's, never the PC's.
    went_back: bool,
    /// The screens under the stream changed, and the stream is to fit what
    /// it is on now, once that settles.
    settling: Option<Settling>,
    /// The stream left the external screens it went across, so it fits one:
    /// back across them, it is to fit them again.
    off_screens: bool,
    /// Files and folders dropped on the stream since the last frame, for
    /// the backend to send.
    dropped: Vec<PathBuf>,
    /// The person asked to stop the files on their way.
    files_stopped: bool,
    /// App time the files sent last ended at, for their news to go away.
    sent_at: Option<f64>,
    /// Where the card of the files sent was in the last frame: what
    /// happens on it is for it, as on the bar.
    files_card: Option<Rect>,
    /// App time the stream screen first showed at: when the person asked
    /// for the stream.
    waiting_since: Option<f64>,
    /// The first picture has been drawn, and the log told when.
    first_drawn: bool,
}

/// A stream whose screens changed, until it is known which one it is on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Settling {
    /// It goes across the external screens again.
    across: bool,
    /// The screen it was last seen on, and the app time it was first there.
    seen: Option<(ScreenMode, f64)>,
}

impl Settling {
    /// Whether the stream has been on `screen` for long enough, now that it
    /// is seen there.
    fn settled(&mut self, screen: ScreenMode, now: f64) -> bool {
        match self.seen {
            Some((seen, since)) if seen == screen => now - since >= SCREEN_SETTLES,
            _ => {
                self.seen = Some((screen, now));
                false
            }
        }
    }
}

/// What the statistics show, and what they were worked out from.
struct Statistics {
    /// App time they were last worked out at, what the backend had counted
    /// then and what the window had shown.
    since: f64,
    counts: Counts,
    shown: u64,
    rates: Option<Rates>,
}

/// Where the keyboard and the mouse of this device go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hands {
    /// To the PC, the mouse moving its pointer.
    Pointer,
    /// To the PC, the mouse turning the view of a game.
    GameMouse,
    /// Nowhere: they are this device's.
    Released,
}

/// What of this device the bar has something new to say about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Microphone,
    Camera,
    /// Whose pointer shows on the pictures.
    Pointer,
    /// Back was asked once: once more leaves.
    Back,
    /// What travels encrypted.
    Encrypted,
    /// The screens the stream is on, and what there is to say of them.
    Screens(News),
}

impl Player {
    /// Shows `picture` from now on, on `card` when the window has one that
    /// works.
    pub fn picture(&mut self, ctx: &egui::Context, picture: Picture, card: Option<&OnCard>) {
        match picture {
            #[cfg(not(target_arch = "wasm32"))]
            Picture::Planes(planes) => {
                let size = [planes.width, planes.height];
                if let Some(card) = card.filter(|card| card.works()) {
                    card.show(planes);
                    self.surface = Some(Surface::Card(card.clone(), size));
                } else if planes.kept.is_some() {
                    // It stayed on a card that no longer draws: there are
                    // no pixels of it, and the next one comes in planes.
                    return;
                } else {
                    self.pixels(ctx, pixels(&planes));
                }
                self.shown += 1;
            }
            Picture::Behind(size) => self.surface = Some(Surface::Behind(size)),
        }
        // A browser has no card, and draws nothing: the page shows the
        // pictures.
        let _ = (ctx, card);
    }

    /// Shows `pixels` from now on, drawn by the window.
    #[cfg(not(target_arch = "wasm32"))]
    fn pixels(&mut self, ctx: &egui::Context, pixels: egui::ColorImage) {
        if let Some(Surface::Texture(texture)) = &mut self.surface {
            texture.set(pixels, egui::TextureOptions::LINEAR);
        } else {
            let texture = ctx.load_texture("stream", pixels, egui::TextureOptions::LINEAR);
            self.surface = Some(Surface::Texture(texture));
        }
    }

    /// Where the keyboard and the mouse go.
    fn hands(&self) -> Hands {
        match (self.released, self.game_mouse) {
            (true, _) => Hands::Released,
            (false, true) => Hands::GameMouse,
            (false, false) => Hands::Pointer,
        }
    }

    /// Where the backend should show its pictures, when it is the one
    /// showing them: the hole the window leaves, in points.
    pub fn hole(&self) -> Option<Rect> {
        self.hole
    }

    /// The size of the pictures and of what they were last drawn on, both
    /// in pixels.
    pub const fn drawn(&self) -> Option<([usize; 2], [u32; 2])> {
        self.drawn
    }

    /// What the window shows over the pictures, in points: a backend that
    /// puts its pictures over the window leaves these places to it.
    // A browser shows its pictures behind the page, and needs none.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn over(&self) -> &[Over] {
        &self.over
    }

    /// Takes the keyboard away from the interface, for the PC: while a
    /// stream is connected, Tab, Enter, Escape and the rest mean something
    /// there, not here.
    pub fn take_keyboard(&mut self, raw: &mut egui::RawInput) {
        raw.events.retain(|event| match event {
            // Android's back leaves the stream, once asked twice: it is
            // the way out for whoever has no keyboard.
            Event::Key { key: Key::BrowserBack, pressed, .. } if SYSTEM_BACK => {
                self.went_back |= *pressed;
                false
            }
            Event::Key { key, physical_key, pressed, repeat, .. } => {
                self.slipped |= self.keyboard_kept && *pressed && !*repeat;
                self.strokes.push(KeyStroke::Window {
                    printed: *key,
                    place: *physical_key,
                    down: *pressed,
                });
                false
            }
            Event::Text(_)
            | Event::Ime(_)
            | Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::PasteImage(_) => false,
            _ => true,
        });
    }

    /// The stream is over: forgets it and gives the window and the pointer
    /// back.
    pub fn clear(&mut self, ctx: &egui::Context) {
        if self.filled_screen {
            window::give_screen_back(ctx);
        }
        if self.pointer_kept {
            window::keep_pointer(ctx, false);
        }
        window::keep_keyboard(false);
        leto_system::touchpad::listen(false);
        leto_system::bars::hide(false);
        window::keep_awake(false);
        *self = Self::default();
    }

    /// What was dropped on the stream to send to the PC since the last
    /// frame, and whether the person asked to stop the files on their way.
    pub fn take_files(&mut self) -> (Vec<PathBuf>, bool) {
        (std::mem::take(&mut self.dropped), std::mem::take(&mut self.files_stopped))
    }

    /// The screen the stream is to fit from now on, once the screens under
    /// it changed and settled, and whether that is all the external ones.
    pub fn new_screen(&mut self, ctx: &egui::Context, now: f64) -> Option<(ScreenMode, bool)> {
        let settling = self.settling.as_mut()?;
        let across = settling.across;
        if let Some(screen) = window::screen(ctx, across)
            && settling.settled(screen, now)
        {
            self.settling = None;
            return Some((screen, across));
        }
        // Nothing else may draw meanwhile.
        ctx.request_repaint_after_secs(SCREEN_SETTLES as f32 / 5.0);
        None
    }

    /// Leaves the stream at the next frame, because the window is closing.
    pub fn leave_to_close(&mut self) {
        self.closing = true;
    }
}

/// Whether the PC of `view` leaves its pointer out of the pictures, as far
/// as Leto knows: it asked for that, and has not asked the pointer back.
/// What Leto asked outlives the stream, and Leto itself: see
/// [`Settings::pointers_left_out`].
fn pc_hides_pointer(settings: &Settings, view: &StreamView) -> bool {
    settings.pointers_left_out.contains(&view.host.id)
}

/// What the backend says of a stream besides its pictures: its sound, and
/// what of this device goes to the PC.
#[derive(Clone, Copy)]
pub struct Status<'a> {
    /// Why the stream has no sound, when it has none.
    pub sound_problem: Option<&'a str>,
    /// Why it has no pictures, when it has none.
    pub picture_problem: Option<&'a str>,
    /// How loud the microphone is, from 0 to 1, while it captures. `None`
    /// with the switch on means it is still opening: a browser asks the
    /// person first.
    pub voice: Option<f32>,
    /// How the camera is doing, while it captures.
    pub film: Option<Filming>,
    /// What happened to the pictures so far, where the backend counts it.
    pub counts: Option<Counts>,
    /// How long a message takes to reach the PC and come back, once
    /// measured.
    pub round_trip: Option<Duration>,
}

/// Draws the stream and returns what the person did since the last frame,
/// to send to the PC in this order.
pub fn show(
    ui: &mut Ui,
    state: &mut State,
    view: &StreamView,
    player: &mut Player,
    settings: &mut Settings,
    status: Status<'_>,
) -> Vec<Input> {
    let window = ui.max_rect();
    let (now, focused) = ui.input(|input| (input.time, input.focused));
    let screens_changed = window::follow_screens(ui.ctx());
    // One whose screens just changed fills one of them from the next frame.
    let fills_screen = screens_changed || window::fills_screen(ui.ctx());
    let closing = std::mem::take(&mut player.closing);
    let back = std::mem::take(&mut player.went_back);
    let mut asked = Asked { leave: closing, back, ..Asked::default() };
    player.controls.choose(settings.swap_mouse_buttons, settings.reverse_scroll);
    player.controls.pace(settings.game_mouse_speed);
    // Once connected, every key is the PC's, the system's shortcuts too
    // where the system lets go of them and the person did not choose
    // otherwise, while the window is in front and until the person takes
    // them back.
    let keep = view.connected
        && !player.released
        && focused
        && settings.capture_shortcuts.takes(fills_screen);
    if std::mem::take(&mut player.slipped) && keep {
        window::slipped();
    }
    window::keep_keyboard(keep);
    player.keyboard_kept = keep;
    // A phone's bars, and its desktop's, leave the screen to the PC.
    leto_system::bars::hide(view.connected);
    // Someone who only watches, or plays with a gamepad, gives this device
    // no sign of being there: its power plan is not to put it or its screen
    // to sleep while a stream is shown, nor while it comes back after a cut.
    window::keep_awake(true);
    player.strokes.extend(window::keys().into_iter().map(KeyStroke::System));

    player.hole = None;
    player.over.clear();
    let picture = player.surface.as_ref().map(|surface| {
        let size = surface.size();
        let place = fit(vec2(size[0] as f32, size[1] as f32), window);
        match surface {
            Surface::Card(card, _) => {
                ui.painter().rect_filled(window, 0, Color32::BLACK);
                ui.painter().add(card.paint(place));
            }
            Surface::Texture(texture) => {
                ui.painter().rect_filled(window, 0, Color32::BLACK);
                egui::Image::new((texture.id(), place.size())).paint_at(ui, place);
            }
            Surface::Behind(_) => {
                // Black around the pictures, and nothing over them. Where
                // a pane shows them over the window, what the window shows
                // through its holes stands on black too.
                if cfg!(target_arch = "wasm32") {
                    for side in around(place, window) {
                        ui.painter().rect_filled(side, 0, Color32::BLACK);
                    }
                } else {
                    ui.painter().rect_filled(window, 0, Color32::BLACK);
                }
                player.hole = Some(place);
            }
        }
        (place, size)
    });
    let pixels_per_point = ui.ctx().pixels_per_point();
    player.drawn = picture.map(|(place, size)| (size, on_screen(place, pixels_per_point)));
    let since = *player.waiting_since.get_or_insert(now);
    if picture.is_none() {
        ui.painter().rect_filled(window, 0, Color32::BLACK);
        asked.leave |= waiting(ui, window, view, status.picture_problem, now - since);
    } else if !std::mem::replace(&mut player.first_drawn, true) {
        log::info!(
            "the first picture was on screen {} ms after the stream was asked for",
            ((now - since) * 1000.0).round()
        );
    }

    if view.connected {
        if player.bar_until.is_none() {
            // Just connected.
            let fills = settings.full_screen || window::goes_across(settings.across());
            asked.fill = FILLS_ON_CONNECT && fills && !fills_screen;
            if settings.statistics && player.statistics.is_none() {
                player.statistics = Some(Statistics::new(status.counts, player.shown, now));
            }
        }
        let bar_until = *player.bar_until.get_or_insert(now + BAR_STAYS);
        let mut refused = false;

        for stroke in player.strokes.drain(..) {
            let (shortcut, down) = match stroke {
                KeyStroke::Window { printed, place, down } => {
                    (player.controls.key(printed, place, down), down)
                }
                KeyStroke::System(stroke) => (
                    player.controls.stroke(Some(stroke.key), stroke.letter, stroke.down),
                    stroke.down,
                ),
            };
            refused |= down && !view.input.keyboard && !player.released;
            match shortcut {
                Some(Shortcut::Leave) => asked.leave = true,
                Some(Shortcut::FullScreen) => asked.fill = true,
                Some(Shortcut::GameMouse) => asked.game_mouse = true,
                Some(Shortcut::Microphone) => asked.microphone = true,
                Some(Shortcut::Camera) => asked.camera = true,
                Some(Shortcut::Statistics) => asked.statistics = true,
                Some(Shortcut::Release) => asked.release = true,
                Some(Shortcut::Pointer) => asked.pointer = true,
                None => {}
            }
        }
        if let Some((place, _)) = picture {
            let clicked = mouse(ui, player, place);
            if player.released {
                // A click on the picture gives the keyboard and the mouse
                // back to the PC, as in Moonlight. The PC hears nothing of
                // the click itself.
                asked.release |= clicked;
            } else {
                refused |= clicked && !view.input.mouse;
            }
        }
        // Pinching and the gestures of three and four fingers on this
        // device's touchpad, which its window never hears of, while the
        // stream has the keyboard and the mouse.
        let touchpad = settings.touchpad_gestures && focused && !player.released;
        leto_system::touchpad::listen(touchpad);
        for gesture in leto_system::touchpad::take() {
            if touchpad {
                player.controls.gesture(gesture);
            }
        }
        if !focused && player.controls.holds_anything() {
            // Another window has the keyboard: nothing may stay held down
            // on the PC.
            player.controls.release_all();
        }
        if refused {
            player.bar_until = Some(bar_until.max(now + BAR_RETURNS));
        }
        let capturing = status.voice.is_some();
        if player.microphone_was.as_ref() != Some(&view.microphone) || player.captured != capturing
        {
            // The bar says what the microphone just did. That a PC takes
            // one is not news: its switch is there to see.
            let was_on = player.microphone_was == Some(Mic::On);
            if was_on || matches!(view.microphone, Mic::On | Mic::Failed(_)) {
                player.talks_of = Some(Told::Microphone);
                player.bar_until = Some(bar_until.max(now + BAR_RETURNS));
            }
            player.microphone_was = Some(view.microphone.clone());
            player.captured = capturing;
        }
        if player.camera_was.as_ref() != Some(&view.camera) || player.filmed != status.film {
            // And what the camera just did.
            let was_on = player.camera_was == Some(Cam::On);
            if was_on || matches!(view.camera, Cam::On | Cam::Failed(_)) {
                player.talks_of = Some(Told::Camera);
                player.bar_until =
                    Some(player.bar_until.unwrap_or(bar_until).max(now + BAR_RETURNS));
            }
            player.camera_was = Some(view.camera.clone());
            player.filmed = status.film;
        }
        if view.microphone == Mic::On {
            // The meter moves, and a microphone that stops is noticed, even
            // while the picture stands still. Once a second is enough for a
            // window that is only glanced at.
            ui.ctx().request_repaint_after_secs(if focused { 0.05 } else { 1.0 });
        }
    } else {
        // Nothing to play with yet: the keys are still Leto's.
        player.strokes.clear();
        let f11 = ui.input(|input| input.key_pressed(Key::F11));
        asked.fill |= f11 && F11_FILLS;
        // The way out of the full screen first, then out of the stream.
        if widgets::back_asked(ui) || std::mem::take(&mut asked.back) {
            if fills_screen { asked.fill = true } else { asked.leave = true }
        }
    }

    // Whose pointer shows, where there is a choice: this device has one,
    // and the PC can leave its own out of the pictures and hears both
    // keyboard and mouse.
    let choice = view.connected
        && HAS_POINTER
        && hides_its_pointer(view.host.kind)
        && view.input.keyboard
        && view.input.mouse;
    let pointers = Pointers {
        whose: choice.then_some(settings.local_pointer),
        pc_hides: pc_hides_pointer(settings, view),
    };
    overlay(ui, window, view, player, status, pointers, &mut asked);
    player.over.extend(player.bar.map(Over::card));
    if view.connected {
        files(ui, window, view, player, now, &mut asked);
    }
    if view.connected {
        let arrived = status.counts.map_or(player.shown, |counts| counts.received);
        if seems_lost(view, picture.is_some(), arrived, now, &mut player.arrived) {
            // Before the first picture, the middle of the window says that
            // the stream is asked for again.
            if picture.is_some() {
                let sign = connection_lost(ui.ctx(), window, player.bar);
                player.over.push(Over::card(sign));
            }
        } else if picture.is_some()
            && let Some((_, since)) = player.arrived
        {
            // The sign comes even while no picture does, with one more
            // drawing: without the keyboard, the window draws once a second.
            ui.ctx().request_repaint_after_secs((since + LOST_AFTER - now).max(0.0) as f32);
        }
    }
    if view.connected
        && let Some(statistics) = &mut player.statistics
    {
        statistics.update(status.counts, player.shown, now);
        let panel = statistics_panel(ui.ctx(), statistics, status, view, player.drawn);
        player.over.push(Over::card(panel));
        // The numbers change even while the picture stands still.
        ui.ctx().request_repaint_after_secs(STATISTICS_EVERY as f32 / 2.0);
    }

    if asked.microphone {
        state.switch_microphone();
    }
    if asked.forget_files {
        player.sent_at = None;
        state.forget_sent_files();
    }
    player.files_stopped |= asked.stop_files;
    if asked.camera {
        state.switch_camera();
    }
    if asked.game_mouse {
        player.game_mouse = !player.game_mouse;
        // The bar says what just changed, and how to change it back.
        player.bar_until = Some(now + BAR_RETURNS);
        player.talks_of = None;
    }
    if asked.release {
        player.released = !player.released;
        // Whatever the PC held, it lets go of.
        player.controls.mute(player.released);
        player.bar_until = Some(now + BAR_RETURNS);
        player.talks_of = None;
    }
    if asked.pointer && choice {
        // Kept, like the switch of the settings: the next stream starts
        // with the pointer this one ended with.
        settings.local_pointer = !settings.local_pointer;
        player.bar_until = Some(now + BAR_RETURNS);
        player.talks_of = Some(Told::Pointer);
    }
    if asked.encrypted {
        player.bar_until = Some(now + BAR_RETURNS);
        player.talks_of = Some(Told::Encrypted);
    }
    if asked.back {
        // Asked once more while the bar still says so, back leaves.
        let said = player.talks_of == Some(Told::Back)
            && player.bar_until.is_some_and(|until| now < until);
        if said {
            asked.leave = true;
        } else {
            player.bar_until = Some(now + BACK_WAITS);
            player.talks_of = Some(Told::Back);
        }
    }
    if asked.statistics {
        player.statistics = match player.statistics {
            Some(_) => None,
            None => Some(Statistics::new(status.counts, player.shown, now)),
        };
    }
    if player.pointer_kept && window::pointer_lost() {
        // A browser gives the pointer back when Escape is pressed, whoever
        // asked for it: the game mouse is over.
        player.pointer_kept = false;
        player.game_mouse = false;
        player.bar_until = Some(now + BAR_RETURNS);
        player.talks_of = None;
    }
    let keep = player.game_mouse && view.connected && focused && !asked.leave && !player.released;
    if keep != player.pointer_kept {
        player.pointer_kept = keep;
        window::keep_pointer(ui.ctx(), keep);
    }
    if asked.fill {
        player.filled_screen = !fills_screen;
        if fills_screen {
            window::give_screen_back(ui.ctx());
        } else {
            window::fill_screen(ui.ctx(), settings.across());
            if player.off_screens && window::goes_across(settings.across()) {
                player.off_screens = false;
                player.settling = Some(Settling { across: true, seen: None });
            }
            // Someone who asked for all their screens and gets one is told
            // why, unless there are not several.
            if settings.across()
                && let Err(why @ (Unspannable::Sizes | Unspannable::Places)) =
                    window::external_screens()
            {
                tell_of_screens(player, News::OneScreen(why), now);
            }
        }
    }
    if screens_changed {
        player.off_screens = true;
        player.settling = Some(Settling { across: false, seen: None });
        tell_of_screens(player, News::ScreensChanged, now);
    }
    // This device's pointer shows on the picture instead of the PC's, where
    // the PC can leave its own out and hears both keyboard and mouse. The
    // PC draws its own again for the game mouse, which has no pointer here,
    // and before the stream is left.
    let hide = settings.local_pointer
        && HAS_POINTER
        && hides_its_pointer(view.host.kind)
        && view.input.keyboard
        && view.input.mouse
        && !player.game_mouse
        && !asked.leave;
    if view.connected && hide != pc_hides_pointer(settings, view) {
        player.controls.switch_pc_pointer();
        if hide {
            settings.pointers_left_out.push(view.host.id.clone());
        } else {
            settings.pointers_left_out.retain(|host| *host != view.host.id);
        }
    }
    if asked.keyboard {
        player.typing = !player.typing;
    }
    player.typing &= !asked.leave;
    if player.typing {
        // The system shows its keyboard while egui says text is being
        // typed. What is typed goes to the PC, as any key.
        let cursor = Rect::from_center_size(window.center(), vec2(1.0, 20.0));
        ui.ctx().output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: window,
                cursor_rect: cursor,
                should_interrupt_composition: false,
            });
        });
    }
    if asked.leave {
        player.controls.release_all();
        state.leave_stream(settings.quit_on_leave && !closing);
    }
    player.controls.take()
}

/// Has the bar say `news` of the screens the stream is on, for a while.
fn tell_of_screens(player: &mut Player, news: News, now: f64) {
    player.talks_of = Some(Told::Screens(news));
    let until = player.bar_until.unwrap_or(now);
    player.bar_until = Some(until.max(now + SCREENS_SAID));
}

/// What the person asked of Leto itself in this frame.
#[derive(Default)]
struct Asked {
    leave: bool,
    /// Fill the screen, or stop filling it.
    fill: bool,
    /// Switch between the pointer and the game mouse.
    game_mouse: bool,
    /// Turn the microphone on, or off again.
    microphone: bool,
    /// Turn the camera on, or off again.
    camera: bool,
    /// Show the statistics, or stop showing them.
    statistics: bool,
    /// Give the keyboard and the mouse back to this device, or to the PC.
    release: bool,
    /// Show the other pointer: this device's, or the PC's own.
    pointer: bool,
    /// Go back: the bar says that once more leaves, and once more does.
    back: bool,
    /// Show the keyboard on the screen, or hide it.
    keyboard: bool,
    /// Say what travels encrypted.
    encrypted: bool,
    /// Put away the news of files that arrived on the PC, or did not.
    forget_files: bool,
    /// Stop the files on their way to the PC.
    stop_files: bool,
}

/// Passes what the mouse did on to the controls. Returns whether a button
/// was pressed on the picture.
fn mouse(ui: &Ui, player: &mut Player, place: Rect) -> bool {
    let game_mouse = player.game_mouse;
    // What happens on the bar is for the bar.
    let bar = player.bar.filter(|_| !game_mouse).map(|bar| bar.expand(BAR_MARGIN));
    let card = player.files_card.filter(|_| !game_mouse);
    let on_bar = |pointer: Pos2| {
        bar.is_some_and(|bar| bar.contains(pointer))
            || card.is_some_and(|card| card.contains(pointer))
    };
    let controls = &mut player.controls;
    let touches = &mut player.touches;
    let mut clicked = false;

    if ui.ctx().current_pass_index() > 0 {
        // egui is drawing this frame a second time, with the same events:
        // the PC has heard of them already.
        return false;
    }

    ui.input(|input| {
        let mut pointer = input.pointer.latest_pos();
        let scale = input.pixels_per_point;
        for event in &input.events {
            // A second finger: egui's pointer, made of the first, is not
            // the mouse's until both lift.
            let fingers = touches.hold_the_pointer();
            match event {
                Event::Touch { id, phase, pos, .. } if !game_mouse && !on_bar(*pos) => {
                    match touches.touch(id.0, *phase, *pos, input.time) {
                        Some(Gesture::LetGo) => controls.button(PointerButton::Primary, false),
                        Some(Gesture::Scroll(by)) => controls.wheel(MouseWheelUnit::Point, by),
                        Some(Gesture::RightClick(at)) => {
                            controls.pointer_at(at, place, scale);
                            controls.button(PointerButton::Secondary, true);
                            controls.button(PointerButton::Secondary, false);
                            clicked = true;
                        }
                        None => {}
                    }
                }
                Event::PointerMoved(_) | Event::PointerButton { .. } if fingers => {}
                Event::PointerMoved(at) => {
                    pointer = Some(*at);
                    if !game_mouse && !on_bar(*at) {
                        controls.pointer_at(*at, place, scale);
                    }
                }
                Event::MouseMoved(delta) if game_mouse => controls.moved(*delta),
                Event::PointerButton { pos, button, pressed: true, .. } => {
                    if on_bar(*pos) {
                        continue;
                    }
                    if !game_mouse {
                        // The click lands where the pointer is, even if the
                        // PC has not heard of it moving there.
                        controls.pointer_at(*pos, place, scale);
                    }
                    controls.button(*button, true);
                    clicked = true;
                }
                Event::PointerButton { button, pressed: false, .. } => {
                    controls.button(*button, false);
                }
                // Two fingers pinching on the touchpad: what Windows makes
                // of them for the window is no scrolling, and the PC is
                // told of the pinch itself.
                Event::MouseWheel { .. } if leto_system::touchpad::pinching() => {}
                Event::MouseWheel { unit, delta, .. } if !pointer.is_some_and(on_bar) => {
                    controls.wheel(*unit, *delta);
                }
                _ => {}
            }
        }
    });
    clicked
}

/// Whether this device can send the files dropped on its window: only a
/// desktop has files to drop with their place, which a browser keeps to
/// itself.
const DROPS_FILES: bool = !cfg!(any(target_arch = "wasm32", target_os = "android"));

/// How long the news that files arrived stays, unless put away sooner.
const SENT_STAYS: f64 = 8.0;

/// Files dragged over the stream, dropped on it, and on their way to the
/// PC.
fn files(
    ui: &Ui,
    window: Rect,
    view: &StreamView,
    player: &mut Player,
    now: f64,
    asked: &mut Asked,
) {
    let (hovering, dropped) = ui.input(|input| {
        let dropped: Vec<PathBuf> =
            input.raw.dropped_files.iter().map(|file| file.path().to_path_buf()).collect();
        (!input.raw.hovered_files.is_empty(), dropped)
    });
    if hovering {
        let sign = drop_sign(ui.ctx(), window, view);
        player.over.push(Over::card(sign));
    }
    if DROPS_FILES && view.files && !dropped.is_empty() {
        player.dropped.extend(dropped);
    }
    player.files_card = None;
    let Some(sending) = &view.sending else {
        player.sent_at = None;
        return;
    };
    if sending.end.is_some() {
        let at = *player.sent_at.get_or_insert(now);
        let arrived = matches!(sending.end, Some(SendEnd::Arrived { .. } | SendEnd::Stopped));
        if arrived && now - at >= SENT_STAYS {
            asked.forget_files = true;
            return;
        }
        if arrived {
            ui.ctx().request_repaint_after_secs((at + SENT_STAYS - now).max(0.0) as f32);
        }
    } else {
        player.sent_at = None;
    }
    let card = sending_card(ui.ctx(), window, view, sending, asked);
    player.files_card = Some(card);
    player.over.push(Over::card(card));
}

/// Over the whole stream while files are dragged over it: what dropping
/// them does, or why it does nothing. Returns where it is.
fn drop_sign(ctx: &egui::Context, window: Rect, view: &StreamView) -> Rect {
    let host = &view.host.name;
    let (text, color) = if !DROPS_FILES {
        ("Files cannot be sent to the PC from here yet.".to_owned(), theme::problem())
    } else if view.files {
        (format!("Drop to put on the desktop of {host}"), theme::sun())
    } else {
        (
            format!(
                "{host} takes no files. On that PC, open Leto, go to This PC and turn on \
                 \"Stream this PC with Leto itself\"."
            ),
            theme::problem(),
        )
    };
    let painter =
        ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::unique("stream-drop")));
    let inside = window.shrink(24.0);
    painter.rect_filled(window, 0, Color32::from_black_alpha(150));
    painter.rect_stroke(
        inside,
        theme::CARD_RADIUS,
        Stroke::new(2.0, color),
        egui::StrokeKind::Inside,
    );
    let galley =
        painter.layout(text, FontId::proportional(20.0), color, (inside.width() - 48.0).max(120.0));
    let at = inside.center() - galley.size() / 2.0;
    painter.galley(at, galley, color);
    window
}

/// The files on their way to the PC, or the news that they arrived or did
/// not, at the bottom of the stream. Returns where it is.
fn sending_card(
    ctx: &egui::Context,
    window: Rect,
    view: &StreamView,
    sending: &Sending,
    asked: &mut Asked,
) -> Rect {
    let width = (window.width() - 32.0).clamp(160.0, 420.0);
    egui::Area::new(Id::unique("stream-files"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0))
        .show(ctx, |ui| {
            let stroke = match &sending.end {
                Some(SendEnd::Failed(_)) => theme::problem(),
                _ => theme::sun(),
            };
            egui::Frame::new()
                .fill(Color32::from_black_alpha(225))
                .stroke(Stroke::new(1.0, stroke))
                .corner_radius(theme::CARD_RADIUS)
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(width);
                    let (line, problem) = sending_words(sending, &view.host.name);
                    let color = if problem { theme::problem() } else { Color32::WHITE };
                    let text = RichText::new(line).size(theme::SMALL).color(color);
                    ui.add(egui::Label::new(text).wrap().selectable(false));
                    ui.add_space(8.0);
                    let row = vec2(ui.available_width(), ui.spacing().interact_size.y + 8.0);
                    let layout = Layout::right_to_left(Align::Center);
                    ui.allocate_ui_with_layout(row, layout, |ui| {
                        let (word, stop) = match sending.end {
                            None => ("Stop", true),
                            Some(_) => ("Close", false),
                        };
                        if widgets::quiet_button(ui, word).clicked() {
                            if stop {
                                asked.stop_files = true;
                            } else {
                                asked.forget_files = true;
                            }
                        }
                        if sending.end.is_none() {
                            ui.add_space(10.0);
                            let done = if sending.bytes == 0 {
                                0.0
                            } else {
                                sending.bytes_done as f32 / sending.bytes as f32
                            };
                            ui.add(
                                egui::ProgressBar::new(done)
                                    .desired_width(ui.available_width())
                                    .desired_height(6.0)
                                    .fill(theme::sun())
                                    .corner_radius(3.0),
                            );
                        }
                    });
                });
        })
        .response
        .rect
}

/// What the card of files sent says, and whether it is a problem.
fn sending_words(sending: &Sending, host: &str) -> (String, bool) {
    match &sending.end {
        None if sending.files == 0 => ("Looking at what was dropped…".to_owned(), false),
        None => {
            let file = sending.current.rsplit('/').next().unwrap_or_default();
            let count = if sending.files > 1 {
                format!(" ({} of {})", (sending.files_done + 1).min(sending.files), sending.files)
            } else {
                String::new()
            };
            let size = format!(
                "{} of {}",
                bytes_in_words(sending.bytes_done),
                bytes_in_words(sending.bytes)
            );
            (format!("Sending {file}{count} to {host}: {size}"), false)
        }
        Some(SendEnd::Arrived { shown }) => {
            let named = match shown.as_slice() {
                [one] => format!("{one} is"),
                [first, second] => format!("{first} and {second} are"),
                [first, ..] => format!("{first} and others are"),
                [] => "The files are".to_owned(),
            };
            (format!("{named} on the desktop of {host}."), false)
        }
        Some(SendEnd::Stopped) => ("The files were stopped. What arrived stays.".to_owned(), false),
        Some(SendEnd::Failed(why)) => (why.clone(), true),
    }
}

/// A number of bytes as people say it: in kB, MB or GB, as Windows counts
/// them.
fn bytes_in_words(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "kB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} bytes"),
        _ if size < 10.0 => format!("{size:.1} {}", UNITS[unit]),
        _ => format!("{size:.0} {}", UNITS[unit]),
    }
}

/// The two pointers a stream can show.
#[derive(Clone, Copy)]
struct Pointers {
    /// Whether the pointer on the pictures is this device's, where there
    /// is a choice.
    whose: Option<bool>,
    /// The PC leaves its own out of the pictures, as far as Leto knows.
    pc_hides: bool,
}

/// Everything drawn over the picture: the bar, the grip that opens it, and
/// the pointer of this device, or its absence.
fn overlay(
    ui: &Ui,
    window: Rect,
    view: &StreamView,
    player: &mut Player,
    status: Status<'_>,
    pointers: Pointers,
    asked: &mut Asked,
) {
    let Pointers { whose, pc_hides } = pointers;
    let has_picture = player.surface.is_some();
    let (now, idle, pointer) = ui.input(|input| {
        (input.time, input.pointer.time_since_last_movement(), input.pointer.hover_pos())
    });
    // With the game mouse the pointer is hidden and going nowhere: it opens
    // nothing.
    let game_mouse = player.hands() == Hands::GameMouse;
    let pointing = pointer.filter(|_| !game_mouse);
    let grip_zone =
        Rect::from_center_size(window.center_top() + vec2(0.0, GRIP_ZONE.y / 2.0), GRIP_ZONE);
    let on_bar = pointing.is_some_and(|pointer| {
        grip_zone.contains(pointer)
            || player.bar.is_some_and(|bar| bar.expand(BAR_MARGIN).contains(pointer))
    });
    let timed = player.bar_until.is_some_and(|until| now < until);
    if !timed {
        // What the bar said about the microphone or the camera has been
        // said.
        player.talks_of = None;
    }
    let wanted = !has_picture || timed || on_bar;
    let opacity = ui.ctx().animate_bool_with_time(Id::unique("stream-bar"), wanted, 0.2);

    if opacity > 0.0 {
        let content = Bar {
            view,
            picture: player.surface.as_ref().map(Surface::size),
            sound_problem: status.sound_problem,
            game_mouse: player.game_mouse && !player.released,
            voice: status.voice.map(meter),
            film: status.film,
            local_pointer: whose,
            windowed: frame::OWN && !window::fills_screen(ui.ctx()),
            last: player.bar,
            note: bar_note(
                view,
                player.hands(),
                timed,
                player.talks_of.and_then(|told| match told {
                    Told::Microphone => Some(News::Microphone(status.voice.is_some())),
                    Told::Camera => Some(News::Camera(status.film)),
                    Told::Pointer => whose.map(News::Pointer),
                    Told::Back => Some(News::Back),
                    Told::Encrypted => Some(News::Encrypted),
                    Told::Screens(news) => Some(news),
                }),
            ),
            opacity,
        };
        player.bar = Some(bar(ui.ctx(), window, &content, asked));
        if timed {
            // Come back to put the bar away even if no picture arrives.
            ui.ctx().request_repaint_after_secs(0.25);
        }
    } else {
        player.bar = None;
    }

    // The PC hears this device, or sees it: that shows for as long as it
    // does, whether the bar is there to say so or not.
    let mut signs = 0;
    if let (Mic::On, Some(level)) = (&view.microphone, status.voice)
        && opacity < 1.0
    {
        let level = meter(level);
        let sign = live(ui, window, signs, 1.0 - opacity, |painter, rect, color| {
            icons::microphone(painter, rect, color, level);
        });
        player.over.push(Over::round(sign));
        signs += 1;
    }
    if let (Cam::On, Some(Filming::Sending(_))) = (&view.camera, status.film)
        && opacity < 1.0
    {
        let sign = live(ui, window, signs, 1.0 - opacity, icons::camera);
        player.over.push(Over::round(sign));
    }
    if !view.connected || !has_picture {
        return;
    }
    let pc_draws_pointer = !pc_hides;
    if game_mouse || (pointer.is_some() && !on_bar && !player.released && pc_draws_pointer) {
        // The PC draws its own pointer in the picture, or the game mouse
        // has none.
        ui.ctx().set_cursor_icon(CursorIcon::None);
    }
    if pointing.is_some() && opacity == 0.0 && idle < GRIP_STAYS {
        let grip = grip(ui, window);
        player.over.push(Over { rect: grip, radius: GRIP_RADIUS });
        ui.ctx().request_repaint_after_secs(0.25);
    }
}

impl Statistics {
    fn new(counts: Option<Counts>, shown: u64, now: f64) -> Self {
        Self { since: now, counts: counts.unwrap_or_default(), shown, rates: None }
    }

    /// Works the rates out again, once a second.
    fn update(&mut self, counts: Option<Counts>, shown: u64, now: f64) {
        let Some(counts) = counts else { return };
        if now - self.since < STATISTICS_EVERY {
            return;
        }
        let shown_since = shown.saturating_sub(self.shown);
        self.rates = Rates::between(&self.counts, &counts, shown_since, now - self.since);
        (self.since, self.counts, self.shown) = (now, counts, shown);
    }
}

/// What decodes the pictures, for the statistics.
/// Who decodes the pictures, when the backend does not say.
const DECODER: &str = if cfg!(target_arch = "wasm32") { "The browser's" } else { "Not yet known" };

/// The statistics over the picture, in a corner, as in Moonlight. Returns
/// where they are.
fn statistics_panel(
    ctx: &egui::Context,
    statistics: &Statistics,
    status: Status<'_>,
    view: &StreamView,
    drawn: Option<([usize; 2], [u32; 2])>,
) -> Rect {
    let mut lines = statistics_lines(statistics, status.counts, status.round_trip);
    if let Some(drawn) = drawn {
        // Right under the size the PC sends.
        let at = usize::from(lines.first().is_some_and(|(name, _)| *name == "Video"));
        lines.insert(at, ("On screen", drawn_line(drawn)));
    }
    if let Some(rate) = view.rate {
        lines.push(("Bitrate", rate_line(rate)));
    }
    if let Some(encrypted) = view.encrypted {
        lines.push(("Encrypted", encrypted_line(encrypted)));
    }
    egui::Area::new(Id::unique("stream-statistics"))
        .order(Order::Foreground)
        .anchor(Align2::LEFT_TOP, vec2(10.0, 10.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_black_alpha(SEE_THROUGH))
                .stroke(Stroke::new(1.0, theme::line()))
                .corner_radius(theme::CARD_RADIUS)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    egui::Grid::new(Id::unique("stream-statistics-lines"))
                        .num_columns(2)
                        .spacing(vec2(14.0, 3.0))
                        .show(ui, |ui| {
                            for (name, value) in lines {
                                ui.label(widgets::dim(name).size(theme::SMALL));
                                ui.label(
                                    RichText::new(value).color(theme::text()).size(theme::SMALL),
                                );
                                ui.end_row();
                            }
                        });
                    ui.add_space(4.0);
                    let hide = format!("{} hides these.", Shortcut::Statistics.keys());
                    ui.label(widgets::dim(hide).size(theme::SMALL - 1.0));
                });
        })
        .response
        .rect
}

/// How the pictures are drawn, on one line of the statistics: one pixel of
/// the screen for each of theirs, or resized, which makes them less sharp
/// than the PC made them. A window smaller than the screen asked of the PC
/// resizes them.
fn drawn_line(([width, height], [across, down]): ([usize; 2], [u32; 2])) -> String {
    let (across_, down_) = (across as usize, down as usize);
    if (across_, down_) == (width, height) {
        return "Pixel for pixel".to_owned();
    }
    let how = if across_ <= width && down_ <= height {
        "made smaller"
    } else if across_ >= width && down_ >= height {
        "made larger"
    } else {
        "resized"
    };
    format!("{across} × {down} pixels, {how}: less sharp")
}

/// What travels encrypted, on one line of the statistics.
fn encrypted_line(encrypted: Encrypted) -> String {
    let word = |is| if is { "yes" } else { "no" };
    format!(
        "Picture {}, sound {}, input {}",
        word(encrypted.picture),
        word(encrypted.sound),
        word(encrypted.input)
    )
}

/// What a stream that follows its network was given, and over which link.
fn rate_line(rate: Rate) -> String {
    let megabits = |kbps: u32| format!("{:.1}", f64::from(kbps) / 1000.0);
    let over = match rate.link {
        LinkKind::Unknown => String::new(),
        kind => format!(", {}", kind.name()),
    };
    // Another PC than Leto's own cannot change it while it plays.
    let how = if rate.live { "" } else { ", set when the stream starts" };
    format!("{} of {} Mbit/s at most{over}{how}", megabits(rate.kbps), megabits(rate.most_kbps))
}

/// The lines of the statistics: a name, and what it is at.
fn statistics_lines(
    statistics: &Statistics,
    counts: Option<Counts>,
    round_trip: Option<Duration>,
) -> Vec<(&'static str, String)> {
    let Some(counts) = counts else {
        return vec![("Stream", "Leto does not count its pictures here.".to_owned())];
    };
    let mut lines = Vec::new();
    if let Some([width, height, fps]) = counts.sent {
        let codec = counts.codec.unwrap_or(Codec::H264).name();
        let colours = match counts.full_colour {
            Some(true) => ", 4:4:4",
            Some(false) => ", 4:2:0",
            None => "",
        };
        let hdr = if counts.hdr { ", HDR" } else { "" };
        let video = format!("{width} × {height}, {fps} per second, {codec}{colours}{hdr}");
        lines.push(("Video", video));
    }
    let decoder = match counts.on_graphics_card {
        Some(true) if counts.straight => "On the graphics card, which shows them itself",
        Some(true) if counts.kept_on_card => "On the graphics card, where the pictures stay",
        Some(true) => "On the graphics card",
        Some(false) => "In software, on the processor",
        None => DECODER,
    };
    lines.push(("Decoder", decoder.to_owned()));
    if let Some((layout, speakers)) = counts.sound {
        let fewer = if speakers < layout.channels() {
            format!(", mixed down to {speakers} here")
        } else {
            String::new()
        };
        lines.push(("Sound", format!("{}{fewer}", layout.name())));
    }
    let Some(rates) = statistics.rates else {
        lines.push(("Arrived", "Counting…".to_owned()));
        return lines;
    };
    let per_second = |rate: f64| format!("{rate:.1} per second");
    lines
        .push(("Arrived", format!("{}, {:.1} Mbit/s", per_second(rates.received), rates.megabits)));
    if let Some((share, lost)) = rates.lost {
        lines.push(("Lost on the way", format!("{lost} in all, {share:.1} % lately")));
    }
    lines.push((
        "Decoded",
        match rates.decoding_ms {
            Some(took) => format!("{}, {took:.1} ms each", per_second(rates.decoded)),
            None => per_second(rates.decoded),
        },
    ));
    if let Some(took) = rates.copying_ms {
        // A picture that stays on the card is made into pixels there.
        let name = if counts.kept_on_card { "Left on the card" } else { "Copied out" };
        lines.push((name, format!("{took:.1} ms of that for each picture shown")));
    }
    if rates.skipped > 0.0 {
        lines.push(("Skipped", format!("{}, to keep up", per_second(rates.skipped))));
    }
    lines.push(("Shown", per_second(rates.shown)));
    if let Some(took) = rates.host_ms {
        lines.push(("On the PC", format!("{took:.1} ms to capture and encode")));
    }
    if let Some(round_trip) = round_trip {
        let milliseconds = round_trip.as_secs_f64() * 1000.0;
        lines.push(("Network", format!("{milliseconds:.1} ms there and back")));
    }
    lines
}

/// A small handle at the top of the picture: where to rest the pointer to
/// get the bar.
fn grip(ui: &Ui, window: Rect) -> Rect {
    let rect = Rect::from_center_size(window.center_top() + vec2(0.0, 7.0), vec2(44.0, 5.0));
    let painter = ui.painter();
    painter.rect_filled(rect.expand(1.0), GRIP_RADIUS, Color32::from_black_alpha(120));
    painter.rect_filled(rect, 3, theme::text().gamma_multiply(0.55));
    rect.expand(1.0)
}

/// A small sign in a corner of the picture that the PC is listening, or
/// looking: the microphone, filled with what it hears, or the camera. Signs
/// stand side by side, `place` counting them from the corner.
fn live(
    ui: &Ui,
    window: Rect,
    place: usize,
    opacity: f32,
    icon: impl Fn(&egui::Painter, Rect, Color32),
) -> Rect {
    let center = window.right_top() + vec2(-28.0 - 40.0 * place as f32, 28.0);
    let rect = Rect::from_center_size(center, Vec2::splat(32.0));
    let painter =
        ui.ctx().layer_painter(egui::LayerId::new(Order::Foreground, Id::unique("stream-live")));
    let ground = Color32::from_black_alpha(170).gamma_multiply(opacity);
    painter.circle_filled(rect.center(), rect.width() / 2.0, ground);
    icon(&painter, rect.shrink(8.0), theme::sun().gamma_multiply(opacity));
    rect
}

/// How full the microphone's meter is for a level from 0 to 1. Ears hear in
/// ratios, so the meter does too: each halving of the level takes the same
/// slice off it.
pub(super) fn meter(level: f32) -> f32 {
    if level <= 0.0 {
        return 0.0;
    }
    let decibels = 20.0 * level.log10();
    ((decibels - METER_FLOOR) / -METER_FLOOR).clamp(0.0, 1.0)
}

/// What is shown until the first picture, or why none comes. `waited` is
/// how long the person has waited, in seconds. Returns true when the person
/// gives up waiting.
fn waiting(
    ui: &mut Ui,
    window: Rect,
    view: &StreamView,
    problem: Option<&str>,
    waited: f64,
) -> bool {
    let height = if problem.is_some() { 120.0 } else { 330.0 };
    let area = Rect::from_center_size(window.center(), vec2(window.width().min(420.0), height));
    let layout = Layout::top_down(Align::Center);
    ui.scope_builder(UiBuilder::new().max_rect(area).layout(layout), |ui| {
        if let Some(problem) = problem {
            let text = RichText::new(problem).color(theme::problem());
            ui.add(egui::Label::new(text).wrap().halign(Align::Center));
            ui.add_space(6.0);
            return widgets::quiet_button(ui, "Leave").clicked();
        }
        arrival::show(ui, view, waited)
    })
    .inner
}

/// Whether the stream seems to have lost its PC: no picture arrived for a
/// while after the first one. While the engine gets a lost stream back, the
/// sign also waits for that while: the engine gives a stream up sooner than
/// the person would, and often has it back before then. `arrived` counts
/// the pictures that arrived so far, and `changed` keeps what it was when it
/// last changed, and when.
fn seems_lost(
    view: &StreamView,
    has_picture: bool,
    arrived: u64,
    now: f64,
    changed: &mut Option<(u64, f64)>,
) -> bool {
    let since = match *changed {
        Some((count, at)) if count == arrived => at,
        _ => changed.insert((arrived, now)).1,
    };
    view.connected && has_picture && now - since >= LOST_AFTER
}

/// Says that the stream lost its PC and is getting it back, under the bar
/// when the bar shows. Returns where the sign is.
fn connection_lost(ctx: &egui::Context, window: Rect, bar: Option<Rect>) -> Rect {
    let top = bar.map_or(10.0, |bar| bar.bottom() - window.top() + 8.0);
    egui::Area::new(Id::unique("stream-lost"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, top))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_black_alpha(SEE_THROUGH))
                .stroke(Stroke::new(1.0, theme::problem()))
                .corner_radius(theme::CARD_RADIUS)
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (sign, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        icons::warning(ui.painter(), sign, theme::problem());
                        let text = RichText::new(LOST).color(theme::problem()).size(theme::SMALL);
                        ui.label(text);
                    });
                });
        })
        .response
        .rect
}

/// How opaque the ground of the bar, the statistics and the signs over the
/// pictures is: lightly see-through, the pictures show under it.
const SEE_THROUGH: u8 = 185;

/// The corners of the small handle at the top of the picture.
const GRIP_RADIUS: u8 = 4;

/// Something the window shows over the pictures, and the corners of its
/// ground: a backend that puts its pictures over the window leaves exactly
/// that shape to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Over {
    pub rect: Rect,
    /// In points.
    pub radius: u8,
}

impl Over {
    /// A card: the bar, the statistics, a sign under the bar.
    const fn card(rect: Rect) -> Self {
        Self { rect, radius: theme::CARD_RADIUS }
    }

    /// A round sign in a corner.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn round(rect: Rect) -> Self {
        Self { rect, radius: (rect.width().min(rect.height()) / 2.0) as u8 }
    }
}

/// What the sign says.
const LOST: &str = "Connection lost. Reconnecting…";

/// What the bar shows.
struct Bar<'a> {
    view: &'a StreamView,
    picture: Option<[usize; 2]>,
    sound_problem: Option<&'a str>,
    game_mouse: bool,
    /// How full the microphone's meter is, while it captures.
    voice: Option<f32>,
    /// How the camera is doing, while it captures.
    film: Option<Filming>,
    /// Whether this device's pointer shows on the pictures and not the
    /// PC's own, where there is a choice.
    local_pointer: Option<bool>,
    /// The stream is in a window whose frame Leto draws: the bar moves it,
    /// and has its buttons.
    windowed: bool,
    /// Where the bar was in the frame before, if it showed.
    last: Option<Rect>,
    note: Option<Note>,
    opacity: f32,
}

/// A line under the buttons of the bar.
#[derive(Debug, PartialEq, Eq)]
struct Note {
    text: String,
    /// Something does not work, as opposed to something worth knowing.
    problem: bool,
}

/// The bar floating over the top of the picture. Returns where it is.
fn bar(ctx: &egui::Context, window: Rect, content: &Bar<'_>, asked: &mut Asked) -> Rect {
    let narrow = window.width() < 560.0;
    // The hidden pointer of the game mouse must not press anything.
    let usable = !content.game_mouse;
    egui::Area::new(Id::unique("stream-bar-area"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 10.0 + top_bar_height(ctx)))
        .interactable(usable)
        .show(ctx, |ui| {
            ui.set_opacity(content.opacity);
            let windowed = usable && content.windowed;
            if let Some(last) = content.last.filter(|_| windowed) {
                // Under what the bar holds, which stays pressable.
                frame::drag_by(ui, last, Id::unique("stream-bar-drag"));
            }
            egui::Frame::new()
                .fill(Color32::from_black_alpha(SEE_THROUGH))
                .stroke(Stroke::new(1.0, theme::line()))
                .corner_radius(theme::CARD_RADIUS)
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                    let row = ui
                        .horizontal(|ui| {
                            if usable {
                                asked.leave |= widgets::back_button(ui, "Apps").clicked();
                            }
                            // Room for the names once everything else has its own.
                            let has_camera = content.view.camera != Cam::Unknown;
                            let others = if narrow { 210.0 } else { 330.0 }
                                + if has_camera { 44.0 } else { 0.0 }
                                + if content.local_pointer.is_some() { 44.0 } else { 0.0 }
                                + if content.view.encrypted.is_some() { 44.0 } else { 0.0 }
                                + if ON_SCREEN_KEYBOARD { 44.0 } else { 0.0 }
                                + if windowed { 3.0 * 36.0 + 17.0 } else { 0.0 };
                            names(ui, content.view, (window.width() - others).clamp(80.0, 360.0));
                            if let Some([width, height]) = content.picture.filter(|_| !narrow) {
                                let size = format!("{width} × {height}");
                                ui.label(widgets::dim(size).size(theme::SMALL));
                            }
                            if let Some(encrypted) =
                                content.view.encrypted.filter(|_| content.view.connected)
                            {
                                asked.encrypted |= padlock(ui, content.view, encrypted, usable);
                            }
                            if let Some(problem) = content.sound_problem {
                                let text = RichText::new("No sound").color(theme::problem());
                                ui.label(text.size(theme::SMALL)).on_hover_text(problem);
                            }
                            if usable && content.view.connected {
                                asked.microphone |=
                                    microphone_switch(ui, content.view, content.voice);
                                asked.camera |= camera_switch(ui, content.view, content.film);
                            }
                            if let Some(local) = content.local_pointer.filter(|_| usable) {
                                asked.pointer |= pointer_switch(ui, content.view, local);
                            }
                            if usable {
                                let mouse = format!(
                                    "Game mouse: the mouse turns the view instead of moving a \
                                     pointer ({})",
                                    Shortcut::GameMouse.keys()
                                );
                                if ON_SCREEN_KEYBOARD {
                                    let tip = "Keyboard: type on the PC with this device's";
                                    asked.keyboard |=
                                        widgets::icon_button(ui, icons::keyboard, tip).clicked();
                                }
                                let switch = widgets::icon_button(ui, icons::mouse, &mouse);
                                asked.game_mouse |= switch.clicked() && content.view.connected;
                                let fill = if content.view.connected {
                                    format!("Full screen ({})", Shortcut::FullScreen.keys())
                                } else if F11_FILLS {
                                    "Full screen (F11)".to_owned()
                                } else {
                                    "Full screen".to_owned()
                                };
                                asked.fill |=
                                    widgets::icon_button(ui, icons::expand, &fill).clicked();
                            }
                            if windowed {
                                ui.separator();
                                frame::buttons(ui, Vec2::splat(36.0), theme::CONTROL_RADIUS);
                            }
                        })
                        .response
                        .rect;
                    if let Some(note) = &content.note {
                        // As wide as the buttons, on as many lines as it takes.
                        ui.set_max_width(row.width().max(260.0_f32.min(window.width() - 44.0)));
                        let color = if note.problem { theme::problem() } else { theme::dim() };
                        let text = RichText::new(&note.text).color(color).size(theme::SMALL);
                        ui.add(egui::Label::new(text).wrap());
                        ui.add_space(2.0);
                    }
                });
        })
        .response
        .rect
}

/// How far down the system's own bar reaches over the window, in points:
/// the stream's bar goes below it.
fn top_bar_height(ctx: &egui::Context) -> f32 {
    leto_system::bars::heights()[0] / ctx.pixels_per_point()
}

/// The padlock of the bar: closed when the pictures travel encrypted, open
/// and lit when they do not. Returns whether the person pressed it, to
/// read the same in the bar where nothing hovers.
fn padlock(ui: &mut Ui, view: &StreamView, encrypted: Encrypted, usable: bool) -> bool {
    let closed = encrypted == Encrypted::ALL;
    let color = if closed { theme::dim() } else { theme::sun() };
    let icon = move |painter: &egui::Painter, rect: Rect, color: Color32| {
        icons::padlock(painter, rect, color, closed);
    };
    widgets::state_button(ui, icon, &encrypted_words(view, encrypted), color, usable).clicked()
}

/// What travels encrypted in the stream of `view`, and what does not.
fn encrypted_words(view: &StreamView, encrypted: Encrypted) -> String {
    let host = &view.host.name;
    // A page in a browser goes through a bridge, which is what talks to
    // the PC.
    let ends = if cfg!(target_arch = "wasm32") {
        format!("between {host} and the bridge this page goes through")
    } else {
        format!("between {host} and this device")
    };
    if encrypted == Encrypted::ALL {
        return format!("Encrypted: picture, sound and input travel encrypted {ends}.");
    }
    let parts = [
        ("the picture", encrypted.picture),
        ("the sound", encrypted.sound),
        ("the input", encrypted.input),
    ];
    let list = |wanted: bool| {
        let names: Vec<&str> =
            parts.iter().filter(|(_, is)| *is == wanted).map(|(name, _)| *name).collect();
        match names.as_slice() {
            [one] => (*one).to_owned(),
            [first, second] => format!("{first} and {second}"),
            _ => names.join(", "),
        }
    };
    let clear = list(false);
    let (travels, it) = if clear.contains(" and ") || clear.contains(", ") {
        ("travel", "them")
    } else {
        ("travels", "it")
    };
    let mut words = format!("Not encrypted: {clear} {travels} in clear {ends}.");
    if !encrypted.picture {
        words.push_str(&format!(
            " {host} does not offer to encrypt {it}: Apollo and Sunshine only do on a local \
             network when their LAN encryption mode says so."
        ));
    }
    let sealed = list(true);
    if !sealed.is_empty() {
        let mut sealed = sealed;
        if let Some(first) = sealed.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let verb = if sealed.contains(" and ") { "are" } else { "is" };
        words.push_str(&format!(" {sealed} {verb} encrypted."));
    }
    if matches!(view.host.way(), Way::WireGuard(_)) {
        words.push_str(" Leto's WireGuard tunnel encrypts all of it up to its other end.");
    }
    words
}

/// The switch between this device's pointer and the PC's own, which shows
/// the one on the pictures now: `local` for this device's. Returns whether
/// the person pressed it.
fn pointer_switch(ui: &mut Ui, view: &StreamView, local: bool) -> bool {
    let host = &view.host.name;
    let keys = Shortcut::Pointer.keys();
    let (icon, name): (fn(&egui::Painter, Rect, Color32), _) = if local {
        (
            icons::pointer,
            format!("This device's pointer shows. Show the pointer of {host} ({keys})"),
        )
    } else {
        (
            icons::pointer_in_picture,
            format!("The pointer of {host} shows. Show this device's pointer ({keys})"),
        )
    };
    widgets::icon_button(ui, icon, &name).clicked()
}

/// The switch of the microphone, which also shows what the microphone
/// hears. Returns whether the person pressed it.
fn microphone_switch(ui: &mut Ui, view: &StreamView, voice: Option<f32>) -> bool {
    let host = &view.host.name;
    let keys = Shortcut::Microphone.keys();
    let (name, color, level) = match &view.microphone {
        Mic::NotTaken => (
            format!(
                "{host} takes no microphone now. On that PC, open Leto and go to This PC: once \
                 it is shared, its Microphone card tells what is missing."
            ),
            theme::line(),
            0.0,
        ),
        Mic::Off => {
            (format!("Microphone: let {host} hear this device ({keys})"), theme::dim(), 0.0)
        }
        Mic::On => match voice {
            Some(level) => (
                format!("Microphone on: {host} hears this device ({keys} turns it off)"),
                theme::sun(),
                level,
            ),
            None => (
                format!("Opening the microphone: {host} hears nothing yet ({keys} turns it off)"),
                theme::dim(),
                0.0,
            ),
        },
        Mic::Failed(why) => (format!("{why} Press to try again."), theme::problem(), 0.0),
    };
    let usable = view.microphone != Mic::NotTaken;
    // Crossed out unless it captures: off, not taken, or failed.
    let off = view.microphone != Mic::On;
    let icon = |painter: &egui::Painter, rect: Rect, color: Color32| {
        icons::microphone(painter, rect, color, level);
        if off {
            icons::slash(painter, rect, color);
        }
    };
    widgets::state_button(ui, icon, &name, color, usable).clicked()
}

/// The switch of the camera, which also shows whether the PC sees this
/// device. Returns whether the person pressed it. There is none until the
/// PC said whether it takes a camera.
fn camera_switch(ui: &mut Ui, view: &StreamView, film: Option<Filming>) -> bool {
    let host = &view.host.name;
    let keys = Shortcut::Camera.keys();
    let (name, color) = match (&view.camera, film) {
        (Cam::Unknown, _) => return false,
        (Cam::NotTaken, _) => (
            format!(
                "{host} takes no camera now. On that PC, open Leto, go to This PC and share \
                 it."
            ),
            theme::line(),
        ),
        (Cam::Off, _) => (format!("Camera: let {host} see this device ({keys})"), theme::dim()),
        (Cam::On, Some(Filming::Sending([width, height]))) => (
            format!("Camera on: {host} sees this device, {width} × {height} ({keys} turns it off)"),
            theme::sun(),
        ),
        (Cam::On, _) => (
            format!("Opening the camera: {host} sees nothing yet ({keys} turns it off)"),
            theme::dim(),
        ),
        (Cam::Failed(why), _) => (format!("{why} Press to try again."), theme::problem()),
    };
    let usable = view.camera != Cam::NotTaken;
    // Crossed out unless it films: off, not taken, or failed.
    let off = view.camera != Cam::On;
    let icon = |painter: &egui::Painter, rect: Rect, color: Color32| {
        icons::camera(painter, rect, color);
        if off {
            icons::slash(painter, rect, color);
        }
    };
    widgets::state_button(ui, icon, &name, color, usable).clicked()
}

/// What the bar has news about, and how that is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum News {
    /// The microphone, and whether it captures.
    Microphone(bool),
    /// The camera, and how it is doing while it captures.
    Camera(Option<Filming>),
    /// The pointer on the pictures, and whether it is this device's.
    Pointer(bool),
    /// Back was asked once.
    Back,
    /// The padlock was pressed.
    Encrypted,
    /// The stream was to go across the external screens, and fills one.
    OneScreen(Unspannable),
    /// It did, and one of them is gone or was moved.
    ScreensChanged,
}

/// The app and the PC on one line, cut short if the window is narrow.
fn names(ui: &mut Ui, view: &StreamView, max_width: f32) {
    let font = FontId::proportional(theme::BODY);
    let mut job = LayoutJob::default();
    job.append(&view.app.title, 0.0, TextFormat::simple(font.clone(), theme::text()));
    job.append(&format!("  ·  {}", view.host.name), 0.0, TextFormat::simple(font, theme::dim()));
    job.wrap = TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, theme::text());
}

/// The line under the buttons of the bar, when there is something to say:
/// not every time the pointer passes. `timed` says the bar is there on its
/// own, because something changed. `news` is set when the change was the
/// microphone's or the camera's.
fn bar_note(view: &StreamView, hands: Hands, timed: bool, news: Option<News>) -> Option<Note> {
    let host = &view.host.name;
    // For someone who only watches too, and soon over.
    if let Some(said) = news.filter(|_| timed).and_then(of_screens) {
        return Some(Note { text: said, problem: false });
    }
    if view.connected && !(view.input.keyboard && view.input.mouse) && hands != Hands::Released {
        // What does not work stays said for as long as the bar shows.
        return Some(note(view, hands));
    }
    // So does what failed: the one that just did first.
    let failed = match (&view.microphone, &view.camera, news) {
        (_, Cam::Failed(why), Some(News::Camera(_))) => Some(why),
        (Mic::Failed(why), _, _) | (_, Cam::Failed(why), _) => Some(why),
        _ => None,
    };
    if let Some(why) = failed {
        return Some(Note { text: why.clone(), problem: true });
    }
    let said = |text: String| Some(Note { text, problem: false });
    match news.filter(|_| timed) {
        Some(News::Microphone(captures)) => match (&view.microphone, captures) {
            (Mic::On, true) => {
                return said(format!(
                    "The microphone is on: {host} hears this device. {} turns it off.",
                    Shortcut::Microphone.keys()
                ));
            }
            (Mic::On, false) => {
                return said(format!("Opening the microphone: {host} hears nothing yet."));
            }
            (Mic::Off, _) => {
                return said(format!("The microphone is off: {host} no longer hears this device."));
            }
            _ => {}
        },
        Some(News::Camera(film)) => match (&view.camera, film) {
            (Cam::On, Some(Filming::Sending(_))) => {
                return said(format!(
                    "The camera is on: {host} sees this device. {} turns it off.",
                    Shortcut::Camera.keys()
                ));
            }
            (Cam::On, _) => {
                return said(format!("Opening the camera: {host} sees nothing yet."));
            }
            (Cam::Off, _) => {
                return said(format!("The camera is off: {host} no longer sees this device."));
            }
            _ => {}
        },
        Some(News::Pointer(true)) => {
            return said(format!(
                "This device's pointer shows: it moves at once and keeps the shape of an arrow. \
                 {} shows the pointer of {host}, with its shapes. Two pointers at once? \
                 {PC_POINTER_KEYS} takes that of {host} away.",
                Shortcut::Pointer.keys()
            ));
        }
        Some(News::Pointer(false)) => {
            return said(format!(
                "The pointer of {host} shows, as {host} draws it in the picture. {} shows this \
                 device's pointer. No pointer at all? {PC_POINTER_KEYS} brings that of {host} \
                 back.",
                Shortcut::Pointer.keys()
            ));
        }
        Some(News::Encrypted) => {
            if let Some(encrypted) = view.encrypted {
                return said(encrypted_words(view, encrypted));
            }
        }
        Some(News::Back) => {
            return said(format!(
                "Back again to leave {}. The app keeps running on {host}.",
                view.app.title
            ));
        }
        // Said above.
        Some(News::OneScreen(_) | News::ScreensChanged) | None => {}
    }
    timed.then(|| note(view, hands))
}

/// What the bar says of the screens the stream is on, when `news` is about
/// them.
fn of_screens(news: News) -> Option<String> {
    match news {
        News::OneScreen(why) => Some(format!("The stream fills one screen: {why}.")),
        News::ScreensChanged => Some(format!(
            "The external screens changed. The stream goes on, on one screen, and starts again \
             to fit it. Once they are back, {} twice fills them all again.",
            Shortcut::FullScreen.keys()
        )),
        _ => None,
    }
}

/// What the bar has to say about playing on this PC.
fn note(view: &StreamView, hands: Hands) -> Note {
    let host = &view.host.name;
    let allowed = view.input;
    // Leto and Apollo each have their own names for what a device may do.
    let (keyboard, mouse, gamepad, place) = if view.host.kind == HostKind::Leto {
        ("Keyboard", "Mouse", "Gamepad", "in Leto on that PC, on its card")
    } else {
        (
            "Keyboard Input",
            "Mouse Input",
            "Controller Input",
            "on Apollo's PIN page, under Device Management",
        )
    };
    if hands == Hands::Released {
        let text = format!(
            "Keyboard and mouse are this device's: {host} hears nothing of them. {} or a click \
             on the picture gives them back.",
            Shortcut::Release.keys()
        );
        return Note { text, problem: false };
    }
    let text = match (allowed.keyboard, allowed.mouse) {
        (false, false) => {
            let names = if allowed.gamepad {
                format!("\"{keyboard}\" and \"{mouse}\"")
            } else {
                format!("\"{keyboard}\", \"{mouse}\" and \"{gamepad}\"")
            };
            format!("{host} lets this device watch only. To play, allow {names} for it {place}.")
        }
        (false, true) => format!(
            "{host} ignores the keyboard of this device. To type, allow \"{keyboard}\" for \
             it {place}."
        ),
        (true, false) => format!(
            "{host} ignores the mouse of this device. To use it, allow \"{mouse}\" for it \
             {place}."
        ),
        (true, true) => {
            let mut text = if hands == Hands::GameMouse {
                let mut text = format!(
                    "Game mouse on: the mouse turns the view. {} gives the pointer back.",
                    Shortcut::GameMouse.keys()
                );
                if hides_its_pointer(view.host.kind) {
                    // The PC draws the only pointer there is now, unless
                    // Leto is wrong about what the PC does with it.
                    text.push_str(&format!(
                        " No pointer in the picture? {PC_POINTER_KEYS} brings that of {host} back."
                    ));
                }
                text
            } else {
                format!(
                    "Keyboard and mouse now go to {host}. {} gives them back, {} leaves.",
                    Shortcut::Release.keys(),
                    Shortcut::Leave.keys()
                )
            };
            if !allowed.gamepad {
                text.push_str(&format!(
                    " Gamepads are ignored until you allow \"{gamepad}\" for this device \
                     {place}."
                ));
            }
            text
        }
    };
    Note { text, problem: !(allowed.keyboard && allowed.mouse) }
}

/// `planes` made into pixels on the processor, for a window without a card
/// that draws them.
#[cfg(not(target_arch = "wasm32"))]
fn pixels(planes: &leto_media::Planes) -> egui::ColorImage {
    let mut picture = leto_media::Picture::default();
    if !planes.to_rgba(&mut picture) {
        // Planes the decoder made are never too small for their size.
        log::debug!("a picture too small for its size was left out");
    }
    // Pictures are opaque, so plain and premultiplied are the same.
    egui::ColorImage::from_rgba_premultiplied([picture.width, picture.height], &picture.rgba)
}

/// Where a picture of size `picture` goes in `window`: as large as fits,
/// undistorted and centred, with black around it.
fn fit(picture: Vec2, window: Rect) -> Rect {
    if picture.x <= 0.0 || picture.y <= 0.0 {
        return window;
    }
    let scale = (window.width() / picture.x).min(window.height() / picture.y);
    Rect::from_center_size(window.center(), picture * scale)
}

/// How many pixels of the screen `place` covers, across and down, as the
/// window's drawing rounds its edges.
fn on_screen(place: Rect, pixels_per_point: f32) -> [u32; 2] {
    let across =
        (place.max.x * pixels_per_point).round() - (place.min.x * pixels_per_point).round();
    let down = (place.max.y * pixels_per_point).round() - (place.min.y * pixels_per_point).round();
    [across.max(0.0) as u32, down.max(0.0) as u32]
}

/// What is left of `window` around `place`: above, below, left and right.
fn around(place: Rect, window: Rect) -> [Rect; 4] {
    [
        Rect::from_min_max(window.min, Pos2::new(window.max.x, place.min.y)),
        Rect::from_min_max(Pos2::new(window.min.x, place.max.y), window.max),
        Rect::from_min_max(Pos2::new(window.min.x, place.min.y), place.left_bottom()),
        Rect::from_min_max(place.right_top(), Pos2::new(window.max.x, place.max.y)),
    ]
}

#[cfg(test)]
pub(super) mod tests {
    use egui::pos2;
    use leto_core::{
        engine::SoundLayout,
        input::{InputAllowed, Key as PcKey},
        model::{AppSummary, HostId, HostSummary, Reachability},
    };

    use super::*;
    use crate::settings::Capture;
    use crate::state::{Screen, StartStep};

    #[test]
    fn the_padlock_says_what_travels_encrypted_and_what_does_not() {
        let mut view = view(InputAllowed::ALL);
        let all = encrypted_words(&view, Encrypted::ALL);
        assert_eq!(
            all,
            "Encrypted: picture, sound and input travel encrypted between Salon and this device."
        );

        // An Apollo on a local network, as it is installed.
        let clear = Encrypted { picture: false, sound: true, input: true };
        let said = encrypted_words(&view, clear);
        assert!(said.starts_with("Not encrypted: the picture travels in clear"), "{said}");
        assert!(said.contains("Salon does not offer to encrypt it"), "{said}");
        assert!(said.ends_with("The sound and the input are encrypted."), "{said}");

        // Through Leto's tunnel, that is not the whole story.
        view.host.tunnel = true;
        let said = encrypted_words(&view, clear);
        assert!(said.ends_with("Leto's WireGuard tunnel encrypts all of it up to its other end."));

        // A host that encrypts nothing at all.
        view.host.tunnel = false;
        let nothing = Encrypted { picture: false, sound: false, input: false };
        let said = encrypted_words(&view, nothing);
        assert!(
            said.starts_with("Not encrypted: the picture, the sound, the input travel in clear"),
            "{said}"
        );
        assert!(said.contains("does not offer to encrypt them"), "{said}");

        // Pressing the padlock puts the same words in the bar.
        view.encrypted = Some(clear);
        let note = bar_note(&view, Hands::Pointer, true, Some(News::Encrypted)).expect("a note");
        assert_eq!(note.text, encrypted_words(&view, clear));
        assert_eq!(encrypted_line(clear), "Picture no, sound yes, input yes");
    }

    #[test]
    fn the_statistics_say_when_pictures_are_resized() {
        // A screen of 2880 by 1800 pixels at 200 %: the whole screen shows
        // the PC's pictures pixel for pixel; the place above a taskbar of
        // 48 points makes them smaller.
        let picture = vec2(2880.0, 1800.0);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0));
        assert_eq!(on_screen(fit(picture, screen), 2.0), [2880, 1800]);
        let above_taskbar = Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 852.0));
        assert_eq!(on_screen(fit(picture, above_taskbar), 2.0), [2726, 1704]);

        assert_eq!(drawn_line(([2880, 1800], [2880, 1800])), "Pixel for pixel");
        // A window above the taskbar of a screen at 200 %.
        assert_eq!(
            drawn_line(([2880, 1800], [2726, 1704])),
            "2726 × 1704 pixels, made smaller: less sharp"
        );
        assert_eq!(
            drawn_line(([1920, 1080], [2880, 1620])),
            "2880 × 1620 pixels, made larger: less sharp"
        );
        assert_eq!(
            drawn_line(([1920, 1080], [2000, 1000])),
            "2000 × 1000 pixels, resized: less sharp"
        );
    }

    #[test]
    fn a_key_pressed_that_reaches_the_window_while_the_stream_keeps_them_slipped_past() {
        let press = |pressed, repeat| Event::Key {
            key: egui::Key::A,
            physical_key: Some(egui::Key::Q),
            pressed,
            repeat,
            modifiers: egui::Modifiers::NONE,
        };
        let mut player = Player::default();
        let mut raw = egui::RawInput { events: vec![press(true, false)], ..Default::default() };
        player.take_keyboard(&mut raw);
        assert!(!player.slipped, "the stream did not keep the keys");

        player.keyboard_kept = true;
        // What was held before, and comes up or repeats here, is no news.
        let mut raw = egui::RawInput {
            events: vec![press(true, true), press(false, false)],
            ..Default::default()
        };
        player.take_keyboard(&mut raw);
        assert!(!player.slipped);
        let mut raw = egui::RawInput { events: vec![press(true, false)], ..Default::default() };
        player.take_keyboard(&mut raw);
        assert!(player.slipped);
        // Every key still goes on to the PC.
        assert_eq!(player.strokes.len(), 4);
        assert!(raw.events.is_empty());
    }

    #[test]
    fn a_picture_of_the_windows_shape_fills_it() {
        let window = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 540.0));
        assert_eq!(fit(vec2(1920.0, 1080.0), window), window);
    }

    #[test]
    fn a_picture_of_another_shape_is_centred_with_black_around_it() {
        // A tall window: black above and below.
        let tall = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 900.0));
        let place = fit(vec2(1920.0, 1080.0), tall);
        assert_eq!(place.size(), vec2(800.0, 450.0));
        assert_eq!(place.center(), tall.center());

        // A wide window: black left and right.
        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(2000.0, 540.0));
        let place = fit(vec2(1920.0, 1080.0), wide);
        assert_eq!(place.size(), vec2(960.0, 540.0));
        assert_eq!(place.center(), wide.center());
    }

    #[test]
    fn a_picture_with_no_size_is_no_reason_to_divide_by_zero() {
        let window = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 540.0));
        assert_eq!(fit(vec2(0.0, 0.0), window), window);
    }

    #[test]
    fn a_picture_that_fills_a_scaled_screen_covers_each_of_its_pixels() {
        // A screen of 3840 by 1080 that Windows scales by 125 %.
        let window = Rect::from_min_size(pos2(0.0, 0.0), vec2(3072.0, 864.0));
        let place = fit(vec2(3840.0, 1080.0), window);
        assert_eq!(on_screen(place, 1.25), [3840, 1080]);
        // A window a little smaller shows it smaller, and the log can tell.
        let window = Rect::from_min_size(pos2(8.0, 40.0), vec2(3056.0, 816.0));
        let place = fit(vec2(3840.0, 1080.0), window);
        assert_eq!(on_screen(place, 1.25), [3626, 1020]);
    }

    pub(crate) fn view(input: InputAllowed) -> StreamView {
        StreamView {
            host: HostSummary {
                id: HostId("salon".into()),
                name: "Salon".into(),
                address: "192.168.1.20".into(),
                port: 47989,
                kind: HostKind::Apollo,
                paired: true,
                reachability: Reachability::Online,
                busy: true,
                running_app: Some(1),
                wakeable: false,
                tunnel: false,
                tunnel_address: None,
                lan: false,
            },
            app: AppSummary { id: 1, title: "Desktop".into(), hdr: false },
            attempt: 1,
            connected: true,
            step: StartStep::Connecting,
            reconnecting: false,
            input,
            encrypted: Some(Encrypted::ALL),
            microphone: Mic::Off,
            camera: Cam::Off,
            files: true,
            rate: None,
            sending: None,
        }
    }

    /// Settings that leave the window and the system's keys alone.
    fn quiet(local_pointer: bool) -> Settings {
        Settings {
            local_pointer,
            full_screen: false,
            capture_shortcuts: Capture::Never,
            ..Settings::default()
        }
    }

    /// Draws one frame of the stream screen with the pointer at `pointer`,
    /// and returns what the PC hears and the pointer this device shows.
    fn frame(
        ctx: &egui::Context,
        view: &StreamView,
        player: &mut Player,
        settings: &mut Settings,
        pointer: Option<Pos2>,
    ) -> (Vec<Input>, CursorIcon) {
        let mut state = State::new();
        let status = Status {
            sound_problem: None,
            picture_problem: None,
            voice: None,
            film: None,
            counts: None,
            round_trip: None,
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0))),
            events: pointer.map(Event::PointerMoved).into_iter().collect(),
            ..Default::default()
        };
        let mut heard = Vec::new();
        let mut output = ctx.run_ui(input, |ui| {
            heard = show(ui, &mut state, view, player, settings, status);
        });
        output.textures_delta.clear();
        (heard, output.platform_output.cursor_icon)
    }

    #[test]
    fn the_bar_says_why_a_stream_is_not_on_all_the_screens() {
        // To someone who only watches too, and no longer than for a while.
        let view = view(InputAllowed { keyboard: false, mouse: false, gamepad: false });
        let said =
            |timed, news| bar_note(&view, Hands::Pointer, timed, Some(news)).map(|note| note.text);
        let sizes = said(true, News::OneScreen(Unspannable::Sizes)).expect("a note");
        assert!(sizes.contains("one screen") && sizes.contains("differ in size"), "{sizes}");
        let changed = said(true, News::ScreensChanged).expect("a note");
        assert!(changed.contains("goes on"), "{changed}");
        assert_ne!(said(false, News::ScreensChanged), Some(changed));

        let mut player = Player { bar_until: Some(5.0), ..Player::default() };
        tell_of_screens(&mut player, News::ScreensChanged, 100.0);
        assert_eq!(player.bar_until, Some(100.0 + SCREENS_SAID));
        assert_eq!(player.talks_of, Some(Told::Screens(News::ScreensChanged)));
    }

    #[test]
    fn a_stream_fits_another_screen_once_it_stays_there() {
        let external = ScreenMode { width: 1920, height: 1080, refresh_hz: 120 };
        let laptop = ScreenMode { width: 1920, height: 1200, refresh_hz: 60 };
        let mut settling = Settling { across: false, seen: None };
        // One external screen goes, and the other a moment later.
        assert!(!settling.settled(external, 10.0));
        assert!(!settling.settled(external, 11.0));
        assert!(!settling.settled(laptop, 11.6));
        assert!(!settling.settled(laptop, 12.6));
        assert!(settling.settled(laptop, 11.6 + SCREEN_SETTLES));
    }

    #[test]
    fn back_asked_twice_leaves_the_stream_and_once_only_says_so() {
        let ctx = egui::Context::default();
        let mut settings = quiet(false);
        let view = view(InputAllowed::ALL);
        let mut player = Player::default();
        player.picture(&ctx, Picture::Behind([1920, 1080]), None);
        let mut state = State::new();
        state.screen = Screen::Stream(view.clone());
        let mut draw = |player: &mut Player, state: &mut State| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0))),
                ..Default::default()
            };
            let status = Status {
                sound_problem: None,
                picture_problem: None,
                voice: None,
                film: None,
                counts: None,
                round_trip: None,
            };
            let mut output = ctx.run_ui(input, |ui| {
                show(ui, state, &view, player, &mut settings, status);
            });
            output.textures_delta.clear();
        };
        draw(&mut player, &mut state);

        // Once: the bar says how to leave, and the stream goes on.
        player.went_back = true;
        draw(&mut player, &mut state);
        assert_eq!(player.talks_of, Some(Told::Back));
        assert!(matches!(state.screen, Screen::Stream(_)), "{:?}", state.screen);
        let note = bar_note(&view, Hands::Pointer, true, Some(News::Back)).map(|note| note.text);
        assert_eq!(
            note.as_deref(),
            Some("Back again to leave Desktop. The app keeps running on Salon.")
        );

        // Twice, while the bar still says so: the stream is left, for the
        // apps of the PC.
        player.went_back = true;
        draw(&mut player, &mut state);
        assert!(matches!(state.screen, Screen::Apps(_)), "{:?}", state.screen);
    }

    /// How many times the PC was asked to switch its pointer.
    fn switches(heard: &[Input]) -> usize {
        let n = PcKey::letter('N');
        heard
            .iter()
            .filter(|input| matches!(input, Input::Key { key, down: true, .. } if Some(*key) == n))
            .count()
    }

    #[test]
    fn the_pc_hides_its_pointer_while_this_devices_pointer_shows() {
        let ctx = egui::Context::default();
        let mut settings = quiet(true);
        let view = view(InputAllowed::ALL);
        let mut player = Player::default();
        player.picture(&ctx, Picture::Behind([1920, 1080]), None);
        let middle = Some(pos2(480.0, 270.0));

        // Connected: the PC is asked once, and this device's pointer shows
        // from the next frame.
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, middle).0), 1);
        assert!(pc_hides_pointer(&settings, &view));
        let (heard, shown) = frame(&ctx, &view, &mut player, &mut settings, middle);
        assert_eq!(switches(&heard), 0);
        assert_eq!(shown, CursorIcon::Default);
        assert!(
            heard.iter().any(|input| matches!(input, Input::MousePosition { .. })),
            "the PC still hears where the pointer goes: {heard:?}"
        );

        // The game mouse has no pointer here: the PC draws its own again,
        // and hides it once more when the pointer is back.
        player.game_mouse = true;
        let (heard, shown) = frame(&ctx, &view, &mut player, &mut settings, middle);
        assert_eq!(switches(&heard), 1);
        assert_eq!(shown, CursorIcon::None);
        player.game_mouse = false;
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, middle).0), 1);

        // A stream that ended without leaving it left the PC hiding its
        // pointer: the next stream to that PC does not switch it back on.
        player.clear(&ctx);
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, None).0), 0);

        // Leaving, here because the window closes, has the PC draw it again.
        player.leave_to_close();
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, None).0), 1);
        assert!(!pc_hides_pointer(&settings, &view));
    }

    #[test]
    fn what_was_asked_of_the_pcs_pointer_is_remembered_when_leto_starts_again() {
        let ctx = egui::Context::default();
        let mut settings = quiet(true);
        let view = view(InputAllowed::ALL);
        let mut player = Player::default();
        player.picture(&ctx, Picture::Behind([1920, 1080]), None);
        let middle = Some(pos2(480.0, 270.0));
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, middle).0), 1);

        // Leto is closed without leaving the stream, as when it is killed:
        // the PC still leaves its pointer out. Started again, with what it
        // saved, Leto does not ask the PC to switch, which would bring the
        // PC's pointer back under this device's.
        let mut settings = Settings::from_saved(&settings.to_saved());
        let mut player = Player::default();
        player.picture(&ctx, Picture::Behind([1920, 1080]), None);
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, middle).0), 0);
        assert!(pc_hides_pointer(&settings, &view));

        // The game mouse then gets the PC's pointer, not none at all.
        player.game_mouse = true;
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, middle).0), 1);
        assert!(!pc_hides_pointer(&settings, &view));
    }

    /// Presses Ctrl+Alt+Shift+P and lets go of it all.
    fn press_the_pointer_shortcut(player: &mut Player) {
        let held = [PcKey::LEFT_CTRL, PcKey::LEFT_ALT, PcKey::LEFT_SHIFT];
        for modifier in held {
            player.controls.stroke(Some(modifier), None, true);
        }
        for down in [true, false] {
            player.strokes.push(KeyStroke::Window { printed: Key::P, place: None, down });
        }
        for modifier in held {
            player.strokes.push(KeyStroke::System(window::Stroke {
                key: modifier,
                letter: None,
                down: false,
            }));
        }
    }

    #[test]
    fn the_pointer_is_switched_during_a_stream_and_the_choice_is_kept() {
        let ctx = egui::Context::default();
        let mut settings = quiet(true);
        let view = view(InputAllowed::ALL);
        let mut player = Player::default();
        player.picture(&ctx, Picture::Behind([1920, 1080]), None);
        let middle = Some(pos2(480.0, 270.0));
        assert_eq!(switches(&frame(&ctx, &view, &mut player, &mut settings, middle).0), 1);
        assert!(pc_hides_pointer(&settings, &view));

        // The PC draws its pointer again, shapes and all, and this device
        // hides its own over the picture.
        press_the_pointer_shortcut(&mut player);
        let (heard, _) = frame(&ctx, &view, &mut player, &mut settings, middle);
        assert!(!settings.local_pointer, "the choice is the setting's");
        assert_eq!(switches(&heard), 1);
        assert!(!pc_hides_pointer(&settings, &view));
        assert_eq!(player.talks_of, Some(Told::Pointer), "the bar says whose pointer shows");
        let (heard, shown) = frame(&ctx, &view, &mut player, &mut settings, middle);
        assert_eq!(switches(&heard), 0);
        assert_eq!(shown, CursorIcon::None);

        // And back.
        press_the_pointer_shortcut(&mut player);
        let (heard, _) = frame(&ctx, &view, &mut player, &mut settings, middle);
        assert!(settings.local_pointer);
        assert_eq!(switches(&heard), 1);
        assert!(pc_hides_pointer(&settings, &view));
        let (_, shown) = frame(&ctx, &view, &mut player, &mut settings, middle);
        assert_eq!(shown, CursorIcon::Default);
    }

    #[test]
    fn there_is_no_pointer_to_switch_where_the_pc_always_draws_its_own() {
        let ctx = egui::Context::default();
        let no_mouse = InputAllowed { mouse: false, ..InputAllowed::ALL };
        for (kind, input) in
            [(HostKind::GameStream, InputAllowed::ALL), (HostKind::Apollo, no_mouse)]
        {
            let mut view = view(input);
            view.host.kind = kind;
            let mut player = Player::default();
            player.picture(&ctx, Picture::Behind([1920, 1080]), None);
            let mut settings = quiet(true);
            frame(&ctx, &view, &mut player, &mut settings, None);

            press_the_pointer_shortcut(&mut player);
            let (heard, _) = frame(&ctx, &view, &mut player, &mut settings, None);
            assert!(settings.local_pointer, "{kind:?}: nothing to choose, nothing changed");
            assert_eq!(switches(&heard), 0);
            assert_eq!(player.talks_of, None);
        }
    }

    #[test]
    fn the_bar_says_whose_pointer_shows_and_how_to_show_the_other() {
        let view = view(InputAllowed::ALL);
        let said = |local| {
            bar_note(&view, Hands::Pointer, true, Some(News::Pointer(local)))
                .expect("a line about the pointer")
        };
        assert!(said(true).text.starts_with("This device's pointer shows"), "{:?}", said(true));
        assert!(said(false).text.starts_with("The pointer of Salon shows"), "{:?}", said(false));
        for local in [true, false] {
            assert!(said(local).text.contains(Shortcut::Pointer.keys()));
            assert!(!said(local).problem);
        }
        // Once said, the bar that opens under the pointer says nothing.
        assert_eq!(bar_note(&view, Hands::Pointer, false, Some(News::Pointer(true))), None);
    }

    #[test]
    fn what_shows_over_pictures_shown_behind_the_window_is_left_free_of_them() {
        let ctx = egui::Context::default();
        let mut settings = quiet(true);
        let view = view(InputAllowed::ALL);
        let mut player = Player::default();
        player.picture(&ctx, Picture::Behind([1920, 1080]), None);
        let window = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let in_the_corner = |player: &Player| {
            player
                .over()
                .iter()
                .map(|over| over.rect)
                .any(|over| over.left() < 12.0 && over.top() < 12.0 && over.width() > 50.0)
        };

        // The pictures fill the window, and nothing stands in its corner.
        frame(&ctx, &view, &mut player, &mut settings, None);
        assert_eq!(player.hole(), Some(window));
        assert!(!in_the_corner(&player), "{:?}", player.over());

        // The statistics do, once asked for, and for as long as they show.
        player.statistics = Some(Statistics::new(None, 0, 0.0));
        for _ in 0..2 {
            frame(&ctx, &view, &mut player, &mut settings, None);
            assert!(in_the_corner(&player), "{:?}", player.over());
            assert!(
                player.over().iter().all(|over| over.rect.is_positive()),
                "{:?}",
                player.over()
            );
            assert!(player.over().iter().all(|over| over.radius > 0), "{:?}", player.over());
        }
        player.statistics = None;
        frame(&ctx, &view, &mut player, &mut settings, None);
        assert!(!in_the_corner(&player), "{:?}", player.over());
    }

    #[test]
    fn the_pc_draws_its_pointer_where_it_cannot_leave_it_out_or_nobody_wants_it_to() {
        let ctx = egui::Context::default();
        let no_keyboard = InputAllowed { keyboard: false, ..InputAllowed::ALL };
        let no_mouse = InputAllowed { mouse: false, ..InputAllowed::ALL };
        for (kind, input, local_pointer) in [
            (HostKind::GameStream, InputAllowed::ALL, true),
            (HostKind::Apollo, no_keyboard, true),
            (HostKind::Apollo, no_mouse, true),
            (HostKind::Sunshine, InputAllowed::ALL, false),
        ] {
            let mut view = view(input);
            view.host.kind = kind;
            let mut player = Player::default();
            player.picture(&ctx, Picture::Behind([1920, 1080]), None);
            let mut settings = quiet(local_pointer);
            let middle = Some(pos2(480.0, 270.0));
            for _ in 0..2 {
                let (heard, shown) = frame(&ctx, &view, &mut player, &mut settings, middle);
                assert_eq!(switches(&heard), 0, "{kind:?}, {input:?}");
                assert_eq!(shown, CursorIcon::None, "{kind:?}, {input:?}");
            }
        }
    }

    #[test]
    fn a_stream_says_it_lost_its_pc_after_ten_seconds_without_a_picture() {
        let mut view = view(InputAllowed::ALL);
        let mut changed = None;
        assert!(!seems_lost(&view, true, 10, 0.0, &mut changed));
        // A few seconds without a picture, as in a train: no sign yet.
        assert!(!seems_lost(&view, true, 10, 3.0, &mut changed));
        assert!(!seems_lost(&view, true, 10, 9.9, &mut changed));
        assert!(seems_lost(&view, true, 10, 10.0, &mut changed));
        // A picture comes: all is well again.
        assert!(!seems_lost(&view, true, 11, 10.5, &mut changed));
        assert!(!seems_lost(&view, true, 11, 20.4, &mut changed));
        assert!(seems_lost(&view, true, 11, 20.6, &mut changed));

        // Before the first picture, the stream waits for it instead.
        let mut changed = None;
        assert!(!seems_lost(&view, false, 0, 0.0, &mut changed));
        assert!(!seems_lost(&view, false, 0, 10.0, &mut changed));

        // While Leto gets the stream back, the sign waits all the same.
        let mut changed = None;
        view.reconnecting = true;
        assert!(!seems_lost(&view, true, 30, 0.0, &mut changed));
        assert!(!seems_lost(&view, true, 30, 9.0, &mut changed));
        assert!(seems_lost(&view, true, 30, 10.0, &mut changed));
        view.connected = false;
        assert!(!seems_lost(&view, true, 30, 10.2, &mut changed));
    }

    #[test]
    fn the_bar_says_how_to_get_out_of_the_stream() {
        let said = note(&view(InputAllowed::ALL), Hands::Pointer);
        assert_eq!(
            said.text,
            "Keyboard and mouse now go to Salon. Ctrl+Alt+Shift+Z gives them back, \
             Ctrl+Alt+Shift+Q leaves."
        );
        assert!(!said.problem);

        let said = note(&view(InputAllowed::ALL), Hands::GameMouse);
        assert_eq!(
            said.text,
            "Game mouse on: the mouse turns the view. Ctrl+Alt+Shift+M gives the pointer back. \
             No pointer in the picture? Ctrl+Alt+Shift+N brings that of Salon back."
        );
    }

    #[test]
    fn the_bar_says_how_to_give_the_keyboard_and_mouse_back_to_the_pc() {
        let said = note(&view(InputAllowed::ALL), Hands::Released);
        assert_eq!(
            said.text,
            "Keyboard and mouse are this device's: Salon hears nothing of them. \
             Ctrl+Alt+Shift+Z or a click on the picture gives them back."
        );
        assert!(!said.problem);
        // What the PC would ignore matters only once they go to it again.
        let watching = view(InputAllowed { keyboard: false, mouse: false, gamepad: false });
        assert_eq!(bar_note(&watching, Hands::Released, false, None), None);
        assert_eq!(bar_note(&watching, Hands::Released, true, None), Some(said));
    }

    #[test]
    fn the_statistics_say_how_the_stream_is_doing() {
        let mut counts = Counts {
            sent: Some([2560, 1440, 144]),
            codec: Some(Codec::H265),
            on_graphics_card: Some(true),
            ..Counts::default()
        };
        let mut statistics = Statistics::new(Some(counts), 0, 10.0);
        let lines = statistics_lines(&statistics, Some(counts), None);
        assert_eq!(lines.last(), Some(&("Arrived", "Counting…".to_owned())));

        for picture in 0..144 {
            counts.received(20_000, Some(0), Some(Duration::from_millis(5)));
            counts.decoded(Some(Duration::from_millis(9)));
            // Every other one waits behind the next and is skipped.
            if picture % 2 == 0 {
                counts.copied(Duration::from_millis(7));
            } else {
                counts.skipped += 1;
            }
        }
        // Not a second yet: nothing changes.
        statistics.update(Some(counts), 70, 10.5);
        assert_eq!(statistics.rates, None);
        statistics.update(Some(counts), 72, 11.0);
        let lines = statistics_lines(&statistics, Some(counts), Some(Duration::from_micros(3400)));
        let said: Vec<_> = lines.iter().map(|(name, value)| format!("{name}: {value}")).collect();
        assert_eq!(
            said,
            [
                "Video: 2560 × 1440, 144 per second, H.265".to_owned(),
                "Decoder: On the graphics card".to_owned(),
                "Arrived: 144.0 per second, 23.0 Mbit/s".to_owned(),
                "Lost on the way: 0 in all, 0.0 % lately".to_owned(),
                "Decoded: 144.0 per second, 9.0 ms each".to_owned(),
                "Copied out: 7.0 ms of that for each picture shown".to_owned(),
                "Skipped: 72.0 per second, to keep up".to_owned(),
                "Shown: 72.0 per second".to_owned(),
                "On the PC: 5.0 ms to capture and encode".to_owned(),
                "Network: 3.4 ms there and back".to_owned(),
            ]
        );
        // Pictures that stay on the card are not copied out of it.
        let kept = Counts { kept_on_card: true, ..counts };
        let lines = statistics_lines(&statistics, Some(kept), None);
        assert_eq!(
            lines[1],
            ("Decoder", "On the graphics card, where the pictures stay".to_owned())
        );
        assert_eq!(
            lines[5],
            ("Left on the card", "7.0 ms of that for each picture shown".to_owned())
        );
        // A backend that counts nothing says so.
        assert_eq!(statistics_lines(&statistics, None, None).len(), 1);
        let full = Counts { full_colour: Some(true), ..counts };
        let lines = statistics_lines(&statistics, Some(full), None);
        assert_eq!(lines[0].1, "2560 × 1440, 144 per second, H.265, 4:4:4");
        let hdr = Counts { hdr: true, ..full };
        let lines = statistics_lines(&statistics, Some(hdr), None);
        assert_eq!(lines[0].1, "2560 × 1440, 144 per second, H.265, 4:4:4, HDR");
        // The speakers, and that they are fewer here where they are.
        let sound = |speakers| {
            let sound = Some((SoundLayout::Surround51, speakers));
            statistics_lines(&statistics, Some(Counts { sound, ..counts }), None)[2].clone()
        };
        assert_eq!(sound(8), ("Sound", "5.1 surround".to_owned()));
        assert_eq!(sound(2), ("Sound", "5.1 surround, mixed down to 2 here".to_owned()));
        // One that does not know who decodes says that.
        let unknown = Counts { on_graphics_card: None, ..counts };
        let lines = statistics_lines(&statistics, Some(unknown), None);
        assert_eq!(lines[1], ("Decoder", DECODER.to_owned()));
    }

    #[test]
    fn the_statistics_say_what_bit_rate_the_network_gave_the_stream() {
        let rate = Rate { kbps: 18_500, most_kbps: 40_000, link: LinkKind::Wifi, live: true };
        assert_eq!(rate_line(rate), "18.5 of 40.0 Mbit/s at most, Wi-Fi");
        let fixed = Rate { link: LinkKind::Unknown, live: false, ..rate };
        assert_eq!(rate_line(fixed), "18.5 of 40.0 Mbit/s at most, set when the stream starts");
    }

    #[test]
    fn the_bar_says_what_the_microphone_just_did() {
        let mut view = view(InputAllowed::ALL);
        // Nothing to say when the pointer merely passes.
        assert_eq!(bar_note(&view, Hands::Pointer, false, None), None);
        // A stream that starts says how to get out of it.
        assert_eq!(bar_note(&view, Hands::Pointer, true, None), Some(note(&view, Hands::Pointer)));

        view.microphone = Mic::On;
        let said = bar_note(&view, Hands::Pointer, true, Some(News::Microphone(true)))
            .expect("a line about the microphone");
        assert_eq!(
            said.text,
            "The microphone is on: Salon hears this device. Ctrl+Alt+Shift+T turns it off."
        );
        assert!(!said.problem);
        // Later on, the lit switch says it, and the bar has other things to
        // say.
        assert_eq!(
            bar_note(&view, Hands::GameMouse, true, None),
            Some(note(&view, Hands::GameMouse))
        );
        assert_eq!(bar_note(&view, Hands::Pointer, false, None), None);

        view.microphone = Mic::Off;
        let said = bar_note(&view, Hands::Pointer, true, Some(News::Microphone(false)))
            .expect("a line about the microphone");
        assert_eq!(said.text, "The microphone is off: Salon no longer hears this device.");
    }

    #[test]
    fn the_bar_says_what_the_camera_just_did() {
        let mut view = view(InputAllowed::ALL);
        view.camera = Cam::On;
        // The camera opens and the PC is asked before anything leaves.
        let opening = [Some(News::Camera(None)), Some(News::Camera(Some(Filming::Opening)))];
        for news in opening {
            let said =
                bar_note(&view, Hands::Pointer, true, news).expect("a line about the camera");
            assert_eq!(said.text, "Opening the camera: Salon sees nothing yet.");
            assert!(!said.problem);
        }
        let sending = Some(News::Camera(Some(Filming::Sending([1280, 720]))));
        let said = bar_note(&view, Hands::Pointer, true, sending).expect("a line about the camera");
        assert_eq!(
            said.text,
            "The camera is on: Salon sees this device. Ctrl+Alt+Shift+C turns it off."
        );
        // Later on, the lit switch says it.
        assert_eq!(bar_note(&view, Hands::Pointer, false, sending), None);

        view.camera = Cam::Off;
        let said = bar_note(&view, Hands::Pointer, true, Some(News::Camera(None)))
            .expect("a line about the camera");
        assert_eq!(said.text, "The camera is off: Salon no longer sees this device.");
    }

    #[test]
    fn a_camera_that_failed_stays_said_and_the_one_that_just_failed_comes_first() {
        let mut view = view(InputAllowed::ALL);
        view.camera = Cam::Failed("This device has no camera.".into());
        let said = bar_note(&view, Hands::Pointer, false, None).expect("a problem is always said");
        assert_eq!(said, Note { text: "This device has no camera.".into(), problem: true });

        view.microphone = Mic::Failed("This device has no microphone.".into());
        let said = bar_note(&view, Hands::Pointer, false, None).expect("a problem is always said");
        assert_eq!(said.text, "This device has no microphone.");
        let said = bar_note(&view, Hands::Pointer, true, Some(News::Camera(None)))
            .expect("a problem is always said");
        assert_eq!(said.text, "This device has no camera.");
    }

    #[test]
    fn a_microphone_that_is_still_opening_is_not_said_to_be_heard() {
        // A browser asks the person before it hands a microphone over.
        let mut view = view(InputAllowed::ALL);
        view.microphone = Mic::On;
        let said = bar_note(&view, Hands::Pointer, true, Some(News::Microphone(false)))
            .expect("a line about the microphone");
        assert_eq!(said.text, "Opening the microphone: Salon hears nothing yet.");
        assert!(!said.problem);
    }

    #[test]
    fn a_microphone_that_failed_stays_said_and_what_the_pc_ignores_comes_first() {
        let mut view = view(InputAllowed::ALL);
        view.microphone = Mic::Failed("This device has no microphone.".into());
        let said = bar_note(&view, Hands::Pointer, false, None).expect("a problem is always said");
        assert_eq!(said, Note { text: "This device has no microphone.".into(), problem: true });

        view.input = InputAllowed { keyboard: false, ..InputAllowed::ALL };
        let said = bar_note(&view, Hands::Pointer, false, None).expect("a problem is always said");
        assert!(said.text.contains("\"Keyboard Input\""), "{}", said.text);
    }

    #[test]
    fn the_meter_fills_by_ratios_from_a_whisper_to_the_loudest() {
        assert_eq!(meter(0.0), 0.0);
        assert_eq!(meter(0.001), 0.0);
        assert_eq!(meter(1.0), 1.0);
        assert_eq!(meter(4.0), 1.0);
        // A voice: around a tenth of the loudest.
        assert!((meter(0.1) - 0.6).abs() < 0.001);
        // Half as loud is the same step down wherever it starts.
        let step = meter(0.5) - meter(0.25);
        assert!((meter(0.1) - meter(0.05) - step).abs() < 0.001);
    }

    #[test]
    fn the_bar_says_what_the_pc_does_not_let_this_device_do() {
        let nothing = InputAllowed { keyboard: false, mouse: false, gamepad: false };
        let said = note(&view(nothing), Hands::Pointer);
        assert_eq!(
            said.text,
            "Salon lets this device watch only. To play, allow \"Keyboard Input\", \"Mouse \
             Input\" and \"Controller Input\" for it on Apollo's PIN page, under Device \
             Management."
        );
        assert!(said.problem);

        // Leto's own host has other names for them, and another place.
        let mut of_leto = view(nothing);
        of_leto.host.kind = HostKind::Leto;
        assert_eq!(
            note(&of_leto, Hands::Pointer).text,
            "Salon lets this device watch only. To play, allow \"Keyboard\", \"Mouse\" and \
             \"Gamepad\" for it in Leto on that PC, on its card."
        );

        let no_keyboard = InputAllowed { keyboard: false, ..InputAllowed::ALL };
        let said = note(&view(no_keyboard), Hands::Pointer);
        assert!(said.problem);
        assert!(said.text.contains("\"Keyboard Input\"") && !said.text.contains("Mouse Input"));

        let no_mouse = InputAllowed { mouse: false, ..InputAllowed::ALL };
        let said = note(&view(no_mouse), Hands::GameMouse);
        assert!(said.problem);
        assert!(said.text.contains("\"Mouse Input\"") && !said.text.contains("Keyboard Input"));

        // No gamepad is no reason for alarm: many people have none.
        let no_gamepad = InputAllowed { gamepad: false, ..InputAllowed::ALL };
        let said = note(&view(no_gamepad), Hands::Pointer);
        assert!(!said.problem);
        assert!(said.text.ends_with(
            "Gamepads are ignored until you allow \"Controller Input\" for this device on \
             Apollo's PIN page, under Device Management."
        ));
    }
}
