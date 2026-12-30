//! The Text module's [`FeatureUi`]: its `[text]` settings, given to the text model service, and
//! their settings page with the model files' rows, which follow the service; and Translate and
//! Summarize on a selected text, which open the text window by the selection and run there.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Entity, Global, SharedString, Subscription, div};
use gpui_component::button::Button;
use gpui_component::{Sizable, h_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::setting::SettingSpec;
use toolcrab_fetch::set::ModelState;
use toolcrab_llm::ModelKind;
use toolcrab_text_service::catalog::{self, TEXT_MODELS, offered, text_model};
use toolcrab_text_service::service::{self, TextModels, TextService};
use toolcrab_ui::attention::Tone;
use toolcrab_ui::clicks::OnFirstClick as _;
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, SelectionAction};
use toolcrab_ui::model_block::{self, ModelView};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, follow, host, key, t};

use crate::{ID, MODEL_CANCEL, MODEL_DELETE, MODEL_DOWNLOAD, TextFeature, TextSettings, window};

/// Translate on a selected text ([`SelectionAction`]).
pub mod translate {
    use toolcrab_ui::Lucide;

    pub const ID: &str = "text.translate";
    /// The text model's action it runs.
    pub const ACTION: &str = toolcrab_text_service::actions::TRANSLATE;
    pub const TITLE_KEY: &str = toolcrab_ui::key!("dictation.panel.translate");
    /// The key of its tooltip.
    pub const HINT_KEY: &str = toolcrab_ui::key!("text.selection.translate");
    pub const ICON: Lucide = Lucide::Globe;
    /// Its rank ([`toolcrab_ui::feature::SelectionAction::rank`]): after Read aloud's.
    pub const RANK: u32 = 20;
}

/// Summarize on a selected text ([`SelectionAction`]).
pub mod summarize {
    use toolcrab_ui::Lucide;

    pub const ID: &str = "text.summarize";
    /// The text model's action it runs.
    pub const ACTION: &str = toolcrab_text_service::actions::SUMMARIZE;
    pub const TITLE_KEY: &str = toolcrab_ui::key!("dictation.panel.summarize");
    /// The key of its tooltip.
    pub const HINT_KEY: &str = toolcrab_ui::key!("text.selection.summarize");
    pub const ICON: Lucide = Lucide::FileText;
    /// Its rank ([`toolcrab_ui::feature::SelectionAction::rank`]): after Translate's.
    pub const RANK: u32 = 30;
}

/// The service's status as the main thread last took it; notifies at each change the service
/// reports (also one that leaves the status equal, as a start or a stop changes whether the
/// module runs).
pub struct TextStatus(TextModels);

/// The Text module's UI state.
pub struct TextUi {
    service: TextService,
    status: Entity<TextStatus>,
    _subscription: service::Subscription,
}

impl Global for TextUi {}

pub(crate) fn text_settings(cx: &App) -> TextSettings {
    host::section::<TextSettings>(cx, ID)
}

/// Gives the service the saved `[text]` settings.
pub fn apply(cx: &mut App) {
    let settings = text_settings(cx);
    if let Some(ui) = cx.try_global::<TextUi>() {
        ui.service.configure(settings.model(), settings.keep());
    }
}

pub struct TextFeatureUi {
    service: TextService,
}

impl HasUi for TextFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(TextFeatureUi {
            service: self.service().clone(),
        })
    }
}

