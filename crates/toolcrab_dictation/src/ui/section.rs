//! The dictation section, one view for the popover, the island and the main window: the button
//! that starts and stops a dictation with the hint under it, the setup steps while something is
//! missing, and the recent dictations by day with Copy, Try again and Delete, a search and tag
//! chips over them, and each row's tags.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, AnyView, App, Context, Entity, Focusable, FontFeatures, HighlightStyle,
    SharedString, StyledText, Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::spinner::Spinner;
use gpui_component::tag::Tag as TagChip;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::{Capability, Permission, SystemSetting};
use toolcrab_ui::calendar;
use toolcrab_ui::paste::{FOCUS_POLL, FOCUS_WAIT};
use toolcrab_ui::{CloseSection, Lucide, Presentation, Section, host, icon_button, t, tokens};

use super::DictationModel;
use super::contract::{DictationUi, dictation_settings, model_label, model_state};
use super::logic::{
    self, ChipId, MainButton, Narrow, RowView, Status, Step, blocker_text, day_text, main_button,
    mic_problem_text, row_view, section_height, setup, status_text,
};
use super::panel::{self, BARS, Phase, bars, elapsed_text};
use crate::commands::{
    COPY, DELETE, MIC_ASKED, MIC_BLOCKED, MicAccess, RETRY, TAG_ADD, TAG_DELETE, TAG_REMOVE,
    TAG_RENAME, TOGGLE, mic_access, name_refusal,
};
use crate::service::NameError;
use crate::{ID, Shared};

/// How often the level and the time are redrawn while recording.
const TICK: Duration = Duration::from_millis(60);
/// How often, and how long, a permission is read again after Allow: the system's prompt (or
/// System Settings) answers without telling the app.
const PERMISSION_POLL: Duration = Duration::from_millis(500);
const PERMISSION_POLL_FOR: Duration = Duration::from_secs(60);

pub(super) fn has_hotkeys() -> bool {
    toolcrab_platform::capabilities().offers(Some(Capability::GlobalHotkeys))
}

/// The setup steps open now.
pub(super) fn steps(cx: &App) -> Vec<Step> {
    let state = cx
        .try_global::<DictationUi>()
        .and_then(|ui| ui.0.read(cx).model.clone())
        .unwrap_or_default();
    let hotkey = has_hotkeys().then(|| panel::hotkey(cx)).flatten();
    let settings = dictation_settings(cx);
    let paste = logic::paste_need(
        settings.copy,
        settings.auto_paste,
        toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste)),
        toolcrab_platform::accessibility(),
    );
    setup(
        &state,
        toolcrab_platform::microphone(),
        paste,
        hotkey.as_deref(),
        has_hotkeys(),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn offset_at(unix_ms: u64) -> i32 {
    toolcrab_platform::utc_offset(i64::try_from(unix_ms / 1000).unwrap_or(i64::MAX))
}

/// The section's height now, from the model.
pub fn wanted_height(cx: &App) -> f32 {
    let Some(ui) = cx.try_global::<DictationUi>() else {
        return section_height(&[], 0, 0, 0, false);
    };
    let model = ui.0.read(cx);
    let notes = usize::from(model.refusal.is_some()) + usize::from(model.mic.is_some());
    let items = model.items.clone();
    let chips = !model.tags.is_empty();
    let today = calendar::local_day(now_ms(), offset_at(now_ms()));
    let days = calendar::runs(&items, |item| {
        calendar::day(item.started_at, offset_at(item.started_at), today)
    })
    .len();
    section_height(&steps(cx), notes, items.len(), days, chips)
}

pub fn section(
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    presentation: Presentation,
    close: CloseSection,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| DictationSection::new(model, shared, presentation, close, cx));
    Section {
        id: ID,
        title_key: toolcrab_ui::key!("dictation.section.title"),
        icon: Lucide::MicAudioLines.into(),
        view: AnyView::from(view),
        height: Rc::new(wanted_height),
        focus: Rc::new(|_, _| {}),
        preferred_width: None,
    }
}

/// Why a start from the section did not happen, when the dispatch says only that it failed.
fn refusal_text(running: bool) -> String {
    match mic_access(toolcrab_platform::microphone()) {
        MicAccess::Ask => t!(MIC_ASKED),
        MicAccess::Blocked => t!(MIC_BLOCKED),
        MicAccess::Go if !running => t!("dictation.section.not_running"),
        MicAccess::Go => t!("dictation.section.start_failed"),
    }
}

