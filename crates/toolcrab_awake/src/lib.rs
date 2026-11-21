//! Keep the Mac awake while it is switched on (a quick-strip button, a command, the CLI and MCP).
//! `service` holds the logic and must not import gpui; `ui` holds the quick-strip button.

pub mod service;
pub mod ui;
pub mod ui_contract;

use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::notice::{Activity, Glyph, Notifier, Priority};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs};

use service::{Awake, Spawner, SystemAwake};

pub const SET: &str = "awake.set";
pub const STATUS: &str = "awake.status";
/// The compact activity on the closed island while keep awake is on (a coffee icon).
pub const ACTIVITY: &str = "awake.keep";

/// The feature. Running means the button and the commands work; keep awake itself is off at
/// every start and when the feature stops.
pub struct AwakeFeature {
    awake: Arc<Mutex<Awake>>,
    running: bool,
    notifier: Notifier,
}

impl Default for AwakeFeature {
    fn default() -> Self {
        Self::with_spawner(Box::new(SystemAwake))
    }
}

impl AwakeFeature {
    pub fn with_spawner(spawner: Box<dyn Spawner>) -> Self {
        Self {
            awake: Arc::new(Mutex::new(Awake::new(spawner))),
            running: false,
            notifier: Notifier::default(),
        }
    }

    /// Shows the coffee activity through `notifier` while keep awake is on.
    pub fn with_notifier(mut self, notifier: Notifier) -> Self {
        self.notifier = notifier;
        self
    }

    fn show_activity(&self, on: bool) {
        if on {
            self.notifier.set_activity(Activity {
                id: ACTIVITY,
                glyph: Glyph::Coffee,
                text: None,
                priority: Priority::Normal,
                left: None,
            });
        } else {
            self.notifier.clear_activity(ACTIVITY);
        }
    }

    /// A read handle for the UI.
    pub fn awake_handle(&self) -> AwakeHandle {
        AwakeHandle {
            awake: self.awake.clone(),
        }
    }
}

/// Cheap-to-clone read access to the keep-awake state.
#[derive(Clone)]
pub struct AwakeHandle {
    awake: Arc<Mutex<Awake>>,
}

impl AwakeHandle {
    pub fn is_on(&self) -> bool {
        lock(&self.awake).is_on()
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
        "A button that keeps the Mac and its display awake while it is on."
    }

    fn start(&mut self) -> Result<()> {
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) {
        self.running = false;
        let _ = lock(&self.awake).set(Some(false));
        self.show_activity(false);
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec {
                name: SET.into(),
                description:
                    "Keep the Mac awake (on) or let it sleep again (off); without `on` it toggles. \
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
                description: "Whether the Mac is kept awake: `on`.".into(),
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
                let result = lock(&self.awake).set(on);
                let on = match result {
                    Ok(on) => on,
                    Err(error) => {
                        self.show_activity(lock(&self.awake).is_on());
                        bail!("cannot start caffeinate: {error}");
                    }
                };
                self.show_activity(on);
                Ok(json!({ "on": on }))
            }
            STATUS => {
                // A caffeinate that ended by itself also takes the activity away here.
                let on = lock(&self.awake).is_on();
                self.show_activity(on);
                Ok(json!({ "on": on }))
            }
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
        assert!(run(&mut feature, SET, json!({ "on": true })).is_err());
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
