//! Which processes use audio output, which app owns them, and volume taps on them. Portable types
//! and pure sample math only.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::equalizer::{BANDS, BandKind, EqBand, EqCurve};

/// A process that holds an audio connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProcess {
    pub pid: crate::Pid,
    /// The app id the audio system reports (a bundle id on macOS), when the process has one.
    pub app_id: Option<crate::AppId>,
    /// Short process name, for a fallback label.
    pub name: Option<String>,
    /// True while the process has an output stream running. That is not "audible": a browser
    /// keeps its stream running for a while in silence.
    pub is_playing: bool,
    /// The app the audio system itself names for sound with no process to look up (Linux: a
    /// stream without a pid; `pid` then stands for the app). Its owner is not looked up.
    pub app: Option<AppInfo>,
}

/// What the audio system looks like right now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioSnapshot {
    pub processes: Vec<AudioProcess>,
    pub default_output: DefaultDevice,
    /// The system output mute of that device.
    pub output_muted: ControlState<bool>,
    /// The mute of the default input device (the microphone).
    pub input_muted: ControlState<bool>,
    /// The system output volume of the default output device, 0 to 1.
    pub output_volume: ControlState<f32>,
    /// The devices that can play sound (without Toolcrab's own tap devices).
    pub outputs: Vec<OutputDevice>,
    /// A microphone, never the monitor of an output.
    pub default_input: DefaultDevice,
    /// The volume of that device, 0 to 1.
    pub input_volume: ControlState<f32>,
    /// The devices that can record sound (no monitors of outputs); empty where the backend
    /// cannot choose the default input.
    pub inputs: Vec<OutputDevice>,
}

/// What the audio system answered when asked for the default device of one side.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DefaultDevice {
    /// The unique id of the device.
    Present(String),
    /// The system answered that there is none.
    #[default]
    Missing,
    /// The lookup failed: whether there is a device is not known.
    Failed(TapError),
}

impl DefaultDevice {
    /// The unique id of the device; `None` when there is none or the lookup failed.
    pub fn uid(&self) -> Option<&str> {
        match self {
            DefaultDevice::Present(uid) => Some(uid),
            DefaultDevice::Missing | DefaultDevice::Failed(_) => None,
        }
    }

    /// Why the lookup failed; `None` when the system answered.
    pub fn failure(&self) -> Option<&TapError> {
        match self {
            DefaultDevice::Failed(error) => Some(error),
            DefaultDevice::Present(_) | DefaultDevice::Missing => None,
        }
    }
}

impl From<Option<String>> for DefaultDevice {
    fn from(uid: Option<String>) -> Self {
        uid.map_or(DefaultDevice::Missing, DefaultDevice::Present)
    }
}

impl From<Result<Option<String>, TapError>> for DefaultDevice {
    fn from(answered: Result<Option<String>, TapError>) -> Self {
        answered.map_or_else(DefaultDevice::Failed, DefaultDevice::from)
    }
}

/// The mute or the volume of the default device of one side, as the audio system answered.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ControlState<T> {
    /// The value of the control.
    Present(T),
    /// The system answered that there is no device or that it has no such control.
    #[default]
    Absent,
    /// The lookup of the device or of its control failed: whether there is one is not known.
    Failed(TapError),
}

impl<T: Copy> ControlState<T> {
    /// The value; `None` when there is no control or the lookup failed.
    pub fn value(&self) -> Option<T> {
        match self {
            ControlState::Present(value) => Some(*value),
            ControlState::Absent | ControlState::Failed(_) => None,
        }
    }
}

impl<T> ControlState<T> {
    /// Why the lookup failed; `None` when the system answered.
    pub fn failure(&self) -> Option<&TapError> {
        match self {
            ControlState::Failed(error) => Some(error),
            ControlState::Present(_) | ControlState::Absent => None,
        }
    }
}

impl<T> From<Option<T>> for ControlState<T> {
    fn from(value: Option<T>) -> Self {
        value.map_or(ControlState::Absent, ControlState::Present)
    }
}

impl<T> From<Result<Option<T>, TapError>> for ControlState<T> {
    fn from(answered: Result<Option<T>, TapError>) -> Self {
        answered.map_or_else(ControlState::Failed, ControlState::from)
    }
}

/// The state of a control of the default device that was `found`, as `read` answers for that
/// device.
#[cfg(any(test, target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) fn control_of<D, T>(
    found: &Result<Option<D>, TapError>,
    read: impl FnOnce(&D) -> Result<Option<T>, TapError>,
) -> ControlState<T> {
    match found {
        Ok(Some(device)) => read(device).into(),
        Ok(None) => ControlState::Absent,
        Err(error) => ControlState::Failed(error.clone()),
    }
}

/// The default output (the speakers) or the default input (the microphone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudioSide {
    Output,
    Input,
}

/// The step of a [`TapError`] that looks up the default device of `side`.
#[cfg(any(test, target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) fn find_step(side: AudioSide) -> &'static str {
    match side {
        AudioSide::Output => "find the default output device",
        AudioSide::Input => "find the default input device",
    }
}

/// How an output device is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transport {
    BuiltInSpeakers,
    Headphones,
    Bluetooth,
    Usb,
    Display,
    AirPlay,
    Virtual,
    Aggregate,
    #[default]
    Other,
}

/// A device that can play sound (or, in [`AudioSnapshot::inputs`], record it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    /// Stable across restarts and reconnects.
    pub uid: String,
    pub name: String,
    pub transport: Transport,
}

/// A device as [`one_bluetooth_headset`] sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceFacts {
    /// [`OutputDevice::uid`]; empty when unknown.
    pub uid: String,
    pub transport: Transport,
    /// The uids of the devices the system names as parts of the same hardware (macOS: the
    /// related devices); may be empty.
    pub related: Vec<String>,
}

/// The Bluetooth address inside a device uid (`00-1B-66-AA-BB-CC:input` on macOS,
/// `bluez_output.00_1B_66_AA_BB_CC.1` on Linux): six hex pairs joined by one of `-`, `_`, `:`,
/// not part of a longer hex run. Upper case without separators.
pub fn bluetooth_address(uid: &str) -> Option<String> {
    const LEN: usize = 17;
    let bytes = uid.as_bytes();
    let hex = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_hexdigit);
    (0..=bytes.len().checked_sub(LEN)?).find_map(|start| {
        let separator = bytes[start + 2];
        let fits = matches!(separator, b'-' | b'_' | b':')
            && (0..LEN).all(|i| match i % 3 {
                2 => bytes[start + i] == separator,
                _ => hex(start + i),
            })
            && !(start > 0 && hex(start - 1))
            && !hex(start + LEN);
        fits.then(|| {
            uid[start..start + LEN]
                .chars()
                .filter(char::is_ascii_hexdigit)
                .map(|c| c.to_ascii_uppercase())
                .collect()
        })
    })
}

/// Whether the recording `input` and the playing `output` are one Bluetooth headset. Its own
/// microphone puts such a headset in its call mode (hands-free), where everything it plays is
/// already quieter and of lower quality. Unknown ids are never the same device.
pub fn one_bluetooth_headset(input: &DeviceFacts, output: &DeviceFacts) -> bool {
    if input.transport != Transport::Bluetooth || output.transport != Transport::Bluetooth {
        return false;
    }
    let known = |uid: &String| !uid.is_empty();
    let same_uid = known(&input.uid) && input.uid == output.uid;
    let related = (known(&output.uid) && input.related.contains(&output.uid))
        || (known(&input.uid) && output.related.contains(&input.uid));
    let address = bluetooth_address(&input.uid);
    same_uid || related || (address.is_some() && address == bluetooth_address(&output.uid))
}

/// The unique id prefix of Toolcrab's own private aggregate devices.
pub const OWN_DEVICE_PREFIX: &str = "org.toolcrab.Toolcrab.";

/// Whether a device belongs in the output list: it has output streams and is not ours.
pub fn is_listed_output(uid: &str, output_streams: usize) -> bool {
    output_streams > 0 && !uid.starts_with(OWN_DEVICE_PREFIX)
}

/// A regular app (one with a Dock icon), as the owner of audio processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub pid: crate::Pid,
    pub app_id: Option<crate::AppId>,
    pub name: String,
}

/// Each app of `apps` that has an [`crate::AppId`] once (with its lowest pid), by name (ignoring
/// case) then id.
pub fn unique_apps(apps: impl IntoIterator<Item = AppInfo>) -> Vec<AppInfo> {
    let mut unique: std::collections::HashMap<crate::AppId, AppInfo> =
        std::collections::HashMap::new();
    for app in apps {
        let Some(id) = app.app_id.clone() else {
            continue;
        };
        unique
            .entry(id)
            .and_modify(|known| known.pid = known.pid.min(app.pid))
            .or_insert(app);
    }
    let mut apps: Vec<AppInfo> = unique.into_values().collect();
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.app_id.clone()));
    apps
}

/// Called with a full snapshot, now and after every change.
pub type OnAudioUpdate = Box<dyn Fn(Result<AudioSnapshot>) + Send>;

/// The system's audio processes. Implementations must be usable from a background thread.
pub trait AudioSource: Send {
    /// Every process that holds an audio connection right now.
    fn processes(&self) -> Result<Vec<AudioProcess>>;

    /// Calls `on_update` with a snapshot at once, then after every change of the process list, of a
    /// process's playing state, of the devices or of the default devices, their mute and their
    /// volume. A burst of changes gives one call. Calls come from one background thread. Dropping
    /// the returned value stops watching.
    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>>;

    /// Starts a volume tap on the processes `pids` (an app and its helpers) towards the output
    /// device `output` (a device UID; [`TapError::NoOutputDevice`] when it is not there). From its
    /// first buffer on it plays at the whole of `level` and, where the tap plays an equalizer
    /// ([`crate::Capability::AppEqualizer`]), with the curve `equalizer`. While the tap exists the
    /// processes are heard only through it. Dropping the tap ends it and their sound returns to
    /// normal. Never call it on the main thread: it talks to the audio server.
    fn start_tap(
        &self,
        pids: &[crate::Pid],
        level: TapGain,
        equalizer: EqCurve,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError>;

    /// True where starting or removing a volume tap while its app plays is heard (the app's
    /// sound is handed over with a short gap), so a tap no longer needed is better kept until
    /// the app pauses.
    fn tap_handover_gap(&self) -> bool {
        false
    }

    /// The UIDs of the output devices the processes `pids` play to themselves now, which a
    /// volume tap would move to its own output; empty where this is not known. Not on the
    /// main thread.
    fn own_outputs(&self, _pids: &[crate::Pid]) -> Vec<String> {
        Vec::new()
    }

    /// Makes the output device `uid` the system default (what the Sound settings do). The new state
    /// arrives through [`AudioSource::watch`]. Not on the main thread.
    fn set_default_output(&self, uid: &str) -> Result<()>;

    /// Starts a passive tap that only measures the level of `pids`; their sound is not changed. The
    /// gain of its meter is unused. Same threading rules as [`AudioSource::start_tap`].
    fn start_meter(&self, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError>;

    /// Sets the system output mute of the default output device (what the mute key does). Fails
    /// when there is no device or it has no mute control. The new state arrives through
    /// [`AudioSource::watch`]. Quick, but it talks to the audio server, so not on the main thread.
    fn set_output_mute(&self, muted: bool) -> Result<()>;

    /// Mutes the default input device (the microphone), as its mute control does; the new state
    /// arrives through [`AudioSource::watch`]. Fails without a device or a mute control. Not on the
    /// main thread.
    fn set_input_mute(&self, muted: bool) -> Result<()>;

    /// The left/right balance of the default output device: 0 is full left, 0.5 the centre, 1 full
    /// right. `None` when there is no device or it has no settable balance (mono, many HDMI and
    /// Bluetooth devices). Changes do not arrive through [`AudioSource::watch`]. Not on the main
    /// thread.
    fn output_balance(&self) -> Result<Option<f32>>;

    /// Sets the balance of the default output device (as [`AudioSource::output_balance`]); NaN is
    /// refused, other values are clamped to 0..=1. Fails without a device or a settable balance.
    /// Not on the main thread.
    fn set_output_balance(&self, balance: f32) -> Result<()>;

    /// Sets the volume (0 to 1, clamped; NaN refused) of the default device of `side`, as the
    /// volume keys or the input level control do. The new state arrives through
    /// [`AudioSource::watch`]. Fails without a device or a volume control. Not on the main thread.
    fn set_volume(&self, side: AudioSide, volume: f32) -> Result<()>;

    /// The volume of the default device of `side` in dB, as the device reports it. `None` without a
    /// device, a volume control or a dB scale, and where the OS gives none. Read again on each
    /// [`AudioSource::watch`] update; not on the main thread.
    fn volume_db(&self, _side: AudioSide) -> Option<f32> {
        None
    }

    /// Makes the input device `uid` (one of [`AudioSnapshot::inputs`]) the system default. The new
    /// state arrives through [`AudioSource::watch`]. Not on the main thread.
    fn set_default_input(&self, uid: &str) -> Result<()>;

    /// Starts measuring the level of the default device of `side`: what the default output plays,
    /// or what the default input hears. Only peaks reach the meter; no sample is kept or forwarded
    /// (never ask for them with [`TapMeter::want_samples`]). It measures the device that is the
    /// default now; a later change of the default needs a new one. Dropping it stops the recording.
    /// Same threading rules as [`AudioSource::start_tap`].
    fn start_level(&self, side: AudioSide) -> Result<Box<dyn VolumeTap>, TapError>;

    /// The microphone permission ([`crate::microphone()`]).
    fn microphone(&self) -> crate::Permission {
        crate::microphone()
    }
}

/// A running volume tap. Dropping it stops the tap.
pub trait VolumeTap: Send {
    /// The gain and the levels, shared with the audio thread.
    fn meter(&self) -> std::sync::Arc<TapMeter>;
}

/// Why a tap could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapError {
    /// None of the processes has an audio object any more.
    ProcessesGone,
    /// The output device asked for is not there, or there is no default output device.
    NoOutputDevice,
    /// The audio server refused a step. The usual cause is a missing audio-capture permission.
    Refused { step: &'static str, status: i32 },
    /// The user has not allowed access to the microphone (denied, or restricted by a profile).
    NoMicrophoneAccess,
    /// The system's microphone prompt is up and not answered yet; asking again later may work.
    MicrophoneAccessPending,
    /// The audio system failed a step for a reason that is not a permission (`status` is its
    /// error code).
    Failed { step: &'static str, status: i32 },
    /// Toolcrab's own audio thread could not start or has ended; no later start can succeed until
    /// Toolcrab is restarted.
    NoAudioThread,
}

impl std::fmt::Display for TapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TapError::ProcessesGone => f.write_str("the app's audio processes are gone"),
            TapError::NoOutputDevice => f.write_str("there is no audio output device"),
            TapError::Refused { step, status } => {
                let words = crate::os_words();
                write!(
                    f,
                    "{} refused the audio tap ({step}, error {status}); {}",
                    words.name, words.audio_capture_hint
                )
            }
            TapError::NoMicrophoneAccess => {
                f.write_str("Toolcrab is not allowed to use the microphone")
            }
            TapError::MicrophoneAccessPending => {
                f.write_str("the microphone prompt is not answered yet")
            }
            TapError::Failed { step, status } => write!(
                f,
                "the audio system could not {step} (error 0x{:08x})",
                *status as u32
            ),
            TapError::NoAudioThread => {
                f.write_str("Toolcrab's audio thread is not running; restart Toolcrab")
            }
        }
    }
}

impl std::error::Error for TapError {}

/// The default output the audio system `answered` with; [`TapError::NoOutputDevice`] only when it
/// answered that there is none.
pub(crate) fn output_there<T, E: From<TapError>>(answered: Result<Option<T>, E>) -> Result<T, E> {
    answered?.ok_or_else(|| TapError::NoOutputDevice.into())
}

/// The default device of `side` for a change that needs one, from what the audio system
/// `answered`; "there is no device" only when it answered that.
#[cfg(any(test, target_os = "macos", target_os = "windows"))]
pub(crate) fn device_there<T>(side: AudioSide, answered: Result<Option<T>, TapError>) -> Result<T> {
    match side {
        AudioSide::Output => Ok(output_there(answered)?),
        AudioSide::Input => {
            answered?.ok_or_else(|| anyhow::anyhow!("there is no audio input device"))
        }
    }
}

