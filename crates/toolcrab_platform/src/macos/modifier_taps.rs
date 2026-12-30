//! Double-tap hotkeys ([`crate::hotkey::Key::Twice`]) from AppKit's `flagsChanged` events: other
//! apps' through a global monitor, ours through a local one, both on the main thread. A key typed
//! between the taps is seen through the event source's time of the last key press, which needs no
//! permission (a global key-down monitor would need Accessibility). Which of a modifier's two keys
//! is held comes from the flags' device bits: a `flagsChanged`'s key code names the key that
//! changed, not whether it went down while the other one is held. Key-downs, all or Escape only,
//! are watched the same way, a global and a local monitor; that global key-down monitor needs
//! Accessibility, and without it other apps' keys go unseen.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context, Result};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
use objc2_foundation::NSProcessInfo;

use super::overlay::key_held;
use crate::{DoubleTap, HotkeyRegistration, KeySide, ModifierKey, TapInput, TapKey};

struct Feed {
    tap: DoubleTap,
    /// The uptime (seconds) of the last modifier change seen.
    last: f64,
}

struct TapWatch {
    global: Option<Retained<AnyObject>>,
    local: Option<Retained<AnyObject>>,
}

impl HotkeyRegistration for TapWatch {}

impl Drop for TapWatch {
    fn drop(&mut self) {
        for monitor in [self.global.take(), self.local.take()]
            .into_iter()
            .flatten()
        {
            // SAFETY: the object was returned by an `add…Monitor` call and is removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

/// Calls `on_press` on each double tap of `key`'s `side` (`None`: either) until the result is
/// dropped. Main thread.
pub(crate) fn watch_double_tap(
    key: ModifierKey,
    side: Option<KeySide>,
    on_press: Box<dyn Fn()>,
) -> Result<Box<dyn HotkeyRegistration>> {
    MainThreadMarker::new().context("double taps are watched from the main thread")?;
    let now = NSProcessInfo::processInfo().systemUptime();
    let mut tap = DoubleTap::new(key, side);
    tap.feed_held(&held(NSEvent::modifierFlags_class()), uptime(now));
    let feed = Rc::new(RefCell::new(Feed { tap, last: now }));
    let report = move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit passes a valid event for the duration of the handler.
        let event = unsafe { event.as_ref() };
        let fired = changed(
            &mut feed.borrow_mut(),
            event.timestamp(),
            event.modifierFlags(),
        );
        if fired && std::panic::catch_unwind(std::panic::AssertUnwindSafe(&on_press)).is_err() {
            log::error!("hotkey handler panicked");
        }
    };
    Ok(Box::new(monitor(
        NSEventMask::FlagsChanged,
        Rc::new(report),
    )))
}

/// `kVK_Escape`.
const ESCAPE: u16 = 53;

/// Calls `on_press` at each Escape key-down, not a repeat, of other apps and of Toolcrab's own
/// windows, leaving the key to them, until the result is dropped. Other apps' keys need the
/// Accessibility permission; without it they go unseen. Main thread.
pub(crate) fn watch_escape(on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    key_downs(
        "Escape",
        |event| escape(event.keyCode(), event.isARepeat()),
        on_press,
    )
}

/// Whether a key-down of `key_code`, a repeat or not, is an Escape press.
fn escape(key_code: u16, repeat: bool) -> bool {
    key_code == ESCAPE && !repeat
}

/// Calls `on_press` at each key-down, repeats included, of other apps and of Toolcrab's own
/// windows, leaving the key to them, until the result is dropped. Other apps' keys need the
/// Accessibility permission; without it they go unseen. Main thread.
pub(crate) fn watch_key_downs(on_press: Box<dyn Fn()>) -> Result<Box<dyn HotkeyRegistration>> {
    key_downs("a key-down", |_| true, on_press)
}

/// Calls `on_press` at each key-down `wanted` takes, other apps' and ours, until the result is
/// dropped; `what` names the watch in its errors. Main thread.
fn key_downs(
    what: &'static str,
    wanted: fn(&NSEvent) -> bool,
    on_press: Box<dyn Fn()>,
) -> Result<Box<dyn HotkeyRegistration>> {
    MainThreadMarker::new().with_context(|| format!("{what} is watched from the main thread"))?;
    let report = move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit passes a valid event for the duration of the handler.
        if wanted(unsafe { event.as_ref() })
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(&on_press)).is_err()
        {
            log::error!("{what} handler panicked");
        }
    };
    Ok(Box::new(monitor(NSEventMask::KeyDown, Rc::new(report))))
}

/// Hands each event of `mask` to `report`: other apps' through a global monitor, ours through
/// a local one that passes the event on unchanged.
fn monitor(mask: NSEventMask, report: Rc<dyn Fn(NonNull<NSEvent>)>) -> TapWatch {
    let global_report = report.clone();
    let global = RcBlock::new(move |event: NonNull<NSEvent>| global_report(event));
    let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        report(event);
        event.as_ptr()
    });
    let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global);
    // SAFETY: the block returns the event it was given, a valid pointer, so it is passed on.
    let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) };
    TapWatch { global, local }
}

