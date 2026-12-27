//! App settings and their TOML config file:
//!
//! ```toml
//! theme = "dark"
//!
//! [features]
//! clipboard = false
//!
//! [clipboard]          # a feature's own section; core does not know its keys
//! hotkey = "cmd+shift+v"
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::migrate::{Step, VERSION_KEY, migrate};
use crate::write_atomically;

/// All user settings. A key missing from the file takes its default value. Everything else
/// in the file is kept untouched and written back on save, so older and newer versions of the
/// app can share one file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeMode,
    /// Feature id → enabled. A feature missing here is enabled.
    pub features: BTreeMap<String, bool>,
    /// The rest of the file as raw TOML: per-feature sections (`[clipboard]`) and keys this
    /// version does not know. Read a section with `section`.
    #[serde(flatten)]
    pub other: BTreeMap<String, toml::Value>,
}

/// Light / dark appearance of the app's windows. In the file the value is lowercase and
/// case-sensitive: `"dark"` is valid, `"Dark"` is invalid and takes the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    /// Follow the macOS appearance, also when it changes while the app runs.
    #[default]
    System,
    Light,
    Dark,
}

/// What `Settings::load_with` read.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub settings: Settings,
    /// One line per value that could not be read (key names only, never values), including an
    /// invalid `config_version`.
    pub problems: Vec<String>,
    /// `Some(version found)` when the migration steps changed the file's content, so the file
    /// needs saving (after a backup).
    pub migrated_from: Option<u32>,
    /// Whether only `config_version` changed (written, or removed as invalid): the content is
    /// the file's.
    pub stamped: bool,
    /// Whether an invalid `config_version` was removed, so the file needs one save without a
    /// backup.
    pub version_dropped: bool,
}

impl Settings {
    /// Like `load_with` without steps, keeping only the settings.
    pub fn load(path: &Path) -> Result<Settings> {
        Self::load_with(path, &[]).map(|loaded| loaded.settings)
    }

    /// Defaults for a start without a file: carries the current `config_version` when there
    /// are `steps`, so the first save marks the file as migrated.
    pub fn fresh(steps: &[Step]) -> Settings {
        let mut settings = Settings::default();
        if !steps.is_empty() {
            let version = i64::try_from(steps.len()).expect("a step list is short");
            settings
                .other
                .insert(VERSION_KEY.to_string(), toml::Value::Integer(version));
        }
        settings
    }