/// A control that a default device may lack.
#[cfg(any(test, target_os = "macos", target_os = "windows"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceControl {
    Mute,
    Volume,
    Balance,
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
impl DeviceControl {
    fn name(self) -> &'static str {
        match self {
            DeviceControl::Mute => "mute",
            DeviceControl::Volume => "volume",
            DeviceControl::Balance => "balance",
        }
    }

    /// The control from what the audio system `answered` about it, an error as its code. `None`
    /// only when it answered that there is none: without an error, or with `absent`, its code for
    /// that. Any other code stays.
    ///
    /// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
    pub(crate) fn found<T>(
        self,
        absent: i32,
        answered: Result<Option<T>, i32>,
    ) -> Result<Option<T>, TapError> {
        match answered {
            Err(status) if status == absent => Ok(None),
            answered => answered.map_err(|status| self.failed(status)),
        }
    }

    /// The error of a lookup of this control that failed with `status` (0: without a code).
    pub(crate) fn failed(self, status: i32) -> TapError {
        let step = match self {
            DeviceControl::Mute => "look up the device's mute control",
            DeviceControl::Volume => "look up the device's volume control",
            DeviceControl::Balance => "look up the device's balance control",
        };
        TapError::Failed { step, status }
    }

    /// The control that was `found` on the default device of `side`, for a change that needs it.
    pub(crate) fn there<T>(self, side: AudioSide, found: Result<Option<T>, TapError>) -> Result<T> {
        let side = match side {
            AudioSide::Output => "output",
            AudioSide::Input => "input",
        };
        found?.ok_or_else(|| anyhow::anyhow!("this {side} device has no {} control", self.name()))
    }
}

/// Why the copy of an app's sound that plays a volume above 100 % or an equalizer does not run:
/// the app plays at most at 100 % and without its equalizer meanwhile. As text: the volume's
/// side of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoostProblem {
    /// A helper process in the app's process tree plays on its own; capturing the tree would
    /// multiply that sound too.
    Helper,
    /// The app plays on more than one output device.
    SeveralDevices,
    /// Toolcrab runs inside the app's process tree, so its own sound would be captured.
    StartedToolcrab,
    /// The system refused the capture of the app's sound, or ended it.
    CaptureFailed,
}

impl BoostProblem {
    const ALL: [BoostProblem; 4] = [
        BoostProblem::Helper,
        BoostProblem::SeveralDevices,
        BoostProblem::StartedToolcrab,
        BoostProblem::CaptureFailed,
    ];
}

impl std::fmt::Display for BoostProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            BoostProblem::Helper => "plays at 100 %: its sound comes from a helper process",
            BoostProblem::SeveralDevices => "plays at 100 %: it plays on several devices",
            BoostProblem::StartedToolcrab => "plays at 100 %: Toolcrab was started from it",
            BoostProblem::CaptureFailed => "plays at 100 %: the system stopped the boosted copy",
        })
    }
}

/// Output louder than this (about -60 dB) counts as audible.
pub const AUDIBLE_THRESHOLD: f32 = 0.001;

/// How many recent mono samples a tap keeps for the spectrum (twice what one read takes, so
/// the next buffer the audio thread writes never lands in the part being read).
pub const SAMPLE_RING: usize = 4096;

/// Gain, balance, levels and, while asked for, the latest mono samples, shared between a
/// tap's realtime audio thread and readers. The audio thread touches only the atomics, so it
/// never waits or allocates.
#[derive(Debug)]
pub struct TapMeter {
    /// The [`TapGain`] as one value ([`TapGain::to_bits`]); see [`TapMeter::level()`].
    level: AtomicU64,
    peak_in: AtomicU32,
    peak_out: AtomicU32,
    /// Like `peak_out`, read separately; see [`TapMeter::take_display_peak`].
    peak_display: AtomicU32,
    /// Microseconds after `started` of the last audible buffer, plus one (0 = never).
    last_audible: AtomicU64,
    started: Instant,
    /// The tap device's sample rate in Hz, as f32 bits (0: unknown).
    sample_rate: AtomicU32,
    /// Microseconds after `started` until which samples are kept, plus one (0 = never).
    samples_until: AtomicU64,
    /// Microseconds after `started` of the last kept buffer, plus one (0 = never).
    last_samples: AtomicU64,
    /// Mono samples (f32 bits), written round at `written` % [`SAMPLE_RING`].
    ring: Box<[AtomicU32]>,
    /// How many samples were ever written to `ring`.
    written: AtomicU64,
    /// 1 + the index in [`BoostProblem::ALL`] of why the boost is not in effect (0: none).
    boost_problem: AtomicU8,
    /// See [`TapMeter::kept_device()`].
    kept_device: Mutex<Option<String>>,
    /// The wanted equalizer curve, one [`band_bits`] per slot; see [`TapMeter::equalizer`].
    eq_bands: [[AtomicU32; 4]; BANDS],
    /// Bumped after `eq_bands` change.
    eq_generation: AtomicU32,
    /// See [`TapCounters`].
    hot: AtomicU64,
    limited: AtomicU64,
    gaps: AtomicU64,
    short: AtomicU64,
    starved: AtomicU64,
    /// Frames of the current run of starved buffers (see [`TapMeter::note_input`]).
    starved_run: AtomicU64,
    /// Raised when a run reached [`STARVED_RUN`]; see [`TapMeter::take_starved_run`].
    starved_flag: AtomicBool,
}

/// What a tap's audio thread counted since it started, to tell crackle causes apart. A meter
/// tap counts only `hot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TapCounters {
    /// Buffers whose input, as the app sent it, holds a sample above full scale.
    pub hot: u64,
    /// Buffers the limiter lowered ([`Mixdown::limited`]).
    pub limited: u64,
    /// IO cycles that did not start where the previous one ended (a skipped or late cycle).
    pub gaps: u64,
    /// IO cycles whose input holds another number of frames than the output.
    pub short: u64,
    /// Buffers whose input ends in exact zeros after sound ([`BufferEnd::Starved`]).
    pub starved: u64,
}

/// How an input buffer ends ([`buffer_end`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferEnd {
    /// Its last frame holds a sample that is not exactly 0.
    Sound,
    /// Its last frame is exactly 0 on every channel and an earlier sample is not: the stream
    /// may have been read before it was written.
    Starved,
    /// Every sample is exactly 0 (or there is none).
    Silent,
}

/// How `interleaved` (`channels` per frame, 0 counts as 1) ends.
pub fn buffer_end(interleaved: &[f32], channels: usize) -> BufferEnd {
    let channels = channels.max(1);
    let whole = interleaved.len() / channels * channels;
    let Some(last) = whole.checked_sub(channels) else {
        return BufferEnd::Silent;
    };
    if interleaved[last..whole].iter().any(|&sample| sample != 0.0) {
        BufferEnd::Sound
    } else if interleaved[..last].iter().any(|&sample| sample != 0.0) {
        BufferEnd::Starved
    } else {
        BufferEnd::Silent
    }
}

/// How long starved buffers must follow each other (silent ones in between do not break the
/// run, a buffer with sound at its end does) before the tap asks to be rebuilt.
pub const STARVED_RUN: Duration = Duration::from_secs(1);

/// Peak levels (0.0–1.0 and up) since the previous read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapLevels {
    pub input_peak: f32,
    pub output_peak: f32,
}

/// An equalizer slot for [`TapMeter`]'s atomics: the kind (0: unused), then the frequency, the gain
/// and the width as f32 bits.
fn band_bits(band: Option<EqBand>) -> [u32; 4] {
    let Some(band) = band else {
        return [0; 4];
    };
    let kind = match band.kind {
        BandKind::Peak => 1,
        BandKind::LowShelf => 2,
        BandKind::HighShelf => 3,
    };
    [kind, band.hz.to_bits(), band.db.to_bits(), band.q.to_bits()]
}

fn band_from_bits([kind, hz, db, q]: [u32; 4]) -> Option<EqBand> {
    let kind = match kind {
        1 => BandKind::Peak,
        2 => BandKind::LowShelf,
        3 => BandKind::HighShelf,
        _ => return None,
    };
    Some(EqBand {
        kind,
        hz: f32::from_bits(hz),
        db: f32::from_bits(db),
        q: f32::from_bits(q),
    })
}

/// How loud a tap plays its app: one state, written and read whole ([`TapMeter::set_level`],
/// [`TapMeter::level()`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapGain {
    /// The factor on the samples, never below 0.
    pub gain: f32,
    /// Whether the gain scales the volume the tapped streams (Linux) or sessions (Windows) had
    /// before the tap ([`relative_level`]) instead of replacing it. A macOS tap always scales the
    /// app's own sound, so there it changes nothing.
    pub relative: bool,
    /// The left/right balance, -1 (full left) through 0 (centre) to 1 (full right), in steps of 1 /
    /// [`BALANCE_STEPS`].
    pub balance: f32,
}

/// The steps of a packed balance from the centre to either side. Whole percents come back
/// exactly, and half a step is 126 dB below the app's sound.
const BALANCE_STEPS: f32 = 1_000_000.0;

impl TapGain {
    /// `gain` in place of the app's own volume, in the centre.
    pub fn centred(gain: f32) -> Self {
        Self {
            gain,
            relative: false,
            balance: 0.0,
        }
    }

    /// All three in one number: the gain's f32 bits in the low half, the flag in bit 32, the
    /// balance's steps from full left above it. A balance beyond ±1 is clamped, NaN is the
    /// centre.
    fn to_bits(self) -> u64 {
        let steps = (self.balance.clamp(-1.0, 1.0) * BALANCE_STEPS).round() as i32;
        let from_left = (steps + BALANCE_STEPS as i32) as u64;
        from_left << 33 | u64::from(self.relative) << 32 | u64::from(self.gain.to_bits())
    }

    /// With a gain never below 0 ([`TapGain::to_bits`] limits the balance).
    fn limited(self) -> Self {
        Self {
            gain: self.gain.max(0.0),
            ..self
        }
    }

    /// The state in `bits` ([`TapGain::to_bits`]).
    fn from_bits(bits: u64) -> Self {
        let steps = (bits >> 33) as i32 - BALANCE_STEPS as i32;
        Self {
            gain: f32::from_bits(bits as u32),
            relative: bits >> 32 & 1 != 0,
            balance: steps as f32 / BALANCE_STEPS,
        }
    }
}

impl TapMeter {
    /// A meter at [`TapGain::centred`] of `gain`.
    pub fn new(gain: f32) -> Self {
        Self::at(TapGain::centred(gain))
    }

    /// A meter whose first [`TapMeter::level()`] is `level`, within the limits of
    /// [`TapMeter::set_level`].
    pub fn at(level: TapGain) -> Self {
        Self {
            level: AtomicU64::new(level.limited().to_bits()),
            peak_in: AtomicU32::new(0),
            peak_out: AtomicU32::new(0),
            peak_display: AtomicU32::new(0),
            last_audible: AtomicU64::new(0),
            started: Instant::now(),
            sample_rate: AtomicU32::new(0),
            samples_until: AtomicU64::new(0),
            last_samples: AtomicU64::new(0),
            ring: (0..SAMPLE_RING).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU64::new(0),
            boost_problem: AtomicU8::new(0),
            kept_device: Mutex::new(None),
            eq_bands: Default::default(),
            eq_generation: AtomicU32::new(0),
            hot: AtomicU64::new(0),
            limited: AtomicU64::new(0),
            gaps: AtomicU64::new(0),
            short: AtomicU64::new(0),
            starved: AtomicU64::new(0),
            starved_run: AtomicU64::new(0),
            starved_flag: AtomicBool::new(false),
        }
    }

