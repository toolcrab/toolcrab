//! The island window (gpui + gpui-component).
//!
//! Window strategy: one transparent, non-activating panel at the top of the screen, sized for the
//! largest open shape, that stays open for the whole run; the black shape is drawn and animated
//! inside it, so no window resize happens per frame. Clicks on the transparent part must reach the
//! apps below, so the window takes the pointer only on the shape's zone
//! ([`toolcrab_platform::set_input_zone`]). Pointer position comes from system-wide mouse monitors
//! where the system has them ([`toolcrab_platform::Capability::GlobalPointer`]: they work while the
//! app is inactive and need no permission), else from the window's own mouse events, which arrive
//! only on the zone.

use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::prelude::*;
use gpui::{
    AnyWindowHandle, App, Bounds, Context, FocusHandle, KeyBinding, Task, WeakEntity, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, canvas, div, point, px, size,
};
use gpui_component::button::{ButtonCustomVariant, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, Root, Sizable, h_flex, v_flex};
use toolcrab_core::notice::{
    Attention, Detail, Glance, Glyph, Label, Notice, Notifier, Pulse, Target, Tone,
};
use toolcrab_platform::{
    BlurMask, BlurOutline, BlurStep, ModifierKey, PointerEvent, PointerWatch, ScreenWatch,
    is_unsupported,
};
use toolcrab_ui::attention::{Choice, Item as AttentionItem, State};
use toolcrab_ui::clicks::OnFirstClick as _;
use toolcrab_ui::sortable::{Sortable, arrange};
use toolcrab_ui::{
    CloseSection, DebugLog, Lucide, QuickItem, QuickShape, Section, ShowSection, glass, opener,
    quick_strip_height, tokens,
};

use crate::service::board::{Board, Item};
use crate::service::geometry::{
    EarContent, EarLayout, FrameState, Paint, PathStep, Place, Rect, Screen, Shape, Sides,
    black_shapes, card_edge, card_outline, closed_zone, ear_side, ears_target, expanded_width,
    outline, paint, painted_bounds, pointer_zone, press_place, ring_arc, strip_edge, strip_marks,
    top_clearance, window_frame,
};
use crate::service::machine::{Effect, Event, Machine, Phase};
use crate::service::spring::{Animated, Motion, Spring, Time};
use crate::service::tuning::*;
use attention::{Breath, MarkLook, Palette, PulseClock, Source};

mod attention;

const CONTEXT: &str = "Island";

actions!(
    island,
    [
        /// Close the island.
        CloseIsland,
        /// Show the next section.
        NextSection,
    ]
);

/// Registers the island's keys. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", CloseIsland, Some(CONTEXT)),
        KeyBinding::new("ctrl-tab", NextSection, Some(CONTEXT)),
    ]);
}

/// Builds the sections of the running features for one opening of the island. `close`
/// collapses the island (a section calls it after an entry was chosen); the log is given only
/// with `TOOLCRAB_DEBUG_ISLAND=1`.
pub type BuildSections =
    Rc<dyn Fn(CloseSection, Option<DebugLog>, &mut Window, &mut App) -> Vec<Section>>;

/// Opens the settings page that chooses the island's sections.
pub type OpenSettings = Rc<dyn Fn(&mut App)>;

/// Opens the section with this feature id in the app's main window.
pub type OpenInWindow = Rc<dyn Fn(&'static str, &mut App)>;

/// Does what a click in an error row asks for that the island cannot do itself: an action other
/// than showing one of its tabs ([`row_click`]), or Dismiss.
pub type RunChoice = Rc<dyn Fn(AttentionItem, Choice, &mut App)>;

/// The app's attention items now; asked again only at an opening and after [`Island::redraw`] (or a
/// new source).
pub type AttentionSource = Rc<dyn Fn(&App) -> toolcrab_ui::attention::Attention>;

/// Asked before hover may open the island (false while the tray popover is open).
pub type HoverAllowed = Rc<dyn Fn(&App) -> bool>;

/// Called when the island opens.
pub type OnOpen = Rc<dyn Fn(&mut App)>;

/// Saves a new order of the shown tabs or quick items (ids in the new order).
pub type SaveOrder = Rc<dyn Fn(Vec<gpui::SharedString>, &mut App)>;

/// Builds the quick-strip items shown in the island, for one opening (or after [`Island::reload`]
/// or [`Island::reload_quick`]); the [`ShowSection`] opens one of the island's tabs.
pub type BuildQuick = Rc<dyn Fn(ShowSection, &mut App) -> Vec<QuickItem>>;

/// The widget panel of one opening, drawn between the quick strip and the tabs: its view and its
/// height with the divider and the gap below it ([`toolcrab_ui::widget_panel_height`]).
pub struct Panel {
    pub view: gpui::AnyView,
    pub height: f32,
}

/// Builds the widget panel with the quick strip (`None`: no panel); the [`ShowSection`] opens one
/// of the island's tabs.
pub type BuildPanel = Rc<dyn Fn(ShowSection, &mut App) -> Option<Panel>>;

/// Asked before each frame whether the window is hidden from screen capture, with the section
/// the island draws now (`None` while it draws none: closed, peeking or the empty state).
pub type CaptureHidden = Rc<dyn Fn(Option<&'static str>, &App) -> bool>;

/// Asked for every notice before it may show.
pub type AllowNotice = Rc<dyn Fn(&Notice, &App) -> bool>;

/// Height of the empty state (text and button).
const EMPTY_HEIGHT: f32 = 72.0;

/// The open island window. Dropping it does not close the window; call [`Island::close`].
#[derive(Clone)]
pub struct Island {
    window: WindowHandle<Root>,
    view: WeakEntity<IslandView>,
}

impl Island {
    /// Opens the island window at the top of the primary screen. `open_settings` opens the settings
    /// page where the user picks what the island shows; `strip_thickness` is the saved
    /// `[island] strip_thickness` (see [`clamp_strip_thickness`]); `capture_hidden` is asked from
    /// the first frame on.
    ///
    /// Decision record: `docs/adr/0064-panel-and-island-placement.md`.
    /// Decision record: `docs/adr/0074-theme-and-translucent-windows.md`.
    pub fn open(
        build_sections: BuildSections,
        open_settings: OpenSettings,
        open_on_hover: bool,
        strip_thickness: f32,
        capture_hidden: CaptureHidden,
        cx: &mut App,
    ) -> anyhow::Result<Island> {
        let screen =
            current_screen(strip_thickness).ok_or_else(|| anyhow::anyhow!("there is no screen"))?;
        let frame = window_frame(&screen);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(frame.x), px(frame.y)),
                size(px(frame.width), px(frame.height)),
            ))),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: !cfg!(target_os = "macos"),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: glass::look(glass::Place::Island, cx).window,
            inactive_frame_interval: None,
            ..Default::default()
        };
        let mut created = None;
        let window = cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| {
                IslandView::new(
                    screen,
                    build_sections,
                    open_settings,
                    open_on_hover,
                    capture_hidden,
                    window,
                    cx,
                )
            });
            created = Some(view.downgrade());
            glass::follow(glass::Place::Island, window, cx);
            cx.new(|cx| Root::new(view, window, cx).bg(gpui::transparent_black()))
        })?;
        let view = created.ok_or_else(|| anyhow::anyhow!("the island view was not created"))?;
        window.update(cx, |_, window, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |view, cx| view.place(window, cx));
            }
        })?;
        Ok(Island { window, view })
    }

    /// Opens or closes the island from the hotkey.
    pub fn hotkey(&self, cx: &mut App) {
        self.send(Event::Hotkey, cx);
    }

    /// Opens the island like the hotkey (unless it is open already) and shows tab `section`.
    /// False when the window is gone or the island has no tab `section`; it is open then.
    pub fn open_on(&self, section: Option<&str>, cx: &mut App) -> bool {
        let view = self.view.clone();
        self.window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| {
                    opener::note_shown(window, cx);
                    if !matches!(view.machine.phase(), Phase::Expanded { .. }) {
                        view.handle(Event::Hotkey, window, cx);
                    }
                    let Some(section) = section else {
                        return true;
                    };
                    let index = view.sections.iter().position(|shown| shown.id == section);
                    if let Some(index) = index {
                        view.show(index, window, cx);
                    }
                    index.is_some()
                })
                .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// The phase now and, while it is open, the tab it shows. `None` when the window is gone.
    pub fn state(&self, cx: &App) -> Option<(Phase, Option<&'static str>)> {
        let view = self.view.upgrade()?;
        let view = view.read(cx);
        let phase = view.machine.phase();
        let shown = matches!(phase, Phase::Expanded { .. })
            .then(|| view.sections.get(view.active).map(|section| section.id))
            .flatten();
        Some((phase, shown))
    }

    /// Applies `[island] close_on_leave` and its delay at once.
    pub fn set_close_on_leave(&self, on: bool, delay: std::time::Duration, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.machine.set_close_on_leave(on, delay);
                view.schedule_deadline(cx);
                view.handle(Event::Tick, window, cx);
            });
        });
    }

    /// Applies `[island] open_on_hover` and its delay at once.
    pub fn set_open_on_hover(&self, on: bool, delay: std::time::Duration, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.machine.set_open_on_hover(on, delay);
                view.handle(Event::Tick, window, cx);
            });
        });
    }

    /// Applies `[island] hover_modifier`: hover peeks and opens only while `key` is held.
    pub fn set_hover_modifier(&self, key: Option<ModifierKey>, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.hover_modifier = key;
                view.update_hover_block(cx);
                view.handle(Event::Tick, window, cx);
            });
        });
    }

    /// Gives the island its quick strip (items above the tabs); built at every opening and by
    /// [`Island::reload`] and [`Island::reload_quick`].
    pub fn set_quick_builder(&self, build: BuildQuick, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| view.build_quick = Some(build));
        });
    }

    /// Gives the tab strip an "Open in window" button for the shown tab.
    pub fn set_open_in_window(&self, open: OpenInWindow, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| view.open_in_window = Some(open));
        });
    }

    /// Runs the clicks of the error rows that lead out of the island.
    pub fn set_attention_runner(&self, run: RunChoice, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| view.run_choice = Some(run));
        });
    }

    /// Gives the island the app's attention items: their mark on the closed island
    /// ([`attention::mark`]) and, at an opening, the rows of the errors not seen yet.
    pub fn set_attention_source(&self, source: AttentionSource, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, cx| {
                view.attention_source = Some(source);
                view.attention = None;
                cx.notify();
            });
        });
    }

    /// Gives the island its widget panel; built with the quick strip.
    pub fn set_panel_builder(&self, build: BuildPanel, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| view.build_panel = Some(build));
        });
    }

    /// Where a dragged tab order and quick-strip order are saved.
    pub fn set_order_savers(&self, tabs: SaveOrder, quick: SaveOrder, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| view.save_orders = Some((tabs, quick)));
        });
    }

    /// Connects the island to the tray popover: `hover_allowed` is asked before hover may open
    /// it, and `on_open` runs whenever it opens.
    pub fn set_popover_hooks(&self, hover_allowed: HoverAllowed, on_open: OnOpen, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| {
                view.hover_allowed = Some(hover_allowed);
                view.on_open = Some(on_open);
            });
        });
    }

    /// Shows on the closed island what features post to `notifier`; each notice only when
    /// `allow` says so. Activities set before this call show at once.
    pub fn connect_notices(&self, notifier: &Notifier, allow: AllowNotice, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, _| {
                view.allow_notice = Some(allow);
                let sender = view.sender.clone();
                notifier.connect(Box::new(move |glance| {
                    let _ = sender.unbounded_send(Signal::Glance(glance));
                }));
            });
        });
    }

    /// Applies `[island] show_activities` and `activities_in` (`in_ears`: not the tray) at once.
    pub fn set_show_activities(&self, on: bool, in_ears: bool, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.board.set_show_activities(on);
                view.board.set_activities_in_ears(in_ears);
                view.refresh_ears(window, cx);
            });
        });
    }

    /// Applies `[island] pulse_for_attention` at once.
    pub fn set_pulse_for_attention(&self, on: bool, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, cx| {
                view.pulse_for_attention = on;
                cx.notify();
            });
        });
    }

    /// Applies `[island] strip_thickness` (points, see [`clamp_strip_thickness`]) at once.
    ///
    /// Decision record: `docs/adr/0064-panel-and-island-placement.md`.
    pub fn set_strip_thickness(&self, points: f32, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                if view.screen.strip_thickness == points {
                    return;
                }
                view.screen.strip_thickness = points;
                view.update_click_through(window, cx);
                cx.notify();
            });
        });
    }

    /// Closes the island at once.
    pub fn collapse(&self, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                let before = view.machine.phase();
                let effect = view.machine.close();
                view.after_step(before, effect, window, cx);
            });
        });
    }

    /// Draws the island again with the attention items asked anew (a tab's warning mark or an
    /// item may have changed).
    pub fn redraw(&self, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, cx| {
                view.attention = None;
                cx.notify();
            });
        });
    }

    /// Rebuilds the quick strip and the widget panel of an open island (the items or widgets
    /// it shows changed); the island moves to its new size. Does nothing while it is closed.
    pub fn reload_quick(&self, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, _, cx| {
            let _ = view.update(cx, |view, cx| {
                if view.built {
                    view.make_quick(cx);
                    cx.notify();
                }
            });
        });
    }

    /// Rebuilds the sections of an open island (what it shows changed in the settings).
    ///
    /// Decision record: `docs/adr/0070-sections-in-their-windows.md`.
    pub fn reload(&self, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| {
                if view.built {
                    if opener::agent_acts(cx) {
                        opener::note_shown(window, cx);
                    }
                    view.build(window, cx);
                    cx.notify();
                }
            });
        });
    }

    pub fn close(self, cx: &mut App) {
        let _ = self
            .window
            .update(cx, |_, window, _| window.remove_window());
    }

    fn send(&self, event: Event, cx: &mut App) {
        let view = self.view.clone();
        let _ = self.window.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| view.handle(event, window, cx));
        });
    }
}

/// The primary screen in the geometry's terms, with the strip `strip_thickness` points thick.
fn current_screen(strip_thickness: f32) -> Option<Screen> {
    Some(screen_from(
        toolcrab_platform::top_of_screen()?,
        strip_thickness,
    ))
}

/// `top` in the geometry's terms; `centre_x` stays a global x, used as is.
fn screen_from(top: toolcrab_platform::TopOfScreen, strip_thickness: f32) -> Screen {
    Screen {
        frame: Rect {
            x: top.screen.x as f32,
            y: top.screen.y as f32,
            width: top.screen.width as f32,
            height: top.screen.height as f32,
        },
        menu_bar_height: top.menu_bar_height as f32,
        notch: top
            .notch
            .map(|notch| (notch.width as f32, notch.height as f32)),
        centre_x: top.centre_x.map(|x| x as f32),
        over_foreign_content: top.over_foreign_content,
        strip_thickness,
    }
}

/// `TOOLCRAB_ISLAND_SLOW=<factor>` stretches every animation by that factor.
fn slow_factor() -> f32 {
    static FACTOR: OnceLock<f32> = OnceLock::new();
    *FACTOR.get_or_init(|| {
        std::env::var("TOOLCRAB_ISLAND_SLOW")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|factor| *factor > 0.0)
            .unwrap_or(1.0)
    })
}

/// `TOOLCRAB_DEBUG_ISLAND=1` logs every state change with a timestamp.
fn debug_island() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TOOLCRAB_DEBUG_ISLAND").is_some_and(|value| value == "1"))
}

/// Whether the pointer counts as on the island: on its zone, or dragging something whose press
/// landed on the zone. `has_active_drag` is app-wide, so a drag begun in another window
/// (Home's widgets) does not count.
fn counts_as_inside(in_zone: bool, drag_active: bool, pressed_inside: bool) -> bool {
    in_zone || (drag_active && pressed_inside)
}

/// The machine events for `event` with the pointer `in_zone`, a drag running or not, and the
/// last press `pressed_inside` the zone; `place` is where a press lands.
///
/// Decision record: `docs/adr/0060-island-pointer-events.md`.
fn machine_events(
    event: PointerEvent,
    in_zone: bool,
    drag_active: bool,
    pressed_inside: bool,
    place: Place,
) -> Vec<Event> {
    let inside = counts_as_inside(in_zone, drag_active, pressed_inside);
    match event {
        PointerEvent::Moved(..) => vec![Event::Pointer(inside)],
        PointerEvent::Down { .. } => vec![Event::Pointer(inside), Event::Press(place)],
        PointerEvent::Up(..) if !in_zone => vec![Event::Release, Event::Pointer(false)],
        PointerEvent::Up(..) => vec![Event::Release],
    }
}

