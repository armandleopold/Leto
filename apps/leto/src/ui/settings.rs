//! The settings, in one place and in sections: what every stream is like,
//! this device's sound, camera, microphone, keyboard, mouse and gamepads in
//! one, Leto's tunnel, sharing this PC, and Leto's look. On a wide window
//! the list of sections stands on the left of the one open; on a phone or
//! a television it is a page of its own before each section's. A change
//! is kept at once.

use egui::{Align, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2, vec2};
use leto_core::engine::{BITRATES_KBPS, Codec, Decodable, ScreenMode, SoundLayout};

use super::{tunnel, widgets};
use crate::{
    input::{HAS_POINTER, MOUSE_SPEEDS, Shortcut},
    settings::{
        ACROSS, CODECS, Capture, Decoder, FRAME_RATES, FULL_COLOUR, HDR, Look, RESOLUTIONS, SCALES,
        Settings, codec_name,
    },
    state::TunnelForm,
    theme,
    window::{Span, Unspannable, external_screens, goes_across},
};

/// Widest a section's page gets, in points: a name stays near its control.
const WIDTH: f32 = 820.0;
/// Under this width a control goes under its name instead of beside it.
const SIDE_BY_SIDE: f32 = 420.0;
const GAP: f32 = 16.0;
/// Height of the row a control sits in.
const CONTROL_HEIGHT: f32 = 36.0;
/// Width of a list to choose from, and of the bit rate's slider.
pub(crate) const LIST_WIDTH: f32 = 190.0;
const SLIDER_WIDTH: f32 = 290.0;
pub(crate) const SWITCH_WIDTH: f32 = 44.0;

/// Choices that only a desktop window has: a page cannot fill the screen
/// before a click, chooses no V-Sync, and gets the system's shortcuts only
/// as its browser lets it.
const DESKTOP: bool = cfg!(not(target_arch = "wasm32"));

/// A part of the settings, with a page of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Picture,
    Sound,
    Devices,
    Keyboard,
    Gamepads,
    RemotePc,
    Tunnel,
    Sharing,
    Apps,
    Received,
    Appearance,
    Updates,
    Advanced,
}

impl Section {
    /// The page shown first where pages stand beside their list.
    pub const FIRST: Self = Self::Picture;

    pub const fn name(self) -> &'static str {
        match self {
            Self::Picture => "Picture",
            Self::Sound => "Sound",
            Self::Devices => "Camera & microphone",
            Self::Keyboard => "Keyboard & mouse",
            Self::Gamepads => "Gamepads",
            Self::RemotePc => "Remote PC",
            Self::Tunnel => "WireGuard tunnel",
            Self::Sharing => "Sharing",
            Self::Apps => "Apps",
            Self::Received => "Camera & mic received",
            Self::Appearance => "Appearance",
            Self::Updates => "Updates",
            Self::Advanced => "Advanced",
        }
    }

    /// What the page is about, and when what changes there counts.
    pub const fn about(self) -> &'static str {
        match self {
            Self::Picture => {
                "Size, smoothness and quality of the picture, from the next stream on."
            }
            Self::Sound => "Where the sound of your PCs plays, and when they are quiet.",
            Self::Devices => {
                "Choose and try the camera and microphone here: nothing leaves this device. During \
                 a stream, its bar turns them on."
            }
            Self::Keyboard => "How this device's keyboard and mouse act on the PC.",
            Self::Gamepads => "How this device's gamepads act on the PC.",
            Self::RemotePc => "What Leto asks of the PC you stream, from the next stream on.",
            Self::Tunnel => "Reach your PCs from away, through your own WireGuard server.",
            Self::Sharing => {
                "Let your devices reach this PC, see how it goes, and set the rules of its streams."
            }
            Self::Apps => "What your devices can start on this PC.",
            Self::Received => {
                "What your devices send this PC: where its apps find their camera and microphone."
            }
            Self::Appearance => "Light or dark.",
            Self::Updates => "The version of Leto here, and the ones that follow it.",
            Self::Advanced => "For the curious, and to start again from how Leto comes.",
        }
    }
}

/// The sections this device has: a browser has no tunnel of its own and gets
/// its Leto from its bridge, and only a desktop shares its PC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offered {
    pub tunnel: bool,
    pub this_pc: bool,
    pub updates: bool,
}

