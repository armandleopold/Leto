//! The fingers on a precision touchpad, read from the device on Windows.
//!
//! A precision touchpad is a device of the digitizers' page that Windows
//! lets any program read beside itself, with what it calls raw input: each
//! report says how many fingers touch, and for each one its number, whether
//! it touches, whether the touchpad believes it a finger rather than a palm,
//! and where it is. Windows goes on doing what it does with them: Leto only
//! listens. A touchpad may give its fingers over several reports, the first
//! of which says how many there are; the others say none.
//!
//! A window of its own, never shown and only there for the messages, gets
//! the reports on a thread of its own, whatever window is in front:
//! [`listen`] says whether they are wanted, and they are dropped when not.

use std::{
    collections::HashMap,
    ptr,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

use windows_sys::{
    Win32::{
        Devices::HumanInterfaceDevice::{
            HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_GetButtonCaps,
            HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, HidP_Input,
            PHIDP_PREPARSED_DATA,
        },
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::{
                GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
                RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDI_PREPARSEDDATA, RIM_TYPEHID,
                RegisterRawInputDevices,
            },
            Shell::ShellExecuteW,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
                RegisterClassExW, SW_SHOWNORMAL, WM_INPUT, WNDCLASSEXW,
            },
        },
    },
    core::w,
};

use super::{Contact, Gesture, Recognizer};

/// The digitizers' page, and a touchpad on it.
const DIGITIZER: u16 = 0x0D;
const TOUCHPAD: u16 = 0x05;
/// What a touchpad tells on the digitizers' page: of each finger, whether it
/// touches, whether it is one, and its number, and how many touch.
const TIP: u16 = 0x42;
const CONFIDENT: u16 = 0x47;
const CONTACT_ID: u16 = 0x51;
const CONTACT_COUNT: u16 = 0x54;
/// Where a finger is, on the generic page.
const GENERIC: u16 = 0x01;
const X: u16 = 0x30;
const Y: u16 = 0x31;

/// The gestures are wanted.
static LISTENING: AtomicBool = AtomicBool::new(false);
/// Two fingers are pinching, as the thread last saw.
static PINCHING: AtomicBool = AtomicBool::new(false);
/// Whether the thread runs, once asked for.
static READER: OnceLock<bool> = OnceLock::new();
/// The gestures not taken yet.
static GESTURES: Mutex<Vec<Gesture>> = Mutex::new(Vec::new());
/// Who to tell of a gesture.
type Wake = Arc<dyn Fn() + Send + Sync>;
static WAKE: Mutex<Option<Wake>> = Mutex::new(None);

pub fn listen(on: bool) -> bool {
    LISTENING.store(on, Ordering::Relaxed);
    if !on {
        PINCHING.store(false, Ordering::Relaxed);
        return READER.get().copied().unwrap_or(false);
    }
    *READER.get_or_init(start)
}

pub fn take() -> Vec<Gesture> {
    std::mem::take(&mut *GESTURES.lock().unwrap_or_else(PoisonError::into_inner))
}

pub fn pinching() -> bool {
    PINCHING.load(Ordering::Relaxed)
}

pub fn set_wake(wake: impl Fn() + Send + Sync + 'static) {
    *WAKE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(wake));
}

pub fn open_settings() {
    // SAFETY: constant strings, no window, no folder.
    let opened = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            w!("open"),
            w!("ms-settings:devices-touchpad"),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    // Above 32 is done.
    if opened <= 32 {
        log::warn!("Windows did not open its touchpad settings");
    }
}

/// Starts the thread that reads the touchpad, and says whether Windows let
/// it.
fn start() -> bool {
    let (ready, started) = mpsc::channel();
    let spawned = thread::Builder::new().name("leto: touchpad".to_owned()).spawn(move || {
        let Some(window) = window() else {
            ready.send(false).ok();
            return;
        };
        let device = RAWINPUTDEVICE {
            usUsagePage: DIGITIZER,
            usUsage: TOUCHPAD,
            // The window is never in front: it hears the touchpad all the
            // same.
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: window,
        };
        // SAFETY: one device, and its size.
        let registered =
            unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } != 0;
        if !registered {
            log::warn!("Windows does not let Leto read the touchpad");
        }
        ready.send(registered).ok();
        if !registered {
            return;
        }
        let mut message = MSG::default();
        // SAFETY: `message` is a valid MSG to write to; every message of
        // this thread, until Windows says to stop or fails.
        while unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } > 0 {
            // SAFETY: the message just taken.
            unsafe { DispatchMessageW(&message) };
        }
    });
    if let Err(error) = spawned {
        log::warn!("no thread for the touchpad: {error}");
        return false;
    }
    started.recv().unwrap_or(false)
}

