//! Copy on select on macOS: a global monitor of the left mouse button feeds [`pump_gestures`] (no
//! permission), and [`SelectionSource::read`] asks the Accessibility API ([`ax`]) for the selected
//! text of the focused element, else of the element under the release point; else whether the app's
//! own Copy menu item is enabled, which [`SelectionSource::press_copy`] presses, unless the gesture
//! worked a control ([`control_sign`]). A drag's too-short text read while the focus lies away from
//! both its ends ([`held_back`]) counts as nothing until no Copy is offered. Apps that show no tree
//! to a reader get the switch that builds it ([`TreeFlag`]) while a watch or a hold is alive, as
//! soon as they come to the front. [`selection_bounds`] reads the selection's rect on screen.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSCursor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSWorkspace,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSPoint, NSString, ns_string};

use super::ax::{self, NoAnswer, Owned};
use super::{Observer, primary_height};
use crate::geometry::solid;
use crate::select_read::{
    self, ClickVerdict, Compared, Field, MAX_PARENTS, READ_BUDGET, TextFrom, selection_shows,
};
use crate::selection_text::{
    Kept, Reach, end_of, solid_len, split_repair, start_of, unrepaired, within_leaf,
};
use crate::{
    AppId, BlockKind, ClickRead, CopyFocus, CopyOffer, DRAG_MIN, Editability, GestureInput,
    GestureKind, ModifierKey, Pid, ScreenRect, Selected, SelectionEnd, SelectionGesture,
    SelectionHold, SelectionRead, SelectionSource, SelectionWatch, TextBlock, WindowFrame,
    pump_gestures, too_short,
};

/// How many empty paragraphs in a row a block walk goes on through.
const MAX_EMPTY_BLOCKS: usize = 32;
/// How long an Electron app gets to build its tree after `AXManualAccessibility` is set.
const TREE_WAIT: Duration = Duration::from_millis(150);

/// The bundle ids of the Chromium browsers, which build their page tree only for
/// `AXEnhancedUserInterface` (they ignore `AXManualAccessibility`).
const CHROMIUM_BROWSERS: [&str; 17] = [
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.dev",
    "com.google.Chrome.canary",
    "org.chromium.Chromium",
    "com.microsoft.edgemac",
    "com.microsoft.edgemac.Beta",
    "com.microsoft.edgemac.Dev",
    "com.microsoft.edgemac.Canary",
    "com.brave.Browser",
    "com.brave.Browser.beta",
    "com.brave.Browser.nightly",
    "company.thebrowser.Browser",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "com.operasoftware.OperaGX",
    "ru.yandex.desktop.yandex-browser",
];

/// The app-wide switch that makes an app build its whole Accessibility tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeFlag {
    /// `AXManualAccessibility`: every other app. Electron needs it; Safari and Firefox show their
    /// pages without it.
    Manual,
    /// `AXEnhancedUserInterface`: Chromium browsers only, as it also makes window-arranging
    /// tools animate their windows.
    Enhanced,
}

impl TreeFlag {
    fn of(bundle: Option<&str>) -> Self {
        if bundle.is_some_and(|bundle| CHROMIUM_BROWSERS.contains(&bundle)) {
            Self::Enhanced
        } else {
            Self::Manual
        }
    }

    fn name(self) -> &'static NSString {
        match self {
            Self::Manual => ns_string!("AXManualAccessibility"),
            Self::Enhanced => ns_string!("AXEnhancedUserInterface"),
        }
    }
}

/// The tree flags while a holder (a watch or a hold) is alive: each app asked once (again when it
/// did not tell its flag), and those we switched it on in (it was off), switched off again when the
/// last holder stops.
#[derive(Default)]
struct Trees {
    holders: usize,
    asked: HashSet<i32>,
    /// When we set about switching the flag on, per app, while it may be ours.
    since: HashMap<i32, Instant>,
    switched: Vec<(i32, TreeFlag)>,
    /// Handed out by [`Trees::stop`] and not yet switched off ([`Trees::switched_off`]).
    stopping: Vec<(i32, TreeFlag)>,
    /// Each app's Copy menu item found while a holder is alive.
    copy_items: HashMap<i32, MenuItem>,
}

/// A menu item of another app.
struct MenuItem(Owned);

// SAFETY: an Accessibility element is an immutable CF object, used from any thread.
unsafe impl Send for MenuItem {}

impl Trees {
    fn start(&mut self) {
        self.holders += 1;
    }

    /// Whether `pid` may be asked now: a holder is alive, it was not asked before and its flag
    /// is not still being switched off (it would read as on, not ours).
    fn can_ask(&self, pid: i32) -> bool {
        self.holders > 0
            && !self.asked.contains(&pid)
            && !self.stopping.iter().any(|(stopping, _)| *stopping == pid)
    }

    /// Whether `pid` is to be asked now ([`Trees::can_ask`]); it then counts as being switched on
    /// from `now` until [`Trees::not_switched`].
    fn ask(&mut self, pid: i32, now: Instant) -> bool {
        if !self.can_ask(pid) {
            return false;
        }
        self.asked.insert(pid);
        self.since.insert(pid, now);
        true
    }

    /// The flag of `pid` was on already, the app refused it, or whether it took it is not known.
    fn not_switched(&mut self, pid: i32) {
        self.since.remove(&pid);
    }

    /// `pid` did not tell its flag (busy), so it is asked again at the next ask.
    fn untold(&mut self, pid: i32) {
        self.asked.remove(&pid);
        self.since.remove(&pid);
    }

    /// When we set about switching the tree of `pid` on, while it is or may be ours.
    fn since(&self, pid: i32) -> Option<Instant> {
        self.since.get(&pid).copied()
    }

    /// `flag` of `pid`, handed out by [`Trees::stop`], is off now.
    fn switched_off(&mut self, pid: i32, flag: TreeFlag) {
        self.stopping.retain(|&stopping| stopping != (pid, flag));
    }

    /// Records that we switched `flag` on in `pid`; `false` when the last holder stopped
    /// meanwhile, so the caller switches it off at once.
    fn switched_on(&mut self, pid: i32, flag: TreeFlag) -> bool {
        if self.holders == 0 {
            return false;
        }
        self.switched.push((pid, flag));
        true
    }

    /// Ends a holder: the flags to switch off again, all of them when it was the last; each is
    /// reported back with [`Trees::switched_off`].
    fn stop(&mut self) -> Vec<(i32, TreeFlag)> {
        self.holders = self.holders.saturating_sub(1);
        if self.holders > 0 {
            return Vec::new();
        }
        self.asked.clear();
        self.since.clear();
        self.copy_items.clear();
        let switched = std::mem::take(&mut self.switched);
        self.stopping.extend(&switched);
        switched
    }
}

type SharedTrees = Arc<Mutex<Trees>>;

/// The process's one [`Trees`], so every source's watches and holds count together.
static TREES: LazyLock<SharedTrees> = LazyLock::new(SharedTrees::default);

/// Tree flags being switched in other apps, which [`finish_tree_work`] waits out.
static TREE_WORK: Pending = Pending::new();

/// Jobs in flight that can be waited out.
struct Pending {
    count: Mutex<usize>,
    idle: Condvar,
}

/// One job of a [`Pending`], done when dropped.
struct Busy(&'static Pending);

impl Pending {
    const fn new() -> Self {
        Self {
            count: Mutex::new(0),
            idle: Condvar::new(),
        }
    }

    fn begin(&'static self) -> Busy {
        *lock(&self.count) += 1;
        Busy(self)
    }

    /// Waits up to `within` for every job to end; whether they all did.
    fn wait(&self, within: Duration) -> bool {
        let count = lock(&self.count);
        let (count, _) = self
            .idle
            .wait_timeout_while(count, within, |count| *count > 0)
            .unwrap_or_else(|poison| poison.into_inner());
        *count == 0
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut count = lock(&self.0.count);
        *count -= 1;
        if *count == 0 {
            self.0.idle.notify_all();
        }
    }
}

/// Waits up to `within` for the tree flags still being switched in other apps, so none stays on
/// when the process exits.
pub(crate) fn finish_tree_work(within: Duration) {
    if !TREE_WORK.wait(within) {
        log::warn!("copy on select: a tree flag may stay on in an app that did not answer");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The system's selections through Accessibility; reading needs the Accessibility permission. While
/// a watch or a hold of any source is alive, switches [`TreeFlag`]s on in other apps as
/// [`SelectionSource`] tells: when an app comes to the front (and in the app in front when the
/// holder starts), or at a read that finds no focused element; off again when the last holder is
/// dropped.
pub(crate) struct MacSelection(SharedTrees);

impl Default for MacSelection {
    fn default() -> Self {
        Self(TREES.clone())
    }
}

/// The way into [`pump_gestures`]; emptied when the watch stops.
type Events = Rc<RefCell<Option<Sender<(GestureInput, Instant)>>>>;

struct MacSelectionWatch {
    monitor: Option<Retained<AnyObject>>,
    events: Events,
    /// Dropped after the monitor is removed.
    _hold: MacSelectionHold,
}

impl SelectionWatch for MacSelectionWatch {}

impl Drop for MacSelectionWatch {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            // SAFETY: the object was returned by `addGlobalMonitor…` and is removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        self.events.borrow_mut().take();
    }
}

/// One holder of the trees: follows apps coming to the front until dropped.
struct MacSelectionHold {
    /// Of the workspace's notification centre: apps coming to the front. Removed first on drop.
    activations: Option<Observer>,
    trees: SharedTrees,
}

impl SelectionHold for MacSelectionHold {}

impl MacSelectionHold {
    /// Counts a holder of `trees`, warms the app in front and each app that comes to the front.
    fn start(trees: &SharedTrees) -> Self {
        lock(trees).start();
        let activated_trees = trees.clone();
        let on_activate = RcBlock::new(move |_: NonNull<NSNotification>| warm_up(&activated_trees));
        // SAFETY: an AppKit constant; the workspace posts its notifications on the main thread,
        // where the block may run.
        let activations = unsafe {
            Observer::new(
                NSWorkspace::sharedWorkspace().notificationCenter(),
                NSWorkspaceDidActivateApplicationNotification,
                &on_activate,
            )
        };
        warm_up(trees);
        Self {
            activations: Some(activations),
            trees: trees.clone(),
        }
    }
}

impl Drop for MacSelectionHold {
    /// Decision record: `docs/adr/0012-macos-asking-other-apps.md`.
    fn drop(&mut self) {
        drop(self.activations.take());
        let switched = lock(&self.trees).stop();
        if switched.is_empty() {
            return;
        }
        let trees = self.trees.clone();
        let busy = TREE_WORK.begin();
        let _ = std::thread::Builder::new()
            .name("selection tree off".into())
            .spawn(move || {
                let _busy = busy;
                for (pid, flag) in switched {
                    switch_off(pid, flag);
                    lock(&trees).switched_off(pid, flag);
                }
            });
    }
}

impl SelectionSource for MacSelection {
    /// Decision record: `docs/adr/0012-macos-asking-other-apps.md`.
    fn watch(
        &self,
        on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
    ) -> Result<Box<dyn SelectionWatch>> {
        let mtm = MainThreadMarker::new().context("selections are watched from the main thread")?;
        let (sender, events) = channel();
        let double_click = Duration::from_secs_f64(NSEvent::doubleClickInterval().max(0.0));
        std::thread::Builder::new()
            .name("selection gestures".into())
            .spawn(move || pump_gestures(events, double_click, on_screen_windows, on_gesture))
            .context("cannot start the selection gesture thread")?;
        let events: Events = Rc::new(RefCell::new(Some(sender)));
        let handler_events = events.clone();
        let trees = self.0.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit passes a valid event for the duration of the handler.
            let event = unsafe { event.as_ref() };
            let at = top_left(NSEvent::mouseLocation(), primary_height(mtm));
            let input = match event.r#type() {
                NSEventType::LeftMouseDown => {
                    let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);
                    let read_now =
                        shift || event.clickCount() >= 2 || log::log_enabled!(log::Level::Debug);
                    *lock(&GESTURE_CURSOR) = Some(GestureCursor {
                        from: at,
                        press: if read_now {
                            read_cursor()
                        } else {
                            CursorReading::NOT_READ
                        },
                        release: None,
                    });
                    *lock(&BASELINE) = Some(Baseline::at_press(at, Instant::now()));
                    GestureInput::Down { at, shift }
                }
                NSEventType::LeftMouseDragged => {
                    if let Some(cell) = &mut *lock(&GESTURE_CURSOR)
                        && cell.press.kind == CursorKind::NotRead
                    {
                        cell.press = read_cursor();
                    }
                    follow_drag(&trees, at);
                    GestureInput::Drag { at }
                }
                NSEventType::LeftMouseUp => {
                    if let Some(baseline) = &mut *lock(&BASELINE) {
                        baseline.released = Some(Instant::now());
                    }
                    if log::log_enabled!(log::Level::Debug) {
                        let release = read_cursor();
                        if let Some(cell) = &mut *lock(&GESTURE_CURSOR) {
                            cell.release = Some(release);
                        }
                    }
                    GestureInput::Up { at }
                }
                _ => return,
            };
            if let Some(sender) = &*handler_events.borrow() {
                let _ = sender.send((input, Instant::now()));
            }
        });
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
        let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler);
        if monitor.is_none() {
            bail!("macOS did not let Toolcrab watch the mouse");
        }
        Ok(Box::new(MacSelectionWatch {
            monitor,
            events,
            _hold: MacSelectionHold::start(&self.0),
        }))
    }

    fn hold(&self) -> Box<dyn SelectionHold> {
        Box::new(MacSelectionHold::start(&self.0))
    }

    fn read(&self, end: SelectionEnd) -> Result<Option<Selected>> {
        if !super::paste::accessibility_granted() {
            bail!("reading the selection needs the Accessibility permission");
        }
        autoreleasepool(|_| {
            let system = ax::system_wide().context("no system-wide Accessibility element")?;
            self.read_in(&system, end)
        })
    }

    fn read_click(&self, end: SelectionEnd) -> Result<ClickRead> {
        if !super::paste::accessibility_granted() {
            bail!("reading the selection needs the Accessibility permission");
        }
        let (Some(from), Some(at)) = (end.from, end.at) else {
            log::debug!("click read: the click has no press or release point");
            return Ok(ClickRead::Nothing);
        };
        autoreleasepool(|_| {
            let system = ax::system_wide().context("no system-wide Accessibility element")?;
            Ok(read_click_in(&system, from, at))
        })
    }

    fn pressed_in_field(&self, end: SelectionEnd) -> bool {
        let Some(from) = end.from else {
            log::debug!("field press: the gesture has no press point");
            return false;
        };
        super::paste::accessibility_granted()
            && autoreleasepool(|_| {
                ax::system_wide().is_some_and(|system| pressed_in_field_in(&system, from))
            })
    }

    fn press_copy(&self, offer: &CopyOffer) -> Result<bool> {
        if !super::paste::accessibility_granted() {
            bail!("pressing Copy needs the Accessibility permission");
        }
        let pid = offer.pid.0 as i32;
        if frontmost().map(|(front, _)| front) != Some(pid) || pid == std::process::id() as i32 {
            return Ok(false);
        }
        let Some(item) = lock(&self.0)
            .copy_items
            .get(&pid)
            .map(|item| item.0.clone())
        else {
            return Ok(false);
        };
        let pressed = autoreleasepool(|_| ax::perform(&item, ns_string!("AXPress")));
        if !pressed {
            lock(&self.0).copy_items.remove(&pid);
        }
        Ok(pressed)
    }

    fn copy_key_held(&self) -> bool {
        super::overlay::modifier_held(ModifierKey::Command)
    }

    fn front(&self) -> Option<Pid> {
        frontmost().map(|(pid, _)| Pid(pid as u32))
    }

    fn warming(&self) -> Option<(Pid, Duration)> {
        let (pid, _) = frontmost()?;
        let since = lock(&self.0).since(pid)?;
        Some((Pid(pid as u32), since.elapsed()))
    }
}

impl MacSelection {
    /// [`SelectionSource::read`] asking `asked`: the system-wide element, or one app's element.
    /// Nothing, without asking, after a press with a hand cursor ([`selected_after`]), and nothing
    /// after a drag that left the selection as it was ([`read_shows`]). Logs the gesture's cursor,
    /// what the read gave and how the app changed since the gesture's first drag
    /// ([`baseline_line`]) at debug.
    fn read_in(&self, asked: &Owned, end: SelectionEnd) -> Result<Option<Selected>> {
        let (press, release) = cursor_of(lock(&GESTURE_CURSOR).as_ref(), end.from);
        let mut from = TextFrom::Another;
        let read = selected_after(press.kind, || {
            self.read_unlogged(asked, end, press.kind, &mut from)
        });
        let baseline = lock(&BASELINE).clone();
        let baseline = baseline.as_ref();
        let after = OnceCell::new();
        let ask_after = || {
            after.get_or_init(|| {
                selection_seen(other_app_in_front(), Instant::now() + BASELINE_BUDGET)
            })
        };
        let shows = read_shows(&read, from, baseline, end, press.kind, ask_after);
        if log::log_enabled!(log::Level::Debug) {
            let gave = match &read {
                Ok(Some(Selected::Text(read))) => {
                    format!("a text of {} chars", read.text.chars().count())
                }
                Ok(Some(Selected::CanCopy(_))) => "the app's Copy".to_string(),
                Ok(None) | Err(_) => "nothing".to_string(),
            };
            let app =
                frontmost().map_or_else(|| "no app in front".to_string(), |(pid, _)| app_name(pid));
            log::debug!("{}", cursor_line(press, release, &gave, &app));
            let after = ask_after();
            let copy = other_app_in_front()
                .filter(|_| after.is_ok())
                .and_then(|pid| known_copy_enabled(&self.0, pid));
            log::debug!("{}", baseline_line(baseline, end, after, copy));
        }
        if !shows {
            log::debug!("selection read: not offered, the same selection as before the drag");
            return Ok(None);
        }
        read
    }

    /// The selection the focused element gives, else the element under the release point, else the
    /// app's Copy ([`MacSelection::copy_offer`]). A text [`held_back`] (a drag's too-short text
    /// while the focus lies away from the pointer: a page that draws its own text, Google Docs)
    /// counts as nothing; the first one held comes back only when no Copy is offered. `cursor` (at
    /// the press) decides on the Copy only, never on a text. Sets `from` to [`TextFrom::Focus`]
    /// only for a text of the focused element of the app in front that was not held back.
    fn read_unlogged(
        &self,
        asked: &Owned,
        end: SelectionEnd,
        cursor: CursorKind,
        from: &mut TextFrom,
    ) -> Result<Option<Selected>> {
        let deadline = Instant::now() + READ_BUDGET;
        let mut focused = ax::element_attribute(asked, ns_string!("AXFocusedUIElement"));
        if focused.is_none() && self.build_frontmost_tree() {
            std::thread::sleep(TREE_WAIT);
            focused = ax::element_attribute(asked, ns_string!("AXFocusedUIElement"));
        }
        let inside = OnceCell::new();
        let hold = |read: &SelectionRead, route: &str, step: &str, next: &str| {
            let held = held_back(end.kind, &read.text, || {
                *inside.get_or_init(|| {
                    focused
                        .as_ref()
                        .and_then(|focused| focus_holds(focused, end, deadline))
                })
            });
            let short_drag = end.kind == GestureKind::Drag && too_short(&read.text);
            if short_drag && log::log_enabled!(log::Level::Debug) {
                let focused = focused.as_ref();
                let ask = |name| focused.and_then(|focused| ax::string_attribute(focused, name));
                let role = ask(ns_string!("AXRole")).unwrap_or_else(|| "no role".into());
                let subrole = ask(ns_string!("AXSubrole")).map_or_else(
                    || "no subrole".into(),
                    |subrole| format!("subrole {subrole}"),
                );
                let count = read.text.chars().count();
                if held {
                    log::debug!(
                        "selection read: {step} gave {count} chars by {route}, held back: the \
                         drag's press and release lie outside the focus {role} with {subrole}; \
                         going on to {next}",
                    );
                } else {
                    let why = kept_why(focused.is_some(), inside.get().copied().flatten());
                    log::debug!(
                        "selection read: {step} gave {count} chars by {route}, kept: {why}; the \
                         focus {role} with {subrole}",
                    );
                }
            }
            held
        };
        let mut held = None;
        if let Some(focused) = &focused {
            match selection_in(focused, 0, deadline) {
                Found::Secure => return Ok(None),
                Found::Text(read, route)
                    if hold(&read, route, "the focus", "the element under the release") =>
                {
                    held = Some(read);
                }
                Found::Text(read, _) => {
                    if ax::pid(focused) == other_app_in_front() {
                        *from = TextFrom::Focus;
                    }
                    return Ok(Some(Selected::Text(read)));
                }
                Found::Nothing => {}
            }
        }
        let under = end.at.and_then(|at| ax::element_at(asked, at));
        let pressed = end.from.and_then(|from| ax::element_at(asked, from));
        match under
            .as_ref()
            .map(|under| selection_in(under, MAX_PARENTS, deadline))
        {
            Some(Found::Text(read, route))
                if hold(
                    &read,
                    route,
                    "the element under the release",
                    "the app's Copy",
                ) =>
            {
                held.get_or_insert(read);
            }
            Some(Found::Text(read, _)) => return Ok(Some(Selected::Text(read))),
            Some(Found::Secure) => return Ok(None),
            _ => {}
        }
        Ok(self
            .copy_offer(
                focused.as_ref(),
                under.as_ref(),
                pressed.as_ref(),
                cursor,
                deadline,
            )
            .map(Selected::CanCopy)
            .or_else(|| held.map(Selected::Text)))
    }

