//! The clipboard of this device and the one of the PC it streams, as one.
//!
//! What was copied here is put on the PC's clipboard when the stream starts
//! and whenever its window comes back in front, ready to paste there. What
//! was copied on the PC comes here when the window loses the person's
//! attention, ready to paste in another app, and a moment after the stream
//! was sent a shortcut that copies (Ctrl+C, Ctrl+X, Ctrl+Insert,
//! Shift+Delete). A PC says nothing when its clipboard changes, so it is
//! asked at those moments, and only then.
//!
//! Text only, as Apollo shares it, and only with a PC that shares its
//! clipboard: Apollo, as far as its owner allows the device, and Leto's own
//! host. What is copied never goes to the log.

use leto_core::{
    engine::{ClipboardText, Request},
    input::{Input, Key, Modifiers},
};

/// How long after a shortcut that copies the PC is asked what it copied:
/// an app takes a moment to put it on the clipboard, a slow one longer.
const ASK_AFTER: [f64; 2] = [0.3, 1.2];

/// The clipboards of this device and of the PC, kept as one during a stream.
#[derive(Debug, Default)]
pub struct SharedClipboard {
    /// The text the two clipboards last had in common, with its lines
    /// broken by `\n`: sent to the PC or taken from it. Neither is sent
    /// again to the side that has it, so that what was copied since on the
    /// other side is not overwritten with something older.
    known: Option<String>,
    /// When this device's clipboard last changed, where the system says:
    /// it is not read again until it changes.
    stamp: Option<i64>,
    /// The stream played and had the window's attention at the last frame.
    playing: bool,
    focused: bool,
    /// When to ask the PC what is on its clipboard, in the clock of the
    /// frames: after a shortcut that copies.
    ask_at: Vec<f64>,
}

impl SharedClipboard {
    /// Looks at one frame of a stream: whether it `plays` (connected),
    /// whether the window has the person's attention, and what was sent to
    /// the PC. Returns what to ask of the engine. `local` reads this
    /// device's clipboard, and is only called when it may have changed.
    pub fn frame(
        &mut self,
        now: f64,
        plays: bool,
        focused: bool,
        sent: &[Input],
        local: impl FnOnce() -> Option<String>,
    ) -> Vec<Request> {
        let mut asked = Vec::new();
        let (was_playing, was_focused) = (self.playing, self.focused);
        (self.playing, self.focused) = (plays, focused);
        if !plays {
            self.ask_at.clear();
            return asked;
        }
        if focused && !(was_playing && was_focused) {
            if let Some(text) = self.changed_here(local) {
                asked.push(Request::SendClipboard(ClipboardText(windows_lines(&text))));
            }
        } else if was_playing && was_focused && !focused {
            self.ask_at.clear();
            asked.push(Request::FetchClipboard);
        }
        if sent.iter().any(copies) {
            self.ask_at = ASK_AFTER.iter().map(|after| now + after).collect();
        }
        let due = self.ask_at.iter().any(|at| *at <= now);
        self.ask_at.retain(|at| *at > now);
        if due && focused {
            asked.push(Request::FetchClipboard);
        }
        asked
    }

    /// Whether the window should be drawn again by `now`, to ask the PC in
    /// time: the delay, in seconds.
    pub fn wake_in(&self, now: f64) -> Option<f64> {
        self.ask_at.iter().map(|at| (at - now).max(0.0)).reduce(f64::min)
    }

    /// What the PC has on its clipboard. Returns the text to put on this
    /// device's, when it is new.
    pub fn copied_on_pc(&mut self, text: &str) -> Option<String> {
        let text = text.replace("\r\n", "\n");
        if text.is_empty() || self.known.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.known = Some(text.clone());
        // Written here, the clipboard changes again: there is no need to read it.
        self.stamp = None;
        Some(if cfg!(windows) { windows_lines(&text) } else { text })
    }

    /// The text on this device's clipboard, when the PC does not have it yet.
    fn changed_here(&mut self, local: impl FnOnce() -> Option<String>) -> Option<String> {
        let stamp = leto_system::clipboard::stamp();
        if stamp.is_some() && stamp == self.stamp {
            return None;
        }
        self.stamp = stamp;
        let text = local()?.replace("\r\n", "\n");
        if text.is_empty() || self.known.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.known = Some(text.clone());
        Some(text)
    }
}

