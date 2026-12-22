//! The "Apps" section (gpui + gpui-component): a search field over a grid of app tiles, the same
//! in the popover, the island and the main window. A click on a tile opens the app through
//! `Launcher`; the keys are optional extras. Only the rows in view are built, and only their
//! icons are loaded.

pub mod contract;
pub mod logic;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, FontWeight, Image, ImageFormat, KeyBinding,
    KeyDownEvent, KeyUpEvent, NoAction, ObjectFit, Role, SharedString, Subscription, Window,
    actions, canvas, div, img, px,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, h_flex, v_flex};
use toolcrab_platform::AppId;
use toolcrab_ui::rows::Rows;
use toolcrab_ui::{CloseSection, Lucide, Presentation, Section, host, t, tokens};

use crate::service::launcher::{Launcher, Snapshot};
use logic::{Group, Row, StateLine, Step, Tile};

const CONTEXT: &str = "LauncherSection";
const ICON_SIZE: f32 = 40.0;
/// Sharp at 2×.
const ICON_PIXELS: u32 = 80;
const NAME_SIZE: f32 = 12.0;
const NAME_LINE: f32 = 15.0;
/// How long after an open the section ignores the next one: the second click of a double click
/// lands on whatever tile the changed grid has there.
const OPEN_GUARD: Duration = Duration::from_millis(600);
/// Longer than the wait before a held key's first repeat (660 ms by default on X11), and short
/// enough that a release the section never saw does not block Enter for long.
const REPEAT_GAP: Duration = Duration::from_secs(1);

actions!(
    launcher,
    [
        /// Select the tile to the left.
        SelectLeft,
        /// Select the tile to the right.
        SelectRight,
        /// Select the tile above.
        SelectUp,
        /// Select the tile below.
        SelectDown,
        /// Clear the search, or close when it is empty.
        Dismiss,
    ]
);

/// Registers the section's key bindings. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) {
    // For the field too: it binds these keys itself, and the deepest context wins.
    for context in [CONTEXT, "LauncherSection > Input"] {
        cx.bind_keys([
            KeyBinding::new("left", SelectLeft, Some(context)),
            KeyBinding::new("right", SelectRight, Some(context)),
            KeyBinding::new("up", SelectUp, Some(context)),
            KeyBinding::new("down", SelectDown, Some(context)),
            // An action cannot tell a held key; the section's `on_key_down` opens the tile.
            KeyBinding::new("enter", NoAction {}, Some(context)),
            KeyBinding::new("escape", Dismiss, Some(context)),
        ]);
    }
}

/// An app that did not open. `number` tells two failures of one app apart.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    title: String,
    number: u64,
}

/// The launcher as a GPUI entity: it wakes its observers when the list, an icon or the last
/// failure changed.
pub struct LauncherModel {
    launcher: Arc<Launcher>,
    /// By `Item::key`; `None` while an icon loads and for an app without one.
    icons: HashMap<String, Option<Arc<Image>>>,
    failed: Option<Failure>,
    failures: u64,
}

impl LauncherModel {
    /// Creates the model and starts listening for changes. Create it once per app.
    pub fn new(launcher: Arc<Launcher>, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        launcher.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|_| Self {
            launcher,
            icons: HashMap::new(),
            failed: None,
            failures: 0,
        });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                if weak.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    /// The height a section `width` wide wants before its view exists.
    fn first_height(&self, width: f32) -> f32 {
        let tiles = logic::tiles(&self.launcher.snapshot(), "", self.launcher.unix_now());
        logic::section_height(&logic::rows(&tiles, logic::columns(width)))
    }

    /// Opens `tile`'s app and keeps its failure, if any, for the attention items; goes on when
    /// the section is closed.
    fn open(&mut self, tile: Tile, cx: &mut Context<Self>) {
        let opening = self.launcher.open(&tile.key);
        cx.spawn(async move |model, cx| {
            // Cancelled: the feature was turned off.
            let Ok(result) = opening.await else { return };
            let _ = model.update(cx, |model, cx| {
                let shown = model.failed.take().map(|failure| failure.title);
                if result.is_err() {
                    model.failures += 1;
                }
                let number = model.failures;
                model.failed = logic::failed_after(shown, tile.title, result)
                    .map(|title| Failure { title, number });
                cx.notify();
            });
        })
        .detach();
    }

