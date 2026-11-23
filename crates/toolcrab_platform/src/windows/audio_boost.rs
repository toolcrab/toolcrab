//! The boost above 100 %: one thread per captured process tree takes the app's sound with a
//! process loopback (`ActivateAudioInterfaceAsync`, Windows build 20348 and later) and plays it
//! again on the device the app's sessions are on, × gain / the session volume it was captured
//! at. Below that the same capture runs without playback, only for the spectrum's samples, and
//! starts playing in place when the app is boosted. The thread runs under MMCSS "Pro Audio" and
//! has its own COM apartment; the rules live in `session_model`.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use ::windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX,
};
use ::windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use ::windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoCreateInstance};
use ::windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};
use ::windows::Win32::System::Variant::VT_BLOB;
use ::windows::core::{HRESULT, HSTRING, IUnknown, Interface, Ref, w};

use super::imaging::Com;
use super::session_model as model;
use crate::audio::{ChannelGains, Mixdown, TapError, TapMeter, peak_of};

/// The format both streams use; Windows converts to and from the device's own.
pub(super) const RATE: u32 = 48_000;
pub(super) const CHANNELS: usize = 2;
/// The capture buffer, in 100 ns units (packets come every 10 ms).
const CAPTURE_BUFFER: i64 = 200_000;
/// The playback buffer, in 100 ns units.
const RENDER_BUFFER: i64 = 500_000;
/// Silence played first, so a late capture packet does not starve the playback.
const PREFILL: Duration = Duration::from_millis(20);
/// Waiting longer than this means the playback runs ahead of the capture: a packet is dropped.
const MOST_QUEUED: Duration = Duration::from_millis(45);
/// How long the activation and the start of the streams may take; a link's start and its first
/// playback together stay below the worker's answer timeout.
const START_WAIT: Duration = Duration::from_secs(2);
/// The longest packet a capture hands over (one second); the buffers are this large, so the
/// audio thread never allocates.
const MOST_FRAMES: usize = RATE as usize;