    /// The app in front's own Copy, when it is enabled and `under` (the element at the end of the
    /// gesture) is that app's: never Toolcrab's, nor when the gesture worked a control
    /// ([`control_sign`]; `pressed` and `cursor`: the element and the cursor at its press). Logs
    /// why not at debug.
    fn copy_offer(
        &self,
        focused: Option<&Owned>,
        under: Option<&Owned>,
        pressed: Option<&Owned>,
        cursor: CursorKind,
        deadline: Instant,
    ) -> Option<CopyOffer> {
        let (pid, _) = frontmost()?;
        if pid == std::process::id() as i32 {
            return None;
        }
        let app = app_name(pid);
        if under.and_then(ax::pid) != Some(pid) {
            log::debug!("copy on select: menu not asked, the gesture ended outside {app}");
            return None;
        }
        let focused = focused.filter(|focused| ax::pid(focused) == Some(pid));
        let debug = log::log_enabled!(log::Level::Debug);
        let pressed_up = pressed.map(|pressed| roles_up(pressed, deadline, debug));
        if debug {
            let up =
                |element: Option<&Owned>| element.map(|element| roles_up(element, deadline, true));
            log::debug!(
                "copy on select: pressed {}, released {}, focused {} in {app}",
                chain_text(pressed_up.as_deref()),
                chain_text(up(under).as_deref()),
                chain_text(up(focused).as_deref()),
            );
        }
        let role = |element: Option<&Owned>| {
            element.and_then(|element| ax::string_attribute(element, ns_string!("AXRole")))
        };
        let pressed_roles: Vec<String> = pressed_up
            .into_iter()
            .flatten()
            .map(|(role, _)| role)
            .collect();
        if let Some(sign) = control_sign(
            cursor,
            &pressed_roles,
            role(under).as_deref(),
            role(focused).as_deref(),
        ) {
            log::debug!(
                "copy on select: menu not asked, the gesture worked a control in {app} ({sign})"
            );
            return None;
        }
        let Some(enabled) = self.copy_enabled(pid, deadline) else {
            log::debug!("copy on select: menu has no Copy item in {app}");
            return None;
        };
        if !enabled {
            log::debug!("copy on select: menu Copy not enabled in {app}");
            return None;
        }
        let focus = match focused {
            Some(focused) => {
                let Some(focus) = focus_of(focused) else {
                    log::debug!("copy on select: menu not offered, a password field in {app}");
                    return None;
                };
                focus
            }
            None => CopyFocus::None,
        };
        Some(CopyOffer {
            app: super::owning_app(Pid(pid as u32)).and_then(|app| app.app_id),
            pid: Pid(pid as u32),
            focus,
        })
    }

    /// Whether the Copy menu item of `pid` is enabled; `None` without one. The item is looked
    /// up once while a holder is alive and again when it no longer answers.
    fn copy_enabled(&self, pid: i32, deadline: Instant) -> Option<bool> {
        let cached = lock(&self.0)
            .copy_items
            .get(&pid)
            .map(|item| item.0.clone());
        if let Some(item) = cached {
            if let Some(enabled) = ax::attribute(&item, ns_string!("AXEnabled")) {
                return Some(ax::is_true(&enabled));
            }
            lock(&self.0).copy_items.remove(&pid);
        }
        let item = find_copy_item(pid, deadline)?;
        let enabled = ax::attribute(&item, ns_string!("AXEnabled"))?;
        let mut trees = lock(&self.0);
        if trees.holders > 0 {
            trees.copy_items.insert(pid, MenuItem(item));
        }
        Some(ax::is_true(&enabled))
    }

    /// Switches the tree flag on in the frontmost app, once per process while a holder is
    /// alive; whether an Electron app just took it, so its tree is worth waiting for (a
    /// browser's takes about 2 s).
    fn build_frontmost_tree(&self) -> bool {
        let Some((pid, flag)) = frontmost() else {
            return false;
        };
        let _busy = TREE_WORK.begin();
        lock(&self.0).ask(pid, Instant::now())
            && switch_on(&self.0, pid, flag)
            && flag == TreeFlag::Manual
    }
}

/// The roles of `element` and of its parents up to its window, until `deadline`, each with
/// its subrole when `subroles` asks for it and the element has one.
fn roles_up(element: &Owned, deadline: Instant, subroles: bool) -> Vec<(String, Option<String>)> {
    let mut roles = Vec::new();
    let mut next = Some(element.clone());
    while let Some(element) = next.take() {
        let Some(role) = ax::string_attribute(&element, ns_string!("AXRole")) else {
            break;
        };
        let top = matches!(role.as_str(), "AXWindow" | "AXApplication");
        let subrole = subroles
            .then(|| ax::string_attribute(&element, ns_string!("AXSubrole")))
            .flatten();
        roles.push((role, subrole));
        if top || roles.len() > MAX_PARENTS * 2 || Instant::now() >= deadline {
            break;
        }
        next = ax::parent(&element);
    }
    roles
}

/// A chain from [`roles_up`] for the log, as `[AXRole/AXSubrole > AXRole > …]`; `[none]` when
/// there is no element.
fn chain_text(chain: Option<&[(String, Option<String>)]>) -> String {
    let Some(chain) = chain else {
        return "[none]".to_string();
    };
    let entries: Vec<String> = chain
        .iter()
        .map(|(role, subrole)| match subrole {
            Some(subrole) => format!("{role}/{subrole}"),
            None => role.clone(),
        })
        .collect();
    format!("[{}]", entries.join(" > "))
}

/// Why a gesture worked a control rather than selected text, in words for the log; `None` when
/// nothing tells so. `cursor` and `pressed` (roles as for [`on_control`]) are those at its press,
/// `released` the role under its release, `focus` the focused element's own role. A page's slider
/// may show only plain groups under the pointer: then the pointing hand or the focus tells it.
/// A button with the focus is no sign: it keeps the focus through later selections.
fn control_sign(
    cursor: CursorKind,
    pressed: &[String],
    released: Option<&str>,
    focus: Option<&str>,
) -> Option<&'static str> {
    const DRAGGED: [&str; 5] = [
        "AXSlider",
        "AXScrollBar",
        "AXSplitter",
        "AXValueIndicator",
        "AXIncrementor",
    ];
    if released == Some("AXSplitter") {
        Some("released on a splitter")
    } else if on_control(pressed) {
        Some("pressed on a control")
    } else if cursor == CursorKind::PointingHand {
        Some("pressed with a pointing hand")
    } else if focus.is_some_and(|role| DRAGGED.contains(&role)) {
        Some("the focus is a dragged control")
    } else {
        None
    }
}

/// Whether a press on an element with `roles` (its own first, then its parents') worked a
/// control (a scrollbar, a splitter, a button, a toolbar, a menu, a row of a list or table)
/// rather than began a text selection. A window or a plain list is no control: some apps
/// (Telegram) show their messages as nothing more.
fn on_control(roles: &[String]) -> bool {
    const ITSELF: [&str; 12] = [
        "AXButton",
        "AXMenuButton",
        "AXPopUpButton",
        "AXCheckBox",
        "AXRadioButton",
        "AXSlider",
        "AXIncrementor",
        "AXDisclosureTriangle",
        "AXSplitter",
        "AXValueIndicator",
        "AXImage",
        "AXColorWell",
    ];
    const WITHIN: [&str; 8] = [
        "AXScrollBar",
        "AXToolbar",
        "AXMenuBar",
        "AXMenu",
        "AXTable",
        "AXOutline",
        "AXBrowser",
        "AXRow",
    ];
    roles
        .first()
        .is_some_and(|role| ITSELF.contains(&role.as_str()))
        || roles.iter().any(|role| WITHIN.contains(&role.as_str()))
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> ax::CFTypeRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: ax::CFTypeRef, rect: *mut WindowRect) -> u8;
    static kCGWindowNumber: ax::CFTypeRef;
    static kCGWindowLayer: ax::CFTypeRef;
    static kCGWindowBounds: ax::CFTypeRef;
    static kCGWindowOwnerPID: ax::CFTypeRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: ax::CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: ax::CFTypeRef, index: isize) -> ax::CFTypeRef;
    fn CFDictionaryGetValue(dict: ax::CFTypeRef, key: *const c_void) -> ax::CFTypeRef;
    fn CFRetain(object: ax::CFTypeRef) -> ax::CFTypeRef;
}

/// `CGRect`.
#[repr(C)]
#[derive(Default)]
struct WindowRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// `kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements`.
const ON_SCREEN_APP_WINDOWS: u32 = 1 | 16;

/// What the window server tells of one window; a part it leaves out is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowEntry {
    /// The window level; 0 is the normal one.
    layer: Option<i64>,
    owner_pid: Option<i64>,
    number: Option<i64>,
    bounds: Option<ScreenRect>,
}

/// The app windows on screen now (the normal window level, not Toolcrab's), front to back,
/// from the window server: no app is asked, nothing can hang.
fn on_screen_windows() -> Vec<WindowFrame> {
    // SAFETY: plain options; the result is a new array we own, or null.
    let Some(list) = Owned::new(unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_APP_WINDOWS, 0) })
    else {
        return Vec::new();
    };
    // SAFETY: the window server's list is a CFArray of CFDictionaries.
    let entries = unsafe { window_entries(&list) };
    app_windows(&entries, i64::from(std::process::id()))
}

/// The windows of `entries` at the normal level that `own_pid` does not own, in order. An entry
/// without one of its parts is left out.
fn app_windows(entries: &[WindowEntry], own_pid: i64) -> Vec<WindowFrame> {
    entries
        .iter()
        .filter(|entry| entry.layer == Some(0))
        .filter(|entry| entry.owner_pid.is_some_and(|pid| pid != own_pid))
        .filter_map(|entry| {
            Some(WindowFrame {
                id: u32::try_from(entry.number?).ok()?,
                frame: entry.bounds?,
                full_screen: false,
            })
        })
        .collect()
}

/// The entries of a window list, in its order.
///
/// # Safety
///
/// `list` is a CFArray of CFDictionaries.
unsafe fn window_entries(list: &Owned) -> Vec<WindowEntry> {
    // SAFETY: the keys are CoreGraphics constants that live for the whole run.
    let (layer, owner_pid, number, bounds) = unsafe {
        (
            kCGWindowLayer,
            kCGWindowOwnerPID,
            kCGWindowNumber,
            kCGWindowBounds,
        )
    };
    // SAFETY: `list` is a live CFArray.
    let count = unsafe { CFArrayGetCount(list.0) };
    (0..count)
        .map(|index| {
            // SAFETY: the index is in bounds; the array keeps the dictionary alive.
            let info = unsafe { CFArrayGetValueAtIndex(list.0, index) };
            let value = |key: ax::CFTypeRef| {
                // SAFETY: `info` is a live dictionary; a found value is retained, so ours.
                let found = unsafe { CFDictionaryGetValue(info, key) };
                (!found.is_null()).then(|| Owned::new(unsafe { CFRetain(found) }))?
            };
            let integer = |key| ax::number(&value(key)?);
            WindowEntry {
                layer: integer(layer),
                owner_pid: integer(owner_pid),
                number: integer(number),
                bounds: value(bounds).and_then(|dict| {
                    let mut rect = WindowRect::default();
                    // SAFETY: the bounds are a live dictionary and `rect` a live `CGRect` slot.
                    let read = unsafe {
                        CGRectMakeWithDictionaryRepresentation(dict.0, &raw mut rect) != 0
                    };
                    read.then_some(ScreenRect {
                        x: rect.x,
                        y: rect.y,
                        width: rect.width,
                        height: rect.height,
                    })
                }),
            }
        })
        .collect()
}

/// The frontmost app's pid and its tree flag.
fn frontmost() -> Option<(i32, TreeFlag)> {
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let bundle = app.bundleIdentifier().map(|id| id.to_string());
        Some((app.processIdentifier(), TreeFlag::of(bundle.as_deref())))
    })
}

/// When an app comes to the front (main thread): its tree is switched on off this thread, so
/// it is built before its first selection: a Chromium browser's always, another app's when it
/// tells no focused element (Electron). An app asked before costs no Accessibility call.
fn warm_up(trees: &SharedTrees) {
    let Some((pid, flag)) = frontmost() else {
        return;
    };
    if pid == std::process::id() as i32
        || !lock(trees).can_ask(pid)
        || !super::paste::accessibility_granted()
    {
        return;
    }
    let trees = trees.clone();
    let busy = TREE_WORK.begin();
    let _ = std::thread::Builder::new()
        .name("selection tree".into())
        .spawn(move || {
            let _busy = busy;
            if to_warm(&trees, pid, flag, || has_focus(pid), Instant::now()) {
                switch_on(&trees, pid, flag);
            }
        });
}

/// Whether app `pid`, come to the front at `now`, gets `flag` switched on: once per holder, and
/// an app other than a Chromium browser only while it tells no focused element (`focus`).
fn to_warm(
    trees: &Mutex<Trees>,
    pid: i32,
    flag: TreeFlag,
    focus: impl FnOnce() -> bool,
    now: Instant,
) -> bool {
    let can_ask = lock(trees).can_ask(pid);
    can_ask && !(flag == TreeFlag::Manual && focus()) && lock(trees).ask(pid, now)
}

/// Whether app `pid` tells a focused element, so its tree is there without a flag.
fn has_focus(pid: i32) -> bool {
    ax::application(pid)
        .and_then(|app| ax::element_attribute(&app, ns_string!("AXFocusedUIElement")))
        .is_some()
}

/// The menu item of app `pid` whose key equivalent is Command-C alone (titles are translated),
/// looked for in the menus of its menu bar until `deadline`.
fn find_copy_item(pid: i32, deadline: Instant) -> Option<Owned> {
    let app = ax::application(pid)?;
    let bar = ax::element_attribute(&app, ns_string!("AXMenuBar"))?;
    for menu in ax::children(&bar).iter().flat_map(ax::children) {
        for item in ax::children(&menu) {
            if Instant::now() >= deadline {
                return None;
            }
            let key = ax::string_attribute(&item, ns_string!("AXMenuItemCmdChar"));
            if !key.as_deref().is_some_and(is_copy_key) {
                continue;
            }
            let modifiers = ax::attribute(&item, ns_string!("AXMenuItemCmdModifiers"))
                .and_then(|modifiers| ax::number(&modifiers));
            if modifiers == Some(0) {
                return Some(item);
            }
        }
    }
    None
}

/// Whether a menu item's `AXMenuItemCmdChar` is the C key (shown upper case).
fn is_copy_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("c")
}

/// What the focused element of the app offering its Copy is; `None` for a password field,
/// where Copy is never pressed.
fn focus_of(focused: &Owned) -> Option<CopyFocus> {
    let role = ax::string_attribute(focused, ns_string!("AXRole"));
    let subrole = ax::string_attribute(focused, ns_string!("AXSubrole"));
    let traits = Traits {
        role: role.as_deref(),
        subrole: subrole.as_deref(),
        value_settable: ax::settable(focused, ns_string!("AXValue")),
        editable_ancestor: ax::attribute(focused, ns_string!("AXEditableAncestor")).is_some(),
    };
    let empty = || match ax::attribute(focused, ns_string!("AXSelectedTextRange"))
        .and_then(|range| ax::range(&range))
    {
        Some((_, length)) => length == 0,
        None => ax::string_attribute(focused, ns_string!("AXSelectedText"))
            .is_some_and(|text| text.is_empty()),
    };
    copy_focus(traits, empty)
}

/// [`focus_of`] on what the element tells: whether it tells nothing is selected in it (`empty`, an
/// empty selected range or selected text) is asked of a text field only.
fn copy_focus(traits: Traits, empty: impl FnOnce() -> bool) -> Option<CopyFocus> {
    if is_secure(traits.subrole) {
        None
    } else if traits.role == Some("AXWindow") {
        Some(CopyFocus::Window)
    } else if editability(traits) != Editability::Editable {
        Some(CopyFocus::Other)
    } else if empty() {
        Some(CopyFocus::EmptyField)
    } else {
        Some(CopyFocus::Field)
    }
}

/// [`SelectionSource::read_click`] asking `system` for its focused element, for a plain click
/// pressed at `from` and released at `at`, within [`READ_BUDGET`]. Logs one line at debug.
fn read_click_in(system: &Owned, from: (f64, f64), at: (f64, f64)) -> ClickRead {
    let deadline = Instant::now() + READ_BUDGET;
    let in_time = || Instant::now() < deadline;
    let debug = log::log_enabled!(log::Level::Debug);
    let Some(Focus {
        element: focused,
        role,
        subrole,
    }) = focus_in(system, "click read")
    else {
        return ClickRead::Nothing;
    };
    let (inside, range, total) = (Cell::new(None), Cell::new(None), Cell::new(None));
    let verdict = click_verdict(
        role.as_deref(),
        subrole.as_deref(),
        || {
            let [press, release] =
                frame_holds(&focused, [from, at], in_time()).unwrap_or([false; 2]);
            inside.set(Some((press, release)));
            (press, release)
        },
        || {
            let seen = in_time()
                .then(|| ax::attribute(&focused, ns_string!("AXSelectedTextRange")))
                .flatten()
                .and_then(|range| ax::range(&range));
            range.set(seen);
            seen
        },
        || {
            let seen = in_time().then(|| field_length(&focused)).flatten();
            total.set(seen);
            seen
        },
    );
    let text = (verdict == ClickVerdict::Whole && in_time())
        .then(|| selected_text(&focused, deadline))
        .flatten()
        .map(|(text, _, _)| text)
        .filter(|text| !text.is_empty());
    let app = (text.is_some() || debug)
        .then(|| element_app(&focused))
        .flatten();
    if debug {
        let app = app
            .as_ref()
            .map_or_else(|| "an unknown app".into(), ToString::to_string);
        log::debug!(
            "{}",
            click_line(&ClickSeen {
                role: role.as_deref(),
                subrole: subrole.as_deref(),
                inside: inside.get(),
                range: range.get(),
                total: total.get(),
                verdict,
                text_read: text.is_some(),
                app: &app,
            })
        );
    }
    match (verdict, text) {
        (ClickVerdict::Whole, Some(text)) => ClickRead::Selected(SelectionRead {
            text,
            app,
            editability: editability(Traits {
                role: role.as_deref(),
                subrole: subrole.as_deref(),
                ..Traits::default()
            }),
            blocks: Vec::new(),
        }),
        (ClickVerdict::Soon, _) => ClickRead::Soon,
        _ => ClickRead::Nothing,
    }
}

