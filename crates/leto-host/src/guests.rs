//! The connections a host has open, and how long each may take.
//!
//! Anyone on the network can connect to a host, and only the devices it is
//! paired with have much to do there. So a connection is a stranger's until
//! the host knows who is at the other end: it has so long in all to say what
//! it wants, however little it sends at a time, and when there are too many
//! connections the oldest stranger's makes room for the next. One that is
//! [`welcome`](Guest::welcome) keeps its place, and is only given up when it
//! goes silent.

use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use leto_system::datagram;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// How long a connection that is welcome may stay silent, and how long any
/// may leave what it is sent unread.
const SILENCE: Duration = Duration::from_secs(10);
/// How often a connection that waits looks whether it is over.
const GLANCE: Duration = Duration::from_millis(100);

/// The connections one port of a host has open.
#[derive(Debug)]
pub struct Guests {
    /// How many there may be.
    most: usize,
    /// How long a stranger's may take in all.
    within: Duration,
    /// Those there are, the oldest first.
    open: Mutex<Vec<Arc<Place>>>,
    /// How many are still served, with those that made room a moment ago
    /// and did not notice yet.
    served: AtomicUsize,
}

/// A connection, as the others see it.
#[derive(Debug)]
struct Place {
    stream: TcpStream,
    welcome: AtomicBool,
    over: AtomicBool,
}

impl Place {
    fn end(&self) {
        self.over.store(true, Ordering::SeqCst);
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Guests {
    /// Room for `most` connections, where a stranger's lasts no longer than
    /// `within`.
    pub const fn new(most: usize, within: Duration) -> Self {
        Self { most, within, open: Mutex::new(Vec::new()), served: AtomicUsize::new(0) }
    }

    /// Whether the next connection has to wait a moment before it is
    /// admitted: too many that made room are not gone yet.
    pub fn crowded(&self) -> bool {
        self.served.load(Ordering::SeqCst) >= self.most * 2
    }

    /// Lets a connection in. The oldest stranger's makes room for it when
    /// there is none; `None` when everyone there is welcome.
    pub fn admit(&self, stream: TcpStream) -> Option<Guest<'_>> {
        // A socket that was accepted by one that does not block may not
        // either, depending on the system.
        stream.set_nonblocking(false).ok()?;
        stream.set_write_timeout(Some(SILENCE)).ok()?;
        let place = Arc::new(Place {
            stream: stream.try_clone().ok()?,
            welcome: AtomicBool::new(false),
            over: AtomicBool::new(false),
        });
        {
            let mut open = self.open();
            if open.len() >= self.most {
                let oldest = open.iter().position(|place| !place.welcome.load(Ordering::SeqCst))?;
                open.remove(oldest).end();
            }
            open.push(Arc::clone(&place));
        }
        self.served.fetch_add(1, Ordering::SeqCst);
        Some(Guest { guests: self, place, stream, until: Instant::now() + self.within })
    }

    /// Ends every connection: whoever serves one sees it within a moment.
    pub fn end_all(&self) {
        for place in self.open().iter() {
            place.end();
        }
    }

    fn open(&self) -> MutexGuard<'_, Vec<Arc<Place>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One connection, for whoever serves it. It leaves its place when dropped.
#[derive(Debug)]
pub struct Guest<'a> {
    guests: &'a Guests,
    place: Arc<Place>,
    stream: TcpStream,
    /// When a stranger has had its time.
    until: Instant,
}

impl Guest<'_> {
    /// The host knows who is at the other end, or has a reason to keep it
    /// waiting: the connection makes room for no other from now on.
    pub fn welcome(&self) {
        self.place.welcome.store(true, Ordering::SeqCst);
    }

    /// The connection itself, for its addresses.
    pub const fn stream(&self) -> &TcpStream {
        &self.stream
    }
}

impl Read for Guest<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let silent_since = Instant::now();
        loop {
            if self.place.over.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let until = if self.place.welcome.load(Ordering::SeqCst) {
                silent_since + SILENCE
            } else {
                self.until
            };
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match datagram::read(&self.stream, buffer, left.min(GLANCE)) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                read => return read,
            }
        }
    }
}

