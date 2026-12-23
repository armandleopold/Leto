//! Leto as a service of Windows: Windows starts it with the PC, before
//! anyone signs in. It runs Leto's host as the system in the session shown
//! on the screen, the one where Windows asks for a password too, and starts
//! it again when it ends, or when another session takes the screen.
//!
//! The service itself does nothing else, and listens to nobody: `run` is
//! all of it. The rest is for the app that sets it up, as an administrator:
//! the service, where its program and what it keeps go, and Windows'
//! firewall, which lets nothing reach a service that nobody let through.
//!
//! Ported from Apollo (github.com/ClassicOldSong/Apollo),
//! `tools/sunshinesvc.cpp`, at commit
//! adc5c5a0bd80831ce495434bb16aee2cd4175fb8. Leto's host is ended at once
//! when it has to go, where Apollo first asks its own to end and gives it
//! twenty seconds: Leto's writes what it keeps as it changes, and a device
//! takes a stream that ends that way for a lost one, and comes back.
//!
//! Elsewhere than on Windows there is no service: `state` finds none, and
//! the rest says so.

use std::{
    io,
    path::{Path, PathBuf},
};

use crate::networks::Tunnel;

/// The name Windows knows the service by.
pub const NAME: &str = "Leto";

/// Where the host that the service runs listens to the app: see `pipe`.
pub const LINK: &str = r"\\.\pipe\leto-host";

/// What Windows says of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It is not set up on this PC.
    Missing,
    Stopped,
    /// It is starting, or stopping.
    Changing,
    Running,
}

/// What Windows says of the service at this moment.
///
/// # Errors
///
/// When Windows does not answer.
pub fn state() -> io::Result<State> {
    #[cfg(windows)]
    return windows::state();
    #[cfg(not(windows))]
    Ok(State::Missing)
}

/// Is the service, for as long as Windows runs it: called by the program
/// Windows started as the service. It starts this same program with
/// `arguments` in the session on the screen, again and again.
///
/// # Errors
///
/// When the program was not started by Windows as a service.
pub fn run(arguments: &str) -> io::Result<()> {
    #[cfg(windows)]
    return windows::run(arguments);
    #[cfg(not(windows))]
    {
        let _ = arguments;
        Err(unsupported())
    }
}

/// Sets the service up, or changes it, to start `program` with `arguments`
/// with Windows, as the system. Returns whether it was set up already.
///
/// # Errors
///
/// When this program is not an administrator's, or Windows refuses.
pub fn set_up(program: &Path, arguments: &str) -> io::Result<bool> {
    #[cfg(windows)]
    return windows::set_up(program, arguments);
    #[cfg(not(windows))]
    {
        let _ = (program, arguments);
        Err(unsupported())
    }
}

/// Starts the service, and waits until it runs.
///
/// # Errors
///
/// When it is not set up, or does not start.
pub fn start() -> io::Result<()> {
    #[cfg(windows)]
    return windows::start();
    #[cfg(not(windows))]
    Err(unsupported())
}

/// Stops the service, and waits until it stopped. Nothing to do when it is
/// not set up.
///
/// # Errors
///
/// When it does not stop.
pub fn stop() -> io::Result<()> {
    #[cfg(windows)]
    return windows::stop();
    #[cfg(not(windows))]
    Ok(())
}

/// Stops the service and takes it away. Nothing to do when it is not set
/// up.
///
/// # Errors
///
/// When it does not stop, or Windows does not take it away.
pub fn remove() -> io::Result<()> {
    #[cfg(windows)]
    return windows::remove();
    #[cfg(not(windows))]
    Ok(())
}

/// The folder of what the service keeps for the whole PC: who it is as a
/// host, its paired devices, its logs. `C:\ProgramData\Leto`.
///
/// # Errors
///
/// Elsewhere than on Windows.
pub fn data_folder() -> io::Result<PathBuf> {
    known_folder(&["ProgramData"], r"C:\ProgramData")
}

/// The folder of the program the service starts, where only an
/// administrator writes: `C:\Program Files\Leto`.
///
/// # Errors
///
/// Elsewhere than on Windows.
pub fn program_folder() -> io::Result<PathBuf> {
    // A 32-bit program, which the installer is, hands the 32-bit folder down
    // as `ProgramFiles`: the first name is the 64-bit one for everybody.
    known_folder(&["ProgramW6432", "ProgramFiles"], r"C:\Program Files")
}