impl Offered {
    /// The sections, under the name of their group.
    pub fn groups(self) -> Vec<(&'static str, Vec<Section>)> {
        use Section::*;
        let mut groups =
            vec![("Streaming", vec![Picture, Sound, Devices, Keyboard, Gamepads, RemotePc])];
        if self.tunnel {
            groups.push(("Connection", vec![Tunnel]));
        }
        if self.this_pc {
            groups.push(("This PC", vec![Sharing, Apps, Received]));
        }
        let mut general = vec![Appearance, Advanced];
        if self.updates {
            general.insert(1, Updates);
        }
        groups.push(("General", general));
        groups
    }

    pub fn has(self, section: Section) -> bool {
        self.groups().iter().any(|(_, sections)| sections.contains(&section))
    }
}

/// From this width on the list of sections stands on the left of the
/// page, and is otherwise a page of its own before each section's.
pub const SIDE_LIST: f32 = 720.0;
const LIST_COLUMN: f32 = 230.0;

/// What the person asked for in the settings, beyond what they changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// To go back to where they were.
    pub back: bool,
    /// The section that is open, from the list beside it: back to its first
    /// page, where one is open over it.
    pub again: bool,
}

/// The section on screen: `at`, or where the list stands beside the pages
/// and none was chosen, the first. `None` for the list alone.
pub fn shown(at: Option<Section>, offered: Offered, beside: bool) -> Option<Section> {
    match at {
        Some(section) if offered.has(section) => Some(section),
        _ => beside.then_some(Section::FIRST),
    }
}

/// Draws the settings: the list of sections and the one at `at`, which the
/// person changes. `section` draws a section's settings under its title.
/// `back_to` names where the back button leads.
pub fn show(
    ui: &mut Ui,
    at: &mut Option<Section>,
    offered: Offered,
    back_to: &str,
    section: impl FnOnce(&mut Ui, Section),
) -> Asked {
    let mut asked = Asked::default();
    let beside = ui.available_width() >= SIDE_LIST;
    let Some(open) = shown(*at, offered, beside) else {
        // The list alone, as on a phone or a television.
        if widgets::back_button(ui, back_to).clicked() {
            asked.back = true;
            return asked;
        }
        ui.add_space(4.0);
        widgets::title(ui, "Settings");
        ui.add_space(8.0);
        let column = ui.available_width().min(WIDTH);
        ui.allocate_ui_with_layout(vec2(column, 0.0), Layout::top_down(Align::Min), |ui| {
            for (index, (group, sections)) in offered.groups().into_iter().enumerate() {
                group_name(ui, group);
                for (place, one) in sections.into_iter().enumerate() {
                    let response = list_row(ui, one);
                    // A gamepad starts from the first section.
                    let first = index == 0 && place == 0 && widgets::first_choice(ui, &response);
                    if response.clicked() || first {
                        *at = Some(one);
                    }
                }
                ui.add_space(10.0);
            }
        });
        return asked;
    };

    if beside {
        if widgets::back_button(ui, back_to).clicked() {
            asked.back = true;
            return asked;
        }
        ui.add_space(4.0);
        let height = ui.available_height().max(0.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 28.0;
            ui.allocate_ui_with_layout(
                vec2(LIST_COLUMN, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(LIST_COLUMN);
                    widgets::title(ui, "Settings");
                    ui.add_space(6.0);
                    for (group, sections) in offered.groups() {
                        group_name(ui, group);
                        for one in sections {
                            let response = side_row(ui, one, one == open);
                            if response.clicked() {
                                asked.again = one == open;
                                *at = Some(one);
                            }
                        }
                        ui.add_space(8.0);
                    }
                },
            );
            let width = (ui.available_width()).min(WIDTH);
            ui.allocate_ui_with_layout(vec2(width, height), Layout::top_down(Align::Min), |ui| {
                ui.set_width(width);
                page(ui, open, section);
            });
        });
    } else {
        // Back goes to the list of sections.
        if widgets::back_button(ui, "Settings").clicked() {
            *at = None;
            return asked;
        }
        ui.add_space(4.0);
        page(ui, open, section);
    }
    asked
}

/// A section's title, what it is about, and its settings.
fn page(ui: &mut Ui, open: Section, section: impl FnOnce(&mut Ui, Section)) {
    widgets::title(ui, open.name());
    ui.add(egui::Label::new(widgets::dim(open.about())).wrap());
    ui.add_space(12.0);
    section(ui, open);
}

fn group_name(ui: &mut Ui, name: &str) {
    ui.label(widgets::dim(name.to_uppercase()).size(theme::SMALL - 1.0).strong());
}

