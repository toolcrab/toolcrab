//! The service alone: a real `Holder` of a `FakeEngine` on a hand clock, the shared fake fetch,
//! model files installed sparse.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use toolcrab_engine_kit::IDLE_MS;
use toolcrab_fetch::DownloadError;
use toolcrab_fetch::set::FailureCause;
use toolcrab_fetch::testing::{FakeFetch, Step, install};
use toolcrab_llm::fake::{FakeEngine, Reply};

use super::*;
use crate::catalog::text_model;
use crate::holder::Holder;
use crate::testing::{Gate, HandClock, NoSleep};

const E2B: ModelKind = ModelKind::Gemma4E2b;
const E4B: ModelKind = ModelKind::Gemma4E4b;
const B12: ModelKind = ModelKind::Gemma4_12b;
/// The status of the fetch under the script: a fetch the test did not script fails with it.
const UNSCRIPTED: u16 = 599;

type Engines = Arc<dyn Fn() -> FakeEngine + Send + Sync>;

struct Rig {
    models: PathBuf,
    clock: Arc<HandClock>,
    fetch: Arc<FakeFetch>,
    /// Every holder the factory made, the last one the service's; kept weak, so a stop drops it.
    made: Arc<Mutex<Vec<Weak<Holder<FakeEngine>>>>>,
    service: TextService,
}

impl Rig {
    /// A stopped service over a models folder that does not exist yet.
    fn new(name: &str) -> Self {
        Self::with(name, Arc::new(|| FakeEngine::new(Arc::new(NoSleep))))
    }

