//! Leto started again with the rights of an administrator, for what
//! Windows keeps from an ordinary program: the settings of an Apollo under
//! `Program Files`, and setting up Leto's own service. Windows asks the
//! person first. Elsewhere this does nothing.

use std::io;

/// Asks Windows to start this program again as administrator. Returns
/// whether it did: the person may say no. The one that asked then has to
/// end, so that only one Leto runs.
pub fn restart_as_administrator() -> bool {
    #[cfg(windows)]
    return windows::restart();
    #[cfg(not(windows))]
    false
}

/// Has this program do one thing as administrator, `arguments` saying
/// what, and waits until it is done: its code, as it ends, or `None` when
/// the person did not let it. Windows asks the person first, so this is
/// for a thread that may wait.
///
/// # Errors
///
/// When Windows could not start it, and anywhere but on Windows.
pub fn run_as_administrator(arguments: &[&str]) -> io::Result<Option<u32>> {
    #[cfg(windows)]
    return windows::run(arguments);
    #[cfg(not(windows))]
    {
        let _ = arguments;
        Err(io::Error::new(io::ErrorKind::Unsupported, "only Windows has administrators here"))
    }
}

#[cfg(windows)]
mod windows {
    use std::{io, iter, os::windows::ffi::OsStrExt as _, ptr};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED},
        System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                ShellExecuteExW, ShellExecuteW,
            },
            WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL},
        },
    };

    use crate::service::quoted;

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(iter::once(0)).collect()
    }

    pub fn restart() -> bool {
        let Ok(program) = std::env::current_exe() else { return false };
        let (verb, program) = (wide("runas".as_ref()), wide(program.as_os_str()));
        // SAFETY: both strings end with a zero and outlive the call, and
        // the other pointers may be null.
        let started = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                program.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Windows answers with more than 32 when it started the program.
        started as usize > 32
    }

    pub fn run(arguments: &[&str]) -> io::Result<Option<u32>> {
        let program = std::env::current_exe()?;
        let written: Vec<String> = arguments.iter().map(|argument| quoted(argument)).collect();
        let (verb, file) = (wide("runas".as_ref()), wide(program.as_os_str()));
        let parameters = wide(written.join(" ").as_ref());
        let mut asked = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpParameters: parameters.as_ptr(),
            nShow: SW_HIDE,
            ..Default::default()
        };
        // SAFETY: the strings end with a zero and outlive the call, and
        // the rest is described in full.
        if unsafe { ShellExecuteExW(&raw mut asked) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
                return Ok(None);
            }
            return Err(error);
        }
        if asked.hProcess.is_null() {
            return Err(io::Error::other("Windows did not say what it started"));
        }
        let mut code = 0;
        // SAFETY: the process Windows started, waited for, asked how it
        // ended, and let go.
        unsafe {
            WaitForSingleObject(asked.hProcess, INFINITE);
            GetExitCodeProcess(asked.hProcess, &raw mut code);
            CloseHandle(asked.hProcess);
        }
        Ok(Some(code))
    }
}
