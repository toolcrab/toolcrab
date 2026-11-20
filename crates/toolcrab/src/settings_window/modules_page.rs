//! The Modules page: one switch per feature; turning it on or off takes effect at once (and
//! alerts when the feature fails to start). A feature this OS cannot run shows disabled. Hand-written: its switches start and stop
//! features instead of storing a setting.

use gpui::App;
use gpui_component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use toolcrab_ui::t;

use crate::Features;

/// One switch per feature; turning it on or off takes effect at once.
pub(super) fn modules_page(title: String, cx: &App) -> SettingPage {
    let items = cx
        .global::<Features>()
        .0
        .features()
        .into_iter()
        .map(|feature| {
            let id = feature.id;
            let field = SettingField::switch(
                move |cx| cx.global::<Features>().0.is_running(id),
                move |enabled, cx| crate::toggle_feature(id, enabled, cx),
            );
            let item = SettingItem::new(t!(&format!("features.{}.name", feature.id)), field);
            if feature.available {
                let description = t!(&format!("features.{}.description", feature.id));
                item.description(match feature.limit {
                    Some(limit) => format!("{description} {}", t!(limit)),
                    None => description,
                })
            } else {
                item.disabled(true).description(t!("settings.unavailable"))
            }
        });
    SettingPage::new(title).group(SettingGroup::new().items(items))
}
