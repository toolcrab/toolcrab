//! Which physical key types a letter under ⌘ in the current keyboard layout, so a synthetic ⌘V
//! and the hotkeys follow Dvorak-like layouts. The layout's ⌘ layer is what apps see for a ⌘
//! shortcut: Latin on Russian or Greek, QWERTY on "Dvorak – QWERTY ⌘", Dvorak on Dvorak.
//! Text Input Sources and `UCKeyTranslate` are declared here; they are not thread safe, so
//! [`command_layer`] runs on the main thread.

use std::ffi::c_void;

type CfTypeRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: CfTypeRef) -> *const u8;
    fn CFRelease(object: CfTypeRef);
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CfTypeRef;
    fn TISGetInputSourceProperty(source: CfTypeRef, key: CfTypeRef) -> CfTypeRef;
    static kTISPropertyUnicodeKeyLayoutData: CfTypeRef;
    fn LMGetKbdType() -> u8;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn UCKeyTranslate(
        layout: *const c_void,
        key_code: u16,
        key_action: u16,
        modifier_state: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_length: usize,
        actual_length: *mut usize,
        text: *mut u16,
    ) -> i32;
}

const KEY_ACTION_DOWN: u16 = 0;
/// `cmdKey >> 8`: the modifier state `UCKeyTranslate` wants for ⌘ alone.
const COMMAND_STATE: u32 = 1;
const NO_DEAD_KEYS: u32 = 1;
/// Virtual key codes run 0..=127.
const KEY_CODES: u16 = 128;

/// macOS virtual key codes of `a`..=`z` on an ANSI (US) keyboard: the fallback when the layout
/// has no key for a letter.
const ANSI_LETTERS: [u16; 26] = [
    0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6,
];

/// The key code of `letter` (`a`..=`z`) at its US position.
fn ansi_letter(letter: char) -> u16 {
    ANSI_LETTERS[(letter as u8 - b'a') as usize]
}

/// The key code that types `letter` (`a`..=`z`) in `layer`, with the ANSI key as the standard.
pub(crate) fn letter_key_code(layer: &[(u16, char)], letter: char) -> u16 {
    crate::pick_key_code(layer, letter, ansi_letter(letter))
}

/// The current keyboard layout's ⌘ layer: each key code with the one character it types under
/// ⌘ alone. Empty when the layout has no Unicode ('uchr') data. Main thread only.
pub(crate) fn command_layer() -> Vec<(u16, char)> {
    // SAFETY: takes no arguments; the result is a +1 reference (or null) released below.
    let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
    if source.is_null() {
        return Vec::new();
    }
    // SAFETY: `source` is a live input source and the key a framework constant; the data
    // follows the Get rule and lives as long as `source`.
    let data = unsafe { TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) };
    let layer = if data.is_null() {
        Vec::new()
    } else {
        // SAFETY: `data` is a CFData holding 'uchr' bytes, kept alive by `source`.
        let layout = unsafe { CFDataGetBytePtr(data) }.cast::<c_void>();
        // SAFETY: plain call, no arguments.
        let keyboard = u32::from(unsafe { LMGetKbdType() });
        (0..KEY_CODES)
            .filter_map(|code| typed_char(layout, keyboard, code).map(|typed| (code, typed)))
            .collect()
    };
    // SAFETY: `source` came from a Copy function and is released once, after its last use.
    unsafe { CFRelease(source) };
    layer
}

fn typed_char(layout: *const c_void, keyboard: u32, code: u16) -> Option<char> {
    let mut dead_keys = 0u32;
    let mut text = [0u16; 4];
    let mut length = 0usize;
    // SAFETY: `layout` points at valid 'uchr' data; every out-pointer is a local and `text`
    // holds the `max_length` units passed.
    let status = unsafe {
        UCKeyTranslate(
            layout,
            code,
            KEY_ACTION_DOWN,
            COMMAND_STATE,
            keyboard,
            NO_DEAD_KEYS,
            &mut dead_keys,
            text.len(),
            &mut length,
            text.as_mut_ptr(),
        )
    };
    if status != 0 || length != 1 {
        return None;
    }
    char::from_u32(u32::from(text[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_fall_back_to_their_us_keys() {
        assert_eq!(ansi_letter('a'), 0);
        assert_eq!(ansi_letter('v'), 9);
        assert_eq!(ansi_letter('z'), 6);
        assert_eq!(ansi_letter('k'), 40);
        assert_eq!(ansi_letter('s'), 1);
        assert_eq!(ansi_letter('w'), 13);
        assert_eq!(ansi_letter('q'), 12);
        assert_eq!(letter_key_code(&[], 'v'), 9);
        assert_eq!(letter_key_code(&[(47, 'v')], 'v'), 47);
    }

    #[test]
    fn the_current_layout_reads_as_a_layer() {
        let layer = command_layer();
        assert!(!layer.is_empty(), "every Apple layout has 'uchr' data");
        assert!(layer.iter().all(|&(code, _)| code < KEY_CODES));
        assert!(
            layer.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "one entry per key"
        );
    }
}