/// A section in the list that stands beside the pages.
fn side_row(ui: &mut Ui, section: Section, open: bool) -> egui::Response {
    let size = vec2(ui.available_width(), 36.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, section.name()));
    let lit = response.hovered() || response.has_focus();
    if open || lit {
        ui.painter().rect_filled(rect, theme::CONTROL_RADIUS, theme::surface_hover());
    }
    let color = if open { theme::sun_text() } else { theme::text() };
    let font = FontId::proportional(theme::BODY);
    let galley = ui.painter().layout_no_wrap(section.name().to_owned(), font, color);
    let text = Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley_with_override_text_color(text, galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A section in the list that is a page of its own: its name, what it is
/// about, and an arrow to it.
fn list_row(ui: &mut Ui, section: Section) -> egui::Response {
    let width = ui.available_width();
    let text_width = (width - 24.0 - 28.0).max(80.0);
    let name = ui.painter().layout(
        section.name().to_owned(),
        FontId::proportional(theme::BODY),
        theme::text(),
        text_width,
    );
    let about = ui.painter().layout(
        section.about().to_owned(),
        FontId::proportional(theme::SMALL),
        theme::dim(),
        text_width,
    );
    let height = (name.size().y + 2.0 + about.size().y + 20.0).max(48.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, section.name()));
    let lit = response.hovered() || response.has_focus();
    let fill = if lit { theme::surface_hover() } else { theme::surface() };
    ui.painter().rect(
        rect,
        theme::CONTROL_RADIUS,
        fill,
        Stroke::new(1.0, theme::line()),
        egui::StrokeKind::Inside,
    );
    let top = rect.top() + (height - name.size().y - 2.0 - about.size().y) / 2.0;
    let below = top + name.size().y + 2.0;
    ui.painter().galley(Pos2::new(rect.left() + 14.0, top), name, theme::text());
    ui.painter().galley(Pos2::new(rect.left() + 14.0, below), about, theme::dim());
    let arrow =
        Rect::from_center_size(Pos2::new(rect.right() - 20.0, rect.center().y), Vec2::splat(12.0));
    super::icons::forward(ui.painter(), arrow, theme::dim());
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Size, smoothness and quality of the picture.
pub fn picture(
    ui: &mut Ui,
    settings: &mut Settings,
    native: Option<ScreenMode>,
    decodable: Decodable,
) {
    card(ui, "Size and smoothness", |ui| {
        let whose =
            if goes_across(settings.across()) { "all external screens'" } else { "this screen's" };
        let screen = native.map(|native| format!("{} × {}", native.width, native.height));
        let about = screen.as_ref().map_or_else(
            || format!("Native is {whose}."),
            |size| format!("Native is {whose}: {size}."),
        );
        row(ui, "Resolution", &about, LIST_WIDTH, |ui| {
            let shown = |size: Option<[u32; 2]>| match size {
                None => "Native".to_owned(),
                Some([width, height]) => resolution_name(width, height),
            };
            egui::ComboBox::from_id_salt("resolution")
                .width(LIST_WIDTH)
                .selected_text(shown(settings.resolution))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut settings.resolution, None, shown(None));
                    for size in RESOLUTIONS {
                        ui.selectable_value(
                            &mut settings.resolution,
                            Some(size),
                            shown(Some(size)),
                        );
                    }
                });
        });

        if settings.resolution.is_none() {
            // A monitor a phone is plugged into keeps a scale of its own.
            let plugged = crate::window::on_plugged_screen();
            let about = match settings.screen(native) {
                Some(mode) if settings.scale_here(plugged) != 100 => format!(
                    "Text and windows on the PC are larger, and the stream is {} × {}.",
                    mode.width, mode.height
                ),
                _ => {
                    "Text and windows on the PC are larger, with fewer pixels to stream.".to_owned()
                }
            };
            let about = if plugged {
                format!("{about} On this monitor only: the phone's own screen has its own.")
            } else {
                about
            };
            row(ui, "Scale", &about, LIST_WIDTH, |ui| {
                let scale_here = settings.scale_here_mut(plugged);
                egui::ComboBox::from_id_salt("scale")
                    .width(LIST_WIDTH)
                    .selected_text(format!("{scale_here}%"))
                    .show_ui(ui, |ui| {
                        for scale in SCALES {
                            ui.selectable_value(scale_here, scale, format!("{scale}%"));
                        }
                    });
            });
        }

        let about = native.map_or_else(
            || "Native is 60 FPS: this window does not know its screen's.".to_owned(),
            |native| format!("Native is {whose}: {} FPS.", native.refresh_hz),
        );
        row(ui, "Frame rate", &about, LIST_WIDTH, |ui| {
            let shown = |fps: Option<u32>| {
                fps.map_or_else(|| "Native".to_owned(), |fps| format!("{fps} FPS"))
            };
            egui::ComboBox::from_id_salt("frame rate")
                .width(LIST_WIDTH)
                .selected_text(shown(settings.frame_rate))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut settings.frame_rate, None, shown(None));
                    for fps in FRAME_RATES {
                        ui.selectable_value(&mut settings.frame_rate, Some(fps), shown(Some(fps)));
                    }
                });
        });

        if DESKTOP {
            let about = format!(
                "{} switches between the full screen and a window.",
                Shortcut::FullScreen.keys()
            );
            row(ui, "Full screen when a stream starts", &about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.full_screen, "Full screen when a stream starts");
            });
            if ACROSS {
                let about = across_about(&external_screens());
                row(ui, "Span all external screens", &about, SWITCH_WIDTH, |ui| {
                    let chosen = &mut settings.span_external_screens;
                    widgets::switch(ui, chosen, "Span all external screens");
                });
            }
            let about = "Shows whole pictures only. Off can win a few milliseconds. Counts from Leto's next start.";
            row(ui, "V-Sync", about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.vsync, "V-Sync");
            });
        }
    });
    card(ui, "Quality", |ui| {
        let automatic = settings.automatic_bitrate(native);
        let mut chosen_by_leto = settings.bitrate_kbps.is_none();
        let full = settings.automatic_full_colour_bitrate(native);
        let about = match full {
            Some(full) => format!(
                "For this resolution and frame rate, Leto asks for {} in full colour, and {} from \
                 a PC that does not send it.",
                megabits(full),
                megabits(automatic)
            ),
            None => {
                format!("Leto asks for {} for this resolution and frame rate.", megabits(automatic))
            }
        };
        row(ui, "Automatic bitrate", &about, SWITCH_WIDTH, |ui| {
            if widgets::switch(ui, &mut chosen_by_leto, "Automatic bitrate").changed() {
                settings.bitrate_kbps = (!chosen_by_leto).then_some(full.unwrap_or(automatic));
            }
        });
        if let Some(kbps) = &mut settings.bitrate_kbps {
            let about = if settings.adaptive_bitrate {
                "The most a stream gets. More is sharper and needs a faster network."
            } else {
                "More is sharper and needs a faster network."
            };
            row(ui, "Video bitrate", about, SLIDER_WIDTH, |ui| {
                // The rail, then the number, and the rail shows on a card.
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().slider_width = SLIDER_WIDTH - 130.0;
                    ui.visuals_mut().widgets.inactive.bg_fill = theme::ground();
                    let mut mbps = f64::from(*kbps) / 1000.0;
                    let range =
                        f64::from(BITRATES_KBPS.0) / 1000.0..=f64::from(BITRATES_KBPS.1) / 1000.0;
                    let slider = egui::Slider::new(&mut mbps, range)
                        .logarithmic(true)
                        .trailing_fill(true)
                        .fixed_decimals(1)
                        .suffix(" Mbit/s");
                    if ui.add(slider).changed() {
                        *kbps = ((mbps * 1000.0).round() as u32)
                            .clamp(BITRATES_KBPS.0, BITRATES_KBPS.1);
                    }
                });
            });
        }
        let about = "Follows the network (cable, Wi-Fi or mobile, its speed and how steady it is) \
                     to avoid cuts and stutters.";
        row(ui, "Adaptive bitrate", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.adaptive_bitrate, "Adaptive bitrate");
        });

        if FULL_COLOUR {
            let about = "Every pixel keeps its own colour, for sharp coloured text. Only from a PC \
                         shared by Leto itself. Takes more of the network and of both graphics \
                         cards. Counts from the next stream.";
            row(ui, "Full colour (4:4:4)", about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.full_colour, "Full colour (4:4:4)");
            });
        }

        if HDR {
            let about = "While this screen shows HDR, the PC is asked for it too. From a PC shared \
                         by Leto it takes an NVIDIA graphics card. Counts from the next stream.";
            row(ui, "HDR", about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.hdr, "HDR");
            });
        }

        // A browser decodes as it sees fit, and gets H.264 from the bridge.
        if DESKTOP {
            decoding(ui, settings, decodable);
        }
    });
}

