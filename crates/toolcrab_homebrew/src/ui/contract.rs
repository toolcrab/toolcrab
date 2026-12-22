//! The Homebrew feature's place in the app (`FeatureUi`): its `[homebrew]` settings, its
//! section, its attention items, its sidebar badge and its settings page.

use std::rc::Rc;

use gpui::{App, Global, SharedString, Subscription, Window};
use serde_json::json;
use toolcrab_ui::attention::{Action, Item, Target, Tone};
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, SectionContext, SectionSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, Section, host, key, t, tn};

use super::HomebrewModel;
use crate::service::interval_from_hours;
use crate::{CHECK_CHOICES, HomebrewFeature, HomebrewHandle, HomebrewSettings, ID};

/// The Homebrew state as a GPUI entity, for the section, the sidebar badge and the attention
/// indicator.
pub struct HomebrewUi(pub gpui::Entity<HomebrewModel>);

impl Global for HomebrewUi {}

/// The `[homebrew]` section, or its defaults when it is broken.
pub fn homebrew_settings(cx: &App) -> HomebrewSettings {
    host::section(cx, ID)
}

/// Gives the worker the saved interval (at start and after every change).
pub fn apply(cx: &mut App) {
    let interval = interval_from_hours(homebrew_settings(cx).check_every_hours);
    if let Some(ui) = cx.try_global::<HomebrewUi>() {
        ui.0.read(cx).handle().shared().set_interval(interval);
    }
}

/// The top-level packages with an update (dependencies left out), while the feature runs;
/// `None` when it is off.
pub fn upgradable(cx: &App) -> Option<usize> {
    if !host::is_running(cx, ID) {
        return None;
    }
    let ui = cx.try_global::<HomebrewUi>()?;
    Some(
        ui.0.read(cx)
            .handle()
            .shared()
            .state()
            .upgradable_top_level(),
    )
}

/// Homebrew's items: an error when the last check failed, else "N Homebrew updates" when
/// `show_updates` and there are any. `upgradable` is `None` while the feature is off.
pub fn homebrew_items(
    upgradable: Option<usize>,
    check_failed: bool,
    show_updates: bool,
) -> Vec<Item> {
    let Some(count) = upgradable else {
        return Vec::new();
    };
    let item = |id, count, tone, text: String| Item {
        source: ID,
        id,
        count,
        file: None,
        agent: None,
        tone,
        text,
        target: Target::Tool(ID),
        activity: None,
        action: Some(Action {
            label: key!("attention.action.open_homebrew"),
            command: None,
        }),
        dismissible: tone == Tone::Info,
        version: None,
    };
    if check_failed {
        return vec![item(
            "homebrew.check_failed",
            None,
            Tone::Error,
            t!("attention.homebrew.check_failed"),
        )];
    }
    match count {
        0 => Vec::new(),
        _ if !show_updates => Vec::new(),
        count => vec![item(
            "homebrew.updates",
            Some(count as u64),
            Tone::Info,
            tn!("attention.homebrew.updates", count as u64),
        )],
    }
}

/// "Off", "Every hour", "Every 6 hours".
fn check_label(hours: u32) -> SharedString {
    match hours {
        0 => t!("settings.homebrew.check_off").into(),
        1 => t!("settings.homebrew.check_hourly").into(),
        hours => tn!("settings.homebrew.check_every", u64::from(hours)).into(),
    }
}

/// What applies a stored change of `[homebrew] key`.
fn live_for(key: &str) -> Option<fn(&mut App)> {
    let nothing: fn(&mut App) = |_| {};
    match key {
        // Every window is redrawn after a change, which applies the attention switch.
        "attention" => Some(nothing),
        "check_every_hours" => Some(apply),
        _ => None,
    }
}

pub struct HomebrewFeatureUi {
    handle: HomebrewHandle,
}

impl HasUi for HomebrewFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(HomebrewFeatureUi {
            handle: self.homebrew_handle(),
        })
    }
}

