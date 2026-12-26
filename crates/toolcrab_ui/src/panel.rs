//! A feature's floating panel window: borderless, transparent, never taking the focus, at the
//! bottom centre of the primary display or by the text caret (`PanelPlace`). The feature says
//! each time what it wants (`Wanted`: up or not, the shape it is sized for, the caret anchor);
//! `place` opens, resizes or closes the window to match (`window_step`). Helpers read the app in
//! front (`watch_front`) and the caret (`read_caret`) off the main thread. The panels share one
//! place: each says how firmly it claims it (`claim`) and shows only while it `holds` it; the
//! frame of the one shown there is kept (`shown_panel_frame`). A
//! popup at a text selection (`PopupWindow`, its frame by `selection_frame`) has a window of
//! its own outside that place.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyView, App, AppContext, Bounds, Context, Entity, Global, IntoElement, Render, Styled, Task,
    Window, WindowBounds, WindowHandle, WindowId, WindowKind, WindowOptions, point, px, size,
};
use gpui_component::Root;
use toolcrab_platform::{AppId, Caret, CaretSide, Display, Held, ScreenRect};

/// Space between the panel and the bottom of the visible screen (above the Dock or taskbar).
pub const MARGIN: f64 = 24.0;
/// Space between the panel and the caret's line.
pub const CARET_GAP: f64 = 8.0;
/// Space between a popup at a selection and the selection (or the pointer).
const SELECTION_GAP: f64 = 8.0;
/// How often `watch_front` reads the app in front.
const FRONT_POLL: Duration = Duration::from_millis(250);

/// Where a panel opens; a feature stores it as its config word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelPlace {
    #[default]
    BottomCentre,
    /// By the text caret of the app in front, read once as the panel's work starts; at the
    /// bottom centre where the caret is unknown.
    Caret,
}

impl PanelPlace {
    pub const ALL: [Self; 2] = [Self::BottomCentre, Self::Caret];

    /// The config word.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::BottomCentre => "bottom_centre",
            Self::Caret => "caret",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|place| place.as_config() == word)
    }
}

/// Whether the caret is to be read for a new panel: the user chose it, this session offers it,
/// and the app in front is not Toolcrab, whose own caret means nothing here.
pub fn reads_caret(place: PanelPlace, offered: bool, toolcrab_active: bool) -> bool {
    place == PanelPlace::Caret && offered && !toolcrab_active
}

/// What the panel is placed by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Anchor {
    /// The bottom centre of this visible area; the bottom edge stays whatever the height.
    BottomCentre(ScreenRect),
    /// `side` of `caret`, inside `visible` (the caret's display); the edge toward the caret
    /// stays whatever the height. `caret` is the band kept clear (`caret_clearance`): the
    /// caret's line or its whole one-line field.
    Caret {
        caret: ScreenRect,
        visible: ScreenRect,
        side: CaretSide,
    },
}

/// The frame of a popup of `size` points by a text selection (`near_selection`): `selection` is
/// its rect when the app gives one, `pointer` where the selecting button went up (global
/// points). It is on the display holding `pointer`, or on the primary display (the first of
/// `displays`) when it is off every display; `None` without a display. Its point `lead` points
/// from its left edge goes at `pointer`'s x as far as the selection's edges and the display let
/// it. `side` is the side of the selection it goes on when it can.
pub fn selection_frame(
    selection: Option<ScreenRect>,
    pointer: (f64, f64),
    displays: &[Display],
    size: (f64, f64),
    lead: f64,
    side: CaretSide,
) -> Option<ScreenRect> {
    Some(toolcrab_platform::near_selection(
        selection,
        pointer,
        visible_at(pointer, displays)?,
        size,
        lead,
        SELECTION_GAP,
        side,
    ))
}

/// The frame of a result window of `size` points by a text selection (`below_selection`), at
/// least `floor` points tall: `selection`, `pointer` and the display as for `selection_frame`.
pub fn result_frame(
    selection: Option<ScreenRect>,
    pointer: (f64, f64),
    displays: &[Display],
    size: (f64, f64),
    floor: f64,
) -> Option<ScreenRect> {
    Some(toolcrab_platform::below_selection(
        selection,
        pointer,
        visible_at(pointer, displays)?,
        size,
        SELECTION_GAP,
        floor,
    ))
}

/// The visible area of the display holding `pointer`, else of the primary display (the first of
/// `displays`); `None` without a display.
fn visible_at(pointer: (f64, f64), displays: &[Display]) -> Option<ScreenRect> {
    let at = ScreenRect {
        x: pointer.0,
        y: pointer.1,
        width: 0.0,
        height: 0.0,
    };
    Some(toolcrab_platform::display_under(at, displays)?.visible)
}

/// The caret anchor on the display holding the caret, clear of its one-line field when there
/// is room, on the side where a panel `height` tall fits, so a panel growing up to that height
/// grows away from the caret instead of over it; `None` for an unknown caret or one off every
/// display.
pub fn caret_anchor(caret: Option<Caret>, displays: &[Display], height: f64) -> Option<Anchor> {
    let caret = caret?;
    let visible = toolcrab_platform::display_holding(caret.caret, displays)?.visible;
    let clear = toolcrab_platform::caret_clearance(caret, visible, height, CARET_GAP);
    Some(Anchor::Caret {
        caret: clear,
        visible,
        side: toolcrab_platform::caret_side(clear, visible, height, CARET_GAP),
    })
}

/// The bottom centre of the primary display (the first of `displays`); `None` without one.
pub fn bottom_centre(displays: &[Display]) -> Option<Anchor> {
    displays
        .first()
        .map(|display| Anchor::BottomCentre(display.visible))
}

