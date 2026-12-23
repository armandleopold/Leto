//! Another sound output for a shared PC than its default one, for as long as
//! a stream lasts, where the default one does not do.
//!
//! Games ask Windows how many speakers its sound output has, and play that
//! many channels: on a PC with stereo speakers, or a virtual machine, there
//! is no surround sound to capture. And the default output may be the
//! virtual cable that carries a device's microphone: a stream carries what
//! the default output plays, so the person would hear their own voice come
//! back, and the apps of the PC would be heard in the microphone.
//!
//! Steam's "Streaming Speakers" are an output that is heard nowhere and
//! takes up to eight channels. As Sunshine and Apollo do, Leto has the PC
//! play on them meanwhile, then puts back what was there.
//!
//! What was there is also written in a file as long as it lasts: a Leto that
//! ended before it could put it back does so the next time
//! ([`put_back`]).
//!
//! The interface that changes the default output is Windows' own and
//! documented nowhere. Ported from Sunshine (github.com/LizardByte/Sunshine),
//! `src/platform/windows/audio.cpp` and `PolicyConfig.h`.
//!
//! Elsewhere than on Windows no output is changed.

use leto_core::engine::SoundLayout;

/// What Windows calls the output of Steam that is heard nowhere.
#[cfg(any(windows, test))]
const STEAM: &str = "Steam Streaming Speakers";

/// The PC plays on another output for as long as this lives.
#[derive(Debug)]
pub(crate) struct Sink(());

/// Has the PC play on another output when its default one does not do for a
/// stream: it is the one named `cable`, or it has fewer speakers than
/// `layout`, with `None` when they do not matter. `None` when nothing
/// changed.
pub(crate) fn for_stream(layout: Option<SoundLayout>, cable: Option<&str>) -> Option<Sink> {
    let layout = layout.filter(|layout| *layout != SoundLayout::Stereo);
    if layout.is_none() && cable.is_none() {
        return None;
    }
    #[cfg(windows)]
    return windows::for_stream(layout, cable).then_some(Sink(()));
    #[cfg(not(windows))]
    None
}

impl Drop for Sink {
    fn drop(&mut self) {
        #[cfg(windows)]
        windows::leave();
    }
}

/// Puts back the sound output of a PC that a Leto which ended in the middle
/// of a stream had changed. For when a host starts.
pub fn put_back() {
    #[cfg(windows)]
    windows::put_back();
}

