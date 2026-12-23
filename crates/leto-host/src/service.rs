//! Leto's host as the service of Windows runs it, apart from the app, and
//! setting that service up: see `leto_system::service`.
//!
//! The host of the service keeps what the PC is to its devices (who it
//! is, and the devices paired with it) in `C:\ProgramData\Leto\host`, which
//! only the system and the administrators reach, and its logs beside it in
//! `logs`, which the people of the PC may read. The app reaches it through
//! the [`link`](crate::link): only the person who set the service up may,
//! beside the administrators.
//!
//! The first time the service is set up, it takes over the host of the
//! app, the same PC to every device; taken away, it hands it back.
//!
//! Elsewhere than on Windows there is no service, but `leto --host` runs
//! the host all the same, beside the settings of the person: the app finds
//! it there and leaves the PC to it, which is the way to try all of this
//! on Linux.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

use leto_system::{
    networks::{self, Tunnel},
    pipe,
    service::{self, State},
};

use crate::{
    desktop::{self, Sharing},
    link::{self, Served},
    server, updates,
};

/// The folder of the host, beside the one of the logs.
const HOST: &str = "host";

/// The file that says who set the service up: they may reach its host,
/// beside the administrators.
const OWNER_FILE: &str = "owner";

/// What the service is started with, and what it starts.
pub const SERVICE: &str = "--service";
pub const HOST_ALONE: &str = "--host";

/// What the app has this same program do as an administrator: set the
/// service up for the person `OWNER` names, taking over the host kept in
/// `FROM`, or take it away, handing its host back to `TO`.
pub const INSTALL: &str = "--install-service";
pub const UNINSTALL: &str = "--uninstall-service";
pub const OWNER: &str = "--owner";
pub const FROM: &str = "--from";
pub const TO: &str = "--to";

/// Instead of `OWNER` and `FROM`, or of `TO`: the person signed in, whoever
/// runs this, and the host of their app when it is them. Leto's installer
/// knows neither.
pub const SIGNED_IN: &str = "--signed-in";

/// What Leto's installer has it do besides: stop the service and end every
/// Leto of `C:\Program Files\Leto`, whose files it is about to replace; put
/// in the driver of the screens Leto makes, from the folder named after it,
/// or take it out; and open the app for the person signed in.
pub const MAKE_WAY: &str = "--make-way";
pub const ADD_SCREENS: &str = "--install-screen-driver";
pub const REMOVE_SCREENS: &str = "--uninstall-screen-driver";
pub const OPEN: &str = "--open";

/// What the two about the driver end with when Windows has to start again.
pub const RESTART: u8 = 3;

/// What Leto's installer leaves beside the program, to take it away with:
/// where it is, `C:\Program Files\Leto` is the installer's.
const UNINSTALLER: &str = "uninstall.exe";

/// What the app has this same program do as an administrator where no
/// service runs: bring an installed Leto to the latest release.
pub const UPDATE: &str = "--install-update";

/// What `INSTALL` ends with when the folder of the service could not be
/// made: there is no log to read then.
pub const NO_ROOM: u8 = 2;

/// How long a host that could not start waits before it tries again: a PC
/// that is starting may show no screen yet.
const AGAIN: Duration = Duration::from_secs(5);

/// How often the networks of the PC are looked at: a tunnel that opens
/// lets devices in within that time.
const NETWORKS: Duration = Duration::from_secs(3);

/// How long a program that ended is given to let go of its file.
const LET_GO: Duration = Duration::from_secs(10);

/// Where the app finds the host apart from it: on Windows, the pipe of
/// the service; elsewhere, a socket beside the settings in `settings`.
pub fn link_at(settings: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(service::LINK) } else { settings.join("host.sock") }
}

