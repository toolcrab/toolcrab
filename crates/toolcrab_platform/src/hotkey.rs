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
    /// Modifiers: `cmd`/`command`, `shift`, `opt`/`option`/`alt`, `ctrl`/`control`. Keys:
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
                "cmd" | "command" => Some(&mut modifiers.command),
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
            ("super+v", "unknown key `super` in `super+v`"),
        ] {
            assert_eq!(Hotkey::parse(text), Err(message.to_string()), "{text}");
        }
    }
}
