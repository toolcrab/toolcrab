//! The plain rules of reading a selection on Windows (`selection`): global points to device
//! pixels, whether a press landed on a window of Toolcrab's own, which element a read
//! may start from and how it walks up to the first with a selection (`walk`), how the selected
//! ranges become one text, what the element tells of its editability and of being a text field,
//! the union of the selection's rectangles, and when an app's tree may still be being built
//! (`Warming`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::screens::PixelRect;
use crate::select_gesture::covers_display;
use crate::select_read::Field;
use crate::{Editability, ScreenRect, WindowFrame};

/// The most UTF-16 units a read takes of a selection: as many characters as the clipboard
/// history keeps of a text.
pub const MAX_TEXT_UNITS: usize = 1_000_000;
/// How long after an app was first asked its tree may still be being built: a browser builds
/// it when the first reader asks.
pub const WARM: Duration = Duration::from_secs(2);
/// How long an app may go unasked before it counts as never asked: Windows reuses process ids.
pub const FORGET: Duration = Duration::from_secs(10 * 60);
/// The embedded-object character UI Automation puts where an image or a control sits in text.
const OBJECT: char = '\u{FFFC}';

/// A point in global points as the device pixel it lies in, with `scale` device pixels per
/// point.
pub fn to_pixels((x, y): (f64, f64), scale: f64) -> (i32, i32) {
    let pixel = |value: f64| (value * scale).floor() as i32;
    (pixel(x), pixel(y))
}

/// Whether `rect` holds the device pixel `(x, y)`.
pub fn holds(rect: PixelRect, (x, y): (i32, i32)) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// A top-level window on screen, as the press rules see it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OnScreen {
    /// Its frame in global points.
    pub frame: WindowFrame,
    pub pid: u32,
    /// Presses pass through it to the window below (`WS_EX_TRANSPARENT`).
    pub click_through: bool,
}

/// Whether a press at `at` lands on a window of process `own`: the frontmost of `windows`
/// (front to back) that holds it and takes presses is one of its.
pub fn own_press(at: (f64, f64), windows: &[OnScreen], own: u32) -> bool {
    windows
        .iter()
        .find(|window| !window.click_through && window.frame.frame.contains(at))
        .is_some_and(|window| window.pid == own)
}

/// `WS_CAPTION`: `WS_BORDER | WS_DLGFRAME`.
const CAPTION: isize = 0x00C0_0000;

/// Whether a window of `style` (its `GWL_STYLE`) has a title bar: both bits of `WS_CAPTION`, as
/// a border alone is none.
pub fn captioned(style: isize) -> bool {
    style & CAPTION == CAPTION
}

/// Whether a window with `frame` (global points) is full screen: it covers one of `displays` and
/// is not `captioned`, as a maximised window keeps its title bar and may cover a display too.
pub fn full_screen(frame: ScreenRect, captioned: bool, displays: &[ScreenRect]) -> bool {
    !captioned && covers_display(frame, displays)
}

/// The windows of other processes than `own` that take presses, in the same order, for
/// `press_window`: a click-through overlay is no window a press lands on.
pub fn others(windows: &[OnScreen], own: u32) -> Vec<WindowFrame> {
    windows
        .iter()
        .filter(|window| window.pid != own && !window.click_through)
        .map(|window| window.frame)
        .collect()
}

/// Whether the focused element of process `pid` may be read: it belongs to the app in front
/// (one of `front`, the processes of the foreground window) and is not Toolcrab's (`own`).
pub fn focus_counts(pid: Option<u32>, front: &[u32], own: u32) -> bool {
    pid.is_some_and(|pid| pid != own && front.contains(&pid))
}

/// Whether the element under the pointer, of process `pid`, may be read: as the focused one
/// (`focus_counts`), it belongs to the app in front and is not Toolcrab's.
pub fn point_counts(pid: Option<u32>, front: &[u32], own: u32) -> bool {
    focus_counts(pid, front, own)
}

/// Where a walk began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// The focused element.
    Focus,
    /// The element under the release point.
    Point,
}

/// The element a walk found its answer at: where it began and how many parents up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub start: Start,
    pub depth: usize,
}

impl std::fmt::Display for Route {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let start = match self.start {
            Start::Focus => "the focus",
            Start::Point => "the element under the pointer",
        };
        match self.depth {
            0 => write!(out, "{start}"),
            1 => write!(out, "{start}'s parent"),
            depth => write!(out, "{start}'s parent {depth} up"),
        }
    }
}

/// What one element tells a walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen<T> {
    /// A password field: the walk stops, nothing is read.
    Password,
    /// The answer.
    Found(T),
    /// A text pattern with nothing selected, or no answer from it.
    Empty,
    /// No text pattern.
    NoPattern,
    /// No answer whether it is a password field: it is not read. The focused element ends the
    /// walk with nothing (a parent may show the same selection); another is skipped.
    Unanswered,
}

/// What an element's answer to "a password field?" (`None`: no answer) makes of it in a
/// walk: `None` when it may be read; a password field stops the walk; one that does not
/// answer is not read (`Seen::Unanswered`).
pub fn unreadable<T>(password: Option<bool>) -> Option<Seen<T>> {
    match password {
        Some(false) => None,
        Some(true) => Some(Seen::Password),
        None => Some(Seen::Unanswered),
    }
}

/// What a walk gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Walked<T> {
    Found(T, Route),
    /// It met a password field.
    Password,
    /// Nothing; `pattern` when an element had a text pattern.
    Nothing {
        pattern: bool,
    },
}

impl<T> Walked<T> {
    /// Whether it found a selection or a password field: a text pattern without a selection
    /// is nothing, as a browser whose tree is still being built shows it.
    pub fn found(&self) -> bool {
        !matches!(self, Walked::Nothing { .. })
    }
}

