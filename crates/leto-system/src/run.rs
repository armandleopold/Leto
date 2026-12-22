//! Commands a shared PC runs for a device: what starts an app, and what
//! puts things back once it closes, as Sunshine and Apollo run them.
//!
//! They run as the person signed in to the PC, never as the system: Leto's
//! host runs as the system when Windows started it as a service, and Steam
//! started as the system would be nobody's Steam. On Windows a command goes
//! through `cmd.exe`, which reads it as Sunshine's would be read, and an
//! address such as `steam://open/bigpicture` is handed to whatever opens it.
//! Elsewhere it goes through `sh`.

use std::{io, path::Path, time::Duration};

/// A command that was started, with everything it started in turn.
pub struct Running {
    inner: imp::Running,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Running").finish_non_exhaustive()
    }
}

impl Running {
    /// Waits until it ends, `patience` at most. Says whether it ended.
    pub fn wait(&mut self, patience: Duration) -> bool {
        self.inner.wait(patience)
    }

    /// Ends it, and what it started.
    pub fn end(&mut self) {
        self.inner.end();
    }
}

/// Starts `line` as the person signed in to this PC, in `folder` when one
/// is given, and does not wait for it.
///
/// # Errors
///
/// When it cannot be started: no one is signed in, or the system refuses.
pub fn start(line: &str, folder: Option<&Path>) -> io::Result<Running> {
    imp::start(line, folder).map(|inner| Running { inner })
}

/// Starts the program at `program` as the person signed in to this PC,
/// with their ordinary rights, and leaves it: what the installer, which
/// runs as an administrator or as the system, opens the app with.
///
/// # Errors
///
/// When nobody is signed in where this runs, or the system refuses. It is
/// never started with the rights of this program instead.
pub fn open(program: &Path) -> io::Result<()> {
    imp::open(program)
}

/// What `cmd.exe` is given for `line`: an address is opened with `start`,
/// as a double click would, and anything else runs as written. With `/s`,
/// `cmd.exe` takes away the outer quotes alone, whatever quotes `line` has.
pub fn cmd_line(line: &str) -> String {
    let line = line.trim();
    if is_address(line) {
        format!("/s /c \"start \"\" \"{line}\"\"")
    } else {
        format!("/s /c \"{line}\"")
    }
}

/// `line` is an address such as `steam://open/bigpicture`, opened by the
/// program that takes its scheme, and not a program to run.
fn is_address(line: &str) -> bool {
    let Some((scheme, _)) = line.split_once("://") else { return false };
    scheme.len() > 1
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !line.contains(char::is_whitespace)
}

#[cfg(not(windows))]
mod imp {
    use std::{
        io,
        path::Path,
        process::{Child, Command},
        thread,
        time::{Duration, Instant},
    };

    pub struct Running(Child);

    pub fn start(line: &str, folder: Option<&Path>) -> io::Result<Running> {
        let mut command = Command::new("sh");
        command.arg("-c").arg(line);
        if let Some(folder) = folder {
            command.current_dir(folder);
        }
        command.spawn().map(Running)
    }

    pub fn open(program: &Path) -> io::Result<()> {
        Command::new(program).spawn().map(drop)
    }

    impl Running {
        pub fn wait(&mut self, patience: Duration) -> bool {
            let until = Instant::now() + patience;
            loop {
                if matches!(self.0.try_wait(), Ok(Some(_)) | Err(_)) {
                    return true;
                }
                if Instant::now() >= until {
                    return false;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }

        pub fn end(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(windows)]
#[allow(clippy::cast_possible_truncation)]
mod imp {
    use std::{
        ffi::OsStr,
        io, iter,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        ptr,
        time::Duration,
    };

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        Security::{
            DuplicateTokenEx, SecurityImpersonation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
            TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary,
        },
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject},
            RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken},
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED,
                CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW,
                CreateProcessWithTokenW, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, STARTUPINFOW, TerminateProcess,
                WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    };

    /// A handle of Windows, closed with it.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a handle of this program's, closed once.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    // SAFETY: handles may be used from any thread.
    unsafe impl Send for Owned {}

