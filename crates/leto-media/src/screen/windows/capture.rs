//! The pictures of the screen, as the graphics card shows them.
//!
//! Windows hands a program each picture of a screen as the card that
//! shows it holds it ("desktop duplication"): nothing is copied to memory,
//! and the program is woken the moment the screen changes. Sunshine and
//! Apollo capture the same way.
//!
//! What it does not give: the pointer, which Windows draws apart, and the
//! screens Windows keeps to itself, where it asks for a password or for an
//! administrator. While one of those is up, the screen cannot be captured
//! by an ordinary program, and the last picture stays.
//!
//! A screen in HDR is handed over in sixteen bits for each colour, to a
//! program that asks for it: numbers that grow as light does, where 1 is
//! 80 candelas a square metre and more is brighter than that. To others
//! Windows gives eight bits, with what is brighter than white cut off.

use std::{
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_9_1,
                D3D_FEATURE_LEVEL_9_2, D3D_FEATURE_LEVEL_9_3, D3D_FEATURE_LEVEL_10_0,
                D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
            },
            Direct3D11::{
                D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
                ID3D11DeviceContext, ID3D11Multithread, ID3D11ShaderResourceView, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT},
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL,
                DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC, IDXGIAdapter1,
                IDXGIDevice1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
                IDXGIOutputDuplication, IDXGIResource,
            },
            Gdi::{
                RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
            },
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
    },
    core::Interface,
};

/// How long capturing waits for a first picture before Windows is asked
/// to draw the screen again.
const NUDGE_AFTER: Duration = Duration::from_millis(150);

/// How often the screen is asked for again while Windows keeps it.
const ASKED_AGAIN_EVERY: Duration = Duration::from_millis(100);

/// How long Windows may keep the screen before capturing starts over from
/// nothing: the screen may be another one by then.
const KEPT_FOR: Duration = Duration::from_secs(3);

/// What a card is asked to be able to do, the most first: the list Apollo
/// asks with, on the cards its encoders are known to work with. Left to
/// itself, Windows starts at the second.
pub const LEVELS: [D3D_FEATURE_LEVEL; 7] = [
    D3D_FEATURE_LEVEL_11_1,
    D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_9_3,
    D3D_FEATURE_LEVEL_9_2,
    D3D_FEATURE_LEVEL_9_1,
];

/// The screen of this PC that Windows calls `named`, or else its main
/// screen, and the graphics card that shows it, ready to work for Leto.
pub fn screen(named: Option<&str>) -> windows::core::Result<(ID3D11Device, IDXGIOutput1)> {
    let none = windows::core::Error::empty;
    // SAFETY: plain questions to Windows about its cards and their
    // screens, each answer checked before it is used.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut found: Option<(IDXGIAdapter1, IDXGIOutput)> = None;
        'cards: for card in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(card) else { break };
            for screen in 0.. {
                let Ok(output) = adapter.EnumOutputs(screen) else { break };
                let Ok(about) = output.GetDesc() else { continue };
                if !about.AttachedToDesktop.as_bool() {
                    continue;
                }
                // The main screen is the one the desktop is counted from.
                let at = about.DesktopCoordinates;
                let wanted = match named {
                    Some(named) => called(&about) == named,
                    None => at.left == 0 && at.top == 0,
                };
                if wanted {
                    found = Some((adapter, output));
                    break 'cards;
                }
                if found.is_none() {
                    found = Some((adapter.clone(), output));
                }
            }
        }
        let (adapter, output) = found.ok_or_else(|| {
            windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "this PC shows no screen at this moment",
            )
        })?;

        // With what video needs where the card has it.
        let mut device = None;
        let pixels = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        for flags in [pixels | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, pixels] {
            let made = make(&adapter, flags, &mut device);
            if made.is_ok() && device.is_some() {
                break;
            }
            if flags == pixels {
                made?;
            }
        }
        let device = device.ok_or_else(none)?;
        ready(&device);
        if let Ok(about) = output.GetDesc() {
            let at = about.DesktopCoordinates;
            log::info!(
                "the screen is {}, {} by {}",
                called(&about),
                at.right - at.left,
                at.bottom - at.top
            );
        }
        Ok((device, output.cast()?))
    }
}

