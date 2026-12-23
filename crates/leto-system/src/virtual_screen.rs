//! A screen made for a stream, on a PC that has none.
//!
//! A PC with no screen plugged in (in a cupboard, or a virtual machine
//! with a graphics card of its own) still tells programs of one, on which
//! Windows draws nothing: a stream of it stays black. A driver makes a
//! screen that is not there: SudoVDA, which Leto's installer adds
//! (`screen_driver`), and which Apollo makes its own virtual screens with.
//! Leto asks it for one of the size and the pace
//! of the stream.
//!
//! Every stream shows the same screen. While one shows it, it stays as it is
//! whatever size another device asks for: made again, it would take the
//! windows of the first away, and their stream with it.
//!
//! The screen stays for a moment after its last stream, so that a stream
//! that comes back finds it, and the windows on it, as they were. It is
//! then taken away: an Apollo on the same PC would otherwise put its own
//! beside it.
//!
//! Ported from Apollo (github.com/ClassicOldSong/Apollo),
//! `src/platform/windows/virtual_display.cpp` and
//! `third-party/sudovda/sudovda-ioctl.h`.
//!
//! Elsewhere than on Windows no screen is made.

use std::{
    fmt,
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

/// How long a screen stays once nothing shows it any more.
const STAYS: Duration = Duration::from_secs(30);

/// The size of a screen, and how many pictures it shows a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} by {} at {} Hz", self.width, self.height, self.fps)
    }
}

/// The screen that was made, and who shows it.
struct Kept<S> {
    screen: Option<(Size, S)>,
    shown_by: u32,
    /// When the last one left.
    left: Option<Instant>,
}

impl<S> Kept<S> {
    const fn new() -> Self {
        Self { screen: None, shown_by: 0, left: None }
    }

    /// One more shows the screen. It is made when the PC has no `other`
    /// screen, and made again when it is no longer `there`, or has another
    /// size and nobody shows it. `None` when the PC has another.
    fn show(
        &mut self,
        size: Size,
        there: impl Fn(&S) -> bool,
        other: impl Fn(Option<&S>) -> bool,
        make: impl FnOnce(Size) -> Result<S, String>,
    ) -> Result<Option<&S>, String> {
        let stays = self
            .screen
            .as_ref()
            .is_some_and(|(had, screen)| there(screen) && (*had == size || self.shown_by > 0));
        if !stays {
            // Asked while the one before is known: Windows goes on telling
            // of it for a moment once it is taken away.
            let other = other(self.screen.as_ref().map(|(_, screen)| screen));
            // First: both would go by one name.
            self.screen = None;
            if other {
                return Ok(None);
            }
            self.screen = Some((size, make(size)?));
        }
        self.shown_by += 1;
        self.left = None;
        Ok(self.screen.as_ref().map(|(_, screen)| screen))
    }

    /// One less does.
    fn leave(&mut self, now: Instant) {
        self.shown_by = self.shown_by.saturating_sub(1);
        if self.shown_by == 0 {
            self.left = Some(now);
        }
    }

    /// Takes the screen away once nothing has shown it for long enough.
    /// Returns whether it did.
    fn tidy(&mut self, now: Instant) -> bool {
        let over = self.left.is_some_and(|left| now.duration_since(left) >= STAYS);
        if over {
            self.left = None;
            self.screen = None;
        }
        over
    }
}

static KEPT: Mutex<Kept<system::Made>> = Mutex::new(Kept::new());

/// The screen made for a stream, for as long as the stream shows it.
#[derive(Debug)]
pub struct Shown {
    name: String,
}

impl Shown {
    /// What Windows calls the screen: `\\.\DISPLAY5`.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        KEPT.lock().unwrap_or_else(PoisonError::into_inner).leave(Instant::now());
        let tidied = thread::Builder::new().name("leto-screen away".to_owned()).spawn(|| {
            // A little more, for the clock to have counted it all.
            thread::sleep(STAYS + Duration::from_millis(100));
            if KEPT.lock().unwrap_or_else(PoisonError::into_inner).tidy(Instant::now()) {
                log::info!("the screen Leto made is taken away: nothing shows it any more");
            }
        });
        if let Err(error) = tidied {
            log::warn!("the screen Leto made stays until the next stream: {error}");
        }
    }
}

