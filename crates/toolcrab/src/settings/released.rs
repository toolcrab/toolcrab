//! What past releases wrote must stay readable: the frozen registry of each release
//! (`snapshots/released/settings_<version>.jsonl`) and a whole `config.toml` of each
//! (`config_<version>.toml`). A new file in that folder is picked up without a code change.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};
use toolcrab_core::setting::{self, Kind, SettingSpec};
use toolcrab_core::testing::TempDir;
use toolcrab_core::{Settings, Step, migrate};

use super::*;
use crate::settings_commands::tests::registry;

fn snapshots() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/snapshots")
}

/// `(release, path)` of each `released/<prefix><release>.<extension>`, in name order.
fn released_files(prefix: &str, extension: &str) -> Vec<(String, PathBuf)> {
    let mut files: Vec<_> = fs::read_dir(snapshots().join("released"))
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name()?.to_str()?;
            let release = name
                .strip_prefix(prefix)?
                .strip_suffix(&format!(".{extension}"))?
                .to_string();
            Some((release, path))
        })
        .collect();
    files.sort();
    files
}

fn rows(path: &std::path::Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Values a user of the release could have saved for `row` (a `settings.list` row).
fn samples(row: &Value) -> Vec<Value> {
    let mut samples = vec![row["default"].clone()];
    match row["type"].as_str().unwrap() {
        "boolean" => samples.extend([json!(true), json!(false)]),
        "enum" => samples.extend(row["choices"].as_array().unwrap().iter().cloned()),
        "integer" => samples.extend([row["min"].clone(), row["max"].clone()]),
        "list" => {
            samples.push(json!([]));
            samples.extend(row.get("choices").cloned());
        }
        "integer_list" => samples.extend([json!([row["min"]]), json!([row["max"]])]),
        _ => {}
    }
    samples
}

/// `(section, key, value)` of every key of `table`, two levels deep (`""` for a top-level key);
/// `config_version` is left out.
fn pairs(table: &toml::Table) -> Vec<(String, String, toml::Value)> {
    let mut pairs = Vec::new();
    for (key, value) in table {
        match value {
            _ if key == toolcrab_core::VERSION_KEY => {}
            toml::Value::Table(section) => pairs.extend(
                section
                    .iter()
                    .map(|(inner, value)| (key.clone(), inner.clone(), value.clone())),
            ),
            value => pairs.push((String::new(), key.clone(), value.clone())),
        }
    }
    pairs
}

fn json_of(value: &toml::Value) -> Value {
    serde_json::to_value(value).unwrap()
}

/// One line per `rows` setting of `release` that the current `specs` do not read after `steps`
/// ran on a file holding a value of it. A key a step removed passes.
fn unreadable(release: &str, rows: &[Value], specs: &[SettingSpec], steps: &[Step]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let (section, key) = name.rsplit_once('.').unwrap_or(("", name));
        let values = if row["type"] == "table" {
            vec![json!({})]
        } else {
            samples(row)
        };
        for value in values {
            let mut table = toml::Table::new();
            let stored = toml::Value::try_from(&value).unwrap();
            if section.is_empty() {
                table.insert(key.to_string(), stored);
            } else {
                table.insert(
                    section.to_string(),
                    toml::Value::Table(toml::Table::from_iter([(key.to_string(), stored)])),
                );
            }
            migrate(&mut table, steps);
            for (section, key, value) in pairs(&table) {
                let why = match specs
                    .iter()
                    .find(|spec| spec.section == section && spec.key == key)
                {
                    None => Some("no such setting".to_string()),
                    Some(spec) if matches!(spec.kind, Kind::Table { .. }) => None,
                    Some(spec) => setting::validate(spec, &json_of(&value)).err(),
                };
                if let Some(why) = why {
                    let line = format!(
                        "`{name}` of release {release} is not readable any more: add a step to \
                         config_migrations::STEPS (rename, remove or convert it) [{why}]"
                    );
                    if !found.contains(&line) {
                        found.push(line);
                    }
                }
            }
        }
    }
    found
}

