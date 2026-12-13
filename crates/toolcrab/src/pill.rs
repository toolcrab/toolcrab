//! The pill: a small popup by a text selection made in any app, without taking the focus. A
//! listener on the app's `SelectionHub` (the one copy on select listens to) and a worker thread
//! find the gestures worth one (`trigger`); the main thread checks them once more, places the
//! pill and hands it to a `PillSink`, and closes it by the rules of `close`. Every event reaches
//! the main thread through one channel, in order. The selected text is never logged.

mod act;
mod close;
pub mod settings;
#[cfg(test)]
mod test_support;
mod trigger;
mod view;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use gpui::{App, BorrowAppContext, Global, Task};
use toolcrab_core::selection::{CopiedState, Inbox, Listener, PressEngine, SelectionHub};
use toolcrab_platform::{ActivationWatch, Display, Pid, PointerEvent, PointerWatch, ScreenRect};
use toolcrab_ui::panel::selection_frame;

pub use act::{read_aloud_readiness, ready_action};
pub use close::Closed;
use close::{Closer, Event};
pub use trigger::PillSource;
use trigger::{Candidate, NoPill, Trigger, decline, recheck};

/// A pill to show.
pub struct Shown {
    /// The gesture count it is shown for (`Inbox::gestures`).
    pub gestures: u64,
    /// The app in front, where the selection is.
    pub pid: Option<Pid>,
    pub source: PillSource,
    /// Where it goes, in global points.
    pub frame: ScreenRect,
    /// Whether the app told the selection's rect; else the frame is by the pointer.
    pub rect_found: bool,
    /// What the hub keeps of a press of the app's Copy for the gesture now.
    pub copied: CopiedState,
}

/// Where the pill appears and goes: its window in the app, a log in tests.
pub trait PillSink {
    /// The size in points of the pill for `source` now; the `show` that follows in the same
    /// turn shows that pill at a frame of this size.
    fn size(&mut self, source: &PillSource, cx: &App) -> (f64, f64);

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
    /// A timeout may be due.
    Tick,
    /// One of the pill's buttons was clicked; its copied text stays for the button.
    Clicked,
    /// The pill's Close button was clicked.
    Dismissed,
}

/// The way into the pill's main-thread loop, from any thread.
#[derive(Clone)]
pub struct Events(UnboundedSender<Msg>);

impl Events {
    pub fn send(&self, msg: Msg) {
        let _ = self.0.unbounded_send(msg);
    }
}

/// The active watches of a pill that is on; dropping them stops them.
pub struct Watches {
    pub _pointer: Option<Box<dyn PointerWatch>>,
    pub _apps: Option<Box<dyn ActivationWatch>>,
}

/// What the pill asks of the system; fakes in tests.
pub struct Platform {
    /// The selection's rect at a point (`selection_bounds`); on the worker.
    pub bounds: fn(Option<(f64, f64)>) -> Option<ScreenRect>,
    pub displays: fn() -> Vec<Display>,
    /// Starts the pointer and app watches, which send to `events` while `shown` holds.
    pub watch: fn(&Events, &Arc<AtomicBool>) -> Watches,
    pub calm: Duration,
    /// Starts the worker of run `run` on `inbox` (`spawn_worker`).
    pub worker: fn(Trigger, Inbox, Events, u64) -> std::io::Result<()>,
}