/// Makes a screen of this `size` when this PC has none, or shows the one
/// that was made before: in the size it has, and with or without HDR as it
/// is, while another stream shows it. `None` when the PC has a screen of its
/// own.
///
/// The screen that was made shows HDR when `hdr` asks for it and Windows
/// can: the driver has it on Windows 11 24H2 and later, and may on the
/// Windows before. Windows remembers it from one stream to the next, so a
/// stream without it switches it off.
///
/// # Errors
///
/// Why none could be made, in words.
pub fn show(size: Size, hdr: bool) -> Result<Option<Shown>, String> {
    // Windows changes its screens for a thread on the desktop that takes
    // input only.
    crate::input_desktop::follow();
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let other =
        |ours: Option<&system::Made>| !always() && system::any_but(ours.map(system::Made::name));
    let made = kept.show(size, system::Made::there, other, system::Made::new)?;
    let Some(name) = made.map(|made| made.name().to_owned()) else { return Ok(None) };
    if kept.shown_by > 1 {
        if let Some((had, _)) = &kept.screen {
            log::info!("another device watches the screen Leto made, which stays {had}");
        }
        return Ok(Some(Shown { name }));
    }
    match crate::hdr::switch(&name, hdr) {
        Ok(()) if hdr => log::info!("the screen Leto made shows HDR"),
        Ok(()) => {}
        // One that shows no HDR has none to switch off either.
        Err(why) if hdr => log::warn!("the screen Leto made shows no HDR: {why}"),
        Err(why) => log::debug!("{why}"),
    }
    Ok(Some(Shown { name }))
}

/// Whether streams get a screen Leto makes on any PC: with
/// `LETO_HOST_VIRTUAL_SCREEN=1` in the environment, to try it on a PC that
/// has a screen, as the pipeline does.
fn always() -> bool {
    std::env::var_os("LETO_HOST_VIRTUAL_SCREEN").is_some_and(|value| value == "1")
}

/// Whether this PC has a screen something is drawn on, plugged in or made
/// by a driver. Yes when the system does not say.
pub fn any() -> bool {
    system::any_but(None)
}

/// Whether the driver that makes screens answers on this PC, whoever
/// installed it: Leto's installer, or Apollo.
pub fn driver() -> bool {
    system::driver()
}

/// Takes away the screen a Leto that was ended left behind: the driver
/// only does so by itself when no other program, an Apollo, speaks to it.
pub fn clear() {
    system::clear();
}

#[cfg(windows)]
pub(crate) mod system {
    use std::{
        mem, ptr,
        sync::mpsc::{self, RecvTimeoutError},
        thread,
        time::{Duration, Instant},
    };

    use windows_sys::{
        Win32::{
            Devices::Display::{
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO,
                DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
                DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
                GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
            },
            Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
            Graphics::Gdi::{
                CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
                DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
                EnumDisplaySettingsW,
            },
        },
        core::GUID,
    };

    use super::Size;
    use crate::driver::{self, Device, NotFound};

    /// The name SudoVDA is found by among the devices of a PC.
    const SUDOVDA: GUID = GUID {
        data1: 0xE5BC_C234,
        data2: 0x1E0C,
        data3: 0x418A,
        data4: [0xA0, 0xD4, 0xEF, 0x8B, 0x75, 0x01, 0x41, 0x4D],
    };

    /// The name of Leto's screen, always the same: Windows remembers how
    /// large the text on it is, and one that was left behind is found.
    const OURS: GUID = GUID {
        data1: 0x4C65_746F,
        data2: 0x9B1D,
        data3: 0x4E27,
        data4: [0xA6, 0x52, 0x3D, 0x70, 0xC8, 0x1F, 0x94, 0xEB],
    };

    // What the driver is asked, as its own header numbers it.
    const ADD: u32 = 0x0022_2000;
    const REMOVE: u32 = 0x0022_2004;
    const WATCHDOG: u32 = 0x0022_200C;
    const PING: u32 = 0x0022_2220;
    const VERSION: u32 = 0x0022_23FC;

    /// The version of its own words the driver must speak: this one, or a
    /// later one that starts with the same number.
    const SPOKEN: (u8, u8) = (0, 2);

