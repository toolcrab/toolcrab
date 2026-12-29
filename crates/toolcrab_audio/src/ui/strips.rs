//! The mixer's strips layout: the speakers and the microphone pinned at the left, then one
//! vertical channel strip per app in the rows' order, scrolling sideways when they do not fit.
//! A strip is its name, a level meter beside a fader, the value and a line of icon buttons;
//! the fader column and the value keep their places on every strip; the icon buttons are centred
//! under them.

use gpui::{DragMoveEvent, point};
use toolcrab_platform::AudioSide;
use toolcrab_ui::clicks::OnEachPress;
use toolcrab_ui::sortable::{self, Dragged};

use super::*;
use crate::service::device_percent;
use logic::{
    BOLD_TICK_LENGTH, FADER_HEIGHT, FADER_THUMB_ROOM, FADER_TRACK_HEIGHT, Glide, PANEL_GAP,
    PANEL_MAX_WIDTH, PanelLine, SPEAKERS_STRIP, STRIP_FRAME, STRIP_GAP, STRIP_HEIGHT,
    STRIP_METER_WIDTH, STRIP_PADDING, STRIP_VALUE_LINE, STRIP_WIDTH, StripButton, StripChange,
    StripKind, TICK_LENGTH,
};

/// The width the fader takes beside the meter and the ticks (gpui-component's track is 24).
const FADER_WIDTH: f32 = 24.0;
/// The microphone strip's key in element ids; it cannot be selected.
const MIC_STRIP: &str = "@microphone";
/// The panel's index among the items [`MixerSection::page_scroll`] scrolls.
const PANEL_ITEM: usize = 1;
/// The drag group of the app strips.
const STRIPS_GROUP: &str = "mixer-strips";
/// How much a dragged strip is dimmed.
const DRAGGED_OPACITY: f32 = 0.35;

/// The page's way to a newly selected strip's panel.
#[derive(Debug, Clone, Copy)]
pub(super) enum PanelScroll {
    /// A strip was selected; its panel is not drawn yet.
    Waiting,
    /// The panel is laid out in this frame; the next one knows where it is.
    Measuring,
    /// Under way: the page follows the glide each frame until it is done.
    Gliding(Glide),
}

/// What a strip's fader column shows.
struct Fader {
    id: SharedString,
    slider: Option<Entity<SliderState>>,
    /// The slider's name for a screen reader.
    name: String,
    disabled: bool,
    boosted: bool,
    /// The level (0–1) beside it; `None` leaves the meter's column empty.
    level: Option<f32>,
    /// The ticks' shares of the track from the bottom, and which one is bold.
    ticks: Vec<(f32, bool)>,
    tooltip: SharedString,
}

impl MixerSection {
    /// Makes `change` to the strip selection unless [`logic::strip_change_allowed`] refuses it
    /// while a pointer is held on a mixer control or one of its sliders is dragged.
    pub(super) fn change_strip(&mut self, change: StripChange, cx: &mut Context<Self>) {
        let held =
            self.pressed || self.eq_dragging.is_some() || self.app_balance_dragging.is_some();
        if !logic::strip_change_allowed(held, &change) {
            return;
        }
        match change {
            StripChange::Step(delta) => self.move_strip_selection(delta, cx),
            StripChange::Toggle(key) => self.toggle_strip(&key, cx),
            StripChange::Move(delta) => self.move_selected_row(delta, cx),
        }
    }

