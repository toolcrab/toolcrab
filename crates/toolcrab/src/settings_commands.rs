//! The app's settings registry (each module's declarations, collected here) and the
//! `settings.list`, `settings.get`, `settings.set` and `settings.reset` commands for the CLI
//! and agents. A change is stored like the Settings window stores it and then goes through
//! the same apply function, so it shows at once. Writes from an agent pass the guard of
//! `toolcrab_core::setting::check_write`, also for the commands that edit a protected table.

use gpui::App;
use serde_json::{Value, json};
use toolcrab_core::setting::{self, Kind, SettingSpec};
use toolcrab_core::{
    COMMANDS_COMMAND, Caller, Command, CommandError, CommandSpec, ErrorCode, FeatureInfo, Settings,
    validate_args,
};

use crate::{Features, island, settings};

pub const LIST: &str = "settings.list";
pub const GET: &str = "settings.get";
pub const SET: &str = "settings.set";
pub const RESET: &str = "settings.reset";

/// The `[features]` section: one switch per feature.
const FEATURES: &str = "features";

/// Every setting of the app, grouped by section. `has_notch` decides the island's default.
pub fn all(features: &[FeatureInfo], has_notch: bool) -> Vec<SettingSpec> {
    let mut specs = vec![crate::theme::setting()];
    for feature in features {
        let default = island::feature_enabled(&Settings::default(), feature.id, has_notch);
        let spec = SettingSpec::new(
            FEATURES,
            feature.id,
            feature.name,
            Kind::Bool,
            json!(default),
            feature.description,
        )
        .page("Modules");
        // Turning the clipboard history on or off decides whether copies are kept at all.
        specs.push(if feature.id == "clipboard" {
            spec.privacy()
        } else {
            spec
        });
    }
    specs.push(crate::capture::setting());
    specs.push(crate::tabs::setting());
    specs.push(crate::quick::setting(crate::quick::Place::Popover));
    specs.push(crate::popover::setting());
    specs.extend(toolcrab_island::settings(&crate::popover::SECTION_IDS));
    specs.push(crate::quick::setting(crate::quick::Place::Island));
    specs.extend(crate::widgets::settings(crate::widgets::Place::Island));
    specs.extend(crate::widgets::settings(crate::widgets::Place::Home));
    specs.extend(toolcrab_clipboard::settings());
    specs.extend(toolcrab_audio::settings());
    specs.extend(toolcrab_color::settings());
    specs.extend(toolcrab_monitor::settings());
    specs.extend(toolcrab_timer::settings());
    specs.extend(toolcrab_processes::settings());
    specs.extend(toolcrab_homebrew::settings());
    specs.extend(setting::agent_settings());
    specs
}

/// The settings commands, for the command list and the MCP tools.
pub fn specs() -> Vec<CommandSpec> {
    let name = json!({
        "type": "string",
        "description": "The setting as section.key, such as clipboard.privacy (theme has no section)",
    });
    let one = |command: &str, description: &str| CommandSpec {
        name: command.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": { "key": name },
            "required": ["key"],
            "x-positional": ["key"],
        }),
    };
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List the settings with their type, default, current value, \
                          description and whether agents may change them."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "section": { "type": "string", "description": "Only this section, such as clipboard" },
                },
                "x-positional": ["section"],
            }),
        },
        one(GET, "Show one setting with its value and what it may be."),
        CommandSpec {
            name: SET.into(),
            description: "Change one setting; it applies at once, like in the Settings window. \
                          Agents may not change privacy settings unless the user allows it, nor \
                          the switches about agents."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "key": name,
                    "value": {
                        "type": "string",
                        "description": "The new value: true or false, a whole number, a word, or a list as comma-separated words",
                    },
                },
                "required": ["key", "value"],
                "x-positional": ["key", "value"],
            }),
        },
        one(RESET, "Set one setting back to its default."),
    ]
}

/// Runs a command that arrived over the socket: the settings commands here, every other one
/// through the feature registry. `commands` lists both. An agent's call of a command that
/// edits a protected table (`clipboard.app_rule`) passes the guard first.
pub fn dispatch(command: Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    if command.name == COMMANDS_COMMAND {
        let mut list = cx.global_mut::<Features>().0.dispatch(command)?;
        if let Value::Array(items) = &mut list {
            items.extend(specs().iter().map(|spec| json!(spec)));
        }
        return Ok(list);
    }
    if command.name.starts_with("settings.") {
        return run(command, caller, cx);
    }
    if caller == Caller::Mcp {
        let privacy_write = setting::privacy_write(settings::get(cx));
        check_table_command(&all_now(cx), &command.name, caller, privacy_write).map_err(failed)?;
    }
    cx.global_mut::<Features>().0.dispatch(command)
}

