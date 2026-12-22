//! What `leto` does when it is started for something other than its
//! window: Leto's service, which Windows starts with the PC, the host with
//! no window that the service runs, and setting the service up or taking
//! it away, and bringing an installed Leto up to date, which the app has
//! this same program do as an administrator.
//! One program for all of it: see `leto_host::service`.

use std::{ffi::OsString, io, path::PathBuf};

use leto_host::service::{
    FROM, HOST_ALONE, INSTALL, NO_ROOM, OWNER, SERVICE, TO, UNINSTALL, UPDATE,
};
use leto_system::service::State;
use leto_update::{Copy, Source, installed};

/// Does what the arguments of this program say, when they name one of the
/// things above: returns the code the program ends with. Nothing for the
/// window.
pub fn run() -> Option<i32> {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    let (first, rest) = arguments.split_first()?;
    let done = match first.to_str()? {
        SERVICE => service(),
        HOST_ALONE => host(),
        INSTALL => return Some(install(rest)),
        UNINSTALL => uninstall(rest),
        UPDATE => update(),
        _ => return None,
    };
    Some(i32::from(done.is_err()))
}

/// Is Leto's service, as Windows starts it: it starts the host in the
/// session on the screen, and again whenever it ends.
fn service() -> io::Result<()> {
    let data = leto_system::service::data_folder()?;
    leto_client::logs::start("leto-service", &data);
    leto_system::service::run(HOST_ALONE)
        .inspect_err(|error| log::error!("Leto's service stops: {error}"))
}

/// Is the host with no window, apart from the app: the service starts it
/// on Windows, and anyone may elsewhere, to try it.
fn host() -> io::Result<()> {
    let settings = match leto_client::default_directory() {
        Ok(settings) => settings,
        // The system may have no folder of its own: the host of the
        // service keeps what it keeps with the service.
        Err(_) if cfg!(windows) => leto_system::service::data_folder()?,
        Err(error) => return Err(io::Error::other(error)),
    };
    let folder = leto_host::service::folder(&settings)?;
    leto_client::logs::start("leto-host", &folder);
    leto_host::service::run_host(&settings)
        .inspect_err(|error| log::error!("the host apart from the app stops: {error}"))
}

/// Sets Leto's service up, or brings it to this copy of Leto, as an
/// administrator: `--install-service --owner <who> --from <folder>`. Its
/// log goes in the folder of the service, which is made first.
fn install(arguments: &[OsString]) -> i32 {
    let Ok(data) = leto_host::service::make_room() else {
        // Nowhere to say why: the code says it.
        return i32::from(NO_ROOM);
    };
    leto_client::logs::start("leto-install", &data);
    let owner = value(arguments, OWNER).and_then(|owner| owner.into_string().ok());
    let from = value(arguments, FROM).map(PathBuf::from);
    match leto_host::service::install(owner.as_deref(), from.as_deref()) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("Leto's service is not set up: {error}");
            1
        }
    }
}

/// Takes Leto's service away, as an administrator: `--uninstall-service
/// --to <folder>`.
fn uninstall(arguments: &[OsString]) -> io::Result<()> {
    // The folder of the service is Leto's own while the service is set up,
    // and nothing is written there otherwise: anyone may make it.
    if leto_system::service::state()? != State::Missing {
        leto_client::logs::start("leto-install", &leto_system::service::data_folder()?);
    }
    let to = value(arguments, TO).map(PathBuf::from);
    leto_host::service::uninstall(to.as_deref())
        .inspect_err(|error| log::error!("Leto's service is not taken away: {error}"))
}

/// Brings an installed Leto to the latest release, as an administrator,
/// and shows its window again: `--install-update`. What to install is asked
/// of GitHub here, never of whoever started this.
fn update() -> io::Result<()> {
    if leto_system::service::state()? != State::Missing {
        leto_client::logs::start("leto-install", &leto_system::service::data_folder()?);
    }
    let copy = Copy::here();
    let Copy::Installed { folder } = &copy else {
        return Err(io::Error::other("this Leto was not installed"));
    };
    let source = Source::default();
    let updated = source.latest().and_then(|release| {
        if copy.wants(&release) {
            installed::install(&source, &release, folder, true)
        } else {
            Err(io::Error::other("no release is newer"))
        }
    });
    updated.inspect_err(|error| log::error!("Leto is not brought up to date: {error}"))
}

/// The argument after `name`, when there is one.
fn value(arguments: &[OsString], name: &str) -> Option<OsString> {
    let at = arguments.iter().position(|argument| argument == name)?;
    arguments.get(at + 1).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_the_argument_after_its_name() {
        let arguments: Vec<OsString> =
            ["--owner", "S-1-5-21-1", "--from", r"C:\Users\A\host"].map(OsString::from).into();
        assert_eq!(value(&arguments, OWNER), Some(OsString::from("S-1-5-21-1")));
        assert_eq!(value(&arguments, FROM), Some(OsString::from(r"C:\Users\A\host")));
        assert_eq!(value(&arguments, TO), None);
        // A name with nothing after it.
        assert_eq!(value(&arguments[..1], OWNER), None);
    }
}
