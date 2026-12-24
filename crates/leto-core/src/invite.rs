//! What the QR code of a shared PC holds: all a device needs to pair with
//! that PC, and to know that it is that PC.
//!
//! The PC shows the code ("Pair a device"), a device reads it with its
//! camera ("Add a PC"). It says where the PC answers and what it is called;
//! the SHA-256 of its certificate, so that the device takes no other
//! machine for it; and a code and a secret that work once, for a few
//! minutes, which prove to the PC that the device saw its screen. Nobody
//! types anything.
//!
//! It is written as an address of its own, `leto://pair?…`, short enough
//! for a code that a webcam still reads. The secret never shows in a log.

use std::{fmt, net::IpAddr, str::FromStr};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

use crate::model::Pin;

/// How every invitation starts.
const START: &str = "leto://pair?";

/// The version written, and the only one read.
const VERSION: &str = "1";

/// The most addresses an invitation holds: a computer with virtual machines
/// has many cards, and each address makes the code denser.
pub const MOST_ADDRESSES: usize = 6;

/// The longest name written, in letters, for the same reason.
const LONGEST_NAME: usize = 40;

/// The longest text read as an invitation.
const LONGEST: usize = 2048;

/// An invitation to pair with a PC, as its QR code holds it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Invitation {
    /// The id the PC reports.
    pub id: String,
    /// What the PC is called.
    pub name: String,
    /// Where the PC answers, the likeliest first.
    pub addresses: Vec<IpAddr>,
    /// The port of its plain HTTP API, the others being counted from it.
    pub port: u16,
    /// The SHA-256 of its certificate, DER encoded.
    pub fingerprint: [u8; 32],
    /// The code of the pairing, chosen by the PC.
    pub pin: Pin,
    /// What proves that the device read this invitation.
    pub secret: String,
}

impl fmt::Debug for Invitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the code, nor the secret.
        f.debug_struct("Invitation")
            .field("name", &self.name)
            .field("addresses", &self.addresses)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// The text is no invitation of Leto's, or one this version cannot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAnInvitation;

impl fmt::Display for NotAnInvitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this is not the QR code of a PC shared by Leto")
    }
}

impl std::error::Error for NotAnInvitation {}

/// A secret made of these random bytes, as an invitation holds it.
pub fn secret_of(random: [u8; 16]) -> String {
    URL_SAFE_NO_PAD.encode(random)
}

impl fmt::Display for Invitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{START}v={VERSION}&i=")?;
        escape(f, &self.id)?;
        f.write_str("&n=")?;
        let name: String = self.name.chars().take(LONGEST_NAME).collect();
        escape(f, &name)?;
        for address in self.addresses.iter().take(MOST_ADDRESSES) {
            write!(f, "&a={address}")?;
        }
        write!(f, "&p={}&c={}", self.port, URL_SAFE_NO_PAD.encode(self.fingerprint))?;
        write!(f, "&k={}&s=", self.pin)?;
        escape(f, &self.secret)
    }
}

impl FromStr for Invitation {
    type Err = NotAnInvitation;

    fn from_str(text: &str) -> Result<Self, NotAnInvitation> {
        let text = text.trim();
        if text.len() > LONGEST {
            return Err(NotAnInvitation);
        }
        let fields = text.strip_prefix(START).ok_or(NotAnInvitation)?;
        let (mut version, mut id, mut name, mut port) = (None, None, None, None);
        let (mut fingerprint, mut pin, mut secret) = (None, None, None);
        let mut addresses = Vec::new();
        for (key, value) in fields.split('&').filter_map(|field| field.split_once('=')) {
            let value = unescape(value).ok_or(NotAnInvitation)?;
            match key {
                "v" => version = Some(value),
                "i" => id = Some(value),
                "n" => name = Some(value),
                "a" => addresses.push(value.parse().map_err(|_| NotAnInvitation)?),
                "p" => port = value.parse::<u16>().ok().filter(|port| *port != 0),
                "c" => {
                    fingerprint =
                        URL_SAFE_NO_PAD.decode(value).ok().and_then(|sum| sum.try_into().ok());
                }
                "k" => pin = value.parse::<Pin>().ok(),
                "s" => secret = Some(value).filter(|secret| secret.len() >= 16),
                // What a later Leto may add.
                _ => {}
            }
        }
        if version.as_deref() != Some(VERSION)
            || addresses.is_empty()
            || addresses.len() > MOST_ADDRESSES
        {
            return Err(NotAnInvitation);
        }
        // The name is shown as it is: nothing in it may move the text.
        let name = name.unwrap_or_default();
        let name = name.chars().filter(|letter| !letter.is_control());
        Ok(Self {
            id: id.filter(|id| !id.is_empty()).ok_or(NotAnInvitation)?,
            name: name.take(LONGEST_NAME).collect(),
            addresses,
            port: port.ok_or(NotAnInvitation)?,
            fingerprint: fingerprint.ok_or(NotAnInvitation)?,
            pin: pin.ok_or(NotAnInvitation)?,
            secret: secret.ok_or(NotAnInvitation)?,
        })
    }
}

