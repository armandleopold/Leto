//! The keyboard and the mouse of this PC, moved for a device that watches
//! it: what a shared PC does with what a device's own keyboard and mouse
//! did.
//!
//! Windows takes them as if they came from the PC's own (`SendInput`). A
//! key arrives as the place it has on a US keyboard, and is handed on as
//! that place (its scan code), so that the PC applies its own layout, as it
//! does to its own keyboard, and so that games that read the keyboard below
//! Windows' letters see it too. Sunshine and Apollo do the same.
//!
//! What Windows does not allow an ordinary program: reaching the windows of
//! programs started as administrator, and the screens Windows keeps to
//! itself, where it asks for a password or for an administrator. The host
//! that Leto's service runs as the system reaches them all
//! (`input_desktop`).
//!
//! Elsewhere than on Windows nothing moves.

use leto_core::input::{Input, Key, MouseButton};

/// The far edge of a screen, in the numbers Windows counts positions in.
const FAR: i32 = 65_535;

/// Whether this system lets Leto move its keyboard and mouse.
pub const fn possible() -> bool {
    cfg!(windows)
}

/// How a key is handed to Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pressed {
    /// By its place on the keyboard: the scan code, and whether it is one
    /// of the keys added to the first keyboards, which say so.
    Place { scan: u16, added: bool },
    /// By its name, for the few keys whose place Windows reads oddly, and
    /// for the ones Leto does not know.
    Name(u16),
}

/// The place of `key` on a US keyboard, as keyboards say it.
fn pressed(key: Key) -> Pressed {
    let place = |scan| Pressed::Place { scan, added: false };
    let added = |scan| Pressed::Place { scan, added: true };
    match key.0 {
        0x08 => place(0x0E),
        0x09 => place(0x0F),
        0x0D => place(0x1C),
        0x10 | 0xA0 => place(0x2A),
        0xA1 => place(0x36),
        0x11 | 0xA2 => place(0x1D),
        0xA3 => added(0x1D),
        0x12 | 0xA4 => place(0x38),
        0xA5 => added(0x38),
        0x14 => place(0x3A),
        0x1B => place(0x01),
        0x20 => place(0x39),
        0x21 => added(0x49),
        0x22 => added(0x51),
        0x23 => added(0x4F),
        0x24 => added(0x47),
        0x25 => added(0x4B),
        0x26 => added(0x48),
        0x27 => added(0x4D),
        0x28 => added(0x50),
        0x2D => added(0x52),
        0x2E => added(0x53),
        // The digits above the letters: 1 to 9, then 0.
        0x30 => place(0x0B),
        digit @ 0x31..=0x39 => place(digit - 0x31 + 0x02),
        letter @ 0x41..=0x5A => place(LETTERS[usize::from(letter - 0x41)]),
        0x5B => added(0x5B),
        0x5C => added(0x5C),
        0x5D => added(0x5D),
        // The number pad.
        pad @ 0x60..=0x69 => place(PAD[usize::from(pad - 0x60)]),
        0x6A => place(0x37),
        0x6B => place(0x4E),
        0x6D => place(0x4A),
        0x6E => place(0x53),
        0x6F => added(0x35),
        function @ 0x70..=0x79 => place(function - 0x70 + 0x3B),
        0x7A => place(0x57),
        0x7B => place(0x58),
        0x91 => place(0x46),
        // Punctuation, by where it is on a US keyboard.
        0xBA => place(0x27),
        0xBB => place(0x0D),
        0xBC => place(0x33),
        0xBD => place(0x0C),
        0xBE => place(0x34),
        0xBF => place(0x35),
        0xC0 => place(0x29),
        0xDB => place(0x1A),
        0xDC => place(0x2B),
        0xDD => place(0x1B),
        0xDE => place(0x28),
        // The key beside the left Shift of keyboards that have one.
        0xE2 => place(0x56),
        // Pause, Print Screen, Num Lock, the keys that play music and the
        // rest.
        other => Pressed::Name(other),
    }
}

