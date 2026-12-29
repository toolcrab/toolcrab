//! The dictation's real parts: the system's microphone, output, clipboard and folders.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use toolcrab_core::duck::Ducking;
use toolcrab_core::notice::Notifier;
use toolcrab_fetch::UreqHttp;
use toolcrab_platform::{AwakeGuard, Capability};
use toolcrab_speech::arbiter::Arbiter;

use crate::{
    CpalMicrophone, CpalSpeaker, Deps, HEARD_SOUND, HttpFetch, ID, KeepAwake, ModelRewriter,
    SystemClock, SystemOutlet, TextService, WhisperEngines, lock, random_part, system_call_mode,
};

/// The keep-awake of a recording: its own inhibition, apart from the user's keep-awake switch;
/// nothing where this session cannot keep the machine awake.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
struct SystemAwake {
    offered: fn() -> bool,
    take: Take,
    held: Mutex<Option<Held>>,
}

/// Takes a keep-awake; an error is already logged with its detail.
type Take = Box<dyn Fn() -> Result<Box<dyn AwakeGuard>> + Send>;

struct Held {
    guard: Box<dyn AwakeGuard>,
    /// Taken after an end by itself, and not yet seen to last until a check.
    on_trial: bool,
}

impl SystemAwake {
    fn new() -> Self {
        Self {
            offered: || toolcrab_platform::capabilities().offers(Some(Capability::KeepAwake)),
            take: Box::new(toolcrab_platform::keep_awake),
            held: Mutex::default(),
        }
    }

    fn taken(&self, on_trial: bool) -> Option<Held> {
        let guard = (self.take)().ok()?;
        Some(Held { guard, on_trial })
    }
}

impl KeepAwake for SystemAwake {
    fn hold(&self, on: bool) {
        let mut slot = lock(&self.held);
        if let Some(mut held) = slot.take() {
            held.guard.end();
        }
        if on && (self.offered)() {
            *slot = self.taken(false);
        }
    }

    /// The guard logs why it ended. One taken again that does not last until the next check is
    /// not replaced.
    fn check(&self) {
        let mut slot = lock(&self.held);
        let Some(held) = slot.as_mut() else {
            return;
        };
        if !held.guard.has_ended() {
            held.on_trial = false;
            return;
        }
        let again = !held.on_trial;
        *slot = None;
        if again {
            *slot = self.taken(true);
        }
    }
}

/// The real parts, the folders under the app's data folder, over `text`, the app's text model
/// service.
pub fn system_deps(
    notifier: Notifier,
    ducking: Ducking,
    arbiter: Arbiter,
    text: TextService,
) -> Result<Deps> {
    let data = toolcrab_platform::app_dirs()?.data;
    let models = data.join("models");
    toolcrab_platform::keep_out_of_backups(&models);
    Ok(Deps {
        rewriter: Arc::new(ModelRewriter::new(text.clone())),
        text,
        root: data.join(ID),
        models,
        microphone: Box::new(CpalMicrophone),
        speaker: Box::new(CpalSpeaker),
        engines: Box::new(WhisperEngines),
        fetch: Arc::new(HttpFetch(UreqHttp::new())),
        outlet: Box::new(SystemOutlet::new()?),
        clock: Arc::new(SystemClock),
        random: Box::new(random_part),
        glances: Box::new(notifier),
        keep_awake: Box::new(SystemAwake::new()),
        ducking,
        call_mode: system_call_mode(),
        sounder: Box::new(toolcrab_platform::SystemSounder(HEARD_SOUND)),
        memory: toolcrab_platform::machine_facts().memory,
        arbiter,
    })
}

#[cfg(test)]
mod tests {
    use toolcrab_core::testing::{capture_logs, logged_here as all_logged_here};
    use toolcrab_platform::linux::awake::{Ended, Held as PlatformGuard, Hold};

    use super::*;

    const ENDED: &str = "keep awake ended by itself: the bus stream closed";
    const NOT_STARTED: &str = "keep awake did not start: refused";

    #[derive(Default)]
    struct System {
        taken: usize,
        released: usize,
        /// The current hold was dropped by the system.
        dropped: bool,
        refuses: bool,
        /// How many lines this thread had logged before the test, which may share its thread.
        logged_before: usize,
    }