impl Write for Guest<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl Drop for Guest<'_> {
    fn drop(&mut self) {
        self.guests.open().retain(|place| !Arc::ptr_eq(place, &self.place));
        self.guests.served.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs the TLS handshake with `guest`, after which the certificate it
/// showed is known. `None` when it fails or takes too long.
pub fn shake_hands<'a>(
    tls: Arc<ServerConfig>,
    mut guest: Guest<'a>,
) -> Option<StreamOwned<ServerConnection, Guest<'a>>> {
    let mut connection = ServerConnection::new(tls).ok()?;
    while connection.is_handshaking() {
        connection.complete_io(&mut guest).ok()?;
    }
    Some(StreamOwned::new(connection, guest))
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, thread};

    use super::*;

    /// Both ends of a connection: the device's, and the host's.
    fn pair(listener: &TcpListener) -> (TcpStream, TcpStream) {
        let device = TcpStream::connect(listener.local_addr().expect("an address"));
        let (host, _) = listener.accept().expect("a connection");
        (device.expect("connected"), host)
    }

    fn listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").expect("a port")
    }

    #[test]
    fn a_stranger_has_so_long_in_all_however_often_it_says_a_little() {
        let listener = listener();
        let guests = Guests::new(4, Duration::from_millis(400));
        let (mut device, host) = pair(&listener);
        let mut guest = guests.admit(host).expect("room");
        let drips = thread::spawn(move || {
            while device.write_all(b"x").is_ok() {
                thread::sleep(Duration::from_millis(20));
            }
        });
        let since = Instant::now();
        let error = loop {
            match guest.read(&mut [0; 8]) {
                Ok(read) => {
                    assert!(read > 0 && since.elapsed() < Duration::from_secs(5), "{read} read");
                }
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(guest);
        guests.end_all();
        drips.join().expect("the device sees that it is over");
    }

    #[test]
    fn a_guest_that_is_welcome_outlasts_the_time_of_a_stranger() {
        let listener = listener();
        let guests = Guests::new(4, Duration::from_millis(50));
        let (mut device, host) = pair(&listener);
        let mut guest = guests.admit(host).expect("room");
        guest.welcome();
        thread::sleep(Duration::from_millis(200));
        device.write_all(b"late").expect("sent");
        let mut said = [0; 8];
        assert_eq!(guest.read(&mut said).expect("heard"), 4);
    }

    #[test]
    fn the_oldest_stranger_makes_room_and_a_welcome_guest_does_not() {
        let listener = listener();
        let guests = Guests::new(2, Duration::from_secs(60));
        let (_first, host) = pair(&listener);
        let first = guests.admit(host).expect("room");
        first.welcome();
        let (_second, host) = pair(&listener);
        let mut second = guests.admit(host).expect("room");
        let (_third, host) = pair(&listener);
        let third = guests.admit(host).expect("the second makes room");
        assert!(second.read(&mut [0; 1]).map_or(true, |read| read == 0), "the second is over");
        assert!(!first.place.over.load(Ordering::SeqCst));

        // Nobody makes room where everyone is welcome.
        third.welcome();
        let (_fourth, host) = pair(&listener);
        assert!(guests.admit(host).is_none());
        // One that leaves does.
        drop(first);
        let (_fifth, host) = pair(&listener);
        assert!(guests.admit(host).is_some());
    }

    #[test]
    fn those_that_made_room_count_until_they_are_gone() {
        let listener = listener();
        let guests = Guests::new(1, Duration::from_secs(60));
        let (_first, host) = pair(&listener);
        let first = guests.admit(host).expect("room");
        assert!(!guests.crowded());
        let (_second, host) = pair(&listener);
        let _second_guest = guests.admit(host).expect("the first makes room");
        assert!(guests.crowded());
        drop(first);
        assert!(!guests.crowded());
    }

    #[test]
    fn a_connection_that_waits_ends_with_all_of_them() {
        let listener = listener();
        let guests = Guests::new(4, Duration::from_secs(60));
        let (_device, host) = pair(&listener);
        let mut guest = guests.admit(host).expect("room");
        guest.welcome();
        let since = Instant::now();
        thread::scope(|scope| {
            let waits = scope.spawn(move || guest.read(&mut [0; 8]).map_or(true, |read| read == 0));
            thread::sleep(Duration::from_millis(50));
            guests.end_all();
            assert!(waits.join().expect("it ends"));
        });
        assert!(since.elapsed() < Duration::from_secs(5), "{:?}", since.elapsed());
    }
}
