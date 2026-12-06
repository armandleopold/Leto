//! The things the interface shows: hosts and their apps.
//!
//! These types carry no networking and compile on every platform, so every
//! shell (graphical app, command line, web) describes a PC the same way.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The port a host answers on unless its owner changed it.
pub const DEFAULT_HOST_PORT: u16 = 47989;

/// The port of Leto's own host: Apollo's plus 100, so that both run on one
/// PC.
pub const LETO_HOST_PORT: u16 = 48089;

/// Identifies a host across address changes: the unique id it reports itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostId(pub String);

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The software running on a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostKind {
    Apollo,
    Sunshine,
    FoundationSunshine,
    /// Nvidia's discontinued GameStream service.
    GameStream,
    /// Leto's own host, which speaks as Sunshine does and takes the PIN
    /// with the pairing request: the person accepts the device on the PC.
    Leto,
}

impl HostKind {
    /// Name for people.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Apollo => "Apollo",
            Self::Sunshine => "Sunshine",
            Self::FoundationSunshine => "Foundation Sunshine",
            Self::GameStream => "GameStream",
            Self::Leto => "Leto",
        }
    }
}

/// Whether a host can be reached right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reachability {
    /// Not checked yet since the app started.
    Unknown,
    Online,
    Offline,
}

/// One PC, as shown in the list of PCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSummary {
    pub id: HostId,
    /// The name the PC gives itself.
    pub name: String,
    /// IP address or host name, without the port.
    pub address: String,
    pub port: u16,
    pub kind: HostKind,
    /// This device holds a pairing with the host.
    pub paired: bool,
    pub reachability: Reachability,
    /// An app is running on the host and a stream can be resumed.
    pub busy: bool,
    /// The app running on the host, when the host says which.
    pub running_app: Option<u32>,
    /// Leto knows the address of the host's network card, so it can wake
    /// the host when it sleeps or is off. The host tells a device it is
    /// paired with.
    #[serde(default)]
    pub wakeable: bool,
    /// Leto reaches the host through its own WireGuard tunnel, not
    /// directly.
    #[serde(default)]
    pub tunnel: bool,
    /// The host's own address inside that tunnel, as `10.8.0.3`, when Leto
    /// knows it. `address` is where the tunnel led, which can be the host's
    /// address at home when the other end of the tunnel leads there too.
    #[serde(default)]
    pub tunnel_address: Option<String>,
    /// Leto reaches the host directly on a local network this device is on
    /// too, as at home.
    #[serde(default)]
    pub lan: bool,
    /// Another device the signal that wakes the host goes to as well, as
    /// `192.168.1.2` or `proxmox.home`: one that stays on beside it, such as
    /// the machine a virtual machine runs on, which starts it when told.
    /// The person sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_through: Option<String>,
}

/// What travels encrypted in a stream: what the PC and this device agreed
/// on when it connected. A PC decides whether it offers to encrypt its
/// pictures, and Apollo and Sunshine do not on a local network unless told
/// to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Encrypted {
    /// The pictures of the PC.
    pub picture: bool,
    /// The sound of the PC.
    pub sound: bool,
    /// What this device sends the PC: keys, mouse, gamepads.
    pub input: bool,
}

impl Encrypted {
    pub const ALL: Self = Self { picture: true, sound: true, input: true };

    /// The same in words, for a log or a report.
    pub fn summary(self) -> String {
        let word = |encrypted| if encrypted { "encrypted" } else { "NOT encrypted" };
        format!(
            "picture {}, sound {}, input {}",
            word(self.picture),
            word(self.sound),
            word(self.input)
        )
    }
}

