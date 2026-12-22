//! SudoVDA, the driver that makes the screens of `virtual_screen`, put in
//! Windows and taken out of it: what Leto's installer does, as an
//! administrator.
//!
//! The driver is signed by who makes it, with a certificate no authority
//! vouches for: Windows takes it only once that certificate is among those
//! it trusts, which is what Apollo's installer does too. The certificate
//! may only sign programs, and goes away with the driver.
//!
//! The same steps as Apollo's `install.bat` and `uninstall.bat`
//! (github.com/ClassicOldSong/Apollo, `src_assets/windows/drivers/sudovda`),
//! asked of Windows directly instead of through its `nefconc.exe`.

use std::path::Path;

/// What [`put_in`] found or did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutIn {
    /// A driver Leto can talk to was there: it stays as it is.
    AlreadyThere,
    Done,
    /// It is in, and answers once Windows has started again.
    AfterRestart,
}

/// Puts the driver whose files are in `folder` in Windows, unless one that
/// answers Leto is there.
///
/// # Errors
///
/// When Windows refuses a step: which one, in words for a log.
pub fn put_in(folder: &Path) -> Result<PutIn, String> {
    #[cfg(windows)]
    return windows::put_in(folder);
    #[cfg(not(windows))]
    {
        let _ = folder;
        Err("only Windows takes this driver".to_owned())
    }
}