impl FeatureUi for HomebrewFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = HomebrewModel::new(self.handle.clone(), cx);
        cx.set_global(HomebrewUi(model));
        apply(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("homebrew.section.title"),
            icon: Lucide::Package,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        cx.global::<HomebrewUi>().0.read(cx).wanted_height()
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = cx.global::<HomebrewUi>().0.clone();
        Some(super::section(model, at.presentation, window, cx))
    }

    fn attention_rank(&self) -> u32 {
        10
    }

    fn attention(&self, cx: &App) -> Vec<Item> {
        let state = cx
            .try_global::<HomebrewUi>()
            .map(|ui| ui.0.read(cx).handle().shared().state());
        let failed = state.is_some_and(|state| state.check_error.is_some());
        homebrew_items(upgradable(cx), failed, homebrew_settings(cx).attention)
    }

    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = cx.try_global::<HomebrewUi>()?.0.clone();
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    fn badge(&self, cx: &App) -> Option<usize> {
        upgradable(cx)
    }

    fn has_badge(&self) -> bool {
        true
    }

    /// How often to check in the background, and whether updates show in the attention
    /// indicator.
    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.homebrew"),
            icon: Lucide::Package,
            rank: 100,
            groups: Rc::new(|_, _| {
                let options = CHECK_CHOICES
                    .into_iter()
                    .map(|hours| (SharedString::from(hours.to_string()), check_label(hours)))
                    .collect();
                let check = Control::Dropdown {
                    setting: "homebrew.check_every_hours",
                    options,
                    read: Rc::new(|cx| {
                        SharedString::from(homebrew_settings(cx).check_every_hours.to_string())
                    }),
                    write: Rc::new(|value, _| value.parse::<u32>().ok().map(|hours| json!(hours))),
                };
                let attention =
                    Control::switch("homebrew.attention", |cx| homebrew_settings(cx).attention);
                vec![
                    Group::new()
                        .row(
                            Row::new(Text::SettingLabel("homebrew.check_every_hours"), check)
                                .description(Text::Key(key!(
                                    "settings.homebrew.check_description"
                                ))),
                        )
                        .row(
                            Row::new(Text::SettingLabel("homebrew.attention"), attention)
                                .description(Text::Key(key!(
                                    "settings.homebrew.attention_description"
                                ))),
                        ),
                ]
            }),
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        live_for(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homebrew_counts_updates_only_when_allowed_and_a_failure_wins() {
        let texts =
            |items: Vec<Item>| -> Vec<String> { items.into_iter().map(|i| i.text).collect() };
        assert!(homebrew_items(None, true, true).is_empty(), "feature off");
        assert!(homebrew_items(None, false, true).is_empty(), "feature off");
        assert!(homebrew_items(Some(0), false, true).is_empty());
        assert!(homebrew_items(Some(0), false, false).is_empty());
        assert_eq!(
            texts(homebrew_items(Some(1), false, true)),
            ["1 Homebrew update"]
        );
        assert_eq!(
            texts(homebrew_items(Some(12), false, true)),
            ["12 Homebrew updates"]
        );
        assert!(
            homebrew_items(Some(12), false, false).is_empty(),
            "setting off"
        );
        let failed = homebrew_items(Some(3), true, false);
        assert_eq!(failed.len(), 1, "the error shows even with updates hidden");
        assert_eq!(failed[0].tone, Tone::Error);
        assert_eq!(failed[0].target, Target::Tool(ID));
        assert_eq!(failed[0].id, "homebrew.check_failed");
        assert_eq!(failed[0].count, None);
        assert_eq!(failed[0].text, "The Homebrew check failed");
        assert_eq!(
            homebrew_items(Some(0), true, true).len(),
            1,
            "a failure shows without updates too"
        );
        let updates = homebrew_items(Some(2), false, true);
        assert_eq!(updates[0].tone, Tone::Info);
        assert_eq!(updates[0].id, "homebrew.updates");
        assert_eq!(updates[0].count, Some(2));
        assert_eq!(updates[0].source, "homebrew");
        assert_eq!(updates[0].target, Target::Tool("homebrew"));
        assert_eq!(updates[0].file, None);
    }

    #[test]
    fn the_homebrew_count_takes_its_plural_form() {
        let text = |count| homebrew_items(Some(count), false, true)[0].text.clone();
        assert_eq!(text(1), "1 Homebrew update");
        assert_eq!(text(2), "2 Homebrew updates");
        assert_eq!(text(5), "5 Homebrew updates");
        assert_eq!(text(21), "21 Homebrew updates");
    }

    #[test]
    fn every_check_choice_has_its_label() {
        assert_eq!(check_label(0), "Off");
        assert_eq!(check_label(1), "Every hour");
        assert_eq!(check_label(6), "Every 6 hours");
        assert_eq!(check_label(24), "Every 24 hours");
    }

    #[test]
    fn only_the_known_keys_have_an_apply() {
        assert!(live_for("attention").is_some());
        assert!(live_for("check_every_hours").is_some());
        assert!(live_for("").is_none());
        assert!(live_for("check_every").is_none());
        assert!(live_for("Attention").is_none());
    }
}
