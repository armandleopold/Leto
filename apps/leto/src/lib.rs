//! The Leto app: host and client in one window.
//!
//! The same code runs as a native desktop app, as an Android app and,
//! compiled to WebAssembly, in the browser. Each is a thin entry over this
//! library: `src/main.rs` for the desktop and the browser, `apps/leto-android`
//! for Android.

mod app;
mod backend;
#[cfg(not(target_arch = "wasm32"))]
mod clipboard;
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod drawing;
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod host;
mod input;
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod modes;
#[cfg(not(target_arch = "wasm32"))]
mod qr;
mod settings;
#[cfg(not(target_arch = "wasm32"))]
mod shared_clipboard;
mod state;
mod stats;
mod theme;
mod touch;
mod ui;
#[cfg(not(target_arch = "wasm32"))]
mod updates;
mod window;

/// Id of the `<canvas>` element the web build draws into.
#[cfg(target_arch = "wasm32")]
const CANVAS_ID: &str = "leto_canvas";

/// Id of the element that shows "Loading" until the first frame, then errors.
#[cfg(target_arch = "wasm32")]
const STATUS_ID: &str = "leto_status";

/// Runs the desktop app until its window closes.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub fn run_desktop() -> eframe::Result {
    use leto_system::instance;

    // Started by Windows as Leto's service, or by the app to set it up as
    // an administrator: no window then, and no claim on the one of the app.
    if let Some(code) = modes::run() {
        std::process::exit(code);
    }

    // The app has no terminal on Windows: what it says goes to a file.
    let log = leto_client::default_directory()
        .ok()
        .and_then(|settings| leto_client::logs::start("leto", &settings));

    // Started by the one it replaces, which is about to end.
    if std::env::args_os().nth(1).is_some_and(|first| first == updates::REPLACES)
        && let Ok(folder) = leto_client::default_directory()
    {
        instance::wait_for_the_last(&folder, std::time::Duration::from_secs(20));
    }

    // One Leto at a time: started again, it shows the one that runs, even
    // put away beside the clock, and opens no window of its own.
    let first = match leto_client::default_directory().map(|folder| instance::claim(&folder)) {
        Ok(Ok(instance::Claim::Other)) => {
            log::info!("Leto already runs: its window was shown instead");
            return Ok(());
        }
        Ok(Ok(instance::Claim::First(first))) => Some(first),
        Ok(Err(problem)) => {
            log::warn!("cannot tell whether Leto already runs: {problem}");
            None
        }
        Err(_) => None,
    };
    // Taken by the window that opens: one that could not open leaves it
    // to the next way of drawing.
    let first = std::cell::RefCell::new(first);

    // V-Sync is chosen once, before the window opens.
    let settings = settings::load();

    let choice = drawing::choose(
        std::env::var(drawing::VARIABLE).ok().as_deref(),
        leto_system::opengl::cards,
    );
    log::info!("the window is to draw with {}: {}", drawing::name(choice.order[0]), choice.why);
    let ended = drawing::run(&choice.order, |renderer| {
        let app_made = std::cell::Cell::new(false);
        let result = eframe::run_native(
            leto_core::brand::NAME,
            native_options(renderer, settings.vsync),
            Box::new(|cc| {
                app_made.set(true);
                log::info!("the window draws with {}", drawn_with(cc));
                if let Some(first) = first.borrow_mut().take() {
                    first.listen(shower(cc));
                }
                Ok(Box::new(app::LetoApp::new(cc, settings.clone())))
            }),
        );
        drawing::Opened { result, app_made: app_made.get() }
    });

    match ended {
        drawing::Ended::Ran(result) => {
            if let Err(error) = &result {
                log::error!("Leto's window ended on an error: {error}");
            }
            result
        }
        drawing::Ended::Unopened(unopened) => {
            let tried = unopened.lines();
            log::error!("Leto cannot open its window. What was tried:\n{tried}");
            let log = log.map_or_else(String::new, |log| {
                format!("\n\nThe log tells more: {}", log.display())
            });
            leto_system::alert::show(
                leto_core::brand::NAME,
                &format!(
                    "Leto cannot open its window: nothing on this computer draws it in 3D, \
                     neither OpenGL nor Direct3D. A virtual machine with Windows' basic \
                     display adapter can be like that, until it is given a graphics card or \
                     3D acceleration.\n\nWhat was tried:\n{tried}{log}"
                ),
            );
            Err(eframe::Error::AppCreation(
                format!("no way to draw the window opened it:\n{tried}").into(),
            ))
        }
    }
}

