//! Keep the computer awake ([`toolcrab_platform::keep_awake`]) while it is switched on (a
//! quick-strip button, a command, the CLI and MCP).
//! [`service`] holds the logic and must not import gpui; [`ui`] holds the quick-strip button and
//! [`ui_contract`] the attention item of a switch-on that failed or did not last.

pub mod service;
pub mod ui;
pub mod ui_contract;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, anyhow, bail};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde_json::{Value, json};
use toolcrab_core::notice::{Activity, Glyph, Notifier, Priority};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs, Logged};

use service::{Awake, Failure, Problem, Spawner, SystemAwake};

pub const SET: &str = "awake.set";
pub const STATUS: &str = "awake.status";
/// The compact activity on the closed island while keep awake is on (a coffee icon).
pub const ACTIVITY: &str = "awake.keep";

/// The feature. Running means the button and the commands work; keep awake itself is off at
/// every start and when the feature stops.
pub struct AwakeFeature {
    handle: AwakeHandle,
    running: bool,
}

impl Default for AwakeFeature {
    fn default() -> Self {
        Self::with_spawner(Box::new(SystemAwake))
    }
}

impl AwakeFeature {
    pub fn with_spawner(spawner: Box<dyn Spawner>) -> Self {
        Self {
            handle: AwakeHandle {
                awake: Arc::new(Mutex::new(Awake::new(spawner))),
                notifier: Notifier::default(),
                observers: Arc::default(),
            },
            running: false,
        }
    }

    /// Shows the coffee activity through `notifier` while keep awake is on.
    pub fn with_notifier(mut self, notifier: Notifier) -> Self {
        self.handle.notifier = notifier;
        self
    }

    pub fn awake_handle(&self) -> AwakeHandle {
        self.handle.clone()
    }
}

/// Cheap-to-clone access to the keep-awake state. Every read and change also sets the coffee
/// activity to the real state, so the strip and the buttons never disagree.
#[derive(Clone)]
pub struct AwakeHandle {
    awake: Arc<Mutex<Awake>>,
    notifier: Notifier,
    observers: Arc<Observers>,
}

/// The senders of everyone waiting for a change, by id; [`AwakeHandle::set`] may run on
/// any thread.
#[derive(Default)]
struct Observers {
    next_id: AtomicU64,
    senders: Mutex<Vec<(u64, UnboundedSender<()>)>>,
}

/// A change signal from [`AwakeHandle::changes`]; dropping it unregisters the observer.
pub struct Changes {
    id: u64,
    receiver: UnboundedReceiver<()>,
    observers: Arc<Observers>,
}

impl Changes {
    /// Waits for the next change; `None` once the signal is closed.
    pub async fn next(&mut self) -> Option<()> {
        use futures::StreamExt;
        self.receiver.next().await
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        let mut senders = self
            .observers
            .senders
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        senders.retain(|(id, _)| *id != self.id);
    }
}

impl AwakeHandle {
    /// The real state. The call that notices an end by itself also fires [`Self::changes`].
    pub fn is_on(&self) -> bool {
        let mut awake = lock(&self.awake);
        let was = awake.failure();
        let on = awake.is_on();
        let ended = awake.failure() != was;
        drop(awake);
        self.show_activity(on);
        if ended {
            self.tell_observers();
        }
        on
    }

    /// Why the last switch-on failed or did not last, until one succeeds or keep awake is
    /// switched off. An end by itself shows here once [`Self::is_on`] noticed it.
    pub fn failure(&self) -> Option<Failure> {
        lock(&self.awake).failure()
    }

    /// A signal that fires once per [`Self::set`] that flipped keep awake or changed
    /// [`Self::failure`], and once per end by itself that [`Self::is_on`] noticed, from any
    /// thread. Nothing fires at the end itself: the observer calls [`Self::is_on`] again while it
    /// is on.
    pub fn changes(&self) -> Changes {
        let (sender, receiver) = unbounded();
        let id = self.observers.next_id.fetch_add(1, Ordering::Relaxed);
        self.observers
            .senders
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((id, sender));
        Changes {
            id,
            receiver,
            observers: self.observers.clone(),
        }
    }