pub(super) fn format() -> WAVEFORMATEX {
    let align = (CHANNELS * 4) as u16;
    WAVEFORMATEX {
        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
        nChannels: CHANNELS as u16,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * u32::from(align),
        nBlockAlign: align,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

/// The session volume the captured sound was taken at, shared with the worker: 0 (play
/// nothing) until the session is lowered and its new volume can have reached the capture.
pub(super) struct Level(AtomicU32);

impl Level {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self(AtomicU32::new(0.0f32.to_bits())))
    }

    pub(super) fn set(&self, volume: f32) {
        self.0.store(volume.to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

/// Set by the session callbacks on a change Toolcrab did not make (a session raised from
/// elsewhere, a new session): every copy plays silence until the worker has caught up.
static HUSH: AtomicBool = AtomicBool::new(false);
/// Set by the worker while the volumes it re-applied after a `HUSH` have not reached the
/// captures yet; the copies stay silent.
static CATCHING_UP: AtomicBool = AtomicBool::new(false);

/// Silences every copy; safe in a COM callback (one atomic store).
pub(super) fn hush() {
    HUSH.store(true, Ordering::SeqCst);
}

/// Whether a `hush` waits for the worker.
pub(super) fn hush_pending() -> bool {
    HUSH.load(Ordering::SeqCst)
}

/// Takes a pending `hush` for the worker, which re-applies the volumes next and then calls
/// `caught_up`; the copies stay silent in between. True when one was pending.
pub(super) fn take_hush() -> bool {
    if !HUSH.load(Ordering::SeqCst) {
        return false;
    }
    CATCHING_UP.store(true, Ordering::SeqCst);
    HUSH.store(false, Ordering::SeqCst);
    true
}

/// Lets the copies play again after `take_hush` (a newer `hush` still silences them).
pub(super) fn caught_up() {
    CATCHING_UP.store(false, Ordering::SeqCst);
}

fn hushed() -> bool {
    HUSH.load(Ordering::SeqCst) || CATCHING_UP.load(Ordering::SeqCst)
}

/// What the worker asks of a running link.
enum Command {
    /// Play the capture on an endpoint (an `IMMDevice` id) at a level; answers once it plays.
    Play(HSTRING, Arc<Level>, mpsc::Sender<Result<(), TapError>>),
    /// Stop playing (the capture goes on); answers once the playback stopped.
    Quiet(mpsc::Sender<()>),
}

/// One running capture, playing or not; dropping it stops the thread and waits for it.
pub(super) struct Link {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    commands: mpsc::Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Link {
    /// Starts capturing the process tree of `root`; until `play`, the capture only feeds
    /// `meter`'s samples, as captured. Waits until the capture runs.
    pub(super) fn start(root: u32, meter: Arc<TapMeter>) -> Result<Self, TapError> {
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (ready, started) = mpsc::channel();
        let (commands, received) = mpsc::channel();
        let (thread_stop, thread_alive) = (stop.clone(), alive.clone());
        let thread = thread::Builder::new()
            .name("toolcrab-audio-boost".into())
            .spawn(move || {
                run(root, &meter, &received, &thread_stop, ready);
                thread_alive.store(false, Ordering::Relaxed);
            })
            .map_err(|_| failed("start the boost thread", HRESULT(0)))?;
        let mut link = Self {
            stop,
            alive,
            commands,
            thread: Some(thread),
        };
        match started.recv_timeout(START_WAIT) {
            Ok(Ok(())) => Ok(link),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                // Not joined: the thread is still in its own `START_WAIT` and ends after it.
                drop(link.thread.take());
                Err(failed("start the boost in time", HRESULT(0)))
            }
        }
    }

    /// Plays the capture on endpoint `output` (an `IMMDevice` id) with the gain of the meter
    /// over `level`; waits until the playback runs.
    pub(super) fn play(&self, output: &str, level: Arc<Level>) -> Result<(), TapError> {
        let (done, answer) = mpsc::channel();
        self.commands
            .send(Command::Play(HSTRING::from(output), level, done))
            .map_err(|_| failed("reach the boost thread", HRESULT(0)))?;
        answer
            .recv_timeout(START_WAIT)
            .unwrap_or_else(|_| Err(failed("start the playback in time", HRESULT(0))))
    }

    /// Stops the playback and waits for it; the capture goes on. False when the thread did
    /// not confirm (the caller then drops the link).
    pub(super) fn quiet(&self) -> bool {
        let (done, answer) = mpsc::channel();
        self.commands.send(Command::Quiet(done)).is_ok() && answer.recv_timeout(START_WAIT).is_ok()
    }

    /// False once the thread ended by itself (the app or the device went).
    pub(super) fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn failed(step: &'static str, error: HRESULT) -> TapError {
    TapError::Failed {
        step,
        status: error.0,
    }
}

/// A Win32 event handle, closed when dropped.
struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: a handle this value owns, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The thread's MMCSS registration, reverted when dropped.
struct ProAudio(HANDLE);

impl Drop for ProAudio {
    fn drop(&mut self) {
        // SAFETY: the handle `AvSetMmThreadCharacteristicsW` gave this thread, reverted once.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// A started stream, stopped when dropped.
struct Running(IAudioClient);

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: a live client; stopping a stopped one is harmless.
        let _ = unsafe { self.0.Stop() };
    }
}

/// A link's capture of the app's sound.
struct Capture {
    _running: Running,
    event: Event,
    client: IAudioCaptureClient,
}

/// A link's playback, with the session volume its captured sound was taken at.
struct Render {
    _running: Running,
    client: IAudioClient,
    render: IAudioRenderClient,
    frames: u32,
    level: Arc<Level>,
}

/// How long the link thread waits for a capture packet before it looks at its commands, in ms.
const COMMAND_WAIT_MS: u32 = 10;

fn run(
    root: u32,
    meter: &TapMeter,
    commands: &mpsc::Receiver<Command>,
    stop: &AtomicBool,
    ready: mpsc::Sender<Result<(), TapError>>,
) {
    let _com = match Com::init() {
        Ok(com) => com,
        Err(_) => {
            let _ = ready.send(Err(failed("prepare the boost thread", HRESULT(0))));
            return;
        }
    };
    let mut index = 0u32;
    // SAFETY: a NUL-terminated task name; `index` receives the task index.
    let _pro_audio = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &raw mut index) }
        .ok()
        .map(ProAudio);
    let capture = match open_capture(root) {
        Ok(capture) => capture,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    meter.set_sample_rate(RATE as f32);
    let _ = ready.send(Ok(()));
    let mut render: Option<Render> = None;
    let mut input = vec![0.0f32; MOST_FRAMES * CHANNELS];
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: a live event handle.
        let packet =
            unsafe { WaitForSingleObject(capture.event.0, COMMAND_WAIT_MS) } == WAIT_OBJECT_0;
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::Play(output, level, done) => {
                    let opened = open_render(&output, level).map(|opened| render = Some(opened));
                    let _ = done.send(opened);
                }
                Command::Quiet(done) => {
                    render = None;
                    let _ = done.send(());
                }
            }
        }
        if packet && pump(&capture, render.as_ref(), meter, &mut input).is_err() {
            return;
        }
    }
}