impl FeatureUi for TextFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let (on_change, changes) = follow::changes();
        let subscription = self.service.subscribe(move || on_change());
        let status = cx.new(|_| TextStatus(self.service.status()));
        let service = self.service.clone();
        changes.follow(
            &status,
            move |status| {
                status.0 = service.status();
                true
            },
            cx,
        );
        cx.set_global(TextUi {
            service: self.service.clone(),
            status,
            _subscription: subscription,
        });
        if toolcrab_platform::capabilities().overlay_windows.usable() {
            window::install(self.service.clone(), cx);
        }
        apply(cx);
    }

    /// No items; keeps the model rows of the settings page live.
    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let status = cx.try_global::<TextUi>()?.status.clone();
        Some(cx.observe(&status, move |_, cx| on_change(cx)))
    }

    fn selection_actions(&self) -> Vec<SelectionAction> {
        vec![
            selection_action(
                translate::ID,
                translate::ACTION,
                translate::TITLE_KEY,
                translate::HINT_KEY,
                translate::ICON,
                translate::RANK,
            ),
            selection_action(
                summarize::ID,
                summarize::ACTION,
                summarize::TITLE_KEY,
                summarize::HINT_KEY,
                summarize::ICON,
                summarize::RANK,
            ),
        ]
    }

    fn settings(&self) -> Vec<SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        let service = self.service.clone();
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.text"),
            icon: Lucide::TextQuote,
            // Right after Read aloud's (86).
            rank: 87,
            groups: Rc::new(move |_, _| page_groups(&service.status())),
        })
    }

    /// Decision record: `docs/adr/0097-settings-contract-of-features.md`.
    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        match key {
            "model" | "keep" => Some(apply),
            "translate_to" => Some(|_| {}),
            _ => None,
        }
    }
}

/// An action that opens the text window with the selected text and runs the text model's
/// `action` on it; ready while the module's chosen model file is there and the window can show.
fn selection_action(
    id: &'static str,
    action: &'static str,
    title_key: &'static str,
    hint_key: &'static str,
    icon: Lucide,
    rank: u32,
) -> SelectionAction {
    SelectionAction {
        id,
        title_key,
        hint_key,
        icon,
        rank,
        ready: Rc::new(selection_ready),
        run: Rc::new(move |given, cx| window::show(id, action, given, cx)),
    }
}

/// Whether the selection actions can run: the text window is installed and the chosen model's
/// file is there, as the main thread last took the status.
fn selection_ready(cx: &App) -> bool {
    window::installed(cx) && model_ready(cx)
}

/// Whether the chosen model's file is there, as the main thread last took the status.
pub(crate) fn model_ready(cx: &App) -> bool {
    cx.try_global::<TextUi>()
        .is_some_and(|ui| ui.status.read(cx).0.ready())
}

/// The page for `text`, the service's status: the choice among the models offered to its
/// `memory` (`None`: unknown, as while the service is stopped) and how long the model stays in
/// memory, then the advice for that memory (none when unknown) and one row per offered model.
fn page_groups(text: &TextModels) -> Vec<Group> {
    let options = TEXT_MODELS
        .iter()
        .filter(|model| offered(model.kind, text.memory))
        .map(|model| {
            (
                SharedString::from(model.kind.id()),
                text_model_name(model.kind).into(),
            )
        })
        .collect();
    let choice = Control::words("text.model", options, |cx| {
        SharedString::from(text_settings(cx).model().id())
    });
    let keep = Control::words("text.keep", model_block::keep_options(), |cx| {
        SharedString::from(text_settings(cx).keep().as_config())
    });
    let settings = Group::new()
        .row(
            Row::new(Text::SettingLabel("text.model"), choice)
                .description(Text::Key(key!("settings.dictation.text_model_description"))),
        )
        .row(
            Row::new(Text::SettingLabel("text.keep"), keep).description(Text::Key(key!(
                "settings.dictation.text_model_keep_description"
            ))),
        );
    vec![settings, model_group(text.chosen, text.memory)]
}

/// The plain name of text model `kind`.
fn text_model_name(kind: ModelKind) -> String {
    match kind {
        ModelKind::Gemma4E2b => t!("settings.dictation.text_model_small"),
        ModelKind::Gemma4E4b => t!("settings.dictation.text_model_standard"),
        ModelKind::Gemma4_12b => t!("settings.dictation.text_model_large"),
    }
}

/// The label of text model `kind`'s row: its plain name and what it is for.
fn text_model_row_label(kind: ModelKind) -> &'static str {
    match kind {
        ModelKind::Gemma4E2b => key!("settings.dictation.text_model_small_row"),
        ModelKind::Gemma4E4b => key!("settings.dictation.text_model_standard_row"),
        ModelKind::Gemma4_12b => key!("settings.dictation.text_model_large_row"),
    }
}

