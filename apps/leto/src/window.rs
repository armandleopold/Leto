//! What a stream asks of the window it is shown in: to fill the screen, to
//! keep the pointer, to leave the keyboard to the PC, and what the screen it
//! fills is like.
//!
//! A desktop window is asked through egui, and the system for what egui
//! does not do. A browser page is not egui's to command: the browser is
//! asked itself, and may refuse or change its mind when the person presses
//! Escape.

pub use leto_system::keyboard::Stroke;
pub use leto_system::span::{Span, Unspannable};
pub use leto_system::typing::Typed;

#[cfg(not(target_arch = "wasm32"))]
pub use desktop::*;
#[cfg(target_arch = "wasm32")]
pub use page::*;

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::{
        cell::{Cell, RefCell},
        time::Duration,
    };

    use egui::{Context, CursorGrab, ViewportCommand};
    use leto_core::{engine::ScreenMode, input::Key};
    use leto_system::{
        display, keyboard,
        span::{self, Held},
    };

    use super::{Span, Stroke, Unspannable};

    /// How the pointer is kept in the window. Each system offers one way
    /// only.
    const KEEP_POINTER: CursorGrab =
        if cfg!(target_os = "macos") { CursorGrab::Locked } else { CursorGrab::Confined };

    /// How often the screens a stream is stretched across are looked at,
    /// when nothing else has the window drawn.
    const SCREENS_EVERY: Duration = Duration::from_millis(500);

    thread_local! {
        /// The handle Windows gave Leto's window, on its thread.
        static WINDOW: Cell<Option<isize>> = const { Cell::new(None) };
        /// The window while it lies across several screens.
        static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
        /// What the log was last told of the external screens.
        static TOLD: RefCell<Option<Result<Span, Unspannable>>> = const { RefCell::new(None) };
    }

    /// Leto's window opened: `window` is the handle Windows gave it, where
    /// there is Windows.
    pub fn opened(window: Option<isize>) {
        WINDOW.set(window);
    }

    /// The external screens of this device as one, or why they are not.
    /// Cheap to call every frame.
    pub fn external_screens() -> Result<Span, Unspannable> {
        let found = span::span(&span::screens());
        TOLD.with_borrow_mut(|told| {
            if told.as_ref() == Some(&found) {
                return;
            }
            match &found {
                Ok(Span { area, refresh_hz, screens }) => log::info!(
                    "a stream goes across {} external screens: {} by {} at {}, {}, {refresh_hz} \
                     pictures a second",
                    screens.len(),
                    area.width,
                    area.height,
                    area.left,
                    area.top
                ),
                Err(why) => log::info!("a stream does not go across the external screens: {why}"),
            }
            *told = Some(found.clone());
        });
        found
    }

    /// The external screens as one, where the person asked for a stream
    /// across them (`across`) and they can be.
    fn spanned(across: bool) -> Option<Span> {
        across.then(external_screens)?.ok()
    }

    /// Whether a stream asked to go `across` the external screens does.
    pub fn goes_across(across: bool) -> bool {
        spanned(across).is_some()
    }

    /// Follows the screens the window lies across, if it does. Called every
    /// frame of a stream. True when one of them is gone, or they no longer
    /// make a rectangle: the window fills one screen from then on.
    pub fn follow_screens(ctx: &Context) -> bool {
        // Out of its place meanwhile: what Windows does to the window may
        // come back here.
        let Some(mut held) = HELD.take() else { return false };
        if held.follow(ctx.input(|input| input.focused)) {
            HELD.set(Some(held));
            ctx.request_repaint_after(SCREENS_EVERY);
            return false;
        }
        log::warn!(
            "the external screens changed during the stream: it goes on in full screen, on one \
             screen, as it is"
        );
        held.give_back();
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        true
    }

    /// Whether the window fills the screen, or several of them.
    pub fn fills_screen(ctx: &Context) -> bool {
        #[cfg(target_os = "android")]
        return {
            let _ = ctx;
            android::fills_screen()
        };
        #[cfg(not(target_os = "android"))]
        {
            HELD.with_borrow(Option::is_some)
                || ctx.input(|input| input.viewport().fullscreen.unwrap_or(false))
        }
    }

    /// Makes the window fill the screen, or all the external ones when
    /// asked to go `across` them and they make a rectangle.
    pub fn fill_screen(ctx: &Context, across: bool) {
        if let (Some(span), Some(window)) = (spanned(across), WINDOW.get()) {
            // Not both at once: winit keeps a window in full screen on one.
            if ctx.input(|input| input.viewport().fullscreen.unwrap_or(false)) {
                return;
            }
            if let Some(held) = Held::hold(window, span) {
                HELD.set(Some(held));
                ctx.request_repaint();
                return;
            }
        }
        #[cfg(target_os = "android")]
        android::fill_screen(true);
        #[cfg(not(target_os = "android"))]
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
    }

    /// Gives the screen back: the window is again where it was, and as it
    /// was.
    pub fn give_screen_back(ctx: &Context) {
        if let Some(held) = HELD.take() {
            held.give_back();
            ctx.request_repaint();
            return;
        }
        #[cfg(target_os = "android")]
        android::fill_screen(false);
        #[cfg(not(target_os = "android"))]
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
    }

    /// Keeps the pointer inside the window, hidden, or lets it go.
    pub fn keep_pointer(ctx: &Context, keep: bool) {
        let grab = if keep { KEEP_POINTER } else { CursorGrab::None };
        ctx.send_viewport_cmd(ViewportCommand::CursorGrab(grab));
        // Android's window has no such command: its Java side is asked.
        leto_system::bars::keep_mouse(keep);
    }

    /// Whether the pointer was taken back since it was last kept. A desktop
    /// window keeps what it was given.
    pub fn pointer_lost() -> bool {
        false
    }

    /// Starts listening to the system. Called once, when the app starts.
    pub fn watch(ctx: &Context) {
        // A key taken for the stream is passed on at the next frame.
        let ctx = ctx.clone();
        keyboard::set_wake({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        // And so is a gesture on the touchpad.
        leto_system::touchpad::set_wake({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        // And the system turning its apps light or dark is seen at once.
        leto_system::look::watch(move || ctx.request_repaint());
    }

    /// Leaves every key to the stream, the system's shortcuts too, or gives
    /// them back. Where the system does not let go of its shortcuts, the
    /// stream gets the keys the window gets. Cheap to call every frame.
    pub fn keep_keyboard(keep: bool) {
        keyboard::capture(keep);
    }

    /// Keeps this device and its screen awake while `awake`, whatever its
    /// power plan says, or lets them sleep again. Cheap to call every frame.
    pub fn keep_awake(awake: bool) {
        leto_system::awake::keep(awake);
    }

    /// A key reached the window although the system was to keep it for the
    /// stream: the system is asked again.
    pub fn slipped() {
        keyboard::slipped();
    }

    /// The keys the system gave the stream since the last call, in order.
    /// They never reach the window.
    pub fn keys() -> Vec<Stroke> {
        keyboard::take()
    }

    /// Shows the system's keyboard on the screen while one of the app's
    /// own text fields is chosen, and puts it away when not. Only Android
    /// has one to show. Cheap to call every frame.
    pub fn show_typing(typing: bool) {
        leto_system::typing::show(typing);
    }

    /// What the keyboard on the screen typed since the last call.
    pub fn typed() -> Vec<super::Typed> {
        leto_system::typing::typed()
    }

    /// The letter this device's layout prints on the key at `place`, named
    /// by where it sits on a US keyboard, where the system tells.
    pub fn printed_letter(place: Key) -> Option<char> {
        keyboard::letter_at(place)
    }

    /// The screen a stream shown now would fill: the one the window is on,
    /// its pixels and its pace as the system says, or as egui does, at 60
    /// pictures per second. All the external ones as one when asked to go
    /// `across` them and they make a rectangle.
    pub fn screen(ctx: &Context, across: bool) -> Option<ScreenMode> {
        if let Some(Span { area, refresh_hz, .. }) = spanned(across) {
            let (width, height) = (area.width.unsigned_abs(), area.height.unsigned_abs());
            return Some(ScreenMode { width, height, refresh_hz });
        }
        let (scale, monitor) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.native_pixels_per_point, viewport.monitor_size)
        });
        let scale = scale.unwrap_or(1.0);
        if let Some(mode) = display::of_active_window() {
            let display::Mode { width, height, refresh_hz } = mode;
            return Some(ScreenMode { width, height, refresh_hz });
        }
        // A monitor the phone is plugged into says its own pixels and pace;
        // the window may be smaller on it, in the system's desktop.
        if let Some(display::Mode { width, height, refresh_hz }) = display::plugged() {
            #[cfg(target_os = "android")]
            let (width, height, refresh_hz) = within_phone((width, height, refresh_hz));
            return Some(ScreenMode { width, height, refresh_hz });
        }
        let size = monitor? * scale;
        let (width, height) = (size.x.round() as u32, size.y.round() as u32);
        // A phone held upright streams on its side: it turns to landscape
        // for a stream, and the PC is asked for a landscape screen.
        #[cfg(target_os = "android")]
        let (width, height) = phone(width, height, phone_decodes_whole_screens());
        Some(ScreenMode { width, height, refresh_hz: 60 })
    }

    /// Whether the screen the window is on shows HDR now, or every external
    /// one for a stream `across` them. Only Windows says.
    pub fn shows_hdr(across: bool) -> bool {
        spanned(across).map_or_else(leto_system::hdr::of_active_window, |span| {
            span.screens.iter().all(|screen| leto_system::hdr::of_screen(&screen.name))
        })
    }

    /// Has the window drawn as fast as its screen shows, rather than at the
    /// 60 pictures a second Android leaves an app it was told nothing of:
    /// a Pixel's own screen shows 120. Cheap to call every frame.
    pub fn draw_at_screen_pace() {
        #[cfg(target_os = "android")]
        if let Some(window) = crate::ACTIVITY.get().and_then(|activity| activity.native_window()) {
            display::draw_at_screen_pace(window.ptr().as_ptr().cast());
        }
    }

    /// Whether the window is on a screen plugged into this device, rather
    /// than on its own: a phone's desktop on a monitor.
    pub fn on_plugged_screen() -> bool {
        display::plugged().is_some()
    }

    /// A phone's window fills a screen only on a monitor the phone is
    /// plugged into, where Android shows a desktop of windows: on its own
    /// screen the app has the whole screen already.
    #[cfg(target_os = "android")]
    mod android {
        use std::sync::atomic::{AtomicBool, Ordering};

        use leto_system::{desktop_mode, display};
        /// Whether the window was made to fill its screen.
        static FILLED: AtomicBool = AtomicBool::new(false);

        pub fn fills_screen() -> bool {
            FILLED.load(Ordering::Relaxed)
        }

        pub fn fill_screen(fill: bool) {
            if fill && display::plugged().is_none() {
                return;
            }
            if FILLED.swap(fill, Ordering::Relaxed) == fill {
                return;
            }
            // The desktop's window becomes the whole screen. The window's
            // own flag for it (`FLAG_FULLSCREEN`) is left alone: setting it
            // from here froze the app on a Pixel 9 Pro's desktop.
            desktop_mode::fill_screen(fill);
        }
    }

    /// Whether this phone decodes H.264 on its video hardware, which keeps
    /// up with pictures of its whole screen.
    #[cfg(target_os = "android")]
    fn phone_decodes_whole_screens() -> bool {
        leto_media::decodable().hardware.contains(leto_core::engine::Codec::H264)
    }

    /// The most pixels a second a phone is asked to show from a stream:
    /// what the video hardware of phones is made to decode, 2160p sixty
    /// times a second. A Pixel 9 Pro takes 5 ms over a 1080p picture, so a
    /// 1080p monitor at 144 Hz is asked for whole.
    #[cfg(any(target_os = "android", test))]
    const PHONE_PIXEL_RATE: u64 = 3840 * 2160 * 60;

    /// The pace a monitor is never asked below for the sake of
    /// [`PHONE_PIXEL_RATE`]: fewer pixels are asked for first.
    #[cfg(any(target_os = "android", test))]
    const PHONE_LEAST_PACE: u32 = 60;

    /// A monitor's `(width, height, pace)` brought within
    /// [`PHONE_PIXEL_RATE`]: a lower pace first, down to
    /// [`PHONE_LEAST_PACE`], then fewer pixels in the same shape, with a
    /// width the encoders take (a multiple of 8) and an even height.
    #[cfg(any(target_os = "android", test))]
    fn within_phone((width, height, pace): (u32, u32, u32)) -> (u32, u32, u32) {
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels * u64::from(pace) <= PHONE_PIXEL_RATE {
            return (width, height, pace);
        }
        let least = PHONE_LEAST_PACE.min(pace);
        let fits = u32::try_from(PHONE_PIXEL_RATE / pixels).unwrap_or(u32::MAX);
        // The highest pace screens are sold with that fits, if any.
        if let Some(fitting) = [120, 100, 90, 75, 60].into_iter().find(|&p| p < pace && p <= fits)
            && fitting >= least
        {
            return (width, height, fitting);
        }
        let most = PHONE_PIXEL_RATE / u64::from(least);
        // Width and height shrink alike: by the square root of the excess.
        let shrink = (most as f64 / pixels as f64).sqrt();
        let width = ((f64::from(width) * shrink) as u32 / 8 * 8).max(8);
        let height = ((f64::from(height) * shrink) as u32 / 2 * 2).max(2);
        (width, height, least)
    }

    /// The most a phone without a hardware decoder asks for on its short
    /// side. OpenH264 on its processor falls behind at its whole screen
    /// (2400 by 1080 and the like): the first picture came and no other.
    #[cfg(any(target_os = "android", test))]
    const PHONE_SHORT: u32 = 720;

    /// What a phone asks for: its whole screen in landscape when it
    /// `decodes_whole` screens; otherwise at most [`PHONE_SHORT`] high, with
    /// the shape of its screen and a width the encoders take (a multiple
    /// of 8).
    #[cfg(any(target_os = "android", test))]
    fn phone(width: u32, height: u32, decodes_whole: bool) -> (u32, u32) {
        let (long, short) = (width.max(height), width.min(height));
        if decodes_whole || short <= PHONE_SHORT {
            return (long, short);
        }
        let long = (u64::from(long) * u64::from(PHONE_SHORT) / u64::from(short)) as u32;
        ((long / 8 * 8).max(8), PHONE_SHORT)
    }

    #[cfg(test)]
    mod tests {
        use super::{phone, within_phone};

        #[test]
        fn a_monitor_too_fast_for_a_phone_is_asked_slower_then_smaller() {
            assert_eq!(within_phone((2856, 1280, 60)), (2856, 1280, 60));
            assert_eq!(within_phone((1920, 1080, 144)), (1920, 1080, 144));
            assert_eq!(within_phone((2560, 1440, 120)), (2560, 1440, 120));
            assert_eq!(within_phone((2560, 1440, 144)), (2560, 1440, 120));
            assert_eq!(within_phone((3840, 2160, 60)), (3840, 2160, 60));
            assert_eq!(within_phone((3840, 2160, 144)), (3840, 2160, 60));
            assert_eq!(within_phone((7680, 4320, 30)), (5424, 3054, 30));
            let (width, height, pace) = within_phone((5120, 2160, 100));
            assert_eq!(pace, 60);
            assert!(u64::from(width * height) * 60 <= 3840 * 2160 * 60, "{width}x{height}");
            assert!(width % 8 == 0 && height % 2 == 0 && width > height * 2);
        }

        #[test]
        fn a_phone_decoding_on_its_processor_asks_for_720_lines() {
            assert_eq!(phone(1080, 2400, false), (1600, 720));
            assert_eq!(phone(2400, 1080, false), (1600, 720));
            assert_eq!(phone(1440, 3120, false), (1560, 720));
            assert_eq!(phone(1080, 2340, false), (1560, 720));
            // A small screen is asked for as it is.
            assert_eq!(phone(320, 640, false), (640, 320));
        }

        #[test]
        fn a_phone_that_decodes_on_its_hardware_asks_for_its_whole_screen() {
            assert_eq!(phone(1080, 2400, true), (2400, 1080));
            assert_eq!(phone(2412, 1080, true), (2412, 1080));
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod page {
    use std::cell::{Cell, RefCell};

    use egui::{Context, Vec2, vec2};
    use js_sys::{Function, Reflect};
    use leto_core::engine::ScreenMode;
    use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
    use web_sys::{AddEventListenerOptions, Document, KeyboardEvent, MouseEvent};

    /// What became of the pointer.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Pointer {
        Free,
        /// The browser was asked to keep it, and has not answered.
        Asked,
        Kept,
        /// The browser took it back: the person pressed Escape, or the
        /// browser refused.
        Lost,
    }

    /// Where the browser's screen wake lock is, while a stream wants one.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Awake {
        /// Held, or not asked for: see [`WAKE_LOCK`].
        Free,
        /// Asked for, and not answered yet.
        Asked,
        /// The browser has none, or refused it, until the stream ends.
        Refused,
    }

    thread_local! {
        /// Whether the browser's own shortcuts are kept from acting.
        static KEYBOARD_KEPT: Cell<bool> = const { Cell::new(false) };
        static POINTER: Cell<Pointer> = const { Cell::new(Pointer::Free) };
        /// How the mouse moved while the pointer was kept.
        static MOVES: RefCell<Vec<Vec2>> = const { RefCell::new(Vec::new()) };
        /// Where the browser's screen wake lock is.
        static AWAKE: Cell<Awake> = const { Cell::new(Awake::Free) };
        /// The wake lock the browser gave, while a stream keeps the screen lit.
        static WAKE_LOCK: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    }

    fn document() -> Option<Document> {
        web_sys::window()?.document()
    }

    /// Starts listening to the page. Called once, when the app starts.
    pub fn watch(ctx: &Context) {
        let Some(document) = document() else { return };

        // Before anything else hears of a key: a stream's F5 is the PC's,
        // not the browser's way to load the page again.
        let keys = Closure::<dyn FnMut(KeyboardEvent)>::new(|event: KeyboardEvent| {
            if KEYBOARD_KEPT.get() {
                event.prevent_default();
            }
        });
        let first = AddEventListenerOptions::new();
        first.set_capture(true);
        listen(&document, "keydown", keys.as_ref(), Some(&first));
        // These listen for as long as the page lives.
        keys.forget();

        let repaint = ctx.clone();
        let moves = Closure::<dyn FnMut(MouseEvent)>::new(move |event: MouseEvent| {
            if POINTER.get() == Pointer::Kept {
                let moved = vec2(event.movement_x() as f32, event.movement_y() as f32);
                MOVES.with_borrow_mut(|moves| moves.push(moved));
                repaint.request_repaint();
            }
        });
        listen(&document, "mousemove", moves.as_ref(), None);
        moves.forget();

        let (page, repaint) = (document.clone(), ctx.clone());
        let changed = Closure::<dyn FnMut()>::new(move || {
            let kept = page.pointer_lock_element().is_some();
            let was = POINTER.get();
            POINTER.set(match (kept, was) {
                (true, _) => Pointer::Kept,
                (false, Pointer::Free) => Pointer::Free,
                (false, _) => Pointer::Lost,
            });
            repaint.request_repaint();
        });
        listen(&document, "pointerlockchange", changed.as_ref(), None);
        changed.forget();

        let repaint = ctx.clone();
        let refused = Closure::<dyn FnMut()>::new(move || {
            if POINTER.get() != Pointer::Free {
                POINTER.set(Pointer::Lost);
            }
            repaint.request_repaint();
        });
        listen(&document, "pointerlockerror", refused.as_ref(), None);
        refused.forget();
    }

    fn listen(
        document: &Document,
        event: &str,
        listener: &JsValue,
        options: Option<&AddEventListenerOptions>,
    ) {
        let listener = listener.unchecked_ref();
        let added = match options {
            Some(options) => document
                .add_event_listener_with_callback_and_add_event_listener_options(
                    event, listener, options,
                ),
            None => document.add_event_listener_with_callback(event, listener),
        };
        if added.is_err() {
            log::warn!("the page does not let Leto listen to {event}");
        }
    }

    /// Whether the page fills the screen.
    pub fn fills_screen(_ctx: &Context) -> bool {
        document().is_some_and(|document| document.fullscreen_element().is_some())
    }

    /// Makes the page fill the screen. A browser only does that when the
    /// person has just clicked or pressed something, and on one screen.
    pub fn fill_screen(ctx: &Context, _across: bool) {
        fill(ctx, true);
    }

    /// Gives the screen back.
    pub fn give_screen_back(ctx: &Context) {
        fill(ctx, false);
    }

    /// A page is not told of the screens of the device.
    pub fn external_screens() -> Result<super::Span, super::Unspannable> {
        Err(super::Unspannable::TooFew)
    }

    /// Never: see [`external_screens`].
    pub fn goes_across(_across: bool) -> bool {
        false
    }

    /// Nothing to follow: see [`external_screens`].
    pub fn follow_screens(_ctx: &Context) -> bool {
        false
    }

    fn fill(ctx: &Context, fill: bool) {
        let Some(document) = document() else { return };
        if fill == fills_screen(ctx) {
            return;
        }
        if fill {
            if let Some(page) = document.document_element()
                && page.request_fullscreen().is_err()
            {
                log::warn!("the browser did not let the page fill the screen");
            }
        } else {
            document.exit_fullscreen();
        }
        // On a page that fills the screen, Chrome and Edge can leave Escape
        // and the system's shortcuts to the page: to the PC, that is.
        keyboard_lock(fill);
    }

    /// Asks the browser for the keys it keeps for itself, or gives them
    /// back. Not every browser has this: the others keep them.
    fn keyboard_lock(lock: bool) {
        let Some(window) = web_sys::window() else { return };
        let Ok(keyboard) = Reflect::get(&window.navigator(), &"keyboard".into()) else { return };
        let name = if lock { "lock" } else { "unlock" };
        if let Ok(method) = Reflect::get(&keyboard, &name.into())
            && let Some(method) = method.dyn_ref::<Function>()
        {
            // The answer changes nothing Leto does.
            let _ = method.call0(&keyboard);
        }
    }

    /// Keeps the pointer on the page, hidden, or lets it go. The browser
    /// answers later, and may let go of it on its own.
    pub fn keep_pointer(_ctx: &Context, keep: bool) {
        let Some(document) = document() else { return };
        if keep {
            if let Some(canvas) = document.get_element_by_id(crate::CANVAS_ID) {
                POINTER.set(Pointer::Asked);
                canvas.request_pointer_lock();
            }
        } else {
            POINTER.set(Pointer::Free);
            MOVES.with_borrow_mut(Vec::clear);
            if document.pointer_lock_element().is_some() {
                document.exit_pointer_lock();
            }
        }
    }

    /// Whether the browser took the pointer back since it was last kept.
    /// Says so once.
    pub fn pointer_lost() -> bool {
        let lost = POINTER.get() == Pointer::Lost;
        if lost {
            POINTER.set(Pointer::Free);
        }
        lost
    }

    /// Keeps the browser's own shortcuts from acting, or lets them.
    pub fn keep_keyboard(keep: bool) {
        KEYBOARD_KEPT.set(keep);
    }

    /// Keeps the screen lit while `awake` with the browser's screen wake
    /// lock, or lets it sleep again. The browser lets go of the lock while
    /// the page is hidden: it is asked again once the page is shown. Cheap
    /// to call every frame.
    pub fn keep_awake(awake: bool) {
        if !awake {
            AWAKE.set(Awake::Free);
            if let Some(lock) = WAKE_LOCK.take() {
                let _ = call(&lock, "release", &JsValue::UNDEFINED);
            }
            return;
        }
        match AWAKE.get() {
            Awake::Asked | Awake::Refused => return,
            Awake::Free => {}
        }
        // A lock still held is kept; one the browser let go of is asked
        // again.
        let held = WAKE_LOCK.with_borrow(|lock| {
            lock.as_ref().is_some_and(|lock| {
                Reflect::get(lock, &JsValue::from_str("released"))
                    .ok()
                    .and_then(|released| released.as_bool())
                    == Some(false)
            })
        });
        if held || !page_shown() {
            return;
        }
        let Some(navigator) = web_sys::window().map(|window| window.navigator()) else { return };
        let Some(locks) = Reflect::get(&navigator, &JsValue::from_str("wakeLock"))
            .ok()
            .filter(|locks| locks.is_object())
        else {
            log::info!("this browser cannot keep the screen lit");
            AWAKE.set(Awake::Refused);
            return;
        };
        let Some(promise) = call(&locks, "request", &JsValue::from_str("screen"))
            .and_then(|promise| promise.dyn_into::<js_sys::Promise>().ok())
        else {
            AWAKE.set(Awake::Refused);
            return;
        };
        AWAKE.set(Awake::Asked);
        wasm_bindgen_futures::spawn_local(async move {
            let answer = wasm_bindgen_futures::JsFuture::from(promise).await;
            // The stream may have ended meanwhile.
            if AWAKE.get() != Awake::Asked {
                if let Ok(lock) = answer {
                    let _ = call(&lock, "release", &JsValue::UNDEFINED);
                }
                return;
            }
            match answer {
                Ok(lock) => {
                    log::info!("the browser keeps the screen lit");
                    WAKE_LOCK.set(Some(lock));
                    AWAKE.set(Awake::Free);
                }
                Err(error) => {
                    log::warn!("the browser does not keep the screen lit: {error:?}");
                    AWAKE.set(Awake::Refused);
                }
            }
        });
    }

    /// Whether the page is shown, which a wake lock needs.
    fn page_shown() -> bool {
        document()
            .and_then(|document| {
                Reflect::get(&document, &JsValue::from_str("visibilityState")).ok()
            })
            .and_then(|state| state.as_string())
            .is_none_or(|state| state == "visible")
    }

    /// Calls the method `name` of `object` with one argument.
    fn call(object: &JsValue, name: &str, argument: &JsValue) -> Option<JsValue> {
        let method =
            Reflect::get(object, &JsValue::from_str(name)).ok()?.dyn_into::<Function>().ok()?;
        method.call1(object, argument).ok()
    }

    /// A page gets every key from its browser, which keeps none from it.
    pub fn slipped() {}

    /// Keys taken from the system: a page gets every key it gets from its
    /// browser.
    pub fn keys() -> Vec<super::Stroke> {
        Vec::new()
    }

    /// The browser shows its own keyboard for the page's text fields.
    pub fn show_typing(_typing: bool) {}

    /// The browser types into the page itself.
    pub fn typed() -> Vec<super::Typed> {
        Vec::new()
    }

    /// A page is shown on whichever screen its browser is on.
    pub fn on_plugged_screen() -> bool {
        false
    }

    /// A browser tells what a key types, and nothing of its layout.
    pub fn printed_letter(_place: leto_core::input::Key) -> Option<char> {
        None
    }

    /// A browser is not asked.
    pub fn shows_hdr(_across: bool) -> bool {
        false
    }

    /// The screen of this device, lying down: a PC makes a screen for a
    /// phone as wide as the phone is long. A browser does not tell its pace.
    pub fn screen(_ctx: &Context, _across: bool) -> Option<ScreenMode> {
        let window = web_sys::window()?;
        let screen = window.screen().ok()?;
        let ratio = window.device_pixel_ratio();
        let (width, height) = (screen.width().ok()?, screen.height().ok()?);
        let pixels = |points: i32| (f64::from(points) * ratio).round() as u32;
        let (long, short) = (pixels(width.max(height)), pixels(width.min(height)));
        Some(ScreenMode { width: long, height: short, refresh_hz: 60 })
    }

    /// How the mouse moved while the pointer was kept, since the last call.
    pub fn mouse_moves() -> Vec<Vec2> {
        MOVES.with_borrow_mut(std::mem::take)
    }
}
