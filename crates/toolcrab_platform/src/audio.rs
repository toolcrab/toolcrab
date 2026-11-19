//! Which processes use audio output, which app owns them, and volume taps on them. Portable
//! types and pure sample math only; the macOS backend talks to the Core Audio HAL.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::Result;

/// A process that holds an audio connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProcess {
    pub pid: i32,
    /// Bundle id reported by the audio system, when the process has one.
    pub bundle_id: Option<String>,
    /// Short process name from the kernel, for a fallback label.
    pub name: Option<String>,
    /// True while the process has an output stream running. That is not "audible": a browser
    /// keeps its stream running for a while in silence.
    pub is_playing: bool,
}

/// What the audio system looks like right now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioSnapshot {
    pub processes: Vec<AudioProcess>,
    /// Unique id of the default output device, if there is one.
    pub default_output: Option<String>,
    /// The system output mute of that device: `None` when there is no device or it has no
    /// mute control.
    pub output_muted: Option<bool>,
    /// The mute of the default input device (the microphone): `None` when there is none or it
    /// has no mute control.
    pub input_muted: Option<bool>,
    /// The system output volume of the default output device, 0 to 1: `None` when there is
    /// no device or it has no volume control.
    pub output_volume: Option<f32>,
    /// The devices that can play sound (without Toolcrab's own tap devices).
    pub outputs: Vec<OutputDevice>,
}

/// How an output device is connected; it picks the device's icon.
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

impl Transport {
    /// From `kAudioDevicePropertyTransportType` and, for built-in devices, the output data
    /// source (`'hdpn'`: headphones).
    pub fn from_codes(transport: u32, data_source: Option<u32>) -> Transport {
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
            t if t == code(b"hdmi") || t == code(b"dprt") || t == code(b"thun") => {
                Transport::Display
            }
            t if t == code(b"airp") => Transport::AirPlay,
            t if t == code(b"virt") => Transport::Virtual,
            t if t == code(b"grup") || t == code(b"agrp") => Transport::Aggregate,
            _ => Transport::Other,
        }
    }
}

/// A device that can play sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    /// Stable across restarts and reconnects.
    pub uid: String,
    pub name: String,
    pub transport: Transport,
}

/// The unique id prefix of Toolcrab's own private aggregate devices (see the tap).
pub const OWN_DEVICE_PREFIX: &str = "org.toolcrab.Toolcrab.";

/// Whether a device belongs in the output list: it has output streams and is not ours.
pub fn is_listed_output(uid: &str, output_streams: usize) -> bool {
    output_streams > 0 && !uid.starts_with(OWN_DEVICE_PREFIX)
}

/// A regular app (one with a Dock icon), as the owner of audio processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub name: String,
}

/// Called with a full snapshot, now and after every change.
pub type OnAudioUpdate = Box<dyn Fn(Result<AudioSnapshot>) + Send>;

/// The system's audio processes. Implementations must be usable from a background thread.
pub trait AudioSource: Send {
    /// Every process that holds an audio connection right now.
    fn processes(&self) -> Result<Vec<AudioProcess>>;

    /// Calls `on_update` with a snapshot at once, then after every change of the process list,
    /// of a process's playing state or of the default output device. A burst of changes gives
    /// one call. Calls come from one background thread. Dropping the returned value stops
    /// watching.
    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>>;

