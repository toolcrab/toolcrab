//! The settings pages of the main window's Settings mode: gpui-component's `Settings` with
//! one `SettingPage` per page, made of setting rows.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;

use gpui::prelude::*;
use gpui::{App, Axis, ObjectFit, Pixels, PromptLevel, SharedString, Window, div, img, px};
use gpui_component::button::Button;
use gpui_component::clipboard::Clipboard;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::setting::{
    SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use serde_json::{Value, json};
use toolcrab_core::ThemeMode;
use toolcrab_core::setting::{self, Kind, Place, SettingSpec};

use toolcrab_audio::SortMode;
use toolcrab_audio::service::{Denial, NEVER_CONTROLLED};
use toolcrab_clipboard::service::{AppRule, PasswordMode};
use toolcrab_clipboard::ui::apps_logic::{
    add_choices, added_rule, confirm_buttons, confirm_text, confirm_title, empty_rules_text,
    needs_confirm, no_apps_text, rule_choices, rule_label,
};
use toolcrab_clipboard::ui::secret_logic::{password_mode_choices, password_mode_texts};
use toolcrab_clipboard::{ClipboardHandle, ClipboardSettings};
use toolcrab_ui::{Lucide, icon_button, t, tokens};

use crate::capture::{self, CaptureMode};
use crate::{AudioUi, ClipboardUi, Features, settings};

/// Content width at or below which every row is stacked; mirrors gpui-component's private
/// `STACKED_LAYOUT_MAX_WIDTH`, which it does not expose.
const STACKED_MAX_W: Pixels = px(480.);

/// Widest control in a horizontal row: past [`STACKED_MAX_W`] the row is at least 448 px
/// (page padding 2 × 16), the title column may take 60 % of it, the gap is 12 px.
const FIELD_MAX_W: Pixels = px(167.);

/// The row layout gpui-component picks for a settings page `content_width` wide.
fn row_layout(content_width: Pixels) -> Axis {
    if content_width <= STACKED_MAX_W {
        Axis::Vertical
    } else {
        Axis::Horizontal
    }
}

/// Caps a control at [`FIELD_MAX_W`] in a horizontal row; a stacked row keeps its full width.
fn capped<E: Styled>(element: E, layout: Axis) -> E {
    match layout {
        Axis::Horizontal => element.max_w(FIELD_MAX_W),
        Axis::Vertical => element,
    }
}

/// The label of registry setting `name` (`section.key`, or `theme`) in the user's language.
/// Its English is the registry's label, which `settings.list` prints; a test keeps them equal.
pub fn setting_label(name: &str) -> String {
    t!(&format!("settings.specs.{name}.label"))
}

/// The registry description of setting `name` in the user's language (only for settings
/// whose description the window shows).
pub fn setting_description(name: &str) -> String {
    t!(&format!("settings.specs.{name}.description"))
}

/// "Takes effect …" for setting `name` whose change does not apply at once, in the user's
/// language; its English is built from the registry's `restart`.
pub fn setting_restart(name: &str) -> String {
    t!(&format!("settings.specs.{name}.restart"))
}

/// The settings pages, in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Modules,
    Agents,
    Clipboard,
    Audio,
    Island,
    Color,
    Monitor,
    Timer,
    Processes,
    Homebrew,
}

impl SettingsPage {
    /// Every page, in sidebar order.
    pub const ALL: [SettingsPage; 11] = [
        SettingsPage::General,
        SettingsPage::Modules,
        SettingsPage::Agents,
        SettingsPage::Clipboard,
        SettingsPage::Audio,
        SettingsPage::Island,
        SettingsPage::Color,
        SettingsPage::Monitor,
        SettingsPage::Timer,
        SettingsPage::Processes,
        SettingsPage::Homebrew,
    ];

    /// Position in the sidebar.
    fn index(self) -> usize {
        Self::ALL.iter().position(|page| *page == self).unwrap_or(0)
    }

    /// The page's word for commands (`window.open --page island`): the feature id of a
    /// feature's page.
    pub fn id(self) -> &'static str {
        match self {
            SettingsPage::General => "general",
            SettingsPage::Modules => "modules",
            SettingsPage::Agents => "agents",
            SettingsPage::Clipboard => "clipboard",
            SettingsPage::Audio => "audio",
            SettingsPage::Island => "island",
            SettingsPage::Color => "color",
            SettingsPage::Monitor => "monitor",
            SettingsPage::Timer => "timer",
            SettingsPage::Processes => "processes",
            SettingsPage::Homebrew => "homebrew",
        }
    }

    /// The page's name in the sidebar, in the user's language.
    pub fn label(self) -> String {
        match self {
            SettingsPage::General => t!("settings.pages.general"),
            SettingsPage::Modules => t!("settings.pages.modules"),
            SettingsPage::Agents => t!("settings.pages.agents"),
            SettingsPage::Clipboard => t!("settings.pages.clipboard"),
            SettingsPage::Audio => t!("settings.pages.audio"),
            SettingsPage::Island => t!("settings.pages.island"),
            SettingsPage::Color => t!("settings.pages.color"),
            SettingsPage::Monitor => t!("settings.pages.monitor"),
            SettingsPage::Timer => t!("settings.pages.timer"),
            SettingsPage::Processes => t!("settings.pages.processes"),
            SettingsPage::Homebrew => t!("settings.pages.homebrew"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            SettingsPage::General => Lucide::Settings2,
            SettingsPage::Modules => Lucide::LayoutDashboard,
            SettingsPage::Agents => Lucide::Bot,
            SettingsPage::Clipboard => Lucide::Clipboard,
            SettingsPage::Audio => Lucide::Volume2,
            SettingsPage::Island => Lucide::PanelsTopLeft,
            SettingsPage::Color => Lucide::Pipette,
            SettingsPage::Monitor => Lucide::Gauge,
            SettingsPage::Timer => Lucide::Timer,
            SettingsPage::Processes => Lucide::Cpu,
            SettingsPage::Homebrew => Lucide::Package,
        }
        .into()
    }

    fn build(self, layout: Axis, cx: &App) -> SettingPage {
        match self {
            SettingsPage::General => general_page(layout),
            SettingsPage::Modules => modules_page(cx),
            SettingsPage::Agents => agents_page(cx),
            SettingsPage::Clipboard => clipboard_page(layout, cx),
            SettingsPage::Audio => audio_page(),
            SettingsPage::Island => island_page(layout, cx),
            SettingsPage::Color => color_page(layout),
            SettingsPage::Monitor => monitor_page(),
            SettingsPage::Timer => timer_page(layout),
            SettingsPage::Processes => processes_page(),
            SettingsPage::Homebrew => homebrew_page(layout),
        }
    }
}

