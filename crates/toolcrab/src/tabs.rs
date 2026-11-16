//! One tab order for the popover and the island: `[general] tab_order`. The popover shows every
//! running section in that order; the island shows the ones `[island] sections` names, in the
//! same order.

use gpui::{App, SharedString};
use toolcrab_core::choice::ordered;
use toolcrab_ui::sortable::merge_subset;

use crate::popover::SECTION_IDS;
use crate::settings;

const SECTION: &str = "general";
const KEY: &str = "tab_order";

fn configured(cx: &App) -> Option<Vec<String>> {
    let list = settings::get(cx)
        .other
        .get(SECTION)?
        .get(KEY)?
        .as_array()?
        .clone();
    Some(
        list.iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
    )
}

/// Every section id in the user's order (unknown ids dropped, missing ones appended).
pub fn order(cx: &App) -> Vec<&'static str> {
    ordered(configured(cx).as_deref(), &SECTION_IDS)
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
