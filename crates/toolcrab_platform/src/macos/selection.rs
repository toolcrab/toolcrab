//! Copy on select on macOS: a global monitor of the left mouse button feeds `pump_gestures`
//! (no permission), and `read` asks the Accessibility API (`ax`) for the selected text of the
//! focused element, else of the element under the release point.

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
use objc2_foundation::{NSPoint, ns_string};

use super::ax::{self, Owned};
use super::primary_height;
use crate::{
    Editability, GestureInput, Pid, SelectionEnd, SelectionRead, SelectionSource, SelectionWatch,
    pump_gestures,
};

/// How many parents of the element under the pointer are asked for a selection.
const MAX_PARENTS: usize = 5;
/// The longest a read keeps asking a slow app, over all its questions.
const READ_BUDGET: Duration = Duration::from_millis(500);
/// How long an Electron app gets to build its tree after `AXManualAccessibility` is set.
const TREE_WAIT: Duration = Duration::from_millis(150);

/// `AXManualAccessibility` while a watch is alive: the apps asked once, and those it was
/// switched on in by us, switched off again when the last watch stops.
#[derive(Default)]
struct Manual {
    watches: usize,
    asked: HashSet<i32>,
    switched: Vec<i32>,
}

/// The system's selections through Accessibility; reading needs the Accessibility permission.
#[derive(Default)]
pub(crate) struct MacSelection(Arc<Mutex<Manual>>);

/// The way into `pump_gestures`; emptied when the watch stops.
type Events = Rc<RefCell<Option<Sender<(GestureInput, Instant)>>>>;

struct MacSelectionWatch {
    monitor: Option<Retained<AnyObject>>,
    events: Events,
    manual: Arc<Mutex<Manual>>,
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
        let pids = {
            let mut manual = self
                .manual
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            manual.watches = manual.watches.saturating_sub(1);
            if manual.watches > 0 {
                return;
            }
            manual.asked.clear();
            std::mem::take(&mut manual.switched)
        };
        for pid in pids {
            if let Some(app) = ax::application(pid) {
                ax::set_flag(&app, ns_string!("AXManualAccessibility"), false);
            }
        }
    }
}

impl SelectionSource for MacSelection {
    fn watch(&self, on_end: Box<dyn Fn(SelectionEnd) + Send>) -> Result<Box<dyn SelectionWatch>> {
        let mtm = MainThreadMarker::new().context("selections are watched from the main thread")?;
        let (sender, events) = channel();
        let double_click = Duration::from_secs_f64(NSEvent::doubleClickInterval().max(0.0));
        std::thread::Builder::new()
            .name("selection gestures".into())
            .spawn(move || pump_gestures(events, double_click, on_end))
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
        self.manual().watches += 1;
        Ok(Box::new(MacSelectionWatch {
            monitor,
            events,
            manual: self.0.clone(),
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
            if focused.is_none() && self.switch_on_tree() {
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
    fn manual(&self) -> std::sync::MutexGuard<'_, Manual> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Asks the frontmost app, once per process while a watch is alive, to build its whole
    /// Accessibility tree (`AXManualAccessibility`: Electron apps show none to a reader
    /// without it); whether it just took it.
    fn switch_on_tree(&self) -> bool {
        let Some(pid) = autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|app| app.processIdentifier())
        }) else {
            return false;
        };
        {
            let mut manual = self.manual();
            if manual.watches == 0 || !manual.asked.insert(pid) {
                return false;
            }
        }
        let flag = ns_string!("AXManualAccessibility");
        let Some(app) = ax::application(pid) else {
            return false;
        };
        let already = ax::attribute(&app, flag).is_some_and(|on| ax::is_true(&on));
        if already || !ax::set_flag(&app, flag, true) {
            return false;
        }
        self.manual().switched.push(pid);
        true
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