    fn with(name: &str, engines: Engines) -> Self {
        let models = std::env::temp_dir().join(format!(
            "toolcrab-text-service-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&models);
        let clock = Arc::new(HandClock::default());
        let fetch = Arc::new(FakeFetch(Mutex::new(vec![Step::Fail(
            DownloadError::Http(UNSCRIPTED),
        )])));
        let made: Arc<Mutex<Vec<Weak<Holder<FakeEngine>>>>> = Arc::default();
        let holder: MakeHolder = {
            let (clock, made) = (clock.clone(), made.clone());
            Box::new(move || {
                let holder = Holder::start(engines(), clock.clone())?;
                lock(&made).push(Arc::downgrade(&holder));
                Ok(holder as Arc<dyn TextHolder>)
            })
        };
        let holder = Arc::new(holder);
        let service = {
            let (models, fetch) = (models.clone(), fetch.clone());
            TextService::new(Box::new(move || {
                let holder = holder.clone();
                Ok(Parts {
                    models: models.clone(),
                    fetch: fetch.clone(),
                    memory: Some(16 << 30),
                    holder: Box::new(move || holder()),
                })
            }))
        };
        Self {
            models,
            clock,
            fetch,
            made,
            service,
        }
    }

    fn started(name: &str, installed: &[ModelKind]) -> Self {
        let rig = Self::new(name);
        for kind in installed {
            rig.install(*kind);
        }
        rig.service.start().unwrap();
        rig
    }

    fn text_dir(&self) -> PathBuf {
        self.models.join(TEXT_DIR)
    }

    fn file(&self, kind: ModelKind) -> PathBuf {
        self.text_dir().join(text_model(kind).file.file)
    }

    fn install(&self, kind: ModelKind) {
        let file = text_model(kind).file;
        install(&self.text_dir(), file.file, file.bytes);
    }

    /// How the next unscripted fetch ends.
    fn queue(&self, step: Step) {
        lock(&self.fetch.0).insert(1, step);
    }

    /// The scripted fetches not taken yet.
    fn left(&self) -> usize {
        let len = lock(&self.fetch.0).len();
        assert!(len > 0, "a fetch beyond the script");
        len - 1
    }

    fn made(&self) -> usize {
        lock(&self.made).len()
    }

    /// The service's holder; `None` once a stop dropped it.
    fn holder(&self) -> Option<Arc<Holder<FakeEngine>>> {
        lock(&self.made).last().and_then(Weak::upgrade)
    }

    fn engine(&self) -> Arc<Holder<FakeEngine>> {
        self.holder().expect("the service's holder")
    }

    fn ask(&self, text: &str) -> Result<String, RewriteError> {
        if let Some(holder) = self.holder() {
            holder.engine().reply(Reply::text(text));
        }
        self.service.run(
            "sys",
            "user",
            &Options::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
    }

    fn state(&self, kind: ModelKind) -> ModelState {
        state_of(&self.service.status(), kind)
    }

    /// Returns once `done` holds, looking again after each change the service tells; fails
    /// after 5 s whatever wakes it.
    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let (tx, rx) = mpsc::channel();
        let _subscription = self.service.subscribe(move || {
            let _ = tx.send(());
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || rx.recv_timeout(left).is_err() {
                panic!("timed out waiting for {what}");
            }
        }
    }

    /// A download's thread runs, a stopped one too.
    fn downloading(&self) -> bool {
        lock(&self.service.0.state).downloads.running().is_some()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.service.stop();
        let _ = std::fs::remove_dir_all(&self.models);
    }
}

fn state_of(status: &TextModels, kind: ModelKind) -> ModelState {
    status
        .models
        .iter()
        .find(|m| m.kind == kind)
        .unwrap()
        .state
        .clone()
}

/// The state `Step::Wait` holds a download in.
fn half(kind: ModelKind) -> ModelState {
    let bytes = text_model(kind).file.bytes;
    ModelState::Downloading {
        done: bytes / 2,
        total: bytes,
    }
}

/// Each status a subscription saw, read from inside its callback.
#[derive(Default)]
struct Seen {
    log: Mutex<Vec<TextModels>>,
    grew: Condvar,
}

impl Seen {
    fn log(&self) -> MutexGuard<'_, Vec<TextModels>> {
        lock(&self.log)
    }

    /// Returns once `done` holds for the statuses seen, looking again after each one; fails
    /// after 5 s. `Rig::until` would miss a status pushed by a call that began before its
    /// subscription.
    fn until(&self, what: &str, done: impl Fn(&[TextModels]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut log = self.log();
        while !done(&log) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}");
            log = self
                .grew
                .wait_timeout(log, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

fn watch(service: &TextService) -> (Subscription, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let (me, log) = (service.clone(), seen.clone());
    let subscription = service.subscribe(move || {
        log.log().push(me.status());
        log.grew.notify_all();
    });
    (subscription, seen)
}

#[test]
fn the_status_lists_every_text_model_with_the_choice_and_the_advice() {
    let rig = Rig::started("status", &[E2B]);
    let text = rig.service.status();
    assert_eq!(text.chosen, E4B, "the default");
    assert_eq!(text.advised, Some(E4B), "16 GiB");
    assert_eq!(text.memory, Some(16 << 30));
    assert_eq!(text.loaded, None);
    assert_eq!(
        text.models
            .iter()
            .map(|m| (m.kind, m.state.clone()))
            .collect::<Vec<_>>(),
        [
            (E2B, ModelState::Ready),
            (E4B, ModelState::Missing),
            (B12, ModelState::Missing)
        ]
    );
    assert_eq!(text.models.len(), TEXT_MODELS.len());
}

#[test]
fn a_text_model_downloads_into_its_folder() {
    let rig = Rig::started("download", &[]);
    let (go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(E2B).unwrap();
    rig.until("the download", || rig.state(E2B) == half(E2B));
    assert_eq!(rig.state(E4B), ModelState::Missing, "only the asked one");
    rig.service.download(E2B).unwrap();
    go.send(Step::Install).unwrap();
    rig.until("the end", || rig.state(E2B) == ModelState::Ready);
    assert!(rig.file(E2B).is_file());
    assert!(!rig.models.join(text_model(E2B).file.file).exists());
    assert_eq!(rig.left(), 0, "asking again while it runs is one download");
    rig.service.download(E2B).unwrap();
    assert_eq!(rig.left(), 0, "already there: no fetch");
    assert_eq!(rig.state(E2B), ModelState::Ready);
}

#[test]
fn a_cancel_stops_the_text_download_and_the_next_one_starts_again() {
    let rig = Rig::started("cancel", &[]);
    let (_go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(E4B).unwrap();
    rig.until("the start", || rig.state(E4B) == half(E4B));
    rig.service.cancel();
    assert_eq!(rig.state(E4B), ModelState::Missing, "at once");
    rig.until("the thread's end", || !rig.downloading());
    rig.service.cancel();
    rig.queue(Step::Install);
    rig.service.download(E4B).unwrap();
    rig.until("the second", || rig.state(E4B) == ModelState::Ready);
    assert_eq!(rig.left(), 0);
}

#[test]
fn another_text_model_takes_over_the_download() {
    let rig = Rig::started("switch", &[]);
    let (_go_b12, wait_b12) = mpsc::channel();
    let (go_e2b, wait_e2b) = mpsc::channel();
    rig.queue(Step::Wait(wait_b12));
    rig.queue(Step::Wait(wait_e2b));
    rig.service.download(B12).unwrap();
    rig.until("the first", || rig.state(B12) == half(B12));
    rig.service.download(E2B).unwrap();
    assert_eq!(rig.state(B12), ModelState::Missing, "stopped");
    rig.until("the second", || rig.state(E2B) == half(E2B));
    go_e2b.send(Step::Install).unwrap();
    rig.until("its end", || rig.state(E2B) == ModelState::Ready);
    assert_eq!(rig.state(B12), ModelState::Missing);
    assert!(!rig.file(B12).exists());
    assert_eq!(rig.left(), 0);
}

#[test]
fn a_text_model_shows_as_downloading_while_the_stalled_one_before_it_stops() {
    let rig = Rig::started("switch-stalled", &[]);
    let waiting = ModelState::Downloading {
        done: 0,
        total: text_model(E2B).file.bytes,
    };
    for cancelled in [true, false] {
        let (free, stall) = mpsc::channel();
        rig.queue(Step::Stall(stall));
        rig.service.download(B12).unwrap();
        rig.until("the stall", || rig.state(B12) == half(B12));
        rig.service.download(E2B).unwrap();
        assert_eq!(rig.state(B12), ModelState::Missing, "stopped");
        assert_eq!(rig.state(E2B), waiting);
        for kind in [B12, E2B] {
            assert_eq!(rig.service.delete(kind), Err(Refused::Downloading));
        }
        assert_eq!(rig.service.delete(E4B), Ok(false), "no part in it");
        if cancelled {
            rig.service.cancel();
            assert_eq!(rig.state(E2B), ModelState::Missing);
            assert_eq!(rig.service.delete(E2B), Ok(false), "waits no more");
        }
        rig.queue(Step::Install);
        free.send(()).unwrap();
        if cancelled {
            rig.until("the end of the stall", || !rig.downloading());
            assert_eq!(rig.left(), 1, "nothing followed");
            lock(&rig.fetch.0).pop();
        } else {
            rig.until("the second", || rig.state(E2B) == ModelState::Ready);
            assert_eq!(rig.left(), 0);
        }
        assert_eq!(rig.file(E2B).exists(), !cancelled);
        assert!(!rig.file(B12).exists());
    }
}

#[test]
fn a_failed_text_download_marks_only_its_model_and_a_retry_clears_it() {
    let rig = Rig::started("fail", &[]);
    rig.queue(Step::Fail(DownloadError::Http(404)));
    rig.service.download(E4B).unwrap();
    rig.until("the failure", || {
        matches!(rig.state(E4B), ModelState::Failed(_))
    });
    let ModelState::Failed(why) = rig.state(E4B) else {
        unreachable!()
    };
    assert_eq!(why.cause, FailureCause::Server(404));
    assert_eq!(rig.state(E2B), ModelState::Missing);
    rig.queue(Step::Install);
    rig.service.download(E4B).unwrap();
    rig.until("the retry", || rig.state(E4B) == ModelState::Ready);
}

#[test]
fn a_text_model_is_deleted_unless_it_downloads() {
    let rig = Rig::started("delete", &[E2B]);
    let (_go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(B12).unwrap();
    rig.until("the download", || rig.state(B12) == half(B12));
    assert_eq!(rig.service.delete(B12), Err(Refused::Downloading));
    assert_eq!(rig.service.delete(E2B), Ok(true), "beside a download");
    assert_eq!(rig.state(E2B), ModelState::Missing);
    assert!(!rig.file(E2B).exists());
    assert_eq!(rig.service.delete(E2B), Ok(false), "gone");
    assert_eq!(rig.service.delete(E4B), Ok(false), "never there");
}

#[test]
fn the_chosen_model_in_memory_is_unloaded_before_its_file_is_deleted() {
    let rig = Rig::started("loaded", &[E4B]);
    assert_eq!(rig.ask("fine"), Ok("fine".into()));
    assert_eq!(rig.service.status().loaded, Some(E4B));
    assert_eq!(rig.service.delete(E4B), Ok(true), "the chosen one too");
    assert_eq!(rig.service.status().loaded, None);
    assert_eq!(rig.state(E4B), ModelState::Missing);
    assert_eq!(rig.ask("x"), Err(RewriteError::NoModel));
    assert_eq!(rig.engine().engine().loads(), 1);
}

#[test]
fn the_settings_choose_the_model_and_how_long_it_stays() {
    let rig = Rig::started("settings", &[E4B, E2B]);
    rig.ask("a").unwrap();
    rig.service.configure(E2B, Keep::FiveMinutes);
    assert_eq!(rig.service.status().chosen, E2B);
    rig.until("the old model out", || {
        rig.service.status().loaded.is_none()
    });
    rig.ask("b").unwrap();
    assert_eq!(rig.engine().engine().calls()[1].kind, E2B);
    rig.service.configure(E2B, Keep::AtOnce);
    rig.until("unloaded", || rig.service.status().loaded.is_none());
    rig.ask("c").unwrap();
    rig.until("unloaded after the answer", || {
        rig.service.status().loaded.is_none()
    });
    assert_eq!(rig.engine().engine().loads(), 3);
}

#[test]
fn the_status_is_ready_exactly_while_the_chosen_model_is_there() {
    let rig = Rig::started("ready", &[E4B]);
    let ready = || rig.service.status().ready();
    assert!(ready(), "the default E4B is there");
    rig.service.configure(E2B, Keep::default());
    assert!(!ready(), "E2B is not there");
    let (go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(E2B).unwrap();
    rig.until("the start", || rig.state(E2B) == half(E2B));
    assert!(!ready(), "not while it downloads");
    go.send(Step::Install).unwrap();
    rig.until("the download", || rig.state(E2B) == ModelState::Ready);
    assert!(ready());
    rig.service.configure(E4B, Keep::default());
    assert!(ready(), "back to E4B");
    assert_eq!(rig.service.delete(E2B), Ok(true));
    assert!(ready(), "another model's file");
    assert_eq!(rig.service.delete(E4B), Ok(true));
    assert!(!ready(), "at once");
}

#[test]
fn new_makes_no_holder_and_reads_no_disk() {
    let rig = Rig::new("new");
    assert_eq!(rig.made(), 0);
    assert!(!rig.models.exists());
    let text = rig.service.status();
    assert!(text.models.iter().all(|m| m.state == ModelState::Missing));
    assert_eq!(text.loaded, None);
    assert_eq!(
        rig.service.run(
            "s",
            "u",
            &Options::default(),
            &mut |_| {},
            &AtomicBool::new(false)
        ),
        Err(RewriteError::NoModel)
    );
    assert_eq!(rig.service.download(E2B), Err(Refused::Stopped));
    assert_eq!(rig.service.delete(E2B), Err(Refused::Stopped));
    assert!(!rig.models.exists(), "nothing made on disk");
    rig.install(E4B);
    assert_eq!(
        rig.state(E4B),
        ModelState::Missing,
        "not looked at before `start`"
    );
    assert_eq!(rig.made(), 0);
    rig.service.start().unwrap();
    assert_eq!(rig.made(), 1);
    assert_eq!(rig.state(E4B), ModelState::Ready);
}

#[test]
fn new_calls_no_maker_and_a_failed_start_stays_stopped_until_one_succeeds() {
    let calls = Arc::new(AtomicUsize::new(0));
    let service = {
        let calls = calls.clone();
        TextService::new(Box::new(move || {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                return Err(std::io::Error::other("no folder"));
            }
            Ok(Parts {
                models: std::env::temp_dir().join("toolcrab-text-service-maker-unused"),
                fetch: Arc::new(FakeFetch::default()),
                memory: Some(16 << 30),
                holder: Box::new(move || {
                    if call == 1 {
                        return Err(std::io::Error::other("no thread"));
                    }
                    let engine = FakeEngine::new(Arc::new(NoSleep));
                    Ok(Holder::start(engine, Arc::new(HandClock::default()))?
                        as Arc<dyn TextHolder>)
                }),
            })
        }))
    };
    assert_eq!(calls.load(Ordering::SeqCst), 0, "`new` calls nothing");
    for why in ["no folder", "no thread"] {
        assert_eq!(service.start().unwrap_err().to_string(), why);
        assert_eq!(service.status().memory, None, "stopped after {why}");
        assert_eq!(service.download(E2B), Err(Refused::Stopped));
    }
    service.start().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(service.status().memory, Some(16 << 30), "started");
    service.start().unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "already started: no parts made"
    );
    service.stop();
}

#[test]
fn a_stopped_service_shows_no_model_even_with_its_file_on_disk_and_after_a_late_end() {
    let rig = Rig::started("stopped-status", &[E4B]);
    assert!(rig.service.status().ready());
    let (free, stall) = mpsc::channel();
    rig.queue(Step::Stall(stall));
    rig.service.download(E2B).unwrap();
    rig.until("the download", || rig.state(E2B) == half(E2B));
    rig.service.stop();
    let stopped = TextModels {
        chosen: E4B,
        models: TEXT_MODELS
            .iter()
            .map(|model| TextModelState {
                kind: model.kind,
                state: ModelState::Missing,
            })
            .collect(),
        ..TextModels::default()
    };
    assert_eq!(rig.service.status(), stopped);
    assert!(!rig.service.status().ready(), "its file is on disk");
    rig.service.cancel();
    assert_eq!(rig.service.status(), stopped, "a cancel while stopped");
    let (heard, hear) = mpsc::channel();
    let _subscription = rig.service.subscribe(move || {
        let _ = heard.send(());
    });
    free.send(()).unwrap();
    hear.recv_timeout(Duration::from_secs(5))
        .expect("the stopped download's end");
    assert_eq!(rig.service.status(), stopped, "after the late end");
    rig.service.start().unwrap();
    assert!(rig.service.status().ready(), "started again");
}

#[test]
fn after_a_stop_the_holder_is_dropped_once_no_answer_runs() {
    let (rig, starts, pass) = gated("dropped", &[E4B]);
    rig.engine().engine().reply(Reply::text("a"));
    let holder = Arc::downgrade(&rig.engine());
    let running = answer(&rig.service, Arc::default());
    starts.recv().unwrap();
    rig.service.stop();
    assert!(holder.upgrade().is_some(), "the answer in flight keeps it");
    pass.send(()).unwrap();
    assert_eq!(running.join().unwrap(), Ok("a".into()));
    assert!(holder.upgrade().is_none(), "dropped once the answer ended");

    rig.service.start().unwrap();
    let idle = Arc::downgrade(&rig.engine());
    rig.service.stop();
    assert!(idle.upgrade().is_none(), "no answer: dropped by the stop");
}

#[test]
fn subscribers_hear_downloads_loads_unloads_and_choices_until_dropped() {
    let rig = Rig::started("subscribers", &[E4B]);
    let (one, seen_one) = watch(&rig.service);
    let (_two, seen_two) = watch(&rig.service);
    let (go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(E2B).unwrap();
    seen_one.until("the progress", |seen| {
        seen.iter().any(|s| state_of(s, E2B) == half(E2B))
    });
    go.send(Step::Install).unwrap();
    seen_one.until("the end", |seen| {
        seen.last()
            .is_some_and(|s| state_of(s, E2B) == ModelState::Ready)
    });
    rig.ask("a").unwrap();
    assert!(
        seen_one.log().iter().any(|s| s.loaded == Some(E4B)),
        "the load"
    );
    rig.clock.advance(IDLE_MS);
    seen_one.until("the idle unload", |seen| {
        seen.last().is_some_and(|s| s.loaded.is_none())
    });
    drop(one);
    let heard = seen_one.log().len();
    rig.service.configure(E2B, Keep::AtOnce);
    assert_eq!(seen_one.log().len(), heard, "not after the drop");
    let two = seen_two.log().clone();
    assert_eq!(two.last().unwrap().chosen, E2B, "the choice");
    let changes: [fn(&TextModels) -> bool; 3] = [
        |s: &TextModels| state_of(s, E2B) == half(E2B),
        |s: &TextModels| state_of(s, E2B) == ModelState::Ready,
        |s: &TextModels| s.loaded == Some(E4B),
    ];
    for change in changes {
        assert!(two.iter().any(change), "both subscribers hear each change");
    }
}

#[test]
fn a_subscriber_reads_the_status_on_a_load_an_idle_unload_and_a_delete() {
    let rig = Rig::started("reentrant", &[E4B]);
    let (_subscription, seen) = watch(&rig.service);
    let loaded = |kind| seen.log().last().unwrap().loaded == kind;
    rig.ask("a").unwrap();
    assert!(
        seen.log().iter().any(|s| s.loaded == Some(E4B)),
        "on the load"
    );
    rig.clock.advance(IDLE_MS);
    seen.until("the idle unload", |seen| {
        seen.last().is_some_and(|s| s.loaded.is_none())
    });
    rig.ask("b").unwrap();
    assert!(loaded(Some(E4B)));
    let before = seen.log().len();
    assert_eq!(rig.service.delete(E4B), Ok(true));
    let during = seen.log()[before..].to_vec();
    assert!(
        during.len() >= 2 && during[0].loaded.is_none(),
        "the unload inside the delete is heard: {during:?}"
    );
    assert_eq!(state_of(during.last().unwrap(), E4B), ModelState::Missing);
}

#[test]
fn a_stopped_service_refuses_keeps_its_failure_and_starts_again() {
    let rig = Rig::started("stop", &[E4B]);
    rig.ask("a").unwrap();
    let (_go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(E2B).unwrap();
    rig.until("the download", || rig.state(E2B) == half(E2B));
    rig.service.stop();
    assert_eq!(rig.state(E2B), ModelState::Missing, "the download stops");
    assert_eq!(rig.service.status().loaded, None);
    assert_eq!(rig.ask("x"), Err(RewriteError::NoModel));
    assert_eq!(rig.service.download(E2B), Err(Refused::Stopped));
    assert_eq!(rig.service.delete(E4B), Err(Refused::Stopped));
    rig.service.configure(E4B, Keep::FiveMinutes);
    rig.service.start().unwrap();
    rig.until("the stopped download's end", || !rig.downloading());
    rig.queue(Step::Install);
    rig.service.download(E2B).unwrap();
    rig.until("the download after the start", || {
        rig.state(E2B) == ModelState::Ready
    });

    rig.queue(Step::Fail(DownloadError::Http(404)));
    rig.service.download(B12).unwrap();
    rig.until("the failure", || {
        matches!(rig.state(B12), ModelState::Failed(_))
    });
    rig.service.stop();
    assert!(matches!(rig.state(B12), ModelState::Failed(_)));
    rig.service.start().unwrap();
    assert!(matches!(rig.state(B12), ModelState::Failed(_)), "kept");
    assert_eq!(rig.made(), 3);
    assert_eq!(
        rig.ask("b"),
        Ok("b".into()),
        "the new holder loads and answers"
    );
    assert_eq!(rig.left(), 0);
}

#[test]
fn start_twice_makes_one_holder() {
    let rig = Rig::started("twice", &[]);
    rig.service.start().unwrap();
    assert_eq!(rig.made(), 1);
    rig.service.stop();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let starts: Vec<_> = (0..2)
        .map(|_| {
            let (service, barrier) = (rig.service.clone(), barrier.clone());
            thread::spawn(move || {
                barrier.wait();
                service.start().unwrap();
            })
        })
        .collect();
    for start in starts {
        start.join().unwrap();
    }
    assert_eq!(rig.made(), 2, "one more from two threads at once");
}

/// A started rig with `installed` whose first load waits at a gate; its starts and the sender
/// that lets the load pass.
fn gated(name: &str, installed: &[ModelKind]) -> (Rig, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (gate, starts, pass) = Gate::new();
    let gate = Arc::new(gate);
    let rig = Rig::with(
        name,
        Arc::new(move || FakeEngine::new(gate.clone()).with_load_delay(Duration::from_millis(1))),
    );
    for kind in installed {
        rig.install(*kind);
    }
    rig.service.start().unwrap();
    (rig, starts, pass)
}

fn answer(
    service: &TextService,
    cancel: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<String, RewriteError>> {
    let service = service.clone();
    thread::spawn(move || service.run("s", "u", &Options::default(), &mut |_| {}, &cancel))
}

#[test]
fn two_answers_at_once_take_turns_and_a_waiting_one_can_be_cancelled() {
    let (rig, starts, pass) = gated("turns", &[E4B]);
    let engine = rig.engine();
    engine.engine().reply(Reply::text("a"));
    engine.engine().reply(Reply::text("b"));
    let first = answer(&rig.service, Arc::default());
    starts.recv().unwrap();
    let second = answer(&rig.service, Arc::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let third = answer(&rig.service, cancel.clone());
    cancel.store(true, Ordering::SeqCst);
    assert_eq!(third.join().unwrap(), Err(RewriteError::Cancelled));
    pass.send(()).unwrap();
    assert_eq!(first.join().unwrap(), Ok("a".into()));
    assert_eq!(second.join().unwrap(), Ok("b".into()));
    assert_eq!(engine.engine().loads(), 1);
    assert_eq!(engine.engine().calls().len(), 2);
}

#[test]
fn a_delete_that_waits_for_an_answer_looks_at_the_download_after_the_wait() {
    let (rig, starts, pass) = gated("delete-download", &[E4B]);
    rig.engine().engine().reply(Reply::text("a"));
    let running = answer(&rig.service, Arc::default());
    starts.recv().unwrap();
    let delete = {
        let service = rig.service.clone();
        thread::spawn(move || service.delete(B12))
    };
    let holder = Arc::downgrade(&rig.engine());
    // The service's, the answer's and the delete's: the delete took its holder.
    until_held(&holder, 3);
    let (go, wait) = mpsc::channel();
    rig.queue(Step::Wait(wait));
    rig.service.download(B12).unwrap();
    pass.send(()).unwrap();
    assert_eq!(running.join().unwrap(), Ok("a".into()));
    assert_eq!(delete.join().unwrap(), Err(Refused::Downloading));
    go.send(Step::Install).unwrap();
    rig.until("the download", || rig.state(B12) == ModelState::Ready);
    assert_eq!(rig.service.delete(B12), Ok(true));
    assert!(!rig.file(B12).exists());
}

/// Returns once `holder` has `count` strong references: the threads that took it hold it.
fn until_held(holder: &Weak<Holder<FakeEngine>>, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while holder.strong_count() != count {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} users"
        );
        thread::yield_now();
    }
}

#[test]
fn a_delete_behind_an_answer_is_refused_after_a_stop_and_start_and_the_file_stays() {
    let (rig, starts, pass) = gated("delete-restart", &[E4B]);
    rig.engine().engine().reply(Reply::text("a"));
    let old = Arc::downgrade(&rig.engine());
    let running = answer(&rig.service, Arc::default());
    starts.recv().unwrap();
    let delete = {
        let service = rig.service.clone();
        thread::spawn(move || service.delete(E4B))
    };
    until_held(&old, 3);
    rig.service.stop();
    rig.service.start().unwrap();
    pass.send(()).unwrap();
    assert_eq!(running.join().unwrap(), Ok("a".into()));
    assert_eq!(delete.join().unwrap(), Err(Refused::Stopped));
    assert!(rig.file(E4B).is_file(), "the new holder's file stays");
    assert!(rig.service.status().ready());
}

/// Decision record: `docs/adr/0100-tests-make-writes-fail.md`.
#[test]
fn a_failed_deletion_stays_in_the_status_until_a_delete_or_download_of_it_or_a_stop() {
    let rig = Rig::started("delete-failed", &[]);
    std::fs::create_dir_all(rig.file(E2B)).unwrap();
    let (_subscription, seen) = watch(&rig.service);
    let failed = |rig: &Rig| {
        let Err(Refused::Failed(why)) = rig.service.delete(E2B) else {
            panic!("the removal of a folder fails");
        };
        why
    };
    let why = failed(&rig);
    assert_eq!(why.cause, FailureCause::Disk);
    let path = rig.file(E2B).display().to_string();
    assert!(why.detail.contains(&path), "{}", why.detail);
    let error = Some((E2B, why));
    assert_eq!(rig.service.status().delete_error, error);
    assert_eq!(seen.log().last().unwrap().delete_error, error, "heard");
    assert_eq!(rig.service.delete(E4B), Ok(false));
    assert_eq!(rig.service.status().delete_error, error, "another model's");

    let before = seen.log().len();
    failed(&rig);
    let during = seen.log()[before..].to_vec();
    assert_eq!(
        during[0].delete_error, None,
        "cleared as it starts: {during:?}"
    );
    assert_eq!(during.last().unwrap().delete_error, error, "failed again");

    rig.queue(Step::Fail(DownloadError::Http(404)));
    rig.service.download(E2B).unwrap();
    assert_eq!(rig.service.status().delete_error, None, "a download of it");
    assert_eq!(seen.log().last().unwrap().delete_error, None, "heard");
    rig.until("the download's end", || !rig.downloading());

    failed(&rig);
    rig.service.stop();
    assert_eq!(rig.service.status().delete_error, None, "a stop");
    assert_eq!(seen.log().last().unwrap().delete_error, None, "heard");
    rig.service.start().unwrap();
    assert_eq!(
        rig.service.status().delete_error,
        None,
        "not back after a start"
    );
}
