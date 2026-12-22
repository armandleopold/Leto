//! Leto kept up to date: what the app knows of the latest release, and what
//! it does about it, on a thread of its own. See `leto_update`.
//!
//! - A Leto unpacked from an archive replaces its own files, once no stream
//!   runs, and says that the new version waits for its next start.
//! - An installed one is replaced by the host of its service, when nobody
//!   uses it: the app tells that host whether it is in use. Without the
//!   service, Windows has to ask the person, so it waits for them to.
//! - Any other is only told about.

use std::{
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use leto_update::{AGAIN, Copy, EVERY, Release, Source};

/// What the Leto started in the place of this one is started with.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub const REPLACES: &str = "--replaces";

/// How often the thread looks at what changed.
const LOOK: Duration = Duration::from_secs(5);

/// How long after the person last touched it the app is no longer in use.
#[cfg_attr(target_os = "android", allow(dead_code))]
const IN_USE: Duration = Duration::from_secs(5 * 60);

/// What the person is told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Seen {
    /// Nothing is known yet, or nobody looked.
    #[default]
    Nothing,
    /// The latest release is asked for.
    Looking,
    /// The Leto that runs is the latest.
    Latest,
    /// GitHub could not be asked: why.
    Unknown(String),
    /// A newer one is out.
    Out { version: String, page: String, how: How },
    /// It is being downloaded and put in place.
    Installing { version: String },
    /// It is in place, and is there from the next start.
    Ready { version: String },
    /// It could not be put in place: why.
    Failed { version: String, page: String, why: String },
}

/// How a newer release gets here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// The person gets it from its page.
    ByHand,
    /// Leto does it once the person asks.
    OnceAsked,
    /// Leto does it by itself, once nobody uses it.
    ByItself,
}

/// What the person asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    Look,
    Install,
}

#[derive(Debug)]
struct Shared {
    seen: Mutex<Seen>,
    /// Updates are looked for, and installed, without being asked.
    on: AtomicBool,
    streaming: AtomicBool,
    touched: Mutex<Instant>,
}

impl Shared {
    fn say(&self, seen: Seen, ctx: &egui::Context) {
        let mut kept = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if *kept != seen {
            *kept = seen;
            ctx.request_repaint();
        }
    }

    // Android has no service to tell.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    fn busy(&self) -> bool {
        self.streaming.load(Ordering::Relaxed)
            || self.touched.lock().unwrap_or_else(PoisonError::into_inner).elapsed() < IN_USE
    }
}

/// Leto's updates, as the window sees them.
pub struct Updates {
    shared: Arc<Shared>,
    orders: Sender<Order>,
    copy: Copy,
}

impl Updates {
    /// Starts looking, when the person wants it: `on`.
    pub fn start(on: bool, ctx: &egui::Context) -> Self {
        // Asked before anything is replaced: see `Copy`.
        let copy = Copy::here();
        let shared = Arc::new(Shared {
            seen: Mutex::default(),
            on: AtomicBool::new(on),
            streaming: AtomicBool::new(false),
            touched: Mutex::new(Instant::now()),
        });
        let (orders, ordered) = mpsc::channel();
        let keeper = Keeper { shared: Arc::clone(&shared), copy: copy.clone(), ctx: ctx.clone() };
        let spawned = thread::Builder::new()
            .name("leto-updates".to_owned())
            .spawn(move || keeper.keep(&ordered));
        if let Err(error) = spawned {
            log::warn!("Leto does not look for its updates: {error}");
        }
        Self { shared, orders, copy }
    }

    /// Called at each frame: whether updates are `on`, whether a stream is
    /// on screen, and whether the person `touched` anything.
    pub fn follow(&self, on: bool, streaming: bool, touched: bool) {
        self.shared.on.store(on, Ordering::Relaxed);
        self.shared.streaming.store(streaming, Ordering::Relaxed);
        if touched {
            *self.shared.touched.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        }
    }

