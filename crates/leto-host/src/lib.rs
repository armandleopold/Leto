//! The host side of Leto: what runs on the PC that is shared.
//!
//! It starts small, as the companion of `docs/return-channel.md`: beside an
//! Apollo or a Sunshine that streams the screen as before, it takes what
//! neither of them takes. Today that is the camera of a client and its
//! microphone. Screen, sound and input come after, until nothing is left
//! for Apollo to do: see `docs/roadmap.md`.
//!
//! - [`apollo`] reads what the Apollo installed on the PC knows, so that the
//!   companion shows the same certificate and takes the same devices.
//! - [`camera`] answers Leto's API and takes the pictures of a camera.
//! - [`Companion`] puts the two together.
//! - [`pages`] asks Apollo's own pages for what its owner changes about a
//!   device, so that Leto never writes Apollo's folder.
//! - [`server`] is a host of its own: pairing, the apps, and the stream, with
//!   the pictures and the sound it is given. The stand-in of the tests is
//!   made of it, and so is the host that will stand where Apollo does.
//! - [`apps`] are the apps that host offers, with their covers, and what
//!   starting one runs on the PC.
//! - [`desktop`] is that host with the screen of this PC and what it plays:
//!   a PC shared by Leto itself, being tried beside Apollo.
//! - [`received`] hands the camera and the microphone that arrive to the
//!   apps of the PC, beside an Apollo and without.
//! - [`files`] puts the files a device sends on that PC's desktop.
//! - [`service`] runs that host apart from the app, as Windows' service
//!   does from the moment the PC starts, and [`link`] is what the app says
//!   to it: the code of a device, and the devices paired with it.

/// The packets of a microphone, and how their frames are coded.
pub use leto_return::voice;
pub mod apollo;
pub mod apps;
pub mod camera;
pub mod desktop;
pub mod files;
mod guests;
pub mod invite;
pub mod link;
pub mod pages;
pub mod received;
pub mod rights;
pub mod server;
pub mod service;
pub mod updates;

use std::{
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use apollo::Apollo;
use camera::{Access, Cameras};
use guests::Guests;

/// How many devices are answered at once. A request takes a moment, and
/// only paired devices have any business here: more than this at a time is
/// not them, and the oldest of the others makes room.
const AT_ONCE: usize = 16;
/// How long one may take to show that it is paired.
const ASKS_WITHIN: Duration = Duration::from_secs(10);

/// How a [`Companion`] is set up.
#[derive(Debug, Clone)]
pub struct Options {
    /// The address of this computer the companion listens on: every one, or
    /// this computer alone for a test.
    pub interface: String,
    /// The largest picture of a camera the companion takes.
    pub largest: (u32, u32),
}

impl Default for Options {
    fn default() -> Self {
        Self { interface: Ipv4Addr::UNSPECIFIED.to_string(), largest: (1920, 1080) }
    }
}

/// Leto beside an Apollo: takes the cameras of the devices Apollo is paired
/// with, for as long as it lives.
pub struct Companion {
    apollo: Arc<Apollo>,
    cameras: Arc<Cameras>,
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl Companion {
    /// Opens Leto's API and the camera's port, thirteen above Apollo's own.
    /// Fails when either is taken, by another companion for one.
    pub fn start(apollo: Apollo, options: &Options) -> io::Result<Self> {
        let (cameras, listener) =
            Cameras::open(&options.interface, apollo.port(), options.largest)?;
        let apollo = Arc::new(apollo);
        let stop = Arc::new(AtomicBool::new(false));

        let receiving = thread::Builder::new().name("leto-host camera".to_owned()).spawn({
            let (cameras, stop) = (Arc::clone(&cameras), Arc::clone(&stop));
            move || cameras.receive(&stop)
        })?;
        let answering = thread::Builder::new().name("leto-host api".to_owned()).spawn({
            let (apollo, cameras, stop) =
                (Arc::clone(&apollo), Arc::clone(&cameras), Arc::clone(&stop));
            move || answer(&listener, &apollo, &cameras, &stop)
        })?;
        Ok(Self { apollo, cameras, stop, threads: vec![receiving, answering] })
    }

    /// The port of Leto's API and of the camera.
    pub fn port(&self) -> u16 {
        self.cameras.port()
    }

    /// What arrives of the cameras.
    pub fn cameras(&self) -> &Cameras {
        &self.cameras
    }

    /// The same, to keep and to watch from another thread.
    pub fn watch(&self) -> Arc<Cameras> {
        Arc::clone(&self.cameras)
    }

    /// The Apollo this companion stands beside.
    pub fn apollo(&self) -> &Apollo {
        &self.apollo
    }

    /// The name Apollo's owner gave the device whose camera is being sent.
    pub fn sender(&self) -> Option<String> {
        self.named(&self.cameras.sender()?)
    }

    /// The name Apollo's owner gave the device whose microphone is being
    /// sent.
    pub fn speaker(&self) -> Option<String> {
        self.named(&self.cameras.speaker()?)
    }

    fn named(&self, certificate: &[u8]) -> Option<String> {
        let devices = self.apollo.devices().ok()?;
        devices.into_iter().find(|device| device.certificate == certificate).map(|d| d.name)
    }

    /// From now on the companion takes a microphone too, and hands its
    /// frames to whoever holds what this returns: see [`Cameras::hear`].
    pub fn hear(&self) -> mpsc::Receiver<leto_return::voice::Frame> {
        self.cameras.hear()
    }
}

impl Drop for Companion {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Both threads wait for as long as it takes: each is sent something
        // of the companion's own to see that it is over.
        self.cameras.wake();
        self.cameras.hold(false);
        let here = SocketAddr::from((Ipv4Addr::LOCALHOST, self.cameras.port()));
        let _ = TcpStream::connect_timeout(&here, Duration::from_secs(1));
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Answers the devices that connect to Leto's API until `stop` is set.
fn answer(listener: &TcpListener, apollo: &Apollo, cameras: &Cameras, stop: &AtomicBool) {
    let guests = Guests::new(AT_ONCE, ASKS_WITHIN);
    let guests = &guests;
    // Every connection is over before this thread is.
    thread::scope(|scope| {
        for stream in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else {
                // Nothing a device does causes this. Not in a tight loop, in
                // case it lasts.
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            while guests.crowded() && !stop.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
            let Some(guest) = guests.admit(stream) else { continue };
            // A connection no thread can be made for is closed.
            let _ = thread::Builder::new().name("leto-host device".to_owned()).spawn_scoped(
                scope,
                move || {
                    let access = |device: &[u8]| access(apollo, device);
                    camera::handle(guest, apollo.tls(), access, Some(cameras), None);
                },
            );
        }
        guests.end_all();
    });
}

/// What Apollo knows of the device that showed this certificate, as its
/// file says at this moment.
fn access(apollo: &Apollo, certificate: &[u8]) -> Access {
    let devices = match apollo.devices() {
        Ok(devices) => devices,
        Err(error) => {
            log::warn!("Apollo's devices could not be read, so nobody is let in: {error}");
            return Access::Stranger;
        }
    };
    match devices.iter().find(|device| device.certificate == certificate) {
        Some(device) => {
            let trusted = device.trusted();
            Access::Paired { camera: trusted, microphone: trusted, files: trusted }
        }
        None => Access::Stranger,
    }
}