#[test]
fn every_setting_of_every_release_is_still_readable() {
    let specs = registry();
    let files = released_files("settings_", "jsonl");
    assert!(!files.is_empty());
    for (release, path) in files {
        let found = unreadable(&release, &rows(&path), &specs, config_migrations::STEPS);
        assert!(found.is_empty(), "{}", found.join("\n"));
    }
}

#[test]
fn this_release_has_its_registry_frozen() {
    let name = format!("settings_{}.jsonl", env!("CARGO_PKG_VERSION"));
    let frozen = snapshots().join("released").join(&name);
    if !frozen.exists() && std::env::var_os("TOOLCRAB_BLESS").is_some() {
        let current = fs::read(snapshots().join("settings_list.jsonl")).unwrap();
        toolcrab_core::write_atomically(&frozen, &current).unwrap();
    }
    assert!(
        frozen.exists(),
        "{name} is missing: run TOOLCRAB_BLESS=1 cargo test -p toolcrab once after the version bump"
    );
}

mod guard {
    use toolcrab_core::rename_key;

    use super::*;

    fn spec(key: &'static str, kind: Kind, default: Value) -> SettingSpec {
        SettingSpec::new("demo", key, "Demo", kind, default, "Demo.")
    }

    fn row(name: &str, kind: Value) -> Value {
        let mut row = json!({ "name": name, "default": null });
        row.as_object_mut()
            .unwrap()
            .extend(kind.as_object().unwrap().clone());
        row
    }

    fn check(rows: &[Value], specs: &[SettingSpec], steps: &[Step]) -> Vec<String> {
        unreadable("9.9.9", rows, specs, steps)
    }

    fn count() -> SettingSpec {
        spec("count", Kind::Integer { min: 1, max: 10 }, json!(5))
    }

    fn count_row() -> Value {
        let mut row = row(
            "demo.count",
            json!({ "type": "integer", "min": 1, "max": 10 }),
        );
        row["default"] = json!(5);
        row
    }

    #[test]
    fn a_setting_that_is_unchanged_is_readable() {
        assert_eq!(check(&[count_row()], &[count()], &[]), Vec::<String>::new());
    }

    #[test]
    fn a_missing_key_is_reported_with_what_to_do() {
        let found = check(
            &[count_row()],
            &[spec("other", Kind::Bool, json!(true))],
            &[],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(
                "`demo.count` of release 9.9.9 is not readable any more: add a step to \
                 config_migrations::STEPS (rename, remove or convert it)"
            ),
            "{}",
            found[0]
        );
    }

    #[test]
    fn a_rename_step_makes_the_problem_go_away() {
        let renamed = spec("number", Kind::Integer { min: 1, max: 10 }, json!(5));
        let steps: &[Step] = &[|table| rename_key(table, "demo", "count", "number")];
        assert_eq!(
            check(&[count_row()], std::slice::from_ref(&renamed), &[]).len(),
            1
        );
        assert!(check(&[count_row()], &[renamed], steps).is_empty());
    }

    #[test]
    fn a_step_that_removes_the_key_passes() {
        let steps: &[Step] = &[|table| {
            if let Some(toml::Value::Table(section)) = table.get_mut("demo") {
                section.remove("count");
            }
        }];
        let other = [spec("other", Kind::Bool, json!(true))];
        assert!(check(&[count_row()], &other, steps).is_empty());
    }

    #[test]
    fn a_shrunk_integer_range_is_reported_at_the_end_that_was_lost() {
        let shrunk = spec("count", Kind::Integer { min: 1, max: 5 }, json!(5));
        let found = check(&[count_row()], &[shrunk], &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("must be at most 5"), "{}", found[0]);
        let raised = spec("count", Kind::Integer { min: 3, max: 10 }, json!(5));
        let found = check(&[count_row()], &[raised], &[]);
        assert!(found[0].contains("must be at least 3"), "{found:?}");
    }