/// The first answer `seen` gives for the focused element `focus`, else for one of its
/// `parents` nearest parents, else the same from the element under the pointer (`under`,
/// asked only then): a password field met on the way stops it, and so does a focused element
/// that does not tell whether it is one, with nothing. `in_time` is checked before each
/// element.
pub fn walk<E, T>(
    focus: Option<E>,
    under: impl FnOnce() -> Option<E>,
    parents: usize,
    mut parent: impl FnMut(&E) -> Option<E>,
    mut seen: impl FnMut(&E) -> Seen<T>,
    in_time: impl Fn() -> bool,
) -> Walked<T> {
    let mut pattern = false;
    let mut from = |start: Start, element: Option<E>| -> Option<Walked<T>> {
        let mut element = element;
        for depth in 0..=parents {
            let current = element.take()?;
            if !in_time() {
                return None;
            }
            match seen(&current) {
                Seen::Password => return Some(Walked::Password),
                Seen::Found(found) => return Some(Walked::Found(found, Route { start, depth })),
                Seen::Unanswered if start == Start::Focus && depth == 0 => {
                    return Some(Walked::Nothing { pattern });
                }
                Seen::Empty => pattern = true,
                Seen::NoPattern | Seen::Unanswered => {}
            }
            if depth < parents && in_time() {
                element = parent(&current);
            }
        }
        None
    };
    if let Some(walked) = from(Start::Focus, focus) {
        return walked;
    }
    if !in_time() {
        return Walked::Nothing { pattern };
    }
    if let Some(walked) = from(Start::Point, under()) {
        return walked;
    }
    Walked::Nothing { pattern }
}

/// The selected `ranges` as one text: their line ends as `\n`, without the embedded-object
/// character, the non-empty ones joined by a line end (a column selection's lines) unless one
/// already ends with one.
pub fn joined(ranges: impl IntoIterator<Item = String>) -> String {
    let mut text = String::new();
    for range in ranges {
        let range: String = range
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| *c != OBJECT)
            .collect();
        if range.is_empty() {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&range);
    }
    text
}

/// How many UTF-16 units a read may still take after `taken`, as `GetText` takes its maximum;
/// `None` once `MAX_TEXT_UNITS` are taken.
pub fn units_left(taken: usize) -> Option<i32> {
    let left = MAX_TEXT_UNITS.checked_sub(taken).filter(|left| *left > 0)?;
    Some(i32::try_from(left).unwrap_or(i32::MAX))
}

/// What kind of control an element is, as far as these rules care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Edit,
    Document,
    Other,
}

/// Whether text selected in an element can be edited: its value pattern's `IsReadOnly`
/// (`read_only`) when it has one, else an edit control is editable and a browser's document
/// (`browser`) is not, else unknown.
pub fn editability(read_only: Option<bool>, control: Control, browser: bool) -> Editability {
    match (read_only, control) {
        (Some(true), _) => Editability::ReadOnly,
        (Some(false), _) | (None, Control::Edit) => Editability::Editable,
        (None, Control::Document) if browser => Editability::ReadOnly,
        (None, _) => Editability::Unknown,
    }
}

/// What told a selection's editability (`selection_editability`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decided {
    /// The selected range's own read-only text attribute.
    Range,
    /// The `IsReadOnly` of the enclosing element (depth 0) or of its parent that many up.
    Enclosing(usize),
    /// The enclosing element's kind, as no element around it answered.
    Kind,
    /// The element whose text pattern gave the selection.
    Found,
}

impl std::fmt::Display for Decided {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Range => write!(out, "the range"),
            Self::Enclosing(depth) => write!(out, "the enclosing element at depth {depth}"),
            Self::Kind => write!(out, "the kind of the enclosing element"),
            Self::Found => write!(out, "the found element"),
        }
    }
}

/// Whether a selection can be edited. The selected range's read-only text attribute
/// (`range_read_only`) decides when it answers: a browser's editable element without a role
/// has no value pattern, and the page's document around it is read-only. Else the element that
/// encloses the selection (`enclosing`) tells, not the one whose text pattern gave it: a page's
/// document also holds a field's selection. The `IsReadOnly` (`read_only`) of the nearest of
/// `enclosing` and its `parents` nearest parents that answers decides. When none answers, or
/// `in_time` fails before one does, `editability` of `enclosing` without one, by its `kind`
/// (control, browser); without an enclosing element, `found`. Returns what decided with it.
#[allow(clippy::too_many_arguments)]
pub fn selection_editability<E>(
    range_read_only: impl FnOnce() -> Option<bool>,
    enclosing: impl FnOnce() -> Option<E>,
    parents: usize,
    mut parent: impl FnMut(&E) -> Option<E>,
    mut read_only: impl FnMut(&E) -> Option<bool>,
    kind: impl FnOnce(&E) -> (Control, bool),
    found: impl FnOnce() -> Editability,
    in_time: impl Fn() -> bool,
) -> (Editability, Decided) {
    if let Some(read_only) = in_time().then(range_read_only).flatten() {
        return (
            editability(Some(read_only), Control::Other, false),
            Decided::Range,
        );
    }
    let Some(enclosing) = enclosing() else {
        return (found(), Decided::Found);
    };
    let mut answer = in_time().then(|| read_only(&enclosing)).flatten();
    let mut depth = 0;
    let mut current: Option<E> = None;
    for _ in 0..parents {
        if answer.is_some() || !in_time() {
            break;
        }
        let Some(up) = parent(current.as_ref().unwrap_or(&enclosing)) else {
            break;
        };
        if !in_time() {
            break;
        }
        depth += 1;
        answer = read_only(&up);
        current = Some(up);
    }
    match answer {
        Some(read_only) => (
            editability(Some(read_only), Control::Other, false),
            Decided::Enclosing(depth),
        ),
        None => {
            let (control, browser) = kind(&enclosing);
            (editability(None, control, browser), Decided::Kind)
        }
    }
}

/// What a read's walk met on its focus route, told when the text was not found at the focused
/// element itself. Kinds and numbers only, never text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusMet {
    /// No focused element.
    NoFocus,
    /// The focused element belongs to no process of the app in front, or to Toolcrab.
    NotFront,
    /// Each element asked, from the focus up.
    Asked(Vec<Met>),
}

/// One element a read asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Met {
    pub control: Control,
    /// Its answer to "a password field?"; `None`: no answer.
    pub password: Option<bool>,
    pub pattern: bool,
    /// Selected ranges.
    pub ranges: usize,
    /// UTF-16 units of the text read.
    pub units: usize,
}

impl std::fmt::Display for FocusMet {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let asked = match self {
            FocusMet::NoFocus => return write!(out, "no focused element"),
            FocusMet::NotFront => return write!(out, "the focus is not in the app in front"),
            FocusMet::Asked(asked) => asked,
        };
        if asked.is_empty() {
            return write!(out, "the focus not asked");
        }
        write!(out, "asked")?;
        for (depth, met) in asked.iter().enumerate() {
            let password = match met.password {
                Some(true) => "yes",
                Some(false) => "no",
                None => "no answer",
            };
            write!(
                out,
                "{} {depth}: {:?}, password {password}, ",
                if depth == 0 { "" } else { ";" },
                met.control,
            )?;
            if met.pattern {
                write!(out, "{} ranges, {} units", met.ranges, met.units)?;
            } else {
                write!(out, "no text pattern")?;
            }
        }
        Ok(())
    }
}

