//! The dictation's [`FeatureUi`]: its section (a tab in the popover and the island, a tool in the
//! main window), its quick-strip button, the attention items while a recording is paused, while
//! the speech model is missing, while a language heard waits to be added and while a dictation
//! of this run was not decoded or not copied, its `[dictation]` settings and their page, the
//! global hotkey that toggles a recording and the tray mark while one records. It has no widget.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, Entity, Global, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Subscription, Window, div,
};
use gpui_component::button::Button;
use gpui_component::{Disableable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::PanelPlace;
use toolcrab_core::setting::SettingSpec;
use toolcrab_core::{Command, Settings};
use toolcrab_platform::{Capabilities, Capability, TrayMark};
use toolcrab_speech::languages::LANGUAGES;
use toolcrab_speech::models::{self, MODELS, SMALL_Q5, Suggestion, TURBO_Q5};
use toolcrab_ui::attention::{Action, Item, Target, Tone};
use toolcrab_ui::failure_line::failure_line;
use toolcrab_ui::feature::{
    Done, FeatureUi, HasUi, OnChange, QuickSpec, SectionContext, SectionSpec,
};
use toolcrab_ui::i18n::speech_language_name;
use toolcrab_ui::settings_page::{Control, Group, PageSpec, PermissionNeed, Row, Text, duck_rows};
use toolcrab_ui::{
    Lucide, Presentation, QuickItem, Section, ShowSection, host, icon_button, key, model_block, t,
    tn,
};

use super::language_picker::{self, applied_codes};
use super::logic::{Advice, LanguageHint, advice, removable};
use super::quick::{self, QUICK_ID, quick_item};
use super::replacements;
use super::sending::{Change, send_detached};
use super::text_actions;
use super::voice_phrases;
use super::{DictationModel, model_view};
use crate::commands::{MODEL_DELETE, TOGGLE};
use crate::service::{
    AfterStop, AudioDays, Failure, ModelState, ReviewHotkey, RewriterState, Trouble, Why,
};
use crate::{AUTO, DictationFeature, DictationSettings, ID, MicGate, Shared};
use toolcrab_ui::clicks::OnFirstClick;

/// The texts of the service's notices and of its island activity; the service names them by
/// these keys.
pub const NOTICE_TEXTS: [&str; 24] = [
    key!("dictation.notice.copied"),
    key!("dictation.notice.saved"),
    key!("dictation.notice.empty"),
    key!("dictation.notice.failed"),
    key!("dictation.notice.copy_failed"),
    key!("dictation.notice.paste_failed"),
    key!("dictation.notice.save_failed"),
    key!("dictation.notice.delete_failed"),
    key!("dictation.notice.not_pasted_access"),
    key!("dictation.notice.not_pasted_app"),
    key!("dictation.notice.not_pasted_elevated"),
    key!("dictation.notice.not_pasted_gone"),
    key!("dictation.notice.not_sent"),
    key!("dictation.notice.enter_failed"),
    key!("dictation.notice.actions_busy"),
    key!("dictation.notice.still_paused"),
    key!("dictation.island.paused"),
    key!("dictation.failure.model"),
    key!("dictation.failure.audio"),
    key!("dictation.failure.decoder"),
    key!("dictation.refusal.no_permission"),
    key!("dictation.refusal.disk_full"),
    key!("dictation.refusal.file_gone"),
    key!("dictation.refusal.failed"),
];

/// What the app shows of the dictation, as a GPUI global.
pub struct DictationUi(pub Entity<DictationModel>);

impl Global for DictationUi {}

/// The `[dictation]` section; a key that does not fit takes its default alone. After a config file
/// that failed to load, see [`DictationSettings::keep_unless_chosen`].
pub fn dictation_settings(cx: &App) -> DictationSettings {
    host::section::<DictationSettings>(cx, ID)
        .keep_unless_chosen(host::loaded_at_start(cx), host::settings(cx))
}

pub struct DictationFeatureUi {
    shared: Arc<Shared>,
    gate: MicGate,
}

impl HasUi for DictationFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(DictationFeatureUi {
            shared: self.shared(),
            gate: self.gate,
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

/// The item while a language heard waits to be added ([`super::logic::language_hint`]); it leads to
/// the section's suggestion, which a short dictation ends with the panel already gone.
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
            language = speech_language_name(hint.code)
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

/// The items for `troubles` ([`crate::service::Snapshot::troubles`]): one for the dictations not
/// decoded, with Try again for them all, and one for those whose text was neither copied nor
/// pasted, opening the section. Each counts its dictations, says why when they all failed alike,
/// and comes back after a Dismiss with the next one (its time is the version).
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

/// Gives the feature the saved settings (at start and after every change).
fn apply(cx: &mut App) {
    if let Some(shared) = cx.try_global::<SharedGlobal>() {
        shared.0.set_settings(dictation_settings(cx));
    }
}

/// The feature's shared state, for the settings' live apply.
pub(super) struct SharedGlobal(pub(super) Arc<Shared>);

impl Global for SharedGlobal {}

pub(super) fn shared(cx: &App) -> Option<Arc<Shared>> {
    cx.try_global::<SharedGlobal>()
        .map(|shared| shared.0.clone())
}

impl FeatureUi for DictationFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        let model = DictationModel::new(self.shared.clone(), cx);
        super::panel::install(model.clone(), self.shared.clone(), cx);
        cx.set_global(DictationUi(model.clone()));
        super::phrase::install(model, self.shared.clone(), self.gate, cx);
        cx.set_global(SharedGlobal(self.shared.clone()));
        apply(cx);
    }

    fn section(&self) -> Option<SectionSpec> {
        Some(SectionSpec {
            title_key: key!("dictation.section.title"),
            icon: Lucide::MicAudioLines,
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
            automatic_only: false,
        }]
    }

    fn actions(&self, cx: &App) -> Vec<toolcrab_ui::feature::Action> {
        cx.try_global::<DictationUi>()
            .map(|ui| quick::actions(&ui.0, cx))
            .unwrap_or_default()
    }

    fn run_action(&self, command: Command, from: Presentation, done: Done, cx: &mut App) {
        debug_assert_eq!(command.name, TOGGLE);
        match cx.try_global::<DictationUi>().map(|ui| ui.0.clone()) {
            Some(model) => super::section::toggle_from(from, model, done, cx),
            None => done(false, cx),
        }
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
                                s.memory,
                                s.rewriter,
                            )
                        })
                        .unwrap_or((Vec::new(), None, RewriterState::default()));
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

