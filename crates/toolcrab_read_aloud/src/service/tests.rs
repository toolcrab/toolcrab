use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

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
struct Still;

impl Clock for Still {
    fn now_ms(&self) -> u64 {
        0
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
        let rig = Self {
            dir,
            fetch,
            budget,
            model,
            published,
        };
        rig.wait_for("the start", |state| {
            *state != State::Unready(Reason::Starting)
        });
        rig
    }

    fn state(&self) -> State {
        self.model.status().state
    }

    fn wait_for(&self, what: &str, done: impl Fn(&State) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&self.state()) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn last_published(&self) -> State {
        lock(&self.published).last().unwrap().state.clone()
    }

    fn published_count(&self) -> usize {
        lock(&self.published).len()
    }

    /// Waits until more than `count` statuses were published.
    fn wait_for_publish_after(&self, count: usize, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.published_count() <= count {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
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
    assert_eq!(rig.model.download(), Err(DELETING.into()));
    assert_eq!(rig.model.delete(), Ok(()), "the running one goes on");
    assert!(
        set::present(&rig.dir, &SET.files()),
        "it waits for the folder"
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

#[test]
fn a_failed_deletion_says_so_without_its_path_until_the_next_download() {
    let rig = Rig::new("delete-failed", true, true);
    // A folder in the codec's place: its file cannot be deleted, the model's before it can.
    let codec = rig.dir.join(SET.codec.name);
    std::fs::remove_file(&codec).unwrap();
    std::fs::create_dir(&codec).unwrap();
    rig.model.delete().unwrap();
    rig.wait_for("the failure", |state| {
        matches!(state, State::Unready(Reason::DeleteFailed(_)))
    });
    let State::Unready(Reason::DeleteFailed(why)) = rig.state() else {
        unreachable!()
    };
    assert_ne!(why.kind, ErrorKind::NotFound);
    assert!(why.detail.contains(SET.codec.name), "{}", why.detail);
    assert!(
        !rig.dir.join(SET.model.name).exists(),
        "the model's file went"
    );
    assert!(codec.exists(), "the codec stayed");
    assert_eq!(rig.model.status().model, ModelState::Missing);
    assert_eq!(rig.last_published(), rig.state());
    std::fs::remove_dir(&codec).unwrap();
    let next = rig.pause();
    rig.model.download().unwrap();
    rig.wait_for("the download", |state| {
        matches!(state, State::Unready(Reason::Downloading { .. }))
    });
    next.send(Step::Install).unwrap();
    rig.wait_for("the end", |state| *state == State::Ready);
}

#[test]
fn a_deletion_that_works_again_clears_its_failure() {
    let rig = Rig::new("delete-again", true, true);
    let codec = rig.dir.join(SET.codec.name);
    std::fs::remove_file(&codec).unwrap();
    std::fs::create_dir(&codec).unwrap();
    rig.model.delete().unwrap();
    rig.wait_for("the failure", |state| {
        matches!(state, State::Unready(Reason::DeleteFailed(_)))
    });
    std::fs::remove_dir(&codec).unwrap();
    rig.model.delete().unwrap();
    rig.wait_for("the deletion", |state| {
        *state == State::Unready(Reason::NoModel)
    });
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
    let new = Rig::in_dir(dir, true);
    let next = new.pause();
    new.model.download().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        new.state(),
        State::Unready(Reason::Downloading { done: 0, total: 5 }),
        "the new download has not written yet"
    );
    assert_eq!(lock(&new.fetch.0).len(), 1, "nor fetched");
    free.send(()).unwrap();
    new.wait_for("the new progress", |state| {
        *state == State::Unready(Reason::Downloading { done: 1, total: 5 })
    });
    next.send(Step::Install).unwrap();
    new.wait_for("the end", |state| *state == State::Ready);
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
    assert_eq!(holder.state().loaded, None, "an idle model goes at once");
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
