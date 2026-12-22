//! How this device is connected to the network: by cable, Wi-Fi or a mobile
//! network, and how fast its system says that is.
//!
//! What the system says is a promise and no measure: a Wi-Fi card that
//! talks to its access point at 600 Mbit/s carries half of that on a good
//! day, and the PC may be behind something slower. It says where a stream
//! is best started, and how careful to be with it.
//!
//! A tunnel hides the card it goes through: the fastest card that is
//! connected is then taken for it. macOS and iOS are not asked yet.

use std::net::IpAddr;

use leto_core::engine::Link;

/// The link through which this device reaches `address`. It costs a few
/// calls to the system: asked every few seconds, not for every packet.
pub fn towards(address: IpAddr) -> Link {
    let address = address.to_canonical();
    if address.is_loopback() {
        // No network at all.
        return Link::default();
    }
    #[cfg(windows)]
    return windows::towards(address);
    #[cfg(target_os = "linux")]
    return linux::towards(address);
    #[cfg(target_os = "android")]
    {
        let _ = address;
        android::active()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
    {
        let _ = address;
        Link::default()
    }
}

/// The address of a network card of this computer, which is what wakes the
/// computer: the card called `name`, or number `index` on Windows. `None`
/// for one that has none, as a tunnel, and where it is not asked yet.
pub fn card(name: &str, index: Option<u32>) -> Option<[u8; 6]> {
    #[cfg(windows)]
    let card = {
        let _ = name;
        windows::card(index?)
    };
    #[cfg(target_os = "linux")]
    let card = {
        let _ = index;
        linux::card(name)
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let card: Option<[u8; 6]> = {
        let _ = (name, index);
        None
    };
    card.filter(|card| card.iter().any(|byte| *byte != 0))
}

/// Of several cards that are connected, the one a stream most likely goes
/// through: a cable before Wi-Fi before a mobile network, and the fastest
/// of those.
#[cfg(any(windows, target_os = "linux"))]
fn likeliest(cards: impl Iterator<Item = Link>) -> Link {
    use leto_core::engine::LinkKind;

    let rank = |link: &Link| {
        let kind = match link.kind {
            LinkKind::Wired => 3,
            LinkKind::Wifi => 2,
            LinkKind::Cellular => 1,
            LinkKind::Unknown => 0,
        };
        (kind, link.speed_kbps)
    };
    cards.max_by_key(rank).unwrap_or_default()
}

#[cfg(windows)]
pub(crate) mod windows {
    use std::{net::IpAddr, ptr, slice};

    use leto_core::engine::{Link, LinkKind};
    use windows_sys::Win32::{
        Foundation::NO_ERROR,
        NetworkManagement::{
            IpHelper::{
                FreeMibTable, GetBestInterfaceEx, GetIfEntry2, GetIfTable2, MIB_IF_ROW2,
                MIB_IF_TABLE2,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{
            AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN, SOCKADDR_IN6,
            SOCKADDR_IN6_0, SOCKADDR_INET,
        },
    };

    /// The kinds of card, as `ipifcons.h` numbers them.
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    const MOBILE: [u32; 2] = [243, 244];

    /// `address` as Windows takes one, written for a socket of the sixth
    /// version when `six`.
    pub fn socket_address(address: IpAddr, six: bool) -> SOCKADDR_INET {
        match address {
            IpAddr::V4(address) if !six => SOCKADDR_INET {
                Ipv4: SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_port: 0,
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(address.octets()) },
                    },
                    sin_zero: [0; 8],
                },
            },
            address => {
                let address = match address {
                    IpAddr::V4(address) => address.to_ipv6_mapped(),
                    IpAddr::V6(address) => address,
                };
                SOCKADDR_INET {
                    Ipv6: SOCKADDR_IN6 {
                        sin6_family: AF_INET6,
                        sin6_port: 0,
                        sin6_flowinfo: 0,
                        sin6_addr: IN6_ADDR { u: IN6_ADDR_0 { Byte: address.octets() } },
                        Anonymous: SOCKADDR_IN6_0 { sin6_scope_id: 0 },
                    },
                }
            }
        }
    }

    pub fn towards(address: IpAddr) -> Link {
        let to = socket_address(address, false);
        let mut index = 0;
        // SAFETY: an address made here in full, and a place for the number
        // of the card.
        let found = unsafe { GetBestInterfaceEx(ptr::from_ref(&to).cast(), &mut index) };
        if found != NO_ERROR {
            return Link::default();
        }
        let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..MIB_IF_ROW2::default() };
        // SAFETY: a row that names its card by number, for Windows to fill.
        if unsafe { GetIfEntry2(&mut row) } != NO_ERROR {
            return Link::default();
        }
        if real(&row) {
            return said(&row);
        }
        // A tunnel, or the card Windows makes up for its virtual machines:
        // what is behind it is one of the real ones.
        let mut table: *mut MIB_IF_TABLE2 = ptr::null_mut();
        // SAFETY: a place for the table Windows makes.
        if unsafe { GetIfTable2(&mut table) } != NO_ERROR || table.is_null() {
            return Link::default();
        }
        // SAFETY: Windows wrote that many rows one after the other, from
        // the first on.
        let rows = unsafe {
            slice::from_raw_parts(
                (&raw const (*table).Table).cast::<MIB_IF_ROW2>(),
                (*table).NumEntries as usize,
            )
        };
        let link = super::likeliest(
            rows.iter().filter(|row| real(row) && row.OperStatus == IfOperStatusUp).map(said),
        );
        // SAFETY: the table Windows made, given back once, and nothing
        // still points into it.
        unsafe { FreeMibTable(table.cast()) };
        link
    }

    pub fn card(index: u32) -> Option<[u8; 6]> {
        let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..MIB_IF_ROW2::default() };
        // SAFETY: a row that names its card by number, for Windows to fill.
        if unsafe { GetIfEntry2(&mut row) } != NO_ERROR || row.PhysicalAddressLength != 6 {
            return None;
        }
        row.PhysicalAddress.first_chunk().copied()
    }

    /// Whether a row is a card one can touch, of a kind known here.
    fn real(row: &MIB_IF_ROW2) -> bool {
        // The first bit says that it is hardware.
        row.InterfaceAndOperStatusFlags._bitfield & 1 != 0 && kind(row.Type) != LinkKind::Unknown
    }

    fn said(row: &MIB_IF_ROW2) -> Link {
        // All ones when Windows does not know.
        let speed_kbps = Some(row.ReceiveLinkSpeed)
            .filter(|bits| *bits > 0 && *bits != u64::MAX)
            .map(|bits| u32::try_from(bits / 1000).unwrap_or(u32::MAX));
        Link { kind: kind(row.Type), speed_kbps }
    }

    fn kind(number: u32) -> LinkKind {
        match number {
            ETHERNET => LinkKind::Wired,
            WIFI => LinkKind::Wifi,
            number if MOBILE.contains(&number) => LinkKind::Cellular,
            _ => LinkKind::Unknown,
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        fs,
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
        path::Path,
    };

    use leto_core::engine::{Link, LinkKind};

    pub fn towards(address: IpAddr) -> Link {
        let cards = Path::new("/sys/class/net");
        let routes = match address {
            IpAddr::V4(_) => "/proc/net/route",
            IpAddr::V6(_) => "/proc/net/ipv6_route",
        };
        let routes = fs::read_to_string(routes).unwrap_or_default();
        if let Some(name) = route(&routes, address) {
            let card = cards.join(name);
            if real(&card) {
                return said(&card);
            }
        }
        // A tunnel, a bridge: what is behind it is one of the real ones.
        let Ok(all) = fs::read_dir(cards) else { return Link::default() };
        super::likeliest(
            all.flatten()
                .map(|card| card.path())
                .filter(|card| {
                    real(card) && read(&card.join("operstate")).is_some_and(|state| state == "up")
                })
                .map(|card| said(&card)),
        )
    }

    pub fn card(name: &str) -> Option<[u8; 6]> {
        address(&read(&Path::new("/sys/class/net").join(name).join("address"))?)
    }

    /// The address of a card, read as Linux writes it.
    pub fn address(text: &str) -> Option<[u8; 6]> {
        let bytes: Option<Vec<u8>> =
            text.split(':').map(|byte| u8::from_str_radix(byte, 16).ok()).collect();
        bytes?.try_into().ok()
    }

    fn read(file: &Path) -> Option<String> {
        fs::read_to_string(file).ok().map(|text| text.trim().to_owned())
    }

    /// Whether a card is one that can be touched: it has a device.
    fn real(card: &Path) -> bool {
        card.join("device").exists()
    }

    fn said(card: &Path) -> Link {
        let kind = kind(
            &read(&card.join("uevent")).unwrap_or_default(),
            card.join("wireless").exists() || card.join("phy80211").exists(),
        );
        // In megabits, and -1 or a refusal where it means nothing, as for
        // Wi-Fi.
        let speed_kbps = read(&card.join("speed"))
            .and_then(|speed| speed.parse::<u32>().ok())
            .filter(|speed| *speed > 0)
            .map(|speed| speed.saturating_mul(1000));
        Link { kind, speed_kbps }
    }

    /// What a card is, from what its driver says and whether it has what
    /// only Wi-Fi has.
    pub fn kind(uevent: &str, wireless: bool) -> LinkKind {
        let device = uevent.lines().find_map(|line| line.strip_prefix("DEVTYPE="));
        match device {
            Some("wwan") => LinkKind::Cellular,
            Some("wlan") => LinkKind::Wifi,
            _ if wireless => LinkKind::Wifi,
            _ => LinkKind::Wired,
        }
    }

    /// The card the most precise route towards `address` goes through, in
    /// the table Linux keeps of its version.
    pub fn route(table: &str, address: IpAddr) -> Option<&str> {
        let routes = table.lines().filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            match address {
                IpAddr::V4(address) => {
                    // Name, destination, way, flags, …, metric, mask: the
                    // numbers as this machine keeps them in memory.
                    let number = |at: usize| {
                        let number = u32::from_str_radix(words.get(at)?, 16).ok()?;
                        Some(Ipv4Addr::from(number.to_ne_bytes()).to_bits())
                    };
                    let (to, mask) = (number(1)?, number(7)?);
                    let metric: u32 = words.get(6)?.parse().ok()?;
                    (address.to_bits() & mask == to).then_some((
                        mask.count_ones(),
                        metric,
                        *words.first()?,
                    ))
                }
                IpAddr::V6(address) => {
                    // Destination, its length, …, metric, two counts, flags,
                    // name.
                    let to = Ipv6Addr::from_bits(u128::from_str_radix(words.first()?, 16).ok()?);
                    let length = u32::from_str_radix(words.get(1)?, 16).ok()?;
                    let metric = u32::from_str_radix(words.get(5)?, 16).ok()?;
                    let mask = u128::MAX.checked_shl(128 - length).unwrap_or(0);
                    let name = *words.last()?;
                    (name != "lo" && address.to_bits() & mask == to.to_bits())
                        .then_some((length, metric, name))
                }
            }
        });
        // The longest, then the one Linux prefers.
        routes
            .max_by_key(|(length, metric, _)| (*length, std::cmp::Reverse(*metric)))
            .map(|(_, _, name)| name)
    }
}

