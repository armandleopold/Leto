//! The speakers: the sound output the person chose, or the system's default
//! one.

use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use cpal::{
    BufferSize, DeviceId, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    SupportedBufferSize, SupportedStreamConfig, SupportedStreamConfigRange,
    traits::{DeviceTrait, StreamTrait},
};

use crate::{Error, endpoints, queue::Queue};

/// How long to wait before trying again to open speakers that failed.
const RETRY_EVERY: Duration = Duration::from_secs(2);

/// How often to look whether the sound belongs on another output by now.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How often the holes in the sound are told in the log, when there were.
const TELL_EVERY: Duration = Duration::from_secs(5);

/// Plays sound on the output the person chose, or the system's
/// default one.
///
/// Follows the system when the default output changes, as when headphones
/// connect, goes to the output the person chose once it is there, and opens
/// the output again when it was lost.
///
/// Sound with more channels than the output has speakers is mixed down to
/// those there are.
pub struct Speaker {
    sample_rate: u32,
    /// Channels of the sound it is given.
    channels: usize,
    /// The output asked for, by its name. `None`: the default one.
    name: Option<String>,
    output: Option<Output>,
    last_try: Instant,
    /// When it last looked whether the sound belongs on another output.
    last_look: Instant,
    /// Why no output opened the last time, to say it in the log once.
    refused: Option<String>,
    /// When the holes in the sound were last told, and how many there were.
    told: (Instant, u64, u64),
    /// Frames that arrived since then: less than the time gone by means the
    /// sound arrives slower than it plays.
    arrived: u64,
}

/// An open output and the sound waiting for it.
struct Output {
    queue: Arc<Mutex<Queue>>,
    /// Channels it plays on.
    speakers: usize,
    /// Which one it is, when Leto may have to move the sound to another
    /// itself. `None` on the one the person chose, and where the system
    /// moves the sound.
    id: Option<DeviceId>,
    /// Set by the output when it can no longer play.
    lost: Arc<AtomicBool>,
    /// Playing stops when this is dropped.
    _stream: cpal::Stream,
}

impl Speaker {
    /// Opens the output named `name`, or the default one, for sound of
    /// `channels` channels at `sample_rate`.
    pub fn open(sample_rate: u32, channels: usize, name: Option<&str>) -> Result<Self, Error> {
        let output = Output::open(sample_rate, channels, name)?;
        let name = name.map(str::to_owned);
        let now = Instant::now();
        Ok(Self {
            sample_rate,
            channels: channels.max(1),
            name,
            output: Some(output),
            last_try: now,
            last_look: now,
            refused: None,
            told: (now, 0, 0),
            arrived: 0,
        })
    }

    /// How many channels the output plays on. None while there is no output.
    pub fn speakers(&self) -> usize {
        self.output.as_ref().map_or(0, |output| output.speakers)
    }

    /// Whether the output stopped playing, and none has taken its place
    /// yet. [`Speaker::play`] looks for another every now and then.
    pub fn is_lost(&self) -> bool {
        self.output.as_ref().is_none_or(|output| output.lost.load(Ordering::Relaxed))
    }

    /// Plays samples of every channel, interleaved (left, right, left,
    /// right…), after the ones already waiting. Never blocks: sound that cannot be played is dropped.
    pub fn play(&mut self, sound: &[f32]) {
        if self.output.as_ref().is_some_and(|output| output.lost.load(Ordering::Relaxed)) {
            log::warn!("the sound output was lost, looking for another");
            self.output = None;
        }
        if self.output.is_none() && self.last_try.elapsed() >= RETRY_EVERY {
            self.last_try = Instant::now();
            self.take_output();
        } else if self.last_look.elapsed() >= LOOK_EVERY {
            self.last_look = Instant::now();
            let on = self.output.as_ref().and_then(|output| output.id.as_ref());
            if on.is_some_and(|on| endpoints::better_output(self.name.as_deref(), on)) {
                self.take_output();
            }
        }
        if let Some(output) = &self.output {
            let mut queue = lock(&output.queue);
            queue.push(sound);
            self.arrived += (sound.len() / self.channels) as u64;
            let (when, dry_runs, dropped) = self.told;
            let gone_by = when.elapsed();
            if gone_by >= TELL_EVERY {
                if queue.dry_runs != dry_runs || queue.dropped != dropped {
                    let ms = |frames: u64| frames * 1000 / u64::from(self.sample_rate);
                    log::info!(
                        "sound: ran dry {} times and dropped {} ms in {} ms, {} ms of sound \
                         arrived, now waits {} ms",
                        queue.dry_runs - dry_runs,
                        ms(queue.dropped - dropped),
                        gone_by.as_millis(),
                        ms(self.arrived),
                        ms(queue.cushion() as u64),
                    );
                }
                self.told = (Instant::now(), queue.dry_runs, queue.dropped);
                self.arrived = 0;
            }
        }
    }

