//! The runtime against fakes: a hand-moved clock, a capture the test feeds, an output the test
//! drains, engines that read a piece number from the audio, a fetch that writes sparse model
//! files, and recording sinks. For the tests here and (feature `test-support`) of other crates.

use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use rtrb::{Consumer, Producer};
use toolcrab_core::notice::{Detail, Glance};
use toolcrab_core::testing::TempDir;
use toolcrab_fetch::testing::install as install_file;
use toolcrab_platform::AppId;
use toolcrab_speech::capture::{Format, Signals};
use toolcrab_speech::engine::{Detected, Detection, Segment};
use toolcrab_speech::models::{Model, SMALL_Q5};
use toolcrab_speech::playback::PlaySignals;
use toolcrab_speech::wav::WavSink;
use toolcrab_speech::{Span, engine};
use toolcrab_text_service::holder::Holder;

use super::dictation::ChunkSource;
use super::outlet::FakeOutlet;
use super::*;

/// 2026-11-25 14:22:33.250 UTC.
const T0: u64 = 1_795_616_553_250;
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
pub struct FakeMic {
    ring: Arc<Mutex<Option<Producer<f32>>>>,
    no_device: Arc<AtomicBool>,
    /// Runs at the next start of a capture, which then fails.
    broken_start: Arc<Mutex<Option<Hook>>>,
}

type Hook = Box<dyn FnOnce() + Send>;

