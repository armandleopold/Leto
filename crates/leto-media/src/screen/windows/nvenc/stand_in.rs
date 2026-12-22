//! A driver of NVIDIA's that is none, for the tests.
//!
//! No machine that builds or tests Leto has a card of NVIDIA's, so nothing
//! in `nvenc.rs` was ever answered by a driver. This stands in for one: it
//! answers each call as the header says a driver does, holds what it is
//! given to what the header asks and to the order Apollo keeps, and
//! remembers what it was told. Where Apollo does what the header does not
//! ask for, it is Apollo that is followed: a picture the card did not
//! encode in time is unmapped, and an encoder is ended without being told
//! that no picture follows.
//!
//! With it the encoder runs from the list of what the driver can be asked
//! to the end of a session, before a card is there: every call is made,
//! each one is refused in its turn, and what is given back is counted. Put
//! in the driver's place ([`in_place`]), it is also what the trial before
//! a stream and a stream itself find, so those run as they do on a PC.
//!
//! What it leaves to a card: finding the driver's program in Windows'
//! folder and its two functions in it, and telling a card of NVIDIA's from
//! another.
//!
//! It was written from the same header as the encoder, and by the same
//! reading of it: what was misread there is misread here, and only a card
//! tells that.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    mem, ptr,
    rc::Rc,
};

use windows::{
    Win32::{Foundation::HANDLE, System::Threading::SetEvent},
    core::GUID,
};

use super::{Learnt, api};

/// What the stand-in hands out in place of pointers: numbers that nothing
/// is at, a range of them for each kind of thing.
const SESSIONS: usize = 0x5E55_0000;
const OUTPUT: usize = 0x0B17_0000;
const SHOWN: usize = 0x5403_0000;
const MAPPED: usize = 0x3A99_0000;

/// How the stand-in differs from a driver that does all it is asked.
#[derive(Clone, Copy)]
pub struct Plan {
    /// The call it refuses, by the name the header gives it.
    pub refuses: Option<&'static str>,
    /// The codecs it encodes.
    pub codecs: &'static [GUID],
    /// The largest picture it encodes.
    pub largest: (i32, i32),
    /// It lets the room for bits be chosen.
    pub room: bool,
    /// It packs H.264 the tighter way.
    pub cabac: bool,
    /// It takes another rate while it encodes.
    pub rates: bool,
    /// Its pictures can have ten bits for each number.
    pub ten: bool,
    /// It says when a picture is encoded.
    pub signals: bool,
    /// The picture, counted from none, it never says is encoded.
    pub late: Option<u64>,
    /// The picture it encodes as nothing.
    pub empty: Option<u64>,
    /// It makes a whole picture of the first, and when asked for one.
    pub whole: bool,
}

impl Plan {
    /// A driver that does all it is asked.
    pub const WORKS: Self = Self {
        refuses: None,
        codecs: &[super::H264, super::HEVC, super::AV1],
        largest: (8192, 8192),
        room: true,
        cabac: true,
        rates: true,
        ten: true,
        signals: true,
        late: None,
        empty: None,
        whole: true,
    };
}

/// What an encoder was started with.
pub struct Started {
    /// The words the session is spoken to in.
    pub words: u32,
    pub codec: GUID,
    pub preset: GUID,
    pub tuning: u32,
    /// The size of the pictures, and their shape on a screen.
    pub size: (u32, u32),
    pub shape: (u32, u32),
    /// Pictures a second, as a fraction.
    pub rate: (u32, u32),
    /// The driver is to say when a picture is encoded.
    pub signals: bool,
    /// The driver decides what kind each picture is.
    pub decides: bool,
    /// The settings, as they were when the encoder was started.
    pub config: api::NV_ENC_CONFIG,
}

/// One picture the stand-in was given to encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Given {
    /// It was asked to be whole.
    pub whole: bool,
    /// Its number.
    pub number: u64,
    /// Which of the pictures shown to the driver it is, in the order they
    /// were shown.
    pub shown: usize,
}

/// What the stand-in was told.
#[derive(Clone, Default)]
pub struct Told {
    /// The calls, by the names the header gives them, in the order they
    /// came.
    pub calls: Vec<&'static str>,
    /// What it was asked that the header does not allow, or that Apollo
    /// never does.
    pub wrong: Vec<String>,
    pub started: Option<Rc<Started>>,
    pub given: Vec<Given>,
    /// The rates it was told after it was started, in bits a second, each
    /// with the room for bits that came with it.
    pub rates: Vec<(u32, u32)>,
}

