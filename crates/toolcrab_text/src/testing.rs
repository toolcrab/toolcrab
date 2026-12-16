//! The crate's test rig: a `TextFeature` over a real `TextService` whose model answers through
//! a `FakeEngine`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use toolcrab_core::Registry;
use toolcrab_core::testing::TempDir;
use toolcrab_fetch::testing::{FakeFetch, install};
use toolcrab_llm::ModelKind;
use toolcrab_llm::fake::FakeEngine;
use toolcrab_text_service::catalog::{TEXT_DIR, text_model};
use toolcrab_text_service::holder::Holder;
use toolcrab_text_service::service::TextService;
use toolcrab_text_service::testing::{HandClock, NoSleep, parts};

use crate::TextFeature;

pub(crate) struct Rig {
    pub(crate) dir: TempDir,
    /// How often the service made its parts.
    pub(crate) makes: Arc<AtomicUsize>,
    /// While set, making the parts fails.
    pub(crate) fail: Arc<AtomicBool>,
    pub(crate) fetch: Arc<FakeFetch>,
    pub(crate) holder: Arc<Holder<FakeEngine>>,
    pub(crate) feature: TextFeature,
}

impl Rig {
    pub(crate) fn file(&self, kind: ModelKind) -> PathBuf {
        self.dir
            .path()
            .join(TEXT_DIR)
            .join(text_model(kind).file.file)
    }

    /// A started registry with a feature over the rig's service.
    pub(crate) fn registry(&self) -> Registry {
        let mut registry = Registry::default();
        registry.register(Box::new(TextFeature::new(self.feature.service().clone())));
        assert!(registry.sync(&|_| true).is_empty());
        registry
    }

    /// Returns once `done` holds, looking again after each change of the service; fails
    /// after 5 s.
    pub(crate) fn until(&self, what: &str, done: impl Fn() -> bool) {
        let (tx, rx) = mpsc::channel();
        let _subscription = self.feature.service().subscribe(move || {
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
}

/// The feature over a stopped service whose chosen model's file is on disk.
pub(crate) fn rig(name: &str) -> Rig {
    rig_with(name, FakeEngine::new(Arc::new(NoSleep)))
}

pub(crate) fn rig_with(name: &str, engine: FakeEngine) -> Rig {
    let dir = TempDir::new(&format!("text-feature-{name}"));
    let holder = Holder::start(engine, Arc::new(HandClock::default())).unwrap();
    let fetch = Arc::new(FakeFetch::default());
    let make = parts(dir.path().to_path_buf(), fetch.clone(), holder.clone());
    let makes = Arc::new(AtomicUsize::new(0));
    let fail = Arc::new(AtomicBool::new(false));
    let service = {
        let (makes, fail) = (makes.clone(), fail.clone());
        TextService::new(Box::new(move || {
            makes.fetch_add(1, Ordering::SeqCst);
            if fail.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("no models folder"));
            }
            make()
        }))
    };
    let file = text_model(service.status().chosen).file;
    install(&dir.path().join(TEXT_DIR), file.file, file.bytes);
    Rig {
        dir,
        makes,
        fail,
        fetch,
        holder,
        feature: TextFeature::new(service),
    }
}
