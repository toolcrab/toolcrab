//! Keep-awake's `FeatureUi`: its quick-strip button.

use std::rc::Rc;

use gpui::{App, Global};
use toolcrab_ui::feature::{FeatureUi, HasUi, QuickSpec};
use toolcrab_ui::{QuickItem, ShowSection, host, key};

use crate::ui::QUICK_ID;
use crate::{AwakeFeature, AwakeHandle};

/// The keep-awake state, for its quick-strip button.
pub struct AwakeUi(pub AwakeHandle);

impl Global for AwakeUi {}

/// Keep-awake's UI, holding the feature's handle.
pub struct AwakeFeatureUi {
    handle: AwakeHandle,
}

impl HasUi for AwakeFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(AwakeFeatureUi {
            handle: self.awake_handle(),
        })
    }
}

impl FeatureUi for AwakeFeatureUi {
    fn id(&self) -> &'static str {
        "awake"
    }

    fn install(&self, cx: &mut App) {
        cx.set_global(AwakeUi(self.handle.clone()));
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: QUICK_ID,
            title_key: key!("awake.quick.title"),
            rank: 30,
            default: true,
            actions: &["awake.set", "awake.status"],
            needs: None,
        }]
    }

    fn build_quick(
        &self,
        ids: &[&str],
        _show_section: &ShowSection,
        cx: &mut App,
    ) -> Vec<QuickItem> {
        if !ids.contains(&QUICK_ID) {
            return Vec::new();
        }
        let handle = cx.global::<AwakeUi>().0.clone();
        vec![crate::ui::quick_item(
            handle,
            Rc::new(host::dispatch_from_quick),
            cx,
        )]
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_core::Feature;

    use super::*;
    use crate::service::tests::FakeSpawner;

    #[test]
    fn the_ui_is_the_feature_s_and_declares_only_its_default_quick_button() {
        let feature = AwakeFeature::with_spawner(Box::new(FakeSpawner::default()));
        let ui = feature.ui();
        assert_eq!(ui.id(), feature.id());
        assert_eq!(
            ui.quick_items(),
            [QuickSpec {
                id: "awake.keep",
                title_key: "awake.quick.title",
                rank: 30,
                default: true,
                actions: &["awake.set", "awake.status"],
                needs: None,
            }]
        );
        assert!(ui.section().is_none());
        assert!(ui.widgets().is_empty());
        assert!(ui.settings_page().is_none());
        assert!(ui.live("anything").is_none());
    }
}