/// One session, and what the encoder holds of it.
struct Session {
    words: u32,
    codec: GUID,
    started: bool,
    signals: bool,
    size: (u32, u32),
    /// The kind of picture it encodes.
    kind: api::NV_ENC_BUFFER_FORMAT,
    /// The signal it was given, or nothing.
    event: *mut c_void,
    /// It has a place for encoded pictures.
    output: bool,
    /// The pictures it was shown, each by where it is, and nothing once
    /// it was told to forget one.
    shown: Vec<Option<usize>>,
    /// Those of them that are mapped.
    mapped: Vec<usize>,
    /// Encoded pictures not read yet: whether each is whole, and its
    /// count.
    waiting: VecDeque<(bool, u64)>,
    /// The encoded picture that is being read.
    locked: bool,
    answer: Vec<u8>,
    pictures: u64,
    /// The number of the last picture.
    last: Option<u64>,
}

impl Session {
    fn new(words: u32) -> Self {
        Self {
            words,
            codec: GUID::zeroed(),
            started: false,
            signals: false,
            size: (0, 0),
            kind: api::NV_ENC_BUFFER_FORMAT_NV12,
            event: ptr::null_mut(),
            output: false,
            shown: Vec::new(),
            mapped: Vec::new(),
            waiting: VecDeque::new(),
            locked: false,
            answer: Vec::new(),
            pictures: 0,
            last: None,
        }
    }

    /// What the encoder holds of this session, besides the session.
    fn holds(&self) -> Vec<&'static str> {
        let mut holds = Vec::new();
        if self.locked {
            holds.push("an encoded picture that is being read");
        }
        if !self.mapped.is_empty() {
            holds.push("a picture that is mapped");
        }
        if self.shown.iter().any(Option::is_some) {
            holds.push("a picture it was shown");
        }
        if !self.event.is_null() {
            holds.push("its signal");
        }
        if self.output {
            holds.push("its place for encoded pictures");
        }
        holds
    }
}

/// The stand-in of one thread: each test has its own.
struct Driver {
    plan: Plan,
    told: Told,
    sessions: Vec<Option<Session>>,
}

thread_local! {
    static DRIVER: RefCell<Driver> = const {
        RefCell::new(Driver {
            plan: Plan::WORKS,
            told: Told {
                calls: Vec::new(),
                wrong: Vec::new(),
                started: None,
                given: Vec::new(),
                rates: Vec::new(),
            },
            sessions: Vec::new(),
        })
    };
}

/// What a driver that does as `plan` says can be asked. The stand-in of
/// this thread starts again: what it was told before is forgotten.
pub fn calls(plan: Plan) -> Box<api::NV_ENCODE_API_FUNCTION_LIST> {
    begin(plan);
    list()
}

/// The stand-in of this thread starts again, and does as `plan` says.
fn begin(plan: Plan) {
    DRIVER.with(|driver| {
        *driver.borrow_mut() = Driver { plan, told: Told::default(), sessions: Vec::new() };
    });
}

/// The stand-in of this thread does as `plan` says from now on. What it
/// was told so far is kept.
pub fn now(plan: Plan) {
    DRIVER.with(|driver| driver.borrow_mut().plan = plan);
}

thread_local! {
    /// What this thread has learnt of the stand-in that is in the driver's
    /// place, when one is.
    static IN_PLACE: Cell<Option<&'static Learnt>> = const { Cell::new(None) };
}

/// The stand-in is in the driver's place for as long as this lives.
pub struct InPlace(());

impl Drop for InPlace {
    fn drop(&mut self) {
        IN_PLACE.set(None);
    }
}

/// Puts a stand-in that does as `plan` says in the driver's place, for the
/// encoders this thread makes until what is returned is dropped: they find
/// it where they look for the driver, take the card they are given for one
/// of NVIDIA's, and know nothing yet of what it can do, whatever was learnt
/// of the card of this PC or of another stand-in.
pub fn in_place(plan: Plan) -> InPlace {
    begin(plan);
    // Kept for good: a few bytes for each test that asks.
    let notes = format!("-of-the-tests-{}-{:?}", std::process::id(), std::thread::current().id())
        .chars()
        .filter(|letter| letter.is_ascii_alphanumeric() || *letter == '-')
        .collect();
    IN_PLACE.set(Some(Box::leak(Box::new(Learnt::new(notes)))));
    InPlace(())
}

/// What was learnt of the stand-in that is in the driver's place on this
/// thread, when one is.
pub fn learnt() -> Option<&'static Learnt> {
    IN_PLACE.get()
}

