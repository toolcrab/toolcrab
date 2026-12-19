//! The runtime against fakes: a hand-moved clock, a capture the test feeds, an output the test
//! drains, engines that read a piece number from the audio, a fetch that writes sparse model
//! files, and recording sinks.

use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use rtrb::{Consumer, Producer};
use toolcrab_core::notice::{Detail, Glance};
use toolcrab_core::testing::TempDir;
use toolcrab_engine_kit::IDLE_MS;
use toolcrab_fetch::testing::install as install_file;
use toolcrab_platform::AppId;
use toolcrab_speech::capture::{Format, Signals};
use toolcrab_speech::engine::{Detected, Detection, Segment};
use toolcrab_speech::models::{MODELS, SMALL_Q5};
use toolcrab_speech::pipeline::SPAN_CLOSED;
use toolcrab_speech::playback::PlaySignals;
use toolcrab_speech::wav::WavSink;
use toolcrab_speech::{Span, engine};
use toolcrab_text_service::holder::Holder;

use super::dictation::{Action, ChunkSource, Mark};
use super::drafts::{COMMAND_SILENCE, DRAFT_STEP_MIN, DRAFT_TOO_SLOW_MS};
use super::outlet::{Call as Out, FakeOutlet};
use super::voice::Command;
use super::*;

/// 2026-11-25 14:22:33.250 UTC.
const T0: u64 = 1_795_616_553_250;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const S: usize = SAMPLE_RATE as usize;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    super::lock(mutex)
}

#[derive(Default)]
struct FakeClock {
    now: AtomicU64,
    /// `Clock::steady_ms`, moved only by a fake draft (`EngineState::preview_took_ms`).
    steady: Arc<AtomicU64>,
    /// How far `jump` moved `now` past `Clock::monotonic_ms`.
    jumped: AtomicU64,
    wakers: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

impl FakeClock {
    fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
        self.wake();
    }

    /// Moves the wall clock alone by `ms`, as a suspend or a clock step does.
    fn jump(&self, ms: u64) {
        self.jumped.fetch_add(ms, Ordering::SeqCst);
        self.advance(ms);
    }

    fn wake(&self) {
        for wake in lock(&self.wakers).iter() {
            wake();
        }
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn steady_ms(&self) -> u64 {
        self.steady.load(Ordering::SeqCst)
    }

    fn monotonic_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst) - self.jumped.load(Ordering::SeqCst)
    }

    fn on_jump(&self, wake: Box<dyn Fn() + Send + Sync>) {
        lock(&self.wakers).push(wake);
    }
}

/// A capture of 16 kHz mono whose ring the test fills.
#[derive(Clone, Default)]
pub(crate) struct FakeMic {
    ring: Arc<Mutex<Option<Producer<f32>>>>,
    no_device: Arc<AtomicBool>,
}