/// The zone the window takes the pointer on: with a global pointer watch, the island's zone only
/// while the pointer counts as on it (the watch reports the rest); without one, always, since
/// the window's own events are the only news of the pointer coming.
fn input_zone(zone: Rect, inside: bool, global_pointer: bool) -> Option<Rect> {
    (inside || !global_pointer).then_some(zone)
}

/// A mouse event of the island's own window.
#[derive(Debug, Clone, Copy, PartialEq)]
enum WindowInput {
    Moved,
    Down(gpui::MouseButton),
    Up(gpui::MouseButton),
    /// The pointer left the window (its input zone).
    Exited,
}

/// `input` at `at` (window-local points) in a window at `frame` as the global watch reports
/// it: global top-left points, presses of the left and right buttons, releases of any button.
/// A leave is a point one window size above and left of the window, off any zone.
fn window_pointer(input: WindowInput, at: (f32, f32), frame: Rect) -> Option<PointerEvent> {
    use gpui::MouseButton::{Left, Right};
    let (x, y) = (f64::from(frame.x + at.0), f64::from(frame.y + at.1));
    match input {
        WindowInput::Moved => Some(PointerEvent::Moved(x, y)),
        WindowInput::Down(Left | Right) => Some(PointerEvent::down(x, y)),
        WindowInput::Down(_) => None,
        WindowInput::Up(_) => Some(PointerEvent::Up(x, y)),
        WindowInput::Exited => Some(PointerEvent::Moved(
            f64::from(frame.x - frame.width),
            f64::from(frame.y - frame.height),
        )),
    }
}

