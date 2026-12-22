//! What the camera of this device sees while it looks for a QR code.

use egui::{Align, Layout, Rect, Sense, Ui, vec2};

use super::widgets;
use crate::theme;

/// The picture of the camera, and the size it captures at.
pub type Camera = (egui::TextureId, [usize; 2]);

/// Widest the camera's picture gets in a card.
const WIDTH: f32 = 420.0;

/// Draws what the camera sees, with a frame to aim with, or that it is
/// waited for.
pub fn view(ui: &mut Ui, camera: Option<Camera>) {
    let width = ui.available_width().min(WIDTH);
    let (view, _) =
        ui.allocate_exact_size(vec2(width, (width * 3.0 / 4.0).round()), Sense::hover());
    ui.painter().rect_filled(view, theme::CONTROL_RADIUS, theme::ground());
    match camera {
        Some((texture, [w, h])) if w > 0 && h > 0 => {
            // The whole picture, as it is: a code read in a mirror does not
            // look like the one on the other screen.
            let size = vec2(w as f32, h as f32);
            let scale = (view.width() / size.x).min(view.height() / size.y);
            let shown = Rect::from_center_size(view.center(), size * scale);
            egui::Image::new((texture, shown.size()))
                .corner_radius(theme::CONTROL_RADIUS)
                .paint_at(ui, shown);
            let side = shown.width().min(shown.height()) * 0.7;
            let aim = Rect::from_center_size(shown.center(), vec2(side, side));
            let stroke = egui::Stroke::new(2.0, theme::sun());
            ui.painter().rect_stroke(aim, theme::CONTROL_RADIUS, stroke, egui::StrokeKind::Middle);
        }
        _ => {
            let mut inside = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(view.shrink(16.0))
                    .layout(Layout::top_down(Align::Center)),
            );
            inside.add_space((view.height() / 2.0 - 24.0).max(0.0));
            inside.add(egui::Spinner::new().size(22.0).color(theme::sun()));
            inside.label(widgets::dim("Waiting for the camera…"));
        }
    }
}
