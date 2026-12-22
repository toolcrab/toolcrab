//! The timer's `FeatureUi`: its `[timer]` settings, its section, its quick item, its widget
//! and its settings page.

use std::rc::Rc;

use gpui::{AnyView, App, Entity, Global, SharedString, Subscription, Window};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::setting::Kind;
use toolcrab_platform::{Capability, TrayMark};
use toolcrab_ui::feature::{
    Action, Automatic, FeatureUi, HasUi, OnChange, QuickSpec, Run, SectionContext, SectionSpec,
    WidgetSpec,
};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, QuickItem, QuickShape, Section, ShowSection, host, key, t, tn};

use super::{QUICK_ID, TimerModel};
use crate::service::retention::KeepDone;
use crate::{ID, START, TimerFeature, TimerHandle, TimerSettings};

/// The timers as a GPUI entity, for the section and the quick strip.
pub struct TimerUi(pub Entity<TimerModel>);

impl Global for TimerUi {}

/// The `[timer]` section, or its defaults when it is broken (see
/// `TimerSettings::keep_unless_chosen`).
pub fn timer_settings(cx: &App) -> TimerSettings {
    host::section::<TimerSettings>(cx, ID)
        .keep_unless_chosen(host::loaded_at_start(cx), host::settings(cx))
}

/// Gives the feature and the model the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = timer_settings(cx);
    if let Some(ui) = cx.try_global::<TimerUi>() {
        let model = ui.0.clone();
        model.update(cx, |model, cx| model.set_settings(settings, cx));
    }
}

/// The presets as the settings field shows them: "5, 10, 15, 25, 45".
pub fn presets_text(cx: &App) -> String {
    timer_settings(cx)
        .presets()
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Reads "5, 10, 25" (commas or spaces); words that are not whole minutes are skipped.
pub fn parse_presets(text: &str) -> Vec<i64> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|word| word.trim().parse::<i64>().ok())
        .collect()
}

/// `[timer] presets` for the settings field's `text`: the presets the timer uses for it
/// (`TimerSettings::presets`), so a word out of range, a repeat or an empty field never
/// makes the field refuse.
pub fn presets_value(text: &str) -> Vec<u64> {
    TimerSettings {
        presets: parse_presets(text),
        ..TimerSettings::default()
    }
    .presets()
}

/// One action per preset of `settings`, that starts a timer this long.
fn start_actions(settings: &TimerSettings) -> Vec<Action> {
    settings
        .presets()
        .into_iter()
        .map(|minutes| Action {
            id: format!("{START}.{}", minutes * 60).into(),
            title: tn!("timer.section.preset_tooltip", minutes).into(),
            icon: Lucide::Timer,
            toggle: None,
            run: Run::Command(Command::new(
                START,
                json!({ "duration": format!("{minutes}m") }),
            )),
        })
        .collect()
}

const DEFAULT_MINUTES: &str = "default_minutes";

/// The range of `[timer] default_minutes` in this crate's settings.
fn default_minutes_range() -> (i64, i64) {
    let spec = crate::settings()
        .into_iter()
        .find(|spec| spec.key == DEFAULT_MINUTES)
        .unwrap_or_else(|| panic!("`timer.{DEFAULT_MINUTES}` is a timer setting"));
    match spec.kind {
        Kind::Integer { min, max } => (min, max),
        _ => panic!("`timer.{DEFAULT_MINUTES}` is an integer setting"),
    }
}

/// `[timer] default_minutes` for the number field's `minutes`: rounded and kept within the
/// setting's range, as the field takes any number typed.
fn default_minutes(minutes: f64) -> i64 {
    let (min, max) = default_minutes_range();
    minutes.round().clamp(min as f64, max as f64) as i64
}

fn has_timers(cx: &App) -> bool {
    !cx.global::<TimerUi>()
        .0
        .read(cx)
        .handle()
        .shared()
        .timers()
        .is_empty()
}

/// The timer's UI, holding the feature's handle.
pub struct TimerFeatureUi {
    handle: TimerHandle,
}

impl HasUi for TimerFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(TimerFeatureUi {
            handle: self.timer_handle(),
        })
    }
}