/// The section whose content the island draws: the shown tab while this opening's content
/// exists (opening, open, closing), `None` otherwise.
fn drawn_section(built: bool, shown: Option<&'static str>) -> Option<&'static str> {
    shown.filter(|_| built)
}

/// What reaches the view from the system watchers and the features.
enum Signal {
    Pointer(PointerEvent),
    Screens,
    WindowSwitch,
    Glance(Glance),
}

/// What the ears show, kept while they fade out after the item went.
struct EarItem {
    /// In one row, left to right.
    glyphs: Vec<EarGlyph>,
    text: Option<gpui::SharedString>,
    detail: Option<EarDetail>,
}

/// One icon of an ear item.
struct EarGlyph {
    glyph: Glyph,
    /// The glyph is drawn in the danger colour: a dictation records.
    recording: bool,
    /// The part still to go (0–1) of an activity that runs out: it shows as a ring, not as its
    /// icon.
    left: Option<f32>,
    /// What the glyph shows, and the attention it raises (drawn as [`attention::mark_look`] says).
    source: Source,
    attention: Option<Attention>,
}

/// A notice's detail with its text looked up.
#[derive(Debug, Clone, PartialEq)]
enum EarDetail {
    Text(gpui::SharedString),
    Meter(f32),
}

pub use toolcrab_ui::i18n::label_text;

pub struct IslandView {
    screen: Screen,
    frame: Rect,
    machine: Machine,
    /// 0 closed … 1 open (above 1 during an overshoot).
    progress: Animated,
    /// 0 … 1 hover peek.
    peek: Animated,
    sections: Vec<Section>,
    active: usize,
    build_sections: BuildSections,
    open_settings: OpenSettings,
    hover_allowed: Option<HoverAllowed>,
    /// The key hover needs (`[island] hover_modifier`).
    hover_modifier: Option<ModifierKey>,
    on_open: Option<OnOpen>,
    build_quick: Option<BuildQuick>,
    build_panel: Option<BuildPanel>,
    open_in_window: Option<OpenInWindow>,
    run_choice: Option<RunChoice>,
    attention_source: Option<AttentionSource>,
    /// The source's items, kept between frames; `None`: ask it again.
    attention: Option<toolcrab_ui::attention::Attention>,
    /// The items the mark showed last, so a new one shows and pulses it again.
    mark_items: Vec<State>,
    /// When the last new item came, on the animation clock ([`attention::mark_shown`]).
    mark_new: Option<Time>,
    /// Draws again when the mark's time is over.
    _mark_end: Option<Task<()>>,
    /// The errors present at the last opening: seen, so not shown as rows again.
    seen_errors: Vec<State>,
    /// The rows of this opening: the errors not seen before it.
    error_rows: Vec<AttentionItem>,
    /// Save the tab order and the quick-strip order after a drag.
    save_orders: Option<(SaveOrder, SaveOrder)>,
    /// The quick strip of this opening (empty: no strip).
    quick: Vec<QuickItem>,
    /// The widget panel of this opening.
    panel: Option<Panel>,
    /// This opening's content exists (sections, or the empty state when none are chosen).
    built: bool,
    /// The phase of the last debug dump.
    dumped: Option<Phase>,
    /// Content size of the current opening.
    content_width: Animated,
    content_height: Animated,
    /// The clock of the animations: seconds since `epoch`, divided by the slow factor.
    epoch: Instant,
    reduce_motion: bool,
    /// `[island] pulse_for_attention`: off draws a pulsing attention without motion.
    pulse_for_attention: bool,
    /// When the closed island's pulses began.
    pulses: PulseClock,
    /// The system reports the pointer everywhere
    /// ([`toolcrab_platform::Capability::GlobalPointer`]); else the window's own mouse events do,
    /// on its input zone.
    global_pointer: bool,
    /// The input zone last given to the window.
    input_zone: Option<Option<Rect>>,
    /// The window can take keyboard focus (false once [`toolcrab_platform::focus_overlay`] said it
    /// cannot).
    takes_keys: bool,
    /// The window can be kept out of screen capture
    /// ([`toolcrab_platform::Capability::CaptureHiding`]).
    capture_hiding: bool,
    capture_hidden: CaptureHidden,
    /// The capture flag last given to the window.
    hidden_from_capture: Option<bool>,
    /// The last pointer position, window-local.
    pointer_at: Option<(f32, f32)>,
    /// The mouse button went down on the zone and is not released yet.
    pressed_inside: bool,
    focus: FocusHandle,
    /// The shown section takes focus once the content is drawn: a focused handle that is not
    /// drawn sends keys past the island's own bindings.
    section_focus_pending: bool,
    window: AnyWindowHandle,
    /// The notice and the activities of the closed island.
    board: Board,
    /// How much the ears widen the closed shape on each side, how far they are out of a strip,
    /// and their item's opacity.
    ears_left: Animated,
    ears_right: Animated,
    ears_out: Animated,
    ears_alpha: Animated,
    ear_item: Option<EarItem>,
    allow_notice: Option<AllowNotice>,
    sender: mpsc::UnboundedSender<Signal>,
    _notice_deadline: Option<Task<()>>,
    /// Draws again when a [`Pulse::Once`] pulse that glows without motion ends.
    _pulse_end: Option<Task<()>>,
    _deadline: Option<Task<()>>,
    _signals: Task<()>,
    _pointer: Option<Box<dyn PointerWatch>>,
    _screens: Option<Box<dyn ScreenWatch>>,
}

impl IslandView {
    /// Decision record: `docs/adr/0062-main-thread-boundary.md`.
    fn new(
        screen: Screen,
        build_sections: BuildSections,
        open_settings: OpenSettings,
        open_on_hover: bool,
        capture_hidden: CaptureHidden,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (sender, mut signals) = mpsc::unbounded::<Signal>();
        let own_sender = sender.clone();
        let pointer_sender = sender.clone();
        let capabilities = toolcrab_platform::capabilities();
        let global_pointer = capabilities.global_pointer.usable();
        let pointer = global_pointer
            .then(|| {
                toolcrab_platform::watch_pointer(Box::new(move |event| {
                    let _ = pointer_sender.unbounded_send(Signal::Pointer(event));
                }))
                .map_err(|error| log::warn!("the island cannot follow the pointer: {error:#}"))
                .ok()
            })
            .flatten();
        let switch_sender = sender.clone();
        let mut screens = toolcrab_platform::watch_screens(Box::new(move || {
            let _ = sender.unbounded_send(Signal::Screens);
        }))
        .map_err(|error| log::warn!("the island cannot follow screen changes: {error:#}"))
        .ok();
        if let Some(watch) = screens.as_mut().filter(|_| !global_pointer) {
            let switched = watch.watch_window_switches(Box::new(move || {
                let _ = switch_sender.unbounded_send(Signal::WindowSwitch);
            }));
            if let Err(error) = switched
                && !is_unsupported(&error)
            {
                log::warn!("the island cannot follow window switches: {error:#}");
            }
        }
        let signal_task = cx.spawn(async move |this, cx| {
            while let Some(signal) = signals.next().await {
                let alive = this.update(cx, |this, cx| this.signal(signal, cx));
                if alive.is_err() {
                    return;
                }
            }
        });
        Self {
            frame: window_frame(&screen),
            screen,
            machine: Machine::new(open_on_hover),
            progress: Animated::at(0.0),
            peek: Animated::at(0.0),
            sections: Vec::new(),
            active: 0,
            build_sections,
            open_settings,
            hover_allowed: None,
            hover_modifier: None,
            on_open: None,
            build_quick: None,
            build_panel: None,
            open_in_window: None,
            run_choice: None,
            attention_source: None,
            attention: None,
            mark_items: Vec::new(),
            mark_new: None,
            _mark_end: None,
            seen_errors: Vec::new(),
            error_rows: Vec::new(),
            save_orders: None,
            quick: Vec::new(),
            panel: None,
            built: false,
            dumped: None,
            content_width: Animated::at(EXPANDED_WIDTH),
            content_height: Animated::at(0.0),
            epoch: Instant::now(),
            reduce_motion: toolcrab_platform::reduce_motion(),
            pulse_for_attention: true,
            pulses: PulseClock::default(),
            global_pointer,
            input_zone: None,
            takes_keys: true,
            capture_hiding: capabilities.capture_hiding.usable(),
            capture_hidden,
            hidden_from_capture: None,
            pointer_at: None,
            pressed_inside: false,
            focus: cx.focus_handle(),
            section_focus_pending: false,
            window: window.window_handle(),
            board: Board::default(),
            ears_left: Animated::at(0.0),
            ears_right: Animated::at(0.0),
            ears_out: Animated::at(0.0),
            ears_alpha: Animated::at(0.0),
            ear_item: None,
            allow_notice: None,
            sender: own_sender,
            _notice_deadline: None,
            _pulse_end: None,
            _deadline: None,
            _signals: signal_task,
            _pointer: pointer,
            _screens: screens,
        }
    }

    fn now(&self) -> Time {
        self.epoch.elapsed().as_secs_f64() / f64::from(slow_factor())
    }

    /// Puts the window at its place with the input zone of the pointer being off the island.
    fn place(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        let frame = toolcrab_platform::ScreenRect {
            x: f64::from(self.frame.x),
            y: f64::from(self.frame.y),
            width: f64::from(self.frame.width),
            height: f64::from(self.frame.height),
        };
        if let Err(error) = toolcrab_platform::set_overlay_frame(window, frame) {
            log::error!("cannot place the island: {error:#}");
        }
        self.set_input_zone(input_zone(self.zone(), false, self.global_pointer), window);
        if debug_island() {
            log::info!(
                "island: placed; {}",
                toolcrab_platform::overlay_debug(window)
                    .unwrap_or_else(|error| format!("{error:#}"))
            );
        }
    }

    fn set_input_zone(&mut self, zone: Option<Rect>, window: &mut Window) {
        if self.input_zone == Some(zone) {
            return;
        }
        self.input_zone = Some(zone);
        let local = zone.map(|zone| toolcrab_platform::LocalRect {
            x: f64::from(zone.x),
            y: f64::from(zone.y),
            width: f64::from(zone.width),
            height: f64::from(zone.height),
        });
        if let Err(error) = toolcrab_platform::set_input_zone(window, local) {
            log::error!("{error:#}");
        }
    }

    fn update_capture(&mut self, window: &Window, cx: &App) {
        if !self.capture_hiding {
            return;
        }
        let drawn = drawn_section(
            self.built,
            self.sections.get(self.active).map(|section| section.id),
        );
        let hidden = (self.capture_hidden)(drawn, cx);
        if self.hidden_from_capture == Some(hidden) {
            return;
        }
        self.hidden_from_capture = Some(hidden);
        if let Err(error) = toolcrab_platform::set_window_capture_hidden(window, hidden) {
            log::error!("{error:#}");
        }
    }

    /// Runs `apply` with the island's window, after the current update (the watchers and
    /// timers have no window at hand).
    fn with_window(
        &self,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let entity = cx.entity();
        let handle = self.window;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                entity.update(cx, |view, cx| apply(view, window, cx));
            });
        });
    }

    fn signal(&mut self, signal: Signal, cx: &mut Context<Self>) {
        self.with_window(cx, move |view, window, cx| match signal {
            Signal::Pointer(event) => view.pointer(event, window, cx),
            Signal::Screens => view.screens_changed(window, cx),
            Signal::WindowSwitch => view.handle(Event::WindowSwitch, window, cx),
            Signal::Glance(glance) => view.glance(glance, window, cx),
        });
    }

    fn is_open(&self) -> bool {
        matches!(self.machine.phase(), Phase::Expanded { .. })
    }

    fn glance(&mut self, glance: Glance, window: &mut Window, cx: &mut Context<Self>) {
        match glance {
            Glance::Notice(notice) => {
                if !self
                    .allow_notice
                    .as_ref()
                    .is_none_or(|allow| allow(&notice, cx))
                {
                    return;
                }
                let kind = notice.kind;
                let posted = self.board.post(notice, Instant::now(), self.is_open());
                if debug_island() {
                    log::info!(
                        "island: {:.3} s notice {kind}: {posted:?}",
                        self.epoch.elapsed().as_secs_f64()
                    );
                }
            }
            Glance::SetActivity(activity) => self.board.set_activity(activity),
            Glance::ClearActivity(id) => self.board.clear_activity(id),
        }
        self.refresh_ears(window, cx);
    }

    /// Points the ears at what the board shows now (nothing while the island is open) and
    /// wakes when the notice ends.
    fn refresh_ears(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.board.expire(now);
        let shown = if self.is_open() {
            None
        } else {
            self.board
                .ears(now, self.screen.strip())
                .map(|item| ear_item(&item))
        };
        let wanted = shown.as_ref().map(|item| {
            let measure = |text: &gpui::SharedString| {
                let mut font = window.text_style().font();
                font.weight = gpui::FontWeight::MEDIUM;
                toolcrab_ui::line_width(text, font, px(NOTICE_TEXT_SIZE), window)
            };
            let glyphs = item.glyphs.len() as f32;
            let left = glyphs * GLYPH_SIZE
                + (glyphs - 1.0) * GLYPH_GAP
                + item
                    .text
                    .as_ref()
                    .map_or(0.0, |text| GLYPH_GAP + measure(text));
            let right = match &item.detail {
                Some(EarDetail::Text(text)) => measure(text),
                Some(EarDetail::Meter(_)) => METER_WIDTH,
                None => 0.0,
            };
            ear_side(&self.screen, EarContent { left, right })
        });
        let target = ears_target(
            wanted,
            self.reduce_motion,
            self.ears_sides_target(),
            self.ears_out.target(),
        );
        let at = self.now();
        if target.jump {
            self.ears_left = Animated::at(target.sides.left);
            self.ears_right = Animated::at(target.sides.right);
            self.ears_out = Animated::at(target.out);
        } else {
            let spring = Motion::Spring(Spring {
                response: EARS_RESPONSE,
                damping: EARS_DAMPING,
            });
            self.ears_left.retarget(target.sides.left, spring, at);
            self.ears_right.retarget(target.sides.right, spring, at);
            self.ears_out.retarget(target.out, spring, at);
        }
        self.ears_alpha.retarget(target.alpha, Motion::Fade, at);
        if debug_island() {
            log::info!(
                "island: {:.3} s ears → left {:.1}, right {:.1}, alpha {} ({})",
                self.epoch.elapsed().as_secs_f64(),
                target.sides.left,
                target.sides.right,
                target.alpha,
                if target.jump { "at once" } else { "spring" }
            );
        }
        if let Some(item) = shown {
            self.ear_item = Some(item);
        }
        self._notice_deadline = self.board.deadline().map(|deadline| {
            let wait = deadline.saturating_duration_since(now);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.with_window(cx, |view, window, cx| view.refresh_ears(window, cx));
                });
            })
        });
        self.update_click_through(window, cx);
        cx.notify();
    }

    /// The pointer zone of the shape the island is heading to, in window-local points.
    fn zone(&self) -> Rect {
        match self.machine.phase() {
            Phase::Expanded { .. } => pointer_zone(
                &Shape::expanded(
                    &self.screen,
                    self.content_width.target(),
                    self.content_height.target(),
                ),
                self.frame.width,
                CLOSE_MARGIN,
            ),
            Phase::Peek => closed_zone(&self.screen, 1.0, self.ears_zone_item(), self.frame.width),
            Phase::Closed => {
                closed_zone(&self.screen, 0.0, self.ears_zone_item(), self.frame.width)
            }
        }
    }

    fn ears_sides_target(&self) -> Sides {
        Sides {
            left: self.ears_left.target(),
            right: self.ears_right.target(),
        }
    }

    /// The sides and `out` the ears head for while an item shows.
    fn ears_zone_item(&self) -> Option<(Sides, f32)> {
        (self.ears_alpha.target() > 0.0).then(|| (self.ears_sides_target(), self.ears_out.target()))
    }

    /// The pointer is on the island's zone.
    fn hovered(&self) -> bool {
        self.pointer_at
            .is_some_and(|(x, y)| self.zone().contains(x, y))
    }

    /// Decision record: `docs/adr/0060-island-pointer-events.md`.
    fn pointer(&mut self, event: PointerEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = match event {
            PointerEvent::Moved(x, y)
            | PointerEvent::Down { from: (x, y), .. }
            | PointerEvent::Up(x, y) => (x, y),
        };
        let local = (x as f32 - self.frame.x, y as f32 - self.frame.y);
        self.pointer_at = Some(local);
        self.update_hover_block(cx);
        let zone = self.zone();
        let in_zone = zone.contains(local.0, local.1);
        if matches!(event, PointerEvent::Down { .. }) {
            self.pressed_inside = in_zone;
        }
        let released = matches!(event, PointerEvent::Up(..));
        let place = press_place(&self.screen, &zone, local.0, local.1);
        let events = machine_events(
            event,
            in_zone,
            cx.has_active_drag(),
            self.pressed_inside,
            place,
        );
        for event in events {
            self.handle(event, window, cx);
        }
        // Cleared only after the release was handled, so the window still takes that release.
        if released {
            self.pressed_inside = false;
        }
    }

    /// Hover is blocked while the tray popover is open or the key it needs is not held.
    fn update_hover_block(&mut self, cx: &App) {
        let popover_allowed = self
            .hover_allowed
            .as_ref()
            .is_none_or(|allowed| allowed(cx));
        let key_held = self
            .hover_modifier
            .is_none_or(toolcrab_platform::modifier_held);
        self.machine
            .set_hover_blocked(!(popover_allowed && key_held), Instant::now());
    }

    /// With a hover key the held keys are polled while the pointer rests on the closed shape.
    fn polls_modifier(&self) -> bool {
        self.hover_modifier.is_some() && !self.is_open() && self.hovered()
    }

    /// The window takes clicks only on the island's zone (see [`input_zone`]). While a drag begun
    /// on the island runs the window keeps the mouse, so the release (anywhere) ends the drag.
    /// While a press made off the island is held (another app's window being dragged), the pointer
    /// passes through.
    fn update_click_through(&mut self, window: &mut Window, cx: &App) {
        let zone = self.zone();
        let in_zone = self.pointer_at.is_some_and(|(x, y)| zone.contains(x, y));
        let inside = counts_as_inside(in_zone, cx.has_active_drag(), self.pressed_inside)
            && !self.machine.held_from_outside();
        self.set_input_zone(input_zone(zone, inside, self.global_pointer), window);
    }

    /// Without a global watch, the window's own mouse events, sent the way the watch sends its
    /// own. Registered while painting, for the next frame's events.
    fn feed_window_pointer(&self, window: &mut Window) {
        let sender = self.sender.clone();
        let frame = self.frame;
        let send = Rc::new(move |input, position: gpui::Point<gpui::Pixels>| {
            let at = (f32::from(position.x), f32::from(position.y));
            if let Some(event) = window_pointer(input, at, frame) {
                let _ = sender.unbounded_send(Signal::Pointer(event));
            }
        });
        let capture = gpui::DispatchPhase::Capture;
        let moved = send.clone();
        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, _| {
            if phase == capture {
                moved(WindowInput::Moved, event.position);
            }
        });
        let down = send.clone();
        window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, _, _| {
            if phase == capture {
                down(WindowInput::Down(event.button), event.position);
            }
        });
        let up = send.clone();
        window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, _| {
            if phase == capture {
                up(WindowInput::Up(event.button), event.position);
            }
        });
        window.on_mouse_event(move |event: &gpui::MouseExitEvent, phase, _, _| {
            if phase == capture {
                send(WindowInput::Exited, event.position);
            }
        });
    }

    fn screens_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(screen) = current_screen(self.screen.strip_thickness) else {
            return;
        };
        if screen == self.screen {
            return;
        }
        self.screen = screen;
        self.frame = window_frame(&screen);
        self.place(window, cx);
        self.refresh_ears(window, cx);
        cx.notify();
    }

    /// Feeds `event` to the state machine and applies the outcome.
    fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.machine.phase();
        let effect = self.machine.step(event, Instant::now());
        self.after_step(before, effect, window, cx);
    }

    /// Decision record: `docs/adr/0070-sections-in-their-windows.md`.
    fn after_step(
        &mut self,
        before: Phase,
        effect: Effect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reread_reduce_motion();
        let phase = self.machine.phase();
        if phase != before && debug_island() {
            log::info!(
                "island: {:.3} s {before:?} → {phase:?}",
                self.epoch.elapsed().as_secs_f64()
            );
        }
        let opened =
            matches!(phase, Phase::Expanded { .. }) && !matches!(before, Phase::Expanded { .. });
        if opened && let Some(on_open) = self.on_open.clone() {
            on_open(cx);
        }
        if opened {
            match phase {
                Phase::Expanded { by_hover: true } => opener::note_hovered(window, cx),
                _ => opener::note_shown(window, cx),
            }
            self.open_errors(cx);
        }
        if matches!(phase, Phase::Expanded { .. }) && !self.built {
            self.build(window, cx);
        }
        if phase != before {
            if opened {
                self.board.dismiss();
            } else if matches!(before, Phase::Expanded { .. })
                && !matches!(phase, Phase::Expanded { .. })
            {
                self.error_rows.clear();
            }
            self.refresh_ears(window, cx);
        }
        match effect {
            Effect::Focus => match toolcrab_platform::focus_overlay(window) {
                Err(error) if is_unsupported(&error) => self.takes_keys = false,
                result => {
                    if let Err(error) = result {
                        log::error!("{error:#}");
                    }
                    self.focus_section(window, cx);
                }
            },
            Effect::Unfocus => {
                self.section_focus_pending = false;
                match toolcrab_platform::unfocus_overlay(window) {
                    Err(error) if !is_unsupported(&error) => log::error!("{error:#}"),
                    _ => {}
                }
            }
            Effect::None => {}
        }
        self.retarget(phase);
        self.schedule_deadline(cx);
        self.update_click_through(window, cx);
        cx.notify();
    }

    /// Windows sends the island no notice when Animation effects change, so it reads the
    /// setting again; macOS and Linux keep the value read when the island was made.
    fn reread_reduce_motion(&mut self) {
        #[cfg(target_os = "windows")]
        {
            self.reduce_motion = toolcrab_platform::reduce_motion();
        }
    }

    /// Builds this opening's sections, quick strip and widget panel.
    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity().downgrade();
        let close: CloseSection = Rc::new(move |window, cx| {
            let _ = entity.update(cx, |view, cx| {
                let before = view.machine.phase();
                let effect = view.machine.close();
                view.after_step(before, effect, window, cx);
            });
        });
        let epoch = self.epoch;
        let debug: Option<DebugLog> = debug_island().then(|| {
            Rc::new(move |line: &str| {
                log::info!("island: {:.3} s {line}", epoch.elapsed().as_secs_f64())
            }) as DebugLog
        });
        self.sections = (self.build_sections)(close, debug, window, cx);
        self.make_quick(cx);
        self.built = true;
        self.active = self.active.min(self.sections.len().saturating_sub(1));
        let (width, height) = (self.wanted_width(cx), self.wanted_content_height(cx));
        if self.progress.value(self.now()) < 0.05 {
            self.content_width = Animated::at(width);
            self.content_height = Animated::at(height);
        } else {
            self.resize(width, height);
        }
    }

    /// Builds the quick strip and the widget panel, with a way for their items to open a tab
    /// here.
    fn make_quick(&mut self, cx: &mut Context<Self>) {
        let entity = cx.entity().downgrade();
        let show_section: ShowSection = Rc::new(move |id, window, cx| {
            entity
                .update(cx, |view, cx| {
                    let index = view.sections.iter().position(|section| section.id == id);
                    if let Some(index) = index {
                        view.show(index, window, cx);
                    }
                    index.is_some()
                })
                .unwrap_or(false)
        });
        self.quick = self
            .build_quick
            .clone()
            .map(|build| build(show_section.clone(), cx))
            .unwrap_or_default();
        self.panel = self
            .build_panel
            .clone()
            .and_then(|build| build(show_section, cx));
    }

    /// The widest width the shown sections ask for, within the island's bounds.
    fn wanted_width(&self, _cx: &App) -> f32 {
        let preferred = self
            .sections
            .iter()
            .filter_map(|section| section.preferred_width)
            .reduce(f32::max);
        expanded_width(&self.screen, preferred)
    }

    /// Moves the open size towards `width` × `height` content.
    fn resize(&mut self, width: f32, height: f32) {
        let now = self.now();
        let motion = if self.reduce_motion {
            Motion::Fade
        } else {
            Motion::Spring(Spring {
                response: RESIZE_RESPONSE,
                damping: RESIZE_DAMPING,
            })
        };
        if self.reduce_motion {
            self.content_width = Animated::at(width);
            self.content_height = Animated::at(height);
        } else {
            self.content_width.retarget(width, motion, now);
            self.content_height.retarget(height, motion, now);
        }
    }

    /// The height of the error rows, the quick strip, the widget panel, and the tab strip (with
    /// more than one section) plus the shown section, or the empty state.
    ///
    /// Decision record: `docs/adr/0064-panel-and-island-placement.md`.
    fn wanted_content_height(&self, cx: &App) -> f32 {
        let inner = island_inner_width(self.wanted_width(cx));
        let quick = error_rows_height(&self.error_rows, inner, cx)
            + self.quick_height(cx)
            + self.panel.as_ref().map_or(0.0, |panel| panel.height);
        if self.sections.is_empty() {
            return quick + EMPTY_HEIGHT + 2.0 * CARD_PADDING;
        }
        let tallest = self
            .sections
            .get(self.active)
            .map_or(0.0, |section| (section.height)(cx));
        let strip = if self.sections.len() > 1 {
            tokens::TAB_BUTTON + tokens::GAP
        } else {
            0.0
        };
        quick + strip + tallest + 2.0 * CARD_PADDING
    }

    /// The quick strip's height with the gap below it (none without items), wrapped to the
    /// card's inner width.
    fn quick_height(&self, cx: &App) -> f32 {
        let shapes: Vec<QuickShape> = self.quick.iter().map(|item| item.shape).collect();
        quick_strip_height(&shapes, island_inner_width(self.wanted_width(cx)))
    }

    fn retarget(&mut self, phase: Phase) {
        let now = self.now();
        let (open, peek) = match phase {
            Phase::Closed => (0.0, 0.0),
            Phase::Peek => (0.0, 1.0),
            Phase::Expanded { .. } => (1.0, self.peek.target()),
        };
        let motion = |spring: Spring| {
            if self.reduce_motion {
                Motion::Fade
            } else {
                Motion::Spring(spring)
            }
        };
        let open_motion = motion(if open > self.progress.value(now) {
            Spring {
                response: EXPAND_RESPONSE,
                damping: EXPAND_DAMPING,
            }
        } else {
            Spring {
                response: COLLAPSE_RESPONSE,
                damping: COLLAPSE_DAMPING,
            }
        });
        let peek_motion = motion(Spring {
            response: PEEK_RESPONSE,
            damping: PEEK_DAMPING,
        });
        self.progress.retarget(open, open_motion, now);
        self.peek.retarget(peek, peek_motion, now);
    }

    /// Wakes the machine when its next delay ends, or when the held keys are to be read again (see
    /// [`IslandView::polls_modifier`]).
    fn schedule_deadline(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let poll = self.polls_modifier().then(|| now + MODIFIER_POLL);
        let Some(deadline) = self.machine.next_deadline().into_iter().chain(poll).min() else {
            self._deadline = None;
            return;
        };
        let wait = deadline.saturating_duration_since(now);
        self._deadline = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.with_window(cx, |view, window, cx| {
                    view.update_hover_block(cx);
                    view.handle(Event::Tick, window, cx);
                });
            });
        }));
    }

    /// Draws again when the next [`Pulse::Once`] pulse ends (`now` on the animation clock): without
    /// motion no frame follows that would end its glow.
    fn schedule_pulse_end(&mut self, now: Time, cx: &mut Context<Self>) {
        self._pulse_end = self.pulses.next_once_end(now).map(|end| {
            let wait = std::time::Duration::from_secs_f64((end - now) * f64::from(slow_factor()));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    fn close_action(&mut self, _: &CloseIsland, window: &mut Window, cx: &mut Context<Self>) {
        self.handle(Event::Escape, window, cx);
    }

    fn next_section(&mut self, _: &NextSection, window: &mut Window, cx: &mut Context<Self>) {
        if self.sections.is_empty() {
            return;
        }
        self.show((self.active + 1) % self.sections.len(), window, cx);
    }

    /// The tab strip and the shown section, or the empty state.
    fn render_content(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let entity = cx.entity();
        let quick_order = Sortable::new(
            "island-quick",
            toolcrab_ui::quick_ids(&self.quick),
            gpui::Axis::Horizontal,
            Rc::new(move |order, _, cx| {
                entity.update(cx, |view, cx| {
                    let quick = std::mem::take(&mut view.quick);
                    view.quick = arrange(quick, &order, |item| item.id);
                    if let Some((_, save)) = view.save_orders.clone() {
                        save(order, cx);
                    }
                    cx.notify();
                });
            }),
        );
        let quick = toolcrab_ui::quick_strip(
            &self.quick,
            island_inner_width(self.wanted_width(cx)),
            Some(&quick_order),
            cx,
        );
        let panel = self.panel.as_ref().map(|panel| {
            div()
                .flex_none()
                .h(px(panel.height - tokens::GAP))
                .child(panel.view.clone())
        });
        let rows = self.render_error_rows(cx);
        let Some(section) = self.sections.get(self.active) else {
            let open_settings = self.open_settings.clone();
            return v_flex()
                .size_full()
                .gap(px(tokens::GAP))
                .children(rows)
                .children(quick)
                .children(panel)
                .child(
                    v_flex()
                        .flex_1()
                        .gap(px(tokens::GAP))
                        .items_center()
                        .justify_center()
                        .text_size(px(tokens::TEXT_BODY))
                        .text_color(cx.theme().muted_foreground)
                        .child(toolcrab_ui::t!("island.panel.empty"))
                        .child(
                            gpui_component::button::Button::new("island-choose")
                                .label(toolcrab_ui::t!("island.panel.choose"))
                                .small()
                                .debug_selector(|| "island-choose".into())
                                .on_first_click(move |_, _, cx| open_settings(cx)),
                        ),
                )
                .into_any_element();
        };
        let entity = cx.entity();
        let reorder_entity = cx.entity();
        let tab_order = Sortable::new(
            "tabs",
            toolcrab_ui::section_ids(&self.sections),
            gpui::Axis::Horizontal,
            Rc::new(move |order, _, cx| {
                reorder_entity.update(cx, |view, cx| {
                    let active = view.sections.get(view.active).map(|section| section.id);
                    let sections = std::mem::take(&mut view.sections);
                    view.sections = arrange(sections, &order, |section| section.id);
                    view.active = active
                        .and_then(|id| view.sections.iter().position(|section| section.id == id))
                        .unwrap_or(0);
                    if let Some((save, _)) = view.save_orders.clone() {
                        save(order, cx);
                    }
                    cx.notify();
                });
            }),
        );
        let open_in_window = self.open_in_window.clone().map(|open| {
            let id = section.id;
            let entity = cx.entity();
            toolcrab_ui::icon_button(
                "island-open-in-window",
                Lucide::AppWindow,
                toolcrab_ui::t!("island.panel.open_in_window"),
            )
            .debug_selector(|| "island-open-in-window".into())
            .on_first_click(move |_, window, cx| {
                open(id, cx);
                entity.update(cx, |view, cx| {
                    let before = view.machine.phase();
                    let effect = view.machine.close();
                    view.after_step(before, effect, window, cx);
                });
            })
        });
        let tabs = (self.sections.len() > 1).then(|| {
            h_flex()
                .h(px(tokens::TAB_BUTTON))
                .flex_none()
                .gap_1()
                .child(toolcrab_ui::tab_strip(
                    &self.sections,
                    self.active,
                    Rc::new(move |index, window, cx| {
                        entity.update(cx, |view, cx| view.show(index, window, cx));
                    }),
                    &tab_order,
                    cx,
                ))
                .child(div().flex_1())
                .children(open_in_window)
        });
        v_flex()
            .size_full()
            .gap(px(tokens::GAP))
            .children(rows)
            .children(quick)
            .children(panel)
            .children(tabs)
            .child(div().flex_1().min_h_0().child(section.view.clone()))
            .into_any_element()
    }

    /// The error rows of this opening; `None` without any.
    fn render_error_rows(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        if self.error_rows.is_empty() {
            return None;
        }
        let rows = self.error_rows.iter().enumerate().map(|(index, item)| {
            let (entity, item_clicked) = (cx.entity(), item.clone());
            let on: toolcrab_ui::attention::OnChoice = Rc::new(move |choice, window, cx| {
                let item = item_clicked.clone();
                entity.update(cx, |view, cx| view.choose(item, choice, window, cx));
            });
            toolcrab_ui::attention::row("island-error", index, item, on, cx)
        });
        Some(
            v_flex()
                .flex_none()
                .w_full()
                .gap(px(tokens::ROW_GAP))
                .children(rows)
                .into_any_element(),
        )
    }

    /// The source's items, asked again only when the kept ones were dropped.
    fn ask_attention(&mut self, cx: &App) {
        if self.attention.is_none() {
            self.attention = self.attention_source.as_ref().map(|source| source(cx));
        }
    }

    /// At an opening: the errors not seen yet become its rows, and every error now counts as
    /// seen (one that goes and comes back is new again).
    fn open_errors(&mut self, cx: &App) {
        self.attention = None;
        self.ask_attention(cx);
        let model = self.attention.clone().unwrap_or_default();
        self.error_rows = toolcrab_ui::attention::unseen_errors(model.items(), &self.seen_errors);
        self.seen_errors = model
            .items()
            .iter()
            .filter(|item| item.tone == Tone::Error)
            .map(AttentionItem::state)
            .collect();
    }

    /// Puts the mark of the app's attention items on the board ([`attention::mark`]) for a while
    /// after a new item ([`attention::mark_shown`]), and takes it away after.
    fn sync_mark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_attention(cx);
        let Some(model) = &self.attention else {
            return;
        };
        let shown = other_activities(&self.board);
        let items: Vec<State> = attention::marked_items(model, &shown)
            .into_iter()
            .map(AttentionItem::state)
            .collect();
        let now = self.now();
        if attention::has_new(&self.mark_items, &items) {
            self.pulses.restart(Source::Activity(attention::MARK));
            self.mark_new = Some(now);
            // A little past the end, so the frame it draws finds the time over.
            let wait = std::time::Duration::from_secs_f32(attention::MARK_SHOWN * slow_factor())
                + std::time::Duration::from_millis(50);
            self._mark_end = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
        self.mark_items = items;
        let wanted =
            attention::mark(model, &shown).filter(|_| attention::mark_shown(self.mark_new, now));
        let shown = self
            .board
            .activities()
            .iter()
            .find(|activity| activity.id == attention::MARK);
        if shown != wanted.as_ref() {
            match wanted {
                Some(mark) => self.board.set_activity(mark),
                None => self.board.clear_activity(attention::MARK),
            }
            self.refresh_ears(window, cx);
        }
    }

    /// Does what a click in an error row asks for: its action shows one of the island's tabs
    /// ([`row_click`]) or closes the island and goes to the app; Dismiss takes the row away.
    ///
    /// Decision record: `docs/adr/0056-deferred-window-updates.md`.
    fn choose(
        &mut self,
        item: AttentionItem,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let run = self.run_choice.clone();
        let hand_on = move |item, cx: &mut Context<Self>| {
            if let Some(run) = run {
                cx.defer(move |cx| run(item, choice, cx));
            }
        };
        if choice == Choice::Dismiss {
            self.error_rows.retain(|row| row.key() != item.key());
            hand_on(item, cx);
            cx.notify();
            return;
        }
        let shown: Vec<&str> = self.sections.iter().map(|section| section.id).collect();
        let click = match item.action().command {
            Some(_) => RowClick::Run(item.target),
            None => row_click(item.target, &shown),
        };
        match click {
            RowClick::ShowTab(index) => self.show(index, window, cx),
            RowClick::Run(_) => {
                let before = self.machine.phase();
                let effect = self.machine.close();
                self.after_step(before, effect, window, cx);
                hand_on(item, cx);
            }
        }
    }

    /// Decision record: `docs/adr/0070-sections-in-their-windows.md`.
    fn show(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !opener::opened_by_hover(window, cx) {
            opener::note_shown(window, cx);
        }
        self.active = index;
        if self.takes_keys && matches!(self.machine.phase(), Phase::Expanded { by_hover: false }) {
            self.focus_section(window, cx);
        }
        cx.notify();
    }

    /// Focuses the island now and the shown section once the content is drawn.
    fn focus_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.section_focus_pending = true;
        cx.notify();
    }
}

/// Space between the content card and the section inside it.
const CARD_PADDING: f32 = 8.0;

/// Width of the border-coloured line along the card's sides and bottom, so the self-drawn island
/// stands apart from a window of the same colour behind it.
const CARD_EDGE: f32 = 1.0;

/// The width inside the content card of an island `width` wide, where the quick strip wraps.
pub fn island_inner_width(width: f32) -> f32 {
    width - 2.0 * CARD_PADDING
}

/// What a click on an error row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowClick {
    /// Shows the island's tab at this index.
    ShowTab(usize),
    /// Closes the island and hands the click to the app ([`RunChoice`]).
    Run(Target),
}

