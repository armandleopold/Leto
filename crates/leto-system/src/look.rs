//! Whether the system wants its apps light or dark, and hearing of it at
//! once when that changes: from its settings, or from a program that turns
//! them at a given hour, as the Light Switch of PowerToys does.
//!
//! Windows only. There, winit asks `ShouldAppsUseDarkMode` when the message
//! `WM_SETTINGCHANGE` comes, and that function still gives the look from
//! before the change: seen on Windows Server 2025, it gives the new one only
//! by `WM_THEMECHANGED`, which comes next and winit does not listen to. A
//! program that sends each message once leaves the window in the old look.
//! The setting itself is in the registry, so it is read there, and Windows
//! is asked to say when it is written. Elsewhere this finds nothing, and
//! what winit says of the system stands.

/// Listens to the system's setting from now on, and calls `wake` each time
/// it changed. Called once, when the app starts.
pub fn watch(wake: impl Fn() + Send + 'static) {
    #[cfg(windows)]
    windows::watch(wake);
    #[cfg(not(windows))]
    drop(wake);
}

/// Whether apps are to be dark, or `None` where the system does not say
/// here. Cheap to call every frame.
pub fn dark() -> Option<bool> {
    #[cfg(windows)]
    return windows::dark();
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
mod windows {
    use std::{
        io, ptr,
        sync::atomic::{AtomicU8, Ordering},
    };

    use windows_sys::{
        Win32::{
            Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0},
            System::{
                Registry::{
                    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE,
                    REG_NOTIFY_CHANGE_LAST_SET, RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW,
                    RegNotifyChangeKeyValue, RegOpenKeyExW,
                },
                Threading::{CreateEventW, INFINITE, WaitForSingleObject},
            },
        },
        core::{PCWSTR, w},
    };

    /// Where Windows keeps what the person chose under "Colours".
    const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    /// 0 for dark apps, 1 for light ones.
    const VALUE: PCWSTR = w!("AppsUseLightTheme");

    const UNKNOWN: u8 = 0;
    const LIGHT: u8 = 1;
    const DARK: u8 = 2;

    /// What was last read.
    static LOOK: AtomicU8 = AtomicU8::new(UNKNOWN);

    pub fn dark() -> Option<bool> {
        match LOOK.load(Ordering::Relaxed) {
            LIGHT => Some(false),
            DARK => Some(true),
            _ => None,
        }
    }

    pub fn watch(wake: impl Fn() + Send + 'static) {
        let key = match Key::open(KEY) {
            Ok(key) => key,
            Err(error) => {
                log::info!("Windows does not say whether apps are light or dark: {error}");
                return;
            }
        };
        // Read before the first frame, which is then in the right look.
        keep(key.dark());
        let watcher = std::thread::Builder::new().name("look".to_owned()).spawn(move || {
            let error = key.follow(|dark| {
                if keep(dark) {
                    log::info!("Windows turned its apps {}", if dark { "dark" } else { "light" });
                    wake();
                }
                true
            });
            if let Err(error) = error {
                log::warn!("Windows no longer says when apps turn light or dark: {error}");
            }
            // An answer that is no longer kept up to date is worse than
            // winit's.
            LOOK.store(UNKNOWN, Ordering::Relaxed);
        });
        if let Err(error) = watcher {
            log::warn!("Nothing listens for apps turning light or dark: {error}");
            LOOK.store(UNKNOWN, Ordering::Relaxed);
        }
    }

    /// Keeps what was read, and says whether it changed.
    fn keep(dark: bool) -> bool {
        let look = if dark { DARK } else { LIGHT };
        LOOK.swap(look, Ordering::Relaxed) != look
    }

    /// A key of the registry, open to be read and listened to.
    struct Key(HKEY);

    // SAFETY: a key of the registry may be used from any thread.
    unsafe impl Send for Key {}

    impl Key {
        fn open(path: PCWSTR) -> io::Result<Self> {
            let mut key = ptr::null_mut();
            // SAFETY: `path` ends with a zero, and `key` outlives the call.
            let result = unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, path, 0, KEY_NOTIFY | KEY_QUERY_VALUE, &mut key)
            };
            done(result).map(|()| Self(key))
        }

        /// Whether apps are to be dark. Without the value they are light,
        /// as Windows takes it.
        fn dark(&self) -> bool {
            let mut light = 1_u32;
            let mut size = size_of::<u32>() as u32;
            // SAFETY: the key is open, and `light` has the `size` bytes that
            // a value of this type takes.
            let result = unsafe {
                RegGetValueW(
                    self.0,
                    ptr::null(),
                    VALUE,
                    RRF_RT_REG_DWORD,
                    ptr::null_mut(),
                    (&raw mut light).cast(),
                    &mut size,
                )
            };
            result == ERROR_SUCCESS && light == 0
        }

        /// Tells `heard` what the setting is, now and each time something in
        /// the key was written, for as long as it answers yes.
        fn follow(&self, mut heard: impl FnMut(bool) -> bool) -> io::Result<()> {
            let written = Event::new()?;
            loop {
                // Asked before the setting is read, so that nothing written
                // in between is missed.
                // SAFETY: the key and the event are open, and this thread,
                // which Windows ties the request to, waits for it below.
                done(unsafe {
                    RegNotifyChangeKeyValue(self.0, 0, REG_NOTIFY_CHANGE_LAST_SET, written.0, 1)
                })?;
                if !heard(self.dark()) {
                    return Ok(());
                }
                // SAFETY: the event is open.
                if unsafe { WaitForSingleObject(written.0, INFINITE) } != WAIT_OBJECT_0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the key was opened by `open`, and is closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    /// What Windows sets when the key was written, and that waiting for it
    /// sets back.
    struct Event(HANDLE);

    impl Event {
        fn new() -> io::Result<Self> {
            // SAFETY: an event with no name and no attributes takes no
            // pointer.
            let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
            if event.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(event)) }
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: the event was made by `new`, and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn done(result: u32) -> io::Result<()> {
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result.cast_signed()))
        }
    }

    #[cfg(test)]
    mod tests {
        use std::{sync::mpsc, time::Duration};

        use windows_sys::Win32::System::Registry::{REG_DWORD, RegDeleteTreeW, RegSetKeyValueW};

        use super::*;

        /// A key of the tests' own: the look of the PC that runs them is
        /// left alone.
        const TRIAL: PCWSTR = w!(r"Software\Leto look test");

        fn write(light: u32) {
            // SAFETY: the names end with a zero and the value has the size
            // that is given.
            let result = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    TRIAL,
                    VALUE,
                    REG_DWORD,
                    (&raw const light).cast(),
                    size_of::<u32>() as u32,
                )
            };
            done(result).expect("the tests may write a key of their own");
        }

        #[test]
        fn a_look_written_by_another_program_is_heard_with_no_message_to_a_window() {
            write(1);
            let key = Key::open(TRIAL).expect("the key was just made");
            let (told, heard) = mpsc::channel();
            let follower = std::thread::spawn(move || key.follow(|dark| told.send(dark).is_ok()));
            let next = || heard.recv_timeout(Duration::from_secs(20)).expect("the look is told");
            assert!(!next());
            for light in [0, 1, 0] {
                write(light);
                // One write may be told of twice, never not at all.
                while next() != (light == 0) {}
            }
            drop(heard);
            write(1);
            follower.join().expect("it does not panic").expect("Windows kept telling");
            // SAFETY: the name ends with a zero.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, TRIAL) };
        }
    }
}
