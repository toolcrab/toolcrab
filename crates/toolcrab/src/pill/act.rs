//! What the pill's buttons are and what a click on one does: the selection actions ready when
//! the pill shows (`FeatureUi::selection_actions`), then Copy. A click closes the pill first
//! (`Msg::Clicked`), then acts on the pill's source. The selected text is never logged.

use std::sync::Arc;

use gpui::{App, AppContext as _};
use toolcrab_core::selection::Inbox;
use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead, Pid, RichText};
use toolcrab_ui::feature::{Given, SelectionAction, UiRegistry};
use toolcrab_ui::{Lucide, key};

use super::{Events, Msg, PillSource};

/// The id of the built-in Copy button.
pub const COPY: &str = "pill.copy";
const COPY_TITLE: &str = key!("settings.selection.copy");

/// A button of the pill.
#[derive(Clone)]
pub enum PillButton {
    Action(SelectionAction),
    Copy,
}

impl PillButton {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Action(action) => action.id,
            Self::Copy => COPY,
        }
    }

    /// The key of its title.
    pub fn title_key(&self) -> &'static str {
        match self {
            Self::Action(action) => action.title_key,
            Self::Copy => COPY_TITLE,
        }
    }

    pub fn icon(&self) -> Lucide {
        match self {
            Self::Action(action) => action.icon,
            Self::Copy => Lucide::Copy,
        }
    }
}

/// Every selection action of the app's features, in registry order; none without a registry.
pub fn registered_actions(cx: &App) -> Vec<SelectionAction> {
    cx.try_global::<UiRegistry>()
        .map(|uis| uis.iter().flat_map(|ui| ui.selection_actions()).collect())
        .unwrap_or_default()
}

/// The pill's buttons now: each of `actions` that is ready, in order, then Copy.
pub fn buttons(actions: Vec<SelectionAction>, cx: &App) -> Vec<PillButton> {
    actions
        .into_iter()
        .filter(|action| (action.ready)(cx))
        .map(PillButton::Action)
        .chain([PillButton::Copy])
        .collect()
}

/// Opens the pasteboard Copy writes to; a fake in tests.
pub type OpenBoard = Arc<dyn Fn() -> anyhow::Result<Box<dyn Pasteboard>> + Send + Sync>;

/// The system's pasteboard.
pub fn system_board() -> OpenBoard {
    Arc::new(toolcrab_platform::system_pasteboard)
}

/// What a click on a shown pill acts on and reports to. No `Debug`: it holds the selected text.
#[derive(Clone)]
pub struct Clicks {
    /// The gesture count the pill was shown for.
    pub gestures: u64,
    /// The app in front when it was shown.
    pub pid: Option<Pid>,
    pub source: PillSource,
    pub inbox: Inbox,
    pub events: Events,
    pub board: OpenBoard,
}

impl Clicks {
    /// A click on `button`: the pill closes (`Msg::Clicked`), then `button` acts on the source.
    /// An action runs after the caller's turn, so it may open or close windows.
    pub fn click(&self, button: &PillButton, cx: &mut App) {
        self.events.send(Msg::Clicked);
        match &self.source {
            PillSource::Text { text, blocks } => {
                self.log_click(button, text.len());
                match button {
                    PillButton::Action(action) => {
                        let (action, given) = (
                            action.clone(),
                            Given {
                                text: text.clone(),
                                blocks: blocks.clone(),
                            },
                        );
                        cx.defer(move |cx| run_if_ready(&action, given, cx));
                    }
                    PillButton::Copy => self.copy(text.clone(), cx),
                }
            }
            PillSource::CanCopy(_) => log::debug!(
                "pill: gesture {} clicked {}, the app's Copy is not served yet",
                self.gestures,
                button.id()
            ),
        }
    }

