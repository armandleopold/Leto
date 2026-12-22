//! The first screen: the PCs Leto knows, and how to add one.

use egui::{
    Align, CursorIcon, Key, Layout, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use leto_core::model::{HostId, HostSummary, Reachability, Way, join_address};

use super::{icons, scan, widgets};
use crate::{settings::ClientIcon, state::State, theme};

const CARD_HEIGHT: f32 = 150.0;
const CARD_MIN_WIDTH: f32 = 236.0;
const GAP: f32 = 16.0;

/// What the person did to a card.
enum Chosen {
    Open(HostId),
    /// The card of the PC Leto runs on.
    ThisPc,
    Forget(HostId),
    Add,
    /// The card of a device that reaches this PC, or the one that pairs
    /// one more.
    Client(Opened),
}

/// The name of the screen where this PC is shared, and of its button.
pub const THIS_PC: &str = "This PC";

/// Another screen the person asked for, from the header or from a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Settings,
    /// The settings, at the section that tries the camera and microphone.
    Devices,
    /// The screen where this PC is shared.
    ThisPc,
    /// A page about the devices that reach this PC.
    Client(Opened),
}

/// A page about the devices that reach this PC. Only a computer has such
/// devices: a phone and a browser open none of these pages.
#[cfg_attr(any(target_arch = "wasm32", target_os = "android"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// The page of one device Apollo is paired with, by what Apollo knows
    /// it by.
    Client(String),
    /// The page of one device paired with Leto itself, where Leto streams
    /// this PC with no Apollo, by what Leto knows it by.
    Own(String),
    /// The page that pairs one more, with Leto itself or with Apollo.
    Pairing,
}

/// A device that reaches this PC, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    /// The page its card opens.
    pub opens: Opened,
    pub name: String,
    pub icon: ClientIcon,
    /// What it is doing at this moment, when it does anything.
    pub doing: Option<String>,
    /// What it may do, in a few words.
    pub may: String,
}

/// What the list knows of the device Leto runs on.
#[derive(Debug, Clone, Copy, Default)]
pub struct ThisPc<'a> {
    /// The PCs of the list that are this very one: nobody streams a PC to
    /// itself, so their card leads to sharing and not to pairing.
    pub own: &'a [HostId],
    /// It is shared at this moment.
    pub shared: bool,
    /// The PC of the list that is this one as Leto streams it itself,
    /// while it does: its card says so.
    pub streamed: Option<&'a HostId>,
    /// The devices that reach it, each with a card under the PCs. `None`
    /// while it is neither shared nor streamed by Leto itself: nothing is
    /// known of them then.
    pub clients: Option<&'a [Client]>,
}

/// Returns the screen the person asked for, if any.
pub fn show(ui: &mut Ui, state: &mut State, this_pc: ThisPc<'_>, now: f64) -> Option<Asked> {
    let mut settings = header(ui, state, now);
    ui.add_space(14.0);

    if let Some(notice) = &state.notice {
        widgets::note(ui, notice);
        ui.add_space(6.0);
    }

    let chosen = if state.hosts.is_empty() && !state.add.open {
        nothing_found(ui, state, now);
        None
    } else {
        let chosen = cards(ui, &state.hosts, &state.waking, state.add.open, this_pc);
        if state.add.open {
            add_form(ui, state);
        }
        chosen
    };
    let chosen = match this_pc.clients {
        Some(clients) => chosen.or(registered(ui, clients)),
        None => chosen,
    };

    match chosen {
        Some(Chosen::Open(id)) => state.open(&id, now),
        Some(Chosen::Forget(id)) => state.forget(&id),
        Some(Chosen::Add) => state.open_add_form(),
        Some(Chosen::ThisPc) => settings = settings.or(Some(Asked::ThisPc)),
        Some(Chosen::Client(opened)) => settings = settings.or(Some(Asked::Client(opened))),
        None => {}
    }
    settings
}

