//! Homebrew: the installed packages, which are outdated, and upgrade one, upgrade
//! all or update Homebrew, one task at a time. [`service`] holds the logic and must not import
//! gpui; [`ui`] holds the section. Agents and the CLI may only read (`homebrew.outdated`,
//! `homebrew.refresh`).

pub mod service;
pub mod ui;

use std::sync::Arc;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature};

use service::brew::SystemRunner;
use service::{Brew, Shared, State, Worker};

pub const ID: &str = "homebrew";
pub const OUTDATED: &str = "homebrew.outdated";
pub const REFRESH: &str = "homebrew.refresh";
/// The choices of the settings page for [`HomebrewSettings::check_every_hours`]; 0 means never.
pub const CHECK_CHOICES: [u32; 4] = [0, 1, 6, 24];

/// The `[homebrew]` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct HomebrewSettings {
    /// Hours between background checks; 0 checks only on show and Refresh.
    pub check_every_hours: u32,
    /// Show "N Homebrew updates" in the attention indicator.
    pub attention: bool,
}

impl Default for HomebrewSettings {
    fn default() -> Self {
        Self {
            check_every_hours: 6,
            attention: true,
        }
    }
}

/// The longest [`HomebrewSettings::check_every_hours`] a command may set: a week.
pub const MAX_CHECK_HOURS: i64 = 24 * 7;

/// The `[homebrew]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = HomebrewSettings::default();
    vec![
        SettingSpec::new(
            ID,
            "check_every_hours",
            "Check for updates",
            Kind::Integer {
                min: 0,
                max: MAX_CHECK_HOURS,
            },
            json!(defaults.check_every_hours),
            "Hours between background checks (brew outdated, read only; brew update first when \
             the package index is older than this); 0: only on open and Refresh.",
        )
        .page("Homebrew"),
        SettingSpec::new(
            ID,
            "attention",
            "Show updates in the attention indicator",
            Kind::Bool,
            json!(defaults.attention),
            toolcrab_ui::i18n::english(
                "Count the updates in the attention indicator of the menu-bar panel.",
                "Count the updates in the attention indicator of the %{tray} panel.",
            ),
        )
        .page("Homebrew"),
    ]
}

pub struct HomebrewFeature {
    shared: Arc<Shared>,
    worker: Option<Worker>,
}

impl Default for HomebrewFeature {
    fn default() -> Self {
        Self::with_shared(Arc::new(Shared::new(Box::new(SystemRunner))))
    }
}

impl HomebrewFeature {
    fn with_shared(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            worker: None,
        }
    }

    pub fn homebrew_handle(&self) -> HomebrewHandle {
        HomebrewHandle {
            shared: self.shared.clone(),
        }
    }
}

/// Cheap-to-clone access for the UI.
#[derive(Clone)]
pub struct HomebrewHandle {
    shared: Arc<Shared>,
}

impl HomebrewHandle {
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }
}

/// Both read through `brew outdated` and `brew info`, which download Homebrew's package index
/// when its local copy is missing, so they are declared open-world; they install nothing.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::without_params(
            OUTDATED,
            "List outdated Homebrew packages from the last check. These are the installed \
             packages that have a newer version; it checks first when there was no check. Installs and upgrades nothing.",
            Effect::ReadOnly,
        )
        .reaching_out(),
        CommandSpec::without_params(
            REFRESH,
            "Check Homebrew for outdated packages again and list them. It reads the installed \
             and outdated packages, after `brew update` when the package index is older than the \
             check interval; installs and upgrades nothing.",
            Effect::ReadOnly,
        )
        .reaching_out(),
    ]
}

/// The CLI table of the outdated packages, pinned ones and dependencies marked.
pub fn outdated_table(state: &State) -> String {
    let rows: Vec<_> = state.packages.iter().filter(|p| p.outdated()).collect();
    if rows.is_empty() {
        return ui::logic::UP_TO_DATE.into();
    }
    let mut text = format!(
        "{:<28}  {:<7}  {:<14}  LATEST\n",
        "NAME", "KIND", "INSTALLED"
    );
    for package in rows {
        let latest = package.latest.as_deref().unwrap_or_default();
        let marks: Vec<&str> = [
            (package.pinned, "pinned"),
            (package.dependency, "dependency"),
        ]
        .into_iter()
        .filter_map(|(on, mark)| on.then_some(mark))
        .collect();
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!("  ({})", marks.join(", "))
        };
        text.push_str(&format!(
            "{:<28}  {:<7}  {:<14}  {latest}{marks}\n",
            package.full_name,
            package.kind.name(),
            package.installed,
        ));
    }
    text.trim_end().to_string()
}

