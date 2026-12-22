//! The gamepads of a device, plugged into this PC as if they were its own:
//! what a shared PC does with what a device's gamepads did.
//!
//! Windows has no way for an ordinary program to be a gamepad: a driver is
//! one for it. That driver is ViGEmBus, the one Sunshine and Apollo use
//! and install. Leto asks it for an Xbox 360 gamepad per gamepad of the
//! device, which every game understands, and tells it what the buttons,
//! the triggers and the sticks do. Without the driver nothing is plugged,
//! and [`driver`] says so.
//!
//! What is not done: a PlayStation gamepad stays an Xbox one on the PC,
//! and what a game makes a gamepad feel (its motors) is not sent back.
//!
//! Elsewhere than on Windows nothing is plugged, and only the count is
//! kept.

use std::collections::BTreeMap;

use leto_core::input::{GamepadButtons, GamepadState, Input};

/// How many gamepads a device may have, as hosts count them.
pub const MOST: u8 = 16;

/// Whether this system lets Leto plug gamepads at all.
pub const fn possible() -> bool {
    cfg!(windows)
}

/// Whether the driver that plugs gamepads answers on this PC. Asked when
/// wanted: it is quick, and the driver may be installed while Leto runs.
pub fn driver() -> bool {
    possible() && system::Bus::open().is_ok()
}

/// What a gamepad tells Windows of itself, in the shape the driver takes:
/// the one of an Xbox 360 gamepad.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
struct Report {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_x: i16,
    left_y: i16,
    right_x: i16,
    right_y: i16,
}

/// The buttons of an Xbox 360 gamepad, as it numbers them.
const BUTTONS: [(GamepadButtons, u16); 15] = [
    (GamepadButtons::UP, 0x0001),
    (GamepadButtons::DOWN, 0x0002),
    (GamepadButtons::LEFT, 0x0004),
    (GamepadButtons::RIGHT, 0x0008),
    (GamepadButtons::START, 0x0010),
    (GamepadButtons::BACK, 0x0020),
    (GamepadButtons::LEFT_STICK, 0x0040),
    (GamepadButtons::RIGHT_STICK, 0x0080),
    (GamepadButtons::LEFT_SHOULDER, 0x0100),
    (GamepadButtons::RIGHT_SHOULDER, 0x0200),
    (GamepadButtons::GUIDE, 0x0400),
    (GamepadButtons::A, 0x1000),
    (GamepadButtons::B, 0x2000),
    (GamepadButtons::X, 0x4000),
    (GamepadButtons::Y, 0x8000),
];

/// What a gamepad in `state` tells Windows.
fn report(state: &GamepadState) -> Report {
    let buttons = BUTTONS
        .iter()
        .filter(|(ours, _)| state.buttons.contains(*ours))
        .fold(0, |held, (_, theirs)| held | theirs);
    // A number that is none is a stick at rest. The cast stops at the ends.
    let stick = |value: f32| (value * f32::from(i16::MAX)).round() as i16;
    let trigger = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Report {
        buttons,
        left_trigger: trigger(state.left_trigger),
        right_trigger: trigger(state.right_trigger),
        // To the right and up count up, on a device as on Windows.
        left_x: stick(state.left_stick[0]),
        left_y: stick(state.left_stick[1]),
        right_x: stick(state.right_stick[0]),
        right_y: stick(state.right_stick[1]),
    }
}

/// One gamepad plugged into this PC.
#[derive(Debug)]
struct Plugged {
    /// The number the driver knows it by.
    serial: u32,
    /// What it last told Windows: the same is not told twice.
    told: Report,
}

/// The gamepads of one device on this PC. They are unplugged when this is
/// dropped: a gamepad must not stay on the PC, a stick pushed, because a
/// stream ended.
#[derive(Debug, Default)]
pub struct Pads {
    /// The driver, asked for at the first gamepad.
    bus: Option<system::Bus>,
    plugged: BTreeMap<u8, Plugged>,
    /// The gamepads that could not be plugged, by their numbers: not tried
    /// again at each thing they do, which is many times a second.
    refused: u16,
}