/// What Windows calls the screen that `output` is.
pub fn name_of(output: &IDXGIOutput1) -> windows::core::Result<String> {
    // SAFETY: a plain question.
    unsafe { output.GetDesc() }.map(|about| called(&about))
}

/// What Windows calls a screen.
fn called(about: &DXGI_OUTPUT_DESC) -> String {
    let name = &about.DeviceName;
    let end = name.iter().position(|&letter| letter == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..end])
}

/// A device on `adapter`.
///
/// # Safety
///
/// Plain calls, with room for what comes back.
unsafe fn make(
    adapter: &IDXGIAdapter1,
    flags: D3D11_CREATE_DEVICE_FLAG,
    device: &mut Option<ID3D11Device>,
) -> windows::core::Result<()> {
    // SAFETY: as the caller promises.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            flags,
            Some(&LEVELS),
            D3D11_SDK_VERSION,
            Some(device),
            None,
            None,
        )
    }
}

/// Readies `device` for a stream: several threads use it, an encoder's
/// among them, and its work goes before that of the game that fills the
/// screen, which would otherwise make every picture wait.
pub fn ready(device: &ID3D11Device) {
    // SAFETY: plain settings of the device, each of which it may refuse.
    unsafe {
        if let Ok(shared) = device.cast::<ID3D11Multithread>() {
            let _ = shared.SetMultithreadProtected(true);
        }
        if let Ok(card) = device.cast::<IDXGIDevice1>() {
            let _ = card.SetMaximumFrameLatency(1);
            if let Err(error) = card.SetGPUThreadPriority(7) {
                log::debug!("the card gives Leto no priority: {}", error.message());
            }
        }
    }
}

/// What Windows hands the pictures of `output` through, and whether they
/// come in HDR: when it is taken, and the screen shows it.
fn duplicated(
    device: &ID3D11Device,
    output: &IDXGIOutput1,
    takes_hdr: bool,
) -> windows::core::Result<(IDXGIOutputDuplication, bool)> {
    if takes_hdr
        && let Ok(newer) = output.cast::<IDXGIOutput5>()
        // Asked of Windows each time: what `output` itself says is what was
        // true when it was found.
        // SAFETY: a plain question.
        && unsafe { output.GetDesc() }.is_ok_and(|about| leto_system::hdr::of_screen(&called(&about)))
    {
        // Eight bits too, which Windows wants among them.
        let taken = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
        // SAFETY: a plain call into the screen. Windows answers a thread
        // that knows of screens with large text only, and it is made one
        // for the length of the call.
        let found = unsafe {
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let found = newer.DuplicateOutput1(device, 0, &taken);
            if !before.is_invalid() {
                SetThreadDpiAwarenessContext(before);
            }
            found
        };
        match found {
            Ok(duplication) => {
                // SAFETY: a plain question.
                let given = unsafe { duplication.GetDesc() }.ModeDesc.Format;
                log::info!("the screen shows HDR, and is captured in {given:?}");
                return Ok((duplication, true));
            }
            Err(error) => {
                log::warn!("the screen is not handed over in HDR: {}", error.message());
            }
        }
    }
    // SAFETY: a plain call into the screen.
    unsafe { output.DuplicateOutput(device) }.map(|duplication| (duplication, false))
}

/// The screen being captured.
pub struct Capture {
    device: ID3D11Device,
    commands: ID3D11DeviceContext,
    output: IDXGIOutput1,
    /// HDR is taken where the screen shows it.
    takes_hdr: bool,
    /// The screen is handed over in HDR.
    hdr: bool,
    /// What Windows hands the pictures through. `None` while Windows keeps
    /// the screen, with since when.
    duplication: Option<IDXGIOutputDuplication>,
    kept_since: Option<Instant>,
    /// A picture is held, and Windows waits for it back.
    holding: bool,
    /// A copy of the screen for a card whose pictures a program cannot
    /// read as they are, and how it is read.
    own: Option<Own>,
    /// When the screen began to be captured, and whether a picture of it
    /// came since. Windows hands a picture over when the screen changes:
    /// one that stays still may give none, and a stream none to begin
    /// with.
    opened: Instant,
    seen_once: bool,
    /// Windows was asked to draw the screen again, for that first picture.
    nudged: bool,
}

