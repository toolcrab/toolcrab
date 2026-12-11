//! The player: a bar in the one panel place (`toolcrab_ui::panel`) from the moment a reading is
//! accepted until it ends, with the language and the text of the unit read, a line of the place
//! in the text (a click goes to the unit under it) with its counter, and the buttons Previous,
//! Repeat, Speed (a menu of the speeds), then Pause / Resume and Stop at the right edge.
//! Its text stays in the UI: the bar has no title and nothing of it reaches a command, a log or
//! the status.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{App, Context, Entity, FontFeatures, Global, Role, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::progress::Progress;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::panel::{Firmness, Occupant, PanelWindow, Wanted};
use toolcrab_ui::seek::SeekTrack;
use toolcrab_ui::{host, key};

use super::{
    PlaceModel, ReadAloudModel, SPEEDS, read_aloud_settings, shown_speed, speed_label, widest_text,
};
use crate::service::{ReadPlace, Status};
use crate::{PAUSE, PREVIOUS, REPEAT, RESUME, SEEK, STOP};

/// The bar's size in points.
const SIZE: (f64, f64) = (640.0, 194.0);
/// What the window grows by upward while the speed menu is open, in points: room for its items.
const MENU_ROOM: f64 = 280.0;
/// The most characters of a unit laid out; two lines hold far fewer.
const MAX_CHARS: usize = 400;
const TEXT_SIZE: f32 = 20.0;
const LINE_HEIGHT: f32 = 26.0;
/// The height of the place line's click target, in points.
const TRACK_HEIGHT: f32 = 32.0;
/// The height of the place line's visible line, in points.
const TRACK_LINE: f32 = 8.0;
/// The narrowest segment of the place line; with more units it is one continuous line.
const MIN_SEGMENT: f32 = 16.0;
/// How firmly the bar claims the one panel place while a reading runs: over a review, under a
/// dictation at work.
pub(crate) const FIRMNESS: Firmness = Firmness::Holds;

/// What the bar shows; it is up only while there is one (`bar`).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct Bar {
    /// The code of the language of the unit read; `None` before the text is prepared.
    pub language: Option<&'static str>,
    pub line: Line,
    /// The place in the text; `None` before the text is prepared.
    pub at: Option<At>,
    pub paused: bool,
}

/// The place in the text: unit `unit` (from 0) of `units`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct At {
    pub unit: usize,
    pub units: usize,
}

impl At {
    /// The share of the line filled, 0 to 1: the units before the current one and the current one.
    fn filled(self) -> f32 {
        if self.units == 0 {
            return 0.0;
        }
        (self.unit + 1).min(self.units) as f32 / self.units as f32
    }

    /// The counter beside the line, from 1 for the eye: `3 / 9`.
    fn counter(self) -> String {
        format!("{} / {}", (self.unit + 1).min(self.units), self.units)
    }

    /// The unit under `x` points from the left of a line `width` wide, clamped to the units;
    /// `None` without units or width.
    fn unit_at(self, x: f32, width: f32) -> Option<usize> {
        if self.units == 0 || width.is_nan() || width <= 0.0 || x.is_nan() {
            return None;
        }
        let unit = (f64::from(x) * self.units as f64 / f64::from(width)).floor();
        Some((unit.max(0.0) as usize).min(self.units - 1))
    }

    /// Whether a line `width` wide shows one segment per unit, each at least `MIN_SEGMENT`; not
    /// before the line is laid out (`width` 0).
    fn segmented(self, width: f32) -> bool {
        self.units > 0 && width / self.units as f32 >= MIN_SEGMENT
    }
}

#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) enum Line {
    /// Nothing heard yet: the reading is accepted, or a seek waits for its unit's sound.
    Preparing,
    /// The unit read, on one line of words (`shown_text`).
    Text(String),
}

