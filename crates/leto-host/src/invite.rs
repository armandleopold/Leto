//! What a shared PC puts in the QR code a device pairs by: see
//! [`leto_core::invite`].

use std::{
    io,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    time::Duration,
};

use leto_core::{
    invite::{Invitation, MOST_ADDRESSES, secret_of},
    model::Pin,
};
use ring::rand::{SecureRandom, SystemRandom};

/// How long the code of a PC shared by Leto itself works: time to fetch the
/// other device and to open Leto on it.
pub const LASTS: Duration = Duration::from_secs(300);

/// A PIN and a secret nobody can guess.
pub(crate) fn secrets() -> io::Result<(Pin, String)> {
    let mut random = [0; 20];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| io::Error::other("the system gave no random numbers"))?;
    let (pin, secret) = random.split_at(4);
    let mut four = [0; 4];
    four.copy_from_slice(pin);
    let mut sixteen = [0; 16];
    sixteen.copy_from_slice(secret);
    Ok((Pin::from_bytes(four), secret_of(sixteen)))
}

/// An invitation to a PC, with the addresses it has at this moment.
pub(crate) fn to(
    id: String,
    name: String,
    port: u16,
    fingerprint: [u8; 32],
    (pin, secret): (Pin, String),
) -> io::Result<Invitation> {
    let addresses = addresses();
    if addresses.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NetworkUnreachable,
            "this PC is on no network at this moment",
        ));
    }
    Ok(Invitation { id, name, addresses, port, fingerprint, pin, secret })
}

/// The address other devices reach this PC at, as its system would leave
/// from for one far away.
pub fn main_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // Nothing is sent: the system only chooses the way.
    socket.connect(("192.0.2.1", 9)).ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// The addresses of this PC, the likeliest first: the one of the network it
/// leaves by, then those of its other networks, a VPN among them. IPv4
/// only, as the hosts listen.
fn addresses() -> Vec<IpAddr> {
    let cards = if_addrs::get_if_addrs().unwrap_or_else(|error| {
        log::warn!("the addresses of this PC could not be listed: {error}");
        Vec::new()
    });
    in_order(main_address(), cards.into_iter().map(|card| card.ip()))
}

fn in_order(main: Option<IpAddr>, others: impl Iterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut kept: Vec<IpAddr> = Vec::new();
    for address in main.into_iter().chain(others) {
        let reaches = match address {
            IpAddr::V4(address) => {
                !address.is_loopback() && !address.is_link_local() && !address.is_unspecified()
            }
            IpAddr::V6(_) => false,
        };
        if reaches && !kept.contains(&address) && kept.len() < MOST_ADDRESSES {
            kept.push(address);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_likeliest_address_comes_first_and_those_that_lead_nowhere_are_left_out() {
        let at = |text: &str| text.parse::<IpAddr>().expect("an address");
        let cards = ["127.0.0.1", "169.254.3.4", "10.8.0.3", "fe80::1", "192.168.2.230"].map(at);
        assert_eq!(
            in_order(Some(at("192.168.2.230")), cards.into_iter()),
            [at("192.168.2.230"), at("10.8.0.3")]
        );
        let many = (1..=20).map(|last| at(&format!("10.0.0.{last}")));
        assert_eq!(in_order(None, many).len(), MOST_ADDRESSES);
    }

    #[test]
    fn no_two_invitations_share_a_secret() {
        let (first, second) = (secrets().expect("random"), secrets().expect("random"));
        assert_ne!(first.1, second.1);
    }
}