fn known_folder(variables: &[&str], usual: &str) -> io::Result<PathBuf> {
    if !cfg!(windows) {
        return Err(unsupported());
    }
    let folder = variables
        .iter()
        .find_map(std::env::var_os)
        .map_or_else(|| PathBuf::from(usual), PathBuf::from);
    Ok(folder.join(NAME))
}

/// Makes `folder` if it is not there, and keeps it to the system and the
/// administrators, with what it holds and will hold. With `readers`, the
/// people of this PC may read it too: what the logs say, never a key.
///
/// # Errors
///
/// When the folder cannot be made, or Windows refuses: an administrator,
/// or the system, does it.
pub fn keep_to_administrators(folder: &Path, readers: bool) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    #[cfg(windows)]
    return windows::keep_to_administrators(folder, readers);
    #[cfg(not(windows))]
    {
        let _ = readers;
        Ok(())
    }
}

/// Who runs this program: the security id of the person, as Windows writes
/// it (`S-1-5-21-…`).
///
/// # Errors
///
/// Elsewhere than on Windows, or when Windows does not say.
pub fn person() -> io::Result<String> {
    #[cfg(windows)]
    return windows::person();
    #[cfg(not(windows))]
    Err(unsupported())
}

/// Who is signed in where this program runs, as [`person`] writes it. An
/// ordinary account that wants to install something has another one, an
/// administrator's, run the installer: this says whose PC it is all the
/// same. Who runs this program, where nobody is signed in.
///
/// # Errors
///
/// Elsewhere than on Windows, or when Windows does not say.
pub fn person_signed_in() -> io::Result<String> {
    #[cfg(windows)]
    return windows::signed_in().map_or_else(windows::person, Ok);
    #[cfg(not(windows))]
    Err(unsupported())
}

/// The rule of Windows' firewall that lets devices reach the program the
/// service starts.
#[cfg_attr(not(windows), allow(dead_code))]
const FIREWALL_RULE: &str = "Leto (service)";

/// The one that lets them through the tunnels of WireGuard.
#[cfg_attr(not(windows), allow(dead_code))]
const TUNNEL_RULE: &str = "Leto (WireGuard)";

/// Lets devices reach `program` through Windows' firewall: it asks the
/// person for an ordinary program the first time, and nobody for a
/// service. On the networks Windows counts as private and those of a
/// company, and not on a public one. It takes the place of the rule of an
/// earlier version, which was for all of them. An administrator does it.
///
/// # Errors
///
/// When the firewall refuses.
pub fn let_through_firewall(program: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let name = format!("name=\"{FIREWALL_RULE}\"");
        let program = format!("program=\"{}\"", program.display());
        // A rule of an earlier copy goes first: two would be one too many.
        let _ = windows::netsh("delete", &[name.as_str()]);
        windows::netsh(
            "add",
            &[
                name.as_str(),
                "dir=in",
                "action=allow",
                program.as_str(),
                "profile=private,domain",
                "enable=yes",
            ],
        )
    }
    #[cfg(not(windows))]
    {
        let _ = program;
        Err(unsupported())
    }
}

/// Lets devices reach `program` through `tunnels`, whatever Windows counts
/// them as, and through no other card: with none, there is no such rule. An
/// administrator does it.
///
/// # Errors
///
/// When the firewall refuses.
pub fn let_tunnels_through(program: &Path, tunnels: &[Tunnel]) -> io::Result<()> {
    #[cfg(windows)]
    return crate::networks::windows_only::let_through(TUNNEL_RULE, program, tunnels);
    #[cfg(not(windows))]
    {
        let _ = (program, tunnels);
        Err(unsupported())
    }
}

/// Takes the rules of [`let_through_firewall`] and [`let_tunnels_through`]
/// away.
///
/// # Errors
///
/// When the firewall refuses.
pub fn close_firewall() -> io::Result<()> {
    #[cfg(windows)]
    {
        // There is none without a tunnel.
        let _ = windows::netsh("delete", &[format!("name=\"{TUNNEL_RULE}\"").as_str()]);
        windows::netsh("delete", &[format!("name=\"{FIREWALL_RULE}\"").as_str()])
    }
    #[cfg(not(windows))]
    Err(unsupported())
}