impl FakeMic {
    /// Pushes `samples`, waiting for the writer to make room. What fits in the ring arrives in
    /// one piece, so the writer flushes it at once: a draft is never asked part way through a
    /// push, where the rest of it would end that draft (the final chunks it makes due) on a
    /// slow machine only.
    pub(crate) fn push(&self, samples: &[f32]) {
        let mut at = 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        while at < samples.len() {
            let pushed = {
                let mut ring = lock(&self.ring);
                let ring = ring.as_mut().expect("a recording runs");
                let n = ring.slots().min(samples.len() - at);
                ring.write_chunk_uninit(n)
                    .expect("the slots are free")
                    .fill_from_iter(samples[at..at + n].iter().copied())
            };
            at += pushed;
            if pushed == 0 {
                assert!(Instant::now() < deadline, "the writer does not drain");
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

struct MicCapture(FakeMic);

impl Capture for MicCapture {
    fn format(&self) -> Format {
        Format {
            rate: SAMPLE_RATE,
            channels: 1,
        }
    }

    fn start(&mut self, ring: Producer<f32>, _: Arc<Signals>) -> engine::Result<()> {
        *lock(&self.0.ring) = Some(ring);
        Ok(())
    }

    fn stop(&mut self) {
        *lock(&self.0.ring) = None;
    }

    fn device_id(&self) -> Option<String> {
        Some(FAKE_MIC.into())
    }
}

impl Microphone for FakeMic {
    fn open(&self) -> Result<Box<dyn Capture>, CaptureError> {
        if self.no_device.load(Ordering::SeqCst) {
            return Err(CaptureError::NoDevice);
        }
        Ok(Box::new(MicCapture(self.clone())))
    }
}

/// An output at 16 kHz whose ring the test drains; clones share it.
#[derive(Clone, Default)]
pub(crate) struct FakeSpeaker {
    ring: Arc<Mutex<Option<Consumer<f32>>>>,
    signals: Arc<Mutex<Option<Arc<PlaySignals>>>>,
    no_device: Arc<AtomicBool>,
    opened: Arc<AtomicUsize>,
    /// Every sample taken, in order.
    heard: Arc<Mutex<Vec<f32>>>,
}

impl FakeSpeaker {
    /// Takes up to `n` samples, waiting for the player; fewer only at the end.
    fn drain(&self, n: usize) -> usize {
        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut taken, mut idle) = (0, 0);
        while taken < n && idle < 50 {
            assert!(Instant::now() < deadline, "the player does not feed");
            let got = {
                let mut ring = lock(&self.ring);
                let Some(ring) = ring.as_mut() else { break };
                let mut heard = lock(&self.heard);
                let mut got = 0;
                while taken + got < n {
                    let Ok(v) = ring.pop() else { break };
                    heard.push(v);
                    got += 1;
                }
                got
            };
            if let Some(signals) = lock(&self.signals).as_ref() {
                signals.played.fetch_add(got as u64, Ordering::Relaxed);
            }
            taken += got;
            idle = if got == 0 { idle + 1 } else { 0 };
            if got == 0 {
                thread::sleep(Duration::from_millis(2));
            }
        }
        taken
    }

    fn fail(&self, why: &str) {
        lock(&self.signals).as_ref().unwrap().fail(why.into());
    }

    fn running(&self) -> bool {
        lock(&self.ring).is_some()
    }
}

struct SpeakerOutput(FakeSpeaker);

impl Output for SpeakerOutput {
    fn format(&self) -> Format {
        Format {
            rate: SAMPLE_RATE,
            channels: 2,
        }
    }

    fn start(&mut self, ring: Consumer<f32>, signals: Arc<PlaySignals>) -> engine::Result<()> {
        *lock(&self.0.ring) = Some(ring);
        *lock(&self.0.signals) = Some(signals);
        Ok(())
    }

    fn stop(&mut self) {
        *lock(&self.0.ring) = None;
    }
}

impl Speaker for FakeSpeaker {
    fn open(&self) -> Result<Box<dyn Output>, OutputError> {
        if self.no_device.load(Ordering::SeqCst) {
            return Err(OutputError::NoDevice);
        }
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(SpeakerOutput(self.clone())))
    }
}

/// The level of speech piece `id`, exact in 16-bit audio.
fn level(id: u32) -> f32 {
    id as f32 / 32.0
}

fn piece_of(audio: &[f32]) -> u32 {
    (audio.iter().fold(0f32, |m, v| m.max(v.abs())) * 32.0).round() as u32
}

/// Silence and speech: `(ms, Some(piece))` is speech.
fn audio(parts: &[(usize, Option<u32>)]) -> Vec<f32> {
    parts
        .iter()
        .flat_map(|&(ms, id)| std::iter::repeat_n(id.map_or(0.0, level), ms * S / 1000))
        .collect()
}

/// One 3 s piece in silence: one chunk.
pub(crate) fn one(id: u32) -> Vec<f32> {
    audio(&[(500, None), (3_000, Some(id)), (2_500, None)])
}

/// What the fake engines do and saw; shared by every load.
#[derive(Default)]
struct EngineState {
    loads: AtomicUsize,
    drops: AtomicUsize,
    loaded_from: Mutex<Vec<PathBuf>>,
    /// The detection of every chunk over all offered languages; `None`: cannot tell.
    detect: Mutex<Option<(&'static str, f32)>>,
    /// `Recognizer::detect` calls.
    detects: AtomicUsize,
    /// Pieces decoded, in order, with their language.
    decoded: Mutex<Vec<(u32, String)>>,
    /// Decoding this piece waits until it is cleared or the job aborts.
    hold: Mutex<Option<u32>>,
    /// Decodes that reached `hold`.
    held: AtomicUsize,
    /// Decoding this piece fails.
    fail: Mutex<Option<u32>>,
    /// Windows the VAD looked at, by length in samples.
    windows: Mutex<Vec<usize>>,
    /// Drafts made (`Recognizer::preview`): the piece and how much audio, in samples.
    previewed: Mutex<Vec<(u32, usize)>>,
    /// A draft waits this long, or until it is aborted.
    preview_ms: Mutex<u64>,
    /// A finished draft moves the clock's steady time this far, as if it took that long.
    preview_took_ms: Mutex<u64>,
    /// The clock's steady time (`FakeClock::steady`).
    steady: Arc<AtomicU64>,
    /// Drafts begun, and those aborted while they waited.
    preview_starts: AtomicUsize,
    preview_aborts: AtomicUsize,
    /// The text decodes and drafts give a piece instead of ` w{id}.` / ` d{id}`.
    words: Mutex<Vec<(u32, &'static str)>>,
    /// The text a piece's decodes after its first give, before `words` (a closed draft span
    /// is decoded as a final chunk is, so the first decode is the draft's).
    redecoded: Mutex<Vec<(u32, &'static str)>>,
}

impl EngineState {
    fn words(&self, id: u32) -> Option<String> {
        let words = lock(&self.words);
        words.iter().find(|w| w.0 == id).map(|w| w.1.to_string())
    }
}

#[derive(Clone)]
struct FakeEngines(Arc<EngineState>);

impl Engines for FakeEngines {
    fn load(
        &self,
        model: &Path,
        _vad: &Path,
    ) -> Result<(Box<dyn Recognizer>, Box<dyn Vad>), String> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        lock(&self.0.loaded_from).push(model.to_path_buf());
        Ok((
            Box::new(FakeRec(self.0.clone())),
            Box::new(FakeVad(self.0.clone())),
        ))
    }
}

/// Speech is every run of non-zero samples.
struct FakeVad(Arc<EngineState>);

impl Vad for FakeVad {
    fn speech(&mut self, audio: &[f32]) -> engine::Result<Vec<Span>> {
        lock(&self.0.windows).push(audio.len());
        let mut out: Vec<Span> = Vec::new();
        for (i, &x) in audio.iter().enumerate() {
            let i = i as u32;
            match out.last_mut() {
                Some(s) if x != 0.0 && s.end == i => s.end = i + 1,
                _ if x != 0.0 => out.push(Span {
                    start: i,
                    end: i + 1,
                }),
                _ => {}
            }
        }
        Ok(out)
    }
}

struct FakeRec(Arc<EngineState>);

impl Drop for FakeRec {
    fn drop(&mut self) {
        self.0.drops.fetch_add(1, Ordering::SeqCst);
    }
}

impl Recognizer for FakeRec {
    fn detect(&mut self, _: &[f32], among: &[LangCode]) -> engine::Result<Detected> {
        self.0.detects.fetch_add(1, Ordering::SeqCst);
        let any = (*lock(&self.0.detect)).map(|(lang, p)| Detection {
            lang: LangCode(lang.into()),
            p,
        });
        Ok(Detected {
            among: any.clone().filter(|d| among.contains(&d.lang)),
            any,
        })
    }

    fn decode(
        &mut self,
        audio: &[f32],
        lang: LangCode,
        abort: &AtomicBool,
    ) -> engine::Result<Vec<Segment>> {
        let id = piece_of(audio);
        if *lock(&self.0.hold) == Some(id) {
            self.0.held.fetch_add(1, Ordering::SeqCst);
            while *lock(&self.0.hold) == Some(id) && !abort.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
        }
        if *lock(&self.0.fail) == Some(id) {
            return Err(format!("piece {id} cannot be decoded").into());
        }
        let mut decoded = lock(&self.0.decoded);
        let again = decoded.iter().any(|d| d.0 == id);
        decoded.push((id, lang.0));
        drop(decoded);
        let redecoded = lock(&self.0.redecoded)
            .iter()
            .find(|w| w.0 == id)
            .map(|w| w.1);
        let text = redecoded
            .filter(|_| again)
            .map(str::to_owned)
            .or_else(|| self.0.words(id))
            .unwrap_or_else(|| format!(" w{id}."));
        Ok(vec![Segment::sure(text, whole(audio))])
    }

    fn preview(
        &mut self,
        audio: &[f32],
        _: Option<LangCode>,
        _: &[LangCode],
        _: LangCode,
        abort: &AtomicBool,
    ) -> engine::Result<Vec<Segment>> {
        let id = piece_of(audio);
        self.0.preview_starts.fetch_add(1, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_millis(*lock(&self.0.preview_ms));
        while Instant::now() < until {
            if abort.load(Ordering::Relaxed) {
                self.0.preview_aborts.fetch_add(1, Ordering::SeqCst);
                return Ok(Vec::new());
            }
            thread::sleep(Duration::from_millis(1));
        }
        self.0
            .steady
            .fetch_add(*lock(&self.0.preview_took_ms), Ordering::SeqCst);
        lock(&self.0.previewed).push((id, audio.len()));
        let text = self.0.words(id).unwrap_or_else(|| format!(" d{id}"));
        Ok(vec![Segment::sure(text, whole(audio))])
    }
}

fn whole(audio: &[f32]) -> Span {
    Span {
        start: 0,
        end: audio.len() as u32,
    }
}

#[derive(Default)]
struct FetchState {
    fetched: Mutex<Vec<&'static str>>,
    /// Fetches wait while set, until cancelled.
    hold: AtomicBool,
    fail: Mutex<Option<DownloadError>>,
}

struct FakeFetch(Arc<FetchState>);

/// Writes `model`'s file with its catalog size, sparse: it takes no disk space on any OS.
pub(crate) fn install(dir: &Path, model: &Model) {
    install_file(dir, model.file, model.bytes);
}

impl Fetch for FakeFetch {
    fn fetch(
        &self,
        file: &toolcrab_speech::download::File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError> {
        let id = models::MODELS
            .iter()
            .chain([&VAD])
            .map(|m| (m.file, m.id))
            .chain(
                crate::service::text_model::TEXT_MODELS
                    .iter()
                    .map(|t| (t.file.file, t.file.id)),
            )
            .find(|(name, _)| *name == file.name)
            .map_or("unknown", |(_, id)| id);
        lock(&self.0.fetched).push(id);
        progress(0, file.bytes);
        while self.0.hold.load(Ordering::SeqCst) {
            if cancel.load(Ordering::Relaxed) {
                return Err(DownloadError::Cancelled);
            }
            thread::sleep(Duration::from_millis(1));
        }
        if let Some(error) = lock(&self.0.fail).take() {
            return Err(error);
        }
        install_file(dir, file.name, file.bytes);
        progress(file.bytes, file.bytes);
        Ok(dir.join(file.name))
    }
}

#[derive(Clone, Default)]
struct FakeGlances(Arc<Mutex<Vec<Glance>>>);

impl Glances for FakeGlances {
    fn notice(&self, notice: Notice) {
        lock(&self.0).push(Glance::Notice(notice));
    }

    fn set_activity(&self, activity: Activity) {
        lock(&self.0).push(Glance::SetActivity(activity));
    }

    fn clear_activity(&self, id: &'static str) {
        lock(&self.0).push(Glance::ClearActivity(id));
    }
}

impl FakeGlances {
    /// The text keys of the notices, in order.
    fn notices(&self) -> Vec<&'static str> {
        lock(&self.0)
            .iter()
            .filter_map(|glance| match glance {
                Glance::Notice(Notice {
                    text: Label::Key { key, .. },
                    ..
                }) => Some(*key),
                _ => None,
            })
            .collect()
    }

    /// The tones of the notices, in order.
    fn tones(&self) -> Vec<Option<Tone>> {
        lock(&self.0)
            .iter()
            .filter_map(|glance| match glance {
                Glance::Notice(notice) => Some(notice.tone),
                _ => None,
            })
            .collect()
    }
}

#[derive(Clone, Default)]
struct FakeAwake(Arc<Mutex<Vec<bool>>>);

/// The device id of every `MicCapture`.
pub(crate) const FAKE_MIC: &str = "fake-mic";

/// A headset's call mode the test turns on and off; it keeps each input it was asked about.
#[derive(Clone, Default)]
pub(crate) struct FakeCallMode {
    pub(crate) on: Arc<AtomicBool>,
    pub(crate) asked: Arc<Mutex<Vec<Option<String>>>>,
    /// The service's `CallMode::on_change` wake.
    pub(crate) wake: Arc<Mutex<Option<Wake>>>,
}

impl CallMode for FakeCallMode {
    fn on(&self, input: Option<&str>) -> bool {
        lock(&self.asked).push(input.map(Into::into));
        self.on.load(Ordering::SeqCst)
    }

    fn on_change(&mut self, wake: Wake) {
        *lock(&self.wake) = Some(wake);
    }
}

/// How many sounds played.
#[derive(Clone, Default)]
pub(crate) struct FakeSounder(Arc<AtomicUsize>);

impl Sounder for FakeSounder {
    fn play(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl FakeSounder {
    pub(crate) fn played(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl KeepAwake for FakeAwake {
    fn hold(&self, on: bool) {
        lock(&self.0).push(on);
    }
}

pub(crate) struct Rig {
    dir: TempDir,
    clock: Arc<FakeClock>,
    pub(crate) mic: FakeMic,
    speaker: FakeSpeaker,
    engines: Arc<EngineState>,
    fetch: Arc<FetchState>,
    outlet: FakeOutlet,
    glances: FakeGlances,
    awake: FakeAwake,
    ducking: Ducking,
    arbiter: Arbiter,
    call_mode: FakeCallMode,
    pub(crate) sounds: FakeSounder,
    randoms: Arc<Mutex<VecDeque<u16>>>,
    pub(crate) rewrite: Arc<rewrite::fake::Script>,
    pub(crate) text: Arc<Holder<toolcrab_llm::fake::FakeEngine>>,
    /// The text model service over `text`, the same one at every start, as the app's.
    text_service: TextService,
}

pub(crate) fn rig(name: &str) -> Rig {
    let clock = Arc::new(FakeClock::default());
    clock.now.store(T0, Ordering::SeqCst);
    let text_clock: Arc<dyn Clock> = clock.clone();
    let engines = Arc::new(EngineState {
        steady: clock.steady.clone(),
        ..EngineState::default()
    });
    *lock(&engines.detect) = Some(("en", 0.9));
    let dir = TempDir::new(&format!("dictation-rt-{name}"));
    let fetch: Arc<FetchState> = Arc::default();
    let text = Holder::start(
        toolcrab_llm::fake::FakeEngine::new(Arc::new(toolcrab_llm::fake::RealClock)),
        Arc::new(HoldClock(text_clock)),
    )
    .unwrap();
    let text_service = TextService::new(toolcrab_text_service::testing::parts(
        dir.path().join("models"),
        Arc::new(FakeFetch(fetch.clone())),
        text.clone(),
    ));
    Rig {
        dir,
        clock,
        mic: FakeMic::default(),
        speaker: FakeSpeaker::default(),
        engines,
        fetch,
        outlet: FakeOutlet::default(),
        glances: FakeGlances::default(),
        awake: FakeAwake::default(),
        ducking: Ducking::default(),
        arbiter: Arbiter::default(),
        call_mode: FakeCallMode::default(),
        sounds: FakeSounder::default(),
        randoms: Arc::default(),
        rewrite: Arc::default(),
        text,
        text_service,
    }
}

pub(crate) fn settings() -> DictationSettings {
    DictationSettings {
        languages: vec!["en".into(), "uk".into()],
        model: SMALL_Q5.into(),
        live_draft: false,
        ..DictationSettings::default()
    }
}

impl Rig {
    fn root(&self) -> PathBuf {
        self.dir.path().join("dictation")
    }

    fn models(&self) -> PathBuf {
        self.dir.path().join("models")
    }

    pub(crate) fn store(&self) -> Store {
        Store::new(self.root())
    }

    pub(crate) fn install(&self) {
        install(&self.models(), settings().model());
        install(&self.models(), &VAD);
    }

    fn start_with(&self, settings: DictationSettings) -> DictationHandle {
        let handle = DictationHandle::start(self.deps(), settings).unwrap();
        wait_for("the load", || handle.snapshot().loaded);
        handle
    }

    /// The fakes as the service's parts, the text service started as the Text module starts it
    /// before dictation.
    pub(crate) fn deps(&self) -> Deps {
        let randoms = self.randoms.clone();
        let mut counter = 0u16;
        Deps {
            root: self.root(),
            models: self.models(),
            microphone: Box::new(self.mic.clone()),
            speaker: Box::new(self.speaker.clone()),
            engines: Box::new(FakeEngines(self.engines.clone())),
            fetch: Arc::new(FakeFetch(self.fetch.clone())),
            outlet: Box::new(self.outlet.clone()),
            clock: self.clock.clone(),
            random: Box::new(move || {
                lock(&randoms).pop_front().unwrap_or_else(|| {
                    counter += 1;
                    0x1000 + counter
                })
            }),
            glances: Box::new(self.glances.clone()),
            keep_awake: Box::new(self.awake.clone()),
            ducking: self.ducking.clone(),
            call_mode: Box::new(self.call_mode.clone()),
            sounder: Box::new(self.sounds.clone()),
            rewriter: Arc::new(rewrite::fake::FakeRewriter {
                script: self.rewrite.clone(),
                clock: self.clock.clone(),
            }),
            text: {
                self.text_service.start().unwrap();
                self.text_service.clone()
            },
            memory: Some(16 << 30),
            arbiter: self.arbiter.clone(),
        }
    }

    fn start(&self) -> DictationHandle {
        self.start_with(settings())
    }

    /// Chooses the text model and how long it stays, as the Text module does from its settings.
    pub(crate) fn choose_text(&self, kind: ModelKind, keep: Keep) {
        self.text_service.configure(kind, keep);
    }

    /// Records `samples` and stops; the id.
    fn dictate(&self, handle: &DictationHandle, samples: &[f32]) -> String {
        let id = handle.start_recording().unwrap();
        self.mic.push(samples);
        let path = self.store().audio_path(&id).unwrap();
        wait_for("the writer", || {
            wav::sample_count(&path).is_ok_and(|n| n as usize == samples.len())
        });
        assert_eq!(handle.stop(), Ok(id.clone()));
        id
    }

    fn decoded(&self) -> Vec<u32> {
        lock(&self.engines.decoded).iter().map(|d| d.0).collect()
    }
}

/// How long `wait_for` polls. Every state change the controller saves is a full disk flush, and
/// parallel tests queue behind each other's: a save took up to 3.5 s at 64 test threads.
const WAIT: Duration = Duration::from_secs(30);

pub(crate) fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

fn find(handle: &DictationHandle, id: &str) -> Dictation {
    handle
        .snapshot()
        .dictations
        .into_iter()
        .find(|d| d.id == id)
        .unwrap_or_else(|| panic!("no dictation {id}"))
}

fn wait_state(handle: &DictationHandle, id: &str, state: State) -> Dictation {
    wait_for(&format!("{id} {state:?}"), || {
        handle
            .snapshot()
            .dictations
            .iter()
            .any(|d| d.id == id && d.state == state)
    });
    find(handle, id)
}

fn texts(d: &Dictation) -> Vec<&str> {
    d.chunks.iter().map(|c| c.text.as_str()).collect()
}

#[test]
fn calls_that_do_not_apply_are_refused_and_change_nothing() {
    let rig = rig("refusals");
    let handle = rig.start();
    let empty = handle.snapshot();
    assert_eq!(handle.stop(), Err(Error::NotRecording));
    assert_eq!(handle.discard(), Err(Error::NotRecording));
    let unknown = "20261125T142233-0bad";
    assert_eq!(handle.delete(unknown), Err(Error::Unknown(unknown.into())));
    assert_eq!(
        handle.retry(unknown, false),
        Err(Error::Unknown(unknown.into()))
    );
    assert_eq!(handle.copy(unknown), Err(Error::Unknown(unknown.into())));
    assert_eq!(handle.delete("../x"), Err(Error::Unknown("../x".into())));
    assert_eq!(handle.snapshot(), empty);

    let id = handle.start_recording().unwrap();
    let recording = handle.snapshot();
    assert_eq!(recording.recording.as_deref(), Some(id.as_str()));
    assert_eq!(
        handle.start_recording(),
        Err(Error::Refused(Refusal::AlreadyRecording))
    );
    assert_eq!(
        handle.retry(&id, false),
        Err(Error::Refused(Refusal::Wrong {
            action: Action::Retry,
            state: State::Recording
        }))
    );
    assert_eq!(handle.copy(&id), Err(Error::NoText));
    assert_eq!(handle.snapshot(), recording);
    assert_eq!(handle.toggle(), Ok(Toggled::Stopped(id.clone())));
    let pending = find(&handle, &id);
    assert_eq!(
        (pending.state, pending.waiting),
        (State::Pending, Some(Waiting::NoModel)),
        "recording never waits for the model"
    );
    assert_eq!(
        handle.retry(&id, false),
        Err(Error::Refused(Refusal::Wrong {
            action: Action::Retry,
            state: State::Pending
        }))
    );
    handle.shutdown();
    assert_eq!(handle.start_recording(), Err(Error::Stopped));
    assert_eq!(handle.stop(), Err(Error::Stopped));
}

#[test]
fn the_revision_changes_with_the_dictations_only_and_never_repeats_after_a_restart() {
    let rig = rig("revision");
    let handle = rig.start();
    let loaded = handle.snapshot().revision;
    assert_ne!(loaded, 0, "published at least once");
    handle.model_cancel().unwrap();
    assert_eq!(handle.snapshot().revision, loaded, "nothing listed changed");
    let id = handle.start_recording().unwrap();
    let recording = handle.snapshot().revision;
    assert!(recording > loaded);
    handle.stop().unwrap();
    let stopped = handle.snapshot().revision;
    assert!(stopped > recording);
    handle.delete(&id).unwrap();
    let deleted = handle.snapshot().revision;
    assert!(deleted > stopped);
    assert!(handle.snapshot().dictations.is_empty());
    handle.shutdown();
    let again = rig.start();
    assert!(
        again.snapshot().revision > deleted,
        "the same empty list of a new service still counts as new"
    );
    again.shutdown();
}

#[test]
fn recording_holds_the_activity_keep_awake_and_the_live_numbers() {
    let rig = rig("span");
    let handle = rig.start();
    assert_eq!(
        (handle.bands(), handle.elapsed()),
        ([f32::NEG_INFINITY; BANDS], None)
    );
    let Ok(Toggled::Started(id)) = handle.toggle() else {
        panic!("toggle starts")
    };
    assert_eq!(handle.elapsed(), Some(Duration::ZERO));
    rig.clock.advance(1_500);
    assert_eq!(handle.elapsed(), Some(Duration::from_millis(1_500)));
    let tone: Vec<f32> = (0..200 * S / 1000)
        .map(|i| 0.5 * (std::f32::consts::TAU * 1_000.0 * i as f32 / S as f32).sin())
        .collect();
    rig.mic.push(&tone);
    wait_for("the bands", || handle.bands().iter().any(|b| *b > -60.0));
    assert_eq!(*lock(&rig.awake.0), [true]);
    let glances = lock(&rig.glances.0).clone();
    assert_eq!(
        glances,
        [Glance::SetActivity(Activity {
            id: ACTIVITY,
            glyph: Glyph::Dictation,
            text: None,
            priority: Priority::High,
            left: None,
            attention: None,
        })]
    );
    handle.stop().unwrap();
    assert_eq!(
        (handle.bands(), handle.elapsed()),
        ([f32::NEG_INFINITY; BANDS], None)
    );
    assert_eq!(*lock(&rig.awake.0), [true, false]);
    assert_eq!(
        lock(&rig.glances.0).last(),
        Some(&Glance::ClearActivity(ACTIVITY))
    );
    let d = find(&handle, &id);
    assert_eq!((d.started_at, d.duration_ms), (T0, 200));
    handle.discard().unwrap_err();
    handle.shutdown();
}

#[test]
fn a_start_without_a_microphone_leaves_nothing_behind() {
    let rig = rig("no-device");
    let handle = rig.start();
    rig.mic.no_device.store(true, Ordering::SeqCst);
    assert_eq!(
        handle.start_recording(),
        Err(Error::Mic(MicProblem::NoDevice))
    );
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.mic, Some(MicProblem::NoDevice));
    assert!(snapshot.dictations.is_empty() && snapshot.recording.is_none());
    assert!(rig.store().scan().unwrap().is_empty());
    assert!(lock(&rig.awake.0).is_empty() && lock(&rig.glances.0).is_empty());
    rig.mic.no_device.store(false, Ordering::SeqCst);
    handle.start_recording().unwrap();
    assert_eq!(handle.snapshot().mic, None, "a start clears the problem");
    handle.shutdown();
}

#[test]
fn a_taken_id_is_retried_with_a_new_random_part_until_the_tries_run_out() {
    let rig = rig("ids");
    let handle = rig.start();
    lock(&rig.randoms).extend([1, 1, 1, 2]);
    let first = handle.start_recording().unwrap();
    assert_eq!(first, "20261125T142233-0001");
    handle.discard().unwrap();
    assert_eq!(
        handle.start_recording().unwrap(),
        first,
        "discarded: free again"
    );
    handle.stop().unwrap();
    let second = handle.start_recording().unwrap();
    assert_eq!(second, "20261125T142233-0002", "0001 is taken");
    handle.stop().unwrap();
    // A folder alone, such as one whose file was moved aside, takes its id as well.
    fs::create_dir_all(rig.store().session_dir("20261125T142233-0003").unwrap()).unwrap();
    lock(&rig.randoms).extend(std::iter::repeat_n(1, ID_TRIES - 2).chain([3, 4]));
    assert_eq!(handle.start_recording().unwrap(), "20261125T142233-0004");
    handle.stop().unwrap();
    lock(&rig.randoms).extend(std::iter::repeat_n(1, ID_TRIES));
    let before = handle.snapshot();
    assert_eq!(
        handle.start_recording(),
        Err(Error::Refused(Refusal::IdTaken))
    );
    assert_eq!(handle.snapshot(), before, "after {ID_TRIES} tries");
    handle.shutdown();
}

#[test]
fn the_end_of_a_download_queues_the_waiting_dictations_oldest_first() {
    let rig = rig("download");
    let handle = rig.start();
    assert_eq!(handle.snapshot().model, ModelState::Missing);
    assert_eq!(handle.snapshot().model_id, SMALL_Q5);
    let old = rig.dictate(&handle, &one(4));
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.model_download().unwrap();
    wait_for("the progress", || {
        handle.snapshot().model
            == ModelState::Downloading {
                done: 0,
                total: VAD.bytes + settings().model().bytes,
            }
    });
    assert_eq!(find(&handle, &old).waiting, Some(Waiting::Downloading));
    rig.clock.advance(1_000);
    let new = rig.dictate(&handle, &one(8));
    assert_eq!(find(&handle, &new).waiting, Some(Waiting::Downloading));
    handle.model_download().unwrap();
    rig.fetch.hold.store(false, Ordering::SeqCst);
    wait_state(&handle, &new, State::Done);
    assert_eq!(handle.snapshot().model, ModelState::Ready);
    assert_eq!(
        *lock(&rig.fetch.fetched),
        [VAD.id, SMALL_Q5],
        "one download"
    );
    assert_eq!(rig.decoded(), [4, 8], "the oldest first");
    assert_eq!(texts(&find(&handle, &old)), ["w4."]);
    let new = find(&handle, &new);
    assert_eq!((new.text.as_str(), new.waiting), ("w8.", None));
    assert_eq!(new.model.as_deref(), Some(SMALL_Q5));
    assert_eq!(new.consumed as usize, one(8).len(), "all of it");
    assert_eq!(rig.engines.loads.load(Ordering::SeqCst), 1);
    handle.shutdown();
}

#[test]
fn a_download_error_keeps_its_cause_and_its_text_and_a_cancel_is_no_failure() {
    let of = |error: DownloadError| DownloadFailure::of(&error).map(|f| (f.cause, f.detail));
    let disk = |kind: ErrorKind| DownloadError::Disk(std::io::Error::new(kind, "no"));
    assert_eq!(of(DownloadError::Cancelled), None);
    assert_eq!(
        of(DownloadError::Network("connection refused".into())),
        Some((
            FailureCause::Network,
            "network error: connection refused".into()
        ))
    );
    for status in [301, 404, 416, 500, 503] {
        assert_eq!(
            of(DownloadError::Http(status)),
            Some((
                FailureCause::Server(status),
                format!("server answered {status}")
            ))
        );
    }
    assert_eq!(
        of(disk(ErrorKind::StorageFull)),
        Some((FailureCause::DiskFull, "disk error: no".into()))
    );
    assert_eq!(
        of(disk(ErrorKind::QuotaExceeded)).map(|f| f.0),
        Some(FailureCause::DiskFull)
    );
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::NotFound,
        ErrorKind::Other,
    ] {
        assert_eq!(
            of(disk(kind)).map(|f| f.0),
            Some(FailureCause::Disk),
            "{kind}"
        );
    }
    assert_eq!(
        of(DownloadError::Corrupt),
        Some((
            FailureCause::Corrupt,
            "the downloaded file is damaged".into()
        ))
    );
    let failure = DownloadFailure::of(&DownloadError::Http(404)).unwrap();
    assert_eq!(
        failure.to_string(),
        "server answered 404",
        "shows as its detail"
    );
}

#[test]
fn a_failed_or_cancelled_download_leaves_the_dictations_waiting_for_the_model() {
    let rig = rig("download-fail");
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(4));
    *lock(&rig.fetch.fail) = Some(DownloadError::Http(404));
    handle.model_download().unwrap();
    wait_for("the failure", || {
        handle.snapshot().model
            == ModelState::Failed(DownloadFailure {
                cause: FailureCause::Server(404),
                detail: "server answered 404".into(),
            })
    });
    assert_eq!(find(&handle, &id).waiting, Some(Waiting::NoModel));
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.model_download().unwrap();
    wait_for("the download", || {
        matches!(handle.snapshot().model, ModelState::Downloading { .. })
    });
    handle.model_cancel().unwrap();
    assert_eq!(handle.snapshot().model, ModelState::Missing);
    assert_eq!(find(&handle, &id).waiting, Some(Waiting::NoModel));
    handle.model_cancel().unwrap();
    assert_eq!(rig.decoded(), Vec::<u32>::new());
    handle.shutdown();
}

#[test]
fn a_model_that_arrives_by_other_means_is_taken_at_the_next_settings() {
    let rig = rig("arrives");
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(5));
    rig.install();
    handle.apply_settings(settings()).unwrap();
    assert_eq!(wait_state(&handle, &id, State::Done).text, "w5.");
    assert_eq!(handle.model_download(), Ok(()), "nothing to fetch");
    assert!(lock(&rig.fetch.fetched).is_empty());
    let other = DictationSettings {
        model: TURBO.into(),
        ..settings()
    };
    handle.apply_settings(other).unwrap();
    assert_eq!(
        (handle.snapshot().model_id, handle.snapshot().model),
        (TURBO, ModelState::Missing)
    );
    handle.apply_settings(settings()).unwrap();
    assert_eq!(
        (handle.snapshot().model_id, handle.snapshot().model),
        (SMALL_Q5, ModelState::Ready),
        "back to the installed one"
    );
    handle.shutdown();
}

#[test]
fn a_model_chosen_during_a_download_shows_its_own_state_not_the_download() {
    let rig = rig("switch-downloading");
    rig.install();
    let handle = rig.start();
    let turbo = DictationSettings {
        model: TURBO.into(),
        ..settings()
    };
    handle.apply_settings(turbo.clone()).unwrap();
    rig.fetch.hold.store(true, Ordering::SeqCst);
    handle.model_download().unwrap();
    wait_for("the download", || {
        matches!(handle.snapshot().model, ModelState::Downloading { .. })
    });
    handle.apply_settings(settings()).unwrap();
    assert_eq!(
        (handle.snapshot().model_id, handle.snapshot().model),
        (SMALL_Q5, ModelState::Ready),
        "installed"
    );
    handle.apply_settings(turbo).unwrap();
    assert_eq!(
        (handle.snapshot().model_id, handle.snapshot().model),
        (TURBO, ModelState::Missing),
        "its download was cancelled by the switch"
    );
    handle.shutdown();
}

const TURBO: &str = "turbo";

#[test]
fn a_paste_that_did_not_happen_says_why_beside_copied() {
    let rig = rig("not-pasted");
    rig.install();
    let editor = AppId::bundle("com.apple.TextEdit");
    *lock(&rig.outlet.frontmost) = Some(editor.clone());
    let handle = rig.start();
    let last_detail = || {
        let glances = lock(&rig.glances.0).clone();
        match glances.last() {
            Some(Glance::Notice(notice)) => (notice.text.clone(), notice.detail.clone()),
            other => panic!("a notice last, not {other:?}"),
        }
    };
    let why = |key: &'static str| Some(Detail::Text(Label::key(key)));

    let no_access = rig.dictate(&handle, &one(1));
    wait_state(&handle, &no_access, State::Done);
    wait_for("the notice", || rig.glances.notices().len() == 1);
    assert_eq!(last_detail(), (Label::key(COPIED), why(NOT_PASTED_ACCESS)));

    *lock(&rig.outlet.can_paste) = true;
    let switched = handle.start_recording().unwrap();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.Safari"));
    let samples = one(2);
    rig.mic.push(&samples);
    let path = rig.store().audio_path(&switched).unwrap();
    wait_for("the writer", || {
        wav::sample_count(&path).is_ok_and(|n| n as usize == samples.len())
    });
    assert_eq!(handle.stop(), Ok(switched.clone()));
    wait_state(&handle, &switched, State::Done);
    wait_for("the notice", || rig.glances.notices().len() == 2);
    assert_eq!(last_detail(), (Label::key(COPIED), why(NOT_PASTED_APP)));

    handle
        .apply_settings(DictationSettings {
            auto_paste: false,
            ..settings()
        })
        .unwrap();
    let copy_only = rig.dictate(&handle, &one(3));
    wait_state(&handle, &copy_only, State::Done);
    wait_for("the notice", || rig.glances.notices().len() == 3);
    assert_eq!(
        last_detail(),
        (Label::key(COPIED), None),
        "no paste wanted: a plain copy"
    );
    assert!(
        rig.outlet.calls().iter().all(|call| *call != Out::Paste),
        "never pasted"
    );
    handle.shutdown();
}

#[test]
fn delivery_copies_pastes_after_the_delay_or_only_says_where_the_text_is() {
    let rig = rig("deliver");
    rig.install();
    let front = AppId::bundle("com.apple.TextEdit");
    *lock(&rig.outlet.frontmost) = Some(front.clone());
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start();
    let pasted = rig.dictate(&handle, &one(1));
    let d = wait_state(&handle, &pasted, State::Done);
    assert_eq!(d.app, Some(front));
    assert_eq!(rig.outlet.calls(), [Out::CopyKeeping("w1.".into())]);
    rig.clock.advance(PASTE_DELAY_MS - 1);
    handle.apply_settings(settings()).unwrap();
    assert_eq!(rig.outlet.calls().len(), 1, "not before the delay");
    rig.clock.advance(1);
    wait_for("the paste", || rig.outlet.calls().len() == 2);
    assert_eq!(rig.outlet.calls()[1], Out::Paste);
    assert!(rig.glances.notices().is_empty(), "a paste says nothing");

    // The user went to Toolcrab after the start: there was an app to paste into.
    let copied = handle.start_recording().unwrap();
    *lock(&rig.outlet.toolcrab_active) = true;
    let speech = one(2);
    rig.record(&copied, &speech, speech.len());
    handle.stop().unwrap();
    wait_state(&handle, &copied, State::Done);
    wait_for("the notice", || rig.glances.notices() == [COPIED]);
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings()).unwrap();
    assert_eq!(rig.outlet.calls()[2..], [Out::Copy("w2.".into())]);
    *lock(&rig.outlet.toolcrab_active) = false;

    handle
        .apply_settings(DictationSettings {
            copy: false,
            ..settings()
        })
        .unwrap();
    let kept = rig.dictate(&handle, &one(3));
    wait_state(&handle, &kept, State::Done);
    wait_for("the notice", || rig.glances.notices() == [COPIED, SAVED]);
    assert_eq!(rig.outlet.calls().len(), 3, "copy off");

    handle.apply_settings(settings()).unwrap();
    *lock(&rig.outlet.failing) = true;
    let failing = rig.dictate(&handle, &one(6));
    assert_eq!(wait_state(&handle, &failing, State::Done).text, "w6.");
    wait_for("the notice", || rig.glances.notices().len() == 3);
    let glances = lock(&rig.glances.0).clone();
    let Some(Glance::Notice(notice)) = glances.last() else {
        panic!("a notice last")
    };
    assert_eq!(notice.text, Label::key(COPY_FAILED));
    assert_eq!(
        notice.detail,
        Some(Detail::Text("the fake outlet fails".into()))
    );
    assert_eq!(troubles(&handle), [(failing.clone(), Why::Copy)]);
    assert_eq!(
        handle.paste(&failing),
        Err(Error::Failed("the fake outlet fails".into()))
    );
    *lock(&rig.outlet.failing) = false;
    handle.copy(&kept).unwrap();
    assert_eq!(troubles(&handle).len(), 1, "another one copied");
    handle.paste(&failing).unwrap();
    assert_eq!(troubles(&handle), [], "on the clipboard now");
    rig.clock.advance(PASTE_DELAY_MS);
    wait_for("the paste", || rig.outlet.calls().len() == 6);
    assert_eq!(
        rig.outlet.calls()[3..],
        [
            Out::Copy("w3.".into()),
            Out::CopyKeeping("w6.".into()),
            Out::Paste
        ]
    );
    handle.shutdown();
}

#[test]
fn silence_says_so_and_a_dictation_without_speech_says_it_is_empty() {
    let rig = rig("empty");
    rig.install();
    let handle = rig.start();
    let id = rig.dictate(&handle, &audio(&[(2_000, None)]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!((d.text.as_str(), d.chunks.len()), ("", 0));
    wait_for("the notice", || rig.glances.notices() == [EMPTY]);
    assert!(rig.outlet.calls().is_empty());
    handle.start_recording().unwrap();
    handle.inject(RecEvent::Silent).unwrap();
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.mic, Some(MicProblem::Silent));
    assert!(snapshot.recording.is_some(), "the recording goes on");
    handle.shutdown();
}

#[test]
fn a_full_disk_or_a_failing_device_stops_the_recording_and_keeps_what_it_has() {
    let rig = rig("disk-full");
    let handle = rig.start();
    for (event, problem) in [
        (RecEvent::DiskFull, MicProblem::DiskFull),
        (
            RecEvent::Failed("unplugged".into()),
            MicProblem::Failed("unplugged".into()),
        ),
    ] {
        let id = handle.start_recording().unwrap();
        rig.mic.push(&one(2));
        let path = rig.store().audio_path(&id).unwrap();
        wait_for("the writer", || {
            wav::sample_count(&path).is_ok_and(|n| n as usize == one(2).len())
        });
        handle
            .inject(RecEvent::Gap {
                at: 16_000,
                ms: 300,
            })
            .unwrap();
        handle.inject(event).unwrap();
        let snapshot = handle.snapshot();
        assert_eq!(snapshot.recording, None);
        assert_eq!(snapshot.mic, Some(problem));
        let d = find(&handle, &id);
        assert_eq!(
            (d.state, d.waiting, d.duration_ms),
            (State::Pending, Some(Waiting::NoModel), 6_000)
        );
        assert_eq!(
            d.gaps,
            [Gap {
                at: 16_000,
                ms: 300
            }]
        );
        assert_eq!(rig.store().load(&id).unwrap(), Some(d), "saved");
        assert_eq!(lock(&rig.awake.0).last(), Some(&false));
        assert_eq!(
            lock(&rig.glances.0).last(),
            Some(&Glance::ClearActivity(ACTIVITY))
        );
        assert_eq!(handle.inject(RecEvent::Silent), Err(Error::NotRecording));
    }
    handle.shutdown();
}

#[test]
fn discard_and_delete_remove_the_folder() {
    let rig = rig("discard");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    let dir = rig.store().session_dir(&id).unwrap();
    assert!(dir.join("audio.wav").exists());
    handle.discard().unwrap();
    assert!(!dir.exists());
    assert!(handle.snapshot().dictations.is_empty());
    assert_eq!(*lock(&rig.awake.0), [true, false]);
    let id = handle.start_recording().unwrap();
    handle.delete(&id).unwrap();
    assert!(
        handle.snapshot().recording.is_none(),
        "deleting it discards it"
    );
    let id = rig.dictate(&handle, &one(1));
    handle.delete(&id).unwrap();
    assert!(!rig.store().session_dir(&id).unwrap().exists());
    assert_eq!(handle.delete(&id), Err(Error::Unknown(id)));
    handle.shutdown();
}

#[test]
fn deleting_a_dictation_being_decoded_aborts_it_and_the_next_one_goes_on() {
    let rig = rig("delete-busy");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.hold) = Some(7);
    let busy = rig.dictate(&handle, &one(7));
    wait_for("the decode", || {
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    rig.clock.advance(1_000);
    let next = rig.dictate(&handle, &one(9));
    assert_eq!(find(&handle, &busy).state, State::Transcribing);
    assert_eq!(find(&handle, &next).state, State::Pending);
    handle.delete(&busy).unwrap();
    assert!(!rig.store().session_dir(&busy).unwrap().exists());
    assert_eq!(wait_state(&handle, &next, State::Done).text, "w9.");
    let ids: Vec<String> = handle
        .snapshot()
        .dictations
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(ids, std::slice::from_ref(&next));
    assert!(
        !rig.store().session_dir(&busy).unwrap().exists(),
        "not recreated"
    );
    assert_eq!(
        rig.outlet.calls(),
        [Out::Copy("w9.".into())],
        "only the next"
    );
    handle.shutdown();
}

#[test]
fn a_shutdown_while_decoding_is_recovered_at_the_next_start_with_its_chunks() {
    let rig = rig("shutdown");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.hold) = Some(9);
    let two = audio(&[
        (500, None),
        (3_000, Some(5)),
        (2_500, None),
        (3_000, Some(9)),
        (2_500, None),
    ]);
    let id = rig.dictate(&handle, &two);
    wait_for("the second chunk", || {
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    wait_for("the first chunk", || find(&handle, &id).chunks.len() == 1);
    handle.shutdown();
    assert!(!handle.snapshot().loaded);
    let saved = rig.store().load(&id).unwrap().unwrap();
    assert_eq!(
        (saved.state, texts(&saved)),
        (State::Transcribing, vec!["w5."])
    );
    let first_end = saved.consumed;
    assert!(first_end > 0);

    *lock(&rig.engines.hold) = None;
    let handle = rig.start();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w5.", "w9."]);
    assert!(d.recovered);
    assert!(d.chunks[1].start >= first_end, "decoding went on after it");
    assert_eq!(
        rig.decoded(),
        [5, 9, 9],
        "the first chunk is not decoded again"
    );
    assert!(
        rig.outlet.calls().is_empty(),
        "a recovered one is never delivered"
    );
    assert!(rig.glances.notices().is_empty());
    handle.shutdown();
}

#[test]
fn a_shutdown_while_recording_keeps_it_for_the_next_start() {
    let rig = rig("shutdown-rec");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.mic.push(&one(3));
    let path = rig.store().audio_path(&id).unwrap();
    wait_for("the writer", || {
        wav::sample_count(&path).is_ok_and(|n| n as usize == one(3).len())
    });
    handle.shutdown();
    assert_eq!(*lock(&rig.awake.0), [true, false]);
    assert_eq!(
        rig.store().load(&id).unwrap().unwrap().state,
        State::Recording
    );
    rig.install();
    let handle = rig.start();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        (d.text.as_str(), d.recovered, d.duration_ms),
        ("w3.", true, 6_000)
    );
    handle.shutdown();
}

fn write_wav(path: &Path, samples: &[f32]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut sink = WavSink::create(path).unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
}

pub(crate) fn saved(store: &Store, id: &str, state: State, wav: Option<&[f32]>) -> Dictation {
    let started_at = store::parse_id(id).unwrap();
    let mut d = dictation::start(&[], id.into(), started_at, None).unwrap();
    if state != State::Recording {
        d.stop(6_000, Some(Waiting::NoModel)).unwrap();
    }
    if matches!(state, State::Transcribing | State::Done) {
        d.take(SMALL_Q5).unwrap();
    }
    if state == State::Done {
        d.append(dictation::tests::chunk(0, 10, "Kept.")).unwrap();
        d.done(0).unwrap();
    }
    store.save(&d).unwrap();
    if let Some(samples) = wav {
        write_wav(&store.audio_path(id).unwrap(), samples);
    }
    d
}

#[test]
fn each_saved_case_is_recovered_at_the_start_end_to_end() {
    let rig = rig("recovery");
    rig.install();
    let store = rig.store();
    let recording = "20261120T000000-0001";
    saved(&store, recording, State::Recording, Some(&one(1)));
    let transcribing = "20261120T000000-0002";
    let mut d = saved(&store, transcribing, State::Transcribing, None);
    let two = audio(&[
        (500, None),
        (3_000, Some(5)),
        (2_500, None),
        (3_000, Some(9)),
        (2_500, None),
    ]);
    write_wav(&store.audio_path(transcribing).unwrap(), &two);
    d.append(dictation::tests::chunk(8_000, 56_000, "Before."))
        .unwrap();
    store.save(&d).unwrap();
    let wav_only = "20261120T000000-0003";
    write_wav(&store.audio_path(wav_only).unwrap(), &one(3));
    let empty_wav = "20261120T000000-0004";
    write_wav(&store.audio_path(empty_wav).unwrap(), &[]);
    let pending_lost = "20261120T000000-0005";
    saved(&store, pending_lost, State::Pending, None);
    let done_lost = "20261120T000000-0006";
    saved(&store, done_lost, State::Done, None);
    let broken = "20261120T000000-0007";
    let broken_dir = store.session_dir(broken).unwrap();
    fs::create_dir_all(&broken_dir).unwrap();
    fs::write(broken_dir.join("dictation.json"), b"{").unwrap();
    let pending = "20261120T000000-0008";
    saved(&store, pending, State::Pending, Some(&one(8)));

    let handle = rig.start();
    let d = wait_state(&handle, recording, State::Done);
    assert_eq!(
        (d.text.as_str(), d.recovered, d.duration_ms),
        ("w1.", true, 6_000)
    );
    let d = wait_state(&handle, transcribing, State::Done);
    assert_eq!(
        texts(&d),
        ["Before.", "w9."],
        "the kept chunk is not decoded again"
    );
    assert!(d.recovered);
    let d = wait_state(&handle, wav_only, State::Done);
    assert_eq!((d.text.as_str(), d.recovered), ("w3.", true));
    let d = wait_state(&handle, pending, State::Done);
    assert_eq!((d.text.as_str(), d.recovered), ("w8.", false));
    assert!(!store.session_dir(empty_wav).unwrap().exists(), "removed");
    let d = find(&handle, pending_lost);
    assert_eq!((d.state, d.audio), (State::Failed, Audio::Expired));
    assert_eq!(
        handle.retry(pending_lost, false),
        Err(Error::Refused(Refusal::NoAudio))
    );
    let d = find(&handle, done_lost);
    assert_eq!(
        (d.state, d.audio, d.text.as_str()),
        (State::Done, Audio::Expired, "Kept.")
    );
    assert!(
        broken_dir.join("dictation.json.broken").exists(),
        "left alone"
    );
    let ids: Vec<String> = handle
        .snapshot()
        .dictations
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(
        ids,
        [
            pending,
            done_lost,
            pending_lost,
            wav_only,
            transcribing,
            recording
        ],
        "newest first"
    );
    assert_eq!(rig.decoded(), [1, 9, 3, 8], "oldest first");
    assert_eq!(
        rig.outlet.calls(),
        [Out::Copy("w8.".into())],
        "only the one not recovered"
    );
    handle.shutdown();
}

#[test]
fn a_failed_dictation_is_retried_from_where_it_stopped() {
    let rig = rig("retry");
    rig.install();
    let store = rig.store();
    let id = "20261120T000000-0001";
    let mut d = saved(&store, id, State::Transcribing, Some(&one(4)));
    d.fail("boom".into()).unwrap();
    store.save(&d).unwrap();
    let handle = rig.start();
    assert_eq!(find(&handle, id).state, State::Failed);
    assert_eq!(troubles(&handle), [], "an earlier run's failure");
    handle.retry(id, false).unwrap();
    let d = wait_state(&handle, id, State::Done);
    assert_eq!((d.text.as_str(), d.error.clone()), ("w4.", None));
    handle.shutdown();
}

#[test]
fn retention_removes_old_audio_at_the_start_and_every_six_hours() {
    let rig = rig("retention");
    let store = rig.store();
    // Ids hold whole seconds, so the clock stands on one.
    let now = T0 - T0 % 1000;
    rig.clock.now.store(now, Ordering::SeqCst);
    let limit = now - 7 * DAY_MS;
    let six_hours = RETENTION_EVERY_MS;
    let seven = store::new_id(limit, 1);
    let next_round = store::new_id(limit + six_hours, 2);
    let later = store::new_id(limit + six_hours + 1_000, 3);
    let waiting = store::new_id(now - 30 * DAY_MS, 4);
    for id in [&seven, &next_round, &later] {
        saved(&store, id, State::Done, Some(&one(1)));
    }
    saved(&store, &waiting, State::Pending, Some(&one(1)));
    let handle = rig.start();
    let audio_of = |id: &str| store.audio_path(id).unwrap().exists();
    let kept = |handle: &DictationHandle, id: &str| find(handle, id).audio == Audio::Kept;
    assert!(
        !kept(&handle, &seven) && !audio_of(&seven),
        "exactly 7 days"
    );
    assert_eq!(store.load(&seven).unwrap().unwrap().audio, Audio::Expired);
    assert!(kept(&handle, &next_round) && audio_of(&next_round));
    rig.clock.advance(six_hours - 1);
    handle.apply_settings(settings()).unwrap();
    assert!(kept(&handle, &next_round), "the next round is not due");
    rig.clock.advance(1);
    wait_for("the next round", || !kept(&handle, &next_round));
    assert!(!audio_of(&next_round));
    assert!(
        kept(&handle, &later) && audio_of(&later),
        "a second too young"
    );
    assert!(
        kept(&handle, &waiting) && audio_of(&waiting),
        "still to decode"
    );
    handle.shutdown();
}

#[test]
fn audio_days_apply_at_once_when_changed() {
    let rig = rig("retention-days");
    let store = rig.store();
    let day_old = store::new_id(T0 - DAY_MS - 1_000, 1);
    saved(&store, &day_old, State::Done, Some(&one(1)));
    let handle = rig.start();
    assert_eq!(find(&handle, &day_old).audio, Audio::Kept);
    handle
        .apply_settings(DictationSettings {
            audio_days: "1".into(),
            ..settings()
        })
        .unwrap();
    assert_eq!(find(&handle, &day_old).audio, Audio::Expired);
    handle.shutdown();
}

#[test]
fn a_period_the_user_did_not_choose_deletes_nothing_and_a_chosen_one_does() {
    let fallback = toolcrab_core::Settings::default();
    let mut wrong_types = toolcrab_core::Settings::default();
    wrong_types.set_key(crate::ID, "audio_days", 7);
    wrong_types.set_key(crate::ID, "prompt_days", true);
    let wrong_types = wrong_types.section_by_key::<DictationSettings>(crate::ID).0;
    let words = |audio: &str, prompt: &str| DictationSettings {
        audio_days: audio.into(),
        prompt_days: prompt.into(),
        ..settings()
    };
    let cases = [
        (
            settings().keep_unless_chosen(false, &fallback),
            "a config that failed to load",
        ),
        (words("14", "Forever"), "unknown words"),
        (
            words(&wrong_types.audio_days, &wrong_types.prompt_days),
            "values that are not strings",
        ),
    ];
    for (n, (unchosen, why)) in cases.into_iter().enumerate() {
        let rig = rig(&format!("retention-unchosen-{n}"));
        let store = rig.store();
        let now = T0 - T0 % 1000;
        rig.clock.now.store(now, Ordering::SeqCst);
        let old = store::new_id(now - 30 * DAY_MS, 1);
        saved(&store, &old, State::Done, Some(&one(1)));
        let old_prompt = store::new_id(now - 30 * DAY_MS, 2);
        let d = saved(&store, &old_prompt, State::Done, Some(&one(1)));
        as_prompt(&store, d);
        let handle = rig.start_with(unchosen);
        let kept = |id: &str| find(&handle, id).audio == Audio::Kept;
        assert!(kept(&old), "{why}: the audio");
        assert!(listed(&handle, &old_prompt), "{why}: the prompt");
        handle.apply_settings(words("1", "1")).unwrap();
        assert!(!kept(&old), "{why}, then a chosen period: the audio");
        assert!(
            !listed(&handle, &old_prompt),
            "{why}, then a chosen period: the prompt"
        );
        handle.shutdown();
    }
}

impl Rig {
    /// Pushes `samples` into the recording `id` and waits until the file holds `total`.
    fn record(&self, id: &str, samples: &[f32], total: usize) {
        self.mic.push(samples);
        let path = self.store().audio_path(id).unwrap();
        wait_for("the writer", || {
            wav::sample_count(&path).is_ok_and(|n| n as usize == total)
        });
    }

    fn loads(&self) -> usize {
        self.engines.loads.load(Ordering::SeqCst)
    }

    fn windows(&self) -> Vec<usize> {
        lock(&self.engines.windows).clone()
    }
}

/// Five 3 s pieces, ids 1..=5, each with 500 ms of silence on both sides: 20 s.
fn five() -> Vec<f32> {
    let mut pieces = Vec::new();
    for piece in 1..=5 {
        pieces.extend(audio(&[(500, None), (3_000, Some(piece)), (500, None)]));
    }
    pieces
}

#[test]
fn the_worker_decodes_final_chunks_during_the_recording_from_three_seconds_on() {
    let rig = rig("live");
    rig.install();
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let pieces = five();
    let early = LIVE_FROM.unwrap() as usize - 1;
    rig.record(&id, &pieces[..early], early);
    for _ in 0..3 {
        rig.clock.advance(LIVE_CHECK_MS);
    }
    handle.inject(RecEvent::Silent).unwrap();
    assert_eq!(
        rig.windows(),
        [] as [usize; 0],
        "3 s less a sample is too short"
    );
    let total = pieces.len() + 5 * S / 2;
    let mut rest = pieces[early..].to_vec();
    rest.extend(audio(&[(2_500, None)]));
    rig.record(&id, &rest, total);
    wait_for("the live chunks", || find(&handle, &id).chunks.len() >= 4);
    for _ in 0..3 {
        rig.clock.advance(LIVE_CHECK_MS);
    }
    handle.inject(RecEvent::Silent).unwrap();
    let live = find(&handle, &id);
    assert_eq!(live.state, State::Recording);
    assert_eq!(
        texts(&live),
        ["w1.", "w2.", "w3.", "w4."],
        "5 may still grow"
    );
    assert!(
        handle
            .snapshot()
            .dictations
            .iter()
            .all(|d| d.state == State::Recording)
    );
    assert_eq!(rig.outlet.calls(), [], "nothing leaves before the stop");
    let total = total + one(6).len();
    rig.record(&id, &one(6), total);
    wait_for("the fifth chunk", || find(&handle, &id).chunks.len() == 5);
    assert_eq!(rig.decoded(), [1, 2, 3, 4, 5]);
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w1.", "w2.", "w3.", "w4.", "w5.", "w6."]);
    assert_eq!(
        rig.decoded(),
        [1, 2, 3, 4, 5, 6],
        "each piece once, the stop only 6"
    );
    assert_eq!(d.consumed as usize, total);
    assert_eq!(rig.outlet.calls(), [Out::Copy(d.text.clone())]);
    let windows = rig.windows();
    assert!(
        windows.windows(2).all(|w| w[0] <= w[1]),
        "every window from sample 0"
    );
    assert_eq!(windows.last(), Some(&total));
    assert_eq!(rig.loads(), 1, "the preload only");
    handle.shutdown();
}

#[test]
fn a_recording_shorter_than_the_live_start_is_one_job_at_the_stop() {
    let rig = rig("live-short");
    rig.install();
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    let short = audio(&[(300, None), (2_000, Some(4)), (699, None)]);
    rig.record(&id, &short, short.len());
    for _ in 0..5 {
        rig.clock.advance(LIVE_CHECK_MS);
    }
    handle.inject(RecEvent::Silent).unwrap();
    assert_eq!(rig.windows(), [] as [usize; 0]);
    handle.stop().unwrap();
    assert_eq!(wait_state(&handle, &id, State::Done).text, "w4.");
    assert_eq!(rig.windows(), [short.len()], "one window, the stop's");
    assert_eq!(rig.decoded(), [4]);
    handle.shutdown();
}

#[test]
fn the_model_is_preloaded_at_the_start_only_when_it_is_there_and_not_loaded() {
    let rig = rig("preload");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    handle.inject(RecEvent::Silent).unwrap();
    thread::sleep(Duration::from_millis(20));
    assert_eq!(rig.loads(), 0, "no model: as before");
    handle.discard().unwrap();
    assert!(!rig.store().session_dir(&id).unwrap().exists());
    rig.install();
    handle.apply_settings(settings()).unwrap();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    handle.discard().unwrap();
    let id2 = rig.dictate(&handle, &one(2));
    assert_ne!(id, id2);
    wait_state(&handle, &id2, State::Done);
    assert_eq!(rig.loads(), 1, "loaded already: nothing happens");
    rig.clock.advance(IDLE_MS);
    wait_for("the drop", || rig.engines.drops.load(Ordering::SeqCst) == 1);
    let id3 = handle.start_recording().unwrap();
    wait_for("the preload after the idle drop", || rig.loads() == 2);
    handle.discard().unwrap();
    assert!(!rig.store().session_dir(&id3).unwrap().exists());
    handle.shutdown();
}

#[test]
fn a_discard_during_a_live_job_aborts_it_and_leaves_nothing() {
    let rig = rig("live-discard");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.hold) = Some(1);
    let id = handle.start_recording().unwrap();
    let mut samples = five()[..8 * S].to_vec();
    samples.extend(audio(&[(1_500, None)]));
    rig.record(&id, &samples, samples.len());
    wait_for("the live decode", || {
        rig.clock.advance(LIVE_CHECK_MS);
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    handle.discard().unwrap();
    assert!(!rig.store().session_dir(&id).unwrap().exists());
    assert!(handle.snapshot().dictations.is_empty());
    *lock(&rig.engines.hold) = None;
    let next = rig.dictate(&handle, &one(3));
    assert_eq!(wait_state(&handle, &next, State::Done).text, "w3.");
    assert_eq!(handle.snapshot().dictations.len(), 1);
    assert!(
        !rig.store().session_dir(&id).unwrap().exists(),
        "not recreated"
    );
    assert_eq!(rig.outlet.calls(), [Out::Copy("w3.".into())]);
    handle.shutdown();
}

#[test]
fn a_stop_during_a_live_job_waits_for_it_and_sends_only_the_tail() {
    let rig = rig("live-stop");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.hold) = Some(1);
    let id = handle.start_recording().unwrap();
    let mut samples = five()[..8 * S].to_vec();
    samples.extend(audio(&[(1_500, None)]));
    rig.record(&id, &samples, samples.len());
    wait_for("the live decode", || {
        rig.clock.advance(LIVE_CHECK_MS);
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    handle.stop().unwrap();
    assert_eq!(find(&handle, &id).state, State::Transcribing);
    *lock(&rig.engines.hold) = None;
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w1.", "w2."]);
    assert_eq!(rig.decoded(), [1, 2], "no chunk twice");
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1. w2.".into())]);
    handle.shutdown();
}

#[test]
fn engines_are_dropped_after_five_idle_minutes_and_follow_the_model_setting() {
    let rig = rig("idle");
    rig.install();
    install(
        &rig.models(),
        MODELS.iter().find(|m| m.id == TURBO).unwrap(),
    );
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    let idle = IDLE_MS;
    rig.clock.advance(idle - 1);
    thread::sleep(Duration::from_millis(20));
    assert_eq!(rig.engines.drops.load(Ordering::SeqCst), 0, "1 ms early");
    rig.clock.advance(1);
    wait_for("the drop", || rig.engines.drops.load(Ordering::SeqCst) == 1);
    let id = rig.dictate(&handle, &one(2));
    wait_state(&handle, &id, State::Done);
    handle
        .apply_settings(DictationSettings {
            model: TURBO.into(),
            ..settings()
        })
        .unwrap();
    let id = rig.dictate(&handle, &one(3));
    wait_state(&handle, &id, State::Done);
    let files: Vec<String> = lock(&rig.engines.loaded_from)
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        files,
        [
            "ggml-small-q5_1.bin",
            "ggml-small-q5_1.bin",
            "ggml-large-v3-turbo.bin"
        ]
    );
    assert_eq!(find(&handle, &id).model.as_deref(), Some(TURBO));
    handle.shutdown();
    assert_eq!(rig.engines.drops.load(Ordering::SeqCst), 3);
}

#[test]
fn weak_detection_falls_back_to_the_remembered_then_the_setting_or_the_first_language() {
    let rig = rig("languages");
    rig.install();
    *lock(&rig.engines.detect) = None;
    let langs = |rig: &Rig| -> Vec<String> {
        lock(&rig.engines.decoded)
            .iter()
            .map(|d| d.1.clone())
            .collect()
    };
    let handle = rig.start_with(DictationSettings {
        fallback_language: "de".into(),
        ..settings()
    });
    let id = rig.dictate(&handle, &one(1));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        (d.chunks[0].lang.as_str(), d.chunks[0].source),
        ("en", ChunkSource::Fallback),
        "de is not among the languages: the first one"
    );
    handle
        .apply_settings(DictationSettings {
            fallback_language: "uk".into(),
            ..settings()
        })
        .unwrap();
    let id = rig.dictate(&handle, &one(2));
    wait_state(&handle, &id, State::Done);
    assert_eq!(langs(&rig), ["en", "uk"]);
    *lock(&rig.engines.detect) = Some(("en", 0.9));
    let id = rig.dictate(&handle, &one(3));
    wait_state(&handle, &id, State::Done);
    assert_eq!(
        rig.store().load_state().unwrap().last_language.as_deref(),
        Some("en")
    );
    *lock(&rig.engines.detect) = Some(("en", 0.2));
    let id = rig.dictate(&handle, &one(4));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        (d.chunks[0].lang.as_str(), d.chunks[0].source, d.chunks[0].p),
        ("en", ChunkSource::Remembered, Some(0.2))
    );
    handle.shutdown();
}

#[test]
fn with_fallback_auto_a_weak_detection_keeps_its_language_and_a_set_one_wins() {
    let rig = rig("auto-fallback");
    rig.install();
    *lock(&rig.engines.detect) = Some(("uk", 0.2));
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        (d.chunks[0].lang.as_str(), d.chunks[0].source),
        ("uk", ChunkSource::Weak),
        "auto: the chunk's own weak detection, not the first language"
    );
    handle
        .apply_settings(DictationSettings {
            fallback_language: "en".into(),
            ..settings()
        })
        .unwrap();
    let id = rig.dictate(&handle, &one(2));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        (d.chunks[0].lang.as_str(), d.chunks[0].source),
        ("en", ChunkSource::Fallback)
    );
    handle.shutdown();
}

/// Two 3 s pieces in silence: two chunks.
fn two(a: u32, b: u32) -> Vec<f32> {
    audio(&[
        (500, None),
        (3_000, Some(a)),
        (2_500, None),
        (3_000, Some(b)),
        (2_500, None),
    ])
}

#[test]
fn a_sure_language_outside_the_chosen_is_suggested_until_chosen() {
    let rig = rig("hint");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.detect) = Some(("uk", 0.95));
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.snapshot().language_hint, None, "uk is chosen");
    *lock(&rig.engines.detect) = Some(("de", 0.69));
    let id = rig.dictate(&handle, &one(2));
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.snapshot().language_hint, None, "not sure enough");
    let before = rig.engines.detects.load(Ordering::SeqCst);
    *lock(&rig.engines.detect) = Some(("de", 0.9));
    let id = rig.dictate(&handle, &one(3));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        rig.engines.detects.load(Ordering::SeqCst) - before,
        1,
        "the detection of the chosen languages, no other"
    );
    assert_eq!(handle.snapshot().language_hint, Some(LangCode("de".into())));
    assert_eq!(
        (
            d.chunks[0].lang.as_str(),
            d.chunks[0].source,
            d.text.as_str()
        ),
        ("uk", ChunkSource::Remembered, "w3."),
        "decoded as without the hint: in the remembered chosen language"
    );
    handle
        .apply_settings(DictationSettings {
            languages: vec!["de".into(), "en".into()],
            ..settings()
        })
        .unwrap();
    assert_eq!(handle.snapshot().language_hint, None, "de is chosen now");
    handle.shutdown();
}