/// How Leto reaches a host, to show beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way<'a> {
    /// Through Leto's own WireGuard tunnel, at this address.
    WireGuard(&'a str),
    /// Directly, at this address on the local network.
    Lan(&'a str),
    /// Directly, at this address elsewhere: on the internet, or through a
    /// VPN Leto does not run.
    Other(&'a str),
}

impl HostSummary {
    /// How Leto reaches the host, and at which address.
    pub fn way(&self) -> Way<'_> {
        if self.tunnel {
            Way::WireGuard(self.tunnel_address.as_deref().unwrap_or(&self.address))
        } else if self.lan {
            Way::Lan(&self.address)
        } else {
            Way::Other(&self.address)
        }
    }
}

/// The WireGuard tunnel Leto runs itself, from a file the person gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelSummary {
    /// This device's address inside the tunnel.
    pub address: String,
    /// Where the other end is, as the file names it. None when it is the
    /// other end that comes.
    pub endpoint: Option<String>,
    /// The addresses the tunnel leads to, as `10.8.0.0/24`.
    pub covers: Vec<String>,
    /// This device's public key in the tunnel, which the other end must
    /// know.
    pub public_key: String,
    /// The tunnel is open: Leto opens it when a PC it leads to is looked
    /// for.
    pub running: bool,
    /// Seconds since the other end last proved who it is. None if it has
    /// not yet.
    pub handshake: Option<u64>,
    /// Why the tunnel does not work, if Leto knows.
    pub problem: Option<String>,
    /// Why the other end does not answer, once it has been silent for a
    /// while: where Leto looked for it, how many handshakes went
    /// unanswered, and the likely cause.
    #[serde(default)]
    pub silence: Option<String>,
}

/// One app a host offers to stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSummary {
    pub id: u32,
    pub title: String,
    pub hdr: bool,
}

/// The four digits typed on the host to approve a pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin([u8; 4]);

impl Pin {
    /// Builds a PIN from any four bytes by keeping the last digit of each.
    pub const fn from_bytes(bytes: [u8; 4]) -> Self {
        Self([bytes[0] % 10, bytes[1] % 10, bytes[2] % 10, bytes[3] % 10])
    }

    /// The four digits, each from 0 to 9.
    pub const fn digits(self) -> [u8; 4] {
        self.0
    }
}

/// The text was not four digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidPin;

impl fmt::Display for InvalidPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a PIN is four digits")
    }
}

impl std::error::Error for InvalidPin {}

impl std::str::FromStr for Pin {
    type Err = InvalidPin;

    fn from_str(text: &str) -> Result<Self, InvalidPin> {
        let bytes: [u8; 4] = text.trim().as_bytes().try_into().map_err(|_| InvalidPin)?;
        if bytes.iter().all(u8::is_ascii_digit) {
            Ok(Self(bytes.map(|byte| byte - b'0')))
        } else {
            Err(InvalidPin)
        }
    }
}

impl fmt::Display for Pin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}{b}{c}{d}")
    }
}

/// Splits `"host"`, `"host:port"`, `"[v6]"` or `"[v6]:port"` into address and
/// port. The port defaults to [`DEFAULT_HOST_PORT`]. Returns `None` for an
/// empty address or a port that is not a number.
pub fn parse_address(input: &str) -> Option<(String, u16)> {
    let input = input.trim();
    let (address, port) = if let Some(rest) = input.strip_prefix('[') {
        // Bracketed IPv6, with or without a port.
        let (address, after) = rest.split_once(']')?;
        match after.strip_prefix(':') {
            Some(port) => (address, Some(port)),
            None if after.is_empty() => (address, None),
            None => return None,
        }
    } else {
        match input.rsplit_once(':') {
            // More than one colon and no brackets: a bare IPv6 address.
            Some((before, _)) if before.contains(':') => (input, None),
            Some((address, port)) => (address, Some(port)),
            None => (input, None),
        }
    };
    if address.is_empty() || address.contains(char::is_whitespace) {
        return None;
    }
    let port = match port {
        Some(port) => port.parse().ok().filter(|port| *port != 0)?,
        None => DEFAULT_HOST_PORT,
    };
    Some((address.to_owned(), port))
}

/// Joins an address and a port the way URLs want it, with brackets for IPv6.
pub fn join_address(address: &str, port: u16) -> String {
    if address.contains(':') { format!("[{address}]:{port}") } else { format!("{address}:{port}") }
}