impl Pads {
    pub fn new() -> Self {
        Self::default()
    }

    /// Does on this PC what a gamepad of a device did. The rest is not
    /// taken here.
    pub fn take(&mut self, input: Input) {
        match input {
            Input::GamepadArrived { number, .. } => self.plug(number),
            Input::Gamepad { number, state } => {
                // A device that does not say its gamepads arrive: the first
                // thing one does is its arrival.
                self.plug(number);
                let Some(pad) = self.plugged.get_mut(&number) else { return };
                let report = report(&state);
                if report == pad.told {
                    return;
                }
                if let Some(bus) = &self.bus
                    && let Err(error) = bus.tell(pad.serial, report)
                {
                    // Told again with the next thing it does, even the same.
                    log::trace!("gamepad {number} was not heard by the driver: error {error}");
                    return;
                }
                pad.told = report;
            }
            Input::GamepadLeft { number } => self.unplug(number),
            Input::Key { .. }
            | Input::MouseMove { .. }
            | Input::MousePosition { .. }
            | Input::MouseButton { .. }
            | Input::Scroll { .. } => {}
        }
    }

    fn plug(&mut self, number: u8) {
        if number >= MOST || self.plugged.contains_key(&number) || self.refused & (1 << number) != 0
        {
            return;
        }
        if self.bus.is_none() {
            match system::Bus::open() {
                Ok(bus) => self.bus = Some(bus),
                Err(error) => {
                    // Every gamepad would be answered the same.
                    self.refused = u16::MAX;
                    log::warn!("the gamepads of the device are not plugged into this PC: {error}");
                    return;
                }
            }
        }
        let Some(bus) = &self.bus else { return };
        match bus.plug() {
            Ok(serial) => {
                log::info!("gamepad {number} of the device is plugged into this PC");
                self.plugged.insert(number, Plugged { serial, told: Report::default() });
            }
            Err(error) => {
                self.refused |= 1 << number;
                log::warn!("gamepad {number} could not be plugged into this PC: error {error}");
            }
        }
    }

    fn unplug(&mut self, number: u8) {
        if number < MOST {
            // It may come back, and be plugged then.
            self.refused &= !(1 << number);
        }
        let Some(pad) = self.plugged.remove(&number) else { return };
        if let Some(bus) = &self.bus
            && let Err(error) = bus.unplug(pad.serial)
        {
            log::debug!("gamepad {number} was not unplugged by the driver: error {error}");
        }
        log::info!("gamepad {number} of the device is unplugged from this PC");
    }

    /// Unplugs every gamepad, and lets go of the driver.
    pub fn release(&mut self) {
        let numbers: Vec<u8> = self.plugged.keys().copied().collect();
        for number in numbers {
            self.unplug(number);
        }
        self.refused = 0;
        self.bus = None;
    }

    /// How many gamepads are plugged at this moment.
    pub fn plugged(&self) -> usize {
        self.plugged.len()
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(windows)]
mod system {
    use std::fmt;

    use windows_sys::{
        Win32::Foundation::{ERROR_DEVICE_HARDWARE_ERROR, ERROR_INVALID_PARAMETER},
        core::GUID,
    };

    use super::Report;
    use crate::driver::{self, Device, NotFound};

    /// The name ViGEmBus is found by among the devices of a PC.
    const BUS: GUID = GUID {
        data1: 0x96E4_2B22,
        data2: 0xF5E9,
        data3: 0x42F8,
        data4: [0xB0, 0x43, 0xED, 0x0F, 0x93, 0x2F, 0x01, 0x4F],
    };

    // What the driver is asked, as its own header numbers it.
    const PLUG: u32 = 0x002A_A004;
    const UNPLUG: u32 = 0x002A_A008;
    const CHECK_VERSION: u32 = 0x002A_A00C;
    const WAIT_READY: u32 = 0x002A_A010;
    const TELL: u32 = 0x002A_A808;