/// The bar while the service last said `status` and the reading is at `place`; `None` while no
/// reading runs.
pub(crate) fn bar(status: Option<&Status>, place: Option<&ReadPlace>) -> Option<Bar> {
    let status = status.filter(|status| status.reading)?;
    Some(match place {
        Some(place) => Bar {
            language: Some(place.language),
            // Paused, no sound is awaited: the unit it will resume at is shown.
            line: if place.heard || status.paused {
                Line::Text(shown_text(&place.text))
            } else {
                Line::Preparing
            },
            at: Some(At {
                unit: place.unit,
                units: place.units,
            }),
            paused: status.paused,
        },
        None => Bar {
            language: None,
            line: Line::Preparing,
            at: None,
            paused: status.paused,
        },
    })
}

/// `text` with its runs of white space as single spaces, cut after `MAX_CHARS` with an ellipsis;
/// the view clamps it to two lines.
fn shown_text(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.char_indices().nth(MAX_CHARS) {
        Some((cut, _)) => format!("{}…", &words[..cut]),
        None => words,
    }
}

/// A button of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Previous,
    Repeat,
    Speed,
    Pause,
    Stop,
}

impl Control {
    /// From the left edge; the last `FIXED` sit at the right edge, as in the dictation panel.
    pub(crate) const ALL: [Control; 5] = [
        Control::Previous,
        Control::Repeat,
        Control::Speed,
        Control::Pause,
        Control::Stop,
    ];
    /// The buttons at the right edge, always there.
    pub(crate) const FIXED: usize = 2;
}

/// What a click does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Click {
    /// Runs this command, as the user.
    Run(&'static str),
    /// Stores this speed in percent as `read_aloud.speed_percent` (an item of the speed menu).
    Speed(i64),
    /// Goes to the start of this unit, from 0, as the user (a click on the place line).
    Seek(usize),
}

/// The click on `control` while the reading is `paused` or not; `None` for Speed, which opens
/// its menu.
pub(crate) fn click(control: Control, paused: bool) -> Option<Click> {
    Some(match control {
        Control::Stop => Click::Run(STOP),
        Control::Pause if paused => Click::Run(RESUME),
        Control::Pause => Click::Run(PAUSE),
        Control::Previous => Click::Run(PREVIOUS),
        Control::Repeat => Click::Run(REPEAT),
        Control::Speed => return None,
    })
}

/// `control`'s label in `locale` while the reading is `paused` or not, at `speed` percent.
pub(crate) fn label(control: Control, paused: bool, speed: i64, locale: &str) -> String {
    let text = |key: &str| toolcrab_ui::i18n::text_in(locale, key, &[]);
    match control {
        Control::Stop => text(key!("read_aloud.player.stop")),
        Control::Pause if paused => text(key!("read_aloud.player.resume")),
        Control::Pause => text(key!("read_aloud.player.pause")),
        Control::Previous => text(key!("read_aloud.player.previous")),
        Control::Repeat => text(key!("read_aloud.player.repeat")),
        Control::Speed => toolcrab_ui::i18n::text_in(
            locale,
            key!("read_aloud.player.speed"),
            &[("speed", &speed_label(speed))],
        ),
    }
}

fn run(click: Click, cx: &mut App) {
    match click {
        Click::Run(name) => {
            host::dispatch(Command::new(name, json!({})), cx);
        }
        Click::Speed(percent) => host::store("read_aloud.speed_percent", json!(percent), cx),
        Click::Seek(unit) => {
            host::dispatch(Command::new(SEEK, json!({ "unit": unit })), cx);
        }
    }
}

/// The bar's window and view while the app runs.
struct Player {
    model: Entity<ReadAloudModel>,
    place: Entity<PlaceModel>,
    view: Entity<PlayerView>,
    /// The window is sized for the speed menu open (`true`) or the bar alone.
    window: PanelWindow<bool>,
    menu_open: bool,
}

impl Global for Player {}