#[test]
fn a_hint_is_gone_when_the_next_recording_starts() {
    let rig = rig("hint-next");
    rig.install();
    *lock(&rig.engines.detect) = Some(("de", 0.9));
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.snapshot().language_hint, Some(LangCode("de".into())));
    *lock(&rig.engines.detect) = Some(("en", 0.9));
    handle.start_recording().unwrap();
    assert_eq!(handle.snapshot().language_hint, None, "a new recording");
    handle.shutdown();
}

#[test]
fn a_hint_is_dismissed_once_or_turned_off_for_good() {
    let rig = rig("hint-dismiss");
    rig.install();
    *lock(&rig.engines.detect) = Some(("de", 0.9));
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.snapshot().language_hint, Some(LangCode("de".into())));
    assert_eq!(handle.dismiss_language_hint(), Ok(()));
    assert_eq!(handle.snapshot().language_hint, None);
    assert_eq!(handle.dismiss_language_hint(), Ok(()), "nothing to dismiss");
    let id = rig.dictate(&handle, &one(2));
    wait_state(&handle, &id, State::Done);
    assert_eq!(
        handle.snapshot().language_hint,
        Some(LangCode("de".into())),
        "a later dictation suggests again"
    );
    let off = DictationSettings {
        language_hint: false,
        ..settings()
    };
    handle.apply_settings(off).unwrap();
    assert_eq!(handle.snapshot().language_hint, None, "off clears it");
    let id = rig.dictate(&handle, &one(3));
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.snapshot().language_hint, None, "off: never again");
    handle.shutdown();
}