/// What the advice says for a machine with `memory` bytes when `chosen` is chosen, and the model
/// it offers to switch to.
fn text_advice(memory: u64, chosen: ModelKind) -> (String, Option<ModelKind>) {
    let advised = catalog::advised(memory);
    let large = ModelKind::Gemma4_12b;
    let better = offered(large, Some(memory));
    if chosen == large && better {
        return (t!("settings.dictation.text_model_advice_large"), None);
    }
    if chosen == advised {
        let text = if better {
            t!("settings.dictation.text_model_advice_better")
        } else {
            t!("settings.dictation.model_advice_fits")
        };
        return (text, None);
    }
    (
        t!(
            "settings.dictation.model_advice_switch",
            model = text_model_name(advised)
        ),
        Some(advised),
    )
}

fn choose(kind: ModelKind, cx: &mut App) {
    host::store("text.model", json!(kind.id()), cx);
}

/// The button that takes the advice to switch to `kind`.
fn advice_button(kind: ModelKind) -> Button {
    Button::new("text-model-advice")
        .label(t!("settings.dictation.model_advice_use"))
        .small()
        .on_first_click(move |_, _, cx| choose(kind, cx))
}

/// The model files' group: the advice for a machine with `memory` bytes (none when unknown) when
/// `chosen` is chosen, and one row per model the machine is offered.
fn model_group(chosen: ModelKind, memory: Option<u64>) -> Group {
    let mut group = Group::new().title(Text::Key(key!("settings.dictation.text_model_group")));
    if let Some(memory) = memory {
        let (text, switch) = text_advice(memory, chosen);
        group = group.row(
            Row::new(
                Text::Key(key!("settings.dictation.text_model_advice")),
                Control::custom("text_model_advice", move |_, _, _| {
                    let Some(kind) = switch else {
                        return div().into_any_element();
                    };
                    advice_button(kind).into_any_element()
                }),
            )
            .description(Text::Plain(text)),
        );
    }
    let offered = TEXT_MODELS
        .iter()
        .filter(|model| offered(model.kind, memory));
    for (slot, model) in offered.enumerate() {
        let kind = model.kind;
        let technical = format!(
            "{} · {}",
            model.name,
            toolcrab_ui::i18n::bytes(model.file.bytes)
        );
        group = group.row(
            Row::new(
                Text::Key(text_model_row_label(kind)),
                Control::custom("text_model_state", move |_, _, cx| {
                    model_state_row(kind, slot, cx).into_any_element()
                }),
            )
            .description(Text::Plain(technical)),
        );
    }
    group
}

/// What text model `kind`'s row shows for `text`, the service's status, and whether its buttons
/// work: only while the module `runs`. The size is in the row's description, so a missing model
/// just says so; a failed deletion of this model says why ([`model_block::delete_failed`]). While
/// the module is off the row says only that, whatever the state.
fn text_model_view(text: &TextModels, kind: ModelKind, runs: bool) -> (ModelView, bool) {
    let state = text
        .models
        .iter()
        .find(|model| model.kind == kind)
        .map(|model| model.state.clone())
        .unwrap_or_default();
    let mut view = model_block::model_view(
        &state,
        text_model(kind).file.bytes,
        MODEL_DOWNLOAD,
        MODEL_CANCEL,
    );
    if text.loaded == Some(kind) {
        view.text = t!("settings.dictation.text_model_in_memory");
    } else if state == ModelState::Missing {
        view.text = t!("settings.dictation.text_model_missing");
    }
    if let Some((_, why)) = text.delete_error.as_ref().filter(|(of, _)| *of == kind) {
        view.text = model_block::delete_failed(why.cause);
        view.alert = Some(Tone::Error);
    }
    if !runs {
        view = ModelView {
            text: t!("settings.dictation.text_model_off"),
            fraction: None,
            alert: None,
            shortens: true,
            detail: None,
            ..view
        };
    }
    (view, runs)
}

/// [`text_model_view`] of `kind` for the status the page last took and whether the module runs.
fn model_row_view(kind: ModelKind, cx: &App) -> (ModelView, bool) {
    let text = cx
        .try_global::<TextUi>()
        .map(|ui| ui.status.read(cx).0.clone())
        .unwrap_or_default();
    text_model_view(&text, kind, host::is_running(cx, ID))
}

