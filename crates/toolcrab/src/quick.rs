//! The quick strip above the tabs, in the popover and the island: the items the user chose
//! (`[popover] quick`, `[island] quick`), built from the running features.

use std::rc::Rc;

use gpui::App;
use toolcrab_core::choice::{chosen, toggled};

use toolcrab_ui::{QuickItem, tokens};

use crate::{AudioUi, AwakeUi, Features, settings};

/// Every quick item with its title, in the order Settings lists them.
pub const ITEMS: [(&str, &str); 9] = [
    (toolcrab_audio::ui::OUTPUT_MUTE_ID, "Mute all sound"),
    (toolcrab_audio::ui::MIC_MUTE_ID, "Mute the microphone"),
    (toolcrab_awake::ui::QUICK_ID, "Keep the Mac awake"),
    (toolcrab_color::ui::QUICK_ID, "Pick a colour"),
    (toolcrab_monitor::ui::GPU_QUICK_ID, "GPU load"),
    (toolcrab_monitor::ui::MEMORY_QUICK_ID, "Memory use"),
    (toolcrab_timer::ui::QUICK_ID, "Timer"),
    (crate::media::QUICK_ID, "Media controls"),
    (toolcrab_audio::ui::OUTPUT_ID, "Output device"),
];

/// Shown when the config does not say: the first three, in this order (the colour picker and
/// the monitor indicators are added by choice).
pub const DEFAULT: [&str; 3] = [ITEMS[0].0, ITEMS[1].0, ITEMS[2].0];

/// Where a strip is shown; the config section that holds its `quick` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Popover,
    Island,
}

impl Place {
    fn section(self) -> &'static str {
        match self {
            Place::Popover => "popover",
            Place::Island => "island",
        }
    }
}

/// The feature an item belongs to.
fn feature_of(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

/// The ids whose feature runs now.
fn available(cx: &App) -> Vec<&'static str> {
    let features = &cx.global::<Features>().0;
    ITEMS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| features.is_running(feature_of(id)))
        .collect()
}

/// `[<place>] quick`, `None` when absent (a list that is not a list counts as absent).
fn configured(place: Place, cx: &App) -> Option<Vec<String>> {
    let section = settings::get(cx).other.get(place.section())?;
    let list = section.get("quick")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
    )
}

/// The ids shown at `place`, in order.
pub fn shown(place: Place, cx: &App) -> Vec<&'static str> {
    chosen(configured(place, cx).as_deref(), &DEFAULT, &available(cx))
}

/// Whether `id` is chosen for `place` (its feature may be off).
pub fn is_chosen(place: Place, id: &str, cx: &App) -> bool {
    chosen(configured(place, cx).as_deref(), &DEFAULT, &[id]).contains(&id)
}

/// Shows or hides `id` at `place`: writes `[<place>] quick` and applies it (the island at
/// once; the popover at its next opening, as opening Settings closes it).
pub fn set_chosen(place: Place, id: &str, on: bool, cx: &mut App) {
    let list = toggled(configured(place, cx).as_deref(), &DEFAULT, id, on);
    settings::update(cx, |settings| {
        settings.set_key(place.section(), "quick", list)
    });
    if place == Place::Island {
        crate::island::reload(cx);
    }
}

/// Saves the order after a drag of the shown items `shown` at `place` (nothing is written
/// when nothing changed). Chosen but hidden ids (their feature is off) keep their places.
pub fn set_order(place: Place, shown: &[gpui::SharedString], cx: &mut App) {
    let current: Vec<String> =
        configured(place, cx).unwrap_or_else(|| DEFAULT.iter().map(|id| id.to_string()).collect());
    let shown: Vec<String> = shown.iter().map(|id| id.to_string()).collect();
    let list = toolcrab_ui::sortable::merge_subset(&current, &shown);
    if list != current {
        settings::update(cx, |settings| {
            settings.set_key(place.section(), "quick", list)
        });
    }
}

/// The widths the items take, for the height functions (every item today is a toggle).
pub fn widths(ids: &[&str]) -> Vec<f32> {
    ids.iter().map(|_| tokens::QUICK_TOGGLE_WIDTH).collect()
}

/// The views of `ids`, in that order.
pub fn build(ids: &[&str], cx: &mut App) -> Vec<QuickItem> {
    let mut items: Vec<QuickItem> = Vec::new();
    if ids.iter().any(|id| feature_of(id) == "audio") {
        let model = cx.global::<AudioUi>().0.clone();
        items.extend(toolcrab_audio::ui::quick_items(model.clone(), cx));
        items.push(toolcrab_audio::ui::output_quick_item(model, cx));
    }
    if ids.contains(&toolcrab_awake::ui::QUICK_ID) {
        let handle = cx.global::<AwakeUi>().0.clone();
        items.push(toolcrab_awake::ui::quick_item(
            handle,
            Rc::new(crate::dispatch),
            cx,
        ));
    }
    if ids.iter().any(|id| feature_of(id) == "monitor") {
        let model = cx.global::<crate::monitor::MonitorUi>().0.clone();
        items.extend(toolcrab_monitor::ui::quick_items(model, cx));
    }
    if ids.contains(&crate::media::QUICK_ID) {
        items.push(crate::media::quick_item(cx));
    }
    if ids.contains(&toolcrab_timer::ui::QUICK_ID) {
        let model = cx.global::<crate::timer::TimerUi>().0.clone();
        items.push(toolcrab_timer::ui::quick_item(
            model,
            Rc::new(crate::dispatch),
            cx,
        ));
    }
    if ids.contains(&toolcrab_color::ui::QUICK_ID) {
        items.push(toolcrab_color::ui::quick_item(
            Rc::new(crate::dispatch),
            Rc::new(crate::color::close_panels),
            cx,
        ));
    }
    let mut ordered = Vec::new();
    for id in ids {
        if let Some(index) = items.iter().position(|item| item.id == *id) {
            ordered.push(items.swap_remove(index));
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_belongs_to_a_feature_and_the_default_is_all_in_order() {
        assert_eq!(feature_of("audio.output_mute"), "audio");
        assert_eq!(feature_of("awake.keep"), "awake");
        assert_eq!(
            DEFAULT,
            ["audio.output_mute", "audio.mic_mute", "awake.keep"]
        );
        assert_eq!(widths(&DEFAULT), [tokens::QUICK_TOGGLE_WIDTH; 3]);
        assert_eq!(feature_of("color.pick"), "color");
        assert!(!DEFAULT.contains(&"color.pick"), "chosen by the user only");
        for id in ["monitor.gpu", "monitor.memory"] {
            assert!(
                !DEFAULT.contains(&id) && ITEMS.iter().any(|(item, _)| *item == id),
                "{id}"
            );
            assert_eq!(feature_of(id), "monitor");
        }
        assert!(ITEMS.iter().any(|(id, _)| *id == "color.pick"));
    }
}
