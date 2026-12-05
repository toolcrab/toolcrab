//! A volume tap or a passive meter tap for one app, built from Core Audio parts (macOS 14.4+):
//!
//! 1. a private process tap on the app's processes. A volume tap is "muted when tapped", so
//!    the app is heard only through us; a meter tap is "unmuted", so the app sounds as before;
//! 2. a private aggregate device: the chosen output device (it gives the clock; the default
//!    one for meters) plus that tap as input;
//! 3. an IO block on the aggregate device. A volume tap plays the tap's stereo frames × gain
//!    on the output's left and right channels (whatever the layout), with the app's balance,
//!    gliding each buffer from the previous buffer's gains (from silence when it starts, to
//!    silence when it closes); a meter tap only measures the peak and writes silence.
//!
//! The IO block runs on the audio server's realtime thread: it reads the gain and the balance
//! and writes the levels, and while the UI asks for them the latest mono samples, through
//! atomics only (`TapMeter`), and never allocates or locks.
//! Teardown runs in `Drop` on the caller's thread, in order: let a volume tap fade out (one
//! buffer, waited for up to `FADE_WAIT`), stop the device, destroy the IO proc, the aggregate
//! device, then the tap. If Toolcrab crashes, the audio server drops the private tap and
//! device with the process, and the app is heard normally again.

use std::ops::Range;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_audio::{
    AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectID, CATapDescription, CATapMuteBehavior,
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceSubDeviceListKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyNominalSampleRate, kAudioSubDeviceUIDKey,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSString};

use super::audio::{default_output, process_object, read_value};
use crate::audio::{ChannelGains, Mixdown, TapError, TapMeter, VolumeTap, peak_of};

/// The Core Audio objects of one tap. `Drop` releases whatever was created, in reverse order.
struct MacVolumeTap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    started: bool,
    meter: Arc<TapMeter>,
    /// A volume tap's IO block state (`None`: a meter tap).
    glide: Option<Arc<Glide>>,
}

/// How long a closing volume tap waits for its IO block to play the fade-out buffer.
const FADE_WAIT: Duration = Duration::from_millis(50);

/// What a volume tap's IO block keeps between buffers: the gains its last buffer ended at
/// (silence before the first, so the tap fades in) and whether it closes (it then fades out).
/// Atomics only: the IO block runs on the audio server's realtime thread.
struct Glide {
    left: AtomicU32,
    right: AtomicU32,
    state: AtomicU8,
}

const OPEN: u8 = 0;
const CLOSING: u8 = 1;
const FADED: u8 = 2;

impl Glide {
    fn new() -> Self {
        Self::at(ChannelGains {
            left: 0.0,
            right: 0.0,
        })
    }

