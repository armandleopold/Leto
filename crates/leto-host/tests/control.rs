//! The numbers of the packets on the control connection of a stream
//! (`vendor/moonlight-common`, `control/numbers.rs`): each is taken once.
//! Packets are taken from the device before they reach the PC, and put into
//! its connection when the test says so.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{net::SocketAddr, sync::Arc, time::Duration};

use moonlight_common::{
    ServerVersion,
    crypto::rustcrypto::RustCryptoBackend,
    stream::{
        AesKey,
        proto::{
            Instant,
            control::{
                packet::{ControlPacket, ControlPacketConfig, EnetChannel},
                peer::{
                    ControlConnectConfig, ControlEncryptionMethod, ControlHost, ControlHostConfig,
                    ControlHostEvent, ControlPeerConfig, ControlPeerId, ControlPeerRole,
                    PacketKind,
                },
            },
            runtime::{Receive, UdpStream},
        },
    },
};

const KEY: AesKey = AesKey([7; 16]);
/// Where the test puts packets of its own, which the device leaves alone.
const APART: u8 = 5;

fn host() -> ControlHost {
    ControlHost::new(
        Instant::ZERO,
        ControlHostConfig { peer_count: 1, peer_channel_count: EnetChannel::CHANNEL_COUNT },
        Arc::new(RustCryptoBackend),
    )
    .unwrap()
}

fn config(role: ControlPeerRole, key: AesKey) -> ControlPeerConfig {
    ControlPeerConfig {
        role,
        encryption: Some((ControlEncryptionMethod::Sunshine, key)),
        packets: ControlPacketConfig::new(version(), true).unwrap(),
    }
}

fn version() -> ServerVersion {
    ServerVersion::new(7, 1, 431, -1)
}

/// The payload of a reliable packet, when a datagram is one and nothing
/// else (`protocol.h` of ENet: four bytes of header with the time, then the
/// command, its channel, its number and its length).
fn payload(datagram: &[u8]) -> Option<&[u8]> {
    const RELIABLE: u8 = 6;
    let command = datagram.get(4..)?;
    let length = usize::from(u16::from_be_bytes([*command.get(4)?, *command.get(5)?]));
    let payload = command.get(6..)?;
    (command[0] & 0x0f == RELIABLE && payload.len() == length).then_some(payload)
}

/// A device and a PC that are connected, and the one place between them.
struct Line {
    now: Instant,
    pc: ControlHost,
    device: ControlHost,
    /// How the device knows the PC.
    at_device: ControlPeerId,
    from: SocketAddr,
    /// How the datagrams of the device begin.
    head: [u8; 4],
    /// The last number ENet used on the channel of the test.
    apart: u16,
}

impl Line {
    fn new(key: AesKey) -> Self {
        Self::to(host(), key, 40_000)
    }

    /// Connects a device to `pc`, from a port of its own.
    fn to(pc: ControlHost, key: AesKey, port: u16) -> Self {
        let mut device = host();
        let connect = ControlConnectConfig {
            channel_count: EnetChannel::CHANNEL_COUNT,
            sunshine_connect_data: Some(1),
            config: config(ControlPeerRole::Client, key),
        };
        let at_device = device.connect(([127, 0, 0, 1], 47_999).into(), connect).unwrap();
        let from = ([127, 0, 0, 1], port).into();
        let now = Instant::ZERO;
        let mut line = Self { now, pc, device, at_device, from, head: [0; 4], apart: 0 };
        let (mut there, mut here) = (false, false);
        for _ in 0..100 {
            line.exchange();
            while let Some(event) = line.pc.poll_event() {
                if let ControlHostEvent::Connected { id, .. } = event {
                    line.pc.configure_peer(id, config(ControlPeerRole::Server, key)).unwrap();
                    there = true;
                }
            }
            while let Some(event) = line.device.poll_event() {
                here |= matches!(event, ControlHostEvent::Connected { .. });
            }
        }
        assert!(there && here, "the device is not connected");
        line
    }

    /// Ten milliseconds, with everything said arriving.
    fn exchange(&mut self) {
        while let Some(sent) = self.device.poll_transmit() {
            // One with the time, as reliable packets have it.
            if sent.data[0] & 0x80 != 0 {
                self.head.copy_from_slice(&sent.data[..4]);
            }
            self.arrives(&sent.data);
        }
        while let Some(sent) = self.pc.poll_transmit() {
            let source = ([127, 0, 0, 1], 47_999).into();
            self.device.handle_receive(self.now, Receive { source, data: &sent.data }).unwrap();
        }
        self.now += Duration::from_millis(10);
        self.device.handle_timeout(self.now).unwrap();
        self.pc.handle_timeout(self.now).unwrap();
    }

