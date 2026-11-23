//! Sound through the Core Audio APIs: the endpoints from `IMMDeviceEnumerator`, volume, mute
//! and balance from `IAudioEndpointVolume`, the processes and per-app volume from each render
//! endpoint's sessions (`ISimpleAudioVolume`, `IChannelAudioVolume`), levels from
//! `IAudioMeterInformation` (the microphone's from a capture stream, run only while asked for),
//! and the default device through the undocumented `IPolicyConfig`. One worker thread in the
//! multithreaded apartment owns every COM object; the `AudioSource` methods send it jobs and
//! wait for the answer, and the change callbacks (on COM threads) only send it a token. Every
//! session volume changed is listed with what it had (`session_model::Ledger`), in a file while
//! the list is not empty, and given back when its tap ends; a boosted session also gets it
//! back while it plays nothing, as Windows keeps that for the app's next run. What a crash or
//! an app closed mid-sound left is given back when the app plays again while Toolcrab runs
//! (`give_back_at_start` starts the worker for it). A volume above 100 % plays through
//! `audio_boost`. Nothing runs in a test build. The rules live in `audio_model` and
//! `session_model`.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ::windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use ::windows::Win32::Foundation::{E_ACCESSDENIED, PROPERTYKEY};
use ::windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    IAudioMeterInformation,
};
use ::windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIO_VOLUME_NOTIFICATION_DATA,
    AudioSessionDisconnectReason, AudioSessionState, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow,
    ERole, IAudioCaptureClient, IAudioClient, IAudioSessionControl, IAudioSessionControl2,
    IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionManager2,
    IAudioSessionNotification, IAudioSessionNotification_Impl, IChannelAudioVolume, IMMDevice,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, ISimpleAudioVolume,
    MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor, eCapture, eCommunications, eConsole,
    eMultimedia, eRender,
};
use ::windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantClear, PropVariantToStringAlloc, PropVariantToUInt32,
};
use ::windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use ::windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use ::windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use ::windows::core::{
    BOOL, GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PWSTR, Ref, w,
};
use anyhow::{Context, Result, anyhow, bail, ensure};

use super::audio_boost::{self, Level, Link};
use super::audio_model::{self as model, DeviceRecord, SessionRecord};
use super::imaging::Com;
use super::session_model::{self as sessions, CatchUp, Ledger, Original};
use crate::audio::{
    AudioProcess, AudioSide, AudioSnapshot, AudioSource, AudioWatch, OnAudioUpdate, TapError,
    TapMeter, VolumeTap, peak_of,
};
use crate::{Support, Unsupported};

/// How long a caller waits for the worker's answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// While watching, the snapshot is also read this often, in case a notification was missed.
const POLL: Duration = Duration::from_secs(3);
/// How often the gains of the taps are applied and the levels are read while any runs.
const TICK: Duration = Duration::from_millis(20);
/// How long after a session was lowered for a boost its captured sound is played: packets
/// taken before still carry the old volume.
const SETTLE: Duration = Duration::from_millis(60);
/// How long a boost that failed or ended waits before it is tried again.
const BOOST_RETRY: Duration = Duration::from_secs(5);
/// The context of Toolcrab's own session volume changes, so their notifications are ignored.
const OUR_CHANGE: GUID = GUID::from_u128(0x5c3a_9e1d_6f2b_4d7a_b1e8_0a4c_2f6d_8e93);
/// Whether a session's peak meter reads its sound after the session volume (measured on build
/// 26200: it reads before the session and the channel volumes).
const METER_AFTER_VOLUME: bool = false;

/// Set by a session callback when a session a boost lowered starts or stops playing: the worker
/// reads the sessions at once rather than after the wait for more notifications.
static PROMPT: AtomicBool = AtomicBool::new(false);

/// The output, the input, the mixer and the levels: always there, but never in a test build
/// (this crate's tests or feature `test-support`), so no test reads or changes the user's sound.
pub(crate) fn support() -> Support {
    if cfg!(any(test, feature = "test-support")) {
        Support::Absent
    } else {
        Support::Available
    }
}

/// The boost above 100 %: where process loopback capture exists (Windows build 20348 and later).
pub(crate) fn boost_support() -> Support {
    if support().usable() && sessions::has_process_loopback(build_number()) {
        Support::Available
    } else {
        Support::Absent
    }
}

/// The Windows build number from the registry (`None` when it cannot be read).
fn build_number() -> Option<u32> {
    let mut text = [0u16; 32];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the buffer has room for `size` bytes; the strings are static.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    }
    .ok()
    .ok()?;
    let units = (size as usize / 2).min(text.len());
    String::from_utf16_lossy(&text[..units])
        .trim_end_matches('\0')
        .trim()
        .parse()
        .ok()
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

/// Starts the worker when an earlier run left changed app volumes, so they are given back
/// without anything asking for the sound.
pub(crate) fn give_back_at_start() {
    // Off the caller's thread: starting COM and the device list takes a moment.
    let _ = thread::Builder::new()
        .name("toolcrab-audio-start".into())
        .spawn(|| {
            if usable()
                && ledger_file().is_some_and(|path| path.exists())
                && let Err(error) = worker()
            {
                eprintln!("toolcrab: cannot give back the changed app volumes: {error:#}");
            }
        });
}

/// Where the changed sessions are listed.
fn ledger_file() -> Option<PathBuf> {
    crate::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join("audio").join("changed-sessions.json"))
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
    ask_or_undo(job, |_, _| {})
}

