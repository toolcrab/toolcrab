//! The quick-strip buttons of Read aloud, in the panel the tray icon opens and in the island:
//! Read selection and Read clipboard, disabled with the reason while the voice cannot read, and
//! Stop reading, which shows by itself while a reading runs.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window};
use gpui_component::Disableable;
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::Capability;
use toolcrab_ui::feature::{Automatic, QuickSpec};
use toolcrab_ui::paste::{FOCUS_POLL, FOCUS_WAIT};
use toolcrab_ui::{Lucide, QuickItem, QuickShape, host, key};

use super::{ReadAloudGlobal, ReadAloudModel, SharedGlobal};
use crate::service::{ReadError, Reason, State, Status};
use crate::{READ_CLIPBOARD, READ_SELECTION, STOP, read_error_text};

/// What a button does; its quick id is its command's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    ReadSelection,
    ReadClipboard,
    Stop,
}

impl Action {
    pub(crate) const ALL: [Action; 3] =
        [Action::ReadSelection, Action::ReadClipboard, Action::Stop];

    pub(crate) fn command(self) -> &'static str {
        match self {
            Action::ReadSelection => READ_SELECTION,
            Action::ReadClipboard => READ_CLIPBOARD,
            Action::Stop => STOP,
        }
    }

    fn of(id: &str) -> Option<Action> {
        Action::ALL
            .into_iter()
            .find(|action| action.command() == id)
    }

    pub(crate) fn title_key(self) -> &'static str {
        match self {
            Action::ReadSelection => key!("read_aloud.quick.read_selection"),
            Action::ReadClipboard => key!("read_aloud.quick.read_clipboard"),
            Action::Stop => key!("read_aloud.quick.stop"),
        }
    }

    fn icon(self) -> Lucide {
        match self {
            Action::ReadSelection => Lucide::TextQuote,
            Action::ReadClipboard => Lucide::ClipboardType,
            Action::Stop => Lucide::Square,
        }
    }
}

/// The buttons offered for the strips, after dictation's (45). Stop is no default: it shows by
/// itself while a reading runs.
pub(crate) fn specs() -> Vec<QuickSpec> {
    Action::ALL
        .into_iter()
        .zip(46..)
        .map(|(action, rank)| QuickSpec {
            id: action.command(),
            title_key: action.title_key(),
            rank,
            default: action != Action::Stop,
            actions: match action {
                Action::ReadSelection => &[READ_SELECTION],
                Action::ReadClipboard => &[READ_CLIPBOARD],
                Action::Stop => &[STOP],
            },
            needs: (action == Action::ReadSelection).then_some(Capability::SelectionCopy),
        })
        .collect()
}

/// Stop reading while a reading runs (`status`: the service's last, `None` while it does not run).
pub(crate) fn automatic(status: Option<&Status>) -> Vec<Automatic> {
    if status.is_some_and(|status| status.reading) {
        vec![Automatic {
            id: STOP,
            widget: None,
        }]
    } else {
        Vec::new()
    }
}

/// How a button shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub enabled: bool,
    pub tooltip: String,
}

/// `action`'s button while the service last said `status` (`None`: no status yet, it starts),
/// its texts in `locale`. A read stays possible while one runs: it replaces it.
pub(crate) fn shown(action: Action, status: Option<&Status>, locale: &str) -> Shown {
    let title = toolcrab_ui::i18n::text_in(locale, action.title_key(), &[]);
    let because = |reason: String| Shown {
        enabled: false,
        tooltip: toolcrab_ui::i18n::text_in(
            locale,
            key!("read_aloud.quick.unready"),
            &[("action", &title), ("reason", &reason)],
        ),
    };
    let ready = Shown {
        enabled: true,
        tooltip: title.clone(),
    };
    match (action, status) {
        (Action::Stop, Some(status)) if status.reading => ready,
        (Action::Stop, _) => because(toolcrab_ui::i18n::text_in(
            locale,
            key!("read_aloud.quick.not_reading"),
            &[],
        )),
        (_, None) => because(read_error_text(
            locale,
            &ReadError::Unready(Reason::Starting),
        )),
        (_, Some(status)) => match &status.state {
            State::Ready => ready,
            State::Unready(reason) => {
                because(read_error_text(locale, &ReadError::Unready(reason.clone())))
            }
        },
    }
}