/// Shows the bar while `model` says a reading runs, for the rest of the app's life. Call once,
/// only where overlay windows can show.
pub(crate) fn install(model: Entity<ReadAloudModel>, cx: &mut App) {
    let place_model = model.read(cx).place.clone();
    let view = cx.new(|cx| PlayerView::new(model.clone(), place_model.clone(), cx));
    cx.set_global(Player {
        model: model.clone(),
        place: place_model.clone(),
        view,
        window: PanelWindow::default(),
        menu_open: false,
    });
    toolcrab_ui::panel::on_turn(Occupant::Player, place, cx);
    toolcrab_ui::panel::on_ask_back(Occupant::Player, |cx| run(Click::Run(STOP), cx), cx);
    place(cx);
    cx.observe(&model, |_, cx| place(cx)).detach();
    cx.observe(&place_model, |_, cx| place(cx)).detach();
}

fn shown(cx: &App) -> Option<Bar> {
    let player = cx.global::<Player>();
    let status = player.model.read(cx).status.as_ref();
    bar(status, player.place.read(cx).place.as_ref())
}

/// Claims the one panel place while a reading runs and shows the bar while it holds it.
fn place(cx: &mut App) {
    let up = shown(cx).is_some();
    toolcrab_ui::panel::claim(Occupant::Player, up.then_some(FIRMNESS), cx);
    let menu_open = up && cx.global::<Player>().menu_open;
    let wanted = Wanted {
        visible: up && toolcrab_ui::panel::holds(Occupant::Player, cx),
        shape: menu_open,
        size: (SIZE.0, SIZE.1 + if menu_open { MENU_ROOM } else { 0.0 }),
        caret: None,
        caret_pending: false,
    };
    let view = cx.global::<Player>().view.clone().into();
    toolcrab_ui::panel::place(window, wanted, Some(view), "read aloud player", cx);
}

fn window(cx: &mut App) -> &mut PanelWindow<bool> {
    &mut cx.global_mut::<Player>().window
}

/// The width of a large button labelled with the longest of `labels`, in points.
fn button_width(labels: &[String], window: &Window) -> f32 {
    // The large button's padding (12 a side), its border and a little slack.
    widest_text(labels.iter().map(String::as_str), 1.0, window) + 32.0
}

struct PlayerView {
    model: Entity<ReadAloudModel>,
    place: Entity<PlaceModel>,
    /// The place line, a click on which goes to the unit under it.
    track: SeekTrack,
}

