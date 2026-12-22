//! The programs that run from a folder, ended so that their files can be
//! replaced: what Leto's installer asks before it puts another version in.
//!
//! Windows lets nobody replace a program that runs. The one that asked for
//! the update may be Leto itself, so nothing is waited for: they are ended.

use std::{io, path::Path};

/// Ends every program that runs from `folder` or a folder in it, but this
/// one and the one that started it, and waits until their files are free:
/// an installer that Leto fetched for itself runs from there too. Returns
/// how many there were.
///
/// # Errors
///
/// When Windows does not list them, or does not let one be ended.
pub fn end_all_in(folder: &Path) -> io::Result<usize> {
    #[cfg(windows)]
    return windows::end_all_in(folder);
    #[cfg(not(windows))]
    {
        let _ = folder;
        Ok(0)
    }
}

/// Whether the program at `program` is in `folder`, as Windows compares
/// paths: capitals do not count.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_in(program: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('\\').to_lowercase();
    program.to_lowercase().strip_prefix(&folder).is_some_and(|rest| rest.starts_with('\\'))
}

#[cfg(windows)]
mod windows {
    use std::{io, path::Path};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
                TerminateProcess, WaitForSingleObject,
            },
        },
    };

    /// How long a program is given to be gone once it was ended.
    const GONE_IN: u32 = 10_000;

    /// A handle of Windows, closed with it.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a handle of this program's, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn end_all_in(folder: &Path) -> io::Result<usize> {
        let folder = folder.to_string_lossy();
        let mut ended = 0;
        let all = all()?;
        let own = std::process::id();
        let asked_by = all.iter().find(|(id, _)| *id == own).map(|(_, parent)| *parent);
        for (id, _) in all {
            if id == own
                || Some(id) == asked_by
                || !path(id).is_some_and(|path| super::is_in(&path, &folder))
            {
                continue;
            }
            end(id)?;
            ended += 1;
        }
        Ok(ended)
    }

    /// Every program that runs, by its number, with the one that started it.
    fn all() -> io::Result<Vec<(u32, u32)>> {
        // SAFETY: a list of the programs, closed below.
        let list = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if list == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let list = Owned(list);
        let mut entry =
            PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut all = Vec::new();
        // SAFETY: the list, and room for one entry of the size it says.
        let mut more = unsafe { Process32FirstW(list.0, &raw mut entry) };
        while more != 0 {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
            // SAFETY: as above.
            more = unsafe { Process32NextW(list.0, &raw mut entry) };
        }
        Ok(all)
    }

    /// Where the program of this number is, unless it is gone or Windows'
    /// own.
    fn path(id: u32) -> Option<String> {
        // SAFETY: a plain question; the answer is closed.
        let program = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        if program.is_null() {
            return None;
        }
        let program = Owned(program);
        let mut path = vec![0u16; 32_768];
        let mut length = path.len() as u32;
        // SAFETY: room for the longest path there is, and its length.
        let known = unsafe {
            QueryFullProcessImageNameW(
                program.0,
                PROCESS_NAME_WIN32,
                path.as_mut_ptr(),
                &raw mut length,
            )
        };
        (known != 0).then(|| String::from_utf16_lossy(&path[..length as usize]))
    }

    fn end(id: u32) -> io::Result<()> {
        // SAFETY: a program found above; the answer is closed.
        let program = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, id) };
        if program.is_null() {
            let error = io::Error::last_os_error();
            // Gone by itself meanwhile.
            return if path(id).is_none() { Ok(()) } else { Err(error) };
        }
        let program = Owned(program);
        // SAFETY: the program opened above. One that is ending already
        // refuses, and is waited for all the same.
        let ended = unsafe { TerminateProcess(program.0, 0) } != 0;
        let refused = io::Error::last_os_error();
        // SAFETY: the same program.
        if unsafe { WaitForSingleObject(program.0, GONE_IN) } == WAIT_OBJECT_0 {
            return Ok(());
        }
        Err(if ended {
            io::Error::new(io::ErrorKind::TimedOut, "a program of Leto does not end")
        } else {
            refused
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_in_a_folder_whatever_its_capitals() {
        let folder = r"C:\Program Files\Leto";
        assert!(is_in(r"C:\Program Files\Leto\leto.exe", folder));
        assert!(is_in(r"c:\program files\LETO\dist\a.exe", r"C:\Program Files\Leto\"));
        assert!(!is_in(r"C:\Program Files\Leto 2\leto.exe", folder));
        assert!(!is_in(r"C:\Users\A\Leto\leto.exe", folder));
    }
}