/// The settings page of feature `id`; `None` for a feature without one.
pub fn page_for_feature(id: &str) -> Option<SettingsPage> {
    match id {
        "clipboard" => Some(SettingsPage::Clipboard),
        "audio" => Some(SettingsPage::Audio),
        "island" => Some(SettingsPage::Island),
        "color" => Some(SettingsPage::Color),
        "monitor" => Some(SettingsPage::Monitor),
        "timer" => Some(SettingsPage::Timer),
        "processes" => Some(SettingsPage::Processes),
        "homebrew" => Some(SettingsPage::Homebrew),
        _ => None,
    }
}

/// Every settings page, opening on `page`, for a page area `content_width` wide (the element's
/// width minus its sidebar). gpui-component keeps the selected page in state keyed by `id`, so a
/// new `id` is how a shown element jumps to another page. The page on show is written to `shown`
/// whenever it is drawn, as the element tells nobody about a click.
pub fn settings(
    id: impl Into<SharedString>,
    page: SettingsPage,
    shown: Rc<Cell<SettingsPage>>,
    content_width: Pixels,
    cx: &App,
) -> Settings {
    let layout = row_layout(content_width);
    Settings::new(id.into())
        .default_selected_index(SelectIndex {
            page_ix: page.index(),
            group_ix: None,
        })
        .pages(SettingsPage::ALL.into_iter().map(|which| {
            let shown = shown.clone();
            which
                .build(layout, cx)
                .icon(which.icon())
                .title_suffix(move |_, _| {
                    shown.set(which);
                    div()
                })
        }))
}

/// One checkbox per quick-strip item for `place`; a change applies at once.
fn quick_group(place: crate::quick::Place, title: String) -> SettingGroup {
    SettingGroup::new()
        .title(title)
        .items(crate::quick::ITEMS.iter().map(move |(id, _)| {
            let id: &'static str = id;
            let label = crate::quick::item_label(id).unwrap_or_default();
            let field = SettingField::checkbox(
                move |cx| crate::quick::is_chosen(place, id, cx),
                move |on, cx| {
                    let list = crate::quick::chosen_after(place, id, on, cx);
                    let name = crate::quick::setting(place).name();
                    store(&name, json!(known_words(&name, list)), cx);
                },
            );
            SettingItem::new(label, field)
        }))
}

fn general_page(layout: Axis) -> SettingPage {
    let theme_options = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
        .into_iter()
        .map(|mode| (theme_value(mode), theme_label(mode)))
        .collect();
    let theme_field = capped(
        SettingField::dropdown(
            theme_options,
            |cx| theme_value(settings::get(cx).theme),
            |value, cx| {
                let word = theme_value(theme_from_value(&value));
                store("theme", json!(word.as_ref()), cx);
            },
        ),
        layout,
    );
    let language_options = crate::language::choices()
        .into_iter()
        .map(|(word, label)| (SharedString::from(word), SharedString::from(label)))
        .collect();
    let language_field = capped(
        SettingField::dropdown(
            language_options,
            |cx| SharedString::from(crate::language::chosen(cx)),
            |value, cx| store("general.language", json!(value.as_ref()), cx),
        ),
        layout,
    );
    SettingPage::new(SettingsPage::General.label())
        .group(quick_group(
            crate::quick::Place::Popover,
            setting_label("popover.quick"),
        ))
        .group(
            SettingGroup::new()
                .item(
                    SettingItem::new(setting_label("theme"), theme_field)
                        .description(setting_description("theme")),
                )
                .item(
                    SettingItem::new(setting_label("general.language"), language_field)
                        .description(t!("settings.general.language.description")),
                ),
        )
}

/// One switch per feature; turning it on or off takes effect at once.
fn modules_page(cx: &App) -> SettingPage {
    let items = cx
        .global::<Features>()
        .0
        .features()
        .into_iter()
        .map(|feature| {
            let id = feature.id;
            let field = SettingField::switch(
                move |cx| cx.global::<Features>().0.is_running(id),
                move |enabled, cx| crate::toggle_feature(id, enabled, cx),
            );
            SettingItem::new(t!(&format!("features.{}.name", feature.id)), field)
                .description(t!(&format!("features.{}.description", feature.id)))
        });
    SettingPage::new(SettingsPage::Modules.label()).group(SettingGroup::new().items(items))
}