/// Opens and starts the loopback of `root`'s process tree.
fn open_capture(root: u32) -> Result<Capture, TapError> {
    let wanted = format();
    let client = activate_loopback(root)?;
    // SAFETY: a live client; the format outlives the call.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            CAPTURE_BUFFER,
            0,
            &raw const wanted,
            None,
        )
    }
    .map_err(|error| failed("set up the app's capture", error.code()))?;
    // SAFETY: plain values; the event is closed by `Event`.
    let event = Event(
        unsafe { CreateEventW(None, false, false, None) }
            .map_err(|error| failed("make the capture event", error.code()))?,
    );
    // SAFETY: a live client and event.
    unsafe { client.SetEventHandle(event.0) }
        .map_err(|error| failed("set up the app's capture", error.code()))?;
    // SAFETY: a live, initialised client.
    let capture: IAudioCaptureClient = unsafe { client.GetService() }
        .map_err(|error| failed("set up the app's capture", error.code()))?;
    // SAFETY: a live, initialised client; `Running` stops it once.
    let running = unsafe { client.Start() }
        .map(|()| Running(client.clone()))
        .map_err(|error| failed("start the app's capture", error.code()))?;
    Ok(Capture {
        _running: running,
        event,
        client: capture,
    })
}

/// Opens the playback on endpoint `output` and starts it with `PREFILL` of silence.
fn open_render(output: &HSTRING, level: Arc<Level>) -> Result<Render, TapError> {
    let wanted = format();
    // SAFETY: plain values; COM is initialised on this thread.
    let client: IAudioClient = unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|error| failed("find the output device", error.code()))?;
        let device = devices
            .GetDevice(output)
            .map_err(|_| TapError::NoOutputDevice)?;
        device
            .Activate(CLSCTX_ALL, None)
            .map_err(|error| failed("open the output device", error.code()))?
    };
    // SAFETY: a live client; the format outlives the call.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            RENDER_BUFFER,
            0,
            &raw const wanted,
            None,
        )
    }
    .map_err(|error| failed("set up the playback", error.code()))?;
    // SAFETY: a live, initialised client.
    let (render, frames) = unsafe {
        (
            client.GetService::<IAudioRenderClient>(),
            client.GetBufferSize(),
        )
    };
    let render = render.map_err(|error| failed("set up the playback", error.code()))?;
    let frames = frames.map_err(|error| failed("set up the playback", error.code()))?;
    let prefill = frames_in(PREFILL).min(frames);
    // SAFETY: a live render client; `prefill` frames fit the empty buffer.
    unsafe {
        render
            .GetBuffer(prefill)
            .and_then(|_| render.ReleaseBuffer(prefill, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32))
    }
    .map_err(|error| failed("set up the playback", error.code()))?;
    // SAFETY: a live, initialised client; `Running` stops it once.
    let running = unsafe { client.Start() }
        .map(|()| Running(client.clone()))
        .map_err(|error| failed("start the playback", error.code()))?;
    Ok(Render {
        _running: running,
        client,
        render,
        frames,
        level,
    })
}

fn frames_in(time: Duration) -> u32 {
    (time.as_micros() * u128::from(RATE) / 1_000_000) as u32
}

