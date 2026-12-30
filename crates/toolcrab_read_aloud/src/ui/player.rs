//! The player: a bar in the one panel place ([`toolcrab_ui::panel`]) from the moment a reading
//! other than a sample is accepted until it ends, with the language and the whole text in a
//! scrolling area that marks the unit spoken and follows it (a click on a unit goes to it), a
//! line of the place in the text (a click goes to the unit under it) with its counter, and the
//! buttons Previous, Repeat, Speed (a menu of the speeds), then Pause / Resume and Stop at the
//! right edge; Close sits at the right end of a row over the text, as in the dictation panel. A
//! reading that ends by itself or by Stop while the pointer is over the window leaves the bar up,
//! ended ([`Stay`]): its text stays, Repeat reads it again, and it goes [`ENDED_STAY`] after the
//! pointer left. While its window shows, Escape pressed anywhere does what Close does.
//! Its text stays in the UI: the bar has no title and nothing of it reaches a command, a log or
//! the status.

use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FontFeatures, Global, HighlightStyle, HoverListenerMode, InteractiveText,
    Role, ScrollHandle, SharedString, StyledText, Task, TextLayout, Window, canvas, div, point, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::PopupMenuItem;
use gpui_component::progress::Progress;
use gpui_component::scroll::ScrollableElement;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_platform::{BlockKind, HotkeyRegistration, TextBlock};
use toolcrab_ui::clicks::{MenuOnFirstClick, OnEachClick, OnFirstClick, text_on_first_click};
use toolcrab_ui::escape::EscapeHold;
use toolcrab_ui::panel::{Firmness, Occupant, PanelWindow, Wanted};
use toolcrab_ui::seek::SeekTrack;
use toolcrab_ui::{host, key};

use super::{
    PlaceModel, ReadAloudModel, SPEEDS, SharedGlobal, read_aloud_settings, shown_speed,
    speed_label, widest_text,
};
use crate::service::{ReadPlace, Status, UnitText};
use crate::{PAUSE, PREVIOUS, REPEAT, RESUME, SEEK, STOP};

/// The bar's size in points: the text area holds about six lines under the top row, and the
/// buttons fit at every speed in every language (the widest, French at 1.75×, needs about 651).
const SIZE: (f64, f64) = (660.0, 284.0);
/// What the window grows by upward while the speed menu is open, in points: room for its items.
const MENU_ROOM: f64 = 280.0;
const TEXT_SIZE: f32 = 15.0;
const LINE_HEIGHT: f32 = 22.0;
/// A heading's text size: gpui's `text_lg` at the default rem, fixed as [`TEXT_SIZE`] is.
const HEADING_SIZE: f32 = 18.0;
/// The least width of a list item's marker column, in points: a bullet or a one-digit label
/// ("1.") and a gap after it at [`TEXT_SIZE`]; wider markers push the text.
const MARKER_WIDTH: f32 = 22.0;
/// The height of the "Preparing speech…" line, in points: its spinner's.
const STATUS_HEIGHT: f32 = 26.0;
/// The height of the place line's click target, in points.
const TRACK_HEIGHT: f32 = 32.0;
/// The height of the place line's visible line, in points.
const TRACK_LINE: f32 = 8.0;
/// The narrowest segment of the place line; with more units it is one continuous line.
const MIN_SEGMENT: f32 = 16.0;
/// How firmly the bar claims the one panel place while a reading runs: over a review, under a
/// dictation at work.
pub(crate) const FIRMNESS: Firmness = Firmness::Holds;
/// How long an ended bar stays after the pointer left its window.
const ENDED_STAY: Duration = Duration::from_secs(2);

/// What the bar shows; it is up only while there is one ([`bar`]).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct Bar {
    /// The code of the language of the unit read; `None` before the text is prepared.
    pub language: Option<&'static str>,
    /// Every unit of the text; empty before the text is prepared.
    pub texts: Arc<[UnitText]>,
    /// The unit marked as the one spoken; `None` while the speech is prepared. While the next
    /// unit is voiced after the last one heard, that one. Paused, no sound is awaited: the unit
    /// it resumes at.
    pub spoken: Option<usize>,
    /// Sound is awaited: "Preparing speech…" shows, and the mark is dimmed.
    pub preparing: bool,
    /// The place in the text; `None` before the text is prepared.
    pub at: Option<At>,
    pub paused: bool,
    /// The reading ended under the pointer ([`Stay`]): the text stays without a mark, and only
    /// Repeat (which reads it again), Speed and Close work.
    pub ended: bool,
}