/// The panel's frame by `anchor` for a window of `size` points.
pub fn frame(anchor: Anchor, size: (f64, f64)) -> ScreenRect {
    match anchor {
        Anchor::BottomCentre(visible) => toolcrab_platform::bottom_centre(visible, size, MARGIN),
        Anchor::Caret {
            caret,
            visible,
            side,
        } => toolcrab_platform::near_caret(caret, visible, size, CARET_GAP, side),
    }
}

/// A feature whose panel shows in the one panel place; one shows at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occupant {
    Dictation,
    Player,
}

/// How firmly an occupant claims the place: the firmest claim shows, the newest of equals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Firmness {
    /// Gives the place to any firmer claim and gets it back when that one ends.
    Yields,
    /// Holds the place against a yielding claim; gives it up to one that takes it, and when an
    /// occupant it hides asks it back (`ask_back`).
    Holds,
    /// Takes the place from every other claim.
    Takes,
}

/// The claims on the one panel place, oldest first.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Claims(Vec<(Occupant, Firmness)>);

impl Claims {
    /// Sets `who`'s claim (`None`: none); a new or changed claim counts as the newest.
    pub fn set(&mut self, who: Occupant, claim: Option<Firmness>) {
        if let Some(firmness) = claim
            && self.0.contains(&(who, firmness))
        {
            return;
        }
        self.0.retain(|(held, _)| *held != who);
        if let Some(firmness) = claim {
            self.0.push((who, firmness));
        }
    }

    /// Whether `who` claims the place.
    pub fn claims(&self, who: Occupant) -> bool {
        self.0.iter().any(|(held, _)| *held == who)
    }

    /// The occupant shown in the place; `None` while nobody claims it.
    pub fn holder(&self) -> Option<Occupant> {
        self.0
            .iter()
            .enumerate()
            .max_by_key(|(at, (_, firmness))| (*firmness, *at))
            .map(|(_, (who, _))| *who)
    }
}

/// Places an occupant's panel again.
type Replace = Rc<dyn Fn(&mut App)>;

/// The one panel place: its claims, how each occupant's window is placed again and how each
/// gives the place up when asked.
#[derive(Default)]
struct Seat {
    claims: Claims,
    replace: Vec<(Occupant, Replace)>,
    give_up: Vec<(Occupant, Replace)>,
    /// The panel window shown at the place and the frame `place` last put it at.
    shown: Option<(WindowId, ScreenRect)>,
}

impl Global for Seat {}

/// The frame (global points) of the panel window shown at the one panel place; `None` while
/// none is open.
pub fn shown_panel_frame(cx: &App) -> Option<ScreenRect> {
    cx.try_global::<Seat>()?.shown.map(|(_, frame)| frame)
}

/// Records `window`, just put at `frame`, as the panel window shown at the place.
fn record_shown(window: WindowHandle<Root>, frame: ScreenRect, cx: &mut App) {
    cx.default_global::<Seat>().shown = Some((window.window_id(), frame));
}

/// Closes the panel window `window`, forgetting it as the one shown if it is.
fn close_panel(window: WindowHandle<Root>, cx: &mut App) {
    let seat = cx.default_global::<Seat>();
    if seat
        .shown
        .is_some_and(|(shown, _)| shown == window.window_id())
    {
        seat.shown = None;
    }
    remove(window, cx);
}

/// Sets how `who`'s panel is placed again when it gets or loses the place. Call once per
/// occupant.
pub fn on_turn(who: Occupant, replace: impl Fn(&mut App) + 'static, cx: &mut App) {
    cx.default_global::<Seat>()
        .replace
        .push((who, Rc::new(replace)));
}

/// Sets how `who` gives the place up when an occupant it hides asks it back (`ask_back`); it
/// ends its claim, now or later. Call once per occupant.
pub fn on_ask_back(who: Occupant, give_up: impl Fn(&mut App) + 'static, cx: &mut App) {
    cx.default_global::<Seat>()
        .give_up
        .push((who, Rc::new(give_up)));
}

/// Asks the place back for `who`, which claims it but another occupant holds: the holder gives
/// it up (`on_ask_back`). Whether `who` was hidden so.
pub fn ask_back(who: Occupant, cx: &mut App) -> bool {
    let Some(seat) = cx.try_global::<Seat>() else {
        return false;
    };
    let Some(holder) = seat
        .claims
        .holder()
        .filter(|holder| *holder != who && seat.claims.claims(who))
    else {
        return false;
    };
    let give_up: Vec<_> = seat
        .give_up
        .iter()
        .filter(|(occupant, _)| *occupant == holder)
        .map(|(_, give_up)| give_up.clone())
        .collect();
    give_up.iter().for_each(|give_up| give_up(cx));
    true
}

/// Sets `who`'s claim on the place (`None`: it shows nothing); every other occupant that got or
/// lost the place by it is placed again, after the caller's turn.
pub fn claim(who: Occupant, claim: Option<Firmness>, cx: &mut App) {
    let seat = cx.default_global::<Seat>();
    let before = seat.claims.holder();
    seat.claims.set(who, claim);
    let after = seat.claims.holder();
    if before == after {
        return;
    }
    let turned: Vec<_> = seat
        .replace
        .iter()
        .filter(|(occupant, _)| *occupant != who && [before, after].contains(&Some(*occupant)))
        .map(|(_, replace)| replace.clone())
        .collect();
    cx.defer(move |cx| turned.iter().for_each(|replace| replace(cx)));
}

/// Whether `who` may show its panel now: it holds the place, or nobody claims it.
pub fn holds(who: Occupant, cx: &App) -> bool {
    cx.try_global::<Seat>()
        .and_then(|seat| seat.claims.holder())
        .is_none_or(|holder| holder == who)
}