#[cfg_attr(windows, allow(dead_code))]
fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "only Windows runs Leto as a service")
}

/// `argument` as a program finds it once Windows read its command line:
/// in quotes when it has a space, with the quotes in it and the backslashes
/// before them kept.
pub fn quoted(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']) {
        return argument.to_owned();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for letter in argument.chars() {
        if letter == '\\' {
            backslashes += 1;
            continue;
        }
        // Backslashes before a quote are doubled, and the quote kept with
        // one more.
        let kept = if letter == '"' { backslashes * 2 + 1 } else { backslashes };
        quoted.extend(std::iter::repeat_n('\\', kept));
        quoted.push(letter);
        backslashes = 0;
    }
    // So are the ones before the closing quote, or they would hide it.
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::OsStr,
        io, iter,
        os::windows::{ffi::OsStrExt as _, process::CommandExt as _},
        path::Path,
        process::Command,
        ptr,
        sync::atomic::{AtomicPtr, Ordering},
        thread,
        time::{Duration, Instant},
    };

    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_CALL_NOT_IMPLEMENTED, ERROR_SERVICE_ALREADY_RUNNING,
            ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE,
            ERROR_SERVICE_NOT_ACTIVE, HANDLE, LocalFree, NO_ERROR, WAIT_OBJECT_0,
        },
        Security::{
            ACL,
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
            },
            DACL_SECURITY_INFORMATION, DuplicateTokenEx, GetSecurityDescriptorDacl,
            GetSecurityDescriptorOwner, GetTokenInformation, LookupAccountNameW,
            OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            PSID, SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE,
            TOKEN_QUERY, TOKEN_USER, TokenPrimary, TokenSessionId, TokenUser,
        },
        Storage::FileSystem::DELETE,
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            RemoteDesktop::{
                WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_INFO_CLASS, WTSDomainName,
                WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
                WTSUserName,
            },
            Services::{
                ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
                CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
                RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE,
                SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SERVICE_ACCEPT_PRESHUTDOWN,
                SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
                SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS,
                SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_PRESHUTDOWN,
                SERVICE_CONTROL_SESSIONCHANGE, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW,
                SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_STATUS,
                SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS,
                SERVICE_STATUS_HANDLE, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED,
                SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
                StartServiceCtrlDispatcherW, StartServiceW,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW,
                CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, INFINITE,
                OpenProcessToken, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, SetEvent,
                TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::WTS_CONSOLE_CONNECT,
    };

    use super::{NAME, State, quoted};

    /// What Windows shows of the service, beside its name.
    const DESCRIPTION: &str = "Streams this PC to the devices paired with Leto from the moment \
                               Windows starts, the screen where it asks for a password too.";

    /// How long the service waits before it starts Leto's host again, and
    /// the longest it waits once the host keeps ending as soon as it
    /// started.
    const AGAIN_AFTER: Duration = Duration::from_secs(3);
    const AGAIN_AFTER_AT_MOST: Duration = Duration::from_secs(60);

    /// A host that lived this long was not ending as soon as it started.
    const LIVED: Duration = Duration::from_secs(30);

    /// How long Windows is given to start or stop the service.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// What the code that Windows calls about the service has to reach:
    /// what it reports to, and the two signals of the service.
    static STATUS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(ptr::null_mut());
    static STOP: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(ptr::null_mut());
    static SESSION: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(ptr::null_mut());

    /// The arguments the host is started with.
    static ARGUMENTS: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain(iter::once(0)).collect()
    }

    /// What the service manager hands out, closed with it.
    struct Managed(SC_HANDLE);

    impl Drop for Managed {
        fn drop(&mut self) {
            // SAFETY: opened by the manager, and closed once.
            unsafe { CloseServiceHandle(self.0) };
        }
    }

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

    fn manager(access: u32) -> io::Result<Managed> {
        // SAFETY: the manager of this PC, which may be null-named.
        let manager = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), access) };
        if manager.is_null() { Err(io::Error::last_os_error()) } else { Ok(Managed(manager)) }
    }

    /// The service, or `None` where it is not set up.
    fn service(manager: &Managed, access: u32) -> io::Result<Option<Managed>> {
        let name = wide(NAME);
        // SAFETY: the name ends with a zero.
        let service = unsafe { OpenServiceW(manager.0, name.as_ptr(), access) };
        if !service.is_null() {
            return Ok(Some(Managed(service)));
        }
        let error = io::Error::last_os_error();
        // One taken away, which Windows deletes once nobody holds it, is
        // not set up either.
        let gone = [ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE];
        if gone.iter().any(|gone| error.raw_os_error() == Some(*gone as i32)) {
            Ok(None)
        } else {
            Err(error)
        }
    }

    fn status(service: &Managed) -> io::Result<u32> {
        let mut status = SERVICE_STATUS::default();
        // SAFETY: room for the status.
        if unsafe { QueryServiceStatus(service.0, &raw mut status) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status.dwCurrentState)
    }

    pub fn state() -> io::Result<State> {
        let manager = manager(SC_MANAGER_CONNECT)?;
        let Some(service) = service(&manager, SERVICE_QUERY_STATUS)? else {
            return Ok(State::Missing);
        };
        Ok(match status(&service)? {
            SERVICE_RUNNING => State::Running,
            SERVICE_STOPPED => State::Stopped,
            _ => State::Changing,
        })
    }

    pub fn run(arguments: &str) -> io::Result<()> {
        let _ = ARGUMENTS.set(arguments.to_owned());
        let mut name = wide(NAME);
        let table = [
            SERVICE_TABLE_ENTRYW { lpServiceName: name.as_mut_ptr(), lpServiceProc: Some(main) },
            SERVICE_TABLE_ENTRYW { lpServiceName: ptr::null_mut(), lpServiceProc: None },
        ];
        // SAFETY: the table ends with an empty entry, and outlives the
        // call, which lasts as long as the service.
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Where Windows starts the service, on a thread of its own.
    unsafe extern "system" fn main(_: u32, _: *mut windows_sys::core::PWSTR) {
        if std::panic::catch_unwind(serve).is_err() {
            report(SERVICE_STOPPED, 0, 0);
        }
    }

    /// What Windows asks of the service while it runs.
    unsafe extern "system" fn handler(
        control: u32,
        event: u32,
        _: *mut core::ffi::c_void,
        _: *mut core::ffi::c_void,
    ) -> u32 {
        match control {
            SERVICE_CONTROL_INTERROGATE => NO_ERROR,
            SERVICE_CONTROL_SESSIONCHANGE => {
                // Another session took the screen: the host follows it.
                if event == WTS_CONSOLE_CONNECT {
                    signal(&SESSION);
                }
                NO_ERROR
            }
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_PRESHUTDOWN => {
                report(SERVICE_STOP_PENDING, 0, 10_000);
                signal(&STOP);
                NO_ERROR
            }
            _ => ERROR_CALL_NOT_IMPLEMENTED,
        }
    }

    fn signal(event: &AtomicPtr<core::ffi::c_void>) {
        let event = event.load(Ordering::SeqCst);
        if !event.is_null() {
            // SAFETY: an event of the service, which lives as long as it.
            unsafe { SetEvent(event) };
        }
    }

    fn report(state: u32, accepted: u32, wait_hint: u32) {
        let handle: SERVICE_STATUS_HANDLE = STATUS.load(Ordering::SeqCst);
        if handle.is_null() {
            return;
        }
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: accepted,
            dwWin32ExitCode: NO_ERROR,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_hint,
        };
        // SAFETY: the handle Windows gave the service, and its status.
        unsafe { SetServiceStatus(handle, &raw const status) };
    }

    /// An event, signalled by hand or by itself.
    fn event(manual: bool) -> io::Result<Owned> {
        // SAFETY: an event of this program, unnamed.
        let event = unsafe { CreateEventW(ptr::null(), i32::from(manual), 0, ptr::null()) };
        if event.is_null() { Err(io::Error::last_os_error()) } else { Ok(Owned(event)) }
    }

    fn serve() {
        let (Ok(stop), Ok(session)) = (event(true), event(false)) else {
            log::error!("Leto's service could not make its events");
            return;
        };
        STOP.store(stop.0, Ordering::SeqCst);
        SESSION.store(session.0, Ordering::SeqCst);
        let name = wide(NAME);
        // SAFETY: the name ends with a zero, and the handler is a function
        // of this program.
        let handle =
            unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(handler), ptr::null()) };
        if handle.is_null() {
            log::error!(
                "Windows did not take what Leto's service answers: {}",
                io::Error::last_os_error()
            );
            return;
        }
        STATUS.store(handle, Ordering::SeqCst);
        report(SERVICE_START_PENDING, 0, 3_000);
        let accepted =
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PRESHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE;
        report(SERVICE_RUNNING, accepted, 0);
        log::info!("Leto's service runs");

        let mut wait = Duration::ZERO;
        loop {
            // SAFETY: the stop event, waited on.
            let stopped = unsafe { WaitForSingleObject(stop.0, millis(wait)) } == WAIT_OBJECT_0;
            if stopped {
                break;
            }
            // No session on the screen yet, between two.
            // SAFETY: a plain question.
            let on_screen = unsafe { WTSGetActiveConsoleSessionId() };
            if on_screen == u32::MAX {
                wait = AGAIN_AFTER;
                continue;
            }
            let started = Instant::now();
            let host = match launch(on_screen) {
                Ok(host) => host,
                Err(error) => {
                    log::warn!("Leto's host could not start in session {on_screen}: {error}");
                    wait = AGAIN_AFTER_AT_MOST.min(wait.max(AGAIN_AFTER) * 2);
                    continue;
                }
            };
            log::info!("Leto's host started in session {on_screen}");
            let watched = watch(&host, on_screen, &stop, &session);
            host.end();
            // Ended as it was, it took no screen of its own away.
            crate::virtual_screen::clear();
            match watched {
                Watched::Stop => break,
                Watched::Session => {
                    log::info!("another session is on the screen: Leto's host follows it");
                    wait = Duration::ZERO;
                }
                Watched::Ended(code) => {
                    log::warn!("Leto's host ended ({code:#x}): it starts again in a moment");
                    // One that keeps ending as soon as it started is given
                    // longer and longer, up to a minute.
                    wait = if started.elapsed() >= LIVED {
                        AGAIN_AFTER
                    } else {
                        AGAIN_AFTER_AT_MOST.min(wait.max(AGAIN_AFTER / 2) * 2)
                    };
                }
            }
        }
        log::info!("Leto's service stops");
        report(SERVICE_STOPPED, 0, 0);
        STOP.store(ptr::null_mut(), Ordering::SeqCst);
        SESSION.store(ptr::null_mut(), Ordering::SeqCst);
    }

    fn millis(wait: Duration) -> u32 {
        u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1)
    }

    /// Why the host stopped being watched.
    enum Watched {
        /// The service is to stop.
        Stop,
        /// Another session took the screen.
        Session,
        /// The host ended, with this code.
        Ended(u32),
    }

    fn watch(host: &Host, on_screen: u32, stop: &Owned, session: &Owned) -> Watched {
        let handles = [stop.0, host.process.0, session.0];
        loop {
            // SAFETY: three handles of this program's, waited on.
            let woke = unsafe {
                WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE)
            };
            match woke {
                WAIT_OBJECT_0 => return Watched::Stop,
                _ if woke == WAIT_OBJECT_0 + 1 => {
                    let mut code = 0;
                    // SAFETY: the process ended, and room for its code.
                    unsafe { GetExitCodeProcess(host.process.0, &raw mut code) };
                    return Watched::Ended(code);
                }
                _ if woke == WAIT_OBJECT_0 + 2 => {
                    // The same session may connect again.
                    // SAFETY: a plain question.
                    if unsafe { WTSGetActiveConsoleSessionId() } != on_screen {
                        return Watched::Session;
                    }
                }
                _ => {
                    log::warn!(
                        "Leto's service cannot wait for its host: {}",
                        io::Error::last_os_error()
                    );
                    return Watched::Ended(u32::MAX);
                }
            }
        }
    }

    /// The host as the service started it: its process, and the job that
    /// ends it with the service, however the service ends.
    struct Host {
        process: Owned,
        _job: Owned,
    }

    impl Host {
        fn end(&self) {
            // SAFETY: the host's process, ended and waited for.
            unsafe {
                TerminateProcess(self.process.0, 0);
                WaitForSingleObject(self.process.0, 5_000);
            }
        }
    }

    /// Starts this same program as the system in session `on_screen`, on
    /// the desktop the person sees.
    fn launch(on_screen: u32) -> io::Result<Host> {
        let program = std::env::current_exe()?;
        let arguments = ARGUMENTS.get().map_or("", String::as_str);
        let mut command =
            wide(format!("{} {arguments}", quoted(&program.to_string_lossy())).trim_end());
        let folder = program.parent().map(|folder| wide(folder.as_os_str()));
        let mut desktop = wide("winsta0\\default");

        // The system's own token, for the session on the screen.
        let mut own = ptr::null_mut();
        // SAFETY: this process's token, opened to be copied.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &raw mut own) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let own = Owned(own);
        let mut token = ptr::null_mut();
        // SAFETY: a copy of the token above, which can start a process.
        let copied = unsafe {
            DuplicateTokenEx(
                own.0,
                TOKEN_ALL_ACCESS,
                ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &raw mut token,
            )
        };
        if copied == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Owned(token);
        // SAFETY: the session, as the four bytes Windows reads.
        let moved = unsafe {
            SetTokenInformation(
                token.0,
                TokenSessionId,
                (&raw const on_screen).cast(),
                size_of::<u32>() as u32,
            )
        };
        if moved == 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: an unnamed job of this program's.
        let job = Owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) });
        if job.0.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // What the host starts ends with it, but for what it asks to have
        // out: the installer of an update, which ends the service.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        // SAFETY: the limits, and their size.
        let limited = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if limited == 0 {
            return Err(io::Error::last_os_error());
        }

        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: the strings end with a zero and outlive the call, the
        // command line may be written to, and the rest is described in
        // full.
        let done = unsafe {
            CreateProcessAsUserW(
                token.0,
                ptr::null(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                ptr::null(),
                folder.as_ref().map_or(ptr::null(), |folder| folder.as_ptr()),
                &raw const startup,
                &raw mut started,
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        let process = Owned(started.hProcess);
        let thread = Owned(started.hThread);
        // SAFETY: the process started above, still asleep.
        if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: the same process, which never ran.
            unsafe { TerminateProcess(process.0, 1) };
            return Err(error);
        }
        // SAFETY: its first thread, woken once.
        unsafe { ResumeThread(thread.0) };
        Ok(Host { process, _job: job })
    }

    pub fn set_up(program: &Path, arguments: &str) -> io::Result<bool> {
        let manager = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        let command = wide(format!("{} {arguments}", quoted(&program.to_string_lossy())));
        let shown = wide(NAME);
        let (service, was_there) = if let Some(service) = service(&manager, SERVICE_ALL_ACCESS)? {
            // SAFETY: the strings end with a zero; the rest stays as it is.
            let changed = unsafe {
                ChangeServiceConfigW(
                    service.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    command.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    shown.as_ptr(),
                )
            };
            if changed == 0 {
                return Err(io::Error::last_os_error());
            }
            (service, true)
        } else {
            let name = wide(NAME);
            // SAFETY: the strings end with a zero. No account is the
            // system's own.
            let made = unsafe {
                CreateServiceW(
                    manager.0,
                    name.as_ptr(),
                    shown.as_ptr(),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    command.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            };
            if made.is_null() {
                return Err(io::Error::last_os_error());
            }
            (Managed(made), false)
        };

        let mut said = wide(DESCRIPTION);
        let description = SERVICE_DESCRIPTIONW { lpDescription: said.as_mut_ptr() };
        // SAFETY: the description ends with a zero and outlives the call.
        unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_DESCRIPTION,
                (&raw const description).cast(),
            )
        };
        // Started again by Windows if it ever fails, after three seconds.
        let mut again = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 3_000 }; 3];
        let failing = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 24 * 60 * 60,
            lpRebootMsg: ptr::null_mut(),
            lpCommand: ptr::null_mut(),
            cActions: again.len() as u32,
            lpsaActions: again.as_mut_ptr(),
        };
        // SAFETY: the actions outlive the call.
        let set = unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                (&raw const failing).cast(),
            )
        };
        if set == 0 {
            log::warn!(
                "Windows will not start Leto's service again by itself: {}",
                io::Error::last_os_error()
            );
        }
        Ok(was_there)
    }

    /// Waits until the service is in `state`, or the patience is over.
    fn wait_until(service: &Managed, state: u32) -> io::Result<()> {
        let since = Instant::now();
        loop {
            if status(service)? == state {
                return Ok(());
            }
            if since.elapsed() >= PATIENCE {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Windows did not start or stop Leto's service in time",
                ));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn start() -> io::Result<()> {
        let manager = manager(SC_MANAGER_CONNECT)?;
        let service =
            service(&manager, SERVICE_START | SERVICE_QUERY_STATUS)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "Leto's service is not set up")
            })?;
        // SAFETY: no arguments.
        if unsafe { StartServiceW(service.0, 0, ptr::null()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
                return Err(error);
            }
        }
        wait_until(&service, SERVICE_RUNNING)
    }

    pub fn stop() -> io::Result<()> {
        let manager = manager(SC_MANAGER_CONNECT)?;
        let Some(service) = service(&manager, SERVICE_STOP | SERVICE_QUERY_STATUS)? else {
            return Ok(());
        };
        let mut status = SERVICE_STATUS::default();
        // SAFETY: room for the status.
        if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &raw mut status) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_SERVICE_NOT_ACTIVE as i32) {
                return Err(error);
            }
        }
        wait_until(&service, SERVICE_STOPPED)
    }

    pub fn remove() -> io::Result<()> {
        stop()?;
        let manager = manager(SC_MANAGER_CONNECT)?;
        let Some(service) = service(&manager, DELETE)? else { return Ok(()) };
        // SAFETY: the service, opened to be deleted.
        if unsafe { DeleteService(service.0) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_SERVICE_MARKED_FOR_DELETE as i32) {
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn keep_to_administrators(folder: &Path, readers: bool) -> io::Result<()> {
        // The system and the administrators may do all, and the people of
        // this PC read, when they may. Nothing comes from the folder above,
        // and the folder is the administrators' own: whoever made it may
        // not change that.
        let rules = if readers {
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)"
        } else {
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        };
        let rules = wide(rules);
        let mut made: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: the rules end with a zero; what is made is freed below.
        let done = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rules.as_ptr(),
                SDDL_REVISION_1,
                &raw mut made,
                ptr::null_mut(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        let (mut present, mut defaulted, mut list) = (0, 0, ptr::null_mut::<ACL>());
        let (mut owner, mut owner_defaulted): (PSID, _) = (ptr::null_mut(), 0);
        // SAFETY: what was made above, and room for its parts.
        let found = unsafe {
            GetSecurityDescriptorDacl(made, &raw mut present, &raw mut list, &raw mut defaulted)
                != 0
                && GetSecurityDescriptorOwner(made, &raw mut owner, &raw mut owner_defaulted) != 0
        };
        let path = wide(folder.as_os_str());
        let applied = if !found || present == 0 || owner.is_null() {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: the path ends with a zero, and the owner and the list
            // are parts of what was made above, still there.
            let error = unsafe {
                SetNamedSecurityInfoW(
                    path.as_ptr(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION
                        | DACL_SECURITY_INFORMATION
                        | PROTECTED_DACL_SECURITY_INFORMATION,
                    owner,
                    ptr::null_mut(),
                    list,
                    ptr::null(),
                )
            };
            if error == NO_ERROR { Ok(()) } else { Err(io::Error::from_raw_os_error(error as i32)) }
        };
        // SAFETY: made by the system above, freed once.
        unsafe { LocalFree(made) };
        applied
    }

    pub fn person() -> io::Result<String> {
        let mut token = ptr::null_mut();
        // SAFETY: this process's token, opened to be asked.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Owned(token);
        // Enough for any user and its id, aligned as Windows wants.
        let mut room = [0u64; 64];
        let mut needed = 0;
        // SAFETY: room for the answer, and its size.
        let asked = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                room.as_mut_ptr().cast(),
                size_of_val(&room) as u32,
                &raw mut needed,
            )
        };
        if asked == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Windows wrote a `TOKEN_USER` at the start of the room.
        let user = unsafe { &*room.as_ptr().cast::<TOKEN_USER>() };
        // SAFETY: the id is in the room, still there.
        unsafe { written_out(user.User.Sid) }
    }

    /// The person signed in to the session this program runs in. `None`
    /// when there is nobody, as where the services run.
    pub fn signed_in() -> Option<String> {
        let (name, domain) = (about_session(WTSUserName)?, about_session(WTSDomainName)?);
        let account = wide(format!("{domain}\\{name}"));
        // The longest id Windows makes is 68 bytes, and a domain has at
        // most 255 letters.
        let mut id = [0u64; 16];
        let mut id_size = size_of_val(&id) as u32;
        let mut found_in = [0u16; 256];
        let mut found_size = found_in.len() as u32;
        let mut kind = 0;
        // SAFETY: the name ends with a zero, and room for the answers with
        // their sizes.
        let known = unsafe {
            LookupAccountNameW(
                ptr::null(),
                account.as_ptr(),
                id.as_mut_ptr().cast(),
                &raw mut id_size,
                found_in.as_mut_ptr(),
                &raw mut found_size,
                &raw mut kind,
            )
        } != 0;
        // SAFETY: Windows wrote the id at the start of the room.
        if known { unsafe { written_out(id.as_mut_ptr().cast()) }.ok() } else { None }
    }

    /// What Windows says of the session this program runs in, unless it is
    /// nothing.
    fn about_session(what: WTS_INFO_CLASS) -> Option<String> {
        let (mut said, mut size) = (ptr::null_mut(), 0);
        // SAFETY: a question on this session, and where the answer goes.
        let answered = unsafe {
            WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                what,
                &raw mut said,
                &raw mut size,
            )
        };
        if answered == 0 || said.is_null() {
            return None;
        }
        // SAFETY: a text of that many bytes, which ends with a zero.
        let letters = unsafe { std::slice::from_raw_parts(said, size as usize / 2) };
        let text = String::from_utf16_lossy(letters).trim_end_matches('\0').to_owned();
        // SAFETY: made by Windows, freed once.
        unsafe { WTSFreeMemory(said.cast()) };
        (!text.is_empty()).then_some(text)
    }

    /// A security id as text.
    ///
    /// # Safety
    ///
    /// `id` must be one Windows wrote, still there.
    unsafe fn written_out(id: PSID) -> io::Result<String> {
        let mut written = ptr::null_mut();
        // SAFETY: the id is there, and Windows writes it out in a string
        // it made, freed below.
        if unsafe { ConvertSidToStringSidW(id, &raw mut written) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a string Windows made, which ends with a zero.
        let length = (0..).take_while(|&at| unsafe { *written.add(at) } != 0).count();
        // SAFETY: as many letters as were counted.
        let id = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(written, length) });
        // SAFETY: made by Windows, freed once.
        unsafe { LocalFree(written.cast()) };
        Ok(id)
    }

    /// Has Windows' firewall `act` on a rule with `arguments`, without a
    /// window.
    pub fn netsh(act: &str, arguments: &[&str]) -> io::Result<()> {
        let mut command = Command::new("netsh");
        command.args(["advfirewall", "firewall", act, "rule"]);
        for argument in arguments {
            // As written: the quotes in them are for the firewall.
            command.raw_arg(argument);
        }
        let done = command.creation_flags(CREATE_NO_WINDOW).output()?;
        if done.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "the firewall refused ({}): {}",
                done.status,
                String::from_utf8_lossy(&done.stdout).trim()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argument_is_read_back_as_it_was_written() {
        assert_eq!(quoted("--host"), "--host");
        assert_eq!(
            quoted(r"C:\Program Files\Leto\leto.exe"),
            r#""C:\Program Files\Leto\leto.exe""#
        );
        assert_eq!(quoted(""), r#""""#);
        // Backslashes before a quote, and before the closing one.
        assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quoted(r"C:\a folder\"), r#""C:\a folder\\""#);
        assert_eq!(quoted(r#"a\"b c"#), r#""a\\\"b c""#);
    }
}
