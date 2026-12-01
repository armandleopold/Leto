//! The desktop that takes the keyboard and the mouse at this moment.
//!
//! Windows shows a desktop of its own where it asks for a password, and
//! another where it asks for an administrator, above the person's. A host
//! that runs as the system may capture them and type there, as Apollo
//! does, once the thread that does it is on that desktop: this puts it
//! there. An ordinary program is never let onto them, and stays where it
//! is.
//!
//! Ported from Apollo (github.com/ClassicOldSong/Apollo),
//! `src/platform/windows/misc.cpp`, `syncThreadDesktop`, at commit
//! adc5c5a0bd80831ce495434bb16aee2cd4175fb8, which is called before the
//! screen is duplicated and when an input is refused.

/// Puts the calling thread on the desktop that takes input now. Returns
/// whether it moved: not when it was there already, nor when Windows does
/// not let it, nor anywhere but on Windows.
///
/// A thread that has a window never moves.
pub fn follow() -> bool {
    #[cfg(windows)]
    return windows::follow();
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
mod windows {
    use std::{cell::Cell, ptr, sync::atomic::AtomicBool, sync::atomic::Ordering};

    use windows_sys::Win32::{
        Foundation::GENERIC_ALL,
        System::{
            StationsAndDesktops::{
                CloseDesktop, DF_ALLOWOTHERACCOUNTHOOK, GetThreadDesktop,
                GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
            },
            Threading::GetCurrentThreadId,
        },
    };

    thread_local! {
        /// The desktop this thread was put on here, kept open while it is
        /// on it.
        static ON: Cell<HDESK> = const { Cell::new(ptr::null_mut()) };
    }

    /// Whether a thread that could not move was told of in the log.
    static TOLD: AtomicBool = AtomicBool::new(false);

    pub fn follow() -> bool {
        // SAFETY: a plain question; what it opens is closed below, or kept
        // while the thread is on it.
        let input = unsafe { OpenInputDesktop(DF_ALLOWOTHERACCOUNTHOOK, 0, GENERIC_ALL) };
        if input.is_null() {
            return false;
        }
        // SAFETY: a plain question about this very thread.
        let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if !current.is_null() && name(current) == name(input) {
            // SAFETY: opened above, and used nowhere.
            unsafe { CloseDesktop(input) };
            return false;
        }
        // SAFETY: a desktop opened above, for this thread.
        if unsafe { SetThreadDesktop(input) } == 0 {
            if !TOLD.swap(true, Ordering::Relaxed) {
                let error = std::io::Error::last_os_error();
                log::warn!("a thread could not follow the desktop that takes input: {error}");
            }
            // SAFETY: opened above, and used nowhere.
            unsafe { CloseDesktop(input) };
            return false;
        }
        let left = ON.replace(input);
        if !left.is_null() {
            // SAFETY: opened here before, and no thread is on it any more.
            unsafe { CloseDesktop(left) };
        }
        log::info!("a thread follows the desktop that takes input, \"{}\"", name(input));
        true
    }

    /// The name of a desktop: `Default` for the person's, `Winlogon` for
    /// the one that asks for a password or for an administrator.
    fn name(desktop: HDESK) -> String {
        let mut name = [0u16; 64];
        let mut needed = 0;
        // SAFETY: room for the name, and its size in bytes.
        let read = unsafe {
            GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                &raw mut needed,
            )
        };
        if read == 0 {
            return String::new();
        }
        let end = name.iter().position(|&letter| letter == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..end])
    }
}