    /// Counts one buffer whose input holds a sample above full scale (called on the audio
    /// thread).
    pub fn count_hot(&self) {
        self.hot.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one buffer the limiter lowered (called on the audio thread).
    pub fn count_limited(&self) {
        self.limited.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one IO cycle that did not follow the previous one (called on the audio thread).
    pub fn count_gap(&self) {
        self.gaps.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one IO cycle whose input and output frame counts differ (called on the audio
    /// thread).
    pub fn count_short(&self) {
        self.short.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one buffer whose input ends starved (called on the audio thread).
    pub fn count_starved(&self) {
        self.starved.fetch_add(1, Ordering::Relaxed);
    }

    /// What the audio thread counted so far.
    pub fn counters(&self) -> TapCounters {
        TapCounters {
            hot: self.hot.load(Ordering::Relaxed),
            limited: self.limited.load(Ordering::Relaxed),
            gaps: self.gaps.load(Ordering::Relaxed),
            short: self.short.load(Ordering::Relaxed),
            starved: self.starved.load(Ordering::Relaxed),
        }
    }

    /// Notes how the tap's input buffer `interleaved` ends ([`buffer_end`]; called on the audio
    /// thread): a starved one is counted and lengthens the run, one with sound ends it, a silent
    /// one changes nothing. A run of [`STARVED_RUN`] at the sample rate (48 kHz when unknown)
    /// raises the flag [`TapMeter::take_starved_run`] reads and starts a new run.
    pub fn note_input(&self, interleaved: &[f32], channels: usize) {
        match buffer_end(interleaved, channels) {
            BufferEnd::Sound => self.starved_run.store(0, Ordering::Relaxed),
            BufferEnd::Silent => {}
            BufferEnd::Starved => {
                self.count_starved();
                let frames = (interleaved.len() / channels.max(1)) as u64;
                let run = self.starved_run.load(Ordering::Relaxed) + frames;
                let rate = self.sample_rate().unwrap_or(48_000.0);
                if run as f32 >= rate * STARVED_RUN.as_secs_f32() {
                    self.starved_flag.store(true, Ordering::Release);
                    self.starved_run.store(0, Ordering::Relaxed);
                } else {
                    self.starved_run.store(run, Ordering::Relaxed);
                }
            }
        }
    }

    /// True once a run of starved input buffers reached [`STARVED_RUN`] since the last call: the
    /// tap's stream is read ahead of where it is written, and a new tap heals it.
    pub fn take_starved_run(&self) -> bool {
        self.starved_flag.swap(false, Ordering::Acquire)
    }

    /// The equalizer curve the audio thread should play and its generation, which moves whenever it
    /// changes. A read racing [`TapMeter::set_equalizer`] may mix old and new values, each within
    /// its range; the generation then differs on the next read.
    pub fn equalizer(&self) -> (u32, EqCurve) {
        let generation = self.eq_generation.load(Ordering::Acquire);
        let bands = std::array::from_fn(|slot| {
            band_from_bits(std::array::from_fn(|part| {
                self.eq_bands[slot][part].load(Ordering::Relaxed)
            }))
        });
        (generation, EqCurve { bands })
    }

    /// Sets the equalizer curve (clamped); the generation moves only when the sound changes, so
    /// not from one flat curve to another.
    pub fn set_equalizer(&self, curve: EqCurve) {
        let curve = curve.clamped();
        if self.equalizer().1.sounds_like(&curve) {
            return;
        }
        for (slot, band) in self.eq_bands.iter().zip(curve.bands) {
            for (part, bits) in slot.iter().zip(band_bits(band)) {
                part.store(bits, Ordering::Relaxed);
            }
        }
        self.eq_generation.fetch_add(1, Ordering::Release);
    }

    /// The output device ([`OutputDevice::uid`]) the tapped apps play on because they kept it when
    /// the tap sent them to another one (`None`: they went, or the tap sends them nowhere).
    pub fn kept_device(&self) -> Option<String> {
        self.kept_device
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Sets what [`TapMeter::kept_device()`] returns.
    pub fn set_kept_device(&self, device: Option<String>) {
        *self
            .kept_device
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = device;
    }

    /// Why the gain above 1 or the equalizer is not applied (`None`: it is, neither is asked for,
    /// or the backend reports failures as a [`TapError`] only).
    pub fn boost_problem(&self) -> Option<BoostProblem> {
        let code = self.boost_problem.load(Ordering::Relaxed) as usize;
        code.checked_sub(1)
            .and_then(|index| BoostProblem::ALL.get(index).copied())
    }

    /// Sets what [`TapMeter::boost_problem()`] returns.
    pub fn set_boost_problem(&self, problem: Option<BoostProblem>) {
        let code = problem.map_or(0, |problem| {
            BoostProblem::ALL
                .iter()
                .position(|&known| known == problem)
                .map_or(0, |index| index as u8 + 1)
        });
        self.boost_problem.store(code, Ordering::Relaxed);
    }

    fn micros(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.started).as_micros() as u64
    }

    /// The tap device's sample rate in Hz (`None`: unknown).
    pub fn sample_rate(&self) -> Option<f32> {
        let rate = f32::from_bits(self.sample_rate.load(Ordering::Relaxed));
        (rate.is_finite() && rate > 0.0).then_some(rate)
    }

    /// Sets the sample rate (when the tap starts and when its device changes rate).
    pub fn set_sample_rate(&self, rate: f32) {
        self.sample_rate.store(rate.to_bits(), Ordering::Relaxed);
    }

    /// Asks the audio thread to keep the latest samples until `until`; it keeps none after.
    pub fn want_samples(&self, until: Instant) {
        self.samples_until
            .store(self.micros(until) + 1, Ordering::Relaxed);
    }

    /// Until when [`TapMeter::want_samples`] last asked for samples (`None`: never).
    pub fn samples_until(&self) -> Option<Instant> {
        let until = self.samples_until.load(Ordering::Relaxed);
        (until > 0).then(|| self.started + Duration::from_micros(until - 1))
    }

    /// Keeps one buffer's samples (called on the audio thread): `interleaved` holds `channels`
    /// channels per frame; each frame's mean × `gain` goes to the ring. Does nothing unless
    /// [`TapMeter::want_samples`] asked for samples until after `now`. No allocation, no lock.
    pub fn keep_samples(&self, interleaved: &[f32], channels: usize, gain: f32, now: Instant) {
        let now = self.micros(now);
        let until = self.samples_until.load(Ordering::Relaxed);
        if until == 0 || now >= until - 1 {
            return;
        }
        let channels = channels.max(1);
        let scale = gain / channels as f32;
        let start = self.written.load(Ordering::Relaxed);
        let mut count = 0u64;
        for frame in interleaved.chunks_exact(channels) {
            let mono = frame.iter().sum::<f32>() * scale;
            let slot = ((start + count) % SAMPLE_RING as u64) as usize;
            self.ring[slot].store(mono.to_bits(), Ordering::Relaxed);
            count += 1;
        }
        // Release: a reader that sees the new count sees the samples before it.
        self.written.store(start + count, Ordering::Release);
        self.last_samples.store(now + 1, Ordering::Relaxed);
    }

    /// Copies the latest `out.len()` (at most [`SAMPLE_RING`] / 2) kept samples into `out`, oldest
    /// first, zeros where fewer were kept (and past [`SAMPLE_RING`] / 2). False (and `out`
    /// untouched) when nothing was kept within `max_age` before `now`: the samples would be stale.
    pub fn latest_samples(&self, out: &mut [f32], now: Instant, max_age: Duration) -> bool {
        let last = self.last_samples.load(Ordering::Relaxed);
        if last == 0
            || !audible_within(
                Duration::from_micros(last - 1),
                Duration::from_micros(self.micros(now)),
                max_age,
            )
        {
            return false;
        }
        let wanted = out.len().min(SAMPLE_RING / 2);
        let end = self.written.load(Ordering::Acquire);
        let missing = (wanted as u64).saturating_sub(end) as usize;
        out.fill(0.0);
        for (index, target) in out[missing..wanted].iter_mut().enumerate() {
            let position = end - (wanted - missing) as u64 + index as u64;
            let slot = (position % SAMPLE_RING as u64) as usize;
            *target = f32::from_bits(self.ring[slot].load(Ordering::Relaxed));
        }
        true
    }

    /// The gain, the [`TapGain::relative`] flag and the balance as one [`TapMeter::set_level`]
    /// wrote them. Who needs more than one of them takes them from the same read.
    pub fn level(&self) -> TapGain {
        TapGain::from_bits(self.level.load(Ordering::Acquire))
    }

    /// Sets all of [`TapGain`] at once: the gain, never below 0, the `relative` flag and the
    /// balance, clamped to -1..=1 (NaN is the centre).
    pub fn set_level(&self, gain: f32, relative: bool, balance: f32) {
        let level = TapGain {
            gain,
            relative,
            balance,
        };
        self.level
            .store(level.limited().to_bits(), Ordering::Release);
    }

    /// Records one buffer's peaks (called on the audio thread).
    pub fn record(&self, peak_in: f32, peak_out: f32, now: Instant) {
        // Non-negative floats order like their bit patterns, so `fetch_max` on bits works.
        self.peak_in
            .fetch_max(peak_in.max(0.0).to_bits(), Ordering::Relaxed);
        self.peak_out
            .fetch_max(peak_out.max(0.0).to_bits(), Ordering::Relaxed);
        self.peak_display
            .fetch_max(peak_out.max(0.0).to_bits(), Ordering::Relaxed);
        if peak_out > AUDIBLE_THRESHOLD {
            let micros = now.saturating_duration_since(self.started).as_micros() as u64;
            self.last_audible.store(micros + 1, Ordering::Relaxed);
        }
    }

    /// The peaks since the previous call, which resets them.
    pub fn take_levels(&self) -> TapLevels {
        TapLevels {
            input_peak: f32::from_bits(self.peak_in.swap(0, Ordering::Relaxed)),
            output_peak: f32::from_bits(self.peak_out.swap(0, Ordering::Relaxed)),
        }
    }

    /// The output peak since the previous call of this method, which resets it. Independent of
    /// [`TapMeter::take_levels`].
    pub fn take_display_peak(&self) -> f32 {
        f32::from_bits(self.peak_display.swap(0, Ordering::Relaxed))
    }

    /// True when output was audible within `hold` before `now`.
    pub fn audible(&self, now: Instant, hold: Duration) -> bool {
        let stored = self.last_audible.load(Ordering::Relaxed);
        // Both times are cut to whole microseconds, so the comparison is exact at the boundary.
        let now = now.saturating_duration_since(self.started).as_micros() as u64;
        stored != 0
            && audible_within(
                Duration::from_micros(stored - 1),
                Duration::from_micros(now),
                hold,
            )
    }
}

/// True when the last audible moment (`last`, measured from the same start as `now`) is at most
/// `hold` ago.
pub fn audible_within(last: Duration, now: Duration, hold: Duration) -> bool {
    now.saturating_sub(last) <= hold
}

/// The largest absolute sample of a buffer (0.0 for an empty one).
pub fn peak_of(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
}

/// The input peak of a tap that hears its app only after the volume: `output_peak` undone by
/// `gain`, or `output_peak` itself when the gain is 0 or too small to undo. Finite for every
/// finite peak.
pub fn input_peak(output_peak: f32, gain: f32) -> f32 {
    let undone = output_peak / gain;
    if gain > 0.0 && undone.is_finite() {
        undone
    } else {
        output_peak
    }
}

/// How the samples of a captured buffer are stored, in the machine's byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
}

/// The largest absolute sample in the raw bytes of one buffer, whatever its channel layout
/// (`i16` full scale is 1.0). A trailing partial sample, NaN and infinity are skipped. No
/// allocation, so the realtime audio thread can call it.
pub fn peak_of_bytes(data: &[u8], format: SampleFormat) -> f32 {
    match format {
        SampleFormat::F32 => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes).abs())
            .filter(|sample| sample.is_finite())
            .fold(0.0, f32::max),
        SampleFormat::I16 => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| f32::from(i16::from_ne_bytes(*bytes)).abs() / 32768.0)
            .fold(0.0, f32::max),
    }
}

/// The factors a volume tap multiplies the left and right output channels with: the app's
/// gain and its balance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelGains {
    pub left: f32,
    pub right: f32,
}

impl ChannelGains {
    /// The gains for `gain` and `balance` (-1 full left ..= 1 full right; NaN is the centre,
    /// beyond ±1 is clamped) on a device with `channels` output channels. As the macOS balance
    /// slider: the side the balance moves away from fades linearly to 0, the other keeps
    /// `gain`, so nothing gets louder than `gain`. A device with fewer than two channels has
    /// no sides, so the balance is ignored there.
    pub fn new(gain: f32, balance: f32, channels: usize) -> Self {
        let balance = if balance.is_nan() {
            0.0
        } else {
            balance.clamp(-1.0, 1.0)
        };
        if channels < 2 {
            return Self {
                left: gain,
                right: gain,
            };
        }
        Self {
            left: gain * (1.0 - balance.max(0.0)),
            right: gain * (1.0 + balance.min(0.0)),
        }
    }
}

/// The amplitude factor a relative tap ([`TapGain::relative`]) leaves on a stream or session that
/// had the factor `before`: `before × gain`, so the app's own volume stays in the result. NaN or
/// below 0 in either is silence.
pub fn relative_level(before: f32, gain: f32) -> f32 {
    if before.is_nan() || gain.is_nan() {
        return 0.0;
    }
    before.max(0.0) * gain.max(0.0)
}

/// Whether two volumes on a scale whose 100 % is `norm` are within half a percent, so neither
/// is a change of the other.
pub fn same_volume(a: f64, b: f64, norm: f64) -> bool {
    (a - b).abs() <= norm / 200.0
}

/// The volume a relative tap keeps as an app's own (`before`) once it reads `observed` where
/// it last wrote `written`, `before × factor`, all on one scale whose 100 % is `norm`: `before`
/// while the two are within half a percent; else the volume was changed from outside, so
/// `observed ÷ factor`, at most `before` or 100 % (whichever is more): the app stays lowered
/// from the new volume and gets it back. A factor of 0 (or NaN) cannot be divided back, so
/// `observed` is the app's own then.
pub fn rebased_before(before: f64, written: f64, observed: f64, factor: f64, norm: f64) -> f64 {
    if same_volume(observed, written, norm) {
        return before;
    }
    if factor.is_nan() || factor <= 0.0 {
        return observed.max(0.0);
    }
    (observed.max(0.0) / factor).min(before.max(norm))
}

/// How one IO cycle of a volume tap plays the tap's frames on the output device, whatever its
/// layout (interleaved, one buffer per channel, or a mix). The device's channel 0 gets the input's
/// left, channel 1 its right (a mono input feeds both), each × its [`ChannelGains`]; a mono device
/// gets the mean of left and right; channels from 2 on (centre, surround) get silence, as macOS
/// plays stereo on a surround device. [`Mixdown::new`] scales a buffer whose result would go above
/// 1.0 by one factor to peak at 1.0, so boosting never clips and the balance between the sides
/// stays; [`Mixdown::limiter`] replaces that with a factor carried from buffer to buffer and a
/// ceiling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mixdown {
    /// The gains at the first frame (see [`Mixdown::gliding`]) and from frame `span` on.
    from: ChannelGains,
    gains: ChannelGains,
    span: usize,
    in_channels: usize,
    mono_device: bool,
    /// Frames played: those both the input and the longest output buffer hold.
    frames: usize,
    /// The limiter's factor at the first frame (see [`Mixdown::limiter`]) and from frame
    /// `scale_span` on.
    scale_from: f32,
    scale: f32,
    scale_span: usize,
    /// The largest absolute sample after the gains, before the limiter.
    loudest: f32,
    /// What the limiter keeps the output within (see [`Mixdown::limiter`]; 1.0 before it).
    ceiling: f32,
    /// The input's peak over the frames played.
    pub peak_in: f32,
}

impl Mixdown {
    /// `input` holds `in_channels` interleaved channels per frame (0 counts as 1); the device has
    /// `device_channels` output channels in buffers of at most `out_frames` frames.
    pub fn new(
        input: &[f32],
        in_channels: usize,
        gains: ChannelGains,
        device_channels: usize,
        out_frames: usize,
    ) -> Self {
        Self::gliding(
            input,
            in_channels,
            gains,
            gains,
            usize::MAX,
            device_channels,
            out_frames,
        )
    }

    /// Like [`Mixdown::new`], with the gains moving evenly from `from` to `gains` over the first
    /// `span` frames played (over all of them when they are fewer; `gains` exactly at the last of
    /// the span and after it), so a gain changed since the previous cycle is no step in the sound.
    /// No allocation: the realtime audio thread can call it.
    pub fn gliding(
        input: &[f32],
        in_channels: usize,
        from: ChannelGains,
        gains: ChannelGains,
        span: usize,
        device_channels: usize,
        out_frames: usize,
    ) -> Self {
        let in_channels = in_channels.max(1);
        let mut mix = Self {
            from,
            gains,
            span,
            in_channels,
            mono_device: device_channels < 2,
            frames: (input.len() / in_channels).min(out_frames),
            scale_from: 1.0,
            scale: 1.0,
            scale_span: usize::MAX,
            loudest: 0.0,
            ceiling: 1.0,
            peak_in: 0.0,
        };
        let mut loudest = 0.0f32;
        for (index, frame) in input.chunks_exact(in_channels).take(mix.frames).enumerate() {
            mix.peak_in = mix.peak_in.max(peak_of(frame));
            let (left, right) = mix.sides(frame, index);
            loudest = loudest.max(left.abs()).max(right.abs());
        }
        mix.loudest = loudest;
        if loudest > 1.0 {
            mix.scale = 1.0 / loudest;
            mix.scale_from = mix.scale;
        }
        mix
    }

    /// The limiter continuing from `previous`, its factor at the end of the previous buffer (1.0 at
    /// the start; not a number in (0, 1]: 1.0), at `sample_rate` Hz (not a positive number: 48
    /// kHz). `filtered_peak`: the input's peak before an equalizer that filtered it (`None`: the
    /// input is the app's own sound). It removes only what the gains and the equalizer add: with
    /// the app's own sound at gains of at most 1 the samples pass as they are, else the output
    /// stays within the larger of 1.0 and the app's own peak. It falls to this buffer's need over
    /// the first [`fade_frames`] frames (a sample still above the ceiling meanwhile is clipped to
    /// it) and rises back towards 1.0 by [`LIMITER_RELEASE_DB`] per second over the whole buffer,
    /// so a steady loud sound gets a steady factor and the factor never steps between buffers.
    pub fn limiter(mut self, previous: f32, sample_rate: f32, filtered_peak: Option<f32>) -> Self {
        let previous = if previous > 0.0 && previous <= 1.0 {
            previous
        } else {
            1.0
        };
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        let boosts = [self.from, self.gains]
            .iter()
            .any(|gains| gains.left > 1.0 || gains.right > 1.0);
        self.ceiling = match filtered_peak {
            None if !boosts => f32::INFINITY,
            filtered => filtered.unwrap_or(self.peak_in).max(1.0),
        };
        let need = if self.loudest > self.ceiling {
            self.ceiling / self.loudest
        } else {
            1.0
        };
        let release = 10f32.powf(LIMITER_RELEASE_DB / 20.0 * self.frames as f32 / rate);
        let target = need.min(previous * release).min(1.0);
        self.scale_span = if target < previous {
            fade_frames(rate, self.frames)
        } else {
            self.frames
        };
        self.scale_from = previous;
        self.scale = target;
        self
    }

    /// The limiter's factor at the last frame, for the next buffer's [`Mixdown::limiter`].
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// True when the limiter lowers any frame of this buffer.
    pub fn limited(&self) -> bool {
        self.frames > 0 && self.scale_from.min(self.scale) < 1.0
    }

    /// The limiter's factor at frame `index` of the frames played.
    fn scale_at(&self, index: usize) -> f32 {
        if self.scale_from == self.scale {
            return self.scale;
        }
        let span = self.scale_span.min(self.frames).max(1);
        let done = ((index + 1) as f32 / span as f32).min(1.0);
        self.scale_from + (self.scale - self.scale_from) * done
    }

    /// The gains at frame `index` of the frames played.
    fn gains_at(&self, index: usize) -> ChannelGains {
        if self.from == self.gains {
            return self.gains;
        }
        let span = self.span.min(self.frames).max(1);
        let done = (index + 1) as f32 / span as f32;
        let glide = |from: f32, to: f32| from + (to - from) * done.min(1.0);
        ChannelGains {
            left: glide(self.from.left, self.gains.left),
            right: glide(self.from.right, self.gains.right),
        }
    }

    /// Frame `index`'s left and right × its gains, before the limiter (a mono device: the
    /// mean twice).
    fn sides(&self, frame: &[f32], index: usize) -> (f32, f32) {
        let gains = self.gains_at(index);
        let (left, right) = (frame[0], frame[1.min(frame.len() - 1)]);
        if self.mono_device {
            let mean = (left + right) / 2.0 * gains.left;
            (mean, mean)
        } else {
            (left * gains.left, right * gains.right)
        }
    }

    /// Writes one output buffer that holds `channels` interleaved channels per frame (1 for a
    /// buffer of a planar layout), the first being the device's channel `first`; samples past
    /// the frames played, or past the last whole frame, are silenced. Returns its peak.
    pub fn render(&self, input: &[f32], output: &mut [f32], first: usize, channels: usize) -> f32 {
        let channels = channels.max(1);
        let frames = self.frames.min(output.len() / channels);
        let mut peak = 0.0f32;
        let source = input.chunks_exact(self.in_channels);
        let frames_out = output.chunks_exact_mut(channels).zip(source).take(frames);
        for (index, (target, frame)) in frames_out.enumerate() {
            let (left, right) = self.sides(frame, index);
            let scale = self.scale_at(index);
            for (offset, sample) in target.iter_mut().enumerate() {
                *sample = match first + offset {
                    0 => (left * scale).clamp(-self.ceiling, self.ceiling),
                    1 => (right * scale).clamp(-self.ceiling, self.ceiling),
                    _ => 0.0,
                };
                peak = peak.max(sample.abs());
            }
        }
        output[frames * channels..].fill(0.0);
        peak
    }
}

/// How fast the limiter's factor rises back towards 1.0 once the sound is quieter, in dB per second
/// ([`Mixdown::limiter`]).
pub const LIMITER_RELEASE_DB: f32 = 3.0;

/// How long a volume tap fades its sound in when it starts and out when it closes.
pub const TAP_FADE: Duration = Duration::from_millis(3);

