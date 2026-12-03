//! Copy on select on macOS: a global monitor of the left mouse button feeds `pump_gestures`
//! (no permission), and `read` asks the Accessibility API (`ax`) for the selected text of the
//! focused element, else of the element under the release point. Apps that show no tree to
//! a reader get the switch that builds it (`TreeFlag`) while a watch is alive.

use std::cell::RefCell;
use std::collections::HashSet;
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
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSWorkspace};
use objc2_foundation::{NSPoint, NSString, ns_string};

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
    switched: Vec<(i32, TreeFlag)>,
    /// Handed out by `stop` and not yet switched off (`switched_off`).
    stopping: Vec<(i32, TreeFlag)>,
}

impl Trees {
    fn start(&mut self) {
        self.watches += 1;
    }

    /// Whether `pid` is to be asked now: a watch is alive, it was not asked before and its
    /// flag is not still being switched off (it would read as on, not ours).
    fn ask(&mut self, pid: i32) -> bool {
        self.watches > 0
            && !self.stopping.iter().any(|(stopping, _)| *stopping == pid)
            && self.asked.insert(pid)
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
/// Switches `TreeFlag`s on in other apps as `SelectionSource` tells, and off again when the
/// last watch is dropped.
#[derive(Default)]
pub(crate) struct MacSelection(SharedTrees);

/// The way into `pump_gestures`; emptied when the watch stops.
type Events = Rc<RefCell<Option<Sender<(GestureInput, Instant)>>>>;

struct MacSelectionWatch {
    monitor: Option<Retained<AnyObject>>,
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
        let handler_trees = self.0.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit passes a valid event for the duration of the handler.
            let event = unsafe { event.as_ref() };
            let at = top_left(NSEvent::mouseLocation(), primary_height(mtm));
            let input = match event.r#type() {
                NSEventType::LeftMouseDown => {
                    prepare_browser(&handler_trees);
                    GestureInput::Down {
                        at,
                        shift: event.modifierFlags().contains(NSEventModifierFlags::Shift),
                    }
                }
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
        Ok(Box::new(MacSelectionWatch {
            monitor,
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
}

impl MacSelection {
    /// Switches the tree flag on in the frontmost app, once per process while a watch is
    /// alive; whether an Electron app just took it, so its tree is worth waiting for (a
    /// browser's takes about 2 s).
    fn build_frontmost_tree(&self) -> bool {
        let Some((pid, flag)) = frontmost() else {
            return false;
        };
        lock(&self.0).ask(pid) && switch_on(&self.0, pid, flag) && flag == TreeFlag::Manual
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

/// At a mouse press (main thread): a Chromium browser in front gets its page tree switched
/// on, once per process, off this thread, so it is built by the time a selection ends.
fn prepare_browser(trees: &SharedTrees) {
    let Some((pid, TreeFlag::Enhanced)) = frontmost() else {
        return;
    };
    if !super::paste::accessibility_granted() || !lock(trees).ask(pid) {
        return;
    }
    let trees = trees.clone();
    let _ = std::thread::Builder::new()
        .name("selection tree".into())
        .spawn(move || switch_on(&trees, pid, TreeFlag::Enhanced));
}

/// Switches `flag` on in `pid` unless it is on already (set by VoiceOver or another tool,
/// then never switched off by us); whether we switched it on.
fn switch_on(trees: &Mutex<Trees>, pid: i32, flag: TreeFlag) -> bool {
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
    }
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
        assert!(!trees.ask(10), "no watch");
        trees.start();
        assert!(trees.ask(10));
        assert!(!trees.ask(10), "asked once, whatever its flag");
        assert!(trees.ask(11));
        assert!(trees.stop().is_empty(), "nothing was switched");
        assert!(!trees.ask(12), "the watch stopped");
        trees.start();
        assert!(trees.ask(10), "a new watch asks again");
    }

    #[test]
    fn a_flag_already_on_is_never_recorded_nor_switched_off() {
        let mut trees = Trees::default();
        trees.start();
        // Pid 10 had it on already: asked, never recorded.
        assert!(trees.ask(10));
        assert!(trees.ask(11));
        assert!(trees.switched_on(11, TreeFlag::Enhanced));
        assert_eq!(trees.stop(), vec![(11, TreeFlag::Enhanced)]);
    }

    #[test]
    fn the_last_watch_to_stop_switches_every_recorded_flag_off_once() {
        let mut trees = Trees::default();
        trees.start();
        trees.start();
        assert!(trees.ask(1) && trees.switched_on(1, TreeFlag::Manual));
        assert!(trees.ask(2) && trees.switched_on(2, TreeFlag::Enhanced));
        assert!(trees.stop().is_empty(), "one watch is still alive");
        assert!(!trees.ask(1), "still asked");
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
        assert!(trees.ask(7));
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
        assert!(trees.ask(1) && trees.switched_on(1, TreeFlag::Manual));
        assert!(trees.ask(2) && trees.switched_on(2, TreeFlag::Enhanced));
        let off = trees.stop();
        assert_eq!(off, vec![(1, TreeFlag::Manual), (2, TreeFlag::Enhanced)]);
        trees.start();
        assert!(!trees.ask(1), "still being switched off");
        assert!(!trees.ask(2));
        assert!(trees.ask(3), "another app is asked at once");
        trees.switched_off(1, TreeFlag::Manual);
        assert!(trees.ask(1), "off now: asked again");
        assert!(!trees.ask(1), "once");
        assert!(!trees.ask(2), "still being switched off");
        assert!(trees.switched_on(1, TreeFlag::Manual));
        trees.switched_off(2, TreeFlag::Enhanced);
        assert!(trees.ask(2));
        assert_eq!(
            trees.stop(),
            vec![(1, TreeFlag::Manual)],
            "only what this watch switched on"
        );
        trees.switched_off(1, TreeFlag::Manual);
        assert!(trees.stopping.is_empty());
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
