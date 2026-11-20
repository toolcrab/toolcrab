//! Diagnostic: prints the raw Core Audio state of every process object (pid, bundle id, the
//! three "is running" flags and the devices it uses). Reads only; taps nothing.
//!
//!     cargo run -p toolcrab_platform --example audio_probe [bundle-id-substring]
//!     cargo run -p toolcrab_platform --example audio_probe -- --taps        (taps and devices now)
//!     cargo run -p toolcrab_platform --example audio_probe -- --icon <pid>  (app icon PNG size)
//!     cargo run -p toolcrab_platform --example audio_probe -- --mute        (output mute now)
//!     cargo run -p toolcrab_platform --example audio_probe -- --screen      (notch, menu bar)
//!     cargo run -p toolcrab_platform --example audio_probe -- --meter <pid>... (passive tap:
//!         prints the peak every 250 ms for 5 s; the sound is not changed)

#[cfg(target_os = "macos")]
fn main() {
    probe::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("audio_probe reads Core Audio and runs on macOS only");
}

#[cfg(target_os = "macos")]
mod probe {
    use std::ffi::c_void;
    use std::ptr::{NonNull, null};

    use objc2_core_audio::{
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
        AudioObjectPropertyAddress, AudioObjectPropertyScope, AudioObjectPropertySelector,
        kAudioHardwarePropertyDevices, kAudioHardwarePropertyProcessObjectList,
        kAudioHardwarePropertyTapList, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
        kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
        kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
        kAudioProcessPropertyDevices, kAudioProcessPropertyIsRunning,
        kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyIsRunningOutput,
        kAudioProcessPropertyPID,
    };
    use objc2_core_foundation::{CFRetained, CFString};

