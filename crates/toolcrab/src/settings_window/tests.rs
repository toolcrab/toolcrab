use super::agent_rows::{self, *};
use super::agents_page::*;
use super::app_pages::{
    delay_label, hover_modifier_label, theme_from_value, theme_label, theme_value,
};
use super::*;
use crate::agents::config_file::{self, FileError, Unwritten};
use crate::agents::connect::{
    Error as ConnectError, OpencodeAdd, Problem, Reason, RunError, Running, Scope, Seen, Server,
    Status,
};
use crate::agents::detect::{Detection, Found, Source};
use crate::agents::{AGENTS, AgentId, Os};
use gpui::{Axis, Styled, px};
use serde_json::json;
use toolcrab_clipboard::service::PasswordMode;
use toolcrab_clipboard::ui::secret_logic::password_mode_choices;
use toolcrab_core::ThemeMode;
use toolcrab_core::fault::{Cause, Fault};
use toolcrab_core::setting::{self, AgentPermission, Place};
use toolcrab_platform::{Capabilities, Capability};
use toolcrab_ui::capture::CaptureMode;
use toolcrab_ui::settings_page::{
    Control, FIELD_MAX_W, Group, ReadBool, STACKED_MAX_W, Text, WriteBool, capped, setting_label,
};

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
    assert_eq!(delay_label(750), "0.75 s");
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
        let text = toolcrab_ui::i18n::text_for("en", &toolcrab_ui::i18n::words(), &key, &[]);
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
            toolcrab_ui::i18n::text_for("en", &toolcrab_ui::i18n::words(), &key, &[])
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
    let all = pages(&crate::features::uis(), false);
    let positions = SettingsPage::all()
        .into_iter()
        .map(|page| page.index(&all))
        .collect::<Vec<_>>();
    assert_eq!(
        positions,
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
    );
    assert_eq!(SettingsPage::GENERAL.index(&all), 0, "the first page");
    assert_eq!(SettingsPage::MODULES.index(&all), 1);
    assert_eq!(
        SettingsPage::AGENTS.index(&all),
        2,
        "with the app-wide pages"
    );
    assert_eq!(SettingsPage("dictation").index(&all), 11);
    assert_eq!(SettingsPage("read_aloud").index(&all), 12);
    assert_eq!(SettingsPage("text").index(&all), 13);
    assert_eq!(SettingsPage("processes").index(&all), 14);
    assert_eq!(SettingsPage("homebrew").index(&all), 15);
    assert_eq!(SettingsPage::ABOUT.index(&all), 16, "the last page");
    let none = listed(
        &crate::features::uis(),
        false,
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
    flipped.set_key("dictation", "copy", false);
    flipped.set_key(toolcrab_clipboard::SELECTION, "buttons", false);
    [Config::default(), flipped]
}

#[test]
fn the_button_size_row_shows_only_while_the_buttons_are_on() {
    let settings_of = |buttons: bool| {
        let mut config = Config::default();
        config.set_key(toolcrab_clipboard::SELECTION, "buttons", buttons);
        let selection = outline(&config, &Capabilities::ALL)
            .into_iter()
            .find(|page| page.id == toolcrab_clipboard::SELECTION)
            .unwrap();
        selection
            .items
            .iter()
            .filter(|(item, _)| item.contains("selection.button"))
            .map(|(item, _)| {
                serde_json::from_str::<Value>(item).unwrap()["control"]["setting"].clone()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        settings_of(true),
        [json!("selection.buttons"), json!("selection.button_size")]
    );
    assert_eq!(settings_of(false), [json!("selection.buttons")]);
}

/// The Selection page's groups with `[selection] buttons` set to `buttons`.
fn selection_groups(buttons: bool) -> Vec<Group> {
    let mut config = Config::default();
    config.set_key(toolcrab_clipboard::SELECTION, "buttons", buttons);
    (super::app_pages::selection_page(true).groups)(&config, &Capabilities::ALL)
}

/// The checkboxes of the text actions shown as buttons, Translate's then Summarize's.
fn pinned_boxes() -> Vec<(ReadBool, WriteBool)> {
    let group = selection_groups(true).pop().unwrap();
    group
        .rows
        .into_iter()
        .map(|row| match row.control {
            Control::Checkbox {
                setting: "selection.pinned",
                read,
                write,
            } => (read, write),
            _ => panic!("not a checkbox of selection.pinned"),
        })
        .collect()
}

/// Stores `value` at `[selection] pinned` once the registry takes it, as the window's store.
fn store_pinned(value: &Value, cx: &mut gpui::App) {
    let spec = registry_spec("selection.pinned");
    assert_eq!(setting::validate(&spec, value), Ok(()), "{value}");
    let word = toml::Value::try_from(value).unwrap();
    crate::settings::update(cx, |settings| {
        settings.set_key(toolcrab_clipboard::SELECTION, "pinned", word)
    });
}

#[test]
fn the_selection_page_offers_the_text_actions_shown_as_buttons_after_the_size_row_by_rank() {
    use toolcrab_text::ui_contract::{summarize, translate};
    let groups = selection_groups(true);
    let size_at = groups
        .iter()
        .position(|group| {
            group
                .rows
                .iter()
                .any(|row| row.label == Text::SettingLabel("selection.button_size"))
        })
        .unwrap();
    assert_eq!(groups.len(), size_at + 2, "right after the size row, last");
    let pinned = &groups[size_at + 1];
    assert_eq!(
        pinned.title.as_ref().map(Text::text),
        Some(t!("settings.specs.selection.pinned.label").to_string()),
        "titled with the setting's label"
    );
    let rows: Vec<(String, Option<Capability>)> = pinned
        .rows
        .iter()
        .map(|row| (row.label.text(), row.needs))
        .collect();
    let row = |key: &str| (t!(key).to_string(), Some(Capability::SelectionCopy));
    assert_eq!(
        rows,
        [row(translate::TITLE_KEY), row(summarize::TITLE_KEY)],
        "the text actions in rank order; Read aloud's is alone in its service"
    );
}

#[test]
fn the_text_actions_shown_as_buttons_are_not_offered_while_the_buttons_are_off() {
    let groups = selection_groups(false);
    assert!(
        groups
            .iter()
            .all(|group| group.title != Some(Text::SettingLabel("selection.pinned"))),
        "no group of the text actions"
    );
    assert!(
        !groups
            .iter()
            .flat_map(|group| &group.rows)
            .any(|row| matches!(
                row.control,
                Control::Checkbox {
                    setting: "selection.pinned",
                    ..
                }
            ))
    );
}

#[gpui::test]
fn with_the_empty_default_the_first_text_action_reads_as_ticked_and_the_others_not(
    cx: &mut gpui::TestAppContext,
) {
    let boxes = pinned_boxes();
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::store_for_test(cx, Config::default());
        let ticked: Vec<bool> = boxes.iter().map(|(read, _)| read(cx)).collect();
        assert_eq!(ticked, [true, false]);
    });
}

#[gpui::test]
fn ticking_and_unticking_the_text_actions_stores_the_pills_list(cx: &mut gpui::TestAppContext) {
    use toolcrab_text::ui_contract::{summarize, translate};
    let boxes = pinned_boxes();
    let (translate_box, summarize_box) = (&boxes[0], &boxes[1]);
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::settings::store_for_test(cx, Config::default());
        let value = (summarize_box.1)(true, cx);
        assert_eq!(
            value,
            json!([translate::ID, summarize::ID]),
            "from the default"
        );
        store_pinned(&value, cx);
        let value = (translate_box.1)(false, cx);
        assert_eq!(value, json!([summarize::ID]));
        store_pinned(&value, cx);
        assert!(!(translate_box.0)(cx) && (summarize_box.0)(cx));
        let value = (summarize_box.1)(false, cx);
        assert_eq!(value, json!([]), "none of the group's ids");
        store_pinned(&value, cx);
        assert!((translate_box.0)(cx), "the first reads as ticked again");
        assert!(!(summarize_box.0)(cx));
    });
}

#[gpui::test]
fn an_id_of_another_version_in_the_stored_list_does_not_make_the_store_fail(
    cx: &mut gpui::TestAppContext,
) {
    use toolcrab_text::ui_contract::{summarize, translate};
    let boxes = pinned_boxes();
    cx.update(|cx| {
        let mut config = Config::default();
        config.set_key(
            toolcrab_clipboard::SELECTION,
            "pinned",
            vec!["from_a_newer.version".to_string()],
        );
        gpui_component::init(cx);
        crate::settings::store_for_test(cx, config);
        let value = (boxes[1].1)(true, cx);
        assert_eq!(value, json!([translate::ID, summarize::ID]), "without it");
        store_pinned(&value, cx);
    });
}

#[test]
fn the_selection_page_has_one_permission_row_while_the_buttons_or_a_quick_action_read() {
    let permission_rows = |buttons: bool, action: &str| {
        let mut config = Config::default();
        config.set_key(toolcrab_clipboard::SELECTION, "buttons", buttons);
        config.set_key(toolcrab_clipboard::SELECTION, "quick_action", action);
        let groups = (super::app_pages::selection_page(true).groups)(&config, &Capabilities::ALL);
        groups
            .iter()
            .flat_map(|group| &group.rows)
            .filter(|row| row.label.text() == t!("settings.clipboard.permission"))
            .count()
    };
    assert_eq!(permission_rows(false, "nothing"), 0);
    for (buttons, action) in [
        (true, "nothing"),
        (false, "copy"),
        (true, "copy"),
        (false, "read_aloud"),
        (true, "read_aloud"),
    ] {
        assert_eq!(
            permission_rows(buttons, action),
            1,
            "buttons {buttons}, {action}"
        );
    }
}

