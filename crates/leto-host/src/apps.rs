//! The apps a PC shared by Leto itself offers, with their covers, and what
//! starting one runs on the PC.
//!
//! When an Apollo or a Sunshine is installed on the PC, Leto offers the
//! apps its owner set up there, with the same covers, from its `apps.json`
//! and its `assets` folder: the same PC looks the same through either. It
//! never writes there. Without one, it offers what a fresh Apollo offers:
//! the desktop, and Steam in Big Picture.
//!
//! Starting an app runs what `apps.json` says, the way Sunshine runs it: the
//! `do` of each preparation, waited for, then what is `detached`, left to
//! run, then `cmd`, ended with the app. Closing it ends `cmd` and runs the
//! `undo` of each preparation, the last one first. Everything runs as the
//! person signed in to the PC ([`leto_system::run`]).
//!
//! What Apollo has and this leaves out for now: its "Virtual Display" app
//! and an app's own `virtual-display` (a screen made for the device), the
//! end of the stream when `cmd` ends by itself, commands run as an
//! administrator (`elevated`), and the commands of every app
//! (`global_prep_cmd`). See `docs/roadmap.md`.
//!
//! The apps of the PC are read again each time a device lists them
//! ([`Starts::of_this_pc`]), so an app set up while Leto runs is seen
//! without starting it again. An app that runs is closed as it started.

use std::{
    collections::HashMap,
    fmt, fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use leto_system::run::{self, Running};
use serde::Deserialize;

use crate::server::{App, Starter};

/// The id of the desktop, as it always was on a PC shared by Leto.
pub const DESKTOP: u32 = 1;

/// The covers Apollo ships, for an app whose own cannot be read, and for
/// the apps offered without one. From Apollo (GPL-3.0), as Leto.
const DESKTOP_COVER: &[u8] = include_bytes!("../assets/covers/desktop.png");
const STEAM_COVER: &[u8] = include_bytes!("../assets/covers/steam.png");
const BOX_COVER: &[u8] = include_bytes!("../assets/covers/box.png");

/// How long a preparation may take before the next one runs anyway.
const PREPARATION_PATIENCE: Duration = Duration::from_secs(15);

/// An app, and what starting it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    pub id: u32,
    pub title: String,
    /// The cover, as the bytes of a PNG file.
    pub cover: Vec<u8>,
    pub runs: Runs,
}

/// What starting an app runs on the PC. Nothing, for the desktop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Runs {
    /// What is run first, waited for, and what puts it back once the app
    /// closes.
    pub preparations: Vec<Preparation>,
    /// What is started and left to run.
    pub detached: Vec<String>,
    /// What is started and ended with the app.
    pub command: Option<String>,
    /// Where they run.
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preparation {
    pub run: Option<String>,
    pub undo: Option<String>,
}

impl Runs {
    fn is_empty(&self) -> bool {
        self.preparations.is_empty() && self.detached.is_empty() && self.command.is_none()
    }
}

/// The apps this PC offers: those of the Apollo or the Sunshine installed
/// on it, or else the desktop and Steam.
pub fn of_this_pc() -> Vec<Offered> {
    let (apps, said) = found_on_this_pc();
    log::info!("{said}");
    apps
}

/// The apps this PC offers, and where they come from, said for the log.
fn found_on_this_pc() -> (Vec<Offered>, String) {
    let mut said = Vec::new();
    for folder in crate::apollo::usual_folders() {
        let file = crate::apollo::apps_file(&folder);
        if !file.is_file() {
            continue;
        }
        match read(&file, &assets_beside(&folder)) {
            Ok(apps) if !apps.is_empty() => {
                said.push(format!(
                    "{} apps offered, as {} sets them up",
                    apps.len(),
                    file.display()
                ));
                return (apps, said.join("; "));
            }
            Ok(_) => said.push(format!("{} offers no app", file.display())),
            Err(error) => {
                said.push(format!("the apps of {} could not be read: {error}", file.display()));
            }
        }
    }
    said.push("the desktop and Steam offered".to_owned());
    (usual(), said.join("; "))
}

/// What a fresh Apollo offers: the desktop, and Steam in Big Picture.
pub fn usual() -> Vec<Offered> {
    vec![
        Offered {
            id: DESKTOP,
            title: "Desktop".to_owned(),
            cover: DESKTOP_COVER.to_vec(),
            runs: Runs::default(),
        },
        Offered {
            id: id_of("Steam Big Picture"),
            title: "Steam Big Picture".to_owned(),
            cover: STEAM_COVER.to_vec(),
            runs: Runs {
                preparations: vec![Preparation {
                    run: None,
                    undo: Some("steam://close/bigpicture".to_owned()),
                }],
                detached: vec!["steam://open/bigpicture".to_owned()],
                command: None,
                folder: None,
            },
        },
    ]
}