struct Own {
    texture: ID3D11Texture2D,
    read: ID3D11ShaderResourceView,
    like: (u32, u32, DXGI_FORMAT),
}

/// One picture of the screen, on the card: how a program reads it, and
/// how many pixels it is across and down.
pub struct Seen {
    pub read: ID3D11ShaderResourceView,
    pub size: (u32, u32),
    /// Its numbers grow as light does: see the top of this file. Those of
    /// an ordinary picture grow as an eye sees light.
    pub light: bool,
}

impl Capture {
    /// Starts capturing `output` with `device`, which is on the card that
    /// shows it: in HDR while the screen shows it, for one that
    /// `takes_hdr`.
    pub fn new(
        device: &ID3D11Device,
        output: &IDXGIOutput1,
        takes_hdr: bool,
    ) -> windows::core::Result<Self> {
        // Windows may show the desktop where it asks for a password, or
        // for an administrator: a host that runs as the system captures it.
        leto_system::input_desktop::follow();
        let handed = duplicated(device, output, takes_hdr)?;
        Self::with(device, output, takes_hdr, Some(handed))
    }

    /// The same for a screen that was captured until this moment, which
    /// Windows may not hand over again at once: it is then asked again.
    pub fn patient(
        device: &ID3D11Device,
        output: &IDXGIOutput1,
        takes_hdr: bool,
    ) -> windows::core::Result<Self> {
        leto_system::input_desktop::follow();
        let handed = duplicated(device, output, takes_hdr)
            .inspect_err(|error| log::debug!("the screen is asked for again: {}", error.message()));
        Self::with(device, output, takes_hdr, handed.ok())
    }

    fn with(
        device: &ID3D11Device,
        output: &IDXGIOutput1,
        takes_hdr: bool,
        handed: Option<(IDXGIOutputDuplication, bool)>,
    ) -> windows::core::Result<Self> {
        let hdr = handed.as_ref().is_some_and(|&(_, hdr)| hdr);
        let kept_since = handed.is_none().then(Instant::now);
        Ok(Self {
            device: device.clone(),
            // SAFETY: a plain question to the device.
            commands: unsafe { device.GetImmediateContext()? },
            output: output.clone(),
            takes_hdr,
            hdr,
            duplication: handed.map(|(duplication, _)| duplication),
            kept_since,
            holding: false,
            own: None,
            opened: Instant::now(),
            seen_once: false,
            nudged: false,
        })
    }

    /// The device it captures with.
    pub const fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Takes HDR from now on, or no longer: those who watch changed.
    pub fn take_hdr(&mut self, takes_hdr: bool) {
        if takes_hdr == self.takes_hdr {
            return;
        }
        self.takes_hdr = takes_hdr;
        let differs = if takes_hdr {
            name_of(&self.output).is_ok_and(|name| leto_system::hdr::of_screen(&name))
        } else {
            self.hdr
        };
        if differs {
            self.release();
            self.duplication = None;
            self.kept_since = Some(Instant::now());
            self.own = None;
        }
    }

    /// Whether the screen is handed over in HDR at this moment.
    pub const fn hdr(&self) -> bool {
        self.hdr
    }

