//! Copy on select on macOS: a global monitor of the left mouse button feeds `pump_gestures`
//! (no permission), and `read` asks the Accessibility API (`ax`) for the selected text of the
//! focused element, else of the element under the release point. Apps that show no tree to
//! a reader get the switch that builds it (`TreeFlag`) while a watch is alive, as soon as they
//! come to the front.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSWorkspace,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSObjectProtocol, NSPoint, NSString, ns_string};

use super::ax::{self, Owned};
use super::primary_height;
use crate::{
    Editability, GestureInput, Pid, SelectionEnd, SelectionGesture, SelectionRead, SelectionSource,
    SelectionWatch, pump_gestures,
};

/// How many parents of the element under the pointer are asked for a selection.
const MAX_PARENTS: usize = 5;
/// The longest a read keeps asking a slow app, over all its questions.
const READ_BUDGET: Duration = Duration::from_millis(500);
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
    /// `AXManualAccessibility`: Electron apps.
    Manual,
    /// `AXEnhancedUserInterface`: Chromium browsers only, as it also makes window-arranging
    /// tools animate their windows.
    Enhanced,
}

impl TreeFlag {
    /// The flag for the app with bundle id `bundle`.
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

/// The tree flags while a watch is alive: each app asked once, and those we switched it on
/// in (it was off), switched off again when the last watch stops.
#[derive(Default)]
struct Trees {
    watches: usize,
    asked: HashSet<i32>,
    /// When we set about switching the flag on, per app, while it may be ours.
    since: HashMap<i32, Instant>,
    switched: Vec<(i32, TreeFlag)>,
    /// Handed out by `stop` and not yet switched off (`switched_off`).
    stopping: Vec<(i32, TreeFlag)>,
}

impl Trees {
    fn start(&mut self) {
        self.watches += 1;
    }

    /// Whether `pid` may be asked now: a watch is alive, it was not asked before and its flag
    /// is not still being switched off (it would read as on, not ours).
    fn can_ask(&self, pid: i32) -> bool {
        self.watches > 0
            && !self.asked.contains(&pid)
            && !self.stopping.iter().any(|(stopping, _)| *stopping == pid)
    }

    /// Whether `pid` is to be asked now (`can_ask`); it then counts as being switched on from
    /// `now` until `not_switched`.
    fn ask(&mut self, pid: i32, now: Instant) -> bool {
        if !self.can_ask(pid) {
            return false;
        }
        self.asked.insert(pid);
        self.since.insert(pid, now);
        true
    }

    /// The flag of `pid` was on already or the app refused it.
    fn not_switched(&mut self, pid: i32) {
        self.since.remove(&pid);
    }

    /// When we set about switching the tree of `pid` on, while it is or may be ours.
    fn since(&self, pid: i32) -> Option<Instant> {
        self.since.get(&pid).copied()
    }

    /// `flag` of `pid`, handed out by `stop`, is off now.
    fn switched_off(&mut self, pid: i32, flag: TreeFlag) {
        self.stopping.retain(|&stopping| stopping != (pid, flag));
    }

    /// Records that we switched `flag` on in `pid`; `false` when the last watch stopped
    /// meanwhile, so the caller switches it off at once.
    fn switched_on(&mut self, pid: i32, flag: TreeFlag) -> bool {
        if self.watches == 0 {
            return false;
        }
        self.switched.push((pid, flag));
        true
    }

    /// Ends a watch: the flags to switch off again, all of them when it was the last; each is
    /// reported back with `switched_off`.
    fn stop(&mut self) -> Vec<(i32, TreeFlag)> {
        self.watches = self.watches.saturating_sub(1);
        if self.watches > 0 {
            return Vec::new();
        }
        self.asked.clear();
        self.since.clear();
        let switched = std::mem::take(&mut self.switched);
        self.stopping.extend(&switched);
        switched
    }
}

type SharedTrees = Arc<Mutex<Trees>>;

fn lock(trees: &Mutex<Trees>) -> std::sync::MutexGuard<'_, Trees> {
    trees.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The system's selections through Accessibility; reading needs the Accessibility permission.
/// While a watch is alive, switches `TreeFlag`s on in other apps as `SelectionSource` tells:
/// when an app comes to the front (and in the app in front when the watch starts), or at a
/// read that finds no focused element; off again when the last watch is dropped.
#[derive(Default)]
pub(crate) struct MacSelection(SharedTrees);

/// The way into `pump_gestures`; emptied when the watch stops.
type Events = Rc<RefCell<Option<Sender<(GestureInput, Instant)>>>>;

struct MacSelectionWatch {
    monitor: Option<Retained<AnyObject>>,
    /// Of the workspace's notification center: apps coming to the front.
    activations: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    events: Events,
    trees: SharedTrees,
}

impl SelectionWatch for MacSelectionWatch {}

impl Drop for MacSelectionWatch {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            // SAFETY: the object was returned by `addGlobalMonitor…` and is removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        // SAFETY: the observer was returned by `addObserverForName…` and is removed once.
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .removeObserver(AsRef::<AnyObject>::as_ref(&*self.activations))
        };
        // Ends `pump_gestures` even while AppKit still holds the handler.
        self.events.borrow_mut().take();
        let switched = lock(&self.trees).stop();
        if switched.is_empty() {
            return;
        }
        // Off the main thread: a hung app holds each set up to its timeout.
        let trees = self.trees.clone();
        let _ = std::thread::Builder::new()
            .name("selection tree off".into())
            .spawn(move || {
                for (pid, flag) in switched {
                    switch_off(pid, flag);
                    lock(&trees).switched_off(pid, flag);
                }
            });
    }
}

