//! Sound for more than two speakers: how it is laid out, and how it is
//! carried in Opus.
//!
//! A packet of surround sound holds several Opus streams, pairs of speakers
//! first and single ones after, each but the last written with its own
//! length inside it (RFC 6716, appendix B). A host says which streams it
//! makes in `surround-params`, and both hosts and clients of GameStream
//! count the speakers in the order Windows keeps them: front left and
//! right, centre, bass, back left and right, side left and right.

use leto_core::engine::SoundLayout;
use opus_decoder::OpusDecoder;
use opus_rs::{
    Application, OpusDecoder as FastDecoder, OpusEncoder, multistream::split_self_delimited,
};

use crate::{Error, PLAYED_RATE};

/// How many packets of sound a host sends a second: each lasts five
/// milliseconds.
const PACKETS: usize = 200;

/// How loud a speaker comes out of others that take its place.
const SHARED: f32 = 0.707;
/// The same for the speakers behind and beside, brought to the front.
const BEHIND: f32 = 0.5;

/// How the sound of a stream is encoded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SoundCoding {
    pub layout: SoundLayout,
    /// Every speaker has an Opus stream of its own, with more bits. Only
    /// surround sound comes that way.
    pub high: bool,
}

/// One Opus stream of a packet: the channels it carries, and the bytes of
/// the packet it fills, its own length with it.
struct Part {
    channels: &'static [usize],
    bytes: usize,
}

const fn part(channels: &'static [usize], bytes: usize) -> Part {
    Part { channels, bytes }
}

/// Stereo at 96 kbit/s, as Sunshine and Apollo send it.
const STEREO: [Part; 1] = [part(&[0, 1], 60)];
/// 256 kbit/s, as theirs. The speakers that play the same scene are coded
/// together: left with right, never the centre with the bass.
const FIVE: [Part; 4] = [part(&[0, 1], 60), part(&[4, 5], 48), part(&[2], 36), part(&[3], 16)];
/// 448 kbit/s.
const SEVEN: [Part; 5] =
    [part(&[0, 1], 76), part(&[4, 5], 60), part(&[6, 7], 60), part(&[2], 60), part(&[3], 24)];
/// 256 kbit/s for each speaker, as theirs.
const EACH: [Part; 8] = [
    part(&[0], 160),
    part(&[1], 160),
    part(&[2], 160),
    part(&[3], 160),
    part(&[4], 160),
    part(&[5], 160),
    part(&[6], 160),
    part(&[7], 160),
];

impl SoundCoding {
    pub const STEREO: Self = Self { layout: SoundLayout::Stereo, high: false };

    /// All the ways a host sends its sound, in the order Sunshine offers
    /// them: a client takes the first of a layout as the ordinary one, and
    /// the second as the one of high quality.
    pub const OFFERED: [Self; 6] = [
        Self::STEREO,
        Self::STEREO,
        Self { layout: SoundLayout::Surround51, high: false },
        Self { layout: SoundLayout::Surround51, high: true },
        Self { layout: SoundLayout::Surround71, high: false },
        Self { layout: SoundLayout::Surround71, high: true },
    ];

    fn parts(self) -> &'static [Part] {
        match (self.layout, self.high) {
            (SoundLayout::Stereo, _) => &STEREO,
            (SoundLayout::Surround51, false) => &FIVE,
            (SoundLayout::Surround71, false) => &SEVEN,
            (layout, true) => &EACH[..layout.channels()],
        }
    }

    /// The size of every packet, in bytes: all the same, since the recovery
    /// packets are computed over equal lengths.
    pub fn packet_bytes(self) -> usize {
        self.parts().iter().map(|part| part.bytes).sum()
    }

    /// What a host writes after `surround-params=`: how many channels,
    /// streams and pairs, then where each speaker is among the channels
    /// that come out of the streams.
    ///
    /// NVIDIA's hosts wrote the bass last in the ordinary quality, and every
    /// client puts it back behind the centre: it is written last here too.
    pub fn parameters(self) -> String {
        let parts = self.parts();
        let coupled = parts.iter().filter(|part| part.channels.len() == 2).count();
        let mut places: Vec<usize> = (0..self.layout.channels())
            .map(|channel| {
                let mut carried = parts.iter().flat_map(|part| part.channels);
                carried.position(|carried| *carried == channel).expect("every channel is carried")
            })
            .collect();
        if self.layout != SoundLayout::Stereo && !self.high {
            places[3..].rotate_left(1);
        }
        let mut written = format!("{}{}{coupled}", self.layout.channels(), parts.len());
        places.iter().for_each(|place| written.push_str(&place.to_string()));
        written
    }
}