/// The title, and on its right what is about this device and not one PC:
/// the settings, the camera and microphone, and searching again. Returns the
/// screen the person asked for.
fn header(ui: &mut Ui, state: &mut State, now: f64) -> Option<Asked> {
    if ui.available_width() < NARROW {
        // A phone held upright: the buttons go on a line of their own.
        let settings = ui
            .allocate_ui_with_layout(
                vec2(ui.available_width(), 36.0),
                Layout::right_to_left(Align::Center),
                |ui| header_buttons(ui, state, now),
            )
            .inner;
        titles(ui, state);
        settings
    } else {
        ui.horizontal(|ui| {
            titles(ui, state);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                header_buttons(ui, state, now)
            })
            .inner
        })
        .inner
    }
}

/// The title of the list of PCs and the line under it.
fn titles(ui: &mut Ui, state: &State) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        widgets::title(ui, "Your PCs");
        if state.searching && state.search_asked {
            widgets::waiting(ui, "Looking on your network…");
        } else {
            let line = match state.hosts.len() {
                0 => "PCs shared by Leto, Apollo or Sunshine show up here.".to_owned(),
                1 => "1 PC".to_owned(),
                count => format!("{count} PCs"),
            };
            ui.add(egui::Label::new(widgets::dim(line)).wrap());
        }
    });
}

/// The buttons of the header, from the right. Returns the screen that was
/// asked for.
fn header_buttons(ui: &mut Ui, state: &mut State, now: f64) -> Option<Asked> {
    let again = ui.add_enabled_ui(!state.searching, |ui| {
        widgets::icon_button(ui, icons::refresh, "Search again")
    });
    if again.inner.clicked() {
        state.search_by_hand(now);
    }
    // Everything is in the settings. The camera's button opens them where
    // the camera and the microphone are tried, as it did their own page.
    let devices = widgets::icon_button(ui, icons::camera, super::devices::NAME).clicked();
    if widgets::icon_button(ui, icons::gear, "Settings").clicked() {
        Some(Asked::Settings)
    } else {
        devices.then_some(Asked::Devices)
    }
}

/// Below this width, in points, the header puts its buttons above the
/// titles rather than beside them.
const NARROW: f32 = 520.0;

/// The grid of PCs, ending with the card that adds one.
fn cards(
    ui: &mut Ui,
    hosts: &[HostSummary],
    waking: &[HostId],
    adding: bool,
    this_pc: ThisPc<'_>,
) -> Option<Chosen> {
    let (columns, size) = grid(ui);

    let mut chosen = None;
    let mut slots: Vec<Option<&HostSummary>> = hosts.iter().map(Some).collect();
    if !adding {
        slots.push(None);
    }
    for (index, row) in slots.chunks(columns).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (column, slot) in row.iter().enumerate() {
                // A gamepad starts from the first card.
                let first = index == 0 && column == 0;
                let clicked = match slot {
                    Some(host) if this_pc.own.contains(&host.id) => {
                        let how = if this_pc.streamed == Some(&host.id) {
                            Own::Streamed
                        } else if this_pc.shared {
                            Own::Shared
                        } else {
                            Own::NotShared
                        };
                        own_card(ui, host, how, size, first).then_some(Chosen::ThisPc)
                    }
                    Some(host) => host_card(ui, host, waking.contains(&host.id), size, first),
                    None => add_card(ui, size, first, "Add a PC", "by its address")
                        .then_some(Chosen::Add),
                };
                chosen = chosen.take().or(clicked);
            }
        });
        ui.add_space(GAP - ui.spacing().item_spacing.y);
    }
    chosen
}