fn poll() -> Value {
    json!({ "poll": { "command": OUTDATED, "args": {} } })
}

fn outdated_value(shared: &Shared) -> Result<Value> {
    let state = shared.state();
    if state.brew == Brew::Missing {
        bail!("{}", service::Refusal::NotInstalled);
    }
    if state.checking {
        return Ok(poll());
    }
    if state.checked_at.is_none() {
        if let Some(error) = state.check_error {
            bail!("{error}");
        }
        return Ok(if shared.refresh() {
            poll()
        } else {
            json!({ "outdated": [], "count": 0, "text": "Homebrew is busy; ask again when it is done." })
        });
    }
    let outdated: Vec<Value> = state
        .packages
        .iter()
        .filter(|package| package.outdated())
        .map(|package| {
            json!({
                "name": package.full_name,
                "kind": package.kind,
                "installed": package.installed,
                "latest": package.latest,
                "pinned": package.pinned,
                "dependency": package.dependency,
            })
        })
        .collect();
    let checked_at = state
        .checked_at
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_secs());
    let mut value = json!({
        "outdated": outdated,
        "count": state.upgradable(),
        "checked_at": checked_at,
        "text": outdated_table(&state),
    });
    if let Some(error) = &state.check_error {
        value["text"] = json!(failed_check_text(error, &state));
        value["error"] = json!(format!("the last check failed: {error}"));
    }
    Ok(value)
}

/// The text after a failed check: the failure first, then the list of the check before it;
/// an empty list is never called up to date.
fn failed_check_text(error: &service::CheckError, state: &State) -> String {
    let failure = format!("The last check failed: {error}");
    if !state.packages.iter().any(|package| package.outdated()) {
        return failure;
    }
    format!(
        "{failure}\nOutdated at the check before it:\n{}",
        outdated_table(state)
    )
}

/// Decision record: `docs/adr/0085-homebrew-processes.md`.
fn refresh_value(shared: &Shared) -> Result<Value> {
    if shared.state().brew == Brew::Missing {
        shared.refresh();
        return Ok(poll());
    }
    if !shared.refresh() && !shared.state().checking {
        bail!("{}", service::Refusal::Busy);
    }
    Ok(poll())
}

