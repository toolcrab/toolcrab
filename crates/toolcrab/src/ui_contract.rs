//! Golden files of what the features show where, as the app wires them: the sections and
//! their tab order, the quick items, the widgets, the settings pages, the attention items and
//! the sizes the app hands to the sections. A change in any of them shows here first.

use serde_json::{Value, json};
use toolcrab_ui::{Presentation, QuickShape, tokens};

use crate::snapshot::{check, lines};

fn shape(shape: QuickShape) -> Value {
    json!({ "kind": format!("{:?}", shape.kind), "width": shape.width })
}

fn english(key: &str) -> String {
    toolcrab_ui::i18n::text_in("en", key, &[])
}

#[test]
fn the_sections_keep_their_order_titles_pages_and_privacy() {
    let items: Vec<Value> = crate::popover::sections()
        .into_iter()
        .map(|(id, key)| {
            json!({
                "section": id,
                "title_key": key,
                "title": english(key),
                "page": crate::settings_window::page_for_feature(id).map(|page| page.id()),
                "shows_clipboard": crate::capture::shows_clipboard(Some(id)),
            })
        })
        .collect();
    assert_eq!(
        crate::popover::sections()
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        crate::popover::section_ids()
    );
    check("ui_sections.jsonl", &lines(&items));
}

#[test]
fn the_quick_items_keep_their_order_titles_defaults_and_shapes() {
    let uis = crate::features::uis();
    let defaults = crate::quick::defaults();
    let items: Vec<Value> = crate::quick::items()
        .into_iter()
        .map(|item| {
            let ui = uis.owner_of_quick(item.id).unwrap();
            let with_timers = match item.id {
                "timer" => toolcrab_timer::ui::logic::quick_item_shape(1),
                id => ui.quick_shape(id),
            };
            json!({
                "item": item.id,
                "title_key": item.title_key,
                "title": english(item.title_key),
                "default": defaults.iter().position(|default| *default == item.id),
                "shape": shape(ui.quick_shape(item.id)),
                "shape_with_timers": shape(with_timers),
            })
        })
        .chain([
            json!({
                "item": crate::attention::QUICK_ID,
                "shape": shape(crate::attention::quick_shape()),
            }),
            json!({ "item": crate::widgets::ADD_ID, "shape": shape(QuickShape::TOGGLE) }),
            json!({ "media_hold_secs": toolcrab_media::ui::contract::MEDIA_HOLD.as_secs() }),
        ])
        .collect();
    check("ui_quick.jsonl", &lines(&items));
}

#[test]
fn the_widgets_keep_their_order_names_titles_and_features() {
    use crate::widgets::{Place, Widget};
    let items: Vec<Value> = Widget::all()
        .into_iter()
        .map(|widget| {
            json!({
                "widget": widget.name(),
                "title": widget.title(),
                "title_key": widget.title_key(),
                "label": widget.label(),
                "feature": widget.feature(),
            })
        })
        .chain([
            json!({ "home_default": crate::widgets::names(&Place::Home.list(None)) }),
            json!({ "island_default": crate::widgets::names(&Place::Island.list(None)) }),
        ])
        .collect();
    check("ui_widgets.jsonl", &lines(&items));
}

#[test]
fn the_settings_pages_keep_their_order_ids_titles_and_icons() {
    use crate::settings_window::SettingsPage;
    let items: Vec<Value> = SettingsPage::all()
        .into_iter()
        .map(|page| {
            json!({
                "page": page.id(),
                "title": page.label(),
                "icon": format!("{:?}", page.lucide()),
            })
        })
        .collect();
    check("ui_pages.jsonl", &lines(&items));
}

/// The sources in the order `attention::current` asks them.
const ATTENTION_ORDER: [&str; 8] = [
    "homebrew",
    "clipboard",
    "launcher",
    "settings",
    "permissions",
    crate::agents::permission::SOURCE,
    crate::update::view::SOURCE,
    crate::crash::view::SOURCE,
];

