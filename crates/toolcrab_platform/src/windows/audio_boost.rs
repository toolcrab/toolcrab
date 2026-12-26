//! The boost, for a volume above 100 % and for an equalizer (`session_model::boosted`): one
//! thread per captured process tree takes the app's sound with a process loopback
//! (`ActivateAudioInterfaceAsync`, Windows build 20348 and later) and plays it again on the
//! device the app's sessions are on, divided by the session volume it was captured at, through
//! the equalizer and × gain. Without a boost the same capture runs without playback, only for
//! the spectrum's samples, and starts playing in place when the app is boosted. The thread runs
//! under MMCSS "Pro Audio" and has its own COM apartment; the rules live in `session_model`.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use ::windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX,
};
use ::windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use ::windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoCreateInstance};
use ::windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use ::windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};
use ::windows::Win32::System::Variant::VT_BLOB;
use ::windows::core::{HRESULT, HSTRING, IUnknown, Interface, Ref, w};

use super::imaging::Com;
use super::session_model as model;
use crate::audio::{ChannelGains, TapError, TapMeter, peak_of};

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

/// Now on the clock of the captured packets' timestamps (QPC, 100 ns units).
pub(super) fn clock() -> u64 {
    let (mut count, mut frequency) = (0i64, 0i64);
    // SAFETY: both out values are live.
    unsafe {
        let _ = QueryPerformanceCounter(&raw mut count);
        let _ = QueryPerformanceFrequency(&raw mut frequency);
    }
    if frequency <= 0 {
        return 0;
    }
    (i128::from(count) * 10_000_000 / i128::from(frequency)) as u64
}

/// `time` on the `clock`.
pub(super) fn ticks(time: Duration) -> u64 {
    (time.as_nanos() / 100) as u64
}

/// The volumes a boost's captured sound was taken at, shared with the worker
/// (`session_model::Replay`): from the start the copy tops the app up to the gain, and once the
/// worker lowers the sessions it plays the whole gain.
pub(super) struct Level {
    before: AtomicU32,
    quiet: AtomicU32,
    /// The app's own volume, which a relative tap's gain scales (`session_model::heard_gain`).
    own: AtomicU32,
    from: AtomicU64,
    gone: AtomicU64,
    /// When the first block not hushed was handed to the playback (`clock`); 0 before.
    first: AtomicU64,
}

impl Level {
    /// Plays blocks taken before the lowering on top of the app, which plays at up to `before`
    /// and had the volume `own` before the tap.
    pub(super) fn new(before: f32, own: f32) -> Arc<Self> {
        Arc::new(Self {
            before: AtomicU32::new(before.to_bits()),
            quiet: AtomicU32::new(0.0f32.to_bits()),
            own: AtomicU32::new(own.to_bits()),
            from: AtomicU64::new(u64::MAX),
            gone: AtomicU64::new(u64::MAX),
            first: AtomicU64::new(0),
        })
    }

    /// Blocks taken before the lowering were taken at up to `before`, from now on.
    pub(super) fn hold(&self, before: f32) {
        self.before.store(before.to_bits(), Ordering::SeqCst);
    }

    /// The app's own volume is `own` from now on.
    pub(super) fn set_own(&self, own: f32) {
        self.own.store(own.to_bits(), Ordering::SeqCst);
    }

    fn own(&self) -> f32 {
        f32::from_bits(self.own.load(Ordering::SeqCst))
    }

    /// When the copy handed its first block not hushed to the playback (`clock`).
    pub(super) fn first(&self) -> Option<u64> {
        Some(self.first.load(Ordering::SeqCst)).filter(|&first| first != 0)
    }

    /// The sessions are at `quiet` for every block captured from `from` (`clock`) on, and the
    /// app is no longer heard at its old volume from `gone` on.
    pub(super) fn lower(&self, quiet: f32, from: u64, gone: u64) {
        self.quiet.store(quiet.to_bits(), Ordering::SeqCst);
        self.from.store(from, Ordering::SeqCst);
        self.gone.store(gone, Ordering::SeqCst);
    }

    /// Plays nothing from now on.
    pub(super) fn silence(&self) {
        self.before.store(0.0f32.to_bits(), Ordering::SeqCst);
        self.quiet.store(0.0f32.to_bits(), Ordering::SeqCst);
    }

    fn get(&self) -> model::Replay {
        model::Replay {
            before: f32::from_bits(self.before.load(Ordering::SeqCst)),
            quiet: f32::from_bits(self.quiet.load(Ordering::SeqCst)),
            from: self.from.load(Ordering::SeqCst),
            gone: self.gone.load(Ordering::SeqCst),
        }
    }
}

