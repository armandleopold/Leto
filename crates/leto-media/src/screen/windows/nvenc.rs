//! The encoder of an NVIDIA card, spoken to itself (NVENC) and not through
//! Media Foundation: the pictures stay on the card, and the encoder is set
//! for a screen that is watched as it changes.
//!
//! The settings are those Apollo and Sunshine give it
//! (`src/nvenc/nvenc_base.cpp`), which years of streams have tuned: the
//! fastest preset, tuned for the least delay, a second look at a quarter
//! of the size, the same number of bits every second with room for one
//! picture only, no picture that waits for a later one, and a whole
//! picture only when one is asked for. As they do, Leto speaks the oldest
//! words that know the codec (11.0, and 12.0 for AV1), so that a driver of
//! some years ago answers.
//!
//! What is not done yet, and they do: telling the encoder which pictures a
//! device lost, for it to go on without a whole one.
//!
//! Nothing here runs on a pipeline: no runner has such a card.

use std::{
    ffi::c_void,
    mem, ptr,
    sync::{
        Mutex, Once, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use leto_core::engine::Codec;
use windows::{
    Win32::{
        Foundation::{CloseHandle, FreeLibrary, HANDLE, HMODULE, WAIT_OBJECT_0},
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device,
                ID3D11Texture2D,
            },
            Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
        },
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{GUID, Interface, s, w},
};

use super::encode::{Input, vendor};
use crate::{
    Error,
    screen::{Colours, Standard, Wanted, nals},
};

// What `bindgen` writes is not written as Leto is.
#[allow(
    dead_code,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unused_imports,
    unused_qualifications,
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::unwrap_used
)]
#[rustfmt::skip]
mod api;

/// The number of NVIDIA among the makers of cards.
pub const NVIDIA: u32 = 0x10DE;

/// The versions of its words the driver is spoken to in: 11.0, which every
/// driver since 2021 knows, and 12.0, the first that knows AV1.
const WORDS_11: u32 = 11;
const WORDS_12: u32 = 12;

/// How long the card may take over one picture. Apollo waits as long.
const ENCODED_WITHIN: u32 = 100;

/// The codecs, a way of using them that is left to the encoder or named,
/// and the fastest of the presets, as the header names them.
const H264: GUID = GUID::from_values(
    0x6bc8_2762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);
const HEVC: GUID = GUID::from_values(
    0x790c_dc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);