/// The `[clipboard]` settings: paste on choose (a switch) and the rest read-only, which are edited in `config.toml`.
fn clipboard_page(layout: Axis, cx: &App) -> SettingPage {
    let hotkey = match settings::get(cx).section::<ClipboardSettings>("clipboard") {
        Ok(section) if section.hotkey.trim().is_empty() => t!("settings.clipboard.hotkey_none"),
        Ok(section) => section.hotkey,
        Err(_) => t!("settings.clipboard.hotkey_invalid"),
    };
    let hotkey_field = SettingField::render(move |_, _, _| div().text_sm().child(hotkey.clone()));
    let path = settings::config_path(cx);
    let path_text = path.as_ref().map_or_else(
        || t!("settings.clipboard.config_unknown"),
        |path| path.display().to_string(),
    );
    let file_field = SettingField::render(move |options, _, _| {
        let path = path.clone();
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(div().text_xs().child(path_text.clone()))
            .child(
                capped(Button::new("reveal-config"), options.layout())
                    .label(t!("settings.clipboard.reveal_config"))
                    .small()
                    .disabled(path.is_none())
                    .on_click(move |_, _, _| {
                        if let Some(path) = &path
                            && let Err(error) = toolcrab_platform::reveal_in_file_manager(path)
                        {
                            eprintln!("toolcrab: {error:#}");
                        }
                    }),
            )
    });
    let paste_field = SettingField::switch(
        |cx| crate::clipboard_settings(cx).paste_on_select,
        |on, cx| store("clipboard.paste_on_select", json!(on), cx),
    );
    let access_field = SettingField::render(|options, _, _| {
        if toolcrab_platform::accessibility_granted() {
            return div()
                .text_xs()
                .child(t!("settings.clipboard.accessibility_allowed"))
                .into_any_element();
        }
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(
                div()
                    .text_xs()
                    .child(t!("settings.clipboard.accessibility_why")),
            )
            .child(
                capped(Button::new("allow-accessibility"), options.layout())
                    .label(t!("settings.clipboard.allow_accessibility"))
                    .small()
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "settings.clipboard.allow_accessibility_tooltip"
                    )))
                    .on_click(|_, _, _| {
                        toolcrab_platform::request_accessibility();
                    }),
            )
            .into_any_element()
    });
    let mode = crate::clipboard_settings(cx).password_mode();
    let mode_options = password_mode_choices()
        .into_iter()
        .map(|(mode, label, _)| {
            (
                SharedString::from(mode.as_config()),
                SharedString::from(label),
            )
        })
        .collect();
    let mode_field = capped(
        SettingField::dropdown(
            mode_options,
            |cx| SharedString::from(crate::clipboard_settings(cx).password_mode().as_config()),
            |value, cx| store("clipboard.passwords", json!(value.as_ref()), cx),
        ),
        layout,
    );
    let mut passwords = SettingGroup::new()
        .title(t!("settings.clipboard.passwords_group"))
        .item(
            SettingItem::new(setting_label("clipboard.passwords"), mode_field)
                .description(password_mode_texts(mode).1),
        );
    if mode != PasswordMode::Off {
        let signal_field = SettingField::switch(
            |cx| crate::clipboard_settings(cx).password_signal,
            |on, cx| store("clipboard.password_signal", json!(on), cx),
        );
        passwords = passwords.item(
            SettingItem::new(setting_label("clipboard.password_signal"), signal_field)
                .description(t!("settings.clipboard.password_signal_description")),
        );
    }
    let capture_options = CaptureMode::ALL
        .into_iter()
        .map(|mode| {
            (
                SharedString::from(mode.as_config()),
                SharedString::from(mode.label()),
            )
        })
        .collect();
    let capture_field = capped(
        SettingField::dropdown(
            capture_options,
            |cx| SharedString::from(capture::mode(cx).as_config()),
            |value, cx| store("general.hide_from_capture", json!(value.as_ref()), cx),
        ),
        layout,
    );
    let privacy_field = SettingField::switch(
        |cx| crate::clipboard_settings(cx).privacy,
        |on, cx| store("clipboard.privacy", json!(on), cx),
    );
    SettingPage::new(SettingsPage::Clipboard.label())
        .group(passwords)
        .group(
            SettingGroup::new()
                .item(
                    SettingItem::new(setting_label("general.hide_from_capture"), capture_field)
                        .description(t!("settings.clipboard.capture_description")),
                )
                .item(
                    SettingItem::new(setting_label("clipboard.privacy"), privacy_field)
                        .description(t!("settings.clipboard.privacy_description")),
                ),
        )
        .group(
            SettingGroup::new().item(
                SettingItem::new(
                    setting_label("clipboard.apps"),
                    SettingField::render(|_, _, cx| rules_list(cx)),
                )
                .layout(gpui::Axis::Vertical)
                .description(t!("settings.clipboard.apps_description")),
            ),
        )
        .group(
            SettingGroup::new()
                .item(
                    SettingItem::new(setting_label("clipboard.paste_on_select"), paste_field)
                        .description(t!("settings.clipboard.paste_description")),
                )
                .item(SettingItem::new(
                    t!("settings.clipboard.permission"),
                    access_field,
                ))
                .item(
                    SettingItem::new(setting_label("clipboard.hotkey"), hotkey_field)
                        .description(t!("settings.clipboard.hotkey_description")),
                )
                .item(
                    SettingItem::new(t!("settings.clipboard.config_file"), file_field)
                        .description(t!("settings.clipboard.config_file_description")),
                ),
        )
}

/// The apps with a rule (icon, name, bundle id, the rule's select, a remove button) and
/// "Add app…".
fn rules_list(cx: &App) -> impl IntoElement + use<> {
    let model = cx.global::<ClipboardUi>().0.clone();
    let handle = model.read(cx).handle().clone();
    let rules = handle.app_rules();
    let muted = cx.theme().muted_foreground;
    let rows: Vec<_> = rules
        .iter()
        .map(|(app, rule)| {
            let rule = *rule;
            let look = model.read(cx).app_look(app);
            let icon = match look.icon {
                Some(icon) => img(icon)
                    .size(px(tokens::APP_ICON))
                    .flex_none()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div()
                    .size(px(tokens::APP_ICON))
                    .flex_none()
                    .into_any_element(),
            };
            let remove = handle.clone();
            let removed = app.clone();
            let choose = handle.clone();
            let (chosen_app, chosen_name) = (app.clone(), look.name.to_string());
            let select = Button::new(SharedString::from(format!("rule-select-{app}")))
                .label(rule_label(rule))
                .small()
                .dropdown_menu(move |menu, _, _| {
                    rule_choices()
                        .into_iter()
                        .fold(menu, |menu, (choice, label)| {
                            let (handle, app, name) =
                                (choose.clone(), chosen_app.clone(), chosen_name.clone());
                            menu.item(PopupMenuItem::new(label).checked(choice == rule).on_click(
                                move |_, window, cx| {
                                    set_rule(&handle, &app, &name, choice, window, cx)
                                },
                            ))
                        })
                });
            h_flex()
                .gap_2()
                .items_center()
                .child(icon)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(look.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .child(app.clone()),
                        ),
                )
                .child(select)
                .child(
                    icon_button(
                        SharedString::from(format!("never-remove-{app}")),
                        gpui_component::IconName::Close,
                        remove_rule_tooltip(&look.name),
                    )
                    .on_click(move |_, _, _| remove.set_app_rule(&removed, None)),
                )
        })
        .collect();
    let add = handle.clone();
    let add_button = Button::new("clipboard-add-app")
        .label(t!("settings.clipboard.add_app"))
        .small()
        .dropdown_menu(move |menu, _, _| {
            let running = toolcrab_platform::running_apps()
                .into_iter()
                .filter_map(|app| Some((app.bundle_id?, app.name)))
                .collect();
            let choices = add_choices(running, &add.app_rules());
            if choices.is_empty() {
                return menu.item(PopupMenuItem::new(no_apps_text()).disabled(true));
            }
            let menu = menu.max_h(px(320.0)).scrollable(true);
            choices.into_iter().fold(menu, |menu, (app, name)| {
                let handle = add.clone();
                menu.item(
                    PopupMenuItem::new(name.clone()).on_click(move |_, window, cx| {
                        set_rule(&handle, &app, &name, added_rule(&app), window, cx)
                    }),
                )
            })
        });
    v_flex()
        .w_full()
        .gap_2()
        .when(rows.is_empty(), |this| {
            this.child(div().text_sm().text_color(muted).child(empty_rules_text()))
        })
        .children(rows)
        .child(h_flex().child(add_button))
}

