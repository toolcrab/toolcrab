//! Where the popover goes and how tall it is, and what a request does to an open one: pure
//! decisions, tested without a window.

use toolcrab_platform::{Display, LocalRect, PointerEvent, ScreenRect};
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
    let strip = tab_strip_height(sections.len());
    let tallest = sections
        .iter()
        .copied()
        .fold(None, |tallest: Option<f32>, height| {
            Some(tallest.map_or(height, |tallest| tallest.max(height)))
        });
    strip + tallest.unwrap_or(tokens::EMPTY_STATE_HEIGHT)
}

/// The tab strip with the gap under it: only with more than one section.
fn tab_strip_height(sections: usize) -> f32 {
    if sections > 1 {
        tokens::TAB_BUTTON + tokens::GAP
    } else {
        0.0
    }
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

/// The popover's top-left corner, in global coordinates, for a popover `height` tall. Next to
/// the tray icon's frame `anchor`: placed in the coordinates of `display` (the one under the
/// icon) on the side of the taskbar or menu bar that holds the icon (`beside`), and handed back
/// to the backend's. Without an anchor (the system gives no frame): at the top-right corner of
/// the visible area of `display`, right under its menu bar or top panel, pinned to the area's
/// left edge where it is narrower than the popover. Without a display: an anchor is only kept
/// right of 0, and no anchor goes to the global origin.
pub(super) fn place(
    anchor: Option<ScreenRect>,
    display: Option<&Display>,
    height: f32,
) -> (f32, f32) {
    let (local, display) = match (anchor, display) {
        (Some(anchor), Some(display)) => (beside(anchor, display, height), display),
        (None, Some(display)) => (corner(display), display),
        (Some(anchor), None) => return origin(anchor, 0.0, f32::MAX),
        (None, None) => return (0.0, 0.0),
    };
    let global = display.to_global(LocalRect {
        x: f64::from(local.0),
        y: f64::from(local.1),
        width: 0.0,
        height: 0.0,
    });
    (global.x as f32, global.y as f32)
}

/// `place` next to `anchor`, in the coordinates of `display`. An icon above the visible area
/// (a menu bar, a top panel or taskbar) gets the popover under it (`origin`), no higher than
/// the visible area's top nor lower than its bottom; one below the visible area (a bottom
/// taskbar) gets it right above, centred the same way; one left or right of it (a side
/// taskbar) gets it beside, level with the icon's middle and kept within the visible height.
/// One inside the visible area (an overflow flyout) gets it against the visible area's edge
/// at the widest strip the display keeps off it (the taskbar's side), centred or levelled on
/// the icon the same way, so it does not cover the icon; with that strip at the top (also a
/// menu bar) or none, under it.
fn beside(anchor: ScreenRect, display: &Display, height: f32) -> (f32, f32) {
    let local = display.to_local(anchor);
    let visible = display.visible_local();
    let local_anchor = ScreenRect {
        x: local.x,
        y: local.y,
        width: local.width,
        height: local.height,
    };
    let (centre_x, centre_y) = (local.x + local.width / 2.0, local.y + local.height / 2.0);
    let (top, bottom) = (visible.y as f32, (visible.y + visible.height) as f32);
    let (left, right) = (visible.x as f32, (visible.x + visible.width) as f32);
    let (x, y) = origin(local_anchor, 0.0, display.frame.width as f32);
    let level = || {
        ((centre_y as f32) - height / 2.0)
            .min(bottom - height)
            .max(top)
    };
    let under = (x, y.max(top).min(bottom - height));
    if centre_y < visible.y {
        under
    } else if centre_y as f32 >= bottom {
        (x, ((local.y as f32).min(bottom) - height).max(top))
    } else if (centre_x as f32) < left {
        (((local.x + local.width) as f32).max(left), level())
    } else if centre_x as f32 >= right {
        ((local.x as f32).min(right) - WIDTH, level())
    } else {
        let across = x.min(right - WIDTH).max(left);
        match taskbar_side(display) {
            Some(Side::Bottom) => (across, (bottom - height).max(top)),
            Some(Side::Left) => (left, level()),
            Some(Side::Right) => ((right - WIDTH).max(left), level()),
            Some(Side::Top) | None => under,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// The side of `display` with the widest strip outside its visible area (the taskbar's);
/// `None` when the visible area fills the display.
fn taskbar_side(display: &Display) -> Option<Side> {
    let visible = display.visible_local();
    let (width, height) = display.size();
    [
        (Side::Bottom, height - (visible.y + visible.height)),
        (Side::Top, visible.y),
        (Side::Left, visible.x),
        (Side::Right, width - (visible.x + visible.width)),
    ]
    .into_iter()
    .filter(|(_, strip)| *strip > 0.0)
    .max_by(|a, b| a.1.total_cmp(&b.1))
    .map(|(side, _)| side)
}

/// `place` without an anchor, in the coordinates of `display`.
fn corner(display: &Display) -> (f32, f32) {
    let visible = display.visible_local();
    let x = (visible.x + visible.width - f64::from(WIDTH)).max(visible.x);
    (x as f32, visible.y as f32)
}

/// The popover's focus losses, so a close delayed by the focus-loss grace acts only if focus
/// stayed away since the loss that started it.
#[derive(Debug, Default)]
pub(super) struct FocusLoss {
    /// Counts losses; a token is the count when its loss began.
    losses: u64,
    lost: bool,
}

impl FocusLoss {
    /// Focus went away: the token for this loss.
    pub(super) fn lost(&mut self) -> u64 {
        self.losses += 1;
        self.lost = true;
        self.losses
    }

    pub(super) fn regained(&mut self) {
        self.lost = false;
    }

    /// Whether focus has been away without a break since the loss `token` came from.
    pub(super) fn still_lost(&self, token: u64) -> bool {
        self.lost && self.losses == token
    }
}

/// Whether `event` is a press that closes the popover: both where it happened and where the
/// pointer was before it are off the popover and the icon (`press_closes`). A polled watch sees a
/// press late, so either point alone may be past an edge the press never crossed: a quick move in
/// then a click, or a slider knob dragged out.
pub(super) fn event_closes(
    event: PointerEvent,
    popover: ScreenRect,
    icon: Option<ScreenRect>,
) -> bool {
    match event {
        PointerEvent::Down { at, from } => {
            press_closes(at.0, at.1, popover, icon) && press_closes(from.0, from.1, popover, icon)
        }
        PointerEvent::Moved(..) | PointerEvent::Up(..) => false,
    }
}

/// Whether a mouse press at `(x, y)` (top-left screen points) closes the popover: anywhere off
/// both its frame `popover` and the tray icon's frame `icon` (`None`: no icon was clicked, as a
/// fallback anchor is no icon), edges counting as on them. A press on the icon is left to the
/// icon, whose click toggles the popover once.
pub(super) fn press_closes(x: f64, y: f64, popover: ScreenRect, icon: Option<ScreenRect>) -> bool {
    let on = |r: ScreenRect| x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height;
    !on(popover) && !icon.is_some_and(on)
}

/// Window height for a body `body` points tall when the visible screen (without menu bar and
/// Dock) is `screen_height` tall: the content plus padding and footer, at least
/// `MIN_PANEL_HEIGHT`, at most `POPOVER_MAX_SCREEN_FRACTION` of the visible screen (more
/// content scrolls). On a screen so small that half of it is below the minimum, the minimum
/// is used, and never more than the screen minus `SCREEN_MARGIN`.
pub(super) fn popover_height(body: f32, screen_height: f32) -> f32 {
    capped_popover_height(body, screen_height, tokens::POPOVER_MAX_SCREEN_FRACTION)
}

/// `popover_height` with the share of the visible screen `fraction` in place of
/// `POPOVER_MAX_SCREEN_FRACTION`.
fn capped_popover_height(body: f32, screen_height: f32, fraction: f32) -> f32 {
    let wanted = 2.0 * tokens::PANEL_PADDING + body + tokens::GAP + FOOTER_HEIGHT;
    let room = (screen_height - tokens::SCREEN_MARGIN).max(0.0);
    let most = (screen_height * fraction)
        .max(tokens::MIN_PANEL_HEIGHT)
        .min(room);
    wanted.max(tokens::MIN_PANEL_HEIGHT.min(most)).min(most)
}

/// Window height for sections given as `(wanted height, share of the visible screen it may
/// take)`, with `extra` (the quick strip, the attention header) above them: the tallest
/// window any one section asks for within its own share, so a section with a larger share is
/// not held to the common one. With equal shares this is `popover_height(body_height(..))`.
pub(super) fn sections_popover_height(
    sections: &[(f32, f32)],
    extra: f32,
    screen_height: f32,
) -> f32 {
    let strip = tab_strip_height(sections.len());
    sections
        .iter()
        .map(|&(height, fraction)| {
            capped_popover_height(strip + height + extra, screen_height, fraction)
        })
        .reduce(f32::max)
        .unwrap_or_else(|| popover_height(body_height(&[]) + extra, screen_height))
}