/// The model [`models::suggest`] offers a computer with `memory` bytes and this one's cores;
/// `None` while the memory is unknown.
fn suggestion(memory: Option<u64>) -> Option<Suggestion> {
    Some(models::suggest(&crate::this_machine(memory?)))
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
                            .debug_selector(|| "dictation-model-advice".into())
                            .label(t!("settings.dictation.model_advice_use"))
                            .small()
                            .flex_none()
                            .on_first_click(move |_, _, cx| {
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
    Control::custom("dictation_other_models", |_, window, cx| {
        other_models(window, cx)
    })
}

/// The [`failure_line`] of a refused Delete of a model, under the list of models.
const MODEL_DELETE_REFUSED: &str = "dictation-model-delete-refused";

/// The Delete of a downloaded model.
#[derive(Default)]
struct ModelDelete {
    /// The one under way; until it ends no other one is sent.
    change: Change,
    /// Why the last one was refused.
    refused: Option<String>,
}

impl ModelDelete {
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn send(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.change.under_way() {
            return;
        }
        self.refused = None;
        let command = Command::new(MODEL_DELETE, json!({ "id": id }));
        self.change = send_detached(command, cx, |delete: &mut Self, reason, _| {
            delete.refused = Some(reason);
        });
    }
}

fn other_models(window: &mut Window, cx: &mut App) -> AnyElement {
    let delete =
        window.use_keyed_state("dictation-model-delete", cx, |_, _| ModelDelete::default());
    model_list(&delete, cx)
}

/// The list of [`other_models`]; under it, why the last `delete` was refused.
fn model_list(delete: &Entity<ModelDelete>, cx: &App) -> AnyElement {
    let deleting = delete.read(cx).change.under_way();
    let refused = (delete.read(cx).refused.clone())
        .map(|reason| failure_line(MODEL_DELETE_REFUSED, Tone::Error, reason, cx));
    let chosen = dictation_settings(cx).model().id;
    let others = cx
        .try_global::<DictationUi>()
        .map(|ui| removable(&ui.0.read(cx).downloaded, chosen))
        .unwrap_or_default();
    let lines = others.into_iter().map(|id| {
        let delete = delete.clone();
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
                    SharedString::from(format!("dictation-model-delete-{id}")),
                    Lucide::Trash,
                    t!("settings.dictation.other_model_delete"),
                )
                .debug_selector(move || format!("dictation-model-delete-{id}"))
                .flex_none()
                .disabled(deleting)
                .on_first_click(move |_, _, cx| {
                    delete.update(cx, |delete, cx| delete.send(id, cx));
                }),
            )
    });
    v_flex()
        .w_full()
        .gap_1()
        .children(lines)
        .children(refused)
        .into_any_element()
}