/// [`SelectionSource::pressed_in_field`] asking `system` for its focused element, for a press
/// at `from`. Logs one line at debug.
fn pressed_in_field_in(system: &Owned, from: (f64, f64)) -> bool {
    let Some(Focus {
        element,
        role,
        subrole,
    }) = focus_in(system, "field press")
    else {
        return false;
    };
    let refusal = field_refusal(role.as_deref(), subrole.as_deref(), || {
        frame_holds(&element, [from], true).is_some_and(|[press]| press)
    });
    if log::log_enabled!(log::Level::Debug) {
        let role = role.as_deref().unwrap_or("no role");
        let seen = match refusal {
            Some(ClickVerdict::Secure) => "a password field",
            Some(ClickVerdict::NotField) => "not a text field",
            Some(_) => "press inside no",
            None => "press inside yes",
        };
        let app =
            element_app(&element).map_or_else(|| "an unknown app".into(), |app| app.to_string());
        log::debug!("field press: focus {role}, {seen}, in {app}");
    }
    refusal.is_none()
}

struct Focus {
    element: Owned,
    role: Option<String>,
    subrole: Option<String>,
}

/// `system`'s focused element; `None`, logged at debug under `prefix` with the app in front,
/// when it tells none.
fn focus_in(system: &Owned, prefix: &str) -> Option<Focus> {
    let Some(element) = ax::element_attribute(system, ns_string!("AXFocusedUIElement")) else {
        if log::log_enabled!(log::Level::Debug) {
            let app =
                frontmost().map_or_else(|| "no app in front".to_string(), |(pid, _)| app_name(pid));
            log::debug!("{prefix}: no focused element, {app} in front");
        }
        return None;
    };
    let role = ax::string_attribute(&element, ns_string!("AXRole"));
    let subrole = ax::string_attribute(&element, ns_string!("AXSubrole"));
    Some(Focus {
        element,
        role,
        subrole,
    })
}

/// Whether `element`'s frame holds each of `points`, the frame asked once when `ask`; `None`
/// when not asked or it tells no frame.
fn frame_holds<const N: usize>(
    element: &Owned,
    points: [(f64, f64); N],
    ask: bool,
) -> Option<[bool; N]> {
    let frame = ask.then(|| super::caret::frame(element)).flatten()?;
    Some(points.map(|point| frame.contains(point)))
}

/// Whether the frame of `focused` holds `end`'s press and its release, asked while `deadline`
/// lasts; `None` when either point or the frame is not known.
fn focus_holds(focused: &Owned, end: SelectionEnd, deadline: Instant) -> Option<(bool, bool)> {
    let (Some(from), Some(at)) = (end.from, end.at) else {
        return None;
    };
    let [press, release] = frame_holds(focused, [from, at], Instant::now() < deadline)?;
    Some((press, release))
}

/// Whether a read's `text` counts as nothing: a drag's text that is [`too_short`] while the
/// focused element's known frame (`inside`, asked only then) holds neither the press nor the
/// release. A page that draws its own text keeps the focus on a hidden target of one character.
fn held_back(kind: GestureKind, text: &str, inside: impl FnOnce() -> Option<(bool, bool)>) -> bool {
    kind == GestureKind::Drag && too_short(text) && inside() == Some((false, false))
}

/// What a gesture whose press had the cursor `press` selected: what `read` gives, but nothing
/// after an open or closed hand, which drags a map or a page rather than selects, and `read`
/// is not called. A selection made earlier stays on the page through such a drag; its text and
/// the app's Copy would come back.
fn selected_after(
    press: CursorKind,
    read: impl FnOnce() -> Result<Option<Selected>>,
) -> Result<Option<Selected>> {
    if press == CursorKind::Hand {
        log::debug!("selection read: not read, the press had a hand cursor");
        return Ok(None);
    }
    read()
}

/// Why a drag's too-short text was not [`held_back`], for the log: whether there is a focused
/// element (`focused`) and what its frame holds of the press and the release (`inside`).
fn kept_why(focused: bool, inside: Option<(bool, bool)>) -> &'static str {
    match (focused, inside) {
        (false, _) => "no focused element",
        (true, None) => "the focus's frame is not known",
        (true, Some((true, true))) => "the press and the release are inside the focus",
        (true, Some((true, false))) => "the press is inside the focus",
        (true, Some((false, true))) => "the release is inside the focus",
        (true, Some((false, false))) => "the press and the release are outside the focus",
    }
}

fn element_app(element: &Owned) -> Option<AppId> {
    ax::pid(element)
        .and_then(|pid| super::owning_app(Pid(pid as u32)))
        .and_then(|app| app.app_id)
}

/// `element`'s length in UTF-16 units: its `AXNumberOfCharacters`, else its `AXValue`'s.
fn field_length(element: &Owned) -> Option<i64> {
    ax::attribute(element, ns_string!("AXNumberOfCharacters"))
        .and_then(|total| ax::number(&total))
        .or_else(|| {
            ax::string_attribute(element, ns_string!("AXValue")).map(|value| utf16_len(&value))
        })
}

/// `text`'s length as Accessibility counts it: in UTF-16 units.
fn utf16_len(text: &str) -> i64 {
    i64::try_from(text.encode_utf16().count()).unwrap_or(i64::MAX)
}

/// What a focused element of `role` and `subrole` is to a click's read.
fn field_of(role: Option<&str>, subrole: Option<&str>) -> Field {
    let role = role.unwrap_or_default();
    if is_secure(subrole) {
        Field::Secure
    } else if !FIELDS.contains(&role) {
        Field::Other
    } else if role == TEXT_AREA {
        Field::MultiLine
    } else {
        Field::SingleLine
    }
}

/// [`select_read::field_refusal`] of a focused element of `role` and `subrole`.
fn field_refusal(
    role: Option<&str>,
    subrole: Option<&str>,
    inside: impl FnOnce() -> bool,
) -> Option<ClickVerdict> {
    select_read::field_refusal(field_of(role, subrole), inside)
}

/// [`select_read::click_verdict`] of a focused element of `role` and `subrole`.
fn click_verdict(
    role: Option<&str>,
    subrole: Option<&str>,
    inside: impl FnOnce() -> (bool, bool),
    range: impl FnOnce() -> Option<(isize, isize)>,
    total: impl FnOnce() -> Option<i64>,
) -> ClickVerdict {
    select_read::click_verdict(field_of(role, subrole), inside, range, total)
}

/// What a click read saw, for its debug line: roles, numbers and the app, never a text.
struct ClickSeen<'a> {
    role: Option<&'a str>,
    subrole: Option<&'a str>,
    /// Whether the press and the release lay in the field's frame; `None` when not asked.
    inside: Option<(bool, bool)>,
    /// The selected range; `None` when not asked or unreadable.
    range: Option<(isize, isize)>,
    /// The field's length; `None` when not asked or untold.
    total: Option<i64>,
    verdict: ClickVerdict,
    /// Whether the text of a [`ClickVerdict::Whole`] field was read.
    text_read: bool,
    app: &'a str,
}

/// The debug line of a click read, in plain words.
fn click_line(seen: &ClickSeen) -> String {
    let role = seen.role.unwrap_or("no role");
    let words = match seen.verdict {
        ClickVerdict::Secure => return format!("click read: focus {role}, a password field"),
        ClickVerdict::NotField => {
            return format!(
                "click read: focus {role}, not a text field, in {}",
                seen.app
            );
        }
        ClickVerdict::Outside => "gives nothing, the click was outside the field",
        ClickVerdict::NoRange => "gives nothing, no selected range",
        ClickVerdict::NoTotal => "gives nothing, no length",
        ClickVerdict::Empty => "gives nothing, nothing selected",
        ClickVerdict::Part => "gives nothing, only a part selected",
        ClickVerdict::Soon => "gives nothing yet, the field may select all soon",
        ClickVerdict::Whole if seen.text_read => "gives the whole field",
        ClickVerdict::Whole => "gives nothing, its text could not be read",
    };
    let subrole = seen.subrole.map_or_else(
        || "no subrole".to_string(),
        |subrole| format!("subrole {subrole}"),
    );
    let range = match (seen.range, seen.total) {
        (Some((location, length)), Some(total)) => {
            format!(
                "range {location} to {} of {total}",
                location.saturating_add(length)
            )
        }
        (Some((location, length)), None) => {
            format!(
                "range {location} to {} of an unknown length",
                location.saturating_add(length)
            )
        }
        (None, _) if seen.verdict == ClickVerdict::Outside => "range not asked".to_string(),
        (None, _) => "range unreadable".to_string(),
    };
    let yes = |inside: bool| if inside { "yes" } else { "no" };
    let (press, release) = seen.inside.unwrap_or_default();
    format!(
        "click read: focus {role} with {subrole}, {range}, press inside {}, release inside {}, \
         {words} in {}",
        yes(press),
        yes(release),
        seen.app
    )
}

/// Switches `flag` on in `pid` unless it is on already (set by VoiceOver or another tool,
/// then never switched off by us) or the app did not tell (then asked again at the next ask);
/// whether we switched it on.
fn switch_on(trees: &Mutex<Trees>, pid: i32, flag: TreeFlag) -> bool {
    let taken = match ax::application(pid) {
        Some(app) => set_on(
            trees,
            pid,
            flag,
            || ax::flag(&app, flag.name()),
            |on| ax::set_flag(&app, flag.name(), on),
        ),
        None => Taken::No,
    };
    match taken {
        Taken::Yes => log::info!(
            "copy on select: {} switched on in {}",
            flag.name(),
            app_name(pid)
        ),
        Taken::Unsure => log::warn!(
            "copy on select: {} may be on in {}, which did not answer; switched off at the end",
            flag.name(),
            app_name(pid)
        ),
        Taken::Untold => log::debug!(
            "copy on select: {} not told by {}, asked again later",
            flag.name(),
            app_name(pid)
        ),
        Taken::No => {}
    }
    if taken != Taken::Yes {
        lock(trees).not_switched(pid);
    }
    taken == Taken::Yes
}

/// What setting a tree flag on in an app came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    /// It was on already, the app refused it, or the last holder stopped meanwhile.
    No,
    /// The app did not tell the flag (busy): nothing set, and the app is no longer counted as
    /// asked.
    Untold,
    /// It is on now, and ours.
    Yes,
    /// It was off and the app answered neither the set nor the check after it: it may still
    /// take the set, so it counts as ours and is switched off at the end.
    Unsure,
}

/// Switches `flag` on in `pid` and records it in `trees`, only when `read` first tells it off:
/// a flag the app did not tell (`None`) may be another tool's, and a set it answers late would
/// leave it on with nobody to switch it off; such an app is left to be asked again. `set` sets
/// the flag and tells whether the app took it.
///
/// Decision record: `docs/adr/0012-macos-asking-other-apps.md`.
fn set_on(
    trees: &Mutex<Trees>,
    pid: i32,
    flag: TreeFlag,
    read: impl Fn() -> Option<bool>,
    set: impl Fn(bool) -> bool,
) -> Taken {
    match read() {
        Some(false) => {}
        Some(true) => return Taken::No,
        None => {
            lock(trees).untold(pid);
            return Taken::Untold;
        }
    }
    let taken = if set(true) {
        Taken::Yes
    } else {
        match read() {
            Some(true) => Taken::Yes,
            None => Taken::Unsure,
            Some(false) => Taken::No,
        }
    };
    if taken != Taken::No && !lock(trees).switched_on(pid, flag) {
        set_off(&read, &set, || std::thread::sleep(OFF_RETRY));
        return Taken::No;
    }
    taken
}

/// How long to wait before a busy app is asked a second time to switch a flag off.
const OFF_RETRY: Duration = Duration::from_millis(300);

/// Switches `flag` back off in `pid`; nothing when the process has exited.
fn switch_off(pid: i32, flag: TreeFlag) {
    let Some(app) = ax::application(pid) else {
        return;
    };
    let read = || ax::flag(&app, flag.name());
    let set = |on| ax::set_flag(&app, flag.name(), on);
    if set_off(read, set, || std::thread::sleep(OFF_RETRY)) {
        log::info!(
            "copy on select: {} switched off again in {}",
            flag.name(),
            app_name(pid)
        );
    } else {
        log::warn!(
            "copy on select: {} may stay on in {}, which did not answer",
            flag.name(),
            app_name(pid)
        );
    }
}

/// Sets the flag off through `set`, a second time after `wait` when the app neither took it
/// nor reads off (`read`); whether it is off.
fn set_off(
    read: impl Fn() -> Option<bool>,
    set: impl Fn(bool) -> bool,
    wait: impl FnOnce(),
) -> bool {
    let off = || set(false) || read() == Some(false);
    off() || {
        wait();
        off()
    }
}

/// The app id of `pid` for the log.
fn app_name(pid: i32) -> String {
    super::owning_app(Pid(pid as u32))
        .and_then(|app| app.app_id)
        .map_or_else(|| format!("process {pid}"), |app| app.to_string())
}

enum Found {
    /// The text read, with the route that read it ([`selected_text`]).
    Text(SelectionRead, &'static str),
    /// A password field: nothing was read.
    Secure,
    Nothing,
}

/// The selection of `element`, else of the nearest of its next `parents` parents with one.
fn selection_in(element: &Owned, parents: usize, deadline: Instant) -> Found {
    walk_up(element, parents, deadline, |element| {
        let subrole = ax::string_attribute(element, ns_string!("AXSubrole"));
        if is_secure(subrole.as_deref()) {
            return Some(Found::Secure);
        }
        let (text, blocks, route) = selected_text(element, deadline)?;
        if text.is_empty() {
            return Some(Found::Nothing);
        }
        let role = ax::string_attribute(element, ns_string!("AXRole"));
        let traits = Traits {
            role: role.as_deref(),
            subrole: subrole.as_deref(),
            value_settable: ax::settable(element, ns_string!("AXValue")),
            editable_ancestor: ax::attribute(element, ns_string!("AXEditableAncestor")).is_some(),
        };
        let app = ax::pid(element)
            .and_then(|pid| super::owning_app(Pid(pid as u32)))
            .and_then(|app| app.app_id);
        log::debug!(
            "copy on select: read by {route} in {}",
            app.as_ref()
                .map_or_else(|| "an unknown app".into(), ToString::to_string),
        );
        Some(Found::Text(
            SelectionRead {
                text,
                app,
                editability: editability(traits),
                blocks,
            },
            route,
        ))
    })
    .unwrap_or(Found::Nothing)
}

/// What `ask` first gives for `element`, else for the nearest of its next `parents` parents;
/// `None` when none gives anything before `deadline`, which is checked before each ask of
/// `ask` or of a parent.
fn walk_up<T>(
    element: &Owned,
    parents: usize,
    deadline: Instant,
    mut ask: impl FnMut(&Owned) -> Option<T>,
) -> Option<T> {
    let mut parent: Option<Owned> = None;
    for step in 0..=parents {
        let element = match &parent {
            _ if step == 0 => element,
            Some(parent) => parent,
            None => break,
        };
        if Instant::now() >= deadline {
            break;
        }
        if let Some(found) = ask(element) {
            return Some(found);
        }
        if Instant::now() >= deadline {
            break;
        }
        parent = ax::parent(element);
    }
    None
}

/// The rect of the selected text on screen in global top-left points, as the app reports it:
/// of the focused element, else of the element at `at` (where the selecting button went up) or
/// one of its [`MAX_PARENTS`] parents, the first that gives a [`solid`] one within [`READ_BUDGET`];
/// `None` without the permission or when none does.
pub(crate) fn selection_bounds(at: Option<(f64, f64)>) -> Option<ScreenRect> {
    if !super::paste::accessibility_granted() {
        return None;
    }
    let deadline = Instant::now() + READ_BUDGET;
    let in_time = || Instant::now() < deadline;
    let system = ax::system_wide()?;
    let focused = in_time()
        .then(|| ax::element_attribute(&system, ns_string!("AXFocusedUIElement")))
        .flatten();
    if let Some(rect) = focused.and_then(|focused| selected_bounds(&focused, deadline)) {
        return Some(rect);
    }
    let under = at
        .filter(|_| in_time())
        .and_then(|at| ax::element_at(&system, at))?;
    walk_up(&under, MAX_PARENTS, deadline, |element| {
        selected_bounds(element, deadline)
    })
}

/// The [`solid`] rect of `element`'s selected text, asked while `deadline` lasts: by its text
/// marker range (web content, Electron), else by its selected character range (native text
/// views).
fn selected_bounds(element: &Owned, deadline: Instant) -> Option<ScreenRect> {
    let in_time = || Instant::now() < deadline;
    let by_markers = || {
        let markers = in_time()
            .then(|| ax::attribute(element, ns_string!("AXSelectedTextMarkerRange")))??;
        let rect = in_time().then(|| {
            ax::parameterized(element, ns_string!("AXBoundsForTextMarkerRange"), &markers)
        })??;
        super::caret::rect_value(&rect)
    };
    let by_range = || {
        let selected =
            in_time().then(|| ax::attribute(element, ns_string!("AXSelectedTextRange")))??;
        let (location, length) =
            ax::range(&selected).filter(|(location, length)| *location >= 0 && *length > 0)?;
        let range = ax::range_value(location, length)?;
        let rect = in_time()
            .then(|| ax::parameterized(element, ns_string!("AXBoundsForRange"), &range))??;
        super::caret::rect_value(&rect)
    };
    by_markers()
        .filter(|rect| solid(*rect))
        .or_else(|| by_range().filter(|rect| solid(*rect)))
}

/// The selected text of `element`, its blocks ([`SelectionRead::blocks`]) and how it was read: its
/// `AXSelectedText`, else the string of its `AXSelectedTextRange`, else of its text markers; the
/// `AXSelectedText` and text-marker strings are [`web_repaired`] with [`blocks`] when it has text
/// markers. Empty only when all the browser gave lay outside the selection.
///
/// Decision record: `docs/adr/0020-web-selection-text.md`.
fn selected_text(
    element: &Owned,
    deadline: Instant,
) -> Option<(String, Vec<TextBlock>, &'static str)> {
    let found = |text: Option<String>| text.filter(|text| !text.is_empty());
    let by_markers = || {
        let markers = ax::attribute(element, ns_string!("AXSelectedTextMarkerRange"))?;
        ax::parameterized(element, ns_string!("AXStringForTextMarkerRange"), &markers)?.string()
    };
    let repaired = |text: String, route| {
        let (read, blocks, left) = web_repaired(element, &text, deadline);
        if let Some(left) = left {
            log::debug!("selection: web text left as read: {left:?}");
        }
        match read {
            Some(read) => (read, blocks, "text markers"),
            None => (text, blocks, route),
        }
    };
    if let Some(text) = found(ax::string_attribute(element, ns_string!("AXSelectedText"))) {
        return Some(repaired(text, "text"));
    }
    let by_range = || {
        let range = ax::range(&ax::attribute(element, ns_string!("AXSelectedTextRange"))?)?;
        let total = ax::attribute(element, ns_string!("AXNumberOfCharacters"))
            .and_then(|total| ax::number(&total));
        let (location, length) = readable_range(range, total)?;
        let range = ax::range_value(location, length)?;
        ax::parameterized(element, ns_string!("AXStringForRange"), &range)?.string()
    };
    if let Some(text) = found(by_range()) {
        return Some((text, Vec::new(), "range"));
    }
    found(by_markers()).map(|text| repaired(text, "text markers"))
}

/// Why a selection's text, or its part past the walked blocks, stays as the app gave it; logged
/// with nothing of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// No text markers: not web content.
    NoMarkerRange,
    /// The read's deadline passed mid-walk.
    Deadline,
    /// The walk stopped before the deadline: no next paragraph end came, a marker stopped moving
    /// or too many empty blocks came in a row.
    Stalled,
    /// The blocks walked are of another text.
    Mismatch,
}

