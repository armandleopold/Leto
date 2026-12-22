//! The QR code a device pairs by, on the page that pairs one: what it
//! holds is in `leto_core::invite`, and whoever hosts this PC, Leto itself
//! or Apollo, makes it.
//!
//! The code works once and for a few minutes, so the page makes another by
//! itself for as long as it is on screen, and none once it is not.

use std::{
    collections::BTreeSet,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};

use egui::{Color32, ColorImage, Rect, RichText, Sense, TextureHandle, TextureOptions, Ui, vec2};
use leto_core::invite::Invitation;
use qrcode::{EcLevel, QrCode};

use super::card;
use crate::{
    theme,
    ui::{icons, widgets},
};

/// What came of asking for an invitation: it, or why there is none, in
/// words for the person.
pub type Answer = Result<Invitation, String>;

/// How long before a code stops working another takes its place: whoever
/// is pointing a camera at it still gets through.
const RENEWED_BEFORE: Duration = Duration::from_secs(10);

/// How long a device that used the code has to end its pairing before
/// another code is made.
const PAIRS_WITHIN: Duration = Duration::from_secs(6);

/// How long what the host says may be older than the code itself.
const BEHIND: Duration = Duration::from_secs(2);

/// The white around the code, in squares, as the standard wants it.
const QUIET: usize = 4;

/// Widest the code gets, in points.
const SIDE: f32 = 320.0;

/// Whoever hosts this PC, as the code needs to know it.
pub struct Host<'a> {
    /// What each pairing that worked leaves behind: a new one says that a
    /// device was paired.
    pub paired: &'a BTreeSet<String>,
    /// The code made last can still be used, as far as the host says.
    pub invites: bool,
    /// How long a code works.
    pub lasts: Duration,
}

/// The code on the page, from one frame to the next.
#[derive(Default)]
pub struct Code {
    stage: Stage,
    /// It was on screen since the last look.
    seen: bool,
}

#[derive(Default)]
enum Stage {
    #[default]
    Nothing,
    Asked(Receiver<Answer>, BTreeSet<String>),
    Shown(Shown),
    Paired,
    Failed(String),
}

struct Shown {
    texture: TextureHandle,
    /// The addresses it leads to, for the person.
    addresses: String,
    since: Instant,
    /// The pairings there were before it.
    before: BTreeSet<String>,
    /// Since when the host says that it was used.
    used: Option<Instant>,
}

/// What becomes of a code on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Stays,
    /// A device used it, and is pairing.
    Pairing,
    Paired,
    /// It no longer works, or soon will not.
    Renewed,
}

fn next(
    host: &Host<'_>,
    before: &BTreeSet<String>,
    since: Instant,
    used: Option<Instant>,
    now: Instant,
) -> Next {
    let age = now.saturating_duration_since(since);
    if host.paired.difference(before).next().is_some() {
        Next::Paired
    } else if !host.invites && age >= BEHIND {
        match used {
            Some(used) if now.saturating_duration_since(used) >= PAIRS_WITHIN => Next::Renewed,
            _ => Next::Pairing,
        }
    } else if age + RENEWED_BEFORE >= host.lasts {
        Next::Renewed
    } else {
        Next::Stays
    }
}

impl Code {
    /// Called every frame, on screen or not. Returns whether the code just
    /// left the screen, when it should work no longer.
    pub fn follow(&mut self, ctx: &egui::Context) -> bool {
        if matches!(self.stage, Stage::Nothing) {
            return false;
        }
        if std::mem::take(&mut self.seen) {
            // Looked at once more, in case this was its last frame.
            ctx.request_repaint_after(Duration::from_millis(500));
            return false;
        }
        self.stage = Stage::Nothing;
        true
    }

    /// The card with the code. `ask` asks the host for an invitation, and
    /// hands the answer over once there is one.
    pub fn show(&mut self, ui: &mut Ui, host: &Host<'_>, ask: impl FnOnce(Sender<Answer>)) {
        self.seen = true;
        self.advance(ui.ctx(), host);
        if matches!(self.stage, Stage::Nothing) {
            let (tell, told) = mpsc::channel();
            ask(tell);
            self.stage = Stage::Asked(told, host.paired.clone());
            self.advance(ui.ctx(), host);
        }
        let mut again = false;
        card(ui, "Or a QR code", |ui| {
            again = self.inside(ui);
        });
        if again {
            self.stage = Stage::Nothing;
            ui.ctx().request_repaint();
        }
    }