/// What a click on a row leading to `target` does while the island shows the tabs `shown`: a
/// tool it has a tab for opens there, anything else is run by the app.
fn row_click(target: Target, shown: &[&str]) -> RowClick {
    let tab = match target {
        Target::Tool(id) => shown.iter().position(|shown| *shown == id),
        _ => None,
    };
    tab.map_or(RowClick::Run(target), RowClick::ShowTab)
}

/// The height of the error rows of `items`, `width` points wide, with the gap below them (none
/// without items).
fn error_rows_height(items: &[AttentionItem], width: f32, cx: &App) -> f32 {
    if items.is_empty() {
        return 0.0;
    }
    let rows: f32 = items
        .iter()
        .map(|item| toolcrab_ui::attention::row_height(item, width, cx))
        .sum();
    rows + (items.len() - 1) as f32 * tokens::ROW_GAP + tokens::GAP
}

impl Render for IslandView {
    /// Decision record: `docs/adr/0060-island-pointer-events.md`.
    /// Decision record: `docs/adr/0074-theme-and-translucent-windows.md`.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reread_reduce_motion();
        self.sync_mark(window, cx);
        let now = self.now();
        let progress = self.progress.value(now);
        let peek = self.peek.value(now).max(0.0);
        let danger = cx.theme().danger;
        let palette = Palette {
            info: cx.theme().info,
            warning: cx.theme().warning,
            error: danger,
        };
        if self.built {
            let (width, height) = (self.wanted_width(cx), self.wanted_content_height(cx));
            if (width - self.content_width.target()).abs() > 0.5
                || (height - self.content_height.target()).abs() > 0.5
            {
                self.resize(width, height);
            }
        }
        if !self.global_pointer {
            self.update_click_through(window, cx);
        }
        // After the resize above: a size change that starts in this frame must ask for the next
        // frame, or the shape waits for some other redraw and then jumps to its end.
        let animating = !self.progress.settled(now)
            || !self.peek.settled(now)
            || !self.content_width.settled(now)
            || !self.content_height.settled(now)
            || !self.ears_left.settled(now)
            || !self.ears_right.settled(now)
            || !self.ears_out.settled(now)
            || !self.ears_alpha.settled(now);
        if animating {
            window.request_animation_frame();
        }
        if self.progress.target() == 0.0 && !animating && self.built {
            self.sections.clear();
            self.quick.clear();
            self.panel = None;
            self.built = false;
        }
        if self.ears_alpha.target() == 0.0 && self.ears_alpha.settled(now) {
            self.ear_item = None;
        }
        self.update_capture(window, cx);

        let screen = self.screen;
        let width = self.frame.width;
        let frame = paint(
            &screen,
            width,
            FrameState {
                progress,
                target: self.progress.target(),
                peek,
                content_width: self.content_width.value(now),
                content_height: self.content_height.value(now),
                reduce_motion: self.reduce_motion,
                has_content: self.built,
                ears: Sides {
                    left: self.ears_left.value(now).max(0.0),
                    right: self.ears_right.value(now).max(0.0),
                },
                ears_out: self.ears_out.value(now),
                ears_alpha: if self.ear_item.is_some() {
                    self.ears_alpha.value(now)
                } else {
                    0.0
                },
            },
        );
        if debug_island() && self.dumped != Some(self.machine.phase()) && !animating {
            self.dumped = Some(self.machine.phase());
            let bounds = painted_bounds(&frame, width);
            log::info!(
                "island: {:?} painted {bounds:?} in a window of {} × {}; {}",
                self.machine.phase(),
                self.frame.width,
                self.frame.height,
                toolcrab_platform::overlay_debug(window)
                    .unwrap_or_else(|error| format!("{error:#}"))
            );
        }
        let (held, left) = if frame.strip.is_some() {
            self.board.strip_activities()
        } else {
            (Vec::new(), None)
        };
        // The ear glyphs, then the strip's segments: the order in which a tie picks the pulse.
        let ear_marks = self.ear_item.iter().flat_map(|item| {
            item.glyphs.iter().map(|glyph| {
                let active = if glyph.recording {
                    danger
                } else {
                    gpui::white()
                };
                (glyph.source, glyph.attention, active)
            })
        });
        let strip_marks_drawn = held.iter().map(|activity| {
            (
                Source::Activity(activity.id),
                activity.shown_attention(),
                strip_mark_colour(activity.glyph, danger),
            )
        });
        let marks: Vec<_> = ear_marks.chain(strip_marks_drawn).collect();
        let raised = raised_attentions(&self.board, Instant::now());
        let drawn: Vec<_> = marks
            .iter()
            .filter_map(|(source, attention, _)| attention.map(|attention| (*source, attention)))
            .collect();
        self.pulses.sync(&raised, &drawn, now);
        let motion = self.pulse_for_attention && !self.reduce_motion;
        let (mut looks, breathing) = mark_looks(&marks, &self.pulses, now, motion, &palette);
        let strip_looks = looks.split_off(looks.len() - held.len());
        let ear_looks = looks;
        let strip = frame.strip.map(|(line, alpha)| {
            let marks = strip_marks(line, held.len(), left);
            let looks: Vec<_> = marks.held.iter().copied().zip(strip_looks).collect();
            let glows = looks
                .iter()
                .filter(|(_, look)| look.glow.a > 0.0)
                .map(|(rect, look)| {
                    let glow = Rect {
                        x: rect.x - STRIP_GLOW,
                        y: rect.y - STRIP_GLOW,
                        width: rect.width + 2.0 * STRIP_GLOW,
                        height: rect.height + 2.0 * STRIP_GLOW,
                    };
                    (glow, look.glow)
                });
            let held = looks.iter().map(|(rect, look)| (*rect, look.colour));
            let held: Vec<_> = glows.chain(held).collect();
            let track = if self.hovered() {
                STRIP_HOVERED
            } else {
                STRIP_TRACK
            };
            let left = marks.left.map(|rect| (rect, STRIP_LEFT));
            std::iter::once((strip_edge(line), STRIP_EDGE_COLOUR))
                .chain(std::iter::once((line, track)))
                .chain(left)
                .chain(held)
                .map(|(rect, colour)| (rect, colour.opacity(alpha)))
                .collect::<Vec<(Rect, gpui::Hsla)>>()
        });
        if breathing {
            window.request_animation_frame();
            self._pulse_end = None;
        } else {
            self.schedule_pulse_end(now, cx);
        }
        let card = frame.content.map(|(rect, opacity)| {
            let top_radius = if self.screen.strip() {
                0.0
            } else {
                tokens::RADIUS_CONTROL * 1.5
            };
            (
                card_outline(rect, &frame.shape, top_radius),
                cx.theme().background.opacity(opacity),
                card_edge(rect, &frame.shape, top_radius, CARD_EDGE),
                cx.theme().border.opacity(opacity),
            )
        });
        let look = glass::look(glass::Place::Island, cx);
        if glass::mask::on(glass::Place::Island, cx) {
            glass::mask::show(blur_mask(&frame, width), window, cx);
        }
        let feeds_pointer = !self.global_pointer;
        let feed = cx.entity().downgrade();
        let painter = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if feeds_pointer && let Some(view) = feed.upgrade() {
                    view.read(cx).feed_window_pointer(window);
                }
                let origin = bounds.origin;
                for (rect, colour) in strip.iter().flatten() {
                    let at = Bounds::new(
                        point(origin.x + px(rect.x), origin.y + px(rect.y)),
                        size(px(rect.width), px(rect.height)),
                    );
                    window.paint_quad(gpui::fill(at, *colour).corner_radii(px(rect.height / 2.0)));
                }
                let draw = |steps: &[PathStep],
                            colour: gpui::Hsla,
                            stroke: Option<f32>,
                            window: &mut Window| {
                    let mut path = match stroke {
                        Some(line) => gpui::PathBuilder::stroke(px(line)),
                        None => gpui::PathBuilder::fill(),
                    };
                    trace(steps, origin, &mut path);
                    if stroke.is_none() {
                        path.close();
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, colour);
                    }
                };
                let fill = |shape: &Shape, alpha: f32, window: &mut Window| {
                    if alpha > 0.0 && shape.height > 0.0 {
                        draw(
                            &outline(shape, width),
                            gpui::black().opacity(alpha),
                            None,
                            window,
                        );
                    }
                };
                if look.translucent {
                    let card = card
                        .as_ref()
                        .map(|(steps, colour, ..)| (&steps[..], *colour));
                    for coat in coats(&frame, width, card, look) {
                        let options = gpui::FillOptions::default().with_fill_rule(coat.rule);
                        let mut path =
                            gpui::PathBuilder::fill().with_style(gpui::PathStyle::Fill(options));
                        for part in &coat.parts {
                            trace(part, origin, &mut path);
                            path.close();
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, coat.colour);
                        }
                    }
                    return;
                }
                if let Some((ears, alpha)) = &frame.ears {
                    fill(ears, *alpha, window);
                }
                if let Some((base, alpha)) = &frame.base {
                    fill(base, *alpha, window);
                }
                fill(&frame.shape, frame.shape_alpha, window);
                if let Some((steps, colour, edge, border)) = &card {
                    draw(steps, *colour, None, window);
                    draw(edge, *border, Some(CARD_EDGE), window);
                }
            },
        )
        .absolute()
        .size_full();

        let content = frame.content.map(|(rect, opacity)| {
            let inner = self.render_content(cx);
            div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
                .overflow_hidden()
                .opacity(opacity)
                .child(
                    v_flex()
                        .size_full()
                        .p(px(CARD_PADDING))
                        .gap(px(tokens::GAP))
                        .text_color(cx.theme().foreground)
                        .child(inner),
                )
        });

        if content.is_some() && std::mem::take(&mut self.section_focus_pending) {
            cx.defer_in(window, |view, window, cx| {
                if matches!(view.machine.phase(), Phase::Expanded { by_hover: false })
                    && let Some(section) = view.sections.get(view.active)
                {
                    (section.focus)(window, cx);
                }
            });
        }

        let close_button = self
            .screen
            .strip()
            .then(|| {
                frame
                    .content
                    .map(|(_, opacity)| (frame.shape.body(width), opacity))
            })
            .flatten()
            .map(|(body, opacity)| {
                let band = top_clearance(&self.screen);
                let inset = (band - tokens::ICON_BUTTON) / 2.0;
                let entity = cx.entity();
                div()
                    .absolute()
                    .left(px(body.x + body.width - tokens::ICON_BUTTON - inset))
                    .top(px(body.y + inset))
                    .opacity(opacity)
                    .child(
                        toolcrab_ui::icon_button(
                            "island-close",
                            Icon::from(Lucide::X).text_color(gpui::white()),
                            toolcrab_ui::t!("menus.window.close"),
                        )
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .foreground(gpui::white())
                                .hover(gpui::white().opacity(0.2))
                                .active(gpui::white().opacity(0.3)),
                        )
                        .debug_selector(|| "island-close".into())
                        .on_first_click(move |_, window, cx| {
                            entity.update(cx, |view, cx| {
                                let before = view.machine.phase();
                                let effect = view.machine.close();
                                view.after_step(before, effect, window, cx);
                            });
                        }),
                    )
            });

        let ears =
            frame
                .ear_content
                .zip(self.ear_item.as_ref())
                .map(|((layout, opacity), item)| {
                    render_ears(item, layout, opacity, &ear_looks, ear_detail_colour(look))
                });

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close_action))
            .on_action(cx.listener(Self::next_section))
            .size_full()
            .relative()
            .child(painter)
            .children(ears)
            .children(content)
            .children(close_button)
    }
}

