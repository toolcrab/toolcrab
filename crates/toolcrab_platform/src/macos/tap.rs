//! A volume tap or a passive meter tap for one app, built from Core Audio parts (macOS 14.4+):
//!
//! 1. a private process tap on the app's processes. A volume tap is "muted when tapped", so
//!    the app is heard only through us; a meter tap is "unmuted", so the app sounds as before;
//! 2. a private aggregate device: the chosen output device (it gives the clock; the default
//!    one for meters) plus that tap as input with drift compensation (without it the
//!    aggregate can come to read the tap ahead of where it is written, a crackle after hours),
//!    at the output device's IO buffer size;
//! 3. an IO block on the aggregate device. A volume tap plays the tap's stereo frames × gain
//!    on the output's left and right channels (whatever the layout), with the app's balance,
//!    gliding each buffer from the previous buffer's gains (a `TAP_FADE` from silence when it
//!    first hears sound, to silence when it closes), after the app's equalizer (`Equalizer`,
//!    tuned whenever the meter's wanted gains or the device's sample rate change, the rate
//!    through a HAL listener); a meter tap only measures the peak and writes silence.
//!
//! The IO block runs on the audio server's realtime thread: it reads the gain, the balance and
//! the equalizer curve and writes the levels, and while the UI asks for them the latest mono
//! samples, through atomics and one try-only lock (`TapMeter`, `Glide`), and never allocates or
//! waits. A volume tap's input that keeps ending in zeros raises `TapMeter::take_starved_run`.
//! `Drop` asks a volume tap to fade out at once; a short-lived thread then waits for that
//! buffer (at most `FADE_WAIT`), stops the device and destroys the IO proc, the aggregate
//! device and the tap, in that order. If Toolcrab crashes, the audio server drops the private
//! tap and device with the process, and the app is heard normally again.

use std::ffi::c_void;
use std::ops::Range;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_audio::{
    AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectAddPropertyListener, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectRemovePropertyListener, CATapDescription,
    CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceSubDeviceListKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyLatency,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertySafetyOffset,
    kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput, kAudioSubDeviceUIDKey,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSString};

use super::audio::{address, default_output, process_object, read_scoped, read_value, write_value};
use super::tap_dump::{self, Cycle, TapDump};
use crate::audio::{
    ChannelGains, Mixdown, TapCounters, TapError, TapGain, TapMeter, VolumeTap, fade_frames,
    peak_of,
};
use crate::equalizer::{EqCurve, Equalizer};

/// A running tap. `Drop` hands its `Parts` to a short-lived thread to release.
struct MacVolumeTap {
    parts: Option<Parts>,
    meter: Arc<TapMeter>,
}

/// The Core Audio objects of one tap. `Drop` releases whatever was created, in reverse order.
struct Parts {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    started: bool,
    /// A volume tap's IO block state (`None`: a meter tap).
    glide: Option<Arc<Glide>>,
    /// The output device, for the buffer size in the closing log line.
    output_device: AudioObjectID,
    /// The sample-rate listener's client, listening on `aggregate` and `output_device`.
    rate_watch: Option<&'static RateWatch>,
    /// When `MacVolumeTap` was dropped.
    closing: Option<Instant>,
    /// For the counters in the closing log line.
    meter: Arc<TapMeter>,
    /// The diagnostic capture (`tap_dump`), written once more after the tap is destroyed.
    dump: Option<Arc<TapDump>>,
}

/// How long a closing volume tap waits for its IO block to play the fade-out buffer.
const FADE_WAIT: Duration = Duration::from_millis(50);
/// How long starting a volume tap waits for its first IO cycle, so a tap it replaces is not
/// closed before the new one plays.
const START_WAIT: Duration = Duration::from_millis(100);

/// What a volume tap's IO block keeps between buffers: the gains its last buffer ended at
/// (silence before the first, so the tap fades in) and whether it closes (it then fades out);
/// the limiter's factor and where the next cycle's input should start; for the debug log,
/// when it first ran and first heard sound; and its equalizer. Atomics only, and the
/// equalizer's lock is only tried: the IO block runs on the audio server's realtime thread.
struct Glide {
    left: AtomicU32,
    right: AtomicU32,
    state: AtomicU8,
    /// The limiter's factor at the end of the last buffer (`Mixdown::limiter`), as f32 bits.
    limiter: AtomicU32,
    /// The input sample time the next IO cycle should start at, as f64 bits (NaN: no cycle
    /// yet).
    next_input: AtomicU64,
    /// When the tap was made; the moments below are microseconds after it (0: not yet).
    made: Instant,
    first_io: AtomicU64,
    first_sound: AtomicU64,
    /// Output sample time minus input sample time of the first IO cycle, in frames
    /// (`u32::MAX`: not known).
    latency: AtomicU32,
    /// The IO block only tries it; `start` takes it once before the IO block runs.
    equalizer: Mutex<TapEqualizer>,
}

/// The samples the equalizer can filter in one buffer (8192 stereo frames); a larger buffer
/// plays unfiltered.
const EQ_SCRATCH: usize = 8192 * 2;

/// A volume tap's equalizer: the filters, the meter's equalizer generation and sample rate
/// they were tuned for, and room for one filtered buffer, allocated before the IO block runs.
struct TapEqualizer {
    equalizer: Equalizer,
    generation: u32,
    sample_rate: f32,
    scratch: Vec<f32>,
}

impl TapEqualizer {
    fn new() -> Self {
        Self {
            equalizer: Equalizer::new(),
            generation: 0,
            sample_rate: 0.0,
            scratch: vec![0.0; EQ_SCRATCH],
        }
    }

    /// Tunes the filters to the meter's equalizer curve and sample rate when either changed
    /// since the last call: gliding there (`Equalizer::set`), or at once when `at_once`.
    fn follow(&mut self, meter: &TapMeter, at_once: bool) {
        let (generation, curve) = meter.equalizer();
        let rate = meter.sample_rate().unwrap_or(0.0);
        if generation != self.generation || rate != self.sample_rate {
            if at_once {
                self.equalizer = Equalizer::tuned(curve, rate);
            } else {
                self.equalizer.set(curve, rate);
            }
            self.generation = generation;
            self.sample_rate = rate;
        }
    }

    /// `source` (`channels` interleaved) through the meter's equalizer: the scratch slice, or
    /// `source` itself when flat or when it does not fit; and whether it was filtered.
    fn filter<'a>(
        &'a mut self,
        source: &'a [f32],
        channels: usize,
        meter: &TapMeter,
    ) -> (&'a [f32], bool) {
        self.follow(meter, false);
        if self.equalizer.is_flat() {
            return (source, false);
        }
        let Some(out) = self.scratch.get_mut(..source.len()) else {
            return (source, false);
        };
        self.equalizer.process(source, channels, out);
        (out, true)
    }
}

/// Before the first buffer with sound: it fades in.
const FRESH: u8 = 0;
const OPEN: u8 = 1;
const CLOSING: u8 = 2;
const FADED: u8 = 3;

