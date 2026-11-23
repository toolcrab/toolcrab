use super::agents_page::*;
use super::app_pages::{
    delay_label, hover_modifier_label, theme_from_value, theme_label, theme_value,
};
use super::*;
use gpui::{Axis, Styled, px};
use serde_json::json;
use toolcrab_clipboard::service::PasswordMode;
use toolcrab_clipboard::ui::secret_logic::password_mode_choices;
use toolcrab_core::ThemeMode;
use toolcrab_core::setting::{self, Place};
use toolcrab_platform::Capabilities;
use toolcrab_platform::os_words::MACOS;
use toolcrab_ui::capture::CaptureMode;
use toolcrab_ui::settings_page::{FIELD_MAX_W, STACKED_MAX_W, capped, setting_label};

#[test]
fn every_page_id_is_distinct_and_a_feature_page_uses_the_feature_id() {
    let ids: std::collections::BTreeSet<&str> =
        SettingsPage::all().iter().map(|page| page.id()).collect();
    assert_eq!(ids.len(), SettingsPage::all().len());
    for page in SettingsPage::all() {
        if let Some(feature_page) = page_for_feature(page.id()) {
            assert_eq!(feature_page, page, "{}", page.id());
        }
    }
    assert_eq!(page_for_feature(SettingsPage::GENERAL.id()), None);
    assert_eq!(page_for_feature(SettingsPage::MODULES.id()), None);
    assert_eq!(page_for_feature(SettingsPage::AGENTS.id()), None);
}

#[test]
fn every_theme_mode_round_trips_through_its_dropdown_value() {
    for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
        assert_eq!(theme_from_value(&theme_value(mode)), mode, "{mode:?}");
    }
}

#[test]
fn dropdown_values_are_distinct_and_match_the_config_words() {
    let values: Vec<_> = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
        .map(theme_value)
        .into_iter()
        .collect();
    assert_eq!(values, ["system", "light", "dark"]);
}

#[test]
fn delay_labels_read_in_seconds() {
    assert_eq!(delay_label(300), "0.3 s");
    assert_eq!(delay_label(600), "0.6 s");
    assert_eq!(delay_label(1000), "1 s");
    assert_eq!(delay_label(2000), "2 s");
    assert_eq!(delay_label(250), "0.25 s");
    assert_eq!(delay_label(500), "0.5 s");
    assert_eq!(delay_label(800), "0.8 s");
    assert_eq!(delay_label(1200), "1.2 s");
    assert_eq!(delay_label(100), "0.1 s");
    assert_eq!(delay_label(3000), "3 s");
}

#[test]
fn every_hover_key_reads_as_the_island_names_it() {
    for (word, label) in toolcrab_island::HOVER_MODIFIER_CHOICES {
        assert_eq!(hover_modifier_label(word), label, "{word}");
    }
    for unknown in ["", "hyper", "Option"] {
        assert_eq!(hover_modifier_label(unknown), "None", "{unknown:?}");
    }
}

#[test]
fn every_theme_mode_has_its_english_label() {
    let labels = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark].map(theme_label);
    assert_eq!(labels, ["System", "Light", "Dark"]);
}

#[test]
fn an_agent_switch_reads_its_registry_label_description_and_restart() {
    for spec in agent_switches() {
        let name = spec.name();
        assert_eq!(setting_label(&name), spec.label, "{name}");
        let want = match spec.restart {
            Some(when) => format!("{} Takes effect {when}.", spec.description),
            None => spec.description.to_string(),
        };
        assert_eq!(switch_description(&spec), want, "{name}");
    }
    let restarts = agent_switches()
        .iter()
        .filter(|spec| spec.restart.is_some())
        .count();
    assert_eq!(restarts, 1, "both forms are covered");
}

#[test]
fn every_setting_in_the_window_has_its_label_and_every_spec_text_reads_like_the_registry() {
    let registry = crate::settings_commands::tests::registry();
    let english = |name: &str, what: &str| {
        let key = format!("settings.specs.{name}.{what}");
        // The registry speaks of macOS; other systems read their own words.
        let text = toolcrab_ui::i18n::text_for("en", &MACOS, &key, &[]);
        (text != key).then_some(text)
    };
    for spec in &registry {
        let shown = matches!(spec.place, Place::Settings { .. }) && spec.section != "features";
        let name = spec.name();
        match english(&name, "label") {
            Some(label) => assert_eq!(label, spec.label, "{name}"),
            None => assert!(!shown, "{name} is shown but has no label key"),
        }
        if let Some(description) = english(&name, "description") {
            assert_eq!(description, spec.description, "{name}");
        }
        if let Some(restart) = english(&name, "restart") {
            let when = spec
                .restart
                .unwrap_or_else(|| panic!("{name} applies at once"));
            assert_eq!(restart, format!("Takes effect {when}."), "{name}");
        }
    }
    let names: std::collections::BTreeSet<String> =
        registry.iter().map(SettingSpec::name).collect();
    for key in toolcrab_ui::i18n::messages("en").keys() {
        let Some(rest) = toolcrab_ui::i18n::without_os_part(key).strip_prefix("settings.specs.")
        else {
            continue;
        };
        let (name, what) = rest.rsplit_once('.').unwrap();
        assert!(names.contains(name), "{key}: no such setting");
        assert!(["label", "description", "restart"].contains(&what), "{key}");
    }
}

#[test]
fn every_feature_has_its_texts() {
    for feature in crate::all_features().features {
        let english = |what: &str| {
            let key = format!("features.{}.{what}", feature.id());
            toolcrab_ui::i18n::text_for("en", &MACOS, &key, &[])
        };
        assert_eq!(english("name"), feature.name(), "{}", feature.id());
        assert_eq!(
            english("description"),
            feature.description(),
            "{}",
            feature.id()
        );
    }
}

