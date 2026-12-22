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
//! No runner of the pipeline has such a card: there a stand-in answers in
//! the driver's place (`nvenc/stand_in.rs`). A GeForce RTX 5060 Ti did for
//! real, for H.264 and H.265, and AV1 was not seen from one yet. What
//! the stand-in cannot run is small and is kept so: finding the driver's
//! program and its two functions ([`library`]), and telling a card of
//! NVIDIA's from another ([`of_nvidia`]).

use std::{
    ffi::c_void,
    fs,
    io::{self, Write as _},
    mem,
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, Once, PoisonError, atomic::AtomicBool},
    time::{Duration, Instant, UNIX_EPOCH},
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
            Dxgi::Common::DXGI_SAMPLE_DESC,
        },
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{GUID, Interface, s, w},
};

use super::{
    convert::kept_as,
    encode::{Input, vendor},
};
use crate::{
    Error,
    screen::{Colours, Depth, Standard, Wanted, nals},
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
#[cfg(test)]
pub mod stand_in;

/// The number of NVIDIA among the makers of cards.
pub const NVIDIA: u32 = 0x10DE;

/// The versions of its words the driver is spoken to in: 11.0, which every
/// driver since 2021 knows, and 12.0, the first that knows AV1.
const WORDS_11: u32 = 11;
const WORDS_12: u32 = 12;

/// The words a codec is asked for in: the oldest that know it, as Apollo.
const fn spoken(codec: Codec) -> u32 {
    // 11.0 knows nothing of AV1.
    if matches!(codec, Codec::Av1) { WORDS_12 } else { WORDS_11 }
}

/// How long the card may take over one picture, in milliseconds. Apollo
/// waits a tenth of that, which a game that fills the card is enough to
/// pass: a picture that comes late is better than an encoder started again.
const ENCODED_WITHIN: u32 = 1000;

/// An encoder that made so many pictures works: when one is late after
/// them, the card had too much to do.
pub const SETTLED: u64 = 60;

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
const RECONFIGURE: Structure = marked(1, 1);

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

/// So many failures, none more than [`FORGIVEN_AFTER`] after the one
/// before, and the encoder of NVIDIA is left alone until Leto starts again.
/// A picture that fails ends its stream, which is started again a second
/// later, and the pictures encoded in between forgive nothing: an encoder
/// that fails at the same picture of every stream would otherwise be
/// started again for ever, and Windows' own never asked.
const FAILS_FOR_GOOD: u32 = 3;

/// A failure this long after the one before is a first one again.
const FORGIVEN_AFTER: Duration = Duration::from_secs(600);

/// The failures of the encoder of NVIDIA that count, and when the last one
/// was.
struct Failures(Mutex<(u32, Option<Instant>)>);

impl Failures {
    const fn none() -> Self {
        Self(Mutex::new((0, None)))
    }

    /// Whether they are few enough for the encoder to be tried again.
    fn few(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).0 < FAILS_FOR_GOOD
    }

    /// Counts a failure at `now`, and says whether it is the one too many.
    fn count(&self, now: Instant) -> bool {
        let mut failed = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (before, last) = *failed;
        if before >= FAILS_FOR_GOOD {
            // Said once.
            return false;
        }
        let lately = last.is_some_and(|last| now.saturating_duration_since(last) < FORGIVEN_AFTER);
        let count = if lately { before + 1 } else { 1 };
        *failed = (count, Some(now));
        count == FAILS_FOR_GOOD
    }
}

/// What the encoder of NVIDIA is tried with: a codec, and whether its
/// pictures have ten bits for each number.
pub type Asked = (Codec, bool);

/// All of them, the best first. H.264 has ten bits on few cards, and in no
/// decoder of a card.
const EVERY: [Asked; 5] = [
    (Codec::Av1, false),
    (Codec::H265, false),
    (Codec::H264, false),
    (Codec::Av1, true),
    (Codec::H265, true),
];

/// One of them in words.
fn called((codec, ten): Asked) -> String {
    format!("{}{}", codec.name(), if ten { " in ten bits" } else { "" })
}

/// What a run of Leto learns of the encoder of NVIDIA of its PC.
pub struct Learnt {
    /// The failures in its streams that count.
    failed: Failures,
    /// What it was tried with, and whether it took each.
    proven: Mutex<Vec<(Asked, bool)>>,
    /// AV1 failed in a stream, and is offered no more.
    pub av1_failed: AtomicBool,
    /// What the notes of its trials are named with, after the codec:
    /// nothing, and something of their own for the tests.
    notes: String,
}

impl Learnt {
    const fn new(notes: String) -> Self {
        Self {
            failed: Failures::none(),
            proven: Mutex::new(Vec::new()),
            av1_failed: AtomicBool::new(false),
            notes,
        }
    }

    /// Where it is written, for as long as `this` Leto tries a codec, that
    /// it does: a driver that brings Leto down in the trial, or never
    /// answers it, leaves that note behind, and so does a Leto that is
    /// ended for any other reason meanwhile. The Leto started next looks
    /// for it. In Windows' folder for what does not last. One for each
    /// codec, so that the note left says which was being tried, and for
    /// each Leto, so that another one, run on the same PC, neither writes
    /// over the notes of this one nor takes them away.
    fn note_of(&self, (codec, ten): Asked, this: &str) -> PathBuf {
        let ten = if ten { "-10bit" } else { "" };
        let codec = match codec {
            Codec::H264 => "h264",
            Codec::H265 => "h265",
            Codec::Av1 => "av1",
        };
        std::env::temp_dir().join(format!("leto-nvenc-trial-{codec}{ten}-{this}{}.txt", self.notes))
    }

    /// The notes `this` Leto left of trials that never came back, and the
    /// codecs they were for. Those in `tried` are not looked at: their
    /// trials came back in this run, and a note of one of them is one that
    /// could not be taken away.
    fn left_by(&self, this: &str, tried: &[(Asked, bool)]) -> Vec<(Asked, PathBuf)> {
        EVERY
            .into_iter()
            .filter(|codec| !tried.iter().any(|(tried, _)| tried == codec))
            .map(|codec| (codec, self.note_of(codec, this)))
            .filter(|(_, note)| left_behind(note))
            .collect()
    }
}

/// That of this run.
static LEARNT: Learnt = Learnt::new(String::new());

/// What was learnt of the driver that is asked: the one of this PC, or the
/// stand-in a test put in its place.
pub fn learnt() -> &'static Learnt {
    #[cfg(test)]
    if let Some(learnt) = stand_in::learnt() {
        return learnt;
    }
    &LEARNT
}

/// Whether the card of `device` is one of NVIDIA.
fn of_nvidia(device: &ID3D11Device) -> bool {
    // The tests have a stand-in for the driver, and no such card.
    #[cfg(test)]
    if stand_in::learnt().is_some() {
        return true;
    }
    vendor(device) == Some(NVIDIA)
}

/// Whether the encoder of NVIDIA is tried before Windows' own. It is,
/// unless `LETO_HOST_NVENC=0` says otherwise, which is the way to compare
/// the two, and unless it failed several times in a short while.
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
    learnt().failed.few()
}

/// Notes whether the encoder of NVIDIA made a picture of the one it was
/// given.
pub fn note(encoded: bool) {
    if !encoded && learnt().failed.count(Instant::now()) {
        log::warn!(
            "the encoder of NVIDIA failed {FAILS_FOR_GOOD} times, none more than {} minutes \
             after the one before: it is left alone, and Windows' own encoders are used until \
             Leto is started again",
            FORGIVEN_AFTER.as_secs() / 60
        );
    }
}

/// The size of the pictures the encoder is tried with.
const TRIAL: (u32, u32) = (1280, 720);

/// What tells this Leto from another, in the names of its notes: the size
/// of its program, and when it was written. A newer Leto tries again what
/// an older one died of.
fn this_leto() -> String {
    std::env::current_exe().and_then(fs::metadata).map_or_else(
        // A program that cannot be read is the same one each time.
        |_| "0-0".to_owned(),
        |program| {
            let written = program
                .modified()
                .ok()
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_secs());
            format!("{}-{written}", program.len())
        },
    )
}

