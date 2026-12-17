//! The pill: a small popup by a text selection made in any app, without taking the focus. A
//! listener on the app's `SelectionHub` (the one copy on select listens to) and a worker thread
//! find the gestures worth one (`trigger`); the main thread checks them once more, places the
//! pill and hands it to a `PillSink`, and closes it by the rules of `close`. Every event reaches
//! the main thread through one channel, in order. The quick action Read aloud reads such a
//! selection by itself (`act::quick_read`), with or without the pill's window. The selected
//! text is never logged.

mod act;
mod close;
mod menu;
pub mod settings;
#[cfg(test)]
mod test_support;
mod trigger;
mod view;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use gpui::{App, BorrowAppContext, Global, Task};
use toolcrab_clipboard::{QuickAction, Readiness};
use toolcrab_core::selection::{
    CopiedState, Inbox, Listener, PressEngine, SelectionHub, shows_a_panel_above_selection,
};
use toolcrab_platform::{
    ActivationWatch, CaretSide, Display, Editability, GestureKind, HotkeyRegistration,
    PointerEvent, PointerWatch, ScreenRect,
};
use toolcrab_ui::feature::Origin;
use toolcrab_ui::panel::selection_frame;

use act::{Keeps, OpenBoard, QuickRead};
pub use act::{read_aloud_readiness, ready_action};
pub use close::{Closed, Countdown};
use close::{Closer, Event};
pub use menu::{MenuKind, Placed};
pub use trigger::PillSource;
use trigger::{Candidate, NoPill, Trigger, decline, no_key_since, recheck};

/// A pill to show.
pub struct Shown {
    /// The gesture count it is shown for (`Inbox::gestures`).
    pub gestures: u64,
    pub source: PillSource,
    /// Where it was selected (`Candidate::origin`); without the selection's rect the frame is
    /// by the pointer.
    pub origin: Origin,
    /// Where it goes, in global points.
    pub frame: ScreenRect,
    /// The side away from the selection, where its tooltips go so as not to cover it.
    pub away: CaretSide,
    /// The side all its menus open on while it is shown (`menus_side`).
    pub menus: CaretSide,
    /// What the hub keeps of a press of the app's Copy for the gesture now.
    pub copied: CopiedState,
    /// When the worker got the gesture's end (`Candidate::came`).
    pub came: Instant,
}

/// `rect` when the pill at `frame` stands by it: wholly above it with its top edge within reach
/// of `pointer`'s y, or wholly below it with its bottom edge within reach; `None` when it stands
/// by `pointer` (`near_selection`).
fn by_rect(frame: ScreenRect, rect: Option<ScreenRect>, pointer: (f64, f64)) -> Option<ScreenRect> {
    rect.filter(|rect| {
        let bottom = rect.y + rect.height;
        (frame.y + frame.height <= rect.y && toolcrab_platform::within_reach(rect.y, pointer.1))
            || (frame.y >= bottom && toolcrab_platform::within_reach(bottom, pointer.1))
    })
}

/// The side of the pill at `frame` away from the selection at `rect` when it stands by it
/// (`by_rect`), else away from `pointer`.
fn away(frame: ScreenRect, rect: Option<ScreenRect>, pointer: (f64, f64)) -> CaretSide {
    let mark = match by_rect(frame, rect, pointer) {
        Some(rect) => rect.y + rect.height / 2.0,
        None => pointer.1,
    };
    if frame.y + frame.height / 2.0 <= mark {
        CaretSide::Above
    } else {
        CaretSide::Below
    }
}

/// The side all the menus of a pill whose row is at `row` in `visible` open on, `tallest` the
/// height of its tallest menu: `away` where that one fits, else as `preferred_side` says. A
/// menu no taller lands on this side too when `Placed::with_menu` gets it as `prefer`: it fits
/// there when the tallest did, and when the tallest fitted on neither side this is the roomier
/// one, which `preferred_side` gives again.
fn menus_side(row: ScreenRect, visible: ScreenRect, tallest: f64, away: CaretSide) -> CaretSide {
    toolcrab_platform::preferred_side(row, visible, tallest, menu::GAP, away)
}

/// A pill's size in points, its lead: the distance from its left edge to the centre of its
/// first button, the point whose x follows the pointer's x above or below the selection, and
/// the height of its tallest menu (0 without one).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillShape {
    pub size: (f64, f64),
    pub lead: f64,
    pub menu_height: f64,
}

/// The pill shown laid out again: its row's size and, with a menu, the span of the button it
/// opens from (its left edge from the row's left edge, and its width) and the menu's size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reshaped {
    pub size: (f64, f64),
    pub menu: Option<((f64, f64), (f64, f64))>,
}

/// Where the pill appears and goes: its window in the app, a log in tests.
pub trait PillSink {
    /// The shape of the pill for `source` selected where it is `editability` now; the `show`
    /// that follows in the same turn shows that pill at a frame of its size.
    fn shape(&mut self, source: &PillSource, editability: Editability, cx: &App) -> PillShape;

    /// The pill shown laid out again now, with `menu` open (`None`: no menu); `None` while no
    /// pill is shown. The `place` that follows in the same turn shows it.
    fn reshape(&mut self, menu: Option<MenuKind>, cx: &App) -> Option<Reshaped>;

    /// Shows the pill shown as `reshape` laid it out, at `placed`, its menu only with a menu
    /// rect; its clicks and its countdown stay.
    fn place(&mut self, placed: Placed, cx: &mut App);

    /// Shows `shown`, replacing a pill shown before. `engine` and `inbox` fetch the text of an
    /// offered Copy for its gesture; `events` takes what the pill's window tells (`Msg`).
    fn show(
        &mut self,
        shown: Shown,
        engine: &PressEngine,
        inbox: &Inbox,
        events: &Events,
        cx: &mut App,
    );

    /// The time the pill shown now has, after its show and at each change: when the pointer
    /// goes over it and when it leaves.
    fn countdown(&mut self, countdown: Countdown, cx: &mut App);

    /// Closes the pill shown.
    fn close(&mut self, closed: Closed, cx: &mut App);
}

/// What reaches the pill's main-thread loop.
pub enum Msg {
    /// The worker of run `run` found a gesture worth a pill.
    Found { run: u64, candidate: Candidate },
    /// A gesture was counted while run `run` watched.
    Counted { run: u64 },
    /// The pointer, while a pill is shown.
    Pointer(PointerEvent),
    /// Another app came to the front while a pill is shown.
    AppSwitched,
    /// A key went down while a pill is shown.
    KeyDown,
    /// A timeout may be due.
    Tick,
    /// One of the pill's buttons was clicked; its copied text stays for the button.
    Clicked,
    /// The pill's Close button was clicked.
    Dismissed,
    /// The shown pill's view asks for this menu open on it (`None`: none), laid out with the
    /// quick action now.
    Menu(Option<MenuKind>),
    /// Whether the pill needs the Accessibility permission changed (`Denied`).
    NeedChanged,
}

/// The way into the pill's main-thread loop, from any thread.
#[derive(Clone)]
pub struct Events(UnboundedSender<Msg>);

impl Events {
    pub fn send(&self, msg: Msg) {
        let _ = self.0.unbounded_send(msg);
    }
}

/// Whether the last read of a selection failed for want of the permission, or the listener
/// could not start; shared by the pill and its worker. A change is told to the pill's loop.
#[derive(Clone)]
pub struct Denied {
    flag: Arc<AtomicBool>,
    events: Events,
}

impl Denied {
    fn new(events: Events) -> Self {
        Self {
            flag: Arc::default(),
            events,
        }
    }

