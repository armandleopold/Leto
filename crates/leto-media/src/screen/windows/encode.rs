//! Pictures encoded by Windows, with Media Foundation: by the graphics
//! card, through the encoder its maker ships with its driver, which is how
//! one program reaches NVIDIA's, AMD's and Intel's alike. Where the card
//! has none, Microsoft's own encoder of H.264 does it on the processor.
//!
//! The encoders of the cards do not answer on the thread that asks: they
//! say when they want a picture and when they have one. A thread of this
//! module listens to them, and [`Encoder::encode`] waits for what it says,
//! so that whoever encodes sees a picture go in and come out, as with
//! Microsoft's encoder, which answers at once.
//!
//! The settings are the ones Chromium gives these encoders for a call
//! (`media_foundation_video_encode_accelerator_win.cc`, read for this and
//! not copied): little delay, a steady rate, no picture that waits for a
//! later one, and a whole picture only when one is asked for.

use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    ptr,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use leto_core::engine::Codec;
use windows::{
    Win32::{
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D},
            Dxgi::IDXGIDevice,
        },
        Media::MediaFoundation::{
            CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
            CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
            CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer,
            IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFMediaType, IMFSample,
            IMFShutdown, IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEError,
            METransformHaveOutput, METransformNeedInput, MF_E_NOTACCEPTING,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
            MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
            MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE,
            MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
            MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK,
            MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
            MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFNominalRange_0_255,
            MFNominalRange_16_235, MFSampleExtension_CleanPoint, MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
            MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
            MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER,
            MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
            MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
            MFVideoInterlace_Progressive, MFVideoTransferMatrix_BT601, MFVideoTransferMatrix_BT709,
            eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_High,
            eAVEncH265VProfile_Main_420_8,
        },
        System::{
            Com::CoTaskMemFree,
            Variant::{VARIANT, VT_BOOL, VT_UI4},
        },
    },
    core::{GUID, Interface},
};

use crate::{
    Error,
    screen::{Standard, Wanted, nals},
    video::windows::{pair, start},
};

/// How long an encoder may take to want a picture, or to say why not.
const ASKS_WITHIN: Duration = Duration::from_secs(1);

/// How long an encoder that answers at once may take over a picture.
const ANSWERS_WITHIN: Duration = Duration::from_millis(100);

/// How long is waited for one that holds pictures back: they come with
/// the next picture, and waiting longer would only make that one late.
const HELD_BACK: Duration = Duration::from_millis(2);

/// So many pictures in a row without an answer in time, and the encoder
/// is one that holds pictures back.
const LATE_IN_A_ROW: u32 = 3;

/// Pictures between two that are whole by themselves, when none is asked
/// for: as good as never, since a device asks for one when it needs it.
const WHOLE_EVERY: u32 = 1_000_000;

