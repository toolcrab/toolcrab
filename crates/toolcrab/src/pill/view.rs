//! The pill's window: one row in a [`PopupWindow`] that never takes the focus, in the theme's
//! popover colours: the buttons ([`act::buttons`]), Copy and Paste as icon-only squares first, a
//! divider wherever their service changes; of a service with several ready actions only the pinned
//! ones ([`settings::pinned`]), then its "…" square, which opens the menu of all of them; after a
//! divider, while a quick action can run ([`act::toggles`]), the ⚡ button, which opens the quick
//! menu; after another divider an icon-only Close. Its size is laid out from the titles' widths in
//! the current language before the frame is placed ([`PillSink::shape`]). A ring around Close shows
//! the time the pill still has. An open menu is drawn in the same window beside the row, the window
//! growing to hold both ([`Placed`]). Every button has a tooltip, none while a menu is open; the
//! window is no larger than the pill, so each shows in a window of its own beside it
//! ([`PopupTips`]).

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
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::feature::registered_actions;
use toolcrab_ui::panel::PopupWindow;
use toolcrab_ui::popup_tip::{PopupTips, Tip};
use toolcrab_ui::{Lucide, i18n, key, tooltip};

use toolcrab_platform::{CaretSide, Editability, Held};

use super::act::{self, Clicks, OpenBoard, PasteInto, PillButton};
use super::close::TIMEOUT;
use super::{
    Closed, Countdown, Events, MenuKind, PillShape, PillSink, PillSource, Placed, Reshaped, Shown,
    log_closed, log_shown, settings,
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

/// The large pill: about one and a half times [`COMPACT`], its titles a little smaller than that.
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
/// The width of the lines between the buttons' services, the ⚡ button and Close.
const DIVIDER: f64 = 1.0;
/// The id of the Close button.
const CLOSE: &str = "pill.close";
/// The id of the ⚡ button.
const QUICK: &str = "pill.quick";
/// The id of a "…" button, before its service's: `pill.more.<service>`.
const MORE: &str = "pill.more";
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

/// A row of the quick menu: a quick action and its name.
#[derive(Clone)]
pub struct QuickRow {
    pub action: QuickAction,
    pub name: SharedString,
}

/// One element of the pill's row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// The button at this index of [`Layout::buttons`].
    Button(usize),
    /// A divider before the element drawn as `pill-<id>`; itself drawn as `pill-divider-<id>`.
    Divider(&'static str),
    /// The "…" button of this service, which opens its menu ([`MenuKind::More`]).
    More(&'static str),
    /// The ⚡ button, which opens the quick menu.
    Quick,
    Close,
}

/// A menu that a button of the row opens: which, the button's span in the row (as [`Tip::span`])
/// and the menu's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Menu {
    pub kind: MenuKind,
    pub span: (f64, f64),
    pub size: (f64, f64),
}

/// The pill's buttons, "…" buttons, ⚡ button and Close as laid out in `metrics`, the pill's
/// size and lead for them, and its menus.
pub struct Layout {
    /// Every ready button, those a "…" menu holds but the row does not too.
    pub buttons: Vec<Laid>,
    /// The quick menu's rows: the quick actions that can run.
    pub quick: Vec<QuickRow>,
    /// The quick action, while it is one of `quick`: the ⚡ button is on.
    pub on: Option<QuickAction>,
    /// The row, left to right.
    pub parts: Vec<Part>,
    /// Close's accessibility label and tooltip.
    pub close: SharedString,
    /// The tooltips: one per part of the row but its dividers, in its order.
    pub tips: Vec<Tip>,
    pub metrics: &'static Metrics,
    pub size: (f64, f64),
    /// From the pill's left edge to the centre of its first button (of its middle without one).
    pub lead: f64,
    /// The quick menu's header.
    pub header: SharedString,
    /// The "…" buttons' tooltip and accessibility label, and their menus' header.
    pub more: SharedString,
    /// A pin's accessibility labels: to show its action as a button, to hide it.
    pub pin: (SharedString, SharedString),
    /// The menus of the row's buttons.
    pub menus: Vec<Menu>,
}

impl Layout {
    /// The menu `kind`, while the row has its button.
    pub fn menu(&self, kind: MenuKind) -> Option<Menu> {
        self.menus.iter().find(|menu| menu.kind == kind).copied()
    }

    /// The height of the tallest menu; 0 without one.
    pub fn menu_height(&self) -> f64 {
        self.menus
            .iter()
            .map(|menu| menu.size.1)
            .fold(0.0, f64::max)
    }
}

/// The rows of the "…" menu of `service` among `buttons` laid out as `parts`: its ready
/// actions in rank order, each with whether it is pinned (a button of the row).
fn more_rows<'a>(
    buttons: &'a [Laid],
    parts: &'a [Part],
    service: &'a str,
) -> impl Iterator<Item = (&'a Laid, bool)> + 'a {
    buttons
        .iter()
        .enumerate()
        .filter(move |(_, laid)| is_action(&laid.button) && group(&laid.button) == service)
        .map(|(at, laid)| (laid, parts.contains(&Part::Button(at))))
}

/// Lays `buttons` out with their titles in `locale`: Copy and Paste as squares of the button
/// height, each action as wide as its icon and its title measured in the theme's font, so no title
/// is cut, with a divider between two neighbours of different services. Of a service with several
/// actions only those `pinned` names ([`settings::pinned`]) are buttons, followed by its "…"
/// square. Then, with any `toggles`, a divider and the ⚡ button, a square while `quick` is not one
/// of them, else as wide as ⚡ and `quick`'s icon; then a divider and a square Close. A menu is as
/// wide as its header and its widest row, measured the same way.
///
/// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
pub fn layout(
    buttons: Vec<PillButton>,
    toggles: Vec<QuickAction>,
    quick: QuickAction,
    pinned: &[String],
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
    let on = toggles.contains(&quick).then_some(quick);
    let rows: Vec<QuickRow> = toggles
        .into_iter()
        .map(|action| QuickRow {
            action,
            name: i18n::text_in(locale, action.label_key(), &[]).into(),
        })
        .collect();
    let actions_of = |service: &str| -> Vec<&'static str> {
        laid.iter()
            .filter(|laid| is_action(&laid.button) && group(&laid.button) == service)
            .map(|laid| laid.button.id())
            .collect()
    };
    let shown: Vec<bool> = laid
        .iter()
        .map(|this| {
            let actions = actions_of(group(&this.button));
            actions.len() < 2 || settings::pinned(&actions, pinned).contains(&this.button.id())
        })
        .collect();
    let mut parts: Vec<Part> = Vec::new();
    let mut last: Option<&str> = None;
    for (at, this) in laid.iter().enumerate().filter(|(at, _)| shown[*at]) {
        let service = group(&this.button);
        if last.is_some_and(|last| last != service) {
            parts.push(Part::Divider(this.button.id()));
        }
        parts.push(Part::Button(at));
        last = Some(service);
        let more_later = laid[at + 1..]
            .iter()
            .zip(&shown[at + 1..])
            .any(|(later, shown)| *shown && group(&later.button) == service);
        if !more_later && actions_of(service).len() > 1 {
            parts.push(Part::More(service));
        }
    }
    if !rows.is_empty() {
        parts.extend([Part::Divider(QUICK), Part::Quick]);
    }
    parts.extend([Part::Divider(CLOSE), Part::Close]);
    let widths: Vec<f64> = parts
        .iter()
        .map(|part| match part {
            Part::Button(at) => laid[*at].width,
            Part::Divider(_) => DIVIDER,
            Part::Quick => quick_width(on.is_some(), metrics),
            Part::More(_) | Part::Close => metrics.button,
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
    let header = i18n::text_in(locale, key!("pill.quick_header"), &[]);
    let more = i18n::text_in(locale, key!("pill.more"), &[]);
    let menu_width = |header: &str, content: f64, titles: Vec<&str>| {
        let widest = titles
            .into_iter()
            .map(|title| content + title_width(title, metrics, cx))
            .fold(title_width(header, metrics, cx), f64::max);
        (2.0 * (BORDER + metrics.gap + metrics.pad) + widest + 1.0).ceil()
    };
    let menus: Vec<Menu> = parts
        .iter()
        .zip(&spans)
        .filter_map(|(part, span)| {
            let (kind, width, count) = match *part {
                Part::Quick => {
                    let content = 2.0 * (metrics.icon + metrics.icon_gap);
                    let titles = rows.iter().map(|row| row.name.as_ref()).collect();
                    (
                        MenuKind::Quick,
                        menu_width(&header, content, titles),
                        rows.len(),
                    )
                }
                Part::More(service) => {
                    let content = metrics.icon + metrics.icon_gap + metrics.gap + metrics.button;
                    let titles: Vec<&str> = laid
                        .iter()
                        .filter(|laid| is_action(&laid.button) && group(&laid.button) == service)
                        .map(|laid| laid.title.as_ref())
                        .collect();
                    let count = titles.len();
                    (
                        MenuKind::More(service),
                        menu_width(&more, content, titles),
                        count,
                    )
                }
                _ => return None,
            };
            let height = 2.0 * (BORDER + metrics.gap) + (count + 1) as f64 * metrics.button;
            Some(Menu {
                kind,
                span: *span,
                size: (width, height),
            })
        })
        .collect();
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
                Part::More(service) => (format!("{MORE}.{service}"), more.clone()),
                Part::Quick => (QUICK.to_owned(), quick_label(on, locale)),
                Part::Close => (CLOSE.to_owned(), close.to_string()),
                Part::Divider(_) => return None,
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
        quick: rows,
        on,
        parts,
        close,
        tips,
        metrics,
        size: (width, height),
        lead,
        header: header.into(),
        more: more.into(),
        pin: (
            i18n::text_in(locale, key!("pill.pin"), &[]).into(),
            i18n::text_in(locale, key!("pill.unpin"), &[]).into(),
        ),
        menus,
    }
}

/// The ⚡ button's width: a square while the quick action is off, else as wide as ⚡ and the
/// quick action's icon.
fn quick_width(on: bool, metrics: &Metrics) -> f64 {
    if on {
        2.0 * (metrics.pad + metrics.icon) + metrics.icon_gap
    } else {
        metrics.button
    }
}

/// The ⚡ button's tooltip and accessibility label: what happens at every selection, or how to
/// choose it while it is nothing.
fn quick_label(on: Option<QuickAction>, locale: &str) -> String {
    match on {
        Some(action) => {
            let name = i18n::text_in(locale, action.label_key(), &[]);
            i18n::text_in(locale, key!("pill.quick_action"), &[("action", &name)])
        }
        None => i18n::text_in(locale, key!("pill.quick_choose"), &[]),
    }
}

/// Whether `button` is drawn as an icon-only square: Copy and Paste.
fn squared(button: &PillButton) -> bool {
    !is_action(button)
}

fn is_action(button: &PillButton) -> bool {
    matches!(button, PillButton::Action(_))
}

/// The service `button` belongs to ([`settings::service`]).
fn group(button: &PillButton) -> &'static str {
    settings::service(button.id())
}

