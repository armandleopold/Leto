//! Files of this device put on a PC, as `leto_return::files` describes it.
//!
//! What the person dropped is gathered first ([`gather`]): a file goes as
//! it is, a folder with everything in it, under its own name. Then each
//! file goes on Leto's API, inside the TLS of the pairing, one after the
//! other, and the PC answers where it put it.

use std::{
    fmt,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use leto_return::files;

use crate::{Error, ProtocolError, camera::LetoApi};

/// The most files one drop sends. More is not a drop a person means.
const MOST_FILES: usize = 100_000;

/// Why files did not reach a PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesRefusal {
    /// It takes none: every Sunshine and Apollo, and a Leto beside one.
    NotTaken,
    /// Its owner does not let this device send any.
    NotAllowed,
    /// Nobody is signed in on it, so there is no desktop to put them on.
    NowhereToPut,
    /// It has no room left.
    NoRoom,
    /// It could not use this name.
    BadName(String),
    /// This device could not read this file.
    Unreadable(String),
    /// The person stopped them.
    Stopped,
}

impl fmt::Display for FilesRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotTaken => f.write_str("it takes none"),
            Self::NotAllowed => f.write_str("its owner does not allow it"),
            Self::NowhereToPut => f.write_str("nobody is signed in on it"),
            Self::NoRoom => f.write_str("it has no room left"),
            Self::BadName(name) => write!(f, "it cannot name a file \"{name}\""),
            Self::Unreadable(name) => write!(f, "\"{name}\" could not be read on this device"),
            Self::Stopped => f.write_str("they were stopped"),
        }
    }
}

/// A file to put on the PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// Where it is on this device.
    pub source: PathBuf,
    /// Where it goes on the PC, folders split by `/`.
    pub path: String,
    pub length: u64,
}

/// How files on their way to a PC are doing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Progress {
    /// The file on its way, as it goes on the PC.
    pub current: String,
    /// Files that arrived so far, of how many.
    pub files_done: usize,
    pub files: usize,
    /// Bytes that left so far, of how many.
    pub bytes_done: u64,
    pub bytes: u64,
}

/// The files of what the person dropped: the files, and what the folders
/// hold, with the folders they are in under that folder's name. Links to
/// folders are not followed, so that a folder never holds itself.
///
/// # Errors
///
/// When something dropped cannot be read, or holds too many files.
pub fn gather(dropped: &[PathBuf]) -> Result<Vec<Outgoing>, Error> {
    let mut outgoing = Vec::new();
    for path in dropped {
        let name = shown_name(path);
        add(path, name.clone(), &mut outgoing)
            .map_err(|_| Error::Files(FilesRefusal::Unreadable(name)))?;
    }
    Ok(outgoing)
}

/// The name a dropped file or folder goes by.
fn shown_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn add(path: &Path, shown: String, outgoing: &mut Vec<Outgoing>) -> io::Result<()> {
    let link = fs::symlink_metadata(path)?;
    let metadata = if link.file_type().is_symlink() { fs::metadata(path)? } else { link.clone() };
    if metadata.is_file() {
        if outgoing.len() >= MOST_FILES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        outgoing.push(Outgoing { source: path.to_path_buf(), path: shown, length: metadata.len() });
    } else if metadata.is_dir() && !link.file_type().is_symlink() {
        let mut entries: Vec<_> = fs::read_dir(path)?.collect::<io::Result<_>>()?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            add(&entry.path(), format!("{shown}/{name}"), outgoing)?;
        }
    }
    Ok(())
}

/// A number for the files dropped together, that the PC tells drops apart
/// by.
fn new_batch() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (since.as_nanos() as u64) ^ (u64::from(std::process::id()) << 48)
}

impl LetoApi {
    /// Whether the PC takes files.
    pub(crate) fn takes_files(&self) -> bool {
        self.offer().files
    }

