//! The dictation section, one view for the popover, the island and the main window: the button
//! that starts and stops a dictation with the hint under it, the setup steps while something is
//! missing, and the recent dictations by day with Copy, Try again and Delete.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, AnyView, App, Context, Entity, FontFeatures, SharedString, Subscription,
    Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::{Capability, Permission, SystemSetting};
use toolcrab_ui::calendar;
use toolcrab_ui::paste::{FOCUS_POLL, FOCUS_WAIT};
use toolcrab_ui::{CloseSection, Lucide, Presentation, Section, host, icon_button, t, tokens};

use super::DictationModel;
use super::contract::{DictationUi, dictation_settings, model_label, model_state};
use super::logic::{
    self, MainButton, RowView, Status, Step, blocker_text, day_text, main_button, mic_problem_text,
    row_view, section_height, setup, status_text,
};
use super::panel::{self, BARS, Phase, bars, elapsed_text};
use crate::commands::{COPY, DELETE, MIC_ASKED, MIC_BLOCKED, MicAccess, RETRY, TOGGLE, mic_access};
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
        return section_height(&[], 0, 0, 0);
    };
    let model = ui.0.read(cx);
    let notes = usize::from(model.refusal.is_some()) + usize::from(model.mic.is_some());
    let items = model.items.clone();
    let today = calendar::local_day(now_ms(), offset_at(now_ms()));
    let days = calendar::runs(&items, |item| {
        calendar::day(item.started_at, offset_at(item.started_at), today)
    })
    .len();
    section_height(&steps(cx), notes, items.len(), days)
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
            _model: observed,
        }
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

    fn row(&self, id: &str, row: RowView, cx: &App) -> AnyElement {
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
        let has_text = !row.text.is_empty();
        let body = v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .when(has_text, |body| {
                body.child(
                    div()
                        .text_size(px(tokens::TEXT_BODY))
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(row.text.clone()),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(div().flex_none().text_color(muted).child(row.meta.clone()))
                    .when_some(status, |line, status| {
                        line.child(div().flex_none().text_color(muted).child("·"))
                            .child(status)
                    }),
            );
        let element = |name: &str| SharedString::from(format!("dictation-{name}-{id}"));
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
        h_flex()
            .px_2()
            .py_1()
            .gap(px(tokens::GAP))
            .items_center()
            .rounded(px(tokens::RADIUS_CONTROL))
            .hover(|row| row.bg(theme.muted.opacity(0.5)))
            .child(body)
            .children(retry)
            .child(more)
            .child(copy)
            .into_any_element()
    }

    fn list(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let items = self.model.read(cx).items.clone();
        if items.is_empty() {
            return div()
                .h(px(tokens::EMPTY_STATE_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(theme.muted_foreground)
                .child(t!("dictation.section.empty"))
                .into_any_element();
        }
        let now = now_ms();
        let today = calendar::local_day(now, offset_at(now));
        let runs = calendar::runs(&items, |item| {
            calendar::day(item.started_at, offset_at(item.started_at), today)
        });
        let mut children: Vec<AnyElement> = Vec::with_capacity(items.len() + runs.len());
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
                    .text_color(theme.muted_foreground)
                    .child(day_text(day))
                    .into_any_element(),
            );
            for item in &items[range] {
                let view = row_view(item, offset_at(item.started_at));
                children.push(self.row(&item.id, view, cx));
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

impl Render for DictationSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = self.model.read(cx).phase == Phase::Recording;
        self.tick = recording.then(|| {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(TICK).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            })
        });
        let steps = steps(cx);
        let setup = self.setup_block(&steps, cx);
        let top = self.top(&steps, cx);
        v_flex()
            .size_full()
            .gap(px(tokens::GAP))
            .children(setup)
            .child(top)
            .child(self.list(cx))
    }
}
