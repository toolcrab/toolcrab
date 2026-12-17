//! The plain rules of the key and app watches (`watches`): which key event of the keyboard hook
//! is a key-down a watch hears, whether it is a repeat, which of Toolcrab's own key events are
//! left out, and which foreground change counts as another app becoming active.

use super::keys::{
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};

/// The `dwExtraInfo` Toolcrab puts on each key event it sends (`paste::send_strokes`), so its
/// own paste does not count as typing; other programs' sent keys, such as an on-screen keyboard
/// or a voice-typing tool, still count.
pub const OWN_INPUT: usize = 0x7463_7262;

/// `VK_CAPITAL`: like the modifiers it changes a state, not text (macOS tells it apart too).
const VK_CAPITAL: u16 = 0x14;

/// The longest gap between two downs of a key held down: the system's longest repeat delay is
/// one second. A down of a key still down after a longer gap is a new press whose release went
/// unseen (the hook misses keys on the secure desktop, such as at Ctrl+Alt+Del).
const HELD_GAP_MS: u32 = 1_500;

/// The window classes the shell brings to the front only for a moment while the user switches
/// (Alt+Tab, Win+Tab, a staging window): the app chosen there becomes active right after.
const PASSING_CLASSES: [&str; 3] = [
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
];

/// `OBJID_WINDOW`: a foreground event about the window itself.
const OBJID_WINDOW: i32 = 0;

/// A key-down: the key-down watch hears each one, repeats included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDown {
    pub escape: bool,
    pub repeat: bool,
}

impl KeyDown {
    /// Whether the Escape watch hears it: an Escape that is no repeat.
    pub fn for_escape(self) -> bool {
        self.escape && !self.repeat
    }
}

/// The keys down now, as the hook saw them, with the time of each one's last down.
#[derive(Debug, Default)]
pub struct KeyState {
    down: std::collections::HashMap<u16, u32>,
}

impl KeyState {
    /// Takes one event of the hook: virtual key `key`, released or not, its `extra_info`, at
    /// `time` milliseconds (the event's clock, which wraps). The key-down it is, if any: a
    /// release, a modifier and a key Toolcrab sent are none.
    pub fn feed(&mut self, key: u16, up: bool, extra_info: usize, time: u32) -> Option<KeyDown> {
        if extra_info == OWN_INPUT {
            return None;
        }
        if up {
            self.down.remove(&key);
            return None;
        }
        let before = self.down.insert(key, time);
        if is_modifier(key) {
            return None;
        }
        let repeat = before.is_some_and(|at| time.wrapping_sub(at) <= HELD_GAP_MS);
        Some(KeyDown {
            escape: key == VK_ESCAPE,
            repeat,
        })
    }
}

/// Whether `key` changes a state only: Shift, Ctrl, Alt, Windows and Caps Lock, either side.
fn is_modifier(key: u16) -> bool {
    matches!(
        key,
        VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | VK_CAPITAL
            | VK_LWIN
            | VK_RWIN
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_LMENU
            | VK_RMENU
    )
}