/// What `place` does to the panel's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStep {
    Keep,
    Close,
    /// Opens it sized for what it shows now.
    Open,
    /// Resizes it for what it shows now.
    Resize,
}

/// The step for a panel that is to be `visible` in `shape`, with its window `open` (in the shape
/// it was sized for) or not, and the caret still being read or not.
pub fn window_step<S: PartialEq>(
    visible: bool,
    open: Option<S>,
    caret_pending: bool,
    shape: S,
) -> WindowStep {
    match (visible, open) {
        (false, Some(_)) => WindowStep::Close,
        (true, None) if !caret_pending => WindowStep::Open,
        (true, Some(sized_for)) if sized_for != shape => WindowStep::Resize,
        _ => WindowStep::Keep,
    }
}

/// A panel's window while it is open, with the shape `S` it was sized for and the frame it was
/// placed at. Kept by the feature (in its global) and handed to `place` through an accessor.
pub struct PanelWindow<S> {
    open: Option<(WindowHandle<Root>, S, ScreenRect)>,
    /// A failure to open or place it was logged; later ones are not.
    logged: bool,
}

impl<S> Default for PanelWindow<S> {
    fn default() -> Self {
        Self {
            open: None,
            logged: false,
        }
    }
}

impl<S> PanelWindow<S> {
    /// The open window; `None` while it is closed.
    pub fn handle(&self) -> Option<WindowHandle<Root>> {
        self.open.as_ref().map(|(window, _, _)| *window)
    }

    /// The frame (global points) the open window was last placed at; `None` while it is closed.
    pub fn frame(&self) -> Option<ScreenRect> {
        self.open.as_ref().map(|(_, _, frame)| *frame)
    }

    /// Closes the window if it is open; whether a failure was logged is kept.
    pub fn close(&mut self, cx: &mut App) {
        if let Some((window, _, _)) = self.open.take() {
            close_panel(window, cx);
        }
    }
}

/// What a feature wants of its panel's window now.
#[derive(Debug, Clone, Copy)]
pub struct Wanted<S> {
    pub visible: bool,
    /// What the window is to be sized for; a change resizes it.
    pub shape: S,
    /// `shape`'s size in points.
    pub size: (f64, f64),
    /// The caret anchor read for the panel; `None` places it by `bottom_centre`.
    pub caret: Option<Anchor>,
    /// The caret is still being read: the window waits for it before it opens.
    pub caret_pending: bool,
}

/// Opens, resizes or closes the window `slot` gives as `wanted` says (`window_step`), showing
/// `view` once it opens. Without a display or a view, or where the window cannot be opened or
/// placed, it stays as it is; the first such failure is logged, naming the panel `name`.
pub fn place<S: Copy + PartialEq>(
    slot: fn(&mut App) -> &mut PanelWindow<S>,
    wanted: Wanted<S>,
    view: Option<AnyView>,
    name: &str,
    cx: &mut App,
) {
    let current = slot(cx);
    let open = current.open.as_ref().map(|(_, shape, _)| *shape);
    let window = current.handle();
    let anchor = || {
        wanted
            .caret
            .or_else(|| bottom_centre(&toolcrab_platform::displays()))
    };
    match window_step(wanted.visible, open, wanted.caret_pending, wanted.shape) {
        WindowStep::Keep => {}
        WindowStep::Close => {
            if let Some((window, _, _)) = slot(cx).open.take() {
                close_panel(window, cx);
            }
        }
        WindowStep::Open => {
            let (Some(anchor), Some(view)) = (anchor(), view) else {
                return;
            };
            let frame = frame(anchor, wanted.size);
            match open_window(frame, view, false, Held::default(), cx) {
                Ok((window, _)) => {
                    slot(cx).open = Some((window, wanted.shape, frame));
                    record_shown(window, frame, cx);
                }
                Err(error) => log_once(&mut slot(cx).logged, &error, name),
            }
        }
        WindowStep::Resize => {
            let (Some(anchor), Some(window)) = (anchor(), window) else {
                return;
            };
            let frame = frame(anchor, wanted.size);
            match put(window, frame, false, Held::default(), cx) {
                Ok(()) => {
                    slot(cx).open = Some((window, wanted.shape, frame));
                    record_shown(window, frame, cx);
                }
                Err(error) => log_once(&mut slot(cx).logged, &error, name),
            }
        }
    }
}

/// Logs the failure to show the window `name` unless `logged` says one was.
fn log_once(logged: &mut bool, error: &anyhow::Error, name: &str) {
    if !*logged {
        *logged = true;
        log::error!("cannot show the {name}: {error:#}");
    }
}

/// A popup window outside the one panel place, such as a pill at a text selection: it claims
/// nothing, so the panels keep their place, and like them it never takes the focus nor makes
/// Toolcrab the active app. Kept by its feature; its size comes from the caller each time.
#[derive(Default)]
pub struct PopupWindow {
    open: Option<Popup>,
    /// A failure to open or place it was logged; later ones are not.
    logged: bool,
    /// The pointer passes through the window to what is under it, and it is in front of the
    /// other popups and panels (`passing_pointer`).
    passes_pointer: bool,
    /// Where the window's last picture stays while its frame changes (`hold`).
    held: Held,
}

struct Popup {
    window: WindowHandle<Root>,
    shell: Entity<Shell>,
    frame: ScreenRect,
}

impl PopupWindow {
    /// A popup the pointer passes through, as if it were not there: it takes no click and no
    /// hover, so it only shows something, such as a tooltip. It is in front of the other popups
    /// and panels (`toolcrab_platform::set_tip_frame`).
    pub fn passing_pointer() -> Self {
        Self {
            passes_pointer: true,
            ..Self::default()
        }
    }

