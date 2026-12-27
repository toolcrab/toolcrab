//! The app's own declared pages: General (the menu-bar panel's quick strip, theme, window
//! background, language, launch at login, the hotkey that opens it and, where the tray hides new
//! icons, a way to keep Toolcrab's visible), Island (its quick strip, the sections it shows, its
//! notices and its behaviour) and Selection (what happens by itself when text is selected, and
//! the buttons shown by it).

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, Div, SharedString, div};
use gpui_component::button::Button;
use gpui_component::{Disableable, Sizable, ThemeMode as Mode, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::{Settings, ThemeMode};
use toolcrab_island::IslandSettings;
use toolcrab_platform::{Capabilities, Capability};
use toolcrab_ui::host::read_section;
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, capped};
use toolcrab_ui::{Lucide, hotkeys, key, t};

use super::known_words;
use crate::quick::Place;
use crate::settings;

/// The capability quick item `id` needs in a session that offers `capabilities`: the first of
/// its feature's and its own that the session lacks, else its own, else its feature's.
fn quick_needs(id: &str, capabilities: &Capabilities) -> Option<Capability> {
    let feature = crate::features::uis().owner_of_quick(id).map(|ui| ui.id());
    crate::features::lacking_need(feature, id, capabilities)
        .or_else(|| crate::features::item_needs(id))
        .or_else(|| feature.and_then(crate::features::needs))
}

/// The checkboxes of the quick items for the strip at `place`, each shown where it can show;
/// a change applies at once.
fn quick_group(place: Place, title: Text, capabilities: &Capabilities) -> Group {
    let setting = match place {
        Place::Popover => "popover.quick",
        Place::Island => "island.quick",
    };
    Group::new()
        .title(title)
        .rows(crate::quick::items().into_iter().map(move |item| {
            let id = item.id;
            Row::new(
                Text::Key(item.title_key),
                Control::Checkbox {
                    setting,
                    read: Rc::new(move |cx| crate::quick::is_chosen(place, id, cx)),
                    write: Rc::new(move |on, cx| {
                        json!(known_words(
                            setting,
                            crate::quick::chosen_after(place, id, on, cx)
                        ))
                    }),
                },
            )
            .needs(quick_needs(id, capabilities))
        }))
}

/// The list of themes for `mode` (`general.theme_light` or `general.theme_dark`): "Default",
/// then each theme of that mode by its own name. A saved name no longer offered shows as
/// "Default", which is what is shown then.
fn theme_name_row(setting: &'static str, mode: Mode) -> Row {
    let offered = crate::theme::offered(mode);
    let options = std::iter::once((
        SharedString::default(),
        SharedString::from(t!("settings.general.theme.default")),
    ))
    .chain(offered.iter().map(|name| (name.clone(), name.clone())))
    .collect();
    Row::new(
        Text::SettingLabel(setting),
        Control::words(setting, options, move |cx| {
            let chosen = crate::theme::chosen_of(settings::get(cx), mode).trim();
            offered
                .iter()
                .find(|name| name.as_ref() == chosen)
                .cloned()
                .unwrap_or_default()
        }),
    )
    .description(Text::SettingDescription(setting))
}

/// Where the user's themes folder is, with a button that shows it in the file manager where this
/// OS shows files.
fn themes_folder_row() -> Row {
    let field = Control::custom("themes-folder", |options, _, cx| {
        let dir = crate::theme::themes_dir(cx);
        let dir_text = dir.as_ref().map_or_else(
            || t!("settings.general.themes_folder.unknown"),
            |dir| dir.display().to_string(),
        );
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(div().text_xs().child(dir_text))
            .when(toolcrab_platform::REVEALS_FILES, |column| {
                column.child(
                    capped(Button::new("reveal-themes"), options.layout())
                        .label(t!("settings.general.themes_folder.show"))
                        .small()
                        .disabled(dir.is_none())
                        .on_click(move |_, _, _| {
                            let Some(dir) = &dir else {
                                return;
                            };
                            // The user may have removed it while the app runs.
                            crate::theme::make_dir(dir);
                            if let Err(error) = toolcrab_platform::reveal_in_file_manager(dir) {
                                log::warn!("{error:#}");
                            }
                        }),
                )
            })
            .into_any_element()
    });
    Row::new(
        Text::Key(key!("settings.general.themes_folder.label")),
        field,
    )
    .description(Text::Key(key!(
        "settings.general.themes_folder.description"
    )))
}