/// Whether this key press copies or cuts on a PC: what is on its clipboard
/// changes.
fn copies(input: &Input) -> bool {
    let Input::Key { key, down: true, modifiers } = *input else { return false };
    let Modifiers { shift, ctrl, alt, meta } = modifiers;
    let with_ctrl = ctrl && !alt && !meta;
    (with_ctrl && [Key::letter('C'), Key::letter('X')].contains(&Some(key)))
        || (with_ctrl && !shift && key == Key::INSERT)
        || (shift && !ctrl && !alt && !meta && key == Key::DELETE)
}

/// `text` with its lines broken as Windows breaks them: the PCs that share
/// a clipboard are Windows PCs, and some of their programs break lines only
/// where they find both.
fn windows_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(letter: char, ctrl: bool) -> Input {
        let modifiers = Modifiers { ctrl, ..Modifiers::default() };
        Input::Key { key: Key::letter(letter).expect("a letter"), down: true, modifiers }
    }

    fn sent(text: &str) -> Request {
        Request::SendClipboard(ClipboardText(text.to_owned()))
    }

    #[test]
    fn what_was_copied_here_goes_to_the_pc_when_the_stream_starts_and_comes_back() {
        let mut shared = SharedClipboard::default();
        let copied = || Some("hello\nworld".to_owned());
        // Not connected yet: nothing.
        assert_eq!(shared.frame(0.0, false, true, &[], copied), []);
        assert_eq!(shared.frame(0.1, true, true, &[], copied), [sent("hello\r\nworld")]);
        // Nothing changed: the PC is not asked again.
        assert_eq!(shared.frame(0.2, true, true, &[], copied), []);
        // The window loses the person's attention: the PC is asked.
        assert_eq!(shared.frame(0.3, true, false, &[], copied), [Request::FetchClipboard]);
        // Back with the same text: the PC has it already.
        assert_eq!(shared.frame(0.4, true, true, &[], copied), []);
        shared.frame(0.5, true, false, &[], copied);
        assert_eq!(shared.frame(0.6, true, true, &[], || Some("new".to_owned())), [sent("new")]);
    }

    #[test]
    fn what_was_copied_on_the_pc_comes_here_once() {
        let mut shared = SharedClipboard::default();
        shared.frame(0.0, true, true, &[], || None);
        assert_eq!(shared.copied_on_pc("from the PC\r\n").as_deref(), Some(local("from the PC\n")));
        assert_eq!(shared.copied_on_pc("from the PC\r\n"), None);
        assert_eq!(shared.copied_on_pc(""), None);
        // What came from the PC is not sent back to it.
        shared.frame(0.1, true, false, &[], || None);
        assert_eq!(shared.frame(0.2, true, true, &[], || Some("from the PC\n".to_owned())), []);
    }

    fn local(text: &str) -> &str {
        if cfg!(windows) { "from the PC\r\n" } else { text }
    }

    #[test]
    fn a_shortcut_that_copies_asks_the_pc_a_moment_later() {
        let mut shared = SharedClipboard::default();
        shared.frame(0.0, true, true, &[], || None);
        assert_eq!(
            shared.frame(1.0, true, true, &[press('V', true), press('C', false)], || None),
            []
        );
        assert_eq!(shared.frame(2.0, true, true, &[press('C', true)], || None), []);
        let wait = shared.wake_in(2.0).expect("a wait");
        assert!((wait - 0.3).abs() < 1e-9, "{wait}");
        assert_eq!(shared.frame(2.2, true, true, &[], || None), []);
        assert_eq!(shared.frame(2.31, true, true, &[], || None), [Request::FetchClipboard]);
        assert_eq!(shared.frame(3.3, true, true, &[], || None), [Request::FetchClipboard]);
        assert_eq!(shared.wake_in(3.3), None);
        // Leaving the stream forgets what was to be asked.
        shared.frame(4.0, true, true, &[press('X', true)], || None);
        assert_eq!(shared.frame(4.1, false, true, &[], || None), []);
        assert_eq!(shared.wake_in(4.1), None);
    }

    #[test]
    fn only_the_shortcuts_that_copy_or_cut_count() {
        let key = |key, shift, ctrl| Input::Key {
            key,
            down: true,
            modifiers: Modifiers { shift, ctrl, ..Modifiers::default() },
        };
        assert!(copies(&key(Key::INSERT, false, true)));
        assert!(copies(&key(Key::DELETE, true, false)));
        assert!(copies(&key(Key::letter('X').expect("a letter"), true, true)));
        assert!(!copies(&key(Key::INSERT, true, false)));
        assert!(!copies(&key(Key::DELETE, false, false)));
        let up = Input::Key {
            key: Key::letter('C').expect("a letter"),
            down: false,
            modifiers: Modifiers { ctrl: true, ..Modifiers::default() },
        };
        assert!(!copies(&up));
    }
}