impl TryFrom<String> for Invitation {
    type Error = NotAnInvitation;

    fn try_from(text: String) -> Result<Self, NotAnInvitation> {
        text.parse()
    }
}

impl From<Invitation> for String {
    fn from(invitation: Invitation) -> Self {
        invitation.to_string()
    }
}

/// Writes `text` with everything but plain letters, digits and `-._~` as
/// `%` and its value.
fn escape(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            write!(f, "{}", char::from(byte))?;
        } else {
            write!(f, "%{byte:02X}")?;
        }
    }
    Ok(())
}

fn unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let digits = text.get(at + 1..at + 3)?;
            plain.push(u8::from_str_radix(digits, 16).ok()?);
            at += 3;
        } else {
            plain.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invitation() -> Invitation {
        Invitation {
            id: "0f3c9a7e-1b2d-4e5f-8a9b-0c1d2e3f4a5b".to_owned(),
            name: "PC d'été & co (salon)".to_owned(),
            addresses: vec![
                "192.168.2.230".parse().expect("an address"),
                "10.8.0.3".parse().expect("an address"),
            ],
            port: 48_089,
            fingerprint: std::array::from_fn(|at| at as u8 * 7),
            pin: "0482".parse().expect("a PIN"),
            secret: secret_of([0xA7; 16]),
        }
    }

    #[test]
    fn an_invitation_is_read_back_as_it_was_written() {
        let text = invitation().to_string();
        assert!(text.starts_with("leto://pair?v=1&"), "{text}");
        assert!(text.is_ascii() && text.len() < 300, "{} letters: {text}", text.len());
        assert_eq!(text.parse(), Ok(invitation()));
        // As it goes to an engine that runs elsewhere.
        let said = serde_json::to_string(&invitation()).expect("written");
        assert_eq!(serde_json::from_str::<Invitation>(&said).expect("read"), invitation());
    }

    #[test]
    fn what_a_later_leto_adds_is_left_out_and_another_version_is_refused() {
        let text = invitation().to_string();
        assert_eq!(format!("{text}&z=new").parse(), Ok(invitation()));
        let later = text.replace("v=1", "v=2");
        assert_eq!(later.parse::<Invitation>(), Err(NotAnInvitation));
    }

    #[test]
    fn a_text_that_lacks_anything_is_no_invitation() {
        let text = invitation().to_string();
        for lacking in ["v=", "i=", "p=", "c=", "k=", "s="] {
            let without: Vec<&str> = text
                .trim_start_matches(START)
                .split('&')
                .filter(|field| !field.starts_with(lacking))
                .collect();
            let without = format!("{START}{}", without.join("&"));
            assert_eq!(without.parse::<Invitation>(), Err(NotAnInvitation), "without {lacking}");
        }
        for other in [
            "",
            "https://leto.re",
            "[Interface]\nPrivateKey = x",
            "leto://pair?",
            &text.replace("a=192.168.2.230&a=10.8.0.3&", ""),
            &text.replace("192.168.2.230", "example.org"),
            &text.replace("p=48089", "p=0"),
            &text.replace("k=0482", "k=48"),
            &text.replace("n=PC", "n=%C3PC"),
            &text.replace("n=PC", "n=%4"),
        ] {
            assert_eq!(other.parse::<Invitation>(), Err(NotAnInvitation), "{other}");
        }
    }

    #[test]
    fn neither_the_code_nor_the_secret_is_written_in_a_log() {
        let shown = format!("{:?}", invitation());
        assert!(shown.contains("192.168.2.230"));
        assert!(!shown.contains("0482") && !shown.contains(&secret_of([0xA7; 16])), "{shown}");
    }
}