    fn log_click(&self, button: &PillButton, len: usize) {
        let pid = |pid: Option<Pid>| pid.map_or_else(|| "unknown".into(), |pid| pid.0.to_string());
        log::debug!(
            "pill: gesture {} clicked {}, gestures now {}, front pid {} (shown for pid {}), \
             text of {len} bytes",
            self.gestures,
            button.id(),
            self.inbox.gestures(),
            pid(self.inbox.source().front()),
            pid(self.pid),
        );
    }

    /// Writes `text` to the clipboard off the main thread: a pasteboard read may wait on the
    /// app that holds the content.
    fn copy(&self, text: String, cx: &mut App) {
        let (board, gestures) = (self.board.clone(), self.gestures);
        cx.background_spawn(async move {
            match board().and_then(|board| copy_text(board.as_ref(), &text)) {
                Ok(wrote) => log::debug!(
                    "pill: gesture {gestures} copy {}",
                    if wrote {
                        "written"
                    } else {
                        "skipped, the clipboard holds the text"
                    }
                ),
                Err(error) => log::error!("the pill cannot copy the selection: {error:#}"),
            }
        })
        .detach();
    }
}

/// Runs `action` on `given` while it is ready; else nothing but a debug line.
fn run_if_ready(action: &SelectionAction, given: Given, cx: &mut App) {
    if (action.ready)(cx) {
        (action.run)(given, cx);
    } else {
        log::debug!("pill: {} is no longer ready, not run", action.id);
    }
}

/// Writes `text` as a plain copy of the user (unmarked, not concealed) unless the clipboard
/// holds exactly it; whether it wrote.
pub fn copy_text(board: &dyn Pasteboard, text: &str) -> anyhow::Result<bool> {
    let held = matches!(
        board.read(),
        Ok(PasteboardRead::Content { content: PasteboardContent::Text(held), .. }) if held == text
    );
    if held {
        return Ok(false);
    }
    let content = PasteboardContent::Text(text.to_string());
    board.write(&content, &RichText::default(), false)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::TestAppContext;
    use toolcrab_core::testing::{capture_logs, logged};

    use super::super::test_support::{Runs, Writes, action, clicked, clicks, text_source};
    use super::*;

    fn ids(buttons: &[PillButton]) -> Vec<&'static str> {
        buttons.iter().map(PillButton::id).collect()
    }

    #[gpui::test]
    fn the_ready_actions_come_in_order_then_copy(cx: &mut TestAppContext) {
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
                ids(&buttons(all, cx)),
                ["a.first", "c.second", COPY],
                "a not ready action is not listed"
            );
            assert_eq!(
                ids(&buttons(vec![action("b.idle", &no, &runs)], cx)),
                [COPY]
            );
            assert_eq!(ids(&buttons(Vec::new(), cx)), [COPY]);
            assert!(registered_actions(cx).is_empty(), "no registry");
        });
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
        assert_eq!(*runs.borrow(), [(text, blocks)]);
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
    fn copy_writes_the_text_once_plain_unmarked_and_not_concealed(cx: &mut TestAppContext) {
        let board = Writes::holding("something else");
        let (clicks, mut receiver, _listener) = clicks(text_source("one two three"), board.open());
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(board.written(), [("one two three".into(), false, false)]);
        assert_eq!(board.change_count(), 1, "one write");
    }

    #[gpui::test]
    fn copy_writes_nothing_when_the_clipboard_holds_the_text(cx: &mut TestAppContext) {
        let board = Writes::holding("one two three");
        let (clicks, mut receiver, _listener) = clicks(text_source("one two three"), board.open());
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert!(clicked(&mut receiver));
        assert!(board.written().is_empty());
        assert_eq!(board.change_count(), 0);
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
            let (clicks, _receiver, _listener) =
                clicks(source.clone(), Writes::holding(held).open());
            cx.update(|cx| {
                clicks.click(&PillButton::Action(action("a.read", &ready, &runs)), cx);
                clicks.click(&PillButton::Copy, cx);
            });
            cx.run_until_parked();
        }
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
