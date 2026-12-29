//! The volume of the default output device (output scope) and of the default input device
//! (input scope): `kAudioDevicePropertyVolumeScalar` on the main element. A device with volume
//! only per channel gets AudioToolbox's virtual main volume, the value the volume keys change.
//! A device with neither has no volume (`None`). Reading or setting it starts no audio, so it
//! needs no permission.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use anyhow::{Result, bail};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectHasProperty,
    AudioObjectID, AudioObjectIsPropertySettable, AudioObjectPropertyAddress,
    AudioObjectPropertyElement, AudioObjectPropertySelector, AudioObjectRemovePropertyListener,
    AudioObjectSetPropertyData, kAudioDevicePropertyVolumeDecibels,
    kAudioDevicePropertyVolumeScalar, kAudioDevicePropertyVolumeScalarToDecibels,
    kAudioObjectPropertyElementMain,
};

use super::audio::{control_in, first_control, on_property_change, property, settable};
use super::mute::Side;
use crate::audio::{DeviceControl, TapError};

/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume` ('vmvc'), from AudioToolbox.
const VIRTUAL_MAIN_VOLUME: AudioObjectPropertySelector = 0x766d_7663;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioHardwareServiceIsPropertySettable(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        settable: *mut u8,
    ) -> i32;
    fn AudioHardwareServiceGetPropertyData(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioHardwareServiceSetPropertyData(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
}

/// The elements whose volume is listened to: the main one, and channels 1 and 2 (which the
/// virtual main volume moves on a device without a main control).
const ELEMENTS: [AudioObjectPropertyElement; 3] = [kAudioObjectPropertyElementMain, 1, 2];

fn volume_address(
    selector: AudioObjectPropertySelector,
    element: AudioObjectPropertyElement,
    side: Side,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: side.scope(),
        mElement: element,
    }
}

/// The `side` volume of `device` from 0 to 1, also one that cannot be set; `None` when it has no
/// volume control.
pub(crate) fn device_volume(device: AudioObjectID, side: Side) -> Result<Option<f32>, TapError> {
    let controls = [Control::Main, Control::VirtualMain];
    first_control(controls.into_iter().map(|control| {
        let volume = control.get(device, side);
        control_in(
            DeviceControl::Volume,
            volume.map(|volume| Some(crate::clamp_volume(volume))),
        )
    }))
}

/// The `side` volume of `device` in dB: the main element's own dB, else the scalar volume
/// ([`device_volume`]) converted by the first element that converts it. `None` without a
/// volume control or a dB scale.
///
/// Decision record: `docs/adr/0013-macos-core-audio.md`.
pub(crate) fn device_volume_db(device: AudioObjectID, side: Side) -> Option<f32> {
    let main = volume_address(
        kAudioDevicePropertyVolumeDecibels,
        kAudioObjectPropertyElementMain,
        side,
    );
    if let Some(db) = read_f32(device, &main, 0.0) {
        return Some(db);
    }
    let scalar = device_volume(device, side).ok()??;
    ELEMENTS.into_iter().find_map(|element| {
        let address = volume_address(kAudioDevicePropertyVolumeScalarToDecibels, element, side);
        read_f32(device, &address, scalar)
    })
}

/// Reads an `f32` property at `address` into a buffer that starts as `start`; `None` when
/// the device lacks the property, refuses it or answers NaN.
fn read_f32(
    device: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    start: f32,
) -> Option<f32> {
    // SAFETY: a valid address; the call only reads.
    if !unsafe { AudioObjectHasProperty(device, NonNull::from(address)) } {
        return None;
    }
    let mut value = start;
    let mut size = size_of::<f32>() as u32;
    // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0 && !value.is_nan()).then_some(value)
}

/// Which property a change of a device's volume goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Main,
    VirtualMain,
}

impl Control {
    fn address(self, side: Side) -> AudioObjectPropertyAddress {
        let selector = match self {
            Control::Main => kAudioDevicePropertyVolumeScalar,
            Control::VirtualMain => VIRTUAL_MAIN_VOLUME,
        };
        volume_address(selector, kAudioObjectPropertyElementMain, side)
    }

    /// The value `device` holds, or the system's error code.
    fn get(self, device: AudioObjectID, side: Side) -> Result<f32, i32> {
        let address = self.address(side);
        if self == Control::Main {
            return property(device, address.mSelector, address.mScope);
        }
        let mut value: f32 = 0.0;
        let mut size = size_of::<f32>() as u32;
        // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
        let status = unsafe {
            AudioHardwareServiceGetPropertyData(
                device,
                &address,
                0,
                null(),
                &mut size,
                (&mut value as *mut f32).cast(),
            )
        };
        if status == 0 { Ok(value) } else { Err(status) }
    }

    /// This control when `device` has it. A main volume that cannot be set does not count; a
    /// virtual one does, and refuses the change itself.
    fn on(self, device: AudioObjectID, side: Side) -> Result<Option<Self>, TapError> {
        let address = self.address(side);
        // SAFETY: a valid address and a writable byte for the answer; the calls only read.
        let settable = settable(|answer| unsafe {
            match self {
                Control::Main => AudioObjectIsPropertySettable(
                    device,
                    NonNull::from(&address),
                    NonNull::from(answer),
                ),
                Control::VirtualMain => {
                    AudioHardwareServiceIsPropertySettable(device, &address, answer)
                }
            }
        });
        control_in(
            DeviceControl::Volume,
            settable.map(|settable| (settable || self == Control::VirtualMain).then_some(self)),
        )
    }
}

/// The control that sets the `side` volume of `device`, if it has one.
fn control(device: AudioObjectID, side: Side) -> Result<Option<Control>, TapError> {
    let controls = [Control::Main, Control::VirtualMain];
    first_control(controls.into_iter().map(|control| control.on(device, side)))
}

/// Sets the volume (0 to 1) of the default device of `side`: its main volume when settable,
/// else the virtual main volume.
pub(crate) fn set_volume(side: Side, volume: f32) -> Result<()> {
    let device = side.device_there()?;
    let control = DeviceControl::Volume.there(side.audio(), control(device, side))?;
    let address = control.address(side);
    let size = size_of::<f32>() as u32;
    // SAFETY: `volume` is `size` readable bytes; the address is valid.
    let status = unsafe {
        match control {
            Control::Main => AudioObjectSetPropertyData(
                device,
                NonNull::from(&address),
                0,
                null(),
                size,
                NonNull::from(&volume).cast(),
            ),
            Control::VirtualMain => AudioHardwareServiceSetPropertyData(
                device,
                &address,
                0,
                null(),
                size,
                (&volume as *const f32).cast(),
            ),
        }
    };
    if status != 0 {
        bail!("the {} volume was refused (error {status})", side.name());
    }
    Ok(())
}

/// Starts telling the watcher (through `client`) about `side` volume changes of `device`.
pub(crate) fn listen(device: AudioObjectID, side: Side, client: *mut c_void) {
    for element in ELEMENTS {
        let address = volume_address(kAudioDevicePropertyVolumeScalar, element, side);
        // SAFETY: a valid address; the call only reads.
        if !unsafe { AudioObjectHasProperty(device, NonNull::from(&address)) } {
            continue;
        }
        // SAFETY: the address is valid for the call; `client` outlives the listener (see
        // `watch_loop`).
        unsafe {
            AudioObjectAddPropertyListener(
                device,
                NonNull::from(&address),
                Some(on_property_change),
                client,
            )
        };
    }
}

pub(crate) fn stop_listening(device: AudioObjectID, side: Side, client: *mut c_void) {
    for element in ELEMENTS {
        let address = volume_address(kAudioDevicePropertyVolumeScalar, element, side);
        // SAFETY: same arguments as when the listener was added; one never added (or a gone
        // device) just returns an error.
        unsafe {
            AudioObjectRemovePropertyListener(
                device,
                NonNull::from(&address),
                Some(on_property_change),
                client,
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_audio::kAudioHardwareBadObjectError;

    use super::super::audio::SYSTEM;
    use super::*;

    #[test]
    fn a_missing_device_is_an_error_not_a_device_without_a_volume_control() {
        for side in [Side::Output, Side::Input] {
            for device in [0, AudioObjectID::MAX] {
                let failed = TapError::Failed {
                    step: "look up the device's volume control",
                    status: kAudioHardwareBadObjectError,
                };
                assert_eq!(control(device, side), Err(failed.clone()));
                assert_eq!(device_volume(device, side), Err(failed));
            }
            assert_eq!(control(SYSTEM, side), Ok(None));
            assert_eq!(device_volume(SYSTEM, side), Ok(None));
        }
    }

    #[test]
    fn a_missing_device_has_no_volume_in_db() {
        for side in [Side::Output, Side::Input] {
            assert_eq!(device_volume_db(0, side), None);
            assert_eq!(device_volume_db(AudioObjectID::MAX, side), None);
        }
    }
}
