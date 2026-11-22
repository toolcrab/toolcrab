//! Sound through the Core Audio APIs: the endpoints from `IMMDeviceEnumerator`, volume, mute
//! and balance from `IAudioEndpointVolume`, the processes from each render endpoint's sessions,
//! and the default device through the undocumented `IPolicyConfig`. One worker thread in the
//! multithreaded apartment owns every COM object; the `AudioSource` methods send it jobs and
//! wait for the answer, and the change callbacks (on COM threads) only send it a token. Per-app
//! volume, meters and levels are not here yet. Nothing runs in a test build. The rules live in
//! `audio_model`.

use std::ffi::c_void;
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ::windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use ::windows::Win32::Foundation::PROPERTYKEY;
use ::windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use ::windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    PKEY_AudioEndpoint_FormFactor, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use ::windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantClear, PropVariantToStringAlloc, PropVariantToUInt32,
};
use ::windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use ::windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use ::windows::core::{GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PWSTR};
use anyhow::{Context, Result, anyhow, bail, ensure};

use super::audio_model::{self as model, DeviceRecord, SessionRecord};
use super::imaging::Com;
use crate::audio::{
    AudioProcess, AudioSide, AudioSnapshot, AudioSource, AudioWatch, OnAudioUpdate, TapError,
    VolumeTap,
};
use crate::{Support, Unsupported};

/// The key of the text that says what is missing while per-app volume is not built.
const LIMIT: &str = "platform.limited.app_volume";
/// How long a caller waits for the worker's answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// While watching, the snapshot is also read this often: it catches sessions starting and
/// ending, which send no notification here.
const POLL: Duration = Duration::from_secs(3);

/// The output, the input and the mixer: always there, but never in a test build (this crate's
/// tests or feature `test-support`), so no test reads or changes the user's sound.
pub(crate) fn support() -> Support {
    if cfg!(any(test, feature = "test-support")) {
        Support::Absent
    } else {
        Support::Limited(LIMIT)
    }
}

/// The input devices and choosing the default one: whenever the sound system is reached.
pub(crate) fn choice_support() -> Support {
    if support().usable() {
        Support::Available
    } else {
        Support::Absent
    }
}

fn usable() -> bool {
    crate::capabilities().per_app_volume.usable()
}

pub(crate) fn source() -> Result<Box<dyn AudioSource>> {
    if !usable() {
        return Err(Unsupported("audio").into());
    }
    worker()?;
    Ok(Box::new(WindowsAudioSource))
}

/// The mute of the default device of `side`; `None` without a device or a mute control.
pub(crate) fn current_mute(side: AudioSide) -> Option<bool> {
    if !usable() {
        return None;
    }
    ask(move |state| state.default_volume(side).map(|volume| mute_of(&volume)))
        .ok()
        .flatten()
}

// Undocumented (Windows 7 and later; as EarTrumpet and SoundSwitch use it): the class and the
// interface ids, and the vtable order after `IUnknown`.
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
/// GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat, GetProcessingPeriod,
/// SetProcessingPeriod, GetShareMode, SetShareMode, GetPropertyValue, SetPropertyValue.
const SLOTS_BEFORE_SET_DEFAULT: usize = 10;

/// `IPolicyConfig`'s vtable: only `SetDefaultEndpoint` is called, so the slots before it are
/// opaque and only their count matters; `SetEndpointVisibility` after it is never reached.
#[repr(C)]
struct PolicyConfigVtbl {
    base: IUnknown_Vtbl,
    before: [*const c_void; SLOTS_BEFORE_SET_DEFAULT],
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}

