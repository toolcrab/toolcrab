//! The system media keys (play / pause, next, previous) as synthetic system-defined events,
//! posted at the HID level like the keyboard's own. Posting events needs the Accessibility
//! permission (CoreGraphics' "event synthesizing access"); it is checked, never asked for.

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_graphics::{CGEvent, CGEventTapLocation};
use objc2_foundation::NSPoint;

use crate::{MediaKey, MediaKeyError, media_key_event};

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