/// Whether a UI framework (`FrameworkId`) is a browser engine's, whose documents are pages.
pub fn browser_framework(framework: &str) -> bool {
    matches!(framework, "Chrome" | "Gecko")
}

/// Whether a UI framework (`FrameworkId`) gives its text with no line end between paragraphs,
/// so a selection is read paragraph by paragraph: Firefox's.
pub fn paragraphs_unbroken(framework: &str) -> bool {
    framework == "Gecko"
}

/// What a focused element is to a click's read: a password field; an edit control, of more
/// than one line when its window says so (`multi_line`); an editable document (a text editor's
/// page); else, and when it does not answer whether it is a password field (`password`
/// `None`), no text field.
pub fn field(
    password: Option<bool>,
    control: Control,
    multi_line: bool,
    read_only: Option<bool>,
) -> Field {
    match (password, control) {
        (Some(true), _) => Field::Secure,
        (None, _) => Field::Other,
        (Some(false), control) => match control {
            Control::Edit if multi_line => Field::MultiLine,
            Control::Edit => Field::SingleLine,
            Control::Document if read_only == Some(false) => Field::MultiLine,
            _ => Field::Other,
        },
    }
}

/// Where a field's selection lies, as UI Automation tells it by comparing its ends with the
/// field's: no offsets are counted, so no long text is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ends {
    /// The selection begins where the field's text does.
    pub at_start: bool,
    /// The selection ends where the field's text does.
    pub at_end: bool,
    /// Nothing is selected: the selection's ends are one.
    pub empty: bool,
    /// The field holds no text.
    pub field_empty: bool,
}

/// `ends` as the selected range (start, length) and the field's length that
/// `select_read::click_verdict` compares: the same verdict as the true numbers give.
pub fn click_numbers(ends: Ends) -> ((isize, isize), i64) {
    let location = isize::from(!ends.at_start);
    if ends.empty {
        ((location, 0), i64::from(!ends.field_empty))
    } else if ends.at_start && ends.at_end {
        ((0, 1), 1)
    } else {
        ((location, 1), 2)
    }
}