    pub fn seen(&self) -> Seen {
        self.shared.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether this Leto can be replaced by itself, or only told about.
    pub fn installs(&self) -> bool {
        self.copy != Copy::Told
    }

    /// Asks for the latest release now.
    pub fn look(&self) {
        let _ = self.orders.send(Order::Look);
    }

    /// Has the newer release put in place now.
    pub fn install(&self) {
        let _ = self.orders.send(Order::Install);
    }

    /// Starts the Leto that took the place of this one, and ends this one.
    /// The settings are kept as they change: nothing is left to put away.
    pub fn restart(&self) {
        let Copy::Unpacked { program } = &self.copy else { return };
        match std::process::Command::new(program).arg(REPLACES).spawn() {
            Ok(_) => {
                log::info!("Leto starts again, as its new version");
                std::process::exit(0);
            }
            Err(error) => log::warn!("the new Leto does not start: {error}"),
        }
    }
}

/// The thread that looks, and installs.
struct Keeper {
    shared: Arc<Shared>,
    copy: Copy,
    ctx: egui::Context,
}

impl Keeper {
    fn keep(&self, ordered: &Receiver<Order>) {
        #[cfg(not(target_os = "android"))]
        if let Copy::Unpacked { program } = &self.copy {
            leto_update::unpacked::clean(program);
        }
        let source = Source::default();
        let mut next = Instant::now();
        let mut found: Option<Release> = None;
        // One that could not be put in place is left to the person until
        // the next look.
        let mut failed = false;
        loop {
            let order = match ordered.recv_timeout(LOOK) {
                Ok(order) => Some(order),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let on = self.shared.on.load(Ordering::Relaxed);
            // Once a new version is in place, only a start brings another.
            if matches!(
                *self.shared.seen.lock().unwrap_or_else(PoisonError::into_inner),
                Seen::Ready { .. }
            ) {
                continue;
            }
            if order == Some(Order::Look) || (on && Instant::now() >= next) {
                if order.is_some() {
                    self.shared.say(Seen::Looking, &self.ctx);
                }
                failed = false;
                let latest = source.latest();
                next = Instant::now() + if latest.is_ok() { EVERY } else { AGAIN };
                match latest {
                    Ok(release) => {
                        found = self.copy.wants(&release).then_some(release);
                        match &found {
                            Some(release) => log::info!("Leto {} is out", release.version),
                            None => self.shared.say(Seen::Latest, &self.ctx),
                        }
                    }
                    Err(error) => {
                        log::info!("the latest release of Leto is not known: {error}");
                        if order.is_some() {
                            self.shared.say(Seen::Unknown(error.to_string()), &self.ctx);
                            continue;
                        }
                    }
                }
            }
            let service = self.tell_service(on, false);
            let Some(release) = &found else { continue };
            let how = how(&self.copy, on, service);
            let install = order == Some(Order::Install)
                || (how == How::ByItself
                    && matches!(self.copy, Copy::Unpacked { .. })
                    && !failed
                    && !self.shared.streaming.load(Ordering::Relaxed));
            let (version, page) = (release.version.to_string(), release.page.clone());
            if !install {
                if !failed {
                    self.shared.say(Seen::Out { version, page, how }, &self.ctx);
                }
                continue;
            }
            self.shared.say(Seen::Installing { version: version.clone() }, &self.ctx);
            let seen = match self.install(&source, release, on) {
                Ok(true) => Seen::Ready { version },
                Ok(false) => Seen::Out { version, page, how },
                Err(error) => {
                    log::warn!("Leto {version} is not put in place: {error}");
                    failed = true;
                    Seen::Failed { version, page, why: error.to_string() }
                }
            };
            self.shared.say(seen, &self.ctx);
        }
    }

    /// Puts `release` in place. Returns whether it is there from the next
    /// start: an installer ends this Leto instead, and does nothing when
    /// the person refuses.
    #[cfg(not(target_os = "android"))]
    fn install(&self, source: &Source, release: &Release, on: bool) -> io::Result<bool> {
        match &self.copy {
            Copy::Unpacked { program } => {
                leto_update::unpacked::install(source, release, program).map(|()| true)
            }
            Copy::Installed { .. } => {
                if self.tell_service(on, true) {
                    // It ends this Leto within a few minutes, or failed.
                    thread::sleep(Duration::from_secs(5 * 60));
                    return Err(io::Error::other("Leto's service did not install it"));
                }
                let asked = [leto_host::service::UPDATE];
                match leto_system::elevate::run_as_administrator(&asked)? {
                    Some(0) => Ok(true),
                    Some(code) => {
                        Err(io::Error::other(format!("the installer ended with the code {code}")))
                    }
                    None => Ok(false),
                }
            }
            Copy::Told => Ok(false),
        }
    }

    #[cfg(target_os = "android")]
    fn install(&self, _: &Source, _: &Release, _: bool) -> io::Result<bool> {
        Ok(false)
    }

    /// Tells the host of Leto's service, which replaces an installed Leto,
    /// what it goes by. Returns whether one heard.
    #[cfg(not(target_os = "android"))]
    fn tell_service(&self, on: bool, now: bool) -> bool {
        if !matches!(self.copy, Copy::Installed { .. }) {
            return false;
        }
        let settings = leto_client::default_directory().unwrap_or_default();
        leto_host::link::Link::new(&leto_host::service::link_at(&settings))
            .updates(on, self.shared.busy(), now)
            .is_ok()
    }

    #[cfg(target_os = "android")]
    fn tell_service(&self, _: bool, _: bool) -> bool {
        false
    }
}

/// How a newer release gets to `copy`, when the person wants it `on` its
/// own, and Leto's `service` hears or not.
fn how(copy: &Copy, on: bool, service: bool) -> How {
    match copy {
        Copy::Told => How::ByHand,
        Copy::Unpacked { .. } if on => How::ByItself,
        Copy::Installed { .. } if on && service => How::ByItself,
        Copy::Unpacked { .. } | Copy::Installed { .. } => How::OnceAsked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_version_comes_by_itself_only_where_nobody_has_to_agree() {
        let unpacked = Copy::Unpacked { program: "leto".into() };
        let installed = Copy::Installed { folder: "Leto".into() };
        assert_eq!(how(&unpacked, true, false), How::ByItself);
        assert_eq!(how(&unpacked, false, false), How::OnceAsked);
        assert_eq!(how(&installed, true, true), How::ByItself);
        // Windows asks the person first.
        assert_eq!(how(&installed, true, false), How::OnceAsked);
        assert_eq!(how(&installed, false, true), How::OnceAsked);
        assert_eq!(how(&Copy::Told, true, true), How::ByHand);
    }
}