impl Glide {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(FRESH),
            ..Self::at(ChannelGains {
                left: 0.0,
                right: 0.0,
            })
        }
    }

    /// Already playing at `gains`.
    fn at(gains: ChannelGains) -> Self {
        Self {
            left: AtomicU32::new(gains.left.to_bits()),
            right: AtomicU32::new(gains.right.to_bits()),
            state: AtomicU8::new(OPEN),
            limiter: AtomicU32::new(1.0f32.to_bits()),
            next_input: AtomicU64::new(f64::NAN.to_bits()),
            made: Instant::now(),
            first_io: AtomicU64::new(0),
            first_sound: AtomicU64::new(0),
            latency: AtomicU32::new(u32::MAX),
            equalizer: Mutex::new(TapEqualizer::new()),
        }
    }

    /// Notes `now` in `slot` unless it holds a moment already.
    fn mark(&self, slot: &AtomicU64, now: Instant) {
        if slot.load(Ordering::Relaxed) == 0 {
            let micros = now.saturating_duration_since(self.made).as_micros();
            slot.store((micros as u64).max(1), Ordering::Relaxed);
        }
    }

    /// The moment noted in `slot`, after `made`.
    fn moment(slot: &AtomicU64) -> Option<Duration> {
        let micros = slot.load(Ordering::Relaxed);
        (micros != 0).then(|| Duration::from_micros(micros))
    }

    /// Notes the latency of the first cycle that has one (a negative or unknown one is not).
    fn note_latency(&self, frames: f64) {
        if self.latency.load(Ordering::Relaxed) == u32::MAX && (0.0..1e9).contains(&frames) {
            self.latency.store(frames as u32, Ordering::Relaxed);
        }
    }

    /// Notes an IO cycle whose input starts at `sample_time` and holds `frames` frames; true
    /// when a cycle came before and this one does not start where it ended.
    fn follows_gap(&self, sample_time: f64, frames: usize) -> bool {
        let next = (sample_time + frames as f64).to_bits();
        let expected = f64::from_bits(self.next_input.swap(next, Ordering::Relaxed));
        !expected.is_nan() && (sample_time - expected).abs() >= 0.5
    }

    fn last(&self) -> ChannelGains {
        ChannelGains {
            left: f32::from_bits(self.left.load(Ordering::Relaxed)),
            right: f32::from_bits(self.right.load(Ordering::Relaxed)),
        }
    }

    fn set_last(&self, gains: ChannelGains) {
        self.left.store(gains.left.to_bits(), Ordering::Relaxed);
        self.right.store(gains.right.to_bits(), Ordering::Relaxed);
    }

    /// Asks the IO block to fade out from its next buffer on.
    fn close(&self) {
        self.state.store(CLOSING, Ordering::Release);
    }

    /// Waits until the IO block played the fade-out buffer, at most `wait`.
    fn wait_faded(&self, wait: Duration) {
        let deadline = Instant::now() + wait;
        while self.state.load(Ordering::Acquire) != FADED && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until the IO block ran once, at most `wait`.
    fn wait_running(&self, wait: Duration) {
        let deadline = Instant::now() + wait;
        while Self::moment(&self.first_io).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl VolumeTap for MacVolumeTap {
    fn meter(&self) -> Arc<TapMeter> {
        self.meter.clone()
    }
}

impl Drop for MacVolumeTap {
    fn drop(&mut self) {
        let Some(mut parts) = self.parts.take() else {
            return;
        };
        if parts.started
            && let Some(glide) = &parts.glide
        {
            glide.close();
        }
        parts.closing = Some(Instant::now());
        // Waiting for the fade and the audio server stay off the caller's thread; if no thread
        // can start, the closure and `parts` are dropped right here instead.
        let _ = std::thread::Builder::new()
            .name("tap close".into())
            .spawn(move || drop(parts));
    }
}

impl Drop for Parts {
    fn drop(&mut self) {
        let closing = self.closing.unwrap_or_else(Instant::now);
        let ms = |at: Instant| at.saturating_duration_since(closing).as_secs_f64() * 1000.0;
        let mut faded = None;
        let mut stopped = None;
        // SAFETY: each id was returned by the matching create call and is released once; calls
        // for parts that were never created are skipped. The IO block's state is shared through
        // `Arc`s the block holds, released with the IO proc.
        unsafe {
            if let Some(watch) = self.rate_watch {
                watch.remove();
            }
            if self.started {
                if let Some(glide) = &self.glide {
                    glide.wait_faded(FADE_WAIT);
                    faded = Some(ms(Instant::now()));
                }
                AudioDeviceStop(self.aggregate, self.io_proc);
                stopped = Some(ms(Instant::now()));
            }
            if self.io_proc.is_some() {
                AudioDeviceDestroyIOProcID(self.aggregate, self.io_proc);
            }
            if self.aggregate != 0 {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            if self.tap != 0 {
                AudioHardwareDestroyProcessTap(self.tap);
            }
        }
        let destroyed = ms(Instant::now());
        if let Some(dump) = self.dump.as_ref().filter(|_| self.started) {
            dump.write_logged();
        }
        let Some(glide) = self.glide.as_ref().filter(|_| self.started) else {
            return;
        };
        let latency = glide.latency.load(Ordering::Relaxed);
        let counters = self.meter.counters();
        let level = if counters == TapCounters::default() {
            log::Level::Debug
        } else {
            log::Level::Info
        };
        log::log!(
            level,
            "tap: closed after {:.1} s; first sound {}, input to output {}; faded {}, stopped {}, \
             destroyed {destroyed:.1} ms after closing; the output device's buffer {} frames; {} \
             hot buffers, {} limited buffers, {} IO gaps, {} short cycles, {} starved buffers",
            closing.saturating_duration_since(glide.made).as_secs_f64(),
            shown_ms(Glide::moment(&glide.first_sound)),
            match self.meter.sample_rate() {
                Some(rate) if latency != u32::MAX => {
                    format!("{:.1} ms", latency as f32 / rate * 1000.0)
                }
                _ => "unknown".to_string(),
            },
            faded.map_or("-".into(), |faded| format!("{faded:.1} ms")),
            stopped.map_or("-".into(), |stopped| format!("{stopped:.1} ms")),
            frames_of(self.output_device).map_or("unknown".into(), |frames| frames.to_string()),
            counters.hot,
            counters.limited,
            counters.gaps,
            counters.short,
            counters.starved,
        );
    }
}

/// What a tap's sample-rate listener reaches: the aggregate, whose nominal rate the IO block
/// runs at, and the tap's meter. Leaked on purpose, about 48 bytes per tap: the HAL may still
/// run a queued callback after a remove. `remove` empties the meter, so the leak never keeps the
/// meter's allocation alive.
struct RateWatch {
    aggregate: AudioObjectID,
    output_device: AudioObjectID,
    /// The last ticket handed to a refresh, taken before its read: a higher ticket reads later.
    tickets: AtomicU64,
    held: Mutex<Held>,
}

/// What a `RateWatch` stores under its lock.
struct Held {
    meter: Weak<TapMeter>,
    /// The ticket of the read the meter's rate came from; 0 before any.
    stored: u64,
}

impl RateWatch {
    fn new(aggregate: AudioObjectID, output_device: AudioObjectID, meter: &Arc<TapMeter>) -> Self {
        Self {
            aggregate,
            output_device,
            tickets: AtomicU64::new(0),
            held: Mutex::new(Held {
                meter: Arc::downgrade(meter),
                stored: 0,
            }),
        }
    }

    /// Listens for a change of the nominal sample rate of `parts`' aggregate and output device.
    fn add(parts: &mut Parts, meter: &Arc<TapMeter>) {
        let watch: &'static RateWatch = Box::leak(Box::new(RateWatch::new(
            parts.aggregate,
            parts.output_device,
            meter,
        )));
        for object in watch.objects() {
            // SAFETY: the address is valid for the call; `watch` is never freed.
            let status = unsafe {
                AudioObjectAddPropertyListener(
                    object,
                    NonNull::from(&address(kAudioDevicePropertyNominalSampleRate)),
                    Some(on_rate_change),
                    watch.client(),
                )
            };
            if status != 0 {
                log::debug!("tap: no sample rate listener on device {object} (error {status})");
            }
        }
        parts.rate_watch = Some(watch);
    }

    /// Stops listening and lets go of the meter.
    fn remove(&'static self) {
        for object in self.objects() {
            // SAFETY: the same arguments as in `add`; a listener that is not there returns an
            // error.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    NonNull::from(&address(kAudioDevicePropertyNominalSampleRate)),
                    Some(on_rate_change),
                    self.client(),
                )
            };
        }
        self.forget_meter();
    }

    /// Reads the aggregate's nominal rate and stores it in the meter: `(before, rate)` when the
    /// stored rate changed.
    fn refresh(&self) -> Option<(f32, f64)> {
        self.refresh_with(|aggregate| {
            read_value::<f64>(aggregate, kAudioDevicePropertyNominalSampleRate).ok()
        })
    }

    /// `refresh` with `read` in place of the HAL read. The read runs outside the lock (a HAL
    /// call under a lock the HAL's listener thread also takes could deadlock); a read that began
    /// before one already stored is dropped, so the newest rate wins.
    fn refresh_with(&self, read: impl FnOnce(AudioObjectID) -> Option<f64>) -> Option<(f32, f64)> {
        if self.held().meter.strong_count() == 0 {
            return None;
        }
        let ticket = self.tickets.fetch_add(1, Ordering::SeqCst) + 1;
        let rate = read(self.aggregate)?;
        let mut held = self.held();
        let meter = held.meter.upgrade()?;
        if ticket < held.stored {
            return None;
        }
        held.stored = ticket;
        let before = meter.sample_rate().unwrap_or(0.0);
        follow_rate(&meter, rate).then_some((before, rate))
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forget_meter(&self) {
        self.held().meter = Weak::new();
    }

    fn objects(&self) -> [AudioObjectID; 2] {
        [self.aggregate, self.output_device]
    }

    fn client(&'static self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

/// Called by the HAL on its own thread when the aggregate's or the output device's nominal
/// sample rate changes: the aggregate's new rate goes to the meter, where the IO block and the
/// audio service read it.
unsafe extern "C-unwind" fn on_rate_change(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is a `RateWatch` leaked in `RateWatch::add`, so it is never freed.
    let watch = unsafe { &*client.cast::<RateWatch>() };
    if let Some((before, rate)) = watch.refresh() {
        log::debug!("tap: the sample rate changed from {before} Hz to {rate} Hz");
    }
    0
}

/// Stores `rate` (Hz) in `meter` when it is a valid rate other than the stored one; true when
/// it did.
fn follow_rate(meter: &TapMeter, rate: f64) -> bool {
    let rate = rate as f32;
    if !(rate.is_finite() && rate > 0.0) || meter.sample_rate() == Some(rate) {
        return false;
    }
    meter.set_sample_rate(rate);
    true
}

/// A moment after the tap was made, for the log.
fn shown_ms(moment: Option<Duration>) -> String {
    moment.map_or("none".into(), |at| {
        format!("{:.1} ms", at.as_secs_f64() * 1000.0)
    })
}

/// A device's IO buffer size in frames.
fn frames_of(device: AudioObjectID) -> Option<u32> {
    read_value::<u32>(device, kAudioDevicePropertyBufferFrameSize).ok()
}

/// What a tap is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Volume,
    Meter,
}

fn refused(step: &'static str, status: i32) -> TapError {
    TapError::Refused { step, status }
}

/// `output`: the device UID to play to; `None` for the current default (meters). A volume tap
/// plays at `level` and with `equalizer` from its first buffer on.
pub(crate) fn start(
    pids: &[crate::Pid],
    level: TapGain,
    equalizer: EqCurve,
    kind: Kind,
    output: Option<&str>,
) -> Result<Box<dyn VolumeTap>, TapError> {
    autoreleasepool(|_| {
        let objects: Vec<AudioObjectID> =
            pids.iter().filter_map(|&pid| process_object(pid)).collect();
        if objects.is_empty() {
            return Err(TapError::ProcessesGone);
        }
        let default = default_output();
        let (output_device, output_uid) = match output {
            Some(uid) => (
                super::devices::device_of(uid).ok_or(TapError::NoOutputDevice)?,
                uid.to_string(),
            ),
            None => default.ok_or(TapError::NoOutputDevice)?,
        };
        let forced = tap_dump::drift_override(std::env::var(tap_dump::DRIFT_VAR).ok().as_deref());
        let drift = forced.unwrap_or(true);
        let drift_label = match (drift, forced.is_some()) {
            (true, false) => "on",
            (false, false) => "off",
            (true, true) => "on (forced)",
            (false, true) => "off (forced)",
        };
        let meter = Arc::new(TapMeter::at(level));
        meter.set_equalizer(equalizer);
        let glide = Arc::new(Glide::new());
        let mut parts = Parts {
            tap: 0,
            aggregate: 0,
            io_proc: None,
            started: false,
            glide: (kind == Kind::Volume).then(|| glide.clone()),
            output_device,
            rate_watch: None,
            closing: None,
            meter: meter.clone(),
            dump: None,
        };
        let device_frames = frames_of(output_device);

        let numbers: Vec<Retained<NSNumber>> = objects
            .iter()
            .map(|&object| NSNumber::numberWithUnsignedInt(object))
            .collect();
        let processes = NSArray::from_retained_slice(&numbers);
        // SAFETY: a freshly allocated description initialised with an array of NSNumbers that
        // hold process object ids, as the initialiser requires.
        let description = unsafe {
            CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &processes)
        };
        // SAFETY: plain property setters and getters on the description we own.
        let tap_uid = unsafe {
            description.setPrivate(true);
            description.setMuteBehavior(match kind {
                Kind::Volume => CATapMuteBehavior::MutedWhenTapped,
                Kind::Meter => CATapMuteBehavior::Unmuted,
            });
            description.UUID().UUIDString()
        };
        // SAFETY: a valid description and a writable id.
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut parts.tap) };
        if status != 0 {
            return Err(refused("create the tap", status));
        }
        let tapped = glide.made.elapsed();

        let aggregate = aggregate_description(&tap_uid, &output_uid, kind, drift);
        // SAFETY: NSDictionary is toll-free bridged to CFDictionary, so the pointer cast is the
        // documented way to pass it; the dictionary outlives the call.
        let status = unsafe {
            let dictionary = &*(Retained::as_ptr(&aggregate) as *const CFDictionary);
            AudioHardwareCreateAggregateDevice(dictionary, NonNull::from(&mut parts.aggregate))
        };
        if status != 0 {
            return Err(refused("create the aggregate device", status));
        }
        let aggregated = glide.made.elapsed();
        // Listening first, so a change right after the read below is not missed.
        RateWatch::add(&mut parts, &meter);
        if let Some(watch) = parts.rate_watch {
            watch.refresh();
        }
        // Tuned before the first buffer, so it starts filtered; and this first take of the
        // lock, which may allocate, stays off the realtime thread.
        glide
            .equalizer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .follow(&meter, true);
        // Started at another size, the aggregate would change the output device's IO size
        // and with it every app's sound.
        if let Some(frames) = device_frames
            && let Err(error) =
                write_value(parts.aggregate, kAudioDevicePropertyBufferFrameSize, frames)
        {
            log::debug!("tap: the aggregate keeps its buffer size: {error:#}");
        }

        let device_inputs = super::devices::input_buffer_count(output_device);
        let aggregate_inputs = super::devices::input_buffer_count(parts.aggregate);
        let tap_count = tap_buffer_count(device_inputs, aggregate_inputs);
        log::debug!(
            "tap: the output device fills {device_inputs:?} input buffers, the aggregate \
             {aggregate_inputs:?}, the tap {tap_count}"
        );

        parts.dump = tap_dump::dump_dir(std::env::var_os(tap_dump::DUMP_VAR).as_deref())
            .filter(|_| kind == Kind::Volume)
            .map(|dir| {
                let facts = format!(
                    "sample rate: {}\nkind: {kind:?}\ndrift compensation: {drift_label}\n\
                     aggregate buffer frames: {:?}\n",
                    meter.sample_rate().unwrap_or(0.0),
                    frames_of(parts.aggregate),
                );
                let label = format!("pid{}", pids.first().map_or(0, |pid| pid.0));
                let dump = Arc::new(TapDump::new(dir, &label, facts, meter.clone()));
                TapDump::spawn_writer(&dump);
                dump
            });
        let block = {
            let (meter, glide, dump) = (meter.clone(), glide.clone(), parts.dump.clone());
            RcBlock::new(
                move |_now: NonNull<AudioTimeStamp>,
                      input: NonNull<AudioBufferList>,
                      input_time: NonNull<AudioTimeStamp>,
                      output: NonNull<AudioBufferList>,
                      output_time: NonNull<AudioTimeStamp>| {
                    // SAFETY: the audio server passes valid buffer lists and time stamps for the
                    // duration of the call.
                    unsafe {
                        match kind {
                            Kind::Volume => {
                                let cycle = Cycle {
                                    input_time: input_time.as_ref().mSampleTime,
                                    output_time: output_time.as_ref().mSampleTime,
                                    host_time: input_time.as_ref().mHostTime,
                                };
                                glide.note_latency(cycle.output_time - cycle.input_time);
                                copy_with_gain(
                                    input,
                                    output,
                                    cycle,
                                    &meter,
                                    &glide,
                                    tap_count,
                                    dump.as_deref(),
                                )
                            }
                            Kind::Meter => measure(input, output, &meter, tap_count),
                        }
                    };
                },
            )
        };
        // SAFETY: valid out-pointer and device; the audio server copies the block, so ours can be
        // dropped at the end of this function.
        let status = unsafe {
            AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut parts.io_proc),
                parts.aggregate,
                None,
                RcBlock::as_ptr(&block),
            )
        };
        if status != 0 || parts.io_proc.is_none() {
            return Err(refused("create the IO proc", status));
        }
        // SAFETY: the device and IO proc were created above.
        let status = unsafe { AudioDeviceStart(parts.aggregate, parts.io_proc) };
        if status != 0 {
            return Err(refused("start the audio device", status));
        }
        parts.started = true;
        let started = glide.made.elapsed();
        if kind == Kind::Volume {
            glide.wait_running(START_WAIT);
        }
        let side = |selector, scope| read_scoped::<u32>(parts.aggregate, selector, scope).ok();
        log::debug!(
            "tap: {kind:?} tap made in {:.1} ms, aggregate {:.1} ms, started {:.1} ms, first IO \
             {}; drift compensation {drift_label}; aggregate buffer {:?} frames, safety offset \
             {:?}/{:?}, \
             latency {:?}/{:?} (in/out); the output device's buffer {:?} frames before, {:?} \
             after the start",
            tapped.as_secs_f64() * 1000.0,
            aggregated.as_secs_f64() * 1000.0,
            started.as_secs_f64() * 1000.0,
            shown_ms(Glide::moment(&glide.first_io)),
            frames_of(parts.aggregate),
            side(
                kAudioDevicePropertySafetyOffset,
                kAudioObjectPropertyScopeInput
            ),
            side(
                kAudioDevicePropertySafetyOffset,
                kAudioObjectPropertyScopeOutput
            ),
            side(kAudioDevicePropertyLatency, kAudioObjectPropertyScopeInput),
            side(kAudioDevicePropertyLatency, kAudioObjectPropertyScopeOutput),
            device_frames,
            frames_of(output_device),
        );
        Ok(Box::new(MacVolumeTap {
            parts: Some(parts),
            meter,
        }) as Box<dyn VolumeTap>)
    })
}

