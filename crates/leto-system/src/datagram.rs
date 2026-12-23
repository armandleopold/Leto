//! Waiting for a datagram, or for what a connection brings, no longer than
//! asked.
//!
//! Windows loses datagrams of a socket that is read with a limit
//! (`set_read_timeout`): one that arrives just as the wait ends is taken
//! off the socket and given to nobody. On GitHub's runners, busy, up to one
//! in six was lost, and none by a socket that is asked first whether
//! something came, which is what is done here.

use std::{
    io,
    net::{SocketAddr, TcpStream, UdpSocket},
    time::Duration,
};

/// The next datagram of `socket`, waited for `patience` at most: an error of
/// kind `TimedOut` or `WouldBlock` once that is over. The socket is one that
/// blocks, without a limit of its own, and only one thread reads it.
pub fn receive(
    socket: &UdpSocket,
    buffer: &mut [u8],
    patience: Duration,
) -> io::Result<(usize, SocketAddr)> {
    #[cfg(windows)]
    windows::wait(socket, patience)?;
    // Elsewhere a limit loses nothing.
    #[cfg(not(windows))]
    socket.set_read_timeout(Some(patience.max(Duration::from_millis(1))))?;
    socket.recv_from(buffer)
}

/// What `stream` brings next, waited for `patience` at most: an error as in
/// [`receive`] once that is over, after which it can be asked again. The
/// stream is one that blocks, without a limit of its own.
pub fn read(stream: &TcpStream, buffer: &mut [u8], patience: Duration) -> io::Result<usize> {
    #[cfg(windows)]
    windows::wait(stream, patience)?;
    #[cfg(not(windows))]
    stream.set_read_timeout(Some(patience.max(Duration::from_millis(1))))?;
    io::Read::read(&mut &*stream, buffer)
}

#[cfg(windows)]
mod windows {
    use std::{io, os::windows::io::AsRawSocket, time::Duration};

    use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, SOCKET, WSAPOLLFD, WSAPoll};

    /// Waits until something can be read, which may be an error.
    pub fn wait(socket: &impl AsRawSocket, patience: Duration) -> io::Result<()> {
        let mut asked =
            WSAPOLLFD { fd: socket.as_raw_socket() as SOCKET, events: POLLRDNORM, revents: 0 };
        // Rounded up: a wait of nothing would be a loop that never rests.
        let limit = i32::try_from(patience.as_millis()).unwrap_or(i32::MAX).max(1);
        // SAFETY: one entry, as said, for a socket that is open for as long
        // as it is borrowed.
        match unsafe { WSAPoll(&mut asked, 1, limit) } {
            0 => Err(io::ErrorKind::TimedOut.into()),
            1.. => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{thread, time::Instant};

    use super::*;

    fn passed(error: &io::Error) -> bool {
        matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
    }

    #[test]
    fn a_wait_ends_when_nothing_comes() {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a socket");
        let start = Instant::now();
        let error = receive(&socket, &mut [0; 8], Duration::from_millis(30)).expect_err("silence");
        assert!(passed(&error), "{error}");
        // The clock of a wait may be a little coarser than this one.
        assert!(start.elapsed() >= Duration::from_millis(10), "{:?}", start.elapsed());
    }

    /// Each comes about when a wait ends, on a computer that is busy.
    #[test]
    fn nothing_is_lost_as_a_wait_ends() {
        const SENT: u32 = 300;
        const SOCKETS: usize = 8;
        let patience = Duration::from_millis(5);
        let pairs: Vec<_> = (0..SOCKETS)
            .map(|_| {
                let socket = UdpSocket::bind("127.0.0.1:0").expect("a socket");
                let to = socket.local_addr().expect("an address");
                let sender = thread::spawn(move || {
                    let from = UdpSocket::bind("127.0.0.1:0").expect("a socket");
                    for number in 0..SENT {
                        thread::sleep(Duration::from_millis(5));
                        from.send_to(&number.to_le_bytes(), to).expect("it is sent");
                    }
                });
                thread::spawn(move || {
                    let mut taken = 0;
                    let mut last = Instant::now();
                    while taken < SENT && last.elapsed() < Duration::from_secs(5) {
                        match receive(&socket, &mut [0; 8], patience) {
                            Ok(_) => (taken, last) = (taken + 1, Instant::now()),
                            Err(error) => assert!(passed(&error), "{error}"),
                        }
                    }
                    sender.join().expect("the sender");
                    taken
                })
            })
            .collect();
        for pair in pairs {
            assert_eq!(pair.join().expect("the reader"), SENT);
        }
    }
}
