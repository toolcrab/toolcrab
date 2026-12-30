//! The output and input devices (name, UID, transport) from the HAL, and switching the default
//! ones. Never called on the main thread.

use std::ptr::{NonNull, null};

use anyhow::{Context, Result, bail};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectPropertyScope, AudioObjectPropertySelector,
    AudioObjectSetPropertyData, kAudioDevicePropertyDataSource, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyRelatedDevices, kAudioDevicePropertyStreamConfiguration,
    kAudioDevicePropertyStreams, kAudioDevicePropertyTransportType,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioProcessPropertyDevices,
};

use super::audio::{SYSTEM, default_device, device_of, read_string, read_value};
use crate::audio::{AudioSide, TapError};
use crate::{DeviceFacts, OutputDevice, Transport, is_listed_output};

fn scoped(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// The size in bytes of a property, or 0 when it is missing.
fn data_size(object: AudioObjectID, address: &AudioObjectPropertyAddress) -> usize {
    let mut size = 0u32;
    // SAFETY: a valid address and a writable `u32`.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(address),
            0,
            null(),
            NonNull::from(&mut size),
        )
    };
    if status == 0 { size as usize } else { 0 }
}

fn device_ids() -> Vec<AudioObjectID> {
    object_list(SYSTEM, kAudioHardwarePropertyDevices)
}

