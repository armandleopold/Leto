//! Leto: which numbered packets of the control stream came already.

use crate::stream::{AesKey, proto::control::packet::PacketDirection};

/// How far behind the highest number a packet may come. The channels of ENet
/// overtake each other, and a reliable packet that got lost comes again
/// seconds later, after the thousand a second a mouse sends meanwhile.
const BEHIND: u32 = 1 << 16;

/// The numbers that came, up to [`BEHIND`] below the highest.
#[derive(Debug)]
pub(crate) struct Came {
    highest: Option<u32>,
    /// One bit for each of the last `BEHIND` numbers, by the number modulo
    /// that.
    bits: Vec<u64>,
}

impl Came {
    fn new() -> Self {
        Self {
            highest: None,
            bits: vec![0; (BEHIND / u64::BITS) as usize],
        }
    }

    /// Whether `number` neither came nor is too old to tell.
    pub(crate) fn is_new(&self, number: u32) -> bool {
        match self.highest {
            Some(highest) if number <= highest => {
                let (word, bit) = Self::place(number);
                highest - number < BEHIND && self.bits[word] & bit == 0
            }
            _ => true,
        }
    }

    /// `number` came, in a packet that proved to be genuine: another would
    /// make those that follow look old.
    pub(crate) fn note(&mut self, number: u32) {
        let first = self.highest.map_or(0, |highest| highest.saturating_add(1));
        if number >= first {
            if number - first >= BEHIND {
                self.bits.fill(0);
            } else {
                for skipped in first..=number {
                    let (word, bit) = Self::place(skipped);
                    self.bits[word] &= !bit;
                }
            }
            self.highest = Some(number);
        }
        let (word, bit) = Self::place(number);
        self.bits[word] |= bit;
    }

    fn place(number: u32) -> (usize, u64) {
        let at = number % BEHIND;
        ((at / u64::BITS) as usize, 1 << (at % u64::BITS))
    }
}

/// What is known of the numbers of one key. It stays when the connection
/// ends: neither side starts again from zero with a key it used.
#[derive(Debug)]
pub(crate) struct Numbers {
    pub(crate) came: Came,
    /// The number of the next packet to send.
    pub(crate) next: u32,
}

/// The numbers of every key a control host has seen. Each direction counts
/// by itself.
#[derive(Debug, Default)]
pub(crate) struct NumbersByKey(Vec<(AesKey, PacketDirection, Numbers)>);

impl NumbersByKey {
    /// Those of a side that receives `incoming` packets sealed with `key`.
    pub(crate) fn of(&mut self, key: AesKey, incoming: PacketDirection) -> &mut Numbers {
        let known = self
            .0
            .iter()
            .position(|(other, direction, _)| *other == key && *direction == incoming);
        let at = known.unwrap_or_else(|| {
            let numbers = Numbers {
                came: Came::new(),
                next: 0,
            };
            self.0.push((key, incoming, numbers));
            self.0.len() - 1
        });
        &mut self.0[at].2
    }
}

/// The number a sealed packet says it has. It is one of the inputs of the
/// seal: a packet that opens really has it.
pub(crate) fn number_of(packet: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(packet.get(4..8)?.try_into().ok()?))
}
