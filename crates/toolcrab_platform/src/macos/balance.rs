//! The left/right balance of the default output device: AudioToolbox's virtual main balance
//! (`kAudioHardwareServiceDeviceProperty_VirtualMainBalance`, output scope, main element),
//! else the device's own stereo pan (`kAudioDevicePropertyStereoPan`), which is all some
//! devices have (the built-in speakers on macOS 27). Both are 0 for full left, 0.5 for the
//! centre and 1 for full right. A device with neither settable (mono, many HDMI and Bluetooth
//! devices) has no balance.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use anyhow::{Result, bail};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectHasProperty, AudioObjectID,
    AudioObjectIsPropertySettable, AudioObjectPropertyAddress, AudioObjectPropertySelector,
    AudioObjectSetPropertyData, kAudioDevicePropertyStereoPan, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeOutput,
};

/// `kAudioHardwareServiceDeviceProperty_VirtualMainBalance` ('vmbc'), from AudioToolbox.
const VIRTUAL_MAIN_BALANCE: AudioObjectPropertySelector = 0x766d_6263;

// The HAL's own `AudioObject*` calls do not know the virtual properties; these wrappers do.
#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioHardwareServiceHasProperty(
        object: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
    ) -> u8;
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

/// Which property holds a device's balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    VirtualBalance,
    StereoPan,
}

impl Control {
    fn address(self) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: match self {
                Control::VirtualBalance => VIRTUAL_MAIN_BALANCE,
                Control::StereoPan => kAudioDevicePropertyStereoPan,
            },
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    fn settable_on(self, device: AudioObjectID) -> bool {
        let address = self.address();
        let mut settable: u8 = 0;
        // SAFETY: a valid address that lives for each call; `settable` is a writable byte (a
        // `Boolean`). The calls only read.
        let status = unsafe {
            match self {
                Control::VirtualBalance => {
                    if AudioHardwareServiceHasProperty(device, &address) == 0 {
                        return false;
                    }
                    AudioHardwareServiceIsPropertySettable(device, &address, &mut settable)
                }
                Control::StereoPan => {
                    if !AudioObjectHasProperty(device, NonNull::from(&address)) {
                        return false;
                    }
                    AudioObjectIsPropertySettable(
                        device,
                        NonNull::from(&address),
                        NonNull::from(&mut settable),
                    )
                }
            }
        };
        status == 0 && settable != 0
    }

    fn get(self, device: AudioObjectID) -> Result<f32> {
        let address = self.address();
        let mut value: f32 = 0.5;
        let mut size = size_of::<f32>() as u32;
        // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
        let status = unsafe {
            match self {
                Control::VirtualBalance => AudioHardwareServiceGetPropertyData(
                    device,
                    &address,
                    0,
                    null(),
                    &mut size,
                    (&mut value as *mut f32).cast(),
                ),
                Control::StereoPan => AudioObjectGetPropertyData(
                    device,
                    NonNull::from(&address),
                    0,
                    null(),
                    NonNull::from(&mut size),
                    NonNull::from(&mut value).cast(),
                ),
            }
        };
        if status != 0 {
            bail!("Core Audio could not read the balance (error {status})");
        }
        Ok(checked(value).unwrap_or(0.5))
    }

    fn set(self, device: AudioObjectID, value: f32) -> Result<()> {
        let address = self.address();
        let size = size_of::<f32>() as u32;
        // SAFETY: `value` is a readable buffer of `size` bytes; the address is valid.
        let status = unsafe {
            match self {
                Control::VirtualBalance => AudioHardwareServiceSetPropertyData(
                    device,
                    &address,
                    0,
                    null(),
                    size,
                    (&value as *const f32).cast(),
                ),
                Control::StereoPan => AudioObjectSetPropertyData(
                    device,
                    NonNull::from(&address),
                    0,
                    null(),
                    size,
                    NonNull::from(&value).cast(),
                ),
            }
        };
        if status != 0 {
            bail!("Core Audio could not change the balance (error {status})");
        }
        Ok(())
    }
}

/// The settable balance control of `device`, if it has one.
fn control(device: AudioObjectID) -> Option<Control> {
    [Control::VirtualBalance, Control::StereoPan]
        .into_iter()
        .find(|control| control.settable_on(device))
}

/// The balance of `device` from 0 to 1; `Ok(None)` when it has no settable balance.
pub(crate) fn device_balance(device: AudioObjectID) -> Result<Option<f32>> {
    control(device)
        .map(|control| control.get(device))
        .transpose()
}

/// The balance of the default output device (`Ok(None)`: no device, or no settable balance).
pub(crate) fn output_balance() -> Result<Option<f32>> {
    match super::audio::default_output() {
        Some((device, _)) => device_balance(device),
        None => Ok(None),
    }
}

/// Sets the balance of the default output device to `value`, clamped to 0..=1.
pub(crate) fn set_output_balance(value: f32) -> Result<()> {
    let Some(value) = checked(value) else {
        bail!("the balance must be a number from 0 to 1");
    };
    let Some((device, _)) = super::audio::default_output() else {
        bail!("there is no audio output device");
    };
    let Some(control) = control(device) else {
        bail!("this output device has no balance control");
    };
    control.set(device, value)
}

/// `value` clamped to 0..=1; `None` for NaN.
fn checked(value: f32) -> Option<f32> {
    (!value.is_nan()).then(|| value.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balances_are_clamped_and_nan_is_refused() {
        assert_eq!(checked(0.0), Some(0.0));
        assert_eq!(checked(0.5), Some(0.5));
        assert_eq!(checked(1.0), Some(1.0));
        assert_eq!(checked(0.3), Some(0.3));
        assert_eq!(checked(-0.01), Some(0.0));
        assert_eq!(checked(1.01), Some(1.0));
        assert_eq!(checked(f32::INFINITY), Some(1.0));
        assert_eq!(checked(f32::NEG_INFINITY), Some(0.0));
        assert_eq!(checked(f32::NAN), None);
    }

    #[test]
    fn a_missing_device_has_no_balance() {
        assert_eq!(control(0), None);
        assert_eq!(device_balance(0).unwrap(), None);
        assert_eq!(device_balance(AudioObjectID::MAX).unwrap(), None);
    }

    #[test]
    fn nan_is_refused_before_any_device_is_touched() {
        let error = set_output_balance(f32::NAN).unwrap_err();
        assert!(error.to_string().contains("from 0 to 1"), "{error}");
    }

    /// Reads (never sets) the balance of this machine's default output device.
    #[test]
    #[ignore = "reads the real default output device"]
    fn reads_the_default_output_balance() {
        let device = super::super::audio::default_output().map(|(device, uid)| {
            println!("default output: {uid}, control {:?}", control(device));
            device
        });
        let balance = output_balance().unwrap();
        println!("default output balance: {balance:?}");
        assert_eq!(balance.is_some(), device.and_then(control).is_some());
        if let Some(balance) = balance {
            assert!((0.0..=1.0).contains(&balance));
        }
    }
}
