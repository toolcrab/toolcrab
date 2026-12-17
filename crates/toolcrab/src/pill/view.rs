//! The pill's window: one row in a `PopupWindow` that never takes the focus, in the theme's
//! popover colours: the buttons (`act::buttons`), Copy and Paste as icon-only squares first, a
//! divider wherever their service changes; after a divider a mark and an icon-only toggle
//! per quick action that can run (`act::toggles`); after another divider an icon-only Close.
//! Its size is laid out from the titles' widths in the current language before the frame is
//! placed (`WindowSink::size`). A ring around Close shows the time the pill still has. Every
//! button has a tooltip; the window is no larger than the pill, so each shows in a window of its
//! own beside it (`PopupTips`).

use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, App, Context, ElementId, Entity, Hsla, SharedString, Window, canvas,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::plot::shape::{Arc, ArcData};
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex};
use toolcrab_clipboard::QuickAction;
use toolcrab_core::selection::{Inbox, PressEngine};
use toolcrab_ui::feature::registered_actions;
use toolcrab_ui::panel::PopupWindow;
use toolcrab_ui::popup_tip::{PopupTips, Tip};
use toolcrab_ui::{Lucide, i18n, key, tooltip};

use toolcrab_platform::Editability;

use super::act::{self, Clicks, OpenBoard, PasteInto, PillButton};
use super::close::TIMEOUT;
use super::{
    Closed, Countdown, Events, PillShape, PillSink, PillSource, Shown, log_closed, log_shown,
    settings,
};

/// The measures of one pill size, in points.
pub struct Metrics {
    /// A button's height.
    pub button: f64,
    /// A button's padding left and right of its content.
    pub pad: f64,
    pub icon: f64,
    /// Between a button's icon and its title.
    pub icon_gap: f64,
    /// The titles' font size.
    pub text: f64,
    /// Between the buttons, and between them and the border.
    pub gap: f64,
    /// The pill's corner radius.
    pub radius: f64,
    /// The outer diameter of the ring around Close's icon.
    pub ring: f64,
    /// The width of that ring's line.
    pub ring_width: f64,
}

/// The compact pill.
pub const COMPACT: Metrics = Metrics {
    button: 28.0,
    pad: 8.0,
    icon: 14.0,
    icon_gap: 4.0,
    text: 13.0,
    gap: 3.0,
    radius: 10.0,
    ring: 22.0,
    ring_width: 1.5,
};

/// The large pill: about one and a half times `COMPACT`, its titles a little smaller than that.
pub const LARGE: Metrics = Metrics {
    button: 44.0,
    pad: 12.0,
    icon: 20.0,
    icon_gap: 6.0,
    text: 17.0,
    gap: 4.0,
    radius: 14.0,
    ring: 34.0,
    ring_width: 2.0,
};

/// The pill's border, each side.
const BORDER: f64 = 1.0;
/// The width of the lines between the buttons' services, the toggles and Close.
const DIVIDER: f64 = 1.0;
/// The id of the Close button.
const CLOSE: &str = "pill.close";
/// How often a running ring is drawn anew, per second.
const RING_FPS: f32 = 20.0;

/// A button as laid out: its title in the language shown (drawn beside the icon of an action,
/// the accessibility label of an icon-only square) and its width.
#[derive(Clone)]
pub struct Laid {
    pub button: PillButton,
    pub title: SharedString,
    pub width: f64,
}

/// A quick action's toggle: a square of the button height.
#[derive(Clone)]
pub struct Toggle {
    pub action: QuickAction,
    /// What a click does, for its tooltip and its accessibility label.
    pub label: SharedString,
}

/// One element of the pill's row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// The button at this index of `Layout::buttons`.
    Button(usize),
    /// A divider before the element drawn as `pill-<id>`; itself drawn as `pill-divider-<id>`.
    Divider(&'static str),
    /// The quick actions' mark, before the toggles.
    Mark,
    /// The toggle at this index of `Layout::toggles`.
    Toggle(usize),
    Close,
}

/// The pill's buttons, toggles and Close as laid out in `metrics`, and the pill's size and lead
/// for them.
pub struct Layout {
    pub buttons: Vec<Laid>,
    pub toggles: Vec<Toggle>,
    /// The row, left to right.
    pub parts: Vec<Part>,
    /// Close's accessibility label and tooltip.
    pub close: SharedString,
    /// The tooltips: one per button, then per toggle, then Close's.
    pub tips: Vec<Tip>,
    pub metrics: &'static Metrics,
    pub size: (f64, f64),
    /// From the pill's left edge to the centre of its first button (of its middle without one).
    pub lead: f64,
}

/// Lays `buttons` out with their titles in `locale`: Copy and Paste as squares of the button
/// height, each action as wide as its icon and its title measured in the theme's font, so no
/// title is cut, with a divider between two neighbours of different services; then, with any
/// `toggles`, a divider, the mark and a square per toggle; then a divider and a square Close.
pub fn layout(
    buttons: Vec<PillButton>,
    toggles: Vec<QuickAction>,
    locale: &str,
    metrics: &'static Metrics,
    cx: &App,
) -> Layout {
    let laid: Vec<Laid> = buttons
        .into_iter()
        .map(|button| {
            let title = i18n::text_in(locale, button.title_key(), &[]);
            let width = if squared(&button) {
                metrics.button
            } else {
                // A point more than measured: a fraction short would cut the title.
                2.0 * metrics.pad
                    + metrics.icon
                    + metrics.icon_gap
                    + title_width(&title, metrics, cx)
                    + 1.0
            };
            Laid {
                button,
                title: title.into(),
                width,
            }
        })
        .collect();
    let toggles: Vec<Toggle> = toggles
        .into_iter()
        .map(|action| {
            let name = i18n::text_in(locale, action.label_key(), &[]);
            let label = i18n::text_in(locale, key!("pill.quick_action"), &[("action", &name)]);
            Toggle {
                action,
                label: label.into(),
            }
        })
        .collect();
    let mut parts: Vec<Part> = laid
        .iter()
        .enumerate()
        .flat_map(|(at, this)| {
            let apart = at > 0 && group(&laid[at - 1].button) != group(&this.button);
            apart
                .then_some(Part::Divider(this.button.id()))
                .into_iter()
                .chain([Part::Button(at)])
        })
        .collect();
    if !toggles.is_empty() {
        parts.extend([Part::Divider("mark"), Part::Mark]);
        parts.extend((0..toggles.len()).map(Part::Toggle));
    }
    parts.extend([Part::Divider(CLOSE), Part::Close]);
    let widths: Vec<f64> = parts
        .iter()
        .map(|part| match part {
            Part::Button(at) => laid[*at].width,
            Part::Divider(_) => DIVIDER,
            Part::Mark => metrics.icon,
            Part::Toggle(_) | Part::Close => metrics.button,
        })
        .collect();
    let gaps = (widths.len() + 1) as f64 * metrics.gap;
    let width = widths.iter().sum::<f64>() + gaps + 2.0 * BORDER;
    let spans: Vec<(f64, f64)> = widths
        .iter()
        .scan(BORDER + metrics.gap, |left, &width| {
            let span = (*left, width);
            *left += width + metrics.gap;
            Some(span)
        })
        .collect();
    let width = width.ceil();
    let lead = parts
        .iter()
        .zip(&spans)
        .find(|(part, _)| matches!(part, Part::Button(_)))
        .map_or(width / 2.0, |(_, (left, wide))| left + wide / 2.0);
    let height = metrics.button + 2.0 * metrics.gap + 2.0 * BORDER;
    let close: SharedString = i18n::text_in(locale, key!("menus.window.close"), &[]).into();
    let tips = parts
        .iter()
        .zip(spans)
        .filter_map(|(part, span)| {
            let (id, hint) = match part {
                Part::Button(at) => {
                    let button = &laid[*at].button;
                    let hint = i18n::text_in(locale, button.hint_key(), &[]);
                    (button.id().to_owned(), hint)
                }
                Part::Toggle(at) => {
                    let toggle = &toggles[*at];
                    (toggle_id(toggle.action), toggle.label.to_string())
                }
                Part::Close => (CLOSE.to_owned(), close.to_string()),
                Part::Divider(_) | Part::Mark => return None,
            };
            Some(Tip {
                id: id.into(),
                text: tooltip::text(hint),
                span,
                extent: None,
            })
        })
        .collect();
    Layout {
        buttons: laid,
        toggles,
        parts,
        close,
        tips,
        metrics,
        size: (width, height),
        lead,
    }
}