/// The scan codes of A to Z.
const LETTERS: [u16; 26] = [
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
    0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
];

/// The scan codes of 0 to 9 on the number pad.
const PAD: [u16; 10] = [0x52, 0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49];

/// Where (`x`, `y`) of a picture `width` by `height` is on the main screen,
/// counted as Windows counts: from 0 to 65,535 both ways. `screen` is the
/// size of that screen: where its shape is not the picture's, the screen
/// is in the middle of the picture, as large as fits, with black around
/// it, and a position in the black is the nearest edge. Without `screen`
/// the picture is taken to be the whole screen.
fn place_on_screen(
    (x, y): (i16, i16),
    (width, height): (i16, i16),
    screen: Option<(u32, u32)>,
) -> (i32, i32) {
    let (width, height) = (f64::from(width.max(2)), f64::from(height.max(2)));
    // How much of the picture the screen fills, each way.
    let (across, down) = match screen {
        Some((wide, tall)) if wide > 0 && tall > 0 => {
            let (wide, tall) = (f64::from(wide), f64::from(tall));
            let shrunk = (width / wide).min(height / tall);
            (wide * shrunk, tall * shrunk)
        }
        _ => (width, height),
    };
    let along = |at: i16, length: f64, filled: f64| {
        let first = (length - filled) / 2.0;
        let last = (filled - 1.0).max(1.0);
        (((f64::from(at) - first) / last).clamp(0.0, 1.0) * f64::from(FAR)).round() as i32
    };
    (along(x, width, across), along(y, height, down))
}

/// The keyboard and the mouse of this PC in the hands of one device. What
/// it holds down is let go when this is dropped: a key must not stay down
/// on the PC because a stream ended.
#[derive(Debug, Default)]
pub struct Hands {
    keys: Vec<Key>,
    buttons: Vec<MouseButton>,
}

impl Hands {
    pub fn new() -> Self {
        Self::default()
    }

    /// Does on this PC what a device did. Gamepads are not taken here.
    pub fn take(&mut self, input: Input) {
        match input {
            Input::Key { key, down, .. } => {
                self.keys.retain(|held| *held != key);
                if down {
                    self.keys.push(key);
                }
                system::key(pressed(key), down);
            }
            Input::MouseMove { dx, dy } => system::move_by(i32::from(dx), i32::from(dy)),
            Input::MousePosition { x, y, width, height } => {
                let (x, y) = place_on_screen((x, y), (width, height), system::screen());
                system::move_to(x, y);
            }
            Input::MouseButton { button, down } => {
                self.buttons.retain(|held| *held != button);
                if down {
                    self.buttons.push(button);
                }
                system::button(button, down);
            }
            Input::Scroll { horizontal, vertical } => {
                system::scroll(i32::from(horizontal), i32::from(vertical));
            }
            Input::GamepadArrived { .. } | Input::Gamepad { .. } | Input::GamepadLeft { .. } => {}
        }
    }

    /// Lets go of every key and button still held.
    pub fn release(&mut self) {
        for key in self.keys.drain(..).rev() {
            system::key(pressed(key), false);
        }
        for button in self.buttons.drain(..).rev() {
            system::button(button, false);
        }
    }

    /// How many keys and buttons are held at this moment.
    pub fn held(&self) -> usize {
        self.keys.len() + self.buttons.len()
    }
}

impl Drop for Hands {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(windows)]
mod system {
    use leto_core::input::MouseButton;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
        MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
        MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    use super::Pressed;

    /// The two side buttons of a mouse, as Windows numbers them.
    const BACK: u32 = 1;
    const FORWARD: u32 = 2;

    /// The size of the main screen, the one a device watches.
    pub fn screen() -> Option<(u32, u32)> {
        // SAFETY: two plain questions to Windows.
        let (wide, tall) =
            unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        Some((u32::try_from(wide).ok()?, u32::try_from(tall).ok()?))
    }