#[test]
fn every_page_has_its_own_sidebar_position_in_order() {
    let all = pages(&crate::features::uis());
    let positions = SettingsPage::all()
        .into_iter()
        .map(|page| page.index(&all))
        .collect::<Vec<_>>();
    assert_eq!(positions, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    assert_eq!(SettingsPage::GENERAL.index(&all), 0, "the first page");
    assert_eq!(SettingsPage::MODULES.index(&all), 1);
    assert_eq!(
        SettingsPage::AGENTS.index(&all),
        2,
        "with the app-wide pages"
    );
    assert_eq!(SettingsPage("processes").index(&all), 9);
    assert_eq!(SettingsPage("homebrew").index(&all), 10, "the last page");
    let none = listed(
        &crate::features::uis(),
        &Config::default(),
        &Capabilities::NONE,
    );
    assert_eq!(
        SettingsPage("audio").index(&none),
        0,
        "a page not listed opens the first"
    );
    let timer = none.iter().position(|page| page.id == "timer");
    assert_eq!(SettingsPage("timer").index(&none), timer.unwrap());
    assert_eq!(
        SettingsPage("homebrew").index(&none),
        0,
        "no Homebrew page where Homebrew cannot exist"
    );
}

/// The settings the golden file describes: the defaults and every conditional row flipped.
fn variants() -> [Config; 2] {
    let island = toolcrab_island::IslandSettings::default();
    let mut flipped = Config::default();
    flipped.set_key("clipboard", "passwords", "off");
    flipped.set_key("island", "open_on_hover", !island.open_on_hover);
    flipped.set_key("island", "close_on_leave", !island.close_on_leave);
    [Config::default(), flipped]
}

/// Every session to check: all absent, all available, each capability absent alone, each one
/// available alone, and one limited.
fn sessions() -> Vec<(String, Capabilities)> {
    use toolcrab_platform::{Capability, Support};
    let mut sessions = vec![
        ("none".to_string(), Capabilities::NONE),
        ("all".to_string(), Capabilities::ALL),
    ];
    for capability in Capability::ALL {
        sessions.push((
            format!("all but {}", capability.name()),
            Capabilities::ALL.with(capability, Support::Absent),
        ));
        sessions.push((
            format!("only {}", capability.name()),
            Capabilities::NONE.with(capability, Support::Available),
        ));
    }
    sessions.push((
        "clipboard limited".to_string(),
        Capabilities::NONE.with(
            Capability::PasteboardWatch,
            Support::Limited("platform.limited.x"),
        ),
    ));
    sessions
}

#[test]
fn no_listed_page_or_item_needs_a_capability_the_session_lacks_and_no_listed_page_is_empty() {
    for settings in variants() {
        for (name, capabilities) in sessions() {
            for page in outline(&settings, &capabilities) {
                assert!(capabilities.offers(page.needs), "{name}: page {}", page.id);
                assert!(!page.items.is_empty(), "{name}: page {} is empty", page.id);
                for (item, needs) in &page.items {
                    assert!(
                        capabilities.offers(*needs),
                        "{name}: {} lists {item}, which needs {needs:?}",
                        page.id
                    );
                }
            }
        }
    }
}

#[test]
fn with_every_capability_the_window_lists_every_page_row_module_and_switch() {
    let uis = crate::features::uis();
    for settings in variants() {
        let all = outline(&settings, &Capabilities::ALL);
        let ids: Vec<&str> = all.iter().map(|page| page.id).collect();
        let every: Vec<&str> = SettingsPage::all().iter().map(|page| page.id()).collect();
        assert_eq!(ids, every, "every page, in order");
        for page in &all {
            let declared: Vec<String> = match pages(&uis)
                .into_iter()
                .find(|which| which.id == page.id)
                .map(|which| which.body)
            {
                Some(Body::Declared(spec)) => (spec.groups)(&settings, &Capabilities::ALL)
                    .iter()
                    .flat_map(|group| &group.rows)
                    .map(|row| row.describe().to_string())
                    .collect(),
                Some(Body::Modules) => crate::features::needs_by_feature()
                    .iter()
                    .map(|(id, _)| format!("module {id}"))
                    .collect(),
                Some(Body::Agents) => agent_switches()
                    .iter()
                    .map(|spec| format!("agent switch {}", spec.name()))
                    .collect(),
                None => unreachable!(),
            };
            let listed: Vec<String> = page.items.iter().map(|(item, _)| item.clone()).collect();
            assert_eq!(listed, declared, "page {}: nothing hidden", page.id);
        }
    }
    // The macOS window as it is today plus the boost switch (audio); a change here is a change
    // users see.
    let all = outline(&Config::default(), &Capabilities::ALL);
    let counts: Vec<(&str, usize)> = all.iter().map(|page| (page.id, page.items.len())).collect();
    assert_eq!(
        counts,
        [
            ("general", 17),
            ("modules", 10),
            ("agents", 3),
            ("clipboard", 9),
            ("audio", 6),
            ("island", 27),
            ("color", 12),
            ("monitor", 1),
            ("timer", 3),
            ("processes", 1),
            ("homebrew", 2),
        ]
    );
}

#[test]
fn a_session_without_a_capability_lists_neither_the_page_nor_the_rows_that_need_it() {
    use toolcrab_platform::{Capability, Support};
    let settings = Config::default();
    let ids = |capabilities: &Capabilities| -> Vec<&'static str> {
        outline(&settings, capabilities)
            .iter()
            .map(|page| page.id)
            .collect()
    };
    let none = outline(&settings, &Capabilities::NONE);
    assert_eq!(
        none.iter().map(|page| page.id).collect::<Vec<_>>(),
        ["general", "modules", "agents", "timer"],
        "only what works without any capability"
    );
    let modules = &none[1].items;
    assert_eq!(
        modules
            .iter()
            .map(|(item, _)| item.as_str())
            .collect::<Vec<_>>(),
        ["module timer"]
    );
    let agents = &none[2].items;
    assert_eq!(
        agents
            .iter()
            .map(|(item, _)| item.as_str())
            .collect::<Vec<_>>(),
        ["agent switch agents.privacy_write"],
        "no password or process switch without their features"
    );
    let general = &none[0].items;
    assert!(
        general.iter().all(|(_, needs)| needs.is_none()),
        "only quick items of features that need nothing: {general:?}"
    );
    let without = |capability| ids(&Capabilities::ALL.with(capability, Support::Absent));
    assert!(!without(Capability::PerAppVolume).contains(&"audio"));
    assert!(!without(Capability::OverlayWindows).contains(&"island"));
    assert!(
        without(Capability::GlobalPointer).contains(&"island"),
        "the island works on its own window's pointer"
    );
    assert!(!without(Capability::PasteboardWatch).contains(&"clipboard"));
    assert_eq!(
        without(Capability::CaptureHiding).len(),
        SettingsPage::all().len(),
        "an option's capability hides the option, not its page"
    );
    let limited = Capabilities::NONE.with(
        Capability::PerAppVolume,
        Support::Limited("platform.limited.x"),
    );
    assert!(ids(&limited).contains(&"audio"), "a limit keeps the page");
    let hotkeys = outline(
        &settings,
        &Capabilities::ALL.with(Capability::GlobalHotkeys, Support::Absent),
    );
    for page in &hotkeys {
        assert!(
            page.items
                .iter()
                .all(|(item, _)| !item.contains("\"hotkey\"")),
            "{}: a hotkey row without hotkeys",
            page.id
        );
    }
}