/// The strip's own colour: light, so that with its dark edge it shows on a dark and on a light
/// panel, whitest while the pointer is on it.
const STRIP_TRACK: gpui::Hsla = gpui::Hsla {
    h: 0.0,
    s: 0.0,
    l: 0.94,
    a: 0.95,
};
const STRIP_HOVERED: gpui::Hsla = gpui::Hsla {
    h: 0.0,
    s: 0.0,
    l: 1.0,
    a: 1.0,
};
/// The soft dark edge around the strip ([`STRIP_EDGE`] wide), under it and its marks.
const STRIP_EDGE_COLOUR: gpui::Hsla = gpui::Hsla {
    h: 0.0,
    s: 0.0,
    l: 0.0,
    a: 0.55,
};
const STRIP_LEFT: gpui::Hsla = gpui::Hsla {
    h: 212.0 / 360.0,
    s: 0.9,
    l: 0.6,
    a: 1.0,
};

/// The colour of a holding activity's segment on the strip; a recording takes the theme's
/// `danger`.
fn strip_mark_colour(glyph: Glyph, danger: gpui::Hsla) -> gpui::Hsla {
    match glyph {
        Glyph::Coffee => gpui::Hsla {
            h: 36.0 / 360.0,
            s: 0.95,
            l: 0.55,
            a: 1.0,
        },
        Glyph::Dictation => danger,
        _ => gpui::Hsla {
            h: 0.0,
            s: 0.0,
            l: 0.9,
            a: 1.0,
        },
    }
}

/// How far a mark's glow reaches past it on the strip.
const STRIP_GLOW: f32 = 2.0;
/// The blur of the glow around an ear glyph.
const EAR_GLOW_BLUR: f32 = 6.0;

/// The look of each of `marks` (what it shows, its attention, its own colour) at `now`: at most one
/// pulses ([`attention::pulsing_mark`]), the others keep their tone still. True when one breathes,
/// so the next frame differs.
fn mark_looks(
    marks: &[(Source, Option<Attention>, gpui::Hsla)],
    pulses: &PulseClock,
    now: Time,
    motion: bool,
    palette: &Palette,
) -> (Vec<MarkLook>, bool) {
    let since = |source, attention| pulses.since(source, attention, now);
    let pulsing: Vec<Option<Tone>> = marks
        .iter()
        .map(|(source, attention, _)| {
            let attention = (*attention)?;
            since(*source, attention)
                .filter(|since| attention::pulses(attention, *since))
                .map(|_| attention.tone)
        })
        .collect();
    let chosen = attention::pulsing_mark(&pulsing);
    let mut breathing = false;
    let looks = marks
        .iter()
        .enumerate()
        .map(|(index, (source, attention, active))| {
            let breath = attention.map_or(Breath::Still, |attention| {
                let since = since(*source, attention).unwrap_or(0.0);
                attention::breath(attention, since, chosen == Some(index), motion)
            });
            breathing |= matches!(breath, Breath::At(_));
            attention::mark_look(
                attention.map(|attention| attention.tone),
                breath,
                *active,
                palette,
                gpui::black(),
            )
        })
        .collect();
    (looks, breathing)
}

/// The ids of the activities on `board` besides the attention mark, with an attention or not:
/// a Resume takes the activity's attention a frame before its item goes.
fn other_activities(board: &Board) -> Vec<&'static str> {
    board
        .activities()
        .iter()
        .map(|activity| activity.id)
        .filter(|id| *id != attention::MARK)
        .collect()
}

/// The attentions raised now that show on the closed island: those of the activities, shown or
/// hidden, and of the notice that shows (a notice pulses [`Pulse::Once`]).
fn raised_attentions(board: &Board, now: Instant) -> Vec<(Source, Attention)> {
    let activities = board.activities().iter().filter_map(|activity| {
        activity
            .shown_attention()
            .map(|attention| (Source::Activity(activity.id), attention))
    });
    let notice = board.notice(now).and_then(|notice| {
        notice.shown_tone().map(|tone| {
            (
                Source::Notice(notice.kind),
                Attention {
                    tone,
                    pulse: Pulse::Once,
                },
            )
        })
    });
    activities.chain(notice).collect()
}

/// One fill of the translucent look: closed outlines, filled together by `rule`.
struct Coat {
    parts: Vec<Vec<PathStep>>,
    rule: gpui::FillRule,
    /// With the look's opacity in it.
    colour: gpui::Hsla,
}

/// What the translucent look paints for `frame` in a window `width` wide, lowest first; `card`
/// is the content card's outline and colour. Where shapes overlap, all coats together cover as
/// much as the strongest shape there alone, or they would add up and hide what is behind.
fn coats(
    frame: &Paint,
    width: f32,
    card: Option<(&[PathStep], gpui::Hsla)>,
    look: glass::Look,
) -> Vec<Coat> {
    use gpui::FillRule::{EvenOdd, NonZero};
    let coat = |parts, rule, alpha: f32, colour: gpui::Hsla| Coat {
        parts,
        rule,
        colour: look.paint(colour.opacity(alpha)),
    };
    let black = gpui::black();
    let mut shapes = black_shapes(frame);
    // The open shape comes last; its card takes a part out of it.
    let with_card = card.and_then(|card| shapes.pop().zip(Some(card)));
    let mut covered = with_card.map_or(0.0, |((_, alpha), _)| alpha);
    let mut levels: Vec<f32> = shapes.iter().map(|(_, alpha)| *alpha).collect();
    levels.sort_by(f32::total_cmp);
    let mut coats = Vec::new();
    for level in levels {
        let alpha = look.under(level, covered);
        if alpha > 0.0 {
            let parts = shapes.iter().filter(|(_, alpha)| *alpha >= level);
            let parts = parts.map(|(shape, _)| outline(shape, width)).collect();
            coats.push(coat(parts, NonZero, alpha, black));
            covered = level;
        }
    }
    if let Some(((shape, alpha), (steps, colour))) = with_card {
        let steps = steps.to_vec();
        let shape = outline(&shape, width);
        coats.push(coat(vec![shape, steps.clone()], EvenOdd, alpha, black));
        coats.push(coat(vec![steps], EvenOdd, alpha, black.blend(colour)));
    }
    coats
}

/// The blur under the black shapes of `frame`, in a window `width` wide.
fn blur_mask(frame: &Paint, width: f32) -> BlurMask {
    let outlines: Vec<_> = black_shapes(frame)
        .iter()
        .map(|(shape, alpha)| BlurOutline {
            steps: blur_steps(&outline(shape, width)),
            alpha: f64::from(*alpha),
        })
        .collect();
    if outlines.is_empty() {
        BlurMask::Hidden
    } else {
        BlurMask::Outlines(outlines)
    }
}

/// [`outline`]'s steps for the blur's mask; it has no [`PathStep::Arc`], which would become a
/// straight line.
fn blur_steps(steps: &[PathStep]) -> Vec<BlurStep> {
    let wide = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
    let mut from = (0.0, 0.0);
    steps
        .iter()
        .map(|step| {
            let (to, step) = match *step {
                PathStep::Move(x, y) => (wide((x, y)), BlurStep::Move(wide((x, y)))),
                PathStep::Line(x, y) => (wide((x, y)), BlurStep::Line(wide((x, y)))),
                PathStep::Quad(to, control) => (
                    wide(to),
                    glass::mask::quadratic(from, wide(to), wide(control)),
                ),
                PathStep::Arc(to, _) => (wide(to), BlurStep::Line(wide(to))),
            };
            from = to;
            step
        })
        .collect()
}

/// Adds `steps` (window-local, the window at `origin`) to `path`.
fn trace(steps: &[PathStep], origin: gpui::Point<gpui::Pixels>, path: &mut gpui::PathBuilder) {
    let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    for step in steps {
        match *step {
            PathStep::Move(x, y) => path.move_to(at(x, y)),
            PathStep::Line(x, y) => path.line_to(at(x, y)),
            PathStep::Quad((x, y), (cx, cy)) => path.curve_to(at(x, y), at(cx, cy)),
            PathStep::Arc((x, y), r) => {
                path.arc_to(point(px(r), px(r)), px(0.0), false, true, at(x, y))
            }
        }
    }
}

fn ear_item(item: &Item<'_>) -> EarItem {
    let clean = |label: &Label| -> Option<gpui::SharedString> {
        let text = label_text(label).replace(['\n', '\r'], " ");
        (!text.is_empty()).then(|| text.into())
    };
    match item {
        Item::Notice(notice) => EarItem {
            glyphs: vec![EarGlyph {
                glyph: notice.glyph,
                recording: false,
                left: None,
                source: Source::Notice(notice.kind),
                attention: notice.shown_tone().map(|tone| Attention {
                    tone,
                    pulse: Pulse::Once,
                }),
            }],
            text: clean(&notice.text),
            detail: notice.detail.as_ref().map(|detail| match detail {
                Detail::Text(text) => EarDetail::Text(clean(text).unwrap_or_default()),
                Detail::Meter(level) => EarDetail::Meter(*level),
            }),
        },
        Item::Activities(row) => EarItem {
            glyphs: row
                .iter()
                .map(|activity| EarGlyph {
                    glyph: activity.glyph,
                    recording: activity.glyph == Glyph::Dictation,
                    left: activity.left,
                    source: Source::Activity(activity.id),
                    attention: activity.shown_attention(),
                })
                .collect(),
            text: row
                .last()
                .filter(|activity| activity.left.is_none())
                .and_then(|activity| activity.text.as_ref())
                .and_then(clean),
            detail: None,
        },
    }
}

/// The icon of a glyph; `None` for a colour swatch, which is drawn instead.
fn glyph_icon(glyph: Glyph) -> Option<Lucide> {
    match glyph {
        Glyph::Clipboard => Some(Lucide::Clipboard),
        Glyph::Speaker => Some(Lucide::Volume2),
        Glyph::SpeakerMuted => Some(Lucide::VolumeX),
        Glyph::Coffee => Some(Lucide::Coffee),
        Glyph::Timer => Some(Lucide::Timer),
        Glyph::Headphones => Some(Lucide::Headphones),
        Glyph::Bluetooth => Some(Lucide::Bluetooth),
        Glyph::Display => Some(Lucide::Monitor),
        Glyph::Lock => Some(Lucide::Lock),
        Glyph::Agent => Some(Lucide::Bot),
        Glyph::Dictation => Some(Lucide::MicAudioLines),
        Glyph::Pipette => Some(Lucide::Pipette),
        Glyph::Attention(tone) => Some(toolcrab_ui::attention::icon(tone)),
        Glyph::Swatch(_) => None,
    }
}

fn glyph_element(glyph: Glyph, foreground: gpui::Hsla) -> gpui::AnyElement {
    match (glyph, glyph_icon(glyph)) {
        (_, Some(icon)) => Icon::from(icon)
            .size(px(GLYPH_SIZE))
            .flex_none()
            .text_color(foreground)
            .into_any_element(),
        (Glyph::Swatch(rgb), None) => div()
            .size(px(GLYPH_SIZE))
            .flex_none()
            .rounded(px(3.0))
            .border_1()
            .border_color(foreground.opacity(0.6))
            .bg(gpui::rgb(rgb))
            .into_any_element(),
        _ => div().size(px(GLYPH_SIZE)).flex_none().into_any_element(),
    }
}

/// A ring of [`GLYPH_SIZE`] for an activity with `left` (0–1) still to go: a dim full circle and
/// over it a bright arc from 12 o'clock.
fn ring_element(left: f32, foreground: gpui::Hsla) -> gpui::AnyElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let centre = bounds.center();
            let centre = (f32::from(centre.x), f32::from(centre.y));
            let radius = (GLYPH_SIZE - RING_STROKE) / 2.0;
            let stroke = |points: Vec<(f32, f32)>, colour: gpui::Hsla, window: &mut Window| {
                let mut path = gpui::PathBuilder::stroke(px(RING_STROKE));
                for (index, (x, y)) in points.into_iter().enumerate() {
                    let at = point(px(x), px(y));
                    if index == 0 {
                        path.move_to(at);
                    } else {
                        path.line_to(at);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, colour);
                }
            };
            stroke(
                ring_arc(centre, radius, 1.0),
                foreground.opacity(0.25),
                window,
            );
            stroke(ring_arc(centre, radius, left), foreground, window);
        },
    )
    .size(px(GLYPH_SIZE))
    .flex_none()
    .into_any_element()
}

/// The colour of an ear item's detail text: a quiet grey on the island's black, stronger where
/// `look` lets a light background through.
fn ear_detail_colour(look: glass::Look) -> gpui::Hsla {
    // Opaque: `readable_muted` does not see a text's own opacity.
    let quiet = gpui::hsla(0.0, 0.0, 0.7, 1.0);
    glass::readable_muted(quiet, gpui::white(), &[gpui::black()], look)
}

