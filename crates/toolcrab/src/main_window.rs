//! The app's main window, laid out like macOS System Settings: a sidebar of items with an icon
//! and a name, and the chosen item on the right. Two modes: Tools lists Home (`home`) and the
//! sections of the running features (the popover's views at the window's width), Settings the
//! settings pages (`settings_window`). The row pinned at the bottom of the sidebar switches
//! the mode.
//!
//! The window uses nothing while nobody can see it (see `in_use`): Tools mode then draws a
//! pause notice instead of Home or the tool, so the views, which poll only while drawn, stop.
//! Closing the window drops every view it made; only `Memory` stays.
//!
//! The settings pages can only be drawn by gpui-component's `Settings`, which brings its own
//! sidebar, so Settings mode is that element with the back row laid over the bottom of its
//! sidebar; Tools mode is a gpui-component `Sidebar` with the same row as its footer. In both
//! modes the app header (icon and name) is laid over the top of the sidebar, so it stays put
//! when the mode changes.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Entity, FocusHandle, Global, KeyBinding,
    PromptLevel, StyleRefinement, Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, actions, div, img, px, size,
};
use gpui_component::sidebar::{Sidebar, SidebarItem, SidebarMenu, SidebarMenuItem};
use gpui_component::tag::Tag;
use gpui_component::{ActiveTheme, Icon, Root, Sizable, StyledExt, h_flex, v_flex};
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::glass::{self, Place};
use toolcrab_ui::{
    APP_ICON_IMAGE, APP_ICON_TILE, CloseSection, Lucide, Presentation, Section, icon_button, tokens,
};

use crate::home::{self, HomeView};
use crate::settings_window::{self, SettingsPage, page_for_feature};
use crate::{popover, theme};

/// The width a tool is laid out at before it is first drawn (the window's first size).
pub const TOOL_WIDTH: f32 =
    tokens::WINDOW_WIDTH - tokens::WINDOW_SIDEBAR - 2.0 * tokens::WINDOW_PADDING;

const CONTEXT: &str = "MainWindow";
pub(crate) const APP_NAME: &str = "Toolcrab";

/// Whether the window is in use: it exists and the platform presents it (not minimised,
/// hidden with the app, fully covered or on another Space). Being the key window does not
/// matter. Only then does it draw what polls.
pub fn in_use(exists: bool, visible: bool) -> bool {
    exists && visible
}

/// Whether the window shows clipboard content: Tools mode on the clipboard tool (Home and the
/// settings pages show no entries).
fn clipboard_visible(mode: Mode, tool: Option<&str>) -> bool {
    mode == Mode::Tools && crate::capture::shows_clipboard(tool)
}

/// The Tools list for the running tools `running`: Home first, always.
pub(crate) fn tool_ids(running: &[&'static str]) -> Vec<&'static str> {
    std::iter::once(home::ID)
        .chain(running.iter().copied().filter(|id| *id != home::ID))
        .collect()
}

actions!(
    main_window,
    [
        /// Show the next tool.
        NextTool,
        /// Show the previous tool.
        PreviousTool,
        /// Minimise the main window.
        Minimize,
        /// Close the main window; the app keeps running.
        CloseWindow,
    ]
);

/// Registers the window's keys: ⌃⇥ / ⌃⇧⇥ step through the tools, as in the popover; ⌘M
/// minimises and ⌘W closes the window.
pub fn init(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-tab", NextTool, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PreviousTool, Some(CONTEXT)),
        KeyBinding::new(toolcrab_ui::primary!("m"), Minimize, Some(CONTEXT)),
        KeyBinding::new(toolcrab_ui::primary!("w"), CloseWindow, Some(CONTEXT)),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Tools,
    Settings,
}

/// What a caller or a sidebar click asks the window to show; `None` keeps the item chosen last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Tools(Option<&'static str>),
    Settings(Option<SettingsPage>),
}

/// Where the window is: its mode, the tool chosen last and the settings page shown last. Each
/// mode keeps its item while the other one is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Nav {
    mode: Mode,
    tool: Option<&'static str>,
    page: SettingsPage,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            mode: Mode::Tools,
            tool: None,
            page: SettingsPage::GENERAL,
        }
    }
}

impl Nav {
    fn apply(&mut self, request: Request) {
        match request {
            Request::Tools(tool) => {
                self.mode = Mode::Tools;
                self.tool = tool.or(self.tool);
            }
            Request::Settings(page) => {
                self.mode = Mode::Settings;
                self.page = page.unwrap_or(self.page);
            }
        }
    }

    /// `request` as the open window takes it: Settings without a page opens the page of the
    /// tool in view (as the popover's footer does), else the page shown last.
    fn in_view(&self, request: Request) -> Request {
        match request {
            Request::Settings(None) if self.mode == Mode::Tools => {
                Request::Settings(self.tool.and_then(page_for_feature))
            }
            request => request,
        }
    }

