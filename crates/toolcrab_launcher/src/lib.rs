//! App launcher: finds an installed app by a few typed letters and puts the most used ones
//! first. The usage is stored under `<state>/launcher/`. `service` holds the logic and must not
//! import gpui; `ui` is the "Launcher" section with its hotkey and settings page.

pub mod service;
pub mod ui;

use std::collections::BTreeMap;
use std::path::PathBuf;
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct LauncherSettings {
    /// System-wide hotkey that opens or closes the launcher window, e.g. `"ctrl+opt+cmd+a"`; empty
    /// (the default) for none.
    pub hotkey: String,
    /// Whether the files in `folders` are searched; while off, no folder is read. The first opening
    /// of the launcher turns it on, unless the config has it as off.
    pub files: bool,
    /// The folders whose files are searched, as absolute paths. `None` when the key is absent or
    /// does not fit, which does not mean that the user removed them all.
    #[serde(deserialize_with = "folder_list")]
    pub folders: Option<Vec<PathBuf>>,
    /// Whether files used lately are offered under `Files` while the field is empty.
    pub recent: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            hotkey: String::new(),
            files: false,
            folders: None,
            recent: true,
        }
    }
}

/// Its error does not repeat the value, which would be a path in the log.
fn folder_list<'de, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<Vec<PathBuf>>, D::Error> {
    let value = <Value as serde::Deserialize>::deserialize(value).ok();
    match value.and_then(|value| serde_json::from_value(value).ok()) {
        Some(folders) => Ok(Some(folders)),
        None => Err(serde::de::Error::custom("not a list of paths")),
    }
}

impl LauncherSettings {
    /// Gives `files` the folders to search. An empty list goes to it as if the search were on:
    /// it reads nothing, and the usage loses all files. Without a list nothing leaves the usage.
    fn apply(self, files: &Arc<Files>) {
        match self.folders {
            Some(folders) => files.set_folders(self.files || folders.is_empty(), folders),
            None => files.set_folders_unknown(),
        }
    }
}

