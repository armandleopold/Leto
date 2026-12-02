//! A window put away and brought back, for a program that lives on beside
//! the clock once its window is closed.
//!
//! The window is hidden and shown by Windows itself, behind the back of
//! what draws in it: a hidden window is not drawn, so whatever would bring
//! it back from inside is not running. Elsewhere these do nothing.

/// Takes the window off the screen and off the taskbar. `window` is its
/// handle, as Windows gave it.
pub fn hide(window: isize) {
    #[cfg(windows)]
    windows::hide(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Puts the window back on the screen, in front of the others.
pub fn show(window: isize) {
    #[cfg(windows)]
    windows::show(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Puts the window on the screen, above the others, for something that
/// happened by itself and that the person has to see: a device that asks to
/// pair. The keyboard stays with what the person is doing, unless Windows
/// lets it go: the button of the window on the taskbar then flashes.
pub fn raise(window: isize) {
    #[cfg(windows)]
    windows::raise(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Whether a window of this program is the one in front, the one that gets
/// the keys. Asked of Windows itself, so that it is known while the window
/// is hidden and nothing draws. Elsewhere it is taken to be.
pub fn in_front() -> bool {
    #[cfg(windows)]
    return windows::in_front();
    #[cfg(not(windows))]
    true
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::{
        Foundation::HWND,
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic,
            SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SetForegroundWindow, SetWindowPos, ShowWindow,
        },
    };

    pub fn in_front() -> bool {
        // SAFETY: no arguments.
        let window = unsafe { GetForegroundWindow() };
        if window.is_null() {
            return false;
        }
        let mut process = 0;
        // SAFETY: `window` is a window handle, and `process` a number to write.
        unsafe { GetWindowThreadProcessId(window, &mut process) };
        // SAFETY: no arguments.
        process == unsafe { GetCurrentProcessId() }
    }

    pub fn hide(window: isize) {
        // SAFETY: a handle that is no window's makes these calls fail, and
        // nothing else: they take no pointer of Leto's.
        unsafe {
            ShowWindow(window as HWND, SW_HIDE);
        }
    }

    pub fn show(window: isize) {
        // SAFETY: as in `hide`.
        unsafe {
            let window = window as HWND;
            ShowWindow(window, if IsIconic(window) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(window);
        }
    }

    pub fn raise(window: isize) {
        // SAFETY: as in `hide`.
        unsafe {
            let window = window as HWND;
            // Shown without taking the keyboard: a window that is reduced
            // comes back to its size, another stays as it is.
            let shown = if IsIconic(window) != 0 { SW_SHOWNOACTIVATE } else { SW_SHOWNA };
            ShowWindow(window, shown);
            // Above every window, then one among the others again: it is
            // left on top of them, and nothing was taken from the one the
            // person types in.
            let stays = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, stays);
            SetWindowPos(window, HWND_NOTOPMOST, 0, 0, 0, 0, stays);
            // Windows gives it the keyboard when nothing else has it, and
            // flashes its button on the taskbar otherwise.
            SetForegroundWindow(window);
        }
    }
}
