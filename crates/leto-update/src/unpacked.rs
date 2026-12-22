//! A Leto unpacked from an archive, brought up to date where it is: the
//! files of the new release take the place of the old ones while Leto runs,
//! and count from its next start. The person's own files beside them stay.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

use crate::{Copy, Release, Source};

/// The folder an update is made ready in, beside the program: on the same
/// disk, so that putting a file in place is all or nothing.
const WORK: &str = ".leto-update";

/// What is replaced where it is there already, beside the program itself.
/// The person may have kept the program and thrown the rest away.
const BESIDE: [&str; 5] = ["leto-cli", "leto-cli.exe", "dist/web", "LICENSE.txt", "README.txt"];

/// Takes away what an update before this start left: on Windows, a program
/// that runs can be moved but not deleted.
pub fn clean(program: &Path) {
    if let Some(folder) = program.parent() {
        let _ = fs::remove_dir_all(folder.join(WORK));
    }
}

/// Puts `release` in the place of the Leto whose program is `program`.
///
/// # Errors
///
/// When the folder cannot be written in, or the release not downloaded or
/// unpacked. The Leto that was there stays then.
pub fn install(source: &Source, release: &Release, program: &Path) -> io::Result<()> {
    let copy = Copy::Unpacked { program: program.to_owned() };
    let file = copy
        .file_name(release.version)
        .and_then(|name| release.file(&name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no file for this system"))?;
    let folder = program.parent().ok_or(io::ErrorKind::NotFound)?;
    let work = folder.join(WORK);
    let _ = fs::remove_dir_all(&work);
    // Before the download: a folder that cannot be written in says so now.
    fs::create_dir(&work)?;
    let installed = source.download(file, &work).and_then(|archive| {
        let fresh = work.join("fresh");
        unpack(&archive, &fresh)?;
        replace(&only_folder(&fresh)?, program, &work.join("old"))
    });
    // What Windows holds goes at the next start.
    let _ = fs::remove_dir_all(&work);
    installed
}

/// The one folder an archive of a release holds.
fn only_folder(fresh: &Path) -> io::Result<PathBuf> {
    let mut entries = fs::read_dir(fresh)?.collect::<io::Result<Vec<_>>>()?;
    match (entries.pop(), entries.is_empty()) {
        (Some(only), true) if only.file_type()?.is_dir() => Ok(only.path()),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "not an archive of Leto")),
    }
}

/// Moves the files of `fresh` in the place of those beside `program`, which
/// go to `old`. When one cannot be, those already moved go back.
fn replace(fresh: &Path, program: &Path, old: &Path) -> io::Result<()> {
    let folder = program.parent().ok_or(io::ErrorKind::NotFound)?;
    let named = fresh.join(if cfg!(windows) { "leto.exe" } else { "leto" });
    if !named.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "the archive holds no Leto"));
    }
    // The program last: as long as it is the old one, so is Leto. It keeps
    // the name the person gave it.
    let mut pairs: Vec<(PathBuf, PathBuf)> = BESIDE
        .iter()
        .map(|name| (fresh.join(name), folder.join(name)))
        .filter(|(from, to)| from.exists() && to.exists())
        .collect();
    pairs.push((named, program.to_owned()));

    fs::create_dir_all(old)?;
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (index, (from, to)) in pairs.into_iter().enumerate() {
        let aside = old.join(OsString::from(index.to_string()));
        let done = fs::rename(&to, &aside).and_then(|()| {
            moved.push((aside, to.clone()));
            fs::rename(&from, &to)
        });
        if let Err(error) = done {
            put_back(&moved);
            return Err(io::Error::new(
                error.kind(),
                format!("{} cannot be replaced: {error}", to.display()),
            ));
        }
    }
    Ok(())
}

fn put_back(moved: &[(PathBuf, PathBuf)]) {
    for (aside, to) in moved.iter().rev() {
        // The new one, if it got there: a folder is not renamed over.
        if to.is_dir() {
            let _ = fs::remove_dir_all(to);
        } else {
            let _ = fs::remove_file(to);
        }
        if let Err(error) = fs::rename(aside, to) {
            log::error!("{} could not be put back: {error}", to.display());
        }
    }
}