/// The command a button of text model `kind`'s row dispatches as `command`: only the download
/// names the model, as there is one download to cancel.
fn button_command(command: &'static str, kind: ModelKind) -> Command {
    let args = if command == MODEL_DOWNLOAD {
        json!({ "id": kind.id() })
    } else {
        json!({})
    };
    Command::new(command, args)
}

fn delete_command(kind: ModelKind) -> Command {
    Command::new(MODEL_DELETE, json!({ "id": kind.id() }))
}

/// Text model `kind`'s row: the state and its button, or the trash once the file is there.
fn model_state_row(kind: ModelKind, slot: usize, cx: &App) -> gpui::Div {
    let (view, runs) = model_row_view(kind, cx);
    let remove = model_block::Remove {
        tooltip: t!("settings.dictation.text_model_delete"),
        on_click: Rc::new(move |cx| {
            host::dispatch(delete_command(kind), cx);
        }),
    };
    model_block::state_row(
        h_flex().justify_end(),
        view,
        runs,
        ("text-model", slot),
        Rc::new(move |command, cx| {
            host::dispatch(button_command(command, kind), cx);
        }),
        Some(remove),
        cx,
    )
}

#[cfg(test)]
mod tests {
    use toolcrab_core::Settings;
    use toolcrab_core::{Feature, validate_args};
    use toolcrab_fetch::set::{DownloadFailure, FailureCause};
    use toolcrab_text_service::catalog::Keep;
    use toolcrab_text_service::service::TextModelState;
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::*;

    const GIB: u64 = 1 << 30;
    const E2B: ModelKind = ModelKind::Gemma4E2b;
    const E4B: ModelKind = ModelKind::Gemma4E4b;
    const B12: ModelKind = ModelKind::Gemma4_12b;

    fn unstarted() -> TextService {
        TextService::new(Box::new(|| Err(std::io::Error::other("never started"))))
    }

    /// A status with `memory` and `chosen`, every model in `state`.
    fn status(memory: Option<u64>, chosen: ModelKind, state: ModelState) -> TextModels {
        TextModels {
            chosen,
            memory,
            models: TEXT_MODELS
                .iter()
                .map(|model| TextModelState {
                    kind: model.kind,
                    state: state.clone(),
                })
                .collect(),
            ..TextModels::default()
        }
    }

    fn install(service: &TextService, host: Host, cx: &mut gpui::TestAppContext) {
        let ui = TextFeature::new(service.clone()).ui();
        cx.update(|cx| {
            cx.set_global(host);
            cx.set_global(TestSettings(Settings::default()));
            ui.install(cx);
        });
    }

    #[gpui::test]
    fn install_gives_the_stored_choice_to_the_service(cx: &mut gpui::TestAppContext) {
        let service = unstarted();
        let mut settings = Settings::default();
        settings.set_key(ID, "model", ModelKind::Gemma4E2b.id());
        settings.set_key(ID, "keep", Keep::AtOnce.as_config());
        let ui = TextFeature::new(service.clone()).ui();
        cx.update(|cx| {
            cx.set_global(quiet_host());
            cx.set_global(TestSettings(settings));
            ui.install(cx);
        });
        assert_eq!(service.status().chosen, ModelKind::Gemma4E2b);
    }