/// Fills `row` with the chosen model's state: the progress of a download, a mark, the text and the
/// button that fits (Download, Cancel, Try again).
pub(super) fn model_state(row: Div, cx: &App) -> Div {
    let state = cx
        .try_global::<DictationUi>()
        .and_then(|ui| ui.0.read(cx).model.clone());
    let model = dictation_settings(cx).model();
    let view = model_view(&state.clone().unwrap_or_default(), model.bytes);
    model_block::state_row(
        row,
        view,
        state.is_some(),
        ("dictation-model", 0),
        Rc::new(|command, cx| {
            host::dispatch(Command::new(command, json!({})), cx);
        }),
        None,
        cx,
    )
}

/// The text actions: the switches of those that run after Stop, "Show the text before sending"
/// while it can matter (some action switched on: any stop can end in paste and send, at least
/// through [`crate::commands::STOP`] with that ending), and the list of the actions. With the text
/// model [`RewriterState::Absent`] (no file, or the Text module off), a line on top sends the user
/// to Settings → Text model.
fn text_actions_group(current: &DictationSettings, rewriter: RewriterState) -> Group {
    let translate_options = std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.dictation.translate_auto")),
    ))
    .chain(LANGUAGES.iter().map(|language| {
        let name = SharedString::from(speech_language_name(language.code).to_string());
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
    let description = if toolcrab_ui::i18n::words().headset_call_mode {
        key!("settings.dictation.duck_others_headset_description")
    } else {
        key!("settings.dictation.duck_others_description")
    };
    let rows = duck_rows(
        settings,
        "dictation.duck_others",
        "dictation.duck_percent",
        current.duck_level(),
        |cx| dictation_settings(cx).duck_others,
        Text::Key(description),
    );
    (!rows.is_empty()).then(|| rows.into_iter().fold(Group::new(), Group::row))
}

/// The label of a [`DictationSettings::pause_reminder_minutes`] choice.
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

/// The label of a [`DictationSettings::saved_note_seconds`] choice.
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

/// The model and its file first, as nothing works without them; the text actions follow the
/// delivery. `others`: the downloaded models but the chosen one ([`removable`]); `memory`: the
/// machine's in bytes, `None` while unknown; `rewriter`: whether the text model can run.
///
/// Decision record: `docs/adr/0076-dictation-delivery.md`.
fn page_groups(
    settings: &Settings,
    capabilities: &Capabilities,
    others: &[&'static str],
    memory: Option<u64>,
    rewriter: RewriterState,
) -> Vec<Group> {
    let panel = capabilities.offers(Some(Capability::OverlayWindows));
    let mut current = host::read_section::<DictationSettings>(settings, ID).0;
    current.after_stop = current.after_stop().with_panel(panel).as_config().into();
    let fallback_options = std::iter::once((
        SharedString::from(AUTO),
        SharedString::from(t!("settings.dictation.fallback_auto")),
    ))
    .chain(current.languages().into_iter().map(|code| {
        let name = SharedString::from(speech_language_name(&code.0).to_string());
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
    use gpui::{AppContext, Axis, Render, px};
    use gpui_component::setting::RenderOptions;
    use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::super::sending::testing;
    use super::*;
    use crate::commands::refusal_text;
    use crate::service::testing::{rig, wait_for};
    use crate::service::{self, Cause, DownloadFailure, Error, FailureCause, Fault};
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
        let details = Failure::ALL.map(Failure::text).into_iter();
        let details = details.chain(service::Cause::ALL.map(service::Cause::text));
        assert_eq!(NOTICE_TEXTS[17..], details.collect::<Vec<_>>());
        assert_eq!(
            NOTICE_TEXTS[..17],
            [
                service::COPIED,
                service::SAVED,
                service::EMPTY,
                service::FAILED,
                service::COPY_FAILED,
                service::PASTE_FAILED,
                service::SAVE_FAILED,
                service::DELETE_FAILED,
                service::NOT_PASTED_ACCESS,
                service::NOT_PASTED_APP,
                service::NOT_PASTED_ELEVATED,
                service::NOT_PASTED_GONE,
                service::NOT_SENT,
                service::ENTER_FAILED,
                service::ACTIONS_BUSY,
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

    const GIB: u64 = 1 << 30;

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
                let sent = Command::new(command, json!({}));
                assert_eq!(crate::commands::accepts(&sent), Ok(()), "{state:?}");
            }
        }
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
        audio_off
            .features
            .insert(toolcrab_ui::settings_page::AUDIO_MODULE.into(), false);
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

    /// Decision record: `docs/adr/0097-settings-contract-of-features.md`.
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

    /// Decision record: `docs/adr/0097-settings-contract-of-features.md`.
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

    #[derive(Default)]
    struct Sent(Vec<Command>);

    impl Global for Sent {}

    #[gpui::test]
    fn a_double_click_deletes_one_model(cx: &mut gpui::TestAppContext) {
        const FIRST: &str = "dictation-model-delete-one";
        const SECOND: &str = "dictation-model-delete-two";
        for (button, id) in [(FIRST, "one"), (SECOND, "two")] {
            testing::install(rig(&format!("ui-models-{id}")), cx);
            cx.update(|cx| {
                cx.set_global(Sent::default());
                cx.set_global(host::Host {
                    ask: |command, cx| {
                        cx.global_mut::<Sent>().0.push(command);
                        Ok(json!({}))
                    },
                    ..quiet_host()
                });
            });
            let list = |cx: &mut App| {
                let gone = |id: &str| cx.global::<Sent>().0.iter().any(|c| c.args["id"] == id);
                let left = ["one", "two", "six"].into_iter().filter(|id| !gone(id));
                let left: Vec<_> = left.collect();
                let model = cx.global::<DictationUi>().0.clone();
                model.update(cx, |model, _| model.downloaded = left);
            };
            cx.update(list);
            let (_, cx) = cx.add_window_view(|_, _| testing::Page::new(other_models));
            let at = testing::middle(button, cx);
            for click_count in [1, 2] {
                testing::click_at(at, click_count, cx);
                cx.run_until_parked();
                cx.update(|_, cx| list(cx));
            }
            let sent = cx.update(|_, cx| std::mem::take(&mut cx.global_mut::<Sent>().0));
            assert_eq!(sent, [Command::new(MODEL_DELETE, json!({ "id": id }))]);
        }
    }

    #[gpui::test]
    fn a_double_click_on_the_advised_model_chooses_it_once(cx: &mut gpui::TestAppContext) {
        testing::install(rig("ui-model-advice"), cx);
        cx.update(|cx| {
            cx.set_global(Sent::default());
            cx.set_global(host::Host {
                store: |name, value, cx| {
                    let stored = Command::new(name, value);
                    cx.global_mut::<Sent>().0.push(stored);
                },
                ..quiet_host()
            });
        });
        let advice = Advice::Switch {
            id: SMALL_Q5,
            light: true,
        };
        let Control::Custom { draw, .. } = model_state_row(Some(advice)).control else {
            panic!("the row draws itself");
        };
        let (_, cx) = cx.add_window_view(|_, _| {
            testing::Page::new(move |window, cx| draw(&RenderOptions::new(), window, cx))
        });
        let chosen = [Command::new("dictation.model", json!(SMALL_Q5))];
        for (click_count, acts) in [(2, false), (3, false), (1, true), (2, false), (3, false)] {
            let at = testing::middle("dictation-model-advice", cx);
            testing::click_at(at, click_count, cx);
            let stored = cx.update(|_, cx| std::mem::take(&mut cx.global_mut::<Sent>().0));
            let expected = if acts { &chosen[..] } else { &[] };
            assert_eq!(stored, expected, "click {click_count}");
        }
    }

    /// The service has the model chosen that the page lists as another one, until its settings
    /// follow.
    #[gpui::test]
    fn a_refused_delete_of_a_model_says_why_under_the_list(cx: &mut gpui::TestAppContext) {
        const TRASH: &str = "dictation-model-delete-small-q5_1";
        const REFUSED: &str = "dictation-model-delete-refused";
        let rig = rig("ui-model-refused");
        rig.install();
        let shared = testing::install(rig, cx);
        wait_for("the model", || {
            shared.read_snapshot(|s| s.downloaded.contains(&SMALL_Q5)) == Some(true)
        });
        testing::follow(&shared, cx);
        cx.update(|cx| {
            let mut page = Settings::default();
            page.set_key(ID, "model", TURBO_Q5);
            cx.set_global(TestSettings(page));
        });
        let (_, cx) = cx.add_window_view(|_, _| testing::Page::new(other_models));
        for _ in 0..2 {
            let gate = testing::hold(&shared);
            testing::click(TRASH, cx);
            assert!(cx.debug_bounds(REFUSED).is_none(), "no answer yet");
            let waiting = testing::fill(TRASH, cx);
            testing::click(TRASH, cx);
            drop(gate);
            cx.run_until_parked();
            testing::draw(cx);
            let reason = cx.debug_bounds(REFUSED).expect("drawn");
            let trash = cx.debug_bounds(TRASH).expect("the model is still listed");
            assert!(reason.top() >= trash.bottom());
            assert_ne!(testing::fill(TRASH, cx), waiting, "looked disabled");
        }
        let chosen = DictationSettings {
            model: TURBO_Q5.into(),
            ..crate::service::testing::settings()
        };
        shared.set_settings(chosen);
        testing::click(TRASH, cx);
        cx.run_until_parked();
        testing::draw(cx);
        assert!(cx.debug_bounds(TRASH).is_none(), "deleted on a retry");
        assert!(cx.debug_bounds(REFUSED).is_none());
        assert_eq!(shared.read_snapshot(|s| s.downloaded.len()), Some(0));
    }

    struct Deleting(Entity<ModelDelete>);

    impl Global for Deleting {}

    /// The settings page with only the row of the other models, over the [`Deleting`] global.
    struct ModelsPage(Axis);

    impl Render for ModelsPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let list = |_: &RenderOptions, _: &mut Window, cx: &mut App| {
                model_list(&cx.global::<Deleting>().0, cx)
            };
            let page = PageSpec {
                id: ID,
                label_key: key!("settings.dictation.other_models"),
                icon: Lucide::Mic,
                rank: 0,
                groups: Rc::new(move |_, _| {
                    let label = Text::Key(key!("settings.dictation.other_models"));
                    let row = Row::new(label, Control::custom("models", list)).vertical();
                    vec![Group::new().row(row)]
                }),
            };
            let page = page.render(self.0, &Settings::default(), &Capabilities::ALL);
            div().size_full().child(
                gpui_component::setting::Settings::new("settings")
                    .sidebar_width(px(200.0))
                    .page(page),
            )
        }
    }

    #[gpui::test]
    fn why_a_model_was_not_deleted_is_whole_in_its_settings_row(cx: &mut gpui::TestAppContext) {
        const TEXT: &str = "dictation-model-delete-refused-text";
        const ROW: &str = "custom-row-control";
        testing::install(rig("ui-model-why"), cx);
        let delete = cx.update(|cx| {
            let model = cx.global::<DictationUi>().0.clone();
            model.update(cx, |model, _| model.downloaded = vec!["one"]);
            let delete = cx.new(|_| ModelDelete::default());
            cx.set_global(Deleting(delete.clone()));
            delete
        });
        let error = Error::Failed(Fault {
            cause: Cause::NoPermission,
            reason: "raw".into(),
        });
        let longest = toolcrab_ui::i18n::available()
            .into_iter()
            .map(|locale| refusal_text(locale, &error))
            .max_by_key(|text| text.chars().count())
            .unwrap();
        for (width, layout, wraps) in [
            (480.0, Axis::Vertical, true),
            (760.0, Axis::Horizontal, true),
            (2_000.0, Axis::Horizontal, false),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| ModelsPage(layout));
            cx.simulate_resize(gpui::size(px(width), px(600.0)));
            let mut drawn = |reason: Option<&str>| {
                let reason = reason.map(String::from);
                cx.update(|_, cx| delete.update(cx, |delete, _| delete.refused = reason));
                for _ in 0..2 {
                    testing::draw(cx);
                    cx.run_until_parked();
                }
                let row = cx.debug_bounds(ROW).expect(ROW);
                let line = cx.debug_bounds(MODEL_DELETE_REFUSED);
                (row, line, cx.debug_bounds(TEXT))
            };
            let (before, none, _) = drawn(None);
            assert!(none.is_none());
            let shown = ["Not done.", &longest].map(|text| (text, drawn(Some(text))));
            assert_eq!(drawn(None), (before, None, None), "given back");
            for (text, (row, line, words)) in shown {
                let line = line.expect("the failure line");
                let room = f32::from(before.size.width);
                let whole = cx.update(|_, cx| failure_height(text, room, cx));
                let at = format!("{width}: {text}");
                assert_eq!(line.size, gpui::size(px(room), px(whole)), "{at}");
                assert_eq!(words.expect(TEXT).size.height, line.size.height, "{at}");
                assert!(line.right() <= px(width), "{at}");
                assert_eq!(row.bottom(), line.bottom(), "{at}: the row holds it");
                assert!(row.size.height >= before.size.height + px(whole), "{at}");
                let long = text == longest;
                assert_eq!(whole > FAILURE_LINE_HEIGHT, long && wraps, "{at}");
            }
        }
    }
}