    /// Puts `outgoing` on the PC, one after the other, telling `progress`
    /// how far it got; `progress` stops them by returning false. Returns
    /// where each went.
    pub(crate) fn send_files(
        &self,
        outgoing: &[Outgoing],
        progress: &mut dyn FnMut(&Progress) -> bool,
    ) -> Result<Vec<String>, Error> {
        let batch = new_batch();
        let mut now = Progress {
            files: outgoing.len(),
            bytes: outgoing.iter().map(|file| file.length).sum(),
            ..Progress::default()
        };
        let mut saved = Vec::with_capacity(outgoing.len());
        for file in outgoing {
            now.current.clone_from(&file.path);
            if !progress(&now) {
                return Err(Error::Files(FilesRefusal::Stopped));
            }
            let mut source = File::open(&file.source)
                .map_err(|_| Error::Files(FilesRefusal::Unreadable(file.path.clone())))?;
            let before = now.bytes_done;
            let mut stopped = false;
            let reply = self.transport.put(
                &self.hostport,
                &files::put(&file.path, batch),
                file.length,
                &mut source,
                &mut |sent| {
                    now.bytes_done = before + sent;
                    stopped = !progress(&now);
                    !stopped
                },
            );
            if stopped {
                return Err(Error::Files(FilesRefusal::Stopped));
            }
            let reply = reply.map_err(|error| refusal(error, &file.path))?;
            let answer: files::Saved = serde_json::from_slice(&reply.body)
                .map_err(|error| Error::Protocol(error.to_string()))?;
            saved.push(answer.path);
            now.bytes_done = before + file.length;
            now.files_done += 1;
        }
        now.current.clear();
        progress(&now);
        Ok(saved)
    }
}

/// What a PC meant by not taking the file at `path`.
fn refusal(error: ProtocolError, path: &str) -> Error {
    let refused = match error {
        ProtocolError::StatusCode { code: 403, .. } => FilesRefusal::NotAllowed,
        ProtocolError::StatusCode { code: 404 | 405, .. } => FilesRefusal::NotTaken,
        ProtocolError::StatusCode { code: 400, .. } => FilesRefusal::BadName(path.to_owned()),
        ProtocolError::StatusCode { code: 503, .. } => FilesRefusal::NowhereToPut,
        ProtocolError::StatusCode { code: 507, .. } => FilesRefusal::NoRoom,
        other => return Error::from(other),
    };
    Error::Files(refused)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_goes_with_everything_in_it_under_its_name() {
        let root = std::env::temp_dir().join(format!("leto-gather-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Docs/sub")).unwrap();
        fs::create_dir_all(root.join("Docs/empty")).unwrap();
        fs::write(root.join("Docs/b.txt"), b"bb").unwrap();
        fs::write(root.join("Docs/sub/c.txt"), b"ccc").unwrap();
        fs::write(root.join("a.pdf"), b"a").unwrap();

        let outgoing = gather(&[root.join("a.pdf"), root.join("Docs")]).unwrap();
        let paths: Vec<_> = outgoing.iter().map(|file| (file.path.as_str(), file.length)).collect();
        assert_eq!(paths, [("a.pdf", 1), ("Docs/b.txt", 2), ("Docs/sub/c.txt", 3)]);

        let missing = gather(&[root.join("gone.txt")]);
        assert!(
            matches!(&missing, Err(Error::Files(FilesRefusal::Unreadable(name))) if name == "gone.txt"),
            "{missing:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn what_a_pc_says_is_told_in_words() {
        let status = |code| ProtocolError::StatusCode { code, reason: String::new() };
        let told = |code| refusal(status(code), "a.txt").to_string();
        assert_eq!(told(404), "the PC did not take the files: it takes none");
        assert_eq!(told(503), "the PC did not take the files: nobody is signed in on it");
        assert_eq!(told(507), "the PC did not take the files: it has no room left");
        assert_eq!(told(400), "the PC did not take the files: it cannot name a file \"a.txt\"");
    }
}