/// What the stand-in can be asked.
fn list() -> Box<api::NV_ENCODE_API_FUNCTION_LIST> {
    // SAFETY: a list of calls, each of which may be missing: all zero is
    // the list of none.
    let mut calls: Box<api::NV_ENCODE_API_FUNCTION_LIST> = Box::new(unsafe { mem::zeroed() });
    calls.nvEncOpenEncodeSessionEx = Some(open);
    calls.nvEncGetEncodeGUIDCount = Some(count);
    calls.nvEncGetEncodeGUIDs = Some(codecs);
    calls.nvEncGetEncodeCaps = Some(can);
    calls.nvEncGetEncodePresetConfigEx = Some(proposed);
    calls.nvEncInitializeEncoder = Some(start);
    calls.nvEncReconfigureEncoder = Some(again);
    calls.nvEncRegisterAsyncEvent = Some(signal);
    calls.nvEncUnregisterAsyncEvent = Some(no_signal);
    calls.nvEncCreateBitstreamBuffer = Some(output);
    calls.nvEncDestroyBitstreamBuffer = Some(no_output);
    calls.nvEncRegisterResource = Some(shown);
    calls.nvEncUnregisterResource = Some(forgotten);
    calls.nvEncMapInputResource = Some(mapped);
    calls.nvEncUnmapInputResource = Some(unmapped);
    calls.nvEncEncodePicture = Some(encode);
    calls.nvEncLockBitstream = Some(lock);
    calls.nvEncUnlockBitstream = Some(unlock);
    calls.nvEncDestroyEncoder = Some(end);
    calls
}

/// What the stand-in of this thread was told so far.
pub fn told() -> Told {
    DRIVER.with(|driver| driver.borrow().told.clone())
}

/// What is still held of the stand-in of this thread: nothing, once every
/// encoder that spoke to it is dropped.
pub fn held() -> Vec<&'static str> {
    DRIVER.with(|driver| {
        let driver = driver.borrow();
        let mut held = Vec::new();
        for session in driver.sessions.iter().flatten() {
            held.extend(session.holds());
            held.push("a session");
        }
        held
    })
}

/// The number each structure starts with, for a driver spoken to in 11.0
/// and for one spoken to in 12.0: the values of the `_VER` names of the
/// header of each, written out here and not computed as `nvenc.rs` does.
#[derive(Clone, Copy)]
enum Of {
    Session,
    Caps,
    Preset,
    Config,
    Start,
    Again,
    Event,
    Output,
    Shown,
    Mapped,
    Picture,
    Lock,
}

const fn starts_with(words: u32, of: Of) -> u32 {
    let (in_11, in_12) = match of {
        Of::Session | Of::Caps | Of::Event | Of::Output => (0x7001_000B, 0x7001_000C),
        Of::Preset => (0xF004_000B, 0xF004_000C),
        Of::Config => (0xF007_000B, 0xF008_000C),
        Of::Start => (0xF005_000B, 0xF005_000C),
        Of::Again => (0xF001_000B, 0xF001_000C),
        Of::Shown => (0x7003_000B, 0x7004_000C),
        Of::Mapped => (0x7004_000B, 0x7004_000C),
        Of::Picture => (0xF004_000B, 0xF006_000C),
        Of::Lock => (0x7001_000B, 0x7002_000C),
    };
    if words == 12 { in_12 } else { in_11 }
}

/// An encoded picture as far as `nals.rs` reads one: the units a whole
/// picture has in each codec, or the one unit of a picture made from the
/// one before. What the stand-in answers with, byte for byte.
pub fn picture(codec: GUID, whole: bool) -> Vec<u8> {
    let units: &[&[u8]] = if codec == super::AV1 {
        if whole {
            &[&[0x12, 0x00], &[0x0A, 0x02, 0x00, 0x00], &[0x32, 0x02, 0x10, 0x00]]
        } else {
            &[&[0x12, 0x00], &[0x32, 0x02, 0x30, 0x00]]
        }
    } else if codec == super::HEVC {
        if whole {
            &[
                &[0, 0, 0, 1, 0x40, 0x01, 0x0C],
                &[0, 0, 0, 1, 0x42, 0x01, 0x01],
                &[0, 0, 0, 1, 0x44, 0x01, 0xC0],
                &[0, 0, 0, 1, 0x26, 0x01, 0xAF],
            ]
        } else {
            &[&[0, 0, 0, 1, 0x02, 0x01, 0xD0]]
        }
    } else if whole {
        &[
            &[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2A],
            &[0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80],
            &[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21],
        ]
    } else {
        &[&[0, 0, 0, 1, 0x41, 0x9A, 0x21, 0x10]]
    };
    units.concat()
}

/// The picture of H.264 the stand-in answers with.
pub fn h264(whole: bool) -> Vec<u8> {
    picture(super::H264, whole)
}

/// Holds a call to something: what is not as it should be is noted, and
/// the call is refused as a driver refuses one.
macro_rules! hold {
    ($told:expr, $right:expr, $($what:tt)+) => {
        if !$right {
            $told.wrong.push(format!($($what)+));
            return Err(api::NV_ENC_ERR_INVALID_PARAM);
        }
    };
}