/// The guard for a command that edits a table setting (`clipboard.app_rule` edits
/// `[clipboard.apps]`): the table's class decides, as for `settings.set`.
fn check_table_command(
    specs: &[SettingSpec],
    command: &str,
    caller: Caller,
    privacy_write: bool,
) -> Result<(), String> {
    let table = specs
        .iter()
        .find(|spec| matches!(spec.kind, Kind::Table { command: edits } if edits == command));
    match table {
        Some(spec) => setting::check_write(spec, caller, privacy_write),
        None => Ok(()),
    }
}

/// Every setting with the defaults of this Mac.
fn all_now(cx: &App) -> Vec<SettingSpec> {
    all(&cx.global::<Features>().0.features(), island::has_notch())
}

fn invalid(message: String) -> CommandError {
    CommandError::new(ErrorCode::InvalidArgs, message)
}

fn failed(message: String) -> CommandError {
    CommandError::new(ErrorCode::Failed, message)
}

fn run(command: Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    let Some(spec) = specs().into_iter().find(|spec| spec.name == command.name) else {
        return Err(CommandError::new(
            ErrorCode::UnknownCommand,
            format!("unknown command `{}`", command.name),
        ));
    };
    validate_args(&spec, &command.args).map_err(invalid)?;
    let specs = all_now(cx);
    let text = |key: &str| command.args[key].as_str().unwrap_or_default().to_string();
    if command.name == LIST {
        return list(&specs, command.args["section"].as_str(), settings::get(cx)).map_err(invalid);
    }
    let found = setting::find(&specs, &text("key")).map_err(invalid)?;
    match command.name.as_str() {
        GET => Ok(setting::describe(found, settings::get(cx))),
        SET => {
            let value = setting::parse_text(found, &text("value")).map_err(invalid)?;
            change(found, value, caller, cx)
        }
        _ => change(found, found.default.clone(), caller, cx),
    }
}

/// `settings.list`: every setting, or those of `section`.
fn list(
    specs: &[SettingSpec],
    section: Option<&str>,
    settings: &Settings,
) -> Result<Value, String> {
    if let Some(section) = section
        && !specs.iter().any(|spec| spec.section == section)
    {
        let known: Vec<&str> = setting::sections(specs)
            .into_iter()
            .filter(|section| !section.is_empty())
            .collect();
        return Err(format!(
            "unknown section `{section}`; sections: {}",
            known.join(", ")
        ));
    }
    Ok(specs
        .iter()
        .filter(|spec| section.is_none_or(|section| spec.section == section))
        .map(|spec| setting::describe(spec, settings))
        .collect())
}

/// Checks, guards, stores and applies one value, then redraws every window.
fn change(
    spec: &SettingSpec,
    value: Value,
    caller: Caller,
    cx: &mut App,
) -> Result<Value, CommandError> {
    setting::validate(spec, &value).map_err(invalid)?;
    let privacy_write = setting::privacy_write(settings::get(cx));
    setting::check_write(spec, caller, privacy_write).map_err(failed)?;
    let previous = setting::read(settings::get(cx), spec);
    if spec.section == FEATURES {
        let on = value.as_bool().unwrap_or(true);
        crate::set_feature_enabled(spec.key, on, cx).map_err(|detail| {
            failed(format!(
                "`{}` did not start and stays off: {detail}",
                spec.name()
            ))
        })?;
    } else {
        let apply = live(spec.section, spec.key).ok_or_else(|| {
            failed(format!(
                "`{}` cannot be applied by a command yet",
                spec.name()
            ))
        })?;
        let mut stored = Ok(());
        settings::update(cx, |settings| {
            stored = setting::write(settings, spec, &value)
        });
        stored.map_err(failed)?;
        apply(cx);
    }
    cx.refresh_windows();
    let note = match spec.restart {
        Some(when) => format!("Saved; takes effect {when}."),
        None => "Saved and applied.".to_string(),
    };
    Ok(json!({
        "name": spec.name(),
        "value": setting::read(settings::get(cx), spec),
        "previous": previous,
        "note": note,
    }))
}