/// Dispatches the toggle; a refusal is kept on the model, so the section shows it.
fn toggle(model: &Entity<DictationModel>, cx: &mut App) {
    if !host::dispatch(Command::new(TOGGLE, json!({})), cx) {
        let running = model.read(cx).model.is_some();
        model.update(cx, |model, cx| {
            model.refusal = Some(refusal_text(running));
            cx.notify();
        });
    }
}

/// A start or stop from a panel (the section's button, the quick item): `close` the panel, then
/// toggle once the focus left Toolcrab, so the app the user dictates into is in front when the
/// recording starts (it is the one pasted into) or stops (the paste needs it in front again).
pub(super) fn toggle_from_panel(
    model: Entity<DictationModel>,
    close: impl FnOnce(&mut App),
    cx: &mut App,
) {
    model.update(cx, |model, _| model.refusal = None);
    close(cx);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(toolcrab_platform::PASTE_DELAY)
            .await;
        let mut waited = Duration::ZERO;
        while toolcrab_platform::this_app_is_active() && waited < FOCUS_WAIT {
            cx.background_executor().timer(FOCUS_POLL).await;
            waited += FOCUS_POLL;
        }
        cx.update(|cx| toggle(&model, cx));
    })
    .detach();
}

fn dispatch_on(name: &'static str, id: &str, cx: &mut App) {
    host::dispatch(Command::new(name, json!({ "id": id })), cx);
}

fn dispatch_with(name: &'static str, args: serde_json::Value, cx: &mut App) {
    host::dispatch(Command::new(name, args), cx);
}

/// A refused tag name, in the app's language.
fn name_text(error: &NameError) -> String {
    name_refusal(&toolcrab_ui::i18n::locale(), error)
}

/// The text fields, made on the first draw: an input needs the window.
struct Fields {
    search: Entity<InputState>,
    /// The new tag in a row's tag popover.
    new_tag: Entity<InputState>,
    /// The new name in the tags popover.
    rename: Entity<InputState>,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 2],
    _events: Vec<Subscription>,
}

/// What the tags popover of the chips row shows for one tag.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Manage {
    List,
    Rename(String),
    /// Asks once: a tag comes off every dictation.
    Delete(String),
}

pub struct DictationSection {
    model: Entity<DictationModel>,
    shared: Arc<Shared>,
    presentation: Presentation,
    close: CloseSection,
    /// Redraws the level and the time once; set again by each draw while recording, so nothing
    /// ticks while the section is not drawn.
    tick: Option<Task<()>>,
    /// Reads a permission again after its Allow.
    permission_watch: Option<Task<()>>,
    fields: Option<Fields>,
    narrow: Narrow,
    /// The row whose tag popover is open; its "+" stays shown.
    tagging: Option<String>,
    /// The row open to its whole text (`logic::click_open`, `logic::still_open`).
    open: Option<String>,
    /// Why the tag popover's last name was refused.
    tag_error: Option<String>,
    manage: Manage,
    /// Why the last rename was refused.
    rename_error: Option<String>,
    _model: Subscription,
}

