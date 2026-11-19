//! The popover window shown under the tray icon: a tab strip (when more than one feature
//! with a section runs), the chosen section, and a footer with Settings, Quit and "Open in
//! window". Its height is decided when it opens (the tallest section, at most half the visible
//! area of the display under the tray icon) and stays while it is open: a search shows fewer rows in the same window, and longer
//! lists scroll.
//! Resizing an open window showed one stretched frame (see `open`).

use std::rc::Rc;
use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, FocusHandle, Global, KeyBinding, Subscription, Task, WeakEntity, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, div, point, px, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Root, Sizable, h_flex, v_flex};
use serde::{Deserialize, Serialize};
use toolcrab_clipboard::ui::section_height;
use toolcrab_platform::{PointerEvent, PointerWatch, ScreenRect};
use toolcrab_ui::sortable::{Sortable, arrange};
use toolcrab_ui::{
    CloseSection, Lucide, Presentation, QuickItem, Section, ShowSection, quick_strip_height, tokens,
};

use crate::settings_window::{SettingsPage, page_for_feature};
use crate::{AudioUi, ClipboardUi, Features, main_window, quick, settings, theme};

const WIDTH: f32 = tokens::PANEL_WIDTH;
/// The width inside the padding, where the quick strip wraps.
pub(crate) const CONTENT_WIDTH: f32 = WIDTH - 2.0 * tokens::PANEL_PADDING;
/// Footer: top border, gap above the buttons, buttons.
const FOOTER_HEIGHT: f32 = 1.0 + tokens::GAP + tokens::FOOTER_BUTTON_HEIGHT;
/// The sections in tab order, by feature id. A section shows while its feature runs.
pub(crate) const SECTION_IDS: [&str; 7] = [
    "clipboard",
    "audio",
    "color",
    "monitor",
    "processes",
    "homebrew",
    "timer",
];
/// Every section with the key of its title, for the island's settings page; look the title
/// up when drawn (`section_title`).
pub const SECTIONS: [(&str, &str); 7] = [
    ("clipboard", toolcrab_ui::key!("clipboard.section.title")),
    ("audio", toolcrab_ui::key!("audio.section.title")),
    ("color", toolcrab_ui::key!("color.section.title")),
    ("monitor", toolcrab_ui::key!("monitor.section.title")),
    ("processes", toolcrab_ui::key!("processes.section.title")),
    ("homebrew", toolcrab_ui::key!("homebrew.section.title")),
    ("timer", toolcrab_ui::key!("timer.section.title")),
];

/// The title of section `id` in the current language; `None` for an id that is no section.
pub fn section_title(id: &str) -> Option<String> {
    SECTIONS
        .iter()
        .find(|(section, _)| *section == id)
        .map(|(_, key)| toolcrab_ui::t!(key))
}
pub const CLIPBOARD_SECTION: &str = "clipboard";

actions!(
    popover,
    [
        /// Close the popover.
        ClosePopover,
        /// Show the next section.
        NextSection,
        /// Show the previous section.
        PreviousSection,
    ]
);

/// Registers the popover's own keys (Esc closes it when no section handles Esc first;
/// ⌃⇥ / ⌃⇧⇥ switch sections, since ⌘⇥ belongs to the system's app switcher).
pub fn init(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", ClosePopover, Some("Popover")),
        KeyBinding::new("ctrl-tab", NextSection, Some("Popover")),
        KeyBinding::new("ctrl-shift-tab", PreviousSection, Some("Popover")),
    ]
}

/// `[popover]` in `config.toml` (the quick strip's `quick` is read by `quick`).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PopoverSettings {
    /// The id of the section shown last; the tray icon opens it again.
    section: Option<String>,
}

/// `[popover] section` for the settings registry; read when the popover opens.
pub fn setting() -> toolcrab_core::setting::SettingSpec {
    use toolcrab_core::setting::{Kind, SettingSpec};
    SettingSpec::new(
        "popover",
        "section",
        "Tab shown last",
        Kind::Enum(SECTION_IDS.to_vec()),
        serde_json::json!(SECTION_IDS[0]),
        "The tab the menu-bar panel opens on; absent: the first running one.",
    )
    .elsewhere("the menu-bar panel remembers the tab shown last")
}

/// The open popover, kept so a second request can close it or switch its section.
pub struct OpenPopover {
    window: WindowHandle<Root>,
    /// Weak, so the view goes (and saves the shown section) when the window closes.
    view: WeakEntity<Popover>,
}

/// What a tray click or a hotkey press does.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    Open,
    Close,
    Switch(usize),
}

/// `open` is the open popover's section ids and the shown one; `wanted` is the section asked
/// for (the hotkey asks for the clipboard, a tray click for none). An open popover closes,
/// unless it shows another section than the one asked for and has that one.
fn request(open: Option<(&[&str], usize)>, wanted: Option<&str>) -> Request {
    let Some((ids, active)) = open else {
        return Request::Open;
    };
    match wanted.and_then(|wanted| ids.iter().position(|id| *id == wanted)) {
        Some(index) if index != active => Request::Switch(index),
        _ => Request::Close,
    }
}

/// The section to show first: `wanted` when it is among `ids`, else the first one.
fn pick_section(ids: &[&str], wanted: Option<&str>) -> usize {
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
fn body_height(sections: &[f32]) -> f32 {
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

/// Which settings page the footer's "Settings" opens: the page of the section on show.
fn settings_page_for(section: Option<&str>) -> SettingsPage {
    section
        .and_then(page_for_feature)
        .unwrap_or(SettingsPage::General)
}

/// Opens the popover under `anchor` on the `wanted` section (else the last one shown), closes
/// it, or switches it to `wanted` (see `request`). `popover` may hold an already closed one.
pub fn toggle(
    popover: &mut Option<OpenPopover>,
    anchor: ScreenRect,
    wanted: Option<&str>,
    cx: &mut App,
) {
    if let Some(open) = popover.take()
        && let Some(view) = open.view.upgrade()
    {
        let (ids, active) = {
            let view = view.read(cx);
            (view.ids(), view.active)
        };
        match request(Some((&ids, active)), wanted) {
            Request::Switch(index) => {
                let switched = open.window.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.show(index, window, cx))
                });
                if switched.is_ok() {
                    *popover = Some(open);
                    return;
                }
            }
            // Fails when the window is already gone (closed by deactivation or an outside
            // press); then a new one opens.
            _ => {
                if open
                    .window
                    .update(cx, |_, window, _| window.remove_window())
                    .is_ok()
                {
                    return;
                }
            }
        }
    }
    // The popover and the island never show together.
    crate::island::collapse(cx);
    match open(anchor, wanted, cx) {
        Ok(open) => *popover = Some(open),
        Err(error) => eprintln!("toolcrab: cannot open popover: {error:#}"),
    }
}

