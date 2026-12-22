//! The list of apps Leto keeps for itself, in the folder of its host.
//!
//! `apps.json` holds the apps in their order, and `app-<id>.png` beside it
//! the cover of each that has one of its own: the others show the cover
//! their name and what they run call for. The files are Leto's: nothing
//! else writes them, and an Apollo taken off the PC takes none of them.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{Offered, Runs, is_picture, usual_cover};

const LIST: &str = "apps.json";

/// Where a list that could not be understood is put aside.
const UNREAD: &str = "apps.json.unread";

#[derive(Default, Serialize, Deserialize)]
struct List {
    #[serde(default)]
    apps: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    id: u32,
    title: String,
    #[serde(flatten)]
    runs: Runs,
}

fn cover_file(folder: &Path, id: u32) -> PathBuf {
    folder.join(format!("app-{id}.png"))
}

/// The id in the name of a cover's file.
fn cover_id(name: &str) -> Option<u32> {
    name.strip_prefix("app-")?.strip_suffix(".png")?.parse().ok()
}

/// The apps kept in `folder`, or `None` when none were yet. A list that is
/// not one of Leto's is put aside, and is none.
///
/// # Errors
///
/// When the list is there and cannot be read.
pub fn load(folder: &Path) -> io::Result<Option<Vec<Offered>>> {
    let text = match fs::read(folder.join(LIST)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let list: List = match serde_json::from_slice(&text) {
        Ok(list) => list,
        Err(error) => {
            log::warn!("the list of apps is not one of Leto's, and is put aside: {error}");
            fs::rename(folder.join(LIST), folder.join(UNREAD))?;
            return Ok(None);
        }
    };
    let mut seen = HashSet::new();
    let apps = list
        .apps
        .into_iter()
        .filter(|entry| seen.insert(entry.id))
        .map(|Entry { id, title, runs }| {
            let cover = fs::read(cover_file(folder, id))
                .ok()
                .filter(|bytes| is_picture(bytes))
                .unwrap_or_else(|| usual_cover(&title, &runs).to_vec());
            Offered { id, title, cover, runs }
        })
        .collect();
    Ok(Some(apps))
}

/// Keeps `apps` in `folder`, in the place of those kept there.
///
/// # Errors
///
/// When a file cannot be written: the list is then as it was.
pub fn save(folder: &Path, apps: &[Offered]) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let mut own = HashSet::new();
    for app in apps {
        if app.cover == usual_cover(&app.title, &app.runs) {
            continue;
        }
        own.insert(app.id);
        let file = cover_file(folder, app.id);
        if fs::read(&file).is_ok_and(|there| there == app.cover) {
            continue;
        }
        whole(&file, &app.cover)?;
    }
    let list = List {
        apps: apps
            .iter()
            .map(|app| Entry { id: app.id, title: app.title.clone(), runs: app.runs.clone() })
            .collect(),
    };
    let text = serde_json::to_vec_pretty(&list).map_err(io::Error::other)?;
    whole(&folder.join(LIST), &text)?;
    // The covers nothing shows any more.
    for entry in fs::read_dir(folder)?.flatten() {
        let id = entry.file_name().to_str().and_then(cover_id);
        if id.is_some_and(|id| !own.contains(&id))
            && let Err(error) = fs::remove_file(entry.path())
        {
            log::debug!("the cover of an app that is gone stays: {error}");
        }
    }
    Ok(())
}

/// Copies the apps kept in `from` to `to`, for another host to offer them.
/// Without any in `from`, what is in `to` stays.
///
/// # Errors
///
/// When a file cannot be read or written.
pub fn copy(from: &Path, to: &Path) -> io::Result<()> {
    match load(from)? {
        Some(apps) => save(to, &apps),
        None => Ok(()),
    }
}

/// Writes a file whole or not at all.
fn whole(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut draft = file.as_os_str().to_owned();
    draft.push(".new");
    fs::write(&draft, bytes)?;
    fs::rename(&draft, file)
}