impl Platform {
    fn system() -> Self {
        Self {
            bounds: toolcrab_platform::selection_bounds,
            displays: toolcrab_platform::displays,
            watch: system_watches,
            calm: trigger::CALM,
            worker: spawn_worker,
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

/// The pointer watch and the app watch, each when the system has it; each sends only while a
/// pill is shown.
fn system_watches(events: &Events, shown: &Arc<AtomicBool>) -> Watches {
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
    Watches {
        _pointer: pointer
            .map_err(|error| log::warn!("the pill cannot watch the pointer: {error:#}"))
            .ok(),
        _apps: apps
            .map_err(|error| log::debug!("pill: no app switch watch, {error:#}"))
            .ok(),
    }
}

/// The pill, a global: the listener, the worker and the watches while on, and the pill shown.
/// Main thread only.
pub struct Pill {
    hub: SelectionHub,
    engine: PressEngine,
    platform: Platform,
    events: Events,
    sink: Box<dyn PillSink>,
    /// Counts the times it was switched on; the messages of an earlier run are dropped.
    run: u64,
    running: Option<Running>,
    closer: Closer,
    /// Whether a pill is shown, for the watches' callbacks.
    shown: Arc<AtomicBool>,
    /// The tick due at the shown pill's timeout, and when.
    tick: Option<(Instant, Task<()>)>,
    /// Whether the last read of a selection failed for want of the permission.
    denied: Arc<AtomicBool>,
}

impl Global for Pill {}

/// A pill that is on.
struct Running {
    listener: Listener,
    inbox: Inbox,
    _watches: Watches,
}

/// Starts the pill on `hub` with `engine`, the ones copy on select has, switched on as
/// `[selection] buttons` says.
pub fn start(hub: SelectionHub, engine: PressEngine, cx: &mut App) {
    let sink = view::WindowSink::new(act::system_board());
    install(hub, engine, Platform::system(), Box::new(sink), cx);
    apply(cx);
}

/// Switches the pill as `[selection] buttons` says, after a change of it or of `button_size`
/// (read at each show); nothing where the pill was never started.
pub fn apply(cx: &mut App) {
    if cx.has_global::<Pill>() {
        set_on(settings::read(cx).buttons, cx);
    }
}

/// Makes the pill global with its main-thread loop, switched off.
fn install(
    hub: SelectionHub,
    engine: PressEngine,
    platform: Platform,
    sink: Box<dyn PillSink>,
    cx: &mut App,
) {
    let (sender, mut receiver) = mpsc::unbounded();
    cx.set_global(Pill {
        hub,
        engine,
        platform,
        events: Events(sender),
        sink,
        run: 0,
        running: None,
        closer: Closer::default(),
        shown: Arc::default(),
        tick: None,
        denied: Arc::default(),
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

impl Pill {
    /// On: the listener watches and fetches, the worker and the watches run. Off: all of
    /// that stopped and a shown pill closed. A listener that cannot start warns once.
    fn set_on(&mut self, on: bool, cx: &mut App) {
        if !on {
            self.denied.store(false, Ordering::SeqCst);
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
            listener.set_watching(true)?;
            Ok(listener)
        });
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                if !self.denied.swap(true, Ordering::SeqCst) {
                    log::warn!("the pill cannot watch selections: {error:#}");
                }
                return;
            }
        };
        let inbox = listener.inbox();
        let trigger = Trigger {
            bounds: Box::new(self.platform.bounds),
            calm: self.platform.calm,
            denied: self.denied.clone(),
        };
        if let Err(error) = (self.platform.worker)(trigger, inbox.clone(), self.events.clone(), run)
        {
            log::error!("the pill cannot start its thread: {error}");
            return;
        }
        self.running = Some(Running {
            listener,
            inbox,
            _watches: (self.platform.watch)(&self.events, &self.shown),
        });
        log::info!("pill: switched on");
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
            Msg::Pointer(PointerEvent::Down { at, .. }) => self.close_with(Event::Pressed(at), cx),
            Msg::Pointer(PointerEvent::Moved(x, y)) => self.close_with(Event::Moved((x, y)), cx),
            Msg::Pointer(PointerEvent::Up(..)) => {}
            Msg::AppSwitched => self.close_with(Event::AppSwitched, cx),
            Msg::Tick => {
                // An early tick closes nothing; the next `schedule` arms a new one.
                self.tick = None;
                self.close_with(Event::Tick, cx);
            }
            Msg::Clicked => self.close_with(Event::Clicked, cx),
            Msg::Dismissed => self.close_with(Event::Dismissed, cx),
        }
        self.schedule(cx);
    }

    /// The main thread's last check of `candidate`, then the pill at its place.
    fn found(&mut self, candidate: Candidate, cx: &mut App) {
        let Some(running) = &self.running else {
            return;
        };
        let inbox = running.inbox.clone();
        let gestures = candidate.gestures;
        let checked = recheck(true, &candidate, inbox.gestures(), inbox.source().front());
        let frame = checked.and_then(|()| {
            let displays = (self.platform.displays)();
            let size = self.sink.size(&candidate.source, cx);
            selection_frame(candidate.rect, candidate.pointer, &displays, size)
                .ok_or(NoPill::NoDisplay)
        });
        let frame = match frame {
            Ok(frame) => frame,
            Err(why) => return decline(&inbox, gestures, why),
        };
        let now = Instant::now();
        if let Some(closed) = self.closer.show(gestures, frame, now) {
            self.closed(closed, cx);
        }
        self.shown.store(true, Ordering::SeqCst);
        let shown = Shown {
            gestures,
            pid: candidate.pid,
            source: candidate.source,
            frame,
            rect_found: candidate.rect.is_some(),
            copied: inbox.copied(),
        };
        self.sink
            .show(shown, &self.engine, &inbox, &self.events, cx);
    }

    /// Takes `event` now, closing the pill shown when it says so.
    fn close_with(&mut self, event: Event, cx: &mut App) {
        if let Some(closed) = self.closer.on(event, Instant::now()) {
            self.closed(closed, cx);
            self.shown.store(false, Ordering::SeqCst);
        }
    }

    /// A pill closed: the hub forgets its gesture's copied text, but for a click.
    fn closed(&mut self, closed: Closed, cx: &mut App) {
        if closed.reason.forgets()
            && let Some(running) = &self.running
        {
            running.inbox.forget_copied(closed.gestures);
        }
        self.sink.close(closed, cx);
    }

    /// Keeps one tick due at the shown pill's timeout; none while there is none.
    fn schedule(&mut self, cx: &mut App) {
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
    let frame = shown.frame;
    log::debug!(
        "pill: gesture {} shown for {} in pid {}, at x {:.0} y {:.0} w {:.0} h {:.0}, {}, \
         copied {}",
        shown.gestures,
        shown.source.describe(),
        shown
            .pid
            .map_or_else(|| "unknown".into(), |pid| pid.0.to_string()),
        frame.x,
        frame.y,
        frame.width,
        frame.height,
        if shown.rect_found {
            "by the selection's rect"
        } else {
            "by the pointer"
        },
        copied_name(shown.copied),
    );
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

    use super::close::CloseReason;
    use super::test_support::{APP, Board, end, press, read_of};
    use super::*;

    /// What the sink was told.
    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Shown {
            gestures: u64,
            frame: ScreenRect,
            rect_found: bool,
        },
        Closed(CloseReason),
    }

    #[derive(Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<Told>>>);

    /// The size every test pill is.
    const PILL_SIZE: (f64, f64) = (180.0, 36.0);

    impl PillSink for Recorder {
        fn size(&mut self, _: &PillSource, _: &App) -> (f64, f64) {
            PILL_SIZE
        }

        fn show(&mut self, shown: Shown, _: &PressEngine, _: &Inbox, _: &Events, _: &mut App) {
            self.0.borrow_mut().push(Told::Shown {
                gestures: shown.gestures,
                frame: shown.frame,
                rect_found: shown.rect_found,
            });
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

    fn live_watches() -> usize {
        LIVE_WATCHES.with(Cell::get)
    }

    fn platform() -> Platform {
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
            watch: |_, _| Watches {
                _pointer: Some(FakeWatch::boxed()),
                _apps: Some(FakeWatch::boxed()),
            },
            calm: Duration::ZERO,
            // The test drives the worker's steps itself: the test scheduler allows one thread.
            worker: |_, _, _, _| Ok(()),
        }
    }

    struct Rig {
        selection: FakeSelection,
        engine: PressEngine,
        board: Board,
        told: Recorder,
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
        cx.update(|cx| {
            install(hub, engine.clone(), platform(), Box::new(told.clone()), cx);
            set_on(true, cx);
        });
        Rig {
            selection,
            engine,
            board: Board::default(),
            told,
        }
    }

    impl Rig {
        fn told(&self) -> Vec<Told> {
            self.told.0.borrow().clone()
        }

        /// A gesture's end in the app, taken through the worker's steps, and the pill it shows.
        fn shown(&self, cx: &mut TestAppContext) -> u64 {
            assert!(self.selection.end(end()), "watched");
            let (inbox, run) = (inbox(cx), run(cx));
            let (end, gestures) = inbox.next(Some(Instant::now())).unwrap().unwrap();
            send(Msg::Counted { run }, cx);
            let trigger = Trigger {
                bounds: Box::new(|_| None),
                calm: Duration::ZERO,
                denied: Arc::default(),
            };
            match trigger.consider(&inbox, end, gestures, Instant::now()) {
                trigger::Considered::Show(candidate) => send(Msg::Found { run, candidate }, cx),
                other => panic!("no candidate: {other:?}"),
            }
            match self.told().last() {
                Some(Told::Shown { gestures, .. }) => *gestures,
                other => panic!("not shown: {other:?}"),
            }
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
        assert_eq!(live_watches(), 2, "the pointer and the app watches");
        cx.update(|cx| set_on(false, cx));
        assert!(cx.update(|cx| cx.global::<Pill>().running.is_none()));
        assert_eq!(live_watches(), 0, "dropped");
        assert!(!rig.selection.end(end()), "the hub no longer watches");
        cx.run_until_parked();
        assert_eq!(rig.told(), [], "nothing shown");
        cx.update(|cx| set_on(true, cx));
        assert_eq!(live_watches(), 2, "on again");
        assert_eq!(rig.shown(cx), 1, "a new listener");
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
        let tick = cx.update(|cx| cx.global::<Pill>().tick.as_ref().map(|(at, _)| *at));
        assert!(tick.is_some(), "a tick due at its timeout");
        send(Msg::Tick, cx);
        assert_eq!(rig.told().len(), 1, "an early tick closes nothing");
        let again = cx.update(|cx| cx.global::<Pill>().tick.as_ref().map(|(at, _)| *at));
        assert_eq!(again, tick, "and is armed again");
        assert!(cx.update(|cx| cx.global::<Pill>().shown.load(Ordering::SeqCst)));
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
        assert_eq!(live_watches(), 2);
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
            pid,
            source: PillSource::Text {
                text: "hello world".into(),
                blocks: Vec::new(),
            },
            rect: None,
            pointer: test_support::AT,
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
}