    /// Keeps the window's last picture at `held` while a later `show` changes its frame, until
    /// the view is drawn at the new size: the place the view lays its content out from.
    pub fn hold(&mut self, held: Held) {
        self.held = held;
    }

    /// Shows `view` at `frame` (global points, as `selection_frame` gives); while it is up, the
    /// same window moves there and shows `view` instead, and a window that cannot be placed
    /// (closed from outside) gives way to a new one. Where no window can be opened or placed it
    /// is closed; the first such failure is logged, naming the popup `name`. Not to be called
    /// from a handler of the popup's own window, where that window cannot be placed.
    pub fn show(&mut self, frame: ScreenRect, view: AnyView, name: &str, cx: &mut App) {
        let shown = match self.open.take() {
            Some(open) => {
                open.shell.update(cx, |shell, cx| {
                    shell.view = view.clone();
                    cx.notify();
                });
                match put(open.window, frame, self.passes_pointer, self.held, cx) {
                    Ok(()) => Ok((open.window, open.shell)),
                    Err(_) => {
                        cx.defer(move |cx| remove(open.window, cx));
                        open_window(frame, view, self.passes_pointer, self.held, cx)
                    }
                }
            }
            None => open_window(frame, view, self.passes_pointer, self.held, cx),
        };
        let shown = shown.and_then(|(window, shell)| {
            if !self.passes_pointer {
                return Ok((window, shell));
            }
            let passed = window
                .update(cx, |_, window, _| {
                    toolcrab_platform::set_input_zone(window, None)
                })
                .and_then(|passed| passed);
            match passed {
                Ok(()) => Ok((window, shell)),
                Err(error) => {
                    cx.defer(move |cx| remove(window, cx));
                    Err(error)
                }
            }
        });
        match shown {
            Ok((window, shell)) => {
                self.open = Some(Popup {
                    window,
                    shell,
                    frame,
                })
            }
            Err(error) => log_once(&mut self.logged, &error, name),
        }
    }

    /// Closes the window if it is up. It may be called from the popup's own handlers: the window
    /// goes away at the end of the current update.
    pub fn close(&mut self, cx: &mut App) {
        if let Some(open) = self.open.take() {
            // GPUI holds a window out of reach while it handles that window's event.
            cx.defer(move |cx| remove(open.window, cx));
        }
    }

    /// Whether the point `at` (global points) is inside the window while it is up.
    pub fn contains(&self, at: (f64, f64)) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.frame.contains(at))
    }
}

/// Opens a panel window showing `view` at `frame`, with the shell around the view, placed as
/// `put` says; a window that cannot be placed is closed again.
fn open_window(
    frame: ScreenRect,
    view: AnyView,
    raised: bool,
    held: Held,
    cx: &mut App,
) -> anyhow::Result<(WindowHandle<Root>, Entity<Shell>)> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(frame.x as f32), px(frame.y as f32)),
            size(px(frame.width as f32), px(frame.height as f32)),
        ))),
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: false,
        // macOS shows it when it is placed (`set_panel_frame`), not at the first frame's spot.
        show: !cfg!(target_os = "macos"),
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: crate::glass::look(crate::glass::Place::Shaped).window,
        ..Default::default()
    };
    let shell = cx.new(|_| Shell {
        view,
        capture: crate::capture::Flag::default(),
    });
    let window = cx.open_window(options, |window, cx| {
        crate::glass::mask::start(crate::glass::Place::Shaped, window, cx);
        // The root paints the theme background over the whole window; the corners stay clear.
        cx.new(|cx| {
            crate::paste::report_focus(window, cx);
            Root::new(shell.clone(), window, cx).bg(gpui::transparent_black())
        })
    })?;
    if let Err(error) = put(window, frame, raised, held, cx) {
        remove(window, cx);
        return Err(error);
    }
    Ok((window, shell))
}

/// A panel window's content: the feature's view, the window hidden from capture as
/// `[general] hide_from_capture` says (a panel shows no clipboard history).
struct Shell {
    view: AnyView,
    capture: crate::capture::Flag,
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if cx.has_global::<crate::host::Host>() {
            let mode = crate::capture::mode_of(
                crate::host::settings(cx),
                crate::host::loaded_at_start(cx),
            );
            self.capture.apply(mode, false, window);
        }
        self.view.clone()
    }
}

fn remove(window: WindowHandle<Root>, cx: &mut App) {
    if let Err(error) = window.update(cx, |_, window, _| window.remove_window()) {
        log::warn!("cannot close a panel window: {error:#}");
    }
}

/// Places `window` at `frame`, in front of the other panels when `raised`
/// (`toolcrab_platform::set_tip_frame`), its last picture `held` until it is drawn again, and
/// lays it out for its new size.
fn put(
    window: WindowHandle<Root>,
    frame: ScreenRect,
    raised: bool,
    held: Held,
    cx: &mut App,
) -> anyhow::Result<()> {
    window
        .update(cx, |_, window, cx| {
            if raised {
                toolcrab_platform::set_tip_frame(window, frame, held)?;
            } else {
                toolcrab_platform::set_panel_frame(window, frame, held)?;
            }
            // Windows reports the new size synchronously, while this update holds the app, so
            // GPUI's resize handler cannot run and would keep laying out the old size. macOS
            // places the window on the next turn, and GPUI's handler then runs.
            #[cfg(not(target_os = "macos"))]
            window.bounds_changed(cx);
            #[cfg(target_os = "macos")]
            let _ = cx;
            Ok(())
        })
        .and_then(|placed| placed)
}