    /// The version of its own words the driver must speak.
    const VERSION: u32 = 0x0001;
    /// An Xbox 360 gamepad on a wire, and who made it: Microsoft's own.
    const XBOX_360: i32 = 0;
    const MICROSOFT: u16 = 0x045E;
    const XBOX_360_PAD: u16 = 0x028E;

    /// How many numbers are tried for a new gamepad. The driver numbers
    /// every gamepad of the PC, those of other programs too, and gives no
    /// free number: each is asked for in turn. Apollo beside Leto holds a
    /// few.
    const NUMBERS: u32 = 256;

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct CheckVersion {
        size: u32,
        version: u32,
    }

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct PlugIn {
        size: u32,
        serial: u32,
        kind: i32,
        vendor: u16,
        product: u16,
    }

    /// What unplugging and waiting for a gamepad both take.
    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Named {
        size: u32,
        serial: u32,
    }

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Told {
        size: u32,
        serial: u32,
        report: Report,
    }

    /// Why no gamepad is plugged.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct NoBus(NotFound);

    impl fmt::Display for NoBus {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.0 {
                NotFound::Missing => f.write_str("the ViGEmBus driver is not on this PC"),
                NotFound::Closed(error) => {
                    write!(f, "Windows did not open the ViGEmBus driver (error {error})")
                }
                NotFound::Refused => {
                    f.write_str("the ViGEmBus driver of this PC is not one Leto can talk to")
                }
            }
        }
    }

    /// The driver, open. It unplugs what was left plugged through it when
    /// it is closed.
    #[derive(Debug)]
    pub struct Bus(Device);

    impl Bus {
        pub fn open() -> Result<Self, NoBus> {
            let speaks = |device: &Device| {
                let check =
                    CheckVersion { size: size_of::<CheckVersion>() as u32, version: VERSION };
                device.ask(CHECK_VERSION, &check, &mut ()).is_ok()
            };
            driver::find(&BUS, speaks).map(Self).map_err(NoBus)
        }

        fn ask<T: Copy>(&self, what: u32, asked: &T) -> Result<(), u32> {
            self.0.ask(what, asked, &mut ())
        }

        /// Plugs an Xbox 360 gamepad, and returns the number the driver
        /// knows it by, once Windows has it.
        pub fn plug(&self) -> Result<u32, u32> {
            let mut last = 0;
            for serial in 1..=NUMBERS {
                let plug = PlugIn {
                    size: size_of::<PlugIn>() as u32,
                    serial,
                    kind: XBOX_360,
                    vendor: MICROSOFT,
                    product: XBOX_360_PAD,
                };
                if let Err(error) = self.ask(PLUG, &plug) {
                    // Taken, most of the time: the next one, then.
                    last = error;
                    continue;
                }
                let ready = Named { size: size_of::<Named>() as u32, serial };
                match self.ask(WAIT_READY, &ready) {
                    // A driver from before it could be asked that.
                    Ok(()) | Err(ERROR_INVALID_PARAMETER) => {}
                    // The driver waits for a second, and the first gamepad a
                    // PC ever sees takes Windows longer: it looks for what
                    // drives one. It stays plugged, and is heard then.
                    Err(ERROR_DEVICE_HARDWARE_ERROR) => {
                        log::info!("Windows is still getting the gamepad ready");
                    }
                    Err(error) => {
                        let _ = self.unplug(serial);
                        return Err(error);
                    }
                }
                return Ok(serial);
            }
            Err(last)
        }

        pub fn unplug(&self, serial: u32) -> Result<(), u32> {
            self.ask(UNPLUG, &Named { size: size_of::<Named>() as u32, serial })
        }

