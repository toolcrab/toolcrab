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
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertySelector,
    AudioObjectRemovePropertyListener, kAudioDevicePropertyDeviceUID,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioHardwarePropertyProcessObjectList,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::audio::{
    AudioProcess, AudioSnapshot, AudioSource, AudioWatch, MAX_MERGE, MERGE_WINDOW, OnAudioUpdate,
    TapError, VolumeTap,
};

pub(crate) const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

pub(crate) struct MacAudioSource;

impl AudioSource for MacAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        read_processes(&read_process_objects()?)
    }

    fn start_tap(
        &self,
        pids: &[i32],
        gain: f32,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        super::tap::start(pids, gain, super::tap::Kind::Volume, Some(output))
    }

    fn start_meter(&self, pids: &[i32]) -> Result<Box<dyn VolumeTap>, TapError> {
        super::tap::start(pids, 1.0, super::tap::Kind::Meter, None)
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
    // The listeners get a pointer to this sender; it lives until they are all removed below.
    let client = Box::into_raw(Box::new(sender)).cast::<c_void>();
    add_listener(SYSTEM, kAudioHardwarePropertyProcessObjectList, client);
    add_listener(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice, client);
    add_listener(SYSTEM, kAudioHardwarePropertyDefaultInputDevice, client);
    add_listener(SYSTEM, kAudioHardwarePropertyDevices, client);
    let mut watched: HashSet<AudioObjectID> = HashSet::new();
    // The output device whose mute we listen to; it follows the default device.
    let mut mute_device: Option<AudioObjectID> = None;
    let mut mic_device: Option<AudioObjectID> = None;
    let mut volume_device: Option<AudioObjectID> = None;
    loop {
        let output = default_output();
        let device = output.as_ref().map(|(device, _)| *device);
        follow_mute(&mut mute_device, device, super::mute::Side::Output, client);
        follow_volume(&mut volume_device, device, client);
        let input = default_input();
        follow_mute(&mut mic_device, input, super::mute::Side::Input, client);
        let update = read_process_objects().and_then(|objects| {
            sync_process_listeners(&mut watched, &objects, client);
            Ok(AudioSnapshot {
                processes: read_processes(&objects)?,
                default_output: output.map(|(_, uid)| uid),
                output_muted: device
                    .and_then(|device| super::mute::device_mute(device, super::mute::Side::Output)),
                input_muted: input
                    .and_then(|device| super::mute::device_mute(device, super::mute::Side::Input)),
                output_volume: device.and_then(super::volume::device_volume),
                outputs: super::devices::output_devices(),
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
    remove_listener(SYSTEM, kAudioHardwarePropertyProcessObjectList, client);
    remove_listener(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice, client);
    remove_listener(SYSTEM, kAudioHardwarePropertyDefaultInputDevice, client);
    remove_listener(SYSTEM, kAudioHardwarePropertyDevices, client);
    for object in watched {
        remove_listener(object, kAudioProcessPropertyIsRunningOutput, client);
    }
    follow_mute(&mut mute_device, None, super::mute::Side::Output, client);
    follow_mute(&mut mic_device, None, super::mute::Side::Input, client);
    follow_volume(&mut volume_device, None, client);
    // SAFETY: `client` came from `Box::into_raw` above and no listener refers to it any more.
    drop(unsafe { Box::from_raw(client.cast::<mpsc::Sender<()>>()) });
}

/// Listens for playing-state changes of new process objects and stops listening to gone ones.
fn sync_process_listeners(
    watched: &mut HashSet<AudioObjectID>,
    objects: &[AudioObjectID],
    client: *mut c_void,
) {
    let current: HashSet<AudioObjectID> = objects.iter().copied().collect();
    for gone in watched.difference(&current) {
        remove_listener(*gone, kAudioProcessPropertyIsRunningOutput, client);
    }
    for new in current.difference(watched) {
        add_listener(*new, kAudioProcessPropertyIsRunningOutput, client);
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
    // SAFETY: `client` is the sender boxed in `watch_loop`, which outlives every listener.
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

fn add_listener(object: AudioObjectID, selector: AudioObjectPropertySelector, client: *mut c_void) {
    let address = address(selector);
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
    selector: AudioObjectPropertySelector,
    client: *mut c_void,
) {
    let address = address(selector);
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
    client: *mut c_void,
) {
    if *listened == device {
        return;
    }
    if let Some(old) = listened.take() {
        super::volume::stop_listening(old, client);
    }
    if let Some(new) = device {
        super::volume::listen(new, client);
    }
    *listened = device;
}

/// The default input device, if there is one.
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
pub(crate) fn process_object(pid: i32) -> Option<AudioObjectID> {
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
    let address = address(selector);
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
                pid,
                bundle_id: read_string(object, kAudioProcessPropertyBundleID),
                name: super::owner::process_name(pid),
                is_playing: read_value::<u32>(object, kAudioProcessPropertyIsRunningOutput)
                    .unwrap_or(0)
                    != 0,
            })
        })
        .collect())
}
