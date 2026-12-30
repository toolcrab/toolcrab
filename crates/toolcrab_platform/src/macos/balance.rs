//! The left/right balance of the default output device: AudioToolbox's virtual main balance
//! (`kAudioHardwareServiceDeviceProperty_VirtualMainBalance`, output scope, main element),
//! else the device's own stereo pan (`kAudioDevicePropertyStereoPan`), which is all some
//! devices have (the built-in speakers on macOS 27). Both are 0 for full left, 0.5 for the
//! centre and 1 for full right. A device with neither settable (mono, many HDMI and Bluetooth
//! devices) has no balance.
//!
//! Decision record: `docs/adr/0013-macos-core-audio.md`.

use std::ffi::c_void;
use std::ptr::{NonNull, null};

use anyhow::{Result, bail};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectPropertySelector, AudioObjectSetPropertyData,
    kAudioDevicePropertyStereoPan, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeOutput,
};

use super::audio::{control_in, first_control, settable};
use super::mute::Side;
use crate::audio::{DeviceControl, TapError};

/// `kAudioHardwareServiceDeviceProperty_VirtualMainBalance` ('vmbc'), from AudioToolbox.
const VIRTUAL_MAIN_BALANCE: AudioObjectPropertySelector = 0x766d_6263;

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

    /// This control when `device` has it and it can be set.
    fn on(self, device: AudioObjectID) -> Result<Option<Self>, TapError> {
        let address = self.address();
        // SAFETY: a valid address that lives for each call; `answer` is a writable byte (a
        // `Boolean`). The calls only read.
        let settable = settable(|answer| unsafe {
            match self {
                Control::VirtualBalance => {
                    AudioHardwareServiceIsPropertySettable(device, &address, answer)
                }
                Control::StereoPan => AudioObjectIsPropertySettable(
                    device,
                    NonNull::from(&address),
                    NonNull::from(answer),
                ),
            }
        });
        control_in(
            DeviceControl::Balance,
            settable.map(|settable| settable.then_some(self)),
        )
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
        Ok(crate::checked_balance(value).unwrap_or(0.5))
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
fn control(device: AudioObjectID) -> Result<Option<Control>, TapError> {
    let controls = [Control::VirtualBalance, Control::StereoPan];
    first_control(controls.into_iter().map(|control| control.on(device)))
}

/// The balance of `device` from 0 to 1; `Ok(None)` when it has no settable balance.
pub(crate) fn device_balance(device: AudioObjectID) -> Result<Option<f32>> {
    control(device)?
        .map(|control| control.get(device))
        .transpose()
}

/// The balance of the default output device (`Ok(None)`: no device, or no settable balance).
pub(crate) fn output_balance() -> Result<Option<f32>> {
    match Side::Output.device()? {
        Some(device) => device_balance(device),
        None => Ok(None),
    }
}

/// Sets the balance of the default output device to `value`, clamped to 0..=1.
pub(crate) fn set_output_balance(value: f32) -> Result<()> {
    let Some(value) = crate::checked_balance(value) else {
        bail!("the balance must be a number from 0 to 1");
    };
    let device = Side::Output.device_there()?;
    DeviceControl::Balance
        .there(Side::Output.audio(), control(device))?
        .set(device, value)
}

#[cfg(test)]
mod tests {
    use objc2_core_audio::kAudioHardwareBadObjectError;

    use super::super::audio::SYSTEM;
    use super::*;

    #[test]
    fn a_missing_device_is_an_error_not_a_device_without_a_balance() {
        for device in [0, AudioObjectID::MAX] {
            let failed = TapError::Failed {
                step: "look up the device's balance control",
                status: kAudioHardwareBadObjectError,
            };
            assert_eq!(control(device), Err(failed.clone()));
            let told = device_balance(device).unwrap_err();
            assert_eq!(told.downcast::<TapError>().unwrap(), failed);
        }
    }

    #[test]
    fn an_object_without_a_balance_has_none() {
        assert_eq!(control(SYSTEM), Ok(None));
        assert_eq!(device_balance(SYSTEM).unwrap(), None);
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
        let device = Side::Output.device().unwrap();
        let control = device.and_then(|device| control(device).unwrap());
        println!("default output: {device:?}, {control:?}");
        let balance = output_balance().unwrap();
        println!("default output balance: {balance:?}");
        assert_eq!(balance.is_some(), control.is_some());
        if let Some(balance) = balance {
            assert!((0.0..=1.0).contains(&balance));
        }
    }
}
