//! The window of the system where a person chooses a file of this
//! computer. Only Windows is asked for the moment: elsewhere there is none
//! ([`possible`]), and a path is typed.

use std::path::PathBuf;

/// Files of one kind, as the window offers them: what they are called, and
/// how their names end.
#[derive(Debug, Clone, Copy)]
pub struct Kind {
    pub name: &'static str,
    pub ends: &'static [&'static str],
}

/// Whether there is such a window here.
pub const fn possible() -> bool {
    cfg!(windows)
}

/// Shows the window, titled `title`, over the window with the handle
/// `over`, and waits until the person chose a file or closed it: for a
/// thread of its own. A shortcut is given as it is, and not what it leads
/// to.
pub fn file(title: &str, kinds: &[Kind], over: Option<isize>) -> Option<PathBuf> {
    #[cfg(windows)]
    return windows::file(title, kinds, over);
    #[cfg(not(windows))]
    {
        let _ = (title, kinds, over);
        None
    }
}

/// The kinds as Windows reads them: each its name and its endings, each
/// ended by a zero, and a zero after the last.
#[cfg_attr(not(windows), allow(dead_code))]
fn filter(kinds: &[Kind]) -> String {
    let mut written = String::new();
    for kind in kinds {
        let ends: Vec<String> = kind.ends.iter().map(|end| format!("*.{end}")).collect();
        written.push_str(kind.name);
        written.push('\0');
        written.push_str(&ends.join(";"));
        written.push('\0');
    }
    written.push('\0');
    written
}

#[cfg(windows)]
mod windows {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt as _, path::PathBuf, ptr};

    use windows_sys::Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
            OFN_NODEREFERENCELINKS, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
    };

    use super::{Kind, filter};

    pub fn file(title: &str, kinds: &[Kind], over: Option<isize>) -> Option<PathBuf> {
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let filter: Vec<u16> = filter(kinds).encode_utf16().collect();
        let mut chosen = vec![0u16; 32 * 1024];
        let mut asked = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: over.map_or(ptr::null_mut(), |over| over as _),
            lpstrFilter: filter.as_ptr(),
            nFilterIndex: 1,
            lpstrFile: chosen.as_mut_ptr(),
            nMaxFile: chosen.len() as u32,
            lpstrTitle: title.as_ptr(),
            Flags: OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_HIDEREADONLY
                | OFN_NOCHANGEDIR
                | OFN_NODEREFERENCELINKS,
            ..Default::default()
        };
        // SAFETY: the texts end with a zero and outlive the call, and the
        // buffer is as long as said. What shows the folders is COM, which
        // this thread enters, and leaves if it did.
        let done = unsafe {
            let entered = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0;
            let done = GetOpenFileNameW(&raw mut asked);
            if entered {
                CoUninitialize();
            }
            done
        };
        if done == 0 {
            return None;
        }
        let length = chosen.iter().position(|letter| *letter == 0)?;
        (length > 0).then(|| PathBuf::from(OsString::from_wide(&chosen[..length])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_are_written_as_windows_reads_them() {
        let kinds = [
            Kind { name: "Pictures", ends: &["png", "jpg"] },
            Kind { name: "Every file", ends: &["*"] },
        ];
        assert_eq!(filter(&kinds), "Pictures\0*.png;*.jpg\0Every file\0*.*\0\0");
    }
}
