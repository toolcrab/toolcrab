//! The launcher window: the launcher's section alone, opened and closed by the launcher's hotkey
//! in the centre of the display under the pointer, or of the primary one where
//! `toolcrab_platform::pointer_position` tells none. Its top edge is at the same place for every
//! height, and the height is decided when it opens (`place`): a search shows fewer rows in the
//! same window, and a longer list scrolls.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, FocusHandle, Global, KeyBinding, Subscription, Window, actions, div, px};
use gpui_component::{ActiveTheme, v_flex};
use toolcrab_launcher::ID;
use toolcrab_platform::{Display, LocalRect, ScreenRect, display_under};
use toolcrab_ui::{Presentation, Section, host, opener, tokens};

use crate::panel_closing::{ClosingWatch, PanelRules, keep_search};
use crate::panel_window::{self, OpenPanel};
use crate::{Features, capture, island, popover, theme};

#[cfg(test)]
mod tests;

const WIDTH: f32 = 640.0;
/// The section's width, inside the padding.
pub(crate) const CONTENT_WIDTH: f32 = popover::content_width(WIDTH);
/// Room for a few rows, also when it opens before the apps are listed.
const MIN_HEIGHT: f32 = 400.0;
const MAX_HEIGHT: f32 = 640.0;
/// The least space between the window and the edges of a small display's visible area.
const MARGIN: f32 = 24.0;
/// The share of the free height that stays above the window, less than half.
const ABOVE: f32 = 0.4;

actions!(
    launcher_window,
    [
        /// Close the launcher window.
        CloseLauncherWindow,
    ]
);

pub(crate) const CONTEXT: &str = "LauncherWindow";

/// Registers the window's own key: Esc closes it when the section does not handle Esc first.
pub fn init(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(
        "escape",
        CloseLauncherWindow,
        Some(CONTEXT),
    )]
}

/// The app's launcher window (it may already be closed by losing focus).
struct Opened(Option<OpenPanel<LauncherWindow>>);

impl Global for Opened {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<Opened>()
        .and_then(|opened| opened.0.as_ref())
        .is_some_and(OpenPanel::is_open)
}

/// Closes the window; false when it was not open.
pub fn close(cx: &mut App) -> bool {
    if !cx.has_global::<Opened>() {
        return false;
    }
    let opened = cx.global_mut::<Opened>().0.take();
    opened.is_some_and(|opened| opened.close(cx))
}

/// The launcher's hotkey was pressed: closes the window, or opens it.
pub fn toggle(cx: &mut App) {
    if !close(cx) {
        open(cx);
    }
}

/// Opens the window in place of the popover and the island, unless it is open or the launcher
/// is off.
pub fn open(cx: &mut App) {
    if !host::is_running(cx, ID) {
        return;
    }
    if is_open(cx) {
        let opened = cx.global::<Opened>().0.as_ref();
        if let Some(window) = opened.map(|opened| opened.window) {
            let _ = window.update(cx, |_, window, cx| opener::note_shown(window, cx));
        }
        return;
    }
    popover::close(cx);
    island::collapse(cx);
    let wanted = toolcrab_launcher::ui::contract::centre_height(cx) + 2.0 * tokens::PANEL_PADDING;
    let frame = place(
        toolcrab_platform::pointer_position(),
        &toolcrab_platform::displays(),
        wanted,
    );
    let opened = OpenPanel::open("launcher window", frame, cx, |window, cx| {
        cx.new(|cx| LauncherWindow::new(frame, window, cx))
    });
    match opened {
        Ok(opened) => cx.set_global(Opened(Some(opened))),
        Err(error) => log::error!("cannot open the launcher window: {error:#}"),
    }
}

/// The window's frame (global points) for content that wants a window `wanted` tall: centred
/// across the visible area of the display under `pointer`, else of the first of `displays` (the
/// primary one), with the top edge where the tallest window would have it. Without a display it
/// goes to the global origin.
fn place(pointer: Option<(f64, f64)>, displays: &[Display], wanted: f32) -> ScreenRect {
    let under = |(x, y)| {
        let at = ScreenRect {
            x,
            y,
            width: 0.0,
            height: 0.0,
        };
        display_under(at, displays)
    };
    let Some(display) = pointer.map_or(displays.first(), under) else {
        return ScreenRect {
            x: 0.0,
            y: 0.0,
            width: f64::from(WIDTH),
            height: f64::from(wanted.clamp(MIN_HEIGHT, MAX_HEIGHT)),
        };
    };
    let visible = display.visible_local();
    let within = |most: f32, room: f64| most.min(room as f32 - 2.0 * MARGIN).max(1.0);
    let width = within(WIDTH, visible.width);
    let tallest = within(MAX_HEIGHT, visible.height);
    let free = |room: f64, taken: f32| room - f64::from(taken);
    display.to_global(LocalRect {
        x: (visible.x + free(visible.width, width) / 2.0).round(),
        y: (visible.y + free(visible.height, tallest) * f64::from(ABOVE)).round(),
        width: f64::from(width),
        height: f64::from(wanted.clamp(MIN_HEIGHT.min(tallest), tallest)),
    })
}

struct LauncherWindow {
    /// `None` only when the launcher built none.
    section: Option<Section>,
    focus: FocusHandle,
    capture: capture::Flag,
    _closing: ClosingWatch,
    _appearance: Subscription,
    /// Closes the window when the launcher is turned off.
    _features: Subscription,
}

impl LauncherWindow {
    fn new(frame: ScreenRect, window: &mut Window, cx: &mut Context<Self>) -> Self {
        opener::note_shown(window, cx);
        let closing = ClosingWatch::new(
            "launcher window",
            frame,
            None,
            PanelRules::new(
                |_| None,
                |panel: &Self, cx| keep_search(panel.section.as_ref(), cx),
            ),
            window,
            cx,
        );
        let section = popover::build_sections(
            &[ID],
            Presentation::Centre,
            Rc::new(|window, _| window.remove_window()),
            None,
            window,
            cx,
        )
        .pop();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        if let Some(section) = &section {
            (section.focus)(window, cx);
        }
        Self {
            section,
            focus,
            capture: capture::Flag::default(),
            _closing: closing,
            _appearance: theme::follow_system(window, cx),
            _features: cx.observe_global_in::<Features>(window, |_, window, cx| {
                if !host::is_running(cx, ID) {
                    window.remove_window();
                }
            }),
        }
    }
}

impl Render for LauncherWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shows_clipboard = capture::shows_clipboard(Some(ID));
        self.capture
            .apply(capture::mode(cx), shows_clipboard, window);
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &CloseLauncherWindow, window, _| window.remove_window())
            .relative()
            .size_full()
            .p(px(tokens::PANEL_PADDING))
            .bg(
                toolcrab_ui::glass::look(toolcrab_ui::glass::Place::Filled, cx)
                    .paint(cx.theme().background),
            )
            .children(toolcrab_ui::glass::material(
                toolcrab_ui::glass::Place::Filled,
                None,
                px(0.0),
                cx,
            ))
            .text_color(cx.theme().foreground)
            .children(
                self.section
                    .as_ref()
                    .map(|section| div().flex_1().min_h_0().child(section.view.clone())),
            )
            .children(panel_window::edge(cx))
    }
}
