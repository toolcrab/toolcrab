//! One tab order for the popover and the island: `[general] tab_order`. The popover shows every
//! running section in that order; the island shows the ones `[island] sections` names, in the
//! same order.

use gpui::{App, SharedString};
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::choice::ordered;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::sortable::merge_subset;

use crate::popover::section_ids;
use crate::settings;

pub(crate) const SECTION: &str = "general";
pub(crate) const KEY: &str = "tab_order";

/// `[general] tab_order` for the settings registry; read whenever tabs are drawn or built.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        SECTION,
        KEY,
        "Tab order",
        Kind::List {
            members: Some(section_ids()),
        },
        json!(section_ids()),
        toolcrab_ui::i18n::english(
            "The order of the tabs in the menu-bar panel and the island, and of the tools in the \
             main window; missing ones follow.",
            "The order of the tabs in the %{tray} panel and the island, and of the tools in the \
             main window; missing ones follow.",
        ),
    )
    .elsewhere(toolcrab_ui::i18n::english(
        "drag the tabs in the menu-bar panel or the island",
        "drag the tabs in the %{tray} panel or the island",
    ))
}

fn configured(settings: &Settings) -> Option<Vec<String>> {
    let list = settings.other.get(SECTION)?.get(KEY)?.as_array()?.clone();
    Some(
        list.iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
    )
}

/// Every section id in the user's order (unknown ids dropped, missing ones appended).
pub fn order(cx: &App) -> Vec<&'static str> {
    order_in(settings::get(cx))
}

/// `order` with `settings`.
pub(crate) fn order_in(settings: &Settings) -> Vec<&'static str> {
    ordered(configured(settings).as_deref(), &section_ids())
}

/// The ids of `order` whose feature `is_running`, in that order: the popover's tabs and the
/// main window's tools.
pub fn running(order: &[&'static str], is_running: impl Fn(&str) -> bool) -> Vec<&'static str> {
    order.iter().copied().filter(|id| is_running(id)).collect()
}

/// The full order after the shown tabs were dragged into `shown`; `None` when it is the same.
pub fn next_order(current: &[&'static str], shown: &[SharedString]) -> Option<Vec<String>> {
    let shown: Vec<&str> = shown.iter().map(SharedString::as_ref).collect();
    let current_names: Vec<&str> = current.to_vec();
    let merged = merge_subset(&current_names, &shown);
    (merged != current_names).then(|| merged.into_iter().map(str::to_string).collect())
}

/// Saves the order after a drag of the shown tabs (nothing is written when nothing changed).
pub fn save_order(shown: &[SharedString], cx: &mut App) {
    if let Some(list) = next_order(&order(cx), shown) {
        settings::update(cx, |settings| settings.set_key(SECTION, KEY, list));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(ids: &[&str]) -> Vec<SharedString> {
        ids.iter()
            .map(|id| SharedString::from(id.to_string()))
            .collect()
    }

    #[test]
    fn only_running_features_are_listed_in_the_given_order() {
        let order = ["timer", "clipboard", "audio", "monitor"];
        assert!(running(&order, |_| false).is_empty(), "none running");
        assert!(running(&[], |_| true).is_empty(), "no sections");
        assert_eq!(running(&order, |id| id == "audio"), ["audio"], "one");
        assert_eq!(running(&order, |id| id == "timer"), ["timer"], "the first");
        assert_eq!(
            running(&order, |id| id == "monitor"),
            ["monitor"],
            "the last"
        );
        assert_eq!(running(&order, |_| true), order, "all, in the user's order");
        assert_eq!(
            running(&order, |id| id != "clipboard"),
            ["timer", "audio", "monitor"],
            "a gap in the middle keeps the rest in place"
        );
        assert!(
            running(&order, |id| id == "island").is_empty(),
            "a running feature without a section is not a tool"
        );
    }

    #[test]
    fn a_dragged_subset_moves_within_the_full_order() {
        let current = ["clipboard", "audio", "color", "monitor"];
        assert_eq!(
            next_order(&current, &shown(&["monitor", "audio"])),
            Some(vec![
                "clipboard".into(),
                "monitor".into(),
                "color".into(),
                "audio".into()
            ])
        );
        assert_eq!(
            next_order(&current, &shown(&["audio", "monitor"])),
            None,
            "the same order: no write"
        );
        assert_eq!(next_order(&current, &shown(&current)), None);
    }
}
