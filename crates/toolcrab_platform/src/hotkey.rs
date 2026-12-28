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

/// Which of a modifier's two keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySide {
    Left,
    Right,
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
    /// Escape; only [`crate::grab_escape`] takes it, never a setting ([`Hotkey::parse`] does not
    /// read it).
    Escape,
    /// The modifier pressed twice quickly on its own (`"opt+opt"`), with no other modifiers;
    /// Option, Control, Shift or Command. With a side (`"right_cmd+right_cmd"`) both taps are of
    /// that key; `None`: of either.
    Twice(ModifierKey, Option<KeySide>),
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
    /// would take over normal typing everywhere. Function keys may stand alone. One modifier
    /// named twice and nothing else (`"opt+opt"`, `"ctrl+control"`) is a double tap of it;
    /// `left_` or `right_` before both names (`"right_cmd+right_cmd"`) makes it that key's.
    pub fn parse(text: &str) -> Result<Option<Hotkey>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let parts: Vec<String> = text
            .split('+')
            .map(|part| part.trim().to_ascii_lowercase())
            .collect();
        if let [first, second] = parts.as_slice()
            && let Some((key, side)) = modifier_word(first)
            && modifier_word(second) == Some((key, side))
        {
            return Ok(Some(Hotkey {
                modifiers: Modifiers::default(),
                key: Key::Twice(key, side),
            }));
        }
        let mut modifiers = Modifiers::default();
        let mut key = None;
        let mut sided = None;
        for part in parts {
            if part.is_empty() {
                return Err(format!("`{text}` has an empty part around `+`"));
            }
            let word = modifier_word(&part);
            if word.is_some_and(|(_, side)| side.is_some()) && sided.is_none() {
                sided = Some(part.clone());
            }
            let flag = word.map(|(modifier, _)| match modifier {
                ModifierKey::Command => &mut modifiers.command,
                ModifierKey::Shift => &mut modifiers.shift,
                ModifierKey::Option => &mut modifiers.option,
                ModifierKey::Control => &mut modifiers.control,
                ModifierKey::Fn => unreachable!("no word names Fn"),
            });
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
        if let Some(part) = sided {
            return Err(format!("`{text}`: only a double tap has a side (`{part}`)"));
        }
        let strong_modifier = modifiers.command || modifiers.option || modifiers.control;
        if !strong_modifier && !matches!(key, Key::Function(_)) {
            return Err(format!(
                "`{text}` needs cmd, opt or ctrl: it would take over typing"
            ));
        }
        Ok(Some(Hotkey { modifiers, key }))
    }

    /// The text [`Self::parse`] reads back as this hotkey, in the form the OS's defaults use:
    /// `ctrl`, the option word, `shift`, the command word ([`crate::OsWords::hotkey_option`],
    /// [`crate::OsWords::hotkey_command`]), then the key, joined by `+`.
    pub fn text(&self, words: &crate::OsWords) -> String {
        let word = |modifier| match modifier {
            ModifierKey::Control => "ctrl",
            ModifierKey::Option => words.hotkey_option,
            ModifierKey::Shift => "shift",
            ModifierKey::Command => words.hotkey_command,
            ModifierKey::Fn => "fn",
        };
        let modifiers = [
            (self.modifiers.control, "ctrl"),
            (self.modifiers.option, words.hotkey_option),
            (self.modifiers.shift, "shift"),
            (self.modifiers.command, words.hotkey_command),
        ];
        let key = match self.key {
            Key::Letter(letter) => letter.to_string(),
            Key::Digit(digit) => digit.to_string(),
            Key::Function(number) => format!("f{number}"),
            Key::Space => "space".into(),
            Key::Escape => "escape".into(),
            Key::Twice(modifier, side) => {
                let side = match side {
                    None => "",
                    Some(KeySide::Left) => "left_",
                    Some(KeySide::Right) => "right_",
                };
                format!("{side}{0}+{side}{0}", word(modifier))
            }
        };
        modifiers
            .into_iter()
            .filter(|(held, _)| *held)
            .map(|(_, word)| word.to_string())
            .chain([key])
            .collect::<Vec<_>>()
            .join("+")
    }

    /// Whether pressing one can set off the other: the same combination, or double taps of one
    /// modifier whose sides meet (a double tap of either side meets both).
    pub fn overlaps(&self, other: &Hotkey) -> bool {
        match (self.key, other.key) {
            (Key::Twice(key, side), Key::Twice(other_key, other_side)) => {
                self.modifiers == other.modifiers
                    && key == other_key
                    && (side.is_none() || other_side.is_none() || side == other_side)
            }
            _ => self == other,
        }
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

/// One hotkey of the app's set ([`crate::register_hotkeys`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyRequest {
    /// The same between starts: a desktop that lets the user pick keys keeps the pick under it.
    pub id: &'static str,
    /// What pressing it does, for the desktop's list of shortcuts.
    pub description: String,
    /// The key the settings ask for; `None`: none.
    pub preferred: Option<Hotkey>,
}