    #[test]
    fn an_enum_that_lost_a_choice_is_reported() {
        let mut released = row(
            "demo.mode",
            json!({ "type": "enum", "choices": ["a", "b"] }),
        );
        released["default"] = json!("a");
        let now = spec("mode", Kind::Enum(vec!["a"]), json!("a"));
        let found = check(&[released], &[now], &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("must be one of: a"), "{}", found[0]);
    }

    #[test]
    fn a_list_that_lost_a_member_or_a_list_that_became_numbers_is_reported() {
        let mut released = row(
            "demo.cards",
            json!({ "type": "list", "choices": ["a", "b"] }),
        );
        released["default"] = json!(["a"]);
        let now = spec(
            "cards",
            Kind::List {
                members: Some(vec!["a"]),
            },
            json!(["a"]),
        );
        assert_eq!(check(&[released.clone()], &[now], &[]).len(), 1);
        let numbers = spec(
            "cards",
            Kind::Numbers {
                min: 1,
                max: 5,
                max_items: 2,
            },
            json!([1]),
        );
        assert!(!check(&[released], &[numbers], &[]).is_empty());
    }

    #[test]
    fn a_table_is_only_checked_for_being_there() {
        let table = row(
            "demo.rules",
            json!({ "type": "table", "command": "demo.rule" }),
        );
        let now = spec(
            "rules",
            Kind::Table {
                command: "demo.rule",
            },
            json!({}),
        );
        assert!(check(std::slice::from_ref(&table), &[now], &[]).is_empty());
        assert_eq!(check(&[table], &[count()], &[]).len(), 1);
    }

    #[test]
    fn a_top_level_key_and_a_feature_are_found_by_their_names() {
        let mut theme = row(
            "theme",
            json!({ "type": "enum", "choices": ["system", "dark"] }),
        );
        theme["default"] = json!("system");
        let mut feature = row("features.clipboard", json!({ "type": "boolean" }));
        feature["default"] = json!(true);
        let specs = [
            SettingSpec::new(
                "",
                "theme",
                "Theme",
                Kind::Enum(vec!["system", "dark"]),
                json!("system"),
                "Theme.",
            ),
            SettingSpec::new(
                "features",
                "clipboard",
                "Clipboard",
                Kind::Bool,
                json!(true),
                "On.",
            ),
        ];
        assert!(check(&[theme.clone(), feature.clone()], &specs, &[]).is_empty());
        assert_eq!(check(&[theme, feature], &[], &[]).len(), 2);
    }
}

/// A copy of `release`'s config file `from` in a fresh directory, and its path.
fn copied_config(release: &str, from: &std::path::Path) -> (TempDir, PathBuf) {
    let dir = TempDir::new(&format!("released-config-{release}"));
    let path = dir.join("config.toml");
    fs::copy(from, &path).unwrap();
    (dir, path)
}

/// The problems of every settings struct of a section the registry tests enumerate
/// (`settings_commands::tests::struct_keys`).
fn section_problems(settings: &Settings) -> Vec<String> {
    use toolcrab_ui::host::read_section;
    macro_rules! read {
        ($($ty:ty => $id:expr),* $(,)?) => {{
            let mut problems = Vec::new();
            $(problems.extend(read_section::<$ty>(settings, $id).1);)*
            problems
        }};
    }
    read!(
        crate::update::UpdateSettings => crate::update::SECTION,
        crate::move_app::MoveSettings => crate::update::SECTION,
        toolcrab_clipboard::ClipboardSettings => "clipboard",
        toolcrab_clipboard::SelectionSettings => toolcrab_clipboard::SELECTION,
        toolcrab_audio::AudioSettings => "audio",
        toolcrab_island::IslandSettings => "island",
        toolcrab_timer::TimerSettings => "timer",
        toolcrab_dictation::DictationSettings => toolcrab_dictation::ID,
        toolcrab_read_aloud::ReadAloudSettings => toolcrab_read_aloud::ID,
        toolcrab_text::TextSettings => toolcrab_text::ID,
        toolcrab_color::ColorSettings => "color",
        toolcrab_monitor::MonitorSettings => "monitor",
        toolcrab_processes::ProcessesSettings => "processes",
        toolcrab_homebrew::HomebrewSettings => "homebrew",
        crate::popover::PopoverSettings => "popover",
        setting::AgentsSettings => setting::AGENTS,
    )
}

