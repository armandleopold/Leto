//! Files a device puts on the PC, as `leto_return::files` describes it.
//!
//! They go to one folder, the desktop of the person signed in on a PC
//! shared by Leto itself, and never out of it. Nothing there is written
//! over: a name that is taken gets a number. A file is written under a
//! name of its own beside where it goes, and takes its name once all of
//! it arrived, so that a device that stops halfway leaves nothing behind.

use std::{
    collections::HashMap,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use leto_return::files::{self, Saved};

/// How long the host remembers where a folder of a batch went: a device
/// drops all of its files within that, one after the other.
const BATCH_MEMORY: Duration = Duration::from_secs(30 * 60);

/// What is read and written at once.
const CHUNK: usize = 256 * 1024;

/// Ends the name of a file that is still arriving.
const ARRIVING: &str = ".leto-part";

/// Where the files a device puts on the PC go, found again for every file:
/// the person signed in may change.
#[derive(Clone)]
pub struct FilesTo(pub Arc<dyn Fn() -> io::Result<PathBuf> + Send + Sync>);

impl FilesTo {
    /// Always the same folder.
    pub fn folder(folder: impl Into<PathBuf>) -> Self {
        let folder = folder.into();
        Self(Arc::new(move || Ok(folder.clone())))
    }

    /// The desktop of the person signed in on this computer.
    pub fn desktop() -> Self {
        Self(Arc::new(leto_system::folders::desktop))
    }
}

impl fmt::Debug for FilesTo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FilesTo(…)")
    }
}

/// What can be observed of the files put on the PC.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FilesReport {
    /// Files that arrived whole, and where they went.
    pub saved: Vec<String>,
    /// Files that stopped on the way, or could not be written.
    pub failed: u64,
}

/// The files the devices of one host put on the PC.
pub struct Files {
    to: FilesTo,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Where each folder at the top of a batch went: by the device, the
    /// batch and the name asked for.
    batches: HashMap<(Vec<u8>, u64, String), (String, Instant)>,
    /// What each device that sent a file is doing, by its certificate.
    senders: HashMap<Vec<u8>, Sender>,
    report: FilesReport,
}

/// A device that sends files, or did.
struct Sender {
    /// How many of its files are arriving.
    arriving: usize,
    /// When the last one ended, whole or not.
    ended: Instant,
}

/// Says that a file of a device is arriving, until dropped.
struct UnderWay<'a> {
    files: &'a Files,
    device: &'a [u8],
}

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        if let Some(sender) = self.files.state().senders.get_mut(self.device) {
            sender.arriving -= 1;
            sender.ended = Instant::now();
        }
    }
}

/// A file a device is putting on the PC.
pub struct Arriving<'a> {
    /// Where it goes, folders split by `/`.
    pub path: &'a str,
    pub batch: u64,
    /// Its length.
    pub length: u64,
}

impl Files {
    pub fn new(to: FilesTo) -> Self {
        Self { to, state: Mutex::default() }
    }

    pub fn report(&self) -> FilesReport {
        self.state().report.clone()
    }

    /// How long no file of `device` has been arriving: nothing while one
    /// is, and `None` when it never sent any. A device that goes silent
    /// halfway is given up on, so a file does not arrive for ever.
    pub fn quiet_for(&self, device: &[u8]) -> Option<Duration> {
        let state = self.state();
        let sender = state.senders.get(device)?;
        Some(if sender.arriving > 0 { Duration::ZERO } else { sender.ended.elapsed() })
    }

    fn under_way<'a>(&'a self, device: &'a [u8]) -> UnderWay<'a> {
        self.state()
            .senders
            .entry(device.to_vec())
            .or_insert_with(|| Sender { arriving: 0, ended: Instant::now() })
            .arriving += 1;
        UnderWay { files: self, device }
    }

    /// Takes the file `device` sends, whose first bytes are `start` and the
    /// rest of which comes from `rest`. Answers with an HTTP status, and
    /// where the file went when it arrived whole.
    pub fn take(
        &self,
        device: &[u8],
        file: &Arriving<'_>,
        start: &[u8],
        rest: &mut impl Read,
    ) -> Result<Saved, u16> {
        let Some(parts) = files::clean(file.path) else { return Err(400) };
        let _under_way = self.under_way(device);
        let folder = (self.to.0)().map_err(|error| {
            log::warn!("a device sent a file, and there is nowhere to put it: {error}");
            503u16
        })?;
        // As the person signed in, where Windows lets this run as someone
        // else: the file is theirs, and goes nowhere they could not write.
        let _as_them = leto_system::folders::as_person();
        let placed = self.place(device, file.batch, &folder, &parts).map_err(status)?;
        let arriving = arriving_name(&placed.full);
        let written = write(&arriving, file.length, start, rest);
        let saved = written.and_then(|()| {
            let full = free(&placed.full, |path| path.exists() || path == arriving);
            fs::rename(&arriving, &full)?;
            Ok(placed.shown(&full))
        });
        match saved {
            Ok(path) => {
                log::info!("a file of {} bytes was put on this PC", file.length);
                self.state().report.saved.push(path.clone());
                Ok(Saved { path })
            }
            Err(error) => {
                let _ = fs::remove_file(&arriving);
                log::info!("a file sent to this PC did not arrive: {error}");
                self.state().report.failed += 1;
                Err(status(error))
            }
        }
    }

