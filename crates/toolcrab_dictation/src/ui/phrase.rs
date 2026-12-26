//! Hears a phrase for a field of any feature (`toolcrab_ui::phrase`) with the service's probe.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, Entity, Subscription};
use toolcrab_ui::host;
use toolcrab_ui::phrase::{Hearing, Offer, PhraseSource, Phrases};

use super::DictationModel;
use super::logic::{phrase_hearing, phrase_mic_refusal, phrase_offer};
use super::section::refusal_text;
use crate::commands::mic_access;
use crate::service::DictationHandle;
use crate::{ID, MicGate, Shared};

struct ProbeSource {
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    gate: MicGate,
    /// The last owner given out; the first is 1.
    owner: Cell<u64>,
}

pub fn install(model: Entity<DictationModel>, shared: Arc<Shared>, gate: MicGate, cx: &mut App) {
    cx.set_global(Phrases(Rc::new(ProbeSource {
        model,
        shared,
        gate,
        owner: Cell::new(0),
    })));
}

impl PhraseSource for ProbeSource {
    fn offer(&self, cx: &App) -> Offer {
        phrase_offer(self.model.read(cx).model.as_ref())
    }

    fn set_up(&self, cx: &mut App) {
        // Deferred: the main window cannot be updated from its own click.
        cx.defer(|cx| host::show_tool(ID, cx));
    }

    fn start(&self, cx: &mut App) -> Result<u64, String> {
        let owner = self.owner.get() + 1;
        self.owner.set(owner);
        // A refusal of the service stands in its snapshot.
        let start = move |handle: &DictationHandle| drop(handle.probe_start(Some(owner)));
        let access = self.gate.check();
        if let Err(error) = &access {
            log::warn!("a phrase cannot listen: {error:#}");
        }
        if access.is_ok() && self.shared.run(start) {
            Ok(owner)
        } else {
            Err(phrase_mic_refusal(mic_access((self.gate.permission)()))
                .unwrap_or_else(|| refusal_text(self.offer(cx) != Offer::Absent)))
        }
    }

    fn hearing(&self, owner: u64, cx: &App) -> Hearing {
        let model = self.model.read(cx);
        match model.model {
            Some(_) => phrase_hearing(owner, model.probe.as_ref(), model.probe_asked),
            None => Hearing::Dropped,
        }
    }

    fn stop(&self, owner: u64, _: &mut App) {
        self.shared
            .run(move |handle| drop(handle.probe_stop(Some(owner))));
    }

    fn cancel(&self, owner: u64, _: &mut App) {
        self.shared
            .run(move |handle| drop(handle.probe_cancel(Some(owner))));
    }

