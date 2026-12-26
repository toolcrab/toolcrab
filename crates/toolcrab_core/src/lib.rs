//! Core building blocks shared by all features: the `Feature` trait, the `Registry` that
//! starts, stops and dispatches commands to features, the app `Settings` and the `setting`
//! registry that describes them, a safe file write, a kept or moved-aside copy of a broken file, the config migrations (`migrate`),
//! a feature's versioned JSON file (`VersionedFile`), the watcher `lease` of a sampler thread and
//! the `notice` channel from features to the closed island and the `duck` hold that lowers
//! other apps while one records, the shared watch and read of selections in other apps and the
//! press of an app's own Copy (`selection`), a stored choice of items from a list (`choice`), days
//! for lists grouped by day (`calendar`) and where a floating panel opens (`PanelPlace`).
//! Knows nothing about UI, and reaches the OS only through `toolcrab_platform`.

pub mod calendar;
pub mod choice;
mod commands;
pub mod duck;
mod files;
pub mod lease;
mod migrate;
pub mod notice;
mod panel;
pub mod selection;
pub mod setting;
mod settings;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
mod versioned;

pub use commands::{
    AgentLabel, Caller, CallerId, Command, CommandError, CommandSpec, Effect, ErrorCode, Gate,
    LogArgs, Rules, When, acting_agent, as_agent, validate_args,
};
pub use files::{
    has_broken_copy, keep_bytes_as, keep_copy, keep_copy_as, kept_copies, move_aside,
    write_atomically,
};
pub use migrate::{Migrated, Step, VERSION_KEY, migrate, move_key, remove_key, rename_key};
pub use panel::PanelPlace;
pub use settings::{Loaded, Settings, ThemeMode};
pub use versioned::{MovedAside, VersionedFile};

use anyhow::Result;
use serde_json::Value;
use toolcrab_platform::Capability;

/// A `Feature::prepare` job.
pub type Prepare = Box<dyn FnOnce() + Send>;

/// Name of the built-in command that lists all available commands.
pub const COMMANDS_COMMAND: &str = "commands";

/// One independent piece of the app (clipboard history, volume mixer, ...).
///
/// Threading contract: every method runs on the main (UI) thread and must not block.
/// Slow work (polling, audio, disk) belongs on the feature service's own thread.
pub trait Feature {
    /// Stable unique id, used in settings and logs (for example `"clipboard"`).
    fn id(&self) -> &'static str;

    /// English name for agents and the CLI (`toolcrab.capabilities`); the settings window
    /// shows `features.<id>.name` from the locale files.
    fn name(&self) -> &'static str {
        self.id()
    }

    /// English one-line description for agents and the CLI; the settings window shows
    /// `features.<id>.description`.
    fn description(&self) -> &'static str {
        ""
    }

    /// The capability the feature needs (`None`: none). Where the session lacks it, the
    /// feature, its settings page and its options are not shown at all.
    fn needs(&self) -> Option<Capability> {
        None
    }

    /// Whether this session offers `capability` to the feature (its `needs`, a command's
    /// `Rules::needs`).
    fn offers(&self, capability: Option<Capability>) -> bool {
        toolcrab_platform::capabilities().offers(capability)
    }

    /// Whether this session offers what the feature `needs`. An unavailable feature never
    /// starts and offers no command.
    fn available(&self) -> bool {
        self.offers(self.needs())
    }

    /// While available with a limit in this session: the key of the UI text that says it.
    fn limit(&self) -> Option<&'static str> {
        self.needs()
            .and_then(|capability| toolcrab_platform::capabilities().get(capability).limit())
    }

    /// Whether its `[features]` switch is a privacy setting, which an agent needs the user's
    /// leave to change (turning the feature off would hide or drop what the user relies on).
    fn private_switch(&self) -> bool {
        false
    }

    /// Starts the feature. On error the feature counts as stopped.
    fn start(&mut self) -> Result<()>;

    /// Stops the feature and releases what `start` acquired.
    fn stop(&mut self);

    /// Commands this feature offers while running. Names start with `<id>.`.
    fn commands(&self) -> Vec<CommandSpec> {
        Vec::new()
    }

    /// A slow reading `handle(command)` would otherwise do on the main thread, for the caller
    /// to run on a worker right before dispatching it; `None`: nothing to prepare. Must only
    /// read: the command may still be refused.
    fn prepare(&self, _command: &Command) -> Option<Prepare> {
        None
    }

    /// Runs one of `commands()`. The registry has already checked the name and validated the
    /// arguments against the spec.
    fn handle(&mut self, command: Command) -> Result<Value> {
        anyhow::bail!("unknown command `{}`", command.name)
    }
}

