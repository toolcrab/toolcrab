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

use super::audio::on_property_change;
use super::mute::Side;

/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume` ('vmvc'), from AudioToolbox.
const VIRTUAL_MAIN_VOLUME: AudioObjectPropertySelector = 0x766d_7663;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioHardwareServiceHasProperty(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
    ) -> u8;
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

/// The `side` volume of `device` from 0 to 1, or `None` when it has no volume control.
pub(crate) fn device_volume(device: AudioObjectID, side: Side) -> Option<f32> {
    let main = volume_address(
        kAudioDevicePropertyVolumeScalar,
        kAudioObjectPropertyElementMain,
        side,
    );
    // SAFETY: a valid address; the call only reads.
    if unsafe { AudioObjectHasProperty(device, NonNull::from(&main)) } {
        let mut value: f32 = 0.0;
        let mut size = size_of::<f32>() as u32;
        // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
        let status = unsafe {
            AudioObjectGetPropertyData(
                device,
                NonNull::from(&main),
                0,
                null(),
                NonNull::from(&mut size),
                NonNull::from(&mut value).cast(),
            )
        };
        return (status == 0).then(|| crate::clamp_volume(value));
    }
    let virtual_main = volume_address(VIRTUAL_MAIN_VOLUME, kAudioObjectPropertyElementMain, side);
    // SAFETY: a valid address that lives for the call; the call only reads.
    if unsafe { AudioHardwareServiceHasProperty(device, &virtual_main) } == 0 {
        return None;
    }
    let mut value: f32 = 0.0;
    let mut size = size_of::<f32>() as u32;
    // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
    let status = unsafe {
        AudioHardwareServiceGetPropertyData(
            device,
            &virtual_main,
            0,
            null(),
            &mut size,
            (&mut value as *mut f32).cast(),
        )
    };
    (status == 0).then(|| crate::clamp_volume(value))
}

/// The `side` volume of `device` in dB: the main element's own dB, else the scalar volume
/// (`device_volume`) converted by the first element that converts it. `None` without a
/// volume control or a dB scale.
pub(crate) fn device_volume_db(device: AudioObjectID, side: Side) -> Option<f32> {
    let main = volume_address(
        kAudioDevicePropertyVolumeDecibels,
        kAudioObjectPropertyElementMain,
        side,
    );
    if let Some(db) = read_f32(device, &main, 0.0) {
        return Some(db);
    }
    let scalar = device_volume(device, side)?;
    ELEMENTS.into_iter().find_map(|element| {
        let address = volume_address(kAudioDevicePropertyVolumeScalarToDecibels, element, side);
        // The translation property converts the value passed in, in place.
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

/// Sets the volume (0 to 1) of the default device of `side`: its main volume when settable,
/// else the virtual main volume.
pub(crate) fn set_volume(side: Side, volume: f32) -> Result<()> {
    let Some(device) = side.device() else {
        bail!("there is no audio {} device", side.name());
    };
    let size = size_of::<f32>() as u32;
    let main = volume_address(
        kAudioDevicePropertyVolumeScalar,
        kAudioObjectPropertyElementMain,
        side,
    );
    let mut settable = 0u8;
    // SAFETY: valid address and out pointer; the calls only read.
    let main_settable = unsafe {
        AudioObjectHasProperty(device, NonNull::from(&main))
            && AudioObjectIsPropertySettable(
                device,
                NonNull::from(&main),
                NonNull::from(&mut settable),
            ) == 0
            && settable != 0
    };
    let status = if main_settable {
        // SAFETY: `volume` is `size` readable bytes; the address is valid.
        unsafe {
            AudioObjectSetPropertyData(
                device,
                NonNull::from(&main),
                0,
                null(),
                size,
                NonNull::from(&volume).cast(),
            )
        }
    } else {
        let virtual_main =
            volume_address(VIRTUAL_MAIN_VOLUME, kAudioObjectPropertyElementMain, side);
        // SAFETY: a valid address; the call only reads.
        if unsafe { AudioHardwareServiceHasProperty(device, &virtual_main) } == 0 {
            bail!("this {} device has no volume control", side.name());
        }
        // SAFETY: `volume` is `size` readable bytes; the address is valid.
        unsafe {
            AudioHardwareServiceSetPropertyData(
                device,
                &virtual_main,
                0,
                null(),
                size,
                (&volume as *const f32).cast(),
            )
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
    use super::*;

    #[test]
    fn a_missing_device_has_no_volume() {
        for side in [Side::Output, Side::Input] {
            assert_eq!(device_volume(0, side), None);
            assert_eq!(device_volume(AudioObjectID::MAX, side), None);
            assert_eq!(device_volume_db(0, side), None);
            assert_eq!(device_volume_db(AudioObjectID::MAX, side), None);
        }
    }
}