    pub fn get(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Sets it to `denied`, telling a change (`Msg::NeedChanged`); whether it was set before.
    pub fn set(&self, denied: bool) -> bool {
        let was = self.flag.swap(denied, Ordering::SeqCst);
        if was != denied {
            self.events.send(Msg::NeedChanged);
        }
        was
    }
}

#[cfg(test)]
impl Default for Denied {
    /// One whose changes are told to no one.
    fn default() -> Self {
        Self::new(Events(mpsc::unbounded().0))
    }
}

/// The active watches of a pill that is on; dropping them stops them.
pub struct Watches {
    pub _pointer: Option<Box<dyn PointerWatch>>,
    pub _apps: Option<Box<dyn ActivationWatch>>,
    pub _keys: Option<Box<dyn HotkeyRegistration>>,
}

/// When the last key went down, as the key watch notes it on the main thread; `None` before the
/// first.
pub type LastKey = Rc<Cell<Option<Instant>>>;

/// What the pill asks of the system; fakes in tests.
pub struct Platform {
    /// The selection's rect at a point (`selection_bounds`); on the worker.
    pub bounds: fn(Option<(f64, f64)>) -> Option<ScreenRect>,
    pub displays: fn() -> Vec<Display>,
    /// Starts the pointer, app and key watches, which send to `events` while `shown` holds;
    /// the key watch also notes each key's time in `last_key`.
    pub watch: fn(&Events, &Arc<AtomicBool>, &LastKey) -> Watches,
    pub calm: Duration,
    /// Starts the worker of run `run` on `inbox` (`spawn_worker`).
    pub worker: fn(Trigger, Inbox, Events, u64) -> std::io::Result<()>,
    /// The clipboard an offered Copy is pressed on for the quick action.
    pub board: OpenBoard,
    /// Follows a change of `needs_accessibility`: the attention items and the windows.
    pub need_changed: fn(&mut App),
    /// Whether a failed read is for want of the Accessibility permission
    /// (`selection_needs_accessibility`); elsewhere it is never asked for.
    pub needs_permission: bool,
}

impl Platform {
    fn system() -> Self {
        Self {
            bounds: toolcrab_platform::selection_bounds,
            displays: toolcrab_platform::displays,
            watch: system_watches,
            calm: trigger::CALM,
            worker: spawn_worker,
            board: act::system_board(),
            need_changed: |cx| {
                crate::attention::refresh(cx);
                cx.refresh_windows();
            },
            needs_permission: toolcrab_platform::selection_needs_accessibility(),
        }
    }
}

/// The worker thread of run `run`: tells `events` of each gesture counted and each candidate.
fn spawn_worker(trigger: Trigger, inbox: Inbox, events: Events, run: u64) -> std::io::Result<()> {
    thread::Builder::new().name("pill".into()).spawn(move || {
        trigger.run(
            &inbox,
            || events.send(Msg::Counted { run }),
            |candidate| events.send(Msg::Found { run, candidate }),
        );
    })?;
    Ok(())
}

/// The pointer, app and key watches, each when the system has it; each sends only while a pill
/// is shown. The key watch notes each key's time in `last_key` all along.
fn system_watches(events: &Events, shown: &Arc<AtomicBool>, last_key: &LastKey) -> Watches {
    let pointer = {
        let (events, shown) = (events.clone(), shown.clone());
        toolcrab_platform::watch_pointer(Box::new(move |event| {
            if shown.load(Ordering::SeqCst) && !matches!(event, PointerEvent::Up(..)) {
                events.send(Msg::Pointer(event));
            }
        }))
    };
    let apps = {
        let (events, shown) = (events.clone(), shown.clone());
        toolcrab_platform::watch_activations(Box::new(move || {
            if shown.load(Ordering::SeqCst) {
                events.send(Msg::AppSwitched);
            }
        }))
    };
    let keys = {
        let (events, shown, last_key) = (events.clone(), shown.clone(), last_key.clone());
        toolcrab_platform::watch_key_downs(Box::new(move || {
            last_key.set(Some(Instant::now()));
            if shown.load(Ordering::SeqCst) {
                events.send(Msg::KeyDown);
            }
        }))
    };
    Watches {
        _pointer: pointer
            .map_err(|error| log::warn!("the pill cannot watch the pointer: {error:#}"))
            .ok(),
        _apps: apps
            .map_err(|error| log::debug!("pill: no app switch watch, {error:#}"))
            .ok(),
        _keys: keys
            .map_err(|error| log::debug!("pill: no key watch, {error:#}"))
            .ok(),
    }
}

/// Where a shown pill is: its parts, the menu open on it, and the side its menus open on.
#[derive(Debug, Clone, Copy)]
struct ShownAt {
    placed: Placed,
    open: Option<MenuKind>,
    menus: CaretSide,
}

/// The pill, a global: the listener, the worker and the watches while on, and the pill shown.
/// They run while its window is wanted (`[selection] buttons`) or the quick action Read aloud
/// is. Main thread only.
pub struct Pill {
    hub: SelectionHub,
    engine: PressEngine,
    /// Whether the clipboard the quick action would press an offered Copy over is kept.
    kept: Keeps,
    platform: Platform,
    events: Events,
    sink: Box<dyn PillSink>,
    /// Counts the times it was switched on; the messages of an earlier run are dropped.
    run: u64,
    running: Option<Running>,
    closer: Closer,
    /// Where the pill shown now is, its menu open, and the side its menus open on.
    placed: Option<ShownAt>,
    /// Where the pointer was last seen since the pill shown now showed.
    pointer: Option<(f64, f64)>,
    /// Whether a pill is shown, for the watches' callbacks.
    shown: Arc<AtomicBool>,
    last_key: LastKey,
    /// The tick due at the shown pill's timeout, and when.
    tick: Option<(Instant, Task<()>)>,
    /// The countdown the sink was told last.
    countdown: Option<Countdown>,
    denied: Denied,
    /// The pill's window shows at a selection (`[selection] buttons`).
    window: bool,
    /// The quick action Read aloud reads each selection: it is chosen and can run.
    reads: bool,
    /// Read aloud's readiness at the last `apply`.
    read_aloud: Readiness,
    /// The last gesture the quick action read, so it reads one at most once.
    read_at: Option<u64>,
}

impl Global for Pill {}

/// A pill that is on.
struct Running {
    listener: Listener,
    inbox: Inbox,
    _watches: Watches,
}

/// Starts the pill on `hub` with `engine`, the ones copy on select has, and the clipboard's
/// `kept`, switched on as `[selection] buttons` and `quick_action` say.
pub fn start(hub: SelectionHub, engine: PressEngine, kept: Keeps, cx: &mut App) {
    let platform = Platform::system();
    let sink = view::WindowSink::new(platform.board.clone());
    install(hub, engine, kept, platform, Box::new(sink), cx);
    apply(cx);
}

/// Switches the pill as `[selection] buttons` (its window) and `quick_action` say, Read aloud
/// only while it can run, after a change of one of them, of `button_size` (read at each show)
/// or of Read aloud's readiness (`follow`); nothing where the pill was never started.
pub fn apply(cx: &mut App) {
    if cx.has_global::<Pill>() {
        let window = settings::read(cx).buttons;
        let read_aloud = act::read_aloud(cx);
        let reads =
            act::quick_action(cx) == QuickAction::ReadAloud && read_aloud == Readiness::Ready;
        cx.update_global::<Pill, _>(|pill, cx| {
            pill.read_aloud = read_aloud;
            pill.want(window, reads, cx);
        });
    }
}

/// Applies again (`apply`) when Read aloud's readiness differs from the last `apply`'s; true
/// then. Nothing where the pill was never started.
pub fn follow(cx: &mut App) -> bool {
    let changed = cx
        .try_global::<Pill>()
        .is_some_and(|pill| pill.read_aloud != act::read_aloud(cx));
    if changed {
        apply(cx);
    }
    changed
}

/// Makes the pill global with its main-thread loop, switched off.
fn install(
    hub: SelectionHub,
    engine: PressEngine,
    kept: Keeps,
    platform: Platform,
    sink: Box<dyn PillSink>,
    cx: &mut App,
) {
    let (sender, mut receiver) = mpsc::unbounded();
    let events = Events(sender);
    cx.set_global(Pill {
        hub,
        engine,
        kept,
        platform,
        denied: Denied::new(events.clone()),
        events,
        sink,
        run: 0,
        running: None,
        closer: Closer::default(),
        placed: None,
        pointer: None,
        shown: Arc::default(),
        last_key: Rc::default(),
        tick: None,
        countdown: None,
        window: true,
        reads: false,
        read_aloud: Readiness::NotReady,
        read_at: None,
    });
    cx.spawn(async move |cx| {
        while let Some(msg) = receiver.next().await {
            cx.update(|cx| cx.update_global::<Pill, _>(|pill, cx| pill.handle(msg, cx)));
        }
    })
    .detach();
}

/// Switches the pill on or off; on again after a failure tries again.
pub fn set_on(on: bool, cx: &mut App) {
    cx.update_global::<Pill, _>(|pill, cx| pill.set_on(on, cx));
}

/// Tries again to start a pill that is wanted but whose listener could not start; nothing
/// otherwise.
pub fn retry(cx: &mut App) {
    if cx.try_global::<Pill>().is_some_and(|pill| {
        (pill.window || pill.reads) && pill.running.is_none() && pill.denied.get()
    }) {
        set_on(true, cx);
    }
}

/// Whether the pill needs the Accessibility permission: reading selections needs it here, the
/// pill is on and its last read failed for want of it, or its listener could not start.
pub fn needs_accessibility(cx: &App) -> bool {
    cx.try_global::<Pill>().is_some_and(|pill| {
        pill.platform.needs_permission && (pill.window || pill.reads) && pill.denied.get()
    })
}

impl Pill {
    /// Wants the window (`window`) and the quick action Read aloud (`reads`); runs while one
    /// is wanted. Without the window a shown pill closes, its run going on.
    fn want(&mut self, window: bool, reads: bool, cx: &mut App) {
        (self.window, self.reads) = (window, reads);
        if let Some(running) = &mut self.running {
            running.listener.set_clicks(window);
        }
        if !window {
            self.close_with(Event::SwitchedOff, cx);
            self.schedule(cx);
        }
        self.set_on(window || reads, cx);
    }

    /// On: the listener watches and fetches, and gets clicks' ends while the window is wanted;
    /// the worker and the watches run. Off: all of that stopped and a shown pill closed. A
    /// listener that cannot start warns once.
    fn set_on(&mut self, on: bool, cx: &mut App) {
        if !on {
            self.denied.set(false);
        }
        if on == self.running.is_some() {
            return;
        }
        if !on {
            self.close_with(Event::SwitchedOff, cx);
            self.schedule(cx);
            self.run += 1;
            if let Some(mut running) = self.running.take() {
                running.listener.stop();
            }
            log::info!("pill: switched off");
            return;
        }
        self.run += 1;
        let run = self.run;
        let counted = {
            let events = self.events.clone();
            move || events.send(Msg::Counted { run })
        };
        let listener = self.hub.listen(counted).and_then(|mut listener| {
            // Before watching: a press made before fetching is on is never kept.
            listener.set_fetching(true);
            listener.set_clicks(self.window);
            listener.set_watching(true)?;
            Ok(listener)
        });
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                if !self.denied.set(true) {
                    log::warn!("the pill cannot watch selections: {error:#}");
                }
                return;
            }
        };
        let inbox = listener.inbox();
        if let Err(error) =
            (self.platform.worker)(self.trigger(), inbox.clone(), self.events.clone(), run)
        {
            log::error!("the pill cannot start its thread: {error}");
            return;
        }
        self.running = Some(Running {
            listener,
            inbox,
            _watches: (self.platform.watch)(&self.events, &self.shown, &self.last_key),
        });
        self.denied.set(false);
        log::info!("pill: switched on");
    }

    /// How the worker reads and waits, telling `denied`.
    fn trigger(&self) -> Trigger {
        Trigger {
            bounds: Box::new(self.platform.bounds),
            calm: self.platform.calm,
            settle: toolcrab_platform::SETTLE,
            again: trigger::AGAIN,
            denied: self.denied.clone(),
        }
    }

    fn handle(&mut self, msg: Msg, cx: &mut App) {
        match msg {
            Msg::Found { run, candidate } if run == self.run => self.found(candidate, cx),
            Msg::Counted { run } if run == self.run => {
                if let Some(running) = &self.running {
                    let count = running.inbox.gestures();
                    self.close_with(Event::Counted(count), cx);
                }
            }
            Msg::Found { .. } | Msg::Counted { .. } => {}
            Msg::Pointer(PointerEvent::Down { at, .. }) => {
                self.pointer = Some(at);
                self.close_with(Event::Pressed(at), cx);
                // A press beside an open menu, inside the pill, closes the menu alone.
                if let Some(ShownAt {
                    placed:
                        Placed {
                            row,
                            menu: Some(menu),
                            ..
                        },
                    ..
                }) = self.placed
                    && !row.contains(at)
                    && !menu.contains(at)
                {
                    self.relayout(None, cx);
                }
            }
            Msg::Pointer(PointerEvent::Moved(x, y)) => {
                self.pointer = Some((x, y));
                self.close_with(Event::Moved((x, y)), cx);
            }
            Msg::Menu(menu) => self.relayout(menu, cx),
            Msg::Pointer(PointerEvent::Up(..)) => {}
            Msg::AppSwitched => self.close_with(Event::AppSwitched, cx),
            Msg::KeyDown => self.close_with(Event::KeyDown, cx),
            Msg::Tick => {
                // An early tick closes nothing; the next `schedule` arms a new one.
                self.tick = None;
                self.close_with(Event::Tick, cx);
            }
            Msg::Clicked => self.close_with(Event::Clicked, cx),
            Msg::Dismissed => self.close_with(Event::Dismissed, cx),
            // Deferred: the need is read from the global, lent out to this call.
            Msg::NeedChanged => cx.defer(self.platform.need_changed),
        }
        self.schedule(cx);
    }

    /// The main thread's last check of `candidate`, the quick action Read aloud on it, then
    /// the pill at its place while its window is wanted.
    fn found(&mut self, candidate: Candidate, cx: &mut App) {
        let Some(running) = &self.running else {
            return;
        };
        let inbox = running.inbox.clone();
        let gestures = candidate.gestures;
        if let Err(why) = recheck(&candidate, inbox.gestures(), inbox.source().front())
            .and_then(|()| no_key_since(&candidate, self.last_key.get()))
        {
            return decline(&inbox, gestures, why);
        }
        self.quick_read(&candidate, &inbox, cx);
        if !self.window {
            return decline(&inbox, gestures, NoPill::Off);
        }
        let displays = (self.platform.displays)();
        let origin = &candidate.origin;
        let shape = self.sink.shape(&candidate.source, origin.editability, cx);
        let side = match &origin.app {
            Some(app) if shows_a_panel_above_selection(app) => {
                log::debug!("pill: below the selection in {app}, its own panel is above");
                CaretSide::Below
            }
            _ => CaretSide::Above,
        };
        let frame = selection_frame(
            origin.rect,
            origin.pointer,
            &displays,
            shape.size,
            shape.lead,
            side,
        );
        let Some(frame) = frame else {
            return decline(&inbox, gestures, NoPill::NoDisplay);
        };
        let now = Instant::now();
        if let Some(closed) = self.closer.show(gestures, frame, now) {
            self.closed(closed, cx);
        }
        self.shown.store(true, Ordering::SeqCst);
        let side = away(frame, origin.rect, origin.pointer);
        let menus = match toolcrab_platform::display_under(frame, &displays) {
            Some(display) => menus_side(frame, display.visible, shape.menu_height, side),
            None => side,
        };
        self.placed = Some(ShownAt {
            placed: Placed::row(frame),
            open: None,
            menus,
        });
        self.pointer = None;
        let shown = Shown {
            gestures,
            away: side,
            menus,
            source: candidate.source,
            origin: candidate.origin,
            frame,
            copied: inbox.copied(),
            came: candidate.came,
        };
        self.sink
            .show(shown, &self.engine, &inbox, &self.events, cx);
    }

    /// The quick action Read aloud on `candidate` while it is wanted, once per gesture; never
    /// for a click, which must not start speech.
    fn quick_read(&mut self, candidate: &Candidate, inbox: &Inbox, cx: &mut App) {
        if !self.reads
            || candidate.kind == GestureKind::Click
            || self.read_at == Some(candidate.gestures)
        {
            return;
        }
        self.read_at = Some(candidate.gestures);
        let read = QuickRead {
            gestures: candidate.gestures,
            source: candidate.source.clone(),
            origin: candidate.origin.clone(),
            inbox: inbox.clone(),
            engine: self.engine.clone(),
            board: self.platform.board.clone(),
            kept: self.kept.clone(),
        };
        act::quick_read(read, cx);
    }

    /// Takes `event` now, closing the pill shown when it says so.
    fn close_with(&mut self, event: Event, cx: &mut App) {
        if let Some(closed) = self.closer.on(event, Instant::now()) {
            self.closed(closed, cx);
            self.shown.store(false, Ordering::SeqCst);
        }
    }

    /// Lays the pill shown out again with `menu` open: its row stays where it is but for a new
    /// width, which is pushed into its display sideways; the same menu still open keeps its
    /// place (`Placed::kept`), a menu that opens goes beside the row on the pill's menus' side
    /// (`Placed::with_menu`); the closer gets the new frame, its time kept.
    fn relayout(&mut self, menu: Option<MenuKind>, cx: &mut App) {
        let Some(at) = self.placed else {
            return;
        };
        let Some(reshaped) = self.sink.reshape(menu, cx) else {
            return;
        };
        let was = at.placed.row;
        let displays = (self.platform.displays)();
        let display = toolcrab_platform::display_under(was, &displays);
        let mut row = ScreenRect {
            width: reshaped.size.0,
            ..was
        };
        if row.width != was.width
            && let Some(display) = display
        {
            let band = ScreenRect {
                y: row.y,
                height: row.height,
                ..display.visible
            };
            row = toolcrab_platform::pushed_in(row.x, row.y, (row.width, row.height), band);
        }
        let open = menu.filter(|_| reshaped.menu.is_some());
        let placed = match (reshaped.menu, at.placed.menu, display) {
            (Some((_, size)), Some(menu), _) if open == at.open => Placed::kept(row, menu, size),
            (Some((span, size)), _, Some(display)) => {
                Placed::with_menu(row, span, size, display.visible, at.menus)
            }
            _ => Placed::row(row),
        };
        let open = open.filter(|_| placed.menu.is_some());
        self.placed = Some(ShownAt { placed, open, ..at });
        self.closer
            .reframe(placed.frame, self.pointer, Instant::now());
        self.sink.place(placed, cx);
    }

    /// A pill closed, its menu with it: the hub forgets its gesture's copied text, but for a
    /// click.
    fn closed(&mut self, closed: Closed, cx: &mut App) {
        self.placed = None;
        if closed.reason.forgets()
            && let Some(running) = &self.running
        {
            running.inbox.forget_copied(closed.gestures);
        }
        self.sink.close(closed, cx);
    }

    /// Keeps one tick due at the shown pill's timeout, none while there is none, and tells the
    /// sink a changed countdown.
    fn schedule(&mut self, cx: &mut App) {
        let countdown = self.closer.countdown();
        if countdown != self.countdown {
            self.countdown = countdown;
            if let Some(countdown) = countdown {
                self.sink.countdown(countdown, cx);
            }
        }
        let deadline = self.closer.deadline();
        if self.tick.as_ref().map(|(at, _)| *at) == deadline {
            return;
        }
        self.tick = deadline.map(|at| {
            let events = self.events.clone();
            let task = cx.spawn(async move |cx| {
                let wait = at.saturating_duration_since(Instant::now());
                cx.background_executor().timer(wait).await;
                events.send(Msg::Tick);
            });
            (at, task)
        });
    }
}

