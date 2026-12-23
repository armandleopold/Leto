//! One window over several screens: which screens of this device a stream is
//! stretched across, the rectangle they make together, and Leto's window
//! held on exactly that rectangle.
//!
//! Some graphics drivers make one wide screen of two, and others, as
//! Qualcomm's, do not: Windows then sees two screens side by side, and the
//! full screen of a window is the whole of one of them. A window without a
//! frame may lie across both.
//!
//! Which screens and which rectangle is worked out by plain functions that
//! run anywhere ([`span`], [`after`], [`inside`]). Only Windows is asked for
//! its screens, and has windows held: elsewhere there are no [`screens`].

use std::fmt;

/// A rectangle of the desktop, in physical pixels. The corner of the main
/// screen is at 0, 0: what is on its left or above it is below zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    pub const fn right(self) -> i32 {
        self.left + self.width
    }

    pub const fn bottom(self) -> i32 {
        self.top + self.height
    }

    const fn pixels(self) -> i64 {
        self.width as i64 * self.height as i64
    }

    /// How many pixels are in both.
    fn shared_with(self, other: Self) -> i64 {
        let across = self.right().min(other.right()) - self.left.max(other.left);
        let down = self.bottom().min(other.bottom()) - self.top.max(other.top);
        i64::from(across.max(0)) * i64::from(down.max(0))
    }
}

/// A screen that shows a part of the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// What Windows calls the part of the desktop it shows, as
    /// `\\.\DISPLAY5`: another one after the screens changed, perhaps.
    pub name: String,
    /// What tells this screen from any other for as long as it is plugged
    /// in where it is.
    pub id: String,
    /// It is part of the device, as the panel of a laptop.
    pub internal: bool,
    pub area: Area,
    /// Pictures per second.
    pub refresh_hz: u32,
}

/// Several screens that make one rectangle together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub area: Area,
    /// The pace of the slowest of them, in pictures per second.
    pub refresh_hz: u32,
    pub screens: Vec<Screen>,
}

/// Why a stream is not stretched across the external screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unspannable {
    /// There are not two of them: nothing to stretch across.
    TooFew,
    /// They differ in height and in width.
    Sizes,
    /// They would fit together, and do not lie edge to edge.
    Places,
}

impl Unspannable {
    /// Why, as a person reads it.
    pub const fn words(self) -> &'static str {
        match self {
            Self::TooFew => "there are not two external screens",
            Self::Sizes => {
                "the external screens differ in size, and make no full rectangle together"
            }
            Self::Places => {
                "the external screens are not lined up edge to edge in Windows' display settings"
            }
        }
    }
}

impl fmt::Display for Unspannable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

/// The external ones of `screens` as one: every screen but the device's own
/// panel, which a PC without one does not have.
///
/// # Errors
///
/// Why they are not one rectangle.
pub fn span(screens: &[Screen]) -> Result<Span, Unspannable> {
    let external: Vec<Screen> = screens.iter().filter(|screen| !screen.internal).cloned().collect();
    together(external)
}

/// `screens` as one rectangle, which they have to fill without a hole.
fn together(screens: Vec<Screen>) -> Result<Span, Unspannable> {
    let [first, others @ ..] = screens.as_slice() else { return Err(Unspannable::TooFew) };
    if others.is_empty() {
        return Err(Unspannable::TooFew);
    }
    let (mut left, mut top) = (first.area.left, first.area.top);
    let (mut right, mut bottom) = (first.area.right(), first.area.bottom());
    for Screen { area, .. } in others {
        left = left.min(area.left);
        top = top.min(area.top);
        right = right.max(area.right());
        bottom = bottom.max(area.bottom());
    }
    let area = Area { left, top, width: right - left, height: bottom - top };
    let filled: i64 = screens.iter().map(|screen| screen.area.pixels()).sum();
    let apart = screens.iter().enumerate().all(|(at, one)| {
        screens[at + 1..].iter().all(|other| one.area.shared_with(other.area) == 0)
    });
    if filled != area.pixels() || !apart {
        let same = |side: fn(Area) -> i32| {
            others.iter().all(|screen| side(screen.area) == side(first.area))
        };
        let alike = same(|area| area.width) || same(|area| area.height);
        return Err(if alike { Unspannable::Places } else { Unspannable::Sizes });
    }
    let refresh_hz = screens.iter().map(|screen| screen.refresh_hz).min().unwrap_or(60);
    Ok(Span { area, refresh_hz, screens })
}

