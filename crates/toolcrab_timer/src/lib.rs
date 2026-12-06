//! Countdown timers: several at once, kept on wall-clock time across sleep and restarts,
//! shown on the closed island and signalled with a notice (a system notification when no
//! island shows it) and a sound. Stored under `<app data>/timer/`. `service` holds the logic
//! and must not import gpui; `ui` holds the section and the quick-strip item.

pub mod service;
pub mod ui;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use toolcrab_core::notice::{Notice, Notifier};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs};
use toolcrab_platform::SystemSounder;

use service::duration::{clean_label, parse_duration};
use service::retention::KeepDone;
use service::store::Store;
use service::{DONE_SOUND, Shared, SystemClock, Waiter};

pub const ID: &str = "timer";
pub const START: &str = "timer.start";
pub const LIST: &str = "timer.list";
pub const PAUSE: &str = "timer.pause";
pub const RESUME: &str = "timer.resume";
pub const ADD: &str = "timer.add";
pub const CANCEL: &str = "timer.cancel";
pub const DISMISS: &str = "timer.dismiss";
pub const RESTART: &str = "timer.restart";
pub const PIN: &str = "timer.pin";
pub const UNPIN: &str = "timer.unpin";

pub const DEFAULT_PRESETS: [i64; 5] = [5, 10, 15, 25, 45];
pub const MAX_PRESETS: usize = 8;

/// The `[timer]` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct TimerSettings {
    /// Play a system sound when a timer ends.
    pub sound: bool,
    /// The quick-strip button starts a timer this long (minutes).
    pub default_minutes: i64,
    /// The preset buttons, in minutes.
    pub presets: Vec<i64>,
    /// A `KeepDone` word: how long a finished timer stays in the list. A value that is not a
    /// string reads as an unknown word.
    #[serde(deserialize_with = "any_word")]
    pub keep_done: String,
}

fn any_word<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(
        match <Value as serde::Deserialize>::deserialize(deserializer)? {
            Value::String(word) => word,
            other => other.to_string(),
        },
    )
}

/// An unknown `keep_done` word is logged once per run.
static UNKNOWN_KEEP_LOGGED: AtomicBool = AtomicBool::new(false);

impl Default for TimerSettings {
    fn default() -> Self {
        Self {
            sound: true,
            default_minutes: 25,
            presets: DEFAULT_PRESETS.to_vec(),
            keep_done: KeepDone::default().as_config().into(),
        }
    }
}

impl TimerSettings {
    /// The presets within 1–1440 minutes, each once, at most `MAX_PRESETS`; the default
    /// presets when none is left.
    pub fn presets(&self) -> Vec<u64> {
        let mut presets: Vec<u64> = Vec::new();
        for minutes in &self.presets {
            if (1..=1440).contains(minutes) && !presets.contains(&(*minutes as u64)) {
                presets.push(*minutes as u64);
            }
        }
        presets.truncate(MAX_PRESETS);
        if presets.is_empty() {
            DEFAULT_PRESETS
                .iter()
                .map(|minutes| *minutes as u64)
                .collect()
        } else {
            presets
        }
    }

    /// The default duration, kept within 1–1440 minutes.
    pub fn default_duration(&self) -> Duration {
        Duration::from_secs(self.default_minutes.clamp(1, 1440) as u64 * 60)
    }

    /// `keep_done`; `Forever` for an unknown word, so a typo removes nothing.
    pub fn keep_done(&self) -> KeepDone {
        KeepDone::from_config(&self.keep_done).unwrap_or_else(|| {
            if !UNKNOWN_KEEP_LOGGED.swap(true, Ordering::Relaxed) {
                log::warn!("unknown `keep_done` in the [timer] section; finished timers are kept");
            }
            KeepDone::Forever
        })
    }

    /// After a config file that failed to load (`loaded` false), `keep_done` is "forever"
    /// unless `raw` holds one the user set since: a default they never chose removes nothing.
    pub fn keep_unless_chosen(mut self, loaded: bool, raw: &toolcrab_core::Settings) -> Self {
        let chosen = raw
            .other
            .get(ID)
            .is_some_and(|section| section.get("keep_done").is_some());
        if !loaded && !chosen {
            self.keep_done = KeepDone::Forever.as_config().into();
        }
        self
    }