/// Answers one call: notes its name, refuses it when the plan says so,
/// and otherwise lets `call` look at it.
fn answer(
    name: &'static str,
    call: impl FnOnce(&Plan, &mut Told, &mut Vec<Option<Session>>) -> Result<(), api::NVENCSTATUS>,
) -> api::NVENCSTATUS {
    DRIVER.with(|driver| {
        let mut driver = driver.borrow_mut();
        let Driver { plan, told, sessions } = &mut *driver;
        told.calls.push(name);
        if plan.refuses == Some(name) {
            return api::NV_ENC_ERR_GENERIC;
        }
        call(plan, told, sessions).err().unwrap_or(api::NV_ENC_SUCCESS)
    })
}

/// The session a call is about, when it is one that is open.
fn of<'a>(
    sessions: &'a mut [Option<Session>],
    told: &mut Told,
    session: *mut c_void,
) -> Result<&'a mut Session, api::NVENCSTATUS> {
    let found = session
        .addr()
        .checked_sub(SESSIONS)
        .and_then(|at| sessions.get_mut(at))
        .and_then(Option::as_mut);
    if found.is_none() {
        told.wrong.push("a call about a session that is not open".to_owned());
    }
    found.ok_or(api::NV_ENC_ERR_INVALID_ENCODERDEVICE)
}

/// `NvEncodeAPIGetMaxSupportedVersion` of the stand-in: it speaks up to
/// 13.0, as the drivers of the newest cards do.
pub unsafe extern "C" fn newest(version: *mut u32) -> api::NVENCSTATUS {
    // SAFETY: the encoder's own number.
    unsafe { *version = 13 << 4 };
    api::NV_ENC_SUCCESS
}

/// `NvEncodeAPICreateInstance` of the stand-in: what it can be asked is
/// written to a list that starts with the number the header gives it, in
/// 11.0 or in 12.0.
pub unsafe extern "C" fn create(asked: *mut api::NV_ENCODE_API_FUNCTION_LIST) -> api::NVENCSTATUS {
    answer("NvEncodeAPICreateInstance", |_, told, _| {
        // SAFETY: the encoder's own list, as the header has it.
        let asked = unsafe { &mut *asked };
        hold!(
            told,
            asked.version == 0x7002_000B || asked.version == 0x7002_000C,
            "what it can be asked, asked for with a list that starts with {:#x}",
            asked.version
        );
        let version = asked.version;
        *asked = *list();
        asked.version = version;
        Ok(())
    })
}

unsafe extern "C" fn open(
    asked: *mut api::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
    session: *mut *mut c_void,
) -> api::NVENCSTATUS {
    answer("nvEncOpenEncodeSessionEx", |_, told, sessions| {
        // SAFETY: the encoder's own structure, as the header has it.
        let asked = unsafe { &*asked };
        let words = asked.apiVersion;
        hold!(told, words == 11 || words == 12, "a session spoken to in {words:#x}");
        hold!(
            told,
            asked.version == starts_with(words, Of::Session),
            "a session asked for with a structure that starts with {:#x}",
            asked.version
        );
        hold!(
            told,
            asked.deviceType == api::NV_ENC_DEVICE_TYPE_DIRECTX && !asked.device.is_null(),
            "a session on no device of Direct3D"
        );
        sessions.push(Some(Session::new(words)));
        // SAFETY: the encoder's own place for the session.
        unsafe { *session = ptr::without_provenance_mut(SESSIONS + sessions.len() - 1) };
        Ok(())
    })
}

unsafe extern "C" fn count(session: *mut c_void, count: *mut u32) -> api::NVENCSTATUS {
    answer("nvEncGetEncodeGUIDCount", |plan, told, sessions| {
        of(sessions, told, session)?;
        // SAFETY: the encoder's own number.
        unsafe { *count = u32::try_from(plan.codecs.len()).unwrap_or(u32::MAX) };
        Ok(())
    })
}

unsafe extern "C" fn codecs(
    session: *mut c_void,
    list: *mut GUID,
    room: u32,
    count: *mut u32,
) -> api::NVENCSTATUS {
    answer("nvEncGetEncodeGUIDs", |plan, told, sessions| {
        of(sessions, told, session)?;
        hold!(
            told,
            room as usize >= plan.codecs.len() && !list.is_null(),
            "room for {room} codecs, of {}",
            plan.codecs.len()
        );
        // SAFETY: the encoder's own list, with the room it says, and its
        // own number.
        unsafe {
            ptr::copy_nonoverlapping(plan.codecs.as_ptr(), list, plan.codecs.len());
            *count = u32::try_from(plan.codecs.len()).unwrap_or(u32::MAX);
        }
        Ok(())
    })
}