fn host_card(
    ui: &mut Ui,
    host: &HostSummary,
    waking: bool,
    size: Vec2,
    first: bool,
) -> Option<Chosen> {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let started = first && widgets::first_choice(ui, &response);
    let (dot, state_text) = status(host, waking);
    // How it is reached, once it answered: what an offline PC was reached
    // through may no longer be the way.
    let way = host.way();
    let badge = match way {
        _ if host.reachability != Reachability::Online => None,
        Way::WireGuard(_) => Some(Badge::WireGuard),
        Way::Lan(_) => Some(Badge::Lan),
        Way::Other(_) => None,
    };
    response.widget_info(|| {
        let through = badge.map_or(String::new(), |badge| format!(", {}", badge.name()));
        WidgetInfo::labeled(Role::Button, true, format!("{}{through}, {state_text}", host.name))
    });
    let offline = host.reachability == Reachability::Offline;
    let lit = response.hovered() || response.has_focus();

    let painter = ui.painter();
    let fill = if lit { theme::surface_hover() } else { theme::surface() };
    let border = if lit { theme::sun().gamma_multiply(0.7) } else { theme::line() };
    painter.rect(rect, theme::CARD_RADIUS, fill, Stroke::new(1.0, border), StrokeKind::Inside);

    let ink = if offline { theme::dim() } else { theme::text() };
    let tile = Rect::from_min_size(rect.min + vec2(16.0, 16.0), Vec2::splat(42.0));
    painter.rect_filled(tile, theme::CONTROL_RADIUS, theme::ground());
    icons::monitor(painter, tile.shrink(10.0), if offline { theme::dim() } else { theme::sun() });

    let text_width = size.x - 32.0;
    widgets::line(painter, rect.min + vec2(16.0, 70.0), &host.name, 19.0, ink, text_width);

    let dot_center = rect.min + vec2(21.0, 109.0);
    match dot {
        Dot::Full(color) => {
            painter.circle_filled(dot_center, 4.0, color);
        }
        Dot::Hollow => {
            painter.circle_stroke(dot_center, 3.5, Stroke::new(1.5, theme::dim()));
        }
    }
    let state_pos = rect.min + vec2(33.0, 100.0);
    widgets::line(painter, state_pos, state_text, theme::SMALL + 0.5, ink, text_width - 17.0);

    // Through Leto's own tunnel, the PC's address inside it when Leto
    // knows it; else where the tunnel led, as the PC's address at home.
    let address = match way {
        Way::WireGuard(address) | Way::Lan(address) | Way::Other(address) => address,
    };
    let detail = format!("{} · {}", host.kind.name(), shown_address(address, host.port));
    let detail_pos = rect.min + vec2(16.0, 122.0);
    // The way it is reached, right after the address.
    let badge_width = badge.map_or(0.0, |badge| badge.width(painter) + BADGE_GAP);
    let detail_size = theme::SMALL - 0.5;
    let shown = widgets::line(
        painter,
        detail_pos,
        &detail,
        detail_size,
        theme::dim(),
        text_width - badge_width,
    );
    if let Some(badge) = badge {
        badge.draw(ui, pos2(shown.right() + BADGE_GAP, shown.center().y));
    }

    // On top of the card, so that it takes its own clicks.
    let menu_rect =
        Rect::from_min_size(pos2(rect.right() - 46.0, rect.top() + 10.0), Vec2::splat(36.0));
    let menu_id = response.id.with("more");
    let menu = widgets::icon_button_at(ui, menu_rect, menu_id, icons::more, "More");
    let mut forget = false;
    egui::Popup::menu(&menu).show(|ui| {
        ui.set_min_width(170.0);
        forget = ui.button("Forget this PC").clicked();
    });

    if forget {
        Some(Chosen::Forget(host.id.clone()))
    } else if response.on_hover_cursor(CursorIcon::PointingHand).clicked() || started {
        Some(Chosen::Open(host.id.clone()))
    } else {
        None
    }
}

/// What the card of the PC Leto runs on says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Own {
    /// The Apollo or the Sunshine of this PC, with Leto beside it.
    Shared,
    /// The same, with no Leto beside it.
    NotShared,
    /// This PC as Leto streams it itself.
    Streamed,
}