    /// Writes into `raw` the `keep_done` that `keep_unless_chosen(false, raw)` applies when
    /// `raw` lacks it, so a file saved from `raw` keeps applying it once it loads.
    pub fn fill_unchosen(raw: &mut toolcrab_core::Settings) {
        raw.set_key_if_missing(ID, "keep_done", KeepDone::Forever.as_config());
    }
}

/// The `[timer]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = TimerSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Timer")
    };
    vec![
        spec(
            "sound",
            "Sound at the end",
            Kind::Bool,
            json!(defaults.sound),
            "Play the system sound \"Glass\" when a timer ends.",
        ),
        spec(
            "default_minutes",
            "Quick button starts",
            Kind::Integer { min: 1, max: 1440 },
            json!(defaults.default_minutes),
            "Minutes the quick-strip button starts when no timer runs.",
        ),
        spec(
            "presets",
            "Presets",
            Kind::Numbers {
                min: 1,
                max: 1440,
                max_items: MAX_PRESETS,
            },
            json!(defaults.presets),
            "Minutes for the preset buttons.",
        ),
        spec(
            "keep_done",
            "Keep finished timers",
            Kind::Enum(KeepDone::ALL.map(KeepDone::as_config).to_vec()),
            json!(defaults.keep_done),
            "How long a finished timer stays in the list (1h, 1d, 7d or forever); a pinned one \
             stays until it is removed by hand.",
        ),
    ]
}

pub struct TimerFeature {
    shared: Arc<Shared>,
    waiter: Option<Waiter>,
    #[cfg(test)]
    dir: Option<std::path::PathBuf>,
}

impl Default for TimerFeature {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared::new(
                Box::new(SystemClock),
                Box::new(SystemSounder(DONE_SOUND)),
            )),
            waiter: None,
            #[cfg(test)]
            dir: None,
        }
    }
}

impl TimerFeature {
    pub fn with_notifier(self, notifier: Notifier) -> Self {
        self.shared.set_notifier(notifier);
        self
    }

    pub fn timer_handle(&self) -> TimerHandle {
        TimerHandle {
            shared: self.shared.clone(),
        }
    }
}

/// Cheap-to-clone access for the UI.
#[derive(Clone)]
pub struct TimerHandle {
    shared: Arc<Shared>,
}

impl TimerHandle {
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub fn apply(&self, settings: &TimerSettings) {
        self.shared.set_sound(settings.sound);
        self.shared.set_keep(settings.keep_done());
    }

    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }

    /// Gets each "Timer done" notice that no island showed, on the waiter's thread.
    pub fn on_unshown(&self, callback: impl Fn(Notice) + Send + Sync + 'static) {
        self.shared.set_on_unshown(Arc::new(callback));
    }
}

fn id_spec(name: &str, description: &str, effect: Effect) -> CommandSpec {
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": { "id": { "type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "The timer's number (see timer.list)." } },
            "required": ["id"],
            "x-positional": ["id"],
        }),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::All)
}

fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: START.into(),
            description:
                "Start a timer of 1 s to 24 h; a bare number is minutes (`25`). Other durations: \
                 `90s`, `10m`, `1h20m`, or `1:30` (minutes:seconds; `1:02:03` adds hours)."
                    .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "duration": { "type": "string", "description": "How long, such as 25 (a bare number is minutes), 10m or 1:30." },
                    "label": { "type": "string", "description": "A short name (at most 60 characters)." },
                },
                "required": ["duration"],
                "x-positional": ["duration", "label"],
            }),
            effect: Effect::Changes,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec::without_params(
            LIST,
            "The timers, the newest first.",
            Effect::ReadOnly,
        ),
        id_spec(PAUSE, "Pause a running timer.", Effect::Idempotent),
        id_spec(RESUME, "Resume a paused timer.", Effect::Idempotent),
        CommandSpec {
            name: ADD.into(),
            description: "Add time to a timer. `-1m` takes time away; at least 1 s stays.".into(),
            params: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "The timer's number." },
                    "duration": { "type": "string", "description": "How much, such as 5m or -30s." },
                },
                "required": ["id", "duration"],
                "x-positional": ["id", "duration"],
            }),
            effect: Effect::Changes,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        // Throws away the time already run.
        id_spec(
            RESTART,
            "Run a timer again from its full time.",
            Effect::Changes,
        ),
        id_spec(CANCEL, "Stop and remove a timer.", Effect::Destructive),
        id_spec(DISMISS, "Remove a done timer.", Effect::Destructive),
        id_spec(
            PIN,
            "Pin a timer: once done, it stays in the list until it is removed by hand.",
            Effect::Idempotent,
        ),
        id_spec(
            UNPIN,
            "Unpin a timer: once done, it goes `timer.keep_done` after its end or the unpin.",
            Effect::Idempotent,
        ),
    ]
}

