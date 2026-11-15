//! Pasting into the frontmost app: the Accessibility permission and a synthetic ⌘V.

use std::ffi::c_void;

use objc2_app_kit::NSRunningApplication;
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGKeyCode,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

/// `kVK_ANSI_V`: the key at the V position of a US layout. ⌘ + this key is Paste in every
/// layout, because apps match the menu shortcut by key code when ⌘ is held.
const KEY_V: CGKeyCode = 0x09;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    static kAXTrustedCheckOptionPrompt: &'static NSString;
}

pub(crate) fn accessibility_granted() -> bool {
    // SAFETY: takes no arguments and only reads this process's permission.
    unsafe { AXIsProcessTrusted() != 0 }
}

pub(crate) fn request_accessibility() -> bool {
    // SAFETY: the key is a constant string the framework exports; it lives for the whole run.
    let key: &NSString = unsafe { kAXTrustedCheckOptionPrompt };
    let options = NSDictionary::from_slices(&[key], &[&*NSNumber::numberWithBool(true)]);
    let options = &*options as *const NSDictionary<NSString, NSNumber> as *const c_void;
    // SAFETY: `options` is a valid dictionary (toll-free bridged to CFDictionary) that outlives
    // the call; the function only reads it.
    unsafe { AXIsProcessTrustedWithOptions(options) != 0 }
}

pub(crate) fn this_app_is_active() -> bool {
    NSRunningApplication::currentApplication().isActive()
}

pub(crate) fn paste_into_frontmost() -> anyhow::Result<()> {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState);
    for key_down in [true, false] {
        let event = CGEvent::new_keyboard_event(source.as_deref(), KEY_V, key_down)
            .ok_or_else(|| anyhow::anyhow!("cannot create the ⌘V key event"))?;
        // Only ⌘: modifiers the user still holds (from the hotkey) must not turn it into another shortcut.
        CGEvent::set_flags(Some(&event), CGEventFlags::MaskCommand);
        CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
    }
    Ok(())
}