impl FeatureUi for TimerFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = TimerModel::new(self.handle.clone(), cx);
        cx.set_global(TimerUi(model));
        apply(cx);
    }

    /// "Timer done" goes to a system notification while no island is connected.
    fn posts_notifications(&self, cx: &App) -> Option<bool> {
        super::notifications_need(
            std::env::consts::OS,
            host::is_running(cx, ID),
            self.handle.shared().island_connected(),
        )
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("timer.section.title"),
            icon: Lucide::Timer,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        cx.global::<TimerUi>().0.read(cx).wanted_height()
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = cx.global::<TimerUi>().0.clone();
        Some(super::section(
            model,
            host::dispatcher(at.presentation),
            window,
            cx,
        ))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: QUICK_ID,
            title_key: key!("timer.quick.title"),
            rank: 80,
            default: false,
            actions: &[
                "timer.start",
                "timer.pause",
                "timer.resume",
                "timer.cancel",
                "timer.dismiss",
            ],
            needs: None,
            automatic_only: false,
        }]
    }

    fn quick_shape(&self, id: &str) -> QuickShape {
        if id != QUICK_ID {
            return QuickShape::TOGGLE;
        }
        super::logic::quick_item_shape(false.into())
    }

    fn quick_shape_now(&self, id: &str, cx: &App) -> QuickShape {
        if id != QUICK_ID {
            return QuickShape::TOGGLE;
        }
        super::logic::quick_item_shape(has_timers(cx).into())
    }

    fn actions(&self, cx: &App) -> Vec<Action> {
        start_actions(&timer_settings(cx))
    }

    fn build_quick(
        &self,
        ids: &[&str],
        show_section: &ShowSection,
        cx: &mut App,
    ) -> Vec<QuickItem> {
        if !ids.contains(&QUICK_ID) {
            return Vec::new();
        }
        let model = cx.global::<TimerUi>().0.clone();
        vec![super::quick_item(
            model,
            Rc::new(host::dispatch_from_quick),
            show_section.clone(),
            cx,
        )]
    }

    fn automatic_quick(&self, cx: &App) -> Vec<Automatic> {
        if !has_timers(cx) {
            return Vec::new();
        }
        vec![Automatic {
            id: QUICK_ID,
            widget: Some("timer"),
        }]
    }

    fn widgets(&self) -> Vec<WidgetSpec> {
        vec![WidgetSpec {
            name: "timer",
            title: "Timer",
            title_key: key!("widgets.title.timer"),
            rank: 50,
            home_default: false,
            needs: None,
        }]
    }

    fn build_widget(
        &self,
        name: &str,
        show_section: &ShowSection,
        cx: &mut App,
    ) -> Option<AnyView> {
        if name != "timer" {
            return None;
        }
        let model = cx.global::<TimerUi>().0.clone();
        Some(super::widget(
            model,
            Rc::new(host::dispatch),
            show_section.clone(),
            cx,
        ))
    }

    fn tray_mark(&self, cx: &App) -> Option<TrayMark> {
        cx.try_global::<TimerUi>()?
            .0
            .read(cx)
            .handle()
            .shared()
            .tray_mark()
    }

    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = cx.global::<TimerUi>().0.clone();
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.timer"),
            icon: Lucide::Timer,
            rank: 80,
            groups: Rc::new(|_, _| page_groups()),
        })
    }

    fn live(&self, _key: &str) -> Option<fn(&mut App)> {
        Some(apply)
    }
}

fn keep_label(keep: KeepDone) -> String {
    match keep {
        KeepDone::Hour => t!("settings.timer.keep_hour"),
        KeepDone::Day => t!("settings.timer.keep_day"),
        KeepDone::Week => t!("settings.timer.keep_week"),
        KeepDone::Forever => t!("settings.timer.keep_forever"),
    }
}

/// The end sound, the quick button's default, the presets and how long finished timers stay.
fn page_groups() -> Vec<Group> {
    let (min, max) = default_minutes_range();
    let default_field = Control::Number {
        setting: "timer.default_minutes",
        min: min as f64,
        max: max as f64,
        step: 1.0,
        read: Rc::new(|cx| timer_settings(cx).default_duration().as_secs() as f64 / 60.0),
        write: Rc::new(|minutes, _| json!(default_minutes(minutes))),
    };
    let presets_field = Control::Input {
        setting: "timer.presets",
        read: Rc::new(|cx| SharedString::from(presets_text(cx))),
        write: Rc::new(|text, _| json!(presets_value(text))),
    };
    let keep_options = KeepDone::ALL
        .into_iter()
        .map(|keep| {
            (
                SharedString::from(keep.as_config()),
                SharedString::from(keep_label(keep)),
            )
        })
        .collect();
    let keep_field = Control::words("timer.keep_done", keep_options, |cx| {
        SharedString::from(timer_settings(cx).keep_done().as_config())
    });
    vec![
        Group::new()
            .row(
                Row::new(
                    Text::SettingLabel("timer.sound"),
                    Control::switch("timer.sound", |cx| timer_settings(cx).sound),
                )
                .description(Text::Key(key!("settings.timer.sound_description")))
                .needs(Some(Capability::SystemSound)),
            )
            .row(
                Row::new(Text::SettingLabel("timer.default_minutes"), default_field).description(
                    Text::Key(key!("settings.timer.default_minutes_description")),
                ),
            )
            .row(
                Row::new(Text::SettingLabel("timer.presets"), presets_field)
                    .description(Text::Key(key!("settings.timer.presets_description"))),
            )
            .row(
                Row::new(Text::SettingLabel("timer.keep_done"), keep_field)
                    .description(Text::Key(key!("settings.timer.keep_done_description"))),
            ),
    ]
}