#[test]
fn each_feature_with_settings_reaches_its_page() {
    let pairs = [
        ("clipboard", SettingsPage("clipboard")),
        ("audio", SettingsPage("audio")),
        ("island", SettingsPage::ISLAND),
        ("color", SettingsPage("color")),
        ("monitor", SettingsPage("monitor")),
        ("timer", SettingsPage("timer")),
        ("processes", SettingsPage("processes")),
        ("homebrew", SettingsPage("homebrew")),
    ];
    for (id, page) in pairs {
        assert_eq!(page_for_feature(id), Some(page), "{id}");
    }
    let reached: Vec<SettingsPage> = pairs.iter().map(|(_, page)| *page).collect();
    let unreached: Vec<SettingsPage> = SettingsPage::all()
        .into_iter()
        .filter(|page| !reached.contains(page))
        .collect();
    assert_eq!(
        unreached,
        [
            SettingsPage::GENERAL,
            SettingsPage::MODULES,
            SettingsPage::AGENTS
        ],
        "only the app-wide pages belong to no feature"
    );
}

#[test]
fn every_tool_has_a_settings_page() {
    for id in crate::popover::section_ids() {
        assert!(page_for_feature(id).is_some(), "{id}");
    }
}

#[test]
fn features_without_settings_and_unknown_ids_have_no_page() {
    for id in [
        "awake",
        "media",
        "",
        "Clipboard",
        "general",
        "modules",
        "clipboard ",
        "Homebrew",
        "brew",
        "agents",
    ] {
        assert_eq!(page_for_feature(id), None, "{id:?}");
    }
}

const BUNDLE: &str = "/Applications/Toolcrab.app/Contents/MacOS/toolcrab";

#[test]
fn a_plain_path_stays_bare_and_anything_else_is_single_quoted() {
    assert_eq!(shell_quoted(BUNDLE), BUNDLE);
    assert_eq!(shell_quoted("toolcrab"), "toolcrab");
    assert_eq!(
        shell_quoted("/opt/tc-1.2/bin/tool_crab+x"),
        "/opt/tc-1.2/bin/tool_crab+x"
    );
    assert_eq!(
        shell_quoted("/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab"),
        "'/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab'"
    );
    assert_eq!(
        shell_quoted("/Apps/Bob's/toolcrab"),
        r"'/Apps/Bob'\''s/toolcrab'"
    );
    assert_eq!(shell_quoted("'"), r"''\'''");
    assert_eq!(shell_quoted(""), "''", "an empty word still counts");
    for special in [
        "/a\"b", "/a$HOME", "/a`id`", "/a\\b", "/a;b", "/a*b", "/a~", "/é",
    ] {
        let quoted = shell_quoted(special);
        assert!(
            quoted.starts_with('\'') && quoted.ends_with('\''),
            "{special}: {quoted}"
        );
    }
}

// Runs `/bin/sh`, a Unix shell.
#[cfg(unix)]
#[test]
fn a_quoted_path_reaches_the_program_unchanged_through_a_shell() {
    let paths = [
        BUNDLE,
        "/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab",
        "/Apps/Bob's \"tools\"/toolcrab",
        "/a $HOME `id` \\ ; * ~ ''/toolcrab",
        "",
    ];
    for path in paths {
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("printf %s {}", shell_quoted(path)))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), path, "{path:?}");
    }
}

#[test]
fn the_claude_code_command_names_the_binary_and_its_mcp_argument() {
    assert_eq!(
        claude_code_command(BUNDLE),
        "claude mcp add --scope user toolcrab -- \
         /Applications/Toolcrab.app/Contents/MacOS/toolcrab mcp"
    );
    assert_eq!(
        claude_code_command("/Volumes/My Disk/toolcrab"),
        "claude mcp add --scope user toolcrab -- '/Volumes/My Disk/toolcrab' mcp"
    );
    assert_eq!(
        claude_code_command("toolcrab"),
        "claude mcp add --scope user toolcrab -- toolcrab mcp",
        "the fallback"
    );
}

#[test]
fn the_desktop_config_is_pretty_json_that_gives_the_path_back() {
    assert_eq!(
        desktop_config(BUNDLE),
        r#"{
  "mcpServers": {
    "toolcrab": {
      "command": "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
      "args": [
        "mcp"
      ]
    }
  }
}"#
    );
    assert!(
        desktop_config(r#"/Apps/a"b\c"#).contains(r#""/Apps/a\"b\\c""#),
        "a quote and a backslash are escaped"
    );
    for path in [
        BUNDLE,
        "/Volumes/My Disk/toolcrab",
        "/Apps/Bob's \"tools\"/tool\\crab",
        "/tab\there/é/toolcrab",
        "",
    ] {
        let parsed: serde_json::Value = serde_json::from_str(&desktop_config(path)).unwrap();
        assert_eq!(
            parsed,
            json!({ "mcpServers": { "toolcrab": { "command": path, "args": ["mcp"] } } }),
            "{path:?}"
        );
    }
}