impl SelectionSource for MacSelection {
    fn watch(
        &self,
        on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
    ) -> Result<Box<dyn SelectionWatch>> {
        let mtm = MainThreadMarker::new().context("selections are watched from the main thread")?;
        let (sender, events) = channel();
        let double_click = Duration::from_secs_f64(NSEvent::doubleClickInterval().max(0.0));
        std::thread::Builder::new()
            .name("selection gestures".into())
            .spawn(move || pump_gestures(events, double_click, on_gesture))
            .context("cannot start the selection gesture thread")?;
        let events: Events = Rc::new(RefCell::new(Some(sender)));
        let handler_events = events.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit passes a valid event for the duration of the handler.
            let event = unsafe { event.as_ref() };
            let at = top_left(NSEvent::mouseLocation(), primary_height(mtm));
            let input = match event.r#type() {
                NSEventType::LeftMouseDown => GestureInput::Down {
                    at,
                    shift: event.modifierFlags().contains(NSEventModifierFlags::Shift),
                },
                NSEventType::LeftMouseDragged => GestureInput::Drag { at },
                NSEventType::LeftMouseUp => GestureInput::Up { at },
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
        lock(&self.0).start();
        let activated_trees = self.0.clone();
        let on_activate = RcBlock::new(move |_: NonNull<NSNotification>| warm_up(&activated_trees));
        // SAFETY: the name is an AppKit constant; no object filter; a null queue runs the block
        // on the posting thread, the main thread for the workspace's notifications.
        let activations = unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidActivateApplicationNotification),
                    None,
                    None,
                    &on_activate,
                )
        };
        warm_up(&self.0);
        Ok(Box::new(MacSelectionWatch {
            monitor,
            activations,
            events,
            trees: self.0.clone(),
        }))
    }

    fn read(&self, end: SelectionEnd) -> Result<Option<SelectionRead>> {
        if !super::paste::accessibility_granted() {
            bail!("reading the selection needs the Accessibility permission");
        }
        let deadline = Instant::now() + READ_BUDGET;
        autoreleasepool(|_| {
            let system = ax::system_wide().context("no system-wide Accessibility element")?;
            let mut focused = ax::element_attribute(&system, ns_string!("AXFocusedUIElement"));
            if focused.is_none() && self.build_frontmost_tree() {
                std::thread::sleep(TREE_WAIT);
                focused = ax::element_attribute(&system, ns_string!("AXFocusedUIElement"));
            }
            if let Some(focused) = &focused {
                match selection_in(focused, 0, deadline) {
                    Found::Secure => return Ok(None),
                    Found::Text(read) => return Ok(Some(read)),
                    Found::Nothing => {}
                }
            }
            let under = end.at.and_then(|at| ax::element_at(&system, at));
            Ok(
                match under.map(|under| selection_in(&under, MAX_PARENTS, deadline)) {
                    Some(Found::Text(read)) => Some(read),
                    _ => None,
                },
            )
        })
    }

    fn warming(&self) -> Option<(Pid, Duration)> {
        let (pid, _) = frontmost()?;
        let since = lock(&self.0).since(pid)?;
        Some((Pid(pid as u32), since.elapsed()))
    }
}

impl MacSelection {
    /// Switches the tree flag on in the frontmost app, once per process while a watch is
    /// alive; whether an Electron app just took it, so its tree is worth waiting for (a
    /// browser's takes about 2 s).
    fn build_frontmost_tree(&self) -> bool {
        let Some((pid, flag)) = frontmost() else {
            return false;
        };
        lock(&self.0).ask(pid, Instant::now())
            && switch_on(&self.0, pid, flag)
            && flag == TreeFlag::Manual
    }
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
    let _ = std::thread::Builder::new()
        .name("selection tree".into())
        .spawn(move || {
            if to_warm(&trees, pid, flag, || has_focus(pid), Instant::now()) {
                switch_on(&trees, pid, flag);
            }
        });
}

/// Whether app `pid`, come to the front at `now`, gets `flag` switched on: once per watch, and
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

