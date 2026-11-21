//! The system output mute and the microphone mute: `kAudioDevicePropertyMute` on the default
//! output device (output scope) and on the default input device (input scope), main element.
//! The output one is the switch the keyboard mute key and Control Center use. A device without
//! a settable mute there counts as "no mute control"; nothing is emulated. Reading and setting
//! this property starts no audio input, so it needs no microphone permission.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use anyhow::{Result, bail};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectHasProperty,
    AudioObjectID, AudioObjectIsPropertySettable, AudioObjectPropertyAddress,
    AudioObjectPropertyScope, AudioObjectRemovePropertyListener, AudioObjectSetPropertyData,
    kAudioDevicePropertyMute, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput,
};

use super::audio::{default_input, default_output, on_property_change};

/// Which side of the audio a mute is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Output,
    Input,
}

impl Side {
    pub(crate) fn scope(self) -> AudioObjectPropertyScope {
        match self {
            Side::Output => kAudioObjectPropertyScopeOutput,
            Side::Input => kAudioObjectPropertyScopeInput,
        }
    }

    pub(crate) fn device(self) -> Option<AudioObjectID> {
        match self {
            Side::Output => default_output().map(|(device, _)| device),
            Side::Input => default_input(),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Side::Output => "output",
            Side::Input => "input",
        }
    }
}

fn mute_address(side: Side) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyMute,
        mScope: side.scope(),
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// True when `device` has a mute switch we may set.
fn has_mute(device: AudioObjectID, side: Side) -> bool {
    let address = mute_address(side);
    // SAFETY: a valid address; the call only reads.
    if !unsafe { AudioObjectHasProperty(device, NonNull::from(&address)) } {
        return false;
    }
    let mut settable: u8 = 0;
    // SAFETY: a valid address and a writable byte for the answer.
    let status = unsafe {
        AudioObjectIsPropertySettable(
            device,
            NonNull::from(&address),
            NonNull::from(&mut settable),
        )
    };
    status == 0 && settable != 0
}

/// The mute state of `device`, or `None` when it has no settable mute.
pub(crate) fn device_mute(device: AudioObjectID, side: Side) -> Option<bool> {
    if !has_mute(device, side) {
        return None;
    }
    let address = mute_address(side);
    let mut value: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0).then_some(value != 0)
}

/// The mute state of the current default device of `side` (`None`: no device or no mute
/// control).
pub(crate) fn current_mute(side: Side) -> Option<bool> {
    side.device().and_then(|device| device_mute(device, side))
}

/// Mutes or unmutes the current default device of `side`.
pub(crate) fn set_mute(side: Side, muted: bool) -> Result<()> {
    let Some(device) = side.device() else {
        bail!("there is no audio {} device", side.name());
    };
    if !has_mute(device, side) {
        bail!("this {} device has no mute control", side.name());
    }
    let address = mute_address(side);
    let value: u32 = muted.into();
    // SAFETY: `value` is a readable buffer of the size given; the address is valid.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&address),
            0,
            null(),
            size_of::<u32>() as u32,
            NonNull::from(&value).cast(),
        )
    };
    if status != 0 {
        bail!(
            "Core Audio could not change the {} mute (error {status})",
            side.name()
        );
    }
    Ok(())
}

/// Starts telling the watcher (through `client`) about mute changes of `device`.
pub(crate) fn listen(device: AudioObjectID, side: Side, client: *mut c_void) {
    let address = mute_address(side);
    // SAFETY: the address is valid for the call; `client` outlives the listener (see `watch_loop`).
    unsafe {
        AudioObjectAddPropertyListener(
            device,
            NonNull::from(&address),
            Some(on_property_change),
            client,
        )
    };
}

pub(crate) fn stop_listening(device: AudioObjectID, side: Side, client: *mut c_void) {
    let address = mute_address(side);
    // SAFETY: same arguments as when the listener was added; a gone device just returns an error.
    unsafe {
        AudioObjectRemovePropertyListener(
            device,
            NonNull::from(&address),
            Some(on_property_change),
            client,
        )
    };
}