/// The place in the text: unit `unit` (from 0) of `units`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct At {
    pub unit: usize,
    pub units: usize,
}

impl At {
    /// The share of the line filled, 0 to 1: the units before the current one and the current one.
    fn filled(self) -> f32 {
        if self.units == 0 {
            return 0.0;
        }
        (self.unit + 1).min(self.units) as f32 / self.units as f32
    }

    /// The counter beside the line, from 1 for the eye: `3 / 9`.
    fn counter(self) -> String {
        format!("{} / {}", (self.unit + 1).min(self.units), self.units)
    }

    /// The unit under `x` points from the left of a line `width` wide, clamped to the units;
    /// `None` without units or width.
    fn unit_at(self, x: f32, width: f32) -> Option<usize> {
        if self.units == 0 || width.is_nan() || width <= 0.0 || x.is_nan() {
            return None;
        }
        let unit = (f64::from(x) * self.units as f64 / f64::from(width)).floor();
        Some((unit.max(0.0) as usize).min(self.units - 1))
    }

    /// Whether a line `width` wide shows one segment per unit, each at least [`MIN_SEGMENT`]; not
    /// before the line is laid out (`width` 0).
    fn segmented(self, width: f32) -> bool {
        self.units > 0 && width / self.units as f32 >= MIN_SEGMENT
    }
}

/// The bar while the service last said `status` and the reading is at `place`; `None` while no
/// reading runs, and for a sample. A place of another reading than the status's counts as none.
pub(crate) fn bar(status: Option<&Status>, place: Option<&ReadPlace>) -> Option<Bar> {
    let status = status.filter(|status| status.reading && status.sample.is_none())?;
    let place = place.filter(|place| Some(place.reading) == status.reading_number);
    Some(match place {
        Some(place) => Bar {
            language: Some(place.language()),
            texts: place.texts.clone(),
            spoken: (place.heard || place.stalled || status.paused).then_some(place.unit),
            preparing: !place.heard && !status.paused,
            at: Some(At {
                unit: place.unit,
                units: place.units,
            }),
            paused: status.paused,
            ended: false,
        },
        None => Bar {
            language: None,
            texts: Arc::default(),
            spoken: None,
            preparing: true,
            at: None,
            paused: status.paused,
            ended: false,
        },
    })
}

/// What the bar shows once its reading ended, and whether the pointer is over its window.
#[derive(Default)]
pub(crate) struct Stay {
    /// The last bar with a text of the reading that runs, and that reading's number.
    last: Option<(Option<u64>, Bar)>,
    /// The bar shown ended; `None` while a reading runs and once it went.
    ended: Option<Bar>,
    /// The pointer is over the window, as its root tells.
    hovered: bool,
    /// The speed menu is open: the window is sized for it, and it counts as the pointer over
    /// the window, whose root may not see the pointer over the menu.
    menu_open: bool,
    /// Close was clicked while the reading ran: it ends without staying.
    closing: bool,
}

impl Stay {
    /// The bar to show while `running` is the bar of reading `number` that runs ([`bar`]): that
    /// one; once it ended, its last bar with a text, ended, while the pointer is over the window
    /// when it ended and Close did not end it; else none.
    fn next(&mut self, running: Option<Bar>, number: Option<u64>) -> Option<Bar> {
        if let Some(running) = running {
            self.ended = None;
            if !running.texts.is_empty() {
                self.last = Some((number, running.clone()));
            } else if self.last.as_ref().is_some_and(|(of, _)| *of != number) {
                self.last = None;
            }
            return Some(running);
        }
        if let Some((_, last)) = self.last.take()
            && self.over()
            && !self.closing
        {
            self.ended = Some(Bar {
                spoken: None,
                preparing: false,
                paused: false,
                ended: true,
                ..last
            });
        }
        self.closing = false;
        self.ended.clone()
    }

    fn over(&self) -> bool {
        self.hovered || self.menu_open
    }
}