/// Whether a host runs apart from the app, which leaves this PC to it then:
/// what Windows says of the service, and elsewhere whether a host started
/// by hand answers beside the settings in `settings`.
///
/// # Errors
///
/// When Windows does not say.
pub fn state(settings: &Path) -> io::Result<State> {
    if cfg!(windows) {
        return service::state();
    }
    Ok(if pipe::connect(&link_at(settings)).is_ok() { State::Running } else { State::Missing })
}

/// The folder of what the host apart from the app keeps, and of its logs:
/// `C:\ProgramData\Leto` on Windows, and elsewhere the settings in
/// `settings`.
///
/// # Errors
///
/// When Windows does not say where its folders are.
pub fn folder(settings: &Path) -> io::Result<PathBuf> {
    if cfg!(windows) { service::data_folder() } else { Ok(settings.to_owned()) }
}

/// Is the host with no window, `leto --host`, until the program is ended:
/// on Windows, as the service starts it, with what the PC keeps; elsewhere
/// with what is kept beside the settings in `settings`.
///
/// # Errors
///
/// When the folder cannot be kept to the administrators, or another host
/// listens to the app already.
pub fn run_host(settings: &Path) -> io::Result<()> {
    let data = folder(settings)?;
    let store = data.join(HOST);
    let owner = if cfg!(windows) {
        // As they should be, whoever made them.
        service::keep_to_administrators(&data, true)?;
        service::keep_to_administrators(&store, false)?;
        fs::read_to_string(data.join(OWNER_FILE)).ok().map(|owner| owner.trim().to_owned())
    } else {
        None
    };
    let listener = pipe::Listener::bind(&link_at(settings), owner.as_deref())?;
    log::info!(
        "Leto's host runs apart from the app{}",
        if owner.is_some() { ", for the person who set the service up" } else { "" }
    );
    let served = Arc::new(Served::default());
    let starting = Arc::clone(&served);
    thread::Builder::new().name("leto-host start".to_owned()).spawn({
        let store = store.clone();
        move || start(&store, &starting)
    })?;
    let updated = Arc::clone(&served);
    thread::Builder::new()
        .name("leto-host updates".to_owned())
        .spawn(move || updates::keep(updated.word(), || updated.streaming(), &store))?;
    if cfg!(windows) {
        let followed = Arc::clone(&served);
        thread::Builder::new()
            .name("leto-host networks".to_owned())
            .spawn(move || follow_networks(&followed))?;
    }
    link::serve(&listener, &served);
    Ok(())
}

/// Keeps Windows' firewall as the networks of this PC need it, and tells the
/// app of those where devices do not reach it. The rule an earlier version
/// made is replaced as the host starts.
fn follow_networks(served: &Served) {
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(error) => {
            log::warn!("Windows' firewall is left as it is: {error}");
            return;
        }
    };
    if let Err(error) = service::let_through_firewall(&program) {
        log::warn!("devices may not reach the service through Windows' firewall: {error}");
    }
    let mut through: Option<Vec<Tunnel>> = None;
    let mut public = Vec::new();
    let mut failed = false;
    loop {
        let looked = networks::look().and_then(|now| {
            if public != now.public {
                for network in &now.public {
                    log::warn!(
                        "Windows counts the network \u{201c}{}\u{201d} as public: devices on it do \
                         not reach this PC",
                        network.name
                    );
                }
                public.clone_from(&now.public);
            }
            served.on_public(now.public);
            if through.as_ref() != Some(&now.tunnels) {
                service::let_tunnels_through(&program, &now.tunnels)?;
                for tunnel in &now.tunnels {
                    log::info!("devices reach this PC through the tunnel {}", tunnel.name);
                }
                through = Some(now.tunnels);
            }
            Ok(())
        });
        // Said once, however long it lasts.
        if let Err(error) = &looked
            && !failed
        {
            log::warn!("the firewall does not follow the networks of this PC: {error}");
        }
        failed = looked.is_err();
        thread::sleep(NETWORKS);
    }
}