/// An Opus encoder for the sound of a PC: low delay and a steady size, as
/// a host encodes it.
pub struct SoundEncoder {
    coding: SoundCoding,
    /// One for each part of the packet.
    encoders: Vec<OpusEncoder>,
    /// The channels of one part, and that part encoded.
    taken: Vec<f32>,
    part: Vec<u8>,
    packet: Vec<u8>,
    /// The loudest sample of the last packet.
    loudest: f32,
}

impl SoundEncoder {
    /// Samples of each channel in one packet.
    pub const SAMPLES: usize = PLAYED_RATE as usize / PACKETS;

    pub fn new(coding: SoundCoding) -> Result<Self, Error> {
        let last = coding.parts().len() - 1;
        let encoders = coding.parts().iter().enumerate().map(|(index, part)| {
            let mut encoder = OpusEncoder::new(
                PLAYED_RATE as i32,
                part.channels.len(),
                Application::RestrictedLowDelay,
            )
            .map_err(|error| Error::Speaker(error.to_owned()))?;
            // Each but the last also carries its length, in one byte.
            let bytes = part.bytes - usize::from(index != last);
            encoder.bitrate_bps = (bytes * 8 * PACKETS) as i32;
            encoder.use_cbr = true;
            Ok(encoder)
        });
        Ok(Self {
            coding,
            encoders: encoders.collect::<Result<_, Error>>()?,
            taken: Vec::new(),
            part: Vec::new(),
            packet: Vec::with_capacity(coding.packet_bytes()),
            loudest: 0.0,
        })
    }

    /// Encodes [`Self::SAMPLES`] of every channel, interleaved, as one
    /// packet of [`SoundCoding::packet_bytes`].
    pub fn encode(&mut self, sound: &[f32]) -> Result<&[u8], Error> {
        let channels = self.coding.layout.channels();
        if sound.len() != Self::SAMPLES * channels {
            return Err(Error::Speaker(format!("{} samples are not a packet", sound.len())));
        }
        self.loudest = sound.iter().fold(0.0, |loudest, sample| loudest.max(sample.abs()));
        let parts = self.coding.parts();
        self.packet.clear();
        for (index, (part, encoder)) in parts.iter().zip(&mut self.encoders).enumerate() {
            self.taken.clear();
            for moment in sound.chunks_exact(channels) {
                self.taken.extend(part.channels.iter().map(|channel| moment[*channel]));
            }
            self.part.resize(part.bytes.max(2), 0);
            let length = encoder
                .encode(&self.taken, Self::SAMPLES, &mut self.part)
                .map_err(|error| Error::Speaker(error.to_owned()))?;
            let encoded = &self.part[..length];
            if index + 1 == parts.len() {
                self.packet.extend_from_slice(encoded);
            } else {
                delimit(encoded, &mut self.packet)?;
            }
        }
        if self.packet.len() != self.coding.packet_bytes() {
            return Err(Error::Speaker(format!(
                "a packet of sound has {} bytes and not {}",
                self.packet.len(),
                self.coding.packet_bytes()
            )));
        }
        Ok(&self.packet)
    }

    /// How loud the last packet gets, on whichever speaker, of 1. Silence
    /// is as many bytes as music: the packet itself does not say.
    pub fn loudest(&self) -> f32 {
        self.loudest
    }
}

/// Writes the Opus packet `encoded` after `packet` with its length inside
/// it: one byte, after the one that says what the packet is.
fn delimit(encoded: &[u8], packet: &mut Vec<u8>) -> Result<(), Error> {
    match encoded {
        // One frame, up to the length one byte tells.
        [first, frame @ ..] if first & 3 == 0 && frame.len() < 252 => {
            packet.extend([*first, frame.len() as u8]);
            packet.extend_from_slice(frame);
            Ok(())
        }
        _ => Err(Error::Speaker("the sound was not encoded as one frame".to_owned())),
    }
}

