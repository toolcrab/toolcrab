//! The popover window shown under the tray icon: a tab strip (when more than one feature
//! with a section runs), the chosen section, and a footer with Settings, Quit and "Open in
//! window". Its height is decided when it opens (the tallest section, at most half the visible
//! area of the display under the tray icon) and stays while it is open: a search shows fewer
//! rows in the same window, and longer lists scroll.
//! Resizing an open window showed one stretched frame (see `open`).

use std::cell::RefCell;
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
use toolcrab_platform::{PanelWindow, PointerWatch, ScreenRect};
use toolcrab_ui::host::read_section;
use toolcrab_ui::sortable::{Sortable, arrange};
use toolcrab_ui::{
    CloseSection, Lucide, Presentation, QuickItem, Section, ShowSection, quick_strip_height, tokens,
};

use crate::settings_window::{SettingsPage, page_for_feature};
use crate::{Features, main_window, quick, settings, theme};

const WIDTH: f32 = tokens::PANEL_WIDTH;
/// The width inside the padding, where the quick strip wraps.
pub(crate) const CONTENT_WIDTH: f32 = content_width(WIDTH);

/// The width inside the padding of a popover `panel` wide.
pub(crate) const fn content_width(panel: f32) -> f32 {
    panel - 2.0 * tokens::PANEL_PADDING
}
/// Footer: top border, gap above the buttons, buttons.
const FOOTER_HEIGHT: f32 = 1.0 + tokens::GAP + tokens::FOOTER_BUTTON_HEIGHT;

mod layout;
mod sections;
#[cfg(test)]
mod tests;

pub(crate) use layout::cycle;
use layout::{
    FocusLoss, Request, event_closes, pick_section, place, request, sections_popover_height,
};
#[cfg(test)]
use layout::{body_height, popover_height};
use sections::first_section_height;
#[cfg(test)]
pub(crate) use sections::running_sections_in;
pub(crate) use sections::{build_sections, running_section_ids, section_changes};
pub use sections::{section_ids, sections};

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

/// The popover's key context; gpui-component's own popover element already uses "Popover".
pub(crate) const CONTEXT: &str = "TrayPopover";

fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", ClosePopover, Some(CONTEXT)),
        KeyBinding::new("ctrl-tab", NextSection, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PreviousSection, Some(CONTEXT)),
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
        Kind::Enum(section_ids()),
        serde_json::json!(section_ids()[0]),
        toolcrab_ui::i18n::english(
            "The tab the menu-bar panel opens on; absent: the first running one.",
            "The tab the %{tray} panel opens on; absent: the first running one.",
        ),
    )
    .elsewhere(toolcrab_ui::i18n::english(
        "the menu-bar panel remembers the tab shown last",
        "the %{tray} panel remembers the tab shown last",
    ))
}

/// The open popover, kept so a second request can close it or switch its section.
pub struct OpenPopover {
    window: WindowHandle<Root>,
    /// Weak, so the view goes (and saves the shown section) when the window closes.
    view: WeakEntity<Popover>,
}

/// Which settings page the footer's "Settings" opens: the page of the section on show.
fn settings_page_for(section: Option<&str>) -> SettingsPage {
    section
        .and_then(page_for_feature)
        .unwrap_or(SettingsPage::GENERAL)
}

/// Opens the popover under the tray icon's frame `icon` (else where `layout::place` puts it)
/// on the `wanted` section (else the last one shown), closes it, or switches it to `wanted`
/// (see `request`). `popover` may hold an already closed one.
pub fn toggle(
    popover: &mut Option<OpenPopover>,
    icon: Option<ScreenRect>,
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
    match open(icon, wanted, cx) {
        Ok(open) => *popover = Some(open),
        Err(error) => log::error!("cannot open popover: {error:#}"),
    }
}

/// The app's popover (it may already be closed by losing focus).
struct PopoverUi(Option<OpenPopover>);

impl Global for PopoverUi {}