/// Takes the driver out of Windows, and its certificate. Returns whether
/// Windows has to start again.
///
/// # Errors
///
/// When Windows refuses to take the driver out.
pub fn take_out() -> Result<bool, String> {
    #[cfg(windows)]
    return windows::take_out();
    #[cfg(not(windows))]
    Err("only Windows has this driver".to_owned())
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::OsStr,
        io, iter,
        os::windows::{ffi::OsStrExt as _, process::CommandExt as _},
        path::{Path, PathBuf},
        process::Command,
        ptr, thread,
        time::{Duration, Instant},
    };

    use windows_sys::{
        Win32::{
            Devices::DeviceAndDriverInstallation::{
                DICD_GENERATE_ID, DIF_REGISTERDEVICE, DiUninstallDevice, HDEVINFO,
                INSTALLFLAG_NONINTERACTIVE, SP_DEVINFO_DATA, SPDRP_HARDWAREID,
                SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW,
                SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
                SetupDiGetDeviceRegistryPropertyW, SetupDiSetDeviceRegistryPropertyW,
                UpdateDriverForPlugAndPlayDevicesW,
            },
            Foundation::{ERROR_NO_MORE_ITEMS, INVALID_HANDLE_VALUE},
            System::Threading::CREATE_NO_WINDOW,
        },
        core::GUID,
    };

    use super::PutIn;
    use crate::virtual_screen;

    /// What Windows knows the device by, and the kind of device it is: a
    /// graphics card.
    const HARDWARE: &str = r"root\sudomaker\sudovda";
    const DISPLAY: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);

    const DRIVER: &str = "SudoVDA.inf";
    const CERTIFICATE: &str = "sudovda.cer";

    /// The SHA-1 of that certificate, which it is taken away by.
    const FINGERPRINT: &str = "3c918fc73525ad8b1521b6db26b71f694277cc49";

    /// Where Windows keeps the certificates it trusts, and those whose
    /// drivers it takes without asking.
    const TRUSTED: [&str; 2] = ["Root", "TrustedPublisher"];

    /// How long the driver is given to answer once it is in.
    const ANSWERS_IN: Duration = Duration::from_secs(15);

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain(iter::once(0)).collect()
    }

    fn last(what: &str) -> String {
        format!("{what}: {}", io::Error::last_os_error())
    }

    /// A list of devices, given back with it.
    struct Devices(HDEVINFO);

    impl Drop for Devices {
        fn drop(&mut self) {
            // SAFETY: a list Windows made, given back once.
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    impl Devices {
        fn taken(list: HDEVINFO, what: &str) -> Result<Self, String> {
            if list == INVALID_HANDLE_VALUE as isize { Err(last(what)) } else { Ok(Self(list)) }
        }

        /// Every graphics card this PC knows, there or not.
        fn known() -> Result<Self, String> {
            // SAFETY: the kind of device outlives the call.
            let list = unsafe { SetupDiGetClassDevsW(&DISPLAY, ptr::null(), ptr::null_mut(), 0) };
            Self::taken(list, "Windows does not list its devices")
        }

        /// The ones of the driver.
        fn ours(&self) -> Vec<SP_DEVINFO_DATA> {
            (0..)
                .map_while(|index| {
                    let mut device = empty();
                    // SAFETY: the list, and room for one device.
                    let more = unsafe { SetupDiEnumDeviceInfo(self.0, index, &raw mut device) };
                    (more != 0).then_some(device)
                })
                .filter(|device| self.is_ours(device))
                .collect()
        }

        fn is_ours(&self, device: &SP_DEVINFO_DATA) -> bool {
            let mut names = [0u16; 512];
            // SAFETY: a device of the list, and room for its names with
            // the size of it.
            let known = unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    self.0,
                    device,
                    SPDRP_HARDWAREID,
                    ptr::null_mut(),
                    names.as_mut_ptr().cast(),
                    size_of_val(&names) as u32,
                    ptr::null_mut(),
                )
            };
            known != 0
                && names
                    .split(|letter| *letter == 0)
                    .any(|name| String::from_utf16_lossy(name).eq_ignore_ascii_case(HARDWARE))
        }

        /// Takes `device` out. Returns whether Windows has to start again.
        fn take_out(&self, device: &SP_DEVINFO_DATA) -> Result<bool, String> {
            let mut restart = 0;
            // SAFETY: a device of the list.
            let done =
                unsafe { DiUninstallDevice(ptr::null_mut(), self.0, device, 0, &raw mut restart) };
            if done == 0 {
                return Err(last("Windows does not take the device out"));
            }
            Ok(restart != 0)
        }
    }

    fn empty() -> SP_DEVINFO_DATA {
        SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() }
    }

    pub fn put_in(folder: &Path) -> Result<PutIn, String> {
        if virtual_screen::driver() {
            return Ok(PutIn::AlreadyThere);
        }
        // Windows wants the whole path.
        let folder = std::path::absolute(folder).map_err(|error| error.to_string())?;
        let driver = folder.join(DRIVER);
        if !driver.is_file() {
            return Err(format!("{} is not there", driver.display()));
        }
        let certificate = folder.join(CERTIFICATE);
        for store in TRUSTED {
            certutil(&["-f", "-addstore", store, &certificate.to_string_lossy()])?;
        }
        // One whose driver does not answer is there: it gets this one.
        if !Devices::known()?.ours().is_empty() {
            return update(&driver);
        }
        let (devices, device) = make()?;
        update(&driver).inspect_err(|_| {
            // A device with no driver would stay in the list of Windows.
            let _ = devices.take_out(&device);
        })
    }

    /// Makes the device the driver is for: nothing is plugged in that
    /// Windows could find by itself.
    fn make() -> Result<(Devices, SP_DEVINFO_DATA), String> {
        // SAFETY: the kind of device outlives the call.
        let list = unsafe { SetupDiCreateDeviceInfoList(&DISPLAY, ptr::null_mut()) };
        let devices = Devices::taken(list, "Windows does not make a list of devices")?;
        let mut device = empty();
        let name = wide("Display");
        // SAFETY: the name ends with a zero, and room for the device.
        let made = unsafe {
            SetupDiCreateDeviceInfoW(
                devices.0,
                name.as_ptr(),
                &DISPLAY,
                ptr::null(),
                ptr::null_mut(),
                DICD_GENERATE_ID,
                &raw mut device,
            )
        };
        if made == 0 {
            return Err(last("Windows does not make the device"));
        }
        // A list of names, which ends with an empty one.
        let mut names = wide(HARDWARE);
        names.push(0);
        // SAFETY: the device made above, and its names with their size.
        let named = unsafe {
            SetupDiSetDeviceRegistryPropertyW(
                devices.0,
                &raw mut device,
                SPDRP_HARDWAREID,
                names.as_ptr().cast(),
                size_of_val(names.as_slice()) as u32,
            )
        };
        if named == 0 {
            return Err(last("Windows does not name the device"));
        }
        // SAFETY: the same device.
        if unsafe { SetupDiCallClassInstaller(DIF_REGISTERDEVICE, devices.0, &device) } == 0 {
            return Err(last("Windows does not take the device in"));
        }
        Ok((devices, device))
    }

    /// Gives the device its driver, and waits until it answers.
    fn update(driver: &Path) -> Result<PutIn, String> {
        let (hardware, driver) = (wide(HARDWARE), wide(driver));
        let mut restart = 0;
        // SAFETY: both texts end with a zero, and room for the answer.
        let done = unsafe {
            UpdateDriverForPlugAndPlayDevicesW(
                ptr::null_mut(),
                hardware.as_ptr(),
                driver.as_ptr(),
                INSTALLFLAG_NONINTERACTIVE,
                &raw mut restart,
            )
        };
        if done == 0 {
            let error = io::Error::last_os_error();
            // Windows has this very driver, or a later one.
            if error.raw_os_error() != Some(ERROR_NO_MORE_ITEMS as i32) {
                return Err(format!("Windows does not take the driver: {error}"));
            }
        }
        if restart != 0 {
            return Ok(PutIn::AfterRestart);
        }
        let since = Instant::now();
        while !virtual_screen::driver() {
            if since.elapsed() >= ANSWERS_IN {
                return Err("the driver is in Windows, and does not answer".to_owned());
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(PutIn::Done)
    }

    pub fn take_out() -> Result<bool, String> {
        let devices = Devices::known()?;
        let mut restart = false;
        for device in devices.ours() {
            restart |= devices.take_out(&device)?;
        }
        for store in TRUSTED {
            if let Err(error) = certutil(&["-f", "-delstore", store, FINGERPRINT]) {
                log::warn!("the certificate of the driver stays in {store}: {error}");
            }
        }
        Ok(restart)
    }

    /// Asks Windows' own tool for certificates one thing.
    fn certutil(arguments: &[&str]) -> Result<(), String> {
        let windows = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let done = Command::new(windows.join(r"System32\certutil.exe"))
            .args(arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|error| format!("certutil does not start: {error}"))?;
        if done.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&done.stdout);
        Err(format!("certutil refused ({}): {}", done.status, said.trim()))
    }
}