/// What applies a stored change of `[section] key` live: the function the Settings window
/// calls after it stores the same key. `None`: no apply function is known (a new setting
/// without one; a test keeps this from happening). `[features]` goes through
/// `set_feature_enabled` instead.
fn live(section: &str, key: &str) -> Option<fn(&mut App)> {
    let nothing: fn(&mut App) = |_| {};
    Some(match (section, key) {
        // `settings::update` applies a new theme; every window is redrawn after a change,
        // which applies the capture mode, the tab order and the attention switch.
        ("", "theme")
        | ("general", "hide_from_capture" | "tab_order")
        | ("homebrew", "attention") => nothing,
        // Read when the popover opens, at each notice, at each request, or at a (MCP) start.
        ("popover", "quick" | "section")
        | ("island", "notify_copy" | "notify_volume" | "hotkey")
        | ("clipboard", "hotkey")
        | ("processes", "agent_stop")
        | ("agents", _) => nothing,
        ("island", "open_on_hover" | "open_delay_ms") => island::apply_open_on_hover,
        ("island", "close_on_leave" | "close_delay_ms") => island::apply_close_on_leave,
        ("island", "hover_modifier") => island::apply_hover_modifier,
        ("island", "show_activities") => island::apply_show_activities,
        ("island", "sections" | "quick") => island::reload,
        ("island", "widgets" | "wide_widgets") => {
            |cx| crate::widgets::apply(crate::widgets::Place::Island, cx)
        }
        ("window", "home_widgets" | "home_wide_widgets") => {
            |cx| crate::widgets::apply(crate::widgets::Place::Home, cx)
        }
        ("clipboard", "paste_on_select") => crate::apply_paste_on_select,
        ("clipboard", "passwords" | "password_signal") => crate::apply_secret_settings,
        ("clipboard", "privacy") => crate::apply_privacy,
        ("audio", "sort") => crate::apply_sort_mode,
        ("audio", "order") => crate::apply_mixer_order,
        // These modules apply their whole section from the settings.
        ("timer", _) => crate::timer::apply,
        ("color", _) => crate::color::apply,
        ("monitor", _) => crate::monitor::apply,
        ("processes", "view" | "sort") => crate::processes::apply,
        ("homebrew", "check_every_hours") => crate::homebrew::apply,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use toolcrab_core::setting::{Place, Protection};
    use toolcrab_core::testing::field_names;

    fn feature_infos() -> Vec<FeatureInfo> {
        crate::all_features()
            .features
            .iter()
            .map(|feature| FeatureInfo {
                id: feature.id(),
                name: feature.name(),
                description: feature.description(),
                running: false,
            })
            .collect()
    }

    fn registry() -> Vec<SettingSpec> {
        all(&feature_infos(), false)
    }

    fn names(specs: &[SettingSpec]) -> BTreeSet<String> {
        specs.iter().map(SettingSpec::name).collect()
    }

    fn named(name: &str) -> SettingSpec {
        setting::find(&registry(), name).unwrap().clone()
    }

    fn key_name(section: &str, key: &str) -> String {
        if section.is_empty() {
            key.to_string()
        } else {
            format!("{section}.{key}")
        }
    }

    /// Keys the code reads by hand from `Settings::other`, not through a settings struct.
    const HAND_READ: [&str; 8] = [
        "general.hide_from_capture",
        "general.tab_order",
        "popover.quick",
        "island.quick",
        "island.widgets",
        "island.wide_widgets",
        "window.home_widgets",
        "window.home_wide_widgets",
    ];

    /// Read only as a fallback for an earlier dev build; never offered or written.
    const LEGACY: [&str; 2] = [
        "clipboard.detect_passwords",
        "clipboard.password_auto_delete",
    ];

    /// In the registry so `settings.list` shows them, but not kept in config.toml.
    const NOT_IN_CONFIG: [&str; 1] = ["audio.volumes"];

    /// Settings without a control in the Settings window (changed where they are used, or
    /// only in config.toml). The `[agents]` switches get theirs in a later step.
    const NO_SETTINGS_CONTROL: [&str; 12] = [
        "general.tab_order",
        "popover.section",
        "island.widgets",
        "island.wide_widgets",
        "window.home_widgets",
        "window.home_wide_widgets",
        "monitor.cards",
        "monitor.wide",
        "processes.view",
        "processes.sort",
        "agents.privacy_write",
        "agents.reveal_passwords",
    ];

    /// Every key a settings struct of a section reads.
    fn struct_keys() -> BTreeSet<String> {
        let sections: [(&str, &[&str]); 10] = [
            (
                "clipboard",
                field_names::<toolcrab_clipboard::ClipboardSettings>(),
            ),
            ("audio", field_names::<toolcrab_audio::AudioSettings>()),
            ("island", field_names::<toolcrab_island::IslandSettings>()),
            ("timer", field_names::<toolcrab_timer::TimerSettings>()),
            ("color", field_names::<toolcrab_color::ColorSettings>()),
            (
                "monitor",
                field_names::<toolcrab_monitor::MonitorSettings>(),
            ),
            (
                "processes",
                field_names::<toolcrab_processes::ProcessesSettings>(),
            ),
            (
                "homebrew",
                field_names::<toolcrab_homebrew::HomebrewSettings>(),
            ),
            ("popover", field_names::<crate::popover::PopoverSettings>()),
            (setting::AGENTS, field_names::<setting::AgentsSettings>()),
        ];
        sections
            .iter()
            .flat_map(|(section, keys)| keys.iter().map(move |key| key_name(section, key)))
            .collect()
    }

    #[test]
    fn the_hand_read_list_matches_the_constants_the_code_uses() {
        use crate::quick::Place as Strip;
        use crate::widgets::Place as Panel;
        let mut used = vec![
            key_name(crate::capture::SECTION, crate::capture::KEY),
            key_name(crate::tabs::SECTION, crate::tabs::KEY),
        ];
        for place in [Strip::Popover, Strip::Island] {
            used.push(key_name(place.section(), crate::quick::KEY));
        }
        for place in [Panel::Island, Panel::Home] {
            used.push(key_name(place.section(), place.list_key()));
            used.push(key_name(place.section(), place.wide_key()));
        }
        assert_eq!(used, HAND_READ);
    }

    #[test]
    fn every_key_the_code_reads_is_in_the_registry_and_every_entry_is_read() {
        let mut read: BTreeSet<String> = struct_keys();
        read.extend(HAND_READ.map(String::from));
        read.insert("theme".into());
        for feature in feature_infos() {
            read.insert(key_name(FEATURES, feature.id));
        }
        for legacy in LEGACY {
            assert!(
                read.remove(legacy),
                "{legacy} is no longer read; drop it from LEGACY"
            );
        }
        let mut declared = names(&registry());
        for name in NOT_IN_CONFIG {
            assert!(declared.remove(name), "{name}");
        }
        let missing: Vec<_> = read.difference(&declared).collect();
        let unread: Vec<_> = declared.difference(&read).collect();
        assert!(
            missing.is_empty(),
            "read but not in the registry: {missing:?}"
        );
        assert!(
            unread.is_empty(),
            "in the registry but read nowhere: {unread:?}"
        );
    }

    #[test]
    fn no_setting_is_declared_twice() {
        let specs = registry();
        assert_eq!(names(&specs).len(), specs.len());
    }

    #[test]
    fn every_default_is_valid_for_its_own_type() {
        for spec in registry() {
            if matches!(spec.kind, Kind::Table { .. }) {
                assert!(
                    setting::validate(&spec, &spec.default).is_err(),
                    "{}",
                    spec.name()
                );
                continue;
            }
            assert_eq!(
                setting::validate(&spec, &spec.default),
                Ok(()),
                "{}",
                spec.name()
            );
        }
    }

    /// The settings after writing every registry default of `section`.
    fn registry_defaults(section: &str) -> Settings {
        let mut settings = Settings::default();
        for spec in registry().iter().filter(|spec| spec.section == section) {
            if !matches!(spec.kind, Kind::Table { .. }) {
                setting::write(&mut settings, spec, &spec.default).unwrap();
            }
        }
        settings
    }

    fn read_section<T: serde::de::DeserializeOwned + Default>(section: &str) -> T {
        registry_defaults(section).section::<T>(section).unwrap()
    }

    #[test]
    fn the_registry_defaults_read_like_the_struct_defaults() {
        use toolcrab_monitor::service::layout::{card_order, wide_cards};
        use toolcrab_processes::service::list::Sort;
        use toolcrab_processes::ui::logic::View;

        assert_eq!(
            read_section::<toolcrab_timer::TimerSettings>("timer"),
            Default::default()
        );
        assert_eq!(
            read_section::<toolcrab_homebrew::HomebrewSettings>("homebrew"),
            Default::default()
        );
        assert_eq!(
            read_section::<setting::AgentsSettings>(setting::AGENTS),
            Default::default()
        );

        let clipboard = read_section::<toolcrab_clipboard::ClipboardSettings>("clipboard");
        let default = toolcrab_clipboard::ClipboardSettings::default();
        assert_eq!(
            toolcrab_clipboard::ClipboardSettings {
                passwords: None,
                ..clipboard.clone()
            },
            default
        );
        assert_eq!(clipboard.secret_settings(), default.secret_settings());

        let audio = read_section::<toolcrab_audio::AudioSettings>("audio");
        let default = toolcrab_audio::AudioSettings::default();
        assert_eq!(
            (audio.sort_mode(), &audio.order),
            (default.sort_mode(), &default.order)
        );

        let island = read_section::<toolcrab_island::IslandSettings>("island");
        let default = toolcrab_island::IslandSettings::default();
        assert_eq!(
            toolcrab_island::IslandSettings {
                sections: None,
                ..island.clone()
            },
            default
        );
        let sections = |settings: &toolcrab_island::IslandSettings| {
            toolcrab_island::shown_sections(
                settings.sections.as_deref(),
                &crate::popover::SECTION_IDS,
            )
        };
        assert_eq!(sections(&island), sections(&default));

        let color = read_section::<toolcrab_color::ColorSettings>("color");
        let default = toolcrab_color::ColorSettings::default();
        assert_eq!(
            toolcrab_color::ColorSettings {
                formats: None,
                ..color.clone()
            },
            default
        );
        assert_eq!(color.formats(), default.formats());

        let monitor = read_section::<toolcrab_monitor::MonitorSettings>("monitor");
        let default = toolcrab_monitor::MonitorSettings::default();
        assert_eq!(monitor.models, default.models);
        assert_eq!(
            card_order(monitor.cards.as_deref()),
            card_order(default.cards.as_deref())
        );
        assert_eq!(
            wide_cards(monitor.wide.as_deref()),
            wide_cards(default.wide.as_deref())
        );

        let processes = read_section::<toolcrab_processes::ProcessesSettings>("processes");
        let default = toolcrab_processes::ProcessesSettings::default();
        assert_eq!(processes.agent_stop, default.agent_stop);
        assert_eq!(
            View::parse(processes.view.as_deref()),
            View::parse(default.view.as_deref())
        );
        let sort = |text: Option<&str>| text.and_then(Sort::parse).unwrap_or_default();
        assert_eq!(
            sort(processes.sort.as_deref()),
            sort(default.sort.as_deref())
        );
    }

    #[test]
    fn the_defaults_of_hand_read_and_app_keys_match_their_readers() {
        let list =
            |name: &str| -> Vec<String> { serde_json::from_value(named(name).default).unwrap() };
        assert_eq!(list("popover.quick"), crate::quick::DEFAULT);
        assert_eq!(list("island.quick"), crate::quick::DEFAULT);
        let tabs = list("general.tab_order");
        assert_eq!(
            toolcrab_core::choice::ordered(Some(&tabs), &crate::popover::SECTION_IDS),
            toolcrab_core::choice::ordered(None, &crate::popover::SECTION_IDS)
        );
        for (place, key) in [
            (crate::widgets::Place::Island, "island"),
            (crate::widgets::Place::Home, "window"),
        ] {
            let widgets = list(&key_name(key, place.list_key()));
            assert_eq!(place.list(Some(&widgets)), place.list(None), "{key}");
            assert!(list(&key_name(key, place.wide_key())).is_empty(), "{key}");
        }
        let capture = registry_defaults("general");
        assert_eq!(
            crate::capture::mode_of(&capture),
            crate::capture::CaptureMode::default()
        );
        assert_eq!(
            registry_defaults("").theme,
            toolcrab_core::ThemeMode::default()
        );
        assert_eq!(
            named("popover.section").default,
            crate::popover::SECTION_IDS[0],
            "absent, the popover opens on the first tab of the default order"
        );
        for feature in feature_infos() {
            let spec = named(&key_name(FEATURES, feature.id));
            let without_notch = island::feature_enabled(&Settings::default(), feature.id, false);
            assert_eq!(spec.default, without_notch, "{}", feature.id);
        }
        let with_notch = all(&feature_infos(), true);
        assert_eq!(
            setting::find(&with_notch, "features.island")
                .unwrap()
                .default,
            true
        );
    }

    #[test]
    fn every_enum_word_round_trips_with_the_module_parser() {
        use toolcrab_clipboard::service::PasswordMode;
        use toolcrab_color::service::format::Format;
        use toolcrab_processes::service::list::Sort;
        use toolcrab_processes::ui::logic::View;
        for spec in registry() {
            let Kind::Enum(words) = &spec.kind else {
                continue;
            };
            let name = spec.name();
            for word in words {
                let back: Option<String> = match name.as_str() {
                    "theme" => {
                        let mut settings = Settings::default();
                        setting::write(&mut settings, &spec, &json!(word)).unwrap();
                        serde_json::to_value(settings.theme)
                            .ok()
                            .and_then(|value| value.as_str().map(String::from))
                    }
                    "general.hide_from_capture" => {
                        crate::capture::CaptureMode::parse(word).map(|mode| mode.as_config().into())
                    }
                    "popover.section" => crate::popover::SECTION_IDS
                        .contains(word)
                        .then(|| word.to_string()),
                    "island.hover_modifier" => {
                        let settings = toolcrab_island::IslandSettings {
                            hover_modifier: word.to_string(),
                            ..Default::default()
                        };
                        // Only "none" means no key; every other word must name one.
                        (settings.hover_modifier().is_some() != (*word == "none"))
                            .then(|| word.to_string())
                    }
                    "clipboard.passwords" => {
                        PasswordMode::parse(word).map(|mode| mode.as_config().into())
                    }
                    "audio.sort" => Some(
                        toolcrab_audio::SortMode::from_config(word)
                            .as_config()
                            .into(),
                    ),
                    "color.copy_format" => Format::from_name(word).map(|f| f.name().into()),
                    "processes.view" => Some(View::parse(Some(word)).name().into()),
                    "processes.sort" => Sort::parse(word).map(|sort| sort.name().into()),
                    other => panic!("no parser known for the enum `{other}`; add it here"),
                };
                assert_eq!(back.as_deref(), Some(*word), "{name}: {word}");
            }
        }
    }

    #[test]
    fn every_list_member_is_known_to_its_parser() {
        use toolcrab_color::service::format::Format;
        use toolcrab_monitor::service::layout::CardId;
        for spec in registry() {
            let Kind::List {
                members: Some(members),
            } = &spec.kind
            else {
                continue;
            };
            let name = spec.name();
            for member in members {
                let known = match name.as_str() {
                    "general.tab_order" | "island.sections" => {
                        crate::popover::SECTION_IDS.contains(member)
                    }
                    "popover.quick" | "island.quick" => {
                        crate::quick::ITEMS.iter().any(|(id, _)| id == member)
                    }
                    "island.widgets"
                    | "island.wide_widgets"
                    | "window.home_widgets"
                    | "window.home_wide_widgets" => crate::widgets::Widget::from_name(member)
                        .is_some_and(|widget| widget.name() == *member),
                    "monitor.cards" | "monitor.wide" => {
                        CardId::from_name(member).is_some_and(|card| card.name() == *member)
                    }
                    "color.formats" => {
                        Format::from_name(member).is_some_and(|format| format.name() == *member)
                    }
                    other => panic!("no parser known for the list `{other}`; add it here"),
                };
                assert!(known, "{name}: {member}");
            }
        }
    }

    #[test]
    fn every_setting_applies_live_or_is_a_feature_switch_or_a_table() {
        for spec in registry() {
            if spec.section == FEATURES || matches!(spec.kind, Kind::Table { .. }) {
                continue;
            }
            assert!(live(spec.section, spec.key).is_some(), "{}", spec.name());
        }
        assert!(live("island", "nope").is_none());
        assert!(live("nope", "x").is_none());
    }

    #[test]
    fn every_setting_has_a_settings_control_except_the_known_ones() {
        let without: BTreeSet<String> = registry()
            .into_iter()
            .filter(|spec| !matches!(spec.place, Place::Settings { .. }))
            .map(|spec| spec.name())
            .collect();
        assert_eq!(without, NO_SETTINGS_CONTROL.map(String::from).into());
    }

    #[test]
    fn the_protection_classes_are_as_reviewed() {
        let of = |protection: Protection| -> BTreeSet<String> {
            registry()
                .into_iter()
                .filter(|spec| spec.protection == protection)
                .map(|spec| spec.name())
                .collect()
        };
        let privacy = [
            "features.clipboard",
            "general.hide_from_capture",
            "clipboard.passwords",
            "clipboard.password_signal",
            "clipboard.privacy",
            "clipboard.apps",
        ];
        assert_eq!(of(Protection::Privacy), privacy.map(String::from).into());
        let switches = [
            "processes.agent_stop",
            "agents.privacy_write",
            "agents.reveal_passwords",
        ];
        assert_eq!(
            of(Protection::AgentSwitch),
            switches.map(String::from).into()
        );
    }

    #[test]
    fn agents_are_refused_protected_writes_and_the_cli_never_is() {
        for spec in registry() {
            let name = spec.name();
            let refused = setting::check_write(&spec, Caller::Mcp, false);
            match spec.protection {
                Protection::Open => {
                    assert_eq!(refused, Ok(()), "{name}");
                    continue;
                }
                Protection::Privacy => assert_eq!(
                    setting::check_write(&spec, Caller::Mcp, true),
                    Ok(()),
                    "{name} with the switch on"
                ),
                Protection::AgentSwitch => assert!(
                    setting::check_write(&spec, Caller::Mcp, true).is_err(),
                    "{name} with the switch on"
                ),
            }
            let message = refused.unwrap_err();
            assert!(message.contains(&format!("`{name}`")), "{message}");
            assert!(message.contains(&spec.place_text()), "{message}");
            assert!(message.contains(spec.label), "{message}");
            for privacy_write in [false, true] {
                assert_eq!(
                    setting::check_write(&spec, Caller::Cli, privacy_write),
                    Ok(()),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn a_refused_privacy_write_names_its_settings_place_and_the_switch() {
        let message =
            setting::check_write(&named("clipboard.passwords"), Caller::Mcp, false).unwrap_err();
        assert!(
            message.contains("Settings → Clipboard → When a password is copied"),
            "{message}"
        );
        assert!(
            message.contains("“Agents may change privacy settings”"),
            "{message}"
        );
        let message =
            setting::check_write(&named("processes.agent_stop"), Caller::Mcp, true).unwrap_err();
        assert!(
            message.contains("Settings → Processes → Let agents stop processes (MCP)"),
            "{message}"
        );
    }

    #[test]
    fn a_command_that_edits_a_protected_table_is_guarded_like_settings_set() {
        let specs = registry();
        let app_rule = toolcrab_clipboard::APP_RULE;
        assert!(check_table_command(&specs, app_rule, Caller::Mcp, false).is_err());
        assert_eq!(
            check_table_command(&specs, app_rule, Caller::Mcp, true),
            Ok(())
        );
        assert_eq!(
            check_table_command(&specs, app_rule, Caller::Cli, false),
            Ok(())
        );
        assert_eq!(
            check_table_command(&specs, toolcrab_audio::SET, Caller::Mcp, false),
            Ok(()),
            "saved volumes are open"
        );
        assert_eq!(
            check_table_command(&specs, toolcrab_clipboard::APPS, Caller::Mcp, false),
            Ok(()),
            "reading the rules is not a write"
        );
    }

    #[test]
    fn every_table_names_a_real_command() {
        let commands: Vec<String> = crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .map(|spec| spec.name)
            .collect();
        for spec in registry() {
            if let Kind::Table { command } = spec.kind {
                assert!(
                    commands.iter().any(|name| name == command),
                    "{}",
                    spec.name()
                );
            }
        }
    }

    /// `settings.set` then `settings.get` and `settings.reset`, the way `change` stores them
    /// (parse, validate, write, describe), through a config file in a temporary directory.
    #[test]
    fn set_get_and_reset_round_trip_one_key_of_each_type() {
        let dir = toolcrab_core::testing::TempDir::new("settings-commands-round-trip");
        let path = dir.join("config.toml");
        let cases = [
            ("theme", "dark", json!("dark")),
            ("features.timer", "off", json!(false)),
            ("clipboard.privacy", "true", json!(true)),
            ("color.history_limit", "500", json!(500)),
            ("clipboard.passwords", "mark", json!("mark")),
            ("island.hotkey", "ctrl+opt+cmd+i", json!("ctrl+opt+cmd+i")),
            ("monitor.cards", "gpu, cpu", json!(["gpu", "cpu"])),
            ("timer.presets", "3, 1440", json!([3, 1440])),
        ];
        let specs = registry();
        let mut settings = Settings::default();
        for (name, text, value) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            let parsed = setting::parse_text(spec, text).unwrap();
            assert_eq!(&parsed, value, "{name}");
            setting::write(&mut settings, spec, &parsed).unwrap();
        }
        settings.save(&path).unwrap();
        let mut loaded = Settings::load(&path).unwrap();
        for (name, _, value) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            assert_eq!(&setting::describe(spec, &loaded)["value"], value, "{name}");
        }
        for (name, _, _) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            setting::write(&mut loaded, spec, &spec.default).unwrap();
        }
        loaded.save(&path).unwrap();
        let reset = Settings::load(&path).unwrap();
        for (name, _, value) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            let shown = setting::describe(spec, &reset);
            assert_eq!(shown["value"], spec.default, "{name} reset");
            assert_ne!(
                &shown["value"], value,
                "{name}: the case must differ from the default"
            );
        }
    }

    #[test]
    fn values_are_checked_at_the_boundaries_of_the_real_settings() {
        let check = |name: &str, value: Value| setting::validate(&named(name), &value);
        for (name, min, max) in [
            ("color.history_limit", 1, 500),
            ("island.open_delay_ms", 100, 3000),
            ("island.close_delay_ms", 200, 5000),
            ("timer.default_minutes", 1, 1440),
            ("homebrew.check_every_hours", 0, 168),
        ] {
            assert!(check(name, json!(min - 1)).is_err(), "{name} min - 1");
            assert_eq!(check(name, json!(min)), Ok(()), "{name} min");
            assert_eq!(check(name, json!(max)), Ok(()), "{name} max");
            assert!(check(name, json!(max + 1)).is_err(), "{name} max + 1");
        }
        assert_eq!(
            check("clipboard.passwords", json!("never")),
            Err("`clipboard.passwords` must be one of: skip, expire, mark, off".into())
        );
        assert!(
            check("clipboard.privacy", json!("true")).is_err(),
            "wrong JSON type"
        );
        assert!(
            check("color.history_limit", json!(50.5)).is_err(),
            "wrong JSON type"
        );
        assert!(
            check("monitor.cards", json!(["cpu", "swap"])).is_err(),
            "unknown member"
        );
        assert!(
            check("monitor.cards", json!(["cpu", "cpu"])).is_err(),
            "duplicate"
        );
        assert!(
            check("island.quick", json!(["timer", "timer"])).is_err(),
            "duplicate"
        );
        assert!(
            check("timer.presets", json!([1, 2, 3, 4, 5, 6, 7, 8])).is_ok(),
            "8 presets"
        );
        assert!(
            check("timer.presets", json!([1, 2, 3, 4, 5, 6, 7, 8, 9])).is_err(),
            "9"
        );
        assert_eq!(check("clipboard.hotkey", json!("")), Ok(()), "no hotkey");
        assert!(
            check("clipboard.hotkey", json!("q")).is_err(),
            "a letter alone"
        );
        assert!(check("island.hotkey", json!("ctrl+banana")).is_err());
        assert!(
            check("clipboard.apps", json!({})).is_err(),
            "tables have their command"
        );
        let specs = registry();
        for (name, start) in [
            ("", "the setting name is empty"),
            ("clipboard.nope", "unknown setting `clipboard.nope`"),
            ("nope.privacy", "unknown section `nope`"),
            ("clipboard.", "`clipboard.` has no key after the dot"),
            ("clipboard", "`clipboard` is a section"),
        ] {
            let message = setting::find(&specs, name).unwrap_err();
            assert!(message.starts_with(start), "{name:?}: {message}");
        }
    }

    #[test]
    fn list_shows_everything_or_one_section_and_refuses_an_unknown_one() {
        let specs = registry();
        let settings = Settings::default();
        let everything = list(&specs, None, &settings).unwrap();
        assert_eq!(everything.as_array().unwrap().len(), specs.len());
        let clipboard = list(&specs, Some("clipboard"), &settings).unwrap();
        let shown: Vec<&str> = clipboard
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            shown,
            [
                "clipboard.hotkey",
                "clipboard.paste_on_select",
                "clipboard.passwords",
                "clipboard.password_signal",
                "clipboard.privacy",
                "clipboard.apps",
            ]
        );
        assert_eq!(clipboard[2]["agent_writable"], false);
        assert_eq!(clipboard[1]["agent_writable"], true);
        let top = list(&specs, Some(""), &settings).unwrap();
        assert_eq!(
            top.as_array().unwrap().len(),
            1,
            "an empty section is the top level"
        );
        assert_eq!(top[0]["name"], "theme");
        for section in ["nope", " ", "Clipboard"] {
            let error = list(&specs, Some(section), &settings).unwrap_err();
            assert!(
                error.starts_with(&format!("unknown section `{section}`")),
                "{error}"
            );
        }
    }

    #[test]
    fn the_settings_commands_take_their_arguments() {
        let specs = specs();
        let spec = |name: &str| specs.iter().find(|spec| spec.name == name).unwrap();
        assert_eq!(validate_args(spec(LIST), &json!({})), Ok(()));
        assert_eq!(
            validate_args(spec(LIST), &json!({ "section": "timer" })),
            Ok(())
        );
        assert_eq!(validate_args(spec(GET), &json!({ "key": "theme" })), Ok(()));
        assert!(validate_args(spec(GET), &json!({})).is_err());
        assert_eq!(
            validate_args(spec(SET), &json!({ "key": "theme", "value": "dark" })),
            Ok(())
        );
        assert!(validate_args(spec(SET), &json!({ "key": "theme" })).is_err());
        assert!(
            validate_args(
                spec(SET),
                &json!({ "key": "clipboard.privacy", "value": true })
            )
            .is_err(),
            "the value is text"
        );
        assert_eq!(spec(SET).positional(), ["key", "value"]);
        assert_eq!(spec(RESET).required(), ["key"]);
    }
}
