//! A line between two programs of this computer: the app, and the host
//! that Leto's service runs, which is not the same program and does not
//! run as the same user.
//!
//! On Windows it is a named pipe that only the system, the administrators
//! and one person may open, the one who set the service up: never a
//! program of another computer, nor one of another person of this one.
//! Elsewhere it is a Unix socket only its owner may open, as the folder
//! of Leto's settings is theirs.

use std::{
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

/// Where a program waits for the others to connect.
#[derive(Debug)]
pub struct Listener(imp::Listener);

/// One connection, both ways.
#[derive(Debug)]
pub struct Connection(imp::Connection);

impl Listener {
    /// Listens at `at`: on Windows the name of a pipe, as
    /// `\\.\pipe\leto-host`, and elsewhere the path of a socket. On
    /// Windows `owner` is who may connect beside the system and the
    /// administrators: the security id of a person, as Windows writes it
    /// (`S-1-5-21-…`).
    ///
    /// # Errors
    ///
    /// When another program listens there already, or the system refuses.
    pub fn bind(at: &Path, owner: Option<&str>) -> io::Result<Self> {
        imp::Listener::bind(at, owner).map(Self)
    }

    /// Waits for the next program to connect.
    ///
    /// # Errors
    ///
    /// When the system fails to wait.
    pub fn accept(&self) -> io::Result<Connection> {
        self.0.accept().map(Connection)
    }
}

/// Connects to the program that listens at `at`.
///
/// # Errors
///
/// When nothing listens there, or this program may not connect.
pub fn connect(at: &Path) -> io::Result<Connection> {
    imp::connect(at).map(Connection)
}

impl Connection {
    /// How long a read waits for the other program, at most, where the
    /// system can say: not on Windows, where a read waits for as long as
    /// it takes.
    ///
    /// # Errors
    ///
    /// When the system refuses.
    pub fn set_patience(&self, patience: Option<Duration>) -> io::Result<()> {
        self.0.set_patience(patience)
    }
}

impl Read for Connection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Whether `owner` looks like the security id of a person, as Windows
/// writes it: nothing else goes into the rules of a pipe.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_security_id(owner: &str) -> bool {
    owner.strip_prefix("S-1-").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    })
}

