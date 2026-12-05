//! The dictation's `FeatureUi`: its section (a tab in the popover and the island, a tool in the
//! main window), its quick-strip button, the attention items while a recording is paused, while
//! the speech model is missing, while a language heard waits to be added and while a dictation
//! of this run was not decoded or not copied, its `[dictation]` settings and their page, the
//! global hotkey that toggles a recording and the tray mark while one records. It has no widget.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, Div, Entity, Global, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable, Icon, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::setting::SettingSpec;
use toolcrab_core::{Command, Settings};
use toolcrab_platform::{Capabilities, Capability, TrayMark};
use toolcrab_speech::languages::LANGUAGES;
use toolcrab_speech::models::{self, Facts, MODELS, SMALL_Q5, Suggestion, TURBO_Q5};
use toolcrab_ui::attention::{self, Action, Item, Target, Tone};
use toolcrab_ui::feature::{FeatureUi, HasUi, OnChange, QuickSpec, SectionContext, SectionSpec};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, PermissionNeed, Row, Text};
use toolcrab_ui::{Lucide, QuickItem, Section, ShowSection, host, icon_button, key, t, tn};

use super::language_picker::{self, applied_codes};
use super::logic::{Advice, LanguageHint, advice, removable};
use super::panel::PanelPlace;
use super::quick::{QUICK_ID, quick_item};
use super::replacements;
use super::text_actions;
use super::voice_phrases;
use super::{DictationModel, ModelView, language_name, model_view, model_view_with};
use crate::commands::{
    MODEL_DELETE, TEXT_MODEL_CANCEL, TEXT_MODEL_DELETE, TEXT_MODEL_DOWNLOAD, TOGGLE,
};
use crate::service::text_model::{self, TEXT_MODELS, TextModel, text_model};
use crate::service::{
    AfterStop, AudioDays, DownloadFailure, Failure, FailureCause, Keep, ModelKind, ModelState,
    ReviewHotkey, RewriterState, Trouble, Why,
};
use crate::{AUTO, DictationFeature, DictationSettings, ID, Shared};

/// The texts of the service's notices and of its island activity; the service names them by
/// these keys.
pub const NOTICE_TEXTS: [&str; 14] = [
    key!("dictation.notice.copied"),
    key!("dictation.notice.saved"),
    key!("dictation.notice.empty"),
    key!("dictation.notice.failed"),
    key!("dictation.notice.copy_failed"),
    key!("dictation.notice.paste_failed"),
    key!("dictation.notice.not_pasted_access"),
    key!("dictation.notice.not_pasted_app"),
    key!("dictation.notice.not_pasted_elevated"),
    key!("dictation.notice.not_pasted_gone"),
    key!("dictation.notice.not_sent"),
    key!("dictation.notice.enter_failed"),
    key!("dictation.notice.still_paused"),
    key!("dictation.island.paused"),
];

/// Whether a dictation records, as a GPUI entity.
pub struct DictationUi(pub Entity<DictationModel>);

impl Global for DictationUi {}

/// The `[dictation]` section, or its defaults when it is broken.
pub fn dictation_settings(cx: &App) -> DictationSettings {
    host::section(cx, ID)
}

pub struct DictationFeatureUi {
    shared: Arc<Shared>,
}

impl HasUi for DictationFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(DictationFeatureUi {
            shared: self.shared(),
        })
    }
}

/// The attention item for the chosen model in `state` (`None`: the service does not run, as
/// while the feature is off): one while it is missing or its download failed.
pub fn model_attention(state: Option<&ModelState>) -> Vec<Item> {
    let (id, tone, text) = match state {
        Some(ModelState::Missing) => (
            "dictation.model_missing",
            Tone::Warning,
            t!("attention.dictation.model_missing"),
        ),
        Some(ModelState::Failed(_)) => (
            "dictation.model_failed",
            Tone::Error,
            t!("attention.dictation.model_failed"),
        ),
        _ => return Vec::new(),
    };
    vec![Item {
        source: ID,
        id,
        count: None,
        file: None,
        agent: None,
        tone,
        text,
        target: Target::Tool(ID),
        activity: None,
        action: None,
        dismissible: false,
        version: None,
    }]
}

/// The item while a language heard waits to be added (`logic::language_hint`); it leads to the
/// section's suggestion, which a short dictation ends with the panel already gone.
pub fn hint_attention(hint: Option<&LanguageHint>) -> Vec<Item> {
    hint.map(|hint| Item {
        source: ID,
        id: "dictation.language_hint",
        count: None,
        file: None,
        agent: None,
        tone: Tone::Warning,
        text: t!(
            "attention.dictation.language_hint",
            language = language_name(hint.code)
        ),
        target: Target::Tool(ID),
        activity: None,
        action: None,
        dismissible: false,
        version: None,
    })
    .into_iter()
    .collect()
}

/// The item while the recording is `paused`, leading to the section with Resume.
pub fn paused_attention(paused: bool) -> Vec<Item> {
    paused
        .then(|| Item {
            source: ID,
            id: "dictation.paused",
            count: None,
            file: None,
            agent: None,
            tone: Tone::Warning,
            text: t!("attention.dictation.paused"),
            target: Target::Tool(ID),
            activity: Some(crate::service::ACTIVITY),
            action: Some(Action {
                label: key!("attention.action.resume"),
                command: Some(crate::commands::RESUME),
            }),
            dismissible: false,
            version: None,
        })
        .into_iter()
        .collect()
}

/// The items for `troubles` (`Snapshot::troubles`): one for the dictations not decoded, with
/// Try again for them all, and one for those whose text was neither copied nor pasted, opening
/// the section. Each counts its dictations, says why when they all failed alike, and comes back
/// after a Dismiss with the next one (its time is the version).
pub fn trouble_attention(troubles: &[Trouble]) -> Vec<Item> {
    let failures: Vec<&Trouble> = troubles
        .iter()
        .filter(|t| matches!(t.why, Why::Decode(_)))
        .collect();
    let copies: Vec<&Trouble> = troubles.iter().filter(|t| t.why == Why::Copy).collect();
    let mut items = Vec::new();
    if let Some(first) = failures.first() {
        let alike = failures.iter().all(|t| t.why == first.why);
        let (id, key) = match first.why {
            Why::Decode(Failure::Model) if alike => (
                "dictation.failed_model",
                key!("attention.dictation.failed_model"),
            ),
            Why::Decode(Failure::Audio) if alike => (
                "dictation.failed_audio",
                key!("attention.dictation.failed_audio"),
            ),
            Why::Decode(Failure::Decoder) if alike => (
                "dictation.failed_decoder",
                key!("attention.dictation.failed_decoder"),
            ),
            _ => ("dictation.failed", key!("attention.dictation.failed")),
        };
        let action = Action {
            label: key!("attention.action.try_again"),
            command: Some(crate::commands::RETRY),
        };
        items.push(trouble_item(id, key, &failures, Some(action)));
    }
    if !copies.is_empty() {
        let key = key!("attention.dictation.copy_failed");
        items.push(trouble_item("dictation.copy_failed", key, &copies, None));
    }
    items
}

fn trouble_item(
    id: &'static str,
    key: &'static str,
    troubles: &[&Trouble],
    action: Option<Action>,
) -> Item {
    let count = troubles.len() as u64;
    let latest = troubles.iter().map(|t| t.at_ms).max().unwrap_or_default();
    Item {
        source: ID,
        id,
        count: Some(count),
        file: None,
        agent: None,
        tone: Tone::Error,
        text: tn!(key, count),
        target: Target::Tool(ID),
        activity: None,
        action,
        dismissible: true,
        version: Some(latest.to_string()),
    }
}

/// Why a model download failed, in the user's language, for the `%{reason}` of
/// `settings.dictation.model_failed`; `failure.detail` is the raw text to show beside it.
pub fn failure_reason(failure: &DownloadFailure) -> String {
    match failure.cause {
        FailureCause::Network => t!("settings.dictation.download_failure.network"),
        FailureCause::Server(status) => {
            t!(
                "settings.dictation.download_failure.server",
                status = status
            )
        }
        FailureCause::DiskFull => t!("settings.dictation.download_failure.disk_full"),
        FailureCause::Disk => t!("settings.dictation.download_failure.disk"),
        FailureCause::Corrupt => t!("settings.dictation.download_failure.corrupt"),
        FailureCause::Unexpected => t!("settings.dictation.download_failure.unexpected"),
    }
}

/// Gives the feature the saved settings (at start and after every change).
fn apply(cx: &mut App) {
    if let Some(shared) = cx.try_global::<SharedGlobal>() {
        shared.0.set_settings(dictation_settings(cx));
    }
}

/// The feature's shared state, for the settings' live apply.
struct SharedGlobal(Arc<Shared>);

impl Global for SharedGlobal {}

