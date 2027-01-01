//! The system's microphones and speakers, by the names it gives them.
//!
//! A name is what the system shows for a device, such as "Speakers (Realtek
//! Audio)", and what a person picks one by. Leto keeps the name: a device
//! that is gone the next time is replaced by the system's default.

use cpal::{
    DeviceId,
    traits::{DeviceTrait, HostTrait},
};
use leto_core::engine::SoundLayout;

use crate::Error;

/// The names of the microphones the system has.
pub fn microphones() -> Vec<String> {
    names(cpal::default_host().input_devices().ok())
}

/// The names of the sound outputs the system has.
pub fn speakers() -> Vec<String> {
    names(cpal::default_host().output_devices().ok())
}

/// The speakers of the sound output named `name`, or of the default one, as
/// the system is set up: what a stream that asks for as many as there are
/// asks for. Stereo where the system does not say, or says how many
/// channels an output takes rather than how many speakers it has.
pub fn output_layout(name: Option<&str>) -> SoundLayout {
    if !cfg!(any(windows, target_os = "macos")) {
        return SoundLayout::Stereo;
    }
    let name = name.map(str::to_owned);
    // On a thread of its own: Windows sets each thread up for its sound
    // interfaces once, and the caller's may be a window's.
    let asked = std::thread::Builder::new().name("leto-speakers".to_owned()).spawn(move || {
        let device = output(name.as_deref()).ok()?;
        device.default_output_config().ok().map(|config| usize::from(config.channels()))
    });
    let channels = asked.ok().and_then(|asked| asked.join().ok()).flatten().unwrap_or(2);
    SoundLayout::for_output(channels)
}

/// In the system's order, each name once: a device is picked by its name,
/// so of two that share one, the first is used.
fn names(devices: Option<impl Iterator<Item = cpal::Device>>) -> Vec<String> {
    let mut names = Vec::new();
    for name in devices.into_iter().flatten().filter_map(|device| name(&device)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

pub(crate) fn name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|description| description.name().to_owned())
}

/// The microphone named `wanted`, or the system's default one when it has
/// none by that name or none is wanted.
pub(crate) fn input(wanted: Option<&str>) -> Result<cpal::Device, Error> {
    let host = cpal::default_host();
    if let Some(wanted) = wanted {
        let found = host
            .input_devices()
            .ok()
            .into_iter()
            .flatten()
            .find(|device| name(device).as_deref() == Some(wanted));
        match found {
            Some(device) => return Ok(device),
            None => log::info!("the microphone \"{wanted}\" is not there: the default one is used"),
        }
    }
    host.default_input_device()
        .ok_or_else(|| Error::Microphone("this device has no microphone".to_owned()))
}

/// The sound output named `wanted`, or the system's default one when it has
/// none by that name or none is wanted.
///
/// On Windows cpal lets the system move what plays on "the default output"
/// by itself: [`output_to_play_on`] says which one that is.
pub(crate) fn output(wanted: Option<&str>) -> Result<cpal::Device, Error> {
    let host = cpal::default_host();
    if let Some(wanted) = wanted {
        let found = host
            .output_devices()
            .ok()
            .into_iter()
            .flatten()
            .find(|device| name(device).as_deref() == Some(wanted));
        match found {
            Some(device) => return Ok(device),
            None => {
                log::info!("the sound output \"{wanted}\" is not there: the default one is used")
            }
        }
    }
    host.default_output_device()
        .ok_or_else(|| Error::Speaker("this device has no sound output".to_owned()))
}

/// The same output as [`output`], to play on. On Windows it is the very
/// device and not "whichever is the default one", with its id: Leto then
/// moves to another by itself ([`better_output`]), instead of counting on
/// Windows to. What cpal opens as the default one is set up on a thread of
/// Windows', which can refuse for as long as the app runs.
///
/// The one named `wanted` comes without an id: sound that plays there stays.
pub(crate) fn output_to_play_on(
    wanted: Option<&str>,
) -> Result<(cpal::Device, Option<DeviceId>), Error> {
    let device = output(wanted)?;
    if !cfg!(windows) || (wanted.is_some() && name(&device).as_deref() == wanted) {
        return Ok((device, None));
    }
    let Ok(id) = device.id() else { return Ok((device, None)) };
    let device = cpal::default_host().device_by_id(&id).unwrap_or(device);
    Ok((device, Some(id)))
}

/// Whether sound that plays on the output `on` belongs on another by now:
/// the one named `wanted` when it is there, or else the system's default
/// one.
pub(crate) fn better_output(wanted: Option<&str>, on: &DeviceId) -> bool {
    let host = cpal::default_host();
    let named = wanted.and_then(|wanted| {
        let mut outputs = host.output_devices().ok()?;
        outputs.find(|device| name(device).as_deref() == Some(wanted))?.id().ok()
    });
    let default = || host.default_output_device()?.id().ok();
    belongs_elsewhere(on, named.or_else(default).as_ref())
}

/// With no output to go to, sound stays where it is.
fn belongs_elsewhere(on: &DeviceId, best: Option<&DeviceId>) -> bool {
    best.is_some_and(|best| best != on)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_moves_to_another_output_and_stays_when_there_is_none() {
        let id = |name: &str| DeviceId::new(cpal::default_host().id(), name);
        let (speakers, headphones) = (id("speakers"), id("headphones"));
        assert!(belongs_elsewhere(&speakers, Some(&headphones)));
        assert!(!belongs_elsewhere(&speakers, Some(&speakers)));
        assert!(!belongs_elsewhere(&speakers, None));
    }
}
