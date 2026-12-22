//! Leto kept up to date from its releases on GitHub.
//!
//! [`Source::latest`] asks which release is the latest, [`Copy::here`] says
//! what kind of copy of Leto runs, and so how it is brought up to date:
//!
//! - **installed** on Windows, in `Program Files`: the installer of the new
//!   release runs over it ([`installed`]), started by Leto's service, which
//!   needs nobody's leave, or as an administrator once the person agreed;
//! - **unpacked** from an archive, anywhere the person may write: the new
//!   files take the place of the old ones ([`unpacked`]), and count from
//!   Leto's next start;
//! - anything else is only **told** about: an app on Android, a copy in a
//!   folder it may not write in, and a Leto that was not built as a release,
//!   which must never be replaced by one.
//!
//! A file is only used once its size and its SHA-256 are those GitHub says
//! (`Source::download`). That shows it is the file of the release, whole. It
//! says nothing of who made the release: whoever could publish one on Leto's
//! repository could have it installed.

#[cfg(not(target_os = "android"))]
pub mod installed;
mod source;
#[cfg(not(target_os = "android"))]
pub mod unpacked;

use std::{
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

pub use source::{File, Release, Source};

/// This Leto was built as a release, by `.github/workflows/release.yml`.
/// Any other build, as one from the sources or one handed over to try a
/// change, is never replaced: it may hold what no release has.
pub const RELEASED: bool = option_env!("LETO_RELEASE").is_some();

/// How often Leto asks for the latest release. GitHub answers sixty
/// questions an hour from one address.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How long it waits before it asks again after it could not.
pub const AGAIN: Duration = Duration::from_secs(15 * 60);

/// The number of a release, as `0.2.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u64; 3]);

impl Version {
    /// Reads `0.2.1` or `v0.2.1`. Nothing else: a release for trying out,
    /// as `1.0.0-rc.1`, is offered to nobody.
    pub fn read(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut number = || {
            let part = parts.next()?;
            part.bytes().all(|byte| byte.is_ascii_digit()).then(|| part.parse().ok())?
        };
        let version = Self([number()?, number()?, number()?]);
        parts.next().is_none().then_some(version)
    }

    /// The version of the Leto that runs.
    pub fn here() -> Self {
        Self::read(leto_core::VERSION).unwrap_or(Self([0; 3]))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(formatter, "{major}.{minor}.{patch}")
    }
}

/// What kind of copy of Leto runs. Asked once, as Leto starts: once its
/// file was replaced, the system may name it otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copy {
    /// Installed by Leto's installer, in the folder only an administrator
    /// writes in.
    Installed { folder: PathBuf },
    /// Unpacked from an archive of a release, with its program here.
    Unpacked { program: PathBuf },
    /// Brought up to date by the person.
    Told,
}

impl Copy {
    /// The copy that runs.
    pub fn here() -> Self {
        if !released() || cfg!(target_os = "android") {
            return Self::Told;
        }
        let Ok(program) = std::env::current_exe() else { return Self::Told };
        Self::of(&program, leto_system::service::program_folder().ok().as_deref())
    }

    /// The copy whose program is `program`, where installed ones go in
    /// `installs`.
    fn of(program: &Path, installs: Option<&Path>) -> Self {
        let Some(folder) = program.parent() else { return Self::Told };
        if installs.is_some_and(|installs| same_folder(folder, installs)) {
            // One that the service was given by an unpacked Leto has no
            // uninstaller, and is replaced by that Leto.
            return if folder.join("uninstall.exe").is_file() {
                Self::Installed { folder: folder.to_owned() }
            } else {
                Self::Told
            };
        }
        Self::Unpacked { program: program.to_owned() }
    }

