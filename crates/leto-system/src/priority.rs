//! What goes first when the network is busy.
//!
//! What a stream sends does not all matter alike. A key pressed has to
//! arrive now, sound that is late is heard as a hole, and a picture that is
//! late is replaced by the next. Each socket is given a class, which goes
//! into every packet it sends (the DSCP of its IP header): the Wi-Fi card,
//! the access point and many home routers let the packets of a higher class
//! pass those of a lower one.
//!
//! Only packets that stay on the local network are marked. On the way
//! through the internet nobody honours the marks, and some providers were
//! seen to drop packets that carry one, which is why Moonlight does not
//! mark those either.
//!
//! Windows ignores what a program writes in that header, and marks packets
//! itself for those that ask its Quality of Service (qWAVE).

use std::net::{IpAddr, UdpSocket};

/// What a socket carries, the one that goes first at the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Keys, mouse and gamepads, and what steers the stream.
    Input,
    Sound,
    Picture,
}

impl Class {
    /// The six bits that go in every packet. Wi-Fi sorts them by their
    /// first three into its four queues: 7 and 6 are "voice", 5 and 4
    /// "video". Input and sound share the first, and
    /// a router that looks closer still lets input pass.
    #[cfg_attr(not(unix), allow(dead_code))]
    const fn dscp(self) -> u8 {
        match self {
            Self::Input => 56,
            Self::Sound => 48,
            Self::Picture => 40,
        }
    }
}

/// A socket whose packets are marked, for as long as this lives. Where the
/// system only had to be told once it stays marked after that.
#[derive(Debug, Default)]
#[must_use = "Windows no longer marks the packets once this is dropped"]
pub struct Marked {
    #[cfg(windows)]
    _flow: Option<windows::Flow>,
}

/// Marks what `socket` sends towards `address` as `class`, when that
/// address is on the local network. A system that refuses sends the packets
/// as before: a stream works without.
pub fn mark(socket: &UdpSocket, address: IpAddr, class: Class) -> Marked {
    if !local(address) {
        return Marked::default();
    }
    #[cfg(windows)]
    return Marked { _flow: windows::Flow::new(socket, address, class) };
    #[cfg(unix)]
    {
        unix::mark(socket, class);
        Marked::default()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (socket, class);
        Marked::default()
    }
}

/// Whether `address` is another device of the local network: neither this
/// one, nor somewhere on the internet.
pub fn local(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => address.is_private() || address.is_link_local(),
        IpAddr::V6(address) => address.is_unique_local() || address.is_unicast_link_local(),
    }
}

#[cfg(unix)]
mod unix {
    use std::{mem, net::UdpSocket, os::fd::AsRawFd as _};

    use super::Class;

    pub fn mark(socket: &UdpSocket, class: Class) {
        // The two low bits are the network's own.
        let value = libc::c_int::from(class.dscp()) << 2;
        let six = socket.local_addr().is_ok_and(|here| here.is_ipv6());
        // A socket for both kinds of address takes both marks.
        let mut marked = set(socket, libc::IPPROTO_IP, libc::IP_TOS, value);
        if six {
            marked |= set(socket, libc::IPPROTO_IPV6, libc::IPV6_TCLASS, value);
        }
        if !marked {
            log::debug!(
                "the system does not mark packets as {class:?}: {}",
                std::io::Error::last_os_error()
            );
        }
    }

    fn set(socket: &UdpSocket, level: libc::c_int, name: libc::c_int, value: libc::c_int) -> bool {
        // SAFETY: a number for an option that takes one, on a socket that
        // is open for as long as it is borrowed.
        let answered = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                level,
                name,
                (&raw const value).cast(),
                mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        answered == 0
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        net::{IpAddr, UdpSocket},
        os::windows::io::AsRawSocket as _,
        ptr,
    };

    use windows_sys::Win32::{
        Foundation::HANDLE,
        NetworkManagement::QoS::{
            QOS_NON_ADAPTIVE_FLOW, QOS_VERSION, QOSAddSocketToFlow, QOSCloseHandle,
            QOSCreateHandle, QOSTrafficTypeAudioVideo, QOSTrafficTypeControl, QOSTrafficTypeVoice,
        },
        Networking::WinSock::SOCKET,
    };

    use super::Class;
    use crate::link::windows::socket_address;

