//! A quiet `Host`, a registry of fake selection actions and a shared fake pasteboard for UI
//! tests (feature `test-support`; not part of the app).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global};
use toolcrab_core::{CommandSpec, Effect, Settings, validate_args};
use toolcrab_platform::keeper::{Board, Earlier};
use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead, RichText};

use crate::copy::OpenBoard;
use crate::feature::{Action, FeatureUi, Run, SelectionAction, UiRegistry};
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

/// Panics unless each of `actions` has an id of its own and a title, and each command it runs
/// is one of `commands`, takes its arguments and is not destructive.
pub fn check_actions(actions: &[Action], commands: &[CommandSpec]) {
    let mut ids = std::collections::BTreeSet::new();
    for Action { id, title, run, .. } in actions {
        assert!(ids.insert(id), "{id} is there twice");
        assert!(!title.is_empty(), "{id} has no title");
        let Run::Command(command) = run else {
            continue;
        };
        let spec = commands
            .iter()
            .find(|spec| spec.name == command.name)
            .unwrap_or_else(|| panic!("{id}: no command {}", command.name));
        assert_eq!(validate_args(spec, &command.args), Ok(()), "{id}");
        assert_ne!(spec.effect, Effect::Destructive, "{id}");
    }
}

/// A fake pasteboard (`keeper::Board`) that every board `open` gives shares.
#[derive(Clone)]
pub struct SharedBoard(pub Arc<Board>);

impl SharedBoard {
    pub fn new(board: Board) -> Self {
        Self(Arc::new(board))
    }

    /// Opens this board, as the system's pasteboard is opened.
    pub fn open(&self) -> OpenBoard {
        let this = self.clone();
        Arc::new(move || Ok(Box::new(this.clone()) as Box<dyn Pasteboard>))
    }
}

impl Pasteboard for SharedBoard {
    fn change_count(&self) -> i64 {
        self.0.change_count()
    }

    fn change_pending(&self) -> bool {
        self.0.change_pending()
    }

    fn read(&self) -> anyhow::Result<PasteboardRead> {
        self.0.read()
    }

    fn read_within(&self, limit: Duration) -> anyhow::Result<PasteboardRead> {
        self.0.read_within(limit)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn write(
        &self,
        content: &PasteboardContent,
        rich: &RichText,
        concealed: bool,
    ) -> anyhow::Result<()> {
        self.0.write(content, rich, concealed)
    }

    fn clear(&self) -> anyhow::Result<()> {
        self.0.clear()
    }

    fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> anyhow::Result<()> {
        self.0.put_back(content, rich)
    }

    fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
        self.0.put_back_content(count)
    }

    fn keep_earlier(&self, count: i64, earlier: &Earlier) {
        self.0.keep_earlier(count, earlier);
    }

    fn kept_earlier(&self, count: i64) -> Option<Earlier> {
        self.0.kept_earlier(count)
    }
}
