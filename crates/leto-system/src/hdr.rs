//! Whether a screen shows HDR (brightness far beyond that of paper, and
//! more colours), and switching it on for a screen Leto made.
//!
//! Windows has a switch for it on each screen, in its settings. While it
//! is on, everything on that screen is mixed with more than eight bits for
//! each colour, and a program that captures the screen can have them all.
//!
//! Only Windows is asked. Elsewhere no screen is said to show HDR.

/// Whether the screen Windows calls `name` (`\\.\DISPLAY5`) shows HDR at
/// this moment.
pub fn of_screen(name: &str) -> bool {
    #[cfg(windows)]
    return system::of_screen(name);
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
}

/// Whether the screen the active window of the calling thread is on shows
/// HDR at this moment, or the main screen when it has no window. Call it
/// from the thread of Leto's window.
pub fn of_active_window() -> bool {
    #[cfg(windows)]
    return system::of_active_window();
    #[cfg(not(windows))]
    false
}

/// Switches HDR on or off on the screen `name`, and waits for it to be
/// done. Nothing happens on one that is already as asked.
///
/// # Errors
///
/// Why it stays as it was, in words.
pub fn switch(name: &str, on: bool) -> Result<(), String> {
    #[cfg(windows)]
    return system::switch(name, on);
    #[cfg(not(windows))]
    {
        let _ = (name, on);
        Err("only the screens of Windows are switched to HDR".to_owned())
    }
}

/// What Windows says of the colours of a screen.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Said {
    /// The screen can show HDR.
    can: bool,
    /// It does.
    does: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Said {
    /// The answer of Windows since 11 24H2, which tells HDR from the wider
    /// colours a screen may show without it: `highDynamicRangeSupported`,
    /// and the `activeColorMode` that is HDR.
    const fn since_24h2(bits: u32, mode: u32) -> Self {
        Self { can: bits & (1 << 4) != 0, does: mode == 2 }
    }

    /// The answer of the Windows before: `advancedColorSupported` and
    /// `advancedColorEnabled`, less `wideColorEnforced`, which is wider
    /// colours without HDR.
    const fn before(bits: u32) -> Self {
        let wide = bits & (1 << 2) != 0;
        Self { can: bits & 1 != 0 && !wide, does: bits & (1 << 1) != 0 && !wide }
    }
}

#[cfg(windows)]
mod system {
    use std::{
        mem, thread,
        time::{Duration, Instant},
    };

