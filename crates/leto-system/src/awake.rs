//! Keeps this device awake while a stream is watched: the system does not
//! go to sleep and the screen stays lit, as for a film, even when its power
//! plan would put them out after a few minutes without a key or the mouse.
//! A game played with a gamepad, or a PC only watched, gives the system no
//! sign that someone is there.
//!
//! On Windows a power request, which `powercfg /requests` lists under the
//! name of `leto.exe` with its reason. On Android the window keeps the
//! screen on. Nothing elsewhere for now.

/// Keeps the system and the screen awake while `awake`, and lets them sleep
/// again when not. Only a change is told: cheap to call every frame.
pub fn keep(awake: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static KEPT: AtomicBool = AtomicBool::new(false);
    let changed = KEPT.swap(awake, Ordering::Relaxed) != awake;
    #[cfg(windows)]
    if changed {
        windows::keep(awake);
    }
    #[cfg(target_os = "android")]
    if changed && let Err(error) = crate::java::screen("awake", awake) {
        log::warn!("Android was not asked to keep the screen on: {error}");
    }
    #[cfg(not(any(windows, target_os = "android")))]
    let _ = changed;
}

#[cfg(windows)]
mod windows {
    use std::sync::Mutex;

    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Power::{
                ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, PowerClearRequest,
                PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired,
                PowerSetRequest, SetThreadExecutionState,
            },
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    };

    /// `POWER_REQUEST_CONTEXT_VERSION`, which windows-sys leaves out.
    const VERSION: u32 = 0;

    /// What the screen and the system are kept awake for, so that the
    /// person who looks finds out.
    const REASON: &str = "Leto shows a stream of another PC";

    /// The power request, made the first time it is needed and kept for as
    /// long as Leto runs: Windows forgets it when Leto ends. Kept as a
    /// number, because a handle cannot be shared between threads otherwise.
    static REQUEST: Mutex<Option<isize>> = Mutex::new(None);

    pub fn keep(awake: bool) {
        let mut request = REQUEST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if request.is_none() {
            *request = create().map(|handle| handle as isize);
        }
        let Some(handle) = *request else {
            // No power request: the thread that draws the window, which
            // calls this, says the same until it says otherwise.
            fallback(awake);
            return;
        };
        let handle = handle as HANDLE;
        let mut done = true;
        for kind in [PowerRequestSystemRequired, PowerRequestDisplayRequired] {
            // SAFETY: the handle is the power request made above, never
            // closed.
            let told = unsafe {
                if awake { PowerSetRequest(handle, kind) } else { PowerClearRequest(handle, kind) }
            };
            done &= told != 0;
        }
        if done {
            log::info!(
                "{}",
                if awake {
                    "Windows is asked to keep the system and the screen awake"
                } else {
                    "Windows may put the system and the screen to sleep again"
                }
            );
        } else {
            log::warn!(
                "Windows did not take the power request: {}",
                std::io::Error::last_os_error()
            );
            fallback(awake);
        }
    }

    fn create() -> Option<HANDLE> {
        let mut reason: Vec<u16> = REASON.encode_utf16().chain([0]).collect();
        let context = REASON_CONTEXT {
            Version: VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: reason.as_mut_ptr() },
        };
        // SAFETY: the context and its string live through the call, which
        // copies the string.
        let handle = unsafe { PowerCreateRequest(&context) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            log::warn!("Windows made no power request: {}", std::io::Error::last_os_error());
            return None;
        }
        Some(handle)
    }

    /// The older way, which holds for the calling thread only.
    fn fallback(awake: bool) {
        let state = if awake {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        // SAFETY: no pointer is handed over.
        if unsafe { SetThreadExecutionState(state) } == 0 {
            log::warn!("Windows was not asked to stay awake either");
        }
    }
}