        pub fn tell(&self, serial: u32, report: Report) -> Result<(), u32> {
            self.ask(TELL, &Told { size: size_of::<Told>() as u32, serial, report })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_the_driver_is_told_has_the_sizes_it_expects() {
            assert_eq!(size_of::<CheckVersion>(), 8);
            assert_eq!(size_of::<PlugIn>(), 16);
            assert_eq!(size_of::<Named>(), 8);
            assert_eq!(size_of::<Told>(), 20);
        }
    }
}

/// Elsewhere than on Windows: a driver that plugs nothing and counts, for
/// what is kept of the gamepads to be the same everywhere.
#[cfg(not(windows))]
mod system {
    use std::{cell::Cell, fmt};

    use super::Report;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum NoBus {}

    impl fmt::Display for NoBus {
        fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
            match *self {}
        }
    }

    #[derive(Debug, Default)]
    pub struct Bus {
        next: Cell<u32>,
    }

    impl Bus {
        #[allow(clippy::unnecessary_wraps)]
        pub fn open() -> Result<Self, NoBus> {
            Ok(Self::default())
        }

        #[allow(clippy::unnecessary_wraps)]
        pub fn plug(&self) -> Result<u32, u32> {
            self.next.set(self.next.get() + 1);
            Ok(self.next.get())
        }

        #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
        pub fn unplug(&self, _: u32) -> Result<(), u32> {
            Ok(())
        }

        #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
        pub fn tell(&self, _: u32, _: Report) -> Result<(), u32> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use leto_core::input::{GamepadKind, Key, Modifiers};

    use super::*;

    fn state(buttons: GamepadButtons) -> GamepadState {
        GamepadState { buttons, ..GamepadState::default() }
    }

    #[test]
    fn every_button_is_the_one_of_an_xbox_gamepad() {
        assert_eq!(size_of::<Report>(), 12);
        assert_eq!(report(&state(GamepadButtons::NONE)), Report::default());
        assert_eq!(report(&state(GamepadButtons::A)).buttons, 0x1000);
        assert_eq!(report(&state(GamepadButtons::Y)).buttons, 0x8000);
        assert_eq!(report(&state(GamepadButtons::UP)).buttons, 0x0001);
        assert_eq!(report(&state(GamepadButtons::START)).buttons, 0x0010);
        assert_eq!(report(&state(GamepadButtons::BACK)).buttons, 0x0020);
        assert_eq!(report(&state(GamepadButtons::GUIDE)).buttons, 0x0400);
        assert_eq!(
            report(&state(GamepadButtons::LEFT_SHOULDER.with(GamepadButtons::B))).buttons,
            0x2100
        );
        // Each button Leto knows has a place, and no two share one.
        let mut all = 0u16;
        for button in GamepadButtons::EACH {
            let one = report(&state(button)).buttons;
            assert_eq!(one.count_ones(), 1, "{button:?}");
            assert_eq!(all & one, 0, "{button:?}");
            all |= one;
        }
    }

    #[test]
    fn sticks_and_triggers_reach_their_ends_and_no_further() {
        let pushed = report(&GamepadState {
            left_trigger: 1.0,
            right_trigger: 0.5,
            left_stick: [1.0, -1.0],
            right_stick: [0.0, 0.25],
            ..GamepadState::default()
        });
        assert_eq!((pushed.left_trigger, pushed.right_trigger), (255, 128));
        assert_eq!((pushed.left_x, pushed.left_y), (i16::MAX, -i16::MAX));
        assert_eq!((pushed.right_x, pushed.right_y), (0, 8192));
        // What a device sends beyond the ends, and what is no number.
        let beyond = report(&GamepadState {
            left_trigger: 7.0,
            right_trigger: -1.0,
            left_stick: [-1.5, 3.0],
            right_stick: [f32::NAN, f32::from(i16::MIN) / f32::from(i16::MAX)],
            ..GamepadState::default()
        });
        assert_eq!((beyond.left_trigger, beyond.right_trigger), (255, 0));
        assert_eq!((beyond.left_x, beyond.left_y), (i16::MIN, i16::MAX));
        assert_eq!((beyond.right_x, beyond.right_y), (0, i16::MIN));
    }

