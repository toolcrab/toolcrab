//! Audio processes from the Core Audio HAL (`objc2-core-audio`). Only reads; nothing is
//! tapped, so no audio-capture permission is needed.
//!
//! Threading: the HAL calls our listener functions on its own internal threads, at any time.
//! Those functions do nothing but send an empty message into a channel. One watcher thread of
//! ours waits on that channel, merges a burst of messages into one, then does every HAL read
//! (the process list and each process's properties) and hands the result to the caller. So
//! HAL reads never run on the main thread and never run in parallel with each other.

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, bail};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertyScope,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener, AudioObjectSetPropertyData,
    kAudioDevicePropertyDeviceUID, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyDevices, kAudioProcessPropertyIsRunning,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::audio::{
    AudioProcess, AudioSnapshot, AudioSource, AudioWatch, MAX_MERGE, MERGE_WINDOW, OnAudioUpdate,
    TapError, TapGain, VolumeTap,
};
use crate::equalizer::EqCurve;

pub(crate) const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

pub(crate) struct MacAudioSource;

impl AudioSource for MacAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        read_processes(&read_process_objects()?)
    }

    fn start_tap(
        &self,
        pids: &[crate::Pid],
        level: TapGain,
        equalizer: EqCurve,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        super::tap::start(
            pids,
            level,
            equalizer,
            super::tap::Kind::Volume,
            Some(output),
        )
    }

    fn start_meter(&self, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        super::tap::start(
            pids,
            TapGain::centred(1.0),
            EqCurve::flat(),
            super::tap::Kind::Meter,
            None,
        )
    }

    /// A "muted when tapped" process tap cuts the app's direct sound at once, and its copy
    /// comes back only after the aggregate's latency.
    fn tap_handover_gap(&self) -> bool {
        true
    }

    fn own_outputs(&self, pids: &[crate::Pid]) -> Vec<String> {
        let objects: Vec<AudioObjectID> =
            pids.iter().filter_map(|&pid| process_object(pid)).collect();
        super::devices::process_outputs(&objects)
    }

    fn set_default_output(&self, uid: &str) -> Result<()> {
        super::devices::set_default_output(uid)
    }

    fn set_output_mute(&self, muted: bool) -> Result<()> {
        super::mute::set_mute(super::mute::Side::Output, muted)
    }

    fn set_input_mute(&self, muted: bool) -> Result<()> {
        super::mute::set_mute(super::mute::Side::Input, muted)
    }

    fn output_balance(&self) -> Result<Option<f32>> {
        super::balance::output_balance()
    }

    fn set_output_balance(&self, balance: f32) -> Result<()> {
        super::balance::set_output_balance(balance)
    }

    fn set_volume(&self, side: crate::AudioSide, volume: f32) -> Result<()> {
        if volume.is_nan() {
            anyhow::bail!("the volume is not a number");
        }
        super::volume::set_volume(mute_side(side), volume.clamp(0.0, 1.0))
    }

    fn volume_db(&self, side: crate::AudioSide) -> Option<f32> {
        let side = mute_side(side);
        super::volume::device_volume_db(side.device()?, side)
    }

    fn set_default_input(&self, uid: &str) -> Result<()> {
        super::devices::set_default_input(uid)
    }

    fn start_level(&self, side: crate::AudioSide) -> Result<Box<dyn VolumeTap>, TapError> {
        match side {
            crate::AudioSide::Input => super::level::start_input(),
            crate::AudioSide::Output => Err(TapError::Refused {
                step: "device level",
                status: 0,
            }),
        }
    }

    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
        let (sender, receiver) = mpsc::channel();
        let wake = sender.clone();
        let stopping = Arc::new(AtomicBool::new(false));
        let thread = {
            let stopping = stopping.clone();
            thread::Builder::new()
                .name("toolcrab-audio".into())
                .spawn(move || watch_loop(sender, receiver, &stopping, on_update))
                .context("cannot start the audio watcher thread")?
        };
        Ok(Box::new(MacAudioWatch {
            wake,
            stopping,
            thread: Some(thread),
        }))
    }
}