/// What the settings window shows about one feature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub running: bool,
    /// `Feature::private_switch`.
    pub private_switch: bool,
    /// `Feature::needs`.
    pub needs: Option<Capability>,
    /// `Feature::available`.
    pub available: bool,
    /// `Feature::limit`.
    pub limit: Option<&'static str>,
}

impl FeatureInfo {
    pub fn of(feature: &dyn Feature, running: bool) -> Self {
        Self {
            id: feature.id(),
            name: feature.name(),
            description: feature.description(),
            running,
            private_switch: feature.private_switch(),
            needs: feature.needs(),
            available: feature.available(),
            limit: feature.limit(),
        }
    }
}

/// Holds all registered features and whether each one is running.
#[derive(Default)]
pub struct Registry {
    entries: Vec<Entry>,
}

struct Entry {
    feature: Box<dyn Feature>,
    running: bool,
}

impl Registry {
    /// Adds a feature in the stopped state. Call `sync` to start it.
    pub fn register(&mut self, feature: Box<dyn Feature>) {
        self.entries.push(Entry {
            feature,
            running: false,
        });
    }

    /// Starts every enabled and available feature that is not running and stops every running
    /// feature that is disabled. Calling it again with the same `enabled` changes nothing.
    ///
    /// Returns `(feature id, error)` for each feature that failed to start, in registration
    /// order; those stay stopped, the others are still synced. A feature enabled earlier that
    /// failed is retried, so the list can name features other than the one just changed.
    pub fn sync(&mut self, enabled: &dyn Fn(&str) -> bool) -> Vec<(&'static str, anyhow::Error)> {
        let mut errors = Vec::new();
        for entry in &mut self.entries {
            let id = entry.feature.id();
            let want = enabled(id) && entry.feature.available();
            if want && !entry.running {
                match entry.feature.start() {
                    Ok(()) => {
                        log::info!("feature {id} started");
                        entry.running = true;
                    }
                    Err(error) => {
                        errors.push((id, error.context(format!("feature `{id}` failed to start"))))
                    }
                }
            } else if !want && entry.running {
                entry.feature.stop();
                log::info!("feature {id} stopped");
                entry.running = false;
            }
        }
        errors
    }

    /// Every registered feature, in registration order.
    pub fn features(&self) -> Vec<FeatureInfo> {
        self.entries
            .iter()
            .map(|entry| FeatureInfo::of(entry.feature.as_ref(), entry.running))
            .collect()
    }