/// One timer as the commands show it.
fn describe(timer: &service::timers::Timer, now: std::time::SystemTime) -> Value {
    let state = match timer.state {
        service::timers::State::Running { .. } => "running",
        service::timers::State::Paused { .. } => "paused",
        service::timers::State::Done { .. } => "done",
    };
    json!({
        "id": timer.id,
        "label": timer.label,
        "state": state,
        "remaining": ui::logic::remaining_text(timer, now),
        "remaining_seconds": timer.remaining(now).as_secs_f64().ceil() as u64,
        "total_seconds": timer.total().as_secs(),
        "pinned": timer.pinned,
    })
}

/// A signed duration: `5m`, `-30s`.
fn signed_millis(text: &str) -> Result<i64> {
    let text = text.trim();
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let duration = parse_duration(rest).map_err(|error| anyhow!(error))?;
    Ok(sign * duration.as_millis() as i64)
}

impl Feature for TimerFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Timer"
    }

    fn description(&self) -> &'static str {
        "Countdown timers on the island, with a notice and a sound at the end."
    }

    fn start(&mut self) -> Result<()> {
        #[cfg(test)]
        let dir = self.dir.clone().expect("tests give a directory");
        #[cfg(not(test))]
        let dir = toolcrab_platform::app_dirs()?.state.join("timer");
        self.waiter = Some(Waiter::start(self.shared.clone(), Store::new(dir))?);
        Ok(())
    }

    fn stop(&mut self) {
        self.waiter = None;
    }

    fn commands(&self) -> Vec<CommandSpec> {
        specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        if self.waiter.is_none() {
            bail!("the timer is not running");
        }
        let args = &command.args;
        let shared = &self.shared;
        let id = match args.get("id") {
            None => 0,
            Some(id) => id
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .ok_or_else(|| anyhow!("`id` must be 1 to {}", u32::MAX))?,
        };
        let changed = |result: Result<(), String>| -> Result<Value> {
            result.map_err(|error| anyhow!(error))?;
            let now = shared.now();
            let timers = shared.timers();
            let timer = timers.iter().find(|timer| timer.id == id);
            Ok(timer.map_or(json!({ "id": id, "removed": true }), |timer| {
                describe(timer, now)
            }))
        };
        match command.name.as_str() {
            START => {
                let duration = parse_duration(args["duration"].as_str().unwrap_or_default())
                    .map_err(|error| anyhow!(error))?;
                let label = args["label"].as_str().and_then(clean_label);
                let id = shared
                    .change(|timers, now| timers.start(duration, label, now))
                    .map_err(|error| anyhow!(error))?;
                let now = shared.now();
                let timers = shared.timers();
                Ok(describe(
                    timers
                        .iter()
                        .find(|timer| timer.id == id)
                        .expect("just started"),
                    now,
                ))
            }
            LIST => {
                let now = shared.now();
                let timers = shared.timers();
                Ok(json!({
                    "timers": timers.iter().map(|timer| describe(timer, now)).collect::<Vec<_>>(),
                    "text": ui::logic::table(&timers, now),
                }))
            }
            PAUSE => changed(shared.change(|timers, now| timers.pause(id, now))),
            RESUME => changed(shared.change(|timers, now| timers.resume(id, now))),
            RESTART => changed(shared.change(|timers, now| timers.restart(id, now))),
            ADD => {
                let delta = signed_millis(args["duration"].as_str().unwrap_or_default())?;
                changed(shared.change(|timers, now| timers.add(id, delta, now)))
            }
            CANCEL => changed(shared.change(|timers, _| timers.cancel(id))),
            DISMISS => changed(shared.change(|timers, _| timers.dismiss(id))),
            PIN | UNPIN => {
                let pinned = command.name == PIN;
                changed(shared.change(|timers, now| timers.set_pinned(id, pinned, now)))
            }
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::Registry;
    use toolcrab_core::testing::TempDir;

    fn registry(dir: &TempDir) -> (Registry, service::tests::Rig) {
        let rig = service::tests::rig();
        let feature = TimerFeature {
            shared: rig.shared.clone(),
            waiter: None,
            dir: Some(dir.path().to_path_buf()),
        };
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| true).is_empty());
        (registry, rig)
    }

    fn run(
        registry: &mut Registry,
        name: &str,
        args: Value,
    ) -> Result<Value, toolcrab_core::CommandError> {
        registry.dispatch(Command::new(name, args))
    }

    #[test]
    fn commands_start_list_pause_add_and_remove() {
        let dir = TempDir::new("timer-commands");
        let (mut registry, rig) = registry(&dir);
        let started = run(
            &mut registry,
            START,
            json!({ "duration": "25", "label": " tea " }),
        )
        .unwrap();
        assert_eq!(started["id"], 1);
        assert_eq!(
            (started["label"].as_str(), started["remaining"].as_str()),
            (Some("tea"), Some("25:00"))
        );
        assert!(run(&mut registry, START, json!({ "duration": "0" })).is_err());
        run(&mut registry, PAUSE, json!({ "id": 1 })).unwrap();
        let added = run(&mut registry, ADD, json!({ "id": 1, "duration": "-24m" })).unwrap();
        assert_eq!(
            (added["state"].as_str(), added["remaining"].as_str()),
            (Some("paused"), Some("1:00"))
        );
        assert!(run(&mut registry, ADD, json!({ "id": 1, "duration": "x" })).is_err());
        run(&mut registry, RESUME, json!({ "id": 1 })).unwrap();
        let list = run(&mut registry, LIST, json!({})).unwrap();
        assert_eq!(list["timers"][0]["state"], "running");
        assert!(list["text"].as_str().unwrap().contains("tea"));
        assert!(
            run(&mut registry, DISMISS, json!({ "id": 1 })).is_err(),
            "not done"
        );
        assert_eq!(
            run(&mut registry, CANCEL, json!({ "id": 1 })).unwrap(),
            json!({ "id": 1, "removed": true })
        );
        assert!(
            run(&mut registry, CANCEL, json!({ "id": 1 })).is_err(),
            "unknown now"
        );
        assert!(rig.notices.lock().unwrap().is_empty());
    }

    #[test]
    fn timer_ids_out_of_u32_range_are_refused_and_never_wrap_to_another_timer() {
        use toolcrab_core::ErrorCode;
        let dir = TempDir::new("timer-id-range");
        let (mut registry, _rig) = registry(&dir);
        run(&mut registry, START, json!({ "duration": "25" })).unwrap();
        // 2^32 + 1 wrapped to 1 before.
        for name in [PAUSE, RESUME, RESTART, CANCEL, DISMISS, PIN, UNPIN] {
            for id in [json!(4_294_967_297_u64), json!(4_294_967_296_u64)] {
                let error = run(&mut registry, name, json!({ "id": id })).unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidArgs, "{name} {id}");
                assert!(error.message.contains("4294967295"), "{}", error.message);
            }
        }
        let error = run(
            &mut registry,
            ADD,
            json!({ "id": 4_294_967_297_u64, "duration": "1m" }),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs);
        for id in [json!(u64::MAX), json!(0), json!(-1), json!(i64::MIN)] {
            let error = run(&mut registry, CANCEL, json!({ "id": id })).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgs, "{id}");
        }
        // The largest valid id passes the checks and is just unknown.
        let error = run(&mut registry, CANCEL, json!({ "id": 4_294_967_295_u64 })).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed, "{}", error.message);
        let list = run(&mut registry, LIST, json!({})).unwrap();
        assert_eq!(list["timers"][0]["id"], 1, "timer 1 is untouched");
        assert_eq!(list["timers"][0]["state"], "running");
        assert_eq!(
            run(&mut registry, CANCEL, json!({ "id": 1 })).unwrap(),
            json!({ "id": 1, "removed": true })
        );
    }

    #[test]
    fn commands_pin_and_unpin_a_timer_in_any_state() {
        use toolcrab_core::ErrorCode;
        let dir = TempDir::new("timer-commands-pin");
        let (mut registry, rig) = registry(&dir);
        run(
            &mut registry,
            START,
            json!({ "duration": "5s", "label": "tea" }),
        )
        .unwrap();
        let pinned = run(&mut registry, PIN, json!({ "id": 1 })).unwrap();
        assert_eq!(
            (pinned["state"].as_str(), pinned["pinned"].as_bool()),
            (Some("running"), Some(true))
        );
        rig.clock.set(service::timers::tests::at(5));
        let again = run(&mut registry, PIN, json!({ "id": 1 })).unwrap();
        assert_eq!(
            (again["state"].as_str(), again["pinned"].as_bool()),
            (Some("done"), Some(true)),
            "twice, after its end: still pinned"
        );
        let list = run(&mut registry, LIST, json!({})).unwrap();
        assert_eq!(
            (
                list["timers"][0]["state"].as_str(),
                list["timers"][0]["pinned"].as_bool()
            ),
            (Some("done"), Some(true))
        );
        assert!(
            list["text"]
                .as_str()
                .unwrap()
                .contains("tea (set for 0:05) (pinned)")
        );
        let unpinned = run(&mut registry, UNPIN, json!({ "id": "1" }));
        assert_eq!(
            unpinned.unwrap_err().code,
            ErrorCode::InvalidArgs,
            "a string id"
        );
        assert_eq!(
            run(&mut registry, UNPIN, json!({})).unwrap_err().code,
            ErrorCode::InvalidArgs,
            "no id"
        );
        let unknown = run(&mut registry, PIN, json!({ "id": 7 })).unwrap_err();
        assert_eq!(
            (unknown.code, unknown.message.as_str()),
            (ErrorCode::Failed, "there is no timer 7")
        );
        assert_eq!(
            run(&mut registry, UNPIN, json!({ "id": 1 })).unwrap()["pinned"],
            false
        );
        let list = run(&mut registry, LIST, json!({})).unwrap();
        assert_eq!(list["timers"][0]["pinned"], false);
        assert!(!list["text"].as_str().unwrap().contains("pinned"));
    }

    #[test]
    fn unpinning_a_timer_done_long_ago_removes_nothing() {
        use service::timers::tests::at;
        let dir = TempDir::new("timer-commands-unpin-old");
        let (mut registry, rig) = registry(&dir);
        rig.shared.set_keep(KeepDone::Hour);
        run(&mut registry, START, json!({ "duration": "5s" })).unwrap();
        run(&mut registry, PIN, json!({ "id": 1 })).unwrap();
        rig.clock.set(at(5 + 30 * 86_400));
        let unpinned = run(&mut registry, UNPIN, json!({ "id": 1 })).unwrap();
        assert_eq!(
            (unpinned["state"].as_str(), unpinned["pinned"].as_bool()),
            (Some("done"), Some(false))
        );
        std::thread::sleep(Duration::from_millis(50));
        let list = run(&mut registry, LIST, json!({})).unwrap();
        assert_eq!(list["timers"][0]["id"], 1, "still listed after the unpin");
    }

    #[test]
    fn presets_and_the_default_are_kept_in_range() {
        let settings = TimerSettings {
            presets: vec![0, 5, 5, 1441, 1440, 1, 2, 3, 4, 6, 7, 8],
            default_minutes: 0,
            ..TimerSettings::default()
        };
        assert_eq!(
            settings.presets(),
            [5, 1440, 1, 2, 3, 4, 6, 7],
            "range, duplicates, at most 8"
        );
        assert_eq!(settings.default_duration(), Duration::from_secs(60));
        let none = TimerSettings {
            presets: vec![-1, 0],
            default_minutes: 99_999,
            ..TimerSettings::default()
        };
        assert_eq!(none.presets(), [5, 10, 15, 25, 45]);
        assert_eq!(none.default_duration(), Duration::from_secs(1440 * 60));
        assert_eq!(TimerSettings::default().presets(), [5, 10, 15, 25, 45]);
    }

    #[test]
    fn keep_done_reads_each_word_and_an_unknown_one_keeps_for_ever() {
        for keep in KeepDone::ALL {
            let settings = TimerSettings {
                keep_done: keep.as_config().into(),
                ..TimerSettings::default()
            };
            assert_eq!(settings.keep_done(), keep);
        }
        for word in ["", "Forever", "never", "7days", "24h", "1", " 1d", "1D"] {
            let settings = TimerSettings {
                keep_done: word.into(),
                ..TimerSettings::default()
            };
            assert_eq!(settings.keep_done(), KeepDone::Forever, "{word:?}");
        }
        assert_eq!(TimerSettings::default().keep_done(), KeepDone::Day);
    }

    /// `[timer]` as the app reads it from a config file holding `toml`.
    fn read(toml: &str) -> TimerSettings {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = TempDir::new(&format!(
            "timer-config-{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.path().join("config.toml");
        std::fs::write(&path, toml).unwrap();
        let raw = toolcrab_core::Settings::load(&path).unwrap();
        let (settings, problems) = raw.section_by_key::<TimerSettings>(ID);
        assert!(problems.is_empty(), "{problems:?}");
        settings
    }

    #[test]
    fn keep_done_from_the_file_a_missing_key_is_a_day_and_a_wrong_type_keeps_for_ever() {
        assert_eq!(read("").keep_done(), KeepDone::Day, "no section");
        assert_eq!(read("[timer]\nsound = false\n").keep_done(), KeepDone::Day);
        assert_eq!(
            read("[timer]\nkeep_done = \"7d\"\n").keep_done(),
            KeepDone::Week
        );
        for value in ["\"never\"", "7", "true", "[\"1d\"]", "{ d = 1 }"] {
            let settings = read(&format!("[timer]\nsound = false\nkeep_done = {value}\n"));
            assert_eq!(settings.keep_done(), KeepDone::Forever, "{value}");
            assert!(!settings.sound, "{value}: the other keys still read");
        }
    }

    #[test]
    fn after_a_config_that_failed_to_load_only_a_chosen_keep_done_removes() {
        let fallback = toolcrab_core::Settings::default();
        let keep = |settings: TimerSettings, loaded, raw: &toolcrab_core::Settings| {
            settings.keep_unless_chosen(loaded, raw).keep_done()
        };
        assert_eq!(
            keep(TimerSettings::default(), false, &fallback),
            KeepDone::Forever,
            "the defaults after a failed load"
        );
        assert_eq!(
            keep(TimerSettings::default(), true, &fallback),
            KeepDone::Day,
            "a file without the key"
        );
        let mut chosen = fallback.clone();
        chosen.set_key(ID, "keep_done", "1h");
        assert_eq!(
            keep(read("[timer]\nkeep_done = \"1h\"\n"), false, &chosen),
            KeepDone::Hour,
            "set by the user since"
        );
        let mut other = fallback.clone();
        other.set_key(ID, "sound", false);
        assert_eq!(
            keep(read("[timer]\nsound = false\n"), false, &other),
            KeepDone::Forever,
            "another [timer] key set since"
        );
    }

    #[test]
    fn fallback_settings_and_an_unknown_word_remove_nothing_and_a_chosen_period_does() {
        use service::timers::tests::at;
        let dir = TempDir::new("timer-keep-fallback");
        let (mut registry, rig) = registry(&dir);
        let handle = TimerHandle {
            shared: rig.shared.clone(),
        };
        let fallback = toolcrab_core::Settings::default();
        let unchosen = TimerSettings::default().keep_unless_chosen(false, &fallback);
        run(&mut registry, START, json!({ "duration": "5s" })).unwrap();
        rig.clock.set(at(5));
        handle.apply(&unchosen);
        let ended = || !rig.notices.lock().unwrap().is_empty();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !ended() {
            assert!(std::time::Instant::now() < deadline, "the end");
            std::thread::sleep(Duration::from_millis(5));
        }
        rig.clock.set(at(5 + 30 * 86_400));
        let listed = |registry: &mut Registry| {
            std::thread::sleep(Duration::from_millis(50));
            run(registry, LIST, json!({})).unwrap()["timers"]
                .as_array()
                .unwrap()
                .len()
        };
        handle.apply(&unchosen);
        assert_eq!(listed(&mut registry), 1, "fallback settings");
        let typo = TimerSettings {
            keep_done: "Forever".into(),
            ..TimerSettings::default()
        };
        handle.apply(&typo);
        assert_eq!(listed(&mut registry), 1, "an unknown word");
        let mut chosen = fallback.clone();
        chosen.set_key(ID, "keep_done", "1h");
        let hour = TimerSettings {
            keep_done: "1h".into(),
            ..TimerSettings::default()
        };
        handle.apply(&hour.keep_unless_chosen(false, &chosen));
        assert_eq!(listed(&mut registry), 0, "a period the user set");
    }

    #[test]
    fn signed_durations() {
        assert_eq!(signed_millis("5m").unwrap(), 300_000);
        assert_eq!(signed_millis("+30s").unwrap(), 30_000);
        assert_eq!(signed_millis("-1:30").unwrap(), -90_000);
        assert!(signed_millis("--5m").is_err() && signed_millis("").is_err());
    }
}
