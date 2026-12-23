//! The sound output a shared PC plays on, moved off the virtual cable that
//! carries a device's microphone.
//!
//! A cable is a sound output like another for Windows, which may well have
//! made it the default one: on a virtual machine it can be the first there
//! was. A stream carries what the default output plays, so the person would
//! hear their own voice come back, and the apps of the PC would be heard in
//! the microphone. As Apollo does, Leto has the PC play on another output
//! while a device streams, then puts back what was there. Best is Steam's
//! "Streaming Speakers", which are heard nowhere.
//!
//! What was there is also written in a file as long as it lasts: a Leto that
//! ended before it could put it back does so the next time ([`put_back`]).
//!
//! The interface that changes the default output is Windows' own and
//! documented nowhere. Ported from Sunshine (github.com/LizardByte/Sunshine),
//! `src/platform/windows/PolicyConfig.h`.
//!
//! Elsewhere than on Windows no output is changed.

/// The PC plays on another output for as long as this lives.
#[derive(Debug)]
pub(crate) struct Sink(());

/// Has the PC play on another output than the one named `cable`, if that is
/// where it plays and it has another. `None` when nothing changed.
pub(crate) fn away_from(cable: &str) -> Option<Sink> {
    #[cfg(windows)]
    return windows::away_from(cable).then_some(Sink(()));
    #[cfg(not(windows))]
    {
        let _ = cable;
        None
    }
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
        .position(|name| fits(name) && name.contains("Steam Streaming Speakers"))
        .or_else(|| names.iter().position(fits))
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::c_void,
        fs,
        path::PathBuf,
        ptr,
        sync::{Mutex, PoisonError},
        thread,
    };

    use windows::{
        Win32::{
            Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
            Media::Audio::{
                DEVICE_STATE_ACTIVE, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
                eCommunications, eConsole, eMultimedia, eRender,
            },
            System::Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                STGM_READ, StructuredStorage::PropVariantToStringAlloc,
            },
        },
        core::{GUID, HRESULT, HSTRING, IUnknown, Interface as _, PCWSTR, PWSTR, Result},
    };

    /// Windows keeps a default output for each.
    const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

    /// What was changed, to put it back.
    struct Before {
        /// The output the PC plays on meanwhile, by its id.
        meanwhile: String,
        /// The default outputs that were changed.
        outputs: [Option<String>; 3],
    }

    /// Streams that play away from the cable, and what was there before the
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

    pub fn away_from(cable: &str) -> bool {
        let mut changed = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
        // One stream follows another before that one has quite ended.
        if changed.1.is_none() {
            match apart(|| Outputs::new()?.change(cable)) {
                Some(Ok(before)) => changed.1 = before,
                Some(Err(error)) => {
                    log::warn!("the PC keeps playing on the microphone's \"{cable}\": {error}");
                }
                None => {}
            }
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
        restore(&Before { meanwhile, outputs: [output(), output(), output()] });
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

        /// Makes another output the PC's wherever that is `cable`.
        fn change(&self, cable: &str) -> Result<Option<Before>> {
            let outputs = ROLES.map(|role| {
                let own = self.default(role).ok()?;
                (name(&own).ok()? == cable).then(|| id(&own).ok()).flatten()
            });
            if outputs.iter().all(Option::is_none) {
                return Ok(None);
            }
            let there = self.there()?;
            let names: Vec<String> =
                there.iter().map(|output| name(output).unwrap_or_default()).collect();
            let Some(other) = super::instead_of(cable, &names) else {
                log::warn!(
                    "the PC plays on \"{cable}\", which carries the device's microphone, and has \
                     no other sound output: the device hears its own microphone"
                );
                return Ok(None);
            };
            let before = Before { meanwhile: id(&there[other])?, outputs };

            let mut lines = vec![before.meanwhile.clone()];
            lines.extend(before.outputs.iter().map(|own| own.clone().unwrap_or_default()));
            if let Err(error) = fs::write(note(), lines.join("\n")) {
                log::debug!("the PC's sound output is not written down: {error}");
            }
            for (role, own) in ROLES.into_iter().zip(&before.outputs) {
                if own.is_some()
                    && let Err(error) = self.policy.set_default(&before.meanwhile, role)
                {
                    let _ = self.restore(&before);
                    let _ = fs::remove_file(note());
                    return Err(error);
                }
            }
            log::info!(
                "the PC played on \"{cable}\", which carries the device's microphone: it plays on \
                 \"{}\" during the stream",
                names[other]
            );
            Ok(Some(before))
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

    /// Windows' own interface to its sound settings, which its Sound panel
    /// uses (`IPolicyConfig`).
    struct Policy(*mut *const Methods);

    /// Its methods in their order. Those Leto does not call are only counted.
    #[repr(C)]
    struct Methods {
        unknown: [usize; 2],
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        formats_modes_and_properties: [usize; 10],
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

        // The runners of the pipeline often have no sound output: this shows
        // that Windows still has the interface, and answers it for an output
        // there is not.
        #[test]
        fn windows_answers_for_an_output_that_is_not_there() {
            let set = apart(|| {
                let outputs = Outputs::new()?;
                let none = "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}";
                Ok::<_, windows::core::Error>(outputs.policy.set_default(none, eConsole).is_err())
            });
            assert!(set.expect("a thread").expect("Windows has the interface"));
        }

        #[test]
        fn a_pc_that_does_not_play_on_the_cable_keeps_its_output() {
            let changed = apart(|| Outputs::new()?.change("no output has this name"));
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