impl FeatureUi for DictationFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = DictationModel::new(self.shared.clone(), cx);
        super::panel::install(model.clone(), self.shared.clone(), cx);
        cx.set_global(DictationUi(model));
        cx.set_global(SharedGlobal(self.shared.clone()));
        apply(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("dictation.section.title"),
            shows_clipboard: false,
        })
    }

    fn first_height(&self, cx: &App) -> f32 {
        super::section::wanted_height(cx)
    }

    fn build_section(
        &self,
        at: &SectionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Section> {
        let model = cx.try_global::<DictationUi>()?.0.clone();
        Some(super::section::section(
            model,
            self.shared.clone(),
            at.presentation,
            cx,
        ))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: QUICK_ID,
            title_key: key!("dictation.quick.title"),
            rank: 45,
            default: true,
            actions: &[TOGGLE],
            needs: None,
        }]
    }

    fn build_quick(
        &self,
        ids: &[&str],
        show_section: &ShowSection,
        cx: &mut App,
    ) -> Vec<QuickItem> {
        match cx.try_global::<DictationUi>() {
            Some(ui) if ids.contains(&QUICK_ID) => {
                vec![quick_item(ui.0.clone(), show_section.clone(), cx)]
            }
            _ => Vec::new(),
        }
    }

    fn hotkey(&self, cx: &App) -> Option<String> {
        Some(dictation_settings(cx).hotkey)
    }

    /// Always handled, so no panel opens.
    fn hotkey_action(&self, cx: &mut App) -> bool {
        match cx.try_global::<DictationUi>().map(|ui| ui.0.clone()) {
            Some(model) => super::panel::hotkey_press(&model, cx),
            None => {
                host::dispatch(Command::new(TOGGLE, json!({})), cx);
            }
        }
        true
    }

    fn tray_mark(&self, cx: &App) -> Option<TrayMark> {
        let recording = cx
            .try_global::<DictationUi>()
            .is_some_and(|ui| ui.0.read(cx).recording);
        super::tray_mark(recording)
    }

    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let model = cx.try_global::<DictationUi>()?.0.clone();
        Some(cx.observe(&model, move |_, cx| on_change(cx)))
    }

    /// After the clipboard's (20), before the app's settings item (30).
    fn attention_rank(&self) -> u32 {
        25
    }

    fn attention(&self, cx: &App) -> Vec<Item> {
        let model = cx.try_global::<DictationUi>().map(|ui| ui.0.read(cx));
        let mut items = paused_attention(model.is_some_and(|model| model.paused));
        items.extend(model_attention(
            model.and_then(|model| model.model.as_ref()),
        ));
        items.extend(hint_attention(super::section::language_hint(cx).as_ref()));
        items.extend(trouble_attention(
            model
                .map(|model| model.troubles.as_slice())
                .unwrap_or_default(),
        ));
        items
    }

    /// Running dictation records from the microphone.
    fn needs_microphone(&self, cx: &App) -> bool {
        host::is_running(cx, ID)
    }

    /// Running dictation pastes what it wrote when copy and auto-paste are on.
    fn needs_accessibility(&self, cx: &App) -> bool {
        let settings = dictation_settings(cx);
        host::is_running(cx, ID)
            && super::logic::paste_need(
                settings.copy,
                settings.auto_paste,
                toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste)),
                toolcrab_platform::Permission::Missing { can_request: true },
            )
            .is_missing()
    }

    /// Also keeps the model row of the settings page live.
    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        self.observe_quick(on_change, cx)
    }

    fn settings(&self) -> Vec<SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.dictation"),
            icon: Lucide::MicAudioLines,
            rank: 85,
            groups: {
                let shared = self.shared.clone();
                Rc::new(move |settings, capabilities| {
                    let chosen = host::read_section::<DictationSettings>(settings, ID).0;
                    let (others, memory, rewriter) = shared
                        .read_snapshot(|s| {
                            (
                                removable(&s.downloaded, chosen.model().id),
                                s.text_model.memory,
                                s.rewriter,
                            )
                        })
                        .unwrap_or_default();
                    page_groups(settings, capabilities, &others, memory, rewriter)
                })
            },
        })
    }

    fn live(&self, key: &str) -> Option<fn(&mut App)> {
        Some(match key {
            "hotkey" => toolcrab_ui::hotkeys::rebind,
            "languages"
            | "fallback_language"
            | "model"
            | "audio_days"
            | "prompt_days"
            | "after_stop"
            | "review_hotkey"
            | "copy"
            | "auto_paste"
            | "panel_place"
            | "live_draft"
            | "language_hint"
            | "voice_commands"
            | "builtin_replacements"
            | "text_model"
            | "text_model_keep"
            | "auto_actions"
            | "translate_to"
            | "send_preview"
            | "saved_note_seconds"
            | "pause_reminder_minutes"
            | "pause_sound"
            | "duck_others"
            | "duck_percent" => apply,
            _ => return None,
        })
    }
}

fn model_name(id: &str) -> String {
    match id {
        TURBO_Q5 => t!("settings.dictation.model_turbo_q5"),
        SMALL_Q5 => t!("settings.dictation.model_small"),
        _ => t!("settings.dictation.model_turbo"),
    }
}

/// The model's name and size, as the settings page offers it.
pub(super) fn model_label(id: &str) -> String {
    let bytes = MODELS
        .iter()
        .find(|model| model.id == id)
        .map_or(0, |model| model.bytes);
    format!("{} · {}", model_name(id), toolcrab_ui::i18n::bytes(bytes))
}

/// The model `models::suggest` offers a computer with `memory` bytes and this one's cores;
/// `None` while the memory is unknown.
fn suggestion(memory: Option<u64>) -> Option<Suggestion> {
    Some(models::suggest(&Facts {
        memory: memory?,
        cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
        apple_silicon: cfg!(all(target_os = "macos", target_arch = "aarch64")),
    }))
}

/// The text of `advice` and the model it offers to switch to.
fn advice_text(advice: Advice) -> (String, Option<&'static str>) {
    match advice {
        Advice::Fits { light: false } => (t!("settings.dictation.model_advice_fits"), None),
        Advice::Fits { light: true } => (t!("settings.dictation.model_advice_fits_light"), None),
        Advice::Switch { id, light } => {
            let key = if light {
                key!("settings.dictation.model_advice_switch_light")
            } else {
                key!("settings.dictation.model_advice_switch")
            };
            (t!(key, model = model_name(id)), Some(id))
        }
        Advice::Slow => (t!("settings.dictation.model_advice_slow"), None),
    }
}

/// The "Model file" row: the chosen model's state with what can be done about it, disabled
/// while the service does not run as the commands need it, and a button that chooses the
/// model advised for this computer; the advice is the row's description, so it wraps under the
/// label.
fn model_state_row(advice: Option<Advice>) -> Row {
    let (text, switch) = advice.map(advice_text).unzip();
    let switch = switch.flatten();
    let row = Row::new(
        Text::Key(key!("settings.dictation.model_state")),
        Control::custom("dictation_model_state", move |_, _, cx| {
            model_state(h_flex().justify_end(), cx)
                .when_some(switch, |row, id| {
                    row.child(
                        Button::new("dictation-model-advice")
                            .label(t!("settings.dictation.model_advice_use"))
                            .small()
                            .flex_none()
                            .on_click(move |_, _, cx| {
                                host::store("dictation.model", json!(id), cx)
                            }),
                    )
                })
                .into_any_element()
        }),
    );
    match text {
        Some(text) => row.description(Text::Plain(text)),
        None => row,
    }
}

/// The downloaded models other than the chosen one, each with a button that deletes its file.
fn other_models_field() -> Control {
    Control::custom("dictation_other_models", |_, _, cx| {
        let chosen = dictation_settings(cx).model().id;
        let others = cx
            .try_global::<DictationUi>()
            .map(|ui| removable(&ui.0.read(cx).downloaded, chosen))
            .unwrap_or_default();
        let lines = others.into_iter().enumerate().map(|(i, id)| {
            h_flex()
                .w_full()
                .min_h_6()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(model_label(id)),
                )
                .child(
                    icon_button(
                        ("dictation-model-delete", i),
                        Lucide::Trash,
                        t!("settings.dictation.other_model_delete"),
                    )
                    .flex_none()
                    .on_click(move |_, _, cx| {
                        host::dispatch(Command::new(MODEL_DELETE, json!({ "id": id })), cx);
                    }),
                )
        });
        v_flex().w_full().gap_1().children(lines).into_any_element()
    })
}

/// Fills `row` with the chosen model's state: the progress of a download, a mark, the text and
/// the button that fits (Download, Cancel, Try again); a failure's raw error is in the text's
/// tooltip, under the whole text. Shared by the settings page and the section.
pub(super) fn model_state(row: Div, cx: &App) -> Div {
    let state = cx
        .try_global::<DictationUi>()
        .and_then(|ui| ui.0.read(cx).model.clone());
    let model = dictation_settings(cx).model();
    let view = model_view(&state.clone().unwrap_or_default(), model.bytes);
    state_row(row, view, state.is_some(), 0, None, cx)
}

/// The row of text model `kind`: as the speech model's, with a button that deletes its file once
/// it is there.
fn text_model_state(kind: ModelKind, slot: usize, cx: &App) -> Div {
    let text = cx
        .try_global::<DictationUi>()
        .and_then(|ui| ui.0.read(cx).text_model.clone());
    let state = text.as_ref().and_then(|text| {
        text.models
            .iter()
            .find(|model| model.kind == kind)
            .map(|model| model.state.clone())
    });
    let mut view = model_view_with(
        &state.clone().unwrap_or_default(),
        text_model(kind).file.bytes,
        TEXT_MODEL_DOWNLOAD,
        TEXT_MODEL_CANCEL,
    );
    if text.as_ref().is_some_and(|text| text.loaded == Some(kind)) {
        view.text = t!("settings.dictation.text_model_in_memory");
    } else if matches!(state, None | Some(ModelState::Missing)) {
        // The row's description gives the size already.
        view.text = t!("settings.dictation.text_model_missing");
    }
    let row = h_flex().justify_end();
    state_row(row, view, state.is_some(), slot, Some(kind.id()), cx)
}

/// The command the button of a model row dispatches as `command`. `text` is the text model the
/// row shows (`None`: the speech model's row); only its download takes the id, as there is one
/// text model download to cancel.
fn model_button_command(command: &'static str, text: Option<&str>) -> Command {
    match text {
        Some(id) if command == TEXT_MODEL_DOWNLOAD => Command::new(command, json!({ "id": id })),
        _ => Command::new(command, json!({})),
    }
}

/// The command the delete button of text model `id`'s row dispatches.
fn text_model_delete_command(id: &str) -> Command {
    Command::new(TEXT_MODEL_DELETE, json!({ "id": id }))
}

/// Fills `row` with `view`: the progress, a mark, the text and the button, which dispatches
/// `model_button_command` and is disabled unless the service `runs`. A row of text model
/// `text_model` whose file is there gets a button that deletes it. `slot` keeps the element ids of several
/// rows apart.
fn state_row(
    row: Div,
    view: ModelView,
    runs: bool,
    slot: usize,
    text_model: Option<&'static str>,
    cx: &App,
) -> Div {
    let mut row = row.min_h_6().gap_2().items_center();
    if let Some(fraction) = view.fraction {
        row = row.child(
            Progress::new(("dictation-model-progress", slot))
                .w_20()
                .value(fraction * 100.0),
        );
    }
    let alert = view
        .alert
        .map(|tone| (attention::icon(tone), attention::colour(tone, cx)));
    let mut text = div().text_xs().whitespace_nowrap();
    text = if view.shortens {
        text.min_w_0().truncate()
    } else {
        text.flex_none()
    };
    let detail = view.detail.filter(|detail| !detail.trim().is_empty());
    let mut text = text
        .id(("dictation-model-text", slot))
        .when(view.shortens || detail.is_some(), |text| {
            let full = match &detail {
                Some(detail) => format!("{}\n{detail}", view.text),
                None => view.text.clone(),
            };
            text.tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(&full)).build(window, cx)
            })
        })
        .child(view.text);
    let alerted = alert.is_some();
    if let Some((icon, color)) = alert {
        row = row.child(Icon::new(icon).small().flex_none().text_color(color));
        text = text.text_color(color);
    } else if view.button.is_none() {
        row = row.child(Icon::from(Lucide::Check).small());
    }
    row = row.child(text);
    if let Some((label, command)) = view.button {
        let button = Button::new(("dictation-model-action", slot))
            .label(label)
            .small()
            .flex_none()
            .disabled(!runs);
        let button = if alerted { button.primary() } else { button };
        row = row.child(button.on_click(move |_, _, cx| {
            host::dispatch(model_button_command(command, text_model), cx);
        }));
    } else if let Some(id) = text_model {
        row = row.child(
            icon_button(
                ("dictation-text-model-delete", slot),
                Lucide::Trash,
                t!("settings.dictation.text_model_delete"),
            )
            .flex_none()
            .disabled(!runs)
            .on_click(move |_, _, cx| {
                host::dispatch(text_model_delete_command(id), cx);
            }),
        );
    }
    row
}

/// The plain name of text model `kind`, as the choice and the advice name it.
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