/// Makes `id` the default endpoint for every role, as the Sound settings do.
fn set_default_endpoint(id: &str) -> Result<()> {
    // SAFETY: plain values; COM is initialised on the worker thread.
    let client: IUnknown = unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }
        .context("the system's audio policy is not available")?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: `raw` receives an AddRef'ed `IPolicyConfig` pointer on success.
    unsafe { client.query(&POLICY_CONFIG, &mut raw) }
        .ok()
        .context("the system's audio policy does not offer choosing the default device")?;
    // SAFETY: `raw` is a live COM object; taking it releases it once when dropped.
    let policy = unsafe { IUnknown::from_raw(raw) };
    let id = HSTRING::from(id);
    for role in [eConsole, eMultimedia, eCommunications] {
        // SAFETY: the object's vtable has the `PolicyConfigVtbl` layout (an undocumented
        // interface, see above); `id` is NUL-terminated and outlives the call.
        let result = unsafe {
            let vtable = *(raw as *const *const PolicyConfigVtbl);
            ((*vtable).set_default_endpoint)(policy.as_raw(), PCWSTR(id.as_ptr()), role)
        };
        result
            .ok()
            .with_context(|| format!("could not make the device the default (role {})", role.0))?;
    }
    Ok(())
}

type Job = Box<dyn FnOnce(&mut State) + Send>;

enum Message {
    Job(Job),
    /// Something changed (from a COM callback).
    Changed,
}

/// The worker's queue, started at the first use.
fn worker() -> Result<&'static mpsc::Sender<Message>> {
    static WORKER: OnceLock<Result<mpsc::Sender<Message>, String>> = OnceLock::new();
    WORKER
        .get_or_init(start_worker)
        .as_ref()
        .map_err(|error| anyhow!("{error}"))
}

fn start_worker() -> Result<mpsc::Sender<Message>, String> {
    let (sender, messages) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    let events = sender.clone();
    thread::Builder::new()
        .name("toolcrab-audio-com".into())
        .spawn(move || {
            let com = match Com::init() {
                Ok(com) => com,
                Err(error) => {
                    let _ = ready.send(Err(format!("{error:#}")));
                    return;
                }
            };
            // SAFETY: plain values; COM is initialised on this thread.
            let enumerator: ::windows::core::Result<IMMDeviceEnumerator> =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) };
            match enumerator {
                Ok(enumerator) => {
                    let _ = ready.send(Ok(()));
                    run(State::new(enumerator, events), &messages);
                }
                Err(error) => {
                    let _ = ready.send(Err(format!("the audio devices cannot be read: {error}")));
                }
            }
            drop(com);
        })
        .map_err(|error| format!("cannot start the audio thread: {error}"))?;
    started
        .recv()
        .map_err(|_| "the audio thread ended at start".to_string())??;
    Ok(sender)
}

/// Runs `job` on the worker and returns its answer.
fn ask<T: Send + 'static>(job: impl FnOnce(&mut State) -> Result<T> + Send + 'static) -> Result<T> {
    let (reply, answer) = mpsc::channel();
    worker()?
        .send(Message::Job(Box::new(move |state| {
            let _ = reply.send(job(state));
        })))
        .map_err(|_| anyhow!("the audio thread has ended"))?;
    answer
        .recv_timeout(ANSWER_TIMEOUT)
        .map_err(|_| anyhow!("the audio system did not answer in time"))?
}