/// Whether a foreground event (`EVENT_SYSTEM_FOREGROUND`, of a process other than Toolcrab) for
/// object `object` of a window, if any, of class `class` tells that another app became active.
pub fn activation_counts(window: bool, object: i32, class: &str) -> bool {
    window && object == OBJID_WINDOW && !PASSING_CLASSES.contains(&class)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 0x41;

    fn down(escape: bool, repeat: bool) -> Option<KeyDown> {
        Some(KeyDown { escape, repeat })
    }

    #[test]
    fn a_press_is_a_key_down_and_its_release_is_none() {
        let mut keys = KeyState::default();
        assert_eq!(keys.feed(A, false, 0, 100), down(false, false));
        assert_eq!(keys.feed(A, true, 0, 150), None);
        assert_eq!(
            keys.feed(A, false, 0, 200),
            down(false, false),
            "a new press"
        );
    }

    #[test]
    fn a_held_key_repeats_until_its_release() {
        let mut keys = KeyState::default();
        keys.feed(A, false, 0, 0);
        assert_eq!(
            keys.feed(A, false, 0, 500),
            down(false, true),
            "the first repeat"
        );
        assert_eq!(keys.feed(A, false, 0, 533), down(false, true));
        keys.feed(A, true, 0, 540);
        assert_eq!(keys.feed(A, false, 0, 560), down(false, false));
    }

    #[test]
    fn a_down_after_the_longest_repeat_gap_is_a_new_press() {
        let mut keys = KeyState::default();
        keys.feed(VK_ESCAPE, false, 0, 1_000);
        assert_eq!(
            keys.feed(VK_ESCAPE, false, 0, 1_000 + HELD_GAP_MS),
            down(true, true),
            "at the gap: still held"
        );
        assert_eq!(
            keys.feed(VK_ESCAPE, false, 0, 1_001 + 2 * HELD_GAP_MS),
            down(true, false),
            "past the gap: its release went unseen"
        );
    }

    #[test]
    fn the_event_clock_wrapping_keeps_a_repeat_a_repeat() {
        let mut keys = KeyState::default();
        keys.feed(A, false, 0, u32::MAX - 10);
        assert_eq!(keys.feed(A, false, 0, 20), down(false, true));
    }

    #[test]
    fn keys_are_told_apart() {
        let mut keys = KeyState::default();
        keys.feed(A, false, 0, 0);
        assert_eq!(keys.feed(VK_ESCAPE, false, 0, 10), down(true, false));
        assert_eq!(
            keys.feed(A, false, 0, 20),
            down(false, true),
            "A is still held"
        );
    }

    #[test]
    fn modifiers_alone_are_no_key_down_but_a_key_with_them_is() {
        let mut keys = KeyState::default();
        for modifier in [
            VK_SHIFT,
            VK_CONTROL,
            VK_MENU,
            VK_CAPITAL,
            VK_LWIN,
            VK_RWIN,
            VK_LSHIFT,
            VK_RSHIFT,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_LMENU,
            VK_RMENU,
        ] {
            assert_eq!(keys.feed(modifier, false, 0, 0), None, "{modifier:#x}");
        }
        assert_eq!(keys.feed(A, false, 0, 1), down(false, false), "Ctrl+A");
    }

    #[test]
    fn toolcrabs_own_keys_are_left_out_and_others_sent_keys_count() {
        let mut keys = KeyState::default();
        assert_eq!(keys.feed(A, false, OWN_INPUT, 0), None);
        assert_eq!(keys.feed(A, true, OWN_INPUT, 1), None);
        assert_eq!(
            keys.feed(A, false, 1, 2),
            down(false, false),
            "another program's"
        );
        assert_eq!(keys.feed(A, true, OWN_INPUT, 3), None);
        assert_eq!(
            keys.feed(A, false, 0, 4),
            down(false, true),
            "our own release does not end the person's hold"
        );
    }

    #[test]
    fn the_escape_watch_hears_only_an_escape_that_is_no_repeat() {
        assert!(
            KeyDown {
                escape: true,
                repeat: false
            }
            .for_escape()
        );
        assert!(
            !KeyDown {
                escape: true,
                repeat: true
            }
            .for_escape()
        );
        assert!(
            !KeyDown {
                escape: false,
                repeat: false
            }
            .for_escape()
        );
    }

    #[test]
    fn an_activation_counts_for_a_window_that_is_no_passing_shell_window() {
        assert!(activation_counts(true, OBJID_WINDOW, "Notepad"));
        assert!(
            activation_counts(true, OBJID_WINDOW, "Shell_TrayWnd"),
            "the taskbar"
        );
        assert!(
            !activation_counts(false, OBJID_WINDOW, "Notepad"),
            "no window"
        );
        assert!(
            !activation_counts(true, -4, "Notepad"),
            "about a part of it"
        );
        for class in PASSING_CLASSES {
            assert!(!activation_counts(true, OBJID_WINDOW, class), "{class}");
        }
    }
}