    /// Whether the feature with this id is registered and running.
    pub fn is_running(&self, id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.running && entry.feature.id() == id)
    }

    /// Specs of the built-in `commands` command and of every command of running features.
    pub fn commands(&self) -> Vec<CommandSpec> {
        let mut specs = vec![commands_spec()];
        for entry in self.entries.iter().filter(|entry| entry.running) {
            let feature = &entry.feature;
            specs.extend(
                feature
                    .commands()
                    .into_iter()
                    .filter(|spec| feature.offers(spec.rules.needs)),
            );
        }
        specs
    }

    /// The warm-up the running feature that owns `command` asks for (`Feature::prepare`).
    pub fn prepare(&self, command: &Command) -> Option<Prepare> {
        let (feature_id, _) = command.name.split_once('.')?;
        self.entries
            .iter()
            .find(|entry| entry.running && entry.feature.id() == feature_id)?
            .feature
            .prepare(command)
    }

    /// Validates and runs a command. `commands` is built in; any other name is routed by the
    /// part before the first dot to the feature with that id.
    pub fn dispatch(&mut self, command: Command) -> Result<Value, CommandError> {
        use ErrorCode::*;
        if command.name == COMMANDS_COMMAND {
            validate_args(&commands_spec(), &command.args)
                .map_err(|message| CommandError::new(InvalidArgs, message))?;
            return Ok(serde_json::to_value(self.commands()).expect("specs are plain JSON"));
        }
        let Some((feature_id, _)) = command.name.split_once('.') else {
            let message = format!("unknown command `{}`", command.name);
            return Err(CommandError::new(UnknownCommand, message));
        };
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.feature.id() == feature_id)
        else {
            return Err(CommandError::new(
                UnknownFeature,
                format!("unknown feature `{feature_id}`"),
            ));
        };
        if !entry.running {
            if let Some(capability) = entry.feature.needs().filter(|_| !entry.feature.available()) {
                let what = format!("feature `{feature_id}`");
                return Err(CommandError::unsupported(&what, capability));
            }
            let message = not_running_message(feature_id);
            return Err(CommandError::new(FeatureNotRunning, message));
        }
        let Some(spec) = entry
            .feature
            .commands()
            .into_iter()
            .find(|spec| spec.name == command.name)
        else {
            let message = format!("unknown command `{}`", command.name);
            return Err(CommandError::new(UnknownCommand, message));
        };
        if let Some(capability) = spec.rules.needs
            && !entry.feature.offers(Some(capability))
        {
            let what = format!("command `{}`", spec.name);
            return Err(CommandError::unsupported(&what, capability));
        }
        validate_args(&spec, &command.args)
            .map_err(|message| CommandError::new(InvalidArgs, message))?;
        entry
            .feature
            .handle(command)
            .map_err(|error| CommandError::new(error_code(&error), format!("{error:#}")))
    }
}

/// `Internal` for a feature error caused by an IO error (a file or system call failed), else
/// `Failed`.
fn error_code(error: &anyhow::Error) -> ErrorCode {
    if error.chain().any(|cause| cause.is::<std::io::Error>()) {
        ErrorCode::Internal
    } else {
        ErrorCode::Failed
    }
}

/// Says what is off and how it gets turned on.
fn not_running_message(id: &str) -> String {
    format!(
        "feature `{id}` is not running: it is turned off or did not start. Turn it on with \
         `settings.set features.{id} true`, or ask the user to turn it on in Settings → Modules."
    )
}

fn commands_spec() -> CommandSpec {
    CommandSpec::without_params(
        COMMANDS_COMMAND,
        "List every available command with its parameters.",
        Effect::ReadOnly,
    )
}

#[cfg(test)]
pub(crate) use testing::TempDir;

