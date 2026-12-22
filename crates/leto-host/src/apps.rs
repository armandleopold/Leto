//! The apps a PC shared by Leto itself offers, with their covers, and what
//! starting one runs on the PC.
//!
//! The list is Leto's own, kept in the folder of its host (`kept`), and its
//! owner changes it in the app: [`Starts::put`] and [`Starts::remove`]. The
//! first time, it is the one of the Apollo or the Sunshine installed on the
//! PC, with the same covers, read from its `apps.json` and its `assets`
//! folder and never written there: Apollo can then go, and nothing is lost.
//! What is set up in Apollo after that is taken when its owner asks
//! ([`Starts::take_from_apollo`]). Without an Apollo, Leto offers what a
//! fresh one offers: the desktop, and Steam in Big Picture.
//!
//! Starting an app runs what its owner set up, the way Sunshine runs it:
//! the `run` of each preparation, waited for, then what is `detached`, left
//! to run, then `command`, ended with the app. Closing it ends `command`
//! and runs the `undo` of each preparation, the last one first. Everything
//! runs as the person signed in to the PC ([`leto_system::run`]). An app
//! that is changed while it runs is closed as it started.
//!
//! What Apollo has and this leaves out for now: its "Virtual Display" app
//! and an app's own `virtual-display` (a screen made for the device), the
//! end of the stream when `cmd` ends by itself, commands run as an
//! administrator (`elevated`), and the commands of every app
//! (`global_prep_cmd`). See `docs/roadmap.md`.

mod kept;

use std::{
    collections::HashMap,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use leto_system::run::{self, Running};
use serde::{Deserialize, Serialize};

use crate::server::{App, Starter};

/// The id of the desktop, as it always was on a PC shared by Leto.
pub const DESKTOP: u32 = 1;

/// The covers Apollo ships, for an app whose own cannot be read, and for
/// the apps offered without one. From Apollo (GPL-3.0), as Leto.
const DESKTOP_COVER: &[u8] = include_bytes!("../assets/covers/desktop.png");
const STEAM_COVER: &[u8] = include_bytes!("../assets/covers/steam.png");
const BOX_COVER: &[u8] = include_bytes!("../assets/covers/box.png");

/// The longest name of an app, in letters.
pub const LONGEST_TITLE: usize = 80;

/// The largest cover an app is given, in bytes.
pub const LARGEST_COVER: usize = 4 * 1024 * 1024;

/// The most apps a list holds.
const MOST: usize = 1000;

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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runs {
    /// What is run first, waited for, and what puts it back once the app
    /// closes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preparations: Vec<Preparation>,
    /// What is started and left to run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detached: Vec<String>,
    /// What is started and ended with the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Where they run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preparation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
}

impl Runs {
    fn is_empty(&self) -> bool {
        self.preparations.is_empty() && self.detached.is_empty() && self.command.is_none()
    }

    /// The same without what is blank, and with nothing around the rest.
    fn tidied(self) -> Self {
        let tidy = |line: String| {
            let line = line.trim();
            (!line.is_empty()).then(|| line.to_owned())
        };
        Self {
            preparations: self
                .preparations
                .into_iter()
                .map(|Preparation { run, undo }| Preparation {
                    run: run.and_then(tidy),
                    undo: undo.and_then(tidy),
                })
                .filter(|preparation| preparation.run.is_some() || preparation.undo.is_some())
                .collect(),
            detached: self.detached.into_iter().filter_map(tidy).collect(),
            command: self.command.and_then(tidy),
            folder: self.folder.filter(|folder| !folder.as_os_str().is_empty()),
        }
    }

    /// Every line they run.
    fn lines(&self) -> impl Iterator<Item = &String> {
        self.preparations
            .iter()
            .flat_map(|preparation| preparation.run.iter().chain(&preparation.undo))
            .chain(&self.detached)
            .chain(&self.command)
    }
}

/// An app as the app of Leto lists it, without its cover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sheet {
    pub id: u32,
    pub title: String,
    pub runs: Runs,
    /// Tells a cover from the one the app had before.
    pub cover: u32,
    /// It has a cover of its own, and not one of those Leto brings.
    pub own_cover: bool,
}

/// What the owner of the PC makes of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// The app to change, or `None` for one more.
    pub id: Option<u32>,
    pub title: String,
    pub runs: Runs,
    pub cover: Cover,
}