#[test]
fn one_language_detects_once_a_dictation_only_while_hints_are_on() {
    let rig = rig("hint-one");
    rig.install();
    *lock(&rig.engines.detect) = Some(("de", 0.9));
    let detects = || rig.engines.detects.load(Ordering::SeqCst);
    let only_en = |language_hint| DictationSettings {
        languages: vec!["en".into()],
        language_hint,
        ..settings()
    };
    let handle = rig.start_with(only_en(false));
    let id = rig.dictate(&handle, &two(1, 2));
    let off = wait_state(&handle, &id, State::Done);
    assert_eq!(detects(), 0, "off: never detected");
    assert_eq!(handle.snapshot().language_hint, None);
    handle.apply_settings(only_en(true)).unwrap();
    let id = rig.dictate(&handle, &two(1, 2));
    let on = wait_state(&handle, &id, State::Done);
    assert_eq!(detects(), 1, "the first chunk only");
    assert_eq!(handle.snapshot().language_hint, Some(LangCode("de".into())));
    let decoded = lock(&rig.engines.decoded).clone();
    let langs = |d: &Dictation| -> Vec<(String, ChunkSource, Option<f32>)> {
        d.chunks
            .iter()
            .map(|c| (c.lang.clone(), c.source, c.p))
            .collect()
    };
    assert_eq!(
        langs(&on),
        langs(&off),
        "the same languages, no detection kept"
    );
    assert_eq!(
        (on.text.as_str(), off.text.as_str()),
        ("w1. w2.", "w1. w2.")
    );
    assert_eq!(
        decoded,
        [1, 2, 1, 2].map(|id| (id, "en".to_string())),
        "all in en, each piece once"
    );
    handle.shutdown();
}

/// Two Done dictations saved before the service starts; their ids, oldest first.
fn tagged_rig(name: &str) -> (Rig, DictationHandle, [&'static str; 2]) {
    let rig = rig(name);
    let ids = ["20261120T000000-0001", "20261121T000000-0002"];
    for id in ids {
        saved(&rig.store(), id, State::Done, Some(&one(1)));
    }
    let handle = rig.start();
    (rig, handle, ids)
}

/// The user tags with their counts; the built-in one has tests of its own.
fn uses(handle: &DictationHandle) -> Vec<(String, usize)> {
    handle
        .tags()
        .into_iter()
        .filter(|u| !u.tag.is_system())
        .map(|u| (u.tag.name, u.count))
        .collect()
}

fn labels(handle: &DictationHandle, id: &str) -> Vec<String> {
    find(handle, id).labels
}

#[test]
fn adding_a_tag_makes_it_once_and_then_reuses_it_ignoring_case() {
    let (rig, handle, [a, b]) = tagged_rig("tag-add");
    let changes = Arc::new(AtomicUsize::new(0));
    let seen = changes.clone();
    handle.on_change(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    });
    let work = handle.tag_add(a, "  Работа ").unwrap();
    assert_eq!(work.name, "Работа");
    assert_eq!(work.created_at, T0);
    assert!(changes.load(Ordering::SeqCst) > 0, "on_change fires");
    let again = handle.tag_add(b, "работа").unwrap();
    assert_eq!(again, work, "the first spelling stays");
    assert_eq!(handle.tag_add(a, "РАБОТА").unwrap(), work, "twice is once");
    assert_eq!(labels(&handle, a), std::slice::from_ref(&work.id));
    assert_eq!(uses(&handle), [("Работа".to_string(), 2)]);
    assert_eq!(handle.snapshot().tags, handle.tags());
    assert_eq!(
        rig.store().load_tags().unwrap(),
        std::slice::from_ref(&work)
    );
    assert_eq!(rig.store().load(a).unwrap().unwrap().labels, [work.id]);
    handle.shutdown();
}

#[test]
fn a_bad_name_or_id_is_refused_and_changes_nothing() {
    let (rig, handle, [a, _]) = tagged_rig("tag-refused");
    assert_eq!(
        handle.tag_add(a, " \t "),
        Err(Error::TagName(NameError::Empty))
    );
    assert_eq!(
        handle.tag_add(a, &"я".repeat(41)),
        Err(Error::TagName(NameError::TooLong))
    );
    assert!(handle.tag_add(a, &"я".repeat(40)).is_ok());
    let nope = "20261122T000000-0009";
    assert_eq!(
        handle.tag_add(nope, "work"),
        Err(Error::Unknown(nope.into()))
    );
    assert_eq!(
        handle.tag_add("../x", "work"),
        Err(Error::Unknown("../x".into()))
    );
    assert_eq!(
        uses(&handle).len(),
        1,
        "no tag made for an unknown dictation"
    );
    assert_eq!(
        handle.tag_remove(a, "nope"),
        Err(Error::UnknownTag("nope".into()))
    );
    assert_eq!(
        handle.tag_remove(nope, "work"),
        Err(Error::Unknown(nope.into()))
    );
    assert_eq!(
        handle.tag_rename("nope", "x"),
        Err(Error::UnknownTag("nope".into()))
    );
    assert_eq!(
        handle.tag_delete("nope"),
        Err(Error::UnknownTag("nope".into()))
    );
    assert_eq!(rig.store().load_tags().unwrap().len(), 1);
    handle.shutdown();
}

#[test]
fn removing_a_tag_twice_is_fine_and_the_tag_stays_unused() {
    let (_rig, handle, [a, b]) = tagged_rig("tag-remove");
    let work = handle.tag_add(a, "work").unwrap();
    handle.tag_add(a, "ideas").unwrap();
    handle.tag_remove(a, "WORK").unwrap();
    handle.tag_remove(a, &work.id).unwrap();
    handle.tag_remove(b, "work").unwrap();
    assert_eq!(labels(&handle, a).len(), 1);
    assert_eq!(
        uses(&handle),
        [("ideas".to_string(), 1), ("work".to_string(), 0)]
    );
    handle.shutdown();
}

#[test]
fn a_rename_keeps_the_id_and_refuses_another_tags_name() {
    let (rig, handle, [a, b]) = tagged_rig("tag-rename");
    let work = handle.tag_add(a, "work").unwrap();
    let ideas = handle.tag_add(b, "Ideas").unwrap();
    let shouted = handle.tag_rename("work", "WORK").unwrap();
    assert_eq!(
        (shouted.id.as_str(), shouted.name.as_str()),
        (work.id.as_str(), "WORK")
    );
    assert_eq!(
        handle.tag_rename(&work.id, " ideas "),
        Err(Error::TagName(NameError::Taken("Ideas".into())))
    );
    assert_eq!(
        handle.tag_rename(&work.id, ""),
        Err(Error::TagName(NameError::Empty))
    );
    let renamed = handle.tag_rename(&ideas.id, "Новые  идеи").unwrap();
    assert_eq!(renamed.name, "Новые идеи");
    assert_eq!(
        labels(&handle, b),
        [ideas.id],
        "the dictation follows by id"
    );
    let saved: Vec<String> = rig
        .store()
        .load_tags()
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(saved, ["WORK", "Новые идеи"]);
    handle.shutdown();
}

#[test]
fn deleting_a_tag_takes_it_off_every_dictation() {
    let (rig, handle, [a, b]) = tagged_rig("tag-delete");
    let work = handle.tag_add(a, "work").unwrap();
    handle.tag_add(b, "work").unwrap();
    let ideas = handle.tag_add(b, "ideas").unwrap();
    assert_eq!(handle.tag_delete("Work").unwrap(), work);
    assert!(labels(&handle, a).is_empty());
    assert_eq!(labels(&handle, b), std::slice::from_ref(&ideas.id));
    assert_eq!(uses(&handle), [("ideas".to_string(), 1)]);
    assert!(rig.store().load(a).unwrap().unwrap().labels.is_empty());
    assert_eq!(rig.store().load(b).unwrap().unwrap().labels, [ideas.id]);
    assert_eq!(handle.tag_delete(&work.id), Err(Error::UnknownTag(work.id)));
    handle.shutdown();
}

#[test]
fn deleting_a_tagged_dictation_leaves_its_tags() {
    let (_rig, handle, [a, b]) = tagged_rig("tag-dictation-deleted");
    handle.tag_add(a, "work").unwrap();
    handle.tag_add(b, "work").unwrap();
    handle.delete(a).unwrap();
    assert_eq!(uses(&handle), [("work".to_string(), 1)]);
    handle.delete(b).unwrap();
    assert_eq!(uses(&handle), [("work".to_string(), 0)]);
    handle.shutdown();
}

