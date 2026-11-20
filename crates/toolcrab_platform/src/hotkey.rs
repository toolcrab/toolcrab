//! System-wide hotkeys: the portable description and its text form (`"cmd+shift+v"`).

/// Modifier keys held with the hotkey.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

/// One modifier key on its own (held while doing something else, like hovering).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModifierKey {
    Option,
    Control,
    Command,
    Shift,
    Fn,
}

/// The main key. A letter names what the key types with ⌘ in the current keyboard layout;
/// digits, function keys and space are fixed positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// `a`..=`z`.
    Letter(char),
    /// `0`..=`9`.
    Digit(u8),
    /// F1..=F20.
    Function(u8),
    Space,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: Modifiers,
    pub key: Key,
}

impl Hotkey {
    /// Parses `"cmd+shift+v"`: modifiers and one key joined by `+`, any order and case.
    /// Modifiers: `cmd`/`command` (also `super`, `win`, `meta`: the same key on Linux and
    /// Windows), `primary` (`cmd` on macOS, `ctrl` elsewhere), `shift`, `opt`/`option`/`alt`,
    /// `ctrl`/`control`. Keys:
    /// letters, digits, `f1`..`f20`, `space`. An empty (or blank) text means "no hotkey" and
    /// gives `Ok(None)`.
    ///
    /// A letter, digit or space needs Command, Option or Control: alone or with only Shift it
    /// would take over normal typing everywhere. Function keys may stand alone.
    pub fn parse(text: &str) -> Result<Option<Hotkey>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let mut modifiers = Modifiers::default();
        let mut key = None;
        for part in text.split('+') {
            let part = part.trim().to_ascii_lowercase();
            if part.is_empty() {
                return Err(format!("`{text}` has an empty part around `+`"));
            }
            let flag = match part.as_str() {
                "cmd" | "command" | "super" | "win" | "meta" => Some(&mut modifiers.command),
                "primary" if cfg!(target_os = "macos") => Some(&mut modifiers.command),
                "primary" => Some(&mut modifiers.control),
                "shift" => Some(&mut modifiers.shift),
                "opt" | "option" | "alt" => Some(&mut modifiers.option),
                "ctrl" | "control" => Some(&mut modifiers.control),
                _ => None,
            };
            if let Some(flag) = flag {
                if *flag {
                    return Err(format!("`{text}` names the modifier `{part}` twice"));
                }
                *flag = true;
                continue;
            }
            if key.is_some() {
                return Err(format!("`{text}` has more than one key"));
            }
            key =
                Some(parse_key(&part).ok_or_else(|| format!("unknown key `{part}` in `{text}`"))?);
        }
        let Some(key) = key else {
            return Err(format!("`{text}` has no key, only modifiers"));
        };
        let strong_modifier = modifiers.command || modifiers.option || modifiers.control;
        if !strong_modifier && !matches!(key, Key::Function(_)) {
            return Err(format!(
                "`{text}` needs cmd, opt or ctrl: it would take over typing"
            ));
        }
        Ok(Some(Hotkey { modifiers, key }))
    }
}

/// The system refused a hotkey because another app (or the system) holds the combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyTaken {
    /// The OS's own error code.
    pub status: i32,
}

impl std::fmt::Display for HotkeyTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the hotkey is not available, another app may use it (error {})",
            self.status
        )
    }
}

impl std::error::Error for HotkeyTaken {}

fn parse_key(part: &str) -> Option<Key> {
    if part == "space" {
        return Some(Key::Space);
    }
    let mut chars = part.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return match c {
            'a'..='z' => Some(Key::Letter(c)),
            '0'..='9' => Some(Key::Digit(c as u8 - b'0')),
            _ => None,
        };
    }
    let number: u8 = part.strip_prefix('f')?.parse().ok()?;
    (1..=20).contains(&number).then_some(Key::Function(number))
}

