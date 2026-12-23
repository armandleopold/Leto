//! What this PC plays, captured and encoded for a device that listens.
//!
//! This is the other side of [`crate::SoundDecoder`]: the sound of a shared
//! PC. Windows hands a program what a sound output plays, as it plays it
//! ("loopback"), which is how Sunshine and Apollo capture it too. An output
//! plays whatever it is built for: often 48 kHz, sometimes 44.1 kHz, two
//! channels or eight. This brings it to two channels at 48 kHz, cuts it
//! into packets and encodes each with Opus, at a steady size.
//!
//! An output that plays nothing hands nothing over, and a device that gets
//! nothing cannot tell silence from a lost PC: silence is sent then. Sound
//! and silence go through the same encoder: Opus carries over from one
//! packet to the next, and a packet from another encoder is heard as a
//! click wherever the two meet.
//!
//! A PC that plays on the virtual cable of a device's microphone would send
//! the device its own voice back: it plays elsewhere for as long as the
//! stream lasts (`sink`).
//!
//! Only Windows hands over what it plays for now.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::Duration,
};

use cpal::{
    ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    traits::{DeviceTrait, StreamTrait},
};
use opus_rs::{Application, OpusEncoder};

use crate::{Error, cable, endpoints, sink};

/// The rate a device takes the sound of a PC at, in samples a second.
pub const PLAYED_RATE: u32 = 48_000;

/// No Opus packet is longer than this.
const LARGEST_PACKET: usize = 1500;

/// Pieces of sound that wait for whoever sends them, at most. More than that and
/// nobody is taking them: the newest are dropped.
const WAITING: usize = 64;

/// How long an output that plays may stay without handing anything over
/// before silence is sent in its place: Windows hands sound over a hundredth
/// of a second at a time, not always on time.
const QUIET_AFTER: Duration = Duration::from_millis(30);

/// Brings what an output plays to two channels at 48 kHz, cut into pieces
/// of the same length.
struct Mixer {
    channels: usize,
    /// How far the capture advances for each sample at 48 kHz.
    step: f64,
    /// Where the next sample at 48 kHz falls, counted in captured samples
    /// from `before`.
    position: f64,
    /// The last captured moment of the call before, left and right.
    before: [f32; 2],
    /// Samples at 48 kHz, left and right in turn, that do not fill a piece
    /// yet.
    waiting: Vec<f32>,
    /// Samples of each channel in one piece.
    piece: usize,
}

impl Mixer {
    fn new(rate: u32, channels: usize, piece: usize) -> Self {
        Self {
            channels: channels.max(1),
            step: f64::from(rate.max(1)) / f64::from(PLAYED_RATE),
            position: 1.0,
            before: [0.0; 2],
            waiting: Vec::with_capacity(piece * 4),
            piece: piece.max(1),
        }
    }

    /// Left and right of one captured moment. One channel goes to both
    /// sides. Of more than two, in the order Windows keeps them (front left
    /// and right, centre, bass, then the ones behind and beside), the centre
    /// goes to both sides and the others to their own, softer. The bass
    /// channel is left out, as every mix down to two does.
    fn sides(&self, moment: &[f32]) -> [f32; 2] {
        match moment {
            [] => [0.0; 2],
            [one] => [*one; 2],
            [left, right] => [*left, *right],
            [left, right, rest @ ..] => {
                let (mut left, mut right) = (*left, *right);
                for (index, sample) in rest.iter().enumerate() {
                    match index {
                        0 => {
                            left += sample * 0.707;
                            right += sample * 0.707;
                        }
                        1 => {}
                        index if index % 2 == 0 => left += sample * 0.5,
                        _ => right += sample * 0.5,
                    }
                }
                [left, right]
            }
        }
    }