impl PlayerView {
    fn new(
        model: Entity<ReadAloudModel>,
        place: Entity<PlaceModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        cx.observe(&place, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            place,
            track: SeekTrack::default(),
        }
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.model.read(cx).status.as_ref();
        let Some(bar) = bar(status, self.place.read(cx).place.as_ref()) else {
            return div();
        };
        let locale = toolcrab_ui::i18n::locale();
        let speed = shown_speed(&read_aloud_settings(cx));
        let pause_width = button_width(
            &[true, false].map(|paused| label(Control::Pause, paused, speed, &locale)),
            window,
        );
        let theme = cx.theme();
        let tag = |text: SharedString| {
            div()
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .child(text)
        };
        let line = match &bar.line {
            Line::Preparing => {
                toolcrab_ui::i18n::text_in(&locale, key!("read_aloud.player.preparing"), &[])
            }
            Line::Text(text) => text.clone(),
        };
        let preparing = bar.line == Line::Preparing && !bar.paused;
        let top = h_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .items_start()
            .children(bar.language.map(|code| {
                tag(toolcrab_ui::i18n::speech_language_name(code)
                    .to_string()
                    .into())
            }))
            .when(preparing, |row| {
                row.child(
                    h_flex()
                        .flex_none()
                        .h(px(LINE_HEIGHT))
                        .child(Spinner::new().color(theme.muted_foreground)),
                )
            })
            .child(
                div()
                    .id("read-aloud-player-line")
                    .when(preparing, |text| {
                        text.role(Role::Status).aria_label(line.clone())
                    })
                    .flex_1()
                    .min_w_0()
                    .text_size(px(TEXT_SIZE))
                    .line_height(px(LINE_HEIGHT))
                    .when(bar.paused, |text| text.text_color(theme.muted_foreground))
                    .text_ellipsis()
                    .line_clamp(2)
                    .child(line),
            )
            .when(bar.paused, |row| {
                row.child(tag(toolcrab_ui::i18n::text_in(
                    &locale,
                    key!("read_aloud.player.paused"),
                    &[],
                )
                .into()))
            });
        let filled = theme.progress_bar;
        // As `Progress` rounds its line: a pill, square when the theme has no radius.
        let radius = if theme.radius == px(0.) {
            px(0.)
        } else {
            px(TRACK_LINE / 2.0)
        };
        let at = bar.at;
        let width = self.track.width();
        let track = self
            .track
            .element(
                "read-aloud-player-place",
                at.is_some(),
                move |x, width, _, cx| {
                    if let Some(unit) = at.and_then(|at| at.unit_at(x, width)) {
                        run(Click::Seek(unit), cx);
                    }
                },
            )
            .flex_1()
            .min_w_0()
            .h(px(TRACK_HEIGHT))
            .when_some(at, |track, at| track.aria_label(at.counter()))
            .map(|track| match at {
                Some(at) if at.segmented(width) => {
                    track.children((0..at.units).map(|unit| {
                        // Slots fill the width evenly, so a click maps to the slot it hits.
                        div().flex_1().px(px(1.5)).child(
                            div()
                                .h(px(TRACK_LINE))
                                .rounded(radius)
                                .bg(if unit <= at.unit {
                                    filled
                                } else {
                                    filled.opacity(0.2)
                                }),
                        )
                    }))
                }
                _ => track.child(
                    Progress::new("read-aloud-player-progress")
                        .value(at.map_or(0.0, |at| at.filled() * 100.0)),
                ),
            });
        let counter = at.map(|at| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_sm()
                .text_color(theme.muted_foreground)
                .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                .child(at.counter())
        });
        let place_row = h_flex()
            .w_full()
            .flex_none()
            .gap_3()
            .child(track)
            .children(counter);
        let first_fixed = Control::ALL.len() - Control::FIXED;
        let buttons = h_flex()
            .w_full()
            .gap_2()
            .children(Control::ALL.iter().enumerate().map(|(at, &control)| {
                let button =
                    Button::new(SharedString::from(format!("read-aloud-player-{control:?}")))
                        .large()
                        .label(label(control, bar.paused, speed, &locale));
                let button = match control {
                    Control::Stop => button.primary(),
                    Control::Pause => button.outline().min_w(px(pause_width)),
                    _ => button.outline(),
                };
                let element = match click(control, bar.paused) {
                    Some(clicked) => button
                        .on_click(move |_, _, cx| run(clicked, cx))
                        .into_any_element(),
                    None => button
                        .dropdown_caret(true)
                        .dropdown_menu_with_anchor(gpui::Anchor::BottomLeft, move |menu, _, _| {
                            let menu = menu.max_h(px(MENU_ROOM as f32)).scrollable(true);
                            SPEEDS.into_iter().fold(menu, |menu, offered| {
                                menu.item(
                                    PopupMenuItem::new(speed_label(offered))
                                        .checked(offered == speed)
                                        .on_click(move |_, _, cx| run(Click::Speed(offered), cx)),
                                )
                            })
                        })
                        .on_open_change(|open, _, cx| {
                            cx.global_mut::<Player>().menu_open = *open;
                            cx.defer(place);
                        })
                        .into_any_element(),
                };
                div()
                    .when(at == first_fixed, |slot| slot.ml_auto())
                    .child(element)
            }));
        let content = v_flex()
            .w_full()
            .h(px(SIZE.1 as f32))
            .flex_none()
            .p_3()
            .gap_3()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .child(top)
            .child(place_row)
            .child(buttons);
        v_flex().size_full().justify_end().child(content)
    }
}

#[cfg(test)]
mod tests;
