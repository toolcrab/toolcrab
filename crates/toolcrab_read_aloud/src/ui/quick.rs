//! The quick-strip buttons of Read aloud, in the panel the tray icon opens and in the island:
//! Read selection and Read clipboard, which open the setup while the voice model is missing,
//! disabled with the reason while the voice model cannot read otherwise, and Pause / Resume and
//! Stop reading, which show by themselves while a reading runs.

use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window};
use gpui_component::Disableable;
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::Capability;
use toolcrab_ui::feature::{Automatic, QuickSpec};
use toolcrab_ui::paste::after_focus_left;
use toolcrab_ui::{Lucide, QuickItem, QuickShape, host, key};

use super::{ReadAloudGlobal, ReadAloudModel, SharedGlobal};
use crate::service::{ReadError, Reason, State, Status};
use crate::{ID, PAUSE, READ_CLIPBOARD, READ_SELECTION, RESUME, STOP, read_error_text};

/// What a button does; its quick id is its command's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    ReadSelection,
    ReadClipboard,
    /// Pause, or Resume while paused.
    Pause,
    Stop,
}

impl Action {
    const ALL: [Action; 4] = [
        Action::ReadSelection,
        Action::ReadClipboard,
        Action::Pause,
        Action::Stop,
    ];

    fn command(self) -> &'static str {
        match self {
            Action::ReadSelection => READ_SELECTION,
            Action::ReadClipboard => READ_CLIPBOARD,
            Action::Pause => PAUSE,
            Action::Stop => STOP,
        }
    }

    /// The command a click runs while the reading is `paused` or not.
    fn command_when(self, paused: bool) -> &'static str {
        match self {
            Action::Pause if paused => RESUME,
            _ => self.command(),
        }
    }

    fn of(id: &str) -> Option<Action> {
        Action::ALL
            .into_iter()
            .find(|action| action.command() == id)
    }

    fn title_key(self) -> &'static str {
        match self {
            Action::ReadSelection => key!("read_aloud.quick.read_selection"),
            Action::ReadClipboard => key!("read_aloud.quick.read_clipboard"),
            Action::Pause => key!("read_aloud.player.pause"),
            Action::Stop => key!("read_aloud.quick.stop"),
        }
    }

    /// The key of its title while the reading is `paused` or not, the words of the player's button.
    fn title_key_when(self, paused: bool) -> &'static str {
        match self {
            Action::Pause if paused => key!("read_aloud.player.resume"),
            _ => self.title_key(),
        }
    }

    fn icon(self, paused: bool) -> Lucide {
        match self {
            Action::ReadSelection => Lucide::TextQuote,
            Action::ReadClipboard => Lucide::ClipboardType,
            Action::Pause if paused => Lucide::Play,
            Action::Pause => Lucide::Pause,
            Action::Stop => Lucide::Square,
        }
    }

    /// Shows by itself while a reading runs and is no default.
    fn while_reading(self) -> bool {
        matches!(self, Action::Pause | Action::Stop)
    }
}

/// The buttons offered for the strips, after dictation's (45). Pause and Stop are no defaults:
/// they show by themselves while a reading runs.
pub(crate) fn specs() -> Vec<QuickSpec> {
    Action::ALL
        .into_iter()
        .zip(46..)
        .map(|(action, rank)| QuickSpec {
            id: action.command(),
            title_key: action.title_key(),
            rank,
            default: !action.while_reading(),
            actions: match action {
                Action::ReadSelection => &[READ_SELECTION],
                Action::ReadClipboard => &[READ_CLIPBOARD],
                Action::Pause => &[PAUSE, RESUME],
                Action::Stop => &[STOP],
            },
            needs: (action == Action::ReadSelection).then_some(Capability::SelectionCopy),
        })
        .collect()
}