    /// The tool to show among `tools`: the chosen one while it is listed, else the first one
    /// (Home in `tool_ids`), which then becomes the chosen one. `None` without tools (the
    /// choice stays for later).
    fn reselect(&mut self, tools: &[&'static str]) -> Option<&'static str> {
        let shown = self
            .tool
            .filter(|tool| tools.contains(tool))
            .or_else(|| tools.first().copied());
        if shown.is_some() {
            self.tool = shown;
        }
        shown
    }
}

/// What the window keeps for the rest of the session after it closes.
#[derive(Default)]
struct Memory {
    nav: Nav,
    bounds: Option<WindowBounds>,
}

impl Global for Memory {}

/// The open window, so a second request raises it instead of opening another.
#[derive(Clone)]
struct OpenWindow(WindowHandle<Root>, WeakEntity<MainWindow>);

impl Global for OpenWindow {}

/// Shows the window in Tools mode on tool `id` (a feature id), opening it if needed.
pub fn show_tool(id: &'static str, cx: &mut App) {
    show(Request::Tools(Some(id)), cx);
}

/// Brings the open window to the front as it is (also out of the Dock when minimised), or
/// opens it in Tools mode on the tool chosen last (Home at first).
pub fn raise_or_open(cx: &mut App) {
    if let Some(OpenWindow(window, _)) = cx.try_global::<OpenWindow>().cloned() {
        cx.activate(true);
        if window
            .update(cx, |_, window, cx| {
                window.activate_window();
                toolcrab_ui::opener::note_shown(window, cx);
            })
            .is_ok()
        {
            close_overlays(cx);
            return;
        }
    }
    show(Request::Tools(None), cx);
}

/// Whether the window is the active window; false when it is not open.
pub fn is_active(cx: &App) -> bool {
    // On macOS `active_window` is the app's main window, which it may keep while inactive.
    toolcrab_platform::this_app_is_active()
        && cx
            .try_global::<OpenWindow>()
            .is_some_and(|OpenWindow(window, _)| cx.active_window() == Some((*window).into()))
}

/// Closes the window as its close button does (the app keeps running); false when it was not
/// open.
pub fn close(cx: &mut App) -> bool {
    let Some(OpenWindow(window, view)) = cx.try_global::<OpenWindow>().cloned() else {
        return false;
    };
    view.upgrade().is_some()
        && window
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
}

/// Shows the window in Settings mode on `page`, opening it if needed.
pub fn show_settings(page: SettingsPage, cx: &mut App) {
    show(Request::Settings(Some(page)), cx);
}

/// Shows the window in Settings mode on the page of the tool in view (`Nav::in_view`), else on
/// the page shown last (General at first), opening it if needed.
pub fn show_last_settings(cx: &mut App) {
    show(Request::Settings(None), cx);
}

/// Brings the app and the window to the front and shows `request` there.
fn show(request: Request, cx: &mut App) {
    // Called from the tray, the popover and the island, which never activate the app.
    cx.activate(true);
    close_overlays(cx);

    if let Some(OpenWindow(window, view)) = cx.try_global::<OpenWindow>().cloned()
        && let Some(view) = view.upgrade()
        && window
            .update(cx, |_, window, cx| {
                window.activate_window();
                view.update(cx, |view, cx| view.go(request, window, cx));
            })
            .is_ok()
    {
        return;
    }

    let memory = cx.try_global::<Memory>();
    let mut nav = memory.map(|memory| memory.nav).unwrap_or_default();
    nav.apply(request);
    let bounds = memory.and_then(|memory| memory.bounds).unwrap_or_else(|| {
        WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(tokens::WINDOW_WIDTH), px(tokens::WINDOW_HEIGHT)),
            cx,
        ))
    });
    let options = WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(title(nav.mode).into()),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: true,
        window_min_size: Some(size(
            px(tokens::WINDOW_MIN_WIDTH),
            px(tokens::WINDOW_MIN_HEIGHT),
        )),
        app_id: Some(crate::APP_ID.into()),
        window_background: glass::look(Place::Main, cx).window,
        ..Default::default()
    };
    let mut created = None;
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| MainWindow::new(nav, window, cx));
        created = Some(view.downgrade());
        cx.new(|cx| {
            toolcrab_ui::paste::report_focus(window, cx);
            glass::follow(Place::Main, window, cx);
            glass::clear_root(Root::new(view, window, cx), cx)
        })
    });
    match (opened, created) {
        (Ok(window), Some(view)) => cx.set_global(OpenWindow(window, view)),
        (Err(error), _) => log::error!("cannot open the window: {error:#}"),
        (Ok(_), None) => {}
    }
}