/// Where Apollo keeps the covers it ships, beside its settings folder.
fn assets_beside(settings: &Path) -> PathBuf {
    settings.parent().map_or_else(|| settings.join("assets"), |program| program.join("assets"))
}

/// Why `apps.json` could not be read.
#[derive(Debug)]
pub enum Unread {
    File(std::io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(error) => write!(f, "{error}"),
            Self::Json(error) => write!(f, "it is not the JSON of apps: {error}"),
        }
    }
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    env: HashMap<String, serde_json::Value>,
    #[serde(default)]
    apps: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    cmd: String,
    #[serde(default, rename = "working-dir")]
    working_dir: String,
    #[serde(default, rename = "image-path")]
    image_path: String,
    #[serde(default)]
    detached: Vec<String>,
    #[serde(default, rename = "prep-cmd")]
    prep_cmd: Vec<PrepEntry>,
}

#[derive(Deserialize)]
struct PrepEntry {
    #[serde(default, rename = "do")]
    run: String,
    #[serde(default)]
    undo: String,
}

/// The apps `apps.json` in `file` sets up, their covers looked for in
/// `assets` first, as Apollo does.
///
/// # Errors
///
/// When the file cannot be read, or is not the JSON of apps.
pub fn read(file: &Path, assets: &Path) -> Result<Vec<Offered>, Unread> {
    let text = fs::read_to_string(file).map_err(Unread::File)?;
    let parsed: File =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(Unread::Json)?;
    let variables: HashMap<String, String> = parsed
        .env
        .into_iter()
        .map(|(name, value)| {
            let value = match value {
                serde_json::Value::String(text) => text,
                other => other.to_string(),
            };
            (name, value)
        })
        .collect();
    let expand = |text: &str| -> Option<String> {
        let text = expanded(text, &variables);
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };

    let mut apps: Vec<Offered> = Vec::new();
    for entry in parsed.apps {
        let Some(title) = expand(&entry.name) else { continue };
        let runs = Runs {
            preparations: entry
                .prep_cmd
                .iter()
                .map(|prep| Preparation { run: expand(&prep.run), undo: expand(&prep.undo) })
                .filter(|prep| prep.run.is_some() || prep.undo.is_some())
                .collect(),
            detached: entry.detached.iter().filter_map(|line| expand(line)).collect(),
            command: expand(&entry.cmd),
            folder: expand(&entry.working_dir).map(PathBuf::from),
        };
        let cover = cover(expand(&entry.image_path).as_deref(), assets, &title, &runs);
        let mut id = if title == "Desktop" && runs.is_empty() { DESKTOP } else { id_of(&title) };
        while apps.iter().any(|app| app.id == id) {
            id = id.wrapping_add(1).max(2);
        }
        apps.push(Offered { id, title, cover, runs });
    }
    Ok(apps)
}

/// `$(NAME)` replaced by the variable of that name in `apps.json`, or else
/// of the system, and `$$` by `$`, as Sunshine reads them.
fn expanded(text: &str, variables: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(after) = after.strip_prefix('$') {
            out.push('$');
            rest = after;
        } else if let Some((name, after)) =
            after.strip_prefix('(').and_then(|inner| inner.split_once(')'))
        {
            let value = variables.get(name).cloned().or_else(|| {
                std::env::vars().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, v)| v)
            });
            out.push_str(&value.unwrap_or_default());
            rest = after;
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// The cover of an app: its own PNG, in `assets` or where it says, as
/// Apollo looks for it; else Apollo's own for the desktop and Steam, and a
/// plain box for the rest.
fn cover(path: Option<&str>, assets: &Path, title: &str, runs: &Runs) -> Vec<u8> {
    let own = path.filter(|path| path.to_ascii_lowercase().ends_with(".png")).and_then(|path| {
        let name = path.trim_start_matches("./assets/").trim_start_matches(".\\assets\\");
        [assets.join(name), PathBuf::from(path)].into_iter().find_map(|file| fs::read(file).ok())
    });
    own.filter(|bytes| bytes.starts_with(b"\x89PNG")).unwrap_or_else(|| {
        let everything = format!("{title} {:?}", runs).to_ascii_lowercase();
        if everything.contains("steam") {
            STEAM_COVER.to_vec()
        } else if runs.is_empty() {
            DESKTOP_COVER.to_vec()
        } else {
            BOX_COVER.to_vec()
        }
    })
}

