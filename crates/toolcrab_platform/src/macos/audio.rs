//! Audio processes from the Core Audio HAL (`objc2-core-audio`). Reading them taps nothing, so it
//! needs no audio-capture permission.
//!
//! Threading: the HAL calls our listener functions on its own internal threads, at any time.
//! Those functions do nothing but send an empty message into a channel. One watcher thread of
//! ours waits on that channel, merges a burst of messages into one, then does the HAL reads of a
//! snapshot and hands the result to the caller.

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertyScope,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener, AudioObjectSetPropertyData,
    kAudioDevicePropertyDeviceUID, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioHardwarePropertyTranslateUIDToDevice, kAudioHardwareUnknownPropertyError,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioObjectUnknown,
    kAudioProcessPropertyBundleID, kAudioProcessPropertyDevices, kAudioProcessPropertyIsRunning,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::audio::{
    AudioProcess, AudioSnapshot, AudioSource, AudioWatch, DefaultDevice, DeviceControl, MAX_MERGE,
    MERGE_WINDOW, OnAudioUpdate, TapError, TapGain, VolumeTap, control_of, find_step,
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
        let objects: Vec<AudioObjectID> = pids
            .iter()
            .filter_map(|&pid| process_object(pid).ok()?)
            .collect();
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
        super::volume::device_volume_db(side.device().ok()??, side)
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
    let mut mute_device: Option<AudioObjectID> = None;
    let mut mic_device: Option<AudioObjectID> = None;
    let mut volume_device: Option<AudioObjectID> = None;
    let mut mic_volume_device: Option<AudioObjectID> = None;
    loop {
        let output = default_output();
        let found_output = output
            .clone()
            .map(|device| device.map(|(object, _)| object));
        let device = found_output.as_ref().ok().copied().flatten();
        follow_mute(&mut mute_device, device, super::mute::Side::Output, client);
        follow_volume(
            &mut volume_device,
            device,
            super::mute::Side::Output,
            client,
        );
        let found_input = default_device(crate::AudioSide::Input);
        let input = found_input.as_ref().ok().copied().flatten();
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
                default_output: named(output),
                output_muted: control_of(&found_output, |&device| {
                    super::mute::device_mute(device, super::mute::Side::Output)
                }),
                input_muted: control_of(&found_input, |&device| {
                    super::mute::device_mute(device, super::mute::Side::Input)
                }),
                output_volume: control_of(&found_output, |&device| {
                    super::volume::device_volume(device, super::mute::Side::Output)
                }),
                input_volume: control_of(&found_input, |&device| {
                    super::volume::device_volume(device, super::mute::Side::Input)
                }),
                outputs: super::devices::output_devices(),
                default_input: named(with_uid(crate::AudioSide::Input, found_input, read_uid)),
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
        return Err(unread(status, what));
    }
    Ok(())
}

fn unread(status: i32, what: &str) -> anyhow::Error {
    anyhow!("Core Audio could not read {what} (error {status})")
}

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

/// Moves the volume listener of `side` to `device` (the default device now) when it changed.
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

fn mute_side(side: crate::AudioSide) -> super::mute::Side {
    match side {
        crate::AudioSide::Output => super::mute::Side::Output,
        crate::AudioSide::Input => super::mute::Side::Input,
    }
}

/// The object (a device or a process) a lookup `answered` with, or its error code; `None` only
/// when it answered without an error that there is none (`kAudioObjectUnknown`).
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
fn object_in(
    step: &'static str,
    answered: Result<AudioObjectID, i32>,
) -> Result<Option<AudioObjectID>, TapError> {
    answered
        .map(|object| (object != kAudioObjectUnknown).then_some(object))
        .map_err(|status| TapError::Failed { step, status })
}

/// Whether a property can be set, from a call that writes the answer and returns a status.
pub(crate) fn settable(ask: impl FnOnce(&mut u8) -> i32) -> Result<bool, i32> {
    let mut settable = 0;
    match ask(&mut settable) {
        0 => Ok(settable != 0),
        status => Err(status),
    }
}