/// The union of UI Automation's bounding rectangles (left, top, width and height in device
/// pixels, four values each) that have an area, out to whole pixels; `None` without one.
pub fn union(values: &[f64]) -> Option<PixelRect> {
    let rects = values.as_chunks::<4>().0.iter().filter(|rect| {
        rect.iter().all(|value| value.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0
    });
    let (mut left, mut top, mut right, mut bottom) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut any = false;
    for rect in rects {
        any = true;
        left = left.min(rect[0]);
        top = top.min(rect[1]);
        right = right.max(rect[0] + rect[2]);
        bottom = bottom.max(rect[1] + rect[3]);
    }
    any.then(|| PixelRect {
        left: left.floor() as i32,
        top: top.floor() as i32,
        right: right.ceil() as i32,
        bottom: bottom.ceil() as i32,
    })
}

/// When each app was first and last asked, and the app whose last read found no text pattern
/// while it was asked first less than `WARM` before: its tree may still be being built, so the
/// caller may try again (`SelectionSource::warming`).
#[derive(Debug, Default)]
pub struct Warming {
    asked: HashMap<u32, (Instant, Instant)>,
    cold: Option<u32>,
}

impl Warming {
    /// App `pid` is asked at `now`; how long ago it was first asked. First forgets each app
    /// last asked `FORGET` or longer before and each other one whose process is gone (`runs`
    /// tells it), so a new process with a reused id starts afresh.
    pub fn asked(&mut self, pid: u32, now: Instant, runs: impl Fn(u32) -> bool) -> Duration {
        self.asked.retain(|&other, (_, last)| {
            now.saturating_duration_since(*last) < FORGET && (other == pid || runs(other))
        });
        if self
            .cold
            .is_some_and(|cold| !self.asked.contains_key(&cold))
        {
            self.cold = None;
        }
        let (first, last) = self.asked.entry(pid).or_insert((now, now));
        *last = now;
        now.saturating_duration_since(*first)
    }

    /// A read of app `pid`, first asked `since` before it, found a selection or a password
    /// field (`found`) or nothing. Nothing within `WARM` makes the app cold, a text pattern
    /// without a range too (a fresh Firefox has one); nothing later keeps what it had, so the
    /// caller's tries go on until it gives up by its own clock.
    pub fn read(&mut self, pid: u32, found: bool, since: Duration) {
        if found {
            if self.cold == Some(pid) {
                self.cold = None;
            }
        } else if since < WARM {
            self.cold = Some(pid);
        }
    }

    /// How long ago app `front` (the app in front) was first asked, while its tree may still
    /// be being built; `None` otherwise.
    pub fn warming(&self, front: u32, now: Instant) -> Option<Duration> {
        (self.cold == Some(front))
            .then(|| self.asked.get(&front))
            .flatten()
            .map(|(first, _)| now.saturating_duration_since(*first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ScreenRect;
    use crate::select_read::MAX_PARENTS;

    fn on_screen(id: u32, pid: u32, x: f64, y: f64, w: f64, h: f64) -> OnScreen {
        OnScreen {
            frame: WindowFrame {
                id,
                frame: ScreenRect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                full_screen: false,
            },
            pid,
            click_through: false,
        }
    }

    #[test]
    fn points_and_pixels_agree_at_one_and_at_one_and_a_half_scale() {
        assert_eq!(to_pixels((300.0, 150.0), 1.0), (300, 150));
        assert_eq!(to_pixels((200.0, 100.0), 1.5), (300, 150));
        assert_eq!(
            to_pixels((-1280.0, 0.0), 1.5),
            (-1920, 0),
            "a monitor left of the primary"
        );
        // A point that falls inside a pixel lands in it, also left of the origin.
        assert_eq!(to_pixels((10.5, 10.9), 1.0), (10, 10));
        assert_eq!(to_pixels((-0.5, 0.0), 1.0), (-1, 0));
        for x in [-2000, -1, 0, 1, 333, 2879] {
            assert_eq!(
                to_pixels((f64::from(x) / 1.25, f64::from(x) / 1.25), 1.25),
                (x, x),
                "{x} goes back"
            );
        }
    }

    #[test]
    fn a_pixel_rect_holds_its_left_and_top_edge_but_not_its_right_and_bottom() {
        let rect = PixelRect {
            left: 10,
            top: 20,
            right: 30,
            bottom: 40,
        };
        assert!(holds(rect, (10, 20)));
        assert!(holds(rect, (29, 39)));
        assert!(!holds(rect, (30, 39)));
        assert!(!holds(rect, (29, 40)));
        assert!(!holds(rect, (9, 25)));
    }

    #[test]
    fn a_press_is_ours_only_where_our_window_is_the_front_one_that_takes_it() {
        let own = 7;
        let pill = on_screen(1, own, 100.0, 100.0, 80.0, 30.0);
        let app = on_screen(2, 9, 0.0, 0.0, 800.0, 600.0);
        let mut veil = on_screen(3, own, 0.0, 0.0, 800.0, 600.0);
        veil.click_through = true;
        let ours_over_app = [veil, pill, app];
        assert!(
            own_press((120.0, 110.0), &ours_over_app, own),
            "on the pill"
        );
        assert!(
            own_press((100.0, 100.0), &ours_over_app, own),
            "its top left corner"
        );
        assert!(
            !own_press((180.0, 110.0), &ours_over_app, own),
            "just right of it"
        );
        assert!(
            !own_press((400.0, 400.0), &ours_over_app, own),
            "through the veil"
        );
        assert!(
            !own_press((900.0, 400.0), &ours_over_app, own),
            "on no window"
        );
        let app_over_ours = [app, pill];
        assert!(
            !own_press((120.0, 110.0), &app_over_ours, own),
            "the app covers it"
        );
        assert!(!own_press((120.0, 110.0), &[], own));
    }

    #[test]
    fn a_window_is_full_screen_where_it_covers_a_display_and_has_no_title_bar() {
        let displays = [
            ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 1024.0,
                height: 768.0,
            },
            ScreenRect {
                x: 1024.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
        ];
        let rect = |x, width, height| ScreenRect {
            x,
            y: 0.0,
            width,
            height,
        };
        assert!(full_screen(rect(0.0, 1024.0, 768.0), false, &displays));
        assert!(
            full_screen(rect(1024.0, 1920.0, 1080.0), false, &displays),
            "the second display"
        );
        assert!(
            full_screen(rect(0.0, 1024.0, 767.0), false, &displays),
            "within the slack"
        );
        assert!(
            !full_screen(rect(0.0, 1024.0, 768.0), true, &displays),
            "with a title bar, maximised with no taskbar taking room"
        );
        assert!(
            !full_screen(rect(1024.0, 1920.0, 1080.0), true, &displays),
            "with a title bar, maximised on a display without a taskbar"
        );
        assert!(
            !full_screen(rect(0.0, 1024.0, 728.0), false, &displays),
            "above a taskbar"
        );
        assert!(
            !full_screen(rect(0.0, 2944.0, 1080.0), false, &displays),
            "across both"
        );
        assert!(
            !full_screen(rect(0.0, 1024.0, 768.0), false, &[]),
            "no display"
        );
    }

    #[test]
    fn a_maximised_window_gone_full_screen_drops_its_title_bar_and_is_full_screen() {
        let display = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1024.0,
            height: 768.0,
        };
        let maximised = 0x17CF_0000;
        let gone_full_screen = maximised & !CAPTION;
        assert!(captioned(maximised));
        assert!(!full_screen(display, captioned(maximised), &[display]));
        assert!(!captioned(gone_full_screen));
        assert!(full_screen(
            display,
            captioned(gone_full_screen),
            &[display]
        ));
    }

    #[test]
    fn only_both_bits_of_ws_caption_are_a_title_bar() {
        let border = 0x0080_0000;
        let dialog_frame = 0x0040_0000;
        assert!(captioned(border | dialog_frame));
        assert!(captioned(0x10CF_0000), "an overlapped window");
        assert!(!captioned(border), "a border alone");
        assert!(
            !captioned(0x1000_0000 | border),
            "a visible window with a border alone"
        );
        assert!(!captioned(dialog_frame));
        assert!(!captioned(0));
        assert!(!captioned(isize::MIN), "a style with the sign bit only");
    }

    #[test]
    fn the_press_rules_see_only_other_processes_windows_that_take_presses_in_order() {
        let mut overlay = on_screen(4, 9, 0.0, 0.0, 1024.0, 768.0);
        overlay.click_through = true;
        let windows = [
            overlay,
            on_screen(1, 7, 0.0, 0.0, 10.0, 10.0),
            on_screen(2, 9, 0.0, 0.0, 10.0, 10.0),
            on_screen(3, 8, 0.0, 0.0, 10.0, 10.0),
        ];
        let ids = |windows: &[OnScreen]| -> Vec<u32> {
            others(windows, 7).iter().map(|w| w.id).collect()
        };
        assert_eq!(
            ids(&windows),
            [2, 3],
            "the overlay over every window skipped"
        );
        assert_eq!(ids(&windows[..1]), Vec::<u32>::new(), "an overlay alone");
        assert_eq!(ids(&[]), Vec::<u32>::new());
        let pressed = others(&windows, 7);
        assert_eq!(
            crate::select_gesture::press_window((5.0, 5.0), &pressed, &pressed),
            crate::PressWindow::TitleBar,
            "the title bar under the overlay"
        );
    }

    #[test]
    fn the_focus_counts_only_in_the_app_in_front_and_never_in_ours() {
        let front = [40, 41];
        assert!(focus_counts(Some(40), &front, 7));
        assert!(focus_counts(Some(41), &front, 7), "the frame's hosted app");
        assert!(!focus_counts(Some(50), &front, 7), "another app's focus");
        assert!(!focus_counts(None, &front, 7));
        assert!(!focus_counts(Some(7), &[7], 7), "ours even in front");
    }

    #[test]
    fn the_element_under_the_pointer_counts_only_in_the_app_in_front_and_never_in_ours() {
        let front = [40, 41];
        assert!(point_counts(Some(40), &front, 7));
        assert!(point_counts(Some(41), &front, 7), "the frame's hosted app");
        assert!(
            !point_counts(Some(50), &front, 7),
            "an app behind or a window above that is not in front"
        );
        assert!(!point_counts(Some(7), &front, 7), "ours over the app");
        assert!(!point_counts(Some(7), &[7], 7), "ours even in front");
        assert!(!point_counts(None, &front, 7));
        assert!(!point_counts(Some(40), &[], 7), "no app in front");
    }

    /// A walk over elements that are numbers: each one's parent is one more, up to `top`.
    fn walked(
        focus: Option<u32>,
        under: Option<u32>,
        seen: impl Fn(u32) -> Seen<&'static str>,
    ) -> (Walked<&'static str>, Vec<u32>) {
        let asked = std::cell::RefCell::new(Vec::new());
        let walked = walk(
            focus,
            || under,
            2,
            |element| Some(element + 1),
            |element| {
                asked.borrow_mut().push(*element);
                seen(*element)
            },
            || true,
        );
        (walked, asked.into_inner())
    }

    #[test]
    fn the_focus_and_its_parents_come_first_then_the_element_under_the_pointer() {
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            12 => Seen::Found("focus parent"),
            _ => Seen::NoPattern,
        });
        assert_eq!(
            got,
            Walked::Found(
                "focus parent",
                Route {
                    start: Start::Focus,
                    depth: 2
                }
            )
        );
        assert_eq!(asked, [10, 11, 12], "the pointer's element not asked");
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            13 => Seen::Found("too far up"),
            20 | 21 => Seen::Found("under the pointer"),
            _ => Seen::Empty,
        });
        assert_eq!(asked, [10, 11, 12, 20], "two parents of the focus, no more");
        assert_eq!(
            got,
            Walked::Found(
                "under the pointer",
                Route {
                    start: Start::Point,
                    depth: 0
                }
            )
        );
        let (got, asked) = walked(None, Some(20), |_| Seen::NoPattern);
        assert_eq!(got, Walked::Nothing { pattern: false });
        assert_eq!(asked, [20, 21, 22]);
        let (got, _) = walked(None, None, |_| Seen::Found("never"));
        assert_eq!(got, Walked::Nothing { pattern: false });
    }

    #[test]
    fn a_password_field_on_the_way_stops_the_walk_and_an_empty_pattern_is_told() {
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            10 => Seen::Password,
            _ => Seen::Found("never read"),
        });
        assert_eq!(got, Walked::Password);
        assert_eq!(asked, [10]);
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            10 => Seen::Empty,
            11 => Seen::Password,
            _ => Seen::Found("never read"),
        });
        assert_eq!(got, Walked::Password, "a parent's password");
        assert_eq!(asked, [10, 11]);
        let (got, _) = walked(Some(10), Some(20), |element| match element {
            21 => Seen::Password,
            _ => Seen::Empty,
        });
        assert_eq!(got, Walked::Password, "under the pointer");
        let (got, _) = walked(Some(10), Some(20), |_| Seen::Empty);
        assert_eq!(got, Walked::Nothing { pattern: true });
    }

    #[test]
    fn a_walk_stops_where_its_parents_end_or_its_time_is_up() {
        let asked = std::cell::RefCell::new(Vec::new());
        let got: Walked<()> = walk(
            Some(1u32),
            || Some(5),
            5,
            |element| (*element != 2).then_some(element + 1),
            |element| {
                asked.borrow_mut().push(*element);
                Seen::NoPattern
            },
            || true,
        );
        assert_eq!(got, Walked::Nothing { pattern: false });
        assert_eq!(asked.into_inner(), [1, 2, 5, 6, 7, 8, 9, 10]);
        let got: Walked<()> = walk(
            Some(1u32),
            || panic!("asked the pointer's element after the time"),
            5,
            |element| Some(element + 1),
            |_| panic!("asked an element after the time"),
            || false,
        );
        assert_eq!(got, Walked::Nothing { pattern: false });
    }

    #[test]
    fn a_route_reads_as_where_it_began_and_how_far_up() {
        let route = |start, depth| Route { start, depth }.to_string();
        assert_eq!(route(Start::Focus, 0), "the focus");
        assert_eq!(route(Start::Focus, 1), "the focus's parent");
        assert_eq!(
            route(Start::Point, 3),
            "the element under the pointer's parent 3 up"
        );
    }

    #[test]
    fn ranges_become_one_text_with_plain_line_ends_and_no_object_characters() {
        let one = |text: &str| joined([text.to_string()]);
        assert_eq!(one("Alpha line one"), "Alpha line one");
        assert_eq!(one("one\r\ntwo\rthree\n"), "one\ntwo\nthree\n");
        assert_eq!(one("see \u{FFFC}the picture"), "see the picture");
        assert_eq!(one("\u{FFFC}"), "", "an image alone is no text");
        assert_eq!(one(""), "");
        assert_eq!(one("  "), "  ", "whitespace is kept as given");
        let lines = [
            "abc".to_string(),
            String::new(),
            "def".to_string(),
            "gh\r\n".into(),
            "ij".into(),
        ];
        assert_eq!(joined(lines), "abc\ndef\ngh\nij", "a column selection");
        assert_eq!(joined(Vec::<String>::new()), "");
    }

    #[test]
    fn a_read_takes_up_to_the_cap_and_then_nothing() {
        assert_eq!(units_left(0), Some(MAX_TEXT_UNITS as i32));
        assert_eq!(units_left(MAX_TEXT_UNITS - 1), Some(1));
        assert_eq!(units_left(MAX_TEXT_UNITS), None);
        assert_eq!(units_left(MAX_TEXT_UNITS + 5), None);
    }

    #[test]
    fn editability_comes_from_the_value_pattern_else_the_control_and_the_framework() {
        use Editability::*;
        for control in [Control::Edit, Control::Document, Control::Other] {
            assert_eq!(editability(Some(true), control, true), ReadOnly);
            assert_eq!(editability(Some(false), control, true), Editable);
        }
        assert_eq!(editability(None, Control::Edit, true), Editable);
        assert_eq!(
            editability(None, Control::Document, true),
            ReadOnly,
            "a page"
        );
        assert_eq!(editability(None, Control::Document, false), Unknown);
        assert_eq!(
            editability(None, Control::Other, true),
            Unknown,
            "a terminal's text"
        );
        assert!(browser_framework("Chrome"));
        assert!(browser_framework("Gecko"));
        assert!(!browser_framework("Win32"));
        assert!(
            !browser_framework("chrome"),
            "told as the framework names itself"
        );
    }

    /// `selection_editability` over elements that are numbers, each one's parent one more,
    /// up to `top`: `answers` gives each one's `IsReadOnly`, `kind` the enclosing element's,
    /// `range` the range's read-only attribute. With what decided and the elements asked.
    fn ranged(
        range: Option<bool>,
        enclosing: Option<u32>,
        top: u32,
        answers: impl Fn(u32) -> Option<bool>,
        kind: (Control, bool),
    ) -> (Editability, Decided, Vec<u32>) {
        let asked = std::cell::RefCell::new(Vec::new());
        let (got, decided) = selection_editability(
            || range,
            || enclosing,
            MAX_PARENTS,
            |element| (*element < top).then_some(element + 1),
            |element| {
                asked.borrow_mut().push(*element);
                answers(*element)
            },
            |_| kind,
            || panic!("the found element asked though an enclosing one is known"),
            || true,
        );
        (got, decided, asked.into_inner())
    }

    /// `ranged` without a range attribute's answer.
    fn enclosed(
        enclosing: Option<u32>,
        top: u32,
        answers: impl Fn(u32) -> Option<bool>,
        kind: (Control, bool),
    ) -> (Editability, Vec<u32>) {
        let (got, _, asked) = ranged(None, enclosing, top, answers, kind);
        (got, asked)
    }

    #[test]
    fn a_selection_is_as_editable_as_the_nearest_element_around_it_that_answers() {
        use Editability::*;
        let page = (Control::Document, true);
        let (got, asked) = enclosed(Some(10), 99, |_| Some(false), (Control::Edit, true));
        assert_eq!(
            got, Editable,
            "a page's input or textarea, read from any element"
        );
        assert_eq!(asked, [10], "its own answer decides, no parent asked");
        let (got, asked) = enclosed(
            Some(10),
            99,
            |element| (element == 11).then_some(true),
            (Control::Other, true),
        );
        assert_eq!(
            got, ReadOnly,
            "a page's paragraph: a text inside the document"
        );
        assert_eq!(asked, [10, 11]);
        let (got, _) = enclosed(Some(10), 99, |_| Some(false), (Control::Document, false));
        assert_eq!(got, Editable, "Notepad");
        let (got, asked) = enclosed(Some(10), 99, |_| None, (Control::Other, false));
        assert_eq!(got, Unknown, "a terminal's text");
        assert_eq!(asked, [10, 11, 12, 13, 14, 15]);
        let (got, _) = enclosed(Some(10), 99, |_| None, (Control::Edit, false));
        assert_eq!(got, Editable, "an edit without a value pattern");
        let (got, _) = enclosed(Some(10), 99, |_| None, page);
        assert_eq!(got, ReadOnly, "a page's document without a value pattern");
    }

    #[test]
    fn the_nearest_answer_wins_and_none_beyond_the_parents_is_asked() {
        use Editability::*;
        let none = (Control::Other, false);
        let top = 10 + MAX_PARENTS as u32;
        let (got, asked) = enclosed(Some(10), 99, |e| (e == top).then_some(false), none);
        assert_eq!(got, Editable, "the last parent asked still decides");
        assert_eq!(asked.last(), Some(&top));
        let (got, asked) = enclosed(Some(10), 99, |e| (e == top + 1).then_some(false), none);
        assert_eq!(got, Unknown, "an answer one parent too far");
        assert_eq!(asked.len(), MAX_PARENTS + 1);
        assert!(!asked.contains(&(top + 1)));
        let (got, _) = enclosed(Some(10), 99, |e| (e >= 12).then_some(e == 13), none);
        assert_eq!(got, Editable, "false before true");
        let (got, _) = enclosed(Some(10), 99, |e| (e >= 12).then_some(e == 12), none);
        assert_eq!(got, ReadOnly, "true before false");
        let (got, asked) = enclosed(Some(10), 10, |_| None, (Control::Edit, false));
        assert_eq!(got, Editable, "no parent: the enclosing element's kind");
        assert_eq!(asked, [10]);
    }

    #[test]
    fn without_an_enclosing_element_or_time_the_rule_falls_back() {
        use Editability::*;
        let got = selection_editability(
            || None,
            || None::<u32>,
            MAX_PARENTS,
            |_| panic!("no parent asked"),
            |_| panic!("no answer asked"),
            |_| panic!("no kind asked"),
            || ReadOnly,
            || true,
        );
        assert_eq!(
            got,
            (ReadOnly, Decided::Found),
            "the found element's editability"
        );
        let got = selection_editability(
            || panic!("no range asked after the time"),
            || Some(10u32),
            MAX_PARENTS,
            |_| panic!("no parent asked after the time"),
            |_| panic!("no answer asked after the time"),
            |_| (Control::Edit, false),
            || panic!("the found element asked"),
            || false,
        );
        assert_eq!(
            got,
            (Editable, Decided::Kind),
            "out of time: the enclosing element's kind"
        );
        let calls = std::cell::Cell::new(0);
        let got = selection_editability(
            || None,
            || Some(10u32),
            MAX_PARENTS,
            |element| Some(element + 1),
            |element| (*element == 12).then_some(false),
            |_| (Control::Document, true),
            || panic!("the found element asked"),
            || {
                calls.set(calls.get() + 1);
                calls.get() <= 3
            },
        );
        assert_eq!(
            got,
            (ReadOnly, Decided::Kind),
            "time up before the answer: the page's rule"
        );
    }

    #[test]
    fn the_ranges_own_answer_wins_and_the_elements_around_it_are_not_asked() {
        use Editability::*;
        let page = (Control::Document, true);
        for (range, want) in [(false, Editable), (true, ReadOnly)] {
            let (got, decided, asked) = ranged(Some(range), Some(10), 99, |_| Some(!range), page);
            assert_eq!((got, decided), (want, Decided::Range));
            assert!(asked.is_empty(), "no element asked: {asked:?}");
        }
        let (got, decided, _) = ranged(
            Some(false),
            Some(10),
            99,
            |e| (e == 12).then_some(true),
            page,
        );
        assert_eq!(
            (got, decided),
            (Editable, Decided::Range),
            "a role-less editable in a page whose document is read-only"
        );
        let got = selection_editability(
            || Some(false),
            || -> Option<u32> { panic!("no enclosing element asked") },
            MAX_PARENTS,
            |_| panic!("no parent asked"),
            |_| panic!("no answer asked"),
            |_| panic!("no kind asked"),
            || panic!("the found element asked"),
            || true,
        );
        assert_eq!(got, (Editable, Decided::Range));
    }

    #[test]
    fn without_the_ranges_answer_the_elements_around_it_decide_as_before() {
        use Editability::*;
        let page = (Control::Document, true);
        let (got, decided, asked) = ranged(None, Some(10), 99, |e| (e == 12).then_some(true), page);
        assert_eq!(
            (got, decided),
            (ReadOnly, Decided::Enclosing(2)),
            "mixed or not supported over a page: the page's answer"
        );
        assert_eq!(asked, [10, 11, 12]);
        let (_, decided, _) = ranged(None, Some(10), 99, |_| Some(false), page);
        assert_eq!(decided, Decided::Enclosing(0));
        let (got, decided, _) = ranged(None, Some(10), 99, |_| None, page);
        assert_eq!((got, decided), (ReadOnly, Decided::Kind));
        let got = selection_editability(
            || None,
            || None::<u32>,
            MAX_PARENTS,
            |_| panic!("no parent asked"),
            |_| panic!("no answer asked"),
            |_| panic!("no kind asked"),
            || Unknown,
            || true,
        );
        assert_eq!(
            got,
            (Unknown, Decided::Found),
            "no range, no enclosing element"
        );
        let got = selection_editability(
            || panic!("no range asked after the time"),
            || None::<u32>,
            MAX_PARENTS,
            |_| panic!("no parent asked"),
            |_| panic!("no answer asked"),
            |_| panic!("no kind asked"),
            || Editable,
            || false,
        );
        assert_eq!(
            got,
            (Editable, Decided::Found),
            "out of time before the range: the found element"
        );
    }

    #[test]
    fn what_decided_reads_as_where_the_answer_came_from() {
        assert_eq!(Decided::Range.to_string(), "the range");
        assert_eq!(
            Decided::Enclosing(3).to_string(),
            "the enclosing element at depth 3"
        );
        assert_eq!(
            Decided::Kind.to_string(),
            "the kind of the enclosing element"
        );
        assert_eq!(Decided::Found.to_string(), "the found element");
    }

    #[test]
    fn what_the_focus_route_met_reads_as_kinds_and_numbers() {
        assert_eq!(FocusMet::NoFocus.to_string(), "no focused element");
        assert_eq!(
            FocusMet::NotFront.to_string(),
            "the focus is not in the app in front"
        );
        assert_eq!(
            FocusMet::Asked(Vec::new()).to_string(),
            "the focus not asked"
        );
        let met = |control, password, pattern, ranges, units| Met {
            control,
            password,
            pattern,
            ranges,
            units,
        };
        let asked = FocusMet::Asked(vec![
            met(Control::Edit, Some(false), true, 1, 0),
            met(Control::Other, None, false, 0, 0),
            met(Control::Document, Some(true), true, 2, 17),
        ]);
        assert_eq!(
            asked.to_string(),
            "asked 0: Edit, password no, 1 ranges, 0 units; 1: Other, password no answer, \
             no text pattern; 2: Document, password yes, 2 ranges, 17 units"
        );
    }

    #[test]
    fn a_click_field_is_an_edit_or_an_editable_document_and_never_a_password() {
        assert_eq!(
            field(Some(true), Control::Edit, false, Some(false)),
            Field::Secure
        );
        assert_eq!(
            field(Some(true), Control::Other, false, None),
            Field::Secure
        );
        assert_eq!(
            field(Some(false), Control::Edit, false, None),
            Field::SingleLine
        );
        assert_eq!(
            field(Some(false), Control::Edit, true, Some(true)),
            Field::MultiLine
        );
        assert_eq!(
            field(Some(false), Control::Document, false, Some(false)),
            Field::MultiLine
        );
        assert_eq!(
            field(Some(false), Control::Document, false, Some(true)),
            Field::Other
        );
        assert_eq!(
            field(Some(false), Control::Document, false, None),
            Field::Other,
            "a page"
        );
        assert_eq!(
            field(Some(false), Control::Other, true, Some(false)),
            Field::Other
        );
        assert_eq!(
            field(None, Control::Edit, true, Some(false)),
            Field::Other,
            "no answer whether a password"
        );
    }

    #[test]
    fn a_focus_that_does_not_tell_whether_it_is_a_password_field_ends_the_walk_unread() {
        assert_eq!(unreadable::<()>(Some(false)), None);
        assert_eq!(unreadable::<()>(Some(true)), Some(Seen::Password));
        assert_eq!(unreadable::<()>(None), Some(Seen::Unanswered));
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            10 => Seen::Unanswered,
            _ => Seen::Found("its parent's or the pointer's"),
        });
        assert_eq!(got, Walked::Nothing { pattern: false });
        assert_eq!(
            asked,
            [10],
            "neither its parents nor the pointer's element asked"
        );
    }

    #[test]
    fn a_parent_or_a_pointed_element_that_does_not_tell_is_skipped_unread() {
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            11 => Seen::Unanswered,
            10 => Seen::Empty,
            _ => Seen::Found("the focus's parent 2 up"),
        });
        assert_eq!(
            got,
            Walked::Found(
                "the focus's parent 2 up",
                Route {
                    start: Start::Focus,
                    depth: 2
                }
            )
        );
        assert_eq!(asked, [10, 11, 12]);
        let (got, asked) = walked(Some(10), Some(20), |element| match element {
            20 => Seen::Unanswered,
            21 => Seen::Found("its parent"),
            _ => Seen::NoPattern,
        });
        assert_eq!(
            got,
            Walked::Found(
                "its parent",
                Route {
                    start: Start::Point,
                    depth: 1
                }
            ),
            "under the pointer the first element does not end the walk"
        );
        assert_eq!(asked, [10, 11, 12, 20, 21]);
        let (got, asked) = walked(None, Some(20), |_| Seen::Unanswered);
        assert_eq!(got, Walked::Nothing { pattern: false });
        assert_eq!(asked, [20, 21, 22]);
    }

    #[test]
    fn the_ends_of_a_field_selection_give_the_verdict_true_numbers_give() {
        use crate::select_read::{ClickVerdict, click_verdict};
        let verdict = |field: Field, ends: Ends| {
            let (range, total) = click_numbers(ends);
            click_verdict(field, || (true, true), || Some(range), || Some(total))
        };
        let ends = |at_start, at_end, empty, field_empty| Ends {
            at_start,
            at_end,
            empty,
            field_empty,
        };
        let line = Field::SingleLine;
        assert_eq!(
            verdict(line, ends(true, true, false, false)),
            ClickVerdict::Whole
        );
        assert_eq!(
            verdict(line, ends(true, false, false, false)),
            ClickVerdict::Part
        );
        assert_eq!(
            verdict(line, ends(false, true, false, false)),
            ClickVerdict::Part
        );
        assert_eq!(
            verdict(line, ends(false, false, false, false)),
            ClickVerdict::Part
        );
        assert_eq!(
            verdict(line, ends(true, false, true, false)),
            ClickVerdict::Soon
        );
        assert_eq!(
            verdict(line, ends(false, true, true, false)),
            ClickVerdict::Soon,
            "caret at the end"
        );
        assert_eq!(
            verdict(line, ends(true, true, true, true)),
            ClickVerdict::Empty
        );
        let area = Field::MultiLine;
        assert_eq!(
            verdict(area, ends(true, false, true, false)),
            ClickVerdict::Empty
        );
        assert_eq!(
            verdict(area, ends(true, true, false, false)),
            ClickVerdict::Whole
        );
    }

    #[test]
    fn the_union_spans_every_rect_with_an_area_out_to_whole_pixels() {
        // Three lines of a paragraph, as Edge gave them.
        let lines = [
            32.0, 130.0, 229.0, 27.0, 32.0, 170.0, 260.0, 27.0, 32.0, 210.0, 225.0, 27.0,
        ];
        assert_eq!(
            union(&lines),
            Some(PixelRect {
                left: 32,
                top: 130,
                right: 292,
                bottom: 237
            })
        );
        let fractional = [10.5, 20.25, 5.0, 4.5];
        assert_eq!(
            union(&fractional),
            Some(PixelRect {
                left: 10,
                top: 20,
                right: 16,
                bottom: 25
            })
        );
        let with_empty = [
            0.0, 0.0, 0.0, 27.0, 50.0, 60.0, 10.0, 10.0, 900.0, 900.0, 5.0, 0.0,
        ];
        assert_eq!(
            union(&with_empty),
            Some(PixelRect {
                left: 50,
                top: 60,
                right: 60,
                bottom: 70
            }),
            "line ends without width are left out"
        );
        assert_eq!(union(&[0.0, 0.0, 0.0, 0.0]), None);
        assert_eq!(union(&[f64::NAN, 0.0, 5.0, 5.0]), None);
        assert_eq!(union(&[1.0, 2.0, 3.0]), None, "an incomplete rect");
        assert_eq!(union(&[]), None);
    }

    #[test]
    fn an_app_is_warming_while_its_reads_find_nothing_within_two_seconds_of_its_first_ask() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let every = |_| true;
        let mut warming = Warming::default();
        assert_eq!(warming.asked(40, at(0), every), Duration::ZERO);
        warming.read(40, false, Duration::ZERO);
        assert_eq!(
            warming.warming(40, at(300)),
            Some(Duration::from_millis(300))
        );
        assert_eq!(warming.warming(41, at(300)), None, "another app in front");
        // A later read past `WARM` that still finds none keeps it, for the caller's last tries.
        assert_eq!(
            warming.asked(40, at(2_500), every),
            Duration::from_millis(2_500)
        );
        warming.read(40, false, Duration::from_millis(2_500));
        assert_eq!(
            warming.warming(40, at(2_600)),
            Some(Duration::from_millis(2_600))
        );
        warming.read(40, true, Duration::from_millis(2_700));
        assert_eq!(warming.warming(40, at(2_800)), None, "built");
        // Found nothing for the first time only after `WARM`: not warming.
        assert_eq!(warming.asked(50, at(0), every), Duration::ZERO);
        warming.read(50, true, Duration::ZERO);
        assert_eq!(
            warming.asked(50, at(1_999), every),
            Duration::from_millis(1_999)
        );
        warming.read(50, false, Duration::from_millis(1_999));
        assert!(warming.warming(50, at(2_000)).is_some(), "just within");
        warming.read(50, true, Duration::from_millis(2_000));
        warming.read(50, false, WARM);
        assert_eq!(
            warming.warming(50, at(2_100)),
            None,
            "at two seconds no more"
        );
        // A read that found something in another app leaves the cold one alone.
        warming.asked(60, at(0), every);
        warming.read(60, false, Duration::ZERO);
        warming.read(61, true, Duration::ZERO);
        assert_eq!(
            warming.warming(60, at(100)),
            Some(Duration::from_millis(100))
        );
    }

    #[test]
    fn an_app_unasked_for_long_or_whose_process_is_gone_counts_as_never_asked() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let forget = FORGET.as_millis() as u64;
        let every = |_| true;
        let mut warming = Warming::default();
        warming.asked(40, at(0), every);
        assert_eq!(
            warming.asked(40, at(forget - 1), every),
            Duration::from_millis(forget - 1),
            "just within"
        );
        assert_eq!(
            warming.asked(40, at(2 * forget - 2), every),
            Duration::from_millis(2 * forget - 2),
            "the gap runs from the last ask"
        );
        assert_eq!(
            warming.asked(40, at(3 * forget - 2), every),
            Duration::ZERO,
            "a gap of FORGET: a new process with the same id"
        );
        // Another app's ask forgets one that went unasked for long too, and its cold mark.
        let base = 4 * forget;
        warming.asked(50, at(base), every);
        warming.read(50, false, Duration::ZERO);
        assert!(warming.warming(50, at(base + 100)).is_some());
        warming.asked(51, at(base + forget), every);
        assert_eq!(warming.warming(50, at(base + forget + 1)), None);
        assert_eq!(
            warming.asked(50, at(base + forget + 2), every),
            Duration::ZERO
        );
        // A gone process is forgotten at the next ask of another app; the asked one never is.
        let gone = |pid| pid != 60;
        warming.asked(60, at(0), every);
        warming.read(60, false, Duration::ZERO);
        warming.asked(61, at(500), gone);
        assert_eq!(warming.warming(60, at(600)), None, "its cold mark too");
        assert_eq!(warming.asked(60, at(700), every), Duration::ZERO);
        assert_eq!(
            warming.asked(61, at(800), |pid| pid == 60),
            Duration::from_millis(300)
        );
        assert_eq!(
            warming.asked(60, at(900), |_| false),
            Duration::from_millis(200),
            "the app asked now is not asked about"
        );
        assert_eq!(
            warming.asked(61, at(1_000), every),
            Duration::ZERO,
            "gone meanwhile"
        );
    }

    #[test]
    fn a_walk_found_something_with_a_selection_or_a_password_field_only() {
        let route = Route {
            start: Start::Focus,
            depth: 0,
        };
        assert!(Walked::Found((), route).found());
        assert!(Walked::<()>::Password.found());
        assert!(!Walked::<()>::Nothing { pattern: false }.found());
        assert!(
            !Walked::<()>::Nothing { pattern: true }.found(),
            "a pattern with no range"
        );
    }

    #[test]
    fn only_firefoxs_text_is_read_paragraph_by_paragraph() {
        assert!(paragraphs_unbroken("Gecko"));
        for framework in ["Chrome", "Win32", "WPF", "XAML", "DirectUI", ""] {
            assert!(!paragraphs_unbroken(framework), "{framework}");
        }
    }

    #[test]
    fn paragraphs_read_apart_join_with_one_line_end_each() {
        let parts = ["Bravo two.", "Charlie three.\r\n", "", "Delta four."];
        assert_eq!(
            joined(parts.map(String::from)),
            "Bravo two.\nCharlie three.\nDelta four."
        );
    }
}