    /// The next picture of the screen, waiting up to `patience` for the
    /// screen to change. `None` when it stayed the same, or while Windows
    /// keeps it. The picture is held until [`Self::release`] or the next
    /// call.
    pub fn next(&mut self, patience: Duration) -> windows::core::Result<Option<Seen>> {
        let until = Instant::now() + patience;
        loop {
            self.release();
            let left = until.saturating_duration_since(Instant::now());
            let Some(duplication) = self.duplication.clone() else {
                // Windows keeps the screen: it is asked for again, a few
                // times a second.
                thread::sleep(left.min(ASKED_AGAIN_EVERY));
                self.ask_again()?;
                if self.duplication.is_none() || Instant::now() >= until {
                    return Ok(None);
                }
                continue;
            };
            let mut about = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut picture: Option<IDXGIResource> = None;
            let wait = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: room for what Windows says about the picture and for
            // the picture itself, which is given back by `release`.
            match unsafe { duplication.AcquireNextFrame(wait, &mut about, &mut picture) } {
                Ok(()) => {
                    self.holding = true;
                    // Only the pointer moved, which is not in the picture.
                    // The screen comes with it all the same, as it is:
                    // taken while there is none yet.
                    if about.LastPresentTime == 0 && (self.seen_once || picture.is_none()) {
                        if Instant::now() >= until {
                            self.release();
                            return Ok(None);
                        }
                        continue;
                    }
                    let Some(picture) = picture else { continue };
                    self.seen_once = true;
                    return self.read(&picture.cast()?).map(Some);
                }
                Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    self.nudge();
                    return Ok(None);
                }
                Err(error)
                    if error.code() == DXGI_ERROR_ACCESS_LOST
                        || error.code() == DXGI_ERROR_INVALID_CALL =>
                {
                    // The screen changed its size, or Windows took it for
                    // itself: capturing starts again.
                    log::info!("the screen is captured anew: {}", error.message());
                    self.duplication = None;
                    self.kept_since = Some(Instant::now());
                    self.own = None;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Asks Windows once to draw the whole screen again, when it has handed
    /// no picture over a moment after capturing began: a screen that stays
    /// still gives none, and a stream that starts on it waits for ever.
    fn nudge(&mut self) {
        if self.seen_once || self.nudged || self.opened.elapsed() < NUDGE_AFTER {
            return;
        }
        self.nudged = true;
        log::info!(
            "no picture of the screen {} ms after capturing began: Windows is asked to draw it again",
            self.opened.elapsed().as_millis()
        );
        // SAFETY: a plain call; without a window it covers the desktop
        // and every window on it.
        let drawn = unsafe {
            RedrawWindow(
                None,
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
            )
        };
        if !drawn.as_bool() {
            log::debug!("Windows did not draw the screen again");
        }
    }

    /// Gives the picture that is held back to Windows.
    pub fn release(&mut self) {
        if !self.holding {
            return;
        }
        self.holding = false;
        if let Some(duplication) = &self.duplication {
            // SAFETY: a plain call, after a picture was taken.
            let _ = unsafe { duplication.ReleaseFrame() };
        }
    }

    /// Asks Windows for the screen again. An error once it has kept it for
    /// too long.
    fn ask_again(&mut self) -> windows::core::Result<()> {
        // Windows took it to show another desktop, which a host that runs
        // as the system follows.
        leto_system::input_desktop::follow();
        match duplicated(&self.device, &self.output, self.takes_hdr) {
            Ok((duplication, hdr)) => {
                self.duplication = Some(duplication);
                self.hdr = hdr;
                self.kept_since = None;
                Ok(())
            }
            Err(error) => {
                let since = *self.kept_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= KEPT_FOR { Err(error) } else { Ok(()) }
            }
        }
    }

    /// How a program of the card reads `picture`.
    fn read(&mut self, picture: &ID3D11Texture2D) -> windows::core::Result<Seen> {
        let none = windows::core::Error::empty;
        let mut like = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: plain calls into the device, with a picture it made.
        unsafe {
            picture.GetDesc(&mut like);
            let size = (like.Width, like.Height);
            let light = like.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
            if like.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0 {
                let mut read = None;
                if self.device.CreateShaderResourceView(picture, None, Some(&mut read)).is_ok()
                    && let Some(read) = read
                {
                    return Ok(Seen { read, size, light });
                }
            }
            // Not as it is: the card copies it into one that is.
            let same = (like.Width, like.Height, like.Format);
            if self.own.as_ref().is_none_or(|own| own.like != same) {
                let wanted = D3D11_TEXTURE2D_DESC {
                    MipLevels: 1,
                    ArraySize: 1,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                    ..like
                };
                let mut texture = None;
                self.device.CreateTexture2D(&wanted, None, Some(&mut texture))?;
                let texture = texture.ok_or_else(none)?;
                let mut read = None;
                self.device.CreateShaderResourceView(&texture, None, Some(&mut read))?;
                self.own = Some(Own { texture, read: read.ok_or_else(none)?, like: same });
            }
            let own = self.own.as_ref().ok_or_else(none)?;
            self.commands.CopyResource(&own.texture, picture);
            Ok(Seen { read: own.read.clone(), size, light })
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.release();
    }
}
