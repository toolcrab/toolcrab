//! A module's switch turns that module on or off once for a row of fast clicks.

use gpui::{IntoElement, TestAppContext};
use gpui_component::setting::Settings as SettingsView;
use toolcrab_core::{Feature, Registry};

use super::*;
use crate::settings_window::agents_page::tests::{draw, takes_first_clicks_and_keys};

struct Idle(&'static str);

impl Feature for Idle {
    fn id(&self) -> &'static str {
        self.0
    }

    fn start(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}
}

#[gpui::test]
fn a_module_switch_takes_the_first_click_of_a_row_and_each_key(cx: &mut TestAppContext) {
    for running in [false, true] {
        cx.update(|cx| {
            let mut registry = Registry::default();
            registry.register(Box::new(Idle("clipboard")));
            registry.register(Box::new(Idle("timer")));
            assert!(registry.sync(&|_| running).is_empty());
            cx.set_global(Features(registry));
        });
        let window = draw(cx, |cx| {
            SettingsView::new("settings")
                .page(modules_page("Modules".into(), &Capabilities::ALL, cx))
                .into_any_element()
        });
        window.update(|_, cx| {
            crate::settings::update(cx, |settings| {
                for id in ["clipboard", "timer"] {
                    settings.features.insert(id.into(), running);
                }
            });
        });
        takes_first_clicks_and_keys(window, "timer", |cx| {
            cx.global::<Features>().0.is_running("timer")
        });
    }
}