const AV1: GUID = GUID::from_values(
    0x0a35_2289,
    0x0aa7,
    0x4759,
    [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
);
const PROFILE_LEFT_TO_IT: GUID = GUID::from_values(
    0xbfd6_f8e7,
    0x233c,
    0x4341,
    [0x8b, 0x3e, 0x48, 0x18, 0x52, 0x38, 0x03, 0xf4],
);
const H264_HIGH: GUID = GUID::from_values(
    0xe7cb_c309,
    0x4f7a,
    0x4b89,
    [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10],
);
const FASTEST: GUID = GUID::from_values(
    0xfc0a_8d3e,
    0x45f8,
    0x4cf8,
    [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
);

/// The versions of the structures, as the header of 12.0 numbers them, and
/// as 11.0 did where it differs. Those with a mark carry one more bit.
#[derive(Clone, Copy)]
struct Structure {
    in_11: u32,
    in_12: u32,
    marked: bool,
}

const fn same(version: u32) -> Structure {
    Structure { in_11: version, in_12: version, marked: false }
}

const fn marked(in_11: u32, in_12: u32) -> Structure {
    Structure { in_11, in_12, marked: true }
}

const FUNCTION_LIST: Structure = same(2);
const OPEN_SESSION: Structure = same(1);
const CAPS: Structure = same(1);
const EVENT: Structure = same(1);
const BITSTREAM_BUFFER: Structure = same(1);
const MAP_INPUT: Structure = same(4);
const REGISTER: Structure = Structure { in_11: 3, in_12: 4, marked: false };
const LOCK: Structure = Structure { in_11: 1, in_12: 2, marked: false };
const INITIALIZE: Structure = marked(5, 5);
const PRESET: Structure = marked(4, 4);
const CONFIG: Structure = marked(7, 8);
const PICTURE: Structure = marked(4, 6);

/// The number a structure starts with, for a driver spoken to in `words`:
/// those words, the version of the structure, and what the header adds to
/// every one.
const fn version(words: u32, structure: Structure) -> u32 {
    let of_structure = if words & 0xFF >= 12 { structure.in_12 } else { structure.in_11 };
    let mark = if structure.marked { 1 << 31 } else { 0 };
    words | (of_structure << 16) | (0x7 << 28) | mark
}

/// What the driver answered, by the name the header gives it.
fn named(status: api::NVENCSTATUS) -> String {
    const NAMES: [&str; 26] = [
        "NV_ENC_SUCCESS",
        "NV_ENC_ERR_NO_ENCODE_DEVICE",
        "NV_ENC_ERR_UNSUPPORTED_DEVICE",
        "NV_ENC_ERR_INVALID_ENCODERDEVICE",
        "NV_ENC_ERR_INVALID_DEVICE",
        "NV_ENC_ERR_DEVICE_NOT_EXIST",
        "NV_ENC_ERR_INVALID_PTR",
        "NV_ENC_ERR_INVALID_EVENT",
        "NV_ENC_ERR_INVALID_PARAM",
        "NV_ENC_ERR_INVALID_CALL",
        "NV_ENC_ERR_OUT_OF_MEMORY",
        "NV_ENC_ERR_ENCODER_NOT_INITIALIZED",
        "NV_ENC_ERR_UNSUPPORTED_PARAM",
        "NV_ENC_ERR_LOCK_BUSY",
        "NV_ENC_ERR_NOT_ENOUGH_BUFFER",
        "NV_ENC_ERR_INVALID_VERSION",
        "NV_ENC_ERR_MAP_FAILED",
        "NV_ENC_ERR_NEED_MORE_INPUT",
        "NV_ENC_ERR_ENCODER_BUSY",
        "NV_ENC_ERR_EVENT_NOT_REGISTERD",
        "NV_ENC_ERR_GENERIC",
        "NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY",
        "NV_ENC_ERR_UNIMPLEMENTED",
        "NV_ENC_ERR_RESOURCE_REGISTER_FAILED",
        "NV_ENC_ERR_RESOURCE_NOT_REGISTERED",
        "NV_ENC_ERR_RESOURCE_NOT_MAPPED",
    ];
    NAMES.get(status as usize).map_or_else(|| format!("error {status}"), |name| (*name).to_owned())
}

fn checked(what: &str, status: api::NVENCSTATUS) -> Result<(), Error> {
    if status == api::NV_ENC_SUCCESS {
        Ok(())
    } else {
        Err(Error::Screen(format!("the encoder of NVIDIA: {what} answered {}", named(status))))
    }
}

/// Calls one function of the driver's list, and makes an error of what is
/// no success.
///
/// The caller is inside `unsafe`, and says why its arguments are sound.
macro_rules! call {
    ($calls:expr, $name:ident ( $($argument:expr),* $(,)? )) => {
        match $calls.$name {
            Some(function) => checked(stringify!($name), function($($argument),*)),
            None => Err(Error::Screen(format!(
                "the encoder of NVIDIA has no {}",
                stringify!($name)
            ))),
        }
    };
}

/// So many pictures failed in a row, and the encoder of NVIDIA is left
/// alone until Leto starts again: a stream that fails is started again
/// every second, and would fail again.
const FAILS_FOR_GOOD: u32 = 3;

/// The pictures in a row the encoder of NVIDIA failed at.
struct Failures(AtomicU32);

impl Failures {
    const fn none() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Whether they are few enough for the encoder to be tried again.
    fn few(&self) -> bool {
        self.0.load(Ordering::Relaxed) < FAILS_FOR_GOOD
    }

    /// Counts a picture, and says whether it is the one too many.
    fn count(&self, encoded: bool) -> bool {
        if encoded {
            self.0.store(0, Ordering::Relaxed);
            false
        } else {
            self.0.fetch_add(1, Ordering::Relaxed) + 1 == FAILS_FOR_GOOD
        }
    }
}

/// Those of the streams of this run.
static FAILED: Failures = Failures::none();

/// Whether the encoder of NVIDIA is tried before Windows' own. It is,
/// unless `LETO_HOST_NVENC=0` says otherwise, which is the way to compare
/// the two, and unless it failed at several pictures in a row.
pub fn tried() -> bool {
    if std::env::var("LETO_HOST_NVENC").as_deref() == Ok("0") {
        static SAID: Once = Once::new();
        SAID.call_once(|| {
            log::info!(
                "LETO_HOST_NVENC=0: the encoder of NVIDIA is left alone, and Windows' own \
                 encoders are used"
            );
        });
        return false;
    }
    FAILED.few()
}

/// Notes whether the encoder of NVIDIA made a picture of the one it was
/// given.
pub fn note(encoded: bool) {
    if FAILED.count(encoded) {
        log::warn!(
            "the encoder of NVIDIA failed at {FAILS_FOR_GOOD} pictures in a row: Windows' own \
             encoders take over until Leto is started again"
        );
    }
}

/// The size of the pictures the encoder is tried with.
const TRIAL: (u32, u32) = (1280, 720);

/// Whether the card of `device` was seen to encode `codec` with the
/// encoder of NVIDIA: two pictures, a whole one and one made from it, are
/// taken all the way through it, once for each codec. Whatever fails then
/// fails before a stream, and Windows' own encoders are used as before.
pub fn proven(device: &ID3D11Device, codec: Codec) -> bool {
    static PROVEN: Mutex<Vec<(Codec, bool)>> = Mutex::new(Vec::new());
    if vendor(device) != Some(NVIDIA) {
        return false;
    }
    let mut proven = PROVEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, known)) = proven.iter().find(|(tried, _)| *tried == codec) {
        return *known;
    }
    let known = match trial(device, codec) {
        Ok((said, took)) => {
            log::info!(
                "{said} encoded two trial pictures of {}x{}, the second in {:.1} ms",
                TRIAL.0,
                TRIAL.1,
                took.as_secs_f64() * 1000.0
            );
            true
        }
        Err(error) => {
            log::warn!("{error}: Windows' own encoders are used for {}", codec.name());
            false
        }
    };
    proven.push((codec, known));
    known
}

