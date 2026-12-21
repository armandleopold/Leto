//! What the stream screen shows from the click until the first picture: the
//! logo coming alive, the steps the stream has gone through, and how long it
//! has been. Waiting is easier when one sees that something happens.

use std::f32::consts::TAU;

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Ui, pos2, vec2};
use leto_core::{brand, engine::StartStep};

use super::widgets;
use crate::{state::StreamView, theme};

/// The steps shown, in order: the PC, the app, the stream, the picture.
const STEPS: [&str; 4] = ["PC", "App", "Stream", "Picture"];

/// How far `view` got, as a place in [`STEPS`]: the one it waits on.
pub fn step_of(view: &StreamView) -> usize {
    if view.connected && !view.reconnecting {
        return 3;
    }
    match view.step {
        StartStep::Reaching => 0,
        StartStep::Launching => 1,
        StartStep::Connecting => 2,
    }
}

/// What the stream waits for, in words.
pub fn words(view: &StreamView) -> String {
    let (app, host) = (&view.app.title, &view.host.name);
    if view.reconnecting {
        // The stream connected and brought nothing to see, or was lost
        // before it did: Leto asks for it again by itself.
        return format!("No picture yet. Asking {host} for the stream again…");
    }
    match step_of(view) {
        0 => format!("Reaching {host}…"),
        1 if view.host.running_app == Some(view.app.id) => {
            format!("Going back to {app} on {host}…")
        }
        1 => format!("Starting {app} on {host}…"),
        2 => "Opening the stream…".to_owned(),
        _ => "Waiting for the first picture…".to_owned(),
    }
}

/// Draws the logo, alive, centred on `center`, `size` points wide. `time`
/// is the app's clock, in seconds.
pub fn logo(painter: &Painter, center: Pos2, size: f32, time: f64) {
    // The logo's own drawing, 78 units wide: a crescent moon (a disc with a
    // bite out of it) and the sun in the bite.
    let unit = size / 78.0;
    let at = |x: f32, y: f32| center + vec2(x - 55.0, y - 64.0) * unit + vec2(0.0, 12.0 * unit);
    let moon = theme::color(brand::MOON);
    let sun = theme::color(brand::SUN);
    #[allow(clippy::cast_possible_truncation)]
    let time = time as f32;

    // A slow halo breathing around the sun, under everything.
    let breath = 0.5 - 0.5 * (time * TAU / 1.6).cos();
    let sun_at = at(70.0, 49.0);
    for ring in 0..4_u8 {
        let grow = f32::from(ring) * 5.0 + breath * 6.0;
        let alpha = (36.0 - f32::from(ring) * 8.0) * (0.6 + 0.4 * breath);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        painter.circle_filled(sun_at, (19.0 + grow) * unit, sun.gamma_multiply(alpha / 255.0));
    }
    // The moon, then its bite in the colour of what is around it.
    painter.circle_filled(at(55.0, 64.0), 39.0 * unit, moon);
    painter.circle_filled(at(68.0, 51.0), 31.0 * unit, Color32::BLACK);
    // The sun, beating gently.
    painter.circle_filled(sun_at, (17.5 + 1.5 * breath) * unit, sun);

    // A small light going round, as a spinner does, on a faint track.
    let track = 50.0 * unit;
    let middle = at(55.0, 64.0) + vec2(5.0, -6.0) * unit;
    painter.circle_stroke(middle, track, Stroke::new(1.5, moon.gamma_multiply(0.08)));
    let head = time * TAU / 1.2;
    let tail = 0.9;
    let pieces = 24_u8;
    for piece in 0..pieces {
        let along = f32::from(piece) / f32::from(pieces);
        let from = head - tail * along;
        let to = head - tail * (along + 1.0 / f32::from(pieces));
        let points = [
            middle + vec2(from.cos(), from.sin()) * track,
            middle + vec2(to.cos(), to.sin()) * track,
        ];
        let fade = 1.0 - along;
        painter.line_segment(points, Stroke::new(2.5 * unit.max(0.6), sun.gamma_multiply(fade)));
    }
}