/// What a note says for as long as its trial runs, for whoever opens it.
/// Leto itself only looks for what a note is made to say afterwards.
const TRIED_NOW: &str = "Leto wrote this before it tried the encoder of NVIDIA, and takes it away \
                         when the trial ends. A trial that never ends leaves it here, and that \
                         Leto then leaves the encoder alone until this file is deleted.";

/// What a note is made to say when its trial came back and it cannot be
/// taken away.
const CAME_BACK: &str = "came back";

/// Whether the note at `note` is that of a trial that never came back: it
/// is there, and was not made to say that its trial did. One that is there
/// and cannot be read is taken for one: what cannot be known is not tried.
fn left_behind(note: &Path) -> bool {
    match fs::read(note) {
        Ok(said) => said != CAME_BACK.as_bytes(),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// Writes the note at `note`, and has Windows put it on the disk before
/// the trial starts: a driver that takes the whole PC down, and not Leto
/// alone, would otherwise take with it a note that Windows still kept in
/// memory.
fn written(note: &Path) -> io::Result<()> {
    let mut file = fs::File::create(note)?;
    file.write_all(TRIED_NOW.as_bytes())?;
    if let Err(error) = file.sync_all() {
        // It is written all the same, which is enough when Leto alone goes
        // down.
        log::debug!(
            "Windows did not say that the note of the trial at {} is on the disk: {error}",
            note.display()
        );
    }
    Ok(())
}

/// Runs `trial` with a note of it at `note` for as long as it runs: a trial
/// that never comes back leaves it behind.
fn noted<T>(note: &Path, trial: impl FnOnce() -> T) -> T {
    // Without a note the trial is run all the same: a folder that cannot
    // be written to is no reason to leave the card alone.
    if let Err(error) = written(note) {
        log::warn!(
            "the note of a trial of the encoder of NVIDIA could not be written at {} ({error}): \
             should the driver take Leto down in that trial, Leto may try it again at its next \
             start. LETO_HOST_NVENC=0 leaves that encoder alone",
            note.display()
        );
    }
    let said = trial();
    // A note that stayed would say at the next start that this trial never
    // came back. One that cannot be taken away, because something else
    // holds it, is at least made to say otherwise.
    if let Err(error) = fs::remove_file(note)
        && error.kind() != io::ErrorKind::NotFound
        && fs::write(note, CAME_BACK).is_err()
        && left_behind(note)
    {
        log::warn!(
            "the note of a trial that ended is still at {} ({error}): until it is deleted, this \
             Leto leaves the encoder of NVIDIA alone at its next starts",
            note.display()
        );
    }
    said
}

/// Whether the card of `device` was seen to encode what is `asked` with
/// the encoder of NVIDIA: two pictures, a whole one and one made from it, are
/// taken all the way through it, once for each. Whatever fails then
/// fails before a stream, and Windows' own encoders are used as before.
///
/// Nothing here was ever answered by a card, so a trial that takes Leto
/// down with it is thought of too: it leaves a note, and the same Leto
/// tries no codec at its next starts, since what took it down once may
/// well not depend on the codec, and would take it down once more for
/// each. Without the note, a PC set to be streamed would lose its Leto at
/// every start, before anyone could switch that off.
pub fn proven(device: &ID3D11Device, asked: Asked) -> bool {
    if !of_nvidia(device) {
        return false;
    }
    let learnt = learnt();
    // Held for as long as the trial runs: whoever asks meanwhile waits for
    // what it says, and runs none.
    let mut proven = learnt.proven.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, known)) = proven.iter().find(|(tried, _)| *tried == asked) {
        return *known;
    }
    let this = this_leto();
    let left = learnt.left_by(&this, &proven);
    if !left.is_empty() {
        let codecs: Vec<String> = left.iter().map(|(left, _)| called(*left)).collect();
        let notes: Vec<String> = left.iter().map(|(_, note)| note.display().to_string()).collect();
        log::warn!(
            "the note of a trial of the encoder of NVIDIA, for {}, was still there from an \
             earlier run of Leto: the driver took Leto or the PC down or never answered, Leto \
             was ended while the trial ran, or the note could not be taken away when it ended. \
             This Leto leaves that encoder alone, whatever the codec, and Windows' own encoders \
             are used. A newer Leto tries it again by itself. For this one to try it again, \
             delete {} and start Leto again",
            codecs.join(" and "),
            notes.join(" and ")
        );
        // Every codec is answered for at once, and this is said once. A
        // codec that was only noted as it is asked would be passed over the
        // next time the notes are looked at, as one whose trial came back,
        // and its note with it: the codec asked next would be tried.
        for other in EVERY {
            if !proven.iter().any(|(tried, _)| *tried == other) {
                proven.push((other, false));
            }
        }
        return false;
    }
    let known = match noted(&learnt.note_of(asked, &this), || trial(device, asked)) {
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
            log::warn!(
                "{error}: it is left alone for {} until Leto is started again",
                called(asked)
            );
            false
        }
    };
    proven.push((asked, known));
    known
}

/// Takes two pictures of nothing through the encoder of the card, and says
/// what it is and how long the second took.
fn trial(device: &ID3D11Device, (codec, ten): Asked) -> Result<(String, Duration), Error> {
    let wanted = Wanted {
        width: TRIAL.0,
        height: TRIAL.1,
        fps: 60,
        bitrate_kbps: 10_000,
        codec,
        colours: Colours::default(),
        full_colour: false,
        hdr: ten,
    };
    let depth = if ten { Depth::Hdr } else { Depth::Eight };
    let mut encoder = Encoder::new(device, &wanted, depth)?;
    through(&mut encoder, device, &wanted)
}

/// A picture of nothing, of the kind the encoder is given.
fn blank(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    depth: Depth,
) -> Result<ID3D11Texture2D, Error> {
    let described = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: kept_as(depth),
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
    picture.ok_or_else(|| Error::Screen("the card made no trial picture".to_owned()))
}

