//! Where the popover goes and how tall it is, and what a request does to an open one: pure
//! decisions, tested without a window.

use toolcrab_platform::ScreenRect;
use toolcrab_ui::tokens;

use super::{FOOTER_HEIGHT, WIDTH};

/// What a tray click or a hotkey press does.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Request {
    Open,
    Close,
    Switch(usize),
}

/// `open` is the open popover's section ids and the shown one; `wanted` is the section asked
/// for (the hotkey asks for the clipboard, a tray click for none). An open popover closes,
/// unless it shows another section than the one asked for and has that one.
pub(super) fn request(open: Option<(&[&str], usize)>, wanted: Option<&str>) -> Request {
    let Some((ids, active)) = open else {
        return Request::Open;
    };
    match wanted.and_then(|wanted| ids.iter().position(|id| *id == wanted)) {
        Some(index) if index != active => Request::Switch(index),
        _ => Request::Close,
    }
}

/// The section to show first: `wanted` when it is among `ids`, else the first one.
pub(super) fn pick_section(ids: &[&str], wanted: Option<&str>) -> usize {
    wanted
        .and_then(|wanted| ids.iter().position(|id| *id == wanted))
        .unwrap_or(0)
}

/// The index `delta` steps from `index` among `len` sections, wrapping at both ends.
pub(crate) fn cycle(index: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (index as isize + delta).rem_euclid(len as isize) as usize
}

/// Height of the popover body for sections that want `sections` points each: the tab strip
/// (with more than one section), then room for the tallest one, so every tab fits without a
/// resize. No section: the short "Toolcrab" text.
pub(super) fn body_height(sections: &[f32]) -> f32 {
    let strip = if sections.len() > 1 {
        tokens::TAB_BUTTON + tokens::GAP
    } else {
        0.0
    };
    let tallest = sections
        .iter()
        .copied()
        .fold(None, |tallest: Option<f32>, height| {
            Some(tallest.map_or(height, |tallest| tallest.max(height)))
        });
    strip + tallest.unwrap_or(tokens::EMPTY_STATE_HEIGHT)
}

/// The display under the tray icon: the one holding the icon's centre (a display's left and top
/// edges count as on it, the right and bottom ones as on the next), else the first (primary).
pub(super) fn display_for(
    anchor: ScreenRect,
    displays: &[toolcrab_platform::Display],
) -> Option<&toolcrab_platform::Display> {
    let (x, y) = (
        anchor.x + anchor.width / 2.0,
        anchor.y + anchor.height / 2.0,
    );
    let on = |r: ScreenRect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
    displays
        .iter()
        .find(|display| on(display.frame))
        .or(displays.first())
}

/// Top-left corner of the popover: centred under the icon, moved left or right as needed to
/// stay on a screen starting at `screen_left` and `screen_width` wide (pinned to its left edge
/// if the screen is narrower).
pub(super) fn origin(anchor: ScreenRect, screen_left: f32, screen_width: f32) -> (f32, f32) {
    let centered_x = anchor.x as f32 + anchor.width as f32 / 2.0 - WIDTH / 2.0;
    let x = centered_x
        .min(screen_left + screen_width - WIDTH)
        .max(screen_left);
    let y = (anchor.y + anchor.height) as f32;
    (x, y)
}

/// Whether a mouse press at `(x, y)` (top-left screen points) closes the popover: anywhere off
/// both its frame `popover` and the tray icon's frame `icon`, edges counting as on them. A press
/// on the icon is left to the icon, whose click toggles the popover once.
pub(super) fn press_closes(x: f64, y: f64, popover: ScreenRect, icon: ScreenRect) -> bool {
    let on = |r: ScreenRect| x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height;
    !on(popover) && !on(icon)
}

/// Window height for a body `body` points tall when the visible screen (without menu bar and
/// Dock) is `screen_height` tall: the content plus padding and footer, at least
/// `MIN_PANEL_HEIGHT`, at most `POPOVER_MAX_SCREEN_FRACTION` of the visible screen (more
/// content scrolls). On a screen so small that half of it is below the minimum, the minimum
/// is used, and never more than the screen minus `SCREEN_MARGIN`.
pub(super) fn popover_height(body: f32, screen_height: f32) -> f32 {
    let wanted = 2.0 * tokens::PANEL_PADDING + body + tokens::GAP + FOOTER_HEIGHT;
    let room = (screen_height - tokens::SCREEN_MARGIN).max(0.0);
    let most = (screen_height * tokens::POPOVER_MAX_SCREEN_FRACTION)
        .max(tokens::MIN_PANEL_HEIGHT)
        .min(room);
    wanted.max(tokens::MIN_PANEL_HEIGHT.min(most)).min(most)
}
