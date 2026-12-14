//! A message the person has to read, for a program that could not open its
//! window: on Windows a box of Windows' own, which needs no graphics card,
//! over whatever is on the screen. Elsewhere the message goes to the
//! terminal, where a program started from one is read.

/// Shows `text` under `title` and waits until the person closes it.
pub fn show(title: &str, text: &str) {
    #[cfg(windows)]
    windows::show(title, text);
    #[cfg(not(windows))]
    eprintln!("{title}: {text}");
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    };

    /// `text` as Windows reads it: UTF-16, ended by a zero.
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    pub fn show(title: &str, text: &str) {
        let (title, text) = (wide(title), wide(text));
        // SAFETY: both strings end with a zero and outlive the call; no
        // owner window, since the program has none.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
            );
        }
    }
}