#[test]
fn tags_survive_a_restart_and_unknown_ids_are_dropped_at_the_next_write() {
    let (rig, handle, [a, b]) = tagged_rig("tag-restart");
    let work = handle.tag_add(a, "work").unwrap();
    handle.tag_add(b, "work").unwrap();
    handle.tag_add(b, "ideas").unwrap();
    handle.shutdown();
    let mut d = rig.store().load(a).unwrap().unwrap();
    d.labels.push("t9999".into());
    rig.store().save(&d).unwrap();

    let handle = rig.start();
    assert_eq!(
        uses(&handle),
        [("work".to_string(), 2), ("ideas".to_string(), 1)]
    );
    assert_eq!(
        labels(&handle, a),
        std::slice::from_ref(&work.id),
        "the unknown id is not shown"
    );
    assert_eq!(
        rig.store().load(a).unwrap().unwrap().labels.len(),
        2,
        "nor written at the start"
    );
    handle.tag_add(a, "later").unwrap();
    let written = rig.store().load(a).unwrap().unwrap().labels;
    assert!(!written.contains(&"t9999".to_string()), "{written:?}");
    assert_eq!(written.len(), 2);
    handle.shutdown();
}

#[test]
fn a_new_tag_never_takes_an_id_a_dictation_still_names() {
    let rig = rig("tag-id-left");
    let id = "20261120T000000-0001";
    let mut d = saved(&rig.store(), id, State::Done, Some(&one(1)));
    d.labels = vec![tags::new_id(0x1001)];
    rig.store().save(&d).unwrap();
    lock(&rig.randoms).extend([0x1001, 0x1001, 0x2002]);
    let handle = rig.start();
    let tag = handle.tag_add(id, "work").unwrap();
    assert_eq!(tag.id, tags::new_id(0x2002));
    assert_eq!(labels(&handle, id), [tag.id]);
    handle.shutdown();
}

#[test]
fn a_broken_tags_file_starts_without_tags_and_keeps_the_dictations() {
    let rig = rig("tag-broken");
    let id = "20261120T000000-0001";
    let mut d = saved(&rig.store(), id, State::Done, Some(&one(1)));
    d.labels = vec!["t0001".into()];
    rig.store().save(&d).unwrap();
    fs::create_dir_all(rig.root()).unwrap();
    fs::write(rig.root().join("tags.json"), b"not json").unwrap();
    let handle = rig.start();
    assert!(uses(&handle).is_empty());
    assert_eq!(handle.snapshot().dictations.len(), 1);
    assert!(labels(&handle, id).is_empty());
    assert!(rig.root().join("tags.json.broken").exists());
    handle.shutdown();
}

/// A Done dictation saved with `samples` as its audio, young enough for retention.
fn saved_done(rig: &Rig, n: u16, samples: &[f32]) -> String {
    let id = store::new_id(T0 - 60_000, n);
    saved(&rig.store(), &id, State::Done, Some(samples));
    id
}

/// 16-bit exact: sample `i` is `i % 100` steps of 1/32768.
fn steps(n: usize) -> Vec<f32> {
    (0..n).map(|i| (i % 100) as f32 / 32768.0).collect()
}

fn wrong(action: Action, state: State) -> Result<bool, Error> {
    Err(Error::Refused(Refusal::Wrong { action, state }))
}

#[test]
fn an_edit_replaces_the_text_copy_and_search_use_keeps_the_chunks_and_survives_a_restart() {
    let rig = rig("edit");
    rig.install();
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    let recognized = wait_state(&handle, &id, State::Done);
    assert_eq!(
        (recognized.text.as_str(), recognized.edited_at),
        ("w1.", None)
    );
    let before = handle.snapshot().revision;
    rig.clock.advance(5_000);
    assert_eq!(handle.edit(&id, "  Buy milk,\n  and bread. \n"), Ok(true));
    let edited = find(&handle, &id);
    assert_eq!(
        edited.text, "Buy milk,\n  and bread.",
        "only the ends are cut"
    );
    assert_eq!(edited.edited_at, Some(T0 + 5_000));
    assert_eq!(texts(&edited), texts(&recognized), "the recognition stays");
    assert_eq!(edited.state, State::Done);
    let after = handle.snapshot().revision;
    assert!(after > before);
    assert_eq!(handle.edit(&id, "Buy milk,\n  and bread."), Ok(false));
    assert_eq!(
        handle.snapshot().revision,
        after,
        "the same text changes nothing"
    );
    assert_eq!(find(&handle, &id).edited_at, Some(T0 + 5_000));

    let calls = rig.outlet.calls().len();
    handle.copy(&id).unwrap();
    assert_eq!(
        rig.outlet.calls()[calls..],
        [Out::Copy("Buy milk,\n  and bread.".into())]
    );
    let found = crate::commands::list(&handle.snapshot(), &serde_json::json!({ "query": "BREAD" }))
        .unwrap();
    assert_eq!(found["dictations"][0]["snippet"], "Buy milk,\n  and bread.");
    assert_eq!(found["dictations"][0]["edited_at_ms"], T0 + 5_000);
    let gone =
        crate::commands::list(&handle.snapshot(), &serde_json::json!({ "query": "w1" })).unwrap();
    assert_eq!(
        gone["dictations"],
        serde_json::json!([]),
        "the old text is not found"
    );

    assert_eq!(
        handle.retry(&id, false),
        Err(Error::Refused(Refusal::Wrong {
            action: Action::Retry,
            state: State::Done
        })),
        "the edit is never decoded over"
    );
    handle.shutdown();
    let again = rig.start();
    assert_eq!(find(&again, &id), edited, "saved with the edit");
    again.shutdown();
}

#[test]
fn an_edit_that_cannot_be_written_is_an_error_and_leaves_the_dictation_as_it_was() {
    let rig = rig("edit-unwritable");
    rig.install();
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    let before = wait_state(&handle, &id, State::Done);
    let file = rig.store().session_dir(&id).unwrap().join("dictation.json");
    fs::remove_file(&file).unwrap();
    // A folder in the file's place: the atomic rename onto it fails on every system.
    fs::create_dir_all(file.join("in-the-way")).unwrap();

    rig.clock.advance(1_000);
    let refused = handle.edit(&id, "Not saved.");
    assert!(
        matches!(&refused, Err(Error::Failed(why)) if why.contains(&id)),
        "{refused:?}"
    );
    assert_eq!(
        find(&handle, &id),
        before,
        "the live item keeps the old text"
    );

    fs::remove_dir_all(&file).unwrap();
    rig.clock.advance(1_000);
    assert_eq!(
        handle.edit(&id, "Saved."),
        Ok(true),
        "once writable, the edit goes"
    );
    let edited = find(&handle, &id);
    assert_eq!(edited.text, "Saved.");

    let saved = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    fs::create_dir_all(file.join("in-the-way")).unwrap();
    rig.clock.advance(1_000);
    assert!(matches!(handle.edit(&id, "Lost."), Err(Error::Failed(_))));
    assert_eq!(
        find(&handle, &id),
        edited,
        "a failed edit keeps the last saved one"
    );
    fs::remove_dir_all(&file).unwrap();
    fs::write(&file, saved).unwrap();
    handle.shutdown();
    let again = rig.start();
    assert_eq!(
        find(&again, &id),
        edited,
        "after a restart, as the user last saw it"
    );
    again.shutdown();
}

#[test]
fn an_edit_is_refused_until_the_text_is_done_for_empty_text_and_for_an_unknown_id() {
    let rig = rig("edit-refused");
    let store = rig.store();
    let failed = "20261120T000000-0001";
    let mut d = saved(&store, failed, State::Transcribing, Some(&one(4)));
    d.fail("boom".into()).unwrap();
    store.save(&d).unwrap();
    let handle = rig.start();
    assert_eq!(
        handle.edit(failed, "Mine."),
        wrong(Action::Edit, State::Failed)
    );
    let unknown = "20261125T142233-0bad";
    assert_eq!(
        handle.edit(unknown, "x"),
        Err(Error::Unknown(unknown.into()))
    );

    let id = handle.start_recording().unwrap();
    assert_eq!(handle.edit(&id, "x"), wrong(Action::Edit, State::Recording));
    rig.mic.push(&one(1));
    handle.stop().unwrap();
    assert_eq!(handle.edit(&id, "x"), wrong(Action::Edit, State::Pending));

    *lock(&rig.engines.hold) = Some(1);
    rig.install();
    handle.apply_settings(settings()).unwrap();
    wait_state(&handle, &id, State::Transcribing);
    assert_eq!(
        handle.edit(&id, "x"),
        wrong(Action::Edit, State::Transcribing)
    );
    *lock(&rig.engines.hold) = None;
    wait_state(&handle, &id, State::Done);

    let before = handle.snapshot();
    for empty in ["", "   ", "\n\t "] {
        assert_eq!(
            handle.edit(&id, empty),
            Err(Error::Refused(Refusal::EmptyText)),
            "{empty:?}"
        );
    }
    assert_eq!(handle.snapshot(), before, "refusals change nothing");
    assert_eq!(store.load(&id).unwrap().unwrap().edited_at, None);
    handle.shutdown();
}

#[test]
fn a_playback_moves_its_position_without_new_snapshots_and_ends_by_itself() {
    let rig = rig("play");
    let samples = steps(S);
    let id = saved_done(&rig, 1, &samples);
    let handle = rig.start();
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    handle.on_change(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let before = find(&handle, &id);
    assert_eq!(
        (handle.play_position(), handle.snapshot().playing),
        (None, None)
    );
    let playing = handle.play(&id, None).unwrap();
    assert_eq!(
        playing,
        Playing {
            id: id.clone(),
            duration_ms: 1_000
        }
    );
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.playing, Some(playing));
    assert_eq!(handle.play_position(), Some(Duration::ZERO));
    let (revision, published) = (snapshot.revision, changes.load(Ordering::SeqCst));
    assert_eq!(rig.speaker.drain(S / 4), S / 4);
    assert_eq!(handle.play_position(), Some(Duration::from_millis(250)));
    assert_eq!(rig.speaker.drain(S / 4), S / 4);
    assert_eq!(handle.play_position(), Some(Duration::from_millis(500)));
    assert_eq!(
        handle.snapshot(),
        snapshot,
        "the position is outside the snapshot"
    );
    assert_eq!(
        changes.load(Ordering::SeqCst),
        published,
        "and calls no one"
    );

    assert_eq!(rig.speaker.drain(usize::MAX), S / 2);
    wait_for("the end", || handle.snapshot().playing.is_none());
    assert_eq!(handle.play_position(), None);
    assert!(!rig.speaker.running());
    assert_eq!(*lock(&rig.speaker.heard), samples, "every sample, in order");
    let after = handle.snapshot();
    assert_eq!((after.revision, after.speaker.clone()), (revision, None));
    assert_eq!(find(&handle, &id), before, "playing changes nothing");
    assert_eq!(rig.store().load(&id).unwrap(), Some(before));
    assert_eq!(handle.play_stop(), Ok(None), "nothing plays any more");
    handle.shutdown();
}

#[test]
fn a_playback_starts_where_asked_before_the_end_and_is_refused_from_the_end_on() {
    let rig = rig("play-from");
    let samples = steps(S);
    let id = saved_done(&rig, 1, &samples);
    let handle = rig.start();
    handle.play(&id, Some(999)).unwrap();
    assert_eq!(handle.play_position(), Some(Duration::from_millis(999)));
    assert_eq!(rig.speaker.drain(usize::MAX), S / 1000);
    assert_eq!(*lock(&rig.speaker.heard), samples[S * 999 / 1000..]);
    wait_for("the end", || handle.snapshot().playing.is_none());
    for from in [1_000, 1_001, u64::MAX] {
        assert_eq!(
            handle.play(&id, Some(from)),
            Err(Error::PastEnd { duration_ms: 1_000 }),
            "{from}"
        );
    }
    assert_eq!(handle.snapshot().playing, None);
    handle.play(&id, Some(0)).unwrap();
    assert_eq!(handle.play_position(), Some(Duration::ZERO));
    handle.shutdown();
    assert!(!rig.speaker.running(), "a shutdown stops it");
}

#[test]
fn one_playback_at_a_time_and_a_stop_says_what_it_stopped() {
    let rig = rig("play-two");
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let b = saved_done(&rig, 2, &vec![0.5; S / 2]);
    let handle = rig.start();
    assert_eq!(handle.play_stop(), Ok(None), "nothing plays");
    handle.play(&a, None).unwrap();
    rig.speaker.drain(S / 2);
    handle.play(&b, None).unwrap();
    let playing = handle.snapshot().playing.unwrap();
    assert_eq!(
        (playing.id.as_str(), playing.duration_ms),
        (b.as_str(), 500)
    );
    assert_eq!(handle.play_position(), Some(Duration::ZERO), "B's position");
    lock(&rig.speaker.heard).clear();
    rig.speaker.drain(S / 8);
    assert!(
        lock(&rig.speaker.heard).iter().all(|&v| v == 0.5),
        "only B plays"
    );
    assert_eq!(rig.speaker.opened.load(Ordering::SeqCst), 2);
    assert_eq!(handle.play_stop(), Ok(Some(b.clone())));
    assert_eq!(
        (handle.snapshot().playing, handle.play_position()),
        (None, None)
    );
    assert!(!rig.speaker.running());
    assert_eq!(handle.play_stop(), Ok(None), "twice is fine");
    handle.play(&b, None).unwrap();
    assert_eq!(
        handle.play(&b, Some(250)).unwrap().id,
        b,
        "again restarts it"
    );
    assert_eq!(handle.play_position(), Some(Duration::from_millis(250)));
    handle.shutdown();
}

#[test]
fn playing_and_recording_exclude_each_other() {
    let rig = rig("play-record");
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let handle = rig.start();
    handle.play(&a, None).unwrap();
    let id = handle.start_recording().unwrap();
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.playing, None, "the microphone would hear it");
    assert_eq!(snapshot.recording.as_deref(), Some(id.as_str()));
    assert!(!rig.speaker.running());
    assert_eq!(handle.play_position(), None);
    assert_eq!(
        handle.play(&a, None),
        Err(Error::Refused(Refusal::AlreadyRecording))
    );
    assert_eq!(
        handle.play(&id, None),
        Err(Error::Refused(Refusal::AlreadyRecording)),
        "not even the one that records"
    );
    assert_eq!(rig.speaker.opened.load(Ordering::SeqCst), 1);
    rig.mic.push(&one(1));
    handle.stop().unwrap();
    handle.play(&id, None).unwrap();
    assert_eq!(
        handle.snapshot().playing.map(|p| p.id),
        Some(id.clone()),
        "a dictation waiting for the model plays"
    );
    handle.shutdown();
}

/// Another feature's voice on the shared arbiter: its stop is counted.
struct OtherVoice(Arc<AtomicUsize>);

impl Drop for OtherVoice {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn the_replay_holds_the_arbiters_floor_while_it_plays_and_frees_it_at_its_end_or_stop() {
    let rig = rig("play-floor");
    let a = saved_done(&rig, 1, &vec![0.25; S / 10]);
    let handle = rig.start();
    assert_eq!(rig.arbiter.sounding(), None);
    handle.play(&a, None).unwrap();
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    rig.speaker.drain(usize::MAX);
    wait_for("the end", || handle.snapshot().playing.is_none());
    assert_eq!(rig.arbiter.sounding(), None, "free at its end");
    handle.play(&a, None).unwrap();
    assert_eq!(handle.play_stop(), Ok(Some(a.clone())));
    assert_eq!(rig.arbiter.sounding(), None, "free at its stop");
    handle.shutdown();
}

#[test]
fn another_voice_on_the_arbiter_stops_the_replay_and_the_service_forgets_it() {
    let rig = rig("play-other-voice");
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let handle = rig.start();
    handle.play(&a, None).unwrap();
    rig.speaker.drain(S / 10);
    let stops = Arc::new(AtomicUsize::new(0));
    let voice = OtherVoice(stops.clone());
    let other = rig
        .arbiter
        .take(Voice::ReadAloud, || Ok::<_, ()>(voice))
        .unwrap();
    assert!(
        !rig.speaker.running(),
        "the replay is silent before the voice starts"
    );
    wait_for("the replay forgotten", || {
        handle.snapshot().playing.is_none()
    });
    assert_eq!(handle.play_position(), None);
    assert_eq!(rig.arbiter.sounding(), Some(Voice::ReadAloud));
    assert_eq!(handle.play_stop(), Ok(None));
    assert_eq!(
        stops.load(Ordering::SeqCst),
        0,
        "the service stops nothing of it"
    );

    handle.play(&a, None).unwrap();
    assert_eq!(
        stops.load(Ordering::SeqCst),
        1,
        "a replay stops the voice once"
    );
    assert!(!other.is_on());
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    drop(other);
    assert_eq!(
        rig.arbiter.sounding(),
        Some(Voice::Replay),
        "the late drop of the voice frees nothing"
    );
    handle.shutdown();
    assert_eq!(rig.arbiter.sounding(), None);
}

#[test]
fn a_dictation_stops_another_voice_and_refuses_voices_until_its_recording_ends() {
    let rig = rig("record-other-voice");
    let handle = rig.start();
    let stops = Arc::new(AtomicUsize::new(0));
    let voice = OtherVoice(stops.clone());
    let other = rig
        .arbiter
        .take(Voice::ReadAloud, || Ok::<_, ()>(voice))
        .unwrap();
    let id = handle.start_recording().unwrap();
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(
        (rig.arbiter.sounding(), rig.arbiter.recording()),
        (None, true)
    );
    let refused = rig
        .arbiter
        .take(Voice::ReadAloud, || Ok::<_, ()>(OtherVoice(stops.clone())));
    assert_eq!(refused.err(), Some(Refused::Recording));
    assert_eq!(
        stops.load(Ordering::SeqCst),
        1,
        "the refused voice never started"
    );
    handle.pause().unwrap();
    assert!(rig.arbiter.recording(), "a pause keeps the recording on");
    handle.resume().unwrap();
    rig.mic.push(&one(1));
    handle.stop().unwrap();
    assert!(!rig.arbiter.recording(), "on until the recording ends");
    drop(other);
    handle.play(&id, None).unwrap();
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    handle.shutdown();
}

#[test]
fn a_dictation_whose_microphone_does_not_open_stops_the_replay_and_ends_its_recording() {
    let rig = rig("record-no-mic");
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let handle = rig.start();
    handle.play(&a, None).unwrap();
    rig.mic.no_device.store(true, Ordering::SeqCst);
    assert_eq!(
        handle.start_recording(),
        Err(Error::Mic(MicProblem::NoDevice))
    );
    assert_eq!(handle.snapshot().playing, None, "as before a start");
    assert!(!rig.speaker.running());
    assert_eq!(
        (rig.arbiter.sounding(), rig.arbiter.recording()),
        (None, false)
    );
    handle.play(&a, None).unwrap();
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    handle.shutdown();
}

#[test]
fn a_playback_without_audio_an_unknown_id_or_a_device_says_why() {
    let rig = rig("play-refused");
    let store = rig.store();
    let expired = saved_done(&rig, 1, &vec![0.25; S]);
    let mut d = store.load(&expired).unwrap().unwrap();
    d.audio = Audio::Expired;
    store.save(&d).unwrap();
    let missing = saved_done(&rig, 2, &vec![0.25; S]);
    let kept = saved_done(&rig, 3, &vec![0.25; S]);
    let handle = rig.start();
    fs::remove_file(store.audio_path(&missing).unwrap()).unwrap();
    assert_eq!(
        handle.play(&expired, None),
        Err(Error::Refused(Refusal::NoAudio))
    );
    assert_eq!(
        handle.play(&missing, None),
        Err(Error::Refused(Refusal::NoAudio)),
        "a file found missing is gone too"
    );
    let unknown = "20261125T142233-0bad";
    assert_eq!(
        handle.play(unknown, None),
        Err(Error::Unknown(unknown.into()))
    );
    assert_eq!(rig.speaker.opened.load(Ordering::SeqCst), 0);

    rig.speaker.no_device.store(true, Ordering::SeqCst);
    assert_eq!(
        handle.play(&kept, None),
        Err(Error::Speaker(SpeakerProblem::NoDevice))
    );
    let snapshot = handle.snapshot();
    assert_eq!(
        (snapshot.playing, snapshot.speaker),
        (None, Some(SpeakerProblem::NoDevice))
    );
    rig.speaker.no_device.store(false, Ordering::SeqCst);
    handle.play(&kept, None).unwrap();
    assert_eq!(
        handle.snapshot().speaker,
        None,
        "a playback that starts clears it"
    );
    handle.shutdown();
}

#[test]
fn a_device_failure_mid_play_stops_it_and_says_so() {
    let rig = rig("play-fail");
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let handle = rig.start();
    handle.play(&a, None).unwrap();
    rig.speaker.drain(S / 10);
    rig.speaker.fail("device unplugged");
    wait_for("the failure", || handle.snapshot().playing.is_none());
    let snapshot = handle.snapshot();
    assert_eq!(
        snapshot.speaker,
        Some(SpeakerProblem::Failed("device unplugged".into()))
    );
    assert_eq!(handle.play_position(), None);
    assert!(!rig.speaker.running());
    handle.shutdown();
}

#[test]
fn deleting_or_expiring_the_playing_dictation_stops_its_playback_first() {
    let rig = rig("play-delete");
    let store = rig.store();
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let old = store::new_id(T0 - 6 * DAY_MS, 2);
    saved(&store, &old, State::Done, Some(&vec![0.25; S]));
    let handle = rig.start();
    handle.play(&a, None).unwrap();
    handle.delete(&a).unwrap();
    assert_eq!(handle.snapshot().playing, None);
    assert!(!rig.speaker.running());
    handle.play(&old, None).unwrap();
    rig.clock.advance(2 * DAY_MS);
    handle.apply_settings(settings()).unwrap();
    wait_for("retention", || find(&handle, &old).audio == Audio::Expired);
    assert_eq!(handle.snapshot().playing, None);
    assert!(!store.audio_path(&old).unwrap().exists());
    handle.shutdown();
}

#[test]
fn a_gap_is_not_played_and_the_position_runs_on_the_files_timeline() {
    let rig = rig("play-gap");
    let store = rig.store();
    let id = store::new_id(T0 - 60_000, 1);
    let mut d = dictation::start(&[], id.clone(), T0 - 60_000, None).unwrap();
    d.gap(Gap { at: 8_000, ms: 700 }).unwrap();
    d.stop(1_700, Some(Waiting::NoModel)).unwrap();
    store.save(&d).unwrap();
    write_wav(&store.audio_path(&id).unwrap(), &vec![0.25; S]);
    let handle = rig.start();
    let playing = handle.play(&id, Some(600)).unwrap();
    assert_eq!(
        playing.duration_ms, 1_000,
        "the file's length, not the 1.7 s it ran"
    );
    assert_eq!(rig.speaker.drain(usize::MAX), S * 4 / 10);
    handle.shutdown();
}

/// Gives the saved dictation `d` the built-in tag on disk.
fn as_prompt(store: &Store, mut d: Dictation) -> String {
    d.labels.push(tags::PROMPT.into());
    store.save(&d).unwrap();
    d.id
}

fn listed(handle: &DictationHandle, id: &str) -> bool {
    handle.snapshot().dictations.iter().any(|d| d.id == id)
}

fn prompt_count(handle: &DictationHandle) -> usize {
    handle
        .tags()
        .into_iter()
        .find(|u| u.tag.is_system())
        .expect("the built-in tag is always there")
        .count
}

#[test]
fn a_dictation_pasted_into_another_app_gets_the_prompt_tag_and_nothing_else_does() {
    let rig = rig("prompt-auto");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.TextEdit"));
    *lock(&rig.outlet.can_paste) = true;
    let handle = rig.start();
    let pasted = rig.dictate(&handle, &one(1));
    wait_state(&handle, &pasted, State::Done);
    assert!(labels(&handle, &pasted).is_empty(), "not before the paste");
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings()).unwrap();
    wait_for("the tag", || labels(&handle, &pasted) == [tags::PROMPT]);
    let saved_pasted = rig.store().load(&pasted).unwrap().unwrap();
    assert_eq!(saved_pasted.labels, [tags::PROMPT]);
    assert_eq!(
        saved_pasted.pasted_at,
        Some(rig.clock.now.load(Ordering::SeqCst)),
        "the paste is stamped"
    );
    assert_eq!(prompt_count(&handle), 1);