#[test]
fn the_agents_page_shows_the_three_agent_switches_agents_section_first() {
    let switches = agent_switches();
    let names: Vec<String> = switches.iter().map(SettingSpec::name).collect();
    assert_eq!(
        names,
        [
            "agents.privacy_write",
            "agents.reveal_passwords",
            "processes.agent_stop"
        ]
    );
    for spec in &switches {
        assert!(matches!(spec.kind, setting::Kind::Bool), "{}", spec.name());
        assert_eq!(
            spec.default,
            json!(false),
            "{}: off by default",
            spec.name()
        );
        assert_eq!(
            spec.place_text(),
            format!(
                "Settings → {} → {}",
                SettingsPage::AGENTS.label(),
                spec.label
            ),
            "the refusal texts name this page"
        );
    }
}

fn parsed(config: &str) -> toolcrab_core::Settings {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!("agents-page-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let dir = toolcrab_core::testing::TempDir::new(&name);
    let path = dir.join("config.toml");
    std::fs::write(&path, config).unwrap();
    toolcrab_core::Settings::load(&path).unwrap()
}

#[test]
fn an_agent_switch_shows_what_the_agent_guard_reads() {
    let switches = agent_switches();
    let on = |config: &str| -> Vec<bool> {
        let settings = parsed(config);
        switches
            .iter()
            .map(|spec| agent_switch_on(spec, &settings))
            .collect()
    };
    assert_eq!(on(""), [false, false, false], "the defaults");
    assert_eq!(on("[agents]\nprivacy_write = true\n"), [true, false, false]);
    assert_eq!(
        on("[agents]\nreveal_passwords = true\n"),
        [false, true, false]
    );
    assert_eq!(on("[processes]\nagent_stop = true\n"), [false, false, true]);
    assert_eq!(
        on("[agents]\nprivacy_write = true\nreveal_passwords = true\n\
            [processes]\nagent_stop = true\n"),
        [true, true, true]
    );
    assert_eq!(
        on("[agents]\nprivacy_write = \"yes\"\nreveal_passwords = true\n"),
        [false, false, false],
        "a broken key turns its section's switches off for the guard, so here too"
    );
    assert_eq!(on("[processes]\nagent_stop = 1\n"), [false, false, false]);
    assert_eq!(
        on("[agents]\nprivacy_write = false\n"),
        [false, false, false]
    );
}

#[test]
fn a_switch_written_like_the_page_does_is_read_back_by_the_guard() {
    for spec in agent_switches() {
        let mut settings = parsed("[processes]\nview = \"ports\"\n");
        setting::write(&mut settings, &spec, &json!(true)).unwrap();
        assert!(agent_switch_on(&spec, &settings), "{}", spec.name());
        let others_on = agent_switches()
            .iter()
            .filter(|other| other.name() != spec.name())
            .any(|other| agent_switch_on(other, &settings));
        assert!(!others_on, "{} turns on nothing else", spec.name());
        setting::write(&mut settings, &spec, &json!(false)).unwrap();
        assert!(!agent_switch_on(&spec, &settings), "{}", spec.name());
        assert_eq!(
            settings.other["processes"]["view"].as_str(),
            Some("ports"),
            "other keys stay"
        );
    }
}

#[test]
fn unknown_dropdown_value_falls_back_to_system() {
    for value in ["", "Dark", "purple", " light"] {
        assert_eq!(theme_from_value(value), ThemeMode::System, "{value:?}");
    }
}

#[test]
fn rows_stack_up_to_and_at_the_breakpoint_and_lie_flat_past_it() {
    for width in [0., 200., 479., 479.9, 480.] {
        assert_eq!(row_layout(px(width)), Axis::Vertical, "{width}");
    }
    for width in [480.1, 481., 700., 2000.] {
        assert_eq!(row_layout(px(width)), Axis::Horizontal, "{width}");
    }
}

#[test]
fn a_horizontal_row_caps_the_control_and_a_stacked_row_does_not() {
    let horizontal = capped(div(), Axis::Horizontal);
    let stacked = capped(div(), Axis::Vertical);
    let max_w = |mut element: gpui::Div| element.style().max_size.width;
    assert_eq!(max_w(horizontal), Some(FIELD_MAX_W.into()));
    assert_eq!(max_w(stacked), None);
}

#[test]
fn the_cap_fits_the_narrowest_horizontal_row() {
    // Page padding 2 × 16, title column up to 60 %, gap 12, just past the breakpoint.
    let room = (f32::from(STACKED_MAX_W) - 32.) * 0.4 - 12.;
    assert!(f32::from(FIELD_MAX_W) <= room, "{room}");
    assert!(
        room - f32::from(FIELD_MAX_W) < 1.,
        "the cap wastes room: {room}"
    );
}

/// The CLI text `settings.set` takes for `value`.
fn cli_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(cli_text).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

fn saved(settings: &toolcrab_core::Settings) -> Vec<u8> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!("window-write-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let dir = toolcrab_core::testing::TempDir::new(&name);
    let path = dir.join("config.toml");
    settings.save(&path).unwrap();
    std::fs::read(&path).unwrap()
}

type OldWrite = Box<dyn Fn(&mut toolcrab_core::Settings)>;

/// What an old setter did: `set_key(section, key, value)`. A macro, as the binary has no
/// `toml` to name `set_key`'s value type with.
macro_rules! old_key {
    ($section:expr, $key:expr, $value:expr) => {{
        let value = $value;
        Box::new(move |settings: &mut toolcrab_core::Settings| {
            settings.set_key($section, $key, value.clone())
        }) as OldWrite
    }};
}

#[test]
fn every_window_write_stores_what_its_old_setter_and_settings_set_store() {
    use toolcrab_audio::SortMode;
    use toolcrab_color::service::format::Format;
    use toolcrab_color::service::settings::HISTORY_LIMIT_CHOICES;
    use toolcrab_island::service::tuning::{
        CLOSE_DELAY_CHOICES, OPEN_DELAY_CHOICES, STRIP_THICKNESS_CHOICES,
    };
    let base = parsed(
        "[clipboard]\nhistory_size = 7\n[island]\nfuture = \"x\"\n[timer]\nsound = false\n\
         [color]\nhistory_limit = 25\n",
    );
    let quick: Vec<String> = known_words(
        "popover.quick",
        vec![
            crate::quick::items()[2].id.into(),
            crate::quick::items()[0].id.into(),
        ],
    );
    let sections = known_words("island.sections", vec!["timer".into(), "clipboard".into()]);
    let formats: Vec<String> = vec![Format::ALL[1].name().into(), Format::ALL[0].name().into()];
    let presets = toolcrab_timer::ui::contract::presets_value("5, 10,25");
    let minutes: i64 = 25;
    let cases: Vec<(&str, Value, OldWrite)> = vec![
        (
            "theme",
            json!(theme_value(ThemeMode::Dark).as_ref()),
            Box::new(|settings| settings.theme = ThemeMode::Dark),
        ),
        (
            "general.language",
            json!("en"),
            old_key!("general", "language", "en"),
        ),
        (
            "general.hide_from_capture",
            json!(CaptureMode::Never.as_config()),
            old_key!(
                "general",
                "hide_from_capture",
                CaptureMode::Never.as_config()
            ),
        ),
        (
            "popover.quick",
            json!(quick),
            old_key!("popover", "quick", quick.clone()),
        ),
        (
            "island.quick",
            json!(quick),
            old_key!("island", "quick", quick.clone()),
        ),
        (
            "clipboard.paste_on_select",
            json!(false),
            old_key!("clipboard", "paste_on_select", false),
        ),
        (
            "clipboard.passwords",
            json!(PasswordMode::Mark.as_config()),
            old_key!("clipboard", "passwords", PasswordMode::Mark.as_config()),
        ),
        (
            "clipboard.password_signal",
            json!(true),
            old_key!("clipboard", "password_signal", true),
        ),
        (
            "clipboard.privacy",
            json!(true),
            old_key!("clipboard", "privacy", true),
        ),
        (
            "audio.sort",
            json!(SortMode::Fixed.as_config()),
            old_key!("audio", "sort", SortMode::Fixed.as_config()),
        ),
        (
            "audio.order",
            json!([]),
            old_key!("audio", "order", Vec::<String>::new()),
        ),
        (
            "island.open_on_hover",
            json!(true),
            old_key!("island", "open_on_hover", true),
        ),
        (
            "island.open_delay_ms",
            json!(OPEN_DELAY_CHOICES[0]),
            old_key!("island", "open_delay_ms", OPEN_DELAY_CHOICES[0]),
        ),
        (
            "island.hover_modifier",
            json!("option"),
            old_key!("island", "hover_modifier", "option"),
        ),
        (
            "island.sections",
            json!(sections),
            old_key!("island", "sections", sections.clone()),
        ),
        (
            "island.close_on_leave",
            json!(false),
            old_key!("island", "close_on_leave", false),
        ),
        (
            "island.close_delay_ms",
            json!(CLOSE_DELAY_CHOICES[3]),
            old_key!("island", "close_delay_ms", CLOSE_DELAY_CHOICES[3]),
        ),
        (
            "island.strip_thickness",
            json!(STRIP_THICKNESS_CHOICES[3]),
            old_key!("island", "strip_thickness", STRIP_THICKNESS_CHOICES[3]),
        ),
        (
            "island.notify_copy",
            json!(false),
            old_key!("island", "notify_copy", false),
        ),
        (
            "island.notify_volume",
            json!(false),
            old_key!("island", "notify_volume", false),
        ),
        (
            "island.show_activities",
            json!(false),
            old_key!("island", "show_activities", false),
        ),
        ("timer.sound", json!(true), old_key!("timer", "sound", true)),
        (
            "timer.default_minutes",
            json!(minutes),
            old_key!(
                "timer",
                "default_minutes",
                24.6f64.round().clamp(1.0, 1440.0) as i64
            ),
        ),
        (
            "timer.presets",
            json!(presets),
            old_key!(
                "timer",
                "presets",
                toolcrab_timer::ui::contract::parse_presets("5, 10,25")
            ),
        ),
        (
            "homebrew.check_every_hours",
            json!(6u32),
            old_key!("homebrew", "check_every_hours", i64::from(6u32)),
        ),
        (
            "homebrew.attention",
            json!(false),
            old_key!("homebrew", "attention", false),
        ),
        (
            "monitor.models",
            json!(false),
            old_key!("monitor", "models", false),
        ),
        (
            "color.formats",
            json!(formats),
            old_key!("color", "formats", formats.clone()),
        ),
        (
            "color.copy_format",
            json!(Format::ALL[2].name()),
            old_key!("color", "copy_format", Format::ALL[2].name()),
        ),
        (
            "color.uppercase_hex",
            json!(true),
            old_key!("color", "uppercase_hex", true),
        ),
        (
            "color.legacy_commas",
            json!(true),
            old_key!("color", "legacy_commas", true),
        ),
        (
            "color.history_limit",
            json!(HISTORY_LIMIT_CHOICES[4]),
            old_key!("color", "history_limit", HISTORY_LIMIT_CHOICES[4]),
        ),
    ];
    let mut agent_cases: Vec<(String, Value, OldWrite)> = agent_switches()
        .into_iter()
        .map(|spec| {
            let old = spec.clone();
            let write: OldWrite =
                Box::new(move |settings| setting::write(settings, &old, &json!(true)).unwrap());
            (spec.name(), json!(true), write)
        })
        .collect();
    assert_eq!(agent_cases.len(), 3);
    let mut all: Vec<(String, Value, OldWrite)> = cases
        .into_iter()
        .map(|(name, value, old)| (name.to_string(), value, old))
        .collect();
    all.append(&mut agent_cases);
    for (name, value, old_write) in all {
        let spec = registry_spec(&name);
        let mut old = base.clone();
        old_write(&mut old);
        let mut window = base.clone();
        setting::write(&mut window, &spec, &value).unwrap_or_else(|error| panic!("{error}"));
        let cli_value = setting::parse_text(&spec, &cli_text(&value)).unwrap();
        let mut cli = base.clone();
        setting::write(&mut cli, &spec, &cli_value).unwrap();
        assert_eq!(
            window, old,
            "{name}: the window writes what its setter wrote"
        );
        assert_eq!(window, cli, "{name}: and what `settings.set` writes");
        assert_eq!(saved(&window), saved(&old), "{name}: byte for byte");
        assert_ne!(window, base, "{name}: the case changes something");
    }
}

#[test]
fn every_choice_a_window_control_offers_passes_the_registry_check() {
    use toolcrab_color::service::format::Format;
    use toolcrab_color::service::settings::HISTORY_LIMIT_CHOICES;
    use toolcrab_island::service::tuning::{
        CLOSE_DELAY_CHOICES, OPEN_DELAY_CHOICES, STRIP_THICKNESS_CHOICES,
    };
    let valid = |name: &str, value: Value| {
        let spec = registry_spec(name);
        assert_eq!(setting::validate(&spec, &value), Ok(()), "{name} = {value}");
    };
    for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
        valid("theme", json!(theme_value(mode).as_ref()));
    }
    for (word, _) in crate::language::choices() {
        valid("general.language", json!(word));
    }
    for mode in CaptureMode::ALL {
        valid("general.hide_from_capture", json!(mode.as_config()));
    }
    for (mode, _, _) in password_mode_choices() {
        valid("clipboard.passwords", json!(mode.as_config()));
    }
    for mode in [
        toolcrab_audio::SortMode::ActiveFirst,
        toolcrab_audio::SortMode::Fixed,
    ] {
        valid("audio.sort", json!(mode.as_config()));
    }
    valid("audio.order", json!([]));
    for ms in OPEN_DELAY_CHOICES {
        valid("island.open_delay_ms", json!(ms));
    }
    for ms in CLOSE_DELAY_CHOICES {
        valid("island.close_delay_ms", json!(ms));
    }
    for points in STRIP_THICKNESS_CHOICES {
        valid("island.strip_thickness", json!(points));
    }
    for (word, _) in toolcrab_island::HOVER_MODIFIER_CHOICES {
        valid("island.hover_modifier", json!(word));
    }
    for hours in toolcrab_homebrew::CHECK_CHOICES {
        valid("homebrew.check_every_hours", json!(hours));
    }
    for format in Format::ALL {
        valid("color.copy_format", json!(format.name()));
    }
    valid(
        "color.formats",
        json!(Format::ALL.map(|format| format.name())),
    );
    for limit in HISTORY_LIMIT_CHOICES {
        valid("color.history_limit", json!(limit));
    }
    let every_item: Vec<String> = crate::quick::items()
        .iter()
        .map(|item| item.id.to_string())
        .collect();
    valid(
        "popover.quick",
        json!(known_words("popover.quick", every_item.clone())),
    );
    valid(
        "island.quick",
        json!(known_words("island.quick", every_item)),
    );
    let every_section: Vec<String> = crate::popover::section_ids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    valid(
        "island.sections",
        json!(known_words("island.sections", every_section)),
    );
}