    #[gpui::test]
    fn a_change_of_the_service_reaches_the_rows_and_each_one_redraws(
        cx: &mut gpui::TestAppContext,
    ) {
        let service = unstarted();
        install(&service, quiet_host(), cx);
        let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
        let _observed = cx.update(|cx| {
            let redraws = redraws.clone();
            TextFeature::new(service.clone()).ui().observe_attention(
                std::rc::Rc::new(move |_| redraws.set(redraws.get() + 1)),
                cx,
            )
        });
        cx.run_until_parked();
        let chosen = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| cx.global::<TextUi>().status.read(cx).0.chosen)
        };
        assert_eq!(chosen(cx), E4B);
        redraws.set(0);

        service.configure(E2B, Keep::default());
        cx.executor().advance_clock(follow::UPDATE_GAP);
        cx.run_until_parked();
        assert_eq!(chosen(cx), E2B);
        assert_eq!(redraws.get(), 1);

        service.stop();
        cx.executor().advance_clock(follow::UPDATE_GAP);
        cx.run_until_parked();
        assert_eq!(redraws.get(), 2);

        let (view, runs) = cx.update(|cx| model_row_view(E2B, cx));
        assert!(runs, "the quiet host says the module runs");
        assert_eq!(
            view.button.map(|(_, command)| command),
            Some(MODEL_DOWNLOAD)
        );
    }

    #[gpui::test]
    fn the_rows_work_only_while_the_module_runs(cx: &mut gpui::TestAppContext) {
        let service = unstarted();
        let host = Host {
            is_running: |_, id| id != ID,
            ..quiet_host()
        };
        install(&service, host, cx);
        let (_, runs) = cx.update(|cx| model_row_view(E2B, cx));
        assert!(!runs);
    }

    #[test]
    fn the_selection_actions_are_translate_then_summarize_after_read_aloud() {
        let actions = TextFeature::new(unstarted()).ui().selection_actions();
        let declared: Vec<_> = actions
            .iter()
            .map(|action| (action.id, action.title_key, action.hint_key, action.rank))
            .collect();
        assert_eq!(
            declared,
            [
                (
                    "text.translate",
                    "dictation.panel.translate",
                    "text.selection.translate",
                    20
                ),
                (
                    "text.summarize",
                    "dictation.panel.summarize",
                    "text.selection.summarize",
                    30
                ),
            ]
        );
        const { assert!(translate::RANK > toolcrab_ui::feature::read_given::RANK) };
    }

    #[gpui::test]
    fn the_selection_actions_are_ready_once_the_chosen_models_file_is_there(
        cx: &mut gpui::TestAppContext,
    ) {
        let actions = TextFeature::new(unstarted()).ui().selection_actions();
        let ready = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                actions
                    .iter()
                    .map(|action| (action.ready)(cx))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(ready(cx), [false, false], "the module is not installed");
        install(&unstarted(), quiet_host(), cx);
        let set = |models: TextModels, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                let entity = cx.global::<TextUi>().status.clone();
                entity.update(cx, |status, _| status.0 = models);
            });
        };
        set(status(None, E4B, ModelState::Missing), cx);
        assert_eq!(ready(cx), [false, false], "no model file");
        let mut other = status(None, E4B, ModelState::Missing);
        other.models[0].state = ModelState::Ready;
        assert_ne!(other.models[0].kind, E4B);
        set(other, cx);
        assert_eq!(ready(cx), [false, false], "only another model's file");
        set(status(None, E4B, ModelState::Ready), cx);
        let usable = toolcrab_platform::capabilities().overlay_windows.usable();
        assert_eq!(
            ready(cx),
            [usable, usable],
            "the chosen model's file, where the window can show"
        );
    }

    #[gpui::test]
    fn the_advice_button_stores_the_advised_model(cx: &mut gpui::TestAppContext) {
        let host = Host {
            store: |name, value, cx| {
                cx.default_global::<Stored>().0.push((name.into(), value));
            },
            ..quiet_host()
        };
        install(&unstarted(), host, cx);
        let (_, advised) = text_advice(8 * GIB - 1, E4B);
        cx.update(|cx| {
            choose(advised.unwrap(), cx);
            assert_eq!(
                cx.global::<Stored>().0,
                [("text.model".to_string(), json!("gemma-4-e2b"))]
            );
        });
    }

    struct Advice;

    impl gpui::Render for Advice {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            advice_button(E2B).debug_selector(|| "advice".into())
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_advice_button_stores_once(cx: &mut gpui::TestAppContext) {
        let host = Host {
            store: |name, value, cx| {
                cx.default_global::<Stored>().0.push((name.into(), value));
            },
            ..quiet_host()
        };
        install(&unstarted(), host, cx);
        cx.update(gpui_component::init);
        let (_, cx) = cx.add_window_view(|_, _| Advice);
        cx.run_until_parked();
        let position = cx.debug_bounds("advice").unwrap().center();
        let button = gpui::MouseButton::Left;
        for (click_count, stored) in [(2, 0), (1, 1), (2, 1), (3, 1)] {
            cx.simulate_event(gpui::MouseDownEvent {
                button,
                position,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(gpui::MouseUpEvent {
                button,
                position,
                click_count,
                ..Default::default()
            });
            cx.run_until_parked();
            let count = cx.update(|_, cx| cx.default_global::<Stored>().0.len());
            assert_eq!(count, stored, "{click_count}");
        }
    }

    /// What the test host stored, in order.
    #[derive(Default)]
    struct Stored(Vec<(String, serde_json::Value)>);

    impl Global for Stored {}

    #[test]
    fn a_missing_model_says_so_and_downloads_it() {
        let (view, runs) = text_model_view(&status(None, E4B, ModelState::Missing), E2B, true);
        assert!(runs);
        assert_eq!(view.text, t!("settings.dictation.text_model_missing"));
        assert_eq!(
            view.button.map(|(_, command)| command),
            Some(MODEL_DOWNLOAD)
        );
    }

    #[test]
    fn a_failed_download_tries_again() {
        let failed = ModelState::Failed(DownloadFailure {
            cause: FailureCause::Network,
            detail: String::new(),
        });
        let (view, _) = text_model_view(&status(None, E4B, failed), E4B, true);
        assert_eq!(
            view.button.map(|(_, command)| command),
            Some(MODEL_DOWNLOAD)
        );
    }

    #[test]
    fn a_downloading_model_cancels() {
        let downloading = ModelState::Downloading { done: 1, total: 10 };
        let (view, _) = text_model_view(&status(None, E4B, downloading), E4B, true);
        assert_eq!(view.button.map(|(_, command)| command), Some(MODEL_CANCEL));
        assert_eq!(view.fraction, Some(0.1));
    }

    #[test]
    fn a_ready_model_has_no_state_button_so_the_trash_shows() {
        let (view, _) = text_model_view(&status(None, E4B, ModelState::Ready), E4B, true);
        assert_eq!(view.button, None);
        assert_eq!(view.alert, None);
    }

    #[test]
    fn the_model_in_memory_says_so() {
        let mut text = status(None, E4B, ModelState::Ready);
        text.loaded = Some(E4B);
        let (view, _) = text_model_view(&text, E4B, true);
        assert_eq!(view.text, t!("settings.dictation.text_model_in_memory"));
        let (other, _) = text_model_view(&text, E2B, true);
        assert_ne!(other.text, view.text);
    }

    fn delete_failure() -> service::DeleteFailure {
        service::DeleteFailure {
            cause: FailureCause::Disk,
            detail: "Permission denied (os error 13)".into(),
        }
    }

    #[test]
    fn a_failed_deletion_shows_on_its_model_s_row_only() {
        let mut text = status(None, E4B, ModelState::Ready);
        text.delete_error = Some((E2B, delete_failure()));
        let (view, _) = text_model_view(&text, E2B, true);
        assert_eq!(
            view.text,
            "Could not delete the files: the models folder cannot be read or written. Check its \
             permissions, then try again."
        );
        assert_eq!(view.alert, Some(Tone::Error));
        assert!(!view.shortens, "the text is whole");
        assert_eq!(view.detail, None, "the system's words are in the log");
        let (other, _) = text_model_view(&text, E4B, true);
        assert_ne!(other.text, view.text);
        assert_eq!(other.alert, None);
        assert_eq!(other.detail, None);
    }

    #[test]
    fn a_row_while_the_module_is_off_does_not_work_and_says_so() {
        let ready = status(None, E4B, ModelState::Ready);
        let mut in_memory = ready.clone();
        in_memory.loaded = Some(E2B);
        let mut failed_deletion = ready.clone();
        failed_deletion.delete_error = Some((E2B, delete_failure()));
        let missing = status(None, E4B, ModelState::Missing);
        let off = t!("settings.dictation.text_model_off");
        for text in [&missing, &ready, &in_memory, &failed_deletion] {
            let (view, runs) = text_model_view(text, E2B, false);
            assert!(!runs);
            assert_eq!(view.text, off);
            assert_ne!(view.text, t!("settings.dictation.text_model_missing"));
            assert_ne!(view.text, t!("settings.dictation.text_model_in_memory"));
            assert_eq!(view.alert, None);
            assert_eq!(view.fraction, None);
            assert_eq!(view.detail, None);
            assert!(view.shortens);
        }
    }

    #[test]
    fn the_page_has_the_id_dictation_opens() {
        let page = TextFeature::new(unstarted()).ui().settings_page().unwrap();
        assert_eq!(page.id, toolcrab_text_service::MODULE_ID);
    }

    #[test]
    fn every_row_sends_arguments_its_command_takes() {
        let specs = TextFeature::new(unstarted()).commands();
        let check = |command: &Command| {
            let spec = specs.iter().find(|spec| spec.name == command.name).unwrap();
            validate_args(spec, &command.args)
        };
        let failed = ModelState::Failed(DownloadFailure {
            cause: FailureCause::Network,
            detail: String::new(),
        });
        let states = [
            ModelState::Missing,
            ModelState::Downloading { done: 0, total: 0 },
            ModelState::Downloading { done: 5, total: 10 },
            ModelState::Downloading {
                done: 10,
                total: 10,
            },
            failed,
            ModelState::Ready,
        ];
        for state in states {
            for kind in ModelKind::ALL {
                let (view, _) = text_model_view(&status(None, E4B, state.clone()), kind, true);
                let sent = match view.button {
                    Some((_, command)) => button_command(command, kind),
                    None => delete_command(kind),
                };
                assert_eq!(check(&sent), Ok(()), "{kind:?}, {state:?}");
            }
        }
        let download = button_command(MODEL_DOWNLOAD, E2B);
        assert_eq!(
            download.args,
            json!({ "id": "gemma-4-e2b" }),
            "not the chosen one"
        );
        assert_eq!(button_command(MODEL_CANCEL, E2B).args, json!({}));
        assert_eq!(
            delete_command(B12).args,
            json!({ "id": "gemma-4-12b" }),
            "never the chosen one by default"
        );
    }

    #[test]
    fn the_page_group_has_the_choice_and_the_keep() {
        let groups = page_groups(&TextModels::default());
        let settings: Vec<_> = groups[0].rows.iter().map(Row::setting).collect();
        assert_eq!(settings, [Some("text.model"), Some("text.keep")]);
        let descriptions: Vec<_> = groups[0].rows.iter().map(|row| &row.description).collect();
        assert_eq!(
            descriptions,
            [
                &Some(Text::Key("settings.dictation.text_model_description")),
                &Some(Text::Key("settings.dictation.text_model_keep_description")),
            ]
        );
    }

    #[test]
    fn the_choice_offers_what_the_machine_can_use() {
        let names = |memory| {
            let text = TextModels {
                memory,
                ..TextModels::default()
            };
            match &page_groups(&text)[0].rows[0].control {
                Control::Dropdown { options, .. } => options
                    .iter()
                    .map(|(_, name)| name.to_string())
                    .collect::<Vec<_>>(),
                _ => panic!("the choice is a dropdown"),
            }
        };
        assert_eq!(names(None), ["Small", "Standard"], "unknown memory: no 12B");
        assert_eq!(names(Some(16 * GIB - 1)).len(), 2);
        assert_eq!(names(Some(16 * GIB)), ["Small", "Standard", "Large"]);
    }

    /// The rows of the model group for a machine with `memory`: the custom kind of the advice,
    /// the technical name of a model row.
    fn model_rows(memory: Option<u64>) -> Vec<String> {
        let text = TextModels {
            memory,
            ..TextModels::default()
        };
        let groups = page_groups(&text);
        assert_eq!(groups.len(), 2);
        let group = &groups[1];
        assert_eq!(
            group.title,
            Some(Text::Key("settings.dictation.text_model_group"))
        );
        group
            .rows
            .iter()
            .map(|row| {
                let custom = row.describe()["control"]["custom"].clone();
                match &row.description {
                    Some(Text::Plain(technical)) if custom == "text_model_state" => {
                        technical.split(" · ").next().unwrap().to_string()
                    }
                    _ => custom.as_str().unwrap().to_string(),
                }
            })
            .collect()
    }

    #[test]
    fn the_model_group_offers_what_the_machine_can_use() {
        let advice = "text_model_advice".to_string();
        let (e2b, e4b, b12) = (
            "Gemma 4 E2B".to_string(),
            "Gemma 4 E4B".to_string(),
            "Gemma 4 12B".to_string(),
        );
        assert_eq!(
            model_rows(None),
            [e2b.clone(), e4b.clone()],
            "unknown memory: no advice, no 12B"
        );
        for memory in [0, 8 * GIB, 16 * GIB - 1] {
            assert_eq!(
                model_rows(Some(memory)),
                [advice.clone(), e2b.clone(), e4b.clone()],
                "{memory}"
            );
        }
        assert_eq!(model_rows(Some(16 * GIB)), [advice, e2b, e4b, b12]);
    }

    #[test]
    fn the_models_have_plain_names_and_the_size_once() {
        let text = TextModels {
            memory: Some(16 * GIB),
            ..TextModels::default()
        };
        let groups = page_groups(&text);
        let rows = &groups[1].rows;
        let models: Vec<(String, String)> = rows[1..4]
            .iter()
            .map(|row| (row.label.text(), row.description.as_ref().unwrap().text()))
            .collect();
        for ((label, technical), (plain, name, size)) in models.iter().zip([
            ("Small — ", "Gemma 4 E2B", text_model(E2B).file.bytes),
            ("Standard — ", "Gemma 4 E4B", text_model(E4B).file.bytes),
            ("Large — ", "Gemma 4 12B", text_model(B12).file.bytes),
        ]) {
            assert!(label.starts_with(plain), "{label}");
            assert!(!label.contains("Gemma"), "{label}");
            let size = toolcrab_ui::i18n::bytes(size);
            assert_eq!(technical, &format!("{name} · {size}"));
        }
        assert_eq!(
            toolcrab_ui::i18n::text_in("en", "settings.dictation.text_model_missing", &[]),
            "Not downloaded",
            "the state does not repeat the size"
        );
        let advice = &rows[0];
        assert_eq!(advice.describe()["control"]["custom"], "text_model_advice");
        assert!(
            matches!(&advice.description, Some(Text::Plain(text)) if text.contains("The large model"))
        );
    }

    #[test]
    fn the_advice_follows_the_chosen_model_of_the_status() {
        let text = TextModels {
            chosen: E2B,
            memory: Some(8 * GIB),
            ..TextModels::default()
        };
        let groups = page_groups(&text);
        assert!(matches!(
            &groups[1].rows[0].description,
            Some(Text::Plain(advice)) if advice == "Recommended for this computer: Standard"
        ));
    }

    #[test]
    fn the_advice_follows_the_memory_and_the_choice() {
        let switch = |name: &str| format!("Recommended for this computer: {name}");
        assert_eq!(text_advice(8 * GIB - 1, E4B), (switch("Small"), Some(E2B)));
        assert_eq!(
            text_advice(8 * GIB - 1, E2B),
            ("Recommended for this computer".into(), None)
        );
        assert_eq!(
            text_advice(8 * GIB, E4B),
            ("Recommended for this computer".into(), None)
        );
        assert_eq!(text_advice(8 * GIB, E2B), (switch("Standard"), Some(E4B)));
        assert_eq!(
            text_advice(16 * GIB - 1, B12),
            (switch("Standard"), Some(E4B)),
            "a 12B it is not offered"
        );
        let (better, none) = text_advice(16 * GIB, E4B);
        assert!(better.contains("The large model") && better.contains("writes better"));
        assert_eq!(none, None);
        assert_eq!(
            text_advice(16 * GIB, B12),
            ("Writes best, and uses the most memory".into(), None)
        );
        assert_eq!(text_advice(64 * GIB, E2B), (switch("Standard"), Some(E4B)));
    }

    #[gpui::test]
    fn translate_to_applies_live_without_configuring_the_service_and_model_and_keep_do(
        cx: &mut gpui::TestAppContext,
    ) {
        let service = unstarted();
        install(&service, quiet_host(), cx);
        assert_eq!(service.status().chosen, E4B, "the stored default");
        let ui = TextFeature::new(service.clone()).ui();
        for key in ["model", "keep"] {
            service.configure(E2B, Keep::default());
            cx.update(|cx| ui.live(key).unwrap()(cx));
            assert_eq!(service.status().chosen, E4B, "{key} configures the service");
        }
        service.configure(E2B, Keep::default());
        cx.update(|cx| ui.live("translate_to").unwrap()(cx));
        assert_eq!(
            service.status().chosen,
            E2B,
            "translate_to leaves the service alone"
        );
        assert!(ui.live("nope").is_none());
    }
}