    /// Takes what was captured since the last call, the samples of all
    /// channels interleaved, and hands `each` every piece it completes.
    fn push(&mut self, captured: &[f32], mut each: impl FnMut(&[f32])) {
        let moments = captured.len() / self.channels;
        let moment = |index: usize| {
            self.sides(&captured[index * self.channels..(index + 1) * self.channels])
        };

        // As for a microphone: a sample at 48 kHz falls between two
        // captured ones and takes of each what its distance to them says.
        let mut made = Vec::new();
        let mut position = self.position;
        while position <= moments as f64 {
            let index = position.floor() as usize;
            let between = (position - index as f64) as f32;
            let earlier = if index == 0 { self.before } else { moment(index - 1) };
            let later = if index < moments { moment(index) } else { earlier };
            made.push(earlier[0] + (later[0] - earlier[0]) * between);
            made.push(earlier[1] + (later[1] - earlier[1]) * between);
            position += self.step;
        }
        if moments > 0 {
            self.before = moment(moments - 1);
            position -= moments as f64;
        }
        self.position = position;
        self.waiting.extend(made);

        let length = self.piece * 2;
        let whole = self.waiting.len() / length * length;
        for piece in self.waiting[..whole].chunks_exact(length) {
            each(piece);
        }
        self.waiting.drain(..whole);
    }
}

/// An Opus encoder for the sound of a PC: low delay and a steady size, as
/// a host encodes it.
fn encoder(bitrate: u32) -> Result<OpusEncoder, Error> {
    let mut encoder = OpusEncoder::new(PLAYED_RATE as i32, 2, Application::RestrictedLowDelay)
        .map_err(|error| Error::Speaker(error.to_owned()))?;
    encoder.bitrate_bps = i32::try_from(bitrate).unwrap_or(i32::MAX);
    encoder.use_cbr = true;
    Ok(encoder)
}

/// What the output's thread works with.
struct Capture {
    mixer: Mixer,
    samples: Vec<f32>,
    pieces: SyncSender<Vec<f32>>,
}

impl Capture {
    fn take<T>(&mut self, captured: &[T])
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let Self { mixer, samples, pieces } = self;
        samples.clear();
        samples.extend(captured.iter().map(|sample| f32::from_sample_(*sample)));
        // A full queue means nobody listens at this moment.
        mixer.push(samples, |sound| drop(pieces.try_send(sound.to_vec())));
    }
}

/// What this PC plays, as a stream of Opus packets.
///
/// Capturing starts when this is opened and stops when it is dropped.
pub struct Played {
    pieces: Receiver<Vec<f32>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    /// The packet last given.
    packet: Vec<u8>,
    /// Encodes the sound, and silence while the output plays nothing.
    encoder: OpusEncoder,
    silence: Vec<f32>,
    /// The last packet given was silence.
    was_quiet: bool,
    lasts: Duration,
    /// Keeps the PC off the cable of the microphone, and puts its output
    /// back once the capture has ended.
    _sink: Option<sink::Sink>,
}