/// The text and blocks that read `texts` again as they show
/// ([`crate::service::ReadAloudService::read_text`]): each paragraph a block of its own, with a
/// list item's marker before its words.
fn text_of(texts: &[UnitText]) -> (String, Vec<TextBlock>) {
    let flow = Flow::new(texts);
    let mut text = String::new();
    let mut blocks = Vec::with_capacity(flow.paragraphs.len());
    for (at, paragraph) in flow.paragraphs.iter().enumerate() {
        let start = text.len();
        if !paragraph.marker.is_empty() {
            text.push_str(&paragraph.marker);
            text.push(' ');
        }
        let marker = text.len() - start;
        text.push_str(&paragraph.text);
        if at + 1 < flow.paragraphs.len() {
            text.push_str("\n\n");
        }
        blocks.push(TextBlock {
            end: text.len(),
            kind: paragraph.kind,
            marker,
        });
    }
    (text, blocks)
}

/// The text laid out for the eye: its paragraphs, each one run of its units' words.
#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Flow {
    paragraphs: Vec<Paragraph>,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct Paragraph {
    /// The units' words, one space between words and between units.
    text: SharedString,
    /// Its first unit's: what the paragraph is drawn as.
    kind: BlockKind,
    /// The list marker drawn before the text, outside it: its first unit's; empty for none.
    marker: SharedString,
    /// The paragraph's first unit, from 0.
    first: usize,
    /// Each unit's bytes in `text`, in order; empty for a unit of no words.
    ranges: Vec<Range<usize>>,
}

impl Flow {
    /// `texts` split into paragraphs after each unit that ends one; a last unit that does not
    /// still closes its paragraph.
    fn new(texts: &[UnitText]) -> Self {
        let mut paragraphs = Vec::new();
        let mut text = String::new();
        let mut ranges = Vec::new();
        let mut first = 0;
        for (unit, shown) in texts.iter().enumerate() {
            let mut words = shown.text.split_whitespace().peekable();
            if words.peek().is_some() && !text.is_empty() {
                text.push(' ');
            }
            let start = text.len();
            for (at, word) in words.enumerate() {
                if at > 0 {
                    text.push(' ');
                }
                text.push_str(word);
            }
            ranges.push(start..text.len());
            if shown.paragraph_end || unit + 1 == texts.len() {
                paragraphs.push(Paragraph {
                    text: std::mem::take(&mut text).into(),
                    kind: texts[first].kind,
                    marker: texts[first].marker.clone().into(),
                    first,
                    ranges: std::mem::take(&mut ranges),
                });
                first = unit + 1;
            }
        }
        Self { paragraphs }
    }

    /// The paragraph of `unit` and the unit's bytes in it; `None` past the units.
    fn locate(&self, unit: usize) -> Option<(usize, Range<usize>)> {
        let at = self
            .paragraphs
            .partition_point(|paragraph| paragraph.first <= unit)
            .checked_sub(1)?;
        let range = self.paragraphs[at]
            .ranges
            .get(unit - self.paragraphs[at].first)?;
        Some((at, range.clone()))
    }

    /// The unit of the `range`th range of paragraph `paragraph`, as a click on it gives.
    fn unit_at(&self, paragraph: usize, range: usize) -> Option<usize> {
        let paragraph = self.paragraphs.get(paragraph)?;
        (range < paragraph.ranges.len()).then_some(paragraph.first + range)
    }
}

/// The scroll offset from the top that puts a line `top` points below the text's top a third of
/// the way down an area `view` points tall, within `0..=max`; 0 for a value not a number.
fn scroll_offset(top: f32, view: f32, max: f32) -> f32 {
    let offset = top - view / 3.0;
    if offset.is_nan() {
        return 0.0;
    }
    offset.clamp(0.0, max.max(0.0))
}

/// A button of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Previous,
    Repeat,
    Speed,
    Pause,
    Stop,
    /// Not in the button row: only its icon, at the right end of the top row.
    Close,
}

impl Control {
    /// The button row from the left edge; the last [`Self::FIXED`] sit at the right edge, as in the
    /// dictation panel.
    pub(crate) const ALL: [Control; 5] = [
        Control::Previous,
        Control::Repeat,
        Control::Speed,
        Control::Pause,
        Control::Stop,
    ];
    /// The buttons at the right edge, always there.
    pub(crate) const FIXED: usize = 2;