/// The card of the PC Leto runs on: it is not streamed to itself, it is
/// shared. Returns whether it was clicked.
fn own_card(ui: &mut Ui, host: &HostSummary, how: Own, size: Vec2, first: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let started = first && widgets::first_choice(ui, &response);
    let shared = how != Own::NotShared;
    let state_text = match how {
        Own::Shared => "Shared with your devices",
        Own::NotShared => "Not shared",
        Own::Streamed => "Streamed by Leto itself",
    };
    response.widget_info(|| {
        WidgetInfo::labeled(Role::Button, true, format!("{}, {THIS_PC}, {state_text}", host.name))
    });
    let lit = response.hovered() || response.has_focus();

    let painter = ui.painter();
    let fill = if lit { theme::surface_hover() } else { theme::surface() };
    let border = if lit { theme::sun().gamma_multiply(0.7) } else { theme::line() };
    painter.rect(rect, theme::CARD_RADIUS, fill, Stroke::new(1.0, border), StrokeKind::Inside);

    let tile = Rect::from_min_size(rect.min + vec2(16.0, 16.0), Vec2::splat(42.0));
    painter.rect_filled(tile, theme::CONTROL_RADIUS, theme::sun());
    icons::home(painter, tile.shrink(10.0), theme::on_sun());

    let text_width = size.x - 32.0;
    widgets::line(
        painter,
        rect.min + vec2(16.0, 70.0),
        &host.name,
        19.0,
        theme::text(),
        text_width,
    );

    let dot_center = rect.min + vec2(21.0, 109.0);
    if shared {
        painter.circle_filled(dot_center, 4.0, theme::ready());
    } else {
        painter.circle_stroke(dot_center, 3.5, Stroke::new(1.5, theme::dim()));
    }
    let state_pos = rect.min + vec2(33.0, 100.0);
    let size = theme::SMALL + 0.5;
    widgets::line(painter, state_pos, state_text, size, theme::text(), text_width - 17.0);

    // A device takes Leto's own host for a Sunshine, which it speaks as.
    let kind = if how == Own::Streamed { "Leto" } else { host.kind.name() };
    let detail = format!("{THIS_PC} · {kind}");
    let detail_pos = rect.min + vec2(16.0, 122.0);
    widgets::line(painter, detail_pos, &detail, theme::SMALL - 0.5, theme::dim(), text_width);

    response.on_hover_cursor(CursorIcon::PointingHand).clicked() || started
}

/// The devices that reach this PC, each with its card, ending with the
/// card that pairs one more.
fn registered(ui: &mut Ui, clients: &[Client]) -> Option<Chosen> {
    ui.add_space(12.0);
    ui.label(RichText::new("Registered clients").size(21.0).color(theme::text()));
    let line = match clients.len() {
        0 => "The devices paired with this PC show up here.".to_owned(),
        1 => "1 device reaches this PC".to_owned(),
        count => format!("{count} devices reach this PC"),
    };
    ui.add(egui::Label::new(widgets::dim(line)).wrap());
    ui.add_space(8.0);

    let (columns, size) = grid(ui);
    let mut chosen = None;
    let mut slots: Vec<Option<&Client>> = clients.iter().map(Some).collect();
    slots.push(None);
    for row in slots.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for slot in row {
                let opened = match slot {
                    Some(client) => client_card(ui, client, size).then(|| client.opens.clone()),
                    None => add_card(ui, size, false, "Pair a device", "by its PIN or a QR code")
                        .then_some(Opened::Pairing),
                };
                chosen = chosen.take().or(opened.map(Chosen::Client));
            }
        });
        ui.add_space(GAP - ui.spacing().item_spacing.y);
    }
    chosen
}