    /// How long Windows may take to show a screen that was made: a fraction
    /// of a second as a rule, more on a busy PC. Giving up leaves a PC with
    /// no screen of its own a black stream, so it is given time.
    const SHOWN_WITHIN: Duration = Duration::from_secs(5);

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Add {
        width: u32,
        height: u32,
        /// In thousandths.
        refresh: u32,
        screen: GUID,
        name: [u8; 14],
        serial: [u8; 14],
    }

    #[derive(Clone, Copy, Default)]
    #[repr(C)]
    struct Added {
        /// The driver's own card, in two halves, and the screen on it.
        card: [u32; 2],
        target: u32,
    }

    /// The driver, open, when it is on this PC and speaks as Leto does.
    fn open() -> Result<Device, String> {
        let speaks = |device: &Device| {
            let mut version = [0u8; 4];
            device.ask(VERSION, &(), &mut version).is_ok()
                && version[0] == SPOKEN.0
                && version[1] >= SPOKEN.1
        };
        driver::find(&SUDOVDA, speaks).map_err(|why| match why {
            NotFound::Missing => {
                "the SudoVDA driver, which Leto's installer adds, is not on this PC".to_owned()
            }
            NotFound::Closed(error) => {
                format!("Windows did not open the SudoVDA driver (error {error})")
            }
            NotFound::Refused => {
                "the SudoVDA driver of this PC is not one Leto can talk to".to_owned()
            }
        })
    }

    pub fn driver() -> bool {
        open().is_ok()
    }

    /// A text as the driver takes it, which ends with a zero.
    fn told(text: &str) -> [u8; 14] {
        let mut told = [0; 14];
        for (to, from) in told[..13].iter_mut().zip(text.bytes()) {
            *to = from;
        }
        told
    }

    /// The screen, for as long as this lives.
    pub struct Made {
        name: String,
        driver: Device,
        /// Ends the thread that tells the driver that Leto is still there,
        /// when it is dropped.
        _pinged: mpsc::Sender<()>,
    }