/// Where the tray hides new icons: the button that opens the system settings page `url`, where
/// the user keeps the icon visible.
fn tray_icon_row(url: &'static str) -> Row {
    let button = Control::custom("tray-icon", move |options, _, _| {
        capped(Button::new("open-tray-icon-settings"), options.layout())
            .label(t!("settings.general.tray_icon.open"))
            .small()
            .on_click(move |_, _, _| {
                if let Err(error) = toolcrab_platform::open_url(url) {
                    log::warn!("{error:#}");
                }
            })
            .into_any_element()
    });
    Row::new(Text::Key(key!("settings.general.tray_icon.label")), button)
        .description(Text::Key(key!("settings.general.tray_icon.description")))
        .needs(Some(Capability::Tray))
}

/// Starting Toolcrab at login; the description says when the system switched it off or a
/// change failed.
fn launch_at_login_row() -> Row {
    Row::new(
        Text::SettingLabel("general.launch_at_login"),
        Control::switch("general.launch_at_login", crate::login_item::shown),
    )
    .description(crate::login_item::description())
    .needs(Some(Capability::LaunchAtLogin))
}

/// Every permission the features that are on need (`permissions::entries`), each with its
/// state or the button that asks for it; one that this OS does not ask for, or that nothing on
/// needs, is left out. After them the folders that the system refuses the launcher, while there are
/// any: whether one is allowed is not known without reading it.
fn permissions_row() -> Row {
    let list = Control::custom("permissions", |options, _, cx| {
        let entries: Vec<_> = crate::permissions::entries(cx)
            .into_iter()
            .filter(|entry| entry.shown())
            .collect();
        let folders = toolcrab_launcher::ui::contract::refused_folder_names(cx);
        if entries.is_empty() && folders.is_none() {
            return div()
                .debug_selector(|| "permissions-none".into())
                .text_xs()
                .child(t!("settings.permissions.none"))
                .into_any_element();
        }
        let mut list = v_flex().gap_2().w_full();
        for entry in entries {
            let need = entry.need;
            let control = match entry.state {
                toolcrab_platform::Permission::Missing { can_request } => capped(
                    Button::new(SharedString::from(format!("ask-{}", need.id()))),
                    options.layout(),
                )
                .label(permission_button(need, can_request))
                .small()
                .on_click(move |_, _, cx| need.request(cx))
                .into_any_element(),
                _ => div()
                    .text_xs()
                    .child(t!("settings.permissions.allowed"))
                    .into_any_element(),
            };
            let hint = (need == crate::permissions::Need::Accessibility)
                .then(|| toolcrab_ui::permission::accessibility_hint(cx))
                .flatten();
            let (name, why) = (permission_name(need), permission_why(need));
            list = list.child(permission_line(name, why, hint, control));
        }
        list.children(folders.map(|names| {
            let open = capped(Button::new("permissions-folders-open"), options.layout())
                .debug_selector(|| "permissions-folders-open".into())
                .label(t!("settings.permissions.open_settings"))
                .small()
                .on_click(|_, _, cx| toolcrab_launcher::ui::contract::open_folder_access(cx))
                .into_any_element();
            let name = t!("settings.permissions.folders");
            let why = t!("settings.permissions.folders_why", names = names);
            permission_line(name, why, None, open).debug_selector(|| "permissions-folders".into())
        }))
        .into_any_element()
    });
    Row::new(Text::Key(key!("settings.permissions.title")), list)
        .description(Text::Key(key!("settings.permissions.description")))
        .vertical()
}

fn permission_line(name: String, why: String, hint: Option<String>, control: AnyElement) -> Div {
    h_flex()
        .w_full()
        .gap_2()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .child(div().text_sm().child(name))
                .child(div().text_xs().child(why))
                .children(hint.map(|hint| div().text_xs().child(hint))),
        )
        .child(control)
}

