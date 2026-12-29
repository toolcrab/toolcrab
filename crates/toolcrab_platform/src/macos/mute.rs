//! The system output mute and the microphone mute: `kAudioDevicePropertyMute` on the default
//! output device (output scope) and on the default input device (input scope), main element.
//! The output one is the switch the keyboard mute key and Control Center use. A device without
//! a settable mute there counts as "no mute control"; nothing is emulated. Reading and setting
//! this property starts no audio input, so it needs no microphone permission.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use anyhow::{Result, bail};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectID, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectPropertyScope, AudioObjectRemovePropertyListener,
    AudioObjectSetPropertyData, kAudioDevicePropertyMute, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput,
};

use super::audio::{control_in, default_device, on_property_change, property, settable};
use crate::audio::{AudioSide, ControlState, DeviceControl, TapError, control_of, device_there};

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

    /// The default device of this side; `None` when the system has none.
    pub(crate) fn device(self) -> Result<Option<AudioObjectID>, TapError> {
        default_device(self.audio())
    }

    /// [`Self::device`] for a change that needs one.
    pub(crate) fn device_there(self) -> Result<AudioObjectID> {
        device_there(self.audio(), self.device())
    }

    pub(crate) fn audio(self) -> AudioSide {
        match self {
            Side::Output => AudioSide::Output,
            Side::Input => AudioSide::Input,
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

/// The address of the mute switch of `device`; `None` when it has none that can be set.
fn mute_control(
    device: AudioObjectID,
    side: Side,
) -> Result<Option<AudioObjectPropertyAddress>, TapError> {
    let address = mute_address(side);
    // SAFETY: a valid address and a writable byte for the answer.
    let settable = settable(|answer| unsafe {
        AudioObjectIsPropertySettable(device, NonNull::from(&address), NonNull::from(answer))
    });
    control_in(
        DeviceControl::Mute,
        settable.map(|settable| settable.then_some(address)),
    )
}

/// The mute state of `device`; `None` when it has no settable mute.
pub(crate) fn device_mute(device: AudioObjectID, side: Side) -> Result<Option<bool>, TapError> {
    let Some(address) = mute_control(device, side)? else {
        return Ok(None);
    };
    let muted = property::<u32>(device, address.mSelector, address.mScope);
    control_in(DeviceControl::Mute, muted.map(|muted| Some(muted != 0)))
}

/// The mute state of the current default device of `side`.
pub(crate) fn current_mute(side: Side) -> ControlState<bool> {
    control_of(&side.device(), |&device| device_mute(device, side))
}

/// Mutes or unmutes the current default device of `side`.
pub(crate) fn set_mute(side: Side, muted: bool) -> Result<()> {
    let device = side.device_there()?;
    let address = DeviceControl::Mute.there(side.audio(), mute_control(device, side))?;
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

#[cfg(test)]
mod tests {
    use objc2_core_audio::kAudioHardwareBadObjectError;

    use super::super::audio::SYSTEM;
    use super::*;

    #[test]
    fn a_missing_device_is_an_error_not_a_device_without_a_mute() {
        for side in [Side::Output, Side::Input] {
            for device in [0, AudioObjectID::MAX] {
                let failed = TapError::Failed {
                    step: "look up the device's mute control",
                    status: kAudioHardwareBadObjectError,
                };
                assert_eq!(mute_control(device, side).unwrap_err(), failed.clone());
                assert_eq!(device_mute(device, side), Err(failed));
            }
            assert!(mute_control(SYSTEM, side).unwrap().is_none());
            assert_eq!(device_mute(SYSTEM, side), Ok(None));
        }
    }
}