/// Feeds one `flagsChanged` at uptime `at` with the `flags` held after it; a key pressed since
/// the last one goes first. `true` when it completes the double tap.
fn changed(feed: &mut Feed, at: f64, flags: NSEventModifierFlags) -> bool {
    let since_key = CGEventSource::seconds_since_last_event_type(
        CGEventSourceStateID::CombinedSessionState,
        CGEventType::KeyDown,
    );
    let key_pressed = NSProcessInfo::processInfo().systemUptime() - since_key;
    if key_pressed > feed.last {
        feed.tap.feed(TapInput::Other, uptime(key_pressed));
    }
    feed.last = at;
    feed.tap.feed_held(&held(flags), uptime(at))
}

/// The device bits (`NX_DEVICE…KEYMASK`) of each modifier's left and right key; Fn has none.
const SIDE_BITS: [(ModifierKey, usize, usize); 4] = [
    (ModifierKey::Control, 0x0001, 0x2000),
    (ModifierKey::Shift, 0x0002, 0x0004),
    (ModifierKey::Command, 0x0008, 0x0010),
    (ModifierKey::Option, 0x0020, 0x0040),
];

/// The modifier keys `flags` hold: each held modifier's keys its device bits name, or the
/// modifier without a side when they name none.
fn held(flags: NSEventModifierFlags) -> Vec<TapKey> {
    let mut keys = Vec::new();
    for key in [
        ModifierKey::Option,
        ModifierKey::Control,
        ModifierKey::Command,
        ModifierKey::Shift,
        ModifierKey::Fn,
    ] {
        if !key_held(key, flags) {
            continue;
        }
        let before = keys.len();
        if let Some(&(_, left, right)) = SIDE_BITS.iter().find(|(sided, ..)| *sided == key) {
            for (bit, side) in [(left, KeySide::Left), (right, KeySide::Right)] {
                if flags.bits() & bit != 0 {
                    keys.push((key, Some(side)));
                }
            }
        }
        if keys.len() == before {
            keys.push((key, None));
        }
    }
    keys
}

fn uptime(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeySide::{Left, Right};
    use ModifierKey::{Command, Control, Fn, Option as Opt, Shift};

    fn flags(bits: usize) -> NSEventModifierFlags {
        NSEventModifierFlags::from_bits_retain(bits as _)
    }

    const SHIFT: usize = 1 << 17;
    const CONTROL: usize = 1 << 18;
    const OPTION: usize = 1 << 19;
    const COMMAND: usize = 1 << 20;
    const FUNCTION: usize = 1 << 23;

    #[test]
    fn only_an_escape_that_is_no_repeat_is_an_escape_press() {
        assert!(escape(ESCAPE, false));
        assert!(!escape(ESCAPE, true), "a repeat");
        assert!(!escape(51, false), "Delete");
    }

    #[test]
    fn the_flag_names_match_appkit() {
        assert_eq!(flags(SHIFT), NSEventModifierFlags::Shift);
        assert_eq!(flags(CONTROL), NSEventModifierFlags::Control);
        assert_eq!(flags(OPTION), NSEventModifierFlags::Option);
        assert_eq!(flags(COMMAND), NSEventModifierFlags::Command);
        assert_eq!(flags(FUNCTION), NSEventModifierFlags::Function);
    }

    #[test]
    fn each_device_bit_names_its_key_and_side() {
        for (bits, want) in [
            (CONTROL | 0x0001, (Control, Some(Left))),
            (CONTROL | 0x2000, (Control, Some(Right))),
            (SHIFT | 0x0002, (Shift, Some(Left))),
            (SHIFT | 0x0004, (Shift, Some(Right))),
            (COMMAND | 0x0008, (Command, Some(Left))),
            (COMMAND | 0x0010, (Command, Some(Right))),
            (OPTION | 0x0020, (Opt, Some(Left))),
            (OPTION | 0x0040, (Opt, Some(Right))),
        ] {
            assert_eq!(held(flags(bits)), [want], "{bits:#x}");
        }
    }

    #[test]
    fn both_sides_no_side_fn_and_stray_bits() {
        assert_eq!(
            held(flags(COMMAND | 0x0008 | 0x0010)),
            [(Command, Some(Left)), (Command, Some(Right))]
        );
        assert_eq!(held(flags(COMMAND)), [(Command, None)], "no device bit");
        assert_eq!(held(flags(FUNCTION)), [(Fn, None)]);
        assert_eq!(held(flags(0)), []);
        assert_eq!(
            held(flags(0x0010 | 0x0002)),
            [],
            "a device bit without its modifier's flag holds nothing"
        );
        assert_eq!(
            held(flags(OPTION | CONTROL | 0x0040 | 0x0001)),
            [(Opt, Some(Right)), (Control, Some(Left))]
        );
        assert_eq!(
            held(flags(SHIFT | COMMAND | 0x0004)),
            [(Command, None), (Shift, Some(Right))],
            "each modifier on its own bits"
        );
    }
}