/// The settings of the private aggregate device: the output device as main device and the
/// tap as input, with drift compensation when `drift` (always, unless `TOOLCRAB_TAP_DRIFT`
/// forces it off).
fn aggregate_description(
    tap_uid: &NSString,
    output_uid: &str,
    kind: Kind,
    drift: bool,
) -> Retained<NSDictionary<NSString, NSObject>> {
    let key =
        |key: &std::ffi::CStr| NSString::from_str(key.to_str().expect("Core Audio keys are ASCII"));
    let text = |value: &str| NSString::from_str(value).into_super();
    let flag = |value: bool| NSNumber::numberWithBool(value).into_super().into_super();
    let entry = |pairs: &[(&std::ffi::CStr, Retained<NSObject>)]| {
        let keys: Vec<Retained<NSString>> = pairs.iter().map(|(name, _)| key(name)).collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let values: Vec<Retained<NSObject>> =
            pairs.iter().map(|(_, value)| value.clone()).collect();
        NSDictionary::from_retained_objects(&key_refs, &values)
    };

    let output = entry(&[(kAudioSubDeviceUIDKey, text(output_uid))]);
    let tap = entry(&[
        (
            kAudioSubTapUIDKey,
            NSString::from_str(&tap_uid.to_string()).into_super(),
        ),
        (kAudioSubTapDriftCompensationKey, flag(drift)),
    ]);
    let unique = format!("org.toolcrab.Toolcrab.tap.{}", tap_uid);
    entry(&[
        (kAudioAggregateDeviceUIDKey, text(&unique)),
        (
            kAudioAggregateDeviceNameKey,
            text(match kind {
                Kind::Volume => "Toolcrab volume",
                Kind::Meter => "Toolcrab meter",
            }),
        ),
        (kAudioAggregateDeviceIsPrivateKey, flag(true)),
        (kAudioAggregateDeviceMainSubDeviceKey, text(output_uid)),
        (
            kAudioAggregateDeviceSubDeviceListKey,
            NSArray::from_retained_slice(&[output]).into_super(),
        ),
        (
            kAudioAggregateDeviceTapListKey,
            NSArray::from_retained_slice(&[tap]).into_super(),
        ),
        (kAudioAggregateDeviceTapAutoStartKey, flag(true)),
    ])
}