/// How this device's microphone travels to a PC that takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceCoding {
    /// Opus frames of twenty milliseconds: what every PC that takes a
    /// microphone understands, compressed.
    #[default]
    Opus,
    /// The samples as captured, 24 bits each, in frames of five
    /// milliseconds: nothing lost, for a PC with Leto beside it.
    Pcm,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_shown_with_the_way_leto_reaches_it() {
        let host = HostSummary {
            id: HostId("id".into()),
            name: "armand-desktop".into(),
            address: "192.168.1.15".into(),
            port: DEFAULT_HOST_PORT,
            kind: HostKind::Apollo,
            paired: true,
            reachability: Reachability::Online,
            busy: false,
            running_app: None,
            wakeable: false,
            tunnel: false,
            tunnel_address: None,
            lan: true,
            wake_through: None,
        };
        assert_eq!(host.way(), Way::Lan("192.168.1.15"));
        let elsewhere = HostSummary { lan: false, ..host.clone() };
        assert_eq!(elsewhere.way(), Way::Other("192.168.1.15"));

        // Through the tunnel to the PC's address at home, until Leto knows
        // its address inside the tunnel.
        let tunnel = HostSummary { tunnel: true, lan: false, ..host };
        assert_eq!(tunnel.way(), Way::WireGuard("192.168.1.15"));
        let known = HostSummary { tunnel_address: Some("10.8.0.3".into()), ..tunnel };
        assert_eq!(known.way(), Way::WireGuard("10.8.0.3"));
    }

    #[test]
    fn address_without_port_gets_the_default() {
        assert_eq!(parse_address("192.168.1.20"), Some(("192.168.1.20".into(), 47989)));
        assert_eq!(parse_address("  salon-pc  "), Some(("salon-pc".into(), 47989)));
    }

    #[test]
    fn address_with_port() {
        assert_eq!(parse_address("192.168.1.20:48989"), Some(("192.168.1.20".into(), 48989)));
        assert_eq!(parse_address("pc.example.org:1234"), Some(("pc.example.org".into(), 1234)));
    }

    #[test]
    fn ipv6_addresses() {
        assert_eq!(parse_address("fe80::1"), Some(("fe80::1".into(), 47989)));
        assert_eq!(parse_address("[fe80::1]"), Some(("fe80::1".into(), 47989)));
        assert_eq!(parse_address("[fe80::1]:5000"), Some(("fe80::1".into(), 5000)));
    }

    #[test]
    fn rejects_nonsense() {
        assert_eq!(parse_address(""), None);
        assert_eq!(parse_address("   "), None);
        assert_eq!(parse_address("pc:"), None);
        assert_eq!(parse_address("pc:abc"), None);
        assert_eq!(parse_address("pc:0"), None);
        assert_eq!(parse_address("pc:70000"), None);
        assert_eq!(parse_address("my pc"), None);
        assert_eq!(parse_address("[fe80::1]x"), None);
    }

    #[test]
    fn a_pin_is_always_four_digits() {
        assert_eq!(Pin::from_bytes([0, 9, 10, 255]).to_string(), "0905");
        assert_eq!(Pin::from_bytes([1, 2, 3, 4]).digits(), [1, 2, 3, 4]);
    }

    #[test]
    fn a_pin_is_read_from_text() {
        assert_eq!("0905".parse::<Pin>().map(|pin| pin.digits()), Ok([0, 9, 0, 5]));
        assert_eq!(" 1234\n".parse::<Pin>().map(|pin| pin.to_string()), Ok("1234".into()));
        assert_eq!("123".parse::<Pin>(), Err(InvalidPin));
        assert_eq!("12345".parse::<Pin>(), Err(InvalidPin));
        assert_eq!("12a4".parse::<Pin>(), Err(InvalidPin));
        assert_eq!("１２３４".parse::<Pin>(), Err(InvalidPin));
    }

    #[test]
    fn joins_with_brackets_for_ipv6() {
        assert_eq!(join_address("192.168.1.20", 47989), "192.168.1.20:47989");
        assert_eq!(join_address("fe80::1", 47989), "[fe80::1]:47989");
    }
}