/// How far the app's hotkeys are set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeysState {
    /// Waiting for the desktop, whose dialog may be asking the user.
    Pending,
    /// Set up; each hotkey's [`HotkeyBinding`] says whether it works.
    Ready,
    /// The user dismissed the desktop's dialog: no hotkey works until [`Hotkeys::ask_again`].
    Cancelled,
    /// The desktop binds keys only for an app whose `<app id>.desktop` file is installed.
    DesktopFileMissing,
    /// This session offers no system-wide hotkeys.
    Unsupported,
    Failed(String),
}

/// What became of one hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyBinding {
    /// Pressing it reports its id. `shown`: the key as the desktop words it, where the desktop
    /// assigns keys; `None` where the key is the one asked for.
    Active { shown: Option<String> },
    /// No key is assigned: none was asked for, or the desktop gave none.
    Unassigned,
    /// Not registered; `taken` when another app holds the combination.
    Failed { message: String, taken: bool },
}

/// The app's hotkeys now: the overall state and, per id, its binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeysStatus {
    pub state: HotkeysState,
    pub bindings: Vec<(&'static str, HotkeyBinding)>,
}

impl HotkeysStatus {
    /// The binding of hotkey `id`; [`HotkeyBinding::Unassigned`] for an id the status does not
    /// know.
    pub fn binding(&self, id: &str) -> &HotkeyBinding {
        self.bindings
            .iter()
            .find(|(known, _)| *known == id)
            .map_or(&HotkeyBinding::Unassigned, |(_, binding)| binding)
    }
}

/// What the app's hotkeys report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// The hotkey with this id was pressed.
    Pressed(&'static str),
    /// The status changed (the desktop answered, or the user changed a key in its settings).
    Changed(HotkeysStatus),
}

/// The app's registered hotkeys. Dropping it unregisters them.
pub trait Hotkeys {
    fn status(&self) -> HotkeysStatus;

    /// Where the desktop assigns the keys: ends the desktop session and asks for every hotkey
    /// again, so its dialog shows once more for a key it does not know. Elsewhere it does nothing.
    fn ask_again(&self);

    /// Whether [`Self::configure`] has a place to open: where the desktop assigns the keys and lets
    /// the app open its dialog or settings page for them.
    fn can_configure(&self) -> bool {
        false
    }

    /// Opens the desktop's place for changing the keys (see [`Self::can_configure`]).
    fn configure(&self) {}

    /// Whether [`Self::install`] can end [`HotkeysState::DesktopFileMissing`]: the desktop refused
    /// an app missing from its apps menu, and Toolcrab can add itself there.
    fn can_install(&self) -> bool {
        false
    }

