//! The sections the popover, the island and the main window show: the features with a
//! section (`FeatureUi::section`), in tab order, built by their feature.

use std::rc::Rc;

use gpui::{App, Window};
use toolcrab_ui::feature::{FeatureUi, SectionContext, UiRegistry};
use toolcrab_ui::{CloseSection, DebugLog, Presentation, Section, tokens};

use crate::Features;

/// Every section with the key of its title, in tab order: the features with a section, in
/// registration order. A section shows while its feature runs.
pub fn sections() -> Vec<(&'static str, &'static str)> {
    crate::features::uis()
        .iter()
        .filter_map(|ui| ui.section().map(|section| (ui.id(), section.title_key)))
        .collect()
}

/// The ids of `sections`, in tab order.
pub fn section_ids() -> Vec<&'static str> {
    crate::features::uis().section_ids()
}

/// The ids of the sections whose features run, in the shared tab order.
pub(crate) fn running_section_ids(cx: &App) -> Vec<&'static str> {
    let features = &cx.global::<Features>().0;
    running_sections_in(crate::settings::get(cx), |id| features.is_running(id))
}

/// `running_section_ids` with `settings` where the features that `is_running` run.
pub(crate) fn running_sections_in(
    settings: &toolcrab_core::Settings,
    is_running: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    crate::tabs::running(&crate::tabs::order_in(settings), is_running)
}

/// How built sections `built` differ from the running ones `running`: the ids to drop (their
/// feature stopped) and the ids to build (their feature started). Order does not count.
pub(crate) fn section_changes<'a>(
    built: &[&'a str],
    running: &[&'static str],
) -> (Vec<&'a str>, Vec<&'static str>) {
    let stale = built
        .iter()
        .copied()
        .filter(|id| !running.contains(id))
        .collect();
    let missing = running
        .iter()
        .copied()
        .filter(|id| !built.contains(id))
        .collect();
    (stale, missing)
}

/// The UI of section `id`; `None` (logged) for an id that is no section.
fn known_section(id: &str, cx: &App) -> Option<Rc<dyn FeatureUi>> {
    let ui = cx
        .global::<UiRegistry>()
        .get(id)
        .filter(|ui| ui.section().is_some())
        .cloned();
    if ui.is_none() {
        debug_assert!(false, "no section for {id:?}");
        eprintln!("toolcrab: no section for {id:?}, left out");
    }
    ui
}

/// The section's height before its view exists (a new popover starts with an empty search)
/// and the share of the screen it may take; 0 for an id that is no section, which
/// `build_sections` leaves out too.
pub(super) fn first_section_height(id: &str, cx: &App) -> (f32, f32) {
    known_section(id, cx).map_or((0.0, tokens::POPOVER_MAX_SCREEN_FRACTION), |ui| {
        (ui.first_height(cx), ui.popover_screen_fraction())
    })
}

/// Builds the view of every section in `ids`, in that order, for a window that `close` closes
/// (the popover, the island or the main window), with the window's `debug` log if it has one.
/// An id that is no section is left out.
pub(crate) fn build_sections(
    ids: &[&str],
    presentation: Presentation,
    close: CloseSection,
    debug: Option<DebugLog>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<Section> {
    let at = SectionContext {
        presentation,
        close,
        debug,
    };
    let uis: Vec<Rc<dyn FeatureUi>> = ids.iter().filter_map(|id| known_section(id, cx)).collect();
    uis.iter()
        .filter_map(|ui| ui.build_section(&at, window, cx))
        .collect()
}