/// What becomes of a window that lies across screens once they changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    /// They are as they were.
    Stays,
    /// They still make a rectangle, elsewhere or of another size: the main
    /// screen is another one, or a mode was changed.
    Moves(Span),
    /// One is gone, or they no longer make a rectangle.
    Lost,
}

/// What becomes of a window across `held` when the screens are `now`. A
/// screen plugged in meanwhile changes nothing.
pub fn after(held: &Span, now: &[Screen]) -> After {
    let left: Vec<Screen> = now
        .iter()
        .filter(|screen| held.screens.iter().any(|was| was.id == screen.id))
        .cloned()
        .collect();
    if left.len() < held.screens.len() {
        return After::Lost;
    }
    match together(left) {
        Ok(span) if span.area == held.area => After::Stays,
        Ok(span) => After::Moves(span),
        Err(_) => After::Lost,
    }
}

/// Where a window that was at `area` goes on the `screens` there are now:
/// where it was if they show all of it, and otherwise whole on the one that
/// showed the most of it, no larger than that one.
pub fn inside(area: Area, screens: &[Screen]) -> Area {
    let shown: i64 = screens.iter().map(|screen| area.shared_with(screen.area)).sum();
    if shown >= area.pixels() {
        return area;
    }
    // The first of those that show as much: the main one, for a window that
    // none of them shows.
    let mut best: Option<(i64, Area)> = None;
    for screen in screens {
        let main = screen.area.left == 0 && screen.area.top == 0;
        let much = area.shared_with(screen.area) * 2 + i64::from(main);
        if best.is_none_or(|(most, _)| much > most) {
            best = Some((much, screen.area));
        }
    }
    let Some((_, screen)) = best else { return area };
    let (width, height) = (area.width.min(screen.width), area.height.min(screen.height));
    Area {
        left: area.left.clamp(screen.left, screen.right() - width),
        top: area.top.clamp(screen.top, screen.bottom() - height),
        width,
        height,
    }
}

/// The screens that show the desktop now, as they were at most half a
/// second ago. None where the system is not asked, which is everywhere but
/// on Windows.
pub fn screens() -> Vec<Screen> {
    #[cfg(windows)]
    return windows::screens();
    #[cfg(not(windows))]
    Vec::new()
}

/// Leto's window, held on the rectangle several screens make. Windows and
/// what draws in the window may want it elsewhere, as when the scale of the
/// text differs between two screens: it stays until it is given back.
///
/// Everything here is called on the thread of the window.
pub struct Held {
    #[cfg(windows)]
    inner: windows::Held,
    /// Nothing holds one elsewhere.
    #[cfg(not(windows))]
    never: std::convert::Infallible,
}

impl Held {
    /// Puts `window`, the handle Windows gave Leto's window, across `span`.
    /// `None` when Windows does not do it, or where there is none.
    pub fn hold(window: isize, span: Span) -> Option<Self> {
        #[cfg(windows)]
        return windows::Held::hold(window, span).map(|inner| Self { inner });
        #[cfg(not(windows))]
        {
            let _ = (window, span);
            None
        }
    }

    /// Follows the screens: the window goes where they went. Above the
    /// taskbar while it has the keyboard (`focused`), and among the other
    /// windows otherwise. Cheap to call every frame. False once the screens
    /// no longer make a rectangle: the window is then to be given back.
    pub fn follow(&mut self, focused: bool) -> bool {
        #[cfg(windows)]
        return self.inner.follow(focused);
        #[cfg(not(windows))]
        {
            let _ = focused;
            match self.never {}
        }
    }