/// The app's popover (it may already be closed by losing focus).
struct PopoverUi(Option<OpenPopover>);

impl Global for PopoverUi {}

/// `toggle` on the app's one popover.
pub fn toggle_app(anchor: ScreenRect, wanted: Option<&str>, cx: &mut App) {
    let mut popover = take_popover(cx);
    toggle(&mut popover, anchor, wanted, cx);
    cx.set_global(PopoverUi(popover));
}

fn take_popover(cx: &mut App) -> Option<OpenPopover> {
    if !cx.has_global::<PopoverUi>() {
        return None;
    }
    cx.global_mut::<PopoverUi>().0.take()
}

/// True while the popover window is open.
pub fn is_open(cx: &App) -> bool {
    cx.try_global::<PopoverUi>()
        .and_then(|ui| ui.0.as_ref())
        .is_some_and(|open| open.view.upgrade().is_some())
}

/// The tab the open popover shows; `None` while it is closed or has no tab.
pub fn shown_section(cx: &App) -> Option<&'static str> {
    let open = cx.try_global::<PopoverUi>()?.0.as_ref()?;
    let view = open.view.upgrade()?;
    let view = view.read(cx);
    view.ids().get(view.active).copied()
}

/// Closes the popover if it is open (the island is opening).
pub fn close(cx: &mut App) {
    let Some(open) = take_popover(cx) else {
        return;
    };
    let _ = open
        .window
        .update(cx, |_, window, _| window.remove_window());
}

/// The display under the tray icon: the one holding the icon's centre (a display's left and top
/// edges count as on it, the right and bottom ones as on the next), else the first (primary).
fn display_for(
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
fn origin(anchor: ScreenRect, screen_left: f32, screen_width: f32) -> (f32, f32) {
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
fn press_closes(x: f64, y: f64, popover: ScreenRect, icon: ScreenRect) -> bool {
    let on = |r: ScreenRect| x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height;
    !on(popover) && !on(icon)
}

/// Window height for a body `body` points tall when the visible screen (without menu bar and
/// Dock) is `screen_height` tall: the content plus padding and footer, at least
/// `MIN_PANEL_HEIGHT`, at most `POPOVER_MAX_SCREEN_FRACTION` of the visible screen (more
/// content scrolls). On a screen so small that half of it is below the minimum, the minimum
/// is used, and never more than the screen minus `SCREEN_MARGIN`.
fn popover_height(body: f32, screen_height: f32) -> f32 {
    let wanted = 2.0 * tokens::PANEL_PADDING + body + tokens::GAP + FOOTER_HEIGHT;
    let room = (screen_height - tokens::SCREEN_MARGIN).max(0.0);
    let most = (screen_height * tokens::POPOVER_MAX_SCREEN_FRACTION)
        .max(tokens::MIN_PANEL_HEIGHT)
        .min(room);
    wanted.max(tokens::MIN_PANEL_HEIGHT.min(most)).min(most)
}

/// The ids of the sections whose features run, in the shared tab order.
pub(crate) fn running_section_ids(cx: &App) -> Vec<&'static str> {
    let features = &cx.global::<Features>().0;
    crate::tabs::running(&crate::tabs::order(cx), |id| features.is_running(id))
}

/// How built sections `built` differ from the running ones `running`: the ids to drop (their
/// feature stopped) and the ids to build (their feature started). Order does not count.
pub(crate) fn section_changes<'a>(
    built: &[&'a str],
    running: &[&'static str],
) -> (Vec<&'a str>, Vec<&'static str>) {
    let stale = built
        .iter()
        .copied()
        .filter(|id| !running.contains(id))
        .collect();
    let missing = running
        .iter()
        .copied()
        .filter(|id| !built.contains(id))
        .collect();
    (stale, missing)
}

/// The section shown last, from `[popover] section`.
fn saved_section(cx: &App) -> Option<String> {
    settings::get(cx)
        .section::<PopoverSettings>("popover")
        .ok()
        .and_then(|section| section.section)
}

/// Saves `id` as `[popover] section` when it differs from what is saved.
fn remember_section(id: &str, cx: &mut App) {
    if saved_section(cx).as_deref() == Some(id) {
        return;
    }
    // One key only: `[popover] quick` and anything else in the section stay.
    settings::update(cx, |settings| settings.set_key("popover", "section", id));
}

/// The feature behind a section: one builder and one first height each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionKind {
    Clipboard,
    Audio,
    Color,
    Monitor,
    Processes,
    Homebrew,
    Timer,
}

/// The section `id` names; `None` for an id that is no section.
fn section_kind(id: &str) -> Option<SectionKind> {
    Some(match id {
        "clipboard" => SectionKind::Clipboard,
        "audio" => SectionKind::Audio,
        "color" => SectionKind::Color,
        "monitor" => SectionKind::Monitor,
        "processes" => SectionKind::Processes,
        "homebrew" => SectionKind::Homebrew,
        "timer" => SectionKind::Timer,
        _ => return None,
    })
}

/// `section_kind`, logging an id that is no section (a missing arm in `section_kind`).
fn known_section(id: &str) -> Option<SectionKind> {
    let kind = section_kind(id);
    if kind.is_none() {
        debug_assert!(false, "no section for {id:?}");
        eprintln!("toolcrab: no section for {id:?}, left out");
    }
    kind
}

/// The section's height before its view exists (a new popover starts with an empty search);
/// 0 for an id that is no section, which `build_sections` leaves out too.
fn first_section_height(id: &str, cx: &App) -> f32 {
    let Some(kind) = known_section(id) else {
        return 0.0;
    };
    match kind {
        SectionKind::Audio => cx
            .global::<AudioUi>()
            .0
            .read(cx)
            .wanted_height(CONTENT_WIDTH),
        SectionKind::Color => cx
            .global::<crate::color::ColorUi>()
            .0
            .read(cx)
            .wanted_height(),
        SectionKind::Monitor => cx
            .global::<crate::monitor::MonitorUi>()
            .0
            .read(cx)
            .wanted_height(crate::monitor::POPOVER_WIDTH),
        SectionKind::Processes => cx
            .global::<crate::processes::ProcessesUi>()
            .0
            .read(cx)
            .wanted_height(),
        SectionKind::Timer => cx
            .global::<crate::timer::TimerUi>()
            .0
            .read(cx)
            .wanted_height(),
        SectionKind::Homebrew => cx
            .global::<crate::homebrew::HomebrewUi>()
            .0
            .read(cx)
            .wanted_height(),
        SectionKind::Clipboard => section_height(cx.global::<ClipboardUi>().0.read(cx).len()),
    }
}

/// Builds the view of every section in `ids`, in that order, for a window that `close` closes
/// (the popover, the island or the main window). An id that is no section is left out.
pub(crate) fn build_sections(
    ids: &[&str],
    presentation: Presentation,
    close: CloseSection,
    window: &mut Window,
    cx: &mut App,
) -> Vec<Section> {
    ids.iter()
        .filter_map(|id| known_section(id))
        .map(|kind| match kind {
            SectionKind::Audio => {
                let model = cx.global::<AudioUi>().0.clone();
                let expected = match presentation {
                    Presentation::Popover => CONTENT_WIDTH,
                    Presentation::Island => toolcrab_island::ui::island_inner_width(
                        toolcrab_island::service::tuning::EXPANDED_WIDTH,
                    ),
                    Presentation::Window => main_window::TOOL_WIDTH,
                };
                toolcrab_audio::ui::section(model, expected, window, cx)
            }
            SectionKind::Timer => {
                let model = cx.global::<crate::timer::TimerUi>().0.clone();
                toolcrab_timer::ui::section(model, Rc::new(crate::dispatch), window, cx)
            }
            SectionKind::Monitor => {
                let model = cx.global::<crate::monitor::MonitorUi>().0.clone();
                let expected = match presentation {
                    Presentation::Popover => crate::monitor::POPOVER_WIDTH,
                    Presentation::Island => crate::monitor::island_content_width(),
                    Presentation::Window => main_window::TOOL_WIDTH,
                };
                toolcrab_monitor::ui::section(
                    model,
                    Rc::new(crate::monitor::set_wide),
                    Rc::new(crate::monitor::set_order),
                    expected,
                    window,
                    cx,
                )
            }
            SectionKind::Processes => {
                let model = cx.global::<crate::processes::ProcessesUi>().0.clone();
                toolcrab_processes::ui::section(
                    model,
                    Rc::new(crate::processes::save_choice),
                    window,
                    cx,
                )
            }
            SectionKind::Homebrew => {
                let model = cx.global::<crate::homebrew::HomebrewUi>().0.clone();
                toolcrab_homebrew::ui::section(model, presentation, window, cx)
            }
            SectionKind::Color => {
                let model = cx.global::<crate::color::ColorUi>().0.clone();
                toolcrab_color::ui::section(
                    model,
                    Rc::new(crate::dispatch),
                    close.clone(),
                    window,
                    cx,
                )
            }
            SectionKind::Clipboard => {
                let model = cx.global::<ClipboardUi>().0.clone();
                toolcrab_clipboard::ui::section(
                    model,
                    Rc::new(crate::dispatch),
                    close.clone(),
                    presentation,
                    window,
                    cx,
                )
            }
        })
        .collect()
}

fn open(anchor: ScreenRect, wanted: Option<&str>, cx: &mut App) -> anyhow::Result<OpenPopover> {
    let displays = toolcrab_platform::displays();
    let display = display_for(anchor, &displays);
    let (left, width) = display.map_or((0.0, f32::MAX), |display| {
        (display.frame.x as f32, display.frame.width as f32)
    });
    // GPUI places the window relative to the primary display, whose top-left is the global
    // origin, so global coordinates reach every display.
    let (x, y) = origin(anchor, left, width);
    let ids = running_section_ids(cx);
    let saved = saved_section(cx);
    let active = pick_section(&ids, wanted.or(saved.as_deref()));
    let heights: Vec<f32> = ids.iter().map(|id| first_section_height(id, cx)).collect();
    let quick_ids = quick::shown(quick::Place::Popover, cx);
    let strip = quick_strip_height(&quick::shapes(&quick_ids, cx), CONTENT_WIDTH);
    let attention = crate::attention::header_height(crate::attention::current(cx).count());
    // Fixed while open: resizing an open window drew one frame of the old picture scaled to
    // the new size (the resize came after that frame's layout), so the height is set here only.
    let height = popover_height(
        body_height(&heights) + strip + attention,
        display.map_or(800.0, |display| display.visible.height as f32),
    );

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(x), px(y)),
            size(px(WIDTH), px(height)),
        ))),
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let frame = ScreenRect {
        x: f64::from(x),
        y: f64::from(y),
        width: f64::from(WIDTH),
        height: f64::from(height),
    };
    let mut created = None;
    let window = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| Popover::new(&ids, &quick_ids, active, (frame, anchor), window, cx));
        created = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    let view = created.ok_or_else(|| anyhow::anyhow!("the popover view was not created"))?;
    Ok(OpenPopover {
        window,
        view: view.downgrade(),
    })
}