/// The debug line of a pill shown.
fn log_shown(shown: &Shown) {
    log::debug!(
        "pill: gesture {} shown for {} in pid {}, {}, copied {}, {} ms after its end",
        shown.gestures,
        shown.source.describe(),
        act::pid_text(shown.origin.pid),
        place_text(shown.frame, shown.origin.rect, shown.origin.pointer),
        copied_name(shown.copied),
        shown.came.elapsed().as_millis(),
    );
}

/// Where a pill at `frame` stands, the selection's rect `rect` the app told and `pointer`, and
/// which of them it stands by (`by_rect`): numbers in whole points only.
fn place_text(frame: ScreenRect, rect: Option<ScreenRect>, pointer: (f64, f64)) -> String {
    let told = match rect {
        Some(rect) => format!(
            "rect x {:.0} y {:.0} w {:.0} h {:.0}",
            rect.x, rect.y, rect.width, rect.height
        ),
        None => "no rect".to_owned(),
    };
    let by = if by_rect(frame, rect, pointer).is_some() {
        "the selection's rect"
    } else {
        "the pointer"
    };
    format!(
        "at x {:.0} y {:.0} w {:.0} h {:.0}, {told}, pointer x {:.0} y {:.0}, by {by}",
        frame.x, frame.y, frame.width, frame.height, pointer.0, pointer.1
    )
}

/// The debug line of a pill closed.
fn log_closed(closed: &Closed) {
    log::debug!(
        "pill: gesture {} closed, {}, after {} ms",
        closed.gestures,
        closed.reason.name(),
        closed.shown_for.as_millis()
    );
}