unsafe extern "C" fn can(
    session: *mut c_void,
    codec: GUID,
    asked: *mut api::NV_ENC_CAPS_PARAM,
    value: *mut i32,
) -> api::NVENCSTATUS {
    answer("nvEncGetEncodeCaps", |plan, told, sessions| {
        let words = of(sessions, told, session)?.words;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &*asked };
        hold!(
            told,
            asked.version == starts_with(words, Of::Caps),
            "what it can do asked with a structure that starts with {:#x}",
            asked.version
        );
        hold!(told, plan.codecs.contains(&codec), "what it can do with a codec it has not");
        let can = match asked.capsToQuery {
            api::NV_ENC_CAPS_WIDTH_MAX => plan.largest.0,
            api::NV_ENC_CAPS_HEIGHT_MAX => plan.largest.1,
            api::NV_ENC_CAPS_SUPPORT_CUSTOM_VBV_BUF_SIZE => i32::from(plan.room),
            api::NV_ENC_CAPS_SUPPORT_CABAC => i32::from(plan.cabac),
            api::NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE => i32::from(plan.rates),
            api::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE => i32::from(plan.ten),
            api::NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT => i32::from(plan.signals),
            other => {
                told.wrong.push(format!("asked whether it can do {other}, which it knows not"));
                return Err(api::NV_ENC_ERR_INVALID_PARAM);
            }
        };
        // SAFETY: the encoder's own number.
        unsafe { *value = can };
        Ok(())
    })
}

unsafe extern "C" fn proposed(
    session: *mut c_void,
    codec: GUID,
    preset: GUID,
    tuning: api::NV_ENC_TUNING_INFO,
    proposed: *mut api::NV_ENC_PRESET_CONFIG,
) -> api::NVENCSTATUS {
    answer("nvEncGetEncodePresetConfigEx", |plan, told, sessions| {
        let words = of(sessions, told, session)?.words;
        // SAFETY: the encoder's own structure.
        let proposed = unsafe { &mut *proposed };
        hold!(
            told,
            proposed.version == starts_with(words, Of::Preset)
                && proposed.presetCfg.version == starts_with(words, Of::Config),
            "settings asked for with structures that start with {:#x} and {:#x}",
            proposed.version,
            proposed.presetCfg.version
        );
        hold!(told, plan.codecs.contains(&codec), "the settings of a codec it has not");
        hold!(
            told,
            preset == super::FASTEST && tuning == api::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            "the settings of another preset than the fastest, tuned for the least delay"
        );
        // What a driver proposes is not what a stream needs: a whole
        // picture now and then, pictures that wait for later ones, a
        // quality and no rate, bytes of nothing to reach a rate. The
        // encoder has to say otherwise.
        let config = &mut proposed.presetCfg;
        config.gopLength = 250;
        config.frameIntervalP = 3;
        config.rcParams.rateControlMode = api::NV_ENC_PARAMS_RC_CONSTQP;
        config.rcParams.set_enableAQ(1);
        config.rcParams.set_enableLookahead(1);
        // SAFETY: the three settings share their place, and are plain
        // numbers: the one of the codec asked for is written.
        unsafe {
            let of = &mut config.encodeCodecConfig;
            if codec == super::H264 {
                of.h264Config.set_enableFillerDataInsertion(1);
            } else if codec == super::HEVC {
                of.hevcConfig.set_enableFillerDataInsertion(1);
            } else {
                of.av1Config.set_enableBitstreamPadding(1);
            }
        }
        Ok(())
    })
}

unsafe extern "C" fn start(
    session: *mut c_void,
    asked: *mut api::NV_ENC_INITIALIZE_PARAMS,
) -> api::NVENCSTATUS {
    answer("nvEncInitializeEncoder", |plan, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &*asked };
        let words = session.words;
        hold!(told, !session.started, "an encoder started twice");
        hold!(
            told,
            asked.version == starts_with(words, Of::Start),
            "an encoder started with a structure that starts with {:#x}",
            asked.version
        );
        hold!(told, plan.codecs.contains(&asked.encodeGUID), "an encoder of a codec it has not");
        hold!(
            told,
            asked.encodeWidth > 0
                && asked.encodeHeight > 0
                && i64::from(asked.encodeWidth) <= i64::from(plan.largest.0)
                && i64::from(asked.encodeHeight) <= i64::from(plan.largest.1),
            "an encoder of pictures of {}x{}",
            asked.encodeWidth,
            asked.encodeHeight
        );
        hold!(
            told,
            asked.frameRateNum > 0 && asked.frameRateDen > 0,
            "an encoder of {}/{} pictures a second",
            asked.frameRateNum,
            asked.frameRateDen
        );
        hold!(
            told,
            asked.enableEncodeAsync == 0 || (asked.enableEncodeAsync == 1 && plan.signals),
            "an encoder that is to signal, of a driver that cannot"
        );
        hold!(told, !asked.encodeConfig.is_null(), "an encoder with no settings");
        // SAFETY: the settings the encoder points at, which it keeps
        // until this call returns: plain numbers, of which this is a
        // second copy.
        let config = unsafe { ptr::read(asked.encodeConfig) };
        hold!(
            told,
            config.version == starts_with(words, Of::Config),
            "settings that start with {:#x}",
            config.version
        );
        // The header: with no whole picture of the driver's own, no
        // picture may wait for a later one.
        hold!(
            told,
            config.gopLength != api::NVENC_INFINITE_GOPLENGTH || config.frameIntervalP == 1,
            "no whole picture ever, and pictures that wait for later ones"
        );
        // SAFETY: the settings of the codec it is started for, which are
        // plain numbers.
        let (more, given) = unsafe {
            let of = &config.encodeCodecConfig;
            if asked.encodeGUID == super::HEVC {
                (of.hevcConfig.pixelBitDepthMinus8(), of.hevcConfig.pixelBitDepthMinus8())
            } else if asked.encodeGUID == super::AV1 {
                (of.av1Config.pixelBitDepthMinus8(), of.av1Config.inputPixelBitDepthMinus8())
            } else {
                (0, 0)
            }
        };
        hold!(
            told,
            more == given && (more == 0 || (more == 2 && plan.ten)),
            "pictures of {more} bits more than eight, given with {given}"
        );
        session.kind = if more == 2 {
            api::NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        } else {
            api::NV_ENC_BUFFER_FORMAT_NV12
        };
        session.started = true;
        session.codec = asked.encodeGUID;
        session.signals = asked.enableEncodeAsync == 1;
        session.size = (asked.encodeWidth, asked.encodeHeight);
        told.started = Some(Rc::new(Started {
            words,
            codec: asked.encodeGUID,
            preset: asked.presetGUID,
            tuning: asked.tuningInfo,
            size: session.size,
            shape: (asked.darWidth, asked.darHeight),
            rate: (asked.frameRateNum, asked.frameRateDen),
            signals: session.signals,
            decides: asked.enablePTD == 1,
            config,
        }));
        Ok(())
    })
}