/// A picture for the encoder: where the card left it, or read back to
/// memory, its rows of brightness and then its rows of colours.
#[derive(Clone, Copy)]
pub enum Input<'a> {
    OnCard(&'a ID3D11Texture2D),
    Planes(&'a [u8]),
}

/// What an encoder says, heard on its own thread.
enum Said {
    WantsPicture,
    HasPicture,
    /// It stopped, and why.
    Gone(String),
}

/// The thread that listens to an encoder of the card's.
struct Listening {
    said: Receiver<Said>,
    thread: Option<thread::JoinHandle<()>>,
    /// What ends the encoder, and with it the listening.
    ends: Option<IMFShutdown>,
}

/// What an encoder says things through, handed to the thread that
/// listens.
struct Voice(IMFMediaEventGenerator);

// SAFETY: the encoders that speak this way are made to be listened to from
// another thread than the one that feeds them: Media Foundation's own
// pipeline does so.
unsafe impl Send for Voice {}

impl Listening {
    fn start(transform: &IMFTransform) -> windows::core::Result<Self> {
        let voice = Voice(transform.cast()?);
        let ends = transform.cast::<IMFShutdown>().ok();
        let (tell, said) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("leto-encoder-events".to_owned())
            .spawn(move || {
                // The whole of it, not the part that cannot change threads.
                let voice = voice;
                if let Err(error) = start() {
                    let _ = tell.send(Said::Gone(error.message()));
                    return;
                }
                loop {
                    // SAFETY: a plain call that waits for the encoder to
                    // say something, and ends when the encoder does.
                    let heard =
                        unsafe { voice.0.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) };
                    let said = match heard {
                        // SAFETY: plain questions about what was heard.
                        Ok(event) => match unsafe { event.GetType() }.unwrap_or(0) {
                            kind if kind == METransformNeedInput.0 as u32 => Said::WantsPicture,
                            kind if kind == METransformHaveOutput.0 as u32 => Said::HasPicture,
                            kind if kind == MEError.0 as u32 => {
                                let why = unsafe { event.GetStatus() }
                                    .map(|status| status.message())
                                    .unwrap_or_default();
                                Said::Gone(why)
                            }
                            _ => continue,
                        },
                        Err(error) => Said::Gone(error.message()),
                    };
                    let gone = matches!(said, Said::Gone(_));
                    if tell.send(said).is_err() || gone {
                        return;
                    }
                }
            })
            .map_err(|_| windows::core::Error::empty())?;
        Ok(Self { said, thread: Some(thread), ends })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let Some(ends) = &self.ends else {
            // Nothing ends the wait: the thread is left to itself.
            return;
        };
        // SAFETY: a plain call. The encoder stops, and tells the thread
        // that listens so.
        let _ = unsafe { ends.Shutdown() };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One stream's pictures, encoded by Windows.
pub struct Encoder {
    transform: IMFTransform,
    settings: Option<ICodecAPI>,
    /// The thread that listens, for an encoder that does not answer at
    /// once.
    listening: Option<Listening>,
    /// Kept for as long as the encoder works on the card.
    _manager: Option<IMFDXGIDeviceManager>,
    on_card: bool,
    name: String,
    codec: Codec,
    /// The numbers the encoder gives its way in and its way out.
    way_in: u32,
    way_out: u32,
    /// The encoder hands out its own samples.
    gives_samples: bool,
    /// How large a sample to hand it otherwise.
    sample_size: u32,
    /// Time of the next picture and how long each lasts, in 100 ns.
    time: i64,
    step: i64,
    /// Pictures the encoder said it wants and has not been given.
    wanted: u32,
    /// Encoded pictures not taken yet, and whether each is whole.
    ready: VecDeque<(bool, Vec<u8>)>,
    /// The picture last taken, and buffers to fill again.
    taken: Vec<u8>,
    spare: Vec<Vec<u8>>,
    /// What a decoder needs to know first, when the encoder says it apart
    /// from the pictures.
    first: Vec<u8>,
    /// Pictures in a row that did not come out in time.
    late: u32,
    holds_back: bool,
}

// SAFETY: every object in it was made in the multithreaded apartment, where
// COM lets any thread call it; the encoder takes `&mut self` for all it
// does, so no two threads call it at once.
unsafe impl Send for Encoder {}

impl Encoder {
    /// An encoder of pictures as `wanted`, on the card of `device` when it
    /// has one for the codec, on the processor otherwise.
    pub fn new(device: &ID3D11Device, wanted: &Wanted) -> Result<Self, Error> {
        start().map_err(|error| failed("Media Foundation did not start", &error))?;
        let mut why = Vec::new();
        for candidate in candidates(wanted.codec, vendor(device)) {
            match Self::with(&candidate, device, wanted) {
                Ok(encoder) => {
                    log::info!(
                        "the screen is encoded as {} by {}",
                        wanted.codec.name(),
                        encoder.described()
                    );
                    return Ok(encoder);
                }
                Err(error) => {
                    log::info!("{} does not encode the screen: {error}", candidate.name);
                    why.push(format!("{}: {error}", candidate.name));
                }
            }
        }
        Err(Error::Screen(if why.is_empty() {
            format!("Windows has no {} encoder", wanted.codec.name())
        } else {
            format!("no {} encoder started ({})", wanted.codec.name(), why.join("; "))
        }))
    }

    fn with(candidate: &Candidate, device: &ID3D11Device, wanted: &Wanted) -> Result<Self, Error> {
        // SAFETY: Media Foundation started on this thread, and the object
        // made is the encoder's own interface.
        let transform: IMFTransform = unsafe { candidate.activate.ActivateObject() }
            .map_err(|error| failed("it did not start", &error))?;
        // SAFETY: plain questions to the encoder and numbers set on its own
        // attributes.
        let (answers_later, aware) = unsafe {
            match transform.GetAttributes() {
                Ok(attributes) => {
                    let later = attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0;
                    if later {
                        // Such an encoder does nothing until told that
                        // whoever uses it knows its ways.
                        attributes
                            .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                            .map_err(|error| failed("it stays locked", &error))?;
                    }
                    let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
                    (later, attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0)
                }
                Err(_) => (false, false),
            }
        };
        // Pictures stay on the card for an encoder that takes them there.
        let manager = if aware {
            match on_card(&transform, device) {
                Ok(manager) => Some(manager),
                Err(error) => {
                    log::info!(
                        "{} takes its pictures from memory: {}",
                        candidate.name,
                        error.message()
                    );
                    None
                }
            }
        } else {
            None
        };

        let settings = transform.cast::<ICodecAPI>().ok();
        if let Some(settings) = &settings {
            let bits = wanted.bitrate_kbps.saturating_mul(1000);
            let set = [
                (&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32),
                (&CODECAPI_AVEncCommonMeanBitRate, bits),
                (&CODECAPI_AVEncMPVGOPSize, WHOLE_EVERY),
                (&CODECAPI_AVEncMPVDefaultBPictureCount, 0),
            ];
            for (what, value) in set {
                // SAFETY: a number for a setting that takes one.
                if let Err(error) = unsafe { settings.SetValue(what, &number(value)) } {
                    log::debug!(
                        "{} keeps a setting of its own: {}",
                        candidate.name,
                        error.message()
                    );
                }
            }
            // SAFETY: a yes for a setting that takes one.
            if let Err(error) = unsafe { settings.SetValue(&CODECAPI_AVLowLatencyMode, &yes()) } {
                log::info!("{} may hold pictures back: {}", candidate.name, error.message());
            }
        }

        #[cfg(test)]
        if let Some(settings) = &settings {
            for (what, value) in trial::SETTINGS.with_borrow(Clone::clone) {
                // SAFETY: a number for a setting that takes one.
                let set = unsafe { settings.SetValue(&what, &number(value)) };
                if let Err(error) = set {
                    println!("   refused {what:?}={value}: {}", error.message());
                }
            }
        }

        let (mut way_in, mut way_out) = ([0u32], [0u32]);
        // SAFETY: room for the one number each way. An encoder that numbers
        // its ways from zero says so by refusing.
        if unsafe { transform.GetStreamIDs(&mut way_in, &mut way_out) }.is_err() {
            (way_in, way_out) = ([0], [0]);
        }
        let ([way_in], [way_out]) = (way_in, way_out);

        // What comes out is said first: an encoder offers ways in only
        // once it knows.
        let mut refused = None;
        for with_profile in [true, false] {
            let set = output_type(wanted, with_profile)
                // SAFETY: the type is handed to the encoder, which keeps
                // its own reference.
                .and_then(|output| unsafe { transform.SetOutputType(way_out, &output, 0) });
            match set {
                Ok(()) => {
                    refused = None;
                    break;
                }
                Err(error) => refused = Some(error),
            }
        }
        if let Some(error) = refused {
            return Err(failed("it refused the stream", &error));
        }
        input_type(wanted)
            // SAFETY: as above.
            .and_then(|input| unsafe { transform.SetInputType(way_in, &input, 0) })
            .map_err(|error| failed("it refused the pictures", &error))?;

        // SAFETY: a plain question, once the types are set.
        let info = unsafe { transform.GetOutputStreamInfo(way_out) }
            .map_err(|error| failed("it does not say how its pictures come out", &error))?;
        let provides =
            (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;

        let listening = if answers_later {
            Some(
                Listening::start(&transform)
                    .map_err(|error| failed("it cannot be listened to", &error))?,
            )
        } else {
            None
        };
        // SAFETY: plain messages to the encoder, which is ready for them.
        // Encoders that need neither ignore them.
        unsafe {
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }

        let mut encoder = Self {
            transform,
            settings,
            listening,
            on_card: manager.is_some(),
            _manager: manager,
            name: candidate.name.clone(),
            codec: wanted.codec,
            way_in,
            way_out,
            gives_samples: info.dwFlags & provides != 0,
            // A picture never encodes to more than it is.
            sample_size: info.cbSize.max(wanted.width * wanted.height * 3 / 2),
            time: 0,
            step: 10_000_000 / i64::from(wanted.fps.max(1)),
            wanted: 0,
            ready: VecDeque::new(),
            taken: Vec::new(),
            spare: Vec::new(),
            first: Vec::new(),
            late: 0,
            holds_back: false,
        };
        encoder.read_first();
        Ok(encoder)
    }

    /// Gives the pictures `kbps` kilobits a second from the next one on.
    /// The encoders of Windows take that while they run.
    pub fn set_bitrate(&mut self, kbps: u32) -> Result<(), Error> {
        let Some(settings) = &self.settings else {
            return Err(Error::Screen(format!("{} takes no settings", self.name)));
        };
        let bits = number(kbps.saturating_mul(1000));
        // SAFETY: a number for a setting that takes one.
        unsafe { settings.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bits) }
            .map_err(|error| failed("it refused another rate", &error))
    }

    /// Whether the encoder takes its pictures where the card left them.
    pub const fn on_card(&self) -> bool {
        self.on_card
    }

    /// The encoder in words for a person.
    pub fn described(&self) -> String {
        let how = match (self.listening.is_some(), self.on_card) {
            (true, true) => "on the graphics card, where the pictures stay",
            (true, false) => "on the graphics card, from pictures read back to memory",
            (false, _) => "on the processor",
        };
        format!("{} ({how})", self.name)
    }

    /// Gives the encoder one picture. With `whole`, what comes out of it
    /// can be decoded by itself. What is encoded is taken with
    /// [`Self::take`], which may have nothing yet or more than one picture.
    pub fn encode(&mut self, input: Input<'_>, whole: bool) -> Result<(), Error> {
        // The thread that encodes may not be the one that made the encoder.
        start().map_err(|error| failed("Media Foundation did not start", &error))?;
        if whole && let Some(settings) = &self.settings {
            // SAFETY: a number for a setting that takes one.
            if let Err(error) =
                unsafe { settings.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &number(1)) }
            {
                log::debug!("{} was not asked for a whole picture: {}", self.name, error.message());
            }
        }
        let sample = self.sample(input)?;
        if self.listening.is_some() {
            let until = Instant::now() + ASKS_WITHIN;
            while self.wanted == 0 {
                if !self.hear(until)? {
                    return Err(Error::Screen(format!("{} takes no picture", self.name)));
                }
            }
            self.wanted -= 1;
            // SAFETY: the sample was made for this call and is the
            // encoder's to read from now on.
            unsafe { self.transform.ProcessInput(self.way_in, &sample, 0) }
                .map_err(|error| failed("the encoder took no picture", &error))?;
            let patience = if self.holds_back { HELD_BACK } else { ANSWERS_WITHIN };
            let until = Instant::now() + patience;
            while self.ready.is_empty() {
                if !self.hear(until)? {
                    break;
                }
            }
            self.count_late();
        } else {
            // SAFETY: as above.
            match unsafe { self.transform.ProcessInput(self.way_in, &sample, 0) } {
                Ok(()) => {}
                Err(error) if error.code() == MF_E_NOTACCEPTING => {
                    while self.take_one()? {}
                    // SAFETY: as above.
                    unsafe { self.transform.ProcessInput(self.way_in, &sample, 0) }
                        .map_err(|error| failed("the encoder took no picture", &error))?;
                }
                Err(error) => return Err(failed("the encoder took no picture", &error)),
            }
            while self.take_one()? {}
        }
        Ok(())
    }

    /// The next encoded picture, and whether a decoder can start with it.
    pub fn take(&mut self) -> Option<(bool, &[u8])> {
        let (whole, data) = self.ready.pop_front()?;
        let before = std::mem::replace(&mut self.taken, data);
        if self.spare.len() < 4 {
            self.spare.push(before);
        }
        Some((whole, &self.taken))
    }

    /// Whether a picture is ready to be taken.
    pub fn has_one(&self) -> bool {
        !self.ready.is_empty()
    }

    /// Puts a picture among those that are ready, as an encoder that gives
    /// its pictures late leaves one there.
    #[cfg(test)]
    pub fn hold(&mut self, whole: bool, data: Vec<u8>) {
        self.ready.push_back((whole, data));
    }

    /// Notes whether the picture just given came out in time, and after a
    /// few that did not, stops waiting for them.
    fn count_late(&mut self) {
        if !self.ready.is_empty() {
            self.late = 0;
            return;
        }
        self.late += 1;
        if self.late == LATE_IN_A_ROW && !self.holds_back {
            self.holds_back = true;
            log::warn!(
                "{} holds pictures back: each is sent when the next one is encoded",
                self.name
            );
        }
    }

    /// Waits for the encoder to say something, until `until`, and does
    /// what it says. Returns whether it said anything.
    fn hear(&mut self, until: Instant) -> Result<bool, Error> {
        let Some(listening) = &self.listening else { return Ok(false) };
        let left = until.saturating_duration_since(Instant::now());
        match listening.said.recv_timeout(left) {
            Ok(Said::WantsPicture) => self.wanted += 1,
            Ok(Said::HasPicture) => {
                self.take_one()?;
            }
            Ok(Said::Gone(why)) => {
                return Err(Error::Screen(format!("{} stopped: {why}", self.name)));
            }
            Err(RecvTimeoutError::Timeout) => return Ok(false),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Error::Screen(format!("{} stopped", self.name)));
            }
        }
        Ok(true)
    }

    /// Takes one encoded picture out of the encoder. Returns whether there
    /// was one.
    fn take_one(&mut self) -> Result<bool, Error> {
        // Twice at most: once more after the encoder changed how its
        // pictures come out.
        for _ in 0..2 {
            let given = if self.gives_samples { None } else { Some(self.empty_sample()?) };
            let mut output = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.way_out,
                pSample: ManuallyDrop::new(given),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0;
            // SAFETY: one output buffer, as the encoder has one way out.
            // What it puts in the buffer is taken back below, so nothing
            // leaks.
            let result = unsafe { self.transform.ProcessOutput(0, &mut output, &mut status) };
            let [output] = output;
            let sample = ManuallyDrop::into_inner(output.pSample);
            drop(ManuallyDrop::into_inner(output.pEvents));
            match result {
                Ok(()) => {
                    let Some(sample) = sample else { return Ok(false) };
                    self.keep(&sample)?;
                    return Ok(true);
                }
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(false),
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // SAFETY: the encoder is asked what it offers now, and
                    // given it back.
                    unsafe {
                        self.transform
                            .GetOutputAvailableType(self.way_out, 0)
                            .and_then(|offered| {
                                self.transform.SetOutputType(self.way_out, &offered, 0)
                            })
                            .map_err(|error| failed("the encoder changed its mind", &error))?;
                    }
                    self.first.clear();
                    self.read_first();
                }
                // One that answers later has nothing after all.
                Err(_) if self.listening.is_some() => return Ok(false),
                Err(error) => return Err(failed("the encoder gave no picture", &error)),
            }
        }
        Ok(false)
    }

    /// Copies the encoded picture in `sample` to the pictures that are
    /// ready.
    fn keep(&mut self, sample: &IMFSample) -> Result<(), Error> {
        let mut data = self.spare.pop().unwrap_or_default();
        data.clear();
        // SAFETY: the bytes of the sample are read while its buffer is
        // locked, as many as it says it holds.
        let marked = unsafe {
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|error| failed("an encoded picture could not be read", &error))?;
            let mut start = ptr::null_mut();
            let mut length = 0;
            buffer
                .Lock(&mut start, None, Some(&mut length))
                .map_err(|error| failed("an encoded picture could not be read", &error))?;
            if !start.is_null() {
                data.extend_from_slice(std::slice::from_raw_parts(start, length as usize));
            }
            let _ = buffer.Unlock();
            sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0
        };
        if data.is_empty() {
            self.spare.push(data);
            return Ok(());
        }
        let whole = marked || nals::starts_anew(self.codec, &data);
        if whole && !nals::says_how(self.codec, &data) {
            // What a decoder needs first goes before the picture, when
            // the encoder keeps it apart.
            if self.first.is_empty() {
                self.read_first();
            }
            if !self.first.is_empty() && self.codec != Codec::Av1 {
                data.splice(0..0, self.first.iter().copied());
            }
        }
        self.ready.push_back((whole, data));
        Ok(())
    }

    /// Reads what a decoder needs to know first, where the encoder says it
    /// apart from the pictures.
    fn read_first(&mut self) {
        // SAFETY: the bytes are copied into room made as large as the
        // encoder says they are.
        unsafe {
            let Ok(output) = self.transform.GetOutputCurrentType(self.way_out) else { return };
            let Ok(length) = output.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else { return };
            let mut first = vec![0u8; length as usize];
            if output.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut first, None).is_ok() {
                self.first = first;
            }
        }
    }

    /// One picture as a sample the encoder reads.
    fn sample(&mut self, input: Input<'_>) -> Result<IMFSample, Error> {
        let no_sample = |error| failed("no sample for a picture", &error);
        // SAFETY: a texture of the card's is wrapped as it is; bytes are
        // copied into a buffer made at their length, while it is locked,
        // and nowhere past it.
        unsafe {
            let buffer = match input {
                Input::OnCard(texture) => {
                    let buffer =
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                            .map_err(no_sample)?;
                    // Some encoders read how much there is from here.
                    if let Ok(length) =
                        buffer.cast::<IMF2DBuffer>().and_then(|flat| flat.GetContiguousLength())
                    {
                        let _ = buffer.SetCurrentLength(length);
                    }
                    buffer
                }
                Input::Planes(planes) => {
                    let length = u32::try_from(planes.len())
                        .map_err(|_| Error::Screen("a picture too large".to_owned()))?;
                    let buffer = MFCreateMemoryBuffer(length).map_err(no_sample)?;
                    let mut start = ptr::null_mut();
                    buffer.Lock(&mut start, None, None).map_err(no_sample)?;
                    ptr::copy_nonoverlapping(planes.as_ptr(), start, planes.len());
                    let _ = buffer.Unlock();
                    buffer.SetCurrentLength(length).map_err(no_sample)?;
                    buffer
                }
            };
            let sample = MFCreateSample().map_err(no_sample)?;
            sample.AddBuffer(&buffer).map_err(no_sample)?;
            let _ = sample.SetSampleTime(self.time);
            let _ = sample.SetSampleDuration(self.step);
            self.time += self.step;
            Ok(sample)
        }
    }

    /// A sample for the encoder to put an encoded picture in.
    fn empty_sample(&self) -> Result<IMFSample, Error> {
        let no_sample = |error| failed("no sample for an encoded picture", &error);
        // SAFETY: a sample and a buffer made here, for the encoder to fill.
        unsafe {
            let buffer = MFCreateMemoryBuffer(self.sample_size).map_err(no_sample)?;
            let sample = MFCreateSample().map_err(no_sample)?;
            sample.AddBuffer(&buffer).map_err(no_sample)?;
            Ok(sample)
        }
    }
}