/// Reads the app in front every `FRONT_POLL` and hands it to `on_front`, until the task is dropped.
pub fn watch_front(cx: &mut App, on_front: impl Fn(Option<AppId>, &mut App) + 'static) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(FRONT_POLL).await;
            // Off the main thread: on X11 this asks the X server.
            let front = cx
                .background_executor()
                .spawn(async { toolcrab_platform::frontmost_app() })
                .await;
            cx.update(|cx| on_front(front, cx));
        }
    })
}

/// Reads the caret once and hands its anchor for a panel up to `height` tall (`caret_anchor`)
/// to `done`; dropping the task drops the read.
pub fn read_caret(
    height: f64,
    cx: &mut App,
    done: impl FnOnce(Option<Anchor>, &mut App) + 'static,
) -> Task<()> {
    cx.spawn(async move |cx| {
        // Off the main thread: it asks the focused app, which may be slow.
        let caret = cx
            .background_executor()
            .spawn(async { toolcrab_platform::caret() })
            .await;
        cx.update(|cx| {
            done(
                caret_anchor(caret, &toolcrab_platform::displays(), height),
                cx,
            )
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_platform::DisplayId;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// A display with a 25-point menu bar along its top.
    fn display(id: u64, frame: ScreenRect) -> Display {
        Display {
            id: DisplayId(id),
            frame,
            visible: ScreenRect {
                y: frame.y + 25.0,
                height: frame.height - 25.0,
                ..frame
            },
            scale: 2.0,
        }
    }

    /// A caret the app gives without its field.
    fn line(caret: ScreenRect) -> Option<Caret> {
        Some(Caret { caret, field: None })
    }

    const HEIGHT: f64 = 144.0;

    #[test]
    fn the_panel_place_words_round_trip_and_bottom_centre_is_the_default() {
        for place in PanelPlace::ALL {
            assert_eq!(PanelPlace::from_config(place.as_config()), Some(place));
        }
        assert_eq!(PanelPlace::default(), PanelPlace::BottomCentre);
        assert_eq!(PanelPlace::from_config("Caret"), None, "words are exact");
        assert_eq!(PanelPlace::from_config(""), None);
    }

    #[test]
    fn the_caret_is_read_only_when_chosen_offered_and_another_app_is_in_front() {
        assert!(reads_caret(PanelPlace::Caret, true, false));
        assert!(!reads_caret(PanelPlace::Caret, false, false), "not offered");
        assert!(
            !reads_caret(PanelPlace::Caret, true, true),
            "Toolcrab in front"
        );
        for offered in [false, true] {
            for active in [false, true] {
                assert!(!reads_caret(PanelPlace::BottomCentre, offered, active));
            }
        }
    }

    #[test]
    fn the_caret_anchor_takes_the_display_holding_the_caret_or_none() {
        let desk = [
            display(1, rect(0.0, 0.0, 1280.0, 800.0)),
            display(2, rect(-1920.0, -280.0, 1920.0, 1080.0)),
        ];
        let caret = rect(-900.0, 300.0, 2.0, 18.0);
        assert_eq!(
            caret_anchor(line(caret), &desk, HEIGHT),
            Some(Anchor::Caret {
                caret,
                visible: desk[1].visible,
                side: CaretSide::Below,
            })
        );
        assert_eq!(caret_anchor(None, &desk, HEIGHT), None, "unknown");
        assert_eq!(
            caret_anchor(line(rect(5000.0, 300.0, 2.0, 18.0)), &desk, HEIGHT),
            None,
            "off every display"
        );
        assert_eq!(caret_anchor(line(caret), &[], HEIGHT), None);
    }

    #[test]
    fn a_caret_on_the_seam_of_two_displays_belongs_to_the_one_right_of_it() {
        let desk = [
            display(1, rect(0.0, 0.0, 1280.0, 800.0)),
            display(2, rect(1280.0, 0.0, 1920.0, 1080.0)),
        ];
        let visible_of = |caret: ScreenRect| match caret_anchor(line(caret), &desk, HEIGHT) {
            Some(Anchor::Caret { visible, .. }) => visible,
            other => panic!("{other:?}"),
        };
        // The caret's centre decides: 1279 + 2 / 2 is the second display's left edge.
        assert_eq!(visible_of(rect(1279.0, 300.0, 2.0, 18.0)), desk[1].visible);
        assert_eq!(visible_of(rect(1278.0, 300.0, 2.0, 18.0)), desk[0].visible);
        assert_eq!(
            visible_of(rect(-1.0, 300.0, 2.0, 18.0)),
            desk[0].visible,
            "left edge"
        );
    }

    #[test]
    fn a_display_without_size_holds_no_caret() {
        let desk = [display(1, rect(0.0, 0.0, 0.0, 0.0))];
        assert_eq!(
            caret_anchor(line(rect(0.0, 0.0, 2.0, 18.0)), &desk, HEIGHT),
            None
        );
        assert_eq!(
            caret_anchor(line(rect(-1.0, -9.0, 2.0, 18.0)), &desk, HEIGHT),
            None
        );
    }

    #[test]
    fn the_caret_side_is_the_one_where_the_whole_height_fits() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        let side_at = |bottom: f64, height: f64| match caret_anchor(
            line(rect(100.0, bottom - 18.0, 2.0, 18.0)),
            &desk,
            height,
        ) {
            Some(Anchor::Caret { side, .. }) => side,
            other => panic!("{other:?}"),
        };
        let fits = 800.0 - CARET_GAP - HEIGHT;
        assert_eq!(side_at(fits, HEIGHT), CaretSide::Below, "exactly fits");
        assert_eq!(
            side_at(fits + 1.0, HEIGHT),
            CaretSide::Above,
            "one point short"
        );
        assert_eq!(
            side_at(fits + 1.0, HEIGHT - 1.0),
            CaretSide::Below,
            "a lower panel"
        );
        assert_eq!(side_at(400.0, HEIGHT), CaretSide::Below, "mid screen");
    }

    #[test]
    fn the_caret_anchor_clears_a_one_line_field_where_the_panel_fits() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        let caret = rect(400.0, 508.0, 2.0, 18.0);
        let field = rect(380.0, 500.0, 600.0, 36.0);
        let anchor = caret_anchor(
            Some(Caret {
                caret,
                field: Some(field),
            }),
            &desk,
            HEIGHT,
        );
        assert_eq!(
            anchor,
            Some(Anchor::Caret {
                caret: rect(400.0, 500.0, 2.0, 36.0),
                visible: desk[0].visible,
                side: CaretSide::Below,
            })
        );
    }

    #[test]
    fn the_bottom_centre_is_that_of_the_first_display() {
        assert_eq!(bottom_centre(&[]), None, "no display");
        let desk = [
            display(7, rect(1280.0, 0.0, 1920.0, 1080.0)),
            display(1, rect(0.0, 0.0, 1280.0, 800.0)),
        ];
        assert_eq!(
            bottom_centre(&desk),
            Some(Anchor::BottomCentre(desk[0].visible)),
            "the primary display comes first, wherever it is"
        );
    }

    #[test]
    fn at_the_bottom_centre_the_frame_is_centred_over_the_margin_and_stays_on_the_screen() {
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let at = Anchor::BottomCentre(visible);
        assert_eq!(frame(at, (464.0, 40.0)), rect(408.0, 736.0, 464.0, 40.0));
        assert_eq!(
            frame(at, (2000.0, 900.0)),
            visible,
            "larger than the screen: shrunk to it, the margin gone"
        );
        let tight = frame(at, (464.0, 760.0));
        assert_eq!(tight.y, visible.y, "the margin gives way before the size");
        assert_eq!(tight.height, 760.0);
        let none = rect(10.0, 20.0, 0.0, 0.0);
        assert_eq!(
            frame(Anchor::BottomCentre(none), (464.0, 40.0)),
            none,
            "a visible area without size gives a frame without size"
        );
    }

    #[test]
    fn by_the_caret_the_frame_keeps_the_edge_toward_it_and_stays_on_the_screen() {
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let caret = rect(100.0, 300.0, 2.0, 18.0);
        let by = |caret, side| Anchor::Caret {
            caret,
            visible,
            side,
        };
        let below = frame(by(caret, CaretSide::Below), (464.0, 40.0));
        assert_eq!(below, rect(100.0, 326.0, 464.0, 40.0));
        let above = frame(by(caret, CaretSide::Above), (464.0, 40.0));
        assert_eq!(above.y + above.height, 292.0);
        let right = frame(
            by(rect(1270.0, 300.0, 2.0, 18.0), CaretSide::Below),
            (464.0, 40.0),
        );
        assert_eq!(
            right.x + right.width,
            1280.0,
            "pushed back from the right edge"
        );
        let low = frame(
            by(rect(100.0, 780.0, 2.0, 18.0), CaretSide::Below),
            (464.0, 40.0),
        );
        assert_eq!(
            low.y + low.height,
            800.0,
            "pushed back up from the bottom edge"
        );
    }

    #[test]
    fn the_selection_frame_is_on_the_display_holding_the_pointer_else_the_primary() {
        let desk = [
            display(1, rect(0.0, 0.0, 1280.0, 800.0)),
            display(2, rect(-1920.0, -280.0, 1920.0, 1080.0)),
        ];
        let lines = Some(rect(-900.0, 300.0, 400.0, 36.0));
        // On the primary the selection would count as none and the frame be pushed to x 0.
        assert_eq!(
            selection_frame(
                lines,
                (-700.0, 320.0),
                &desk,
                (180.0, 36.0),
                18.0,
                CaretSide::Above
            ),
            Some(rect(-718.0, 256.0, 180.0, 36.0))
        );
        assert_eq!(
            selection_frame(
                None,
                (5000.0, 300.0),
                &desk,
                (180.0, 36.0),
                18.0,
                CaretSide::Above
            ),
            Some(rect(1100.0, 256.0, 180.0, 36.0)),
            "off every display: the primary"
        );
        assert_eq!(
            selection_frame(
                lines,
                (10.0, 10.0),
                &[],
                (180.0, 36.0),
                18.0,
                CaretSide::Above
            ),
            None
        );
    }

    #[test]
    fn by_a_selection_the_frame_sits_above_it_with_its_lead_at_the_pointer_in_either_size() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        assert_eq!(desk[0].visible, rect(0.0, 25.0, 1280.0, 775.0));
        let at = |selection, pointer, size, lead| {
            selection_frame(selection, pointer, &desk, size, lead, CaretSide::Above)
        };
        let lines = Some(rect(300.0, 400.0, 600.0, 40.0));
        assert_eq!(
            at(lines, (500.0, 420.0), (180.0, 36.0), 18.0),
            Some(rect(482.0, 356.0, 180.0, 36.0))
        );
        assert_eq!(
            at(lines, (500.0, 420.0), (260.0, 52.0), 27.0),
            Some(rect(473.0, 340.0, 260.0, 52.0))
        );
        assert_eq!(
            at(None, (1275.0, 30.0), (180.0, 36.0), 18.0),
            Some(rect(1100.0, 38.0, 180.0, 36.0)),
            "no room above the pointer: below it, pushed in from the right edge"
        );
    }

    #[test]
    fn preferring_below_the_frame_sits_under_the_selection() {
        let desk = [display(1, rect(0.0, 0.0, 1280.0, 800.0))];
        let lines = Some(rect(300.0, 400.0, 600.0, 40.0));
        assert_eq!(
            selection_frame(
                lines,
                (500.0, 420.0),
                &desk,
                (180.0, 36.0),
                18.0,
                CaretSide::Below
            ),
            Some(rect(482.0, 448.0, 180.0, 36.0)),
            "the gap under the selection's bottom edge"
        );
    }

    #[test]
    fn the_result_frame_is_on_the_display_holding_the_pointer_else_the_primary() {
        let desk = [
            display(1, rect(0.0, 0.0, 1280.0, 800.0)),
            display(2, rect(-1920.0, -280.0, 1920.0, 1080.0)),
        ];
        let lines = Some(rect(-900.0, 300.0, 400.0, 36.0));
        assert_eq!(
            result_frame(lines, (-700.0, 320.0), &desk, (420.0, 260.0), 120.0),
            Some(rect(-910.0, 344.0, 420.0, 260.0)),
            "below the selection, centred over it"
        );
        assert_eq!(
            result_frame(None, (5000.0, 300.0), &desk, (420.0, 260.0), 120.0),
            Some(rect(860.0, 308.0, 420.0, 260.0)),
            "off every display: the primary"
        );
        assert_eq!(
            result_frame(lines, (10.0, 10.0), &[], (420.0, 260.0), 120.0),
            None
        );
    }

    #[test]
    fn a_popup_holds_its_last_picture_at_the_bottom_centre_until_its_owner_says_otherwise() {
        for popup in [PopupWindow::default(), PopupWindow::passing_pointer()] {
            assert_eq!(popup.held, Held::BottomCentre);
        }
        let mut popup = PopupWindow::default();
        popup.hold(Held::TopLeft);
        assert_eq!(popup.held, Held::TopLeft);
    }

    #[test]
    fn nothing_is_inside_a_popup_that_is_not_up() {
        assert!(!PopupWindow::default().contains((150.0, 210.0)));
    }

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::Empty
        }
    }

    #[gpui::test]
    fn a_show_that_cannot_place_the_popup_leaves_no_window_logs_once_and_claims_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        // The test platform's windows have no native handle, so placing one fails.
        let mut popup = PopupWindow::default();
        cx.update(|cx| {
            claim(Occupant::Dictation, Some(Firmness::Holds), cx);
            for _ in 0..2 {
                let view: AnyView = cx.new(|_| Blank).into();
                popup.show(rect(100.0, 200.0, 180.0, 36.0), view, "test popup", cx);
                assert!(!popup.contains((150.0, 210.0)), "not up");
            }
        });
        cx.run_until_parked();
        assert!(popup.logged, "the failure is logged");
        cx.update(|cx| {
            assert_eq!(cx.windows().len(), 0, "the window opened is closed again");
            assert!(holds(Occupant::Dictation, cx));
            assert!(!holds(Occupant::Player, cx));
            let mut held = Claims::default();
            held.set(Occupant::Dictation, Some(Firmness::Holds));
            assert_eq!(cx.global::<Seat>().claims, held, "the popup claims nothing");
        });
    }

    struct Slot(PanelWindow<u8>);

    impl Global for Slot {}

    fn slot(cx: &mut App) -> &mut PanelWindow<u8> {
        &mut cx.global_mut::<Slot>().0
    }

    #[gpui::test]
    fn a_panel_window_gives_the_frame_it_is_at_and_none_once_closed(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let visible = rect(0.0, 25.0, 1280.0, 775.0);
        let wanted = |visible_now| Wanted {
            visible: visible_now,
            shape: 1u8,
            size: (200.0, 100.0),
            caret: Some(Anchor::BottomCentre(visible)),
            caret_pending: false,
        };
        cx.update(|cx| {
            cx.set_global(Slot(PanelWindow::default()));
            let view: AnyView = cx.new(|_| Blank).into();
            place(slot, wanted(true), Some(view), "test panel", cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            // The test platform's windows have no native handle, so placing one fails.
            assert_eq!(slot(cx).frame(), None, "not placed: no frame");
            let at = frame(Anchor::BottomCentre(visible), (200.0, 100.0));
            let view: AnyView = cx.new(|_| Blank).into();
            let window = cx
                .open_window(WindowOptions::default(), |window, cx| {
                    cx.new(|cx| Root::new(view, window, cx))
                })
                .expect("opened");
            slot(cx).open = Some((window, 1, at));
            assert_eq!(slot(cx).frame(), Some(at));
            place(slot, wanted(false), None, "test panel", cx);
            assert_eq!(slot(cx).frame(), None, "closed");
        });
    }

    #[gpui::test]
    fn the_shown_panel_frame_is_kept_until_its_own_window_closes(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let wanted = Wanted {
            visible: false,
            shape: 1u8,
            size: (200.0, 100.0),
            caret: None,
            caret_pending: false,
        };
        let at = rect(540.0, 676.0, 200.0, 100.0);
        cx.update(|cx| {
            assert_eq!(shown_panel_frame(cx), None, "nothing placed");
            cx.set_global(Slot(PanelWindow::default()));
            let mut open = || {
                let view: AnyView = cx.new(|_| Blank).into();
                cx.open_window(WindowOptions::default(), |window, cx| {
                    cx.new(|cx| Root::new(view, window, cx))
                })
                .expect("opened")
            };
            let (first, other) = (open(), open());
            // The test platform cannot place a window: put as `place` puts one.
            slot(cx).open = Some((first, 1, at));
            record_shown(first, at, cx);
            assert_eq!(shown_panel_frame(cx), Some(at));
            close_panel(other, cx);
            assert_eq!(shown_panel_frame(cx), Some(at), "another window closed");
            place(slot, wanted, None, "test panel", cx);
            assert_eq!(shown_panel_frame(cx), None, "its window closed");
        });
    }

    #[test]
    fn the_firmest_claim_holds_the_place_the_newest_of_equals() {
        use Firmness::*;
        use Occupant::*;
        let mut claims = Claims::default();
        assert_eq!(claims.holder(), None, "nobody claims it");
        claims.set(Dictation, Some(Yields));
        assert_eq!(claims.holder(), Some(Dictation), "alone, even yielding");
        claims.set(Player, Some(Holds));
        assert_eq!(
            claims.holder(),
            Some(Player),
            "a review yields to the player"
        );
        claims.set(Dictation, Some(Takes));
        assert_eq!(claims.holder(), Some(Dictation), "a recording takes it");
        claims.set(Dictation, None);
        assert_eq!(claims.holder(), Some(Player), "back to the one left");
        claims.set(Player, None);
        assert_eq!(claims.holder(), None);
        claims.set(Player, None);
        assert_eq!(claims, Claims::default(), "ending no claim changes nothing");
    }

    #[test]
    fn among_equal_claims_a_changed_one_counts_as_newest_and_a_repeated_one_does_not() {
        use Firmness::*;
        use Occupant::*;
        let mut claims = Claims::default();
        claims.set(Dictation, Some(Holds));
        claims.set(Player, Some(Holds));
        assert_eq!(claims.holder(), Some(Player), "the newest of equals");
        claims.set(Dictation, Some(Holds));
        assert_eq!(claims.holder(), Some(Player), "said again, still older");
        claims.set(Dictation, Some(Yields));
        claims.set(Dictation, Some(Holds));
        assert_eq!(claims.holder(), Some(Dictation), "changed, so newer");
    }

    #[gpui::test]
    fn a_change_of_holder_places_the_other_occupant_again(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;
        let placed: Rc<RefCell<Vec<(Occupant, bool)>>> = Rc::default();
        cx.update(|cx| {
            assert!(holds(Occupant::Player, cx), "no place yet: anyone may show");
            for who in [Occupant::Dictation, Occupant::Player] {
                let placed = placed.clone();
                on_turn(
                    who,
                    move |cx| placed.borrow_mut().push((who, holds(who, cx))),
                    cx,
                );
            }
            claim(Occupant::Dictation, Some(Firmness::Yields), cx);
        });
        cx.run_until_parked();
        assert_eq!(*placed.borrow(), [], "the claimer places itself");
        cx.update(|cx| claim(Occupant::Player, Some(Firmness::Holds), cx));
        cx.run_until_parked();
        assert_eq!(*placed.borrow(), [(Occupant::Dictation, false)], "hidden");
        cx.update(|cx| {
            assert!(holds(Occupant::Player, cx));
            claim(Occupant::Player, Some(Firmness::Holds), cx);
        });
        cx.run_until_parked();
        assert_eq!(placed.borrow().len(), 1, "no change, no placing");
        cx.update(|cx| claim(Occupant::Player, None, cx));
        cx.run_until_parked();
        assert_eq!(placed.borrow()[1], (Occupant::Dictation, true), "back");
    }

    #[gpui::test]
    fn a_hidden_occupant_asks_the_place_back_and_gets_it_once_the_holder_gives_it_up(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;
        let placed: Rc<RefCell<Vec<bool>>> = Rc::default();
        let asked: Rc<RefCell<u32>> = Rc::default();
        cx.update(|cx| {
            assert!(!ask_back(Occupant::Dictation, cx), "no place yet");
            let placed = placed.clone();
            on_turn(
                Occupant::Dictation,
                move |cx| placed.borrow_mut().push(holds(Occupant::Dictation, cx)),
                cx,
            );
            let asked = asked.clone();
            on_ask_back(
                Occupant::Player,
                move |cx| {
                    *asked.borrow_mut() += 1;
                    claim(Occupant::Player, None, cx);
                },
                cx,
            );
            claim(Occupant::Dictation, Some(Firmness::Yields), cx);
            assert!(!ask_back(Occupant::Dictation, cx), "shown: nothing to ask");
            assert!(!ask_back(Occupant::Player, cx), "no claim: nothing to ask");
            claim(Occupant::Player, Some(Firmness::Holds), cx);
        });
        cx.run_until_parked();
        assert_eq!(*placed.borrow(), [false], "hidden by the player");
        assert_eq!(*asked.borrow(), 0);
        cx.update(|cx| assert!(ask_back(Occupant::Dictation, cx)));
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), 1, "the holder gave it up");
        assert_eq!(*placed.borrow(), [false, true], "shown again");
        cx.update(|cx| assert!(!ask_back(Occupant::Dictation, cx), "held again"));
        assert_eq!(*asked.borrow(), 1);
    }

    #[test]
    fn the_window_step_follows_visibility_the_open_shape_and_the_caret_read() {
        use WindowStep::*;
        for pending in [false, true] {
            assert_eq!(
                window_step(false, None, pending, 1),
                Keep,
                "nothing to close"
            );
            assert_eq!(window_step(false, Some(1), pending, 1), Close);
            assert_eq!(window_step(false, Some(2), pending, 1), Close);
            assert_eq!(window_step(true, Some(1), pending, 1), Keep);
            assert_eq!(
                window_step(true, Some(2), pending, 1),
                Resize,
                "the caret is read once open"
            );
        }
        assert_eq!(window_step(true, None, false, 1), Open);
        assert_eq!(
            window_step(true, None, true, 1),
            Keep,
            "waits for the caret"
        );
    }
}
