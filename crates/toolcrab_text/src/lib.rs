//! The module "Text": the owner of the app's one text model service
//! (`toolcrab_text_service::service::TextService`), which it starts and stops, and of its
//! `[text]` settings (which model, how long it stays in memory). Dictation's text actions run on
//! that service while this module runs.

mod settings;
pub mod ui_contract;

use anyhow::Result;
use toolcrab_core::Feature;
use toolcrab_text_service::service::TextService;

pub use settings::{TextSettings, specs as settings};

pub const ID: &str = "text";

/// The feature over the app's one text model service; running means the service is started.
pub struct TextFeature {
    service: TextService,
}

impl TextFeature {
    pub fn new(service: TextService) -> Self {
        Self { service }
    }

    /// The service it starts and stops.
    pub fn service(&self) -> &TextService {
        &self.service
    }
}

impl Feature for TextFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Text"
    }

    fn description(&self) -> &'static str {
        "Keeps the text model on this computer; Dictation's text actions run on it."
    }

    fn start(&mut self) -> Result<()> {
        Ok(self.service.start()?)
    }

    fn stop(&mut self) {
        self.service.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use toolcrab_core::testing::TempDir;
    use toolcrab_fetch::testing::{FakeFetch, install};
    use toolcrab_llm::fake::FakeEngine;
    use toolcrab_text_service::catalog::{TEXT_DIR, text_model};
    use toolcrab_text_service::holder::Holder;
    use toolcrab_text_service::testing::{HandClock, NoSleep, parts};

    use super::*;

    struct Rig {
        _dir: TempDir,
        /// How often the service made its parts.
        makes: Arc<AtomicUsize>,
        /// While set, making the parts fails.
        fail: Arc<AtomicBool>,
        feature: TextFeature,
    }

    /// The feature over a stopped service whose chosen model's file is on disk.
    fn rig(name: &str) -> Rig {
        let dir = TempDir::new(&format!("text-feature-{name}"));
        let holder = Holder::start(
            FakeEngine::new(Arc::new(NoSleep)),
            Arc::new(HandClock::default()),
        )
        .unwrap();
        let make = parts(
            dir.path().to_path_buf(),
            Arc::new(FakeFetch::default()),
            holder,
        );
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
            _dir: dir,
            makes,
            fail,
            feature: TextFeature::new(service),
        }
    }

    #[test]
    fn a_start_starts_the_service_and_a_stop_stops_it() {
        let mut rig = rig("life");
        assert!(!rig.feature.service().status().ready(), "stopped at first");
        assert_eq!(rig.makes.load(Ordering::SeqCst), 0);
        rig.feature.start().unwrap();
        assert_eq!(rig.makes.load(Ordering::SeqCst), 1);
        assert!(rig.feature.service().status().ready(), "the file is there");
        rig.feature.stop();
        assert!(!rig.feature.service().status().ready());
    }

    #[test]
    fn a_failed_start_is_the_feature_s_error_and_a_later_start_succeeds() {
        let mut rig = rig("fail");
        rig.fail.store(true, Ordering::SeqCst);
        let error = rig.feature.start().unwrap_err();
        assert_eq!(error.to_string(), "no models folder");
        assert!(!rig.feature.service().status().ready(), "still stopped");
        rig.fail.store(false, Ordering::SeqCst);
        rig.feature.start().unwrap();
        assert_eq!(rig.makes.load(Ordering::SeqCst), 2);
        assert!(rig.feature.service().status().ready());
    }
}