/// A window only for messages, on this thread, or `None` if Windows made
/// none.
fn window() -> Option<HWND> {
    let class = w!("leto touchpad");
    // SAFETY: no arguments: this program's own module.
    let module = unsafe { GetModuleHandleW(ptr::null()) };
    let description = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(heard),
        hInstance: module,
        lpszClassName: class,
        ..WNDCLASSEXW::default()
    };
    // SAFETY: a description of a class whose name is a constant. Registered
    // twice, it fails, and the window is made of the first all the same.
    unsafe { RegisterClassExW(&description) };
    // SAFETY: a class registered above, with no menu and no parameters.
    let window = unsafe {
        CreateWindowExW(
            0,
            class,
            class,
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            module,
            ptr::null(),
        )
    };
    if window.is_null() {
        log::warn!("Windows made no window to read the touchpad with");
        return None;
    }
    Some(window)
}

/// Called by Windows for each message of the window.
unsafe extern "system" fn heard(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_INPUT {
        read(lparam as HRAWINPUT);
    }
    // SAFETY: what Windows gave, passed on as it asks; for WM_INPUT, it
    // lets go of the report.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

thread_local! {
    /// What the thread knows of each touchpad, by its handle, and of the
    /// fingers on them.
    static PADS: std::cell::RefCell<HashMap<usize, Option<Pad>>> =
        std::cell::RefCell::new(HashMap::new());
    static RECOGNIZER: std::cell::RefCell<Recognizer> =
        std::cell::RefCell::new(Recognizer::default());
    static SINCE: Instant = Instant::now();
}

/// Reads one message of raw input, and acts on what the touchpad told.
fn read(input: HRAWINPUT) {
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0;
    // SAFETY: no buffer, to be told how long it must be.
    unsafe { GetRawInputData(input, RID_INPUT, ptr::null_mut(), &mut size, header) };
    if (size as usize) < size_of::<RAWINPUT>() {
        return;
    }
    // In eights, for RAWINPUT's handles to be where they belong.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: a buffer of at least `size` bytes.
    let got =
        unsafe { GetRawInputData(input, RID_INPUT, buffer.as_mut_ptr().cast(), &mut size, header) };
    if got != size {
        return;
    }
    // SAFETY: Windows wrote a RAWINPUT at the start of the buffer, which is
    // at least that long and aligned for it.
    let raw = unsafe { &*buffer.as_ptr().cast::<RAWINPUT>() };
    if raw.header.dwType != RIM_TYPEHID {
        return;
    }
    // SAFETY: the report of a device of the HID kind.
    let hid = unsafe { raw.data.hid };
    let device = raw.header.hDevice as usize;
    let start = std::mem::offset_of!(RAWINPUT, data)
        + std::mem::offset_of!(windows_sys::Win32::UI::Input::RAWHID, bRawData);
    let each = hid.dwSizeHid as usize;
    let length = each.saturating_mul(hid.dwCount as usize);
    // SAFETY: bytes of the buffer, which holds `size` of them.
    let bytes =
        unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), size as usize) };
    let Some(reports) = bytes.get_mut(start..start.saturating_add(length)) else { return };
    if each == 0 {
        return;
    }
    let frames: Vec<Vec<Contact>> = PADS.with_borrow_mut(|pads| {
        let Some(pad) = pads.entry(device).or_insert_with(|| Pad::of(raw.header.hDevice)) else {
            return Vec::new();
        };
        reports.chunks_exact_mut(each).filter_map(|report| pad.report(report)).collect()
    });
    let listening = LISTENING.load(Ordering::Relaxed);
    RECOGNIZER.with_borrow_mut(|recognizer| {
        if !listening {
            // A touch begun while nobody listened is no gesture.
            *recognizer = Recognizer::default();
            PINCHING.store(false, Ordering::Relaxed);
            return;
        }
        let now = SINCE.with(Instant::elapsed).as_secs_f64();
        let mut made = Vec::new();
        for contacts in frames {
            made.extend(recognizer.fingers(&contacts, now));
        }
        PINCHING.store(recognizer.pinching(), Ordering::Relaxed);
        if made.is_empty() {
            return;
        }
        GESTURES.lock().unwrap_or_else(PoisonError::into_inner).extend(made);
        let wake = WAKE.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(wake) = wake {
            wake();
        }
    });
}