/// Like `ask`; when the caller stopped waiting before the answer was handed over, the worker
/// passes what `job` made to `undo` instead, so nothing is left without an owner.
fn ask_or_undo<T: Send + 'static>(
    job: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    undo: impl FnOnce(&mut State, T) + Send + 'static,
) -> Result<T> {
    let (reply, answer) = mpsc::channel();
    // Set by the first of: the worker handing the answer over, the caller giving up.
    let settled = Arc::new(AtomicBool::new(false));
    let worker_settled = settled.clone();
    worker()?
        .send(Message::Job(Box::new(move |state| {
            let result = job(state);
            if worker_settled.swap(true, Ordering::SeqCst) {
                if let Ok(made) = result {
                    undo(state, made);
                }
            } else {
                let _ = reply.send(result);
            }
        })))
        .map_err(|_| anyhow!("the audio thread has ended"))?;
    match answer.recv_timeout(ANSWER_TIMEOUT) {
        Ok(result) => result,
        // The worker settled first: its answer is on the way.
        Err(_) if settled.swap(true, Ordering::SeqCst) => answer
            .recv()
            .map_err(|_| anyhow!("the audio thread has ended"))?,
        Err(_) => bail!("the audio system did not answer in time"),
    }
}

/// Like `ask`, for a job that answers with a `TapError` and starts a tap, meter or level; one
/// the caller no longer waits for is ended at once.
fn ask_tap(
    job: impl FnOnce(&mut State) -> Result<(u64, Arc<TapMeter>), TapError> + Send + 'static,
) -> Result<(u64, Arc<TapMeter>), TapError> {
    ask_or_undo(
        move |state| Ok(job(state)),
        |state, started| {
            if let Ok((id, _)) = started {
                state.end(id);
            }
        },
    )
    .unwrap_or(Err(TapError::Failed {
        step: "reach the audio thread",
        status: 0,
    }))
}

