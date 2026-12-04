//! The keys as Win32 numbers: a `Hotkey` as `RegisterHotKey`'s modifier flags and virtual key,
//! what its failure code means, and the key presses of a paste (Ctrl+V) and of an Enter as
//! plain data.

use anyhow::anyhow;

use crate::hotkey::{Hotkey, Key, Modifiers};
use crate::{KeySide, ModifierKey, TapInput, TapKey};

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
/// Holding the combination down reports one press, not one per key repeat.
pub const MOD_NOREPEAT: u32 = 0x4000;

pub const VK_RETURN: u16 = 0x0D;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12;
pub const VK_SPACE: u16 = 0x20;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;
pub const VK_F1: u16 = 0x70;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;
/// An unassigned key: pressing it while Alt or Win is held keeps their release from opening
/// the menu bar or the Start menu.
pub const VK_MASK: u16 = 0xE8;
const VK_V: u16 = b'V' as u16;

/// `ERROR_HOTKEY_ALREADY_REGISTERED`: another app (or the system) holds the combination.
pub const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

/// `RegisterHotKey`'s modifier flags for `modifiers` (`command` is the Win key), always with
/// `MOD_NOREPEAT`.
pub fn hotkey_modifiers(modifiers: Modifiers) -> u32 {
    [
        (modifiers.option, MOD_ALT),
        (modifiers.control, MOD_CONTROL),
        (modifiers.shift, MOD_SHIFT),
        (modifiers.command, MOD_WIN),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(MOD_NOREPEAT, |flags, (_, flag)| flags | flag)
}

/// The virtual key of `key`; `None` for a key Windows has no code for. A letter's code is the
/// key that types it in the current layout, as Windows maps letters.
pub fn virtual_key(key: Key) -> Option<u16> {
    match key {
        Key::Letter(c @ 'a'..='z') => Some(c.to_ascii_uppercase() as u16),
        Key::Digit(d @ 0..=9) => Some(u16::from(b'0' + d)),
        Key::Function(n @ 1..=24) => Some(VK_F1 + u16::from(n - 1)),
        Key::Space => Some(VK_SPACE),
        Key::Escape => Some(VK_ESCAPE),
        Key::Letter(_) | Key::Digit(_) | Key::Function(_) | Key::Twice(..) => None,
    }
}

/// What a press or release (`up`) of virtual key `key` is to a double-tap watch: a modifier's
/// left or right key, or the modifier without a side for its unsided code; another key counts
/// only when pressed (`None` for its release).
pub fn tap_input(key: u16, up: bool) -> Option<TapInput> {
    let (left, right) = (Some(KeySide::Left), Some(KeySide::Right));
    let modifier = match key {
        VK_SHIFT => (ModifierKey::Shift, None),
        VK_LSHIFT => (ModifierKey::Shift, left),
        VK_RSHIFT => (ModifierKey::Shift, right),
        VK_CONTROL => (ModifierKey::Control, None),
        VK_LCONTROL => (ModifierKey::Control, left),
        VK_RCONTROL => (ModifierKey::Control, right),
        VK_MENU => (ModifierKey::Option, None),
        VK_LMENU => (ModifierKey::Option, left),
        VK_RMENU => (ModifierKey::Option, right),
        VK_LWIN => (ModifierKey::Command, left),
        VK_RWIN => (ModifierKey::Command, right),
        _ => return (!up).then_some(TapInput::Other),
    };
    Some(if up {
        TapInput::Up(modifier)
    } else {
        TapInput::Down(modifier)
    })
}

/// The virtual keys any of which is down while `key` (as `tap_input` names it) is down; none
/// for Fn.
pub fn tap_key_codes((key, side): TapKey) -> &'static [u16] {
    match (key, side) {
        (ModifierKey::Shift, None) => &[VK_SHIFT],
        (ModifierKey::Shift, Some(KeySide::Left)) => &[VK_LSHIFT],
        (ModifierKey::Shift, Some(KeySide::Right)) => &[VK_RSHIFT],
        (ModifierKey::Control, None) => &[VK_CONTROL],
        (ModifierKey::Control, Some(KeySide::Left)) => &[VK_LCONTROL],
        (ModifierKey::Control, Some(KeySide::Right)) => &[VK_RCONTROL],
        (ModifierKey::Option, None) => &[VK_MENU],
        (ModifierKey::Option, Some(KeySide::Left)) => &[VK_LMENU],
        (ModifierKey::Option, Some(KeySide::Right)) => &[VK_RMENU],
        (ModifierKey::Command, None) => &[VK_LWIN, VK_RWIN],
        (ModifierKey::Command, Some(KeySide::Left)) => &[VK_LWIN],
        (ModifierKey::Command, Some(KeySide::Right)) => &[VK_RWIN],
        // Handled by the keyboard itself: Windows never reports it.
        (ModifierKey::Fn, _) => &[],
    }
}