/// Whether `button` is drawn as an icon-only square: Copy and Paste.
fn squared(button: &PillButton) -> bool {
    !matches!(button, PillButton::Action(_))
}

/// The service `button` belongs to: its id before the first `.`.
fn group(button: &PillButton) -> &'static str {
    let id = button.id();
    id.split_once('.').map_or(id, |(group, _)| group)
}

/// The id of the toggle of `action`.
fn toggle_id(action: QuickAction) -> String {
    format!("pill.quick.{}", action.as_config())
}

/// The width of `title` in the theme's font at the titles' size, rounded up: the sum of each
/// char shaped alone, which kerning only narrows.
fn title_width(title: &str, metrics: &Metrics, cx: &App) -> f64 {
    toolcrab_ui::text_width(title, px(metrics.text as f32), cx).ceil()
}

/// The pill's view: its row as laid out. No `Debug`: its clicks hold the selected text.
pub struct PillView {
    buttons: Vec<Laid>,
    toggles: Vec<Toggle>,
    parts: Vec<Part>,
    close: SharedString,
    metrics: &'static Metrics,
    clicks: Rc<Clicks>,
    tips: Vec<Tip>,
    /// Shows the tooltips beside the pill.
    popup_tips: PopupTips,
    /// The time the pill has, drawn as the ring around Close; full and standing until told.
    countdown: Countdown,
    /// Counts the countdowns told, so each runs its own animation.
    turn: u64,
    /// The system asks for reduced motion: the ring stands full.
    still: bool,
    #[cfg(test)]
    renders: usize,
}

impl PillView {
    pub fn new(layout: Layout, clicks: Clicks) -> Self {
        Self {
            buttons: layout.buttons,
            toggles: layout.toggles,
            parts: layout.parts,
            close: layout.close,
            metrics: layout.metrics,
            clicks: Rc::new(clicks),
            tips: layout.tips,
            popup_tips: PopupTips::default(),
            countdown: Countdown {
                left: TIMEOUT,
                running: None,
            },
            turn: 0,
            still: false,
            #[cfg(test)]
            renders: 0,
        }
    }

    /// Draws the ring for `countdown` from now on; nothing changes while the ring stands full
    /// for reduced motion.
    pub fn set_countdown(&mut self, countdown: Countdown, cx: &mut Context<Self>) {
        if self.still || countdown == self.countdown {
            return;
        }
        self.countdown = countdown;
        self.turn += 1;
        cx.notify();
    }
}

/// How the ring shows a countdown.
#[derive(Debug, Clone, Copy, PartialEq)]
enum RingMotion {
    /// Standing at this part of `TIMEOUT`.
    Still(f32),
    /// Running down from `left` at `since`.
    Running { since: Instant, left: Duration },
}

/// The ring's motion for `countdown`: full and standing with reduced motion (`still`),
/// standing while the countdown stands, else running.
fn ring_motion(countdown: Countdown, still: bool) -> RingMotion {
    match countdown.running {
        _ if still => RingMotion::Still(1.0),
        Some(since) => RingMotion::Running {
            since,
            left: countdown.left,
        },
        None => RingMotion::Still(countdown.fraction(Instant::now())),
    }
}

/// A ring of `width` filling its bounds: a faint track and, clockwise from the top, the part
/// `fraction` in `color`.
fn ring(fraction: f32, width: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let outer = f32::from(bounds.size.width.min(bounds.size.height)) / 2.0;
            let arc = Arc::new().inner_radius(outer - width).outer_radius(outer);
            let full = ArcData::new(&(), 0, 1.0, 0.0, TAU);
            arc.paint(&full, color.opacity(0.2), &bounds, window);
            if fraction > 0.0 {
                let left = ArcData::new(&(), 1, fraction, 0.0, fraction * TAU);
                arc.paint(&left, color, &bounds, window);
            }
        },
    )
    .size_full()
}

/// An icon-only square button of `metrics`, labelled; its tooltip is the pill's (`tipped`).
fn square(id: String, icon: Lucide, label: &SharedString, metrics: &Metrics) -> Button {
    Button::new(SharedString::from(id))
        .ghost()
        .small()
        .w(px(metrics.button as f32))
        .h(px(metrics.button as f32))
        .p_0()
        .accessibility_label(label.clone())
        .child(Icon::from(icon).size(px(metrics.icon as f32)).flex_none())
}

/// The holder of the element `tip` is for, drawn as `pill-<id>`, telling `tips` when the pointer
/// comes over it or leaves it.
fn tipped(tip: &Tip, tips: &PopupTips) -> gpui::Stateful<gpui::Div> {
    let (tip, tips) = (tip.clone(), tips.clone());
    let selector = format!("pill-{}", tip.id);
    div()
        .id(SharedString::from(selector.clone()))
        .flex_none()
        .debug_selector(move || selector)
        .on_hover(move |over, _, cx| tips.hover(tip.clone(), *over, cx))
}

/// The thin line between the groups of the row, before the element drawn as `pill-<before>`.
fn divider(before: &str, metrics: &Metrics, cx: &App) -> gpui::Div {
    let selector = format!("pill-divider-{before}");
    div()
        .flex_none()
        .debug_selector(move || selector)
        .w(px(DIVIDER as f32))
        .h(px(metrics.icon as f32))
        .bg(cx.theme().border)
}