    /// Reads settings from `path`, running the migration `steps` first. A missing file gives
    /// `fresh(steps)`. A file that cannot be read or is not valid TOML is an error. An invalid
    /// `theme` takes its default alone, a `[features]` entry that is not a bool reads as off; both
    /// are reported in `problems`.
    pub fn load_with(path: &Path, steps: &[Step]) -> Result<Loaded> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Loaded {
                    settings: Settings::fresh(steps),
                    problems: Vec::new(),
                    migrated_from: None,
                    stamped: false,
                    version_dropped: false,
                });
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let invalid = || format!("invalid config {}", path.display());
        let mut table: toml::Table = toml::from_str(&text).with_context(invalid)?;
        let migrated = migrate(&mut table, steps);
        let version_dropped = !migrated.problems.is_empty();
        let mut problems = migrated.problems;
        drop_invalid_values(&mut table, &mut problems);
        let settings = toml::Value::Table(table).try_into().with_context(invalid)?;
        Ok(Loaded {
            settings,
            problems,
            migrated_from: migrated.altered.then_some(migrated.from),
            stamped: migrated.stamped && !migrated.altered,
            version_dropped,
        })
    }

    /// Writes settings to `path`, creating its directory, without ever leaving a
    /// half-written file.
    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomically(path, toml::to_string(self)?.as_bytes())
    }

    /// The section `[id]` read as `T`. A missing section gives `T::default()`; with
    /// `#[serde(default)]` on `T`, missing keys take their defaults and unknown keys are
    /// ignored. A section that does not fit `T` is an error naming the section.
    pub fn section<T: DeserializeOwned + Default>(&self, id: &str) -> Result<T> {
        match self.other.get(id) {
            None => Ok(T::default()),
            Some(value) => value
                .clone()
                .try_into()
                .with_context(|| format!("invalid [{id}] section in the config")),
        }
    }

    /// Like `section`, but a key that does not fit `T` takes its default alone, so one bad key
    /// does not drop the section's other keys. Gives one error per bad key (or one for a
    /// section that is not a table).
    pub fn section_by_key<T: DeserializeOwned + Default>(
        &self,
        id: &str,
    ) -> (T, Vec<anyhow::Error>) {
        let error = match self.section(id) {
            Ok(value) => return (value, Vec::new()),
            Err(error) => error,
        };
        let Some(toml::Value::Table(table)) = self.other.get(id) else {
            return (T::default(), vec![error]);
        };
        let mut errors = Vec::new();
        let mut good = toml::Table::new();
        for (key, value) in table {
            let alone = toml::Table::from_iter([(key.clone(), value.clone())]);
            match toml::Value::Table(alone).try_into::<T>() {
                Ok(_) => {
                    good.insert(key.clone(), value.clone());
                }
                Err(cause) => errors.push(anyhow::Error::new(cause).context(format!(
                    "invalid `{key}` in the [{id}] section of the config"
                ))),
            }
        }
        match toml::Value::Table(good).try_into() {
            Ok(value) => (value, errors),
            // Keys that fit alone but not together: nothing to keep.
            Err(_) => (T::default(), vec![error]),
        }
    }

    /// Writes `value` as the section `[id]`, replacing the whole section (keys `T` does not
    /// know are dropped from that one section; other sections are untouched).
    pub fn set_section<T: Serialize>(&mut self, id: &str, value: &T) -> Result<()> {
        let table = toml::Value::try_from(value)
            .with_context(|| format!("cannot store the [{id}] section"))?;
        self.other.insert(id.to_string(), table);
        Ok(())
    }

    /// Sets one `key` in section `[id]`, keeping the section's other keys (also ones this
    /// version does not know). A missing section, or a value there that is not a table, becomes
    /// a table holding only `key`.
    pub fn set_key(&mut self, id: &str, key: &str, value: impl Into<toml::Value>) {
        let section = self
            .other
            .entry(id.to_string())
            .or_insert_with(|| toml::Value::Table(Default::default()));
        if !section.is_table() {
            *section = toml::Value::Table(Default::default());
        }
        if let toml::Value::Table(table) = section {
            table.insert(key.to_string(), value.into());
        }
    }

    /// Whether section `[id]` holds `key`, whatever its value.
    pub fn has_key(&self, id: &str, key: &str) -> bool {
        self.other
            .get(id)
            .is_some_and(|section| section.get(key).is_some())
    }

    /// `set_key` unless section `[id]` holds `key` already.
    pub fn set_key_if_missing(&mut self, id: &str, key: &str, value: impl Into<toml::Value>) {
        if !self.has_key(id, key) {
            self.set_key(id, key, value);
        }
    }

    /// Sets `key` of the table `[id.table]` to the string `value`, or removes it when `None`,
    /// keeping the table's other keys. A missing table, or a value there that is not a table,
    /// becomes a table.
    pub fn set_table_entry(&mut self, id: &str, table: &str, key: &str, value: Option<&str>) {
        let mut entries = match self.other.get(id).and_then(|section| section.get(table)) {
            Some(toml::Value::Table(entries)) => entries.clone(),
            _ => toml::Table::new(),
        };
        match value {
            Some(value) => entries.insert(key.to_string(), value.into()),
            None => entries.remove(key),
        };
        self.set_key(id, table, toml::Value::Table(entries));
    }

    /// Whether the feature with this id should run. Features not listed are enabled.
    pub fn feature_enabled(&self, id: &str) -> bool {
        self.features.get(id).copied().unwrap_or(true)
    }
}