/// `plain` repaired with the blocks of `element`'s selection ([`blocks`], [`split_repair`]),
/// `None` when it stays as it is; the blocks of the text read ([`SelectionRead::blocks`]), empty
/// unless the walk reached all of it and its text agrees; and why all or part of it stays. What the
/// browser put in front of it goes on every path, all of it when nothing else was selected. Kinds
/// and list markers are asked only once the text is read, while `deadline` lasts;
/// [`BlockKind::Text`] and no marker past it. A selection within one text leaf has no marker: the
/// browser's marker is a leaf of its own.
fn web_repaired(
    element: &Owned,
    plain: &str,
    deadline: Instant,
) -> (Option<String>, Vec<TextBlock>, Option<Left>) {
    let (early, blocks, ends, reach, start) = match blocks(element, plain, deadline) {
        None => return (None, Vec::new(), Some(Left::NoMarkerRange)),
        Some(Walk::InLeaf(read, at)) => {
            let blocks = (!read.is_empty())
                .then(|| TextBlock {
                    end: read.len(),
                    kind: kind_at(element, &at, deadline).0,
                    marker: 0,
                })
                .into_iter()
                .collect();
            return (Some(read), blocks, None);
        }
        Some(Walk::Blocks {
            early,
            blocks,
            ends,
            reach,
            start,
        }) => (early, blocks, ends, reach, start),
    };
    let late = Instant::now() >= deadline;
    let (split, left) = told(split_repair(plain, &early, &blocks, &reach), &reach, late);
    let Some(split) = split else {
        let read = (!early.is_empty()).then(|| unrepaired(plain, &early).to_owned());
        return (read, Vec::new(), left);
    };
    let mut from = 0;
    let told_blocks = (split.ends.iter().enumerate())
        .map(|(index, &(end, block))| {
            let text = split.text.get(from..end).unwrap_or_default();
            from = end;
            let (kind, item) = (ends.get(block))
                .filter(|_| !shapes_off())
                .map_or((BlockKind::Text, None), |at| kind_at(element, at, deadline));
            let start = start.as_ref().filter(|_| index == 0);
            let marker = item.map_or(0, |item| list_marker(element, &item, text, start, deadline));
            TextBlock { end, kind, marker }
        })
        .collect();
    (split.changed.then_some(split.text), told_blocks, left)
}

/// Test-only: when set, reads leave kinds and markers unasked, so the live check can weigh them.
#[cfg(test)]
static SHAPES_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether reads leave kinds and markers unasked; never outside tests.
fn shapes_off() -> bool {
    #[cfg(test)]
    return SHAPES_OFF.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(test))]
    false
}

/// What [`blocks`] read of a selection.
enum Walk {
    /// Both ends lie in one text leaf: the selection's text ([`within_leaf`]) and its start.
    InLeaf(String, Owned),
    Blocks {
        /// What the browser put in front of the plain text ([`start_of`]).
        early: String,
        blocks: Vec<String>,
        /// The text marker each block ends at.
        ends: Vec<Owned>,
        reach: Reach,
        /// Where the selection starts; `None` when the deadline passed before it was asked.
        start: Option<Owned>,
    },
}

/// What [`web_repaired`] tells of a `repair` of blocks reaching `reach`, walked until the deadline
/// when `late`.
fn told<T>(repair: Result<T, Kept>, reach: &Reach, late: bool) -> (Option<T>, Option<Left>) {
    let cut_short =
        (*reach == Reach::Part).then_some(if late { Left::Deadline } else { Left::Stalled });
    match repair {
        Ok(read) => (Some(read), cut_short),
        Err(Kept::Unchanged) => (None, cut_short),
        Err(Kept::Mismatch) => (None, Some(Left::Mismatch)),
    }
}

/// The text of `element`'s selection when both its ends lie in one text leaf ([`within_leaf`]);
/// else what the browser put in front of `plain` ([`start_of`]), the paragraphs the selection
/// spans, from where it starts, as many as hold all of `plain`, each as the browser draws it, and
/// how far they reach ([`Reach`]). `None` without text markers. When `deadline` passes or the
/// browser stops answering mid-walk, the paragraphs read so far, with [`Reach::Part`].
///
/// Decision record: `docs/adr/0020-web-selection-text.md`.
fn blocks(element: &Owned, plain: &str, deadline: Instant) -> Option<Walk> {
    let range = asked_again_if_timed_out(
        || ax::attribute(element, ns_string!("AXSelectedTextMarkerRange")),
        Instant::now,
        deadline,
    )?;
    let (anchor, focus) = ax::marker_ends(&range)?;
    let in_time = || Instant::now() < deadline;
    let ask = |name, marker: &Owned| {
        in_time()
            .then(|| ax::parameterized(element, name, marker))
            .flatten()
    };
    if !in_time() {
        return Some(Walk::Blocks {
            early: String::new(),
            blocks: Vec::new(),
            ends: Vec::new(),
            reach: Reach::Part,
            start: None,
        });
    }
    let (start, end) = ax::in_order(element, &anchor, &focus).unwrap_or((anchor, focus));
    let string = |from: &Owned, to: &Owned| {
        ask(
            ns_string!("AXStringForTextMarkerRange"),
            &ax::marker_range(from, to)?,
        )?
        .string()
    };
    let paragraph_end = |from: &Owned| {
        let next = ask(
            ns_string!("AXNextParagraphEndTextMarkerForTextMarker"),
            from,
        )?;
        Some((string(from, &next)?, next))
    };
    let own_paragraph_end = |from: &Owned| {
        let start = ask(
            ns_string!("AXPreviousParagraphStartTextMarkerForTextMarker"),
            from,
        )?;
        let before = ask(ns_string!("AXPreviousTextMarkerForTextMarker"), &start)?;
        let next = ask(
            ns_string!("AXNextParagraphEndTextMarkerForTextMarker"),
            &before,
        )?;
        Some((string(from, &next)?, next))
    };
    let first = leaf_at(element, &start, deadline);
    let last = leaf_at(element, &end, deadline);
    if let (Some(first), Some(last)) = (&first, &last)
        && ax::same(&first.element, &last.element)
        && let Some(read) = within_leaf(
            plain,
            &first.rendered,
            &first.page,
            first.offset,
            last.offset,
        )
    {
        return Some(Walk::InLeaf(read, start));
    }
    let in_front = match (&first, &last) {
        (Some(first), Some(last)) if first.page == last.page => first.offset,
        _ => 0,
    };
    let early = first
        .map(|leaf| start_of(plain, &leaf.rendered, &leaf.page, leaf.offset))
        .unwrap_or_default();
    let wanted = solid_len(plain);
    let (mut blocks, mut ends, mut held, mut empty) = (Vec::new(), Vec::new(), 0, 0);
    let walked = |early, blocks, ends, reach| Walk::Blocks {
        early,
        blocks,
        ends,
        reach,
        start: Some(start.clone()),
    };
    let mut at = start.clone();
    while held < wanted {
        let step =
            paragraph_end(&at).or_else(|| blocks.is_empty().then(|| own_paragraph_end(&at))?);
        let Some((block, next)) = step else {
            return Some(walked(early, blocks, ends, Reach::Part));
        };
        empty = if block.is_empty() { empty + 1 } else { 0 };
        if empty > MAX_EMPTY_BLOCKS || (block.is_empty() && ax::same(&next, &at)) {
            return Some(walked(early, blocks, ends, Reach::Part));
        }
        held += solid_len(&block);
        blocks.push(block);
        ends.push(next.clone());
        at = next;
    }
    let end =
        last.and_then(|leaf| end_of(plain, &leaf.rendered, &leaf.page, leaf.offset, in_front));
    Some(walked(early, blocks, ends, Reach::All(end)))
}

/// How many parents of the element at a block's text marker [`kind_at`] asks: enough for a
/// heading or list item around a link or paragraph, not for the page's layout around them. On the
/// live check's fixtures in Chrome 158 the deepest seen is 2 (a nested item's text, its item, its
/// list), `div`s around the blocks adding none.
const KIND_PARENTS: usize = 4;

/// The kind of the block `marker` lies in: of the element there and its first [`KIND_PARENTS`]
/// parents, the nearest that [`block_kind`] tells; [`BlockKind::Text`] when none does or
/// `deadline` passes first. With [`BlockKind::ListItem`], the item: the list's child the walk came
/// up through, `None` when `marker` lies in the list itself.
fn kind_at(element: &Owned, marker: &Owned, deadline: Instant) -> (BlockKind, Option<Owned>) {
    let in_time = || Instant::now() < deadline;
    let Some(mut at) = in_time()
        .then(|| ax::parameterized(element, ns_string!("AXUIElementForTextMarker"), marker))
        .flatten()
        .and_then(|found| found.element())
    else {
        return (BlockKind::Text, None);
    };
    let mut below = None;
    for step in 0..=KIND_PARENTS {
        if step > 0 {
            match in_time().then(|| ax::parent(&at)).flatten() {
                Some(parent) => below = Some(std::mem::replace(&mut at, parent)),
                None => break,
            }
        }
        if !in_time() {
            break;
        }
        let role = ax::string_attribute(&at, ns_string!("AXRole"));
        let subrole = || {
            in_time()
                .then(|| ax::string_attribute(&at, ns_string!("AXSubrole")))
                .flatten()
        };
        match block_kind(role.as_deref(), subrole) {
            Told::Kind(BlockKind::ListItem) => return (BlockKind::ListItem, below),
            Told::Kind(kind) => return (kind, None),
            Told::Stop => break,
            Told::Nothing => {}
        }
    }
    (BlockKind::Text, None)
}

/// How many bytes at the start of `text`, a list item's block, are the marker `item` reports
/// ([`TextBlock::marker`]): Chrome gives it as the item's first child, an `AXListMarker` whose
/// `AXValue` ("• ", "1. ") is also in the selected text. 0 when there is none, `text` does not
/// start with it or `deadline` passes first; with `start`, where the selection starts, also when
/// that lies past the marker's start or cannot be told.
///
/// Decision record: `docs/adr/0020-web-selection-text.md`.
fn list_marker(
    element: &Owned,
    item: &Owned,
    text: &str,
    start: Option<&Owned>,
    deadline: Instant,
) -> usize {
    let in_time = || Instant::now() < deadline;
    let ask = |name, parameter: &Owned| {
        in_time()
            .then(|| ax::parameterized(element, name, parameter))
            .flatten()
    };
    let Some(marker) = in_time()
        .then(|| ax::children(item).into_iter().next())
        .flatten()
        .filter(|first| {
            in_time()
                && ax::string_attribute(first, ns_string!("AXRole")).as_deref()
                    == Some("AXListMarker")
        })
    else {
        return 0;
    };
    let Some(value) = in_time()
        .then(|| ax::string_attribute(&marker, ns_string!("AXValue")))
        .flatten()
        .filter(|value| !value.is_empty() && text.starts_with(value.as_str()))
    else {
        return 0;
    };
    let past_marker = |start: &Owned| {
        let range = ask(ns_string!("AXTextMarkerRangeForUIElement"), &marker)?;
        let (marker_start, _) = ax::marker_ends(&range)?;
        let (first, _) = in_time()
            .then(|| ax::in_order(element, start, &marker_start))
            .flatten()?;
        if ax::same(&first, start) {
            return Some(false);
        }
        let between = ax::marker_range(&marker_start, start)?;
        let between = ask(ns_string!("AXStringForTextMarkerRange"), &between)?.string()?;
        Some(!between.is_empty())
    };
    match start.map(past_marker) {
        None | Some(Some(false)) => value.len(),
        Some(_) => 0,
    }
}

/// What one element's role tells [`kind_at`].
#[derive(Debug, PartialEq, Eq)]
enum Told {
    /// The block is of this kind.
    Kind(BlockKind),
    /// The page itself: nothing above it is of the block.
    Stop,
    /// Ask its parent.
    Nothing,
}

/// What an element of `role` tells of the block a text marker lies in; `subrole` is asked only
/// for a list. Chrome reports a heading as `AXHeading`, and a list item as an `AXGroup` whose
/// parent is an `AXList` with subrole `AXContentList`; a paragraph, quote or table cell as an
/// `AXGroup`, told by nothing.
fn block_kind(role: Option<&str>, subrole: impl FnOnce() -> Option<String>) -> Told {
    match role {
        Some("AXHeading") => Told::Kind(BlockKind::Heading),
        Some("AXList") if subrole().as_deref() == Some("AXContentList") => {
            Told::Kind(BlockKind::ListItem)
        }
        Some("AXWebArea") => Told::Stop,
        _ => Told::Nothing,
    }
}

/// The text leaf a text marker lies in, and how far into it.
struct Leaf {
    element: Owned,
    /// The page's text (`AXValue`), without the hyphens the browser draws.
    page: String,
    /// The text as the browser draws it, as far as it reports it.
    rendered: String,
    /// UTF-16 units of `page` before the marker.
    offset: usize,
}

/// The text leaf `marker` lies in; `None` when it is neither in a text leaf nor in a paragraph of
/// one leaf, when the browser's index of the leaf's own end is not the length of its
/// page text, so that the marker's offset is not proven counted in page text, or when `deadline`
/// passes first.
///
/// Decision record: `docs/adr/0020-web-selection-text.md`.
fn leaf_at(element: &Owned, marker: &Owned, deadline: Instant) -> Option<Leaf> {
    let in_time = || Instant::now() < deadline;
    let ask = |name, parameter: &Owned| {
        in_time()
            .then(|| ax::parameterized(element, name, parameter))
            .flatten()
    };
    let is_text = |element: &Owned| {
        in_time()
            && ax::string_attribute(element, ns_string!("AXRole")).as_deref()
                == Some("AXStaticText")
    };
    let mut leaf = ask(ns_string!("AXUIElementForTextMarker"), marker)?.element()?;
    if !is_text(&leaf) {
        let [only] = <[Owned; 1]>::try_from(in_time().then(|| ax::children(&leaf))?).ok()?;
        leaf = only;
        if !is_text(&leaf) {
            return None;
        }
    }
    in_time().then_some(())?;
    let page = ax::string_attribute(&leaf, ns_string!("AXValue"))?;
    let index = |marker: &Owned| {
        let index = ax::number(&ask(ns_string!("AXIndexForTextMarker"), marker)?)?;
        usize::try_from(index).ok()
    };
    let offset = index(marker)?;
    let drawn = ask(ns_string!("AXTextMarkerRangeForUIElement"), &leaf)?;
    let (_, leaf_end) = ax::marker_ends(&drawn)?;
    if index(&leaf_end)? != page.encode_utf16().count() {
        return None;
    }
    let rendered = ask(ns_string!("AXStringForTextMarkerRange"), &drawn)?.string()?;
    Some(Leaf {
        element: leaf,
        page,
        rendered,
        offset,
    })
}

/// Whether questions that `took` this long ended in a timeout rather than a quick refusal: a
/// browser building its page tree can miss the first, and the block walk needs the answer.
fn timed_out(took: Duration) -> bool {
    took >= Duration::from_secs_f32(ax::TIMEOUT)
}

/// The answer of `ask`, asked a second time only when the first ask [`timed_out`] by the clock
/// `now` and a second full timeout still ends by `deadline`.
fn asked_again_if_timed_out<T>(
    mut ask: impl FnMut() -> Option<T>,
    now: impl Fn() -> Instant,
    deadline: Instant,
) -> Option<T> {
    let asked = now();
    let first = ask();
    let answered = now();
    if first.is_some()
        || !timed_out(answered.saturating_duration_since(asked))
        || answered + Duration::from_secs_f32(ax::TIMEOUT) > deadline
    {
        return first;
    }
    ask()
}

/// The part of selected range `(location, length)` worth asking the string of, within the
/// element's `total` characters when it tells them; `None` for an empty or invalid range.
fn readable_range(range: (isize, isize), total: Option<i64>) -> Option<(isize, isize)> {
    let (location, length) = range;
    if location < 0 || length <= 0 {
        return None;
    }
    let Some(total) = total else {
        return Some(range);
    };
    let left = isize::try_from(total).ok()?.checked_sub(location)?;
    (left > 0).then_some((location, length.min(left)))
}

/// What an element tells about itself, as Accessibility names it.
#[derive(Debug, Clone, Copy, Default)]
struct Traits<'a> {
    role: Option<&'a str>,
    subrole: Option<&'a str>,
    /// Whether its `AXValue` can be set; `None` when it does not tell.
    value_settable: Option<bool>,
    /// Inside an editable web area (`AXEditableAncestor`).
    editable_ancestor: bool,
}

fn is_secure(subrole: Option<&str>) -> bool {
    subrole == Some("AXSecureTextField")
}

/// The one text field role that holds more than one line.
const TEXT_AREA: &str = "AXTextArea";

/// The text field roles.
const FIELDS: [&str; 3] = ["AXTextField", TEXT_AREA, "AXComboBox"];

/// Text roles count as fields whatever they say of their value: a terminal's text area takes
/// typing but no `AXValue`.
fn editability(traits: Traits) -> Editability {
    const READ_ONLY: [&str; 3] = ["AXStaticText", "AXWebArea", "AXGroup"];
    let role = traits.role.unwrap_or_default();
    if FIELDS.contains(&role)
        || is_secure(traits.subrole)
        || traits.value_settable == Some(true)
        || traits.editable_ancestor
    {
        Editability::Editable
    } else if READ_ONLY.contains(&role) && traits.value_settable == Some(false) {
        Editability::ReadOnly
    } else {
        Editability::Unknown
    }
}

/// What the system cursor looked like: [`CursorKind::Hand`] at a press selects nothing
/// ([`selected_after`]), [`CursorKind::PointingHand`] gets no offer of the app's Copy
/// ([`control_sign`]); the debug log tells every kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorKind {
    IBeam,
    VerticalIBeam,
    Arrow,
    PointingHand,
    /// The open or the closed hand: their hot spot and size are the same.
    Hand,
    Other,
    /// The system gave no cursor.
    NoneReturned,
    /// Not read for this gesture: a single press without debug logging that was not dragged,
    /// a release without debug logging, or a newer press came.
    NotRead,
}

impl CursorKind {
    fn words(self) -> &'static str {
        match self {
            Self::IBeam => "i-beam",
            Self::VerticalIBeam => "vertical i-beam",
            Self::Arrow => "arrow",
            Self::PointingHand => "pointing hand",
            Self::Hand => "hand",
            Self::Other => "other",
            Self::NoneReturned => "none returned",
            Self::NotRead => "not read",
        }
    }
}

/// A cursor's hot spot and image size, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CursorShape {
    hot: (f64, f64),
    size: (f64, f64),
}

/// One reading of the system cursor; `shape` is `None` for [`CursorKind::NoneReturned`] and
/// [`CursorKind::NotRead`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct CursorReading {
    kind: CursorKind,
    shape: Option<CursorShape>,
}

impl CursorReading {
    const NOT_READ: Self = Self {
        kind: CursorKind::NotRead,
        shape: None,
    };
}

/// The cursor at the last gesture's press (`from`, the same point as the `from` of its
/// [`SelectionEnd`]) and at its release. The press is read at the press itself for a shift or a
/// double press or while debug logging is on, else at the gesture's first drag; the release only
/// for the debug log.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GestureCursor {
    from: (f64, f64),
    press: CursorReading,
    release: Option<CursorReading>,
}

/// Filled by the mouse monitor at each press.
static GESTURE_CURSOR: Mutex<Option<GestureCursor>> = Mutex::new(None);

/// How far a hot spot or size may be from a standard cursor's and still be it, in points.
const CURSOR_TOLERANCE: f64 = 0.5;

/// The kind of `shape` among `standards`: the first whose hot spot and size are both within
/// [`CURSOR_TOLERANCE`], else [`CursorKind::Other`].
fn cursor_kind(shape: CursorShape, standards: &[(CursorKind, CursorShape)]) -> CursorKind {
    let near = |a: (f64, f64), b: (f64, f64)| {
        (a.0 - b.0).abs() <= CURSOR_TOLERANCE && (a.1 - b.1).abs() <= CURSOR_TOLERANCE
    };
    standards
        .iter()
        .find(|(_, standard)| near(shape.hot, standard.hot) && near(shape.size, standard.size))
        .map_or(CursorKind::Other, |&(kind, _)| kind)
}

fn cursor_shape(cursor: &NSCursor) -> CursorShape {
    let hot = cursor.hotSpot();
    let size = cursor.image().size();
    CursorShape {
        hot: (hot.x, hot.y),
        size: (size.width, size.height),
    }
}