impl Played {
    /// Starts capturing what the sound output named `name` plays, or the
    /// system's default one, in packets that each last `lasts`, encoded at
    /// `bitrate` bits a second.
    pub fn open(name: Option<&str>, bitrate: u32, lasts: Duration) -> Result<Self, Error> {
        if !cfg!(windows) {
            return Err(Error::Speaker("only Windows hands over what it plays for now".to_owned()));
        }
        let piece = (u128::from(PLAYED_RATE) * lasts.as_micros() / 1_000_000) as usize;
        if piece == 0 {
            return Err(Error::Speaker("a packet of sound lasts no time at all".to_owned()));
        }
        let sink = match name {
            None => cable::in_use().and_then(|cable| sink::away_from(&cable)),
            Some(_) => None,
        };
        let (send, pieces) = mpsc::sync_channel(WAITING);
        let (tell, told) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let name = name.map(str::to_owned);
        // The stream lives on a thread of its own: whoever asks for the
        // packets may change threads, and the stream may not.
        let thread = thread::Builder::new()
            .name("leto-played".to_owned())
            .spawn({
                let stop = Arc::clone(&stop);
                move || {
                    let stream = match capture(name.as_deref(), piece, send) {
                        Ok(stream) => stream,
                        Err(error) => {
                            let _ = tell.send(Err(error));
                            return;
                        }
                    };
                    let _ = tell.send(Ok(()));
                    while !stop.load(Ordering::SeqCst) {
                        thread::park_timeout(Duration::from_millis(200));
                    }
                    drop(stream);
                }
            })
            .map_err(|error| Error::Speaker(error.to_string()))?;
        match told.recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(Error::Speaker("the sound of this PC did not start".to_owned())),
        }
        Ok(Self {
            pieces,
            stop,
            thread: Some(thread),
            packet: Vec::new(),
            encoder: encoder(bitrate)?,
            silence: vec![0.0; piece * 2],
            was_quiet: false,
            lasts,
            _sink: sink,
        })
    }

    /// Waits for the next packet of what the PC plays. Silence, encoded
    /// the same way, when the PC plays nothing. `None` when the sound
    /// stopped for good.
    pub fn wait(&mut self) -> Option<&[u8]> {
        // After silence, more of it is due a packet's time later. After
        // sound, the output may only be late.
        let patience = if self.was_quiet { self.lasts } else { QUIET_AFTER };
        let piece = match self.pieces.recv_timeout(patience) {
            Ok(piece) => Some(piece),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return None,
        };
        self.was_quiet = piece.is_none();
        let sound = piece.as_deref().unwrap_or(&self.silence);
        let samples = self.silence.len() / 2;
        self.packet.resize(LARGEST_PACKET, 0);
        let length = match self.encoder.encode(sound, samples, &mut self.packet) {
            Ok(length) => length,
            Err(error) => {
                log::debug!("a moment of the PC's sound was not encoded: {error}");
                self.encoder.encode(&self.silence, samples, &mut self.packet).ok()?
            }
        };
        self.packet.truncate(length);
        Some(&self.packet)
    }
}

impl Drop for Played {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// Starts capturing what an output plays.
fn capture(
    name: Option<&str>,
    piece: usize,
    pieces: SyncSender<Vec<f32>>,
) -> Result<cpal::Stream, Error> {
    let device = endpoints::output(name)?;
    // What the output mixes everything it plays into: the only form
    // Windows hands it over in.
    let mixed = device.default_output_config().map_err(played_error)?;
    let (rate, channels) = (mixed.sample_rate(), usize::from(mixed.channels()));
    let capture = Capture { mixer: Mixer::new(rate, channels, piece), samples: Vec::new(), pieces };
    let config = mixed.config();
    let stream = match mixed.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, capture),
        SampleFormat::I32 => build::<i32>(&device, config, capture),
        SampleFormat::I16 => build::<i16>(&device, config, capture),
        SampleFormat::U16 => build::<u16>(&device, config, capture),
        other => return Err(Error::Speaker(format!("{other} samples are not supported"))),
    }
    .map_err(played_error)?;
    stream.play().map_err(played_error)?;
    log::info!(
        "what this PC plays on \"{}\" is captured: {channels} channels as {} at {rate} Hz",
        endpoints::name(&device).unwrap_or_default(),
        mixed.sample_format()
    );
    Ok(stream)
}

/// An input stream on an output: on Windows, that is what the output plays.
fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut capture: Capture,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config,
        move |captured: &[T], _: &cpal::InputCallbackInfo| capture.take(captured),
        |error| match error.kind() {
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {
                log::debug!("the PC's sound: {error}");
            }
            _ => log::warn!("the PC's sound: {error}"),
        },
        None,
    )
}