impl DictationSection {
    fn new(
        model: Entity<DictationModel>,
        shared: Arc<Shared>,
        presentation: Presentation,
        close: CloseSection,
        cx: &mut Context<Self>,
    ) -> Self {
        let observed = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            shared,
            presentation,
            close,
            tick: None,
            permission_watch: None,
            fields: None,
            narrow: Narrow::default(),
            tagging: None,
            open: None,
            tag_error: None,
            manage: Manage::List,
            rename_error: None,
            _model: observed,
        }
    }

    /// Makes the fields on the first draw and follows a change of language.
    fn ensure_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholders = [
            t!("dictation.section.search"),
            t!("dictation.section.new_tag"),
        ];
        if let Some(fields) = &mut self.fields {
            if fields.placeholders != placeholders {
                fields.placeholders = placeholders.clone();
                let [search, new_tag] = placeholders;
                fields
                    .search
                    .update(cx, |input, cx| input.set_placeholder(search, window, cx));
                fields
                    .new_tag
                    .update(cx, |input, cx| input.set_placeholder(new_tag, window, cx));
            }
            return;
        }
        let [search_text, new_tag_text] = placeholders.clone();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_text));
        let new_tag = cx.new(|cx| InputState::new(window, cx).placeholder(new_tag_text));
        let rename = cx.new(|cx| InputState::new(window, cx));
        let events = vec![
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.narrow.query = search.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &new_tag,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.add_new_tag(window, cx),
                    InputEvent::Change if this.tag_error.is_some() => {
                        this.tag_error = None;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &rename,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.save_rename(cx),
                    InputEvent::Change if this.rename_error.is_some() => {
                        this.rename_error = None;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ];
        self.fields = Some(Fields {
            search,
            new_tag,
            rename,
            placeholders,
            _events: events,
        });
    }

    /// A click on the text of row `id`: opens it to its whole text or closes it.
    fn click_text(&mut self, id: &str, cx: &mut Context<Self>) {
        let listed = self.model.read(cx).listed.clone();
        if let Some(clicked) = listed.iter().find(|d| d.id == id) {
            self.open = logic::click_open(self.open.as_deref(), clicked);
            cx.notify();
        }
    }

    fn toggle_chip(&mut self, chip: &ChipId, cx: &mut Context<Self>) {
        self.narrow.toggle(chip);
        cx.notify();
    }

    /// A row's tag popover opened (`Some`) or closed: the field starts empty.
    fn set_tagging(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.tagging = id;
        self.tag_error = None;
        if let Some(fields) = &self.fields {
            fields
                .new_tag
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Adds the tag named in the popover's field to the row it is open for.
    fn add_new_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(fields)) = (self.tagging.clone(), &self.fields) else {
            return;
        };
        let typed = fields.new_tag.read(cx).value().to_string();
        match logic::name_to_add(&typed) {
            Ok(name) => {
                dispatch_with(TAG_ADD, json!({ "id": id, "tag": name }), cx);
                self.tag_error = None;
                let field = fields.new_tag.clone();
                field.update(cx, |input, cx| input.set_value("", window, cx));
            }
            Err(error) => self.tag_error = Some(name_text(&error)),
        }
        cx.notify();
    }

    fn start_rename(&mut self, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.manage = Manage::Rename(id.to_string());
        self.rename_error = None;
        if let Some(fields) = &self.fields {
            let name = name.to_string();
            fields.rename.update(cx, |input, cx| {
                input.set_value(name, window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn save_rename(&mut self, cx: &mut Context<Self>) {
        let (Manage::Rename(id), Some(fields)) = (self.manage.clone(), &self.fields) else {
            return;
        };
        let typed = fields.rename.read(cx).value().to_string();
        let tags = self.model.read(cx).tags.clone();
        match logic::name_to_rename(&tags, &id, &typed) {
            Ok(name) => {
                dispatch_with(TAG_RENAME, json!({ "tag": id, "name": name }), cx);
                self.manage = Manage::List;
                self.rename_error = None;
            }
            Err(error) => self.rename_error = Some(name_text(&error)),
        }
        cx.notify();
    }

    fn set_manage(&mut self, manage: Manage, cx: &mut Context<Self>) {
        self.manage = manage;
        self.rename_error = None;
        cx.notify();
    }

    /// The click on the main button: in the main window it toggles at once; in a panel the
    /// panel closes first.
    fn press(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if logic::closes_surface(self.presentation) {
            let close = self.close.clone();
            toggle_from_panel(self.model.clone(), |cx| close(window, cx), cx);
        } else {
            self.model.update(cx, |model, _| model.refusal = None);
            toggle(&self.model, cx);
        }
    }

    fn allow_microphone(&mut self, cx: &mut Context<Self>) {
        toolcrab_platform::request_microphone();
        self.watch_permission(toolcrab_platform::microphone, cx);
    }

    fn allow_paste(&mut self, cx: &mut Context<Self>) {
        toolcrab_platform::request_accessibility();
        self.watch_permission(toolcrab_platform::accessibility, cx);
    }

    /// Redraws until `read` no longer says the permission is still to be asked for, or a while.
    fn watch_permission(&mut self, read: fn() -> Permission, cx: &mut Context<Self>) {
        self.permission_watch = Some(cx.spawn(async move |view, cx| {
            let mut waited = Duration::ZERO;
            while waited < PERMISSION_POLL_FOR {
                cx.background_executor().timer(PERMISSION_POLL).await;
                waited += PERMISSION_POLL;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
                if read() != (Permission::Missing { can_request: true }) {
                    return;
                }
            }
        }));
        cx.notify();
    }

    fn meter(&self, cx: &App) -> gpui::Div {
        let theme = cx.theme();
        let (lit, unlit) = (theme.foreground, theme.border);
        let meter = h_flex().h(px(14.0)).gap(px(2.0)).items_end().children(
            bars(self.shared.level().unwrap_or(0.0), BARS)
                .into_iter()
                .enumerate()
                .map(|(i, on)| {
                    div()
                        .w(px(3.0))
                        .h(px(6.0 + 2.0 * i as f32))
                        .rounded(px(1.0))
                        .bg(if on { lit } else { unlit })
                }),
        );
        let time = div()
            .min_w(px(44.0))
            .text_size(px(tokens::TEXT_BODY))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .child(elapsed_text(self.shared.elapsed().unwrap_or_default()));
        h_flex()
            .flex_none()
            .gap_2()
            .items_center()
            .child(meter)
            .child(time)
    }

    /// The button, the meter while recording, and the lines under them.
    fn top(&self, steps: &[Step], cx: &mut Context<Self>) -> gpui::Div {
        let model = self.model.read(cx);
        let state = main_button(model.phase, model.model.is_some(), steps);
        let button = Button::new("dictation-main")
            .large()
            .h(px(logic::BUTTON_HEIGHT))
            .flex_1();
        let button = match state {
            MainButton::Dictate { blocked } => button
                .primary()
                .icon(Lucide::MicAudioLines)
                .label(t!("dictation.section.dictate"))
                .disabled(blocked.is_some()),
            MainButton::Stop => button
                .danger()
                .icon(Lucide::Square)
                .label(t!("dictation.section.stop")),
            MainButton::Transcribing => button
                .loading(true)
                .label(t!("dictation.panel.transcribing"))
                .disabled(true),
        }
        .on_click(cx.listener(|view, _, window, cx| view.press(window, cx)));
        let row = h_flex()
            .gap(px(tokens::GAP))
            .items_center()
            .child(button)
            .when(state == MainButton::Stop, |row| row.child(self.meter(cx)));
        let theme = cx.theme();
        let small = |text: String, color| {
            div()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(color)
                .child(text)
        };
        let mut block = v_flex().gap_1().child(row);
        if let MainButton::Dictate {
            blocked: Some(blocker),
        } = state
        {
            block = block.child(small(blocker_text(blocker), theme.warning));
        } else {
            let settings = dictation_settings(cx);
            let delivery = logic::delivery(
                settings.copy,
                settings.auto_paste,
                toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste)),
            );
            let key = has_hotkeys().then(|| panel::hotkey(cx)).flatten();
            let in_window = self.presentation == Presentation::Window;
            block = block.child(small(
                logic::hint(in_window, delivery, key.as_deref()),
                theme.muted_foreground,
            ));
        }
        if let Some(problem) = &model.mic {
            block = block.child(small(mic_problem_text(problem), theme.warning));
        }
        if let Some(refusal) = &model.refusal {
            block = block.child(small(refusal.clone(), theme.danger));
        }
        block
    }

    /// One setup step: its mark, title and line, and its control nearest the right edge.
    fn step(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (icon, color) = if step.done() {
            (Lucide::CircleCheck, theme.success)
        } else if step.keeps_open() {
            (Lucide::CircleAlert, theme.warning)
        } else {
            (Lucide::CircleAlert, theme.muted_foreground)
        };
        let (title, line, control): (String, String, Option<AnyElement>) = match step {
            Step::Model { .. } => {
                let change = Button::new("dictation-step-model-change")
                    .ghost()
                    .xsmall()
                    .label(t!("dictation.section.change"))
                    .tooltip(toolcrab_ui::tooltip::text(t!(
                        "dictation.section.change_tooltip"
                    )))
                    .on_click(|_, _, cx| host::show_settings(ID, cx));
                (
                    t!("dictation.section.step_model"),
                    model_label(dictation_settings(cx).model().id),
                    Some(change.into_any_element()),
                )
            }
            Step::Microphone { done: true, .. } => (
                t!("dictation.section.step_microphone"),
                t!("dictation.section.microphone_allowed"),
                None,
            ),
            Step::Microphone {
                can_request: true, ..
            } => (
                t!("dictation.section.step_microphone"),
                t!("dictation.section.microphone_ask"),
                Some(
                    Button::new("dictation-step-mic-allow")
                        .primary()
                        .small()
                        .label(t!("dictation.section.allow"))
                        .on_click(cx.listener(|view, _, _, cx| view.allow_microphone(cx)))
                        .into_any_element(),
                ),
            ),
            Step::Microphone { .. } => (
                t!("dictation.section.step_microphone"),
                t!("dictation.section.microphone_blocked"),
                Some(
                    Button::new("dictation-step-mic-open")
                        .small()
                        .label(t!("audio.microphone_permission.open"))
                        .tooltip(toolcrab_ui::tooltip::text(t!(
                            "audio.microphone_permission.open_tooltip"
                        )))
                        .on_click(|_, _, _| {
                            if let Err(error) =
                                toolcrab_platform::open_system_settings(SystemSetting::Microphone)
                            {
                                eprintln!(
                                    "toolcrab: cannot open the microphone settings: {error:#}"
                                );
                            }
                        })
                        .into_any_element(),
                ),
            ),
            Step::Paste { done: true } => (
                t!("dictation.section.step_paste"),
                t!("dictation.section.microphone_allowed"),
                None,
            ),
            Step::Paste { done: false } => (
                t!("dictation.section.step_paste"),
                t!("dictation.section.paste_ask"),
                Some(
                    Button::new("dictation-step-paste-allow")
                        .primary()
                        .small()
                        .label(t!("dictation.section.allow"))
                        .tooltip(toolcrab_ui::tooltip::text(t!(
                            "settings.clipboard.allow_accessibility_tooltip"
                        )))
                        .on_click(cx.listener(|view, _, _, cx| view.allow_paste(cx)))
                        .into_any_element(),
                ),
            ),
            Step::Hotkey { key: Some(key) } => {
                (t!("dictation.section.step_hotkey"), key.clone(), None)
            }
            Step::Hotkey { key: None } => (
                t!("dictation.section.step_hotkey"),
                t!("dictation.section.hotkey_none"),
                Some(
                    Button::new("dictation-step-hotkey-set")
                        .small()
                        .label(t!("dictation.section.set_key"))
                        .on_click(|_, _, cx| host::show_settings(ID, cx))
                        .into_any_element(),
                ),
            ),
        };
        let header = h_flex()
            .min_h(px(logic::STEP_HEIGHT))
            .gap(px(tokens::GAP))
            .items_center()
            .child(Icon::from(icon).small().text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(tokens::TEXT_BODY))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(tokens::TEXT_SMALL))
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(line),
                    ),
            )
            .children(control);
        let mut block = v_flex().child(header);
        if matches!(step, Step::Model { done: false }) {
            block = block.child(model_state(
                h_flex()
                    .pl(px(16.0 + tokens::GAP))
                    .min_h(px(logic::MODEL_STATE_HEIGHT)),
                cx,
            ));
        }
        block.into_any_element()
    }

    fn setup_block(&self, steps: &[Step], cx: &mut Context<Self>) -> Option<gpui::Div> {
        if steps.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let title = div()
            .h(px(logic::LINE_HEIGHT))
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(theme.muted_foreground)
            .child(t!("dictation.section.setup"));
        let border = theme.border;
        let rows: Vec<AnyElement> = steps.iter().map(|step| self.step(step, cx)).collect();
        Some(
            v_flex().child(title).child(
                v_flex()
                    .px_2()
                    .rounded(px(tokens::RADIUS_CONTROL))
                    .border_1()
                    .border_color(border)
                    .children(rows),
            ),
        )
    }

    /// One row: its text (or the snippet around a search's match, the match marked), its time,
    /// status and tags; then Try again when it failed, "+" for its tags (shown on hover or while
    /// open), More and Copy nearest the edge. A click on the text of a row with words
    /// (`expandable`) opens it: `text` is then its whole text (`logic::full_text`), wrapped and
    /// scrolling past `logic::OPEN_TEXT_MAX_HEIGHT`, with a chevron before the time saying so.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        id: &str,
        row: RowView,
        text: Option<(String, Vec<Range<usize>>)>,
        expandable: bool,
        open: bool,
        tags: Vec<String>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let status = status_text(&row.status).map(|text| {
            let color = match row.status {
                Status::Failed(_) => theme.danger,
                _ => muted,
            };
            h_flex()
                .gap_1()
                .min_w_0()
                .items_center()
                .when(matches!(row.status, Status::Transcribing), |line| {
                    line.child(Spinner::new().xsmall().color(muted))
                })
                .child(div().min_w_0().truncate().text_color(color).child(text))
        });
        let mark = HighlightStyle {
            background_color: Some(theme.warning.opacity(0.35)),
            font_weight: Some(gpui::FontWeight::SEMIBOLD),
            ..HighlightStyle::default()
        };
        let text: Option<AnyElement> = match text {
            Some((text, ranges)) => Some(
                StyledText::new(text)
                    .with_highlights(ranges.into_iter().map(|range| (range, mark)))
                    .into_any_element(),
            ),
            None if !row.text.is_empty() => Some(row.text.clone().into_any_element()),
            None => None,
        };
        let element = |name: &str| SharedString::from(format!("dictation-{name}-{id}"));
        let text = text.map(|text| {
            let block = div().text_size(px(tokens::TEXT_BODY));
            if open {
                block
                    .id(element("text"))
                    .max_h(px(logic::OPEN_TEXT_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .child(text)
                    .into_any_element()
            } else {
                block
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(text)
                    .into_any_element()
            }
        });
        let chips = tags.into_iter().map(|name| {
            TagChip::secondary()
                .xsmall()
                .flex_none()
                .child(logic::short_name(&name))
        });
        let chevron = div()
            .w(px(CHEVRON_WIDTH))
            .flex_none()
            .when(expandable, |slot| {
                let icon = if open {
                    Lucide::ChevronUp
                } else {
                    Lucide::ChevronDown
                };
                slot.child(Icon::from(icon).xsmall().text_color(muted))
            });
        let body = v_flex()
            .id(element("body"))
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .children(text)
            // An open row's own controls (Edit, the audio player) go here, under its text.
            .child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(chevron)
                    .child(div().flex_none().text_color(muted).child(row.meta.clone()))
                    .when_some(status, |line, status| {
                        line.child(div().flex_none().text_color(muted).child("·"))
                            .child(status)
                    })
                    .children(chips),
            )
            .when(expandable, |body| {
                let id = id.to_string();
                body.cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| view.click_text(&id, cx)))
            });
        let retry = row.can_retry.then(|| {
            let id = id.to_string();
            Button::new(element("retry"))
                .xsmall()
                .label(t!("settings.dictation.model_retry"))
                .on_click(move |_, _, cx| dispatch_on(RETRY, &id, cx))
        });
        let menu_id = id.to_string();
        let more = icon_button(
            element("more"),
            Lucide::Ellipsis,
            t!("dictation.section.more"),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let id = menu_id.clone();
            menu.item(
                PopupMenuItem::new(t!("dictation.section.delete"))
                    .icon(Lucide::Trash)
                    .on_click(move |_, _, cx| dispatch_on(DELETE, &id, cx)),
            )
        });
        let copy_id = id.to_string();
        let copy = icon_button(element("copy"), Lucide::Copy, t!("dictation.section.copy"))
            .disabled(!row.can_copy)
            .on_click(move |_, _, cx| dispatch_on(COPY, &copy_id, cx));
        let group = element("row");
        let open = self.tagging.as_deref() == Some(id);
        h_flex()
            .group(group.clone())
            .px_2()
            .py_1()
            .gap(px(tokens::GAP))
            .map(|line| {
                if open {
                    line.items_start()
                } else {
                    line.items_center()
                }
            })
            .rounded(px(tokens::RADIUS_CONTROL))
            .hover(|row| row.bg(theme.muted.opacity(0.5)))
            .child(body)
            .children(retry)
            .child(
                div()
                    .when(!open, |plus| plus.opacity(0.0))
                    .group_hover(group, |plus| plus.opacity(1.0))
                    .child(self.tag_popover(id, cx)),
            )
            .child(more)
            .child(copy)
            .into_any_element()
    }

    /// The "+" of row `id` and its popover: every tag as a checkbox, then a field for a new one.
    fn tag_popover(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let row = id.to_string();
        let opened = view.clone();
        let focus = self
            .fields
            .as_ref()
            .map(|fields| fields.new_tag.focus_handle(cx));
        Popover::new(SharedString::from(format!("dictation-tags-{id}")))
            .anchor(Anchor::TopRight)
            .trigger(icon_button(
                SharedString::from(format!("dictation-tag-{id}")),
                Lucide::Plus,
                t!("dictation.section.tags"),
            ))
            .when_some(focus, |popover, focus| popover.track_focus(&focus))
            .on_open_change(move |open, window, cx| {
                let row = open.then(|| row.clone());
                let _ = opened.update(cx, |view, cx| view.set_tagging(row, window, cx));
            })
            .content({
                let id = id.to_string();
                move |_, _, cx| {
                    view.update(cx, |view, cx| view.tag_menu(&id, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                }
            })
            .into_any_element()
    }

    fn tag_menu(&mut self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let Some(dictation) = model.listed.iter().find(|d| d.id == id) else {
            return div().into_any_element();
        };
        let boxes: Vec<AnyElement> = logic::checklist(&model.tags, dictation)
            .into_iter()
            .map(|(tag, on)| {
                let row = id.to_string();
                Checkbox::new(SharedString::from(format!("dictation-tag-{id}-{}", tag.id)))
                    .label(tag.name.clone())
                    .checked(on)
                    .on_click(move |checked, _, cx| {
                        if *checked {
                            dispatch_with(TAG_ADD, json!({ "id": row, "tag": tag.name }), cx);
                        } else {
                            dispatch_with(TAG_REMOVE, json!({ "id": row, "tag": tag.id }), cx);
                        }
                    })
                    .into_any_element()
            })
            .collect();
        let theme = cx.theme();
        let error = self.tag_error.clone().map(|error| {
            div()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.danger)
                .child(error)
        });
        let field = self.fields.as_ref().map(|fields| {
            h_flex()
                .gap_1()
                .items_center()
                .child(div().flex_1().child(Input::new(&fields.new_tag).xsmall()))
                .child(
                    Button::new("dictation-tag-add")
                        .xsmall()
                        .primary()
                        .label(t!("dictation.section.add_tag"))
                        .on_click(cx.listener(|view, _, window, cx| view.add_new_tag(window, cx))),
                )
        });
        v_flex()
            .w(px(POPOVER_WIDTH))
            .gap(px(tokens::GAP))
            .when(!boxes.is_empty(), |menu| {
                menu.child(
                    v_flex()
                        .id("dictation-tag-boxes")
                        .max_h(px(LIST_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .gap_1()
                        .children(boxes),
                )
            })
            .children(field)
            .children(error)
            .into_any_element()
    }

    /// The "…" at the end of the chips row and its popover: each tag with Rename and Delete.
    fn manage_popover(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let opened = view.clone();
        Popover::new("dictation-tags-manage")
            .anchor(Anchor::TopRight)
            .trigger(icon_button(
                "dictation-tags-manage-open",
                Lucide::Ellipsis,
                t!("dictation.section.manage_tags"),
            ))
            .on_open_change(move |_, _, cx| {
                let _ = opened.update(cx, |view, cx| view.set_manage(Manage::List, cx));
            })
            .content(move |_, _, cx| {
                view.update(cx, |view, cx| view.manage_menu(cx))
                    .unwrap_or_else(|_| div().into_any_element())
            })
            .into_any_element()
    }

    fn manage_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tags = self.model.read(cx).tags.clone();
        let rows: Vec<AnyElement> = tags
            .iter()
            .map(|u| {
                let (tag_id, name) = (u.tag.id.clone(), u.tag.name.clone());
                let element = |what: &str| SharedString::from(format!("dictation-{what}-{tag_id}"));
                let theme = cx.theme();
                let small = |text: String, color| {
                    div()
                        .text_size(px(tokens::TEXT_SMALL))
                        .text_color(color)
                        .child(text)
                };
                match &self.manage {
                    Manage::Rename(id) if *id == tag_id => {
                        let error = self
                            .rename_error
                            .clone()
                            .map(|error| small(error, theme.danger));
                        let field = self.fields.as_ref().map(|fields| {
                            div().flex_1().child(Input::new(&fields.rename).xsmall())
                        });
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .children(field)
                                    .child(
                                        Button::new(element("rename-cancel"))
                                            .xsmall()
                                            .ghost()
                                            .label(t!("dictation.section.cancel"))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("rename-save"))
                                            .xsmall()
                                            .primary()
                                            .label(t!("dictation.section.save"))
                                            .on_click(
                                                cx.listener(|view, _, _, cx| view.save_rename(cx)),
                                            ),
                                    ),
                            )
                            .children(error)
                            .into_any_element()
                    }
                    Manage::Delete(id) if *id == tag_id => {
                        let delete_id = tag_id.clone();
                        v_flex()
                            .gap_1()
                            .child(small(
                                t!("dictation.section.delete_tag_question", name = name),
                                theme.foreground,
                            ))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .justify_end()
                                    .child(
                                        Button::new(element("delete-cancel"))
                                            .xsmall()
                                            .ghost()
                                            .label(t!("dictation.section.cancel"))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.set_manage(Manage::List, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new(element("delete-confirm"))
                                            .xsmall()
                                            .danger()
                                            .label(t!("dictation.section.delete"))
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                dispatch_with(
                                                    TAG_DELETE,
                                                    json!({ "tag": delete_id }),
                                                    cx,
                                                );
                                                view.set_manage(Manage::List, cx);
                                            })),
                                    ),
                            )
                            .into_any_element()
                    }
                    _ => {
                        let muted = theme.muted_foreground;
                        let (rename_id, rename_name, delete_id) =
                            (tag_id.clone(), name.clone(), tag_id.clone());
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(tokens::TEXT_BODY))
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(tokens::TEXT_SMALL))
                                    .text_color(muted)
                                    .child(toolcrab_ui::i18n::count(u.count as u64)),
                            )
                            .child(
                                icon_button(
                                    element("rename"),
                                    Lucide::Pencil,
                                    t!("dictation.section.rename_tag"),
                                )
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.start_rename(&rename_id, &rename_name, window, cx)
                                    },
                                )),
                            )
                            .child(
                                icon_button(
                                    element("delete"),
                                    Lucide::Trash,
                                    t!("dictation.section.delete"),
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.set_manage(Manage::Delete(delete_id.clone()), cx)
                                    },
                                )),
                            )
                            .into_any_element()
                    }
                }
            })
            .collect();
        v_flex()
            .id("dictation-tags-manage-list")
            .w(px(POPOVER_WIDTH))
            .max_h(px(LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .gap_1()
            .children(rows)
            .into_any_element()
    }

    /// The search field, and under it the chips row while there are tags.
    fn filters(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let fields = self.fields.as_ref()?;
        let model = self.model.read(cx);
        let untagged = logic::untagged(&model.listed, &model.tags);
        let chips = logic::chips(&model.tags, untagged, &self.narrow);
        let search = div()
            .h(px(tokens::SEARCH_HEIGHT))
            .flex_none()
            .child(Input::new(&fields.search).small().cleanable(true));
        if chips.is_empty() {
            return Some(search.into_any_element());
        }
        let buttons: Vec<AnyElement> = chips
            .into_iter()
            .enumerate()
            .map(|(at, chip)| {
                let short = logic::short_name(&chip.name);
                let label = format!("{short} {}", toolcrab_ui::i18n::count(chip.count as u64));
                let cut = short != chip.name;
                let id = chip.id.clone();
                Button::new(SharedString::from(format!("dictation-chip-{at}")))
                    .xsmall()
                    .ghost()
                    .selected(chip.selected)
                    .label(label)
                    .when(cut, |button| {
                        button.tooltip(toolcrab_ui::tooltip::text(chip.name.clone()))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| view.toggle_chip(&id, cx)))
                    .into_any_element()
            })
            .collect();
        let row = h_flex()
            .gap_1()
            .items_start()
            .child(
                div()
                    .id("dictation-chips")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .max_h(px(2.0 * logic::CHIPS_HEIGHT + 4.0))
                    .overflow_y_scroll()
                    .children(buttons),
            )
            .child(self.manage_popover(cx));
        Some(
            v_flex()
                .flex_none()
                .gap(px(tokens::GAP))
                .child(search)
                .child(row)
                .into_any_element(),
        )
    }

    fn list(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let model = self.model.read(cx);
        let (items, listed, tags) = (
            model.items.clone(),
            model.listed.clone(),
            model.tags.clone(),
        );
        let empty = |text: String| {
            div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        if items.is_empty() {
            return empty(t!("dictation.section.empty"));
        }
        let shown = logic::shown(&listed, &tags, &self.narrow);
        if shown.is_empty() {
            return empty(t!("dictation.section.no_matches"));
        }
        let muted = theme.muted_foreground;
        let now = now_ms();
        let today = calendar::local_day(now, offset_at(now));
        let runs = calendar::runs(&shown, |row| {
            let started_at = items[row.index].started_at;
            calendar::day(started_at, offset_at(started_at), today)
        });
        let mut children: Vec<AnyElement> = Vec::with_capacity(shown.len() + runs.len());
        for (day, range) in runs {
            children.push(
                div()
                    .h(px(logic::DAY_HEIGHT))
                    .flex_none()
                    .px_2()
                    .flex()
                    .items_end()
                    .text_size(px(tokens::TEXT_SMALL))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(day_text(day))
                    .into_any_element(),
            );
            for row in &shown[range] {
                let (item, dictation) = (&items[row.index], &listed[row.index]);
                let view = row_view(item, offset_at(item.started_at));
                let names = logic::row_tags(&tags, dictation);
                let open = self.open.as_deref() == Some(item.id.as_str());
                let text = if open {
                    Some(logic::full_text(dictation, &self.narrow.query))
                } else {
                    row.snippet.clone()
                };
                let expandable = logic::expandable(dictation);
                children.push(self.row(&item.id, view, text, expandable, open, names, cx));
            }
        }
        div()
            .id("dictation-rows")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(tokens::ROW_GAP))
            .overflow_y_scroll()
            .children(children)
            .into_any_element()
    }
}

/// The width of a tag popover.
const POPOVER_WIDTH: f32 = 220.0;
/// A popover's list of tags scrolls past this height.
const LIST_MAX_HEIGHT: f32 = 180.0;
/// The room before a row's time for its open / closed chevron, kept on a row without words so
/// the times line up.
const CHEVRON_WIDTH: f32 = 12.0;

impl Render for DictationSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = self.model.read(cx).phase == Phase::Recording;
        self.tick = recording.then(|| {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(TICK).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            })
        });
        self.ensure_fields(window, cx);
        let tags = self.model.read(cx).tags.clone();
        self.narrow.forget_gone(&tags);
        let listed = self.model.read(cx).listed.clone();
        self.open = logic::still_open(self.open.take(), &listed);
        let has_rows = !self.model.read(cx).items.is_empty();
        let steps = steps(cx);
        let setup = self.setup_block(&steps, cx);
        let top = self.top(&steps, cx);
        let filters = has_rows.then(|| self.filters(cx)).flatten();
        v_flex()
            .size_full()
            .gap(px(tokens::GAP))
            .children(setup)
            .child(top)
            .children(filters)
            .child(self.list(cx))
    }
}