/// The system cursor now, told against the standard cursors as this system draws them.
fn read_cursor() -> CursorReading {
    #[expect(
        deprecated,
        reason = "the only call that tells the cursor another app shows; `currentCursor` tells our own, and ScreenCaptureKit gives pictures"
    )]
    let current = NSCursor::currentSystemCursor();
    let Some(current) = current else {
        return CursorReading {
            kind: CursorKind::NoneReturned,
            shape: None,
        };
    };
    let standards = [
        (CursorKind::IBeam, NSCursor::IBeamCursor()),
        (
            CursorKind::VerticalIBeam,
            NSCursor::IBeamCursorForVerticalLayout(),
        ),
        (CursorKind::Arrow, NSCursor::arrowCursor()),
        (CursorKind::PointingHand, NSCursor::pointingHandCursor()),
        (CursorKind::Hand, NSCursor::openHandCursor()),
        (CursorKind::Hand, NSCursor::closedHandCursor()),
    ]
    .map(|(kind, cursor)| (kind, cursor_shape(&cursor)));
    let shape = cursor_shape(&current);
    CursorReading {
        kind: cursor_kind(shape, &standards),
        shape: Some(shape),
    }
}

/// The readings at the press and the release of the gesture pressed at `from`:
/// [`CursorKind::NotRead`] both when `cell` holds another gesture's (or none), the release
/// [`CursorKind::NotRead`] when not yet read.
fn cursor_of(
    cell: Option<&GestureCursor>,
    from: Option<(f64, f64)>,
) -> (CursorReading, CursorReading) {
    match cell {
        Some(cell) if Some(cell.from) == from => {
            (cell.press, cell.release.unwrap_or(CursorReading::NOT_READ))
        }
        _ => (CursorReading::NOT_READ, CursorReading::NOT_READ),
    }
}

/// The debug line of one selection read: plain words and numbers only, which the log's
/// scrubbing keeps.
fn cursor_line(press: CursorReading, release: CursorReading, gave: &str, app: &str) -> String {
    let reading = |reading: CursorReading| match reading.shape {
        Some(CursorShape { hot, size }) => format!(
            "{}, hot {} {}, size {} {}",
            reading.kind.words(),
            hot.0,
            hot.1,
            size.0,
            size.1
        ),
        None => reading.kind.words().to_string(),
    };
    format!(
        "selection read: cursor at press {}; at release {}; gave {gave} in {app}",
        reading(press),
        reading(release)
    )
}

/// How long an app may take to tell its selection ([`selection_seen`]), all questions together.
const BASELINE_BUDGET: Duration = Duration::from_millis(100);

/// An Accessibility value of another app; two are equal when [`ax::same`] says so.
#[derive(Clone)]
struct Value(Owned);

// SAFETY: an Accessibility element, marker range or range value is an immutable CF object, used
// from any thread.
unsafe impl Send for Value {}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        ax::same(&self.0, &other.0)
    }
}

/// What the focused element has selected, never the text itself. A character range means
/// nothing without its element.
#[derive(Clone, PartialEq)]
enum Signature<T> {
    Markers(T),
    Characters { element: T, range: T },
}

/// `Ok(None)`: no focused element, or it tells no selection.
type Seen<T> = Result<Option<Signature<T>>, NoAnswer>;

/// The first drag event of a gesture; its `cursor` is read only while debug logging is on.
#[derive(Clone, Copy)]
struct FirstDrag {
    at: Instant,
    cursor: CursorKind,
}

/// What an app told during a gesture, when, and where the pointer was by then.
#[derive(Clone)]
struct Answer<V> {
    value: V,
    at: Instant,
    pointer: (f64, f64),
}

/// A gesture and what the app in front answered when asked at its first drag. `from` is the press
/// point, as in [`GestureCursor`]; `pressed` tells the gesture from every other one; `pointer` is
/// the press point, then that of the last drag event; `copy` is asked only while debug logging is
/// on.
#[derive(Clone)]
struct Baseline<T = Value> {
    from: (f64, f64),
    pressed: Instant,
    drag: Option<FirstDrag>,
    pointer: (f64, f64),
    released: Option<Instant>,
    selection: Option<Answer<Seen<T>>>,
    copy: Option<Answer<bool>>,
}

/// The last gesture's. The mouse monitor starts it at each press and adds the drag events and the
/// release; the thread of [`ask_baseline`] adds the app's answers.
static BASELINE: Mutex<Option<Baseline>> = Mutex::new(None);

impl<T> Baseline<T> {
    fn at_press(from: (f64, f64), pressed: Instant) -> Self {
        Self {
            from,
            pressed,
            drag: None,
            pointer: from,
            released: None,
            selection: None,
            copy: None,
        }
    }

    /// `value`, told at `at` for the gesture pressed at `pressed`; `None` when this is another
    /// gesture.
    fn answer<V>(&self, pressed: Instant, value: V, at: Instant) -> Option<Answer<V>> {
        (self.pressed == pressed).then_some(Answer {
            value,
            at,
            pointer: self.pointer,
        })
    }

    /// The value of `answer` when it came no later than the release.
    fn in_time<'a, V>(&self, answer: &'a Option<Answer<V>>) -> Option<&'a V> {
        let answer = answer.as_ref()?;
        (answer.at <= self.released?).then_some(&answer.value)
    }
}

/// Takes a drag event at `at` of the gesture in [`BASELINE`]; its first one starts the thread that
/// asks the app in front ([`ask_baseline`]). Main thread; waits for no app. A thread that cannot
/// start leaves the gesture without an answer, which the log line tells.
fn follow_drag(trees: &SharedTrees, at: (f64, f64)) {
    let mut cell = lock(&BASELINE);
    let Some(baseline) = &mut *cell else {
        return;
    };
    baseline.pointer = at;
    if baseline.drag.is_some() {
        return;
    }
    let drag = FirstDrag {
        at: Instant::now(),
        cursor: if log::log_enabled!(log::Level::Debug) {
            read_cursor().kind
        } else {
            CursorKind::NotRead
        },
    };
    baseline.drag = Some(drag);
    let pressed = baseline.pressed;
    let trees = trees.clone();
    let _ = std::thread::Builder::new()
        .name("selection baseline".into())
        .spawn(move || {
            autoreleasepool(|_| ask_baseline(&trees, pressed, drag.at + BASELINE_BUDGET));
        });
}

/// Asks the app in front for its selection and then, while `deadline` lasts and debug logging is
/// on, for its Copy, into [`BASELINE`] while that is still the gesture pressed at `pressed`.
fn ask_baseline(trees: &Mutex<Trees>, pressed: Instant, deadline: Instant) {
    let front = other_app_in_front();
    let seen = selection_seen(front, deadline);
    let told = Instant::now();
    if let Some(baseline) = &mut *lock(&BASELINE)
        && let Some(answer) = baseline.answer(pressed, seen, told)
    {
        baseline.selection = Some(answer);
    }
    if told >= deadline || !log::log_enabled!(log::Level::Debug) {
        return;
    }
    let copy = front.and_then(|pid| known_copy_enabled(trees, pid));
    let told = Instant::now();
    if let Some(copy) = copy
        && let Some(baseline) = &mut *lock(&BASELINE)
        && let Some(answer) = baseline.answer(pressed, copy, told)
    {
        baseline.copy = Some(answer);
    }
}

fn other_app_in_front() -> Option<i32> {
    let (pid, _) = frontmost()?;
    (pid != std::process::id() as i32).then_some(pid)
}

/// What the focused element of app `pid` has selected, asked until `deadline`.
fn selection_seen(pid: Option<i32>, deadline: Instant) -> Seen<Value> {
    let ask = |element: &Owned, name| {
        let left = deadline.saturating_duration_since(Instant::now());
        ax::attribute_within(element, name, left)
    };
    let Some(app) = pid.and_then(ax::application) else {
        return Ok(None);
    };
    let focused = ask(&app, ns_string!("AXFocusedUIElement"))?;
    let Some(element) = focused.and_then(Owned::element) else {
        return Ok(None);
    };
    if let Some(range) = ask(&element, ns_string!("AXSelectedTextMarkerRange"))? {
        return Ok(Some(Signature::Markers(Value(range))));
    }
    let range = ask(&element, ns_string!("AXSelectedTextRange"))?;
    Ok(range.map(|range| Signature::Characters {
        element: Value(element),
        range: Value(range),
    }))
}

/// Whether the Copy menu item of `pid` is enabled; `None` when no read has found the item yet
/// ([`MacSelection::copy_enabled`]) or it does not answer.
fn known_copy_enabled(trees: &Mutex<Trees>, pid: i32) -> Option<bool> {
    let item = lock(trees).copy_items.get(&pid)?.0.clone();
    ax::attribute(&item, ns_string!("AXEnabled")).map(|enabled| ax::is_true(&enabled))
}

/// How the selection at the first drag of the gesture pressed at `from` compares with `after`,
/// told at its read, and the log's word for it. Asks `after` only when the one before was told in
/// time.
fn selection_compared<'a, T: PartialEq + 'a>(
    baseline: Option<&Baseline<T>>,
    from: Option<(f64, f64)>,
    after: impl FnOnce() -> &'a Seen<T>,
) -> (Compared, &'static str) {
    let (Some(baseline), Some(from)) = (baseline, from) else {
        return (Compared::Unknown, "not asked");
    };
    if baseline.from != from {
        return (Compared::Unknown, "late");
    }
    if baseline.drag.is_none() {
        return (Compared::Unknown, "not asked");
    }
    let Some(Ok(before)) = baseline.in_time(&baseline.selection) else {
        return (Compared::Unknown, "late");
    };
    match (before, after()) {
        (_, Err(NoAnswer)) => (Compared::Unknown, "not told after"),
        (None, Ok(None)) => (Compared::Unknown, "none before and after"),
        (None, _) => (Compared::Changed, "none before"),
        (_, Ok(None)) => (Compared::Unknown, "none after"),
        (Some(before), Ok(Some(after))) if before == after => (Compared::Same, "same"),
        _ => (Compared::Changed, "changed"),
    }
}

fn selection_word<T: PartialEq>(
    baseline: Option<&Baseline<T>>,
    from: Option<(f64, f64)>,
    after: &Seen<T>,
) -> &'static str {
    selection_compared(baseline, from, || after).1
}

/// [`selection_shows`] for what `read` gave after the gesture that ended at `end`, pressed with the
/// cursor `press`: a text of the element `text_from`, or the app's Copy. A read that gave nothing
/// passes. `after` asks the selection at the read.
fn read_shows<'a, T: PartialEq + 'a>(
    read: &Result<Option<Selected>>,
    text_from: TextFrom,
    baseline: Option<&Baseline<T>>,
    end: SelectionEnd,
    press: CursorKind,
    after: impl FnOnce() -> &'a Seen<T>,
) -> bool {
    let from = match read {
        Ok(Some(Selected::Text(_))) => text_from,
        Ok(Some(Selected::CanCopy(_))) => TextFrom::Focus,
        Ok(None) | Err(_) => return true,
    };
    let told = baseline
        .and_then(|baseline| baseline.selection.as_ref())
        .map(|answer| answer.pointer);
    selection_shows(
        end.kind,
        matches!(press, CursorKind::IBeam | CursorKind::VerticalIBeam),
        from,
        moved_far(told, end.at) == Some(true),
        || selection_compared(baseline, end.from, after).0,
    )
}

fn copy_word(enabled: Option<bool>) -> &'static str {
    match enabled {
        Some(true) => "on",
        Some(false) => "off",
        None => "unknown",
    }
}

/// Whether the pointer got at least [`DRAG_MIN`] from `told`, where it was at the answer, to the
/// release at `at`; `None` when either is not known.
fn moved_far(told: Option<(f64, f64)>, at: Option<(f64, f64)>) -> Option<bool> {
    let (told, at) = (told?, at?);
    Some((told.0 - at.0).hypot(told.1 - at.1) >= DRAG_MIN)
}

fn travel_word(told: Option<(f64, f64)>, at: Option<(f64, f64)>) -> &'static str {
    match moved_far(told, at) {
        Some(true) => "moved far",
        Some(false) => "moved little",
        None => "not known",
    }
}

/// The debug line that compares the app at the first drag with the app at the read (`after` and
/// `copy_after`): plain words and numbers only.
fn baseline_line<T: PartialEq>(
    baseline: Option<&Baseline<T>>,
    end: SelectionEnd,
    after: &Seen<T>,
    copy_after: Option<bool>,
) -> String {
    let word = selection_word(baseline, end.from, after);
    let own = baseline.filter(|baseline| Some(baseline.from) == end.from);
    let answer = own
        .and_then(|own| own.selection.as_ref())
        .filter(|answer| answer.value.is_ok());
    let drag = own.and_then(|own| Some((own, own.drag?)));
    let times = drag.map_or_else(String::new, |(own, drag)| {
        let asked = drag.at.duration_since(own.pressed).as_millis();
        let took = answer.map_or_else(
            || "no answer yet".to_string(),
            |answer| format!("answer took {} ms", (answer.at - drag.at).as_millis()),
        );
        format!(" (asked {asked} ms after the press, {took})")
    });
    let copy_before = own.and_then(|own| own.in_time(&own.copy)).copied();
    format!(
        "selection read: the selection before the drag and now: {word}{times}; Copy {} before and \
         {} after; cursor at the first drag {}; pointer after the answer {}",
        copy_word(copy_before),
        copy_word(copy_after),
        drag.map_or(CursorKind::NotRead, |(_, drag)| drag.cursor)
            .words(),
        travel_word(answer.map(|answer| answer.pointer), end.at),
    )
}

/// AppKit's global point (origin bottom-left of the primary screen, y up) as global top-left
/// points ([`SelectionEnd::at`]); `primary_height` is the primary screen's height in points.
fn top_left(point: NSPoint, primary_height: f64) -> (f64, f64) {
    (point.x, primary_height - point.y)
}

#[cfg(test)]
mod live;

#[cfg(test)]
mod tests {
    use super::*;
    use Editability::*;

    fn now() -> Instant {
        Instant::now()
    }

    #[test]
    fn a_kept_short_text_tells_why() {
        for (focused, inside, want) in [
            (false, None, "no focused element"),
            (false, Some((true, true)), "no focused element"),
            (true, None, "the focus's frame is not known"),
            (true, Some((true, false)), "the press is inside the focus"),
            (true, Some((false, true)), "the release is inside the focus"),
            (
                true,
                Some((true, true)),
                "the press and the release are inside the focus",
            ),
        ] {
            assert_eq!(kept_why(focused, inside), want, "{focused} {inside:?}");
        }
    }

    #[test]
    fn only_a_drag_s_short_text_with_the_focus_away_from_both_ends_is_held_back() {
        use GestureKind::{Click, Drag, Other, Unknown};
        let (short, long) = (
            "a".repeat(crate::MIN_CHARS - 1),
            "a".repeat(crate::MIN_CHARS),
        );
        let pairs = [
            None,
            Some((false, false)),
            Some((true, false)),
            Some((false, true)),
            Some((true, true)),
        ];
        for kind in [Unknown, Drag, Other, Click] {
            for (text, is_short) in [(&short, true), (&long, false), (&" a \n".into(), true)] {
                for inside in pairs {
                    let asked = Cell::new(false);
                    let held = held_back(kind, text, || {
                        asked.set(true);
                        inside
                    });
                    let case = format!("{kind:?}, {text:?}, inside {inside:?}");
                    let want = kind == Drag && is_short && inside == Some((false, false));
                    assert_eq!(held, want, "{case}");
                    assert_eq!(asked.get(), kind == Drag && is_short, "frame asked: {case}");
                }
            }
        }
    }

    fn traits<'a>(role: &'a str, subrole: Option<&'a str>, settable: Option<bool>) -> Traits<'a> {
        Traits {
            role: Some(role),
            subrole,
            value_settable: settable,
            editable_ancestor: false,
        }
    }

    #[test]
    fn a_block_kind_is_told_only_by_a_heading_a_content_list_or_the_page() {
        let told = |role: Option<&str>, subrole: Option<&str>| {
            let asked = std::cell::Cell::new(false);
            let told = block_kind(role, || {
                asked.set(true);
                subrole.map(String::from)
            });
            (told, asked.get())
        };
        assert_eq!(
            told(Some("AXHeading"), None),
            (Told::Kind(BlockKind::Heading), false)
        );
        assert_eq!(
            told(Some("AXList"), Some("AXContentList")),
            (Told::Kind(BlockKind::ListItem), true)
        );
        assert_eq!(told(Some("AXWebArea"), None), (Told::Stop, false));
        for (role, subrole, case) in [
            (
                Some("AXList"),
                Some("AXDescriptionList"),
                "a description list",
            ),
            (Some("AXList"), None, "a list that tells no subrole"),
            (Some("AXGroup"), None, "a paragraph, quote or cell"),
            (Some("AXStaticText"), None, "the text itself"),
            (Some("AXListMarker"), None, "the list marker"),
            (Some("AXHeadingX"), None, "an unknown role"),
            (None, None, "no role"),
        ] {
            assert_eq!(told(role, subrole).0, Told::Nothing, "{case}");
        }
    }