/// The window's options, drawn with `renderer`. With `vsync`, a picture
/// waits for the screen.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn native_options(renderer: eframe::Renderer, vsync: bool) -> eframe::NativeOptions {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../assets/brand/png/leto-icon-256.png"
    ))
    .expect("the embedded app icon is a valid PNG");

    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(leto_core::brand::NAME)
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([480.0, 360.0])
            // Where Leto draws the frame itself, in its top bar.
            .with_decorations(!ui::frame::OWN)
            .with_icon(icon),
        // A stream needs Ctrl+C and Ctrl+V as keys, for the PC. Leto's own
        // text fields get them back through `clipboard`.
        clipboard_shortcuts: false,
        renderer,
        ..Default::default()
    };
    options.glow_options.vsync = vsync;
    options.wgpu_options.surface.present_mode = if vsync {
        eframe::wgpu::PresentMode::AutoVsync
    } else {
        eframe::wgpu::PresentMode::AutoNoVsync
    };
    // Windows has Direct3D 12 for wgpu wherever it has an OpenGL that wgpu
    // could use. wgpu does not know Microsoft's OpenGL over the card made of
    // software for what it is, and would take it before that card itself.
    if cfg!(windows)
        && let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup
    {
        setup.instance_descriptor.backends.remove(eframe::wgpu::Backends::GL);
    }
    options
}

/// What the window draws with, for the log: the graphics card, or the card
/// made of software, and through what.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn drawn_with(cc: &eframe::CreationContext<'_>) -> String {
    if cc.gl.is_some() {
        return "OpenGL".to_owned();
    }
    cc.wgpu_render_state.as_ref().map_or_else(
        || "nothing known".to_owned(),
        |state| {
            let adapter = state.adapter.get_info();
            format!(
                "wgpu on {} ({:?}, {:?}, driver {} {})",
                adapter.name,
                adapter.backend,
                adapter.device_type,
                adapter.driver,
                adapter.driver_info
            )
        },
    )
}

/// What brings Leto's window back in front, when Leto is started again.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn shower(cc: &eframe::CreationContext<'_>) -> impl Fn() + Send + 'static {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let ctx = cc.egui_ctx.clone();
    // Windows draws nothing in a window it hid: Windows itself shows it.
    let window = match cc.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get()),
        _ => None,
    };
    move || {
        if let Some(window) = window {
            leto_system::shown::show(window);
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }
}

/// The Android activity the app runs in, as `apps/leto-android` is given it.
#[cfg(target_os = "android")]
pub use winit::platform::android::activity::AndroidApp;

/// The activity the app runs in, once it started.
#[cfg(target_os = "android")]
pub(crate) static ACTIVITY: std::sync::OnceLock<AndroidApp> = std::sync::OnceLock::new();

/// Runs the app in an Android activity until the system ends it. The
/// settings, pairings and logs go in the app's own folder.
#[cfg(target_os = "android")]
pub fn run_android(activity: AndroidApp) -> eframe::Result {
    if let Some(folder) = activity.internal_data_path() {
        leto_client::use_directory(folder);
    }
    if let Ok(settings) = leto_client::default_directory() {
        leto_client::logs::start("leto", &settings);
    }
    let settings = settings::load();
    // Its window is told how fast to draw, as it comes and goes.
    let _ = ACTIVITY.set(activity.clone());
    // Gamepads, which winit would make touches and unknown keys of.
    winit::platform::android::set_input_hook(leto_system::gamepad::hear);

    let mut options = eframe::NativeOptions {
        android_app: Some(activity),
        // As on the desktop: a stream needs Ctrl+C and Ctrl+V as keys.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    options.glow_options.vsync = settings.vsync;

    eframe::run_native(
        leto_core::brand::NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::LetoApp::new(cc, settings)))),
    )
}

/// Starts the app in the page's `<canvas>`.
#[cfg(target_arch = "wasm32")]
pub fn start_web() {
    use eframe::wasm_bindgen::JsCast as _;

    eframe::WebLogger::init(log::LevelFilter::Info).ok();

    wasm_bindgen_futures::spawn_local(async {
        let document = web_sys::window()
            .and_then(|window| window.document())
            .expect("Leto runs in a browser page");
        let status = document.get_element_by_id(STATUS_ID);
        let canvas = document
            .get_element_by_id(CANVAS_ID)
            .and_then(|element| element.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .expect("the page has a <canvas id=\"leto_canvas\">");

        let result = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(app::LetoApp::new(cc, settings::load())))),
            )
            .await;

        match (result, status) {
            (Ok(()), Some(status)) => status.remove(),
            (Ok(()), None) => {}
            (Err(error), status) => {
                log::error!("Leto failed to start: {error:?}");
                if let Some(status) = status {
                    status.set_text_content(Some(
                        "Leto could not start in this browser. The console has the details.",
                    ));
                }
            }
        }
    });
}