    /// Whether it works on a bar `ended` or not; the others show dimmed in their places.
    pub(crate) fn enabled(self, ended: bool) -> bool {
        !ended || matches!(self, Control::Repeat | Control::Speed | Control::Close)
    }
}

/// What a click does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Click {
    /// Runs this command, as the user.
    Run(&'static str),
    /// Stores this speed in percent as `read_aloud.speed_percent` (an item of the speed menu).
    Speed(i64),
    /// Goes to the start of this unit, from 0, as the user (a click on the place line).
    Seek(usize),
    /// Closes the bar: stops the reading that runs, and the bar does not stay ended.
    Close,
    /// Reads the text of the ended bar again from its start.
    ReadAgain,
}

/// The click on `control` while the reading is `paused` or not, or the bar `ended`; `None` for
/// Speed, which opens its menu.
pub(crate) fn click(control: Control, paused: bool, ended: bool) -> Option<Click> {
    Some(match control {
        Control::Close => Click::Close,
        Control::Repeat if ended => Click::ReadAgain,
        Control::Stop => Click::Run(STOP),
        Control::Pause if paused => Click::Run(RESUME),
        Control::Pause => Click::Run(PAUSE),
        Control::Previous => Click::Run(PREVIOUS),
        Control::Repeat => Click::Run(REPEAT),
        Control::Speed => return None,
    })
}

/// `control`'s label in `locale` while the reading is `paused` or not, at `speed` percent.
pub(crate) fn label(control: Control, paused: bool, speed: i64, locale: &str) -> String {
    let text = |key: &str| toolcrab_ui::i18n::text_in(locale, key, &[]);
    match control {
        Control::Stop => text(key!("read_aloud.player.stop")),
        Control::Close => text(key!("menus.window.close")),
        Control::Pause if paused => text(key!("read_aloud.player.resume")),
        Control::Pause => text(key!("read_aloud.player.pause")),
        Control::Previous => text(key!("read_aloud.player.previous")),
        Control::Repeat => text(key!("read_aloud.player.repeat")),
        Control::Speed => toolcrab_ui::i18n::text_in(
            locale,
            key!("read_aloud.player.speed"),
            &[("speed", &speed_label(speed))],
        ),
    }
}

fn run(click: Click, cx: &mut App) {
    match click {
        Click::Run(name) => {
            host::dispatch(Command::new(name, json!({})), cx);
        }
        Click::Speed(percent) => host::store("read_aloud.speed_percent", json!(percent), cx),
        Click::Seek(unit) => {
            host::dispatch(Command::new(SEEK, json!({ "unit": unit })), cx);
        }
        Click::Close => close(cx),
        Click::ReadAgain => read_again(cx),
    }
}

/// Stops the reading that runs without staying ended, or takes the ended bar away.
fn close(cx: &mut App) {
    let stay = &mut cx.global_mut::<Player>().stay;
    if stay.ended.take().is_some() {
        // Not from within the window's own click.
        cx.defer(place);
        return;
    }
    stay.closing = true;
    run(Click::Run(STOP), cx);
}

/// Reads the ended bar's text again through the read of a given text; the bar shows the new
/// reading once the service runs it.
fn read_again(cx: &mut App) {
    let Some(ended) = cx.global::<Player>().stay.ended.as_ref() else {
        return;
    };
    let (text, blocks) = text_of(&ended.texts);
    if let Some(shared) = cx.try_global::<SharedGlobal>() {
        shared.0.service.read_text(text, blocks);
    }
}

/// Gives the panel place up to the occupant that asks it back: as Close.
fn give_up(cx: &mut App) {
    run(Click::Close, cx);
}

/// The speed menu opened or closed: the window makes room for it, and it holds an ended bar.
fn speed_menu(open: bool, cx: &mut App) {
    cx.global_mut::<Player>().stay.menu_open = open;
    cx.defer(place);
}

/// The pointer came over the bar's window or left it.
fn hover(hovered: bool, cx: &mut App) {
    if !cx.has_global::<Player>() {
        return;
    }
    cx.global_mut::<Player>().stay.hovered = hovered;
    time_out(cx);
}