pub struct Popover {
    /// The quick strip above the tabs (empty: no strip).
    quick: Vec<QuickItem>,
    sections: Vec<Section>,
    active: usize,
    focus: FocusHandle,
    /// When the last tab switch started, for the `TOOLCRAB_DEBUG_TIMING` log.
    switched_at: Option<Instant>,
    capture: crate::capture::Flag,
    _activation: Subscription,
    _presses: Option<Box<dyn PointerWatch>>,
    _close_on_press: Task<()>,
    _appearance: Subscription,
    _remember: Subscription,
    /// Redraws the attention row when the Homebrew state or the clipboard changes.
    _homebrew: Subscription,
    _clipboard: Subscription,
    /// Drops and builds tabs when a feature stops or starts while the popover is open.
    _features: Subscription,
}

impl Popover {
    /// `frames` is the popover's own frame and the tray icon's, for `press_closes`.
    fn new(
        ids: &[&str],
        quick_ids: &[&str],
        active: usize,
        frames: (ScreenRect, ScreenRect),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let popover = cx.weak_entity();
        let show_section: ShowSection = Rc::new(move |id, window, cx| {
            popover
                .update(cx, |popover, cx| {
                    let index = popover.sections.iter().position(|section| section.id == id);
                    if let Some(index) = index {
                        popover.show(index, window, cx);
                    }
                    index.is_some()
                })
                .unwrap_or(false)
        });
        let quick = quick::build(quick_ids, show_section, cx);
        // Losing key status closes it (another app or window comes forward) …
        let activation = cx.observe_window_activation(window, |_, window, _| {
            if !window.is_window_active() {
                window.remove_window();
            }
        });
        // … and so does any press outside it: a click in the menu bar takes no key status.
        let (sender, mut presses) = mpsc::unbounded::<(f64, f64)>();
        let watch = toolcrab_platform::watch_pointer(Box::new(move |event| {
            if let PointerEvent::Down(x, y) = event {
                let _ = sender.unbounded_send((x, y));
            }
        }))
        .map_err(|error| eprintln!("toolcrab: the popover cannot watch clicks: {error:#}"))
        .ok();
        let handle = window.window_handle();
        let close_on_press = cx.spawn(async move |_, cx| {
            while let Some((x, y)) = presses.next().await {
                if press_closes(x, y, frames.0, frames.1) {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                    return;
                }
            }
        });
        let sections = build_sections(
            ids,
            Presentation::Popover,
            Rc::new(|window, _| window.remove_window()),
            window,
            cx,
        );
        let focus = cx.focus_handle();
        // Saved when the popover goes, not on every switch: a switch does no file work.
        let remember = cx.on_release(|popover: &mut Self, cx| {
            if let Some(section) = popover.sections.get(popover.active) {
                remember_section(section.id, cx);
            }
        });
        let homebrew = cx.global::<crate::homebrew::HomebrewUi>().0.clone();
        let mut popover = Self {
            quick,
            sections,
            active,
            focus,
            switched_at: None,
            capture: crate::capture::Flag::default(),
            _activation: activation,
            _presses: watch,
            _close_on_press: close_on_press,
            _appearance: theme::follow_system(window),
            _remember: remember,
            _homebrew: cx.observe(&homebrew, |_, _, cx| cx.notify()),
            _clipboard: cx.observe(&cx.global::<crate::ClipboardUi>().0.clone(), |_, _, cx| {
                cx.notify()
            }),
            _features: cx.observe_global_in::<Features>(window, |popover, window, cx| {
                popover.sync_sections(window, cx)
            }),
        };
        popover.show(active, window, cx);
        popover
    }

