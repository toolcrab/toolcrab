//! The settings pages of the main window's Settings mode: gpui-component's `Settings` with
//! one `SettingPage` per page, made of setting rows.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Axis, ObjectFit, Pixels, PromptLevel, SharedString, Window, div, img, px};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::setting::{
    SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use toolcrab_core::ThemeMode;

use toolcrab_audio::SortMode;
use toolcrab_audio::service::NEVER_CONTROLLED;
use toolcrab_clipboard::service::{AppRule, PasswordMode};
use toolcrab_clipboard::ui::apps_logic::{
    CONFIRM_BUTTONS, EMPTY_RULES_TEXT, NO_APPS_TEXT, RULE_CHOICES, add_choices, added_rule,
    confirm_text, confirm_title, needs_confirm, rule_label,
};
use toolcrab_clipboard::ui::secret_logic::{PASSWORD_MODE_CHOICES, password_mode_texts};
use toolcrab_clipboard::{ClipboardHandle, ClipboardSettings};
use toolcrab_ui::{Lucide, icon_button, tokens};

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

/// The settings pages, in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Modules,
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
    pub const ALL: [SettingsPage; 10] = [
        SettingsPage::General,
        SettingsPage::Modules,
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

    /// The page's title; also the `page` its settings name in the settings registry.
    pub fn title(self) -> &'static str {
        match self {
            SettingsPage::General => "General",
            SettingsPage::Modules => "Modules",
            SettingsPage::Clipboard => "Clipboard",
            SettingsPage::Audio => "Audio",
            SettingsPage::Island => "Island",
            SettingsPage::Color => "Colour",
            SettingsPage::Monitor => "Monitor",
            SettingsPage::Timer => "Timer",
            SettingsPage::Processes => "Processes",
            SettingsPage::Homebrew => "Homebrew",
        }
    }

    fn icon(self) -> Icon {
        match self {
            SettingsPage::General => Lucide::Settings2,
            SettingsPage::Modules => Lucide::LayoutDashboard,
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
fn quick_group(place: crate::quick::Place, title: &'static str) -> SettingGroup {
    SettingGroup::new()
        .title(title)
        .items(crate::quick::ITEMS.iter().map(move |(id, label)| {
            let id: &'static str = id;
            let field = SettingField::checkbox(
                move |cx| crate::quick::is_chosen(place, id, cx),
                move |on, cx| crate::quick::set_chosen(place, id, on, cx),
            );
            SettingItem::new(*label, field)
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
                let mode = theme_from_value(&value);
                settings::update(cx, |settings| settings.theme = mode);
            },
        ),
        layout,
    );
    SettingPage::new(SettingsPage::General.title())
        .group(quick_group(
            crate::quick::Place::Popover,
            "Quick strip in the menu-bar panel",
        ))
        .group(
            SettingGroup::new().item(
                SettingItem::new("Theme", theme_field)
                    .description("Light, dark, or follow the macOS appearance."),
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
            SettingItem::new(feature.name, field).description(feature.description)
        });
    SettingPage::new(SettingsPage::Modules.title()).group(SettingGroup::new().items(items))
}

const ACCESSIBILITY_WHY: &str =
    "Pasting needs Accessibility, so Toolcrab may press ⌘V for you in the active app.";

/// The `[clipboard]` settings: paste on choose (a switch) and the rest read-only, which are edited in `config.toml`.
fn clipboard_page(layout: Axis, cx: &App) -> SettingPage {
    let hotkey = match settings::get(cx).section::<ClipboardSettings>("clipboard") {
        Ok(section) if section.hotkey.trim().is_empty() => "None".to_string(),
        Ok(section) => section.hotkey,
        Err(_) => "Invalid [clipboard] section".to_string(),
    };
    let hotkey_field = SettingField::render(move |_, _, _| div().text_sm().child(hotkey.clone()));
    let path = settings::config_path(cx);
    let path_text = path.as_ref().map_or_else(
        || "Unknown (HOME is not set)".to_string(),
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
                    .label("Reveal in Finder")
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
        crate::set_paste_on_select,
    );
    let access_field = SettingField::render(|options, _, _| {
        if toolcrab_platform::accessibility_granted() {
            return div()
                .text_xs()
                .child("Accessibility: allowed")
                .into_any_element();
        }
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(div().text_xs().child(ACCESSIBILITY_WHY))
            .child(
                capped(Button::new("allow-accessibility"), options.layout())
                    .label("Allow in System Settings…")
                    .small()
                    .tooltip("Shows the system's Accessibility prompt for Toolcrab")
                    .on_click(|_, _, _| {
                        toolcrab_platform::request_accessibility();
                    }),
            )
            .into_any_element()
    });
    let mode = crate::clipboard_settings(cx).password_mode();
    let mode_options = PASSWORD_MODE_CHOICES
        .iter()
        .map(|(mode, label, _)| {
            (
                SharedString::from(mode.as_config()),
                SharedString::from(*label),
            )
        })
        .collect();
    let mode_field = capped(
        SettingField::dropdown(
            mode_options,
            |cx| SharedString::from(crate::clipboard_settings(cx).password_mode().as_config()),
            |value, cx| {
                if let Some(mode) = PasswordMode::parse(&value) {
                    crate::set_password_mode(mode, cx);
                }
            },
        ),
        layout,
    );
    let mut passwords = SettingGroup::new().title("Passwords").item(
        SettingItem::new("When a password is copied", mode_field)
            .description(password_mode_texts(mode).1),
    );
    if mode != PasswordMode::Off {
        let signal_field = SettingField::switch(
            |cx| crate::clipboard_settings(cx).password_signal,
            crate::set_password_signal,
        );
        passwords = passwords.item(
            SettingItem::new("Show a signal when a password is detected", signal_field)
                .description(
                    "A short notice on the closed island, never the text. While saved \
                     passwords are left, the attention indicator shows them too.",
                ),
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
            |value, cx| {
                if let Some(mode) = CaptureMode::parse(&value) {
                    capture::set_mode(mode, cx);
                }
            },
        ),
        layout,
    );
    let privacy_field = SettingField::switch(
        |cx| crate::clipboard_settings(cx).privacy,
        crate::set_privacy,
    );
    SettingPage::new(SettingsPage::Clipboard.title())
        .group(passwords)
        .group(
            SettingGroup::new()
                .item(
                    SettingItem::new("Hide from screen capture", capture_field).description(
                        "Hidden windows are missing from screenshots, recordings and screen \
                         sharing.",
                    ),
                )
                .item(
                    SettingItem::new("Privacy mode", privacy_field)
                        .description("History entries are hidden until you point at one."),
                ),
        )
        .group(
            SettingGroup::new().item(
                SettingItem::new("App rules", SettingField::render(|_, _, cx| rules_list(cx)))
                    .layout(gpui::Axis::Vertical)
                    .description(
                        "Never save: nothing you copy in the app is kept. Delete passwords: what \
                         looks like a password is not kept, even when the setting above saves \
                         passwords. Remove a row to save everything again.",
                    ),
            ),
        )
        .group(
        SettingGroup::new()
            .item(
                SettingItem::new(
                    "Paste into the active app after choosing an entry",
                    paste_field,
                )
                .description("Without the permission below, choosing an entry only copies it."),
            )
            .item(SettingItem::new("Permission", access_field))
            .item(SettingItem::new("Global hotkey", hotkey_field).description(
                "Opens the clipboard from any app. Change it as `[clipboard] hotkey` in the config \
                 file, then restart Toolcrab.",
            ))
            .item(
                SettingItem::new("Config file", file_field)
                    .description("Settings that have no control here yet live in this file."),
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
                    RULE_CHOICES.iter().fold(menu, |menu, (choice, label)| {
                        let (handle, app, name, choice) = (
                            choose.clone(),
                            chosen_app.clone(),
                            chosen_name.clone(),
                            *choice,
                        );
                        menu.item(PopupMenuItem::new(*label).checked(choice == rule).on_click(
                            move |_, window, cx| set_rule(&handle, &app, &name, choice, window, cx),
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
                        format!("Save copies from {} again", look.name),
                    )
                    .on_click(move |_, _, _| remove.set_app_rule(&removed, None)),
                )
        })
        .collect();
    let add = handle.clone();
    let add_button = Button::new("clipboard-add-app")
        .label("Add app…")
        .small()
        .dropdown_menu(move |menu, _, _| {
            let running = toolcrab_platform::running_apps()
                .into_iter()
                .filter_map(|app| Some((app.bundle_id?, app.name)))
                .collect();
            let choices = add_choices(running, &add.app_rules());
            if choices.is_empty() {
                return menu.item(PopupMenuItem::new(NO_APPS_TEXT).disabled(true));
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
            this.child(div().text_sm().text_color(muted).child(EMPTY_RULES_TEXT))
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
    let answers = [CONFIRM_BUTTONS[1], CONFIRM_BUTTONS[0]];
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
        .map(|(bundle_id, reason)| format!("{bundle_id}: {reason}"))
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
            .tooltip("Set every app back to 100 % and unmuted, and forget the saved volumes")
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
            crate::set_sort_mode(mode, cx);
        },
    );
    let order_field = SettingField::render(|options, _, cx| {
        let manual = !crate::audio_settings(cx).order.is_empty();
        capped(Button::new("reset-mixer-order"), options.layout())
            .label("Reset to automatic order")
            .small()
            .disabled(!manual)
            .on_click(|_, window, cx| {
                crate::reset_mixer_order(cx);
                window.refresh();
            })
    });
    SettingPage::new(SettingsPage::Audio.title()).group(
        SettingGroup::new()
            .item(
                SettingItem::new("Playing apps first", sort_field).description(
                    "Off: the mixer keeps its order while it is open. On: apps that play move to \
                 the top, then apps with a changed volume.",
                ),
            )
            .item(SettingItem::new("Row order", order_field).description(
                "Drag an app by its icon or name (or press ⌥⇧↑ / ⌥⇧↓) to set your own order; \
                 apps you have not placed follow it in the automatic order.",
            ))
            .item(SettingItem::new("Saved volumes", reset_field).description(
                "Volumes you changed are remembered per app. Turn on Per-app audio in \
                     Modules to reset them.",
            ))
            .item(
                SettingItem::new("Never controlled", never_field)
                    .description("Bundle ids starting with these are left alone, with the reason."),
            ),
    )
}

/// The `[island]` settings: open on hover (a switch) and the hotkey (read-only).
fn island_page(layout: Axis, cx: &App) -> SettingPage {
    let hover_field = SettingField::switch(
        |cx| crate::island::island_settings(cx).open_on_hover,
        crate::island::set_open_on_hover,
    );
    let mut hover_group =
        SettingGroup::new().item(SettingItem::new("Open on hover", hover_field).description(
            "Off: the island opens only on a click or the hotkey. Turn the island \
             itself on or off in Modules.",
        ));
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
                        crate::island::set_open_delay(ms, cx);
                    }
                },
            ),
            layout,
        );
        let options = toolcrab_island::HOVER_MODIFIER_CHOICES
            .into_iter()
            .map(|(value, label)| (SharedString::from(value), SharedString::from(label)))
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
                |value, cx| crate::island::set_hover_modifier(&value, cx),
            ),
            layout,
        );
        hover_group = hover_group
            .item(
                SettingItem::new("Open delay", delay_field)
                    .description("How long the pointer rests on the island before it opens."),
            )
            .item(SettingItem::new("Hover needs key", key_field).description(
                "Hover peeks and opens only while this key is held, so aiming at the menu bar \
                 does not open it. A click always opens.",
            ));
    }
    let hotkey = match crate::island::island_settings(cx).hotkey.trim() {
        "" => "None".to_string(),
        text => text.to_string(),
    };
    let hotkey_field = SettingField::render(move |_, _, _| div().text_sm().child(hotkey.clone()));
    let shown =
        SettingGroup::new()
            .title("Show in the island")
            .items(crate::popover::SECTIONS.iter().map(|(id, title)| {
                let id: &'static str = id;
                let field = SettingField::switch(
                    move |cx| crate::island::shows_section(id, cx),
                    move |on, cx| crate::island::set_shows_section(id, on, cx),
                );
                SettingItem::new(*title, field).description(
                    "The tray menu shows every section; the island only the ones turned on here, \
                 in the order you turned them on.",
                )
            }));
    let close_field = SettingField::switch(
        |cx| crate::island::island_settings(cx).close_on_leave,
        crate::island::set_close_on_leave,
    );
    let mut behaviour = SettingGroup::new().item(
        SettingItem::new("Close when the pointer leaves the island", close_field).description(
            "Also when it was opened with a click or the hotkey. A click outside or Esc always closes it.",
        ),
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
                        crate::island::set_close_delay(ms, cx);
                    }
                },
            ),
            layout,
        );
        behaviour = behaviour.item(
            SettingItem::new("After", delay_field)
                .description("How long the pointer may be away before the island closes."),
        );
    }
    let closed_switch = |key: &'static str, read: fn(&toolcrab_island::IslandSettings) -> bool| {
        SettingField::switch(
            move |cx| read(&crate::island::island_settings(cx)),
            move |on, cx| crate::island::set_closed_island_key(key, on, cx),
        )
    };
    let closed = SettingGroup::new()
        .title("On the closed island")
        .item(
            SettingItem::new(
                "Copied",
                closed_switch("notify_copy", |settings| settings.notify_copy),
            )
            .description(
                "Shows \"Copied\" and the kind (Text, Image, files) when another app copies,                  never the content.",
            ),
        )
        .item(
            SettingItem::new(
                "Volume",
                closed_switch("notify_volume", |settings| settings.notify_volume),
            )
            .description(
                "Shows the system volume when it or the mute changes. The macOS volume display \
                 still shows.",
            ),
        )
        .item(
            SettingItem::new(
                "Activities",
                closed_switch("show_activities", |settings| settings.show_activities),
            )
            .description("Small icons that stay while something runs, like keep awake."),
        );
    SettingPage::new(SettingsPage::Island.title())
        .group(quick_group(
            crate::quick::Place::Island,
            "Quick strip in the island",
        ))
        .group(shown)
        .group(closed)
        .group(behaviour)
        .group(
            hover_group.item(SettingItem::new("Hotkey", hotkey_field).description(
                "Opens the island from any app. Set it as `[island] hotkey` in the config \
                 file (for example \"ctrl+opt+cmd+i\"), then restart Toolcrab.",
            )),
        )
}

