//! System-wide hotkeys through Carbon's `RegisterEventHotKey`, which needs no Accessibility
//! permission. The few Carbon functions are declared here; no crate in the tree covers them.
//! Events arrive through the main run loop, so the callback runs on the main thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Result, bail};

use crate::HotkeyRegistration;
use crate::hotkey::{Hotkey, Key};
use crate::macos::keyboard_layout;

type OSStatus = i32;
type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandler = extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: EventHandler,
        type_count: u32,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out_handler: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RemoveEventHandler(handler: EventHandlerRef) -> OSStatus;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: EventTargetRef,
        options: u32,
        out_hotkey: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(hotkey: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> OSStatus;
}

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const EVENT_CLASS_KEYBOARD: u32 = four_cc(b"keyb");
const EVENT_HOTKEY_PRESSED: u32 = 5;
const EVENT_PARAM_DIRECT_OBJECT: u32 = four_cc(b"----");
const TYPE_EVENT_HOTKEY_ID: u32 = four_cc(b"hkid");
const EVENT_NOT_HANDLED: OSStatus = -9874;
const SIGNATURE: u32 = four_cc(b"tcrb");

const CMD_KEY: u32 = 1 << 8;
const SHIFT_KEY: u32 = 1 << 9;
const OPTION_KEY: u32 = 1 << 11;
const CONTROL_KEY: u32 = 1 << 12;

/// Each registration gets its own id, so its handler can tell its presses from others'.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// What the event handler receives as user data.
struct Callback {
    id: u32,
    on_press: Box<dyn Fn()>,
}

struct MacHotkey {
    hotkey: EventHotKeyRef,
    handler: EventHandlerRef,
    // Boxed so its address stays fixed: Carbon holds a raw pointer to it.
    _callback: Box<Callback>,
}

impl HotkeyRegistration for MacHotkey {}

impl Drop for MacHotkey {
    fn drop(&mut self) {
        // SAFETY: both refs came from successful Register / Install calls and are released once.
        unsafe {
            UnregisterEventHotKey(self.hotkey);
            RemoveEventHandler(self.handler);
        }
    }
}

extern "C" fn on_hotkey(
    _: EventHandlerCallRef,
    event: EventRef,
    user_data: *mut c_void,
) -> OSStatus {
    let mut pressed = EventHotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: `event` is the event Carbon passes to this handler, and the buffer is exactly
    // one `EventHotKeyId`, the type asked for.
    let status = unsafe {
        GetEventParameter(
            event,
            EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOTKEY_ID,
            std::ptr::null_mut(),
            size_of::<EventHotKeyId>(),
            std::ptr::null_mut(),
            (&raw mut pressed).cast(),
        )
    };
    // SAFETY: `user_data` is the `Callback` box owned by the `MacHotkey`, which removes this
    // handler before the box is dropped.
    let callback = unsafe { &*(user_data as *const Callback) };
    if status != 0 || pressed.signature != SIGNATURE || pressed.id != callback.id {
        return EVENT_NOT_HANDLED;
    }
    // A panic must not unwind into Carbon.
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (callback.on_press)())).is_err() {
        eprintln!("toolcrab: hotkey handler panicked");
    }
    0
}