/// Which of the outputs `names` the PC plays on rather than on `cable`:
/// Steam's speakers, or else the first that carries no microphone.
#[cfg(any(windows, test))]
fn instead_of(cable: &str, names: &[String]) -> Option<usize> {
    let fits = |name: &String| name != cable && !crate::cable::is_known(name);
    names
        .iter()
        .position(|name| fits(name) && name.contains(STEAM))
        .or_else(|| names.iter().position(fits))
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::c_void,
        fs,
        path::PathBuf,
        ptr, slice,
        sync::{Mutex, PoisonError},
        thread,
    };

    use leto_core::engine::SoundLayout;
    use windows::{
        Win32::{
            Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
            Media::Audio::{
                DEVICE_STATE_ACTIVE, ERole, IAudioClient, IMMDevice, IMMDeviceEnumerator,
                MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
                eCommunications, eConsole, eMultimedia, eRender,
            },
            System::Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                STGM_READ, StructuredStorage::PropVariantToStringAlloc,
            },
        },
        core::{GUID, HRESULT, HSTRING, IUnknown, Interface as _, PCWSTR, PWSTR, Result},
    };

    use super::STEAM;

    /// Windows keeps a default output for each.
    const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

    /// What was changed, to put it back.
    struct Before {
        /// The output the PC plays on meanwhile, by its id.
        meanwhile: String,
        /// The default outputs that were changed.
        outputs: [Option<String>; 3],
        /// The format that output had, when it was given more speakers.
        format: Option<Vec<u8>>,
    }

    /// Streams that play on another output, and what was there before the
    /// first.
    static CHANGED: Mutex<(u32, Option<Before>)> = Mutex::new((0, None));

    /// Runs `work` on a thread of its own: Windows sets each thread up for
    /// its sound interfaces once, and cpal does it another way.
    fn apart<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
        thread::scope(|scope| {
            thread::Builder::new()
                .name("leto-sound-output".to_owned())
                .spawn_scoped(scope, work)
                .ok()?
                .join()
                .ok()
        })
    }

    pub fn for_stream(layout: Option<SoundLayout>, cable: Option<&str>) -> bool {
        let mut changed = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
        let made = match (&changed.1, layout) {
            // One stream follows another before that one has quite ended.
            (Some(before), Some(layout)) if before.format.is_some() => {
                apart(|| Outputs::new()?.set_speakers(&before.meanwhile, layout).map(|()| None))
            }
            (Some(_), _) => None,
            (None, _) => apart(|| Outputs::new()?.change(layout, cable)),
        };
        match made {
            Some(Ok(Some(before))) => changed.1 = Some(before),
            Some(Ok(None)) | None => {}
            Some(Err(error)) => log::warn!("the PC keeps its sound output as it is: {error}"),
        }
        if changed.1.is_some() {
            changed.0 += 1;
        }
        changed.1.is_some()
    }

    pub fn leave() {
        let mut changed = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
        changed.0 = changed.0.saturating_sub(1);
        if changed.0 == 0
            && let Some(before) = changed.1.take()
        {
            restore(&before);
        }
    }

    pub fn put_back() {
        let changed = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
        if changed.1.is_some() {
            return;
        }
        let Ok(text) = fs::read_to_string(note()) else { return };
        let mut lines = text.lines().map(str::to_owned);
        let Some(meanwhile) = lines.next() else { return };
        let mut output = || lines.next().filter(|line| !line.is_empty());
        restore(&Before { meanwhile, outputs: [output(), output(), output()], format: None });
    }

    fn restore(before: &Before) {
        match apart(|| Outputs::new()?.restore(before)) {
            Some(Ok(())) => log::info!("the PC plays on its own sound output again"),
            Some(Err(error)) => log::warn!("the PC's sound output was not put back: {error}"),
            None => return,
        }
        let _ = fs::remove_file(note());
    }

    /// Where what was there is written while it is changed.
    fn note() -> PathBuf {
        std::env::temp_dir().join("leto-sound-output-before.txt")
    }

    /// The sound outputs of the PC, and what changes them.
    struct Outputs {
        list: IMMDeviceEnumerator,
        policy: Policy,
    }

    impl Outputs {
        fn new() -> Result<Self> {
            // SAFETY: plain calls of COM, on a thread of its own.
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                Ok(Self {
                    list: CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?,
                    policy: Policy::new()?,
                })
            }
        }

        /// Makes another output the PC's when its own is `cable` or has
        /// fewer speakers than `layout`.
        fn change(
            &self,
            layout: Option<SoundLayout>,
            cable: Option<&str>,
        ) -> Result<Option<Before>> {
            let there = self.there()?;
            let names: Vec<String> =
                there.iter().map(|output| name(output).unwrap_or_default()).collect();
            let on_cable = |output: &IMMDevice| {
                cable.is_some_and(|cable| name(output).is_ok_and(|name| name == cable))
            };

            if let Some(layout) = layout
                && !self.default(eConsole).is_ok_and(|own| {
                    !on_cable(&own) && channels(&own).is_ok_and(|own| own >= layout.channels())
                })
            {
                let steam = names
                    .iter()
                    .position(|name| name.contains(STEAM) && cable != Some(name.as_str()));
                if let Some(steam) = steam {
                    return self.surround(id(&there[steam])?, layout).map(Some);
                }
                log::info!(
                    "the PC's sound output has no {} speakers, and Steam's \"{STEAM}\" are not \
                     there to play on instead: the sound is stereo on them",
                    layout.name()
                );
            }

            let Some(cable) = cable else { return Ok(None) };
            let outputs = ROLES.map(|role| {
                self.default(role).ok().filter(|own| on_cable(own)).and_then(|own| id(&own).ok())
            });
            if outputs.iter().all(Option::is_none) {
                return Ok(None);
            }
            let Some(other) = super::instead_of(cable, &names) else {
                log::warn!(
                    "the PC plays on \"{cable}\", which carries the device's microphone, and has \
                     no other sound output: the device hears its own microphone"
                );
                return Ok(None);
            };
            let before = Before { meanwhile: id(&there[other])?, outputs, format: None };
            self.play_on(&before)?;
            log::info!(
                "the PC played on \"{cable}\", which carries the device's microphone: it plays on \
                 \"{}\" during the stream",
                names[other]
            );
            Ok(Some(before))
        }

        /// Has the PC play on Steam's output, by its id, with the speakers
        /// of `layout`.
        fn surround(&self, steam: String, layout: SoundLayout) -> Result<Before> {
            let outputs = ROLES
                .map(|role| self.default(role).and_then(|own| id(&own)).ok())
                .map(|own| own.filter(|own| *own != steam));
            let before = Before { format: self.policy.format(&steam), meanwhile: steam, outputs };
            self.set_speakers(&before.meanwhile, layout)?;
            self.play_on(&before)?;
            log::info!("the PC plays on \"{STEAM}\" during the stream, in {}", layout.name());
            Ok(before)
        }

        /// Has the PC play on another output wherever `before` says one was
        /// changed. One it had stays, and one there was none of needs none.
        fn play_on(&self, before: &Before) -> Result<()> {
            let mut lines = vec![before.meanwhile.clone()];
            lines.extend(before.outputs.iter().map(|own| own.clone().unwrap_or_default()));
            if let Err(error) = fs::write(note(), lines.join("\n")) {
                log::debug!("the PC's sound output is not written down: {error}");
            }
            for (role, own) in ROLES.into_iter().zip(&before.outputs) {
                if own.is_some()
                    && let Err(error) = self.policy.set_default(&before.meanwhile, role)
                {
                    let _ = self.restore(before);
                    let _ = fs::remove_file(note());
                    return Err(error);
                }
            }
            Ok(())
        }

        fn restore(&self, before: &Before) -> Result<()> {
            let mut put = Ok(());
            for (role, own) in ROLES.into_iter().zip(&before.outputs) {
                // Unless someone chose another one meanwhile.
                let still = self.default(role).and_then(|now| id(&now));
                if let Some(own) = own
                    && still.is_ok_and(|now| now == before.meanwhile)
                {
                    put = put.and(self.policy.set_default(own, role));
                }
            }
            if let Some(format) = &before.format {
                put = put.and(self.policy.set_format(&before.meanwhile, format));
            }
            put
        }

        fn default(&self, role: ERole) -> Result<IMMDevice> {
            // SAFETY: a plain call of a live interface.
            unsafe { self.list.GetDefaultAudioEndpoint(eRender, role) }
        }

        /// The outputs that are there and on.
        fn there(&self) -> Result<Vec<IMMDevice>> {
            // SAFETY: plain calls of live interfaces.
            unsafe {
                let outputs = self.list.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
                (0..outputs.GetCount()?).map(|index| outputs.Item(index)).collect()
            }
        }

        /// Gives the output `id` the speakers of `layout`, in the first
        /// format it takes, from the finest.
        fn set_speakers(&self, id: &str, layout: SoundLayout) -> Result<()> {
            let mut taken = Ok(());
            for sample in SAMPLES {
                for speakers in speakers(layout) {
                    let format = format(layout.channels() as u16, *speakers, sample);
                    taken = self.policy.set_format(id, &format);
                    if taken.is_ok() {
                        return Ok(());
                    }
                }
            }
            taken
        }
    }

    /// The text Windows wrote, which is given back to it.
    fn text(written: PWSTR) -> String {
        // SAFETY: Windows wrote a text that ends and is this program's to
        // give back; it is read before it is.
        unsafe {
            let text = written.to_string().unwrap_or_default();
            CoTaskMemFree(Some(written.as_ptr().cast()));
            text
        }
    }

    fn id(output: &IMMDevice) -> Result<String> {
        // SAFETY: a plain call of a live interface.
        unsafe { output.GetId() }.map(text)
    }

    /// The name of an output, the same as in [`crate::speakers`].
    fn name(output: &IMMDevice) -> Result<String> {
        // SAFETY: plain calls of live interfaces.
        unsafe {
            let store = output.OpenPropertyStore(STGM_READ)?;
            PropVariantToStringAlloc(&store.GetValue(&PKEY_Device_FriendlyName)?)
        }
        .map(text)
    }

    /// How many channels Windows mixes what `output` plays into.
    fn channels(output: &IMMDevice) -> Result<usize> {
        // SAFETY: plain calls of live interfaces; the format is read before
        // it is given back.
        unsafe {
            let client: IAudioClient = output.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let channels = (*format).nChannels;
            CoTaskMemFree(Some(format.cast_const().cast()));
            Ok(usize::from(channels))
        }
    }

    /// How a sample is written: bits it takes, bits that count, and whether
    /// it is a floating-point number.
    type Sample = (u16, u16, bool);

    const SAMPLES: [Sample; 5] =
        [(32, 32, true), (32, 32, false), (32, 24, false), (24, 24, false), (16, 16, false)];

    /// The speakers of `layout`, one bit each. Six are written in two ways:
    /// the last two behind, or beside.
    fn speakers(layout: SoundLayout) -> &'static [u32] {
        match layout {
            SoundLayout::Stereo => &[0x3],
            SoundLayout::Surround51 => &[0x3F, 0x60F],
            SoundLayout::Surround71 => &[0x63F],
        }
    }

    const PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
    const FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
    const EXTENSIBLE: u16 = 0xFFFE;
    const RATE: u32 = crate::PLAYED_RATE;

    /// The bytes of the format of `channels` channels at 48 kHz.
    fn format(channels: u16, speakers: u32, (bits, counting, float): Sample) -> Vec<u8> {
        let frame = channels * bits / 8;
        let format = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: EXTENSIBLE,
                nChannels: channels,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * u32::from(frame),
                nBlockAlign: frame,
                wBitsPerSample: bits,
                cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: counting },
            dwChannelMask: speakers,
            SubFormat: if float { FLOAT } else { PCM },
        };
        let start = ptr::from_ref(&format).cast::<u8>();
        // SAFETY: a structure with no holes, read as the bytes it is.
        unsafe { slice::from_raw_parts(start, size_of_val(&format)) }.to_vec()
    }

    /// Windows' own interface to its sound settings, which its Sound panel
    /// uses (`IPolicyConfig`).
    struct Policy(*mut *const Methods);

    /// Its methods in their order. Those Leto does not call are only counted.
    #[repr(C)]
    struct Methods {
        unknown: [usize; 2],
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        mix_format: usize,
        device_format:
            unsafe extern "system" fn(*mut c_void, PCWSTR, i32, *mut *mut WAVEFORMATEX) -> HRESULT,
        reset_format: usize,
        set_device_format: unsafe extern "system" fn(
            *mut c_void,
            PCWSTR,
            *const WAVEFORMATEX,
            *const WAVEFORMATEX,
        ) -> HRESULT,
        periods_modes_and_properties: [usize; 6],
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
    }

    impl Policy {
        const CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        const INTERFACE: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

        fn new() -> Result<Self> {
            let mut found: *mut c_void = ptr::null_mut();
            // SAFETY: `found` is written with an interface of that id, which
            // this then owns.
            unsafe {
                let client: IUnknown = CoCreateInstance(&Self::CLIENT, None, CLSCTX_ALL)?;
                client.query(&Self::INTERFACE, &mut found).ok()?;
            }
            Ok(Self(found.cast()))
        }

        fn methods(&self) -> &Methods {
            // SAFETY: a live interface starts with the address of its
            // methods.
            unsafe { &**self.0 }
        }

        fn set_default(&self, id: &str, role: ERole) -> Result<()> {
            let id = HSTRING::from(id);
            // SAFETY: a live interface and a text that outlives the call.
            unsafe {
                (self.methods().set_default_endpoint)(self.0.cast(), PCWSTR(id.as_ptr()), role).ok()
            }
        }

        /// The format the output `id` is set to, as its bytes.
        fn format(&self, id: &str) -> Option<Vec<u8>> {
            let id = HSTRING::from(id);
            let mut format: *mut WAVEFORMATEX = ptr::null_mut();
            // SAFETY: a live interface; the format it writes is as long as
            // it says, and read before it is given back.
            unsafe {
                (self.methods().device_format)(self.0.cast(), PCWSTR(id.as_ptr()), 0, &mut format)
                    .ok()
                    .ok()?;
                if format.is_null() {
                    return None;
                }
                let length = size_of::<WAVEFORMATEX>() + usize::from((*format).cbSize);
                let bytes = slice::from_raw_parts(format.cast::<u8>(), length).to_vec();
                CoTaskMemFree(Some(format.cast_const().cast()));
                Some(bytes)
            }
        }

        /// Sets the output `id` to `format`, the bytes of one.
        fn set_format(&self, id: &str, format: &[u8]) -> Result<()> {
            let id = HSTRING::from(id);
            // Windows works out itself what it mixes in, as for Sunshine.
            let mix = WAVEFORMATEXTENSIBLE::default();
            // SAFETY: a live interface, and structures that outlive the
            // call. They are read byte by byte: `WAVEFORMATEX` is packed.
            unsafe {
                (self.methods().set_device_format)(
                    self.0.cast(),
                    PCWSTR(id.as_ptr()),
                    format.as_ptr().cast(),
                    ptr::from_ref(&mix).cast(),
                )
                .ok()
            }
        }
    }

    impl Drop for Policy {
        fn drop(&mut self) {
            // SAFETY: the interface this owns, given back once.
            unsafe { (self.methods().release)(self.0.cast()) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_format_is_written_as_windows_reads_it() {
            let bytes = format(6, 0x3F, (32, 24, false));
            assert_eq!(bytes.len(), 40);
            assert_eq!(bytes[..4], [0xFE, 0xFF, 6, 0]);
            assert_eq!(bytes[4..8], 48_000_u32.to_le_bytes());
            assert_eq!(bytes[8..12], (48_000_u32 * 24).to_le_bytes());
            assert_eq!(bytes[12..20], [24, 0, 32, 0, 22, 0, 24, 0]);
            assert_eq!(bytes[20..24], 0x3F_u32.to_le_bytes());
            assert_eq!(bytes[24..28], [1, 0, 0, 0]);
        }

        // The runners of the pipeline often have no sound output: this shows
        // that Windows still has the interface, and answers it for an output
        // there is not.
        #[test]
        fn windows_answers_for_an_output_that_is_not_there() {
            let set = apart(|| {
                let outputs = Outputs::new()?;
                let none = "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}";
                let policy = outputs.policy;
                assert!(policy.format(none).is_none());
                assert!(policy.set_format(none, &format(6, 0x3F, SAMPLES[0])).is_err());
                Ok::<_, windows::core::Error>(policy.set_default(none, eConsole).is_err())
            });
            assert!(set.expect("a thread").expect("Windows has the interface"));
        }

        #[test]
        fn a_pc_that_does_not_play_on_the_cable_keeps_its_output() {
            let changed = apart(|| Outputs::new()?.change(None, Some("no output has this name")));
            assert!(changed.expect("a thread").expect("an answer").is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pc_plays_anywhere_but_where_a_microphone_goes() {
        let names =
            |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let steam = "Haut-parleurs (Steam Streaming Microphone)";
        // Steam's speakers first: they are heard nowhere.
        assert_eq!(
            instead_of(
                steam,
                &names(&[
                    steam,
                    "Speakers (Realtek Audio)",
                    "Haut-parleurs (Steam Streaming Speakers)"
                ])
            ),
            Some(2)
        );
        // Another cable is no better.
        assert_eq!(
            instead_of(
                steam,
                &names(&[
                    "CABLE Input (VB-Audio Virtual Cable)",
                    steam,
                    "Speakers (Realtek Audio)"
                ])
            ),
            Some(2)
        );
        // An output the person chose for the microphone, which Leto does not
        // know as a cable.
        assert_eq!(
            instead_of("Voicemeeter Input", &names(&["Voicemeeter Input", "Speakers"])),
            Some(1)
        );
        assert_eq!(instead_of(steam, &names(&[steam])), None);
    }
}
