//! Keep the Mac awake while it is switched on (a quick-strip button, a command, the CLI and MCP).
//! `service` holds the logic and must not import gpui; `ui` holds the quick-strip button.

pub mod service;
pub mod ui;

use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Feature};

use service::{Awake, Caffeinate, Spawner};

pub const SET: &str = "awake.set";
pub const STATUS: &str = "awake.status";

/// The feature. Running means the button and the commands work; keep awake itself is off at
/// every start and when the feature stops.
pub struct AwakeFeature {
    awake: Arc<Mutex<Awake>>,
    running: bool,
}

impl Default for AwakeFeature {
    fn default() -> Self {
        Self::with_spawner(Box::new(Caffeinate))
    }
}

impl AwakeFeature {
    pub fn with_spawner(spawner: Box<dyn Spawner>) -> Self {
        Self {
            awake: Arc::new(Mutex::new(Awake::new(spawner))),
            running: false,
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
            },
            CommandSpec {
                name: STATUS.into(),
                description: "Whether the Mac is kept awake: `on`.".into(),
                params: json!({ "type": "object", "properties": {} }),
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
                let on = lock(&self.awake)
                    .set(on)
                    .map_err(|error| anyhow::anyhow!("cannot start caffeinate: {error}"))?;
                Ok(json!({ "on": on }))
            }
            STATUS => Ok(json!({ "on": lock(&self.awake).is_on() })),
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