/// The cover an app is given.
#[derive(Clone, PartialEq, Eq)]
pub enum Cover {
    /// The one it has.
    Kept,
    /// The one Leto brings for such an app.
    Usual,
    /// This PNG file.
    Own(Vec<u8>),
}

impl fmt::Debug for Cover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kept => f.write_str("Kept"),
            Self::Usual => f.write_str("Usual"),
            Self::Own(bytes) => write!(f, "Own({} bytes)", bytes.len()),
        }
    }
}

/// The apps of the Apollo or the Sunshine installed on this PC, and the
/// file that sets them up. `None` without one.
///
/// # Errors
///
/// When there is one and its apps cannot be read: why, in words for the
/// person.
fn of_apollo() -> Result<Option<(Vec<Offered>, PathBuf)>, String> {
    let mut unread = None;
    for folder in crate::apollo::usual_folders() {
        let file = crate::apollo::apps_file(&folder);
        match read(&file, &assets_beside(&folder)) {
            Ok(apps) if !apps.is_empty() => return Ok(Some((apps, file))),
            Ok(_) => log::info!("{} offers no app", file.display()),
            Err(Unread::File(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                unread = Some(format!("the apps of {} could not be read: {error}", file.display()));
            }
        }
    }
    unread.map_or(Ok(None), Err)
}

/// Whether an Apollo or a Sunshine sets up apps on this PC.
fn beside_apollo() -> bool {
    crate::apollo::usual_folders().iter().any(|folder| crate::apollo::apps_file(folder).is_file())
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
        let desktop = title == "Desktop" && runs.is_empty();
        let id = if desktop && apps.iter().all(|app| app.id != DESKTOP) {
            DESKTOP
        } else {
            free_id(&title, &apps)
        };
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
    own.filter(|bytes| is_picture(bytes)).unwrap_or_else(|| usual_cover(title, runs).to_vec())
}

/// Whether `bytes` are a PNG file, the only pictures devices are sent.
fn is_picture(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG")
}

/// The cover of an app that has none of its own.
fn usual_cover(title: &str, runs: &Runs) -> &'static [u8] {
    let everything = format!("{title} {runs:?}").to_ascii_lowercase();
    if everything.contains("steam") {
        STEAM_COVER
    } else if runs.is_empty() {
        DESKTOP_COVER
    } else {
        BOX_COVER
    }
}

/// An id for the app called `title`, the same every time and for every
/// device, never the desktop's: FNV-1a, kept positive as clients read it.
fn id_of(title: &str) -> u32 {
    (digest(title.as_bytes()) & 0x7fff_ffff).max(2)
}

/// The same, for an app that joins `apps`: the next one free.
fn free_id(title: &str, apps: &[Offered]) -> u32 {
    let mut id = id_of(title);
    while apps.iter().any(|app| app.id == id) {
        id = ((id + 1) & 0x7fff_ffff).max(2);
    }
    id
}

/// FNV-1a.
fn digest(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193))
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

/// The apps, and what tells their covers apart, worked out once.
struct Listed {
    apps: Vec<Offered>,
    covers: Vec<u32>,
}

impl Listed {
    fn new(apps: Vec<Offered>) -> Self {
        let covers = apps.iter().map(|app| digest(&app.cover)).collect();
        Self { apps, covers }
    }
}

/// Starts the apps of [`Offered`] on this PC, and closes them, and changes
/// their list as the owner of the PC asks.
pub struct Starts {
    /// The folder the list is kept in; nowhere for one that ends with this.
    folder: Option<PathBuf>,
    listed: Mutex<Listed>,
    /// An Apollo sets up apps on this PC too, as last seen.
    beside_apollo: AtomicBool,
    /// The apps that run, as they were when they started, and the `cmd`
    /// of each, ended when it closes.
    running: Mutex<Vec<(Offered, Option<Running>)>>,
}

impl fmt::Debug for Starts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Starts")
            .field("folder", &self.folder)
            .field("apps", &self.lock().apps.len())
            .finish_non_exhaustive()
    }
}

impl Starts {
    /// Offers `apps`, kept nowhere: what the tests offer.
    pub fn new(apps: Vec<Offered>) -> Self {
        Self {
            folder: None,
            listed: Mutex::new(Listed::new(apps)),
            beside_apollo: AtomicBool::new(false),
            running: Mutex::new(Vec::new()),
        }
    }