    fn advance(&mut self, ctx: &egui::Context, host: &Host<'_>) {
        match &mut self.stage {
            Stage::Nothing | Stage::Paired | Stage::Failed(_) => {}
            Stage::Asked(told, before) => match told.try_recv() {
                Ok(Ok(invitation)) => {
                    let Some(image) = picture(&invitation) else {
                        self.stage = Stage::Failed("the QR code could not be drawn.".to_owned());
                        return;
                    };
                    let addresses: Vec<String> =
                        invitation.addresses.iter().map(ToString::to_string).collect();
                    self.stage = Stage::Shown(Shown {
                        // Its squares stay sharp, however large.
                        texture: ctx.load_texture("invitation", image, TextureOptions::NEAREST),
                        addresses: addresses.join(", "),
                        since: Instant::now(),
                        before: std::mem::take(before),
                        used: None,
                    });
                }
                Ok(Err(why)) => self.stage = Stage::Failed(why),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.stage = Stage::Failed("this PC did not answer.".to_owned());
                }
            },
            Stage::Shown(shown) => {
                let now = Instant::now();
                match next(host, &shown.before, shown.since, shown.used, now) {
                    Next::Stays => shown.used = None,
                    Next::Pairing => {
                        shown.used.get_or_insert(now);
                    }
                    Next::Paired => self.stage = Stage::Paired,
                    // Asked for again at once, in the same frame.
                    Next::Renewed => self.stage = Stage::Nothing,
                }
            }
        }
    }

    /// Returns whether the person wants another code.
    fn inside(&self, ui: &mut Ui) -> bool {
        match &self.stage {
            Stage::Nothing | Stage::Asked(..) => {
                widgets::waiting(ui, "Making a QR code…");
                false
            }
            Stage::Shown(shown) => {
                ui.add(
                    egui::Label::new(widgets::dim(
                        "On a device with a camera, in Leto, choose \u{201c}Add a PC\u{201d}, then \
                         \u{201c}Scan a QR code\u{201d}. It finds this PC, checks that it is this \
                         one, and pairs: there is no PIN to type.",
                    ))
                    .wrap(),
                );
                ui.add_space(8.0);
                code(ui, &shown.texture);
                ui.add_space(8.0);
                if shown.used.is_some() {
                    widgets::waiting(ui, "A device read it, and is pairing…");
                } else {
                    ui.add(
                        egui::Label::new(
                            widgets::dim(format!(
                                "It leads to {}. It works once, and changes every few minutes: \
                                 show it only to a device of yours.",
                                shown.addresses
                            ))
                            .size(theme::SMALL),
                        )
                        .wrap(),
                    );
                }
                false
            }
            Stage::Paired => {
                ui.horizontal(|ui| {
                    let (tick, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    icons::check(ui.painter(), tick, theme::ready());
                    ui.label(
                        RichText::new("Paired. Its card is on the first screen.")
                            .color(theme::ready()),
                    );
                });
                ui.add_space(4.0);
                widgets::quiet_button(ui, "Pair another").clicked()
            }
            Stage::Failed(why) => {
                let said = format!("There is no QR code to show: {why}");
                ui.add(egui::Label::new(RichText::new(said).color(theme::problem())).wrap());
                ui.add_space(4.0);
                widgets::quiet_button(ui, "Try again").clicked()
            }
        }
    }
}

/// Draws the code, each of its squares as many whole pixels as fit.
fn code(ui: &mut Ui, texture: &TextureHandle) {
    let squares = texture.size()[0] as f32;
    let scale = ui.ctx().pixels_per_point();
    let room = ui.available_width().min(SIDE);
    let square = ((room * scale / squares).floor() / scale).max(1.0 / scale);
    let side = square * squares;
    let (place, response) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Image, true, "QR code that pairs a device")
    });
    // On whole pixels: a square cut in two would be grey on one side.
    let corner = (place.min.to_vec2() * scale).round() / scale;
    let place = Rect::from_min_size(corner.to_pos2(), place.size());
    egui::Image::new((texture.id(), place.size())).paint_at(ui, place);
}