    fn set(&self, on: Option<bool>) -> Result<bool> {
        let mut awake = lock(&self.awake);
        let was = (awake.is_on(), awake.failure());
        let result = awake.set(on);
        let on = match &result {
            Ok(on) => *on,
            Err(_) => awake.is_on(),
        };
        let now = (on, awake.failure());
        drop(awake);
        self.show_activity(on);
        if now != was {
            self.tell_observers();
        }
        result
    }

    fn tell_observers(&self) {
        let senders = self
            .observers
            .senders
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (_, sender) in senders.iter() {
            let _ = sender.unbounded_send(());
        }
    }

    /// Sends a glance only on a change: the buttons read the state every few seconds.
    fn show_activity(&self, on: bool) {
        let shown = self
            .notifier
            .activities()
            .iter()
            .any(|activity| activity.id == ACTIVITY);
        if on == shown {
            return;
        }
        if on {
            self.notifier.set_activity(Activity {
                id: ACTIVITY,
                glyph: Glyph::Coffee,
                text: None,
                priority: Priority::Normal,
                left: None,
                attention: None,
            });
        } else {
            self.notifier.clear_activity(ACTIVITY);
        }
    }
}

fn lock(awake: &Mutex<Awake>) -> MutexGuard<'_, Awake> {
    awake
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Feature for AwakeFeature {
    fn id(&self) -> &'static str {
        "awake"
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::KeepAwake)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Keep awake"
    }

    fn description(&self) -> &'static str {
        toolcrab_ui::i18n::english(
            "A button that keeps the Mac and its display awake while it is on.",
            "A button that keeps the %{computer} and its display awake while it is on.",
        )
    }

    fn start(&mut self) -> Result<()> {
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) {
        self.running = false;
        let _ = self.handle.set(Some(false));
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec {
                name: SET.into(),
                description:
                    "Keep the computer awake (on), let it sleep (off), or toggle without `on`. \
                              Off at every start of Toolcrab."
                        .into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "on": { "type": "boolean", "description": "True (on) to keep awake, false (off) to stop; omit to toggle." },
                    },
                    "x-positional": ["on"],
                }),
                effect: Effect::Changes,
                rules: Default::default(),
            }
            .logs(LogArgs::All),
            CommandSpec {
                name: STATUS.into(),
                description: "Show whether the computer is kept awake (`on`).".into(),
                params: json!({ "type": "object", "properties": {} }),
                effect: Effect::ReadOnly,
                rules: Default::default(),
            },
        ]
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        if !self.running {
            bail!("keep awake is not running");
        }
        match command.name.as_str() {
            SET => {
                let on = command.args["on"].as_bool();
                let on = match self.handle.set(on) {
                    Ok(on) => on,
                    Err(error) => {
                        let error = anyhow!("cannot keep the machine awake: {error:#}");
                        return Err(Logged::mark(error));
                    }
                };
                let refused = self
                    .handle
                    .failure()
                    .is_some_and(|failure| failure.problem == Problem::Refused);
                if !on && refused {
                    return Err(Logged::mark(anyhow!(
                        "cannot keep the machine awake: the system refused it or ended it at \
                         once (Toolcrab's log has the detail)"
                    )));
                }
                Ok(json!({ "on": on }))
            }
            STATUS => Ok(json!({ "on": self.handle.is_on() })),
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use service::tests::FakeSpawner;

    fn feature() -> (AwakeFeature, FakeSpawner) {
        let spawner = FakeSpawner::default();
        (
            AwakeFeature::with_spawner(Box::new(spawner.clone())),
            spawner,
        )
    }

    fn run(feature: &mut AwakeFeature, name: &str, args: Value) -> Result<Value> {
        feature.handle(Command::new(name, args))
    }

    #[test]
    fn set_toggles_takes_on_and_off_and_status_follows() {
        let (mut feature, spawner) = feature();
        feature.start().unwrap();
        assert_eq!(
            run(&mut feature, STATUS, json!({})).unwrap(),
            json!({ "on": false })
        );
        assert_eq!(
            run(&mut feature, SET, json!({})).unwrap(),
            json!({ "on": true })
        );
        assert_eq!(
            run(&mut feature, SET, json!({ "on": true })).unwrap(),
            json!({ "on": true })
        );
        assert_eq!(spawner.0.lock().unwrap().spawned, 1);
        assert!(feature.awake_handle().is_on());
        assert_eq!(
            run(&mut feature, SET, json!({ "on": false })).unwrap(),
            json!({ "on": false })
        );
        assert_eq!(
            run(&mut feature, STATUS, json!({})).unwrap(),
            json!({ "on": false })
        );
    }

    #[test]
    fn disabling_the_feature_while_on_stops_the_process() {
        let (mut feature, spawner) = feature();
        feature.start().unwrap();
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        feature.stop();
        assert_eq!(spawner.0.lock().unwrap().stopped, 1);
        assert!(!feature.awake_handle().is_on());
        assert!(run(&mut feature, STATUS, json!({})).is_err(), "not running");
    }

    fn with_notifier() -> (AwakeFeature, FakeSpawner, Notifier) {
        let (feature, spawner) = feature();
        let notifier = Notifier::default();
        (feature.with_notifier(notifier.clone()), spawner, notifier)
    }

    fn activity_ids(notifier: &Notifier) -> Vec<&'static str> {
        notifier
            .activities()
            .iter()
            .map(|activity| activity.id)
            .collect()
    }

    #[test]
    fn the_coffee_activity_follows_on_off_and_toggle() {
        let (mut feature, _, notifier) = with_notifier();
        feature.start().unwrap();
        assert!(activity_ids(&notifier).is_empty());
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        assert_eq!(activity_ids(&notifier), [ACTIVITY]);
        let activity = &notifier.activities()[0];
        assert_eq!(
            (activity.glyph, activity.text.clone()),
            (Glyph::Coffee, None),
            "icon only"
        );
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        assert_eq!(
            activity_ids(&notifier),
            [ACTIVITY],
            "on twice: one activity"
        );
        run(&mut feature, SET, json!({})).unwrap();
        assert!(activity_ids(&notifier).is_empty(), "toggled off");
        run(&mut feature, SET, json!({})).unwrap();
        assert_eq!(activity_ids(&notifier), [ACTIVITY], "toggled on");
        run(&mut feature, SET, json!({ "on": false })).unwrap();
        assert!(activity_ids(&notifier).is_empty());
    }

    #[test]
    fn stopping_the_feature_clears_the_activity() {
        let (mut feature, _, notifier) = with_notifier();
        feature.start().unwrap();
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        feature.stop();
        assert!(activity_ids(&notifier).is_empty());
    }

    #[test]
    fn a_failed_start_shows_no_activity() {
        let (mut feature, spawner, notifier) = with_notifier();
        feature.start().unwrap();
        spawner.0.lock().unwrap().fail = true;
        let error = run(&mut feature, SET, json!({ "on": true })).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot keep the machine awake: the desktop refused to keep the machine awake: \
             org.example.Error: denied (os error 13)",
            "an agent gets the whole detail"
        );
        assert!(activity_ids(&notifier).is_empty());
    }

    #[test]
    fn a_process_that_ended_by_itself_clears_the_activity_at_the_next_status() {
        let (mut feature, spawner, notifier) = with_notifier();
        feature.start().unwrap();
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        spawner.0.lock().unwrap().exit = true;
        assert_eq!(
            run(&mut feature, STATUS, json!({})).unwrap(),
            json!({ "on": false })
        );
        assert!(activity_ids(&notifier).is_empty());
    }

    #[test]
    fn what_the_buttons_read_takes_the_activity_away_once_the_process_ended_by_itself() {
        let (mut feature, spawner, notifier) = with_notifier();
        feature.start().unwrap();
        run(&mut feature, SET, json!({})).unwrap();
        let handle = feature.awake_handle();
        assert!(handle.is_on());
        assert_eq!(activity_ids(&notifier), [ACTIVITY]);
        spawner.0.lock().unwrap().exit = true;
        assert!(!handle.is_on(), "the buttons read off");
        assert!(activity_ids(&notifier).is_empty(), "the strip agrees");
        assert_eq!(
            run(&mut feature, SET, json!({})).unwrap(),
            json!({ "on": true }),
            "the next click starts it again"
        );
        assert_eq!(activity_ids(&notifier), [ACTIVITY]);
        let log = spawner.0.lock().unwrap();
        assert_eq!((log.spawned, log.stopped), (2, 0));
    }

    #[test]
    fn a_process_that_ends_at_once_is_an_error_off_on_every_surface_and_each_click_starts_one() {
        let (mut feature, spawner, notifier) = with_notifier();
        feature.start().unwrap();
        spawner.0.lock().unwrap().exit_at_once = true;
        for (click, args) in [(1, json!({})), (2, json!({ "on": true })), (3, json!({}))] {
            assert_eq!(
                run(&mut feature, SET, args).unwrap_err().to_string(),
                "cannot keep the machine awake: the system refused it or ended it at once \
                 (Toolcrab's log has the detail)",
                "click {click}"
            );
            let failure = feature.awake_handle().failure().unwrap();
            assert_eq!(
                (failure.problem, failure.number),
                (Problem::Refused, click as u64),
                "click {click}: the attention item"
            );
            assert!(activity_ids(&notifier).is_empty(), "click {click}: strip");
            assert!(!feature.awake_handle().is_on(), "click {click}: buttons");
            assert_eq!(
                run(&mut feature, STATUS, json!({})).unwrap(),
                json!({ "on": false })
            );
            assert_eq!(spawner.0.lock().unwrap().spawned, click);
        }
        assert_eq!(spawner.0.lock().unwrap().stopped, 0);
    }

    #[test]
    fn only_what_the_system_refused_is_marked_as_logged() {
        let (mut feature, spawner) = feature();
        let off = run(&mut feature, SET, json!({ "on": true })).unwrap_err();
        assert!(!off.is::<Logged>(), "nobody has logged this one: {off}");
        feature.start().unwrap();
        spawner.0.lock().unwrap().fail = true;
        let failed = run(&mut feature, SET, json!({ "on": true })).unwrap_err();
        assert!(failed.is::<Logged>(), "{failed}");
        spawner.0.lock().unwrap().fail = false;
        spawner.0.lock().unwrap().exit_at_once = true;
        let ended = run(&mut feature, SET, json!({ "on": true })).unwrap_err();
        assert!(ended.is::<Logged>(), "{ended}");
        let unknown = run(&mut feature, "awake.none", json!({})).unwrap_err();
        assert!(!unknown.is::<Logged>(), "{unknown}");
    }

    #[test]
    fn after_a_refusal_a_switch_off_and_a_good_switch_on_answer_as_ever() {
        for (args, on) in [
            (json!({ "on": false }), false),
            (json!({ "on": true }), true),
            (json!({}), true),
        ] {
            let (mut feature, spawner) = feature();
            feature.start().unwrap();
            spawner.0.lock().unwrap().exit_at_once = true;
            run(&mut feature, SET, json!({ "on": true })).unwrap_err();
            spawner.0.lock().unwrap().exit_at_once = false;
            let answer = run(&mut feature, SET, args.clone()).unwrap();
            assert_eq!(answer, json!({ "on": on }), "{args}");
        }
    }

    #[test]
    fn an_end_after_the_answer_makes_no_later_answer_an_error() {
        for (args, on) in [
            (json!({ "on": false }), false),
            (json!({ "on": true }), true),
            (json!({}), true),
        ] {
            for noticed in [false, true] {
                let (mut feature, spawner) = feature();
                feature.start().unwrap();
                let answer = run(&mut feature, SET, json!({ "on": true })).unwrap();
                assert_eq!(answer, json!({ "on": true }));
                spawner.0.lock().unwrap().exit = true;
                if noticed {
                    let status = run(&mut feature, STATUS, json!({})).unwrap();
                    assert_eq!(status, json!({ "on": false }));
                }
                let answer = run(&mut feature, SET, args.clone()).unwrap();
                assert_eq!(answer, json!({ "on": on }), "{args}, noticed: {noticed}");
            }
        }
    }

    #[test]
    fn reading_the_state_sends_a_glance_only_when_it_changed() {
        let (mut feature, spawner, notifier) = with_notifier();
        let glances = Arc::new(Mutex::new(Vec::new()));
        let seen = glances.clone();
        notifier.connect(Box::new(move |glance| {
            seen.lock().unwrap().push(match glance {
                toolcrab_core::notice::Glance::SetActivity(_) => "set",
                toolcrab_core::notice::Glance::ClearActivity(_) => "clear",
                _ => "other",
            })
        }));
        feature.start().unwrap();
        let handle = feature.awake_handle();
        handle.is_on();
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        for _ in 0..3 {
            assert!(handle.is_on());
        }
        spawner.0.lock().unwrap().exit = true;
        for _ in 0..3 {
            assert!(!handle.is_on());
        }
        assert_eq!(*glances.lock().unwrap(), ["set", "clear"]);
    }

    #[test]
    fn a_flip_fires_each_observer_once_and_a_dropped_observer_is_removed() {
        let (mut feature, _) = feature();
        feature.start().unwrap();
        let handle = feature.awake_handle();
        let (mut first, mut second) = (handle.changes(), handle.changes());
        let fired = |changes: &mut Changes| changes.receiver.try_recv().is_ok();
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        assert!(fired(&mut first) && fired(&mut second), "both told");
        assert!(!fired(&mut first), "once");
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        assert!(
            !fired(&mut first) && !fired(&mut second),
            "same value: silent"
        );
        drop(second);
        assert_eq!(handle.observers.senders.lock().unwrap().len(), 1);
        run(&mut feature, SET, json!({})).unwrap();
        assert!(fired(&mut first), "the toggle off");
        drop(first);
        assert!(handle.observers.senders.lock().unwrap().is_empty());
    }

    #[test]
    fn an_end_by_itself_fires_each_observer_once_whoever_notices_it() {
        let (mut feature, spawner) = feature();
        feature.start().unwrap();
        let handle = feature.awake_handle();
        let mut changes = handle.changes();
        let mut fired = || changes.receiver.try_recv().is_ok();
        run(&mut feature, SET, json!({ "on": true })).unwrap();
        assert!(fired(), "on");
        assert!(handle.is_on());
        assert!(!fired(), "reading the state is silent");
        spawner.0.lock().unwrap().exit = true;
        assert_eq!(handle.failure(), None, "nobody looked yet");
        assert_eq!(
            run(&mut feature, STATUS, json!({})).unwrap(),
            json!({ "on": false })
        );
        assert!(fired(), "the status command noticed it");
        assert!(!handle.is_on());
        assert!(!fired(), "once");
        assert_eq!(
            handle.failure().map(|failure| failure.problem),
            Some(service::Problem::EndedByItself)
        );
    }

    #[test]
    fn metadata_and_commands() {
        let (feature, _) = feature();
        assert_eq!(feature.id(), "awake");
        let names: Vec<String> = feature
            .commands()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert_eq!(names, [SET, STATUS]);
    }
}