    /// Offers the apps kept in `folder`. The first time, those of the
    /// Apollo of this PC, kept from then on, or else the usual ones.
    ///
    /// # Errors
    ///
    /// When the list is there and cannot be read: another in its place
    /// would lose what its owner set up.
    pub fn kept_in(folder: &Path) -> io::Result<Self> {
        Self::first_from(folder, of_apollo)
    }

    fn first_from(
        folder: &Path,
        apollo: impl FnOnce() -> Result<Option<(Vec<Offered>, PathBuf)>, String>,
    ) -> io::Result<Self> {
        let kept = kept::load(folder)?.filter(|apps| !apps.is_empty());
        let apps = if let Some(apps) = kept {
            log::info!("{} apps offered, from Leto's own list", apps.len());
            apps
        } else {
            match apollo() {
                Ok(Some((apps, file))) => {
                    match kept::save(folder, &apps) {
                        Ok(()) => log::info!(
                            "{} apps taken from {}: they are Leto's own from now on",
                            apps.len(),
                            file.display()
                        ),
                        Err(error) => log::warn!(
                            "the apps of {} are offered, and could not be kept: {error}",
                            file.display()
                        ),
                    }
                    apps
                }
                // Not kept yet: an Apollo that can be read the next time
                // still gives its apps.
                Ok(None) => {
                    log::info!("the desktop and Steam offered");
                    usual()
                }
                Err(why) => {
                    log::warn!("the desktop and Steam offered: {why}");
                    usual()
                }
            }
        };
        Ok(Self {
            folder: Some(folder.to_owned()),
            beside_apollo: AtomicBool::new(beside_apollo()),
            ..Self::new(apps)
        })
    }

    fn lock(&self) -> MutexGuard<'_, Listed> {
        self.listed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The apps it offers, as the host lists them.
    pub fn listed(&self) -> Vec<App> {
        listed(&self.lock().apps)
    }

    /// The apps it offers, for their owner.
    pub fn sheets(&self) -> Vec<Sheet> {
        let listed = self.lock();
        let covers = listed.covers.iter();
        listed
            .apps
            .iter()
            .zip(covers)
            .map(|(app, cover)| Sheet {
                id: app.id,
                title: app.title.clone(),
                runs: app.runs.clone(),
                cover: *cover,
                own_cover: app.cover != usual_cover(&app.title, &app.runs),
            })
            .collect()
    }

    /// The cover of `app`, as a PNG file.
    pub fn cover(&self, app: u32) -> Option<Vec<u8>> {
        self.runs(app).map(|offered| offered.cover)
    }

    /// Whether an Apollo sets up apps on this PC too, which
    /// [`Starts::take_from_apollo`] takes.
    pub fn beside_apollo(&self) -> bool {
        self.beside_apollo.load(Ordering::Relaxed)
    }