/// Gives `app` the rule `rule`; "Never save" for a protected app is confirmed first.
fn set_rule(
    handle: &ClipboardHandle,
    app: &str,
    name: &str,
    rule: AppRule,
    window: &mut Window,
    cx: &mut App,
) {
    if !needs_confirm(app, rule) {
        handle.set_app_rule(app, Some(rule));
        return;
    }
    let buttons = confirm_buttons();
    let answers = [buttons[1].as_str(), buttons[0].as_str()];
    let answer = window.prompt(
        PromptLevel::Warning,
        &confirm_title(name),
        Some(&confirm_text(name)),
        &answers,
        cx,
    );
    let (handle, app) = (handle.clone(), app.to_string());
    cx.spawn(async move |_| {
        if answer.await == Ok(0) {
            handle.set_app_rule(&app, Some(AppRule::Never));
        }
    })
    .detach();
}

/// The apps whose volume Toolcrab never changes, and a reset of every remembered volume.
fn audio_page() -> SettingPage {
    let never: Vec<String> = NEVER_CONTROLLED
        .iter()
        .map(|(bundle_id, denial)| never_line(bundle_id, *denial))
        .collect();
    let never_field = SettingField::render(move |options, _, _| {
        capped(v_flex(), options.layout())
            .gap_1()
            .text_xs()
            .children(never.iter().map(|line| div().child(line.clone())))
    });
    let reset_field = SettingField::render(|options, _, cx| {
        let running = cx.global::<Features>().0.is_running("audio");
        let saved = cx.global::<AudioUi>().0.read(cx).handle().saved_count();
        capped(Button::new("reset-volumes"), options.layout())
            .label(reset_label(saved))
            .small()
            .disabled(!running || saved == 0)
            .tooltip(toolcrab_ui::tooltip::text(t!(
                "settings.audio.reset_volumes_tooltip"
            )))
            .on_click(|_, window, cx| {
                let handle = cx.global::<AudioUi>().0.read(cx).handle().clone();
                if let Err(error) = handle.reset(None) {
                    eprintln!("toolcrab: {error}");
                }
                window.refresh();
            })
    });
    let sort_field = SettingField::switch(
        |cx| cx.global::<AudioUi>().0.read(cx).sort_mode() == SortMode::ActiveFirst,
        |on, cx| {
            let mode = if on {
                SortMode::ActiveFirst
            } else {
                SortMode::Fixed
            };
            store("audio.sort", json!(mode.as_config()), cx);
        },
    );
    let order_field = SettingField::render(|options, _, cx| {
        let manual = !crate::audio_settings(cx).order.is_empty();
        capped(Button::new("reset-mixer-order"), options.layout())
            .label(t!("settings.audio.reset_order"))
            .small()
            .disabled(!manual)
            .on_click(|_, window, cx| {
                store("audio.order", json!([]), cx);
                window.refresh();
            })
    });
    SettingPage::new(SettingsPage::Audio.label()).group(
        SettingGroup::new()
            .item(
                SettingItem::new(setting_label("audio.sort"), sort_field)
                    .description(t!("settings.audio.sort_description")),
            )
            .item(
                SettingItem::new(setting_label("audio.order"), order_field)
                    .description(t!("settings.audio.order_description")),
            )
            .item(
                SettingItem::new(setting_label("audio.volumes"), reset_field)
                    .description(t!("settings.audio.volumes_description")),
            )
            .item(
                SettingItem::new(t!("settings.audio.never"), never_field)
                    .description(t!("settings.audio.never_description")),
            ),
    )
}

/// The `[island]` settings: open on hover (a switch) and the hotkey (read-only).
fn island_page(layout: Axis, cx: &App) -> SettingPage {
    let hover_field = SettingField::switch(
        |cx| crate::island::island_settings(cx).open_on_hover,
        |on, cx| store("island.open_on_hover", json!(on), cx),
    );
    let mut hover_group = SettingGroup::new().item(
        SettingItem::new(setting_label("island.open_on_hover"), hover_field)
            .description(t!("settings.island.open_on_hover_description")),
    );
    if crate::island::island_settings(cx).open_on_hover {
        let options = toolcrab_island::service::tuning::OPEN_DELAY_CHOICES
            .into_iter()
            .map(|ms| (SharedString::from(ms.to_string()), delay_label(ms)))
            .collect();
        let delay_field = capped(
            SettingField::dropdown(
                options,
                |cx| {
                    SharedString::from(crate::island::island_settings(cx).open_delay_ms.to_string())
                },
                |value, cx| {
                    if let Ok(ms) = value.parse::<i64>() {
                        store("island.open_delay_ms", json!(ms), cx);
                    }
                },
            ),
            layout,
        );
        let options = toolcrab_island::HOVER_MODIFIER_CHOICES
            .into_iter()
            .map(|(value, _)| {
                (
                    SharedString::from(value),
                    SharedString::from(hover_modifier_label(value)),
                )
            })
            .collect();
        let key_field = capped(
            SettingField::dropdown(
                options,
                |cx| {
                    let value = crate::island::island_settings(cx).hover_modifier;
                    let known = toolcrab_island::HOVER_MODIFIER_CHOICES
                        .iter()
                        .any(|(choice, _)| *choice == value);
                    SharedString::from(if known { value } else { "none".into() })
                },
                |value, cx| store("island.hover_modifier", json!(value.as_ref()), cx),
            ),
            layout,
        );
        hover_group = hover_group
            .item(
                SettingItem::new(setting_label("island.open_delay_ms"), delay_field)
                    .description(t!("settings.island.open_delay_description")),
            )
            .item(
                SettingItem::new(setting_label("island.hover_modifier"), key_field)
                    .description(t!("settings.island.hover_modifier_description")),
            );
    }
    let hotkey = match crate::island::island_settings(cx).hotkey.trim() {
        "" => t!("settings.island.hotkey_none"),
        text => text.to_string(),
    };
    let hotkey_field = SettingField::render(move |_, _, _| div().text_sm().child(hotkey.clone()));
    let shown = SettingGroup::new()
        .title(setting_label("island.sections"))
        .items(crate::popover::SECTIONS.iter().map(|(id, _)| {
            let id: &'static str = id;
            let title = crate::popover::section_title(id).unwrap_or_default();
            let field = SettingField::switch(
                move |cx| crate::island::shows_section(id, cx),
                move |on, cx| {
                    let list = crate::island::sections_after(id, on, cx);
                    store(
                        "island.sections",
                        json!(known_words("island.sections", list)),
                        cx,
                    );
                },
            );
            SettingItem::new(title, field).description(t!("settings.island.sections_description"))
        }));
    let close_field = SettingField::switch(
        |cx| crate::island::island_settings(cx).close_on_leave,
        |on, cx| store("island.close_on_leave", json!(on), cx),
    );
    let mut behaviour = SettingGroup::new().item(
        SettingItem::new(setting_label("island.close_on_leave"), close_field)
            .description(t!("settings.island.close_on_leave_description")),
    );
    if crate::island::island_settings(cx).close_on_leave {
        let options = toolcrab_island::service::tuning::CLOSE_DELAY_CHOICES
            .into_iter()
            .map(|ms| (SharedString::from(ms.to_string()), delay_label(ms)))
            .collect();
        let delay_field = capped(
            SettingField::dropdown(
                options,
                |cx| {
                    SharedString::from(
                        crate::island::island_settings(cx)
                            .close_delay_ms
                            .to_string(),
                    )
                },
                |value, cx| {
                    if let Ok(ms) = value.parse::<i64>() {
                        store("island.close_delay_ms", json!(ms), cx);
                    }
                },
            ),
            layout,
        );
        behaviour = behaviour.item(
            SettingItem::new(setting_label("island.close_delay_ms"), delay_field)
                .description(t!("settings.island.close_delay_description")),
        );
    }
    let closed_switch = |key: &'static str, read: fn(&toolcrab_island::IslandSettings) -> bool| {
        SettingField::switch(
            move |cx| read(&crate::island::island_settings(cx)),
            move |on, cx| store(&format!("island.{key}"), json!(on), cx),
        )
    };
    let closed = SettingGroup::new()
        .title(t!("settings.island.closed"))
        .item(
            SettingItem::new(
                setting_label("island.notify_copy"),
                closed_switch("notify_copy", |settings| settings.notify_copy),
            )
            .description(t!("settings.island.notify_copy_description")),
        )
        .item(
            SettingItem::new(
                setting_label("island.notify_volume"),
                closed_switch("notify_volume", |settings| settings.notify_volume),
            )
            .description(t!("settings.island.notify_volume_description")),
        )
        .item(
            SettingItem::new(
                setting_label("island.show_activities"),
                closed_switch("show_activities", |settings| settings.show_activities),
            )
            .description(t!("settings.island.show_activities_description")),
        );
    SettingPage::new(SettingsPage::Island.label())
        .group(quick_group(
            crate::quick::Place::Island,
            setting_label("island.quick"),
        ))
        .group(shown)
        .group(closed)
        .group(behaviour)
        .group(
            hover_group.item(
                SettingItem::new(setting_label("island.hotkey"), hotkey_field)
                    .description(t!("settings.island.hotkey_description")),
            ),
        )
}