    fn at(gains: ChannelGains) -> Self {
        Self {
            left: AtomicU32::new(gains.left.to_bits()),
            right: AtomicU32::new(gains.right.to_bits()),
            state: AtomicU8::new(OPEN),
        }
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

    /// Asks the IO block to fade out; waits until it played that buffer, at most `wait`.
    fn fade_out(&self, wait: Duration) {
        self.state.store(CLOSING, Ordering::Release);
        let deadline = Instant::now() + wait;
        while self.state.load(Ordering::Acquire) != FADED && Instant::now() < deadline {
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
        // SAFETY: each id was returned by the matching create call and is released once; calls
        // for parts that were never created are skipped.
        unsafe {
            if self.started {
                if let Some(glide) = &self.glide {
                    glide.fade_out(FADE_WAIT);
                }
                AudioDeviceStop(self.aggregate, self.io_proc);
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
    }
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

/// `output`: the device UID to play to; `None` for the current default (meters).
pub(crate) fn start(
    pids: &[crate::Pid],
    gain: f32,
    kind: Kind,
    output: Option<&str>,
) -> Result<Box<dyn VolumeTap>, TapError> {
    autoreleasepool(|_| {
        let objects: Vec<AudioObjectID> =
            pids.iter().filter_map(|&pid| process_object(pid)).collect();
        if objects.is_empty() {
            return Err(TapError::ProcessesGone);
        }
        let (output_device, output_uid) = match output {
            Some(uid) => (
                super::devices::device_of(uid).ok_or(TapError::NoOutputDevice)?,
                uid.to_string(),
            ),
            None => default_output().ok_or(TapError::NoOutputDevice)?,
        };
        let mut parts = MacVolumeTap {
            tap: 0,
            aggregate: 0,
            io_proc: None,
            started: false,
            meter: Arc::new(TapMeter::new(gain)),
            glide: (kind == Kind::Volume).then(|| Arc::new(Glide::new())),
        };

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

        let aggregate = aggregate_description(&tap_uid, &output_uid, kind);
        // SAFETY: NSDictionary is toll-free bridged to CFDictionary, so the pointer cast is the
        // documented way to pass it; the dictionary outlives the call.
        let status = unsafe {
            let dictionary = &*(Retained::as_ptr(&aggregate) as *const CFDictionary);
            AudioHardwareCreateAggregateDevice(dictionary, NonNull::from(&mut parts.aggregate))
        };
        if status != 0 {
            return Err(refused("create the aggregate device", status));
        }
        if let Ok(rate) = read_value::<f64>(parts.aggregate, kAudioDevicePropertyNominalSampleRate)
        {
            parts.meter.set_sample_rate(rate as f32);
        }

        let device_inputs = super::devices::input_buffer_count(output_device);
        let aggregate_inputs = super::devices::input_buffer_count(parts.aggregate);
        let tap_count = tap_buffer_count(device_inputs, aggregate_inputs);
        log::debug!(
            "tap: the output device fills {device_inputs:?} input buffers, the aggregate \
             {aggregate_inputs:?}, the tap {tap_count}"
        );

        let meter = parts.meter.clone();
        let glide = parts
            .glide
            .clone()
            .unwrap_or_else(|| Arc::new(Glide::new()));
        let block = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _input_time: NonNull<AudioTimeStamp>,
                  output: NonNull<AudioBufferList>,
                  _output_time: NonNull<AudioTimeStamp>| {
                // SAFETY: the audio server passes valid buffer lists for the duration of the call.
                unsafe {
                    match kind {
                        Kind::Volume => copy_with_gain(input, output, &meter, &glide, tap_count),
                        Kind::Meter => measure(input, output, &meter, tap_count),
                    }
                };
            },
        );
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
        Ok(Box::new(parts) as Box<dyn VolumeTap>)
    })
}

/// The settings of the private aggregate device: the default output as main device and the
/// tap as input, with drift compensation (the tap and the device run on different clocks).
fn aggregate_description(
    tap_uid: &NSString,
    output_uid: &str,
    kind: Kind,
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
        (kAudioSubTapDriftCompensationKey, flag(true)),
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

/// Plays the tap's stream (its first buffer, interleaved) on every output buffer, frame
/// by frame (`Mixdown`), gliding from the gains `glide` kept to the meter's (to silence once
/// the tap closes). The output's channels are counted across its buffers (interleaved or
/// one per channel), so left and right reach the device's channels 0 and 1. Samples are
/// 32-bit floats, the format the audio server uses for IO procs.
///
/// # Safety
/// Both lists must be valid `AudioBufferList`s whose buffers hold `mDataByteSize` bytes.
unsafe fn copy_with_gain(
    input: NonNull<AudioBufferList>,
    output: NonNull<AudioBufferList>,
    meter: &TapMeter,
    glide: &Glide,
    tap_count: usize,
) {
    // SAFETY: the caller guarantees valid lists; `buffers` reads exactly `mNumberBuffers` entries.
    let (inputs, outputs) = unsafe { (buffers(input), buffers(output)) };
    let inputs = &inputs[tap_buffers(inputs.len(), tap_count)];
    let closing = glide.state.load(Ordering::Acquire) != OPEN;
    let channels_of = |buffer: &AudioBuffer| (buffer.mNumberChannels as usize).max(1);
    let device_channels = outputs.iter().map(channels_of).sum();
    let out_frames = outputs
        .iter()
        .map(|buffer| buffer.mDataByteSize as usize / size_of::<f32>() / channels_of(buffer))
        .max()
        .unwrap_or(0);
    let gain = if closing { 0.0 } else { meter.gain() };
    let gains = ChannelGains::new(gain, meter.balance(), device_channels);
    let now = Instant::now();
    let (source, in_channels): (&[f32], usize) = match inputs.first() {
        // SAFETY: each buffer's data holds `mDataByteSize` bytes of f32 samples.
        Some(buffer) => (unsafe { samples(buffer) }, channels_of(buffer)),
        None => (&[], 1),
    };
    meter.keep_samples(source, in_channels, meter.gain(), now);
    let mix = Mixdown::gliding(
        source,
        in_channels,
        glide.last(),
        gains,
        device_channels,
        out_frames,
    );
    let (mut peak_out, mut first) = (0.0f32, 0);
    for target in outputs {
        // SAFETY: as above, writable.
        let out = unsafe { samples_mut(target) };
        peak_out = peak_out.max(mix.render(source, out, first, channels_of(target)));
        first += channels_of(target);
    }
    meter.record(mix.peak_in, peak_out, now);
    glide.set_last(gains);
    if closing {
        glide.state.store(FADED, Ordering::Release);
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
    fn a_volume_tap_fades_in_glides_to_a_new_gain_and_fades_out() {
        let mut app = [APP; 8];
        let mut input = List::new([&mut app], [2]);
        let meter = TapMeter::new(1.0);
        let glide = Glide::new();
        let mut cycle = || {
            let mut out = [9.0f32; 8];
            let mut output = List::new([&mut out], [2]);
            // SAFETY: both lists point at live arrays of the stated sizes.
            unsafe { copy_with_gain(input.ptr(), output.ptr(), &meter, &glide, 1) };
            out.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        let first = cycle();
        assert_eq!(first, [APP / 4.0, APP / 2.0, APP * 0.75, APP], "a fade in");
        assert_eq!(cycle(), [APP; 4], "then steady");
        meter.set_gain(0.5);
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
    fn a_fade_out_nobody_plays_gives_up_after_its_wait() {
        let glide = steady();
        let start = Instant::now();
        glide.fade_out(Duration::from_millis(5));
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
        glide.fade_out(Duration::from_secs(5));
        player.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(glide.state.load(Ordering::Relaxed), FADED);
    }

    #[test]
    fn a_volume_tap_plays_the_app_not_the_device_microphone() {
        let (mut mic, mut app, mut out) = ([MIC; 8], [APP; 8], [1.0f32; 8]);
        let mut input = List::new([&mut mic, &mut app], [2, 2]);
        let mut output = List::new([&mut out], [2]);
        let meter = TapMeter::new(1.0);
        // SAFETY: both lists point at live arrays of the stated sizes.
        unsafe { copy_with_gain(input.ptr(), output.ptr(), &meter, &steady(), 1) };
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
        unsafe { copy_with_gain(input.ptr(), output.ptr(), &meter, &steady(), 1) };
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
        unsafe { copy_with_gain(empty.ptr(), output.ptr(), &meter, &steady(), 1) };
        assert_eq!(meter.take_levels().input_peak, 0.0);
        assert!(out.iter().all(|&sample| sample == 0.0), "{out:?}");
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