/// The `[timer]` settings: the end sound, the quick button's default and the presets.
fn timer_page(layout: Axis) -> SettingPage {
    let sound_field = SettingField::switch(
        |cx| crate::timer::timer_settings(cx).sound,
        crate::timer::set_sound,
    );
    let default_field = SettingField::number_input(
        gpui_component::setting::NumberFieldOptions {
            min: 1.0,
            max: 1440.0,
            step: 1.0,
        },
        |cx| {
            crate::timer::timer_settings(cx)
                .default_duration()
                .as_secs() as f64
                / 60.0
        },
        crate::timer::set_default_minutes,
    );
    let presets_field = capped(
        SettingField::input(
            |cx| SharedString::from(crate::timer::presets_text(cx)),
            |text, cx| crate::timer::set_presets(&text, cx),
        ),
        layout,
    );
    SettingPage::new(SettingsPage::Timer.title()).group(
        SettingGroup::new()
            .item(
                SettingItem::new("Sound at the end", sound_field)
                    .description("Plays the system sound “Glass” once, at the system volume."),
            )
            .item(
                SettingItem::new("Quick button starts", default_field)
                    .description("Minutes; the quick-strip button starts this when no timer runs."),
            )
            .item(SettingItem::new("Presets", presets_field).description(
                "Minutes for the preset buttons, such as 5, 10, 15, 25, 45 (1–1440, at most 8).",
            )),
    )
}

