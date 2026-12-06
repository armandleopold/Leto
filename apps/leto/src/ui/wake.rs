//! The window where the person names another device to wake a PC through:
//! the machine a virtual machine runs on, a router, a small computer that
//! stays on at home.

use egui::{Context, Key, RichText, Stroke};

use super::widgets;
use crate::{state::State, theme};

/// Shows the window while the person edits, over whatever is on screen.
pub fn show(ctx: &Context, state: &mut State) {
    let Some(form) = &mut state.wake_through else { return };
    let frame = egui::Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::line()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(24));
    let width = (ctx.content_rect().width() - 96.0).clamp(200.0, 420.0);
    let mut save = false;
    let mut cancel = false;
    egui::Modal::new(egui::Id::unique("leto-wake-through")).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        // What goes back a screen closes the window instead.
        cancel |= widgets::back_asked(ui) || ui.input(|input| input.key_pressed(Key::Escape));
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(RichText::new(format!("Wake {} through another device", form.name)).size(20.0));
        ui.add(
            egui::Label::new(widgets::dim(
                "Leto also sends the signal that wakes this PC to a device that stays on \
                 beside it, such as the machine its virtual machine runs on, which starts it \
                 when it hears it on port 9. Type its address or its name, without a port. \
                 Leave it empty to stop.",
            ))
            .wrap(),
        );
        if !form.wakeable {
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Leto does not know this PC's network card yet: pair with it, or \
                         connect once, first.",
                    )
                    .color(theme::problem()),
                )
                .wrap(),
            );
        }
        let field = egui::TextEdit::singleline(&mut form.text)
            .hint_text("192.168.1.2")
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(10, 7));
        let response = ui.add(field);
        if !response.has_focus() && form.text.is_empty() {
            response.request_focus();
        }
        save |= response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            save |= widgets::primary_button(ui, "Save").clicked();
            cancel |= ui.button("Cancel").clicked();
        });
    });
    if save {
        state.save_wake_through();
    } else if cancel {
        state.cancel_wake_through();
    }
}