/// The width of `title` in the theme's font at the titles' size, rounded up: the sum of each
/// char shaped alone, which kerning only narrows.
fn title_width(title: &str, metrics: &Metrics, cx: &App) -> f64 {
    toolcrab_ui::text_width(title, px(metrics.text as f32), cx).ceil()
}

/// The pill's view: its row as laid out. No `Debug`: its clicks hold the selected text.
pub struct PillView {
    buttons: Vec<Laid>,
    quick: Vec<QuickRow>,
    on: Option<QuickAction>,
    parts: Vec<Part>,
    close: SharedString,
    metrics: &'static Metrics,
    size: (f64, f64),
    header: SharedString,
    more: SharedString,
    pin: (SharedString, SharedString),
    /// The menus of the row's buttons ([`Layout::menus`]).
    opens: Vec<Menu>,
    /// The menu open, if any.
    opened: Option<Opened>,
    /// The side the pill's menus open on ([`Shown::menus`]): an open menu is drawn against the
    /// window's edge on that side and the row against the opposite edge, both from its left edge,
    /// so the row stays put while the window's frame and its view change a turn apart; the window
    /// holds its last picture to the same corner ([`held()`]).
    menus: CaretSide,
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

/// A menu open on the pill: which, and the row's and the menu's left edges from the window's
/// left edge, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opened {
    pub kind: MenuKind,
    pub row: f64,
    pub menu: f64,
}

impl Opened {
    /// The menu `kind` as placed at `placed`; `None` without a menu rect.
    pub fn at(kind: MenuKind, placed: &Placed) -> Option<Self> {
        let menu = placed.menu?;
        let frame = placed.frame;
        Some(Self {
            kind,
            row: placed.row.x - frame.x,
            menu: menu.x - frame.x,
        })
    }
}

impl PillView {
    pub fn new(layout: Layout, clicks: Clicks) -> Self {
        let mut view = Self {
            buttons: Vec::new(),
            quick: Vec::new(),
            on: None,
            parts: Vec::new(),
            close: SharedString::default(),
            metrics: layout.metrics,
            size: (0.0, 0.0),
            header: SharedString::default(),
            more: SharedString::default(),
            pin: Default::default(),
            opens: Vec::new(),
            opened: None,
            menus: CaretSide::Above,
            clicks: Rc::new(clicks),
            tips: Vec::new(),
            popup_tips: PopupTips::default(),
            countdown: Countdown {
                left: TIMEOUT,
                running: None,
            },
            turn: 0,
            still: false,
            #[cfg(test)]
            renders: 0,
        };
        view.lay(layout, None);
        view
    }

    /// Draws the pill as `layout` with the menu `opened` from now on; its clicks and its
    /// countdown stay.
    pub fn relay(&mut self, layout: Layout, opened: Option<Opened>, cx: &mut Context<Self>) {
        self.lay(layout, opened);
        cx.notify();
    }

    fn lay(&mut self, layout: Layout, opened: Option<Opened>) {
        self.buttons = layout.buttons;
        self.quick = layout.quick;
        self.on = layout.on;
        self.parts = layout.parts;
        self.close = layout.close;
        self.metrics = layout.metrics;
        self.size = layout.size;
        self.header = layout.header;
        self.more = layout.more;
        self.pin = layout.pin;
        self.opens = layout.menus;
        self.opened = opened;
        self.tips = layout.tips;
    }

    /// The quick menu: its header, then a row per quick action that can run, the one that is on
    /// checked; a click on a row switches the quick action ([`Clicks::toggle`]) and closes the
    /// menu.
    ///
    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    fn quick_menu(&self, cx: &App) -> gpui::Div {
        let metrics = self.metrics;
        let icon = |icon: Lucide| Icon::from(icon).size(px(metrics.icon as f32)).flex_none();
        let rows = self.quick.iter().map(|row| {
            let (clicks, action) = (self.clicks.clone(), row.action);
            let checked = self.on == Some(action);
            let selector = format!("pill-menu-title-{}", action.as_config());
            let holder = format!("pill-menu-{}", action.as_config());
            let button = Button::new(SharedString::from(format!(
                "pill-menu-{}",
                action.as_config()
            )))
            .ghost()
            .small()
            .w_full()
            .h(px(metrics.button as f32))
            .px(px(metrics.pad as f32))
            .accessibility_label(row.name.clone())
            .selected(checked)
            .child(
                h_flex()
                    .w_full()
                    .gap(px(metrics.icon_gap as f32))
                    .child(icon(action.icon()))
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(move || selector)
                            .whitespace_nowrap()
                            .text_size(px(metrics.text as f32))
                            .child(row.name.clone()),
                    )
                    .child(
                        div()
                            .size(px(metrics.icon as f32))
                            .flex_none()
                            .ml_auto()
                            .when(checked, |holder| {
                                holder
                                    .debug_selector(|| "pill-check".into())
                                    .child(icon(Lucide::Check))
                            }),
                    ),
            )
            .on_first_click(move |_, _, cx| clicks.toggle(action, cx));
            div().debug_selector(move || holder).child(button)
        });
        menu_surface(&self.header, metrics, cx).children(rows)
    }

    /// The "…" menu of `service`: its header, then a row per ready action of the service in rank
    /// order. A click on its name runs it as its button does ([`Clicks::click`]); the pin at its
    /// end, selected while the action is a button of the row, shows or hides that button
    /// ([`Clicks::pin`]), the menu staying open.
    fn more_menu(&self, service: &'static str, cx: &App) -> gpui::Div {
        let metrics = self.metrics;
        let icon = |icon: Lucide| Icon::from(icon).size(px(metrics.icon as f32)).flex_none();
        let rows = || more_rows(&self.buttons, &self.parts, service);
        let actions: Rc<[&'static str]> = rows().map(|(laid, _)| laid.button.id()).collect();
        let rows = rows().map(|(laid, pinned)| {
            let (clicks, button) = (self.clicks.clone(), laid.button.clone());
            let id = button.id();
            let title = format!("pill-menu-title-{id}");
            let name = Button::new(SharedString::from(format!("pill-menu-{id}")))
                .ghost()
                .small()
                .flex_1()
                .h(px(metrics.button as f32))
                .px(px(metrics.pad as f32))
                .accessibility_label(laid.title.clone())
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(metrics.icon_gap as f32))
                        .child(icon(button.icon()))
                        .child(
                            div()
                                .flex_none()
                                .debug_selector(move || title)
                                .whitespace_nowrap()
                                .text_size(px(metrics.text as f32))
                                .child(laid.title.clone()),
                        ),
                )
                .on_first_click(move |_, _, cx| clicks.click(&button, cx));
            let (clicks, actions) = (self.clicks.clone(), actions.clone());
            let label = if pinned { &self.pin.1 } else { &self.pin.0 };
            let holder = format!("pill-pin-{id}");
            let pin = div().flex_none().debug_selector(move || holder).child(
                square(format!("pill-pin-{id}"), Lucide::Pin, label, metrics)
                    .selected(pinned)
                    .on_first_click(move |_, _, cx| clicks.pin(&actions, id, service, cx)),
            );
            let row = format!("pill-menu-{id}");
            h_flex()
                .w_full()
                .gap(px(metrics.gap as f32))
                .debug_selector(move || row)
                .child(name)
                .child(pin)
        });
        menu_surface(&self.more, metrics, cx).children(rows)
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
    /// Standing at this part of [`TIMEOUT`].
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