    /// Starts a volume tap on the processes `pids` (an app and its helpers) towards the output
    /// device `output` (a device UID; `TapError::NoOutputDevice` when it is not there), at
    /// `gain`. While the tap exists the processes are heard only through it. Dropping the tap
    /// ends it and their sound returns to normal. Never call it on the main thread: it talks
    /// to the audio server.
    fn start_tap(
        &self,
        pids: &[i32],
        gain: f32,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError>;

    /// Makes the output device `uid` the system default (what the Sound settings do). The new
    /// state arrives through `watch`. Not on the main thread.
    fn set_default_output(&self, uid: &str) -> Result<()>;

    /// Starts a passive tap that only measures the level of `pids`; their sound is not changed
    /// (the tap is "unmuted" and nothing is played). The gain of its meter is unused. Same
    /// threading rules as `start_tap`.
    fn start_meter(&self, pids: &[i32]) -> Result<Box<dyn VolumeTap>, TapError>;

    /// Sets the system output mute of the default output device (what the mute key does).
    /// Fails when there is no device or it has no mute control. The new state arrives through
    /// `watch`. Quick, but it talks to the audio server, so not on the main thread.
    fn set_output_mute(&self, muted: bool) -> Result<()>;

    /// Mutes the default input device (the microphone), as its mute control does; the new state
    /// arrives through `watch`. Fails without a device or a mute control. Not on the main thread.
    fn set_input_mute(&self, muted: bool) -> Result<()>;

    /// The left/right balance of the default output device: 0 is full left, 0.5 the centre,
    /// 1 full right. `None` when there is no device or it has no settable balance (mono, many
    /// HDMI and Bluetooth devices). Changes do not arrive through `watch`. Not on the main
    /// thread.
    fn output_balance(&self) -> Result<Option<f32>>;

    /// Sets the balance of the default output device (as `output_balance`); NaN is refused,
    /// other values are clamped to 0..=1. Fails without a device or a settable balance. Not
    /// on the main thread.
    fn set_output_balance(&self, balance: f32) -> Result<()>;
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
    /// There is no default output device.
    NoOutputDevice,
    /// The audio server refused a step. The usual cause is a missing audio-capture permission.
    Refused { step: &'static str, status: i32 },
}

impl std::fmt::Display for TapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TapError::ProcessesGone => f.write_str("the app's audio processes are gone"),
            TapError::NoOutputDevice => f.write_str("there is no audio output device"),
            TapError::Refused { step, status } => write!(
                f,
                "macOS refused the audio tap ({step}, error {status}); the audio capture permission is \
                 probably missing: allow Toolcrab in System Settings > Privacy & Security > Screen & \
                 System Audio Recording"
            ),
        }
    }
}

impl std::error::Error for TapError {}

/// Output louder than this (about -60 dB) counts as audible.
pub const AUDIBLE_THRESHOLD: f32 = 0.001;

/// How many recent mono samples a tap keeps for the spectrum (twice what one read takes, so
/// the next buffer the audio thread writes never lands in the part being read).
pub const SAMPLE_RING: usize = 4096;

/// Gain, balance, levels and, while asked for, the latest mono samples, shared between a
/// tap's realtime audio thread and readers. Only atomics, so the audio thread never waits or
/// allocates.
#[derive(Debug)]
pub struct TapMeter {
    gain: AtomicU32,
    /// -1 (full left) ..= 1 (full right), as f32 bits.
    balance: AtomicU32,
    peak_in: AtomicU32,
    peak_out: AtomicU32,
    /// Like `peak_out`, read separately by the UI's level display.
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
    /// Mono samples (f32 bits), written round at `written % SAMPLE_RING`.
    ring: Box<[AtomicU32]>,
    /// How many samples were ever written to `ring`.
    written: AtomicU64,
}

/// Peak levels (0.0–1.0 and up) since the previous read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapLevels {
    pub input_peak: f32,
    pub output_peak: f32,
}

impl TapMeter {
    pub fn new(gain: f32) -> Self {
        Self {
            gain: AtomicU32::new(gain.to_bits()),
            balance: AtomicU32::new(0.0f32.to_bits()),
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
        }
    }

    fn micros(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.started).as_micros() as u64
    }

    /// The tap device's sample rate in Hz (`None`: unknown).
    pub fn sample_rate(&self) -> Option<f32> {
        let rate = f32::from_bits(self.sample_rate.load(Ordering::Relaxed));
        (rate.is_finite() && rate > 0.0).then_some(rate)
    }

    /// Sets the sample rate (when the tap starts).
    pub fn set_sample_rate(&self, rate: f32) {
        self.sample_rate.store(rate.to_bits(), Ordering::Relaxed);
    }

    /// Asks the audio thread to keep the latest samples until `until`; it keeps none after.
    pub fn want_samples(&self, until: Instant) {
        self.samples_until
            .store(self.micros(until) + 1, Ordering::Relaxed);
    }

    /// Keeps one buffer's samples (called on the audio thread): `interleaved` holds
    /// `channels` channels per frame; each frame's mean × `gain` goes to the ring. Does
    /// nothing unless `want_samples` asked for samples until after `now`. No allocation, no
    /// lock: one relaxed store per frame and two counters.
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

    /// Copies the latest `out.len()` (at most `SAMPLE_RING / 2`) kept samples into `out`,
    /// oldest first, zeros where fewer were kept (and past `SAMPLE_RING / 2`). False (and `out` untouched) when nothing was
    /// kept within `max_age` before `now`: the samples would be stale.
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

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain.store(gain.max(0.0).to_bits(), Ordering::Relaxed);
    }

    /// The left/right balance, -1 (full left) through 0 (centre) to 1 (full right).
    pub fn balance(&self) -> f32 {
        f32::from_bits(self.balance.load(Ordering::Relaxed))
    }

    /// Sets the balance, clamped to -1..=1; NaN is the centre.
    pub fn set_balance(&self, balance: f32) {
        let balance = if balance.is_nan() {
            0.0
        } else {
            balance.clamp(-1.0, 1.0)
        };
        self.balance.store(balance.to_bits(), Ordering::Relaxed);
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

    /// The output peak since the previous call of this method, which resets it. Independent
    /// of `take_levels`, so the level display and `audio list` do not steal each other's peaks.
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

/// The factors a volume tap multiplies each output channel with: the app's gain, and on the
/// first two channels (left and right) its balance as well.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelGains {
    pub left: f32,
    pub right: f32,
    /// Every channel after the first two (centre, surround), and the only one of a mono device.
    pub other: f32,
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
                other: gain,
            };
        }
        Self {
            left: gain * (1.0 - balance.max(0.0)),
            right: gain * (1.0 + balance.min(0.0)),
            other: gain,
        }
    }

    /// The factor of the device's channel `channel` (0 is left, 1 right).
    pub fn of(&self, channel: usize) -> f32 {
        match channel {
            0 => self.left,
            1 => self.right,
            _ => self.other,
        }
    }
}