    #[test]
    fn pending_work_is_waited_out_only_up_to_the_limit() {
        let pending: &'static Pending = Box::leak(Box::new(Pending::new()));
        assert!(pending.wait(Duration::ZERO), "nothing in flight");
        let busy = pending.begin();
        let other = pending.begin();
        let started = Instant::now();
        assert!(!pending.wait(Duration::from_millis(20)), "still busy");
        assert!(started.elapsed() >= Duration::from_millis(20));
        drop(other);
        assert!(!pending.wait(Duration::ZERO), "one job left");
        let finisher = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            drop(busy);
        });
        let started = Instant::now();
        assert!(pending.wait(Duration::from_secs(5)), "done meanwhile");
        assert!(started.elapsed() < Duration::from_secs(5), "back once done");
        finisher.join().unwrap();
        assert!(pending.wait(Duration::ZERO));
    }
    #[test]
    fn text_roles_are_fields_even_when_their_value_cannot_be_set() {
        assert_eq!(
            editability(traits("AXTextField", None, Some(true))),
            Editable
        );
        assert_eq!(
            editability(traits("AXTextArea", None, Some(true))),
            Editable
        );
        assert_eq!(editability(traits("AXComboBox", None, None)), Editable);
        assert_eq!(
            editability(traits("AXTextField", Some("AXSearchField"), Some(true))),
            Editable
        );
        assert_eq!(
            editability(traits("AXTextArea", None, Some(false))),
            Editable
        );
        assert_eq!(editability(traits("AXTextArea", None, None)), Editable);
    }

    #[test]
    fn a_secure_field_is_a_field_whatever_its_role_says() {
        assert_eq!(
            editability(traits(
                "AXTextField",
                Some("AXSecureTextField"),
                Some(false)
            )),
            Editable
        );
        assert_eq!(
            editability(traits("AXGroup", Some("AXSecureTextField"), Some(false))),
            Editable
        );
    }

    #[test]
    fn web_and_static_text_is_read_only_only_when_its_value_is_known_fixed() {
        for role in ["AXStaticText", "AXWebArea", "AXGroup"] {
            assert_eq!(
                editability(traits(role, None, Some(false))),
                ReadOnly,
                "{role}"
            );
            assert_eq!(
                editability(traits(role, None, None)),
                Unknown,
                "{role}: the settable check failed"
            );
            assert_eq!(
                editability(traits(role, None, Some(true))),
                Editable,
                "{role}"
            );
        }
    }

    #[test]
    fn text_inside_an_editable_web_area_is_a_field() {
        let mut static_text = traits("AXStaticText", None, Some(false));
        static_text.editable_ancestor = true;
        assert_eq!(editability(static_text), Editable);
    }

    #[test]
    fn an_unknown_or_missing_role_is_unknown_unless_its_value_can_be_set() {
        assert_eq!(editability(traits("AXOutline", None, Some(false))), Unknown);
        assert_eq!(editability(traits("AXRow", None, None)), Unknown);
        assert_eq!(editability(Traits::default()), Unknown);
        assert_eq!(editability(traits("", None, Some(true))), Editable);
    }

    #[test]
    fn the_focus_of_an_offered_copy_is_a_field_only_when_it_edits_text() {
        let field = |empty| copy_focus(traits("AXTextArea", None, Some(true)), || empty);
        assert_eq!(field(true), Some(CopyFocus::EmptyField));
        assert_eq!(field(false), Some(CopyFocus::Field), "or unreadable");
        let mut web_text = traits("AXStaticText", None, Some(false));
        web_text.editable_ancestor = true;
        assert_eq!(copy_focus(web_text, || false), Some(CopyFocus::Field));
        assert_eq!(
            copy_focus(traits("AXTextArea", None, None), || false),
            Some(CopyFocus::Field),
            "a terminal's text area"
        );
        assert_eq!(
            copy_focus(traits("AXGroup", Some("AXUnknown"), Some(true)), || true),
            Some(CopyFocus::EmptyField),
            "a settable value edits text"
        );
        for other in [
            traits("AXGroup", Some("iOSContentGroup"), Some(false)),
            traits("AXGroup", None, None),
            traits("AXWebArea", None, Some(false)),
            traits("AXList", None, None),
            Traits::default(),
        ] {
            assert_eq!(
                copy_focus(other, || panic!("asked a non-field")),
                Some(CopyFocus::Other),
                "{other:?}"
            );
        }
    }

    #[test]
    fn a_focused_element_s_role_and_subrole_tell_its_field() {
        let secure = Some("AXSecureTextField");
        let cases = [
            (Some("AXTextField"), None, Field::SingleLine),
            (
                Some("AXTextField"),
                Some("AXSearchField"),
                Field::SingleLine,
            ),
            (Some("AXComboBox"), None, Field::SingleLine),
            (Some("AXTextArea"), None, Field::MultiLine),
            (Some("AXTextField"), secure, Field::Secure),
            (Some("AXGroup"), secure, Field::Secure),
            (None, secure, Field::Secure),
            (Some("AXWebArea"), None, Field::Other),
            (Some("AXStaticText"), Some("AXSearchField"), Field::Other),
            (Some("AXButton"), None, Field::Other),
            (None, None, Field::Other),
        ];
        for (role, subrole, want) in cases {
            assert_eq!(field_of(role, subrole), want, "{role:?} {subrole:?}");
        }
    }

    #[test]
    fn a_field_length_from_its_value_counts_utf16_units() {
        assert_eq!(utf16_len("a😀"), 3);
        assert_eq!(utf16_len(""), 0);
    }

    #[test]
    fn a_click_read_line_tells_roles_numbers_and_the_app_only() {
        let seen = ClickSeen {
            role: Some("AXTextField"),
            subrole: None,
            inside: Some((true, true)),
            range: Some((0, 23)),
            total: Some(23),
            verdict: ClickVerdict::Whole,
            text_read: true,
            app: "com.google.Chrome",
        };
        assert_eq!(
            click_line(&seen),
            "click read: focus AXTextField with no subrole, range 0 to 23 of 23, press inside \
             yes, release inside yes, gives the whole field in com.google.Chrome"
        );
        let outside = ClickSeen {
            subrole: Some("AXSearchField"),
            inside: Some((true, false)),
            range: None,
            total: None,
            verdict: ClickVerdict::Outside,
            ..seen
        };
        assert_eq!(
            click_line(&outside),
            "click read: focus AXTextField with subrole AXSearchField, range not asked, press \
             inside yes, release inside no, gives nothing, the click was outside the field in \
             com.google.Chrome"
        );
        let not_field = ClickSeen {
            role: Some("AXWebArea"),
            verdict: ClickVerdict::NotField,
            ..seen
        };
        assert_eq!(
            click_line(&not_field),
            "click read: focus AXWebArea, not a text field, in com.google.Chrome"
        );
        let secure = ClickSeen {
            verdict: ClickVerdict::Secure,
            ..seen
        };
        assert_eq!(
            click_line(&secure),
            "click read: focus AXTextField, a password field"
        );
    }

    #[test]
    fn a_focused_window_is_told_apart() {
        for window in [
            traits("AXWindow", Some("AXStandardWindow"), None),
            traits("AXWindow", None, Some(true)),
        ] {
            assert_eq!(
                copy_focus(window, || true),
                Some(CopyFocus::Window),
                "{window:?}"
            );
        }
    }

    #[test]
    fn a_focused_password_field_offers_no_copy() {
        for secure in [
            traits("AXTextField", Some("AXSecureTextField"), Some(true)),
            traits("AXGroup", Some("AXSecureTextField"), Some(false)),
        ] {
            assert_eq!(copy_focus(secure, || true), None, "{secure:?}");
        }
    }

    #[test]
    fn only_a_secure_text_field_is_never_read() {
        assert!(is_secure(Some("AXSecureTextField")));
        assert!(!is_secure(Some("AXSearchField")));
        assert!(!is_secure(Some("axsecuretextfield")), "names are exact");
        assert!(!is_secure(None));
    }

    #[test]
    fn a_point_turns_to_top_left_on_every_display() {
        let primary = 1080.0;
        let at = |x, y| top_left(NSPoint::new(x, y), primary);
        assert_eq!(at(0.0, 1080.0), (0.0, 0.0), "the primary's top-left corner");
        assert_eq!(at(1919.0, 0.0), (1919.0, 1080.0), "its bottom-right corner");
        assert_eq!(at(960.0, 540.0), (960.0, 540.0), "its middle");
        assert_eq!(at(300.0, 1500.0), (300.0, -420.0), "above: negative y");
        assert_eq!(at(-1280.0, 200.0), (-1280.0, 880.0), "left");
        assert_eq!(at(-50.0, 2000.0), (-50.0, -920.0), "above and left");
        assert_eq!(
            at(500.0, -300.0),
            (500.0, 1380.0),
            "below: past the primary's bottom"
        );
    }

    #[test]
    fn only_the_known_chromium_browsers_get_the_enhanced_flag() {
        for bundle in CHROMIUM_BROWSERS {
            assert_eq!(TreeFlag::of(Some(bundle)), TreeFlag::Enhanced, "{bundle}");
        }
        for bundle in [
            "com.google.Chrome.helper",
            "com.google.Chrome.helper.renderer",
            "com.google.chrome",
            "com.google.Chrome ",
            "com.google",
            "org.chromium",
            "com.microsoft.edgemac.helper",
            "com.brave",
            "company.thebrowser",
            "",
            "com.microsoft.VSCode",
            "com.tinyspeck.slackmacgap",
            "com.hnc.Discord",
            "notion.id",
            "com.apple.Safari",
            "org.mozilla.firefox",
        ] {
            assert_eq!(TreeFlag::of(Some(bundle)), TreeFlag::Manual, "{bundle:?}");
        }
        assert_eq!(TreeFlag::of(None), TreeFlag::Manual);
    }

    #[test]
    fn each_app_is_asked_once_and_only_while_a_watch_is_alive() {
        let mut trees = Trees::default();
        assert!(!trees.ask(10, now()), "no watch");
        trees.start();
        assert!(trees.ask(10, now()));
        assert!(!trees.ask(10, now()), "asked once, whatever its flag");
        assert!(trees.ask(11, now()));
        assert!(trees.stop().is_empty(), "nothing was switched");
        assert!(!trees.ask(12, now()), "the watch stopped");
        trees.start();
        assert!(trees.ask(10, now()), "a new watch asks again");
    }

    #[test]
    fn a_flag_already_on_is_never_recorded_nor_switched_off() {
        let mut trees = Trees::default();
        trees.start();
        assert!(trees.ask(10, now()));
        assert!(trees.ask(11, now()));
        assert!(trees.switched_on(11, TreeFlag::Enhanced));
        assert_eq!(trees.stop(), vec![(11, TreeFlag::Enhanced)]);
    }

    #[test]
    fn the_last_watch_to_stop_switches_every_recorded_flag_off_once() {
        let mut trees = Trees::default();
        trees.start();
        trees.start();
        assert!(trees.ask(1, now()) && trees.switched_on(1, TreeFlag::Manual));
        assert!(trees.ask(2, now()) && trees.switched_on(2, TreeFlag::Enhanced));
        assert!(trees.stop().is_empty(), "one watch is still alive");
        assert!(!trees.ask(1, now()), "still asked");
        assert_eq!(
            trees.stop(),
            vec![(1, TreeFlag::Manual), (2, TreeFlag::Enhanced)]
        );
        assert!(trees.stop().is_empty(), "restored once");
        assert_eq!(trees.holders, 0, "an extra stop does not underflow");
    }

    #[test]
    fn a_flag_switched_on_after_the_last_watch_stopped_is_not_kept() {
        let mut trees = Trees::default();
        trees.start();
        assert!(trees.ask(7, now()));
        assert!(trees.stop().is_empty());
        assert!(
            !trees.switched_on(7, TreeFlag::Enhanced),
            "the caller switches it off"
        );
        trees.start();
        assert!(trees.stop().is_empty());
    }

    #[test]
    fn a_watch_started_before_the_flags_are_off_asks_those_apps_only_once_they_are() {
        let mut trees = Trees::default();
        trees.start();
        assert!(trees.ask(1, now()) && trees.switched_on(1, TreeFlag::Manual));
        assert!(trees.ask(2, now()) && trees.switched_on(2, TreeFlag::Enhanced));
        let off = trees.stop();
        assert_eq!(off, vec![(1, TreeFlag::Manual), (2, TreeFlag::Enhanced)]);
        trees.start();
        assert!(!trees.ask(1, now()), "still being switched off");
        assert!(!trees.ask(2, now()));
        assert!(trees.ask(3, now()), "another app is asked at once");
        trees.switched_off(1, TreeFlag::Manual);
        assert!(trees.ask(1, now()), "off now: asked again");
        assert!(!trees.ask(1, now()), "once");
        assert!(!trees.ask(2, now()), "still being switched off");
        assert!(trees.switched_on(1, TreeFlag::Manual));
        trees.switched_off(2, TreeFlag::Enhanced);
        assert!(trees.ask(2, now()));
        assert_eq!(
            trees.stop(),
            vec![(1, TreeFlag::Manual)],
            "only what this watch switched on"
        );
        trees.switched_off(1, TreeFlag::Manual);
        assert!(trees.stopping.is_empty());
    }

    #[test]
    fn two_holders_count_together_and_the_last_switches_off_what_either_switched_on() {
        let mut trees = Trees::default();
        trees.start();
        assert!(trees.ask(1, now()) && trees.switched_on(1, TreeFlag::Enhanced));
        trees.start();
        assert!(!trees.ask(1, now()), "asked once over both");
        assert!(trees.ask(2, now()) && trees.switched_on(2, TreeFlag::Manual));
        assert!(trees.stop().is_empty(), "one holder is still alive");
        assert!(!trees.ask(1, now()), "still asked");
        assert!(trees.ask(3, now()), "the one left still asks");
        assert_eq!(
            trees.stop(),
            vec![(1, TreeFlag::Enhanced), (2, TreeFlag::Manual)],
            "the last switches off what either switched on"
        );
        assert!(trees.stop().is_empty(), "once");
        assert!(!trees.ask(4, now()), "no holder");
    }

    #[test]
    fn a_flag_found_on_under_a_hold_stays_on_after_a_watch_joins_and_both_stop() {
        let mut trees = Trees::default();
        trees.start();
        assert!(trees.ask(10, now()));
        trees.not_switched(10);
        trees.start();
        assert!(!trees.ask(10, now()), "the watch does not ask it again");
        assert!(trees.ask(11, now()) && trees.switched_on(11, TreeFlag::Enhanced));
        assert!(trees.stop().is_empty());
        assert_eq!(trees.stop(), vec![(11, TreeFlag::Enhanced)]);
    }

    #[test]
    fn a_hold_started_before_a_watchs_flags_are_off_asks_those_apps_only_once_they_are() {
        let mut trees = Trees::default();
        trees.start();
        assert!(trees.ask(1, now()) && trees.switched_on(1, TreeFlag::Enhanced));
        assert_eq!(trees.stop(), vec![(1, TreeFlag::Enhanced)]);
        trees.start();
        assert!(!trees.ask(1, now()), "still being switched off");
        trees.switched_off(1, TreeFlag::Enhanced);
        assert!(trees.ask(1, now()) && trees.switched_on(1, TreeFlag::Enhanced));
        trees.start();
        assert!(
            trees.stop().is_empty(),
            "a watch joined and left; the hold remains"
        );
        assert_eq!(trees.stop(), vec![(1, TreeFlag::Enhanced)]);
    }

    #[test]
    fn every_source_shares_the_process_trees() {
        assert!(Arc::ptr_eq(
            &MacSelection::default().0,
            &MacSelection::default().0
        ));
    }

    fn watched() -> Mutex<Trees> {
        let trees = Mutex::new(Trees::default());
        lock(&trees).start();
        trees
    }

    fn untold() -> bool {
        panic!("not asked for its focus")
    }

    #[test]
    fn a_chromium_browser_in_front_is_warmed_once_without_asking_its_focus() {
        let trees = watched();
        let at = now();
        assert!(to_warm(&trees, 1, TreeFlag::Enhanced, untold, at));
        assert_eq!(
            lock(&trees).since(1),
            Some(at),
            "being switched on from then"
        );
        assert!(
            !to_warm(&trees, 1, TreeFlag::Enhanced, untold, now()),
            "once"
        );
        assert_eq!(
            lock(&trees).since(1),
            Some(at),
            "a second activation keeps the time"
        );
    }

    #[test]
    fn another_app_is_warmed_only_while_it_tells_no_focused_element() {
        let trees = watched();
        assert!(
            !to_warm(&trees, 2, TreeFlag::Manual, || true, now()),
            "focused"
        );
        assert_eq!(lock(&trees).since(2), None);
        assert!(
            lock(&trees).can_ask(2),
            "asked again at its next activation"
        );
        assert!(
            to_warm(&trees, 2, TreeFlag::Manual, || false, now()),
            "no focus now"
        );
        assert!(lock(&trees).since(2).is_some());
        assert!(
            !to_warm(&trees, 2, TreeFlag::Manual, untold, now()),
            "no check once asked"
        );
        assert!(!lock(&trees).ask(2, now()), "nor at a read");
    }

    #[test]
    fn a_flag_found_on_or_refused_is_not_being_switched_on() {
        let trees = watched();
        assert!(to_warm(&trees, 3, TreeFlag::Manual, || false, now()));
        lock(&trees).not_switched(3);
        assert_eq!(lock(&trees).since(3), None);
        assert!(!lock(&trees).can_ask(3), "still asked once");
        assert_eq!(lock(&trees).since(4), None, "never asked");
    }

    #[test]
    fn no_app_is_warmed_without_a_live_watch() {
        let trees = Mutex::new(Trees::default());
        assert!(
            !to_warm(&trees, 1, TreeFlag::Enhanced, untold, now()),
            "none yet"
        );
        lock(&trees).start();
        assert!(to_warm(&trees, 1, TreeFlag::Enhanced, untold, now()));
        assert!(lock(&trees).switched_on(1, TreeFlag::Enhanced));
        assert_eq!(lock(&trees).stop(), vec![(1, TreeFlag::Enhanced)]);
        assert_eq!(lock(&trees).since(1), None, "forgotten with the watch");
        assert!(
            !to_warm(&trees, 1, TreeFlag::Enhanced, untold, now()),
            "stopped"
        );
        assert!(
            !to_warm(&trees, 5, TreeFlag::Manual, untold, now()),
            "stopped"
        );
        assert_eq!(lock(&trees).since(5), None);
    }

    /// An app's tree flag for `set_on` and `set_off`: `answers` false makes every read and set
    /// time out (`None` / refused); `takes` whether a set it answers changes the flag.
    struct FakeApp {
        on: Cell<bool>,
        answers: Cell<bool>,
        takes: bool,
        sets: Cell<usize>,
    }

    impl FakeApp {
        fn new(on: bool, answers: bool, takes: bool) -> Self {
            Self {
                on: Cell::new(on),
                answers: Cell::new(answers),
                takes,
                sets: Cell::new(0),
            }
        }

        fn read(&self) -> Option<bool> {
            self.answers.get().then(|| self.on.get())
        }

        fn set(&self, on: bool) -> bool {
            self.sets.set(self.sets.get() + 1);
            if !self.answers.get() || !self.takes {
                return false;
            }
            self.on.set(on);
            true
        }

        fn set_on(&self, trees: &Mutex<Trees>, pid: i32) -> Taken {
            set_on(
                trees,
                pid,
                TreeFlag::Manual,
                || self.read(),
                |on| self.set(on),
            )
        }
    }

    #[test]
    fn a_flag_set_on_is_ours_and_switched_off_at_the_end() {
        let trees = watched();
        let app = FakeApp::new(false, true, true);
        assert_eq!(app.set_on(&trees, 1), Taken::Yes);
        assert_eq!(app.sets.get(), 1);
        assert!(app.on.get());
        assert_eq!(lock(&trees).stop(), vec![(1, TreeFlag::Manual)]);
    }

    #[test]
    fn a_set_and_a_check_that_time_out_on_a_flag_seen_off_are_switched_off_at_the_end() {
        let trees = watched();
        let app = FakeApp::new(false, true, true);
        let read = || {
            let told = app.read();
            app.answers.set(false);
            told
        };
        let taken = set_on(&trees, 2, TreeFlag::Enhanced, read, |on| app.set(on));
        assert_eq!(taken, Taken::Unsure);
        assert_eq!(lock(&trees).stop(), vec![(2, TreeFlag::Enhanced)]);
    }

    #[test]
    fn a_flag_on_before_us_is_never_set_nor_recorded() {
        let trees = watched();
        let app = FakeApp::new(true, true, true);
        assert_eq!(app.set_on(&trees, 3), Taken::No);
        assert_eq!(app.sets.get(), 0, "not set");
        assert!(lock(&trees).stop().is_empty(), "nothing to switch off");
        assert!(app.on.get(), "left on");
    }

    #[test]
    fn a_set_answered_with_an_error_counts_by_the_flag_read_after_it() {
        let trees = watched();
        let refuses = FakeApp::new(false, true, false);
        assert_eq!(refuses.set_on(&trees, 4), Taken::No, "refused, reads off");
        let chrome = FakeApp::new(false, true, false);
        let set = |on: bool| {
            chrome.on.set(on);
            false
        };
        let taken = set_on(&trees, 5, TreeFlag::Enhanced, || chrome.read(), set);
        assert_eq!(taken, Taken::Yes, "\"not implemented\", yet on");
        assert_eq!(lock(&trees).stop(), vec![(5, TreeFlag::Enhanced)]);
    }

    #[test]
    fn a_flag_not_seen_off_before_a_set_that_times_out_is_not_recorded() {
        let trees = watched();
        let app = FakeApp::new(false, false, true);
        assert_eq!(app.set_on(&trees, 6), Taken::Untold);
        assert_eq!(app.sets.get(), 0, "not set, so no late set can leave it on");
        assert!(lock(&trees).stop().is_empty());
    }

    #[test]
    fn a_flag_not_told_before_is_not_set_even_when_the_app_would_take_it() {
        let trees = watched();
        let app = FakeApp::new(true, true, true);
        let taken = set_on(&trees, 8, TreeFlag::Manual, || None, |on| app.set(on));
        assert_eq!(taken, Taken::Untold);
        assert_eq!(app.sets.get(), 0, "not set");
        assert!(lock(&trees).stop().is_empty(), "never switched off by us");
        assert!(app.on.get(), "another tool's flag stays on");
    }

    /// Asks `app` (pid 9) as an ask point does: `None` when `trees` does not let it be asked.
    fn ask_point(trees: &Mutex<Trees>, app: &FakeApp, reads: &Cell<usize>) -> Option<Taken> {
        if !lock(trees).ask(9, now()) {
            return None;
        }
        let read = || {
            reads.set(reads.get() + 1);
            app.read()
        };
        Some(set_on(trees, 9, TreeFlag::Manual, read, |on| app.set(on)))
    }

    #[test]
    fn an_app_busy_at_the_first_ask_is_asked_again_and_set_later() {
        let trees = watched();
        let app = FakeApp::new(false, false, true);
        let reads = Cell::new(0);
        assert_eq!(ask_point(&trees, &app, &reads), Some(Taken::Untold));
        assert_eq!(lock(&trees).since(9), None, "not being switched on");
        assert!(lock(&trees).can_ask(9), "asked again at the next ask point");
        app.answers.set(true);
        assert_eq!(ask_point(&trees, &app, &reads), Some(Taken::Yes));
        assert!(app.on.get());
        assert_eq!(
            ask_point(&trees, &app, &reads),
            None,
            "set: not asked again"
        );
        assert_eq!(lock(&trees).stop(), vec![(9, TreeFlag::Manual)]);
    }

    #[test]
    fn an_app_that_never_tells_is_read_once_per_ask_and_never_set() {
        let trees = watched();
        let app = FakeApp::new(false, false, true);
        let reads = Cell::new(0);
        for ask in 1..=3 {
            assert_eq!(ask_point(&trees, &app, &reads), Some(Taken::Untold));
            assert_eq!(reads.get(), ask, "one read per ask");
        }
        assert_eq!(app.sets.get(), 0, "never set");
        assert!(lock(&trees).stop().is_empty(), "never recorded");
    }

    #[test]
    fn an_app_with_the_flag_on_is_not_asked_again() {
        let trees = watched();
        let app = FakeApp::new(true, true, true);
        let reads = Cell::new(0);
        assert_eq!(ask_point(&trees, &app, &reads), Some(Taken::No));
        lock(&trees).not_switched(9);
        assert_eq!(ask_point(&trees, &app, &reads), None);
        assert_eq!(reads.get(), 1);
        assert_eq!(app.sets.get(), 0);
    }

    #[test]
    fn an_app_that_refuses_the_set_is_not_asked_again() {
        let trees = watched();
        let app = FakeApp::new(false, true, false);
        let reads = Cell::new(0);
        assert_eq!(ask_point(&trees, &app, &reads), Some(Taken::No));
        lock(&trees).not_switched(9);
        assert_eq!(ask_point(&trees, &app, &reads), None);
        assert_eq!(app.sets.get(), 1, "set once");
        assert!(lock(&trees).stop().is_empty());
    }

    #[test]
    fn a_flag_set_on_after_the_last_holder_stopped_is_set_off_at_once() {
        let trees = watched();
        let app = FakeApp::new(false, true, true);
        let set = |on: bool| {
            if on {
                lock(&trees).stop();
            }
            app.set(on)
        };
        assert_eq!(
            set_on(&trees, 7, TreeFlag::Manual, || app.read(), set),
            Taken::No
        );
        assert!(!app.on.get(), "off again");
    }

    #[test]
    fn a_switch_off_the_app_takes_or_reads_off_is_not_retried() {
        let app = FakeApp::new(true, true, true);
        assert!(set_off(
            || app.read(),
            |on| app.set(on),
            || panic!("retried")
        ));
        assert!(!app.on.get());
        let refuses = FakeApp::new(false, true, false);
        assert!(set_off(
            || refuses.read(),
            |on| refuses.set(on),
            || panic!("retried")
        ));
    }

    #[test]
    fn a_switch_off_that_times_out_once_is_retried_after_the_wait() {
        let app = FakeApp::new(true, false, true);
        let waited = Cell::new(0);
        let wait = || {
            waited.set(waited.get() + 1);
            app.answers.set(true);
        };
        assert!(set_off(|| app.read(), |on| app.set(on), wait));
        assert_eq!((waited.get(), app.sets.get()), (1, 2));
        assert!(!app.on.get());
    }

    #[test]
    fn a_switch_off_that_times_out_twice_tells_it_failed() {
        let app = FakeApp::new(true, false, true);
        let waited = Cell::new(0);
        let wait = || waited.set(waited.get() + 1);
        assert!(!set_off(|| app.read(), |on| app.set(on), wait));
        assert_eq!((waited.get(), app.sets.get()), (1, 2), "tried twice");
    }

    #[test]
    fn only_a_non_empty_range_inside_the_text_is_read() {
        assert_eq!(readable_range((0, 5), Some(10)), Some((0, 5)), "inside");
        assert_eq!(readable_range((3, 7), Some(10)), Some((3, 7)), "to the end");
        assert_eq!(readable_range((3, 0), Some(10)), None, "a caret");
        assert_eq!(readable_range((0, 0), None), None, "a caret, no total");
        assert_eq!(readable_range((2, -1), Some(10)), None, "a negative length");
        assert_eq!(readable_range((-1, 4), Some(10)), None, "before the text");
        assert_eq!(readable_range((isize::MAX, 0), Some(10)), None);
        assert_eq!(readable_range((isize::MAX, 3), Some(10)), None, "not found");
        assert_eq!(
            readable_range((8, 5), Some(10)),
            Some((8, 2)),
            "cut at the end"
        );
        assert_eq!(
            readable_range((10, 1), Some(10)),
            None,
            "right past the end"
        );
        assert_eq!(readable_range((12, 3), Some(10)), None, "beyond the text");
        assert_eq!(readable_range((0, 3), Some(0)), None, "no text at all");
        assert_eq!(readable_range((0, 3), Some(-5)), None, "a nonsense total");
        assert_eq!(
            readable_range((4, 6), None),
            Some((4, 6)),
            "asked as it is when the total is not told"
        );
    }

    #[test]
    fn only_an_ask_that_ran_out_its_timeout_is_asked_again() {
        let timeout = Duration::from_secs_f32(ax::TIMEOUT);
        assert!(
            !timed_out(Duration::ZERO),
            "refused at once: not web content"
        );
        assert!(!timed_out(timeout / 2));
        assert!(!timed_out(timeout - Duration::from_millis(1)));
        assert!(timed_out(timeout), "exactly the timeout");
        assert!(timed_out(timeout * 2), "both questions of the pair");
    }

    #[test]
    fn a_web_read_left_as_read_tells_why_and_only_then() {
        let fixed = || Ok::<_, Kept>("fixed".to_owned());
        let all = Reach::All(None);
        for (case, repair, reach, late, expected) in [
            (
                "repaired whole",
                fixed(),
                &all,
                false,
                (Some("fixed"), None),
            ),
            (
                "repaired whole, late at the end",
                fixed(),
                &all,
                true,
                (Some("fixed"), None),
            ),
            (
                "repaired in part, out of time",
                fixed(),
                &Reach::Part,
                true,
                (Some("fixed"), Some(Left::Deadline)),
            ),
            (
                "repaired in part, browser silent",
                fixed(),
                &Reach::Part,
                false,
                (Some("fixed"), Some(Left::Stalled)),
            ),
            (
                "nothing to repair",
                Err(Kept::Unchanged),
                &all,
                false,
                (None, None),
            ),
            (
                "no block walked in time",
                Err(Kept::Unchanged),
                &Reach::Part,
                true,
                (None, Some(Left::Deadline)),
            ),
            (
                "no block from a silent browser",
                Err(Kept::Unchanged),
                &Reach::Part,
                false,
                (None, Some(Left::Stalled)),
            ),
            (
                "blocks of another text",
                Err(Kept::Mismatch),
                &all,
                false,
                (None, Some(Left::Mismatch)),
            ),
            (
                "another text, out of time",
                Err(Kept::Mismatch),
                &Reach::Part,
                true,
                (None, Some(Left::Mismatch)),
            ),
        ] {
            let (read, left) = told(repair, reach, late);
            assert_eq!((read.as_deref(), left), expected, "{case}");
        }
    }

    #[test]
    fn the_marker_ask_is_repeated_once_and_only_inside_the_deadline() {
        let timeout = Duration::from_secs_f32(ax::TIMEOUT);
        let start = now();
        let run = |answers: &[(Duration, Option<&str>)], deadline: Duration| {
            let clock = std::cell::Cell::new(start);
            let asks = std::cell::Cell::new(0);
            let got = asked_again_if_timed_out(
                || {
                    let (took, answer) = answers[asks.get()];
                    asks.set(asks.get() + 1);
                    clock.set(clock.get() + took);
                    answer.filter(|answer| !answer.is_empty()).map(String::from)
                },
                || clock.get(),
                start + deadline,
            );
            (got, asks.get())
        };
        let budget = Duration::from_millis(500);
        let fast = Duration::from_millis(1);
        type Answers<'a> = &'a [(Duration, Option<&'a str>)];
        type Outcome<'a> = (Option<&'a str>, usize);
        let cases: [(Answers, Duration, Outcome, &str); 9] = [
            (&[(fast, None)], budget, (None, 1), "a quick refusal"),
            (
                &[(fast, Some(""))],
                budget,
                (None, 1),
                "a quick empty answer",
            ),
            (
                &[(timeout, None), (fast, Some("b"))],
                budget,
                (Some("b"), 2),
                "a full timeout, then an answer",
            ),
            (
                &[(timeout, None), (timeout, None)],
                budget,
                (None, 2),
                "two timeouts: no third ask",
            ),
            (
                &[(timeout, Some("a"))],
                budget,
                (Some("a"), 1),
                "a slow answer is kept",
            ),
            (
                &[(fast, Some("a"))],
                budget,
                (Some("a"), 1),
                "a quick answer",
            ),
            (
                &[(timeout, None), (fast, Some("b"))],
                timeout * 2,
                (Some("b"), 2),
                "the second timeout ends exactly at the deadline",
            ),
            (
                &[(timeout, None)],
                timeout * 2 - fast,
                (None, 1),
                "the second timeout would end just past the deadline",
            ),
            (
                &[(timeout * 3, None)],
                budget,
                (None, 1),
                "the deadline already used up",
            ),
        ];
        for (answers, deadline, (text, asks), case) in cases {
            let (got, asked) = run(answers, deadline);
            assert_eq!((got.as_deref(), asked), (text, asks), "{case}");
        }
    }

    #[test]
    fn a_role_chain_is_written_for_the_log_with_its_subroles() {
        let chain = |list: &[(&str, Option<&str>)]| {
            list.iter()
                .map(|(role, subrole)| (role.to_string(), subrole.map(ToString::to_string)))
                .collect::<Vec<_>>()
        };
        let cases: [(Option<Vec<_>>, &str); 4] = [
            (
                Some(chain(&[
                    ("AXStaticText", None),
                    ("AXButton", None),
                    ("AXGroup", None),
                    ("AXWebArea", None),
                    ("AXWindow", Some("AXStandardWindow")),
                ])),
                "[AXStaticText > AXButton > AXGroup > AXWebArea > AXWindow/AXStandardWindow]",
            ),
            (
                Some(chain(&[
                    ("AXButton", Some("AXCloseButton")),
                    ("AXWindow", None),
                ])),
                "[AXButton/AXCloseButton > AXWindow]",
            ),
            (Some(Vec::new()), "[]"),
            (None, "[none]"),
        ];
        for (given, text) in cases {
            assert_eq!(chain_text(given.as_deref()), text);
        }
    }

    #[test]
    fn a_press_on_a_control_or_inside_one_is_told_from_one_on_text() {
        let roles = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
        for control in [
            &[
                "AXValueIndicator",
                "AXScrollBar",
                "AXScrollArea",
                "AXWindow",
            ][..],
            &["AXScrollBar", "AXWindow"],
            &["AXSplitter", "AXSplitGroup", "AXWindow"],
            &["AXButton", "AXWindow"],
            &["AXStaticText", "AXGroup", "AXToolbar", "AXWindow"],
            &[
                "AXTextField",
                "AXCell",
                "AXRow",
                "AXOutline",
                "AXScrollArea",
                "AXWindow",
            ],
            &["AXImage", "AXGroup", "AXList", "AXScrollArea", "AXWindow"],
            &["AXStaticText", "AXBrowser", "AXWindow"],
        ] {
            assert!(on_control(&roles(control)), "{control:?}");
        }
        for text in [
            &["AXList", "AXWindow"][..],
            &["AXWindow"],
            &["AXStaticText", "AXGroup", "AXGroup", "AXGroup", "AXWindow"],
            &["AXGroup", "AXTabGroup", "AXWindow"],
            &["AXStaticText", "AXButton", "AXWindow"],
            &[],
        ] {
            assert!(!on_control(&roles(text)), "{text:?}");
        }
    }

    /// `control_sign` for a press on plain groups and a release on one.
    fn sign_on_groups(cursor: CursorKind, focus: Option<&str>) -> Option<&'static str> {
        let groups = ["AXGroup", "AXGroup", "AXWebArea", "AXWindow"].map(String::from);
        control_sign(cursor, &groups, Some("AXGroup"), focus)
    }

    #[test]
    fn a_drag_of_a_pages_slider_shows_by_the_pointing_hand_or_the_focus() {
        let hand = Some("pressed with a pointing hand");
        let dragged = Some("the focus is a dragged control");
        assert_eq!(
            sign_on_groups(CursorKind::PointingHand, Some("AXSlider")),
            hand,
            "a video's seek bar in Chrome"
        );
        for focus in [Some("AXWebArea"), Some("AXTextArea"), None] {
            assert_eq!(sign_on_groups(CursorKind::PointingHand, focus), hand);
        }
        for role in [
            "AXSlider",
            "AXScrollBar",
            "AXSplitter",
            "AXValueIndicator",
            "AXIncrementor",
        ] {
            for cursor in [CursorKind::Arrow, CursorKind::NotRead] {
                assert_eq!(sign_on_groups(cursor, Some(role)), dragged, "{role}");
            }
        }
    }

    #[test]
    fn a_selection_drag_in_google_docs_keeps_the_apps_copy() {
        let outside = || Some((false, false));
        assert!(held_back(GestureKind::Drag, "a", outside));
        for cursor in [CursorKind::Arrow, CursorKind::IBeam] {
            assert_eq!(sign_on_groups(cursor, Some("AXTextArea")), None);
        }
    }

    #[test]
    fn a_gesture_on_plain_groups_with_no_sign_keeps_the_apps_copy() {
        for cursor in [
            CursorKind::IBeam,
            CursorKind::VerticalIBeam,
            CursorKind::Arrow,
            CursorKind::Other,
            CursorKind::NoneReturned,
            CursorKind::NotRead,
        ] {
            for focus in [
                Some("AXTextArea"),
                Some("AXWebArea"),
                Some("AXGroup"),
                Some("AXWindow"),
                Some("AXButton"),
                Some("AXCheckBox"),
                None,
            ] {
                assert_eq!(sign_on_groups(cursor, focus), None, "{cursor:?} {focus:?}");
            }
        }
        assert_eq!(control_sign(CursorKind::NotRead, &[], None, None), None);
    }

    #[test]
    fn a_control_under_the_press_or_a_splitter_under_the_release_is_a_sign() {
        let sign = |pressed: &str, released| {
            control_sign(
                CursorKind::Arrow,
                &[pressed.to_string()],
                Some(released),
                None,
            )
        };
        assert_eq!(sign("AXSlider", "AXGroup"), Some("pressed on a control"));
        assert_eq!(
            sign("AXGroup", "AXSplitter"),
            Some("released on a splitter")
        );
        assert_eq!(sign("AXGroup", "AXSlider"), None);
    }

    const OWN_PID: i64 = 500;

    fn window_entry(number: i64) -> WindowEntry {
        WindowEntry {
            layer: Some(0),
            owner_pid: Some(OWN_PID + 1),
            number: Some(number),
            bounds: Some(ScreenRect {
                x: -10.0,
                y: 20.0,
                width: 300.0,
                height: 200.0,
            }),
        }
    }

    fn app_window_ids(entries: &[WindowEntry]) -> Vec<u32> {
        app_windows(entries, OWN_PID)
            .into_iter()
            .map(|window| window.id)
            .collect()
    }

    #[test]
    fn other_apps_windows_keep_their_order_and_frame_and_toolcrabs_own_are_left_out() {
        assert_eq!(app_windows(&[], OWN_PID), []);
        let own = WindowEntry {
            owner_pid: Some(OWN_PID),
            ..window_entry(1)
        };
        assert_eq!(app_windows(&[own], OWN_PID), [], "only our own");
        let below = WindowEntry {
            owner_pid: Some(OWN_PID - 1),
            ..window_entry(7)
        };
        let windows = app_windows(&[window_entry(9), own, below], OWN_PID);
        assert_eq!(
            windows.iter().map(|window| window.id).collect::<Vec<_>>(),
            [9, 7],
            "front to back, as listed"
        );
        assert_eq!(Some(windows[0].frame), window_entry(9).bounds);
        assert!(!windows[0].full_screen);
    }

    #[test]
    fn only_the_normal_window_level_counts() {
        for layer in [Some(-1), Some(1), Some(25), None] {
            let entry = WindowEntry {
                layer,
                ..window_entry(1)
            };
            assert!(app_window_ids(&[entry]).is_empty(), "{layer:?}");
        }
    }

    #[test]
    fn an_entry_without_a_part_or_with_an_impossible_number_is_left_out_alone() {
        let whole = window_entry(3);
        for broken in [
            WindowEntry {
                owner_pid: None,
                ..whole
            },
            WindowEntry {
                number: None,
                ..whole
            },
            WindowEntry {
                bounds: None,
                ..whole
            },
            window_entry(-1),
            window_entry(i64::from(u32::MAX) + 1),
        ] {
            assert_eq!(app_window_ids(&[broken, whole]), [3], "{broken:?}");
        }
        assert_eq!(
            app_window_ids(&[window_entry(0), window_entry(i64::from(u32::MAX))]),
            [0, u32::MAX]
        );
    }

    #[test]
    fn a_window_list_is_read_part_by_part_from_its_dictionaries() {
        use objc2_foundation::{NSArray, NSDictionary, NSNumber};

        let key = |key: ax::CFTypeRef| {
            // SAFETY: a CoreGraphics key is a constant CFString, which is an NSString.
            unsafe { &*key.cast::<NSString>() }
        };
        // SAFETY: reads constants.
        let (layer, owner_pid, number, bounds) = unsafe {
            (
                key(kCGWindowLayer),
                key(kCGWindowOwnerPID),
                key(kCGWindowNumber),
                key(kCGWindowBounds),
            )
        };
        let integer = NSNumber::new_i64;
        let rect = NSDictionary::<NSString, AnyObject>::from_slices(
            &[
                ns_string!("X"),
                ns_string!("Y"),
                ns_string!("Width"),
                ns_string!("Height"),
            ],
            &[&integer(-10), &integer(20), &integer(300), &integer(200)],
        );
        let whole = NSDictionary::<NSString, AnyObject>::from_slices(
            &[layer, owner_pid, number, bounds],
            &[&integer(3), &integer(42), &integer(7), &rect],
        );
        let odd = NSDictionary::<NSString, AnyObject>::from_slices(
            &[layer, number],
            &[ns_string!("3"), &integer(8)],
        );
        let list = NSArray::from_retained_slice(&[whole, odd]);
        let list = Owned::new(Retained::into_raw(list).cast_const().cast()).expect("a list");
        // SAFETY: an NSArray of NSDictionaries is a CFArray of CFDictionaries.
        let entries = unsafe { window_entries(&list) };
        assert_eq!(
            entries,
            [
                WindowEntry {
                    layer: Some(3),
                    owner_pid: Some(42),
                    ..window_entry(7)
                },
                WindowEntry {
                    layer: None,
                    owner_pid: None,
                    number: Some(8),
                    bounds: None,
                },
            ]
        );
    }

    #[test]
    fn only_the_c_key_is_the_copy_key() {
        assert!(is_copy_key("C"));
        assert!(is_copy_key("c"));
        for other in ["", "V", "X", "CC", " C", "С", "⌘C"] {
            assert!(!is_copy_key(other), "{other:?}");
        }
    }

    #[test]
    fn a_menu_cache_is_forgotten_with_the_last_watch() {
        let mut trees = Trees::default();
        trees.start();
        let system = ax::system_wide().expect("the system-wide element");
        trees.copy_items.insert(5, MenuItem(system));
        trees.start();
        assert!(trees.stop().is_empty());
        assert!(trees.copy_items.contains_key(&5), "a watch is still alive");
        trees.stop();
        assert!(trees.copy_items.is_empty());
    }

    #[test]
    fn nothing_is_read_from_a_null_element_chain() {
        let system = ax::system_wide().expect("the system-wide element");
        assert!(matches!(
            selection_in(&system, MAX_PARENTS, Instant::now() + READ_BUDGET),
            Found::Nothing
        ));
        assert!(matches!(
            selection_in(&system, MAX_PARENTS, Instant::now()),
            Found::Nothing
        ));
    }

    fn shape(hot: (f64, f64), size: (f64, f64)) -> CursorShape {
        CursorShape { hot, size }
    }

    /// The standard cursors as a macOS 27 probe measured them.
    fn probed_standards() -> [(CursorKind, CursorShape); 6] {
        [
            (CursorKind::IBeam, shape((12.0, 11.0), (23.0, 22.0))),
            (CursorKind::VerticalIBeam, shape((11.0, 10.0), (22.0, 21.0))),
            (CursorKind::Arrow, shape((5.0, 5.0), (28.0, 40.0))),
            (CursorKind::PointingHand, shape((12.0, 8.0), (32.0, 32.0))),
            (CursorKind::Hand, shape((15.0, 16.0), (32.0, 32.0))),
            (CursorKind::Hand, shape((15.0, 16.0), (32.0, 32.0))),
        ]
    }

    #[test]
    fn a_cursor_is_told_by_its_hot_spot_and_size_within_half_a_point() {
        let standards = probed_standards();
        for (kind, standard) in standards {
            assert_eq!(cursor_kind(standard, &standards), kind);
        }
        assert_eq!(
            cursor_kind(shape((12.5, 10.5), (22.5, 22.5)), &standards),
            CursorKind::IBeam
        );
        assert_eq!(
            cursor_kind(shape((12.6, 11.0), (23.0, 22.0)), &standards),
            CursorKind::Other,
            "a hot spot off by more than half a point"
        );
        assert_eq!(
            cursor_kind(shape((12.0, 11.0), (46.0, 44.0)), &standards),
            CursorKind::Other,
            "the same hot spot at another size"
        );
        assert_eq!(
            cursor_kind(shape((3.0, 3.0), (16.0, 16.0)), &standards),
            CursorKind::Other
        );
        assert_eq!(
            cursor_kind(shape((12.0, 11.0), (23.0, 22.0)), &[]),
            CursorKind::Other
        );
    }

    #[test]
    fn a_gesture_gets_only_the_cursor_read_at_its_own_press() {
        let ibeam = CursorReading {
            kind: CursorKind::IBeam,
            shape: Some(shape((12.0, 11.0), (23.0, 22.0))),
        };
        let arrow = CursorReading {
            kind: CursorKind::Arrow,
            shape: Some(shape((5.0, 5.0), (28.0, 40.0))),
        };
        let cell = GestureCursor {
            from: (100.0, 200.5),
            press: ibeam,
            release: Some(arrow),
        };
        let not_read = (CursorReading::NOT_READ, CursorReading::NOT_READ);
        assert_eq!(cursor_of(Some(&cell), Some((100.0, 200.5))), (ibeam, arrow));
        assert_eq!(cursor_of(Some(&cell), Some((100.0, 201.0))), not_read);
        assert_eq!(cursor_of(Some(&cell), None), not_read);
        assert_eq!(cursor_of(None, Some((100.0, 200.5))), not_read);
        let unreleased = GestureCursor {
            release: None,
            ..cell
        };
        assert_eq!(
            cursor_of(Some(&unreleased), Some((100.0, 200.5))),
            (ibeam, CursorReading::NOT_READ)
        );
    }

    fn selected_text() -> Selected {
        Selected::Text(SelectionRead {
            text: "a text still selected in a side panel".into(),
            app: None,
            editability: ReadOnly,
            blocks: Vec::new(),
        })
    }

    fn apps_copy() -> Selected {
        Selected::CanCopy(CopyOffer {
            app: None,
            pid: Pid(4242),
            focus: CopyFocus::None,
        })
    }

    /// What `selected_after` gives for `press` when the read would give `would`, and whether
    /// the read was asked.
    fn after(press: CursorKind, would: Result<Option<Selected>>) -> (Option<Selected>, bool) {
        let asked = Cell::new(false);
        let got = selected_after(press, || {
            asked.set(true);
            would
        });
        (
            got.expect("a read that is not asked does not fail"),
            asked.get(),
        )
    }

    #[test]
    fn only_a_hand_at_the_press_selects_nothing() {
        for kind in [
            CursorKind::IBeam,
            CursorKind::VerticalIBeam,
            CursorKind::Arrow,
            CursorKind::PointingHand,
            CursorKind::Hand,
            CursorKind::Other,
            CursorKind::NoneReturned,
            CursorKind::NotRead,
        ] {
            let pan = kind == CursorKind::Hand;
            for would in [selected_text(), apps_copy()] {
                let want = (!pan).then(|| would.clone());
                assert_eq!(after(kind, Ok(Some(would))), (want, !pan), "{kind:?}");
            }
            assert_eq!(after(kind, Ok(None)), (None, !pan), "{kind:?} with nothing");
        }
    }

    #[test]
    fn a_hand_press_selects_neither_a_still_selected_text_nor_the_apps_copy() {
        assert_eq!(
            after(CursorKind::Hand, Ok(Some(selected_text()))),
            (None, false)
        );
        assert_eq!(
            after(CursorKind::Hand, Ok(Some(apps_copy()))),
            (None, false)
        );
        assert_eq!(
            after(CursorKind::IBeam, Ok(Some(selected_text()))),
            (Some(selected_text()), true)
        );
        assert_eq!(
            after(CursorKind::NotRead, Ok(Some(selected_text()))),
            (Some(selected_text()), true),
            "a press whose cursor is not known reads as before"
        );
        assert_eq!(
            after(CursorKind::PointingHand, Ok(Some(apps_copy()))),
            (Some(apps_copy()), true),
            "a link's pointing hand is not a pan"
        );
        assert_eq!(
            after(CursorKind::PointingHand, Ok(Some(selected_text()))),
            (Some(selected_text()), true),
            "a text in a clickable row is still read"
        );
    }

    #[test]
    fn a_failing_read_fails_only_when_it_is_asked() {
        let fails = || Err(anyhow::anyhow!("no Accessibility answer"));
        assert!(selected_after(CursorKind::Arrow, fails).is_err());
        assert!(matches!(selected_after(CursorKind::Hand, fails), Ok(None)));
    }

    #[test]
    fn a_hand_read_at_another_gestures_press_does_not_blank_this_gesture() {
        let hand = CursorReading {
            kind: CursorKind::Hand,
            shape: Some(shape((15.0, 16.0), (32.0, 32.0))),
        };
        let cell = GestureCursor {
            from: (100.0, 200.5),
            press: hand,
            release: None,
        };
        let read = |press| after(press, Ok(Some(selected_text())));
        let press = |from| cursor_of(Some(&cell), from).0.kind;
        assert_eq!(read(press(Some((100.0, 200.5)))), (None, false));
        let text = (Some(selected_text()), true);
        assert_eq!(read(press(Some((100.0, 201.0)))), text, "a newer press");
        assert_eq!(read(press(None)), text, "no press point");
        let empty = cursor_of(None, Some((100.0, 200.5))).0.kind;
        assert_eq!(read(empty), text, "no gesture recorded");
    }

    #[test]
    fn the_cursor_line_holds_kinds_numbers_and_the_app_only() {
        let ibeam = CursorReading {
            kind: CursorKind::IBeam,
            shape: Some(shape((12.0, 11.0), (23.0, 22.0))),
        };
        assert_eq!(
            cursor_line(
                ibeam,
                CursorReading::NOT_READ,
                "a text of 14 chars",
                "com.google.Chrome"
            ),
            "selection read: cursor at press i-beam, hot 12 11, size 23 22; at release not read; \
             gave a text of 14 chars in com.google.Chrome"
        );
    }

    const PRESS: (f64, f64) = (100.0, 200.5);

    fn after_ms(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn end_at(at: (f64, f64)) -> SelectionEnd {
        SelectionEnd {
            at: Some(at),
            from: Some(PRESS),
            kind: GestureKind::Drag,
            ..SelectionEnd::default()
        }
    }

    /// Pressed at `start`, first dragged 14 ms later and released 200 ms later, with no answer yet.
    fn dragged(start: Instant) -> Baseline<u8> {
        Baseline {
            drag: Some(FirstDrag {
                at: after_ms(start, 14),
                cursor: CursorKind::Arrow,
            }),
            released: Some(after_ms(start, 200)),
            ..Baseline::at_press(PRESS, start)
        }
    }

    /// The dragged gesture with `seen` told `ms` after the press.
    fn answered(start: Instant, seen: Seen<u8>, ms: u64) -> Baseline<u8> {
        let gesture = dragged(start);
        Baseline {
            selection: gesture.answer(start, seen, after_ms(start, ms)),
            ..gesture
        }
    }

    fn word(baseline: &Baseline<u8>, after: Seen<u8>) -> &'static str {
        selection_word(Some(baseline), Some(PRESS), &after)
    }

    #[test]
    fn a_selection_told_before_the_release_is_compared_with_the_one_at_the_read() {
        let characters = |element, range| Ok(Some(Signature::Characters { element, range }));
        let markers = |range| Ok(Some(Signature::Markers(range)));
        for (before, after, want) in [
            (markers(1), markers(1), "same"),
            (markers(1), markers(2), "changed"),
            (characters(1, 5), characters(1, 5), "same"),
            (characters(1, 5), characters(1, 6), "changed"),
            (characters(1, 5), characters(2, 5), "changed"),
            (markers(5), characters(5, 5), "changed"),
            (Ok(None), markers(1), "none before"),
            (markers(1), Ok(None), "none after"),
            (Ok(None), Ok(None), "none before and after"),
            (markers(1), Err(NoAnswer), "not told after"),
            (Err(NoAnswer), markers(1), "late"),
        ] {
            assert_eq!(word(&answered(now(), before, 20), after), want);
        }
    }

    #[test]
    fn an_answer_after_the_release_is_late() {
        let same = || Ok(Some(Signature::Markers(1)));
        let start = now();
        assert_eq!(word(&answered(start, same(), 200), same()), "same");
        assert_eq!(word(&answered(start, same(), 201), same()), "late");
        assert_eq!(word(&dragged(start), same()), "late", "no answer yet");
        let unreleased = Baseline {
            released: None,
            ..answered(start, same(), 20)
        };
        assert_eq!(word(&unreleased, same()), "late", "no release seen");
    }

    #[test]
    fn an_answer_of_another_press_is_late() {
        let same = || Ok(Some(Signature::Markers(1)));
        let start = now();
        let newer = dragged(after_ms(start, 500));
        assert!(
            newer.answer(start, true, after_ms(start, 510)).is_none(),
            "an older press's answer must not enter the newer gesture"
        );
        assert_eq!(word(&newer, same()), "late");
        let elsewhere = Some((PRESS.0 + 1.0, PRESS.1));
        let baseline = answered(start, same(), 20);
        assert_eq!(selection_word(Some(&baseline), elsewhere, &same()), "late");
    }

    #[test]
    fn a_gesture_without_a_drag_or_a_press_point_was_not_asked() {
        let after = Ok(Some(Signature::Markers(1)));
        let start = now();
        let click = Baseline::at_press(PRESS, start);
        let baseline = answered(start, Ok(Some(Signature::Markers(1))), 20);
        assert_eq!(
            selection_word(Some(&click), Some(PRESS), &after),
            "not asked"
        );
        assert_eq!(selection_word(Some(&baseline), None, &after), "not asked");
        assert_eq!(selection_word(None, Some(PRESS), &after), "not asked");
        assert_eq!(
            baseline_line(Some(&click), end_at(PRESS), &after, None),
            "selection read: the selection before the drag and now: not asked; Copy unknown before \
             and unknown after; cursor at the first drag not read; pointer after the answer not \
             known"
        );
    }

    fn compared(baseline: Option<&Baseline<u8>>, after: Seen<u8>) -> Compared {
        selection_compared(baseline, Some(PRESS), || &after).0
    }

    #[test]
    fn only_two_equal_told_selections_count_as_the_same() {
        let characters = |element, range| Ok(Some(Signature::Characters { element, range }));
        let markers = |range| Ok(Some(Signature::Markers(range)));
        for (before, after, want) in [
            (markers(1), markers(1), Compared::Same),
            (characters(1, 5), characters(1, 5), Compared::Same),
            (markers(1), markers(2), Compared::Changed),
            (characters(1, 5), characters(2, 5), Compared::Changed),
            (Ok(None), markers(1), Compared::Changed),
            (markers(1), Ok(None), Compared::Unknown),
            (Ok(None), Ok(None), Compared::Unknown),
            (markers(1), Err(NoAnswer), Compared::Unknown),
        ] {
            assert_eq!(compared(Some(&answered(now(), before, 20)), after), want);
        }
    }

    #[test]
    fn without_an_answer_in_time_the_comparison_is_unknown_and_asks_nothing_more() {
        let same = || Ok(Some(Signature::Markers(1)));
        let start = now();
        let in_time = answered(start, same(), 20);
        let elsewhere = Some((PRESS.0 + 1.0, PRESS.1));
        for (case, baseline, from) in [
            ("no gesture", None, Some(PRESS)),
            ("no press point", Some(&in_time), None),
            ("another press", Some(&in_time), elsewhere),
            (
                "no drag",
                Some(&Baseline::at_press(PRESS, start)),
                Some(PRESS),
            ),
            ("no answer yet", Some(&dragged(start)), Some(PRESS)),
            (
                "after the release",
                Some(&answered(start, same(), 201)),
                Some(PRESS),
            ),
            (
                "the app did not answer",
                Some(&answered(start, Err(NoAnswer), 114)),
                Some(PRESS),
            ),
        ] {
            let (got, _) = selection_compared(baseline, from, || panic!("asked after: {case}"));
            assert_eq!(got, Compared::Unknown, "{case}");
        }
    }

    const FAR: (f64, f64) = (PRESS.0 + 40.0, PRESS.1);

    fn shows(before: Seen<u8>, press: CursorKind, at: (f64, f64), after: Seen<u8>) -> bool {
        let baseline = answered(now(), before, 20);
        let read = Ok(Some(selected_text()));
        let end = end_at(at);
        read_shows(&read, TextFrom::Focus, Some(&baseline), end, press, || {
            &after
        })
    }

    fn copy_shows(before: Seen<u8>, press: CursorKind, at: (f64, f64), after: Seen<u8>) -> bool {
        let baseline = answered(now(), before, 20);
        let read = Ok(Some(apps_copy()));
        let end = end_at(at);
        read_shows(
            &read,
            TextFrom::Another,
            Some(&baseline),
            end,
            press,
            || &after,
        )
    }

    #[test]
    fn the_apps_copy_after_a_drag_that_left_the_selection_as_it_was_does_not_show() {
        let markers = || Ok(Some(Signature::Markers(1)));
        let characters = || {
            Ok(Some(Signature::Characters {
                element: 1,
                range: 5,
            }))
        };
        for press in [CursorKind::Arrow, CursorKind::Other, CursorKind::NotRead] {
            assert!(!copy_shows(markers(), press, FAR, markers()), "{press:?}");
            let shows = copy_shows(characters(), press, FAR, characters());
            assert!(!shows, "{press:?}, characters");
        }
    }

    #[test]
    fn the_apps_copy_shows_after_a_text_cursor_a_short_way_or_a_new_selection() {
        let old = || Ok(Some(Signature::Markers(1)));
        for press in [CursorKind::IBeam, CursorKind::VerticalIBeam] {
            assert!(copy_shows(old(), press, FAR, old()), "{press:?}");
        }
        let near = (PRESS.0 + 3.0, PRESS.1);
        assert!(copy_shows(old(), CursorKind::Arrow, near, old()));
        let new = Ok(Some(Signature::Markers(2)));
        assert!(copy_shows(old(), CursorKind::Arrow, FAR, new));
    }

    #[test]
    fn the_apps_copy_shows_when_the_app_tells_no_selection_as_telegram_does() {
        let told = || Ok(Some(Signature::Markers(1)));
        for (before, after) in [(Ok(None), Ok(None)), (told(), Ok(None))] {
            assert!(copy_shows(before, CursorKind::Arrow, FAR, after));
        }
        assert!(copy_shows(told(), CursorKind::Arrow, FAR, Err(NoAnswer)));
    }

    #[test]
    fn the_apps_copy_still_shows_when_the_drag_only_dropped_the_old_selection() {
        let characters = |range| Ok(Some(Signature::Characters { element: 1, range }));
        let (old, empty) = (characters(5), characters(0));
        assert!(copy_shows(old, CursorKind::Arrow, FAR, empty));
    }

    #[test]
    fn a_read_that_gave_nothing_asks_nothing_more() {
        let baseline = answered(now(), Ok(Some(Signature::Markers(1))), 20);
        for read in [Ok(None), Err(anyhow::anyhow!("no permission"))] {
            assert!(read_shows(
                &read,
                TextFrom::Focus,
                Some(&baseline),
                end_at(FAR),
                CursorKind::Arrow,
                || panic!("asked after"),
            ));
        }
    }

    #[test]
    fn a_text_selected_before_a_tab_drag_does_not_show() {
        let old = || Ok(Some(Signature::Markers(1)));
        for press in [CursorKind::Arrow, CursorKind::Other, CursorKind::NotRead] {
            assert!(!shows(old(), press, FAR, old()), "{press:?}");
        }
        for press in [CursorKind::IBeam, CursorKind::VerticalIBeam] {
            assert!(shows(old(), press, FAR, old()), "{press:?}");
        }
        let near = (PRESS.0 + 3.0, PRESS.1);
        assert!(shows(old(), CursorKind::Arrow, near, old()), "moved little");
        let new = Ok(Some(Signature::Markers(2)));
        assert!(shows(old(), CursorKind::Arrow, FAR, new), "a new selection");
    }

    #[test]
    fn a_read_text_shows_when_the_app_tells_no_range_before_and_after_as_preview_does() {
        assert!(shows(Ok(None), CursorKind::Arrow, FAR, Ok(None)));
    }

    #[test]
    fn a_read_without_a_gesture_shows_what_it_gave_and_asks_nothing_more() {
        let baseline = answered(now(), Ok(Some(Signature::Markers(1))), 20);
        for read in [selected_text(), apps_copy()] {
            assert!(read_shows(
                &Ok(Some(read)),
                TextFrom::Focus,
                Some(&baseline),
                SelectionEnd::default(),
                CursorKind::NotRead,
                || panic!("asked after"),
            ));
        }
    }

    #[test]
    fn the_pointer_moved_far_from_four_points_on() {
        let told = Some((10.0, 20.0));
        assert_eq!(travel_word(told, Some((14.0, 20.0))), "moved far");
        assert_eq!(travel_word(told, Some((13.99, 20.0))), "moved little");
        assert_eq!(travel_word(told, told), "moved little");
        assert_eq!(travel_word(None, told), "not known");
        assert_eq!(travel_word(told, None), "not known");
    }

    #[test]
    fn the_copy_item_is_on_off_or_unknown() {
        assert_eq!(copy_word(Some(true)), "on");
        assert_eq!(copy_word(Some(false)), "off");
        assert_eq!(copy_word(None), "unknown");
    }

    #[test]
    fn the_baseline_line_tells_words_and_times_only() {
        let start = now();
        let after = Ok(Some(Signature::Markers(1)));
        let end = end_at((PRESS.0 + 40.0, PRESS.1));
        let copied_at = |ms| {
            let baseline = answered(start, Ok(Some(Signature::Markers(1))), 20);
            Baseline {
                copy: baseline.answer(start, true, after_ms(start, ms)),
                ..baseline
            }
        };
        assert_eq!(
            baseline_line(Some(&copied_at(22)), end, &after, Some(true)),
            "selection read: the selection before the drag and now: same (asked 14 ms after the \
             press, answer took 6 ms); Copy on before and on after; cursor at the first drag \
             arrow; pointer after the answer moved far"
        );
        let late_copy = baseline_line(Some(&copied_at(201)), end, &after, Some(false));
        assert!(
            late_copy.contains("; Copy unknown before and off after;"),
            "{late_copy}"
        );
        let silent = answered(start, Err(NoAnswer), 114);
        assert_eq!(
            baseline_line(Some(&silent), end, &after, None),
            "selection read: the selection before the drag and now: late (asked 14 ms after the \
             press, no answer yet); Copy unknown before and unknown after; cursor at the first \
             drag arrow; pointer after the answer not known"
        );
    }
}
