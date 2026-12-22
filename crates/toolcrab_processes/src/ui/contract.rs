//! The processes feature's place in the app (`FeatureUi`): its `[processes]` settings, its
//! section and its settings page.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Global, Window};
use gpui_component::Sizable;
use gpui_component::button::Button;
use toolcrab_ui::feature::{FeatureUi, HasUi, SectionContext, SectionSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, capped};
use toolcrab_ui::{Lucide, Section, host, key, t};

use super::ProcessesModel;
use super::logic::View;
use crate::service::list::Sort;
use crate::{ID, ProcessesFeature, ProcessesHandle, ProcessesSettings};

/// The processes state as a GPUI entity, for the section.
pub struct ProcessesUi(pub gpui::Entity<ProcessesModel>);

impl Global for ProcessesUi {}

/// The `[processes]` section, or its defaults when it is broken.
pub fn processes_settings(cx: &App) -> ProcessesSettings {
    host::section(cx, ID)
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
    host::update(cx, |settings| {
        settings.set_key(ID, "view", view.name());
        settings.set_key(ID, "sort", sort.name());
    });
}

/// What applies a stored change of `[processes] key`.
fn live_for(key: &str) -> Option<fn(&mut App)> {
    let nothing: fn(&mut App) = |_| {};
    match key {
        "agent_stop" => Some(nothing),
        "view" | "sort" => Some(apply),
        _ => None,
    }
}

pub struct ProcessesFeatureUi {
    handle: ProcessesHandle,
}

impl HasUi for ProcessesFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(ProcessesFeatureUi {
            handle: self.processes_handle(),
        })
    }
}

impl FeatureUi for ProcessesFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = ProcessesModel::new(self.handle.clone(), cx);
        cx.set_global(ProcessesUi(model));
        apply(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("processes.section.title"),
            icon: Lucide::Cpu,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        cx.global::<ProcessesUi>().0.read(cx).wanted_height()
    }

    fn build_section(
        &self,
        _at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = cx.global::<ProcessesUi>().0.clone();
        Some(super::section(model, Rc::new(save_choice), window, cx))
    }

    /// The one setting about it, whether agents may stop processes, lives on the Agents page
    /// with the other agent switches; this row leads there.
    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.processes"),
            icon: Lucide::Cpu,
            rank: 90,
            groups: Rc::new(|_, _| {
                let open = Control::custom("open-agents-page", |options, _, _| {
                    capped(Button::new("open-agents-page"), options.layout())
                        .label(t!("settings.processes.open_agents"))
                        .small()
                        .on_click(|_, _, cx| {
                            // The click comes from the window that is about to change page.
                            cx.defer(|cx| host::show_settings("agents", cx));
                        })
                        .into_any_element()
                });
                vec![
                    Group::new().row(
                        Row::new(Text::Key(key!("settings.processes.agents")), open)
                            .description(Text::Key(key!("settings.processes.agents_description"))),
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
    fn only_the_known_keys_have_an_apply() {
        assert!(live_for("agent_stop").is_some());
        assert!(live_for("view").is_some());
        assert!(live_for("sort").is_some());
        assert!(live_for("").is_none());
        assert!(live_for("views").is_none());
        assert!(live_for("Sort").is_none());
    }
}