struct MacAudioWatch {
    wake: mpsc::Sender<()>,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioWatch for MacAudioWatch {}

impl Drop for MacAudioWatch {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = self.wake.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch_loop(
    sender: mpsc::Sender<()>,
    receiver: mpsc::Receiver<()>,
    stopping: &AtomicBool,
    on_update: OnAudioUpdate,
) {
    // Leaked on purpose: the HAL may still run a queued callback after a remove, even a failed one.
    let client = Box::into_raw(Box::new(sender)).cast::<c_void>();
    for selector in SYSTEM_PROPERTIES {
        add_listener(SYSTEM, address(selector), client);
    }
    let mut watched: HashSet<AudioObjectID> = HashSet::new();
    let mut listen_process =
        |object: AudioObjectID, address: AudioObjectPropertyAddress, on: bool| {
            if on {
                add_listener(object, address, client);
            } else {
                remove_listener(object, address, client);
            }
        };
    // The output device whose mute we listen to; it follows the default device.
    let mut mute_device: Option<AudioObjectID> = None;
    let mut mic_device: Option<AudioObjectID> = None;
    let mut volume_device: Option<AudioObjectID> = None;
    let mut mic_volume_device: Option<AudioObjectID> = None;
    loop {
        let output = default_output();
        let device = output.as_ref().map(|(device, _)| *device);
        follow_mute(&mut mute_device, device, super::mute::Side::Output, client);
        follow_volume(
            &mut volume_device,
            device,
            super::mute::Side::Output,
            client,
        );
        let input = default_input();
        follow_mute(&mut mic_device, input, super::mute::Side::Input, client);
        follow_volume(
            &mut mic_volume_device,
            input,
            super::mute::Side::Input,
            client,
        );
        let update = read_process_objects().and_then(|objects| {
            sync_process_listeners(&mut watched, &objects, &mut listen_process);
            Ok(AudioSnapshot {
                processes: read_processes(&objects)?,
                default_output: output.map(|(_, uid)| uid),
                output_muted: device
                    .and_then(|device| super::mute::device_mute(device, super::mute::Side::Output)),
                input_muted: input
                    .and_then(|device| super::mute::device_mute(device, super::mute::Side::Input)),
                output_volume: device.and_then(|device| {
                    super::volume::device_volume(device, super::mute::Side::Output)
                }),
                outputs: super::devices::output_devices(),
                default_input: input
                    .and_then(|device| read_string(device, kAudioDevicePropertyDeviceUID)),
                input_volume: input.and_then(|device| {
                    super::volume::device_volume(device, super::mute::Side::Input)
                }),
                inputs: super::devices::input_devices(),
            })
        });
        on_update(update);
        if receiver.recv().is_err() || stopping.load(Ordering::SeqCst) {
            break;
        }
        if !crate::audio::merge_burst(&receiver, MERGE_WINDOW, MAX_MERGE)
            || stopping.load(Ordering::SeqCst)
        {
            break;
        }
    }
    for selector in SYSTEM_PROPERTIES {
        remove_listener(SYSTEM, address(selector), client);
    }
    sync_process_listeners(&mut watched, &[], &mut listen_process);
    follow_mute(&mut mute_device, None, super::mute::Side::Output, client);
    follow_mute(&mut mic_device, None, super::mute::Side::Input, client);
    follow_volume(&mut volume_device, None, super::mute::Side::Output, client);
    follow_volume(
        &mut mic_volume_device,
        None,
        super::mute::Side::Input,
        client,
    );
}

/// The system object's properties the watcher listens to.
const SYSTEM_PROPERTIES: [AudioObjectPropertySelector; 4] = [
    kAudioHardwarePropertyProcessObjectList,
    kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDevices,
];

/// The process properties whose change means the process started or stopped playing. The HAL
/// never notifies `IsRunningOutput` itself (measured on macOS 27); `IsRunning` and the output
/// device list change with it, and the latter covers a process whose input already runs.
fn process_properties() -> [AudioObjectPropertyAddress; 3] {
    [
        address(kAudioProcessPropertyIsRunningOutput),
        address(kAudioProcessPropertyIsRunning),
        AudioObjectPropertyAddress {
            mScope: kAudioObjectPropertyScopeOutput,
            ..address(kAudioProcessPropertyDevices)
        },
    ]
}

/// Listens (`listen(object, address, true)`) for playing-state changes of new process objects
/// and stops listening (`false`) to gone ones. An empty `objects` removes every listener.
fn sync_process_listeners(
    watched: &mut HashSet<AudioObjectID>,
    objects: &[AudioObjectID],
    listen: &mut impl FnMut(AudioObjectID, AudioObjectPropertyAddress, bool),
) {
    let current: HashSet<AudioObjectID> = objects.iter().copied().collect();
    for gone in watched.difference(&current) {
        for property in process_properties() {
            listen(*gone, property, false);
        }
    }
    for new in current.difference(watched) {
        for property in process_properties() {
            listen(*new, property, true);
        }
    }
    *watched = current;
}

/// Called by the HAL on its own thread when a watched property changes.
pub(crate) unsafe extern "C-unwind" fn on_property_change(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is the sender leaked in `watch_loop`, so it is never freed.
    let sender = unsafe { &*client.cast::<mpsc::Sender<()>>() };
    let _ = sender.send(());
    0
}

pub(crate) fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn add_listener(object: AudioObjectID, address: AudioObjectPropertyAddress, client: *mut c_void) {
    // SAFETY: the address is valid for the call; `client` outlives the listener (see `watch_loop`).
    unsafe {
        AudioObjectAddPropertyListener(
            object,
            NonNull::from(&address),
            Some(on_property_change),
            client,
        )
    };
}

fn remove_listener(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    client: *mut c_void,
) {
    // SAFETY: same arguments as when the listener was added; a gone object just returns an error.
    unsafe {
        AudioObjectRemovePropertyListener(
            object,
            NonNull::from(&address),
            Some(on_property_change),
            client,
        )
    };
}

fn check(status: i32, what: &str) -> Result<()> {
    if status != 0 {
        bail!("Core Audio could not read {what} (error {status})");
    }
    Ok(())
}

/// The default output device and its unique id.
/// Moves the mute listener of `side` to `device` (the default device now) when it changed.
fn follow_mute(
    listened: &mut Option<AudioObjectID>,
    device: Option<AudioObjectID>,
    side: super::mute::Side,
    client: *mut c_void,
) {
    if *listened == device {
        return;
    }
    if let Some(old) = listened.take() {
        super::mute::stop_listening(old, side, client);
    }
    if let Some(new) = device {
        super::mute::listen(new, side, client);
    }
    *listened = device;
}

/// Moves the volume listener to `device` (the default output device now).
fn follow_volume(
    listened: &mut Option<AudioObjectID>,
    device: Option<AudioObjectID>,
    side: super::mute::Side,
    client: *mut c_void,
) {
    if *listened == device {
        return;
    }
    if let Some(old) = listened.take() {
        super::volume::stop_listening(old, side, client);
    }
    if let Some(new) = device {
        super::volume::listen(new, side, client);
    }
    *listened = device;
}

/// The default input device, if there is one.
fn mute_side(side: crate::AudioSide) -> super::mute::Side {
    match side {
        crate::AudioSide::Output => super::mute::Side::Output,
        crate::AudioSide::Input => super::mute::Side::Input,
    }
}

pub(crate) fn default_input() -> Option<AudioObjectID> {
    read_value::<AudioObjectID>(SYSTEM, kAudioHardwarePropertyDefaultInputDevice)
        .ok()
        .filter(|device| *device != 0)
}

pub(crate) fn default_output() -> Option<(AudioObjectID, String)> {
    let device =
        read_value::<AudioObjectID>(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice).ok()?;
    if device == 0 {
        return None;
    }
    Some((device, read_string(device, kAudioDevicePropertyDeviceUID)?))
}

/// The process object of `pid`, if the process has one.
pub(crate) fn process_object(pid: crate::Pid) -> Option<AudioObjectID> {
    let pid = i32::try_from(pid).ok()?;
    let address = address(kAudioHardwarePropertyTranslatePIDToProcessObject);
    let mut object: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    // SAFETY: the qualifier is the pid (4 bytes) and `object` a writable buffer of `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&address),
            size_of::<i32>() as u32,
            (&raw const pid).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    (status == 0 && object != 0).then_some(object)
}

/// A property value of a plain type such as `i32` or `u32`.
pub(crate) fn read_value<T: Copy + Default>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Result<T> {
    read_scoped(object, selector, kAudioObjectPropertyScopeGlobal)
}

/// `read_value` in `scope` (input or output, for a device property that differs by side).
pub(crate) fn read_scoped<T: Copy + Default>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Result<T> {
    let address = AudioObjectPropertyAddress {
        mScope: scope,
        ..address(selector)
    };
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    check(status, "a property")?;
    Ok(value)
}

/// Sets a global property of a plain type such as `u32`.
pub(crate) fn write_value<T: Copy>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    value: T,
) -> Result<()> {
    let address = address(selector);
    // SAFETY: `value` is a readable buffer of exactly the size passed; the address is valid.
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            size_of::<T>() as u32,
            NonNull::from(&value).cast(),
        )
    };
    check(status, "a property")
}