fn run(mut state: State, messages: &mpsc::Receiver<Message>) {
    state.refresh();
    // The first and the last notification of the burst not handled yet.
    let mut burst: Option<(Instant, Instant)> = None;
    let mut next_poll = Instant::now() + POLL;
    let mut next_tick = Instant::now();
    loop {
        // A listed session is given back when its app plays again, also with no tap running.
        let watched =
            !state.watchers.is_empty() || !state.holds.is_empty() || !state.ledger.is_empty();
        let ticking = !state.holds.is_empty() || !state.levels.is_empty();
        let due = [
            watched.then(|| {
                burst.map_or(next_poll, |(first, last)| {
                    model::burst_deadline(first, last).min(next_poll)
                })
            }),
            ticking.then_some(next_tick),
        ]
        .into_iter()
        .flatten()
        .min();
        let message = match due {
            None => messages
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            Some(due) => messages.recv_timeout(due.saturating_duration_since(Instant::now())),
        };
        match message {
            Ok(Message::Job(job)) => job(&mut state),
            Ok(Message::Changed) => {
                let now = Instant::now();
                // A hush keeps the boosted copies silent until the next refresh.
                let prompt = PROMPT.swap(false, Ordering::SeqCst);
                if (prompt || audio_boost::hush_pending())
                    && state.holds.values().any(|hold| hold.boost.is_some())
                {
                    burst = None;
                    next_poll = now + POLL;
                    state.refresh();
                } else {
                    burst = Some((burst.map_or(now, |(first, _)| first), now));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if ticking && now >= next_tick {
                    state.tick(now);
                    next_tick = now + TICK;
                }
                let refresh_due = burst.map_or(next_poll, |(first, last)| {
                    model::burst_deadline(first, last).min(next_poll)
                });
                if watched && now >= refresh_due {
                    burst = None;
                    next_poll = now + POLL;
                    state.refresh();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// One session of a render endpoint, with the interfaces Toolcrab uses; its notifications are
/// registered while it is listed and unregistered when it is dropped.
struct Session {
    pid: u32,
    /// The id of the render endpoint the session is on.
    endpoint: String,
    state: i32,
    /// `GetSessionIdentifier`: the app and the device, the same across runs.
    identifier: String,
    control: IAudioSessionControl2,
    simple: ISimpleAudioVolume,
    channels: Option<IChannelAudioVolume>,
    meter: Option<IAudioMeterInformation>,
    events: Option<IAudioSessionEvents>,
    /// Whether a boosted tap holds it, shared with its notifications.
    boosted: Arc<AtomicBool>,
    /// Whether Toolcrab last left it lowered for a boost (or could not tell that it got its
    /// volume back before it ended).
    lowered: Cell<bool>,
}

impl Session {
    fn new(
        control: IAudioSessionControl,
        endpoint: &str,
        events: &mpsc::Sender<Message>,
    ) -> Option<Self> {
        let control = control.cast::<IAudioSessionControl2>().ok()?;
        // SAFETY: a live session control; the string it returns is taken (and freed).
        let (identifier, pid, state) = unsafe {
            (
                take(control.GetSessionIdentifier().ok()?)?,
                control.GetProcessId().ok()?,
                control.GetState().ok()?,
            )
        };
        let simple = control.cast::<ISimpleAudioVolume>().ok()?;
        let boosted = Arc::new(AtomicBool::new(false));
        let callback: IAudioSessionEvents = SessionEvents {
            events: events.clone(),
            boosted: boosted.clone(),
        }
        .into();
        // SAFETY: a live session control and callback object.
        let registered = unsafe { control.RegisterAudioSessionNotification(&callback) }.is_ok();
        Some(Self {
            pid,
            endpoint: endpoint.to_owned(),
            state: state.0,
            identifier,
            channels: control.cast().ok(),
            meter: control.cast().ok(),
            simple,
            events: registered.then_some(callback),
            boosted,
            lowered: Cell::new(false),
            control,
        })
    }

    /// The session's volumes now.
    fn read(&self) -> Option<Original> {
        // SAFETY: a live session volume.
        let volume = unsafe { self.simple.GetMasterVolume() }.ok()?;
        Some(Original {
            volume: crate::clamp_volume(volume),
            channels: self.read_channels().unwrap_or_default(),
        })
    }

    fn read_channels(&self) -> Option<Vec<f32>> {
        let channels = self.channels.as_ref()?;
        // SAFETY: a live channel volume; each channel is below its count.
        unsafe {
            let count = channels.GetChannelCount().ok()?;
            (0..count)
                .map(|channel| channels.GetChannelVolume(channel).ok())
                .collect()
        }
    }

    /// Sets the master volume and, when given and the count fits, each channel's volume; only
    /// what differs is written.
    fn set(&self, volume: f32, channel_levels: Option<&[f32]>) -> bool {
        // SAFETY: a live session volume; our event context outlives the call.
        let mut done = unsafe {
            let now = self.simple.GetMasterVolume().ok();
            now == Some(volume) || self.simple.SetMasterVolume(volume, &OUR_CHANGE).is_ok()
        };
        if let (Some(channels), Some(levels)) = (&self.channels, channel_levels) {
            let now = self.read_channels().unwrap_or_default();
            if now.len() == levels.len() {
                for (index, (&level, &was)) in levels.iter().zip(&now).enumerate() {
                    if level != was {
                        // SAFETY: a live channel volume; the channel is below its count.
                        done &=
                            unsafe { channels.SetChannelVolume(index as u32, level, &OUR_CHANGE) }
                                .is_ok();
                    }
                }
            }
        }
        done
    }

    fn restore(&self, original: &Original) -> bool {
        let channels = (!original.channels.is_empty()).then_some(original.channels.as_slice());
        self.set(original.volume, channels)
    }

    fn peak(&self) -> Option<f32> {
        // SAFETY: a live meter.
        self.meter
            .as_ref()
            .and_then(|meter| unsafe { meter.GetPeakValue() }.ok())
    }

    fn live(&self) -> bool {
        self.state != model::SESSION_EXPIRED
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(callback) = &self.events {
            // SAFETY: unregisters the callback `new` registered.
            let _ = unsafe { self.control.UnregisterAudioSessionNotification(callback) };
        }
    }
}

/// The session notification of one render endpoint; unregistered when dropped.
struct Endpoint {
    manager: IAudioSessionManager2,
    callback: IAudioSessionNotification,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // SAFETY: unregisters the callback registered when this was made.
        let _ = unsafe { self.manager.UnregisterSessionNotification(&self.callback) };
    }
}

/// A session a tap changed: which tap holds it, and what it had before.
struct Claim {
    owner: u64,
    identifier: String,
    original: Original,
}

/// A volume tap or a passive meter on some processes.
struct Hold {
    pids: Vec<u32>,
    meter: Arc<TapMeter>,
    /// A volume tap (else it only measures).
    volume: bool,
    /// The gain, balance and boost last applied (`None`: apply on the next tick).
    applied: Option<(f32, f32, bool)>,
    boost: Option<Boost>,
    /// When a boost last failed or ended by itself; it waits `BOOST_RETRY`.
    boost_failed: Option<Instant>,
    /// The captures that only feed the spectrum while not boosted.
    sampling: Option<Sampling>,
    /// When those last failed to start.
    sampling_failed: Option<Instant>,
}

/// Captures of process trees that play nothing.
struct Sampling {
    roots: Vec<u32>,
    links: Vec<Link>,
}

/// Where a boost captures and plays: the roots of its process trees and the output endpoint.
#[derive(PartialEq)]
struct Plan {
    roots: Vec<u32>,
    endpoint: String,
}

/// A running boost: the captures and the session volume they were taken at.
struct Boost {
    links: Vec<Link>,
    plan: Plan,
    level: Arc<Level>,
    lowered_at: Instant,
    /// The session volume read back after lowering, passed to the links after `SETTLE`.
    quiet: f32,
    playing: bool,
}

impl Boost {
    /// Silences and stops the playback and keeps the captures; `None` (all stopped) when one
    /// did not confirm. Either way nothing plays multiplied once it returns.
    fn into_sampling(mut self) -> Option<Sampling> {
        self.level.set(0.0);
        let links = std::mem::take(&mut self.links);
        let roots = std::mem::take(&mut self.plan.roots);
        links
            .iter()
            .all(Link::quiet)
            .then_some(Sampling { roots, links })
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        self.level.set(0.0);
    }
}

/// A running device level.
enum DeviceLevel {
    Output(IAudioMeterInformation),
    Input(InputCapture),
}

/// A capture of the default input, read only for its level; stopped when dropped.
struct InputCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Drop for InputCapture {
    fn drop(&mut self) {
        // SAFETY: a live client.
        let _ = unsafe { self.client.Stop() };
    }
}

impl InputCapture {
    fn start(device: &IMMDevice) -> Result<Self, TapError> {
        let refused = |step: &'static str| {
            move |error: ::windows::core::Error| {
                if error.code() == E_ACCESSDENIED {
                    TapError::NoMicrophoneAccess
                } else {
                    TapError::Failed {
                        step,
                        status: error.code().0,
                    }
                }
            }
        };
        let format = audio_boost::format();
        // SAFETY: plain values.
        let client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(refused("open the microphone"))?;
        // SAFETY: a live client; the format outlives the call.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &raw const format,
                None,
            )
        }
        .map_err(refused("open the microphone"))?;
        // SAFETY: a live, initialised client.
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(refused("open the microphone"))?;
        // SAFETY: as above.
        unsafe { client.Start() }.map_err(refused("start the microphone"))?;
        Ok(Self { client, capture })
    }

    /// The peak of every packet waiting; the packets are dropped.
    fn drain(&self) -> f32 {
        let mut peak = 0.0f32;
        // SAFETY: a live capture client; each packet is released after it is read.
        unsafe {
            while self.capture.GetNextPacketSize().is_ok_and(|size| size > 0) {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                if self
                    .capture
                    .GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                    let samples = std::slice::from_raw_parts(
                        data as *const f32,
                        frames as usize * audio_boost::CHANNELS,
                    );
                    peak = peak.max(peak_of(samples));
                }
                if self.capture.ReleaseBuffer(frames).is_err() {
                    break;
                }
            }
        }
        peak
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
    /// The sessions of the active render endpoints by instance identifier, as last read.
    sessions: BTreeMap<String, Session>,
    endpoints: BTreeMap<String, Endpoint>,
    /// The taps and meters by id, and the device levels (ids from the same count).
    holds: BTreeMap<u64, Hold>,
    levels: BTreeMap<u64, (Arc<TapMeter>, DeviceLevel)>,
    next_id: u64,
    /// The sessions the taps changed, by instance identifier.
    claims: BTreeMap<String, Claim>,
    ledger: Ledger,
    ledger_file: Option<PathBuf>,
    can_boost: bool,
    /// The hush taken from `audio_boost`, lifted once the volumes were applied again.
    catch_up: CatchUp,
}

impl State {
    fn new(enumerator: IMMDeviceEnumerator, events: mpsc::Sender<Message>) -> Self {
        let ledger_file = ledger_file();
        let ledger = ledger_file
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Ledger::decode(&text))
            .unwrap_or_default();
        Self {
            enumerator,
            events,
            watchers: Vec::new(),
            next_watch: 0,
            listening: None,
            last: None,
            sessions: BTreeMap::new(),
            endpoints: BTreeMap::new(),
            holds: BTreeMap::new(),
            levels: BTreeMap::new(),
            next_id: 0,
            claims: BTreeMap::new(),
            ledger,
            ledger_file,
            can_boost: boost_support().usable(),
            catch_up: CatchUp::default(),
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

    /// Reads the sessions of every active render endpoint again: new ones are added (with
    /// their notifications), gone and expired ones dropped, the others keep their objects.
    fn read_sessions(&mut self) -> Result<()> {
        let mut found = BTreeMap::new();
        let mut endpoints = BTreeMap::new();
        for device in self.active(eRender)? {
            let Some(id) = device_id(&device) else {
                continue;
            };
            let endpoint = match self.endpoints.remove(&id) {
                Some(endpoint) => endpoint,
                None => {
                    // SAFETY: plain values; a missing session manager leaves the endpoint out.
                    let Ok(manager) =
                        (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
                    else {
                        continue;
                    };
                    let callback: IAudioSessionNotification =
                        NewSessions(self.events.clone()).into();
                    // SAFETY: a live session manager and callback object.
                    if unsafe { manager.RegisterSessionNotification(&callback) }.is_err() {
                        continue;
                    }
                    Endpoint { manager, callback }
                }
            };
            // The list also starts the notifications of new sessions.
            // SAFETY: a live session manager.
            if let Ok(list) = unsafe { endpoint.manager.GetSessionEnumerator() } {
                // SAFETY: a live enumerator; each index is below its count.
                let count = unsafe { list.GetCount() }.unwrap_or(0);
                for index in 0..count {
                    let Ok(control) = (unsafe { list.GetSession(index) }) else {
                        continue;
                    };
                    let Some(instance) = control
                        .cast::<IAudioSessionControl2>()
                        .ok()
                        .and_then(|control| unsafe { control.GetSessionInstanceIdentifier() }.ok())
                        .and_then(take)
                    else {
                        continue;
                    };
                    let session = match self.sessions.remove(&instance) {
                        Some(mut known) => {
                            // SAFETY: a live session control.
                            if let Ok(state) = unsafe { known.control.GetState() } {
                                known.state = state.0;
                            }
                            known
                        }
                        None => match Session::new(control, &id, &self.events) {
                            Some(session) => session,
                            None => continue,
                        },
                    };
                    if session.live() {
                        found.insert(instance, session);
                    } else {
                        self.sessions.insert(instance, session);
                    }
                }
            }
            endpoints.insert(id, endpoint);
        }
        // A boosted session that ended with its own volume back needs nothing at the next run.
        let settled: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, gone)| gone.boosted.load(Ordering::SeqCst) && !gone.lowered.get())
            .filter_map(|(instance, _)| Some(self.claims.get(instance)?.identifier.clone()))
            .collect();
        self.sessions = found;
        self.endpoints = endpoints;
        self.claims
            .retain(|instance, _| self.sessions.contains_key(instance));
        let mut forgotten = false;
        for identifier in settled {
            if !self
                .claims
                .values()
                .any(|claim| claim.identifier == identifier)
            {
                forgotten |= self.ledger.remove(&identifier);
            }
        }
        if forgotten {
            self.save_ledger();
        }
        Ok(())
    }

    fn processes(&self) -> Vec<AudioProcess> {
        let records: Vec<SessionRecord> = self
            .sessions
            .values()
            .map(|session| SessionRecord {
                pid: session.pid,
                state: session.state,
            })
            .collect();
        model::processes(&records, process_name)
    }

    fn snapshot(&self) -> Result<AudioSnapshot> {
        Ok(model::snapshot(
            &self.records(AudioSide::Output)?,
            &self.records(AudioSide::Input)?,
            self.processes(),
        ))
    }

    /// Reads the sessions again, lets every tap take its new sessions, gives back what a
    /// crashed run left, puts the taps' volumes back where they were changed from outside,
    /// and pushes the snapshot when it changed.
    fn refresh(&mut self) {
        self.take_hush();
        let read = self.read_sessions();
        if read.is_ok() {
            self.reapply();
            self.give_back_left_over();
            self.catch_up.applied(Instant::now());
        }
        if !self.watchers.is_empty() {
            self.publish(read);
        }
    }

    /// Lets every tap take its new sessions and writes all their volumes again.
    fn reapply(&mut self) {
        let ids: Vec<u64> = self.holds.keys().copied().collect();
        for id in ids {
            self.claim(id);
            self.apply(id, Instant::now(), true);
        }
    }

    fn watch(&mut self, on_update: OnAudioUpdate) -> u64 {
        if self.listening.is_none() {
            self.listening = Listening::start(&self.enumerator, &self.events);
        }
        let update = self.read_sessions().and_then(|()| self.snapshot());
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
    fn publish(&mut self, read: Result<()>) {
        let update = read.and_then(|()| self.snapshot());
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

    fn save_ledger(&self) {
        let Some(path) = &self.ledger_file else {
            return;
        };
        if self.ledger.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if let Err(error) =
            crate::owner_only::write_atomically(path, self.ledger.encode().as_bytes())
        {
            eprintln!("toolcrab: cannot keep the changed app volumes: {error:#}");
        }
    }

    /// Gives every listed session no tap holds what it had, and forgets it.
    fn give_back_left_over(&mut self) {
        let held: BTreeSet<&str> = self
            .claims
            .values()
            .map(|claim| claim.identifier.as_str())
            .collect();
        let mut given = Vec::new();
        for id in self.ledger.ids() {
            if held.contains(id.as_str()) {
                continue;
            }
            let Some(original) = self.ledger.get(&id) else {
                continue;
            };
            let found: Vec<&Session> = self
                .sessions
                .values()
                .filter(|session| session.identifier == id)
                .collect();
            if !found.is_empty() && found.iter().all(|session| session.restore(original)) {
                given.push(id);
            }
        }
        if !given.is_empty() {
            for id in &given {
                self.ledger.remove(id);
            }
            self.save_ledger();
        }
    }

    /// Lets hold `id` take every live session of its processes, keeping what each had (from
    /// the list when it is there: an earlier tap or run changed it). A boost of an older hold
    /// that loses a session to it stops.
    fn claim(&mut self, id: u64) {
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        if !hold.volume {
            return;
        }
        let pids = hold.pids.clone();
        let mut noted = false;
        let mut taken = false;
        let mut superseded = BTreeSet::new();
        for (instance, session) in &self.sessions {
            if !pids.contains(&session.pid) {
                continue;
            }
            match self.claims.get_mut(instance) {
                Some(claim) if claim.owner == id => {}
                Some(claim) if claim.owner < id => {
                    superseded.insert(claim.owner);
                    claim.owner = id;
                    taken = true;
                }
                Some(_) => {}
                None => {
                    let Some(original) = self
                        .ledger
                        .get(&session.identifier)
                        .cloned()
                        .or_else(|| session.read())
                    else {
                        continue;
                    };
                    noted |= self.ledger.note(&session.identifier, original.clone());
                    self.claims.insert(
                        instance.clone(),
                        Claim {
                            owner: id,
                            identifier: session.identifier.clone(),
                            original,
                        },
                    );
                    taken = true;
                }
            }
        }
        if noted {
            self.save_ledger();
        }
        if taken && let Some(hold) = self.holds.get_mut(&id) {
            hold.applied = None;
        }
        for older in superseded {
            if let Some(hold) = self.holds.get_mut(&older) {
                hold.boost = None;
                hold.applied = None;
            }
        }
    }

    /// The sessions hold `id` holds.
    fn held(&self, id: u64) -> impl Iterator<Item = (&Session, &Claim)> {
        self.claims
            .iter()
            .filter(move |(_, claim)| claim.owner == id)
            .filter_map(|(instance, claim)| Some((self.sessions.get(instance)?, claim)))
    }

    /// Takes a pending hush before the sessions are read and their volumes applied again; true
    /// when one was pending.
    fn take_hush(&mut self) -> bool {
        let taken = audio_boost::take_hush();
        if taken {
            self.catch_up.hushed();
        }
        taken
    }

    /// Brings hold `id`'s sessions and boost in line with its gain and balance; `force` writes
    /// the volumes even when they did not change (one may have been changed from outside).
    fn apply(&mut self, id: u64, now: Instant, force: bool) {
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        if !hold.volume {
            return;
        }
        if self.held(id).next().is_none() {
            // Its sessions are gone, or a newer tap holds them.
            if let Some(hold) = self.holds.get_mut(&id) {
                hold.boost = None;
                hold.applied = None;
            }
            return;
        }
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        let gain = hold.meter.gain();
        let balance = hold.meter.balance();
        let retry_wait = hold
            .boost_failed
            .is_some_and(|at| now.saturating_duration_since(at) < BOOST_RETRY);
        let dead = hold
            .boost
            .as_ref()
            .is_some_and(|boost| boost.links.iter().any(|link| !link.alive()));
        let want = sessions::boosted(gain, self.can_boost);
        // The sessions or the processes changed since the boost started: it may no longer
        // capture what it should, or play where it should.
        let replan = match &hold.boost {
            Some(boost) if force && want && !dead => {
                Some(self.boost_plan(id).map(|plan| plan != boost.plan))
            }
            _ => None,
        };
        let refused = matches!(replan, Some(Err(_)));
        let moved = matches!(replan, Some(Ok(true)));
        if let Some(Err(error)) = &replan {
            eprintln!("toolcrab: a boosted app plays at 100 % for now: {error}");
        }
        let mut boosted = hold.boost.is_some() && !dead && !refused && !moved;
        if dead {
            eprintln!("toolcrab: a boosted app's capture ended; it plays at 100 % for now");
        }
        let starting = want && !boosted && !retry_wait && !dead && !refused;
        let state = (gain, balance, want && (boosted || starting));
        let changed = hold.applied != Some(state);
        if !changed && !force && !dead {
            self.settle(id, now);
            return;
        }
        if (!want || dead || refused || moved)
            && let Some(hold) = self.holds.get_mut(&id)
        {
            if dead || refused {
                hold.boost_failed = Some(now);
            }
            // Silences the copy first, then the session gets its own volume back.
            if let Some(boost) = hold.boost.take()
                && !(dead || refused || moved)
            {
                hold.sampling = boost.into_sampling();
            }
            boosted = false;
        }
        if starting {
            match self.start_boost(id) {
                Ok(boost) => {
                    if let Some(hold) = self.holds.get_mut(&id) {
                        hold.boost = Some(boost);
                        hold.boost_failed = None;
                    }
                    boosted = true;
                }
                Err(error) => {
                    eprintln!("toolcrab: no boost above 100 % for this app: {error}");
                    if let Some(hold) = self.holds.get_mut(&id) {
                        // After the attempt, which can take seconds.
                        hold.boost_failed = Some(Instant::now());
                    }
                }
            }
        }
        let mut quiet = None;
        for (session, claim) in self.held(id) {
            session.boosted.store(boosted, Ordering::SeqCst);
            let active = session.state == model::SESSION_ACTIVE;
            let Some(volume) = sessions::held_volume(gain, boosted, active) else {
                // Only a write before the session expired is kept for the app's next run.
                // SAFETY: a live session control.
                let kept = session.restore(&claim.original)
                    && unsafe { session.control.GetState() }
                        .is_ok_and(|state| state.0 != model::SESSION_EXPIRED);
                session.lowered.set(!kept);
                continue;
            };
            let count = claim.original.channels.len();
            // While boosted the copy carries the balance, so the channels keep theirs.
            let levels = if boosted {
                claim.original.channels.clone()
            } else {
                sessions::channel_volumes(count, balance)
            };
            session.set(volume, (count > 0).then_some(levels.as_slice()));
            session.lowered.set(boosted);
            if boosted && quiet.is_none() {
                // SAFETY: a live session volume.
                quiet = unsafe { session.simple.GetMasterVolume() }.ok();
            }
        }
        if let Some(hold) = self.holds.get_mut(&id) {
            hold.applied = Some((gain, balance, boosted));
            if let (Some(boost), Some(quiet)) = (&mut hold.boost, quiet)
                && !boost.playing
            {
                boost.quiet = quiet;
            }
        }
        self.settle(id, now);
    }

    /// Lets a new boost play once its session's lower volume has reached the capture.
    fn settle(&mut self, id: u64, now: Instant) {
        if let Some(boost) = self.holds.get_mut(&id).and_then(|hold| hold.boost.as_mut())
            && !boost.playing
            && now.saturating_duration_since(boost.lowered_at) >= SETTLE
            && boost.quiet > 0.0
        {
            boost.level.set(boost.quiet);
            boost.playing = true;
        }
    }

    /// Where hold `id`'s boost captures and plays, or why it cannot.
    fn boost_plan(&self, id: u64) -> Result<Plan, TapError> {
        let hold = self.holds.get(&id).ok_or(TapError::ProcessesGone)?;
        let endpoint =
            sessions::one_endpoint(self.held(id).map(|(session, _)| session.endpoint.as_str()))
                .ok_or(TapError::Failed {
                    step: "boost an app that plays on more than one device",
                    status: 0,
                })?
                .to_owned();
        let playing: Vec<u32> = self.sessions.values().map(|session| session.pid).collect();
        let parents = super::processes::parent_pids();
        let roots = sessions::loopback_roots(
            &hold.pids,
            &playing,
            |pid| parents.get(&pid).copied(),
            std::process::id(),
        )
        .map_err(|step| TapError::Failed { step, status: 0 })?;
        if roots.is_empty() {
            return Err(TapError::ProcessesGone);
        }
        Ok(Plan { roots, endpoint })
    }

    /// Starts the playback of hold `id`'s process trees (silent yet), on its running captures
    /// for the spectrum when they capture the same trees, else on new ones.
    fn start_boost(&mut self, id: u64) -> Result<Boost, TapError> {
        let plan = self.boost_plan(id)?;
        let hold = self.holds.get_mut(&id).ok_or(TapError::ProcessesGone)?;
        let links = match hold.sampling.take() {
            Some(sampling)
                if sampling.roots == plan.roots && sampling.links.iter().all(Link::alive) =>
            {
                sampling.links
            }
            _ => plan
                .roots
                .iter()
                .map(|&root| Link::start(root, hold.meter.clone()))
                .collect::<Result<Vec<Link>, TapError>>()?,
        };
        let level = Level::new();
        for link in &links {
            link.play(&plan.endpoint, level.clone())?;
        }
        Ok(Boost {
            links,
            plan,
            level,
            lowered_at: Instant::now(),
            quiet: 0.0,
            playing: false,
        })
    }

    /// Runs or stops hold `id`'s captures for the spectrum while it is not boosted (a boost's
    /// captures keep the samples then).
    fn sample(&mut self, id: u64, now: Instant) {
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        if hold.boost.is_some() {
            return;
        }
        let running = hold
            .sampling
            .as_ref()
            .is_some_and(|sampling| sampling.links.iter().all(Link::alive));
        let playing = self
            .sessions
            .values()
            .any(|session| hold.pids.contains(&session.pid));
        let wanted = sessions::sample_capture(
            running,
            hold.meter.samples_until(),
            now,
            self.can_boost && playing,
            hold.sampling_failed,
        );
        if running == wanted {
            return;
        }
        let started = wanted.then(|| self.start_sampling(id));
        let Some(hold) = self.holds.get_mut(&id) else {
            return;
        };
        hold.sampling = None;
        match started {
            Some(Ok(sampling)) => {
                hold.sampling = Some(sampling);
                hold.sampling_failed = None;
            }
            Some(Err(error)) => {
                eprintln!("toolcrab: no spectrum for this app for now: {error}");
                hold.sampling_failed = Some(Instant::now());
            }
            None => {}
        }
    }

    /// Starts captures of hold `id`'s process trees that only keep the spectrum's samples. Any
    /// other process in the trees is captured too; Toolcrab's own tree never is.
    fn start_sampling(&self, id: u64) -> Result<Sampling, TapError> {
        let hold = self.holds.get(&id).ok_or(TapError::ProcessesGone)?;
        let parents = super::processes::parent_pids();
        let roots = sessions::loopback_roots(
            &hold.pids,
            &[],
            |pid| parents.get(&pid).copied(),
            std::process::id(),
        )
        .map_err(|step| TapError::Failed { step, status: 0 })?;
        let links = roots
            .iter()
            .map(|&root| Link::start(root, hold.meter.clone()))
            .collect::<Result<Vec<Link>, TapError>>()?;
        Ok(Sampling { roots, links })
    }

    /// Applies the taps' gains and reads every level.
    fn tick(&mut self, now: Instant) {
        if self.catch_up.over(now, SETTLE) {
            audio_boost::caught_up();
        }
        let ids: Vec<u64> = self.holds.keys().copied().collect();
        for id in ids {
            self.apply(id, now, false);
            self.sample(id, now);
            let Some(hold) = self.holds.get(&id) else {
                continue;
            };
            if hold.boost.is_some() {
                continue;
            }
            let mut peak_in = 0.0f32;
            let mut peak_out = 0.0f32;
            for session in self
                .sessions
                .values()
                .filter(|session| hold.pids.contains(&session.pid))
            {
                let Some(peak) = session.peak() else {
                    continue;
                };
                let volume = if hold.volume {
                    sessions::session_volume(hold.meter.gain(), false)
                } else {
                    1.0
                };
                let (own, heard) = sessions::meter_peaks(peak, volume, METER_AFTER_VOLUME);
                peak_in = peak_in.max(own);
                peak_out = peak_out.max(heard);
            }
            hold.meter.record(peak_in, peak_out, now);
        }
        for (meter, level) in self.levels.values() {
            let peak = match level {
                // SAFETY: a live meter.
                DeviceLevel::Output(device) => unsafe { device.GetPeakValue() }.unwrap_or(0.0),
                DeviceLevel::Input(capture) => capture.drain(),
            };
            meter.record(peak, peak, now);
        }
    }

    /// Starts a volume tap (`volume`) or a passive meter on `pids`.
    fn start_hold(
        &mut self,
        pids: &[crate::Pid],
        gain: f32,
        volume: bool,
    ) -> Result<(u64, Arc<TapMeter>), TapError> {
        let hushed = self.take_hush();
        self.read_sessions().map_err(|_| TapError::Failed {
            step: "read the app's sessions",
            status: 0,
        })?;
        let pids: Vec<u32> = pids.iter().map(|pid| pid.0).collect();
        if !self
            .sessions
            .values()
            .any(|session| pids.contains(&session.pid))
        {
            return Err(TapError::ProcessesGone);
        }
        self.next_id += 1;
        let id = self.next_id;
        let meter = Arc::new(TapMeter::new(gain));
        self.holds.insert(
            id,
            Hold {
                pids,
                meter: meter.clone(),
                volume,
                applied: None,
                boost: None,
                boost_failed: None,
                sampling: None,
                sampling_failed: None,
            },
        );
        if hushed {
            // The hush silenced every copy: all of them catch up, not only this one.
            self.reapply();
        } else {
            self.claim(id);
            self.apply(id, Instant::now(), true);
        }
        self.catch_up.applied(Instant::now());
        Ok((id, meter))
    }

    /// Ends tap, meter or level `id`; a tap's sessions that no newer tap holds get back what
    /// they had.
    fn end(&mut self, id: u64) {
        self.levels.remove(&id);
        let Some(hold) = self.holds.remove(&id) else {
            return;
        };
        // The copy goes silent before the sessions come back up.
        drop(hold);
        let mine: Vec<String> = self
            .claims
            .iter()
            .filter(|(_, claim)| claim.owner == id)
            .map(|(instance, _)| instance.clone())
            .collect();
        let mut given = BTreeSet::new();
        for instance in mine {
            let Some(claim) = self.claims.remove(&instance) else {
                continue;
            };
            // A session that is gone keeps its entry, for when the app plays again.
            if let Some(session) = self.sessions.get(&instance) {
                session.boosted.store(false, Ordering::SeqCst);
                if session.restore(&claim.original) {
                    given.insert(claim.identifier);
                }
            }
        }
        let mut changed = false;
        for identifier in given {
            if !self
                .claims
                .values()
                .any(|claim| claim.identifier == identifier)
            {
                changed |= self.ledger.remove(&identifier);
            }
        }
        if changed {
            self.save_ledger();
        }
    }

    fn start_level(&mut self, side: AudioSide) -> Result<(u64, Arc<TapMeter>), TapError> {
        let device = self.default_device(side).map_err(|_| match side {
            AudioSide::Output => TapError::NoOutputDevice,
            AudioSide::Input => TapError::Failed {
                step: "find a microphone",
                status: 0,
            },
        })?;
        let level = match side {
            // SAFETY: plain values.
            AudioSide::Output => DeviceLevel::Output(
                unsafe { device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) }.map_err(
                    |error| TapError::Failed {
                        step: "read the output level",
                        status: error.code().0,
                    },
                )?,
            ),
            AudioSide::Input => DeviceLevel::Input(InputCapture::start(&device)?),
        };
        self.next_id += 1;
        let meter = Arc::new(TapMeter::new(1.0));
        meter.set_sample_rate(audio_boost::RATE as f32);
        self.levels.insert(self.next_id, (meter.clone(), level));
        Ok((self.next_id, meter))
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

/// A new session on an endpoint: unless it is Toolcrab's own (a boosted copy), it hushes the
/// boosted copies (it may be a held app's, at its own volume); it wakes the worker.
#[::windows::core::implement(IAudioSessionNotification)]
struct NewSessions(mpsc::Sender<Message>);

impl IAudioSessionNotification_Impl for NewSessions_Impl {
    fn OnSessionCreated(&self, session: Ref<IAudioSessionControl>) -> ::windows::core::Result<()> {
        let pid = session
            .as_ref()
            .and_then(|session| session.cast::<IAudioSessionControl2>().ok())
            // SAFETY: a live session control, for the duration of the call.
            .and_then(|session| unsafe { session.GetProcessId() }.ok());
        if sessions::new_session_hushes(pid, std::process::id()) {
            audio_boost::hush();
        }
        let _ = self.0.send(Message::Changed);
        Ok(())
    }
}

/// Whether a volume change came from Toolcrab itself.
fn ours(context: *const GUID) -> bool {
    // SAFETY: the system passes null or a live GUID for the duration of the call.
    !context.is_null() && unsafe { *context } == OUR_CHANGE
}

/// One session's changes (state, volume from elsewhere, end): they wake the worker. On a
/// session a boost holds, a volume from elsewhere or the start of playing also hushes the
/// boosted copies, and a change of state has the worker read the sessions at once.
#[::windows::core::implement(IAudioSessionEvents)]
struct SessionEvents {
    events: mpsc::Sender<Message>,
    boosted: Arc<AtomicBool>,
}

impl SessionEvents_Impl {
    fn changed(&self) -> ::windows::core::Result<()> {
        let _ = self.events.send(Message::Changed);
        Ok(())
    }

    fn volume_changed(&self, context: *const GUID) -> ::windows::core::Result<()> {
        if ours(context) {
            return Ok(());
        }
        if self.boosted.load(Ordering::SeqCst) {
            audio_boost::hush();
        }
        self.changed()
    }
}

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> ::windows::core::Result<()> {
        Ok(())
    }

    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> ::windows::core::Result<()> {
        Ok(())
    }

    fn OnSimpleVolumeChanged(
        &self,
        _: f32,
        _: BOOL,
        context: *const GUID,
    ) -> ::windows::core::Result<()> {
        self.volume_changed(context)
    }

    fn OnChannelVolumeChanged(
        &self,
        _: u32,
        _: *const f32,
        _: u32,
        context: *const GUID,
    ) -> ::windows::core::Result<()> {
        self.volume_changed(context)
    }

    fn OnGroupingParamChanged(
        &self,
        _: *const GUID,
        _: *const GUID,
    ) -> ::windows::core::Result<()> {
        Ok(())
    }

    fn OnStateChanged(&self, state: AudioSessionState) -> ::windows::core::Result<()> {
        let boosted = self.boosted.load(Ordering::SeqCst);
        if sessions::state_hushes(boosted, state.0) {
            audio_boost::hush();
        }
        if boosted {
            PROMPT.store(true, Ordering::SeqCst);
        }
        self.changed()
    }

    fn OnSessionDisconnected(
        &self,
        _: AudioSessionDisconnectReason,
    ) -> ::windows::core::Result<()> {
        self.changed()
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

/// A volume tap, a passive meter or a device level; dropping it ends it, and a tap's sessions
/// have their volumes back when the drop returns.
struct WindowsTap {
    id: u64,
    meter: Arc<TapMeter>,
}

impl VolumeTap for WindowsTap {
    fn meter(&self) -> Arc<TapMeter> {
        self.meter.clone()
    }
}

impl Drop for WindowsTap {
    fn drop(&mut self) {
        let id = self.id;
        let _ = ask(move |state| {
            state.end(id);
            Ok(())
        });
    }
}

fn tap((id, meter): (u64, Arc<TapMeter>)) -> Box<dyn VolumeTap> {
    Box::new(WindowsTap { id, meter })
}

impl AudioSource for WindowsAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        ask(|state| {
            state.read_sessions()?;
            Ok(state.processes())
        })
    }

    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
        let id = ask_or_undo(move |state| Ok(state.watch(on_update)), State::unwatch)?;
        Ok(Box::new(WindowsAudioWatch(id)))
    }

    /// `output` is not used: an app plays on its own device (`app_output` is absent here).
    fn start_tap(
        &self,
        pids: &[crate::Pid],
        gain: f32,
        _output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        let pids = pids.to_vec();
        ask_tap(move |state| state.start_hold(&pids, gain, true)).map(tap)
    }

    fn set_default_output(&self, uid: &str) -> Result<()> {
        let uid = uid.to_owned();
        ask(move |state| state.set_default(AudioSide::Output, &uid))
    }

    fn start_meter(&self, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        let pids = pids.to_vec();
        ask_tap(move |state| state.start_hold(&pids, 1.0, false)).map(tap)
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

    fn start_level(&self, side: AudioSide) -> Result<Box<dyn VolumeTap>, TapError> {
        ask_tap(move |state| state.start_level(side)).map(tap)
    }
}
