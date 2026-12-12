use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use toolcrab_speech::capture::Format;
use toolcrab_speech::cue::Cue;
use toolcrab_speech::playback::{Output, PlaySignals};

use toolcrab_fetch::set::FailureCause;
use toolcrab_tts::Unit;
use toolcrab_tts::fake::{FakeEngine, RealClock};

use super::*;

/// A set of two small files.
pub(crate) static SET: ModelSet = ModelSet {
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

/// How a fetch of the fake ends.
pub(crate) enum Step {
    /// Writes the file with its size.
    Install,
    Fail(DownloadError),
    /// Reports half the file, then waits for a `Step` on this channel; a cancel ends it.
    Wait(Receiver<Step>),
    /// Reports half the file, then waits for this channel as a stalled read does, deaf to a
    /// cancel; then ends as cancelled.
    Stall(Receiver<()>),
}

/// Puts each file as its next `Step` says; `Install` once none is left.
#[derive(Default)]
pub(crate) struct FakeFetch(pub(crate) Mutex<Vec<Step>>);

impl Fetch for FakeFetch {
    fn fetch(
        &self,
        file: &File,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, DownloadError> {
        let mut step = lock(&self.0).pop().unwrap_or(Step::Install);
        loop {
            match step {
                Step::Install => {
                    std::fs::create_dir_all(dir).map_err(DownloadError::Disk)?;
                    let path = dir.join(file.name);
                    std::fs::write(&path, vec![0; file.bytes as usize])
                        .map_err(DownloadError::Disk)?;
                    progress(file.bytes, file.bytes);
                    return Ok(path);
                }
                Step::Fail(error) => return Err(error),
                Step::Stall(ref free) => {
                    progress(file.bytes / 2, file.bytes);
                    let _ = free.recv();
                    return Err(DownloadError::Cancelled);
                }
                Step::Wait(ref next) => {
                    progress(file.bytes / 2, file.bytes);
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(DownloadError::Cancelled);
                        }
                        if let Ok(then) = next.recv_timeout(Duration::from_millis(1)) {
                            step = then;
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// Wall time that stands still.
pub(crate) struct Still;

impl Clock for Still {
    fn now_ms(&self) -> u64 {
        0
    }
}

/// Waits up to five seconds for `done`.
pub(crate) fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A fresh folder for one test.
pub(crate) fn folder(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("toolcrab-read-aloud-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(crate) fn install(dir: &Path) {
    for file in SET.files() {
        std::fs::write(dir.join(file.name), vec![0; file.bytes as usize]).unwrap();
    }
}

/// The parts of a test: `helper` false is a missing helper.
pub(crate) fn deps(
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
pub(crate) type Hook = Mutex<Option<Box<dyn FnOnce() + Send>>>;

fn run_hook(hook: &Hook) {
    let step = lock(hook).take();
    if let Some(step) = step {
        step();
    }
}

/// The cues and notices asked for, and outputs that take every sample at once and count it, or
/// none while `hold` is set.
#[derive(Default)]
pub(crate) struct FakeSounds {
    /// Runs at the next `output`, before it opens.
    pub(crate) on_output: Hook,
    pub(crate) cues: Mutex<Vec<Cue>>,
    pub(crate) notices: Mutex<Vec<ReadError>>,
    /// Outputs opened so far.
    pub(crate) opened: AtomicUsize,
    /// Outputs started and not stopped.
    pub(crate) running: Arc<AtomicUsize>,
    /// Samples the outputs took.
    pub(crate) heard: Arc<AtomicU64>,
    pub(crate) no_device: AtomicBool,
    pub(crate) hold: Arc<AtomicBool>,
    /// The most samples the outputs take from now on; `None`: no limit.
    pub(crate) budget: Arc<Mutex<Option<u64>>>,
    /// The outputs fail to start from now on.
    pub(crate) fail_start: Arc<AtomicBool>,
}

impl FakeSounds {
    pub(crate) fn cues(&self) -> Vec<Cue> {
        lock(&self.cues).clone()
    }

    pub(crate) fn notices(&self) -> Vec<ReadError> {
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
pub(crate) struct FakeSources {
    pub(crate) clipboard: Mutex<Result<Found, String>>,
    pub(crate) selection: Mutex<Result<Found, String>>,
    pub(crate) clipboard_reads: AtomicUsize,
    /// Runs at the next read of either, before it reads.
    pub(crate) on_read: Hook,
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
    pub(crate) fn copy(&self, text: &str) {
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

struct Rig {
    dir: PathBuf,
    fetch: Arc<FakeFetch>,
    budget: Arc<Budget>,
    model: Arc<VoiceModel<FakeEngine>>,
    published: Arc<Mutex<Vec<Status>>>,
}

impl Rig {
    fn new(name: &str, files: bool, helper: bool) -> Self {
        let dir = folder(name);
        if files {
            install(&dir);
        }
        Self::in_dir(dir, helper)
    }

    /// A rig over `dir` as it is, which it removes when dropped.
    fn in_dir(dir: PathBuf, helper: bool) -> Self {
        let rig = Self::starting(dir, helper);
        rig.wait_for("the start", |state| {
            *state != State::Unready(Reason::Starting)
        });
        rig
    }

    /// `in_dir`, without waiting for the start's look.
    fn starting(dir: PathBuf, helper: bool) -> Self {
        let fetch = Arc::new(FakeFetch::default());
        let budget = Arc::new(Budget::new(1_000));
        let published = Arc::new(Mutex::new(Vec::new()));
        let seen = published.clone();
        let model = start(
            deps(&dir, helper, fetch.clone(), Some(budget.clone())),
            Keep::FiveMinutes,
            Arc::new(move |status| lock(&seen).push(status)),
        )
        .unwrap();
        Self {
            dir,
            fetch,
            budget,
            model,
            published,
        }
    }

    fn state(&self) -> State {
        self.model.status().state
    }

    fn wait_for(&self, what: &str, done: impl Fn(&State) -> bool) {
        until(what, || done(&self.state()));
    }

    fn last_published(&self) -> State {
        self.last_status().state
    }

    fn last_status(&self) -> Status {
        lock(&self.published).last().unwrap().clone()
    }

    fn delete_failure(&self) -> Option<DeleteFailure> {
        self.model.status().delete_failure
    }

    fn published_count(&self) -> usize {
        lock(&self.published).len()
    }

    /// Waits until more than `count` statuses were published.
    fn wait_for_publish_after(&self, count: usize, what: &str) {
        until(what, || self.published_count() > count);
    }

    /// A pause in the download: the sender of its next step.
    fn pause(&self) -> Sender<Step> {
        let (send, receive) = channel();
        lock(&self.fetch.0).push(Step::Wait(receive));
        send
    }

    /// Loads the model by speaking one unit.
    fn speak(&self) {
        let holder = self.model.holder().unwrap();
        let unit = Unit::new(
            "Hallo.",
            toolcrab_tts::Voice {
                path: "de.rvq".into(),
                text: "Ja.".into(),
            },
        );
        toolcrab_tts::speak(&holder, &unit, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn it_says_it_starts_then_that_no_model_is_there_and_names_the_set() {
    let rig = Rig::new("no-model", false, true);
    let published = lock(&rig.published).clone();
    assert_eq!(published[0].state, State::Unready(Reason::Starting));
    assert_eq!(rig.state(), State::Unready(Reason::NoModel));
    assert_eq!(rig.last_published(), State::Unready(Reason::NoModel));
    let status = rig.model.status();
    assert_eq!(
        (status.set.id, status.model),
        ("test-voice", ModelState::Missing)
    );
}

#[test]
fn a_model_on_disk_is_ready_and_loads_into_the_shared_budget() {
    let rig = Rig::new("ready", true, true);
    assert_eq!(rig.state(), State::Ready);
    assert_eq!(rig.budget.in_use(), 0, "nothing loads by itself");
    rig.speak();
    assert_eq!(
        rig.budget.in_use(),
        5,
        "both files, counted in the app's budget"
    );
    assert_eq!(rig.model.holder().unwrap().loader().0.loads(), 1);
}

#[test]
fn half_a_set_on_disk_is_no_model() {
    let dir = folder("half");
    install(&dir);
    std::fs::write(dir.join(SET.codec.name), [0]).unwrap();
    let model = start(
        deps(&dir, true, Arc::default(), None),
        Keep::FiveMinutes,
        Arc::new(|_| {}),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.status().state == State::Unready(Reason::Starting) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(model.status().state, State::Unready(Reason::NoModel));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_missing_helper_is_its_own_reason_before_the_model_and_starts_no_holder() {
    for files in [false, true] {
        let rig = Rig::new(&format!("no-helper-{files}"), files, false);
        assert_eq!(
            rig.state(),
            State::Unready(Reason::HelperMissing("/app/toolcrab-tts".into())),
            "files there: {files}"
        );
        assert!(rig.model.holder().is_none());
        let expected = if files {
            ModelState::Ready
        } else {
            ModelState::Missing
        };
        assert_eq!(
            rig.model.status().model,
            expected,
            "the block still shows the files"
        );
    }
}

#[test]
fn a_download_shows_its_progress_then_the_model_is_ready() {
    let rig = Rig::new("download", false, true);
    let next = rig.pause();
    rig.model.download().unwrap();
    rig.wait_for("the progress", |state| {
        *state == State::Unready(Reason::Downloading { done: 1, total: 5 })
    });
    assert_eq!(
        rig.last_published(),
        rig.state(),
        "each change is published"
    );
    rig.model.download().unwrap();
    next.send(Step::Install).unwrap();
    rig.wait_for("the end", |state| *state == State::Ready);
    assert!(set::present(&rig.dir, &SET.files()));
    rig.speak();
    assert_eq!(rig.budget.in_use(), 5, "the holder got the files");
}

#[test]
fn a_failed_download_says_why_and_a_new_one_clears_it() {
    let rig = Rig::new("failed", false, true);
    lock(&rig.fetch.0).push(Step::Fail(DownloadError::Http(503)));
    rig.model.download().unwrap();
    rig.wait_for("the failure", |state| {
        matches!(state, State::Unready(Reason::DownloadFailed(_)))
    });
    let State::Unready(Reason::DownloadFailed(why)) = rig.state() else {
        unreachable!()
    };
    assert_eq!(why.cause, FailureCause::Server(503));
    rig.model.download().unwrap();
    rig.wait_for("the retry", |state| *state == State::Ready);
}

#[test]
fn a_cancelled_download_leaves_no_model_and_no_failure() {
    let rig = Rig::new("cancel", false, true);
    let _next = rig.pause();
    rig.model.download().unwrap();
    rig.wait_for("the progress", |state| {
        matches!(state, State::Unready(Reason::Downloading { .. }))
    });
    rig.model.cancel();
    let cancelled = rig.published_count();
    assert_eq!(rig.state(), State::Unready(Reason::NoModel), "at once");
    rig.wait_for_publish_after(cancelled, "the thread's end");
    assert_eq!(
        rig.state(),
        State::Unready(Reason::NoModel),
        "after its end too"
    );
    assert_eq!(rig.model.status().model, ModelState::Missing, "no failure");
}

#[test]
fn deletion_is_refused_while_the_model_downloads() {
    let rig = Rig::new("delete-downloading", false, true);
    let next = rig.pause();
    rig.model.download().unwrap();
    rig.wait_for("the progress", |state| {
        matches!(state, State::Unready(Reason::Downloading { .. }))
    });
    assert_eq!(rig.model.delete(), Err(DOWNLOADING.into()));
    next.send(Step::Install).unwrap();
    rig.wait_for("the end", |state| *state == State::Ready);
    assert!(set::present(&rig.dir, &SET.files()), "nothing removed");
}

#[test]
fn deletion_takes_the_model_out_of_memory_before_its_files_go() {
    let rig = Rig::new("delete", true, true);
    rig.speak();
    let holder = rig.model.holder().unwrap();
    let model_file = rig.dir.join(SET.model.name);
    let file_there_at_unload = Arc::new(Mutex::new(None));
    let seen = file_there_at_unload.clone();
    let watched = Arc::downgrade(&holder);
    holder.on_change(Box::new(move || {
        if let Some(holder) = watched.upgrade()
            && holder.state().loaded.is_none()
        {
            *lock(&seen) = Some(model_file.exists());
        }
    }));
    rig.model.delete().unwrap();
    rig.wait_for("the deletion", |state| {
        *state == State::Unready(Reason::NoModel)
    });
    assert_eq!(*lock(&file_there_at_unload), Some(true), "unloaded first");
    assert_eq!(holder.state().loaded, None);
    assert_eq!(rig.budget.in_use(), 0);
    for file in SET.files() {
        assert!(!rig.dir.join(file.name).exists(), "{}", file.name);
    }
    let count = rig.published_count();
    assert_eq!(rig.model.delete(), Ok(()), "nothing left: no failure");
    rig.wait_for_publish_after(count + 1, "the second deletion");
    assert_eq!(rig.state(), State::Unready(Reason::NoModel));
}

#[test]
fn a_download_and_another_deletion_wait_for_a_running_deletion() {
    let rig = Rig::new("delete-running", true, true);
    let blocker = Claim::take(&rig.dir, &AtomicBool::new(false)).unwrap();
    assert_eq!(rig.model.delete(), Ok(()));
    until("the deletion waits for the folder", || {
        waiting_for(&rig.dir) == 1
    });
    assert_eq!(rig.model.download(), Err(DELETING.into()));
    assert_eq!(rig.model.delete(), Ok(()), "the running one goes on");
    assert_eq!(waiting_for(&rig.dir), 1, "and no second one");
    assert!(
        set::present(&rig.dir, &SET.files()),
        "nothing goes while it waits"
    );
    drop(blocker);
    rig.wait_for("the deletion", |state| {
        *state == State::Unready(Reason::NoModel)
    });
    for file in SET.files() {
        assert!(!rig.dir.join(file.name).exists(), "{}", file.name);
    }
    rig.model.download().unwrap();
    rig.wait_for("the download after it", |state| *state == State::Ready);
}

/// Deletes the model of `rig` with a folder in the codec's place: its file cannot be deleted,
/// the model's before it can. Returns the codec's path once the failure is seen.
fn fail_a_deletion_halfway(rig: &Rig) -> PathBuf {
    let codec = rig.dir.join(SET.codec.name);
    std::fs::remove_file(&codec).unwrap();
    std::fs::create_dir(&codec).unwrap();
    rig.model.delete().unwrap();
    until("the failure", || rig.delete_failure().is_some());
    codec
}

#[test]
fn a_deletion_that_failed_halfway_says_so_without_its_path_until_the_next_download() {
    let rig = Rig::new("delete-failed", true, true);
    let codec = fail_a_deletion_halfway(&rig);
    let why = rig.delete_failure().unwrap();
    assert_ne!(why.kind, ErrorKind::NotFound);
    assert!(why.detail.contains(SET.codec.name), "{}", why.detail);
    assert!(
        !rig.dir.join(SET.model.name).exists(),
        "the model's file went"
    );
    assert!(codec.exists(), "the codec stayed");
    assert_eq!(
        rig.state(),
        State::Unready(Reason::NoModel),
        "half a set is no model"
    );
    assert_eq!(rig.model.status().model, ModelState::Missing);
    assert_eq!(rig.last_status(), rig.model.status(), "published");
    std::fs::remove_dir(&codec).unwrap();
    let next = rig.pause();
    rig.model.download().unwrap();
    assert_eq!(rig.delete_failure(), None, "the download clears it");
    rig.wait_for("the download", |state| {
        matches!(state, State::Unready(Reason::Downloading { .. }))
    });
    next.send(Step::Install).unwrap();
    rig.wait_for("the end", |state| *state == State::Ready);
    assert_eq!(rig.delete_failure(), None);
}

/// Unix only: there a folder without write permission keeps its files; root ignores it.
#[cfg(unix)]
#[test]
fn a_deletion_that_removed_nothing_says_so_and_leaves_the_model_usable() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new("delete-nothing", true, true);
    rig.speak();
    let mode = |mode| {
        std::fs::set_permissions(&rig.dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o555);
    if std::fs::write(rig.dir.join("probe"), []).is_ok() {
        mode(0o755);
        return;
    }
    rig.model.delete().unwrap();
    until("the failure", || rig.delete_failure().is_some());
    mode(0o755);
    let status = rig.model.status();
    assert!(set::present(&rig.dir, &SET.files()), "nothing removed");
    assert_eq!(status.state, State::Ready, "the whole set stays usable");
    assert_eq!(status.model, ModelState::Ready);
    let why = status.delete_failure.clone().unwrap();
    assert_eq!(why.kind, ErrorKind::PermissionDenied);
    assert!(why.detail.contains(SET.model.name), "{}", why.detail);
    assert_eq!(rig.last_status(), status, "published");
    let holder = rig.model.holder().unwrap();
    assert_eq!(holder.state().loaded, None, "unloaded before the attempt");
    rig.speak();
    assert_eq!(holder.loader().0.loads(), 2, "and it loads again");
    let count = rig.published_count();
    rig.model.download().unwrap();
    rig.wait_for_publish_after(count, "the look");
    assert_eq!(
        rig.delete_failure(),
        Some(why),
        "a look that finds the files keeps it"
    );
}

#[test]
fn a_deletion_that_works_again_clears_its_failure_when_it_starts() {
    let rig = Rig::new("delete-again", true, true);
    let codec = fail_a_deletion_halfway(&rig);
    std::fs::remove_dir(&codec).unwrap();
    let blocker = Claim::take(&rig.dir, &AtomicBool::new(false)).unwrap();
    rig.model.delete().unwrap();
    until("the deletion waits for the folder", || {
        waiting_for(&rig.dir) == 1
    });
    let during = rig.model.status();
    assert_eq!(during.delete_failure, None, "cleared at its start");
    assert_eq!(during.state, State::Unready(Reason::NoModel));
    assert_eq!(rig.last_status(), during, "published");
    let count = rig.published_count();
    drop(blocker);
    rig.wait_for_publish_after(count, "the deletion's end");
    assert_eq!(rig.state(), State::Unready(Reason::NoModel));
    assert_eq!(rig.delete_failure(), None);
    assert!(!rig.dir.join(SET.codec.name).exists());
}

#[test]
fn a_file_deleted_by_hand_is_downloaded_again_after_a_look() {
    let rig = Rig::new("by-hand", true, true);
    std::fs::remove_file(rig.dir.join(SET.codec.name)).unwrap();
    assert_eq!(rig.state(), State::Ready, "the cache has not looked yet");
    let next = rig.pause();
    rig.model.download().unwrap();
    rig.wait_for("the download", |state| {
        matches!(state, State::Unready(Reason::Downloading { .. }))
    });
    next.send(Step::Install).unwrap();
    rig.wait_for("the end", |state| *state == State::Ready);
    assert!(set::present(&rig.dir, &SET.files()));
}

#[test]
fn a_download_of_files_still_there_fetches_nothing() {
    let rig = Rig::new("still-there", true, true);
    lock(&rig.fetch.0).push(Step::Fail(DownloadError::Http(500)));
    let count = rig.published_count();
    rig.model.download().unwrap();
    rig.wait_for_publish_after(count, "the look");
    assert_eq!(rig.state(), State::Ready);
    assert_eq!(lock(&rig.fetch.0).len(), 1, "no fetch");
}

#[test]
fn a_download_shows_its_progress_while_the_helper_is_missing() {
    let rig = Rig::new("no-helper-download", false, false);
    let missing = State::Unready(Reason::HelperMissing("/app/toolcrab-tts".into()));
    let next = rig.pause();
    rig.model.download().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rig.model.status().model != (ModelState::Downloading { done: 1, total: 5 }) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the progress"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(rig.state(), missing, "the helper still comes first");
    next.send(Step::Install).unwrap();
    while rig.model.status().model != ModelState::Ready {
        assert!(Instant::now() < deadline, "timed out waiting for the end");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(rig.state(), missing);
    assert!(set::present(&rig.dir, &SET.files()));
}

#[test]
fn an_engine_that_fails_otherwise_is_its_own_reason_and_starts_no_holder() {
    let dir = folder("engine-failed");
    let model = start(
        Deps {
            engine: Box::new(|| Err(Error::Io("no threads left".into()))),
            ..deps(&dir, true, Arc::default(), None)
        },
        Keep::FiveMinutes,
        Arc::new(|_| {}),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.status().state == State::Unready(Reason::Starting) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        model.status().state,
        State::Unready(Reason::EngineFailed(
            "speech engine I/O: no threads left".into()
        ))
    );
    assert!(model.holder().is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_new_service_waits_for_the_stalled_download_of_a_stopped_one() {
    let dir = folder("two-writers");
    let old = Rig::in_dir(dir.clone(), true);
    let (free, stall) = channel();
    lock(&old.fetch.0).push(Step::Stall(stall));
    old.model.download().unwrap();
    old.wait_for("the old progress", |state| {
        *state == State::Unready(Reason::Downloading { done: 1, total: 5 })
    });
    old.model.stop();
    let new = Rig::starting(dir.clone(), true);
    until("the new look to wait for the folder", || {
        waiting_for(&dir) == 1
    });
    assert_eq!(new.state(), State::Unready(Reason::Starting), "not looked");
    assert_eq!(new.model.download(), Err(STARTING.into()), "nor fetched");
    free.send(()).unwrap();
    new.wait_for("the look", |state| {
        *state == State::Unready(Reason::NoModel)
    });
    let next = new.pause();
    new.model.download().unwrap();
    new.wait_for("the new progress", |state| {
        *state == State::Unready(Reason::Downloading { done: 1, total: 5 })
    });
    next.send(Step::Install).unwrap();
    new.wait_for("the end", |state| *state == State::Ready);
}

#[test]
fn a_stop_ends_a_start_that_waits_for_the_folder() {
    let dir = folder("stop-waiting-start");
    install(&dir);
    let blocker = Claim::take(&dir, &AtomicBool::new(false)).unwrap();
    let rig = Rig::starting(dir.clone(), true);
    until("the look to wait", || waiting_for(&dir) == 1);
    let count = rig.published_count();
    rig.model.stop();
    until("the stop to end the wait", || waiting_for(&dir) == 0);
    drop(blocker);
    assert!(rig.model.holder().is_none(), "no holder kept");
    assert_eq!(rig.published_count(), count, "nothing published");
    assert_eq!(rig.state(), State::Unready(Reason::Starting));
}

/// Calls `then` once, at the first change of `holder`'s state: the deletion's unload when the
/// model is loaded and idle.
fn at_first_change(holder: &SpeechHolder<FakeEngine>, then: impl FnOnce() + Send + 'static) {
    let then = Mutex::new(Some(then));
    holder.on_change(Box::new(move || {
        if let Some(then) = lock(&then).take() {
            then();
        }
    }));
}

#[test]
fn a_new_service_looks_only_after_the_running_deletion_of_a_stopped_one() {
    let dir = folder("delete-then-start");
    install(&dir);
    let old = Rig::in_dir(dir.clone(), true);
    old.speak();
    let (unloading, unloaded) = channel();
    let (go, wait) = channel::<()>();
    at_first_change(&old.model.holder().unwrap(), move || {
        unloading.send(()).unwrap();
        wait.recv().unwrap();
    });
    old.model.delete().unwrap();
    unloaded
        .recv_timeout(Duration::from_secs(5))
        .expect("the deletion has the folder and unloads");
    old.model.stop();
    let new = Rig::starting(dir.clone(), true);
    until("the new look to wait for the folder", || {
        waiting_for(&dir) == 1
    });
    assert_eq!(new.state(), State::Unready(Reason::Starting));
    assert!(set::present(&dir, &SET.files()), "not deleted yet");
    go.send(()).unwrap();
    new.wait_for("the look", |state| {
        *state != State::Unready(Reason::Starting)
    });
    assert_eq!(new.state(), State::Unready(Reason::NoModel), "after it");
    assert!(!set::present(&dir, &SET.files()));
}

#[test]
fn a_stop_ends_a_deletion_that_waits_and_the_next_download_keeps_every_file() {
    let dir = folder("stop-waiting-deletion");
    let old = Rig::in_dir(dir.clone(), true);
    let blocker = Claim::take(&dir, &AtomicBool::new(false)).unwrap();
    old.model.delete().unwrap();
    until("the old deletion to wait", || waiting_for(&dir) == 1);
    old.model.stop();
    until("the stop to end it", || waiting_for(&dir) == 0);
    let new = Rig::starting(dir.clone(), true);
    until("the new look to wait", || waiting_for(&dir) == 1);
    drop(blocker);
    new.wait_for("the look", |state| {
        *state == State::Unready(Reason::NoModel)
    });
    let (next, second) = channel();
    lock(&new.fetch.0).extend([Step::Wait(second), Step::Install]);
    new.model.download().unwrap();
    new.wait_for("the second file", |state| {
        *state == State::Unready(Reason::Downloading { done: 4, total: 5 })
    });
    assert!(
        dir.join(SET.model.name).exists(),
        "the first file stays between the files"
    );
    next.send(Step::Install).unwrap();
    new.wait_for("the end", |state| *state == State::Ready);
    assert!(set::present(&dir, &SET.files()));
}

#[test]
fn a_cancel_frees_a_download_that_waits_for_the_folder() {
    let rig = Rig::new("cancel-waiting", false, true);
    let blocker = Claim::take(&rig.dir, &AtomicBool::new(false)).unwrap();
    rig.model.download().unwrap();
    let count = rig.published_count();
    rig.model.cancel();
    rig.wait_for_publish_after(count + 1, "the thread's end");
    assert_eq!(rig.state(), State::Unready(Reason::NoModel));
    drop(blocker);
    assert!(!set::present(&rig.dir, &SET.files()), "nothing written");
}

#[test]
fn a_download_and_a_deletion_wait_until_the_start_has_looked() {
    let dir = folder("early");
    install(&dir);
    let (go, wait) = channel::<()>();
    let model = start(
        Deps {
            engine: Box::new(move || {
                wait.recv().unwrap();
                Ok(FakeEngine::new(Arc::new(RealClock)))
            }),
            ..deps(&dir, true, Arc::default(), None)
        },
        Keep::FiveMinutes,
        Arc::new(|_| {}),
    )
    .unwrap();
    assert_eq!(model.status().state, State::Unready(Reason::Starting));
    assert_eq!(model.download(), Err(STARTING.into()));
    assert_eq!(model.delete(), Err(STARTING.into()));
    go.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.status().state == State::Unready(Reason::Starting) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(model.status().state, State::Ready, "the files stayed");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_shorter_keep_reaches_the_holder() {
    let rig = Rig::new("keep", true, true);
    rig.speak();
    let holder = rig.model.holder().unwrap();
    assert!(holder.state().loaded.is_some());
    rig.model.set_keep(Keep::AtOnce);
    // The unloading thread may hold the turn and unload, so the change can land just after.
    until("an idle model to go at once", || {
        holder.state().loaded.is_none()
    });
    rig.speak();
    assert_eq!(holder.state().loaded, None, "and after each use");
}

#[test]
fn a_stop_drops_the_holder_out_of_the_budget_and_publishes_nothing_more() {
    let rig = Rig::new("stop", true, true);
    rig.speak();
    let holder = Arc::downgrade(&rig.model.holder().unwrap());
    let count = lock(&rig.published).len();
    rig.model.stop();
    assert!(rig.model.holder().is_none(), "taken at once");
    let deadline = Instant::now() + Duration::from_secs(5);
    while holder.upgrade().is_some() {
        assert!(
            Instant::now() < deadline,
            "the holder is dropped on its thread"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(rig.budget.in_use(), 0);
    rig.model.cancel();
    assert_eq!(lock(&rig.published).len(), count);
}

/// A `FakeEngine` whose loaded model, as a helper slow to exit, says when its drop begins and
/// then waits for `exit`.
struct SlowExit {
    engine: FakeEngine,
    dropping: Sender<()>,
    exit: Arc<Mutex<Receiver<()>>>,
}

struct SlowLoaded {
    model: toolcrab_tts::fake::FakeLoaded,
    dropping: Sender<()>,
    exit: Arc<Mutex<Receiver<()>>>,
}

impl Drop for SlowLoaded {
    fn drop(&mut self) {
        let _ = self.dropping.send(());
        let _ = lock(&self.exit).recv();
    }
}

impl Engine for SlowExit {
    type Loaded = SlowLoaded;

    fn load(&self, model: &Path, codec: &Path, options: &LoadOptions) -> Result<SlowLoaded, Error> {
        Ok(SlowLoaded {
            model: self.engine.load(model, codec, options)?,
            dropping: self.dropping.clone(),
            exit: self.exit.clone(),
        })
    }

    fn speak(
        &self,
        model: &SlowLoaded,
        unit: &Unit,
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
    ) -> Result<usize, Error> {
        self.engine.speak(&model.model, unit, on_audio, cancel)
    }

    fn is_alive(&self, model: &SlowLoaded) -> bool {
        self.engine.is_alive(&model.model)
    }
}

#[test]
fn a_stop_returns_while_the_helper_exits_and_the_quit_waits_for_it() {
    let dir = folder("slow-exit");
    install(&dir);
    let (dropping, drop_begun) = channel();
    let (exit, exit_wait) = channel();
    let budget = Arc::new(Budget::new(1_000));
    let model = start(
        Deps {
            dir: dir.clone(),
            set: &SET,
            fetch: Arc::new(FakeFetch::default()),
            engine: Box::new(move || {
                Ok(SlowExit {
                    engine: FakeEngine::new(Arc::new(RealClock)),
                    dropping,
                    exit: Arc::new(Mutex::new(exit_wait)),
                })
            }),
            clock: Arc::new(Still),
            budget: Some(budget.clone()),
            steps: 1,
            max_chars: MAX_READ_CHARS,
            arbiter: Arbiter::default(),
            sounds: Arc::new(FakeSounds::default()),
            sources: Arc::new(FakeSources::default()),
            pause_limit: PAUSE_LIMIT,
            moved: Arc::new(|| {}),
            ducking: Ducking::default(),
        },
        Keep::FiveMinutes,
        Arc::new(|_| {}),
    )
    .unwrap();
    until("the start", || model.status().state == State::Ready);
    let holder = model.holder().unwrap();
    let unit = Unit::new(
        "Hallo.",
        toolcrab_tts::Voice {
            path: "de.rvq".into(),
            text: "Ja.".into(),
        },
    );
    toolcrab_tts::speak(&holder, &unit, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    let held = Arc::downgrade(&holder);
    drop(holder);
    let (stopped, stop_returned) = channel();
    let stopping = model.clone();
    std::thread::spawn(move || {
        stopping.stop();
        let _ = stopped.send(());
    });
    drop_begun
        .recv_timeout(Duration::from_secs(5))
        .expect("the drop begins");
    stop_returned
        .recv_timeout(Duration::from_secs(5))
        .expect("the stop returns while the helper exits");
    assert!(!finish_stops(Duration::ZERO), "a quit would wait");
    assert!(held.upgrade().is_some(), "still being dropped");
    exit.send(()).unwrap();
    assert!(finish_stops(Duration::from_secs(5)), "the quit's wait ends");
    assert!(held.upgrade().is_none(), "dropped before the wait ended");
    assert_eq!(budget.in_use(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}
