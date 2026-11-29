//! The microphone level: an IO proc on the default input device that keeps only the peak of
//! each buffer (`TapMeter::record`), never the samples. It needs the microphone permission,
//! asked through AVFoundation (`AVCaptureDevice`) before the device starts.
//!
//! The IO proc runs on the audio server's realtime thread and only reads the input buffers
//! and stores the peak in atomics. `Drop` stops the device and destroys the IO proc, which ends
//! the recording (and the system's microphone indicator).

use std::ptr::{NonNull, null};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2::runtime::Bool;
use objc2::{class, msg_send};
use objc2_core_audio::{
    AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, kAudioDevicePropertyStreams, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioStreamPropertyVirtualFormat,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioFormatFlagIsBigEndian, kAudioFormatFlagIsFloat, kAudioFormatFlagIsSignedInteger,
    kAudioFormatLinearPCM,
};
use objc2_foundation::NSString;

use super::audio::default_input;
use crate::audio::{SampleFormat, TapError, TapMeter, VolumeTap, peak_of_bytes};
use crate::{Answer, Permission};

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

/// What to do with the microphone permission before recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MicStart {
    Start,
    /// Show the system prompt; the answer is read when the level is asked for again.
    Ask,
    /// The prompt was shown and is not answered yet.
    Wait,
    Refuse,
}

/// The decision for an `AVAuthorizationStatus` (0 not determined, 1 restricted, 2 denied,
/// 3 authorized) when the prompt was or was not `asked` already in this process. An unknown
/// value refuses.
fn mic_start(status: isize, asked: bool) -> MicStart {
    match status {
        3 => MicStart::Start,
        0 if asked => MicStart::Wait,
        0 => MicStart::Ask,
        _ => MicStart::Refuse,
    }
}

/// The permission an `AVAuthorizationStatus` means: only "not determined" can still be asked.
fn permission_of(status: isize) -> Permission {
    match status {
        3 => Permission::Granted,
        0 => Permission::Missing { can_request: true },
        _ => Permission::Missing { can_request: false },
    }
}

/// The prompt was shown in this process (it is asked for once; the caller polls the answer).
static ASKED: AtomicBool = AtomicBool::new(false);

pub(crate) fn microphone() -> Permission {
    permission_of(microphone_status())
}

/// Shows the prompt unless it was shown in this process or the user answered it already.
pub(crate) fn request_microphone() -> Answer {
    let start = mic_start(microphone_status(), ASKED.load(Ordering::Relaxed));
    if start == MicStart::Ask {
        ask();
    }
    request_answer(start)
}

/// What a request does at `start`: only "not determined, not asked yet" shows the prompt. A
/// prompt shown earlier and not answered is usually still up, so nothing opens over it (the
/// Microphone pane does not list an app before its answer either).
fn request_answer(start: MicStart) -> Answer {
    match start {
        MicStart::Start => Answer::Granted,
        MicStart::Ask | MicStart::Wait => Answer::Prompted,
        MicStart::Refuse => Answer::NoPrompt,
    }
}

fn ask() {
    ASKED.store(true, Ordering::Relaxed);
    show_microphone_prompt();
}

/// The sample format of a stream, if the level can read it.
fn sample_format(format: &AudioStreamBasicDescription) -> Option<SampleFormat> {
    let flags = format.mFormatFlags;
    let native = (flags & kAudioFormatFlagIsBigEndian != 0) == cfg!(target_endian = "big");
    if format.mFormatID != kAudioFormatLinearPCM || !native {
        return None;
    }
    match (format.mBitsPerChannel, flags & kAudioFormatFlagIsFloat != 0) {
        (32, true) => Some(SampleFormat::F32),
        (16, false) if flags & kAudioFormatFlagIsSignedInteger != 0 => Some(SampleFormat::I16),
        _ => None,
    }
}

/// A running level on one input device.
struct MacLevel {
    device: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    started: bool,
    meter: Arc<TapMeter>,
}

impl VolumeTap for MacLevel {
    fn meter(&self) -> Arc<TapMeter> {
        self.meter.clone()
    }
}

impl Drop for MacLevel {
    fn drop(&mut self) {
        // SAFETY: the IO proc was created on this device and is stopped and destroyed once.
        unsafe {
            if self.started {
                AudioDeviceStop(self.device, self.io_proc);
            }
            if self.io_proc.is_some() {
                AudioDeviceDestroyIOProcID(self.device, self.io_proc);
            }
        }
    }
}

fn refused(step: &'static str, status: i32) -> TapError {
    TapError::Refused { step, status }
}