    /// The icon of the app `key`, loaded the first time it is asked for.
    fn icon(&mut self, key: &str, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        if let Some(icon) = self.icons.get(key) {
            return icon.clone();
        }
        self.icons.insert(key.to_string(), None);
        let key = key.to_string();
        cx.spawn(async move |model, cx| {
            let app = AppId::parse(&key);
            let png = cx
                .background_executor()
                .spawn(async move { toolcrab_platform::installed_app(&app, ICON_PIXELS)?.icon_png })
                .await;
            let Some(png) = png else { return };
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, png));
            let _ = model.update(cx, |model, cx| {
                model.icons.insert(key, Some(image));
                cx.notify();
            });
        })
        .detach();
        None
    }
}

/// The section for `presentation`. `model` is the app's one `LauncherModel`; `close` closes the
/// window it is shown in.
pub fn section(
    model: Entity<LauncherModel>,
    close: CloseSection,
    presentation: Presentation,
    window: &mut Window,
    cx: &mut App,
) -> Section {
    let view = cx.new(|cx| LauncherSection::new(model, close, presentation, window, cx));
    let height_view = view.clone();
    let focus_view = view.clone();
    Section {
        id: crate::ID,
        title_key: toolcrab_ui::key!("launcher.section.title"),
        icon: Lucide::LayoutGrid.into(),
        view: view.into(),
        height: Rc::new(move |cx| logic::section_height(height_view.read(cx).rows.keys())),
        focus: Rc::new(move |window, cx| {
            focus_view.update(cx, |section, cx| {
                section.model.read(cx).launcher.refresh();
                section
                    .search
                    .update(cx, |search, cx| search.focus(window, cx));
            });
        }),
        preferred_width: None,
    }
}

/// The section view: the search field, then the headings and tiles with one selected tile.
pub struct LauncherSection {
    model: Entity<LauncherModel>,
    close: CloseSection,
    presentation: Presentation,
    search: Entity<InputState>,
    /// The search field's placeholder as last set, set again when the language changes.
    placeholder: String,
    query: String,
    /// What `tiles` was made from.
    snapshot: Arc<Snapshot>,
    tiles: Vec<Tile>,
    /// The index of the selected tile; 0 without tiles.
    selected: usize,
    rows: Rows<Row>,
    columns: usize,
    /// The section's width, measured at paint.
    width: Rc<Cell<f32>>,
    /// It was drawn at least once.
    drawn: bool,
    /// When the last open was accepted (see `OPEN_GUARD`).
    opened_at: Option<Instant>,
    /// The last key-down of Enter, until its release.
    enter_down_at: Option<Instant>,
    _subscriptions: Vec<Subscription>,
}

impl LauncherSection {
    fn new(
        model: Entity<LauncherModel>,
        close: CloseSection,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t!("launcher.section.search");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let subscriptions = vec![
            cx.observe(&model, |this, model, cx| {
                // An icon that came changes no tile.
                let snapshot = model.read(cx).launcher.snapshot();
                if !Arc::ptr_eq(&snapshot, &this.snapshot) {
                    this.list(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value().to_string();
                    this.search_for(query, cx);
                }
            }),
        ];
        let width = host::expected_width(cx, presentation, None);
        let mut section = Self {
            model,
            close,
            presentation,
            search,
            placeholder,
            query: String::new(),
            snapshot: Arc::default(),
            tiles: Vec::new(),
            selected: 0,
            rows: Rows::new(px(logic::TILE_HEIGHT + logic::TILE_GAP)),
            columns: logic::columns(width),
            width: Rc::new(Cell::new(width)),
            drawn: false,
            opened_at: None,
            enter_down_at: None,
            _subscriptions: subscriptions,
        };
        section.list(cx);
        section
    }

    /// Makes the tiles again from the launcher's list and the query, and fits the selection.
    fn list(&mut self, cx: &App) {
        let launcher = &self.model.read(cx).launcher;
        self.snapshot = launcher.snapshot();
        let tiles = logic::tiles(&self.snapshot, &self.query, launcher.unix_now());
        self.selected = logic::kept_selection(&self.tiles, self.selected, &tiles);
        self.tiles = tiles;
        self.lay_out();
    }

    fn lay_out(&mut self) {
        self.rows.sync(logic::rows(&self.tiles, self.columns));
    }

    fn search_for(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self.selected = 0;
        self.list(cx);
        self.rows.to_top();
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // `set_value` emits no change event.
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.search_for(String::new(), cx);
    }

    fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        self.selected = logic::moved(self.rows.keys(), self.selected, step);
        match logic::row_of(self.rows.keys(), self.selected) {
            // The first heading shows with the first row.
            Some(0 | 1) => self.rows.to_top(),
            Some(row) => self.rows.reveal(row),
            None => {}
        }
        cx.notify();
    }