    impl Made {
        pub fn new(size: Size) -> Result<Self, String> {
            let driver = open()?;
            // One left behind may have another size, and would be given
            // instead.
            let _ = driver.ask(REMOVE, &OURS, &mut ());
            // Before the screen: without it the driver takes it away.
            let pinged = ping(&driver)?;
            let add = Add {
                width: size.width,
                height: size.height,
                refresh: size.fps * 1000,
                screen: OURS,
                name: told("Leto"),
                serial: told("Leto"),
            };
            let mut added = Added::default();
            driver.ask(ADD, &add, &mut added).map_err(|error| {
                format!("the SudoVDA driver made no screen of {size} (error {error})")
            })?;
            // From here on it is taken away whatever happens.
            let mut made = Self { name: String::new(), driver, _pinged: pinged };
            let asked = Instant::now();
            made.name = loop {
                if let Some(name) = name_of(&added) {
                    break name;
                }
                if asked.elapsed() >= SHOWN_WITHIN {
                    return Err(format!(
                        "Windows did not show the screen of {size} the SudoVDA driver made"
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            };
            set(&made.name, size);
            log::info!(
                "this PC has no screen: Leto made one of {size}, {}, in {} ms",
                made.name,
                asked.elapsed().as_millis()
            );
            Ok(made)
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        /// Whether Windows still shows it.
        pub fn there(&self) -> bool {
            paths().is_none_or(|paths| {
                paths.iter().any(|path| source_of(path).as_deref() == Some(&*self.name))
            })
        }
    }

    impl Drop for Made {
        fn drop(&mut self) {
            if let Err(error) = self.driver.ask(REMOVE, &OURS, &mut ()) {
                log::warn!("the screen Leto made was not taken away: error {error}");
            }
        }
    }

    pub fn clear() {
        if let Ok(driver) = open()
            && driver.ask(REMOVE, &OURS, &mut ()).is_ok()
        {
            log::info!("a screen Leto had made and left behind is taken away");
        }
    }

    /// Tells the driver that Leto is there for as long as what this returns
    /// lives: it takes every screen away when no program has spoken to it
    /// for a few seconds.
    fn ping(driver: &Device) -> Result<mpsc::Sender<()>, String> {
        let mut watchdog = [0u32; 2];
        driver
            .ask(WATCHDOG, &(), &mut watchdog)
            .map_err(|error| format!("the SudoVDA driver did not answer (error {error})"))?;
        let (living, over) = mpsc::channel();
        // A driver that waits for no one says 0.
        if watchdog[0] > 0 {
            let every = Duration::from_secs(u64::from(watchdog[0])) / 3;
            // On a handle of its own: a driver answers one question at a
            // time on each.
            let driver = open()?;
            thread::Builder::new()
                .name("leto-screen alive".to_owned())
                .spawn(move || {
                    while over.recv_timeout(every) == Err(RecvTimeoutError::Timeout) {
                        if let Err(error) = driver.ask(PING, &(), &mut ()) {
                            log::debug!("the SudoVDA driver did not hear Leto: error {error}");
                        }
                    }
                })
                .map_err(|error| error.to_string())?;
        }
        Ok(living)
    }

    /// Gives the screen `name` this size and pace. Windows may show it as
    /// it remembers it from another stream.
    fn set(name: &str, size: Size) {
        let named = wide(name);
        // SAFETY: a plain structure of numbers, for which zeros are fine.
        let mut mode: DEVMODEW = unsafe { mem::zeroed() };
        mode.dmSize = size_of::<DEVMODEW>() as u16;
        // SAFETY: the name ends with a zero, and there is room for the mode.
        let known =
            unsafe { EnumDisplaySettingsW(named.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) } != 0;
        if known
            && (mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency)
                == (size.width, size.height, size.fps)
        {
            return;
        }
        mode.dmPelsWidth = size.width;
        mode.dmPelsHeight = size.height;
        mode.dmDisplayFrequency = size.fps;
        mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        // SAFETY: as above, with a mode of the size it says.
        let changed = unsafe {
            ChangeDisplaySettingsExW(
                named.as_ptr(),
                &mode,
                ptr::null_mut(),
                CDS_UPDATEREGISTRY,
                ptr::null(),
            )
        };
        if changed != DISP_CHANGE_SUCCESSFUL {
            log::warn!("the screen Leto made does not take {size}: answer {changed}");
        }
    }

    /// The screens Windows shows at this moment. `None` when it does not
    /// say.
    pub fn paths() -> Option<Vec<DISPLAYCONFIG_PATH_INFO>> {
        // The screens may change between the two questions.
        for _ in 0..3 {
            let (mut paths, mut modes) = (0, 0);
            // SAFETY: room for two numbers.
            let counted = unsafe {
                GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            };
            if counted != ERROR_SUCCESS {
                return None;
            }
            // SAFETY: plain structures of numbers, for which zeros are fine.
            let mut found: Vec<DISPLAYCONFIG_PATH_INFO> =
                vec![unsafe { mem::zeroed() }; paths as usize];
            // SAFETY: as above.
            let mut room: Vec<DISPLAYCONFIG_MODE_INFO> =
                vec![unsafe { mem::zeroed() }; modes as usize];
            // SAFETY: room for as many of each as is said.
            let asked = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut paths,
                    found.as_mut_ptr(),
                    &mut modes,
                    room.as_mut_ptr(),
                    ptr::null_mut(),
                )
            };
            match asked {
                ERROR_SUCCESS => {
                    found.truncate(paths as usize);
                    return Some(found);
                }
                ERROR_INSUFFICIENT_BUFFER => {}
                _ => return None,
            }
        }
        None
    }

    /// Whether a screen is plugged in at the end of `path`, or made by a
    /// driver: one that is not has nothing to name.
    fn real(path: &DISPLAYCONFIG_PATH_INFO) -> bool {
        // SAFETY: a plain structure of numbers, for which zeros are fine.
        let mut screen: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { mem::zeroed() };
        screen.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        screen.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        screen.header.adapterId = path.targetInfo.adapterId;
        screen.header.id = path.targetInfo.id;
        // SAFETY: a question whose size and kind are said at its start.
        let answered = unsafe { DisplayConfigGetDeviceInfo(&mut screen.header) } == 0;
        path.targetInfo.targetAvailable != 0 && answered && screen.monitorDevicePath[0] != 0
    }

    /// Whether there is a screen beside the one Windows calls `ours`.
    pub fn any_but(ours: Option<&str>) -> bool {
        let is_ours = |path: &DISPLAYCONFIG_PATH_INFO| {
            ours.is_some_and(|ours| source_of(path).as_deref() == Some(ours))
        };
        paths().is_none_or(|paths| paths.iter().any(|path| real(path) && !is_ours(path)))
    }

    /// What Windows calls the screen that was `added`, once it shows it.
    fn name_of(added: &Added) -> Option<String> {
        let mut paths = paths()?;
        paths.retain(|path| path.targetInfo.id == added.target);
        // Apollo goes by the number alone: a screen of another card may
        // have the same one, and comes after.
        let of_its_card = |path: &&DISPLAYCONFIG_PATH_INFO| {
            let card = path.targetInfo.adapterId;
            [card.LowPart, card.HighPart as u32] == added.card
        };
        paths.iter().find(of_its_card).or(paths.first()).and_then(source_of)
    }

    /// What Windows calls the screen of `path`.
    pub fn source_of(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
        // SAFETY: a plain structure of numbers, for which zeros are fine.
        let mut source: DISPLAYCONFIG_SOURCE_DEVICE_NAME = unsafe { mem::zeroed() };
        source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        source.header.adapterId = path.sourceInfo.adapterId;
        source.header.id = path.sourceInfo.id;
        // SAFETY: a question whose size and kind are said at its start.
        if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
            return None;
        }
        let name = &source.viewGdiDeviceName;
        let end = name.iter().position(|&letter| letter == 0).unwrap_or(name.len());
        Some(String::from_utf16_lossy(&name[..end]))
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_the_driver_is_told_has_the_sizes_it_expects() {
            assert_eq!(size_of::<Add>(), 56);
            assert_eq!(size_of::<Added>(), 12);
            assert_eq!(told("Leto"), *b"Leto\0\0\0\0\0\0\0\0\0\0");
            assert_eq!(told("a name that is too long")[13], 0);
        }

        #[test]
        fn windows_says_which_screens_it_shows() {
            let paths = paths().expect("Windows says");
            for path in &paths {
                println!("{:?}, plugged in: {}", source_of(path), real(path));
            }
            assert_eq!(any_but(None), paths.iter().any(real));
        }

        /// A runner has the driver only once Leto's installer was tried on
        /// it, which `LETO_TRY_DRIVERS` says: it must answer then.
        #[test]
        fn a_screen_is_made_where_the_driver_is_and_a_pc_without_it_says_so() {
            assert!(std::env::var_os("LETO_TRY_DRIVERS").is_none() || driver(), "no driver");
            let size = Size { width: 1280, height: 720, fps: 60 };
            match open() {
                Err(why) => assert_eq!(Made::new(size).err(), Some(why)),
                Ok(_) => assert!(Made::new(size).expect("a screen").there()),
            }
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::Size;

    /// No screen is made here.
    pub enum Made {}

    impl Made {
        pub fn new(_: Size) -> Result<Self, String> {
            Err("only a Windows PC is given a screen for now".to_owned())
        }

        pub fn name(&self) -> &str {
            match *self {}
        }

        pub fn there(&self) -> bool {
            match *self {}
        }
    }

    pub fn any_but(_: Option<&str>) -> bool {
        true
    }

    pub fn driver() -> bool {
        false
    }

    pub fn clear() {}
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;

    const LAPTOP: Size = Size { width: 1920, height: 1200, fps: 60 };
    const PHONE: Size = Size { width: 1904, height: 852, fps: 60 };

    /// A screen that counts how many there are.
    struct Made(Rc<Cell<i32>>);

    impl Made {
        fn new(count: &Rc<Cell<i32>>) -> Self {
            count.set(count.get() + 1);
            assert_eq!(count.get(), 1, "the one before goes first");
            Self(Rc::clone(count))
        }
    }

    impl Drop for Made {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    #[test]
    fn a_pc_with_a_screen_is_given_none() {
        let mut kept = Kept::<()>::new();
        let shown = kept.show(LAPTOP, |()| true, |_| true, |_| panic!("none is needed"));
        assert_eq!(shown, Ok(None));
        assert_eq!(kept.shown_by, 0);
    }

    #[test]
    fn a_screen_that_cannot_be_made_is_asked_for_again() {
        let mut kept = Kept::<()>::new();
        let shown = kept.show(LAPTOP, |()| true, |_| false, |_| Err("no driver".to_owned()));
        assert_eq!(shown, Err("no driver".to_owned()));
        assert_eq!(kept.show(LAPTOP, |()| true, |_| false, |_| Ok(())), Ok(Some(&())));
    }

    #[test]
    fn a_stream_that_comes_back_finds_the_screen_and_it_goes_after_the_last() {
        let count = Rc::new(Cell::new(0));
        let mut kept = Kept::new();
        let start = Instant::now();
        let first = kept.show(LAPTOP, |_| true, |_| false, |_| Ok(Made::new(&count)));
        assert!(matches!(first, Ok(Some(_))));
        kept.leave(start);
        assert!(!kept.tidy(start + STAYS / 2));

        // It is shown again, and nothing else is looked for.
        let again = kept.show(LAPTOP, |_| true, |_| true, |_| Err("made twice".to_owned()));
        assert!(matches!(again, Ok(Some(_))));
        assert!(!kept.tidy(start + STAYS * 2), "a stream shows it");
        assert_eq!(count.get(), 1);

        kept.leave(start + STAYS * 2);
        assert!(!kept.tidy(start + STAYS * 2 + STAYS / 2));
        assert!(kept.tidy(start + STAYS * 3));
        assert_eq!(count.get(), 0);
        assert!(!kept.tidy(start + STAYS * 4));
    }

    #[test]
    fn a_screen_of_another_size_or_that_went_is_made_again() {
        let count = Rc::new(Cell::new(0));
        let made = Cell::new(0);
        let mut kept = Kept::new();
        let make = |_| {
            made.set(made.get() + 1);
            Ok(Made::new(&count))
        };
        for (size, there, so_far) in
            [(LAPTOP, true, 1), (LAPTOP, true, 1), (PHONE, true, 2), (PHONE, false, 3)]
        {
            assert!(matches!(kept.show(size, |_| there, |_| false, make), Ok(Some(_))));
            assert_eq!((made.get(), count.get()), (so_far, 1));
            kept.leave(Instant::now());
        }
    }

    #[test]
    fn a_screen_someone_watches_stays_as_it_is_for_a_device_of_another_size() {
        let count = Rc::new(Cell::new(0));
        let mut kept = Kept::new();
        let make = |_| Ok(Made::new(&count));
        assert!(matches!(kept.show(LAPTOP, |_| true, |_| false, make), Ok(Some(_))));
        let joined = kept.show(PHONE, |_| true, |_| false, |_| Err("made again".to_owned()));
        assert!(matches!(joined, Ok(Some(_))));
        assert_eq!(kept.screen.as_ref().map(|(size, _)| *size), Some(LAPTOP));

        // The first leaves, and the other goes on with it as it is.
        kept.leave(Instant::now());
        assert_eq!((kept.shown_by, kept.left), (1, None));
        kept.leave(Instant::now());
        // Nobody watches: the next has it in its own size.
        assert!(matches!(kept.show(PHONE, |_| true, |_| false, make), Ok(Some(_))));
        assert_eq!(kept.screen.as_ref().map(|(size, _)| *size), Some(PHONE));
    }

    #[test]
    fn the_screen_that_goes_is_not_taken_for_one_the_pc_has() {
        let count = Rc::new(Cell::new(0));
        let mut kept = Kept::new();
        let make = |_| Ok(Made::new(&count));
        assert!(matches!(kept.show(LAPTOP, |_| true, |_| false, make), Ok(Some(_))));
        kept.leave(Instant::now());
        // Windows tells of the one Leto made, and of no other.
        let other = |ours: Option<&Made>| ours.is_none();
        assert!(matches!(kept.show(PHONE, |_| true, other, make), Ok(Some(_))));
        // Someone plugged a screen in: that one is streamed.
        kept.leave(Instant::now());
        assert!(matches!(kept.show(LAPTOP, |_| true, |_| true, make), Ok(None)));
        assert_eq!((count.get(), kept.shown_by), (0, 0));
    }
}