/// Starts streaming this PC, and tries again until it does.
fn start(store: &Path, served: &Served) {
    // Its folder is the lock: whoever takes the service away hands the key
    // back, and runs as someone else.
    let sharing = Sharing { locks_key: false, ..Sharing::default() };
    loop {
        match desktop::start_here(store, &sharing) {
            Ok(shared) => {
                served.running(shared);
                return;
            }
            Err(error) => {
                log::warn!("this PC is not streamed yet, tried again in a moment: {error}");
                served.failed(error.to_string());
                thread::sleep(AGAIN);
            }
        }
    }
}

/// Makes room for the service in `C:\ProgramData\Leto`, and returns that
/// folder, before anything is written there, its log first. The first
/// time, whatever is there goes: an ordinary program may make that folder,
/// and put in it a host of its own, or have the log of an administrator
/// written into a file of Windows.
///
/// # Errors
///
/// When the folder cannot be emptied or kept to the administrators.
pub fn make_room() -> io::Result<PathBuf> {
    let data = service::data_folder()?;
    let fresh = service::state()? == State::Missing;
    if fresh {
        match fs::remove_dir_all(&data) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    service::keep_to_administrators(&data, true)?;
    // Whatever came in between, while the folder was anyone's, would stay.
    if fresh && fs::read_dir(&data)?.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("something came into {} while it was made", data.display()),
        ));
    }
    Ok(data)
}

/// Sets Leto's service up, or brings it to this copy of Leto, and starts
/// it: `leto --install-service`, as an administrator, once [`make_room`]
/// was. `owner` is who may reach its host beside the administrators, and
/// `kept` the folder of the app's own host, which the service takes over
/// the first time.
///
/// # Errors
///
/// When a step fails: the log says which.
pub fn install(owner: Option<&str>, kept: Option<&Path>) -> io::Result<()> {
    let data = service::data_folder()?;
    let first = service::state()? == State::Missing;
    // Its program goes where only an administrator writes: the system
    // runs it.
    service::stop()?;
    let program = place_program()?;
    log::info!("Leto's service runs {}", program.display());

    let store = data.join(HOST);
    service::keep_to_administrators(&store, false)?;
    if first
        && let Some(kept) = kept
        && server::pass_on(kept, &store)?
    {
        log::info!("the service takes over the host of the app: the same PC to every device");
    }
    if let Some(owner) = owner {
        fs::write(data.join(OWNER_FILE), owner)?;
    }
    let again = service::set_up(&program, SERVICE)?;
    log::info!("Leto's service is {}", if again { "brought to this copy" } else { "set up" });
    if let Err(error) = service::let_through_firewall(&program) {
        log::warn!("devices may not reach the service through Windows' firewall: {error}");
    }
    service::start()?;
    log::info!("Leto's service runs, and starts with Windows");
    Ok(())
}

/// Takes Leto's service away: `leto --uninstall-service`, as an
/// administrator. `kept` is the folder of the app's own host, which gets
/// the host of the service back.
///
/// # Errors
///
/// When the service is not taken away, or the host not handed back.
pub fn uninstall(kept: Option<&Path>) -> io::Result<()> {
    service::remove()?;
    log::info!("Leto's service is taken away");
    let store = service::data_folder()?.join(HOST);
    match kept {
        // An administrator writes there: the folder of the person, and no
        // other that a link or a junction leads to.
        Some(kept) if leads_elsewhere(kept) => log::warn!(
            "the host of the service is not handed back: {} leads elsewhere",
            kept.display()
        ),
        Some(kept) if server::hand_back(&store, kept)? => {
            log::info!("the app takes the host of the service back: the same PC to every device");
        }
        _ => {}
    }
    if let Err(error) = service::close_firewall() {
        log::warn!("the rule of Windows' firewall stays: {error}");
    }
    remove_program();
    Ok(())
}

/// Stops the service and ends every Leto that runs from the folder of its
/// program, so that the files there can be replaced: `leto --make-way`,
/// run from somewhere else. The service stays set up.
///
/// # Errors
///
/// When one of them does not end.
pub fn make_way() -> io::Result<()> {
    service::stop()?;
    // Whichever of them the service's own host was, it is gone with it.
    leto_system::programs::end_all_in(&service::program_folder()?).map(drop)
}