/// Takes two pictures of nothing through `encoder`, which was made for
/// pictures as `wanted`: the first has to be one a decoder can start with.
fn through(
    encoder: &mut Encoder,
    device: &ID3D11Device,
    wanted: &Wanted,
) -> Result<(String, Duration), Error> {
    let picture = blank(device, wanted.width, wanted.height, encoder.depth)?;
    encoder.encode(Input::OnCard(&picture), true)?;
    // A device starts with such a picture, and with nothing else.
    let starts = encoder.take().is_some_and(|(whole, first)| {
        whole && nals::starts_anew(wanted.codec, first) && nals::says_how(wanted.codec, first)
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
const fn colours(colours: Colours, depth: Depth) -> (u32, u32, u32) {
    if matches!(depth, Depth::Hdr) {
        return (
            api::NV_ENC_VUI_COLOR_PRIMARIES_BT2020,
            api::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE2084,
            api::NV_ENC_VUI_MATRIX_COEFFS_BT2020_NCL,
        );
    }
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
    /// The bits of the pictures can change while it encodes.
    rates: bool,
    /// Its pictures can have ten bits for each number.
    ten: bool,
}

/// The bits the pictures get: `kbps` kilobits a second.
fn share(rate: &mut api::NV_ENC_RC_PARAMS, kbps: u32, fps: u32, able: Able) {
    let bits = kbps.saturating_mul(1000);
    rate.averageBitRate = bits;
    if able.room {
        // Room for one picture: none is larger than its share, so none
        // waits on the network for the one before.
        rate.vbvBufferSize = bits / fps.max(1);
    }
}

/// The settings of one stream, written over those the driver proposes for
/// the fastest preset.
fn settle(config: &mut api::NV_ENC_CONFIG, wanted: &Wanted, depth: Depth, able: Able) {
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
    share(rate, wanted.bitrate_kbps, wanted.fps, able);

    let (primaries, transfer, matrix) = colours(wanted.colours, depth);
    // Two more than eight.
    let more = depth.bits() - 8;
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
                // Nothing is added to a picture to reach the rate.
                h264.set_enableFillerDataInsertion(0);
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
                hevc.set_pixelBitDepthMinus8(more);
                hevc.set_repeatSPSPPS(1);
                hevc.idrPeriod = api::NVENC_INFINITE_GOPLENGTH;
                hevc.sliceMode = 3;
                hevc.sliceModeData = 1;
                hevc.set_enableFillerDataInsertion(0);
                hevc.maxNumRefFramesInDPB = 1;
                hevc.numRefL0 = api::NV_ENC_NUM_REF_FRAMES_1;
                said(&mut hevc.hevcVUIParameters);
            }
            Codec::Av1 => {
                let av1 = &mut config.encodeCodecConfig.av1Config;
                av1.set_inputPixelBitDepthMinus8(more);
                av1.set_pixelBitDepthMinus8(more);
                av1.set_repeatSeqHdr(1);
                av1.idrPeriod = api::NVENC_INFINITE_GOPLENGTH;
                av1.set_enableBitstreamPadding(0);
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
/// What Windows finds in a program under a name, before it is known what
/// it is.
type Found = unsafe extern "system" fn() -> isize;

/// What an encoder was started with, and its settings.
struct Settled {
    start: api::NV_ENC_INITIALIZE_PARAMS,
    settings: Box<api::NV_ENC_PRESET_CONFIG>,
    fps: u32,
    able: Able,
}

/// One stream's pictures, encoded by the card of NVIDIA.
pub struct Encoder {
    /// The driver's own program, to let go of at the end, and what it can
    /// be asked.
    module: Option<HMODULE>,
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
    depth: Depth,
    said: String,
    /// What it was started with, to say it again with another rate: a card
    /// that can take one is told all of it anew.
    settled: Option<Box<Settled>>,
    /// Pictures given so far.
    number: u64,
    /// The picture last encoded, and whether it is whole and not taken.
    taken: Vec<u8>,
    ready: Option<bool>,
    /// A picture was given to the card and not read back from it: the
    /// card may still be at it, and what it says next is about that one.
    spoilt: bool,
    /// The card did not encode a picture in time.
    late: bool,
    /// The card itself, which the driver works on for as long as the
    /// encoder lasts: Apollo keeps its hold on it too.
    _card: ID3D11Device,
}

// SAFETY: the driver lets any thread call a session, one at a time, and the
// encoder takes `&mut self` for all it does. The pictures are objects of a
// device told to protect itself from several threads.
unsafe impl Send for Encoder {}

impl Encoder {
    /// An encoder of pictures as `wanted`, on the card of `device` when it
    /// is one of NVIDIA and its driver takes the codec, with numbers of
    /// `depth`.
    pub fn new(device: &ID3D11Device, wanted: &Wanted, depth: Depth) -> Result<Self, Error> {
        if !of_nvidia(device) {
            return Err(Error::Screen("the card that shows the screen is not NVIDIA's".into()));
        }
        let words = spoken(wanted.codec);
        let (module, (calls, speaks)) = library(words)?;
        Self::over(module, calls, words, speaks, device, wanted, depth)
    }

    /// An encoder that asks `calls` of a driver, in `words`: those of the
    /// driver of the card, or those of the stand-in the tests have.
    fn over(
        module: Option<HMODULE>,
        calls: Box<api::NV_ENCODE_API_FUNCTION_LIST>,
        words: u32,
        speaks: Option<u32>,
        device: &ID3D11Device,
        wanted: &Wanted,
        depth: Depth,
    ) -> Result<Self, Error> {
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
            depth,
            said: String::new(),
            settled: None,
            number: 0,
            taken: Vec::new(),
            ready: None,
            spoilt: false,
            late: false,
            _card: device.clone(),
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
                rates: can(api::NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE) != 0,
                ten: self.depth != Depth::Eight
                    && wanted.codec != Codec::H264
                    && can(api::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE) != 0,
            };
            if self.depth != Depth::Eight && !able.ten {
                return Err(Error::Screen(format!(
                    "the card of NVIDIA does not encode {} in ten bits",
                    wanted.codec.name()
                )));
            }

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
            settle(&mut proposed.presetCfg, wanted, self.depth, able);
            start.encodeConfig = &mut proposed.presetCfg;
            call!(self.calls, nvEncInitializeEncoder(self.session, &mut start))?;
            if able.rates {
                let settled = Settled { start, settings: proposed, fps: wanted.fps, able };
                self.settled = Some(Box::new(settled));
            }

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
                "NVIDIA's own encoder, NVENC ({}{}, fastest preset, least delay, two looks{room}, \
                 spoken to in {}.0{driver})",
                wanted.codec.name(),
                match self.depth {
                    Depth::Eight => "",
                    Depth::Ten => " in ten bits",
                    Depth::Hdr => " in HDR",
                },
                words & 0xFF
            );
        }
        Ok(())
    }

    /// Gives the pictures `kbps` kilobits a second from the next one on.
    /// The encoder is not started again, and what it makes next is made
    /// from the picture before as if nothing had changed. A driver that
    /// refuses goes on as it was.
    pub fn set_bitrate(&mut self, kbps: u32) -> Result<(), Error> {
        let Some(settled) = &mut self.settled else {
            return Err(Error::Screen(
                "the card of NVIDIA does not change its rate while it encodes".into(),
            ));
        };
        share(&mut settled.settings.presetCfg.rcParams, kbps, settled.fps, settled.able);
        // SAFETY: a structure made here in full, which points at settings
        // kept by this encoder. No picture is with the card meanwhile:
        // each one is read back before `encode` returns.
        unsafe {
            let mut again: api::NV_ENC_RECONFIGURE_PARAMS = mem::zeroed();
            again.version = version(self.words, RECONFIGURE);
            // Plain numbers, of which this is a second copy.
            again.reInitEncodeParams = ptr::read(&settled.start);
            again.reInitEncodeParams.encodeConfig = &mut settled.settings.presetCfg;
            call!(self.calls, nvEncReconfigureEncoder(self.session, &mut again))
        }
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
            register.bufferFormat = match self.depth {
                Depth::Eight => api::NV_ENC_BUFFER_FORMAT_NV12,
                Depth::Ten | Depth::Hdr => api::NV_ENC_BUFFER_FORMAT_YUV420_10BIT,
            };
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
    ///
    /// An encoder that failed at a picture it had given to the card encodes
    /// no other: it is dropped, and another one made, as Apollo does.
    pub fn encode(&mut self, input: Input<'_>, whole: bool) -> Result<(), Error> {
        let Input::OnCard(picture) = input else {
            return Err(Error::Screen(
                "the encoder of NVIDIA takes its pictures on the card only".into(),
            ));
        };
        if self.spoilt {
            return Err(Error::Screen(
                "the encoder of NVIDIA failed at a picture, and encodes no other".into(),
            ));
        }
        let name = self.known(picture)?;
        // SAFETY: structures made here in full, each alive until the call
        // it is passed to returns, and what the card encoded is copied
        // before it is given back. The picture is mapped until the card
        // has encoded it. When the card does not say so in time, it is
        // unmapped all the same, as Apollo does, and the encoder then asks
        // the driver for nothing more than to be undone.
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
            // The card has it from here, until it is read back.
            self.spoilt = true;

            if self.signals && WaitForSingleObject(self.done, ENCODED_WITHIN) != WAIT_OBJECT_0 {
                self.late = true;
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
            self.spoilt = false;
            self.ready = Some(whole);
        }
        Ok(())
    }

    /// The next encoded picture, and whether a decoder can start with it.
    pub fn take(&mut self) -> Option<(bool, &[u8])> {
        let whole = self.ready.take()?;
        Some((whole, &self.taken))
    }

    /// Whether this encoder worked, and stopped only because the card had
    /// too much else to do: another one may well work.
    pub const fn overtaken(&self) -> bool {
        // The late picture is counted too.
        self.late && self.number > SETTLED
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
            if let Some(module) = self.module {
                let _ = FreeLibrary(module);
            }
        }
    }
}

/// What a driver can be asked, and the newest words it says it speaks.
type Listed = (Box<api::NV_ENCODE_API_FUNCTION_LIST>, Option<u32>);

/// The driver's own program, what it can be asked in `words`, and the
/// newest words it says it speaks. No program comes with the stand-in the
/// tests put in the driver's place.
fn library(words: u32) -> Result<(Option<HMODULE>, Listed), Error> {
    #[cfg(test)]
    if stand_in::learnt().is_some() {
        // SAFETY: the two functions of the stand-in, which are as the
        // header declares those of the driver.
        return unsafe { listed(words, Some(stand_in::newest), stand_in::create) }
            .map(|listed| (None, listed));
    }
    // SAFETY: a program of the driver, looked for where Windows keeps its
    // own and nowhere else; its two functions are the ones the header
    // declares under these names.
    unsafe {
        let module = LoadLibraryExW(w!("nvEncodeAPI64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|error| {
                Error::Screen(format!(
                    "the driver of NVIDIA has no encoder to load: {}",
                    error.message()
                ))
            })?;
        let newest = GetProcAddress(module, s!("NvEncodeAPIGetMaxSupportedVersion"))
            .map(|found| mem::transmute::<Found, MaxSupportedVersion>(found));
        let Some(create) = GetProcAddress(module, s!("NvEncodeAPICreateInstance")) else {
            let _ = FreeLibrary(module);
            return Err(Error::Screen("the encoder of NVIDIA's driver cannot be asked".into()));
        };
        let create = mem::transmute::<Found, CreateInstance>(create);
        match listed(words, newest, create) {
            Ok(listed) => Ok((Some(module), listed)),
            Err(error) => {
                let _ = FreeLibrary(module);
                Err(error)
            }
        }
    }
}

/// Asks a driver what it can be asked in `words`, and the newest words it
/// speaks, of its two functions: Apollo's `init_library`, and one question
/// more, for the log.
///
/// # Safety
///
/// `newest` and `create` are what the header declares as
/// `NvEncodeAPIGetMaxSupportedVersion` and `NvEncodeAPICreateInstance`.
unsafe fn listed(
    words: u32,
    newest: Option<MaxSupportedVersion>,
    create: CreateInstance,
) -> Result<Listed, Error> {
    // SAFETY: the two functions are the header's, each is given a place of
    // its own to write to, and the list is as large as its version says.
    unsafe {
        let speaks = newest.and_then(|newest| {
            let mut speaks = 0;
            (newest(&mut speaks) == api::NV_ENC_SUCCESS).then_some(speaks)
        });
        let mut calls: Box<api::NV_ENCODE_API_FUNCTION_LIST> = Box::new(mem::zeroed());
        calls.version = version(words, FUNCTION_LIST);
        checked("NvEncodeAPICreateInstance", create(&mut *calls))?;
        Ok((calls, speaks))
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::{
        super::tests::software_card,
        stand_in::{Given, Plan},
        *,
    };

    /// What Windows is told when a file is opened that others may still
    /// read, and may neither write to nor take away (`FILE_SHARE_READ`
    /// alone).
    const READ: u32 = 0x1;
    /// The same, when others may write to it too (`FILE_SHARE_WRITE`), and
    /// still not take it away (no `FILE_SHARE_DELETE`).
    const READ_AND_WRITTEN: u32 = READ | 0x2;

    const ASKED: Wanted = Wanted {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: Codec::H264,
        colours: Colours { standard: Standard::Rec709, full: false },
        full_colour: false,
        hdr: false,
    };

    const ABLE: Able = Able { room: true, cabac: true, rates: true, ten: true };

    fn settled(wanted: &Wanted, able: Able) -> api::NV_ENC_CONFIG {
        // SAFETY: plain numbers, and zero is one of each.
        let mut config: api::NV_ENC_CONFIG = unsafe { mem::zeroed() };
        let depth = if wanted.hdr { Depth::Hdr } else { Depth::Eight };
        settle(&mut config, wanted, depth, able);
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
        // And as a driver that speaks 11.0 expects them, where they differ,
        // and for the list of what it can be asked, which comes first.
        assert_eq!(version(WORDS_11, FUNCTION_LIST), 0x7002_000B);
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
        let config = settled(&ASKED, Able { room: false, cabac: false, rates: false, ten: false });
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

    #[test]
    fn hdr_is_asked_for_in_ten_bits_and_said_in_the_stream() {
        let config = settled(&Wanted { codec: Codec::H265, hdr: true, ..ASKED }, ABLE);
        // SAFETY: the settings of H.265 were the ones written.
        let hevc = unsafe { &config.encodeCodecConfig.hevcConfig };
        assert_eq!(hevc.pixelBitDepthMinus8(), 2);
        let vui = &hevc.hevcVUIParameters;
        assert_eq!(
            (vui.colourPrimaries, vui.transferCharacteristics, vui.colourMatrix),
            (9, 16, 9)
        );
        assert_eq!(vui.videoFullRangeFlag, 0);
        let config = settled(&Wanted { codec: Codec::Av1, hdr: true, ..ASKED }, ABLE);
        // SAFETY: the settings of AV1 were the ones written.
        let av1 = unsafe { &config.encodeCodecConfig.av1Config };
        assert_eq!((av1.pixelBitDepthMinus8(), av1.inputPixelBitDepthMinus8()), (2, 2));
        assert_eq!(
            (av1.colorPrimaries, av1.transferCharacteristics, av1.matrixCoefficients),
            (9, 16, 9)
        );
        // And nothing of it without.
        let config = settled(&Wanted { codec: Codec::H265, ..ASKED }, ABLE);
        // SAFETY: as above.
        assert_eq!(unsafe { config.encodeCodecConfig.hevcConfig.pixelBitDepthMinus8() }, 0);
    }

    #[test]
    fn pictures_of_ten_bits_go_through_where_the_card_takes_them() {
        for codec in [Codec::H265, Codec::Av1] {
            let wanted = Wanted { codec, hdr: true, ..ASKED };
            let (encoder, device) = stood_in(Plan::WORKS, &wanted);
            let mut encoder = encoder.expect("an encoder");
            through(&mut encoder, &device, &wanted).expect("two pictures go through");
            assert!(encoder.described().contains(" in HDR,"), "{}", encoder.described());
            drop(encoder);
            assert_eq!(left(), NOTHING, "{}", codec.name());
            let (encoder, _device) = stood_in(Plan { ten: false, ..Plan::WORKS }, &wanted);
            let error = encoder.err().expect("a card without them").to_string();
            assert!(error.contains("in ten bits"), "{error}");
            assert_eq!(left(), NOTHING, "{}", codec.name());
        }
        // Each is tried apart, with a note of its own.
        let device = software_card();
        let _stood_in = stand_in::in_place(Plan { ten: false, ..Plan::WORKS });
        assert!(!proven(&device, (Codec::H265, true)));
        assert!(proven(&device, (Codec::H265, false)));
        let learnt = stand_in::learnt().expect("the stand-in is in place");
        assert_ne!(
            learnt.note_of((Codec::H265, true), "a"),
            learnt.note_of((Codec::H265, false), "a")
        );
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
        assert_eq!(
            written::<api::NV_ENC_CONFIG_H264>(|h264| h264.set_enableFillerDataInsertion(1)),
            [(2, 2)]
        );
        assert_eq!(
            written::<api::NV_ENC_CONFIG_HEVC>(|hevc| hevc.set_enableFillerDataInsertion(1)),
            [(17, 64)]
        );
        assert_eq!(
            written::<api::NV_ENC_CONFIG_AV1>(|av1| av1.set_enableBitstreamPadding(1)),
            [(17, 2)]
        );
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
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        // Two failures, then none for a long while: the next is a first one.
        assert!(!failed.count(at(0)));
        assert!(!failed.count(at(1)));
        assert!(failed.few());
        let later = 1 + FORGIVEN_AFTER.as_secs();
        assert!(!failed.count(at(later)));
        assert!(failed.few());
        // A stream that fails at its hundredth picture is started again a
        // second later, and fails at its hundredth again: the pictures it
        // encoded in between forgive nothing, and the third failure is the
        // one too many. It is said once.
        assert!(!failed.count(at(later + 3)));
        assert!(failed.few());
        assert!(failed.count(at(later + 6)));
        assert!(!failed.few());
        assert!(!failed.count(at(later + 9)));
        // And nothing is forgiven afterwards: until Leto starts again.
        assert!(!failed.count(at(later + 9 + 2 * FORGIVEN_AFTER.as_secs())));
        assert!(!failed.few());
    }

    // A PC without a card of NVIDIA is told so, and nothing more happens:
    // the runners of the pipeline are such PCs. On a PC that has one, the
    // driver answers and is let go of.
    #[test]
    fn a_pc_without_the_driver_is_told_so() {
        match library(WORDS_11) {
            Ok((module, (calls, speaks))) => {
                println!("a driver of NVIDIA answers here, and speaks {speaks:?}");
                assert!(calls.nvEncOpenEncodeSessionEx.is_some());
                let module = module.expect("the program of the driver");
                // SAFETY: loaded just above, and let go of once.
                let _ = unsafe { FreeLibrary(module) };
            }
            Err(error) => println!("{error}"),
        }
    }

    #[test]
    fn a_trial_that_never_came_back_leaves_its_note_to_the_same_leto() {
        let learnt = Learnt::new(format!("-of-the-tests-{}", std::process::id()));
        let note = learnt.note_of((Codec::H265, false), "this-Leto");
        let _ = fs::remove_file(&note);
        assert!(!left_behind(&note));

        // A trial that comes back leaves nothing behind, whatever it says:
        // its note is there for as long as it runs, and no longer.
        let said = noted(&note, || (left_behind(&note), fs::read_to_string(&note).ok()));
        assert_eq!(said, (true, Some(TRIED_NOW.to_owned())));
        assert!(!note.exists());
        assert!(!left_behind(&note));

        // One that never came back left its note, were it an empty one
        // that a full disk let nothing be written in.
        for left in [TRIED_NOW, ""] {
            fs::write(&note, left).expect("a note");
            assert!(left_behind(&note), "{left:?}");
        }

        // Another Leto has notes of its own: its trial neither writes over
        // the note of this one nor takes it away.
        let other = learnt.note_of((Codec::H265, false), "another-Leto");
        assert_ne!(note, other);
        assert!(!left_behind(&other));
        assert_eq!(noted(&other, || 1), 1);
        assert!(!other.exists());
        assert_eq!(fs::read_to_string(&note).ok().as_deref(), Some(""));
        assert!(left_behind(&note));

        // A note that something else holds cannot be taken away when its
        // trial comes back. It is made to say that it did, and is no longer
        // the note of a trial that never came back.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(READ_AND_WRITTEN)
            .open(&note)
            .expect("the note is held");
        assert!(noted(&note, || left_behind(&note)), "a trial that runs has its note");
        assert_eq!(fs::read_to_string(&note).ok().as_deref(), Some(CAME_BACK));
        assert!(!left_behind(&note));
        drop(held);
        // The next trial writes over what it says, and takes it away.
        assert!(noted(&note, || left_behind(&note)));
        assert!(!note.exists());

        // One that something else lets nobody write to, or lets nobody
        // read, stays as it is when its trial comes back: it is the note
        // of a trial that never came back to the Leto started next, which
        // tries nothing that it cannot know of.
        for shared in [READ, 0] {
            let held =
                noted(&note, || fs::OpenOptions::new().read(true).share_mode(shared).open(&note))
                    .expect("the note is held");
            assert!(left_behind(&note), "shared as {shared}");
            drop(held);
            assert_eq!(fs::read_to_string(&note).ok().as_deref(), Some(TRIED_NOW));
            fs::remove_file(&note).expect("the note is taken away");
        }

        // Each codec has a note of its own, and so has each Leto. This one
        // says the same of itself each time.
        assert_ne!(
            learnt.note_of((Codec::H264, false), "a"),
            learnt.note_of((Codec::H265, false), "a")
        );
        assert_ne!(
            learnt.note_of((Codec::H265, false), "a"),
            learnt.note_of((Codec::Av1, false), "a")
        );
        assert_ne!(
            learnt.note_of((Codec::H265, false), "a"),
            learnt.note_of((Codec::H265, false), "b")
        );
        assert_eq!(this_leto(), this_leto());
        assert_ne!(this_leto(), "0-0", "the program of the tests has a size");
    }

    #[test]
    fn the_notes_this_leto_left_are_all_found_but_those_of_trials_that_came_back() {
        let learnt = Learnt::new(format!("-of-the-tests-left-{}", std::process::id()));
        let this = this_leto();
        let note = |codec| learnt.note_of((codec, false), &this);
        for codec in Codec::BEST_FIRST {
            let _ = fs::remove_file(note(codec));
        }
        assert!(learnt.left_by(&this, &[]).is_empty());

        // Two trials of this Leto never came back, and one of another Leto.
        fs::write(note(Codec::H264), TRIED_NOW).expect("a note");
        fs::write(note(Codec::H265), TRIED_NOW).expect("a note");
        let other = learnt.note_of((Codec::Av1, false), "another-Leto");
        fs::write(&other, TRIED_NOW).expect("a note");
        // Both of this Leto are found, so that the log names both at once.
        let h265 = ((Codec::H265, false), note(Codec::H265));
        let h264 = ((Codec::H264, false), note(Codec::H264));
        assert_eq!(learnt.left_by(&this, &[]), [h265.clone(), h264.clone()]);

        // A codec whose trial came back in this run is not looked at: its
        // note is one that could not be taken away, and it stops no other
        // codec of that run.
        assert_eq!(learnt.left_by(&this, &[((Codec::H265, false), true)]), [h264]);
        assert!(
            learnt
                .left_by(&this, &[((Codec::H265, false), true), ((Codec::H264, false), false)])
                .is_empty()
        );

        // A note that was made to say that its trial came back is not one
        // that was left behind.
        fs::write(note(Codec::H264), CAME_BACK).expect("a note");
        assert_eq!(learnt.left_by(&this, &[]), [h265]);

        for left in [note(Codec::H264), note(Codec::H265), other] {
            fs::remove_file(left).expect("the note is taken away");
        }
    }

    // The codecs, the two ways of using them and the preset are not numbers
    // in the header but values `bindgen` leaves out, copied by hand into
    // this file. Their bytes are those GCC of mingw-w64 makes of the
    // header's own.
    #[test]
    fn the_codecs_and_the_preset_are_named_as_the_header_names_them() {
        fn bytes(name: GUID) -> [u8; 16] {
            // SAFETY: sixteen bytes of plain numbers, with none between
            // them.
            unsafe { mem::transmute(name) }
        }
        assert_eq!(
            bytes(H264),
            [
                0x62, 0x27, 0xc8, 0x6b, 0x63, 0x4e, 0xa4, 0x4c, 0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21,
                0xf6, 0xbf
            ]
        );
        assert_eq!(
            bytes(HEVC),
            [
                0x88, 0xdc, 0x0c, 0x79, 0x22, 0x45, 0x7b, 0x4d, 0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f,
                0x76, 0x03
            ]
        );
        assert_eq!(
            bytes(AV1),
            [
                0x89, 0x22, 0x35, 0x0a, 0xa7, 0x0a, 0x59, 0x47, 0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16,
                0xd2, 0x54
            ]
        );
        assert_eq!(
            bytes(PROFILE_LEFT_TO_IT),
            [
                0xe7, 0xf8, 0xd6, 0xbf, 0x3c, 0x23, 0x41, 0x43, 0x8b, 0x3e, 0x48, 0x18, 0x52, 0x38,
                0x03, 0xf4
            ]
        );
        assert_eq!(
            bytes(H264_HIGH),
            [
                0x09, 0xc3, 0xcb, 0xe7, 0x7a, 0x4f, 0x89, 0x4b, 0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b,
                0xe3, 0x10
            ]
        );
        assert_eq!(
            bytes(FASTEST),
            [
                0x3e, 0x8d, 0x0a, 0xfc, 0xf8, 0x45, 0xf8, 0x4c, 0x80, 0xc7, 0x29, 0x88, 0x71, 0x59,
                0x0e, 0xbf
            ]
        );
    }

    // No test below needs a card of NVIDIA's: a stand-in answers in the
    // driver's place (`nvenc/stand_in.rs`), holds the encoder to what the
    // header asks and to the order Apollo keeps, and says afterwards what
    // it was told.

    /// An encoder that speaks to the stand-in for a driver, which does as
    /// `plan` says, on Windows' own card made of software; and that card.
    fn stood_in(plan: Plan, wanted: &Wanted) -> (Result<Encoder, Error>, ID3D11Device) {
        let device = software_card();
        let calls = stand_in::calls(plan);
        let depth = if wanted.hdr { Depth::Hdr } else { Depth::Eight };
        (Encoder::over(None, calls, spoken(wanted.codec), None, &device, wanted, depth), device)
    }

    /// What the stand-in found wrong in what it was asked, and what is
    /// still held of it: nothing of either, once an encoder is dropped.
    fn left() -> (Vec<String>, Vec<&'static str>) {
        (stand_in::told().wrong, stand_in::held())
    }

    const NOTHING: (Vec<String>, Vec<&'static str>) = (Vec::new(), Vec::new());

    #[test]
    fn a_driver_is_asked_what_apollo_asks_of_it_and_in_that_order() {
        let (encoder, device) = stood_in(Plan::WORKS, &ASKED);
        let mut encoder = encoder.expect("an encoder over a driver that works");
        assert!(
            encoder.described().starts_with("NVIDIA's own encoder, NVENC (H.264, fastest preset"),
            "{}",
            encoder.described()
        );
        // Four pictures used in turn, as a stream has them. The first is
        // whole, and one more is asked for on the way.
        let pictures: Vec<_> = (0..4)
            .map(|_| blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture"))
            .collect();
        for number in 0..9 {
            let asked = number == 0 || number == 6;
            encoder
                .encode(Input::OnCard(&pictures[number % 4]), asked)
                .expect("a picture is encoded");
            assert!(encoder.has_one());
            let (whole, data) = encoder.take().expect("the picture is taken");
            assert_eq!(whole, asked, "picture {number}");
            assert_eq!(whole, nals::starts_anew(Codec::H264, data), "picture {number}");
            // All of what the driver left, and nothing else.
            assert_eq!(data, stand_in::picture(H264, whole), "picture {number}");
            assert!(!encoder.has_one() && encoder.take().is_none(), "a picture is taken once");
        }
        drop(encoder);
        assert_eq!(left(), NOTHING);

        let told = stand_in::told();
        let started = told.started.expect("the encoder was started");
        assert_eq!(started.words, WORDS_11);
        assert_eq!((started.codec, started.preset), (H264, FASTEST));
        assert_eq!(started.tuning, api::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY);
        assert_eq!(
            (started.size, started.shape, started.rate),
            ((1920, 1080), (1920, 1080), (60, 1))
        );
        assert!(started.signals && started.decides);
        // What the driver proposed was written over: it proposed a quality
        // and no rate, pictures that wait, a whole picture now and then.
        let config = &started.config;
        assert_eq!(config.rcParams.rateControlMode, api::NV_ENC_PARAMS_RC_CBR);
        assert_eq!(
            (config.rcParams.averageBitRate, config.rcParams.vbvBufferSize),
            (20_000_000, 333_333)
        );
        assert_eq!((config.rcParams.enableAQ(), config.rcParams.enableLookahead()), (0, 0));
        assert_eq!((config.gopLength, config.frameIntervalP), (api::NVENC_INFINITE_GOPLENGTH, 1));
        assert_eq!(config.profileGUID, H264_HIGH);

        // Each picture came with its number, the two asked whole said so,
        // and each was the one of the four whose turn it was.
        let given: Vec<_> = (0..9)
            .map(|number| Given {
                whole: number == 0 || number == 6,
                number,
                shown: (number % 4) as usize,
            })
            .collect();
        assert_eq!(told.given, given);

        // The order of Apollo's `create_encoder`, `encode_frame` and
        // `destroy_encoder`. A call repeated in a row is named once.
        let count = |name: &str| told.calls.iter().filter(|call| **call == name).count();
        let mut order = told.calls.clone();
        order.dedup();
        assert_eq!(
            order[..14],
            [
                "nvEncOpenEncodeSessionEx",
                "nvEncGetEncodeGUIDCount",
                "nvEncGetEncodeGUIDs",
                "nvEncGetEncodeCaps",
                "nvEncGetEncodePresetConfigEx",
                "nvEncInitializeEncoder",
                "nvEncRegisterAsyncEvent",
                "nvEncCreateBitstreamBuffer",
                "nvEncRegisterResource",
                "nvEncMapInputResource",
                "nvEncEncodePicture",
                "nvEncLockBitstream",
                "nvEncUnlockBitstream",
                "nvEncUnmapInputResource",
            ]
        );
        assert_eq!(
            order[order.len() - 4..],
            [
                "nvEncDestroyBitstreamBuffer",
                "nvEncUnregisterAsyncEvent",
                "nvEncUnregisterResource",
                "nvEncDestroyEncoder",
            ]
        );
        // Each of the four pictures was shown to the driver once, however
        // often it was encoded, and forgotten once.
        assert_eq!((count("nvEncRegisterResource"), count("nvEncUnregisterResource")), (4, 4));
        assert_eq!((count("nvEncMapInputResource"), count("nvEncUnmapInputResource")), (9, 9));
        assert_eq!((count("nvEncLockBitstream"), count("nvEncUnlockBitstream")), (9, 9));
        assert_eq!(count("nvEncEncodePicture"), 9);
    }

    #[test]
    fn each_codec_passes_the_trial_in_the_words_that_know_it() {
        for (codec, name, words) in [
            (Codec::H264, H264, WORDS_11),
            (Codec::H265, HEVC, WORDS_11),
            (Codec::Av1, AV1, WORDS_12),
        ] {
            let wanted = Wanted { codec, ..ASKED };
            let (encoder, device) = stood_in(Plan::WORKS, &wanted);
            let mut encoder = encoder.expect("an encoder");
            // Two pictures, as the trial takes them through.
            through(&mut encoder, &device, &wanted).expect("two pictures go through");
            drop(encoder);
            assert_eq!(left(), NOTHING, "{}", codec.name());
            let told = stand_in::told();
            let started = told.started.expect("the encoder was started");
            assert_eq!((started.words, started.codec), (words, name), "{}", codec.name());
            // The driver proposed bytes of nothing to reach the rate, and
            // Apollo asks for none.
            // SAFETY: the settings of the codec the encoder was started
            // for, which are plain numbers.
            let padded = unsafe {
                let of = &started.config.encodeCodecConfig;
                match codec {
                    Codec::H264 => of.h264Config.enableFillerDataInsertion(),
                    Codec::H265 => of.hevcConfig.enableFillerDataInsertion(),
                    Codec::Av1 => of.av1Config.enableBitstreamPadding(),
                }
            };
            assert_eq!(padded, 0, "{}", codec.name());
            assert_eq!(
                told.given,
                [
                    Given { whole: true, number: 0, shown: 0 },
                    Given { whole: false, number: 1, shown: 0 }
                ]
            );
        }
    }

    #[test]
    fn a_first_picture_no_decoder_can_start_with_fails_the_trial() {
        let (encoder, device) = stood_in(Plan { whole: false, ..Plan::WORKS }, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        let error = through(&mut encoder, &device, &ASKED).expect_err("a trial that passed");
        assert!(error.to_string().contains("no picture a decoder can start with"), "{error}");
        drop(encoder);
        assert_eq!(left(), NOTHING);
    }

    #[test]
    fn what_a_driver_refuses_before_a_stream_is_said_and_the_rest_given_back() {
        for refused in [
            "nvEncOpenEncodeSessionEx",
            "nvEncGetEncodeGUIDCount",
            "nvEncGetEncodeGUIDs",
            "nvEncGetEncodePresetConfigEx",
            "nvEncInitializeEncoder",
            "nvEncRegisterAsyncEvent",
            "nvEncCreateBitstreamBuffer",
        ] {
            let (encoder, _device) =
                stood_in(Plan { refuses: Some(refused), ..Plan::WORKS }, &ASKED);
            let error = encoder.err().unwrap_or_else(|| panic!("an encoder without {refused}"));
            assert!(error.to_string().contains(refused), "{error}");
            assert_eq!(left(), NOTHING, "{refused} refused");
        }
        // What the card can do is not asked twice: a driver that does not
        // say is one that cannot.
        let plan = Plan { refuses: Some("nvEncGetEncodeCaps"), ..Plan::WORKS };
        let (encoder, _device) = stood_in(plan, &ASKED);
        let error = encoder.err().expect("an encoder of a card that says nothing of itself");
        assert!(error.to_string().contains("up to 0x0"), "{error}");
        assert_eq!(left(), NOTHING);
    }

    #[test]
    fn what_a_driver_refuses_in_a_stream_is_said_and_the_rest_given_back() {
        for refused in [
            "nvEncRegisterResource",
            "nvEncMapInputResource",
            "nvEncEncodePicture",
            "nvEncLockBitstream",
        ] {
            let (encoder, device) =
                stood_in(Plan { refuses: Some(refused), ..Plan::WORKS }, &ASKED);
            let mut encoder = encoder.expect("an encoder");
            let picture =
                blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
            let error = encoder
                .encode(Input::OnCard(&picture), true)
                .expect_err("a picture that should not have been encoded");
            assert!(error.to_string().contains(refused), "{error}");
            assert!(!encoder.has_one() && encoder.take().is_none(), "{refused} refused");
            // Refused once the card had the picture, the encoder gives it
            // no other. Refused before, it may be asked again.
            let again = encoder
                .encode(Input::OnCard(&picture), true)
                .expect_err("a picture that should not have been encoded either");
            assert_eq!(
                again.to_string().contains("encodes no other"),
                refused == "nvEncLockBitstream",
                "{refused} refused: {again}"
            );
            drop(encoder);
            assert_eq!(left(), NOTHING, "{refused} refused");
        }
    }

    #[test]
    fn a_picture_the_card_never_signals_is_given_up_after_a_second() {
        let (encoder, device) = stood_in(Plan { late: Some(2), ..Plan::WORKS }, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        let picture = blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
        for number in 0..2 {
            encoder.encode(Input::OnCard(&picture), number == 0).expect("a picture is encoded");
            assert!(encoder.take().is_some());
        }
        let given = Instant::now();
        let error = encoder
            .encode(Input::OnCard(&picture), false)
            .expect_err("a picture the card never said it had encoded");
        let waited = given.elapsed();
        assert!(error.to_string().contains("within 1000 ms"), "{error}");
        // Windows may end a wait a little before its time: half of it is enough
        // to tell a wait from none.
        assert!(waited >= Duration::from_millis(500), "given up after {waited:?}");
        assert!(!encoder.has_one(), "nothing is taken of it");
        // It was not read, and its picture is no longer mapped.
        let calls = stand_in::told().calls;
        assert_eq!(
            calls[calls.len() - 3..],
            ["nvEncMapInputResource", "nvEncEncodePicture", "nvEncUnmapInputResource"]
        );
        // The card may still be at it, and would say so when the next one
        // is waited for: the driver is asked for no other picture.
        let error = encoder
            .encode(Input::OnCard(&picture), false)
            .expect_err("a picture encoded after one the card kept");
        assert!(error.to_string().contains("encodes no other"), "{error}");
        assert_eq!(stand_in::told().calls, calls, "the driver was asked for more");
        drop(encoder);
        assert_eq!(left(), NOTHING);
    }

    #[test]
    fn a_card_that_signals_nothing_is_waited_for_where_its_picture_is_read() {
        let (encoder, device) = stood_in(Plan { signals: false, ..Plan::WORKS }, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        through(&mut encoder, &device, &ASKED).expect("two pictures go through");
        drop(encoder);
        assert_eq!(left(), NOTHING);
        let told = stand_in::told();
        assert!(!told.started.expect("the encoder was started").signals);
        assert!(!told.calls.iter().any(|call| call.contains("AsyncEvent")), "{:?}", told.calls);
    }

    #[test]
    fn a_picture_encoded_as_nothing_is_a_failure_and_is_given_back() {
        let (encoder, device) = stood_in(Plan { empty: Some(1), ..Plan::WORKS }, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        let picture = blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
        encoder.encode(Input::OnCard(&picture), true).expect("a picture is encoded");
        assert!(encoder.take().is_some());
        let error = encoder
            .encode(Input::OnCard(&picture), false)
            .expect_err("a picture of nothing that was taken for one");
        assert!(error.to_string().contains("an empty picture"), "{error}");
        assert!(!encoder.has_one());
        let error = encoder
            .encode(Input::OnCard(&picture), false)
            .expect_err("a picture encoded after one that came out empty");
        assert!(error.to_string().contains("encodes no other"), "{error}");
        drop(encoder);
        assert_eq!(left(), NOTHING);
    }

    #[test]
    fn a_rate_changes_between_two_pictures_and_nothing_else_does() {
        for codec in Codec::BEST_FIRST {
            let wanted = Wanted { codec, ..ASKED };
            let (encoder, device) = stood_in(Plan::WORKS, &wanted);
            let mut encoder = encoder.expect("an encoder");
            let picture =
                blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
            encoder.encode(Input::OnCard(&picture), true).expect("a picture is encoded");
            assert!(encoder.take().is_some_and(|(whole, _)| whole));

            encoder.set_bitrate(6_000).expect("another rate is taken");
            encoder.encode(Input::OnCard(&picture), false).expect("a picture is encoded");
            assert!(encoder.take().is_some_and(|(whole, _)| !whole), "no whole picture is needed");
            encoder.set_bitrate(12_000).expect("and one more");
            drop(encoder);
            assert_eq!(left(), NOTHING);
            assert_eq!(stand_in::told().rates, [(6_000_000, 100_000), (12_000_000, 200_000)]);
        }
    }

    #[test]
    fn a_card_that_refuses_another_rate_goes_on_at_the_one_it_had() {
        // It says it cannot, and is not asked.
        let (encoder, device) = stood_in(Plan { rates: false, ..Plan::WORKS }, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        let picture = blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
        assert!(encoder.set_bitrate(6_000).is_err());
        assert!(!stand_in::told().calls.contains(&"nvEncReconfigureEncoder"));
        encoder.encode(Input::OnCard(&picture), true).expect("a picture is encoded");
        drop(encoder);
        assert_eq!(left(), NOTHING);

        // It says it can, and does not.
        let plan = Plan { refuses: Some("nvEncReconfigureEncoder"), ..Plan::WORKS };
        let (encoder, device) = stood_in(plan, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        let picture = blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
        let error = encoder.set_bitrate(6_000).expect_err("a refusal");
        assert!(error.to_string().contains("nvEncReconfigureEncoder"), "{error}");
        encoder.encode(Input::OnCard(&picture), true).expect("a picture is encoded");
        drop(encoder);
        assert_eq!(left(), NOTHING);
    }

    #[test]
    fn a_card_is_not_asked_what_it_says_it_cannot_do() {
        // A larger picture than its largest.
        let (encoder, _device) = stood_in(Plan { largest: (1280, 720), ..Plan::WORKS }, &ASKED);
        let error = encoder.err().expect("an encoder of pictures too large for the card");
        assert!(error.to_string().contains("up to 1280x720, and 1920x1080 was asked"), "{error}");
        assert_eq!(left(), NOTHING);
        assert!(stand_in::told().started.is_none());

        // A codec it has not.
        let wanted = Wanted { codec: Codec::Av1, ..ASKED };
        let (encoder, _device) = stood_in(Plan { codecs: &[H264, HEVC], ..Plan::WORKS }, &wanted);
        let error = encoder.err().expect("an encoder of a codec the card has not");
        assert!(error.to_string().contains("does not encode AV1"), "{error}");
        assert_eq!(left(), NOTHING);

        // The tighter way of packing H.264, and a room for bits of its own.
        let (encoder, _device) =
            stood_in(Plan { cabac: false, room: false, ..Plan::WORKS }, &ASKED);
        drop(encoder.expect("an encoder"));
        assert_eq!(left(), NOTHING);
        let started = stand_in::told().started.expect("the encoder was started");
        // SAFETY: the settings of H.264 were the ones written.
        let h264 = unsafe { &started.config.encodeCodecConfig.h264Config };
        assert_eq!(h264.entropyCodingMode, api::NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC);
        assert_eq!(started.config.rcParams.vbvBufferSize, 0);
    }

    // Whether a picture is whole is what the driver says of it, not what
    // was asked: the first of a session is, whoever asked for nothing.
    #[test]
    fn a_picture_is_whole_when_the_driver_says_so() {
        let (encoder, device) = stood_in(Plan::WORKS, &ASKED);
        let mut encoder = encoder.expect("an encoder");
        let picture = blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
        for number in 0..3 {
            encoder.encode(Input::OnCard(&picture), false).expect("a picture is encoded");
            let (whole, data) = encoder.take().expect("the picture is taken");
            assert_eq!(whole, number == 0, "picture {number}");
            assert_eq!(data, stand_in::picture(H264, whole), "picture {number}");
        }
        drop(encoder);
        assert_eq!(left(), NOTHING);
        assert!(stand_in::told().given.iter().all(|given| !given.whole));
    }

    /// The calls that end an encoder, in Apollo's order.
    const ENDED: [&str; 4] = [
        "nvEncDestroyBitstreamBuffer",
        "nvEncUnregisterAsyncEvent",
        "nvEncUnregisterResource",
        "nvEncDestroyEncoder",
    ];

    // Apollo goes on when a driver does not take back what it gave: so does
    // Leto, which says it in the log and asks for the rest all the same.
    #[test]
    fn what_a_driver_does_not_take_back_keeps_nothing_else_from_being_given_back() {
        for refused in [
            "nvEncUnmapInputResource",
            "nvEncUnlockBitstream",
            "nvEncDestroyBitstreamBuffer",
            "nvEncUnregisterAsyncEvent",
            "nvEncUnregisterResource",
            "nvEncDestroyEncoder",
        ] {
            let (encoder, device) =
                stood_in(Plan { refuses: Some(refused), ..Plan::WORKS }, &ASKED);
            let mut encoder = encoder.expect("an encoder");
            let picture =
                blank(&device, ASKED.width, ASKED.height, Depth::Eight).expect("a picture");
            // The picture was encoded and read by then: it is taken.
            encoder
                .encode(Input::OnCard(&picture), true)
                .unwrap_or_else(|error| panic!("{refused} refused: {error}"));
            let (whole, data) = encoder.take().expect("the picture is taken");
            assert!(whole && data == stand_in::picture(H264, true), "{refused} refused");
            drop(encoder);
            let calls = stand_in::told().calls;
            assert_eq!(calls[calls.len() - 4..], ENDED, "{refused} refused");
        }
    }

    // From here the stand-in is in the driver's place: an encoder finds it
    // as it finds a driver, and the trial before a stream runs as on a PC.

    #[test]
    fn a_driver_is_asked_for_its_list_in_the_words_of_the_codec() {
        let device = software_card();
        let _stood_in = stand_in::in_place(Plan::WORKS);
        for (codec, words) in [(Codec::H264, "11.0"), (Codec::Av1, "12.0")] {
            let encoder = Encoder::new(&device, &Wanted { codec, ..ASKED }, Depth::Eight)
                .expect("an encoder");
            // The newest words the driver speaks are said, for the log.
            let said = format!("spoken to in {words}, a driver that speaks up to 13.0)");
            assert!(encoder.described().contains(&said), "{}", encoder.described());
            drop(encoder);
            assert_eq!(left(), NOTHING, "{}", codec.name());
        }
        let calls = stand_in::told().calls;
        assert_eq!(calls[..2], ["NvEncodeAPICreateInstance", "nvEncOpenEncodeSessionEx"]);

        // A driver that gives no list is said, and nothing is asked of it.
        stand_in::now(Plan { refuses: Some("NvEncodeAPICreateInstance"), ..Plan::WORKS });
        let before = stand_in::told().calls.len();
        let error =
            Encoder::new(&device, &ASKED, Depth::Eight).err().expect("an encoder without a list");
        assert!(error.to_string().contains("NvEncodeAPICreateInstance answered"), "{error}");
        assert_eq!(stand_in::told().calls[before..], ["NvEncodeAPICreateInstance"]);
    }

    #[test]
    fn a_card_proves_itself_once_for_each_codec() {
        let device = software_card();
        let _stood_in = stand_in::in_place(Plan::WORKS);
        let learnt = stand_in::learnt().expect("the stand-in is in place");
        assert!(tried(), "nothing failed yet");
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            assert!(proven(&device, (codec, false)), "{}", codec.name());
            // Two pictures of the size of the trial, the first asked whole.
            let told = stand_in::told();
            let started = told.started.expect("the encoder was started");
            assert_eq!(started.size, TRIAL, "{}", codec.name());
            assert_eq!(started.words, spoken(codec), "{}", codec.name());
            assert_eq!(
                told.given[told.given.len() - 2..],
                [
                    Given { whole: true, number: 0, shown: 0 },
                    Given { whole: false, number: 1, shown: 0 }
                ]
            );
            // Asked again, it is not tried again.
            assert!(proven(&device, (codec, false)), "{}", codec.name());
            assert_eq!(stand_in::told().calls.len(), told.calls.len(), "{}", codec.name());
            let note = learnt.note_of((codec, false), &this_leto());
            assert!(!note.exists(), "a note was left of a trial that ended");
        }
        assert_eq!(left(), NOTHING);
    }

    #[test]
    fn a_trial_that_fails_leaves_the_codec_to_windows_own_encoders() {
        let device = software_card();
        // A card that does not encode H.265, and makes no whole picture.
        let plan = Plan { codecs: &[H264, AV1], whole: false, ..Plan::WORKS };
        let _stood_in = stand_in::in_place(plan);
        let learnt = stand_in::learnt().expect("the stand-in is in place");
        for codec in [Codec::H264, Codec::H265] {
            assert!(!proven(&device, (codec, false)), "{}", codec.name());
            let calls = stand_in::told().calls.len();
            // It is not tried again, however the driver would answer now.
            stand_in::now(Plan::WORKS);
            assert!(!proven(&device, (codec, false)), "{}", codec.name());
            assert_eq!(stand_in::told().calls.len(), calls, "{}", codec.name());
            stand_in::now(plan);
            let note = learnt.note_of((codec, false), &this_leto());
            assert!(!note.exists(), "a note was left of a trial that ended");
        }
        assert_eq!(left(), NOTHING);
        // A trial is not a stream: its failures are not counted as those
        // of streams are.
        assert!(tried());
    }

    #[test]
    fn a_driver_whose_trial_never_came_back_is_asked_nothing() {
        let device = software_card();
        // The order a host asks in when it starts, and another.
        let orders =
            [[Codec::Av1, Codec::H265, Codec::H264], [Codec::H264, Codec::H265, Codec::Av1]];
        // Whatever codec the trial was for that took Leto down, and
        // whichever is asked first at the next start: what took Leto down
        // for one is not given that start to take down for another.
        for tried in Codec::BEST_FIRST {
            for order in orders {
                // A start of Leto: nothing is known yet of the driver.
                let _stood_in = stand_in::in_place(Plan::WORKS);
                let learnt = stand_in::learnt().expect("the stand-in is in place");
                let note = learnt.note_of((tried, false), &this_leto());
                fs::write(&note, TRIED_NOW).expect("a note");
                for codec in order {
                    let story = format!("{} after a note for {}", codec.name(), tried.name());
                    assert!(!proven(&device, (codec, false)), "{story}");
                    assert!(!proven(&device, (codec, false)), "{story}, asked again");
                }
                assert!(stand_in::told().calls.is_empty(), "{:?}", stand_in::told().calls);
                // The note stays for the next start.
                assert!(left_behind(&note));
                fs::remove_file(&note).expect("the note is taken away");
                assert_eq!(left(), NOTHING);
            }
        }
    }

    #[test]
    fn a_note_of_another_leto_keeps_no_codec_from_being_tried() {
        let device = software_card();
        let _stood_in = stand_in::in_place(Plan::WORKS);
        let learnt = stand_in::learnt().expect("the stand-in is in place");
        // What another Leto left of the trial that took it down.
        let note = learnt.note_of((Codec::H264, false), "another-Leto");
        fs::write(&note, TRIED_NOW).expect("a note");
        assert!(proven(&device, (Codec::H265, false)));
        assert!(proven(&device, (Codec::H264, false)));
        // Not this Leto's to write over or to take away: the other one
        // still finds it at its next start.
        assert_eq!(fs::read_to_string(&note).ok().as_deref(), Some(TRIED_NOW));
        fs::remove_file(&note).expect("the note is taken away");
        assert_eq!(left(), NOTHING);
    }
}