/// Starts the level of the default input device, after the microphone permission.
pub(crate) fn start_input() -> Result<Box<dyn VolumeTap>, TapError> {
    autoreleasepool(|_| {
        match mic_start(microphone_status(), ASKED.load(Ordering::Relaxed)) {
            MicStart::Start => {}
            MicStart::Ask => {
                ask();
                return Err(TapError::MicrophoneAccessPending);
            }
            MicStart::Wait => return Err(TapError::MicrophoneAccessPending),
            MicStart::Refuse => return Err(TapError::NoMicrophoneAccess),
        }
        let device = default_input().ok_or(refused("find the input device", 0))?;
        let format = input_format(device)
            .and_then(|format| sample_format(&format))
            .ok_or(refused("read the input format", 0))?;
        let mut level = MacLevel {
            device,
            io_proc: None,
            started: false,
            meter: Arc::new(TapMeter::new(1.0)),
        };
        let meter = level.meter.clone();
        let block = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _input_time: NonNull<AudioTimeStamp>,
                  _output: NonNull<AudioBufferList>,
                  _output_time: NonNull<AudioTimeStamp>| {
                // SAFETY: the audio server passes a valid input list for the duration of the call.
                let inputs = unsafe { super::tap::buffers(input) };
                let peak = inputs
                    .iter()
                    // SAFETY: each buffer holds `mDataByteSize` bytes (or is null).
                    .map(|buffer| peak_of_bytes(unsafe { bytes(buffer) }, format))
                    .fold(0.0, f32::max);
                meter.record(peak, peak, Instant::now());
            },
        );
        // SAFETY: valid out-pointer and device; the audio server copies the block.
        let status = unsafe {
            AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut level.io_proc),
                device,
                None,
                RcBlock::as_ptr(&block),
            )
        };
        if status != 0 || level.io_proc.is_none() {
            return Err(refused("create the IO proc", status));
        }
        // SAFETY: the device and IO proc were created above.
        let status = unsafe { AudioDeviceStart(device, level.io_proc) };
        if status != 0 {
            return Err(refused("start the input device", status));
        }
        level.started = true;
        Ok(Box::new(level) as Box<dyn VolumeTap>)
    })
}

/// The `AVAuthorizationStatus` of the microphone.
fn microphone_status() -> isize {
    // SAFETY: a class method of AVCaptureDevice with AVFoundation's own media-type constant.
    unsafe { msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio] }
}

/// Shows the system's microphone prompt; the answer is read at a later start.
fn show_microphone_prompt() {
    let done = RcBlock::new(|_granted: Bool| {});
    // SAFETY: a class method of AVCaptureDevice; it copies the completion block.
    unsafe {
        let _: () = msg_send![
            class!(AVCaptureDevice),
            requestAccessForMediaType: AVMediaTypeAudio,
            completionHandler: &*done,
        ];
    }
}

/// The virtual format of the device's first input stream (what the IO proc receives).
fn input_format(device: AudioObjectID) -> Option<AudioStreamBasicDescription> {
    let streams = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyStreams,
        mScope: kAudioObjectPropertyScopeInput,
        mElement: kAudioObjectPropertyElementMain,
    };
    // Room for more streams than a device has; the HAL fills what there is.
    let mut ids = [0 as AudioObjectID; 16];
    read(device, streams, &mut ids)?;
    let stream = ids[0];
    if stream == 0 {
        return None;
    }
    let virtual_format = AudioObjectPropertyAddress {
        mSelector: kAudioStreamPropertyVirtualFormat,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut format = AudioStreamBasicDescription {
        mSampleRate: 0.0,
        mFormatID: 0,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 0,
        mBytesPerFrame: 0,
        mChannelsPerFrame: 0,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    read(stream, virtual_format, &mut format)?;
    Some(format)
}

/// Reads a fixed-size property into `value`; `None` when the HAL refuses.
fn read<T: Copy>(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    value: &mut T,
) -> Option<()> {
    let mut size = size_of::<T>() as u32;
    // SAFETY: `value` is a writable buffer of exactly `size` bytes; the address is valid.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(value).cast(),
        )
    };
    (status == 0).then_some(())
}

/// # Safety
/// The buffer's data must hold `mDataByteSize` readable bytes (or be null).
unsafe fn bytes<'a>(buffer: &AudioBuffer) -> &'a [u8] {
    if buffer.mData.is_null() {
        return &[];
    }
    // SAFETY: guaranteed by the caller.
    unsafe { std::slice::from_raw_parts(buffer.mData.cast::<u8>(), buffer.mDataByteSize as usize) }
}