/// The key code that types `letter` in `layer` (key code → character, one layout layer).
/// Several keys typing it: `standard` when it is one of them, else the lowest code. No key
/// typing it (or an empty layer): `standard`.
pub fn pick_key_code<C: Copy + Ord>(layer: &[(C, char)], letter: char, standard: C) -> C {
    layer
        .iter()
        .filter(|&&(_, typed)| typed == letter)
        .map(|&(code, _)| code)
        .min_by_key(|&code| (code != standard, code))
        .unwrap_or(standard)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Hotkey {
        Hotkey::parse(text)
            .unwrap_or_else(|e| panic!("{text}: {e}"))
            .unwrap_or_else(|| panic!("{text}: no hotkey"))
    }

    fn mods(command: bool, shift: bool, option: bool, control: bool) -> Modifiers {
        Modifiers {
            command,
            shift,
            option,
            control,
        }
    }

    #[test]
    fn super_win_and_meta_name_cmd_and_primary_is_the_platform_key() {
        for text in [
            "super+shift+v",
            "win+shift+v",
            "META+shift+v",
            "command+shift+v",
        ] {
            assert_eq!(parsed(text), parsed("cmd+shift+v"), "{text}");
        }
        let primary = parsed("primary+shift+v");
        if cfg!(target_os = "macos") {
            assert_eq!(primary, parsed("cmd+shift+v"));
        } else {
            assert_eq!(primary, parsed("ctrl+shift+v"));
        }
        assert!(Hotkey::parse("super+cmd+v").is_err(), "the same key twice");
        let twice = if cfg!(target_os = "macos") {
            "primary+cmd+v"
        } else {
            "primary+ctrl+v"
        };
        assert!(Hotkey::parse(twice).is_err(), "{twice}");
        assert!(
            Hotkey::parse("primary+v").unwrap().is_some(),
            "strong enough alone"
        );
        assert_eq!(
            parsed("ctrl+opt+cmd+v"),
            parsed("ctrl+alt+super+v"),
            "the default reads on every OS"
        );
    }

    #[test]
    fn a_taken_hotkey_is_a_typed_error_with_the_old_message() {
        let error = anyhow::Error::new(HotkeyTaken { status: -9878 });
        assert_eq!(
            error.to_string(),
            "the hotkey is not available, another app may use it (error -9878)"
        );
        assert!(error.downcast_ref::<HotkeyTaken>().is_some());
    }

    #[test]
    fn default_hotkey() {
        assert_eq!(
            parsed("cmd+shift+v"),
            Hotkey {
                modifiers: mods(true, true, false, false),
                key: Key::Letter('v')
            }
        );
    }

    #[test]
    fn order_case_and_spaces_do_not_matter() {
        let want = parsed("cmd+shift+v");
        for text in [
            "shift+cmd+v",
            "V+Shift+CMD",
            "  cmd + shift + v  ",
            "COMMAND+SHIFT+V",
        ] {
            assert_eq!(parsed(text), want, "{text}");
        }
    }

    #[test]
    fn modifier_aliases() {
        for (text, want) in [
            ("cmd+a", mods(true, false, false, false)),
            ("command+a", mods(true, false, false, false)),
            ("opt+a", mods(false, false, true, false)),
            ("alt+a", mods(false, false, true, false)),
            ("option+a", mods(false, false, true, false)),
            ("ctrl+a", mods(false, false, false, true)),
            ("control+a", mods(false, false, false, true)),
            ("cmd+opt+ctrl+shift+a", mods(true, true, true, true)),
        ] {
            assert_eq!(parsed(text).modifiers, want, "{text}");
        }
    }

    #[test]
    fn keys() {
        for (text, key) in [
            ("cmd+a", Key::Letter('a')),
            ("cmd+z", Key::Letter('z')),
            ("cmd+0", Key::Digit(0)),
            ("cmd+9", Key::Digit(9)),
            ("cmd+f1", Key::Function(1)),
            ("cmd+F12", Key::Function(12)),
            ("cmd+f20", Key::Function(20)),
            ("opt+space", Key::Space),
            ("opt+SPACE", Key::Space),
        ] {
            assert_eq!(parsed(text).key, key, "{text}");
        }
    }

    #[test]
    fn function_keys_may_stand_alone() {
        assert_eq!(parsed("f5").modifiers, Modifiers::default());
        assert_eq!(
            parsed("shift+f5").modifiers,
            mods(false, true, false, false)
        );
    }

    #[test]
    fn empty_text_means_no_hotkey() {
        assert_eq!(Hotkey::parse(""), Ok(None));
        assert_eq!(Hotkey::parse("   "), Ok(None));
    }

    #[test]
    fn rejected() {
        for (text, message) in [
            ("v", "`v` needs cmd, opt or ctrl: it would take over typing"),
            (
                "shift+v",
                "`shift+v` needs cmd, opt or ctrl: it would take over typing",
            ),
            (
                "space",
                "`space` needs cmd, opt or ctrl: it would take over typing",
            ),
            (
                "shift+1",
                "`shift+1` needs cmd, opt or ctrl: it would take over typing",
            ),
            ("cmd+cmd+v", "`cmd+cmd+v` names the modifier `cmd` twice"),
            (
                "cmd+command+v",
                "`cmd+command+v` names the modifier `command` twice",
            ),
            ("alt+opt+v", "`alt+opt+v` names the modifier `opt` twice"),
            ("cmd+shift", "`cmd+shift` has no key, only modifiers"),
            ("cmd", "`cmd` has no key, only modifiers"),
            ("cmd+v+b", "`cmd+v+b` has more than one key"),
            ("cmd+", "`cmd+` has an empty part around `+`"),
            ("+cmd+v", "`+cmd+v` has an empty part around `+`"),
            ("cmd++v", "`cmd++v` has an empty part around `+`"),
            ("+", "`+` has an empty part around `+`"),
            ("cmd+enter", "unknown key `enter` in `cmd+enter`"),
            ("cmd+f0", "unknown key `f0` in `cmd+f0`"),
            ("cmd+f21", "unknown key `f21` in `cmd+f21`"),
            ("cmd+ж", "unknown key `ж` in `cmd+ж`"),
            ("cmd+é", "unknown key `é` in `cmd+é`"),
            ("cmd+;", "unknown key `;` in `cmd+;`"),
            ("hyper+v", "unknown key `hyper` in `hyper+v`"),
        ] {
            assert_eq!(Hotkey::parse(text), Err(message.to_string()), "{text}");
        }
    }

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
    fn qwerty_keeps_the_standard_keys() {
        assert_eq!(pick_key_code(US, 'v', 9), 9);
        assert_eq!(pick_key_code(US, 'a', 0), 0);
        assert_eq!(pick_key_code(US, 'z', 6), 6);
    }

    #[test]
    fn dvorak_moves_the_letters() {
        assert_eq!(pick_key_code(DVORAK, 'v', 9), 47);
        assert_eq!(pick_key_code(DVORAK, 'k', 40), 9);
        assert_eq!(pick_key_code(DVORAK, 's', 1), 41);
        assert_eq!(pick_key_code(DVORAK, 'a', 0), 0, "a stays");
    }

    #[test]
    fn azerty_moves_only_some_letters() {
        assert_eq!(pick_key_code(AZERTY, 'v', 9), 9);
        assert_eq!(pick_key_code(AZERTY, 'a', 0), 12);
        assert_eq!(pick_key_code(AZERTY, 'q', 12), 0);
        assert_eq!(pick_key_code(AZERTY, 'm', 46), 41);
    }

    #[test]
    fn a_layer_without_the_letter_falls_back_to_the_standard_key() {
        assert_eq!(pick_key_code(CYRILLIC, 'v', 9), 9);
        assert_eq!(pick_key_code(CYRILLIC, 'z', 6), 6);
        let without_w: Vec<_> = AZERTY.iter().copied().filter(|&(_, c)| c != 'w').collect();
        assert_eq!(pick_key_code(&without_w, 'w', 13), 13);
    }

    #[test]
    fn an_empty_layer_falls_back_to_the_standard_key() {
        assert_eq!(pick_key_code(&[], 'v', 9), 9);
        assert_eq!(pick_key_code(&[], 'a', 0), 0);
        assert_eq!(pick_key_code(&[], 'z', 6), 6);
    }

    #[test]
    fn two_keys_typing_the_letter() {
        assert_eq!(
            pick_key_code(&[(47, 'v'), (9, 'v')], 'v', 9),
            9,
            "the standard key wins"
        );
        assert_eq!(
            pick_key_code(&[(47, 'v'), (30, 'v')], 'v', 9),
            30,
            "else the lowest"
        );
        assert_eq!(
            pick_key_code(&[(127, 'v'), (0, 'v')], 'v', 9),
            0,
            "boundaries"
        );
    }

    #[test]
    fn only_the_exact_letter_counts() {
        assert_eq!(
            pick_key_code(&[(47, 'V')], 'v', 9),
            9,
            "uppercase is ⌘⇧, not ⌘"
        );
        assert_eq!(pick_key_code(&[(47, 'м')], 'v', 9), 9);
    }
}