/// `toggle` on the app's one popover.
pub fn toggle_app(icon: Option<ScreenRect>, wanted: Option<&str>, cx: &mut App) {
    let mut popover = take_popover(cx);
    toggle(&mut popover, icon, wanted, cx);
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

/// Closes the popover if it is open (the island or the tray menu is opening).
pub fn close(cx: &mut App) {
    let Some(open) = take_popover(cx) else {
        return;
    };
    let _ = open
        .window
        .update(cx, |_, window, _| window.remove_window());
}

/// The section shown last, from `[popover] section`.
fn saved_section(cx: &App) -> Option<String> {
    read_section::<PopoverSettings>(settings::get(cx), "popover")
        .0
        .section
}

/// Saves `id` as `[popover] section` when it differs from what is saved.
fn remember_section(id: &str, cx: &mut App) {
    if saved_section(cx).as_deref() == Some(id) {
        return;
    }
    // One key only: `[popover] quick` and anything else in the section stay.
    settings::update(cx, |settings| settings.set_key("popover", "section", id));
}

fn open(
    icon: Option<ScreenRect>,
    wanted: Option<&str>,
    cx: &mut App,
) -> anyhow::Result<OpenPopover> {
    let displays = toolcrab_platform::displays();
    let display = match icon {
        Some(icon) => toolcrab_platform::display_under(icon, &displays),
        None => displays.first(),
    };
    let ids = running_section_ids(cx);
    let saved = saved_section(cx);
    let active = pick_section(&ids, wanted.or(saved.as_deref()));
    let heights: Vec<(f32, f32)> = ids.iter().map(|id| first_section_height(id, cx)).collect();
    let quick_ids = quick::shown(quick::Place::Popover, cx);
    let strip = quick_strip_height(&quick::shapes(&quick_ids, cx), CONTENT_WIDTH);
    let attention = crate::attention::header_height(crate::attention::shown(cx).count());
    // Fixed while open: resizing an open window drew one frame of the old picture scaled to
    // the new size (the resize came after that frame's layout), so the height is set here only.
    let height = sections_popover_height(
        &heights,
        strip + attention,
        display.map_or(800.0, |display| display.visible.height as f32),
    );
    // GPUI places the window in the backend's global coordinates (on macOS relative to the
    // primary display), so the placement made on the display is handed back in those.
    let (x, y) = place(icon, display, height);

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(x), px(y)),
            size(px(WIDTH), px(height)),
        ))),
        titlebar: None,
        kind: window_kind(toolcrab_platform::panel_window()),
        focus: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some(crate::APP_ID.into()),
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
        let view = cx.new(|cx| Popover::new(&ids, &quick_ids, active, (frame, icon), window, cx));
        created = Some(view.clone());
        cx.new(|cx| {
            toolcrab_ui::paste::report_focus(window, cx);
            Root::new(view, window, cx)
        })
    })?;
    let view = created.ok_or_else(|| anyhow::anyhow!("the popover view was not created"))?;
    let finished = window.update(cx, |_, window, _| {
        toolcrab_platform::finish_panel(window, frame)
    })?;
    if let Err(error) = finished {
        log::warn!("the popover is not finished as a panel: {error:#}");
    }
    Ok(OpenPopover {
        window,
        view: view.downgrade(),
    })
}

/// The GPUI window kind for the backend's `PanelWindow`.
fn window_kind(panel: PanelWindow) -> WindowKind {
    match panel {
        PanelWindow::PopUp => WindowKind::PopUp,
        PanelWindow::Managed => WindowKind::Normal,
    }
}

pub struct Popover {
    /// The quick strip above the tabs (empty: no strip).
    quick: Vec<QuickItem>,
    /// Opens a tab from a quick item.
    show_section: ShowSection,
    /// What `quick` was built from.
    built: quick::Built,
    /// The strip changed during a drag; it is rebuilt once the drag ends.
    quick_stale: bool,
    /// Rebuilds the strip when its items change while the popover is open (Stop reading).
    _quick: Vec<Subscription>,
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
    /// Redraws the attention row when a feature's attention items may have changed.
    _attention: Vec<Subscription>,
    /// Drops and builds tabs when a feature stops or starts while the popover is open.
    _features: Subscription,
}