unsafe extern "C" fn again(
    session: *mut c_void,
    asked: *mut api::NV_ENC_RECONFIGURE_PARAMS,
) -> api::NVENCSTATUS {
    answer("nvEncReconfigureEncoder", |plan, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &*asked };
        let start = &asked.reInitEncodeParams;
        hold!(
            told,
            session.started && plan.rates,
            "an encoder told another rate that is not started, or cannot take one"
        );
        hold!(
            told,
            session.waiting.is_empty() && !session.locked,
            "an encoder told another rate while it has a picture"
        );
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Again)
                && start.version == starts_with(session.words, Of::Start),
            "another rate told with structures that start with {:#x} and {:#x}",
            asked.version,
            start.version
        );
        hold!(
            told,
            asked.resetEncoder() == 0 && asked.forceIDR() == 0,
            "another rate that costs a whole picture"
        );
        let Some(started) = told.started.clone() else {
            return Err(api::NV_ENC_ERR_INVALID_CALL);
        };
        // The header: what a session was started with may not change, but
        // for a few settings, of which the rate is one.
        hold!(
            told,
            start.encodeGUID == started.codec
                && start.presetGUID == started.preset
                && start.tuningInfo == started.tuning
                && (start.encodeWidth, start.encodeHeight) == started.size
                && (start.darWidth, start.darHeight) == started.shape
                && (start.frameRateNum, start.frameRateDen) == started.rate
                && (start.enableEncodeAsync == 1) == started.signals
                && (start.enablePTD == 1) == started.decides,
            "an encoder told something else than another rate"
        );
        hold!(told, !start.encodeConfig.is_null(), "another rate with no settings");
        // SAFETY: the settings the encoder points at, which it keeps until
        // this call returns.
        let config = unsafe { &*start.encodeConfig };
        hold!(
            told,
            config.version == starts_with(session.words, Of::Config)
                && config.gopLength == started.config.gopLength
                && config.frameIntervalP == started.config.frameIntervalP
                && config.rcParams.rateControlMode == started.config.rcParams.rateControlMode
                && config.rcParams.averageBitRate > 0,
            "other settings than another rate"
        );
        told.rates.push((config.rcParams.averageBitRate, config.rcParams.vbvBufferSize));
        Ok(())
    })
}

unsafe extern "C" fn signal(
    session: *mut c_void,
    asked: *mut api::NV_ENC_EVENT_PARAMS,
) -> api::NVENCSTATUS {
    answer("nvEncRegisterAsyncEvent", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &*asked };
        hold!(
            told,
            session.started && session.signals,
            "a signal given to an encoder that was not started to signal"
        );
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Event),
            "a signal given with a structure that starts with {:#x}",
            asked.version
        );
        hold!(
            told,
            !asked.completionEvent.is_null() && session.event.is_null(),
            "no signal, or a second one"
        );
        session.event = asked.completionEvent;
        Ok(())
    })
}

unsafe extern "C" fn no_signal(
    session: *mut c_void,
    asked: *mut api::NV_ENC_EVENT_PARAMS,
) -> api::NVENCSTATUS {
    answer("nvEncUnregisterAsyncEvent", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &*asked };
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Event),
            "a signal taken back with a structure that starts with {:#x}",
            asked.version
        );
        hold!(
            told,
            !session.event.is_null() && asked.completionEvent == session.event,
            "a signal taken back that was not given"
        );
        session.event = ptr::null_mut();
        Ok(())
    })
}