    fn send(input: &INPUT) {
        // SAFETY: one input, described in full, and its size.
        let send = || unsafe { SendInput(1, input, size_of::<INPUT>() as i32) };
        // Windows shows another desktop: where it asks for a password, or
        // for an administrator. A host that runs as the system follows it,
        // and tries again there.
        if send() == 0 && !(crate::input_desktop::follow() && send() != 0) {
            // Windows keeps the keyboard and the mouse from an ordinary
            // program while it shows a screen of its own.
            log::trace!("Windows did not take an input");
        }
    }

    pub fn key(pressed: Pressed, down: bool) {
        let up = if down { 0 } else { KEYEVENTF_KEYUP };
        let (name, scan, flags) = match pressed {
            Pressed::Place { scan, added } => {
                let added = if added { KEYEVENTF_EXTENDEDKEY } else { 0 };
                (0, scan, KEYEVENTF_SCANCODE | added | up)
            }
            Pressed::Name(name) => (name, 0, up),
        };
        send(&INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: name, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 },
            },
        });
    }

    fn mouse(dx: i32, dy: i32, data: i32, flags: u32) {
        send(&INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }

    pub fn move_by(dx: i32, dy: i32) {
        mouse(dx, dy, 0, MOUSEEVENTF_MOVE);
    }

    /// On the main screen, which is the one a device watches.
    pub fn move_to(x: i32, y: i32) {
        mouse(x, y, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE);
    }

    pub fn button(button: MouseButton, down: bool) {
        let (flags, data) = match (button, down) {
            (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
            (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, BACK),
            (MouseButton::Back, false) => (MOUSEEVENTF_XUP, BACK),
            (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, FORWARD),
            (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, FORWARD),
        };
        mouse(0, 0, data as i32, flags);
    }

    pub fn scroll(horizontal: i32, vertical: i32) {
        if vertical != 0 {
            mouse(0, 0, vertical, MOUSEEVENTF_WHEEL);
        }
        if horizontal != 0 {
            mouse(0, 0, horizontal, MOUSEEVENTF_HWHEEL);
        }
    }
}

#[cfg(not(windows))]
mod system {
    use leto_core::input::MouseButton;

    use super::Pressed;

    pub const fn screen() -> Option<(u32, u32)> {
        None
    }
    pub fn key(_: Pressed, _: bool) {}
    pub fn move_by(_: i32, _: i32) {}
    pub fn move_to(_: i32, _: i32) {}
    pub fn button(_: MouseButton, _: bool) {}
    pub fn scroll(_: i32, _: i32) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_handed_on_as_its_place_on_a_us_keyboard() {
        let place = |scan| Pressed::Place { scan, added: false };
        // The key right of Tab, whatever the PC types with it.
        assert_eq!(pressed(Key(u16::from(b'Q'))), place(0x10));
        assert_eq!(pressed(Key(u16::from(b'A'))), place(0x1E));
        assert_eq!(pressed(Key(u16::from(b'Z'))), place(0x2C));
        assert_eq!(pressed(Key(0x31)), place(0x02));
        assert_eq!(pressed(Key(0x30)), place(0x0B));
        assert_eq!(pressed(Key::ENTER), place(0x1C));
        assert_eq!(pressed(Key::SPACE), place(0x39));
        assert_eq!(pressed(Key(0x70)), place(0x3B));
        assert_eq!(pressed(Key(0x7B)), place(0x58));
    }

    #[test]
    fn the_keys_added_to_the_first_keyboards_say_so() {
        let added = |scan| Pressed::Place { scan, added: true };
        // The arrows share their places with the number pad, and so do the
        // keys on the right with those on the left.
        assert_eq!(pressed(Key(0x25)), added(0x4B));
        assert_eq!(pressed(Key(0x64)), Pressed::Place { scan: 0x4B, added: false });
        assert_eq!(pressed(Key(0xA3)), added(0x1D));
        assert_eq!(pressed(Key(0xA2)), Pressed::Place { scan: 0x1D, added: false });
        assert_eq!(pressed(Key(0x5B)), added(0x5B));
        assert_eq!(pressed(Key(0x2E)), added(0x53));
    }

    #[test]
    fn a_key_leto_does_not_place_goes_by_its_name() {
        assert_eq!(pressed(Key::PAUSE), Pressed::Name(0x13));
        assert_eq!(pressed(Key(0x90)), Pressed::Name(0x90));
        assert_eq!(pressed(Key(0xB3)), Pressed::Name(0xB3));
    }

    #[test]
    fn every_place_is_one_key_only() {
        let mut seen = std::collections::HashMap::new();
        for code in 0..=0xFFu16 {
            // Shift, Ctrl and Alt without a side are the left ones.
            if matches!(code, 0x10..=0x12) {
                continue;
            }
            if let Pressed::Place { scan, added } = pressed(Key(code))
                && let Some(other) = seen.insert((scan, added), code)
            {
                panic!("{code:#x} and {other:#x} are both at {scan:#x}");
            }
        }
    }

    #[test]
    fn a_position_reaches_the_corners_and_the_far_edges_of_the_screen() {
        let picture = (1920, 1080);
        for screen in [None, Some((1920, 1080)), Some((3840, 2160))] {
            assert_eq!(place_on_screen((0, 0), picture, screen), (0, 0));
            assert_eq!(place_on_screen((1919, 1079), picture, screen), (FAR, FAR));
            let (x, y) = place_on_screen((960, 540), picture, screen);
            assert!((32_700..=32_850).contains(&x) && (32_700..=32_850).contains(&y), "{x}, {y}");
            // Beyond the picture is the edge of the screen.
            assert_eq!(place_on_screen((-5, 5000), picture, screen), (0, FAR));
        }
        // A picture of nothing is no reason to fail.
        let (x, y) = place_on_screen((3, 3), (0, 0), None);
        assert!((0..=FAR).contains(&x) && (0..=FAR).contains(&y));
    }

    #[test]
    fn a_screen_of_another_shape_is_reached_where_it_shows_in_the_picture() {
        // A screen of 16 by 9 in a picture of 16 by 10: 60 rows of black
        // above and below.
        let (picture, screen) = ((1920, 1200), Some((2560, 1440)));
        assert_eq!(place_on_screen((0, 60), picture, screen), (0, 0));
        assert_eq!(place_on_screen((1919, 1139), picture, screen), (FAR, FAR));
        // In the black, the nearest edge.
        assert_eq!(place_on_screen((0, 10), picture, screen), (0, 0));
        assert_eq!(place_on_screen((1919, 1199), picture, screen), (FAR, FAR));
        let (_, middle) = place_on_screen((0, 600), picture, screen);
        assert!((32_700..=32_850).contains(&middle), "{middle}");
        // A taller screen in a wider picture: black on both sides.
        let (x, y) = place_on_screen((240, 0), (1920, 1080), Some((1920, 1440)));
        assert_eq!((x, y), (0, 0));
    }

    // Nothing moves outside Windows, where this runs on a person's own
    // computer as on a runner: what is held is still counted and let go.
    #[cfg(not(windows))]
    #[test]
    fn what_is_held_is_let_go_at_the_end() {
        let mut hands = Hands::new();
        let key =
            |key, down| Input::Key { key, down, modifiers: leto_core::input::Modifiers::default() };
        hands.take(key(Key(u16::from(b'W')), true));
        hands.take(key(Key(u16::from(b'W')), true));
        hands.take(key(Key::SPACE, true));
        hands.take(Input::MouseButton { button: MouseButton::Left, down: true });
        assert_eq!(hands.held(), 3);
        hands.take(key(Key::SPACE, false));
        assert_eq!(hands.held(), 2);
        hands.release();
        assert_eq!(hands.held(), 0);
    }
}