/// What the text model advice says for a machine with `memory` bytes when `chosen` is chosen,
/// and the model it offers to switch to.
fn text_advice(memory: u64, chosen: ModelKind) -> (String, Option<ModelKind>) {
    let advised = text_model::advised(memory);
    let large = ModelKind::Gemma4_12b;
    let better = text_model::offered(large, Some(memory));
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

/// The text model group: the choice, one row per model the machine is offered, the advice for
/// a machine with `memory` bytes (none when unknown) and how long the model stays in memory.
fn text_model_group(current: &DictationSettings, memory: Option<u64>) -> Group {
    let offered: Vec<&'static TextModel> = TEXT_MODELS
        .iter()
        .filter(|model| text_model::offered(model.kind, memory))
        .collect();
    let options = offered
        .iter()
        .map(|model| {
            (
                SharedString::from(model.kind.id()),
                text_model_name(model.kind).into(),
            )
        })
        .collect();
    let choice = Control::words("dictation.text_model", options, |cx| {
        SharedString::from(dictation_settings(cx).text_model().id())
    });
    let keep_options = Keep::ALL
        .into_iter()
        .map(|keep| {
            (
                SharedString::from(keep.as_config()),
                keep_label(keep).into(),
            )
        })
        .collect();
    let keep = Control::words("dictation.text_model_keep", keep_options, |cx| {
        SharedString::from(dictation_settings(cx).text_model_keep().as_config())
    });
    let mut group = Group::new()
        .title(Text::Key(key!("settings.dictation.text_model_group")))
        .row(
            Row::new(Text::SettingLabel("dictation.text_model"), choice)
                .description(Text::Key(key!("settings.dictation.text_model_description"))),
        );
    if let Some(memory) = memory {
        let (text, switch) = text_advice(memory, current.text_model());
        // The advice is the row's description, so it wraps under the label.
        group = group.row(
            Row::new(
                Text::Key(key!("settings.dictation.text_model_advice")),
                Control::custom("dictation_text_model_advice", move |_, _, _| {
                    let Some(kind) = switch else {
                        return div().into_any_element();
                    };
                    Button::new("dictation-text-model-advice")
                        .label(t!("settings.dictation.model_advice_use"))
                        .small()
                        .on_click(move |_, _, cx| {
                            host::store("dictation.text_model", json!(kind.id()), cx)
                        })
                        .into_any_element()
                }),
            )
            .description(Text::Plain(text)),
        );
    }
    for (i, model) in offered.into_iter().enumerate() {
        let kind = model.kind;
        let technical = format!(
            "{} · {}",
            model.name,
            toolcrab_ui::i18n::bytes(model.file.bytes)
        );
        group = group.row(
            Row::new(
                Text::Key(text_model_row_label(kind)),
                Control::custom("dictation_text_model_state", move |_, _, cx| {
                    text_model_state(kind, i + 1, cx).into_any_element()
                }),
            )
            .description(Text::Plain(technical)),
        );
    }
    group.row(
        Row::new(Text::SettingLabel("dictation.text_model_keep"), keep).description(Text::Key(
            key!("settings.dictation.text_model_keep_description"),
        )),
    )
}

fn keep_label(keep: Keep) -> String {
    match keep {
        Keep::AtOnce => t!("settings.dictation.text_model_keep_at_once"),
        Keep::FiveMinutes => t!("settings.dictation.text_model_keep_five_minutes"),
        Keep::WhileRunning => t!("settings.dictation.text_model_keep_while_running"),
    }
}

/// The text actions: the switches of those that run after Stop, "Show the text before sending"
/// while it can matter (some action switched on: any stop can end in paste and send, at least
/// through `dictation.stop` with that ending), and the list of the actions.
/// With the text model `Absent`, a line on top says to download it in the group above.
fn text_actions_group(current: &DictationSettings, rewriter: RewriterState) -> Group {
    let translate_options = std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.dictation.translate_auto")),
    ))
    .chain(LANGUAGES.iter().map(|language| {
        let name = SharedString::from(language_name(language.code).to_string());
        (SharedString::from(language.code), name)
    }))
    .collect();
    let translate_field = Control::words("dictation.translate_to", translate_options, |cx| {
        let to = dictation_settings(cx).translate_to;
        let offered = LANGUAGES.iter().any(|language| language.code == to);
        SharedString::from(if offered { to } else { AUTO.to_string() })
    });
    let mut group = Group::new()
        .title(Text::Key(key!("settings.dictation.text_actions_group")))
        .row(
            Row::new(
                Text::SettingLabel("dictation.auto_actions"),
                Control::custom("dictation_auto_actions", text_actions::render_auto),
            )
            .description(Text::Key(key!(
                "settings.dictation.auto_actions_description"
            )))
            .vertical(),
        )
        .row(
            Row::new(
                Text::SettingLabel("dictation.translate_to"),
                translate_field,
            )
            .description(Text::Key(key!(
                "settings.dictation.translate_to_description"
            ))),
        );
    if rewriter == RewriterState::Absent {
        group.description = Some(Text::Key(key!("settings.dictation.text_actions_absent")));
    }
    if !current.auto_actions.is_empty() {
        group = group.row(
            Row::new(
                Text::SettingLabel("dictation.send_preview"),
                Control::switch("dictation.send_preview", |cx| {
                    dictation_settings(cx).send_preview
                }),
            )
            .description(Text::Key(key!(
                "settings.dictation.send_preview_description"
            )))
            .needs(Some(Capability::SyntheticPaste)),
        );
    }
    group.row(
        Row::new(
            Text::Key(key!("settings.dictation.actions_list")),
            Control::custom("dictation_text_actions", text_actions::render_list),
        )
        .description(Text::Key(key!(
            "settings.dictation.actions_list_description"
        )))
        .vertical(),
    )
}

fn place_label(place: PanelPlace) -> String {
    match place {
        PanelPlace::BottomCentre => t!("settings.dictation.place_bottom_centre"),
        PanelPlace::Caret => t!("settings.dictation.place_caret"),
    }
}

fn review_hotkey_label(press: ReviewHotkey) -> String {
    match press {
        ReviewHotkey::Paste => t!("settings.dictation.review_hotkey_paste"),
        ReviewHotkey::PasteAndSend => t!("settings.dictation.review_hotkey_paste_and_send"),
        ReviewHotkey::NewDictation => t!("settings.dictation.review_hotkey_new_dictation"),
    }
}

fn after_stop_label(after: AfterStop) -> String {
    match after {
        AfterStop::Paste => t!("settings.dictation.after_stop_paste"),
        AfterStop::PasteAndSend => t!("settings.dictation.after_stop_paste_and_send"),
        AfterStop::Review => t!("settings.dictation.after_stop_review"),
    }
}

/// What the page's one permission row is for: pasting the text (at once, or from review),
/// finding the caret (macOS), both.
fn permission_need(current: &DictationSettings) -> Option<PermissionNeed> {
    let review = current.after_stop() == AfterStop::Review;
    PermissionNeed::of(
        review || (current.copy && current.auto_paste),
        current.panel_place() == PanelPlace::Caret
            && toolcrab_platform::caret_needs_accessibility(),
    )
}

/// The panel's draft switch, its place, how long it says Escape kept a recording, and the
/// permission row when only the caret needs it;
/// with pasting on, the delivery rows above have it.
fn panel_group(current: &DictationSettings) -> Group {
    let options = PanelPlace::ALL
        .into_iter()
        .map(|place| {
            (
                SharedString::from(place.as_config()),
                place_label(place).into(),
            )
        })
        .collect();
    let field = Control::words("dictation.panel_place", options, |cx| {
        SharedString::from(dictation_settings(cx).panel_place().as_config())
    });
    let live_draft = Control::switch("dictation.live_draft", |cx| {
        dictation_settings(cx).live_draft
    });
    let note = Control::integers(
        "dictation.saved_note_seconds",
        crate::SAVED_NOTE_CHOICES,
        (current.saved_note_ms() / 1000) as i64,
        note_label,
    );
    let group = Group::new()
        .row(
            Row::new(Text::SettingLabel("dictation.live_draft"), live_draft)
                .description(Text::Key(key!("settings.dictation.live_draft_description")))
                .needs(Some(Capability::OverlayWindows)),
        )
        .row(
            Row::new(Text::SettingLabel("dictation.panel_place"), field)
                .description(Text::Key(key!(
                    "settings.dictation.panel_place_description"
                )))
                .needs(Some(Capability::CaretPosition)),
        )
        .row(
            Row::new(Text::SettingLabel("dictation.saved_note_seconds"), note)
                .description(Text::Key(key!("settings.dictation.saved_note_description")))
                .needs(Some(Capability::OverlayWindows)),
        );
    match permission_need(current) {
        Some(need @ PermissionNeed::Caret) => group.row(
            Row::new(
                Text::Key(key!("settings.clipboard.permission")),
                toolcrab_ui::settings_page::paste_permission(need),
            )
            .needs(Some(Capability::CaretPosition)),
        ),
        _ => group,
    }
}

/// How often a paused recording says so, and the sound for speech while paused where the
/// system can play one.
fn pause_group(current: &DictationSettings) -> Group {
    let reminder = Control::integers(
        "dictation.pause_reminder_minutes",
        crate::PAUSE_REMINDER_CHOICES,
        (current.pause_reminder_ms() / 60_000) as i64,
        reminder_label,
    );
    Group::new()
        .row(
            Row::new(
                Text::SettingLabel("dictation.pause_reminder_minutes"),
                reminder,
            )
            .description(Text::Key(key!(
                "settings.dictation.pause_reminder_description"
            ))),
        )
        .row(
            Row::new(
                Text::SettingLabel("dictation.pause_sound"),
                Control::switch("dictation.pause_sound", |cx| {
                    dictation_settings(cx).pause_sound
                }),
            )
            .description(Text::Key(key!(
                "settings.dictation.pause_sound_description"
            )))
            .needs(Some(Capability::SystemSound)),
        )
}

/// Other apps played quieter while a dictation records: offered where apps' volumes can be
/// set and the Per-app audio module, which lowers them, is on.
fn duck_group(settings: &Settings, current: &DictationSettings) -> Option<Group> {
    if !settings.feature_enabled(AUDIO) {
        return None;
    }
    let description = if toolcrab_ui::i18n::words().headset_call_mode {
        key!("settings.dictation.duck_others_headset_description")
    } else {
        key!("settings.dictation.duck_others_description")
    };
    let group = Group::new().row(
        Row::new(
            Text::SettingLabel("dictation.duck_others"),
            Control::switch("dictation.duck_others", |cx| {
                dictation_settings(cx).duck_others
            }),
        )
        .description(Text::Key(description))
        .needs(Some(Capability::PerAppVolume)),
    );
    if !current.duck_others {
        return Some(group);
    }
    let level = current.duck_level().unwrap_or_default();
    let level = Control::integers(
        "dictation.duck_percent",
        crate::DUCK_PERCENT_CHOICES,
        (level * 100.0).round() as i64,
        duck_label,
    );
    Some(
        group.row(
            Row::new(Text::SettingLabel("dictation.duck_percent"), level)
                .needs(Some(Capability::PerAppVolume)),
        ),
    )
}

/// The label of a `duck_percent` choice.
fn duck_label(percent: i64) -> String {
    if percent == 0 {
        t!("settings.dictation.duck_silent")
    } else {
        t!("format.percent", value = percent)
    }
}