/// Pause / Resume and Stop reading while a reading runs (`status`: the service's last, `None`
/// while it does not run).
pub(crate) fn automatic(status: Option<&Status>) -> Vec<Automatic> {
    if !status.is_some_and(|status| status.reading) {
        return Vec::new();
    }
    Action::ALL
        .into_iter()
        .filter(|action| action.while_reading())
        .map(|action| Automatic {
            id: action.command(),
            widget: None,
        })
        .collect()
}

/// How a button shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub enabled: bool,
    pub tooltip: String,
    /// A click opens Settings → Read aloud instead of running the action.
    pub sets_up: bool,
}

/// `action`'s button while the service last said `status` (`None`: no status yet, it starts),
/// its texts in `locale`. A read stays possible while one runs: it replaces it. Without the
/// voice model it opens the setup, as dictation's button does.
pub(crate) fn shown(action: Action, status: Option<&Status>, locale: &str) -> Shown {
    let paused = status.is_some_and(|status| status.paused);
    let title = toolcrab_ui::i18n::text_in(locale, action.title_key_when(paused), &[]);
    let because = |reason: String| Shown {
        enabled: false,
        tooltip: toolcrab_ui::i18n::text_in(
            locale,
            key!("read_aloud.quick.unready"),
            &[("action", &title), ("reason", &reason)],
        ),
        sets_up: false,
    };
    let ready = Shown {
        enabled: true,
        tooltip: title.clone(),
        sets_up: false,
    };
    let setup = || Shown {
        enabled: true,
        tooltip: toolcrab_ui::i18n::text_in(locale, key!("read_aloud.quick.setup"), &[]),
        sets_up: true,
    };
    match (action, status) {
        (Action::Pause | Action::Stop, Some(status)) if status.reading => ready,
        (Action::Pause | Action::Stop, _) => because(toolcrab_ui::i18n::text_in(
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
            State::Unready(Reason::NoModel | Reason::DownloadFailed(_)) => setup(),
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

/// A click on `action`'s button as it is `shown` while the reading is `paused` or not: opens the
/// setup, or runs it (`run`).
fn click(action: Action, shown: &Shown, paused: bool, is_active: fn() -> bool, cx: &mut App) {
    if shown.sets_up {
        host::show_settings(ID, cx);
    } else {
        run(action, paused, is_active, cx);
    }
}

/// Runs `action` as the user from a quick strip. The selection is read once the panels closed
/// and the focus left Toolcrab (`is_active`, `after_focus_left`), so it is the app the user was
/// in that is asked; when Toolcrab keeps the focus it is refused as `ReadError::FocusStayed`.
fn run(action: Action, paused: bool, is_active: fn() -> bool, cx: &mut App) {
    let command = Command::new(action.command_when(paused), json!({}));
    if action != Action::ReadSelection {
        host::dispatch_from_quick(command, cx);
        return;
    }
    let closes = host::close_before(host::QUICK_STRIP, READ_SELECTION, cx);
    after_focus_left(closes, is_active, cx, move |left, cx| {
        if left {
            host::dispatch(command, cx);
        } else if let Some(shared) = cx.try_global::<SharedGlobal>() {
            shared.0.refuse(ReadError::FocusStayed);
        }
    });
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
        let paused = status.as_ref().is_some_and(|status| status.paused);
        let shown = shown(action, status.as_ref(), &toolcrab_ui::i18n::locale());
        toolcrab_ui::quick_toggle(
            gpui::ElementId::Name(format!("quick-{}", action.command()).into()),
            action.icon(paused),
            false,
            false,
            shown.tooltip.clone(),
        )
        .disabled(!shown.enabled)
        .on_click(move |_, _, cx| {
            click(
                action,
                &shown,
                paused,
                toolcrab_platform::this_app_is_active,
                cx,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::time::Duration;

    use toolcrab_core::Settings;
    use toolcrab_fetch::set::{DownloadFailure, FailureCause, ModelState};
    use toolcrab_tts::models::Q8;
    use toolcrab_ui::i18n::{LANGUAGES, text_in};
    use toolcrab_ui::paste::{FOCUS_POLL, FOCUS_WAIT};

    use super::*;

    fn status(state: State, reading: bool) -> Status {
        Status {
            state,
            set: &Q8,
            model: ModelState::Ready,
            delete_failure: None,
            reading,
            paused: false,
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
    fn the_read_buttons_come_first_by_default_and_pause_and_stop_only_by_choice() {
        let specs = specs();
        let ids: Vec<&str> = specs.iter().map(|spec| spec.id).collect();
        assert_eq!(ids, [READ_SELECTION, READ_CLIPBOARD, PAUSE, STOP]);
        assert_eq!(
            specs.iter().map(|spec| spec.rank).collect::<Vec<_>>(),
            [46, 47, 48, 49]
        );
        assert_eq!(
            specs.iter().map(|spec| spec.default).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        for spec in specs.iter().filter(|spec| spec.id != PAUSE) {
            assert_eq!(spec.actions, [spec.id], "{} runs its own command", spec.id);
        }
        assert_eq!(specs[2].actions, [PAUSE, RESUME]);
        assert_eq!(specs[0].needs, Some(Capability::SelectionCopy));
        assert_eq!(
            specs[1].needs, None,
            "the clipboard is there on every system"
        );
        assert_eq!(specs[2].needs, None);
        assert_eq!(specs[3].needs, None);
    }

    #[test]
    fn pause_and_stop_show_by_themselves_only_while_a_reading_runs() {
        assert!(automatic(None).is_empty(), "the service does not run");
        assert!(automatic(Some(&status(State::Ready, false))).is_empty());
        let paused_idle = Status {
            paused: true,
            ..status(State::Ready, false)
        };
        assert!(automatic(Some(&paused_idle)).is_empty(), "no reading");
        let both = [
            Automatic {
                id: PAUSE,
                widget: None,
            },
            Automatic {
                id: STOP,
                widget: None,
            },
        ];
        assert_eq!(automatic(Some(&status(State::Ready, true))), both);
        let paused = Status {
            paused: true,
            ..status(State::Ready, true)
        };
        assert_eq!(automatic(Some(&paused)), both, "the same item resumes");
        let unready = status(State::Unready(Reason::NoModel), true);
        assert_eq!(automatic(Some(&unready)).len(), 2, "a reading still stops");
    }

    #[test]
    fn pause_sits_right_before_stop_and_follows_the_state() {
        let specs = specs();
        let rank = |id| specs.iter().find(|spec| spec.id == id).unwrap().rank;
        assert_eq!(rank(PAUSE) + 1, rank(STOP), "Stop stays last");
        let reading = status(State::Ready, true);
        let paused = Status {
            paused: true,
            ..status(State::Ready, true)
        };
        assert_eq!(
            shown(Action::Pause, Some(&reading), "en"),
            plain(true, "Pause")
        );
        assert_eq!(
            shown(Action::Pause, Some(&paused), "en"),
            plain(true, "Resume")
        );
        assert_eq!(
            shown(Action::Pause, Some(&paused), "ru").tooltip,
            text_in("ru", key!("read_aloud.player.resume"), &[]),
            "the player's words"
        );
        assert_eq!(
            shown(Action::Pause, None, "en"),
            plain(false, "Pause: Nothing is being read aloud.")
        );
        assert!(!shown(Action::Pause, Some(&status(State::Ready, false)), "en").enabled);
        assert_eq!(Action::Pause.icon(false), Lucide::Pause);
        assert_eq!(Action::Pause.icon(true), Lucide::Play);
    }

    #[test]
    fn the_read_buttons_work_once_ready_also_while_one_reads() {
        for reading in [false, true] {
            let ready = status(State::Ready, reading);
            assert_eq!(
                shown(Action::ReadSelection, Some(&ready), "en"),
                plain(true, "Read selection")
            );
            assert_eq!(
                shown(Action::ReadClipboard, Some(&ready), "en"),
                plain(true, "Read clipboard")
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

    fn plain(enabled: bool, tooltip: &str) -> Shown {
        Shown {
            enabled,
            tooltip: tooltip.into(),
            sets_up: false,
        }
    }

    fn sets_up(reason: &Reason) -> bool {
        matches!(reason, Reason::NoModel | Reason::DownloadFailed(_))
    }

    #[test]
    fn a_missing_voice_model_turns_the_read_buttons_into_its_setup() {
        let missing: Vec<Reason> = reasons().into_iter().filter(sets_up).collect();
        assert_eq!(missing.len(), 2, "no model, a failed download");
        for reason in missing {
            for reading in [false, true] {
                let unready = status(State::Unready(reason.clone()), reading);
                for action in [Action::ReadSelection, Action::ReadClipboard] {
                    assert_eq!(
                        shown(action, Some(&unready), "en"),
                        Shown {
                            enabled: true,
                            tooltip: "Set up Read aloud".into(),
                            sets_up: true,
                        },
                        "{reason:?}, {action:?}"
                    );
                }
                assert!(
                    !shown(Action::Stop, Some(&unready), "en").sets_up,
                    "Stop only stops"
                );
            }
        }
    }

    #[test]
    fn every_other_unready_state_disables_the_read_buttons_with_its_reason() {
        let others: Vec<Reason> = reasons()
            .into_iter()
            .filter(|reason| !sets_up(reason))
            .collect();
        assert_eq!(others.len(), 4, "starting, helper, engine, downloading");
        for reason in others {
            let unready = status(State::Unready(reason.clone()), false);
            let said = read_error_text("en", &ReadError::Unready(reason.clone()));
            for (action, title) in [
                (Action::ReadSelection, "Read selection"),
                (Action::ReadClipboard, "Read clipboard"),
            ] {
                assert_eq!(
                    shown(action, Some(&unready), "en"),
                    plain(false, &format!("{title}: {said}")),
                    "{reason:?}"
                );
            }
        }
        let starting = read_error_text("en", &ReadError::Unready(Reason::Starting));
        assert_eq!(
            shown(Action::ReadClipboard, None, "en"),
            plain(false, &format!("Read clipboard: {starting}")),
            "no status yet: it starts"
        );
    }

    #[test]
    fn stop_works_only_while_a_reading_runs_whatever_the_model() {
        let idle = "Stop reading: Nothing is being read aloud.";
        assert_eq!(shown(Action::Stop, None, "en"), plain(false, idle));
        for state in [State::Ready, State::Unready(Reason::NoModel)] {
            assert!(!shown(Action::Stop, Some(&status(state.clone(), false)), "en").enabled);
            assert_eq!(
                shown(Action::Stop, Some(&status(state, true)), "en"),
                plain(true, "Stop reading")
            );
        }
    }

    #[test]
    fn the_refusals_name_the_buttons_as_they_are_labelled() {
        for language in LANGUAGES {
            let code = language.code;
            let label = |action: Action| text_in(code, action.title_key(), &[]);
            let copy_first = text_in(code, key!("read_aloud.read.copy_first"), &[]);
            assert!(
                copy_first.contains(&label(Action::ReadClipboard)),
                "{code}: {copy_first}"
            );
            let stayed = read_error_text(code, &ReadError::FocusStayed);
            assert!(
                stayed.contains(&label(Action::ReadSelection)),
                "{code}: {stayed}"
            );
        }
    }

    #[test]
    fn the_button_texts_are_translated_in_every_language() {
        // Pause says the player's words, the same as English in some languages ("Pause").
        let keys = Action::ALL
            .into_iter()
            .filter(|action| *action != Action::Pause)
            .map(Action::title_key)
            .chain([
                key!("read_aloud.quick.not_reading"),
                key!("read_aloud.quick.setup"),
            ]);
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
            show_settings: |page, _| note(format!("settings {page}")),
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
        cx.update(|cx| run(Action::ReadClipboard, false, always_active, cx));
        assert_eq!(logged(), [READ_CLIPBOARD]);
        cx.update(|cx| run(Action::Stop, false, always_active, cx));
        assert_eq!(logged(), [READ_CLIPBOARD, STOP]);
    }

    #[gpui::test]
    fn pause_runs_pause_or_resume_as_the_state_says(cx: &mut gpui::TestAppContext) {
        start(cx);
        cx.update(|cx| run(Action::Pause, false, always_active, cx));
        cx.update(|cx| run(Action::Pause, true, always_active, cx));
        let paused = Status {
            paused: true,
            ..status(State::Ready, true)
        };
        let resume = shown(Action::Pause, Some(&paused), "en");
        cx.update(|cx| click(Action::Pause, &resume, true, never_active, cx));
        assert_eq!(logged(), [PAUSE, RESUME, RESUME]);
    }

    #[gpui::test]
    fn the_selection_is_read_after_the_panels_closed_and_the_focus_went_back(
        cx: &mut gpui::TestAppContext,
    ) {
        start(cx);
        cx.update(|cx| run(Action::ReadSelection, false, never_active, cx));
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
        cx.update(|cx| run(Action::ReadSelection, false, active_twice, cx));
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
        cx.update(|cx| run(Action::ReadSelection, false, always_active, cx));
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

    /// A `Shared` over a `ReadsSeven`, set as the global; the model keeps the refusals.
    fn shared(cx: &mut gpui::TestAppContext) -> std::sync::Arc<crate::tests::ReadsSeven> {
        let model = std::sync::Arc::new(crate::tests::ReadsSeven::default());
        let shared = crate::Shared {
            model: std::sync::Mutex::new(Some(model.clone())),
            ..Default::default()
        };
        cx.update(|cx| cx.set_global(SharedGlobal(std::sync::Arc::new(shared))));
        model
    }

    #[gpui::test]
    fn without_the_voice_model_a_click_opens_the_setup_and_reads_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        for reason in reasons().into_iter().filter(sets_up) {
            for action in [Action::ReadSelection, Action::ReadClipboard] {
                start(cx);
                let model = shared(cx);
                let shown = shown(
                    action,
                    Some(&status(State::Unready(reason.clone()), false)),
                    "en",
                );
                cx.update(|cx| click(action, &shown, false, never_active, cx));
                cx.executor()
                    .advance_clock(toolcrab_platform::PASTE_DELAY + FOCUS_WAIT);
                cx.run_until_parked();
                assert_eq!(
                    logged(),
                    [format!("settings {ID}")],
                    "{reason:?}, {action:?}"
                );
                assert!(model.refused.lock().unwrap().is_empty(), "no error cue");
            }
        }
    }

    #[gpui::test]
    fn a_ready_click_runs_the_action(cx: &mut gpui::TestAppContext) {
        start(cx);
        let ready = shown(
            Action::ReadClipboard,
            Some(&status(State::Ready, false)),
            "en",
        );
        cx.update(|cx| click(Action::ReadClipboard, &ready, false, never_active, cx));
        assert_eq!(logged(), [READ_CLIPBOARD]);
    }

    fn staying_host() -> host::Host {
        host::Host {
            leaves_panels: |_| false,
            ..test_host()
        }
    }

    #[gpui::test]
    fn panels_that_stay_open_are_checked_once_without_waiting(cx: &mut gpui::TestAppContext) {
        start(cx);
        cx.update(|cx| cx.set_global(staying_host()));
        let model = shared(cx);
        cx.update(|cx| run(Action::ReadSelection, false, always_active, cx));
        assert!(logged().is_empty(), "nothing closes");
        cx.executor().advance_clock(toolcrab_platform::PASTE_DELAY);
        cx.run_until_parked();
        assert_eq!(*model.refused.lock().unwrap(), [ReadError::FocusStayed]);
        cx.update(|cx| run(Action::ReadSelection, false, never_active, cx));
        cx.executor().advance_clock(toolcrab_platform::PASTE_DELAY);
        cx.run_until_parked();
        assert_eq!(logged(), [READ_SELECTION], "the user is in another app");
    }
}