#[cfg(test)]
mod tests {
    use toolcrab_core::Feature;
    use toolcrab_ui::testing::check_actions;

    use super::*;
    use crate::service::duration::parse_duration;

    /// The ids of the actions for `presets`, each checked against the timer's commands and
    /// against the time its id tells.
    fn started(presets: &[i64]) -> Vec<String> {
        let actions = start_actions(&TimerSettings {
            presets: presets.to_vec(),
            ..TimerSettings::default()
        });
        check_actions(&actions, &TimerFeature::default().commands());
        for action in &actions {
            let Run::Command(command) = &action.run else {
                panic!("{} runs a command", action.id);
            };
            let duration = parse_duration(command.args["duration"].as_str().unwrap()).unwrap();
            assert_eq!(action.id, format!("timer.start.{}", duration.as_secs()));
        }
        actions.iter().map(|action| action.id.to_string()).collect()
    }

    #[test]
    fn each_preset_is_one_start_action_at_the_edges_of_the_range_too() {
        assert_eq!(started(&[5]), ["timer.start.300"]);
        assert_eq!(started(&[1440, 1]), ["timer.start.86400", "timer.start.60"]);
        let most: Vec<i64> = (1..=crate::MAX_PRESETS as i64).collect();
        assert_eq!(started(&most).len(), crate::MAX_PRESETS);
        let more: Vec<i64> = (1..=crate::MAX_PRESETS as i64 + 1).collect();
        assert_eq!(started(&more), started(&most), "one too many is left out");
    }

    #[test]
    fn an_invalid_or_repeated_preset_gives_no_action_and_none_left_gives_the_defaults() {
        assert_eq!(started(&[0, -5, 1441, i64::MAX, 7, 7]), ["timer.start.420"]);
        let defaults = started(&crate::DEFAULT_PRESETS);
        assert_eq!(defaults.len(), crate::DEFAULT_PRESETS.len());
        assert_eq!(started(&[]), defaults);
        assert_eq!(started(&[0]), defaults);
    }

    #[test]
    fn a_start_action_says_how_long() {
        let title = |minutes| {
            let settings = TimerSettings {
                presets: vec![minutes],
                ..TimerSettings::default()
            };
            start_actions(&settings)[0].title.to_string()
        };
        assert_eq!(title(5), "Start a 5 minute timer");
        assert_eq!(title(1), "Start a 1 minute timer");
    }

    #[test]
    fn preset_text_reads_commas_and_spaces_and_skips_words() {
        assert_eq!(parse_presets("5, 10,15  25"), [5, 10, 15, 25]);
        assert_eq!(parse_presets("5m, x, 7"), [7]);
        assert!(parse_presets("").is_empty());
        assert!(parse_presets(" , ,, ").is_empty());
        assert_eq!(parse_presets("-3, 0, 2.5, 9"), [-3, 0, 9]);
    }

    #[test]
    fn presets_value_keeps_the_range_edges_and_drops_what_is_outside() {
        assert_eq!(presets_value("0, 1, 1440, 1441"), [1, 1440]);
        assert_eq!(presets_value("-5, 30"), [30]);
    }

    #[test]
    fn presets_value_drops_repeats_and_keeps_at_most_the_maximum() {
        assert_eq!(presets_value("10, 5, 10, 5"), [10, 5]);
        let many = presets_value("1 2 3 4 5 6 7 8 9 10");
        assert_eq!(many, (1..=crate::MAX_PRESETS as u64).collect::<Vec<_>>());
    }

    #[test]
    fn presets_value_falls_back_to_the_defaults_when_nothing_is_left() {
        let defaults: Vec<u64> = crate::DEFAULT_PRESETS.iter().map(|m| *m as u64).collect();
        assert_eq!(presets_value(""), defaults);
        assert_eq!(presets_value("x, 0, 2000"), defaults);
    }

    #[test]
    fn default_minutes_range_is_the_registry_range() {
        assert_eq!(default_minutes_range(), (1, 1440));
    }

    #[test]
    fn default_minutes_rounds_and_keeps_within_the_range() {
        assert_eq!(default_minutes(25.0), 25);
        assert_eq!(default_minutes(24.5), 25);
        assert_eq!(default_minutes(24.49), 24);
        assert_eq!(default_minutes(1.0), 1);
        assert_eq!(default_minutes(0.4), 1);
        assert_eq!(default_minutes(-30.0), 1);
        assert_eq!(default_minutes(1440.0), 1440);
        assert_eq!(default_minutes(1440.6), 1440);
        assert_eq!(default_minutes(1e9), 1440);
    }
}