/// A menu of the pill, drawn as `pill-menu`, with its `header` as its first row.
fn menu_surface(header: &SharedString, metrics: &Metrics, cx: &App) -> gpui::Div {
    let header = div()
        .h(px(metrics.button as f32))
        .px(px(metrics.pad as f32))
        .flex()
        .items_center()
        .text_size(px(metrics.text as f32))
        .text_color(cx.theme().muted_foreground)
        .child(
            div()
                .flex_none()
                .debug_selector(|| "pill-menu-header".into())
                .whitespace_nowrap()
                .child(header.clone()),
        );
    toolcrab_ui::popup_surface(
        div()
            .debug_selector(|| "pill-menu".into())
            .flex()
            .flex_col()
            .p(px(metrics.gap as f32)),
        px(metrics.radius as f32),
        cx,
    )
    .child(header)
}

/// An icon-only square button of `metrics`, labelled; its tooltip is the pill's ([`tipped`]).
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
        let tip_at = |at: usize| {
            let before = self.parts[..at]
                .iter()
                .filter(|part| !matches!(part, Part::Divider(_)))
                .count();
            &self.tips[before]
        };
        let tip = |at: usize| tipped(tip_at(at), &self.popup_tips);
        let parts = self
            .parts
            .iter()
            .enumerate()
            .map(|(place, part)| match *part {
                Part::Button(at) if squared(&self.buttons[at].button) => {
                    let laid = &self.buttons[at];
                    let (clicks, button) = (self.clicks.clone(), laid.button.clone());
                    tip(place)
                        .child(
                            square(button.id().into(), button.icon(), &laid.title, metrics)
                                .disabled(!button.enabled())
                                .on_first_click(move |_, _, cx| clicks.click(&button, cx)),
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
                    tip(place)
                        .child(
                            Button::new(laid.button.id())
                                .ghost()
                                .small()
                                .h(px(metrics.button as f32))
                                .w(px(laid.width as f32))
                                .px(px(metrics.pad as f32))
                                .accessibility_label(laid.title.clone())
                                .child(content)
                                .on_first_click(move |_, _, cx| clicks.click(&button, cx)),
                        )
                        .into_any_element()
                }
                Part::Divider(before) => divider(before, metrics, cx).into_any_element(),
                Part::More(service) => {
                    let clicks = self.clicks.clone();
                    let kind = MenuKind::More(service);
                    let open = self.opened.is_some_and(|opened| opened.kind == kind);
                    let tip = tip_at(place);
                    tipped(tip, &self.popup_tips)
                        .child(
                            square(tip.id.to_string(), Lucide::Ellipsis, &self.more, metrics)
                                .on_first_click(move |_, _, _| {
                                    clicks.menu((!open).then_some(kind));
                                }),
                        )
                        .into_any_element()
                }
                Part::Quick => {
                    let clicks = self.clicks.clone();
                    let open = self
                        .opened
                        .is_some_and(|opened| opened.kind == MenuKind::Quick);
                    let tip = tip_at(place);
                    let icon = |icon: Lucide| Icon::from(icon).size(px(metrics.icon as f32));
                    let zap = match self.on {
                        Some(_) => icon(Lucide::Zap),
                        None => icon(Lucide::Zap).text_color(theme.muted_foreground),
                    };
                    tipped(tip, &self.popup_tips)
                        .child(
                            Button::new(QUICK)
                                .ghost()
                                .small()
                                .w(px(quick_width(self.on.is_some(), metrics) as f32))
                                .h(px(metrics.button as f32))
                                .p_0()
                                .accessibility_label(tip.text.clone())
                                .selected(self.on.is_some())
                                .child(
                                    h_flex()
                                        .gap(px(metrics.icon_gap as f32))
                                        .child(zap)
                                        .children(self.on.map(|action| icon(action.icon()))),
                                )
                                .on_first_click(move |_, _, _| {
                                    clicks.menu((!open).then_some(MenuKind::Quick));
                                }),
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
                    tip(place)
                        .relative()
                        .child(
                            square(CLOSE.into(), Lucide::X, &self.close, metrics)
                                .on_first_click(move |_, _, _| clicks.dismiss()),
                        )
                        .child(ring)
                        .into_any_element()
                }
            });
        let row = toolcrab_ui::popup_surface(
            h_flex()
                .p(px(metrics.gap as f32))
                .gap(px(metrics.gap as f32)),
            px(metrics.radius as f32),
            cx,
        )
        .debug_selector(|| "pill-row".into())
        .children(parts);
        let at = |element: gpui::Div, left: f64, top: bool, (width, height): (f64, f64)| {
            let element = element
                .absolute()
                .left(px(left as f32))
                .w(px(width as f32))
                .h(px(height as f32));
            if top {
                element.top_0()
            } else {
                element.bottom_0()
            }
        };
        let menus_on_top = self.menus == CaretSide::Above;
        let (row_at, menu) = match self.opened {
            Some(opened) => {
                let size = self
                    .opens
                    .iter()
                    .find(|menu| menu.kind == opened.kind)
                    .map_or((0.0, 0.0), |menu| menu.size);
                let menu = match opened.kind {
                    MenuKind::Quick => self.quick_menu(cx),
                    MenuKind::More(service) => self.more_menu(service, cx),
                };
                let menu = at(menu, opened.menu, menus_on_top, size);
                (opened.row, Some(menu))
            }
            None => (0.0, None),
        };
        div()
            .size_full()
            .relative()
            .child(at(row, row_at, !menus_on_top, self.size))
            .children(menu)
    }
}

/// The corner of the pill's window its row is drawn against while its menus open on `menus`, where
/// the window keeps its last picture while its frame changes.
fn held(menus: CaretSide) -> Held {
    match menus {
        CaretSide::Above => Held::BottomLeft,
        CaretSide::Below => Held::TopLeft,
    }
}