    /// Changes an app, or adds one, and keeps it. Returns its id. A device
    /// sees it the next time it lists the apps.
    ///
    /// # Errors
    ///
    /// When the app cannot be as asked, or cannot be kept: why, in words
    /// for the person.
    pub fn put(&self, edit: Edit) -> Result<u32, String> {
        let Edit { id, title, runs, cover } = edit;
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Err("The app needs a name.".to_owned());
        }
        if title.chars().count() > LONGEST_TITLE {
            return Err(format!("The name is longer than {LONGEST_TITLE} letters."));
        }
        let runs = runs.tidied();
        let odd = |text: &str| text.chars().any(char::is_control);
        if odd(&title) || runs.lines().any(|line| odd(line)) {
            return Err("The name and each command fit on one line.".to_owned());
        }
        if let Cover::Own(bytes) = &cover {
            if !is_picture(bytes) {
                return Err("The cover is not a PNG picture.".to_owned());
            }
            if bytes.len() > LARGEST_COVER {
                return Err("The cover is too large.".to_owned());
            }
        }
        let mut listed = self.lock();
        let mut apps = listed.apps.clone();
        let at = match id {
            Some(id) => Some(
                apps.iter()
                    .position(|app| app.id == id)
                    .ok_or("This app is no longer in the list.")?,
            ),
            None if apps.len() >= MOST => return Err("The list is full.".to_owned()),
            None => None,
        };
        let before = at.map(|at| &apps[at]);
        let cover = match (cover, before) {
            (Cover::Own(bytes), _) => bytes,
            // One Leto brings follows what the app becomes.
            (Cover::Kept, Some(before))
                if before.cover != usual_cover(&before.title, &before.runs) =>
            {
                before.cover.clone()
            }
            (Cover::Kept | Cover::Usual, _) => usual_cover(&title, &runs).to_vec(),
        };
        let id = id.unwrap_or_else(|| free_id(&title, &apps));
        let app = Offered { id, title, cover, runs };
        match at {
            Some(at) => apps[at] = app,
            None => apps.push(app),
        }
        self.keep(&mut listed, apps)?;
        Ok(id)
    }

    /// Takes an app off the list. One that runs goes on until it closes.
    ///
    /// # Errors
    ///
    /// When it is the last one, or the list cannot be kept: why, in words
    /// for the person.
    pub fn remove(&self, app: u32) -> Result<(), String> {
        let mut listed = self.lock();
        let left: Vec<Offered> =
            listed.apps.iter().filter(|offered| offered.id != app).cloned().collect();
        if left.is_empty() {
            return Err("A device needs an app to start: this is the last one.".to_owned());
        }
        if left.len() == listed.apps.len() {
            return Ok(());
        }
        self.keep(&mut listed, left)
    }

    /// Adds the apps of the Apollo of this PC that are not in the list yet.
    /// Returns how many there were. Those of the list stay as they are.
    ///
    /// # Errors
    ///
    /// When there is no Apollo, or its apps cannot be read, or the list
    /// cannot be kept: why, in words for the person.
    pub fn take_from_apollo(&self) -> Result<usize, String> {
        let found = of_apollo();
        self.beside_apollo.store(!matches!(found, Ok(None)), Ordering::Relaxed);
        match found {
            Ok(Some((apps, _))) => self.take(apps),
            Ok(None) => Err("No Apollo sets up apps on this PC.".to_owned()),
            Err(why) => Err(format!("{}.", capital(&why))),
        }
    }

    fn take(&self, theirs: Vec<Offered>) -> Result<usize, String> {
        let mut listed = self.lock();
        let mut apps = listed.apps.clone();
        let before = apps.len();
        for app in theirs {
            if apps.len() < MOST && apps.iter().all(|known| known.id != app.id) {
                apps.push(app);
            }
        }
        let more = apps.len() - before;
        // Kept even with none more: the list is Leto's own from then on.
        self.keep(&mut listed, apps)?;
        Ok(more)
    }

    /// Makes `apps` the list, once it is kept.
    fn keep(&self, listed: &mut Listed, apps: Vec<Offered>) -> Result<(), String> {
        if let Some(folder) = &self.folder {
            kept::save(folder, &apps).map_err(|error| {
                log::warn!("the list of apps could not be kept: {error}");
                format!("The list could not be kept: {error}.")
            })?;
        }
        log::info!("the list of apps changed: {} offered", apps.len());
        *listed = Listed::new(apps);
        Ok(())
    }

    fn runs(&self, app: u32) -> Option<Offered> {
        self.lock().apps.iter().find(|offered| offered.id == app).cloned()
    }
}

/// Copies the apps kept in `from` to `to`: see [`crate::server::copy_kept`].
///
/// # Errors
///
/// When a file cannot be read or written.
pub fn copy_kept(from: &Path, to: &Path) -> io::Result<()> {
    kept::copy(from, to)
}

/// `text` with a capital at its start.
fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect::<String>())
}