/// The label of a `pause_reminder_minutes` choice.
fn reminder_label(minutes: i64) -> String {
    if minutes == 0 {
        t!("settings.dictation.pause_reminder_off")
    } else {
        t!(
            "settings.dictation.pause_reminder_minutes",
            minutes = minutes
        )
    }
}

/// The label of a `saved_note_seconds` choice.
fn note_label(seconds: i64) -> String {
    if seconds == 0 {
        t!("settings.dictation.saved_note_off")
    } else {
        t!("settings.dictation.saved_note_seconds", seconds = seconds)
    }
}

fn days_label(days: AudioDays) -> String {
    match days {
        AudioDays::One => t!("settings.dictation.keep_one"),
        AudioDays::Seven => t!("settings.dictation.keep_seven"),
        AudioDays::Thirty => t!("settings.dictation.keep_thirty"),
        AudioDays::Forever => t!("settings.dictation.keep_forever"),
    }
}

/// The model and its file first, as nothing works without them; then the languages, the
/// language of unclear speech, the replacements of heard words, the hotkey, the delivery, the panel's place and the audio kept.
/// `others`: the downloaded models but the chosen one (`logic::removable`); `capabilities`: the
/// session's, or all of them for the golden file; `memory`: the machine's in bytes as the
/// service has it, `None` while unknown (also for the golden file); `rewriter`: whether the text
/// model can run, `Absent` for the golden file. The text model follows the speech model, the
/// text actions the delivery.
/// The Per-app audio module's id.
const AUDIO: &str = "audio";