/// Set by the session callbacks on a change Toolcrab did not make (a boosted session raised
/// from elsewhere, a new session of a boosted app): every copy plays silence until the worker
/// has caught up.
static HUSH: AtomicBool = AtomicBool::new(false);
/// Set by the worker after a `HUSH`: blocks captured before this `clock` time may carry the
/// volumes from before it applied them again, and are not played.
static HUSH_UNTIL: AtomicU64 = AtomicU64::new(0);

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
    HUSH_UNTIL.store(u64::MAX, Ordering::SeqCst);
    HUSH.store(false, Ordering::SeqCst);
    true
}

/// Lets the copies play the blocks captured from `from` (`clock`) on after `take_hush` (a
/// newer `hush` still silences them).
pub(super) fn caught_up(from: u64) {
    HUSH_UNTIL.store(from, Ordering::SeqCst);
}

/// Whether a block captured now would not be played (`hush`).
pub(super) fn hushing() -> bool {
    hushed(clock())
}

fn hushed(captured: u64) -> bool {
    HUSH.load(Ordering::SeqCst) || captured < HUSH_UNTIL.load(Ordering::SeqCst)
}

/// How many pids a `PidSet` tells apart.
const MOST_PIDS: usize = 64;

/// Pids the worker publishes for the session callbacks: atomics only, so a callback can read
/// them. Past `MOST_PIDS` every pid counts as listed.
pub(super) struct PidSet {
    /// The pids (0: a free slot).
    slots: [AtomicU32; MOST_PIDS],
    overflow: AtomicBool,
}

impl PidSet {
    pub(super) const fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(0) }; MOST_PIDS],
            overflow: AtomicBool::new(false),
        }
    }

    /// Lists exactly `pids` (one writer at a time). A pid listed before and after stays in its
    /// slot, so `contains` finds it at every moment of the update.
    pub(super) fn set(&self, pids: &[u32]) {
        self.set_stepped(pids, || {});
    }

    /// `set`, calling `step` after each store.
    fn set_stepped(&self, pids: &[u32], mut step: impl FnMut()) {
        let overflow = pids.len() > MOST_PIDS;
        if overflow {
            self.overflow.store(true, Ordering::SeqCst);
            step();
        }
        for slot in &self.slots {
            let pid = slot.load(Ordering::SeqCst);
            if pid != 0 && !pids.contains(&pid) {
                slot.store(0, Ordering::SeqCst);
                step();
            }
        }
        let mut free = self.slots.iter();
        for &pid in pids {
            if pid == 0
                || self
                    .slots
                    .iter()
                    .any(|slot| slot.load(Ordering::SeqCst) == pid)
            {
                continue;
            }
            let Some(slot) = free.find(|slot| slot.load(Ordering::SeqCst) == 0) else {
                break;
            };
            slot.store(pid, Ordering::SeqCst);
            step();
        }
        if !overflow {
            self.overflow.store(false, Ordering::SeqCst);
            step();
        }
    }

    /// Safe in a COM callback (atomic loads only).
    pub(super) fn contains(&self, pid: u32) -> bool {
        self.overflow.load(Ordering::SeqCst)
            || (pid != 0
                && self
                    .slots
                    .iter()
                    .any(|slot| slot.load(Ordering::SeqCst) == pid))
    }
}

/// The pids of the apps a boost is on or starting on.
static BOOSTED: PidSet = PidSet::new();

/// Sets the pids of the boosted apps.
pub(super) fn set_boosted(pids: &[u32]) {
    BOOSTED.set(pids);
}

/// Whether `pid` is a boosted app's; safe in a COM callback (atomic loads only).
pub(super) fn is_boosted(pid: u32) -> bool {
    BOOSTED.contains(pid)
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

/// A link's playback, with the session volume its captured sound was taken at, its equalizer and
/// where its copy left off.
struct Render {
    _running: Running,
    client: IAudioClient,
    render: IAudioRenderClient,
    frames: u32,
    level: Arc<Level>,
    filter: model::ReplayFilter,
    glide: model::ReplayGlide,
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
        if packet && pump(&capture, render.as_mut(), meter, &mut input).is_err() {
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
        filter: model::ReplayFilter::new(MOST_FRAMES * CHANNELS),
        glide: model::ReplayGlide::START,
    })
}

fn frames_in(time: Duration) -> u32 {
    (time.as_micros() * u128::from(RATE) / 1_000_000) as u32
}

/// Plays (or, without `render`, only keeps the samples of) every captured packet that is
/// waiting. An error ends the link (the app or the device went).
fn pump(
    capture: &Capture,
    mut render: Option<&mut Render>,
    meter: &TapMeter,
    input: &mut [f32],
) -> ::windows::core::Result<()> {
    loop {
        // SAFETY: a live capture client.
        if unsafe { capture.client.GetNextPacketSize() }? == 0 {
            return Ok(());
        }
        let mut data = std::ptr::null_mut();
        let (mut frames, mut flags, mut captured) = (0u32, 0u32, 0u64);
        // SAFETY: the out pointers are live; the packet is released below.
        unsafe {
            capture.client.GetBuffer(
                &raw mut data,
                &raw mut frames,
                &raw mut flags,
                None,
                Some(&raw mut captured),
            )
        }?;
        if captured == 0 || flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
            captured = clock();
        }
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
        match render.as_deref_mut() {
            Some(render) => play(render, meter, block, captured)?,
            // Captured after the session volume (the gain up to 100 %): no gain again.
            None => meter.keep_samples(block, CHANNELS, 1.0, Instant::now()),
        }
    }
}

