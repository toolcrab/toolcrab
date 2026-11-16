//! The settings window: one normal window with a sidebar of pages made of setting rows.

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, Global, PromptLevel, SharedString, Subscription, TitlebarOptions,
    Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, px, size,
};
use gpui_component::button::Button;
use gpui_component::setting::{
    SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_component::{ActiveTheme, Disableable, Root, Sizable, v_flex};
use toolcrab_core::ThemeMode;

use toolcrab_audio::SortMode;
use toolcrab_audio::service::NEVER_CONTROLLED;
use toolcrab_clipboard::ClipboardSettings;
use toolcrab_ui::tokens;

use crate::{AudioUi, Features, settings, theme};

/// The open settings window, so a second request raises it instead of opening another.
#[derive(Clone)]
struct SettingsWindow(WindowHandle<Root>, Entity<SettingsView>);

impl Global for SettingsWindow {}

/// Settings pages other windows open directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Clipboard,
    Audio,
    Island,
    Color,
    Monitor,
    Timer,
    Processes,
}

impl SettingsPage {
    /// Position in the sidebar: General, Modules, Clipboard, Audio, Island (see
    /// `SettingsView::render`).
    fn index(self) -> usize {
        match self {
            SettingsPage::General => 0,
            SettingsPage::Clipboard => 2,
            SettingsPage::Audio => 3,
            SettingsPage::Island => 4,
            SettingsPage::Color => 5,
            SettingsPage::Monitor => 6,
            SettingsPage::Timer => 7,
            SettingsPage::Processes => 8,
        }
    }
}

/// Shows the settings window on `page`, opening it if needed, and brings the app to the front.
pub fn show(page: SettingsPage, cx: &mut App) {
    // An Accessory app is not active by default, so its new window would open behind others.
    cx.activate(true);

    if let Some(SettingsWindow(window, view)) = cx.try_global::<SettingsWindow>().cloned()
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        view.update(cx, |view, cx| view.go_to(page, cx));
        return;
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(tokens::SETTINGS_WIDTH), px(tokens::SETTINGS_HEIGHT)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Toolcrab Settings".into()),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: true,
        ..Default::default()
    };
    let mut created = None;
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| SettingsView {
            page,
            generation: 0,
            _appearance: theme::follow_system(window),
            // The Accessibility state is read on every redraw; coming back from System
            // Settings activates this window, which redraws it.
            _activation: cx.observe_window_activation(window, |_, _, cx| cx.notify()),
        });
        created = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    match (opened, created) {
        (Ok(window), Some(view)) => cx.set_global(SettingsWindow(window, view)),
        (Err(error), _) => eprintln!("toolcrab: cannot open settings: {error:#}"),
        (Ok(_), None) => {}
    }
}

struct SettingsView {
    page: SettingsPage,
    /// Part of the settings element's id. gpui-component keeps the selected page in state keyed
    /// by that id, so a new id is how an open window jumps to another page.
    generation: usize,
    _appearance: Subscription,
    _activation: Subscription,
}

impl SettingsView {
    fn go_to(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        self.page = page;
        self.generation += 1;
        cx.notify();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = SharedString::from(format!("settings-{}", self.generation));
        gpui::div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                Settings::new(id)
                    .sidebar_width(px(tokens::SETTINGS_SIDEBAR))
                    .default_selected_index(SelectIndex {
                        page_ix: self.page.index(),
                        group_ix: None,
                    })
                    .page(general_page())
                    .page(modules_page(cx))
                    .page(clipboard_page(cx))
                    .page(audio_page())
                    .page(island_page(cx))
                    .page(color_page())
                    .page(monitor_page())
                    .page(timer_page())
                    .page(processes_page()),
            )
    }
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

fn general_page() -> SettingPage {
    let theme_options = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
        .into_iter()
        .map(|mode| (theme_value(mode), theme_label(mode)))
        .collect();
    let theme_field = SettingField::dropdown(
        theme_options,
        |cx| theme_value(settings::get(cx).theme),
        |value, cx| {
            let mode = theme_from_value(&value);
            settings::update(cx, |settings| settings.theme = mode);
        },
    );
    SettingPage::new("General")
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
                move |enabled, cx| crate::set_feature_enabled(id, enabled, cx),
            );
            SettingItem::new(feature.name, field).description(feature.description)
        });
    SettingPage::new("Modules").group(SettingGroup::new().items(items))
}