/// Copies `input` × the gain of each sample's channel into `output` for one buffer. `output`
/// holds `channels` interleaved channels per frame (1 for one buffer of a planar layout), the
/// first being the device's channel `first`. If the result would go above 1.0 the whole
/// buffer is scaled down to peak at 1.0 (a simple limiter, so boosting never clips). Output
/// samples beyond the input are silenced. Returns the input and output peaks.
pub fn process_buffer(
    input: &[f32],
    output: &mut [f32],
    gains: ChannelGains,
    first: usize,
    channels: usize,
) -> (f32, f32) {
    let channels = channels.max(1);
    let shared = input.len().min(output.len());
    let (mut peak_in, mut peak_out) = (0.0f32, 0.0f32);
    for (index, (target, &sample)) in output[..shared].iter_mut().zip(input).enumerate() {
        peak_in = peak_in.max(sample.abs());
        *target = sample * gains.of(first + index % channels);
        peak_out = peak_out.max(target.abs());
    }
    for target in &mut output[shared..] {
        *target = 0.0;
    }
    if peak_out > 1.0 {
        let scale = 1.0 / peak_out;
        for target in &mut output[..shared] {
            *target *= scale;
        }
        peak_out = 1.0;
    }
    (peak_in, peak_out)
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

#[cfg(test)]
mod tests {
    use super::*;

    const FRESH: Duration = Duration::from_millis(200);

    #[test]
    fn samples_are_kept_only_while_asked_for() {
        let meter = TapMeter::new(1.0);
        let now = Instant::now();
        let mut out = [9.0f32; 4];
        meter.keep_samples(&[0.5, 0.5], 1, 1.0, now);
        assert!(!meter.latest_samples(&mut out, now, FRESH), "never asked");
        assert_eq!(out, [9.0; 4], "untouched");
        meter.want_samples(now + Duration::from_millis(600));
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
            other: gain,
        }
    }

    #[test]
    fn transports_from_the_hal_codes() {
        let code = |text: &[u8; 4]| u32::from_be_bytes(*text);
        assert_eq!(
            Transport::from_codes(code(b"bltn"), None),
            Transport::BuiltInSpeakers
        );
        assert_eq!(
            Transport::from_codes(code(b"bltn"), Some(code(b"ispk"))),
            Transport::BuiltInSpeakers
        );
        assert_eq!(
            Transport::from_codes(code(b"bltn"), Some(code(b"hdpn"))),
            Transport::Headphones
        );
        assert_eq!(
            Transport::from_codes(code(b"blue"), None),
            Transport::Bluetooth
        );
        assert_eq!(
            Transport::from_codes(code(b"blea"), None),
            Transport::Bluetooth
        );
        assert_eq!(Transport::from_codes(code(b"usb "), None), Transport::Usb);
        assert_eq!(
            Transport::from_codes(code(b"hdmi"), None),
            Transport::Display
        );
        assert_eq!(
            Transport::from_codes(code(b"dprt"), None),
            Transport::Display
        );
        assert_eq!(
            Transport::from_codes(code(b"airp"), None),
            Transport::AirPlay
        );
        assert_eq!(
            Transport::from_codes(code(b"virt"), None),
            Transport::Virtual
        );
        assert_eq!(
            Transport::from_codes(code(b"grup"), None),
            Transport::Aggregate
        );
        assert_eq!(Transport::from_codes(0, None), Transport::Other);
        assert_eq!(
            Transport::from_codes(code(b"hdpn"), None),
            Transport::Other,
            "not a transport"
        );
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
        let mut output = [9.0; 4];
        assert_eq!(
            process_buffer(&input, &mut output, plain(1.0), 0, 1),
            (0.75, 0.75)
        );
        assert_eq!(output, input);
    }

    #[test]
    fn gain_scales_down_and_zero_silences() {
        let input = [0.5, -1.0];
        let mut output = [0.0; 2];
        assert_eq!(
            process_buffer(&input, &mut output, plain(0.04), 0, 1),
            (1.0, 0.04)
        );
        assert_eq!(output, [0.02, -0.04]);
        assert_eq!(
            process_buffer(&input, &mut output, plain(0.0), 0, 1),
            (1.0, 0.0)
        );
        assert_eq!(output, [0.0, -0.0]);
    }

    #[test]
    fn boost_below_full_scale_is_not_limited() {
        let input = [0.4, -0.25];
        let mut output = [0.0; 2];
        assert_eq!(
            process_buffer(&input, &mut output, plain(2.0), 0, 1),
            (0.4, 0.8)
        );
        assert_eq!(output, [0.8, -0.5]);
    }

    #[test]
    fn boost_exactly_to_full_scale_is_not_limited() {
        let mut output = [0.0; 1];
        assert_eq!(
            process_buffer(&[0.5], &mut output, plain(2.0), 0, 1),
            (0.5, 1.0)
        );
        assert_eq!(output, [1.0]);
    }

    #[test]
    fn boost_above_full_scale_is_limited_to_one_keeping_proportions() {
        let input = [0.8, -0.4];
        let mut output = [0.0; 2];
        assert_eq!(
            process_buffer(&input, &mut output, plain(2.0), 0, 1),
            (0.8, 1.0)
        );
        assert_eq!(output, [1.0, -0.5]);
    }

    #[test]
    fn longer_output_is_padded_with_silence_and_shorter_is_cut() {
        let mut long = [7.0; 4];
        process_buffer(&[0.5, 0.5], &mut long, plain(1.0), 0, 1);
        assert_eq!(long, [0.5, 0.5, 0.0, 0.0]);
        let mut short = [7.0; 1];
        assert_eq!(
            process_buffer(&[0.1, 0.9], &mut short, plain(1.0), 0, 1),
            (0.1, 0.1),
            "peak of what was copied"
        );
        assert_eq!(short, [0.1]);
    }

    #[test]
    fn empty_buffers() {
        let mut output = [3.0; 2];
        assert_eq!(
            process_buffer(&[], &mut output, plain(1.0), 0, 1),
            (0.0, 0.0)
        );
        assert_eq!(output, [0.0, 0.0]);
        assert_eq!(
            process_buffer(&[0.5], &mut [], plain(1.0), 0, 1),
            (0.0, 0.0)
        );
    }

    #[test]
    fn balance_fades_the_far_side_linearly_and_never_boosts() {
        let gains = |gain, balance| {
            let g = ChannelGains::new(gain, balance, 2);
            (g.left, g.right, g.other)
        };
        assert_eq!(gains(1.0, 0.0), (1.0, 1.0, 1.0), "centre");
        assert_eq!(gains(1.0, 1.0), (0.0, 1.0, 1.0), "full right");
        assert_eq!(gains(1.0, -1.0), (1.0, 0.0, 1.0), "full left");
        assert_eq!(gains(1.0, 0.25), (0.75, 1.0, 1.0));
        assert_eq!(gains(1.0, -0.5), (1.0, 0.5, 1.0));
        assert_eq!(gains(0.5, 0.5), (0.25, 0.5, 0.5), "on top of the volume");
        assert_eq!(gains(2.0, -0.25), (2.0, 1.5, 2.0), "a boost keeps its side");
        assert_eq!(gains(0.0, 0.7), (0.0, 0.0, 0.0), "silent stays silent");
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
            let mut output = [9.0; 6];
            let gains = ChannelGains::new(gain, balance, 2);
            let (peak_in, peak_out) = process_buffer(&input, &mut output, gains, 0, 2);
            let want: Vec<f32> = input
                .iter()
                .enumerate()
                .map(|(i, s)| s * if i % 2 == 0 { left } else { right })
                .collect();
            assert_eq!(output.to_vec(), want, "{gain} {balance}");
            assert_eq!(peak_in, 0.5);
            assert_eq!(peak_out, 0.5 * f32::max(left, right), "{gain} {balance}");
        }
    }

    #[test]
    fn planar_stereo_gets_one_gain_per_buffer() {
        let gains = ChannelGains::new(1.0, 0.5, 2);
        let mut left = [9.0; 3];
        let mut right = [9.0; 3];
        process_buffer(&[0.4, -0.4, 0.2], &mut left, gains, 0, 1);
        process_buffer(&[0.4, -0.4, 0.2], &mut right, gains, 1, 1);
        assert_eq!(left, [0.2, -0.2, 0.1]);
        assert_eq!(right, [0.4, -0.4, 0.2]);
    }

    #[test]
    fn channels_after_the_first_two_keep_the_plain_gain() {
        // Four interleaved channels: L, R, C, LFE.
        let gains = ChannelGains::new(0.5, -1.0, 4);
        let mut output = [9.0; 8];
        process_buffer(&[1.0; 8], &mut output, gains, 0, 4);
        assert_eq!(output, [0.5, 0.0, 0.5, 0.5, 0.5, 0.0, 0.5, 0.5]);
        // A third planar buffer is channel 2.
        let mut centre = [9.0; 2];
        process_buffer(&[1.0, 1.0], &mut centre, gains, 2, 1);
        assert_eq!(centre, [0.5, 0.5]);
    }

    #[test]
    fn mono_output_plays_at_the_plain_gain() {
        let gains = ChannelGains::new(0.5, 1.0, 1);
        let mut output = [9.0; 3];
        assert_eq!(
            process_buffer(&[0.5, -1.0, 0.25], &mut output, gains, 0, 1),
            (1.0, 0.5)
        );
        assert_eq!(output, [0.25, -0.5, 0.125]);
    }

    #[test]
    fn zero_frames_and_zero_channels_are_harmless() {
        let gains = ChannelGains::new(1.0, 0.5, 2);
        assert_eq!(process_buffer(&[], &mut [], gains, 0, 2), (0.0, 0.0));
        let mut output = [9.0; 2];
        assert_eq!(process_buffer(&[], &mut output, gains, 0, 2), (0.0, 0.0));
        assert_eq!(output, [0.0, 0.0]);
        let mut output = [9.0; 2];
        process_buffer(&[1.0, 1.0], &mut output, gains, 0, 0);
        assert_eq!(output, [0.5, 0.5], "0 channels counts as 1: all channel 0");
    }

    #[test]
    fn the_limiter_uses_the_louder_side_after_the_balance() {
        // Boost 2.0 at full right: the left is silent, so only the right decides the limit.
        let gains = ChannelGains::new(2.0, 1.0, 2);
        let mut output = [0.0; 4];
        assert_eq!(
            process_buffer(&[0.9, 0.4, 0.9, -0.25], &mut output, gains, 0, 2),
            (0.9, 0.8),
            "0.4 × 2 is under full scale: not limited"
        );
        assert_eq!(output, [0.0, 0.8, 0.0, -0.5]);
        assert_eq!(
            process_buffer(&[0.1, 0.8, 0.1, -0.4], &mut output, gains, 0, 2),
            (0.8, 1.0)
        );
        assert_eq!(output, [0.0, 1.0, 0.0, -0.5]);
    }

    #[test]
    fn meter_balance_is_shared_clamped_and_centred_on_nan() {
        let meter = TapMeter::new(1.0);
        assert_eq!(meter.balance(), 0.0, "starts at the centre");
        meter.set_balance(-0.3);
        assert_eq!(meter.balance(), -0.3);
        meter.set_balance(1.0);
        assert_eq!(meter.balance(), 1.0);
        meter.set_balance(4.0);
        assert_eq!(meter.balance(), 1.0);
        meter.set_balance(-4.0);
        assert_eq!(meter.balance(), -1.0);
        meter.set_balance(f32::NAN);
        assert_eq!(meter.balance(), 0.0);
        assert_eq!(meter.gain(), 1.0, "the gain is separate");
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
        assert_eq!(meter.gain(), 0.25);
        meter.set_gain(1.5);
        assert_eq!(meter.gain(), 1.5);
        meter.set_gain(-1.0);
        assert_eq!(meter.gain(), 0.0);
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
    fn tap_error_messages() {
        assert_eq!(
            TapError::ProcessesGone.to_string(),
            "the app's audio processes are gone"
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
        assert!(
            refused.contains("Screen & System Audio Recording"),
            "{refused}"
        );
    }
}