/// Closes the popover, the island and the launcher window, which would otherwise stay on top of the
/// window.
fn close_overlays(cx: &mut App) {
    // Deferred: a click in the popover or the island calls in while that window is busy, and
    // closing it then would fail and forget it.
    cx.defer(|cx| {
        crate::popover::close(cx);
        crate::island::collapse(cx);
        crate::launcher_window::close(cx);
    });
}

/// Redraws the open window (Home after its widgets changed); nothing when it is closed.
pub fn refresh(cx: &mut App) {
    if let Some(OpenWindow(window, _)) = cx.try_global::<OpenWindow>().cloned() {
        let _ = window.update(cx, |_, window, _| window.refresh());
    }
}

/// Shows an alert on the main window, or prints the message when it is closed.
pub fn show_error(message: &str, detail: &str, cx: &mut App) {
    if let Some(OpenWindow(window, _)) = cx.try_global::<OpenWindow>().cloned()
        && window
            .update(cx, |_, window, cx| {
                // The only answer is "OK", so the answer channel is not needed.
                let ok = toolcrab_ui::t!("main_window.error.ok");
                drop(window.prompt(
                    PromptLevel::Critical,
                    message,
                    Some(detail),
                    &[ok.as_str()],
                    cx,
                ));
            })
            .is_ok()
    {
        return;
    }
    log::error!("{message}: {detail}");
}

/// Asks `message` on the main window with `answers` (the first is the default button);
/// `on_answer` gets the chosen index. False when the window is closed, so nothing was asked.
pub fn ask(
    level: PromptLevel,
    message: &str,
    detail: &str,
    answers: &[&str],
    cx: &mut App,
    on_answer: impl FnOnce(usize, &mut App) + 'static,
) -> bool {
    let Some(OpenWindow(window, _)) = cx.try_global::<OpenWindow>().cloned() else {
        return false;
    };
    let Ok(answer) = window.update(cx, |_, window, cx| {
        window.prompt(level, message, Some(detail), answers, cx)
    }) else {
        return false;
    };
    cx.spawn(async move |cx| {
        if let Ok(index) = answer.await {
            cx.update(|cx| on_answer(index, cx));
        }
    })
    .detach();
    true
}

/// The window title in the current language; Tools mode is the app's name.
fn title(mode: Mode) -> String {
    match mode {
        Mode::Tools => APP_NAME.to_string(),
        Mode::Settings => toolcrab_ui::t!("main_window.settings_title"),
    }
}

