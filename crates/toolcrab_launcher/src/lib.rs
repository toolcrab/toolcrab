//! App launcher: finds an installed app by a few typed letters and puts the most used ones
//! first. The usage is stored under `<state>/launcher/`. `service` holds the logic and must not
//! import gpui; `ui` is the "Apps" section with its hotkey and settings page.

pub mod service;
pub mod ui;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs, acting_agent};

use service::files::search::FileSearch;
use service::files::service::{Disk, Files, RealDisk};
use service::launcher::{Launcher, Opening, RealSystem, System};
use service::rank;
use service::usage::Usage;

pub const ID: &str = "launcher";
pub const LIST: &str = "launcher.list";
pub const OPEN: &str = "launcher.open";
pub const OPEN_STATUS: &str = "launcher.open_status";

const DEFAULT_LIMIT: u64 = 50;
/// The most openings whose result is kept for a caller that has not asked for it.
const MAX_OPENINGS: usize = 32;

/// The `[launcher]` section of the config.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct LauncherSettings {
    /// System-wide hotkey that opens or closes the launcher window, e.g. `"ctrl+opt+cmd+a"`; empty
    /// (the default) for none.
    pub hotkey: String,
}

/// The `[launcher]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = LauncherSettings::default();
    vec![toolcrab_ui::hotkeys::when_applied(
        SettingSpec::new(
            ID,
            "hotkey",
            "Global hotkey",
            Kind::Text {
                check: Some(|text| toolcrab_platform::Hotkey::parse(text).map(|_| ())),
            },
            json!(defaults.hotkey),
            toolcrab_ui::hotkey_setting_description!(
                "Opens or closes the launcher window from any app, such as \"ctrl+opt+cmd+a\"; empty for none."
            ),
        )
        .page("Apps"),
    )]
}

/// The feature. Running means the list is kept and the commands work.
pub struct LauncherFeature {
    launcher: Arc<Launcher>,
    files: Arc<Files>,
    file_search: Arc<FileSearch>,
    /// The openings begun by `launcher.open` whose result was not read yet, by number.
    openings: BTreeMap<u64, Opening>,
    last_opening: u64,
    #[cfg(test)]
    dir: Option<std::path::PathBuf>,
}

impl Default for LauncherFeature {
    fn default() -> Self {
        Self::with_system(Box::new(RealSystem))
    }
}

impl LauncherFeature {
    pub fn with_system(system: Box<dyn System>) -> Self {
        Self::with_system_and_disk(system, Box::new(RealDisk))
    }

    fn with_system_and_disk(system: Box<dyn System>, disk: Box<dyn Disk>) -> Self {
        let launcher = Arc::new(Launcher::new(system));
        let files = Arc::new(Files::new(disk));
        Self {
            file_search: Arc::new(FileSearch::new(launcher.clone(), files.clone())),
            launcher,
            files,
            openings: BTreeMap::new(),
            last_opening: 0,
            #[cfg(test)]
            dir: None,
        }
    }

    /// The list, its order and opening, for the UI.
    pub fn launcher_handle(&self) -> Arc<Launcher> {
        self.launcher.clone()
    }

    /// The files of the chosen folders, for the UI. It has none until `Files::set_folders`.
    pub fn files_handle(&self) -> Arc<Files> {
        self.files.clone()
    }

    /// The search in those files, for the UI.
    pub fn file_search_handle(&self) -> Arc<FileSearch> {
        self.file_search.clone()
    }