impl FakeMic {
    /// Pushes `samples`, waiting for the writer to make room. What fits in the ring arrives in
    /// one piece, so the writer flushes it at once: a draft is never asked part way through a
    /// push, where the rest of it would end that draft (the final chunks it makes due) on a
    /// slow machine only.
    pub fn push(&self, samples: &[f32]) {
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
        if let Some(hook) = lock(&self.0.broken_start).take() {
            hook();
            return Err("the capture does not start".into());
        }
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
pub fn one(id: u32) -> Vec<f32> {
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
    /// A held fetch hears no cancel while set, as a read that hangs in a stalled network.
    deaf: AtomicBool,
    /// Fetches that a cancel ended.
    stopped: AtomicUsize,
    fail: Mutex<Option<DownloadError>>,
}

struct FakeFetch(Arc<FetchState>);

/// Writes `model`'s file with its catalog size, sparse: it takes no disk space on any OS.
pub fn install(dir: &Path, model: &Model) {
    install_file(dir, model.file, model.bytes);
}

impl Fetch for FakeFetch {
    fn fetch(
        &self,
        file: &toolcrab_fetch::File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError> {
        let id = models::MODELS
            .iter()
            .chain([&VAD])
            .map(|m| (m.file, m.id))
            .chain(
                crate::text_model::TEXT_MODELS
                    .iter()
                    .map(|t| (t.file.file, t.file.id)),
            )
            .find(|(name, _)| *name == file.name)
            .map_or("unknown", |(_, id)| id);
        lock(&self.0.fetched).push(id);
        progress(0, file.bytes);
        while self.0.hold.load(Ordering::SeqCst) {
            if cancel.load(Ordering::Relaxed) && !self.0.deaf.load(Ordering::SeqCst) {
                self.0.stopped.fetch_add(1, Ordering::SeqCst);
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

    /// The text keys of the notices, in order, each with that of its detail.
    fn detailed(&self) -> Vec<(&'static str, Option<&'static str>)> {
        let key = |label: &Label| match label {
            Label::Key { key, .. } => Some(*key),
            _ => None,
        };
        lock(&self.0)
            .iter()
            .filter_map(|glance| match glance {
                Glance::Notice(notice) => {
                    let detail = match &notice.detail {
                        Some(Detail::Text(label)) => key(label),
                        _ => None,
                    };
                    Some((key(&notice.text)?, detail))
                }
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

/// Every hold and release, and how many checks came.
#[derive(Clone, Default)]
struct FakeAwake(Arc<Mutex<Vec<bool>>>, Arc<AtomicUsize>);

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

    fn check(&self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

pub struct Rig {
    dir: TempDir,
    clock: Arc<FakeClock>,
    pub mic: FakeMic,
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
    pub rewrite: Arc<rewrite::fake::Script>,
    pub(crate) text: Arc<Holder<toolcrab_llm::fake::FakeEngine>>,
    /// The text model service over `text`, the same one at every start, as the app's.
    text_service: TextService,
}

pub fn rig(name: &str) -> Rig {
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

pub fn settings() -> DictationSettings {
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

    pub fn store(&self) -> Store {
        Store::new(self.root())
    }

    pub fn install(&self) {
        install(&self.models(), settings().model());
        install(&self.models(), &VAD);
    }

    /// Downloads started now wait at their first byte until this is called with `false`.
    pub fn hold_downloads(&self, hold: bool) {
        self.fetch.hold.store(hold, Ordering::SeqCst);
    }

    /// The held downloads that a cancel has ended so far; such a one writes nothing any more.
    pub fn stopped_downloads(&self) -> usize {
        self.fetch.stopped.load(Ordering::SeqCst)
    }

    /// While this is set, each copy and paste fails.
    pub fn failing_outlet(&self) -> Arc<Mutex<bool>> {
        self.outlet.failing.clone()
    }

    /// The next file fetched, or the one held, fails with `error`.
    pub fn fail_download(&self, error: DownloadError) {
        *lock(&self.fetch.fail) = Some(error);
    }

    fn start_with(&self, settings: DictationSettings) -> DictationHandle {
        let handle = DictationHandle::start(self.deps(), settings).unwrap();
        wait_for("the load", || handle.snapshot().loaded);
        handle
    }

    /// The fakes as the service's parts, the text service started as the Text module starts it
    /// before dictation.
    pub fn deps(&self) -> Deps {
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
    pub fn choose_text(&self, kind: ModelKind, keep: Keep) {
        self.text_service.configure(kind, keep);
    }

    /// Writes the text model's file as `install` writes a speech model's.
    pub fn install_text(&self, kind: ModelKind) {
        let file = crate::text_model::text_model(kind).file;
        let dir = self.models().join(crate::text_model::TEXT_DIR);
        install_file(&dir, file.file, file.bytes);
    }

    /// Brings the chosen text model, its file there, into memory as an answer does.
    pub fn load_text(&self) {
        let reply = toolcrab_llm::fake::Reply::text("fine");
        self.text.engine().reply(reply);
        let (options, go_on) = (toolcrab_llm::Options::default(), AtomicBool::new(false));
        self.text
            .run("sys", "user", &options, &mut |_| {}, &go_on)
            .unwrap();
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

pub fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

fn write_wav(path: &Path, samples: &[f32]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut sink = WavSink::create(path).unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
}

pub fn saved(store: &Store, id: &str, state: State, wav: Option<&[f32]>) -> Dictation {
    let started_at = store::parse_id(id).unwrap();
    let mut d = dictation::start(&[], id.into(), started_at, None).unwrap();
    if state != State::Recording {
        d.stop(6_000, Some(Waiting::NoModel)).unwrap();
    }
    if matches!(state, State::Transcribing | State::Done) {
        d.take(SMALL_Q5).unwrap();
    }
    if state == State::Done {
        d.append(chunk(0, 10, "Kept.")).unwrap();
        d.done(0).unwrap();
    }
    store.save(&d).unwrap();
    if let Some(samples) = wav {
        write_wav(&store.audio_path(id).unwrap(), samples);
    }
    d
}

pub fn chunk(start: u32, end: u32, text: &str) -> Chunk {
    Chunk {
        start,
        end,
        lang: "en".into(),
        p: Some(0.5),
        source: ChunkSource::Detected,
        text: text.into(),
        dropped_stock: false,
        decode_ms: 10,
        mark: None,
    }
}

pub(crate) fn recording(id: &str) -> Dictation {
    dictation::start(
        &[],
        id.into(),
        1_000,
        Some(AppId::bundle("com.apple.TextEdit")),
    )
    .unwrap()
}

pub fn in_state(state: State) -> Dictation {
    let mut d = recording("20261125T142233-7f3a");
    match state {
        State::Recording => {}
        State::Pending => d.stop(5_000, None).unwrap(),
        State::Transcribing => {
            d.stop(5_000, None).unwrap();
            d.take("turbo-q5_0").unwrap();
        }
        State::Done => {
            d.stop(5_000, None).unwrap();
            d.take("turbo-q5_0").unwrap();
            d.done(0).unwrap();
        }
        State::Failed => {
            d.stop(5_000, None).unwrap();
            d.take("turbo-q5_0").unwrap();
            d.fail("boom".into(), Failure::Decoder).unwrap();
        }
    }
    d
}

#[cfg(test)]
mod tests;