pub struct MainWindow {
    nav: Nav,
    /// The views of the running tools, in tab order; a tool that stops loses its view.
    tools: Vec<Section>,
    /// Made when Home is first shown.
    home: Option<Entity<HomeView>>,
    /// What the Agents settings page knows of the agents; the app's, so it outlives the window.
    agents: Entity<settings_window::AgentsModel>,
    /// The settings page on show, as last drawn.
    shown_page: Rc<Cell<SettingsPage>>,
    /// Part of the settings element's id, so entering Settings opens it on `nav.page`.
    generation: usize,
    /// The window title last set.
    title: String,
    bounds: WindowBounds,
    capture: crate::capture::Flag,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    fn new(nav: Nav, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![
            theme::follow_system(window, cx),
            // The Accessibility state is read on every redraw; coming back from System Settings
            // activates this window, which redraws it. Coming back may also follow a restart of
            // Claude Desktop that the Agents page and tab ask for, or an access to a folder that
            // Settings (General and Launcher) show as refused.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.agents
                        .update(cx, |agents, cx| agents.recheck_restart(cx));
                    // The launcher's section does it by itself, also while Settings show.
                    if !(this.tools.iter()).any(|tool| tool.id == toolcrab_launcher::ID) {
                        toolcrab_launcher::ui::contract::refresh_refused_folders(cx);
                    }
                }
                cx.notify();
            }),
            // Visibility decides `in_use`: the redraw pauses or resumes the tool.
            cx.observe_window_visibility(window, |_, _, _, cx| cx.notify()),
            cx.observe_window_bounds(window, |this, window, _| {
                this.bounds = window.window_bounds();
            }),
            // Before the sections are built: a section that keeps its own focus has the last word.
            cx.on_focus_lost(window, Self::keep_focus),
            cx.on_release(|this: &mut Self, cx| {
                let mut nav = this.nav;
                if nav.mode == Mode::Settings {
                    nav.page = this.shown_page.get();
                }
                cx.set_global(Memory {
                    nav,
                    bounds: Some(this.bounds),
                });
            }),
        ];
        // The sidebar badges and the attention items on Home, also while another tool is shown.
        subscriptions.extend(crate::attention::observe(cx));
        let agents = settings_window::AgentsModel::shared(cx);
        subscriptions.push(cx.observe(&agents, |_, _, cx| cx.notify()));
        let bridge = crate::agent_hub::live::link(cx);
        subscriptions.push(cx.observe(&bridge, |_, _, cx| cx.notify()));
        let mut view = Self {
            agents,
            nav,
            tools: Vec::new(),
            home: None,
            shown_page: Rc::new(Cell::new(nav.page)),
            generation: 0,
            title: title(nav.mode),
            bounds: window.window_bounds(),
            capture: crate::capture::Flag::default(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        view.go(Request::from(nav), window, cx);
        view
    }

    /// Builds the views of tools that started and drops those of tools that stopped; returns
    /// the Tools list: Home, then the running tools in tab order.
    fn sync_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<&'static str> {
        let ids = popover::running_section_ids(cx);
        self.tools.retain(|section| ids.contains(&section.id));
        let missing: Vec<&'static str> = ids
            .iter()
            .copied()
            .filter(|id| !self.tools.iter().any(|section| section.id == *id))
            .collect();
        if !missing.is_empty() {
            // The window stays after a choice: a clipboard entry is only copied here (Toolcrab is
            // the active app, so no ⌘V is sent), a colour pick starts with the window on screen.
            let close: CloseSection = Rc::new(|_, _| {});
            let built =
                popover::build_sections(&missing, Presentation::Window, close, None, window, cx);
            self.tools.extend(built);
        }
        self.tools
            .sort_by_key(|section| ids.iter().position(|id| *id == section.id));
        tool_ids(&ids)
    }

    /// Shows `request` and gives a shown tool keyboard focus.
    fn go(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        toolcrab_ui::opener::note_shown(window, cx);
        if self.nav.mode == Mode::Settings {
            self.nav.page = self.shown_page.get();
        }
        let request = self.nav.in_view(request);
        self.nav.apply(request);
        match self.nav.mode {
            Mode::Settings => {
                self.generation += 1;
                self.shown_page.set(self.nav.page);
                window.focus(&self.focus, cx);
            }
            Mode::Tools => {
                let ids = self.sync_tools(window, cx);
                let shown = self.nav.reselect(&ids);
                // First, so a tool that takes no focus still leaves the window's keys working.
                window.focus(&self.focus, cx);
                if let Some(section) = self.tools.iter().find(|section| Some(section.id) == shown) {
                    (section.focus)(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// The focused control left the window. The window takes the focus, or its shortcuts would do
    /// nothing until the next click.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.nav.mode != Mode::Tools {
            return;
        }
        let ids = self.sync_tools(window, cx);
        let Some(shown) = self.nav.reselect(&ids) else {
            return;
        };
        let index = ids.iter().position(|id| *id == shown).unwrap_or(0);
        let next = ids[popover::cycle(index, ids.len(), delta)];
        self.go(Request::Tools(Some(next)), window, cx);
    }

    fn next_tool(&mut self, _: &NextTool, window: &mut Window, cx: &mut Context<Self>) {
        self.step(1, window, cx);
    }

    fn previous_tool(&mut self, _: &PreviousTool, window: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, window, cx);
    }

    fn minimize(&mut self, _: &Minimize, window: &mut Window, _: &mut Context<Self>) {
        window.minimize_window();
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    /// A sidebar click handler that shows `request`.
    fn on_go(
        &self,
        request: Request,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let entity = cx.entity();
        move |_, window, cx| entity.update(cx, |this, cx| this.go(request, window, cx))
    }

    fn render_tools(
        &mut self,
        ids: &[&'static str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = self.nav.reselect(ids);
        let home_row = SidebarMenuItem::new(home::title())
            .icon(Icon::from(Lucide::House))
            .active(shown == Some(home::ID))
            .on_click(self.on_go(Request::Tools(Some(home::ID)), cx));
        let rows: Vec<SidebarMenuItem> = std::iter::once(home_row)
            .chain(self.tools.iter().map(|section| {
                let row = SidebarMenuItem::new(toolcrab_ui::t!(section.title_key))
                    .icon(section.icon.clone())
                    .active(Some(section.id) == shown)
                    .on_click(self.on_go(Request::Tools(Some(section.id)), cx));
                let ui = cx.global::<UiRegistry>().get(section.id).cloned();
                match ui {
                    Some(ui) if ui.has_badge() => {
                        row.suffix(move |_, cx| updates_badge(ui.badge(cx)))
                    }
                    Some(ui) => row.suffix(move |_, cx| {
                        if ui.tab_mark(cx) {
                            toolcrab_ui::warning_mark(cx).into_any_element()
                        } else {
                            div().into_any_element()
                        }
                    }),
                    None => row,
                }
            }))
            .collect();
        let settings_row = pinned_row(
            "main-window-to-settings",
            Icon::from(Lucide::Settings),
            toolcrab_ui::t!("main_window.sidebar.settings"),
            self.on_go(Request::Settings(None), cx),
            window,
            cx,
        );
        let sidebar = Sidebar::new("main-window-tools")
            .collapsible(false)
            .w(px(tokens::WINDOW_SIDEBAR))
            .refine_style(&header_room(cx))
            .header(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(toolcrab_ui::t!("main_window.sidebar.tools")),
            )
            .child(SidebarMenu::new().children(rows))
            .footer(settings_row);
        let in_use = in_use(true, window.is_visible());
        let content = match self.tools.iter().find(|section| Some(section.id) == shown) {
            _ if !in_use => self.render_paused(cx),
            Some(section) => self.render_tool(section, cx),
            None => self.render_home(cx),
        };
        h_flex()
            .size_full()
            .child(sidebar)
            .child(content)
            .into_any_element()
    }

    /// A tool's title (with a gear to its settings page when it has one, and for the launcher a
    /// button that opens its window) above its view.
    fn render_tool(&self, section: &Section, cx: &Context<Self>) -> AnyElement {
        let title = toolcrab_ui::t!(section.title_key);
        let gear = page_for_feature(section.id).map(|page| {
            icon_button(
                "main-window-tool-settings",
                Lucide::Settings,
                toolcrab_ui::t!("main_window.tool.settings_tooltip", title = title),
            )
            .on_click(self.on_go(Request::Settings(Some(page)), cx))
        });
        let launcher = (section.id == toolcrab_launcher::ID).then(|| {
            icon_button(
                "main-window-launcher",
                Lucide::Search,
                toolcrab_launcher::ui::contract::window_tooltip(cx),
            )
            .debug_selector(|| "main-window-launcher".into())
            .on_click(|_, _, cx| crate::launcher_window::open(cx))
        });
        let actions = h_flex().gap_1().children(launcher).children(gear);
        self.render_page(
            title.into(),
            Some(actions.into_any_element()),
            section.view.clone(),
            cx,
        )
    }

    /// `title` (and `action` at its right) above `view`, which gets the rest of the window and
    /// scrolls when it does not scroll itself.
    fn render_page(
        &self,
        title: gpui::SharedString,
        action: Option<AnyElement>,
        view: gpui::AnyView,
        cx: &Context<Self>,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .flex_none()
                    .p_4()
                    .justify_between()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(title)
                    .children(action),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p(px(tokens::WINDOW_PADDING))
                    .child(
                        div()
                            .id("main-window-tool")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(view),
                    ),
            )
            .into_any_element()
    }

    fn render_home(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let home = self
            .home
            .get_or_insert_with(|| cx.new(HomeView::new))
            .clone();
        self.render_page(home::title().into(), None, home.into(), cx)
    }

    /// Instead of Home or a tool while the window is not in use: their views are not drawn,
    /// so they stop polling until the window is in use again.
    fn render_paused(&self, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .h_full()
            .gap(px(tokens::GAP))
            .items_center()
            .justify_center()
            .px(px(tokens::WINDOW_PADDING))
            .text_size(px(tokens::TEXT_BODY))
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .text_color(cx.theme().foreground)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(toolcrab_ui::t!("main_window.paused.title")),
            )
            .child(
                div()
                    .text_center()
                    .child(toolcrab_ui::t!("main_window.paused.text")),
            )
            .into_any_element()
    }

    fn render_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = format!("settings-{}", self.generation);
        // Room at the bottom of the settings sidebar for the back row laid over it (the
        // sidebar drops any padding it is given).
        let mut sidebar_style = header_room(cx);
        sidebar_style.border_widths.bottom = Some(px(tokens::WINDOW_PINNED_ROW).into());
        let sidebar_width = px(tokens::WINDOW_SIDEBAR);
        let back = pinned_row(
            "main-window-to-tools",
            Icon::from(Lucide::ChevronLeft),
            toolcrab_ui::t!("main_window.sidebar.tools"),
            self.on_go(Request::Tools(None), cx),
            window,
            cx,
        );
        let (page, shown) = (self.nav.page, self.shown_page.clone());
        let agents = self.agents.clone();
        div()
            .relative()
            .size_full()
            // The fixed sidebar (min = max) leaves the page area exactly this width minus it.
            .child(gpui::container_query(move |size, _, cx| {
                settings_window::settings(id, page, shown, size.width - sidebar_width, &agents, cx)
                    .sidebar_width(sidebar_width)
                    .sidebar_size_range(sidebar_width..sidebar_width)
                    .sidebar_style(&sidebar_style)
            }))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .w(sidebar_width)
                    .h(px(tokens::WINDOW_PINNED_ROW))
                    .px_3()
                    .pb_3()
                    .when(!glass::look(Place::Main, cx).translucent, |this| {
                        this.bg(cx.theme().sidebar)
                    })
                    .child(back),
            )
            .into_any_element()
    }
}