/// The views of those of `ids` that are Read aloud's.
pub(crate) fn build(ids: &[&str], cx: &mut App) -> Vec<QuickItem> {
    let Some(model) = cx
        .try_global::<ReadAloudGlobal>()
        .map(|global| global.0.clone())
    else {
        return Vec::new();
    };
    ids.iter()
        .filter_map(|id| Action::of(id))
        .map(|action| {
            let model = model.clone();
            QuickItem {
                id: action.command(),
                title_key: action.title_key(),
                view: cx.new(|cx| QuickRead::new(action, model, cx)).into(),
                shape: QuickShape::TOGGLE,
            }
        })
        .collect()
}

/// Runs `action` as the user from a quick strip. The selection is read once the panels closed
/// and the focus left Toolcrab (`is_active`), so it is the app the user was in that is asked;
/// when Toolcrab keeps the focus past `FOCUS_WAIT` it is refused as `ReadError::FocusStayed`.
pub(crate) fn run(action: Action, is_active: fn() -> bool, cx: &mut App) {
    let command = Command::new(action.command(), json!({}));
    if action != Action::ReadSelection {
        host::dispatch_from_quick(command, cx);
        return;
    }
    let closes = host::close_before(host::QUICK_STRIP, READ_SELECTION, cx);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(toolcrab_platform::PASTE_DELAY)
            .await;
        let mut waited = Duration::ZERO;
        while closes && is_active() && waited < FOCUS_WAIT {
            cx.background_executor().timer(FOCUS_POLL).await;
            waited += FOCUS_POLL;
        }
        let stayed = is_active();
        cx.update(|cx| {
            if stayed {
                if let Some(shared) = cx.try_global::<SharedGlobal>() {
                    shared.0.refuse(ReadError::FocusStayed);
                }
            } else {
                host::dispatch(command, cx);
            }
        });
    })
    .detach();
}

struct QuickRead {
    action: Action,
    _model: Subscription,
}