    fn list(&self, args: &Value) -> Result<Value> {
        // For the next call: this one answers at once with the list at hand.
        self.launcher.refresh();
        let snapshot = self.launcher.snapshot();
        if !snapshot.loading && snapshot.scanned_at.is_none() {
            bail!("the installed apps could not be listed; Toolcrab's log says why");
        }
        let query = args["query"].as_str().unwrap_or_default();
        let limit = args["limit"].as_u64().unwrap_or(DEFAULT_LIMIT) as usize;
        // How often the user opens each app is not for an agent, nor is the order it gives.
        let usage = match acting_agent() {
            Some(_) => None,
            None => Some(&snapshot.usage),
        };
        let unused = Usage::default();
        let order = usage.unwrap_or(&unused);
        let now = self.launcher.unix_now();
        let apps: Vec<Value> = rank::ranked(query, &snapshot.items, order, now)
            .into_iter()
            .take(limit)
            .map(|item| {
                let mut app = json!({ "app": item.key, "name": item.title });
                if let Some(usage) = usage {
                    app["used"] = json!(usage.get(&item.key).map_or(0, |used| used.count));
                }
                app
            })
            .collect();
        let mut answer = json!({ "apps": apps });
        if snapshot.loading {
            answer["loading"] = json!(true);
        }
        Ok(answer)
    }

    fn open(&mut self, app: &str) -> Result<Value> {
        self.last_opening += 1;
        self.openings
            .insert(self.last_opening, self.launcher.open(app));
        if self.openings.len() > MAX_OPENINGS {
            self.openings.pop_first();
        }
        self.open_status(self.last_opening)
    }

    fn open_status(&mut self, number: u64) -> Result<Value> {
        let Some(mut opening) = self.openings.remove(&number) else {
            bail!("opening {number} is over or unknown");
        };
        match opening.try_recv() {
            Ok(None) => {
                self.openings.insert(number, opening);
                Ok(json!({
                    "opening": number,
                    "poll": { "command": OPEN_STATUS, "args": { "opening": number } },
                }))
            }
            Ok(Some(result)) => {
                result?;
                Ok(json!({ "opened": true }))
            }
            Err(_) => bail!("opening {number} was cancelled"),
        }
    }
}

fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List the installed apps, or the matches for `query`, the best first. \
                          The user gets the most used first, and `used` counts the times an app \
                          was opened from Toolcrab; an agent gets them by name, without `used`. \
                          `loading` is true while the first list is still being made."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "A few letters of the name; a small typo is fine." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "How many apps at most (default 50)." },
                },
                "x-positional": ["query"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec {
            name: OPEN.into(),
            description: "Open an installed app, or bring it to the front when it runs. Waits \
                          until the system started it."
                .into(),
            params: json!({
                "type": "object",
                "properties": { "app": { "type": "string", "description": "The app's id (`app` in launcher.list)." } },
                "required": ["app"],
                "x-positional": ["app"],
            }),
            effect: Effect::Changes,
            rules: Default::default(),
        }
        .user_only()
        .logs(LogArgs::All),
        CommandSpec {
            name: OPEN_STATUS.into(),
            description: "Show whether an app was opened. `opening` is its number from \
                          launcher.open; the result is given once."
                .into(),
            params: json!({
                "type": "object",
                "properties": { "opening": { "type": "integer", "minimum": 1, "description": "The opening's number." } },
                "required": ["opening"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        }
        .user_only(),
    ]
}

impl Feature for LauncherFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::AppList)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Apps"
    }

    fn description(&self) -> &'static str {
        "Find an installed app by a few letters and open it; the most used ones come first."
    }

    fn start(&mut self) -> Result<()> {
        #[cfg(test)]
        let dir = self.dir.clone().expect("tests give a directory");
        #[cfg(not(test))]
        let dir = toolcrab_platform::app_dirs()?.state.join("launcher");
        self.launcher.start(dir.join("usage.json"))?;
        self.files.start();
        self.file_search.start();
        Ok(())
    }

    fn stop(&mut self) {
        self.file_search.stop();
        self.launcher.stop();
        self.files.stop();
        self.openings.clear();
    }

    fn commands(&self) -> Vec<CommandSpec> {
        specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let args = &command.args;
        match command.name.as_str() {
            LIST => self.list(args),
            OPEN => self.open(args["app"].as_str().unwrap_or_default()),
            OPEN_STATUS => self.open_status(args["opening"].as_u64().unwrap_or_default()),
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use service::files::find::MAX_HITS;
    use service::files::roots::FolderState;
    use service::files::service::tests::FakeDisk;
    use service::launcher::tests::{FakeSystem, wait_for};
    use std::path::Path;
    use toolcrab_core::testing::TempDir;
    use toolcrab_core::{CommandError, ErrorCode, Registry, Settings};

    struct Rig {
        registry: Registry,
        system: FakeSystem,
        launcher: Arc<Launcher>,
        dir: TempDir,
    }

    impl Rig {
        fn start(name: &str, system: FakeSystem) -> Self {
            let dir = TempDir::new(name);
            let mut feature = LauncherFeature::with_system(Box::new(system.clone()));
            feature.dir = Some(dir.path().to_path_buf());
            let launcher = feature.launcher_handle();
            let mut registry = Registry::default();
            registry.register(Box::new(feature));
            assert!(registry.sync(&|_| true).is_empty());
            Self {
                registry,
                system,
                launcher,
                dir,
            }
        }

        fn ready(name: &str, apps: &[(&'static str, &'static str)]) -> Self {
            let rig = Self::start(name, FakeSystem::new(apps));
            wait_for("the first scan", || !rig.launcher.snapshot().loading);
            rig
        }

        fn run(&mut self, name: &str, args: Value) -> Result<Value, CommandError> {
            self.registry.dispatch(Command::new(name, args))
        }

        /// Runs `launcher.open` and follows its polls, as the CLI does.
        fn open(&mut self, app: &str) -> Result<Value, CommandError> {
            let mut answer = self.run(OPEN, json!({ "app": app }))?;
            while let Some(poll) = answer.get("poll").cloned() {
                std::thread::sleep(std::time::Duration::from_millis(2));
                answer = self.run(poll["command"].as_str().unwrap(), poll["args"].clone())?;
            }
            Ok(answer)
        }

        fn ids(&mut self, args: Value) -> Vec<String> {
            let answer = self.run(LIST, args).unwrap();
            let apps = answer["apps"].as_array().unwrap();
            apps.iter()
                .map(|app| app["app"].as_str().unwrap().to_string())
                .collect()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.system.set(|world| world.held = false);
            self.registry.sync(&|_| false);
        }
    }

    const APPS: [(&str, &str); 3] = [
        ("z", "Zed"),
        ("org.a.mail", "Mail"),
        ("desktop:maps", "Maps"),
    ];

    #[test]
    fn an_app_opens_while_a_folder_is_read() {
        let dir = TempDir::new("launcher-files");
        std::fs::create_dir(dir.join("held")).unwrap();
        let disk = FakeDisk::default();
        disk.set(|world| world.stuck_walks = vec!["held"]);
        let system = Box::new(FakeSystem::new(&APPS));
        let mut feature = LauncherFeature::with_system_and_disk(system, Box::new(disk.clone()));
        feature.dir = Some(dir.path().to_path_buf());
        let (launcher, files) = (feature.launcher_handle(), feature.files_handle());
        feature.start().unwrap();
        wait_for("the first scan", || !launcher.snapshot().loading);
        assert_eq!(disk.get(|world| world.looks), 0);

        files.set_folders(true, vec![dir.join("held")]);
        wait_for("the walk", || disk.get(|world| !world.standing.is_empty()));
        assert_eq!(files.folders()[0].state, FolderState::Reading);
        futures::executor::block_on(launcher.open("z"))
            .unwrap()
            .unwrap();
        assert_eq!(launcher.snapshot().items.len(), APPS.len());

        feature.stop();
        assert!(files.folders().is_empty());
        disk.set(|world| world.stuck_walks.clear());
    }

    /// Opens a file that is not among the best [`MAX_HITS`] for a text, by the path the index of
    /// `chosen` gives, and finds it with that text.
    #[track_caller]
    fn an_opened_file_is_found_again(state: &TempDir, chosen: &Path) {
        for number in 0..MAX_HITS + 20 {
            std::fs::write(chosen.join(format!("note {number:04}.txt")), "").unwrap();
        }
        let mut feature = LauncherFeature::with_system(Box::new(FakeSystem::new(&APPS)));
        feature.dir = Some(state.join("state"));
        let (launcher, files) = (feature.launcher_handle(), feature.files_handle());
        let search = feature.file_search_handle();
        feature.start().unwrap();
        files.set_folders(true, vec![chosen.to_path_buf()]);
        wait_for("the walk", || {
            files.folders()[0].state == FolderState::Ready
        });
        let ask = || {
            let generation = search.ask("note");
            wait_for("the answer", || search.results().generation == generation);
            search.results()
        };
        let before = ask();
        assert_eq!(before.rows.len(), MAX_HITS);
        assert!(
            before
                .rows
                .iter()
                .all(|row| row.score == before.rows[0].score)
        );

        let index = files.index();
        let mut paths = index.parts()[0].entries().map(|entry| entry.path());
        let path = paths
            .find(|path| before.rows.iter().all(|row| row.path != *path))
            .unwrap();
        assert!(path.starts_with(chosen), "spelled as the user chose it");
        futures::executor::block_on(launcher.open_file(&path))
            .unwrap()
            .unwrap();
        wait_for("the count", || {
            let snapshot = launcher.snapshot();
            snapshot.usage.files().any(|file| file == path)
        });

        let after = ask();
        assert_eq!(after.rows.len(), MAX_HITS + 1);
        assert_eq!(after.rows[0].path, path);
        assert_eq!(after.rows[0].used.unwrap().count, 1);
        assert!(after.rows[1..].iter().all(|row| row.used.is_none()));
        let items = &launcher.snapshot().items;
        assert_eq!(items.len(), APPS.len(), "files are no items");

        feature.stop();
        assert!(search.results().rows.is_empty());
    }

    #[test]
    fn a_file_opened_from_beyond_the_best_is_found_again() {
        let dir = TempDir::new("launcher-found-again");
        let chosen = dir.join("docs");
        std::fs::create_dir(&chosen).unwrap();
        an_opened_file_is_found_again(&dir, &chosen);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_opened_below_a_linked_folder_is_found_again() {
        let dir = TempDir::new("launcher-found-again-link");
        std::fs::create_dir_all(dir.join("real/docs")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        an_opened_file_is_found_again(&dir, &dir.join("link/docs"));
    }

    #[test]
    fn list_gives_usage_order_then_title_and_a_query_filters() {
        let mut rig = Rig::ready("launcher-list", &APPS);
        assert_eq!(rig.ids(json!({})), ["org.a.mail", "desktop:maps", "z"]);
        rig.open("z").unwrap();
        for blank in [json!({}), json!({ "query": "" }), json!({ "query": "  " })] {
            assert_eq!(rig.ids(blank), ["z", "org.a.mail", "desktop:maps"]);
        }
        assert_eq!(
            rig.run(LIST, json!({ "query": "ze" })).unwrap(),
            json!({ "apps": [{ "app": "z", "name": "Zed", "used": 1 }] })
        );
        assert_eq!(
            rig.ids(json!({ "query": "ma" })),
            ["org.a.mail", "desktop:maps"]
        );
        assert_eq!(rig.ids(json!({ "query": "ma", "limit": 1 })).len(), 1);
        assert!(rig.ids(json!({ "query": "nothing" })).is_empty());
    }

    #[test]
    fn an_agent_gets_neither_the_usage_nor_its_order() {
        let mut rig = Rig::ready("launcher-list-agent", &APPS);
        for _ in 0..2 {
            rig.open("z").unwrap();
        }
        rig.open("desktop:maps").unwrap();
        let mut agents = |args: Value| toolcrab_core::as_agent("claude", || rig.run(LIST, args));
        assert_eq!(
            agents(json!({})).unwrap(),
            json!({ "apps": [
                { "app": "org.a.mail", "name": "Mail" },
                { "app": "desktop:maps", "name": "Maps" },
                { "app": "z", "name": "Zed" },
            ] })
        );
        assert_eq!(
            agents(json!({ "query": "ma" })).unwrap(),
            json!({ "apps": [
                { "app": "org.a.mail", "name": "Mail" },
                { "app": "desktop:maps", "name": "Maps" },
            ] })
        );
        assert_eq!(rig.ids(json!({})), ["z", "desktop:maps", "org.a.mail"]);
        assert_eq!(rig.ids(json!({ "query": "ma" }))[0], "desktop:maps");
    }

    #[test]
    fn the_list_holds_no_action_and_open_refuses_one() {
        let mut rig = Rig::ready("launcher-list-actions", &APPS);
        let id = "com.siri.one";
        rig.launcher.count_action(id);
        let key = service::action_key(id);
        wait_for("the count", || {
            rig.launcher.snapshot().usage.get(&key).is_some()
        });
        for query in ["", "siri", "action"] {
            let args = json!({ "query": query });
            let agents = toolcrab_core::as_agent("claude", || rig.ids(args.clone()));
            for ids in [rig.ids(args), agents] {
                assert_eq!(ids.len(), if query.is_empty() { 3 } else { 0 }, "{query}");
                assert!(!ids.contains(&key));
            }
        }
        assert_eq!(rig.open(&key).unwrap_err().code, ErrorCode::Failed);
        assert!(rig.system.get(|world| world.launched.is_empty()));
    }

    #[test]
    fn the_commands_know_no_file_that_was_opened() {
        let mut rig = Rig::ready("launcher-list-files", &APPS);
        let file = rig.dir.join("Budget.pdf");
        std::fs::write(&file, "x").unwrap();
        let opened = futures::executor::block_on(rig.launcher.open_file(&file));
        opened.unwrap().unwrap();
        let key = service::file_key(&file).unwrap();
        wait_for("the count", || {
            rig.launcher.snapshot().usage.get(&key).is_some()
        });
        rig.system.set(|world| world.file_calls.clear());
        for query in ["", "budget", "file", &key] {
            let args = json!({ "query": query });
            let agents = toolcrab_core::as_agent("claude", || rig.run(LIST, args.clone()));
            for answer in [rig.run(LIST, args), agents] {
                let answer = answer.unwrap();
                let apps = answer["apps"].as_array().unwrap().len();
                assert_eq!(apps, if query.is_empty() { 3 } else { 0 }, "{query}");
                assert!(!answer.to_string().contains("Budget"), "{answer}");
            }
        }
        let path = file.to_str().unwrap();
        for id in [key.as_str(), path] {
            let agents = toolcrab_core::as_agent("claude", || rig.open(id));
            for refused in [rig.open(id), agents] {
                let error = refused.unwrap_err();
                assert_eq!(error.code, ErrorCode::Failed);
                let unknown = format!("no installed app has the id `{id}` (see launcher.list)");
                assert_eq!(error.message, unknown, "as for any other unknown id");
            }
        }
        assert!(rig.system.get(|world| world.launched.is_empty()));
        assert!(rig.system.get(|world| world.file_calls.is_empty()));
    }

    #[test]
    fn limit_takes_one_to_five_hundred_and_is_fifty_when_absent() {
        let apps: Vec<(&str, &str)> = (0..501)
            .map(|n| (&*format!("id{n}").leak(), &*format!("App {n}").leak()))
            .collect();
        let mut rig = Rig::ready("launcher-limit", &apps);
        assert_eq!(rig.ids(json!({})).len(), 50);
        for limit in [1, 500] {
            assert_eq!(rig.ids(json!({ "limit": limit })).len(), limit);
        }
        for limit in [json!(0), json!(501), json!(-1), json!("5")] {
            let error = rig.run(LIST, json!({ "limit": limit })).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgs, "{limit}");
        }
    }

    #[test]
    fn list_says_that_the_first_list_is_not_ready_and_nothing_opens_yet() {
        let system = FakeSystem::new(&APPS);
        system.set(|world| world.held = true);
        let mut rig = Rig::start("launcher-list-early", system);
        assert_eq!(
            rig.run(LIST, json!({})).unwrap(),
            json!({ "apps": [], "loading": true })
        );
        let error = rig.open("z").unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        assert!(error.message.contains("still being listed"), "{error}");
        rig.system.set(|world| world.held = false);
        wait_for("the first scan", || !rig.launcher.snapshot().loading);
        let answer = rig.run(LIST, json!({})).unwrap();
        assert!(answer.get("loading").is_none());
        assert_eq!(answer["apps"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn list_fails_when_no_scan_worked_and_asks_for_another() {
        let mut rig = Rig::start("launcher-list-error", FakeSystem::default());
        wait_for("the first scan", || !rig.launcher.snapshot().loading);
        rig.system.set(|world| world.apps = Some(APPS.to_vec()));
        let error = rig.run(LIST, json!({})).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        wait_for("the second scan", || {
            rig.launcher.snapshot().scanned_at.is_some()
        });
        assert_eq!(rig.ids(json!({})).len(), 3);
    }

    #[test]
    fn open_starts_a_listed_app_and_answers_once_it_started() {
        let mut rig = Rig::ready("launcher-open-command", &APPS);
        rig.system.set(|world| world.held = true);
        let pending = rig.run(OPEN, json!({ "app": "desktop:maps" })).unwrap();
        assert_eq!(pending["poll"]["command"], OPEN_STATUS);
        let ask = pending["poll"]["args"].clone();
        assert_eq!(rig.run(OPEN_STATUS, ask.clone()).unwrap(), pending);
        rig.system.set(|world| world.held = false);
        let mut answer = pending.clone();
        wait_for("the answer", || {
            answer = rig.run(OPEN_STATUS, ask.clone()).unwrap();
            answer.get("poll").is_none()
        });
        assert_eq!(answer, json!({ "opened": true }));
        assert_eq!(
            rig.system.get(|world| world.launched.clone()),
            ["desktop:maps"]
        );
        let listed = rig.run(LIST, json!({ "limit": 1 })).unwrap();
        assert_eq!(
            listed["apps"][0],
            json!({ "app": "desktop:maps", "name": "Maps", "used": 1 })
        );
        assert!(rig.dir.path().join("usage.json").exists());
        let again = rig.run(OPEN_STATUS, ask).unwrap_err();
        assert_eq!(again.code, ErrorCode::Failed, "given once");
    }

    #[test]
    fn open_refuses_what_is_not_listed_without_a_poll() {
        let mut rig = Rig::ready("launcher-open-unknown", &APPS);
        for app in ["org.none", "exe:/bin/sh", "Zed", ""] {
            let error = rig.run(OPEN, json!({ "app": app })).unwrap_err();
            assert_eq!(error.code, ErrorCode::Failed, "{app}");
            assert!(error.message.contains(&format!("`{app}`")), "{error}");
        }
        let error = rig.run(OPEN, json!({})).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs);
        assert!(rig.system.get(|world| world.launched.is_empty()));
    }

    #[test]
    fn a_failed_start_is_the_commands_error_and_is_not_counted() {
        let mut rig = Rig::ready("launcher-open-failed", &APPS);
        rig.system
            .set(|world| world.refusal = Some("it is damaged"));
        let error = rig.open("z").unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            (ErrorCode::Failed, "cannot open Zed: it is damaged")
        );
        let listed = rig.run(LIST, json!({ "query": "zed" })).unwrap();
        assert_eq!(listed["apps"][0]["used"], 0);
    }

    #[test]
    fn results_nobody_reads_are_dropped_the_oldest_first() {
        let mut rig = Rig::ready("launcher-open-many", &APPS);
        rig.system.set(|world| world.held = true);
        for _ in 0..=MAX_OPENINGS {
            rig.run(OPEN, json!({ "app": "z" })).unwrap();
        }
        assert!(rig.run(OPEN_STATUS, json!({ "opening": 1 })).is_err());
        for number in [2, MAX_OPENINGS + 1] {
            let answer = rig.run(OPEN_STATUS, json!({ "opening": number }));
            assert!(answer.unwrap().get("poll").is_some(), "{number}");
        }
    }

    #[test]
    fn only_the_list_is_offered_to_agents() {
        let offered: Vec<String> = specs()
            .into_iter()
            .filter(|spec| spec.offered_to_agents(&Settings::default()))
            .map(|spec| spec.name)
            .collect();
        assert_eq!(offered, [LIST]);
    }
}