/// The `[launcher]` settings for the settings registry.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = LauncherSettings::default();
    vec![
        toolcrab_ui::hotkeys::when_applied(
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
            .page("Launcher"),
        ),
        SettingSpec::new(
            ID,
            "files",
            "Search files",
            Kind::Bool,
            json!(defaults.files),
            "Search the names of the files in the chosen folders too. Off: no folder is read.",
        )
        .page("Launcher")
        .user_only(),
        SettingSpec::new(
            ID,
            "folders",
            "Folders",
            Kind::Paths,
            json!(defaults.folders.unwrap_or_default()),
            "The folders whose files are searched, as absolute paths: one path, or a JSON list of \
             them.",
        )
        .page("Launcher")
        .user_only(),
        SettingSpec::new(
            ID,
            "recent",
            "Files to continue with",
            Kind::Bool,
            json!(defaults.recent),
            "With an empty field, Files in the launcher offers up to 5 files that you opened, \
             changed or added lately. Off: no file is offered until you type.",
        )
        .page("Launcher")
        .user_only(),
    ]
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
        let (outside, under) = (launcher.clone(), launcher.clone());
        let files = Files::new(disk)
            .with_on_places(move |places| outside.forget_files_outside(places))
            .with_on_removed(move |removed, kept| under.forget_files_under(removed, kept));
        let files = Arc::new(files);
        // Weak: the files hold the launcher.
        let weak = Arc::downgrade(&files);
        launcher.tell_deleted_by(move |file| {
            weak.upgrade().is_some_and(|files| files.is_deleted(file))
        });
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

    /// The files of the chosen folders, for the UI, which gives it the settings.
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
        "Launcher"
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
    use service::files::find::{MAX_HITS, Spans};
    use service::files::roots::FolderState;
    use service::files::service::tests::FakeDisk;
    use service::launcher::tests::{FakeSystem, wait_for};
    use std::fs::File;
    use std::path::Path;
    use std::time::{Duration, SystemTime};
    use toolcrab_core::testing::{TempDir, capture_logs, logged};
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
        // Each in a minute of its own, or they would share one row.
        let later = SystemTime::now() + Duration::from_secs(3600);
        for number in 0..MAX_HITS + 20 {
            let file = File::create(chosen.join(format!("note {number:04}.txt"))).unwrap();
            let date = later + Duration::from_secs(60 * number as u64);
            file.set_modified(date).unwrap();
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
            let generation = search.ask("note", &Spans::default(), None);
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

    /// The feature with folders on the real disk, told apart in a log by [`FolderRig::MARK`].
    struct FolderRig {
        feature: LauncherFeature,
        system: FakeSystem,
        disk: FakeDisk,
        dir: TempDir,
    }

    impl FolderRig {
        const MARK: &str = "qxz";

        /// Off. Each of `folders` is there with one file in it.
        fn new(name: &str, folders: &[&str]) -> Self {
            capture_logs();
            let dir = TempDir::new(&format!("{}-{name}", Self::MARK));
            for folder in folders {
                std::fs::create_dir(dir.join(folder)).unwrap();
                std::fs::write(dir.join(folder).join("qxz.txt"), "").unwrap();
            }
            let disk = FakeDisk::default();
            let system = FakeSystem::new(&APPS);
            let mut feature = LauncherFeature::with_system_and_disk(
                Box::new(system.clone()),
                Box::new(disk.clone()),
            );
            feature.dir = Some(dir.join("state"));
            Self {
                feature,
                system,
                disk,
                dir,
            }
        }

        /// As a change in the settings does.
        fn choose(&self, on: bool, folders: &[&str]) {
            let settings = LauncherSettings {
                files: on,
                folders: Some(folders.iter().map(|name| self.dir.join(name)).collect()),
                ..Default::default()
            };
            settings.apply(&self.feature.files);
        }

        fn on(&mut self) {
            self.feature.start().unwrap();
            let launcher = self.feature.launcher_handle();
            wait_for("the first scan", || !launcher.snapshot().loading);
        }

        fn states(&self) -> Vec<FolderState> {
            let folders = self.feature.files.folders().into_iter();
            folders.map(|folder| folder.state).collect()
        }

        /// Waits until the folders have these states and the usage took over what came of it.
        #[track_caller]
        fn wait_states(&self, states: &[FolderState]) {
            wait_for("the folders", || self.states() == states);
            self.settle();
        }

        /// Waits until the service thread of the launcher did what it was asked before.
        #[track_caller]
        fn settle(&self) {
            let opened = futures::executor::block_on(self.feature.launcher.open("z"));
            opened.unwrap().unwrap();
        }

        /// Opens every file of the index, by the path given there.
        fn open_all(&self) {
            let launcher = &self.feature.launcher;
            let index = self.feature.files.index();
            for entry in index.parts().iter().flat_map(|part| part.entries()) {
                let path = entry.path();
                let opened = futures::executor::block_on(launcher.open_file(&path));
                opened.unwrap().unwrap();
                wait_for("the count", || {
                    launcher.snapshot().usage.files().any(|file| file == path)
                });
            }
            launcher.count_action("next");
            self.settle();
        }

        /// The folders with an opened file in the saved usage, sorted. Apps and actions are there
        /// always.
        #[track_caller]
        fn used(&self) -> Vec<String> {
            let usage = Usage::load(&self.dir.join("state/usage.json")).unwrap();
            assert!(usage.get("z").is_some());
            assert!(usage.get(&service::action_key("next")).is_some());
            let folder = |file: &Path| {
                let folder = file.parent().unwrap().file_name().unwrap();
                folder.to_str().unwrap().to_string()
            };
            let mut folders: Vec<String> = usage.files().map(folder).collect();
            folders.sort();
            folders
        }
    }

    impl Drop for FolderRig {
        fn drop(&mut self) {
            self.feature.stop();
            if !std::thread::panicking() {
                let named = |line: &String| line.contains(Self::MARK);
                assert_eq!(logged().into_iter().find(named), None);
            }
        }
    }

    use FolderState::{NotAnswering, NotConnected, NotDownloaded, Ready};

    #[test]
    fn no_folder_is_read_by_default() {
        let mut rig = FolderRig::new("default", &["a"]);
        LauncherSettings::default().apply(&rig.feature.files);
        rig.on();
        assert!(rig.states().is_empty());
        rig.choose(false, &["a"]);
        assert!(rig.states().is_empty(), "chosen, but the search is off");
        assert_eq!(rig.disk.get(|world| world.looks), 0);
    }

    #[test]
    fn a_change_of_the_folders_applies_live() {
        let mut rig = FolderRig::new("live", &["a", "b"]);
        rig.on();
        rig.choose(true, &["a"]);
        rig.wait_states(&[Ready]);
        rig.choose(true, &["a", "b"]);
        rig.wait_states(&[Ready, Ready]);
        rig.choose(true, &["b"]);
        assert_eq!(rig.feature.files.folders()[0].chosen, rig.dir.join("b"));
        rig.choose(false, &["b"]);
        assert!(rig.states().is_empty());
        assert!(rig.feature.files.index().parts().is_empty());
        rig.choose(true, &["b"]);
        rig.wait_states(&[Ready]);
    }

    #[test]
    fn the_feature_reads_the_folders_again_when_it_is_turned_on_again() {
        let mut rig = FolderRig::new("again", &["a", "b"]);
        rig.choose(true, &["a", "b"]);
        assert!(rig.states().is_empty(), "the feature is off");
        for walks in [2, 4] {
            rig.on();
            rig.wait_states(&[Ready, Ready]);
            assert_eq!(rig.disk.get(|world| world.walks.len()), walks);
            rig.feature.stop();
            assert!(rig.states().is_empty());
        }
    }

    #[test]
    fn odd_paths_come_from_the_config_file_unchanged() {
        let mut rig = FolderRig::new("odd", &[]);
        let odd = "Мої файли, 2026";
        std::fs::create_dir(rig.dir.join(odd)).unwrap();
        let paths = [
            rig.dir.join(odd).to_str().unwrap().to_string(),
            r"X:\Олена\qxz, old files".to_string(),
        ];
        let specs = settings();
        let mut saved = Settings::default();
        for (name, value) in [
            ("launcher.files", json!(true)),
            ("launcher.folders", json!(paths)),
        ] {
            let spec = toolcrab_core::setting::find(&specs, name).unwrap();
            toolcrab_core::setting::write(&mut saved, spec, &value).unwrap();
        }
        let config = rig.dir.join("config.toml");
        saved.save(&config).unwrap();
        let loaded = Settings::load(&config).unwrap();
        let settings: LauncherSettings = loaded.section(ID).unwrap();
        settings.apply(&rig.feature.files);
        rig.on();
        let folders = rig.feature.files.folders();
        let chosen: Vec<&str> = (folders.iter())
            .map(|folder| folder.chosen.to_str().unwrap())
            .collect();
        assert_eq!(chosen, paths);
        wait_for("the first folder", || rig.states()[0] == Ready);
    }

    #[test]
    fn the_files_to_continue_with_are_offered_unless_the_config_says_no() {
        assert!(LauncherSettings::default().recent);
        let dir = TempDir::new("launcher-recent");
        for (line, expected, wrong) in [
            ("", true, 0),
            ("recent = true", true, 0),
            ("recent = false", false, 0),
            ("recent = \"no\"", true, 1),
        ] {
            let config = dir.join("config.toml");
            std::fs::write(&config, format!("[launcher]\nfiles = true\n{line}\n")).unwrap();
            let settings = Settings::load(&config).unwrap();
            let (read, problems) =
                toolcrab_ui::host::read_section::<LauncherSettings>(&settings, ID);
            assert_eq!((read.files, read.recent), (true, expected), "{line}");
            assert_eq!(problems.len(), wrong, "{line}: {problems:?}");
        }
    }

    #[test]
    fn folders_that_do_not_fit_are_none_and_not_named() {
        let dir = TempDir::new("launcher-bad-folders");
        for bad in ["\"/qxz\"", "[\"/qxz\", 1]", "{ qxz = 1 }"] {
            let config = dir.join("config.toml");
            let text = format!("[launcher]\nfiles = true\nfolders = {bad}\n");
            std::fs::write(&config, text).unwrap();
            let settings = Settings::load(&config).unwrap();
            let (read, problems) =
                toolcrab_ui::host::read_section::<LauncherSettings>(&settings, ID);
            assert_eq!((read.files, read.folders), (true, None));
            assert_eq!(problems.len(), 1);
            assert!(!problems[0].contains("qxz"), "{}", problems[0]);
        }
    }

    #[test]
    fn a_folder_removed_while_the_feature_is_off_leaves_the_usage_at_the_next_start() {
        let mut rig = FolderRig::new("removed-off", &["a", "b"]);
        rig.choose(true, &["a", "b"]);
        rig.on();
        rig.wait_states(&[Ready, Ready]);
        rig.open_all();
        assert_eq!(rig.used(), ["a", "b"]);

        rig.feature.stop();
        rig.choose(true, &["b"]);
        assert_eq!(rig.used(), ["a", "b"]);
        rig.on();
        rig.wait_states(&[Ready]);
        assert_eq!(rig.used(), ["b"]);

        rig.feature.stop();
        rig.choose(true, &[]);
        rig.on();
        rig.settle();
        assert!(rig.used().is_empty(), "the last one too");
    }

    #[test]
    fn a_deleted_file_leaves_the_usage_but_not_one_of_an_unplugged_disk() {
        let mut rig = FolderRig::new("unplugged", &["a", "b"]);
        rig.choose(true, &["a", "b"]);
        rig.on();
        rig.wait_states(&[Ready, Ready]);
        rig.open_all();
        rig.system
            .set(|world| world.file_runs = Some(Err(std::io::ErrorKind::NotFound.into())));
        std::fs::remove_file(rig.dir.join("a/qxz.txt")).unwrap();
        std::fs::remove_dir_all(rig.dir.join("b")).unwrap();
        let launcher = rig.feature.launcher_handle();
        for (folder, error) in [
            ("b", service::launcher::OpenError::FileFailed),
            ("a", service::launcher::OpenError::FileGone),
        ] {
            let opening = launcher.reveal(&rig.dir.join(folder).join("qxz.txt"));
            let result = futures::executor::block_on(opening).unwrap();
            assert_eq!(result, Err(error));
        }
        rig.settle();
        assert_eq!(rig.used(), ["b"]);
    }

    #[test]
    fn a_folder_removed_while_the_search_is_off_leaves_the_usage() {
        let mut rig = FolderRig::new("removed-search-off", &["a", "b", "c"]);
        rig.on();
        rig.choose(true, &["a", "b", "c"]);
        rig.wait_states(&[Ready, Ready, Ready]);
        rig.open_all();
        rig.choose(false, &["a", "b", "c"]);
        rig.choose(false, &["b", "c"]);
        rig.settle();
        assert_eq!(rig.used(), ["b", "c"]);

        rig.feature.stop();
        rig.choose(false, &["c"]);
        assert_eq!(rig.used(), ["b", "c"], "the feature is off");
        rig.on();
        rig.settle();
        assert_eq!(rig.used(), ["c"]);
        assert!(rig.states().is_empty(), "no folder was looked at");
    }

    #[test]
    fn folders_that_cannot_be_read_from_the_settings_are_not_removed_ones() {
        let mut rig = FolderRig::new("unknown", &["a", "b"]);
        rig.on();
        rig.choose(true, &["a", "b"]);
        rig.wait_states(&[Ready, Ready]);
        rig.open_all();
        let unknown = LauncherSettings {
            files: true,
            ..Default::default()
        };
        unknown.apply(&rig.feature.files);
        rig.settle();
        assert_eq!(rig.used(), ["a", "b"]);
        assert!(rig.states().is_empty(), "nothing is searched");
        rig.feature.stop();
        rig.on();
        rig.settle();
        assert_eq!(rig.used(), ["a", "b"], "after a new start");
        rig.choose(false, &["a"]);
        rig.settle();
        assert_eq!(rig.used(), ["a"], "compared with the last known list");
    }

    #[test]
    fn a_removed_folder_inside_a_chosen_one_keeps_its_files_in_the_usage() {
        let mut rig = FolderRig::new("removed-inner", &["a", "a/in", "b"]);
        rig.on();
        rig.choose(true, &["a", "a/in", "b"]);
        let inside = FolderState::Inside(rig.dir.join("a"));
        rig.wait_states(&[Ready, inside, Ready]);
        rig.open_all();
        let all = rig.used();
        assert!(all.contains(&"in".to_string()));
        rig.choose(false, &["a", "a/in", "b"]);
        rig.choose(false, &["a", "b"]);
        rig.settle();
        assert_eq!(rig.used(), all);
        rig.choose(false, &["b"]);
        rig.settle();
        assert_eq!(rig.used(), ["b"]);
    }

    #[test]
    fn only_a_removed_folder_leaves_the_usage_not_a_search_that_is_off() {
        let mut rig = FolderRig::new("removed-live", &["a", "b"]);
        rig.on();
        rig.choose(true, &["a", "b"]);
        rig.wait_states(&[Ready, Ready]);
        rig.open_all();
        rig.choose(false, &["a", "b"]);
        rig.settle();
        assert_eq!(rig.used(), ["a", "b"], "off");
        LauncherSettings::default().apply(&rig.feature.files);
        rig.settle();
        assert_eq!(rig.used(), ["a", "b"], "the settings could not be read");
        rig.choose(true, &["a"]);
        rig.wait_states(&[Ready]);
        assert_eq!(rig.used(), ["a"]);
        rig.choose(false, &[]);
        rig.settle();
        assert!(rig.used().is_empty(), "removed while the search is off");
    }

    #[cfg(unix)]
    #[test]
    fn the_files_of_a_linked_folder_stay_in_the_usage_while_it_is_chosen() {
        let mut rig = FolderRig::new("linked", &["target", "b"]);
        std::os::unix::fs::symlink(rig.dir.join("target"), rig.dir.join("link")).unwrap();
        rig.choose(true, &["link", "b"]);
        rig.on();
        rig.wait_states(&[Ready, Ready]);
        rig.open_all();
        assert_eq!(rig.used(), ["b", "target"], "stored under the target");

        rig.feature.stop();
        rig.on();
        rig.wait_states(&[Ready, Ready]);
        assert_eq!(rig.used(), ["b", "target"]);

        rig.choose(true, &["b"]);
        rig.wait_states(&[Ready]);
        wait_for("the usage", || rig.used() == ["b"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_removed_while_the_search_is_off_takes_the_files_of_its_target() {
        let mut rig = FolderRig::new("linked-off", &["target", "b"]);
        std::os::unix::fs::symlink(rig.dir.join("target"), rig.dir.join("link")).unwrap();
        // As the walk of the link spells it, so its removal alone would take the files.
        let target = std::fs::canonicalize(rig.dir.join("target")).unwrap();
        rig.on();
        rig.choose(true, &["link", target.to_str().unwrap(), "b"]);
        let same = FolderState::SameAs(rig.dir.join("link"));
        rig.wait_states(&[Ready, same, Ready]);
        rig.open_all();
        rig.choose(false, &["link", "b"]);
        rig.settle();
        assert_eq!(rig.used(), ["b", "target"], "the link still leads there");
        rig.choose(false, &["b"]);
        rig.settle();
        assert_eq!(rig.used(), ["b"]);
    }

    #[test]
    fn only_a_removed_folder_leaves_the_usage_while_another_is_out_of_reach() {
        for (name, state) in [
            ("unplugged", NotConnected),
            ("silent", NotAnswering),
            ("in-the-cloud", NotDownloaded),
        ] {
            let mut rig = FolderRig::new(name, &["disk", "kept", "live", "stopped"]);
            rig.choose(true, &["disk", "kept", "live", "stopped"]);
            rig.on();
            rig.wait_states(&[Ready, Ready, Ready, Ready]);
            rig.open_all();
            rig.disk
                .set(|world| world.unusable = vec![("disk", state.clone())]);
            rig.feature.files.refresh_now();
            rig.wait_states(&[state.clone(), Ready, Ready, Ready]);
            assert_eq!(rig.used(), ["disk", "kept", "live", "stopped"], "{state:?}");

            rig.choose(true, &["disk", "kept", "stopped"]);
            rig.settle();
            assert_eq!(rig.used(), ["disk", "kept", "stopped"], "{state:?}");

            rig.feature.stop();
            rig.choose(true, &["disk", "kept"]);
            rig.on();
            rig.wait_states(&[state.clone(), Ready]);
            assert_eq!(rig.used(), ["disk", "kept"], "{state:?}");

            rig.disk.set(|world| world.unusable.clear());
            rig.feature.files.refresh_now();
            rig.wait_states(&[Ready, Ready]);
            assert_eq!(rig.used(), ["disk", "kept"], "the disk is back");
        }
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
        rig.system.set(|world| {
            world.apps = Some(APPS.to_vec());
            world.held = true;
        });
        let error = rig.run(LIST, json!({})).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        rig.system.set(|world| world.held = false);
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
