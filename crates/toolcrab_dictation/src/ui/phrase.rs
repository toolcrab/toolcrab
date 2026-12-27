//! Hears a phrase for a field of any feature (`toolcrab_ui::phrase`) with the service's probe.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, Entity, Subscription};
use toolcrab_ui::phrase::{Hearing, Offer, PhraseSource, Phrases};

use super::DictationModel;
use super::logic::{phrase_hearing, phrase_mic_refusal, phrase_offer};
use super::section::refusal_text;
use crate::commands::mic_access;
use crate::service::DictationHandle;
use crate::{MicGate, Shared};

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
        let model = self.model.read(cx);
        phrase_offer(model.model.as_ref(), model.to_fetch)
    }

    fn set_up(&self, _: &mut App) {
        self.shared.run(|handle| {
            if let Err(error) = handle.model_download() {
                log::warn!("the speech model's download did not start: {error}");
            }
        });
    }

    fn cancel_set_up(&self, _: &mut App) {
        self.shared.run(|handle| {
            if let Err(error) = handle.model_cancel() {
                log::warn!("the speech model's download did not stop: {error}");
            }
        });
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

    use gpui::{ClickEvent, TestAppContext};
    use toolcrab_fetch::DownloadError;
    use toolcrab_platform::Permission;
    use toolcrab_speech::models::{MODELS, TURBO_Q5, VAD};
    use toolcrab_ui::phrase::{
        DownloadFailure, FailureCause, Mic, ModelState, Phrase, Setup, SetupButton, source,
    };
    use toolcrab_ui::t;
    use toolcrab_ui::testing::quiet_host;

    use super::*;
    use crate::calls::Calls;
    use crate::service::testing::{Rig, rig, settings};
    use crate::{DictationSettings, Running, lock};

    /// The installed source over a running service, which the model follows only when told.
    struct Service {
        model: Entity<DictationModel>,
        shared: Arc<Shared>,
        handle: DictationHandle,
    }

    impl Service {
        fn start(rig: &Rig, permission: fn() -> Permission, cx: &mut App) -> Self {
            cx.set_global(quiet_host());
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

        /// Whether anything the model holds changed.
        fn follow(&self, cx: &mut App) -> bool {
            self.model.update(cx, |model, _| model.follow(&self.shared))
        }

        /// Follows the service until the source offers `offer`.
        fn wait_for(&self, offer: &Offer, cx: &mut App) {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                self.follow(cx);
                let now = offered(cx);
                if now == *offer {
                    return;
                }
                assert!(Instant::now() < deadline, "{now:?}, not {offer:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn press(&self, button: SetupButton, cx: &mut App) {
            button.click(&ClickEvent::default(), cx);
            self.settle(cx);
        }

        fn choose(&self, model: &str) {
            let settings = DictationSettings {
                model: model.into(),
                ..settings()
            };
            self.handle.apply_settings(settings).unwrap();
        }

        /// The dictation turned off.
        fn turn_off(&self, cx: &mut App) {
            drop(lock(&self.shared.running).take());
            self.follow(cx);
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

        /// Follows the service once it took everything sent before; whether that changed anything.
        fn settle(&self, cx: &mut App) -> bool {
            let (done, wait) = std::sync::mpsc::channel();
            assert!(self.shared.run(move |_| done.send(()).unwrap()));
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            // The snapshot follows the answer of a call; the second trip waits for the first's.
            self.handle.dismiss_language_hint().unwrap();
            self.handle.dismiss_language_hint().unwrap();
            self.follow(cx)
        }
    }

    fn granted() -> Permission {
        Permission::Granted
    }

    fn busy() -> Result<String, String> {
        Err(t!("settings.dictation.voice_phrase_busy"))
    }

    fn offered(cx: &App) -> Offer {
        source(cx).unwrap().offer(cx)
    }

    fn missing(bytes: u64) -> Offer {
        Offer::NeedsSetup(Setup::Missing { bytes })
    }

    fn downloading(percent: u8) -> Offer {
        Offer::NeedsSetup(Setup::Downloading { percent })
    }

    fn bytes_of(id: &str) -> u64 {
        MODELS.iter().find(|model| model.id == id).unwrap().bytes
    }

    /// What `settings()` needs with an empty models folder.
    fn whole() -> u64 {
        VAD.bytes + bytes_of(&settings().model)
    }

    fn button(phrase: &Phrase, cx: &App) -> Option<SetupButton> {
        phrase.line(cx).and_then(|line| line.button)
    }

    #[gpui::test]
    fn a_click_without_the_model_shows_its_size_and_downloads_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-line");
            rig.hold_downloads(true);
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            assert_eq!(offered(cx), missing(whole()));
            assert_eq!(phrase.mic(cx), Mic::NeedsSetup);
            assert_eq!(phrase.line(cx), None, "nothing before the click");
            phrase.click(cx).unwrap();
            service.settle(cx);
            let line = phrase.line(cx).unwrap();
            let size = toolcrab_ui::i18n::bytes(whole());
            assert_eq!(line.text, t!("ui.phrase.missing", size = size));
            assert_eq!(line.button, Some(SetupButton::Download));
            let snapshot = service.handle.snapshot();
            assert_eq!(snapshot.model, ModelState::Missing, "no download");
            assert_eq!(snapshot.probe_asked, None, "nothing listens");
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn the_download_runs_from_nothing_to_ready_and_hears_only_after_a_click(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let rig = rig("phrase-download");
            rig.hold_downloads(true);
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            service.press(SetupButton::Download, cx);
            assert_eq!(offered(cx), downloading(0));
            assert_eq!(phrase.mic(cx), Mic::SettingUp);
            assert_eq!(button(&phrase, cx), Some(SetupButton::Cancel));
            rig.hold_downloads(false);
            service.wait_for(&Offer::Ready, cx);
            phrase.follow(|_| {}, cx);
            assert_eq!(phrase.line(cx).unwrap().text, t!("ui.phrase.ready"));
            assert_eq!(phrase.mic(cx), Mic::Idle);
            let snapshot = service.handle.snapshot();
            assert_eq!((snapshot.to_fetch, snapshot.probe_asked), (0, None));
            phrase.click(cx).unwrap();
            service.settle(cx);
            assert_eq!(phrase.mic(cx), Mic::Listening);
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_cancelled_download_is_missing_again_and_never_gets_ready(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-stop");
            rig.hold_downloads(true);
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            service.press(SetupButton::Download, cx);
            assert_eq!(offered(cx), downloading(0));
            service.press(SetupButton::Cancel, cx);
            let deadline = Instant::now() + Duration::from_secs(30);
            while rig.stopped_downloads() == 0 {
                service.follow(cx);
                assert_eq!(offered(cx), missing(whole()));
                assert!(Instant::now() < deadline, "the download goes on");
                std::thread::sleep(Duration::from_millis(1));
            }
            rig.hold_downloads(false);
            service.settle(cx);
            assert_eq!(offered(cx), missing(whole()));
            assert_eq!(button(&phrase, cx), Some(SetupButton::Download));
            service.press(SetupButton::Download, cx);
            service.wait_for(&Offer::Ready, cx);
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_failed_download_says_why_and_a_retry_downloads_again(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-failed");
            rig.hold_downloads(true);
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            service.press(SetupButton::Download, cx);
            rig.fail_download(DownloadError::Http(503));
            rig.hold_downloads(false);
            let why = DownloadFailure {
                cause: FailureCause::Server(503),
                detail: DownloadError::Http(503).to_string(),
            };
            service.wait_for(&Offer::NeedsSetup(Setup::Failed(why)), cx);
            assert_eq!(phrase.mic(cx), Mic::NeedsSetup);
            assert!(phrase.line(cx).unwrap().is_failure);
            assert_eq!(button(&phrase, cx), Some(SetupButton::Retry));
            rig.hold_downloads(true);
            service.press(SetupButton::Retry, cx);
            assert_eq!(offered(cx), downloading(0));
            assert_eq!(button(&phrase, cx), Some(SetupButton::Cancel));
            rig.hold_downloads(false);
            service.wait_for(&Offer::Ready, cx);
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_download_the_settings_started_shows_here_and_stops_from_here(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-elsewhere");
            rig.hold_downloads(true);
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            service.handle.model_download().unwrap();
            service.settle(cx);
            assert_eq!(offered(cx), downloading(0));
            assert_eq!(phrase.mic(cx), Mic::SettingUp);
            assert_eq!(phrase.line(cx), None, "not asked for");
            phrase.click(cx).unwrap();
            assert_eq!(button(&phrase, cx), Some(SetupButton::Cancel));
            service.press(SetupButton::Cancel, cx);
            assert_eq!(service.handle.snapshot().model, ModelState::Missing);
            assert_eq!(offered(cx), missing(whole()));
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn another_model_without_its_file_is_missing_with_its_own_size(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-switch");
            rig.install();
            let service = Service::start(&rig, granted, cx);
            let phrase = Phrase::default();
            assert_eq!(offered(cx), Offer::Ready);
            // The speech detector's file is there.
            for id in [TURBO_Q5, "turbo"] {
                service.choose(id);
                assert!(service.settle(cx), "{id}: the views hear of it");
                assert_eq!(offered(cx), missing(bytes_of(id)));
                assert_eq!(phrase.mic(cx), Mic::NeedsSetup);
            }
            service.choose(&settings().model);
            service.settle(cx);
            assert_eq!((offered(cx), phrase.mic(cx)), (Offer::Ready, Mic::Idle));
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn with_the_dictation_off_there_is_no_microphone(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-off");
            rig.hold_downloads(true);
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            assert!(phrase.line(cx).is_some());
            service.turn_off(cx);
            assert_eq!((offered(cx), phrase.mic(cx)), (Offer::Absent, Mic::Absent));
            assert_eq!(phrase.line(cx), None, "the open line goes too");
            assert_eq!(phrase.click(cx), Ok(()));
            SetupButton::Download.click(&ClickEvent::default(), cx);
            assert_eq!(phrase.line(cx), None);
            assert_eq!(service.handle.snapshot().model, ModelState::Missing);
            service.handle.shutdown();
        });
    }

    #[gpui::test]
    fn a_service_another_holder_stopped_leaves_no_microphone(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-foreign-stop");
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            phrase.click(cx).unwrap();
            assert_eq!(offered(cx), missing(whole()));
            // The module still holds its handle.
            service.handle.shutdown();
            assert!(service.follow(cx), "the views hear of it");
            assert_eq!((offered(cx), phrase.mic(cx)), (Offer::Absent, Mic::Absent));
            assert_eq!(phrase.line(cx), None);
            assert_eq!(phrase.click(cx), Ok(()));
            SetupButton::Download.click(&ClickEvent::default(), cx);
            assert_eq!(service.handle.snapshot().model, ModelState::Missing);
        });
    }

    #[gpui::test]
    fn a_dictation_turned_off_with_its_model_there_has_no_microphone(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let rig = rig("phrase-off-ready");
            rig.install();
            let service = Service::start(&rig, granted, cx);
            let mut phrase = Phrase::default();
            assert_eq!(phrase.mic(cx), Mic::Idle);
            service.turn_off(cx);
            assert_eq!((offered(cx), phrase.mic(cx)), (Offer::Absent, Mic::Absent));
            assert_eq!(phrase.click(cx), Ok(()));
            assert_eq!(service.handle.snapshot().probe_asked, None);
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