/// When the PC and Leto are quiet. Where the sound plays is chosen above
/// these, on the card of `devices`.
pub fn sound(ui: &mut Ui, settings: &mut Settings) {
    // The page of a browser plays two channels.
    if cfg!(not(target_arch = "wasm32")) {
        card(ui, "Speakers", |ui| {
            // Only there does Leto know how many speakers an output has.
            let automatic = if cfg!(any(windows, target_os = "macos")) {
                "Automatic asks the PC for as many speakers as the sound output here has."
            } else {
                "Automatic is stereo here."
            };
            let about = format!(
                "{automatic} Surround sound is mixed down where there are fewer. Counts from the \
                 next stream."
            );
            row(ui, "Surround sound", &about, LIST_WIDTH, |ui| {
                let shown =
                    |sound: Option<SoundLayout>| sound.map_or("Automatic", SoundLayout::name);
                egui::ComboBox::from_id_salt("speakers of the stream")
                    .width(LIST_WIDTH)
                    .selected_text(shown(settings.sound))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut settings.sound, None, shown(None));
                        for layout in SoundLayout::ALL {
                            let layout = Some(layout);
                            ui.selectable_value(&mut settings.sound, layout, shown(layout));
                        }
                    });
            });
        });
    }
    card(ui, "Quiet", |ui| {
        let about = "The sound plays on this device only.";
        row(ui, "Mute the PC's speakers", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.mute_pc, "Mute the PC's speakers");
        });
        let about = "Leto is silent while another window is in front.";
        row(ui, "Mute Leto in the background", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.mute_in_background, "Mute Leto in the background");
        });
    });
}