/// `RegisterHotKey`'s modifier flags and virtual key for `hotkey`.
pub fn hotkey_code(hotkey: Hotkey) -> anyhow::Result<(u32, u32)> {
    let key = virtual_key(hotkey.key)
        .ok_or_else(|| anyhow!("Windows has no key for {:?}", hotkey.key))?;
    Ok((hotkey_modifiers(hotkey.modifiers), u32::from(key)))
}

/// The Win32 error code inside `hresult`: an `HRESULT_FROM_WIN32` value gives its low word, any
/// other value comes back as it is.
pub fn win32_code(hresult: i32) -> u32 {
    let code = hresult as u32;
    if code & 0xFFFF_0000 == 0x8007_0000 {
        code & 0xFFFF
    } else {
        code
    }
}

/// The error of a `RegisterHotKey` that failed with the Win32 error `code`; only a held
/// combination is `HotkeyTaken`.
pub fn register_error(code: u32) -> anyhow::Error {
    if code == ERROR_HOTKEY_ALREADY_REGISTERED {
        crate::HotkeyTaken {
            status: code as i32,
        }
        .into()
    } else {
        anyhow!("cannot register the hotkey (Windows error {code})")
    }
}

/// One synthetic key press or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStroke {
    pub key: u16,
    pub up: bool,
    /// `KEYEVENTF_EXTENDEDKEY`: the right Ctrl and Alt, both Win keys and the media keys.
    pub extended: bool,
}

/// The modifier keys a paste releases first, in the order it releases them: Shift, Alt, Win,
/// Ctrl, each left then right.
pub const HELD_MODIFIERS: [u16; 8] = [
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LMENU,
    VK_RMENU,
    VK_LWIN,
    VK_RWIN,
    VK_LCONTROL,
    VK_RCONTROL,
];

fn extended(key: u16) -> bool {
    matches!(key, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN)
}

fn stroke(key: u16, up: bool) -> KeyStroke {
    KeyStroke {
        key,
        up,
        extended: extended(key),
    }
}

/// The key presses of a paste: the modifiers of `HELD_MODIFIERS` that `held` says are down are
/// released first (an unassigned key is tapped before them while Alt or Win is down), so that
/// they cannot turn Ctrl+V into another shortcut; then Ctrl+V. The released modifiers are not
/// pressed again: a key the user lets go meanwhile would stay down.
pub fn paste_strokes(held: impl Fn(u16) -> bool) -> Vec<KeyStroke> {
    released_then(
        held,
        &[
            stroke(VK_CONTROL, false),
            stroke(VK_V, false),
            stroke(VK_V, true),
            stroke(VK_CONTROL, true),
        ],
    )
}

/// The key presses of an Enter: the held modifiers released as for a paste (Shift+Enter or
/// Ctrl+Enter mean something else in many apps), then Enter.
pub fn enter_strokes(held: impl Fn(u16) -> bool) -> Vec<KeyStroke> {
    released_then(held, &[stroke(VK_RETURN, false), stroke(VK_RETURN, true)])
}

