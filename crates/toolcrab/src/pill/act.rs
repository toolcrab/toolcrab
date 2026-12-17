//! What the pill's buttons are and what a click on one does: Copy, then Paste, enabled only
//! where a paste can work (`pastes`), then the selection actions ready when the pill shows
//! (`FeatureUi::selection_actions`). A click closes the pill first (`Msg::Clicked`), then acts
//! on the pill's source; Paste pastes the clipboard as it is and reads neither it nor the
//! selection, and a disabled Paste does nothing. A service with several actions shows only
//! those pinned (`settings::pinned`) and a "…" button that opens the menu of all of them
//! (`Msg::Menu`): a click on a name acts as its button, a pin shows or hides that button,
//! stored in `[selection] pinned`, and leaves the menu open. Beside them, the ⚡ button opens
//! the quick menu, whose rows, the quick actions that can run, switch `[selection]
//! quick_action` and leave the pill open; Close closes it.
//! The selected text is never logged.

use std::cell::Cell;
use std::fmt;
use std::sync::Arc;

use gpui::{App, AppContext as _};
use serde_json::json;
use toolcrab_clipboard::service::select_copy::{self, Current, Selection, Verdict};
use toolcrab_clipboard::service::{AppRules, PasswordMode, SelectAppRules, SelectSwitches};
use toolcrab_clipboard::{ClipboardSettings, QuickAction, Readiness, SELECTION, SelectionSettings};
use toolcrab_core::Settings;
use toolcrab_core::notice::{Glyph, Label, Notice};
use toolcrab_core::selection::{Fetched, Inbox, Prepared, PressEngine};
use toolcrab_platform::{AppId, CopyOffer, Editability, Pasteboard, Pid};
use toolcrab_ui::feature::{Given, Origin, SelectionAction, read_given, run_if_ready};
use toolcrab_ui::{Lucide, copy, host, key};

use super::{Events, MenuKind, Msg, PillSource, settings};
use crate::island::Notices;

/// The id of the built-in Copy button.
pub const COPY: &str = "pill.copy";
const COPY_TITLE: &str = key!("settings.selection.copy");
const COPY_HINT: &str = key!("pill.copy_selection");
/// The id of the built-in Paste button.
pub const PASTE: &str = "pill.paste";
const PASTE_TITLE: &str = key!("pill.paste");
const PASTE_HINT: &str = key!("pill.paste_clipboard");
const PASTE_UNAVAILABLE: &str = key!("pill.paste_unavailable");

/// A button of the pill.
#[derive(Clone)]
pub enum PillButton {
    Action(SelectionAction),
    Copy,
    /// Always in the row; `enabled` where a paste can work (`toolcrab_ui::paste::pastes`).
    Paste {
        enabled: bool,
    },
}

impl PillButton {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Action(action) => action.id,
            Self::Copy => COPY,
            Self::Paste { .. } => PASTE,
        }
    }

    /// The key of its title.
    pub fn title_key(&self) -> &'static str {
        match self {
            Self::Action(action) => action.title_key,
            Self::Copy => COPY_TITLE,
            Self::Paste { .. } => PASTE_TITLE,
        }
    }

    /// The key of its tooltip: what a click does, or why a disabled one does nothing.
    pub fn hint_key(&self) -> &'static str {
        match self {
            Self::Action(action) => action.hint_key,
            Self::Copy => COPY_HINT,
            Self::Paste { enabled: true } => PASTE_HINT,
            Self::Paste { enabled: false } => PASTE_UNAVAILABLE,
        }
    }

    /// Whether a click on it acts.
    pub fn enabled(&self) -> bool {
        !matches!(self, Self::Paste { enabled: false })
    }

    pub fn icon(&self) -> Lucide {
        match self {
            Self::Action(action) => action.icon,
            Self::Copy => copy::COPY_ICON,
            Self::Paste { .. } => copy::PASTE_ICON,
        }
    }
}

/// The pill's buttons now: Copy, then Paste, enabled when `paste`
/// (`toolcrab_ui::paste::pastes`), then each of `actions` that is ready, in order; the row
/// shows only the pinned actions of a service with several (`view::layout`).
pub fn buttons(actions: Vec<SelectionAction>, paste: bool, cx: &App) -> Vec<PillButton> {
    [PillButton::Copy, PillButton::Paste { enabled: paste }]
        .into_iter()
        .chain(
            actions
                .into_iter()
                .filter(|action| (action.ready)(cx))
                .map(PillButton::Action),
        )
        .collect()
}

/// The id of the selection action that quick action `action` runs; `None` for those the
/// clipboard runs itself.
fn selection_action(action: QuickAction) -> Option<&'static str> {
    match action {
        QuickAction::Nothing | QuickAction::Copy => None,
        QuickAction::ReadAloud => Some(read_given::ID),
    }
}

/// The registered selection action that `action` runs, while it is ready.
pub fn ready_action(action: QuickAction, cx: &App) -> Option<SelectionAction> {
    toolcrab_ui::feature::ready_action(selection_action(action)?, cx)
}

/// How the quick action Read aloud stands with `settings` while its selection action is
/// `ready` or not.
pub fn read_aloud_readiness(settings: &Settings, ready: bool) -> Readiness {
    if !settings.feature_enabled(toolcrab_read_aloud::ID) {
        Readiness::ModuleOff
    } else if ready {
        Readiness::Ready
    } else {
        Readiness::NotReady
    }
}