/// `control` of a device from what the HAL `answered`; `None` when the device does not have it.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
pub(crate) fn control_in<T>(
    control: DeviceControl,
    answered: Result<Option<T>, i32>,
) -> Result<Option<T>, TapError> {
    control.found(kAudioHardwareUnknownPropertyError, answered)
}

/// The first of several properties for one control that is there; when none is, the first lookup
/// that failed.
pub(crate) fn first_control<T>(
    lookups: impl IntoIterator<Item = Result<Option<T>, TapError>>,
) -> Result<Option<T>, TapError> {
    let mut none_there = Ok(None);
    for found in lookups {
        match found {
            Ok(Some(control)) => return Ok(Some(control)),
            Err(error) if none_there.is_ok() => none_there = Err(error),
            _ => {}
        }
    }
    none_there
}

/// The default device of `side`; `None` when the system has none.
pub(crate) fn default_device(side: crate::AudioSide) -> Result<Option<AudioObjectID>, TapError> {
    let selector = match side {
        crate::AudioSide::Output => kAudioHardwarePropertyDefaultOutputDevice,
        crate::AudioSide::Input => kAudioHardwarePropertyDefaultInputDevice,
    };
    object_in(
        find_step(side),
        property(SYSTEM, selector, kAudioObjectPropertyScopeGlobal),
    )
}

/// The default output device and its unique id; `None` when the system has none.
pub(crate) fn default_output() -> Result<Option<(AudioObjectID, String)>, TapError> {
    let side = crate::AudioSide::Output;
    with_uid(side, default_device(side), read_uid)
}

fn read_uid(device: AudioObjectID) -> Result<String, i32> {
    string_property(device, kAudioDevicePropertyDeviceUID)
}

/// The default device of a side as a snapshot names it, from its lookup.
fn named(found: Result<Option<(AudioObjectID, String)>, TapError>) -> DefaultDevice {
    found.map(|device| device.map(|(_, uid)| uid)).into()
}

/// The default device of `side` that was `found`, with the unique id that `uid_of` reads.
fn with_uid(
    side: crate::AudioSide,
    found: Result<Option<AudioObjectID>, TapError>,
    uid_of: impl FnOnce(AudioObjectID) -> Result<String, i32>,
) -> Result<Option<(AudioObjectID, String)>, TapError> {
    let Some(device) = found? else {
        return Ok(None);
    };
    match uid_of(device) {
        Ok(uid) => Ok(Some((device, uid))),
        Err(status) => Err(TapError::Failed {
            step: find_step(side),
            status,
        }),
    }
}

/// The device object with `uid`; `None` when it is not connected.
pub(crate) fn device_of(uid: &str) -> Result<Option<AudioObjectID>, TapError> {
    let uid = CFString::from_str(uid);
    let uid: *const CFString = &*uid;
    object_in(
        "find the chosen audio device",
        translate(kAudioHardwarePropertyTranslateUIDToDevice, &uid),
    )
}

/// The audio object of the process `pid`; `None` when it has none.
fn process_object(pid: crate::Pid) -> Result<Option<AudioObjectID>, TapError> {
    let Ok(pid) = i32::try_from(pid) else {
        return Ok(None);
    };
    object_in(
        "find the app's audio processes",
        translate(kAudioHardwarePropertyTranslatePIDToProcessObject, &pid),
    )
}

/// The audio objects of the processes `pids` for a tap on them.
pub(crate) fn process_objects(pids: &[crate::Pid]) -> Result<Vec<AudioObjectID>, TapError> {
    processes_there(pids.iter().map(|&pid| process_object(pid)))
}

/// The process objects the lookups `answered` with; [`TapError::ProcessesGone`] only when each
/// of them answered that there is none, and the first error when one failed.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
fn processes_there(
    answered: impl Iterator<Item = Result<Option<AudioObjectID>, TapError>>,
) -> Result<Vec<AudioObjectID>, TapError> {
    let objects: Vec<AudioObjectID> = answered
        .filter_map(Result::transpose)
        .collect::<Result<_, _>>()?;
    if objects.is_empty() {
        return Err(TapError::ProcessesGone);
    }
    Ok(objects)
}

