//! One screen, watched by several streams at once.
//!
//! Windows hands a screen over to a program once: a second stream of the
//! same screen cannot capture it for itself. The streams of one screen
//! share what captures it, and each prepares and encodes the pictures on
//! its own, in its own size, codec and rate.
//!
//! A stream that is alone captures on its own device, and draws straight
//! from what Windows hands over. From the moment a second one joins, the
//! screen is captured on a device of its own, since waiting for a picture
//! may hold a device up, and the streams with it. Each picture is then
//! copied into a texture that every stream opens on its own device.
//!
//! No thread captures for the others: the first stream that waits for a
//! picture does, and wakes those that wait with it. A stream that is busy,
//! or that asks for fewer pictures, holds nobody up.

use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HANDLE, S_OK},
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
                D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC},
                IDXGIKeyedMutex, IDXGIOutput1, IDXGIResource,
            },
        },
    },
    core::{Error, Interface, Result},
};

use super::capture::{self, Capture, Seen};

/// How long a stream that joins waits for the one that captures, which
/// gives the screen back after each picture.
const GIVEN_BACK_WITHIN: Duration = Duration::from_secs(3);

/// How long a stream waits for the card to be done with a picture another
/// one uses. It takes far less than that, unless the card is gone.
const FREE_WITHIN: Duration = Duration::from_secs(1);

/// The screens being captured.
static CAPTURED: Mutex<Vec<Weak<Common>>> = Mutex::new(Vec::new());

/// What the streams of one screen share.
struct Common {
    /// What Windows calls the screen.
    name: String,
    state: Mutex<State>,
    /// A picture came, or what captures was given back.
    news: Condvar,
}

struct State {
    /// What captures the screen. `None` while a stream has it.
    capture: Option<Capture>,
    /// Capturing failed for good: every stream starts over.
    broken: Option<Error>,
    /// Several streams watch, or did: pictures go through `sheet`.
    together: bool,
    /// A stream joins the one that was alone, which leaves it the screen.
    joining: bool,
    /// The last picture, and how many there were.
    sheet: Option<Arc<Sheet>>,
    number: u64,
    /// The screen is handed over in HDR.
    hdr: bool,
    /// Who watches, and whether they take HDR.
    viewers: Vec<(u64, bool)>,
}

// SAFETY: what captures is used by one thread at a time, the one that took
// it out of the state. Its device, and the one of a sheet, were told to
// protect themselves from several threads, and what Windows hands the
// screen through may be called by any thread.
unsafe impl Send for State {}

/// A picture of the screen that several devices of the card read.
struct Sheet {
    texture: ID3D11Texture2D,
    commands: ID3D11DeviceContext,
    mutex: IDXGIKeyedMutex,
    /// What the other devices open it by. It lives as the texture does and
    /// is not closed.
    handle: HANDLE,
    like: (u32, u32, DXGI_FORMAT),
    light: bool,
    /// One thread at a time writes or reads it.
    turn: Mutex<()>,
}

// SAFETY: as for the state. The texture is written and read by whoever has
// the `turn`.
unsafe impl Send for Sheet {}
// SAFETY: as above.
unsafe impl Sync for Sheet {}

/// A sheet, opened on the device of one stream.
struct Opened {
    of: Arc<Sheet>,
    mutex: IDXGIKeyedMutex,
    read: ID3D11ShaderResourceView,
}