/// How many input buffers of the aggregate are the tap's, from the input buffer counts read at
/// start: the aggregate's beyond its sub-device's; 1 (an interleaved stereo mixdown) when
/// either is unreadable or the aggregate shows none beyond the device.
fn tap_buffer_count(device_inputs: Option<usize>, aggregate_inputs: Option<usize>) -> usize {
    match (device_inputs, aggregate_inputs) {
        (Some(device), Some(aggregate)) if aggregate > device => aggregate - device,
        _ => 1,
    }
}

/// The input buffers that hold the tap's stream, out of the `available` ones of this cycle:
/// the last `tap_count`. The aggregate lists its sub-device's input buffers first and the
/// tap's after them (Apple documents the sub-device order, not where taps go), so this holds
/// when the device's inputs appear or go while the tap runs (a Bluetooth headset switching
/// between its call and music profiles). Never past `available`.
fn tap_buffers(available: usize, tap_count: usize) -> Range<usize> {
    available.saturating_sub(tap_count)..available
}

/// Plays the tap's stream (its first buffer, interleaved, through the equalizer) on every
/// output buffer, frame by frame (`Mixdown`), gliding over the buffer from the gains `glide` kept to the meter's;
/// the first buffer with sound fades in, and once the tap closes one fades out, each over
/// `fade_frames`. Counts the buffers whose input goes above full scale, those the limiter
/// lowers, the cycles whose input does not start where the previous one's ended and those
/// whose input and output frame counts differ (`TapCounters`); notes how the input ends
/// (`TapMeter::note_input`); and, with a `dump`, notes the
/// cycle and both sides' channel 0 for `out_frames` frames (missing input as zeros).
/// The output's channels are counted across its buffers (interleaved or one per channel), so
/// left and right reach the device's channels 0 and 1. Samples are 32-bit floats, the format
/// the audio server uses for IO procs.
///
/// # Safety
/// Both lists must be valid `AudioBufferList`s whose buffers hold `mDataByteSize` bytes.
unsafe fn copy_with_gain(
    input: NonNull<AudioBufferList>,
    output: NonNull<AudioBufferList>,
    cycle: Cycle,
    meter: &TapMeter,
    glide: &Glide,
    tap_count: usize,
    dump: Option<&TapDump>,
) {
    // SAFETY: the caller guarantees valid lists; `buffers` reads exactly `mNumberBuffers` entries.
    let (inputs, outputs) = unsafe { (buffers(input), buffers(output)) };
    let inputs = &inputs[tap_buffers(inputs.len(), tap_count)];
    let state = glide.state.load(Ordering::Acquire);
    let closing = state >= CLOSING;
    let channels_of = |buffer: &AudioBuffer| (buffer.mNumberChannels as usize).max(1);
    let device_channels = outputs.iter().map(channels_of).sum();
    let out_frames = outputs
        .iter()
        .map(|buffer| buffer.mDataByteSize as usize / size_of::<f32>() / channels_of(buffer))
        .max()
        .unwrap_or(0);
    let level = meter.level();
    let gain = if closing { 0.0 } else { level.gain };
    let gains = ChannelGains::new(gain, level.balance, device_channels);
    let now = Instant::now();
    glide.mark(&glide.first_io, now);
    let span = if state == FRESH || closing {
        fade_frames(meter.sample_rate().unwrap_or(f32::NAN), out_frames)
    } else {
        usize::MAX
    };
    let (source, in_channels): (&[f32], usize) = match inputs.first() {
        // SAFETY: each buffer's data holds `mDataByteSize` bytes of f32 samples.
        Some(buffer) => (unsafe { samples(buffer) }, channels_of(buffer)),
        None => (&[], 1),
    };
    meter.note_input(source, in_channels);
    let in_frames = source.len() / in_channels;
    if glide.follows_gap(cycle.input_time, in_frames) {
        meter.count_gap();
    }
    if in_frames != out_frames {
        meter.count_short();
    }
    if let Some(dump) = dump {
        dump.note_cycle(cycle, in_frames, out_frames);
        let raw = source;
        dump.input.push(out_frames, |frame| {
            raw.get(frame * in_channels).copied().unwrap_or(0.0)
        });
    }
    let raw_peak = peak_of(source);
    if raw_peak > 1.0 {
        meter.count_hot();
    }
    let mut equalizer = glide.equalizer.try_lock().ok();
    let (source, filtered) = match equalizer.as_deref_mut() {
        Some(equalizer) => equalizer.filter(source, in_channels, meter),
        None => (source, false),
    };
    meter.keep_samples(source, in_channels, level.gain, now);
    let mix = Mixdown::gliding(
        source,
        in_channels,
        glide.last(),
        gains,
        span,
        device_channels,
        out_frames,
    )
    .limiter(
        f32::from_bits(glide.limiter.load(Ordering::Relaxed)),
        meter.sample_rate().unwrap_or(f32::NAN),
        filtered.then_some(raw_peak),
    );
    glide
        .limiter
        .store(mix.scale().to_bits(), Ordering::Relaxed);
    if mix.limited() {
        meter.count_limited();
    }
    if mix.peak_in > 0.0 {
        glide.mark(&glide.first_sound, now);
    }
    let (mut peak_out, mut first) = (0.0f32, 0);
    for target in outputs {
        // SAFETY: as above, writable.
        let out = unsafe { samples_mut(target) };
        peak_out = peak_out.max(mix.render(source, out, first, channels_of(target)));
        if let Some(dump) = dump.filter(|_| first == 0) {
            let channels = channels_of(target);
            dump.output.push(out_frames, |frame| {
                out.get(frame * channels).copied().unwrap_or(0.0)
            });
        }
        first += channels_of(target);
    }
    if let Some(dump) = dump.filter(|_| outputs.is_empty()) {
        dump.output.push(out_frames, |_| 0.0);
    }
    meter.record(mix.peak_in, peak_out, now);
    let heard = mix.peak_in > 0.0;
    if state != FRESH || heard {
        glide.set_last(gains);
    }
    match state {
        FRESH if heard => {
            let _ = glide
                .state
                .compare_exchange(FRESH, OPEN, Ordering::AcqRel, Ordering::Acquire);
        }
        CLOSING => glide.state.store(FADED, Ordering::Release),
        _ => {}
    }
}