/// The code, a pixel a square: black on white whatever the theme, as every
/// reader expects it.
fn picture(invitation: &Invitation) -> Option<ColorImage> {
    // A screen is clean: larger squares help a webcam more than spare ones.
    let code = QrCode::with_error_correction_level(invitation.to_string(), EcLevel::L).ok()?;
    let (width, colors) = (code.width(), code.to_colors());
    let side = width + 2 * QUIET;
    let mut image = ColorImage::filled([side, side], Color32::WHITE);
    for (at, color) in colors.iter().enumerate() {
        if *color == qrcode::Color::Dark {
            image[(at % width + QUIET, at / width + QUIET)] = Color32::BLACK;
        }
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use leto_core::invite::secret_of;

    use super::*;
    use crate::qr::{Found, Grey, read};

    fn invitation() -> Invitation {
        Invitation {
            id: "0f3c9a7e-1b2d-4e5f-8a9b-0c1d2e3f4a5b".to_owned(),
            name: "armand-desktop (Leto)".to_owned(),
            addresses: vec![
                "192.168.2.230".parse().expect("an address"),
                "10.8.0.3".parse().expect("an address"),
                "100.127.255.253".parse().expect("an address"),
            ],
            port: 48_089,
            fingerprint: std::array::from_fn(|at| at as u8 * 7),
            pin: "0482".parse().expect("a PIN"),
            secret: secret_of([0xA7; 16]),
        }
    }

    #[test]
    fn the_code_on_screen_is_read_back_by_the_camera_of_a_device() {
        let code = picture(&invitation()).expect("a code");
        assert!(code.size[0] <= 69, "{} squares: too dense for a webcam", code.size[0]);
        // As a camera sees it, in the middle of a dark window.
        let (scale, [width, height]) = (8, [1280, 720]);
        let (left, top) = ((width - code.size[0] * scale) / 2, (height - code.size[1] * scale) / 2);
        let mut seen = ColorImage::filled([width, height], Color32::from_gray(24));
        for y in 0..code.size[1] * scale {
            for x in 0..code.size[0] * scale {
                seen[(left + x, top + y)] = code[(x / scale, y / scale)];
            }
        }
        assert_eq!(read(&Grey::of_colors(&seen)), Some(Found::Invitation(Box::new(invitation()))));
    }

    #[test]
    fn a_code_is_renewed_before_it_ends_and_when_it_was_used_for_nothing() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let (none, one) = (BTreeSet::new(), BTreeSet::from(["a device".to_owned()]));
        let lasts = Duration::from_secs(300);
        let fresh = Host { paired: &none, invites: true, lasts };
        assert_eq!(next(&fresh, &none, start, None, at(1)), Next::Stays);
        assert_eq!(next(&fresh, &none, start, None, at(280)), Next::Stays);
        assert_eq!(next(&fresh, &none, start, None, at(290)), Next::Renewed);

        // The host apart from the app may still speak of the one before.
        let used = Host { paired: &none, invites: false, lasts };
        assert_eq!(next(&used, &none, start, None, at(1)), Next::Stays);
        assert_eq!(next(&used, &none, start, None, at(30)), Next::Pairing);
        assert_eq!(next(&used, &none, start, Some(at(30)), at(33)), Next::Pairing);
        assert_eq!(next(&used, &none, start, Some(at(30)), at(36)), Next::Renewed);

        let paired = Host { paired: &one, invites: false, lasts };
        assert_eq!(next(&paired, &none, start, Some(at(30)), at(31)), Next::Paired);
        // Paired before the code was made: it says nothing of the code.
        let before = Host { paired: &one, invites: true, lasts };
        assert_eq!(next(&before, &one, start, None, at(31)), Next::Stays);
    }

    #[test]
    fn a_code_that_leaves_the_screen_is_put_away_once() {
        let ctx = egui::Context::default();
        let mut code = Code { stage: Stage::Paired, seen: true };
        assert!(!code.follow(&ctx));
        assert!(code.follow(&ctx));
        assert!(!code.follow(&ctx));
    }
}