/// The frames a [`TAP_FADE`] fade takes at `sample_rate` within a buffer of `frames`: at least 1,
/// at most `frames` (a buffer shorter than the fade fades over all of it). A rate that is not a
/// positive number fades over the whole buffer.
pub fn fade_frames(sample_rate: f32, frames: usize) -> usize {
    let frames = frames.max(1);
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return frames;
    }
    let fade = (sample_rate * TAP_FADE.as_secs_f32()).round() as usize;
    fade.clamp(1, frames)
}

/// An active watch; dropping it removes the listeners.
pub trait AudioWatch: Send {}

/// How long a burst of change notifications is merged.
pub const MERGE_WINDOW: Duration = Duration::from_millis(200);

/// A burst never delays an update longer than this, even if notifications keep coming.
pub const MAX_MERGE: Duration = Duration::from_secs(1);

/// After a first notification, swallows further ones until `window` passes without any (or
/// `max` in total). False when the channel closed.
pub fn merge_burst(notifications: &Receiver<()>, window: Duration, max: Duration) -> bool {
    let deadline = Instant::now() + max;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        match notifications.recv_timeout(window.min(left)) {
            Ok(()) => continue,
            Err(RecvTimeoutError::Timeout) => return true,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// A device balance (0 full left, 0.5 the centre, 1 full right) clamped to 0..=1; `None` for
/// NaN, which a caller refuses before touching a device.
pub fn checked_balance(value: f32) -> Option<f32> {
    (!value.is_nan()).then(|| value.clamp(0.0, 1.0))
}

/// A device volume clamped to 0..=1; NaN is 0.
pub fn clamp_volume(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// The balance (0 full left, 0.5 the centre, 1 full right) of a device whose left channels
/// are at `left` and right ones at `right` on average, as PulseAudio's `pa_cvolume_get_balance`
/// on Toolcrab's scale. Equal sides, silent ones too, are the centre.
pub fn balance_of_sides(left: f64, right: f64) -> f32 {
    let pulse = if left == right {
        0.0
    } else if left > right {
        right / left - 1.0
    } else {
        1.0 - left / right
    };
    ((pulse + 1.0) / 2.0) as f32
}

/// The left and right levels that give `balance` (clamped to 0..=1) while the louder of
/// `left` and `right` stays where it is, so the overall volume does not change.
pub fn sides_with_balance(left: f64, right: f64, balance: f32) -> (f64, f64) {
    let pulse = f64::from(balance.clamp(0.0, 1.0)) * 2.0 - 1.0;
    let loudest = left.max(right);
    if pulse <= 0.0 {
        (loudest, (pulse + 1.0) * loudest)
    } else {
        ((1.0 - pulse) * loudest, loudest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equalizer::EqGains;

    const FRESH: Duration = Duration::from_millis(200);

    fn device(uid: &str, transport: Transport) -> DeviceFacts {
        DeviceFacts {
            uid: uid.into(),
            transport,
            related: Vec::new(),
        }
    }

    #[test]
    fn the_bluetooth_address_is_found_in_every_systems_uid() {
        let address = Some("001B66AABBCC".to_string());
        for uid in [
            "00-1B-66-AA-BB-CC:input",
            "00-1b-66-aa-bb-cc:output",
            "00-1B-66-AA-BB-CC",
            "bluez_output.00_1B_66_AA_BB_CC.1",
            "bluez_input.00:1B:66:AA:BB:CC.0",
            "bluez_source.00_1B_66_AA_BB_CC.headset_head_unit",
            "bluez_sink.00_1B_66_AA_BB_CC.a2dp_sink",
        ] {
            assert_eq!(bluetooth_address(uid), address, "{uid}");
        }
    }

    #[test]
    fn nothing_but_six_hex_pairs_with_one_separator_is_an_address() {
        for uid in [
            "",
            "BuiltInMicrophoneDevice",
            "00-1B-66-AA-BB",
            "00-1B-66-AA-BB-C",
            "00-1B-66_AA-BB-CC",
            "00 1B 66 AA BB CC",
            "001B66AABBCC",
            "00-1B-66-AA-BB-CG",
            "A00-1B-66-AA-BB-CC",
            "00-1B-66-AA-BB-CCD",
            "AppleUSBAudioEngine:Vendor:Headset:1234:1,2",
            "é-00-1B-66-AA-BB",
        ] {
            assert_eq!(bluetooth_address(uid), None, "{uid}");
        }
        assert_eq!(
            bluetooth_address("é00-1B-66-AA-BB-CCé").as_deref(),
            Some("001B66AABBCC"),
            "non-hex neighbours, also outside ASCII"
        );
        assert_eq!(
            bluetooth_address("x:00-1B-66-AA-BB-CC:y:11-22-33-44-55-66").as_deref(),
            Some("001B66AABBCC"),
            "the first"
        );
    }

    #[test]
    fn a_headsets_own_microphone_and_its_output_are_one_headset() {
        use Transport::Bluetooth;
        let output = device("00-1B-66-AA-BB-CC:output", Bluetooth);
        let input = device("00-1B-66-AA-BB-CC:input", Bluetooth);
        assert!(one_bluetooth_headset(&input, &output), "by the address");
        assert!(
            one_bluetooth_headset(&output, &output),
            "one device, both ways"
        );
        let linux_in = device("bluez_input.00_1B_66_AA_BB_CC.0", Bluetooth);
        let linux_out = device("bluez_output.00_1B_66_AA_BB_CC.1", Bluetooth);
        assert!(one_bluetooth_headset(&linux_in, &linux_out));
        let related_in = DeviceFacts {
            related: vec!["opaque-out".into()],
            ..device("opaque-in", Bluetooth)
        };
        let related_out = device("opaque-out", Bluetooth);
        assert!(one_bluetooth_headset(&related_in, &related_out), "related");
        assert!(
            one_bluetooth_headset(&related_out, &related_in),
            "either way"
        );
    }

    #[test]
    fn any_other_pair_is_no_headset_in_call_mode() {
        use Transport::*;
        let headset_out = device("00-1B-66-AA-BB-CC:output", Bluetooth);
        let headset_in = device("00-1B-66-AA-BB-CC:input", Bluetooth);
        let built_in_mic = device("BuiltInMicrophoneDevice", Other);
        let speakers = DeviceFacts {
            related: vec!["BuiltInMicrophoneDevice".into()],
            ..device("BuiltInSpeakerDevice", BuiltInSpeakers)
        };
        assert!(
            !one_bluetooth_headset(&built_in_mic, &headset_out),
            "the headset plays, another microphone records"
        );
        assert!(
            !one_bluetooth_headset(&headset_in, &speakers),
            "the headset records, the speakers play: they are not in a call mode"
        );
        let other_in = device("11-22-33-44-55-66:input", Bluetooth);
        assert!(
            !one_bluetooth_headset(&other_in, &headset_out),
            "two headsets"
        );
        let usb = device("AppleUSBAudioEngine:Vendor:Headset:1234:1,2", Usb);
        assert!(!one_bluetooth_headset(&usb, &usb), "a USB headset");
        let wired = device("BuiltInHeadphoneOutputDevice", Headphones);
        assert!(!one_bluetooth_headset(&built_in_mic, &wired), "wired");
        let mut unknown_transport = headset_in.clone();
        unknown_transport.transport = Other;
        assert!(!one_bluetooth_headset(&unknown_transport, &headset_out));
        let no_ids = device("", Bluetooth);
        assert!(!one_bluetooth_headset(&no_ids, &no_ids), "no ids");
        let related_to_nothing = DeviceFacts {
            related: vec![String::new()],
            ..device("opaque", Bluetooth)
        };
        assert!(!one_bluetooth_headset(&related_to_nothing, &no_ids));
        assert!(!one_bluetooth_headset(&no_ids, &related_to_nothing));
        let unrelated = device("opaque-2", Bluetooth);
        assert!(!one_bluetooth_headset(&unrelated, &related_to_nothing));
        assert!(
            !one_bluetooth_headset(&speakers, &built_in_mic),
            "related but not Bluetooth"
        );
    }

    #[test]
    fn the_meter_keeps_each_boost_problem_until_it_is_cleared() {
        let meter = TapMeter::new(1.5);
        assert_eq!(meter.boost_problem(), None);
        for problem in BoostProblem::ALL {
            meter.set_boost_problem(Some(problem));
            assert_eq!(meter.boost_problem(), Some(problem));
        }
        meter.set_boost_problem(None);
        assert_eq!(meter.boost_problem(), None);
    }

    #[test]
    fn a_volume_changed_from_outside_under_a_relative_tap_becomes_the_apps_own() {
        let near = |got: f64, want: f64| (got - want).abs() < 1e-9;
        assert_eq!(rebased_before(0.6, 0.12, 0.12, 0.2, 1.0), 0.6, "as written");
        assert_eq!(
            rebased_before(0.6, 0.12, 0.124, 0.2, 1.0),
            0.6,
            "within half a percent: rounding"
        );
        assert!(near(rebased_before(0.6, 0.12, 0.126, 0.2, 1.0), 0.63));
        assert!(
            near(rebased_before(0.6, 0.12, 0.06, 0.2, 1.0), 0.3),
            "turned down"
        );
        assert_eq!(rebased_before(0.6, 0.12, 0.0, 0.2, 1.0), 0.0, "muted");
        assert_eq!(
            rebased_before(0.6, 0.12, 0.5, 0.2, 1.0),
            1.0,
            "no louder than 100 %"
        );
        assert_eq!(
            rebased_before(1.5, 0.3, 0.4, 0.2, 1.0),
            1.5,
            "or than it was, when that was more"
        );
        assert_eq!(
            rebased_before(0.6, 0.0, 0.3, 0.0, 1.0),
            0.3,
            "silenced: as is"
        );
        assert_eq!(rebased_before(0.6, 0.0, 0.3, f64::NAN, 1.0), 0.3);
        assert_eq!(rebased_before(0.6, 0.0, 0.3, -1.0, 1.0), 0.3);
        assert_eq!(rebased_before(0.6, 0.0, -0.3, 0.0, 1.0), 0.0);
        assert_eq!(
            rebased_before(39321.0, 19661.0, 13107.0, 0.5, 65536.0),
            26214.0,
            "a raw scale"
        );
    }

    #[test]
    fn a_relative_level_scales_the_volume_before() {
        assert_eq!(relative_level(0.3, 1.0), 0.3, "gain 1 is the identity");
        assert_eq!(relative_level(0.3, 0.0), 0.0);
        assert_eq!(relative_level(0.0, 0.5), 0.0, "silent before stays silent");
        assert!((relative_level(0.3, 0.04) - 0.012).abs() < 1e-7);
        assert_eq!(
            relative_level(1.0, 0.04),
            0.04,
            "as an absolute gain at 100 %"
        );
        assert_eq!(relative_level(1.5, 0.5), 0.75, "above 1 before is kept");
        for (before, gain) in [(f32::NAN, 1.0), (1.0, f32::NAN), (-1.0, 1.0), (1.0, -1.0)] {
            assert_eq!(relative_level(before, gain), 0.0, "{before} × {gain}");
        }
        let meter = TapMeter::new(0.5);
        assert!(!meter.level().relative, "absolute until asked");
        meter.set_level(0.5, true, 0.0);
        assert!(meter.level().relative);
        meter.set_level(0.5, false, 0.0);
        assert!(!meter.level().relative);
    }

    #[test]
    fn the_meter_names_the_device_its_apps_kept_until_cleared() {
        let meter = TapMeter::new(1.0);
        assert_eq!(meter.kept_device(), None);
        meter.set_kept_device(Some("speakers".into()));
        assert_eq!(meter.kept_device().as_deref(), Some("speakers"));
        meter.set_kept_device(None);
        assert_eq!(meter.kept_device(), None);
    }

    #[test]
    fn unique_apps_keep_each_id_once_with_its_lowest_pid_sorted_by_name_then_id() {
        let app = |pid: u32, id: Option<&str>, name: &str| AppInfo {
            pid: crate::Pid(pid),
            app_id: id.map(crate::AppId::parse),
            name: name.into(),
        };
        let apps = unique_apps([
            app(30, Some("exe:/b"), "beta"),
            app(10, None, "no id"),
            app(20, Some("exe:/b"), "beta"),
            app(40, Some("exe:/b"), "beta"),
            app(5, Some("exe:/a2"), "Alpha"),
            app(6, Some("exe:/a1"), "alpha"),
        ]);
        assert_eq!(
            apps,
            [
                app(6, Some("exe:/a1"), "alpha"),
                app(5, Some("exe:/a2"), "Alpha"),
                app(20, Some("exe:/b"), "beta"),
            ]
        );
        assert!(unique_apps([]).is_empty());
        assert!(unique_apps([app(1, None, "x")]).is_empty());
    }

    #[test]
    fn samples_are_kept_only_while_asked_for() {
        let meter = TapMeter::new(1.0);
        let now = Instant::now();
        let mut out = [9.0f32; 4];
        meter.keep_samples(&[0.5, 0.5], 1, 1.0, now);
        assert!(!meter.latest_samples(&mut out, now, FRESH), "never asked");
        assert_eq!(out, [9.0; 4], "untouched");
        assert_eq!(meter.samples_until(), None);
        let asked = now + Duration::from_millis(600);
        meter.want_samples(asked);
        let until = meter.samples_until().expect("asked");
        assert!(until <= asked && asked - until < Duration::from_micros(1));
        meter.keep_samples(&[0.25, 0.5], 1, 1.0, now);
        assert!(meter.latest_samples(&mut out, now, FRESH));
        assert_eq!(out, [0.0, 0.0, 0.25, 0.5], "padded at the front");
        let later = now + Duration::from_millis(700);
        meter.keep_samples(&[1.0], 1, 1.0, later);
        assert!(meter.latest_samples(&mut out, now, FRESH));
        assert_eq!(
            out,
            [0.0, 0.0, 0.25, 0.5],
            "the lease ran out: nothing new kept"
        );
        assert!(
            !meter.latest_samples(&mut out, now + Duration::from_secs(1), FRESH),
            "stale"
        );
    }

    #[test]
    fn kept_samples_are_the_mean_of_the_channels_times_the_gain() {
        let meter = TapMeter::new(1.0);
        let now = Instant::now();
        meter.want_samples(now + Duration::from_secs(1));
        meter.keep_samples(&[1.0, 0.0, 0.5, 0.5, -1.0, -1.0, 0.3], 2, 0.5, now);
        let mut out = [0.0f32; 3];
        assert!(meter.latest_samples(&mut out, now, FRESH));
        assert_eq!(
            out,
            [0.25, 0.25, -0.5],
            "an incomplete last frame is dropped"
        );
        meter.keep_samples(&[], 2, 1.0, now);
        meter.keep_samples(&[0.75], 0, 1.0, now);
        let mut out = [0.0f32; 2];
        assert!(meter.latest_samples(&mut out, now, FRESH));
        assert_eq!(out, [-0.5, 0.75], "no channels counts as one");
    }

    #[test]
    fn the_ring_keeps_the_newest_samples_across_its_end() {
        let meter = TapMeter::new(1.0);
        let now = Instant::now();
        meter.want_samples(now + Duration::from_secs(1));
        let block: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        for _ in 0..5 {
            meter.keep_samples(&block, 1, 1.0, now);
        }
        let mut out = vec![0.0f32; SAMPLE_RING / 2];
        assert!(meter.latest_samples(&mut out, now, FRESH));
        let expected: Vec<f32> = (0..SAMPLE_RING / 2)
            .map(|i| ((5000 - SAMPLE_RING / 2 + i) % 1000) as f32)
            .collect();
        assert_eq!(out, expected);
        let mut too_many = vec![7.0f32; SAMPLE_RING];
        assert!(meter.latest_samples(&mut too_many, now, FRESH));
        assert_eq!(
            too_many[..SAMPLE_RING / 2],
            expected[..],
            "at most half the ring"
        );
        assert!(too_many[SAMPLE_RING / 2..].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn the_sample_rate_is_unknown_until_set() {
        let meter = TapMeter::new(1.0);
        assert_eq!(meter.sample_rate(), None);
        meter.set_sample_rate(48_000.0);
        assert_eq!(meter.sample_rate(), Some(48_000.0));
        meter.set_sample_rate(f32::NAN);
        assert_eq!(meter.sample_rate(), None);
        meter.set_sample_rate(0.0);
        assert_eq!(meter.sample_rate(), None);
    }

    /// The same gain on every channel.
    fn plain(gain: f32) -> ChannelGains {
        ChannelGains {
            left: gain,
            right: gain,
        }
    }

    #[test]
    fn our_own_devices_and_inputs_are_not_listed() {
        assert!(is_listed_output("BuiltInSpeakerDevice", 1));
        assert!(
            !is_listed_output("BuiltInMicrophoneDevice", 0),
            "input only"
        );
        assert!(
            !is_listed_output("org.toolcrab.Toolcrab.tap.1234", 2),
            "our tap aggregate"
        );
        assert!(
            is_listed_output("org.toolcrabber.other", 1),
            "only our exact prefix"
        );
    }
    use std::sync::mpsc;
    use std::thread;

    const WINDOW: Duration = Duration::from_millis(40);

    #[test]
    fn peak_of_takes_the_loudest_sample_either_sign() {
        assert_eq!(peak_of(&[]), 0.0);
        assert_eq!(peak_of(&[0.0, 0.0]), 0.0);
        assert_eq!(peak_of(&[0.2, -0.7, 0.5]), 0.7);
        assert_eq!(peak_of(&[1.5]), 1.5, "not clamped");
    }

    #[test]
    fn an_input_peak_is_the_output_undone_by_the_gain_and_always_finite() {
        assert_eq!(input_peak(0.25, 0.5), 0.5);
        assert_eq!(input_peak(0.25, 1.0), 0.25);
        assert_eq!(input_peak(1.0, 2.0), 0.5, "a boost is undone too");
        assert_eq!(input_peak(0.25, 0.0), 0.25, "muted: the output itself");
        assert_eq!(input_peak(0.0, 0.0), 0.0);
        let small = input_peak(1.0, f32::MIN_POSITIVE);
        assert_eq!(small, 1.0 / f32::MIN_POSITIVE, "small, yet undone");
        let tiny = f32::from_bits(1);
        assert_eq!(input_peak(1.0, tiny), 1.0, "too small to undo");
        for peak in [0.0, 1e-6, 0.5, 1.0, 4.0] {
            for gain in [0.0, -0.0, tiny, f32::MIN_POSITIVE, 1.0, 4.0, -1.0, f32::NAN] {
                assert!(input_peak(peak, gain).is_finite(), "{peak} by {gain}");
            }
        }
    }

    fn f32_bytes(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_ne_bytes()).collect()
    }

    fn i16_bytes(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_ne_bytes()).collect()
    }

    /// The peak over several buffers, as the input callback takes it.
    fn peak_over(buffers: &[Vec<u8>], format: SampleFormat) -> f32 {
        buffers
            .iter()
            .map(|data| peak_of_bytes(data, format))
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_float_buffer_peak_is_its_loudest_sample_in_any_layout() {
        use SampleFormat::F32;
        assert_eq!(peak_of_bytes(&[], F32), 0.0, "an empty buffer");
        assert_eq!(peak_of_bytes(&f32_bytes(&[0.0; 512]), F32), 0.0, "silence");
        assert_eq!(
            peak_of_bytes(&f32_bytes(&[-0.25]), F32),
            0.25,
            "one mono frame"
        );
        let stereo = f32_bytes(&[0.1, -0.4, 0.3, 0.2]);
        assert_eq!(
            peak_of_bytes(&stereo, F32),
            0.4,
            "interleaved, right channel"
        );
        let planar = [f32_bytes(&[0.1, 0.3]), f32_bytes(&[-0.4, 0.2])];
        assert_eq!(peak_over(&planar, F32), 0.4, "one buffer per channel");
        let mut six = vec![0.05f32; 6 * 64];
        six[6 * 40 + 5] = -0.9;
        assert_eq!(
            peak_of_bytes(&f32_bytes(&six), F32),
            0.9,
            "5.1, last channel"
        );
        let six_planar: Vec<Vec<u8>> = (0..6)
            .map(|channel| f32_bytes(&[channel as f32 / 8.0; 32]))
            .collect();
        assert_eq!(peak_over(&six_planar, F32), 0.625, "the sixth buffer");
        assert!(peak_over(&[], F32) == 0.0, "no buffers at all");
    }

    #[test]
    fn a_float_buffer_keeps_clipping_and_skips_garbage() {
        use SampleFormat::F32;
        assert_eq!(
            peak_of_bytes(&f32_bytes(&[1.0, -1.0]), F32),
            1.0,
            "full scale"
        );
        assert_eq!(
            peak_of_bytes(&f32_bytes(&[0.5, -1.75]), F32),
            1.75,
            "clipping shows"
        );
        let garbage = f32_bytes(&[f32::NAN, 0.3, f32::INFINITY, f32::NEG_INFINITY]);
        assert_eq!(peak_of_bytes(&garbage, F32), 0.3);
        assert_eq!(
            peak_of_bytes(&f32_bytes(&[f32::NAN]), F32),
            0.0,
            "NaN alone"
        );
        let mut partial = f32_bytes(&[0.2]);
        partial.extend([0xff, 0xff, 0x7f]);
        assert_eq!(peak_of_bytes(&partial, F32), 0.2, "a cut sample is skipped");
        assert_eq!(
            peak_of_bytes(&[0x00, 0x00, 0x80], F32),
            0.0,
            "shorter than one"
        );
    }

    #[test]
    fn an_int16_buffer_peak_is_scaled_to_full_scale_one() {
        use SampleFormat::I16;
        assert_eq!(peak_of_bytes(&[], I16), 0.0);
        assert_eq!(peak_of_bytes(&i16_bytes(&[0; 256]), I16), 0.0, "silence");
        assert_eq!(
            peak_of_bytes(&i16_bytes(&[i16::MIN]), I16),
            1.0,
            "most negative"
        );
        assert_eq!(
            peak_of_bytes(&i16_bytes(&[i16::MAX]), I16),
            32767.0 / 32768.0,
            "most positive is just under one"
        );
        assert_eq!(peak_of_bytes(&i16_bytes(&[100, -16384, 50]), I16), 0.5);
        let planar = [i16_bytes(&[1, 2]), i16_bytes(&[-8192, 3])];
        assert_eq!(peak_over(&planar, I16), 0.25, "one buffer per channel");
        let six: Vec<i16> = (0..6 * 10)
            .map(|i| if i == 59 { 16384 } else { 1 })
            .collect();
        assert_eq!(peak_of_bytes(&i16_bytes(&six), I16), 0.5, "5.1, last frame");
        assert_eq!(peak_of_bytes(&[0x7f], I16), 0.0, "half a sample");
    }

    #[test]
    fn display_peak_and_levels_are_read_independently() {
        let meter = TapMeter::new(1.0);
        let now = Instant::now();
        meter.record(0.4, 0.3, now);
        meter.record(0.1, 0.6, now);
        assert_eq!(meter.take_levels().output_peak, 0.6);
        assert_eq!(meter.take_display_peak(), 0.6, "not stolen by take_levels");
        assert_eq!(meter.take_display_peak(), 0.0, "reset by its own read");
        meter.record(0.0, 0.2, now);
        assert_eq!(meter.take_display_peak(), 0.2);
        assert_eq!(
            meter.take_levels().output_peak,
            0.2,
            "not stolen by the display"
        );
    }

    #[test]
    fn quiet_channel_ends_the_burst_after_one_window() {
        let (_sender, receiver) = mpsc::channel::<()>();
        let started = Instant::now();
        assert!(merge_burst(&receiver, WINDOW, Duration::from_secs(5)));
        let took = started.elapsed();
        assert!(took >= WINDOW && took < WINDOW * 5, "{took:?}");
    }

    #[test]
    fn queued_notifications_are_swallowed() {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..100 {
            sender.send(()).unwrap();
        }
        assert!(merge_burst(&receiver, WINDOW, Duration::from_secs(5)));
        assert!(receiver.try_recv().is_err(), "nothing left over");
    }

    #[test]
    fn endless_notifications_stop_at_max() {
        let (sender, receiver) = mpsc::channel();
        let feeder = thread::spawn(move || {
            for _ in 0..200 {
                if sender.send(()).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let started = Instant::now();
        assert!(merge_burst(&receiver, WINDOW, Duration::from_millis(150)));
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(150) && took < Duration::from_millis(400),
            "{took:?}"
        );
        drop(receiver);
        feeder.join().unwrap();
    }

    #[test]
    fn closed_channel_reports_false() {
        let (sender, receiver) = mpsc::channel::<()>();
        drop(sender);
        assert!(!merge_burst(&receiver, WINDOW, Duration::from_secs(5)));
    }

    #[test]
    fn unity_gain_copies_samples_and_reports_peaks() {
        let input = [0.5, -0.25, 0.0, -0.75];
        let (out, peak_in, peak_out) = play(&input, 1, &[(1, 4)], 1.0, 0.0);
        assert_eq!(out, [input.to_vec()]);
        assert_eq!((peak_in, peak_out), (0.75, 0.75));
    }

    #[test]
    fn gain_scales_down_and_zero_silences() {
        let input = [0.5, -1.0];
        let (out, peak_in, peak_out) = play(&input, 1, &[(1, 2)], 0.04, 0.0);
        assert_eq!(out, [vec![0.02, -0.04]]);
        assert_eq!((peak_in, peak_out), (1.0, 0.04));
        let (out, peak_in, peak_out) = play(&input, 1, &[(1, 2)], 0.0, 0.0);
        assert_eq!(out, [vec![0.0, -0.0]]);
        assert_eq!((peak_in, peak_out), (1.0, 0.0));
    }

    #[test]
    fn boost_up_to_full_scale_is_not_limited() {
        let (out, _, peak_out) = play(&[0.4, -0.25], 1, &[(1, 2)], 2.0, 0.0);
        assert_eq!(out, [vec![0.8, -0.5]]);
        assert_eq!(peak_out, 0.8);
        let (out, _, peak_out) = play(&[0.5], 1, &[(1, 1)], 2.0, 0.0);
        assert_eq!(out, [vec![1.0]], "exactly full scale");
        assert_eq!(peak_out, 1.0);
    }

    #[test]
    fn boost_above_full_scale_is_limited_to_one_keeping_proportions() {
        let (out, peak_in, peak_out) = play(&[0.8, -0.4], 1, &[(1, 2)], 2.0, 0.0);
        assert_eq!(out, [vec![1.0, -0.5]]);
        assert_eq!((peak_in, peak_out), (0.8, 1.0));
    }

    #[test]
    fn balance_fades_the_far_side_linearly_and_never_boosts() {
        let gains = |gain, balance| {
            let g = ChannelGains::new(gain, balance, 2);
            (g.left, g.right)
        };
        assert_eq!(gains(1.0, 0.0), (1.0, 1.0), "centre");
        assert_eq!(gains(1.0, 1.0), (0.0, 1.0), "full right");
        assert_eq!(gains(1.0, -1.0), (1.0, 0.0), "full left");
        assert_eq!(gains(1.0, 0.25), (0.75, 1.0));
        assert_eq!(gains(1.0, -0.5), (1.0, 0.5));
        assert_eq!(gains(0.5, 0.5), (0.25, 0.5), "on top of the volume");
        assert_eq!(gains(2.0, -0.25), (2.0, 1.5), "a boost keeps its side");
        assert_eq!(gains(0.0, 0.7), (0.0, 0.0), "silent stays silent");
        assert_eq!(gains(1.0, 3.0), gains(1.0, 1.0), "clamped");
        assert_eq!(gains(1.0, f32::NEG_INFINITY), gains(1.0, -1.0));
        assert_eq!(gains(1.0, f32::NAN), gains(1.0, 0.0), "NaN is the centre");
    }

    #[test]
    fn a_device_without_two_channels_ignores_the_balance() {
        for channels in [0, 1] {
            assert_eq!(ChannelGains::new(0.5, 1.0, channels), plain(0.5));
            assert_eq!(ChannelGains::new(0.5, -1.0, channels), plain(0.5));
        }
        assert_ne!(ChannelGains::new(0.5, 1.0, 2), plain(0.5));
        assert_ne!(ChannelGains::new(0.5, 1.0, 6), plain(0.5));
    }

    #[test]
    fn interleaved_stereo_gets_left_and_right_gains_by_position() {
        let input = [0.5, 0.5, -0.5, -0.5, 0.25, 0.25];
        for (gain, balance, left, right) in [
            (1.0, 0.0, 1.0, 1.0),
            (1.0, 1.0, 0.0, 1.0),
            (1.0, -1.0, 1.0, 0.0),
            (0.5, 0.5, 0.25, 0.5),
            (0.5, -0.5, 0.5, 0.25),
            (0.0, -0.5, 0.0, 0.0),
        ] {
            let (out, peak_in, peak_out) = play(&input, 2, &[(2, 6)], gain, balance);
            let want: Vec<f32> = input
                .iter()
                .enumerate()
                .map(|(i, s)| s * if i % 2 == 0 { left } else { right })
                .collect();
            assert_eq!(out, [want], "{gain} {balance}");
            assert_eq!(peak_in, 0.5);
            assert_eq!(peak_out, 0.5 * f32::max(left, right), "{gain} {balance}");
        }
    }

    #[test]
    fn the_limiter_uses_the_louder_side_after_the_balance() {
        let (out, peak_in, peak_out) = play(&[0.9, 0.4, 0.9, -0.25], 2, &[(2, 4)], 2.0, 1.0);
        assert_eq!(
            out,
            [vec![0.0, 0.8, 0.0, -0.5]],
            "0.4 × 2 is under full scale"
        );
        assert_eq!((peak_in, peak_out), (0.9, 0.8));
        let (out, peak_in, peak_out) = play(&[0.1, 0.8, 0.1, -0.4], 2, &[(2, 4)], 2.0, 1.0);
        assert_eq!(out, [vec![0.0, 1.0, 0.0, -0.5]]);
        assert_eq!((peak_in, peak_out), (0.8, 1.0));
    }

    /// Plays one tap buffer (`in_channels` interleaved) on output buffers given as
    /// (channels, samples), as `copy_with_gain` does. Returns the buffers and the peaks.
    fn play(
        input: &[f32],
        in_channels: usize,
        layout: &[(usize, usize)],
        gain: f32,
        balance: f32,
    ) -> (Vec<Vec<f32>>, f32, f32) {
        let mut outputs: Vec<Vec<f32>> = layout.iter().map(|&(_, n)| vec![9.0; n]).collect();
        let device_channels = layout.iter().map(|&(c, _)| c.max(1)).sum();
        let gains = ChannelGains::new(gain, balance, device_channels);
        let out_frames = layout.iter().map(|&(c, n)| n / c.max(1)).max().unwrap_or(0);
        let mix = Mixdown::new(input, in_channels, gains, device_channels, out_frames);
        let (mut peak_out, mut first) = (0.0f32, 0);
        for (out, &(channels, _)) in outputs.iter_mut().zip(layout) {
            peak_out = peak_out.max(mix.render(input, out, first, channels));
            first += channels.max(1);
        }
        (outputs, mix.peak_in, peak_out)
    }

    const STEREO: [f32; 6] = [0.1, -0.2, 0.3, -0.4, 0.5, -0.6];

    #[test]
    fn stereo_on_interleaved_stereo_is_copied_frame_for_frame() {
        let (out, peak_in, peak_out) = play(&STEREO, 2, &[(2, 6)], 1.0, 0.0);
        assert_eq!(out, [STEREO.to_vec()]);
        assert_eq!((peak_in, peak_out), (0.6, 0.6));
        let (out, ..) = play(&STEREO, 2, &[(2, 6)], 0.5, 0.0);
        assert_eq!(out, [vec![0.05, -0.1, 0.15, -0.2, 0.25, -0.3]]);
    }

    #[test]
    fn stereo_on_planar_stereo_splits_left_and_right() {
        let (out, peak_in, peak_out) = play(&STEREO, 2, &[(1, 3), (1, 3)], 1.0, 0.0);
        assert_eq!(out, [vec![0.1, 0.3, 0.5], vec![-0.2, -0.4, -0.6]]);
        assert_eq!((peak_in, peak_out), (0.6, 0.6));
    }

    #[test]
    fn stereo_on_a_mono_device_plays_the_mean_and_ignores_the_balance() {
        let input = [0.5, 0.25, -1.0, 0.0, 0.5, -0.5];
        for balance in [0.0, -1.0, 1.0] {
            let (out, peak_in, peak_out) = play(&input, 2, &[(1, 3)], 1.0, balance);
            assert_eq!(out, [vec![0.375, -0.5, 0.0]], "{balance}");
            assert_eq!((peak_in, peak_out), (1.0, 0.5));
        }
    }

    #[test]
    fn stereo_on_six_interleaved_channels_plays_front_left_and_right_only() {
        let (out, peak_in, peak_out) = play(&STEREO, 2, &[(6, 18)], 1.0, 0.0);
        #[rustfmt::skip]
        let want = vec![
            0.1, -0.2, 0.0, 0.0, 0.0, 0.0,
            0.3, -0.4, 0.0, 0.0, 0.0, 0.0,
            0.5, -0.6, 0.0, 0.0, 0.0, 0.0,
        ];
        assert_eq!(out, [want]);
        assert_eq!((peak_in, peak_out), (0.6, 0.6));
    }

    #[test]
    fn stereo_on_six_planar_buffers_plays_the_first_two_only() {
        let layout = [(1, 3); 6];
        let (out, ..) = play(&STEREO, 2, &layout, 1.0, 0.0);
        assert_eq!(out[0], [0.1, 0.3, 0.5]);
        assert_eq!(out[1], [-0.2, -0.4, -0.6]);
        for silent in &out[2..] {
            assert_eq!(silent, &[0.0; 3]);
        }
    }

    #[test]
    fn mono_input_feeds_both_sides() {
        let input = [0.2, -0.4, 0.6];
        let (out, ..) = play(&input, 1, &[(2, 6)], 1.0, 0.0);
        assert_eq!(out, [vec![0.2, 0.2, -0.4, -0.4, 0.6, 0.6]]);
        let (out, ..) = play(&input, 1, &[(1, 3), (1, 3)], 1.0, 1.0);
        assert_eq!(out, [vec![0.0, 0.0, 0.0], input.to_vec()], "full right");
        let (out, ..) = play(&input, 1, &[(1, 3)], 1.0, 0.0);
        assert_eq!(out, [input.to_vec()], "mono to mono is unchanged");
    }

    #[test]
    fn zero_frames_silence_every_buffer() {
        let (out, peak_in, peak_out) = play(&[], 2, &[(2, 4), (1, 2)], 1.0, 0.0);
        assert_eq!(out, [vec![0.0; 4], vec![0.0; 2]]);
        assert_eq!((peak_in, peak_out), (0.0, 0.0));
        let (out, peak_in, peak_out) = play(&STEREO, 2, &[(2, 0)], 1.0, 0.0);
        assert_eq!(out, [Vec::<f32>::new()]);
        assert_eq!(
            (peak_in, peak_out),
            (0.0, 0.0),
            "nothing played, nothing measured"
        );
        let (out, ..) = play(&STEREO, 2, &[], 1.0, 0.0);
        assert!(out.is_empty());
    }

    #[test]
    fn frames_beyond_the_shorter_side_are_cut_or_silenced() {
        let (out, peak_in, _) = play(&STEREO, 2, &[(1, 2), (1, 2)], 1.0, 0.0);
        assert_eq!(out, [vec![0.1, 0.3], vec![-0.2, -0.4]]);
        assert_eq!(peak_in, 0.4, "peak of the frames played");
        let (out, ..) = play(&STEREO, 2, &[(6, 24)], 1.0, 0.0);
        assert_eq!(&out[0][..2], &[0.1, -0.2]);
        assert_eq!(&out[0][12..14], &[0.5, -0.6]);
        assert_eq!(&out[0][18..], &[0.0; 6], "fourth frame: no input");
    }

    #[test]
    fn a_gliding_mix_moves_its_gains_evenly_to_the_new_ones() {
        let input = [1.0f32; 8];
        let silent = ChannelGains::new(0.0, 0.0, 2);
        let full = ChannelGains::new(1.0, 0.0, 2);
        let mix = Mixdown::gliding(&input, 2, silent, full, usize::MAX, 2, 4);
        let mut out = [9.0f32; 8];
        let peak = mix.render(&input, &mut out, 0, 2);
        assert_eq!(out, [0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0]);
        assert_eq!(peak, 1.0, "the new gain at the last frame");
        let down = Mixdown::gliding(
            &input,
            2,
            full,
            ChannelGains::new(0.5, 0.0, 2),
            usize::MAX,
            2,
            4,
        );
        down.render(&input, &mut out, 0, 2);
        assert_eq!(out, [0.875, 0.875, 0.75, 0.75, 0.625, 0.625, 0.5, 0.5]);
        let steady = Mixdown::gliding(&input, 2, full, full, usize::MAX, 2, 4);
        assert_eq!(
            steady,
            Mixdown::new(&input, 2, full, 2, 4),
            "no glide: as before"
        );
    }

    #[test]
    fn a_fade_takes_3_ms_at_every_rate_and_at_most_the_buffer() {
        for (rate, frames) in [
            (44_100.0, 132),
            (48_000.0, 144),
            (88_200.0, 265),
            (96_000.0, 288),
            (192_000.0, 576),
        ] {
            assert_eq!(fade_frames(rate, 4096), frames, "{rate} Hz");
        }
        assert_eq!(
            fade_frames(192_000.0, 512),
            512,
            "a short buffer fades over all of it"
        );
        for frames in [1, 2, 15, 64, 143] {
            assert_eq!(
                fade_frames(48_000.0, frames),
                frames,
                "tiny buffer of {frames}"
            );
        }
        assert_eq!(fade_frames(48_000.0, 144), 144, "exactly the fade");
        assert_eq!(fade_frames(48_000.0, 145), 144);
        assert_eq!(fade_frames(48_000.0, 0), 1, "never 0");
        assert_eq!(
            fade_frames(100.0, 512),
            1,
            "a very low rate still fades over a frame"
        );
        for rate in [0.0, -48_000.0, f32::NAN, f32::INFINITY] {
            assert_eq!(fade_frames(rate, 512), 512, "{rate}: the whole buffer");
        }
    }

    #[test]
    fn a_short_span_glides_then_holds_the_new_gains() {
        let input = [1.0f32; 16];
        let silent = ChannelGains::new(0.0, 0.0, 2);
        let full = ChannelGains::new(1.0, 0.0, 2);
        let left = |mix: Mixdown| {
            let mut out = [9.0f32; 16];
            mix.render(&input, &mut out, 0, 2);
            out.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        let fade_in = Mixdown::gliding(&input, 2, silent, full, 4, 2, 8);
        assert_eq!(left(fade_in), [0.25, 0.5, 0.75, 1.0, 1.0, 1.0, 1.0, 1.0]);
        let fade_out = Mixdown::gliding(&input, 2, full, silent, 2, 2, 8);
        assert_eq!(left(fade_out), [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let one = Mixdown::gliding(&input, 2, full, silent, 1, 2, 8);
        assert_eq!(left(one), [0.0; 8], "a span of one frame is a step");
        let zero = Mixdown::gliding(&input, 2, full, silent, 0, 2, 8);
        assert_eq!(left(zero), [0.0; 8], "0 counts as 1");
        let whole = Mixdown::gliding(&input, 2, silent, full, usize::MAX, 2, 8);
        let exact = Mixdown::gliding(&input, 2, silent, full, 8, 2, 8);
        assert_eq!(
            left(whole),
            left(exact),
            "a span past the buffer is the buffer"
        );
        let short = Mixdown::gliding(&input[..4], 2, silent, full, 8, 2, 8);
        assert_eq!(
            left(short)[..2],
            [0.5, 1.0],
            "a span past the frames played"
        );
    }

    #[test]
    fn a_gliding_mix_moves_each_side_and_spans_only_the_frames_played() {
        let input = [1.0f32; 8];
        let centre = ChannelGains::new(1.0, 0.0, 2);
        let right = ChannelGains::new(1.0, 1.0, 2);
        let mix = Mixdown::gliding(&input, 2, centre, right, usize::MAX, 2, 2);
        let mut out = [9.0f32; 8];
        mix.render(&input, &mut out, 0, 2);
        assert_eq!(out, [0.5, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
        let mut planar = ([9.0f32; 2], [9.0f32; 2]);
        let half = ChannelGains::new(0.5, 0.0, 2);
        let split = Mixdown::gliding(&input, 2, centre, half, usize::MAX, 2, 2);
        split.render(&input, &mut planar.0, 0, 1);
        split.render(&input, &mut planar.1, 1, 1);
        assert_eq!(planar, ([0.75, 0.5], [0.75, 0.5]), "the same glide on both");
        let mono = Mixdown::gliding(&input, 2, centre, half, usize::MAX, 1, 2);
        let mut one = [9.0f32; 2];
        mono.render(&input, &mut one, 0, 1);
        assert_eq!(one, [0.75, 0.5]);
        let none = Mixdown::gliding(&[], 2, centre, half, usize::MAX, 2, 2);
        let mut empty = [9.0f32; 4];
        assert_eq!(none.render(&[], &mut empty, 0, 2), 0.0);
        assert_eq!(empty, [0.0; 4]);
    }

    #[test]
    fn a_gliding_boost_is_limited_over_the_glide() {
        let input = [0.8f32; 4];
        let unity = ChannelGains::new(1.0, 0.0, 2);
        let boost = ChannelGains::new(2.0, 0.0, 2);
        let mix = Mixdown::gliding(&input, 2, unity, boost, usize::MAX, 2, 2);
        let mut out = [9.0f32; 4];
        assert!((mix.render(&input, &mut out, 0, 2) - 1.0).abs() < 1e-6);
        assert!(
            (out[0] - 0.75).abs() < 1e-6 && (out[2] - 1.0).abs() < 1e-6,
            "{out:?}"
        );
    }

    /// Plays interleaved stereo `input` on a stereo device through the limiter continuing from
    /// `previous`, as after an equalizer that filtered a buffer within full scale; the output
    /// and the mix.
    fn limit(input: &[f32], gain: f32, previous: f32, rate: f32) -> (Vec<f32>, Mixdown) {
        limit_as(input, gain, previous, rate, Some(0.0))
    }

    fn limit_as(
        input: &[f32],
        gain: f32,
        previous: f32,
        rate: f32,
        filtered_peak: Option<f32>,
    ) -> (Vec<f32>, Mixdown) {
        let gains = ChannelGains::new(gain, 0.0, 2);
        let mix = Mixdown::new(input, 2, gains, 2, input.len() / 2).limiter(
            previous,
            rate,
            filtered_peak,
        );
        let mut out = vec![9.0f32; input.len()];
        mix.render(input, &mut out, 0, 2);
        (out, mix)
    }

    fn stereo_of(mono: impl IntoIterator<Item = f32>) -> Vec<f32> {
        mono.into_iter().flat_map(|s| [s, s]).collect()
    }

    #[test]
    fn a_steady_loud_sine_gets_a_steady_limiter_without_steps_between_buffers() {
        let (rate, frames) = (48_000.0f32, 512);
        let sine: Vec<f32> = (0..20 * frames)
            .map(|n| 1.5 * (std::f32::consts::TAU * 997.0 * n as f32 / rate).sin())
            .collect();
        let (mut played, mut scales, mut previous) = (Vec::<f32>::new(), Vec::new(), 1.0);
        for chunk in sine.chunks(frames) {
            let (out, mix) = limit(&stereo_of(chunk.iter().copied()), 1.0, previous, rate);
            assert!(out.iter().all(|s| s.abs() <= 1.0));
            played.extend(out.iter().step_by(2));
            previous = mix.scale();
            scales.push(previous);
        }
        for buffer in 2..20 {
            let at = buffer * frames;
            let factor = scales[buffer - 1];
            let jump = played[at] - played[at - 1];
            let expected = factor * (sine[at] - sine[at - 1]);
            assert!(
                (jump - expected).abs() < 1e-3,
                "buffer {buffer}: {jump} where the sine moves {expected}"
            );
        }
        let spread = scales[1..]
            .iter()
            .fold(0.0f32, |high, s| high.max(s / scales[1]));
        assert!(
            spread < 1.005,
            "the factor stays within 0.05 dB: {scales:?}"
        );
    }

    #[test]
    fn a_loud_buffer_after_quiet_ones_reaches_its_factor_within_the_attack() {
        let rate = 48_000.0;
        let mut previous = 1.0;
        for _ in 0..3 {
            let (_, mix) = limit(&[0.5; 1024], 1.0, previous, rate);
            assert!(!mix.limited());
            previous = mix.scale();
        }
        assert_eq!(previous, 1.0);
        let (out, mix) = limit(&[2.0; 1024], 1.0, previous, rate);
        assert!(mix.limited());
        assert_eq!(mix.scale(), 0.5);
        let attack = fade_frames(rate, 512);
        assert_eq!(attack, 144);
        assert!(
            out.iter().all(|s| s.abs() <= 1.0),
            "clipped during the attack"
        );
        assert!(out[(attack - 1) * 2..].iter().all(|&s| s == 1.0));
    }

    #[test]
    fn quiet_buffers_after_a_loud_one_rise_by_3_db_a_second_and_stop_at_one() {
        let (rate, frames) = (48_000.0, 480);
        let quiet = [0.1f32; 960];
        let mut previous = 0.5;
        for buffer in 1..=300 {
            let (out, mix) = limit(&quiet, 1.0, previous, rate);
            assert!(mix.scale() >= previous && mix.scale() <= 1.0);
            assert!((out[(frames - 1) * 2] - 0.1 * mix.scale()).abs() < 1e-6);
            previous = mix.scale();
            if buffer == 100 {
                let expected = 0.5 * 10f32.powf(LIMITER_RELEASE_DB / 20.0);
                assert!((previous - expected).abs() < 1e-3, "after 1 s: {previous}");
            }
        }
        assert_eq!(previous, 1.0);
        let (_, unknown) = limit(&quiet, 1.0, 0.5, f32::NAN);
        let (_, known) = limit(&quiet, 1.0, 0.5, 48_000.0);
        assert_eq!(
            unknown.scale(),
            known.scale(),
            "an unknown rate counts as 48 kHz"
        );
    }

    #[test]
    fn the_release_takes_a_second_at_every_rate() {
        for rate in [44_100.0f32, 48_000.0, 96_000.0] {
            let frames = (rate / 100.0) as usize;
            let quiet = vec![0.1f32; frames * 2];
            let mut previous = 0.5;
            for _ in 0..100 {
                previous = limit(&quiet, 1.0, previous, rate).1.scale();
            }
            let expected = 0.5 * 10f32.powf(LIMITER_RELEASE_DB / 20.0);
            assert!(
                (previous - expected).abs() < 1e-3,
                "{rate} Hz after 1 s: {previous}"
            );
        }
    }

    #[test]
    fn sound_within_full_scale_plays_as_without_the_limiter() {
        let input: Vec<f32> = (0..64).map(|n| (n as f32 / 32.0 - 1.0) * 0.99).collect();
        let gains = ChannelGains::new(1.0, 0.3, 2);
        let plain = Mixdown::new(&input, 2, gains, 2, 32);
        for (previous, filtered) in [1.0, f32::NAN, 0.0, -1.0, 2.0]
            .into_iter()
            .flat_map(|previous| [(previous, None), (previous, Some(0.5))])
        {
            let limited = plain.limiter(previous, 48_000.0, filtered);
            assert!(!limited.limited());
            assert_eq!(limited.scale(), 1.0);
            let (mut a, mut b) = (vec![0.0f32; 64], vec![0.0f32; 64]);
            plain.render(&input, &mut a, 0, 2);
            limited.render(&input, &mut b, 0, 2);
            let bits = |s: &[f32]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&a), bits(&b), "previous {previous}, {filtered:?}");
        }
    }

    #[test]
    fn the_limiter_on_short_empty_mono_and_gliding_buffers() {
        let rate = 48_000.0;
        let (out, mix) = limit(&[2.0; 64], 1.0, 1.0, rate);
        assert!(out.iter().all(|s| s.abs() <= 1.0));
        assert_eq!(
            out[62..],
            [1.0, 1.0],
            "a buffer shorter than the attack reaches it"
        );
        assert_eq!(mix.scale(), 0.5);

        let (out, mix) = limit(&[], 1.0, 0.6, rate);
        assert!(out.is_empty() && !mix.limited());
        assert_eq!(mix.scale(), 0.6, "no frames: no release");
        let mut silent = [9.0f32; 4];
        assert_eq!(mix.render(&[], &mut silent, 0, 2), 0.0);
        assert_eq!(silent, [0.0; 4]);

        let input = [1.5f32, 1.5, 1.5, 1.5];
        let mono = Mixdown::new(&input, 2, ChannelGains::new(1.0, 0.0, 1), 1, 2).limiter(
            1.0,
            rate,
            Some(0.0),
        );
        let mut out = [9.0f32; 2];
        assert_eq!(mono.render(&input, &mut out, 0, 1), 1.0);
        assert!((mono.scale() - 1.0 / 1.5).abs() < 1e-6);

        let input = [0.8f32; 8];
        let unity = ChannelGains::new(1.0, 0.0, 2);
        let boost = ChannelGains::new(2.0, 0.0, 2);
        let mix =
            Mixdown::gliding(&input, 2, unity, boost, usize::MAX, 2, 4).limiter(1.0, rate, None);
        let mut out = [9.0f32; 8];
        mix.render(&input, &mut out, 0, 2);
        assert!(out.iter().all(|s| s.abs() <= 1.0), "{out:?}");
        assert!((out[6] - 1.0).abs() < 1e-6 && (mix.scale() - 0.625).abs() < 1e-6);
    }

    /// A 1.3 × full-scale sine in 20 stereo buffers of 512 frames at `gain` through the limiter
    /// (`filtered_peak` for each buffer); the left output and the factor after each buffer.
    fn hot_sine(gain: f32, filtered_peak: Option<f32>) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let (rate, frames) = (48_000.0f32, 512);
        let sine: Vec<f32> = (0..20 * frames)
            .map(|n| 1.3 * (std::f32::consts::TAU * 997.0 * n as f32 / rate).sin())
            .collect();
        let (mut played, mut scales, mut previous) = (Vec::<f32>::new(), Vec::new(), 1.0);
        for chunk in sine.chunks(frames) {
            let (out, mix) = limit_as(
                &stereo_of(chunk.iter().copied()),
                gain,
                previous,
                rate,
                filtered_peak,
            );
            played.extend(out.iter().step_by(2));
            previous = mix.scale();
            scales.push(previous);
        }
        (sine, played, scales)
    }

    #[test]
    fn the_apps_own_overs_pass_untouched_at_unity() {
        let (sine, played, scales) = hot_sine(1.0, None);
        let bits = |s: &[f32]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&played), bits(&sine));
        assert!(scales.iter().all(|&s| s == 1.0));

        let (sine, played, scales) = hot_sine(0.5, None);
        assert!(played.iter().zip(&sine).all(|(out, s)| *out == s * 0.5));
        assert!(
            scales.iter().all(|&s| s == 1.0),
            "nothing to limit at half volume"
        );
    }

    #[test]
    fn a_boost_is_limited_to_the_apps_own_peak_without_steps() {
        let (sine, played, scales) = hot_sine(1.5, None);
        let peak = peak_of(&played);
        assert!(peak <= 1.3 && peak > 1.0, "{peak}");
        for buffer in 2..20 {
            let at = buffer * 512;
            let jump = played[at] - played[at - 1];
            let expected = 1.5 * scales[buffer - 1] * (sine[at] - sine[at - 1]);
            assert!((jump - expected).abs() < 1e-3, "buffer {buffer}");
        }
    }

    #[test]
    fn a_filtered_buffer_within_full_scale_is_limited_to_full_scale() {
        let (_, played, scales) = hot_sine(1.0, Some(0.9));
        assert!(peak_of(&played) <= 1.0);
        assert!(scales.iter().all(|&s| s < 1.0));
        let (_, mix) = limit_as(&[1.2; 8], 1.0, 1.0, 48_000.0, Some(0.9));
        assert!(mix.limited() && (mix.scale() - 1.0 / 1.2).abs() < 1e-6);
        let (_, mix) = limit_as(&[1.2; 8], 1.0, 1.0, 48_000.0, Some(1.5));
        assert!(!mix.limited(), "never below the app's own peak");
    }

    #[test]
    fn a_glide_down_from_a_boost_counts_as_a_boost() {
        let input = [1.1f32; 8];
        let from = ChannelGains::new(1.2, 0.0, 2);
        let unity = ChannelGains::new(1.0, 0.0, 2);
        let mix =
            Mixdown::gliding(&input, 2, from, unity, usize::MAX, 2, 4).limiter(1.0, 48_000.0, None);
        assert!(mix.limited());
        let mut out = [9.0f32; 8];
        mix.render(&input, &mut out, 0, 2);
        assert!(out.iter().all(|s| s.abs() <= 1.1 + 1e-6), "{out:?}");
        let steady = Mixdown::gliding(&input, 2, unity, unity, usize::MAX, 2, 4)
            .limiter(1.0, 48_000.0, None);
        assert!(!steady.limited());
    }

    #[test]
    fn a_partial_frame_is_not_played() {
        let (out, peak_in, _) = play(&[0.1, -0.2, 0.9], 2, &[(2, 5)], 1.0, 0.0);
        assert_eq!(out, [vec![0.1, -0.2, 0.0, 0.0, 0.0]]);
        assert_eq!(peak_in, 0.2);
        let (out, ..) = play(&STEREO, 2, &[(6, 8)], 1.0, 0.0);
        assert_eq!(out, [vec![0.1, -0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]]);
        let (out, ..) = play(&STEREO, 0, &[(1, 3)], 1.0, 0.0);
        assert_eq!(
            out,
            [vec![0.1, -0.2, 0.3]],
            "0 input channels counts as mono"
        );
    }

    #[test]
    fn full_balance_silences_one_side_on_every_layout() {
        for layout in [&[(2, 6)][..], &[(1, 3), (1, 3)], &[(6, 18)]] {
            let (left, ..) = play(&STEREO, 2, layout, 1.0, -1.0);
            let (right, ..) = play(&STEREO, 2, layout, 1.0, 1.0);
            let channel = |out: &[Vec<f32>], c: usize| -> Vec<f32> {
                if out.len() == 2 {
                    out[c].clone()
                } else {
                    let n = layout[0].0;
                    out[0].iter().skip(c).step_by(n).copied().collect()
                }
            };
            assert_eq!(channel(&left, 0), [0.1, 0.3, 0.5], "{layout:?}");
            assert_eq!(channel(&left, 1), [0.0, 0.0, 0.0], "{layout:?}");
            assert_eq!(channel(&right, 0), [0.0, 0.0, 0.0], "{layout:?}");
            assert_eq!(channel(&right, 1), [-0.2, -0.4, -0.6], "{layout:?}");
        }
    }

    #[test]
    fn the_limiter_scales_every_buffer_by_the_same_factor() {
        let input = [0.8, 0.4, -0.4, -0.2];
        let (out, peak_in, peak_out) = play(&input, 2, &[(1, 2), (1, 2)], 2.0, 0.0);
        assert_eq!(out, [vec![1.0, -0.5], vec![0.5, -0.25]]);
        assert_eq!((peak_in, peak_out), (0.8, 1.0));
        let (out, ..) = play(&input, 2, &[(2, 4)], 2.0, 0.0);
        assert_eq!(out, [vec![1.0, 0.5, -0.5, -0.25]], "interleaved alike");
        let (out, _, peak_out) = play(&input, 2, &[(1, 2), (1, 2)], 2.0, -1.0);
        assert_eq!(
            out,
            [vec![1.0, -0.5], vec![0.0, 0.0]],
            "the silenced side has no say"
        );
        assert_eq!(peak_out, 1.0);
        let (out, _, peak_out) = play(&input, 2, &[(1, 2), (1, 2)], 2.0, 1.0);
        assert_eq!(
            out,
            [vec![0.0, 0.0], vec![0.8, -0.4]],
            "0.4 × 2 is not limited"
        );
        assert_eq!(peak_out, 0.8);
        let (out, _, peak_out) = play(&[0.8, 0.8], 2, &[(1, 1)], 2.0, 0.0);
        assert_eq!(out, [vec![1.0]], "a mono device limits the mean");
        assert_eq!(peak_out, 1.0);
    }

    /// Every gain a level is tried with, from silence to the largest number.
    const GAINS: [f32; 7] = [
        0.0,
        f32::MIN_POSITIVE,
        0.3,
        1.0,
        1.0 + f32::EPSILON,
        2.0,
        f32::MAX,
    ];

    #[test]
    fn a_balance_is_clamped_or_centred_without_touching_the_gain_or_the_flag() {
        let meter = TapMeter::new(1.0);
        assert_eq!(meter.level().balance, 0.0, "starts at the centre");
        let above = 1.0 + f32::EPSILON;
        for (balance, kept) in [
            (-0.3, -0.3),
            (1.0, 1.0),
            (above, 1.0),
            (4.0, 1.0),
            (f32::MAX, 1.0),
            (f32::INFINITY, 1.0),
            (-1.0, -1.0),
            (-above, -1.0),
            (-4.0, -1.0),
            (f32::NEG_INFINITY, -1.0),
            (f32::NAN, 0.0),
            (-f32::NAN, 0.0),
        ] {
            for gain in GAINS {
                for relative in [true, false] {
                    meter.set_level(gain, relative, balance);
                    let expected = TapGain {
                        gain,
                        relative,
                        balance: kept,
                    };
                    assert_eq!(meter.level(), expected, "balance {balance}");
                }
            }
        }
    }

    #[test]
    fn every_balance_survives_the_packing_within_its_step() {
        let meter = TapMeter::new(1.0);
        let kept = |balance: f32| {
            meter.set_level(0.3, true, balance);
            meter.level().balance
        };
        for percent in -100..=100i16 {
            let balance = f32::from(percent) / 100.0;
            assert_eq!(kept(balance), balance, "{percent} % exactly");
        }
        let most = 0.5 / f64::from(BALANCE_STEPS) + f64::from(f32::EPSILON);
        let mut last = -1.0;
        for index in 0..=70_001i32 {
            let balance = (f64::from(index) / 70_001.0 * 2.0 - 1.0) as f32;
            let read = kept(balance);
            let off = (f64::from(read) - f64::from(balance)).abs();
            assert!(off <= most, "{balance} reads as {read}");
            assert!(read >= last, "{balance} moved back to {read}");
            last = read;
        }
        assert_eq!(last, 1.0);
        let step = 1.0 / BALANCE_STEPS;
        assert_eq!((kept(0.4 * step), kept(0.6 * step)), (0.0, step));
        assert_eq!((kept(-0.4 * step), kept(-0.6 * step)), (0.0, -step));
    }

    #[test]
    fn a_meter_starts_at_the_whole_level_within_the_limits() {
        let level = |gain, relative, balance| TapGain {
            gain,
            relative,
            balance,
        };
        for (given, first) in [
            (level(0.25, true, 1.0), level(0.25, true, 1.0)),
            (level(4.0, false, -0.3), level(4.0, false, -0.3)),
            (level(0.0, true, 0.0), level(0.0, true, 0.0)),
            (level(-0.5, false, -1.5), level(0.0, false, -1.0)),
            (level(f32::NAN, true, f32::NAN), level(0.0, true, 0.0)),
        ] {
            assert_eq!(TapMeter::at(given).level(), first, "{given:?}");
        }
        assert_eq!(TapMeter::new(0.5).level(), level(0.5, false, 0.0));
    }

    #[test]
    fn volumes_within_half_a_percent_are_the_same() {
        for (norm, edge) in [(1.0, 0.005), (65536.0, 327.68)] {
            assert!(same_volume(0.0, 0.0, norm));
            assert!(same_volume(edge, 0.0, norm) && same_volume(0.0, edge, norm));
            let beside = f64::next_up(edge);
            assert!(!same_volume(beside, 0.0, norm) && !same_volume(0.0, beside, norm));
            assert!(!same_volume(norm, 0.0, norm));
        }
        assert!(!same_volume(f64::NAN, 0.5, 1.0), "not known");
    }

    #[test]
    fn meter_keeps_the_highest_peak_until_read() {
        let meter = TapMeter::new(1.0);
        let now = Instant::now();
        meter.record(0.2, 0.1, now);
        meter.record(0.5, 0.05, now);
        meter.record(0.3, 0.4, now);
        assert_eq!(
            meter.take_levels(),
            TapLevels {
                input_peak: 0.5,
                output_peak: 0.4
            }
        );
        assert_eq!(
            meter.take_levels(),
            TapLevels {
                input_peak: 0.0,
                output_peak: 0.0
            },
            "reset by the read"
        );
    }

    #[test]
    fn meter_gain_is_shared_and_never_negative() {
        let meter = TapMeter::new(0.25);
        assert_eq!(meter.level().gain, 0.25);
        meter.set_level(1.5, false, 0.0);
        assert_eq!(meter.level().gain, 1.5);
        for gain in [-1.0, f32::NAN] {
            for relative in [false, true] {
                meter.set_level(gain, relative, -0.4);
                let expected = TapGain {
                    gain: 0.0,
                    relative,
                    balance: -0.4,
                };
                assert_eq!(meter.level(), expected, "the rest is kept");
            }
        }
    }

    #[test]
    fn a_level_keeps_every_gain_flag_and_balance_apart() {
        let meter = TapMeter::new(0.3);
        let start = TapGain {
            gain: 0.3,
            relative: false,
            balance: 0.0,
        };
        assert_eq!(meter.level(), start, "absolute and centred from the start");
        for gain in GAINS {
            for relative in [true, false] {
                for balance in [-1.0, -0.01, 0.0, 0.5, 1.0] {
                    meter.set_level(gain, relative, balance);
                    let expected = TapGain {
                        gain,
                        relative,
                        balance,
                    };
                    assert_eq!(meter.level(), expected);
                }
            }
        }
    }

    #[test]
    fn a_reader_never_sees_a_part_of_one_level_with_a_part_of_another() {
        const READS: usize = 300_000;
        let levels =
            [(1.0, true, 0.0), (0.25, false, 1.0)].map(|(gain, relative, balance)| TapGain {
                gain,
                relative,
                balance,
            });
        let meter = TapMeter::new(1.0);
        meter.set_level(1.0, true, 0.0);
        let done = AtomicBool::new(false);
        let (mut seen, mut mixed) = ([0usize; 2], None);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    for level in levels {
                        meter.set_level(level.gain, level.relative, level.balance);
                    }
                }
            });
            let deadline = Instant::now() + Duration::from_secs(20);
            while mixed.is_none()
                && (seen.iter().sum::<usize>() < READS || seen.contains(&0))
                && Instant::now() < deadline
            {
                let read = meter.level();
                match levels.iter().position(|level| *level == read) {
                    Some(index) => seen[index] += 1,
                    None => mixed = Some(read),
                }
            }
            done.store(true, Ordering::Relaxed);
        });
        assert_eq!(mixed, None, "after {seen:?} whole reads");
        assert!(seen.iter().sum::<usize>() >= READS, "{seen:?}");
        assert!(!seen.contains(&0), "the writer ran meanwhile: {seen:?}");
    }

    #[test]
    fn audible_follows_output_above_threshold_with_a_hold() {
        let meter = TapMeter::new(1.0);
        let hold = Duration::from_millis(500);
        let start = Instant::now();
        assert!(!meter.audible(start, hold), "never audible yet");
        meter.record(1.0, AUDIBLE_THRESHOLD, start);
        assert!(
            !meter.audible(start, hold),
            "at the threshold is not audible"
        );
        meter.record(1.0, AUDIBLE_THRESHOLD * 2.0, start);
        assert!(meter.audible(start, hold));
        assert!(
            meter.audible(start + hold, hold),
            "still at the end of the hold"
        );
        assert!(
            !meter.audible(start + hold + Duration::from_millis(5), hold),
            "after the hold"
        );
    }

    #[test]
    fn audible_within_boundaries() {
        let hold = Duration::from_secs(1);
        let s = Duration::from_secs;
        assert!(audible_within(s(10), s(10), hold));
        assert!(audible_within(s(10), s(11), hold));
        assert!(!audible_within(s(10), s(12), hold));
        assert!(
            audible_within(s(10), s(9), hold),
            "a clock that went back counts as now"
        );
    }

    #[test]
    fn only_an_answer_without_a_device_says_there_is_no_output_device() {
        let failed = |status| TapError::Failed {
            step: "read the output level",
            status,
        };
        assert_eq!(output_there(Ok::<_, TapError>(Some(7))), Ok(7));
        let none = output_there(Ok::<Option<u32>, TapError>(None));
        assert_eq!(none, Err(TapError::NoOutputDevice));
        for status in [0, 111, 0x8889_0010_u32 as i32] {
            let answered: Result<Option<u32>, _> = Err(failed(status));
            assert_eq!(output_there(answered), Err(failed(status)));
        }
    }

    #[test]
    fn a_default_device_is_present_missing_or_not_known() {
        let failed = |status| TapError::Failed {
            step: "find the default output device",
            status,
        };
        let present = DefaultDevice::from(Ok(Some("speakers".to_string())));
        assert_eq!(present, DefaultDevice::Present("speakers".into()));
        assert_eq!(present.uid(), Some("speakers"));
        assert_eq!(present.failure(), None);

        let missing = DefaultDevice::from(Ok(None));
        assert_eq!(missing, DefaultDevice::Missing);
        assert_eq!((missing.uid(), missing.failure()), (None, None));

        for status in [0, 111, -1, 0x8889_0010_u32 as i32] {
            let unknown = DefaultDevice::from(Err(failed(status)));
            assert_ne!(unknown, DefaultDevice::Missing);
            assert_eq!(unknown.uid(), None);
            assert_eq!(unknown.failure(), Some(&failed(status)));
        }
        assert_eq!(DefaultDevice::from(None), DefaultDevice::Missing);
        assert_eq!(AudioSnapshot::default().default_output.failure(), None);
    }

    #[test]
    fn a_control_of_a_snapshot_is_present_absent_or_not_known() {
        const ABSENT: i32 = 0x8000_4002_u32 as i32;
        let state = |control: DeviceControl, answered| {
            ControlState::from(control.found::<f32>(ABSENT, answered))
        };
        for control in [DeviceControl::Mute, DeviceControl::Volume] {
            for value in [0.0, 0.5, 1.0] {
                let present = state(control, Ok(Some(value)));
                assert_eq!(present, ControlState::Present(value));
                assert_eq!(present.value(), Some(value));
                assert_eq!(present.failure(), None);
            }
            for answered in [Ok(None), Err(ABSENT)] {
                let absent = state(control, answered);
                assert_eq!(absent, ControlState::Absent);
                assert_eq!((absent.value(), absent.failure()), (None, None));
            }
            for status in [0, 111, -1, ABSENT - 1, ABSENT + 1] {
                let unknown = state(control, Err(status));
                assert_ne!(unknown, ControlState::Absent);
                assert_eq!(unknown.value(), None);
                assert_eq!(unknown.failure(), Some(&control.failed(status)));
            }
        }
        assert_eq!(ControlState::from(Some(false)).value(), Some(false));
        assert_eq!(ControlState::<bool>::from(None), ControlState::Absent);
        assert_eq!(
            AudioSnapshot::default().output_muted,
            ControlState::Absent,
            "no device"
        );
    }

    #[test]
    fn a_control_is_asked_for_only_on_a_device_that_was_found() {
        let failed = |step, status| TapError::Failed { step, status };
        for side in [AudioSide::Output, AudioSide::Input] {
            let read = |answered: Result<Option<bool>, TapError>| {
                control_of(&Ok(Some("device")), |&device| {
                    assert_eq!(device, "device");
                    answered
                })
            };
            assert_eq!(read(Ok(Some(true))), ControlState::Present(true));
            assert_eq!(read(Ok(None)), ControlState::Absent);
            let unread = DeviceControl::Mute.failed(5);
            assert_eq!(read(Err(unread.clone())), ControlState::Failed(unread));

            let unasked = |_: &u32| -> Result<Option<bool>, TapError> { panic!("no device") };
            assert_eq!(control_of(&Ok(None), unasked), ControlState::Absent);
            for status in [0, 111, -1] {
                let lookup = failed(find_step(side), status);
                let found = Err(lookup.clone());
                assert_eq!(control_of(&found, unasked), ControlState::Failed(lookup));
            }
        }
    }

    #[test]
    fn a_change_says_there_is_no_device_only_when_the_system_answered_that() {
        for (side, word) in [(AudioSide::Output, "output"), (AudioSide::Input, "input")] {
            assert_eq!(device_there(side, Ok(Some(7))).unwrap(), 7);
            assert_eq!(
                device_there::<u32>(side, Ok(None)).unwrap_err().to_string(),
                format!("there is no audio {word} device")
            );
            for status in [0, 111, -1] {
                let failed = TapError::Failed {
                    step: "find the default device",
                    status,
                };
                let told = device_there::<u32>(side, Err(failed.clone())).unwrap_err();
                assert_eq!(told.downcast::<TapError>().unwrap(), failed);
            }
        }
    }

    #[test]
    fn a_device_lacks_a_control_only_when_the_system_answered_that() {
        const ABSENT: i32 = 0x8000_4002_u32 as i32;
        for (control, name) in [
            (DeviceControl::Mute, "mute"),
            (DeviceControl::Volume, "volume"),
            (DeviceControl::Balance, "balance"),
        ] {
            assert_eq!(control.found(ABSENT, Ok(Some(7))), Ok(Some(7)));
            assert_eq!(control.found::<u32>(ABSENT, Ok(None)), Ok(None));
            assert_eq!(control.found::<u32>(ABSENT, Err(ABSENT)), Ok(None));
            for (side, word) in [(AudioSide::Output, "output"), (AudioSide::Input, "input")] {
                assert_eq!(control.there(side, Ok(Some(7))).unwrap(), 7);
                assert_eq!(
                    control
                        .there::<u32>(side, Ok(None))
                        .unwrap_err()
                        .to_string(),
                    format!("this {word} device has no {name} control")
                );
                for status in [0, 111, -1, ABSENT - 1, ABSENT + 1] {
                    let found = control.found::<u32>(ABSENT, Err(status));
                    let told = control.there(side, found).unwrap_err();
                    assert_eq!(
                        told.to_string(),
                        format!(
                            "the audio system could not look up the device's {name} control \
                             (error 0x{status:08x})"
                        )
                    );
                    assert!(matches!(
                        told.downcast::<TapError>().unwrap(),
                        TapError::Failed { status: kept, .. } if kept == status
                    ));
                }
            }
        }
    }

    #[test]
    fn tap_error_messages() {
        assert_eq!(
            TapError::ProcessesGone.to_string(),
            "the app's audio processes are gone"
        );
        assert_eq!(
            TapError::NoMicrophoneAccess.to_string(),
            "Toolcrab is not allowed to use the microphone"
        );
        assert_eq!(
            TapError::MicrophoneAccessPending.to_string(),
            "the microphone prompt is not answered yet"
        );
        assert_eq!(
            TapError::Failed {
                step: "read the app's sound",
                status: 0x8889_0004_u32 as i32
            }
            .to_string(),
            "the audio system could not read the app's sound (error 0x88890004)"
        );
        assert_eq!(
            TapError::NoAudioThread.to_string(),
            "Toolcrab's audio thread is not running; restart Toolcrab"
        );
        let refused = TapError::Refused {
            step: "create the tap",
            status: 560947818,
        }
        .to_string();
        assert!(
            refused.contains("create the tap, error 560947818"),
            "{refused}"
        );
        let words = crate::os_words();
        assert_eq!(
            refused,
            format!(
                "{} refused the audio tap (create the tap, error 560947818); {}",
                words.name, words.audio_capture_hint
            )
        );
    }

    #[test]
    fn the_equalizer_generation_moves_only_on_a_change() {
        let meter = TapMeter::new(1.0);
        assert_eq!(meter.equalizer(), (0, EqCurve::flat()));
        meter.set_equalizer(EqCurve::flat());
        assert_eq!(meter.equalizer().0, 0, "flat over flat");
        meter.set_equalizer(EqGains::flat().into());
        assert_eq!(meter.equalizer().0, 0, "ten sliders at 0 dB over flat");
        let rock = crate::equalizer::EqPreset::Rock.gains().into();
        meter.set_equalizer(rock);
        assert_eq!(meter.equalizer(), (1, rock));
        meter.set_equalizer(rock);
        assert_eq!(meter.equalizer().0, 1, "the same again");
        let mut wild = rock;
        wild.bands[0].as_mut().unwrap().db = 40.0;
        wild.bands[1].as_mut().unwrap().db = f32::NAN;
        wild.bands[9].as_mut().unwrap().db = -40.0;
        meter.set_equalizer(wild);
        let (generation, curve) = meter.equalizer();
        assert_eq!(generation, 2);
        assert_eq!(curve, wild.clamped());
        assert_eq!(curve.bands[0].unwrap().db, 12.0);
        assert_eq!(curve.bands[9].unwrap().db, -12.0);
        assert_eq!(curve.bands[1], None, "NaN drops the band");
        meter.set_equalizer(wild);
        assert_eq!(meter.equalizer().0, 2, "clamped to what it already holds");
        meter.set_equalizer(EqCurve::flat());
        assert_eq!(meter.equalizer(), (3, EqCurve::flat()));
    }

    #[test]
    fn the_meter_carries_every_part_of_a_band() {
        let meter = TapMeter::new(1.0);
        let band = |kind, hz, db, q| Some(EqBand { kind, hz, db, q });
        let mut curve = EqCurve::flat();
        curve.bands[0] = band(BandKind::LowShelf, 20.0, -12.0, 0.3);
        curve.bands[4] = band(BandKind::Peak, 1234.5, 0.5, 0.6);
        curve.bands[9] = band(BandKind::HighShelf, 20_000.0, 12.0, 0.7);
        meter.set_equalizer(curve);
        assert_eq!(meter.equalizer(), (1, curve));
        let moves: [fn(&mut EqBand); 4] = [
            |band| band.kind = BandKind::HighShelf,
            |band| band.hz += 1.0,
            |band| band.db += 0.5,
            |band| band.q -= 0.1,
        ];
        for (step, change) in moves.into_iter().enumerate() {
            change(curve.bands[4].as_mut().unwrap());
            meter.set_equalizer(curve);
            assert_eq!(meter.equalizer(), (step as u32 + 2, curve), "part {step}");
        }
        curve.bands[4] = None;
        meter.set_equalizer(curve);
        assert_eq!(meter.equalizer(), (6, curve), "a removed band");
    }

    #[test]
    fn balances_are_clamped_and_nan_is_refused() {
        assert_eq!(checked_balance(0.0), Some(0.0));
        assert_eq!(checked_balance(0.5), Some(0.5));
        assert_eq!(checked_balance(1.0), Some(1.0));
        assert_eq!(checked_balance(0.3), Some(0.3));
        assert_eq!(checked_balance(-0.01), Some(0.0));
        assert_eq!(checked_balance(1.01), Some(1.0));
        assert_eq!(checked_balance(f32::INFINITY), Some(1.0));
        assert_eq!(checked_balance(f32::NEG_INFINITY), Some(0.0));
        assert_eq!(checked_balance(f32::NAN), None);
        assert_eq!(checked_balance(-f32::NAN), None);
        let zero = checked_balance(-0.0).unwrap();
        assert!(zero == 0.0 && zero.is_sign_negative(), "-0.0 is kept as is");
    }

    #[test]
    fn volumes_are_kept_between_zero_and_one() {
        assert_eq!(clamp_volume(0.0), 0.0);
        assert_eq!(clamp_volume(0.5), 0.5);
        assert_eq!(clamp_volume(1.0), 1.0);
        assert_eq!(clamp_volume(1.2), 1.0);
        assert_eq!(clamp_volume(-0.1), 0.0);
        assert_eq!(clamp_volume(f32::NAN), 0.0);
        assert_eq!(clamp_volume(f32::INFINITY), 1.0);
        assert_eq!(clamp_volume(f32::NEG_INFINITY), 0.0);
        assert!(clamp_volume(f32::NAN).is_sign_positive());
        let zero = clamp_volume(-0.0);
        assert!(zero == 0.0 && zero.is_sign_negative(), "-0.0 is kept as is");
    }

    #[test]
    fn the_balance_of_two_sides_is_the_quieter_ones_share_of_the_louder() {
        assert_eq!(balance_of_sides(0.6, 0.6), 0.5);
        assert_eq!(balance_of_sides(0.0, 0.0), 0.5);
        assert_eq!(balance_of_sides(0.6, 0.0), 0.0);
        assert_eq!(balance_of_sides(0.0, 0.6), 1.0);
        assert_eq!(balance_of_sides(1.0, 0.5), 0.25);
        assert_eq!(balance_of_sides(0.5, 1.0), 0.75);
    }

    #[test]
    fn setting_a_balance_keeps_the_louder_side_and_round_trips() {
        assert_eq!(sides_with_balance(0.8, 0.4, 0.5), (0.8, 0.8));
        assert_eq!(sides_with_balance(0.8, 0.4, 0.0), (0.8, 0.0));
        assert_eq!(sides_with_balance(0.4, 0.8, 1.0), (0.0, 0.8));
        assert_eq!(sides_with_balance(0.0, 0.0, 0.2), (0.0, 0.0));
        assert_eq!(sides_with_balance(1.0, 1.0, -4.0), (1.0, 0.0));
        assert_eq!(sides_with_balance(1.0, 1.0, 9.0), (0.0, 1.0));
        for wanted in [0.1f32, 0.25, 0.5, 0.6, 0.9] {
            let (left, right) = sides_with_balance(0.7, 0.3, wanted);
            assert!(
                (balance_of_sides(left, right) - wanted).abs() < 1e-6,
                "{wanted}"
            );
            assert!((left.max(right) - 0.7).abs() < 1e-12);
        }
    }

    /// A stereo buffer of `frames` frames of a loud sine, its last `zeros` frames exact zeros.
    fn music(frames: usize, zeros: usize, phase: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|frame| {
                let sample = if frame + zeros >= frames {
                    0.0
                } else {
                    0.5 * ((phase + frame) as f32 * 0.05).sin() + 0.25
                };
                [sample, -sample]
            })
            .collect()
    }

    /// Feeds `buffers` buffers made by `buffer(index)` to a meter at 48 kHz; the index of the
    /// first after which the flag was raised.
    fn first_flag(
        meter: &TapMeter,
        buffers: usize,
        buffer: impl Fn(usize) -> Vec<f32>,
    ) -> Option<usize> {
        meter.set_sample_rate(48_000.0);
        (0..buffers).find(|&index| {
            meter.note_input(&buffer(index), 2);
            meter.take_starved_run()
        })
    }

    #[test]
    fn a_buffer_ends_with_sound_starved_or_silent() {
        assert_eq!(buffer_end(&[], 2), BufferEnd::Silent);
        assert_eq!(buffer_end(&[0.5], 2), BufferEnd::Silent, "no whole frame");
        assert_eq!(buffer_end(&[0.0, -0.0, 0.0, 0.0], 2), BufferEnd::Silent);
        assert_eq!(buffer_end(&[0.3, 0.0, 0.0, 0.0], 2), BufferEnd::Starved);
        assert_eq!(
            buffer_end(&[0.3, 0.0, -0.0, 0.0], 2),
            BufferEnd::Starved,
            "-0 is 0"
        );
        assert_eq!(
            buffer_end(&[0.0, 0.0, 0.0, 0.1], 2),
            BufferEnd::Sound,
            "the right side"
        );
        assert_eq!(buffer_end(&[0.0, 0.0, f32::NAN, 0.0], 2), BufferEnd::Sound);
        assert_eq!(
            buffer_end(&[0.3, 0.0, 0.0, 0.0, 0.7], 2),
            BufferEnd::Starved,
            "a partial frame at the end is not a frame"
        );
        assert_eq!(
            buffer_end(&[0.3, 0.0], 0),
            BufferEnd::Starved,
            "0 channels count as 1"
        );
        assert_eq!(buffer_end(&[0.3], 1), BufferEnd::Sound);
    }

    #[test]
    fn music_that_ends_a_buffer_in_zero_once_or_ends_in_silence_raises_nothing() {
        let meter = TapMeter::new(1.0);
        let once = first_flag(&meter, 500, |index| {
            music(512, usize::from(index == 100), index * 512)
        });
        assert_eq!(once, None, "one natural zero");
        assert_eq!(meter.counters().starved, 1);

        let meter = TapMeter::new(1.0);
        let ended = first_flag(&meter, 500, |index| match index {
            0..100 => music(512, 0, index * 512),
            100 => music(512, 300, index * 512),
            _ => vec![0.0; 1024],
        });
        assert_eq!(ended, None, "a track that ends in digital silence");
        assert_eq!(meter.counters().starved, 1);
    }

    #[test]
    fn zero_tails_on_every_buffer_raise_the_flag_after_one_second() {
        for zeros in [1, 40, 511] {
            let meter = TapMeter::new(1.0);
            let raised = first_flag(&meter, 500, |index| music(512, zeros, index * 512));
            assert_eq!(raised, Some(93), "{zeros} zero frames");
            assert_eq!(meter.counters().starved, 94);
        }
        let meter = TapMeter::new(1.0);
        let raised = first_flag(&meter, 500, |index| music(4096, 3, index * 4096));
        assert_eq!(raised, Some(11), "larger buffers: fewer of them");
    }

    #[test]
    fn silent_buffers_between_starved_ones_keep_the_run_and_sound_ends_it() {
        let meter = TapMeter::new(1.0);
        let raised = first_flag(&meter, 500, |index| {
            if index % 2 == 0 {
                music(512, 4, index * 512)
            } else {
                vec![0.0; 1024]
            }
        });
        assert_eq!(raised, Some(186), "94 starved buffers, silent ones between");

        let meter = TapMeter::new(1.0);
        let reset = first_flag(&meter, 500, |index| {
            music(512, usize::from(index != 90) * 4, 0)
        });
        assert_eq!(
            reset,
            Some(90 + 94),
            "one buffer with sound starts the run again"
        );
    }

    #[test]
    fn the_flag_latches_until_taken_and_rises_again_on_a_new_run() {
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(48_000.0);
        let starved = music(512, 4, 0);
        for _ in 0..94 {
            meter.note_input(&starved, 2);
        }
        meter.note_input(&music(512, 0, 0), 2);
        meter.note_input(&vec![0.0; 1024], 2);
        assert!(meter.take_starved_run(), "latched past sound and silence");
        assert!(!meter.take_starved_run(), "cleared by the take");
        for _ in 0..93 {
            meter.note_input(&starved, 2);
        }
        assert!(!meter.take_starved_run());
        meter.note_input(&starved, 2);
        assert!(
            meter.take_starved_run(),
            "a run that goes on raises it again"
        );
        assert_eq!(meter.counters().starved, 188);
    }

    #[test]
    fn an_unknown_rate_counts_one_second_at_48_khz() {
        let meter = TapMeter::new(1.0);
        let starved = music(512, 4, 0);
        let raised = (0..500).find(|_| {
            meter.note_input(&starved, 2);
            meter.take_starved_run()
        });
        assert_eq!(raised, Some(93));
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(96_000.0);
        let raised = (0..500).find(|_| {
            meter.note_input(&starved, 2);
            meter.take_starved_run()
        });
        assert_eq!(
            raised,
            Some(187),
            "one second at 96 kHz is twice the buffers"
        );
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(44_100.0);
        let raised = (0..500).find(|_| {
            meter.note_input(&starved, 2);
            meter.take_starved_run()
        });
        assert_eq!(raised, Some(86), "one second at 44.1 kHz");
    }
}