/// The `[processes]` settings: whether MCP agents get the stop tool.
fn processes_page() -> SettingPage {
    let agent_field = SettingField::switch(
        |cx| crate::processes::processes_settings(cx).agent_stop,
        crate::processes::set_agent_stop,
    );
    SettingPage::new(SettingsPage::Processes.title()).group(SettingGroup::new().item(
        SettingItem::new("Let agents stop processes (MCP)", agent_field).description(
            "An agent could end a process with unsaved work in it. Takes effect when the \
             agent's MCP server starts again; the CLI may always stop.",
        ),
    ))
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
                    crate::homebrew::set_check_hours(hours, cx);
                }
            },
        ),
        layout,
    );
    let attention_field = SettingField::switch(
        |cx| crate::homebrew::homebrew_settings(cx).attention,
        crate::homebrew::set_attention,
    );
    SettingPage::new(SettingsPage::Homebrew.title()).group(
        SettingGroup::new()
            .item(SettingItem::new("Check for updates", check_field).description(
                "Runs `brew outdated` in the background (read only, no `brew update`). The list \
                 is also read when you open it and with Refresh.",
            ))
            .item(
                SettingItem::new("Show updates in the attention indicator", attention_field)
                    .description(
                        "The warning icon at the top of the menu-bar panel counts them. A failed \
                         check shows there either way.",
                    ),
            ),
    )
}

