//! What the owner of a PC lets each device do on it, when Leto itself
//! streams that PC: the same bits as Apollo's, so that every client of
//! Apollo understands them, and two of Leto's own, for the camera and the
//! microphone, which Apollo has no word for.

use leto_core::input::Input;

use crate::{
    apollo::{self, Right},
    server::permission::{
        CAMERA, CLIPBOARD_READ, CLIPBOARD_SET, FILES, GAMEPAD, KEYBOARD, LAUNCH_APPS, LIST_APPS,
        MICROPHONE, MOUSE, VIEW_STREAMS,
    },
};

/// What Leto's own host does for a device, in the groups the device's page
/// shows. Apollo's touch, pen and commands are not among them: this host
/// takes none, from anyone.
pub const RIGHTS: [(&str, &[Right]); 4] = [
    (
        "Apps",
        &[
            Right { bit: LIST_APPS, name: "List the apps", comes_with: VIEW_STREAMS | LAUNCH_APPS },
            Right { bit: VIEW_STREAMS, name: "Watch a stream", comes_with: LAUNCH_APPS },
            Right { bit: LAUNCH_APPS, name: "Start apps", comes_with: 0 },
        ],
    ),
    (
        "On the PC",
        &[
            Right { bit: CLIPBOARD_SET, name: "Write the clipboard", comes_with: 0 },
            Right { bit: CLIPBOARD_READ, name: "Read the clipboard", comes_with: 0 },
            Right { bit: FILES, name: "Send files", comes_with: 0 },
        ],
    ),
    (
        "Sharing",
        &[
            Right { bit: MICROPHONE, name: "Share its microphone", comes_with: 0 },
            Right { bit: CAMERA, name: "Share its camera", comes_with: 0 },
        ],
    ),
    (
        "Input",
        &[
            Right { bit: GAMEPAD, name: "Gamepad", comes_with: 0 },
            Right { bit: MOUSE, name: "Mouse", comes_with: 0 },
            Right { bit: KEYBOARD, name: "Keyboard", comes_with: 0 },
        ],
    ),
];

/// What a device may do once it is paired, until the owner of the PC lets
/// it do more: Apollo's rule.
pub const AT_FIRST: u32 = LIST_APPS | VIEW_STREAMS;

/// All of [`RIGHTS`].
pub const EVERY_RIGHT: u32 = {
    let mut every = 0;
    let mut group = 0;
    while group < RIGHTS.len() {
        let mut right = 0;
        while right < RIGHTS[group].1.len() {
            every |= RIGHTS[group].1[right].bit;
            right += 1;
        }
        group += 1;
    }
    every
};

/// `rights` as a device is told them: without those Apollo has no word for.
pub(crate) const fn as_apollo_says(rights: u32) -> u32 {
    rights & apollo::EVERY_RIGHT
}

/// The right a device needs for this.
pub(crate) const fn needed_for(input: &Input) -> u32 {
    match input {
        Input::Key { .. } => KEYBOARD,
        Input::MouseMove { .. }
        | Input::MousePosition { .. }
        | Input::MouseButton { .. }
        | Input::Scroll { .. } => MOUSE,
        Input::GamepadArrived { .. } | Input::Gamepad { .. } | Input::GamepadLeft { .. } => GAMEPAD,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rights_apollo_has_too_are_where_apollo_keeps_them() {
        for right in apollo::RIGHTS.iter().flat_map(|(_, rights)| rights.iter()) {
            let ours = RIGHTS.iter().flat_map(|(_, rights)| rights.iter());
            for our in ours.filter(|our| our.name == right.name) {
                assert_eq!(our, right);
            }
        }
        // Leto's own are none of Apollo's, and are not told to a device.
        assert_eq!(apollo::EVERY_RIGHT & (CAMERA | MICROPHONE), 0);
        assert_eq!(as_apollo_says(EVERY_RIGHT) & (CAMERA | MICROPHONE), 0);
        assert_eq!(as_apollo_says(EVERY_RIGHT) & LAUNCH_APPS, LAUNCH_APPS);
        // Some clients read the number as a signed one.
        assert!(i32::try_from(EVERY_RIGHT).is_ok());
    }
}