    use windows_sys::Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_DEVICE_INFO_TYPE,
            DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_PATH_INFO,
            DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
        },
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW, MonitorFromWindow,
        },
        UI::Input::KeyboardAndMouse::GetActiveWindow,
    };

    use super::Said;
    use crate::virtual_screen::system::{paths, source_of};

    // What Windows 11 24H2 added, by the numbers and the shapes its header
    // (`wingdi.h`) gives them. An older Windows refuses both.
    const GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = 15;
    const SET_HDR_STATE: DISPLAYCONFIG_DEVICE_INFO_TYPE = 16;

    #[repr(C)]
    struct AdvancedColorInfo2 {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        bits: u32,
        encoding: i32,
        bits_per_channel: u32,
        mode: u32,
    }

    /// What HDR is switched with, since 24H2 and before: both are this.
    #[repr(C)]
    struct State {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        on: u32,
    }

    /// How long Windows may take to switch a screen.
    const SWITCHED_WITHIN: Duration = Duration::from_secs(2);

    fn header<T>(
        kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
        path: &DISPLAYCONFIG_PATH_INFO,
    ) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: kind,
            size: size_of::<T>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        }
    }

    /// What Windows says of the screen at the end of `path`.
    fn said(path: &DISPLAYCONFIG_PATH_INFO) -> Option<Said> {
        let mut info = AdvancedColorInfo2 {
            header: header::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2, path),
            bits: 0,
            encoding: 0,
            bits_per_channel: 0,
            mode: 0,
        };
        // SAFETY: a question whose size and kind are said at its start.
        if unsafe { DisplayConfigGetDeviceInfo(&mut info.header) } == 0 {
            return Some(Said::since_24h2(info.bits, info.mode));
        }
        // SAFETY: a plain structure of numbers, for which zeros are fine.
        let mut info: DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO = unsafe { mem::zeroed() };
        info.header = header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            path,
        );
        // SAFETY: as above, and the bits are read as the number they are.
        unsafe {
            (DisplayConfigGetDeviceInfo(&mut info.header) == 0)
                .then(|| Said::before(info.Anonymous.value))
        }
    }

    fn path_of(name: &str) -> Option<DISPLAYCONFIG_PATH_INFO> {
        paths()?.into_iter().find(|path| source_of(path).as_deref() == Some(name))
    }

    pub fn of_screen(name: &str) -> bool {
        path_of(name).and_then(|path| said(&path)).is_some_and(|said| said.does)
    }

    pub fn of_active_window() -> bool {
        // SAFETY: a plain structure of numbers, for which zeros are fine;
        // Windows is told its size, and the screen is one it just gave.
        let name = unsafe {
            let screen = MonitorFromWindow(GetActiveWindow(), MONITOR_DEFAULTTOPRIMARY);
            let mut about: MONITORINFOEXW = mem::zeroed();
            about.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(screen, (&raw mut about).cast()) == 0 {
                return false;
            }
            about.szDevice
        };
        let end = name.iter().position(|&letter| letter == 0).unwrap_or(name.len());
        of_screen(&String::from_utf16_lossy(&name[..end]))
    }

    pub fn switch(name: &str, on: bool) -> Result<(), String> {
        let path = path_of(name).ok_or_else(|| format!("Windows shows no screen {name}"))?;
        let said_now = said(&path).ok_or("Windows does not say whether the screen shows HDR")?;
        if said_now.does == on {
            return Ok(());
        }
        if on && !said_now.can {
            return Err("Windows says that this screen cannot show HDR".to_owned());
        }
        let ask = |kind| {
            let state = State { header: header::<State>(kind, &path), on: u32::from(on) };
            // SAFETY: what is asked says its size and its kind at its start.
            unsafe { DisplayConfigSetDeviceInfo(&state.header) }
        };
        let mut answer = ask(SET_HDR_STATE);
        if answer != 0 {
            answer = ask(DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE);
        }
        if answer != 0 {
            return Err(format!("Windows did not switch the screen (error {answer})"));
        }
        let asked = Instant::now();
        while of_screen(name) != on {
            if asked.elapsed() >= SWITCHED_WITHIN {
                return Err("Windows took it, and the screen stays as it was".to_owned());
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_windows_is_asked_has_the_sizes_of_its_header() {
            assert_eq!(size_of::<DISPLAYCONFIG_DEVICE_INFO_HEADER>(), 20);
            assert_eq!(size_of::<AdvancedColorInfo2>(), 36);
            assert_eq!(size_of::<State>(), 24);
        }

        #[test]
        fn windows_says_whether_each_of_its_screens_shows_hdr() {
            for path in paths().expect("Windows says") {
                let Some(name) = source_of(&path) else { continue };
                println!("{name}: {:?}", said(&path));
                // Asked for what it already is, nothing is switched.
                if said(&path).is_some() {
                    assert_eq!(switch(&name, of_screen(&name)), Ok(()));
                }
            }
            assert!(!of_screen("no screen"));
            assert!(switch("no screen", true).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_is_told_from_the_wider_colours_a_screen_shows_without_it() {
        // Supported and active, with the mode of ordinary, wider and HDR.
        assert_eq!(Said::since_24h2(0b0001_0001, 0), Said { can: true, does: false });
        assert_eq!(Said::since_24h2(0b1101_0011, 1), Said { can: true, does: false });
        assert_eq!(Said::since_24h2(0b0011_0011, 2), Said { can: true, does: true });
        assert_eq!(Said::since_24h2(0, 0), Said { can: false, does: false });
        assert_eq!(Said::before(0b01), Said { can: true, does: false });
        assert_eq!(Said::before(0b11), Said { can: true, does: true });
        assert_eq!(Said::before(0b111), Said { can: false, does: false });
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_no_screen_shows_hdr() {
        assert!(!of_screen("a screen"));
        assert!(!of_active_window());
        assert!(switch("a screen", true).is_err());
    }
}
