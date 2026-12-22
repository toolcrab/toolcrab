//! The colour picker's `FeatureUi`: its `[color]` settings, its section, its quick button and
//! its settings page.

use std::rc::Rc;

use gpui::{App, Entity, Global, SharedString, Window};
use serde_json::json;
use toolcrab_core::choice::toggled;
use toolcrab_core::{Command, Settings};
use toolcrab_ui::feature::{
    Action, Done, FeatureUi, HasUi, QuickSpec, Run, SectionContext, SectionSpec,
};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, Presentation, QuickItem, Section, ShowSection, host, key, t};

use super::ColorModel;
use crate::service::format::Format;
use crate::service::settings::{DEFAULT_FORMATS, HISTORY_LIMIT_CHOICES};
use crate::{ColorFeature, ColorHandle, ColorSettings, ID, PICK};

/// The colour state as a GPUI entity, for the section and the quick strip.
pub struct ColorUi(pub Entity<ColorModel>);

impl Global for ColorUi {}

/// The `[color]` section, or its defaults when it is broken (see
/// `ColorSettings::keep_unless_chosen`).
pub fn color_settings(cx: &App) -> ColorSettings {
    host::section::<ColorSettings>(cx, ID)
        .keep_unless_chosen(host::loaded_at_start(cx), host::settings(cx))
}

/// Gives the feature the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = color_settings(cx);
    if let Some(ui) = cx.try_global::<ColorUi>() {
        ui.0.read(cx).handle().set_settings(settings);
    }
}

fn default_names() -> Vec<&'static str> {
    DEFAULT_FORMATS.iter().map(|format| format.name()).collect()
}

/// Whether the section lists `format` now.
pub fn shows_format(format: Format, cx: &App) -> bool {
    color_settings(cx).formats().contains(&format)
}

/// `[color] formats` with `format` listed (`on`) or not.
pub fn formats_after(format: Format, on: bool, cx: &App) -> Vec<String> {
    formats_toggled(&color_settings(cx), format, on)
}

/// `[color] formats` of `settings` with `format` listed (`on`) or not.
fn formats_toggled(settings: &ColorSettings, format: Format, on: bool) -> Vec<String> {
    // Start from what is shown, so unchecking a default format keeps the other defaults.
    let shown: Vec<String> = settings
        .formats()
        .iter()
        .map(|format| format.name().to_string())
        .collect();
    let configured = settings.formats.as_ref().map(|_| shown.as_slice());
    toggled(configured, &default_names(), format.name(), on)
}

/// The colour picker's UI, holding the feature's handle.
pub struct ColorFeatureUi {
    handle: ColorHandle,
}

impl HasUi for ColorFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(ColorFeatureUi {
            handle: self.color_handle(),
        })
    }
}

impl FeatureUi for ColorFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = ColorModel::new(self.handle.clone(), cx);
        cx.set_global(ColorUi(model));
        apply(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("color.section.title"),
            icon: Lucide::Pipette,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        cx.global::<ColorUi>().0.read(cx).wanted_height()
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = cx.global::<ColorUi>().0.clone();
        Some(super::section(
            model,
            host::dispatcher(at.presentation),
            at.presentation,
            window,
            cx,
        ))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: super::QUICK_ID,
            title_key: key!("color.quick.pick.title"),
            rank: 50,
            default: false,
            actions: &["color.pick", "color.pick_status"],
            needs: None,
            automatic_only: false,
        }]
    }

    fn actions(&self, _: &App) -> Vec<Action> {
        vec![Action {
            id: PICK.into(),
            title: t!("color.quick.pick.title").into(),
            icon: Lucide::Pipette,
            toggle: None,
            run: Run::Command(Command::new(PICK, json!({}))),
        }]
    }

    fn run_action(&self, command: Command, from: Presentation, done: Done, cx: &mut App) {
        debug_assert_eq!(command.name, PICK);
        super::pick_from(from, host::dispatcher(from), done, cx);
    }

    fn build_quick(
        &self,
        ids: &[&str],
        _show_section: &ShowSection,
        cx: &mut App,
    ) -> Vec<QuickItem> {
        if !ids.contains(&super::QUICK_ID) {
            return Vec::new();
        }
        vec![super::quick_item(Rc::new(host::dispatch_from_quick), cx)]
    }

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.color"),
            icon: Lucide::Pipette,
            rank: 60,
            groups: Rc::new(|settings, _| page_groups(settings)),
        })
    }

    fn live(&self, _key: &str) -> Option<fn(&mut App)> {
        Some(apply)
    }
}

