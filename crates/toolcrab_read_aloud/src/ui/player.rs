//! The player: a bar in the one panel place (`toolcrab_ui::panel`) from the moment a reading is
//! accepted until it ends, with the language and the text of the unit read and the buttons Stop,
//! Pause / Resume, Previous, Repeat and Speed. Its text stays in this view: the bar has no title
//! and nothing of it reaches a command, a log or the status.

use gpui::prelude::*;
use gpui::{App, Context, Entity, Global, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::panel::{Firmness, Occupant, PanelWindow, Wanted};
use toolcrab_ui::{host, key};

use super::{ReadAloudModel, SPEEDS, read_aloud_settings, shown_speed, speed_label};
use crate::service::{ReadPlace, Status};
use crate::{PAUSE, PREVIOUS, REPEAT, RESUME, STOP};

/// The bar's size in points.
const SIZE: (f64, f64) = (640.0, 150.0);
/// The most characters of a unit laid out; two lines hold far fewer.
const MAX_CHARS: usize = 400;
const TEXT_SIZE: f32 = 20.0;
const LINE_HEIGHT: f32 = 26.0;

/// What the bar shows; it is up only while there is one (`bar`).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct Bar {
    /// The code of the language of the unit read, as its tag; `None` while preparing.
    pub language: Option<&'static str>,
    pub line: Line,
    pub paused: bool,
}

#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) enum Line {
    /// The reading is accepted, its first unit not yet heard.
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
            line: Line::Text(shown_text(&place.text)),
            paused: status.paused,
        },
        None => Bar {
            language: None,
            line: Line::Preparing,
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

/// A button of the bar, from its left edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Stop,
    Pause,
    Previous,
    Repeat,
    Speed,
}

impl Control {
    pub(crate) const ALL: [Control; 5] = [
        Control::Stop,
        Control::Pause,
        Control::Previous,
        Control::Repeat,
        Control::Speed,
    ];
}

/// What a click on a button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Click {
    /// Runs this command, as the user.
    Run(&'static str),
    /// Stores this speed in percent as `read_aloud.speed_percent`.
    Speed(i64),
}

/// The click on `control` while the reading is `paused` or not, at `speed` percent.
pub(crate) fn click(control: Control, paused: bool, speed: i64) -> Click {
    match control {
        Control::Stop => Click::Run(STOP),
        Control::Pause if paused => Click::Run(RESUME),
        Control::Pause => Click::Run(PAUSE),
        Control::Previous => Click::Run(PREVIOUS),
        Control::Repeat => Click::Run(REPEAT),
        Control::Speed => Click::Speed(next_speed(speed)),
    }
}

/// The speed of `SPEEDS` after `speed`, back to the first after the last, so the one button
/// reaches every speed.
pub(crate) fn next_speed(speed: i64) -> i64 {
    SPEEDS
        .into_iter()
        .find(|&offered| offered > speed)
        .unwrap_or(SPEEDS[0])
}

/// `control`'s label in `locale` while the reading is `paused` or not, at `speed` percent.
pub(crate) fn label(control: Control, paused: bool, speed: i64, locale: &str) -> String {
    let text = |key: &str| toolcrab_ui::i18n::text_in(locale, key, &[]);
    match control {
        Control::Stop => text(key!("read_aloud.quick.stop")),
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
    }
}

/// The bar's window and view while the app runs.
struct Player {
    model: Entity<ReadAloudModel>,
    view: Entity<PlayerView>,
    window: PanelWindow<()>,
}

impl Global for Player {}

/// Shows the bar while `model` says a reading runs, for the rest of the app's life. Call once,
/// only where overlay windows can show.
pub(crate) fn install(model: Entity<ReadAloudModel>, cx: &mut App) {
    let view = cx.new(|cx| PlayerView::new(model.clone(), cx));
    cx.set_global(Player {
        model: model.clone(),
        view,
        window: PanelWindow::default(),
    });
    toolcrab_ui::panel::on_turn(Occupant::Player, place, cx);
    place(cx);
    cx.observe(&model, |_, cx| place(cx)).detach();
}

fn shown(cx: &App) -> Option<Bar> {
    let model = cx.global::<Player>().model.read(cx);
    bar(model.status.as_ref(), model.place.as_ref())
}

/// Claims the one panel place while a reading runs and shows the bar while it holds it.
fn place(cx: &mut App) {
    let up = shown(cx).is_some();
    toolcrab_ui::panel::claim(Occupant::Player, up.then_some(Firmness::Holds), cx);
    let wanted = Wanted {
        visible: up && toolcrab_ui::panel::holds(Occupant::Player, cx),
        shape: (),
        size: SIZE,
        caret: None,
        caret_pending: false,
    };
    let view = cx.global::<Player>().view.clone().into();
    toolcrab_ui::panel::place(window, wanted, Some(view), "read aloud player", cx);
}

fn window(cx: &mut App) -> &mut PanelWindow<()> {
    &mut cx.global_mut::<Player>().window
}

struct PlayerView {
    model: Entity<ReadAloudModel>,
}

impl PlayerView {
    fn new(model: Entity<ReadAloudModel>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self { model }
    }
}

impl Render for PlayerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let Some(bar) = bar(model.status.as_ref(), model.place.as_ref()) else {
            return div();
        };
        let locale = toolcrab_ui::i18n::locale();
        let speed = shown_speed(&read_aloud_settings(cx));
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
        let top = h_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .items_start()
            .children(bar.language.map(|code| tag(code.to_uppercase().into())))
            .child(
                div()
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
        let buttons = h_flex()
            .w_full()
            .gap_2()
            .children(Control::ALL.map(|control| {
                let clicked = click(control, bar.paused, speed);
                let button =
                    Button::new(SharedString::from(format!("read-aloud-player-{control:?}")))
                        .large()
                        .label(label(control, bar.paused, speed, &locale))
                        .on_click(move |_, _, cx| run(clicked, cx));
                let button = match control {
                    Control::Pause => button.primary(),
                    _ => button.outline(),
                };
                match control {
                    Control::Speed => div().ml_auto().child(button),
                    _ => div().child(button),
                }
            }));
        v_flex()
            .size_full()
            .p_3()
            .gap_3()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .child(top)
            .child(buttons)
    }
}

#[cfg(test)]
mod tests;