/// The card of a device that reaches this PC. Returns whether it was
/// clicked.
fn client_card(ui: &mut Ui, client: &Client, size: Vec2) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let name = if client.name.is_empty() { "A device" } else { &client.name };
    let state_text = client.doing.as_deref().unwrap_or("Paired");
    response.widget_info(|| {
        let said = format!("{name}, {}, {state_text}", client.icon.name());
        WidgetInfo::labeled(Role::Button, true, said)
    });
    let lit = response.hovered() || response.has_focus();

    let painter = ui.painter();
    let fill = if lit { theme::surface_hover() } else { theme::surface() };
    let border = if lit { theme::sun().gamma_multiply(0.7) } else { theme::line() };
    painter.rect(rect, theme::CARD_RADIUS, fill, Stroke::new(1.0, border), StrokeKind::Inside);

    let tile = Rect::from_min_size(rect.min + vec2(16.0, 16.0), Vec2::splat(42.0));
    painter.rect_filled(tile, theme::CONTROL_RADIUS, theme::ground());
    icons::client(client.icon)(painter, tile.shrink(10.0), theme::sun());

    let text_width = size.x - 32.0;
    widgets::line(painter, rect.min + vec2(16.0, 70.0), name, 19.0, theme::text(), text_width);

    let dot_center = rect.min + vec2(21.0, 109.0);
    if client.doing.is_some() {
        painter.circle_filled(dot_center, 4.0, theme::ready());
    } else {
        painter.circle_stroke(dot_center, 3.5, Stroke::new(1.5, theme::dim()));
    }
    let state_pos = rect.min + vec2(33.0, 100.0);
    let state_size = theme::SMALL + 0.5;
    widgets::line(painter, state_pos, state_text, state_size, theme::text(), text_width - 17.0);

    let detail_pos = rect.min + vec2(16.0, 122.0);
    widgets::line(painter, detail_pos, &client.may, theme::SMALL - 0.5, theme::dim(), text_width);

    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// How many cards fit a row, and the size of each.
fn grid(ui: &Ui) -> (usize, Vec2) {
    let available = ui.available_width();
    let columns = (((available + GAP) / (CARD_MIN_WIDTH + GAP)).floor() as usize).clamp(1, 4);
    let width = (available - GAP * (columns as f32 - 1.0)) / columns as f32;
    (columns, vec2(width, CARD_HEIGHT))
}

/// A card that adds something: `name` is what, `hint` how.
fn add_card(ui: &mut Ui, size: Vec2, first: bool, name: &str, hint: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let started = first && widgets::first_choice(ui, &response);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let lit = response.hovered() || response.has_focus();
    let painter = ui.painter();
    let border = if lit { theme::sun().gamma_multiply(0.7) } else { theme::line() };
    let fill = if lit { theme::surface() } else { theme::ground() };
    painter.rect(rect, theme::CARD_RADIUS, fill, Stroke::new(1.0, border), StrokeKind::Inside);

    let center = rect.center();
    let icon = Rect::from_center_size(center - vec2(0.0, 22.0), Vec2::splat(22.0));
    icons::plus(painter, icon, if lit { theme::sun() } else { theme::dim() });
    let font = egui::FontId::proportional(theme::BODY);
    painter.text(center + vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, name, font, theme::text());
    let font = egui::FontId::proportional(theme::SMALL - 0.5);
    painter.text(center + vec2(0.0, 33.0), egui::Align2::CENTER_CENTER, hint, font, theme::dim());

    response.on_hover_cursor(CursorIcon::PointingHand).clicked() || started
}

/// Shown instead of the grid when there is no PC at all.
fn nothing_found(ui: &mut Ui, state: &mut State, now: f64) {
    ui.add_space((ui.available_height() * 0.16).clamp(16.0, 120.0));
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        icons::monitor(ui.painter(), rect, theme::line());
        ui.add_space(6.0);

        if !state.searched {
            ui.label(RichText::new("Looking for your PC…").size(20.0));
            ui.label(widgets::dim("This takes a couple of seconds."));
            return;
        }

        ui.label(RichText::new("No PC found yet").size(20.0));
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width().min(440.0));
            let advice = if state.network_searched {
                "Leto finds PCs that run Leto, Apollo or Sunshine on the same network as this device. \
                 Check that yours is on, or add it by its address."
            } else {
                "Leto could not search the network from this device. You can still add your PC \
                 by its address."
            };
            ui.add(egui::Label::new(widgets::dim(advice)).wrap().halign(Align::Center));
        });
        ui.add_space(10.0);

        // Two buttons side by side, centred as a pair.
        let width = 150.0 * 2.0 + 10.0;
        ui.allocate_ui_with_layout(vec2(width, 40.0), Layout::left_to_right(Align::Center), |ui| {
            let add = ui.add_sized([150.0, 40.0], widgets::primary("Add a PC"));
            if add.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                state.open_add_form();
            }
            ui.add_enabled_ui(!state.searching, |ui| {
                let again = ui.add_sized([150.0, 40.0], widgets::quiet("Search again"));
                if again.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    state.search_by_hand(now);
                }
            });
        });
    });
}