/// A release's config file is a whole-file promise: a version bump that cannot read it needs a
/// migration step first.
#[test]
fn a_config_written_by_a_release_still_loads_and_keeps_every_key() {
    let specs = registry();
    let files = released_files("config_", "toml");
    assert!(!files.is_empty());
    for (release, original) in files {
        let (dir, path) = copied_config(&release, &original);
        let text = fs::read_to_string(&path).unwrap();
        let loaded = Settings::load_with(&path, config_migrations::STEPS).unwrap();
        assert_eq!(loaded.problems, Vec::<String>::new(), "{release}");

        let startup = start_with(&path, config_migrations::STEPS);
        assert!(startup.loaded && startup.save, "{release}");
        assert_eq!(startup.broken_copy, None, "{release}");
        assert!(!dir.join("config.toml.broken").exists(), "{release}");
        assert_eq!(startup.settings, loaded.settings, "{release}");
        assert_eq!(
            section_problems(&startup.settings),
            Vec::<String>::new(),
            "{release}"
        );

        let mut migrated: toml::Table = toml::from_str(&text).unwrap();
        migrate(&mut migrated, config_migrations::STEPS);
        for (section, key, value) in pairs(&migrated) {
            let Some(spec) = specs
                .iter()
                .find(|spec| spec.section == section && spec.key == key)
            else {
                continue;
            };
            let expected = json_of(&value);
            assert_eq!(
                setting::read(&startup.settings, spec),
                expected,
                "{release}: {}",
                spec.name()
            );
            if !matches!(spec.kind, Kind::Table { .. }) {
                assert_eq!(setting::validate(spec, &expected), Ok(()), "{release}");
            }
        }

        startup.settings.save(&path).unwrap();
        let again = Settings::load_with(&path, config_migrations::STEPS).unwrap();
        assert_eq!(again.settings, startup.settings, "{release}: round trip");
        assert!(again.problems.is_empty(), "{release}");
        let saved: toml::Table = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let saved = pairs(&saved);
        for pair in pairs(&migrated) {
            assert!(
                saved.contains(&pair),
                "{release}: `{}.{}` is not in the saved file as it was",
                pair.0,
                pair.1
            );
        }
    }
}

/// The fixture of a release must set every setting of that release to a non-default value,
/// or it stops guarding that setting.
#[test]
fn a_release_config_sets_every_setting_of_its_release_to_a_non_default() {
    for (release, config) in released_files("config_", "toml") {
        let table: toml::Table = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        let set = pairs(&table);
        let registry = snapshots().join(format!("released/settings_{release}.jsonl"));
        assert!(
            registry.exists(),
            "no frozen registry for release {release}"
        );
        for row in rows(&registry) {
            let name = row["name"].as_str().unwrap();
            let (section, key) = name.rsplit_once('.').unwrap_or(("", name));
            let value = set
                .iter()
                .find(|(s, k, _)| s == section && k == key)
                .map(|(_, _, value)| json_of(value));
            if name == "audio.volumes" {
                assert_eq!(value, None, "{release}: not kept in config.toml");
            } else if row["type"] == "table" {
                assert!(value.is_some(), "{release}: `{name}` is not set");
            } else {
                let value = value.unwrap_or_else(|| panic!("{release}: `{name}` is not set"));
                assert_ne!(value, row["default"], "{release}: `{name}` is its default");
            }
        }
    }
}