#[cfg(test)]
mod tests {
    use objc2_core_audio_types::{kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsPacked};

    use super::*;

    fn pcm(flags: u32, bits: u32) -> AudioStreamBasicDescription {
        AudioStreamBasicDescription {
            mSampleRate: 48_000.0,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: flags,
            mBytesPerPacket: bits / 8,
            mFramesPerPacket: 1,
            mBytesPerFrame: bits / 8,
            mChannelsPerFrame: 2,
            mBitsPerChannel: bits,
            mReserved: 0,
        }
    }

    #[test]
    fn only_an_undetermined_status_can_still_be_asked_and_only_authorized_is_granted() {
        assert_eq!(permission_of(3), Permission::Granted);
        assert_eq!(permission_of(0), Permission::Missing { can_request: true });
        for refused in [1, 2] {
            assert_eq!(
                permission_of(refused),
                Permission::Missing { can_request: false },
                "restricted or denied: only System Settings can change it"
            );
        }
        for unknown in [-1, 4, isize::MIN, isize::MAX] {
            assert_eq!(
                permission_of(unknown),
                Permission::Missing { can_request: false },
                "an unknown status {unknown} is no grant"
            );
        }
    }

    #[test]
    fn the_permission_status_decides_whether_the_microphone_starts() {
        for asked in [false, true] {
            assert_eq!(mic_start(3, asked), MicStart::Start, "authorized");
            assert_eq!(
                mic_start(2, asked),
                MicStart::Refuse,
                "denied: no prompt again"
            );
            assert_eq!(
                mic_start(1, asked),
                MicStart::Refuse,
                "restricted by a profile"
            );
            assert_eq!(mic_start(4, asked), MicStart::Refuse, "unknown");
            assert_eq!(mic_start(-1, asked), MicStart::Refuse);
        }
        assert_eq!(
            mic_start(0, false),
            MicStart::Ask,
            "not determined: the prompt"
        );
        assert_eq!(
            mic_start(0, true),
            MicStart::Wait,
            "the prompt is up: not shown a second time"
        );
    }

    #[test]
    fn a_request_prompts_only_while_undetermined_and_not_asked_yet() {
        let answer = |status, asked| request_answer(mic_start(status, asked));
        assert_eq!(answer(0, false), Answer::Prompted, "not determined");
        assert_eq!(
            answer(0, true),
            Answer::Prompted,
            "the prompt is up: no pane over it"
        );
        for asked in [false, true] {
            assert_eq!(answer(3, asked), Answer::Granted, "authorized");
            assert_eq!(answer(2, asked), Answer::NoPrompt, "denied");
            assert_eq!(answer(1, asked), Answer::NoPrompt, "restricted");
            assert_eq!(answer(7, asked), Answer::NoPrompt, "unknown");
        }
    }

    #[test]
    fn float32_and_int16_streams_are_read_in_either_layout() {
        let float = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
        assert_eq!(sample_format(&pcm(float, 32)), Some(SampleFormat::F32));
        let planar = float | kAudioFormatFlagIsNonInterleaved;
        assert_eq!(sample_format(&pcm(planar, 32)), Some(SampleFormat::F32));
        let int = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked;
        assert_eq!(sample_format(&pcm(int, 16)), Some(SampleFormat::I16));
        assert_eq!(
            sample_format(&pcm(int | kAudioFormatFlagIsNonInterleaved, 16)),
            Some(SampleFormat::I16)
        );
    }

    #[test]
    fn other_stream_formats_are_refused() {
        let float = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
        assert_eq!(sample_format(&pcm(float, 64)), None, "float64");
        let int = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked;
        assert_eq!(sample_format(&pcm(int, 24)), None, "int24");
        assert_eq!(sample_format(&pcm(int, 32)), None, "int32");
        assert_eq!(
            sample_format(&pcm(kAudioFormatFlagIsPacked, 16)),
            None,
            "unsigned"
        );
        let swapped = if cfg!(target_endian = "big") {
            0
        } else {
            kAudioFormatFlagIsBigEndian
        };
        assert_eq!(
            sample_format(&pcm(float | swapped, 32)),
            None,
            "foreign byte order"
        );
        let compressed = AudioStreamBasicDescription {
            mFormatID: u32::from_be_bytes(*b"aac "),
            ..pcm(float, 32)
        };
        assert_eq!(sample_format(&compressed), None, "not linear PCM");
    }
}
