//! Folders of the person signed in on this computer, for a PC shared by
//! Leto that puts there what a device sends.
//!
//! On Windows the host may run as the system, in Leto's service: it then
//! asks Windows for the folders of the person on the screen, and writes
//! there as that person ([`as_person`]), so that what it writes is theirs
//! and goes nowhere they could not write themselves.

use std::{io, path::PathBuf};

/// The desktop of the person signed in, where they see what arrives.
///
/// # Errors
///
/// When nobody is signed in on the screen, or the system names no desktop.
pub fn desktop() -> io::Result<PathBuf> {
    imp::desktop()
}

/// While what this returns lives, this thread does what it does as the
/// person signed in on the screen: where this runs as the system, which
/// alone may. `None` where this runs as that person already, or when
/// nobody is signed in.
pub fn as_person() -> Option<AsPerson> {
    imp::as_person().map(AsPerson)
}

/// See [`as_person`].
pub struct AsPerson(#[allow(dead_code)] imp::Impersonation);

#[cfg(windows)]
mod imp {
    use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr, slice};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{ImpersonateLoggedOnUser, RevertToSelf},
        System::{
            Com::CoTaskMemFree,
            RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken},
        },
        UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath},
    };

    /// A token of Windows, closed with it.
    struct Token(HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: a handle of this program's, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The token of the person on the screen, when this runs as the
    /// system, which alone may ask for it.
    fn person() -> Option<Token> {
        let mut token = ptr::null_mut();
        // SAFETY: the session on the screen, and where its token goes.
        let given = unsafe { WTSQueryUserToken(WTSGetActiveConsoleSessionId(), &raw mut token) };
        (given != 0 && !token.is_null()).then(|| Token(token))
    }

    pub fn desktop() -> io::Result<PathBuf> {
        let person = person();
        let token = person.as_ref().map_or(ptr::null_mut(), |token| token.0);
        let mut path = ptr::null_mut();
        // SAFETY: a folder Windows knows, a token or none, and where the
        // path it makes goes.
        let found = unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, 0, token, &raw mut path) };
        let read = if found >= 0 && !path.is_null() {
            // SAFETY: Windows ends the path with a zero.
            let length = (0..).take_while(|at| unsafe { *path.add(*at) } != 0).count();
            // SAFETY: the characters counted above.
            let wide = unsafe { slice::from_raw_parts(path, length) };
            Ok(PathBuf::from(OsString::from_wide(wide)))
        } else {
            Err(io::Error::from_raw_os_error(found))
        };
        // SAFETY: freed once, as Windows asks, even when it failed.
        unsafe { CoTaskMemFree(path.cast()) };
        // Without a token of someone else's, the folder is the one of
        // whoever runs this. As the system, with nobody signed in, that is
        // the system's own, where nobody looks.
        let systems = |path: &PathBuf| {
            path.to_string_lossy().to_ascii_lowercase().contains("\\systemprofile\\")
        };
        match read {
            Ok(path) if person.is_none() && systems(&path) => {
                Err(io::Error::new(io::ErrorKind::NotFound, "nobody is signed in"))
            }
            read => read,
        }
    }

    /// This thread as the person on the screen, until dropped.
    pub struct Impersonation {
        /// Kept open for as long as this thread is them.
        _token: Token,
    }

    impl Drop for Impersonation {
        fn drop(&mut self) {
            // SAFETY: back to this program's own user, on the same thread.
            unsafe { RevertToSelf() };
        }
    }

    pub fn as_person() -> Option<Impersonation> {
        let token = person()?;
        // SAFETY: a token of the person, for this thread alone.
        (unsafe { ImpersonateLoggedOnUser(token.0) } != 0).then(|| Impersonation { _token: token })
    }
}

#[cfg(not(windows))]
mod imp {
    use std::{env, io, path::PathBuf};

    pub struct Impersonation;

    pub fn as_person() -> Option<Impersonation> {
        None
    }

    /// Where freedesktop.org puts it, or the usual `Desktop` of the home
    /// folder, or the home folder itself when it has none.
    pub fn desktop() -> io::Result<PathBuf> {
        if let Some(folder) = env::var_os("XDG_DESKTOP_DIR").filter(|folder| !folder.is_empty()) {
            return Ok(PathBuf::from(folder));
        }
        let home = env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder"))?;
        let desktop = home.join("Desktop");
        Ok(if desktop.is_dir() { desktop } else { home })
    }
}