/// The icons and text (left part) and the detail or meter (right part) of an ear item; each
/// glyph as its look in `looks` (one per glyph, in order) says, a detail text in
/// `detail_colour`.
fn render_ears(
    item: &EarItem,
    layout: EarLayout,
    opacity: f32,
    looks: &[MarkLook],
    detail_colour: gpui::Hsla,
) -> gpui::AnyElement {
    let foreground = gpui::white();
    let icons: Vec<_> = item
        .glyphs
        .iter()
        .zip(looks)
        .map(|(glyph, look)| {
            let mark = match glyph.left {
                Some(left) => ring_element(left, look.colour),
                None => glyph_element(glyph.glyph, look.colour),
            };
            if look.glow.a <= 0.0 {
                return mark;
            }
            div()
                .flex_none()
                .size(px(GLYPH_SIZE))
                .rounded_full()
                .shadow(vec![gpui::BoxShadow {
                    color: look.glow,
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(EAR_GLOW_BLUR),
                    spread_radius: px(1.0),
                    inset: false,
                }])
                .child(mark)
                .into_any_element()
        })
        .collect();
    let text = item.text.clone().map(|text| {
        div()
            .min_w_0()
            .truncate()
            .text_size(px(NOTICE_TEXT_SIZE))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(foreground)
            .child(text)
    });
    let detail = item.detail.clone().map(|detail| match detail {
        EarDetail::Text(text) => div()
            .min_w_0()
            .truncate()
            .text_size(px(NOTICE_TEXT_SIZE))
            .text_color(detail_colour)
            .child(text)
            .into_any_element(),
        EarDetail::Meter(level) => div()
            .flex_none()
            .w(px(METER_WIDTH))
            .h(px(METER_HEIGHT))
            .rounded_full()
            .bg(foreground.opacity(0.25))
            .child(
                div()
                    .h_full()
                    .w(px(METER_WIDTH * level))
                    .rounded_full()
                    .bg(foreground),
            )
            .into_any_element(),
    });
    let place = |rect: Rect| {
        h_flex()
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .overflow_hidden()
            .items_center()
            .gap(px(GLYPH_GAP))
            .opacity(opacity)
    };
    match layout {
        EarLayout::Split { left, right } => div()
            .absolute()
            .size_full()
            .child(place(left).children(icons).children(text))
            .child(place(right).justify_end().children(detail))
            .into_any_element(),
        EarLayout::Inline(rect) => place(rect)
            .justify_center()
            .children(icons)
            .children(text)
            .children(detail)
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::service::tuning::TOP_CLOSE_GRACE;

    #[test]
    fn the_blur_mask_follows_the_outline_and_is_hidden_without_a_shape() {
        let shape = Shape {
            height: 0.0,
            ..Shape::closed(&Screen {
                frame: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1728.0,
                    height: 1117.0,
                },
                menu_bar_height: 33.0,
                notch: Some((185.0, 32.0)),
                centre_x: None,
                over_foreign_content: false,
                strip_thickness: 4.0,
            })
        };
        let frame = |shape, shape_alpha| Paint {
            strip: None,
            base: None,
            shape,
            shape_alpha,
            content: None,
            ears: None,
            ear_content: None,
        };
        let tall = Shape {
            height: 32.0,
            ..shape
        };
        assert_eq!(blur_mask(&frame(shape, 1.0), 600.0), BlurMask::Hidden);
        assert_eq!(blur_mask(&frame(tall, 0.0), 600.0), BlurMask::Hidden);
        let BlurMask::Outlines(outlines) = blur_mask(&frame(tall, 0.25), 600.0) else {
            panic!("a shape has an outline");
        };
        assert_eq!(outlines.len(), 1);
        assert_eq!(outlines[0].alpha, 0.25);
        let end = |step: &BlurStep| match *step {
            BlurStep::Move(to) | BlurStep::Line(to) | BlurStep::Curve { to, .. } => to,
        };
        let wanted: Vec<(f64, f64)> = outline(&tall, 600.0)
            .iter()
            .map(|step| match *step {
                PathStep::Move(x, y) | PathStep::Line(x, y) => (x, y),
                PathStep::Quad(to, _) | PathStep::Arc(to, _) => to,
            })
            .map(|(x, y)| (f64::from(x), f64::from(y)))
            .collect();
        assert_eq!(
            outlines[0].steps.iter().map(end).collect::<Vec<_>>(),
            wanted
        );
        let (from, control) = (wanted[1], (wanted[2].0, wanted[1].1));
        assert_eq!(
            outlines[0].steps[2],
            glass::mask::quadratic(from, wanted[2], control)
        );
    }

    const WINDOW: f32 = 684.0;

    fn mac_screen(notch: Option<(f32, f32)>) -> Screen {
        Screen {
            frame: Rect {
                x: 0.0,
                y: 0.0,
                width: 1728.0,
                height: 1117.0,
            },
            menu_bar_height: 33.0,
            notch,
            centre_x: None,
            over_foreign_content: notch.is_none(),
            strip_thickness: 4.0,
        }
    }

    const NOTCH: Option<(f32, f32)> = Some((185.0, 32.0));

    fn frame_state(progress: f32, target: f32, reduce_motion: bool) -> FrameState {
        FrameState {
            progress,
            target,
            peek: 0.0,
            content_width: 572.0,
            content_height: 300.0,
            reduce_motion,
            has_content: true,
            ears: Sides::default(),
            ears_out: 0.0,
            ears_alpha: 0.0,
        }
    }

    /// `state` with an item fully out, as opaque as `alpha`.
    fn with_item(state: FrameState, alpha: f32) -> FrameState {
        FrameState {
            ears: Sides {
                left: 40.0,
                right: 40.0,
            },
            ears_out: 1.0,
            ears_alpha: alpha,
            ..state
        }
    }

    fn see_through(alpha: f32) -> glass::Look {
        glass::Look {
            window: gpui::WindowBackgroundAppearance::Transparent,
            alpha,
            translucent: true,
        }
    }

    /// Whether `at` is in the closed outlines `parts`, filled together by `rule`.
    fn filled(parts: &[Vec<PathStep>], rule: gpui::FillRule, at: (f32, f32)) -> bool {
        let mut winding = 0;
        for part in parts {
            let mut corners: Vec<(f32, f32)> = Vec::new();
            for step in part {
                match *step {
                    PathStep::Move(x, y) | PathStep::Line(x, y) | PathStep::Arc((x, y), _) => {
                        corners.push((x, y));
                    }
                    PathStep::Quad(to, control) => {
                        let from = *corners.last().expect("a curve has a start");
                        corners.extend((1..=16).map(|step| {
                            let t = step as f32 / 16.0;
                            let mix = |a: f32, b: f32, c: f32| {
                                (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * b + t * t * c
                            };
                            (mix(from.0, control.0, to.0), mix(from.1, control.1, to.1))
                        }));
                    }
                }
            }
            for (index, a) in corners.iter().enumerate() {
                let b = corners[(index + 1) % corners.len()];
                if (a.1 <= at.1) != (b.1 <= at.1)
                    && a.0 + (at.1 - a.1) / (b.1 - a.1) * (b.0 - a.0) > at.0
                {
                    winding += if b.1 > a.1 { 1 } else { -1 };
                }
            }
        }
        match rule {
            gpui::FillRule::EvenOdd => winding % 2 != 0,
            gpui::FillRule::NonZero => winding != 0,
        }
    }

    /// How much of what is behind the island all coats of `state` together hide, by point.
    fn cover(screen: &Screen, state: FrameState, look: glass::Look) -> impl Fn((f32, f32)) -> f32 {
        let frame = paint(screen, WINDOW, state);
        let card = frame
            .content
            .map(|(rect, _)| card_outline(rect, &frame.shape, 0.0));
        let card = card.as_ref().map(|steps| (&steps[..], gpui::white()));
        let coats = coats(&frame, WINDOW, card, look);
        move |at| {
            let clear = coats
                .iter()
                .filter(|coat| filled(&coat.parts, coat.rule, at))
                .fold(1.0, |clear, coat| clear * (1.0 - coat.colour.a));
            1.0 - clear
        }
    }

    #[track_caller]
    fn assert_near(is: f32, wanted: f32, what: &str) {
        assert!((is - wanted).abs() < 0.001, "{what}: {is}, not {wanted}");
    }

    #[test]
    fn a_notice_beside_a_closed_strip_leaves_the_strip_uncovered() {
        let screen = mac_screen(None);
        assert!(screen.strip());
        let line = Shape::closed(&screen).body(WINDOW);
        let capsule = Shape::capsule(&screen).body(WINDOW);
        let on_strip = [0.05, 0.25, 0.5, 0.75, 0.95]
            .map(|share| (line.x + line.width * share, line.height / 2.0));
        let in_capsule = (WINDOW / 2.0, capsule.y + capsule.height / 2.0);
        assert!(line.height / 2.0 < capsule.y, "the capsule is below it");
        for opacity in [0.4, 0.7, 1.0] {
            let look = see_through(opacity);
            for reduce_motion in [false, true] {
                let closed = frame_state(0.0, 0.0, reduce_motion);
                let item = with_item(closed, 1.0);
                for at in on_strip {
                    assert_eq!(cover(&screen, closed, look)(at), 0.0, "without an item");
                    assert_eq!(cover(&screen, item, look)(at), 0.0, "{at:?}");
                }
                assert_near(cover(&screen, item, look)(in_capsule), opacity, "notice");
                let peeked = FrameState { peek: 1.0, ..item };
                assert_near(cover(&screen, peeked, look)(on_strip[2]), opacity, "peek");
            }
        }
    }

    #[test]
    fn with_reduce_motion_the_ears_fade_at_their_own_opacity_beside_a_steady_notch() {
        let screen = mac_screen(NOTCH);
        let sides = Sides {
            left: 40.0,
            right: 40.0,
        };
        let (notch, ear) = ((WINDOW / 2.0, 10.0), (WINDOW / 2.0 - 110.0, 10.0));
        let comes = ears_target(Some(sides), true, Sides::default(), 0.0);
        let goes = ears_target(None, true, comes.sides, comes.out);
        for opacity in [0.4, 0.7, 1.0] {
            let look = see_through(opacity);
            for (from, to) in [(goes, comes), (comes, goes)] {
                for share in [0.0, 0.25, 0.5, 0.9, 1.0] {
                    let alpha = from.alpha + (to.alpha - from.alpha) * share;
                    let state = FrameState {
                        ears: to.sides,
                        ears_out: to.out,
                        ears_alpha: alpha,
                        ..frame_state(0.0, 0.0, true)
                    };
                    let cover = cover(&screen, state, look);
                    assert_near(cover(ear), opacity * alpha, "ear");
                    assert_near(cover(notch), opacity, "notch");
                }
            }
        }
    }

    #[test]
    fn shapes_of_different_opacity_cover_each_point_once_as_the_strongest_one() {
        let look = see_through(0.7);
        let notched = mac_screen(NOTCH);
        let (notch, ear, open) = (
            (WINDOW / 2.0, 10.0),
            (WINDOW / 2.0 - 110.0, 10.0),
            (WINDOW / 2.0 - 200.0, 10.0),
        );
        for has_content in [false, true] {
            for (fade, ears) in [(0.2, 0.6), (0.6, 0.2), (0.5, 0.5), (1.0, 0.5)] {
                let state = FrameState {
                    has_content,
                    ..with_item(frame_state(fade, 1.0, true), ears)
                };
                let cover = cover(&notched, state, look);
                assert_near(cover(open), 0.7 * fade, "open");
                assert_near(cover(ear), 0.7 * fade.max(ears), "ear");
                assert_near(cover(notch), 0.7, "notch");
            }
        }
        let strip = mac_screen(None);
        let line = Shape::closed(&strip).body(WINDOW);
        for reduce_motion in [false, true] {
            let state = FrameState {
                peek: 0.3,
                ..with_item(frame_state(0.0, 0.0, reduce_motion), 1.0)
            };
            let cover = cover(&strip, state, look);
            assert_near(cover((line.x + 10.0, 2.0)), 0.7 * 0.3, "peeking strip");
            assert_near(cover((WINDOW / 2.0, 15.0)), 0.7, "notice");
        }
    }

    #[test]
    fn the_ears_detail_text_reads_over_a_white_window_as_far_as_white_can() {
        let contrast = |text: gpui::Hsla, opacity: f32| {
            let luminance = |grey: f32| {
                if grey <= 0.04045 {
                    grey / 12.92
                } else {
                    ((grey + 0.055) / 1.055).powf(2.4)
                }
            };
            (luminance(text.l) + 0.05) / (luminance(1.0 - opacity) + 0.05)
        };
        let quiet = gpui::white().opacity(0.7);
        let on_black = gpui::black().blend(quiet);
        let at = |opacity| ear_detail_colour(see_through(opacity));
        assert_near(at(1.0).l, on_black.l, "nothing shows through");
        let solid = glass::Look {
            translucent: false,
            ..see_through(1.0)
        };
        assert_near(ear_detail_colour(solid).l, on_black.l, "solid");

        assert!(contrast(on_black, 0.7) < 4.5, "too weak without help");
        assert!(contrast(at(0.7), 0.7) >= 4.5);
        let lowest = f32::from(glass::MIN_OPACITY) / 100.0;
        assert!(contrast(at(lowest), lowest) >= 4.5, "the lowest opacity");
        assert!(at(0.7).l < 1.0, "still quieter than the text beside it");
        assert!(contrast(gpui::white(), 0.4) < 4.5, "nothing is enough");
        assert_near(at(0.4).l, 1.0, "the strongest there is");
        for opacity in [0.4, 0.7, 1.0] {
            assert_eq!((at(opacity).s, at(opacity).a), (0.0, 1.0));
        }
    }

    #[test]
    fn the_painter_covers_exactly_the_shapes_the_blur_lies_under() {
        for screen in [mac_screen(NOTCH), mac_screen(None)] {
            for reduce_motion in [false, true] {
                for (progress, target) in [(0.0, 0.0), (0.5, 1.0), (0.9, 1.0), (1.0, 1.0)] {
                    let state = frame_state(progress, target, reduce_motion);
                    let empty = FrameState {
                        has_content: false,
                        ..state
                    };
                    for state in [
                        state,
                        with_item(state, 1.0),
                        empty,
                        with_item(empty, 1.0),
                        FrameState { peek: 0.5, ..state },
                    ] {
                        let shapes = black_shapes(&paint(&screen, WINDOW, state));
                        let outlines: Vec<_> = shapes
                            .iter()
                            .map(|(shape, _)| outline(shape, WINDOW))
                            .collect();
                        let cover = cover(&screen, state, see_through(0.7));
                        for x in (0..WINDOW as u32).step_by(11) {
                            for y in (0..360).step_by(9) {
                                let at = (x as f32 + 0.3, y as f32 + 0.4);
                                assert_eq!(
                                    cover(at) > 0.0,
                                    filled(&outlines, gpui::FillRule::NonZero, at),
                                    "{at:?} in {state:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_blur_is_as_large_as_the_open_shape_and_its_card_all_through_the_motion() {
        for screen in [mac_screen(NOTCH), mac_screen(None)] {
            for (target, progress) in [(1.0, 0.1), (1.0, 0.7), (1.0, 1.0), (1.0, 1.05), (0.0, 0.8)]
            {
                let frame = paint(&screen, WINDOW, frame_state(progress, target, false));
                let BlurMask::Outlines(outlines) = blur_mask(&frame, WINDOW) else {
                    panic!("no blur at {progress}");
                };
                assert_eq!(outlines.len(), 1);
                let ends = outlines[0].steps.iter().map(|step| match *step {
                    BlurStep::Move(to) | BlurStep::Line(to) | BlurStep::Curve { to, .. } => to,
                });
                let (mut left, mut right, mut bottom) = (f64::MAX, f64::MIN, f64::MIN);
                for (x, y) in ends {
                    (left, right, bottom) = (left.min(x), right.max(x), bottom.max(y));
                }
                let close = |a: f64, b: f32| (a - f64::from(b)).abs() < 0.01;
                let body = frame.shape.body(WINDOW);
                let ear = frame.shape.ear;
                assert!(close(left, body.x - ear), "{progress}: {left}");
                assert!(
                    close(right, body.x + body.width + ear),
                    "{progress}: {right}"
                );
                assert!(close(bottom, body.y + body.height), "{progress}: {bottom}");
                assert_eq!(frame.content.is_some(), progress > CONTENT_FADE_IN_FROM);
                if let Some((card, _)) = frame.content {
                    assert_eq!((card.x, card.width), (body.x, body.width));
                    assert!(close(bottom, card.y + card.height));
                }
            }
        }
    }

    /// A tab that notes at each drawing whether an agent asked for it and whether the island opened
    /// by hover.
    struct Probe(Rc<RefCell<Vec<(bool, bool)>>>);

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let by_agent = opener::shown_by_agent(window, cx);
            let by_hover = opener::opened_by_hover(window, cx);
            self.0.borrow_mut().push((by_agent, by_hover));
            div()
        }
    }

    /// An island with the tabs "other" and "probe".
    struct Probed {
        island: Island,
        drawn: Rc<RefCell<Vec<(bool, bool)>>>,
    }

    fn probed(cx: &mut gpui::TestAppContext) -> Probed {
        let drawn: Rc<RefCell<Vec<(bool, bool)>>> = Rc::default();
        let record = drawn.clone();
        let build: BuildSections = Rc::new(move |_, _, _, cx| {
            let tab = |id, view| Section {
                id,
                title_key: "launcher.section.title",
                icon: Lucide::LayoutGrid.into(),
                view,
                height: Rc::new(|_| 100.0),
                focus: Rc::new(|_, _| {}),
                preferred_width: None,
            };
            vec![
                tab("other", cx.new(|_| gpui::Empty).into()),
                tab("probe", cx.new(|_| Probe(record.clone())).into()),
            ]
        });
        let island = island(build, Rc::new(|_| {}), cx);
        Probed { island, drawn }
    }

    /// An island on a screen where it closes to a strip, without the system's pointer watch.
    fn island(
        build: BuildSections,
        open_settings: OpenSettings,
        cx: &mut gpui::TestAppContext,
    ) -> Island {
        let screen = screen_from(
            toolcrab_platform::TopOfScreen {
                screen: toolcrab_platform::ScreenRect {
                    x: 0.0,
                    y: 0.0,
                    width: 1440.0,
                    height: 900.0,
                },
                menu_bar_height: 24.0,
                notch: None,
                centre_x: None,
                over_foreign_content: true,
            },
            4.0,
        );
        cx.update(gpui_component::init);
        let mut made = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                let hidden: CaptureHidden = Rc::new(|_, _| false);
                let mut view =
                    IslandView::new(screen, build, open_settings, false, hidden, window, cx);
                view._pointer = None;
                view
            });
            made = Some(view.downgrade());
            Root::new(view, window, cx)
        });
        Island {
            window,
            view: made.unwrap(),
        }
    }

    /// Opens `island` and waits, by the real clock, until it has grown; the centre of its button
    /// `selector`.
    #[track_caller]
    fn opened_at(
        island: &Island,
        selector: &'static str,
        cx: &mut gpui::VisualTestContext,
    ) -> gpui::Point<gpui::Pixels> {
        cx.cx.update(|cx| island.open_on(None, cx));
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let grown = cx.update(|_, cx| {
                let view = island.view.upgrade().unwrap();
                let view = view.read(cx);
                let now = view.now();
                view.progress.target() == 1.0
                    && [&view.progress, &view.content_width, &view.content_height]
                        .iter()
                        .all(|size| size.settled(now))
            });
            cx.cx.update(|cx| island.redraw(cx));
            cx.run_until_parked();
            if grown {
                return cx.debug_bounds(selector).expect(selector).center();
            }
            assert!(started.elapsed() < Duration::from_secs(60), "it never grew");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The click number `click_count` of a row of clicks at `position`.
    fn click_at(
        position: gpui::Point<gpui::Pixels>,
        click_count: usize,
        cx: &mut gpui::VisualTestContext,
    ) {
        press_at(position, click_count, cx);
        release_at(position, click_count, cx);
    }

    /// The first half of [`click_at`].
    fn press_at(
        position: gpui::Point<gpui::Pixels>,
        click_count: usize,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// The second half of [`click_at`].
    fn release_at(
        position: gpui::Point<gpui::Pixels>,
        click_count: usize,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// An island that takes this session for one with a global pointer watch, or without one,
    /// whatever the system that runs the test has. Simulated events never reach the watch.
    fn island_with(global_pointer: bool, cx: &mut gpui::TestAppContext) -> Island {
        let island = probed(cx).island;
        let view = island.view.upgrade().unwrap();
        cx.update(|cx| view.update(cx, |view, _| view.global_pointer = global_pointer));
        island
    }

    fn is_open(island: &Island, cx: &mut gpui::VisualTestContext) -> bool {
        let phase = cx.update(|_, cx| island.state(cx).unwrap().0);
        matches!(phase, Phase::Expanded { .. })
    }

    #[gpui::test]
    fn the_close_button_takes_no_later_click_of_a_row_begun_elsewhere(
        cx: &mut gpui::TestAppContext,
    ) {
        let island = island_with(true, cx);
        let mut window = gpui::VisualTestContext::from_window(island.window.into(), cx);
        let close = opened_at(&island, "island-close", &mut window);
        std::thread::sleep(TOP_CLOSE_GRACE);
        for (click_count, open) in [(2, true), (3, true), (1, false)] {
            click_at(close, click_count, &mut window);
            assert_eq!(is_open(&island, &mut window), open, "{click_count}");
        }
    }

    #[gpui::test]
    fn without_a_global_pointer_any_press_on_the_close_button_closes_the_island(
        cx: &mut gpui::TestAppContext,
    ) {
        for click_count in [1, 2, 3] {
            let island = island_with(false, cx);
            let mut window = gpui::VisualTestContext::from_window(island.window.into(), cx);
            let close = opened_at(&island, "island-close", &mut window);
            std::thread::sleep(TOP_CLOSE_GRACE);
            assert!(is_open(&island, &mut window), "{click_count}: before");
            press_at(close, click_count, &mut window);
            assert!(!is_open(&island, &mut window), "{click_count}: pressed");
            release_at(close, click_count, &mut window);
            assert!(!is_open(&island, &mut window), "{click_count}: released");
        }
    }

    #[gpui::test]
    fn a_double_click_on_open_in_window_opens_once(cx: &mut gpui::TestAppContext) {
        let island = probed(cx).island;
        let opened: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let record = opened.clone();
        cx.update(|cx| {
            let open: OpenInWindow = Rc::new(move |id, _| record.borrow_mut().push(id));
            island.set_open_in_window(open, cx);
        });
        let mut window = gpui::VisualTestContext::from_window(island.window.into(), cx);
        let button = opened_at(&island, "island-open-in-window", &mut window);
        for (click_count, times) in [(2, 0), (1, 1), (2, 1), (3, 1)] {
            click_at(button, click_count, &mut window);
            assert_eq!(opened.borrow().len(), times, "{click_count}");
            assert_eq!(is_open(&island, &mut window), times == 0, "{click_count}");
        }
        assert_eq!(*opened.borrow(), ["other"]);
    }

    #[gpui::test]
    fn a_double_click_on_choose_opens_the_settings_once(cx: &mut gpui::TestAppContext) {
        let opened = Rc::new(std::cell::Cell::new(0));
        let count = opened.clone();
        let island = island(
            Rc::new(|_, _, _, _| Vec::new()),
            Rc::new(move |_| count.set(count.get() + 1)),
            cx,
        );
        let mut window = gpui::VisualTestContext::from_window(island.window.into(), cx);
        let button = opened_at(&island, "island-choose", &mut window);
        for (click_count, times) in [(2, 0), (1, 1), (2, 1), (3, 1), (1, 2)] {
            click_at(button, click_count, &mut window);
            assert_eq!(opened.get(), times, "{click_count}");
        }
    }

    impl Probed {
        /// What the tab sees when it is next drawn, by an agent and by hover, the same at each
        /// drawing; the island first grows, by the real clock.
        #[track_caller]
        fn seen(&self, cx: &mut gpui::TestAppContext) -> (bool, bool) {
            cx.run_until_parked();
            self.drawn.borrow_mut().clear();
            let started = Instant::now();
            while self.drawn.borrow().is_empty() && started.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(2));
                cx.update(|cx| self.island.redraw(cx));
                cx.run_until_parked();
            }
            let seen = std::mem::take(&mut *self.drawn.borrow_mut());
            assert!(seen.windows(2).all(|pair| pair[0] == pair[1]), "{seen:?}");
            *seen.first().expect("the tab is drawn")
        }

        fn step(&self, event: Event, now: Instant, cx: &mut gpui::TestAppContext) {
            let view = self.island.view.upgrade().unwrap();
            let window = self.island.window;
            let stepped = cx.update(|cx| {
                window.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| {
                        let before = view.machine.phase();
                        let effect = view.machine.step(event, now);
                        view.after_step(before, effect, window, cx);
                    })
                })
            });
            stepped.unwrap();
        }
    }

    #[gpui::test]
    fn a_tab_knows_whether_an_agent_or_the_user_brought_it_up(cx: &mut gpui::TestAppContext) {
        let probed = probed(cx);
        let island = &probed.island;
        let by_agent = |section, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| opener::run_for_agent(cx, |cx| island.open_on(section, cx)));
        };

        by_agent(Some("probe"), cx);
        assert_eq!(probed.seen(cx), (true, false), "opened by an agent");
        cx.update(|cx| island.reload(cx));
        assert_eq!(probed.seen(cx), (true, false), "rebuilt, not opened");
        cx.update(|cx| island.open_on(Some("other"), cx));
        cx.update(|cx| island.open_on(Some("probe"), cx));
        assert_eq!(
            probed.seen(cx),
            (false, false),
            "the user came back to the tab"
        );
        cx.update(|cx| opener::run_for_agent(cx, |cx| island.reload(cx)));
        assert_eq!(probed.seen(cx), (true, false), "an agent changed the tabs");

        cx.update(|cx| island.collapse(cx));
        cx.update(|cx| island.hotkey(cx));
        assert_eq!(probed.seen(cx), (false, false), "the user's hotkey");
        cx.update(|cx| island.collapse(cx));
        by_agent(None, cx);
        assert_eq!(
            probed.seen(cx),
            (true, false),
            "opened by an agent on the last tab"
        );
    }

    #[gpui::test]
    fn a_tab_knows_that_the_island_opened_by_hover_until_it_opens_again(
        cx: &mut gpui::TestAppContext,
    ) {
        let probed = probed(cx);
        cx.update(|cx| probed.island.open_on(Some("probe"), cx));
        assert_eq!(probed.seen(cx), (false, false));
        cx.update(|cx| probed.island.collapse(cx));

        let view = probed.island.view.upgrade().unwrap();
        cx.update(|cx| probed.island.set_open_on_hover(true, Duration::ZERO, cx));
        let now = Instant::now();
        probed.step(Event::Pointer(true), now, cx);
        probed.step(Event::Tick, now + Duration::from_secs(60), cx);
        let phase = cx.update(|cx| probed.island.state(cx).unwrap().0);
        assert_eq!(phase, Phase::Expanded { by_hover: true });
        assert_eq!(probed.seen(cx), (false, true));
        probed.step(Event::Press(Place::Content), now, cx);
        assert_eq!(probed.seen(cx), (false, true), "a click in it");
        let shown = cx.update(|cx| {
            (probed.island.window).update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.show(1, window, cx))
            })
        });
        shown.unwrap();
        assert_eq!(probed.seen(cx), (false, true), "a click on a tab");

        cx.update(|cx| probed.island.collapse(cx));
        cx.update(|cx| probed.island.hotkey(cx));
        assert_eq!(probed.seen(cx), (false, false), "the hotkey");
    }

    #[test]
    fn only_a_recording_draws_its_glyph_in_the_danger_colour() {
        use toolcrab_core::notice::{Activity, Notice, Priority};
        let activity = |glyph| Activity {
            id: "a",
            glyph,
            text: None,
            priority: Priority::High,
            left: None,
            attention: None,
        };
        let recording = activity(Glyph::Dictation);
        let recording_of =
            |activity| ear_item(&Item::Activities(vec![activity])).glyphs[0].recording;
        assert!(recording_of(&recording));
        let awake = activity(Glyph::Coffee);
        assert!(!recording_of(&awake));
        let copied = Notice::new("dictation.done", Glyph::Dictation, "Copied");
        assert!(
            !ear_item(&Item::Notice(&copied)).glyphs[0].recording,
            "what became of a dictation is no recording"
        );
        let danger = gpui::red();
        assert_eq!(strip_mark_colour(Glyph::Dictation, danger), danger);
        assert_ne!(strip_mark_colour(Glyph::Coffee, danger), danger);
        assert_ne!(strip_mark_colour(Glyph::Timer, danger), danger);
    }

    #[test]
    fn an_ear_glyph_carries_its_explained_attention_and_a_notice_its_tone_as_once() {
        use toolcrab_core::notice::{Activity, Priority};
        let warning = Attention {
            tone: Tone::Warning,
            pulse: Pulse::Continuous,
        };
        let paused = Activity {
            id: "a",
            glyph: Glyph::Dictation,
            text: Some("Paused".into()),
            priority: Priority::High,
            left: None,
            attention: Some(warning),
        };
        let glyph = &ear_item(&Item::Activities(vec![&paused])).glyphs[0];
        assert_eq!(glyph.attention, Some(warning));
        assert_eq!(glyph.source, Source::Activity("a"));
        assert!(
            glyph.recording,
            "a paused recording keeps the microphone open"
        );
        let unexplained = Activity {
            text: None,
            ..paused.clone()
        };
        assert_eq!(
            ear_item(&Item::Activities(vec![&unexplained])).glyphs[0].attention,
            None,
            "no text, no attention"
        );
        let copied = Notice::new("dictation.done", Glyph::Dictation, "Copied");
        assert_eq!(ear_item(&Item::Notice(&copied)).glyphs[0].attention, None);
        let failed = Notice::new("dictation.done", Glyph::Dictation, "Failed").tone(Tone::Error);
        let glyph = &ear_item(&Item::Notice(&failed)).glyphs[0];
        assert_eq!(
            glyph.attention,
            Some(Attention {
                tone: Tone::Error,
                pulse: Pulse::Once,
            })
        );
        assert_eq!(glyph.source, Source::Notice("dictation.done"));
    }

    fn palette() -> Palette {
        Palette {
            info: gpui::blue(),
            warning: gpui::yellow(),
            error: gpui::red(),
        }
    }

    fn raising(id: &'static str, tone: Tone, pulse: Pulse) -> toolcrab_core::notice::Activity {
        toolcrab_core::notice::Activity {
            id,
            glyph: Glyph::Coffee,
            text: Some(id.into()),
            priority: toolcrab_core::notice::Priority::Normal,
            left: None,
            attention: Some(Attention { tone, pulse }),
        }
    }

    #[test]
    fn an_item_whose_activity_is_on_the_board_gets_no_mark_with_or_without_its_attention() {
        let item = |source, id, tone, activity| toolcrab_ui::attention::Item {
            source,
            id,
            count: None,
            file: None,
            agent: None,
            tone,
            text: id.into(),
            target: Target::Tool(source),
            activity,
            action: None,
            dismissible: false,
            version: None,
        };
        let recording = "dictation.recording";
        let paused = item(
            "dictation",
            "dictation.paused",
            Tone::Warning,
            Some(recording),
        );
        let homebrew = item("homebrew", "homebrew.updates", Tone::Info, None);
        let mut model = toolcrab_ui::attention::Attention::default();
        model.set("dictation", vec![paused]);
        let mut board = Board::default();
        let tone = |board: &Board, model: &toolcrab_ui::attention::Attention| {
            attention::mark(model, &other_activities(board))
                .and_then(|mark| mark.attention.map(|attention| attention.tone))
        };
        assert_eq!(tone(&board, &model), Some(Tone::Warning), "activity absent");
        board.set_activity(raising(recording, Tone::Warning, Pulse::Continuous));
        assert_eq!(tone(&board, &model), None, "the paused mic alone");
        board.set_activity(toolcrab_core::notice::Activity {
            attention: None,
            ..raising(recording, Tone::Warning, Pulse::Continuous)
        });
        assert_eq!(
            tone(&board, &model),
            None,
            "resumed a frame before the item goes"
        );
        board.set_activity(raising(attention::MARK, Tone::Warning, Pulse::Once));
        assert_eq!(other_activities(&board), [recording], "not the mark itself");
        model.set("homebrew", vec![homebrew]);
        assert_eq!(
            tone(&board, &model),
            Some(Tone::Info),
            "the mic and Homebrew's mark"
        );
        board.clear_activity(recording);
        assert_eq!(
            tone(&board, &model),
            Some(Tone::Warning),
            "stopped: both marked"
        );
    }

    #[test]
    fn of_several_pulsing_marks_only_the_highest_breathes_and_each_keeps_its_tone() {
        let marks: Vec<_> = [
            ("info", Tone::Info),
            ("warning", Tone::Warning),
            ("error", Tone::Error),
        ]
        .into_iter()
        .map(|(id, tone)| {
            (
                Source::Activity(id),
                Some(Attention {
                    tone,
                    pulse: Pulse::Continuous,
                }),
                gpui::white(),
            )
        })
        .chain([(Source::Activity("plain"), None, gpui::white())])
        .collect();
        let drawn: Vec<_> = marks
            .iter()
            .filter_map(|(source, attention, _)| attention.map(|a| (*source, a)))
            .collect();
        let mut clock = PulseClock::default();
        clock.sync(&drawn, &drawn, 0.0);
        let at = Time::from(attention::BREATH / 4.0);
        let (looks, breathing) = mark_looks(&marks, &clock, at, true, &palette());
        assert!(breathing);
        assert_eq!(looks[0].colour, gpui::blue(), "info: still");
        assert_eq!(looks[1].colour, gpui::yellow(), "warning: still");
        assert_ne!(looks[2].colour, gpui::red(), "the error breathes");
        assert!(looks[2].glow.a > 0.0);
        assert_eq!(looks[0].glow.a + looks[1].glow.a, 0.0);
        assert_eq!(looks[3].colour, gpui::white(), "no attention");
        let ended = Time::from(attention::ONCE_BREATHS * attention::BREATH);
        let (looks, breathing) = mark_looks(&marks, &clock, ended, true, &palette());
        assert!(
            breathing,
            "the error's pulse ended: the warning takes the turn"
        );
        assert_eq!(looks[2].colour, gpui::red());
        assert_eq!(looks[2].glow.a, 0.0);
        assert!(looks[1].glow.a > 0.0);
        assert_eq!(looks[0].colour, gpui::blue(), "info: still");
        let (looks, breathing) = mark_looks(&marks, &clock, at, false, &palette());
        assert!(!breathing, "no motion");
        assert_eq!(looks[2].colour, gpui::red());
        assert!(looks[2].glow.a > 0.0, "it glows instead");
        assert_eq!(looks[1].glow.a, 0.0);
    }

    #[test]
    fn a_once_pulse_that_ended_no_longer_takes_the_turn_from_a_lower_one() {
        let error = (
            Source::Notice("n"),
            Some(Attention {
                tone: Tone::Error,
                pulse: Pulse::Once,
            }),
            gpui::white(),
        );
        let warning = (
            Source::Activity("a"),
            Some(Attention {
                tone: Tone::Warning,
                pulse: Pulse::Continuous,
            }),
            gpui::white(),
        );
        let marks = [error, warning];
        let raised: Vec<_> = marks.iter().map(|m| (m.0, m.1.unwrap())).collect();
        let mut clock = PulseClock::default();
        clock.sync(&raised, &raised, 0.0);
        let later =
            Time::from(attention::ONCE_BREATHS * attention::BREATH + attention::BREATH / 2.0);
        let (looks, breathing) = mark_looks(&marks, &clock, later, true, &palette());
        assert!(breathing);
        assert_eq!(looks[0].colour, gpui::red());
        assert_eq!(looks[1].colour, gpui::yellow(), "bright end of its breath");
        assert!(looks[1].glow.a > 0.0);
    }

    #[test]
    fn the_raised_attentions_are_the_explained_activities_and_the_shown_notice() {
        let now = Instant::now();
        let mut board = Board::default();
        assert!(raised_attentions(&board, now).is_empty());
        board.set_activity(raising("a", Tone::Warning, Pulse::Steady));
        board.set_activity(toolcrab_core::notice::Activity {
            text: None,
            ..raising("b", Tone::Error, Pulse::Once)
        });
        board.set_show_activities(false);
        board.post(
            Notice::new("n", Glyph::Dictation, "Failed").tone(Tone::Info),
            now,
            false,
        );
        let info_once = Attention {
            tone: Tone::Info,
            pulse: Pulse::Once,
        };
        assert_eq!(
            raised_attentions(&board, now),
            [
                (
                    Source::Activity("a"),
                    Attention {
                        tone: Tone::Warning,
                        pulse: Pulse::Steady,
                    }
                ),
                (Source::Notice("n"), info_once),
            ],
            "hidden activities count, an unexplained one does not"
        );
        board.expire(now + std::time::Duration::from_secs(60));
        assert_eq!(raised_attentions(&board, now).len(), 1, "the notice went");
    }

    #[gpui::test]
    fn the_error_rows_take_their_height_and_none_take_none(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let item = |text: &str| AttentionItem {
            source: "a",
            id: "1",
            count: None,
            file: None,
            agent: None,
            tone: Tone::Error,
            text: text.into(),
            target: Target::Tool("a"),
            activity: None,
            action: None,
            dismissible: true,
            version: None,
        };
        let (short, long) = (item("Disk full"), item(&"it failed ".repeat(40)));
        let inner = island_inner_width(EXPANDED_WIDTH);
        cx.update(|cx| {
            let height = |items: &[AttentionItem]| error_rows_height(items, inner, cx);
            let row = tokens::ICON_BUTTON;
            assert_eq!(height(&[]), 0.0);
            assert_eq!(height(std::slice::from_ref(&short)), row + tokens::GAP);
            let four = [&short, &short, &short, &short].map(Clone::clone);
            assert_eq!(
                height(&four),
                4.0 * row + 3.0 * tokens::ROW_GAP + tokens::GAP
            );
            let whole = toolcrab_ui::attention::row_height(&long, inner, cx);
            assert!(whole > 3.0 * row, "{whole}");
            assert_eq!(
                height(&[short.clone(), long.clone()]),
                row + tokens::ROW_GAP + whole + tokens::GAP
            );
        });
    }

    #[test]
    fn a_row_click_shows_the_island_tab_of_its_tool_and_hands_anything_else_to_the_app() {
        let tabs = ["clipboard", "dictation", "audio"];
        assert_eq!(
            row_click(Target::Tool("dictation"), &tabs),
            RowClick::ShowTab(1)
        );
        assert_eq!(
            row_click(Target::Tool("clipboard"), &tabs),
            RowClick::ShowTab(0),
            "the first tab"
        );
        assert_eq!(
            row_click(Target::Tool("audio"), &tabs),
            RowClick::ShowTab(2),
            "the last tab"
        );
        assert_eq!(
            row_click(Target::Tool("dictation"), &["clipboard"]),
            RowClick::Run(Target::Tool("dictation")),
            "no tab for it: the main window"
        );
        assert_eq!(
            row_click(Target::Tool("dictation"), &[]),
            RowClick::Run(Target::Tool("dictation")),
            "no tabs at all"
        );
        for target in [
            Target::SettingsPage("about"),
            Target::RequestAccessibility,
            Target::RequestPermission("microphone"),
            Target::RevealConfigCopy,
            Target::RevealMigratedCopy,
            Target::SaveSettings,
        ] {
            assert_eq!(
                row_click(target, &tabs),
                RowClick::Run(target),
                "{target:?}"
            );
        }
        assert_eq!(
            row_click(Target::SettingsPage("dictation"), &tabs),
            RowClick::Run(Target::SettingsPage("dictation")),
            "a settings page is no tab, even with a tab's id"
        );
    }

    #[test]
    fn labels_are_looked_up_and_plain_text_is_kept() {
        assert_eq!(label_text(&Label::from("Desk speakers")), "Desk speakers");
        assert_eq!(label_text(&Label::from("")), "");
        assert_eq!(
            label_text(&Label::key("island.panel.open_in_window")),
            "Open in window"
        );
        assert_eq!(
            label_text(&Label::key("format.percent").arg("value", "42")),
            "42%"
        );
        for (count, text) in [
            (0, "0 min ago"),
            (1, "1 min ago"),
            (2, "2 min ago"),
            (59, "59 min ago"),
        ] {
            assert_eq!(
                label_text(&Label::plural("format.ago.minutes", count)),
                text
            );
        }
        assert_eq!(label_text(&Label::key("island.no.such")), "island.no.such");
    }

    #[test]
    fn the_panel_texts_are_english_by_default() {
        assert_eq!(
            toolcrab_ui::t!("island.panel.empty"),
            "Nothing is chosen for the island yet."
        );
        assert_eq!(
            toolcrab_ui::t!("island.panel.choose"),
            "Choose what the island shows…"
        );
    }

    #[test]
    fn the_drawn_section_is_the_shown_tab_only_while_content_exists() {
        assert_eq!(drawn_section(true, Some("clipboard")), Some("clipboard"));
        assert_eq!(
            drawn_section(true, Some("audio")),
            Some("audio"),
            "another tab"
        );
        assert_eq!(drawn_section(true, None), None, "open on the empty state");
        assert_eq!(
            drawn_section(false, Some("clipboard")),
            None,
            "closed or peeking: no content is drawn"
        );
        assert_eq!(drawn_section(false, None), None);
    }

    #[test]
    fn only_a_drag_begun_on_the_island_counts_as_on_it() {
        assert!(
            counts_as_inside(false, true, true),
            "an island drag that left the shape"
        );
        assert!(
            !counts_as_inside(false, true, false),
            "a drag in the main window or the popover"
        );
        assert!(
            !counts_as_inside(false, false, true),
            "pressed on the island, no drag"
        );
        assert!(
            !counts_as_inside(false, false, false),
            "plain pointer elsewhere"
        );
        for (drag, pressed) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(
                counts_as_inside(true, drag, pressed),
                "on the zone always counts (drag {drag}, pressed {pressed})"
            );
        }
    }

    #[test]
    fn the_quick_strip_wraps_inside_the_card_and_is_gone_without_items() {
        let inner = island_inner_width(EXPANDED_WIDTH);
        assert_eq!(inner, EXPANDED_WIDTH - 2.0 * CARD_PADDING);
        assert_eq!(
            inner, 436.0,
            "the content keeps its width; the shape lost the side padding"
        );
        assert_eq!(quick_strip_height(&[], inner), 0.0, "no divider either");
        let below = tokens::QUICK_DIVIDER_SPACE + tokens::DIVIDER + tokens::GAP;
        let one = quick_strip_height(&[QuickShape::TOGGLE; 3], inner);
        assert_eq!(one, tokens::QUICK_ROW_HEIGHT + below);
        let per_row = ((inner - 2.0 * tokens::QUICK_GROUP_PADDING + tokens::QUICK_GROUP_GAP)
            / (tokens::QUICK_TOGGLE_WIDTH + tokens::QUICK_GROUP_GAP))
            .floor() as usize;
        assert_eq!(
            quick_strip_height(&vec![QuickShape::TOGGLE; per_row], inner),
            one
        );
        let wrapped = quick_strip_height(&vec![QuickShape::TOGGLE; per_row + 1], inner);
        assert_eq!(
            wrapped,
            2.0 * tokens::QUICK_ROW_HEIGHT + tokens::QUICK_GAP + below
        );
    }

    /// The X window the island gets on X11 for one primary RandR monitor `monitor` (pixels) and
    /// `_NET_WORKAREA` `workarea`, at `scale`, with the closed shape's global centre: the
    /// whole path from the X facts to the window position.
    fn x11_island(
        monitors: &[toolcrab_platform::linux::screens::Monitor],
        workarea: toolcrab_platform::linux::screens::PixelRect,
        scale: f64,
    ) -> (toolcrab_platform::linux::screens::PixelRect, f32) {
        use toolcrab_platform::linux::screens;
        let displays = screens::displays_from(monitors, Some(workarea), scale);
        let top = screens::top_from(&displays).expect("a display");
        let screen = screen_from(top, DEFAULT_STRIP_THICKNESS as f32);
        let frame = window_frame(&screen);
        let body = Shape::closed(&screen).body(frame.width);
        let placed = screens::pixels(
            toolcrab_platform::ScreenRect {
                x: f64::from(frame.x),
                y: f64::from(frame.y),
                width: f64::from(frame.width),
                height: f64::from(frame.height),
            },
            scale,
        );
        (placed, frame.x + body.x + body.width / 2.0)
    }

    fn pixel_rect(
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> toolcrab_platform::linux::screens::PixelRect {
        toolcrab_platform::linux::screens::PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    fn x11_monitor(
        id: u32,
        rect: toolcrab_platform::linux::screens::PixelRect,
        primary: bool,
    ) -> toolcrab_platform::linux::screens::Monitor {
        toolcrab_platform::linux::screens::Monitor {
            id,
            rect,
            width_mm: 0,
            height_mm: 0,
            primary,
        }
    }

    #[test]
    fn on_x11_the_island_centres_on_the_work_area_once() {
        let vm = [x11_monitor(1, pixel_rect(0, 0, 1280, 800), true)];
        let (window, centre) = x11_island(&vm, pixel_rect(67, 32, 1213, 768), 1.0);
        assert_eq!(centre, 673.5, "under GNOME's clock");
        assert_eq!((window.x, window.y, window.width), (332, 0, 684));
        let (_, right) = x11_island(&vm, pixel_rect(0, 32, 1213, 768), 1.0);
        assert_eq!(right, 606.5, "a dock on the right");
        let (window, none) = x11_island(&vm, pixel_rect(0, 32, 1280, 768), 1.0);
        assert_eq!(none, 640.0, "no side dock");
        assert_eq!(window.x, 298);
        let (window, hidpi) = x11_island(
            &[x11_monitor(1, pixel_rect(0, 0, 2560, 1600), true)],
            pixel_rect(134, 64, 2426, 1536),
            2.0,
        );
        assert_eq!(hidpi, 673.5, "the same desktop in device pixels at scale 2");
        assert_eq!(window.x, 663);
    }

    #[test]
    fn on_x11_a_primary_away_from_the_origin_adds_its_origin_once() {
        let monitors = [
            x11_monitor(1, pixel_rect(0, 0, 1920, 1080), false),
            x11_monitor(2, pixel_rect(1920, 0, 1280, 800), true),
        ];
        let (window, centre) = x11_island(&monitors, pixel_rect(1987, 32, 1213, 768), 1.0);
        assert_eq!(centre, 1920.0 + 673.5);
        assert_eq!(window.x, 1920 + 332);
        let (_, spanning) = x11_island(&monitors, pixel_rect(0, 32, 3200, 768), 1.0);
        assert_eq!(
            spanning,
            1920.0 + 640.0,
            "a work area over both: the primary's part"
        );
    }

    /// A 1280 × 800 screen right of another one, under a 32-point panel, as X11 reports it.
    fn panel_screen() -> Screen {
        Screen {
            frame: Rect {
                x: 1920.0,
                y: 0.0,
                width: 1280.0,
                height: 800.0,
            },
            menu_bar_height: 32.0,
            notch: None,
            centre_x: None,
            over_foreign_content: true,
            strip_thickness: DEFAULT_STRIP_THICKNESS as f32,
        }
    }

    #[test]
    fn with_a_global_watch_the_window_takes_the_pointer_only_while_it_is_on_the_island() {
        let zone = Rect {
            x: 262.0,
            y: -4.0,
            width: 188.0,
            height: 38.0,
        };
        assert_eq!(input_zone(zone, true, true), Some(zone));
        assert_eq!(input_zone(zone, false, true), None, "clicks pass through");
        assert_eq!(
            input_zone(zone, false, false),
            Some(zone),
            "without a watch only the zone tells the pointer came"
        );
        assert_eq!(input_zone(zone, true, false), Some(zone));
    }

    #[test]
    fn the_windows_own_events_become_global_points_like_the_watch_reports() {
        let frame = window_frame(&panel_screen());
        let at = (300.5, 12.25);
        let global = (f64::from(frame.x + 300.5), f64::from(frame.y + 12.25));
        assert_eq!(
            window_pointer(WindowInput::Moved, at, frame),
            Some(PointerEvent::Moved(global.0, global.1))
        );
        for button in [gpui::MouseButton::Left, gpui::MouseButton::Right] {
            assert_eq!(
                window_pointer(WindowInput::Down(button), at, frame),
                Some(PointerEvent::down(global.0, global.1)),
                "{button:?}"
            );
        }
        assert_eq!(
            window_pointer(WindowInput::Up(gpui::MouseButton::Left), at, frame),
            Some(PointerEvent::Up(global.0, global.1))
        );
        assert_eq!(
            window_pointer(WindowInput::Down(gpui::MouseButton::Middle), at, frame),
            None,
            "the watch reports no middle button"
        );
        for button in [
            gpui::MouseButton::Left,
            gpui::MouseButton::Right,
            gpui::MouseButton::Middle,
        ] {
            assert_eq!(
                window_pointer(WindowInput::Up(button), at, frame),
                Some(PointerEvent::Up(global.0, global.1)),
                "every release ends a held button: {button:?}"
            );
        }
        assert_eq!(
            window_pointer(WindowInput::Moved, (0.0, 0.0), frame),
            Some(PointerEvent::Moved(f64::from(frame.x), f64::from(frame.y))),
            "the window's corner"
        );
    }

    /// A machine opened by a click on the island that closes `delay` after leaving.
    fn click_opened(delay: std::time::Duration, now: Instant) -> Machine {
        let mut machine = Machine::new(false);
        machine.set_close_on_leave(true, delay);
        let point = PointerEvent::down(0.0, 0.0);
        for event in machine_events(point, true, false, true, Place::Content) {
            machine.step(event, now);
        }
        assert!(matches!(machine.phase(), Phase::Expanded { .. }));
        machine
    }

    fn feed(machine: &mut Machine, events: Vec<Event>, now: Instant) {
        for event in events {
            machine.step(event, now);
        }
    }

    #[test]
    fn a_drag_released_outside_the_zone_closes_after_the_delay() {
        let delay = std::time::Duration::from_millis(600);
        let start = Instant::now();
        let mut machine = click_opened(delay, start);
        let point = PointerEvent::Moved(0.0, 0.0);
        feed(
            &mut machine,
            machine_events(point, false, true, true, Place::Outside),
            start,
        );
        assert_eq!(machine.next_deadline(), None, "the drag counts as inside");
        let released = start + delay;
        let up = PointerEvent::Up(0.0, 0.0);
        let events = machine_events(up, false, false, true, Place::Outside);
        assert_eq!(events, vec![Event::Release, Event::Pointer(false)]);
        feed(&mut machine, events, released);
        assert_eq!(machine.next_deadline(), Some(released + delay));
        machine.step(
            Event::Tick,
            released + delay - std::time::Duration::from_millis(1),
        );
        assert!(matches!(machine.phase(), Phase::Expanded { .. }));
        machine.step(Event::Tick, released + delay);
        assert_eq!(machine.phase(), Phase::Closed);
    }

    #[test]
    fn a_release_on_the_zone_keeps_the_island_open() {
        let delay = std::time::Duration::from_millis(600);
        let start = Instant::now();
        let mut machine = click_opened(delay, start);
        let up = PointerEvent::Up(0.0, 0.0);
        for drag in [false, true] {
            let events = machine_events(up, true, drag, true, Place::Content);
            assert_eq!(events, vec![Event::Release], "drag {drag}");
            feed(&mut machine, events, start);
        }
        assert_eq!(machine.next_deadline(), None);
    }

    #[test]
    fn a_right_click_then_leaving_closes_after_the_delay() {
        let delay = std::time::Duration::from_millis(600);
        let start = Instant::now();
        let mut machine = click_opened(delay, start);
        let frame = window_frame(&panel_screen());
        let right = gpui::MouseButton::Right;
        for input in [WindowInput::Down(right), WindowInput::Up(right)] {
            let point = window_pointer(input, (300.0, 10.0), frame).expect("a right button event");
            feed(
                &mut machine,
                machine_events(point, true, false, true, Place::Content),
                start,
            );
        }
        let left = start + delay;
        let exit = window_pointer(WindowInput::Exited, (300.0, 10.0), frame).expect("a leave");
        feed(
            &mut machine,
            machine_events(exit, false, false, false, Place::Outside),
            left,
        );
        assert_eq!(machine.next_deadline(), Some(left + delay));
    }

    #[test]
    fn leaving_the_window_is_a_point_off_every_zone() {
        let screen = panel_screen();
        let frame = window_frame(&screen);
        let Some(PointerEvent::Moved(x, y)) =
            window_pointer(WindowInput::Exited, (350.0, 10.0), frame)
        else {
            panic!("a leave is a move");
        };
        let local = (x as f32 - frame.x, y as f32 - frame.y);
        let zones = [
            pointer_zone(&Shape::closed(&screen), frame.width, HOVER_MARGIN),
            pointer_zone(
                &Shape::eared(&screen, 1.0, Sides::default()),
                frame.width,
                HOVER_MARGIN,
            ),
            pointer_zone(
                &Shape::expanded(&screen, frame.width, frame.height),
                frame.width,
                CLOSE_MARGIN,
            ),
        ];
        for zone in zones {
            assert!(!zone.contains(local.0, local.1), "{zone:?} at {local:?}");
        }
        assert!(
            x < f64::from(frame.x) && y < f64::from(frame.y),
            "outside the window"
        );
    }
}