/// Plays (or, without `render`, only keeps the samples of) every captured packet that is
/// waiting. An error ends the link (the app or the device went).
fn pump(
    capture: &Capture,
    render: Option<&Render>,
    meter: &TapMeter,
    input: &mut [f32],
) -> ::windows::core::Result<()> {
    loop {
        // SAFETY: a live capture client.
        if unsafe { capture.client.GetNextPacketSize() }? == 0 {
            return Ok(());
        }
        let mut data = std::ptr::null_mut();
        let (mut frames, mut flags) = (0u32, 0u32);
        // SAFETY: the out pointers are live; the packet is released below.
        unsafe {
            capture
                .client
                .GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
        }?;
        let count = (frames as usize).min(MOST_FRAMES) * CHANNELS;
        let block = &mut input[..count];
        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
            block.fill(0.0);
        } else {
            // SAFETY: the packet holds `frames` frames of the float format asked for.
            block.copy_from_slice(unsafe { std::slice::from_raw_parts(data as *const f32, count) });
        }
        // SAFETY: releases the packet `GetBuffer` gave.
        unsafe { capture.client.ReleaseBuffer(frames) }?;
        match render {
            Some(render) => play(render, meter, block)?,
            // Captured after the session volume (the gain up to 100 %): no gain again.
            None => meter.keep_samples(block, CHANNELS, 1.0, Instant::now()),
        }
    }
}

/// Plays one captured block.
fn play(render: &Render, meter: &TapMeter, block: &[f32]) -> ::windows::core::Result<()> {
    let now = Instant::now();
    let session = render.level.get();
    let peak = peak_of(block);
    let factor = if hushed() {
        0.0
    } else {
        model::replay_factor(meter.gain(), session, peak)
    };
    // SAFETY: a live render client.
    let queued = unsafe { render.client.GetCurrentPadding() }?;
    let room = render.frames.saturating_sub(queued);
    let frames = ((block.len() / CHANNELS) as u32).min(room);
    let mut peak_out = 0.0;
    if queued <= frames_in(MOST_QUEUED) && frames > 0 {
        // SAFETY: `frames` fit the free part of the buffer; it is released right after.
        let target = unsafe { render.render.GetBuffer(frames) }? as *mut f32;
        // SAFETY: the buffer holds `frames` frames of the float stereo format asked for.
        let target = unsafe { std::slice::from_raw_parts_mut(target, frames as usize * CHANNELS) };
        let gains = ChannelGains::new(factor, meter.balance(), CHANNELS);
        let mix = Mixdown::new(block, CHANNELS, gains, CHANNELS, frames as usize);
        peak_out = mix.render(block, target, 0, CHANNELS);
        // SAFETY: releases the frames `GetBuffer` gave.
        unsafe { render.render.ReleaseBuffer(frames, 0) }?;
    }
    let peak_in = if session > 0.0 { peak / session } else { 0.0 };
    meter.record(peak_in, peak_out, now);
    meter.keep_samples(block, CHANNELS, factor, now);
    Ok(())
}

/// Wakes the activation's waiter; never calls back into COM.
#[::windows::core::implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> ::windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// An audio client that captures the sound of process `root` and every process it started.
fn activate_loopback(root: u32) -> Result<IAudioClient, TapError> {
    let params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: root,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    });
    // `PROPVARIANT`'s drop would free the blob, which `params` owns.
    let variant = Box::new(ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&raw const *params).cast_mut().cast(),
                    },
                },
            }),
        },
    }));
    let (done, completed) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(done).into();
    // SAFETY: the device path is a static string; `variant` and `params` live until the
    // activation completed (or for ever, when it does not complete in time).
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const **variant),
            &handler,
        )
    }
    .map_err(|error| failed("capture the app's sound", error.code()))?;
    if completed.recv_timeout(START_WAIT).is_err() {
        std::mem::forget((params, variant));
        return Err(failed("capture the app's sound in time", HRESULT(0)));
    }
    let mut result = HRESULT(0);
    let mut client: Option<IUnknown> = None;
    // SAFETY: the operation completed; both out values are live.
    unsafe { operation.GetActivateResult(&raw mut result, &raw mut client) }
        .map_err(|error| failed("capture the app's sound", error.code()))?;
    result
        .ok()
        .map_err(|error| failed("capture the app's sound", error.code()))?;
    client
        .and_then(|client| client.cast().ok())
        .ok_or_else(|| failed("capture the app's sound", HRESULT(0)))
}
