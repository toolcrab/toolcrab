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
const ATTENTION_ORDER: [&str; 4] = ["homebrew", "clipboard", "settings", "accessibility"];

#[test]
fn the_attention_items_keep_their_ids_severities_targets_and_order() {
    use crate::attention::{Attention, Item, accessibility_items, config_items, listing};
    use toolcrab_clipboard::ui::contract::clipboard_items;
    use toolcrab_homebrew::ui::contract::homebrew_items;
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
                    "severity": format!("{:?}", item.severity),
                    "target": format!("{:?}", item.target),
                    "text": item.text,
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
    for (granted, needed) in [(true, true), (false, false), (false, true)] {
        items.push(json!({
            "accessibility": [granted, needed],
            "items": row(&accessibility_items(granted, needed)),
        }));
    }
    for copy in [None, Some(path)] {
        items.push(json!({ "config": copy.is_some(), "items": row(&config_items(copy)) }));
    }
    let mut all = Attention::default();
    all.set(ATTENTION_ORDER[0], homebrew_items(Some(3), false, true));
    all.set(ATTENTION_ORDER[1], clipboard_items(1, true));
    all.set(ATTENTION_ORDER[2], config_items(Some(path)));
    all.set(ATTENTION_ORDER[3], accessibility_items(false, true));
    items.push(json!({ "listing": listing(&all) }));
    check("ui_attention.jsonl", &lines(&items));
}

#[test]
fn the_sizes_the_app_hands_to_the_sections_stay() {
    use crate::features::expected_width;
    let width = |presentation| expected_width(presentation, None);
    let monitor =
        |presentation| expected_width(presentation, Some(toolcrab_monitor::ui::ISLAND_WIDTH));
    let mut items: Vec<Value> = [
        Presentation::Popover,
        Presentation::Island,
        Presentation::Window,
    ]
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
        "panel_width": tokens::PANEL_WIDTH,
        "content_width": crate::popover::CONTENT_WIDTH,
        "widget_panel_heights": (0..=3).map(toolcrab_ui::widget_panel_height).collect::<Vec<f32>>(),
    }));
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
    if toolcrab_platform::capabilities() == macos_capabilities() {
        check("ui_settings_pages.jsonl", &lines(&items));
        return;
    }
    // The file holds the macOS pages; elsewhere the rows of a missing function say so.
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/snapshots/ui_settings_pages.jsonl");
    let expected: Vec<Value> = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .map(|mut item: Value| {
            mark_unavailable(&mut item, toolcrab_platform::capabilities());
            item
        })
        .collect();
    assert_eq!(lines(&items), lines(&expected));
}

/// What macOS implements: every function.
fn macos_capabilities() -> toolcrab_platform::Capabilities {
    let mut all = toolcrab_platform::Capabilities::NONE;
    all.tray = true;
    all.pasteboard_watch = true;
    all.source_app = true;
    all.capture_hiding = true;
    all.synthetic_paste = true;
    all.global_hotkeys = true;
    all.media_keys = true;
    all.per_app_volume = true;
    all.color_pick = true;
    all.keep_awake = true;
    all.system_sample = true;
    all.processes = true;
    all.overlay_windows = true;
    all
}

/// The described page `item` as it reads with `capabilities`: the capture-mode and app-rules
/// rows of the Clipboard page say "not available" where their function is missing.
fn mark_unavailable(item: &mut Value, capabilities: toolcrab_platform::Capabilities) {
    let unavailable = json!({ "kind": "custom", "custom": "unavailable" });
    let Some(groups) = item["page"]["groups"].as_array_mut() else {
        return;
    };
    for row in groups
        .iter_mut()
        .filter_map(|group| group["rows"].as_array_mut())
        .flatten()
    {
        let control = &row["control"];
        let missing = (control["setting"] == "general.hide_from_capture"
            && !capabilities.capture_hiding)
            || (control["custom"] == "app-rules" && !capabilities.source_app);
        if missing {
            row["control"] = unavailable.clone();
        }
    }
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