    fn arrives(&mut self, data: &[u8]) {
        self.pc.handle_receive(self.now, Receive { source: self.from, data }).unwrap();
    }

    /// The next packet of the device, sealed and numbered, which the PC
    /// does not get.
    fn taken(&mut self) -> Vec<u8> {
        while self.device.poll_transmit().is_some() {}
        self.device
            .send(self.at_device, EnetChannel(1), PacketKind::Reliable, ControlPacket::RequestIdr)
            .unwrap();
        let mut found = None;
        while let Some(sent) = self.device.poll_transmit() {
            found = found.or_else(|| payload(&sent.data).map(<[u8]>::to_vec));
        }
        found.expect("the device sent its packet")
    }

    /// Puts `sealed` into the connection, new to ENet, and says how many
    /// packets the PC took of it.
    fn put(&mut self, sealed: &[u8]) -> usize {
        self.apart += 1;
        let mut datagram = self.head.to_vec();
        datagram.extend([0x86, APART]);
        datagram.extend(self.apart.to_be_bytes());
        datagram.extend((sealed.len() as u16).to_be_bytes());
        datagram.extend(sealed);
        self.arrives(&datagram);
        let mut took = 0;
        while let Some(event) = self.pc.poll_event() {
            took += usize::from(matches!(event, ControlHostEvent::Receive { .. }));
        }
        took
    }
}

#[test]
fn a_packet_is_taken_once() {
    let mut line = Line::new(KEY);
    let packet = line.taken();
    assert_eq!(line.put(&packet), 1);
    assert_eq!(line.put(&packet), 0);
    assert_eq!(line.put(&packet), 0);
}

#[test]
fn a_packet_that_comes_again_much_later_is_not_taken() {
    let mut line = Line::new(KEY);
    let first = line.taken();
    assert_eq!(line.put(&first), 1);
    for _ in 0..500 {
        let packet = line.taken();
        assert_eq!(line.put(&packet), 1);
    }
    assert_eq!(line.put(&first), 0);
}

#[test]
fn packets_that_overtake_each_other_are_all_taken() {
    let mut line = Line::new(KEY);
    let mut packets: Vec<_> = (0..300).map(|_| line.taken()).collect();
    // The first comes last, as one that was lost and is sent again.
    packets.reverse();
    packets.swap(3, 200);
    for packet in &packets {
        assert_eq!(line.put(packet), 1);
    }
    for packet in &packets {
        assert_eq!(line.put(packet), 0);
    }
}

#[test]
fn a_packet_that_does_not_open_counts_for_nothing() {
    let mut line = Line::new(KEY);
    let packet = line.taken();
    // The same, with the highest number there is, and then its own.
    let mut forged = packet.clone();
    forged[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(line.put(&forged), 0);
    let mut forged = packet.clone();
    *forged.last_mut().unwrap() ^= 1;
    assert_eq!(line.put(&forged), 0);
    assert_eq!(line.put(&packet), 1);
    let next = line.taken();
    assert_eq!(line.put(&next), 1);
}

#[test]
fn the_numbers_go_with_the_key_and_not_with_the_connection() {
    let mut line = Line::new(KEY);
    let packets: Vec<_> = (0..3).map(|_| line.taken()).collect();
    for packet in &packets {
        assert_eq!(line.put(packet), 1);
    }
    line.device.disconnect_now(line.at_device, 0).unwrap();
    for _ in 0..5 {
        line.exchange();
    }
    let left = std::iter::from_fn(|| line.pc.poll_event())
        .any(|event| matches!(event, ControlHostEvent::Disconnected { .. }));
    assert!(left, "the PC did not see the device leave");

    // Another connection to the same PC, with the same key.
    let mut line = Line::to(line.pc, KEY, 40_001);
    for packet in &packets {
        assert_eq!(line.put(packet), 0);
    }
}

#[test]
fn another_key_starts_from_zero() {
    let mut line = Line::new(KEY);
    let packet = line.taken();
    assert_eq!(line.put(&packet), 1);
    line.device.disconnect_now(line.at_device, 0).unwrap();
    for _ in 0..5 {
        line.exchange();
    }
    let mut line = Line::to(line.pc, AesKey([8; 16]), 40_001);
    let packet = line.taken();
    assert_eq!(line.put(&packet), 1);
}