/// The `[timer]` settings: the end sound, the quick button's default and the presets.
fn timer_page(layout: Axis) -> SettingPage {
    let sound_field = SettingField::switch(
        |cx| crate::timer::timer_settings(cx).sound,
        |on, cx| store("timer.sound", json!(on), cx),
    );
    let (min, max) = integer_range(DEFAULT_MINUTES);
    let default_field = SettingField::number_input(
        gpui_component::setting::NumberFieldOptions {
            min: min as f64,
            max: max as f64,
            step: 1.0,
        },
        |cx| {
            crate::timer::timer_settings(cx)
                .default_duration()
                .as_secs() as f64
                / 60.0
        },
        |minutes, cx| store(DEFAULT_MINUTES, json!(default_minutes(minutes)), cx),
    );
    let presets_field = capped(
        SettingField::input(
            |cx| SharedString::from(crate::timer::presets_text(cx)),
            |text, cx| {
                store(
                    "timer.presets",
                    json!(crate::timer::presets_value(&text)),
                    cx,
                )
            },
        ),
        layout,
    );
    SettingPage::new(SettingsPage::Timer.label()).group(
        SettingGroup::new()
            .item(
                SettingItem::new(setting_label("timer.sound"), sound_field)
                    .description(t!("settings.timer.sound_description")),
            )
            .item(
                SettingItem::new(setting_label("timer.default_minutes"), default_field)
                    .description(t!("settings.timer.default_minutes_description")),
            )
            .item(
                SettingItem::new(setting_label("timer.presets"), presets_field)
                    .description(t!("settings.timer.presets_description")),
            ),
    )
}

/// The Processes page: the one setting about it, whether agents may stop processes, lives on
/// the Agents page with the other agent switches; this row leads there.
fn processes_page() -> SettingPage {
    let open_field = SettingField::render(|options, _, _| {
        capped(Button::new("open-agents-page"), options.layout())
            .label(t!("settings.processes.open_agents"))
            .small()
            .on_click(|_, _, cx| {
                // The click comes from the window that is about to change page.
                cx.defer(|cx| crate::main_window::show_settings(SettingsPage::Agents, cx));
            })
    });
    SettingPage::new(SettingsPage::Processes.label()).group(
        SettingGroup::new().item(
            SettingItem::new(t!("settings.processes.agents"), open_field)
                .description(t!("settings.processes.agents_description")),
        ),
    )
}

/// Rows of the agent log the Agents page shows.
const RECENT_ROWS: usize = 5;

/// The Agents page: how to connect an MCP client, the switches about agents and the newest
/// rows of the agent log.
fn agents_page(cx: &App) -> SettingPage {
    let cli = cli_path();
    let command = SharedString::from(claude_code_command(cli));
    let config = SharedString::from(desktop_config(cli));
    let switches = agent_switches().into_iter().map(|spec| {
        let description = switch_description(&spec);
        let (read, name) = (spec.clone(), spec.name());
        let field = SettingField::switch(
            move |cx| agent_switch_on(&read, settings::get(cx)),
            move |on, cx| store(&name, json!(on), cx),
        );
        SettingItem::new(setting_label(&spec.name()), field).description(description)
    });
    let recent = crate::agent_log::recent_labels(RECENT_ROWS, cx);
    let muted = cx.theme().muted_foreground;
    SettingPage::new(SettingsPage::Agents.label())
        .description(t!("settings.agents.intro"))
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.claude_code"))
                .description(t!("settings.agents.claude_code_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    copy_block("copy-claude-code", command.clone(), cx)
                })),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.desktop"))
                .description(t!("settings.agents.desktop_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    copy_block("copy-desktop-config", config.clone(), cx)
                })),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.switches"))
                .description(t!("settings.agents.switches_description"))
                .items(switches),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.recent"))
                .description(t!("settings.agents.recent_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    let mono = cx.theme().mono_font_family.clone();
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .text_xs()
                        .font_family(mono)
                        .when(recent.is_empty(), |this| {
                            this.text_color(muted)
                                .child(crate::agent_log::empty_label())
                        })
                        .children(recent.iter().map(|line| div().child(line.clone())))
                })),
        )
}

/// Read-only monospace `text` that wraps inside the page, and a copy button.
fn copy_block(id: &'static str, text: SharedString, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .p_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .child(text.clone()),
        )
        .child(
            div().flex_none().child(
                Clipboard::new(id)
                    .value(text)
                    .tooltip(toolcrab_ui::tooltip::text(t!("settings.agents.copy"))),
            ),
        )
}

