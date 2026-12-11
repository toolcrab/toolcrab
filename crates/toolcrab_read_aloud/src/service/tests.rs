use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use toolcrab_fetch::DownloadError;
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
                Err(PathBuf::from("/app/toolcrab-tts"))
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
    assert_eq!(rig.state(), State::Unready(Reason::NoModel), "at once");
    rig.wait_for("the thread's end", |_| {
        rig.model.status().model == ModelState::Missing
    });
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(rig.state(), State::Unready(Reason::NoModel));
}

#[test]
fn removal_is_refused_while_the_model_downloads() {
    let rig = Rig::new("remove-downloading", false, true);
    let next = rig.pause();
    rig.model.download().unwrap();
    rig.wait_for("the progress", |state| {
        matches!(state, State::Unready(Reason::Downloading { .. }))
    });
    assert_eq!(
        rig.model.remove(),
        Err("the voice model is downloading; cancel the download first".into())
    );
    next.send(Step::Install).unwrap();
    rig.wait_for("the end", |state| *state == State::Ready);
    assert!(set::present(&rig.dir, &SET.files()), "nothing removed");
}

#[test]
fn removal_takes_the_model_out_of_memory_before_its_files_go() {
    let rig = Rig::new("remove", true, true);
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
    rig.model.remove().unwrap();
    rig.wait_for("the removal", |state| {
        *state == State::Unready(Reason::NoModel)
    });
    assert_eq!(*lock(&file_there_at_unload), Some(true), "unloaded first");
    assert_eq!(holder.state().loaded, None);
    assert_eq!(rig.budget.in_use(), 0);
    for file in SET.files() {
        assert!(!rig.dir.join(file.name).exists(), "{}", file.name);
    }
    assert_eq!(rig.model.remove(), Ok(()), "nothing left: no failure");
    rig.wait_for("the second removal", |state| {
        *state == State::Unready(Reason::NoModel)
    });
}

#[test]
fn a_download_waits_until_the_start_has_looked() {
    let dir = folder("early");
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
    assert_eq!(
        model.download(),
        Err("Read aloud is starting; try again in a moment".into())
    );
    go.send(()).unwrap();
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
    assert!(holder.upgrade().is_none(), "the holder is gone");
    assert_eq!(rig.budget.in_use(), 0);
    rig.model.cancel();
    assert_eq!(lock(&rig.published).len(), count);
}
