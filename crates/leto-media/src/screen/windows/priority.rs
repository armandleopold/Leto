//! The place of this program among those that share the graphics card.
//!
//! A game that keeps the card busy makes every picture of a stream wait
//! for its own, at the capture, at the shader that prepares it and at the
//! encoder. Windows serves the programs of a higher class first. It is
//! asked for the class Sunshine asks for on cards of NVIDIA, "high"
//! (`src/platform/windows/display_base.cpp`, read for this and not
//! copied): the one above, "realtime", is known there to freeze their
//! encoder.

use std::{ffi::c_void, sync::Once};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID, NTSTATUS,
            SetLastError, WIN32_ERROR,
        },
        Security::{
            AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
            SE_INC_BASE_PRIORITY_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
            TOKEN_PRIVILEGES, TOKEN_QUERY,
        },
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{s, w},
};

/// `D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH` of Windows' `d3dkmthk.h`.
const HIGH: i32 = 4;

type SetClass = unsafe extern "system" fn(process: HANDLE, class: i32) -> NTSTATUS;

/// Has the graphics card serve this program before the others, once and
/// for as long as it runs. Windows may refuse it to a program without the
/// rights of an administrator: the stream then goes on as it can.
pub fn raise() {
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        if let Err(error) = allowed() {
            log::debug!("this program may not ask for a higher priority: {}", error.message());
        }
        match high() {
            Ok(()) => log::info!("the graphics card serves Leto before the other programs"),
            Err(error) => log::info!(
                "Windows does not let Leto go before the other programs on the graphics card, and \
                 a game that fills it may slow the stream: {}",
                error.message()
            ),
        }
    });
}

/// Switches on the right to ask for a higher priority, for a program that
/// has it: it comes switched off.
fn allowed() -> windows::core::Result<()> {
    // SAFETY: plain calls about this very process, with structures made
    // here in full, and what is opened is closed.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let switched = (|| {
            let mut right = LUID::default();
            LookupPrivilegeValueW(None, SE_INC_BASE_PRIORITY_NAME, &mut right)?;
            let on = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: right, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            // It succeeds too when the program has no such right, and says
            // so only here.
            SetLastError(WIN32_ERROR(0));
            AdjustTokenPrivileges(token, false, Some(&on), 0, None, None)?;
            match GetLastError() {
                ERROR_NOT_ALL_ASSIGNED => Err(ERROR_NOT_ALL_ASSIGNED.into()),
                _ => Ok(()),
            }
        })();
        let _ = CloseHandle(token);
        switched
    }
}

fn high() -> windows::core::Result<()> {
    // SAFETY: a function of Windows' own `gdi32.dll`, looked for where
    // Windows keeps it, and called as its documentation declares it.
    unsafe {
        let gdi = LoadLibraryExW(w!("gdi32.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let found = GetProcAddress(gdi, s!("D3DKMTSetProcessSchedulingPriorityClass"))
            .ok_or_else(windows::core::Error::from_thread)?;
        let set = std::mem::transmute::<*const c_void, SetClass>(found as *const c_void);
        set(GetCurrentProcess(), HIGH).ok()
    }
}

#[cfg(test)]
mod tests {
    // The runners have the rights of an administrator, and Windows there
    // is one that knows the function.
    #[test]
    fn windows_gives_the_priority_to_a_program_that_may_have_it() {
        let allowed = super::allowed();
        let high = super::high();
        println!("allowed {allowed:?}, high {high:?}");
        if std::env::var_os("CI").is_some() {
            allowed.expect("the right is switched on");
            high.expect("the priority is given");
        }
    }
}