/// Switches `flag` on in `pid` unless it is on already (set by VoiceOver or another tool,
/// then never switched off by us); whether we switched it on.
fn switch_on(trees: &Mutex<Trees>, pid: i32, flag: TreeFlag) -> bool {
    let switched = set_on(trees, pid, flag);
    if switched {
        log::info!(
            "copy on select: {} switched on in {}",
            flag.name(),
            app_name(pid)
        );
    } else {
        lock(trees).not_switched(pid);
    }
    switched
}

fn set_on(trees: &Mutex<Trees>, pid: i32, flag: TreeFlag) -> bool {
    let Some(app) = ax::application(pid) else {
        return false;
    };
    let is_on = || ax::attribute(&app, flag.name()).is_some_and(|on| ax::is_true(&on));
    if is_on() {
        return false;
    }
    // Chrome answers "not implemented" to the set yet takes it.
    if !ax::set_flag(&app, flag.name(), true) && !is_on() {
        return false;
    }
    if !lock(trees).switched_on(pid, flag) {
        ax::set_flag(&app, flag.name(), false);
        return false;
    }
    true
}

/// Switches `flag` back off in `pid`; nothing when the process has exited.
fn switch_off(pid: i32, flag: TreeFlag) {
    if let Some(app) = ax::application(pid) {
        ax::set_flag(&app, flag.name(), false);
        log::info!(
            "copy on select: {} switched off again in {}",
            flag.name(),
            app_name(pid)
        );
    }
}

/// The app id of `pid` for the log.
fn app_name(pid: i32) -> String {
    super::owning_app(Pid(pid as u32))
        .and_then(|app| app.app_id)
        .map_or_else(|| format!("process {pid}"), |app| app.to_string())
}

enum Found {
    Text(SelectionRead),
    /// A password field: nothing was read.
    Secure,
    Nothing,
}

/// The selection of `element`, else of the nearest of its next `parents` parents with one.
fn selection_in(element: &Owned, parents: usize, deadline: Instant) -> Found {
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
        let subrole = ax::string_attribute(element, ns_string!("AXSubrole"));
        if is_secure(subrole.as_deref()) {
            return Found::Secure;
        }
        if let Some(text) = ax::string_attribute(element, ns_string!("AXSelectedText"))
            .filter(|text| !text.is_empty())
        {
            let role = ax::string_attribute(element, ns_string!("AXRole"));
            let traits = Traits {
                role: role.as_deref(),
                subrole: subrole.as_deref(),
                value_settable: ax::settable(element, ns_string!("AXValue")),
                editable_ancestor: ax::attribute(element, ns_string!("AXEditableAncestor"))
                    .is_some(),
            };
            let app = ax::pid(element)
                .and_then(|pid| super::owning_app(Pid(pid as u32)))
                .and_then(|app| app.app_id);
            return Found::Text(SelectionRead {
                text,
                app,
                editability: editability(traits),
            });
        }
        let next = ax::parent(element);
        parent = next;
    }
    Found::Nothing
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

/// Text roles count as fields whatever they say of their value: a terminal's text area takes
/// typing but no `AXValue`.
fn editability(traits: Traits) -> Editability {
    const FIELDS: [&str; 3] = ["AXTextField", "AXTextArea", "AXComboBox"];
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

/// AppKit's global point (origin bottom-left of the primary screen, y up) as global top-left
/// points (`SelectionEnd::at`); `primary_height` is the primary screen's height in points.
fn top_left(point: NSPoint, primary_height: f64) -> (f64, f64) {
    (point.x, primary_height - point.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Editability::*;

    fn now() -> Instant {
        Instant::now()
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
        // Terminal.app: an AXTextArea that does not let its value be set.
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
        // A display above the primary has AppKit y beyond the primary's height.
        assert_eq!(at(300.0, 1500.0), (300.0, -420.0), "above: negative y");
        // A display left of the primary has negative x, kept as it is.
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
            // Electron apps keep `AXManualAccessibility`.
            "com.microsoft.VSCode",
            "com.tinyspeck.slackmacgap",
            "com.hnc.Discord",
            "notion.id",
            // Safari and Firefox show their pages without a flag; Manual is set only when
            // they give no focused element, as for any app.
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
        // Pid 10 had it on already: asked, never recorded.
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
        assert_eq!(trees.watches, 0, "an extra stop does not underflow");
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

    #[test]
    fn nothing_is_read_from_a_null_element_chain() {
        let system = ax::system_wide().expect("the system-wide element");
        // The system-wide element has no parent, no subrole and no selection of its own.
        assert!(matches!(
            selection_in(&system, MAX_PARENTS, Instant::now() + READ_BUDGET),
            Found::Nothing
        ));
        assert!(matches!(
            selection_in(&system, MAX_PARENTS, Instant::now()),
            Found::Nothing
        ));
    }
}