/// Measures the input peak and writes silence to the output (a meter tap plays nothing; the
/// app is heard directly).
///
/// # Safety
/// Both lists must be valid `AudioBufferList`s whose buffers hold `mDataByteSize` bytes.
unsafe fn measure(
    input: NonNull<AudioBufferList>,
    output: NonNull<AudioBufferList>,
    meter: &TapMeter,
    tap_count: usize,
) {
    // SAFETY: the caller guarantees valid lists; `buffers` reads exactly `mNumberBuffers` entries.
    let (inputs, outputs) = unsafe { (buffers(input), buffers(output)) };
    let inputs = &inputs[tap_buffers(inputs.len(), tap_count)];
    let now = Instant::now();
    let mut peak = 0.0f32;
    for (index, buffer) in inputs.iter().enumerate() {
        // SAFETY: each buffer's data holds `mDataByteSize` bytes of f32 samples.
        let source = unsafe { samples(buffer) };
        peak = peak.max(peak_of(source));
        if index == 0 {
            meter.keep_samples(source, (buffer.mNumberChannels as usize).max(1), 1.0, now);
        }
    }
    for buffer in outputs {
        // SAFETY: as above, writable.
        unsafe { samples_mut(buffer) }.fill(0.0);
    }
    if peak > 1.0 {
        meter.count_hot();
    }
    meter.record(peak, peak, now);
}

/// The buffers of a list (the list stores them inline after its count).
///
/// # Safety
/// `list` must be a valid `AudioBufferList` for the returned lifetime.
pub(super) unsafe fn buffers<'a>(list: NonNull<AudioBufferList>) -> &'a [AudioBuffer] {
    // SAFETY: an AudioBufferList is followed by `mNumberBuffers` AudioBuffers in memory.
    unsafe {
        let list = list.as_ptr();
        std::slice::from_raw_parts(
            (&raw const (*list).mBuffers).cast::<AudioBuffer>(),
            (*list).mNumberBuffers as usize,
        )
    }
}

/// # Safety
/// The buffer's data must hold `mDataByteSize` bytes of f32 samples (or be null).
unsafe fn samples<'a>(buffer: &AudioBuffer) -> &'a [f32] {
    if buffer.mData.is_null() {
        return &[];
    }
    // SAFETY: guaranteed by the caller.
    unsafe {
        std::slice::from_raw_parts(
            buffer.mData.cast::<f32>(),
            buffer.mDataByteSize as usize / size_of::<f32>(),
        )
    }
}