/// Takes two pictures of nothing through the encoder, and says what it is
/// and how long the second took.
fn trial(device: &ID3D11Device, codec: Codec) -> Result<(String, Duration), Error> {
    let wanted = Wanted {
        width: TRIAL.0,
        height: TRIAL.1,
        fps: 60,
        bitrate_kbps: 10_000,
        codec,
        colours: Colours::default(),
    };
    let mut encoder = Encoder::new(device, &wanted)?;
    let described = D3D11_TEXTURE2D_DESC {
        Width: wanted.width,
        Height: wanted.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut picture = None;
    // SAFETY: a picture asked of the device, described in full, with room
    // for it. What it shows does not matter.
    unsafe { device.CreateTexture2D(&described, None, Some(&mut picture)) }.map_err(|error| {
        Error::Screen(format!("the card has no room for a trial picture: {}", error.message()))
    })?;
    let picture =
        picture.ok_or_else(|| Error::Screen("the card made no trial picture".to_owned()))?;
    encoder.encode(Input::OnCard(&picture), true)?;
    // A device starts with such a picture, and with nothing else.
    let starts = encoder.take().is_some_and(|(whole, first)| {
        whole && nals::starts_anew(codec, first) && nals::says_how(codec, first)
    });
    if !starts {
        return Err(Error::Screen(
            "the encoder of NVIDIA made no picture a decoder can start with when asked for one"
                .into(),
        ));
    }
    let given = Instant::now();
    encoder.encode(Input::OnCard(&picture), false)?;
    let took = given.elapsed();
    if encoder.take().is_none() {
        return Err(Error::Screen("the encoder of NVIDIA made no second picture".into()));
    }
    Ok((encoder.said.clone(), took))
}

/// How the colours are written, in the numbers every video stream uses:
/// the colours themselves, how brightness grows, and how the three are
/// mixed. As `nvenc_utils.cpp` of Apollo.
const fn colours(colours: Colours) -> (u32, u32, u32) {
    match colours.standard {
        Standard::Rec601 => (
            api::NV_ENC_VUI_COLOR_PRIMARIES_SMPTE170M,
            api::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE170M,
            api::NV_ENC_VUI_MATRIX_COEFFS_SMPTE170M,
        ),
        Standard::Rec709 => (
            api::NV_ENC_VUI_COLOR_PRIMARIES_BT709,
            api::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709,
            api::NV_ENC_VUI_MATRIX_COEFFS_BT709,
        ),
        Standard::Rec2020 => (
            api::NV_ENC_VUI_COLOR_PRIMARIES_BT2020,
            api::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT2020_10,
            api::NV_ENC_VUI_MATRIX_COEFFS_BT2020_NCL,
        ),
    }
}

/// What the card says it can do, of what the settings depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Able {
    /// The room for bits can be chosen.
    room: bool,
    /// H.264 can be packed the tighter way.
    cabac: bool,
}

/// The settings of one stream, written over those the driver proposes for
/// the fastest preset.
fn settle(config: &mut api::NV_ENC_CONFIG, wanted: &Wanted, able: Able) {
    config.profileGUID = PROFILE_LEFT_TO_IT;
    // No whole picture unless one is asked for, and no picture that needs
    // a later one.
    config.gopLength = api::NVENC_INFINITE_GOPLENGTH;
    config.frameIntervalP = 1;

    let rate = &mut config.rcParams;
    rate.rateControlMode = api::NV_ENC_PARAMS_RC_CBR;
    rate.set_zeroReorderDelay(1);
    rate.set_enableLookahead(0);
    rate.lowDelayKeyFrameScale = 1;
    rate.multiPass = api::NV_ENC_TWO_PASS_QUARTER_RESOLUTION;
    rate.set_enableAQ(0);
    let bits = wanted.bitrate_kbps.saturating_mul(1000);
    rate.averageBitRate = bits;
    if able.room {
        // Room for one picture: none is larger than its share, so none
        // waits on the network for the one before.
        rate.vbvBufferSize = bits / wanted.fps.max(1);
    }

    let (primaries, transfer, matrix) = colours(wanted.colours);
    let full = u32::from(wanted.colours.full);
    let said = |vui: &mut api::NV_ENC_CONFIG_H264_VUI_PARAMETERS| {
        vui.videoSignalTypePresentFlag = 1;
        vui.videoFormat = api::NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
        vui.videoFullRangeFlag = full;
        vui.colourDescriptionPresentFlag = 1;
        vui.colourPrimaries = primaries;
        vui.transferCharacteristics = transfer;
        vui.colourMatrix = matrix;
        // The colours of a square of four are those at its left, between
        // its two rows: where `convert.rs` reads them.
        vui.chromaSampleLocationFlag = 1;
        vui.chromaSampleLocationTop = 0;
        vui.chromaSampleLocationBot = 0;
    };
    // SAFETY: the three settings share their place, and are plain numbers:
    // the one of the codec asked for is written, over what the driver
    // proposed for that codec.
    unsafe {
        match wanted.codec {
            Codec::H264 => {
                config.profileGUID = H264_HIGH;
                let h264 = &mut config.encodeCodecConfig.h264Config;
                // What a decoder needs to know first comes with every
                // whole picture: a device may start at any of them.
                h264.set_repeatSPSPPS(1);
                h264.idrPeriod = api::NVENC_INFINITE_GOPLENGTH;
                // One slice a picture.
                h264.sliceMode = 3;
                h264.sliceModeData = 1;
                h264.entropyCodingMode = if able.cabac {
                    api::NV_ENC_H264_ENTROPY_CODING_MODE_CABAC
                } else {
                    api::NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC
                };
                // Each picture is made from the one before, and a decoder
                // keeps no more than that one.
                h264.maxNumRefFrames = 1;
                h264.numRefL0 = api::NV_ENC_NUM_REF_FRAMES_1;
                said(&mut h264.h264VUIParameters);
            }
            Codec::H265 => {
                let hevc = &mut config.encodeCodecConfig.hevcConfig;
                hevc.set_repeatSPSPPS(1);
                hevc.idrPeriod = api::NVENC_INFINITE_GOPLENGTH;
                hevc.sliceMode = 3;
                hevc.sliceModeData = 1;
                hevc.maxNumRefFramesInDPB = 1;
                hevc.numRefL0 = api::NV_ENC_NUM_REF_FRAMES_1;
                said(&mut hevc.hevcVUIParameters);
            }
            Codec::Av1 => {
                let av1 = &mut config.encodeCodecConfig.av1Config;
                av1.set_repeatSeqHdr(1);
                av1.idrPeriod = api::NVENC_INFINITE_GOPLENGTH;
                av1.colorPrimaries = primaries;
                av1.transferCharacteristics = transfer;
                av1.matrixCoefficients = matrix;
                av1.colorRange = full;
                av1.chromaSamplePosition = 1;
                av1.maxNumRefFramesInDPB = 1;
                av1.numFwdRefs = api::NV_ENC_NUM_REF_FRAMES_1;
            }
        }
    }
}