impl Render for PillView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let metrics = self.metrics;
        let theme = cx.theme();
        let tip = |at: usize| tipped(&self.tips[at], &self.popup_tips);
        let active = (!self.toggles.is_empty()).then(|| act::quick_action(cx));
        let parts = self.parts.iter().map(|part| match *part {
            Part::Button(at) if squared(&self.buttons[at].button) => {
                let laid = &self.buttons[at];
                let (clicks, button) = (self.clicks.clone(), laid.button.clone());
                tip(at)
                    .child(
                        square(button.id().into(), button.icon(), &laid.title, metrics)
                            .disabled(!button.enabled())
                            .on_click(move |_, _, cx| clicks.click(&button, cx)),
                    )
                    .into_any_element()
            }
            Part::Button(at) => {
                let laid = &self.buttons[at];
                let (clicks, button) = (self.clicks.clone(), laid.button.clone());
                let selector = format!("pill-title-{}", button.id());
                let content = h_flex()
                    .gap(px(metrics.icon_gap as f32))
                    .child(
                        Icon::from(laid.button.icon())
                            .size(px(metrics.icon as f32))
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(move || selector)
                            .whitespace_nowrap()
                            .text_size(px(metrics.text as f32))
                            .child(laid.title.clone()),
                    );
                tip(at)
                    .child(
                        Button::new(laid.button.id())
                            .ghost()
                            .small()
                            .h(px(metrics.button as f32))
                            .w(px(laid.width as f32))
                            .px(px(metrics.pad as f32))
                            .accessibility_label(laid.title.clone())
                            .child(content)
                            .on_click(move |_, _, cx| clicks.click(&button, cx)),
                    )
                    .into_any_element()
            }
            Part::Divider(before) => divider(before, metrics, cx).into_any_element(),
            Part::Mark => div()
                .flex_none()
                .debug_selector(|| "pill-mark".into())
                .text_color(theme.muted_foreground)
                .child(Icon::from(Lucide::Zap).size(px(metrics.icon as f32)))
                .into_any_element(),
            Part::Toggle(at) => {
                let toggle = &self.toggles[at];
                let (clicks, action) = (self.clicks.clone(), toggle.action);
                tip(self.buttons.len() + at)
                    .child(
                        square(toggle_id(action), action.icon(), &toggle.label, metrics)
                            .selected(active == Some(action))
                            .on_click(move |_, _, cx| clicks.toggle(action, cx)),
                    )
                    .into_any_element()
            }
            Part::Close => {
                let clicks = self.clicks.clone();
                let (color, width) = (theme.muted_foreground, metrics.ring_width as f32);
                let inset = px(((metrics.button - metrics.ring) / 2.0) as f32);
                let holder = div()
                    .absolute()
                    .top(inset)
                    .left(inset)
                    .size(px(metrics.ring as f32))
                    .debug_selector(|| "pill-ring".into());
                let ring = match ring_motion(self.countdown, self.still) {
                    RingMotion::Still(fraction) => holder
                        .child(ring(fraction, width, color))
                        .into_any_element(),
                    RingMotion::Running { since, left } => holder
                        .with_animation(
                            ElementId::NamedInteger("pill-ring".into(), self.turn),
                            Animation::new(left).with_max_fps(RING_FPS),
                            move |holder, delta| {
                                let countdown = Countdown {
                                    left,
                                    running: Some(since),
                                };
                                let fraction = countdown.fraction(since + left.mul_f32(delta));
                                holder.child(ring(fraction, width, color))
                            },
                        )
                        .into_any_element(),
                };
                tip(self.tips.len() - 1)
                    .relative()
                    .child(
                        square(CLOSE.into(), Lucide::X, &self.close, metrics)
                            .on_click(move |_, _, _| clicks.dismiss()),
                    )
                    .child(ring)
                    .into_any_element()
            }
        });
        toolcrab_ui::popup_surface(
            h_flex()
                .size_full()
                .p(px(metrics.gap as f32))
                .gap(px(metrics.gap as f32)),
            px(metrics.radius as f32),
            cx,
        )
        .children(parts)
    }
}

/// The pill in its window.
pub struct WindowSink {
    popup: PopupWindow,
    /// The tooltips of the pill shown.
    tips: PopupTips,
    board: OpenBoard,
    /// What the last `shape` laid out, for the `show` that follows it.
    laid: Option<Layout>,
    /// The view of the pill shown, told its countdown.
    view: Option<Entity<PillView>>,
    /// Whether the system asks for reduced motion now.
    reduce_motion: fn() -> bool,
    /// Whether Paste is enabled now at a place of this editability (`paste::pastes`, toolcrab_ui).
    pastes: fn(Editability) -> bool,
    paste: PasteInto,
}

impl WindowSink {
    pub fn new(board: OpenBoard) -> Self {
        Self {
            popup: PopupWindow::default(),
            tips: PopupTips::default(),
            board,
            laid: None,
            view: None,
            reduce_motion: toolcrab_platform::reduce_motion,
            pastes: toolcrab_ui::paste::system_pastes,
            paste: act::system_paste(),
        }
    }

    /// The layout of the pill now for a selection where it is `editability`: its buttons and
    /// toggles, in the current language and the size set.
    fn layout_now(&self, editability: Editability, cx: &App) -> Layout {
        let paste = (self.pastes)(editability);
        let buttons = act::buttons(registered_actions(cx), paste, cx);
        let metrics = settings::read(cx).button_size.metrics();
        layout(buttons, act::toggles(cx), &i18n::locale(), metrics, cx)
    }

    /// The view `shown` gets; `engine` and `inbox` fetch the text of an offered Copy.
    pub fn view(
        &mut self,
        shown: &Shown,
        engine: &PressEngine,
        inbox: &Inbox,
        events: &Events,
        cx: &App,
    ) -> PillView {
        let layout = match self.laid.take() {
            Some(layout) => layout,
            None => self.layout_now(shown.origin.editability, cx),
        };
        let clicks = Clicks {
            gestures: shown.gestures,
            origin: shown.origin.clone(),
            source: shown.source.clone(),
            inbox: inbox.clone(),
            events: events.clone(),
            board: self.board.clone(),
            engine: engine.clone(),
            paste: self.paste.clone(),
            acted: Cell::new(false),
        };
        PillView {
            still: (self.reduce_motion)(),
            popup_tips: self.tips.clone(),
            ..PillView::new(layout, clicks)
        }
    }
}

impl PillSink for WindowSink {
    fn shape(&mut self, _: &PillSource, editability: Editability, cx: &App) -> PillShape {
        let layout = self.layout_now(editability, cx);
        let shape = PillShape {
            size: layout.size,
            lead: layout.lead,
        };
        self.laid = Some(layout);
        shape
    }

    fn show(
        &mut self,
        shown: Shown,
        engine: &PressEngine,
        inbox: &Inbox,
        events: &Events,
        cx: &mut App,
    ) {
        let view = self.view(&shown, engine, inbox, events, cx);
        let view = cx.new(|_| view);
        self.view = Some(view.clone());
        self.tips.set_body(Some((shown.frame, shown.away)), cx);
        self.popup.show(shown.frame, view.into(), "pill", cx);
        log_shown(&shown);
    }

