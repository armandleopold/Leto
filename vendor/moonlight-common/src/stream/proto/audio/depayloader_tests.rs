use std::{sync::Arc, time::Duration};

use bytes::Bytes;

use crate::{
    crypto::disabled::DisabledCryptoBackend,
    stream::{
        audio::AudioFrame,
        proto::audio::{
            depayloader::{AudioDepayloader, AudioDepayloaderConfig},
            payloader::{AudioPayloader, AudioPayloaderConfig},
        },
    },
};

#[test]
fn nofec() {
    let first_data = &[0, 1, 2, 3];
    let second_data = &[4, 5, 6, 7];
    let third_data = &[8, 9, 10, 11];
    let fourth_data = &[12, 13, 14, 15];

    // Create Payloader
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            encryption: None,
            fec: false,
            frame_len: 4,
        },
        Arc::new(DisabledCryptoBackend),
    );
    payloader
        .push_frame(Duration::from_millis(0), first_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(5), second_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(10), third_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(15), fourth_data)
        .unwrap();

    // -- Test Depayloader
    // Create Depayloader
    let mut depayloader = AudioDepayloader::new(
        AudioDepayloaderConfig {
            encryption: None,
            fec: false,
        },
        Arc::new(DisabledCryptoBackend),
    );

    // Handle packets
    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(0),
            buffer: Bytes::copy_from_slice(first_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(5),
            buffer: Bytes::copy_from_slice(second_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(10),
            buffer: Bytes::copy_from_slice(third_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(15),
            buffer: Bytes::copy_from_slice(fourth_data),
        })
    );
}

#[test]
fn nofec_reorder() {
    let first_data = &[0, 1, 2, 3];
    let second_data = &[4, 5, 6, 7];
    let third_data = &[8, 9, 10, 11];
    let fourth_data = &[12, 13, 14, 15];

    // Create Payloader
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            encryption: None,
            fec: false,
            frame_len: 4,
        },
        Arc::new(DisabledCryptoBackend),
    );
    payloader
        .push_frame(Duration::from_millis(0), first_data)
        .unwrap();
    let first_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(5), second_data)
        .unwrap();
    let second_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(10), third_data)
        .unwrap();
    let third_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(15), fourth_data)
        .unwrap();
    let fourth_packet = payloader.poll_packet().unwrap();

    // -- Test Depayloader
    // Create Depayloader
    let mut depayloader = AudioDepayloader::new(
        AudioDepayloaderConfig {
            encryption: None,
            fec: false,
        },
        Arc::new(DisabledCryptoBackend),
    );

    // Handle packets
    depayloader.handle_packet(&fourth_packet).unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.handle_packet(&second_packet).unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.handle_packet(&first_packet).unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(0),
            buffer: Bytes::copy_from_slice(first_data),
        })
    );
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(5),
            buffer: Bytes::copy_from_slice(second_data),
        })
    );
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.handle_packet(&third_packet).unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(10),
            buffer: Bytes::copy_from_slice(third_data),
        })
    );
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(15),
            buffer: Bytes::copy_from_slice(fourth_data),
        })
    );
    assert_eq!(depayloader.poll_frame().unwrap(), None);
}

#[test]
fn nofec_loss_norecover() {
    let first_data = &[0, 1, 2, 3];
    let second_data = &[4, 5, 6, 7];
    let third_data = &[8, 9, 10, 11];
    let fourth_data = &[12, 13, 14, 15];
    let fifth_data = &[8, 9, 10, 11];

    // Create Payloader
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            encryption: None,
            fec: false,
            frame_len: 4,
        },
        Arc::new(DisabledCryptoBackend),
    );
    payloader
        .push_frame(Duration::from_millis(0), first_data)
        .unwrap();
    let first_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(5), second_data)
        .unwrap();
    let second_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(10), third_data)
        .unwrap();
    let _third_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(15), fourth_data)
        .unwrap();
    let fourth_packet = payloader.poll_packet().unwrap();
    payloader
        .push_frame(Duration::from_millis(20), fifth_data)
        .unwrap();
    let fifth_packet = payloader.poll_packet().unwrap();

    // -- Test Depayloader
    // Create Depayloader
    let mut depayloader = AudioDepayloader::new(
        AudioDepayloaderConfig {
            encryption: None,
            fec: false,
        },
        Arc::new(DisabledCryptoBackend),
    );

    depayloader.handle_packet(&fourth_packet).unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.handle_packet(&second_packet).unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.handle_packet(&first_packet).unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(0),
            buffer: Bytes::copy_from_slice(first_data),
        })
    );
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(5),
            buffer: Bytes::copy_from_slice(second_data),
        })
    );
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.try_skip_samples().unwrap();

    depayloader.handle_packet(&fourth_packet).unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(15),
            buffer: Bytes::copy_from_slice(fourth_data),
        })
    );
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader.handle_packet(&fifth_packet).unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(20),
            buffer: Bytes::copy_from_slice(fifth_data),
        })
    );
    assert_eq!(depayloader.poll_frame().unwrap(), None);
}

#[test]
fn fec() {
    let first_data = &[0, 1, 2, 3];
    let second_data = &[4, 5, 6, 7];
    let third_data = &[8, 9, 10, 11];
    let fourth_data = &[12, 13, 14, 15];

    // Create Payloader
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            encryption: None,
            fec: true,
            frame_len: 4,
        },
        Arc::new(DisabledCryptoBackend),
    );
    payloader
        .push_frame(Duration::from_millis(0), first_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(5), second_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(10), third_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(15), fourth_data)
        .unwrap();

    // -- Test Depayloader
    // Create Depayloader
    let mut depayloader = AudioDepayloader::new(
        AudioDepayloaderConfig {
            encryption: None,
            fec: false,
        },
        Arc::new(DisabledCryptoBackend),
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(0),
            buffer: Bytes::copy_from_slice(first_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(5),
            buffer: Bytes::copy_from_slice(second_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(10),
            buffer: Bytes::copy_from_slice(third_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(15),
            buffer: Bytes::copy_from_slice(fourth_data),
        })
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);
}