    fn observe(&self, on_change: Rc<dyn Fn(&mut App)>, cx: &mut App) -> Option<Subscription> {
        Some(cx.observe(&self.model, move |_, cx| on_change(cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Global, TestAppContext};
    use toolcrab_platform::Permission;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::phrase::{Mic, Phrase};
    use toolcrab_ui::t;
    use toolcrab_ui::testing::quiet_host;

    use super::*;
    use crate::calls::Calls;
    use crate::service::testing::{Rig, rig, settings};
    use crate::{Running, lock};

    /// The tools the test host opened.
    #[derive(Default)]
    struct Opened(Vec<&'static str>);

    impl Global for Opened {}

    /// The installed source over a running service, which the model follows only when told.
    struct Service {
        model: Entity<DictationModel>,
        shared: Arc<Shared>,
        handle: DictationHandle,
    }

    impl Service {
        fn start(rig: &Rig, permission: fn() -> Permission, cx: &mut App) -> Self {
            cx.set_global(Host {
                show_tool: |id, cx| cx.default_global::<Opened>().0.push(id),
                ..quiet_host()
            });
            let shared = Arc::<Shared>::default();
            let handle = DictationHandle::start(rig.deps(), settings()).unwrap();
            *lock(&shared.running) = Some(Running {
                handle: handle.clone(),
                calls: Calls::start().unwrap(),
            });
            let model = DictationModel::new(shared.clone(), cx);
            let gate = MicGate {
                permission,
                request: || false,
            };
            install(model.clone(), shared.clone(), gate, cx);
            let service = Self {
                model,
                shared,
                handle,
            };
            service.settle(cx);
            service
        }

        fn follow(&self, cx: &mut App) {
            self.model.update(cx, |model, _| {
                model.follow(&self.shared);
            });
        }

        /// Follows the service until `phrase` has a result.
        fn result(&self, phrase: &mut Phrase, cx: &mut App) -> Result<String, String> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                self.follow(cx);
                if let Some(result) = phrase.take(cx) {
                    return result;
                }
                assert!(Instant::now() < deadline, "no result");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Follows the service once it took everything sent before.
        fn settle(&self, cx: &mut App) {
            let (done, wait) = std::sync::mpsc::channel();
            assert!(self.shared.run(move |_| done.send(()).unwrap()));
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            // The snapshot follows the answer of a call; the second trip waits for the first's.
            self.handle.dismiss_language_hint().unwrap();
            self.handle.dismiss_language_hint().unwrap();
            self.follow(cx);
        }
    }

    fn granted() -> Permission {
        Permission::Granted
    }

    fn busy() -> Result<String, String> {
        Err(t!("settings.dictation.voice_phrase_busy"))
    }

    #[gpui::test]
    fn no_model_opens_the_dictation_and_off_is_absent(cx: &mut TestAppContext) {
        let rig = rig("phrase-setup");
        let mut phrase = Phrase::default();
        let service = cx.update(|cx| {
            let service = Service::start(&rig, granted, cx);
            assert_eq!(phrase.mic(cx), Mic::NeedsSetup);
            phrase.click(cx).unwrap();
            assert!(!cx.has_global::<Opened>(), "not within the click");
            service
        });
        cx.update(|cx| {
            assert_eq!(cx.global::<Opened>().0, [ID]);
            service.settle(cx);
            assert_eq!(service.handle.snapshot().probe_asked, None);
            drop(lock(&service.shared.running).take());
            service.follow(cx);
            assert_eq!(phrase.mic(cx), Mic::Absent);
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn the_second_view_is_busy_and_the_first_gets_its_end(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-two");
            rig.install();
            let service = Service::start(&rig, granted, cx);
            let (mut a, mut b) = (Phrase::default(), Phrase::default());
            a.click(cx).unwrap();
            assert_eq!(a.mic(cx), Mic::Listening, "before the service answers");
            service.settle(cx);
            assert_eq!((a.mic(cx), b.mic(cx)), (Mic::Listening, Mic::Idle));
            b.click(cx).unwrap();
            assert_eq!(service.result(&mut b, cx), busy());
            service.settle(cx);
            assert_eq!(a.mic(cx), Mic::Listening, "b's end leaves it");
            a.click(cx).unwrap();
            let nothing = Err(t!("settings.dictation.voice_phrase_nothing"));
            assert_eq!(service.result(&mut a, cx), nothing);
            service.settle(cx);
            assert_eq!((a.take(cx), b.take(cx)), (None, None));
            assert_eq!(service.handle.snapshot().probe, None, "nothing is kept");
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_dictation_that_starts_drops_it_and_refuses_the_next(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-dictation");
            rig.install();
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            service.settle(cx);
            service.handle.start_recording().unwrap();
            service.settle(cx);
            assert_eq!((phrase.take(cx), phrase.mic(cx)), (None, Mic::Idle));
            phrase.click(cx).unwrap();
            assert_eq!(service.result(&mut phrase, cx), busy());
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_cancel_ends_the_listening_and_no_result_comes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-cancel");
            rig.install();
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            phrase.cancel(cx);
            service.settle(cx);
            assert_eq!(service.handle.snapshot().probe, None);
            assert_eq!((phrase.take(cx), phrase.mic(cx)), (None, Mic::Idle));
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_blocked_microphone_refuses_the_click_and_opens_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-blocked");
            rig.install();
            let blocked = || Permission::Missing { can_request: false };
            let service = Service::start(&rig, blocked, cx);
            let mut phrase = Phrase::default();
            let why = phrase.click(cx).unwrap_err();
            assert_eq!(why, t!("settings.dictation.voice_phrase_mic_blocked"));
            service.settle(cx);
            assert_eq!(phrase.mic(cx), Mic::Idle);
            assert_eq!(service.handle.snapshot().probe_asked, None);
            service.handle.shutdown();
        });
    }
}