fn add_form(ui: &mut Ui, state: &mut State) {
    egui::Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::line()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            take_dropped(ui, state);
            if state.add.scanning {
                scan_form(ui, state);
                return;
            }
            let title = if state.has_camera { "Add a PC" } else { "Add a PC by its address" };
            ui.label(RichText::new(title).size(18.0));
            ui.add(
                egui::Label::new(widgets::dim(
                    "Use the address of the PC on your network. It looks like 192.168.1.20.",
                ))
                .wrap(),
            );
            if state.has_camera {
                ui.add(
                    egui::Label::new(widgets::dim(
                        "Or scan the QR code the PC shows: in Leto, on the PC, open \
                         \u{201c}Pair a device\u{201d}. There is no PIN to type then.",
                    ))
                    .wrap(),
                );
            }
            ui.add_space(8.0);

            let mut submit = false;
            let mut cancel = widgets::back_asked(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                let field = ui.add_enabled(
                    !state.add.busy,
                    egui::TextEdit::singleline(&mut state.add.address)
                        // Its own name: a camera found meanwhile adds words
                        // above it, and it has to keep the keyboard.
                        .id(egui::Id::unique("address of the PC to add"))
                        .hint_text("192.168.1.20")
                        .desired_width(260.0_f32.min(ui.available_width() - 12.0))
                        .margin(egui::Margin::symmetric(12, 10)),
                );
                if std::mem::take(&mut state.add.wants_keyboard) {
                    field.request_focus();
                }
                submit = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                if let Some((_, name)) = &state.add.joining {
                    widgets::waiting(ui, &format!("Pairing with {name}…"));
                } else if state.add.busy {
                    widgets::waiting(ui, "Asking the PC…");
                } else {
                    submit |= widgets::primary_button(ui, "Add").clicked();
                    if state.has_camera && widgets::quiet_button(ui, "Scan a QR code").clicked() {
                        state.add.scanning = true;
                        state.add.error = None;
                    }
                    cancel |= widgets::quiet_button(ui, "Cancel").clicked();
                }
            });
            if let Some(error) = &state.add.error {
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(error).color(theme::problem())).wrap());
            }

            if submit {
                state.submit_address();
            } else if cancel && !state.add.busy {
                state.add = crate::state::AddForm::default();
            }
        });
}

/// What the camera sees while it looks for the QR code of a PC.
fn scan_form(ui: &mut Ui, state: &mut State) {
    ui.label(RichText::new("Scan the QR code of a PC").size(18.0));
    ui.add(
        egui::Label::new(widgets::dim(
            "On the PC, in Leto, open \u{201c}Pair a device\u{201d}, and show its QR code to the \
             camera. Leto reads it by itself, and pairs.",
        ))
        .wrap(),
    );
    ui.add_space(8.0);
    scan::view(ui, state.add.camera);
    if let Some(error) = &state.add.error {
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(error).color(theme::problem())).wrap());
    }
    ui.add_space(8.0);
    let back = widgets::back_asked(ui);
    if widgets::quiet_button(ui, "Cancel").clicked() || back {
        state.add.scanning = false;
        state.add.camera = None;
        state.add.error = None;
    }
}

/// A picture of the QR code of a PC, dropped on the window, is as good as
/// the code itself.
#[cfg(not(target_arch = "wasm32"))]
fn take_dropped(ui: &Ui, state: &mut State) {
    let dropped =
        ui.input(|input| input.raw.dropped_files.first().map(|file| file.path().to_path_buf()));
    let Some(path) = dropped.filter(|path| crate::qr::is_picture(path)) else { return };
    match crate::qr::read_picture(&path).and_then(crate::qr::invitation) {
        Ok(invitation) => state.scanned_invitation(invitation),
        Err(why) => state.add.error = Some(why),
    }
}

#[cfg(target_arch = "wasm32")]
fn take_dropped(_ui: &Ui, _state: &mut State) {}

enum Dot {
    Full(egui::Color32),
    Hollow,
}