    /// The name of the file of `release` that brings this copy up to date.
    /// `None` where nothing does it but the person.
    pub fn file_name(&self, version: Version) -> Option<String> {
        let platform = platform()?;
        match self {
            Self::Installed { .. } => Some(format!("leto-{version}-{platform}-setup.exe")),
            Self::Unpacked { .. } => {
                let end = if cfg!(windows) { "zip" } else { "tar.gz" };
                Some(format!("leto-{version}-{platform}.{end}"))
            }
            Self::Told => None,
        }
    }

    /// Whether `release` is newer than the Leto that runs and has what this
    /// copy needs. The files of a release come some minutes after it, and
    /// those of one system may never do.
    pub fn wants(&self, release: &Release) -> bool {
        release.version > Version::here()
            && self.file_name(release.version).is_none_or(|name| release.file(&name).is_some())
    }
}

/// Windows' folders go by any case.
fn same_folder(one: &Path, other: &Path) -> bool {
    one.to_string_lossy()
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(other.to_string_lossy().trim_end_matches('\\'))
}

/// What the files of a release for this system are called by, as in
/// `release.yml`.
const fn platform() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x86_64")
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        Some("windows-arm64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x86_64")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-arm64")
    } else {
        None
    }
}

/// Where a build that is no release looks for one instead of GitHub, to try
/// all of this: it then takes itself for a release. A release never reads it.
const TRIAL: &str = "LETO_UPDATES";

fn trial() -> Option<String> {
    if RELEASED { None } else { std::env::var(TRIAL).ok().filter(|address| !address.is_empty()) }
}

fn released() -> bool {
    RELEASED || trial().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_numbers_in_order() {
        let read = |text| Version::read(text).expect("a version");
        assert!(read("v0.10.0") > read("0.9.12"));
        assert_eq!(read("v0.2.1").to_string(), "0.2.1");
        for not_one in ["", "1.2", "1.2.3.4", "1.0.0-rc.1", "v1..2", "1.+2.3", "latest"] {
            assert_eq!(Version::read(not_one), None, "{not_one}");
        }
        assert_eq!(Version::here().to_string(), leto_core::VERSION);
    }

    #[test]
    fn a_build_that_is_no_release_is_never_replaced() {
        const { assert!(!RELEASED, "the tests are not built as a release") };
        assert_eq!(Copy::here(), Copy::Told);
        assert_eq!(Copy::Told.file_name(Version([9, 0, 0])), None);
    }

    #[test]
    fn a_copy_is_installed_only_with_its_uninstaller() {
        let root = std::env::temp_dir().join(format!("leto-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("Leto");
        std::fs::create_dir_all(&folder).expect("a folder");
        let program = folder.join("leto.exe");
        assert_eq!(Copy::of(&program, Some(&folder)), Copy::Told);
        std::fs::write(folder.join("uninstall.exe"), "").expect("a file");
        assert_eq!(Copy::of(&program, Some(&folder)), Copy::Installed { folder: folder.clone() });
        // Anywhere else, that file means nothing.
        let elsewhere = Copy::of(&program, Some(&root.join("other")));
        assert_eq!(elsewhere, Copy::Unpacked { program: program.clone() });
        assert_eq!(Copy::of(&program, None), Copy::Unpacked { program });
        std::fs::remove_dir_all(&root).expect("ours");
    }

    #[test]
    fn a_release_is_wanted_once_it_has_the_file_of_this_copy() {
        let copy = Copy::Unpacked { program: PathBuf::from("leto") };
        let Some(name) = copy.file_name(Version([99, 0, 0])) else { return };
        let mut release = Release {
            version: Version([99, 0, 0]),
            page: "https://example.org".to_owned(),
            files: Vec::new(),
        };
        assert!(!copy.wants(&release), "its files are not there yet");
        assert!(Copy::Told.wants(&release), "the person is told all the same");
        release.files.push(File { name, address: String::new(), size: 1, sha256: String::new() });
        assert!(copy.wants(&release));
        release.version = Version::here();
        assert!(!copy.wants(&release) && !Copy::Told.wants(&release));
    }
}