/// Copies this program, and the libraries beside it, to the folder the
/// service runs it from. Returns where it is there.
fn place_program() -> io::Result<PathBuf> {
    let here = std::env::current_exe()?;
    let folder = service::program_folder()?;
    fs::create_dir_all(&folder)?;
    let program = folder.join("leto.exe");
    if same_file(&here, &program) {
        return Ok(program);
    }
    copy_patiently(&here, &program)?;
    // A build that needs libraries of its own has them beside it.
    if let Some(beside) = here.parent() {
        for entry in fs::read_dir(beside)? {
            let path = entry?.path();
            let library = path.extension().is_some_and(|end| end.eq_ignore_ascii_case("dll"));
            if let (true, Some(name)) = (library, path.file_name()) {
                copy_patiently(&path, &folder.join(name))?;
            }
        }
    }
    Ok(program)
}

/// The program of the service goes, unless it is this very one, or the
/// installer put it there: its uninstaller takes it away.
fn remove_program() {
    let Ok(folder) = service::program_folder() else { return };
    if folder.join(UNINSTALLER).exists() {
        return;
    }
    let here = std::env::current_exe().ok().and_then(|here| fs::canonicalize(here).ok());
    let there = fs::canonicalize(&folder).ok();
    if let (Some(here), Some(there)) = (here, there)
        && here.starts_with(there)
    {
        return;
    }
    let since = std::time::Instant::now();
    // The host that just ended may hold its file a moment longer.
    while let Err(error) = fs::remove_dir_all(&folder) {
        if error.kind() == io::ErrorKind::NotFound {
            return;
        }
        if since.elapsed() >= LET_GO {
            log::warn!("the program of the service stays in {}: {error}", folder.display());
            return;
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// Whether `path`, or a folder it is in, is a link or a junction, which
/// lead elsewhere.
fn leads_elsewhere(path: &Path) -> bool {
    path.ancestors()
        .any(|step| fs::symlink_metadata(step).is_ok_and(|about| about.file_type().is_symlink()))
}

fn same_file(one: &Path, other: &Path) -> bool {
    matches!((fs::canonicalize(one), fs::canonicalize(other)), (Ok(one), Ok(other)) if one == other)
}

/// Copies `from` to `to`, waiting a moment for a program that just ended
/// to let go of `to`.
fn copy_patiently(from: &Path, to: &Path) -> io::Result<()> {
    let since = std::time::Instant::now();
    loop {
        match fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(error) if since.elapsed() < LET_GO && is_held(&error) => {
                thread::sleep(Duration::from_millis(250));
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("{} could not be copied to {}: {error}", from.display(), to.display()),
                ));
            }
        }
    }
}

/// Whether a file is held by a program that runs: Windows says it is in
/// use, or refuses.
fn is_held(error: &io::Error) -> bool {
    // ERROR_SHARING_VIOLATION
    error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32)
}

// Links are made on Unix without asking anyone.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_folder_reached_through_a_link_leads_elsewhere() {
        // Where it truly is: on macOS, the folder of temporary files is
        // reached through a link itself.
        let temporary =
            fs::canonicalize(std::env::temp_dir()).expect("a folder for temporary files");
        let root = temporary.join(format!("leto-elsewhere-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (real, linked) = (root.join("real"), root.join("linked"));
        fs::create_dir_all(real.join("host")).expect("a folder");
        std::os::unix::fs::symlink(&real, &linked).expect("a link");
        assert!(!leads_elsewhere(&real.join("host")));
        assert!(leads_elsewhere(&linked.join("host")));
        assert!(leads_elsewhere(&linked));
        // Nothing there yet leads nowhere.
        assert!(!leads_elsewhere(&real.join("not yet")));
        let _ = fs::remove_dir_all(&root);
    }
}