#[test]
fn fec_loss_recover() {
    let first_data = &[0, 1, 2, 3];
    let second_data = &[4, 5, 6, 7];
    let third_data = &[8, 9, 10, 11];
    let fourth_data = &[12, 13, 14, 15];

    // Create Payloader
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            encryption: None,
            fec: true,
            frame_len: 4,
        },
        Arc::new(DisabledCryptoBackend),
    );
    payloader
        .push_frame(Duration::from_millis(0), first_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(5), second_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(10), third_data)
        .unwrap();
    payloader
        .push_frame(Duration::from_millis(15), fourth_data)
        .unwrap();

    // -- Test Depayloader
    // Create Depayloader
    let mut depayloader = AudioDepayloader::new(
        AudioDepayloaderConfig {
            encryption: None,
            fec: true,
        },
        Arc::new(DisabledCryptoBackend),
    );

    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(0),
            buffer: Bytes::copy_from_slice(first_data),
        })
    );

    // drop the second packet
    payloader.poll_packet().unwrap();

    // third
    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    // fourth
    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(depayloader.poll_frame().unwrap(), None);

    // fifth
    // reconstruct the loss with fec
    depayloader
        .handle_packet(&payloader.poll_packet().unwrap())
        .unwrap();
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(5),
            buffer: Bytes::copy_from_slice(second_data),
        })
    );
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(10),
            buffer: Bytes::copy_from_slice(third_data),
        })
    );
    assert_eq!(
        depayloader.poll_frame().unwrap(),
        Some(AudioFrame {
            timestamp: Duration::from_millis(15),
            buffer: Bytes::copy_from_slice(fourth_data),
        })
    );
    assert_eq!(depayloader.poll_frame().unwrap(), None);
}

// Leto: sequence numbers are sixteen bits and start again from zero after
// 65536 packets, five and a half minutes of sound at 5 ms a packet. The
// tests below cross that point, as moonlight-common-c's `isBefore16` does.

/// The packets, recovery packets included, that a host sends for the
/// frames from the first to the 65616th, 80 past the wrap. Each frame holds
/// its own number, so that what comes out says which it was.
fn packets_past_the_wrap() -> Vec<(u32, Bytes)> {
    let mut payloader = AudioPayloader::new(
        AudioPayloaderConfig {
            encryption: None,
            fec: true,
            frame_len: 4,
        },
        Arc::new(DisabledCryptoBackend),
    );
    let mut packets = Vec::new();
    for number in 0..65616u32 {
        payloader
            .push_frame(
                Duration::from_millis(5 * u64::from(number)),
                &number.to_be_bytes(),
            )
            .unwrap();
        while let Some(packet) = payloader.poll_packet() {
            packets.push((number, Bytes::copy_from_slice(&packet)));
        }
    }
    packets
}

fn number(frame: &AudioFrame<Bytes>) -> u32 {
    u32::from_be_bytes(frame.buffer[..4].try_into().unwrap())
}

/// Hands every frame that comes out to `out`, as the stream does after a
/// packet arrives or a while without one (`handle_timeout`), which looks
/// for a packet to skip to when frames are late.
fn drain(depayloader: &mut AudioDepayloader, skip: bool, out: &mut Vec<u32>) {
    if skip {
        depayloader.try_skip_samples().unwrap();
    }
    while let Some(frame) = depayloader.poll_frame().unwrap() {
        out.push(number(&frame));
    }
}

fn new_depayloader() -> AudioDepayloader {
    AudioDepayloader::new(
        AudioDepayloaderConfig {
            encryption: None,
            fec: true,
        },
        Arc::new(DisabledCryptoBackend),
    )
}

/// Feeds every packet that `lost` keeps, and gives what came out.
fn received(lost: impl Fn(u32, &[u8]) -> bool, skip: bool) -> (AudioDepayloader, Vec<u32>) {
    let mut depayloader = new_depayloader();
    let mut out = Vec::new();
    for (number, packet) in &packets_past_the_wrap() {
        if !lost(*number, packet) {
            depayloader.handle_packet(packet).unwrap();
            drain(&mut depayloader, skip, &mut out);
        }
    }
    (depayloader, out)
}

#[test]
fn silence_after_the_wrap_plays_nothing_old_again() {
    let (mut depayloader, mut out) = received(|_, _| false, true);
    let expected: Vec<u32> = (0..65616).collect();
    assert_eq!(out, expected);

    // The PC plays nothing: no packet comes, and the stream looks for one
    // it could skip to, again and again.
    for _ in 0..10 {
        drain(&mut depayloader, true, &mut out);
    }
    assert_eq!(
        out.len(),
        expected.len(),
        "nothing from before the wrap plays again"
    );
}

#[test]
fn a_packet_lost_just_before_the_wrap_does_not_stop_the_sound() {
    // The last data packet before the wrap, and its block's recovery
    // packets, are lost: it cannot be recovered, and the sound skips it.
    let (_, out) = received(|number, _| number == 65535, true);
    let expected: Vec<u32> = (0..65535).chain(65536..65616).collect();
    assert_eq!(out, expected);
}

#[test]
fn a_packet_lost_across_the_wrap_is_recovered() {
    // The first data packet after the wrap is lost; its block's recovery
    // packets bring it back.
    let (_, out) = received(|number, packet| number == 65536 && packet[1] == 97, false);
    assert_eq!(out, (0..65616).collect::<Vec<_>>());
}