fn copied_name(copied: CopiedState) -> &'static str {
    match copied {
        CopiedState::Empty => "nothing",
        CopiedState::Awaited => "awaited",
        CopiedState::Text => "text",
        CopiedState::NoText => "no text",
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::TestAppContext;
    use toolcrab_platform::{DisplayId, FakeSelection};

    use toolcrab_clipboard::SELECTION;
    use toolcrab_platform::{
        ClickRead, CopyFocus, CopyOffer, Editability, Pasteboard, PasteboardContent,
        PasteboardRead, Pid, RichText, SelectionEnd,
    };
    use toolcrab_ui::feature::read_given;
    use toolcrab_ui::testing::register;

    use super::act::{Clicks, PillButton};
    use super::close::CloseReason;
    use super::test_support::{
        APP, Board, History, Runs, Writes, action, end, keeps, offer, press, read_of,
    };
    use super::*;

    #[test]
    fn the_tooltips_go_on_the_side_away_from_the_selection_or_the_pointer() {
        let at = |y: f64| ScreenRect {
            x: 100.0,
            y,
            width: 180.0,
            height: 36.0,
        };
        let selection = Some(ScreenRect {
            x: 50.0,
            y: 300.0,
            width: 400.0,
            height: 60.0,
        });
        let pointer = (200.0, 340.0);
        assert_eq!(away(at(260.0), selection, pointer), CaretSide::Above);
        assert_eq!(away(at(364.0), selection, pointer), CaretSide::Below);
        assert_eq!(
            away(at(300.0), None, pointer),
            CaretSide::Above,
            "by the pointer"
        );
        assert_eq!(
            away(at(344.0), None, pointer),
            CaretSide::Below,
            "by the pointer"
        );
        assert_eq!(
            away(at(320.0), selection, (200.0, 310.0)),
            CaretSide::Below,
            "across the selection: by the pointer"
        );
    }

    #[test]
    fn a_pill_by_the_pointer_far_from_the_selections_rect_turns_its_tooltips_from_the_pointer() {
        let at = |y: f64| ScreenRect {
            x: 100.0,
            y,
            width: 180.0,
            height: 36.0,
        };
        let far_above = Some(ScreenRect {
            x: 50.0,
            y: 100.0,
            width: 400.0,
            height: 100.0,
        });
        assert_eq!(
            away(at(556.0), far_above, (200.0, 600.0)),
            CaretSide::Above,
            "wholly below a rect 400 points up, above the pointer: away from the pointer"
        );
        let far_below = Some(ScreenRect {
            x: 50.0,
            y: 800.0,
            width: 400.0,
            height: 100.0,
        });
        assert_eq!(
            away(at(308.0), far_below, (200.0, 300.0)),
            CaretSide::Below,
            "wholly above a rect 500 points down, below the pointer: away from the pointer"
        );
        let slack = Some(ScreenRect {
            x: 50.0,
            y: 164.0,
            width: 400.0,
            height: 596.0,
        });
        assert_eq!(
            away(at(768.0), slack, (200.0, 755.0)),
            CaretSide::Below,
            "below the rect's bottom edge in reach: away from the rect"
        );
        assert_eq!(
            away(at(711.0), slack, (200.0, 755.0)),
            CaretSide::Above,
            "across the rect: away from the pointer"
        );
    }

    #[test]
    fn the_shown_line_tells_the_rect_the_pointer_and_what_the_pill_stands_by() {
        let frame = ScreenRect {
            x: 282.4,
            y: 411.6,
            width: 180.0,
            height: 36.0,
        };
        let far = ScreenRect {
            x: 200.0,
            y: 100.0,
            width: 600.0,
            height: 900.0,
        };
        assert_eq!(
            place_text(frame, Some(far), (300.0, 455.5)),
            "at x 282 y 412 w 180 h 36, rect x 200 y 100 w 600 h 900, pointer x 300 y 456, \
             by the pointer",
            "a rect told but out of reach: by the pointer, whole points"
        );
        assert_eq!(
            place_text(frame, None, (300.0, 455.5)),
            "at x 282 y 412 w 180 h 36, no rect, pointer x 300 y 456, by the pointer"
        );
        let near = ScreenRect {
            y: 456.0,
            height: 20.0,
            ..far
        };
        assert_eq!(
            place_text(frame, Some(near), (300.0, 466.0)),
            "at x 282 y 412 w 180 h 36, rect x 200 y 456 w 600 h 20, pointer x 300 y 466, \
             by the selection's rect"
        );
    }

    /// What the sink was told.
    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Shown {
            gestures: u64,
            frame: ScreenRect,
            away: CaretSide,
            menus: CaretSide,
            rect_found: bool,
        },
        Closed(CloseReason),
        Placed(Placed),
    }

    /// The span of every test pill's ⚡ button, and the size of its menu.
    const MENU_SPAN: (f64, f64) = (120.0, 28.0);
    const MENU_SIZE: (f64, f64) = (100.0, 90.0);

    /// What the sink was told, apart the countdowns it was told, and how much wider than
    /// `PILL_SIZE` its `reshape` lays the row out, its ⚡ button as much wider.
    #[derive(Clone, Default)]
    struct Recorder(
        Rc<RefCell<Vec<Told>>>,
        Rc<RefCell<Vec<Countdown>>>,
        Rc<Cell<f64>>,
    );

    /// The size every test pill is.
    const PILL_SIZE: (f64, f64) = (180.0, 36.0);
    /// Every test pill's lead.
    const PILL_LEAD: f64 = 18.0;

    impl PillSink for Recorder {
        fn shape(&mut self, _: &PillSource, _: Editability, _: &App) -> PillShape {
            PillShape {
                size: PILL_SIZE,
                lead: PILL_LEAD,
                menu_height: MENU_SIZE.1,
            }
        }

        fn show(&mut self, shown: Shown, _: &PressEngine, _: &Inbox, _: &Events, _: &mut App) {
            self.0.borrow_mut().push(Told::Shown {
                gestures: shown.gestures,
                frame: shown.frame,
                away: shown.away,
                menus: shown.menus,
                rect_found: shown.origin.rect.is_some(),
            });
        }

        fn reshape(&mut self, menu: Option<MenuKind>, _: &App) -> Option<Reshaped> {
            let wider = self.2.get();
            Some(Reshaped {
                size: (PILL_SIZE.0 + wider, PILL_SIZE.1),
                menu: menu.map(|_| ((MENU_SPAN.0, MENU_SPAN.1 + wider), MENU_SIZE)),
            })
        }

        fn place(&mut self, placed: Placed, _: &mut App) {
            self.0.borrow_mut().push(Told::Placed(placed));
        }

        fn countdown(&mut self, countdown: Countdown, _: &mut App) {
            self.1.borrow_mut().push(countdown);
        }

        fn close(&mut self, closed: Closed, _: &mut App) {
            self.0.borrow_mut().push(Told::Closed(closed.reason));
        }
    }

    thread_local! {
        static LIVE_WATCHES: Cell<usize> = const { Cell::new(0) };
    }

    struct FakeWatch;

    impl FakeWatch {
        fn boxed() -> Box<Self> {
            LIVE_WATCHES.with(|live| live.set(live.get() + 1));
            Box::new(Self)
        }
    }

    impl Drop for FakeWatch {
        fn drop(&mut self) {
            LIVE_WATCHES.with(|live| live.set(live.get() - 1));
        }
    }

    impl PointerWatch for FakeWatch {}
    impl ActivationWatch for FakeWatch {}
    impl HotkeyRegistration for FakeWatch {}

    fn live_watches() -> usize {
        LIVE_WATCHES.with(Cell::get)
    }

    fn platform(board: OpenBoard) -> Platform {
        Platform {
            bounds: |_| None,
            displays: || {
                let frame = ScreenRect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                };
                vec![Display {
                    id: DisplayId(1),
                    frame,
                    visible: frame,
                    scale: 2.0,
                }]
            },
            watch: |_, _, _| Watches {
                _pointer: Some(FakeWatch::boxed()),
                _apps: Some(FakeWatch::boxed()),
                _keys: Some(FakeWatch::boxed()),
            },
            calm: Duration::ZERO,
            // The test drives the worker's steps itself: the test scheduler allows one thread.
            worker: |_, _, _, _| Ok(()),
            board,
            need_changed: |cx| cx.default_global::<NeedTold>().0 += 1,
            needs_permission: true,
        }
    }

    /// The times the pill told a change of its need.
    #[derive(Default)]
    struct NeedTold(usize);

    impl Global for NeedTold {}

    fn need_told(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.try_global::<NeedTold>().map_or(0, |told| told.0))
    }

    /// The pill's need, and the Accessibility items the island shows for it while the
    /// permission is missing.
    fn need(cx: &mut TestAppContext) -> (bool, usize) {
        cx.update(|cx| {
            let needed = crate::permissions::needs_accessibility(cx);
            (
                needed,
                crate::attention::accessibility_items(false, needed).len(),
            )
        })
    }

    struct Rig {
        selection: FakeSelection,
        engine: PressEngine,
        board: Board,
        told: Recorder,
        /// The clipboard the pill presses an offered Copy on, holding "earlier".
        writes: Writes,
        /// The texts the clipboard history holds for the quick action's `kept`: "earlier".
        history: History,
    }

    /// A pill on a fake selection of "hello world" in `APP`, switched on.
    fn on(cx: &mut TestAppContext) -> Rig {
        let selection = FakeSelection::default();
        selection.bring_to_front(Some(APP));
        selection.select(Some(read_of("hello world", None)));
        let hub = SelectionHub::new({
            let selection = selection.clone();
            move || Ok(Box::new(selection.clone()))
        });
        let (engine, told) = (PressEngine::default(), Recorder::default());
        let writes = Writes::holding("earlier");
        let history = History::new(std::sync::Mutex::new(vec!["earlier".into()]));
        let platform = platform(writes.open());
        cx.update(|cx| {
            let kept = keeps(&history);
            install(
                hub,
                engine.clone(),
                kept,
                platform,
                Box::new(told.clone()),
                cx,
            );
            set_on(true, cx);
        });
        Rig {
            selection,
            engine,
            board: Board::default(),
            told,
            writes,
            history,
        }
    }

    impl Rig {
        fn told(&self) -> Vec<Told> {
            self.told.0.borrow().clone()
        }

        /// A gesture's end in the app, taken through the worker's steps, and the pill it shows.
        fn shown(&self, cx: &mut TestAppContext) -> u64 {
            self.gesture(cx);
            match self.told().last() {
                Some(Told::Shown { gestures, .. }) => *gestures,
                other => panic!("not shown: {other:?}"),
            }
        }

        /// A gesture's end in the app, taken through the worker's steps; the run and the
        /// candidate sent to the pill.
        fn gesture(&self, cx: &mut TestAppContext) -> (u64, Candidate) {
            assert!(self.selection.end(end()), "watched");
            match self.consider(cx) {
                (run, trigger::Considered::Show(candidate)) => {
                    let found = candidate.clone();
                    send(Msg::Found { run, candidate }, cx);
                    (run, found)
                }
                (_, other) => panic!("no candidate: {other:?}"),
            }
        }

        /// A plain click in the app through the hub, its `on_click` told the pill.
        fn click(&self, cx: &mut TestAppContext) {
            assert!(self.selection.click_at(SelectionEnd {
                kind: GestureKind::Click,
                ..end()
            }));
            cx.run_until_parked();
        }

        /// The worker's steps for the end waiting, with no waits for a click: the run and what
        /// the end came to.
        fn consider(&self, cx: &mut TestAppContext) -> (u64, trigger::Considered) {
            let (inbox, run) = (inbox(cx), run(cx));
            let (end, gestures) = inbox.next(Some(Instant::now())).unwrap().unwrap();
            send(Msg::Counted { run }, cx);
            let trigger = Trigger {
                settle: Duration::ZERO,
                again: Duration::ZERO,
                ..cx.update(|cx| cx.global::<Pill>().trigger())
            };
            (run, trigger.consider(&inbox, end, gestures, Instant::now()))
        }

        fn press(&self, cx: &mut TestAppContext) -> toolcrab_core::selection::Press {
            press(&self.engine, &self.board, &self.selection, &inbox(cx))
        }
    }

    fn inbox(cx: &mut TestAppContext) -> Inbox {
        cx.update(|cx| cx.global::<Pill>().running.as_ref().unwrap().inbox.clone())
    }

    fn send(msg: Msg, cx: &mut TestAppContext) {
        cx.update(|cx| cx.global::<Pill>().events.send(msg));
        cx.run_until_parked();
    }

    fn run(cx: &mut TestAppContext) -> u64 {
        cx.update(|cx| cx.global::<Pill>().run)
    }

    #[gpui::test]
    fn on_it_watches_fetches_and_holds_its_watches_and_off_stops_all_of_it(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let (watching, fetching) = cx.update(|cx| {
            let running = cx.global::<Pill>().running.as_ref().unwrap();
            (running.listener.watching(), running.listener.fetching())
        });
        assert!(watching && fetching);
        assert_eq!(
            live_watches(),
            3,
            "the pointer, the app and the key watches"
        );
        cx.update(|cx| set_on(false, cx));
        assert!(cx.update(|cx| cx.global::<Pill>().running.is_none()));
        assert_eq!(live_watches(), 0, "dropped");
        assert!(!rig.selection.end(end()), "the hub no longer watches");
        cx.run_until_parked();
        assert_eq!(rig.told(), [], "nothing shown");
        cx.update(|cx| set_on(true, cx));
        assert_eq!(live_watches(), 3, "on again");
        assert_eq!(rig.shown(cx), 1, "a new listener");
    }

    #[gpui::test]
    fn a_denied_read_raises_the_need_at_once_and_a_good_read_or_off_drops_it(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        cx.update(|cx| register(Vec::new(), cx));
        assert_eq!(need(cx), (false, 0), "no warning before a failed read");
        let trigger = cx.update(|cx| cx.global::<Pill>().trigger());
        trigger.note_read(1, &Err(anyhow::anyhow!("no permission")), 1);
        cx.run_until_parked();
        assert_eq!(need_told(cx), 1, "told");
        assert_eq!(need(cx), (true, 1), "the Accessibility item");
        trigger.note_read(2, &Err(anyhow::anyhow!("no permission")), 1);
        cx.run_until_parked();
        assert_eq!(need_told(cx), 1, "no change, nothing told");
        assert_eq!(rig.shown(cx), 1, "a good read");
        assert_eq!(need_told(cx), 2);
        assert_eq!(need(cx), (false, 0), "the item is gone");
        trigger.note_read(3, &Err(anyhow::anyhow!("no permission")), 1);
        cx.update(|cx| set_on(false, cx));
        cx.run_until_parked();
        assert_eq!(need_told(cx), 4);
        assert_eq!(need(cx), (false, 0), "off: nothing is needed");
    }

    #[gpui::test]
    fn where_reading_needs_no_permission_a_denied_read_asks_for_none(cx: &mut TestAppContext) {
        let _rig = on(cx);
        cx.update(|cx| {
            register(Vec::new(), cx);
            cx.global_mut::<Pill>().platform.needs_permission = false;
        });
        let trigger = cx.update(|cx| cx.global::<Pill>().trigger());
        trigger.note_read(1, &Err(anyhow::anyhow!("UI Automation failed")), 1);
        cx.run_until_parked();
        assert_eq!(need(cx), (false, 0), "no Accessibility item (Windows)");
    }

    #[gpui::test]
    fn a_listener_that_could_not_start_is_needed_and_starts_at_a_retry(cx: &mut TestAppContext) {
        let selection = FakeSelection::default();
        let fails = Arc::new(AtomicBool::new(true));
        let hub = SelectionHub::new({
            let (selection, fails) = (selection.clone(), fails.clone());
            move || {
                if fails.load(Ordering::SeqCst) {
                    anyhow::bail!("no source");
                }
                Ok(Box::new(selection.clone()))
            }
        });
        let platform = platform(Writes::holding("earlier").open());
        cx.update(|cx| {
            register(Vec::new(), cx);
            install(
                hub,
                PressEngine::default(),
                keeps(&History::default()),
                platform,
                Box::new(Recorder::default()),
                cx,
            );
            set_on(true, cx);
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.global::<Pill>().running.is_none()));
        assert_eq!(need(cx), (true, 1), "the Accessibility item");
        cx.update(retry);
        assert!(
            cx.update(|cx| cx.global::<Pill>().running.is_none()),
            "fails again"
        );
        fails.store(false, Ordering::SeqCst);
        cx.update(retry);
        cx.run_until_parked();
        assert!(
            cx.update(|cx| cx.global::<Pill>().running.is_some()),
            "started"
        );
        assert_eq!(need(cx), (false, 0), "the item is gone");
        assert!(selection.end(end()), "watched");
        cx.update(|cx| set_on(false, cx));
        cx.update(retry);
        assert!(
            cx.update(|cx| cx.global::<Pill>().running.is_none()),
            "switched off: no retry"
        );
        cx.update(|cx| cx.update_global::<Pill, _>(|pill, cx| pill.want(false, false, cx)));
        cx.update(retry);
        assert!(
            cx.update(|cx| cx.global::<Pill>().running.is_none()),
            "not wanted: no retry"
        );
    }

    #[gpui::test]
    fn a_selection_shows_the_pill_by_the_pointer_on_its_display(cx: &mut TestAppContext) {
        let rig = on(cx);
        assert_eq!(rig.shown(cx), 1);
        let Some(Told::Shown {
            frame, rect_found, ..
        }) = rig.told().pop()
        else {
            unreachable!()
        };
        assert!(!rect_found);
        assert_eq!((frame.width, frame.height), PILL_SIZE);
        assert_eq!(
            frame.x + PILL_LEAD,
            test_support::AT.0,
            "the first button's centre at the pointer's x"
        );
        let tick = cx.update(|cx| cx.global::<Pill>().tick.as_ref().map(|(at, _)| *at));
        assert!(tick.is_some(), "a tick due at its timeout");
        send(Msg::Tick, cx);
        assert_eq!(rig.told().len(), 1, "an early tick closes nothing");
        let again = cx.update(|cx| cx.global::<Pill>().tick.as_ref().map(|(at, _)| *at));
        assert_eq!(again, tick, "and is armed again");
        assert!(cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
    }

    fn press_at(at: (f64, f64), cx: &mut TestAppContext) {
        send(Msg::Pointer(PointerEvent::Down { at, from: at }), cx);
    }

    fn centre(rect: ScreenRect) -> (f64, f64) {
        (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    /// The last pill `rig` showed, its quick menu opened now: the row's rect, the side its
    /// menus open on, and where the menu went.
    fn menu_opened(rig: &Rig, cx: &mut TestAppContext) -> (ScreenRect, CaretSide, Placed) {
        let Some((frame, menus)) = rig.told().into_iter().rev().find_map(|told| match told {
            Told::Shown { frame, menus, .. } => Some((frame, menus)),
            _ => None,
        }) else {
            panic!("not shown")
        };
        send(Msg::Menu(Some(MenuKind::Quick)), cx);
        let Some(Told::Placed(placed)) = rig.told().pop() else {
            panic!("{:?}", rig.told())
        };
        (frame, menus, placed)
    }

    /// A pill shown for a selection at `rect`, released at its middle line, its quick menu
    /// opened: as `menu_opened`, with the side away from the selection.
    fn opened_by(
        rig: &Rig,
        rect: ScreenRect,
        cx: &mut TestAppContext,
    ) -> (ScreenRect, CaretSide, CaretSide, Placed) {
        assert!(rig.selection.click());
        let mut found = candidate(inbox(cx).gestures(), Some(APP));
        found.origin.rect = Some(rect);
        found.origin.pointer = (test_support::AT.0, rect.y + rect.height / 2.0);
        let run = run(cx);
        send(
            Msg::Found {
                run,
                candidate: found,
            },
            cx,
        );
        let Some(Told::Shown { away, .. }) = rig.told().pop() else {
            panic!("not shown: {:?}", rig.told())
        };
        let (row, menus, placed) = menu_opened(rig, cx);
        (row, away, menus, placed)
    }

    #[test]
    fn the_menus_side_is_away_where_the_tallest_fits_else_the_other_and_a_smaller_menu_lands_there_too()
     {
        let visible = ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1000.0,
            height: 700.0,
        };
        let row = |y: f64| ScreenRect {
            x: 400.0,
            y,
            width: 300.0,
            height: 36.0,
        };
        let (tallest, smaller) = (200.0, (90.0, 60.0));
        for (at, away, menus) in [
            (300.0, CaretSide::Above, CaretSide::Above),
            (300.0, CaretSide::Below, CaretSide::Below),
            (120.0, CaretSide::Above, CaretSide::Below),
            (600.0, CaretSide::Below, CaretSide::Above),
        ] {
            let decided = menus_side(row(at), visible, tallest, away);
            assert_eq!(decided, menus, "a row at {at}, away {away:?}");
            let menu = Placed::with_menu(row(at), (200.0, 28.0), smaller, visible, decided)
                .menu
                .expect("a menu");
            let above = menu.y + menu.height <= at;
            assert_eq!(
                above,
                decided == CaretSide::Above,
                "{at}: the smaller one too"
            );
        }
    }

    #[gpui::test]
    fn a_pill_above_a_selection_near_the_top_opens_its_menus_below_and_tips_stay_above(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let near_top = ScreenRect {
            x: 200.0,
            y: 60.0,
            width: 400.0,
            height: 20.0,
        };
        let (row, away, menus, placed) = opened_by(&rig, near_top, cx);
        assert!(
            row.y + row.height <= near_top.y,
            "the pill above the selection"
        );
        assert_eq!(away, CaretSide::Above, "the tooltips' side");
        assert_eq!(menus, CaretSide::Below, "no room above for the menu");
        let menu = placed.menu.expect("open");
        assert_eq!(
            menu.y,
            row.y + row.height + menu::GAP,
            "the menu below the row"
        );
        let roomy = ScreenRect {
            y: 400.0,
            ..near_top
        };
        let (_, away, menus, _) = opened_by(&rig, roomy, cx);
        assert_eq!((away, menus), (CaretSide::Above, CaretSide::Above));
    }

    /// Sets the pill shown at `row`, its menu closed.
    fn shown_at(row: ScreenRect, cx: &mut TestAppContext) {
        cx.update(|cx| {
            let at = cx.global_mut::<Pill>().placed.as_mut().expect("shown");
            (at.placed, at.open) = (Placed::row(row), None);
        });
    }

    fn placed_now(rig: &Rig) -> Placed {
        match rig.told().pop() {
            Some(Told::Placed(placed)) => placed,
            other => panic!("not placed: {other:?}"),
        }
    }

    #[gpui::test]
    fn a_row_that_gets_wider_is_pushed_into_its_display_sideways_and_one_that_does_not_stays(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        rig.shown(cx);
        let edge = ScreenRect {
            x: 1920.0 - PILL_SIZE.0 - 10.0,
            y: 500.0,
            width: PILL_SIZE.0,
            height: PILL_SIZE.1,
        };
        shown_at(edge, cx);
        rig.told.2.set(60.0);
        send(Msg::Menu(None), cx);
        let row = placed_now(&rig).row;
        assert_eq!(row.x + row.width, 1920.0, "its right edge at the display's");
        assert_eq!(
            (row.y, row.width, row.height),
            (edge.y, edge.width + 60.0, edge.height)
        );
        let roomy = ScreenRect { x: 600.0, ..edge };
        shown_at(roomy, cx);
        send(Msg::Menu(None), cx);
        assert_eq!(
            placed_now(&rig).row.x,
            roomy.x,
            "with room its left edge stays"
        );
        let wide = ScreenRect {
            width: edge.width + 60.0,
            ..edge
        };
        shown_at(wide, cx);
        send(Msg::Menu(Some(MenuKind::Quick)), cx);
        assert_eq!(
            placed_now(&rig).row,
            wide,
            "a menu opens: the row as it was"
        );
        send(Msg::Menu(None), cx);
        assert_eq!(placed_now(&rig).row, wide, "and closes");
    }

    #[gpui::test]
    fn the_same_menu_asked_while_open_keeps_its_place_and_a_closed_one_opens_under_its_button(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        rig.shown(cx);
        let (row, _, placed) = menu_opened(&rig, cx);
        let open = placed.menu.expect("open");
        rig.told.2.set(40.0);
        send(Msg::Menu(Some(MenuKind::Quick)), cx);
        let kept = placed_now(&rig);
        assert_eq!(kept.row.width, row.width + 40.0, "the row wider");
        assert_eq!(kept.menu, Some(open), "the menu where it was");
        send(Msg::Menu(None), cx);
        send(Msg::Menu(Some(MenuKind::Quick)), cx);
        let anew = placed_now(&rig).menu.expect("open");
        assert_eq!(anew.x, row.x + MENU_SPAN.0, "under its button");
        assert_ne!(anew.x, open.x, "placed anew");
    }

    #[gpui::test]
    fn with_the_menu_open_the_row_stays_the_frame_holds_both_and_the_menu_is_on_the_menus_side(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let countdown =
            |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Pill>().closer.countdown());
        rig.shown(cx);
        let before = countdown(cx);
        let (row, menus, placed) = menu_opened(&rig, cx);
        assert_eq!(placed.row, row, "the row in the same place");
        let menu = placed.menu.expect("the menu open");
        let frame = placed.frame;
        for rect in [row, menu] {
            assert!(
                frame.x <= rect.x
                    && frame.y <= rect.y
                    && rect.x + rect.width <= frame.x + frame.width
                    && rect.y + rect.height <= frame.y + frame.height,
                "{frame:?} holds {rect:?}"
            );
        }
        match menus {
            CaretSide::Above => assert!(menu.y + menu.height < row.y, "above: {menu:?}"),
            CaretSide::Below => assert!(menu.y > row.y + row.height, "below: {menu:?}"),
        }
        assert_eq!(countdown(cx), before, "the time left kept");
        assert!(cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
        send(Msg::Menu(None), cx);
        assert_eq!(rig.told().pop(), Some(Told::Placed(Placed::row(row))));
        assert_eq!(countdown(cx), before);
    }

    #[gpui::test]
    fn a_press_on_the_menu_keeps_it_one_beside_it_closes_it_and_one_outside_closes_the_pill(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        rig.shown(cx);
        let (row, _, placed) = menu_opened(&rig, cx);
        let menu = placed.menu.expect("open");
        let told = rig.told().len();
        press_at(centre(menu), cx);
        press_at(centre(row), cx);
        assert_eq!(
            rig.told().len(),
            told,
            "a press on the menu or the row does nothing"
        );
        let beside = (row.x + 1.0, menu.y + 1.0);
        assert!(placed.frame.contains(beside) && !menu.contains(beside));
        press_at(beside, cx);
        assert_eq!(
            rig.told()[told..],
            [Told::Placed(Placed::row(row))],
            "the menu closed, the pill stays"
        );
        assert!(cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
        let (_, _, placed) = menu_opened(&rig, cx);
        press_at((placed.frame.x - 5.0, placed.frame.y - 5.0), cx);
        assert_eq!(
            rig.told().pop(),
            Some(Told::Closed(CloseReason::OutsidePress))
        );
        send(Msg::Menu(Some(MenuKind::Quick)), cx);
        assert_eq!(
            rig.told().pop(),
            Some(Told::Closed(CloseReason::OutsidePress)),
            "a closed pill opens no menu"
        );
    }

    #[gpui::test]
    fn a_pin_keeps_the_more_menu_at_its_rect_and_the_time_left_while_the_row_changes_and_the_other_menu_replaces_it(
        cx: &mut TestAppContext,
    ) {
        let more = MenuKind::More("text");
        let rig = on(cx);
        rig.shown(cx);
        send(Msg::Menu(Some(more)), cx);
        let placed = placed_now(&rig);
        let open = placed.menu.expect("open");
        let deadline =
            |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Pill>().closer.deadline());
        let left = deadline(cx);
        for wider in [40.0, -20.0] {
            rig.told.2.set(wider);
            send(Msg::Menu(Some(more)), cx);
            let kept = placed_now(&rig);
            assert_eq!(kept.row.width, placed.row.width + wider, "the row changed");
            assert_eq!((kept.row.x, kept.row.y), (placed.row.x, placed.row.y));
            assert_eq!(kept.menu, Some(open), "{wider}: the menu where it was");
            assert_eq!(deadline(cx), left, "{wider}: the time left kept");
        }
        rig.told.2.set(40.0);
        send(Msg::Menu(Some(MenuKind::Quick)), cx);
        let quick = placed_now(&rig).menu.expect("open");
        assert_eq!(
            quick.x,
            placed.row.x + MENU_SPAN.0,
            "opened anew under its button"
        );
        assert_ne!(quick.x, open.x);
        assert_eq!(
            cx.update(|cx| cx.global::<Pill>().placed.unwrap().open),
            Some(MenuKind::Quick)
        );
        send(Msg::Menu(Some(more)), cx);
        assert_eq!(
            cx.update(|cx| cx.global::<Pill>().placed.unwrap().open),
            Some(more)
        );
    }

    #[gpui::test]
    fn a_menu_that_closes_under_a_still_pointer_lets_the_time_run_on(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        let (_, _, placed) = menu_opened(&rig, cx);
        let on_menu = centre(placed.menu.expect("open"));
        send(Msg::Pointer(PointerEvent::Moved(on_menu.0, on_menu.1)), cx);
        let deadline =
            |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Pill>().closer.deadline());
        assert_eq!(deadline(cx), None, "stopped over the menu");
        send(Msg::Menu(None), cx);
        assert!(deadline(cx).is_some(), "runs on with no move");
        assert!(
            cx.update(|cx| cx.global::<Pill>().tick.is_some()),
            "a tick due"
        );
    }

    #[gpui::test]
    fn a_new_pill_starts_with_no_menu(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        menu_opened(&rig, cx);
        rig.shown(cx);
        let placed = cx.update(|cx| cx.global::<Pill>().placed.map(|at| at.placed));
        assert_eq!(placed.and_then(|placed| placed.menu), None);
    }

    #[gpui::test]
    fn the_sink_is_told_the_countdown_at_show_over_the_pill_and_off_it(cx: &mut TestAppContext) {
        let rig = on(cx);
        let countdowns = || rig.told.1.borrow().clone();
        let before = Instant::now();
        rig.shown(cx);
        let [shown] = countdowns()[..] else {
            panic!("{:?}", countdowns())
        };
        assert_eq!(shown.left, close::TIMEOUT, "full");
        assert!(
            shown.running.is_some_and(|since| since >= before),
            "running"
        );
        send(Msg::Tick, cx);
        assert_eq!(countdowns().len(), 1, "an early tick tells nothing new");
        let inside = (PILL_SIZE.0 / 2.0, PILL_SIZE.1 / 2.0);
        let frame = match rig.told()[0] {
            Told::Shown { frame, .. } => frame,
            _ => unreachable!(),
        };
        let over = (frame.x + inside.0, frame.y + inside.1);
        send(Msg::Pointer(PointerEvent::Moved(over.0, over.1)), cx);
        send(Msg::Pointer(PointerEvent::Moved(over.0 + 1.0, over.1)), cx);
        let stopped = countdowns()[1];
        assert_eq!(countdowns().len(), 2, "told once over it");
        assert_eq!(stopped.running, None, "it stands");
        assert!(stopped.left <= close::TIMEOUT && stopped.left >= close::FLOOR);
        let leave = Instant::now();
        send(Msg::Pointer(PointerEvent::Moved(1800.0, 1000.0)), cx);
        let [.., left] = countdowns()[..] else {
            unreachable!()
        };
        assert_eq!(countdowns().len(), 3);
        assert_eq!(left.left, stopped.left.max(close::FLOOR), "runs on");
        assert!(left.running.is_some_and(|since| since >= leave));
        send(Msg::Dismissed, cx);
        assert_eq!(countdowns().len(), 3, "nothing after it closed");
    }

    #[gpui::test]
    fn a_press_outside_closes_the_pill_and_forgets_the_copied_text(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        let _press = rig.press(cx);
        assert_eq!(inbox(cx).copied(), CopiedState::Awaited);
        send(Msg::Pointer(PointerEvent::down(1800.0, 1000.0)), cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::OutsidePress))
        );
        assert_eq!(inbox(cx).copied(), CopiedState::Empty, "forgotten");
        assert!(!cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
        assert!(
            cx.update(|cx| cx.global::<Pill>().tick.is_none()),
            "no tick left"
        );
    }

    #[gpui::test]
    fn a_click_closes_the_pill_and_keeps_the_copied_text(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        let _press = rig.press(cx);
        send(Msg::Clicked, cx);
        assert_eq!(rig.told().last(), Some(&Told::Closed(CloseReason::Clicked)));
        assert_eq!(
            inbox(cx).copied(),
            CopiedState::Awaited,
            "kept for the button"
        );
    }

    #[gpui::test]
    fn a_close_click_closes_the_pill_and_forgets_the_copied_text(cx: &mut TestAppContext) {
        let rig = on(cx);
        assert_eq!(rig.shown(cx), 1);
        send(Msg::Dismissed, cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::Dismissed))
        );
        assert!(!cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
        assert_eq!(rig.shown(cx), 2, "the next selection shows a pill again");
        let _press = rig.press(cx);
        assert_eq!(inbox(cx).copied(), CopiedState::Awaited);
        send(Msg::Dismissed, cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::Dismissed))
        );
        assert_eq!(inbox(cx).copied(), CopiedState::Empty, "forgotten");
    }

    #[gpui::test]
    fn an_app_switch_and_a_newer_gesture_close_the_pill(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        send(Msg::AppSwitched, cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::AppSwitch))
        );
        rig.shown(cx);
        assert!(rig.selection.click());
        cx.run_until_parked();
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::NewGesture))
        );
    }

    #[gpui::test]
    fn a_key_closes_the_pill_and_forgets_the_copied_text(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        let _press = rig.press(cx);
        send(Msg::KeyDown, cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::KeyPress))
        );
        assert!(!cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
        assert_eq!(inbox(cx).copied(), CopiedState::Empty, "forgotten");
    }

    #[gpui::test]
    fn a_new_pill_replaces_the_shown_one(cx: &mut TestAppContext) {
        let rig = on(cx);
        assert_eq!(rig.shown(cx), 1);
        assert_eq!(rig.shown(cx), 2);
        let told = rig.told();
        assert_eq!(told[1], Told::Closed(CloseReason::NewGesture));
        assert!(
            matches!(told[2], Told::Shown { gestures: 2, .. }),
            "{told:?}"
        );
    }

    #[gpui::test]
    fn apply_switches_the_pill_as_the_setting_says_and_needs_no_pill(cx: &mut TestAppContext) {
        let with = |buttons: bool, cx: &mut TestAppContext| {
            let mut settings = toolcrab_core::Settings::default();
            settings.set_key(toolcrab_clipboard::SELECTION, "buttons", buttons);
            cx.update(|cx| {
                crate::settings::store_for_test(cx, settings);
                apply(cx);
            });
        };
        cx.update(gpui_component::init);
        with(false, cx);
        assert!(cx.update(|cx| !cx.has_global::<Pill>()), "never started");
        let _rig = on(cx);
        with(false, cx);
        assert!(cx.update(|cx| cx.global::<Pill>().running.is_none()), "off");
        assert_eq!(live_watches(), 0);
        with(true, cx);
        assert!(cx.update(|cx| cx.global::<Pill>().running.is_some()), "on");
        assert_eq!(live_watches(), 3);
    }

    #[gpui::test]
    fn switching_off_closes_the_shown_pill(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        cx.update(|cx| set_on(false, cx));
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::SwitchedOff))
        );
        assert!(
            cx.update(|cx| cx.global::<Pill>().tick.is_none()),
            "no tick left"
        );
    }

    fn candidate(gestures: u64, pid: Option<Pid>) -> Candidate {
        Candidate {
            gestures,
            source: PillSource::Text {
                text: "hello world".into(),
                blocks: Vec::new(),
            },
            origin: Origin {
                pid,
                app: None,
                editability: Editability::Editable,
                rect: None,
                pointer: test_support::AT,
            },
            came: Instant::now(),
            kind: GestureKind::Unknown,
        }
    }

    #[gpui::test]
    fn the_main_thread_drops_a_stale_candidate_and_forgets_for_one_it_turns_down(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        assert!(rig.selection.click());
        let gestures = inbox(cx).gestures();
        let run = run(cx);
        let _press = rig.press(cx);
        send(
            Msg::Found {
                run: run - 1,
                candidate: candidate(gestures, Some(APP)),
            },
            cx,
        );
        assert_eq!(rig.told(), [], "an earlier run's");
        assert_eq!(
            inbox(cx).copied(),
            CopiedState::Awaited,
            "not this run's to forget"
        );
        rig.selection.bring_to_front(Some(Pid(8)));
        send(
            Msg::Found {
                run,
                candidate: candidate(gestures, Some(APP)),
            },
            cx,
        );
        assert_eq!(rig.told(), [], "another app is in front");
        assert_eq!(inbox(cx).copied(), CopiedState::Empty, "forgotten");
        rig.selection.bring_to_front(Some(APP));
        send(
            Msg::Found {
                run,
                candidate: candidate(gestures - 1, Some(APP)),
            },
            cx,
        );
        assert_eq!(rig.told(), [], "a newer gesture came");
        send(
            Msg::Found {
                run,
                candidate: candidate(gestures, Some(APP)),
            },
            cx,
        );
        assert!(matches!(rig.told()[..], [Told::Shown { .. }]));
    }

    #[gpui::test]
    fn the_pill_shown_on_a_double_clicked_word_has_its_first_button_right_above_the_pointer(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let word = ScreenRect {
            x: test_support::AT.0 - 20.0,
            y: 390.0,
            width: 60.0,
            height: 20.0,
        };
        assert!(rig.selection.click());
        let mut found = candidate(inbox(cx).gestures(), Some(APP));
        found.origin.rect = Some(word);
        send(
            Msg::Found {
                run: run(cx),
                candidate: found,
            },
            cx,
        );
        let Some(Told::Shown { frame, .. }) = rig.told().pop() else {
            panic!("not shown: {:?}", rig.told())
        };
        assert_eq!(
            frame,
            ScreenRect {
                x: test_support::AT.0 - PILL_LEAD,
                y: word.y - 8.0 - PILL_SIZE.1,
                width: PILL_SIZE.0,
                height: PILL_SIZE.1,
            },
            "not centred on the word"
        );
    }

    #[gpui::test]
    fn in_an_app_with_its_own_panel_above_a_selection_the_pill_goes_below_it(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let lines = ScreenRect {
            x: 200.0,
            y: 390.0,
            width: 400.0,
            height: 20.0,
        };
        let mut shown_in = |app: Option<&str>| {
            assert!(rig.selection.click());
            let mut found = candidate(inbox(cx).gestures(), Some(APP));
            found.origin.app = app.map(toolcrab_platform::AppId::parse);
            found.origin.rect = Some(lines);
            send(
                Msg::Found {
                    run: run(cx),
                    candidate: found,
                },
                cx,
            );
            match rig.told().last() {
                Some(Told::Shown { frame, away, .. }) => (*frame, *away),
                other => panic!("not shown: {other:?}"),
            }
        };
        let (below, away) = shown_in(Some("com.anthropic.claudefordesktop"));
        assert_eq!(below.y, lines.y + lines.height + 8.0, "under the selection");
        assert_eq!(away, CaretSide::Below, "the tooltips under the pill");
        let today = (
            ScreenRect {
                x: test_support::AT.0 - PILL_LEAD,
                y: 346.0,
                width: PILL_SIZE.0,
                height: PILL_SIZE.1,
            },
            CaretSide::Above,
        );
        assert_eq!(shown_in(Some("com.apple.TextEdit")), today, "another app");
        assert_eq!(shown_in(None), today, "no app");
        assert_eq!(below.x, today.0.x, "the same x");
    }

    #[gpui::test]
    fn a_selection_across_messages_whose_rect_starts_far_above_puts_the_pill_by_the_pointer(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let messages = ScreenRect {
            x: 200.0,
            y: 164.0,
            width: 600.0,
            height: 596.0,
        };
        let pointer = (300.0, 755.0);
        assert!(rig.selection.click());
        let mut found = candidate(inbox(cx).gestures(), Some(APP));
        found.origin.rect = Some(messages);
        found.origin.pointer = pointer;
        send(
            Msg::Found {
                run: run(cx),
                candidate: found,
            },
            cx,
        );
        let Some(Told::Shown { frame, away, .. }) = rig.told().pop() else {
            panic!("not shown: {:?}", rig.told())
        };
        assert_eq!(
            frame,
            ScreenRect {
                x: pointer.0 - PILL_LEAD,
                y: messages.y + messages.height + 8.0,
                width: PILL_SIZE.0,
                height: PILL_SIZE.1,
            },
            "under the rect's bottom edge, 5 points from the pointer, not at the top far above"
        );
        assert_eq!(away, CaretSide::Below, "the tooltips under the pill");
        assert_eq!(
            place_text(frame, Some(messages), pointer),
            "at x 282 y 768 w 180 h 36, rect x 200 y 164 w 600 h 596, pointer x 300 y 755, \
             by the selection's rect"
        );
    }

    #[gpui::test]
    fn a_key_after_the_gesture_s_end_means_no_pill_and_no_read_and_one_before_does_not(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(true, "read_aloud"), cx);
        assert!(rig.selection.click());
        let (gestures, run) = (inbox(cx).gestures(), run(cx));
        let _press = rig.press(cx);
        let mut typed = candidate(gestures, Some(APP));
        typed.origin.editability = Editability::ReadOnly;
        let key = typed.came + Duration::from_millis(1);
        cx.update(|cx| cx.global::<Pill>().last_key.set(Some(key)));
        send(
            Msg::Found {
                run,
                candidate: typed.clone(),
            },
            cx,
        );
        assert_eq!(rig.told(), [], "no pill");
        assert_eq!(ran(&runs), Vec::<String>::new(), "no quick read");
        assert_eq!(inbox(cx).copied(), CopiedState::Empty, "forgotten");
        let later = Candidate {
            came: key + Duration::from_millis(1),
            ..typed
        };
        send(
            Msg::Found {
                run,
                candidate: later,
            },
            cx,
        );
        assert!(
            matches!(rig.told()[..], [Told::Shown { .. }]),
            "the key came before"
        );
        assert_eq!(ran(&runs), ["hello world"]);
    }

    /// `[selection]` with `buttons` and `quick_action`.
    fn selection(buttons: bool, quick: &str) -> toolcrab_core::Settings {
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key(SELECTION, "buttons", buttons);
        settings.set_key(SELECTION, "quick_action", quick);
        settings
    }

    /// Stores `settings` as the app's and applies them to the pill.
    fn apply_settings(settings: toolcrab_core::Settings, cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::store_for_test(cx, settings);
            apply(cx);
        });
        cx.run_until_parked();
    }

    /// A pill on a read-only "hello world", with Read aloud's action registered and ready, and
    /// what it ran on.
    fn reader(cx: &mut TestAppContext) -> (Rig, Rc<Cell<bool>>, Runs) {
        cx.update(gpui_component::init);
        let rig = on(cx);
        let (ready, runs) = (Rc::new(Cell::new(true)), Runs::default());
        cx.update(|cx| register(vec![action(read_given::ID, &ready, &runs)], cx));
        rig.select("hello world", None, Editability::ReadOnly);
        (rig, ready, runs)
    }

    impl Rig {
        fn select(&self, text: &str, app: Option<toolcrab_platform::AppId>, at: Editability) {
            self.selection
                .select(Some(toolcrab_platform::SelectionRead {
                    editability: at,
                    ..read_of(text, app)
                }));
        }

        /// The app in front offers its Copy with `focus`, which copies "app words".
        fn offer_copy(&self, focus: CopyFocus) -> CopyOffer {
            let offered = CopyOffer {
                pid: APP,
                focus,
                ..offer(None)
            };
            let board = self.writes.board.clone();
            self.selection.offer_copy(offered.clone(), move || {
                let text = PasteboardContent::Text("app words".into());
                board.write(&text, &RichText::default(), false).unwrap();
            });
            offered
        }

        /// The clicks of the pill shown for `candidate`, as its window makes them.
        fn clicks(&self, candidate: Candidate, cx: &mut TestAppContext) -> Clicks {
            Clicks {
                gestures: candidate.gestures,
                origin: candidate.origin,
                source: candidate.source,
                inbox: inbox(cx),
                events: cx.update(|cx| cx.global::<Pill>().events.clone()),
                board: self.writes.open(),
                engine: self.engine.clone(),
                paste: test_support::pastes().0,
                acted: std::cell::Cell::new(false),
            }
        }
    }

    fn running(cx: &mut TestAppContext) -> bool {
        cx.update(|cx| cx.global::<Pill>().running.is_some())
    }

    fn asks_clicks(cx: &mut TestAppContext) -> bool {
        cx.update(|cx| {
            cx.global::<Pill>()
                .running
                .as_ref()
                .unwrap()
                .listener
                .clicks()
        })
    }

    /// The fake's click read gives the whole field "hello world" from now on.
    fn select_field(rig: &Rig) {
        rig.selection
            .select_on_click(ClickRead::Selected(read_of("hello world", None)));
    }

    #[gpui::test]
    fn the_listener_asks_for_clicks_only_while_the_buttons_are_wanted(cx: &mut TestAppContext) {
        let (_rig, _ready, _runs) = reader(cx);
        assert!(asks_clicks(cx), "the buttons are wanted from the start");
        apply_settings(selection(false, "read_aloud"), cx);
        assert!(running(cx));
        assert!(!asks_clicks(cx), "Read aloud alone asks for none");
        apply_settings(selection(true, "read_aloud"), cx);
        assert!(asks_clicks(cx), "the buttons again");
        apply_settings(selection(false, "nothing"), cx);
        assert!(!running(cx));
        apply_settings(selection(false, "read_aloud"), cx);
        assert!(!asks_clicks(cx), "a listener made for Read aloud alone");
        apply_settings(selection(true, "nothing"), cx);
        assert!(asks_clicks(cx), "the buttons alone");
    }

    #[gpui::test]
    fn a_click_that_selected_its_field_shows_the_pill_and_never_reads_aloud(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(true, "read_aloud"), cx);
        rig.selection
            .select_on_click(ClickRead::Selected(toolcrab_platform::SelectionRead {
                editability: Editability::ReadOnly,
                ..read_of("hello world", None)
            }));
        rig.click(cx);
        let (run, considered) = rig.consider(cx);
        let trigger::Considered::Show(candidate) = considered else {
            panic!("no candidate: {considered:?}");
        };
        assert_eq!(candidate.kind, GestureKind::Click);
        let gestures = candidate.gestures;
        send(Msg::Found { run, candidate }, cx);
        assert!(
            matches!(rig.told()[..], [Told::Shown { gestures: g, .. }] if g == gestures),
            "{:?}",
            rig.told()
        );
        assert_eq!(ran(&runs), Vec::<String>::new(), "a click starts no speech");
        rig.gesture(cx);
        assert_eq!(ran(&runs), ["hello world"], "a selection's does");
    }

    #[gpui::test]
    fn the_count_the_worker_tells_of_a_click_leaves_the_pill_the_click_showed(
        cx: &mut TestAppContext,
    ) {
        let rig = on(cx);
        let first = rig.shown(cx);
        select_field(&rig);
        rig.click(cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::NewGesture)),
            "the click's own count closes the earlier pill at once"
        );
        let (run, considered) = rig.consider(cx);
        let trigger::Considered::Show(candidate) = considered else {
            panic!("no candidate: {considered:?}");
        };
        let clicked = candidate.gestures;
        send(Msg::Found { run, candidate }, cx);
        send(Msg::Counted { run }, cx);
        let told = rig.told();
        assert!(
            matches!(
                told[..],
                [
                    Told::Shown { gestures: a, .. },
                    Told::Closed(CloseReason::NewGesture),
                    Told::Shown { gestures: b, .. },
                ] if a == first && b == clicked
            ),
            "the worker's count of the click and a late one close nothing: {told:?}"
        );
    }

    #[gpui::test]
    fn a_click_outside_a_field_closes_the_pill_at_once_and_gets_none(cx: &mut TestAppContext) {
        let rig = on(cx);
        rig.shown(cx);
        rig.click(cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::NewGesture)),
            "before the worker took it"
        );
        let (_, considered) = rig.consider(cx);
        assert_eq!(considered, trigger::Considered::Skip(NoPill::Nothing));
        assert_eq!(rig.told().len(), 2, "nothing shown");
    }

    fn ran(runs: &Runs) -> Vec<String> {
        runs.borrow()
            .iter()
            .map(|(text, ..)| text.clone())
            .collect()
    }

    #[gpui::test]
    fn the_quick_read_aloud_hands_where_its_text_was_selected_both_ways(cx: &mut TestAppContext) {
        const RECT: ScreenRect = ScreenRect {
            x: 120.0,
            y: 380.0,
            width: 240.0,
            height: 40.0,
        };
        let (rig, _ready, runs) = reader(cx);
        cx.update(|cx| cx.global_mut::<Pill>().platform.bounds = |_| Some(RECT));
        apply_settings(selection(false, "read_aloud"), cx);
        let app = toolcrab_platform::AppId::bundle("com.apple.TextEdit");
        rig.select("hello world", Some(app.clone()), Editability::ReadOnly);
        let (_, read) = rig.gesture(cx);
        let want = Origin {
            pid: Some(APP),
            app: Some(app),
            editability: Editability::ReadOnly,
            rect: Some(RECT),
            pointer: test_support::AT,
        };
        assert_eq!(read.origin, want, "each value as the gesture told it");
        rig.offer_copy(CopyFocus::EmptyField);
        let (_, offered) = rig.gesture(cx);
        assert!(matches!(offered.source, PillSource::CanCopy(_)));
        assert_eq!(
            (offered.origin.pid, offered.origin.rect),
            (Some(APP), None),
            "an offered Copy stands by the pointer"
        );
        let handed: Vec<_> = runs.borrow().iter().map(|(.., at)| at.clone()).collect();
        assert_eq!(handed, [Some(want), Some(offered.origin)]);
    }

    #[gpui::test]
    fn read_aloud_alone_runs_the_listener_and_reads_each_selection_without_a_window(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(false, "nothing"), cx);
        assert!(!running(cx), "neither wanted");
        apply_settings(selection(false, "read_aloud"), cx);
        assert!(running(cx), "the listener runs for Read aloud");
        assert_eq!(live_watches(), 3);
        let before = run(cx);
        rig.gesture(cx);
        assert_eq!(ran(&runs), ["hello world"], "read by itself");
        assert_eq!(rig.told(), [], "no pill without its window");
        apply_settings(selection(false, "nothing"), cx);
        assert!(!running(cx), "stopped");
        assert_eq!(live_watches(), 0);
        assert_eq!(run(cx), before + 1, "a new run when it stops");
    }

    #[gpui::test]
    fn the_buttons_off_close_the_shown_pill_and_keep_the_run_for_read_aloud(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(true, "read_aloud"), cx);
        assert_eq!(rig.shown(cx), 1);
        let before = run(cx);
        apply_settings(selection(false, "read_aloud"), cx);
        assert_eq!(
            rig.told().last(),
            Some(&Told::Closed(CloseReason::SwitchedOff))
        );
        assert!(running(cx), "still listening");
        assert_eq!(run(cx), before, "the same run");
        rig.gesture(cx);
        assert_eq!(ran(&runs).len(), 2, "still read");
        assert_eq!(rig.told().len(), 2, "no pill shown since");
    }

    #[gpui::test]
    fn the_quick_action_read_aloud_follows_its_readiness_without_a_settings_change(
        cx: &mut TestAppContext,
    ) {
        let (rig, ready, runs) = reader(cx);
        ready.set(false);
        apply_settings(selection(false, "read_aloud"), cx);
        assert!(!running(cx), "not ready at start: no listener");
        assert!(!cx.update(follow), "nothing changed");
        ready.set(true);
        assert!(cx.update(follow), "ready now");
        assert!(running(cx), "the listener starts by itself");
        let before = run(cx);
        assert!(!cx.update(follow), "nothing changed since");
        assert_eq!(run(cx), before, "the same run");
        rig.gesture(cx);
        assert_eq!(ran(&runs), ["hello world"]);
        let mut module_off = selection(false, "read_aloud");
        module_off
            .features
            .insert(toolcrab_read_aloud::ID.to_string(), false);
        let trigger = cx.update(|cx| cx.global::<Pill>().trigger());
        trigger.note_read(2, &Err(anyhow::anyhow!("no permission")), 1);
        cx.run_until_parked();
        assert!(need(cx).0, "a denied read wants the permission");
        cx.update(|cx| crate::settings::store_for_test(cx, module_off));
        assert!(cx.update(follow), "the module went off");
        assert!(!running(cx), "the listener stops");
        assert_eq!(live_watches(), 0);
        assert!(
            !need(cx).0,
            "no permission wanted for an action that cannot run"
        );
        apply_settings(selection(true, "read_aloud"), cx);
        assert!(running(cx));
        let before = run(cx);
        ready.set(false);
        assert!(cx.update(follow), "not ready again");
        assert!(running(cx), "the buttons keep the pill");
        assert_eq!(run(cx), before, "the same run");
        rig.gesture(cx);
        assert_eq!(ran(&runs).len(), 1, "the quick action stopped");
        assert!(
            matches!(rig.told().last(), Some(Told::Shown { .. })),
            "the pill shows"
        );
    }

    #[gpui::test]
    fn with_the_buttons_a_selection_is_read_once_and_gets_its_pill(cx: &mut TestAppContext) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(true, "read_aloud"), cx);
        let (run, candidate) = rig.gesture(cx);
        assert!(matches!(rig.told()[..], [Told::Shown { gestures: 1, .. }]));
        assert_eq!(ran(&runs), ["hello world"]);
        send(Msg::Found { run, candidate }, cx);
        assert_eq!(ran(&runs).len(), 1, "a gesture is read once");
    }

    #[gpui::test]
    fn each_gate_of_the_quick_action_keeps_a_selection_from_being_read(cx: &mut TestAppContext) {
        const TOKEN: &str = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";
        toolcrab_core::testing::capture_logs();
        let skipped = |gestures: u64, why: &str| {
            let line = format!("pill: gesture {gestures} quick read aloud skipped {why}");
            toolcrab_core::testing::logged().contains(&line)
        };
        let (rig, ready, runs) = reader(cx);
        let app = toolcrab_platform::AppId::bundle("com.example.Reader");
        let mut app_off = selection(true, "read_aloud");
        let rules = toml::Table::from_iter([(app.to_string(), toml::Value::from("off"))]);
        app_off.set_key(SELECTION, "apps", rules);
        let mut no_detection = selection(true, "read_aloud");
        no_detection.set_key("clipboard", "passwords", "off");
        let cases = [
            (
                "as Field",
                selection(true, "read_aloud"),
                None,
                "hello world",
            ),
            ("as AppOff", app_off, Some(app.clone()), "hello world"),
            ("as a likely password", no_detection, None, TOKEN),
            (
                "quick action copy",
                selection(true, "copy"),
                None,
                "hello world",
            ),
            (
                "quick action nothing",
                selection(true, "nothing"),
                None,
                "hello world",
            ),
        ];
        for (name, settings, app, text) in cases {
            let editability = if name == "as Field" {
                Editability::Editable
            } else {
                Editability::ReadOnly
            };
            rig.select(text, app, editability);
            apply_settings(settings, cx);
            let (_, candidate) = rig.gesture(cx);
            assert_eq!(ran(&runs), Vec::<String>::new(), "{name}");
            let gate = name.starts_with("as ");
            assert_eq!(
                skipped(candidate.gestures, name),
                gate,
                "{name}: its reason"
            );
        }
        apply_settings(selection(true, "read_aloud"), cx);
        rig.select("hello world", None, Editability::ReadOnly);
        ready.set(false);
        let (_, candidate) = rig.gesture(cx);
        assert!(ran(&runs).is_empty(), "not ready");
        assert!(skipped(candidate.gestures, "Read aloud is not ready"));
        ready.set(true);
        rig.gesture(cx);
        assert_eq!(ran(&runs), ["hello world"], "and the same selection passes");
    }

    #[gpui::test]
    fn an_offered_copy_the_gates_refuse_is_never_pressed(cx: &mut TestAppContext) {
        toolcrab_core::testing::capture_logs();
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(false, "read_aloud"), cx);
        rig.offer_copy(CopyFocus::Field);
        let (_, candidate) = rig.gesture(cx);
        assert_eq!(rig.selection.presses(), 0, "a text field without `fields`");
        assert!(runs.borrow().is_empty());
        assert!(rig.writes.written().is_empty());
        let line = format!(
            "pill: gesture {} quick read aloud skipped not pressed as Field",
            candidate.gestures
        );
        assert!(toolcrab_core::testing::logged().contains(&line));
    }

    /// The text `writes` holds; empty for nothing at all.
    fn held(writes: &Writes) -> String {
        match writes.read().unwrap() {
            PasteboardRead::Content {
                content: PasteboardContent::Text(text),
                ..
            } => text,
            _ => String::new(),
        }
    }

    #[gpui::test]
    fn the_quick_action_presses_no_copy_over_a_clipboard_the_history_did_not_keep(
        cx: &mut TestAppContext,
    ) {
        toolcrab_core::testing::capture_logs();
        let (rig, _ready, runs) = reader(cx);
        rig.history.lock().unwrap().clear();
        apply_settings(selection(false, "read_aloud"), cx);
        rig.offer_copy(CopyFocus::EmptyField);
        let count = rig.writes.change_count();
        let (_, candidate) = rig.gesture(cx);
        assert_eq!(rig.selection.presses(), 0);
        assert!(runs.borrow().is_empty());
        assert_eq!(
            (held(&rig.writes), rig.writes.change_count()),
            ("earlier".into(), count),
            "the clipboard untouched"
        );
        assert!(rig.writes.written().is_empty());
        assert_eq!(inbox(cx).copied(), CopiedState::Empty, "no press kept");
        let line = format!(
            "pill: gesture {} quick read aloud skipped not pressed as ClipboardNotKept",
            candidate.gestures
        );
        assert!(toolcrab_core::testing::logged().contains(&line));
        assert!(
            toolcrab_core::testing::logged()
                .iter()
                .all(|line| !line.contains("earlier")),
            "nothing of the clipboard logged"
        );
    }

    #[gpui::test]
    fn a_click_presses_the_offered_copy_over_a_clipboard_the_history_did_not_keep(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        rig.history.lock().unwrap().clear();
        apply_settings(selection(true, "read_aloud"), cx);
        rig.offer_copy(CopyFocus::EmptyField);
        let (_, candidate) = rig.gesture(cx);
        assert_eq!(rig.selection.presses(), 0, "the quick action did not press");
        let clicks = rig.clicks(candidate, cx);
        let read = PillButton::Action(action(read_given::ID, &Rc::new(Cell::new(true)), &runs));
        cx.update(|cx| clicks.click(&read, cx));
        cx.run_until_parked();
        assert_eq!(rig.selection.presses(), 1, "the click pressed");
        assert_eq!(ran(&runs), ["app words"]);
        assert!(rig.writes.written().is_empty());

        rig.writes.write_text("earlier", false).unwrap();
        let (_, candidate) = rig.gesture(cx);
        assert_eq!(rig.selection.presses(), 1, "the quick action did not press");
        let clicks = rig.clicks(candidate, cx);
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert_eq!(rig.selection.presses(), 2, "the click pressed");
        assert_eq!(held(&rig.writes), "app words", "Copy keeps the app's copy");
    }

    #[gpui::test]
    fn the_quick_action_presses_once_over_a_kept_an_empty_or_its_own_clipboard(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(false, "read_aloud"), cx);
        rig.offer_copy(CopyFocus::EmptyField);
        let cases = ["in the history", "empty", "Toolcrab's own write"];
        for (index, name) in cases.into_iter().enumerate() {
            match name {
                "in the history" => assert_eq!(held(&rig.writes), "earlier"),
                "empty" => rig.writes.clear().unwrap(),
                _ => {
                    rig.writes.write_text("mine", false).unwrap();
                    rig.engine.marks().lock().unwrap().last =
                        Some(toolcrab_core::selection::OwnWrite {
                            count: rig.writes.change_count(),
                            recorded: true,
                        });
                }
            }
            rig.gesture(cx);
            assert_eq!(rig.selection.presses(), index + 1, "{name}: one press");
            assert_eq!(ran(&runs).len(), index + 1, "{name}: read");
            assert_eq!(ran(&runs)[index], "app words", "{name}");
            assert_ne!(held(&rig.writes), "app words", "{name}: put back");
        }
        assert!(rig.writes.written().iter().all(|(text, ..)| text == "mine"));
    }

    #[gpui::test]
    fn an_offered_copy_is_read_through_one_put_back_press_and_a_click_still_acts(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(true, "read_aloud"), cx);
        rig.offer_copy(CopyFocus::EmptyField);
        let (_, candidate) = rig.gesture(cx);
        assert_eq!(rig.selection.presses(), 1);
        assert_eq!(ran(&runs), ["app words"], "read by itself");
        assert!(matches!(rig.told()[..], [Told::Shown { .. }]), "and shown");
        let pressed = PasteboardRead::Content {
            content: PasteboardContent::Text("app words".into()),
            source_app: None,
            rich: RichText::default(),
        };
        assert_ne!(
            rig.writes.read().unwrap(),
            pressed,
            "the app's copy is put back"
        );
        assert!(rig.writes.written().is_empty(), "the pill wrote nothing");
        assert_eq!(inbox(cx).copied(), CopiedState::Text, "kept for a click");

        let clicks = rig.clicks(candidate, cx);
        cx.update(|cx| clicks.click(&PillButton::Copy, cx));
        cx.run_until_parked();
        assert_eq!(
            rig.selection.presses(),
            1,
            "Copy pressed once for the gesture"
        );
        assert_eq!(rig.writes.written(), [("app words".into(), false, false)]);

        // The clipboard's watcher records the pill's copy.
        rig.history.lock().unwrap().push("app words".into());
        let (_, candidate) = rig.gesture(cx);
        assert_eq!(rig.selection.presses(), 2);
        let clicks = rig.clicks(candidate, cx);
        let read = PillButton::Action(action(read_given::ID, &Rc::new(Cell::new(true)), &runs));
        cx.update(|cx| clicks.click(&read, cx));
        cx.run_until_parked();
        assert_eq!(rig.selection.presses(), 2, "the click takes the kept text");
        assert_eq!(ran(&runs), ["app words", "app words", "app words"]);
    }

    #[gpui::test]
    fn without_the_buttons_an_offered_copy_is_read_once_through_one_put_back_press(
        cx: &mut TestAppContext,
    ) {
        let (rig, _ready, runs) = reader(cx);
        apply_settings(selection(false, "read_aloud"), cx);
        let offered = rig.offer_copy(CopyFocus::EmptyField);
        let (run, candidate) = rig.gesture(cx);
        assert_eq!(candidate.source, PillSource::CanCopy(offered));
        assert_eq!(rig.selection.presses(), 1, "one press");
        assert_eq!(ran(&runs), ["app words"], "read once");
        let pressed = PasteboardRead::Content {
            content: PasteboardContent::Text("app words".into()),
            source_app: None,
            rich: RichText::default(),
        };
        assert_ne!(
            rig.writes.read().unwrap(),
            pressed,
            "the app's copy is put back"
        );
        assert!(rig.writes.written().is_empty(), "nothing written");
        assert_eq!(rig.told(), [], "no pill");
        assert_eq!(
            inbox(cx).copied(),
            CopiedState::Empty,
            "nothing kept of the press"
        );
        send(Msg::Found { run, candidate }, cx);
        assert_eq!(
            (rig.selection.presses(), ran(&runs).len()),
            (1, 1),
            "the same gesture again is not read again"
        );
        assert_eq!(inbox(cx).copied(), CopiedState::Empty);
    }

    #[gpui::test]
    fn a_change_of_the_quick_action_reaches_the_clipboard_and_the_pill(cx: &mut TestAppContext) {
        use toolcrab_clipboard::ui::ClipboardModel;
        use toolcrab_clipboard::ui::contract::ClipboardUi;
        cx.update(gpui_component::init);
        cx.update(test_support::install_host);
        let _rig = on(cx);
        let ready = Rc::new(Cell::new(true));
        cx.update(|cx| register(vec![action(read_given::ID, &ready, &Runs::default())], cx));
        let handle = toolcrab_clipboard::ClipboardFeature::default().clipboard_handle();
        cx.update(|cx| {
            let model = ClipboardModel::new(handle.clone(), cx);
            cx.set_global(ClipboardUi(model));
        });
        let live = crate::settings_commands::live(SELECTION, "quick_action").unwrap();
        for (quick, copies, reads) in [
            ("copy", true, false),
            ("read_aloud", false, true),
            ("nothing", false, false),
        ] {
            cx.update(|cx| {
                crate::settings::store_for_test(cx, selection(false, quick));
                live(cx);
            });
            assert_eq!(
                handle.select_switches().on,
                copies,
                "{quick}: the clipboard"
            );
            assert_eq!(running(cx), reads, "{quick}: the pill");
        }
    }
}