#[cfg(windows)]
mod imp {
    use std::{
        ffi::OsStr,
        fs::{File, OpenOptions},
        io::{self, Read, Write},
        iter,
        os::windows::{
            ffi::OsStrExt as _,
            io::{FromRawHandle as _, RawHandle},
        },
        path::Path,
        ptr,
        sync::{Mutex, PoisonError},
        thread,
        time::{Duration, Instant},
    };

    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
            INVALID_HANDLE_VALUE, LocalFree,
        },
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        },
    };

    use super::is_security_id;

    /// How long a program waits for the pipe while every end of it is
    /// busy with another.
    const BUSY_FOR: Duration = Duration::from_secs(2);

    /// What the system knows of who may open the pipe, made once.
    struct Rules(PSECURITY_DESCRIPTOR);

    // SAFETY: the rules are only read once made, and freed once.
    unsafe impl Send for Rules {}
    // SAFETY: as above.
    unsafe impl Sync for Rules {}

    impl Drop for Rules {
        fn drop(&mut self) {
            // SAFETY: made by the system for this, and freed once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// One end of the pipe, which waits for a program, then speaks to it.
    struct End(HANDLE);

    // SAFETY: a handle may be used from any thread.
    unsafe impl Send for End {}

    impl Drop for End {
        fn drop(&mut self) {
            // SAFETY: a handle of this end, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    impl End {
        /// A connection made of it, which closes it.
        fn connection(self) -> Connection {
            let handle = self.0 as RawHandle;
            std::mem::forget(self);
            // SAFETY: the handle is this end's, and nothing else closes it.
            Connection { file: unsafe { File::from_raw_handle(handle) }, server: true }
        }
    }

    pub struct Listener {
        name: Vec<u16>,
        rules: Rules,
        /// The end that waits for the next program. There always is one
        /// while the listener lives, so that no other program may take
        /// the name of the pipe in between.
        waiting: Mutex<Option<End>>,
    }

    impl std::fmt::Debug for Listener {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("Listener")
        }
    }

    impl Listener {
        pub fn bind(at: &Path, owner: Option<&str>) -> io::Result<Self> {
            // The system and the administrators may do all, and the owner
            // may speak through it. Nobody else may even open it.
            let mut rules = "D:P(A;;GA;;;SY)(A;;GA;;;BA)".to_owned();
            match owner {
                Some(owner) if is_security_id(owner) => {
                    rules.push_str(&format!("(A;;GRGW;;;{owner})"))
                }
                Some(_) => log::warn!("the owner given to the pipe is no security id: left out"),
                None => {}
            }
            let rules = Rules(made(&rules)?);
            let listener = Self { name: wide(at.as_os_str()), rules, waiting: Mutex::new(None) };
            let first = listener.end(true)?;
            *listener.waiting.lock().unwrap_or_else(PoisonError::into_inner) = Some(first);
            Ok(listener)
        }

        /// One more end of the pipe. The first fails when the pipe is
        /// there already, made by another program.
        fn end(&self, first: bool) -> io::Result<End> {
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.rules.0,
                bInheritHandle: 0,
            };
            let only = if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
            // SAFETY: the name ends with a zero, and the rules outlive the
            // call.
            let handle = unsafe {
                CreateNamedPipeW(
                    self.name.as_ptr(),
                    PIPE_ACCESS_DUPLEX | only,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    64 * 1024,
                    64 * 1024,
                    0,
                    &raw const attributes,
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(End(handle))
        }

        pub fn accept(&self) -> io::Result<Connection> {
            let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner).take();
            let waiting = match waiting {
                Some(end) => end,
                None => self.end(false)?,
            };
            // SAFETY: an end of this pipe, waited on without overlapping.
            let connected = unsafe { ConnectNamedPipe(waiting.0, ptr::null_mut()) } != 0
                // SAFETY: a plain question.
                || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            let error = io::Error::last_os_error();
            // The next end waits before this one is handed over or let go.
            match self.end(false) {
                Ok(next) => {
                    *self.waiting.lock().unwrap_or_else(PoisonError::into_inner) = Some(next);
                }
                Err(problem) => log::warn!("no end of the pipe waits for now: {problem}"),
            }
            if connected { Ok(waiting.connection()) } else { Err(error) }
        }
    }

    pub fn connect(at: &Path) -> io::Result<Connection> {
        let since = Instant::now();
        loop {
            match OpenOptions::new().read(true).write(true).open(at) {
                Ok(file) => return Ok(Connection { file, server: false }),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && since.elapsed() < BUSY_FOR =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub struct Connection {
        file: File,
        /// The end of the program that listens.
        server: bool,
    }

    impl std::fmt::Debug for Connection {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("Connection")
        }
    }

    impl Connection {
        pub fn set_patience(&self, _: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for Connection {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.file.read(buffer)
        }
    }

    impl Write for Connection {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.file.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            // What was written reaches the other program before the end is
            // closed, which would lose it.
            if self.server {
                let _ = self.file.sync_all();
            }
        }
    }

    /// The rules written as Windows writes them, made into what it takes.
    fn made(rules: &str) -> io::Result<PSECURITY_DESCRIPTOR> {
        let rules = wide(OsStr::new(rules));
        let mut made: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: the rules end with a zero, and the system makes the
        // rest, freed with `LocalFree`.
        let done = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rules.as_ptr(),
                SDDL_REVISION_1,
                &raw mut made,
                ptr::null_mut(),
            )
        };
        if done == 0 { Err(io::Error::last_os_error()) } else { Ok(made) }
    }

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(iter::once(0)).collect()
    }
}

#[cfg(unix)]
mod imp {
    use std::{
        fs,
        io::{self, Read, Write},
        os::unix::{
            fs::PermissionsExt as _,
            net::{UnixListener, UnixStream},
        },
        path::{Path, PathBuf},
        time::Duration,
    };