/// The ids of all process objects.
fn read_process_objects() -> Result<Vec<AudioObjectID>> {
    let address = address(kAudioHardwarePropertyProcessObjectList);
    let mut size = 0u32;
    // SAFETY: the address is valid and `size` is a writable `u32`.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            SYSTEM,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
        )
    };
    check(status, "the process list size")?;
    let mut ids: Vec<AudioObjectID> = vec![0; size as usize / size_of::<AudioObjectID>()];
    if ids.is_empty() {
        return Ok(ids);
    }
    let mut size = (ids.len() * size_of::<AudioObjectID>()) as u32;
    // SAFETY: `ids` is a writable buffer of `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new(ids.as_mut_ptr())
                .expect("a vector pointer is not null")
                .cast(),
        )
    };
    check(status, "the process list")?;
    // The list can shrink between the two calls.
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    Ok(ids)
}

/// A string property (the HAL hands out a retained `CFString`).
pub(crate) fn read_string(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Option<String> {
    let address = address(selector);
    let mut value: *const CFString = null_mut();
    let mut size = size_of::<*const CFString>() as u32;
    // SAFETY: `value` is a writable pointer-sized buffer; the address is valid.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    let value = NonNull::new(value.cast_mut()).filter(|_| status == 0)?;
    // SAFETY: the HAL returned a +1 reference that we now own and release on drop.
    let string = unsafe { CFRetained::from_raw(value) };
    Some(string.to_string()).filter(|text| !text.is_empty())
}

/// The processes behind `objects`. One that vanished meanwhile is skipped.
fn read_processes(objects: &[AudioObjectID]) -> Result<Vec<AudioProcess>> {
    Ok(objects
        .iter()
        .filter_map(|&object| {
            let pid = read_value::<i32>(object, kAudioProcessPropertyPID).ok()?;
            Some(AudioProcess {
                pid: crate::Pid::try_from(pid).ok()?,
                app_id: read_string(object, kAudioProcessPropertyBundleID)
                    .map(crate::AppId::bundle),
                name: super::owner::process_name(pid),
                is_playing: read_value::<u32>(object, kAudioProcessPropertyIsRunningOutput)
                    .unwrap_or(0)
                    != 0,
                app: None,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use objc2_core_audio::kAudioObjectPropertyScopeInput;

    use super::*;

    /// The process listeners as the HAL keeps them, and what it notifies.
    #[derive(Default)]
    struct FakeHal {
        listeners: Vec<(AudioObjectID, AudioObjectPropertyAddress)>,
        watched: HashSet<AudioObjectID>,
    }

    impl FakeHal {
        /// One watcher pass over the process list `objects`.
        fn sync(&mut self, objects: &[AudioObjectID]) {
            let listeners = &mut self.listeners;
            sync_process_listeners(&mut self.watched, objects, &mut |object, address, on| {
                if on {
                    listeners.push((object, address));
                } else {
                    listeners.retain(|listener| *listener != (object, address));
                }
            });
        }

        /// Whether `object` starting or stopping output reaches a listener. What macOS 27 sends
        /// then, measured with a probe: `IsRunning` and the device lists, never `IsRunningOutput`.
        fn wakes_on_play(&self, object: AudioObjectID) -> bool {
            let devices = address(kAudioProcessPropertyDevices);
            let sent = [
                address(kAudioProcessPropertyIsRunning),
                AudioObjectPropertyAddress {
                    mScope: kAudioObjectPropertyScopeOutput,
                    ..devices
                },
                AudioObjectPropertyAddress {
                    mScope: kAudioObjectPropertyScopeInput,
                    ..devices
                },
            ];
            self.listeners
                .iter()
                .any(|(listened, address)| *listened == object && sent.contains(address))
        }

        fn count(&self, object: AudioObjectID) -> usize {
            self.listeners.iter().filter(|(o, _)| *o == object).count()
        }
    }

    #[test]
    fn a_process_known_at_start_that_plays_later_wakes_the_watcher() {
        let mut hal = FakeHal::default();
        hal.sync(&[10, 11]);
        assert!(hal.wakes_on_play(10));
        assert!(hal.wakes_on_play(11));
    }

    #[test]
    fn a_process_that_appears_after_start_wakes_the_watcher() {
        let mut hal = FakeHal::default();
        hal.sync(&[10]);
        assert!(!hal.wakes_on_play(12), "not there yet");
        hal.sync(&[10, 12]);
        assert!(hal.wakes_on_play(12));
        assert_eq!(hal.count(10), process_properties().len(), "not added twice");
    }

    #[test]
    fn start_stop_start_keeps_waking_the_watcher() {
        let mut hal = FakeHal::default();
        // The watcher passes over the same list after each start and stop.
        for _ in 0..3 {
            hal.sync(&[10]);
            assert!(hal.wakes_on_play(10));
            assert_eq!(hal.count(10), process_properties().len());
        }
    }

    #[test]
    fn a_list_change_while_one_plays_keeps_its_listeners() {
        let mut hal = FakeHal::default();
        hal.sync(&[10, 11, 12]);
        hal.sync(&[10, 12, 13]);
        assert!(hal.wakes_on_play(10), "plays on and stops later");
        assert!(hal.wakes_on_play(13));
        assert_eq!(hal.count(11), 0, "gone, so not listened to");
        hal.sync(&[12]);
        assert_eq!(hal.listeners.len(), process_properties().len());
    }

    #[test]
    fn two_helpers_of_one_app_are_listened_to_separately() {
        let mut hal = FakeHal::default();
        hal.sync(&[20, 21]);
        assert!(hal.wakes_on_play(20) && hal.wakes_on_play(21));
        hal.sync(&[21]);
        assert!(hal.wakes_on_play(21), "the other helper stays watched");
    }

    #[test]
    fn an_empty_list_removes_every_listener() {
        let mut hal = FakeHal::default();
        hal.sync(&[]);
        assert!(hal.listeners.is_empty());
        hal.sync(&[10, 11]);
        hal.sync(&[]);
        assert!(hal.listeners.is_empty(), "as when the watcher stops");
        assert!(hal.watched.is_empty());
    }
}
