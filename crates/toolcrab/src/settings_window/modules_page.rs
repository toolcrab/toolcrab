//! The Modules page: one switch per feature this session offers; turning it on or off takes
//! effect at once (and alerts when the feature fails to start). A feature whose capability the
//! session lacks is not listed; where the user can fix that (`Support::Missing`), a row without a
//! switch below says how. Hand-written: its switches start and stop features instead of storing
//! a setting.

use gpui::prelude::*;
use gpui::{App, SharedString};
use gpui_component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_component::{ActiveTheme, v_flex};
use toolcrab_core::FeatureInfo;
use toolcrab_platform::Capabilities;
use toolcrab_ui::t;

use crate::Features;

/// One switch per offered feature; turning it on or off takes effect at once.
pub(super) fn modules_page(title: String, capabilities: &Capabilities, cx: &App) -> SettingPage {
    let features = cx.global::<Features>().0.features();
    let fixes: Vec<_> = missing(features.clone(), capabilities)
        .into_iter()
        .map(|(feature, reason)| {
            let name = SharedString::from(t!(&format!("features.{}.name", feature.id)));
            let reason = SharedString::from(t!(reason));
            let keywords = [name.clone(), reason.clone()];
            SettingItem::render(move |_, _, cx| {
                v_flex().gap_1().child(name.clone()).child(
                    gpui::div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(reason.clone()),
                )
            })
            .keywords(keywords)
        })
        .collect();
    let items = listed(features, capabilities).into_iter().map(|feature| {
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
    let page = SettingPage::new(title).group(SettingGroup::new().items(items));
    if fixes.is_empty() {
        page
    } else {
        page.group(SettingGroup::new().items(fixes))
    }
}

/// The features the page lists where the session offers `capabilities`, in their order.
pub(super) fn listed(features: Vec<FeatureInfo>, capabilities: &Capabilities) -> Vec<FeatureInfo> {
    features
        .into_iter()
        .filter(|feature| capabilities.offers(feature.needs))
        .collect()
}

/// The features the page does not list because of something the user can fix, each with the
/// key of the text that says how, in their order.
pub(super) fn missing(
    features: Vec<FeatureInfo>,
    capabilities: &Capabilities,
) -> Vec<(FeatureInfo, &'static str)> {
    features
        .into_iter()
        .filter(|feature| !capabilities.offers(feature.needs))
        .filter_map(|feature| {
            let reason = capabilities.missing_reason(feature.needs)?;
            Some((feature, reason))
        })
        .collect()
}