/// An encoder Windows knows of, not started yet.
struct Candidate {
    activate: IMFActivate,
    name: String,
    /// It is the card's whose maker is asked about.
    of_card: bool,
}

/// The encoders of `codec` Windows has: those of the graphics cards, the
/// one of the maker numbered `vendor` first, then Microsoft's own for
/// H.264.
fn candidates(codec: Codec, vendor: Option<u32>) -> Vec<Candidate> {
    let maker = vendor.map(|vendor| format!("VEN_{vendor:04X}"));
    let mut found = Vec::new();
    for (index, activate) in
        listed(codec, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).into_iter().enumerate()
    {
        let made_by = text(&activate, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute);
        let of_card = maker.is_some() && made_by == maker;
        let name = text(&activate, &MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or_else(|| format!("encoder {index} of a graphics card"));
        found.push(Candidate { activate, name, of_card });
    }
    // The card the screen is on first: its pictures are already there.
    found.sort_by_key(|candidate| !candidate.of_card);
    if codec == Codec::H264 {
        for activate in listed(codec, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER) {
            let name = text(&activate, &MFT_FRIENDLY_NAME_Attribute)
                .unwrap_or_else(|| "Windows' own encoder".to_owned());
            found.push(Candidate { activate, name, of_card: false });
        }
    }
    found
}

/// The encoders of `codec` Windows lists for `flags`.
fn listed(codec: Codec, flags: MFT_ENUM_FLAG) -> Vec<IMFActivate> {
    let output =
        MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
    let mut found: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: Windows fills the list and its length; each entry is taken
    // out of it, and the list itself freed, as its documentation says.
    unsafe {
        let output = ptr::from_ref(&output);
        if MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(output), &mut found, &mut count)
            .is_err()
            || found.is_null()
        {
            return Vec::new();
        }
        let entries = std::slice::from_raw_parts_mut(found, count as usize);
        let taken = entries.iter_mut().filter_map(Option::take).collect();
        CoTaskMemFree(Some(found.cast_const().cast()));
        taken
    }
}