    pub struct Running {
        process: Owned,
        /// Everything it starts stays in it, to be ended with it.
        job: Owned,
    }

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain(iter::once(0)).collect()
    }

    /// `cmd.exe`, where Windows keeps it.
    fn cmd() -> PathBuf {
        let mut folder = [0u16; 260];
        // SAFETY: the buffer and its length.
        let length = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), folder.len() as u32) };
        let folder = String::from_utf16_lossy(&folder[..(length as usize).min(folder.len())]);
        if folder.is_empty() {
            PathBuf::from("C:\\Windows\\System32\\cmd.exe")
        } else {
            Path::new(&folder).join("cmd.exe")
        }
    }

    /// The token of the person on the screen, when this runs as the system,
    /// which alone may ask for it. `None` when this runs as that person
    /// already, or when nobody is signed in.
    fn person() -> Option<Owned> {
        let mut token = ptr::null_mut();
        // SAFETY: the session on the screen, and where its token goes.
        let given = unsafe { WTSQueryUserToken(WTSGetActiveConsoleSessionId(), &raw mut token) };
        (given != 0).then(|| Owned(token))
    }

    /// The token of the desktop of the session this runs in, copied so that
    /// a program can be started with it: the person's, with the rights
    /// they have before Windows asks them for more. An administrator may.
    fn desktop() -> io::Result<Owned> {
        // SAFETY: plain questions, with room for the answers; the handles
        // are closed with their owners.
        unsafe {
            let mut id = 0;
            let window = GetShellWindow();
            if window.is_null() || GetWindowThreadProcessId(window, &raw mut id) == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "nobody is signed in on the screen",
                ));
            }
            let shell = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if shell.is_null() {
                return Err(io::Error::last_os_error());
            }
            let shell = Owned(shell);
            let mut own = ptr::null_mut();
            if OpenProcessToken(shell.0, TOKEN_DUPLICATE, &raw mut own) == 0 {
                return Err(io::Error::last_os_error());
            }
            let own = Owned(own);
            let mut token = ptr::null_mut();
            let rights = TOKEN_QUERY
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;
            if DuplicateTokenEx(
                own.0,
                rights,
                ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &raw mut token,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Owned(token))
        }
    }

    pub fn open(program: &Path) -> io::Result<()> {
        // The system may ask for the person's token; an administrator
        // takes the one of their desktop.
        let (token, system) = match person() {
            Some(token) => (token, true),
            None => (desktop()?, false),
        };
        let file = wide(program.as_os_str());
        let mut command = wide(crate::service::quoted(&program.to_string_lossy()));
        let folder = program.parent().map(|folder| wide(folder.as_os_str()));
        let folder = folder.as_ref().map_or(ptr::null(), |folder| folder.as_ptr());
        let mut desktop = wide("winsta0\\default");
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut started = PROCESS_INFORMATION::default();
        // Their own variables: this program's would name its own folders.
        let mut environment = ptr::null_mut();
        // SAFETY: the person's token, and where the block goes.
        if unsafe { CreateEnvironmentBlock(&raw mut environment, token.0, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the texts end with a zero and outlive the call, the
        // command line may be written to, and the rest is described.
        let done = unsafe {
            if system {
                CreateProcessAsUserW(
                    token.0,
                    file.as_ptr(),
                    command.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    CREATE_UNICODE_ENVIRONMENT,
                    environment,
                    folder,
                    &raw const startup,
                    &raw mut started,
                )
            } else {
                CreateProcessWithTokenW(
                    token.0,
                    0,
                    file.as_ptr(),
                    command.as_mut_ptr(),
                    CREATE_UNICODE_ENVIRONMENT,
                    environment,
                    folder,
                    &raw const startup,
                    &raw mut started,
                )
            }
        };
        let error = io::Error::last_os_error();
        // SAFETY: the block made above, which the program copied.
        unsafe { DestroyEnvironmentBlock(environment) };
        if done == 0 {
            return Err(error);
        }
        drop((Owned(started.hProcess), Owned(started.hThread)));
        Ok(())
    }

    pub fn start(line: &str, folder: Option<&Path>) -> io::Result<Running> {
        let program = wide(cmd());
        let mut command =
            wide(format!("\"{}\" {}", cmd().to_string_lossy(), super::cmd_line(line)));
        let folder = folder.map(|folder| wide(folder.as_os_str()));
        let folder = folder.as_ref().map_or(ptr::null(), |folder| folder.as_ptr());
        let mut desktop = wide("winsta0\\default");
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let flags = CREATE_UNICODE_ENVIRONMENT
            | CREATE_NO_WINDOW
            | CREATE_SUSPENDED
            | CREATE_NEW_PROCESS_GROUP;
        let mut started = PROCESS_INFORMATION::default();

        // SAFETY: an unnamed job of this program's.
        let job = Owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) });
        if job.0.is_null() {
            return Err(io::Error::last_os_error());
        }

        let done = if let Some(token) = person() {
            // The person's own variables: their folders, their PATH.
            let mut environment = ptr::null_mut();
            // SAFETY: the person's token, and where the block goes.
            let made = unsafe { CreateEnvironmentBlock(&raw mut environment, token.0, 0) } != 0;
            // SAFETY: the strings end with a zero and outlive the call, the
            // command line may be written to, and the rest is described.
            let done = unsafe {
                CreateProcessAsUserW(
                    token.0,
                    program.as_ptr(),
                    command.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    flags,
                    if made { environment } else { ptr::null() },
                    folder,
                    &raw const startup,
                    &raw mut started,
                )
            };
            if made {
                // SAFETY: the block made above, which the process copied.
                unsafe { DestroyEnvironmentBlock(environment) };
            }
            done
        } else {
            // SAFETY: as above, as this program's own user.
            unsafe {
                CreateProcessW(
                    program.as_ptr(),
                    command.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    flags,
                    ptr::null(),
                    folder,
                    &raw const startup,
                    &raw mut started,
                )
            }
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        let process = Owned(started.hProcess);
        let thread = Owned(started.hThread);
        // SAFETY: the process started above, still asleep. A job that is
        // refused only means that what it starts is not ended with it.
        if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
            log::debug!("a command runs outside its job: {}", io::Error::last_os_error());
        }
        // SAFETY: its first thread, woken once.
        unsafe { ResumeThread(thread.0) };
        Ok(Running { process, job })
    }

    impl Running {
        pub fn wait(&mut self, patience: Duration) -> bool {
            let millis = patience.as_millis().min(u128::from(u32::MAX - 1)) as u32;
            // SAFETY: the process, still open.
            unsafe { WaitForSingleObject(self.process.0, millis) == WAIT_OBJECT_0 }
        }

        pub fn end(&mut self) {
            // SAFETY: the job and the process, still open.
            unsafe {
                if TerminateJobObject(self.job.0, 1) == 0 {
                    TerminateProcess(self.process.0, 1);
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_opened_and_a_command_runs_as_written() {
        assert_eq!(
            cmd_line(" steam://open/bigpicture "),
            "/s /c \"start \"\" \"steam://open/bigpicture\"\""
        );
        assert_eq!(
            cmd_line("\"C:\\Program Files\\Game\\game.exe\" -fullscreen"),
            "/s /c \"\"C:\\Program Files\\Game\\game.exe\" -fullscreen\""
        );
        assert_eq!(cmd_line("C:\\a b://c"), "/s /c \"C:\\a b://c\"");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_runs_and_ends_or_is_ended() {
        let folder = std::env::temp_dir().join(format!("leto-run-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut quick = start("echo done > said", Some(&folder)).unwrap();
        assert!(quick.wait(Duration::from_secs(5)));
        assert_eq!(std::fs::read_to_string(folder.join("said")).unwrap().trim(), "done");

        let mut slow = start("sleep 30", None).unwrap();
        assert!(!slow.wait(Duration::from_millis(100)));
        slow.end();
        assert!(slow.wait(Duration::from_secs(5)));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