type CreateInstance =
    unsafe extern "C" fn(*mut api::NV_ENCODE_API_FUNCTION_LIST) -> api::NVENCSTATUS;
type MaxSupportedVersion = unsafe extern "C" fn(*mut u32) -> api::NVENCSTATUS;

/// One stream's pictures, encoded by the card of NVIDIA.
pub struct Encoder {
    /// The driver's own program, and what it can be asked.
    module: HMODULE,
    calls: Box<api::NV_ENCODE_API_FUNCTION_LIST>,
    /// The words it is spoken to in.
    words: u32,
    session: *mut c_void,
    /// Where the card leaves an encoded picture.
    output: *mut c_void,
    /// What Windows signals when the card has encoded one, and whether the
    /// driver was told of it.
    done: HANDLE,
    signals: bool,
    /// The pictures the card was shown, each with the name the driver
    /// gave it. They are kept for as long as it knows them.
    shown: Vec<(ID3D11Texture2D, *mut c_void)>,
    width: u32,
    height: u32,
    said: String,
    /// Pictures given so far.
    number: u64,
    /// The picture last encoded, and whether it is whole and not taken.
    taken: Vec<u8>,
    ready: Option<bool>,
}

// SAFETY: the driver lets any thread call a session, one at a time, and the
// encoder takes `&mut self` for all it does. The pictures are objects of a
// device told to protect itself from several threads.
unsafe impl Send for Encoder {}

impl Encoder {
    /// An encoder of pictures as `wanted`, on the card of `device` when it
    /// is one of NVIDIA and its driver takes the codec.
    pub fn new(device: &ID3D11Device, wanted: &Wanted) -> Result<Self, Error> {
        if vendor(device) != Some(NVIDIA) {
            return Err(Error::Screen("the card that shows the screen is not NVIDIA's".into()));
        }
        // 11.0 knows nothing of AV1.
        let words = if wanted.codec == Codec::Av1 { WORDS_12 } else { WORDS_11 };
        let (module, calls, speaks) = library(words)?;
        let mut encoder = Self {
            module,
            calls,
            words,
            session: ptr::null_mut(),
            output: ptr::null_mut(),
            done: HANDLE::default(),
            signals: false,
            shown: Vec::new(),
            width: wanted.width,
            height: wanted.height,
            said: String::new(),
            number: 0,
            taken: Vec::new(),
            ready: None,
        };
        // What was begun is undone when `encoder` is dropped.
        encoder.open(device, wanted, speaks)?;
        Ok(encoder)
    }