/// How the quick action Read aloud stands now.
pub fn read_aloud(cx: &App) -> Readiness {
    read_aloud_readiness(
        crate::settings::get(cx),
        ready_action(QuickAction::ReadAloud, cx).is_some(),
    )
}

/// The quick actions the quick menu offers now: each that does something and can run.
pub fn toggles(cx: &App) -> Vec<QuickAction> {
    let settings = crate::settings::get(cx);
    let read_aloud = read_aloud(cx);
    QuickAction::ALL
        .into_iter()
        .filter(|action| {
            *action != QuickAction::Nothing
                && action.readiness(settings, read_aloud) == Readiness::Ready
        })
        .collect()
}

/// The global quick action now; an app's own rule in `[selection.apps]` does not change it.
pub fn quick_action(cx: &App) -> QuickAction {
    crate::settings::section::<SelectionSettings>(cx, SELECTION).quick_action
}

pub use toolcrab_ui::copy::OpenBoard;

/// The system's pasteboard.
pub fn system_board() -> OpenBoard {
    Arc::new(toolcrab_platform::system_pasteboard)
}

/// Pastes the clipboard as it is into the app `pid` while it is still in front, the app in
/// front read through the inbox's source; a fake in tests.
pub type PasteInto = Arc<dyn Fn(Option<Pid>, &Inbox, &mut App) + Send + Sync>;

/// The paste of `toolcrab_ui::paste::paste_into_app`, after the pill closed.
pub fn system_paste() -> PasteInto {
    Arc::new(|pid, inbox, cx| {
        let inbox = inbox.clone();
        toolcrab_ui::paste::paste_into_app(pid, move || inbox.source().front(), true, |_| {}, cx);
    })
}

/// Whether what the clipboard held at a `Prepared` is kept: not lost when a press leaves the
/// app's copy on it (`toolcrab_clipboard::KeptCheck`); a fake in tests.
pub type Keeps = Arc<dyn Fn(&Prepared) -> bool + Send + Sync>;

/// What a click on a shown pill acts on and reports to. No `Debug`: it holds the selected text.
#[derive(Clone)]
pub struct Clicks {
    /// The gesture count the pill was shown for.
    pub gestures: u64,
    pub source: PillSource,
    /// Where it was selected (`Shown::origin`); `pid` the app in front when it was shown.
    pub origin: Origin,
    pub inbox: Inbox,
    pub events: Events,
    pub board: OpenBoard,
    /// Presses the app's Copy for a `CanCopy` source.
    pub engine: PressEngine,
    /// Pastes the clipboard for Paste (`system_paste`).
    pub paste: PasteInto,
    /// Set by the first click: a pill acts once.
    pub acted: Cell<bool>,
}

impl Clicks {
    /// A click on `button`: the pill closes (`Msg::Clicked`), then `button` acts on the source;
    /// a later click does nothing. An action runs after the caller's turn, so it may open or
    /// close windows. For `CanCopy` the text is fetched through the app's Copy on the background
    /// executor, then acted on (`outcome`) on the main thread. Paste fetches nothing: it pastes
    /// the clipboard as it is into the app the pill was shown for (`paste`). A click on a
    /// disabled button does nothing at all: the pill stays and a later click still acts.
    pub fn click(&self, button: &PillButton, cx: &mut App) {
        if !button.enabled() {
            return;
        }
        if self.acted.replace(true) {
            log::debug!(
                "pill: gesture {} clicked {} after a click, not acted on",
                self.gestures,
                button.id()
            );
            return;
        }
        self.events.send(Msg::Clicked);
        if matches!(button, PillButton::Paste { .. }) {
            self.log_click(button, None);
            self.inbox.forget_copied(self.gestures);
            (self.paste)(self.origin.pid, &self.inbox, cx);
            return;
        }
        match &self.source {
            PillSource::Text { text, blocks } => {
                self.log_click(button, Some(text.len()));
                self.inbox.forget_copied(self.gestures);
                match button {
                    PillButton::Action(action) => {
                        let (action, given) = (
                            action.clone(),
                            Given {
                                text: text.clone(),
                                blocks: blocks.clone(),
                                origin: Some(self.origin.clone()),
                            },
                        );
                        cx.defer(move |cx| {
                            run_if_ready(&action, given, cx);
                        });
                    }
                    PillButton::Copy => self.copy(text.clone(), cx),
                    PillButton::Paste { .. } => unreachable!("pasted above"),
                }
            }
            PillSource::CanCopy(offer) => {
                self.log_click(button, None);
                self.fetch(button.clone(), offer.clone(), cx);
            }
        }
    }

    /// A click on Close: the pill closes (`Msg::Dismissed`) and nothing acts.
    pub fn dismiss(&self) {
        log::debug!("pill: gesture {} clicked close", self.gestures);
        self.events.send(Msg::Dismissed);
    }

    /// A click on the ⚡ or a "…" button: the pill lays itself out with `menu` open (`None`:
    /// closed). The pill stays and a button still acts.
    pub fn menu(&self, menu: Option<MenuKind>) {
        self.events.send(Msg::Menu(menu));
    }

