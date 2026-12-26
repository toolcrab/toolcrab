//! The fakes the tests of this service and of the feature over it share: a set of two small
//! files, a clock, the sounds and the sources.

use std::sync::atomic::{AtomicU64, AtomicUsize};

use toolcrab_speech::capture::Format;
use toolcrab_speech::cue::Cue;
use toolcrab_speech::playback::{Output, PlaySignals};

pub use toolcrab_fetch::testing::{FakeFetch, Step};
use toolcrab_tts::fake::{FakeEngine, RealClock};

use super::*;

/// A set of two small files.
pub static SET: ModelSet = ModelSet {
    id: "test-voice",
    model: File {
        name: "voice.gguf",
        bytes: 3,
        sha256: "",
        url: "",
    },
    codec: File {
        name: "codec.gguf",
        bytes: 2,
        sha256: "",
        url: "",
    },
};

/// Wall time that stands still.
pub struct Still;

impl Clock for Still {
    fn now_ms(&self) -> u64 {
        0
    }
}

/// Waits up to five seconds for `done`.
pub fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A fresh folder for one test.
pub fn folder(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("toolcrab-read-aloud-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn install(dir: &Path) {
    for file in SET.files() {
        std::fs::write(dir.join(file.name), vec![0; file.bytes as usize]).unwrap();
    }
}

/// The parts of a test: `helper` false is a missing helper.
pub fn deps(
    dir: &Path,
    helper: bool,
    fetch: Arc<FakeFetch>,
    budget: Option<Arc<Budget>>,
) -> Deps<FakeEngine> {
    Deps {
        dir: dir.to_path_buf(),
        set: &SET,
        fetch,
        engine: Box::new(move || {
            if helper {
                Ok(FakeEngine::new(Arc::new(RealClock)))
            } else {
                Err(Error::HelperMissing("/app/toolcrab-tts".into()))
            }
        }),
        clock: Arc::new(Still),
        budget,
        steps: 1,
        max_chars: MAX_READ_CHARS,
        arbiter: Arbiter::default(),
        sounds: Arc::new(FakeSounds::default()),
        sources: Arc::new(FakeSources::default()),
        pause_limit: PAUSE_LIMIT,
        moved: Arc::new(|| {}),
        ducking: Ducking::default(),
    }
}

/// A test's step, run once on the thread that reaches it.
pub type Hook = Mutex<Option<Box<dyn FnOnce() + Send>>>;

fn run_hook(hook: &Hook) {
    let step = lock(hook).take();
    if let Some(step) = step {
        step();
    }
}

/// The cues and notices asked for, and outputs that take every sample at once and count it, or
/// none while `hold` is set.
#[derive(Default)]
pub struct FakeSounds {
    /// Runs at the next `output`, before it opens.
    pub on_output: Hook,
    pub cues: Mutex<Vec<Cue>>,
    pub notices: Mutex<Vec<ReadError>>,
    /// Also gets each notice.
    pub tell: Option<Tell>,
    /// Outputs opened so far.
    pub opened: AtomicUsize,
    /// Outputs started and not stopped.
    pub running: Arc<AtomicUsize>,
    /// Samples the outputs took.
    pub heard: Arc<AtomicU64>,
    pub no_device: AtomicBool,
    pub hold: Arc<AtomicBool>,
    /// The most samples the outputs take from now on; `None`: no limit.
    pub budget: Arc<Mutex<Option<u64>>>,
    /// The outputs fail to start from now on.
    pub fail_start: Arc<AtomicBool>,
}

impl FakeSounds {
    pub fn cues(&self) -> Vec<Cue> {
        lock(&self.cues).clone()
    }

    pub fn notices(&self) -> Vec<ReadError> {
        lock(&self.notices).clone()
    }
}

impl Sounds for FakeSounds {
    fn output(&self) -> Result<Box<dyn Output>, String> {
        run_hook(&self.on_output);
        if self.no_device.load(Ordering::SeqCst) {
            return Err("no output device".into());
        }
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Drain {
            running: self.running.clone(),
            heard: self.heard.clone(),
            hold: self.hold.clone(),
            budget: self.budget.clone(),
            fail_start: self.fail_start.clone(),
            thread: None,
        }))
    }

    fn cue(&self, cue: Cue) {
        lock(&self.cues).push(cue);
    }

    fn notice(&self, error: &ReadError) {
        lock(&self.notices).push(error.clone());
        if let Some(tell) = &self.tell {
            tell(error.clone());
        }
    }
}

/// An output whose thread takes what the ring holds as soon as it is there.
struct Drain {
    running: Arc<AtomicUsize>,
    heard: Arc<AtomicU64>,
    hold: Arc<AtomicBool>,
    budget: Arc<Mutex<Option<u64>>>,
    fail_start: Arc<AtomicBool>,
    thread: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

impl Output for Drain {
    fn format(&self) -> Format {
        Format {
            rate: toolcrab_tts::SAMPLE_RATE,
            channels: 1,
        }
    }

    fn start(
        &mut self,
        mut ring: rtrb::Consumer<f32>,
        signals: Arc<PlaySignals>,
    ) -> toolcrab_speech::engine::Result<()> {
        if self.fail_start.load(Ordering::SeqCst) {
            return Err("the device is gone".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, heard, hold) = (stop.clone(), self.heard.clone(), self.hold.clone());
        let budget = self.budget.clone();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                let mut n = if hold.load(Ordering::SeqCst) {
                    0
                } else {
                    ring.slots()
                };
                // Held until `heard` counts the take, so a new budget starts from a settled count.
                let mut limit = lock(&budget);
                if let Some(left) = limit.as_mut() {
                    n = n.min(*left as usize);
                    *left -= n as u64;
                }
                if let Ok(chunk) = ring.read_chunk(n) {
                    chunk.commit_all();
                }
                signals.played.fetch_add(n as u64, Ordering::SeqCst);
                heard.fetch_add(n as u64, Ordering::SeqCst);
                drop(limit);
                std::thread::park_timeout(Duration::from_millis(1));
            }
        });
        self.running.fetch_add(1, Ordering::SeqCst);
        self.thread = Some((stop, thread));
        Ok(())
    }

    fn stop(&mut self) {
        if let Some((stop, thread)) = self.thread.take() {
            stop.store(true, Ordering::SeqCst);
            thread.thread().unpark();
            let _ = thread.join();
            self.running.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// A clipboard and a selection that hold what a test puts there, and count their reads.
pub struct FakeSources {
    pub clipboard: Mutex<Result<Found, String>>,
    pub selection: Mutex<Result<Found, String>>,
    pub clipboard_reads: AtomicUsize,
    /// Runs at the next read of either, before it reads.
    pub on_read: Hook,
}

impl Default for FakeSources {
    fn default() -> Self {
        Self {
            clipboard: Mutex::new(Ok(Found::Nothing)),
            selection: Mutex::new(Ok(Found::Nothing)),
            clipboard_reads: AtomicUsize::new(0),
            on_read: Hook::default(),
        }
    }
}

impl FakeSources {
    pub fn copy(&self, text: &str) {
        *lock(&self.clipboard) = Ok(Found::Text(text.into(), Vec::new()));
    }
}

impl Sources for FakeSources {
    fn clipboard(&self) -> Result<Found, String> {
        run_hook(&self.on_read);
        self.clipboard_reads.fetch_add(1, Ordering::SeqCst);
        lock(&self.clipboard).clone()
    }

    fn selection(&self) -> Result<Found, String> {
        run_hook(&self.on_read);
        lock(&self.selection).clone()
    }
}