/// Removes an invalid `theme` so it takes its default, and turns a `[features]` entry that is
/// not a bool into `false` (a module never switches on by a typo); adds one line per change to
/// `problems`.
fn drop_invalid_values(table: &mut toml::Table, problems: &mut Vec<String>) {
    if let Some(theme) = table.get("theme")
        && theme.clone().try_into::<ThemeMode>().is_err()
    {
        table.remove("theme");
        problems.push("invalid `theme` in the config; using its default".to_string());
    }
    match table.get_mut("features") {
        None => {}
        Some(toml::Value::Table(features)) => {
            for (key, value) in features.iter_mut().filter(|(_, value)| !value.is_bool()) {
                *value = toml::Value::Boolean(false);
                problems.push(format!(
                    "invalid `{key}` in the [features] section of the config; the module is off"
                ));
            }
        }
        Some(_) => {
            table.remove("features");
            problems.push("invalid [features] section in the config; using its defaults".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    /// Writes `text` as a config file and loads it.
    fn load_text(name: &str, text: &str) -> Result<Settings> {
        let tmp = test_dir(name);
        let path = tmp.join("config.toml");
        fs::write(&path, text).unwrap();
        Settings::load(&path)
    }

    fn features(pairs: &[(&str, bool)]) -> BTreeMap<String, bool> {
        pairs.iter().map(|&(id, on)| (id.to_string(), on)).collect()
    }

    #[test]
    fn default_theme_is_system_and_no_features_listed() {
        let settings = Settings::default();
        assert_eq!(settings.theme, ThemeMode::System);
        assert!(settings.features.is_empty());
    }

    #[test]
    fn missing_file_gives_defaults() {
        let tmp = test_dir("missing");
        let path = tmp.join("config.toml");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    }

    #[test]
    fn missing_directory_gives_defaults() {
        let tmp = test_dir("missing-dir");
        let path = tmp.join("nope").join("config.toml");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    }

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(load_text("empty", "").unwrap(), Settings::default());
    }

    #[test]
    fn file_with_only_unknown_keys_gives_defaults_and_keeps_them() {
        let text = "future_option = 42\n[future_table]\nx = \"y\"\n";
        let settings = load_text("only-unknown", text).unwrap();
        assert_eq!(settings.theme, ThemeMode::System);
        assert!(settings.features.is_empty());
        let keys: Vec<&str> = settings.other.keys().map(String::as_str).collect();
        assert_eq!(keys, ["future_option", "future_table"]);
    }

    #[test]
    fn unknown_key_next_to_known_one_is_ignored() {
        let settings = load_text("unknown", "theme = \"light\"\nfuture_option = 42\n").unwrap();
        assert_eq!(settings.theme, ThemeMode::Light);
    }

    #[test]
    fn every_theme_value_loads() {
        for (word, mode) in [
            ("system", ThemeMode::System),
            ("light", ThemeMode::Light),
            ("dark", ThemeMode::Dark),
        ] {
            let settings =
                load_text(&format!("theme-{word}"), &format!("theme = \"{word}\"")).unwrap();
            assert_eq!(settings.theme, mode, "theme = {word}");
        }
    }

    fn load_problems(name: &str, text: &str) -> Loaded {
        let tmp = test_dir(name);
        let path = tmp.join("config.toml");
        fs::write(&path, text).unwrap();
        Settings::load_with(&path, &[]).unwrap()
    }

    #[test]
    fn invalid_theme_values_take_the_default_and_report_one_problem() {
        for text in [
            "theme = \"purple\"",
            "theme = \"Dark\"",
            "theme = \"DARK\"",
            "theme = \"\"",
            "theme = 3",
            "theme = true",
            "theme = [\"dark\"]",
        ] {
            let loaded = load_problems("invalid-theme", text);
            assert_eq!(loaded.settings, Settings::default(), "{text}");
            assert_eq!(
                loaded.problems,
                ["invalid `theme` in the config; using its default"],
                "{text}"
            );
            assert_eq!(loaded.migrated_from, None);
        }
    }

    #[test]
    fn a_bad_theme_does_not_drop_the_rest_of_the_file() {
        let text = "theme = \"purple\"\n[features]\nclipboard = false\n[demo]\ncount = 2\n";
        let loaded = load_problems("bad-theme-rest", text);
        assert_eq!(loaded.settings.features, features(&[("clipboard", false)]));
        assert_eq!(loaded.settings.section::<Demo>("demo").unwrap().count, 2);
        assert_eq!(loaded.problems.len(), 1);
    }

    #[test]
    fn toml_syntax_error_is_an_error_naming_the_file() {
        let error = load_text("syntax", "theme = \"dark").unwrap_err();
        assert!(
            error.to_string().starts_with("invalid config "),
            "{error:#}"
        );
        assert!(error.to_string().ends_with("config.toml"), "{error:#}");
    }

    #[test]
    fn half_written_file_is_an_error() {
        assert!(load_text("half", "theme = \"da").is_err());
        assert!(load_text("half-table", "[features\nclipboard = false").is_err());
    }

    #[test]
    fn unreadable_path_is_an_error() {
        let dir = test_dir("unreadable");
        fs::create_dir(dir.join("config.toml")).unwrap();
        let error = Settings::load(&dir.join("config.toml")).unwrap_err();
        assert!(error.to_string().starts_with("cannot read "), "{error:#}");
    }

    #[test]
    fn non_utf8_file_is_an_error() {
        let tmp = test_dir("non-utf8");
        let path = tmp.join("config.toml");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(Settings::load(&path).is_err());
    }

    #[test]
    fn every_theme_round_trips_through_the_file() {
        for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            let tmp = test_dir("round-trip");
            let path = tmp.join("config.toml");
            let settings = Settings {
                theme: mode,
                features: BTreeMap::new(),
                ..Settings::default()
            };
            settings.save(&path).unwrap();
            assert_eq!(Settings::load(&path).unwrap(), settings, "{mode:?}");
        }
    }

    #[test]
    fn saved_file_uses_lowercase_words_and_a_features_table() {
        let tmp = test_dir("format");
        let path = tmp.join("config.toml");
        let settings = Settings {
            theme: ThemeMode::Dark,
            features: features(&[("clipboard", false), ("audio", true)]),
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "theme = \"dark\"\n\n[features]\naudio = true\nclipboard = false\n"
        );
        assert_eq!(Settings::load(&path).unwrap(), settings);
    }

    #[test]
    fn save_replaces_existing_file_and_creates_missing_directory() {
        let tmp = test_dir("replace");
        let path = tmp.join("nested").join("config.toml");
        Settings {
            theme: ThemeMode::Dark,
            features: features(&[("clipboard", false)]),
            ..Settings::default()
        }
        .save(&path)
        .unwrap();
        Settings::default().save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn save_fails_when_parent_cannot_be_created() {
        let dir = test_dir("blocked");
        fs::write(dir.join("file"), "").unwrap();
        assert!(
            Settings::default()
                .save(&dir.join("file").join("config.toml"))
                .is_err()
        );
    }

    #[test]
    fn features_table_loads() {
        let settings =
            load_text("features", "[features]\nclipboard = false\naudio = true\n").unwrap();
        assert_eq!(
            settings.features,
            features(&[("clipboard", false), ("audio", true)])
        );
        assert_eq!(settings.theme, ThemeMode::System);
    }

    #[test]
    fn empty_features_table_loads_as_empty() {
        let settings = load_text("features-empty", "[features]\n").unwrap();
        assert!(settings.features.is_empty());
    }

    #[test]
    fn a_non_bool_feature_value_reads_as_off_with_one_problem() {
        let loaded = load_problems(
            "features-bad",
            "[features]\nclipboard = \"no\"\naudio = false\nisland = 0\n",
        );
        assert_eq!(
            loaded.settings.features,
            features(&[("clipboard", false), ("audio", false), ("island", false)])
        );
        assert!(!loaded.settings.feature_enabled("clipboard"));
        assert_eq!(
            loaded.problems,
            [
                "invalid `clipboard` in the [features] section of the config; the module is off",
                "invalid `island` in the [features] section of the config; the module is off",
            ]
        );
    }

    #[test]
    fn a_features_value_that_is_not_a_table_is_dropped_with_one_problem() {
        for text in ["features = 1", "features = \"x\"", "features = [true]"] {
            let loaded = load_problems("features-not-table", &format!("theme = \"dark\"\n{text}"));
            assert_eq!(loaded.settings.theme, ThemeMode::Dark, "{text}");
            assert!(loaded.settings.features.is_empty(), "{text}");
            assert_eq!(
                loaded.problems,
                ["invalid [features] section in the config; using its defaults"],
                "{text}"
            );
        }
    }

    #[test]
    fn problems_never_quote_the_files_values() {
        let loaded = load_problems(
            "no-values",
            "theme = \"secret-theme\"\n[features]\nclipboard = \"secret-flag\"\n",
        );
        assert_eq!(loaded.problems.len(), 2);
        for line in &loaded.problems {
            assert!(!line.contains("secret"), "{line}");
        }
    }

    #[test]
    fn a_good_file_reports_no_problems() {
        let loaded = load_problems("no-problems", "theme = \"dark\"\n[features]\na = true\n");
        assert!(loaded.problems.is_empty());
        assert_eq!(loaded.migrated_from, None);
    }

    fn rename_old_to_new(table: &mut toml::Table) {
        crate::rename_key(table, "demo", "old", "count");
    }

    #[test]
    fn load_with_runs_steps_and_reports_the_version_found() {
        let loaded = {
            let tmp = test_dir("load-with");
            let path = tmp.join("config.toml");
            fs::write(&path, "theme = \"dark\"\n[demo]\nold = 5\n").unwrap();
            Settings::load_with(&path, &[rename_old_to_new]).unwrap()
        };
        assert_eq!(loaded.migrated_from, Some(0));
        assert_eq!(loaded.settings.section::<Demo>("demo").unwrap().count, 5);
        assert_eq!(
            loaded.settings.other["config_version"].as_integer(),
            Some(1)
        );
    }

    #[test]
    fn load_with_no_steps_and_a_newer_file_report_no_migration() {
        let loaded = load_problems("newer", "config_version = 4\ntheme = \"dark\"\n");
        assert_eq!(loaded.migrated_from, None);
        assert_eq!(
            loaded.settings.other["config_version"].as_integer(),
            Some(4)
        );
        let loaded = load_problems("no-version", "theme = \"dark\"\n");
        assert!(!loaded.settings.other.contains_key("config_version"));
    }

    #[test]
    fn a_bad_config_version_is_a_problem_and_the_rest_loads() {
        let loaded = load_problems("bad-version", "config_version = \"x\"\ntheme = \"dark\"\n");
        assert_eq!(loaded.settings.theme, ThemeMode::Dark);
        assert_eq!(
            loaded.problems,
            ["invalid `config_version` in the config; read as 0"]
        );
        assert!(!loaded.settings.other.contains_key("config_version"));
        assert!(loaded.stamped && loaded.migrated_from.is_none());
    }

    #[test]
    fn a_missing_file_carries_the_current_version_only_when_there_are_steps() {
        let tmp = test_dir("fresh");
        let path = tmp.join("config.toml");
        let loaded = Settings::load_with(&path, &[rename_old_to_new]).unwrap();
        assert_eq!(loaded.settings, Settings::fresh(&[rename_old_to_new]));
        assert_eq!(
            loaded.settings.other["config_version"].as_integer(),
            Some(1)
        );
        assert_eq!((loaded.migrated_from, loaded.stamped), (None, false));
        assert_eq!(Settings::fresh(&[]), Settings::default());
        assert!(Settings::default().other.is_empty());
    }

    #[test]
    fn a_file_a_step_does_not_alter_is_stamped_not_migrated() {
        let tmp = test_dir("stamp-only");
        let path = tmp.join("config.toml");
        fs::write(&path, "theme = \"dark\"\n").unwrap();
        let loaded = Settings::load_with(&path, &[rename_old_to_new]).unwrap();
        assert_eq!((loaded.migrated_from, loaded.stamped), (None, true));
        assert_eq!(
            loaded.settings.other["config_version"].as_integer(),
            Some(1)
        );
    }

    #[test]
    fn load_with_tells_a_migration_a_stamp_and_a_dropped_version_apart() {
        fn nothing(_: &mut toml::Table) {}
        let none: &[Step] = &[];
        let renames: &[Step] = &[rename_old_to_new];
        let renames_last: &[Step] = &[nothing, rename_old_to_new];
        for (text, steps, migrated_from, stamped, version_dropped) in [
            ("[demo]\nold = 5\n", none, None, false, false),
            ("theme = \"purple\"\n", none, None, false, false),
            ("[demo]\ncount = 5\n", renames, None, true, false),
            ("[demo]\nold = 5\n", renames, Some(0), false, false),
            (
                "config_version = 1\n[demo]\nold = 5\n",
                renames_last,
                Some(1),
                false,
                false,
            ),
            (
                "config_version = 2\n[demo]\nold = 5\n",
                renames_last,
                None,
                false,
                false,
            ),
            ("config_version = -1\n", none, None, true, true),
            (
                "config_version = -1\n[demo]\ncount = 5\n",
                renames,
                None,
                true,
                true,
            ),
            (
                "config_version = -1\n[demo]\nold = 5\n",
                renames,
                Some(0),
                false,
                true,
            ),
        ] {
            let tmp = test_dir("load-flags");
            let path = tmp.join("config.toml");
            fs::write(&path, text).unwrap();
            let loaded = Settings::load_with(&path, steps).unwrap();
            assert_eq!(
                (loaded.migrated_from, loaded.stamped, loaded.version_dropped),
                (migrated_from, stamped, version_dropped),
                "{} steps on {text}",
                steps.len()
            );
        }
    }

    #[test]
    fn config_version_survives_load_then_save_before_the_tables() {
        let tmp = test_dir("version-round-trip");
        let path = tmp.join("config.toml");
        fs::write(
            &path,
            "config_version = 3\ntheme = \"light\"\n[features]\nclipboard = false\n[demo]\ncount = 1\n",
        )
        .unwrap();
        let settings = Settings::load(&path).unwrap();
        settings.save(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        let version = saved.find("config_version = 3").expect(&saved);
        assert!(version < saved.find("[features]").unwrap(), "{saved}");
        assert!(version < saved.find("[demo]").unwrap(), "{saved}");
        assert_eq!(Settings::load(&path).unwrap(), settings);
    }

    #[test]
    fn feature_enabled_follows_the_table_and_defaults_to_enabled() {
        let settings = Settings {
            theme: ThemeMode::System,
            features: features(&[("clipboard", false), ("audio", true)]),
            ..Settings::default()
        };
        assert!(!settings.feature_enabled("clipboard"));
        assert!(settings.feature_enabled("audio"));
        assert!(settings.feature_enabled("island"), "unlisted feature");
        assert!(settings.feature_enabled(""), "empty id is unlisted");
        assert!(
            settings.feature_enabled("Clipboard"),
            "ids are case-sensitive"
        );
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(default)]
    struct Demo {
        hotkey: String,
        count: u32,
    }

    #[test]
    fn missing_section_reads_as_default() {
        let settings = load_text("section-missing", "theme = \"dark\"").unwrap();
        assert_eq!(settings.section::<Demo>("demo").unwrap(), Demo::default());
    }

    #[test]
    fn section_reads_typed_values_with_defaults_for_missing_keys() {
        let settings = load_text(
            "section-typed",
            "[demo]\nhotkey = \"cmd+k\"\nextra = true\n",
        )
        .unwrap();
        assert_eq!(
            settings.section::<Demo>("demo").unwrap(),
            Demo {
                hotkey: "cmd+k".into(),
                count: 0
            }
        );
    }

    #[test]
    fn empty_section_reads_as_default() {
        let settings = load_text("section-empty", "[demo]\n").unwrap();
        assert_eq!(settings.section::<Demo>("demo").unwrap(), Demo::default());
    }

    #[test]
    fn broken_section_is_an_error_but_the_rest_loads() {
        for text in [
            "theme = \"dark\"\n[demo]\ncount = \"many\"\n",
            "theme = \"dark\"\n[demo]\nhotkey = 5\n",
            "theme = \"dark\"\ndemo = 3\n",
            "theme = \"dark\"\ndemo = \"x\"\n",
        ] {
            let settings = load_text("section-broken", text).unwrap();
            assert_eq!(settings.theme, ThemeMode::Dark, "{text}");
            let error = settings.section::<Demo>("demo").unwrap_err();
            assert_eq!(
                error.to_string(),
                "invalid [demo] section in the config",
                "{text}"
            );
        }
    }

    #[test]
    fn section_by_key_drops_only_the_keys_that_do_not_fit() {
        let (demo, errors) = load_text("by-key-good", "[demo]\nhotkey = \"k\"\ncount = 2\n")
            .unwrap()
            .section_by_key::<Demo>("demo");
        assert_eq!(
            (demo, errors.len()),
            (
                Demo {
                    hotkey: "k".into(),
                    count: 2
                },
                0
            )
        );

        let settings = load_text(
            "by-key-one",
            "[demo]\nhotkey = \"k\"\ncount = \"many\"\nextra = 1\n",
        )
        .unwrap();
        let (demo, errors) = settings.section_by_key::<Demo>("demo");
        assert_eq!(
            demo,
            Demo {
                hotkey: "k".into(),
                count: 0
            }
        );
        let messages: Vec<String> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(
            messages,
            ["invalid `count` in the [demo] section of the config"]
        );

        let settings = load_text("by-key-all", "[demo]\nhotkey = 1\ncount = -1\n").unwrap();
        let (demo, errors) = settings.section_by_key::<Demo>("demo");
        assert_eq!((demo, errors.len()), (Demo::default(), 2), "every key bad");
    }

    #[test]
    fn section_by_key_of_a_missing_empty_or_non_table_section() {
        for (name, text, errors) in [
            ("by-key-missing", "theme = \"dark\"", 0),
            ("by-key-empty", "[demo]\n", 0),
            ("by-key-number", "demo = 3\n", 1),
            ("by-key-text", "demo = \"x\"\n", 1),
        ] {
            let (demo, found) = load_text(name, text)
                .unwrap()
                .section_by_key::<Demo>("demo");
            assert_eq!((demo, found.len()), (Demo::default(), errors), "{text}");
        }
        let (_, found) = load_text("by-key-msg", "demo = 3\n")
            .unwrap()
            .section_by_key::<Demo>("demo");
        assert_eq!(found[0].to_string(), "invalid [demo] section in the config");
    }

    #[test]
    fn unknown_sections_and_keys_survive_load_then_save() {
        let tmp = test_dir("round-trip-other");
        let path = tmp.join("config.toml");
        let text = "theme = \"light\"\nfuture_option = 42\n\n[features]\nclipboard = false\n\n[clipboard]\nhotkey = \"cmd+shift+v\"\nfuture_key = [1, 2]\n\n[audio]\nvolume = 0.5\n";
        fs::write(&path, text).unwrap();
        let mut settings = Settings::load(&path).unwrap();
        // What the settings window does when the theme changes.
        settings.theme = ThemeMode::Dark;
        settings.save(&path).unwrap();
        let reloaded = Settings::load(&path).unwrap();
        assert_eq!(reloaded.theme, ThemeMode::Dark);
        assert_eq!(reloaded.features, features(&[("clipboard", false)]));
        assert_eq!(reloaded.other, settings.other);
        let saved = fs::read_to_string(&path).unwrap();
        for part in [
            "future_option = 42",
            "[clipboard]",
            "hotkey = \"cmd+shift+v\"",
            "future_key = [1, 2]",
            "[audio]",
            "volume = 0.5",
        ] {
            assert!(saved.contains(part), "{part} missing from:\n{saved}");
        }
    }

    #[test]
    fn known_keys_are_not_duplicated_into_other() {
        let settings =
            load_text("no-dup", "theme = \"dark\"\n[features]\nclipboard = true\n").unwrap();
        assert!(settings.other.is_empty());
    }

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Popover {
        section: String,
    }

    #[test]
    fn set_section_round_trips_and_keeps_other_sections() {
        let tmp = test_dir("set-section");
        let path = tmp.join("config.toml");
        fs::write(
            &path,
            "theme = \"dark\"\n[clipboard]\nhotkey = \"ctrl+opt+cmd+v\"\n",
        )
        .unwrap();
        let mut settings = Settings::load(&path).unwrap();
        settings
            .set_section(
                "popover",
                &Popover {
                    section: "audio".into(),
                },
            )
            .unwrap();
        settings.save(&path).unwrap();
        let reloaded = Settings::load(&path).unwrap();
        assert_eq!(
            reloaded.section::<Popover>("popover").unwrap(),
            Popover {
                section: "audio".into()
            }
        );
        assert_eq!(
            reloaded.other["clipboard"]["hotkey"].as_str(),
            Some("ctrl+opt+cmd+v")
        );
        assert_eq!(reloaded.theme, ThemeMode::Dark);
    }

    #[test]
    fn set_section_replaces_the_previous_value() {
        let mut settings = Settings::default();
        settings
            .set_section(
                "popover",
                &Popover {
                    section: "clipboard".into(),
                },
            )
            .unwrap();
        settings
            .set_section(
                "popover",
                &Popover {
                    section: "audio".into(),
                },
            )
            .unwrap();
        assert_eq!(
            settings.section::<Popover>("popover").unwrap().section,
            "audio"
        );
        assert_eq!(settings.other.len(), 1);
    }

    #[test]
    fn set_key_keeps_the_other_keys_of_the_section_and_other_sections() {
        let tmp = test_dir("set-key");
        let path = tmp.join("config.toml");
        fs::write(
            &path,
            "[clipboard]\nhotkey = \"cmd+shift+v\"\nfuture = 1\n[popover]\nsection = \"audio\"\n",
        )
        .unwrap();
        let mut settings = Settings::load(&path).unwrap();
        settings.set_key("clipboard", "paste_on_select", false);
        settings.save(&path).unwrap();
        let saved: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["clipboard"]["hotkey"].as_str(), Some("cmd+shift+v"));
        assert_eq!(
            saved["clipboard"]["future"].as_integer(),
            Some(1),
            "unknown key kept"
        );
        assert_eq!(saved["clipboard"]["paste_on_select"].as_bool(), Some(false));
        assert_eq!(saved["popover"]["section"].as_str(), Some("audio"));
    }

    #[test]
    fn set_key_creates_a_missing_section_and_replaces_a_non_table() {
        let mut settings = Settings::default();
        settings.set_key("clipboard", "paste_on_select", true);
        assert_eq!(
            settings.other["clipboard"]["paste_on_select"].as_bool(),
            Some(true)
        );
        settings.set_key("clipboard", "paste_on_select", false);
        assert_eq!(
            settings.other["clipboard"]["paste_on_select"].as_bool(),
            Some(false),
            "overwritten"
        );
        settings
            .other
            .insert("broken".into(), toml::Value::Integer(5));
        settings.set_key("broken", "on", true);
        assert_eq!(settings.other["broken"]["on"].as_bool(), Some(true));
        assert_eq!(settings.other["broken"].as_table().unwrap().len(), 1);
    }

    #[test]
    fn set_key_if_missing_fills_only_an_absent_key() {
        let mut settings = Settings::default();
        assert!(!settings.has_key("timer", "keep_done"), "no section");
        settings.set_key_if_missing("timer", "keep_done", "forever");
        assert_eq!(
            settings.other["timer"]["keep_done"].as_str(),
            Some("forever")
        );
        settings.set_key("timer", "keep_done", "1h");
        settings.set_key_if_missing("timer", "keep_done", "forever");
        assert_eq!(
            settings.other["timer"]["keep_done"].as_str(),
            Some("1h"),
            "a value already there is kept"
        );
        settings.set_key("timer", "sound", "not a bool");
        settings.set_key_if_missing("timer", "sound", false);
        assert_eq!(
            settings.other["timer"]["sound"].as_str(),
            Some("not a bool"),
            "also one this version cannot read"
        );
        settings.set_key_if_missing("timer", "default_minutes", 5);
        assert_eq!(settings.other["timer"].as_table().unwrap().len(), 3);
        settings
            .other
            .insert("broken".into(), toml::Value::Integer(5));
        assert!(
            !settings.has_key("broken", "on"),
            "a section that is no table"
        );
    }

    #[test]
    fn set_table_entry_adds_and_removes_one_key_and_keeps_the_rest() {
        let mut settings = Settings::default();
        settings.set_key("clipboard", "hotkey", "x");
        settings.set_table_entry("clipboard", "apps", "com.a", Some("never"));
        settings.set_table_entry("clipboard", "apps", "com.b", Some("future"));
        settings.set_table_entry("clipboard", "apps", "com.a", Some("never"));
        let apps = &settings.other["clipboard"]["apps"];
        assert_eq!(apps.as_table().unwrap().len(), 2);
        assert_eq!(apps["com.b"].as_str(), Some("future"));
        settings.set_table_entry("clipboard", "apps", "com.a", None);
        settings.set_table_entry("clipboard", "apps", "com.missing", None);
        let apps = settings.other["clipboard"]["apps"].as_table().unwrap();
        assert_eq!(apps.keys().collect::<Vec<_>>(), ["com.b"]);
        assert_eq!(settings.other["clipboard"]["hotkey"].as_str(), Some("x"));
        settings.set_table_entry("clipboard", "apps", "com.b", None);
        assert!(
            settings.other["clipboard"]["apps"]
                .as_table()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn set_table_entry_replaces_a_non_table_and_creates_a_missing_section() {
        let mut settings = Settings::default();
        settings.set_table_entry("clipboard", "apps", "com.a", None);
        assert!(
            settings.other["clipboard"]["apps"]
                .as_table()
                .unwrap()
                .is_empty()
        );
        settings.set_key("clipboard", "apps", 5);
        settings.set_table_entry("clipboard", "apps", "com.a", Some("never"));
        assert_eq!(
            settings.other["clipboard"]["apps"]["com.a"].as_str(),
            Some("never")
        );
    }

    #[test]
    fn set_section_of_a_non_table_value_is_an_error() {
        let mut settings = Settings::default();
        assert!(settings.set_section("x", &Option::<u8>::None).is_err());
    }
}