impl QuickRead {
    fn new(action: Action, model: Entity<ReadAloudModel>, cx: &mut Context<Self>) -> Self {
        Self {
            action,
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for QuickRead {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = cx
            .try_global::<SharedGlobal>()
            .and_then(|shared| shared.0.status());
        let action = self.action;
        let shown = shown(action, status.as_ref(), &toolcrab_ui::i18n::locale());
        toolcrab_ui::quick_toggle(
            gpui::ElementId::Name(format!("quick-{}", action.command()).into()),
            action.icon(),
            false,
            false,
            shown.tooltip,
        )
        .disabled(!shown.enabled)
        .on_click(move |_, _, cx| run(action, toolcrab_platform::this_app_is_active, cx))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;

    use toolcrab_core::Settings;
    use toolcrab_fetch::set::{DownloadFailure, FailureCause, ModelState};
    use toolcrab_tts::models::Q8;
    use toolcrab_ui::i18n::{LANGUAGES, text_in};

    use super::*;

    fn status(state: State, reading: bool) -> Status {
        Status {
            state,
            set: &Q8,
            model: ModelState::Ready,
            delete_failure: None,
            reading,
            no_room: None,
        }
    }

    fn reasons() -> Vec<Reason> {
        vec![
            Reason::Starting,
            Reason::HelperMissing(PathBuf::from("/Applications/Toolcrab.app/toolcrab-tts")),
            Reason::EngineFailed("no Metal device".into()),
            Reason::NoModel,
            Reason::Downloading {
                done: 1,
                total: 630_000_000,
            },
            Reason::DownloadFailed(DownloadFailure {
                cause: FailureCause::Network,
                detail: "connection reset".into(),
            }),
        ]
    }

    #[test]
    fn the_read_buttons_come_first_by_default_and_stop_only_by_choice() {
        let specs = specs();
        let ids: Vec<&str> = specs.iter().map(|spec| spec.id).collect();
        assert_eq!(ids, [READ_SELECTION, READ_CLIPBOARD, STOP]);
        assert_eq!(
            specs.iter().map(|spec| spec.rank).collect::<Vec<_>>(),
            [46, 47, 48]
        );
        assert_eq!(
            specs.iter().map(|spec| spec.default).collect::<Vec<_>>(),
            [true, true, false]
        );
        for spec in &specs {
            assert_eq!(spec.actions, [spec.id], "{} runs its own command", spec.id);
        }
        assert_eq!(specs[0].needs, Some(Capability::SelectionCopy));
        assert_eq!(
            specs[1].needs, None,
            "the clipboard is there on every system"
        );
        assert_eq!(specs[2].needs, None);
    }

    #[test]
    fn stop_shows_by_itself_only_while_a_reading_runs() {
        assert!(automatic(None).is_empty(), "the service does not run");
        assert!(automatic(Some(&status(State::Ready, false))).is_empty());
        assert_eq!(
            automatic(Some(&status(State::Ready, true))),
            [Automatic {
                id: STOP,
                widget: None
            }]
        );
        let unready = status(State::Unready(Reason::NoModel), true);
        assert_eq!(automatic(Some(&unready)).len(), 1, "a reading still stops");
    }

    #[test]
    fn the_read_buttons_work_once_ready_also_while_one_reads() {
        for reading in [false, true] {
            let ready = status(State::Ready, reading);
            assert_eq!(
                shown(Action::ReadSelection, Some(&ready), "en"),
                Shown {
                    enabled: true,
                    tooltip: "Read selection".into()
                }
            );
            assert_eq!(
                shown(Action::ReadClipboard, Some(&ready), "en"),
                Shown {
                    enabled: true,
                    tooltip: "Read clipboard".into()
                }
            );
        }
        let no_room = Status {
            no_room: Some(toolcrab_engine_kit::NoRoom {
                needs: 900_000_000,
                busy: 2_000_000_000,
            }),
            ..status(State::Ready, false)
        };
        assert!(
            shown(Action::ReadClipboard, Some(&no_room), "en").enabled,
            "the next reading tries again"
        );
    }

    #[test]
    fn every_unready_state_disables_the_read_buttons_with_its_reason() {
        for reason in reasons() {
            let unready = status(State::Unready(reason.clone()), false);
            let said = read_error_text("en", &ReadError::Unready(reason.clone()));
            for (action, title) in [
                (Action::ReadSelection, "Read selection"),
                (Action::ReadClipboard, "Read clipboard"),
            ] {
                assert_eq!(
                    shown(action, Some(&unready), "en"),
                    Shown {
                        enabled: false,
                        tooltip: format!("{title}: {said}")
                    },
                    "{reason:?}"
                );
            }
        }
        let starting = read_error_text("en", &ReadError::Unready(Reason::Starting));
        assert_eq!(
            shown(Action::ReadClipboard, None, "en"),
            Shown {
                enabled: false,
                tooltip: format!("Read clipboard: {starting}")
            },
            "no status yet: it starts"
        );
    }

    #[test]
    fn stop_works_only_while_a_reading_runs_whatever_the_model() {
        let idle = "Stop reading: Nothing is being read aloud.";
        assert_eq!(
            shown(Action::Stop, None, "en"),
            Shown {
                enabled: false,
                tooltip: idle.into()
            }
        );
        for state in [State::Ready, State::Unready(Reason::NoModel)] {
            assert!(!shown(Action::Stop, Some(&status(state.clone(), false)), "en").enabled);
            assert_eq!(
                shown(Action::Stop, Some(&status(state, true)), "en"),
                Shown {
                    enabled: true,
                    tooltip: "Stop reading".into()
                }
            );
        }
    }

    #[test]
    fn the_button_texts_are_translated_in_every_language() {
        let keys = Action::ALL
            .map(Action::title_key)
            .into_iter()
            .chain([key!("read_aloud.quick.not_reading")]);
        for key in keys {
            let english = text_in("en", key, &[]);
            for language in LANGUAGES {
                let text = text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
                assert!(
                    language.code == "en" || text != english,
                    "{key} untranslated in {}",
                    language.code
                );
            }
        }
        for language in LANGUAGES {
            let unready = shown(Action::ReadClipboard, None, language.code);
            let title = text_in(language.code, Action::ReadClipboard.title_key(), &[]);
            assert!(
                unready.tooltip.starts_with(&title) && unready.tooltip.len() > title.len() + 2,
                "{}: {}",
                language.code,
                unready.tooltip
            );
            assert!(!unready.tooltip.contains("%{"), "{}", unready.tooltip);
        }
    }

    thread_local! {
        static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static ACTIVE_CHECKS: Cell<u32> = const { Cell::new(0) };
    }

    fn logged() -> Vec<String> {
        LOG.with(|log| log.borrow().clone())
    }

    fn note(entry: String) {
        LOG.with(|log| log.borrow_mut().push(entry));
    }

    struct NoSettings(Settings);

    impl gpui::Global for NoSettings {}

    fn test_host() -> host::Host {
        host::Host {
            settings: |cx| &cx.global::<NoSettings>().0,
            log_problems: |_, _, _| {},
            update: |_, _| {},
            store: |_, _, _| {},
            dispatch: |command, _| {
                note(command.name);
                true
            },
            leaves_panels: |name| name == READ_SELECTION,
            is_running: |_, _| true,
            show_tool: |_, _| {},
            show_settings: |_, _| {},
            close_panels: |_| note("close".into()),
            config_path: |_| None,
            loaded_at_start: |_| true,
            config_unread: |_| false,
            expected_width: |_, _| 0.0,
            rebind_hotkeys: |_| {},
        }
    }

    fn start(cx: &mut gpui::TestAppContext) {
        LOG.with(|log| log.borrow_mut().clear());
        ACTIVE_CHECKS.with(|checks| checks.set(0));
        cx.update(|cx| {
            cx.set_global(test_host());
            cx.set_global(NoSettings(Settings::default()));
        });
    }

    fn never_active() -> bool {
        false
    }

    fn always_active() -> bool {
        true
    }

    /// Toolcrab keeps the focus for its first two checks.
    fn active_twice() -> bool {
        ACTIVE_CHECKS.with(|checks| {
            checks.set(checks.get() + 1);
            checks.get() <= 2
        })
    }

    #[gpui::test]
    fn the_clipboard_and_stop_run_their_commands_at_once_and_leave_the_panels_open(
        cx: &mut gpui::TestAppContext,
    ) {
        start(cx);
        cx.update(|cx| run(Action::ReadClipboard, always_active, cx));
        assert_eq!(logged(), [READ_CLIPBOARD]);
        cx.update(|cx| run(Action::Stop, always_active, cx));
        assert_eq!(logged(), [READ_CLIPBOARD, STOP]);
    }

    #[gpui::test]
    fn the_selection_is_read_after_the_panels_closed_and_the_focus_went_back(
        cx: &mut gpui::TestAppContext,
    ) {
        start(cx);
        cx.update(|cx| run(Action::ReadSelection, never_active, cx));
        assert_eq!(logged(), ["close"], "nothing is read while the panel is up");
        cx.executor()
            .advance_clock(toolcrab_platform::PASTE_DELAY - Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(logged(), ["close"]);
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(logged(), ["close", READ_SELECTION]);
    }

    #[gpui::test]
    fn the_selection_waits_while_toolcrab_keeps_the_focus(cx: &mut gpui::TestAppContext) {
        start(cx);
        cx.update(|cx| run(Action::ReadSelection, active_twice, cx));
        cx.executor()
            .advance_clock(toolcrab_platform::PASTE_DELAY + FOCUS_POLL);
        cx.run_until_parked();
        assert_eq!(logged(), ["close"], "still with Toolcrab after one poll");
        cx.executor().advance_clock(FOCUS_POLL);
        cx.run_until_parked();
        assert_eq!(logged(), ["close", READ_SELECTION]);
    }

    #[gpui::test]
    fn the_selection_is_refused_when_the_focus_never_leaves(cx: &mut gpui::TestAppContext) {
        start(cx);
        let model = std::sync::Arc::new(crate::tests::ReadsSeven::default());
        let shared = crate::Shared {
            model: std::sync::Mutex::new(Some(model.clone())),
            ..Default::default()
        };
        cx.update(|cx| cx.set_global(SharedGlobal(std::sync::Arc::new(shared))));
        cx.update(|cx| run(Action::ReadSelection, always_active, cx));
        cx.executor()
            .advance_clock(toolcrab_platform::PASTE_DELAY + FOCUS_WAIT - FOCUS_POLL);
        cx.run_until_parked();
        assert_eq!(logged(), ["close"]);
        assert!(model.refused.lock().unwrap().is_empty(), "it still waits");
        cx.executor().advance_clock(FOCUS_POLL);
        cx.run_until_parked();
        assert_eq!(
            logged(),
            ["close"],
            "Toolcrab's own selection is never read"
        );
        assert_eq!(*model.refused.lock().unwrap(), [ReadError::FocusStayed]);
        cx.executor().advance_clock(FOCUS_WAIT);
        cx.run_until_parked();
        assert_eq!(model.refused.lock().unwrap().len(), 1, "told once");
    }
}