impl Feature for HomebrewFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::Homebrew)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Homebrew"
    }

    fn description(&self) -> &'static str {
        "Outdated Homebrew packages, with Upgrade and Update Homebrew."
    }

    fn start(&mut self) -> Result<()> {
        self.worker = Some(Worker::start(self.shared.clone())?);
        Ok(())
    }

    fn stop(&mut self) {
        self.worker = None;
    }

    fn commands(&self) -> Vec<CommandSpec> {
        specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        if self.worker.is_none() {
            bail!("the homebrew feature is not running");
        }
        match command.name.as_str() {
            OUTDATED => outdated_value(&self.shared),
            REFRESH => refresh_value(&self.shared),
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use service::tests::{FakeRunner, wait_for};
    use toolcrab_core::Registry;

    fn registry() -> (Registry, Arc<Shared>, Arc<FakeRunner>) {
        let (shared, runner) = service::tests::shared();
        let mut registry = Registry::default();
        registry.register(Box::new(HomebrewFeature::with_shared(shared.clone())));
        assert!(registry.sync(&|_| true).is_empty());
        (registry, shared, runner)
    }

    fn run(registry: &mut Registry, name: &str) -> Result<Value, String> {
        registry
            .dispatch(Command::new(name, json!({})))
            .map_err(|error| error.message)
    }

    /// Asks `name`, then follows the polls like the CLI does.
    fn settle(registry: &mut Registry, name: &str) -> Result<Value, String> {
        let mut answer = run(registry, name)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while let Some(command) = answer["poll"]["command"].as_str() {
            assert!(std::time::Instant::now() < deadline, "polling too long");
            let command = command.to_string();
            std::thread::sleep(std::time::Duration::from_millis(5));
            answer = run(registry, &command)?;
        }
        Ok(answer)
    }

    #[test]
    fn outdated_checks_first_then_lists_with_versions_and_pins() {
        let (mut registry, _, _) = registry();
        let first = run(&mut registry, OUTDATED).unwrap();
        assert_eq!(first["poll"]["command"], OUTDATED, "nothing read yet");
        let listed = settle(&mut registry, OUTDATED).unwrap();
        let names: Vec<&str> = listed["outdated"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["fetcher", "lang@3", "viewer-app"]);
        assert_eq!(listed["count"], 2, "the pinned one is not counted");
        assert_eq!(listed["outdated"][2]["kind"], "cask");
        assert_eq!(listed["outdated"][1]["pinned"], true);
        assert_eq!(listed["outdated"][1]["dependency"], true);
        assert_eq!(listed["outdated"][0]["dependency"], false);
        let text = listed["text"].as_str().unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.len(),
            4,
            "the header and every outdated package: {text}"
        );
        assert!(
            lines[1].starts_with("fetcher") && lines[1].ends_with("2.0"),
            "{text}"
        );
        assert!(
            lines[2].starts_with("lang@3") && lines[2].ends_with("3.3  (pinned, dependency)"),
            "{text}"
        );
        assert!(lines[3].ends_with("5.0"), "{text}");
        assert!(listed["checked_at"].as_u64().unwrap() > 0);
    }

    #[test]
    fn the_table_keeps_dependencies_and_marks_each_package_once() {
        let package =
            |name: &str, latest: Option<&str>, pinned, dependency| service::parse::Package {
                name: name.into(),
                full_name: name.into(),
                kind: service::brew::Kind::Formula,
                installed: "1".into(),
                latest: latest.map(str::to_string),
                pinned,
                desc: None,
                dependency,
            };
        let state = State {
            packages: vec![
                package("app", Some("2"), false, false),
                package("lib", Some("2"), false, true),
                package("held", Some("2"), true, false),
                package("current-lib", None, false, true),
            ],
            ..State::default()
        };
        let text = outdated_table(&state);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.len(),
            4,
            "the current dependency is not outdated: {text}"
        );
        assert!(
            lines[1].starts_with("app") && lines[1].ends_with("  2"),
            "{text}"
        );
        assert!(lines[2].ends_with("2  (dependency)"), "{text}");
        assert!(lines[3].ends_with("2  (pinned)"), "{text}");
        let only_current = State {
            packages: vec![package("current-lib", None, false, true)],
            ..State::default()
        };
        assert_eq!(outdated_table(&only_current), ui::logic::UP_TO_DATE);
    }

    #[test]
    fn refresh_reads_again_and_answers_with_the_new_list() {
        let (mut registry, _, runner) = registry();
        settle(&mut registry, OUTDATED).unwrap();
        *runner.outdated.lock().unwrap() = service::tests::ok(r#"{"formulae": [], "casks": []}"#);
        let fresh = settle(&mut registry, REFRESH).unwrap();
        assert_eq!(fresh["count"], 0);
        assert_eq!(fresh["text"], ui::logic::UP_TO_DATE);
        assert_eq!(runner.reads.lock().unwrap().len(), 4);
    }

    #[test]
    fn without_brew_both_commands_say_so() {
        let (mut registry, _, runner) = registry();
        *runner.brew.lock().unwrap() = None;
        let error = settle(&mut registry, REFRESH).unwrap_err();
        assert!(error.contains("https://brew.sh"), "{error}");
        let error = run(&mut registry, OUTDATED).unwrap_err();
        assert!(error.contains("not installed"), "{error}");
    }

    #[test]
    fn a_failed_first_check_is_an_error_and_a_later_one_a_warning() {
        let (mut registry, shared, runner) = registry();
        let failing = service::brew::Output {
            code: Some(1),
            stderr: "Error: offline".into(),
            ..Default::default()
        };
        *runner.outdated.lock().unwrap() = failing.clone();
        let error = settle(&mut registry, OUTDATED).unwrap_err();
        assert!(error.contains("offline"), "{error}");
        *runner.outdated.lock().unwrap() = service::tests::ok(service::parse::tests::OUTDATED);
        settle(&mut registry, REFRESH).unwrap();
        *runner.outdated.lock().unwrap() = failing;
        let listed = settle(&mut registry, REFRESH).unwrap();
        assert_eq!(listed["count"], 2, "the last good list");
        assert!(listed["error"].as_str().unwrap().contains("offline"));
        let text = listed["text"].as_str().unwrap();
        let (first, rest) = text.split_once('\n').unwrap();
        assert!(first.starts_with("The last check failed: "), "{text}");
        assert!(first.contains("offline"), "{text}");
        assert_eq!(
            rest,
            format!(
                "Outdated at the check before it:\n{}",
                outdated_table(&shared.state())
            )
        );
    }

    #[test]
    fn a_failed_check_after_an_empty_list_never_says_up_to_date() {
        let (mut registry, _, runner) = registry();
        *runner.outdated.lock().unwrap() = service::tests::ok(r#"{"formulae": [], "casks": []}"#);
        let fresh = settle(&mut registry, OUTDATED).unwrap();
        assert_eq!(fresh["text"], ui::logic::UP_TO_DATE);
        assert_eq!(fresh.get("error"), None);
        *runner.outdated.lock().unwrap() = service::brew::Output {
            code: Some(1),
            stderr: "Error: offline".into(),
            ..Default::default()
        };
        let listed = settle(&mut registry, REFRESH).unwrap();
        let text = listed["text"].as_str().unwrap();
        assert!(text.starts_with("The last check failed: "), "{text}");
        assert!(text.contains("offline") && !text.contains('\n'), "{text}");
        assert!(!text.contains(ui::logic::UP_TO_DATE), "{text}");
        assert_eq!(listed["count"], 0);
        assert!(listed["error"].as_str().unwrap().contains("offline"));
    }

    #[test]
    fn refresh_is_refused_while_an_operation_runs() {
        let (mut registry, shared, runner) = registry();
        let (_release, hold) = std::sync::mpsc::channel();
        *runner.hold.lock().unwrap() = Some(hold);
        shared.start(service::brew::Action::UpgradeAll).unwrap();
        wait_for("the stream", || !runner.streams.lock().unwrap().is_empty());
        let error = run(&mut registry, REFRESH).unwrap_err();
        assert!(error.contains("wait"), "{error}");
        shared.cancel();
    }

    #[test]
    fn there_is_no_upgrade_command_and_a_stopped_feature_answers_nothing() {
        let names: Vec<String> = specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, [OUTDATED, REFRESH]);
        let (shared, runner) = service::tests::shared();
        let mut feature = HomebrewFeature::with_shared(shared);
        assert!(feature.handle(Command::new(OUTDATED, json!({}))).is_err());
        assert!(runner.reads.lock().unwrap().is_empty());
    }

    #[test]
    fn the_settings_default_to_six_hours_and_attention_on() {
        let mut settings = toolcrab_core::Settings::default();
        let section = settings.section::<HomebrewSettings>(ID).unwrap();
        assert_eq!(section, HomebrewSettings::default());
        assert_eq!((section.check_every_hours, section.attention), (6, true));
        settings.set_key(ID, "check_every_hours", 0);
        settings.set_key(ID, "attention", false);
        let section = settings.section::<HomebrewSettings>(ID).unwrap();
        assert_eq!((section.check_every_hours, section.attention), (0, false));
        assert!(CHECK_CHOICES.contains(&0) && CHECK_CHOICES.contains(&6));
    }

    /// Reads this Mac's Homebrew (read only: `brew outdated` and `brew info --installed`) and
    /// prints counts only:
    /// `cargo test -p toolcrab_homebrew -- --ignored read_this_mac --nocapture`.
    #[test]
    #[ignore = "runs the real brew (read only) for a manual comparison"]
    fn read_this_mac() {
        use service::brew::{INSTALLED_ARGS, OUTDATED_ARGS, READ_TIMEOUT, Runner};
        let runner = SystemRunner;
        let brew = runner.locate().expect("brew is installed");
        let never = std::sync::atomic::AtomicBool::new(false);
        let started = std::time::Instant::now();
        let old = runner
            .read(&brew, &OUTDATED_ARGS, READ_TIMEOUT, &never)
            .unwrap();
        let all = runner
            .read(&brew, &INSTALLED_ARGS, READ_TIMEOUT, &never)
            .unwrap();
        let took = started.elapsed();
        assert_eq!((old.code, all.code), (Some(0), Some(0)));
        let outdated = service::parse::outdated(&old.stdout).unwrap();
        let packages = service::parse::merge(
            service::parse::installed(&all.stdout).unwrap(),
            outdated.clone(),
        );
        let count = |kind| packages.iter().filter(|p| p.kind == kind).count();
        println!(
            "{} installed ({} formulae, {} casks), {} outdated, {} upgradable, {} pinned, \
             {} with a description; read in {took:?}",
            packages.len(),
            count(service::brew::Kind::Formula),
            count(service::brew::Kind::Cask),
            outdated.len(),
            packages.iter().filter(|p| p.upgradable()).count(),
            packages.iter().filter(|p| p.pinned).count(),
            packages.iter().filter(|p| p.desc.is_some()).count(),
        );
        assert!(
            packages
                .iter()
                .all(|p| service::brew::valid_name(&p.full_name))
        );
    }
}
