//! A Leto that its installer put in `Program Files`, brought up to date by
//! the installer of the new release, run in silence over it. It ends the
//! Leto that runs and its service, replaces them, and starts them again:
//! what is asked here most often does not come back.
//!
//! Whoever calls this may write in that folder: Leto's service, or this
//! same program started as an administrator (`leto --install-update`). The
//! installer is downloaded there too, where no ordinary program can put
//! another in its place before it runs.

use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, SystemTime},
};

use crate::{Copy, Release, Source, Version};

/// The folder in Leto's own that the installer is downloaded to.
const WORK: &str = "update";

/// Beside it, the version last installed by itself, to tell that it did not
/// come: Leto would otherwise install it again at each start.
const TRIED: &str = "tried";

/// How long the same version is left alone once it was tried.
const LEFT_ALONE: Duration = Duration::from_secs(24 * 60 * 60);

/// What the installer is run with: in silence, and to show Leto again once
/// it is done.
const SILENT: &str = "/S";
const OPEN: &str = "/OPEN";

/// Whether `version` was installed less than a day ago in `folder`, and is
/// still not the one that runs.
pub fn tried(folder: &Path, version: Version) -> bool {
    let file = folder.join(WORK).join(TRIED);
    let lately = fs::metadata(&file)
        .and_then(|about| about.modified())
        .is_ok_and(|at| SystemTime::now().duration_since(at).unwrap_or_default() < LEFT_ALONE);
    lately
        && fs::read_to_string(&file).is_ok_and(|text| Version::read(text.trim()) == Some(version))
}

/// Takes away the installers of updates before this start, but for one that
/// still runs.
pub fn clean(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder.join(WORK)) else { return };
    for entry in entries.flatten() {
        if entry.path().extension().is_some_and(|end| end == "exe") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Runs the installer of `release` over the Leto in `folder`, which then
/// shows its window again with `open`, and waits for it: it ends this
/// program on its way.
///
/// # Errors
///
/// When the installer cannot be downloaded or started, or fails.
pub fn install(source: &Source, release: &Release, folder: &Path, open: bool) -> io::Result<()> {
    let copy = Copy::Installed { folder: folder.to_owned() };
    let file = copy
        .file_name(release.version)
        .and_then(|name| release.file(&name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no installer in the release"))?;
    let work = folder.join(WORK);
    let _ = fs::remove_dir_all(&work);
    let installer = source.download(file, &work)?;
    fs::write(work.join(TRIED), release.version.to_string())?;

    log::info!("Leto {} is being installed over {}", release.version, Version::here());
    let mut command = Command::new(&installer);
    command.arg(SILENT);
    if open {
        command.arg(OPEN);
    }
    let status = start(&mut command)?.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("the installer ended with {status}")))
    }
}

/// Starts the installer out of the job that the service keeps its host in:
/// it would end with the host, which it is about to end.
#[cfg(windows)]
fn start(command: &mut Command) -> io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt as _;

    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    match command.creation_flags(CREATE_BREAKAWAY_FROM_JOB).spawn() {
        // Started by a program whose job lets nothing out. It may well end
        // no one: the installer is started all the same.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            command.creation_flags(0).spawn()
        }
        started => started,
    }
}

#[cfg(not(windows))]
fn start(command: &mut Command) -> io::Result<std::process::Child> {
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_that_did_not_come_is_left_alone_for_a_day() {
        let folder = std::env::temp_dir().join(format!("leto-tried-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let read = |text| Version::read(text).expect("a version");
        assert!(!tried(&folder, read("9.0.0")));
        let file = folder.join(WORK).join(TRIED);
        fs::create_dir_all(folder.join(WORK)).expect("a folder");
        fs::write(&file, "9.0.0").expect("a file");
        assert!(tried(&folder, read("9.0.0")));
        assert!(!tried(&folder, read("9.0.1")), "another one is worth a try");
        let before = SystemTime::now() - LEFT_ALONE - Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(&file)
            .and_then(|file| file.set_modified(before))
            .expect("an older file");
        assert!(!tried(&folder, read("9.0.0")));
        fs::remove_dir_all(&folder).expect("ours");
    }
}