/// What a file the person chose on this PC runs as an app: its name, and
/// what starts it. A shortcut to an address, as Steam puts on the desktop
/// for each game, gives the address.
pub fn of_file(file: &Path) -> (String, Runs) {
    let title = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let is = |end: &str| file.extension().is_some_and(|own| own.eq_ignore_ascii_case(end));
    if is("url")
        && let Ok(text) = fs::read(file)
        && let Some(address) = String::from_utf8_lossy(&text)
            .lines()
            .find_map(|line| line.trim().strip_prefix("URL=").map(str::to_owned))
    {
        return (title, Runs { command: Some(address), ..Runs::default() });
    }
    let command = Some(format!("\"{}\"", file.display()));
    // A game looks for its files where it is; a shortcut says where itself.
    let folder = if is("lnk") { None } else { file.parent().map(Path::to_owned) };
    (title, Runs { command, folder, ..Runs::default() })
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
        // Closed as it was started, whatever the list says by then.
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

    fn edit(title: &str, command: &str) -> Edit {
        Edit {
            id: None,
            title: title.to_owned(),
            runs: Runs { command: Some(command.to_owned()), ..Runs::default() },
            cover: Cover::Usual,
        }
    }

    fn titles(starts: &Starts) -> Vec<String> {
        Starter::apps(starts).unwrap().into_iter().map(|app| app.title).collect()
    }

    /// Armand, 2026-12-22: Leto takes over the list of Apollo, for Apollo
    /// to go without anything lost.
    #[test]
    fn the_apps_of_apollo_are_kept_once_it_is_gone() {
        let apollo = folder("taken");
        let host = folder("taken-host").join("host");
        fs::write(apollo.join("assets/gta.png"), b"\x89PNG gta").unwrap();
        fs::write(
            apollo.join("config/apps.json"),
            r#"{ "env": { "GAMES": "D:\\Games" }, "apps": [
              { "name": "Desktop", "image-path": "desktop.png" },
              { "name": "GTA VI", "cmd": "$(GAMES)\\gta.exe", "working-dir": "$(GAMES)",
                "prep-cmd": [ { "do": "a", "undo": "b" } ], "detached": [ "c" ],
                "image-path": "gta.png" } ] }"#,
        )
        .unwrap();
        let theirs = || {
            let file = apollo.join("config/apps.json");
            Ok(Some((read(&file, &apollo.join("assets")).unwrap(), file)))
        };
        let first = Starts::first_from(&host, theirs).unwrap();
        let (sheets, cover) = (first.sheets(), first.cover(id_of("GTA VI")).unwrap());
        assert_eq!(cover, b"\x89PNG gta");
        assert_eq!(sheets[0].id, DESKTOP);
        assert_eq!(sheets[1].runs.command.as_deref(), Some("D:\\Games\\gta.exe"));
        fs::remove_dir_all(&apollo).unwrap();

        let again =
            Starts::first_from(&host, || panic!("Apollo is not asked a second time")).unwrap();
        assert_eq!(again.sheets(), sheets);
        assert_eq!(again.cover(sheets[1].id).unwrap(), cover);

        // Another host takes the list up, as Leto's service does.
        let service = host.with_file_name("service");
        copy_kept(&host, &service).unwrap();
        assert_eq!(kept::load(&service).unwrap(), kept::load(&host).unwrap());
        let _ = fs::remove_dir_all(host.parent().unwrap());
    }

    #[test]
    fn an_apollo_that_cannot_be_read_is_asked_again_the_next_time() {
        let host = folder("unread-apollo");
        let starts = Starts::first_from(&host, || Err("no".to_owned())).unwrap();
        assert_eq!(titles(&starts), ["Desktop", "Steam Big Picture"]);
        assert!(kept::load(&host).unwrap().is_none());
        let _ = fs::remove_dir_all(&host);
    }

    #[test]
    fn the_list_is_changed_and_kept() {
        let host = folder("changed-list");
        let none = || Ok(None);
        let starts = Starts::first_from(&host, none).unwrap();
        let id = starts.put(edit("  Doom ", " doom.exe ")).unwrap();
        assert_eq!(titles(&starts), ["Desktop", "Steam Big Picture", "Doom"]);
        assert_eq!(starts.cover(id).unwrap(), BOX_COVER);
        // The same name twice is two apps.
        let twin = starts.put(edit("Doom", "other.exe")).unwrap();
        assert_ne!(id, twin);

        let own = b"\x89PNG doom".to_vec();
        let before = starts.sheets()[2].clone();
        assert!(!before.own_cover);
        starts
            .put(Edit { id: Some(id), cover: Cover::Own(own.clone()), ..edit("Doom 2", "doom2") })
            .unwrap();
        let after = starts.sheets()[2].clone();
        assert!(after.own_cover && after.cover != before.cover);
        // Its cover stays when only its name changes, and it keeps its id.
        starts.put(Edit { id: Some(id), cover: Cover::Kept, ..edit("Doom II", "doom2") }).unwrap();
        starts.remove(twin).unwrap();

        let again = Starts::first_from(&host, none).unwrap();
        assert_eq!(again.sheets(), starts.sheets());
        assert_eq!(titles(&again), ["Desktop", "Steam Big Picture", "Doom II"]);
        assert_eq!(again.cover(id).unwrap(), own);
        assert_eq!(again.sheets()[2].runs.command.as_deref(), Some("doom2"));

        // The cover of an app that is gone goes with it.
        assert!(host.join(format!("app-{id}.png")).is_file());
        again.remove(id).unwrap();
        assert!(!host.join(format!("app-{id}.png")).exists());
        let _ = fs::remove_dir_all(&host);
    }

    #[test]
    fn what_cannot_be_an_app_is_refused_and_changes_nothing() {
        let starts = Starts::new(usual());
        assert!(starts.put(edit("  ", "x")).is_err());
        assert!(starts.put(edit("Two\nlines", "x")).is_err());
        assert!(starts.put(edit("Two", "x\ny")).is_err());
        assert!(starts.put(edit(&"x".repeat(LONGEST_TITLE + 1), "x")).is_err());
        let cover = Cover::Own(b"GIF89a".to_vec());
        assert!(starts.put(Edit { cover, ..edit("Game", "x") }).is_err());
        assert!(starts.put(Edit { id: Some(77), ..edit("Game", "x") }).is_err());
        assert_eq!(titles(&starts), ["Desktop", "Steam Big Picture"]);
        // A device always has something to start.
        starts.remove(id_of("Steam Big Picture")).unwrap();
        assert!(starts.remove(DESKTOP).is_err());
        assert_eq!(titles(&starts), ["Desktop"]);
    }

    #[test]
    fn the_apps_of_apollo_join_the_list_without_changing_it() {
        let starts = Starts::new(usual());
        starts.put(Edit { id: Some(DESKTOP), ..edit("Bureau", "") }).unwrap();
        let mut theirs = usual();
        theirs.push(Offered {
            id: 9,
            title: "GTA VI".into(),
            cover: BOX_COVER.to_vec(),
            runs: Runs::default(),
        });
        assert_eq!(starts.take(theirs.clone()).unwrap(), 1);
        assert_eq!(titles(&starts), ["Bureau", "Steam Big Picture", "GTA VI"]);
        assert_eq!(starts.take(theirs).unwrap(), 0);
    }

    #[test]
    fn a_list_that_is_none_of_letos_is_put_aside() {
        let host = folder("aside");
        fs::write(host.join("apps.json"), "{ not json").unwrap();
        let starts = Starts::first_from(&host, || Ok(None)).unwrap();
        assert_eq!(titles(&starts), ["Desktop", "Steam Big Picture"]);
        assert_eq!(fs::read_to_string(host.join("apps.json.unread")).unwrap(), "{ not json");
        let _ = fs::remove_dir_all(&host);
    }

    #[test]
    fn a_file_is_an_app_that_starts_it() {
        let place = folder("file");
        let game = place.join("My Game.exe");
        let (title, runs) = of_file(&game);
        assert_eq!(title, "My Game");
        assert_eq!(runs.command, Some(format!("\"{}\"", game.display())));
        assert_eq!(runs.folder.as_deref(), Some(place.as_path()));
        // The shortcut Steam puts on the desktop.
        let shortcut = place.join("Hades.url");
        fs::write(&shortcut, "[InternetShortcut]\r\nURL=steam://rungameid/1145360\r\n").unwrap();
        let (title, runs) = of_file(&shortcut);
        assert_eq!((title.as_str(), runs.folder), ("Hades", None));
        assert_eq!(runs.command.as_deref(), Some("steam://rungameid/1145360"));
        let _ = fs::remove_dir_all(&place);
    }

    /// An app changed while it runs is closed as it was started: what its
    /// preparation changed is put back.
    #[cfg(unix)]
    #[test]
    fn an_app_changed_while_it_runs_closes_as_it_started() {
        let place = folder("changed");
        let starts = Starts::new(usual());
        let runs = Runs {
            preparations: vec![Preparation {
                run: Some("echo prepared >> said".into()),
                undo: Some("echo undone >> said".into()),
            }],
            folder: Some(place.clone()),
            ..Runs::default()
        };
        let game = starts.put(Edit { runs, ..edit("Game", "") }).unwrap();
        starts.start(game).unwrap();
        starts.put(Edit { id: Some(game), ..edit("Game", "") }).unwrap();
        starts.stop(game);
        assert_eq!(fs::read_to_string(place.join("said")).unwrap(), "prepared\nundone\n");
        fs::remove_dir_all(&place).unwrap();
    }
}
