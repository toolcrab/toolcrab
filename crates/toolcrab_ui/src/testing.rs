//! A quiet `Host` and a registry of fake selection actions for UI tests (feature
//! `test-support`; not part of the app).

use std::rc::Rc;

use gpui::{App, Global};
use toolcrab_core::Settings;

use crate::feature::{FeatureUi, SelectionAction, UiRegistry};
use crate::host::Host;

/// The settings the quiet host gives; set it as a global next to the host.
pub struct TestSettings(pub Settings);

impl Global for TestSettings {}

/// A host that reads `TestSettings` and otherwise does nothing: commands fail, nothing leaves
/// the panels, every feature runs and the settings loaded at start. Override a field with
/// struct update (`Host { dispatch: …, ..quiet_host() }`).
pub fn quiet_host() -> Host {
    Host {
        settings: |cx| &cx.global::<TestSettings>().0,
        log_problems: |_, _, _| {},
        update: |_, _| {},
        store: |_, _, _| {},
        dispatch: |_, _| false,
        leaves_panels: |_| false,
        is_running: |_, _| true,
        show_tool: |_, _| {},
        show_settings: |_, _| {},
        main_window_active: |_| false,
        close_panels: |_| {},
        config_path: |_| None,
        loaded_at_start: |_| true,
        config_unread: |_| false,
        expected_width: |_, _| 0.0,
        rebind_hotkeys: |_| {},
    }
}

/// A feature that offers the actions it holds on a selection.
pub struct Offers(pub Vec<SelectionAction>);

impl FeatureUi for Offers {
    fn id(&self) -> &'static str {
        "offers"
    }

    fn selection_actions(&self) -> Vec<SelectionAction> {
        self.0.clone()
    }
}

/// Registers one feature that offers `actions` on a selection.
pub fn register(actions: Vec<SelectionAction>, cx: &mut App) {
    cx.set_global(UiRegistry(vec![Rc::new(Offers(actions))]));
}