    /// Adds Toolcrab to the desktop's apps menu for this user, then asks for every hotkey again
    /// (see [`Self::can_install`]); a failure goes to the log and leaves the status as it is.
    fn install(&self) {}
}

/// [`Hotkeys`] for a system that registers each key on its own (`register` is the OS call): a
/// request without a key is [`HotkeyBinding::Unassigned`], a failed one [`HotkeyBinding::Failed`]
/// with the error's full text.
pub fn hotkeys_one_by_one<R>(
    requests: Vec<HotkeyRequest>,
    on_event: Box<dyn Fn(HotkeyEvent)>,
    register: impl Fn(Hotkey, Box<dyn Fn()>) -> anyhow::Result<R>,
) -> Box<dyn Hotkeys>
where
    R: 'static,
{
    let on_event: std::rc::Rc<dyn Fn(HotkeyEvent)> = on_event.into();
    let (registrations, status) = bind_each(requests, |id, hotkey| {
        let on_event = on_event.clone();
        register(hotkey, Box::new(move || on_event(HotkeyEvent::Pressed(id))))
    });
    Box::new(OneByOne {
        _registrations: registrations,
        status,
    })
}

/// Registers each request that has a key through `register` (its id, its key), in order, and
/// returns the registrations that worked with the [`HotkeysState::Ready`] status of them all: a
/// request without a key is [`HotkeyBinding::Unassigned`], a failed one [`HotkeyBinding::Failed`]
/// with the error's full text.
pub fn bind_each<R>(
    requests: Vec<HotkeyRequest>,
    mut register: impl FnMut(&'static str, Hotkey) -> anyhow::Result<R>,
) -> (Vec<R>, HotkeysStatus) {
    let mut registrations = Vec::new();
    let mut bindings = Vec::new();
    for request in requests {
        let Some(hotkey) = request.preferred else {
            bindings.push((request.id, HotkeyBinding::Unassigned));
            continue;
        };
        let binding = match register(request.id, hotkey) {
            Ok(registration) => {
                registrations.push(registration);
                HotkeyBinding::Active { shown: None }
            }
            Err(error) => HotkeyBinding::Failed {
                message: format!("{error:#}"),
                taken: error.downcast_ref::<HotkeyTaken>().is_some(),
            },
        };
        bindings.push((request.id, binding));
    }
    let status = HotkeysStatus {
        state: HotkeysState::Ready,
        bindings,
    };
    (registrations, status)
}

struct OneByOne<R> {
    _registrations: Vec<R>,
    status: HotkeysStatus,
}

impl<R> Hotkeys for OneByOne<R> {
    fn status(&self) -> HotkeysStatus {
        self.status.clone()
    }

    fn ask_again(&self) {}
}

/// The modifier a word of the text form names, with the side its `left_` / `right_` prefix
/// gives; `None` for any other word.
fn modifier_word(part: &str) -> Option<(ModifierKey, Option<KeySide>)> {
    let (side, part) = if let Some(rest) = part.strip_prefix("left_") {
        (Some(KeySide::Left), rest)
    } else if let Some(rest) = part.strip_prefix("right_") {
        (Some(KeySide::Right), rest)
    } else {
        (None, part)
    };
    let key = match part {
        "cmd" | "command" | "super" | "win" | "meta" => Some(ModifierKey::Command),
        "primary" if cfg!(target_os = "macos") => Some(ModifierKey::Command),
        "primary" => Some(ModifierKey::Control),
        "shift" => Some(ModifierKey::Shift),
        "opt" | "option" | "alt" => Some(ModifierKey::Option),
        "ctrl" | "control" => Some(ModifierKey::Control),
        _ => None,
    }?;
    Some((key, side))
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
    fn a_hotkey_text_reads_back_as_the_same_hotkey_in_each_os_form() {
        use crate::os_words::{LINUX, MACOS, WINDOWS};
        let keys = [
            Key::Letter('a'),
            Key::Letter('z'),
            Key::Digit(0),
            Key::Digit(9),
            Key::Space,
            Key::Function(1),
            Key::Function(20),
        ];
        for words in [MACOS, LINUX, WINDOWS] {
            for bits in 0..16_u8 {
                let modifiers = mods(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
                for key in keys {
                    let hotkey = Hotkey { modifiers, key };
                    let text = hotkey.text(&words);
                    let strong = modifiers.command || modifiers.option || modifiers.control;
                    match Hotkey::parse(&text) {
                        Ok(read) => assert_eq!(read, Some(hotkey), "{text}"),
                        Err(_) => assert!(
                            !strong && !matches!(key, Key::Function(_)),
                            "{text} is refused only for being too weak"
                        ),
                    }
                }
            }
        }
        assert_eq!(parsed("cmd+opt+ctrl+v").text(&MACOS), "ctrl+opt+cmd+v");
        assert_eq!(
            parsed("ctrl+opt+cmd+v").text(&MACOS),
            MACOS.clipboard_hotkey
        );
        assert_eq!(
            parsed("shift+alt+ctrl+v").text(&WINDOWS),
            WINDOWS.clipboard_hotkey
        );
        assert_eq!(parsed("win+shift+f20").text(&WINDOWS), "shift+win+f20");
        assert_eq!(parsed("cmd+alt+space").text(&LINUX), "alt+super+space");
        assert_eq!(parsed("f1").text(&MACOS), "f1", "a function key alone");
        assert_eq!(
            parsed("CTRL+OPT+Q").text(&MACOS),
            "ctrl+opt+q",
            "lower case"
        );
    }

    #[test]
    fn a_double_tap_reads_back_as_itself_in_each_os_form() {
        use crate::os_words::{LINUX, MACOS, WINDOWS};
        let allowed = [
            ModifierKey::Option,
            ModifierKey::Control,
            ModifierKey::Shift,
            ModifierKey::Command,
        ];
        for words in [MACOS, LINUX, WINDOWS] {
            for modifier in allowed {
                let hotkey = Hotkey {
                    modifiers: Modifiers::default(),
                    key: Key::Twice(modifier, None),
                };
                let text = hotkey.text(&words);
                assert_eq!(parsed(&text), hotkey, "{text} on {}", words.name);
            }
        }
        assert_eq!(parsed("opt+opt").text(&MACOS), "opt+opt");
        assert_eq!(parsed("opt+opt").text(&WINDOWS), "alt+alt");
        assert_eq!(parsed("cmd+cmd").text(&WINDOWS), "win+win");
        assert_eq!(parsed("cmd+cmd").text(&LINUX), "super+super");
        assert_eq!(parsed("CTRL + Control").text(&MACOS), "ctrl+ctrl");
        assert_eq!(parsed("shift+shift").text(&LINUX), "shift+shift");
    }

    #[test]
    fn any_two_names_of_one_modifier_are_its_double_tap() {
        for (text, modifier) in [
            ("alt+opt", ModifierKey::Option),
            ("option+alt", ModifierKey::Option),
            ("super+cmd", ModifierKey::Command),
            ("win+meta", ModifierKey::Command),
            ("ctrl+control", ModifierKey::Control),
            ("SHIFT+shift", ModifierKey::Shift),
        ] {
            assert_eq!(parsed(text).key, Key::Twice(modifier, None), "{text}");
            assert_eq!(parsed(text).modifiers, Modifiers::default(), "{text}");
        }
        let primary = if cfg!(target_os = "macos") {
            ModifierKey::Command
        } else {
            ModifierKey::Control
        };
        assert_eq!(parsed("primary+primary").key, Key::Twice(primary, None));
        assert_ne!(parsed("opt+opt"), parsed("ctrl+ctrl"));
        assert_ne!(parsed("opt+opt"), parsed("opt+space"));
    }

    #[test]
    fn a_double_tap_is_one_modifier_twice_and_nothing_else() {
        for (text, message) in [
            ("opt", "`opt` has no key, only modifiers"),
            ("opt+ctrl", "`opt+ctrl` has no key, only modifiers"),
            ("opt+opt+d", "`opt+opt+d` names the modifier `opt` twice"),
            ("d+opt+opt", "`d+opt+opt` names the modifier `opt` twice"),
            (
                "opt+opt+opt",
                "`opt+opt+opt` names the modifier `opt` twice",
            ),
            (
                "shift+opt+opt",
                "`shift+opt+opt` names the modifier `opt` twice",
            ),
            ("fn+fn", "unknown key `fn` in `fn+fn`"),
            ("opt+", "`opt+` has an empty part around `+`"),
            ("+opt", "`+opt` has an empty part around `+`"),
            ("opt++opt", "`opt++opt` has an empty part around `+`"),
            ("space+space", "`space+space` has more than one key"),
            ("f5+f5", "`f5+f5` has more than one key"),
        ] {
            assert_eq!(Hotkey::parse(text), Err(message.to_string()), "{text}");
        }
    }

    #[test]
    fn a_sided_double_tap_reads_back_as_itself_and_an_unsided_one_keeps_its_text() {
        use crate::os_words::{LINUX, MACOS, WINDOWS};
        for words in [MACOS, LINUX, WINDOWS] {
            for modifier in [
                ModifierKey::Option,
                ModifierKey::Control,
                ModifierKey::Shift,
                ModifierKey::Command,
            ] {
                for side in [None, Some(KeySide::Left), Some(KeySide::Right)] {
                    let hotkey = Hotkey {
                        modifiers: Modifiers::default(),
                        key: Key::Twice(modifier, side),
                    };
                    let text = hotkey.text(&words);
                    assert_eq!(parsed(&text), hotkey, "{text} on {}", words.name);
                    assert_eq!(parsed(&text).text(&words), text, "{text} on {}", words.name);
                    let prefix = match side {
                        None => "",
                        Some(KeySide::Left) => "left_",
                        Some(KeySide::Right) => "right_",
                    };
                    let (first, second) = text.split_once('+').unwrap();
                    assert_eq!(first, second, "{text}");
                    assert_eq!(
                        first.starts_with("left_") || first.starts_with("right_"),
                        side.is_some(),
                        "{text}"
                    );
                    assert!(first.starts_with(prefix), "{text}");
                }
            }
        }
        for (text, written) in [
            ("right_cmd+right_cmd", "right_cmd+right_cmd"),
            ("RIGHT_Command + right_cmd", "right_cmd+right_cmd"),
            ("left_alt+left_option", "left_opt+left_opt"),
            ("right_ctrl+right_control", "right_ctrl+right_ctrl"),
            ("left_shift+left_shift", "left_shift+left_shift"),
            ("right_super+right_win", "right_cmd+right_cmd"),
        ] {
            assert_eq!(parsed(text).text(&MACOS), written, "{text}");
        }
        assert_eq!(
            parsed("right_opt+right_opt").text(&WINDOWS),
            "right_alt+right_alt"
        );
        assert_eq!(
            parsed("left_cmd+left_cmd").text(&LINUX),
            "left_super+left_super"
        );
        let primary = if cfg!(target_os = "macos") {
            ModifierKey::Command
        } else {
            ModifierKey::Control
        };
        assert_eq!(
            parsed("right_primary+right_primary").key,
            Key::Twice(primary, Some(KeySide::Right))
        );
        for (old, written) in [
            ("opt+opt", "opt+opt"),
            ("ctrl+ctrl", "ctrl+ctrl"),
            ("shift+shift", "shift+shift"),
            ("command+command", "cmd+cmd"),
        ] {
            assert!(matches!(parsed(old).key, Key::Twice(_, None)), "{old}");
            assert_eq!(parsed(old).text(&MACOS), written, "{old} keeps its text");
        }
    }

    #[test]
    fn a_side_needs_one_side_on_both_names_and_a_double_tap_without_fn() {
        for (text, message) in [
            (
                "left_cmd+right_cmd",
                "`left_cmd+right_cmd` names the modifier `right_cmd` twice",
            ),
            (
                "right_opt+left_alt",
                "`right_opt+left_alt` names the modifier `left_alt` twice",
            ),
            (
                "right_cmd+cmd",
                "`right_cmd+cmd` names the modifier `cmd` twice",
            ),
            (
                "ctrl+left_ctrl",
                "`ctrl+left_ctrl` names the modifier `left_ctrl` twice",
            ),
            (
                "left_fn+left_fn",
                "unknown key `left_fn` in `left_fn+left_fn`",
            ),
            (
                "right_fn+right_fn",
                "unknown key `right_fn` in `right_fn+right_fn`",
            ),
            (
                "right_cmd+v",
                "`right_cmd+v`: only a double tap has a side (`right_cmd`)",
            ),
            (
                "shift+left_ctrl+f5",
                "`shift+left_ctrl+f5`: only a double tap has a side (`left_ctrl`)",
            ),
            ("right_cmd", "`right_cmd` has no key, only modifiers"),
            ("right_+right_", "unknown key `right_` in `right_+right_`"),
            (
                "middle_cmd+middle_cmd",
                "unknown key `middle_cmd` in `middle_cmd+middle_cmd`",
            ),
            ("left_v+left_v", "unknown key `left_v` in `left_v+left_v`"),
            (
                "right_cmd+right_cmd+right_cmd",
                "`right_cmd+right_cmd+right_cmd` names the modifier `right_cmd` twice",
            ),
        ] {
            assert_eq!(Hotkey::parse(text), Err(message.to_string()), "{text}");
        }
    }

    #[test]
    fn a_double_tap_overlaps_its_modifier_on_the_same_or_either_side_only() {
        let overlaps = |a: &str, b: &str| parsed(a).overlaps(&parsed(b));
        for (a, b, want) in [
            ("right_cmd+right_cmd", "right_cmd+right_cmd", true),
            ("right_cmd+right_cmd", "cmd+cmd", true),
            ("left_cmd+left_cmd", "cmd+cmd", true),
            ("cmd+cmd", "cmd+cmd", true),
            ("left_cmd+left_cmd", "right_cmd+right_cmd", false),
            ("right_cmd+right_cmd", "right_opt+right_opt", false),
            ("cmd+cmd", "opt+opt", false),
            ("right_shift+right_shift", "shift+f5", false),
            ("cmd+shift+v", "shift+cmd+v", true),
            ("cmd+shift+v", "cmd+v", false),
        ] {
            assert_eq!(overlaps(a, b), want, "{a} and {b}");
            assert_eq!(overlaps(b, a), want, "{b} and {a}");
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

    fn request(id: &'static str, text: &str) -> HotkeyRequest {
        HotkeyRequest {
            id,
            description: id.into(),
            preferred: Hotkey::parse(text).unwrap(),
        }
    }

    #[test]
    fn one_by_one_registers_each_key_and_reports_each_outcome() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let presses: Rc<RefCell<Vec<HotkeyEvent>>> = Rc::default();
        type Presses = Vec<Box<dyn Fn()>>;
        let callbacks: Rc<RefCell<Presses>> = Rc::default();
        let tried: Rc<RefCell<Vec<Hotkey>>> = Rc::default();
        let seen = presses.clone();
        let kept = callbacks.clone();
        let asked = tried.clone();
        let hotkeys = hotkeys_one_by_one(
            vec![
                request("island", "ctrl+opt+cmd+i"),
                request("none", ""),
                request("taken", "cmd+shift+t"),
                request("broken", "cmd+shift+b"),
                request("clipboard", "cmd+shift+v"),
            ],
            Box::new(move |event| seen.borrow_mut().push(event)),
            move |hotkey, on_press| {
                asked.borrow_mut().push(hotkey);
                match hotkey.key {
                    Key::Letter('t') => Err(anyhow::Error::new(HotkeyTaken { status: -9878 })),
                    Key::Letter('b') => Err(anyhow::anyhow!("no event target")),
                    _ => {
                        kept.borrow_mut().push(on_press);
                        Ok(())
                    }
                }
            },
        );
        assert_eq!(
            tried.borrow().len(),
            4,
            "a request without a key is not tried"
        );
        let status = hotkeys.status();
        assert_eq!(status.state, HotkeysState::Ready);
        let ids: Vec<_> = status.bindings.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, ["island", "none", "taken", "broken", "clipboard"]);
        assert_eq!(
            status.binding("island"),
            &HotkeyBinding::Active { shown: None }
        );
        assert_eq!(status.binding("none"), &HotkeyBinding::Unassigned);
        assert_eq!(
            status.binding("taken"),
            &HotkeyBinding::Failed {
                message: "the hotkey is not available, another app may use it (error -9878)".into(),
                taken: true
            }
        );
        assert_eq!(
            status.binding("broken"),
            &HotkeyBinding::Failed {
                message: "no event target".into(),
                taken: false
            }
        );
        assert_eq!(status.binding("unknown"), &HotkeyBinding::Unassigned);

        hotkeys.ask_again();
        assert_eq!(hotkeys.status(), status, "nothing to ask again");
        assert!(presses.borrow().is_empty());
        for press in callbacks.borrow().iter().rev() {
            press();
        }
        assert_eq!(
            *presses.borrow(),
            [
                HotkeyEvent::Pressed("clipboard"),
                HotkeyEvent::Pressed("island")
            ]
        );
    }

    #[test]
    fn bind_each_passes_the_id_and_key_and_keeps_only_what_registered() {
        let mut tried = Vec::new();
        let (kept, status) = bind_each(
            vec![
                request("first", "f1"),
                request("none", "  "),
                request("taken", "alt+shift+t"),
                request("last", "ctrl+alt+shift+v"),
            ],
            |id, hotkey| {
                tried.push((id, hotkey));
                if id == "taken" {
                    Err(anyhow::Error::new(HotkeyTaken { status: 1409 }))
                } else {
                    Ok(id.len())
                }
            },
        );
        assert_eq!(
            kept,
            ["first".len(), "last".len()],
            "in order, failures left out"
        );
        let ids: Vec<_> = tried.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            ["first", "taken", "last"],
            "a request without a key is not tried"
        );
        assert_eq!(
            tried[2].1,
            Hotkey::parse("ctrl+alt+shift+v").unwrap().unwrap()
        );
        assert_eq!(status.state, HotkeysState::Ready);
        assert_eq!(status.binding("none"), &HotkeyBinding::Unassigned);
        assert!(matches!(
            status.binding("taken"),
            HotkeyBinding::Failed { taken: true, .. }
        ));
        assert_eq!(
            status.binding("last"),
            &HotkeyBinding::Active { shown: None }
        );
    }

    #[test]
    fn bind_each_without_requests_tries_nothing() {
        let (kept, status) = bind_each(Vec::new(), |_, _| -> anyhow::Result<()> {
            panic!("nothing to register")
        });
        assert!(kept.is_empty());
        assert_eq!(status.state, HotkeysState::Ready);
        assert!(status.bindings.is_empty());
    }

    #[test]
    fn one_by_one_without_requests_is_ready_and_empty() {
        let hotkeys =
            hotkeys_one_by_one(Vec::new(), Box::new(|_| {}), |_, _| -> anyhow::Result<()> {
                panic!("nothing to register")
            });
        assert_eq!(
            hotkeys.status(),
            HotkeysStatus {
                state: HotkeysState::Ready,
                bindings: Vec::new()
            }
        );
    }
}
