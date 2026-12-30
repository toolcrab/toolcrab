//! The dictation as the app shares it: built once, its parts made at [`DictationService::start`],
//! the running [`DictationHandle`] lent to whoever holds a clone.

use std::sync::{Arc, Mutex};

use anyhow::Result;

use crate::{Deps, DictationHandle, DictationSettings, TextService, lock};

/// Makes the service's parts over the text model service; called by [`DictationService::start`]
/// only.
pub type MakeDeps = Box<dyn Fn(TextService) -> Result<Deps> + Send + Sync>;

struct Shared {
    text: TextService,
    make: MakeDeps,
    /// `Some` while started.
    running: Mutex<Option<DictationHandle>>,
    /// Taken by [`DictationService::start`] and [`DictationService::stop`]: one controller at a
    /// time.
    life: Mutex<()>,
}

/// The app's dictation (see the module doc); clones share it.
#[derive(Clone)]
pub struct DictationService(Arc<Shared>);

impl DictationService {
    /// A stopped service over `text`; makes and opens nothing.
    pub fn new(text: TextService, make: MakeDeps) -> Self {
        Self(Arc::new(Shared {
            text,
            make,
            running: Mutex::default(),
            life: Mutex::default(),
        }))
    }

    /// Both are the same service, not two alike.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The text model service its text actions run on.
    pub fn text(&self) -> &TextService {
        &self.0.text
    }

    /// Makes the parts and starts the dictation with `settings`; the running one, its settings
    /// unchanged, when it is started already. An error leaves the service stopped.
    pub fn start(&self, settings: DictationSettings) -> Result<DictationHandle> {
        let _life = lock(&self.0.life);
        if let Some(handle) = self.handle() {
            return Ok(handle);
        }
        let deps = (self.0.make)(self.0.text.clone())?;
        let handle = DictationHandle::start(deps, settings)?;
        *lock(&self.0.running) = Some(handle.clone());
        Ok(handle)
    }

    /// Ends the dictation and waits for its threads ([`DictationHandle::shutdown`]); nothing while
    /// stopped. [`Self::start`] starts it anew.
    pub fn stop(&self) {
        let _life = lock(&self.0.life);
        let handle = lock(&self.0.running).take();
        if let Some(handle) = handle {
            handle.shutdown();
        }
    }

    /// The running dictation; `None` while stopped. Ask for it at each use: a kept one is dead
    /// after a [`Self::stop`]. Its changing calls wait for the controller, so never make them on
    /// the main thread, and it does not ask for the microphone permission.
    pub fn handle(&self) -> Option<DictationHandle> {
        lock(&self.0.running).clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::testing::{rig, settings};

    #[test]
    fn a_clone_reaches_the_dictation_from_a_start_to_its_stop_only() {
        let rig = Arc::new(rig("service-life"));
        let made = Arc::new(AtomicUsize::new(0));
        let (parts, count) = (rig.clone(), made.clone());
        let text = rig.deps().text;
        let given = text.clone();
        let service = DictationService::new(
            text,
            Box::new(move |text| {
                assert!(text.same(&given), "the text service it was built over");
                count.fetch_add(1, Ordering::SeqCst);
                Ok(parts.deps())
            }),
        );
        let user = service.clone();
        assert!(user.same(&service));
        assert!(user.handle().is_none(), "nothing before the start");
        assert_eq!(made.load(Ordering::SeqCst), 0);
        user.stop();

        let started = service.start(settings()).unwrap();
        let id = started.start_recording().unwrap();
        let seen = user.handle().expect("started");
        assert_eq!(seen.snapshot().recording, Some(id.clone()));
        let again = service.start(settings()).unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 1, "one controller at a time");
        assert_eq!(again.snapshot().recording, Some(id));

        user.stop();
        assert!(service.handle().is_none(), "stopped for every holder");
        assert!(seen.start_recording().is_err(), "a kept handle is dead");
        service.start(settings()).unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 2, "new parts at a new start");
        assert!(user.handle().unwrap().start_recording().is_ok());
        service.stop();
    }

    #[test]
    fn two_services_over_the_same_text_service_are_not_the_same() {
        let text = rig("service-same").deps().text;
        let build = || {
            let make: MakeDeps = Box::new(|_| Err(anyhow::anyhow!("never")));
            DictationService::new(text.clone(), make)
        };
        let (one, two) = (build(), build());
        assert!(one.text().same(two.text()));
        assert!(!one.same(&two) && !two.same(&one));
        assert!(!one.clone().same(&two), "nor a clone of one and the other");
        assert!(one.same(&one.clone()) && one.same(&one));
    }

    #[test]
    fn each_holder_hears_the_changes_of_the_handle() {
        let rig = Arc::new(rig("service-changes"));
        let parts = rig.clone();
        let service = DictationService::new(rig.deps().text, Box::new(move |_| Ok(parts.deps())));
        service.start(settings()).unwrap();
        let heard = [(); 2].map(|()| Arc::new(AtomicUsize::new(0)));
        for heard in heard.clone() {
            let count = move || {
                heard.fetch_add(1, Ordering::SeqCst);
            };
            service.handle().unwrap().on_change(count);
        }
        service.handle().unwrap().start_recording().unwrap();
        // The change is published before the call returns.
        let told = heard.map(|heard| heard.load(Ordering::SeqCst) > 0);
        assert_eq!(told, [true, true], "both told");
        service.stop();
    }

    #[test]
    fn a_start_without_its_parts_leaves_it_stopped_and_can_be_tried_again() {
        let rig = Arc::new(rig("service-failed-start"));
        let tries = AtomicUsize::new(0);
        let parts = rig.clone();
        let service = DictationService::new(
            rig.deps().text,
            Box::new(move |_| match tries.fetch_add(1, Ordering::SeqCst) {
                0 => Err(anyhow::anyhow!("no data folder")),
                _ => Ok(parts.deps()),
            }),
        );
        let error = service.start(settings()).map(drop).unwrap_err();
        assert_eq!(error.to_string(), "no data folder");
        assert!(service.handle().is_none());
        service.start(settings()).unwrap();
        assert!(service.handle().is_some());
        service.stop();
    }
}