unsafe extern "C" fn output(
    session: *mut c_void,
    asked: *mut api::NV_ENC_CREATE_BITSTREAM_BUFFER,
) -> api::NVENCSTATUS {
    answer("nvEncCreateBitstreamBuffer", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &mut *asked };
        hold!(
            told,
            session.started && !session.output,
            "a place for encoded pictures before the encoder is started, or a second one"
        );
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Output),
            "a place for encoded pictures asked for with a structure that starts with {:#x}",
            asked.version
        );
        session.output = true;
        asked.bitstreamBuffer = ptr::without_provenance_mut(OUTPUT);
        Ok(())
    })
}

unsafe extern "C" fn no_output(session: *mut c_void, place: *mut c_void) -> api::NVENCSTATUS {
    answer("nvEncDestroyBitstreamBuffer", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        hold!(
            told,
            session.output && place.addr() == OUTPUT,
            "a place for encoded pictures given back that was not made"
        );
        hold!(
            told,
            !session.locked,
            "a place for encoded pictures given back while a picture is read from it"
        );
        session.output = false;
        Ok(())
    })
}

unsafe extern "C" fn shown(
    session: *mut c_void,
    asked: *mut api::NV_ENC_REGISTER_RESOURCE,
) -> api::NVENCSTATUS {
    answer("nvEncRegisterResource", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &mut *asked };
        hold!(told, session.started, "a picture shown to an encoder that is not started");
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Shown),
            "a picture shown with a structure that starts with {:#x}",
            asked.version
        );
        hold!(
            told,
            asked.resourceType == api::NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX
                && asked.bufferFormat == session.kind
                && asked.bufferUsage == api::NV_ENC_INPUT_IMAGE
                && asked.subResourceIndex == 0
                && asked.pitch == 0,
            "a picture shown that is no picture of Direct3D to encode, of brightness and colours"
        );
        hold!(
            told,
            (asked.width, asked.height) == session.size,
            "a picture of {}x{} shown to an encoder of {}x{}",
            asked.width,
            asked.height,
            session.size.0,
            session.size.1
        );
        let picture = asked.resourceToRegister.addr();
        hold!(
            told,
            picture != 0 && !session.shown.contains(&Some(picture)),
            "no picture shown, or one shown twice"
        );
        session.shown.push(Some(picture));
        asked.registeredResource = ptr::without_provenance_mut(SHOWN + session.shown.len() - 1);
        Ok(())
    })
}

unsafe extern "C" fn forgotten(session: *mut c_void, name: *mut c_void) -> api::NVENCSTATUS {
    answer("nvEncUnregisterResource", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        let at = name.addr().wrapping_sub(SHOWN);
        hold!(
            told,
            matches!(session.shown.get(at), Some(Some(_))),
            "a picture to forget that was not shown"
        );
        hold!(told, !session.mapped.contains(&at), "a picture to forget that is still mapped");
        session.shown[at] = None;
        Ok(())
    })
}

unsafe extern "C" fn mapped(
    session: *mut c_void,
    asked: *mut api::NV_ENC_MAP_INPUT_RESOURCE,
) -> api::NVENCSTATUS {
    answer("nvEncMapInputResource", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &mut *asked };
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Mapped),
            "a picture mapped with a structure that starts with {:#x}",
            asked.version
        );
        let at = asked.registeredResource.addr().wrapping_sub(SHOWN);
        hold!(
            told,
            matches!(session.shown.get(at), Some(Some(_))) && !session.mapped.contains(&at),
            "a picture mapped that was not shown, or mapped twice"
        );
        session.mapped.push(at);
        asked.mappedResource = ptr::without_provenance_mut(MAPPED + at);
        asked.mappedBufferFmt = session.kind;
        Ok(())
    })
}

unsafe extern "C" fn unmapped(session: *mut c_void, picture: *mut c_void) -> api::NVENCSTATUS {
    answer("nvEncUnmapInputResource", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        let at = picture.addr().wrapping_sub(MAPPED);
        let place = session.mapped.iter().position(|mapped| *mapped == at);
        hold!(told, place.is_some(), "a picture unmapped that was not mapped");
        session.mapped.retain(|mapped| *mapped != at);
        Ok(())
    })
}