/// Plays one block, captured at `captured` (`clock`), through the meter's equalizer: as much of
/// it as the playback has room for, gliding on from where the last block played left off
/// (`ReplayGlide`); a block not played leaves the glide there. A hushed block is cut to silence
/// at once.
fn play(
    render: &mut Render,
    meter: &TapMeter,
    block: &mut [f32],
    captured: u64,
) -> ::windows::core::Result<()> {
    let now = Instant::now();
    let replay = render.level.get();
    let peak = peak_of(block);
    // SAFETY: a live render client.
    let queued = unsafe { render.client.GetCurrentPadding() }?;
    let hushed = hushed(captured);
    let session = replay.session(captured);
    let fits = model::fits_session(session, peak, hushed);
    // On the app's own sound, as `filter` hands it over.
    let gain = if fits {
        // The block is heard after the frames already queued.
        let mixed = clock() + u64::from(queued) * 10_000_000 / u64::from(RATE);
        let gain = model::heard_gain(meter.gain(), meter.relative(), render.level.own());
        replay.factor(gain, captured, mixed, peak) * session
    } else {
        0.0
    };
    let (_, curve) = meter.equalizer();
    let sound = render
        .filter
        .filter(block, CHANNELS, RATE as f32, curve, session, fits);
    let room = render.frames.saturating_sub(queued);
    let frames = ((sound.len() / CHANNELS) as u32).min(room);
    let mut peak_out = 0.0;
    if queued <= frames_in(MOST_QUEUED) && frames > 0 {
        // SAFETY: `frames` fit the free part of the buffer; it is released right after.
        let target = unsafe { render.render.GetBuffer(frames) }? as *mut f32;
        // SAFETY: the buffer holds `frames` frames of the float stereo format asked for.
        let target = unsafe { std::slice::from_raw_parts_mut(target, frames as usize * CHANNELS) };
        let gains = ChannelGains::new(gain, meter.balance(), CHANNELS);
        let mix = render
            .glide
            .mix(sound, CHANNELS, gains, fits, frames as usize, RATE as f32);
        peak_out = mix.render(sound, target, 0, CHANNELS);
        // SAFETY: releases the frames `GetBuffer` gave.
        unsafe { render.render.ReleaseBuffer(frames, 0) }?;
        if !hushed {
            let _ = render.level.first.compare_exchange(
                0,
                clock().max(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
    }
    let peak_in = if session > 0.0 { peak / session } else { 0.0 };
    let peak_in = model::heard_gain(peak_in, meter.relative(), render.level.own());
    meter.record(peak_in, peak_out, now);
    meter.keep_samples(sound, CHANNELS, gain, now);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(set: &PidSet) -> Vec<u32> {
        let mut pids: Vec<u32> = set
            .slots
            .iter()
            .map(|slot| slot.load(Ordering::SeqCst))
            .filter(|&pid| pid != 0)
            .collect();
        pids.sort_unstable();
        pids
    }

    #[test]
    fn a_pid_set_adds_removes_and_reuses_slots() {
        let set = PidSet::new();
        set.set(&[3, 5, 9]);
        assert_eq!(listed(&set), [3, 5, 9]);
        assert!(set.contains(5) && !set.contains(4) && !set.contains(0));
        set.set(&[5, 9, 11]);
        assert_eq!(listed(&set), [5, 9, 11]);
        assert_eq!(
            set.slots[0].load(Ordering::SeqCst),
            11,
            "the freed slot is reused"
        );
        assert_eq!(
            set.slots[1].load(Ordering::SeqCst),
            5,
            "a kept pid keeps its slot"
        );
        set.set(&[]);
        assert!(listed(&set).is_empty());
        let many: Vec<u32> = (1..=MOST_PIDS as u32 + 1).collect();
        set.set(&many);
        assert!(set.contains(9999), "past the limit every pid counts");
        set.set(&[2]);
        assert_eq!(listed(&set), [2]);
        assert!(!set.contains(9999));
    }

    #[test]
    fn a_kept_pid_is_listed_at_every_step_of_an_update() {
        let set = PidSet::new();
        let before: Vec<u32> = (1..=40).collect();
        let after: Vec<u32> = (20..=70).collect();
        set.set(&before);
        let mut steps = 0;
        set.set_stepped(&after, || {
            steps += 1;
            for pid in 20..=40 {
                assert!(set.contains(pid), "pid {pid} missing after step {steps}");
            }
        });
        assert!(steps > 0);
        assert_eq!(listed(&set), after);
    }
}