/// A piece of text Windows keeps about an encoder.
fn text(activate: &IMFActivate, what: &GUID) -> Option<String> {
    // SAFETY: the text is copied into room made one longer than Windows
    // says it is, for the zero that ends it.
    unsafe {
        let length = activate.GetStringLength(what).ok()? as usize;
        let mut letters = vec![0u16; length + 1];
        activate.GetString(what, &mut letters, None).ok()?;
        Some(String::from_utf16_lossy(&letters[..length]))
    }
}

/// The number of the maker of the card of `device`.
pub(super) fn vendor(device: &ID3D11Device) -> Option<u32> {
    // SAFETY: plain questions to the device about its card.
    unsafe { Some(device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?.GetDesc().ok()?.VendorId) }
}

/// Hands `device` to the encoder, for it to take pictures on the card.
fn on_card(
    transform: &IMFTransform,
    device: &ID3D11Device,
) -> windows::core::Result<IMFDXGIDeviceManager> {
    // SAFETY: the device is shared with the encoder's own threads, under
    // the lock Direct3D keeps when asked to.
    unsafe {
        if let Ok(shared) = device.cast::<ID3D11Multithread>() {
            let _ = shared.SetMultithreadProtected(true);
        }
        let mut token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or_else(windows::core::Error::empty)?;
        manager.ResetDevice(device, token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        Ok(manager)
    }
}

/// What comes out of the encoder.
fn output_type(wanted: &Wanted, with_profile: bool) -> windows::core::Result<IMFMediaType> {
    // SAFETY: a media type made here, which only this function changes.
    unsafe {
        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &subtype(wanted.codec))?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, wanted.bitrate_kbps.saturating_mul(1000))?;
        sized(&output, wanted)?;
        if with_profile {
            // Eight bits a colour, and all the ways of saving that every
            // decoder knows.
            match wanted.codec {
                Codec::H264 => {
                    output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
                }
                Codec::H265 => {
                    output
                        .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32)?;
                }
                Codec::Av1 => {}
            }
        }
        Ok(output)
    }
}

