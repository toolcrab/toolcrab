//! Sends a view's change and brings back why it was refused, in the app's language.

use std::rc::{Rc, Weak};

use gpui::{App, AppContext, Context, Task, Window};
use toolcrab_core::{Command, ErrorCode};
use toolcrab_ui::host;

use super::contract::{DictationUi, shared};
use crate::commands::{FAILED, NOT_RUNNING, refusal_text};
use crate::service::Error;

/// A change that was sent, until the view was told its outcome; by default there is none.
#[derive(Default)]
pub(super) struct Change {
    open: Weak<()>,
    _told: Option<Rc<()>>,
}

impl Change {
    /// Whether the outcome is still to come. The view is drawn again when this ends.
    pub fn under_way(&self) -> bool {
        self.open.strong_count() > 0
    }
}

/// Sends `command` and tells `then` its outcome, the error being the sentence to show. `place`
/// gives where the view keeps its change and its error, `None` when what they belong to is gone:
/// nothing is sent then or while that change is under way, else the error is cleared. `then` is not
/// called once the view drops the change, which itself goes on. What the view sent must not be
/// editable while the change is under way: `then` may clear it. The model holds what the change
/// made when `then` is called.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub(super) fn send_and_wait<V: 'static, E: 'static>(
    view: &mut V,
    place: impl FnOnce(&mut V) -> Option<(&mut Change, &mut Option<E>)>,
    command: Command,
    window: &mut Window,
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, Result<(), String>, &mut Window, &mut Context<V>) + 'static,
) {
    let Some((change, error)) = place(view).filter(|(change, _)| !change.under_way()) else {
        return;
    };
    *error = None;
    let sent = send(command, cx);
    let (token, told) = (Rc::new(()), Rc::new(()));
    let listens = Rc::downgrade(&told);
    *change = Change {
        open: Rc::downgrade(&token),
        _told: Some(told),
    };
    cx.spawn_in(window, async move |view, cx| {
        let outcome = sent.await;
        let _ = view.update_in(cx, |view, window, cx| {
            drop(token);
            catch_up(cx);
            if listens.strong_count() > 0 {
                then(view, outcome, window, cx);
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

/// Sends `command` and tells `refused` the sentence to show when it changed nothing, also after
/// the returned change is dropped. Keep that change to send no second one while it is under way:
/// once it ends, the model holds what it made.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub(super) fn send_detached<V: 'static>(
    command: Command,
    cx: &mut Context<V>,
    refused: impl FnOnce(&mut V, String, &mut Context<V>) + 'static,
) -> Change {
    let sent = send(command, cx);
    let token = Rc::new(());
    let open = Rc::downgrade(&token);
    cx.spawn(async move |view, cx| {
        let outcome = sent.await;
        let _ = view.update(cx, |view, cx| {
            drop(token);
            catch_up(cx);
            if let Err(reason) = outcome {
                refused(view, reason, cx);
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
    Change { open, _told: None }
}

/// Gives the model the service's state now, not up to [`toolcrab_ui::follow::UPDATE_GAP`] later.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
fn catch_up(cx: &mut App) {
    let model = cx.try_global::<DictationUi>().map(|ui| ui.0.clone());
    if let (Some(model), Some(shared)) = (model, shared(cx)) {
        model.update(cx, |model, cx| {
            if model.follow(&shared) {
                cx.notify();
            }
        });
    }
}

/// Runs `command` and waits, off the main thread, for its outcome: the error is the sentence to
/// show, "not running" only while the service does not run. What [`host::ask`] refused is in the
/// log already; [`refusal_text`] logs a later refusal that its sentence does not explain.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn send(command: Command, cx: &mut App) -> Task<Result<(), String>> {
    let refused = |error: &Error| refusal_text(&toolcrab_ui::i18n::locale(), error);
    let answer = match host::ask(command, cx) {
        Ok(answer) => answer,
        Err(error) => {
            let runs = error.code != ErrorCode::FeatureNotRunning
                && shared(cx).is_some_and(|shared| shared.model().is_some());
            let key = if runs { FAILED } else { NOT_RUNNING };
            return Task::ready(Err(toolcrab_ui::i18n::text(key, &[])));
        }
    };
    let waits = answer["call"]
        .as_u64()
        .and_then(|number| shared(cx)?.wait(number));
    let Some(waits) = waits else {
        return Task::ready(Err(refused(&Error::Stopped)));
    };
    let outcome = cx.background_spawn(async move { waits.recv() });
    cx.spawn(async move |_| match outcome.await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(refusal)) => Err(refused(&refusal.error)),
        Err(_) => Err(refused(&Error::Stopped)),
    })
}

/// The dictation module in a registry behind the UI's host, over the fakes of the service.
#[cfg(test)]
pub(super) mod testing {
    use std::sync::Arc;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    use gpui::{
        AnyElement, App, Background, Context, Empty, Global, IntoElement, Keystroke, Modifiers,
        MouseButton, MouseDownEvent, MouseUpEvent, Pixels, PlatformInput, Point, Render,
        TestAppContext, VisualTestContext, Window,
    };
    use toolcrab_core::{Registry, Settings};
    use toolcrab_platform::Permission;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::super::DictationModel;
    use super::super::contract::{DictationUi, SharedGlobal};
    use crate::service::DictationService;
    use crate::service::testing::{Rig, settings, wait_for};
    use crate::{DictationFeature, MicGate, Shared};

    struct Modules(Registry);

    impl Global for Modules {}

    /// Turns the dictation on over `rig` and waits until its files are read. The model follows it
    /// only in [`follow`]: the test scheduler takes no wake from the service's thread.
    pub fn install(rig: Rig, cx: &mut TestAppContext) -> Arc<Shared> {
        let rig = Arc::new(rig);
        let text = rig.deps().text;
        let service = DictationService::new(text, Box::new(move |_| Ok(rig.deps())));
        let feature = DictationFeature {
            gate: MicGate {
                permission: || Permission::Granted,
                request: || false,
            },
            ..DictationFeature::new(service)
        };
        let shared = feature.shared();
        shared.set_settings(settings());
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| true).is_empty());
        wait_for("the files", || {
            shared.read_snapshot(|s| s.loaded) == Some(true)
        });
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Modules(registry));
            cx.set_global(TestSettings(Settings::default()));
            cx.set_global(Host {
                ask: |command, cx| cx.global_mut::<Modules>().0.dispatch(command),
                ..quiet_host()
            });
            let model = DictationModel::new(Arc::default(), cx);
            cx.set_global(DictationUi(model));
            cx.set_global(SharedGlobal(shared.clone()));
        });
        shared
    }

    pub fn follow(shared: &Shared, cx: &mut TestAppContext) {
        cx.update(|cx| {
            let model = cx.global::<DictationUi>().0.clone();
            model.update(cx, |model, _| model.follow(shared));
        });
    }

    /// A window for the text fields of a form that is not drawn.
    pub fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.add_window_view(|_, _| Empty).1
    }

    /// Holds the call thread until the sender goes: a change sent now stays under way. Until then
    /// nothing may run the scheduler, which would wait for the outcome on the test's own thread.
    pub fn hold(shared: &Shared) -> Sender<()> {
        let (gate, held) = channel::<()>();
        assert!(shared.run(move |_| {
            let _ = held.recv();
        }));
        gate
    }

    type Draw = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

    /// A window that shows what the test draws.
    pub struct Page(Draw);

    impl Page {
        pub fn new(draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static) -> Self {
            Self(Box::new(draw))
        }
    }

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            (self.0)(window, cx)
        }
    }

    pub fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// Whether resting the pointer on the element `selector` of the drawn window shows GPUI's
    /// tooltip with exactly `whole` ([`toolcrab_ui::tooltip::tipped`]).
    pub fn has_tooltip(selector: &'static str, whole: &str, cx: &mut VisualTestContext) -> bool {
        let whole = toolcrab_ui::tooltip::text(whole);
        let tooltip: &'static str = Box::leak(format!("tooltip: {whole}").into_boxed_str());
        draw(cx);
        let at = cx.debug_bounds(selector).expect(selector).center();
        assert!(
            cx.debug_bounds(tooltip).is_none(),
            "{selector}: no hover yet"
        );
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        draw(cx);
        cx.debug_bounds(tooltip).is_some()
    }

    /// Presses `key` in the drawn window; does not run the scheduler.
    pub fn press(key: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let mut keystroke = Keystroke::parse(key).unwrap();
        if keystroke.key.chars().count() == 1 {
            keystroke.key_char = Some(keystroke.key.clone());
        }
        cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
        draw(cx);
    }

    /// Clicks what has the debug selector `button`; does not run the scheduler.
    pub fn click(button: &'static str, cx: &mut VisualTestContext) {
        let at = middle(button, cx);
        click_at(at, 1, cx);
    }

    /// The middle of what has the debug selector `button`, drawn anew.
    pub fn middle(button: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
        draw(cx);
        cx.debug_bounds(button).expect("drawn").center()
    }

    /// The click number `click_count` of a row of clicks, at `position`; does not run the
    /// scheduler.
    pub fn click_at(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
        press_at(position, click_count, cx);
        release_at(position, click_count, cx);
    }

    /// The first half of [`click_at`].
    pub fn press_at(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
        draw(cx);
        cx.update(|window, cx| {
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
        });
        draw(cx);
    }

    /// The second half of [`click_at`].
    pub fn release_at(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
        draw(cx);
        cx.update(|window, cx| {
            let up = MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
            };
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        });
        draw(cx);
    }

    /// What fills the button with the debug selector `button`.
    pub fn fill(button: &'static str, cx: &mut VisualTestContext) -> Option<Background> {
        draw(cx);
        let bounds = cx.debug_bounds(button).expect("drawn");
        cx.update(|window, _| {
            let bounds = bounds.scale(window.scale_factor());
            let mut quads = window.painted_quads().into_iter();
            quads
                .find(|quad| quad.bounds == bounds)
                .map(|quad| quad.background)
        })
    }

    pub fn turn_off(cx: &mut TestAppContext) {
        cx.update(|cx| cx.global_mut::<Modules>().0.sync(&|_| false));
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use toolcrab_core::CommandError;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::t;
    use toolcrab_ui::testing::quiet_host;

    use super::testing::{hold, install, turn_off, window};
    use super::*;
    use crate::commands::*;
    use crate::service::actions::{AS_PROMPT, ActionError, CLEAN_UP, SUMMARIZE};
    use crate::service::testing::{rig, saved, wait_for};
    use crate::service::{self, Fault, Keep, ModelKind, PhraseError, Refusal, State};

    const DONE: &str = "20261120T000000-0001";
    const PENDING: &str = "20261121T000000-0002";

    async fn outcome(name: &str, args: Value, cx: &mut TestAppContext) -> Result<(), String> {
        cx.update(|cx| send(Command::new(name, args), cx)).await
    }

    fn says(error: Error) -> Result<(), String> {
        Err(refusal_text(&toolcrab_ui::i18n::locale(), &error))
    }

    fn not_running() -> Result<(), String> {
        Err(t!("dictation.section.not_running"))
    }

    #[gpui::test]
    async fn each_refusal_of_a_running_service_arrives_as_its_own_sentence(
        cx: &mut TestAppContext,
    ) {
        let rig = rig("ui-send-refused");
        saved(&rig.store(), DONE, State::Done, None);
        saved(&rig.store(), PENDING, State::Pending, None);
        let shared = install(rig, cx);
        let added = outcome(
            ACTION_ADD,
            json!({ "name": "Mine", "instruction": "Do it" }),
            cx,
        );
        assert_eq!(added.await, Ok(()));
        let mine = || {
            shared.read_snapshot(|s| s.actions.iter().find(|a| !a.builtin).map(|a| a.id.clone()))?
        };
        wait_for("the action", || mine().is_some());
        let action = |error| Error::Action(error);
        let cases = [
            (
                ACTION_RESET,
                json!({ "action": mine() }),
                action(ActionError::NotBuiltin),
            ),
            (
                ACTION_REMOVE,
                json!({ "action": CLEAN_UP }),
                action(ActionError::Builtin),
            ),
            (
                ACTION_REMOVE,
                json!({ "action": "a7f3a" }),
                action(ActionError::Unknown("a7f3a".into())),
            ),
            (
                ACTION_ADD,
                json!({ "name": "mine", "instruction": "Do it" }),
                action(ActionError::NameTaken("Mine".into())),
            ),
            (
                VOICE_COMMAND_UPDATE,
                json!({ "id": "v7f3a", "name": "X" }),
                Error::VoiceCommand(service::CommandError::Unknown("v7f3a".into())),
            ),
            (
                VOICE_PHRASE_ADD,
                json!({ "command": "stop", "phrase": " " }),
                Error::VoicePhrase(PhraseError::Empty),
            ),
            (
                EDIT,
                json!({ "id": DONE, "text": " " }),
                Error::Refused(Refusal::EmptyText),
            ),
            (
                EDIT,
                json!({ "id": "gone", "text": "x" }),
                Error::Unknown("gone".into()),
            ),
            (
                UNDO,
                json!({ "id": DONE }),
                Error::Refused(Refusal::NothingToUndo),
            ),
            (
                ACTION_RUN,
                json!({ "id": DONE, "actions": [SUMMARIZE] }),
                Error::NoRewriter,
            ),
            (
                TAG_RENAME,
                json!({ "tag": "gone", "name": "Work" }),
                Error::UnknownTag("gone".into()),
            ),
        ];
        for (name, args, error) in cases {
            let refused = outcome(name, args, cx).await;
            assert_eq!(refused, says(error.clone()), "{name}: {error:?}");
            assert_ne!(refused, not_running(), "{name}: {error:?}");
        }
        let locked = outcome(EDIT, json!({ "id": PENDING, "text": "x" }), cx).await;
        assert_eq!(locked, Err(t!("dictation.refusal.text_locked")));
    }

    #[gpui::test]
    async fn an_action_the_chosen_text_model_is_too_small_for_says_so(cx: &mut TestAppContext) {
        let rig = rig("ui-send-small");
        saved(&rig.store(), DONE, State::Done, None);
        rig.choose_text(ModelKind::Gemma4E2b, Keep::default());
        install(rig, cx);
        assert_eq!(
            outcome(
                ACTION_RUN,
                json!({ "id": DONE, "actions": [AS_PROMPT] }),
                cx
            )
            .await,
            says(Error::Action(ActionError::TooSmallModel(AS_PROMPT.into())))
        );
    }

    #[gpui::test]
    async fn only_an_absent_service_is_not_running(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(quiet_host()));
        let add = || json!({ "heard": "tool crab", "written": "Toolcrab" });
        assert_eq!(
            outcome(REPLACEMENT_ADD, add(), cx).await,
            not_running(),
            "never installed"
        );
        install(rig("ui-send-off"), cx);
        assert_eq!(outcome(REPLACEMENT_ADD, add(), cx).await, Ok(()));
        turn_off(cx);
        assert_eq!(
            outcome(REPLACEMENT_ADD, add(), cx).await,
            not_running(),
            "turned off"
        );
    }

    #[gpui::test]
    async fn a_command_refused_before_the_service_is_told_without_its_english_reason(
        cx: &mut TestAppContext,
    ) {
        install(rig("ui-send-early"), cx);
        let unknown = outcome("dictation.nope", json!({}), cx).await.unwrap_err();
        assert_eq!(unknown, t!("dictation.refusal.failed"));
        assert_ne!(Err(unknown), not_running());
        cx.update(|cx| {
            cx.set_global(Host {
                ask: |_, _| Err(CommandError::new(ErrorCode::Internal, "disk full")),
                ..quiet_host()
            });
        });
        assert_eq!(
            outcome(EDIT, json!({}), cx).await,
            says(Error::Failed(Fault::other("disk full")))
        );
    }

    #[gpui::test]
    async fn a_refused_change_leaves_one_log_line_whoever_refused_it(cx: &mut TestAppContext) {
        use toolcrab_core::testing::{capture_logs, logged_here};
        capture_logs();
        install(rig("ui-send-one-line"), cx);
        let sent = async |command: Command| {
            let before = logged_here().len();
            let outcome = cx.update(|cx| send(command, cx)).await;
            (outcome, logged_here().split_off(before))
        };
        let builtin = "a change was refused: The Prompt tag is built in; \
                       it cannot be renamed or deleted.";
        assert_eq!(
            sent(rename("prompt")).await,
            (Err(t!("dictation.refusal.failed")), vec![builtin.into()]),
            "the service refused it later: `ask` saw no error"
        );
        assert_eq!(
            sent(rename("gone")).await,
            (gone("gone"), vec![]),
            "the sentence says it all"
        );

        cx.update(|cx| {
            cx.set_global(Host {
                ask: |command, _| {
                    log::error!("{}: disk full", command.name);
                    Err(CommandError::new(ErrorCode::Internal, "disk full"))
                },
                ..quiet_host()
            });
        });
        assert_eq!(
            sent(rename("work")).await,
            (
                Err(t!("dictation.refusal.failed")),
                vec![format!("{TAG_RENAME}: disk full")]
            ),
            "refused at once: `ask` logged it"
        );
    }

    #[gpui::test]
    fn a_failure_the_service_has_logged_is_told_the_same_and_not_logged_again(
        _: &mut TestAppContext,
    ) {
        use toolcrab_core::testing::{capture_logs, logged_here};
        capture_logs();
        for cause in service::Cause::ALL {
            let before = logged_here().len();
            let reason = "cannot remove it: os error 13".to_string();
            let fault = Fault { cause, reason };
            let logged = says(Error::Logged(fault.clone()));
            assert_eq!(logged_here().len(), before, "{cause:?}");
            assert_eq!(logged, says(Error::Failed(fault)), "{cause:?}");
            assert_eq!(
                logged_here().split_off(before),
                ["a change was refused: cannot remove it: os error 13"],
                "{cause:?}: nobody logged that one"
            );
        }
    }

    /// The folders of the dictations are made read-only, so their files cannot be removed. Only the
    /// lines about that are counted: the recording that stays cannot be saved there either.
    #[cfg(unix)]
    #[gpui::test]
    async fn a_failed_delete_leaves_one_log_line_with_its_cause(cx: &mut TestAppContext) {
        use std::fs::{Permissions, set_permissions};
        use std::os::unix::fs::PermissionsExt;
        use toolcrab_core::testing::{capture_logs, logged};
        capture_logs();
        let rig = rig("ui-send-undeleted");
        let store = rig.store();
        let mut prompt = saved(&store, DONE, State::Done, None);
        prompt.labels.push(service::tags::PROMPT.into());
        store.save(&prompt).unwrap();
        let sessions = store.session_dir(DONE).unwrap();
        let root = format!("cannot remove {}", sessions.parent().unwrap().display());
        let shared = install(rig, cx);
        assert_eq!(outcome(TOGGLE, json!({}), cx).await, Ok(()));
        let recording = shared.read_snapshot(|s| s.recording.clone());
        let recording = recording.flatten().expect("it records");
        let set = |id: &str, mode| {
            let dir = store.session_dir(id).unwrap();
            set_permissions(dir, Permissions::from_mode(mode)).unwrap();
        };
        let lines = || {
            let mut lines = logged();
            lines.retain(|line| line.contains(&root));
            lines
        };
        let told = || Err(t!(service::Cause::NoPermission.text()));

        for (name, args, id, by) in [
            (
                DELETE_PROMPTS,
                json!({}),
                DONE,
                format!("cannot delete dictation {DONE}: "),
            ),
            (
                DELETE,
                json!({ "id": recording }),
                recording.as_str(),
                format!("{}: ", service::DELETE_FAILED),
            ),
            (
                DELETE,
                json!({ "id": DONE }),
                DONE,
                "a change was refused: ".into(),
            ),
        ] {
            let before = lines().len();
            set(id, 0o500);
            let refused = outcome(name, args, cx).await;
            set(id, 0o700);
            assert_eq!(refused, told(), "{name}");
            let new = lines().split_off(before);
            assert_eq!(new.len(), 1, "{name}: {new:?}");
            let reason = new[0].strip_prefix(&by).expect(&new[0]);
            assert!(reason.starts_with("cannot remove "), "{name}: {reason}");
            assert!(reason.contains("os error 13"), "{name}: {reason}");
        }
    }

    /// A view that sends both ways and keeps what it is told.
    #[derive(Default)]
    struct Sender {
        change: Change,
        error: Option<String>,
        aside: Change,
        told: Vec<Result<(), String>>,
    }

    impl Sender {
        fn send(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
            send_and_wait(
                self,
                |view| Some((&mut view.change, &mut view.error)),
                rename(tag),
                window,
                cx,
                |view, outcome, _, _| {
                    assert!(!view.change.under_way(), "ended before the view is told");
                    view.told.push(outcome);
                },
            );
        }

        fn send_aside(&mut self, tag: &str, cx: &mut Context<Self>) {
            self.aside = send_detached(rename(tag), cx, |view: &mut Self, reason, _| {
                assert!(!view.aside.under_way(), "ended before the view is told");
                view.told.push(Err(reason));
            });
        }
    }

    fn rename(tag: &str) -> Command {
        Command::new(TAG_RENAME, json!({ "tag": tag, "name": "Work" }))
    }

    fn gone(tag: &str) -> Result<(), String> {
        says(Error::UnknownTag(tag.into()))
    }

    fn sender(cx: &mut VisualTestContext) -> Entity<Sender> {
        cx.update(|_, cx| cx.new(|_| Sender::default()))
    }

    #[gpui::test]
    fn a_view_sends_one_change_at_a_time_and_is_told_its_outcome(cx: &mut TestAppContext) {
        let shared = install(rig("ui-send-wait"), cx);
        let cx = window(cx);
        let view = sender(cx);
        let gate = hold(&shared);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(!view.change.under_way(), "none yet");
                view.error = Some("old".into());
                view.send("first", window, cx);
                assert!(view.change.under_way());
                assert_eq!(view.error, None, "a new change clears the last refusal");
                view.error = Some("kept".into());
                view.send("second", window, cx);
                assert_eq!(view.error.as_deref(), Some("kept"), "nothing was sent");
                send_and_wait(
                    view,
                    |_| None::<(&mut Change, &mut Option<String>)>,
                    rename("nowhere"),
                    window,
                    cx,
                    |_, _, _, _| panic!("nothing was sent"),
                );
            });
        });
        drop(gate);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.told, [gone("first")]);
            assert!(!view.change.under_way());
        });

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.send("third", window, cx);
                view.change = Change::default();
                assert!(!view.change.under_way());
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.told.len(), 1, "a dropped change tells nothing");
        });
    }

    #[gpui::test]
    fn a_detached_change_is_under_way_until_its_outcome(cx: &mut TestAppContext) {
        let shared = install(rig("ui-send-aside"), cx);
        let cx = window(cx);
        let view = sender(cx);
        let gate = hold(&shared);
        view.update(cx, |view, cx| {
            view.send_aside("first", cx);
            assert!(view.aside.under_way());
            drop(send_detached(
                rename("dropped"),
                cx,
                |view: &mut Sender, reason, _| {
                    view.told.push(Err(reason));
                },
            ));
        });
        drop(gate);
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.told, [gone("first"), gone("dropped")]);
            assert!(!view.aside.under_way());
            view.told.clear();
            let add = json!({ "heard": "tool crab", "written": "Toolcrab" });
            let add = Command::new(REPLACEMENT_ADD, add);
            view.aside = send_detached(add, cx, |view: &mut Sender, reason, _| {
                view.told.push(Err(reason));
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.told, [], "it succeeded");
            assert!(!view.aside.under_way(), "a success ends it too");
        });
    }
}