#[test]
fn the_presets_field_stores_the_presets_the_timer_uses_so_nothing_typed_is_refused() {
    let spec = registry_spec("timer.presets");
    let defaults = toolcrab_timer::TimerSettings::default().presets();
    for (typed, stored) in [
        ("5, 10, 25", vec![5, 10, 25]),
        ("5 10,15  25", vec![5, 10, 15, 25]),
        ("1, 1440", vec![1, 1440]),
        ("0, 5, 1441, -3", vec![5]),
        ("5, 5, 10", vec![5, 10]),
        ("5m, x, 7", vec![7]),
        ("1,2,3,4,5,6,7,8,9,10", vec![1, 2, 3, 4, 5, 6, 7, 8]),
        ("", defaults.clone()),
        ("0, 2000, words", defaults.clone()),
    ] {
        let value = toolcrab_timer::ui::contract::presets_value(typed);
        assert_eq!(value, stored, "{typed:?}");
        assert_eq!(setting::validate(&spec, &json!(value)), Ok(()), "{typed:?}");
    }
}

#[test]
fn a_list_keeps_only_the_words_its_setting_knows_each_once_in_order() {
    let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let (a, b) = (
        crate::popover::section_ids()[0],
        crate::popover::section_ids()[1],
    );
    assert_eq!(
        known_words("island.sections", ids(&[b, "from-a-newer-version", a, b])),
        ids(&[b, a])
    );
    assert_eq!(
        known_words("island.sections", Vec::new()),
        Vec::<String>::new()
    );
    assert_eq!(
        known_words("island.sections", ids(&["x"])),
        Vec::<String>::new()
    );
    let numbers = ids(&["anything"]);
    assert_eq!(
        known_words("timer.presets", numbers.clone()),
        numbers,
        "not a word list"
    );
}