/// What goes into the encoder: brightness, then colours for each square of
/// four pixels.
fn input_type(wanted: &Wanted) -> windows::core::Result<IMFMediaType> {
    // SAFETY: a media type made here, which only this function changes.
    unsafe {
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        sized(&input, wanted)?;
        Ok(input)
    }
}

/// The size, the pace and the colours of the pictures, the same in and
/// out.
///
/// # Safety
///
/// `kind` is a media type nothing else changes meanwhile.
unsafe fn sized(kind: &IMFMediaType, wanted: &Wanted) -> windows::core::Result<()> {
    // SAFETY: as the caller promises.
    unsafe {
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(wanted.width, wanted.height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(wanted.fps.max(1), 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // How the colours were written, for an encoder that says it in
        // the stream.
        let range = if wanted.colours.full { MFNominalRange_0_255 } else { MFNominalRange_16_235 };
        kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, range.0 as u32)?;
        match wanted.colours.standard {
            Standard::Rec601 => {
                kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32)?;
            }
            Standard::Rec709 => {
                kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            }
            Standard::Rec2020 => {}
        }
    }
    Ok(())
}

const fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::H265 => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

/// A number, as a setting of an encoder takes it.
fn number(value: u32) -> VARIANT {
    let mut made = VARIANT::default();
    // SAFETY: a variant made empty, then said to hold a number and given
    // one: nothing in it is owned.
    unsafe {
        let inside = &mut *made.Anonymous.Anonymous;
        inside.vt = VT_UI4;
        inside.Anonymous.ulVal = value;
    }
    made
}