    /// A click on the quick menu's row of `action`: the global quick action becomes `action`, or
    /// nothing when it is `action` already, stored the way a Settings control stores it after
    /// the click's turn; then the menu closes, the pill laid out with the quick action stored.
    /// The pill stays open and a button still acts.
    pub fn toggle(&self, action: QuickAction, cx: &mut App) {
        let old = quick_action(cx);
        let new = if old == action {
            QuickAction::Nothing
        } else {
            action
        };
        log::debug!(
            "pill: gesture {} quick action {} -> {}",
            self.gestures,
            old.as_config(),
            new.as_config()
        );
        self.store_then_menu("selection.quick_action", json!(new.as_config()), None, cx);
    }

    /// A click on the pin of `id` in the "…" menu of `service`, whose rows are `actions` (ids
    /// in rank order): `id` is shown as a button, or hidden while it is one (`settings::pin`),
    /// stored after the click's turn without the ids the registry does not know (it would
    /// refuse the whole list); then the pill is laid out with that menu still open.
    /// Nothing runs; the pill stays and a button still acts.
    pub fn pin(&self, actions: &[&str], id: &str, service: &'static str, cx: &mut App) {
        let list = settings::read(cx).pinned;
        let on = !settings::pinned(actions, &list).contains(&id);
        log::debug!(
            "pill: gesture {} {} {id}",
            self.gestures,
            if on { "pins" } else { "unpins" }
        );
        let list = crate::settings_window::known_words(
            "selection.pinned",
            settings::pin(actions, &list, id, on),
        );
        self.store_then_menu(
            "selection.pinned",
            json!(list),
            Some(MenuKind::More(service)),
            cx,
        );
    }

    /// Stores `value` at `key` after the click's turn, then asks for `menu` open, in that order
    /// in one deferred call: the re-layout reads the stored value.
    fn store_then_menu(
        &self,
        key: &'static str,
        value: serde_json::Value,
        menu: Option<MenuKind>,
        cx: &mut App,
    ) {
        let events = self.events.clone();
        cx.defer(move |cx| {
            host::store(key, value, cx);
            events.send(Msg::Menu(menu));
        });
    }

    fn log_click(&self, button: &PillButton, len: Option<usize>) {
        let text = len.map_or_else(String::new, |len| format!(", text of {len} bytes"));
        log::debug!(
            "pill: gesture {} clicked {}, gestures now {}, front pid {} (shown for pid {}){text}",
            self.gestures,
            button.id(),
            self.inbox.gestures(),
            pid_text(self.inbox.source().front()),
            pid_text(self.origin.pid),
        );
    }

    /// Writes `text` to the clipboard off the main thread (`copy::copy_in_background`).
    fn copy(&self, text: String, cx: &mut App) {
        let who = format!("pill: gesture {}", self.gestures);
        copy::copy_in_background(self.board.clone(), text, who, cx);
    }

    /// Fetches the text through the app's Copy (and writes a copy the press did not keep) on the
    /// background executor, then acts on it on the main thread and forgets the gesture's copied
    /// text: a forget before the fetch would make it press Copy again.
    fn fetch(&self, button: PillButton, offer: CopyOffer, cx: &mut App) {
        let copy = matches!(button, PillButton::Copy);
        let gestures = self.gestures;
        let fetch = Fetch {
            engine: self.engine.clone(),
            inbox: self.inbox.clone(),
            board: self.board.clone(),
            offer,
            gestures,
        };
        let worked = cx.background_spawn(async move {
            // A click is the user's own ask: pressed whatever the clipboard holds.
            let (board, fetched) = fetch.run(copy, |_| Ok(()));
            let kind = fetched_kind(&fetched);
            let outcome = outcome(copy, fetched);
            let wrote = match (&outcome, board) {
                (Outcome::Write(text), Some(board)) => {
                    copy::copy_logged(board.as_ref(), text, &format!("pill: gesture {gestures}"))
                }
                _ => "",
            };
            (kind, outcome, wrote)
        });
        let (inbox, origin) = (self.inbox.clone(), self.origin.clone());
        cx.spawn(async move |cx| {
            let (kind, outcome, wrote) = worked.await;
            cx.update(|cx| {
                let did = match (outcome, &button) {
                    (Outcome::Run(text), PillButton::Action(action)) => {
                        let given = Given {
                            text,
                            blocks: Vec::new(),
                            origin: Some(origin.clone()),
                        };
                        run_if_ready(action, given, cx);
                        "ran the action"
                    }
                    (Outcome::Write(_), _) => wrote,
                    (Outcome::Done, _) => "done, the app's copy stays",
                    (Outcome::Notice, _) => {
                        notice_no_text(cx);
                        "notice"
                    }
                    (Outcome::Run(_) | Outcome::Silent, _) => "silent",
                };
                inbox.forget_copied(gestures);
                log::debug!(
                    "pill: gesture {gestures} fetched {kind}, gestures now {}, front pid {} \
                     (shown for pid {}), {did}",
                    inbox.gestures(),
                    pid_text(inbox.source().front()),
                    pid_text(origin.pid),
                );
            });
        })
        .detach();
    }
}