impl From<Nav> for Request {
    fn from(nav: Nav) -> Self {
        match nav.mode {
            Mode::Tools => Request::Tools(nav.tool),
            Mode::Settings => Request::Settings(Some(nav.page)),
        }
    }
}

/// The number of Homebrew updates next to its sidebar row; nothing without updates.
fn updates_badge(count: Option<usize>) -> AnyElement {
    match count {
        Some(count) if count > 0 => Tag::warning()
            .xsmall()
            .rounded_full()
            .child(toolcrab_ui::i18n::count(count as u64))
            .into_any_element(),
        _ => div().into_any_element(),
    }
}

/// Room at the top of a sidebar for `app_header` laid over it (a sidebar drops any padding it
/// is given).
fn header_room(cx: &App) -> StyleRefinement {
    let mut style = StyleRefinement::default();
    style.border_widths.top = Some(px(tokens::WINDOW_SIDEBAR_HEADER).into());
    if glass::look(Place::Main, cx).translucent {
        // `page_coats` paints the sidebar and its divider; a second coat would be denser.
        style.background = Some(gpui::transparent_black().into());
        style.border_color = Some(gpui::transparent_black());
    }
    style
}

/// The sidebar's and the page's colours side by side under the whole window, each painted once.
fn page_coats(look: glass::Look, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    h_flex()
        .absolute()
        .inset_0()
        .child(
            div()
                .flex_none()
                .h_full()
                .w(px(tokens::WINDOW_SIDEBAR))
                .bg(look.paint(theme.sidebar))
                .border_r_1()
                .border_color(theme.sidebar_border),
        )
        .child(div().flex_1().h_full().bg(look.paint(theme.background)))
        .children(glass::material(Place::Main, None, px(0.0), cx))
}