/// One stream that watches the screen.
pub struct Viewer {
    /// `None` only once dropped.
    common: Option<Arc<Common>>,
    id: u64,
    device: ID3D11Device,
    /// The number of the last picture it had.
    number: u64,
    hdr: bool,
    /// What captures the screen, and its picture, while this stream is
    /// alone and draws from it.
    held: Option<(Capture, Seen)>,
    /// The picture to draw from otherwise.
    sheet: Option<Arc<Sheet>>,
    opened: Option<Opened>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Common {
    /// Gives what captures the screen back, for the next stream that waits.
    fn give_back(&self, capture: Capture) {
        let mut state = lock(&self.state);
        state.hdr = capture.hdr();
        state.capture = Some(capture);
        drop(state);
        self.news.notify_all();
    }

    /// Capturing failed: the others are told.
    fn give_up(&self, error: &Error) {
        lock(&self.state).broken = Some(error.clone());
        self.news.notify_all();
    }

    /// Goes from one stream to several: the screen is captured on a device
    /// of its own from now on.
    fn share(&self) -> Result<()> {
        let mut state = lock(&self.state);
        if state.together {
            return Ok(());
        }
        state.joining = true;
        let (mut state, _) = self
            .news
            .wait_timeout_while(state, GIVEN_BACK_WITHIN, |state| {
                state.capture.is_none() && state.broken.is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
        let shared = self.on_its_own_device(&mut state);
        state.joining = false;
        drop(state);
        self.news.notify_all();
        shared
    }

    fn on_its_own_device(&self, state: &mut State) -> Result<()> {
        if let Some(error) = &state.broken {
            return Err(error.clone());
        }
        if state.capture.is_none() {
            return Err(Error::new(E_FAIL, "the other stream of this screen does not answer"));
        }
        let (device, output) = capture::screen(Some(&self.name))?;
        if capture::name_of(&output)? != self.name {
            return Err(Error::new(E_FAIL, "the screen that is streamed went away"));
        }
        // Before the next: Windows hands the screen over once.
        state.capture = None;
        match Capture::patient(&device, &output, state.takes_hdr()) {
            Ok(capture) => state.capture = Some(capture),
            Err(error) => {
                state.broken = Some(error.clone());
                return Err(error);
            }
        }
        state.together = true;
        log::info!("several streams share what captures {}", self.name);
        Ok(())
    }
}

impl State {
    /// HDR is captured when all who watch take it: the others would get
    /// colours they do not show.
    fn takes_hdr(&self) -> bool {
        self.viewers.iter().all(|&(_, takes_hdr)| takes_hdr)
    }
}

impl Viewer {
    /// Watches `output` with `device`, which is on the card that shows it:
    /// in HDR while the screen shows it, for one that `takes_hdr`, unless
    /// another that watches does not.
    pub fn new(device: &ID3D11Device, output: &IDXGIOutput1, takes_hdr: bool) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = capture::name_of(output)?;
        // Held to the end: two that come at once are not both the first.
        let mut captured = lock(&CAPTURED);
        captured.retain(|common| common.strong_count() > 0);
        let known = captured
            .iter()
            .filter_map(Weak::upgrade)
            .find(|common| common.name == name && lock(&common.state).broken.is_none());
        let common = if let Some(common) = known {
            common.share()?;
            lock(&common.state).viewers.push((id, takes_hdr));
            common
        } else {
            let capture = Capture::new(device, output, takes_hdr)?;
            let common = Arc::new(Common {
                name,
                state: Mutex::new(State {
                    hdr: capture.hdr(),
                    capture: Some(capture),
                    broken: None,
                    together: false,
                    joining: false,
                    sheet: None,
                    number: 0,
                    viewers: vec![(id, takes_hdr)],
                }),
                news: Condvar::new(),
            });
            captured.push(Arc::downgrade(&common));
            common
        };
        let hdr = lock(&common.state).hdr;
        Ok(Self {
            common: Some(common),
            id,
            device: device.clone(),
            number: 0,
            hdr,
            held: None,
            sheet: None,
            opened: None,
        })
    }

    /// Whether the screen was handed over in HDR when last waited for.
    pub const fn hdr(&self) -> bool {
        self.hdr
    }

    /// Waits up to `patience` for a picture of the screen this stream has
    /// not had, for [`Self::draw`]. `false` when it stayed the same, or
    /// while Windows keeps it.
    pub fn wait(&mut self, patience: Duration) -> Result<bool> {
        self.release();
        let common = Arc::clone(self.common.as_ref().ok_or_else(Error::empty)?);
        let until = Instant::now() + patience;
        let mut asked = false;
        let mut state = lock(&common.state);
        loop {
            if let Some(error) = &state.broken {
                return Err(error.clone());
            }
            self.hdr = state.hdr;
            if state.number > self.number
                && let Some(sheet) = &state.sheet
            {
                self.number = state.number;
                self.sheet = Some(Arc::clone(sheet));
                return Ok(true);
            }
            let left = until.saturating_duration_since(Instant::now());
            // Asked once, however short the patience.
            if asked && left.is_zero() {
                return Ok(false);
            }
            let free = if state.joining { None } else { state.capture.take() };
            let Some(mut capture) = free else {
                if left.is_zero() {
                    return Ok(false);
                }
                // Another stream waits for the screen, or draws from it.
                state =
                    common.news.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
                continue;
            };
            let (together, takes_hdr) = (state.together, state.takes_hdr());
            let sheet = state.sheet.clone();
            drop(state);
            asked = true;
            capture.take_hdr(takes_hdr);
            let seen = match capture.next(left) {
                Ok(seen) => seen,
                Err(error) => {
                    // Gone before the others hear of it, and start over.
                    drop(capture);
                    common.give_up(&error);
                    return Err(error);
                }
            };
            let Some(seen) = seen else {
                common.give_back(capture);
                state = lock(&common.state);
                continue;
            };
            if !together {
                self.hdr = capture.hdr();
                self.held = Some((capture, seen));
                return Ok(true);
            }
            let copied = Sheet::of(sheet, capture.device(), &seen);
            drop(seen);
            capture.release();
            match copied {
                Ok(sheet) => {
                    let mut now = lock(&common.state);
                    now.sheet = Some(sheet);
                    now.number += 1;
                    drop(now);
                    common.give_back(capture);
                }
                Err(error) => {
                    drop(capture);
                    common.give_up(&error);
                    return Err(error);
                }
            }
            state = lock(&common.state);
        }
    }

    /// Lets `draw` read the picture that was waited for, which is given
    /// back after it.
    pub fn draw<T>(&mut self, draw: impl FnOnce(&Seen) -> Result<T>) -> Result<T> {
        if let Some((_, seen)) = &self.held {
            let drawn = draw(seen);
            self.release();
            return drawn;
        }
        let sheet = self.sheet.take().ok_or_else(Error::empty)?;
        if self.opened.as_ref().is_none_or(|opened| !Arc::ptr_eq(&opened.of, &sheet)) {
            self.opened = None;
            self.opened = Some(sheet.open(&self.device)?);
        }
        let opened = self.opened.as_ref().ok_or_else(Error::empty)?;
        let seen = Seen {
            read: opened.read.clone(),
            size: (sheet.like.0, sheet.like.1),
            light: sheet.light,
        };
        sheet.with(&opened.mutex, || draw(&seen))
    }

    /// Gives the picture back to Windows, and what captures the screen to
    /// whoever waits for it.
    fn release(&mut self) {
        if let Some((mut capture, seen)) = self.held.take() {
            drop(seen);
            capture.release();
            if let Some(common) = &self.common {
                common.give_back(capture);
            }
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // First: one that joins waits for it, with the list held.
        self.release();
        let Some(common) = self.common.take() else { return };
        lock(&common.state).viewers.retain(|&(id, _)| id != self.id);
        // The last one gives the screen back to Windows. Whoever wants it
        // next waits until that is done.
        let _captured = lock(&CAPTURED);
        drop(common);
    }
}

impl Sheet {
    /// Copies `seen` into `before`, or into a new one when it is not like
    /// it. `device` captures the screen.
    fn of(before: Option<Arc<Self>>, device: &ID3D11Device, seen: &Seen) -> Result<Arc<Self>> {
        let mut like = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: plain questions about a picture that is held.
        let picture: ID3D11Texture2D = unsafe { seen.read.GetResource()? }.cast()?;
        // SAFETY: as above, with room for the answer.
        unsafe { picture.GetDesc(&mut like) };
        let like = (like.Width, like.Height, like.Format);
        let sheet = match before {
            Some(before) if before.like == like => before,
            _ => Arc::new(Self::new(device, like, seen.light)?),
        };
        sheet.with(&sheet.mutex, || {
            // SAFETY: two textures of one device, alike.
            unsafe { sheet.commands.CopyResource(&sheet.texture, &picture) };
            Ok(())
        })?;
        Ok(sheet)
    }

    fn new(device: &ID3D11Device, like: (u32, u32, DXGI_FORMAT), light: bool) -> Result<Self> {
        let wanted = D3D11_TEXTURE2D_DESC {
            Width: like.0,
            Height: like.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: like.2,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            // What Windows asks of a texture that devices share.
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
        };
        // SAFETY: a texture described in full, with room for it, and plain
        // questions about it.
        unsafe {
            let mut texture = None;
            device.CreateTexture2D(&wanted, None, Some(&mut texture))?;
            let texture = texture.ok_or_else(Error::empty)?;
            Ok(Self {
                commands: device.GetImmediateContext()?,
                mutex: texture.cast()?,
                handle: texture.cast::<IDXGIResource>()?.GetSharedHandle()?,
                texture,
                like,
                light,
                turn: Mutex::new(()),
            })
        }
    }

    /// Opens it on another device of the same card.
    fn open(self: &Arc<Self>, device: &ID3D11Device) -> Result<Opened> {
        // SAFETY: the handle is that of a texture which lives as long as
        // `self`, with room for what is opened.
        unsafe {
            let mut texture: Option<ID3D11Texture2D> = None;
            device.OpenSharedResource(self.handle, &mut texture)?;
            let texture = texture.ok_or_else(Error::empty)?;
            let mut read = None;
            device.CreateShaderResourceView(&texture, None, Some(&mut read))?;
            Ok(Opened {
                of: Arc::clone(self),
                mutex: texture.cast()?,
                read: read.ok_or_else(Error::empty)?,
            })
        }
    }

    /// Does `work` while nobody else uses the picture. `mutex` is that of
    /// the device which does it: the card puts the work of one device
    /// after that of the one before by it.
    fn with<T>(&self, mutex: &IDXGIKeyedMutex, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let _turn = lock(&self.turn);
        let patience = u32::try_from(FREE_WITHIN.as_millis()).unwrap_or(u32::MAX);
        // Not by the method, which takes "it is not free yet" for a yes:
        // Windows does not say that as an error.
        // SAFETY: a plain call, as the method makes it.
        let free = unsafe { (mutex.vtable().AcquireSync)(mutex.as_raw(), 0, patience) };
        if free != S_OK {
            free.ok()?;
            return Err(Error::new(E_FAIL, "the card keeps the picture"));
        }
        let done = work();
        // SAFETY: a plain call, after the picture was taken.
        let released = unsafe { mutex.ReleaseSync(0) };
        let done = done?;
        released?;
        Ok(done)
    }
}
