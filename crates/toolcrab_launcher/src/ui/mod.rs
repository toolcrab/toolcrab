//! The "Apps" section (gpui + gpui-component): a search field over a grid of tiles, the same in
//! the popover, the island and the main window. A click on an app's tile opens it through
//! `Launcher`, one on a tile of Toolcrab's own actions runs it through the `UiRegistry`; the keys
//! are optional extras. Only the rows in view are built, and only their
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
    AnyElement, App, ClickEvent, Context, Div, Entity, EntityId, Focusable, FontWeight, Image,
    ImageFormat, KeyBinding, KeyDownEvent, KeyUpEvent, MouseButton, NoAction, ObjectFit, Role,
    SharedString, Subscription, Window, actions, canvas, div, img, px,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, h_flex, v_flex};
use toolcrab_platform::AppId;
use toolcrab_ui::feature::{Action, OnChange, UiRegistry};
use toolcrab_ui::rows::Rows;
use toolcrab_ui::{CloseSection, Lucide, Presentation, Section, host, t, tokens};

use crate::service::SourceId;
use crate::service::launcher::{Launcher, Snapshot};
use crate::service::usage::Usage;
use logic::{Group, Row, StateLine, Step, Tile};

const CONTEXT: &str = "LauncherSection";
const ICON_SIZE: f32 = 40.0;
/// Sharp at 2×.
const ICON_PIXELS: u32 = 80;
const NAME_SIZE: f32 = 12.0;
const NAME_LINE: f32 = 15.0;
/// How long after an open or a run action the section ignores the next one: the second click of a double click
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

/// The actions the section offers now; none without a registry.
fn offered(cx: &App) -> Vec<Action> {
    cx.try_global::<UiRegistry>()
        .map(|uis| uis.actions(crate::ID, cx))
        .unwrap_or_default()
}