/// "Off", "Every hour", "Every 6 hours".
fn check_label(hours: u32) -> SharedString {
    match hours {
        0 => "Off".into(),
        1 => "Every hour".into(),
        hours => format!("Every {hours} hours").into(),
    }
}

/// The `[monitor]` settings: whether the local model runners are asked.
fn monitor_page() -> SettingPage {
    let models_field = SettingField::switch(
        |cx| crate::monitor::monitor_settings(cx).models,
        crate::monitor::set_models,
    );
    SettingPage::new(SettingsPage::Monitor.title()).group(SettingGroup::new().item(
        SettingItem::new("Show loaded local models (Ollama, LM Studio)", models_field).description(
            "Asks the runners on this Mac (127.0.0.1) which models are loaded, only while \
                     the monitor is on screen. Nothing is loaded or unloaded.",
        ),
    ))
}

/// The `[color]` settings: which formats the section lists, how they are written, what a pick
/// copies and how many colours the history keeps. Each change applies at once.
fn color_page(layout: Axis) -> SettingPage {
    use toolcrab_color::service::format::Format;
    use toolcrab_color::service::settings::HISTORY_LIMIT_CHOICES;
    let formats =
        SettingGroup::new()
            .title("Formats in the list")
            .items(Format::ALL.into_iter().map(|format| {
                let field = SettingField::checkbox(
                    move |cx| crate::color::shows_format(format, cx),
                    move |on, cx| crate::color::set_format(format, on, cx),
                );
                SettingItem::new(format.label(), field)
            }));
    let copy_options = Format::ALL
        .into_iter()
        .map(|format| {
            (
                SharedString::from(format.name()),
                SharedString::from(format.label()),
            )
        })
        .collect();
    let copy_field = capped(
        SettingField::dropdown(
            copy_options,
            |cx| SharedString::from(crate::color::color_settings(cx).copy_format().name()),
            |value, cx| {
                if let Some(format) = Format::from_name(&value) {
                    crate::color::set_copy_format(format, cx);
                }
            },
        ),
        layout,
    );
    let upper_field = SettingField::switch(
        |cx| crate::color::color_settings(cx).uppercase_hex,
        |on, cx| crate::color::set_bool("uppercase_hex", on, cx),
    );
    let commas_field = SettingField::switch(
        |cx| crate::color::color_settings(cx).legacy_commas,
        |on, cx| crate::color::set_bool("legacy_commas", on, cx),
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
                    crate::color::set_history_limit(limit, cx);
                }
            },
        ),
        layout,
    );
    SettingPage::new(SettingsPage::Color.title())
        .group(formats)
        .group(
            SettingGroup::new()
                .item(
                    SettingItem::new("Copy after a pick", copy_field)
                        .description("The format a picked colour is copied in."),
                )
                .item(
                    SettingItem::new("Upper-case HEX", upper_field)
                        .description("#1E90FF instead of #1e90ff."),
                )
                .item(SettingItem::new("Comma syntax", commas_field).description(
                    "rgb(30, 144, 255) instead of rgb(30 144 255); also RGBA and HSL.",
                ))
                .item(
                    SettingItem::new("History keeps", limit_field)
                        .description("Older colours are dropped; a lower limit applies at once."),
                ),
        )
}