/// The app icon and name at the top of the sidebar, like the account at the top of System
/// Settings. It leaves the sidebar's right divider uncovered.
fn app_header(cx: &App) -> AnyElement {
    let icon = tokens::WINDOW_APP_ICON;
    // Negative margins line the visible tile, not the image's transparent margin, up with the
    // sidebar rows.
    let margin = icon * (1.0 - APP_ICON_TILE) / 2.0;
    h_flex()
        .absolute()
        .top_0()
        .left_0()
        .w(px(tokens::WINDOW_SIDEBAR - tokens::DIVIDER))
        .h(px(tokens::WINDOW_SIDEBAR_HEADER))
        .pt_3()
        .px_3()
        .gap_2()
        .when(!glass::look(Place::Main, cx).translucent, |this| {
            this.bg(cx.theme().sidebar)
        })
        .child(
            img(APP_ICON_IMAGE)
                .flex_none()
                .size(px(icon))
                .m(px(-margin)),
        )
        .child(
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .text_base()
                        .font_semibold()
                        .text_color(cx.theme().sidebar_foreground)
                        .child(APP_NAME),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(env!("CARGO_PKG_VERSION")),
                ),
        )
        .into_any_element()
}

/// The row pinned at the bottom of the sidebar, below a divider: one sidebar item.
fn pinned_row(
    id: &'static str,
    icon: Icon,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let border = cx.theme().sidebar_border;
    let menu = SidebarMenu::new()
        .child(SidebarMenuItem::new(label).icon(icon).on_click(on_click))
        .render(id, window, cx)
        .into_any_element();
    v_flex()
        .w_full()
        .pt_2()
        .border_t_1()
        .border_color(border)
        .child(menu)
        .into_any_element()
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wanted = title(self.nav.mode);
        if self.title != wanted {
            window.set_window_title(&wanted);
            self.title = wanted;
        }
        let body = match self.nav.mode {
            Mode::Tools => {
                let ids = self.sync_tools(window, cx);
                self.render_tools(&ids, window, cx)
            }
            Mode::Settings => self.render_settings(window, cx),
        };
        // After `render_tools`, whose reselect makes `nav.tool` the shown tool.
        let visible = clipboard_visible(self.nav.mode, self.nav.tool);
        self.capture
            .apply(crate::capture::mode(cx), visible, window);
        let look = glass::look(Place::Main, cx);
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::next_tool))
            .on_action(cx.listener(Self::previous_tool))
            .on_action(cx.listener(Self::minimize))
            .on_action(cx.listener(Self::close_window))
            .relative()
            .size_full()
            .map(|this| {
                if look.translucent {
                    this.child(page_coats(look, cx))
                } else {
                    this.bg(cx.theme().background)
                }
            })
            .text_color(cx.theme().foreground)
            .child(body)
            .child(app_header(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The opacity slider is on the page only where windows can be translucent.
    #[cfg(target_os = "macos")]
    mod focus;
    mod refused;

    const ALL: [&str; 7] = [
        "clipboard",
        "audio",
        "color",
        "monitor",
        "processes",
        "homebrew",
        "timer",
    ];

    fn on(tool: &'static str) -> Nav {
        Nav {
            tool: Some(tool),
            ..Nav::default()
        }
    }

    #[test]
    fn the_window_opens_in_tools_mode_on_home() {
        let mut nav = Nav::default();
        assert_eq!(nav.mode, Mode::Tools);
        assert_eq!(nav.reselect(&tool_ids(&ALL)), Some(home::ID));
        assert_eq!(nav.tool, Some(home::ID), "Home becomes the choice");
        assert_eq!(
            Nav::default().reselect(&tool_ids(&[])),
            Some(home::ID),
            "with every module off"
        );
    }

    #[test]
    fn home_is_always_first_and_listed_once() {
        assert_eq!(tool_ids(&[]), [home::ID]);
        assert_eq!(tool_ids(&["timer"]), [home::ID, "timer"]);
        let all = tool_ids(&ALL);
        assert_eq!(all[0], home::ID);
        assert_eq!(&all[1..], ALL, "the tools keep their order");
        assert_eq!(
            tool_ids(&["audio", home::ID]),
            [home::ID, "audio"],
            "never twice"
        );
    }

    #[test]
    fn a_requested_tool_opens_and_one_that_goes_falls_back_to_home() {
        let mut nav = Nav::default();
        nav.apply(Request::Tools(Some("homebrew")));
        assert_eq!(nav.reselect(&tool_ids(&ALL)), Some("homebrew"));
        assert_eq!(
            nav.reselect(&tool_ids(&["clipboard", "audio"])),
            Some(home::ID),
            "homebrew turned off"
        );
        assert_eq!(
            nav.reselect(&tool_ids(&ALL)),
            Some(home::ID),
            "it coming back does not take over again"
        );
        let mut asked_for_off = Nav::default();
        asked_for_off.apply(Request::Tools(Some("processes")));
        assert_eq!(
            asked_for_off.reselect(&tool_ids(&["timer"])),
            Some(home::ID)
        );
    }

    #[test]
    fn the_window_is_in_use_exactly_while_it_exists_and_can_be_seen() {
        assert!(in_use(true, true), "on screen, key or behind another app");
        assert!(
            !in_use(true, false),
            "minimised, hidden, covered or on another Space"
        );
        assert!(
            !in_use(false, true),
            "closed, a stale visible state does not count"
        );
        assert!(!in_use(false, false), "closed");
    }

    #[test]
    fn the_chosen_tool_stays_while_it_is_listed() {
        for tool in ALL {
            assert_eq!(on(tool).reselect(&ALL), Some(tool), "{tool}");
        }
        assert_eq!(
            on("audio").reselect(&["audio"]),
            Some("audio"),
            "the only one"
        );
    }

    #[test]
    fn a_tool_that_goes_moves_the_choice_to_the_first_remaining_one() {
        let mut nav = on("monitor");
        assert_eq!(
            nav.reselect(&["clipboard", "audio", "timer"]),
            Some("clipboard")
        );
        assert_eq!(nav.tool, Some("clipboard"));
        assert_eq!(
            nav.reselect(&["audio", "monitor"]),
            Some("audio"),
            "the old choice coming back does not take over again"
        );
        let mut first_gone = on("clipboard");
        assert_eq!(first_gone.reselect(&["audio", "timer"]), Some("audio"));
    }

    #[test]
    fn without_tools_nothing_is_shown_and_the_choice_waits() {
        let mut nav = on("timer");
        assert_eq!(nav.reselect(&[]), None);
        assert_eq!(nav.tool, Some("timer"));
        assert_eq!(nav.reselect(&["audio", "timer"]), Some("timer"), "back on");
        assert_eq!(Nav::default().reselect(&[]), None, "nothing chosen yet");
    }

    #[test]
    fn a_request_picks_the_mode_and_its_item() {
        let mut nav = Nav::default();
        nav.apply(Request::Settings(Some(SettingsPage("audio"))));
        assert_eq!(
            (nav.mode, nav.page),
            (Mode::Settings, SettingsPage("audio"))
        );
        nav.apply(Request::Tools(Some("timer")));
        assert_eq!((nav.mode, nav.tool), (Mode::Tools, Some("timer")));
        nav.apply(Request::Tools(Some("audio")));
        assert_eq!(nav.tool, Some("audio"), "another tool while in Tools");
        nav.apply(Request::Settings(Some(SettingsPage::MODULES)));
        nav.apply(Request::Settings(Some(SettingsPage::GENERAL)));
        assert_eq!(
            nav.page,
            SettingsPage::GENERAL,
            "another page while in Settings"
        );
    }

    #[test]
    fn switching_modes_keeps_the_last_tool_and_the_last_settings_page() {
        let mut nav = on("processes");
        nav.apply(Request::Settings(Some(SettingsPage("timer"))));
        assert_eq!(nav.tool, Some("processes"), "kept while in Settings");
        nav.apply(Request::Tools(None));
        assert_eq!((nav.mode, nav.tool), (Mode::Tools, Some("processes")));
        assert_eq!(nav.page, SettingsPage("timer"), "kept while in Tools");
        nav.apply(Request::Settings(None));
        assert_eq!(
            (nav.mode, nav.page),
            (Mode::Settings, SettingsPage("timer"))
        );
        nav.apply(Request::Settings(None));
        assert_eq!(nav.page, SettingsPage("timer"), "the Settings row again");
    }

    #[test]
    fn settings_without_a_page_open_on_the_page_of_the_tool_in_view() {
        let open_settings = |mut nav: Nav| {
            nav.apply(nav.in_view(Request::Settings(None)));
            (nav.mode, nav.page)
        };
        let mut last = on("dictation");
        last.page = SettingsPage("timer");
        assert_eq!(
            open_settings(last),
            (Mode::Settings, SettingsPage("dictation"))
        );
        for tool in ["clipboard", "audio", "processes"] {
            assert_eq!(open_settings(on(tool)).1, SettingsPage(tool), "{tool}");
        }
        for (tool, why) in [
            (home::ID, "Home"),
            ("unknown", "a tool without a page"),
            ("general", "an app page is no tool's"),
        ] {
            let mut nav = on(tool);
            nav.page = SettingsPage("timer");
            assert_eq!(open_settings(nav).1, SettingsPage("timer"), "{why}");
        }
        assert_eq!(
            open_settings(Nav::default()).1,
            SettingsPage::GENERAL,
            "nothing chosen yet"
        );

        let mut in_settings = on("dictation");
        in_settings.apply(Request::Settings(Some(SettingsPage::AGENTS)));
        assert_eq!(
            in_settings.in_view(Request::Settings(None)),
            Request::Settings(None),
            "already in Settings: the page stays"
        );
        let asked = Request::Settings(Some(SettingsPage::MODULES));
        assert_eq!(on("dictation").in_view(asked), asked, "a page asked for");
        assert_eq!(
            on("dictation").in_view(Request::Tools(None)),
            Request::Tools(None)
        );
    }

    #[test]
    fn a_reopened_window_asks_for_what_it_showed_last() {
        let mut nav = on("color");
        assert_eq!(Request::from(nav), Request::Tools(Some("color")));
        nav.apply(Request::Settings(Some(SettingsPage::ISLAND)));
        assert_eq!(
            Request::from(nav),
            Request::Settings(Some(SettingsPage::ISLAND))
        );
        assert_eq!(Request::from(Nav::default()), Request::Tools(None));
    }

    #[test]
    fn only_the_clipboard_tool_shows_clipboard_content() {
        assert!(clipboard_visible(Mode::Tools, Some("clipboard")));
        for tool in [None, Some(home::ID), Some("audio"), Some("timer")] {
            assert!(!clipboard_visible(Mode::Tools, tool), "{tool:?}");
        }
        for tool in [Some("clipboard"), None, Some(home::ID)] {
            assert!(
                !clipboard_visible(Mode::Settings, tool),
                "the settings pages, even with the clipboard chosen in Tools: {tool:?}"
            );
        }
        let mut nav = on("clipboard");
        nav.reselect(&tool_ids(&["audio", "timer"]));
        assert!(
            !clipboard_visible(nav.mode, nav.tool),
            "the clipboard feature off: Home shows instead"
        );
        nav.apply(Request::Tools(Some("clipboard")));
        nav.reselect(&tool_ids(&ALL));
        assert!(clipboard_visible(nav.mode, nav.tool), "back on and chosen");
    }

    #[test]
    fn the_title_names_the_mode() {
        assert_eq!(title(Mode::Tools), "Toolcrab");
        assert_eq!(title(Mode::Settings), "Toolcrab Settings");
    }

    #[test]
    fn tool_keys_work_only_inside_the_main_window() {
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
        let in_search = [CONTEXT, "ClipboardSection", "Input"];
        assert_eq!(winner("ctrl-tab", &in_search), NextTool.name());
        assert_eq!(winner("ctrl-shift-tab", &in_search), PreviousTool.name());
        assert_eq!(
            winner("ctrl-tab", &[popover::CONTEXT]),
            "",
            "not in the popover"
        );
        assert_eq!(winner("tab", &in_search), "", "plain Tab moves the focus");
        assert_eq!(
            winner(toolcrab_ui::primary!("w"), &in_search),
            CloseWindow.name()
        );
        assert_eq!(
            winner(toolcrab_ui::primary!("m"), &[CONTEXT]),
            Minimize.name()
        );
        assert_eq!(
            winner(toolcrab_ui::primary!("w"), &[popover::CONTEXT]),
            "",
            "the popover is not closed by ⌘W"
        );
        assert_eq!(
            winner(toolcrab_ui::primary!("m"), &["Island"]),
            "",
            "nor is the island minimised"
        );
    }
}