    /// Opens the output the sound belongs on. The one that plays, if any,
    /// goes on until then.
    fn take_output(&mut self) {
        match Output::open(self.sample_rate, self.channels, self.name.as_deref()) {
            Ok(output) => {
                self.output = Some(output);
                self.refused = None;
                // A new queue counts from nothing.
                self.told = (Instant::now(), 0, 0);
                self.arrived = 0;
            }
            Err(error) => {
                let error = error.to_string();
                if self.refused.as_ref() != Some(&error) {
                    log::warn!("the sound output did not open, trying again: {error}");
                    self.refused = Some(error);
                }
            }
        }
    }
}

impl Output {
    fn open(sample_rate: u32, channels: usize, name: Option<&str>) -> Result<Self, Error> {
        let (device, id) = endpoints::output_to_play_on(name)?;
        let offered = device.supported_output_configs().map_err(speaker_error)?;
        let chosen = choose(offered, sample_rate, channels).ok_or_else(|| {
            Error::Speaker(format!("the sound output cannot play at {sample_rate} Hz"))
        })?;

        let queue = Queue::new(sample_rate, channels, usize::from(chosen.channels()));
        let queue = Arc::new(Mutex::new(queue));
        let lost = Arc::new(AtomicBool::new(false));

        // Ask for small chunks to keep the delay low. Not every output takes
        // the hint, so fall back to whatever it prefers.
        let mut config = chosen.config();
        let small = sample_rate / 100;
        let hints = match chosen.buffer_size() {
            SupportedBufferSize::Range { min, max } if (*min..=*max).contains(&small) => {
                vec![BufferSize::Fixed(small), BufferSize::Default]
            }
            _ => vec![BufferSize::Default],
        };
        let mut failure = None;
        for hint in hints {
            config.buffer_size = hint;
            match start(&device, &chosen, config, &queue, &lost) {
                Ok(stream) => {
                    log::info!(
                        "sound of {channels} channels plays on \"{}\", {} channels as {} at \
                         {sample_rate} Hz",
                        endpoints::name(&device).unwrap_or_default(),
                        chosen.channels(),
                        chosen.sample_format(),
                    );
                    let speakers = usize::from(chosen.channels());
                    return Ok(Self { queue, speakers, id, lost, _stream: stream });
                }
                Err(error) => failure = Some(error),
            }
        }
        Err(failure.unwrap_or_else(|| Error::Speaker("the sound output did not open".to_owned())))
    }
}

/// Picks the configuration to play `wanted` channels at `sample_rate` among
/// those the output offers: as many channels when it can, more rather than
/// fewer when it cannot, in the sample format that loses the least.
fn choose(
    offered: impl IntoIterator<Item = SupportedStreamConfigRange>,
    sample_rate: u32,
    wanted: usize,
) -> Option<SupportedStreamConfig> {
    offered
        .into_iter()
        .filter_map(|range| {
            let format = match range.sample_format() {
                SampleFormat::F32 => 0,
                SampleFormat::I32 => 1,
                SampleFormat::I16 => 2,
                SampleFormat::U16 => 3,
                _ => return None,
            };
            let channels = match range.channels() {
                0 => return None,
                same if usize::from(same) == wanted => (0, 0),
                more if usize::from(more) > wanted => (1, more),
                fewer => (2, u16::MAX - fewer),
            };
            Some(((channels, format), range.try_with_sample_rate(sample_rate)?))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, config)| config)
}