    /// The hold on Windows' Quality of Service for one socket.
    #[derive(Debug)]
    pub struct Flow(HANDLE);

    // SAFETY: a handle any thread may close, which is all that is done with
    // it.
    unsafe impl Send for Flow {}
    // SAFETY: as above: nothing is done through a shared one.
    unsafe impl Sync for Flow {}

    impl Flow {
        pub fn new(socket: &UdpSocket, address: IpAddr, class: Class) -> Option<Self> {
            let kind = match class {
                Class::Input => QOSTrafficTypeControl,
                Class::Sound => QOSTrafficTypeVoice,
                Class::Picture => QOSTrafficTypeAudioVideo,
            };
            let version = QOS_VERSION { MajorVersion: 1, MinorVersion: 0 };
            let mut handle: HANDLE = ptr::null_mut();
            // SAFETY: the version asked for, and a place for the handle.
            if unsafe { QOSCreateHandle(&version, &mut handle) } == 0 {
                log::debug!("Windows marks no packets: {}", std::io::Error::last_os_error());
                return None;
            }
            let flow = Self(handle);
            // Windows finds the way from the address, and wants none for a
            // socket that is connected: it knows.
            let to = socket.peer_addr().is_err().then(|| {
                let six = socket.local_addr().is_ok_and(|here| here.is_ipv6());
                socket_address(address, six)
            });
            let mut id = 0;
            // SAFETY: a socket that is open for as long as it is borrowed,
            // an address made here in full or none, and a place for the
            // number of the flow, which has to be 0 before.
            let marked = unsafe {
                QOSAddSocketToFlow(
                    handle,
                    socket.as_raw_socket() as SOCKET,
                    to.as_ref().map_or(ptr::null(), |to| ptr::from_ref(to).cast()),
                    kind,
                    QOS_NON_ADAPTIVE_FLOW,
                    &mut id,
                )
            };
            if marked == 0 {
                log::debug!(
                    "Windows does not mark packets as {class:?}: {}",
                    std::io::Error::last_os_error()
                );
                return None;
            }
            Some(flow)
        }
    }

    impl Drop for Flow {
        fn drop(&mut self) {
            // SAFETY: the handle made by `new`, closed once. Its flows end
            // with it.
            unsafe { QOSCloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_local_network_is_marked() {
        for near in ["192.168.1.20", "10.0.0.2", "172.16.4.1", "fd00::1", "fe80::1"] {
            assert!(local(near.parse().expect("an address")), "{near}");
        }
        for far in ["127.0.0.1", "::1", "82.64.10.1", "2a01:e0a::1", "0.0.0.0"] {
            assert!(!local(far.parse().expect("an address")), "{far}");
        }
        assert!(local("::ffff:192.168.1.20".parse().expect("an address")));
    }

    #[test]
    fn what_matters_more_goes_first() {
        let order = [Class::Input, Class::Sound, Class::Picture];
        assert!(order.is_sorted());
        assert!(order.windows(2).all(|pair| pair[0].dscp() > pair[1].dscp()));
    }

    #[test]
    fn a_marked_socket_still_sends() {
        for (here, near) in [("127.0.0.1:0", "192.168.1.20"), ("[::1]:0", "fd00::1")] {
            // A machine of the pipeline may have no address of the sixth
            // version.
            let (Ok(one), Ok(two)) = (UdpSocket::bind(here), UdpSocket::bind(here)) else {
                continue;
            };
            let _marked = mark(&one, near.parse().expect("an address"), Class::Input);
            one.send_to(b"key", two.local_addr().expect("an address")).expect("it is sent");
            let mut read = [0; 8];
            assert_eq!(two.recv(&mut read).expect("it arrives"), 3);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_mark_is_in_the_header() {
        use std::os::fd::AsRawFd as _;

        let socket = UdpSocket::bind("127.0.0.1:0").expect("a socket");
        let _marked = mark(&socket, "10.0.0.2".parse().expect("an address"), Class::Sound);
        let (mut value, mut size) = (0 as libc::c_int, 4 as libc::socklen_t);
        // SAFETY: room for the one number asked for, and its size.
        let answered = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_TOS,
                (&raw mut value).cast(),
                &mut size,
            )
        };
        assert_eq!((answered, value), (0, 48 << 2));
    }
}