/// How this device's keyboard and mouse act on the PC, and the shortcuts
/// a stream knows.
pub fn keyboard(ui: &mut Ui, settings: &mut Settings) {
    card(ui, "Keyboard and mouse", |ui| {
        if DESKTOP {
            let about = format!(
                "The Windows key, Alt+Tab and the system's other shortcuts go to the PC. {} takes them back.",
                Shortcut::Release.keys()
            );
            row(ui, "Capture system shortcuts", &about, LIST_WIDTH, |ui| {
                egui::ComboBox::from_id_salt("capture")
                    .width(LIST_WIDTH)
                    .selected_text(settings.capture_shortcuts.name())
                    .show_ui(ui, |ui| {
                        for capture in Capture::ALL {
                            ui.selectable_value(
                                &mut settings.capture_shortcuts,
                                capture,
                                capture.name(),
                            );
                        }
                    });
            });
        }
        // A phone has no pointer of its own to show: the PC keeps drawing its
        // own there, and there is nothing to choose.
        if HAS_POINTER {
            let about = format!(
                "The pointer moves here at once and the PC stops drawing its own. It keeps the \
                 shape of an arrow. Off, the PC draws its pointer in the picture. {} switches \
                 during a stream.",
                Shortcut::Pointer.keys()
            );
            row(ui, "This device's pointer", &about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.local_pointer, "This device's pointer");
            });
        }
        let about = "The left button clicks right on the PC, and the right one left.";
        row(ui, "Swap the mouse buttons", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.swap_mouse_buttons, "Swap the mouse buttons");
        });
        row(
            ui,
            "Reverse scrolling",
            "The wheel scrolls the other way on the PC.",
            SWITCH_WIDTH,
            |ui| {
                widgets::switch(ui, &mut settings.reverse_scroll, "Reverse scrolling");
            },
        );
        // Only Windows' touchpads are read.
        if cfg!(windows) {
            let about = "Pinching zooms on the PC, and three or four fingers swiping or tapping \
                         do there what they do on Windows. Turn this device's own three- and \
                         four-finger gestures off in its touchpad settings, or they act here too.";
            row(ui, "Touchpad gestures", about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.touchpad_gestures, "Touchpad gestures");
            });
            if ui.link("Touchpad settings of this device").clicked() {
                leto_system::touchpad::open_settings();
            }
        }
        let about = format!(
            "How far the PC's pointer goes for what the mouse moves, with the game mouse ({}).",
            Shortcut::GameMouse.keys()
        );
        row(ui, "Game mouse speed", &about, SLIDER_WIDTH, |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().slider_width = SLIDER_WIDTH - 130.0;
                ui.visuals_mut().widgets.inactive.bg_fill = theme::ground();
                let slider = egui::Slider::new(
                    &mut settings.game_mouse_speed,
                    MOUSE_SPEEDS.0..=MOUSE_SPEEDS.1,
                )
                .logarithmic(true)
                .trailing_fill(true)
                .suffix(" %");
                ui.add(slider);
            });
        });
    });
    card(ui, "Shortcuts during a stream", |ui| {
        let shortcuts = [
            ("Leave the stream", Shortcut::Leave),
            ("Full screen, or a window", Shortcut::FullScreen),
            ("Give the keyboard and mouse back, or take them again", Shortcut::Release),
            ("The game mouse, or the pointer", Shortcut::GameMouse),
            ("This device's pointer, or the PC's", Shortcut::Pointer),
            ("Statistics", Shortcut::Statistics),
            ("Microphone on or off", Shortcut::Microphone),
            ("Camera on or off", Shortcut::Camera),
        ];
        for (name, shortcut) in shortcuts {
            let size = vec2(ui.available_width(), 28.0);
            ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                let keys = RichText::new(shortcut.keys()).monospace().color(theme::text());
                let keys_width = 150.0;
                let name_width = (ui.available_width() - keys_width - GAP).max(80.0);
                ui.allocate_ui_with_layout(
                    vec2(name_width, 28.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_width(name_width);
                        ui.add(egui::Label::new(name).truncate());
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(keys));
            });
        }
    });
}