    let failed = rig.dictate(&handle, &one(2));
    wait_state(&handle, &failed, State::Done);
    wait_for("the copy", || rig.outlet.calls().len() == 3);
    *lock(&rig.outlet.failing) = true;
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings()).unwrap();
    wait_for("the failed paste", || {
        rig.glances.notices() == [PASTE_FAILED]
    });
    assert!(labels(&handle, &failed).is_empty(), "the paste failed");
    *lock(&rig.outlet.failing) = false;

    // The user went to Toolcrab after the start: there was an app to paste into.
    let copied = handle.start_recording().unwrap();
    *lock(&rig.outlet.toolcrab_active) = true;
    let speech = one(3);
    rig.record(&copied, &speech, speech.len());
    handle.stop().unwrap();
    wait_state(&handle, &copied, State::Done);
    wait_for("the notice", || {
        rig.glances.notices() == [PASTE_FAILED, COPIED]
    });
    assert_eq!(
        rig.glances.tones(),
        [Some(Tone::Error), None],
        "a failure is an error, a copy is no attention"
    );
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings()).unwrap();
    assert!(labels(&handle, &copied).is_empty(), "only copied");
    *lock(&rig.outlet.toolcrab_active) = false;

    handle.paste(&copied).unwrap();
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings()).unwrap();
    let pastes = || {
        rig.outlet
            .calls()
            .iter()
            .filter(|call| **call == Out::Paste)
            .count()
    };
    wait_for("the paste by hand", || pastes() == 2);
    handle.apply_settings(settings()).unwrap();
    assert!(
        labels(&handle, &copied).is_empty(),
        "a paste by hand is no prompt"
    );
    assert_eq!(prompt_count(&handle), 1);

    handle.tag_remove(&pasted, tags::PROMPT).unwrap();
    assert!(
        labels(&handle, &pasted).is_empty(),
        "the user may take it off"
    );
    assert_eq!(prompt_count(&handle), 0);
    handle.shutdown();
}

#[test]
fn old_prompts_are_removed_whole_at_the_start_and_every_six_hours() {
    let rig = rig("prompt-retention");
    let store = rig.store();
    let now = T0 - T0 % 1000;
    rig.clock.now.store(now, Ordering::SeqCst);
    let limit = now - 7 * DAY_MS;
    let six_hours = RETENTION_EVERY_MS;
    let prompt = |at: u64, n: u16, state: State| {
        let id = store::new_id(at, n);
        as_prompt(&store, saved(&store, &id, state, Some(&one(1))))
    };
    let seven = prompt(limit, 1, State::Done);
    let next_round = prompt(limit + six_hours, 2, State::Done);
    let later = prompt(limit + six_hours + 1_000, 3, State::Done);
    let pending = prompt(now - 30 * DAY_MS, 4, State::Pending);
    let ahead = prompt(now + DAY_MS, 5, State::Done);
    let untagged = store::new_id(now - 30 * DAY_MS, 6);
    saved(&store, &untagged, State::Done, Some(&one(1)));
    let keep_audio = DictationSettings {
        audio_days: AudioDays::Forever.as_config().into(),
        ..settings()
    };
    let handle = rig.start_with(keep_audio.clone());
    let on_disk = |id: &str| store.session_dir(id).unwrap().exists();
    assert!(
        !listed(&handle, &seven) && !on_disk(&seven),
        "exactly 7 days"
    );
    assert!(listed(&handle, &next_round) && on_disk(&next_round));
    rig.clock.advance(six_hours - 1);
    handle.apply_settings(keep_audio.clone()).unwrap();
    assert!(listed(&handle, &next_round), "the next round is not due");
    rig.clock.advance(1);
    wait_for("the next round", || !listed(&handle, &next_round));
    assert!(!on_disk(&next_round));
    for (id, why) in [
        (&later, "a second too young"),
        (&pending, "still to decode"),
        (&ahead, "started after now: the clock went back"),
        (&untagged, "no prompt"),
    ] {
        assert!(listed(&handle, id) && on_disk(id), "{why}");
    }
    handle.shutdown();
}

#[test]
fn an_old_prompt_pasted_again_is_kept_for_prompt_days_from_that_paste() {
    let rig = rig("prompt-pasted-again");
    let store = rig.store();
    let now = T0 - T0 % 1000;
    rig.clock.now.store(now, Ordering::SeqCst);
    let prompt = |n: u16, pasted_at: Option<u64>| {
        let id = store::new_id(now - 30 * DAY_MS, n);
        let mut d = saved(&store, &id, State::Done, Some(&one(1)));
        d.pasted_at = pasted_at;
        as_prompt(&store, d)
    };
    let pasted_late = prompt(1, Some(now - DAY_MS + 1));
    let pasted_a_day_ago = prompt(2, Some(now - DAY_MS));
    let never_stamped = prompt(3, None);
    let one_day = DictationSettings {
        prompt_days: AudioDays::One.as_config().into(),
        audio_days: AudioDays::Forever.as_config().into(),
        ..settings()
    };
    let handle = rig.start_with(one_day.clone());
    assert!(listed(&handle, &pasted_late), "pasted under a day ago");
    assert!(!listed(&handle, &pasted_a_day_ago), "exactly a day");
    assert!(
        !listed(&handle, &never_stamped),
        "an old record counts from its start"
    );
    rig.clock.advance(RETENTION_EVERY_MS);
    wait_for("the next round", || !listed(&handle, &pasted_late));
    handle.shutdown();
}

#[test]
fn a_prompt_pasted_again_from_the_list_counts_from_that_paste_once_it_went_out() {
    let rig = rig("prompt-list-paste");
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.TextEdit"));
    *lock(&rig.outlet.can_paste) = true;
    let store = rig.store();
    let now = || rig.clock.now.load(Ordering::SeqCst);
    let old = now() - 5 * DAY_MS;
    let record = |n: u16| {
        let mut d = saved(&store, &store::new_id(old - DAY_MS, n), State::Done, None);
        d.pasted_at = Some(old);
        d
    };
    let again = as_prompt(&store, record(1));
    let failed = as_prompt(&store, record(2));
    let plain = record(3);
    store.save(&plain).unwrap();
    let seven = DictationSettings {
        prompt_days: AudioDays::Seven.as_config().into(),
        audio_days: AudioDays::Forever.as_config().into(),
        ..settings()
    };
    let handle = rig.start_with(seven.clone());
    let pastes = || {
        rig.outlet
            .calls()
            .iter()
            .filter(|call| **call == Out::Paste)
            .count()
    };
    let paste = |id: &str| {
        handle.paste(id).unwrap();
        rig.clock.advance(PASTE_DELAY_MS);
        handle.apply_settings(seven.clone()).unwrap();
    };

    handle.paste(&failed).unwrap();
    *lock(&rig.outlet.failing) = true;
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(seven.clone()).unwrap();
    wait_for("the failed paste", || {
        rig.glances.notices().contains(&PASTE_FAILED)
    });
    assert_eq!(find(&handle, &failed).pasted_at, Some(old), "not pasted");
    *lock(&rig.outlet.failing) = false;

    let before = pastes();
    paste(&again);
    wait_for("the paste", || pastes() == before + 1);
    let at = Some(now());
    wait_for("the stamp", || find(&handle, &again).pasted_at == at);
    let saved_again = store.load(&again).unwrap().unwrap();
    assert_eq!(
        (saved_again.labels, saved_again.pasted_at),
        (vec![tags::PROMPT.to_string()], at)
    );

    paste(&plain.id);
    wait_for("the paste", || pastes() == before + 2);
    handle.apply_settings(seven.clone()).unwrap();
    let d = find(&handle, &plain.id);
    assert!(d.labels.is_empty(), "a paste from the list is no prompt");
    assert_eq!(d.pasted_at, Some(old), "nor does it stamp one that is not");

    rig.clock.advance(3 * DAY_MS);
    handle.apply_settings(seven).unwrap();
    wait_for("the next round", || !listed(&handle, &failed));
    assert!(listed(&handle, &again), "three days since its last paste");
    assert!(listed(&handle, &plain.id), "no prompt");
    handle.shutdown();
}

#[test]
fn prompt_days_apply_at_once_and_a_prompt_the_user_untagged_is_kept() {
    let rig = rig("prompt-days");
    let store = rig.store();
    let prompt = |at: u64, n: u16| {
        let id = store::new_id(at, n);
        as_prompt(&store, saved(&store, &id, State::Done, Some(&one(1))))
    };
    let day_old = prompt(T0 - DAY_MS - 1_000, 1);
    let old = prompt(T0 - 40 * DAY_MS, 2);
    let with = |days: AudioDays| DictationSettings {
        prompt_days: days.as_config().into(),
        audio_days: AudioDays::Forever.as_config().into(),
        ..settings()
    };
    let handle = rig.start_with(with(AudioDays::Forever));
    assert!(
        listed(&handle, &day_old) && listed(&handle, &old),
        "forever"
    );
    handle.tag_remove(&old, tags::PROMPT).unwrap();
    handle.apply_settings(with(AudioDays::Seven)).unwrap();
    assert!(listed(&handle, &day_old), "a day is less than 7");
    handle.apply_settings(with(AudioDays::One)).unwrap();
    assert!(!listed(&handle, &day_old), "applied at once");
    assert!(
        listed(&handle, &old),
        "the tag was taken off: never removed"
    );
    assert_eq!(find(&handle, &old).audio, Audio::Kept, "nor its audio");
    handle.shutdown();
}

#[test]
fn deleting_the_prompts_removes_the_done_ones_and_stops_their_playback_first() {
    let rig = rig("prompt-delete");
    let store = rig.store();
    let done = |n: u16, samples: &[f32]| {
        let id = saved_done(&rig, n, samples);
        store.load(&id).unwrap().unwrap()
    };
    let a = as_prompt(&store, done(1, &vec![0.25; S]));
    let b = as_prompt(&store, done(2, &one(1)));
    let kept = done(3, &one(1)).id;
    let pending_id = store::new_id(T0 - 60_000, 4);
    let pending = as_prompt(
        &store,
        saved(&store, &pending_id, State::Pending, Some(&one(1))),
    );
    let handle = rig.start();
    assert_eq!(prompt_count(&handle), 3);
    handle.play(&a, None).unwrap();
    assert_eq!(handle.delete_prompts(), Ok(2));
    assert_eq!(handle.snapshot().playing, None);
    assert!(!rig.speaker.running());
    for id in [&a, &b] {
        assert!(!listed(&handle, id) && !store.session_dir(id).unwrap().exists());
    }
    assert!(listed(&handle, &kept), "no prompt");
    assert!(listed(&handle, &pending), "not done");
    assert_eq!(prompt_count(&handle), 1);
    assert_eq!(handle.delete_prompts(), Ok(0), "nothing left to delete");
    handle.shutdown();
}

#[test]
fn the_prompt_tag_is_always_there_cannot_be_renamed_or_deleted_and_stays_out_of_the_file() {
    let (rig, handle, [a, b]) = tagged_rig("prompt-tag");
    let system: Vec<Tag> = handle
        .tags()
        .into_iter()
        .map(|u| u.tag)
        .filter(Tag::is_system)
        .collect();
    assert_eq!(
        system,
        [Tag {
            id: tags::PROMPT.into(),
            name: tags::PROMPT_NAME.into(),
            created_at: 0,
        }]
    );
    assert_eq!(
        handle.tag_rename(tags::PROMPT, "Mine"),
        Err(Error::SystemTag)
    );
    assert_eq!(handle.tag_rename("PROMPT", "Mine"), Err(Error::SystemTag));
    assert_eq!(handle.tag_delete(" prompt "), Err(Error::SystemTag));
    let work = handle.tag_add(a, "work").unwrap();
    assert_eq!(
        handle.tag_rename(&work.id, " PROMPT "),
        Err(Error::TagName(NameError::Taken("Prompt".into())))
    );
    assert_eq!(
        handle.tag_add(b, "prompt").unwrap().id,
        tags::PROMPT,
        "by hand"
    );
    assert_eq!(labels(&handle, b), [tags::PROMPT]);
    handle.tag_remove(b, "Prompt").unwrap();
    assert!(labels(&handle, b).is_empty());
    handle.tag_add(a, tags::PROMPT).unwrap();
    assert_eq!(
        rig.store().load_tags().unwrap(),
        std::slice::from_ref(&work)
    );
    handle.shutdown();

    let handle = rig.start();
    assert_eq!(
        labels(&handle, a),
        [work.id.clone(), tags::PROMPT.into()],
        "kept across a restart"
    );
    assert_eq!(prompt_count(&handle), 1);
    assert_eq!(
        rig.store().load_tags().unwrap(),
        [work],
        "still not written"
    );
    handle.shutdown();
}

#[test]
fn a_user_tag_named_prompt_from_before_is_renamed_and_keeps_its_dictations() {
    let rig = rig("prompt-clash");
    let id = "20261120T000000-0001";
    let mut d = saved(&rig.store(), id, State::Done, Some(&one(1)));
    d.labels = vec!["t0001".into()];
    rig.store().save(&d).unwrap();
    let mine = Tag {
        id: "t0001".into(),
        name: "prompt".into(),
        created_at: 5,
    };
    rig.store().save_tags(std::slice::from_ref(&mine)).unwrap();
    let handle = rig.start();
    assert_eq!(uses(&handle), [("prompt 2".to_string(), 1)]);
    assert_eq!(labels(&handle, id), ["t0001"]);
    assert_eq!(prompt_count(&handle), 0);
    assert_eq!(
        rig.store().load_tags().unwrap(),
        [Tag {
            name: "prompt 2".into(),
            ..mine
        }]
    );
    handle.shutdown();
}

impl Rig {
    fn previewed(&self) -> Vec<(u32, usize)> {
        lock(&self.engines.previewed).clone()
    }

    fn with_drafts(&self) -> DictationHandle {
        self.start_with(DictationSettings {
            live_draft: true,
            ..settings()
        })
    }
}

fn preview_of(handle: &DictationHandle) -> String {
    handle.snapshot().preview
}

/// Moves the clock `n` times and waits until the controller handled it all.
fn settle(rig: &Rig, handle: &DictationHandle, n: usize) {
    for _ in 0..n {
        rig.clock.advance(LIVE_CHECK_MS);
    }
    handle.inject(RecEvent::Silent).unwrap();
}

#[test]
fn without_the_panel_no_draft_is_made_though_the_setting_is_on() {
    let rig = rig("draft-no-panel");
    rig.install();
    *lock(&rig.outlet.no_panel) = true;
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = audio(&[(300, None), (1_200, Some(1)), (4_000, None)]);
    rig.record(&id, &speech, speech.len());
    wait_for("the chunk", || {
        rig.clock.advance(LIVE_CHECK_MS);
        !find(&handle, &id).chunks.is_empty()
    });
    assert_eq!(rig.previewed(), [], "no draft before the chunk");
    assert_eq!(preview_of(&handle), "");
    assert_eq!(rig.decoded(), [1], "the words are still decoded");
    handle.shutdown();
}