/// The pill in its window.
pub struct WindowSink {
    popup: PopupWindow,
    /// The tooltips of the pill shown.
    tips: PopupTips,
    board: OpenBoard,
    /// What the last [`PillSink::shape`] or [`PillSink::reshape`] laid out, for the
    /// [`PillSink::show`] or [`PillSink::place`] that follows it, with the menu that a reshape laid
    /// out.
    laid: Option<Layout>,
    menu: Option<MenuKind>,
    /// Where the pill shown was selected, and the side away from it, for [`PillSink::reshape`] and
    /// [`PillSink::place`].
    editability: Editability,
    away: CaretSide,
    /// The view of the pill shown, told its countdown.
    view: Option<Entity<PillView>>,
    /// Whether the system asks for reduced motion now.
    reduce_motion: fn() -> bool,
    /// Whether Paste is enabled now at a place of this editability
    /// ([`toolcrab_ui::paste::pastes`]).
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
            menu: None,
            editability: Editability::Unknown,
            away: CaretSide::Above,
            view: None,
            reduce_motion: toolcrab_platform::reduce_motion,
            pastes: toolcrab_ui::paste::system_pastes,
            paste: act::system_paste(),
        }
    }

    /// The layout of the pill now for a selection where it is `editability`: its buttons, those
    /// pinned and the quick action, in the current language and the size set.
    fn layout_now(&self, editability: Editability, cx: &App) -> Layout {
        let paste = (self.pastes)(editability);
        let buttons = act::buttons(registered_actions(cx), paste, cx);
        let settings = settings::read(cx);
        let quick = act::quick_action(cx);
        layout(
            buttons,
            act::toggles(cx),
            quick,
            &settings.pinned,
            &i18n::locale(),
            settings.button_size.metrics(),
            cx,
        )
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
            menus: shown.menus,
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
            menu_height: layout.menu_height(),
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
        (self.editability, self.away) = (shown.origin.editability, shown.away);
        self.tips.set_body(Some((shown.frame, shown.away)), cx);
        self.popup.hold(held(shown.menus));
        self.popup.show(shown.frame, view.into(), "pill", cx);
        log_shown(&shown);
    }

    fn reshape(&mut self, menu: Option<MenuKind>, cx: &App) -> Option<Reshaped> {
        self.view.as_ref()?;
        let layout = self.layout_now(self.editability, cx);
        let reshaped = Reshaped {
            size: layout.size,
            menu: menu
                .and_then(|kind| layout.menu(kind))
                .map(|menu| (menu.span, menu.size)),
        };
        self.menu = menu.filter(|_| reshaped.menu.is_some());
        self.laid = Some(layout);
        Some(reshaped)
    }

    fn place(&mut self, placed: Placed, cx: &mut App) {
        let (Some(view), Some(layout)) = (self.view.clone(), self.laid.take()) else {
            return;
        };
        let opened = self.menu.and_then(|kind| Opened::at(kind, &placed));
        view.update(cx, |view, cx| view.relay(layout, opened, cx));
        let body = opened.is_none().then_some((placed.row, self.away));
        self.tips.set_body(body, cx);
        self.popup.show(placed.frame, view.into(), "pill", cx);
    }

    /// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
    fn countdown(&mut self, countdown: Countdown, cx: &mut App) {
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

    use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, point};
    use toolcrab_core::Settings;
    use toolcrab_core::selection::CopiedState;
    use toolcrab_core::testing::{capture_logs, logged, logged_here};
    use toolcrab_platform::{CaretSide, ScreenRect};
    use toolcrab_ui::testing::register;

    use super::super::test_support::{
        Runs, Writes, action, clicked, clicks, install_host, offer, origin, stored, text_source,
    };
    use super::*;
    use crate::settings_window::agents_page::tests::click;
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
    fn the_row_starts_with_copy_then_paste_then_the_pinned_actions_and_their_more_button_after_one_divider(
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
            let laid = layout(
                buttons,
                Vec::new(),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            );
            let ids: Vec<&str> = laid.buttons.iter().map(|laid| laid.button.id()).collect();
            assert_eq!(ids, [act::COPY, act::PASTE, "a.read", "a.more"]);
            assert_eq!(
                laid.parts,
                [
                    Part::Button(0),
                    Part::Button(1),
                    Part::Divider("a.read"),
                    Part::Button(2),
                    Part::More("a"),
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
                    layout(
                        row(paste, &ready, &runs, cx),
                        Vec::new(),
                        QuickAction::Nothing,
                        &[],
                        "en",
                        metrics,
                        cx,
                    )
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
            let laid = cx.update(|cx| {
                layout(
                    row(true, &ready, &runs, cx),
                    Vec::new(),
                    QuickAction::Nothing,
                    &[],
                    "en",
                    metrics,
                    cx,
                )
            });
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
                QuickAction::Nothing,
                &[],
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
            let one = layout(
                vec![PillButton::Copy],
                Vec::new(),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            );
            let two = layout(
                three_buttons(&ready, &runs),
                Vec::new(),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            );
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
            let laid = cx.update(|cx| {
                layout(
                    three_buttons(&ready, &runs),
                    toggles,
                    QuickAction::Nothing,
                    &[],
                    locale,
                    metrics,
                    cx,
                )
            });
            let size = laid.size;
            let widths: Vec<f64> = laid.buttons.iter().map(|laid| laid.width).collect();
            for button in &laid.buttons {
                assert_ne!(button.title.as_ref(), button.button.title_key(), "{locale}");
            }
            let close_key = key!("menus.window.close");
            assert_ne!(laid.close.as_ref(), close_key, "{locale}");
            assert_eq!(laid.quick.len(), 2);
            for row in &laid.quick {
                assert_ne!(row.name.as_ref(), row.action.label_key(), "{locale}");
            }
            assert_ne!(laid.header.as_ref(), key!("pill.quick_header"), "{locale}");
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
            for selector in ["pill-pill.quick", "pill-pill.close"] {
                let bounds = window.debug_bounds(selector).expect("drawn");
                let side = (bounds.size.width, bounds.size.height);
                let side = (f64::from(f32::from(side.0)), f64::from(f32::from(side.1)));
                assert_eq!(
                    side,
                    (metrics.button, metrics.button),
                    "{locale}: {selector}"
                );
            }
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
    fn the_real_row_with_every_action_pinned_keeps_its_order_and_titles_and_fits_the_narrowest_screen_in_every_language_and_size(
        cx: &mut TestAppContext,
    ) {
        use toolcrab_text::ui_contract::{summarize, translate};
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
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
        let both = [translate::ID, summarize::ID].map(String::from);
        for (locale, metrics) in i18n::available()
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let laid = cx.update(|cx| {
                layout(
                    buttons.clone(),
                    toggles.clone(),
                    QuickAction::Nothing,
                    &both,
                    locale,
                    metrics,
                    cx,
                )
            });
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
            for id in ["pill.copy", "pill.paste", summarize::ID, "pill.more.text"] {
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
        let table: [(&[&'static str], &[&'static str]); 6] = [
            (&["a.x"], &[]),
            (&["a.x", "a.y"], &[]),
            (&["a.x", "b.y"], &["b.y"]),
            (&["a.x", "b.y", "c.z"], &["b.y", "c.z"]),
            (&["a.x", "b.y", "a.z"], &["b.y"]),
            (&[act::COPY, act::PASTE], &[]),
        ];
        cx.update(|cx| {
            gpui_component::init(cx);
            for (ids, apart) in table {
                for metrics in [&COMPACT, &LARGE] {
                    let laid = layout(
                        row(ids),
                        Vec::new(),
                        QuickAction::Nothing,
                        &[],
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
                    let drawn: Vec<f64> = laid
                        .parts
                        .iter()
                        .filter_map(|part| match part {
                            Part::Button(at) => Some(laid.buttons[*at].width),
                            Part::More(_) | Part::Close => Some(metrics.button),
                            _ => None,
                        })
                        .collect();
                    let bare = drawn.iter().sum::<f64>()
                        + (drawn.len() + 1) as f64 * metrics.gap
                        + 2.0 * BORDER;
                    let own = laid.size.0 - bare;
                    let expected = (apart.len() + 1) as f64 * (DIVIDER + metrics.gap);
                    assert!((own - expected).abs() < 1.0, "{ids:?}: {own} {expected}");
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

    /// The quick action now laid out for `three_buttons` and, when `open`, its quick menu open,
    /// both at the window's left edge.
    fn quick_laid(
        open: bool,
        ready: &Rc<Cell<bool>>,
        runs: &Runs,
        cx: &App,
    ) -> (Layout, Option<Opened>) {
        let quick = act::quick_action(cx);
        let laid = layout(
            three_buttons(ready, runs),
            act::toggles(cx),
            quick,
            &[],
            "en",
            &COMPACT,
            cx,
        );
        let opened = open.then_some(Opened {
            kind: MenuKind::Quick,
            row: 0.0,
            menu: 0.0,
        });
        (laid, opened)
    }

    /// The pill of `quick_laid` in a window holding its row and its open menu below it.
    fn quick_pill<'a>(
        clicks: Clicks,
        open: bool,
        ready: &Rc<Cell<bool>>,
        runs: &Runs,
        cx: &'a mut TestAppContext,
    ) -> (Entity<PillView>, &'a mut VisualTestContext) {
        let (laid, opened) = cx.update(|cx| quick_laid(open, ready, runs, cx));
        windowed(laid, opened, clicks, cx)
    }

    /// The pill laid out as `laid`, the menu `opened` open, in a window holding its row and that
    /// menu below it.
    fn windowed(
        laid: Layout,
        opened: Option<Opened>,
        clicks: Clicks,
        cx: &mut TestAppContext,
    ) -> (Entity<PillView>, &mut VisualTestContext) {
        let menu = opened.and_then(|opened| Some((opened, laid.menu(opened.kind)?.size)));
        let size = match menu {
            Some((opened, menu)) => (
                laid.size.0.max(opened.menu + menu.0),
                laid.size.1 + super::super::menu::GAP + menu.1,
            ),
            None => laid.size,
        };
        let pill = cx.new(|_| PillView {
            opened,
            menus: CaretSide::Below,
            ..PillView::new(laid, clicks)
        });
        let (_, window) = cx.add_window_view(|_, _| Frame {
            size,
            pill: pill.clone(),
        });
        window.run_until_parked();
        (pill, window)
    }

    fn quick_host(ready: &Rc<Cell<bool>>, runs: &Runs, read: bool, cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            install_host(cx);
            if read {
                register(vec![action(read_given::ID, ready, runs)], cx);
            }
        });
    }

    fn menu_asked(
        receiver: &mut futures::channel::mpsc::UnboundedReceiver<super::super::Msg>,
    ) -> Vec<Option<MenuKind>> {
        std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|msg| match msg {
                super::super::Msg::Menu(menu) => menu,
                _ => panic!("not a menu"),
            })
            .collect()
    }

    #[gpui::test]
    fn a_menu_row_click_switches_the_quick_action_closes_the_menu_and_leaves_the_pill_to_act(
        cx: &mut TestAppContext,
    ) {
        capture_logs();
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        quick_host(&ready, &runs, false, cx);
        let (pill, window) = quick_pill(clicks, true, &ready, &runs, cx);
        let rows = window.update(|_, cx| pill.read(cx).quick.len());
        assert_eq!(rows, 1, "Copy, with the Clipboard module on");
        click_on(window, "pill-menu-copy");
        assert_eq!(selected_quick_action(window), QuickAction::Copy);
        assert_eq!(menu_asked(&mut receiver), [None], "the menu closes");
        click_on(window, "pill-menu-copy");
        assert_eq!(selected_quick_action(window), QuickAction::Nothing);
        assert_eq!(
            menu_asked(&mut receiver),
            [None],
            "no Clicked, the pill stays"
        );
        let word = |word: &str| ("selection.quick_action".to_owned(), serde_json::json!(word));
        assert_eq!(
            window.update(|_, cx| stored(cx)),
            [word("copy"), word("nothing")]
        );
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
    fn a_menu_row_click_asks_for_the_menu_closed_only_after_the_setting_is_stored(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        quick_host(&ready, &runs, false, cx);
        cx.update(|cx| {
            clicks.toggle(QuickAction::Copy, cx);
            assert!(receiver.try_recv().is_err(), "nothing asked in the click");
            assert!(stored(cx).is_empty(), "nothing stored in the click");
        });
        cx.run_until_parked();
        let stored = cx.update(|cx| stored(cx));
        assert_eq!(
            stored,
            [(
                "selection.quick_action".to_owned(),
                serde_json::json!("copy")
            )]
        );
        assert_eq!(menu_asked(&mut receiver), [None], "asked once, after");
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
    fn the_menu_rows_take_turns_and_a_click_on_the_checked_one_turns_it_off(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        quick_host(&ready, &runs, true, cx);
        let (pill, window) = quick_pill(clicks, true, &ready, &runs, cx);
        let names: Vec<String> = window.update(|_, cx| {
            pill.read(cx)
                .quick
                .iter()
                .map(|row| row.name.to_string())
                .collect()
        });
        assert_eq!(
            names,
            ["Copy", "Read aloud"],
            "only the quick actions that can run"
        );
        assert!(window.debug_bounds("pill-check").is_none(), "none checked");
        let (copy, read) = ("pill-menu-copy", "pill-menu-read_aloud");
        for (selector, then) in [
            (read, QuickAction::ReadAloud),
            (copy, QuickAction::Copy),
            (copy, QuickAction::Nothing),
            (read, QuickAction::ReadAloud),
            (read, QuickAction::Nothing),
        ] {
            click_on(window, selector);
            assert_eq!(selected_quick_action(window), then, "{selector}");
            window.update(|_, cx| {
                let (laid, opened) = quick_laid(true, &ready, &runs, cx);
                pill.update(cx, |view, cx| view.relay(laid, opened, cx));
            });
            window.run_until_parked();
            let check = window.debug_bounds("pill-check");
            match then {
                QuickAction::Nothing => assert!(check.is_none(), "{selector}"),
                _ => {
                    let row = window.debug_bounds(selector).expect("drawn");
                    assert!(
                        row.contains(&check.expect("checked").center()),
                        "{selector}"
                    );
                }
            }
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
        assert_eq!(
            menu_asked(&mut receiver),
            [None; 5],
            "no Clicked, the pill stays"
        );
        assert!(runs.borrow().is_empty(), "nothing is read by itself");
        assert!(board.written().is_empty());
    }

    #[gpui::test]
    fn the_row_ends_with_the_quick_button_and_close_and_has_none_while_no_quick_action_can_run(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let ends = |toggles: Vec<QuickAction>| {
                let laid = layout(
                    three_buttons(&ready, &runs),
                    toggles,
                    QuickAction::Copy,
                    &[],
                    "en",
                    &COMPACT,
                    cx,
                );
                laid.parts[laid.parts.len() - 4..].to_vec()
            };
            assert_eq!(
                ends(vec![QuickAction::Copy]),
                [
                    Part::Divider(QUICK),
                    Part::Quick,
                    Part::Divider(CLOSE),
                    Part::Close
                ]
            );
            assert_eq!(
                ends(Vec::new()),
                [
                    Part::Divider("a.read"),
                    Part::Button(2),
                    Part::Divider(CLOSE),
                    Part::Close
                ],
                "no ⚡ button"
            );
        });
    }

    #[gpui::test]
    fn the_quick_button_is_a_square_while_off_and_one_selected_button_with_the_actions_icon_while_on(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let both = vec![QuickAction::Copy, QuickAction::ReadAloud];
            let quick = |toggles: Vec<QuickAction>, quick: QuickAction| {
                let laid = layout(
                    three_buttons(&ready, &runs),
                    toggles,
                    quick,
                    &[],
                    "en",
                    &COMPACT,
                    cx,
                );
                let tip = laid.tips[laid.buttons.len()].clone();
                (laid.on, tip.span.1, tip.text.to_string(), laid.size.0)
            };
            let choose = "Choose what happens at every selection";
            let off = quick(both.clone(), QuickAction::Nothing);
            assert_eq!(
                (off.0, off.1, off.2.as_str()),
                (None, COMPACT.button, choose)
            );
            let on = quick(both.clone(), QuickAction::Copy);
            let wide = 2.0 * (COMPACT.pad + COMPACT.icon) + COMPACT.icon_gap;
            assert_eq!(
                (on.0, on.1, on.2.as_str()),
                (Some(QuickAction::Copy), wide, "Copy every selection")
            );
            assert_eq!(
                on.3 - off.3,
                (wide - COMPACT.button).ceil(),
                "only it grows"
            );
            let gone = quick(vec![QuickAction::Copy], QuickAction::ReadAloud);
            assert_eq!(
                (gone.0, gone.2.as_str()),
                (None, choose),
                "an action that cannot run"
            );
        });
    }

    #[gpui::test]
    fn a_click_on_the_quick_button_opens_its_menu_and_changes_nothing_else_and_a_second_closes_it(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        quick_host(&ready, &runs, false, cx);
        for (open, asked) in [(false, Some(MenuKind::Quick)), (true, None)] {
            let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
            let (pill, window) = quick_pill(clicks, open, &ready, &runs, cx);
            assert_eq!(window.debug_bounds("pill-menu").is_some(), open);
            click_on(window, "pill-pill.quick");
            assert_eq!(menu_asked(&mut receiver), [asked], "{open}");
            assert!(
                window.update(|_, cx| stored(cx)).is_empty(),
                "the setting as it was"
            );
            assert_eq!(selected_quick_action(window), QuickAction::Nothing);
            assert!(!window.update(|_, cx| pill.read(cx).clicks.acted.get()));
        }
        assert!(board.written().is_empty());
    }

    /// Read aloud, Translate and Summarize as fakes of their ids, ready while `ready` holds,
    /// after Copy and Paste.
    fn text_buttons(ready: &Rc<Cell<bool>>, runs: &Runs, cx: &App) -> Vec<PillButton> {
        act::buttons(
            vec![
                action(read_given::ID, ready, runs),
                action("text.translate", ready, runs),
                action("text.summarize", ready, runs),
            ],
            true,
            cx,
        )
    }

    const MORE_TEXT: MenuKind = MenuKind::More("text");

    fn ids(pinned: &[&str]) -> Vec<String> {
        pinned.iter().map(|id| id.to_string()).collect()
    }

    /// The row of `buttons` with `pinned`, by its parts' ids: `|` a divider, `…` a "…" button.
    fn row_of(buttons: Vec<PillButton>, pinned: &[&str], cx: &App) -> Vec<String> {
        let laid = layout(
            buttons,
            Vec::new(),
            QuickAction::Nothing,
            &ids(pinned),
            "en",
            &COMPACT,
            cx,
        );
        laid.parts
            .iter()
            .map(|part| match part {
                Part::Button(at) => laid.buttons[*at].button.id().to_owned(),
                Part::Divider(_) => "|".to_owned(),
                Part::More(service) => format!("…{service}"),
                Part::Quick => "⚡".to_owned(),
                Part::Close => "×".to_owned(),
            })
            .collect()
    }

    #[gpui::test]
    fn the_row_shows_a_services_pinned_actions_then_its_more_button_and_a_lone_action_without_one(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            let head = ["pill.copy", "pill.paste", "|", read_given::ID, "|"];
            let tail = ["|", "×"];
            for (pinned, shown) in [
                (&[][..], &["text.translate", "…text"][..]),
                (&["other.x", "text.gone"], &["text.translate", "…text"]),
                (
                    &["text.summarize", "text.translate"],
                    &["text.translate", "text.summarize", "…text"],
                ),
                (&["text.summarize"], &["text.summarize", "…text"]),
            ] {
                let row: Vec<&str> = head.iter().chain(shown).chain(&tail).copied().collect();
                assert_eq!(row_of(text_buttons(&ready, &runs, cx), pinned, cx), row);
            }
            let lone = act::buttons(vec![action("text.translate", &ready, &runs)], true, cx);
            assert_eq!(
                row_of(lone, &[], cx),
                ["pill.copy", "pill.paste", "|", "text.translate", "|", "×"],
                "one ready action: no menu"
            );
            let one_ready = Rc::new(Cell::new(false));
            let buttons = act::buttons(
                vec![
                    action("text.translate", &one_ready, &runs),
                    action("text.summarize", &ready, &runs),
                ],
                true,
                cx,
            );
            assert_eq!(
                row_of(buttons, &[], cx),
                ["pill.copy", "pill.paste", "|", "text.summarize", "|", "×"],
                "the other not ready: no menu"
            );
        });
    }

    /// The pill of `text_buttons` with `pinned`, its "…" menu open when `open`.
    fn more_pill<'a>(
        clicks: Clicks,
        open: bool,
        pinned: &[&str],
        ready: &Rc<Cell<bool>>,
        runs: &Runs,
        cx: &'a mut TestAppContext,
    ) -> (Entity<PillView>, &'a mut VisualTestContext) {
        let laid = cx.update(|cx| {
            layout(
                text_buttons(ready, runs, cx),
                act::toggles(cx),
                QuickAction::Nothing,
                &ids(pinned),
                "en",
                &COMPACT,
                cx,
            )
        });
        let opened = open.then_some(Opened {
            kind: MORE_TEXT,
            row: 0.0,
            menu: 0.0,
        });
        windowed(laid, opened, clicks, cx)
    }

    #[gpui::test]
    fn a_click_on_more_opens_its_menu_and_changes_nothing_else_and_a_second_closes_it(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        quick_host(&ready, &runs, false, cx);
        for (open, asked) in [(false, Some(MORE_TEXT)), (true, None)] {
            let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
            let (pill, window) = more_pill(clicks, open, &[], &ready, &runs, cx);
            assert_eq!(window.debug_bounds("pill-menu").is_some(), open);
            click_on(window, "pill-pill.more.text");
            assert_eq!(menu_asked(&mut receiver), [asked], "{open}");
            assert!(window.update(|_, cx| stored(cx)).is_empty());
            assert!(!window.update(|_, cx| pill.read(cx).clicks.acted.get()));
        }
        assert!(runs.borrow().is_empty() && board.written().is_empty());
    }

    #[gpui::test]
    fn with_one_menu_open_a_click_on_the_other_menus_button_asks_for_that_one(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        quick_host(&ready, &runs, false, cx);
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let (pill, window) = more_pill(clicks, true, &[], &ready, &runs, cx);
        click_on(window, "pill-pill.quick");
        assert_eq!(menu_asked(&mut receiver), [Some(MenuKind::Quick)]);
        let laid = window.update(|_, cx| {
            layout(
                text_buttons(&ready, &runs, cx),
                act::toggles(cx),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            )
        });
        let quick = Opened {
            kind: MenuKind::Quick,
            row: 0.0,
            menu: 0.0,
        };
        pill.update(window, |pill, cx| pill.relay(laid, Some(quick), cx));
        window.run_until_parked();
        click_on(window, "pill-pill.more.text");
        assert_eq!(menu_asked(&mut receiver), [Some(MORE_TEXT)]);
    }

    #[gpui::test]
    fn the_more_menu_lists_the_services_ready_actions_with_the_pin_selected_on_the_pinned(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        for (pinned, selected) in [
            (&[][..], [true, false]),
            (&["text.summarize"], [false, true]),
            (&["text.translate", "text.summarize"], [true, true]),
        ] {
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (pill, window) = more_pill(clicks, true, pinned, &ready, &runs, cx);
            let rows: Vec<(&str, bool)> = window.update(|_, cx| {
                let pill = pill.read(cx);
                more_rows(&pill.buttons, &pill.parts, "text")
                    .map(|(laid, pinned)| (laid.button.id(), pinned))
                    .collect()
            });
            assert_eq!(
                rows,
                [
                    ("text.translate", selected[0]),
                    ("text.summarize", selected[1])
                ],
                "{pinned:?}"
            );
            for id in ["text.translate", "text.summarize"] {
                for drawn in ["pill-menu-title", "pill-pin"] {
                    let selector: &'static str = format!("{drawn}-{id}").leak();
                    assert!(window.debug_bounds(selector).is_some(), "{selector}");
                }
            }
            assert!(
                window
                    .debug_bounds("pill-menu-title-read_aloud.read_given")
                    .is_none()
            );
        }
    }

    #[gpui::test]
    fn a_click_on_a_menu_name_runs_that_action_as_its_button_and_closes_the_pill(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        let (clicks, mut receiver, _listener) =
            clicks(text_source("one two"), Writes::default().open());
        let (pill, window) = more_pill(clicks, true, &[], &ready, &runs, cx);
        assert!(
            window.debug_bounds("pill-text.summarize").is_none(),
            "not in the row"
        );
        click_on(window, "pill-menu-title-text.summarize");
        window.run_until_parked();
        assert!(
            clicked(&mut receiver),
            "the pill closes as after a button click"
        );
        assert!(window.update(|_, cx| pill.read(cx).clicks.acted.get()));
        assert_eq!(runs.borrow().len(), 1);
        assert_eq!(runs.borrow()[0].0, "one two");
        assert!(window.update(|_, cx| stored(cx)).is_empty());
    }

    #[gpui::test]
    fn a_click_on_a_pin_stores_the_list_once_runs_nothing_and_asks_for_the_same_menu(
        cx: &mut TestAppContext,
    ) {
        capture_logs();
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        let (clicks, mut receiver, _listener) =
            clicks(text_source("one two"), Writes::default().open());
        let (pill, window) = more_pill(clicks, true, &[], &ready, &runs, cx);
        click_on(window, "pill-pin-text.summarize");
        window.run_until_parked();
        let both = serde_json::json!(["text.translate", "text.summarize"]);
        assert_eq!(
            window.update(|_, cx| stored(cx)),
            [("selection.pinned".to_owned(), both)],
            "from the default: the fall-back and the new one"
        );
        assert_eq!(menu_asked(&mut receiver), [Some(MORE_TEXT)], "no Clicked");
        assert!(runs.borrow().is_empty(), "the pin runs nothing");
        assert!(!window.update(|_, cx| pill.read(cx).clicks.acted.get()));
        assert!(
            logged()
                .iter()
                .any(|line| line.contains("pins text.summarize"))
        );
    }

    #[gpui::test]
    fn a_pin_click_asks_for_the_menu_only_after_the_list_is_stored(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        quick_host(&ready, &runs, false, cx);
        let actions = ["text.translate", "text.summarize"];
        cx.update(|cx| {
            clicks.pin(&actions, "text.summarize", "text", cx);
            assert!(receiver.try_recv().is_err(), "nothing asked in the click");
            assert!(stored(cx).is_empty(), "nothing stored in the click");
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(settings::read(cx).pinned, actions, "stored first");
            assert_eq!(menu_asked(&mut receiver), [Some(MORE_TEXT)]);
            clicks.pin(&actions, "text.translate", "text", cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(
                settings::read(cx).pinned,
                ["text.summarize"],
                "the owner's case"
            );
        });
    }

    #[gpui::test]
    fn a_pin_click_on_the_fall_back_alone_unpins_it_and_it_still_shows(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, _receiver, _listener) = clicks(text_source("one two"), board.open());
        quick_host(&ready, &runs, false, cx);
        cx.update(|cx| {
            clicks.pin(
                &["text.translate", "text.summarize"],
                "text.translate",
                "text",
                cx,
            )
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let list = serde_json::json!([]);
            assert_eq!(stored(cx), [("selection.pinned".to_owned(), list)]);
            let row = row_of(text_buttons(&ready, &runs, cx), &[], cx);
            assert!(row.iter().any(|id| id == "text.translate"), "{row:?}");
        });
    }

    #[gpui::test]
    fn a_pin_click_stores_the_list_without_an_id_the_registry_does_not_know(
        cx: &mut TestAppContext,
    ) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, _receiver, _listener) = clicks(text_source("one two"), board.open());
        quick_host(&ready, &runs, false, cx);
        cx.update(|cx| {
            crate::settings::update(cx, |settings| {
                settings.set_key(
                    toolcrab_clipboard::SELECTION,
                    "pinned",
                    vec!["from_a_newer.version".to_string()],
                )
            });
            let actions = ["text.translate", "text.summarize"];
            clicks.pin(&actions, "text.summarize", "text", cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let list = serde_json::json!(["text.translate", "text.summarize"]);
            let specs = crate::settings_commands::all(&[]);
            let spec = toolcrab_core::setting::find(&specs, "selection.pinned").unwrap();
            assert_eq!(toolcrab_core::setting::validate(spec, &list), Ok(()));
            assert_eq!(stored(cx), [("selection.pinned".to_owned(), list)]);
        });
    }

    #[gpui::test]
    fn the_window_sinks_row_shows_the_stored_pinned_text_actions(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            register(
                vec![
                    action("text.translate", &ready, &runs),
                    action("text.summarize", &ready, &runs),
                ],
                cx,
            );
            for (pinned, shown_id, hidden) in [
                (
                    vec!["text.summarize".to_string()],
                    "text.summarize",
                    "text.translate",
                ),
                (Vec::new(), "text.translate", "text.summarize"),
            ] {
                let mut config = Settings::default();
                config.set_key(toolcrab_clipboard::SELECTION, "pinned", pinned.clone());
                crate::settings::store_for_test(cx, config);
                let mut sink = WindowSink::new(Writes::default().open());
                let view = sink.view(&shown(text_source("x")), &engine, &inbox, &events, cx);
                let row: Vec<&str> = view
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        Part::Button(at) => Some(view.buttons[*at].button.id()),
                        _ => None,
                    })
                    .collect();
                assert!(row.contains(&shown_id), "{pinned:?}: {row:?}");
                assert!(!row.contains(&hidden), "{pinned:?}: {row:?}");
            }
        });
    }

    #[gpui::test]
    fn the_more_menu_fits_every_language_in_both_sizes(cx: &mut TestAppContext) {
        use toolcrab_text::ui_contract::{summarize, translate};
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
        });
        let real = |id, title_key, icon| SelectionAction {
            title_key,
            icon,
            ..action(id, &ready, &runs)
        };
        let actions = vec![
            real(translate::ID, translate::TITLE_KEY, translate::ICON),
            real(summarize::ID, summarize::TITLE_KEY, summarize::ICON),
        ];
        for (locale, metrics) in i18n::available()
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let laid = cx.update(|cx| {
                layout(
                    act::buttons(actions.clone(), true, cx),
                    Vec::new(),
                    QuickAction::Nothing,
                    &[],
                    locale,
                    metrics,
                    cx,
                )
            });
            let menu = laid.menu(MORE_TEXT).expect("a menu").size;
            let opened = Opened {
                kind: MORE_TEXT,
                row: 0.0,
                menu: 0.0,
            };
            let size = (laid.size.0.max(menu.0), laid.size.1 + menu.1);
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView {
                    opened: Some(opened),
                    menus: CaretSide::Below,
                    ..PillView::new(laid, clicks)
                }),
            });
            window.run_until_parked();
            let drawn = window.debug_bounds("pill-menu").expect("drawn");
            assert_eq!(f64::from(f32::from(drawn.size.width)), menu.0, "{locale}");
            let inner = drawn.right() - px((BORDER + metrics.gap) as f32);
            let header = window.debug_bounds("pill-menu-header").expect("drawn");
            let padded = inner - px(metrics.pad as f32);
            assert!(header.right() <= padded, "{locale}: the header cut");
            let first = header.left() + px((metrics.icon + metrics.icon_gap) as f32);
            for id in [translate::ID, summarize::ID] {
                let title: &'static str = format!("pill-menu-title-{id}").leak();
                let title = window.debug_bounds(title).expect("drawn");
                assert!(
                    (title.left() - first).abs() < px(0.01),
                    "{locale}: {id} starts at {:?}, not {first:?}",
                    title.left()
                );
            }
            for id in [translate::ID, summarize::ID] {
                let title: &'static str = format!("pill-menu-title-{id}").leak();
                let pin: &'static str = format!("pill-pin-{id}").leak();
                let (title, pin) = (
                    window.debug_bounds(title).expect("drawn"),
                    window.debug_bounds(pin).expect("drawn"),
                );
                assert!(
                    title.right() + px((metrics.pad + metrics.gap) as f32) <= pin.left(),
                    "{locale}: {id} cut"
                );
                assert!(
                    pin.right() <= inner + px(0.5),
                    "{locale}: {id}'s pin inside"
                );
            }
        }
    }

    #[gpui::test]
    fn the_quick_menu_fits_every_language_in_both_sizes(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
        });
        for (locale, metrics) in i18n::available()
            .iter()
            .flat_map(|locale| [(locale, &COMPACT), (locale, &LARGE)])
        {
            let toggles = vec![QuickAction::Copy, QuickAction::ReadAloud];
            let laid = cx.update(|cx| {
                layout(
                    three_buttons(&ready, &runs),
                    toggles,
                    QuickAction::Copy,
                    &[],
                    locale,
                    metrics,
                    cx,
                )
            });
            let menu = laid.menu(MenuKind::Quick).expect("a menu").size;
            let opened = Opened {
                kind: MenuKind::Quick,
                row: 0.0,
                menu: 0.0,
            };
            let size = (laid.size.0.max(menu.0), laid.size.1 + menu.1);
            let (clicks, _receiver, _listener) =
                clicks(text_source("one two"), Writes::default().open());
            let (_, window) = cx.add_window_view(|_, cx| Frame {
                size,
                pill: cx.new(|_| PillView {
                    opened: Some(opened),
                    menus: CaretSide::Below,
                    ..PillView::new(laid, clicks)
                }),
            });
            window.run_until_parked();
            let drawn = window.debug_bounds("pill-menu").expect("drawn");
            assert_eq!(f64::from(f32::from(drawn.size.width)), menu.0, "{locale}");
            let right = drawn.right() - px((BORDER + metrics.gap + metrics.pad) as f32);
            for title in [
                "pill-menu-header",
                "pill-menu-title-copy",
                "pill-menu-title-read_aloud",
            ] {
                let bounds = window.debug_bounds(title).expect("drawn");
                assert!(bounds.right() <= right, "{locale}: {title} cut");
            }
            let header = window.debug_bounds("pill-menu-header").expect("drawn");
            let first = header.left() + px((metrics.icon + metrics.icon_gap) as f32);
            let lefts = ["pill-menu-title-copy", "pill-menu-title-read_aloud"]
                .map(|title| window.debug_bounds(title).expect("drawn").left());
            for left in lefts {
                assert!(
                    (left - first).abs() < px(0.01),
                    "{locale}: a name starts at {left:?}, not {first:?}"
                );
            }
            assert_eq!(lefts[0], lefts[1], "{locale}: the names' column");
            let check = window.debug_bounds("pill-check").expect("Copy checked");
            assert!(
                (check.right() - right).abs() < px(0.01),
                "{locale}: the check ends at {:?}, not {right:?}",
                check.right()
            );
            let copy = window.debug_bounds("pill-menu-title-copy").expect("drawn");
            assert!(
                copy.right() + px(metrics.icon_gap as f32) <= check.left(),
                "{locale}: the check right of the name"
            );
            let none = cx.update(|cx| {
                layout(
                    three_buttons(&ready, &runs),
                    vec![QuickAction::Copy, QuickAction::ReadAloud],
                    QuickAction::Nothing,
                    &[],
                    locale,
                    metrics,
                    cx,
                )
            });
            let unchecked = none.menu(MenuKind::Quick).expect("a menu").size;
            assert_eq!(unchecked.0, menu.0, "{locale}: as wide with none checked");
        }
    }

    /// The pill of `quick_laid` with its menus on `menus`, the menu drawn when `open`, in a
    /// window of `size`: the window's, the row's and the menu's bounds.
    fn anchored(
        menus: CaretSide,
        open: bool,
        size: (f64, f64),
        cx: &mut TestAppContext,
    ) -> (Bounds<Pixels>, Bounds<Pixels>, Option<Bounds<Pixels>>) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        let (laid, opened) = cx.update(|cx| quick_laid(open, &ready, &runs, cx));
        let (clicks, _receiver, _listener) =
            clicks(text_source("one two"), Writes::default().open());
        let (_, window) = cx.add_window_view(|_, cx| Frame {
            size,
            pill: cx.new(|_| PillView {
                opened,
                menus,
                ..PillView::new(laid, clicks)
            }),
        });
        window.run_until_parked();
        let frame = Bounds::new(
            point(px(0.0), px(0.0)),
            gpui::size(px(size.0 as f32), px(size.1 as f32)),
        );
        let row = window.debug_bounds("pill-row").expect("the row drawn");
        (frame, row, window.debug_bounds("pill-menu"))
    }

    /// The row's and the grown window's sizes of the pill of `quick_laid` with its menu open.
    fn row_and_grown(cx: &mut TestAppContext) -> ((f64, f64), (f64, f64)) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        let laid = cx.update(|cx| quick_laid(true, &ready, &runs, cx).0);
        let menu = laid.menu(MenuKind::Quick).expect("a menu").size;
        let grown = (
            laid.size.0.max(menu.0),
            laid.size.1 + super::super::menu::GAP + menu.1,
        );
        (laid.size, grown)
    }

    #[gpui::test]
    fn the_row_is_drawn_against_the_window_edge_opposite_its_menus_and_the_menu_against_theirs(
        cx: &mut TestAppContext,
    ) {
        let (_, grown) = row_and_grown(cx);
        let (frame, row, menu) = anchored(CaretSide::Above, true, grown, cx);
        let menu = menu.expect("the menu drawn");
        assert_eq!(
            row.bottom(),
            frame.bottom(),
            "menus above: the row at the bottom"
        );
        assert_eq!(menu.top(), frame.top(), "the menu at the top");
        let (frame, row, menu) = anchored(CaretSide::Below, true, grown, cx);
        let menu = menu.expect("the menu drawn");
        assert_eq!(row.top(), frame.top(), "menus below: the row at the top");
        assert_eq!(menu.bottom(), frame.bottom(), "the menu at the bottom");
    }

    #[gpui::test]
    fn the_window_holds_its_last_picture_to_the_corner_the_row_is_drawn_against(
        cx: &mut TestAppContext,
    ) {
        let (size, grown) = row_and_grown(cx);
        let corner = |bounds: Bounds<Pixels>, held: Held| match held {
            Held::BottomCentre => point(bounds.center().x, bounds.bottom()),
            Held::BottomLeft => bounds.bottom_left(),
            Held::TopLeft => bounds.origin,
        };
        for menus in [CaretSide::Above, CaretSide::Below] {
            let held = held(menus);
            for (open, window) in [(true, grown), (false, grown), (true, size)] {
                let (frame, row, _) = anchored(menus, open, window, cx);
                assert_eq!(
                    corner(row, held),
                    corner(frame, held),
                    "{menus:?}, menu drawn {open}, window {window:?}: {held:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn the_row_keeps_its_place_whichever_lands_first_the_new_view_or_the_new_frame(
        cx: &mut TestAppContext,
    ) {
        let (size, grown) = row_and_grown(cx);
        for menus in [CaretSide::Above, CaretSide::Below] {
            let against = |(frame, row, _): (Bounds<Pixels>, Bounds<Pixels>, _)| {
                let gap = match menus {
                    CaretSide::Above => frame.bottom() - row.bottom(),
                    CaretSide::Below => row.top() - frame.top(),
                };
                (gap, row.left(), row.size)
            };
            let settled = against(anchored(menus, true, grown, cx));
            assert_eq!(settled.0, px(0.0), "{menus:?}: at its edge");
            let row_in_grown = against(anchored(menus, false, grown, cx));
            let menu_in_row = against(anchored(menus, true, size, cx));
            assert_eq!(
                row_in_grown, settled,
                "{menus:?}: the row-only view, grown window"
            );
            assert_eq!(
                menu_in_row, settled,
                "{menus:?}: the menu's view, row-sized window"
            );
        }
    }

    #[gpui::test]
    fn no_tooltip_shows_while_the_menu_is_open(cx: &mut TestAppContext) {
        let (clicks, _receiver, _listener) = clicks(text_source("x"), Writes::default().open());
        let (inbox, events, engine) = (clicks.inbox, clicks.events, PressEngine::default());
        let mut sink = WindowSink {
            tips: PopupTips::with_displays(desk),
            ..WindowSink::new(Writes::default().open())
        };
        let tips = sink.tips.clone();
        let shown = shown(text_source("x"));
        let row = shown.frame;
        let tip = cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Settings::default());
            sink.shape(&text_source("x"), Editability::ReadOnly, cx);
            sink.show(shown, &engine, &inbox, &events, cx);
            let reshaped = sink.reshape(Some(MenuKind::Quick), cx).expect("shown");
            let (span, size) = reshaped.menu.expect("a quick menu");
            let visible = desk()[0].visible;
            sink.place(
                Placed::with_menu(row, span, size, visible, CaretSide::Above),
                cx,
            );
            sink.view.as_ref().expect("shown").read(cx).tips[0].clone()
        });
        let hover = |cx: &mut TestAppContext| {
            cx.update(|cx| tips.hover(tip.clone(), true, cx));
            cx.executor().advance_clock(Duration::from_secs(2));
            cx.run_until_parked();
            cx.update(|_| tips.shown())
        };
        assert_eq!(hover(cx), None, "the menu open");
        cx.update(|cx| {
            sink.reshape(None, cx);
            sink.place(Placed::row(row), cx);
        });
        assert!(hover(cx).is_some(), "back once it closed");
    }

    #[gpui::test]
    fn a_close_click_dismisses_the_pill_and_acts_on_nothing(cx: &mut TestAppContext) {
        let (ready, runs, board) = (Rc::new(Cell::new(true)), Runs::default(), Writes::default());
        let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
        let laid = cx.update(|cx| {
            gpui_component::init(cx);
            layout(
                three_buttons(&ready, &runs),
                Vec::new(),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            )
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
            layout(
                Vec::new(),
                Vec::new(),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            )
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
                assert_eq!(view.quick.len(), usize::from(on), "{on}");
                assert_eq!(view.parts.contains(&Part::Quick), on, "{on}");
            }
            let quick = DIVIDER + COMPACT.button + 2.0 * COMPACT.gap;
            assert_eq!(sizes[0] - sizes[1], quick, "no ⚡ button nor its divider");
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
            layout(
                vec![PillButton::Copy],
                Vec::new(),
                QuickAction::Nothing,
                &[],
                "en",
                &COMPACT,
                cx,
            )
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

    /// Clicks the centre of the element drawn as `selector` as the clicks `counts` of a row.
    fn clicks_on(window: &mut VisualTestContext, selector: &'static str, counts: &[usize]) {
        for count in counts {
            let at = window.debug_bounds(selector).expect(selector).center();
            click(window, at, *count);
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_menu_button_asks_for_its_menu_once(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        for (selector, kind) in [
            ("pill-pill.quick", MenuKind::Quick),
            ("pill-pill.more.text", MORE_TEXT),
        ] {
            for (open, asked) in [(false, Some(kind)), (true, None)] {
                let (clicks, mut receiver, _listener) =
                    clicks(text_source("one two"), Writes::default().open());
                let (_, window) = if kind == MenuKind::Quick {
                    quick_pill(clicks, open, &ready, &runs, cx)
                } else {
                    more_pill(clicks, open, &[], &ready, &runs, cx)
                };
                clicks_on(window, selector, &[1, 2, 3]);
                assert_eq!(menu_asked(&mut receiver), [asked], "{selector} {open}");
                clicks_on(window, selector, &[1]);
                assert_eq!(menu_asked(&mut receiver), [asked], "a click of its own");
            }
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_quick_row_switches_the_quick_action_once(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        let (clicks, mut receiver, _listener) =
            clicks(text_source("one two"), Writes::default().open());
        let (_, window) = quick_pill(clicks, true, &ready, &runs, cx);
        for on in [QuickAction::Copy, QuickAction::Nothing] {
            clicks_on(window, "pill-menu-copy", &[1, 2]);
            assert_eq!(selected_quick_action(window), on);
            assert_eq!(menu_asked(&mut receiver), [None]);
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_pin_pins_once(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        let (clicks, mut receiver, _listener) =
            clicks(text_source("one two"), Writes::default().open());
        let (_, window) = more_pill(clicks, true, &[], &ready, &runs, cx);
        for pinned in [
            vec!["text.translate", "text.summarize"],
            vec!["text.translate"],
        ] {
            clicks_on(window, "pill-pin-text.summarize", &[1, 2]);
            assert_eq!(window.update(|_, cx| settings::read(cx).pinned), pinned);
            assert_eq!(menu_asked(&mut receiver), [Some(MORE_TEXT)]);
        }
        assert!(runs.borrow().is_empty());
    }

    #[gpui::test]
    fn a_later_click_of_a_row_that_began_elsewhere_acts_on_no_button(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        for (selector, copied, ran) in [
            ("pill-pill.copy", 1, 0),
            ("pill-text.translate", 0, 1),
            ("pill-menu-title-text.summarize", 0, 1),
        ] {
            let board = Writes::default();
            runs.borrow_mut().clear();
            let (clicks, mut receiver, _listener) = clicks(text_source("one two"), board.open());
            let (_, window) = more_pill(clicks, true, &[], &ready, &runs, cx);
            clicks_on(window, selector, &[2, 3]);
            assert!(receiver.try_recv().is_err(), "{selector}: the pill stays");
            assert!(board.written().is_empty() && runs.borrow().is_empty());
            clicks_on(window, selector, &[1, 2]);
            assert!(clicked(&mut receiver), "{selector}");
            assert!(receiver.try_recv().is_err(), "{selector}: closed once");
            let done = (board.written().len(), runs.borrow().len());
            assert_eq!(done, (copied, ran), "{selector}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_close_dismisses_once(cx: &mut TestAppContext) {
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        quick_host(&ready, &runs, false, cx);
        let (clicks, mut receiver, _listener) =
            clicks(text_source("one two"), Writes::default().open());
        let (_, window) = quick_pill(clicks, false, &ready, &runs, cx);
        clicks_on(window, "pill-pill.close", &[1, 2]);
        let got: Vec<bool> = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|msg| matches!(msg, super::super::Msg::Dismissed))
            .collect();
        assert_eq!(got, [true]);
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
            menus: CaretSide::Above,
            copied: CopiedState::Empty,
            came: Instant::now(),
        }
    }

    /// The failures to show a pill window this test's thread logged so far; the test platform
    /// cannot place one.
    fn failed_shows() -> usize {
        logged_here()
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
            let laid = cx.update(|cx| {
                layout(
                    row(paste, &ready, &runs, cx),
                    toggles,
                    QuickAction::Nothing,
                    &[],
                    locale,
                    metrics,
                    cx,
                )
            });
            assert_eq!(laid.tips.len(), 3 + 1 + 1, "{locale}: buttons, ⚡, Close");
            let keys = laid
                .buttons
                .iter()
                .map(|laid| laid.button.hint_key())
                .chain([key!("pill.quick_choose")])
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
            layout(
                vec![PillButton::Copy],
                Vec::new(),
                QuickAction::Nothing,
                &[],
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
