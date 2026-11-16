//! The processes feature's app side: its `[processes]` settings.

use gpui::{App, Global};
use toolcrab_processes::service::list::Sort;
use toolcrab_processes::ui::ProcessesModel;
use toolcrab_processes::ui::logic::View;
use toolcrab_processes::{ID, ProcessesSettings};

use crate::settings;

/// The processes state as a GPUI entity, for the section.
pub struct ProcessesUi(pub gpui::Entity<ProcessesModel>);

impl Global for ProcessesUi {}

/// The `[processes]` section, or its defaults (with a message) when it is broken.
pub fn processes_settings(cx: &App) -> ProcessesSettings {
    settings::get(cx)
        .section::<ProcessesSettings>(ID)
        .unwrap_or_else(|error| {
            eprintln!("toolcrab: {error:#}; using processes defaults");
            ProcessesSettings::default()
        })
}

/// Gives the section the saved sub-view and sort (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = processes_settings(cx);
    let view = View::parse(settings.view.as_deref());
    let sort = settings
        .sort
        .as_deref()
        .and_then(Sort::parse)
        .unwrap_or_default();
    if let Some(ui) = cx.try_global::<ProcessesUi>() {
        ui.0.clone()
            .update(cx, |model, cx| model.set_choice(view, sort, cx));
    }
}

/// Saves the sub-view and sort shown last.
pub fn save_choice(view: View, sort: Sort, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key(ID, "view", view.name());
        settings.set_key(ID, "sort", sort.name());
    });
}

/// Saves `[processes] agent_stop`.
pub fn set_agent_stop(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "agent_stop", on));
}
