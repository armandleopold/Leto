//! Which graphics cards of this PC come with an OpenGL driver of their own.
//!
//! Windows only. There, the driver of a card names its OpenGL driver in the
//! registry (`OpenGLDriverName`, in the key of the card's driver under
//! `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-…}`), where Windows
//! looks for it when a program asks for OpenGL. Without one, a program gets
//! Windows' own OpenGL, which stops at 1.1, or the one Microsoft makes out of
//! Direct3D 12 (`OpenGLOn12.dll`, from the Store). Elsewhere this finds
//! nothing.

/// A graphics card that is there now, or what Windows takes for one: a
/// driver of virtual screens is one too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    /// The OpenGL driver it declares, if any, or why that cannot be read.
    pub driver: Result<Option<String>, String>,
}

/// The graphics cards that are there now, each with the OpenGL driver it
/// declares. One that was taken out is not among them, though Windows
/// remembers it. `None` where OpenGL drivers are not declared that way.
///
/// # Errors
///
/// When Windows does not list them: why, in words for a log.
pub fn cards() -> Option<Result<Vec<Card>, String>> {
    #[cfg(windows)]
    return Some(windows::cards());
    #[cfg(not(windows))]
    None
}

/// The first name in `value`, a text of the registry or a list of them, each
/// ending in a zero. `None` when it holds none.
#[cfg(any(windows, test))]
fn first_name(value: &[u16]) -> Option<String> {
    value
        .split(|&unit| unit == 0)
        .map(|name| String::from_utf16_lossy(name).trim().to_owned())
        .find(|name| !name.is_empty())
}

#[cfg(windows)]
mod windows {
    use std::{io, ptr};

    use windows_sys::{
        Win32::{
            Devices::DeviceAndDriverInstallation::{
                DICS_FLAG_GLOBAL, DIGCF_PRESENT, DIREG_DRV, HDEVINFO, SP_DEVINFO_DATA,
                SPDRP_DEVICEDESC, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
                SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey,
            },
            Foundation::{
                ERROR_FILE_NOT_FOUND, ERROR_KEY_DOES_NOT_EXIST, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
                GetLastError, INVALID_HANDLE_VALUE,
            },
            System::Registry::{
                HKEY, KEY_QUERY_VALUE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegCloseKey,
                RegGetValueW,
            },
        },
        core::{GUID, PCWSTR, w},
    };

    use super::{Card, first_name};

    /// The kind of device a graphics card is.
    const DISPLAY: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);
    const VALUE: PCWSTR = w!("OpenGLDriverName");

    /// `error` of Windows, in its words.
    fn said(error: u32) -> String {
        io::Error::from_raw_os_error(error.cast_signed()).to_string()
    }

    /// A list of devices, given back with it.
    struct Devices(HDEVINFO);

    impl Drop for Devices {
        fn drop(&mut self) {
            // SAFETY: a list Windows made, given back once.
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    /// The key a card's driver keeps in the registry, open to be read.
    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a key Windows opened, closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    pub fn cards() -> Result<Vec<Card>, String> {
        // SAFETY: the kind of device outlives the call.
        let list =
            unsafe { SetupDiGetClassDevsW(&DISPLAY, ptr::null(), ptr::null_mut(), DIGCF_PRESENT) };
        if list == INVALID_HANDLE_VALUE as isize {
            // SAFETY: a plain call.
            return Err(said(unsafe { GetLastError() }));
        }
        let devices = Devices(list);
        let mut cards = Vec::new();
        for index in 0.. {
            let mut device = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            // SAFETY: the list, and room for one device.
            if unsafe { SetupDiEnumDeviceInfo(devices.0, index, &raw mut device) } == 0 {
                // SAFETY: a plain call.
                match unsafe { GetLastError() } {
                    ERROR_NO_MORE_ITEMS => break,
                    error => return Err(said(error)),
                }
            }
            cards.push(Card { name: name(&devices, &device), driver: driver(&devices, &device) });
        }
        Ok(cards)
    }

    /// What Windows calls `device`.
    fn name(devices: &Devices, device: &SP_DEVINFO_DATA) -> String {
        let mut text = [0_u16; 256];
        // SAFETY: a device of the list, and `text` with the size it has. What
        // is longer is refused and leaves no name.
        let read = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                devices.0,
                device,
                SPDRP_DEVICEDESC,
                ptr::null_mut(),
                text.as_mut_ptr().cast(),
                size_of_val(&text) as u32,
                ptr::null_mut(),
            )
        };
        (read != 0).then(|| first_name(&text)).flatten().unwrap_or_else(|| "no name".to_owned())
    }

    /// The OpenGL driver `device` declares.
    fn driver(devices: &Devices, device: &SP_DEVINFO_DATA) -> Result<Option<String>, String> {
        // SAFETY: a device of the list.
        let key = unsafe {
            SetupDiOpenDevRegKey(devices.0, device, DICS_FLAG_GLOBAL, 0, DIREG_DRV, KEY_QUERY_VALUE)
        };
        if key == INVALID_HANDLE_VALUE {
            // SAFETY: a plain call.
            return match unsafe { GetLastError() } {
                // A device without a driver declares nothing.
                ERROR_KEY_DOES_NOT_EXIST | ERROR_FILE_NOT_FOUND => Ok(None),
                error => Err(said(error)),
            };
        }
        let key = Key(key);
        // Room for a path, or a list of a few.
        let mut text = [0_u16; 2048];
        let mut size = size_of_val(&text) as u32;
        // SAFETY: the key is open, and `text` has `size` bytes, of which
        // Windows fills no more and says how many it did.
        let read = unsafe {
            RegGetValueW(
                key.0,
                ptr::null(),
                VALUE,
                RRF_RT_REG_SZ | RRF_RT_REG_MULTI_SZ,
                ptr::null_mut(),
                text.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        match read {
            ERROR_SUCCESS => Ok(first_name(&text[..(size as usize / 2).min(text.len())])),
            ERROR_FILE_NOT_FOUND => Ok(None),
            error => Err(said(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn a_value_with_nothing_in_it_names_no_driver() {
        for empty in ["", "\0", "\0\0", " \0"] {
            assert_eq!(first_name(&wide(empty)), None, "{empty:?}");
        }
    }

    #[test]
    fn the_first_driver_of_a_text_or_a_list_is_named() {
        assert_eq!(first_name(&wide("nvoglv64.dll\0")).as_deref(), Some("nvoglv64.dll"));
        assert_eq!(first_name(&wide("a.dll\0b.dll\0\0")).as_deref(), Some("a.dll"));
    }

    /// Run on the pipeline's Windows, on both kinds of processor: whatever
    /// its cards are, they are read.
    #[test]
    fn windows_lists_its_cards_and_nothing_else_does() {
        let cards = cards();
        assert_eq!(cards.is_some(), cfg!(windows));
        if let Some(cards) = cards {
            for card in cards.expect("Windows lists its graphics cards") {
                println!("{card:?}");
                card.driver.expect("what the card declares can be read");
            }
        }
    }
}