fn released_then(held: impl Fn(u16) -> bool, keys: &[KeyStroke]) -> Vec<KeyStroke> {
    let held: Vec<u16> = HELD_MODIFIERS
        .into_iter()
        .filter(|&key| held(key))
        .collect();
    let mask = held
        .iter()
        .any(|&key| matches!(key, VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN));
    let mask = mask
        .then(|| [stroke(VK_MASK, false), stroke(VK_MASK, true)])
        .into_iter()
        .flatten();
    let releases = held.into_iter().map(|key| stroke(key, true));
    mask.chain(releases).chain(keys.iter().copied()).collect()
}

/// Whether the app of `own_pid` still has the focus, given the process of the foreground window
/// (`None`: no foreground window).
pub fn focus_is_ours(foreground_pid: Option<u32>, own_pid: u32) -> bool {
    // No foreground window is the hand-off after the popover hides: a paste now would reach no
    // one, so wait for the next app (the caller's wait is bounded).
    foreground_pid.is_none_or(|pid| pid == own_pid)
}

/// What a process's token says of its elevation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Elevated(bool),
    /// The token is closed to us, as a higher integrity level's is.
    Closed,
}

/// Whether Windows would drop our synthetic keys for the foreground process (`target`, `None`
/// when it cannot be opened): it runs elevated, or keeps its token from us, while we (`ours`)
/// are known not to. Anything unknown is tried.
pub fn keys_dropped(ours: Option<Token>, target: Option<Token>) -> bool {
    ours == Some(Token::Elevated(false))
        && matches!(target, Some(Token::Elevated(true) | Token::Closed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_dropped_only_from_a_known_unelevated_app_into_a_higher_one() {
        use Token::{Closed, Elevated};
        let plain = Some(Elevated(false));
        assert!(
            keys_dropped(plain, Some(Elevated(true))),
            "into an elevated app"
        );
        assert!(keys_dropped(plain, Some(Closed)), "into a closed token");
        assert!(
            !keys_dropped(plain, Some(Elevated(false))),
            "between plain apps"
        );
        assert!(
            !keys_dropped(plain, None),
            "a target we cannot open is tried"
        );
        for target in [
            Some(Elevated(true)),
            Some(Closed),
            Some(Elevated(false)),
            None,
        ] {
            assert!(
                !keys_dropped(Some(Elevated(true)), target),
                "an elevated Toolcrab reaches {target:?}"
            );
            assert!(!keys_dropped(Some(Closed), target), "our own token unread");
            assert!(!keys_dropped(None, target), "our own token unknown");
        }
    }

    fn hotkey(text: &str) -> Hotkey {
        Hotkey::parse(text).unwrap().unwrap()
    }

    #[test]
    fn an_enter_releases_the_held_modifiers_first_and_is_never_extended() {
        let enter = [(VK_RETURN, false), (VK_RETURN, true)];
        let plain = enter_strokes(|_| false);
        assert_eq!(
            plain.iter().map(|s| (s.key, s.up)).collect::<Vec<_>>(),
            enter
        );
        assert!(plain.iter().all(|s| !s.extended));
        let shifted = enter_strokes(|key| key == VK_LSHIFT);
        assert_eq!(
            shifted.iter().map(|s| (s.key, s.up)).collect::<Vec<_>>(),
            [(VK_LSHIFT, true), enter[0], enter[1]]
        );
        let alt = enter_strokes(|key| key == VK_LMENU);
        assert_eq!(
            alt[0].key, VK_MASK,
            "Alt's release must not open the menu bar"
        );
        assert_eq!(alt.len(), 5);
    }

    #[test]
    fn every_modifier_alone_and_together_and_always_no_repeat() {
        for (text, flags) in [
            ("f5", 0),
            ("alt+v", MOD_ALT),
            ("ctrl+v", MOD_CONTROL),
            ("shift+f5", MOD_SHIFT),
            ("win+v", MOD_WIN),
            ("cmd+v", MOD_WIN),
            ("alt+shift+v", MOD_ALT | MOD_SHIFT),
            ("ctrl+alt+shift+v", MOD_CONTROL | MOD_ALT | MOD_SHIFT),
            ("ctrl+opt+cmd+v", MOD_CONTROL | MOD_ALT | MOD_WIN),
            (
                "ctrl+alt+shift+win+v",
                MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_WIN,
            ),
        ] {
            assert_eq!(
                hotkey_modifiers(hotkey(text).modifiers),
                flags | MOD_NOREPEAT,
                "{text}"
            );
        }
        assert_eq!(hotkey_modifiers(Modifiers::default()), MOD_NOREPEAT);
    }

    #[test]
    fn virtual_keys_at_the_ends_and_in_the_middle_of_each_range() {
        for (key, code) in [
            (Key::Letter('a'), 0x41),
            (Key::Letter('m'), 0x4D),
            (Key::Letter('v'), 0x56),
            (Key::Letter('z'), 0x5A),
            (Key::Digit(0), 0x30),
            (Key::Digit(5), 0x35),
            (Key::Digit(9), 0x39),
            (Key::Function(1), 0x70),
            (Key::Function(12), 0x7B),
            (Key::Function(20), 0x83),
            (Key::Function(24), 0x87),
            (Key::Space, 0x20),
            (Key::Escape, 0x1B),
        ] {
            assert_eq!(virtual_key(key), Some(code), "{key:?}");
        }
    }

    #[test]
    fn each_modifier_code_names_its_side_and_other_keys_count_only_pressed() {
        let (left, right) = (Some(KeySide::Left), Some(KeySide::Right));
        for (code, key) in [
            (VK_SHIFT, (ModifierKey::Shift, None)),
            (VK_LSHIFT, (ModifierKey::Shift, left)),
            (VK_RSHIFT, (ModifierKey::Shift, right)),
            (VK_CONTROL, (ModifierKey::Control, None)),
            (VK_LCONTROL, (ModifierKey::Control, left)),
            (VK_RCONTROL, (ModifierKey::Control, right)),
            (VK_MENU, (ModifierKey::Option, None)),
            (VK_LMENU, (ModifierKey::Option, left)),
            (VK_RMENU, (ModifierKey::Option, right)),
            (VK_LWIN, (ModifierKey::Command, left)),
            (VK_RWIN, (ModifierKey::Command, right)),
        ] {
            assert_eq!(
                tap_input(code, false),
                Some(TapInput::Down(key)),
                "{code:#x}"
            );
            assert_eq!(tap_input(code, true), Some(TapInput::Up(key)), "{code:#x}");
            assert!(tap_key_codes(key).contains(&code), "{code:#x} reads back");
        }
        assert_eq!(
            tap_key_codes((ModifierKey::Command, None)),
            [VK_LWIN, VK_RWIN],
            "Windows has no unsided Win key"
        );
        for code in [
            0x00, 0x0F, 0x13, 0x41, VK_SPACE, VK_F1, 0x5D, 0x9F, 0xA6, VK_MASK, 0xFF,
        ] {
            assert_eq!(tap_input(code, false), Some(TapInput::Other), "{code:#x}");
            assert_eq!(tap_input(code, true), None, "{code:#x}");
        }
    }

    #[test]
    fn a_key_without_a_windows_code_is_refused() {
        for key in [
            Key::Twice(ModifierKey::Control, None),
            Key::Twice(ModifierKey::Command, Some(KeySide::Right)),
            Key::Letter('A'),
            Key::Letter('ж'),
            Key::Letter('1'),
            Key::Digit(10),
            Key::Function(0),
            Key::Function(25),
        ] {
            assert_eq!(virtual_key(key), None, "{key:?}");
            let refused = hotkey_code(Hotkey {
                modifiers: Modifiers::default(),
                key,
            });
            assert!(refused.is_err(), "{key:?}");
        }
        assert_eq!(
            hotkey_code(hotkey("ctrl+alt+shift+v")).unwrap(),
            (MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x56)
        );
    }

    #[test]
    fn only_an_already_registered_hotkey_is_taken() {
        for code in [1409, 1408, 1410, 0, 5, 87, u32::MAX] {
            let error = register_error(code);
            assert_eq!(
                error.downcast_ref::<crate::HotkeyTaken>().is_some(),
                code == 1409,
                "{code}"
            );
        }
        assert_eq!(
            register_error(1409).to_string(),
            "the hotkey is not available, another app may use it (error 1409)"
        );
        assert_eq!(
            register_error(87).to_string(),
            "cannot register the hotkey (Windows error 87)"
        );
    }

    #[test]
    fn the_win32_code_comes_out_of_an_hresult() {
        assert_eq!(win32_code(0x8007_0581_u32 as i32), 1409);
        assert_eq!(win32_code(0x8007_0000_u32 as i32), 0);
        assert_eq!(win32_code(0x8007_FFFF_u32 as i32), 0xFFFF);
        assert_eq!(win32_code(1409), 1409, "a bare code stays");
        assert_eq!(
            win32_code(0x8000_4005_u32 as i32),
            0x8000_4005,
            "E_FAIL is no Win32 code"
        );
        assert_eq!(
            win32_code(0x8008_0581_u32 as i32),
            0x8008_0581,
            "another facility"
        );
    }

    fn keys(strokes: &[KeyStroke]) -> Vec<(u16, bool)> {
        strokes.iter().map(|s| (s.key, s.up)).collect()
    }

    const PASTE: [(u16, bool); 4] = [
        (VK_CONTROL, false),
        (VK_V, false),
        (VK_V, true),
        (VK_CONTROL, true),
    ];

    #[test]
    fn nothing_held_is_only_ctrl_v() {
        let strokes = paste_strokes(|_| false);
        assert_eq!(keys(&strokes), PASTE);
        assert!(strokes.iter().all(|s| !s.extended));
    }

    #[test]
    fn a_held_shift_or_ctrl_is_released_first_without_the_mask_key() {
        let strokes = paste_strokes(|key| key == VK_LSHIFT || key == VK_RCONTROL);
        let mut want = vec![(VK_LSHIFT, true), (VK_RCONTROL, true)];
        want.extend(PASTE);
        assert_eq!(keys(&strokes), want);
        assert!(strokes[1].extended, "right Ctrl is an extended key");
        assert!(!strokes[0].extended);
    }

    #[test]
    fn a_held_alt_or_win_gets_the_mask_key_before_its_release() {
        for held in [VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN] {
            let strokes = paste_strokes(|key| key == held);
            let mut want = vec![(VK_MASK, false), (VK_MASK, true), (held, true)];
            want.extend(PASTE);
            assert_eq!(keys(&strokes), want, "{held:#x}");
            assert_eq!(strokes[2].extended, held != VK_LMENU, "{held:#x}");
        }
    }

    #[test]
    fn every_modifier_held_is_released_shift_alt_win_ctrl_once_each() {
        let strokes = paste_strokes(|_| true);
        let mut want = vec![(VK_MASK, false), (VK_MASK, true)];
        want.extend(HELD_MODIFIERS.map(|key| (key, true)));
        want.extend(PASTE);
        assert_eq!(keys(&strokes), want);
        assert!(
            !strokes
                .iter()
                .any(|s| !s.up && HELD_MODIFIERS.contains(&s.key)),
            "none pressed again"
        );
    }

    #[test]
    fn keys_outside_the_modifier_list_are_never_asked_about_or_released() {
        let asked = std::cell::RefCell::new(Vec::new());
        let strokes = paste_strokes(|key| {
            asked.borrow_mut().push(key);
            matches!(key, 0x10 | 0x12) // VK_SHIFT, VK_MENU: not sided
        });
        assert_eq!(*asked.borrow(), HELD_MODIFIERS, "the sided keys only");
        assert_eq!(keys(&strokes), PASTE);
    }

    #[test]
    fn no_foreground_window_or_our_own_is_still_ours_another_app_is_not() {
        assert!(focus_is_ours(None, 42), "no foreground window: wait");
        assert!(focus_is_ours(Some(42), 42));
        assert!(!focus_is_ours(Some(43), 42));
        assert!(!focus_is_ours(Some(0), 42), "the idle process");
        assert!(!focus_is_ours(Some(u32::MAX), 42));
    }
}