/// A fetch of an offered Copy's text for one gesture, for the background executor.
struct Fetch {
    engine: PressEngine,
    inbox: Inbox,
    board: OpenBoard,
    offer: CopyOffer,
    gestures: u64,
}

impl Fetch {
    /// The text through the app's Copy (`PressEngine::fetch_text`, pressed only when
    /// `may_press` allows it), its copy kept on the clipboard (`keep`) or put back, and the
    /// board it was fetched on. Blocks: never on the UI thread.
    fn run(
        self,
        keep: bool,
        may_press: impl FnOnce(&Prepared) -> Result<(), String>,
    ) -> (Option<Box<dyn Pasteboard>>, anyhow::Result<Fetched>) {
        match (self.board)() {
            Ok(board) => {
                let fetched = self.engine.fetch_text(
                    board.as_ref(),
                    &self.inbox,
                    &self.offer,
                    self.gestures,
                    keep,
                    || true,
                    may_press,
                );
                (Some(board), fetched)
            }
            Err(error) => (None, Err(error)),
        }
    }
}

/// What the quick action Read aloud reads at one gesture (`quick_read`).
pub struct QuickRead {
    pub gestures: u64,
    pub source: PillSource,
    /// Where it was selected (`Candidate::origin`).
    pub origin: Origin,
    /// Fetch the text of an offered Copy.
    pub inbox: Inbox,
    pub engine: PressEngine,
    pub board: OpenBoard,
    /// Whether the clipboard an offered Copy would be pressed over is kept.
    pub kept: Keeps,
}

/// The gates of the quick action Copy, for the quick action Read aloud: the same `[selection]`
/// switches and app rules and the clipboard's app rules.
#[derive(Clone)]
struct Gates {
    switches: SelectSwitches,
    select_rules: SelectAppRules,
    clip_rules: AppRules,
}

impl Gates {
    fn now(cx: &App) -> Self {
        let selection = crate::settings::section::<SelectionSettings>(cx, SELECTION);
        let clipboard = crate::settings::section::<ClipboardSettings>(cx, "clipboard");
        Self {
            switches: SelectSwitches {
                on: true,
                ..selection.select_switches()
            },
            select_rules: selection.select_app_rules(),
            clip_rules: clipboard.app_rules(),
        }
    }

    /// Whether an offered Copy may be pressed for a selection in `app` (`may_press`); `kept`
    /// as `Current::kept` for what the clipboard holds right before.
    fn may_press(
        &self,
        app: Option<&AppId>,
        editability: Editability,
        kept: bool,
    ) -> Result<(), String> {
        match select_copy::may_press(
            self.switches,
            &self.select_rules,
            &self.clip_rules,
            app,
            editability,
            kept,
        ) {
            None => Ok(()),
            Some(skip) => Err(format!("as {skip:?}")),
        }
    }

    /// Whether `text` is read (`decide`): never a likely password or token, whatever the
    /// clipboard's password mode.
    fn decide(
        &self,
        text: &str,
        app: Option<&AppId>,
        editability: Editability,
    ) -> Result<(), String> {
        let selection = Selection {
            text,
            app,
            editability,
        };
        match select_copy::decide(
            self.switches,
            &self.select_rules,
            &self.clip_rules,
            &selection,
            PasswordMode::Skip,
            // A read writes nothing to the clipboard: what it holds skips nothing.
            Current {
                same_text: false,
                kept: true,
            },
        ) {
            Verdict::Copy {
                keep_out_of_history: false,
            } => Ok(()),
            Verdict::Copy {
                keep_out_of_history: true,
            } => Err("as a likely password".into()),
            Verdict::Skip(skip) => Err(format!("as {skip:?}")),
        }
    }
}

/// The quick action Read aloud on `read`, once: its action runs on the text when it is ready
/// and the text passes the quick action's gates (`Gates`). An offered Copy is pressed only
/// when `may_press` allows it over what the clipboard holds right before (`QuickRead::kept`),
/// its copy put back, and the text it gave is gated as a read one; the hub keeps it for a
/// click on the pill. Anything else is a debug line.
pub fn quick_read(read: QuickRead, cx: &mut App) {
    let gestures = read.gestures;
    let Some(action) = ready_action(QuickAction::ReadAloud, cx) else {
        return quick_skipped(gestures, "Read aloud is not ready");
    };
    let gates = Gates::now(cx);
    match read.source {
        PillSource::Text { text, blocks } => {
            let origin = read.origin;
            if let Err(why) = gates.decide(&text, origin.app.as_ref(), origin.editability) {
                return quick_skipped(gestures, &why);
            }
            let given = Given {
                text,
                blocks,
                origin: Some(origin),
            };
            cx.defer(move |cx| quick_run(gestures, &action, given, cx));
        }
        PillSource::CanCopy(offer) => {
            let origin = read.origin;
            let may_press = {
                let (gates, app, kept) = (gates.clone(), origin.app.clone(), read.kept);
                let editability = origin.editability;
                move |prepared: &Prepared| {
                    gates.may_press(app.as_ref(), editability, kept(prepared))
                }
            };
            let fetch = Fetch {
                engine: read.engine,
                inbox: read.inbox,
                board: read.board,
                offer,
                gestures,
            };
            let fetched = cx.background_spawn(async move { fetch.run(false, may_press).1 });
            cx.spawn(async move |cx| {
                let fetched = fetched.await;
                cx.update(|cx| match fetched {
                    _ if quick_action(cx) != QuickAction::ReadAloud => {
                        quick_skipped(gestures, "as the quick action changed");
                    }
                    Ok(Fetched::Refused(why)) => {
                        quick_skipped(gestures, &format!("not pressed {why}"));
                    }
                    Ok(Fetched::Text { text, .. }) => {
                        match gates.decide(&text, origin.app.as_ref(), origin.editability) {
                            Ok(()) => {
                                let given = Given {
                                    text,
                                    blocks: Vec::new(),
                                    origin: Some(origin),
                                };
                                quick_run(gestures, &action, given, cx);
                            }
                            Err(why) => quick_skipped(gestures, &why),
                        }
                    }
                    other => quick_skipped(gestures, &format!("fetched {}", fetched_kind(&other))),
                });
            })
            .detach();
        }
    }
}