/// Decodes packets that hold several Opus streams.
///
/// `opus-decoder` has a decoder for them, which looks for the length of
/// each stream before it instead of inside it, where RFC 6716 and libopus
/// have it: no packet of a real host decodes there.
pub(crate) struct StreamsDecoder {
    decoders: Vec<Stream>,
    /// For each channel that comes out, the stream it is in and its place
    /// there.
    places: Vec<(usize, usize)>,
    scratch: Vec<u8>,
    decoded: Vec<f32>,
    /// Samples of each channel in the packet before.
    before: usize,
}

/// The decoder of one stream. Both were held against libopus 1.4 on the
/// packets hosts send. `opus-rs` gives what it gives, twenty times as fast
/// as `opus-decoder`, except in pairs under 90 kbit/s, where one packet in a
/// thousand comes out wrong, at the start of a sudden sound: it decodes
/// single channels only.
enum Stream {
    Pair(Box<OpusDecoder>),
    Single(Box<FastDecoder>),
}

impl Stream {
    fn new(sample_rate: u32, pair: bool) -> Result<Self, Error> {
        if pair {
            OpusDecoder::new(sample_rate, 2)
                .map(|decoder| Self::Pair(Box::new(decoder)))
                .map_err(|error| Error::Sound(error.to_string()))
        } else {
            FastDecoder::new(sample_rate as i32, 1)
                .map(|decoder| Self::Single(Box::new(decoder)))
                .map_err(|error| Error::Sound(error.to_owned()))
        }
    }

    const fn channels(&self) -> usize {
        match self {
            Self::Pair(_) => 2,
            Self::Single(_) => 1,
        }
    }

    /// Decodes `packet` into `out`: how many samples of each channel. One
    /// that holds no sound lasts as long as the one `before`.
    fn decode(&mut self, packet: &[u8], out: &mut [f32], before: usize) -> Result<usize, Error> {
        match self {
            Self::Pair(decoder) => decoder
                .decode_float(packet, out, false)
                .map_err(|error| Error::Sound(error.to_string())),
            Self::Single(decoder) => {
                let room = if packet.len() < 2 { before.min(out.len()) } else { out.len() };
                decoder
                    .decode(packet, room, &mut out[..room])
                    .map_err(|error| Error::Sound(error.to_owned()))
            }
        }
    }
}

impl StreamsDecoder {
    /// For `streams` streams, the first `coupled` of them pairs. `mapping`
    /// says which of the channels they give is each of those that come out.
    pub fn new(
        sample_rate: u32,
        streams: usize,
        coupled: usize,
        mapping: &[u8],
    ) -> Result<Self, Error> {
        if streams == 0 || coupled > streams {
            return Err(Error::Sound(format!("{coupled} pairs among {streams} streams")));
        }
        let places = mapping.iter().map(|place| {
            let place = usize::from(*place);
            let found =
                if place < coupled * 2 { (place / 2, place % 2) } else { (place - coupled, 0) };
            if found.0 < streams {
                Ok(found)
            } else {
                Err(Error::Sound(format!("{streams} streams have no channel {place}")))
            }
        });
        let decoders = (0..streams).map(|stream| Stream::new(sample_rate, stream < coupled));
        Ok(Self {
            places: places.collect::<Result<_, _>>()?,
            decoders: decoders.collect::<Result<_, _>>()?,
            scratch: Vec::new(),
            decoded: Vec::new(),
            before: SoundEncoder::SAMPLES,
        })
    }

    /// Decodes one packet into `out`, interleaved, and says how many
    /// samples of each channel there are.
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize, Error> {
        let channels = self.places.len();
        let last = self.decoders.len() - 1;
        // Room for the two channels of a stream, as long as `out` has.
        self.decoded.resize(out.len() / channels.max(1) * 2, 0.0);
        let mut rest = packet;
        let mut length = None;
        for (stream, decoder) in self.decoders.iter_mut().enumerate() {
            let one = if stream == last {
                rest
            } else {
                let (one, used) = split_self_delimited(rest, &mut self.scratch)
                    .map_err(|error| Error::Sound(error.to_owned()))?;
                rest = &rest[used..];
                one
            };
            if one.is_empty() {
                return Err(Error::Sound("a packet of sound is cut short".to_owned()));
            }
            let samples = decoder.decode(one, &mut self.decoded, self.before)?;
            if *length.get_or_insert(samples) != samples {
                return Err(Error::Sound("the speakers do not play as long".to_owned()));
            }
            for (channel, (_, within)) in
                self.places.iter().enumerate().filter(|(_, place)| place.0 == stream)
            {
                let from = self.decoded.iter().skip(*within).step_by(decoder.channels());
                let to = out.iter_mut().skip(channel).step_by(channels);
                to.zip(from).take(samples).for_each(|(to, from)| *to = *from);
            }
        }
        if let Some(samples) = length {
            self.before = samples;
        }
        Ok(length.unwrap_or(0))
    }
}