/// The registry description of agent switch `spec`, with when a change takes effect when it
/// does not at once, in the user's language.
fn switch_description(spec: &SettingSpec) -> String {
    let name = spec.name();
    match spec.restart {
        Some(_) => t!(
            "settings.agents.switch_description",
            description = setting_description(&name),
            restart = setting_restart(&name),
        ),
        None => setting_description(&name),
    }
}

/// The settings registry's switches on the Agents page, `[agents]` first.
fn agent_switches() -> Vec<SettingSpec> {
    let mut specs: Vec<SettingSpec> = crate::settings_commands::all(&[], false)
        .into_iter()
        .filter(
            |spec| matches!(spec.place, Place::Settings { page } if page == setting::AGENTS_PAGE),
        )
        .collect();
    specs.sort_by_key(|spec| spec.section != setting::AGENTS);
    specs
}

/// Whether the agent switch `spec` is on as the agent guard reads it: a broken `[agents]` or
/// `[processes]` section turns all its switches off there, so the switch shows off too.
fn agent_switch_on(spec: &SettingSpec, settings: &toolcrab_core::Settings) -> bool {
    match (spec.section, spec.key) {
        (setting::AGENTS, setting::PRIVACY_WRITE) => setting::privacy_write(settings),
        (setting::AGENTS, setting::REVEAL_PASSWORDS) => setting::reveal_passwords(settings),
        ("processes", "agent_stop") => toolcrab_processes::agent_stop(settings),
        _ => setting::read(settings, spec) == json!(true),
    }
}

/// The running `toolcrab` binary, which is also the CLI and the MCP server (in a bundle
/// `Toolcrab.app/Contents/MacOS/toolcrab`); `toolcrab` (found through `PATH`) when unknown.
fn cli_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::current_exe()
            .map(|path| path.canonicalize().unwrap_or(path))
            .map_or_else(
                |_| "toolcrab".into(),
                |path| path.to_string_lossy().into_owned(),
            )
    })
}

/// `text` as one POSIX shell word: as it is when it holds only characters no shell treats
/// specially, else in single quotes.
fn shell_quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%=".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The command that adds Toolcrab's MCP server to Claude Code for every project.
fn claude_code_command(cli: &str) -> String {
    format!(
        "claude mcp add --scope user toolcrab -- {} mcp",
        shell_quoted(cli)
    )
}

/// The `mcpServers` entry for `claude_desktop_config.json` and clients that read the same shape.
fn desktop_config(cli: &str) -> String {
    let config = json!({ "mcpServers": { "toolcrab": { "command": cli, "args": ["mcp"] } } });
    serde_json::to_string_pretty(&config).unwrap_or_default()
}

/// The `[homebrew]` settings: how often to check in the background, and whether updates show
/// in the attention indicator.
fn homebrew_page(layout: Axis) -> SettingPage {
    let options = toolcrab_homebrew::CHECK_CHOICES
        .into_iter()
        .map(|hours| (SharedString::from(hours.to_string()), check_label(hours)))
        .collect();
    let check_field = capped(
        SettingField::dropdown(
            options,
            |cx| {
                SharedString::from(
                    crate::homebrew::homebrew_settings(cx)
                        .check_every_hours
                        .to_string(),
                )
            },
            |value, cx| {
                if let Ok(hours) = value.parse::<u32>() {
                    store("homebrew.check_every_hours", json!(hours), cx);
                }
            },
        ),
        layout,
    );
    let attention_field = SettingField::switch(
        |cx| crate::homebrew::homebrew_settings(cx).attention,
        |on, cx| store("homebrew.attention", json!(on), cx),
    );
    SettingPage::new(SettingsPage::Homebrew.label()).group(
        SettingGroup::new()
            .item(
                SettingItem::new(setting_label("homebrew.check_every_hours"), check_field)
                    .description(t!("settings.homebrew.check_description")),
            )
            .item(
                SettingItem::new(setting_label("homebrew.attention"), attention_field)
                    .description(t!("settings.homebrew.attention_description")),
            ),
    )
}

/// "Off", "Every hour", "Every 6 hours".
fn check_label(hours: u32) -> SharedString {
    match hours {
        0 => t!("settings.homebrew.check_off").into(),
        1 => t!("settings.homebrew.check_hourly").into(),
        hours => toolcrab_ui::tn!("settings.homebrew.check_every", u64::from(hours)).into(),
    }
}

/// The `[monitor]` settings: whether the local model runners are asked.
fn monitor_page() -> SettingPage {
    let models_field = SettingField::switch(
        |cx| crate::monitor::monitor_settings(cx).models,
        |on, cx| store("monitor.models", json!(on), cx),
    );
    SettingPage::new(SettingsPage::Monitor.label()).group(
        SettingGroup::new().item(
            SettingItem::new(setting_label("monitor.models"), models_field)
                .description(t!("settings.monitor.models_description")),
        ),
    )
}

/// The `[color]` settings: which formats the section lists, how they are written, what a pick
/// copies and how many colours the history keeps. Each change applies at once.
fn color_page(layout: Axis) -> SettingPage {
    use toolcrab_color::service::format::Format;
    use toolcrab_color::service::settings::HISTORY_LIMIT_CHOICES;
    let formats = SettingGroup::new()
        .title(setting_label("color.formats"))
        .items(Format::ALL.into_iter().map(|format| {
            let field = SettingField::checkbox(
                move |cx| crate::color::shows_format(format, cx),
                move |on, cx| {
                    let list = crate::color::formats_after(format, on, cx);
                    store("color.formats", json!(list), cx);
                },
            );
            SettingItem::new(toolcrab_color::ui::logic::format_label(format), field)
        }));
    let copy_options = Format::ALL
        .into_iter()
        .map(|format| {
            (
                SharedString::from(format.name()),
                SharedString::from(toolcrab_color::ui::logic::format_label(format)),
            )
        })
        .collect();
    let copy_field = capped(
        SettingField::dropdown(
            copy_options,
            |cx| SharedString::from(crate::color::color_settings(cx).copy_format().name()),
            |value, cx| {
                if let Some(format) = Format::from_name(&value) {
                    store("color.copy_format", json!(format.name()), cx);
                }
            },
        ),
        layout,
    );
    let upper_field = SettingField::switch(
        |cx| crate::color::color_settings(cx).uppercase_hex,
        |on, cx| store("color.uppercase_hex", json!(on), cx),
    );
    let commas_field = SettingField::switch(
        |cx| crate::color::color_settings(cx).legacy_commas,
        |on, cx| store("color.legacy_commas", json!(on), cx),
    );
    let limit_options = HISTORY_LIMIT_CHOICES
        .into_iter()
        .map(|limit| {
            (
                SharedString::from(limit.to_string()),
                SharedString::from(limit.to_string()),
            )
        })
        .collect();
    let limit_field = capped(
        SettingField::dropdown(
            limit_options,
            |cx| SharedString::from(crate::color::color_settings(cx).history_limit().to_string()),
            |value, cx| {
                if let Ok(limit) = value.parse::<i64>() {
                    store("color.history_limit", json!(limit), cx);
                }
            },
        ),
        layout,
    );
    SettingPage::new(SettingsPage::Color.label())
        .group(formats)
        .group(
            SettingGroup::new()
                .item(
                    SettingItem::new(setting_label("color.copy_format"), copy_field)
                        .description(t!("settings.color.copy_format_description")),
                )
                .item(
                    SettingItem::new(setting_label("color.uppercase_hex"), upper_field)
                        .description(t!("settings.color.uppercase_hex_description")),
                )
                .item(
                    SettingItem::new(setting_label("color.legacy_commas"), commas_field)
                        .description(t!("settings.color.legacy_commas_description")),
                )
                .item(
                    SettingItem::new(setting_label("color.history_limit"), limit_field)
                        .description(t!("settings.color.history_limit_description")),
                ),
        )
}