/// The dot and the words that say what can be done with a PC, or what is
/// being done: waking it up.
fn status(host: &HostSummary, waking: bool) -> (Dot, &'static str) {
    if waking && host.reachability != Reachability::Online {
        return (Dot::Hollow, "Waking up…");
    }
    match (host.reachability, host.paired, host.busy) {
        (Reachability::Offline, ..) if host.wakeable => (Dot::Hollow, "Offline · click to wake"),
        (Reachability::Offline, ..) => (Dot::Hollow, "Offline"),
        (Reachability::Unknown, ..) => (Dot::Hollow, "Checking…"),
        (Reachability::Online, false, _) => (Dot::Full(theme::sun()), "Not paired yet"),
        (Reachability::Online, true, true) => (Dot::Full(theme::ready()), "An app is running"),
        (Reachability::Online, true, false) => (Dot::Full(theme::ready()), "Ready"),
    }
}

/// The address as a person would type it: the port only when it is unusual.
fn shown_address(address: &str, port: u16) -> String {
    if port == leto_core::model::DEFAULT_HOST_PORT {
        address.to_owned()
    } else {
        join_address(address, port)
    }
}

/// The space between a PC's address and the way it is reached.
const BADGE_GAP: f32 = 6.0;

/// The way a PC is reached, after its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Badge {
    /// Leto's own WireGuard tunnel: WireGuard's logo.
    WireGuard,
    /// The local network: a network icon and "LAN".
    Lan,
}

impl Badge {
    const LOGO: f32 = 15.0;
    const ICON: f32 = 12.0;
    const TEXT: f32 = theme::SMALL - 0.5;

    /// For screen readers.
    const fn name(self) -> &'static str {
        match self {
            Self::WireGuard => "WireGuard",
            Self::Lan => "LAN",
        }
    }

    fn width(self, painter: &egui::Painter) -> f32 {
        match self {
            Self::WireGuard => Self::LOGO,
            Self::Lan => Self::ICON + 4.0 + Self::label(painter).size().x,
        }
    }

    fn label(painter: &egui::Painter) -> std::sync::Arc<egui::Galley> {
        let font = egui::FontId::proportional(Self::TEXT);
        painter.layout_no_wrap("LAN".to_owned(), font, theme::dim())
    }

    /// Draws it with its left edge at `left`, centred on it.
    fn draw(self, ui: &Ui, left: egui::Pos2) {
        match self {
            Self::WireGuard => {
                let rect = Rect::from_min_size(
                    pos2(left.x, left.y - Self::LOGO / 2.0),
                    Vec2::splat(Self::LOGO),
                );
                egui::Image::new(egui::include_image!(
                    "../../../../assets/wireguard/wireguard.svg"
                ))
                .paint_at(ui, rect);
            }
            Self::Lan => {
                let painter = ui.painter();
                let icon = Rect::from_min_size(
                    pos2(left.x, left.y - Self::ICON / 2.0),
                    Vec2::splat(Self::ICON),
                );
                icons::network(painter, icon, theme::dim());
                let label = Self::label(painter);
                let at = pos2(icon.right() + 4.0, left.y - label.size().y / 2.0);
                painter.galley(at, label, theme::dim());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Pos2, RawInput};

    use super::*;

    /// The cameras are looked for once the form is open: what they add to it
    /// must not take the keyboard from the address.
    #[test]
    fn a_camera_found_while_the_address_is_typed_leaves_the_keyboard_there() {
        let ctx = egui::Context::default();
        let mut state = State::new();
        state.add.open = true;
        state.add.wants_keyboard = true;
        let mut typed = |has_camera: bool, text: &str| {
            state.has_camera = has_camera;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, 900.0))),
                events: vec![Event::Text(text.to_owned())],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| add_form(ui, &mut state));
            // Nothing draws the frame: its textures go nowhere.
            output.textures_delta.clear();
            state.add.address.clone()
        };
        typed(false, "");
        assert_eq!(typed(false, "10."), "10.");
        typed(true, "");
        assert_eq!(typed(true, "0."), "10.0.");
        typed(false, "");
        assert_eq!(typed(false, "2.2"), "10.0.2.2");
    }
}