pub fn gamepads(ui: &mut Ui, settings: &mut Settings) {
    card(ui, "Buttons", |ui| {
        let about = "For gamepads that have A on the right and B at the bottom.";
        row(ui, "Swap A and B, X and Y", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.swap_gamepad_buttons, "Swap A and B, X and Y");
        });
    });
}

/// What Leto asks of the PC a stream comes from.
pub fn remote_pc(ui: &mut Ui, settings: &mut Settings) {
    card(ui, "On the PC", |ui| {
        let about = "A PC that can makes a screen with the stream's resolution and frame rate. One shared by \
                     Leto shows its own screen, and makes one by itself when it has none.";
        row(ui, "A screen of its own on the PC", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.virtual_display, "A screen of its own on the PC");
        });
        let about = "The PC may change a game's settings to suit the stream.";
        row(ui, "Optimize game settings", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.optimize_games, "Optimize game settings");
        });
        let about = "Leaving a stream closes its app on the PC, instead of leaving it running.";
        row(ui, "Quit the app when leaving", about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.quit_on_leave, "Quit the app when leaving");
        });
        // A browser page cannot read the clipboard when it likes.
        if cfg!(not(target_arch = "wasm32")) {
            let about = "What you copy here can be pasted on the PC, and what you copy on the \
                         PC can be pasted here. Text only, and as far as the PC allows this device.";
            row(ui, "Share the clipboard", about, SWITCH_WIDTH, |ui| {
                widgets::switch(ui, &mut settings.share_clipboard, "Share the clipboard");
            });
        }
    });
}

/// Leto's own WireGuard tunnel.
pub fn tunnel(ui: &mut Ui, form: &mut TunnelForm) -> Option<tunnel::Asked> {
    let mut asked = None;
    card(ui, "Tunnel", |ui| asked = tunnel::show(ui, form));
    asked
}

pub fn appearance(ui: &mut Ui, settings: &mut Settings) {
    card(ui, "Look", |ui| {
        let about = "System follows this device's light or dark setting. A stream is always dark.";
        row(ui, "Theme", about, LIST_WIDTH, |ui| {
            egui::ComboBox::from_id_salt("look")
                .width(LIST_WIDTH)
                .selected_text(settings.look.name())
                .show_ui(ui, |ui| {
                    for look in Look::ALL {
                        ui.selectable_value(&mut settings.look, look, look.name());
                    }
                });
        });
    });
}

pub fn advanced(ui: &mut Ui, settings: &mut Settings) {
    card(ui, "Statistics", |ui| {
        let about = format!("{} shows or hides them during a stream.", Shortcut::Statistics.keys());
        row(ui, "Statistics from the start", &about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, &mut settings.statistics, "Statistics from the start");
        });
    });
    card(ui, "Defaults", |ui| {
        let defaults = settings.defaults();
        let changed = *settings != defaults;
        let about = "Every setting as Leto comes, but the camera, microphone and sound output \
                     chosen, and the sharing of this PC.";
        row(ui, "Restore the defaults", about, LIST_WIDTH, |ui| {
            let reset =
                ui.add_enabled_ui(changed, |ui| widgets::quiet_button(ui, "Restore the defaults"));
            if reset.inner.clicked() {
                *settings = defaults;
            }
        });
    });
}