/// Runs the quick action Read aloud's `action` on `given` while it is ready.
fn quick_run(gestures: u64, action: &SelectionAction, given: Given, cx: &mut App) {
    let len = given.text.len();
    if run_if_ready(action, given, cx) {
        log::debug!("pill: gesture {gestures} quick read aloud ran ({len} bytes)");
    }
}

fn quick_skipped(gestures: u64, why: &str) {
    log::debug!("pill: gesture {gestures} quick read aloud skipped {why}");
}

pub fn pid_text(pid: Option<Pid>) -> String {
    pid.map_or_else(|| "unknown".into(), |pid| pid.0.to_string())
}

/// The kind of a fetch's result for the log: a text's length alone.
fn fetched_kind(fetched: &anyhow::Result<Fetched>) -> String {
    match fetched {
        Ok(Fetched::Text { text, kept }) => format!("Text of {} bytes, kept {kept}", text.len()),
        Ok(other) => format!("{other:?}"),
        Err(error) => format!("error {error:#}"),
    }
}

/// What a click does once the app's Copy was asked for the text (`PressEngine::fetch_text`
/// with `keep` = `copy`). No `Debug` of the text.
#[derive(PartialEq)]
pub enum Outcome {
    /// Run the action on the text.
    Run(String),
    /// Write the text as a plain copy (`copy::copy_text`): the press did not keep it.
    Write(String),
    /// Nothing more: the press kept the app's copy.
    Done,
    /// Tell the user the text could not be got.
    Notice,
    /// Nothing: a newer gesture came or the pill stopped.
    Silent,
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Run(text) => write!(f, "Run({} bytes)", text.len()),
            Self::Write(text) => write!(f, "Write({} bytes)", text.len()),
            Self::Done => f.write_str("Done"),
            Self::Notice => f.write_str("Notice"),
            Self::Silent => f.write_str("Silent"),
        }
    }
}

/// What Copy (`copy`) or an action does with `fetched`.
pub fn outcome(copy: bool, fetched: anyhow::Result<Fetched>) -> Outcome {
    match (copy, fetched) {
        (_, Ok(Fetched::Gone)) => Outcome::Silent,
        (_, Ok(Fetched::NoText | Fetched::NotPressed(_) | Fetched::Refused(_)) | Err(_)) => {
            Outcome::Notice
        }
        (false, Ok(Fetched::Text { text, .. })) => Outcome::Run(text),
        (true, Ok(Fetched::Text { kept: true, .. })) => Outcome::Done,
        (true, Ok(Fetched::Text { text, kept: false })) => Outcome::Write(text),
    }
}

/// The kind of the notice that the selected text could not be got.
const NO_TEXT_NOTICE: &str = "pill.no_text";