/// One moment of sound with a channel for each of `from`, for the speakers
/// of `to`, both in the order Windows keeps them.
///
/// Nothing is lost but the bass channel, which every mix down to two leaves
/// out, and nothing is made up: speakers the sound has nothing for stay
/// silent. Four channels are read as front and centre and bass, like the
/// first four of more.
pub(crate) fn arrange(from: &[f32], to: &mut [f32]) {
    to.fill(0.0);
    match (from, &mut *to) {
        ([], _) | (_, []) => {}
        (from, to) if from.len() == to.len() => to.copy_from_slice(from),
        ([one], [left, right, ..]) => (*left, *right) = (*one, *one),
        (_, [one]) => {
            let [left, right] = sides(from);
            *one = (left + right) / 2.0;
        }
        (from, [left, right, rest @ ..]) if rest.len() < 4 => {
            [*left, *right] = sides(from);
        }
        // Six speakers take what plays beside with what plays behind.
        ([front @ .., back_left, back_right, side_left, side_right], to)
            if front.len() == 4 && to.len() < 8 =>
        {
            to[..4].copy_from_slice(front);
            to[4] = (back_left + side_left) * SHARED;
            to[5] = (back_right + side_right) * SHARED;
        }
        (from, to) => to.iter_mut().zip(from).for_each(|(to, from)| *to = *from),
    }
}