#[test]
fn without_read_aloud_the_selection_page_neither_offers_nor_names_it() {
    let without = Capabilities::ALL.with(Capability::ModelGpu, toolcrab_platform::Support::Absent);
    for action in ["nothing", "read_aloud"] {
        let mut config = Config::default();
        config.set_key(toolcrab_clipboard::SELECTION, "quick_action", action);
        config.features.insert(toolcrab_read_aloud::ID.into(), true);
        let groups = (super::app_pages::selection_page(true).groups)(&config, &without);
        let main = &groups[0].rows[0];
        let Control::Dropdown { options, .. } = &main.control else {
            panic!("a dropdown");
        };
        let values: Vec<&str> = options.iter().map(|(value, _)| value.as_ref()).collect();
        assert_eq!(values, ["nothing", "copy"], "{action}");
        assert_eq!(
            main.description.as_ref().map(Text::text),
            Some(t!("settings.selection.quick_action_copy_description").to_string()),
            "{action}"
        );
        let fields = t!("settings.specs.selection.fields.label");
        assert!(
            groups[0].rows.iter().all(|row| row.label.text() != fields),
            "{action}: as Nothing, no gates"
        );
    }
}

#[test]
fn the_selection_page_tells_whether_read_aloud_can_run_and_keeps_the_gates() {
    let first_group = |action: &str, module_on: bool, ready: bool| {
        let mut config = Config::default();
        config.set_key(toolcrab_clipboard::SELECTION, "quick_action", action);
        config
            .features
            .insert(toolcrab_read_aloud::ID.into(), module_on);
        let groups = (super::app_pages::selection_page(ready).groups)(&config, &Capabilities::ALL);
        let rows: Vec<String> = groups[0].rows.iter().map(|row| row.label.text()).collect();
        let description = groups[0].rows[0].description.as_ref().unwrap().text();
        (description, rows)
    };
    let copy_rows = first_group("copy", true, false).1;
    assert!(copy_rows.len() > 1, "the gates");
    for (module_on, ready, key) in [
        (true, true, "settings.selection.read_aloud_description"),
        (false, true, "settings.selection.read_aloud_off"),
        (false, false, "settings.selection.read_aloud_off"),
        (true, false, "settings.selection.read_aloud_not_ready"),
    ] {
        let (description, rows) = first_group("read_aloud", module_on, ready);
        assert_eq!(description, t!(key), "module on {module_on}, ready {ready}");
        assert_eq!(rows, copy_rows, "the same gates as Copy");
    }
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
            let declared: Vec<String> = match pages(&uis, false)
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
    let all = outline(&Config::default(), &Capabilities::ALL);
    let counts: Vec<(&str, usize)> = all.iter().map(|page| (page.id, page.items.len())).collect();
    assert_eq!(
        counts,
        [
            ("general", 24),
            ("modules", 15),
            ("agents", 3),
            ("clipboard", 9),
            ("selection", 6),
            ("launcher", 4),
            ("audio", 9),
            ("island", 37),
            ("color", 12),
            ("monitor", 1),
            ("timer", 4),
            ("dictation", 26),
            ("read_aloud", 15),
            ("text", 4),
            ("processes", 1),
            ("homebrew", 2),
            ("about", 8),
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
        [
            "general",
            "modules",
            "agents",
            "timer",
            "dictation",
            "text",
            "about"
        ],
        "only what works without any capability"
    );
    let modules = &none[1].items;
    assert_eq!(
        modules
            .iter()
            .map(|(item, _)| item.as_str())
            .collect::<Vec<_>>(),
        [
            "module text",
            "module dictation",
            "module agent_hub",
            "module timer"
        ]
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
    let no_selection = without(Capability::SelectionCopy);
    assert!(!no_selection.contains(&toolcrab_clipboard::SELECTION));
    assert!(
        no_selection.contains(&"clipboard"),
        "only the Selection page goes"
    );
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
        ("launcher", SettingsPage("launcher")),
        ("audio", SettingsPage("audio")),
        ("island", SettingsPage::ISLAND),
        ("color", SettingsPage("color")),
        ("monitor", SettingsPage("monitor")),
        ("timer", SettingsPage("timer")),
        ("dictation", SettingsPage("dictation")),
        ("read_aloud", SettingsPage("read_aloud")),
        ("text", SettingsPage("text")),
        ("processes", SettingsPage("processes")),
        ("homebrew", SettingsPage("homebrew")),
        ("agent_hub", SettingsPage::AGENTS),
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
            SettingsPage(toolcrab_clipboard::SELECTION),
            SettingsPage::ABOUT
        ],
        "only the app-wide pages and Selection, whose settings come from the clipboard feature, \
         belong to no feature (the Agents tab opens Agents)"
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
fn a_powershell_word_is_single_quoted_only_when_it_needs_it() {
    let path = r"C:\Users\Bob\AppData\Roaming\npm\claude.cmd";
    assert_eq!(powershell_quoted(path), path);
    assert_eq!(powershell_quoted("--agent"), "--agent");
    assert_eq!(
        powershell_quoted(r"C:\tools\"),
        r"C:\tools\",
        "a trailing backslash"
    );
    assert_eq!(
        powershell_quoted(r"C:\Program Files\Toolcrab\toolcrab.exe"),
        r"'C:\Program Files\Toolcrab\toolcrab.exe'"
    );
    assert_eq!(powershell_quoted(r"C:\My Tools\"), r"'C:\My Tools\'");
    assert_eq!(powershell_quoted(r"C:\Bob's\x.exe"), r"'C:\Bob''s\x.exe'");
    assert_eq!(
        powershell_quoted("C:\\Bob\u{2019}s"),
        "'C:\\Bob\u{2019}\u{2019}s'"
    );
    assert_eq!(
        powershell_quoted(r"C:\a$HOME"),
        r"'C:\a$HOME'",
        "no expansion"
    );
    assert_eq!(powershell_quoted("a&b"), "'a&b'");
    assert_eq!(powershell_quoted("%APPDATA%"), "'%APPDATA%'");
    assert_eq!(
        powershell_quoted("--"),
        "'--'",
        "Windows PowerShell drops a bare --"
    );
    assert_eq!(powershell_quoted(""), "''");
}

#[test]
fn a_windows_line_is_powershell_and_calls_a_quoted_program_with_an_ampersand() {
    let line = |program: &str, args: &[&str]| {
        let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
        command_line(Os::Windows, &program.into(), &args)
    };
    assert_eq!(
        line(r"C:\tools\codex.exe", &["mcp", "remove", "toolcrab"]),
        r"C:\tools\codex.exe mcp remove toolcrab",
        "a plain line stays unchanged"
    );
    assert_eq!(
        line(
            r"C:\Users\Jo Doe\AppData\Roaming\npm\codex.cmd",
            &["mcp", "get", "toolcrab"]
        ),
        r"& 'C:\Users\Jo Doe\AppData\Roaming\npm\codex.cmd' mcp get toolcrab"
    );
    assert_eq!(
        line("codex", &["--", r"C:\Jo Doe\toolcrab.exe", "mcp"]),
        r"codex '--' 'C:\Jo Doe\toolcrab.exe' mcp",
        "a quoted argument needs no ampersand"
    );
    assert_eq!(
        line("codex", &["a$b", "x&y", "%VAR%", r"C:\it's\"]),
        r"codex 'a$b' 'x&y' '%VAR%' 'C:\it''s\'"
    );
}

fn found(id: AgentId, program: Option<&str>, config: Option<&str>) -> Detection {
    Detection {
        id,
        installed: true,
        program: program.map(|path| Found {
            path: path.into(),
            source: Source::Path,
        }),
        config: config.map(Into::into),
        chatgpt_app: false,
    }
}

/// `id` detected as installed (its program at `/bin/<program>`), with `status` read.
fn state(id: AgentId, status: Option<Result<Status, ConnectError>>) -> AgentState {
    let program = id.agent().program.map(|name| format!("/bin/{name}"));
    let adds =
        id == AgentId::OpenCode && matches!(status, Some(Ok(Status::NotConnected | Status::Stale)));
    AgentState {
        detection: Some(found(id, program.as_deref(), Some("/home/u/agent.json"))),
        status,
        add: adds.then_some(Ok(OpencodeAdd::Global)),
        scope: (id == AgentId::ClaudeCode).then_some(Scope::User),
        ..AgentState::new(id)
    }
}

fn run_error(problem: Problem) -> RunError {
    RunError {
        program: "/opt/bin/claude".into(),
        problem,
    }
}

#[test]
fn a_row_waits_for_detection_then_says_not_installed() {
    let mut agent = AgentState::new(AgentId::Codex);
    let row = agent_rows::row(&agent, Os::Mac, BUNDLE);
    assert_eq!(row.status, "Checking…");
    assert_eq!((row.button, row.note, row.preview), (None, None, None));
    assert!(agent.busy());
    agent.detection = Some(Detection {
        installed: false,
        ..found(AgentId::Codex, None, None)
    });
    let row = agent_rows::row(&agent, Os::Mac, BUNDLE);
    assert_eq!(row.status, "Not installed");
    assert_eq!((row.button, row.preview), (None, None));
    assert!(!agent.busy(), "nothing to check for a missing agent");
}

#[test]
fn each_status_gets_its_word_and_button() {
    let cases = [
        (None, "Checking…", None, None),
        (
            Some(Ok(Status::NotConnected)),
            "Not connected",
            Some((Action::Connect, true)),
            None,
        ),
        (
            Some(Ok(Status::Connected)),
            "Connected",
            Some((Action::Disconnect, true)),
            None,
        ),
        (
            Some(Ok(Status::Stale)),
            "Needs update: registered with another command",
            Some((Action::Update, true)),
            None,
        ),
        (
            Some(Ok(Status::Disabled)),
            "Turned off in Claude Code",
            Some((Action::Connect, true)),
            None,
        ),
        (
            Some(Ok(Status::Blocked("requirements (/etc/x.toml)".into()))),
            "Turned off in Claude Code",
            Some((Action::Disconnect, true)),
            Some(
                "Claude Code itself keeps Toolcrab turned off. \
                 Claude Code said: “requirements (/etc/x.toml)”",
            ),
        ),
        (
            Some(Ok(Status::Unknown(Reason::Run(run_error(
                Problem::NotUnderstood,
            ))))),
            "Unknown",
            None,
            Some("The answer of claude was not understood; it may be a newer version."),
        ),
        (
            Some(Err(ConnectError::CliUnknown)),
            "Unknown",
            None,
            Some("Connecting needs the installed app."),
        ),
    ];
    for (status, word, button, note) in cases {
        let agent = state(AgentId::ClaudeCode, status.clone());
        let row = agent_rows::row(&agent, Os::Mac, BUNDLE);
        assert_eq!(row.status, word, "{status:?}");
        assert_eq!(row.button, button, "{status:?}");
        assert_eq!(row.note.as_deref(), note, "{status:?}");
        assert_eq!(agent.busy(), status.is_none(), "{status:?}");
    }
}

#[test]
fn every_registered_entry_can_be_disconnected_from_its_row() {
    let cases = [
        (Status::NotConnected, Some(Action::Connect), false),
        (Status::Connected, Some(Action::Disconnect), false),
        (Status::Stale, Some(Action::Update), true),
        (Status::Disabled, Some(Action::Connect), true),
        (
            Status::Blocked("a rule".into()),
            Some(Action::Disconnect),
            false,
        ),
        (
            Status::Unknown(Reason::File(FileError::NoPath)),
            None,
            false,
        ),
    ];
    for (status, button, disconnect) in cases {
        assert_eq!(offered(&status), (button, disconnect), "{status:?}");
        for id in AGENTS.iter().map(|agent| agent.id) {
            let row = agent_rows::row(&state(id, Some(Ok(status.clone()))), Os::Mac, BUNDLE);
            assert_eq!(
                row.button,
                button.map(|action| (action, true)),
                "{status:?}"
            );
            assert_eq!(row.disconnect, disconnect.then_some(true), "{status:?}");
        }
    }
    for status in [None, Some(Err(ConnectError::CliUnknown))] {
        let row = agent_rows::row(&state(AgentId::Codex, status), Os::Mac, BUNDLE);
        assert_eq!((row.button, row.disconnect), (None, None));
    }
}

#[test]
fn a_row_with_two_buttons_keeps_both_disabled_while_either_runs() {
    for (status, button) in [
        (Status::Stale, Action::Update),
        (Status::Disabled, Action::Connect),
    ] {
        for (working, word) in [
            (button, "Connecting…"),
            (Action::Disconnect, "Disconnecting…"),
        ] {
            let agent = AgentState {
                working: Some(working),
                ..state(AgentId::Codex, Some(Ok(status.clone())))
            };
            let row = agent_rows::row(&agent, Os::Mac, BUNDLE);
            assert_eq!(row.status, word);
            assert_eq!(row.button, Some((button, false)), "{status:?} {working:?}");
            assert_eq!(row.disconnect, Some(false), "{status:?} {working:?}");
        }
    }
}

#[test]
fn a_running_operation_shows_it_works_and_disables_its_button() {
    for (action, word) in [
        (Action::Connect, "Connecting…"),
        (Action::Update, "Connecting…"),
        (Action::Disconnect, "Disconnecting…"),
    ] {
        let agent = AgentState {
            working: Some(action),
            ..state(AgentId::Codex, Some(Ok(Status::NotConnected)))
        };
        let row = agent_rows::row(&agent, Os::Linux, BUNDLE);
        assert_eq!(row.status, word);
        assert_eq!(row.button, Some((action, false)));
        assert!(agent.busy());
    }
}

#[test]
fn only_claude_desktop_asks_for_a_restart_while_it_runs_without_its_server() {
    let missing = Some(Seen {
        app: Running::Unknown,
        server: Server::Missing,
    });
    for id in AGENTS.iter().map(|agent| agent.id) {
        for outcome in [None, Some(Ok(Action::Connect)), Some(Ok(Action::Update))] {
            let agent = AgentState {
                outcome,
                seen: missing,
                ..state(id, Some(Ok(Status::Connected)))
            };
            let note = agent_rows::row(&agent, Os::Mac, BUNDLE).note;
            if id == AgentId::ClaudeDesktop {
                assert_eq!(note.as_deref(), Some("Restart Claude Desktop to load it."));
            } else {
                assert_eq!(note, None, "{id:?}");
            }
        }
    }
    let disconnected = AgentState {
        outcome: Some(Ok(Action::Disconnect)),
        seen: missing,
        ..state(AgentId::ClaudeDesktop, Some(Ok(Status::NotConnected)))
    };
    assert_eq!(agent_rows::row(&disconnected, Os::Mac, BUNDLE).note, None);
    let rechecking = AgentState {
        outcome: Some(Ok(Action::Connect)),
        seen: missing,
        ..state(AgentId::ClaudeDesktop, None)
    };
    assert_eq!(
        agent_rows::row(&rechecking, Os::Mac, BUNDLE).note,
        None,
        "said only once the entry reads back"
    );
}

#[test]
fn a_failed_operation_shows_its_error_and_keeps_the_button() {
    let agent = AgentState {
        outcome: Some(Err(ConnectError::Run(run_error(Problem::Failed {
            code: Some(2),
            stderr: "unknown option --scope".into(),
        })))),
        ..state(AgentId::ClaudeCode, Some(Ok(Status::NotConnected)))
    };
    let row = agent_rows::row(&agent, Os::Mac, BUNDLE);
    assert_eq!(
        row.note.as_deref(),
        Some("claude failed with exit code 2. Claude Code said: “unknown option --scope”")
    );
    assert_eq!(row.button, Some((Action::Connect, true)));
}

#[test]
fn a_disconnect_that_left_the_usage_bridge_says_so_and_why() {
    let left = AgentState {
        outcome: Some(Ok(Action::Disconnect)),
        left: Some(FileError::Changed("/home/u/.claude/settings.json".into())),
        ..state(AgentId::ClaudeCode, Some(Ok(Status::NotConnected)))
    };
    let row = agent_rows::row(&left, Os::Mac, BUNDLE);
    let note = row.note.expect("a note");
    assert!(
        note.starts_with("Disconnected, but Toolcrab could not check or remove"),
        "{note}"
    );
    assert!(note.contains("/home/u/.claude/settings.json"), "{note}");
    assert_eq!(row.button, Some((Action::Connect, true)));
    assert_eq!(
        agent_rows::row(&left.refreshed(), Os::Mac, BUNDLE).note,
        None,
        "a refresh forgets it"
    );
}

#[gpui::test]
fn the_note_about_a_left_bridge_goes_once_the_bridge_is_gone(cx: &mut gpui::TestAppContext) {
    let model = cx.update(super::agents_page::AgentsModel::shared);
    model.update(cx, |model, cx| {
        model.set_left(AgentId::ClaudeCode, FileError::NoPath);
        assert!(model.agents().iter().any(|state| state.left.is_some()));
        model.bridge_gone(cx);
        assert!(model.agents().iter().all(|state| state.left.is_none()));
    });
}

fn raw_fault(cause: Cause) -> Fault {
    Fault {
        cause,
        reason: "raw (os error 99)".into(),
    }
}

#[test]
fn a_file_failure_shows_no_raw_detail_on_a_row_and_keeps_it_in_the_terminal() {
    let path = std::path::PathBuf::from("/home/u/c.json");
    let unreadable = FileError::Unreadable {
        path: path.clone(),
        fault: raw_fault(Cause::Busy),
    };
    let unwritable = FileError::Unwritable {
        path: path.clone(),
        why: Unwritten::Failed(raw_fault(Cause::Busy)),
    };
    for (error, terminal) in [
        (
            unreadable,
            "Cannot read /home/u/c.json: raw (os error 99). Check its permissions.",
        ),
        (
            unwritable,
            "Cannot write /home/u/c.json: raw (os error 99). Check its permissions.",
        ),
        (
            FileError::Unwritable {
                path,
                why: Unwritten::ReadOnly,
            },
            "Cannot write /home/u/c.json: the file is read-only. Check its permissions.",
        ),
    ] {
        assert_eq!(file_reason(&error), terminal);
        let failed = [
            ConnectError::File(error.clone()),
            ConnectError::Removal(error.clone()),
            ConnectError::Bridge(error.clone()),
        ];
        for failed in &failed {
            let text = error_text(AgentId::ClaudeCode, failed);
            assert!(text.starts_with(terminal), "{failed:?}");
        }
        let connected = || state(AgentId::ClaudeCode, Some(Ok(Status::Connected)));
        let rows = failed
            .map(|failed| AgentState {
                outcome: Some(Err(failed)),
                ..connected()
            })
            .into_iter()
            .chain([
                AgentState {
                    left: Some(error.clone()),
                    ..connected()
                },
                state(
                    AgentId::ClaudeCode,
                    Some(Err(ConnectError::File(error.clone()))),
                ),
                state(
                    AgentId::ClaudeCode,
                    Some(Ok(Status::Unknown(Reason::File(error.clone())))),
                ),
                AgentState {
                    add: Some(Err(ConnectError::File(error.clone()))),
                    ..connected()
                },
            ]);
        for shown in rows {
            let note = agent_rows::row(&shown, Os::Mac, BUNDLE)
                .note
                .expect("a note");
            assert!(note.contains(&file_text(&error)), "{note}");
            assert!(!note.contains("raw"), "{note}");
        }
    }
}

#[test]
fn a_failed_run_shows_no_raw_detail_on_a_row_and_keeps_it_in_the_terminal() {
    let not_run = Cause::ALL.map(|cause| {
        (
            Problem::NotRun(raw_fault(cause)),
            "claude did not run: raw (os error 99).",
        )
    });
    let no_home = (
        Problem::NoHome,
        "claude did not run: the home folder is unknown.",
    );
    for (problem, terminal) in not_run.into_iter().chain([no_home]) {
        let error = ConnectError::Run(run_error(problem.clone()));
        assert_eq!(error_text(AgentId::ClaudeCode, &error), terminal);
        let connected = || state(AgentId::ClaudeCode, Some(Ok(Status::Connected)));
        for shown in [
            AgentState {
                outcome: Some(Err(error.clone())),
                ..connected()
            },
            AgentState {
                add: Some(Err(error.clone())),
                ..connected()
            },
            state(AgentId::ClaudeCode, Some(Err(error.clone()))),
            state(
                AgentId::ClaudeCode,
                Some(Ok(Status::Unknown(Reason::Run(run_error(problem.clone()))))),
            ),
        ] {
            let note = agent_rows::row(&shown, Os::Mac, BUNDLE).note;
            let text = error_note(AgentId::ClaudeCode, &error);
            assert!(!text.contains("raw"), "{note:?}");
            assert_eq!(note, Some(text));
        }
    }
    let failed = |code, stderr: &str| {
        let error = ConnectError::Run(run_error(Problem::Failed {
            code,
            stderr: stderr.into(),
        }));
        error_text(AgentId::ClaudeCode, &error)
    };
    assert_eq!(
        failed(Some(3), "bad config"),
        "claude failed with exit code 3. bad config"
    );
    assert_eq!(failed(Some(3), ""), "claude failed with exit code 3.");
    assert_eq!(
        failed(None, "Killed"),
        "claude was ended by a signal. Killed"
    );
}

#[test]
fn every_error_reads_as_a_sentence_that_names_no_file_content() {
    let path = std::path::PathBuf::from("/home/u/c.json");
    let errors = [
        (
            ConnectError::NotInstalled,
            "Claude Code's program was not found.",
        ),
        (
            ConnectError::CliUnknown,
            "Connecting needs the installed app.",
        ),
        (
            ConnectError::Blocked(crate::agents::connect::Said {
                agent: AgentId::Codex,
                words: "requirements (/etc/x.toml)".into(),
            }),
            "Codex itself keeps Toolcrab turned off. \
             Codex said: “requirements (/etc/x.toml)”",
        ),
        (
            ConnectError::Blocked(crate::agents::connect::Said {
                agent: AgentId::Codex,
                words: String::new(),
            }),
            "Codex itself keeps Toolcrab turned off.",
        ),
        (
            ConnectError::NotConfirmed {
                status: Status::Disabled,
                said: crate::agents::connect::Said {
                    agent: AgentId::OpenCode,
                    words: String::new(),
                },
            },
            "Toolcrab is registered, but OpenCode still keeps it turned off. Another config file \
             of OpenCode, such as an administrator's, may do this.",
        ),
        (
            ConnectError::NotConfirmed {
                status: Status::Stale,
                said: crate::agents::connect::Said {
                    agent: AgentId::ClaudeCode,
                    words: String::new(),
                },
            },
            "Claude Code did not confirm the connection; try again or connect by hand.",
        ),
        (
            ConnectError::NotConfirmed {
                status: Status::NotConnected,
                said: crate::agents::connect::Said {
                    agent: AgentId::Hermes,
                    words: "Failed to connect: Connection closed".into(),
                },
            },
            "Hermes Agent did not confirm the connection; try again or connect by hand. \
             Hermes Agent said: “Failed to connect: Connection closed”",
        ),
        (
            ConnectError::NotRemoved,
            "Claude Code still lists Toolcrab after the removal; try again or remove it by hand.",
        ),
        (
            ConnectError::Run(run_error(Problem::TooOld { needs: "1.0" })),
            "This claude is too old; update it to version 1.0 or newer.",
        ),
        (
            ConnectError::Run(run_error(Problem::NotRun(raw_fault(Cause::TimedOut)))),
            "claude did not answer in time. Try again.",
        ),
        (
            ConnectError::Run(run_error(Problem::NotRun(raw_fault(Cause::FileGone)))),
            "claude did not run: the program, or something it needs, was not found. Install \
             claude again, then try again.",
        ),
        (
            ConnectError::Run(run_error(Problem::NotRun(raw_fault(Cause::Busy)))),
            "claude did not run: the program is in use or being updated right now. Wait a \
             moment, then try again.",
        ),
        (
            ConnectError::Run(run_error(Problem::NotRun(raw_fault(Cause::NoPermission)))),
            "claude did not run: Toolcrab is not allowed to do this. Check the permissions, \
             then try again.",
        ),
        (
            ConnectError::Run(run_error(Problem::NotRun(raw_fault(Cause::DiskFull)))),
            "claude did not run: the disk is full. Free some space, then try again.",
        ),
        (
            ConnectError::Run(run_error(Problem::NotRun(raw_fault(Cause::Other)))),
            "claude did not run: something unexpected went wrong. Try again; the log says why.",
        ),
        (
            ConnectError::Run(run_error(Problem::NoHome)),
            "claude did not run: the home folder is unknown. Sign out of the computer and in \
             again, then try again.",
        ),
        (
            ConnectError::Run(run_error(Problem::Failed {
                code: None,
                stderr: String::new(),
            })),
            "claude was ended by a signal.",
        ),
        (
            ConnectError::File(FileError::NoPath),
            "The config file cannot be found: the home folder is unknown.",
        ),
        (
            ConnectError::File(FileError::NoFolder("/home/u/.app".into())),
            "/home/u/.app does not exist; start Claude Code once, then try again.",
        ),
        (
            ConnectError::File(FileError::Syntax {
                path: path.clone(),
                line: 3,
                column: 7,
            }),
            "/home/u/c.json has a syntax error at line 3, column 7. Fix this or connect by hand.",
        ),
        (
            ConnectError::File(FileError::NotObject {
                path: path.clone(),
                key: String::new(),
            }),
            "The top level of /home/u/c.json is not an object. Fix this or connect by hand.",
        ),
        (
            ConnectError::File(FileError::NotObject {
                path: path.clone(),
                key: "mcpServers".into(),
            }),
            "In /home/u/c.json, mcpServers is not an object. Fix this or connect by hand.",
        ),
        (
            ConnectError::File(FileError::Changed(path.clone())),
            "/home/u/c.json changed while Toolcrab was editing it; nothing was written, try again.",
        ),
        (
            ConnectError::File(FileError::Unreadable {
                path: path.clone(),
                fault: raw_fault(Cause::NoPermission),
            }),
            "Cannot read /home/u/c.json: Toolcrab is not allowed to do this. Check the \
             permissions, then try again.",
        ),
        (
            ConnectError::File(FileError::Unwritable {
                path: path.clone(),
                why: Unwritten::Failed(raw_fault(Cause::DiskFull)),
            }),
            "Cannot write /home/u/c.json: the disk is full. Free some space, then try again.",
        ),
        (
            ConnectError::File(FileError::Unwritable {
                path: path.clone(),
                why: Unwritten::ReadOnly,
            }),
            "Cannot write /home/u/c.json: the file is read-only. Allow changes to it, then try \
             again.",
        ),
    ];
    let note = |error: &ConnectError| error_note(AgentId::ClaudeCode, error);
    for (error, text) in errors {
        assert_eq!(note(&error), text, "{error:?}");
    }
    let left = note(&ConnectError::EntryLeft("/home/u/config.toml".into()));
    assert!(
        left.contains("/home/u/config.toml") && left.contains("[mcp_servers.toolcrab]"),
        "{left}"
    );
    let may = note(&ConnectError::MayBeLeft("/home/u/config.yaml".into()));
    assert!(may.contains("/home/u/config.yaml") && may.contains("If the server toolcrab"));
    for error in [
        FileError::Unreadable {
            path: path.clone(),
            fault: raw_fault(Cause::Other),
        },
        FileError::Unwritable {
            path: path.clone(),
            why: Unwritten::Failed(raw_fault(Cause::NoPermission)),
        },
        FileError::Unwritable {
            path: path.clone(),
            why: Unwritten::ReadOnly,
        },
        FileError::NotUtf8(path.clone()),
        FileError::Duplicate {
            path: path.clone(),
            key: "mcpServers.toolcrab".into(),
        },
        FileError::Unsafe(path.clone()),
    ] {
        let text = reason_text(AgentId::ClaudeCode, &Reason::File(error.clone()));
        assert!(
            text.contains("/home/u/c.json") && text.ends_with('.'),
            "{error:?}: {text}"
        );
        assert!(!text.contains("os error"), "{error:?}: {text}");
        let removal = note(&ConnectError::Removal(error.clone()));
        assert!(
            removal.ends_with("delete the server toolcrab from Claude Code's config file by hand."),
            "{error:?}: {removal}"
        );
        let bridge = note(&ConnectError::Bridge(error.clone()));
        assert!(
            bridge.ends_with(
                "delete Toolcrab's status line and hooks from Claude Code's settings.json by hand."
            ),
            "{error:?}: {bridge}"
        );
        for text in [removal, bridge] {
            assert!(text.contains("/home/u/c.json"), "{text}");
            assert!(!text.contains("connect by hand"), "{text}");
            assert!(!text.contains("os error"), "{text}");
        }
    }
    let changed = note(&ConnectError::Removal(FileError::Changed(path)));
    assert!(
        changed.ends_with("nothing was written, try again."),
        "{changed}"
    );
}

#[test]
fn the_cli_routes_show_the_command_that_connect_runs_quoted_for_the_shell() {
    let spaced = "/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab";
    let cases = [
        (
            AgentId::ClaudeCode,
            "/bin/claude mcp add --scope user toolcrab -- \
             '/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab' mcp --agent claude_code",
        ),
        (
            AgentId::Codex,
            "/bin/codex mcp add toolcrab -- \
             '/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab' mcp --agent codex",
        ),
        (
            AgentId::Hermes,
            "/bin/hermes mcp add toolcrab --command \
             '/Volumes/My Disk/Toolcrab.app/Contents/MacOS/toolcrab' --args mcp --agent hermes",
        ),
    ];
    for (id, line) in cases {
        let preview = agent_rows::row(&state(id, None), Os::Mac, spaced).preview;
        assert_eq!(
            preview,
            Some(Preview {
                text: Some(line.into()),
                place: None
            }),
            "{id:?}"
        );
    }
}

#[test]
fn claude_codes_connect_preview_lists_the_usage_bridge_it_also_installs() {
    let not_connected = state(AgentId::ClaudeCode, Some(Ok(Status::NotConnected)));
    let bridge = agent_rows::connect_bridge(&not_connected, Os::Mac, BUNDLE, true, None)
        .expect("Connect installs the bridge too");
    assert_eq!(
        bridge,
        crate::agents::status_bridge::preview(Os::Mac, BUNDLE)
    );
    for part in [
        "statusLine",
        "claude-status-line",
        "SessionStart",
        "SubagentStop",
        BUNDLE,
    ] {
        assert!(bridge.contains(part), "{part} in {bridge}");
    }
    assert_eq!(
        agent_rows::connect_bridge(&not_connected, Os::Mac, BUNDLE, false, None),
        None,
        "usage turned off: Connect adds only the MCP server"
    );
    for status in [
        None,
        Some(Ok(Status::Connected)),
        Some(Ok(Status::Stale)),
        Some(Ok(Status::Unknown(Reason::File(FileError::NoPath)))),
    ] {
        let shown = format!("{status:?}");
        assert_eq!(
            agent_rows::connect_bridge(
                &state(AgentId::ClaudeCode, status),
                Os::Mac,
                BUNDLE,
                true,
                None
            ),
            None,
            "no Connect to press: {shown}"
        );
    }
    for id in [
        AgentId::Codex,
        AgentId::ClaudeDesktop,
        AgentId::OpenCode,
        AgentId::Hermes,
    ] {
        let other = state(id, Some(Ok(Status::NotConnected)));
        assert_eq!(
            agent_rows::connect_bridge(&other, Os::Mac, BUNDLE, true, None),
            None,
            "{id:?} has no bridge"
        );
    }
}

#[test]
fn claude_codes_update_preview_lists_the_bridge_only_when_the_press_updates_it() {
    use crate::agents::status_bridge::Bridge;
    let stale = state(AgentId::ClaudeCode, Some(Ok(Status::Stale)));
    assert_eq!(
        agent_rows::connect_bridge(&stale, Os::Mac, BUNDLE, true, Some(Bridge::Stale)),
        Some(crate::agents::status_bridge::preview(Os::Mac, BUNDLE)),
        "Update also updates the stale bridge"
    );
    for bridge in [None, Some(Bridge::Off), Some(Bridge::On)] {
        assert_eq!(
            agent_rows::connect_bridge(&stale, Os::Mac, BUNDLE, true, bridge),
            None,
            "Update leaves a {bridge:?} bridge"
        );
    }
    assert_eq!(
        agent_rows::connect_bridge(&stale, Os::Mac, BUNDLE, false, Some(Bridge::Stale)),
        None,
        "usage turned off"
    );
}

#[test]
fn opencode_shows_its_command_and_the_file_it_writes() {
    for (add, option) in [(OpencodeAdd::Global, "--global "), (OpencodeAdd::Plain, "")] {
        let agent = AgentState {
            add: Some(Ok(add)),
            ..state(AgentId::OpenCode, Some(Ok(Status::NotConnected)))
        };
        let row = agent_rows::row(&agent, Os::Linux, BUNDLE);
        assert_eq!(row.button, Some((Action::Connect, true)));
        let preview = row.preview.unwrap();
        assert_eq!(
            preview.text,
            Some(format!(
                "/bin/opencode mcp add {option}toolcrab -- {BUNDLE} mcp --agent opencode"
            ))
        );
        assert_eq!(
            preview.place.as_deref(),
            Some("The command writes to /home/u/agent.json.")
        );
    }
}

#[test]
fn an_opencode_that_cannot_add_offers_no_connect_and_says_why() {
    let cases = [
        (
            Problem::TooOld { needs: "1.17.0" },
            "This opencode is too old; update it to version 1.17.0 or newer.",
        ),
        (
            Problem::NotUnderstood,
            "The answer of opencode was not understood; it may be a newer version.",
        ),
        (
            Problem::NotRun(raw_fault(Cause::TimedOut)),
            "opencode did not answer in time. Try again.",
        ),
    ];
    for (problem, note) in cases {
        for (status, word, button) in [
            (Status::NotConnected, "Not connected", None),
            (
                Status::Stale,
                "Needs update: registered with another command",
                Some((Action::Disconnect, true)),
            ),
        ] {
            let agent = AgentState {
                add: Some(Err(ConnectError::Run(RunError {
                    program: "/bin/opencode".into(),
                    problem: problem.clone(),
                }))),
                ..state(AgentId::OpenCode, Some(Ok(status)))
            };
            let row = agent_rows::row(&agent, Os::Linux, BUNDLE);
            assert_eq!(row.status, word);
            assert_eq!((row.button, row.disconnect), (button, None));
            assert_eq!(row.note.as_deref(), Some(note));
            assert_eq!(row.preview, None, "no command runs");
        }
    }
}

#[test]
fn opencode_shows_no_command_while_its_form_is_not_known() {
    for status in [None, Some(Ok(Status::Connected))] {
        let row = agent_rows::row(&state(AgentId::OpenCode, status), Os::Linux, BUNDLE);
        assert_eq!(row.preview, None);
    }
}

#[test]
fn needs_update_shows_the_removal_before_the_add() {
    let stale = |id| {
        agent_rows::row(&state(id, Some(Ok(Status::Stale))), Os::Linux, BUNDLE)
            .preview
            .unwrap()
    };
    let cases = [
        (
            AgentId::ClaudeCode,
            "/bin/claude mcp remove toolcrab --scope user",
            "/bin/claude mcp add --scope user toolcrab --",
            "claude_code",
        ),
        (
            AgentId::Codex,
            "/bin/codex mcp remove toolcrab",
            "/bin/codex mcp add toolcrab --",
            "codex",
        ),
    ];
    for (id, remove, add, label) in cases {
        assert_eq!(
            stale(id),
            Preview {
                text: Some(format!("{remove}\n{add} {BUNDLE} mcp --agent {label}")),
                place: None,
            },
            "{id:?}"
        );
    }
    let codex_off = state(AgentId::Codex, Some(Ok(Status::Disabled)));
    let row = agent_rows::row(&codex_off, Os::Linux, BUNDLE);
    assert_eq!(row.status, "Turned off in Codex");
    assert_eq!(row.button, Some((Action::Connect, true)));
    assert_eq!(row.preview, Some(stale(AgentId::Codex)));
    let hermes = stale(AgentId::Hermes);
    assert_eq!(
        hermes.text,
        Some(format!(
            "/bin/hermes mcp remove toolcrab\n\
             /bin/hermes mcp add toolcrab --command {BUNDLE} --args mcp --agent hermes"
        ))
    );
    let turned_off = state(AgentId::Hermes, Some(Ok(Status::Disabled)));
    assert_eq!(
        agent_rows::row(&turned_off, Os::Linux, BUNDLE).preview,
        Some(hermes),
        "an entry turned off in the agent is replaced too"
    );
    let opencode = stale(AgentId::OpenCode);
    assert_eq!(
        opencode.text,
        Some(format!(
            "/bin/opencode mcp add --global toolcrab -- {BUNDLE} mcp --agent opencode"
        )),
        "its removal is a file edit, not a command"
    );
    assert_eq!(
        opencode.place.as_deref(),
        Some(
            "Toolcrab first removes its old entry from /home/u/agent.json; \
             then the command writes the new one there."
        )
    );
    let desktop = stale(AgentId::ClaudeDesktop);
    let fresh = agent_rows::row(&state(AgentId::ClaudeDesktop, None), Os::Linux, BUNDLE).preview;
    assert_eq!(Some(desktop), fresh, "the entry is what will be there");
}

#[test]
fn a_turned_off_opencode_entry_shows_only_that_it_is_turned_on_in_its_file() {
    let row = agent_rows::row(
        &state(AgentId::OpenCode, Some(Ok(Status::Disabled))),
        Os::Linux,
        BUNDLE,
    );
    assert_eq!(row.status, "Turned off in OpenCode");
    assert_eq!(row.button, Some((Action::Connect, true)));
    assert_eq!(
        row.preview,
        Some(Preview {
            text: None,
            place: Some(
                "Toolcrab turns its entry in /home/u/agent.json back on; \
                 the rest of the entry stays as it is."
                    .into()
            ),
        })
    );
}

#[test]
fn a_status_that_replaces_nothing_shows_the_plain_add() {
    for id in [
        AgentId::ClaudeCode,
        AgentId::Codex,
        AgentId::Hermes,
        AgentId::ClaudeDesktop,
    ] {
        let shown = |status| agent_rows::row(&state(id, status), Os::Linux, BUNDLE).preview;
        let unchecked = shown(None);
        for status in [
            Ok(Status::NotConnected),
            Ok(Status::Connected),
            Ok(Status::Unknown(Reason::File(FileError::NoPath))),
            Err(ConnectError::CliUnknown),
        ] {
            assert_eq!(shown(Some(status.clone())), unchecked, "{id:?} {status:?}");
        }
    }
}

#[test]
fn claude_desktop_shows_only_its_entry_and_the_file_it_goes_in() {
    let preview = agent_rows::row(&state(AgentId::ClaudeDesktop, None), Os::Mac, BUNDLE)
        .preview
        .unwrap();
    assert_eq!(
        preview.text.as_deref(),
        Some(
            r#"{
  "mcpServers": {
    "toolcrab": {
      "command": "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
      "args": ["mcp", "--agent", "claude_desktop"]
    }
  }
}
"#
        )
    );
    assert_eq!(
        preview.place.as_deref(),
        Some("Toolcrab adds this entry to /home/u/agent.json.")
    );
}

#[test]
fn a_program_not_found_shows_its_name_and_windows_paths_are_quoted_for_powershell() {
    let agent = AgentState {
        detection: Some(found(AgentId::Codex, None, None)),
        ..AgentState::new(AgentId::Codex)
    };
    let cli = r"C:\Program Files\Toolcrab\toolcrab.exe";
    assert_eq!(
        agent_rows::row(&agent, Os::Windows, cli).preview,
        Some(Preview {
            text: Some(
                r"codex mcp add toolcrab '--' 'C:\Program Files\Toolcrab\toolcrab.exe' mcp --agent codex"
                    .into()
            ),
            place: None,
        })
    );
}

#[test]
fn the_desktop_entry_is_json_that_gives_the_path_back() {
    for path in [
        BUNDLE,
        "/Volumes/My Disk/toolcrab",
        "/Apps/Bob's \"tools\"/tool\\crab",
        "/tab\there/é/toolcrab",
    ] {
        let parsed: serde_json::Value =
            serde_json::from_str(&config_file::desktop_entry(path)).unwrap();
        assert_eq!(
            parsed,
            json!({ "mcpServers": { "toolcrab": {
                "command": path,
                "args": ["mcp", "--agent", "claude_desktop"]
            } } }),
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
        [false, true, false],
        "a broken switch is off for the guard and the others keep their value, so here too"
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

/// What an old setter did: `set_key(section, key, value)`.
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
    listed(&crate::features::uis(), false, settings, capabilities)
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
fn the_master_equalizer_row_is_listed_only_where_apps_can_be_equalized() {
    use toolcrab_platform::{Capability, Support};
    let rows = |support| -> BTreeSet<String> {
        let capabilities = Capabilities::ALL.with(Capability::AppEqualizer, support);
        variants()
            .iter()
            .flat_map(|settings| listed_settings(settings, &capabilities))
            .collect()
    };
    let master = "audio.master_equalizer_on".to_string();
    let available = rows(Support::Available);
    assert!(available.contains(&master), "{available:?}");
    assert_eq!(
        rows(Support::Limited("platform.limited.x")),
        available,
        "a limit keeps the row"
    );
    let absent = rows(Support::Absent);
    assert_eq!(
        available.difference(&absent).collect::<Vec<_>>(),
        [&master],
        "only this row goes"
    );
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
        BTreeSet::from([
            "clipboard.paste_on_select".to_string(),
            "dictation.auto_paste".to_string()
        ])
    );
    assert_eq!(
        hidden(Capability::CaptureHiding),
        BTreeSet::from(["general.hide_from_capture".to_string()])
    );
    assert_eq!(
        hidden(Capability::CaretPosition),
        BTreeSet::from(["dictation.panel_place".to_string()]),
        "no dead place switch where the caret is unknown (Linux)"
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
            "audio.layout",
            "audio.listen_mic",
            "audio.master_equalizer_on",
            "audio.order",
            "audio.sort",
            "audio.strip_scroll_to_panel",
            "audio.strip_selected",
            "audio.volumes",
            "dictation.duck_others",
            "dictation.duck_percent",
            "features.audio",
            "island.notify_volume",
            "read_aloud.duck_others",
            "read_aloud.duck_percent",
        ]
        .map(String::from)
        .into(),
        "the feature's switch, its settings and the options of others that are its"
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
    assert_eq!(
        hidden(Capability::AppEqualizer),
        ["audio.master_equalizer_on"].map(String::from).into(),
        "no equalizer: no switch for the master one"
    );
    assert_eq!(
        hidden(Capability::SystemSound),
        ["dictation.pause_sound", "timer.sound"]
            .map(String::from)
            .into(),
        "no system sound: no switch for the pause sound or the timer's end sound"
    );
    assert_eq!(
        hidden(Capability::SelectionCopy),
        [
            "selection.apps",
            "selection.button_size",
            "selection.buttons",
            "selection.fields",
            "selection.pinned",
            "selection.quick_action",
            "selection.read_only",
        ]
        .map(String::from)
        .into(),
        "no selections to read: the Selection page's settings, though the clipboard runs"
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
        "general.window_background",
        "general.window_opacity",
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
    let no_panel: Vec<String> = hidden(Capability::OverlayWindows)
        .into_iter()
        .filter(|name| name.starts_with("dictation."))
        .collect();
    assert_eq!(
        no_panel,
        ["dictation.live_draft", "dictation.saved_note_seconds"],
        "no panel: neither its draft nor its note"
    );
    let linux_like = Capabilities::NONE
        .with(Capability::Tray, Support::Available)
        .with(Capability::Homebrew, Support::Available);
    assert_eq!(
        offered(&linux_like),
        [
            "agent_hub.claude_usage",
            "agent_hub.try_asking",
            "agents.permissions",
            "agents.privacy_write",
            "dictation.after_stop",
            "dictation.audio_days",
            "dictation.auto_actions",
            "dictation.builtin_replacements",
            "dictation.copy",
            "dictation.fallback_language",
            "dictation.language_hint",
            "dictation.languages",
            "dictation.model",
            "dictation.pause_reminder_minutes",
            "dictation.prompt_days",
            "dictation.review_hotkey",
            "dictation.send_preview",
            "dictation.translate_to",
            "dictation.voice_commands",
            "features.agent_hub",
            "features.dictation",
            "features.homebrew",
            "features.text",
            "features.timer",
            "general.language",
            "general.tab_order",
            "general.theme_dark",
            "general.theme_light",
            "homebrew.attention",
            "homebrew.check_every_hours",
            "popover.quick",
            "popover.section",
            "text.keep",
            "text.model",
            "text.translate_to",
            "theme",
            "timer.default_minutes",
            "timer.keep_done",
            "timer.presets",
            "update.automatic",
            "update.check",
            "update.check_every_hours",
            "update.move_declined",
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
        ["dictation.hotkey", "general.hotkey"],
        "the open and the dictation hotkeys need nothing more; the island's and the clipboard's \
         need their features"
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
fn a_saved_open_delay_outside_the_choices_reads_in_seconds_in_its_place() {
    let options = |ms: i64| -> Vec<(String, String)> {
        let mut settings = Config::default();
        settings.set_key("island", "open_on_hover", true);
        settings.set_key("island", "open_delay_ms", ms);
        super::app_pages::island_groups(&settings, &Capabilities::ALL, false)
            .into_iter()
            .flat_map(|group| group.rows)
            .find_map(|row| match row.control {
                toolcrab_ui::settings_page::Control::Dropdown {
                    setting: "island.open_delay_ms",
                    options,
                    ..
                } => Some(options),
                _ => None,
            })
            .expect("the open delay row")
            .iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect()
    };
    let labels = |ms: i64| -> Vec<String> { options(ms).into_iter().map(|(_, l)| l).collect() };
    let listed = ["0.25 s", "0.5 s", "0.75 s", "1 s", "1.2 s"];
    assert_eq!(labels(750), listed);
    assert_eq!(labels(250), listed);
    assert_eq!(labels(1200), listed);
    assert_eq!(
        labels(800),
        ["0.25 s", "0.5 s", "0.75 s", "0.8 s", "1 s", "1.2 s"],
        "the old default, still in use"
    );
    assert!(options(800).contains(&("800".into(), "0.8 s".into())));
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
    let all = rows(url, &Capabilities::ALL);
    assert_eq!(
        all.last().map(String::as_str),
        Some("Permissions"),
        "the Permissions group closes the page"
    );
    let rows = |url, capabilities: &Capabilities| -> Vec<String> {
        let mut rows = rows(url, capabilities);
        rows.retain(|row| row != "Permissions");
        rows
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
    let tray = groups[groups.len() - 2].rows.last().unwrap();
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
            "general.window_background",
            "general.window_opacity",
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

#[test]
fn an_agents_permission_shows_only_when_it_is_not_the_obvious_default() {
    use toolcrab_core::setting::Decision;
    let reads = AgentPermission {
        clipboard_reads: true,
        ..AgentPermission::ALLOWED
    };
    assert_eq!(
        permission_row(AgentPermission::default(), false, false),
        None
    );
    assert_eq!(
        permission_row(AgentPermission::default(), false, true),
        None
    );
    let asking = permission_row(AgentPermission::default(), true, false).unwrap();
    assert_eq!(asking.status.as_deref(), Some("Asks to use Toolcrab"));
    assert_eq!(asking.answers, [Answer::Allow, Answer::Deny]);
    assert_eq!(asking.clipboard_reads, None);
    let denied = permission_row(AgentPermission::DENIED, false, false).unwrap();
    assert_eq!(denied.status.as_deref(), Some("Denied"));
    assert_eq!(denied.answers, [Answer::Allow]);
    let allowed = permission_row(AgentPermission::ALLOWED, false, false).unwrap();
    assert_eq!((allowed.status, allowed.answers), (None, vec![]));
    assert_eq!(allowed.clipboard_reads, Some(false));
    assert_eq!(
        permission_row(reads, false, false).unwrap().clipboard_reads,
        Some(true)
    );
    let shared = permission_row(AgentPermission::DENIED, false, true).unwrap();
    assert_eq!(shared.answers, [Answer::Allow, Answer::Forget]);
    let shared = permission_row(reads, false, true).unwrap();
    assert_eq!(shared.answers, [Answer::Forget]);
    assert_eq!(
        answered(Answer::Allow, AgentPermission::DENIED),
        Some(AgentPermission::ALLOWED)
    );
    assert_eq!(
        answered(Answer::Allow, reads),
        Some(reads),
        "an allowed agent keeps its switch"
    );
    assert_eq!(answered(Answer::Deny, reads), Some(AgentPermission::DENIED));
    assert_eq!(answered(Answer::Forget, reads), None);
    assert_eq!(AgentPermission::DENIED.decision, Some(Decision::Denied));
}

#[test]
fn connect_allows_the_agent_first_and_puts_the_record_back_when_it_fails() {
    let reads = AgentPermission {
        clipboard_reads: true,
        ..AgentPermission::ALLOWED
    };
    for action in [Action::Connect, Action::Update] {
        for before in [AgentPermission::default(), AgentPermission::DENIED] {
            let press = before_run(action, before);
            assert_eq!(press.before, before);
            assert_eq!(
                press.stored,
                Some(AgentPermission::ALLOWED),
                "stored before it runs"
            );
            let restored = after_run(action, false, press, AgentPermission::ALLOWED);
            let want = Some(before).filter(|before| *before != AgentPermission::default());
            assert_eq!(
                restored,
                Some(want),
                "{action:?} failed: as before the press"
            );
            assert_eq!(
                after_run(action, true, press, AgentPermission::ALLOWED),
                None,
                "{action:?} done: kept allowed"
            );
        }
        let press = before_run(action, reads);
        assert_eq!(
            press.stored,
            Some(reads),
            "an allowed agent keeps its switch"
        );
        assert_eq!(
            after_run(action, false, press, reads),
            None,
            "nothing to undo"
        );
    }
}

#[test]
fn a_failed_connect_keeps_a_decision_made_while_it_ran() {
    let reads = AgentPermission {
        clipboard_reads: true,
        ..AgentPermission::ALLOWED
    };
    for before in [AgentPermission::default(), AgentPermission::DENIED] {
        let press = before_run(Action::Connect, before);
        for meanwhile in [reads, AgentPermission::DENIED, AgentPermission::default()] {
            if Some(meanwhile) == press.stored {
                continue;
            }
            assert_eq!(
                after_run(Action::Connect, false, press, meanwhile),
                None,
                "{before:?} then {meanwhile:?}: the newer decision stays"
            );
        }
    }
}

#[test]
fn disconnect_forgets_the_record_only_when_it_is_done_and_unchanged() {
    let reads = AgentPermission {
        clipboard_reads: true,
        ..AgentPermission::ALLOWED
    };
    let press = before_run(Action::Disconnect, reads);
    assert_eq!(press.stored, None, "untouched before");
    assert_eq!(after_run(Action::Disconnect, false, press, reads), None);
    assert_eq!(
        after_run(Action::Disconnect, true, press, reads),
        Some(None)
    );
    for meanwhile in [AgentPermission::ALLOWED, AgentPermission::DENIED] {
        assert_eq!(
            after_run(Action::Disconnect, true, press, meanwhile),
            None,
            "changed to {meanwhile:?} while it ran: kept"
        );
    }
    let none = before_run(Action::Disconnect, AgentPermission::default());
    assert_eq!(
        after_run(Action::Disconnect, true, none, AgentPermission::default()),
        None,
        "no record, nothing to forget"
    );
}

#[test]
fn the_permission_controls_stay_while_an_operation_runs() {
    let agent = AgentState {
        working: Some(Action::Connect),
        ..state(AgentId::Codex, Some(Ok(Status::NotConnected)))
    };
    let row = agent_rows::row(&agent, Os::Mac, BUNDLE);
    assert_eq!(row.button, Some((Action::Connect, false)));
    let press = before_run(Action::Connect, AgentPermission::default());
    let allowed = permission_row(press.stored.unwrap(), false, false).unwrap();
    assert_eq!(allowed.clipboard_reads, Some(false), "the switch is there");
    let switched = AgentPermission {
        clipboard_reads: true,
        ..AgentPermission::ALLOWED
    };
    assert_eq!(after_run(Action::Connect, false, press, switched), None);
    let denied = permission_row(AgentPermission::DENIED, false, false).unwrap();
    assert_eq!(denied.answers, [Answer::Allow]);
    assert_eq!(
        agent_rows::row(&agent, Os::Mac, BUNDLE),
        row,
        "the row does not read the record"
    );
}

/// An app's name in the rows below: its id.
fn app_id_name(app: &toolcrab_platform::AppId) -> String {
    app.value.clone()
}

/// The history of a request that names no clipboard entry.
const NO_HISTORY: agent_rows::History<'static> = agent_rows::History {
    entries: &[],
    now: 0,
    app_name: &app_id_name,
};

/// The one request agent `agent` left waiting at `now` by asking with `rules`.
fn waiting_request(
    agent: &'static str,
    rules: Vec<crate::agents::once::Rule>,
    now: std::time::Instant,
) -> crate::agents::once::Request {
    let mut once = crate::agents::once::Once::default();
    let args = json!({ "query": "bank", "limit": 5 });
    once.ask(now, agent, "clipboard.search", args, rules, || {
        "clipboard.search limit=5".to_string()
    });
    once.waiting(now).remove(0)
}

#[test]
fn a_waiting_call_shows_its_agent_summary_and_each_rule_it_needs_allowed() {
    use crate::agents::once::Rule;
    let now = std::time::Instant::now();
    let clipboard = agent_rows::once_row(
        &waiting_request("codex", vec![Rule::ClipboardReads], now),
        now,
        &NO_HISTORY,
    );
    assert_eq!(clipboard.agent, "Codex");
    assert_eq!(
        clipboard.why,
        ["Reads the clipboard history, which this agent may not do"]
    );
    assert_eq!(clipboard.asked, "Asked just now");
    let switch = Rule::Switch("agents.reveal_passwords");
    let label = setting_label("agents.reveal_passwords");
    let gated = agent_rows::once_row(
        &waiting_request("codex", vec![switch], now),
        now,
        &NO_HISTORY,
    );
    assert_eq!(gated.why, [format!("Needs “{label}”, which is off")]);
    let both = waiting_request(
        crate::agents::permission::UNNAMED,
        vec![Rule::ClipboardReads, switch],
        now,
    );
    let later = now + std::time::Duration::from_secs(120);
    let both = agent_rows::once_row(&both, later, &NO_HISTORY);
    assert_eq!(both.agent, "Unnamed agents");
    assert_eq!(both.why, [clipboard.why[0].clone(), gated.why[0].clone()]);
    assert_eq!(both.asked, "Asked 2 min ago");
}

#[test]
fn a_waiting_call_shows_nothing_of_its_arguments_beyond_the_summary() {
    use crate::agents::once::{LIFETIME, Rule};
    let now = std::time::Instant::now();
    let request = waiting_request("codex", vec![Rule::ClipboardReads], now);
    let row = agent_rows::once_row(&request, now, &NO_HISTORY);
    assert_eq!(row.id, request.id);
    assert_eq!(
        (&row.entry, &row.reveal, row.allowable),
        (&None, &None, true)
    );
    assert_eq!(row.call, "clipboard.search limit=5");
    let shown = format!("{row:?}");
    assert!(!shown.contains("bank"), "{shown}");
    assert_eq!(
        LIFETIME,
        std::time::Duration::from_secs(5 * 60),
        "the page's help says 5 minutes"
    );
}

#[test]
fn a_waiting_call_shows_the_entry_it_names_masked_as_the_clipboard_shows_it() {
    use crate::agents::once::{Once, Rule};
    use toolcrab_clipboard::service::{Entry, EntryKind, SecretMark};
    use toolcrab_platform::{AppId, AppIdKind};
    let start = std::time::Instant::now();
    let now = 1_700_000_600;
    let entry = |id: &str, kind, secret| Entry {
        id: id.into(),
        kind,
        created_at: now - 300,
        pinned: false,
        source_app: Some(AppId::new(AppIdKind::Bundle, "com.apple.Safari")),
        rich: None,
        secret,
        origin: None,
    };
    let text = |text: &str| EntryKind::Text { text: text.into() };
    let entries = [
        entry(
            "note",
            text("Meeting at noon in the\nsmall room, bring the printed slides"),
            None,
        ),
        entry("pw", text("Xk9mP2vL5qWzR7tB"), Some(SecretMark::Likely)),
        entry(
            "pic",
            EntryKind::Image {
                file: "pic.png".into(),
                sha256: String::new(),
                width: Some(800),
                height: Some(600),
            },
            None,
        ),
    ];
    let history = agent_rows::History {
        entries: &entries,
        now,
        app_name: &app_id_name,
    };
    let mut once = Once::default();
    let mut row = |command: &str, args: serde_json::Value| {
        let rules = vec![Rule::ClipboardReads];
        once.ask(start, "codex", command, args, rules, || command.to_string());
        let request = once.waiting(start).pop().unwrap();
        agent_rows::once_row(&request, start, &history)
    };
    let note = row("clipboard.get", json!({ "entry": "note" }));
    assert_eq!(
        note.entry.as_deref(),
        Some(
            "Entry: Text · “Meeting at noon in the small room, bring…” · com.apple.Safari · 5 min ago"
        )
    );
    assert_eq!((note.reveal, note.allowable), (None, true));
    let password = row("clipboard.get", json!({ "entry": "pw", "reveal": true }));
    assert_eq!(
        password.entry.as_deref(),
        Some("Entry: Text · “••••••••” · com.apple.Safari · 5 min ago")
    );
    assert!(!format!("{password:?}").contains("Xk9m"), "never the text");
    assert_eq!(
        password.reveal.as_deref(),
        Some("Asks to show a likely password in full")
    );
    let copy = row("clipboard.copy", json!({ "entry": "pw" }));
    assert_eq!(copy.entry, password.entry);
    assert_eq!(copy.reveal, None);
    assert_ne!(copy.entry, note.entry, "two entries, two rows");
    let image = row("clipboard.get", json!({ "entry": "pic" }));
    assert_eq!(
        image.entry.as_deref(),
        Some("Entry: Image · 800 × 600 · 5 min ago")
    );
    let gone = row("clipboard.get", json!({ "entry": "deleted" }));
    assert_eq!(
        gone.entry.as_deref(),
        Some("The entry is no longer in the clipboard history, so this call cannot succeed.")
    );
    assert!(!gone.allowable, "Allow once cannot help");
}

#[test]
fn a_verbatim_drive_or_share_path_loses_its_prefix() {
    let cases = [
        (
            r"\\?\C:\Users\Ann\AppData\Local\Programs\Toolcrab\toolcrab.exe",
            r"C:\Users\Ann\AppData\Local\Programs\Toolcrab\toolcrab.exe",
        ),
        (r"\\?\d:\Tools\toolcrab.exe", r"d:\Tools\toolcrab.exe"),
        (r"\\?\C:\", r"C:\"),
        (
            r"\\?\UNC\server\share\Toolcrab\toolcrab.exe",
            r"\\server\share\Toolcrab\toolcrab.exe",
        ),
        (r"\\?\UNC\server\share", r"\\server\share"),
        (
            r"\\?\C:\CONSOLE\COM10\COM\LPT\nullable\auxiliary.txt\com1x\.hidden\a b\tool.crab.exe",
            r"C:\CONSOLE\COM10\COM\LPT\nullable\auxiliary.txt\com1x\.hidden\a b\tool.crab.exe",
        ),
        (
            r"\\?\C:\Програмы\ツール\toolcrab.exe",
            r"C:\Програмы\ツール\toolcrab.exe",
        ),
    ];
    for (verbatim, plain) in cases {
        assert_eq!(without_verbatim_prefix(verbatim), plain, "{verbatim}");
    }
}

#[test]
fn a_path_without_a_verbatim_drive_or_share_stays() {
    for path in [
        "toolcrab",
        "",
        "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
        r"C:\Program Files\Toolcrab\toolcrab.exe",
        r"\\server\share\toolcrab.exe",
        r"\\.\C:\toolcrab.exe",
        r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\toolcrab.exe",
        r"\\?\GLOBALROOT\Device\HarddiskVolume3\toolcrab.exe",
        r"\\?\C:",
        r"\\?\C:toolcrab.exe",
        r"\\?\1:\toolcrab.exe",
        r"\\?\",
        r"\\?\UNC\",
        r"\\?\UNC\server",
        r"\\?\UNC\server\",
        r"\\?\UNC\\share\toolcrab.exe",
    ] {
        assert_eq!(without_verbatim_prefix(path), path, "{path}");
    }
}

#[test]
fn a_name_windows_reads_otherwise_without_the_prefix_keeps_it() {
    for name in [
        "dir.",
        "dir ",
        ".",
        "..",
        "NUL",
        "nul",
        "nul.txt",
        "aux .txt",
        "Con",
        "PRN.log",
        "COM1",
        "com9.exe",
        "COM0",
        "LPT1",
        "lpt9.txt",
        "COM¹",
        "LPT³",
        "CONIN$",
        "conout$.x",
        "a/b",
        "a:b",
        "a?b",
        "a*b",
        "a\"b",
        "a<b",
        "a>b",
        "a|b",
        "a\tb",
        "",
    ] {
        for path in [
            format!(r"\\?\C:\Toolcrab\{name}\toolcrab.exe"),
            format!(r"\\?\C:\Toolcrab\{name}"),
            format!(r"\\?\UNC\server\{name}\toolcrab.exe"),
        ] {
            assert_eq!(without_verbatim_prefix(&path), path, "{name:?}");
        }
    }
}

#[test]
fn a_path_of_max_path_or_longer_keeps_its_prefix() {
    let at = |folder: &str| format!(r"\\?\C:\{folder}\toolcrab.exe");
    let fits = at(&"a".repeat(243));
    assert_eq!(without_verbatim_prefix(&fits), &fits[4..]);
    let long = at(&"a".repeat(244));
    assert_eq!(without_verbatim_prefix(&long), long);
    let wide = at(&format!("{}𝄞", "a".repeat(242)));
    assert_eq!(wide[4..].chars().count(), 259);
    assert_eq!(without_verbatim_prefix(&wide), wide);
    let share = |folder: &str| format!(r"\\?\UNC\server\share\{folder}\toolcrab.exe");
    let fits = share(&"a".repeat(231));
    assert_eq!(without_verbatim_prefix(&fits), format!(r"\{}", &fits[7..]));
    let long = share(&"a".repeat(232));
    assert_eq!(without_verbatim_prefix(&long), long);
}

#[test]
fn a_stop_reading_ticked_before_it_became_automatic_only_goes_with_the_next_tick() {
    assert_eq!(
        known_words(
            "popover.quick",
            vec!["read_aloud.stop".into(), "audio.output_mute".into()]
        ),
        ["audio.output_mute"],
        "the registry would refuse the whole list with it"
    );
}