/// Stores `value` for registry setting `name` the way `settings.set` does: check, store and
/// apply at once. The controls offer only values that pass; a refusal is logged.
fn store(name: &str, value: Value, cx: &mut App) {
    if let Err(error) = crate::settings_commands::change_by_user(name, value, cx) {
        eprintln!("toolcrab: {}", error.message);
    }
}

/// Registry setting `name`, whatever this Mac's features.
fn registry_spec(name: &str) -> SettingSpec {
    crate::settings_commands::all(&[], false)
        .into_iter()
        .find(|spec| spec.name() == name)
        .unwrap_or_else(|| panic!("`{name}` is a registry setting"))
}

/// `list` with only the words list setting `name` knows, each once: a word from another
/// version would make the registry refuse the whole list, and this version never shows it.
fn known_words(name: &str, list: Vec<String>) -> Vec<String> {
    let Kind::List {
        members: Some(members),
    } = registry_spec(name).kind
    else {
        return list;
    };
    let mut known: Vec<String> = Vec::new();
    for word in list {
        if members.contains(&word.as_str()) && !known.contains(&word) {
            known.push(word);
        }
    }
    known
}

/// The range of integer setting `name` in the registry.
fn integer_range(name: &str) -> (i64, i64) {
    match registry_spec(name).kind {
        Kind::Integer { min, max } => (min, max),
        _ => panic!("`{name}` is an integer setting"),
    }
}

const DEFAULT_MINUTES: &str = "timer.default_minutes";

/// `[timer] default_minutes` for the number field's `minutes`: rounded and kept within the
/// setting's range, as the field takes any number typed.
fn default_minutes(minutes: f64) -> i64 {
    let (min, max) = integer_range(DEFAULT_MINUTES);
    minutes.round().clamp(min as f64, max as f64) as i64
}

/// "0.3 s", "1 s", "2 s" for a delay in milliseconds.
fn delay_label(ms: i64) -> SharedString {
    t!("settings.island.delay", seconds = ms as f64 / 1000.0).into()
}

/// The reset button's label with the number of saved entries.
fn reset_label(saved: usize) -> String {
    toolcrab_ui::tn!("settings.audio.reset_volumes", saved as u64)
}

/// The tooltip of the button that removes the rule of the app named `name`.
fn remove_rule_tooltip(name: &str) -> String {
    t!("settings.clipboard.remove_rule", app = name)
}

/// A line of the "Never controlled" row: the bundle id prefix and why it is left alone.
fn never_line(bundle_id: &str, denial: Denial) -> String {
    let reason = match denial {
        Denial::NoBundle => t!("audio.reason.no_bundle"),
        Denial::Toolcrab => t!("audio.reason.toolcrab"),
        Denial::CallApp => t!("audio.reason.call_app"),
        Denial::ProAudio => t!("audio.reason.pro_audio"),
    };
    t!(
        "settings.audio.never_line",
        bundle_id = bundle_id,
        reason = reason
    )
}

/// The label of `[island] hover_modifier` word `word` (one of `HOVER_MODIFIER_CHOICES`).
fn hover_modifier_label(word: &str) -> String {
    match word {
        "option" => t!("settings.island.hover_modifier.option"),
        "control" => t!("settings.island.hover_modifier.control"),
        "command" => t!("settings.island.hover_modifier.command"),
        "shift" => t!("settings.island.hover_modifier.shift"),
        "fn" => t!("settings.island.hover_modifier.fn"),
        _ => t!("settings.island.hover_modifier.none"),
    }
}

/// Dropdown value of a theme mode; matches the word in the config file.
fn theme_value(mode: ThemeMode) -> SharedString {
    match mode {
        ThemeMode::System => "system".into(),
        ThemeMode::Light => "light".into(),
        ThemeMode::Dark => "dark".into(),
    }
}

fn theme_label(mode: ThemeMode) -> SharedString {
    match mode {
        ThemeMode::System => t!("settings.general.theme.system").into(),
        ThemeMode::Light => t!("settings.general.theme.light").into(),
        ThemeMode::Dark => t!("settings.general.theme.dark").into(),
    }
}