/// What a touchpad tells, and how: where each finger is in its reports.
struct Pad {
    /// What Windows needs to read the reports, kept in eights for it to be
    /// aligned.
    parsed: Vec<u64>,
    /// The collection that says how many fingers touch.
    count_in: u16,
    /// The collection of each finger the reports can tell of, in order.
    fingers: Vec<u16>,
    /// Whether the touchpad tells which fingers are palms.
    tells_palms: bool,
    /// The values X and Y take, from one edge to the other.
    x: (i32, i32),
    y: (i32, i32),
    /// How tall the touchpad is for its width.
    height: f32,
    /// The fingers touching so far in the reports of this picture, how many
    /// the reports told of so far, and how many there are to tell.
    touching: Vec<Contact>,
    told: usize,
    expected: usize,
}

impl Pad {
    /// How to read the reports of `device`, or `None` for a device that is
    /// no precision touchpad.
    fn of(device: windows_sys::Win32::Foundation::HANDLE) -> Option<Self> {
        let mut size = 0;
        // SAFETY: no buffer, to be told how long it must be.
        unsafe { GetRawInputDeviceInfoW(device, RIDI_PREPARSEDDATA, ptr::null_mut(), &mut size) };
        if size == 0 {
            return None;
        }
        let mut parsed = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: a buffer of at least `size` bytes.
        let got = unsafe {
            GetRawInputDeviceInfoW(
                device,
                RIDI_PREPARSEDDATA,
                parsed.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if got != size {
            return None;
        }
        let data = parsed.as_ptr() as PHIDP_PREPARSED_DATA;
        let mut caps = HIDP_CAPS::default();
        // SAFETY: what Windows gave for this device, and a HIDP_CAPS.
        if unsafe { HidP_GetCaps(data, &mut caps) } != HIDP_STATUS_SUCCESS {
            return None;
        }
        let mut values = vec![HIDP_VALUE_CAPS::default(); usize::from(caps.NumberInputValueCaps)];
        let mut count = caps.NumberInputValueCaps;
        // SAFETY: room for `count` of them.
        if unsafe { HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut count, data) }
            != HIDP_STATUS_SUCCESS
        {
            return None;
        }
        values.truncate(usize::from(count));
        let mut buttons =
            vec![HIDP_BUTTON_CAPS::default(); usize::from(caps.NumberInputButtonCaps)];
        let mut count = caps.NumberInputButtonCaps;
        // SAFETY: room for `count` of them.
        let tells_palms =
            unsafe { HidP_GetButtonCaps(HidP_Input, buttons.as_mut_ptr(), &mut count, data) }
                == HIDP_STATUS_SUCCESS
                && buttons.iter().take(usize::from(count)).any(|button| {
                    // SAFETY: the union is read as the flag says it is.
                    let (low, high) = unsafe {
                        if button.IsRange {
                            (button.Anonymous.Range.UsageMin, button.Anonymous.Range.UsageMax)
                        } else {
                            (button.Anonymous.NotRange.Usage, button.Anonymous.NotRange.Usage)
                        }
                    };
                    button.UsagePage == DIGITIZER && (low..=high).contains(&CONFIDENT)
                });

        let mut count_in = None;
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for value in &values {
            if value.IsRange {
                continue;
            }
            // SAFETY: not a range, so the union is a single usage.
            let usage = unsafe { value.Anonymous.NotRange.Usage };
            match (value.UsagePage, usage) {
                (DIGITIZER, CONTACT_COUNT) => count_in = Some(value.LinkCollection),
                (GENERIC, X) => xs.push(value),
                (GENERIC, Y) => ys.push(value),
                _ => {}
            }
        }
        let mut fingers: Vec<u16> = xs
            .iter()
            .map(|x| x.LinkCollection)
            .filter(|link| ys.iter().any(|y| y.LinkCollection == *link))
            .collect();
        fingers.sort_unstable();
        fingers.dedup();
        let (Some(count_in), Some(x), Some(y)) = (count_in, xs.first(), ys.first()) else {
            return None;
        };
        if fingers.is_empty() || x.LogicalMax <= x.LogicalMin || y.LogicalMax <= y.LogicalMin {
            return None;
        }
        // Its size as made, where it says, else as its values go.
        let span = |value: &HIDP_VALUE_CAPS| {
            let physical = value.PhysicalMax - value.PhysicalMin;
            if physical > 0 {
                physical as f32
            } else {
                (value.LogicalMax - value.LogicalMin) as f32
            }
        };
        let height = span(y) / span(x);
        log::info!(
            "a touchpad that tells of {} fingers at once, {:.2} as tall as wide",
            fingers.len(),
            height
        );
        Some(Self {
            parsed,
            count_in,
            fingers,
            tells_palms,
            x: (x.LogicalMin, x.LogicalMax),
            y: (y.LogicalMin, y.LogicalMax),
            height,
            touching: Vec::new(),
            told: 0,
            expected: 0,
        })
    }

    /// Reads one report: the fingers touching, once the last report of a
    /// picture of them came.
    fn report(&mut self, report: &mut [u8]) -> Option<Vec<Contact>> {
        let count = self.value(report, DIGITIZER, self.count_in, CONTACT_COUNT)?;
        if count > 0 {
            // The first report of a picture.
            self.touching.clear();
            self.told = 0;
            self.expected = count as usize;
        }
        if self.expected == 0 {
            return None;
        }
        for index in 0..self.fingers.len() {
            if self.told >= self.expected {
                break;
            }
            let link = self.fingers[index];
            let (Some(x), Some(y)) =
                (self.value(report, GENERIC, link, X), self.value(report, GENERIC, link, Y))
            else {
                continue;
            };
            self.told += 1;
            let held = self.held(report, link);
            let touches = held.contains(&TIP) && (!self.tells_palms || held.contains(&CONFIDENT));
            if !touches {
                continue;
            }
            let id = self.value(report, DIGITIZER, link, CONTACT_ID).unwrap_or(index as u32);
            let along = |value: u32, (low, high): (i32, i32)| {
                (value as i32).clamp(low, high).saturating_sub(low) as f32 / (high - low) as f32
            };
            self.touching
                .push(Contact { id, at: [along(x, self.x), along(y, self.y) * self.height] });
        }
        if self.told < self.expected {
            return None;
        }
        self.expected = 0;
        Some(std::mem::take(&mut self.touching))
    }

    /// The value of `usage` on `page` in the collection `link` of
    /// `report`, if the report has it.
    fn value(&self, report: &mut [u8], page: u16, link: u16, usage: u16) -> Option<u32> {
        let mut value = 0;
        // SAFETY: the parsed description of this device, and one of its
        // reports with its length.
        let status = unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                page,
                link,
                usage,
                &mut value,
                self.parsed.as_ptr() as PHIDP_PREPARSED_DATA,
                report.as_ptr(),
                report.len() as u32,
            )
        };
        (status == HIDP_STATUS_SUCCESS).then_some(value)
    }

    /// The flags of the digitizers' page set in the collection `link` of
    /// `report`.
    fn held(&self, report: &mut [u8], link: u16) -> Vec<u16> {
        let mut usages = [0u16; 16];
        let mut count = usages.len() as u32;
        // SAFETY: room for `count` usages, the parsed description of this
        // device, and one of its reports with its length.
        let status = unsafe {
            HidP_GetUsages(
                HidP_Input,
                DIGITIZER,
                link,
                usages.as_mut_ptr(),
                &mut count,
                self.parsed.as_ptr() as PHIDP_PREPARSED_DATA,
                report.as_mut_ptr(),
                report.len() as u32,
            )
        };
        if status != HIDP_STATUS_SUCCESS {
            return Vec::new();
        }
        usages[..(count as usize).min(usages.len())].to_vec()
    }
}