/// # Safety
/// The buffer's data must hold `mDataByteSize` writable bytes of f32 samples (or be null).
unsafe fn samples_mut<'a>(buffer: &AudioBuffer) -> &'a mut [f32] {
    if buffer.mData.is_null() {
        return &mut [];
    }
    // SAFETY: guaranteed by the caller.
    unsafe {
        std::slice::from_raw_parts_mut(
            buffer.mData.cast::<f32>(),
            buffer.mDataByteSize as usize / size_of::<f32>(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equalizer::EqGains;

    /// The buffers a callback gives the tap when the device fills `device_inputs` and the tap
    /// `tap_count`, device first.
    fn layout(device_inputs: usize, tap_count: usize) -> Range<usize> {
        tap_buffers(device_inputs + tap_count, tap_count)
    }

    #[test]
    fn the_tap_has_the_last_buffers_whatever_the_device_fills() {
        for tap_count in [1, 2] {
            for device_inputs in [0, 1, 2] {
                assert_eq!(
                    layout(device_inputs, tap_count),
                    device_inputs..device_inputs + tap_count,
                    "device {device_inputs}, tap {tap_count}"
                );
            }
        }
    }

    #[test]
    fn device_inputs_that_appear_after_start_are_skipped() {
        // Started on a music profile (no inputs), then a call adds the microphone's buffer.
        let tap_count = tap_buffer_count(Some(0), Some(1));
        assert_eq!(tap_buffers(1, tap_count), 0..1);
        assert_eq!(tap_buffers(2, tap_count), 1..2, "not the microphone");
        let tap_count = tap_buffer_count(Some(0), Some(2));
        assert_eq!(tap_buffers(4, tap_count), 2..4, "a non-interleaved tap");
    }

    #[test]
    fn device_inputs_that_go_after_start_leave_the_tap_found() {
        // Started during a call (one input), then the music profile drops it.
        let tap_count = tap_buffer_count(Some(1), Some(2));
        assert_eq!(tap_buffers(2, tap_count), 1..2);
        assert_eq!(tap_buffers(1, tap_count), 0..1, "not silence");
        let tap_count = tap_buffer_count(Some(2), Some(4));
        assert_eq!(tap_buffers(2, tap_count), 0..2);
    }

    #[test]
    fn fewer_buffers_than_the_tap_has_stay_in_bounds() {
        for (available, tap_count) in [(1, 2), (0, 1), (0, 2), (0, 0), (3, 0), (2, 5)] {
            let range = tap_buffers(available, tap_count);
            assert_eq!(range.end, available, "{available}, {tap_count}");
            assert!(range.len() <= tap_count, "{available}, {tap_count}");
            assert!(vec![0u8; available].get(range).is_some(), "in bounds");
        }
        assert!(tap_buffers(0, 1).is_empty(), "no buffer: silence");
    }

    #[test]
    fn the_tap_count_is_what_the_aggregate_has_beyond_the_device() {
        assert_eq!(tap_buffer_count(Some(0), Some(1)), 1);
        assert_eq!(tap_buffer_count(Some(1), Some(2)), 1);
        assert_eq!(tap_buffer_count(Some(2), Some(4)), 2);
        for (device, aggregate) in [
            (None, Some(2)),
            (Some(1), None),
            (None, None),
            (Some(1), Some(1)),
            (Some(2), Some(1)),
            (Some(0), Some(0)),
        ] {
            assert_eq!(
                tap_buffer_count(device, aggregate),
                1,
                "{device:?}, {aggregate:?}: an interleaved tap"
            );
        }
    }

    /// An `AudioBufferList` with room for `N` buffers.
    #[repr(C)]
    struct List<const N: usize> {
        count: u32,
        buffers: [AudioBuffer; N],
    }

    impl<const N: usize> List<N> {
        fn new(data: [&mut [f32]; N], channels: [u32; N]) -> Self {
            let mut index = 0;
            let buffers = data.map(|samples| {
                let buffer = AudioBuffer {
                    mNumberChannels: channels[index],
                    mDataByteSize: size_of_val(samples) as u32,
                    mData: samples.as_mut_ptr().cast(),
                };
                index += 1;
                buffer
            });
            Self {
                count: N as u32,
                buffers,
            }
        }

        fn ptr(&mut self) -> NonNull<AudioBufferList> {
            NonNull::from(self).cast()
        }
    }

    const MIC: f32 = 0.9;
    const APP: f32 = 0.25;

    /// A glide that ended its last buffer at unity, as a running tap at gain 1.
    fn steady() -> Glide {
        Glide::at(ChannelGains::new(1.0, 0.0, 2))
    }

    #[test]
    fn a_cycle_that_does_not_follow_the_previous_one_is_a_gap() {
        let glide = steady();
        assert!(!glide.follows_gap(1000.0, 512), "the first cycle");
        assert!(!glide.follows_gap(1512.0, 512));
        assert!(glide.follows_gap(2536.0, 512), "one cycle skipped");
        assert!(!glide.follows_gap(3048.0, 256));
        assert!(glide.follows_gap(3300.0, 256), "late by a few frames");
        assert!(!glide.follows_gap(3556.0, 0));
        assert!(!glide.follows_gap(3556.25, 512), "within half a frame");
    }

    #[test]
    fn a_volume_tap_counts_hot_and_limited_buffers() {
        let meter = TapMeter::new(1.0);
        let glide = steady();
        let cycle = |level: f32| {
            let mut app = [level; 8];
            let mut input = List::new([&mut app], [2]);
            let mut out = [9.0f32; 8];
            let mut output = List::new([&mut out], [2]);
            // SAFETY: both lists point at live arrays of the stated sizes.
            unsafe {
                copy_with_gain(
                    input.ptr(),
                    output.ptr(),
                    Cycle::UNKNOWN,
                    &meter,
                    &glide,
                    1,
                    None,
                )
            };
            out
        };
        assert_eq!(cycle(1.3), [1.3; 8], "the app's own overs pass at unity");
        assert_eq!(cycle(0.5), [0.5; 8]);
        meter.set_level(2.0, false, 0.0);
        assert!(cycle(0.8).iter().all(|s| s.abs() <= 1.0));
        let counters = meter.counters();
        assert_eq!((counters.hot, counters.limited, counters.gaps), (1, 1, 0));
    }

    #[test]
    fn a_capture_keeps_raw_input_and_played_output_aligned() {
        let meter = Arc::new(TapMeter::new(0.5));
        let dump = TapDump::new(std::env::temp_dir(), "test", String::new(), meter.clone());
        let glide = Glide::at(ChannelGains::new(0.5, 0.0, 2));
        let mut app = [0.8f32, 0.1, -0.4, 0.2, 0.6, 0.3];
        let mut input = List::new([&mut app], [2]);
        let mut out = [9.0f32; 8];
        let mut output = List::new([&mut out], [2]);
        // SAFETY: both lists point at live arrays of the stated sizes.
        unsafe {
            copy_with_gain(
                input.ptr(),
                output.ptr(),
                Cycle::UNKNOWN,
                &meter,
                &glide,
                1,
                Some(&dump),
            )
        };
        assert_eq!(
            dump.input.snapshot(dump.input.written(), 0),
            [0.8, -0.4, 0.6, 0.0],
            "missing input as 0"
        );
        assert_eq!(
            dump.output.snapshot(dump.output.written(), 0),
            [0.4, -0.2, 0.3, 0.0]
        );
        assert_eq!(meter.counters().short, 1);
    }

    #[test]
    fn a_cycle_with_fewer_input_than_output_frames_is_short() {
        let meter = TapMeter::new(1.0);
        let glide = steady();
        let cycle = |in_frames: usize, out_frames: usize| {
            let mut app = vec![APP; in_frames * 2];
            let mut input = List::new([&mut app[..]], [2]);
            let mut out = vec![9.0f32; out_frames * 2];
            let mut output = List::new([&mut out[..]], [2]);
            // SAFETY: both lists point at live buffers of the stated sizes.
            unsafe {
                copy_with_gain(
                    input.ptr(),
                    output.ptr(),
                    Cycle::UNKNOWN,
                    &meter,
                    &glide,
                    1,
                    None,
                )
            };
        };
        cycle(4, 4);
        assert_eq!(meter.counters().short, 0);
        cycle(3, 4);
        cycle(5, 4);
        cycle(0, 4);
        assert_eq!(meter.counters().short, 3);
    }

    #[test]
    fn a_volume_tap_fades_in_glides_to_a_new_gain_and_fades_out() {
        let mut app = [APP; 8];
        let mut input = List::new([&mut app], [2]);
        let meter = TapMeter::new(1.0);
        let glide = Glide::new();
        let mut cycle = || {
            let mut out = [9.0f32; 8];
            let mut output = List::new([&mut out], [2]);
            // SAFETY: both lists point at live arrays of the stated sizes.
            unsafe {
                copy_with_gain(
                    input.ptr(),
                    output.ptr(),
                    Cycle::UNKNOWN,
                    &meter,
                    &glide,
                    1,
                    None,
                )
            };
            out.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        let first = cycle();
        assert_eq!(first, [APP / 4.0, APP / 2.0, APP * 0.75, APP], "a fade in");
        assert_eq!(cycle(), [APP; 4], "then steady");
        meter.set_level(0.5, false, 0.0);
        let lowered = cycle();
        assert!(
            lowered.windows(2).all(|pair| pair[0] > pair[1]),
            "{lowered:?}"
        );
        assert_eq!(lowered[3], APP / 2.0, "the new gain at the end");
        assert_eq!(glide.state.load(Ordering::Relaxed), OPEN);
        glide.state.store(CLOSING, Ordering::Relaxed);
        let closing = cycle();
        assert_eq!(closing[3], 0.0, "a fade out");
        assert!(closing[0] > 0.0);
        assert_eq!(glide.state.load(Ordering::Relaxed), FADED);
        assert_eq!(cycle(), [0.0; 4], "silent after");
    }

    #[test]
    fn a_volume_tap_fades_in_on_its_first_buffer_with_sound() {
        let meter = TapMeter::new(1.0);
        let glide = Glide::new();
        let cycle = |samples: [f32; 8]| {
            let mut app = samples;
            let mut input = List::new([&mut app], [2]);
            let mut out = [9.0f32; 8];
            let mut output = List::new([&mut out], [2]);
            // SAFETY: both lists point at live arrays of the stated sizes.
            unsafe {
                copy_with_gain(
                    input.ptr(),
                    output.ptr(),
                    Cycle::UNKNOWN,
                    &meter,
                    &glide,
                    1,
                    None,
                )
            };
            out.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        for _ in 0..3 {
            assert_eq!(cycle([0.0; 8]), [0.0; 4]);
            assert_eq!(glide.state.load(Ordering::Relaxed), FRESH, "silence waits");
            assert_eq!(glide.last().left, 0.0);
        }
        let late = [0.0, 0.0, 0.0, 0.0, APP, APP, APP, APP];
        assert_eq!(
            cycle(late),
            [0.0, 0.0, APP * 0.75, APP],
            "sound late in a buffer is faded in too"
        );
        assert_eq!(glide.state.load(Ordering::Relaxed), OPEN);
        assert_eq!(cycle([APP; 8]), [APP; 4], "then steady");
        assert_eq!(cycle([0.0; 8]), [0.0; 4]);
        assert_eq!(
            cycle([APP; 8]),
            [APP; 4],
            "a pause once open is no new fade"
        );
    }

    #[test]
    fn a_fade_out_nobody_plays_gives_up_after_its_wait() {
        let glide = steady();
        let start = Instant::now();
        glide.close();
        glide.wait_faded(Duration::from_millis(5));
        assert!(start.elapsed() >= Duration::from_millis(5));
        assert_eq!(glide.state.load(Ordering::Relaxed), CLOSING);
    }

    #[test]
    fn a_fade_out_returns_once_the_block_played_it() {
        let glide = Arc::new(steady());
        let block = glide.clone();
        let player = std::thread::spawn(move || {
            while block.state.load(Ordering::Acquire) != CLOSING {
                std::thread::yield_now();
            }
            block.state.store(FADED, Ordering::Release);
        });
        let start = Instant::now();
        glide.close();
        glide.wait_faded(Duration::from_secs(5));
        player.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(glide.state.load(Ordering::Relaxed), FADED);
    }

    #[test]
    fn a_tap_fades_in_and_out_within_3_ms_and_glides_gain_changes_over_the_buffer() {
        // 1 kHz: the 3 ms fade takes 3 frames of an 8-frame buffer.
        let mut app = [APP; 16];
        let mut input = List::new([&mut app], [2]);
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(1000.0);
        let glide = Glide::new();
        let mut cycle = || {
            let mut out = [9.0f32; 16];
            let mut output = List::new([&mut out], [2]);
            // SAFETY: both lists point at live arrays of the stated sizes.
            unsafe {
                copy_with_gain(
                    input.ptr(),
                    output.ptr(),
                    Cycle::UNKNOWN,
                    &meter,
                    &glide,
                    1,
                    None,
                )
            };
            out.iter()
                .step_by(2)
                .map(|sample| sample / APP)
                .collect::<Vec<f32>>()
        };
        let third = 1.0 / 3.0;
        assert_eq!(
            cycle(),
            [third, 2.0 * third, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            "in"
        );
        assert_eq!(glide.state.load(Ordering::Relaxed), OPEN);
        meter.set_level(0.5, false, 0.0);
        let lowered = cycle();
        assert!(lowered[..4].iter().all(|&level| level > 0.5), "{lowered:?}");
        assert_eq!(lowered[7], 0.5, "a gain change spans the buffer");
        glide.close();
        let closing = cycle();
        assert_eq!(closing[2..], [0.0; 6], "out within the fade");
        assert!(closing[0] > 0.0 && closing[1] > 0.0, "{closing:?}");
        assert_eq!(glide.state.load(Ordering::Relaxed), FADED);
    }

    #[test]
    fn a_volume_tap_notes_when_it_first_ran_and_first_heard_sound() {
        let meter = TapMeter::new(1.0);
        let glide = Glide::new();
        let mut silence = [0.0f32; 8];
        let mut input = List::new([&mut silence], [2]);
        let mut out = [9.0f32; 8];
        let mut output = List::new([&mut out], [2]);
        assert_eq!(Glide::moment(&glide.first_io), None);
        // SAFETY: both lists point at live arrays of the stated sizes.
        unsafe {
            copy_with_gain(
                input.ptr(),
                output.ptr(),
                Cycle::UNKNOWN,
                &meter,
                &glide,
                1,
                None,
            )
        };
        let ran = Glide::moment(&glide.first_io).expect("ran");
        assert_eq!(
            Glide::moment(&glide.first_sound),
            None,
            "silence is no sound"
        );
        let mut app = [APP; 8];
        let mut input = List::new([&mut app], [2]);
        // SAFETY: as above.
        unsafe {
            copy_with_gain(
                input.ptr(),
                output.ptr(),
                Cycle::UNKNOWN,
                &meter,
                &glide,
                1,
                None,
            )
        };
        assert_eq!(Glide::moment(&glide.first_io), Some(ran), "the first stays");
        assert!(Glide::moment(&glide.first_sound).is_some_and(|heard| heard >= ran));
        glide.note_latency(-5.0);
        glide.note_latency(f64::NAN);
        assert_eq!(
            glide.latency.load(Ordering::Relaxed),
            u32::MAX,
            "not a latency"
        );
        glide.note_latency(1024.0);
        glide.note_latency(512.0);
        assert_eq!(glide.latency.load(Ordering::Relaxed), 1024, "the first one");
    }

    #[test]
    fn a_volume_tap_plays_the_app_not_the_device_microphone() {
        let (mut mic, mut app, mut out) = ([MIC; 8], [APP; 8], [1.0f32; 8]);
        let mut input = List::new([&mut mic, &mut app], [2, 2]);
        let mut output = List::new([&mut out], [2]);
        let meter = TapMeter::new(1.0);
        // SAFETY: both lists point at live arrays of the stated sizes.
        unsafe {
            copy_with_gain(
                input.ptr(),
                output.ptr(),
                Cycle::UNKNOWN,
                &meter,
                &steady(),
                1,
                None,
            )
        };
        let levels = meter.take_levels();
        assert_eq!(levels.input_peak, APP);
        assert_eq!(levels.output_peak, APP);
        assert!(out.iter().all(|&sample| sample == APP), "{out:?}");
    }

    #[test]
    fn a_volume_tap_on_an_output_only_device_plays_its_only_buffer() {
        let (mut app, mut out) = ([APP; 8], [1.0f32; 8]);
        let mut input = List::new([&mut app], [2]);
        let mut output = List::new([&mut out], [2]);
        let meter = TapMeter::new(1.0);
        // SAFETY: as above.
        unsafe {
            copy_with_gain(
                input.ptr(),
                output.ptr(),
                Cycle::UNKNOWN,
                &meter,
                &steady(),
                1,
                None,
            )
        };
        assert_eq!(meter.take_levels().input_peak, APP);
        assert!(out.iter().all(|&sample| sample == APP), "{out:?}");
    }

    #[test]
    fn a_volume_tap_without_input_buffers_plays_silence() {
        let mut out = [1.0f32; 8];
        let mut output = List::new([&mut out], [2]);
        let mut empty = List::<0>::new([], []);
        let meter = TapMeter::new(1.0);
        // SAFETY: an empty list is valid; the output points at a live array.
        unsafe {
            copy_with_gain(
                empty.ptr(),
                output.ptr(),
                Cycle::UNKNOWN,
                &meter,
                &steady(),
                1,
                None,
            )
        };
        assert_eq!(meter.take_levels().input_peak, 0.0);
        assert!(out.iter().all(|&sample| sample == 0.0), "{out:?}");
    }

    /// `frames` stereo frames of a 1 kHz sine at 48 kHz, the same on both sides.
    fn stereo_sine(frames: usize) -> Vec<f32> {
        stereo_sine_at(frames, 48_000.0)
    }

    /// `frames` stereo frames of a 1 kHz sine at `rate` Hz, the same on both sides.
    fn stereo_sine_at(frames: usize, rate: f32) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| {
                let s = 0.5 * (std::f32::consts::TAU * 1000.0 * n as f32 / rate).sin();
                [s, s]
            })
            .collect()
    }

    /// Plays `app` through a steady volume tap `cycles` times; the last output.
    fn play(app: &[f32], meter: &TapMeter, glide: &Glide, cycles: usize) -> Vec<f32> {
        let mut out = vec![9.0f32; app.len()];
        for _ in 0..cycles {
            let mut source = app.to_vec();
            let mut input = List::new([&mut source], [2]);
            let mut output = List::new([&mut out], [2]);
            // SAFETY: both lists point at live arrays of the stated sizes.
            unsafe {
                copy_with_gain(
                    input.ptr(),
                    output.ptr(),
                    Cycle::UNKNOWN,
                    meter,
                    glide,
                    1,
                    None,
                )
            };
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn a_volume_tap_plays_through_the_equalizer() {
        // 960 frames: whole periods, so the buffers join into one sine.
        let app = stereo_sine(960);
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(48_000.0);
        let glide = steady();
        let mut cut = EqGains::flat();
        cut.0[5] = -12.0;
        meter.set_equalizer(cut.into());
        play(&app, &meter, &glide, 9);
        meter.take_levels();
        let out = play(&app, &meter, &glide, 1);
        let db = 20.0 * (rms(&out) / rms(&app)).log10();
        assert!((db + 12.0).abs() < 1.0, "the 1 kHz band cut: {db} dB");
        let heard = meter.take_levels().input_peak;
        assert!(heard < 0.25, "the level is measured after the cut: {heard}");

        meter.set_equalizer(EqGains::flat().into());
        let fade = fade_frames(48_000.0, usize::MAX) * 2;
        let faded = play(&app, &meter, &glide, 1);
        assert_ne!(faded[..fade], app[..fade], "fading out");
        assert_eq!(faded[fade..], app[fade..], "flat again after the fade");
        assert_eq!(play(&app, &meter, &glide, 1), app, "flat again: as played");
    }

    #[test]
    fn a_tap_tuned_as_it_starts_filters_its_first_buffer_fully() {
        let app = stereo_sine(960);
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(48_000.0);
        let rock = crate::equalizer::EqPreset::Rock.gains().into();
        meter.set_equalizer(rock);
        let glide = steady();
        glide.equalizer.lock().unwrap().follow(&meter, true);
        let mut expected = vec![0.0; app.len()];
        Equalizer::tuned(rock, 48_000.0).process(&app, 2, &mut expected);
        assert_eq!(play(&app, &meter, &glide, 1), expected);
    }

    #[test]
    fn a_removed_rate_watch_lets_the_meter_go() {
        let meter = Arc::new(TapMeter::new(1.0));
        let watch = RateWatch::new(0, 0, &meter);
        assert_eq!(Arc::weak_count(&meter), 1);
        assert_eq!(
            watch.refresh_with(|_| Some(48_000.0)),
            Some((0.0, 48_000.0))
        );
        watch.forget_meter();
        assert_eq!(Arc::weak_count(&meter), 0, "nothing keeps the allocation");
        let late = || watch.refresh_with(|_| panic!("a late callback reads nothing"));
        assert_eq!(late(), None, "a late callback finds no meter");
        watch.forget_meter();
        assert_eq!(late(), None, "twice is harmless");
    }

    #[test]
    fn a_rate_watch_refresh_stores_a_valid_new_rate_while_the_meter_lives() {
        let meter = Arc::new(TapMeter::new(1.0));
        let watch = RateWatch::new(7, 0, &meter);
        assert_eq!(watch.refresh_with(|_| None), None, "a failed read");
        assert_eq!(meter.sample_rate(), None);
        assert_eq!(
            watch.refresh_with(|object| {
                assert_eq!(object, 7, "the aggregate is read");
                Some(48_000.0)
            }),
            Some((0.0, 48_000.0))
        );
        assert_eq!(watch.refresh_with(|_| Some(48_000.0)), None, "unchanged");
        assert_eq!(
            watch.refresh_with(|_| Some(96_000.0)),
            Some((48_000.0, 96_000.0))
        );
        assert_eq!(meter.sample_rate(), Some(96_000.0));
    }

    /// A refresh on its own thread, paused in its read.
    struct Paused {
        /// Lets the read tell its rate.
        go: std::sync::mpsc::Sender<()>,
        thread: std::thread::JoinHandle<Option<(f32, f64)>>,
    }

    impl Paused {
        /// Returns once the read began.
        fn new(watch: &Arc<RateWatch>, rate: f64) -> Self {
            let (entered, begun) = std::sync::mpsc::channel();
            let (go, may_tell) = std::sync::mpsc::channel::<()>();
            let watch = watch.clone();
            let thread = std::thread::spawn(move || {
                watch.refresh_with(|_| {
                    entered.send(()).unwrap();
                    may_tell.recv().unwrap();
                    Some(rate)
                })
            });
            begun.recv_timeout(Duration::from_secs(5)).unwrap();
            Self { go, thread }
        }

        /// Lets the read tell its rate; what the refresh came to.
        fn finish(self) -> Option<(f32, f64)> {
            self.go.send(()).unwrap();
            self.thread.join().unwrap()
        }
    }

    fn watched_meter() -> (Arc<TapMeter>, Arc<RateWatch>) {
        let meter = Arc::new(TapMeter::new(1.0));
        let watch = Arc::new(RateWatch::new(0, 0, &meter));
        (meter, watch)
    }

    #[test]
    fn a_rate_read_before_a_change_cannot_overwrite_the_newer_rate() {
        let (meter, watch) = watched_meter();
        let start = Paused::new(&watch, 48_000.0);
        // The device has switched to 96 kHz; its listener reads while the start is in its read
        // (`Paused::new` returns only once the read began).
        let listener = Paused::new(&watch, 96_000.0);
        assert_eq!(start.finish(), Some((0.0, 48_000.0)));
        assert_eq!(listener.finish(), Some((48_000.0, 96_000.0)));
        assert_eq!(meter.sample_rate(), Some(96_000.0), "the newest rate wins");
    }

    #[test]
    fn a_listener_done_inside_the_start_read_keeps_its_rate() {
        let (meter, watch) = watched_meter();
        let start = Paused::new(&watch, 48_000.0);
        assert_eq!(
            watch.refresh_with(|_| Some(96_000.0)),
            Some((0.0, 96_000.0)),
            "stored while the start is still in its read"
        );
        assert_eq!(start.finish(), None, "the older read is dropped");
        assert_eq!(meter.sample_rate(), Some(96_000.0));
    }

    #[test]
    fn a_start_done_before_the_listener_is_overwritten_by_it() {
        let (meter, watch) = watched_meter();
        assert_eq!(
            watch.refresh_with(|_| Some(48_000.0)),
            Some((0.0, 48_000.0))
        );
        assert_eq!(
            watch.refresh_with(|_| Some(96_000.0)),
            Some((48_000.0, 96_000.0))
        );
        assert_eq!(meter.sample_rate(), Some(96_000.0));
    }

    #[test]
    fn of_two_listeners_the_later_read_wins_whichever_stores_last() {
        let (meter, watch) = watched_meter();
        let first = Paused::new(&watch, 48_000.0);
        assert_eq!(
            watch.refresh_with(|_| Some(96_000.0)),
            Some((0.0, 96_000.0))
        );
        assert_eq!(first.finish(), None);
        assert_eq!(meter.sample_rate(), Some(96_000.0));
    }

    #[test]
    fn a_failed_later_read_lets_an_earlier_one_store() {
        let (meter, watch) = watched_meter();
        let first = Paused::new(&watch, 48_000.0);
        assert_eq!(watch.refresh_with(|_| None), None);
        assert_eq!(first.finish(), Some((0.0, 48_000.0)));
        assert_eq!(meter.sample_rate(), Some(48_000.0));
    }

    #[test]
    fn a_rate_is_stored_only_when_valid_and_new() {
        let meter = TapMeter::new(1.0);
        let invalid = [0.0, -0.0, -48_000.0, f64::NAN, f64::INFINITY];
        for rate in invalid {
            assert!(!follow_rate(&meter, rate), "{rate}");
            assert_eq!(meter.sample_rate(), None, "{rate}");
        }
        assert!(follow_rate(&meter, 48_000.0));
        assert!(!follow_rate(&meter, 48_000.0), "the same rate again");
        assert!(follow_rate(&meter, 44_100.0));
        for rate in invalid {
            assert!(!follow_rate(&meter, rate), "{rate}");
            assert_eq!(
                meter.sample_rate(),
                Some(44_100.0),
                "{rate}: a bad read keeps the last rate"
            );
        }
        assert!(follow_rate(&meter, 96_000.0));
        assert_eq!(meter.sample_rate(), Some(96_000.0));
    }

    #[test]
    fn a_new_rate_retunes_the_equalizer_while_the_tap_plays() {
        let meter = TapMeter::new(1.0);
        let mut cut = EqGains::flat();
        cut.0[5] = -12.0;
        meter.set_equalizer(cut.into());
        let glide = steady();
        // 1 kHz in whole periods at each rate, so the buffers join into one sine.
        for (rate, frames) in [(48_000.0, 960), (96_000.0, 960), (44_100.0, 882)] {
            assert!(follow_rate(&meter, f64::from(rate)));
            let app = stereo_sine_at(frames, rate);
            play(&app, &meter, &glide, 9);
            let out = play(&app, &meter, &glide, 1);
            let db = 20.0 * (rms(&out) / rms(&app)).log10();
            assert!(
                (db + 12.0).abs() < 1.0,
                "the 1 kHz cut at {rate} Hz: {db} dB"
            );
        }
        let app = stereo_sine_at(96_000, 96_000.0);
        let mut stale = vec![0.0; app.len()];
        Equalizer::tuned(cut.into(), 48_000.0).process(&app, 2, &mut stale);
        let db = 20.0 * (rms(&stale[96_000..]) / rms(&app[96_000..])).log10();
        assert!(
            db > -9.0,
            "tuned for 48 kHz the cut would miss 1 kHz: {db} dB"
        );
    }

    #[test]
    fn a_flat_equalizer_leaves_the_sound_as_it_was() {
        let app = stereo_sine(960);
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(48_000.0);
        assert_eq!(play(&app, &meter, &steady(), 3), app);
    }

    #[test]
    fn a_buffer_larger_than_the_scratch_plays_unfiltered() {
        let app = stereo_sine(EQ_SCRATCH / 2 + 1);
        let meter = TapMeter::new(1.0);
        meter.set_sample_rate(48_000.0);
        let mut cut = EqGains::flat();
        cut.0[5] = -12.0;
        meter.set_equalizer(cut.into());
        assert_eq!(play(&app, &meter, &steady(), 2), app);
        let fits = stereo_sine(EQ_SCRATCH / 2);
        assert_ne!(
            play(&fits, &meter, &steady(), 1),
            fits,
            "one frame less is filtered"
        );
    }

    #[test]
    fn a_meter_measures_the_app_not_the_device_microphone() {
        let (mut mic_left, mut mic_right, mut app, mut out) =
            ([MIC; 4], [MIC; 4], [APP; 8], [1.0f32; 8]);
        // A non-interleaved microphone: one buffer per channel.
        let mut input = List::new([&mut mic_left, &mut mic_right, &mut app], [1, 1, 2]);
        let mut output = List::new([&mut out], [2]);
        let meter = TapMeter::new(1.0);
        // SAFETY: as above.
        unsafe { measure(input.ptr(), output.ptr(), &meter, 1) };
        assert_eq!(meter.take_levels().input_peak, APP);
        assert!(
            out.iter().all(|&sample| sample == 0.0),
            "a meter plays nothing"
        );

        // SAFETY: as above.
        unsafe { measure(input.ptr(), output.ptr(), &meter, 3) };
        assert_eq!(
            meter.take_levels().input_peak,
            MIC,
            "a tap of three buffers peaks over all of them"
        );
    }
}