/// The object the system property `selector` gives for `qualifier`, or the HAL's error code.
fn translate<Q>(
    selector: AudioObjectPropertySelector,
    qualifier: &Q,
) -> Result<AudioObjectID, i32> {
    let address = address(selector);
    let mut object = kAudioObjectUnknown;
    let mut size = size_of::<AudioObjectID>() as u32;
    // SAFETY: the qualifier is readable for its size, and `object` a writable buffer of `size`
    // bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&address),
            size_of::<Q>() as u32,
            std::ptr::from_ref(qualifier).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    if status == 0 { Ok(object) } else { Err(status) }
}

/// A property value of a plain type such as `i32` or `u32`.
pub(crate) fn read_value<T: Copy + Default>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Result<T> {
    read_scoped(object, selector, kAudioObjectPropertyScopeGlobal)
}

/// [`read_value`] in `scope` (input or output, for a device property that differs by side).
pub(crate) fn read_scoped<T: Copy + Default>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Result<T> {
    property(object, selector, scope).map_err(|status| unread(status, "a property"))
}

/// [`read_scoped`] with the HAL's error code.
pub(crate) fn property<T: Copy + Default>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Result<T, i32> {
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
    if status == 0 { Ok(value) } else { Err(status) }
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
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    Ok(ids)
}