/// Times the ended bar out while the pointer is away from its window; holds it while the
/// pointer is over it.
fn time_out(cx: &mut App) {
    let player = cx.global_mut::<Player>();
    if player.stay.ended.is_none() || player.stay.over() {
        player.leave = None;
    } else if player.leave.is_none() {
        let leave = cx.spawn(async |cx| {
            cx.background_executor().timer(ENDED_STAY).await;
            cx.update(|cx| {
                cx.global_mut::<Player>().stay.ended = None;
                place(cx);
            });
        });
        cx.global_mut::<Player>().leave = Some(leave);
    }
}

/// The bar's window and view while the app runs.
struct Player {
    model: Entity<ReadAloudModel>,
    place: Entity<PlaceModel>,
    view: Entity<PlayerView>,
    /// The window is sized for the speed menu open (`true`) or the bar alone.
    window: PanelWindow<bool>,
    stay: Stay,
    /// Takes the ended bar away once [`ENDED_STAY`] passed; dropping it drops that.
    leave: Option<Task<()>>,
}

impl Global for Player {}

/// Opens a watch that calls its callback at each Escape until it is dropped.
type OpenEscape = fn(Box<dyn Fn()>) -> anyhow::Result<Box<dyn HotkeyRegistration>>;

/// The Escape watch, held while the bar's window shows.
struct Escape(EscapeHold);

impl Global for Escape {}

impl Deref for Escape {
    type Target = EscapeHold;

    fn deref(&self) -> &EscapeHold {
        &self.0
    }
}

impl DerefMut for Escape {
    fn deref_mut(&mut self) -> &mut EscapeHold {
        &mut self.0
    }
}

/// Makes the Escape watch of `open` ([`toolcrab_platform::watch_escape`]; a fake in
/// tests) global, unheld; a press while it is held runs Close.
///
/// Decision record: `docs/adr/0095-read-aloud-status-and-player.md`.
fn install_escape(open: OpenEscape, cx: &mut App) {
    let hold = EscapeHold::new(
        move |press| open(press),
        "Escape cannot close the read aloud player",
        |cx| {
            if cx.global::<Escape>().held.is_some() {
                run(Click::Close, cx);
            }
        },
        cx,
    );
    cx.set_global(Escape(hold));
}

/// Shows the bar while `model` says a reading runs, for the rest of the app's life. Call once,
/// only where overlay windows can show.
pub(crate) fn install(model: Entity<ReadAloudModel>, cx: &mut App) {
    install_escape(toolcrab_platform::watch_escape, cx);
    let place_model = model.read(cx).place.clone();
    let view = cx.new(|cx| PlayerView::new(model.clone(), place_model.clone(), cx));
    cx.set_global(Player {
        model: model.clone(),
        place: place_model.clone(),
        view,
        window: PanelWindow::default(),
        stay: Stay::default(),
        leave: None,
    });
    toolcrab_ui::panel::on_turn(Occupant::Player, place, cx);
    toolcrab_ui::panel::on_ask_back(Occupant::Player, give_up, cx);
    place(cx);
    cx.observe(&model, |_, cx| place(cx)).detach();
    cx.observe(&place_model, |_, cx| place(cx)).detach();
}

fn shown(cx: &App) -> Option<Bar> {
    let player = cx.global::<Player>();
    let status = player.model.read(cx).status.as_ref();
    bar(status, player.place.read(cx).place.as_ref())
}

/// The number of the reading that runs, as the service last said.
fn running_number(cx: &App) -> Option<u64> {
    let player = cx.global::<Player>();
    player.model.read(cx).status.as_ref()?.reading_number
}

/// Claims the one panel place while a reading other than a sample runs or the bar stays ended,
/// and shows the bar while it holds it.
fn place(cx: &mut App) {
    let wanted = settle(cx);
    let view = cx.global::<Player>().view.clone().into();
    toolcrab_ui::panel::place(window, wanted, Some(view), "read aloud player", cx);
}