/// A global property of `object` that lists objects; empty when it is missing.
fn object_list(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Vec<AudioObjectID> {
    scoped_object_list(object, selector, kAudioObjectPropertyScopeGlobal)
}

/// [`object_list`] in `scope`.
fn scoped_object_list(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Vec<AudioObjectID> {
    let address = scoped(selector, scope);
    let mut ids: Vec<AudioObjectID> =
        vec![0; data_size(object, &address) / size_of::<AudioObjectID>()];
    if ids.is_empty() {
        return ids;
    }
    let mut size = (ids.len() * size_of::<AudioObjectID>()) as u32;
    // SAFETY: `ids` is a writable buffer of `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new(ids.as_mut_ptr())
                .expect("a vector pointer is not null")
                .cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    ids
}

/// A `u32` property of the output scope (the data source of a built-in device).
fn output_u32(device: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<u32> {
    let address = scoped(selector, kAudioObjectPropertyScopeOutput);
    if data_size(device, &address) != size_of::<u32>() {
        return None;
    }
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` is a writable buffer of exactly `size` bytes.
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
    (status == 0).then_some(value)
}

/// The transport from `kAudioDevicePropertyTransportType` and, for built-in devices, the output
/// data source (`'hdpn'`: headphones).
fn transport_of(transport: u32, data_source: Option<u32>) -> Transport {
    const fn code(text: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*text)
    }
    match transport {
        t if t == code(b"bltn") => match data_source {
            Some(source) if source == code(b"hdpn") => Transport::Headphones,
            _ => Transport::BuiltInSpeakers,
        },
        t if t == code(b"blue") || t == code(b"blea") => Transport::Bluetooth,
        t if t == code(b"usb ") => Transport::Usb,
        t if t == code(b"hdmi") || t == code(b"dprt") || t == code(b"thun") => Transport::Display,
        t if t == code(b"airp") => Transport::AirPlay,
        t if t == code(b"virt") => Transport::Virtual,
        t if t == code(b"grup") || t == code(b"agrp") => Transport::Aggregate,
        _ => Transport::Other,
    }
}

/// The devices that can play sound, without Toolcrab's own tap devices.
pub(crate) fn output_devices() -> Vec<OutputDevice> {
    devices(kAudioObjectPropertyScopeOutput)
}

/// The devices that can record sound, without Toolcrab's own tap devices.
pub(crate) fn input_devices() -> Vec<OutputDevice> {
    devices(kAudioObjectPropertyScopeInput)
}

/// The devices with streams in `scope` (output or input).
fn devices(scope: AudioObjectPropertyScope) -> Vec<OutputDevice> {
    device_ids()
        .into_iter()
        .filter_map(|device| {
            let uid = read_string(device, kAudioDevicePropertyDeviceUID)?;
            let streams = data_size(device, &scoped(kAudioDevicePropertyStreams, scope))
                / size_of::<AudioObjectID>();
            if !is_listed_output(&uid, streams) {
                return None;
            }
            let transport =
                read_value::<u32>(device, kAudioDevicePropertyTransportType).unwrap_or(0);
            let source = (scope == kAudioObjectPropertyScopeOutput)
                .then(|| output_u32(device, kAudioDevicePropertyDataSource))
                .flatten();
            Some(OutputDevice {
                name: read_string(device, kAudioObjectPropertyName).unwrap_or_else(|| uid.clone()),
                uid,
                transport: transport_of(transport, source),
            })
        })
        .collect()
}

/// [`crate::headset_call_mode`]: the device `input` (a UID; `None`: the default input) and the
/// default output.
pub(crate) fn headset_call_mode(input: Option<&str>) -> bool {
    let input = match input {
        Some(uid) => device_of(uid),
        None => default_device(AudioSide::Input),
    };
    let (Ok(Some(input)), Ok(Some(output))) = (input, default_device(AudioSide::Output)) else {
        return false;
    };
    crate::audio::one_bluetooth_headset(&facts(input), &facts(output))
}

/// What [`crate::audio::one_bluetooth_headset`] needs of `device`.
fn facts(device: AudioObjectID) -> DeviceFacts {
    let transport = read_value::<u32>(device, kAudioDevicePropertyTransportType).unwrap_or(0);
    DeviceFacts {
        uid: read_string(device, kAudioDevicePropertyDeviceUID).unwrap_or_default(),
        transport: transport_of(transport, None),
        related: object_list(device, kAudioDevicePropertyRelatedDevices)
            .into_iter()
            .filter(|related| *related != device)
            .filter_map(|related| read_string(related, kAudioDevicePropertyDeviceUID))
            .collect(),
    }
}

/// The UIDs of the output devices the process objects `processes` play to now, each once;
/// empty when none plays or nothing can be read.
pub(crate) fn process_outputs(processes: &[AudioObjectID]) -> Vec<String> {
    let mut uids = Vec::new();
    for &process in processes {
        let devices = scoped_object_list(
            process,
            kAudioProcessPropertyDevices,
            kAudioObjectPropertyScopeOutput,
        );
        for device in devices {
            if let Some(uid) = read_string(device, kAudioDevicePropertyDeviceUID)
                && !uids.contains(&uid)
            {
                uids.push(uid);
            }
        }
    }
    uids
}

/// How many buffers `device`'s input streams take in an IO proc's input list (one per
/// interleaved stream, one per channel of a non-interleaved one); `None` when unreadable.
pub(crate) fn input_buffer_count(device: AudioObjectID) -> Option<usize> {
    let streams = scoped(kAudioDevicePropertyStreams, kAudioObjectPropertyScopeInput);
    if data_size(device, &streams) == 0 {
        return Some(0);
    }
    let address = scoped(
        kAudioDevicePropertyStreamConfiguration,
        kAudioObjectPropertyScopeInput,
    );
    let size = data_size(device, &address);
    if size < size_of::<u32>() {
        return None;
    }
    let mut list = vec![0u64; size.div_ceil(size_of::<u64>())];
    let mut size = size as u32;
    // SAFETY: `list` is a writable, suitably aligned buffer of at least `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new(list.as_mut_ptr())
                .expect("a vector pointer is not null")
                .cast(),
        )
    };
    if status != 0 || (size as usize) < size_of::<u32>() {
        return None;
    }
    // SAFETY: the list starts with its `mNumberBuffers` count, a u32 the HAL wrote.
    Some(unsafe { list.as_ptr().cast::<u32>().read() } as usize)
}

pub(crate) fn set_default_output(uid: &str) -> Result<()> {
    set_default(kAudioHardwarePropertyDefaultOutputDevice, uid, "output")
}

pub(crate) fn set_default_input(uid: &str) -> Result<()> {
    set_default(kAudioHardwarePropertyDefaultInputDevice, uid, "input")
}

/// The chosen device from what the system `answered`; "not connected" only when it knows none.
fn chosen_there(
    side: &str,
    answered: Result<Option<AudioObjectID>, TapError>,
) -> Result<AudioObjectID> {
    answered?.with_context(|| format!("the chosen {side} device is not connected"))
}

/// Writes the device `uid` to the system's default-device property `selector`.
fn set_default(selector: AudioObjectPropertySelector, uid: &str, side: &str) -> Result<()> {
    let device = chosen_there(side, device_of(uid))?;
    let address = scoped(selector, kAudioObjectPropertyScopeGlobal);
    // SAFETY: `device` is a readable `AudioObjectID` of the size given; the address is valid.
    let status = unsafe {
        AudioObjectSetPropertyData(
            SYSTEM,
            NonNull::from(&address),
            0,
            null(),
            size_of::<AudioObjectID>() as u32,
            NonNull::from(&device).cast(),
        )
    };
    if status != 0 {
        bail!("Core Audio could not switch the {side} device (error {status})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transports_from_the_hal_codes() {
        let code = |text: &[u8; 4]| u32::from_be_bytes(*text);
        assert_eq!(
            transport_of(code(b"bltn"), None),
            Transport::BuiltInSpeakers
        );
        assert_eq!(
            transport_of(code(b"bltn"), Some(code(b"ispk"))),
            Transport::BuiltInSpeakers
        );
        assert_eq!(
            transport_of(code(b"bltn"), Some(code(b"hdpn"))),
            Transport::Headphones
        );
        assert_eq!(transport_of(code(b"blue"), None), Transport::Bluetooth);
        assert_eq!(transport_of(code(b"blea"), None), Transport::Bluetooth);
        assert_eq!(transport_of(code(b"usb "), None), Transport::Usb);
        assert_eq!(transport_of(code(b"hdmi"), None), Transport::Display);
        assert_eq!(transport_of(code(b"dprt"), None), Transport::Display);
        assert_eq!(transport_of(code(b"airp"), None), Transport::AirPlay);
        assert_eq!(transport_of(code(b"virt"), None), Transport::Virtual);
        assert_eq!(transport_of(code(b"grup"), None), Transport::Aggregate);
        assert_eq!(transport_of(0, None), Transport::Other);
        assert_eq!(
            transport_of(code(b"hdpn"), None),
            Transport::Other,
            "not a transport"
        );
    }

    #[test]
    fn listing_the_devices_reads_only() {
        for devices in [output_devices(), input_devices()] {
            assert!(
                devices
                    .iter()
                    .all(|device| !device.uid.starts_with(crate::OWN_DEVICE_PREFIX))
            );
        }
        for uid in ["toolcrab-no-such-device", ""] {
            assert_eq!(device_of(uid), Ok(None), "{uid:?}");
        }
        for device in device_ids() {
            let uid = read_string(device, kAudioDevicePropertyDeviceUID).unwrap();
            assert_eq!(device_of(&uid), Ok(Some(device)), "found by its own id");
            let streams = data_size(
                device,
                &scoped(kAudioDevicePropertyStreams, kAudioObjectPropertyScopeInput),
            ) / size_of::<AudioObjectID>();
            let buffers = input_buffer_count(device);
            assert!(
                buffers.is_some_and(|buffers| buffers >= streams),
                "each input stream fills at least one buffer: {streams} streams, {buffers:?}"
            );
        }
        assert!(
            !headset_call_mode(Some("toolcrab-no-such-device")),
            "an input that is not there"
        );
        let _ = headset_call_mode(None);
        assert_eq!(
            set_default_input("toolcrab-no-such-device")
                .unwrap_err()
                .to_string(),
            "the chosen input device is not connected",
            "an unknown device is refused before anything is written"
        );
    }

    #[test]
    fn a_chosen_device_is_not_connected_only_when_the_system_knows_none() {
        for side in ["output", "input"] {
            assert_eq!(chosen_there(side, Ok(Some(7))).unwrap(), 7);
            assert_eq!(
                chosen_there(side, Ok(None)).unwrap_err().to_string(),
                format!("the chosen {side} device is not connected")
            );
            let failed = TapError::Failed {
                step: "find the chosen audio device",
                status: 0x7374_6f70,
            };
            assert_eq!(
                chosen_there(side, Err(failed)).unwrap_err().to_string(),
                "the audio system could not find the chosen audio device (error 0x73746f70)"
            );
        }
    }

    /// Prints the transports and the count (no names), to compare with System Information:
    /// `cargo test -p toolcrab_platform -- --ignored print_output_devices --nocapture`.
    #[test]
    #[ignore = "prints this Mac's devices for a manual comparison"]
    fn print_output_devices() {
        let devices = output_devices();
        println!("{} output devices", devices.len());
        for device in &devices {
            println!(
                "  {:?}, name {} chars",
                device.transport,
                device.name.chars().count()
            );
        }
    }
}