/// A string property (the HAL hands out a retained `CFString`).
pub(crate) fn read_string(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Option<String> {
    string_property(object, selector).ok()
}

/// [`read_string`] with the HAL's error code (0: it answered with no text).
fn string_property(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Result<String, i32> {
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
    let value = NonNull::new(value.cast_mut())
        .filter(|_| status == 0)
        .ok_or(status)?;
    // SAFETY: the HAL returned a +1 reference that we now own and release on drop.
    let string = unsafe { CFRetained::from_raw(value) };
    Some(string.to_string())
        .filter(|text| !text.is_empty())
        .ok_or(status)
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
    use objc2_core_audio::{
        kAudioHardwareBadDeviceError, kAudioHardwareBadObjectError, kAudioHardwareNotRunningError,
        kAudioHardwareUnspecifiedError, kAudioObjectPropertyScopeInput,
    };

    use super::*;
    use crate::audio::{ControlState, device_there, output_there};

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

    /// The HAL's codes for "not running", "unspecified", "bad object" and "bad device", then -1.
    const ERRORS: [i32; 5] = [
        kAudioHardwareNotRunningError,
        kAudioHardwareUnspecifiedError,
        kAudioHardwareBadObjectError,
        kAudioHardwareBadDeviceError,
        -1,
    ];

    #[test]
    fn a_device_is_missing_only_when_the_system_answers_without_an_error() {
        let step = "find a device";
        assert_eq!(object_in(step, Ok(kAudioObjectUnknown)), Ok(None));
        for device in [1, 77, AudioObjectID::MAX] {
            assert_eq!(object_in(step, Ok(device)), Ok(Some(device)));
        }
        for status in ERRORS {
            let failed = TapError::Failed { step, status };
            assert_eq!(object_in(step, Err(status)), Err(failed));
        }
    }

    #[test]
    fn a_change_and_a_tap_say_no_device_only_when_there_is_none() {
        use crate::AudioSide::{Input, Output};
        const FIND_OUTPUT: &str = "find the default output device";
        for (side, word) in [(Output, "output"), (Input, "input")] {
            let told = |answered| {
                device_there(side, object_in(FIND_OUTPUT, answered))
                    .unwrap_err()
                    .to_string()
            };
            assert_eq!(told(Ok(0)), format!("there is no audio {word} device"));
            for status in ERRORS {
                assert_eq!(
                    told(Err(status)),
                    format!("the audio system could not {FIND_OUTPUT} (error 0x{status:08x})")
                );
            }
        }
        let tap = |answered| output_there(object_in(FIND_OUTPUT, answered));
        assert_eq!(tap(Ok(0)), Err(TapError::NoOutputDevice));
        for status in ERRORS {
            let step = FIND_OUTPUT;
            assert_eq!(tap(Err(status)), Err(TapError::Failed { step, status }));
        }
    }

    #[test]
    fn a_control_is_absent_only_when_the_hal_does_not_know_it_or_cannot_set_it() {
        for control in [
            DeviceControl::Mute,
            DeviceControl::Volume,
            DeviceControl::Balance,
        ] {
            let look = |status, can_set| {
                let answered = settable(|answer| {
                    *answer = can_set;
                    status
                });
                control_in(control, answered.map(|settable| settable.then_some(7)))
            };
            assert_eq!(look(0, 1), Ok(Some(7)));
            assert_eq!(look(0, 0), Ok(None));
            for can_set in [0, 1] {
                assert_eq!(look(kAudioHardwareUnknownPropertyError, can_set), Ok(None));
                for status in ERRORS {
                    let kept = look(status, can_set).unwrap_err();
                    assert!(
                        matches!(kept, TapError::Failed { status: kept, .. } if kept == status),
                        "{kept:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_snapshot_says_no_control_only_when_the_system_answered_that() {
        let mute = DeviceControl::Mute;
        let read = |answered: Result<Option<bool>, i32>| {
            control_of(&Ok(Some(7)), |&device| {
                assert_eq!(device, 7);
                control_in(mute, answered)
            })
        };
        assert_eq!(read(Ok(Some(true))), ControlState::Present(true));
        assert_eq!(read(Ok(Some(false))), ControlState::Present(false));
        assert_eq!(read(Ok(None)), ControlState::Absent);
        assert_eq!(
            read(Err(kAudioHardwareUnknownPropertyError)),
            ControlState::Absent
        );
        for status in ERRORS {
            assert_eq!(read(Err(status)), ControlState::Failed(mute.failed(status)));
        }

        let unasked =
            |_: &AudioObjectID| -> Result<Option<bool>, TapError> { panic!("no device to ask") };
        assert_eq!(control_of(&Ok(None), unasked), ControlState::Absent);
        for status in ERRORS {
            let step = find_step(crate::AudioSide::Output);
            let lookup = TapError::Failed { step, status };
            assert_eq!(
                control_of(&Err(lookup.clone()), unasked),
                ControlState::Failed(lookup)
            );
        }
    }

    #[test]
    fn a_snapshot_of_a_device_that_went_away_does_not_say_it_has_no_controls() {
        use crate::macos::{mute::device_mute, volume::device_volume};
        for side in [
            crate::macos::MuteSide::Output,
            crate::macos::MuteSide::Input,
        ] {
            let gone = Ok(Some(AudioObjectID::MAX));
            let status = kAudioHardwareBadObjectError;
            assert_eq!(
                control_of(&gone, |&device| device_mute(device, side)),
                ControlState::Failed(DeviceControl::Mute.failed(status))
            );
            assert_eq!(
                control_of(&gone, |&device| device_volume(device, side)),
                ControlState::Failed(DeviceControl::Volume.failed(status))
            );
        }
    }

    #[test]
    fn a_control_with_two_properties_is_absent_only_when_neither_lookup_failed() {
        let step = "look";
        let failed = |status| Err(TapError::Failed { step, status });
        let none = || Ok(None);
        assert_eq!(first_control([Ok(Some(1)), Ok(Some(2))]), Ok(Some(1)));
        assert_eq!(first_control([none(), Ok(Some(2))]), Ok(Some(2)));
        assert_eq!(first_control([failed(5), Ok(Some(2))]), Ok(Some(2)));
        assert_eq!(first_control::<u32>([none(), none()]), Ok(None));
        assert_eq!(first_control::<u32>([failed(5), none()]), failed(5));
        assert_eq!(first_control::<u32>([none(), failed(6)]), failed(6));
        assert_eq!(first_control::<u32>([failed(5), failed(6)]), failed(5));
    }

    #[test]
    fn a_default_device_whose_id_cannot_be_read_is_an_error_not_a_missing_device() {
        use crate::AudioSide::{Input, Output};
        for (side, step) in [
            (Output, "find the default output device"),
            (Input, "find the default input device"),
        ] {
            let uid = |_| Ok("speakers".to_string());
            assert_eq!(
                with_uid(side, Ok(Some(7)), uid),
                Ok(Some((7, "speakers".to_string())))
            );
            let unasked = |_| -> Result<String, i32> { panic!("no device to ask") };
            assert_eq!(with_uid(side, Ok(None), unasked), Ok(None));
            let lookup = TapError::Failed { step, status: -1 };
            assert_eq!(with_uid(side, Err(lookup.clone()), unasked), Err(lookup));
            for status in ERRORS.into_iter().chain([0]) {
                assert_eq!(
                    with_uid(side, Ok(Some(7)), |_| Err(status)),
                    Err(TapError::Failed { step, status })
                );
            }
        }
    }

    #[test]
    fn a_snapshot_has_no_default_device_only_when_the_system_answers_with_none() {
        use crate::AudioSide::{Input, Output};
        for side in [Output, Input] {
            let step = find_step(side);
            let told = |answered| {
                named(with_uid(side, object_in(step, answered), |_| {
                    Ok("device".to_string())
                }))
            };
            assert_eq!(told(Ok(7)), DefaultDevice::Present("device".into()));
            assert_eq!(told(Ok(kAudioObjectUnknown)), DefaultDevice::Missing);
            for status in ERRORS {
                let failed = DefaultDevice::Failed(TapError::Failed { step, status });
                assert_eq!(told(Err(status)), failed);
                let nameless = named(with_uid(side, Ok(Some(7)), |_| Err(status)));
                assert_eq!(nameless, failed, "a device whose id cannot be read");
            }
        }
    }

    #[test]
    fn an_apps_processes_are_gone_only_when_the_system_answers_without_an_error() {
        let step = "find the app's audio processes";
        let there = |answers: &[Result<AudioObjectID, i32>]| {
            processes_there(answers.iter().map(|&answered| object_in(step, answered)))
        };
        let gone = Ok(kAudioObjectUnknown);
        assert_eq!(there(&[]), Err(TapError::ProcessesGone));
        assert_eq!(there(&[gone]), Err(TapError::ProcessesGone));
        assert_eq!(there(&[gone, gone]), Err(TapError::ProcessesGone));
        assert_eq!(there(&[Ok(7)]), Ok(vec![7]));
        assert_eq!(there(&[gone, Ok(7), gone, Ok(9)]), Ok(vec![7, 9]));
        for status in ERRORS {
            let failed = Err(TapError::Failed { step, status });
            assert_eq!(there(&[Err(status)]), failed);
            assert_eq!(there(&[gone, Err(status)]), failed);
            assert_eq!(there(&[Ok(7), Err(status)]), failed, "a part of the app");
        }
        assert_eq!(there(&[Err(-1), Err(-2)]), there(&[Err(-1)]), "the first");
    }

    #[test]
    fn a_process_the_system_does_not_know_is_gone() {
        for pid in [crate::Pid(u32::MAX), crate::Pid(i32::MAX as u32)] {
            assert_eq!(process_object(pid), Ok(None), "{pid:?}");
            assert_eq!(process_objects(&[pid]), Err(TapError::ProcessesGone));
        }
    }

    #[test]
    fn reading_a_missing_object_gives_the_systems_code() {
        let gone = AudioObjectID::MAX;
        let scope = kAudioObjectPropertyScopeGlobal;
        assert_eq!(
            property::<u32>(gone, kAudioDevicePropertyDeviceUID, scope),
            Err(kAudioHardwareBadObjectError)
        );
        assert_eq!(
            string_property(gone, kAudioDevicePropertyDeviceUID),
            Err(kAudioHardwareBadObjectError)
        );
        assert_eq!(read_string(gone, kAudioDevicePropertyDeviceUID), None);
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
