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
pub(crate) fn ansi_letter(letter: char) -> u16 {
    ANSI_LETTERS[(letter as u8 - b'a') as usize]
}

/// The key code that types `letter` (`a`..=`z`) in `layer` (key code → character, one layout
/// layer). Several keys typing it: the ANSI key when it is one of them, else the lowest code.
/// No key typing it (or an empty layer): the ANSI key.
pub(crate) fn letter_key_code(layer: &[(u16, char)], letter: char) -> u16 {
    let ansi = ansi_letter(letter);
    layer
        .iter()
        .filter(|&&(_, typed)| typed == letter)
        .map(|&(code, _)| code)
        .min_by_key(|&code| (code != ansi, code))
        .unwrap_or(ansi)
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

    #[rustfmt::skip]
    const US: &[(u16, char)] = &[
        (0, 'a'), (1, 's'), (2, 'd'), (3, 'f'), (4, 'h'), (5, 'g'), (6, 'z'), (7, 'x'), (8, 'c'),
        (9, 'v'), (11, 'b'), (12, 'q'), (13, 'w'), (14, 'e'), (15, 'r'), (16, 'y'), (17, 't'),
        (31, 'o'), (32, 'u'), (34, 'i'), (35, 'p'), (37, 'l'), (38, 'j'), (40, 'k'), (45, 'n'),
        (46, 'm'), (49, ' '),
    ];
    #[rustfmt::skip]
    const DVORAK: &[(u16, char)] = &[
        (0, 'a'), (1, 'o'), (2, 'e'), (3, 'u'), (4, 'd'), (5, 'i'), (7, 'q'), (8, 'j'), (9, 'k'),
        (11, 'x'), (15, 'p'), (16, 'f'), (17, 'y'), (31, 'r'), (32, 'g'), (34, 'c'), (35, 'l'),
        (37, 'n'), (38, 'h'), (40, 't'), (41, 's'), (43, 'w'), (44, 'z'), (45, 'b'), (46, 'm'),
        (47, 'v'), (49, ' '),
    ];
    #[rustfmt::skip]
    const AZERTY: &[(u16, char)] = &[
        (0, 'q'), (1, 's'), (2, 'd'), (3, 'f'), (4, 'h'), (5, 'g'), (6, 'w'), (7, 'x'), (8, 'c'),
        (9, 'v'), (11, 'b'), (12, 'a'), (13, 'z'), (14, 'e'), (15, 'r'), (16, 'y'), (17, 't'),
        (31, 'o'), (32, 'u'), (34, 'i'), (35, 'p'), (37, 'l'), (38, 'j'), (40, 'k'), (41, 'm'),
        (45, 'n'), (49, ' '),
    ];
    /// Russian without ⌘: no Latin letters at all.
    #[rustfmt::skip]
    const CYRILLIC: &[(u16, char)] = &[
        (0, 'ф'), (1, 'ы'), (2, 'в'), (3, 'а'), (4, 'р'), (5, 'п'), (6, 'я'), (7, 'ч'), (8, 'с'),
        (9, 'м'), (11, 'и'), (12, 'й'), (13, 'ц'), (14, 'у'), (15, 'к'), (16, 'н'), (17, 'е'),
        (31, 'щ'), (32, 'г'), (34, 'ш'), (35, 'з'), (37, 'д'), (38, 'о'), (40, 'л'), (45, 'т'),
        (46, 'ь'), (47, 'ю'), (49, ' '),
    ];

    #[test]
    fn qwerty_keeps_the_ansi_keys() {
        assert_eq!(letter_key_code(US, 'v'), 9);
        assert_eq!(letter_key_code(US, 'a'), 0);
        assert_eq!(letter_key_code(US, 'z'), 6);
    }

    #[test]
    fn dvorak_moves_the_letters() {
        assert_eq!(letter_key_code(DVORAK, 'v'), 47);
        assert_eq!(letter_key_code(DVORAK, 'k'), 9);
        assert_eq!(letter_key_code(DVORAK, 's'), 41);
        assert_eq!(letter_key_code(DVORAK, 'a'), 0, "a stays");
    }

    #[test]
    fn azerty_moves_only_some_letters() {
        assert_eq!(letter_key_code(AZERTY, 'v'), 9);
        assert_eq!(letter_key_code(AZERTY, 'a'), 12);
        assert_eq!(letter_key_code(AZERTY, 'q'), 0);
        assert_eq!(letter_key_code(AZERTY, 'm'), 41);
    }

    #[test]
    fn a_layer_without_the_letter_falls_back_to_ansi() {
        assert_eq!(letter_key_code(CYRILLIC, 'v'), 9);
        assert_eq!(letter_key_code(CYRILLIC, 'z'), 6);
        let without_w: Vec<_> = AZERTY.iter().copied().filter(|&(_, c)| c != 'w').collect();
        assert_eq!(letter_key_code(&without_w, 'w'), 13);
    }

    #[test]
    fn an_empty_layer_falls_back_to_ansi() {
        assert_eq!(letter_key_code(&[], 'v'), 9);
        assert_eq!(letter_key_code(&[], 'a'), 0);
        assert_eq!(letter_key_code(&[], 'z'), 6);
    }

    #[test]
    fn two_keys_typing_the_letter() {
        assert_eq!(
            letter_key_code(&[(47, 'v'), (9, 'v')], 'v'),
            9,
            "the ANSI key wins"
        );
        assert_eq!(
            letter_key_code(&[(47, 'v'), (30, 'v')], 'v'),
            30,
            "else the lowest"
        );
        assert_eq!(
            letter_key_code(&[(127, 'v'), (0, 'v')], 'v'),
            0,
            "boundaries"
        );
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

    #[test]
    fn only_the_exact_letter_counts() {
        assert_eq!(
            letter_key_code(&[(47, 'V')], 'v'),
            9,
            "uppercase is ⌘⇧, not ⌘"
        );
        assert_eq!(letter_key_code(&[(47, 'м')], 'v'), 9);
    }
}
