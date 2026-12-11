//! The Read aloud `FeatureUi`: its `[read_aloud]` settings, given to the feature at start and
//! after every change.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, Global};
use toolcrab_core::setting::SettingSpec;
use toolcrab_ui::feature::{FeatureUi, HasUi};
use toolcrab_ui::host;

use crate::{ID, ReadAloudFeature, ReadAloudSettings, Shared};

pub struct ReadAloudUi {
    shared: Arc<Shared>,
}

impl HasUi for ReadAloudFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(ReadAloudUi {
            shared: self.shared(),
        })
    }
}

/// The feature's shared state, for the settings' live apply.
struct SharedGlobal(Arc<Shared>);

impl Global for SharedGlobal {}

/// The `[read_aloud]` section, its defaults for what does not fit.
fn read_aloud_settings(cx: &App) -> ReadAloudSettings {
    host::section::<ReadAloudSettings>(cx, ID)
}

/// Gives the feature the saved settings (at start and after every change).
fn apply(cx: &mut App) {
    if let Some(shared) = cx.try_global::<SharedGlobal>() {
        shared.0.set_settings(read_aloud_settings(cx));
    }
}

impl FeatureUi for ReadAloudUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        cx.set_global(SharedGlobal(self.shared.clone()));
        apply(cx);
    }

    fn settings(&self) -> Vec<SettingSpec> {
        crate::settings()
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        match key {
            "keep" | "speed_percent" | "default_language" => Some(apply),
            _ => None,
        }
    }
}
