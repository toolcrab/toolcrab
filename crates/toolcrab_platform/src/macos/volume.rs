//! The system output volume of the default output device, read only (Toolcrab never sets it):
//! `kAudioDevicePropertyVolumeScalar` on the main element (output scope). A device with
//! volume only per channel gets AudioToolbox's virtual main volume, the value the volume keys
//! change. A device with neither has no volume (`None`). Reading starts no audio, so it needs
//! no permission.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectHasProperty,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertyElement,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener,
    kAudioDevicePropertyVolumeScalar, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeOutput,
};

use super::audio::on_property_change;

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
}

/// The elements whose volume is listened to: the main one, and channels 1 and 2 (which the
/// virtual main volume moves on a device without a main control).
const ELEMENTS: [AudioObjectPropertyElement; 3] = [kAudioObjectPropertyElementMain, 1, 2];

fn volume_address(
    selector: AudioObjectPropertySelector,
    element: AudioObjectPropertyElement,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: element,
    }
}

/// The output volume of `device` from 0 to 1, or `None` when it has no volume control.
pub(crate) fn device_volume(device: AudioObjectID) -> Option<f32> {
    let main = volume_address(
        kAudioDevicePropertyVolumeScalar,
        kAudioObjectPropertyElementMain,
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
        return (status == 0).then(|| clamp_volume(value));
    }
    let virtual_main = volume_address(VIRTUAL_MAIN_VOLUME, kAudioObjectPropertyElementMain);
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
    (status == 0).then(|| clamp_volume(value))
}

fn clamp_volume(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Starts telling the watcher (through `client`) about volume changes of `device`.
pub(crate) fn listen(device: AudioObjectID, client: *mut c_void) {
    for element in ELEMENTS {
        let address = volume_address(kAudioDevicePropertyVolumeScalar, element);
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

pub(crate) fn stop_listening(device: AudioObjectID, client: *mut c_void) {
    for element in ELEMENTS {
        let address = volume_address(kAudioDevicePropertyVolumeScalar, element);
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
    fn volumes_are_kept_between_zero_and_one() {
        assert_eq!(clamp_volume(0.0), 0.0);
        assert_eq!(clamp_volume(0.5), 0.5);
        assert_eq!(clamp_volume(1.0), 1.0);
        assert_eq!(clamp_volume(1.2), 1.0);
        assert_eq!(clamp_volume(-0.1), 0.0);
        assert_eq!(clamp_volume(f32::NAN), 0.0);
    }

    #[test]
    fn a_missing_device_has_no_volume() {
        assert_eq!(device_volume(0), None);
        assert_eq!(device_volume(AudioObjectID::MAX), None);
    }
}