/// The registry settings a listed row edits with `settings` and `capabilities`.
fn listed_settings(settings: &Config, capabilities: &Capabilities) -> BTreeSet<String> {
    listed(&crate::features::uis(), settings, capabilities)
        .into_iter()
        .flat_map(|page| match page.body {
            Body::Declared(spec) => spec
                .offered(settings, capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .filter_map(|row| row.setting().map(String::from))
                .collect::<Vec<_>>(),
            Body::Agents => offered_switches(capabilities)
                .iter()
                .map(SettingSpec::name)
                .collect(),
            Body::Modules => Vec::new(),
        })
        .collect()
}

use std::collections::BTreeSet;

#[test]
fn a_setting_is_offered_exactly_where_a_row_that_edits_it_is_listed() {
    let registry = crate::settings_commands::tests::registry();
    let all_rows: BTreeSet<String> = variants()
        .iter()
        .flat_map(|settings| listed_settings(settings, &Capabilities::ALL))
        .collect();
    assert!(all_rows.len() > 20, "{all_rows:?}");
    for name in &all_rows {
        assert!(registry.iter().any(|spec| &spec.name() == name), "{name}");
    }
    for (session, capabilities) in sessions() {
        let lacks = setting_lacks(&capabilities);
        for settings in variants() {
            let rows = listed_settings(&settings, &capabilities);
            for spec in &registry {
                let name = spec.name();
                match lacks(spec) {
                    Some(capability) => {
                        assert!(!capabilities.offers(Some(capability)), "{session}: {name}");
                        assert!(!rows.contains(&name), "{session}: {name} has a listed row");
                    }
                    None => {
                        let feature = if spec.section == "features" {
                            spec.key
                        } else {
                            spec.section
                        };
                        assert!(
                            capabilities.offers(crate::features::needs(feature)),
                            "{session}: {name} offered without its feature"
                        );
                    }
                }
            }
            for name in &rows {
                let spec = registry.iter().find(|spec| &spec.name() == name);
                let spec = spec.unwrap_or_else(|| panic!("row of `{name}` edits a registry key"));
                assert_eq!(lacks(spec), None, "{session}: {name} has a listed row");
            }
        }
    }
}

#[test]
fn settings_of_absent_options_are_hidden_and_the_rest_stay() {
    use toolcrab_platform::{Capability, Support};
    let registry = crate::settings_commands::tests::registry();
    let offered = |capabilities: &Capabilities| -> BTreeSet<String> {
        let lacks = setting_lacks(capabilities);
        registry
            .iter()
            .filter(|spec| lacks(spec).is_none())
            .map(SettingSpec::name)
            .collect()
    };
    assert_eq!(offered(&Capabilities::ALL).len(), registry.len());
    let without = |capability| offered(&Capabilities::ALL.with(capability, Support::Absent));
    let hidden = |capability| -> BTreeSet<String> {
        let shown = without(capability);
        registry
            .iter()
            .map(SettingSpec::name)
            .filter(|name| !shown.contains(name))
            .collect()
    };
    assert_eq!(
        hidden(Capability::SyntheticPaste),
        BTreeSet::from(["clipboard.paste_on_select".to_string()])
    );
    assert_eq!(
        hidden(Capability::CaptureHiding),
        BTreeSet::from(["general.hide_from_capture".to_string()])
    );
    let hotkeys = hidden(Capability::GlobalHotkeys);
    assert!(
        hotkeys.contains("clipboard.hotkey")
            && hotkeys.contains("island.hotkey")
            && hotkeys.contains("general.hotkey"),
        "{hotkeys:?}"
    );
    assert_eq!(
        hidden(Capability::PerAppVolume),
        [
            "audio.allow_call_apps",
            "audio.boost_above_100",
            "audio.device_controls_open",
            "audio.listen_mic",
            "audio.order",
            "audio.sort",
            "audio.volumes",
            "features.audio",
            "island.notify_volume",
        ]
        .map(String::from)
        .into(),
        "the feature's switch, its settings and the island option that is its"
    );
    assert_eq!(
        hidden(Capability::InputLevel),
        ["audio.listen_mic"].map(String::from).into(),
        "no microphone level: no listening switch"
    );
    assert_eq!(
        hidden(Capability::DelayedBoost),
        ["audio.boost_above_100"].map(String::from).into(),
        "no delayed boost: no switch for it"
    );
    assert_eq!(
        hidden(Capability::AppBoost),
        ["audio.boost_above_100"].map(String::from).into(),
        "no boost at all: no switch for it either"
    );
    let none = offered(&Capabilities::NONE);
    for kept in [
        "theme",
        "general.theme_light",
        "general.theme_dark",
        "general.language",
        "features.timer",
    ] {
        assert!(none.contains(kept), "{kept}: {none:?}");
    }
    for gone in [
        "features.clipboard",
        "clipboard.privacy",
        "general.hide_from_capture",
        "island.hotkey",
        "general.hotkey",
        "features.homebrew",
        "homebrew.attention",
    ] {
        assert!(!none.contains(gone), "{gone}");
    }
    assert_eq!(
        hidden(Capability::Homebrew),
        [
            "features.homebrew",
            "homebrew.attention",
            "homebrew.check_every_hours",
        ]
        .map(String::from)
        .into(),
        "no Homebrew: neither its switch nor its settings"
    );
    let linux_like = Capabilities::NONE
        .with(Capability::Tray, Support::Available)
        .with(Capability::Homebrew, Support::Available);
    assert_eq!(
        offered(&linux_like),
        [
            "agents.privacy_write",
            "features.homebrew",
            "features.timer",
            "general.language",
            "general.tab_order",
            "general.theme_dark",
            "general.theme_light",
            "homebrew.attention",
            "homebrew.check_every_hours",
            "popover.quick",
            "popover.section",
            "theme",
            "timer.default_minutes",
            "timer.presets",
            "timer.sound",
            "window.home_wide_widgets",
            "window.home_widgets",
        ]
        .map(String::from)
        .into(),
        "a session with only the tray (Linux today)"
    );
    let with_hotkeys = offered(&linux_like.with(Capability::GlobalHotkeys, Support::Available));
    assert_eq!(
        with_hotkeys
            .difference(&offered(&linux_like))
            .collect::<Vec<_>>(),
        ["general.hotkey"],
        "the open hotkey needs nothing more; the island's and the clipboard's need their features"
    );
}

#[test]
fn without_a_global_pointer_the_island_hides_the_hover_key_and_the_close_on_leave_switch() {
    use toolcrab_platform::{Capability, Support};
    let island_rows_with = |settings: &Config, capabilities: &Capabilities| -> Vec<String> {
        outline(settings, capabilities)
            .into_iter()
            .find(|page| page.id == "island")
            .expect("the island page")
            .items
            .into_iter()
            .map(|(item, _)| item)
            .collect()
    };
    let island_rows =
        |capabilities: &Capabilities| island_rows_with(&Config::default(), capabilities);
    let shows = |rows: &[String], setting: &str| {
        rows.iter()
            .any(|row| row.contains(&format!("\"setting\":\"{setting}\"")))
    };
    let all = island_rows(&Capabilities::ALL);
    for setting in [
        "island.close_on_leave",
        "island.close_delay_ms",
        "island.hover_modifier",
        "island.open_on_hover",
        "island.open_delay_ms",
    ] {
        assert!(shows(&all, setting), "{setting} with a global pointer");
    }
    let local = island_rows(&Capabilities::ALL.with(Capability::GlobalPointer, Support::Absent));
    assert!(!shows(&local, "island.close_on_leave"), "always on there");
    assert!(
        !shows(&local, "island.hover_modifier"),
        "keys cannot be read"
    );
    assert!(
        shows(&local, "island.close_delay_ms"),
        "the delay still applies"
    );
    assert!(shows(&local, "island.open_on_hover"));
    assert!(shows(&local, "island.open_delay_ms"));
    assert_eq!(local.len(), all.len() - 2, "nothing else goes");

    let mut off = Config::default();
    off.set_key("island", "close_on_leave", false);
    let no_pointer = Capabilities::ALL.with(Capability::GlobalPointer, Support::Absent);
    let off_local = island_rows_with(&off, &no_pointer);
    assert!(!shows(&off_local, "island.close_on_leave"));
    assert!(
        shows(&off_local, "island.close_delay_ms"),
        "switched off, yet closing on leave is forced on there"
    );
    let off_all = island_rows_with(&off, &Capabilities::ALL);
    assert!(shows(&off_all, "island.close_on_leave"));
    assert!(
        !shows(&off_all, "island.close_delay_ms"),
        "switched off where the switch counts"
    );
}

#[test]
fn the_strip_thickness_row_shows_only_where_the_closed_island_is_a_strip() {
    let rows = |strip: bool| -> Vec<String> {
        super::app_pages::island_groups(&Config::default(), &Capabilities::ALL, strip)
            .iter()
            .flat_map(|group| group.rows.iter())
            .map(|row| format!("{:?}", row.label))
            .collect()
    };
    let has = |rows: &[String]| {
        rows.iter()
            .any(|row| row.contains("island.strip_thickness"))
    };
    assert!(has(&rows(true)), "a strip over a desktop panel");
    assert!(!has(&rows(false)), "a notch or a capsule");
    assert_eq!(rows(true).len(), rows(false).len() + 1, "nothing else goes");
}

#[test]
fn a_limited_row_says_its_limit_after_its_description() {
    use toolcrab_platform::linux::source::XWAYLAND_LIMIT;
    use toolcrab_platform::{Capability, Support};
    let limit = "Only apps running through XWayland are recognised.";
    let rows = |capabilities: &Capabilities| -> Vec<String> {
        outline(&Config::default(), capabilities)
            .into_iter()
            .filter(|page| page.id == "clipboard")
            .flat_map(|page| page.items)
            .map(|(item, _)| item)
            .collect()
    };
    let xwayland = Capabilities::ALL.with(Capability::SourceApp, Support::Limited(XWAYLAND_LIMIT));
    let limited = rows(&xwayland);
    let apps: Vec<_> = limited.iter().filter(|row| row.contains(limit)).collect();
    assert_eq!(apps.len(), 1, "{limited:#?}");
    assert!(apps[0].contains("clipboard.apps"), "{}", apps[0]);
    assert!(
        apps[0].contains("Remove a row"),
        "the description stays first"
    );
    assert!(
        rows(&Capabilities::ALL)
            .iter()
            .all(|row| !row.contains(limit)),
        "no limit, no text"
    );
}

#[test]
fn the_tray_icon_row_follows_the_hotkey_only_where_the_os_has_a_page_for_it() {
    use toolcrab_platform::{Capability, Support};
    let url = Some("ms-settings:taskbar");
    let rows = |url, capabilities: &Capabilities| -> Vec<String> {
        super::app_pages::general_page(url)
            .offered(&Config::default(), capabilities)
            .iter()
            .flat_map(|group| &group.rows)
            .map(|row| match row.setting() {
                Some(setting) => setting.to_string(),
                None => row.label.text(),
            })
            .skip_while(|row| row != "general.language")
            .collect()
    };
    assert_eq!(
        rows(url, &Capabilities::ALL),
        [
            "general.language",
            "general.launch_at_login",
            "general.hotkey",
            "Tray icon"
        ],
        "last, after the hotkey"
    );
    assert_eq!(
        rows(None, &Capabilities::ALL),
        [
            "general.language",
            "general.launch_at_login",
            "general.hotkey"
        ],
        "no page for it, no row"
    );
    let no_hotkeys = Capabilities::ALL.with(Capability::GlobalHotkeys, Support::Absent);
    assert_eq!(
        rows(url, &no_hotkeys),
        ["general.language", "general.launch_at_login", "Tray icon"],
        "alone in its group without hotkeys"
    );
    let no_tray = Capabilities::ALL.with(Capability::Tray, Support::Absent);
    assert_eq!(
        rows(url, &no_tray),
        [
            "general.language",
            "general.launch_at_login",
            "general.hotkey"
        ],
        "no tray, no row"
    );
    let no_login = Capabilities::ALL.with(Capability::LaunchAtLogin, Support::Absent);
    assert_eq!(
        rows(url, &no_login),
        ["general.language", "general.hotkey", "Tray icon"],
        "no login items, no switch"
    );
    let groups =
        (super::app_pages::general_page(url).groups)(&Config::default(), &Capabilities::ALL);
    let tray = groups.last().unwrap().rows.last().unwrap();
    assert_eq!(tray.needs, Some(Capability::Tray));
    assert!(
        tray.description
            .as_ref()
            .unwrap()
            .text()
            .ends_with("turn on Toolcrab in the taskbar settings."),
        "{}",
        tray.describe()
    );
}

#[test]
fn the_theme_lists_sit_under_the_theme_row_and_open_on_default() {
    let groups =
        (super::app_pages::general_page(None).groups)(&Config::default(), &Capabilities::ALL);
    let rows: Vec<String> = groups[1]
        .rows
        .iter()
        .map(|row| match row.setting() {
            Some(setting) => setting.to_string(),
            None => row.label.text(),
        })
        .collect();
    assert_eq!(
        rows,
        [
            "theme",
            "general.theme_light",
            "general.theme_dark",
            "Themes folder",
            "general.language",
        ]
    );
    for (row, mode) in [
        (&groups[1].rows[1], gpui_component::ThemeMode::Light),
        (&groups[1].rows[2], gpui_component::ThemeMode::Dark),
    ] {
        let toolcrab_ui::settings_page::Control::Dropdown { options, .. } = &row.control else {
            panic!("{mode:?}: a dropdown");
        };
        assert_eq!(
            (options[0].0.as_ref(), options[0].1.as_ref()),
            ("", "Default"),
            "{mode:?}: the default first"
        );
        let names: Vec<_> = options[1..]
            .iter()
            .map(|(value, _)| value.clone())
            .collect();
        assert_eq!(names, crate::theme::offered(mode), "{mode:?}");
        assert!(options[1..].iter().all(|(value, label)| value == label));
    }
}