    fn address(
        selector: AudioObjectPropertySelector,
        scope: AudioObjectPropertyScope,
    ) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: scope,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    fn read_bytes(
        object: AudioObjectID,
        selector: AudioObjectPropertySelector,
        scope: AudioObjectPropertyScope,
    ) -> Option<Vec<u8>> {
        let address = address(selector, scope);
        let mut size = 0u32;
        // SAFETY: valid address and a writable u32.
        let status = unsafe {
            AudioObjectGetPropertyDataSize(
                object,
                NonNull::from(&address),
                0,
                null(),
                NonNull::from(&mut size),
            )
        };
        if status != 0 {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        if buffer.is_empty() {
            return Some(buffer);
        }
        // SAFETY: `buffer` holds `size` writable bytes.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                NonNull::from(&address),
                0,
                null(),
                NonNull::from(&mut size),
                NonNull::new(buffer.as_mut_ptr().cast::<c_void>())?,
            )
        };
        (status == 0).then(|| {
            buffer.truncate(size as usize);
            buffer
        })
    }

    fn read_u32s(
        object: AudioObjectID,
        selector: AudioObjectPropertySelector,
        scope: AudioObjectPropertyScope,
    ) -> Vec<u32> {
        read_bytes(object, selector, scope)
            .unwrap_or_default()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_ne_bytes(*chunk))
            .collect()
    }

    fn read_string(object: AudioObjectID, selector: AudioObjectPropertySelector) -> String {
        let bytes =
            read_bytes(object, selector, kAudioObjectPropertyScopeGlobal).unwrap_or_default();
        if bytes.len() != size_of::<*const CFString>() {
            return "-".into();
        }
        let pointer = usize::from_ne_bytes(bytes.try_into().unwrap()) as *mut CFString;
        match NonNull::new(pointer) {
            // SAFETY: the HAL returned a +1 CFString reference that we now own.
            Some(pointer) => unsafe { CFRetained::from_raw(pointer) }.to_string(),
            None => "-".into(),
        }
    }

    fn flag(object: AudioObjectID, selector: AudioObjectPropertySelector) -> String {
        read_u32s(object, selector, kAudioObjectPropertyScopeGlobal)
            .first()
            .map_or("?".into(), |v| v.to_string())
    }

    fn device_names(object: AudioObjectID, scope: AudioObjectPropertyScope) -> Vec<String> {
        read_u32s(object, kAudioProcessPropertyDevices, scope)
            .into_iter()
            .map(|device| read_string(device, kAudioObjectPropertyName))
            .collect()
    }

    pub fn main() {
        let filter = std::env::args().nth(1).unwrap_or_default().to_lowercase();
        let system = kAudioObjectSystemObject as AudioObjectID;
        if filter == "--icon" {
            let pid: u32 = std::env::args()
                .nth(2)
                .and_then(|pid| pid.parse().ok())
                .unwrap_or(0);
            match toolcrab_platform::app_icon_png(toolcrab_platform::Pid(pid), 48) {
                Some(png) => println!(
                    "icon of {pid}: {} PNG bytes, starts with {:?}",
                    png.len(),
                    &png[..4]
                ),
                None => println!("no icon for {pid}"),
            }
            return;
        }
        if filter == "--screen" {
            println!("top of screen: {:?}", toolcrab_platform::top_of_screen());
            println!("reduce motion: {}", toolcrab_platform::reduce_motion());
            return;
        }
        if filter == "--mute" {
            println!("output mute: {:?}", toolcrab_platform::output_mute());
            println!(
                "input (microphone) mute: {:?}",
                toolcrab_platform::input_mute()
            );
            return;
        }
        if filter == "--meter" {
            let pids: Vec<toolcrab_platform::Pid> = std::env::args()
                .skip(2)
                .filter_map(|pid| pid.parse().ok().map(toolcrab_platform::Pid))
                .collect();
            let source = toolcrab_platform::system_audio_source().expect("audio source");
            let started = std::time::Instant::now();
            let tap = match source.start_meter(&pids) {
                Ok(tap) => tap,
                Err(error) => return println!("no meter for {pids:?}: {error}"),
            };
            println!("meter started in {:?}", started.elapsed());
            let meter = tap.meter();
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                let audible = meter.audible(
                    std::time::Instant::now(),
                    std::time::Duration::from_millis(1500),
                );
                println!("peak {:.4} audible {audible}", meter.take_display_peak());
            }
            let stopping = std::time::Instant::now();
            drop(tap);
            println!("meter stopped in {:?}", stopping.elapsed());
            return;
        }
        if filter == "--taps" {
            let taps = read_u32s(
                system,
                kAudioHardwarePropertyTapList,
                kAudioObjectPropertyScopeGlobal,
            );
            let devices: Vec<String> = read_u32s(
                system,
                kAudioHardwarePropertyDevices,
                kAudioObjectPropertyScopeGlobal,
            )
            .into_iter()
            .map(|device| read_string(device, kAudioObjectPropertyName))
            .collect();
            println!(
                "taps visible to this process: {}; devices: {devices:?}",
                taps.len()
            );
            return;
        }
        for object in read_u32s(
            system,
            kAudioHardwarePropertyProcessObjectList,
            kAudioObjectPropertyScopeGlobal,
        ) {
            let bundle = read_string(object, kAudioProcessPropertyBundleID);
            if !bundle.to_lowercase().contains(&filter) {
                continue;
            }
            let pid = read_u32s(
                object,
                kAudioProcessPropertyPID,
                kAudioObjectPropertyScopeGlobal,
            )
            .first()
            .copied()
            .unwrap_or(0);
            println!(
                "object {object} pid {pid} bundle {bundle} running {} running_output {} running_input {} output_devices {:?} input_devices {:?}",
                flag(object, kAudioProcessPropertyIsRunning),
                flag(object, kAudioProcessPropertyIsRunningOutput),
                flag(object, kAudioProcessPropertyIsRunningInput),
                device_names(object, kAudioObjectPropertyScopeOutput),
                device_names(object, kAudioObjectPropertyScopeInput),
            );
        }
    }
}