    fn open(
        &mut self,
        device: &ID3D11Device,
        wanted: &Wanted,
        speaks: Option<u32>,
    ) -> Result<(), Error> {
        let codec = match wanted.codec {
            Codec::H264 => H264,
            Codec::H265 => HEVC,
            Codec::Av1 => AV1,
        };
        let words = self.words;
        // SAFETY: every structure is made here, starts with the version the
        // driver expects of it, is zero where nothing is said, and lives
        // until the call it is passed to returns. The device is alive, and
        // the driver keeps its own hold on it.
        unsafe {
            let mut session: api::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = mem::zeroed();
            session.version = version(words, OPEN_SESSION);
            session.device = device.as_raw();
            session.deviceType = api::NV_ENC_DEVICE_TYPE_DIRECTX;
            session.apiVersion = words;
            call!(self.calls, nvEncOpenEncodeSessionEx(&mut session, &mut self.session))?;

            let mut count = 0;
            call!(self.calls, nvEncGetEncodeGUIDCount(self.session, &mut count))?;
            let mut codecs = vec![GUID::zeroed(); count as usize];
            call!(
                self.calls,
                nvEncGetEncodeGUIDs(self.session, codecs.as_mut_ptr(), count, &mut count)
            )?;
            codecs.truncate(count as usize);
            if !codecs.contains(&codec) {
                return Err(Error::Screen(format!(
                    "the card of NVIDIA does not encode {}",
                    wanted.codec.name()
                )));
            }

            let can = |what: api::NV_ENC_CAPS| {
                let mut asked: api::NV_ENC_CAPS_PARAM = mem::zeroed();
                asked.version = version(words, CAPS);
                asked.capsToQuery = what;
                let mut value = 0;
                if let Some(function) = self.calls.nvEncGetEncodeCaps {
                    function(self.session, codec, &mut asked, &mut value);
                }
                value
            };
            let (widest, tallest) =
                (can(api::NV_ENC_CAPS_WIDTH_MAX), can(api::NV_ENC_CAPS_HEIGHT_MAX));
            if i64::from(wanted.width) > i64::from(widest)
                || i64::from(wanted.height) > i64::from(tallest)
            {
                return Err(Error::Screen(format!(
                    "the card of NVIDIA encodes {} up to {widest}x{tallest}, and {}x{} was asked",
                    wanted.codec.name(),
                    wanted.width,
                    wanted.height
                )));
            }
            let able = Able {
                room: can(api::NV_ENC_CAPS_SUPPORT_CUSTOM_VBV_BUF_SIZE) != 0,
                cabac: can(api::NV_ENC_CAPS_SUPPORT_CABAC) != 0,
            };

            // The card says when a picture is encoded, where it can: a
            // card that does not answer is then not waited for for ever.
            let done = if can(api::NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT) != 0 {
                CreateEventW(None, false, false, None).ok()
            } else {
                None
            };
            if let Some(done) = done {
                self.done = done;
            }

            let mut start: api::NV_ENC_INITIALIZE_PARAMS = mem::zeroed();
            start.version = version(words, INITIALIZE);
            start.encodeGUID = codec;
            start.presetGUID = FASTEST;
            start.tuningInfo = api::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
            // The driver decides what kind each picture is.
            start.enablePTD = 1;
            start.enableEncodeAsync = u32::from(done.is_some());
            start.encodeWidth = wanted.width;
            start.encodeHeight = wanted.height;
            start.darWidth = wanted.width;
            start.darHeight = wanted.height;
            start.frameRateNum = wanted.fps.max(1);
            start.frameRateDen = 1;

            let mut proposed: Box<api::NV_ENC_PRESET_CONFIG> = Box::new(mem::zeroed());
            proposed.version = version(words, PRESET);
            proposed.presetCfg.version = version(words, CONFIG);
            call!(
                self.calls,
                nvEncGetEncodePresetConfigEx(
                    self.session,
                    codec,
                    FASTEST,
                    start.tuningInfo,
                    &mut *proposed
                )
            )?;
            settle(&mut proposed.presetCfg, wanted, able);
            start.encodeConfig = &mut proposed.presetCfg;
            call!(self.calls, nvEncInitializeEncoder(self.session, &mut start))?;

            if done.is_some() {
                let mut event: api::NV_ENC_EVENT_PARAMS = mem::zeroed();
                event.version = version(words, EVENT);
                event.completionEvent = self.done.0;
                call!(self.calls, nvEncRegisterAsyncEvent(self.session, &mut event))?;
                self.signals = true;
            }

            let mut buffer: api::NV_ENC_CREATE_BITSTREAM_BUFFER = mem::zeroed();
            buffer.version = version(words, BITSTREAM_BUFFER);
            call!(self.calls, nvEncCreateBitstreamBuffer(self.session, &mut buffer))?;
            self.output = buffer.bitstreamBuffer;

            let room = if able.room { ", room for one picture" } else { "" };
            let driver = speaks.map_or_else(String::new, |speaks| {
                format!(", a driver that speaks up to {}.{}", speaks >> 4, speaks & 0xF)
            });
            self.said = format!(
                "NVIDIA's own encoder, NVENC ({}, fastest preset, least delay, two looks{room}, \
                 spoken to in {}.0{driver})",
                wanted.codec.name(),
                words & 0xFF
            );
        }
        Ok(())
    }

    /// The pictures are always taken where the card left them.
    #[allow(clippy::unused_self)]
    pub const fn on_card(&self) -> bool {
        true
    }

    /// The encoder in words for a person.
    pub fn described(&self) -> String {
        format!("{} (on the graphics card, where the pictures stay)", self.said)
    }

    /// The name the driver knows `picture` by: it is shown each picture
    /// once, the first time that one is encoded.
    fn known(&mut self, picture: &ID3D11Texture2D) -> Result<*mut c_void, Error> {
        // Each one shown is held here, so no other picture has its place.
        let place = picture.as_raw();
        if let Some((_, name)) = self.shown.iter().find(|(shown, _)| shown.as_raw() == place) {
            return Ok(*name);
        }
        // SAFETY: a structure made here in full; the picture is kept in
        // `shown` for as long as the driver knows it.
        let name = unsafe {
            let mut register: api::NV_ENC_REGISTER_RESOURCE = mem::zeroed();
            register.version = version(self.words, REGISTER);
            register.resourceType = api::NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
            register.width = self.width;
            register.height = self.height;
            register.resourceToRegister = picture.as_raw();
            register.bufferFormat = api::NV_ENC_BUFFER_FORMAT_NV12;
            register.bufferUsage = api::NV_ENC_INPUT_IMAGE;
            call!(self.calls, nvEncRegisterResource(self.session, &mut register))?;
            register.registeredResource
        };
        self.shown.push((picture.clone(), name));
        Ok(name)
    }