/// A test directory guard; see `testing::TempDir`.
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> TempDir {
    TempDir::new(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    type Log = Rc<RefCell<Vec<String>>>;

    /// Records every `start` / `stop` call into a shared log, e.g. `"a:start"`. Its `start`
    /// fails while the shared `fail` flag is set.
    struct FakeFeature {
        id: &'static str,
        fail: Rc<Cell<bool>>,
        log: Log,
    }

    impl Feature for FakeFeature {
        fn id(&self) -> &'static str {
            self.id
        }

        fn start(&mut self) -> Result<()> {
            self.log.borrow_mut().push(format!("{}:start", self.id));
            if self.fail.get() {
                anyhow::bail!("boom");
            }
            Ok(())
        }

        fn stop(&mut self) {
            self.log.borrow_mut().push(format!("{}:stop", self.id));
        }

        fn commands(&self) -> Vec<CommandSpec> {
            vec![
                CommandSpec {
                    name: format!("{}.echo", self.id),
                    description: "Echo".into(),
                    params: serde_json::json!({
                        "type": "object",
                        "properties": { "text": { "type": "string" } },
                        "required": ["text"],
                    }),
                    effect: Effect::ReadOnly,
                    rules: Default::default(),
                },
                CommandSpec::without_params(&format!("{}.fail", self.id), "Fail", Effect::Changes),
                CommandSpec::without_params(&format!("{}.io", self.id), "IO", Effect::Changes),
            ]
        }

        fn prepare(&self, command: &Command) -> Option<Prepare> {
            command
                .name
                .ends_with(".io")
                .then(|| Box::new(|| ()) as Prepare)
        }

        fn handle(&mut self, command: Command) -> Result<Value> {
            self.log
                .borrow_mut()
                .push(format!("{}:handle", command.name));
            if command.name.ends_with(".fail") {
                anyhow::bail!("it failed");
            }
            if command.name.ends_with(".io") {
                let cause = std::io::Error::other("disk gone");
                return Err(anyhow::Error::new(cause).context("cannot write"));
            }
            Ok(command.args["text"].clone())
        }
    }

    /// A feature that keeps the default `commands` and `handle`.
    struct Bare;

    impl Feature for Bare {
        fn id(&self) -> &'static str {
            "bare"
        }

        fn start(&mut self) -> Result<()> {
            Ok(())
        }

        fn stop(&mut self) {}
    }

    /// A registry with one fake per id. Returns the shared log and one `fail` flag per id.
    fn registry(ids: &[&'static str]) -> (Registry, Log, Vec<Rc<Cell<bool>>>) {
        let log = Log::default();
        let mut registry = Registry::default();
        let mut flags = Vec::new();
        for &id in ids {
            let fail = Rc::new(Cell::new(false));
            flags.push(fail.clone());
            registry.register(Box::new(FakeFeature {
                id,
                fail,
                log: log.clone(),
            }));
        }
        (registry, log, flags)
    }

    #[test]
    fn only_a_running_feature_that_asks_for_a_warmup_gets_one() {
        let (mut registry, log, _) = registry(&["a"]);
        registry.register(Box::new(Bare));
        let prepares = |registry: &Registry, name: &str| {
            registry
                .prepare(&Command::new(name, serde_json::json!({})))
                .is_some()
        };
        assert!(!prepares(&registry, "a.io"), "not running yet");
        assert!(registry.sync(&|_| true).is_empty());
        assert!(prepares(&registry, "a.io"));
        assert!(!prepares(&registry, "a.echo"), "nothing to prepare");
        assert!(!prepares(&registry, "bare.io"), "the default asks for none");
        for name in ["nope.io", "io", "", COMMANDS_COMMAND] {
            assert!(!prepares(&registry, name), "{name}");
        }
        assert!(
            !log.borrow().iter().any(|entry| entry.ends_with(":handle")),
            "preparing runs no command"
        );
        registry.sync(&|_| false);
        assert!(!prepares(&registry, "a.io"), "stopped");
    }

    #[test]
    fn sync_with_zero_features_does_nothing() {
        let mut registry = Registry::default();
        assert!(registry.sync(&|_| true).is_empty());
        assert!(registry.sync(&|_| false).is_empty());
    }

    /// A feature this OS cannot run (`available` false).
    struct Missing(Log);

    impl Feature for Missing {
        fn id(&self) -> &'static str {
            "missing"
        }

        fn needs(&self) -> Option<Capability> {
            Some(Capability::ColorPick)
        }

        fn available(&self) -> bool {
            false
        }

        fn start(&mut self) -> Result<()> {
            self.0.borrow_mut().push("missing:start".into());
            Ok(())
        }

        fn stop(&mut self) {}

        fn commands(&self) -> Vec<CommandSpec> {
            vec![CommandSpec::without_params(
                "missing.do",
                "Does it.",
                Effect::Changes,
            )]
        }
    }

    #[test]
    fn an_unavailable_feature_never_starts_offers_no_command_and_says_so() {
        let (mut registry, log, _) = registry(&["a"]);
        registry.register(Box::new(Missing(log.clone())));
        assert!(registry.sync(&|_| true).is_empty(), "not a start failure");
        assert_eq!(*log.borrow(), ["a:start"]);
        assert!(!registry.is_running("missing"));
        assert!(
            !registry
                .commands()
                .iter()
                .any(|spec| spec.name == "missing.do")
        );
        let infos = registry.features();
        assert_eq!(
            infos.iter().map(|info| info.available).collect::<Vec<_>>(),
            [true, false]
        );
        let (code, message) = code(registry.dispatch(Command::new("missing.do", json!({}))));
        assert_eq!(code, ErrorCode::Unsupported);
        assert_eq!(
            message,
            "feature `missing` is not available on this system: it needs the `color_pick` \
             capability"
        );
        assert!(!log.borrow().iter().any(|line| line.starts_with("missing")));
    }

    /// A feature that needs `needs` (or nothing) of the session `session`, through the default
    /// `available`.
    struct Gated {
        id: &'static str,
        needs: Option<Capability>,
        session: Rc<Cell<toolcrab_platform::Capabilities>>,
        log: Log,
    }

    impl Feature for Gated {
        fn id(&self) -> &'static str {
            self.id
        }

        fn needs(&self) -> Option<Capability> {
            self.needs
        }

        fn offers(&self, capability: Option<Capability>) -> bool {
            self.session.get().offers(capability)
        }

        fn start(&mut self) -> Result<()> {
            self.log.borrow_mut().push(format!("{}:start", self.id));
            Ok(())
        }

        fn stop(&mut self) {
            self.log.borrow_mut().push(format!("{}:stop", self.id));
        }
    }

    #[test]
    fn a_feature_whose_capability_is_absent_never_starts_nor_is_reported_running() {
        use toolcrab_platform::{Capabilities, Support};
        for absent in Capability::ALL {
            let without = Capabilities::ALL.with(absent, Support::Absent);
            let session = Rc::new(Cell::new(without));
            // What requires the absent one is not offered either.
            let lacks = |id: &str| {
                Capability::ALL
                    .into_iter()
                    .find(|capability| capability.name() == id)
                    .is_some_and(|capability| !without.offers(Some(capability)))
            };
            let log = Log::default();
            let mut registry = Registry::default();
            registry.register(Box::new(Gated {
                id: "free",
                needs: None,
                session: session.clone(),
                log: log.clone(),
            }));
            for needs in Capability::ALL {
                registry.register(Box::new(Gated {
                    id: needs.name(),
                    needs: Some(needs),
                    session: session.clone(),
                    log: log.clone(),
                }));
            }
            let check = |registry: &Registry| {
                assert!(!registry.is_running(absent.name()), "{absent:?}");
                for info in registry.features() {
                    let lacking = lacks(info.id);
                    assert_eq!(info.running, !lacking, "{} without {absent:?}", info.id);
                    assert_eq!(info.available, !lacking, "{} without {absent:?}", info.id);
                }
            };
            assert!(registry.sync(&|_| true).is_empty());
            check(&registry);
            let started = format!("{}:start", absent.name());
            assert!(!log.borrow().contains(&started), "{absent:?}");
            let lacking = Capability::ALL.iter().filter(|c| lacks(c.name())).count();
            assert_eq!(
                log.borrow().len(),
                Capability::ALL.len() + 1 - lacking,
                "the others start"
            );
            session.set(Capabilities::ALL);
            registry.sync(&|_| true);
            assert!(
                registry.is_running(absent.name()),
                "offered again: it starts"
            );
            session.set(Capabilities::ALL.with(absent, Support::Absent));
            registry.sync(&|_| true);
            check(&registry);
            let stopped = format!("{}:stop", absent.name());
            let log = log.borrow();
            assert!(
                log[log.len() - lacking..].contains(&stopped),
                "taken away: it stops"
            );
        }
    }

    #[test]
    fn registered_feature_is_not_started_before_sync() {
        let (_registry, log, _) = registry(&["a"]);
        assert!(log.borrow().is_empty());
    }

    #[test]
    fn starts_enabled_features_only() {
        let (mut registry, log, _) = registry(&["a", "b", "c"]);
        let errors = registry.sync(&|id| id != "b");
        assert!(errors.is_empty());
        assert_eq!(*log.borrow(), ["a:start", "c:start"]);
    }

    #[test]
    fn stops_disabled_running_features() {
        let (mut registry, log, _) = registry(&["a", "b"]);
        registry.sync(&|_| true);
        registry.sync(&|id| id == "b");
        assert_eq!(*log.borrow(), ["a:start", "b:start", "a:stop"]);
    }

    #[test]
    fn sync_is_idempotent() {
        let (mut registry, log, _) = registry(&["a", "b"]);
        registry.sync(&|id| id == "a");
        registry.sync(&|id| id == "a");
        registry.sync(&|_| false);
        registry.sync(&|_| false);
        assert_eq!(*log.borrow(), ["a:start", "a:stop"]);
    }

    #[test]
    fn stopped_feature_starts_again() {
        let (mut registry, log, _) = registry(&["a"]);
        registry.sync(&|_| true);
        registry.sync(&|_| false);
        registry.sync(&|_| true);
        assert_eq!(*log.borrow(), ["a:start", "a:stop", "a:start"]);
    }

    #[test]
    fn interleaved_enable_disable_of_two_features_in_registration_order() {
        let (mut registry, log, _) = registry(&["a", "b"]);
        registry.sync(&|id| id == "a");
        registry.sync(&|id| id == "b");
        registry.sync(&|_| true);
        registry.sync(&|id| id == "b");
        registry.sync(&|_| false);
        assert_eq!(
            *log.borrow(),
            [
                "a:start", // a on
                "a:stop", "b:start", // a off, b on
                "a:start", // both on
                "a:stop",  // only b
                "b:stop",  // none
            ]
        );
    }

    #[test]
    fn failed_start_returns_error_naming_the_feature_and_others_still_start() {
        let (mut registry, log, flags) = registry(&["bad", "good"]);
        flags[0].set(true);
        let errors = registry.sync(&|_| true);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, "bad");
        assert_eq!(errors[0].1.to_string(), "feature `bad` failed to start");
        assert_eq!(errors[0].1.root_cause().to_string(), "boom");
        assert_eq!(*log.borrow(), ["bad:start", "good:start"]);
    }

    #[test]
    fn enabling_one_feature_reports_only_the_retried_failing_one_under_its_own_id() {
        let (mut registry, _, flags) = registry(&["audio", "timer", "color"]);
        flags[0].set(true);
        // Launch: audio fails and stays enabled but stopped; timer is off.
        let errors = registry.sync(&|id| id != "timer");
        assert_eq!(
            errors.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            ["audio"]
        );
        // The user turns timer on: audio is retried and fails again, timer runs.
        let errors = registry.sync(&|_| true);
        assert_eq!(
            errors.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            ["audio"]
        );
        assert!(!errors.iter().any(|(id, _)| *id == "timer"));
        assert!(registry.is_running("timer"));
        assert!(registry.is_running("color"));
        assert!(!registry.is_running("audio"));
        // Turning timer off again also reports audio only, and stops timer.
        let errors = registry.sync(&|id| id != "timer");
        assert_eq!(
            errors.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            ["audio"]
        );
        assert!(!registry.is_running("timer"));
    }

    #[test]
    fn several_failing_features_each_get_their_own_id_in_registration_order() {
        let (mut registry, _, flags) = registry(&["a", "b", "c"]);
        flags[0].set(true);
        flags[2].set(true);
        let errors = registry.sync(&|_| true);
        let ids: Vec<_> = errors.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(errors[1].1.to_string(), "feature `c` failed to start");
        assert!(registry.is_running("b"));
    }

    #[test]
    fn failed_feature_stays_stopped_so_disable_does_not_call_stop() {
        let (mut registry, log, flags) = registry(&["bad"]);
        flags[0].set(true);
        registry.sync(&|_| true);
        registry.sync(&|_| false);
        assert_eq!(*log.borrow(), ["bad:start"]);
    }

    #[test]
    fn failed_feature_starts_on_later_sync_once_it_stops_failing() {
        let (mut registry, log, flags) = registry(&["flaky"]);
        flags[0].set(true);
        assert_eq!(registry.sync(&|_| true).len(), 1);
        flags[0].set(false);
        assert!(registry.sync(&|_| true).is_empty());
        // Now running: another sync must not start it a third time.
        registry.sync(&|_| true);
        assert_eq!(*log.borrow(), ["flaky:start", "flaky:start"]);
    }

    use serde_json::json;

    fn names(specs: &[CommandSpec]) -> Vec<&str> {
        specs.iter().map(|spec| spec.name.as_str()).collect()
    }

    fn code(result: Result<Value, CommandError>) -> (ErrorCode, String) {
        let error = result.unwrap_err();
        (error.code, error.message)
    }

    #[test]
    fn commands_lists_builtin_first_then_running_features_only() {
        let (mut registry, _, _) = registry(&["a", "b"]);
        assert_eq!(names(&registry.commands()), ["commands"]);
        registry.sync(&|id| id == "b");
        assert_eq!(
            names(&registry.commands()),
            ["commands", "b.echo", "b.fail", "b.io"]
        );
        registry.sync(&|_| true);
        assert_eq!(
            names(&registry.commands()),
            [
                "commands", "a.echo", "a.fail", "a.io", "b.echo", "b.fail", "b.io"
            ]
        );
    }

    #[test]
    fn failed_feature_has_no_commands_listed() {
        let (mut registry, _, flags) = registry(&["a"]);
        flags[0].set(true);
        registry.sync(&|_| true);
        assert_eq!(names(&registry.commands()), ["commands"]);
    }

    #[test]
    fn builtin_commands_returns_the_spec_list_as_json() {
        let (mut registry, _, _) = registry(&["a"]);
        registry.sync(&|_| true);
        let result = registry
            .dispatch(Command::new("commands", json!({})))
            .unwrap();
        assert_eq!(result, serde_json::to_value(registry.commands()).unwrap());
        assert_eq!(result[1]["name"], "a.echo");
    }

    #[test]
    fn builtin_commands_rejects_arguments() {
        let (mut registry, _, _) = registry(&[]);
        let (code, message) = code(registry.dispatch(Command::new("commands", json!({ "x": 1 }))));
        assert_eq!(
            (code, message.as_str()),
            (ErrorCode::InvalidArgs, "unknown parameter `x`")
        );
    }

    #[test]
    fn dispatch_routes_to_the_feature_and_returns_its_result() {
        let (mut registry, log, _) = registry(&["a", "b"]);
        registry.sync(&|_| true);
        let result = registry.dispatch(Command::new("b.echo", json!({ "text": "hi ✓" })));
        assert_eq!(result, Ok(json!("hi ✓")));
        assert_eq!(log.borrow().last().unwrap(), "b.echo:handle");
    }

    #[test]
    fn dispatch_errors_have_distinct_codes() {
        let (mut registry, log, _) = registry(&["a", "off"]);
        registry.sync(&|id| id == "a");
        let cases = [
            ("nope", ErrorCode::UnknownCommand, "unknown command `nope`"),
            ("", ErrorCode::UnknownCommand, "unknown command ``"),
            (
                "zzz.list",
                ErrorCode::UnknownFeature,
                "unknown feature `zzz`",
            ),
            (".echo", ErrorCode::UnknownFeature, "unknown feature ``"),
            ("A.echo", ErrorCode::UnknownFeature, "unknown feature `A`"),
            (
                "off.echo",
                ErrorCode::FeatureNotRunning,
                "feature `off` is not running: it is turned off or did not start. Turn it on with \
                 `settings.set features.off true`, or ask the user to turn it on in Settings → \
                 Modules.",
            ),
            (
                "a.nope",
                ErrorCode::UnknownCommand,
                "unknown command `a.nope`",
            ),
            ("a.", ErrorCode::UnknownCommand, "unknown command `a.`"),
            (
                "a.echo.x",
                ErrorCode::UnknownCommand,
                "unknown command `a.echo.x`",
            ),
        ];
        for (name, want_code, want_message) in cases {
            let (code, message) =
                code(registry.dispatch(Command::new(name, json!({ "text": "x" }))));
            assert_eq!(
                (code, message.as_str()),
                (want_code, want_message),
                "{name:?}"
            );
        }
        assert!(
            !log.borrow().iter().any(|line| line.contains("handle")),
            "no feature saw a bad command: {:?}",
            log.borrow()
        );
    }

    #[test]
    fn invalid_args_never_reach_the_feature() {
        let (mut registry, log, _) = registry(&["a"]);
        registry.sync(&|_| true);
        let (code, message) = code(registry.dispatch(Command::new("a.echo", json!({}))));
        assert_eq!(code, ErrorCode::InvalidArgs);
        assert_eq!(message, "missing required parameter `text`");
        assert_eq!(*log.borrow(), ["a:start"]);
    }

    #[test]
    fn feature_error_becomes_failed_with_its_message() {
        let (mut registry, _, _) = registry(&["a"]);
        registry.sync(&|_| true);
        let (code, message) = code(registry.dispatch(Command::new("a.fail", json!({}))));
        assert_eq!((code, message.as_str()), (ErrorCode::Failed, "it failed"));
    }

    #[test]
    fn feature_error_from_an_io_error_is_internal() {
        let (mut registry, _, _) = registry(&["a"]);
        registry.sync(&|_| true);
        let (code, message) = code(registry.dispatch(Command::new("a.io", json!({}))));
        assert_eq!(
            (code, message.as_str()),
            (ErrorCode::Internal, "cannot write: disk gone")
        );
    }

    #[test]
    fn stopped_feature_is_not_running_again() {
        let (mut registry, _, _) = registry(&["a"]);
        registry.sync(&|_| true);
        registry.sync(&|_| false);
        let (code, _) = code(registry.dispatch(Command::new("a.echo", json!({ "text": "x" }))));
        assert_eq!(code, ErrorCode::FeatureNotRunning);
    }

    #[test]
    fn feature_with_default_commands_offers_none() {
        let mut registry = Registry::default();
        registry.register(Box::new(Bare));
        registry.sync(&|_| true);
        assert_eq!(names(&registry.commands()), ["commands"]);
        let (code, _) = code(registry.dispatch(Command::new("bare.x", json!({}))));
        assert_eq!(code, ErrorCode::UnknownCommand);
        let error = Bare.handle(Command::new("bare.x", json!({}))).unwrap_err();
        assert_eq!(error.to_string(), "unknown command `bare.x`");
    }

    #[test]
    fn features_lists_metadata_and_running_state_in_registration_order() {
        let (mut registry, _, flags) = registry(&["a", "b", "c"]);
        flags[2].set(true);
        registry.sync(&|id| id != "b");
        let info = registry.features();
        let summary: Vec<(&str, &str, &str, bool)> = info
            .iter()
            .map(|f| (f.id, f.name, f.description, f.running))
            .collect();
        // The fakes keep the default name (the id) and an empty description.
        assert_eq!(
            summary,
            [
                ("a", "a", "", true),
                ("b", "b", "", false),
                ("c", "c", "", false)
            ]
        );
    }

    #[test]
    fn features_of_an_empty_registry() {
        assert!(Registry::default().features().is_empty());
    }

    #[test]
    fn is_running_follows_sync_and_unknown_ids_are_not_running() {
        let (mut registry, _, flags) = registry(&["a", "bad"]);
        flags[1].set(true);
        assert!(!registry.is_running("a"));
        registry.sync(&|_| true);
        assert!(registry.is_running("a"));
        assert!(!registry.is_running("bad"), "failed start");
        assert!(!registry.is_running("zzz"));
        assert!(!registry.is_running(""));
        registry.sync(&|_| false);
        assert!(!registry.is_running("a"));
    }
}
