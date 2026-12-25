//! The monitor's place in the app (`FeatureUi`): its `[monitor]` settings, its section, its
//! quick-strip indicators, its widgets and its settings page.

use std::rc::Rc;

use gpui::{AnyView, App, Global, Window};
use toolcrab_ui::feature::{FeatureUi, HasUi, QuickSpec, SectionContext, SectionSpec, WidgetSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, Presentation, QuickItem, QuickShape, Section, ShowSection, host, key};

use super::{GPU_QUICK_ID, ISLAND_WIDTH, MEMORY_QUICK_ID, MonitorModel};
use crate::service::layout::{CardId, card_order, toggled_wide, wide_cards};
use crate::{ID, MonitorFeature, MonitorHandle, MonitorSettings};

/// The monitor state as a GPUI entity, for the section and the quick strip.
pub struct MonitorUi(pub gpui::Entity<MonitorModel>);

impl Global for MonitorUi {}

/// The `[monitor]` section, or its defaults when it is broken.
pub fn monitor_settings(cx: &App) -> MonitorSettings {
    host::section(cx, ID)
}

/// Gives the feature the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = monitor_settings(cx);
    if let Some(ui) = cx.try_global::<MonitorUi>() {
        ui.0.read(cx).handle().apply(&settings);
    }
}

/// Saves a card as full (`full`) or half width in `[monitor] wide` and applies it at once.
pub fn set_wide(card: CardId, full: bool, cx: &mut App) {
    let wide = wide_cards(monitor_settings(cx).wide.as_deref());
    let list = toggled_wide(&wide, card, full);
    host::update(cx, |settings| settings.set_key(ID, "wide", list));
    apply(cx);
}

/// Saves the card order `[monitor] cards` after a drag (nothing when it did not change).
pub fn set_order(order: Vec<CardId>, cx: &mut App) {
    let current = card_order(monitor_settings(cx).cards.as_deref());
    if order == current {
        return;
    }
    let list: Vec<String> = order.iter().map(|card| card.name().to_string()).collect();
    host::update(cx, |settings| settings.set_key(ID, "cards", list));
    apply(cx);
}

/// The section's width before it is measured, at `presentation`.
fn expected_width(cx: &App, presentation: Presentation) -> f32 {
    host::expected_width(cx, presentation, Some(ISLAND_WIDTH))
}

/// Whether quick item `id` is one of the monitor's (`<feature>.<what>`).
fn is_own_quick(id: &str) -> bool {
    id.split('.').next().unwrap_or(id) == ID
}

pub struct MonitorFeatureUi {
    handle: MonitorHandle,
}

impl HasUi for MonitorFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(MonitorFeatureUi {
            handle: self.monitor_handle(),
        })
    }
}