/// An id for the app called `title`, the same every time and for every
/// device, never the desktop's: FNV-1a, kept positive as clients read it.
fn id_of(title: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in title.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash & 0x7fff_ffff).max(2)
}

/// The apps as the host lists them.
pub fn listed(apps: &[Offered]) -> Vec<App> {
    apps.iter()
        .map(|app| App {
            id: app.id,
            title: app.title.clone(),
            hdr: false,
            cover: app.cover.clone(),
        })
        .collect()
}

/// Reads the apps again, and says where they come from.
type Source = dyn Fn() -> (Vec<Offered>, String) + Send + Sync;

/// Starts the apps of [`Offered`] on this PC, and closes them.
pub struct Starts {
    /// Where the apps are read again from when a device asks, with what
    /// is said of them in the log; nothing for apps that never change.
    source: Option<Box<Source>>,
    apps: Mutex<Vec<Offered>>,
    /// The apps that run, as they were when they started, and the `cmd`
    /// of each, ended when it closes.
    running: Mutex<Vec<(Offered, Option<Running>)>>,
}

impl fmt::Debug for Starts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner).len();
        f.debug_struct("Starts")
            .field("read_again", &self.source.is_some())
            .field("apps", &apps)
            .finish_non_exhaustive()
    }
}

impl Starts {
    /// Offers `apps`, and only them.
    pub fn new(apps: Vec<Offered>) -> Self {
        Self { source: None, apps: Mutex::new(apps), running: Mutex::new(Vec::new()) }
    }

    /// Offers the apps of this PC ([`of_this_pc`]), read again each time a
    /// device asks for them: one its owner set up since is seen without
    /// starting the host again.
    pub fn of_this_pc() -> Self {
        Self::reading(Box::new(found_on_this_pc))
    }

    /// Offers the apps `file` sets up, read again each time a device asks
    /// for them, with their covers in `assets`. What it offers while
    /// `file` cannot be read is what it offered before.
    pub fn of_file(file: PathBuf, assets: PathBuf) -> Self {
        Self::reading(Box::new(move || match read(&file, &assets) {
            Ok(apps) => (apps, format!("as {} sets them up", file.display())),
            Err(error) => (Vec::new(), format!("{} could not be read: {error}", file.display())),
        }))
    }

    fn reading(source: Box<Source>) -> Self {
        let (apps, said) = source();
        log::info!("{said}");
        Self { source: Some(source), ..Self::new(apps) }
    }

    /// The apps it offers, as the host lists them, without reading them
    /// again.
    pub fn listed(&self) -> Vec<App> {
        listed(&self.apps.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn runs(&self, app: u32) -> Option<Offered> {
        let apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner);
        apps.iter().find(|offered| offered.id == app).cloned()
    }

    /// Reads the apps again, when they may change.
    fn read_again(&self) {
        let Some(source) = &self.source else { return };
        let (fresh, said) = source();
        let mut apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner);
        if fresh.is_empty() {
            // A file caught half written, or one being replaced.
            if !apps.is_empty() {
                log::debug!("the apps are kept as they were: {said}");
            }
        } else if *apps != fresh {
            log::info!("the apps of this PC changed: {said}");
            *apps = fresh;
        }
    }
}

/// Runs `line` and waits for it, a while at most.
fn run_and_wait(line: &str, folder: Option<&Path>) -> Result<(), String> {
    let mut running = run::start(line, folder).map_err(|error| format!("{line}: {error}"))?;
    if !running.wait(PREPARATION_PATIENCE) {
        log::warn!("\"{line}\" still runs after {PREPARATION_PATIENCE:?}: the app goes on");
    }
    Ok(())
}

impl Starter for Starts {
    fn start(&self, app: u32) -> Result<(), String> {
        let Some(offered) = self.runs(app) else { return Ok(()) };
        let runs = &offered.runs;
        if runs.is_empty() {
            return Ok(());
        }
        log::info!("starting \"{}\" on this PC", offered.title);
        let folder = runs.folder.as_deref();
        for (done, preparation) in runs.preparations.iter().enumerate() {
            let Some(line) = &preparation.run else { continue };
            if let Err(error) = run_and_wait(line, folder) {
                // What was prepared is put back, as when the app closes.
                for earlier in runs.preparations[..done].iter().rev() {
                    if let Some(undo) = &earlier.undo {
                        let _ = run_and_wait(undo, folder);
                    }
                }
                return Err(error);
            }
        }
        for line in &runs.detached {
            if let Err(error) = run::start(line, folder) {
                log::warn!("\"{line}\" of \"{}\" could not be started: {error}", offered.title);
            }
        }
        let command = match &runs.command {
            Some(line) => {
                Some(run::start(line, folder).map_err(|error| format!("{line}: {error}"))?)
            }
            None => None,
        };
        // Closed as it was started, whatever `apps.json` says by then.
        self.running.lock().unwrap_or_else(PoisonError::into_inner).push((offered, command));
        Ok(())
    }