impl Popover {
    /// `frames` is the popover's own frame and the tray icon's (if one was given), for
    /// `press_closes`.
    fn new(
        ids: &[&str],
        quick_ids: &[&'static str],
        active: usize,
        frames: (ScreenRect, Option<ScreenRect>),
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
        let quick = quick::build(quick_ids, show_section.clone(), cx);
        let built: quick::Built = Rc::default();
        quick::record(&built, quick_ids, cx);
        let stale = cx.weak_entity();
        let follow_quick = quick::follow(
            popover_quick_ids,
            built.clone(),
            Rc::new(move |cx| {
                let _ = stale.update(cx, |popover, cx| popover.reload_quick(cx));
            }),
            cx,
        );
        // Losing key status closes it (another app or window comes forward) …
        let grace = toolcrab_platform::focus_loss_grace();
        let focus_loss = Rc::new(RefCell::new(FocusLoss::default()));
        let activation = cx.observe_window_activation(window, move |_, window, cx| {
            if window.is_window_active() {
                focus_loss.borrow_mut().regained();
                return;
            }
            if grace.is_zero() {
                window.remove_window();
                return;
            }
            let token = focus_loss.borrow_mut().lost();
            let focus_loss = focus_loss.clone();
            let handle = window.window_handle();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(grace).await;
                if focus_loss.borrow().still_lost(token) {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            })
            .detach();
        });
        // … and so does any press outside it: a click in the menu bar takes no key status.
        let (sender, mut presses) = mpsc::unbounded::<()>();
        let watch = toolcrab_platform::capabilities()
            .global_pointer
            .usable()
            .then(|| {
                toolcrab_platform::watch_pointer(Box::new(move |event| {
                    if event_closes(event, frames.0, frames.1) {
                        let _ = sender.unbounded_send(());
                    }
                }))
                .map_err(|error| log::warn!("the popover cannot watch clicks: {error:#}"))
                .ok()
            })
            .flatten();
        let handle = window.window_handle();
        let close_on_press = cx.spawn(async move |_, cx| {
            if presses.next().await.is_some() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        });
        let sections = build_sections(
            ids,
            Presentation::Popover,
            Rc::new(|window, _| window.remove_window()),
            None,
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
        let mut popover = Self {
            quick,
            show_section,
            built,
            quick_stale: false,
            _quick: follow_quick,
            sections,
            active,
            focus,
            switched_at: None,
            capture: crate::capture::Flag::default(),
            _activation: activation,
            _presses: watch,
            _close_on_press: close_on_press,
            _appearance: theme::follow_system(window, cx),
            _remember: remember,
            _attention: crate::attention::observe(cx),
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

    /// Rebuilds the quick strip from the items shown now, or once the drag that runs ends: a
    /// strip that changes under the pointer would move the drop targets. The window keeps its
    /// height, as for a tab that starts.
    fn reload_quick(&mut self, cx: &mut Context<Self>) {
        self.quick_stale = cx.has_active_drag();
        if !self.quick_stale {
            let ids = popover_quick_ids(cx);
            quick::record(&self.built, &ids, cx);
            self.quick = quick::build(&ids, self.show_section.clone(), cx);
        }
        cx.notify();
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
        let built = build_sections(&missing, Presentation::Popover, close, None, window, cx);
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
        // A section that takes no focus (or the old section's now-hidden handle) would leave
        // nothing drawn focused, and the popover's keys need a focused element inside it.
        window.focus(&self.focus, cx);
        let Some(section) = self.sections.get(index) else {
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
                    let ids: Vec<&'static str> = popover.quick.iter().map(|item| item.id).collect();
                    quick::record(&popover.built, &ids, cx);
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

/// The popover's quick-strip ids now.
fn popover_quick_ids(cx: &App) -> Vec<&'static str> {
    quick::shown(quick::Place::Popover, cx)
}

/// `TOOLCRAB_DEBUG_TIMING=1` logs how long a tab switch takes to draw.
fn debug_timing() -> bool {
    std::env::var_os("TOOLCRAB_DEBUG_TIMING").is_some_and(|value| value == "1")
}

impl Render for Popover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(started) = self.switched_at.take() {
            log::debug!("timing: tab switch → render {:?}", started.elapsed());
            window.on_next_frame(move |_, _| {
                log::debug!("timing: tab switch → frame {:?}", started.elapsed());
            });
        }
        if self.quick_stale && !cx.has_active_drag() {
            self.quick_stale = false;
            cx.defer_in(window, |popover, _, cx| popover.reload_quick(cx));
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
        let attention = crate::attention::shown(cx);
        // Only while there are items, so the popover is as tall as before otherwise.
        let attention_row = (attention.count() > 0).then(|| {
            h_flex()
                .h(px(crate::attention::ROW_HEIGHT))
                .flex_none()
                .justify_end()
                .children(crate::attention::button(
                    "popover-attention",
                    &attention,
                    (crate::attention::ROW_HEIGHT, None),
                    Rc::new(|window, _| window.remove_window()),
                    cx,
                ))
        });
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::next_section))
            .on_action(cx.listener(Self::previous_section))
            .relative()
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
            // As the main window's tool page: a section that does not scroll itself scrolls
            // here, never under the footer.
            .child(
                div()
                    .id("popover-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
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
            // An overlay, so the content keeps its size.
            .when(!toolcrab_platform::SYSTEM_FRAMES_PANELS, |popover| {
                popover.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(cx.theme().border),
                )
            })
    }
}