/// Unpacks `archive` into `to`. Neither format lets a file out of it.
#[cfg(windows)]
fn unpack(archive: &Path, to: &Path) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(archive)?).map_err(io::Error::other)?;
    archive.extract(to).map_err(io::Error::other)
}

#[cfg(not(windows))]
fn unpack(archive: &Path, to: &Path) -> io::Result<()> {
    let read = flate2::read::GzDecoder::new(io::BufReader::new(fs::File::open(archive)?));
    fs::create_dir_all(to)?;
    tar::Archive::new(read).unpack(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("leto-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    fn write(at: &Path, text: &str) {
        fs::create_dir_all(at.parent().expect("in a folder")).expect("its folder");
        fs::write(at, text).expect("a file");
    }

    fn read(at: &Path) -> String {
        fs::read_to_string(at).unwrap_or_default()
    }

    const NAME: &str = if cfg!(windows) { "leto.exe" } else { "leto" };

    #[test]
    fn the_new_files_take_the_place_of_the_old_ones_and_nothing_else_moves() {
        let root = folder("replace");
        let (fresh, here) = (root.join("fresh"), root.join("here"));
        for (name, text) in
            [(NAME, "new"), ("README.txt", "new"), ("LICENSE.txt", "new"), ("dist/web/a", "new")]
        {
            write(&fresh.join(name), text);
        }
        // Renamed by the person, who also threw the licence away.
        let program = here.join("my leto");
        for (name, text) in
            [("my leto", "old"), ("README.txt", "old"), ("dist/web/b", "old"), ("mine", "mine")]
        {
            write(&here.join(name), text);
        }
        replace(&fresh, &program, &root.join("old")).expect("replaced");
        assert_eq!(read(&program), "new");
        assert_eq!(read(&here.join("README.txt")), "new");
        assert_eq!(read(&here.join("dist/web/a")), "new");
        assert!(!here.join("dist/web/b").exists());
        assert!(!here.join("LICENSE.txt").exists());
        assert_eq!(read(&here.join("mine")), "mine");
        fs::remove_dir_all(&root).expect("ours");
    }

    #[test]
    fn what_was_moved_goes_back_when_the_program_cannot_be_replaced() {
        let root = folder("back");
        let (fresh, here) = (root.join("fresh"), root.join("here"));
        for name in [NAME, "README.txt", "dist/web/a"] {
            write(&fresh.join(name), "new");
        }
        for name in ["README.txt", "dist/web/a"] {
            write(&here.join(name), "old");
        }
        // The program is gone, so it cannot be set aside.
        assert!(replace(&fresh, &here.join("leto"), &root.join("old")).is_err());
        assert_eq!(read(&here.join("README.txt")), "old");
        assert_eq!(read(&here.join("dist/web/a")), "old");
        fs::remove_dir_all(&root).expect("ours");
    }

    #[cfg(unix)]
    #[test]
    fn a_release_is_downloaded_unpacked_and_put_in_place() {
        use crate::source::tests::{serve, sha256};
        use std::os::unix::fs::PermissionsExt as _;

        let version = crate::Version::read("99.0.0").expect("a version");
        let root = folder("whole");
        let program = root.join("leto");
        write(&program, "old");
        let copy = Copy::Unpacked { program: program.clone() };
        // A system no release is built for.
        let Some(name) = copy.file_name(version) else { return };

        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o755);
        archive.append_data(&mut header, "leto-99.0.0/leto", &b"new"[..]).expect("written");
        let archive = archive.into_inner().and_then(|gz| gz.finish()).expect("an archive");

        let address = serve(|address| {
            let said = serde_json::json!({
                "tag_name": "v99.0.0", "html_url": address, "assets": [{
                    "name": name, "size": archive.len(), "state": "uploaded",
                    "digest": format!("sha256:{}", sha256(&archive)),
                    "browser_download_url": format!("{address}/{name}"),
                }],
            });
            vec![
                ("/latest".to_owned(), said.to_string().into_bytes()),
                (format!("/{name}"), archive),
            ]
        });
        let source = Source::at(&address);
        let release = source.latest().expect("a release");
        assert!(copy.wants(&release));
        install(&source, &release, &program).expect("installed");
        assert_eq!(read(&program), "new");
        let mode = fs::metadata(&program).expect("there").permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "it can be started");
        assert!(!root.join(WORK).exists());
        fs::remove_dir_all(&root).expect("ours");
    }
}
