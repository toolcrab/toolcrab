//! A quiet [`Host`], a registry of fake selection actions, a shared fake pasteboard and a fake
//! phrase source for UI tests (feature `test-support`; not part of the app).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global, Subscription};
use toolcrab_core::{CommandError, CommandSpec, Effect, ErrorCode, Settings, validate_args};
use toolcrab_platform::keeper::{Board, Earlier};
use toolcrab_platform::{
    HotkeyBinding, Hotkeys, HotkeysState, HotkeysStatus, Pasteboard, PasteboardContent,
    PasteboardRead, RichText,
};

use crate::copy::OpenBoard;
use crate::feature::{Action, FeatureUi, OnChange, Run, SelectionAction, UiRegistry};
use crate::host::Host;
use crate::phrase::{Hearing, Offer, PhraseSource, Phrases};

/// The click number `click_count` of a row of clicks, at `position`.
#[cfg(test)]
pub(crate) fn click_at(
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
    window: &mut gpui::VisualTestContext,
) {
    let button = gpui::MouseButton::Left;
    window.simulate_event(gpui::MouseDownEvent {
        button,
        position,
        click_count,
        ..Default::default()
    });
    window.simulate_event(gpui::MouseUpEvent {
        button,
        position,
        click_count,
        ..Default::default()
    });
    window.run_until_parked();
}

/// The key `name`, down and up.
#[cfg(test)]
pub(crate) fn press_key(name: &'static str, window: &mut gpui::VisualTestContext) {
    let keystroke = gpui::Keystroke::parse(name).unwrap();
    window.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    window.simulate_event(gpui::KeyUpEvent { keystroke });
    window.run_until_parked();
}

/// The settings the quiet host gives; set it as a global next to the host.
pub struct TestSettings(pub Settings);

impl Global for TestSettings {}

/// A host that reads [`TestSettings`] and otherwise does nothing: commands fail, nothing leaves
/// the panels, every feature runs and the settings loaded at start. Override a field with
/// struct update (`Host { dispatch: …, ..quiet_host() }`).
pub fn quiet_host() -> Host {
    Host {
        settings: |cx| &cx.global::<TestSettings>().0,
        log_problems: |_, _, _| {},
        update: |_, _| {},
        store: |_, _, _| {},
        dispatch: |_, _| false,
        ask: |_, _| {
            Err(CommandError::new(
                ErrorCode::FeatureNotRunning,
                "a quiet host",
            ))
        },
        leaves_panels: |_| false,
        is_running: |_, _| true,
        show_tool: |_, _| {},
        show_settings: |_, _| {},
        open_launcher: |_| {},
        main_window_active: |_| false,
        close_panels: |_| {},
        config_path: |_| None,
        loaded_at_start: |_| true,
        config_unread: |_| false,
        expected_width: |_, _| 0.0,
        rebind_hotkeys: |_| {},
    }
}

struct FixedHotkeys(HotkeysStatus);

impl Hotkeys for FixedHotkeys {
    fn status(&self) -> HotkeysStatus {
        self.0.clone()
    }

    fn ask_again(&self) {}
}

/// Makes `text` the working hotkey of `owner`, the only one.
pub fn bind_hotkey(owner: &'static str, text: &str, cx: &mut App) {
    let status = HotkeysStatus {
        state: HotkeysState::Ready,
        bindings: vec![(owner, HotkeyBinding::Active { shown: None })],
    };
    crate::hotkeys::set_bound(cx, vec![(owner, text.to_string())]);
    crate::hotkeys::set_registered(cx, Box::new(FixedHotkeys(status.clone())), status);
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

/// A fake pasteboard ([`Board`]) that every board [`SharedBoard::open`] gives shares.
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

/// A phrase source that hears what the test says, with one slot as the real one has.
pub struct FakePhrases {
    pub offer: RefCell<Offer>,
    /// Whether the next starts are refused at once, with "blocked".
    pub refuse: Cell<bool>,
    next: Cell<u64>,
    /// The owner of the phrase and where it is.
    pub slot: RefCell<Option<(u64, Hearing)>>,
    calls: RefCell<Vec<String>>,
    observers: RefCell<Vec<OnChange>>,
}

impl FakePhrases {
    /// Installs one that is ready to hear.
    pub fn install(cx: &mut App) -> Rc<Self> {
        let fake = Rc::new(Self {
            offer: RefCell::new(Offer::Ready),
            refuse: Cell::new(false),
            next: Cell::new(0),
            slot: RefCell::new(None),
            calls: RefCell::default(),
            observers: RefCell::default(),
        });
        cx.set_global(Phrases(fake.clone()));
        fake
    }

    /// Moves the phrase in the slot on.
    pub fn now(&self, hearing: Hearing) {
        self.slot.borrow_mut().as_mut().expect("a phrase").1 = hearing;
    }

    /// Tells the observers, as after a change.
    pub fn tell(&self, cx: &mut App) {
        let observers = self.observers.borrow().clone();
        for on_change in observers {
            on_change(cx);
        }
    }

    /// What was asked since the last look.
    pub fn calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

impl PhraseSource for FakePhrases {
    fn offer(&self, _: &App) -> Offer {
        self.offer.borrow().clone()
    }

    fn set_up(&self, _: &mut App) {
        self.calls.borrow_mut().push("set up".into());
    }

    fn cancel_set_up(&self, _: &mut App) {
        self.calls.borrow_mut().push("cancel set up".into());
    }

    fn start(&self, _: &mut App) -> Result<u64, String> {
        if self.refuse.get() {
            return Err("blocked".into());
        }
        self.next.set(self.next.get() + 1);
        let owner = self.next.get();
        *self.slot.borrow_mut() = Some((owner, Hearing::Listening));
        self.calls.borrow_mut().push(format!("start {owner}"));
        Ok(owner)
    }

    fn hearing(&self, owner: u64, _: &App) -> Hearing {
        match &*self.slot.borrow() {
            Some((of, hearing)) if *of == owner => hearing.clone(),
            _ => Hearing::Dropped,
        }
    }

    fn stop(&self, owner: u64, _: &mut App) {
        self.calls.borrow_mut().push(format!("stop {owner}"));
    }

    fn cancel(&self, owner: u64, _: &mut App) {
        self.calls.borrow_mut().push(format!("cancel {owner}"));
        self.slot.borrow_mut().take_if(|(of, _)| *of == owner);
    }

    fn observe(&self, on_change: OnChange, _: &mut App) -> Option<Subscription> {
        self.observers.borrow_mut().push(on_change);
        None
    }
}