    fn countdown(&mut self, countdown: Countdown, cx: &mut App) {
        // The time runs once the pointer left the pill, which GPUI may not tell its window.
        if countdown.running.is_some() {
            self.tips.hide(cx);
        }
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.set_countdown(countdown, cx));
        }
    }

    fn close(&mut self, closed: Closed, cx: &mut App) {
        log_closed(&closed);
        self.view = None;
        self.tips.set_body(None, cx);
        self.popup.close(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use toolcrab_core::Settings;
    use toolcrab_core::selection::CopiedState;
    use toolcrab_core::testing::{capture_logs, logged};
    use toolcrab_platform::{CaretSide, ScreenRect};
    use toolcrab_ui::testing::register;

    use super::super::test_support::{
        Runs, Writes, action, clicked, clicks, install_host, offer, origin, stored, text_source,
    };
    use super::*;
    use toolcrab_ui::feature::{Origin, SelectionAction, read_given};

    /// A window of the pill's size holding it.
    struct Frame {
        size: (f64, f64),
        pill: Entity<PillView>,
    }

    impl Render for Frame {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(self.size.0 as f32))
                .h(px(self.size.1 as f32))
                .child(self.pill.clone())
        }
    }

    fn three_buttons(ready: &Rc<Cell<bool>>, runs: &Runs) -> Vec<PillButton> {
        vec![
            PillButton::Copy,
            PillButton::Paste { enabled: true },
            PillButton::Action(action("a.read", ready, runs)),
        ]
    }

    /// Copy, Paste `enabled` or not, and the action `a.read`, as `act::buttons` lists them.
    fn row(paste: bool, ready: &Rc<Cell<bool>>, runs: &Runs, cx: &App) -> Vec<PillButton> {
        act::buttons(vec![action("a.read", ready, runs)], paste, cx)
    }

    #[gpui::test]
    fn the_row_starts_with_copy_then_paste_then_the_actions_with_one_divider_after_paste(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let buttons = act::buttons(
                vec![
                    action("a.read", &ready, &runs),
                    action("a.more", &ready, &runs),
                ],
                false,
                cx,
            );
            let laid = layout(buttons, Vec::new(), "en", &COMPACT, cx);
            let ids: Vec<&str> = laid.buttons.iter().map(|laid| laid.button.id()).collect();
            assert_eq!(ids, [act::COPY, act::PASTE, "a.read", "a.more"]);
            assert_eq!(
                laid.parts,
                [
                    Part::Button(0),
                    Part::Button(1),
                    Part::Divider("a.read"),
                    Part::Button(2),
                    Part::Button(3),
                    Part::Divider(CLOSE),
                    Part::Close,
                ]
            );
        });
    }

    #[gpui::test]
    fn copy_and_paste_are_icon_only_squares_of_the_button_height_in_both_sizes(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(gpui_component::init);
        for metrics in [&COMPACT, &LARGE] {
            for paste in [true, false] {
                let laid = cx.update(|cx| {
                    layout(row(paste, &ready, &runs, cx), Vec::new(), "en", metrics, cx)
                });
                let size = laid.size;
                let (clicks, _receiver, _listener) =
                    clicks(text_source("one two"), Writes::default().open());
                let (_, window) = cx.add_window_view(|_, cx| Frame {
                    size,
                    pill: cx.new(|_| PillView::new(laid, clicks)),
                });
                window.run_until_parked();
                for id in [act::COPY, act::PASTE] {
                    let bounds = window
                        .debug_bounds(format!("pill-{id}").leak())
                        .expect("drawn");
                    let side = (
                        f64::from(f32::from(bounds.size.width)),
                        f64::from(f32::from(bounds.size.height)),
                    );
                    assert_eq!(side, (metrics.button, metrics.button), "{id} {paste}");
                    let title = window.debug_bounds(format!("pill-title-{id}").leak());
                    assert!(title.is_none(), "{id}: no title drawn");
                }
                assert!(
                    window.debug_bounds("pill-title-a.read").is_some(),
                    "an action keeps its title"
                );
            }
        }
    }

    #[gpui::test]
    fn the_lead_is_the_centre_of_the_first_button_drawn_in_both_sizes(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(gpui_component::init);
        for metrics in [&COMPACT, &LARGE] {
            let laid =
                cx.update(|cx| layout(row(true, &ready, &runs, cx), Vec::new(), "en", metrics, cx));
            let (size, lead) = (laid.size, laid.lead);
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView::new(laid, clicks)),
            });
            window.run_until_parked();
            let copy = window
                .debug_bounds(format!("pill-{}", act::COPY).leak())
                .expect("drawn");
            assert_eq!(
                f64::from(f32::from(copy.center().x)),
                lead,
                "{}",
                metrics.button
            );
        }
    }

    /// A pill of Copy, Paste `enabled` or not and an action, in a window, with its tooltips
    /// shown beside it and Paste faked; the pasted pids and the pill's messages.
    fn paste_pill(
        paste: bool,
        cx: &mut TestAppContext,
    ) -> (
        &mut VisualTestContext,
        PopupTips,
        super::super::test_support::Pasted,
        futures::channel::mpsc::UnboundedReceiver<super::super::Msg>,
        toolcrab_core::selection::Listener,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let (clicks, receiver, listener) = clicks(text_source("x"), Writes::default().open());
        let (fake, pasted) = super::super::test_support::pastes();
        let clicks = Clicks {
            paste: fake,
            ..clicks
        };
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            layout(
                row(paste, &ready, &runs, cx),
                Vec::new(),
                "en",
                &COMPACT,
                cx,
            )
        });
        let size = laid.size;
        let tips = PopupTips::with_displays(desk);
        let body = rect(500.0, 300.0, size.0, size.1);
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Below)), cx));
        let pill = cx.new(|_| PillView {
            popup_tips: tips.clone(),
            ..PillView::new(laid, clicks)
        });
        let (_, window) = cx.add_window_view(|_, _| Frame { size, pill });
        window.run_until_parked();
        (window, tips, pasted, receiver, listener)
    }

    /// The tooltip shown after the pointer rests on the element drawn as `selector`.
    fn tip_over(
        window: &mut VisualTestContext,
        tips: &PopupTips,
        selector: &'static str,
    ) -> String {
        let at = window.debug_bounds(selector).expect("drawn").center();
        window.simulate_mouse_move(at, None, Modifiers::none());
        window.executor().advance_clock(Duration::from_millis(500));
        window.run_until_parked();
        tips.shown()
            .map(|(text, _)| text.to_string())
            .expect("shown")
    }

    #[gpui::test]
    fn where_a_paste_cannot_work_paste_is_disabled_a_click_does_nothing_and_its_tooltip_says_why(
        cx: &mut TestAppContext,
    ) {
        let (window, tips, pasted, mut receiver, _listener) = paste_pill(false, cx);
        assert_eq!(
            tip_over(window, &tips, "pill-pill.paste"),
            "Paste works only in text you can edit"
        );
        click_on(window, "pill-pill.paste");
        assert!(receiver.try_recv().is_err(), "the pill stays shown");
        assert!(pasted.lock().unwrap().is_empty(), "nothing pasted");
        click_on(window, "pill-pill.copy");
        assert!(clicked(&mut receiver), "Copy still acts");
    }

    #[gpui::test]
    fn where_a_paste_can_work_paste_is_enabled_and_a_click_pastes(cx: &mut TestAppContext) {
        let (window, tips, pasted, mut receiver, _listener) = paste_pill(true, cx);
        assert_eq!(
            tip_over(window, &tips, "pill-pill.paste"),
            "Paste the clipboard over the selection"
        );
        click_on(window, "pill-pill.paste");
        assert!(clicked(&mut receiver), "the pill closes");
        assert_eq!(
            *pasted.lock().unwrap(),
            [Some(super::super::test_support::APP)]
        );
    }

    #[gpui::test]
    fn the_pill_grows_with_its_buttons(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let one = layout(vec![PillButton::Copy], Vec::new(), "en", &COMPACT, cx);
            let two = layout(three_buttons(&ready, &runs), Vec::new(), "en", &COMPACT, cx);
            assert_eq!(one.size.1, 36.0, "28 pt buttons inside");
            assert_eq!(two.size.1, one.size.1);
            assert!(two.size.0 > one.size.0 + two.buttons[0].width);
        });
    }

    #[gpui::test]
    fn every_title_fits_its_button_in_every_language_and_size(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
        });
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for (locale, metrics) in locales
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let toggles = vec![QuickAction::Copy, QuickAction::ReadAloud];
            let laid =
                cx.update(|cx| layout(three_buttons(&ready, &runs), toggles, locale, metrics, cx));
            let size = laid.size;
            let widths: Vec<f64> = laid.buttons.iter().map(|laid| laid.width).collect();
            for button in &laid.buttons {
                assert_ne!(button.title.as_ref(), button.button.title_key(), "{locale}");
            }
            let close_key = key!("menus.window.close");
            assert_ne!(laid.close.as_ref(), close_key, "{locale}");
            assert_eq!(laid.toggles.len(), 2);
            for toggle in &laid.toggles {
                let label = toggle.label.as_ref();
                assert!(!label.contains("pill.quick_action") && !label.contains("%{"));
                let name = i18n::text_in(locale, toggle.action.label_key(), &[]);
                assert!(label.contains(&name), "{locale}: {label}");
            }
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView::new(laid, clicks)),
            });
            window.run_until_parked();
            let right = size.0 - metrics.gap - BORDER;
            let selectors = ["pill-pill.copy", "pill-pill.paste", "pill-a.read"];
            assert_eq!(selectors.len(), widths.len());
            for (selector, width) in selectors.into_iter().zip(widths) {
                let bounds = window.debug_bounds(selector).expect("drawn");
                assert_eq!(f64::from(f32::from(bounds.size.width)), width, "{locale}");
                assert_eq!(
                    f64::from(f32::from(bounds.size.height)),
                    metrics.button,
                    "{locale}"
                );
                assert!(
                    f64::from(f32::from(bounds.right())) <= right + 0.5,
                    "{locale}: {selector} inside the pill"
                );
            }
            for selector in [
                "pill-pill.quick.copy",
                "pill-pill.quick.read_aloud",
                "pill-pill.close",
            ] {
                let bounds = window.debug_bounds(selector).expect("drawn");
                let side = (bounds.size.width, bounds.size.height);
                let side = (f64::from(f32::from(side.0)), f64::from(f32::from(side.1)));
                assert_eq!(
                    side,
                    (metrics.button, metrics.button),
                    "{locale}: {selector}"
                );
            }
            let mark = window.debug_bounds("pill-mark").expect("drawn");
            assert_eq!(f64::from(f32::from(mark.size.width)), metrics.icon);
            let close = window.debug_bounds("pill-pill.close").expect("drawn");
            assert!(
                (f64::from(f32::from(close.right())) - right).abs() <= 0.5,
                "{locale}: Close ends the row, the size counted every element"
            );
            let ring = window.debug_bounds("pill-ring").expect("drawn");
            assert_eq!(
                (f64::from(f32::from(ring.size.width)), ring.center()),
                (metrics.ring, close.center()),
                "{locale}: the ring around Close's icon"
            );
            assert!(close.contains(&ring.origin) && close.contains(&ring.bottom_right()));
        }
    }

    /// The narrowest screen the pill must fit without being shrunk, in points.
    const NARROWEST_SCREEN: f64 = 1280.0;

    #[gpui::test]
    fn the_real_row_keeps_its_order_and_titles_and_fits_the_narrowest_screen_in_every_language_and_size(
        cx: &mut TestAppContext,
    ) {
        use toolcrab_text::ui_contract::{summarize, translate};
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        // `action` declares Read aloud's title, tooltip, icon and rank.
        let read = action(read_given::ID, &ready, &runs);
        let translate = SelectionAction {
            title_key: translate::TITLE_KEY,
            hint_key: translate::HINT_KEY,
            icon: translate::ICON,
            rank: translate::RANK,
            ..action(translate::ID, &ready, &runs)
        };
        let summarize = SelectionAction {
            title_key: summarize::TITLE_KEY,
            hint_key: summarize::HINT_KEY,
            icon: summarize::ICON,
            rank: summarize::RANK,
            ..action(summarize::ID, &ready, &runs)
        };
        let (buttons, toggles) = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            register(vec![summarize, read, translate], cx);
            (
                act::buttons(registered_actions(cx), true, cx),
                act::toggles(cx),
            )
        });
        let ids: Vec<&str> = buttons.iter().map(PillButton::id).collect();
        assert_eq!(
            ids,
            [
                "pill.copy",
                "pill.paste",
                read_given::ID,
                translate::ID,
                summarize::ID,
            ]
        );
        assert_eq!(toggles, [QuickAction::Copy, QuickAction::ReadAloud]);
        for (locale, metrics) in i18n::available()
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let laid =
                cx.update(|cx| layout(buttons.clone(), toggles.clone(), locale, metrics, cx));
            let size = laid.size;
            assert!(
                size.0 <= NARROWEST_SCREEN,
                "{locale}: the pill is {} points wide",
                size.0
            );
            let widths: Vec<(String, f64)> = laid
                .buttons
                .iter()
                .map(|laid| {
                    assert_ne!(laid.title.as_ref(), laid.button.title_key(), "{locale}");
                    (format!("pill-{}", laid.button.id()), laid.width)
                })
                .collect();
            for (tip, button) in laid.tips.iter().zip(&laid.buttons) {
                assert_ne!(tip.text.as_ref(), button.button.hint_key(), "{locale}");
            }
            let tips = laid.tips.clone();
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView::new(laid, clicks)),
            });
            window.run_until_parked();
            let right = size.0 - metrics.gap - BORDER;
            for (selector, width) in widths {
                let selector: &'static str = selector.leak();
                let bounds = window.debug_bounds(selector).expect("drawn");
                assert_eq!(f64::from(f32::from(bounds.size.width)), width, "{locale}");
                assert!(
                    f64::from(f32::from(bounds.right())) <= right + 0.5,
                    "{locale}: {selector} inside the pill"
                );
            }
            let near = |a: f64, b: f64| (a - b).abs() <= 0.5;
            let x = |bounds: gpui::Bounds<gpui::Pixels>| {
                let left = f64::from(f32::from(bounds.origin.x));
                (left, left + f64::from(f32::from(bounds.size.width)))
            };
            for id in ["pill.copy", "pill.paste", summarize::ID] {
                let selector: &'static str = format!("pill-divider-{id}").leak();
                assert!(window.debug_bounds(selector).is_none(), "{locale}: {id}");
            }
            for (before, after) in [
                ("pill.paste", read_given::ID),
                (read_given::ID, translate::ID),
            ] {
                let mut bounds =
                    |selector: String| x(window.debug_bounds(selector.leak()).expect("drawn"));
                let line = bounds(format!("pill-divider-{after}"));
                let (before, after) = (
                    bounds(format!("pill-{before}")),
                    bounds(format!("pill-{after}")),
                );
                assert!(
                    near(line.0, before.1 + metrics.gap) && near(after.0, line.1 + metrics.gap),
                    "{locale}: {before:?} {line:?} {after:?}"
                );
            }
            for tip in &tips {
                let selector: &'static str = format!("pill-{}", tip.id).leak();
                let (left, end) = x(window.debug_bounds(selector).expect("drawn"));
                assert!(
                    near(left, tip.span.0) && near(end - left, tip.span.1),
                    "{locale}: {selector}: {:?}",
                    tip.span
                );
            }
        }
    }

    #[gpui::test]
    fn a_divider_stands_wherever_the_service_of_two_neighbours_changes(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let row = |ids: &[&'static str]| -> Vec<PillButton> {
            ids.iter()
                .map(|id| match *id {
                    act::COPY => PillButton::Copy,
                    act::PASTE => PillButton::Paste { enabled: true },
                    id => PillButton::Action(action(id, &ready, &runs)),
                })
                .collect()
        };
        let table: [(&[&'static str], &[&'static str]); 5] = [
            (&["a.x"], &[]),
            (&["a.x", "a.y"], &[]),
            (&["a.x", "b.y"], &["b.y"]),
            (&["a.x", "b.y", "a.z"], &["b.y", "a.z"]),
            (&[act::COPY, act::PASTE], &[]),
        ];
        cx.update(|cx| {
            gpui_component::init(cx);
            for (ids, apart) in table {
                for metrics in [&COMPACT, &LARGE] {
                    let laid = layout(row(ids), Vec::new(), "en", metrics, cx);
                    let one = layout(
                        row(&["o.a", "o.b", "o.c"][..ids.len()]),
                        Vec::new(),
                        "en",
                        metrics,
                        cx,
                    );
                    let dividers: Vec<&str> = laid
                        .parts
                        .iter()
                        .filter_map(|part| match part {
                            Part::Divider(before) if *before != CLOSE => Some(*before),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(dividers, apart, "{ids:?}");
                    let own = |laid: &Layout| {
                        laid.size.0 - laid.buttons.iter().map(|laid| laid.width).sum::<f64>()
                    };
                    assert_eq!(
                        own(&laid) - own(&one),
                        apart.len() as f64 * (DIVIDER + metrics.gap),
                        "{ids:?}"
                    );
                }
            }
        });
    }

    /// Clicks the centre of the element drawn as `selector`.
    fn click_on(window: &mut VisualTestContext, selector: &'static str) {
        let at = window.debug_bounds(selector).expect("drawn").center();
        window.simulate_click(at, Modifiers::none());
        window.run_until_parked();
    }

    fn selected_quick_action(window: &mut VisualTestContext) -> QuickAction {
        window.update(|_, cx| act::quick_action(cx))
    }

    #[gpui::test]
    fn a_toggle_click_switches_the_quick_action_and_leaves_the_pill_to_act(
        cx: &mut TestAppContext,
    ) {
        capture_logs();
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            install_host(cx);
            layout(
                three_buttons(&ready, &runs),
                act::toggles(cx),
                "en",
                &COMPACT,
                cx,
            )
        });
        assert_eq!(laid.toggles.len(), 1, "Copy, with the Clipboard module on");
        assert_eq!(laid.toggles[0].label.as_ref(), "Copy every selection");
        let size = laid.size;
        let pill = cx.new(|_| PillView::new(laid, clicks));
        let (_, window) = cx.add_window_view(|_, _| Frame {
            size,
            pill: pill.clone(),
        });
        window.run_until_parked();
        click_on(window, "pill-pill.quick.copy");
        assert_eq!(selected_quick_action(window), QuickAction::Copy);
        click_on(window, "pill-pill.quick.copy");
        assert_eq!(selected_quick_action(window), QuickAction::Nothing);
        let word = |word: &str| ("selection.quick_action".to_owned(), serde_json::json!(word));
        assert_eq!(
            window.update(|_, cx| stored(cx)),
            [word("copy"), word("nothing")]
        );
        assert!(receiver.try_recv().is_err(), "no Clicked, the pill stays");
        assert!(!window.update(|_, cx| pill.read(cx).clicks.acted.get()));
        let lines = logged();
        for line in [
            "pill: gesture 0 quick action nothing -> copy",
            "pill: gesture 0 quick action copy -> nothing",
        ] {
            assert!(lines.iter().any(|logged| logged.contains(line)), "{line}");
        }
        click_on(window, "pill-pill.copy");
        assert!(clicked(&mut receiver), "a button still acts");
        assert_eq!(board.written(), [("one two".into(), false, false)]);
    }

    #[gpui::test]
    fn read_aloud_is_offered_only_while_its_action_is_ready(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(false)), Runs::default());
        let offered = |cx: &mut TestAppContext| cx.update(|cx| act::toggles(cx));
        let with = |module_on: bool| {
            let mut settings = Settings::default();
            settings
                .features
                .insert(toolcrab_read_aloud::ID.into(), module_on);
            settings
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, with(true));
        });
        assert_eq!(offered(cx), [QuickAction::Copy], "no registered action");
        cx.update(|cx| register(vec![action(read_given::ID, &ready, &runs)], cx));
        assert_eq!(
            offered(cx),
            [QuickAction::Copy],
            "its voice model is not ready"
        );
        ready.set(true);
        assert_eq!(offered(cx), [QuickAction::Copy, QuickAction::ReadAloud]);
        cx.update(|cx| crate::settings::store_for_test(cx, with(false)));
        assert_eq!(offered(cx), [QuickAction::Copy], "its module is off");
        cx.update(|cx| {
            crate::settings::store_for_test(cx, with(true));
            register(vec![action("a.read", &ready, &runs)], cx);
        });
        assert_eq!(offered(cx), [QuickAction::Copy], "another ready action");
        assert!(runs.borrow().is_empty());
    }

    #[gpui::test]
    fn the_toggles_take_turns_and_a_click_on_the_active_one_turns_it_off(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            install_host(cx);
            register(vec![action(read_given::ID, &ready, &runs)], cx);
            layout(
                three_buttons(&ready, &runs),
                act::toggles(cx),
                "en",
                &COMPACT,
                cx,
            )
        });
        let labels: Vec<&str> = laid
            .toggles
            .iter()
            .map(|toggle| toggle.label.as_ref())
            .collect();
        assert_eq!(
            labels,
            ["Copy every selection", "Read aloud every selection"]
        );
        let size = laid.size;
        let (_, window) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView::new(laid, clicks)),
        });
        window.run_until_parked();
        let (copy, read) = ("pill-pill.quick.copy", "pill-pill.quick.read_aloud");
        for (selector, then) in [
            (read, QuickAction::ReadAloud),
            (copy, QuickAction::Copy),
            (copy, QuickAction::Nothing),
            (read, QuickAction::ReadAloud),
            (read, QuickAction::Nothing),
        ] {
            click_on(window, selector);
            assert_eq!(selected_quick_action(window), then, "{selector}");
        }
        let word = |word: &str| ("selection.quick_action".to_owned(), serde_json::json!(word));
        assert_eq!(
            window.update(|_, cx| stored(cx)),
            [
                word("read_aloud"),
                word("copy"),
                word("nothing"),
                word("read_aloud"),
                word("nothing")
            ]
        );
        assert!(receiver.try_recv().is_err(), "no Clicked, the pill stays");
        assert!(runs.borrow().is_empty(), "nothing is read by itself");
        assert!(board.written().is_empty());
    }

    #[gpui::test]
    fn a_close_click_dismisses_the_pill_and_acts_on_nothing(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(three_buttons(&ready, &runs), Vec::new(), "en", &COMPACT, cx)
        });
        let size = laid.size;
        let (_, window) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView::new(laid, clicks)),
        });
        window.run_until_parked();
        assert!(window.debug_bounds("pill-mark").is_none(), "no toggle");
        click_on(window, "pill-pill.close");
        let got: Vec<bool> = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|msg| matches!(msg, super::super::Msg::Dismissed))
            .collect();
        assert_eq!(got, [true], "one Dismissed, no Clicked");
        assert!(runs.borrow().is_empty());
        assert!(board.written().is_empty());
    }

    #[test]
    fn the_ring_runs_while_the_time_runs_and_stands_over_the_pill_or_with_reduced_motion() {
        let now = Instant::now();
        let running = Countdown {
            left: TIMEOUT,
            running: Some(now),
        };
        assert_eq!(
            ring_motion(running, false),
            RingMotion::Running {
                since: now,
                left: TIMEOUT
            }
        );
        let stopped = Countdown {
            left: Duration::from_secs(3),
            running: None,
        };
        assert_eq!(ring_motion(stopped, false), RingMotion::Still(0.5));
        for countdown in [running, stopped] {
            assert_eq!(
                ring_motion(countdown, true),
                RingMotion::Still(1.0),
                "full with reduced motion"
            );
        }
    }

    /// A Close-only pill's view in a window, drawn `still` or not; for each step in turn, the
    /// times it was drawn from being told the step's countdown, if any, through the step's
    /// advance of the clock.
    fn renders_in(
        still: bool,
        steps: &[(Option<Countdown>, Duration)],
        cx: &mut TestAppContext,
    ) -> Vec<usize> {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(Vec::new(), Vec::new(), "en", &COMPACT, cx)
        });
        let size = laid.size;
        let pill = cx.new(|_| PillView {
            still,
            ..PillView::new(laid, clicks)
        });
        let (_, window) = cx.add_window_view(|_, _| Frame {
            size,
            pill: pill.clone(),
        });
        window.run_until_parked();
        assert!(window.debug_bounds("pill-ring").is_some(), "drawn");
        steps
            .iter()
            .map(|(countdown, advance)| {
                let before = window.update(|_, cx| pill.read(cx).renders);
                if let Some(countdown) = countdown {
                    pill.update(window, |pill, cx| pill.set_countdown(*countdown, cx));
                    window.run_until_parked();
                }
                window.executor().advance_clock(*advance);
                window.run_until_parked();
                window.update(|_, cx| pill.read(cx).renders) - before
            })
            .collect()
    }

    #[gpui::test]
    fn a_running_ring_is_drawn_twenty_times_a_second_and_until_its_time_ran_out(
        cx: &mut TestAppContext,
    ) {
        let running = Countdown {
            left: TIMEOUT,
            running: Some(Instant::now()),
        };
        let second = Duration::from_secs(1);
        let renders = renders_in(
            false,
            &[(Some(running), second), (None, TIMEOUT), (None, second)],
            cx,
        );
        assert!((20..=21).contains(&renders[0]), "{renders:?}");
        assert!(
            (97..=103).contains(&renders[1]),
            "the 5 s left: {renders:?}"
        );
        assert_eq!(renders[2], 0, "none once its time ran out");
    }

    #[gpui::test]
    fn a_ring_that_stops_is_drawn_once_more_at_most_and_then_not_again(cx: &mut TestAppContext) {
        let running = Countdown {
            left: TIMEOUT,
            running: Some(Instant::now()),
        };
        let stopped = Countdown {
            left: Duration::from_secs(4),
            running: None,
        };
        let renders = renders_in(
            false,
            &[
                (Some(running), Duration::from_secs(1)),
                (Some(stopped), TIMEOUT),
                (None, TIMEOUT),
            ],
            cx,
        );
        assert!(
            (1..=2).contains(&renders[1]),
            "the stop, a timer due: {renders:?}"
        );
        assert_eq!(renders[2], 0, "{renders:?}");
    }

    #[gpui::test]
    fn with_reduced_motion_a_running_ring_stands_full(cx: &mut TestAppContext) {
        let running = Countdown {
            left: TIMEOUT,
            running: Some(Instant::now()),
        };
        let stopped = Countdown {
            left: Duration::from_secs(4),
            running: None,
        };
        let steps = [(Some(running), TIMEOUT), (Some(stopped), TIMEOUT)];
        assert_eq!(renders_in(true, &steps, cx), [0, 0], "never drawn again");
    }

    #[gpui::test]
    fn no_toggle_is_offered_while_the_clipboard_module_is_off(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut sizes = Vec::new();
            for on in [true, false] {
                let mut settings = Settings::default();
                settings.features.insert("clipboard".into(), on);
                crate::settings::store_for_test(cx, settings);
                let mut sink = WindowSink::new(Writes::default().open());
                sizes.push(
                    sink.shape(&text_source("x"), Editability::ReadOnly, cx)
                        .size
                        .0,
                );
                let view = sink.view(&shown(text_source("x")), &engine, &inbox, &events, cx);
                assert_eq!(view.toggles.len(), usize::from(on), "{on}");
            }
            let quick = DIVIDER + COMPACT.icon + COMPACT.button + 3.0 * COMPACT.gap;
            assert_eq!(sizes[0] - sizes[1], quick, "no toggle, divider nor mark");
        });
    }

    #[gpui::test]
    fn the_pill_has_the_same_size_and_buttons_for_a_read_only_and_an_editable_selection(
        cx: &mut TestAppContext,
    ) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            // The ids of the view's buttons, and whether its Paste is enabled.
            let ids = |view: &PillView| -> (Vec<&'static str>, bool) {
                let ids = view.buttons.iter().map(|laid| laid.button.id()).collect();
                (ids, view.buttons[1].button.enabled())
            };
            let mut widths = Vec::new();
            let row = || vec![act::COPY, act::PASTE];
            for (editability, want) in [
                (Editability::Editable, (row(), true)),
                (Editability::Unknown, (row(), true)),
                (Editability::ReadOnly, (row(), false)),
            ] {
                let mut shown = shown(text_source("x"));
                shown.origin.editability = editability;
                let mut sink = WindowSink::new(Writes::default().open());
                sink.pastes = Editability::takes_text;
                let size = sink.shape(&shown.source, editability, cx).size;
                let view = sink.view(&shown, &engine, &inbox, &events, cx);
                assert_eq!(ids(&view), want, "{editability:?}");
                let laid = view.buttons.iter().map(|laid| laid.width).sum::<f64>();
                widths.push((size.0, laid));
                let fresh = sink.view(&shown, &engine, &inbox, &events, cx);
                assert_eq!(ids(&fresh), want, "{editability:?}: laid out anew");
            }
            assert_eq!(widths[0], widths[1]);
            assert_eq!(widths[0], widths[2], "the editability changes no width");
        });
    }

    #[gpui::test]
    fn a_first_click_on_copy_closes_the_pill_and_copies(cx: &mut TestAppContext) {
        let board = Writes::default();
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(vec![PillButton::Copy], Vec::new(), "en", &COMPACT, cx)
        });
        let size = laid.size;
        let (_, window): (_, &mut VisualTestContext) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView::new(laid, clicks)),
        });
        window.run_until_parked();
        let at = window
            .debug_bounds("pill-pill.copy")
            .expect("drawn")
            .center();
        window.simulate_click(at, Modifiers::none());
        window.run_until_parked();
        assert!(clicked(&mut receiver));
        assert_eq!(board.written(), [("one two".into(), false, false)]);
    }

    fn shown(source: PillSource) -> Shown {
        Shown {
            gestures: 3,
            source,
            origin: Origin {
                pid: None,
                app: None,
                editability: Editability::ReadOnly,
                rect: None,
                pointer: (100.0, 100.0),
            },
            frame: ScreenRect {
                x: 100.0,
                y: 100.0,
                width: 180.0,
                height: 36.0,
            },
            away: CaretSide::Above,
            copied: CopiedState::Empty,
            came: Instant::now(),
        }
    }

    /// The failures to show a pill window logged so far; the test platform cannot place one.
    fn failed_shows() -> usize {
        logged()
            .iter()
            .filter(|line| line.starts_with("cannot show the pill"))
            .count()
    }

    #[gpui::test]
    fn a_read_text_and_the_apps_copy_both_get_the_pills_window(cx: &mut TestAppContext) {
        capture_logs();
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            for source in [PillSource::CanCopy(offer(None)), text_source("x")] {
                let mut sink = WindowSink::new(Writes::default().open());
                let size = sink.shape(&source, Editability::ReadOnly, cx).size;
                let view = sink.view(&shown(source.clone()), &engine, &inbox, &events, cx);
                assert_eq!(view.buttons.len(), 2, "Copy and Paste");
                assert_eq!(view.clicks.source, source);
                assert!(sink.laid.is_none(), "the view took the layout `shape` made");
                assert_eq!(size.1, 36.0);
                let before = failed_shows();
                sink.show(shown(source), &engine, &inbox, &events, cx);
                assert_eq!(failed_shows(), before + 1, "a window tried");
            }
        });
    }

    #[gpui::test]
    fn the_views_clicks_carry_where_the_shown_pill_was_selected(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            let mut shown = shown(text_source("x"));
            shown.origin = origin();
            let mut sink = WindowSink::new(Writes::default().open());
            let view = sink.view(&shown, &engine, &inbox, &events, cx);
            assert_eq!(view.clicks.origin, origin());
        });
    }

    #[gpui::test]
    fn the_window_sink_tells_its_view_the_countdown_and_reduced_motion(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            for still in [false, true] {
                let mut sink = WindowSink::new(Writes::default().open());
                sink.reduce_motion = if still { || true } else { || false };
                let view = sink.view(&shown(text_source("x")), &engine, &inbox, &events, cx);
                assert_eq!(view.still, still);
                sink.show(shown(text_source("x")), &engine, &inbox, &events, cx);
                let countdown = Countdown {
                    left: TIMEOUT,
                    running: Some(Instant::now()),
                };
                sink.countdown(countdown, cx);
                let view = sink.view.clone().expect("the view shown");
                assert_eq!(view.read(cx).still, still);
                let standing = Countdown {
                    left: TIMEOUT,
                    running: None,
                };
                let told = if still { (standing, 0) } else { (countdown, 1) };
                assert_eq!((view.read(cx).countdown, view.read(cx).turn), told);
                let closed = Closed {
                    reason: super::super::close::CloseReason::Dismissed,
                    gestures: 3,
                    shown_for: Duration::ZERO,
                };
                sink.close(closed, cx);
                assert!(sink.view.is_none(), "dropped at close");
            }
        });
    }

    #[gpui::test]
    fn a_large_size_set_gives_a_taller_pill_of_44_pt_buttons(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut large = Settings::default();
            large.set_key(toolcrab_clipboard::SELECTION, "button_size", "large");
            crate::settings::store_for_test(cx, large);
            let mut sink = WindowSink::new(Writes::default().open());
            let size = sink
                .shape(&text_source("x"), Editability::ReadOnly, cx)
                .size;
            assert_eq!(size.1, 54.0, "44 pt buttons inside");
            let view = sink.view(&shown(text_source("x")), &engine, &inbox, &events, cx);
            assert_eq!(view.metrics.button, 44.0, "the view of the frame's size");
        });
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// One display with a 25-point menu bar.
    fn desk() -> Vec<toolcrab_platform::Display> {
        vec![toolcrab_platform::Display {
            id: toolcrab_platform::DisplayId(1),
            frame: rect(0.0, 0.0, 1280.0, 800.0),
            visible: rect(0.0, 25.0, 1280.0, 775.0),
            scale: 2.0,
        }]
    }

    fn overlaps(a: ScreenRect, b: ScreenRect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    fn inside(inner: ScreenRect, outer: ScreenRect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.width <= outer.x + outer.width
            && inner.y + inner.height <= outer.y + outer.height
    }

    /// `frame` without `margin` on each side.
    fn deflated(frame: ScreenRect, margin: f64) -> ScreenRect {
        rect(
            frame.x + margin,
            frame.y + margin,
            frame.width - 2.0 * margin,
            frame.height - 2.0 * margin,
        )
    }

    #[gpui::test]
    fn every_button_has_a_tooltip_of_its_own_beside_the_pill_in_every_language_and_size(
        cx: &mut TestAppContext,
    ) {
        use super::super::close::{CloseReason, Closer, Event};
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
        });
        let visible = desk()[0].visible;
        let sizes = [
            (&COMPACT, true),
            (&LARGE, true),
            (&COMPACT, false),
            (&LARGE, false),
        ];
        for (locale, (metrics, paste)) in i18n::available()
            .iter()
            .flat_map(|locale| sizes.map(|size| (locale, size)))
        {
            let toggles = vec![QuickAction::Copy, QuickAction::ReadAloud];
            let laid =
                cx.update(|cx| layout(row(paste, &ready, &runs, cx), toggles, locale, metrics, cx));
            assert_eq!(
                laid.tips.len(),
                3 + 2 + 1,
                "{locale}: buttons, toggles, Close"
            );
            let keys = laid
                .buttons
                .iter()
                .map(|laid| laid.button.hint_key())
                .chain([QuickAction::Copy, QuickAction::ReadAloud].map(|q| q.label_key()))
                .chain([key!("menus.window.close")]);
            for (tip, key) in laid.tips.iter().zip(keys) {
                let text = tip.text.as_ref();
                assert!(
                    !text.is_empty() && text != key && !text.contains("%{"),
                    "{locale}: {key}: {text}"
                );
            }
            for (button, tip) in laid.buttons.iter().zip(&laid.tips) {
                assert_ne!(
                    tip.text.replace('\n', " "),
                    button.title.as_ref(),
                    "{locale}: a title is not its own tooltip"
                );
            }
            let (size, tips) = (laid.size, laid.tips.clone());
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView::new(laid, clicks)),
            });
            window.run_until_parked();
            for tip in &tips {
                let selector: &'static str = format!("pill-{}", tip.id).leak();
                let bounds = window.debug_bounds(selector).expect("drawn");
                let drawn = (
                    f64::from(f32::from(bounds.origin.x)),
                    f64::from(f32::from(bounds.size.width)),
                );
                assert!(
                    (drawn.0 - tip.span.0).abs() <= 0.5 && (drawn.1 - tip.span.1).abs() <= 0.5,
                    "{locale}: {selector}: {drawn:?} {:?}",
                    tip.span
                );
            }
            let margin = window.update(|_, cx| tooltip::margin(cx));
            let high = rect(500.0, visible.y + 2.0, size.0, size.1);
            let low = rect(1270.0 - size.0, 798.0 - size.1, size.0, size.1);
            let sides = [CaretSide::Above, CaretSide::Below];
            for (pill, side) in [high, low].into_iter().flat_map(|p| sides.map(|s| (p, s))) {
                for tip in &tips {
                    let window_size = window.update(|_, cx| tooltip::window_size(&tip.text, cx));
                    let frame = toolcrab_ui::popup_tip::frame(
                        pill,
                        tip.span,
                        tip.extent,
                        window_size,
                        visible,
                        side,
                    );
                    let shown = deflated(frame, margin);
                    let what = format!("{locale}: {}: {shown:?} by {pill:?}", tip.id);
                    assert!(inside(frame, visible), "on the display: {what}");
                    assert!(!overlaps(frame, pill), "outside the pill: {what}");
                    let centre = (shown.x + shown.width / 2.0, shown.y + shown.height / 2.0);
                    let start = Instant::now();
                    let mut closer = Closer::default();
                    closer.show(3, pill, start);
                    closer.on(Event::Moved(centre), start);
                    assert!(closer.deadline().is_some(), "not over the pill: {what}");
                    let closed = closer.on(Event::Pressed(centre), start).map(|c| c.reason);
                    assert_eq!(closed, Some(CloseReason::OutsidePress), "{what}");
                }
            }
        }
    }

    #[gpui::test]
    fn a_tooltip_shows_over_a_button_after_the_delay_and_goes_with_the_pointer_or_the_pill(
        cx: &mut TestAppContext,
    ) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            layout(vec![PillButton::Copy], Vec::new(), "en", &COMPACT, cx)
        });
        let size = laid.size;
        let tips = PopupTips::with_displays(desk);
        let body = rect(500.0, 300.0, size.0, size.1);
        cx.update(|cx| tips.set_body(Some((body, CaretSide::Below)), cx));
        let pill = cx.new(|_| PillView {
            popup_tips: tips.clone(),
            ..PillView::new(laid, clicks)
        });
        let (_, window) = cx.add_window_view(|_, _| Frame { size, pill });
        window.run_until_parked();
        let shown = |tips: &PopupTips| tips.shown().map(|(text, _)| text.to_string());
        let over = |window: &mut VisualTestContext, selector: &'static str| {
            let at = window.debug_bounds(selector).expect("drawn").center();
            window.simulate_mouse_move(at, None, Modifiers::none());
            window.executor().advance_clock(Duration::from_millis(500));
            window.run_until_parked();
        };
        over(window, "pill-pill.copy");
        assert_eq!(shown(&tips).as_deref(), Some("Copy selection"));
        let (_, frame) = tips.shown().unwrap();
        assert!(
            frame.y >= body.y + body.height,
            "below a pill below the selection"
        );
        over(window, "pill-pill.close");
        assert_eq!(
            shown(&tips).as_deref(),
            Some("Close"),
            "the button under it"
        );
        let mut sink = WindowSink::new(Writes::default().open());
        sink.tips = tips.clone();
        let running = Countdown {
            left: TIMEOUT,
            running: Some(Instant::now()),
        };
        window.update(|_, cx| sink.countdown(running, cx));
        assert_eq!(shown(&tips), None, "the pointer left the pill");
        window.simulate_event(gpui::MouseExitEvent {
            position: gpui::point(px(-5.0), px(-5.0)),
            pressed_button: None,
            modifiers: Modifiers::none(),
        });
        window.run_until_parked();
        over(window, "pill-pill.close");
        assert_eq!(
            shown(&tips).as_deref(),
            Some("Close"),
            "back over the button it left: shown again"
        );
        let closed = Closed {
            reason: super::super::close::CloseReason::Clicked,
            gestures: 3,
            shown_for: Duration::ZERO,
        };
        window.update(|_, cx| sink.close(closed, cx));
        assert_eq!(shown(&tips), None, "gone with the pill");
        window.update(|_, cx| tips.set_body(Some((body, CaretSide::Above)), cx));
        over(window, "pill-pill.copy");
        assert_eq!(shown(&tips).as_deref(), Some("Copy selection"));
        let (_, frame) = tips.shown().unwrap();
        assert!(
            frame.y + frame.height <= body.y,
            "above a pill above the selection"
        );
    }
}