#[test]
fn a_draft_shows_the_unfinished_words_until_their_chunk_replaces_it() {
    let rig = rig("draft");
    rig.install();
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = audio(&[(300, None), (1_200, Some(1))]);
    let short = DRAFT_STEP_MIN as usize - 1;
    rig.record(&id, &speech[..short], short);
    settle(&rig, &handle, 3);
    assert_eq!(rig.previewed(), [], "one sample short of a step");
    rig.record(&id, &speech[short..], speech.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "d1"
    });
    let previewed = rig.previewed();
    assert!(
        previewed
            .iter()
            .all(|&(id, n)| id == 1 && n <= 1_200 * S / 1000),
        "{previewed:?}"
    );
    assert_eq!(find(&handle, &id).text, "", "a draft is not the text");
    assert_eq!(rig.decoded(), [] as [u32; 0]);
    // The piece ends and settles: its chunk takes the draft's place.
    let mut total = speech.len() + 4 * S;
    rig.record(&id, &audio(&[(4_000, None)]), total);
    wait_for("the chunk", || {
        rig.clock.advance(LIVE_CHECK_MS);
        !find(&handle, &id).chunks.is_empty()
    });
    settle(&rig, &handle, 3);
    assert_eq!(texts(&find(&handle, &id)), ["w1."]);
    assert_eq!(preview_of(&handle), "", "replaced; silence makes no draft");
    total += 3 * S / 2;
    rig.record(&id, &audio(&[(1_500, Some(2))]), total);
    wait_for("the second draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "d2"
    });
    handle.stop().unwrap();
    assert_eq!(preview_of(&handle), "", "the stop clears it");
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w1.", "w2."]);
    assert_eq!(rig.decoded(), [1, 2], "drafts never stand for a decode");
    handle.shutdown();
}

#[test]
fn the_stop_and_the_discard_abort_a_draft_in_flight_at_once() {
    for discard in [false, true] {
        let rig = rig("draft-abort");
        rig.install();
        let handle = rig.with_drafts();
        let id = handle.start_recording().unwrap();
        wait_for("the preload", || rig.loads() == 1);
        *lock(&rig.engines.preview_ms) = 60_000;
        let speech = audio(&[(1_500, Some(1))]);
        rig.record(&id, &speech, speech.len());
        wait_for("a draft in flight", || {
            rig.clock.advance(LIVE_CHECK_MS);
            rig.engines.preview_starts.load(Ordering::SeqCst) == 1
        });
        let silence = audio(&[(1_000, None)]);
        rig.record(&id, &silence, speech.len() + silence.len());
        settle(&rig, &handle, 3);
        assert_eq!(
            rig.engines.preview_starts.load(Ordering::SeqCst),
            1,
            "no second draft while one runs"
        );
        let started = Instant::now();
        if discard {
            handle.discard().unwrap();
        } else {
            handle.stop().unwrap();
        }
        assert_eq!(preview_of(&handle), "");
        wait_for("the abort", || {
            rig.engines.preview_aborts.load(Ordering::SeqCst) == 1
        });
        assert!(started.elapsed() < Duration::from_secs(2), "{discard}");
        assert_eq!(rig.previewed(), [], "{discard}");
        if discard {
            wait_for("the delete", || handle.snapshot().dictations.is_empty());
        } else {
            let d = wait_state(&handle, &id, State::Done);
            assert_eq!(texts(&d), ["w1."]);
            assert_eq!(rig.decoded(), [1], "decoded once, at the stop");
        }
        handle.shutdown();
    }
}

#[test]
fn drafts_too_slow_for_the_speech_turn_off_for_the_model_until_another_is_chosen() {
    let rig = rig("draft-slow");
    rig.install();
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    *lock(&rig.engines.preview_took_ms) = DRAFT_TOO_SLOW_MS + 100;
    let mut total = 0;
    for k in 1..=2 {
        // The first draft is due after 1 s; the second only after twice the first took.
        let ms = if k == 1 { 1_000 } else { 8_000 };
        let step = audio(&[(ms, Some(1))]);
        total += step.len();
        rig.record(&id, &step, total);
        wait_for("a slow draft", || {
            rig.clock.advance(LIVE_CHECK_MS);
            rig.previewed().len() == k
        });
        let shown = if k == 1 { "d1" } else { "" };
        wait_for("the second turns them off", || preview_of(&handle) == shown);
    }
    *lock(&rig.engines.preview_took_ms) = 0;
    let more = audio(&[(3_000, Some(1))]);
    total += more.len();
    rig.record(&id, &more, total);
    settle(&rig, &handle, 5);
    assert_eq!(
        rig.previewed().len(),
        2,
        "off for the rest of the recording"
    );
    handle.stop().unwrap();
    wait_state(&handle, &id, State::Done);

    let speech = audio(&[(2_000, Some(2))]);
    let next = handle.start_recording().unwrap();
    rig.record(&next, &speech, speech.len());
    settle(&rig, &handle, 4);
    assert_eq!(
        rig.previewed().len(),
        2,
        "the same model starts with drafts off"
    );
    handle.discard().unwrap();

    let other = MODELS.iter().find(|m| m.id != SMALL_Q5).unwrap();
    install(&rig.models(), other);
    handle
        .apply_settings(DictationSettings {
            model: other.id.into(),
            live_draft: true,
            ..settings()
        })
        .unwrap();
    let again = handle.start_recording().unwrap();
    rig.record(&again, &speech, speech.len());
    wait_for("a draft with the other model", || {
        rig.clock.advance(LIVE_CHECK_MS);
        rig.previewed().len() > 2
    });
    handle.discard().unwrap();
    handle.shutdown();
}

#[test]
fn turning_drafts_off_clears_the_draft_and_none_come_after() {
    let rig = rig("draft-setting");
    rig.install();
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = audio(&[(1_500, Some(1))]);
    rig.record(&id, &speech, speech.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "d1"
    });
    handle.apply_settings(settings()).unwrap();
    assert_eq!(preview_of(&handle), "");
    let more = audio(&[(3_000, Some(1))]);
    rig.record(&id, &more, speech.len() + more.len());
    settle(&rig, &handle, 5);
    let previewed = rig.previewed();
    assert!(
        !previewed.is_empty() && previewed.iter().all(|&(_, n)| n <= speech.len()),
        "none of the speech after: {previewed:?}"
    );
    assert_eq!(preview_of(&handle), "");
    handle.discard().unwrap();
    handle.shutdown();
}

#[test]
fn a_final_chunk_ends_a_draft_in_flight_and_is_shown_at_once() {
    let rig = rig("draft-finals");
    rig.install();
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    *lock(&rig.engines.preview_ms) = 60_000;
    let speech = audio(&[(2_500, Some(1))]);
    rig.record(&id, &speech, speech.len());
    wait_for("a draft in flight", || {
        rig.clock.advance(LIVE_CHECK_MS);
        rig.engines.preview_starts.load(Ordering::SeqCst) == 1
    });
    let started = Instant::now();
    rig.record(&id, &audio(&[(4_000, None)]), speech.len() + 4 * S);
    wait_for("the chunk", || {
        rig.clock.advance(LIVE_CHECK_MS);
        !find(&handle, &id).chunks.is_empty()
    });
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "not after the draft"
    );
    assert_eq!(rig.engines.preview_aborts.load(Ordering::SeqCst), 1);
    assert_eq!(texts(&find(&handle, &id)), ["w1."]);
    assert_eq!(preview_of(&handle), "");
    settle(&rig, &handle, 3);
    assert_eq!(
        rig.engines.preview_starts.load(Ordering::SeqCst),
        1,
        "silence after the chunk makes no draft"
    );
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w1."]);
    assert_eq!(rig.decoded(), [1]);
    handle.shutdown();
}

#[test]
fn a_flush_of_the_recording_starts_its_job_without_the_clock() {
    let rig = rig("draft-flush");
    rig.install();
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = audio(&[(1_500, Some(1))]);
    let started = Instant::now();
    rig.record(&id, &speech, speech.len());
    wait_for("the draft", || preview_of(&handle) == "d1");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    handle.shutdown();
}

#[test]
fn a_draft_of_closed_speech_is_decoded_once_and_not_again_while_silence_comes() {
    let rig = rig("draft-silence");
    rig.install();
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = audio(&[(1_500, Some(1)), (1_000, None)]);
    rig.record(&id, &speech, speech.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "w1."
    });
    // A flush within the push may draft the speech still open; closed, it is decoded in full.
    let open = rig.previewed();
    assert!(
        open.iter()
            .all(|&(id, n)| id == 1 && n < 1_500 * S / 1000 + SPAN_CLOSED as usize),
        "{open:?}"
    );
    assert_eq!(rig.decoded(), [1]);
    let mut total = speech.len();
    for _ in 0..2 {
        let looked = rig.windows().len();
        total += S;
        rig.record(&id, &audio(&[(1_000, None)]), total);
        wait_for("a job over the silence", || {
            rig.clock.advance(LIVE_CHECK_MS);
            rig.windows().len() > looked
        });
        settle(&rig, &handle, 1);
        assert_eq!(rig.decoded(), [1], "no new speech, no new draft");
        assert_eq!(preview_of(&handle), "w1.", "the draft shown stays");
        assert!(find(&handle, &id).chunks.is_empty());
    }
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&d), ["w1."]);
    assert_eq!(
        rig.decoded(),
        [1, 1],
        "the draft and the chunk, never the silent tail"
    );
    assert_eq!(rig.previewed(), open);
    handle.shutdown();
}

fn pairs(handle: &DictationHandle) -> Vec<(String, String)> {
    handle
        .replacements()
        .into_iter()
        .map(|e| (e.heard, e.written))
        .collect()
}

#[test]
fn a_failure_notice_is_an_error() {
    let notice = failure_notice(PASTE_FAILED, "why".into());
    assert_eq!((notice.kind, notice.tone), (NOTICE, Some(Tone::Error)));
    assert_eq!(notice.text, Label::key(PASTE_FAILED));
    assert_eq!(notice.detail, Some(Detail::Text("why".into())));
}

fn troubles(handle: &DictationHandle) -> Vec<(String, Why)> {
    let troubles = handle.snapshot().troubles;
    troubles.into_iter().map(|t| (t.id, t.why)).collect()
}

#[test]
fn a_failure_of_this_run_stays_until_it_is_retried_or_deleted() {
    let rig = rig("troubles");
    rig.install();
    let handle = rig.start();
    assert_eq!(troubles(&handle), [], "none yet");
    *lock(&rig.engines.fail) = Some(4);
    let first = rig.dictate(&handle, &one(4));
    wait_state(&handle, &first, State::Failed);
    let decoder = Why::Decode(Failure::Decoder);
    assert_eq!(troubles(&handle), [(first.clone(), decoder)]);
    wait_for("the notice", || rig.glances.notices() == [FAILED]);
    assert_eq!(
        rig.glances.tones(),
        [None],
        "the attention item marks it, not the notice"
    );
    let second = rig.dictate(&handle, &one(4));
    wait_state(&handle, &second, State::Failed);
    assert_eq!(
        troubles(&handle),
        [(first.clone(), decoder), (second.clone(), decoder)]
    );

    *lock(&rig.engines.fail) = None;
    assert_eq!(handle.retry_failed(false), Ok(2));
    wait_state(&handle, &first, State::Done);
    wait_state(&handle, &second, State::Done);
    assert_eq!(troubles(&handle), [], "decoded: handled");
    assert_eq!(handle.noted_troubles(), Ok(0), "and forgotten");
    assert_eq!(handle.retry_failed(false), Ok(0), "nothing left to retry");

    *lock(&rig.engines.fail) = Some(5);
    let third = rig.dictate(&handle, &one(5));
    wait_state(&handle, &third, State::Failed);
    assert_eq!(troubles(&handle), [(third.clone(), decoder)]);
    handle.delete(&third).unwrap();
    assert_eq!(troubles(&handle), [], "deleted: gone");
    assert_eq!(handle.noted_troubles(), Ok(0), "and forgotten");
    handle.shutdown();
}

mod auto_actions;
mod builtin;
mod continuation;
mod ducking;
mod own_commands;
mod pause;
mod probe;
mod put_back;
mod quiet_stop;
mod review;
mod text_actions;
mod text_model;

#[test]
fn replacements_apply_to_the_next_chunk_and_the_saved_text_stays() {
    let rig = rig("replace-chunks");
    rig.install();
    let handle = rig.start();
    let before = rig.dictate(&handle, &one(1));
    assert_eq!(wait_state(&handle, &before, State::Done).text, "w1.");
    handle.replacement_add("W1", "first").unwrap();
    handle.replacement_add("w2", "second").unwrap();
    assert_eq!(
        pairs(&handle),
        [
            ("W1".into(), "first".into()),
            ("w2".into(), "second".into())
        ]
    );
    assert_eq!(find(&handle, &before).text, "w1.", "saved texts stay");
    let after = rig.dictate(&handle, &one(2));
    let d = wait_state(&handle, &after, State::Done);
    assert_eq!((d.text.as_str(), texts(&d)), ("second.", vec!["second."]));
    assert_eq!(rig.store().load(&after).unwrap().unwrap().text, "second.");
    assert_eq!(rig.outlet.calls()[1..], [Out::Copy("second.".into())]);
    handle.replacement_add("W2", "2nd").unwrap();
    let again = rig.dictate(&handle, &one(2));
    assert_eq!(
        wait_state(&handle, &again, State::Done).text,
        "2nd.",
        "read live"
    );
    let removed = handle.replacement_remove("w2").unwrap().unwrap();
    assert_eq!(
        (removed.heard.as_str(), removed.written.as_str()),
        ("W2", "2nd")
    );
    assert_eq!(handle.replacement_remove("w2"), Ok(None));
    let plain = rig.dictate(&handle, &one(2));
    assert_eq!(wait_state(&handle, &plain, State::Done).text, "w2.");
    handle.shutdown();
}

#[test]
fn a_chunk_whose_words_are_all_removed_leaves_no_chunk() {
    let rig = rig("replace-empty");
    rig.install();
    let handle = rig.start();
    handle.replacement_add("w3.", "").unwrap();
    let id = rig.dictate(&handle, &one(3));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!((d.text.as_str(), d.chunks.len()), ("", 0));
    assert!(d.consumed > 0, "its audio counts as decoded");
    handle.shutdown();
}

#[test]
fn a_draft_comes_out_replaced() {
    let rig = rig("replace-draft");
    rig.install();
    let handle = rig.with_drafts();
    handle.replacement_add("d1", "draft one").unwrap();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = audio(&[(300, None), (1_200, Some(1))]);
    rig.record(&id, &speech, speech.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "draft one"
    });
    handle.discard().unwrap();
    handle.shutdown();
}

#[test]
fn bad_replacements_are_refused_and_the_list_survives_a_restart_or_a_broken_file() {
    let rig = rig("replace-store");
    let handle = rig.start();
    assert_eq!(
        handle.replacement_add(" ", "x"),
        Err(Error::Replacement(EntryError::Empty))
    );
    assert_eq!(
        handle.replacement_add("код", "код"),
        Err(Error::Replacement(EntryError::Same))
    );
    assert!(pairs(&handle).is_empty(), "nothing taken");
    let file = rig.root().join("replacements.json");
    assert!(!file.exists(), "nothing written");
    handle.replacement_add("клод код", "Claude Code").unwrap();
    handle.replacement_add("эм", "").unwrap();
    handle.shutdown();
    let handle = rig.start();
    assert_eq!(
        pairs(&handle),
        [
            ("клод код".into(), "Claude Code".into()),
            ("эм".into(), String::new())
        ]
    );
    handle.shutdown();
    let hand_made = r#"{"version":1,"replacements":[{"heard":" a  b ","written":"x"},
        {"heard":"A B","written":"y"},{"heard":"","written":"z"},{"heard":"q","written":"q"}]}"#;
    fs::write(&file, hand_made).unwrap();
    let handle = rig.start();
    assert_eq!(
        pairs(&handle),
        [("A B".into(), "y".into())],
        "cleaned as added"
    );
    handle.shutdown();
    fs::write(&file, b"not json").unwrap();
    let handle = rig.start();
    assert!(pairs(&handle).is_empty(), "a broken file starts empty");
    assert!(rig.root().join("replacements.json.broken").exists());
    handle.replacement_add("w1", "one").unwrap();
    assert_eq!(
        rig.store().load_replacements().unwrap().replacements.len(),
        1
    );
    handle.shutdown();
}

