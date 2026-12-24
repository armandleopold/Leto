//! What the page of a device paired with this PC is made of, behind its card
//! on the first screen: its head, its icon, what it may do, and the fields
//! and buttons of such a page.

use egui::{
    Button, Color32, CursorIcon, RichText, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, vec2,
};
use leto_host::apollo::Right;

use super::card;
use crate::{
    settings::ClientIcon,
    theme,
    ui::{icons, widgets},
};

/// What a device with these `permissions` may do of `groups`, in a few
/// words, for its card. The first group is about apps, the last about input.
pub(super) fn may(groups: &[(&str, &'static [Right])], permissions: u32) -> String {
    let mut every = groups.iter().flat_map(|(_, rights)| rights.iter());
    if every.all(|right| right.held_by(permissions)) {
        return "May do everything".to_owned();
    }
    let of = |group: Option<&(&str, &'static [Right])>| group.map_or(&[][..], |(_, of)| *of);
    let (apps, input) = (of(groups.first()), of(groups.last()));
    // The last of the apps' rights it holds says the most.
    let apps = match apps.iter().rposition(|right| right.held_by(permissions)) {
        Some(2) => "Starts apps",
        Some(1) => "Watches",
        Some(_) => "Lists the apps",
        None => "No stream",
    };
    let held: Vec<String> = input
        .iter()
        .filter(|right| right.held_by(permissions))
        .map(|right| right.name.to_lowercase())
        .collect();
    let input = match held.len() {
        0 => "no input".to_owned(),
        count if count == input.len() => "every input".to_owned(),
        _ => held.join(", "),
    };
    format!("{apps} \u{b7} {input}")
}

/// The head of the page of a device: its icon, its name, and what it is
/// doing at this moment or, when it does nothing, `otherwise`.
pub(super) fn heading(
    ui: &mut Ui,
    icon: ClientIcon,
    name: &str,
    doing: Option<&str>,
    otherwise: &str,
) {
    ui.horizontal(|ui| {
        let (tile, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
        ui.painter().rect_filled(tile, theme::CONTROL_RADIUS, theme::surface());
        icons::client(icon)(ui.painter(), tile.shrink(11.0), theme::sun());
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            widgets::title(ui, name);
            match doing {
                Some(doing) => ui.label(RichText::new(doing).color(theme::ready())),
                None => ui.label(widgets::dim(otherwise)),
            };
        });
    });
    ui.add_space(8.0);
}

/// The card where the owner gives a device its icon: `icon` is the one it
/// has. Returns the one chosen, when one was.
pub(super) fn icon_card(ui: &mut Ui, icon: ClientIcon) -> Option<ClientIcon> {
    let mut chosen = None;
    card(ui, "Icon", |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for choice in ClientIcon::ALL {
                if icon_choice(ui, choice, choice == icon) {
                    chosen = Some(choice);
                }
            }
        });
    });
    chosen
}

/// One icon a device can be given: lit when it is the one it has. Returns
/// whether it was chosen.
fn icon_choice(ui: &mut Ui, icon: ClientIcon, chosen: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(92.0, 78.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, chosen, icon.name()));
    let lit = response.hovered() || response.has_focus();
    let (fill, ink, border) = if chosen {
        (theme::sun(), theme::on_sun(), Stroke::NONE)
    } else if lit {
        (theme::surface_hover(), theme::text(), Stroke::new(1.0, theme::sun().gamma_multiply(0.7)))
    } else {
        (theme::ground(), theme::dim(), Stroke::new(1.0, theme::line()))
    };
    let painter = ui.painter();
    painter.rect(rect, theme::CONTROL_RADIUS, fill, border, egui::StrokeKind::Inside);
    let drawn = egui::Rect::from_center_size(rect.center() - vec2(0.0, 10.0), Vec2::splat(26.0));
    icons::client(icon)(painter, drawn, ink);
    painter.text(
        rect.center() + vec2(0.0, 24.0),
        egui::Align2::CENTER_CENTER,
        icon.name(),
        egui::FontId::proportional(theme::SMALL - 0.5),
        ink,
    );
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// What a device may do of `groups`, a group to a line. With `changes`, a
/// press on one gives or takes it: the one pressed is returned.
pub(super) fn rights(
    ui: &mut Ui,
    groups: &[(&str, &'static [Right])],
    permissions: u32,
    changes: bool,
) -> Option<Right> {
    let mut changed = None;
    for (group, of_group) in groups {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let (place, _) = ui.allocate_exact_size(vec2(72.0, 26.0), Sense::hover());
            ui.painter().text(
                place.left_center(),
                egui::Align2::LEFT_CENTER,
                group,
                egui::FontId::proportional(theme::SMALL),
                theme::dim(),
            );
            for right in *of_group {
                if chip(ui, groups, right, permissions, changes) {
                    changed = Some(*right);
                }
            }
        });
    }
    changed
}

/// One thing a device may do: lit when it may. Returns whether it was
/// pressed to change it.
fn chip(
    ui: &mut Ui,
    groups: &[(&str, &'static [Right])],
    right: &Right,
    permissions: u32,
    changes: bool,
) -> bool {
    let held = right.held_by(permissions);
    // One that comes with another cannot be taken away alone.
    let brought = right.brought_to(permissions);
    let (fill, text, stroke) = match (held, brought) {
        (true, false) => (theme::sun(), theme::on_sun(), Stroke::NONE),
        (true, true) => (theme::sun().gamma_multiply(0.55), theme::on_sun(), Stroke::NONE),
        (false, _) => (Color32::TRANSPARENT, theme::dim(), Stroke::new(1.0, theme::line())),
    };
    let pressed = changes && !brought;
    let button = Button::new(RichText::new(right.name).size(theme::SMALL).color(text))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(theme::CONTROL_RADIUS)
        .min_size(vec2(0.0, 26.0))
        .sense(if pressed { Sense::click() } else { Sense::hover() });
    let mut response = ui.add(button);
    if pressed {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
    } else if brought && changes {
        let with = groups
            .iter()
            .flat_map(|(_, rights)| rights.iter())
            .find(|other| other.bit & right.comes_with & permissions != 0)
            .map_or("another", |other| other.name);
        response = response.on_hover_text(format!("Comes with \u{201c}{with}\u{201d}."));
    }
    response.clicked()
}

/// A field to type in, as wide as said.
pub(super) fn field<'a>(text: &'a mut String, hint: &str, width: f32) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .hint_text(hint)
        .desired_width(width)
        .margin(egui::Margin::symmetric(10, 7))
}

/// A button of the size of a line of the card. `main` for the one a row
/// wants pressed.
pub(super) fn small_button(text: &str, main: bool) -> Button<'_> {
    let button = if main {
        Button::new(RichText::new(text).color(theme::on_sun()))
            .fill(theme::sun())
            .stroke(Stroke::NONE)
    } else {
        Button::new(text).fill(Color32::TRANSPARENT)
    };
    button.corner_radius(theme::CONTROL_RADIUS).min_size(vec2(64.0, 30.0))
}