    fn stop(&self, app: u32) {
        let ended: Vec<(Offered, Option<Running>)> = {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            let (theirs, others) = running.drain(..).partition(|(offered, _)| offered.id == app);
            *running = others;
            theirs
        };
        for (offered, mut command) in ended {
            if let Some(command) = &mut command {
                command.end();
            }
            log::info!("\"{}\" closed on this PC", offered.title);
            for preparation in offered.runs.preparations.iter().rev() {
                if let Some(undo) = &preparation.undo
                    && let Err(error) = run_and_wait(undo, offered.runs.folder.as_deref())
                {
                    log::warn!("\"{}\" could not be put back: {error}", offered.title);
                }
            }
        }
    }

    fn apps(&self) -> Option<Vec<App>> {
        self.read_again();
        Some(self.listed())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "leto-apps-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("config")).unwrap();
        fs::create_dir_all(folder.join("assets")).unwrap();
        folder
    }

    #[test]
    fn the_apps_of_a_fresh_apollo_are_read_with_its_covers() {
        let apollo = folder("fresh");
        let mine = b"\x89PNG mine".to_vec();
        fs::write(apollo.join("assets/desktop.png"), &mine).unwrap();
        // Apollo's own `apps.json` on Windows, as it is installed.
        fs::write(
            apollo.join("config/apps.json"),
            r#"{
  "env": {},
  "apps": [
    { "name": "Desktop", "image-path": "desktop.png", "allow-client-commands": false },
    {
      "name": "Steam Big Picture",
      "prep-cmd": [ { "do": "", "undo": "steam://close/bigpicture", "elevated": false } ],
      "detached": [ "steam://open/bigpicture" ],
      "image-path": "steam.png"
    }
  ]
}"#,
        )
        .unwrap();
        let apps =
            read(&apollo.join("config/apps.json"), &assets_beside(&apollo.join("config"))).unwrap();
        assert_eq!(
            apps,
            usual()
                .into_iter()
                .map(|mut app| {
                    if app.id == DESKTOP {
                        app.cover = mine.clone();
                    }
                    app
                })
                .collect::<Vec<_>>()
        );
        let _ = fs::remove_dir_all(&apollo);
    }

    #[test]
    fn an_app_of_its_owner_is_read_with_its_variables_and_cover() {
        let apollo = folder("own");
        let cover = apollo.join("game.png");
        fs::write(&cover, b"\x89PNG game").unwrap();
        fs::write(
            apollo.join("config/apps.json"),
            format!(
                r#"{{ "env": {{ "GAMES": "D:\\Games" }}, "apps": [
                  {{ "name": "Tom & Jerry", "cmd": "$(GAMES)\\tj.exe -x", "working-dir": "$(GAMES)",
                     "prep-cmd": [ {{ "do": "a", "undo": "b" }}, {{ "do": "", "undo": "" }} ],
                     "image-path": {} }},
                  {{ "name": "Tom & Jerry" }},
                  {{ "name": "  " }},
                  {{ "name": "Notepad", "cmd": "notepad", "image-path": "missing.png" }}
                ] }}"#,
                serde_json::to_string(&cover.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        let apps = read(&apollo.join("config/apps.json"), &apollo.join("assets")).unwrap();
        assert_eq!(apps.len(), 3);
        assert_eq!(apps[0].title, "Tom & Jerry");
        assert_eq!(apps[0].cover, b"\x89PNG game");
        assert_eq!(apps[0].runs.command.as_deref(), Some("D:\\Games\\tj.exe -x"));
        assert_eq!(apps[0].runs.folder.as_deref(), Some(Path::new("D:\\Games")));
        assert_eq!(
            apps[0].runs.preparations,
            vec![Preparation { run: Some("a".into()), undo: Some("b".into()) }]
        );
        // The same name twice is two apps still.
        assert_ne!(apps[0].id, apps[1].id);
        assert_eq!(apps[1].cover, DESKTOP_COVER);
        assert_eq!(apps[2].cover, BOX_COVER);
        assert!(apps.iter().all(|app| app.id != DESKTOP && app.id <= 0x7fff_ffff));
        let _ = fs::remove_dir_all(&apollo);
    }

    #[test]
    fn a_file_that_is_not_apps_is_refused() {
        let apollo = folder("broken");
        fs::write(apollo.join("config/apps.json"), "{ not json").unwrap();
        assert!(read(&apollo.join("config/apps.json"), &apollo.join("assets")).is_err());
        let _ = fs::remove_dir_all(&apollo);
    }

    #[test]
    fn variables_are_expanded_as_sunshine_does() {
        let variables = HashMap::from([("A".to_owned(), "x".to_owned())]);
        assert_eq!(expanded("$(A)/$$/$(NOPE_LETO)/$", &variables), "x/$//$");
    }

    #[cfg(unix)]
    #[test]
    fn an_app_is_started_and_put_back_when_it_closes() {
        let place = folder("run");
        let app = Offered {
            id: 7,
            title: "Game".into(),
            cover: Vec::new(),
            runs: Runs {
                preparations: vec![Preparation {
                    run: Some("echo prepared >> said".into()),
                    undo: Some("echo undone >> said".into()),
                }],
                detached: vec!["echo detached >> detached".into()],
                command: Some("echo started >> started; sleep 30; echo late >> started".into()),
                folder: Some(place.clone()),
            },
        };
        let starts = Starts::new(vec![app]);
        starts.start(7).unwrap();
        // The desktop, or an app nobody knows, runs nothing.
        starts.start(8).unwrap();
        let read = |name: &str| fs::read_to_string(place.join(name)).unwrap_or_default();
        assert_eq!(read("said"), "prepared\n");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (read("started").is_empty() || read("detached").is_empty())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(read("started"), "started\n");
        assert_eq!(read("detached"), "detached\n");
        starts.stop(7);
        assert_eq!(read("said"), "prepared\nundone\n");
        assert_eq!(read("started"), "started\n");
        let _ = fs::remove_dir_all(&place);
    }

    #[test]
    fn the_apps_of_a_file_are_read_again_when_asked() {
        let apollo = folder("again");
        let file = apollo.join("config/apps.json");
        fs::write(&file, r#"{ "apps": [ { "name": "Desktop" } ] }"#).unwrap();
        let starts = Starts::of_file(file.clone(), apollo.join("assets"));
        let titles = |apps: Vec<App>| apps.into_iter().map(|app| app.title).collect::<Vec<_>>();
        assert_eq!(titles(starts.listed()), ["Desktop"]);

        fs::write(&file, r#"{ "apps": [ { "name": "Desktop" }, { "name": "Notepad" } ] }"#)
            .unwrap();
        // Listed without asking: as it was read.
        assert_eq!(titles(starts.listed()), ["Desktop"]);
        assert_eq!(titles(Starter::apps(&starts).unwrap()), ["Desktop", "Notepad"]);
        // Unreadable for a moment: kept as it was.
        fs::write(&file, "{ not json").unwrap();
        assert_eq!(titles(Starter::apps(&starts).unwrap()), ["Desktop", "Notepad"]);
        fs::remove_dir_all(&apollo).unwrap();
    }

    #[test]
    fn apps_given_once_are_not_read_again() {
        let starts = Starts::new(usual());
        let ids = |apps: Vec<App>| apps.into_iter().map(|app| app.id).collect::<Vec<_>>();
        assert_eq!(ids(Starter::apps(&starts).unwrap()), ids(listed(&usual())));
    }

    /// An app changed in `apps.json` while it runs is closed as it was
    /// started: what its preparation changed is put back.
    #[cfg(unix)]
    #[test]
    fn an_app_changed_while_it_runs_closes_as_it_started() {
        let apollo = folder("changed");
        let file = apollo.join("config/apps.json");
        let place = apollo.display();
        fs::write(
            &file,
            format!(
                r#"{{ "apps": [ {{ "name": "Game", "working-dir": "{place}",
                    "prep-cmd": [ {{ "do": "echo prepared >> said", "undo": "echo undone >> said" }} ] }} ] }}"#
            ),
        )
        .unwrap();
        let starts = Starts::of_file(file.clone(), apollo.join("assets"));
        let game = id_of("Game");
        starts.start(game).unwrap();
        fs::write(&file, r#"{ "apps": [ { "name": "Game" } ] }"#).unwrap();
        assert_eq!(Starter::apps(&starts).unwrap().len(), 1);
        starts.stop(game);
        assert_eq!(fs::read_to_string(apollo.join("said")).unwrap(), "prepared\nundone\n");
        fs::remove_dir_all(&apollo).unwrap();
    }
}