    #[derive(Debug)]
    pub struct Listener {
        listener: UnixListener,
        at: PathBuf,
    }

    impl Listener {
        pub fn bind(at: &Path, _owner: Option<&str>) -> io::Result<Self> {
            // A socket left by a program that ended is taken over; one that
            // answers is another's.
            if at.exists() {
                if UnixStream::connect(at).is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "another program listens there",
                    ));
                }
                fs::remove_file(at)?;
            }
            if let Some(folder) = at.parent() {
                fs::create_dir_all(folder)?;
            }
            let listener = UnixListener::bind(at)?;
            fs::set_permissions(at, fs::Permissions::from_mode(0o600))?;
            Ok(Self { listener, at: at.to_owned() })
        }

        pub fn accept(&self) -> io::Result<Connection> {
            self.listener.accept().map(|(stream, _)| Connection(stream))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.at);
        }
    }

    pub fn connect(at: &Path) -> io::Result<Connection> {
        UnixStream::connect(at).map(Connection)
    }

    #[derive(Debug)]
    pub struct Connection(UnixStream);

    impl Connection {
        pub fn set_patience(&self, patience: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(patience)
        }
    }

    impl Read for Connection {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl Write for Connection {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::{
        io::{self, Read, Write},
        path::Path,
        time::Duration,
    };

    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "no line between programs here")
    }

    #[derive(Debug)]
    pub struct Listener;

    impl Listener {
        pub fn bind(_: &Path, _: Option<&str>) -> io::Result<Self> {
            Err(unsupported())
        }

        pub fn accept(&self) -> io::Result<Connection> {
            Err(unsupported())
        }
    }

    pub fn connect(_: &Path) -> io::Result<Connection> {
        Err(unsupported())
    }

    #[derive(Debug)]
    pub struct Connection;

    impl Connection {
        pub fn set_patience(&self, _: Option<Duration>) -> io::Result<()> {
            Err(unsupported())
        }
    }

    impl Read for Connection {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(unsupported())
        }
    }

    impl Write for Connection {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(unsupported())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(unsupported())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_security_id_goes_into_the_rules_of_a_pipe() {
        assert!(is_security_id("S-1-5-21-3623811015-3361044348-30300820-1013"));
        assert!(is_security_id("S-1-5-18"));
        assert!(!is_security_id("S-1-"));
        assert!(!is_security_id("S-1-5--18"));
        assert!(!is_security_id("S-1-5-18)(A;;GA;;;WD"));
        assert!(!is_security_id("WD"));
        assert!(!is_security_id(""));
    }

    #[cfg(unix)]
    #[test]
    fn two_programs_speak_through_the_line_and_only_its_owner_opens_it() {
        use std::{
            io::{BufRead as _, BufReader},
            os::unix::fs::PermissionsExt as _,
            thread,
        };

        let folder = std::env::temp_dir().join(format!("leto-pipe-{}", std::process::id()));
        let at = folder.join("line.sock");
        let listener = Listener::bind(&at, None).expect("listening");
        let mode = std::fs::metadata(&at).expect("the socket is there").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Nobody else listens there meanwhile.
        assert!(Listener::bind(&at, None).is_err());

        let answering = thread::spawn(move || {
            loop {
                let mut connection = listener.accept().expect("a program connects");
                let mut line = String::new();
                // The one that found the line taken connected, and said
                // nothing.
                if BufReader::new(&mut connection).read_line(&mut line).is_err() || line.is_empty()
                {
                    continue;
                }
                connection.write_all(format!("heard {line}").as_bytes()).expect("answered");
                return;
            }
        });
        let mut connection = connect(&at).expect("connected");
        connection.write_all(b"hello\n").expect("said");
        let mut answer = String::new();
        BufReader::new(&mut connection).read_line(&mut answer).expect("an answer");
        assert_eq!(answer, "heard hello\n");
        answering.join().expect("answered");
        // The listener is gone, and so is its socket.
        assert!(!at.exists());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