fn run(mut state: State, messages: &mpsc::Receiver<Message>) {
    // The first and the last notification of the burst not pushed yet.
    let mut burst: Option<(Instant, Instant)> = None;
    let mut next_poll = Instant::now() + POLL;
    loop {
        let message = if state.watchers.is_empty() {
            messages
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            let due = burst.map_or(next_poll, |(first, last)| {
                model::burst_deadline(first, last).min(next_poll)
            });
            messages.recv_timeout(due.saturating_duration_since(Instant::now()))
        };
        match message {
            Ok(Message::Job(job)) => job(&mut state),
            Ok(Message::Changed) => {
                let now = Instant::now();
                burst = Some((burst.map_or(now, |(first, _)| first), now));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                burst = None;
                next_poll = Instant::now() + POLL;
                state.publish();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Every COM object, on the worker thread only.
struct State {
    enumerator: IMMDeviceEnumerator,
    events: mpsc::Sender<Message>,
    watchers: Vec<(u64, OnAudioUpdate)>,
    next_watch: u64,
    listening: Option<Listening>,
    /// The snapshot pushed last, so an unchanged one is not pushed again.
    last: Option<AudioSnapshot>,
}

impl State {
    fn new(enumerator: IMMDeviceEnumerator, events: mpsc::Sender<Message>) -> Self {
        Self {
            enumerator,
            events,
            watchers: Vec::new(),
            next_watch: 0,
            listening: None,
            last: None,
        }
    }

    fn default_device(&self, side: AudioSide) -> Result<IMMDevice> {
        // SAFETY: plain values.
        unsafe {
            self.enumerator
                .GetDefaultAudioEndpoint(flow(side), eConsole)
        }
        .map_err(|_| anyhow!("there is no audio {} device", side_word(side)))
    }

    fn default_volume(&self, side: AudioSide) -> Result<IAudioEndpointVolume> {
        endpoint_volume(&self.default_device(side)?)
            .with_context(|| format!("this {} device has no volume control", side_word(side)))
    }

    fn records(&self, side: AudioSide) -> Result<Vec<DeviceRecord>> {
        let default = self.default_device(side).ok().as_ref().and_then(device_id);
        let mut records = Vec::new();
        for device in self.active(flow(side))? {
            let Some(id) = device_id(&device) else {
                continue;
            };
            let is_default = default.as_deref() == Some(id.as_str());
            let volume = is_default.then(|| endpoint_volume(&device).ok()).flatten();
            // SAFETY: plain values.
            let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok();
            records.push(DeviceRecord {
                id,
                name: store
                    .as_ref()
                    .and_then(|store| property(store, &PKEY_Device_FriendlyName, text_of))
                    .filter(|name| !name.is_empty()),
                form_factor: store
                    .as_ref()
                    .and_then(|store| property(store, &PKEY_AudioEndpoint_FormFactor, number_of)),
                is_default,
                // SAFETY: a live endpoint volume.
                volume: volume
                    .as_ref()
                    .and_then(|volume| unsafe { volume.GetMasterVolumeLevelScalar() }.ok()),
                muted: volume.as_ref().and_then(mute_of),
            });
        }
        Ok(records)
    }

    /// The active endpoints of `flow`.
    fn active(&self, flow: EDataFlow) -> Result<Vec<IMMDevice>> {
        // SAFETY: plain values.
        let collection = unsafe {
            self.enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
        }
        .context("the audio devices cannot be listed")?;
        // SAFETY: a live collection; each index is below its count.
        let count = unsafe { collection.GetCount() }?;
        Ok((0..count)
            .filter_map(|index| unsafe { collection.Item(index) }.ok())
            .collect())
    }

    fn processes(&self) -> Result<Vec<AudioProcess>> {
        let mut sessions = Vec::new();
        for device in self.active(eRender)? {
            // SAFETY: plain values; a missing session manager leaves the endpoint out.
            let Ok(manager) =
                (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
            else {
                continue;
            };
            // SAFETY: a live session manager.
            let Ok(list) = (unsafe { manager.GetSessionEnumerator() }) else {
                continue;
            };
            // SAFETY: a live enumerator; each index is below its count.
            let count = unsafe { list.GetCount() }.unwrap_or(0);
            for index in 0..count {
                let Some(session) = (unsafe { list.GetSession(index) })
                    .ok()
                    .and_then(|session| session.cast::<IAudioSessionControl2>().ok())
                else {
                    continue;
                };
                // SAFETY: a live session control.
                let (Ok(pid), Ok(state)) = (unsafe { session.GetProcessId() }, unsafe {
                    session.GetState()
                }) else {
                    continue;
                };
                sessions.push(SessionRecord {
                    pid,
                    state: state.0,
                });
            }
        }
        Ok(model::processes(&sessions, process_name))
    }

    fn snapshot(&self) -> Result<AudioSnapshot> {
        Ok(model::snapshot(
            &self.records(AudioSide::Output)?,
            &self.records(AudioSide::Input)?,
            self.processes()?,
        ))
    }

    fn watch(&mut self, on_update: OnAudioUpdate) -> u64 {
        if self.listening.is_none() {
            self.listening = Listening::start(&self.enumerator, &self.events);
        }
        let update = self.snapshot();
        if let Ok(snapshot) = &update {
            self.follow(snapshot);
        }
        on_update(copy(&update));
        self.next_watch += 1;
        self.watchers.push((self.next_watch, on_update));
        self.next_watch
    }

    fn unwatch(&mut self, id: u64) {
        self.watchers.retain(|(watch, _)| *watch != id);
        if self.watchers.is_empty() {
            self.listening = None;
            self.last = None;
        }
    }

    /// Pushes the snapshot to every watcher when it changed.
    fn publish(&mut self) {
        let update = self.snapshot();
        match &update {
            Ok(snapshot) => {
                self.follow(snapshot);
                if self.last.as_ref() == Some(snapshot) {
                    return;
                }
                self.last = Some(snapshot.clone());
            }
            Err(_) => self.last = None,
        }
        for (_, on_update) in &self.watchers {
            on_update(copy(&update));
        }
    }

    /// Listens to the volume and mute of the default devices `snapshot` names.
    fn follow(&mut self, snapshot: &AudioSnapshot) {
        let Some(listening) = &mut self.listening else {
            return;
        };
        let wanted = [&snapshot.default_output, &snapshot.default_input];
        for (followed, wanted) in listening.volumes.iter_mut().zip(wanted) {
            if followed.as_ref().map(|followed| &followed.id) != wanted.as_ref() {
                *followed = wanted
                    .as_ref()
                    .and_then(|id| Followed::start(&self.enumerator, id, &self.events));
            }
        }
    }

    fn set_default(&self, side: AudioSide, uid: &str) -> Result<()> {
        let known = self
            .active(flow(side))?
            .iter()
            .any(|device| device_id(device).as_deref() == Some(uid));
        ensure!(known, "there is no audio {} device {uid}", side_word(side));
        set_default_endpoint(uid)
    }

    fn set_mute(&self, side: AudioSide, muted: bool) -> Result<()> {
        let volume = self.default_volume(side)?;
        // SAFETY: a live endpoint volume; no event context.
        unsafe { volume.SetMute(muted, std::ptr::null()) }
            .with_context(|| format!("could not change the {} mute", side_word(side)))
    }

    fn set_volume(&self, side: AudioSide, level: f32) -> Result<()> {
        let volume = self.default_volume(side)?;
        // SAFETY: a live endpoint volume; no event context.
        unsafe { volume.SetMasterVolumeLevelScalar(crate::clamp_volume(level), std::ptr::null()) }
            .with_context(|| format!("could not change the {} volume", side_word(side)))
    }

    /// The default output's channel scalars; `None` without a device.
    fn output_channels(&self) -> Result<Option<(IAudioEndpointVolume, Vec<f32>)>> {
        let Ok(device) = self.default_device(AudioSide::Output) else {
            return Ok(None);
        };
        let volume = endpoint_volume(&device)?;
        // SAFETY: a live endpoint volume; each channel is below its count.
        let count = unsafe { volume.GetChannelCount() }?;
        let channels = (0..count)
            .map(|channel| unsafe { volume.GetChannelVolumeLevelScalar(channel) })
            .collect::<::windows::core::Result<Vec<f32>>>()
            .context("the channel volumes cannot be read")?;
        Ok(Some((volume, channels)))
    }

    fn balance(&self) -> Result<Option<f32>> {
        Ok(self
            .output_channels()?
            .and_then(|(_, channels)| model::balance(&channels)))
    }

    fn set_balance(&self, balance: f32) -> Result<()> {
        let Some((volume, channels)) = self.output_channels()? else {
            bail!("there is no audio output device");
        };
        let Some(levels) = model::with_balance(&channels, balance) else {
            bail!("this output device has no balance control");
        };
        for (channel, (level, now)) in levels.into_iter().zip(channels).enumerate() {
            if level != now {
                // SAFETY: a live endpoint volume; the channel is below its count.
                unsafe {
                    volume.SetChannelVolumeLevelScalar(channel as u32, level, std::ptr::null())
                }
                .context("could not change the balance")?;
            }
        }
        Ok(())
    }
}

/// One more copy of a snapshot result (an error keeps its text).
fn copy(update: &Result<AudioSnapshot>) -> Result<AudioSnapshot> {
    match update {
        Ok(snapshot) => Ok(snapshot.clone()),
        Err(error) => Err(anyhow!("{error:#}")),
    }
}

fn flow(side: AudioSide) -> EDataFlow {
    match side {
        AudioSide::Output => eRender,
        AudioSide::Input => eCapture,
    }
}

fn side_word(side: AudioSide) -> &'static str {
    match side {
        AudioSide::Output => "output",
        AudioSide::Input => "input",
    }
}

fn endpoint_volume(device: &IMMDevice) -> Result<IAudioEndpointVolume> {
    // SAFETY: plain values.
    Ok(unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }?)
}

fn mute_of(volume: &IAudioEndpointVolume) -> Option<bool> {
    // SAFETY: a live endpoint volume.
    unsafe { volume.GetMute() }
        .ok()
        .map(|muted| muted.as_bool())
}

fn device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: a live device; the string it returns is taken (and freed) at once.
    take(unsafe { device.GetId() }.ok()?)
}

/// The text of a string the COM allocator gave; it is freed.
fn take(text: PWSTR) -> Option<String> {
    // SAFETY: a NUL-terminated string from the COM allocator, read once and then freed once.
    unsafe {
        let read = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const c_void));
        read
    }
}