fn permission_name(need: crate::permissions::Need) -> String {
    use crate::permissions::Need;
    match need {
        Need::Accessibility => t!("settings.permissions.accessibility"),
        Need::Microphone => t!("settings.permissions.microphone"),
        Need::LaunchAtLogin => t!("settings.permissions.launch_at_login"),
        Need::Notifications => t!("settings.permissions.notifications"),
    }
}

fn permission_why(need: crate::permissions::Need) -> String {
    use crate::permissions::Need;
    match need {
        Need::Accessibility => t!("settings.permissions.accessibility_why"),
        Need::Microphone => t!("settings.permissions.microphone_why"),
        Need::LaunchAtLogin => crate::login_item::description().text(),
        Need::Notifications => t!("settings.permissions.notifications_why"),
    }
}

/// "Allow" where the system can ask or Toolcrab can switch it on; else where the user does it.
fn permission_button(need: crate::permissions::Need, can_request: bool) -> String {
    use crate::permissions::Need;
    match (need, can_request) {
        (Need::LaunchAtLogin, true) => t!("settings.permissions.turn_on"),
        (Need::LaunchAtLogin, false) => t!("settings.permissions.open_login_items"),
        (_, true) => t!("settings.permissions.allow"),
        (_, false) => t!("settings.permissions.open_settings"),
    }
}

/// The General page; `tray_icon_settings` is the OS's page for keeping the tray icon visible
/// (`OsWords::tray_icon_settings`), which adds a row that opens it.
pub fn general_page(tray_icon_settings: Option<&'static str>) -> PageSpec {
    PageSpec {
        id: "general",
        label_key: key!("settings.pages.general"),
        icon: Lucide::Settings2,
        rank: 0,
        groups: Rc::new(move |settings, capabilities| {
            let open_hotkey = crate::tray::open_hotkey(settings);
            let shown_hotkey = match open_hotkey.trim() {
                "" => t!("settings.general.hotkey_none"),
                text => text.to_string(),
            };
            let theme_options = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
                .into_iter()
                .map(|mode| (theme_value(mode), theme_label(mode)))
                .collect();
            let language_options = crate::language::choices()
                .into_iter()
                .map(|(word, label)| (SharedString::from(word), SharedString::from(label)))
                .collect();
            vec![
                quick_group(
                    Place::Popover,
                    Text::SettingLabel("popover.quick"),
                    capabilities,
                ),
                Group::new()
                    .row(
                        Row::new(
                            Text::SettingLabel("theme"),
                            Control::Dropdown {
                                setting: "theme",
                                options: theme_options,
                                read: Rc::new(|cx| theme_value(settings::get(cx).theme)),
                                write: Rc::new(|value, _| {
                                    Some(json!(theme_value(theme_from_value(value)).as_ref()))
                                }),
                            },
                        )
                        .description(Text::SettingDescription("theme")),
                    )
                    .row(theme_name_row("general.theme_light", Mode::Light))
                    .row(theme_name_row("general.theme_dark", Mode::Dark))
                    .row(themes_folder_row())
                    .rows(super::backdrop_rows::rows())
                    .row(
                        Row::new(
                            Text::SettingLabel("general.language"),
                            Control::words("general.language", language_options, |cx| {
                                SharedString::from(crate::language::chosen(cx))
                            }),
                        )
                        .description(Text::Key(key!("settings.general.language.description"))),
                    ),
                Group::new()
                    .row(launch_at_login_row())
                    .row(
                        Row::new(
                            Text::SettingLabel("general.hotkey"),
                            hotkeys::field(crate::tray::OPEN, shown_hotkey, open_hotkey),
                        )
                        .description(hotkeys::description(key!(
                            "settings.general.hotkey_description"
                        )))
                        .needs(Some(Capability::GlobalHotkeys)),
                    )
                    .rows(tray_icon_settings.map(tray_icon_row)),
                Group::new().row(permissions_row()),
            ]
        }),
    }
}

fn island(settings: &Settings) -> IslandSettings {
    read_section(settings, toolcrab_island::ID).0
}