    /// Moves the strip selection `delta` strips along (the ends do not wrap), scrolls sideways
    /// to it and, when the setting asks, down to its panel; with no strip to select, the stored
    /// selection stays.
    fn move_strip_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let keys =
            logic::selectable_strips(model.master_rows(true).speakers, &self.order, &model.apps);
        let Some(next) = move_selection(&keys, model.shown_strip(&self.order).as_deref(), delta)
        else {
            return;
        };
        if let Some(index) = self.order.iter().position(|key| *key == next) {
            self.strips_scroll.scroll_to_item(index);
        }
        self.model
            .update(cx, |model, cx| model.select_strip(Some(next), cx));
        self.scroll_to_panel(cx);
    }

    /// Selects strip `key`, or clears it when it is the selected one; a new selection may bring
    /// its panel into view ([`Self::scroll_to_panel`]).
    fn toggle_strip(&mut self, key: &str, cx: &mut Context<Self>) {
        self.model
            .update(cx, |model, cx| model.toggle_strip(key, cx));
        self.scroll_to_panel(cx);
    }

    /// Glides the page to the panel once laid out, when [`logic::scrolls_to_panel`] says so; a
    /// glide under way starts again from where it is.
    fn scroll_to_panel(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let shown = model.shown_strip(&self.order).is_some();
        self.panel_scroll = logic::scrolls_to_panel(model.strip_scroll_to_panel, shown)
            .then_some(PanelScroll::Waiting);
        cx.notify();
    }

    /// One frame of the strips' own motion: the page's glide to the panel and the sideways
    /// scroll under a strip dragged near an end. Call while drawing the strips.
    pub(super) fn step_strip_scrolls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        match self.panel_scroll {
            Some(PanelScroll::Waiting) => {
                self.panel_scroll = Some(PanelScroll::Measuring);
                window.request_animation_frame();
            }
            Some(PanelScroll::Measuring) => {
                self.panel_scroll = self.panel_glide(now).map(PanelScroll::Gliding);
                window.request_animation_frame();
            }
            Some(PanelScroll::Gliding(glide)) => {
                let max = f32::from(self.page_scroll.max_offset().y);
                self.set_page_scrolled(glide.at(now).clamp(0.0, max.max(0.0)));
                if glide.done(now) {
                    self.panel_scroll = None;
                } else {
                    window.request_animation_frame();
                }
            }
            None => {}
        }
        if !cx.has_active_drag() {
            self.strip_drag = None;
        }
        let speed = self.strip_drag.as_ref().map_or(0.0, |(_, speed)| *speed);
        if speed != 0.0 {
            let offset = self.strips_scroll.offset();
            let max = f32::from(self.strips_scroll.max_offset().x);
            let before = -f32::from(offset.x);
            let scrolled = logic::edge_scrolled(before, speed, max);
            if scrolled != before {
                self.strips_scroll
                    .set_offset(point(px(-scrolled), offset.y));
                window.request_animation_frame();
            }
        }
    }

    /// The glide from the page's place to the panel laid out in the last frame; `None` when it
    /// is already there, it is not laid out, or the system asks to reduce motion (then it jumps).
    fn panel_glide(&self, now: Instant) -> Option<Glide> {
        let panel = self.page_scroll.bounds_for_item(PANEL_ITEM)?;
        let view = self.page_scroll.bounds();
        let scrolled = -f32::from(self.page_scroll.offset().y);
        let to = logic::panel_scroll_target(
            scrolled,
            f32::from(panel.top() - view.top()),
            f32::from(panel.size.height),
            f32::from(view.size.height),
            f32::from(self.page_scroll.max_offset().y),
        );
        if (to - scrolled).abs() < 0.5 {
            return None;
        }
        if toolcrab_platform::reduce_motion() {
            self.set_page_scrolled(to);
            return None;
        }
        Some(Glide {
            from: scrolled,
            to,
            start: now,
        })
    }

    /// Scrolls the page `scrolled` points down.
    fn set_page_scrolled(&self, scrolled: f32) {
        let offset = self.page_scroll.offset();
        self.page_scroll.set_offset(point(offset.x, px(-scrolled)));
    }

    /// Notes the strip being dragged and how fast the strips scroll under the pointer.
    fn on_strip_drag_move(
        &mut self,
        event: &DragMoveEvent<Dragged>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dragged = event.drag(cx);
        if dragged.group != STRIPS_GROUP {
            return;
        }
        let (bounds, position) = (event.bounds, event.event.position);
        let within = position.y >= bounds.top() && position.y <= bounds.bottom();
        let speed = if within {
            logic::drag_edge_speed(
                f32::from(position.x - bounds.left()),
                f32::from(bounds.size.width),
            )
        } else {
            0.0
        };
        let next = Some((dragged.id.to_string(), speed));
        if self.strip_drag != next {
            self.strip_drag = next;
            cx.notify();
        }
    }

    /// Esc while a strip is dragged drops nothing.
    pub(super) fn cancel_strip_drag(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && self.strip_drag.is_some() {
            cx.stop_active_drag(window);
            self.strip_drag = None;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// The speakers' volume moved by `delta` points (a key press), within 0–100 %.
    pub(super) fn step_speakers(&mut self, delta: i32, cx: &mut Context<Self>) {
        let handle = self.model.read(cx).handle.clone();
        let Some(volume) = handle.device_volume(AudioSide::Output) else {
            return;
        };
        let percent = step(device_percent(volume), delta, 100);
        if let Err(error) = handle.set_device_volume(AudioSide::Output, f32::from(percent) / 100.0)
        {
            log::error!("{error}");
        }
        self.model.update(cx, |model, cx| model.refresh(cx));
    }

    /// The strips: the device strips `rows` asks for, a line, and the apps' strips (or the
    /// empty-state text) in the scrolling rest.
    ///
    /// Decision record: `docs/adr/0031-audio-gpui-workarounds.md`.
    pub(super) fn render_strips(
        &self,
        apps: &[AudioApp],
        rows: MasterRows,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let selected = self.model.read(cx).shown_strip(&self.order);
        let selected = selected.as_deref();
        let speakers = rows
            .speakers
            .then(|| self.device_strip(AudioSide::Output, rows, selected, cx));
        let mic = rows
            .mic
            .then(|| self.device_strip(AudioSide::Input, rows, selected, cx));
        let line = (rows.speakers || rows.mic).then(|| {
            div()
                .w(px(tokens::DIVIDER))
                .h_full()
                .flex_none()
                .bg(theme.border)
        });
        let order = self.sortable(STRIPS_GROUP, gpui::Axis::Horizontal);
        let app_strips: Vec<_> = self
            .order
            .iter()
            .filter_map(|key| apps.iter().find(|app| row_key(app) == *key))
            .map(|app| self.app_strip(app, selected, &order, cx))
            .collect();
        let apps_area = if app_strips.is_empty() {
            empty_state(cx)
                .flex_1()
                .min_w_0()
                .h_full()
                .into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(
                    div()
                        .id("mixer-strips")
                        .size_full()
                        .flex()
                        .flex_row()
                        .gap(px(STRIP_GAP))
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&self.strips_scroll)
                        .on_drag_move(cx.listener(Self::on_strip_drag_move))
                        .children(app_strips),
                )
                .into_any_element()
        };
        h_flex()
            .h(px(STRIP_HEIGHT))
            .flex_none()
            .gap(px(STRIP_GAP))
            .children(speakers)
            .children(mic)
            .children(line)
            .child(apps_area)
            .into_any_element()
    }

    /// The panel under the strips for the selected strip (`None` without one shown): a top line,
    /// then the lines of [`logic::strip_panel`], each as high as [`logic::panel_line_height`]
    /// (an equalizer with a line at its end is [`AudioModel::state_space`] higher).
    pub(super) fn render_strip_panel(
        &self,
        apps: &[AudioApp],
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let model = self.model.read(cx);
        let key = model.shown_strip(&self.order)?;
        let lines =
            logic::strip_panel(model.panel_subject(&self.order), model.presets.list().len());
        let app = apps
            .iter()
            .find(|app| is_listed(app) && row_key(app) == key);
        let width = logic::panel_content_width(self.width.get());
        let children: Vec<_> = lines
            .into_iter()
            .filter_map(|line| self.panel_line(line, &key, app, width, cx))
            .collect();
        let owner = app.map_or_else(|| t!("audio.master.speakers"), logic::spoken_name);
        Some(
            owner_group(div().id("strip-panel"), owner)
                .flex_none()
                .w_full()
                .pt(px(PANEL_GAP))
                .border_t(px(tokens::DIVIDER))
                .border_color(cx.theme().border)
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(PANEL_MAX_WIDTH))
                        .gap(px(PANEL_GAP))
                        .children(children),
                )
                .into_any_element(),
        )
    }

    /// One line of the panel of strip `key` (`app` for an app's strip) whose content is `width`
    /// points wide.
    fn panel_line(
        &self,
        line: PanelLine,
        key: &str,
        app: Option<&AudioApp>,
        width: f32,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let row = || {
            h_flex()
                .h(px(logic::panel_line_height(line, width)))
                .flex_none()
                .w_full()
                .min_w_0()
                .gap_1()
                .items_center()
        };
        let entity = cx.entity();
        let element = match line {
            PanelLine::Title => {
                let (icon, name) = match app {
                    Some(app) => (self.app_icon(app, cx), app.name.clone()),
                    None => (
                        Some(
                            gpui_component::Icon::from(Lucide::Volume2)
                                .flex_none()
                                .into_any_element(),
                        ),
                        t!("audio.master.speakers"),
                    ),
                };
                row()
                    .px_1()
                    .text_size(px(tokens::TEXT_BODY))
                    .children(icon)
                    .child(div().min_w_0().truncate().child(name))
                    .into_any_element()
            }
            PanelLine::AppButtons { playback, output } => {
                let app = app?;
                let reset_app = app.clone();
                let reset = Button::new("strip-panel-reset")
                    .debug_selector(|| "strip-panel-reset".into())
                    .label(t!("audio.row.reset"))
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .disabled(!(app.controllable && shows_reset(app)))
                    .on_first_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| this.reset(&reset_app, cx));
                    });
                row()
                    .child(reset)
                    .children(playback.then(|| self.playback_button(app, cx)).flatten())
                    .children(output.then(|| self.app_device_button(app, cx)))
                    .into_any_element()
            }
            PanelLine::OutputPicker => row()
                .child(picker_cell(output_picker(
                    &self.model,
                    "strip-panel-output",
                    true,
                    cx,
                )))
                .into_any_element(),
            PanelLine::Balance => match app {
                Some(app) => tracking_press(
                    balance_row(
                        "strip-panel-app-balance",
                        logic::app_balance_name(app),
                        &self.app_balance_slider,
                        app.balance,
                        move |cx| entity.update(cx, |this, cx| this.set_app_balance(0, cx)),
                        cx,
                    ),
                    cx,
                )
                .into_any_element(),
                None => balance_row(
                    "strip-panel-balance",
                    logic::device_balance_name(),
                    &self.balance_slider,
                    self.model.read(cx).output_balance.unwrap_or(0),
                    move |cx| entity.update(cx, |this, cx| this.set_balance(0, cx)),
                    cx,
                )
                .into_any_element(),
            },
            PanelLine::MasterOff => self
                .render_processing_line(processing::Line::MasterOff, cx)
                .px_1()
                .into_any_element(),
            PanelLine::Equalizer(..) => self
                .render_equalizer(&EqTarget::of_strip(key), width, cx)?
                .into_any_element(),
        };
        Some(element)
    }

    /// An app's strip; `selected` is the selected strip's key. Its name line drags it along
    /// `order`, and while a strip is dragged its halves are drop zones.
    fn app_strip(
        &self,
        app: &AudioApp,
        selected: Option<&str>,
        order: &sortable::Sortable,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let key = row_key(app);
        let id = SharedString::from(key.clone());
        let dragged = self
            .strip_drag
            .as_ref()
            .is_some_and(|(dragged, _)| *dragged == key);
        let is_selected = selected == Some(key.as_str());
        let controllable = app.controllable;
        let boost_lost = logic::boost_lost(app);
        let icon = self.app_icon(app, cx);
        let reason = logic::reason_label(app).map(SharedString::from);
        let tooltip = match reason.filter(|_| !controllable || app.boost_problem.is_some()) {
            Some(reason) => reason,
            None => SharedString::from(t!("audio.strip.fader")),
        };
        let max = self.model.read(cx).handle.max_volume();
        let fader = Fader {
            id: SharedString::from(format!("fader-{key}")),
            slider: self.sliders.get(&key).map(|slider| slider.state.clone()),
            name: logic::app_volume_name(app),
            disabled: !controllable,
            boosted: shows_boost(app),
            level: Some(self.levels.get(&key).copied().unwrap_or(0.0)),
            ticks: logic::fader_ticks(max),
            tooltip,
        };
        let value = self
            .strip_value(
                percent_text(app.volume),
                Some(logic::db_note(app.volume)),
                cx,
            )
            .text_color(if shows_boost(app) {
                cx.theme().warning
            } else {
                cx.theme().muted_foreground
            })
            .when(boost_lost, |this| this.line_through());
        let buttons = logic::strip_buttons(StripKind::App { controllable })
            .iter()
            .filter_map(|button| match button {
                StripButton::Mute => Some(self.mute_button(app, cx).into_any_element()),
                StripButton::Select => {
                    let changes = logic::app_panel_changes(
                        app,
                        self.app_processed(app, cx),
                        &self.model.read(cx).presets,
                    );
                    let button = self.select_button(&key, is_selected, &changes, cx);
                    Some(button.into_any_element())
                }
                StripButton::Listen => None,
            });
        let tip = SharedString::from(sortable::with_drag_hint(&app.name));
        let name = self.strip_name(&key, icon, app.name.clone(), tip, controllable, cx);
        let focus = self.focus.clone();
        let name = order
            .handle(&id, app.name.clone(), name)
            // The keys go to the mixer, so Esc can cancel the drag this press may start.
            .on_each_press(Some(MouseButton::Left), move |_, window, cx| {
                window.focus(&focus, cx)
            });
        self.strip_frame(&key, logic::spoken_name(app), is_selected, cx)
            .relative()
            .when(!controllable, |this| this.opacity(0.5))
            .when(dragged, |this| this.opacity(DRAGGED_OPACITY))
            .child(name)
            .child(
                self.fader_column(fader, cx)
                    .children(self.problem_mark(&key, app, cx).map(corner_mark)),
            )
            .child(value)
            .child(button_line(buttons))
            .children(order.drop_zones(&id, cx))
            .into_any_element()
    }

    /// The speakers' strip (selectable) or the microphone's (listening in the select button's place);
    /// `selected` is the selected strip's key.
    ///
    /// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
    fn device_strip(
        &self,
        side: AudioSide,
        rows: MasterRows,
        selected: Option<&str>,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let handle = self.model.read(cx).handle.clone();
        let (key, shows_meter) = match side {
            AudioSide::Output => (SPEAKERS_STRIP, rows.speakers_meter),
            AudioSide::Input => (MIC_STRIP, rows.mic_meter),
        };
        let is_selected = side == AudioSide::Output && selected == Some(key);
        let (mute, label) = self.master_mute(side, &format!("strip{key}"), cx);
        let mut mute = Some(mute);
        let kind = match side {
            AudioSide::Output => StripKind::Speakers,
            AudioSide::Input => StripKind::Mic {
                listen: rows.listen_button,
            },
        };
        let volume = handle.device_volume(side);
        let fader = Fader {
            id: SharedString::from(format!("fader{key}")),
            slider: Some(self.master.state(side).clone()),
            name: logic::device_volume_name(side),
            disabled: volume.is_none(),
            boosted: false,
            level: shows_meter.then(|| self.device_levels.get(&side).copied().unwrap_or(0.0)),
            ticks: Vec::new(),
            tooltip: SharedString::from(label.clone()),
        };
        let percent = volume.map(device_percent);
        let db = percent
            .and_then(|percent| logic::device_db_note(percent, handle.device_volume_db(side)));
        let value = self
            .strip_value(percent.map_or_else(String::new, percent_text), db, cx)
            .text_color(cx.theme().muted_foreground);
        let listening = handle.mic_listening();
        let buttons = logic::strip_buttons(kind)
            .iter()
            .filter_map(|button| match button {
                StripButton::Mute => mute.take().map(IntoElement::into_any_element),
                StripButton::Select => {
                    let model = self.model.read(cx);
                    let changes = logic::speakers_panel_changes(
                        model.output_balance,
                        model.master_equalizer.choice,
                        self.processed(processing::Subject::Master, cx),
                        &model.presets,
                    );
                    let button = self.select_button(key, is_selected, &changes, cx);
                    Some(button.into_any_element())
                }
                StripButton::Listen => Some(
                    self.listen_button(cx)
                        .selected(false)
                        .when(listening, |this| this.success())
                        .into_any_element(),
                ),
            })
            .collect::<Vec<_>>();
        self.strip_frame(key, label.clone(), is_selected, cx)
            .child(self.strip_name(
                key,
                None,
                label.clone(),
                SharedString::from(label),
                side == AudioSide::Output,
                cx,
            ))
            .child(self.fader_column(fader, cx))
            .child(value)
            .child(button_line(buttons))
            .into_any_element()
    }

    /// A strip's frame: thicker and green while `selected`. A click in it gives the mixer the
    /// keys; the pointer held on it keeps the strips in place. `owner` tells a screen reader
    /// whose the controls inside are.
    fn strip_frame(
        &self,
        key: &str,
        owner: String,
        selected: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme();
        let frame = if selected { STRIP_FRAME } else { 1.0 };
        let entity = cx.entity();
        let id = format!("strip-{key}");
        let frame_element = div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id);
        let group = pressable_owner_group(frame_element, owner, move |window, cx| {
            entity.update(cx, |this, cx| window.focus(&this.focus, cx));
        });
        tracking_press(group, cx)
            .w(px(STRIP_WIDTH))
            .h(px(STRIP_HEIGHT))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(STRIP_GAP))
            .p(px(STRIP_PADDING + STRIP_FRAME - frame))
            .border(px(frame))
            .border_color(if selected {
                theme.success
            } else {
                theme.border
            })
            .rounded(px(tokens::RADIUS_CONTROL))
    }

    /// The name line: the icon and the name cut with an ellipsis, `tip` (the whole name) in its
    /// tooltip; a click on it selects the strip (clears it when selected) where `selectable`.
    fn strip_name(
        &self,
        key: &str,
        icon: Option<gpui::AnyElement>,
        name: String,
        tip: SharedString,
        selectable: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let entity = cx.entity();
        let toggle_key = key.to_string();
        h_flex()
            .id(SharedString::from(format!("strip-name-{key}")))
            .debug_selector(|| format!("strip-name-{key}"))
            .h(px(tokens::ICON_BUTTON))
            .flex_none()
            .w_full()
            .min_w_0()
            .gap_1()
            .items_center()
            .justify_center()
            .text_size(px(tokens::TEXT_SMALL))
            .children(icon)
            .child(div().min_w_0().truncate().child(name))
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(tip.clone())).build(window, cx)
            })
            .when(selectable, |this| {
                this.cursor_pointer().on_first_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        this.change_strip(StripChange::Toggle(toggle_key.clone()), cx)
                    });
                })
            })
    }

    /// The meter, the vertical fader and the ticks, side by side and as high as the fader.
    fn fader_column(&self, fader: Fader, cx: &Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let meter = div()
            .relative()
            .w(px(STRIP_METER_WIDTH))
            .h_full()
            .flex_none()
            .when_some(fader.level, |this, level| {
                let level = if level.is_nan() {
                    0.0
                } else {
                    level.clamp(0.0, 1.0)
                };
                let lit = level >= LEVEL_SHOWN;
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(FADER_THUMB_ROOM))
                        .h(px(FADER_TRACK_HEIGHT))
                        .rounded(px(1.0))
                        .bg(theme.muted_foreground.opacity(0.2))
                        .when(lit, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .h(px(FADER_TRACK_HEIGHT * level))
                                    .rounded(px(1.0))
                                    .bg(theme.success),
                            )
                        }),
                )
            });
        let tooltip = fader.tooltip;
        let slider = div()
            .debug_selector(|| fader.id.replacen("fader", "mixer-control", 1))
            .id(fader.id.clone())
            .w(px(FADER_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when_some(fader.slider, |this, state| {
                this.child(
                    named_slider(&state, fader.name)
                        .vertical()
                        .h(px(FADER_TRACK_HEIGHT))
                        .disabled(fader.disabled)
                        .when(fader.boosted, |this| this.bg(theme.warning)),
                )
            })
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(tooltip.clone())).build(window, cx)
            });
        let ticks = div()
            .relative()
            .w(px(BOLD_TICK_LENGTH))
            .h_full()
            .flex_none()
            .children(fader.ticks.into_iter().map(|(share, bold)| {
                let thickness = if bold { 2.0 } else { 1.0 };
                div()
                    .absolute()
                    .left_0()
                    .top(px(
                        FADER_THUMB_ROOM + (1.0 - share) * FADER_TRACK_HEIGHT - thickness / 2.0
                    ))
                    .w(px(if bold { BOLD_TICK_LENGTH } else { TICK_LENGTH }))
                    .h(px(thickness))
                    .bg(if bold {
                        theme.foreground
                    } else {
                        theme.muted_foreground.opacity(0.7)
                    })
            }));
        h_flex()
            .relative()
            .h(px(FADER_HEIGHT))
            .flex_none()
            .w_full()
            .justify_center()
            .gap_1()
            .child(meter)
            .child(slider)
            .child(ticks)
    }

    /// The value under the fader: `percent`, then `db` (an empty line without it).
    fn strip_value(&self, percent: String, db: Option<String>, cx: &Context<Self>) -> gpui::Div {
        let line = || {
            div()
                .h(px(STRIP_VALUE_LINE))
                .line_height(px(STRIP_VALUE_LINE))
                .whitespace_nowrap()
        };
        v_flex()
            .h(px(2.0 * STRIP_VALUE_LINE))
            .flex_none()
            .w_full()
            .items_center()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(tokens::TEXT_SMALL))
            .child(line().child(percent))
            .child(line().children(db))
    }

    /// The select button of strip `key`: green while `selected`; a click selects it or clears
    /// the selection. A bar under it, and a line in its words for each, while the panel it opens
    /// has `changes` of the strip's sound.
    fn select_button(
        &self,
        key: &str,
        selected: bool,
        changes: &[String],
        cx: &Context<Self>,
    ) -> gpui::Div {
        let entity = cx.entity();
        let toggle_key = key.to_string();
        let button = changing_button(
            format!("strip-select-{key}"),
            Lucide::SlidersVertical,
            logic::strip_select_tooltip(selected, changes),
        )
        .when(selected, |this| this.success())
        .on_first_click(move |_, _, cx| {
            entity.update(cx, |this, cx| {
                this.change_strip(StripChange::Toggle(toggle_key.clone()), cx)
            });
        });
        with_changed_bar(
            button,
            format!("changed-panel-{key}"),
            !changes.is_empty(),
            cx,
        )
    }
}

/// `mark` in the fader column's top right corner, moving nothing; raised into the gap under the
/// name, clear of the highest tick.
fn corner_mark(mark: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    mark.absolute().top(px(-STRIP_GAP)).right_0()
}

fn button_line(buttons: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
    h_flex()
        .h(px(tokens::ICON_BUTTON))
        .flex_none()
        .w_full()
        .justify_center()
        .gap(px(STRIP_GAP))
        .children(buttons)
}