/// Property `key` of `store`, read by `read`; `None` when it is missing or of another type.
fn property<T>(
    store: &IPropertyStore,
    key: &PROPERTYKEY,
    read: fn(&PROPVARIANT) -> Option<T>,
) -> Option<T> {
    // SAFETY: the key outlives the call.
    let mut value = unsafe { store.GetValue(key) }.ok()?;
    let read = read(&value);
    // SAFETY: the value is this call's and cleared once.
    let _ = unsafe { PropVariantClear(&mut value) };
    read
}

fn text_of(value: &PROPVARIANT) -> Option<String> {
    // SAFETY: a live value; the string it returns is taken (and freed) at once.
    take(unsafe { PropVariantToStringAlloc(value) }.ok()?)
}

fn number_of(value: &PROPVARIANT) -> Option<u32> {
    // SAFETY: a live value.
    unsafe { PropVariantToUInt32(value) }.ok()
}

/// The exe name of process `pid`, for a fallback label.
fn process_name(pid: u32) -> Option<String> {
    let path = super::apps::exe_path(pid)?;
    std::path::Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

/// The registered device notifications, and the volume callbacks of the default output and
/// input; dropping it unregisters them.
struct Listening {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
    volumes: [Option<Followed>; 2],
}

impl Listening {
    fn start(enumerator: &IMMDeviceEnumerator, events: &mpsc::Sender<Message>) -> Option<Self> {
        let client: IMMNotificationClient = DeviceEvents(events.clone()).into();
        // SAFETY: a live enumerator and callback object.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.ok()?;
        Some(Self {
            enumerator: enumerator.clone(),
            client,
            volumes: [None, None],
        })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.volumes = [None, None];
        // SAFETY: unregisters the callback `start` registered.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

/// A volume callback registered on one endpoint.
struct Followed {
    id: String,
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Followed {
    fn start(
        enumerator: &IMMDeviceEnumerator,
        id: &str,
        events: &mpsc::Sender<Message>,
    ) -> Option<Self> {
        // SAFETY: the id is NUL-terminated and outlives the call.
        let device = unsafe { enumerator.GetDevice(&HSTRING::from(id)) }.ok()?;
        let volume = endpoint_volume(&device).ok()?;
        let callback: IAudioEndpointVolumeCallback = VolumeEvents(events.clone()).into();
        // SAFETY: a live endpoint volume and callback object.
        unsafe { volume.RegisterControlChangeNotify(&callback) }.ok()?;
        Some(Self {
            id: id.to_owned(),
            volume,
            callback,
        })
    }
}

impl Drop for Followed {
    fn drop(&mut self) {
        // SAFETY: unregisters the callback `start` registered.
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

/// Endpoint notifications: they only wake the worker, never call back into COM.
#[::windows::core::implement(IMMNotificationClient)]
struct DeviceEvents(mpsc::Sender<Message>);

impl DeviceEvents_Impl {
    fn changed(&self) -> ::windows::core::Result<()> {
        let _ = self.0.send(Message::Changed);
        Ok(())
    }
}

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> ::windows::core::Result<()> {
        self.changed()
    }
}

/// Volume and mute changes of one endpoint: they only wake the worker.
#[::windows::core::implement(IAudioEndpointVolumeCallback)]
struct VolumeEvents(mpsc::Sender<Message>);

impl IAudioEndpointVolumeCallback_Impl for VolumeEvents_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> ::windows::core::Result<()> {
        let _ = self.0.send(Message::Changed);
        Ok(())
    }
}

struct WindowsAudioSource;

/// Dropping it ends the watch; no update comes after the drop returns.
struct WindowsAudioWatch(u64);

impl AudioWatch for WindowsAudioWatch {}

impl Drop for WindowsAudioWatch {
    fn drop(&mut self) {
        let id = self.0;
        let _ = ask(move |state| {
            state.unwatch(id);
            Ok(())
        });
    }
}

/// Per-app volume, meters and levels are not built on Windows yet.
fn not_yet(step: &'static str) -> TapError {
    TapError::Refused { step, status: 0 }
}

impl AudioSource for WindowsAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        ask(|state| state.processes())
    }

    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
        let id = ask(move |state| Ok(state.watch(on_update)))?;
        Ok(Box::new(WindowsAudioWatch(id)))
    }

    fn start_tap(
        &self,
        _pids: &[crate::Pid],
        _gain: f32,
        _output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        Err(not_yet("app volume"))
    }

    fn set_default_output(&self, uid: &str) -> Result<()> {
        let uid = uid.to_owned();
        ask(move |state| state.set_default(AudioSide::Output, &uid))
    }

    fn start_meter(&self, _pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        Err(not_yet("app meter"))
    }

    fn set_output_mute(&self, muted: bool) -> Result<()> {
        ask(move |state| state.set_mute(AudioSide::Output, muted))
    }

    fn set_input_mute(&self, muted: bool) -> Result<()> {
        ask(move |state| state.set_mute(AudioSide::Input, muted))
    }

    fn output_balance(&self) -> Result<Option<f32>> {
        ask(|state| state.balance())
    }

    fn set_output_balance(&self, balance: f32) -> Result<()> {
        let Some(balance) = crate::checked_balance(balance) else {
            bail!("the balance must be a number from 0 to 1");
        };
        ask(move |state| state.set_balance(balance))
    }

    fn set_volume(&self, side: AudioSide, volume: f32) -> Result<()> {
        ensure!(!volume.is_nan(), "the volume must be a number from 0 to 1");
        ask(move |state| state.set_volume(side, volume))
    }

    fn set_default_input(&self, uid: &str) -> Result<()> {
        let uid = uid.to_owned();
        ask(move |state| state.set_default(AudioSide::Input, &uid))
    }

    fn start_level(&self, _side: AudioSide) -> Result<Box<dyn VolumeTap>, TapError> {
        Err(not_yet("device level"))
    }
}
