//! The ports of the streams, which every stream of a PC shares.
//!
//! A host answers on the same few ports whoever watches, so that a firewall
//! or a tunnel lets a second device through as it did the first. What
//! arrives is told apart by what each stream was given when it was asked
//! for, as Sunshine and Apollo do: the key its handshake is encrypted with,
//! the words a device sends on the ports of the pictures and the sound to
//! be found, and the number it opens the control connection with.

use std::{
    collections::HashMap,
    io::{self, Write},
    net::{IpAddr, SocketAddr, TcpListener, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use leto_system::datagram;

use super::stream::{Inner, answer_rtsp, lock, open_rtsp, read_rtsp, sealed_rtsp};
use crate::guests::Guests;

/// The ports of a stream, each any free one when 0.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ports {
    pub rtsp: u16,
    pub video: u16,
    pub control: u16,
    pub audio: u16,
    pub microphone: u16,
}

/// The sockets behind them, for the streams to send on. Only the threads of
/// [`Open`] read them.
pub(crate) struct Sockets {
    pub video: UdpSocket,
    pub audio: UdpSocket,
    pub control: UdpSocket,
    pub microphone: UdpSocket,
}

/// The streams that share the ports, the last that began last.
type Streams = Arc<Mutex<Vec<Arc<Inner>>>>;

/// The ports at one address of this computer, open for as long as a stream
/// uses them.
pub(crate) struct Open {
    address: IpAddr,
    rtsp: u16,
    pub sockets: Arc<Sockets>,
    streams: Streams,
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl Open {
    /// Opens them at `address`, the one of this computer the device asked
    /// at: what is sent back has to come from there.
    pub fn at(address: IpAddr, ports: Ports) -> io::Result<Self> {
        let listener = TcpListener::bind((address, ports.rtsp))?;
        listener.set_nonblocking(true)?;
        let sockets = Arc::new(Sockets {
            video: UdpSocket::bind((address, ports.video))?,
            audio: UdpSocket::bind((address, ports.audio))?,
            control: UdpSocket::bind((address, ports.control))?,
            microphone: UdpSocket::bind((address, ports.microphone))?,
        });
        sockets.video.set_nonblocking(true)?;
        sockets.audio.set_nonblocking(true)?;
        let mut open = Self {
            address,
            rtsp: listener.local_addr()?.port(),
            sockets,
            streams: Streams::default(),
            stop: Arc::default(),
            threads: Vec::new(),
        };
        open.serve("leto-host handshake", move |_, streams, stop| {
            serve_rtsp(&listener, streams, stop);
        })?;
        open.serve("leto-host control", |sockets, streams, stop| {
            deal_control(&sockets.control, streams, stop);
        })?;
        open.serve("leto-host pings", take_pings)?;
        open.serve("leto-host microphone", |sockets, streams, stop| {
            deal_microphone(&sockets.microphone, streams, stop);
        })?;
        Ok(open)
    }

    fn serve(
        &mut self,
        name: &str,
        work: impl FnOnce(&Sockets, &Streams, &AtomicBool) + Send + 'static,
    ) -> io::Result<()> {
        let sockets = Arc::clone(&self.sockets);
        let (streams, stop) = (Arc::clone(&self.streams), Arc::clone(&self.stop));
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || work(&sockets, &streams, &stop))?;
        self.threads.push(thread);
        Ok(())
    }

    pub const fn address(&self) -> IpAddr {
        self.address
    }

    /// The port of the handshake.
    pub const fn rtsp(&self) -> u16 {
        self.rtsp
    }

    /// What arrives for `stream` reaches it from now on.
    pub fn add(&self, stream: &Arc<Inner>) {
        lock(&self.streams).push(Arc::clone(stream));
    }

    /// Nothing reaches `stream` any more.
    pub fn remove(&self, stream: &Arc<Inner>) {
        lock(&self.streams).retain(|known| !Arc::ptr_eq(known, stream));
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// How many RTSP connections are open at once. A client has one at a time.
const RTSP_AT_ONCE: usize = 32;
/// How long one may take to send its request, in all.
const RTSP_WITHIN: Duration = Duration::from_secs(5);

/// Answers RTSP requests until the ports close. Like Sunshine, one request
/// per connection: the client reads the answer until the connection closes.
/// Each connection has a thread of its own, so that one that says nothing
/// holds nobody up.
fn serve_rtsp(listener: &TcpListener, streams: &Streams, stop: &AtomicBool) {
    let guests = Guests::new(RTSP_AT_ONCE, RTSP_WITHIN);
    let guests = &guests;
    // Every connection is over before this thread is.
    thread::scope(|scope| {
        while !stop.load(Ordering::SeqCst) {
            if guests.crowded() {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            let Ok((stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            let _ = stream.set_nodelay(true);
            let Some(mut guest) = guests.admit(stream) else { continue };
            // A connection no thread can be made for is closed.
            let _ = thread::Builder::new().spawn_scoped(scope, move || {
                if let Some(message) = read_rtsp(&mut guest) {
                    // The last that was asked for first: it is the one whose
                    // handshake is under way.
                    let known: Vec<_> = lock(streams).iter().rev().cloned().collect();
                    let whose = known.iter().find_map(|stream| {
                        open_rtsp(stream, &message).map(|asked| (stream, asked))
                    });
                    if let Some((stream, asked)) = whose {
                        guest.welcome();
                        let response = answer_rtsp(stream, &asked);
                        if let Some(bytes) = sealed_rtsp(stream, &response) {
                            let _ = guest.write_all(&bytes);
                            let _ = guest.flush();
                        }
                    }
                }
                let _ = guest.stream().shutdown(std::net::Shutdown::Both);
            });
        }
        guests.end_all();
    });
}

/// Whose each address of the control port is.
#[derive(Default)]
struct Callers(HashMap<SocketAddr, u32>);

impl Callers {
    /// The stream a packet of the control port is for, by its secret, one
    /// of `streams`. It comes from where the client of that stream spoke
    /// before, or opens the connection with that secret. ENet has one place
    /// for a peer, and gives it to whoever asks first until it gives up on
    /// them: nobody else gets to ask.
    fn whose(&mut self, source: SocketAddr, packet: &[u8], streams: &[u32]) -> Option<u32> {
        if let Some(secret) = asked_to_connect(packet).filter(|said| streams.contains(said)) {
            // The addresses of streams that ended go with them.
            self.0.retain(|_, secret| streams.contains(secret));
            self.0.insert(source, secret);
            return Some(secret);
        }
        self.0.get(&source).copied().filter(|secret| streams.contains(secret))
    }
}

/// What a packet that opens an ENet connection says beside it. From
/// `protocol.h` of ENet: the number of the peer, with a bit that says
/// whether the time follows, then the command that connects, 48 bytes with
/// that at their end.
fn asked_to_connect(packet: &[u8]) -> Option<u32> {
    const SENT_TIME: u8 = 0x80;
    const COMMAND: u8 = 0x0f;
    const CONNECT: u8 = 2;
    let command = packet.get(if packet.first()? & SENT_TIME != 0 { 4 } else { 2 }..)?;
    if command.first()? & COMMAND != CONNECT {
        return None;
    }
    Some(u32::from_be_bytes(command.get(44..48)?.try_into().ok()?))
}

/// Hands each packet of the control port to the stream it is for.
fn deal_control(socket: &UdpSocket, streams: &Streams, stop: &AtomicBool) {
    let mut callers = Callers::default();
    let mut buffer = vec![0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        let Ok((length, source)) =
            datagram::receive(socket, &mut buffer, Duration::from_millis(20))
        else {
            continue;
        };
        let packet = &buffer[..length];
        let streams = lock(streams);
        let secrets: Vec<u32> = streams.iter().map(|stream| stream.connect_data).collect();
        if let Some(secret) = callers.whose(source, packet, &secrets)
            && let Some(stream) = streams.iter().find(|stream| stream.connect_data == secret)
        {
            // One that does not keep up loses packets, as on a socket.
            let _ = stream.control_arrives.try_send((source, packet.to_vec()));
        }
    }
}

/// Learns where each device is from what it sends on the ports of the
/// pictures and the sound, and empties them of the pings it keeps sending.
///
/// A client cannot be sent anything until it has sent a ping: the ping opens
/// the way back through routers and firewalls, and tells the host the port.
fn take_pings(sockets: &Sockets, streams: &Streams, stop: &AtomicBool) {
    let mut buffer = [0u8; 64];
    while !stop.load(Ordering::SeqCst) {
        for pictures in [true, false] {
            let socket = if pictures { &sockets.video } else { &sockets.audio };
            while let Ok((length, source)) = socket.recv_from(&mut buffer) {
                let streams = lock(streams);
                if let Some(stream) =
                    streams.iter().find(|stream| buffer[..length].starts_with(&stream.ping))
                {
                    let found = if pictures { &stream.pictures_to } else { &stream.sound_to };
                    // The first counts: a stream does not move.
                    let _ = found.set(source);
                }
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Hands what arrives on the microphone's port to the last stream that has
/// one: its packets say nothing of whose they are.
fn deal_microphone(socket: &UdpSocket, streams: &Streams, stop: &AtomicBool) {
    let mut packet = [0u8; 2048];
    while !stop.load(Ordering::SeqCst) {
        let Ok((length, _)) = datagram::receive(socket, &mut packet, Duration::from_millis(20))
        else {
            continue;
        };
        if let Some(stream) = lock(streams).iter().rev().find(|stream| stream.is_listening()) {
            let _ = stream.microphone_arrives.try_send(packet[..length].to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet that opens an ENet connection and says `data`, with the
    /// time it was sent or without.
    fn opens(data: u32, timed: bool) -> Vec<u8> {
        let mut packet = if timed { vec![0x8f, 0xff, 0, 7] } else { vec![0x0f, 0xff] };
        packet.extend([0x82, 0xff, 0, 1]);
        packet.extend([0; 40]);
        packet.extend(data.to_be_bytes());
        packet
    }

    const LATER: [u8; 8] = [0x80, 0, 0, 7, 0x86, 0, 0, 1];

    #[test]
    fn only_who_knows_the_secret_of_a_stream_is_heard_on_the_control_port() {
        let [device, stranger] = [1, 2].map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
        let mut callers = Callers::default();
        for packet in [&opens(8, true)[..], &[], &[0x80], &opens(7, true)[..51], &LATER] {
            assert_eq!(callers.whose(stranger, packet, &[7]), None);
        }
        assert!(callers.0.is_empty());

        assert_eq!(callers.whose(device, &opens(7, true), &[7]), Some(7));
        assert_eq!(callers.whose(device, &LATER, &[7]), Some(7));
        assert_eq!(callers.whose(stranger, &LATER, &[7]), None);
        assert_eq!(Callers::default().whose(device, &opens(7, false), &[7]), Some(7));
    }

    #[test]
    fn each_device_is_heard_by_its_own_stream() {
        let [one, two] = [1, 2].map(|port| SocketAddr::from(([127, 0, 0, 1], port)));
        let mut callers = Callers::default();
        assert_eq!(callers.whose(one, &opens(7, true), &[7, 9]), Some(7));
        assert_eq!(callers.whose(two, &opens(9, true), &[7, 9]), Some(9));
        assert_eq!(callers.whose(one, &LATER, &[7, 9]), Some(7));
        assert_eq!(callers.whose(two, &LATER, &[7, 9]), Some(9));
        // The first ends, and its device asks again from the same place.
        assert_eq!(callers.whose(one, &LATER, &[9]), None);
        assert_eq!(callers.whose(one, &opens(11, true), &[9, 11]), Some(11));
        assert_eq!(callers.whose(one, &LATER, &[9, 11]), Some(11));
        assert_eq!(callers.0.len(), 2);
    }
}