pub fn island_page() -> PageSpec {
    PageSpec {
        id: toolcrab_island::ID,
        label_key: key!("settings.pages.island"),
        icon: Lucide::PanelsTopLeft,
        rank: 50,
        groups: Rc::new(|settings, capabilities| {
            island_groups(
                settings,
                capabilities,
                crate::island::closed_shape_is_strip(),
            )
        }),
    }
}

/// The Selection page, right after Clipboard: what happens by itself when text is selected
/// (`toolcrab_clipboard::ui::contract::selection_groups`, while Read aloud's selection action is
/// `read_aloud_ready` or not, or Read aloud is not offered here, with its one permission row
/// while a quick action is chosen or the buttons are on), then the buttons by the selection
/// (`pill_group`) and, while they are on, the text actions shown as buttons (`pinned_group`).
/// Every row needs the selection-copy capability, so the page is not listed where the system
/// cannot read selections.
pub fn selection_page(read_aloud_ready: bool) -> PageSpec {
    PageSpec {
        id: toolcrab_clipboard::SELECTION,
        label_key: key!("settings.pages.selection"),
        icon: Lucide::TextCursor,
        rank: 35,
        groups: Rc::new(move |settings, capabilities| {
            let read_aloud = if capabilities.offers(crate::features::needs(toolcrab_read_aloud::ID))
            {
                crate::pill::read_aloud_readiness(settings, read_aloud_ready)
            } else {
                toolcrab_clipboard::Readiness::Absent
            };
            let buttons = crate::pill::settings::read_from(settings).buttons;
            let mut groups =
                toolcrab_clipboard::ui::contract::selection_groups(settings, read_aloud, buttons);
            groups.push(pill_group(settings));
            if buttons {
                groups.extend(pinned_group());
            }
            groups
        }),
    }
}

/// A checkbox per registered selection action of a service with more than one, by rank: it
/// is a button in the pill (`[selection] pinned`, read and changed by the pill's own rule);
/// none when no service has more than one.
fn pinned_group() -> Option<Group> {
    use crate::pill::settings::{pin, pinned, read, service};
    const SETTING: &str = "selection.pinned";
    let actions = crate::features::uis().selection_actions();
    let rows: Vec<Row> = actions
        .iter()
        .filter_map(|action| {
            let id = action.id;
            let group: Vec<&'static str> = actions
                .iter()
                .map(|other| other.id)
                .filter(|other| service(other) == service(id))
                .collect();
            if group.len() < 2 {
                return None;
            }
            let read_group = group.clone();
            Some(
                Row::new(
                    Text::Key(action.title_key),
                    Control::Checkbox {
                        setting: SETTING,
                        read: Rc::new(move |cx| {
                            pinned(&read_group, &read(cx).pinned).contains(&id)
                        }),
                        write: Rc::new(move |on, cx| {
                            json!(known_words(SETTING, pin(&group, &read(cx).pinned, id, on)))
                        }),
                    },
                )
                .needs(Some(Capability::SelectionCopy)),
            )
        })
        .collect();
    (!rows.is_empty()).then(|| Group::new().title(Text::SettingLabel(SETTING)).rows(rows))
}

/// The pill's switch and, while it is on, its size.
fn pill_group(settings: &Settings) -> Group {
    use crate::pill::settings::{ButtonSize, read, read_from};
    let row = |name, control| {
        Row::new(Text::SettingLabel(name), control).needs(Some(Capability::SelectionCopy))
    };
    let group = Group::new().row(
        row(
            "selection.buttons",
            Control::switch("selection.buttons", |cx| read(cx).buttons),
        )
        .description(Text::SettingDescription("selection.buttons")),
    );
    if !read_from(settings).buttons {
        return group;
    }
    let options = ButtonSize::ALL
        .into_iter()
        .map(|size| (size.as_config().into(), t!(size.label_key()).into()))
        .collect();
    group.row(row(
        "selection.button_size",
        Control::words("selection.button_size", options, |cx| {
            read(cx).button_size.as_config().into()
        }),
    ))
}