/// Android says it through its Java side: the network in use, what it goes
/// through, and what it is expected to carry.
#[cfg(target_os = "android")]
mod android {
    use jni::objects::{JObject, JValue};
    use leto_core::engine::{Link, LinkKind};

    use crate::java::with_java;

    /// `NetworkCapabilities.TRANSPORT_…`. A network through a VPN has the
    /// transports of what is under it too.
    const TRANSPORTS: [(i32, LinkKind); 3] =
        [(3, LinkKind::Wired), (1, LinkKind::Wifi), (0, LinkKind::Cellular)];

    pub fn active() -> Link {
        let asked = with_java(|env, app| {
            let name = env.new_string("connectivity")?;
            let manager = env
                .call_method(
                    app,
                    "getSystemService",
                    "(Ljava/lang/String;)Ljava/lang/Object;",
                    &[JValue::Object(&name)],
                )?
                .l()?;
            let network = env
                .call_method(&manager, "getActiveNetwork", "()Landroid/net/Network;", &[])?
                .l()?;
            if network.is_null() {
                return Ok(Link::default());
            }
            let able: JObject<'_> = env
                .call_method(
                    &manager,
                    "getNetworkCapabilities",
                    "(Landroid/net/Network;)Landroid/net/NetworkCapabilities;",
                    &[JValue::Object(&network)],
                )?
                .l()?;
            if able.is_null() {
                return Ok(Link::default());
            }
            let mut kind = LinkKind::Unknown;
            for (transport, named) in TRANSPORTS {
                if env.call_method(&able, "hasTransport", "(I)Z", &[JValue::Int(transport)])?.z()? {
                    kind = named;
                    break;
                }
            }
            let speed =
                env.call_method(&able, "getLinkDownstreamBandwidthKbps", "()I", &[])?.i()?;
            Ok(Link { kind, speed_kbps: u32::try_from(speed).ok().filter(|kbps| *kbps > 0) })
        });
        asked.unwrap_or_else(|error| {
            log::warn!("Android does not say how this device is connected: {error}");
            Link::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_of_this_computer_is_asked_without_harm() {
        for address in ["127.0.0.1", "192.168.1.20", "1.1.1.1", "2606:4700::1111"] {
            println!("{address}: {:?}", towards(address.parse().expect("an address")));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_address_of_a_card_is_read() {
        assert_eq!(linux::address("bc:24:11:0a:0b:ff"), Some([0xbc, 0x24, 0x11, 0x0a, 0x0b, 0xff]));
        assert_eq!(linux::address(""), None);
        // An InfiniBand card has more.
        assert_eq!(linux::address("00:01:02:03:04:05:06:07"), None);
        // The loopback has zeros, which wake nothing.
        assert_eq!(card("lo", None), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_most_precise_route_says_the_card() {
        let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
                     wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                     eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                     wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";
        let to = |address: &str| linux::route(table, address.parse().expect("an address"));
        if cfg!(target_endian = "little") {
            assert_eq!(to("192.168.1.20"), Some("wlan0"));
            // Two ways out: the one Linux prefers.
            assert_eq!(to("82.64.10.1"), Some("eth0"));
        }
        let six = "fd000000000000000000000000000000 40 00000000000000000000000000000000 00 \
                   00000000000000000000000000000000 00000400 00000001 00000000 00000001 wlan0\n\
                   00000000000000000000000000000000 00 00000000000000000000000000000000 00 \
                   fe800000000000000000000000000001 00000064 00000001 00000000 00000003 eth0\n\
                   00000000000000000000000000000000 00 00000000000000000000000000000000 00 \
                   00000000000000000000000000000000 ffffffff 00000001 00000000 00200200 lo\n";
        let to = |address: &str| linux::route(six, address.parse().expect("an address"));
        assert_eq!(to("fd00::20"), Some("wlan0"));
        assert_eq!(to("2a01:e0a::1"), Some("eth0"));
        assert_eq!(linux::route("", "10.0.0.1".parse().expect("an address")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_card_is_what_its_driver_says() {
        use leto_core::engine::LinkKind;

        assert_eq!(linux::kind("INTERFACE=eth0\nIFINDEX=2", false), LinkKind::Wired);
        assert_eq!(linux::kind("DEVTYPE=wlan\nINTERFACE=wlp3s0", true), LinkKind::Wifi);
        assert_eq!(linux::kind("INTERFACE=wlan0", true), LinkKind::Wifi);
        assert_eq!(linux::kind("DEVTYPE=wwan\nINTERFACE=wwan0", false), LinkKind::Cellular);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn behind_a_tunnel_the_best_card_is_taken() {
        use leto_core::engine::LinkKind;

        let wifi = Link { kind: LinkKind::Wifi, speed_kbps: Some(866_000) };
        let slow = Link { kind: LinkKind::Wifi, speed_kbps: Some(72_000) };
        let cable = Link { kind: LinkKind::Wired, speed_kbps: Some(100_000) };
        assert_eq!(likeliest([slow, wifi].into_iter()), wifi);
        assert_eq!(likeliest([wifi, cable].into_iter()), cable);
        assert_eq!(likeliest([].into_iter()), Link::default());
    }
}
