//! What the person sees of Leto's updates: a line over the list of PCs when
//! there is something to know, and their section of the settings.

use egui::{Align, Layout, Ui, vec2};

use super::{
    settings::{SWITCH_WIDTH, card, row},
    widgets,
};
use crate::updates::{How, Seen, Updates};

/// What a button about an update does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// Opens the page of the release, which says what is new and has its
    /// files.
    Open,
    Install,
    Restart,
}

/// What there is to say, and the buttons that go with it, the wanted one
/// first.
type Line = (String, Vec<(&'static str, Does)>);

/// The line over the list of PCs, when there is one: nothing while all is
/// well, or while Leto manages by itself.
pub fn notice(ui: &mut Ui, updates: &Updates) {
    let seen = updates.seen();
    if matches!(seen, Seen::Installing { .. }) {
        return;
    }
    let Some(line) = line(&seen) else { return };
    egui::Frame::new()
        .fill(crate::theme::surface())
        .stroke(egui::Stroke::new(1.0, crate::theme::line()))
        .corner_radius(crate::theme::CONTROL_RADIUS)
        .inner_margin(egui::Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            told(ui, updates, &seen, line);
        });
    ui.add_space(12.0);
}

/// Updates in the settings.
pub fn section(ui: &mut Ui, updates: &Updates, on: &mut bool) {
    let seen = updates.seen();
    card(ui, &format!("Leto {}", leto_core::VERSION), |ui| {
        let (name, about) = if updates.installs() {
            (
                "Automatic updates",
                "Leto asks GitHub for a new version when it starts and every few hours, and \
                 installs it while nothing is streaming.",
            )
        } else {
            (
                "Look for new versions",
                "Leto asks GitHub for a new version when it starts and every few hours, and tells \
                 you. This copy does not install them itself.",
            )
        };
        row(ui, name, about, SWITCH_WIDTH, |ui| {
            widgets::switch(ui, on, name);
        });
        ui.add_space(4.0);
        match (&seen, line(&seen)) {
            (Seen::Looking, _) => widgets::waiting(ui, "Asking GitHub…"),
            (Seen::Installing { version }, _) => {
                widgets::waiting(ui, &format!("Installing Leto {version}…"));
            }
            (_, Some(line)) => told(ui, updates, &seen, line),
            (_, None) => {
                match &seen {
                    Seen::Latest => {
                        ui.label(widgets::dim("This is the latest version."));
                    }
                    Seen::Unknown(why) => {
                        let text = format!("GitHub could not be asked: {why}.");
                        ui.add(egui::Label::new(widgets::dim(text)).wrap());
                    }
                    _ => {}
                }
                ui.add_space(4.0);
                if widgets::quiet_button(ui, "Check now").clicked() {
                    updates.look();
                }
            }
        }
    });
}

/// What `seen` is worth telling, if anything.
fn line(seen: &Seen) -> Option<Line> {
    let whats_new = ("What's new", Does::Open);
    Some(match seen {
        Seen::Nothing | Seen::Looking | Seen::Latest | Seen::Unknown(_) => return None,
        Seen::Out { version, how: How::ByHand, .. } => {
            (format!("Leto {version} is out."), vec![("See it", Does::Open)])
        }
        Seen::Out { version, how: How::OnceAsked, .. } => {
            (format!("Leto {version} is out."), vec![("Update", Does::Install), whats_new])
        }
        Seen::Out { version, how: How::ByItself, .. } => (
            format!("Leto {version} is out, and installs itself once Leto is not in use."),
            vec![("Update now", Does::Install), whats_new],
        ),
        Seen::Installing { version } => (format!("Installing Leto {version}…"), Vec::new()),
        Seen::Ready { version } => (
            format!("Leto {version} is installed, and is there from Leto's next start."),
            vec![("Restart now", Does::Restart)],
        ),
        Seen::Failed { version, why, .. } => (
            format!("Leto {version} could not be installed: {why}."),
            vec![("Try again", Does::Install), ("See it", Does::Open)],
        ),
    })
}

/// The words on the left and the buttons on the right, or under them in a
/// narrow window.
fn told(ui: &mut Ui, updates: &Updates, seen: &Seen, (text, buttons): Line) {
    let mut asked = None;
    let mut draw = |ui: &mut Ui, reversed: bool| {
        let mut buttons = buttons.clone();
        // From the right, the wanted one is still the last read.
        if !reversed {
            buttons.reverse();
        }
        for (index, (name, does)) in buttons.iter().enumerate() {
            let wanted = if reversed { index == 0 } else { index + 1 == buttons.len() };
            let clicked = if wanted {
                widgets::primary_button(ui, name).clicked()
            } else {
                widgets::quiet_button(ui, name).clicked()
            };
            if clicked {
                asked = Some(*does);
            }
        }
    };
    let words = |ui: &mut Ui| {
        ui.add(egui::Label::new(text.as_str()).wrap());
    };
    if ui.available_width() >= 560.0 {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 40.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                draw(ui, true);
                ui.with_layout(Layout::left_to_right(Align::Center), words);
            },
        );
    } else {
        words(ui);
        ui.horizontal(|ui| draw(ui, false));
    }
    match (asked, seen) {
        (Some(Does::Open), Seen::Out { page, .. } | Seen::Failed { page, .. }) => {
            ui.ctx().open_url(egui::OpenUrl::new_tab(page));
        }
        (Some(Does::Install), _) => updates.install(),
        (Some(Does::Restart), _) => updates.restart(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_version_offers_what_this_copy_can_do() {
        let out = |how| Seen::Out { version: "9.0.0".to_owned(), page: String::new(), how };
        let first = |seen: &Seen| line(seen).and_then(|(_, buttons)| buttons.first().copied());
        assert_eq!(first(&out(How::ByHand)), Some(("See it", Does::Open)));
        assert_eq!(first(&out(How::OnceAsked)), Some(("Update", Does::Install)));
        assert_eq!(first(&out(How::ByItself)), Some(("Update now", Does::Install)));
        let ready = Seen::Ready { version: "9.0.0".to_owned() };
        assert_eq!(first(&ready), Some(("Restart now", Does::Restart)));
        for quiet in [Seen::Nothing, Seen::Looking, Seen::Latest, Seen::Unknown(String::new())] {
            assert_eq!(line(&quiet), None);
        }
    }
}
