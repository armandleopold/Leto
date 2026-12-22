//! An installed Leto kept up to date by the host of its service, which may
//! replace it without asking anyone (`leto_update::installed`), and does so
//! while nobody uses it: no device streams this PC, and the app, which says
//! so through the [`link`](crate::link), is not in use.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use leto_update::{AGAIN, Copy, EVERY, Source, installed};

/// The file that says the person wants no update by itself, beside what
/// the host keeps: the app that says it may not run.
const OFF: &str = "no-updates";

/// How often the host looks whether it may install.
const LOOK: Duration = Duration::from_secs(5);

/// How long no device may have streamed: one that lost its network comes
/// back.
const QUIET: Duration = Duration::from_secs(2 * 60);

/// How long the word of the app counts. It says it every few seconds.
const FRESH: Duration = Duration::from_secs(30);

/// What the app said last, and when.
#[derive(Debug, Default)]
pub struct Word(Mutex<Said>);

#[derive(Debug, Default)]
struct Said {
    on: Option<bool>,
    busy: bool,
    at: Option<Instant>,
    now: bool,
}

impl Word {
    /// The app says that updates install themselves when `on`, that it is
    /// in use when `busy`, and that the person asks for one at once with
    /// `now`.
    pub fn say(&self, on: bool, busy: bool, now: bool) {
        let mut said = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        said.on = Some(on);
        said.busy = busy;
        said.at = Some(Instant::now());
        said.now |= now;
    }

    fn on(&self) -> Option<bool> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).on
    }

    /// Whether the person asked for an update since this was last asked.
    fn asked(&self) -> bool {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner).now)
    }

    /// Whether the app runs, and whether it is in use, at `now`.
    fn app(&self, now: Instant) -> (bool, bool) {
        let said = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = said.at.is_some_and(|at| now.saturating_duration_since(at) < FRESH);
        (runs, runs && said.busy)
    }
}

/// Keeps the Leto that runs up to date, for as long as this program runs,
/// when it was installed. `word` is what the app says, `streaming` whether
/// a device streams this PC, and `kept` where the host keeps what it knows.
pub fn keep(word: &Word, streaming: impl Fn() -> bool, kept: &Path) {
    let Copy::Installed { folder } = Copy::here() else { return };
    installed::clean(&folder);
    let off = kept.join(OFF);
    let source = Source::default();
    let mut next = Instant::now();
    let mut found = None;
    let mut streamed = Instant::now();
    loop {
        thread::sleep(LOOK);
        let now = Instant::now();
        if streaming() {
            streamed = now;
        }
        let on = wanted(word.on(), &off);
        let asked = word.asked();
        if asked || (on && now >= next) {
            match source.latest() {
                Ok(release) => {
                    next = now + EVERY;
                    found = Copy::Installed { folder: folder.clone() }
                        .wants(&release)
                        .then_some(release);
                }
                Err(error) => {
                    next = now + AGAIN;
                    log::info!("the latest release of Leto is not known: {error}");
                }
            }
        }
        let Some(release) = &found else { continue };
        let (runs, busy) = word.app(now);
        let quiet = now.saturating_duration_since(streamed) >= QUIET && !busy;
        let by_itself = on && quiet && !installed::tried(&folder, release.version);
        if !(asked || by_itself) {
            continue;
        }
        // The installer ends this program: what follows is for when it did
        // not.
        if let Err(error) = installed::install(&source, release, &folder, runs) {
            log::warn!("Leto {} is not installed: {error}", release.version);
        }
        found = None;
    }
}

/// Whether updates install themselves: as the app `said`, which is kept in
/// `off`, or as it said when it last ran.
fn wanted(said: Option<bool>, off: &PathBuf) -> bool {
    let kept = !off.exists();
    let Some(said) = said else { return kept };
    if said != kept {
        let written = if said { fs::remove_file(off) } else { fs::write(off, "") };
        if let Err(error) = written {
            log::warn!("whether Leto updates itself is not kept: {error}");
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_of_the_app_counts_while_it_says_it() {
        let word = Word::default();
        let now = Instant::now();
        assert_eq!(word.app(now), (false, false));
        assert!(!word.asked());
        word.say(true, true, true);
        word.say(true, true, false);
        let now = Instant::now();
        assert_eq!(word.app(now), (true, true));
        assert_eq!(word.app(now + FRESH), (false, false), "it ended, in use or not");
        assert!(word.asked(), "what was asked is not lost to what it says next");
        assert!(!word.asked(), "and is done once");
    }

    #[test]
    fn what_the_person_chose_is_kept_when_the_app_is_gone() {
        let off = std::env::temp_dir().join(format!("leto-no-updates-{}", std::process::id()));
        let _ = fs::remove_file(&off);
        assert!(wanted(None, &off), "on, until someone says otherwise");
        assert!(!wanted(Some(false), &off));
        assert!(!wanted(None, &off));
        assert!(wanted(Some(true), &off));
        assert!(wanted(None, &off));
    }
}