/// The groups of the Island page; `strip`: the closed island is a thin strip on this screen.
pub(super) fn island_groups(
    settings: &Settings,
    capabilities: &Capabilities,
    strip: bool,
) -> Vec<Group> {
    let now = island(settings);
    let mut hover = Group::new().row(
        Row::new(
            Text::SettingLabel("island.open_on_hover"),
            Control::switch("island.open_on_hover", |cx| {
                crate::island::island_settings(cx).open_on_hover
            }),
        )
        .description(Text::Key(key!("settings.island.open_on_hover_description"))),
    );
    if now.open_on_hover {
        // Only the keys that work here; every one in tests, so golden files agree on all systems.
        let choices = if cfg!(test) {
            toolcrab_island::HOVER_MODIFIER_CHOICES.to_vec()
        } else {
            toolcrab_island::readable_hover_modifier_choices()
        };
        let keys = choices
            .iter()
            .map(|(value, _)| {
                (
                    SharedString::from(*value),
                    SharedString::from(hover_modifier_label(value)),
                )
            })
            .collect();
        hover = hover
            .row(
                Row::new(
                    Text::SettingLabel("island.open_delay_ms"),
                    Control::integers(
                        "island.open_delay_ms",
                        toolcrab_island::service::tuning::OPEN_DELAY_CHOICES,
                        now.open_delay_ms,
                        delay_label,
                    ),
                )
                .description(Text::Key(key!("settings.island.open_delay_description"))),
            )
            .row(
                Row::new(
                    Text::SettingLabel("island.hover_modifier"),
                    Control::words("island.hover_modifier", keys, move |cx| {
                        let value = crate::island::island_settings(cx).hover_modifier;
                        let known = choices.iter().any(|(choice, _)| *choice == value);
                        SharedString::from(if known { value } else { "none".into() })
                    }),
                )
                .description(Text::Key(key!(
                    "settings.island.hover_modifier_description"
                )))
                .needs(Some(Capability::GlobalPointer)),
            );
    }
    let hotkey = match now.hotkey.trim() {
        "" => t!("settings.island.hotkey_none"),
        text => text.to_string(),
    };
    let hover = hover.row(
        Row::new(
            Text::SettingLabel("island.hotkey"),
            hotkeys::field(toolcrab_island::ID, hotkey, now.hotkey.clone()),
        )
        .description(hotkeys::description(key!(
            "settings.island.hotkey_description"
        )))
        .needs(Some(Capability::GlobalHotkeys)),
    );
    let shown = Group::new()
        .title(Text::SettingLabel("island.sections"))
        .rows(
            crate::popover::sections()
                .into_iter()
                .map(|(id, title_key)| {
                    Row::new(
                        Text::Key(title_key),
                        Control::Switch {
                            setting: "island.sections",
                            read: Rc::new(move |cx| crate::island::shows_section(id, cx)),
                            write: Rc::new(move |on, cx| {
                                json!(known_words(
                                    "island.sections",
                                    crate::island::sections_after(id, on, cx)
                                ))
                            }),
                        },
                    )
                    .description(Text::Key(key!("settings.island.sections_description")))
                    .needs(crate::features::needs(id))
                }),
        );
    // `feature`: the one whose notices the switch lets through (none: any).
    let closed_switch = |name: &'static str,
                         read: fn(&IslandSettings) -> bool,
                         description,
                         feature: Option<&str>| {
        Row::new(
            Text::SettingLabel(name),
            Control::switch(name, move |cx| read(&crate::island::island_settings(cx))),
        )
        .description(Text::Key(description))
        .needs(feature.and_then(crate::features::needs))
    };
    let mut closed = Group::new()
        .title(Text::Key(key!("settings.island.closed")))
        .row(closed_switch(
            "island.notify_copy",
            |settings| settings.notify_copy,
            key!("settings.island.notify_copy_description"),
            Some("clipboard"),
        ))
        .row(closed_switch(
            "island.notify_volume",
            |settings| settings.notify_volume,
            key!("settings.island.notify_volume_description"),
            Some("audio"),
        ))
        .row(closed_switch(
            "island.show_activities",
            |settings| settings.show_activities,
            key!("settings.island.show_activities_description"),
            None,
        ))
        .row(
            Row::new(
                Text::SettingLabel("island.activities_in"),
                Control::words(
                    "island.activities_in",
                    toolcrab_island::ACTIVITIES_IN_CHOICES
                        .into_iter()
                        .map(|word| (SharedString::from(word), activities_in_label(word).into()))
                        .collect(),
                    |cx| {
                        let island = crate::island::island_settings(cx).activities_in_island();
                        SharedString::from(if island { "island" } else { "tray" })
                    },
                ),
            )
            .description(Text::Key(key!("settings.island.activities_in_description"))),
        )
        .row(closed_switch(
            "island.tray_attention",
            |settings| settings.tray_attention,
            key!("settings.island.tray_attention_description"),
            None,
        ))
        .row(closed_switch(
            "island.pulse_for_attention",
            |settings| settings.pulse_for_attention,
            key!("settings.island.pulse_for_attention_description"),
            None,
        ));
    if strip {
        closed = closed.row(
            Row::new(
                Text::SettingLabel("island.strip_thickness"),
                Control::integers(
                    "island.strip_thickness",
                    toolcrab_island::service::tuning::STRIP_THICKNESS_CHOICES,
                    now.strip_thickness,
                    points_label,
                ),
            )
            .description(Text::Key(key!(
                "settings.island.strip_thickness_description"
            ))),
        );
    }
    let mut behaviour = Group::new().row(
        Row::new(
            Text::SettingLabel("island.close_on_leave"),
            Control::switch("island.close_on_leave", |cx| {
                crate::island::island_settings(cx).close_on_leave
            }),
        )
        .description(Text::Key(key!(
            "settings.island.close_on_leave_description"
        )))
        .needs(Some(Capability::GlobalPointer)),
    );
    if now.closes_on_leave(capabilities) {
        behaviour = behaviour.row(
            Row::new(
                Text::SettingLabel("island.close_delay_ms"),
                Control::integers(
                    "island.close_delay_ms",
                    toolcrab_island::service::tuning::CLOSE_DELAY_CHOICES,
                    now.close_delay_ms,
                    delay_label,
                ),
            )
            .description(Text::Key(key!("settings.island.close_delay_description"))),
        );
    }
    vec![
        quick_group(
            Place::Island,
            Text::SettingLabel("island.quick"),
            capabilities,
        ),
        shown,
        closed,
        behaviour,
        hover,
    ]
}