/// An app that did not open or an action that failed. `number` tells two failures of one apart.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    source: SourceId,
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
    fn first_height(&self, width: f32, cx: &App) -> f32 {
        let now = self.launcher.unix_now();
        let snapshot = self.launcher.snapshot();
        let tiles = logic::tiles(&snapshot, &offered(cx), &snapshot.usage, "", now);
        logic::section_height(&logic::rows(&tiles, logic::columns(width)))
    }

    /// Opens the app `key`, named `title`, and keeps its failure, if any, for the attention
    /// items; goes on when the section is closed.
    fn open(&mut self, key: &str, title: String, cx: &mut Context<Self>) {
        let opening = self.launcher.open(key);
        cx.spawn(async move |model, cx| {
            // Cancelled: the feature was turned off.
            let Ok(result) = opening.await else { return };
            let _ = model.update(cx, |model, cx| {
                if let Some(failed) = logic::fails(&result) {
                    model.settle(SourceId::Apps, title, failed, cx);
                }
            });
        })
        .detach();
    }

    /// Counts the action `id` when it `succeeded`, else keeps its failure.
    fn ran(&mut self, id: &str, title: String, succeeded: bool, cx: &mut Context<Self>) {
        if succeeded {
            self.launcher.count_action(id);
        }
        self.settle(SourceId::Actions, title, !succeeded, cx);
    }

    /// Keeps the failure of what the user ran last, or forgets the earlier one after a success.
    fn settle(&mut self, source: SourceId, title: String, failed: bool, cx: &mut Context<Self>) {
        self.failures += u64::from(failed);
        let number = self.failures;
        self.failed = failed.then_some(Failure {
            source,
            title,
            number,
        });
        cx.notify();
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
            focus_view.update(cx, |section, cx| section.focus_field(window, cx));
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
    /// What `tiles` was made from, with `actions`.
    snapshot: Arc<Snapshot>,
    actions: Vec<Action>,
    /// The usage the tiles are ordered by, as it was when the section opened or the query last
    /// changed: what the user runs since then moves no tile.
    usage: Usage,
    tiles: Vec<Tile>,
    /// The index of the selected tile; 0 without tiles.
    selected: usize,
    rows: Rows<Row>,
    columns: usize,
    /// The section's width, measured at paint.
    width: Rc<Cell<f32>>,
    /// The state gpui keeps while the section is drawn frame after frame; another one tells
    /// that the section was opened, also by the pointer or by going back to its tab.
    shown: Option<EntityId>,
    /// When the last open or action was accepted (see `OPEN_GUARD`).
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
        let mut subscriptions = vec![
            cx.observe(&model, |this, model, cx| {
                // An icon that came changes no tile.
                let snapshot = model.read(cx).launcher.snapshot();
                if !Arc::ptr_eq(&snapshot, &this.snapshot) {
                    this.follow_list(cx);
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
        let this = cx.weak_entity();
        let on_change: OnChange = Rc::new(move |cx| {
            let _ = this.update(cx, |this, cx| {
                if this.follow_actions(cx) {
                    cx.notify();
                }
            });
        });
        let uis = cx.try_global::<UiRegistry>().cloned().unwrap_or_default();
        for ui in uis.iter() {
            subscriptions.extend(ui.observe_quick(on_change.clone(), cx));
        }
        let width = host::expected_width(cx, presentation, None);
        let mut section = Self {
            model,
            close,
            presentation,
            search,
            placeholder,
            query: String::new(),
            snapshot: Arc::default(),
            actions: offered(cx),
            usage: Usage::default(),
            tiles: Vec::new(),
            selected: 0,
            rows: Rows::new(px(logic::TILE_HEIGHT + logic::TILE_GAP)),
            columns: logic::columns(width),
            width: Rc::new(Cell::new(width)),
            shown: None,
            opened_at: None,
            enter_down_at: None,
            _subscriptions: subscriptions,
        };
        section.sort(cx);
        section
    }

    /// Takes the actions offered now; true when they changed, and the tiles with them.
    fn follow_actions(&mut self, cx: &App) -> bool {
        let actions = offered(cx);
        let changed = actions != self.actions;
        if changed {
            self.actions = actions;
            self.follow_list(cx);
        }
        changed
    }

    /// Makes the tiles again from the launcher's list and the actions, each where it was, and
    /// fits the selection. The first list of apps is ordered anew.
    fn follow_list(&mut self, cx: &App) {
        let snapshot = self.model.read(cx).launcher.snapshot();
        let ended = logic::first_scan_ended(&self.snapshot, &snapshot);
        self.snapshot = snapshot;
        if ended {
            self.usage = self.snapshot.usage.clone();
        }
        let mut tiles = self.fresh_tiles(cx);
        if !ended || !self.query.trim().is_empty() {
            tiles = logic::in_place(&self.tiles, tiles, &self.snapshot, &self.actions);
        }
        self.selected = logic::kept_selection(&self.tiles, self.selected, &tiles);
        self.tiles = tiles;
        self.lay_out();
    }

    /// Orders the tiles anew, by the usage so far, and selects the first.
    fn sort(&mut self, cx: &App) {
        self.snapshot = self.model.read(cx).launcher.snapshot();
        self.usage = self.snapshot.usage.clone();
        self.tiles = self.fresh_tiles(cx);
        self.selected = 0;
        self.lay_out();
        self.rows.to_top();
    }

    fn fresh_tiles(&self, cx: &App) -> Vec<Tile> {
        let now = self.model.read(cx).launcher.unix_now();
        logic::tiles(&self.snapshot, &self.actions, &self.usage, &self.query, now)
    }

    fn lay_out(&mut self) {
        self.rows.sync(logic::rows(&self.tiles, self.columns));
    }

    fn search_for(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self.sort(cx);
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            return;
        }
        // `set_value` emits no change event.
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.search_for(String::new(), cx);
    }

    fn focus_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search.focus_handle(cx).is_focused(window) {
            self.search
                .update(cx, |search, cx| search.focus(window, cx));
        }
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

    /// Opens `tile`'s app or runs its action, unless another was accepted less than `OPEN_GUARD`
    /// ago. The popover or the island closes first, the main window stays; a toggle leaves
    /// everything as it is.
    fn open(&mut self, tile: Tile, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self
            .opened_at
            .is_some_and(|at| now.duration_since(at) < OPEN_GUARD)
        {
            return;
        }
        self.opened_at = Some(now);
        let stays = tile.stays();
        if !stays {
            host::close_before(self.presentation, crate::OPEN, cx);
        }
        match tile.action {
            Some(action) => self.run(action, cx),
            None => self
                .model
                .update(cx, |model, cx| model.open(&tile.key, tile.title, cx)),
        }
        if !stays {
            self.clear(window, cx);
        } else if self.follow_actions(cx) {
            cx.notify();
        }
    }

    /// Runs `action` as the user. Its result goes to the model: the section may be gone by then.
    fn run(&self, action: Action, cx: &mut Context<Self>) {
        let uis = cx.try_global::<UiRegistry>().cloned().unwrap_or_default();
        let model = self.model.clone();
        let (id, title) = (action.id.clone(), action.title.to_string());
        let done = Box::new(move |succeeded, cx: &mut App| {
            model.update(cx, |model, cx| model.ran(&id, title, succeeded, cx));
        });
        uis.run(action, self.presentation, done, cx);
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
        let image = match tile.action {
            Some(_) => None,
            None => self.model.update(cx, |model, cx| model.icon(&tile.key, cx)),
        };
        let title = SharedString::from(tile.title.clone());
        let word = tile.state_word().map(str::to_string);
        let id = format!("launcher-{:?}-{}", tile.group, tile.key);
        let theme = cx.theme();
        let (hover, outline) = (theme.list_hover, theme.foreground);
        let toggle = tile
            .action
            .as_ref()
            .and_then(|action| action.toggle.as_ref());
        let state_color = match toggle {
            Some(toggle) if toggle.on => theme.primary,
            _ => theme.muted_foreground,
        };
        let icon = match image {
            Some(image) => img(image)
                .size(px(ICON_SIZE))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => Icon::from(tile.action.as_ref().map_or(Lucide::AppWindow, |a| a.icon))
                .size(px(ICON_SIZE))
                .flex_none()
                .text_color(state_color)
                .into_any_element(),
        };
        tile_box()
            .debug_selector(|| id.clone())
            .id(SharedString::from(id))
            .role(Role::Button)
            .aria_label(tile.label())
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
                    .child(title.clone())
                    .children(word.map(|word| {
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(state_color)
                            .child(word)
                    })),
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
        let shown = window.use_keyed_state("launcher-shown", cx, |_, _| ());
        if self.shown.replace(shown.entity_id()) != Some(shown.entity_id()) {
            self.model.read(cx).launcher.refresh();
            self.sort(cx);
            // For the island, as below.
            window.request_animation_frame();
        }
        let placeholder = t!("launcher.section.search");
        if placeholder != self.placeholder {
            self.placeholder = placeholder.clone();
            self.search.update(cx, |search, cx| {
                search.set_placeholder(placeholder, window, cx)
            });
        }
        // What no signal tells: a feature turned on or off, or another language, only redraws.
        if self.follow_actions(cx) {
            // The next frame, for the island: it read this section's height before.
            window.request_animation_frame();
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
            // A press anywhere in the section leaves the keyboard with the field; without this
            // the surface around the section, focusable too, takes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus_field(window, cx);
                    window.prevent_default();
                }),
            )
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
        FocusHandle, Global, InputEvent as _, Keystroke, MouseDownEvent, MouseUpEvent, Pixels,
        Point, TestAppContext, VisualTestContext, point, size,
    };
    use gpui_component::Root;
    use serde_json::json;
    use toolcrab_core::Command;
    use toolcrab_ui::feature::{Done, FeatureUi, Run, Toggle};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use crate::service::launcher::FRESH;
    use crate::service::launcher::tests::{ByHand, FakeSystem};

    #[derive(Default)]
    struct PanelsClosed(usize);

    impl Global for PanelsClosed {}

    /// The one feature with actions: those it offers, and what was asked of it.
    #[derive(Default)]
    struct Fake {
        offered: Vec<Action>,
        off: bool,
        refuses: bool,
        ran: Vec<String>,
    }

    impl Global for Fake {}

    struct FakeUi;

    /// How long `fake.late` waits before it runs.
    const LATE: Duration = Duration::from_millis(200);

    impl FeatureUi for FakeUi {
        fn id(&self) -> &'static str {
            "fake"
        }

        fn actions(&self, cx: &App) -> Vec<Action> {
            cx.global::<Fake>().offered.clone()
        }

        fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
            Some(cx.observe_global::<Fake>(move |cx| on_change(cx)))
        }

        fn run_action(&self, command: Command, from: Presentation, done: Done, cx: &mut App) {
            let late = command.name == "fake.late";
            cx.spawn(async move |cx| {
                if late {
                    cx.background_executor().timer(LATE).await;
                }
                cx.update(|cx| {
                    let succeeded = host::dispatch_from(from, command, cx);
                    done(succeeded, cx);
                });
            })
            .detach();
        }
    }

    /// Flips the toggle that ran, as a feature does.
    fn fake_dispatch(command: Command, cx: &mut App) -> bool {
        let fake = cx.global_mut::<Fake>();
        fake.ran.push(command.name.clone());
        if !fake.refuses {
            for action in &mut fake.offered {
                if action.id == command.name {
                    let on = action.toggle.as_ref().map(|toggle| !toggle.on);
                    action.toggle = toggle(on);
                }
            }
        }
        !fake.refuses
    }

    fn toggle(on: Option<bool>) -> Option<Toggle> {
        on.map(|on| Toggle {
            on,
            word: if on { "On" } else { "Off" }.into(),
        })
    }

    fn action(id: &'static str, title: &'static str, on: Option<bool>) -> Action {
        Action {
            id: id.into(),
            title: title.into(),
            icon: Lucide::Play,
            toggle: toggle(on),
            run: Run::Command(Command::new(id, json!({}))),
        }
    }

    /// The section as a surface shows it: in a window's `Root`, under an element that takes the
    /// focus of a press nobody else took.
    struct Surface {
        focus: FocusHandle,
        section: Entity<LauncherSection>,
        /// False while it shows another section.
        shown: bool,
    }

    impl Render for Surface {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .track_focus(&self.focus)
                .children(self.shown.then(|| self.section.clone()))
        }
    }

    struct Rig {
        system: FakeSystem,
        service: ByHand,
        model: Entity<LauncherModel>,
        view: Entity<LauncherSection>,
        surface: Entity<Surface>,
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
                cx.set_global(Fake::default());
                cx.set_global(UiRegistry(vec![Rc::new(FakeUi)]));
                cx.set_global(Host {
                    leaves_panels: |name| name == crate::OPEN,
                    close_panels: |cx| cx.global_mut::<PanelsClosed>().0 += 1,
                    dispatch: fake_dispatch,
                    is_running: |cx, _| !cx.global::<Fake>().off,
                    show_tool: |id, cx| cx.global_mut::<Fake>().ran.push(id.into()),
                    expected_width: |_, _| 308.0,
                    ..quiet_host()
                });
                LauncherModel::new(service.launcher.clone(), cx)
            });
            let shown = model.clone();
            let mut shown_in = None;
            let handle = cx.open_window(size(px(308.0), px(400.0)), |window, cx| {
                let section = cx.new(|cx| {
                    LauncherSection::new(shown, Rc::new(|_, _| {}), presentation, window, cx)
                });
                let surface = cx.new(|cx| Surface {
                    focus: cx.focus_handle(),
                    section,
                    shown: true,
                });
                shown_in = Some(surface.clone());
                Root::new(surface, window, cx)
            });
            let surface = shown_in.unwrap();
            let view = cx.read(|cx| surface.read(cx).section.clone());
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
                surface,
                window,
            }
        }

        /// Shows another section of the same surface, then this one again.
        fn reopen(&mut self) {
            for shown in [false, true] {
                self.surface.update(&mut self.window, |surface, cx| {
                    surface.shown = shown;
                    cx.notify();
                });
                self.window.run_until_parked();
            }
            self.window.update(|window, cx| {
                self.view
                    .update(cx, |view, cx| view.focus_field(window, cx))
            });
            self.work();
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

        /// Changes the fake feature, which tells of it.
        fn fake(&mut self, change: impl FnOnce(&mut Fake)) {
            self.window
                .update(|_, cx| cx.update_global(|fake: &mut Fake, _| change(fake)));
            self.work();
        }

        fn ran(&mut self) -> Vec<String> {
            self.window.read(|cx| cx.global::<Fake>().ran.clone())
        }

        fn failed(&mut self) -> Option<Failure> {
            self.window.read(|cx| self.model.read(cx).failed.clone())
        }

        fn used(&self, key: &str) -> u32 {
            let usage = &self.service.launcher.snapshot().usage;
            usage.get(key).map_or(0, |used| used.count)
        }

        /// The state word of the tile at `index`.
        fn word(&mut self, index: usize) -> Option<String> {
            self.window.read(|cx| {
                let tile = &self.view.read(cx).tiles[index];
                tile.state_word().map(str::to_string)
            })
        }

        fn launched(&self) -> Vec<String> {
            self.system.get(|world| world.launched.clone())
        }

        fn panels_closed(&mut self) -> usize {
            self.window.read(|cx| cx.global::<PanelsClosed>().0)
        }

        fn field_focused(&mut self) -> bool {
            self.window.update(|window, cx| {
                let field = self.view.read(cx).search.focus_handle(cx);
                field.is_focused(window)
            })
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
        assert_eq!(rig.state(), ("".into(), 0, ALL.map(String::from).to_vec()));
        rig.reopen();
        let keys = rig.state().2;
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
    fn the_field_keeps_the_keyboard_after_any_click_in_the_section(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-focus", Presentation::Window, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.awake", "Mail awake", Some(false))]);
        rig.window.simulate_input("mail");
        let (app, toggle) = (first_row(0, 0), first_row(1, 0));
        rig.click(toggle.0, toggle.1);
        assert_eq!(rig.ran(), ["fake.awake"]);
        assert!(rig.field_focused(), "a toggle");
        rig.click_number(2, toggle.0, toggle.1);
        assert!(rig.field_focused(), "a click that does nothing");
        rig.click(300.0, 390.0);
        assert!(rig.field_focused(), "an empty place");
        rig.window.simulate_input("l");
        assert_eq!(rig.state().0, "maill", "typed after the clicks");
        rig.keys("backspace");
        rig.advance(OPEN_GUARD);
        rig.click(app.0, app.1);
        assert_eq!(rig.launched(), ["org.a.mail"]);
        assert!(rig.field_focused(), "an app");
        rig.window.simulate_input("zed");
        assert_eq!(rig.state().0, "zed");
        // The focus left the section, as when the island opened by the pointer.
        rig.window.update(|window, cx| window.blur(cx));
        assert!(!rig.field_focused());
        rig.click(toggle.0, toggle.1);
        assert!(rig.field_focused());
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
                view.update(cx, |view, cx| view.follow_list(cx));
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
        rig.system.set(|world| world.refusal = Some("damaged"));
        for number in [1, 2] {
            rig.keys("enter");
            let failure = Failure {
                source: SourceId::Apps,
                title: "Mail".into(),
                number,
            };
            assert_eq!(rig.failed(), Some(failure));
            rig.advance(OPEN_GUARD);
        }
        rig.system.set(|world| world.refusal = None);
        rig.keys("enter");
        assert_eq!(rig.failed(), None);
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

    #[gpui::test]
    fn an_action_runs_closes_the_panel_and_is_counted_but_never_launched(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-action", Presentation::Popover, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.go", "Pick a colour", None),
                Action {
                    run: Run::ShowTool("timer"),
                    ..action("section.timer", "Timer", None)
                },
            ];
        });
        assert_eq!(rig.state().2, ALL, "an unused action is found by typing");
        rig.window.simulate_input("pick");
        assert_eq!(rig.state().2, ["action:fake.go"]);
        rig.keys("enter");
        assert_eq!(rig.ran(), ["fake.go"]);
        assert_eq!(rig.panels_closed(), 1);
        assert_eq!(rig.used("action:fake.go"), 1);
        assert_eq!(rig.state().0, "");
        rig.reopen();
        let keys = rig.state().2;
        assert_eq!(keys[0], "action:fake.go", "the most used one");
        assert_eq!(keys[1..], ALL, "all apps holds none");
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("timer");
        let (x, y) = first_row(0, 0);
        rig.click(x, y);
        assert_eq!(rig.ran(), ["fake.go", "timer"], "its section");
        assert_eq!(
            (rig.panels_closed(), rig.used("action:section.timer")),
            (2, 1)
        );
        assert!(rig.launched().is_empty());
        let icons = rig.window.read(|cx| rig.model.read(cx).icons.len());
        assert_eq!(icons, 4, "no app is asked for an action's icon");
    }

    #[gpui::test]
    fn an_app_and_an_action_of_one_title_each_open_their_own(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-same-title", Presentation::Window, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.mail", "Mail", None)]);
        rig.window.simulate_input("mail");
        assert_eq!(rig.state().2, ["action:fake.mail", "org.a.mail"]);
        let (x, y) = first_row(1, 0);
        rig.click(x, y);
        assert_eq!((rig.launched().len(), rig.ran().len()), (1, 0));
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("mail");
        assert_eq!(
            rig.state().2,
            ["org.a.mail", "action:fake.mail"],
            "by usage"
        );
        rig.click(x, y);
        assert_eq!((rig.launched().len(), rig.ran().len()), (1, 1));
        assert_eq!(
            (rig.used("org.a.mail"), rig.used("action:fake.mail")),
            (1, 1)
        );
    }

    #[gpui::test]
    fn a_toggle_keeps_the_panel_and_the_text_and_shows_its_new_state(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-toggle", Presentation::Popover, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.awake", "Keep awake", Some(false))]);
        rig.window.simulate_input("awake");
        assert_eq!(rig.word(0).as_deref(), Some("Off"));
        let tile = "launcher-Matches-action:fake.awake";
        let height = rig.window.debug_bounds(tile).expect("drawn").size.height;
        assert_eq!(height, px(logic::TILE_HEIGHT));
        rig.keys("enter");
        assert_eq!(rig.word(0).as_deref(), Some("On"));
        assert_eq!((rig.state().0.as_str(), rig.panels_closed()), ("awake", 0));
        assert_eq!(rig.used("action:fake.awake"), 1);
        rig.fake(|fake| fake.offered[0].toggle = toggle(Some(false)));
        assert_eq!(rig.word(0).as_deref(), Some("Off"), "changed elsewhere");
    }

    #[gpui::test]
    fn what_ran_keeps_its_place_until_the_query_changes_or_the_section_opens(
        cx: &mut TestAppContext,
    ) {
        let mut rig = Rig::ready("launcher-ui-in-place", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.all", "Mute all", Some(false)),
                action("fake.mic", "Mute mic", Some(false)),
                action("fake.zoom", "Mute zoom", Some(false)),
            ];
        });
        let before = ["action:fake.all", "action:fake.mic", "action:fake.zoom"];
        let after = ["action:fake.zoom", "action:fake.all", "action:fake.mic"];
        rig.window.simulate_input("mute");
        assert_eq!(rig.state().2, before);
        let (x, y) = first_row(2, 0);
        for on in ["On", "Off"] {
            rig.click(x, y);
            assert_eq!(rig.state().2, before);
            assert_eq!(rig.word(2).as_deref(), Some(on));
            rig.advance(OPEN_GUARD);
        }
        assert_eq!(rig.used("action:fake.zoom"), 2);
        rig.fake(|fake| drop(fake.offered.remove(0)));
        assert_eq!(rig.state().2, before[1..], "one of them went");
        rig.fake(|fake| {
            fake.offered
                .insert(0, action("fake.all", "Mute all", Some(false)))
        });
        assert_eq!(rig.state().2, before, "and came back");
        rig.keys("backspace");
        assert_eq!(
            rig.state(),
            ("mut".into(), 0, after.map(String::from).to_vec())
        );
        rig.click(first_row(1, 0).0, y);
        rig.advance(OPEN_GUARD);
        rig.click(first_row(1, 0).0, y);
        rig.advance(OPEN_GUARD);
        rig.click(first_row(1, 0).0, y);
        assert_eq!(rig.used("action:fake.all"), 3);
        assert_eq!(rig.state().2, after);
        rig.reopen();
        assert_eq!(rig.state().0, "mut", "the text stays");
        assert_eq!(rig.state().2, [before[0], before[2], before[1]]);
    }

    #[gpui::test]
    fn the_most_used_keep_their_places_while_the_field_is_empty(cx: &mut TestAppContext) {
        let mut rig = Rig::open(
            "launcher-ui-most-used",
            FakeSystem::new(&APPS),
            Presentation::Window,
            cx,
        );
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.a", "Awake", Some(false)),
                action("fake.b", "Bright", Some(false)),
            ];
        });
        for id in ["fake.a", "fake.a", "fake.b"] {
            rig.service.launcher.count_action(id);
        }
        rig.work();
        rig.reopen();
        let most_used = ["action:fake.a", "action:fake.b"];
        assert_eq!(rig.state().2[..2], most_used);
        let (x, y) = first_row(1, 1);
        for _ in 0..3 {
            rig.click(x, y);
            rig.advance(OPEN_GUARD);
            assert_eq!(rig.state().2[..2], most_used);
        }
        // An app under the most used ones: it joins them at the next opening only.
        rig.click(
            x,
            y + logic::TILE_HEIGHT + logic::TILE_GAP + logic::HEADING_HEIGHT,
        );
        assert_eq!(rig.launched(), ["com.siri.one"]);
        assert_eq!(rig.state().2[..2], most_used);
        assert_eq!(rig.state().2[2..], ALL);
        rig.reopen();
        let keys = rig.state().2;
        assert_eq!(
            keys[..3],
            ["action:fake.b", "action:fake.a", "com.siri.one"]
        );
        assert_eq!(keys[3..], ALL);
    }

    #[gpui::test]
    fn a_double_click_and_a_held_enter_toggle_once(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-toggle-once", Presentation::Window, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.awake", "Keep awake", Some(false))]);
        rig.window.simulate_input("awake");
        let (x, y) = first_row(0, 0);
        rig.click_number(1, x, y);
        rig.click_number(2, x, y);
        rig.click_number(1, x, y);
        assert_eq!(rig.ran().len(), 1, "guarded");
        assert_eq!(
            rig.used("action:fake.awake"),
            1,
            "a dropped click counts none"
        );
        rig.advance(OPEN_GUARD);
        rig.click_number(2, x, y);
        assert_eq!(rig.ran().len(), 1, "a slow double click");
        rig.enter_down(false);
        assert_eq!(rig.ran().len(), 2);
        for _ in 0..3 {
            rig.advance(OPEN_GUARD);
            rig.enter_down(true);
        }
        assert_eq!(rig.ran().len(), 2, "held");
        assert_eq!(rig.word(0).as_deref(), Some("Off"), "on and off again");
    }

    #[gpui::test]
    fn a_failed_action_is_told_and_not_counted(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-action-failed", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![action("fake.go", "Go", None)];
            fake.refuses = true;
        });
        rig.window.simulate_input("go");
        rig.keys("enter");
        let failure = Failure {
            source: SourceId::Actions,
            title: "Go".into(),
            number: 1,
        };
        assert_eq!(rig.failed(), Some(failure));
        assert_eq!(rig.used("action:fake.go"), 0);
        rig.fake(|fake| fake.refuses = false);
        rig.advance(OPEN_GUARD);
        rig.window.simulate_input("go");
        rig.keys("enter");
        assert_eq!((rig.failed(), rig.used("action:fake.go")), (None, 1));
    }

    #[gpui::test]
    fn an_action_that_waits_for_the_panels_is_counted_when_it_ran(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-action-late", Presentation::Popover, cx);
        rig.fake(|fake| fake.offered = vec![action("fake.late", "Late", None)]);
        rig.window.simulate_input("late");
        rig.keys("enter");
        assert_eq!(rig.panels_closed(), 1);
        assert_eq!((rig.ran().len(), rig.used("action:fake.late")), (0, 0));
        rig.advance(LATE);
        rig.window.run_until_parked();
        rig.work();
        assert_eq!((rig.ran().len(), rig.used("action:fake.late")), (1, 1));
    }

    #[gpui::test]
    fn the_tiles_of_a_feature_turned_off_go_and_the_selection_stays_valid(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-feature-off", Presentation::Window, cx);
        rig.fake(|fake| {
            fake.offered = vec![
                action("fake.one", "Mail one", None),
                action("fake.two", "Mail two", None),
            ];
        });
        rig.window.simulate_input("mail");
        rig.keys("right right");
        assert_eq!(rig.state().1, 2);
        assert_eq!(rig.state().2[2], "action:fake.two");
        rig.fake(|fake| fake.off = true);
        assert_eq!(rig.state(), ("mail".into(), 0, vec!["org.a.mail".into()]));

        rig.fake(|fake| fake.off = false);
        rig.keys("escape");
        rig.window.simulate_input("two");
        assert_eq!(rig.state().2, ["action:fake.two"]);
        // As the app does after a module was turned off: a redraw, no signal of the feature.
        rig.window.update(|window, cx| {
            cx.update_global(|fake: &mut Fake, _| fake.off = true);
            window.refresh();
        });
        rig.work();
        assert_eq!(rig.state(), ("two".into(), 0, vec![]));
        rig.keys("enter");
        assert!(rig.ran().is_empty() && rig.launched().is_empty());
    }

    #[gpui::test]
    fn an_action_only_the_usage_knows_is_never_shown_nor_run(cx: &mut TestAppContext) {
        let mut rig = Rig::ready("launcher-ui-usage-only", Presentation::Window, cx);
        for id in ["fake.gone", "com.apple.Safari"] {
            rig.service.launcher.count_action(id);
        }
        rig.work();
        assert_eq!(rig.used("action:fake.gone"), 1);
        assert_eq!(rig.state().2, ALL);
        rig.window.simulate_input("gone");
        rig.keys("enter");
        assert!(rig.state().2.is_empty());
        assert!(rig.ran().is_empty() && rig.launched().is_empty());
    }

    #[gpui::test]
    fn actions_are_found_while_the_apps_are_listed_and_after_that_failed(cx: &mut TestAppContext) {
        let system = FakeSystem::default();
        let mut rig = Rig::open("launcher-ui-no-apps", system, Presentation::Window, cx);
        rig.window.update(|_, cx| {
            cx.update_global(|fake: &mut Fake, _| {
                fake.offered = vec![action("fake.awake", "Keep awake", Some(false))];
            })
        });
        rig.window.run_until_parked();
        rig.window.simulate_input("awake");
        assert!(rig.service.launcher.snapshot().loading);
        assert_eq!(rig.state().2, ["action:fake.awake"]);
        rig.keys("enter");
        assert!(!rig.service.launcher.snapshot().loading, "it failed");
        assert_eq!(rig.ran(), ["fake.awake"]);
        assert_eq!(rig.state().2, ["action:fake.awake"]);
        rig.keys("escape");
        assert!(rig.state().2.is_empty(), "Try again shows");
    }
}