    /// Where a file at `parts` of `batch` goes under `folder`: the folders
    /// on its way made, the one at the top a new one when the batch's
    /// name for it was taken before the batch.
    fn place(
        &self,
        device: &[u8],
        batch: u64,
        folder: &Path,
        parts: &[String],
    ) -> io::Result<Placed> {
        let (name, folders) = parts.split_last().ok_or(io::ErrorKind::InvalidInput)?;
        let mut full = folder.to_path_buf();
        if let Some((top, below)) = folders.split_first() {
            full.push(self.top_folder(device, batch, folder, top)?);
            full.extend(below);
            fs::create_dir_all(&full)?;
        }
        Ok(Placed { folder: folder.to_path_buf(), full: full.join(name) })
    }

    /// The folder of the batch at the top that the device names `top`:
    /// made, or taken again for the next file of the batch.
    fn top_folder(
        &self,
        device: &[u8],
        batch: u64,
        folder: &Path,
        top: &str,
    ) -> io::Result<String> {
        let mut state = self.state();
        state.batches.retain(|_, (_, when)| when.elapsed() < BATCH_MEMORY);
        let key = (device.to_vec(), batch, top.to_owned());
        if let Some((went, when)) = state.batches.get_mut(&key)
            && folder.join(&*went).is_dir()
        {
            *when = Instant::now();
            return Ok(went.clone());
        }
        // Made here, so that two files of the batch never take two names.
        for n in 1..=u32::MAX {
            let name = if n == 1 { top.to_owned() } else { files::numbered(top, n) };
            match fs::create_dir(folder.join(&name)) {
                Ok(()) => {
                    state.batches.insert(key, (name.clone(), Instant::now()));
                    return Ok(name);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where a file goes.
struct Placed {
    /// The folder files go to.
    folder: PathBuf,
    /// The file, under it, before a number is given to its name.
    full: PathBuf,
}

impl Placed {
    /// `full` as a device is told it: under the folder files go to, split
    /// by `/`.
    fn shown(&self, full: &Path) -> String {
        let under = full.strip_prefix(&self.folder).unwrap_or(full);
        under
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }
}

/// The name a file has while it arrives, beside where it goes: one of its
/// own, should the same name arrive twice at once.
fn arriving_name(full: &Path) -> PathBuf {
    static ARRIVALS: AtomicU64 = AtomicU64::new(0);
    let mut name = full.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}{ARRIVING}", ARRIVALS.fetch_add(1, Ordering::Relaxed)));
    full.with_file_name(name)
}

/// `full`, or the first of its numbered names that is not `taken`.
fn free(full: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let name = full.file_name().unwrap_or_default().to_string_lossy().into_owned();
    (1..=u32::MAX)
        .map(|n| {
            if n == 1 { full.to_path_buf() } else { full.with_file_name(files::numbered(&name, n)) }
        })
        .find(|path| !taken(path))
        .unwrap_or_else(|| full.to_path_buf())
}

/// Writes the `length` bytes of a file, `start` and then what `rest`
/// gives, to `path`, which must not be there yet.
fn write(path: &Path, length: u64, start: &[u8], rest: &mut impl Read) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let first = start.len().min(usize::try_from(length).unwrap_or(usize::MAX));
    file.write_all(&start[..first])?;
    let mut left = length - first as u64;
    let mut chunk = vec![0u8; CHUNK];
    while left > 0 {
        let wanted = chunk.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = match rest.read(&mut chunk[..wanted]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        file.write_all(&chunk[..read])?;
        left -= read as u64;
    }
    file.flush()?;
    finish(file)
}

/// Closes a file once what was written is on the disk.
fn finish(file: File) -> io::Result<()> {
    file.sync_all()
}

/// The HTTP status that says why a file could not be put on the PC.
fn status(error: io::Error) -> u16 {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::FileTooLarge => {
            507
        }
        io::ErrorKind::PermissionDenied => 403,
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidFilename => 400,
        _ => 500,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A folder of its own for a test, gone with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("leto-files-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn put(files: &Files, path: &str, batch: u64, body: &[u8]) -> Result<String, u16> {
        let file = Arriving { path, batch, length: body.len() as u64 };
        let (start, rest) = body.split_at(body.len().min(3));
        files.take(b"device", &file, start, &mut &rest[..]).map(|saved| saved.path)
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_arrives_whole_and_nothing_is_written_over() {
        let folder = Folder::new("whole");
        let files = Files::new(FilesTo::folder(&folder.0));
        assert_eq!(put(&files, "report.pdf", 1, b"first one"), Ok("report.pdf".to_owned()));
        assert_eq!(put(&files, "report.pdf", 2, b"second"), Ok("report (2).pdf".to_owned()));
        assert_eq!(put(&files, "report.pdf", 2, b""), Ok("report (3).pdf".to_owned()));
        assert_eq!(fs::read(folder.0.join("report.pdf")).unwrap(), b"first one");
        assert_eq!(fs::read(folder.0.join("report (2).pdf")).unwrap(), b"second");
        assert_eq!(fs::read(folder.0.join("report (3).pdf")).unwrap(), b"");
        assert_eq!(files.report().saved.len(), 3);
    }

    #[test]
    fn a_folder_of_a_batch_stays_together_beside_one_that_was_there() {
        let folder = Folder::new("batch");
        fs::create_dir(folder.0.join("Docs")).unwrap();
        fs::write(folder.0.join("Docs").join("old.txt"), b"old").unwrap();
        let files = Files::new(FilesTo::folder(&folder.0));
        assert_eq!(put(&files, "Docs/a.txt", 7, b"a"), Ok("Docs (2)/a.txt".to_owned()));
        assert_eq!(put(&files, "Docs/sub/b.txt", 7, b"b"), Ok("Docs (2)/sub/b.txt".to_owned()));
        // Another batch is another drop.
        assert_eq!(put(&files, "Docs/a.txt", 8, b"c"), Ok("Docs (3)/a.txt".to_owned()));
        assert_eq!(names(&folder.0), ["Docs", "Docs (2)", "Docs (3)"]);
        assert_eq!(names(&folder.0.join("Docs")), ["old.txt"]);
        assert_eq!(fs::read(folder.0.join("Docs (2)/sub/b.txt")).unwrap(), b"b");
    }

    #[test]
    fn a_file_that_stops_halfway_leaves_nothing() {
        let folder = Folder::new("halfway");
        let files = Files::new(FilesTo::folder(&folder.0));
        let file = Arriving { path: "big.bin", batch: 1, length: 1000 };
        let taken = files.take(b"device", &file, b"abc", &mut &b"only this"[..]);
        assert_eq!(taken, Err(500));
        assert!(names(&folder.0).is_empty(), "{:?}", names(&folder.0));
        assert_eq!(files.report().failed, 1);
    }

    #[test]
    fn a_device_is_busy_for_as_long_as_its_file_arrives() {
        /// A file whose bytes are looked at as they are read.
        struct Watched<'a>(&'a Files, usize);
        impl Read for Watched<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(20));
                assert_eq!(self.0.quiet_for(b"device"), Some(Duration::ZERO));
                assert_eq!(self.0.quiet_for(b"another"), None);
                let read = self.1.min(1).min(buffer.len());
                self.1 -= read;
                Ok(read)
            }
        }
        let folder = Folder::new("busy");
        let files = Files::new(FilesTo::folder(&folder.0));
        assert_eq!(files.quiet_for(b"device"), None);
        let file = Arriving { path: "a.bin", batch: 1, length: 3 };
        files.take(b"device", &file, b"", &mut Watched(&files, 3)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert!(files.quiet_for(b"device").unwrap() > Duration::ZERO);

        // One that stops halfway is over too.
        assert_eq!(files.take(b"device", &file, b"", &mut Watched(&files, 1)), Err(500));
        std::thread::sleep(Duration::from_millis(5));
        assert!(files.quiet_for(b"device").unwrap() > Duration::ZERO);
    }

    #[test]
    fn a_path_out_of_the_folder_is_refused() {
        let folder = Folder::new("out");
        let inner = folder.0.join("inner");
        fs::create_dir(&inner).unwrap();
        let files = Files::new(FilesTo::folder(&inner));
        assert_eq!(put(&files, "../escaped.txt", 1, b"x"), Err(400));
        assert_eq!(put(&files, "a/../../escaped.txt", 1, b"x"), Err(400));
        assert_eq!(put(&files, "/etc/passwd", 1, b"x"), Ok("etc/passwd".to_owned()));
        assert_eq!(names(&folder.0), ["inner"]);
    }

    #[test]
    fn nowhere_to_put_files_is_said() {
        let files = Files::new(FilesTo(Arc::new(|| Err(io::ErrorKind::NotFound.into()))));
        assert_eq!(put(&files, "a.txt", 1, b"x"), Err(503));
    }

    #[test]
    fn a_name_whose_numbered_names_are_taken_too_gets_the_next() {
        let taken = |path: &Path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name == "a.txt" || name == "a (2).txt"
        };
        assert_eq!(free(Path::new("/x/a.txt"), taken), Path::new("/x/a (3).txt"));
        let arriving = arriving_name(Path::new("/x/a.txt"));
        let name = arriving.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("a.txt.") && name.ends_with(".leto-part"), "{name}");
        assert_ne!(arriving_name(Path::new("/x/a.txt")), arriving);
    }
}