#[test]
fn the_attention_items_keep_their_ids_severities_targets_and_order() {
    use crate::agents::once::{Once, Rule};
    use crate::agents::permission::{UNNAMED, attention_items};
    use crate::attention::{
        Attention, Item, accessibility_items, config_items, listing, migrated_items, once_items,
    };
    use toolcrab_clipboard::service::LoadDamage;
    use toolcrab_clipboard::ui::contract::{agent_delete_items, clipboard_items, damage_items};
    use toolcrab_homebrew::ui::contract::homebrew_items;
    use toolcrab_launcher::ui::Ran;
    use toolcrab_launcher::ui::contract::failed_items;
    use toolcrab_update::machine::{Notice, State};
    use toolcrab_update::service::{Offer, Status};
    use toolcrab_update::version::Version;
    let path = std::path::Path::new("/tmp/config.toml.broken-1");
    let row = |items: &[Item]| -> Vec<Value> {
        items
            .iter()
            .map(|item| {
                json!({
                    "source": item.source,
                    "id": item.id,
                    "count": item.count,
                    "file": item.file,
                    "severity": format!("{:?}", item.tone),
                    "target": format!("{:?}", item.target),
                    "text": item.text,
                    "action": [item.action().label, item.action().command],
                    "dismissible": item.dismissible,
                })
            })
            .collect()
    };
    let mut items = vec![json!({ "order": ATTENTION_ORDER })];
    for (upgradable, failed, show) in [
        (None, false, true),
        (None, true, true),
        (Some(0), false, true),
        (Some(1), false, true),
        (Some(7), false, false),
        (Some(7), true, false),
    ] {
        items.push(json!({
            "homebrew": [upgradable, failed, show],
            "items": row(&homebrew_items(upgradable, failed, show)),
        }));
    }
    for (likely, signal) in [(0, true), (2, false), (2, true)] {
        items.push(json!({
            "clipboard": [likely, signal],
            "items": row(&clipboard_items(likely, signal)),
        }));
    }
    for (count, agent, name) in [
        (0, "codex", Some("Codex")),
        (3, "codex", Some("Codex")),
        (1, UNNAMED, None),
    ] {
        items.push(json!({
            "clipboard_agent_delete": [count, agent, name],
            "items": row(&agent_delete_items(count, agent, name)),
        }));
    }
    for dropped in [None, Some(1), Some(3)] {
        let damage = LoadDamage {
            dropped,
            kept: std::path::PathBuf::from("/tmp/clipboard/history.json.broken"),
        };
        items.push(json!({
            "clipboard_damage": dropped,
            "items": row(&damage_items(Some(&damage))),
        }));
    }
    for (name, failed) in [
        ("launcher_failed", None),
        ("launcher_failed", Some((Ran::App, "Zed", 1))),
        (
            "launcher_action_failed",
            Some((Ran::Action, "Next track", 1)),
        ),
        ("launcher_file_failed", Some((Ran::File, "Taxes.pdf", 1))),
    ] {
        items.push(json!({
            name: failed.map(|(_, title, number)| (title, number)),
            "items": row(&failed_items(failed)),
        }));
    }
    for (granted, needed) in [(true, true), (false, false), (false, true)] {
        items.push(json!({
            "accessibility": [granted, needed],
            "items": row(&accessibility_items(granted, needed)),
        }));
    }
    for copy in [None, Some(path)] {
        items.push(json!({ "config": copy.is_some(), "items": row(&config_items(copy)) }));
    }
    for copy in [None, Some(std::path::Path::new("/tmp/config.toml.v0"))] {
        items.push(json!({ "migrated": copy.is_some(), "items": row(&migrated_items(copy)) }));
    }
    let (mut once, now) = (Once::default(), std::time::Instant::now());
    let mut agents = |calls: &[(&'static str, &str)]| {
        for &(agent, command) in calls {
            let rules = vec![Rule::ClipboardReads];
            once.ask(now, agent, command, json!({}), rules, || {
                command.to_string()
            });
        }
        let mut items = attention_items(&["codex", UNNAMED]);
        items.extend(once_items(&once.waiting(now)));
        items
    };
    let questions = agents(&[]);
    items.push(json!({ "agents": "questions", "items": row(&questions) }));
    let one = agents(&[("codex", "clipboard.list")]);
    items.push(json!({ "agents": "one call", "items": row(&one) }));
    let several = agents(&[("claude_code", "clipboard.list")]);
    items.push(json!({ "agents": "several calls", "items": row(&several) }));
    let update_status = |state: State, notice: Option<(u64, Notice)>| Status {
        offer: Some(std::sync::Arc::new(Offer {
            version: Version::parse("0.2.0").unwrap(),
            notes: Vec::new(),
            page_url: String::new(),
        })),
        state,
        page_only: None,
        snoozed: false,
        last_check: None,
        error: None,
        notice,
    };
    let version = Version::parse("0.2.0").unwrap();
    let updates = [
        (
            "available",
            update_status(
                State::Available {
                    version: version.clone(),
                },
                None,
            ),
        ),
        (
            "ready",
            update_status(
                State::Ready {
                    version: version.clone(),
                },
                None,
            ),
        ),
        (
            "failed",
            update_status(
                State::DownloadFailed {
                    version: version.clone(),
                },
                Some((1, Notice::DownloadFailed(version.clone()))),
            ),
        ),
    ];
    for (name, status) in &updates {
        let shown = crate::update::view::attention_items(Some(status), true, 0, false);
        items.push(json!({ "update": name, "items": row(&shown) }));
    }
    let reports = [crate::crash::Report {
        id: "1000000000-42".into(),
        path: "/tmp/1000000000-42.txt".into(),
        time: 1_000_000_000,
        version: "0.2.0".into(),
        os: "macOS 15.1 (aarch64)".into(),
        install: "app bundle".into(),
        thread: "worker".into(),
        location: "crates/toolcrab/src/x.rs:12:5".into(),
        message: "boom".into(),
        backtrace: String::new(),
    }];
    let crash_items = |seen| crate::crash::view::attention_items(&reports, seen);
    for (name, seen) in [("unseen", None), ("seen", Some("1000000000-42"))] {
        items.push(json!({ "crash": name, "items": row(&crash_items(seen)) }));
    }
    let mut all = Attention::default();
    all.set(ATTENTION_ORDER[0], homebrew_items(Some(3), false, true));
    let mut clipboard = clipboard_items(1, true);
    clipboard.extend(agent_delete_items(3, "codex", Some("Codex")));
    all.set(ATTENTION_ORDER[1], clipboard);
    all.set(ATTENTION_ORDER[2], failed_items(Some((Ran::App, "Zed", 1))));
    all.set(ATTENTION_ORDER[3], config_items(Some(path)));
    all.set(ATTENTION_ORDER[4], accessibility_items(false, true));
    all.set(ATTENTION_ORDER[5], several);
    all.set(
        ATTENTION_ORDER[6],
        crate::update::view::attention_items(Some(&updates[0].1), true, 0, false),
    );
    all.set(ATTENTION_ORDER[7], crash_items(None));
    items.push(json!({ "listing": listing(&all) }));
    check("ui_attention.jsonl", &lines(&items));
}

#[test]
fn the_sizes_the_app_hands_to_the_sections_stay() {
    use crate::features::expected_width;
    use toolcrab_platform::sizes::{LINUX_PANEL_WIDTH, MACOS_PANEL_WIDTH, WINDOWS_PANEL_WIDTH};
    let width = |presentation| expected_width(presentation, None);
    let monitor =
        |presentation| expected_width(presentation, Some(toolcrab_monitor::ui::ISLAND_WIDTH));
    // The popover's width is the OS's; the file lists every OS's, so it is the same everywhere.
    let popover = crate::popover::CONTENT_WIDTH;
    assert_eq!(width(Presentation::Popover), popover);
    assert_eq!(monitor(Presentation::Popover), popover);
    assert_eq!(popover, crate::popover::content_width(tokens::PANEL_WIDTH));
    let mut items: Vec<Value> = [Presentation::Island, Presentation::Window]
        .into_iter()
        .map(|presentation| {
            json!({
                "presentation": format!("{presentation:?}"),
                "audio_width": width(presentation),
                "monitor_width": monitor(presentation),
            })
        })
        .collect();
    items.push(json!({
        "clipboard_first_height": (0..=12)
            .map(toolcrab_clipboard::ui::section_height)
            .collect::<Vec<f32>>(),
    }));
    items.push(json!({
        "attention_row": crate::attention::ROW_HEIGHT,
        "attention_header": [crate::attention::header_height(0), crate::attention::header_height(2)],
        "widget_panel_heights": (0..=3).map(toolcrab_ui::widget_panel_height).collect::<Vec<f32>>(),
    }));
    for (os, panel) in [
        ("macos", MACOS_PANEL_WIDTH),
        ("linux", LINUX_PANEL_WIDTH),
        ("windows", WINDOWS_PANEL_WIDTH),
    ] {
        items.push(json!({
            "os": os,
            "panel_width": panel,
            "content_width": crate::popover::content_width(panel),
        }));
    }
    check("ui_sizes.jsonl", &lines(&items));
}

#[test]
fn the_declared_settings_pages_keep_their_groups_rows_texts_and_controls() {
    let island = toolcrab_island::IslandSettings::default();
    let mut flipped = toolcrab_core::Settings::default();
    flipped.set_key("clipboard", "passwords", "off");
    flipped.set_key("clipboard", "hotkey", "");
    flipped.set_key("island", "open_on_hover", !island.open_on_hover);
    flipped.set_key("island", "close_on_leave", !island.close_on_leave);
    flipped.set_key("island", "hotkey", "cmd+shift+i");
    let mut items = Vec::new();
    for (variant, settings) in [
        ("defaults", toolcrab_core::Settings::default()),
        ("flipped", flipped),
    ] {
        for page in crate::settings_window::declared_pages() {
            items.push(json!({ "variant": variant, "page": page.describe(&settings) }));
        }
    }
    // Every row as declared, with what it needs: the same file on every system.
    check("ui_settings_pages.jsonl", &lines(&items));
}

#[test]
fn every_registered_feature_ui_declares_what_it_shows() {
    let items: Vec<Value> = crate::features::uis()
        .iter()
        .map(|ui| {
            let settings: Vec<String> = ui.settings().iter().map(|spec| spec.name()).collect();
            let live: Vec<&str> = ui
                .settings()
                .iter()
                .filter(|spec| ui.live(spec.key).is_some())
                .map(|spec| spec.key)
                .collect();
            json!({
                "feature": ui.id(),
                "section": ui.section().map(|section| json!({
                    "title_key": section.title_key,
                    "icon": format!("{:?}", section.icon),
                    "shows_clipboard": section.shows_clipboard,
                })),
                "quick": ui.quick_items().iter().map(|item| json!({
                    "id": item.id,
                    "rank": item.rank,
                    "default": item.default,
                    "actions": item.actions,
                })).collect::<Vec<_>>(),
                "widgets": ui.widgets().iter().map(|widget| json!({
                    "name": widget.name,
                    "rank": widget.rank,
                    "home_default": widget.home_default,
                })).collect::<Vec<_>>(),
                "page": ui.settings_page().map(|page| json!({ "id": page.id, "rank": page.rank })),
                "attention_rank": (ui.attention_rank() != u32::MAX).then_some(ui.attention_rank()),
                "has_badge": ui.has_badge(),
                "settings": settings,
                "live": live,
            })
        })
        .collect();
    check("ui_features.jsonl", &lines(&items));
}

#[gpui::test]
fn the_actions_run_commands_of_the_app_and_open_every_section_but_the_launchers(
    cx: &mut gpui::TestAppContext,
) {
    use toolcrab_ui::feature::Run;
    use toolcrab_ui::testing::{TestSettings, check_actions, quiet_host};
    let commands: Vec<_> = crate::all_features()
        .features
        .iter()
        .flat_map(|feature| feature.commands())
        .collect();
    let uis = crate::features::uis();
    let launcher = toolcrab_launcher::ID;
    cx.update(|cx| {
        cx.set_global(quiet_host());
        cx.set_global(TestSettings(Default::default()));
        let actions = uis.actions(launcher, cx);
        check_actions(&actions, &commands);
        let mut opened = Vec::new();
        for action in &actions {
            match &action.run {
                Run::ShowTool(id) => {
                    assert_eq!(action.id, format!("section.{id}"));
                    opened.push(*id);
                }
                Run::Command(command) => assert_eq!(
                    action.id.split('.').next(),
                    command.name.split('.').next(),
                    "an id starts with its feature"
                ),
            }
        }
        let sections: Vec<&str> = uis
            .section_ids()
            .into_iter()
            .filter(|id| *id != launcher)
            .collect();
        assert_eq!(opened, sections);
        for id in ["awake.toggle", "color.pick", "timer.start.300"] {
            assert!(actions.iter().any(|action| action.id == id), "{id}");
        }

        cx.set_global(toolcrab_ui::host::Host {
            is_running: |_, _| false,
            ..quiet_host()
        });
        assert!(uis.actions(launcher, cx).is_empty(), "nothing runs");
    });
}

#[gpui::test]
fn the_launcher_lists_every_action_but_the_media_buttons_and_the_mutes(
    cx: &mut gpui::TestAppContext,
) {
    use toolcrab_ui::testing::{TestSettings, quiet_host};
    const LEFT_OUT: [&str; 4] = [
        "media.play_pause",
        "media.next",
        "audio.mute_all",
        "audio.mic_mute",
    ];
    let commands: Vec<_> = crate::all_features()
        .features
        .iter()
        .flat_map(|feature| feature.commands())
        .collect();
    for id in LEFT_OUT {
        assert!(commands.iter().any(|command| command.name == id), "{id}");
    }
    let uis = crate::features::uis();
    cx.update(|cx| {
        cx.set_global(quiet_host());
        cx.set_global(TestSettings(Default::default()));
        cx.set_global(uis.clone());
        let ids = |actions: Vec<toolcrab_ui::feature::Action>| -> Vec<String> {
            actions.iter().map(|action| action.id.to_string()).collect()
        };
        let mut expected = ids(uis.actions(toolcrab_launcher::ID, cx));
        // The mutes need an audio device, and macOS allows the media keys only with a permission.
        if !toolcrab_platform::media_keys_need_accessibility()
            || toolcrab_platform::accessibility_granted()
        {
            for id in ["media.play_pause", "media.next"] {
                assert!(expected.iter().any(|given| given == id), "{id}");
            }
        }
        expected.retain(|id| !LEFT_OUT.contains(&id.as_str()));
        assert!(!expected.is_empty());
        assert_eq!(ids(toolcrab_launcher::ui::offered(cx)), expected);
    });
}