/// Claims the place as [`place`] does, holds Escape while the window is to show, times an ended
/// bar out while the pointer is away, and gives what the window is to be.
///
/// Decision record: `docs/adr/0095-read-aloud-status-and-player.md`.
fn settle(cx: &mut App) -> Wanted<bool> {
    let (running, number) = (shown(cx), running_number(cx));
    let up = cx
        .global_mut::<Player>()
        .stay
        .next(running, number)
        .is_some();
    toolcrab_ui::panel::claim(Occupant::Player, up.then_some(FIRMNESS), cx);
    let menu_open = up && cx.global::<Player>().stay.menu_open;
    let wanted = Wanted {
        visible: up && toolcrab_ui::panel::holds(Occupant::Player, cx),
        shape: menu_open,
        size: (SIZE.0, SIZE.1 + if menu_open { MENU_ROOM } else { 0.0 }),
        caret: None,
        caret_pending: false,
    };
    cx.global_mut::<Escape>().set(wanted.visible);
    let stay = &mut cx.global_mut::<Player>().stay;
    stay.hovered &= wanted.visible;
    stay.menu_open &= wanted.visible;
    time_out(cx);
    wanted
}

fn window(cx: &mut App) -> &mut PanelWindow<bool> {
    &mut cx.global_mut::<Player>().window
}

/// The width of a large button labelled with the longest of `labels`, in points.
fn button_width(labels: &[String], window: &Window) -> f32 {
    // The large button's padding (12 a side), its border and a little slack.
    widest_text(labels.iter().map(String::as_str), 1.0, window) + 32.0
}

struct PlayerView {
    model: Entity<ReadAloudModel>,
    place: Entity<PlaceModel>,
    /// The place line, a click on which goes to the unit under it.
    track: SeekTrack,
    /// The text area's scroll.
    scroll: ScrollHandle,
    /// The units `flow` was laid out from; empty while no reading runs.
    texts: Arc<[UnitText]>,
    flow: Rc<Flow>,
    /// The unit marked when the text area last scrolled to it: it scrolls again only when the
    /// mark moves, so the user's own scroll stays until then.
    followed: Option<usize>,
}

impl PlayerView {
    fn new(
        model: Entity<ReadAloudModel>,
        place: Entity<PlaceModel>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        cx.observe(&place, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            place,
            track: SeekTrack::default(),
            scroll: ScrollHandle::new(),
            texts: Arc::default(),
            flow: Rc::default(),
            followed: None,
        }
    }