/// "0.3 s", "1 s", "2 s" for a delay in milliseconds.
fn delay_label(ms: i64) -> SharedString {
    format!("{} s", ms as f64 / 1000.0).into()
}

/// The reset button's label with the number of saved entries.
fn reset_label(saved: usize) -> String {
    format!("Reset all volumes ({saved} saved)")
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
        ThemeMode::System => "System".into(),
        ThemeMode::Light => "Light".into(),
        ThemeMode::Dark => "Dark".into(),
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
        assert_eq!(reset_label(12), "Reset all volumes (12 saved)");
    }

    #[test]
    fn every_page_has_its_own_sidebar_position_in_order() {
        let positions = SettingsPage::ALL.map(SettingsPage::index);
        assert_eq!(positions, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(SettingsPage::General.index(), 0, "the first page");
        assert_eq!(SettingsPage::Modules.index(), 1);
        assert_eq!(SettingsPage::Processes.index(), 8);
        assert_eq!(SettingsPage::Homebrew.index(), 9, "the last page");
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
            [SettingsPage::General, SettingsPage::Modules],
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
        ] {
            assert_eq!(page_for_feature(id), None, "{id:?}");
        }
    }

    #[test]
    fn check_intervals_read_as_words() {
        assert_eq!(check_label(0), "Off");
        assert_eq!(check_label(1), "Every hour");
        assert_eq!(check_label(6), "Every 6 hours");
        assert_eq!(check_label(24), "Every 24 hours");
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
}