    /// Gives the encoder one picture. With `whole`, what comes out of it
    /// can be decoded by itself. What is encoded is taken with
    /// [`Self::take`].
    pub fn encode(&mut self, input: Input<'_>, whole: bool) -> Result<(), Error> {
        let Input::OnCard(picture) = input else {
            return Err(Error::Screen(
                "the encoder of NVIDIA takes its pictures on the card only".into(),
            ));
        };
        let name = self.known(picture)?;
        // SAFETY: structures made here in full, each alive until the call
        // it is passed to returns; the picture is mapped for as long as the
        // card reads it, and what the card encoded is copied before it is
        // given back.
        unsafe {
            let mut mapped: api::NV_ENC_MAP_INPUT_RESOURCE = mem::zeroed();
            mapped.version = version(self.words, MAP_INPUT);
            mapped.registeredResource = name;
            call!(self.calls, nvEncMapInputResource(self.session, &mut mapped))?;
            let encoded = self.encode_mapped(&mapped, whole);
            if let Err(error) =
                call!(self.calls, nvEncUnmapInputResource(self.session, mapped.mappedResource))
            {
                log::debug!("{error}");
            }
            encoded
        }
    }

    /// # Safety
    ///
    /// `mapped` is a picture the driver mapped for this session, and still
    /// has.
    unsafe fn encode_mapped(
        &mut self,
        mapped: &api::NV_ENC_MAP_INPUT_RESOURCE,
        whole: bool,
    ) -> Result<(), Error> {
        // SAFETY: as in `encode`.
        unsafe {
            let mut picture: api::NV_ENC_PIC_PARAMS = mem::zeroed();
            picture.version = version(self.words, PICTURE);
            picture.inputWidth = self.width;
            picture.inputHeight = self.height;
            picture.encodePicFlags = if whole { api::NV_ENC_PIC_FLAG_FORCEIDR } else { 0 };
            picture.inputTimeStamp = self.number;
            picture.pictureStruct = api::NV_ENC_PIC_STRUCT_FRAME;
            picture.inputBuffer = mapped.mappedResource;
            picture.bufferFmt = mapped.mappedBufferFmt;
            picture.outputBitstream = self.output;
            if self.signals {
                picture.completionEvent = self.done.0;
            }
            call!(self.calls, nvEncEncodePicture(self.session, &mut picture))?;
            self.number += 1;

            if self.signals && WaitForSingleObject(self.done, ENCODED_WITHIN) != WAIT_OBJECT_0 {
                return Err(Error::Screen(format!(
                    "the card of NVIDIA did not encode a picture within {ENCODED_WITHIN} ms"
                )));
            }
            let mut lock: api::NV_ENC_LOCK_BITSTREAM = mem::zeroed();
            lock.version = version(self.words, LOCK);
            lock.outputBitstream = self.output;
            lock.set_doNotWait(u32::from(self.signals));
            call!(self.calls, nvEncLockBitstream(self.session, &mut lock))?;
            self.taken.clear();
            if !lock.bitstreamBufferPtr.is_null() {
                self.taken.extend_from_slice(std::slice::from_raw_parts(
                    lock.bitstreamBufferPtr.cast::<u8>(),
                    lock.bitstreamSizeInBytes as usize,
                ));
            }
            let whole = lock.pictureType == api::NV_ENC_PIC_TYPE_IDR;
            if let Err(error) = call!(self.calls, nvEncUnlockBitstream(self.session, self.output)) {
                log::debug!("{error}");
            }
            if self.taken.is_empty() {
                return Err(Error::Screen("the card of NVIDIA encoded an empty picture".into()));
            }
            self.ready = Some(whole);
        }
        Ok(())
    }

    /// The next encoded picture, and whether a decoder can start with it.
    pub fn take(&mut self) -> Option<(bool, &[u8])> {
        let whole = self.ready.take()?;
        Some((whole, &self.taken))
    }

    /// Whether a picture is ready to be taken.
    pub const fn has_one(&self) -> bool {
        self.ready.is_some()
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: what the driver gave is given back once, in the order
        // Apollo does it, and the driver's program is let go of last.
        unsafe {
            if !self.session.is_null() {
                let gone = |undone: Result<(), Error>| {
                    if let Err(error) = undone {
                        log::debug!("{error}");
                    }
                };
                if !self.output.is_null() {
                    gone(call!(self.calls, nvEncDestroyBitstreamBuffer(self.session, self.output)));
                }
                if self.signals {
                    let mut event: api::NV_ENC_EVENT_PARAMS = mem::zeroed();
                    event.version = version(self.words, EVENT);
                    event.completionEvent = self.done.0;
                    gone(call!(self.calls, nvEncUnregisterAsyncEvent(self.session, &mut event)));
                }
                for (_, name) in self.shown.drain(..) {
                    gone(call!(self.calls, nvEncUnregisterResource(self.session, name)));
                }
                gone(call!(self.calls, nvEncDestroyEncoder(self.session)));
            }
            if !self.done.is_invalid() {
                let _ = CloseHandle(self.done);
            }
            let _ = FreeLibrary(self.module);
        }
    }
}