/// Tells on the closed island that the selected text could not be got.
fn notice_no_text(cx: &App) {
    // With the island off nothing is connected and the notifier drops the notice.
    if let Some(notices) = cx.try_global::<Notices>() {
        let text = Label::key("pill.notice.no_text");
        notices
            .0
            .notice(Notice::new(NO_TEXT_NOTICE, Glyph::Clipboard, text));
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Mutex;

    use gpui::TestAppContext;
    use toolcrab_core::notice::{Glance, Notifier};
    use toolcrab_core::selection::{CopiedState, NotPressed};
    use toolcrab_core::testing::{capture_logs, logged};
    use toolcrab_platform::{PasteboardContent, PasteboardRead};
    use toolcrab_ui::feature::registered_actions;
    use toolcrab_ui::testing::register;

    use super::super::test_support::{
        Runs, Writes, action, clicked, clicks, copy_clicks, origin, press, text_source,
    };
    use super::*;

    /// The kinds of the notices posted from now on.
    fn notices(cx: &mut TestAppContext) -> Arc<Mutex<Vec<&'static str>>> {
        let (notifier, kinds) = (Notifier::default(), Arc::new(Mutex::new(Vec::new())));
        let seen = kinds.clone();
        notifier.connect(Box::new(move |glance| {
            if let Glance::Notice(notice) = glance {
                seen.lock().unwrap().push(notice.kind);
            }
        }));
        cx.update(|cx| cx.set_global(Notices(notifier)));
        kinds
    }

    /// The text `board` holds; empty for nothing at all.
    fn held(board: &Writes) -> String {
        match board.read() {
            Ok(PasteboardRead::Content {
                content: PasteboardContent::Text(text),
                ..
            }) => text,
            Ok(PasteboardRead::Empty) => String::new(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn an_action_runs_on_a_fetched_text_and_tells_of_none() {
        let text = |kept| {
            Ok(Fetched::Text {
                text: "words".into(),
                kept,
            })
        };
        for kept in [false, true] {
            assert_eq!(outcome(false, text(kept)), Outcome::Run("words".into()));
        }
        assert_eq!(outcome(false, Ok(Fetched::NoText)), Outcome::Notice);
        let busy = Ok(Fetched::NotPressed(NotPressed::Busy));
        assert_eq!(outcome(false, busy), Outcome::Notice);
        assert_eq!(outcome(false, Err(anyhow::anyhow!("x"))), Outcome::Notice);
        assert_eq!(outcome(false, Ok(Fetched::Gone)), Outcome::Silent);
    }

    #[test]
    fn copy_writes_a_fetched_text_its_press_did_not_keep_and_tells_of_none() {
        let text = |kept| {
            Ok(Fetched::Text {
                text: "words".into(),
                kept,
            })
        };
        assert_eq!(outcome(true, text(true)), Outcome::Done);
        assert_eq!(outcome(true, text(false)), Outcome::Write("words".into()));
        assert_eq!(outcome(true, Ok(Fetched::NoText)), Outcome::Notice);
        let busy = Ok(Fetched::NotPressed(NotPressed::NotExact));
        assert_eq!(outcome(true, busy), Outcome::Notice);
        assert_eq!(outcome(true, Err(anyhow::anyhow!("x"))), Outcome::Notice);
        assert_eq!(outcome(true, Ok(Fetched::Gone)), Outcome::Silent);
        assert_eq!(
            format!("{:?}", Outcome::Write("words".into())),
            "Write(5 bytes)"
        );
    }

    #[gpui::test]
    fn an_action_on_the_apps_copy_runs_on_the_text_it_copied_then_forgets_it(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (
            Rc::new(Cell::new(true)),
            Runs::default(),
            Writes::holding("earlier"),
        );
        let kinds = notices(cx);
        let (clicks, mut receiver, _listener, selection) = copy_clicks(&board, Some("app words"));
        let button = PillButton::Action(action("a.read", &ready, &runs));
        cx.update(|cx| clicks.click(&button, cx));
        assert!(clicked(&mut receiver), "told at the click");
        assert_eq!(selection.presses(), 0, "not fetched on the main thread");
        cx.run_until_parked();
        assert_eq!(
            *runs.borrow(),
            [("app words".into(), Vec::new(), Some(origin()))]
        );
        assert_eq!(selection.presses(), 1);
        assert_ne!(held(&board), "app words", "the app's copy is not kept");
        assert!(board.written().is_empty(), "the pill writes nothing");
        assert_eq!(clicks.inbox.copied(), CopiedState::Empty, "forgotten");
        assert!(kinds.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn copy_on_the_apps_copy_keeps_what_the_app_copied(cx: &mut TestAppContext) {
        let board = Writes::holding("earlier");
        let (clicks, mut receiver, _listener, selection) = copy_clicks(&board, Some("app words"));
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(selection.presses(), 1);
        assert_eq!(held(&board), "app words");
        assert!(board.written().is_empty(), "nothing written over it");
        assert_eq!(clicks.inbox.copied(), CopiedState::Empty, "forgotten");
    }

    #[gpui::test]
    fn copy_writes_the_text_a_put_back_press_gave_and_forgets_only_after_its_fetch(
        cx: &mut TestAppContext,
    ) {
        let board = Writes::holding("earlier");
        let (clicks, mut receiver, _listener, selection) = copy_clicks(&board, Some("app words"));
        let PillSource::CanCopy(offer) = &clicks.source else {
            unreachable!()
        };
        let first = clicks
            .engine
            .fetch_text(&board, &clicks.inbox, offer, 0, false, || true, |_| Ok(()))
            .unwrap();
        assert_eq!(outcome(true, Ok(first)), Outcome::Write("app words".into()));
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(
            selection.presses(),
            1,
            "the gesture's one press: no forget before"
        );
        assert_eq!(board.written(), [("app words".into(), false, false)]);
        assert_eq!(clicks.inbox.copied(), CopiedState::Empty, "forgotten after");
    }

    #[gpui::test]
    fn no_text_from_the_apps_copy_is_told_in_a_notice(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let kinds = notices(cx);
        let (clicks, mut receiver, _listener, selection) = copy_clicks(&board, None);
        drop(press(
            &clicks.engine,
            &board.board,
            &selection,
            &clicks.inbox,
        ));
        assert_eq!(clicks.inbox.copied(), CopiedState::NoText);
        let button = PillButton::Action(action("a.read", &ready, &runs));
        cx.update(|cx| clicks.click(&button, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(*kinds.lock().unwrap(), [NO_TEXT_NOTICE]);
        assert!(runs.borrow().is_empty());
        assert_eq!(selection.presses(), 1, "no second press");
        assert_eq!(clicks.inbox.copied(), CopiedState::Empty, "forgotten");
    }

    #[gpui::test]
    fn a_pill_acts_on_its_first_click_alone(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let read = PillButton::Action(action("a.read", &ready, &runs));
        let board = Writes::holding("earlier");
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        cx.update(|cx| {
            clicks.click(&read, cx);
            clicks.click(&read, cx);
            clicks.click(&PillButton::Copy, cx);
        });
        cx.run_until_parked();
        assert!(clicked(&mut receiver), "one Clicked");
        assert_eq!(runs.borrow().len(), 1);
        assert!(board.written().is_empty());

        let (copies, mut receiver, _listener, selection) = copy_clicks(&board, Some("app words"));
        cx.update(|cx| {
            copies.click(&PillButton::Copy, cx);
            copies.click(&read, cx);
        });
        cx.run_until_parked();
        assert!(clicked(&mut receiver), "one Clicked");
        assert_eq!(selection.presses(), 1);
        assert_eq!(runs.borrow().len(), 1, "no second run");
    }

    #[gpui::test]
    fn a_click_on_a_read_text_forgets_the_gestures_copied_text(cx: &mut TestAppContext) {
        let board = Writes::default();
        let (clicks, _receiver, _listener) = clicks(text_source("one two"), board.open());
        let selection = toolcrab_platform::FakeSelection::default();
        drop(press(
            &clicks.engine,
            &board.board,
            &selection,
            &clicks.inbox,
        ));
        assert_eq!(clicks.inbox.copied(), CopiedState::NoText);
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        assert_eq!(clicks.inbox.copied(), CopiedState::Empty, "at the click");
    }

    fn ids(buttons: &[PillButton]) -> Vec<&'static str> {
        buttons.iter().map(PillButton::id).collect()
    }

    #[gpui::test]
    fn copy_and_paste_come_first_then_the_ready_actions_in_order(cx: &mut TestAppContext) {
        let (yes, no, runs) = (
            Rc::new(Cell::new(true)),
            Rc::new(Cell::new(false)),
            Runs::default(),
        );
        cx.update(|cx| {
            let all = vec![
                action("a.first", &yes, &runs),
                action("b.idle", &no, &runs),
                action("c.second", &yes, &runs),
            ];
            assert_eq!(
                ids(&buttons(all, false, cx)),
                [COPY, PASTE, "a.first", "c.second"],
                "a not ready action is not listed"
            );
            assert_eq!(
                ids(&buttons(vec![action("b.idle", &no, &runs)], false, cx)),
                [COPY, PASTE]
            );
            assert_eq!(ids(&buttons(Vec::new(), false, cx)), [COPY, PASTE]);
            assert!(registered_actions(cx).is_empty(), "no registry");
        });
    }

    #[gpui::test]
    fn the_registered_actions_go_by_rank_then_registry_order_after_copy_and_paste(
        cx: &mut TestAppContext,
    ) {
        let (yes, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let ranked = |id, rank| SelectionAction {
            rank,
            ..action(id, &yes, &runs)
        };
        cx.update(|cx| {
            register(
                vec![
                    ranked("a.late", 30),
                    ranked("b.tied", 20),
                    ranked("c.early", 10),
                    ranked("d.tied", 20),
                ],
                cx,
            );
            assert_eq!(
                ids(&buttons(registered_actions(cx), true, cx)),
                [COPY, PASTE, "c.early", "b.tied", "d.tied", "a.late"]
            );
        });
    }

    #[gpui::test]
    fn paste_is_always_right_after_copy_and_enabled_only_where_a_paste_can_work(
        cx: &mut TestAppContext,
    ) {
        use toolcrab_platform::{Capabilities, Capability, Support};
        use toolcrab_ui::paste::{pastes, system_pastes};
        let (yes, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let all = Capabilities::ALL;
        let without = all.with(Capability::SyntheticPaste, Support::Absent);
        cx.update(|cx| {
            // The row's ids, and whether its Paste is enabled.
            let listed = |paste| {
                let row = buttons(vec![action("a.first", &yes, &runs)], paste, cx);
                let enabled = row
                    .iter()
                    .find(|b| b.id() == PASTE)
                    .map(PillButton::enabled);
                (ids(&row), enabled)
            };
            let row = vec![COPY, PASTE, "a.first"];
            for editability in [Editability::Editable, Editability::Unknown] {
                assert_eq!(
                    listed(pastes(editability, &all, true)),
                    (row.clone(), Some(true)),
                    "{editability:?}"
                );
                assert_eq!(
                    listed(pastes(editability, &without, true)),
                    (row.clone(), Some(false)),
                    "{editability:?}: the session sends no paste keys"
                );
                assert_eq!(
                    listed(pastes(editability, &all, false)),
                    (row.clone(), Some(false)),
                    "{editability:?}: no Accessibility"
                );
            }
            assert_eq!(
                listed(pastes(Editability::ReadOnly, &all, true)),
                (row, Some(false)),
                "the place takes no text"
            );
            assert!(!system_pastes(Editability::ReadOnly));
        });
    }

    /// A click on Paste at a pill on `clicks`: it closes, writes nothing, presses nothing and
    /// asks the paste once, for the app the pill was shown for; a second click does nothing.
    fn paste_click(
        clicks: Clicks,
        mut receiver: futures::channel::mpsc::UnboundedReceiver<super::super::Msg>,
        board: &Writes,
        cx: &mut TestAppContext,
    ) {
        let (paste, pasted) = super::super::test_support::pastes();
        let clicks = Clicks { paste, ..clicks };
        cx.update(|cx| {
            clicks.click(&PillButton::Paste { enabled: true }, cx);
            clicks.click(&PillButton::Paste { enabled: true }, cx);
            clicks.click(&PillButton::Copy, cx);
        });
        cx.run_until_parked();
        assert!(clicked(&mut receiver), "closed once");
        assert_eq!(
            *pasted.lock().unwrap(),
            [Some(super::super::test_support::APP)]
        );
        assert!(board.written().is_empty(), "the clipboard is not written");
        assert_eq!(held(board), "earlier", "the clipboard stays as it was");
        assert_eq!(clicks.inbox.copied(), CopiedState::Empty, "forgotten");
    }

    #[gpui::test]
    fn paste_on_a_read_text_pastes_the_clipboard_as_it_is(cx: &mut TestAppContext) {
        let board = Writes::holding("earlier");
        let (clicks, receiver, _listener) = clicks(text_source("one two"), board.open());
        paste_click(clicks, receiver, &board, cx);
    }

    #[gpui::test]
    fn paste_on_the_apps_copy_pastes_the_clipboard_without_pressing_copy(cx: &mut TestAppContext) {
        let board = Writes::holding("earlier");
        let (clicks, receiver, _listener, selection) = copy_clicks(&board, Some("app words"));
        paste_click(clicks, receiver, &board, cx);
        assert_eq!(selection.presses(), 0, "the app's Copy is not pressed");
    }

    #[gpui::test]
    fn a_click_on_a_disabled_paste_does_nothing_and_the_pill_still_acts(cx: &mut TestAppContext) {
        capture_logs();
        let board = Writes::holding("earlier");
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let (paste, pasted) = super::super::test_support::pastes();
        let clicks = Clicks {
            paste,
            gestures: 7171,
            ..clicks
        };
        let mine = || {
            logged()
                .into_iter()
                .filter(|line| line.starts_with("pill: gesture 7171 clicked"))
                .count()
        };
        cx.update(|cx| clicks.click(&PillButton::Paste { enabled: false }, cx));
        cx.run_until_parked();
        assert!(
            receiver.try_recv().is_err(),
            "the pill is not told: it stays"
        );
        assert!(pasted.lock().unwrap().is_empty(), "nothing pasted");
        assert_eq!(mine(), 0, "no click logged");
        assert!(!clicks.acted.get());
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver), "a later click still acts");
        assert_eq!(board.written(), [("one two".into(), false, false)]);
        assert_eq!(mine(), 1);
    }

    #[gpui::test]
    fn an_action_runs_on_the_same_text_and_blocks_after_the_pill_is_told_of_the_click(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let board = Writes::default();
        let source = text_source("one two three");
        let PillSource::Text { text, blocks } = source.clone() else {
            unreachable!()
        };
        let (clicks, mut receiver, _listener) = clicks(source, board.open());
        let button = PillButton::Action(action("a.read", &ready, &runs));
        cx.update(|cx| {
            clicks.click(&button, cx);
            assert!(runs.borrow().is_empty(), "not inside the click's handler");
        });
        cx.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(*runs.borrow(), [(text, blocks, Some(origin()))]);
        assert!(board.written().is_empty(), "no copy");
    }

    #[gpui::test]
    fn an_action_no_longer_ready_at_the_click_runs_nothing(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let (clicks, mut receiver, _listener) =
            clicks(text_source("one two three"), Writes::default().open());
        let button = PillButton::Action(action("a.read", &ready, &runs));
        ready.set(false);
        cx.update(|cx| clicks.click(&button, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver), "the pill still closes");
        assert!(runs.borrow().is_empty());
    }

    #[gpui::test]
    fn the_selected_text_reaches_no_log_line(cx: &mut TestAppContext) {
        capture_logs();
        const MARKER: &str = "pill-act-marker-5c1e9b";
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let source = text_source(MARKER);
        assert!(
            !format!("{source:?}").contains(MARKER),
            "no Debug of the text"
        );
        for held in ["", MARKER] {
            let (board, apps_board) = (Writes::holding(held), Writes::holding(held));
            for button in [
                PillButton::Action(action("a.read", &ready, &runs)),
                PillButton::Copy,
            ] {
                let (clicks, _receiver, _listener) = clicks(source.clone(), board.open());
                cx.update(|cx| clicks.click(&button, cx));
                cx.run_until_parked();
                let (copies, _receiver, _listener, _selection) =
                    copy_clicks(&apps_board, Some(MARKER));
                cx.update(|cx| copies.click(&button, cx));
                cx.run_until_parked();
            }
        }
        assert!(
            logged()
                .iter()
                .any(|line| line.starts_with("pill: gesture 0 fetched Text of"))
        );
        let lines = logged();
        assert!(
            lines
                .iter()
                .any(|line| line.contains("pill: gesture 0 clicked a.read"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("pill: gesture 0 copy written"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("pill: gesture 0 copy skipped"))
        );
        assert!(lines.iter().all(|line| !line.contains(MARKER)));
    }
}