/// Draws the steps in a row across `rect`: done, under way, to come.
pub fn steps(painter: &Painter, rect: Rect, current: usize, time: f64) {
    let sun = theme::sun();
    let dim = theme::dim();
    let gap = rect.width() / STEPS.len() as f32;
    let y = rect.top() + 6.0;
    let centers: Vec<Pos2> =
        (0..STEPS.len()).map(|step| pos2(rect.left() + gap * (step as f32 + 0.5), y)).collect();
    for (step, pair) in centers.windows(2).enumerate() {
        let color = if step < current { sun } else { dim.gamma_multiply(0.4) };
        painter.line_segment(
            [pair[0] + vec2(8.0, 0.0), pair[1] - vec2(8.0, 0.0)],
            Stroke::new(2.0, color),
        );
    }
    #[allow(clippy::cast_possible_truncation)]
    let beat = 0.5 - 0.5 * ((time as f32) * TAU / 1.0).cos();
    for (step, (center, name)) in centers.iter().zip(STEPS).enumerate() {
        let color = match step.cmp(&current) {
            std::cmp::Ordering::Less => {
                painter.circle_filled(*center, 5.0, sun);
                sun
            }
            std::cmp::Ordering::Equal => {
                painter.circle_filled(
                    *center,
                    8.0 + 3.0 * beat,
                    sun.gamma_multiply(0.25 * (1.0 - beat)),
                );
                painter.circle_filled(*center, 5.0, sun);
                theme::text()
            }
            std::cmp::Ordering::Greater => {
                painter.circle_stroke(*center, 4.5, Stroke::new(1.5, dim.gamma_multiply(0.6)));
                dim
            }
        };
        painter.text(
            *center + vec2(0.0, 12.0),
            Align2::CENTER_TOP,
            name,
            FontId::proportional(theme::SMALL),
            color,
        );
    }
}

/// The whole screen of the wait, inside `area`: the logo, the steps, what
/// the stream waits for and since when. `waited` is in seconds. Returns
/// true when the person gives up waiting.
pub fn show(ui: &mut Ui, view: &StreamView, waited: f64) -> bool {
    let time = ui.input(|input| input.time);
    let width = ui.available_width();
    let (logo_rect, _) = ui.allocate_exact_size(vec2(width, 128.0), egui::Sense::hover());
    logo(ui.painter(), logo_rect.center(), 92.0, time);
    ui.add_space(14.0);
    let (row, _) = ui.allocate_exact_size(vec2(width.min(340.0), 36.0), egui::Sense::hover());
    steps(ui.painter(), row, step_of(view), time);
    ui.add_space(10.0);
    ui.add(egui::Label::new(widgets::dim(words(view))).wrap().halign(egui::Align::Center));
    // Tenths of a second until there is something to see: the time it took
    // says as much as the steps do.
    let seconds = egui::RichText::new(format!("{waited:.1} s"))
        .size(theme::SMALL)
        .color(theme::dim().gamma_multiply(0.7));
    ui.label(seconds);
    ui.add_space(8.0);
    let cancelled = widgets::quiet_button(ui, "Cancel").clicked();
    // The logo moves: the window draws the next frame as soon as it can.
    ui.ctx().request_repaint();
    cancelled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_follow_the_stream() {
        let mut view = crate::ui::stream::tests::view(leto_core::input::InputAllowed::ALL);
        view.connected = false;
        view.step = StartStep::Reaching;
        assert_eq!((step_of(&view), words(&view)), (0, "Reaching Salon…".to_owned()));
        view.step = StartStep::Launching;
        assert_eq!(step_of(&view), 1);
        // The app runs on the PC already: the stream goes back to it.
        assert_eq!(words(&view), "Going back to Desktop on Salon…");
        view.host.running_app = None;
        assert_eq!(words(&view), "Starting Desktop on Salon…");
        view.step = StartStep::Connecting;
        assert_eq!(step_of(&view), 2);
        view.connected = true;
        assert_eq!((step_of(&view), words(&view).as_str()), (3, "Waiting for the first picture…"));
        // A stream asked for again shows where it got to this time.
        view.reconnecting = true;
        assert_eq!(step_of(&view), 2);
        assert!(words(&view).starts_with("No picture yet."));
    }
}