    /// How many gamepads `asked` for are plugged where this runs: all of
    /// them where a driver answers, and none on a Windows without it. The
    /// pipeline has it only where Leto's installer was tried, which
    /// `LETO_TRY_DRIVERS` says: it must answer then.
    fn expected(asked: usize) -> usize {
        assert!(std::env::var_os("LETO_TRY_DRIVERS").is_none() || driver(), "no driver");
        if cfg!(windows) && !driver() { 0 } else { asked }
    }

    #[test]
    fn gamepads_are_plugged_as_they_arrive_and_unplugged_as_they_leave() {
        let mut pads = Pads::new();
        pads.take(Input::GamepadArrived { number: 0, kind: GamepadKind::Xbox });
        pads.take(Input::GamepadArrived { number: 0, kind: GamepadKind::Xbox });
        assert_eq!(pads.plugged(), expected(1));
        // A second one that only says what it does.
        pads.take(Input::Gamepad { number: 1, state: state(GamepadButtons::A) });
        pads.take(Input::Gamepad { number: 1, state: state(GamepadButtons::NONE) });
        assert_eq!(pads.plugged(), expected(2));
        pads.take(Input::GamepadLeft { number: 0 });
        assert_eq!(pads.plugged(), expected(1));
        // One that was never there leaves nothing.
        pads.take(Input::GamepadLeft { number: 9 });
        assert_eq!(pads.plugged(), expected(1));
        pads.release();
        assert_eq!(pads.plugged(), 0);
        // And the next stream plugs its own.
        pads.take(Input::GamepadArrived { number: 3, kind: GamepadKind::PlayStation });
        assert_eq!(pads.plugged(), expected(1));
    }

    /// What a game asks Windows, on a PC that has the driver: the pipeline
    /// has it where Leto's installer was tried, which `LETO_TRY_DRIVERS`
    /// says.
    #[cfg(windows)]
    #[test]
    fn a_game_sees_what_a_gamepad_does() {
        use std::time::{Duration, Instant};

        use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};

        if std::env::var_os("LETO_TRY_DRIVERS").is_none() {
            return;
        }
        let held = || {
            (0..4).any(|user| {
                let mut seen = XINPUT_STATE::default();
                // SAFETY: room for what the gamepad does.
                let there = unsafe { XInputGetState(user, &raw mut seen) } == 0;
                there && seen.Gamepad.wButtons & 0x1000 != 0
            })
        };
        let mut pads = Pads::new();
        let since = Instant::now();
        while !held() {
            // Windows gets the first gamepad it ever sees ready first.
            if since.elapsed() >= Duration::from_secs(40) {
                // What Windows made of it, while it is plugged.
                let asked = "Get-PnpDevice -PresentOnly | Where-Object InstanceId -match \
                             'VID_045E|VIGEM|IG_' | Format-List Status, Problem, Class, \
                             FriendlyName, InstanceId, Service; \
                             Get-ChildItem C:\\Windows\\INF\\xusb*, \
                             C:\\Windows\\System32\\drivers\\xusb*";
                let said = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-Command", asked])
                    .output()
                    .map(|said| String::from_utf8_lossy(&said.stdout).into_owned());
                panic!("no game sees the button: {said:?}");
            }
            pads.take(Input::Gamepad { number: 0, state: state(GamepadButtons::NONE) });
            pads.take(Input::Gamepad { number: 0, state: state(GamepadButtons::A) });
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("a game sees the button after {} ms", since.elapsed().as_millis());
    }

    #[test]
    fn what_is_no_gamepad_plugs_none() {
        let mut pads = Pads::new();
        pads.take(Input::GamepadArrived { number: MOST, kind: GamepadKind::Unknown });
        pads.take(Input::Gamepad { number: 200, state: state(GamepadButtons::A) });
        pads.take(Input::Key { key: Key::ENTER, down: true, modifiers: Modifiers::default() });
        pads.take(Input::MouseMove { dx: 3, dy: 4 });
        assert_eq!(pads.plugged(), 0);
    }
}
