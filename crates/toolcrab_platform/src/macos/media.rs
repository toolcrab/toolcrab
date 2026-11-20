//! The system media keys (play / pause, next, previous) as synthetic system-defined events,
//! posted at the HID level like the keyboard's own. Posting events needs the Accessibility
//! permission (CoreGraphics' "event synthesizing access"); it is checked, never asked for.

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_graphics::{CGEvent, CGEventTapLocation};
use objc2_foundation::NSPoint;

use crate::{MediaKey, MediaKeyError};

/// The `NX_KEYTYPE_*` code (IOKit `ev_keymap.h`). Next and previous use FAST and REWIND, the
/// codes Apple keyboards send for F9 and F7.
fn code(key: MediaKey) -> i64 {
    match key {
        MediaKey::PlayPause => 16,
        MediaKey::Next => 19,
        MediaKey::Previous => 20,
    }
}

/// The modifier flags and `data1` of a system-defined (subtype 8, aux control button) event
/// for `key` going down or up: the key code in bits 16–31 and `NX_KEYDOWN` (0xA) or
/// `NX_KEYUP` (0xB) in bits 8–15 of `data1`, and the same state in the flags.
fn media_key_event(key: MediaKey, down: bool) -> (u64, i64) {
    let state: i64 = if down { 0xA } else { 0xB };
    ((state as u64) << 8, (code(key) << 16) | (state << 8))
}

/// `NX_SUBTYPE_AUX_CONTROL_BUTTONS` (IOKit `IOLLEvent.h`).
const AUX_CONTROL_BUTTONS: i16 = 8;

pub(crate) fn send_media_key(key: MediaKey) -> Result<(), MediaKeyError> {
    if !super::paste::accessibility_granted() {
        return Err(MediaKeyError::NeedsAccessibility);
    }
    autoreleasepool(|_| {
        for down in [true, false] {
            let (flags, data1) = media_key_event(key, down);
            let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::SystemDefined,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags(flags as usize),
                0.0,
                0,
                None,
                AUX_CONTROL_BUTTONS,
                data1 as isize,
                -1,
            )
            .and_then(|event| event.CGEvent())
            .ok_or_else(|| MediaKeyError::Failed("AppKit made no event".into()))?;
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_key_events_carry_the_code_and_the_key_state() {
        assert_eq!(
            media_key_event(MediaKey::PlayPause, true),
            (0xA00, (16 << 16) | 0xA00)
        );
        assert_eq!(
            media_key_event(MediaKey::PlayPause, false),
            (0xB00, (16 << 16) | 0xB00)
        );
        assert_eq!(media_key_event(MediaKey::Next, true).1, 0x13_0A00);
        assert_eq!(media_key_event(MediaKey::Previous, false).1, 0x14_0B00);
        assert_eq!(
            [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous].map(code),
            [16, 19, 20]
        );
    }
}