    fn ids(&self) -> Vec<&'static str> {
        self.sections.iter().map(|section| section.id).collect()
    }

    /// Matches the tabs to the running features; the shown tab stays unless it stopped. The
    /// window keeps its height, so a tab that starts may scroll.
    fn sync_sections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = running_section_ids(cx);
        let (stale, missing) = section_changes(&self.ids(), &running);
        if stale.is_empty() && missing.is_empty() {
            return;
        }
        let active = self.sections.get(self.active).map(|section| section.id);
        self.sections.retain(|section| !stale.contains(&section.id));
        let close: CloseSection = Rc::new(|window, _| window.remove_window());
        let built = build_sections(&missing, Presentation::Popover, close, window, cx);
        self.sections.extend(built);
        self.sections
            .sort_by_key(|section| running.iter().position(|id| *id == section.id));
        match active.and_then(|id| self.sections.iter().position(|s| s.id == id)) {
            Some(index) => {
                self.active = index;
                cx.notify();
            }
            None => self.show(0, window, cx),
        }
    }

    /// Shows section `index` and gives it focus. Only swaps which existing view is drawn; the
    /// window keeps its size.
    fn show(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(section) = self.sections.get(index) else {
            // Without a section nothing else takes focus, and Esc needs a focused element.
            window.focus(&self.focus, cx);
            return;
        };
        if debug_timing() {
            self.switched_at = Some(Instant::now());
        }
        self.active = index;
        (section.focus)(window, cx);
        cx.notify();
    }

    fn close(&mut self, _: &ClosePopover, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    fn next_section(&mut self, _: &NextSection, window: &mut Window, cx: &mut Context<Self>) {
        let index = cycle(self.active, self.sections.len(), 1);
        self.show(index, window, cx);
    }

    fn previous_section(
        &mut self,
        _: &PreviousSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = cycle(self.active, self.sections.len(), -1);
        self.show(index, window, cx);
    }

    fn render_tabs(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let entity = cx.entity();
        let reorder = cx.entity();
        let order = Sortable::new(
            "tabs",
            toolcrab_ui::section_ids(&self.sections),
            gpui::Axis::Horizontal,
            Rc::new(move |order, _, cx| {
                reorder.update(cx, |popover, cx| {
                    let active = popover
                        .sections
                        .get(popover.active)
                        .map(|section| section.id);
                    let sections = std::mem::take(&mut popover.sections);
                    popover.sections = arrange(sections, &order, |section| section.id);
                    popover.active = active
                        .and_then(|id| popover.sections.iter().position(|s| s.id == id))
                        .unwrap_or(0);
                    cx.notify();
                });
                crate::tabs::save_order(&order, cx);
            }),
        );
        toolcrab_ui::tab_strip(
            &self.sections,
            self.active,
            Rc::new(move |index, window, cx| {
                entity.update(cx, |popover, cx| popover.show(index, window, cx));
            }),
            &order,
            cx,
        )
    }

    fn quick_order(&self, cx: &Context<Self>) -> Sortable {
        let entity = cx.entity();
        Sortable::new(
            "popover-quick",
            toolcrab_ui::quick_ids(&self.quick),
            gpui::Axis::Horizontal,
            Rc::new(move |order, _, cx| {
                entity.update(cx, |popover, cx| {
                    let quick = std::mem::take(&mut popover.quick);
                    popover.quick = arrange(quick, &order, |item| item.id);
                    cx.notify();
                });
                crate::quick::set_order(crate::quick::Place::Popover, &order, cx);
            }),
        )
    }
}

/// Whether the popover shows clipboard content: the clipboard tab is the shown one (only the
/// shown tab is drawn; the quick strip and the attention row show no entries).
fn clipboard_visible(shown: Option<&str>) -> bool {
    crate::capture::shows_clipboard(shown)
}

/// `TOOLCRAB_DEBUG_TIMING=1` logs how long a tab switch takes to draw.
fn debug_timing() -> bool {
    std::env::var_os("TOOLCRAB_DEBUG_TIMING").is_some_and(|value| value == "1")
}