pub(crate) fn register_hotkey(
    hotkey: Hotkey,
    on_press: Box<dyn Fn()>,
) -> Result<Box<dyn HotkeyRegistration>> {
    if let Key::Twice(key, side) = hotkey.key {
        return super::modifier_taps::watch_double_tap(key, side, on_press);
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let callback = Box::new(Callback { id, on_press });
    let types = [EventTypeSpec {
        event_class: EVENT_CLASS_KEYBOARD,
        event_kind: EVENT_HOTKEY_PRESSED,
    }];
    let mut handler: EventHandlerRef = std::ptr::null_mut();
    // SAFETY: `types` outlives the call; `callback` is boxed and kept by the returned value
    // until the handler is removed in `Drop`.
    let status = unsafe {
        InstallEventHandler(
            GetApplicationEventTarget(),
            on_hotkey,
            types.len() as u32,
            types.as_ptr(),
            (&raw const *callback) as *mut c_void,
            &mut handler,
        )
    };
    if status != 0 {
        bail!("cannot install the hotkey handler (error {status})");
    }
    let mut registered: EventHotKeyRef = std::ptr::null_mut();
    // SAFETY: plain values in, one out-pointer to a local.
    let status = unsafe {
        RegisterEventHotKey(
            key_code(hotkey.key, &keyboard_layout::command_layer()),
            carbon_modifiers(&hotkey),
            EventHotKeyId {
                signature: SIGNATURE,
                id,
            },
            GetApplicationEventTarget(),
            0,
            &mut registered,
        )
    };
    if status != 0 {
        // SAFETY: the handler was installed above and is not used after this.
        unsafe { RemoveEventHandler(handler) };
        return Err(register_error(status));
    }
    Ok(Box::new(MacHotkey {
        hotkey: registered,
        handler,
        _callback: callback,
    }))
}

/// `eventHotKeyExistsErr`: another app (or the system) holds the combination.
const HOTKEY_EXISTS: i32 = -9878;

/// The error of a `RegisterEventHotKey` that returned `status` (not 0); only a held
/// combination is `HotkeyTaken`. The text is the same for every status.
fn register_error(status: i32) -> anyhow::Error {
    if status == HOTKEY_EXISTS {
        crate::HotkeyTaken { status }.into()
    } else {
        anyhow::anyhow!("the hotkey is not available, another app may use it (error {status})")
    }
}

fn carbon_modifiers(hotkey: &Hotkey) -> u32 {
    let m = hotkey.modifiers;
    [
        (m.command, CMD_KEY),
        (m.shift, SHIFT_KEY),
        (m.option, OPTION_KEY),
        (m.control, CONTROL_KEY),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .map(|(_, bit)| bit)
    .sum()
}

/// macOS virtual key code: a letter's key in `layer` (the layout's ⌘ layer, see
/// [`keyboard_layout`]), the other keys at their fixed positions.
fn key_code(key: Key, layer: &[(u16, char)]) -> u32 {
    const DIGITS: [u32; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const FUNCTION: [u32; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    match key {
        Key::Letter(c) => u32::from(keyboard_layout::letter_key_code(layer, c)),
        Key::Digit(d) => DIGITS[d as usize],
        Key::Function(n) => FUNCTION[(n - 1) as usize],
        Key::Space => 49,
        Key::Escape => 53,
        Key::Twice(..) => unreachable!("a double tap is watched, not registered"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_held_combination_is_taken_and_every_status_keeps_the_old_text() {
        for status in [HOTKEY_EXISTS, -9879, -9877, -50, 1, i32::MIN, i32::MAX] {
            let error = register_error(status);
            assert_eq!(
                error.to_string(),
                format!("the hotkey is not available, another app may use it (error {status})")
            );
            assert_eq!(
                error.downcast_ref::<crate::HotkeyTaken>().is_some(),
                status == HOTKEY_EXISTS,
                "{status}"
            );
        }
    }

    #[test]
    fn key_codes_of_known_keys() {
        for (key, code) in [
            (Key::Letter('a'), 0),
            (Key::Letter('v'), 9),
            (Key::Letter('z'), 6),
            (Key::Digit(0), 29),
            (Key::Digit(1), 18),
            (Key::Digit(9), 25),
            (Key::Function(1), 122),
            (Key::Function(12), 111),
            (Key::Function(20), 90),
            (Key::Space, 49),
            (Key::Escape, 53),
        ] {
            assert_eq!(key_code(key, &[]), code, "{key:?}");
        }
    }

    #[test]
    fn letters_follow_the_layout_and_other_keys_do_not() {
        let dvorak = [(9, 'k'), (47, 'v'), (18, '1'), (49, ' ')];
        assert_eq!(key_code(Key::Letter('v'), &dvorak), 47);
        assert_eq!(key_code(Key::Letter('k'), &dvorak), 9);
        assert_eq!(
            key_code(Key::Letter('a'), &dvorak),
            0,
            "not in the layer: ANSI"
        );
        assert_eq!(key_code(Key::Digit(1), &[(5, '1')]), 18);
        assert_eq!(key_code(Key::Space, &[(5, ' ')]), 49);
        assert_eq!(key_code(Key::Function(1), &dvorak), 122);
    }

    #[test]
    fn modifier_bits() {
        let hotkey = Hotkey::parse("cmd+shift+v").unwrap().unwrap();
        assert_eq!(carbon_modifiers(&hotkey), CMD_KEY | SHIFT_KEY);
        let hotkey = Hotkey::parse("ctrl+opt+f1").unwrap().unwrap();
        assert_eq!(carbon_modifiers(&hotkey), CONTROL_KEY | OPTION_KEY);
        assert_eq!(carbon_modifiers(&Hotkey::parse("f5").unwrap().unwrap()), 0);
    }

    #[test]
    fn four_char_codes() {
        assert_eq!(EVENT_CLASS_KEYBOARD, 0x6B65_7962);
        assert_eq!(TYPE_EVENT_HOTKEY_ID, 0x686B_6964);
    }
}