unsafe extern "C" fn encode(
    session: *mut c_void,
    asked: *mut api::NV_ENC_PIC_PARAMS,
) -> api::NVENCSTATUS {
    answer("nvEncEncodePicture", |plan, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &*asked };
        hold!(told, session.started, "a picture given to an encoder that is not started");
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Picture),
            "a picture given with a structure that starts with {:#x}",
            asked.version
        );
        let at = asked.inputBuffer.addr().wrapping_sub(MAPPED);
        hold!(told, session.mapped.contains(&at), "a picture given that is not mapped");
        hold!(
            told,
            asked.bufferFmt == session.kind
                && asked.pictureStruct == api::NV_ENC_PIC_STRUCT_FRAME
                && (asked.inputWidth, asked.inputHeight) == session.size,
            "a picture given that is not a whole frame of brightness and colours, of the size of \
             the encoder"
        );
        hold!(
            told,
            session.output && asked.outputBitstream.addr() == OUTPUT,
            "a picture given with nowhere to leave it encoded"
        );
        // An encoder started to signal is given its signal first, and
        // every picture comes with that one; another comes with none.
        hold!(
            told,
            session.signals != session.event.is_null() && asked.completionEvent == session.event,
            "a picture given with another signal than the one the encoder has"
        );
        hold!(
            told,
            asked.encodePicFlags & !api::NV_ENC_PIC_FLAG_FORCEIDR == 0,
            "a picture given with flags Apollo never gives: {:#x}",
            asked.encodePicFlags
        );
        hold!(
            told,
            session.last.is_none_or(|last| asked.inputTimeStamp > last),
            "pictures numbered backwards"
        );
        // Apollo reads each picture before it gives the next: there is one
        // place for them.
        hold!(
            told,
            !session.locked && session.waiting.is_empty(),
            "a picture given while the one before is not read"
        );
        let asked_whole = asked.encodePicFlags & api::NV_ENC_PIC_FLAG_FORCEIDR != 0;
        let count = session.pictures;
        session.pictures += 1;
        session.last = Some(asked.inputTimeStamp);
        session.waiting.push_back((plan.whole && (count == 0 || asked_whole), count));
        told.given.push(Given { whole: asked_whole, number: asked.inputTimeStamp, shown: at });
        if session.signals && plan.late != Some(count) {
            // SAFETY: the signal the encoder gave, which it keeps for as
            // long as its session.
            let _ = unsafe { SetEvent(HANDLE(session.event)) };
        }
        Ok(())
    })
}

unsafe extern "C" fn lock(
    session: *mut c_void,
    asked: *mut api::NV_ENC_LOCK_BITSTREAM,
) -> api::NVENCSTATUS {
    answer("nvEncLockBitstream", |plan, told, sessions| {
        let session = of(sessions, told, session)?;
        // SAFETY: the encoder's own structure.
        let asked = unsafe { &mut *asked };
        hold!(
            told,
            asked.version == starts_with(session.words, Of::Lock),
            "an encoded picture read with a structure that starts with {:#x}",
            asked.version
        );
        hold!(
            told,
            session.output && asked.outputBitstream.addr() == OUTPUT && !session.locked,
            "an encoded picture read from no place for one, or read twice at once"
        );
        // Apollo: an encoder that signals has signalled by now, and is not
        // waited for again; another is waited for here.
        hold!(
            told,
            asked.doNotWait() == u32::from(session.signals),
            "an encoded picture read with {} for not waiting",
            asked.doNotWait()
        );
        let Some((whole, count)) = session.waiting.pop_front() else {
            told.wrong.push("an encoded picture read when none was given".to_owned());
            return Err(api::NV_ENC_ERR_INVALID_CALL);
        };
        session.answer =
            if plan.empty == Some(count) { Vec::new() } else { picture(session.codec, whole) };
        session.locked = true;
        asked.bitstreamBufferPtr = session.answer.as_mut_ptr().cast();
        asked.bitstreamSizeInBytes = u32::try_from(session.answer.len()).unwrap_or(u32::MAX);
        asked.pictureType = if whole { api::NV_ENC_PIC_TYPE_IDR } else { api::NV_ENC_PIC_TYPE_P };
        asked.outputTimeStamp = count;
        asked.numSlices = 1;
        Ok(())
    })
}

unsafe extern "C" fn unlock(session: *mut c_void, place: *mut c_void) -> api::NVENCSTATUS {
    answer("nvEncUnlockBitstream", |_, told, sessions| {
        let session = of(sessions, told, session)?;
        hold!(
            told,
            session.locked && place.addr() == OUTPUT,
            "an encoded picture given back that was not being read"
        );
        session.locked = false;
        // What was read is no longer the picture: an encoder that reads it
        // after giving it back is found out by what it then holds.
        session.answer.fill(0xDD);
        Ok(())
    })
}

unsafe extern "C" fn end(session: *mut c_void) -> api::NVENCSTATUS {
    answer("nvEncDestroyEncoder", |_, told, sessions| {
        let ended = of(sessions, told, session)?;
        // Apollo gives everything back before it ends its encoder.
        for held in ended.holds() {
            told.wrong.push(format!("an encoder ended that still has {held}"));
        }
        sessions[session.addr() - SESSIONS] = None;
        Ok(())
    })
}