fn played_error(error: cpal::Error) -> Error {
    Error::Speaker(match error.kind() {
        ErrorKind::DeviceBusy => "another app keeps the sound output to itself".to_owned(),
        _ => error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(mixer: &mut Mixer, captured: &[f32]) -> Vec<Vec<f32>> {
        let mut pieces = Vec::new();
        mixer.push(captured, |piece| pieces.push(piece.to_vec()));
        pieces
    }

    #[test]
    fn two_channels_at_the_rate_of_a_device_pass_as_they_are() {
        let mut mixer = Mixer::new(48_000, 2, 4);
        let captured: Vec<f32> = (0..20).map(|sample| sample as f32 / 100.0).collect();
        let pieces = pieces(&mut mixer, &captured);
        // Ten moments: two pieces of four, and two moments that wait.
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0], captured[..8]);
        assert_eq!(pieces[1], captured[8..16]);
        // What waited comes first the next time.
        let more = [0.5; 4];
        let pieces = self::pieces(&mut mixer, &more);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0][..4], captured[16..]);
        assert_eq!(pieces[0][4..], [0.5; 4]);
    }

    #[test]
    fn one_channel_goes_to_both_sides() {
        let mut mixer = Mixer::new(48_000, 1, 2);
        assert_eq!(pieces(&mut mixer, &[0.25, -0.5]), [[0.25, 0.25, -0.5, -0.5]]);
    }

    #[test]
    fn eight_channels_are_mixed_to_two_without_the_bass() {
        let mut mixer = Mixer::new(48_000, 8, 1);
        // Front left, front right, centre, bass, behind and beside.
        let moment = [0.1, 0.2, 0.1, 9.0, 0.2, 0.4, 0.2, 0.4];
        let pieces = pieces(&mut mixer, &moment);
        let [left, right] = pieces[0][..] else { panic!("one moment of two sides") };
        assert!((left - (0.1 + 0.0707 + 0.2)).abs() < 1e-4, "{left}");
        assert!((right - (0.2 + 0.0707 + 0.4)).abs() < 1e-4, "{right}");
    }

    #[test]
    fn another_rate_is_brought_to_48_khz_whatever_the_size_of_what_arrives() {
        // A second of a steady climb at 44.1 kHz, handed over in uneven
        // parts, comes out as a second at 48 kHz, still climbing.
        let captured: Vec<f32> =
            (0..44_100).flat_map(|sample| [sample as f32 / 44_100.0; 2]).collect();
        let mut mixer = Mixer::new(44_100, 2, 240);
        let mut made = Vec::new();
        let mut rest = &captured[..];
        for size in [882, 2, 1764, 440].iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let (now, later) = rest.split_at((*size).min(rest.len()));
            mixer.push(now, |piece| made.extend_from_slice(piece));
            rest = later;
        }
        let moments = made.len() / 2;
        assert!((47_760..=48_000).contains(&moments), "{moments} moments");
        assert!(made.chunks_exact(2).all(|sides| sides[0] == sides[1]));
        assert!(made.chunks_exact(2).zip(made.chunks_exact(2).skip(1)).all(|(a, b)| b[0] >= a[0]));
        assert!((made[made.len() - 1] - moments as f32 / 48_000.0).abs() < 1e-3);
    }

    #[test]
    fn the_packets_of_a_host_all_have_the_size_its_bit_rate_says() {
        // 96 kbit/s in packets of 5 ms: 60 bytes each, sound or silence.
        let mut encoder = encoder(96_000).expect("an encoder");
        let mut packet = vec![0; LARGEST_PACKET];
        let tone: Vec<f32> =
            (0..240).flat_map(|sample| [(sample as f32 * 0.06).sin() * 0.4; 2]).collect();
        for sound in [&tone[..], &[0.0; 480][..], &tone[..]] {
            assert_eq!(encoder.encode(sound, 240, &mut packet).expect("a packet"), 60);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_system_that_hands_nothing_over_says_so() {
        assert!(Played::open(None, 96_000, Duration::from_millis(5)).is_err());
    }
}