/// Which formats the section lists, how they are written, what a pick copies and how many
/// colours the history keeps.
fn page_groups(settings: &Settings) -> Vec<Group> {
    let formats = Group::new()
        .title(Text::SettingLabel("color.formats"))
        .rows(Format::ALL.into_iter().map(|format| {
            Row::new(
                Text::Plain(super::logic::format_label(format)),
                Control::Checkbox {
                    setting: "color.formats",
                    read: Rc::new(move |cx| shows_format(format, cx)),
                    write: Rc::new(move |on, cx| json!(formats_after(format, on, cx))),
                },
            )
        }));
    let copy_options = Format::ALL
        .into_iter()
        .map(|format| {
            (
                SharedString::from(format.name()),
                SharedString::from(super::logic::format_label(format)),
            )
        })
        .collect();
    let copy = Control::Dropdown {
        setting: "color.copy_format",
        options: copy_options,
        read: Rc::new(|cx| SharedString::from(color_settings(cx).copy_format().name())),
        write: Rc::new(|value, _| Format::from_name(value).map(|format| json!(format.name()))),
    };
    let limit = history_limit_control(settings);
    let options = Group::new()
        .row(
            Row::new(Text::SettingLabel("color.copy_format"), copy)
                .description(Text::Key(key!("settings.color.copy_format_description"))),
        )
        .row(
            Row::new(
                Text::SettingLabel("color.uppercase_hex"),
                Control::switch("color.uppercase_hex", |cx| color_settings(cx).uppercase_hex),
            )
            .description(Text::Key(key!("settings.color.uppercase_hex_description"))),
        )
        .row(
            Row::new(
                Text::SettingLabel("color.legacy_commas"),
                Control::switch("color.legacy_commas", |cx| color_settings(cx).legacy_commas),
            )
            .description(Text::Key(key!("settings.color.legacy_commas_description"))),
        )
        .row(
            Row::new(Text::SettingLabel("color.history_limit"), limit)
                .description(Text::Key(key!("settings.color.history_limit_description"))),
        );
    vec![formats, options]
}

/// The history size dropdown: the sizes offered, the one in `settings` among them, showing the
/// size in use (`color_settings`), which differs after a config file that failed to load.
fn history_limit_control(settings: &Settings) -> Control {
    let saved = host::read_section::<ColorSettings>(settings, ID).0;
    let mut limit = Control::integers(
        "color.history_limit",
        HISTORY_LIMIT_CHOICES,
        saved.history_limit() as i64,
        |limit| limit.to_string(),
    );
    if let Control::Dropdown { read, .. } = &mut limit {
        *read = Rc::new(|cx| SharedString::from(color_settings(cx).history_limit().to_string()));
    }
    limit
}

#[cfg(test)]
mod tests {
    use toolcrab_core::Feature;
    use toolcrab_ui::testing::{TestSettings, check_actions, quiet_host};

    use super::*;

    fn with_formats(formats: Option<&[&str]>) -> ColorSettings {
        ColorSettings {
            formats: formats.map(|list| list.iter().map(|name| name.to_string()).collect()),
            ..ColorSettings::default()
        }
    }

    #[gpui::test]
    fn its_one_action_picks_a_colour(cx: &mut gpui::TestAppContext) {
        let feature = ColorFeature::default();
        let actions = cx.update(|cx| feature.ui().actions(cx));
        assert_eq!(actions.len(), 1);
        assert_eq!(
            (actions[0].id.as_ref(), &actions[0].toggle),
            ("color.pick", &None)
        );
        check_actions(&actions, &feature.commands());
    }

    /// The commands sent, and how often the panels were closed.
    #[derive(Default)]
    struct Seen(Vec<String>, usize);

    impl Global for Seen {}