/// Who decodes the pictures, and in which codec.
fn decoding(ui: &mut Ui, settings: &mut Settings, decodable: Decodable) {
    let about = "Automatic decodes on the graphics card when it can. Software leaves it to the \
                 processor, which takes more of it.";
    row(ui, "Video decoder", about, LIST_WIDTH, |ui| {
        egui::ComboBox::from_id_salt("decoder")
            .width(LIST_WIDTH)
            .selected_text(settings.decoder.name())
            .show_ui(ui, |ui| {
                for decoder in Decoder::ALL {
                    ui.selectable_value(&mut settings.decoder, decoder, decoder.name());
                }
            });
    });
    row(ui, "Video codec", &codec_about(decodable), LIST_WIDTH, |ui| {
        egui::ComboBox::from_id_salt("codec")
            .width(LIST_WIDTH)
            .selected_text(codec_name(settings.codec))
            .show_ui(ui, |ui| {
                for codec in CODECS {
                    let decodes = codec.is_none_or(|codec| decodable.any.contains(codec));
                    let choice = ui.add_enabled_ui(decodes, |ui| {
                        ui.selectable_value(&mut settings.codec, codec, codec_name(codec))
                    });
                    choice.inner.on_disabled_hover_text("This device does not decode it.");
                }
            });
    });
}

/// What the automatic codec is on this device.
fn codec_about(decodable: Decodable) -> String {
    let better: Vec<_> = decodable
        .hardware
        .best_first()
        .filter(|codec| *codec != Codec::H264)
        .map(Codec::name)
        .collect();
    if better.is_empty() {
        "Automatic is H.264: the graphics card here decodes neither AV1 nor H.265 for Leto."
            .to_owned()
    } else {
        format!(
            "Automatic asks the PC for {}, which the graphics card decodes, or else H.264.",
            better.join(" or ")
        )
    }
}

/// A picture size as people know it.
fn resolution_name(width: u32, height: u32) -> String {
    let short = match [width, height] {
        [1280, 720] => " (720p)",
        [1920, 1080] => " (1080p)",
        [2560, 1440] => " (1440p)",
        [3840, 2160] => " (4K)",
        _ => "",
    };
    format!("{width} × {height}{short}")
}

fn megabits(kbps: u32) -> String {
    let mbps = f64::from(kbps) / 1000.0;
    if mbps.fract() == 0.0 { format!("{mbps:.0} Mbit/s") } else { format!("{mbps:.1} Mbit/s") }
}