impl Rig {
    /// Pieces decode and draft to `words` instead of ` w{id}.` / ` d{id}`.
    fn say(&self, words: &[(u32, &'static str)]) {
        lock(&self.engines.words).extend_from_slice(words);
    }

    /// The decodes of these pieces after their first (the draft's) write them so.
    fn decode_again(&self, words: &[(u32, &'static str)]) {
        lock(&self.engines.redecoded).extend_from_slice(words);
    }
}

/// 3 s pieces `ids`, each with 500 ms of silence on both sides, then 2.5 s of silence.
fn pieces(ids: &[u32]) -> Vec<f32> {
    let mut out = Vec::new();
    for &id in ids {
        out.extend(audio(&[(500, None), (3_000, Some(id)), (500, None)]));
    }
    out.extend(audio(&[(2_500, None)]));
    out
}

fn marks(d: &Dictation) -> Vec<Option<Mark>> {
    d.chunks.iter().map(|c| c.mark).collect()
}

#[test]
fn a_new_line_said_between_two_chunks_breaks_the_saved_and_copied_text() {
    let rig = rig("voice-line");
    rig.install();
    rig.say(&[(2, " Новая строка."), (4, " New paragraph!")]);
    let handle = rig.start();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4, 5]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1.\nw3.\n\nw5.");
    assert_eq!(
        marks(&d),
        [
            None,
            Some(Mark::Command(Command::NewLine)),
            None,
            Some(Mark::Command(Command::NewParagraph)),
            None
        ]
    );
    assert_eq!(texts(&d)[1], "Новая строка.", "the recognition stays");
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1.\nw3.\n\nw5.".into())]);
    let saved = rig.store().load(&id).unwrap().unwrap();
    assert_eq!(saved, d);
    assert_eq!(
        saved.joined(),
        d.text,
        "the chunks give the same text again"
    );
    handle.shutdown();
}

fn phrases_of(handle: &DictationHandle) -> Vec<(Command, String)> {
    handle
        .voice_phrases()
        .into_iter()
        .map(|p| (p.command, p.phrase))
        .collect()
}

#[test]
fn a_users_phrase_ends_a_final_chunk_as_its_command_until_it_is_removed() {
    let rig = rig("voice-own");
    rig.install();
    rig.say(&[(2, " Okay, next one please."), (4, " Next one please.")]);
    let handle = rig.start();
    handle
        .voice_phrase_add(Command::NewParagraph, "next one please")
        .unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1. Okay\n\nw3.", "the words before it stay");
    assert_eq!(
        marks(&d),
        [None, None, Some(Mark::Command(Command::NewParagraph)), None]
    );
    let removed = handle
        .voice_phrase_remove(Command::NewParagraph, "Next one, please")
        .unwrap();
    assert_eq!(
        removed.map(|p| p.phrase).as_deref(),
        Some("next one please")
    );
    let id = rig.dictate(&handle, &pieces(&[4, 5]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Next one please. w5.", "written once removed");
    handle.shutdown();
}

#[test]
fn a_users_phrase_with_voice_commands_off_is_written_as_words() {
    let rig = rig("voice-own-off");
    rig.install();
    rig.say(&[(2, " Next one please.")]);
    let handle = rig.start_with(no_voice_commands());
    handle
        .voice_phrase_add(Command::NewLine, "next one please")
        .unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1. Next one please.");
    assert_eq!(marks(&d), [None, None]);
    handle.shutdown();
}

#[test]
fn a_draft_that_ends_with_a_users_phrase_closes_its_chunk_after_the_pause() {
    let rig = rig("voice-own-draft");
    rig.install();
    rig.say(&[(2, " Привет, следующая строчка.")]);
    let handle = rig.with_drafts();
    handle
        .voice_phrase_add(Command::NewLine, "следующая строчка")
        .unwrap();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let first = said_then_paused(2);
    rig.record(&id, &first, first.len());
    wait_for("the cut", || find(&handle, &id).chunks.len() == 2);
    let live = find(&handle, &id);
    assert_eq!(live.state, State::Recording);
    assert_eq!(texts(&live), ["Привет", "следующая строчка."]);
    assert_eq!(marks(&live), [None, Some(Mark::Command(Command::NewLine))]);
    handle.discard().unwrap();
    handle.shutdown();
}

#[test]
fn bad_voice_phrases_are_refused_and_the_list_survives_a_restart_or_a_broken_file() {
    let rig = rig("voice-own-store");
    let handle = rig.start();
    let file = rig.root().join("voice_phrases.json");
    for (command, phrase, error) in [
        (Command::Stop, " ", PhraseError::Empty),
        (Command::Stop, "pause", PhraseError::TooShort),
        (
            Command::Stop,
            "new line",
            PhraseError::Taken(Command::NewLine),
        ),
        (Command::Stop, "stop recording", PhraseError::Twice),
    ] {
        assert_eq!(
            handle.voice_phrase_add(command, phrase),
            Err(Error::VoicePhrase(error)),
            "{phrase}"
        );
    }
    assert!(!file.exists(), "nothing written");
    handle
        .voice_phrase_add(Command::Stop, "that will do")
        .unwrap();
    handle
        .voice_phrase_add(Command::DeleteLast, "убери это")
        .unwrap();
    assert_eq!(
        handle.voice_phrase_add(Command::NewLine, "That will do!"),
        Err(Error::VoicePhrase(PhraseError::Taken(Command::Stop)))
    );
    handle.shutdown();
    let handle = rig.start();
    let saved = [
        (Command::Stop, "that will do".to_string()),
        (Command::DeleteLast, "убери это".to_string()),
    ];
    assert_eq!(phrases_of(&handle), saved, "across a restart");
    handle.shutdown();
    let hand_made = r#"{"version":1,"phrases":[{"command":"stop","phrase":" go  on now "},
        {"command":"new_line","phrase":"GO ON NOW"},{"command":"stop","phrase":"x"},
        {"command":"stop","phrase":"new line"}]}"#;
    fs::write(&file, hand_made).unwrap();
    let handle = rig.start();
    assert_eq!(
        phrases_of(&handle),
        [(Command::Stop, "go on now".to_string())],
        "cleaned and checked as added"
    );
    handle.shutdown();
    fs::write(&file, b"not json").unwrap();
    let handle = rig.start();
    assert!(phrases_of(&handle).is_empty(), "a broken file starts empty");
    assert!(rig.root().join("voice_phrases.json.broken").exists());
    handle
        .voice_phrase_add(Command::Stop, "that will do")
        .unwrap();
    assert_eq!(rig.store().load_voice_phrases().unwrap().len(), 1);
    handle.shutdown();
}

#[test]
fn delete_last_takes_the_previous_chunk_out_of_the_saved_and_pasted_text() {
    let rig = rig("voice-delete");
    rig.install();
    *lock(&rig.outlet.frontmost) = Some(AppId::bundle("com.apple.TextEdit"));
    *lock(&rig.outlet.can_paste) = true;
    rig.say(&[(3, " Удали последнее."), (5, " Scratch that.")]);
    let handle = rig.start();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4, 5]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1.");
    assert_eq!(
        marks(&d),
        [
            None,
            Some(Mark::Deleted),
            Some(Mark::Command(Command::DeleteLast)),
            Some(Mark::Deleted),
            Some(Mark::Command(Command::DeleteLast))
        ]
    );
    assert_eq!(texts(&d)[1], "w2.", "marked, not erased");
    assert_eq!(rig.store().load(&id).unwrap().unwrap(), d);
    rig.clock.advance(PASTE_DELAY_MS);
    handle.apply_settings(settings()).unwrap();
    wait_for("the paste", || rig.outlet.calls().len() == 2);
    assert_eq!(
        rig.outlet.calls(),
        [Out::CopyKeeping("w1.".into()), Out::Paste]
    );
    handle.shutdown();
}

#[test]
fn a_stop_said_while_recording_stops_like_the_button_and_leaves_itself_out() {
    let rig = rig("voice-stop");
    rig.install();
    rig.say(&[(2, " Закончить запись.")]);
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = pieces(&[1, 2, 3]);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(&handle, &id).state != State::Recording
    });
    assert_eq!(handle.stop(), Err(Error::NotRecording));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!((d.text.as_str(), d.chunks.len()), ("w1. w3.", 3));
    assert_eq!(d.duration_ms as usize, speech.len() * 1000 / S);
    assert_eq!(rig.outlet.calls(), [Out::Copy("w1. w3.".into())]);
    assert_eq!(
        lock(&rig.awake.0).last(),
        Some(&false),
        "the recording ended"
    );

    // Said in the part the stop decodes, it only leaves itself out. The hold keeps a live job
    // from reaching the phrase before the stop.
    *lock(&rig.engines.hold) = Some(3);
    let id = rig.dictate(&handle, &pieces(&[3, 2, 4]));
    *lock(&rig.engines.hold) = None;
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w3. w4.");
    assert_eq!(rig.outlet.calls()[1..], [Out::Copy("w3. w4.".into())]);
    handle.shutdown();
}

#[test]
fn a_command_inside_a_longer_chunk_is_words_and_goes_through_replacements() {
    let rig = rig("voice-words");
    rig.install();
    rig.say(&[
        (1, " New line please."),
        (2, " New line."),
        (4, " Стоп запись, ага."),
    ]);
    let handle = rig.start();
    handle.replacement_add("please", "now").unwrap();
    handle.replacement_add("new line", "NL").unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "NL now.\nw3. Стоп запись, ага.");
    assert_eq!(marks(&d)[1], Some(Mark::Command(Command::NewLine)));
    assert_eq!(texts(&d)[1], "New line.", "a command is not replaced");
    handle.shutdown();
}

#[test]
fn a_phrase_that_ends_a_chunk_is_done_after_the_words_before_it() {
    let rig = rig("voice-trailing");
    rig.install();
    rig.say(&[
        (2, " Привет, мир, новая строка."),
        (3, " Ну всё. Новый абзац!"),
    ]);
    let handle = rig.start();
    handle.replacement_add("мир", "world").unwrap();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1. Привет, world\nНу всё.\n\nw4.");
    assert_eq!(
        marks(&d),
        [
            None,
            None,
            Some(Mark::Command(Command::NewLine)),
            None,
            Some(Mark::Command(Command::NewParagraph)),
            None
        ]
    );
    assert_eq!(
        texts(&d)[1..5],
        ["Привет, world", "новая строка.", "Ну всё.", "Новый абзац!"]
    );
    for pair in [(1, 2), (3, 4)] {
        let (words, phrase) = (&d.chunks[pair.0], &d.chunks[pair.1]);
        assert!(words.start < words.end, "{pair:?}");
        assert_eq!(words.end, phrase.start, "{pair:?}: the samples are split");
        assert!(phrase.start < phrase.end, "{pair:?}");
    }
    let saved = rig.store().load(&id).unwrap().unwrap();
    assert_eq!(saved, d);
    assert_eq!(saved.joined(), d.text);
    handle.shutdown();
}

#[test]
fn delete_last_at_the_end_of_a_chunk_takes_the_words_said_before_it_in_that_chunk() {
    let rig = rig("voice-trailing-delete");
    rig.install();
    rig.say(&[(3, " Это лишнее, удали последнее.")]);
    let handle = rig.start();
    let id = rig.dictate(&handle, &pieces(&[1, 2, 3, 4]));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1. w2. w4.");
    assert_eq!(
        marks(&d),
        [
            None,
            None,
            Some(Mark::Deleted),
            Some(Mark::Command(Command::DeleteLast)),
            None
        ]
    );
    assert_eq!(texts(&d)[2], "Это лишнее");
    handle.shutdown();
}

#[test]
fn a_stop_at_the_end_of_a_chunk_stops_and_keeps_the_words_before_it() {
    let rig = rig("voice-trailing-stop");
    rig.install();
    rig.say(&[(2, " Вот и всё, закончить запись.")]);
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = pieces(&[1, 2, 3]);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(&handle, &id).state != State::Recording
    });
    assert_eq!(handle.stop(), Err(Error::NotRecording));
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1. Вот и всё w3.");
    assert_eq!(
        marks(&d),
        [None, None, Some(Mark::Command(Command::Stop)), None]
    );
    handle.shutdown();
}

#[test]
fn a_draft_that_is_a_command_shows_nothing() {
    let rig = rig("voice-draft");
    rig.install();
    rig.say(&[(2, " Новая строка.")]);
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let first = audio(&[(300, None), (1_200, Some(1))]);
    rig.record(&id, &first, first.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "d1"
    });
    // The draft now reaches piece 2, which reads as the whole phrase.
    let second = audio(&[(1_200, Some(2))]);
    rig.record(&id, &second, first.len() + second.len());
    wait_for("the command draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle).is_empty()
    });
    assert!(rig.previewed().iter().any(|p| p.0 == 2));
    let d = find(&handle, &id);
    assert_eq!(
        (d.state, d.text.as_str()),
        (State::Recording, ""),
        "nothing done"
    );
    handle.discard().unwrap();
    handle.shutdown();
}

fn no_voice_commands() -> DictationSettings {
    DictationSettings {
        voice_commands: false,
        ..settings()
    }
}

#[test]
fn with_voice_commands_off_every_phrase_is_written_as_words() {
    let rig = rig("voice-off");
    rig.install();
    rig.say(&[
        (2, " Новая строка."),
        (3, " So, delete that."),
        (4, " Stop recording."),
    ]);
    let handle = rig.start_with(no_voice_commands());
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = pieces(&[1, 2, 3, 4, 5]);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop phrase decoded", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(&handle, &id).chunks.len() >= 4
    });
    assert_eq!(
        find(&handle, &id).state,
        State::Recording,
        "the stop phrase does not stop"
    );
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(
        d.text,
        "w1. Новая строка. So, delete that. Stop recording. w5."
    );
    assert_eq!(marks(&d), [None; 5]);
    handle.shutdown();
}

#[test]
fn with_voice_commands_off_a_draft_of_a_phrase_shows_it() {
    let rig = rig("voice-off-draft");
    rig.install();
    rig.say(&[(2, " Новая строка.")]);
    let handle = rig.start_with(DictationSettings {
        live_draft: true,
        ..no_voice_commands()
    });
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let first = audio(&[(300, None), (1_200, Some(1))]);
    rig.record(&id, &first, first.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "d1"
    });
    let second = audio(&[(1_200, Some(2))]);
    rig.record(&id, &second, first.len() + second.len());
    wait_for("the phrase as a draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle).contains("Новая строка.")
    });
    handle.discard().unwrap();
    handle.shutdown();
}

#[test]
fn turning_voice_commands_off_while_recording_applies_from_the_next_chunk() {
    let rig = rig("voice-switch");
    rig.install();
    rig.say(&[(2, " New line."), (3, " New line.")]);
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    // Piece 4 only follows the phrase, so that the phrase's chunk is decoded while recording.
    let first = pieces(&[1, 2, 4]);
    rig.record(&id, &first, first.len());
    wait_for("the phrase decoded", || {
        rig.clock.advance(LIVE_CHECK_MS);
        find(&handle, &id).chunks.len() >= 2
    });
    handle.apply_settings(no_voice_commands()).unwrap();
    let second = pieces(&[3]);
    rig.record(&id, &second, first.len() + second.len());
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "w1.\nw4. New line.");
    assert_eq!(
        marks(&d),
        [None, Some(Mark::Command(Command::NewLine)), None, None],
        "the chunk before the change stays a command"
    );
    handle.shutdown();
}

/// A phrase piece in silence, shorter than `LIVE_FROM` with its pause: no chunk is final before
/// the stop but by a draft.
fn said_then_paused(id: u32) -> Vec<f32> {
    let parts = audio(&[(100, None), (1_000, Some(id)), (1_800, None)]);
    assert!(parts.len() < LIVE_FROM.unwrap() as usize);
    parts
}

#[test]
fn a_stop_that_ends_a_draft_stops_after_its_pause_without_waiting_for_its_final_chunk() {
    let rig = rig("voice-draft-stop");
    rig.install();
    rig.say(&[(2, " Вот и всё, закончить запись.")]);
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = said_then_paused(2);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || find(&handle, &id).state != State::Recording);
    assert_eq!(handle.stop(), Err(Error::NotRecording), "stopped once");
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Вот и всё");
    assert_eq!(texts(&d), ["Вот и всё", "закончить запись."]);
    assert_eq!(
        marks(&d),
        [None, Some(Mark::Command(Command::Stop))],
        "the final chunk takes the phrase out, once"
    );
    assert_eq!(rig.outlet.calls(), [Out::Copy("Вот и всё".into())]);
    assert!(rig.decoded().iter().all(|&p| p == 2));
    handle.shutdown();
}

#[test]
fn a_stop_phrase_the_draft_heard_leaves_the_text_though_the_final_decode_writes_it_otherwise() {
    let rig = rig("voice-draft-stop-misheard");
    rig.install();
    rig.say(&[(2, " Вот и всё, закончить запись.")]);
    rig.decode_again(&[(2, " Вот и всё, закончить запиши.")]);
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = said_then_paused(2);
    rig.record(&id, &speech, speech.len());
    wait_for("the stop", || find(&handle, &id).state != State::Recording);
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Вот и всё");
    assert_eq!(texts(&d), ["Вот и всё", "закончить запиши."]);
    assert_eq!(marks(&d), [None, Some(Mark::Command(Command::Stop))]);
    assert_eq!(rig.outlet.calls(), [Out::Copy("Вот и всё".into())]);
    handle.shutdown();
}

#[test]
fn a_stop_by_the_button_keeps_a_last_sentence_that_only_looks_like_a_stop_phrase() {
    let rig = rig("voice-button-stop-near-phrase");
    rig.install();
    rig.say(&[(2, " Вот и всё, закончить запиши.")]);
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let speech = said_then_paused(2);
    rig.record(&id, &speech, speech.len());
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Вот и всё, закончить запиши.");
    assert_eq!(marks(&d), [None]);
    handle.shutdown();
}

#[test]
fn another_command_that_ends_a_draft_closes_its_chunk_after_its_pause_and_is_done_once() {
    let rig = rig("voice-draft-line");
    rig.install();
    rig.say(&[(2, " Привет, новая строка.")]);
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let first = said_then_paused(2);
    rig.record(&id, &first, first.len());
    wait_for("the cut", || find(&handle, &id).chunks.len() == 2);
    let live = find(&handle, &id);
    assert_eq!(live.state, State::Recording);
    assert_eq!(texts(&live), ["Привет", "новая строка."]);
    assert_eq!(marks(&live), [None, Some(Mark::Command(Command::NewLine))]);
    let second = audio(&[(1_000, Some(1)), (1_000, None)]);
    let total = first.len() + second.len();
    rig.record(&id, &second, total);
    wait_for("a draft of the words after it", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "w1."
    });
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Привет\nw1.");
    assert_eq!(
        marks(&d),
        [None, Some(Mark::Command(Command::NewLine)), None],
        "the cut chunk is not done again"
    );
    assert_eq!(d.consumed as usize, total);
    handle.shutdown();
}

#[test]
fn a_stop_in_a_draft_before_a_pause_too_short_for_it_never_fires_when_speech_goes_on() {
    let rig = rig("voice-draft-goes-on");
    rig.install();
    rig.say(&[
        (2, " Закончить запись."),
        (3, " Закончить запись, мы сможем завтра."),
    ]);
    let handle = rig.with_drafts();
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    // Every draft of piece 2 ends in its phrase, with at most 250 ms of pause after it.
    let pause = COMMAND_SILENCE as usize * 1000 / S - 50;
    let first = audio(&[(300, None), (1_200, Some(2)), (pause, None)]);
    rig.record(&id, &first, first.len());
    wait_for("a draft of the phrase", || {
        rig.clock.advance(LIVE_CHECK_MS);
        rig.previewed().iter().any(|p| p.0 == 2) || rig.decoded().contains(&2)
    });
    settle(&rig, &handle, 2);
    assert_eq!(find(&handle, &id).state, State::Recording, "nothing yet");
    let second = audio(&[(1_200, Some(3)), (1_000, None)]);
    rig.record(&id, &second, first.len() + second.len());
    wait_for("the draft of all of it", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == "Закончить запись, мы сможем завтра."
    });
    let live = find(&handle, &id);
    assert_eq!((live.state, live.chunks.len()), (State::Recording, 0));
    handle.stop().unwrap();
    let d = wait_state(&handle, &id, State::Done);
    assert_eq!(d.text, "Закончить запись, мы сможем завтра.");
    assert_eq!(marks(&d), [None]);
    handle.shutdown();
}

/// Records `said_then_paused(2)` with `words` for piece 2, waits for its draft `shown`, then
/// for the draft of piece 3 after it, which comes after any job the first draft led to; the
/// dictation as it is then.
fn no_command_from(
    name: &str,
    settings: DictationSettings,
    words: &'static str,
    shown: &str,
) -> Dictation {
    let rig = rig(name);
    rig.install();
    rig.say(&[(2, words)]);
    let handle = rig.start_with(DictationSettings {
        live_draft: true,
        ..settings
    });
    let id = handle.start_recording().unwrap();
    wait_for("the preload", || rig.loads() == 1);
    let first = said_then_paused(2);
    rig.record(&id, &first, first.len());
    wait_for("the draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        preview_of(&handle) == shown
    });
    let second = audio(&[(1_000, Some(3)), (1_000, None)]);
    rig.record(&id, &second, first.len() + second.len());
    wait_for("the next draft", || {
        rig.clock.advance(LIVE_CHECK_MS);
        rig.previewed().iter().any(|p| p.0 == 3) || rig.decoded().contains(&3)
    });
    settle(&rig, &handle, 1);
    let d = find(&handle, &id);
    handle.discard().unwrap();
    handle.shutdown();
    d
}

#[test]
fn with_voice_commands_off_a_draft_never_does_a_command() {
    for (words, shown) in [
        (" Stop recording.", "Stop recording."),
        (" Ну всё, новая строка.", "Ну всё, новая строка."),
    ] {
        let d = no_command_from("voice-draft-off", no_voice_commands(), words, shown);
        assert_eq!((d.state, d.chunks.len()), (State::Recording, 0), "{words}");
    }
}

#[test]
fn a_phrase_in_the_middle_of_a_draft_does_nothing() {
    for (words, shown) in [
        (" Стоп запись, ага.", "Стоп запись, ага."),
        (" New line please.", "New line please."),
    ] {
        let d = no_command_from("voice-draft-middle", settings(), words, shown);
        assert_eq!((d.state, d.chunks.len()), (State::Recording, 0), "{words}");
    }
}

#[test]
fn a_draft_does_its_command_from_the_pause_on_in_any_language_case_and_punctuation() {
    let short = COMMAND_SILENCE - 1;
    for (text, want) in [
        ("Закінчити запис.", Some(Command::Stop)),
        ("ну все, ЗУПИНИ ЗАПИС!", Some(Command::Stop)),
        ("That's it, Stop Recording…", Some(Command::Stop)),
        ("«Новий рядок»", Some(Command::NewLine)),
        ("Hello, NEW PARAGRAPH.", Some(Command::NewParagraph)),
        ("Це зайве — видали останнє", Some(Command::DeleteLast)),
        ("Stop recording, please.", None),
        ("Новий рядок тут", None),
        ("", None),
        ("Okay, THAT will do.", Some(Command::Stop)),
        ("that will do it", None),
    ] {
        let own = [UserPhrase {
            command: Command::Stop,
            phrase: "that will do".into(),
        }];
        let said = command(text, true, &own, &[]);
        assert_eq!(
            said_now(said, COMMAND_SILENCE),
            want.map(Does::Command),
            "{text:?}"
        );
        assert_eq!(
            said_now(said, u32::MAX),
            want.map(Does::Command),
            "{text:?}"
        );
        assert_eq!(said_now(said, short), None, "{text:?}: a sample short");
        assert_eq!(said_now(said, 0), None, "{text:?}");
        assert_eq!(
            said_now(command(text, false, &own, &[]), u32::MAX),
            None,
            "{text:?}: off"
        );
    }
    assert_eq!(COMMAND_SILENCE, 300 * SAMPLE_RATE / 1000);
}