    #[gpui::test]
    fn the_action_picks_once_the_panels_had_time_to_close(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        for (from, closed) in [(Presentation::Popover, 1), (Presentation::Window, 0)] {
            let told = Rc::new(Cell::new(None));
            cx.update(|cx| {
                cx.set_global(Seen::default());
                cx.set_global(host::Host {
                    leaves_panels: |name| name == PICK,
                    close_panels: |cx| cx.global_mut::<Seen>().1 += 1,
                    dispatch: |command, cx| {
                        cx.global_mut::<Seen>().0.push(command.name);
                        false
                    },
                    ..quiet_host()
                });
                let tell = told.clone();
                let done = Box::new(move |ok, _: &mut App| tell.set(Some(ok)));
                let command = Command::new(PICK, json!({}));
                let ui = ColorFeature::default().ui();
                ui.run_action(command, from, done, cx);
                assert_eq!(cx.global::<Seen>().1, closed);
            });
            let delay = crate::PANEL_CLOSE_DELAY;
            cx.executor()
                .advance_clock(delay - std::time::Duration::from_millis(1));
            cx.run_until_parked();
            assert_eq!(told.get(), None, "still closing");
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(1));
            cx.run_until_parked();
            assert_eq!(told.get(), Some(false), "the pick's own answer");
            assert_eq!(cx.read(|cx| cx.global::<Seen>().0.clone()), [PICK]);
        }
    }

    #[test]
    fn default_names_are_the_default_formats_in_order() {
        assert_eq!(default_names(), ["hex", "rgb", "hsl"]);
    }

    #[test]
    fn toggling_without_a_saved_list_starts_from_the_defaults() {
        let settings = with_formats(None);
        assert_eq!(
            formats_toggled(&settings, Format::Hsl, false),
            ["hex", "rgb"]
        );
        let added = formats_toggled(&settings, Format::Oklch, true);
        assert_eq!(added.first().map(String::as_str), Some("hex"));
        assert_eq!(added.last().map(String::as_str), Some(Format::Oklch.name()));
        assert_eq!(added.len(), 4);
    }

    #[test]
    fn toggling_a_saved_list_keeps_its_order_and_drops_unknown_words() {
        let settings = with_formats(Some(&["rgb", "nonsense", "hex"]));
        assert_eq!(formats_toggled(&settings, Format::Rgb, false), ["hex"]);
        assert_eq!(
            formats_toggled(&settings, Format::Hsl, true),
            ["rgb", "hex", "hsl"]
        );
    }

    #[test]
    fn turning_on_a_shown_format_or_off_a_hidden_one_changes_nothing() {
        let settings = with_formats(Some(&["hex"]));
        assert_eq!(formats_toggled(&settings, Format::Hex, true), ["hex"]);
        assert_eq!(formats_toggled(&settings, Format::Rgb, false), ["hex"]);
    }

    #[test]
    fn a_saved_empty_list_toggles_from_the_shown_defaults() {
        let settings = with_formats(Some(&[]));
        assert_eq!(
            formats_toggled(&settings, Format::Rgb, false),
            ["hex", "hsl"]
        );
    }

    #[test]
    fn unchecking_the_last_format_saves_an_empty_list() {
        let settings = with_formats(Some(&["tuple"]));
        assert!(formats_toggled(&settings, Format::Tuple, false).is_empty());
    }

    /// Whether the test host's settings loaded at start.
    struct Loaded(bool);

    impl Global for Loaded {}

    fn test_host() -> host::Host {
        host::Host {
            loaded_at_start: |cx| cx.global::<Loaded>().0,
            ..quiet_host()
        }
    }

    #[gpui::test]
    fn the_history_size_shows_the_size_in_use(cx: &mut gpui::TestAppContext) {
        let shown = |settings: Settings, loaded: bool, cx: &mut gpui::TestAppContext| {
            let Control::Dropdown { options, read, .. } = history_limit_control(&settings) else {
                panic!("a dropdown");
            };
            let value = cx.update(|cx| {
                cx.set_global(test_host());
                cx.set_global(TestSettings(settings));
                cx.set_global(Loaded(loaded));
                read(cx).to_string()
            });
            assert!(
                options.iter().any(|(option, _)| option.as_ref() == value),
                "{value} is offered"
            );
            value
        };
        let limit = |limit: i64| {
            let mut settings = Settings::default();
            settings.set_key(ID, "history_limit", limit);
            settings
        };
        assert_eq!(shown(Settings::default(), true, cx), "50", "the default");
        assert_eq!(
            shown(Settings::default(), false, cx),
            "500",
            "after a failed load"
        );
        assert_eq!(shown(limit(25), false, cx), "25", "set since a failed load");
        assert_eq!(shown(limit(25), true, cx), "25", "saved");
        assert_eq!(
            shown(limit(75), false, cx),
            "75",
            "a size not among the choices"
        );
        assert_eq!(shown(limit(0), true, cx), "1", "below the smallest");
        let mut typo = Settings::default();
        typo.set_key(ID, "history_limit", "many");
        assert_eq!(shown(typo, true, cx), "500", "not a number");
    }
}