/// The driver's own program, what it can be asked in `words`, and the
/// newest words it says it speaks.
fn library(
    words: u32,
) -> Result<(HMODULE, Box<api::NV_ENCODE_API_FUNCTION_LIST>, Option<u32>), Error> {
    // SAFETY: a program of the driver, looked for where Windows keeps its
    // own and nowhere else; its two functions are the ones the header
    // declares under these names, and the list is as large as it says.
    unsafe {
        let module = LoadLibraryExW(w!("nvEncodeAPI64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|error| {
                Error::Screen(format!(
                    "the driver of NVIDIA has no encoder to load: {}",
                    error.message()
                ))
            })?;
        let speaks =
            GetProcAddress(module, s!("NvEncodeAPIGetMaxSupportedVersion")).and_then(|function| {
                let function: MaxSupportedVersion = mem::transmute(function);
                let mut speaks = 0;
                (function(&mut speaks) == api::NV_ENC_SUCCESS).then_some(speaks)
            });
        let Some(create) = GetProcAddress(module, s!("NvEncodeAPICreateInstance")) else {
            let _ = FreeLibrary(module);
            return Err(Error::Screen("the encoder of NVIDIA's driver cannot be asked".into()));
        };
        let create: CreateInstance = mem::transmute(create);
        let mut calls: Box<api::NV_ENCODE_API_FUNCTION_LIST> = Box::new(mem::zeroed());
        calls.version = version(words, FUNCTION_LIST);
        if let Err(error) = checked("NvEncodeAPICreateInstance", create(&mut *calls)) {
            let _ = FreeLibrary(module);
            return Err(error);
        }
        Ok((module, calls, speaks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKED: Wanted = Wanted {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: Codec::H264,
        colours: Colours { standard: Standard::Rec709, full: false },
    };

    const ABLE: Able = Able { room: true, cabac: true };

    fn settled(wanted: &Wanted, able: Able) -> api::NV_ENC_CONFIG {
        // SAFETY: plain numbers, and zero is one of each.
        let mut config: api::NV_ENC_CONFIG = unsafe { mem::zeroed() };
        settle(&mut config, wanted, able);
        config
    }

    #[test]
    fn a_structure_starts_with_the_number_the_header_gives_it() {
        // As `NVENCAPI_STRUCT_VERSION` of the header of 12.0 computes them.
        assert_eq!(version(WORDS_12, FUNCTION_LIST), 0x7002_000C);
        assert_eq!(version(WORDS_12, CONFIG), 0xF008_000C);
        assert_eq!(version(WORDS_12, INITIALIZE), 0xF005_000C);
        assert_eq!(version(WORDS_12, PRESET), 0xF004_000C);
        assert_eq!(version(WORDS_12, PICTURE), 0xF006_000C);
        assert_eq!(version(WORDS_12, LOCK), 0x7002_000C);
        assert_eq!(version(WORDS_12, REGISTER), 0x7004_000C);
        assert_eq!(version(WORDS_12, MAP_INPUT), 0x7004_000C);
        // And as a driver that speaks 11.0 expects them, where they differ.
        assert_eq!(version(WORDS_11, CONFIG), 0xF007_000B);
        assert_eq!(version(WORDS_11, PICTURE), 0xF004_000B);
        assert_eq!(version(WORDS_11, LOCK), 0x7001_000B);
        assert_eq!(version(WORDS_11, REGISTER), 0x7003_000B);
        assert_eq!(version(WORDS_11, OPEN_SESSION), 0x7001_000B);
        assert_eq!(api::NVENCAPI_VERSION, WORDS_12);
    }

    #[test]
    fn what_the_driver_answers_has_a_name() {
        assert_eq!(named(api::NV_ENC_ERR_INVALID_VERSION), "NV_ENC_ERR_INVALID_VERSION");
        assert_eq!(named(api::NV_ENC_ERR_UNSUPPORTED_DEVICE), "NV_ENC_ERR_UNSUPPORTED_DEVICE");
        assert_eq!(named(api::NV_ENC_ERR_RESOURCE_NOT_MAPPED), "NV_ENC_ERR_RESOURCE_NOT_MAPPED");
        assert_eq!(named(77), "error 77");
        assert!(checked("a call", api::NV_ENC_SUCCESS).is_ok());
        assert!(checked("a call", api::NV_ENC_ERR_GENERIC).is_err());
    }

    #[test]
    fn a_stream_is_set_for_the_least_delay() {
        let config = settled(&ASKED, ABLE);
        assert_eq!(config.gopLength, api::NVENC_INFINITE_GOPLENGTH);
        assert_eq!(config.frameIntervalP, 1);
        let rate = &config.rcParams;
        assert_eq!(rate.rateControlMode, api::NV_ENC_PARAMS_RC_CBR);
        assert_eq!(rate.averageBitRate, 20_000_000);
        // Room for one picture of sixty a second.
        assert_eq!(rate.vbvBufferSize, 333_333);
        assert_eq!(rate.zeroReorderDelay(), 1);
        assert_eq!(rate.enableLookahead(), 0);
        assert_eq!(rate.multiPass, api::NV_ENC_TWO_PASS_QUARTER_RESOLUTION);
        // SAFETY: the settings of H.264 were the ones written.
        let h264 = unsafe { &config.encodeCodecConfig.h264Config };
        assert_eq!(config.profileGUID, H264_HIGH);
        assert_eq!(h264.repeatSPSPPS(), 1);
        assert_eq!(h264.idrPeriod, api::NVENC_INFINITE_GOPLENGTH);
        assert_eq!((h264.sliceMode, h264.sliceModeData), (3, 1));
        assert_eq!(h264.entropyCodingMode, api::NV_ENC_H264_ENTROPY_CODING_MODE_CABAC);
        assert_eq!(h264.maxNumRefFrames, 1);
        let vui = &h264.h264VUIParameters;
        assert_eq!((vui.colourPrimaries, vui.transferCharacteristics, vui.colourMatrix), (1, 1, 1));
        assert_eq!((vui.videoFullRangeFlag, vui.chromaSampleLocationFlag), (0, 1));
    }

    #[test]
    fn a_card_that_can_do_less_is_asked_less() {
        let config = settled(&ASKED, Able { room: false, cabac: false });
        assert_eq!(config.rcParams.vbvBufferSize, 0);
        // SAFETY: the settings of H.264 were the ones written.
        let h264 = unsafe { &config.encodeCodecConfig.h264Config };
        assert_eq!(h264.entropyCodingMode, api::NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC);
    }

    #[test]
    fn the_other_codecs_say_their_colours_too() {
        let full_601 = Colours { standard: Standard::Rec601, full: true };
        let config = settled(&Wanted { codec: Codec::H265, colours: full_601, ..ASKED }, ABLE);
        assert_eq!(config.profileGUID, PROFILE_LEFT_TO_IT);
        // SAFETY: the settings of H.265 were the ones written.
        let hevc = unsafe { &config.encodeCodecConfig.hevcConfig };
        assert_eq!(hevc.repeatSPSPPS(), 1);
        assert_eq!(hevc.maxNumRefFramesInDPB, 1);
        let vui = &hevc.hevcVUIParameters;
        assert_eq!((vui.colourPrimaries, vui.transferCharacteristics, vui.colourMatrix), (6, 6, 6));
        assert_eq!(vui.videoFullRangeFlag, 1);

        let wide = Colours { standard: Standard::Rec2020, full: false };
        let config = settled(&Wanted { codec: Codec::Av1, colours: wide, ..ASKED }, ABLE);
        // SAFETY: the settings of AV1 were the ones written.
        let av1 = unsafe { &config.encodeCodecConfig.av1Config };
        assert_eq!(av1.repeatSeqHdr(), 1);
        assert_eq!(
            (av1.colorPrimaries, av1.transferCharacteristics, av1.matrixCoefficients),
            (9, 14, 9)
        );
        assert_eq!((av1.colorRange, av1.chromaSamplePosition), (0, 1));
        assert_eq!(av1.maxNumRefFramesInDPB, 1);
    }

    /// The bytes of a structure that are no longer zero once `set` wrote
    /// to it, each with where it is.
    fn written<T>(set: impl FnOnce(&mut T)) -> Vec<(usize, u8)> {
        // SAFETY: plain numbers, and zero is one of each; the bytes read
        // are those of the structure, all of them.
        unsafe {
            let mut structure: T = mem::zeroed();
            set(&mut structure);
            std::slice::from_raw_parts((&raw const structure).cast::<u8>(), mem::size_of::<T>())
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, byte)| *byte != 0)
                .collect()
        }
    }

    // Several settings are single bits that share a number. Where each is
    // was read from what the compiler Apollo is built with (GCC of
    // mingw-w64) makes of the same header: a new header must agree.
    #[test]
    fn the_bits_are_where_the_header_puts_them() {
        type Rate = api::NV_ENC_RC_PARAMS;
        assert_eq!(written::<Rate>(|rate| rate.set_enableAQ(1)), [(36, 8)]);
        assert_eq!(written::<Rate>(|rate| rate.set_enableLookahead(1)), [(36, 32)]);
        assert_eq!(written::<Rate>(|rate| rate.set_zeroReorderDelay(1)), [(37, 2)]);
        assert_eq!(written::<Rate>(|rate| rate.lowDelayKeyFrameScale = 1), [(92, 1)]);
        assert_eq!(written::<api::NV_ENC_CONFIG_H264>(|h264| h264.set_repeatSPSPPS(1)), [(1, 16)]);
        assert_eq!(
            written::<api::NV_ENC_CONFIG_HEVC>(|hevc| hevc.set_repeatSPSPPS(1)),
            [(16, 128)]
        );
        assert_eq!(written::<api::NV_ENC_CONFIG_AV1>(|av1| av1.set_repeatSeqHdr(1)), [(16, 32)]);
        assert_eq!(written::<api::NV_ENC_LOCK_BITSTREAM>(|lock| lock.set_doNotWait(1)), [(4, 1)]);
        assert_eq!(
            written::<api::NV_ENC_INITIALIZE_PARAMS>(|start| start.enableEncodeAsync = 1),
            [(60, 1)]
        );
        assert_eq!(
            written::<api::NV_ENC_INITIALIZE_PARAMS>(|start| start.enablePTD = 1),
            [(64, 1)]
        );
    }

    #[test]
    fn an_encoder_that_keeps_failing_is_left_alone() {
        let failed = Failures::none();
        assert!(failed.few());
        // Two pictures failed, then one was encoded: the count starts again.
        assert!(!failed.count(false));
        assert!(!failed.count(false));
        assert!(failed.few());
        assert!(!failed.count(true));
        assert!(!failed.count(false));
        assert!(!failed.count(false));
        assert!(failed.few());
        // The third in a row is the one too many, and is said once.
        assert!(failed.count(false));
        assert!(!failed.few());
        assert!(!failed.count(false));
        assert!(!failed.few());
    }

    // A PC without a card of NVIDIA is told so, and nothing more happens:
    // the runners of the pipeline are such PCs. On a PC that has one, the
    // driver answers and is let go of.
    #[test]
    fn a_pc_without_the_driver_is_told_so() {
        match library(WORDS_11) {
            Ok((module, calls, speaks)) => {
                println!("a driver of NVIDIA answers here, and speaks {speaks:?}");
                assert!(calls.nvEncOpenEncodeSessionEx.is_some());
                // SAFETY: loaded just above, and let go of once.
                let _ = unsafe { FreeLibrary(module) };
            }
            Err(error) => println!("{error}"),
        }
    }
}