    /// Opens `tile`'s app, unless another open was accepted less than `OPEN_GUARD` ago: the
    /// popover or the island closes first, the main window stays.
    fn open(&mut self, tile: Tile, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self
            .opened_at
            .is_some_and(|at| now.duration_since(at) < OPEN_GUARD)
        {
            return;
        }
        self.opened_at = Some(now);
        host::close_before(self.presentation, crate::OPEN, cx);
        self.model.update(cx, |model, cx| model.open(tile, cx));
        self.clear(window, cx);
    }

    /// Notes a key-down of Enter; true when it begins a press, false when it repeats a held key.
    fn enter_pressed(&mut self, is_held: bool, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let last = self.enter_down_at.replace(now);
        !is_repeat(is_held, last, now)
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            (self.close)(window, cx);
        } else {
            self.clear(window, cx);
        }
    }

    fn render_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.rows.keys().get(row).cloned() {
            Some(Row::Heading(group)) => heading(group).into_any_element(),
            Some(Row::Tiles(tiles)) => self.render_tiles(tiles, cx),
            None => div().into_any_element(),
        }
    }

    fn render_tiles(&mut self, tiles: Range<usize>, cx: &mut Context<Self>) -> AnyElement {
        // A last row that is not full keeps its tiles as wide as the others.
        let empty = self.columns.saturating_sub(tiles.len());
        let last = tiles.end == self.tiles.len();
        h_flex()
            .w_full()
            .gap(px(logic::TILE_GAP))
            .when(!last, |this| this.pb(px(logic::TILE_GAP)))
            .children(tiles.map(|index| self.render_tile(index, cx)))
            .children((0..empty).map(|_| tile_box().into_any_element()))
            .into_any_element()
    }

    fn render_tile(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let tile = self.tiles[index].clone();
        let icon = self.model.update(cx, |model, cx| model.icon(&tile.key, cx));
        let title = SharedString::from(tile.title.clone());
        let id = format!("launcher-{:?}-{}", tile.group, tile.key);
        let theme = cx.theme();
        let (hover, outline) = (theme.list_hover, theme.foreground);
        let icon = match icon {
            Some(icon) => img(icon)
                .size(px(ICON_SIZE))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => Icon::from(Lucide::AppWindow)
                .size(px(ICON_SIZE))
                .flex_none()
                .text_color(theme.muted_foreground)
                .into_any_element(),
        };
        tile_box()
            .debug_selector(|| id.clone())
            .id(SharedString::from(id))
            .role(Role::Button)
            .aria_label(title.clone())
            .gap_1()
            .items_center()
            .rounded(px(tokens::RADIUS_CONTROL))
            .cursor_pointer()
            .when(index == self.selected, |this| {
                this.border_color(theme.primary).bg(theme.accent)
            })
            .hover(move |style| style.border_color(outline).bg(hover))
            .child(icon)
            .child(
                div()
                    .w_full()
                    .text_center()
                    .text_size(px(NAME_SIZE))
                    .line_height(px(NAME_LINE))
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(title.clone()),
            )
            .tooltip(move |window, cx| {
                Tooltip::new(toolcrab_ui::tooltip::text(&title)).build(window, cx)
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // A slow double click outlasts `OPEN_GUARD`, and another tile may be here by then.
                // 0 is a first click too: macOS counts so the release of a long press.
                if event.click_count() <= 1 {
                    this.open(tile.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    /// The one line shown instead of tiles, with "Try again" after a failed scan.
    fn render_state(&self, line: StateLine, cx: &Context<Self>) -> AnyElement {
        let text = match line {
            StateLine::Looking => t!("launcher.section.loading"),
            StateLine::Failed => t!("launcher.section.failed"),
            StateLine::NoMatch => t!("launcher.section.no_matches"),
        };
        v_flex()
            .h(px(tokens::EMPTY_STATE_HEIGHT))
            .flex_none()
            .gap_2()
            .items_center()
            .justify_center()
            .text_size(px(tokens::TEXT_BODY))
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .when(line == StateLine::Failed, |this| {
                let launcher = self.model.read(cx).launcher.clone();
                this.child(
                    Button::new("launcher-try-again")
                        .label(t!("launcher.section.try_again"))
                        .on_click(move |_, _, _| launcher.refresh()),
                )
            })
            .into_any_element()
    }
}

/// Whether a key-down at `now` repeats a held key whose last key-down, not released since, was at
/// `last`. gpui's X11 client never sets `is_held`, so the time decides too.
fn is_repeat(is_held: bool, last: Option<Instant>, now: Instant) -> bool {
    is_held || last.is_some_and(|last| now.duration_since(last) < REPEAT_GAP)
}

/// The box of a tile, and of the empty places in a row that is not full: both take the same
/// share of the row.
fn tile_box() -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .h(px(logic::TILE_HEIGHT))
        .p_1()
        .border_2()
        .border_color(gpui::transparent_black())
}

fn heading(group: Group) -> impl IntoElement {
    let text = match group {
        Group::MostUsed => t!("launcher.section.most_used"),
        Group::All => t!("launcher.section.all"),
        Group::Matches => String::new(),
    };
    div()
        .h(px(logic::HEADING_HEIGHT))
        .text_size(px(tokens::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

impl Render for LauncherSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An island opened by the pointer shows the section without giving it the focus.
        if !std::mem::replace(&mut self.drawn, true) {
            self.model.read(cx).launcher.refresh();
        }
        let placeholder = t!("launcher.section.search");
        if placeholder != self.placeholder {
            self.placeholder = placeholder.clone();
            self.search.update(cx, |search, cx| {
                search.set_placeholder(placeholder, window, cx)
            });
        }
        let columns = logic::columns(self.width.get());
        if columns != self.columns {
            self.columns = columns;
            self.lay_out();
        }
        // The real width; a change draws the section again next frame.
        let width = self.width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width);
                if (measured - width.get()).abs() > 0.5 {
                    width.set(measured);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let body = match logic::state_line(&self.snapshot, self.tiles.len()) {
            Some(line) => self.render_state(line, cx),
            None => self
                .rows
                .list(cx.processor(|this, row, _, cx| this.render_row(row, cx)))
                .scrollbar()
                .flex_1()
                .min_h_0()
                .into_any_element(),
        };
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.step(Step::Left, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| this.step(Step::Right, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(Step::Up, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(Step::Down, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                if keystroke.key != "enter" || keystroke.modifiers.modified() {
                    return;
                }
                // Unhandled, macOS may hand a held Enter to the field as text.
                cx.stop_propagation();
                if this.enter_pressed(event.is_held, cx)
                    && let Some(tile) = this.tiles.get(this.selected).cloned()
                {
                    this.open(tile, window, cx)
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "enter" {
                    this.enter_down_at = None;
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .relative()
            .size_full()
            .gap(px(tokens::GAP))
            .child(measure)
            .child(
                div()
                    .flex_none()
                    .h(px(logic::SEARCH_HEIGHT))
                    .child(Input::new(&self.search).cleanable(true)),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui::{
        Global, InputEvent as _, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
        Point, TestAppContext, VisualTestContext, point, size,
    };
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use crate::service::launcher::FRESH;
    use crate::service::launcher::tests::{ByHand, FakeSystem};

    #[derive(Default)]
    struct PanelsClosed(usize);

    impl Global for PanelsClosed {}

    struct Rig {
        system: FakeSystem,
        service: ByHand,
        model: Entity<LauncherModel>,
        view: Entity<LauncherSection>,
        window: VisualTestContext,
    }

    impl Rig {
        /// The section in a window of 308 × 400 points, so three tiles wide, before the first
        /// scan ended.
        fn open(
            name: &str,
            system: FakeSystem,
            presentation: Presentation,
            cx: &mut TestAppContext,
        ) -> Self {
            let service = ByHand::start(name, system.clone());
            let model = cx.update(|cx| {
                gpui_component::init(cx);
                init(cx);
                cx.set_global(PanelsClosed::default());
                cx.set_global(Host {
                    leaves_panels: |name| name == crate::OPEN,
                    close_panels: |cx| cx.global_mut::<PanelsClosed>().0 += 1,
                    expected_width: |_, _| 308.0,
                    ..quiet_host()
                });
                LauncherModel::new(service.launcher.clone(), cx)
            });
            let shown = model.clone();
            let handle = cx.open_window(size(px(308.0), px(400.0)), |window, cx| {
                LauncherSection::new(shown, Rc::new(|_, _| {}), presentation, window, cx)
            });
            let view = handle.root(cx).unwrap();
            let mut window = VisualTestContext::from_window(handle.into(), cx);
            window.update(|window, cx| {
                window.activate_window();
                let search = view.read(cx).search.clone();
                search.update(cx, |search, cx| search.focus(window, cx));
            });
            window.run_until_parked();
            Self {
                system,
                service,
                model,
                view,
                window,
            }
        }

        fn ready(name: &str, presentation: Presentation, cx: &mut TestAppContext) -> Self {
            let mut rig = Self::open(name, FakeSystem::new(&APPS), presentation, cx);
            rig.work();
            rig
        }

        /// Lets the service do what was asked and the section hear of it.
        fn work(&mut self) {
            self.service.work();
            self.window.run_until_parked();
        }

        fn click(&mut self, x: f32, y: f32) {
            self.click_number(1, x, y);
        }

        /// The click `click_count` of a series, as the system counts them (from 1).
        fn click_number(&mut self, click_count: usize, x: f32, y: f32) {
            self.press_and_release(click_count, click_count, x, y);
        }

        /// A click whose press and release the system counts apart.
        fn press_and_release(&mut self, down_count: usize, up_count: usize, x: f32, y: f32) {
            let position = point(px(x), px(y));
            self.window.simulate_event(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: down_count,
                ..Default::default()
            });
            self.window.simulate_event(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: up_count,
                ..Default::default()
            });
            self.work();
        }

        fn advance(&mut self, time: Duration) {
            self.window.executor().advance_clock(time);
        }

        /// Presses and releases each of `keys`.
        fn keys(&mut self, keys: &str) {
            for key in keys.split(' ') {
                self.window.simulate_keystrokes(key);
                self.release(key);
            }
            self.work();
        }

        fn release(&mut self, key: &str) {
            let keystroke = Keystroke {
                key: key.to_string(),
                ..Default::default()
            };
            self.window.simulate_event(KeyUpEvent { keystroke });
        }

        /// One key-down of Enter, without its release.
        fn enter_down(&mut self, is_held: bool) {
            self.window.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse("enter").unwrap().with_simulated_ime(),
                is_held,
                prefer_character_input: false,
            });
            self.work();
        }

        fn launched(&self) -> Vec<String> {
            self.system.get(|world| world.launched.clone())
        }

        fn panels_closed(&mut self) -> usize {
            self.window.read(|cx| cx.global::<PanelsClosed>().0)
        }

        /// The typed text, the selected tile and the tiles' keys.
        fn state(&mut self) -> (String, usize, Vec<String>) {
            self.window.read(|cx| {
                let view = self.view.read(cx);
                let typed = view.search.read(cx).value().to_string();
                assert_eq!(typed, view.query, "the tiles are those of the field");
                let keys = view.tiles.iter().map(|tile| tile.key.clone()).collect();
                (typed, view.selected, keys)
            })
        }
    }

    const APPS: [(&str, &str); 4] = [
        ("com.siri.one", "Siri"),
        ("com.siri.two", "Siri"),
        ("org.a.mail", "Mail"),
        ("z", "Zed"),
    ];
    const ALL: [&str; 4] = ["org.a.mail", "com.siri.one", "com.siri.two", "z"];

    #[gpui::test]
    fn typing_and_enter_open_the_selected_app_close_the_panel_and_clear_the_field(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-enter", Presentation::Popover, cx);
        rig.keys("right right");
        let (typed, selected, keys) = rig.state();
        assert_eq!((typed.as_str(), selected), ("", 2));
        assert_eq!(keys, ALL);
        rig.window.simulate_input("siri");
        let (typed, selected, keys) = rig.state();
        assert_eq!((typed.as_str(), selected), ("siri", 0), "typing resets");
        assert_eq!(keys, ["com.siri.one", "com.siri.two"]);
        rig.keys("right enter");
        assert_eq!(rig.launched(), ["com.siri.two"], "by key, not by name");
        assert_eq!(rig.panels_closed(), 1);
        let (typed, selected, keys) = rig.state();
        assert_eq!((typed.as_str(), selected), ("", 0));
        assert_eq!(keys[0], "com.siri.two", "the most used one");
        assert_eq!(keys[1..], ALL);
    }

    #[gpui::test]
    fn a_click_opens_the_tile_and_the_main_window_stays(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-click", Presentation::Window, cx);
        // Under the field and the heading, the second of three columns.
        let y = logic::SEARCH_HEIGHT + tokens::GAP + logic::HEADING_HEIGHT + 40.0;
        rig.click(154.0, y);
        assert_eq!(rig.launched(), ["com.siri.one"]);
        assert_eq!(rig.panels_closed(), 0);
    }

    /// The middle of the first row of tiles in column `column` (from 0) of three, under
    /// `headings` headings.
    fn first_row(column: usize, headings: usize) -> (f32, f32) {
        let top = logic::SEARCH_HEIGHT + tokens::GAP + headings as f32 * logic::HEADING_HEIGHT;
        (50.0 + 104.0 * column as f32, top + 40.0)
    }

    #[gpui::test]
    fn a_double_click_opens_only_the_app_it_began_on(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-double", Presentation::Window, cx);
        rig.keys("enter");
        assert_eq!(rig.launched(), ["org.a.mail"]);
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("zed");
        let (x, y) = first_row(0, 0);
        rig.click(x, y);
        assert_eq!(rig.state().2[0], "org.a.mail", "another app is there now");
        rig.click(x, y);
        rig.keys("enter");
        rig.advance(OPEN_GUARD - Duration::from_millis(1));
        rig.click(x, y);
        assert_eq!(rig.launched(), ["org.a.mail", "z"]);
        rig.advance(Duration::from_millis(1));
        rig.click(x, y);
        assert_eq!(rig.launched(), ["org.a.mail", "z", "org.a.mail"]);
    }

    #[gpui::test]
    fn the_later_clicks_of_a_slow_double_click_open_nothing(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-slow-double", Presentation::Window, cx);
        rig.keys("enter");
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("zed");
        let (x, y) = first_row(0, 0);
        rig.click_number(1, x, y);
        assert_eq!(rig.state().2[0], "org.a.mail", "another app is there now");
        for later in [2, 3] {
            rig.advance(OPEN_GUARD);
            rig.click_number(later, x, y);
            assert_eq!(rig.launched(), ["org.a.mail", "z"], "click {later}");
        }
        rig.click_number(1, x, y);
        assert_eq!(rig.launched(), ["org.a.mail", "z", "org.a.mail"]);
    }

    #[gpui::test]
    fn a_slow_press_opens_the_tile(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-slow-press", Presentation::Window, cx);
        let (x, y) = first_row(1, 1);
        rig.press_and_release(1, 0, x, y);
        assert_eq!(rig.launched(), ["com.siri.one"]);
    }

    #[gpui::test]
    fn a_held_enter_opens_one_app(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-held-enter", Presentation::Window, cx);
        rig.enter_down(false);
        assert_eq!(rig.launched(), ["org.a.mail"]);
        for _ in 0..2 {
            rig.advance(OPEN_GUARD);
            rig.enter_down(true);
            assert_eq!(rig.launched(), ["org.a.mail"]);
        }
        rig.release("enter");
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "a new press");
    }

    #[gpui::test]
    fn a_held_enter_the_system_does_not_mark_opens_one_app(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-unmarked-enter", Presentation::Window, cx);
        rig.enter_down(false);
        rig.advance(Duration::from_millis(660));
        for _ in 0..100 {
            rig.enter_down(false);
            assert_eq!(rig.launched(), ["org.a.mail"]);
            rig.advance(Duration::from_millis(30));
        }
        rig.release("enter");
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "a new press");
        rig.release("enter");
        rig.advance(OPEN_GUARD - Duration::from_millis(1));
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "still guarded");
        rig.release("enter");
        rig.advance(Duration::from_millis(1));
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 3, "the guard is over");
    }

    #[gpui::test]
    fn an_enter_whose_release_was_missed_opens_again_after_the_repeat_gap(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-missed-release", Presentation::Window, cx);
        rig.enter_down(false);
        rig.advance(REPEAT_GAP - Duration::from_millis(1));
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 1, "999 ms: a repeat");
        rig.advance(REPEAT_GAP);
        rig.enter_down(false);
        assert_eq!(rig.launched().len(), 2, "1000 ms: a new press");
    }

    #[gpui::test]
    fn a_click_on_a_frame_older_than_the_list_opens_the_app_it_shows(cx: &mut TestAppContext) {
        let shifted = [&[("a", "Alpha")], &APPS[..]].concat();
        let gone = [APPS[1], APPS[2], APPS[3]].to_vec();
        for (name, apps, expected) in [
            ("launcher-ui-shifted", shifted, &["com.siri.one"][..]),
            ("launcher-ui-gone", gone, &[]),
        ] {
            let mut rig = Rig::ready(name, Presentation::Window, cx);
            rig.system.set(|world| {
                world.apps = Some(apps);
                world.clock += FRESH.as_secs() + 1;
            });
            rig.service.launcher.refresh();
            rig.service.work();
            let (x, y) = first_row(1, 1);
            let position: Point<Pixels> = point(px(x), px(y));
            let view = rig.view.clone();
            // In one update, so no frame is drawn between the new list and the click.
            rig.window.update(|window, cx| {
                view.update(cx, |view, cx| view.list(cx));
                assert_ne!(view.read(cx).tiles[1].key, "com.siri.one");
                let down = MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                };
                let up = MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                };
                window.dispatch_event(down.to_platform_input(), cx);
                window.dispatch_event(up.to_platform_input(), cx);
                assert!(view.read(cx).opened_at.is_some(), "the click arrived");
            });
            rig.work();
            assert_eq!(rig.launched(), expected, "{name}");
        }
    }

    #[gpui::test]
    fn a_tile_alone_in_its_row_is_as_wide_as_one_in_a_full_row(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-tile-width", Presentation::Window, cx);
        let mut bounds = |id| rig.window.debug_bounds(id).expect("drawn");
        let full = bounds("launcher-All-org.a.mail");
        let alone = bounds("launcher-All-z");
        assert!(alone.origin.y > full.origin.y, "a row of its own");
        assert_eq!(alone.origin.x, full.origin.x);
        let differ = f32::from(alone.size.width) - f32::from(full.size.width);
        assert!(differ.abs() < 0.5, "{alone:?} {full:?}");
    }

    #[gpui::test]
    fn the_clear_button_and_escape_empty_the_field(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-clear", Presentation::Window, cx);
        rig.window.simulate_input("zed");
        assert_eq!(rig.state(), ("zed".into(), 0, vec!["z".into()]));
        rig.click(292.0, logic::SEARCH_HEIGHT / 2.0);
        assert_eq!(rig.state().0, "", "the button");
        assert_eq!(rig.state().2, ALL);
        rig.window.simulate_input("qqqq");
        rig.keys("down enter");
        assert_eq!(rig.state(), ("qqqq".into(), 0, vec![]));
        assert!(rig.launched().is_empty(), "nothing is selected");
        rig.keys("escape");
        assert_eq!(rig.state().0, "", "Escape");
        assert_eq!(rig.state().2, ALL);
    }

    #[gpui::test]
    fn a_long_list_asks_only_for_the_icons_near_the_view(cx: &mut TestAppContext) {
        let apps: Vec<(&str, &str)> = (0..400)
            .map(|n| (&*format!("none.{n}").leak(), &*format!("App {n:03}").leak()))
            .collect();
        let system = FakeSystem::new(&apps);
        let mut rig = Rig::open("launcher-ui-icons", system, Presentation::Popover, cx);
        rig.work();
        let model = rig.model.clone();
        let asked = |rig: &mut Rig| rig.window.read(|cx| model.read(cx).icons.len());
        // At most (400 + 200) / 100 rows and one cut at the edge.
        let first = asked(&mut rig);
        assert!((9..=21).contains(&first), "{first}");
        rig.keys("down down down down down down down down down down down down");
        let scrolled = asked(&mut rig);
        assert!(scrolled > first && scrolled <= 63, "{scrolled}");
    }

    #[gpui::test]
    fn an_app_that_did_not_open_is_kept_until_one_opens(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-failed", Presentation::Popover, cx);
        let model = rig.model.clone();
        rig.system.set(|world| world.refusal = Some("damaged"));
        for number in [1, 2] {
            rig.keys("enter");
            let failed = rig.window.read(|cx| model.read(cx).failed.clone());
            let title = "Mail".to_string();
            assert_eq!(failed, Some(Failure { title, number }));
            rig.advance(OPEN_GUARD);
        }
        rig.system.set(|world| world.refusal = None);
        rig.keys("enter");
        assert_eq!(rig.window.read(|cx| model.read(cx).failed.clone()), None);
    }

    #[gpui::test]
    fn the_tiles_come_with_the_first_scan_or_with_try_again(cx: &mut TestAppContext) {
        let system = FakeSystem::default();
        let mut rig = Rig::open("launcher-ui-retry", system, Presentation::Popover, cx);
        let line = |rig: &mut Rig| {
            rig.window.read(|cx| {
                let view = rig.view.read(cx);
                logic::state_line(&view.snapshot, view.tiles.len())
            })
        };
        assert_eq!(line(&mut rig), Some(StateLine::Looking));
        rig.work();
        assert_eq!(line(&mut rig), Some(StateLine::Failed));
        assert_eq!(rig.system.get(|world| world.scans), 1, "no scan by itself");
        rig.system.set(|world| world.apps = Some(APPS.to_vec()));
        // The button is the lower half of the block under the field.
        let y = logic::SEARCH_HEIGHT + tokens::GAP + 0.7 * tokens::EMPTY_STATE_HEIGHT;
        rig.click(154.0, y);
        assert_eq!(line(&mut rig), None);
        assert_eq!(rig.state().2, ALL);
    }

    #[gpui::test]
    fn a_wider_window_gets_more_columns(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-width", Presentation::Window, cx);
        let view = rig.view.clone();
        let rows = |rig: &mut Rig| rig.window.read(|cx| view.read(cx).rows.len());
        assert_eq!(rows(&mut rig), 3, "a heading and two rows of three");
        rig.window.simulate_resize(size(px(548.0), px(400.0)));
        rig.window.run_until_parked();
        rig.window.update(|window, _| window.refresh());
        rig.window.run_until_parked();
        assert_eq!(rows(&mut rig), 2);
    }
}