fn page_groups(
    settings: &Settings,
    capabilities: &Capabilities,
    others: &[&'static str],
    memory: Option<u64>,
    rewriter: RewriterState,
) -> Vec<Group> {
    let panel = capabilities.offers(Some(Capability::OverlayWindows));
    let mut current = host::read_section::<DictationSettings>(settings, ID).0;
    // Without the panel a saved Review delivers as Paste: the page shows what happens.
    current.after_stop = current.after_stop().with_panel(panel).as_config().into();
    let fallback_options = std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.dictation.fallback_auto")),
    ))
    .chain(current.languages().into_iter().map(|code| {
        let name = SharedString::from(language_name(&code.0).to_string());
        (SharedString::from(code.0), name)
    }))
    .collect();
    let fallback_field = Control::words("dictation.fallback_language", fallback_options, |cx| {
        let settings = dictation_settings(cx);
        SharedString::from(settings.fallback().map_or(AUTO.to_string(), |code| code.0))
    });
    let hint_field = Control::switch("dictation.language_hint", |cx| {
        dictation_settings(cx).language_hint
    });
    let model_options = MODELS
        .iter()
        .map(|model| (SharedString::from(model.id), model_label(model.id).into()))
        .collect();
    let model_field = Control::words("dictation.model", model_options, |cx| {
        SharedString::from(dictation_settings(cx).model().id)
    });
    let days_options: Vec<(SharedString, SharedString)> = AudioDays::ALL
        .into_iter()
        .map(|days| {
            (
                SharedString::from(days.as_config()),
                days_label(days).into(),
            )
        })
        .collect();
    let prompt_days_field = Control::words("dictation.prompt_days", days_options.clone(), |cx| {
        SharedString::from(dictation_settings(cx).prompt_days().as_config())
    });
    let days_field = Control::words("dictation.audio_days", days_options, |cx| {
        SharedString::from(dictation_settings(cx).audio_days().as_config())
    });
    let hotkey = if current.hotkey.trim().is_empty() {
        t!("settings.hotkeys.none")
    } else {
        current.hotkey.clone()
    };
    let hotkey_field = toolcrab_ui::hotkeys::field(ID, hotkey, current.hotkey.clone());
    // Sending is an Enter after the paste keys: not offered where they are not.
    let sends = capabilities.offers(Some(Capability::SyntheticPaste));
    let after_options = AfterStop::ALL
        .into_iter()
        .filter(|after| sends || *after != AfterStop::PasteAndSend)
        .filter(|after| after.with_panel(panel) == *after)
        .map(|after| {
            (
                SharedString::from(after.as_config()),
                after_stop_label(after).into(),
            )
        })
        .collect();
    let after_field = Control::words("dictation.after_stop", after_options, move |cx| {
        SharedString::from(
            dictation_settings(cx)
                .after_stop()
                .with_panel(panel)
                .as_config(),
        )
    });
    let mut delivery = Group::new().row(
        Row::new(Text::SettingLabel("dictation.after_stop"), after_field)
            .description(Text::Key(key!("settings.dictation.after_stop_description"))),
    );
    let review = current.after_stop() == AfterStop::Review;
    if review {
        let options = ReviewHotkey::ALL
            .into_iter()
            .filter(|press| sends || *press != ReviewHotkey::PasteAndSend)
            .map(|press| {
                (
                    SharedString::from(press.as_config()),
                    review_hotkey_label(press).into(),
                )
            })
            .collect();
        let field = Control::words("dictation.review_hotkey", options, |cx| {
            SharedString::from(dictation_settings(cx).review_hotkey().as_config())
        });
        delivery = delivery.row(
            Row::new(Text::SettingLabel("dictation.review_hotkey"), field)
                .description(Text::Key(key!(
                    "settings.dictation.review_hotkey_description"
                )))
                .needs(Some(Capability::OverlayWindows)),
        );
    }
    if !review {
        delivery = delivery.row(
            Row::new(
                Text::SettingLabel("dictation.copy"),
                Control::switch("dictation.copy", |cx| dictation_settings(cx).copy),
            )
            .description(Text::Key(key!("settings.dictation.copy_description"))),
        );
    }
    if !review && current.copy {
        delivery = delivery.row(
            Row::new(
                Text::SettingLabel("dictation.auto_paste"),
                Control::switch("dictation.auto_paste", |cx| {
                    dictation_settings(cx).auto_paste
                }),
            )
            .description(Text::Key(key!("settings.dictation.auto_paste_description")))
            .needs(Some(Capability::SyntheticPaste)),
        );
    }
    if let Some(need) = permission_need(&current).filter(|need| *need != PermissionNeed::Caret)
        && (review || current.copy)
    {
        delivery = delivery.row(
            Row::new(
                Text::Key(key!("settings.clipboard.permission")),
                toolcrab_ui::settings_page::paste_permission(need),
            )
            .needs(Some(Capability::SyntheticPaste)),
        );
    }
    let mut model = Group::new()
        .row(
            Row::new(Text::SettingLabel("dictation.model"), model_field)
                .description(Text::Key(key!("settings.dictation.model_description"))),
        )
        .row(model_state_row(
            suggestion(memory).map(|s| advice(current.model().id, s)),
        ));
    if !others.is_empty() {
        model = model.row(
            Row::new(
                Text::Key(key!("settings.dictation.other_models")),
                other_models_field(),
            )
            .vertical(),
        );
    }
    let mut languages = Group::new()
        .row(Row::new(
            Text::SettingLabel("dictation.languages"),
            Control::custom("dictation_languages", language_picker::render),
        ))
        .row(
            Row::new(
                Text::SettingLabel("dictation.fallback_language"),
                fallback_field,
            )
            .description(Text::Key(key!("settings.dictation.fallback_description"))),
        )
        .row(
            Row::new(Text::SettingLabel("dictation.language_hint"), hint_field).description(
                Text::Key(key!("settings.dictation.language_hint_description")),
            ),
        )
        .row(
            Row::new(
                Text::SettingLabel("dictation.voice_commands"),
                Control::switch("dictation.voice_commands", |cx| {
                    dictation_settings(cx).voice_commands
                }),
            )
            .description(Text::Key(key!(
                "settings.dictation.voice_commands_description"
            ))),
        );
    if current.voice_commands {
        let chosen = applied_codes(&current);
        languages = languages.row(
            Row::new(
                Text::Key(key!("settings.dictation.voice_phrases")),
                Control::custom("dictation_voice_phrases", move |_, window, cx| {
                    voice_phrases::render(&chosen, window, cx)
                }),
            )
            .vertical(),
        );
    }
    let mut groups = vec![
        model,
        text_model_group(&current, memory),
        languages,
        Group::new()
            .row(
                Row::new(
                    Text::Key(key!("settings.dictation.replacements")),
                    Control::custom("dictation_replacements", replacements::render),
                )
                .description(Text::Key(key!(
                    "settings.dictation.replacements_description"
                )))
                .vertical(),
            )
            .row(
                Row::new(
                    Text::SettingLabel("dictation.builtin_replacements"),
                    Control::switch("dictation.builtin_replacements", |cx| {
                        dictation_settings(cx).builtin_replacements
                    }),
                )
                .description(Text::Key(key!(
                    "settings.dictation.replacement_builtin_description"
                ))),
            ),
        Group::new().row(
            Row::new(Text::SettingLabel("dictation.hotkey"), hotkey_field)
                .description(toolcrab_ui::hotkeys::description(key!(
                    "settings.dictation.hotkey_description"
                )))
                .needs(Some(Capability::GlobalHotkeys)),
        ),
        delivery,
        text_actions_group(&current, rewriter),
        panel_group(&current),
        pause_group(&current),
    ];
    groups.extend(duck_group(settings, &current));
    groups.push(
        Group::new()
            .row(
                Row::new(Text::SettingLabel("dictation.audio_days"), days_field)
                    .description(Text::Key(key!("settings.dictation.audio_days_description"))),
            )
            .row(
                Row::new(
                    Text::SettingLabel("dictation.prompt_days"),
                    prompt_days_field,
                )
                .description(Text::Key(key!(
                    "settings.dictation.prompt_days_description"
                ))),
            ),
    );
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service;
    use toolcrab_platform::Capabilities;

    #[test]
    fn a_language_to_add_needs_attention_and_leads_to_the_section() {
        assert_eq!(hint_attention(None), [], "nothing heard");
        let hint = super::super::logic::language_hint(Some("uk"), &["en".into()]);
        assert_eq!(
            hint_attention(hint.as_ref()),
            [Item {
                source: ID,
                id: "dictation.language_hint",
                count: None,
                file: None,
                agent: None,
                tone: Tone::Warning,
                text: "Dictation: Українська is not among your languages".into(),
                target: Target::Tool(ID),
                activity: None,
                action: None,
                dismissible: false,
                version: None,
            }]
        );
    }

    #[test]
    fn a_paused_recording_is_a_warning_that_leads_to_the_section_and_goes_with_the_pause() {
        assert_eq!(paused_attention(false), [], "recording or idle");
        assert_eq!(
            paused_attention(true),
            [Item {
                source: ID,
                id: "dictation.paused",
                count: None,
                file: None,
                agent: None,
                tone: Tone::Warning,
                text: "Dictation is paused".into(),
                target: Target::Tool(ID),
                activity: Some(service::ACTIVITY),
                action: Some(Action {
                    label: "attention.action.resume",
                    command: Some("dictation.resume"),
                }),
                dismissible: false,
                version: None,
            }]
        );
    }

    #[test]
    fn a_missing_or_failed_model_needs_attention_and_leads_to_the_section() {
        let missing = model_attention(Some(&ModelState::Missing));
        assert_eq!(
            missing,
            [Item {
                source: ID,
                id: "dictation.model_missing",
                count: None,
                file: None,
                agent: None,
                tone: Tone::Warning,
                text: "Dictation: download the speech model".into(),
                target: Target::Tool(ID),
                activity: None,
                action: None,
                dismissible: false,
                version: None,
            }]
        );
        let failure = |cause, detail: &str| {
            ModelState::Failed(DownloadFailure {
                cause,
                detail: detail.into(),
            })
        };
        let failed = model_attention(Some(&failure(FailureCause::Server(404), "HTTP status 404")));
        assert_eq!(failed.len(), 1);
        assert_eq!(
            (failed[0].id, failed[0].tone, failed[0].target),
            ("dictation.model_failed", Tone::Error, Target::Tool(ID))
        );
        assert_eq!(failed[0].text, "Dictation: the model download failed");
        assert_eq!(
            model_attention(Some(&failure(FailureCause::Unexpected, ""))).len(),
            1
        );
    }

    #[test]
    fn a_failed_download_says_its_cause_in_words_and_keeps_the_raw_text_apart() {
        let reason = |cause| {
            failure_reason(&DownloadFailure {
                cause,
                detail: "raw: os error 28".into(),
            })
        };
        assert_eq!(
            reason(FailureCause::Network),
            "no internet connection, or it broke"
        );
        for status in [404, 500, 503] {
            assert_eq!(
                reason(FailureCause::Server(status)),
                format!("the server answered with error {status}")
            );
        }
        assert_eq!(reason(FailureCause::DiskFull), "the disk is full");
        assert_eq!(
            reason(FailureCause::Disk),
            "the models folder cannot be read or written"
        );
        assert_eq!(
            reason(FailureCause::Corrupt),
            "the downloaded file was damaged and was removed"
        );
        assert_eq!(
            reason(FailureCause::Unexpected),
            "something unexpected went wrong"
        );
        let causes = [
            FailureCause::Network,
            FailureCause::Server(404),
            FailureCause::DiskFull,
            FailureCause::Disk,
            FailureCause::Corrupt,
            FailureCause::Unexpected,
        ];
        let texts: Vec<String> = causes.into_iter().map(reason).collect();
        for (n, text) in texts.iter().enumerate() {
            assert!(!text.contains("raw"), "the detail is not in {text}");
            assert!(!texts[..n].contains(text), "{text} twice");
        }
        for key in [
            "network",
            "server",
            "disk_full",
            "disk",
            "corrupt",
            "unexpected",
        ] {
            let key = format!("settings.dictation.download_failure.{key}");
            let english = toolcrab_ui::i18n::text_in("en", &key, &[("status", &404)]);
            for language in toolcrab_ui::i18n::LANGUAGES {
                let text = toolcrab_ui::i18n::text_in(language.code, &key, &[("status", &404)]);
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
                if key.ends_with("server") {
                    assert!(text.contains("404"), "{key} in {}", language.code);
                }
            }
        }
    }

    #[test]
    fn a_downloading_or_ready_model_or_a_stopped_service_needs_no_attention() {
        for done in [0, 1, 99] {
            let state = ModelState::Downloading { done, total: 100 };
            assert_eq!(model_attention(Some(&state)), [], "{done}");
        }
        assert_eq!(model_attention(Some(&ModelState::Ready)), []);
        assert_eq!(model_attention(None), [], "the service does not run");
    }

    fn trouble(id: &str, why: Why, at_ms: u64) -> Trouble {
        let id = id.to_string();
        Trouble { id, why, at_ms }
    }

    #[test]
    fn failed_dictations_give_one_error_item_with_try_again_and_their_count() {
        assert_eq!(trouble_attention(&[]), []);
        let one = trouble_attention(&[trouble("a", Why::Decode(Failure::Decoder), 5)]);
        let [item] = one.as_slice() else {
            panic!("one item: {one:?}")
        };
        assert_eq!(
            (item.id, item.count, item.tone, item.version.as_deref()),
            ("dictation.failed_decoder", Some(1), Tone::Error, Some("5"))
        );
        assert_eq!(
            item.action(),
            Action {
                label: "attention.action.try_again",
                command: Some(crate::commands::RETRY),
            }
        );
        assert!(item.dismissible);
        assert_eq!(item.target, Target::Tool(ID));
        assert_eq!(
            item.text,
            "1 dictation was not decoded: the speech decoder failed"
        );

        let two = trouble_attention(&[
            trouble("a", Why::Decode(Failure::Decoder), 5),
            trouble("b", Why::Decode(Failure::Decoder), 9),
        ]);
        assert_eq!(two.len(), 1, "one item, not a row each");
        assert_eq!(
            (two[0].id, two[0].count, two[0].version.as_deref()),
            ("dictation.failed_decoder", Some(2), Some("9")),
            "the newest failure is the version"
        );
    }

    #[test]
    fn each_failure_kind_says_why_and_mixed_ones_say_only_what() {
        let kinds = [
            (Failure::Model, "dictation.failed_model"),
            (Failure::Audio, "dictation.failed_audio"),
            (Failure::Decoder, "dictation.failed_decoder"),
        ];
        for (failure, id) in kinds {
            let items = trouble_attention(&[trouble("a", Why::Decode(failure), 1)]);
            assert_eq!(items[0].id, id, "{failure:?}");
            for language in toolcrab_ui::i18n::LANGUAGES {
                let key = format!("attention.{id}");
                let text = toolcrab_ui::i18n::plural_in(language.code, &key, 2, &[]);
                assert!(text.contains('2') && text != key, "{} {key}", language.code);
            }
        }
        let mixed = trouble_attention(&[
            trouble("a", Why::Decode(Failure::Model), 1),
            trouble("b", Why::Decode(Failure::Decoder), 2),
        ]);
        assert_eq!((mixed[0].id, mixed[0].count), ("dictation.failed", Some(2)));
        assert_eq!(mixed[0].text, "2 dictations were not decoded");
    }

    #[test]
    fn a_text_neither_copied_nor_pasted_is_its_own_item_that_opens_the_section() {
        let items = trouble_attention(&[
            trouble("a", Why::Copy, 3),
            trouble("b", Why::Decode(Failure::Audio), 4),
        ]);
        let ids: Vec<_> = items.iter().map(|item| item.id).collect();
        assert_eq!(ids, ["dictation.failed_audio", "dictation.copy_failed"]);
        let copy = &items[1];
        assert_eq!(
            (copy.count, copy.tone, copy.action, copy.dismissible),
            (Some(1), Tone::Error, None, true),
            "Open, to the section"
        );
        assert_eq!(copy.target, Target::Tool(ID));
        assert_eq!(copy.text, "1 dictation could not be copied or pasted");
    }

    #[test]
    fn the_quick_item_is_a_default_that_toggles_and_its_attention_follows_the_clipboards() {
        let ui = DictationFeature::default().ui();
        let items = ui.quick_items();
        assert_eq!(items.len(), 1);
        let item = items[0];
        assert_eq!((item.id, item.default, item.needs), (QUICK_ID, true, None));
        assert_eq!(item.actions, [TOGGLE]);
        assert!(
            item.rank > 40,
            "after the earlier defaults, so their order stays"
        );
        assert!((20..30).contains(&ui.attention_rank()));
    }

    #[test]
    fn the_notice_texts_are_the_services_keys() {
        assert_eq!(
            NOTICE_TEXTS,
            [
                service::COPIED,
                service::SAVED,
                service::EMPTY,
                service::FAILED,
                service::COPY_FAILED,
                service::PASTE_FAILED,
                service::NOT_PASTED_ACCESS,
                service::NOT_PASTED_APP,
                service::NOT_PASTED_ELEVATED,
                service::NOT_PASTED_GONE,
                service::NOT_SENT,
                service::ENTER_FAILED,
                service::STILL_PAUSED,
                service::PAUSED
            ]
        );
    }

    #[test]
    fn the_other_models_row_shows_only_with_another_model_on_the_disk() {
        let kinds = |others: &[&'static str]| -> Vec<String> {
            page_groups(
                &Settings::default(),
                &Capabilities::ALL,
                others,
                None,
                RewriterState::Absent,
            )[0]
            .rows
            .iter()
            .map(|row| row.describe()["control"]["custom"].to_string())
            .collect()
        };
        let state = r#""dictation_model_state""#.to_string();
        assert_eq!(kinds(&[]), ["null".to_string(), state.clone()]);
        let others = r#""dictation_other_models""#.to_string();
        assert_eq!(
            kinds(&[SMALL_Q5]),
            ["null".to_string(), state.clone(), others.clone()]
        );
        assert_eq!(
            kinds(&[SMALL_Q5, "turbo"]),
            ["null".to_string(), state, others],
            "one row for all"
        );
    }

    /// The rows of the text model group for a machine with `memory`: the setting or the custom
    /// kind of each, and the technical name of a model row.
    fn text_rows(settings: &Settings, memory: Option<u64>) -> Vec<String> {
        let groups = page_groups(
            settings,
            &Capabilities::ALL,
            &[],
            memory,
            RewriterState::Absent,
        );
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
                match (row.setting(), &row.description) {
                    (Some(setting), _) => setting.to_string(),
                    (None, Some(Text::Plain(technical)))
                        if custom == "dictation_text_model_state" =>
                    {
                        technical.split(" · ").next().unwrap().to_string()
                    }
                    (None, _) => custom.as_str().unwrap().to_string(),
                }
            })
            .collect()
    }

    const GIB: u64 = 1 << 30;

    #[test]
    fn the_text_model_group_offers_what_the_machine_can_use() {
        let settings = Settings::default();
        let choice = "dictation.text_model".to_string();
        let keep = "dictation.text_model_keep".to_string();
        let advice = "dictation_text_model_advice".to_string();
        let (e2b, e4b, b12) = (
            "Gemma 4 E2B".to_string(),
            "Gemma 4 E4B".to_string(),
            "Gemma 4 12B".to_string(),
        );
        assert_eq!(
            text_rows(&settings, None),
            [choice.clone(), e2b.clone(), e4b.clone(), keep.clone()],
            "unknown memory: no advice, no 12B"
        );
        for memory in [0, 8 * GIB, 16 * GIB - 1] {
            assert_eq!(
                text_rows(&settings, Some(memory)),
                [
                    choice.clone(),
                    advice.clone(),
                    e2b.clone(),
                    e4b.clone(),
                    keep.clone()
                ],
                "{memory}"
            );
        }
        assert_eq!(
            text_rows(&settings, Some(16 * GIB)),
            [choice, advice, e2b, e4b, b12, keep]
        );
        let options = |memory| match &page_groups(
            &settings,
            &Capabilities::ALL,
            &[],
            memory,
            RewriterState::Absent,
        )[1]
        .rows[0]
            .control
        {
            Control::Dropdown { options, .. } => options.len(),
            _ => panic!("the choice is a dropdown"),
        };
        assert_eq!(options(Some(16 * GIB - 1)), 2);
        assert_eq!(options(Some(16 * GIB)), 3);
    }

    #[test]
    fn the_text_models_have_plain_names_and_the_size_once() {
        let groups = page_groups(
            &Settings::default(),
            &Capabilities::ALL,
            &[],
            Some(16 * GIB),
            RewriterState::Absent,
        );
        let rows = &groups[1].rows;
        let Control::Dropdown { options, .. } = &rows[0].control else {
            panic!("the choice is a dropdown");
        };
        let names: Vec<&str> = options.iter().map(|(_, name)| name.as_ref()).collect();
        assert_eq!(names, ["Small", "Standard", "Large"]);
        let models: Vec<(String, String)> = rows[2..5]
            .iter()
            .map(|row| (row.label.text(), row.description.as_ref().unwrap().text()))
            .collect();
        for ((label, technical), (plain, name, size)) in models.iter().zip([
            (
                "Small — ",
                "Gemma 4 E2B",
                text_model(ModelKind::Gemma4E2b).file.bytes,
            ),
            (
                "Standard — ",
                "Gemma 4 E4B",
                text_model(ModelKind::Gemma4E4b).file.bytes,
            ),
            (
                "Large — ",
                "Gemma 4 12B",
                text_model(ModelKind::Gemma4_12b).file.bytes,
            ),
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
        let advice = &rows[1];
        assert_eq!(
            advice.describe()["control"]["custom"],
            "dictation_text_model_advice"
        );
        assert!(
            matches!(&advice.description, Some(Text::Plain(text)) if text.contains("The large model"))
        );
    }

    #[test]
    fn the_text_model_advice_follows_the_memory_and_the_choice() {
        let (e2b, e4b, b12) = (
            ModelKind::Gemma4E2b,
            ModelKind::Gemma4E4b,
            ModelKind::Gemma4_12b,
        );
        let switch = |name: &str| format!("Recommended for this computer: {name}");
        assert_eq!(text_advice(8 * GIB - 1, e4b), (switch("Small"), Some(e2b)));
        assert_eq!(
            text_advice(8 * GIB - 1, e2b),
            ("Recommended for this computer".into(), None)
        );
        assert_eq!(
            text_advice(8 * GIB, e4b),
            ("Recommended for this computer".into(), None)
        );
        assert_eq!(text_advice(8 * GIB, e2b), (switch("Standard"), Some(e4b)));
        assert_eq!(
            text_advice(16 * GIB - 1, b12),
            (switch("Standard"), Some(e4b)),
            "a 12B it is not offered"
        );
        let (better, none) = text_advice(16 * GIB, e4b);
        assert!(better.contains("The large model") && better.contains("writes better"));
        assert_eq!(none, None);
        assert_eq!(
            text_advice(16 * GIB, b12),
            ("Writes best, and uses the most memory".into(), None)
        );
        assert_eq!(text_advice(64 * GIB, e2b), (switch("Standard"), Some(e4b)));
    }

    #[test]
    fn every_model_row_sends_arguments_its_command_takes() {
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
        for state in &states {
            if let Some((_, command)) = model_view(state, 10).button {
                let sent = model_button_command(command, None);
                assert_eq!(crate::commands::accepts(&sent), Ok(()), "speech, {state:?}");
            }
            for kind in ModelKind::ALL {
                let view = model_view_with(state, 10, TEXT_MODEL_DOWNLOAD, TEXT_MODEL_CANCEL);
                // As `state_row`: the state's button, else the delete button.
                let sent = match view.button {
                    Some((_, command)) => model_button_command(command, Some(kind.id())),
                    None => text_model_delete_command(kind.id()),
                };
                assert_eq!(
                    crate::commands::accepts(&sent),
                    Ok(()),
                    "{kind:?}, {state:?}"
                );
            }
        }
        let download = model_button_command(TEXT_MODEL_DOWNLOAD, Some("gemma4-e2b"));
        assert_eq!(
            download.args,
            json!({ "id": "gemma4-e2b" }),
            "not the chosen one"
        );
    }

    #[test]
    fn the_page_and_panel_buttons_send_arguments_their_commands_take() {
        use super::super::panel::{Press, press_command};
        use super::super::panel_actions::{close_commands, run_command, undo_command};
        use crate::commands::*;
        let mut sent = vec![
            run_command("d", "clean_up", Some("typed")),
            run_command("d", "clean_up", None),
            undo_command("d"),
        ];
        sent.extend(close_commands("d", Some("typed"), false));
        sent.extend(close_commands("d", Some("typed"), true));
        for press in [
            Press::Toggle,
            Press::Paste { send: true },
            Press::Paste { send: false },
            Press::Copy,
        ] {
            sent.extend(press_command(press, "d", Some("typed")));
            sent.extend(press_command(press, "d", Some(" ")));
        }
        // The rows that build their arguments where they dispatch, as they build them.
        let phrase = crate::service::voice::Command::ALL[0].key();
        let inline = [
            (MODEL_DELETE, json!({ "id": "small-q5" })),
            (REVIEW_HOLD, json!({ "id": "d" })),
            (REPLACEMENT_ADD, json!({ "heard": "a", "written": "b" })),
            (REPLACEMENT_REMOVE, json!({ "heard": "a" })),
            (
                VOICE_PHRASE_ADD,
                json!({ "command": phrase, "phrase": "p" }),
            ),
            (
                VOICE_PHRASE_REMOVE,
                json!({ "command": phrase, "phrase": "p" }),
            ),
            (ACTION_REMOVE, json!({ "action": "a0000" })),
            (ACTION_RESET, json!({ "action": "a0000" })),
            (RETRY, json!({ "id": "d" })),
            (DELETE, json!({ "id": "d" })),
            (COPY, json!({ "id": "d" })),
            (PLAY, json!({ "id": "d" })),
            (PLAY, json!({ "id": "d", "from_ms": 1500 })),
            (PLAY_STOP, json!({})),
            (EDIT, json!({ "id": "d", "text": "t" })),
            (TAG_ADD, json!({ "id": "d", "tag": "work" })),
            (TAG_REMOVE, json!({ "id": "d", "tag": "t1" })),
            (TAG_RENAME, json!({ "tag": "t1", "name": "home" })),
            (TAG_DELETE, json!({ "tag": "t1" })),
            (DELETE_PROMPTS, json!({})),
            (TOGGLE, json!({})),
        ];
        sent.extend(inline.map(|(name, args)| Command::new(name, args)));
        for command in &sent {
            assert_eq!(crate::commands::accepts(command), Ok(()));
        }
    }

    #[test]
    fn a_text_model_row_uses_the_text_model_commands() {
        let view = |state| {
            model_view_with(&state, 10, TEXT_MODEL_DOWNLOAD, TEXT_MODEL_CANCEL)
                .button
                .map(|(_, command)| command)
        };
        assert_eq!(view(ModelState::Missing), Some(TEXT_MODEL_DOWNLOAD));
        assert_eq!(
            view(ModelState::Downloading { done: 1, total: 10 }),
            Some(TEXT_MODEL_CANCEL)
        );
        assert_eq!(
            view(ModelState::Failed(DownloadFailure {
                cause: FailureCause::Network,
                detail: String::new(),
            })),
            Some(TEXT_MODEL_DOWNLOAD)
        );
        assert_eq!(view(ModelState::Ready), None, "Delete takes its place");
    }

    #[test]
    fn each_advice_has_its_text_and_only_a_switch_has_a_model() {
        assert_eq!(
            advice_text(Advice::Fits { light: false }),
            ("Recommended for this computer".into(), None)
        );
        let (light, model) = advice_text(Advice::Fits { light: true });
        assert!(
            light.starts_with("Recommended for this computer") && light.contains("less accurate")
        );
        assert_eq!(model, None);
        assert_eq!(
            advice_text(Advice::Switch {
                id: SMALL_Q5,
                light: false
            }),
            (
                format!("Recommended for this computer: {}", model_name(SMALL_Q5)),
                Some(SMALL_Q5),
            )
        );
        let (text, model) = advice_text(Advice::Switch {
            id: SMALL_Q5,
            light: true,
        });
        assert!(text.contains(&model_name(SMALL_Q5)) && text.contains("Less accurate"));
        assert_eq!(model, Some(SMALL_Q5));
        let (slow, model) = advice_text(Advice::Slow);
        assert!(slow.contains("slow"));
        assert_eq!(model, None);
    }

    #[test]
    fn the_speech_model_advice_is_the_model_file_rows_description() {
        let row = |memory| {
            page_groups(
                &Settings::default(),
                &Capabilities::ALL,
                &[],
                memory,
                RewriterState::Absent,
            )[0]
            .rows[1]
                .clone()
        };
        let unknown = row(None);
        assert_eq!(unknown.label.text(), "Model file");
        assert!(unknown.description.is_none(), "unknown memory: no advice");
        assert_eq!(
            unknown.describe()["control"]["custom"],
            "dictation_model_state"
        );
        for gib in [1, 4, 8, 16, 64] {
            let known = row(Some(gib * GIB));
            let expected = advice(
                DictationSettings::default().model().id,
                suggestion(Some(gib * GIB)).unwrap(),
            );
            let Some(Text::Plain(text)) = &known.description else {
                panic!("{gib} GiB: the advice is a plain description");
            };
            assert_eq!(*text, advice_text(expected).0, "{gib} GiB");
            assert!(!known.vertical, "{gib} GiB: the row keeps its layout");
        }
        assert!(suggestion(None).is_none());
    }

    #[test]
    fn the_paste_permission_shows_only_while_the_text_is_to_be_pasted() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let permission_rows = |copy: bool, auto_paste: bool| {
            let mut settings = Settings::default();
            settings.set_key(ID, "copy", copy);
            settings.set_key(ID, "auto_paste", auto_paste);
            (page.groups)(&settings, &Capabilities::ALL)
                .iter()
                .flat_map(|group| &group.rows)
                .filter(|row| {
                    row.setting().is_none() && row.needs == Some(Capability::SyntheticPaste)
                })
                .count()
        };
        assert_eq!(permission_rows(true, true), 1);
        assert_eq!(permission_rows(true, false), 0, "auto paste off");
        assert_eq!(
            permission_rows(false, true),
            0,
            "copy off: nothing is pasted"
        );
    }

    #[test]
    fn review_hides_the_delivery_switches_and_keeps_the_paste_permission() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let rows = |after: AfterStop, copy: bool| {
            let mut settings = Settings::default();
            settings.set_key(ID, "after_stop", after.as_config());
            settings.set_key(ID, "copy", copy);
            (page.groups)(&settings, &Capabilities::ALL)
                .iter()
                .flat_map(|group| &group.rows)
                .filter(|row| {
                    row.setting().is_some_and(|s| {
                        [
                            "dictation.after_stop",
                            "dictation.copy",
                            "dictation.auto_paste",
                        ]
                        .contains(&s)
                    }) || (row.setting().is_none() && row.needs == Some(Capability::SyntheticPaste))
                })
                .map(|row| row.setting().unwrap_or("permission"))
                .collect::<Vec<_>>()
        };
        for copy in [true, false] {
            assert_eq!(
                rows(AfterStop::Review, copy),
                ["dictation.after_stop", "permission"],
                "copy={copy}: the review pastes on its own button"
            );
        }
        assert_eq!(
            rows(AfterStop::PasteAndSend, true),
            [
                "dictation.after_stop",
                "dictation.copy",
                "dictation.auto_paste",
                "permission"
            ]
        );
        assert_eq!(
            rows(AfterStop::Paste, false),
            ["dictation.after_stop", "dictation.copy"]
        );
    }

    #[test]
    fn lowering_other_apps_is_offered_only_with_per_app_volume_and_the_audio_module_on() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let offered = |settings: &Settings, capabilities: &Capabilities| -> Vec<String> {
            page.offered(settings, capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .filter_map(|row| row.setting().map(String::from))
                .filter(|setting| setting.starts_with("dictation.duck"))
                .collect()
        };
        let on = Settings::default();
        assert_eq!(
            offered(&on, &Capabilities::ALL),
            ["dictation.duck_others", "dictation.duck_percent"]
        );
        let no_volume =
            Capabilities::ALL.with(Capability::PerAppVolume, toolcrab_platform::Support::Absent);
        assert!(
            offered(&on, &no_volume).is_empty(),
            "hidden, not a dead switch"
        );
        let mut audio_off = Settings::default();
        audio_off.features.insert(AUDIO.into(), false);
        assert!(
            offered(&audio_off, &Capabilities::ALL).is_empty(),
            "nothing would lower them"
        );
        let mut switch_off = Settings::default();
        switch_off.set_key(ID, "duck_others", false);
        assert_eq!(
            offered(&switch_off, &Capabilities::ALL),
            ["dictation.duck_others"],
            "no level while off"
        );
    }

    #[test]
    fn the_level_of_other_apps_offers_silent_first_then_percents() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let options = |settings: &Settings| -> Vec<(String, String)> {
            page.offered(settings, &Capabilities::ALL)
                .into_iter()
                .flat_map(|group| group.rows)
                .find_map(|row| match row.control {
                    Control::Dropdown {
                        setting: "dictation.duck_percent",
                        options,
                        ..
                    } => Some(options),
                    _ => None,
                })
                .expect("the level row")
                .iter()
                .map(|(value, label)| (value.to_string(), label.to_string()))
                .collect()
        };
        let with = |percent: i64| {
            let mut settings = Settings::default();
            settings.set_key(ID, "duck_percent", percent);
            options(&settings)
        };
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(value, label)| (value.to_string(), label.to_string()))
                .collect()
        };
        let listed = pairs(&[("0", "Silent"), ("20", "20%"), ("50", "50%")]);
        assert_eq!(options(&Settings::default()), listed);
        assert_eq!(with(50), listed);
        assert_eq!(
            with(35),
            pairs(&[("0", "Silent"), ("20", "20%"), ("35", "35%"), ("50", "50%")]),
            "a hand-written level in its place, with its unit"
        );
        assert_eq!(
            with(100),
            pairs(&[
                ("0", "Silent"),
                ("20", "20%"),
                ("50", "50%"),
                ("100", "100%")
            ])
        );
        assert_eq!(with(101), listed, "out of range: the default, listed");
    }

    #[test]
    fn the_pause_sound_is_offered_only_where_a_system_sound_plays() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let offered = |capabilities: &Capabilities| -> Vec<String> {
            page.offered(&Settings::default(), capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .filter_map(|row| row.setting().map(String::from))
                .filter(|setting| setting.starts_with("dictation.pause"))
                .collect()
        };
        assert_eq!(
            offered(&Capabilities::ALL),
            ["dictation.pause_reminder_minutes", "dictation.pause_sound"]
        );
        let silent =
            Capabilities::ALL.with(Capability::SystemSound, toolcrab_platform::Support::Absent);
        assert_eq!(
            offered(&silent),
            ["dictation.pause_reminder_minutes"],
            "hidden, not a dead switch"
        );
    }

    #[test]
    fn the_pause_reminder_offers_its_choices_with_off_first() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let options = page
            .offered(&Settings::default(), &Capabilities::ALL)
            .into_iter()
            .flat_map(|group| group.rows)
            .find_map(|row| match row.control {
                Control::Dropdown {
                    setting: "dictation.pause_reminder_minutes",
                    options,
                    ..
                } => Some(options),
                _ => None,
            })
            .unwrap();
        let options: Vec<(String, String)> = options
            .into_iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect();
        assert_eq!(
            options,
            [
                ("0", "Off"),
                ("2", "2 min"),
                ("5", "5 min"),
                ("10", "10 min"),
                ("15", "15 min")
            ]
            .map(|(value, label)| (value.to_string(), label.to_string()))
        );
    }

    #[test]
    fn paste_and_send_is_offered_only_with_the_paste_keys_and_declared_everywhere() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let without = Capabilities::ALL.with(
            Capability::SyntheticPaste,
            toolcrab_platform::Support::Absent,
        );
        let options = |capabilities: &Capabilities, after: AfterStop| {
            let mut settings = Settings::default();
            settings.set_key(ID, "after_stop", after.as_config());
            page.offered(&settings, capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .find_map(|row| match row.control {
                    Control::Dropdown {
                        setting: "dictation.after_stop",
                        options,
                        ..
                    } => Some(options.into_iter().map(|(value, _)| value.to_string())),
                    _ => None,
                })
                .unwrap()
                .collect::<Vec<_>>()
        };
        for after in AfterStop::ALL {
            assert_eq!(
                options(&Capabilities::ALL, after),
                ["paste", "paste_and_send", "review"]
            );
            assert_eq!(
                options(&without, after),
                ["paste", "review"],
                "{after:?}: no Enter without the paste keys"
            );
            let mut settings = Settings::default();
            settings.set_key(ID, "after_stop", after.as_config());
            let declared = page.describe(&settings)["groups"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|group| group["rows"].as_array().unwrap().clone())
                .find(|row| row["control"]["setting"] == "dictation.after_stop")
                .unwrap();
            let values: Vec<&str> = declared["control"]["options"]
                .as_array()
                .unwrap()
                .iter()
                .map(|option| option[0].as_str().unwrap())
                .collect();
            // Not the machine's capabilities: the golden file is the same on every system.
            assert_eq!(values, ["paste", "paste_and_send", "review"]);
        }
    }

    #[test]
    fn without_the_panel_review_and_the_live_draft_are_hidden_and_a_saved_review_shows_paste() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let no_panel = Capabilities::ALL.with(
            Capability::OverlayWindows,
            toolcrab_platform::Support::Absent,
        );
        let neither = no_panel.with(
            Capability::SyntheticPaste,
            toolcrab_platform::Support::Absent,
        );
        let rows = |capabilities: &Capabilities, after: AfterStop| {
            let mut settings = Settings::default();
            settings.set_key(ID, "after_stop", after.as_config());
            page.offered(&settings, capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .collect::<Vec<_>>()
        };
        let after_options = |rows: &[Row]| {
            rows.iter()
                .find_map(|row| match &row.control {
                    Control::Dropdown {
                        setting: "dictation.after_stop",
                        options,
                        ..
                    } => Some(
                        options
                            .iter()
                            .map(|(v, _)| v.to_string())
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
                .unwrap()
        };
        let settings_of = |rows: &[Row]| rows.iter().filter_map(Row::setting).collect::<Vec<_>>();
        for after in AfterStop::ALL {
            let shown = rows(&no_panel, after);
            assert_eq!(
                after_options(&shown),
                ["paste", "paste_and_send"],
                "{after:?}"
            );
            assert_eq!(
                after_options(&rows(&neither, after)),
                ["paste"],
                "{after:?}: no Enter, no panel"
            );
            let settings = settings_of(&shown);
            assert!(!settings.contains(&"dictation.live_draft"), "{after:?}");
            assert!(!settings.contains(&"dictation.review_hotkey"), "{after:?}");
            assert!(
                settings.contains(&"dictation.copy") && settings.contains(&"dictation.auto_paste"),
                "{after:?}: the paste rows show"
            );
            let with_panel = settings_of(&rows(&Capabilities::ALL, after));
            assert!(with_panel.contains(&"dictation.live_draft"), "{after:?}");
            assert_eq!(
                with_panel.contains(&"dictation.review_hotkey"),
                after == AfterStop::Review,
                "{after:?}"
            );
        }
        let mut settings = Settings::default();
        settings.set_key(ID, "after_stop", AfterStop::Review.as_config());
        let declared = page.describe(&settings)["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["rows"].as_array().unwrap().clone())
            .filter_map(|row| row["control"]["setting"].as_str().map(str::to_string))
            .collect::<Vec<_>>();
        assert!(
            declared.iter().any(|s| s == "dictation.live_draft")
                && declared.iter().any(|s| s == "dictation.review_hotkey"),
            "declared everywhere: {declared:?}"
        );
    }

    #[test]
    fn the_review_hotkey_row_shows_only_in_review_and_is_declared_everywhere() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let without = Capabilities::ALL.with(
            Capability::SyntheticPaste,
            toolcrab_platform::Support::Absent,
        );
        let settings_with = |after: AfterStop| {
            let mut settings = Settings::default();
            settings.set_key(ID, "after_stop", after.as_config());
            settings
        };
        let options = |capabilities: &Capabilities, after: AfterStop| {
            page.offered(&settings_with(after), capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .find_map(|row| match row.control {
                    Control::Dropdown {
                        setting: "dictation.review_hotkey",
                        options,
                        ..
                    } => Some(
                        options
                            .into_iter()
                            .map(|(value, _)| value.to_string())
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
        };
        for after in [AfterStop::Paste, AfterStop::PasteAndSend] {
            assert_eq!(options(&Capabilities::ALL, after), None, "{after:?}");
            assert_eq!(options(&without, after), None, "{after:?}");
        }
        assert_eq!(
            options(&Capabilities::ALL, AfterStop::Review).unwrap(),
            ["paste", "paste_and_send", "new_dictation"]
        );
        assert_eq!(
            options(&without, AfterStop::Review).unwrap(),
            ["paste", "new_dictation"],
            "no Enter without the paste keys"
        );
        let declared = |after: AfterStop| {
            page.describe(&settings_with(after))["groups"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|group| group["rows"].as_array().unwrap().clone())
                .find(|row| row["control"]["setting"] == "dictation.review_hotkey")
        };
        for after in [AfterStop::Paste, AfterStop::PasteAndSend] {
            assert_eq!(declared(after), None, "{after:?}");
        }
        let row = declared(AfterStop::Review).unwrap();
        let values: Vec<&str> = row["control"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| option[0].as_str().unwrap())
            .collect();
        // Not the machine's capabilities: the golden file is the same on every system.
        assert_eq!(values, ["paste", "paste_and_send", "new_dictation"]);
        let rows = |capabilities: &Capabilities| {
            page.offered(&settings_with(AfterStop::Review), capabilities)
                .into_iter()
                .flat_map(|group| group.rows)
                .filter_map(|row| row.setting())
                .skip_while(|setting| *setting != "dictation.after_stop")
                .take(2)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(&Capabilities::ALL),
            ["dictation.after_stop", "dictation.review_hotkey"],
            "right under the choice it belongs to"
        );
        assert_eq!(rows(&without), rows(&Capabilities::ALL));
    }

    #[test]
    fn the_one_permission_row_says_whether_it_is_for_pasting_the_caret_or_both() {
        let need = |copy: bool, auto_paste: bool, place: PanelPlace| {
            let mut settings = Settings::default();
            settings.set_key(ID, "copy", copy);
            settings.set_key(ID, "auto_paste", auto_paste);
            settings.set_key(ID, "panel_place", place.as_config());
            permission_need(&settings.section::<DictationSettings>(ID).unwrap())
        };
        let caret = toolcrab_platform::caret_needs_accessibility();
        let (caret_only, both) = if caret {
            (Some(PermissionNeed::Caret), PermissionNeed::PasteAndCaret)
        } else {
            (None, PermissionNeed::Paste)
        };
        assert_eq!(
            need(true, true, PanelPlace::BottomCentre),
            Some(PermissionNeed::Paste)
        );
        assert_eq!(need(true, true, PanelPlace::Caret), Some(both));
        for (copy, auto_paste) in [(false, false), (false, true), (true, false)] {
            assert_eq!(need(copy, auto_paste, PanelPlace::Caret), caret_only);
            assert_eq!(need(copy, auto_paste, PanelPlace::BottomCentre), None);
        }
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let mut settings = Settings::default();
        settings.set_key(ID, "panel_place", "caret");
        let rows = (page.groups)(&settings, &Capabilities::ALL)
            .into_iter()
            .flat_map(|group| group.rows)
            .filter(|row| row.setting().is_none() && row.needs.is_some())
            .count();
        assert_eq!(rows, 1, "pasting and the caret share one row");
    }

    #[test]
    fn the_caret_permission_shows_only_for_the_caret_where_it_needs_one_and_once() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let rows = |copy: bool, auto_paste: bool, place: PanelPlace| {
            let mut settings = Settings::default();
            settings.set_key(ID, "copy", copy);
            settings.set_key(ID, "auto_paste", auto_paste);
            settings.set_key(ID, "panel_place", place.as_config());
            (page.groups)(&settings, &Capabilities::ALL)
                .iter()
                .flat_map(|group| &group.rows)
                .filter(|row| row.setting().is_none() && row.needs.is_some())
                .map(|row| row.needs.unwrap())
                .collect::<Vec<_>>()
        };
        let caret = if toolcrab_platform::caret_needs_accessibility() {
            vec![Capability::CaretPosition]
        } else {
            vec![]
        };
        assert_eq!(rows(false, true, PanelPlace::Caret), caret, "copy off");
        assert_eq!(rows(true, false, PanelPlace::Caret), caret, "paste off");
        assert_eq!(
            rows(true, true, PanelPlace::Caret),
            [Capability::SyntheticPaste],
            "the paste rows ask already"
        );
        for (copy, auto_paste) in [(false, false), (false, true), (true, false)] {
            assert_eq!(rows(copy, auto_paste, PanelPlace::BottomCentre), []);
        }
        let place = (page.groups)(&Settings::default(), &Capabilities::ALL)
            .into_iter()
            .flat_map(|group| group.rows)
            .find(|row| row.setting() == Some("dictation.panel_place"))
            .unwrap();
        assert_eq!(place.needs, Some(Capability::CaretPosition));
        let without = Capabilities::ALL.with(
            Capability::CaretPosition,
            toolcrab_platform::Support::Absent,
        );
        let mut settings = Settings::default();
        settings.set_key(ID, "copy", false);
        settings.set_key(ID, "panel_place", "caret");
        assert!(
            page.offered(&settings, &without)
                .iter()
                .flat_map(|group| &group.rows)
                .all(|row| row.needs != Some(Capability::CaretPosition)),
            "hidden where the caret is not offered (Linux)"
        );
    }

    #[test]
    fn the_voice_phrases_follow_their_switch() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let phrases_rows = |settings: &Settings| {
            (page.groups)(settings, &Capabilities::ALL)
                .iter()
                .flat_map(|group| &group.rows)
                .filter(|row| row.describe()["control"]["custom"] == "dictation_voice_phrases")
                .count()
        };
        let mut settings = Settings::default();
        assert_eq!(phrases_rows(&settings), 1);
        settings.set_key(ID, "voice_commands", false);
        assert_eq!(phrases_rows(&settings), 0, "hidden, not empty");
    }

    #[test]
    fn the_built_in_replacements_are_one_switch_row_and_nothing_more() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        for on in [true, false] {
            let mut settings = Settings::default();
            settings.set_key(ID, "builtin_replacements", on);
            let rows: Vec<serde_json::Value> = (page.groups)(&settings, &Capabilities::ALL)
                .iter()
                .flat_map(|group| &group.rows)
                .map(Row::describe)
                .filter(|row| row.to_string().contains("builtin"))
                .collect();
            assert_eq!(rows.len(), 1, "on={on}: {rows:?}");
            let row = &rows[0];
            assert_eq!(
                row["control"],
                json!({ "kind": "switch", "setting": "dictation.builtin_replacements" }),
                "on={on}: no list, search or per-name switches"
            );
            assert_eq!(
                row["vertical"], false,
                "on={on}: the switch beside the title"
            );
            assert_eq!(
                row["description"]["key"],
                "settings.dictation.replacement_builtin_description"
            );
        }
    }

    /// The group of the text actions with `after`, `voice` commands on or off and `auto`
    /// switched on, what the text model `rewriter` is and `capabilities`: its description key and
    /// the setting or custom kind of each row.
    fn text_action_rows(
        (after, voice): (AfterStop, bool),
        auto: &[&str],
        rewriter: RewriterState,
        capabilities: &Capabilities,
    ) -> (Option<&'static str>, Vec<String>) {
        let mut settings = Settings::default();
        settings.set_key(ID, "after_stop", after.as_config());
        settings.set_key(ID, "voice_commands", voice);
        settings.set_key(ID, "auto_actions", auto.to_vec());
        let groups = page_groups(&settings, &Capabilities::ALL, &[], None, rewriter);
        let groups = toolcrab_ui::settings_page::offered(groups, capabilities);
        let at = groups
            .iter()
            .position(|g| g.title == Some(Text::Key("settings.dictation.text_actions_group")))
            .unwrap();
        assert_eq!(
            groups[at - 1].rows[0].setting(),
            Some("dictation.after_stop"),
            "right after the choice of what happens after stopping"
        );
        let group = &groups[at];
        let description = match group.description {
            Some(Text::Key(key)) => Some(key),
            None => None,
            _ => panic!("a key"),
        };
        let rows = group
            .rows
            .iter()
            .map(|row| {
                row.setting().map_or_else(
                    || {
                        row.describe()["control"]["custom"]
                            .as_str()
                            .unwrap()
                            .to_string()
                    },
                    String::from,
                )
            })
            .collect();
        (description, rows)
    }

    #[test]
    fn the_text_actions_show_the_send_preview_only_where_it_can_matter() {
        let (auto, translate, preview, list) = (
            "dictation.auto_actions".to_string(),
            "dictation.translate_to".to_string(),
            "dictation.send_preview".to_string(),
            "dictation_text_actions".to_string(),
        );
        let ready = RewriterState::Ready;
        let all = &Capabilities::ALL;
        let without = Capabilities::ALL.with(
            Capability::SyntheticPaste,
            toolcrab_platform::Support::Absent,
        );
        for after in AfterStop::ALL {
            for voice in [false, true] {
                let at = (after, voice);
                assert_eq!(
                    text_action_rows(at, &["clean_up"], ready, all),
                    (
                        None,
                        vec![
                            auto.clone(),
                            translate.clone(),
                            preview.clone(),
                            list.clone()
                        ]
                    ),
                    "{at:?}: a stop with the ending paste_and_send sends after the action"
                );
                assert_eq!(
                    text_action_rows(at, &["clean_up", "summarize"], ready, all).1,
                    [
                        auto.clone(),
                        translate.clone(),
                        preview.clone(),
                        list.clone()
                    ],
                    "{at:?}: two actions"
                );
                assert_eq!(
                    text_action_rows(at, &[], ready, all).1,
                    [auto.clone(), translate.clone(), list.clone()],
                    "{at:?}: no action, no preview to stop"
                );
                assert_eq!(
                    text_action_rows(at, &["clean_up"], ready, &without).1,
                    [auto.clone(), translate.clone(), list.clone()],
                    "{at:?}: nothing is sent without the paste keys"
                );
            }
        }
    }

    #[test]
    fn without_the_text_model_the_text_actions_say_so_and_stay() {
        let rows = |rewriter| {
            text_action_rows(
                (AfterStop::PasteAndSend, false),
                &["clean_up"],
                rewriter,
                &Capabilities::ALL,
            )
        };
        let (absent, shown) = rows(RewriterState::Absent);
        assert_eq!(absent, Some("settings.dictation.text_actions_absent"));
        assert_eq!(
            shown,
            rows(RewriterState::Ready).1,
            "the actions can be prepared"
        );
        let text = t!("settings.dictation.text_actions_absent");
        assert!(
            text.contains("Text model"),
            "{text}: names the group to go to"
        );
    }

    #[test]
    fn the_page_puts_the_model_first_and_offers_every_setting_once() {
        let page = DictationFeature::default().ui().settings_page().unwrap();
        let groups = (page.groups)(&Settings::default(), &Capabilities::ALL);
        let order: Vec<Option<&str>> = groups
            .iter()
            .flat_map(|group| &group.rows)
            .map(Row::setting)
            .collect();
        assert_eq!(
            order,
            [
                Some("dictation.model"),
                None,
                Some("dictation.text_model"),
                None,
                None,
                Some("dictation.text_model_keep"),
                Some("dictation.languages"),
                Some("dictation.fallback_language"),
                Some("dictation.language_hint"),
                Some("dictation.voice_commands"),
                None,
                None,
                Some("dictation.builtin_replacements"),
                Some("dictation.hotkey"),
                Some("dictation.after_stop"),
                Some("dictation.copy"),
                Some("dictation.auto_paste"),
                None,
                Some("dictation.auto_actions"),
                Some("dictation.translate_to"),
                None,
                Some("dictation.live_draft"),
                Some("dictation.panel_place"),
                Some("dictation.saved_note_seconds"),
                Some("dictation.pause_reminder_minutes"),
                Some("dictation.pause_sound"),
                Some("dictation.duck_others"),
                Some("dictation.duck_percent"),
                Some("dictation.audio_days"),
                Some("dictation.prompt_days"),
            ],
            "the permission follows the paste switch"
        );
        assert!(groups.iter().all(|group| !group.rows.is_empty()));
        let mut review = Settings::default();
        review.set_key(ID, "after_stop", AfterStop::Review.as_config());
        let in_review = (page.groups)(&review, &Capabilities::ALL);
        let mut sending = Settings::default();
        sending.set_key(ID, "after_stop", AfterStop::PasteAndSend.as_config());
        sending.set_key(ID, "auto_actions", vec!["clean_up"]);
        let in_sending = (page.groups)(&sending, &Capabilities::ALL);
        let settings: std::collections::BTreeSet<&str> = groups
            .iter()
            .chain(&in_review)
            .chain(&in_sending)
            .flat_map(|group| &group.rows)
            .filter_map(Row::setting)
            .collect();
        let declared: std::collections::BTreeSet<String> =
            crate::settings().iter().map(SettingSpec::name).collect();
        assert_eq!(
            settings
                .iter()
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<_>>(),
            declared
        );
    }
}