fn start(
    device: &cpal::Device,
    chosen: &SupportedStreamConfig,
    config: StreamConfig,
    queue: &Arc<Mutex<Queue>>,
    lost: &Arc<AtomicBool>,
) -> Result<cpal::Stream, Error> {
    let stream = match chosen.sample_format() {
        SampleFormat::F32 => build::<f32>(device, config, queue, lost),
        SampleFormat::I32 => build::<i32>(device, config, queue, lost),
        SampleFormat::I16 => build::<i16>(device, config, queue, lost),
        SampleFormat::U16 => build::<u16>(device, config, queue, lost),
        other => return Err(Error::Speaker(format!("{other} samples are not supported"))),
    }
    .map_err(speaker_error)?;
    stream.play().map_err(speaker_error)?;
    Ok(stream)
}

fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    queue: &Arc<Mutex<Queue>>,
    lost: &Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let queue = Arc::clone(queue);
    let lost = Arc::clone(lost);
    let mut samples = Vec::<f32>::new();
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            samples.resize(out.len(), 0.0);
            lock(&queue).take(&mut samples);
            for (slot, sample) in out.iter_mut().zip(&samples) {
                *slot = T::from_sample(*sample);
            }
        },
        move |error| match error.kind() {
            // Hiccups: the output plays on.
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {
                log::debug!("sound output: {error}");
            }
            _ => {
                log::warn!("sound output: {error}");
                lost.store(true, Ordering::Relaxed);
            }
        },
        None,
    )
}

fn speaker_error(error: cpal::Error) -> Error {
    Error::Speaker(error.to_string())
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    // The queue is only samples: it is as good as before if a thread
    // panicked while holding it.
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(
        channels: u16,
        min: u32,
        max: u32,
        format: SampleFormat,
    ) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(channels, min, max, SupportedBufferSize::Unknown, format)
    }

    fn chosen(offered: &[SupportedStreamConfigRange]) -> Option<(u16, SampleFormat)> {
        chosen_for(offered, 2)
    }

    fn chosen_for(
        offered: &[SupportedStreamConfigRange],
        channels: usize,
    ) -> Option<(u16, SampleFormat)> {
        choose(offered.iter().cloned(), 48_000, channels)
            .map(|config| (config.channels(), config.sample_format()))
    }

    #[test]
    fn two_channels_of_floats_are_preferred() {
        let offered = [
            offer(8, 44_100, 192_000, SampleFormat::F32),
            offer(2, 44_100, 192_000, SampleFormat::I16),
            offer(2, 44_100, 192_000, SampleFormat::F32),
            offer(1, 44_100, 192_000, SampleFormat::F32),
        ];
        assert_eq!(chosen(&offered), Some((2, SampleFormat::F32)));
    }

    #[test]
    fn more_channels_beat_one_and_fewer_beat_more() {
        let offered = [
            offer(1, 48_000, 48_000, SampleFormat::F32),
            offer(8, 48_000, 48_000, SampleFormat::I16),
            offer(6, 48_000, 48_000, SampleFormat::I16),
        ];
        assert_eq!(chosen(&offered), Some((6, SampleFormat::I16)));
        assert_eq!(chosen(&offered[..1]), Some((1, SampleFormat::F32)));
    }

    #[test]
    fn surround_sound_takes_the_speakers_there_are() {
        let offered = [2, 6, 8].map(|count| offer(count, 48_000, 48_000, SampleFormat::F32));
        let count = |offered: &[_], wanted| chosen_for(offered, wanted).map(|chosen| chosen.0);
        assert_eq!(count(&offered, 6), Some(6));
        assert_eq!(count(&offered, 8), Some(8));
        assert_eq!(count(&offered[..2], 8), Some(6));
        assert_eq!(count(&[offered[0], offered[2]], 6), Some(8));
        assert_eq!(count(&offered[..1], 8), Some(2));
    }

    #[test]
    fn an_output_that_cannot_play_at_the_rate_or_in_a_known_format_is_not_chosen() {
        let offered = [
            offer(2, 44_100, 44_100, SampleFormat::F32),
            offer(2, 8_000, 96_000, SampleFormat::U8),
        ];
        assert_eq!(chosen(&offered), None);
    }
}