impl Render for Popover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(started) = self.switched_at.take() {
            eprintln!(
                "toolcrab: timing: tab switch → render {:?}",
                started.elapsed()
            );
            window.on_next_frame(move |_, _| {
                eprintln!(
                    "toolcrab: timing: tab switch → frame {:?}",
                    started.elapsed()
                );
            });
        }
        let section = self.sections.get(self.active);
        self.capture.apply(
            crate::capture::mode(cx),
            clipboard_visible(section.map(|section| section.id)),
            window,
        );
        let body = match section {
            Some(section) => section.view.clone().into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child("Toolcrab")
                .into_any_element(),
        };
        let settings_page = settings_page_for(section.map(|section| section.id));
        let open_in_window = section.map(|section| {
            let id = section.id;
            toolcrab_ui::icon_button(
                "open-in-window",
                Lucide::AppWindow,
                toolcrab_ui::t!("popover.footer.open_in_window"),
            )
            .size(px(tokens::FOOTER_BUTTON_HEIGHT))
            .on_click(move |_, window, cx| {
                main_window::show_tool(id, cx);
                window.remove_window();
            })
        });
        let tabs = (self.sections.len() > 1).then(|| self.render_tabs(cx));
        let attention = crate::attention::current(cx);
        // Only while there are items, so the popover is as tall as before otherwise.
        let attention_row = (attention.count() > 0).then(|| {
            h_flex()
                .h(px(crate::attention::ROW_HEIGHT))
                .flex_none()
                .justify_end()
                .child(crate::attention::button(
                    "popover-attention",
                    &attention,
                    (crate::attention::ROW_HEIGHT, None),
                    Rc::new(|window, _| window.remove_window()),
                    cx,
                ))
        });
        v_flex()
            .key_context("Popover")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::next_section))
            .on_action(cx.listener(Self::previous_section))
            .size_full()
            .p(px(tokens::PANEL_PADDING))
            .gap(px(tokens::GAP))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(attention_row)
            .children(toolcrab_ui::quick_strip(
                &self.quick,
                CONTENT_WIDTH,
                Some(&self.quick_order(cx)),
                cx,
            ))
            .children(tabs)
            .child(div().flex_1().min_h_0().child(body))
            .child(
                h_flex()
                    .h(px(FOOTER_HEIGHT))
                    .flex_none()
                    .gap(px(tokens::GAP))
                    .pt(px(tokens::GAP))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        div().flex_1().child(
                            Button::new("settings")
                                .icon(IconName::Settings)
                                .label(toolcrab_ui::t!("popover.footer.settings"))
                                .ghost()
                                .small()
                                .w_full()
                                .h(px(tokens::FOOTER_BUTTON_HEIGHT))
                                .tooltip(toolcrab_ui::tooltip::text(toolcrab_ui::t!(
                                    "popover.footer.settings_tooltip"
                                )))
                                .on_click(move |_, window, cx| {
                                    main_window::show_settings(settings_page, cx);
                                    // Do not rely on deactivation alone: a non-key popover would stay open.
                                    window.remove_window();
                                }),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            Button::new("quit")
                                .icon(toolcrab_ui::power_icon())
                                .label(toolcrab_ui::t!("popover.footer.quit"))
                                .ghost()
                                .small()
                                .w_full()
                                .h(px(tokens::FOOTER_BUTTON_HEIGHT))
                                .tooltip(toolcrab_ui::tooltip::text(toolcrab_ui::t!(
                                    "popover.footer.quit_tooltip"
                                )))
                                .on_click(|_, _, cx| cx.quit()),
                        ),
                    )
                    .children(open_in_window),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_ui::QuickShape;

    fn icon_at(x: f64) -> ScreenRect {
        ScreenRect {
            x,
            y: 0.0,
            width: 30.0,
            height: 24.0,
        }
    }

    #[test]
    fn centred_under_an_icon_in_the_middle() {
        assert_eq!(
            origin(icon_at(1000.0), 0.0, 1728.0),
            (1015.0 - WIDTH / 2.0, 24.0)
        );
    }

    #[test]
    fn icon_at_far_left_pins_to_left_edge() {
        assert_eq!(origin(icon_at(0.0), 0.0, 1728.0), (0.0, 24.0));
    }

    #[test]
    fn icon_at_far_right_pins_to_right_edge() {
        assert_eq!(origin(icon_at(1698.0), 0.0, 1728.0), (1728.0 - WIDTH, 24.0));
    }

    #[test]
    fn exactly_fitting_on_either_side_is_not_moved() {
        // Centre at WIDTH / 2: the popover touches the left edge exactly.
        let left = icon_at(f64::from(WIDTH / 2.0) - 15.0);
        assert_eq!(origin(left, 0.0, 1728.0).0, 0.0);
        // Centre at screen - WIDTH / 2: touches the right edge exactly.
        let right = icon_at(1728.0 - f64::from(WIDTH / 2.0) - 15.0);
        assert_eq!(origin(right, 0.0, 1728.0).0, 1728.0 - WIDTH);
    }

    #[test]
    fn screen_narrower_than_popover_pins_to_left_edge() {
        assert_eq!(origin(icon_at(100.0), 0.0, WIDTH - 1.0).0, 0.0);
        assert_eq!(origin(icon_at(100.0), 0.0, WIDTH).0, 0.0);
    }

    #[test]
    fn popover_starts_right_below_the_icon() {
        let icon = ScreenRect {
            x: 500.0,
            y: 5.0,
            width: 30.0,
            height: 22.0,
        };
        assert_eq!(origin(icon, 0.0, 1728.0).1, 27.0);
    }

    #[test]
    fn unknown_screen_width_only_clamps_left() {
        assert_eq!(
            origin(icon_at(1e6), 0.0, f32::MAX).0,
            1e6 + 15.0 - WIDTH / 2.0
        );
    }

    fn display(x: f64, y: f64, width: f64, height: f64) -> toolcrab_platform::Display {
        let frame = ScreenRect {
            x,
            y,
            width,
            height,
        };
        toolcrab_platform::Display {
            frame,
            visible: ScreenRect {
                y: y + 24.0,
                height: height - 24.0,
                ..frame
            },
        }
    }

    /// A 1728 × 1117 primary display, a 2560 × 1440 one to its right, one to its left and one
    /// above it.
    fn desk() -> Vec<toolcrab_platform::Display> {
        vec![
            display(0.0, 0.0, 1728.0, 1117.0),
            display(1728.0, 0.0, 2560.0, 1440.0),
            display(-1920.0, 0.0, 1920.0, 1080.0),
            display(0.0, -1080.0, 1920.0, 1080.0),
        ]
    }

    fn icon_on(x: f64, y: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width: 30.0,
            height: 24.0,
        }
    }

    #[test]
    fn a_stopped_feature_drops_its_tab_and_a_started_one_adds_it() {
        let built = ["clipboard", "audio", "timer"];
        assert_eq!(
            section_changes(&built, &["clipboard", "timer"]),
            (vec!["audio"], vec![]),
            "the middle tab stops"
        );
        assert_eq!(
            section_changes(&built, &["audio", "timer"]),
            (vec!["clipboard"], vec![]),
            "the first tab stops"
        );
        assert_eq!(
            section_changes(&built, &[]),
            (built.to_vec(), vec![]),
            "every feature stops"
        );
        assert_eq!(
            section_changes(&built, &["clipboard", "audio", "color", "timer"]),
            (vec![], vec!["color"]),
            "one starts"
        );
        assert_eq!(
            section_changes(&built, &["color", "audio"]),
            (vec!["clipboard", "timer"], vec!["color"]),
            "stops and starts at once"
        );
        assert_eq!(
            section_changes(&[], &["timer"]),
            (vec![], vec!["timer"]),
            "the first tab of an empty popover"
        );
    }

    #[test]
    fn reordered_or_unchanged_tabs_are_no_change() {
        let built = ["clipboard", "audio", "timer"];
        let none = (vec![], vec![]);
        assert_eq!(section_changes(&built, &built), none);
        assert_eq!(
            section_changes(&built, &["timer", "clipboard", "audio"]),
            none
        );
        assert_eq!(section_changes(&[], &[]), none);
    }

    #[test]
    fn the_display_is_the_one_under_the_icon() {
        let desk = desk();
        let pick = |icon| display_for(icon, &desk).copied();
        assert_eq!(pick(icon_on(1000.0, 0.0)), Some(desk[0]), "primary");
        assert_eq!(pick(icon_on(3000.0, 0.0)), Some(desk[1]), "right");
        assert_eq!(pick(icon_on(-200.0, 0.0)), Some(desk[2]), "left");
        assert_eq!(pick(icon_on(500.0, -1080.0)), Some(desk[3]), "above");
        assert_eq!(
            pick(icon_on(4000.0, 1200.0)),
            Some(desk[1]),
            "below the primary's bottom, still on the taller right display"
        );
    }

    #[test]
    fn an_icon_centred_on_a_shared_edge_belongs_to_the_display_after_it() {
        let desk = desk();
        // Centre exactly at x 1728: the right display's left edge.
        let icon = icon_on(1713.0, 0.0);
        assert_eq!(display_for(icon, &desk).copied(), Some(desk[1]));
        // One point to the left: still the primary.
        let icon = icon_on(1712.0, 0.0);
        assert_eq!(display_for(icon, &desk).copied(), Some(desk[0]));
        // Centre at y 0 between the display above and the primary: the primary.
        let icon = icon_on(500.0, -12.0);
        assert_eq!(display_for(icon, &desk).copied(), Some(desk[0]));
    }

    #[test]
    fn an_icon_off_every_display_falls_back_to_the_primary() {
        let desk = desk();
        assert_eq!(
            display_for(icon_on(9000.0, 0.0), &desk).copied(),
            Some(desk[0])
        );
        assert_eq!(
            display_for(icon_on(100.0, 5000.0), &desk).copied(),
            Some(desk[0])
        );
        assert_eq!(display_for(icon_on(100.0, 0.0), &[]), None);
    }

    #[test]
    fn on_a_second_display_the_popover_stays_on_it_under_the_icon() {
        let right = desk()[1];
        let (left, width) = (right.frame.x as f32, right.frame.width as f32);
        assert_eq!(
            origin(icon_on(3000.0, 0.0), left, width).0,
            3015.0 - WIDTH / 2.0,
            "middle"
        );
        assert_eq!(
            origin(icon_on(1730.0, 0.0), left, width).0,
            1728.0,
            "pinned to its left edge, not onto the primary"
        );
        assert_eq!(
            origin(icon_on(4280.0, 0.0), left, width).0,
            4288.0 - WIDTH,
            "pinned to its right edge"
        );
        let other = desk()[2];
        assert_eq!(
            origin(
                icon_on(-30.0, 0.0),
                other.frame.x as f32,
                other.frame.width as f32
            )
            .0,
            -WIDTH,
            "a display left of the primary has negative x"
        );
    }

    #[test]
    fn the_height_cap_is_half_of_the_display_under_the_icon() {
        let desk = desk();
        let tall = section_height(200);
        let on = |icon| {
            popover_height(
                tall,
                display_for(icon, &desk).unwrap().visible.height as f32,
            )
        };
        assert_eq!(on(icon_on(1000.0, 0.0)), (1117.0 - 24.0) / 2.0, "primary");
        assert_eq!(
            on(icon_on(3000.0, 0.0)),
            (1440.0 - 24.0) / 2.0,
            "the taller one"
        );
    }

    /// An icon at x 1000 and the 400-point-tall popover opened under it.
    fn press_frames() -> (ScreenRect, ScreenRect) {
        let icon = icon_at(1000.0);
        let (x, y) = origin(icon, 0.0, 1728.0);
        let popover = ScreenRect {
            x: f64::from(x),
            y: f64::from(y),
            width: f64::from(WIDTH),
            height: 400.0,
        };
        (popover, icon)
    }

    #[test]
    fn a_press_in_the_menu_bar_beside_the_icon_closes_and_one_on_the_icon_does_not() {
        let (popover, icon) = press_frames();
        let closes = |x: f64, y: f64| press_closes(x, y, popover, icon);
        assert!(
            !closes(1015.0, 12.0),
            "the icon's middle: its own click toggles"
        );
        assert!(!closes(1000.0, 0.0), "the icon's top left corner");
        assert!(!closes(1030.0, 24.0), "the icon's bottom right corner");
        assert!(
            closes(999.5, 12.0),
            "just left of the icon: another status item"
        );
        assert!(closes(1030.5, 12.0), "just right of the icon");
        assert!(closes(400.0, 5.0), "the empty menu bar or an app menu");
        assert!(closes(0.0, 0.0), "the Apple menu");
        assert!(
            closes(popover.x - 1.0, 12.0),
            "the menu bar above the popover's left edge"
        );
    }

    #[test]
    fn a_press_inside_the_popover_up_to_its_edges_keeps_it_and_one_past_them_closes() {
        let (popover, icon) = press_frames();
        let closes = |x: f64, y: f64| press_closes(x, y, popover, icon);
        let (left, top) = (popover.x, popover.y);
        let (right, bottom) = (left + popover.width, top + popover.height);
        let middle = left + popover.width / 2.0;
        assert!(
            !closes(middle, top + 200.0),
            "a row, a dropdown or a tooltip"
        );
        for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            assert!(!closes(x, y), "corner {x}, {y}");
        }
        assert!(closes(left - 0.5, top + 10.0), "the desktop to the left");
        assert!(closes(right + 0.5, top + 10.0), "the desktop to the right");
        assert!(closes(middle, bottom + 0.5), "below");
        assert!(
            !closes(middle, top - 0.5),
            "the icon, right above the popover's middle"
        );
        assert!(
            closes(left + 1.0, top - 0.5),
            "the menu bar right above the popover"
        );
    }

    #[test]
    fn with_the_icon_hidden_only_the_popover_keeps_it_open() {
        // The hotkey's anchor for a hidden icon: far right, no width.
        let icon = ScreenRect {
            x: f64::from(u32::MAX),
            y: 0.0,
            width: 0.0,
            height: 24.0,
        };
        let (popover, _) = press_frames();
        assert!(press_closes(1015.0, 12.0, popover, icon));
        assert!(!press_closes(
            popover.x + 1.0,
            popover.y + 1.0,
            popover,
            icon
        ));
    }

    const SCREEN: f32 = 1080.0;

    fn chrome() -> f32 {
        2.0 * tokens::PANEL_PADDING + tokens::GAP + FOOTER_HEIGHT
    }

    #[test]
    fn zero_or_one_row_gives_the_minimum_height() {
        assert_eq!(
            popover_height(section_height(0), SCREEN),
            tokens::MIN_PANEL_HEIGHT
        );
        assert_eq!(
            popover_height(section_height(1), SCREEN),
            tokens::MIN_PANEL_HEIGHT
        );
    }

    #[test]
    fn height_grows_with_rows_above_the_minimum() {
        let ten = popover_height(section_height(10), SCREEN);
        assert_eq!(ten, chrome() + section_height(10));
        assert_eq!(
            popover_height(section_height(11), SCREEN) - ten,
            tokens::ROW_HEIGHT + tokens::ROW_GAP
        );
    }

    #[test]
    fn height_stops_at_half_the_visible_screen_exactly_there() {
        let half = SCREEN * tokens::POPOVER_MAX_SCREEN_FRACTION;
        let exact = half - chrome();
        assert_eq!(popover_height(exact, SCREEN), half, "exactly at half");
        assert_eq!(
            popover_height(exact + 1.0, SCREEN),
            half,
            "one point over: the list scrolls"
        );
        assert_eq!(
            popover_height(exact - 1.0, SCREEN),
            half - 1.0,
            "one point under"
        );
        assert_eq!(
            popover_height(section_height(50), SCREEN),
            half,
            "many rows"
        );
    }

    #[test]
    fn a_small_screen_keeps_the_minimum_and_a_tiny_one_wins_over_it() {
        // Half of 400 is below the minimum: the minimum is used.
        assert_eq!(
            popover_height(section_height(30), 400.0),
            tokens::MIN_PANEL_HEIGHT
        );
        // A screen smaller than the minimum plus the margin: the screen wins.
        assert_eq!(
            popover_height(section_height(0), 200.0),
            200.0 - tokens::SCREEN_MARGIN
        );
        assert_eq!(
            popover_height(section_height(0), 0.0),
            0.0,
            "no screen, no window"
        );
    }

    #[test]
    fn no_section_uses_the_short_body_and_one_section_its_own_height() {
        assert_eq!(body_height(&[]), tokens::EMPTY_STATE_HEIGHT);
        assert_eq!(body_height(&[100.0]), 100.0, "no tab strip");
        assert_eq!(body_height(&[0.0]), 0.0);
    }

    #[test]
    fn two_sections_share_the_tallest_height_plus_the_strip() {
        let strip = tokens::TAB_BUTTON + tokens::GAP;
        assert_eq!(body_height(&[100.0, 300.0]), 300.0 + strip);
        assert_eq!(
            body_height(&[300.0, 100.0]),
            300.0 + strip,
            "order does not matter"
        );
        assert_eq!(body_height(&[120.0, 120.0]), 120.0 + strip);
    }

    /// The mixer's height in the popover for `rows` rows, without the notice.
    fn popover_mixer_height(rows: usize) -> f32 {
        use toolcrab_audio::ui::logic::{mixer_height, row_layout};
        mixer_height(rows, false, row_layout(CONTENT_WIDTH))
    }

    #[test]
    fn the_popover_mixer_uses_two_line_rows() {
        use toolcrab_audio::ui::logic::{RowLayout, mixer_height, row_layout};
        assert_eq!(row_layout(CONTENT_WIDTH), RowLayout::Narrow);
        for rows in [0, 1, 8] {
            assert_eq!(
                popover_mixer_height(rows),
                mixer_height(rows, false, RowLayout::Narrow)
            );
        }
        assert!(popover_mixer_height(1) > mixer_height(1, false, RowLayout::Wide));
    }

    #[test]
    fn switching_tabs_needs_no_resize() {
        // The height depends on all sections, not on which one is shown.
        let clipboard = section_height(2);
        let mixer = popover_mixer_height(12);
        // Tall enough that eight two-line rows stay under half of it.
        let screen = 1440.0;
        let both = [clipboard, mixer];
        let height = popover_height(body_height(&both), screen);
        assert_eq!(
            height,
            popover_height(body_height(&[clipboard, mixer]), screen)
        );
        assert_eq!(
            height,
            chrome() + tokens::TAB_BUTTON + tokens::GAP + mixer,
            "the mixer (capped at 8 rows) is the taller one"
        );
    }

    #[test]
    fn the_common_height_still_stops_at_the_screen() {
        let tall_clipboard = section_height(60);
        let mixer = popover_mixer_height(3);
        assert_eq!(
            popover_height(body_height(&[tall_clipboard, mixer]), 900.0),
            450.0,
            "half of the visible screen"
        );
    }

    #[test]
    fn the_quick_strip_adds_its_rows_to_the_height_and_nothing_without_items() {
        // Tall enough to be above the minimum, short enough to stay under half the screen.
        let body = section_height(8);
        let plain = popover_height(body, SCREEN);
        assert!(plain > tokens::MIN_PANEL_HEIGHT);
        assert_eq!(
            popover_height(body + quick_strip_height(&[], CONTENT_WIDTH), SCREEN),
            plain
        );
        let below = tokens::QUICK_DIVIDER_SPACE + tokens::DIVIDER + tokens::GAP;
        let one_row = quick_strip_height(&[QuickShape::TOGGLE; 3], CONTENT_WIDTH);
        assert_eq!(
            popover_height(body + one_row, SCREEN),
            plain + tokens::QUICK_ROW_HEIGHT + below
        );
        // Ten toggles fill the row; an eleventh splits their container onto a second row.
        let ten = 10.0 * tokens::QUICK_TOGGLE_WIDTH
            + 9.0 * tokens::QUICK_GROUP_GAP
            + 2.0 * tokens::QUICK_GROUP_PADDING;
        assert!(ten <= CONTENT_WIDTH);
        assert!(ten + tokens::QUICK_GROUP_GAP + tokens::QUICK_TOGGLE_WIDTH > CONTENT_WIDTH);
        assert_eq!(
            quick_strip_height(&[QuickShape::TOGGLE; 10], CONTENT_WIDTH),
            one_row
        );
        let wrapped = quick_strip_height(&[QuickShape::TOGGLE; 11], CONTENT_WIDTH);
        assert_eq!(
            popover_height(body + wrapped, SCREEN),
            plain + 2.0 * tokens::QUICK_ROW_HEIGHT + tokens::QUICK_GAP + below
        );
        let half = SCREEN * tokens::POPOVER_MAX_SCREEN_FRACTION;
        assert_eq!(
            popover_height(section_height(40) + wrapped, SCREEN),
            half,
            "still capped"
        );
    }

    #[test]
    fn the_attention_row_adds_its_height_only_while_there_are_items() {
        use crate::attention::{ROW_HEIGHT, header_height};
        let body = section_height(8);
        let plain = popover_height(body, SCREEN);
        assert!(plain > tokens::MIN_PANEL_HEIGHT);
        assert_eq!(popover_height(body + header_height(0), SCREEN), plain);
        assert_eq!(
            popover_height(body + header_height(1), SCREEN),
            plain + ROW_HEIGHT + tokens::GAP
        );
        let half = SCREEN * tokens::POPOVER_MAX_SCREEN_FRACTION;
        assert_eq!(
            popover_height(section_height(40) + header_height(3), SCREEN),
            half,
            "still capped"
        );
    }

    #[test]
    fn settings_button_opens_the_page_of_the_shown_section() {
        assert_eq!(
            settings_page_for(Some("clipboard")),
            SettingsPage::Clipboard
        );
        assert_eq!(settings_page_for(Some("audio")), SettingsPage::Audio);
        assert_eq!(settings_page_for(Some("color")), SettingsPage::Color);
        assert_eq!(settings_page_for(Some("monitor")), SettingsPage::Monitor);
        assert_eq!(settings_page_for(Some("timer")), SettingsPage::Timer);
        assert_eq!(
            settings_page_for(Some("processes")),
            SettingsPage::Processes
        );
        assert_eq!(settings_page_for(Some("homebrew")), SettingsPage::Homebrew);
        assert_eq!(settings_page_for(None), SettingsPage::General);
        assert_eq!(settings_page_for(Some("unknown")), SettingsPage::General);
    }

    const BOTH: [&str; 2] = ["clipboard", "audio"];

    #[test]
    fn pick_section_takes_the_wanted_one_else_the_first() {
        assert_eq!(pick_section(&BOTH, Some("audio")), 1);
        assert_eq!(pick_section(&BOTH, Some("clipboard")), 0);
        assert_eq!(pick_section(&BOTH, None), 0);
        assert_eq!(pick_section(&BOTH, Some("gone")), 0, "unknown id");
        assert_eq!(
            pick_section(&["audio"], Some("clipboard")),
            0,
            "disabled feature"
        );
        assert_eq!(pick_section(&[], Some("audio")), 0);
    }

    #[test]
    fn only_the_shown_clipboard_tab_shows_clipboard_content() {
        let shown = |ids: &[&'static str], wanted| ids.get(pick_section(ids, wanted)).copied();
        assert!(clipboard_visible(shown(&BOTH, Some("clipboard"))));
        assert!(clipboard_visible(shown(&BOTH, None)), "the first tab");
        assert!(
            !clipboard_visible(shown(&BOTH, Some("audio"))),
            "another tab; the clipboard one is not drawn"
        );
        assert!(
            !clipboard_visible(shown(&["audio"], Some("clipboard"))),
            "the clipboard feature off"
        );
        assert!(!clipboard_visible(shown(&[], None)), "no sections at all");
        assert!(
            clipboard_visible(shown(&["clipboard"], None)),
            "the only one"
        );
    }

    #[test]
    fn cycle_wraps_at_both_ends() {
        assert_eq!(cycle(0, 2, 1), 1);
        assert_eq!(cycle(1, 2, 1), 0);
        assert_eq!(cycle(0, 2, -1), 1);
        assert_eq!(cycle(0, 1, 1), 0, "one section stays");
        assert_eq!(cycle(0, 0, 1), 0, "no sections");
        assert_eq!(cycle(2, 3, -1), 1);
    }

    #[test]
    fn a_closed_popover_opens() {
        assert_eq!(request(None, None), Request::Open);
        assert_eq!(request(None, Some("clipboard")), Request::Open);
    }

    #[test]
    fn the_hotkey_switches_an_open_popover_to_the_clipboard_else_closes_it() {
        assert_eq!(
            request(Some((&BOTH, 1)), Some("clipboard")),
            Request::Switch(0)
        );
        assert_eq!(
            request(Some((&BOTH, 0)), Some("clipboard")),
            Request::Close,
            "already shown"
        );
        assert_eq!(
            request(Some((&["audio"], 0)), Some("clipboard")),
            Request::Close,
            "not running"
        );
    }

    #[test]
    fn a_tray_click_on_an_open_popover_closes_it() {
        assert_eq!(request(Some((&BOTH, 0)), None), Request::Close);
        assert_eq!(request(Some((&BOTH, 1)), None), Request::Close);
        assert_eq!(request(Some((&[], 0)), None), Request::Close);
    }

    #[test]
    fn section_keys_reach_the_popover_from_inside_any_section() {
        use gpui::{Action, KeyContext, Keymap, Keystroke};
        let keymap = Keymap::new(key_bindings());
        let winner = |keys: &'static str, stack: &[&str]| {
            let stack: Vec<KeyContext> = stack
                .iter()
                .map(|c| KeyContext::parse(c).unwrap())
                .collect();
            let (found, _) = keymap.bindings_for_input(&[Keystroke::parse(keys).unwrap()], &stack);
            found
                .first()
                .map(|binding| binding.action().name())
                .unwrap_or_default()
        };
        let in_search = ["Popover", "ClipboardSection", "Input"];
        assert_eq!(winner("ctrl-tab", &in_search), NextSection.name());
        assert_eq!(
            winner("ctrl-shift-tab", &["Popover", "MixerSection"]),
            PreviousSection.name()
        );
        assert_eq!(winner("tab", &in_search), "", "plain Tab is not taken");
        assert_eq!(winner("cmd-tab", &in_search), "", "the system app switcher");
        assert_eq!(
            winner("ctrl-tab", &["Settings"]),
            "",
            "only inside the popover"
        );
    }

    #[test]
    fn popover_settings_round_trip_through_the_config() {
        let mut settings = toolcrab_core::Settings::default();
        assert_eq!(
            settings.section::<PopoverSettings>("popover").unwrap(),
            PopoverSettings::default()
        );
        let value = PopoverSettings {
            section: Some("audio".into()),
        };
        settings.set_section("popover", &value).unwrap();
        assert_eq!(
            settings.section::<PopoverSettings>("popover").unwrap(),
            value
        );
    }

    #[test]
    fn every_section_has_a_title_in_tab_order() {
        let ids: Vec<&str> = SECTIONS.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, SECTION_IDS);
        assert_eq!(
            section_title("clipboard").as_deref(),
            Some("Clipboard history")
        );
        assert_eq!(section_title("timer").as_deref(), Some("Timer"));
        for id in SECTION_IDS {
            let title = section_title(id).unwrap();
            assert!(!title.is_empty() && !title.contains('.'), "{id}: {title}");
        }
        assert_eq!(section_title(""), None);
        assert_eq!(section_title("home"), None, "Home is no popover section");
    }

    #[test]
    fn every_section_id_has_its_own_builder() {
        let kinds: Vec<SectionKind> = SECTION_IDS
            .iter()
            .map(|id| section_kind(id).unwrap_or_else(|| panic!("{id} has no builder")))
            .collect();
        for (index, kind) in kinds.iter().enumerate() {
            assert!(!kinds[..index].contains(kind), "{kind:?} shared");
        }
        assert_eq!(section_kind("clipboard"), Some(SectionKind::Clipboard));
        assert_eq!(section_kind("audio"), Some(SectionKind::Audio));
        assert_eq!(section_kind("timer"), Some(SectionKind::Timer));
    }

    #[test]
    fn an_unknown_id_has_no_builder_and_never_falls_to_the_clipboard() {
        for id in [
            "",
            "home",
            "snippets",
            "media",
            "island",
            "Clipboard",
            " clipboard",
        ] {
            assert_eq!(section_kind(id), None, "{id:?}");
        }
        let clipboard: Vec<&str> = SECTION_IDS
            .into_iter()
            .filter(|id| section_kind(id) == Some(SectionKind::Clipboard))
            .collect();
        assert_eq!(clipboard, ["clipboard"]);
    }
}