/// A group of settings, under its name.
pub(super) fn card(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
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

/// One setting: its name and what it does, with the control that changes it
/// on the right, or under them in a narrow window.
pub(crate) fn row(
    ui: &mut Ui,
    name: &str,
    about: &str,
    control_width: f32,
    control: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width();
    let beside = width >= SIDE_BY_SIDE;
    let text_width = if beside { (width - control_width - GAP).max(80.0) } else { width };
    let name = ui.painter().layout(
        name.to_owned(),
        FontId::proportional(theme::BODY),
        theme::text(),
        text_width,
    );
    let about = ui.painter().layout(
        about.to_owned(),
        FontId::proportional(theme::SMALL),
        theme::dim(),
        text_width,
    );
    let text_height = name.size().y + 2.0 + about.size().y;
    let height = if beside { text_height.max(CONTROL_HEIGHT) } else { text_height };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let top = rect.top() + (height - text_height) / 2.0;
    let below = top + name.size().y + 2.0;
    ui.painter().galley(Pos2::new(rect.left(), top), name, theme::text());
    ui.painter().galley(Pos2::new(rect.left(), below), about, theme::dim());

    let place = if beside {
        Rect::from_min_size(
            Pos2::new(rect.right() - control_width, rect.center().y - CONTROL_HEIGHT / 2.0),
            vec2(control_width, CONTROL_HEIGHT),
        )
    } else {
        ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::hover()).0
    };
    // The row took its room already: the control goes in it.
    let layout = if beside {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let mut inside = ui.new_child(UiBuilder::new().max_rect(place).layout(layout));
    control(&mut inside);
    ui.add_space(4.0);
}

/// What the switch that has a stream go across the external screens would
/// do with those there are now.
fn across_about(screens: &Result<Span, Unspannable>) -> String {
    match screens {
        Ok(Span { area, refresh_hz, screens }) => format!(
            "A stream opens without borders over your {} external screens as one: {} × {} at {} \
             FPS.",
            screens.len(),
            area.width,
            area.height,
            refresh_hz
        ),
        Err(Unspannable::TooFew) => "A stream opens without borders over all your external \
                                     screens as one. It takes two or more: until then, nothing \
                                     changes."
            .to_owned(),
        Err(why) => format!("Not possible now, so a stream fills one screen: {why}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_for_several_screens_says_what_it_would_do() {
        assert!(across_about(&Err(Unspannable::TooFew)).contains("two or more"));
        let uneven = across_about(&Err(Unspannable::Sizes));
        assert!(uneven.contains("fills one screen") && uneven.contains("differ in size"));
        let span = Span {
            area: leto_system::span::Area { left: -1920, top: 0, width: 3840, height: 1080 },
            refresh_hz: 120,
            screens: Vec::new(),
        };
        assert!(across_about(&Ok(span)).contains("3840 × 1080 at 120 FPS"));
    }

    #[test]
    fn the_automatic_codec_is_said_as_it_is_here() {
        use leto_core::engine::Codecs;
        let card = Codecs::of(Codec::Av1).with(Codec::H265).with(Codec::H264);
        let decodable = Decodable { hardware: card, any: card };
        assert_eq!(
            codec_about(decodable),
            "Automatic asks the PC for AV1 or H.265, which the graphics card decodes, or else H.264."
        );
        assert!(codec_about(Decodable::SOFTWARE).starts_with("Automatic is H.264"));
    }

    #[test]
    fn sizes_and_rates_are_named_as_people_know_them() {
        assert_eq!(resolution_name(3840, 2160), "3840 × 2160 (4K)");
        assert_eq!(resolution_name(1920, 1200), "1920 × 1200");
        assert_eq!(megabits(20_000), "20 Mbit/s");
        assert_eq!(megabits(15_500), "15.5 Mbit/s");
    }

    /// Every section fits a window as narrow as Leto's smallest, and as
    /// wide as a large one, without a panic, and drawing it changes no
    /// setting. A narrow window shows the list of sections first.
    #[test]
    fn every_section_draws_in_a_narrow_window_and_a_wide_one() {
        let offered = Offered { tunnel: true, this_pc: true, updates: true };
        let sections: Vec<Section> =
            offered.groups().into_iter().flat_map(|(_, sections)| sections).collect();
        assert_eq!(sections.len(), 13);
        for width in [480.0, 1400.0] {
            for at in std::iter::once(None).chain(sections.iter().copied().map(Some)) {
                let ctx = egui::Context::default();
                let mut settings = Settings { bitrate_kbps: Some(30_000), ..Settings::default() };
                let before = settings.clone();
                let native = Some(ScreenMode { width: 2560, height: 1440, refresh_hz: 144 });
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 900.0))),
                    ..Default::default()
                };
                let mut form = TunnelForm::default();
                let mut asked = None;
                let mut drawn = None;
                let mut chosen = at;
                let mut output = ctx.run_ui(input, |ui| {
                    asked = Some(show(ui, &mut chosen, offered, "PCs", |ui, section| {
                        drawn = Some(section);
                        match section {
                            Section::Picture => {
                                picture(ui, &mut settings, native, Decodable::SOFTWARE);
                            }
                            Section::Sound => sound(ui, &mut settings),
                            Section::Keyboard => keyboard(ui, &mut settings),
                            Section::Gamepads => gamepads(ui, &mut settings),
                            Section::RemotePc => remote_pc(ui, &mut settings),
                            Section::Tunnel => assert_eq!(tunnel(ui, &mut form), None),
                            Section::Appearance => appearance(ui, &mut settings),
                            Section::Advanced => advanced(ui, &mut settings),
                            // Drawn by the app, with what it holds.
                            Section::Devices
                            | Section::Sharing
                            | Section::Apps
                            | Section::Received
                            | Section::Updates => {}
                        }
                    }));
                });
                // Nothing draws the frame: its textures go nowhere.
                output.textures_delta.clear();
                assert_eq!(asked, Some(Asked::default()));
                assert_eq!(chosen, at);
                assert_eq!(settings, before);
                let beside = width >= SIDE_LIST;
                assert_eq!(drawn, at.or(beside.then_some(Section::FIRST)), "{width} {at:?}");
            }
        }
    }

    #[test]
    fn a_device_lists_only_the_sections_it_has() {
        let phone = Offered { tunnel: true, this_pc: false, updates: true };
        assert!(!phone.has(Section::Sharing) && !phone.has(Section::Apps));
        let browser = Offered::default();
        assert!(!browser.has(Section::Tunnel) && !browser.has(Section::Updates));
        // A section that is gone, as the tunnel in a browser, opens the first.
        assert_eq!(shown(Some(Section::Tunnel), browser, true), Some(Section::FIRST));
        assert_eq!(shown(Some(Section::Tunnel), browser, false), None);
        assert_eq!(shown(Some(Section::Sound), browser, false), Some(Section::Sound));
    }
}