/// A yes, as a setting of an encoder takes it.
fn yes() -> VARIANT {
    let mut made = VARIANT::default();
    // SAFETY: as for a number.
    unsafe {
        let inside = &mut *made.Anonymous.Anonymous;
        inside.vt = VT_BOOL;
        inside.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_TRUE;
    }
    made
}

fn failed(what: &str, error: &windows::core::Error) -> Error {
    Error::Screen(format!("{what}: {}", error.message()))
}

#[cfg(test)]
mod trial {
    use std::cell::RefCell;

    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonQuality, CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncVideoMaxQP,
    };

    use super::*;
    use crate::{VideoDecoder, convert::Planes};

    thread_local! {
        pub static SETTINGS: RefCell<Vec<(GUID, u32)>> = const { RefCell::new(Vec::new()) };
    }

    const W: usize = 1280;
    const H: usize = 720;

    /// A page of small dark letters on white, a bar of colour and a photo.
    fn page(scrolled: usize) -> Vec<u8> {
        let mut planes = vec![235u8; W * H];
        planes.resize(W * H * 3 / 2, 128);
        for y in 0..H {
            for x in 0..W {
                let down = y + scrolled;
                let bright = if x < 900 {
                    let (cell_x, cell_y) = (x / 7, down / 16);
                    let (in_x, in_y) = (x % 7, down % 16);
                    let letter = (cell_x * 7919 + cell_y * 104_729).wrapping_mul(2_654_435_761);
                    let space = letter >> 9 & 7 == 0;
                    let ink = in_x < 5
                        && (3..12).contains(&in_y)
                        && (letter >> ((in_y * 5 + in_x) % 29)) & 3 == 0;
                    if ink && !space { 40 } else { 235 }
                } else {
                    let wave = ((x as f32 * 0.05).sin() + (down as f32 * 0.07).cos()) * 45.0;
                    (125.0 + wave) as u8 + ((x * 31 + down * 17) % 9) as u8
                };
                planes[y * W + x] = bright;
            }
        }
        planes
    }

    fn quality(shown: &Planes, asked: &[u8]) -> f64 {
        if shown.luma.is_empty() {
            return 0.0;
        }
        let mut wrong = 0f64;
        for y in 0..H {
            for x in 0..W {
                let found = f64::from(shown.luma[y * shown.stride + x]);
                wrong += (found - f64::from(asked[y * W + x])).powi(2);
            }
        }
        10.0 * (255.0f64.powi(2) / (wrong / (W * H) as f64).max(0.01)).log10()
    }

    /// What is done to the encoder once the screen stays still.
    #[derive(Clone, Copy, PartialEq)]
    enum Still {
        Nothing,
        Whole(usize),
        Worst(u32, bool),
        Mode(u32),
    }

    fn set(encoder: &Encoder, what: GUID, value: u32) {
        let settings = encoder.settings.as_ref().expect("settings");
        // SAFETY: a number for a setting that takes one.
        if let Err(error) = unsafe { settings.SetValue(&what, &number(value)) } {
            print!(" [refused {value}: {}]", error.message());
        }
    }

    fn run(name: &str, kbps: u32, still: Still, settings: &[(GUID, u32)]) {
        SETTINGS.set(settings.to_vec());
        println!("## {name}, {kbps} kbit/s");
        let wanted = Wanted {
            width: W as u32,
            height: H as u32,
            fps: 60,
            bitrate_kbps: kbps,
            codec: Codec::H264,
            colours: crate::screen::Colours::default(),
            full_colour: false,
            hdr: false,
        };
        let device = super::super::tests::software_card();
        let mut encoder = match Encoder::new(&device, &wanted) {
            Ok(encoder) => encoder,
            Err(error) => return println!("   no encoder: {error}"),
        };
        let mut decoder = VideoDecoder::new().expect("a decoder");
        let mut planes = Planes::default();
        let mut before = page(0);
        let mut quiet = 0;
        let (mut moving, mut bytes) = (0, 0);
        for number in 0..140usize {
            // Still, scrolling, still, scrolling, still, one change, still.
            let scrolled = match number {
                0..10 => 0,
                10..40 => (number - 9) * 37,
                40..60 => 30 * 37,
                60..90 => 1110 + (number - 59) * 11,
                90..110 => 1440,
                _ => 9000,
            };
            let asked = page(scrolled);
            quiet = if asked == before { quiet + 1 } else { 0 };
            let mut whole = number == 0;
            match still {
                Still::Whole(after) => whole |= quiet == after,
                Still::Worst(qp, too) if quiet == 1 => {
                    set(&encoder, CODECAPI_AVEncVideoMaxQP, qp);
                    whole |= too;
                }
                Still::Worst(..) if quiet == 0 => set(&encoder, CODECAPI_AVEncVideoMaxQP, 51),
                Still::Mode(good) if quiet == 1 => {
                    set(&encoder, CODECAPI_AVEncCommonRateControlMode, 3);
                    set(&encoder, CODECAPI_AVEncCommonQuality, good);
                }
                Still::Mode(_) if quiet == 0 => {
                    set(&encoder, CODECAPI_AVEncCommonRateControlMode, 0);
                }
                _ => {}
            }
            if let Err(error) = encoder.encode(Input::Planes(&asked), whole) {
                return println!("   stopped: {error}");
            }
            let mut size = 0;
            while let Some((_, data)) = encoder.take() {
                size += data.len();
                decoder.decode_planes(data, &mut planes).expect("decoded");
            }
            bytes += size;
            moving += if quiet == 0 { size } else { 0 };
            if [0, 1, 2, 3, 9, 10, 11, 15, 20, 39, 40, 41, 42, 43, 44, 50, 59, 60, 61, 70, 89]
                .contains(&number)
                || [90, 91, 92, 93, 94, 100, 109, 110, 111, 112, 113, 114, 120, 139]
                    .contains(&number)
            {
                let good = quality(&planes, &asked).max(quality(&planes, &before));
                print!(" | {number}: {size} {good:.1}");
            }
            before = asked;
        }
        println!("\n   {bytes} bytes, {moving} of them moving");
    }

    #[test]
    fn trial_of_the_encoder_of_windows() {
        use windows::Win32::Media::MediaFoundation::CODECAPI_AVEncCommonBufferSize as BUFFER;
        let worst = CODECAPI_AVEncVideoMaxQP;
        for kbps in [3000, 10_000] {
            run("as it is", kbps, Still::Nothing, &[]);
            run("whole at once", kbps, Still::Whole(1), &[]);
            run("whole after 3", kbps, Still::Whole(3), &[]);
            run("qp 28 when still", kbps, Still::Worst(28, false), &[]);
            run("qp 28 when still, whole", kbps, Still::Worst(28, true), &[]);
            run("quality 70 when still", kbps, Still::Mode(70), &[]);
            run("buffer of a tenth", kbps, Still::Nothing, &[(BUFFER, kbps * 100)]);
            run("buffer of a second", kbps, Still::Nothing, &[(BUFFER, kbps * 1000)]);
            run("qp 42", kbps, Still::Nothing, &[(worst, 42)]);
            run("qp 42, whole", kbps, Still::Whole(1), &[(worst, 42)]);
        }
    }
}
