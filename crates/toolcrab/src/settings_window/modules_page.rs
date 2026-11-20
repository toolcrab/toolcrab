//! The Modules page: one switch per feature this session offers; turning it on or off takes
//! effect at once (and alerts when the feature fails to start). A feature whose capability the
//! session lacks is not listed. Hand-written: its switches start and stop features instead of
//! storing a setting.

use gpui::App;
use gpui_component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use toolcrab_core::FeatureInfo;
use toolcrab_platform::Capabilities;
use toolcrab_ui::t;

use crate::Features;

/// One switch per offered feature; turning it on or off takes effect at once.
pub(super) fn modules_page(title: String, capabilities: &Capabilities, cx: &App) -> SettingPage {
    let items = listed(cx.global::<Features>().0.features(), capabilities)
        .into_iter()
        .map(|feature| {
            let id = feature.id;
            let field = SettingField::switch(
                move |cx| cx.global::<Features>().0.is_running(id),
                move |enabled, cx| crate::toggle_feature(id, enabled, cx),
            );
            let description = t!(&format!("features.{}.description", feature.id));
            SettingItem::new(t!(&format!("features.{}.name", feature.id)), field).description(
                match feature.limit {
                    Some(limit) => format!("{description} {}", t!(limit)),
                    None => description,
                },
            )
        });
    SettingPage::new(title).group(SettingGroup::new().items(items))
}

/// The features the page lists where the session offers `capabilities`, in their order.
pub(super) fn listed(features: Vec<FeatureInfo>, capabilities: &Capabilities) -> Vec<FeatureInfo> {
    features
        .into_iter()
        .filter(|feature| capabilities.offers(feature.needs))
        .collect()
}