/// "0.3 s", "1 s", "2 s" for a delay in milliseconds.
pub(super) fn delay_label(ms: i64) -> SharedString {
    t!("settings.island.delay", seconds = ms as f64 / 1000.0).into()
}

/// "2 pt", "3 pt" for a thickness in points.
pub(super) fn points_label(points: i64) -> SharedString {
    t!("settings.island.points", points = points).into()
}

/// The label of `[island] hover_modifier` word `word` (one of `HOVER_MODIFIER_CHOICES`).
pub(super) fn hover_modifier_label(word: &str) -> String {
    match word {
        "option" => t!("settings.island.hover_modifier.option"),
        "control" => t!("settings.island.hover_modifier.control"),
        "command" => t!("settings.island.hover_modifier.command"),
        "shift" => t!("settings.island.hover_modifier.shift"),
        "fn" => t!("settings.island.hover_modifier.fn"),
        _ => t!("settings.island.hover_modifier.none"),
    }
}

/// The label of `[island] activities_in` word `word` (one of `ACTIVITIES_IN_CHOICES`).
fn activities_in_label(word: &str) -> String {
    match word {
        "island" => t!("settings.island.activities_in.island"),
        _ => t!("settings.island.activities_in.tray"),
    }
}

/// Dropdown value of a theme mode; matches the word in the config file.
pub(super) fn theme_value(mode: ThemeMode) -> SharedString {
    match mode {
        ThemeMode::System => "system".into(),
        ThemeMode::Light => "light".into(),
        ThemeMode::Dark => "dark".into(),
    }
}

pub(super) fn theme_label(mode: ThemeMode) -> SharedString {
    match mode {
        ThemeMode::System => t!("settings.general.theme.system").into(),
        ThemeMode::Light => t!("settings.general.theme.light").into(),
        ThemeMode::Dark => t!("settings.general.theme.dark").into(),
    }
}

pub(super) fn theme_from_value(value: &str) -> ThemeMode {
    match value {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => ThemeMode::System,
    }
}