/// Left and right of one moment. One channel goes to both sides. Of more
/// than two the centre goes to both sides and the others to their own,
/// softer. The bass channel is left out, as every mix down to two does.
fn sides(moment: &[f32]) -> [f32; 2] {
    match moment {
        [] => [0.0; 2],
        [one] => [*one; 2],
        [left, right, rest @ ..] => {
            let (mut left, mut right) = (*left, *right);
            for (index, sample) in rest.iter().enumerate() {
                match index {
                    0 => {
                        left += sample * SHARED;
                        right += sample * SHARED;
                    }
                    1 => {}
                    index if index % 2 == 0 => left += sample * BEHIND,
                    _ => right += sample * BEHIND,
                }
            }
            [left, right]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SoundDecoder;

    /// What a client makes of `parameters`: the streams, the pairs, and
    /// where each speaker is, the bass of an ordinary one put back.
    fn read(parameters: &str, high: bool) -> (usize, usize, usize, Vec<u8>) {
        let digits: Vec<u8> = parameters.bytes().map(|digit| digit - b'0').collect();
        let mut mapping = digits[3..].to_vec();
        if mapping.len() > 2 && !high {
            mapping[3..].rotate_right(1);
        }
        (digits[0].into(), digits[1].into(), digits[2].into(), mapping)
    }

    #[test]
    fn what_a_host_offers_is_written_as_every_client_reads_it() {
        let written: Vec<String> =
            SoundCoding::OFFERED.iter().map(|coding| coding.parameters()).collect();
        // The first four as GeForce Experience and Sunshine write them.
        assert_eq!(
            written,
            ["21101", "21101", "642014235", "660012345", "85301623457", "88001234567"]
        );
    }

    #[test]
    fn every_packet_has_the_size_its_bit_rate_says() {
        let sizes: Vec<usize> =
            SoundCoding::OFFERED[1..].iter().map(|coding| coding.packet_bytes()).collect();
        assert_eq!(sizes, [60, 160, 960, 280, 1280]);
    }

    #[test]
    fn each_speaker_plays_what_was_meant_for_it_alone() {
        for coding in SoundCoding::OFFERED.into_iter().skip(1) {
            let (channels, streams, coupled, mapping) = read(&coding.parameters(), coding.high);
            for speaker in 0..channels {
                let mut encoder = SoundEncoder::new(coding).expect("an encoder");
                let mut decoder = SoundDecoder::new(48_000, channels, streams, coupled, &mapping)
                    .expect("a decoder");
                let mut power = vec![0.0f32; channels];
                for packet in 0..60 {
                    let mut sound = vec![0.0; SoundEncoder::SAMPLES * channels];
                    for (index, moment) in sound.chunks_exact_mut(channels).enumerate() {
                        let time = (packet * SoundEncoder::SAMPLES + index) as f32 / 48_000.0;
                        // Low enough for the bass, and at half volume.
                        moment[speaker] = 0.5 * (time * 200.0 * std::f32::consts::TAU).sin();
                    }
                    let encoded = encoder.encode(&sound).expect("a packet").to_vec();
                    assert_eq!(encoded.len(), coding.packet_bytes());
                    let decoded = decoder.decode(&encoded).expect("it decodes");
                    assert_eq!(decoded.len(), sound.len());
                    if packet >= 20 {
                        for moment in decoded.chunks_exact(channels) {
                            power.iter_mut().zip(moment).for_each(|(sum, one)| *sum += one * one);
                        }
                    }
                }
                let loud: Vec<f32> = power
                    .iter()
                    .map(|sum| (sum / (40 * SoundEncoder::SAMPLES) as f32).sqrt())
                    .collect();
                for (channel, loud) in loud.iter().enumerate() {
                    if channel == speaker {
                        assert!((loud - 0.3536).abs() < 0.04, "{coding:?}, {speaker}: {loud}");
                    } else {
                        assert!(*loud < 0.02, "{coding:?}, {speaker} heard on {channel}: {loud}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_packet_cut_short_is_an_error() {
        let coding = SoundCoding { layout: SoundLayout::Surround51, high: false };
        let mut encoder = SoundEncoder::new(coding).expect("an encoder");
        let packet = encoder.encode(&[0.0; SoundEncoder::SAMPLES * 6]).expect("a packet").to_vec();
        let mut decoder =
            SoundDecoder::new(48_000, 6, 4, 2, &[0, 1, 4, 5, 2, 3]).expect("a decoder");
        for length in [0, 1, 40, 60, 100] {
            assert!(decoder.decode(&packet[..length]).is_err(), "{length} bytes");
        }
        assert!(decoder.decode(&packet).is_ok());
    }

    #[test]
    fn streams_that_do_not_hold_the_speakers_are_refused() {
        assert!(SoundDecoder::new(48_000, 6, 4, 2, &[0, 1, 2, 3, 4, 6]).is_err());
        assert!(SoundDecoder::new(48_000, 2, 0, 0, &[0, 1]).is_err());
        assert!(SoundDecoder::new(48_000, 2, 1, 2, &[0, 1]).is_err());
    }

    fn arranged(from: &[f32], speakers: usize) -> Vec<f32> {
        let mut to = vec![9.0; speakers];
        arrange(from, &mut to);
        to
    }

    #[test]
    fn sound_finds_its_place_on_the_speakers_there_are() {
        let six = [0.1, 0.2, 0.1, 0.9, 0.2, 0.4];
        let eight = [0.1, 0.2, 0.1, 0.9, 0.2, 0.4, 0.1, 0.3];
        assert_eq!(arranged(&six, 6), six);
        assert_eq!(arranged(&eight, 8), eight);
        // Fewer channels than speakers: the others stay silent.
        assert_eq!(arranged(&[0.1, 0.2], 6), [0.1, 0.2, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(arranged(&six, 8), [0.1, 0.2, 0.1, 0.9, 0.2, 0.4, 0.0, 0.0]);
        // One channel on both sides, and two on one speaker.
        assert_eq!(arranged(&[0.25], 2), [0.25, 0.25]);
        assert_eq!(arranged(&[0.25, 0.75], 1), [0.5]);
        // Behind and beside together.
        let close = |made: Vec<f32>, wanted: &[f32]| {
            assert_eq!(made.len(), wanted.len());
            let near = made.iter().zip(wanted).all(|(made, wanted)| (made - wanted).abs() < 1e-4);
            assert!(near, "{made:?} and not {wanted:?}");
        };
        close(arranged(&eight, 6), &[0.1, 0.2, 0.1, 0.9, 0.2121, 0.4949]);
        // All of it on two, without the bass.
        close(arranged(&six, 2), &[0.2707, 0.4707]);
        close(arranged(&eight, 2), &[0.3207, 0.6207]);
    }
}