    /// Puts the window back where it was, of the size it had, maximized if
    /// it was; on a screen that is still there if its own is gone.
    pub fn give_back(self) {
        #[cfg(windows)]
        self.inner.give_back();
        #[cfg(not(windows))]
        match self.never {}
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        cell::Cell,
        mem, ptr,
        sync::{Mutex, PoisonError},
        time::{Duration, Instant},
    };

    use windows_sys::Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
        },
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute},
            Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW},
        },
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowPlacement,
                GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, SW_SHOWMAXIMIZED,
                SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
                SWP_NOZORDER, SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT, WINDOWPOS,
                WM_DISPLAYCHANGE, WM_NCCALCSIZE, WM_NCDESTROY, WM_WINDOWPOSCHANGING, WS_EX_TOPMOST,
            },
        },
    };

    use super::{After, Area, Screen, Span, after, inside};
    use crate::{
        display::pace,
        virtual_screen::system::{paths, source_of},
    };

    /// How long what Windows said of its screens is kept: it is asked for
    /// every frame, and screens rarely change.
    const KEPT: Duration = Duration::from_millis(500);

    /// The screens as Windows last said, and when.
    static LAST: Mutex<Option<(Instant, Vec<Screen>)>> = Mutex::new(None);

    pub fn screens() -> Vec<Screen> {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((when, screens)) = last.as_ref()
            && when.elapsed() < KEPT
        {
            return screens.clone();
        }
        let screens = ask();
        *last = Some((Instant::now(), screens.clone()));
        screens
    }

    /// Has the next question asked of Windows again.
    fn forget() {
        *LAST.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn ask() -> Vec<Screen> {
        let mut screens: Vec<Screen> = Vec::new();
        for path in paths().unwrap_or_default() {
            let Some(name) = source_of(&path) else { continue };
            let (id, internal) = end_of(&path);
            // Two screens that show the same part of the desktop are one:
            // an external one, if either is.
            if let Some(same) = screens.iter_mut().find(|screen| screen.name == name) {
                if same.internal && !internal {
                    (same.id, same.internal) = (id, false);
                }
                continue;
            }
            let Some((area, refresh_hz)) = mode_of(&name) else { continue };
            screens.push(Screen { name, id, internal, area, refresh_hz });
        }
        screens
    }

    /// What is plugged in at the end of `path`: what tells it from others,
    /// and whether it is the device's own panel.
    fn end_of(path: &DISPLAYCONFIG_PATH_INFO) -> (String, bool) {
        let target = path.targetInfo;
        let internal = matches!(
            target.outputTechnology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        );
        // SAFETY: a plain structure of numbers, for which zeros are fine.
        let mut screen: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { mem::zeroed() };
        screen.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        screen.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        screen.header.adapterId = target.adapterId;
        screen.header.id = target.id;
        // SAFETY: a question whose size and kind are said at its start.
        let answered = unsafe { DisplayConfigGetDeviceInfo(&mut screen.header) } == 0;
        let device = &screen.monitorDevicePath;
        let end = device.iter().position(|&letter| letter == 0).unwrap_or(device.len());
        let id = if answered && end > 0 {
            String::from_utf16_lossy(&device[..end])
        } else {
            let card = target.adapterId;
            format!("{}-{}-{}", card.HighPart, card.LowPart, target.id)
        };
        (id, internal)
    }

    /// Where the screen `name` is on the desktop, and its pace.
    fn mode_of(name: &str) -> Option<(Area, u32)> {
        let named: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..DEVMODEW::default() };
        // SAFETY: the name ends with a zero, and the mode says its size.
        let read =
            unsafe { EnumDisplaySettingsW(named.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) };
        if read == 0 || mode.dmPelsWidth == 0 || mode.dmPelsHeight == 0 {
            return None;
        }
        // SAFETY: Windows fills in where a screen is, not a printer's paper.
        let corner = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
        let area = Area {
            left: corner.x,
            top: corner.y,
            width: i32::try_from(mode.dmPelsWidth).ok()?,
            height: i32::try_from(mode.dmPelsHeight).ok()?,
        };
        // 0 and 1 stand for the screen's own pace, unsaid.
        let hz = if mode.dmDisplayFrequency > 1 { pace(mode.dmDisplayFrequency) } else { 60 };
        Some((area, hz))
    }

    thread_local! {
        /// Where the window is held, for what hears its messages.
        static PLACE: Cell<Option<Area>> = const { Cell::new(None) };
    }

    /// Tells what listens to the window here from what others put there.
    const LISTENER: usize = 0x4C65_746F;

    /// `SWP_STATECHANGED`, which Windows' headers leave out: the window is
    /// being minimized, maximized or restored.
    const STATE_CHANGES: u32 = 0x8000;

    /// Hears what Windows tells the window before what draws in it does.
    unsafe extern "system" fn hear(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        match (message, PLACE.get()) {
            // All of the window is for the picture. winit moves the inside
            // of a window without a frame one pixel down, for its shadow:
            // the last line would be out of the screen.
            (WM_NCCALCSIZE, Some(_)) if wparam != 0 => return 0,
            (WM_WINDOWPOSCHANGING, Some(place)) => {
                // SAFETY: what this message brings, for as long as it lasts.
                let asked = unsafe { &mut *(lparam as *mut WINDOWPOS) };
                let stays = SWP_NOMOVE | SWP_NOSIZE;
                // SAFETY: the window that hears.
                let away = asked.flags & STATE_CHANGES != 0 || unsafe { IsIconic(window) } != 0;
                if !away && asked.flags & stays != stays {
                    asked.x = place.left;
                    asked.y = place.top;
                    asked.cx = place.width;
                    asked.cy = place.height;
                    asked.flags &= !stays;
                }
            }
            (WM_DISPLAYCHANGE, _) => forget(),
            (WM_NCDESTROY, _) => {
                PLACE.set(None);
                // SAFETY: the window that hears, on its thread.
                unsafe { RemoveWindowSubclass(window, Some(hear), LISTENER) };
            }
            _ => {}
        }
        // SAFETY: what Windows passed in, handed on.
        unsafe { DefSubclassProc(window, message, wparam, lparam) }
    }

    pub struct Held {
        window: HWND,
        span: Span,
        /// Where the window was, and how it lay.
        before: WINDOWPLACEMENT,
        /// Its rectangle then: one put against an edge of the screen has
        /// another in `before`, the one it goes back to.
        was_at: Area,
        /// The screens then.
        screens: Vec<Screen>,
        /// It is above every window, the taskbar too.
        on_top: bool,
    }

    impl Held {
        pub fn hold(window: isize, span: Span) -> Option<Self> {
            let window = window as HWND;
            let mut before = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..WINDOWPLACEMENT::default()
            };
            // SAFETY: room for the answer, which says its size.
            if unsafe { GetWindowPlacement(window, &mut before) } == 0 {
                return None;
            }
            let was_at = place_of(window)?;
            // SAFETY: a function that lives as long as the program. Windows
            // refuses it from another thread than the window's.
            if unsafe { SetWindowSubclass(window, Some(hear), LISTENER, 0) } == 0 {
                log::warn!("Windows does not let Leto hold its window across several screens");
                return None;
            }
            PLACE.set(Some(span.area));
            if before.showCmd != SW_SHOWNORMAL as u32 {
                // One that is maximized only ever fills one screen.
                let normal = WINDOWPLACEMENT { showCmd: SW_SHOWNORMAL as u32, ..before };
                // SAFETY: a placement that says its size.
                unsafe { SetWindowPlacement(window, &normal) };
            }
            dress(window, true);
            put(window, span.area);
            Some(Self { window, span, before, was_at, screens: screens(), on_top: false })
        }

        pub fn follow(&mut self, focused: bool) -> bool {
            match after(&self.span, &screens()) {
                After::Stays => {}
                After::Moves(span) => {
                    log::info!(
                        "the screens moved, and Leto's window with them: {}",
                        said(span.area)
                    );
                    PLACE.set(Some(span.area));
                    self.span = span;
                }
                After::Lost => return false,
            }
            // SAFETY: the window this holds.
            let away = unsafe { IsIconic(self.window) } != 0;
            if !away && place_of(self.window).is_some_and(|at| at != self.span.area) {
                put(self.window, self.span.area);
            }
            if focused != self.on_top {
                self.on_top = focused;
                level(self.window, focused);
            }
            true
        }

        pub fn give_back(self) {
            PLACE.set(None);
            // SAFETY: what `hold` put there, on the same thread.
            unsafe { RemoveWindowSubclass(self.window, Some(hear), LISTENER) };
            dress(self.window, false);
            if self.on_top {
                level(self.window, false);
            }
            let now = screens();
            let fits = |area| if now == self.screens { area } else { inside(area, &now) };
            if self.before.showCmd == SW_SHOWMAXIMIZED as u32 {
                let mut before = self.before;
                before.rcNormalPosition = rect_of(fits(area_of(before.rcNormalPosition)));
                // Twice: going back to a screen with another scale, what
                // draws in the window changes its size once on the way.
                for _ in 0..2 {
                    // SAFETY: a placement that says its size.
                    unsafe { SetWindowPlacement(self.window, &before) };
                }
            } else {
                put(self.window, fits(self.was_at));
            }
            // The inside of the window is counted as before again.
            let stays = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            // SAFETY: the window this held.
            unsafe {
                SetWindowPos(self.window, ptr::null_mut(), 0, 0, 0, 0, stays | SWP_FRAMECHANGED);
            }
        }
    }

    const fn area_of(rect: RECT) -> Area {
        Area {
            left: rect.left,
            top: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        }
    }

    const fn rect_of(area: Area) -> RECT {
        RECT { left: area.left, top: area.top, right: area.right(), bottom: area.bottom() }
    }

    fn said(area: Area) -> String {
        format!("{} by {} at {}, {}", area.width, area.height, area.left, area.top)
    }

    fn place_of(window: HWND) -> Option<Area> {
        let mut rect = RECT::default();
        // SAFETY: room for the answer.
        (unsafe { GetWindowRect(window, &mut rect) } != 0).then(|| area_of(rect))
    }

    /// Moves the window to `area`. Asked again if it is not there: what
    /// draws in it changes its size when the scale of its screen changes.
    fn put(window: HWND, area: Area) {
        for _ in 0..3 {
            // SAFETY: the window, moved without taking the keyboard.
            unsafe {
                SetWindowPos(
                    window,
                    ptr::null_mut(),
                    area.left,
                    area.top,
                    area.width,
                    area.height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            if place_of(window) == Some(area) {
                return;
            }
        }
        let at = place_of(window).map_or_else(|| "nowhere".to_owned(), said);
        log::warn!("Leto's window is not where it was asked: {at} instead of {}", said(area));
    }

    /// Above every window, the taskbar of each screen included, or among
    /// the others again: under the one the person went to.
    fn level(window: HWND, on_top: bool) {
        let above = if on_top {
            HWND_TOPMOST
        } else {
            // SAFETY: no arguments, then a window or none.
            unsafe {
                let front = GetForegroundWindow();
                let ordinary = !front.is_null()
                    && front != window
                    && GetWindowLongW(front, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0;
                if ordinary { front } else { HWND_NOTOPMOST }
            }
        };
        // SAFETY: the window, put after another, and nowhere else.
        unsafe {
            SetWindowPos(window, above, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Without the round corners and the thin border Windows 11 gives a
    /// window, which would hide pixels of the picture, or with them again.
    /// Windows 10 has neither, and refuses both.
    fn dress(window: HWND, plain: bool) {
        // `DWMWCP_DONOTROUND` and `DWMWCP_DEFAULT`, then `DWMWA_COLOR_NONE`
        // and `DWMWA_COLOR_DEFAULT`.
        let (corners, border) = if plain { (1u32, 0xFFFF_FFFEu32) } else { (0, 0xFFFF_FFFF) };
        for (what, value) in
            [(DWMWA_WINDOW_CORNER_PREFERENCE, corners), (DWMWA_BORDER_COLOR, border)]
        {
            // SAFETY: a number of the size said.
            unsafe {
                DwmSetWindowAttribute(
                    window,
                    what as u32,
                    ptr::from_ref(&value).cast(),
                    size_of::<u32>() as u32,
                );
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetClientRect, IsZoomed, SW_MAXIMIZE, ShowWindow,
            WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };

        use super::*;

        /// A window of its own for a test, closed at its end.
        struct Window(HWND);

        impl Window {
            fn open() -> Self {
                let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                // SAFETY: a kind of window Windows has itself.
                let window = unsafe {
                    CreateWindowExW(
                        0,
                        class.as_ptr(),
                        ptr::null(),
                        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        40,
                        50,
                        400,
                        300,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null(),
                    )
                };
                assert!(!window.is_null(), "Windows opened no window");
                Self(window)
            }

            fn inside(&self) -> (i32, i32) {
                let mut rect = RECT::default();
                // SAFETY: room for the answer.
                assert_ne!(unsafe { GetClientRect(self.0, &mut rect) }, 0);
                (rect.right, rect.bottom)
            }
        }

        impl Drop for Window {
            fn drop(&mut self) {
                // SAFETY: the window opened above, closed once.
                unsafe { DestroyWindow(self.0) };
            }
        }

        /// The left and the right half of the screen of the PC that runs
        /// this, as if each were a screen.
        fn halves() -> Span {
            let whole = screens().into_iter().next().expect("Windows has a screen");
            let half = Area { width: whole.area.width / 2, ..whole.area };
            let other = Area { left: half.right(), ..half };
            let screens =
                vec![Screen { area: half, ..whole.clone() }, Screen { area: other, ..whole }];
            super::super::together(screens).expect("two halves make a whole")
        }

        #[test]
        fn windows_says_where_its_screens_are() {
            let screens = screens();
            println!("{screens:?}");
            assert!(screens.iter().any(|screen| (screen.area.left, screen.area.top) == (0, 0)));
            for screen in &screens {
                assert!(screen.area.width >= 640 && screen.area.height >= 480, "{screen:?}");
                assert!(!screen.id.is_empty() && screen.refresh_hz >= 24, "{screen:?}");
            }
        }

        #[test]
        fn a_held_window_is_all_picture_stays_put_and_goes_back() {
            let window = Window::open();
            let before = place_of(window.0);
            let span = halves();
            let area = span.area;
            let held = Held::hold(window.0 as isize, span).expect("held");
            assert_eq!(place_of(window.0), Some(area));
            assert_eq!(window.inside(), (area.width, area.height), "no frame, no title bar");
            // Moved and resized as when the scale changes on the way.
            // SAFETY: the window opened above.
            unsafe {
                SetWindowPos(window.0, ptr::null_mut(), 10, 10, 500, 200, SWP_NOZORDER);
            }
            assert_eq!(place_of(window.0), Some(area));
            held.give_back();
            assert_eq!(place_of(window.0), before);
            assert_ne!(window.inside(), (area.width, area.height));
        }

        #[test]
        fn a_maximized_window_is_maximized_again() {
            let window = Window::open();
            let normal = place_of(window.0);
            // SAFETY: the window opened above.
            unsafe { ShowWindow(window.0, SW_MAXIMIZE) };
            let before = place_of(window.0);
            let held = Held::hold(window.0 as isize, halves()).expect("held");
            // SAFETY: as above.
            assert_eq!(unsafe { IsZoomed(window.0) }, 0);
            held.give_back();
            // SAFETY: as above.
            assert_ne!(unsafe { IsZoomed(window.0) }, 0);
            assert_eq!(place_of(window.0), before);
            // SAFETY: as above.
            unsafe { ShowWindow(window.0, SW_SHOWNORMAL) };
            assert_eq!(place_of(window.0), normal);
        }

        #[test]
        fn a_window_whose_screens_are_gone_says_so() {
            let window = Window::open();
            let mut span = halves();
            let mut held = Held::hold(window.0 as isize, span.clone()).expect("held");
            for (at, screen) in span.screens.iter_mut().enumerate() {
                screen.id = format!("a screen that is gone, {at}");
            }
            held.span = span;
            assert!(!held.follow(true));
            held.give_back();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(left: i32, top: i32, width: i32, height: i32) -> Area {
        Area { left, top, width, height }
    }

    fn screen(id: &str, area: Area, refresh_hz: u32) -> Screen {
        Screen { name: format!(r"\\.\{id}"), id: id.to_owned(), internal: false, area, refresh_hz }
    }

    /// The panel of a laptop.
    fn panel(area: Area) -> Screen {
        Screen { internal: true, ..screen("panel", area, 60) }
    }

    fn full_hd(id: &str, left: i32, top: i32) -> Screen {
        screen(id, at(left, top, 1920, 1080), 120)
    }

    fn area(screens: &[Screen]) -> Result<Area, Unspannable> {
        span(screens).map(|span| span.area)
    }

    #[test]
    fn two_screens_side_by_side_are_one_wide_one() {
        let span = span(&[full_hd("a", 0, 0), full_hd("b", 1920, 0)]).expect("a rectangle");
        assert_eq!(span.area, at(0, 0, 3840, 1080));
        assert_eq!(span.refresh_hz, 120);
        assert_eq!(span.screens.len(), 2);
    }

    #[test]
    fn a_screen_on_the_left_of_the_main_one_is_below_zero() {
        let screens = [full_hd("main", 0, 0), full_hd("b", -1920, 0)];
        assert_eq!(area(&screens), Ok(at(-1920, 0, 3840, 1080)));
    }

    #[test]
    fn stacked_screens_are_one_tall_one() {
        let screens = [full_hd("main", 0, 0), full_hd("above", 0, -1080)];
        assert_eq!(area(&screens), Ok(at(0, -1080, 1920, 2160)));
    }

    #[test]
    fn four_screens_in_a_square_are_one() {
        let screens = [
            full_hd("a", 0, 0),
            full_hd("b", 1920, 0),
            full_hd("c", 0, 1080),
            full_hd("d", 1920, 1080),
        ];
        assert_eq!(area(&screens), Ok(at(0, 0, 3840, 2160)));
    }

    #[test]
    fn the_panel_of_the_laptop_is_left_out() {
        let screens = [panel(at(0, 0, 1920, 1200)), full_hd("a", 1920, 0), full_hd("b", 3840, 0)];
        assert_eq!(area(&screens), Ok(at(1920, 0, 3840, 1080)));
        // Under them, where it touches both.
        let screens =
            [panel(at(0, 0, 1920, 1200)), full_hd("a", -960, -1080), full_hd("b", 960, -1080)];
        assert_eq!(area(&screens), Ok(at(-960, -1080, 3840, 1080)));
    }

    #[test]
    fn fewer_than_two_external_screens_change_nothing() {
        assert_eq!(area(&[]), Err(Unspannable::TooFew));
        assert_eq!(area(&[full_hd("a", 0, 0)]), Err(Unspannable::TooFew));
        let laptop = [panel(at(0, 0, 1920, 1200)), full_hd("a", 1920, 0)];
        assert_eq!(area(&laptop), Err(Unspannable::TooFew));
    }

    #[test]
    fn screens_of_different_heights_are_not_one() {
        let screens = [full_hd("a", 0, 0), screen("b", at(1920, 0, 2560, 1440), 60)];
        assert_eq!(area(&screens), Err(Unspannable::Sizes));
    }

    #[test]
    fn a_gap_or_a_step_between_the_screens_is_refused() {
        let gap = [full_hd("a", 0, 0), full_hd("b", 2000, 0)];
        assert_eq!(area(&gap), Err(Unspannable::Places));
        let step = [full_hd("a", 0, 0), full_hd("b", 1920, 40)];
        assert_eq!(area(&step), Err(Unspannable::Places));
        // The laptop's panel between two external screens is a gap too.
        let between = [full_hd("a", -1920, 0), panel(at(0, 0, 1920, 1080)), full_hd("b", 1920, 0)];
        assert_eq!(area(&between), Err(Unspannable::Places));
    }

    #[test]
    fn screens_that_overlap_as_much_as_they_leave_out_are_not_one() {
        let screens = [
            screen("a", at(0, 0, 100, 100), 60),
            screen("b", at(50, 0, 100, 100), 60),
            screen("c", at(200, 0, 50, 100), 60),
        ];
        // 250 by 100 in all, and as many pixels, counted twice in places.
        assert_eq!(area(&screens), Err(Unspannable::Places));
    }

    #[test]
    fn the_slowest_screen_sets_the_pace() {
        let screens = [full_hd("a", 0, 0), screen("b", at(1920, 0, 1920, 1080), 60)];
        assert_eq!(span(&screens).map(|span| span.refresh_hz), Ok(60));
    }

    #[test]
    fn a_window_follows_its_screens_until_one_is_gone() {
        let laptop = panel(at(0, 0, 1920, 1200));
        let (a, b) = (full_hd("a", 1920, 0), full_hd("b", 3840, 0));
        let held = span(&[laptop.clone(), a.clone(), b.clone()]).expect("a rectangle");
        assert_eq!(after(&held, &[laptop.clone(), a.clone(), b.clone()]), After::Stays);
        // One more screen, further on.
        let more = [laptop.clone(), a.clone(), b.clone(), full_hd("c", 5760, 0)];
        assert_eq!(after(&held, &more), After::Stays);
        // The main screen is now the second external one.
        let moved = [panel(at(-3840, 0, 1920, 1200)), full_hd("a", -1920, 0), full_hd("b", 0, 0)];
        let After::Moves(there) = after(&held, &moved) else { panic!("it goes along") };
        assert_eq!(there.area, at(-1920, 0, 3840, 1080));
        // One unplugged, both, and one moved away from the other.
        assert_eq!(after(&held, &[laptop.clone(), a.clone()]), After::Lost);
        assert_eq!(after(&held, std::slice::from_ref(&laptop)), After::Lost);
        assert_eq!(after(&held, &[laptop, a, full_hd("b", 3840, 500)]), After::Lost);
    }

    #[test]
    fn a_window_goes_back_to_a_screen_that_is_there() {
        let main = panel(at(0, 0, 1920, 1200));
        let both = [main.clone(), full_hd("a", 1920, 0)];
        let on_both = at(1800, 100, 960, 600);
        assert_eq!(inside(on_both, &both), on_both);
        // The external one is gone, with most of the window, or all of it.
        let left = std::slice::from_ref(&main);
        assert_eq!(inside(on_both, left), at(960, 100, 960, 600));
        assert_eq!(inside(at(2400, 100, 960, 600), left), at(960, 100, 960, 600));
        // Larger than what is left.
        assert_eq!(inside(at(1920, 0, 2560, 1440), left), at(0, 0, 1920, 1200));
        // With several left and none that showed it, the main one.
        let others = [full_hd("b", -1920, 0), main];
        assert_eq!(inside(at(5000, 0, 960, 600), &others), at(960, 0, 960, 600));
        assert_eq!(inside(on_both, &[]), on_both);
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_there_are_no_screens_to_span() {
        assert_eq!(span(&screens()), Err(Unspannable::TooFew));
    }
}
