//! The system output mute: `kAudioDevicePropertyMute` on the default output device (output
//! scope, main element), the same switch the keyboard mute key and Control Center use. A device
//! without a settable mute there counts as "no mute control"; nothing is emulated.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use anyhow::{Result, bail};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectHasProperty,
    AudioObjectID, AudioObjectIsPropertySettable, AudioObjectPropertyAddress,
    AudioObjectRemovePropertyListener, AudioObjectSetPropertyData, kAudioDevicePropertyMute,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeOutput,
};

use super::audio::{default_output, on_property_change};

fn mute_address() -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyMute,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// True when `device` has a mute switch we may set.
fn has_mute(device: AudioObjectID) -> bool {
    let address = mute_address();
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
pub(crate) fn device_mute(device: AudioObjectID) -> Option<bool> {
    if !has_mute(device) {
        return None;
    }
    let address = mute_address();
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

/// The mute state of the current default output device (`None`: no device or no mute control).
pub(crate) fn output_mute() -> Option<bool> {
    default_output().and_then(|(device, _)| device_mute(device))
}

/// Mutes or unmutes the current default output device.
pub(crate) fn set_output_mute(muted: bool) -> Result<()> {
    let Some((device, _)) = default_output() else {
        bail!("there is no audio output device");
    };
    if !has_mute(device) {
        bail!("this output device has no mute control");
    }
    let address = mute_address();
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
        bail!("Core Audio could not change the output mute (error {status})");
    }
    Ok(())
}

/// Starts telling the watcher (through `client`) about mute changes of `device`.
pub(crate) fn listen(device: AudioObjectID, client: *mut c_void) {
    let address = mute_address();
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

pub(crate) fn stop_listening(device: AudioObjectID, client: *mut c_void) {
    let address = mute_address();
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