const ACCESSIBILITY_WHY: &str =
    "Pasting needs Accessibility, so Toolcrab may press ⌘V for you in the active app.";

/// The `[clipboard]` settings: paste on choose (a switch) and the rest read-only, which are edited in `config.toml`.
fn clipboard_page(cx: &App) -> SettingPage {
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
    let file_field = SettingField::render(move |_, _, _| {
        let path = path.clone();
        v_flex()
            .gap_1()
            .items_end()
            .child(div().text_xs().child(path_text.clone()))
            .child(
                Button::new("reveal-config")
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
    let access_field = SettingField::render(|_, _, _| {
        if toolcrab_platform::accessibility_granted() {
            return div()
                .text_xs()
                .child("Accessibility: allowed")
                .into_any_element();
        }
        v_flex()
            .gap_1()
            .items_end()
            .child(div().text_xs().child(ACCESSIBILITY_WHY))
            .child(
                Button::new("allow-accessibility")
                    .label("Allow in System Settings…")
                    .small()
                    .tooltip("Shows the system's Accessibility prompt for Toolcrab")
                    .on_click(|_, _, _| {
                        toolcrab_platform::request_accessibility();
                    }),
            )
            .into_any_element()
    });
    SettingPage::new("Clipboard").group(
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

/// The apps whose volume Toolcrab never changes, and a reset of every remembered volume.
fn audio_page() -> SettingPage {
    let never: Vec<String> = NEVER_CONTROLLED
        .iter()
        .map(|(bundle_id, reason)| format!("{bundle_id}: {reason}"))
        .collect();
    let never_field = SettingField::render(move |_, _, _| {
        v_flex()
            .gap_1()
            .text_xs()
            .children(never.iter().map(|line| div().child(line.clone())))
    });
    let reset_field = SettingField::render(|_, _, cx| {
        let running = cx.global::<Features>().0.is_running("audio");
        let saved = cx.global::<AudioUi>().0.read(cx).handle().saved_count();
        Button::new("reset-volumes")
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
    let order_field = SettingField::render(|_, _, cx| {
        let manual = !crate::audio_settings(cx).order.is_empty();
        Button::new("reset-mixer-order")
            .label("Reset to automatic order")
            .small()
            .disabled(!manual)
            .on_click(|_, window, cx| {
                crate::reset_mixer_order(cx);
                window.refresh();
            })
    });
    SettingPage::new("Audio").group(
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
fn island_page(cx: &App) -> SettingPage {
    let hover_field = SettingField::switch(
        |cx| crate::island::island_settings(cx).open_on_hover,
        crate::island::set_open_on_hover,
    );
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
        let delay_field = SettingField::dropdown(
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
    SettingPage::new("Island")
        .group(quick_group(
            crate::quick::Place::Island,
            "Quick strip in the island",
        ))
        .group(shown)
        .group(closed)
        .group(behaviour)
        .group(
            SettingGroup::new()
                .item(SettingItem::new("Open on hover", hover_field).description(
                    "Off: the island opens only on a click or the hotkey. Turn the island \
                     itself on or off in Modules.",
                ))
                .item(SettingItem::new("Hotkey", hotkey_field).description(
                    "Opens the island from any app. Set it as `[island] hotkey` in the config \
                 file (for example \"ctrl+opt+cmd+i\"), then restart Toolcrab.",
                )),
        )
}

/// The `[timer]` settings: the end sound, the quick button's default and the presets.
fn timer_page() -> SettingPage {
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
    let presets_field = SettingField::input(
        |cx| SharedString::from(crate::timer::presets_text(cx)),
        |text, cx| crate::timer::set_presets(&text, cx),
    );
    SettingPage::new("Timer").group(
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
    SettingPage::new("Processes").group(SettingGroup::new().item(
        SettingItem::new("Let agents stop processes (MCP)", agent_field).description(
            "An agent could end a process with unsaved work in it. Takes effect when the \
             agent's MCP server starts again; the CLI may always stop.",
        ),
    ))
}

/// The `[monitor]` settings: whether the local model runners are asked.
fn monitor_page() -> SettingPage {
    let models_field = SettingField::switch(
        |cx| crate::monitor::monitor_settings(cx).models,
        crate::monitor::set_models,
    );
    SettingPage::new("Monitor").group(SettingGroup::new().item(
        SettingItem::new("Show loaded local models (Ollama, LM Studio)", models_field).description(
            "Asks the runners on this Mac (127.0.0.1) which models are loaded, only while \
                     the monitor is on screen. Nothing is loaded or unloaded.",
        ),
    ))
}

/// The `[color]` settings: which formats the section lists, how they are written, what a pick
/// copies and how many colours the history keeps. Each change applies at once.
fn color_page() -> SettingPage {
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
    let copy_field = SettingField::dropdown(
        copy_options,
        |cx| SharedString::from(crate::color::color_settings(cx).copy_format().name()),
        |value, cx| {
            if let Some(format) = Format::from_name(&value) {
                crate::color::set_copy_format(format, cx);
            }
        },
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
    let limit_field = SettingField::dropdown(
        limit_options,
        |cx| SharedString::from(crate::color::color_settings(cx).history_limit().to_string()),
        |value, cx| {
            if let Ok(limit) = value.parse::<i64>() {
                crate::color::set_history_limit(limit, cx);
            }
        },
    );
    SettingPage::new("Colour").group(formats).group(
        SettingGroup::new()
            .item(
                SettingItem::new("Copy after a pick", copy_field)
                    .description("The format a picked colour is copied in."),
            )
            .item(
                SettingItem::new("Upper-case HEX", upper_field)
                    .description("#1E90FF instead of #1e90ff."),
            )
            .item(
                SettingItem::new("Comma syntax", commas_field).description(
                    "rgb(30, 144, 255) instead of rgb(30 144 255); also RGBA and HSL.",
                ),
            )
            .item(
                SettingItem::new("History keeps", limit_field)
                    .description("Older colours are dropped; a lower limit applies at once."),
            ),
    )
}

/// "0.3 s", "1 s", "2 s" for a delay in milliseconds.
fn delay_label(ms: i64) -> SharedString {
    let seconds = ms as f64 / 1000.0;
    if seconds.fract() == 0.0 {
        format!("{seconds:.0} s").into()
    } else {
        format!("{seconds:.1} s").into()
    }
}

/// The reset button's label with the number of saved entries.
fn reset_label(saved: usize) -> String {
    format!("Reset all volumes ({saved} saved)")
}

/// Shows an alert on the settings window, or prints the message when it is closed.
pub fn show_error(message: &str, detail: &str, cx: &mut App) {
    if let Some(SettingsWindow(window, _)) = cx.try_global::<SettingsWindow>().cloned()
        && window
            .update(cx, |_, window, cx| {
                // The only answer is "OK", so the answer channel is not needed.
                drop(window.prompt(PromptLevel::Critical, message, Some(detail), &["OK"], cx));
            })
            .is_ok()
    {
        return;
    }
    eprintln!("toolcrab: {message}: {detail}");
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
    }

    #[test]
    fn reset_label_counts_the_saved_entries() {
        assert_eq!(reset_label(0), "Reset all volumes (0 saved)");
        assert_eq!(reset_label(1), "Reset all volumes (1 saved)");
        assert_eq!(reset_label(12), "Reset all volumes (12 saved)");
    }

    #[test]
    fn every_page_has_its_own_sidebar_position() {
        let pages = [
            SettingsPage::General,
            SettingsPage::Clipboard,
            SettingsPage::Audio,
            SettingsPage::Island,
        ];
        assert_eq!(pages.map(SettingsPage::index), [0, 2, 3, 4], "1 is Modules");
    }

    #[test]
    fn unknown_dropdown_value_falls_back_to_system() {
        for value in ["", "Dark", "purple", " light"] {
            assert_eq!(theme_from_value(value), ThemeMode::System, "{value:?}");
        }
    }
}
