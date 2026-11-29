//! Double-tap hotkeys (`Key::Twice`) from AppKit's `flagsChanged` events: other apps' through
//! a global monitor, ours through a local one, both on the main thread. A key typed between the
//! taps is seen through the event source's time of the last key press, which needs no
//! permission (a global key-down monitor would need Accessibility).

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
use crate::{DoubleTap, HotkeyRegistration, ModifierKey, TapInput};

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

/// Calls `on_press` on each double tap of `key` until the result is dropped. Main thread.
pub(crate) fn watch_double_tap(
    key: ModifierKey,
    on_press: Box<dyn Fn()>,
) -> Result<Box<dyn HotkeyRegistration>> {
    MainThreadMarker::new().context("double taps are watched from the main thread")?;
    let now = NSProcessInfo::processInfo().systemUptime();
    let mut tap = DoubleTap::new(key);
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
            eprintln!("toolcrab: hotkey handler panicked");
        }
    };
    let report = Rc::new(report);
    let global_report = report.clone();
    let global = RcBlock::new(move |event: NonNull<NSEvent>| global_report(event));
    let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        report(event);
        event.as_ptr()
    });
    let mask = NSEventMask::FlagsChanged;
    let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global);
    // SAFETY: the block returns the event it was given, a valid pointer, so it is passed on.
    let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) };
    Ok(Box::new(TapWatch { global, local }))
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

fn held(flags: NSEventModifierFlags) -> Vec<ModifierKey> {
    [
        ModifierKey::Option,
        ModifierKey::Control,
        ModifierKey::Command,
        ModifierKey::Shift,
        ModifierKey::Fn,
    ]
    .into_iter()
    .filter(|key| key_held(*key, flags))
    .collect()
}

fn uptime(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}