impl FeatureUi for MonitorFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = MonitorModel::new(self.handle.clone(), cx);
        cx.set_global(MonitorUi(model));
        apply(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("monitor.section.title"),
            icon: Lucide::Gauge,
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        let width = expected_width(cx, Presentation::Popover);
        cx.global::<MonitorUi>().0.read(cx).wanted_height(width)
    }

    fn build_section(
        &self,
        at: &SectionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = cx.global::<MonitorUi>().0.clone();
        let expected = expected_width(cx, at.presentation);
        Some(super::section(
            model,
            Rc::new(set_wide),
            Rc::new(set_order),
            expected,
            window,
            cx,
        ))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![
            QuickSpec {
                id: GPU_QUICK_ID,
                title_key: key!("monitor.quick.gpu.title"),
                rank: 60,
                default: false,
                actions: &["monitor.status"],
                needs: Some(toolcrab_platform::Capability::GpuSample),
                automatic_only: false,
            },
            QuickSpec {
                id: MEMORY_QUICK_ID,
                title_key: key!("monitor.quick.memory.title"),
                rank: 70,
                default: false,
                actions: &["monitor.status"],
                needs: None,
                automatic_only: false,
            },
        ]
    }

    fn quick_shape(&self, id: &str) -> QuickShape {
        match id {
            GPU_QUICK_ID | MEMORY_QUICK_ID => super::logic::indicator_shape(),
            _ => QuickShape::TOGGLE,
        }
    }

    fn build_quick(
        &self,
        ids: &[&str],
        _show_section: &ShowSection,
        cx: &mut App,
    ) -> Vec<QuickItem> {
        if !ids.iter().any(|id| is_own_quick(id)) {
            return Vec::new();
        }
        let model = cx.global::<MonitorUi>().0.clone();
        let mut items = super::quick_items(model, cx);
        items.retain(|item| ids.contains(&item.id));
        items
    }

    fn widgets(&self) -> Vec<WidgetSpec> {
        vec![
            WidgetSpec {
                name: "cpu",
                title: "CPU load",
                title_key: key!("widgets.title.cpu"),
                rank: 10,
                home_default: true,
                needs: None,
            },
            WidgetSpec {
                name: "gpu",
                title: "GPU load",
                title_key: key!("widgets.title.gpu"),
                rank: 20,
                home_default: true,
                needs: Some(toolcrab_platform::Capability::GpuSample),
            },
            WidgetSpec {
                name: "memory",
                title: "Memory use",
                title_key: key!("widgets.title.memory"),
                rank: 30,
                home_default: true,
                needs: None,
            },
        ]
    }

    fn build_widget(
        &self,
        name: &str,
        _show_section: &ShowSection,
        cx: &mut App,
    ) -> Option<AnyView> {
        let card = match name {
            "cpu" => CardId::Cpu,
            "gpu" => CardId::Gpu,
            "memory" => CardId::Memory,
            _ => return None,
        };
        let model = cx.global::<MonitorUi>().0.clone();
        Some(super::widget(model, card, cx))
    }

    fn settings(&self) -> Vec<toolcrab_core::setting::SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.monitor"),
            icon: Lucide::Gauge,
            rank: 70,
            groups: Rc::new(|_, _| {
                vec![
                    Group::new().row(
                        Row::new(
                            Text::SettingLabel("monitor.models"),
                            Control::switch("monitor.models", |cx| monitor_settings(cx).models),
                        )
                        .description(Text::Key(key!("settings.monitor.models_description"))),
                    ),
                ]
            }),
        })
    }

    fn live(&self, _key: &str) -> Option<fn(&mut App)> {
        Some(apply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ids_of_the_monitor_are_its_quick_items() {
        assert!(is_own_quick(GPU_QUICK_ID));
        assert!(is_own_quick(MEMORY_QUICK_ID));
        assert!(is_own_quick("monitor"), "a bare feature id");
        assert!(is_own_quick("monitor.unknown"), "the prefix decides");
        assert!(!is_own_quick("monitors.gpu"));
        assert!(!is_own_quick("audio.output"));
        assert!(!is_own_quick(""));
    }

    #[test]
    fn the_declared_quick_items_and_widgets_keep_their_ranks() {
        let ui = MonitorFeature::default().ui();
        let quick: Vec<_> = ui.quick_items().iter().map(|q| (q.id, q.rank)).collect();
        assert_eq!(quick, [("monitor.gpu", 60), ("monitor.memory", 70)]);
        assert!(ui.quick_items().iter().all(|q| !q.default));
        let gpu = Some(toolcrab_platform::Capability::GpuSample);
        let needs: Vec<_> = ui.quick_items().iter().map(|q| q.needs).collect();
        assert_eq!(needs, [gpu, None], "only the GPU needs the GPU load");
        let needs: Vec<_> = ui.widgets().iter().map(|w| w.needs).collect();
        assert_eq!(needs, [None, gpu, None]);
        assert_eq!(CardId::Gpu.needs(), gpu, "as the GPU card");
        let widgets: Vec<_> = ui.widgets().iter().map(|w| (w.name, w.rank)).collect();
        assert_eq!(widgets, [("cpu", 10), ("gpu", 20), ("memory", 30)]);
        assert!(ui.widgets().iter().all(|w| w.home_default));
        assert!(ui.live("models").is_some() && ui.live("anything").is_some());
    }
}