    /// The text area: every paragraph, the unit `spoken` marked, and a click on a unit going to
    /// it. When the mark moved, the area scrolls to it once its text is laid out.
    ///
    /// Decision record: `docs/adr/0040-launcher-double-click.md`.
    ///
    /// Decision record: `docs/adr/0095-read-aloud-status-and-player.md`.
    fn text_area(&mut self, bar: &Bar, cx: &App) -> impl IntoElement + use<> {
        if !Arc::ptr_eq(&self.texts, &bar.texts) {
            self.texts = bar.texts.clone();
            self.flow = Rc::new(Flow::new(&bar.texts));
        }
        let theme = cx.theme();
        let marked = bar.spoken.and_then(|unit| self.flow.locate(unit));
        let follow = marked.clone().filter(|_| self.followed != bar.spoken);
        self.followed = bar.spoken;
        let dimmed = bar.paused || bar.preparing;
        let mark = HighlightStyle {
            color: Some(if dimmed {
                theme.muted_foreground
            } else {
                theme.foreground
            }),
            background_color: Some(theme.primary.opacity(if dimmed { 0.1 } else { 0.2 })),
            ..HighlightStyle::default()
        };
        let mut layouts: Vec<TextLayout> = Vec::with_capacity(self.flow.paragraphs.len());
        let paragraphs = self
            .flow
            .paragraphs
            .iter()
            .enumerate()
            .map(|(at, paragraph)| {
                let marked = marked
                    .as_ref()
                    .filter(|(paragraph, _)| *paragraph == at)
                    .map(|(_, range)| (range.clone(), mark));
                let text = StyledText::new(paragraph.text.clone()).with_highlights(marked);
                layouts.push(text.layout().clone());
                let flow = self.flow.clone();
                let seeks = !bar.ended;
                let text = text_on_first_click(
                    InteractiveText::new(("read-aloud-player-paragraph", at), text),
                    paragraph.ranges.clone(),
                    move |range, _, cx| {
                        if let Some(unit) = flow.unit_at(at, range).filter(|_| seeks) {
                            run(Click::Seek(unit), cx);
                        }
                    },
                );
                match paragraph.kind {
                    BlockKind::Text => div().child(text),
                    BlockKind::Heading => div()
                        .text_size(px(HEADING_SIZE))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(text),
                    BlockKind::ListItem => div().flex().items_start().children([
                        div()
                            .flex_none()
                            .min_w(px(MARKER_WIDTH))
                            .pr_1()
                            .child(paragraph.marker.clone())
                            .into_any_element(),
                        div().flex_1().min_w_0().child(text).into_any_element(),
                    ]),
                }
            })
            .collect::<Vec<_>>();
        let follow = follow.map(|(paragraph, range)| {
            let scroll = self.scroll.clone();
            canvas(
                move |_, window, _| {
                    let top = layouts.first()?.bounds().top();
                    let line = layouts.get(paragraph)?.position_for_index(range.start)?;
                    let offset = scroll_offset(
                        f32::from(line.y - top),
                        f32::from(scroll.bounds().size.height),
                        f32::from(scroll.max_offset().y),
                    );
                    window.on_next_frame(move |window, _| {
                        scroll.set_offset(point(px(0.), px(-offset)));
                        window.refresh();
                    });
                    Some(())
                },
                |_, _, _, _| {},
            )
        });
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("read-aloud-player-text")
                    .debug_selector(|| "read-aloud-player-text".into())
                    .flex_1()
                    .min_h_0()
                    .pr_3()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .text_size(px(TEXT_SIZE))
                    .line_height(px(LINE_HEIGHT))
                    .text_color(theme.muted_foreground)
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .children(paragraphs)
                            .children(follow),
                    ),
            )
            .vertical_scrollbar(&self.scroll)
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.model.read(cx).status.as_ref();
        let ended = || cx.try_global::<Player>()?.stay.ended.clone();
        let Some(bar) = bar(status, self.place.read(cx).place.as_ref()).or_else(ended) else {
            self.texts = Arc::default();
            self.flow = Rc::default();
            self.followed = None;
            return div().into_any_element();
        };
        let text_area = self.text_area(&bar, cx);
        let locale = toolcrab_ui::i18n::locale();
        let speed = shown_speed(&read_aloud_settings(cx));
        let pause_width = button_width(
            &[true, false].map(|paused| label(Control::Pause, paused, speed, &locale)),
            window,
        );
        let theme = cx.theme();
        let tag = |text: SharedString| {
            div()
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.border)
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .child(text)
        };
        let spinning = bar.preparing && !bar.paused;
        let preparing = bar.preparing.then(|| {
            let line =
                toolcrab_ui::i18n::text_in(&locale, key!("read_aloud.player.preparing"), &[]);
            h_flex()
                .id("read-aloud-player-line")
                .when(spinning, |row| {
                    row.role(Role::Status).aria_label(line.clone())
                })
                .flex_none()
                .h(px(STATUS_HEIGHT))
                .gap_2()
                .text_color(theme.muted_foreground)
                .when(spinning, |row| {
                    row.child(Spinner::new().color(theme.muted_foreground))
                })
                .child(line)
        });
        let body = h_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .items_start()
            .children(bar.language.map(|code| {
                tag(toolcrab_ui::i18n::speech_language_name(code)
                    .to_string()
                    .into())
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .children(preparing)
                    .child(text_area),
            )
            .when(bar.paused, |row| {
                row.child(tag(toolcrab_ui::i18n::text_in(
                    &locale,
                    key!("read_aloud.player.paused"),
                    &[],
                )
                .into()))
            });
        let filled = theme.progress_bar;
        let radius = if theme.radius == px(0.) {
            px(0.)
        } else {
            px(TRACK_LINE / 2.0)
        };
        let at = bar.at;
        let width = self.track.width();
        let track = self
            .track
            .element(
                "read-aloud-player-place",
                at.is_some() && !bar.ended,
                move |x, width, _, cx| {
                    if let Some(unit) = at.and_then(|at| at.unit_at(x, width)) {
                        run(Click::Seek(unit), cx);
                    }
                },
            )
            .flex_1()
            .min_w_0()
            .h(px(TRACK_HEIGHT))
            .when_some(at, |track, at| track.aria_label(at.counter()))
            .map(|track| match at {
                Some(at) if at.segmented(width) => {
                    track.children((0..at.units).map(|unit| {
                        // Slots fill the width evenly, so a click maps to the slot it hits.
                        div().flex_1().px(px(1.5)).child(
                            div()
                                .h(px(TRACK_LINE))
                                .rounded(radius)
                                .bg(if unit <= at.unit {
                                    filled
                                } else {
                                    filled.opacity(0.2)
                                }),
                        )
                    }))
                }
                _ => track.child(
                    Progress::new("read-aloud-player-progress")
                        .value(at.map_or(0.0, |at| at.filled() * 100.0)),
                ),
            });
        let counter = at.map(|at| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_sm()
                .text_color(theme.muted_foreground)
                .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                .child(at.counter())
        });
        let place_row = h_flex()
            .w_full()
            .flex_none()
            .gap_3()
            .child(track)
            .children(counter);
        let first_fixed = Control::ALL.len() - Control::FIXED;
        let buttons = h_flex()
            .w_full()
            .gap_2()
            .children(Control::ALL.iter().enumerate().map(|(at, &control)| {
                let text = label(control, bar.paused, speed, &locale);
                let button =
                    Button::new(SharedString::from(format!("read-aloud-player-{control:?}")))
                        .large()
                        .disabled(!control.enabled(bar.ended));
                let button = match control {
                    Control::Stop => button.primary().label(text),
                    Control::Pause => button.outline().min_w(px(pause_width)).label(text),
                    _ => button.outline().label(text),
                };
                let element = match click(control, bar.paused, bar.ended) {
                    Some(clicked) if control == Control::Previous => button
                        .on_each_click(move |_, _, cx| run(clicked, cx))
                        .into_any_element(),
                    Some(clicked) => button
                        .on_first_click(move |_, _, cx| run(clicked, cx))
                        .into_any_element(),
                    None => button
                        .dropdown_caret(true)
                        .told_menu_on_first_click(
                            gpui::Anchor::BottomLeft,
                            move |menu, _, _| {
                                let menu = menu.max_h(px(MENU_ROOM as f32)).scrollable(true);
                                SPEEDS.into_iter().fold(menu, |menu, offered| {
                                    menu.item(
                                        PopupMenuItem::new(speed_label(offered))
                                            .checked(offered == speed)
                                            .on_first_click(move |_, _, cx| {
                                                run(Click::Speed(offered), cx);
                                            }),
                                    )
                                })
                            },
                            |open, _, cx| speed_menu(*open, cx),
                        )
                        .into_any_element(),
                };
                div()
                    .debug_selector(move || format!("read-aloud-player-{control:?}"))
                    .when(at == first_fixed, |slot| slot.ml_auto())
                    .child(element)
            }));
        let close = label(Control::Close, bar.paused, speed, &locale);
        let top_row = toolcrab_ui::panel_top_row().child(div().flex_1()).child(
            div()
                .debug_selector(|| format!("read-aloud-player-{:?}", Control::Close))
                .child(
                    toolcrab_ui::panel_close_button("read-aloud-player-Close", close.clone())
                        .tooltip(toolcrab_ui::tooltip::text(close))
                        .when_some(
                            click(Control::Close, bar.paused, bar.ended),
                            |button, clicked| {
                                button.on_first_click(move |_, _, cx| run(clicked, cx))
                            },
                        ),
                ),
        );
        let content = toolcrab_ui::popup_surface(
            v_flex().w_full().h(px(SIZE.1 as f32)).flex_none(),
            px(toolcrab_ui::tokens::RADIUS_PANEL),
            cx,
        )
        .child(top_row)
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .px_3()
                .pb_3()
                .gap_3()
                .child(body)
                .child(place_row)
                .child(buttons),
        );
        v_flex()
            .id("read-aloud-player")
            .size_full()
            .justify_end()
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(|hovered, _, cx| {
                let hovered = *hovered;
                cx.defer(move |cx| hover(hovered, cx));
            })
            .child(content)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