    /// A hold under the platform's own guard, which logs an end by itself.
    struct FakeHold(Arc<Mutex<System>>);

    impl Hold for FakeHold {
        fn ended(&mut self) -> Option<Ended> {
            lock(&self.0).dropped.then_some(Ended::Closed)
        }

        fn release(&mut self) {
            lock(&self.0).released += 1;
        }
    }

    /// The keep-awake over a fake system that logs a refusal as [`toolcrab_platform::keep_awake`]
    /// does.
    fn awake() -> (SystemAwake, Arc<Mutex<System>>) {
        capture_logs();
        let system = Arc::new(Mutex::new(System {
            logged_before: all_logged_here().len(),
            ..System::default()
        }));
        let asked = system.clone();
        let take = move || -> Result<Box<dyn AwakeGuard>> {
            let mut now = lock(&asked);
            now.taken += 1;
            if now.refuses {
                log::warn!("{NOT_STARTED}");
                anyhow::bail!("refused");
            }
            now.dropped = false;
            Ok(Box::new(PlatformGuard::new(FakeHold(asked.clone()))))
        };
        let awake = SystemAwake {
            offered: || true,
            take: Box::new(take),
            held: Mutex::default(),
        };
        (awake, system)
    }

    fn drop_hold(system: &Mutex<System>) {
        lock(system).dropped = true;
    }

    fn taken(system: &Mutex<System>) -> usize {
        lock(system).taken
    }

    fn logged(system: &Mutex<System>) -> Vec<String> {
        all_logged_here().split_off(lock(system).logged_before)
    }

    #[test]
    fn a_keep_awake_that_ends_by_itself_is_logged_once_and_taken_again() {
        let (awake, system) = awake();
        awake.hold(true);
        awake.check();
        assert_eq!(taken(&system), 1);
        drop_hold(&system);
        awake.check();
        assert_eq!(taken(&system), 2);
        awake.check();
        awake.check();
        assert_eq!(taken(&system), 2, "the new one lasts");
        assert_eq!(logged(&system), [ENDED]);
        awake.hold(false);
        assert_eq!(lock(&system).released, 1, "the stop ends the new one");
    }

    #[test]
    fn each_end_of_one_that_lasted_is_logged_and_taken_again() {
        let (awake, system) = awake();
        awake.hold(true);
        for ends in 1..=3 {
            drop_hold(&system);
            awake.check();
            awake.check();
            assert_eq!(taken(&system), 1 + ends);
            assert_eq!(logged(&system), vec![ENDED; ends]);
        }
    }

    #[test]
    fn a_failed_second_take_is_one_more_line_and_the_last_attempt() {
        let (awake, system) = awake();
        awake.hold(true);
        drop_hold(&system);
        lock(&system).refuses = true;
        for _ in 0..5 {
            awake.check();
        }
        assert_eq!(taken(&system), 2);
        assert_eq!(logged(&system), [ENDED, NOT_STARTED]);
        awake.hold(false);
        lock(&system).refuses = false;
        awake.hold(true);
        assert_eq!(taken(&system), 3, "the next recording asks again");
    }

    #[test]
    fn one_taken_again_that_ends_before_the_next_check_is_the_last_attempt() {
        let (awake, system) = awake();
        awake.hold(true);
        for _ in 0..5 {
            drop_hold(&system);
            awake.check();
        }
        assert_eq!(taken(&system), 2);
        assert_eq!(logged(&system), [ENDED, ENDED]);
    }

    #[test]
    fn a_normal_recording_takes_one_and_logs_nothing() {
        let (awake, system) = awake();
        awake.check();
        assert_eq!(taken(&system), 0, "nothing records");
        awake.hold(true);
        awake.check();
        awake.hold(false);
        awake.check();
        assert_eq!((taken(&system), lock(&system).released), (1, 1));
        assert!(logged(&system).is_empty());
    }

    #[test]
    fn a_session_that_offers_none_is_not_asked() {
        let (mut awake, system) = awake();
        awake.offered = || false;
        awake.hold(true);
        awake.check();
        assert_eq!(taken(&system), 0);
        assert!(logged(&system).is_empty());
    }
}