fn theme_from_value(value: &str) -> ThemeMode {
    match value {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => ThemeMode::System,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_id_is_distinct_and_a_feature_page_uses_the_feature_id() {
        let ids: std::collections::BTreeSet<&str> =
            SettingsPage::ALL.iter().map(|page| page.id()).collect();
        assert_eq!(ids.len(), SettingsPage::ALL.len());
        for page in SettingsPage::ALL {
            if let Some(feature_page) = page_for_feature(page.id()) {
                assert_eq!(feature_page, page, "{}", page.id());
            }
        }
        assert_eq!(page_for_feature(SettingsPage::General.id()), None);
        assert_eq!(page_for_feature(SettingsPage::Modules.id()), None);
        assert_eq!(page_for_feature(SettingsPage::Agents.id()), None);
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
    fn reset_label_counts_the_saved_entries() {
        assert_eq!(reset_label(0), "Reset all volumes (0 saved)");
        assert_eq!(reset_label(1), "Reset all volumes (1 saved)");
        assert_eq!(reset_label(2), "Reset all volumes (2 saved)");
        assert_eq!(reset_label(5), "Reset all volumes (5 saved)");
        assert_eq!(reset_label(12), "Reset all volumes (12 saved)");
        assert_eq!(reset_label(21), "Reset all volumes (21 saved)");
    }

    #[test]
    fn the_remove_tooltip_names_the_app_whatever_its_name() {
        assert_eq!(
            remove_rule_tooltip("1Password"),
            "Save copies from 1Password again"
        );
        assert_eq!(remove_rule_tooltip(""), "Save copies from  again");
        let long = "A".repeat(300);
        assert_eq!(
            remove_rule_tooltip(&long),
            format!("Save copies from {long} again")
        );
        assert_eq!(
            remove_rule_tooltip("%{app}"),
            "Save copies from %{app} again",
            "a name that looks like a placeholder stays as it is"
        );
    }

    #[test]
    fn every_never_controlled_app_reads_with_its_reason() {
        assert!(!NEVER_CONTROLLED.is_empty());
        for (bundle_id, denial) in NEVER_CONTROLLED {
            let line = never_line(bundle_id, *denial);
            let (id, reason) = line.split_once(": ").unwrap();
            assert_eq!(id, *bundle_id);
            assert!(
                reason.ends_with('.') && !reason.contains("audio.reason."),
                "{line}"
            );
        }
        assert_eq!(
            never_line("us.zoom.xos", Denial::CallApp),
            "us.zoom.xos: It is a call app; changing its audio can break calls."
        );
        assert_eq!(never_line("", Denial::Toolcrab), ": It is Toolcrab itself.");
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
            let text = toolcrab_ui::i18n::text_in("en", &key, &[]);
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
            let Some(rest) = key.strip_prefix("settings.specs.") else {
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
                toolcrab_ui::i18n::text_in("en", &format!("features.{}.{what}", feature.id()), &[])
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
        let positions = SettingsPage::ALL.map(SettingsPage::index);
        assert_eq!(positions, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(SettingsPage::General.index(), 0, "the first page");
        assert_eq!(SettingsPage::Modules.index(), 1);
        assert_eq!(SettingsPage::Agents.index(), 2, "with the app-wide pages");
        assert_eq!(SettingsPage::Processes.index(), 9);
        assert_eq!(SettingsPage::Homebrew.index(), 10, "the last page");
    }

    #[test]
    fn each_feature_with_settings_reaches_its_page() {
        let pairs = [
            ("clipboard", SettingsPage::Clipboard),
            ("audio", SettingsPage::Audio),
            ("island", SettingsPage::Island),
            ("color", SettingsPage::Color),
            ("monitor", SettingsPage::Monitor),
            ("timer", SettingsPage::Timer),
            ("processes", SettingsPage::Processes),
            ("homebrew", SettingsPage::Homebrew),
        ];
        for (id, page) in pairs {
            assert_eq!(page_for_feature(id), Some(page), "{id}");
        }
        let reached: Vec<SettingsPage> = pairs.iter().map(|(_, page)| *page).collect();
        let unreached: Vec<SettingsPage> = SettingsPage::ALL
            .into_iter()
            .filter(|page| !reached.contains(page))
            .collect();
        assert_eq!(
            unreached,
            [
                SettingsPage::General,
                SettingsPage::Modules,
                SettingsPage::Agents
            ],
            "only the app-wide pages belong to no feature"
        );
    }

    #[test]
    fn every_tool_has_a_settings_page() {
        for id in crate::popover::SECTION_IDS {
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
                    SettingsPage::Agents.label(),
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
    fn check_intervals_read_as_words() {
        assert_eq!(check_label(0), "Off");
        assert_eq!(check_label(1), "Every hour");
        assert_eq!(check_label(2), "Every 2 hours");
        assert_eq!(check_label(5), "Every 5 hours");
        assert_eq!(check_label(6), "Every 6 hours");
        assert_eq!(check_label(21), "Every 21 hours");
        assert_eq!(check_label(24), "Every 24 hours");
        for hours in toolcrab_homebrew::CHECK_CHOICES {
            assert!(!check_label(hours).contains('%'), "{hours}");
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
        use toolcrab_island::service::tuning::{CLOSE_DELAY_CHOICES, OPEN_DELAY_CHOICES};
        let base = parsed(
            "[clipboard]\nhistory_size = 7\n[island]\nfuture = \"x\"\n[timer]\nsound = false\n\
             [color]\nhistory_limit = 25\n",
        );
        let quick: Vec<String> = known_words(
            "popover.quick",
            vec![
                crate::quick::ITEMS[2].0.into(),
                crate::quick::ITEMS[0].0.into(),
            ],
        );
        let sections = known_words("island.sections", vec!["timer".into(), "clipboard".into()]);
        let formats: Vec<String> = vec![Format::ALL[1].name().into(), Format::ALL[0].name().into()];
        let presets = crate::timer::presets_value("5, 10,25");
        let minutes = default_minutes(24.6);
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
                old_key!("timer", "presets", crate::timer::parse_presets("5, 10,25")),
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
        use toolcrab_island::service::tuning::{CLOSE_DELAY_CHOICES, OPEN_DELAY_CHOICES};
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
        let every_item: Vec<String> = crate::quick::ITEMS
            .iter()
            .map(|(id, _)| id.to_string())
            .collect();
        valid(
            "popover.quick",
            json!(known_words("popover.quick", every_item.clone())),
        );
        valid(
            "island.quick",
            json!(known_words("island.quick", every_item)),
        );
        let every_section: Vec<String> = crate::popover::SECTION_IDS
            .iter()
            .map(|id| id.to_string())
            .collect();
        valid(
            "island.sections",
            json!(known_words("island.sections", every_section)),
        );
    }

    #[test]
    fn the_default_minutes_field_rounds_and_clamps_to_the_registry_range_instead_of_refusing() {
        let (min, max) = integer_range(DEFAULT_MINUTES);
        assert_eq!((min, max), (1, 1440), "the range the field showed before");
        for (typed, stored) in [
            (f64::MIN, min),
            (-5.0, min),
            (0.0, min),
            (0.4, min),
            (1.0, 1),
            (1.5, 2),
            (24.4, 24),
            (24.5, 25),
            (1439.6, 1440),
            (1440.0, 1440),
            (1440.4, 1440),
            (1441.0, max),
            (f64::MAX, max),
        ] {
            assert_eq!(default_minutes(typed), stored, "{typed}");
            let spec = registry_spec(DEFAULT_MINUTES);
            assert_eq!(setting::validate(&spec, &json!(stored)), Ok(()), "{typed}");
        }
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
            let value = crate::timer::presets_value(typed);
            assert_eq!(value, stored, "{typed:?}");
            assert_eq!(setting::validate(&spec, &json!(value)), Ok(()), "{typed:?}");
        }
    }

    #[test]
    fn a_list_keeps_only_the_words_its_setting_knows_each_once_in_order() {
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let (a, b) = (
            crate::popover::SECTION_IDS[0],
            crate::popover::SECTION_IDS[1],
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
}
