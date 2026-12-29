//! The processes feature's place in the app ([`FeatureUi`]): its `[processes]` settings, its
//! section and its settings page.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Global, Window};
use gpui_component::Sizable;
use gpui_component::button::Button;
use toolcrab_ui::clicks::OnFirstClick;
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

/// Gives the section the saved sub-view and sort.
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

/// The button that leads to the Agents page.
fn open_agents() -> Control {
    Control::custom("open-agents-page", |options, _, _| {
        capped(Button::new("open-agents-page"), options.layout())
            .label(t!("settings.processes.open_agents"))
            .small()
            .on_first_click(|_, _, cx| {
                cx.defer(|cx| host::show_settings("agents", cx));
            })
            .into_any_element()
    })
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

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    /// Whether agents may stop processes is set on the Agents page with the other agent switches;
    /// the one row here leads there.
    ///
    /// Decision record: `docs/adr/0084-gpui-window-updates.md`.
    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.processes"),
            icon: Lucide::Cpu,
            rank: 90,
            groups: Rc::new(|_, _| {
                vec![
                    Group::new().row(
                        Row::new(Text::Key(key!("settings.processes.agents")), open_agents())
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
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, point, px};
    use gpui_component::setting::RenderOptions;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    /// The settings pages that were opened.
    #[derive(Default)]
    struct Opened(Vec<&'static str>);

    impl Global for Opened {}

    struct AgentsButton(Control);

    impl gpui::Render for AgentsButton {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let Control::Custom { draw, .. } = &self.0 else {
                panic!("not a drawn control");
            };
            draw(&RenderOptions::new(), window, cx)
        }
    }

    #[gpui::test]
    fn a_double_click_on_open_agents_opens_the_page_once(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Opened::default());
            cx.set_global(Host {
                show_settings: |page, cx| cx.global_mut::<Opened>().0.push(page),
                ..quiet_host()
            });
        });
        let (_, cx) = cx.add_window_view(|_, _| AgentsButton(open_agents()));
        cx.run_until_parked();
        let position = point(px(8.0), px(8.0));
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
            });
            cx.run_until_parked();
        }
        assert_eq!(
            cx.read_global(|opened: &Opened, _| opened.0.clone()),
            ["agents"]
        );
    }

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
