//! Copy on select: whether a selection goes to the clipboard, the per-app table
//! (`[clipboard] select_apps`) and the terminals it holds by default on each OS. Pure functions.

use std::collections::BTreeMap;

pub use toolcrab_platform::Editability;
use toolcrab_platform::{
    AppId, CopyFocus, OsWords, PasteboardContent, PasteboardRead, PressWindow,
};

use super::apps::{self, AppRule, AppRules};
use super::content::MAX_TEXT_CHARS;
use super::{PasswordMode, looks_secret};

/// One app's entry in `[clipboard] select_apps`. Written in the config as a lowercase word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectAppRule {
    /// Every selection in the app is copied, in text fields too.
    Everywhere,
    /// No selection in the app is copied.
    Off,
}

impl SelectAppRule {
    /// The rule for a config word; `None` for a word this version does not know.
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "everywhere" => Some(Self::Everywhere),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word in the config.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::Everywhere => "everywhere",
            Self::Off => "off",
        }
    }
}

/// App → copy-on-select rule.
pub type SelectAppRules = BTreeMap<AppId, SelectAppRule>;

/// The copy-on-select switches of `[clipboard]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SelectSwitches {
    /// `copy_on_select`: the feature itself.
    pub on: bool,
    /// `select_read_only`: text that cannot be edited is copied in every app.
    pub read_only: bool,
    /// `select_fields`: text in text fields is copied in every app.
    pub fields_everywhere: bool,
}

/// A selection the user just made.
#[derive(Debug, Clone, Copy)]
pub struct Selection<'a> {
    pub text: &'a str,
    /// The app it was made in; `None` when unknown.
    pub app: Option<&'a AppId>,
    pub editability: Editability,
}

/// What the clipboard holds now, as far as a selection copy cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Current {
    /// It holds the selected text already.
    pub same_text: bool,
    /// The history kept its content (false for another app's concealed copy or one from a
    /// `Never` app, which a selection copy must not overwrite).
    pub kept: bool,
}

/// Why a selection is not copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// `copy_on_select` is off.
    FeatureOff,
    /// Selected in Toolcrab itself.
    OwnApp,
    /// The app's entry is `Off`.
    AppOff,
    /// The app (or, when the app is unknown, any app) has the clipboard rule `Never`.
    ClipboardNever,
    /// Nothing but whitespace.
    Blank,
    /// Fewer than `MIN_CHARS` characters without the surrounding whitespace.
    TooShort,
    /// More than `MAX_TEXT_CHARS` characters.
    TooLong,
    /// The clipboard holds this text already.
    Same,
    /// The clipboard holds something the history did not keep.
    ClipboardNotKept,
    /// In a text field, with neither `select_fields` nor the app's `Everywhere`.
    Field,
    /// Text that cannot be edited, with neither `select_read_only` nor the app's `Everywhere`.
    ReadOnlyOff,
}

/// What to do with a selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Write it to the clipboard; `keep_out_of_history`: it looks like a password or token, so
    /// it is written concealed and the history never sees it.
    Copy {
        keep_out_of_history: bool,
    },
    Skip(Skip),
}

/// The fewest characters (without the surrounding whitespace) a copied selection has.
pub const MIN_CHARS: usize = 2;

/// Whether `selection` goes to the clipboard. The first reason that holds wins, in this order:
/// feature off, Toolcrab itself, the app's `Off`, a clipboard `Never` rule (for an unknown app
/// any `Never` rule in `clip_rules`), blank, too short, too long, the same text, a clipboard
/// the history did not keep, then where it was selected: a text field (`Editable` or
/// `Unknown`) needs `fields_everywhere` or the app's `Everywhere`, read-only text needs
/// `read_only` or the app's `Everywhere`. A copied selection that looks like a password
/// (`password_mode` not `Off`) is kept out of the history.
pub fn decide(
    switches: SelectSwitches,
    select_rules: &SelectAppRules,
    clip_rules: &AppRules,
    selection: &Selection,
    password_mode: PasswordMode,
    current: Current,
) -> Verdict {
    let skip = Verdict::Skip;
    let rule = match app_gate(switches, select_rules, clip_rules, selection.app) {
        Ok(rule) => rule,
        Err(why) => return skip(why),
    };
    let text = selection.text;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return skip(Skip::Blank);
    }
    if trimmed.chars().nth(MIN_CHARS - 1).is_none() {
        return skip(Skip::TooShort);
    }
    if text.chars().nth(MAX_TEXT_CHARS).is_some() {
        return skip(Skip::TooLong);
    }
    if current.same_text {
        return skip(Skip::Same);
    }
    if !current.kept {
        return skip(Skip::ClipboardNotKept);
    }
    if let Some(why) = place_gate(switches, rule, selection.editability) {
        return skip(why);
    }
    Verdict::Copy {
        keep_out_of_history: password_mode != PasswordMode::Off && looks_secret(text),
    }
}

/// Whether the app's own Copy may be pressed for a selection Toolcrab cannot read (`None`, else
/// why not): `decide` for what can be known before its text, in the same order without the
/// text's checks; `kept` as `Current::kept`.
pub fn may_press(
    switches: SelectSwitches,
    select_rules: &SelectAppRules,
    clip_rules: &AppRules,
    app: Option<&AppId>,
    editability: Editability,
    kept: bool,
) -> Option<Skip> {
    let rule = match app_gate(switches, select_rules, clip_rules, app) {
        Ok(rule) => rule,
        Err(why) => return Some(why),
    };
    if !kept {
        return Some(Skip::ClipboardNotKept);
    }
    place_gate(switches, rule, editability)
}

/// Why a gesture never presses an app's own Copy, whatever the app and the switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPress {
    /// A window under the press moved or changed size: a window drag or resize.
    WindowMoved,
    /// The press was on a window's title bar: a window drag, or a double click that zooms.
    TitleBar,
    /// The same press and release in the same app as the last press, with no click between:
    /// the same selection again.
    Again,
}

/// Whether a finished gesture may press an app's Copy (`None`, else why not), from where its
/// press landed (`window`) and whether it is the last pressed gesture again (`again`).
pub fn gesture_may_press(window: PressWindow, again: bool) -> Option<NoPress> {
    match window {
        PressWindow::Moved => Some(NoPress::WindowMoved),
        PressWindow::TitleBar => Some(NoPress::TitleBar),
        PressWindow::Content | PressWindow::Unknown => again.then_some(NoPress::Again),
    }
}

/// The text an app's pressed Copy left on the clipboard (`read`), when that is plain text
/// alone: files (a Finder copy also carries their names as text) and images read as such.
pub fn copied_text(read: &PasteboardRead) -> Option<&str> {
    match read {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text),
            ..
        } => Some(text),
        _ => None,
    }
}

/// Who made a clipboard change while an app's pressed Copy was awaited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeBy {
    /// The pressed Copy, as far as can be told.
    Press,
    /// Toolcrab's own write.
    Toolcrab,
    /// The user: never undone.
    User,
}

/// What tells a clipboard change during an awaited press apart (`change_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChangeSigns {
    /// Toolcrab wrote the change itself.
    pub toolcrab: bool,
    /// The copy key (Command) was held as the change came.
    pub copy_key: bool,
    /// A mouse gesture (a click, a selection) came after the press.
    pub gesture: bool,
    /// Another app than the pressed one was in front as the change came.
    pub other_app: bool,
}

/// Who made a change seen while a press was awaited: Toolcrab's own write is its own; a
/// change that comes with the copy key held, after a mouse gesture (the Edit menu, a context
/// menu) or with another app in front is the user's; anything else is the pressed Copy's.
pub fn change_by(signs: ChangeSigns) -> ChangeBy {
    if signs.toolcrab {
        ChangeBy::Toolcrab
    } else if signs.copy_key || signs.gesture || signs.other_app {
        ChangeBy::User
    } else {
        ChangeBy::Press
    }
}

/// Where a selection Toolcrab cannot read is, from the focused element of the app that offers
/// its Copy: outside a text field, unless a text field holds the focus and may hold it (its
/// selection is not empty or cannot be read) or the focus is a window that tells nothing of
/// its content, which is not known.
pub fn offered_editability(focus: CopyFocus) -> Editability {
    match focus {
        CopyFocus::None | CopyFocus::Other | CopyFocus::EmptyField => Editability::ReadOnly,
        CopyFocus::Field | CopyFocus::Window => Editability::Unknown,
    }
}

/// `decide`'s first checks, on the app alone: the app's `select_apps` rule when they pass.
fn app_gate(
    switches: SelectSwitches,
    select_rules: &SelectAppRules,
    clip_rules: &AppRules,
    app: Option<&AppId>,
) -> Result<Option<SelectAppRule>, Skip> {
    if !switches.on {
        return Err(Skip::FeatureOff);
    }
    if app.is_some_and(apps::is_own_app) {
        return Err(Skip::OwnApp);
    }
    let rule = app.and_then(|app| select_rules.get(app)).copied();
    if rule == Some(SelectAppRule::Off) {
        return Err(Skip::AppOff);
    }
    // Not knowing the app fails closed, as for a copy whose app the system cannot tell.
    if apps::rule_for_copy(clip_rules, &[app], false) == Some(AppRule::Never) {
        return Err(Skip::ClipboardNever);
    }
    Ok(rule)
}

/// `decide`'s last check: where the text was selected, under the app's `rule`.
fn place_gate(
    switches: SelectSwitches,
    rule: Option<SelectAppRule>,
    editability: Editability,
) -> Option<Skip> {
    let everywhere = rule == Some(SelectAppRule::Everywhere);
    match editability {
        Editability::Editable | Editability::Unknown
            if !switches.fields_everywhere && !everywhere =>
        {
            Some(Skip::Field)
        }
        Editability::ReadOnly if !switches.read_only && !everywhere => Some(Skip::ReadOnlyOff),
        _ => None,
    }
}

/// The terminals `select_apps` holds as `Everywhere` while it is absent, by OS
/// (`OsWords::name`), as `AppId` text; on Linux the desktop file name, case kept, as the app
/// lookup names a running app.
const PRESETS: &[(&str, &[&str])] = &[
    (
        "macOS",
        &[
            "com.apple.Terminal",
            "com.googlecode.iterm2",
            "dev.warp.Warp-Stable",
            "com.mitchellh.ghostty",
            "net.kovidgoyal.kitty",
            "org.alacritty",
            "com.github.wez.wezterm",
            "co.zeit.hyper",
            "org.tabby",
        ],
    ),
    (
        "Linux",
        &[
            "desktop:org.gnome.Terminal",
            "desktop:org.gnome.Ptyxis",
            "desktop:org.kde.konsole",
            "desktop:xterm",
            "desktop:debian-xterm",
            "desktop:kitty",
            "desktop:Alacritty",
            "desktop:org.wezfurlong.wezterm",
            "desktop:com.mitchellh.ghostty",
            "desktop:com.gexperts.Tilix",
            "desktop:xfce4-terminal",
        ],
    ),
    (
        "Windows",
        &[
            "aumid:Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            r"exe:c:\windows\system32\conhost.exe",
            r"exe:c:\program files\wezterm\wezterm-gui.exe",
            r"exe:c:\program files\alacritty\alacritty.exe",
        ],
    ),
];

/// The `select_apps` table of `os` while the config has none: its terminals as `everywhere`,
/// keyed by `AppId` text. Empty for an OS without presets.
pub fn presets(os: &OsWords) -> BTreeMap<String, String> {
    PRESETS
        .iter()
        .filter(|(name, _)| *name == os.name)
        .flat_map(|(_, apps)| apps.iter())
        .map(|app| {
            (
                app.to_string(),
                SelectAppRule::Everywhere.as_config().to_string(),
            )
        })
        .collect()
}

/// The rules of a `select_apps` table, keyed by `AppId` text; an absent table (`None`) reads
/// as the `presets` of `os`. A word this version does not know is left out.
pub fn rules_from_config(table: Option<&BTreeMap<String, String>>, os: &OsWords) -> SelectAppRules {
    let parse = |table: &BTreeMap<String, String>| -> SelectAppRules {
        table
            .iter()
            .filter_map(|(app, word)| Some((AppId::parse(app), SelectAppRule::parse(word)?)))
            .collect()
    };
    match table {
        Some(table) => parse(table),
        None => parse(&presets(os)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_platform::AppIdKind;
    use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};

    const TOKEN: &str = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";

    fn id(text: &str) -> AppId {
        AppId::parse(text)
    }

    fn on() -> SelectSwitches {
        SelectSwitches {
            on: true,
            read_only: true,
            fields_everywhere: false,
        }
    }

    const FREE: Current = Current {
        same_text: false,
        kept: true,
    };

    const COPY: Verdict = Verdict::Copy {
        keep_out_of_history: false,
    };

    /// `decide` for `text` read-only in an app without rules, with `switches` and `current`.
    fn plain(text: &str, switches: SelectSwitches, current: Current) -> Verdict {
        let app = id("com.example.Reader");
        let selection = Selection {
            text,
            app: Some(&app),
            editability: Editability::ReadOnly,
        };
        decide(
            switches,
            &SelectAppRules::new(),
            &AppRules::new(),
            &selection,
            PasswordMode::Skip,
            current,
        )
    }

    #[test]
    fn every_rule_round_trips_through_its_word_and_unknown_words_are_none() {
        for rule in [SelectAppRule::Everywhere, SelectAppRule::Off] {
            assert_eq!(SelectAppRule::parse(rule.as_config()), Some(rule));
        }
        for unknown in ["", "Everywhere", "OFF", " off", "on", "never", "fields"] {
            assert_eq!(SelectAppRule::parse(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn an_ordinary_selection_is_copied_into_the_history() {
        assert_eq!(plain("hello world", on(), FREE), COPY);
    }

    /// One `decide` call.
    struct Case<'a> {
        switches: SelectSwitches,
        select: &'a SelectAppRules,
        clip: &'a AppRules,
        app: &'a AppId,
        text: &'a str,
        editability: Editability,
        current: Current,
        want: Skip,
    }

    impl Case<'_> {
        fn check(&self) {
            let selection = Selection {
                text: self.text,
                app: Some(self.app),
                editability: self.editability,
            };
            let got = decide(
                self.switches,
                self.select,
                self.clip,
                &selection,
                PasswordMode::Skip,
                self.current,
            );
            assert_eq!(
                got,
                Verdict::Skip(self.want),
                "{:?} {:?} {:?}",
                self.want,
                self.editability,
                self.current
            );
        }
    }

    #[test]
    fn each_reason_alone_skips() {
        let app = id("com.example.App");
        let own = id("org.toolcrab.Toolcrab");
        let off_rule = SelectAppRules::from([(app.clone(), SelectAppRule::Off)]);
        let never = AppRules::from([(app.clone(), AppRule::Never)]);
        let (none, no_clip) = (SelectAppRules::new(), AppRules::new());
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        let base = |want| Case {
            switches: on(),
            select: &none,
            clip: &no_clip,
            app: &app,
            text: "some text",
            editability: Editability::ReadOnly,
            current: FREE,
            want,
        };
        let cases = [
            Case {
                switches: SelectSwitches { on: false, ..on() },
                ..base(Skip::FeatureOff)
            },
            Case {
                app: &own,
                ..base(Skip::OwnApp)
            },
            Case {
                select: &off_rule,
                ..base(Skip::AppOff)
            },
            Case {
                clip: &never,
                ..base(Skip::ClipboardNever)
            },
            Case {
                text: "   ",
                ..base(Skip::Blank)
            },
            Case {
                text: "a",
                ..base(Skip::TooShort)
            },
            Case {
                text: &long,
                ..base(Skip::TooLong)
            },
            Case {
                current: Current {
                    same_text: true,
                    kept: true,
                },
                ..base(Skip::Same)
            },
            Case {
                current: Current {
                    same_text: false,
                    kept: false,
                },
                ..base(Skip::ClipboardNotKept)
            },
            Case {
                editability: Editability::Editable,
                ..base(Skip::Field)
            },
            Case {
                switches: SelectSwitches {
                    read_only: false,
                    ..on()
                },
                ..base(Skip::ReadOnlyOff)
            },
        ];
        for case in &cases {
            case.check();
        }
        assert_eq!(plain("some text", on(), FREE), COPY, "the base copies");
    }

    #[test]
    fn copy_is_pressed_only_where_decide_would_copy_whatever_the_text() {
        use Editability::*;
        let app = id("com.example.Chat");
        let own = id("org.toolcrab.Toolcrab");
        let (none, no_clip) = (SelectAppRules::new(), AppRules::new());
        let off_rule = SelectAppRules::from([(app.clone(), SelectAppRule::Off)]);
        let everywhere = SelectAppRules::from([(app.clone(), SelectAppRule::Everywhere)]);
        let never = AppRules::from([(app.clone(), AppRule::Never)]);
        let fields = SelectSwitches {
            fields_everywhere: true,
            ..on()
        };
        let no_read_only = SelectSwitches {
            read_only: false,
            ..on()
        };
        let off = SelectSwitches { on: false, ..on() };
        let press = |switches, select, clip, app: Option<&AppId>, editability, kept| {
            may_press(switches, select, clip, app, editability, kept)
        };
        let a = Some(&app);
        assert_eq!(press(on(), &none, &no_clip, a, ReadOnly, true), None);
        assert_eq!(
            press(off, &none, &no_clip, a, ReadOnly, true),
            Some(Skip::FeatureOff)
        );
        assert_eq!(
            press(on(), &none, &no_clip, Some(&own), ReadOnly, true),
            Some(Skip::OwnApp)
        );
        assert_eq!(
            press(on(), &off_rule, &no_clip, a, ReadOnly, true),
            Some(Skip::AppOff)
        );
        assert_eq!(
            press(on(), &none, &never, a, ReadOnly, true),
            Some(Skip::ClipboardNever)
        );
        assert_eq!(
            press(on(), &none, &never, None, ReadOnly, true),
            Some(Skip::ClipboardNever),
            "an unknown app fails closed"
        );
        assert_eq!(
            press(on(), &none, &no_clip, a, ReadOnly, false),
            Some(Skip::ClipboardNotKept),
            "never over what the history did not keep"
        );
        assert_eq!(
            press(on(), &off_rule, &no_clip, a, ReadOnly, false),
            Some(Skip::AppOff),
            "the first reason wins"
        );
        for editability in [Unknown, Editable] {
            assert_eq!(
                press(on(), &none, &no_clip, a, editability, true),
                Some(Skip::Field),
                "{editability:?}: by default not where it may be a field"
            );
            assert_eq!(press(fields, &none, &no_clip, a, editability, true), None);
            assert_eq!(
                press(on(), &everywhere, &no_clip, a, editability, true),
                None
            );
        }
        assert_eq!(
            press(no_read_only, &none, &no_clip, a, ReadOnly, true),
            Some(Skip::ReadOnlyOff)
        );
        assert_eq!(
            press(no_read_only, &everywhere, &no_clip, a, ReadOnly, true),
            None
        );
    }

    #[test]
    fn a_selection_not_read_is_outside_a_text_field_unless_the_focused_field_may_hold_it() {
        use Editability::*;
        for (focus, want, why) in [
            (
                CopyFocus::EmptyField,
                ReadOnly,
                "focus in an empty input, selection in the chat",
            ),
            (CopyFocus::Other, ReadOnly, "focus on the message list"),
            (CopyFocus::None, ReadOnly, "the app tells no focus"),
            (
                CopyFocus::Field,
                Unknown,
                "the field may hold the selection",
            ),
        ] {
            assert_eq!(offered_editability(focus), want, "{why}");
        }
    }

    #[test]
    fn length_boundaries() {
        let skip = Verdict::Skip;
        for (text, want) in [
            ("", skip(Skip::Blank)),
            (" \n\t ", skip(Skip::Blank)),
            ("a", skip(Skip::TooShort)),
            ("  a\n", skip(Skip::TooShort)),
            ("😀", skip(Skip::TooShort)),
            ("é", skip(Skip::TooShort)),
            ("ab", COPY),
            (" ab ", COPY),
            ("a b", COPY),
            ("abc", COPY),
            ("😀😀", COPY),
            ("日本", COPY),
        ] {
            assert_eq!(plain(text, on(), FREE), want, "{text:?}");
        }
        let at_limit = "a".repeat(MAX_TEXT_CHARS);
        assert_eq!(plain(&at_limit, on(), FREE), COPY, "exactly the limit");
        let wide = "日".repeat(MAX_TEXT_CHARS);
        assert_eq!(plain(&wide, on(), FREE), COPY, "characters, not bytes");
        let over = "日".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(plain(&over, on(), FREE), skip(Skip::TooLong));
        let padded = format!(" {}", "a".repeat(MAX_TEXT_CHARS));
        assert_eq!(
            plain(&padded, on(), FREE),
            skip(Skip::TooLong),
            "whitespace counts toward the limit, as for a copy"
        );
    }

    /// The written rule: an `Off` app never copies; a text field (also an unknown one) copies
    /// with `select_fields` or `Everywhere`; read-only text with `select_read_only` or
    /// `Everywhere`.
    fn expected(
        editability: Editability,
        rule: Option<SelectAppRule>,
        fields: bool,
        read_only: bool,
    ) -> Verdict {
        let everywhere = rule == Some(SelectAppRule::Everywhere);
        if rule == Some(SelectAppRule::Off) {
            return Verdict::Skip(Skip::AppOff);
        }
        match editability {
            Editability::Editable | Editability::Unknown if fields || everywhere => COPY,
            Editability::Editable | Editability::Unknown => Verdict::Skip(Skip::Field),
            Editability::ReadOnly if read_only || everywhere => COPY,
            Editability::ReadOnly => Verdict::Skip(Skip::ReadOnlyOff),
        }
    }

    #[test]
    fn every_editability_rule_and_switch_combination() {
        let app = id("com.example.App");
        let mut rows = 0;
        for editability in [
            Editability::Editable,
            Editability::ReadOnly,
            Editability::Unknown,
        ] {
            for rule in [
                None,
                Some(SelectAppRule::Everywhere),
                Some(SelectAppRule::Off),
            ] {
                for fields in [false, true] {
                    for read_only in [false, true] {
                        let rules: SelectAppRules =
                            rule.map(|rule| (app.clone(), rule)).into_iter().collect();
                        let switches = SelectSwitches {
                            on: true,
                            read_only,
                            fields_everywhere: fields,
                        };
                        let selection = Selection {
                            text: "selected words",
                            app: Some(&app),
                            editability,
                        };
                        let got = decide(
                            switches,
                            &rules,
                            &AppRules::new(),
                            &selection,
                            PasswordMode::Skip,
                            FREE,
                        );
                        assert_eq!(
                            got,
                            expected(editability, rule, fields, read_only),
                            "{editability:?} {rule:?} fields {fields} read-only {read_only}"
                        );
                        rows += 1;
                    }
                }
            }
        }
        assert_eq!(rows, 36);
    }

    #[test]
    fn another_apps_entry_does_not_apply() {
        let (app, other) = (id("com.example.App"), id("com.example.Other"));
        let rules = SelectAppRules::from([(other.clone(), SelectAppRule::Everywhere)]);
        let selection = Selection {
            text: "words",
            app: Some(&app),
            editability: Editability::Editable,
        };
        let verdict = |rules: &SelectAppRules| {
            decide(
                on(),
                rules,
                &AppRules::new(),
                &selection,
                PasswordMode::Skip,
                FREE,
            )
        };
        assert_eq!(verdict(&rules), Verdict::Skip(Skip::Field));
        let off = SelectAppRules::from([(other, SelectAppRule::Off)]);
        let read_only = Selection {
            editability: Editability::ReadOnly,
            ..selection
        };
        assert_eq!(
            decide(
                on(),
                &off,
                &AppRules::new(),
                &read_only,
                PasswordMode::Skip,
                FREE
            ),
            COPY
        );
    }

    #[test]
    fn an_unknown_app_fails_closed_on_any_never_rule_and_gets_no_app_entry() {
        let vault = id("com.example.Vault");
        let selection = |editability| Selection {
            text: "words",
            app: None,
            editability,
        };
        let never = AppRules::from([(vault.clone(), AppRule::Never)]);
        let passwords = AppRules::from([(vault.clone(), AppRule::Passwords)]);
        let everywhere = SelectAppRules::from([(vault, SelectAppRule::Everywhere)]);
        let read_only = selection(Editability::ReadOnly);
        let decide_with = |select: &SelectAppRules, clip: &AppRules, selection: &Selection| {
            decide(on(), select, clip, selection, PasswordMode::Skip, FREE)
        };
        assert_eq!(
            decide_with(&everywhere, &never, &read_only),
            Verdict::Skip(Skip::ClipboardNever)
        );
        assert_eq!(decide_with(&everywhere, &passwords, &read_only), COPY);
        assert_eq!(
            decide_with(&SelectAppRules::new(), &AppRules::new(), &read_only),
            COPY
        );
        assert_eq!(
            decide_with(
                &everywhere,
                &AppRules::new(),
                &selection(Editability::Unknown)
            ),
            Verdict::Skip(Skip::Field),
            "no app, no app entry"
        );
    }

    #[test]
    fn a_known_app_is_judged_by_its_own_clipboard_rule_only() {
        let (app, vault) = (id("com.example.App"), id("com.example.Vault"));
        let never_elsewhere = AppRules::from([(vault.clone(), AppRule::Never)]);
        let selection = Selection {
            text: "words",
            app: Some(&app),
            editability: Editability::ReadOnly,
        };
        let verdict = |clip: &AppRules, selection: &Selection| {
            decide(
                on(),
                &SelectAppRules::new(),
                clip,
                selection,
                PasswordMode::Skip,
                FREE,
            )
        };
        assert_eq!(verdict(&never_elsewhere, &selection), COPY);
        let in_vault = Selection {
            app: Some(&vault),
            ..selection
        };
        assert_eq!(
            verdict(&never_elsewhere, &in_vault),
            Verdict::Skip(Skip::ClipboardNever)
        );
    }

    #[test]
    fn a_secret_is_copied_but_kept_out_of_the_history_unless_detection_is_off() {
        let (app, vault) = (id("com.example.App"), id("com.example.Vault"));
        let passwords = AppRules::from([(vault.clone(), AppRule::Passwords)]);
        let verdict = |text: &str, app: &AppId, mode| {
            let selection = Selection {
                text,
                app: Some(app),
                editability: Editability::ReadOnly,
            };
            decide(
                on(),
                &SelectAppRules::new(),
                &passwords,
                &selection,
                mode,
                FREE,
            )
        };
        for mode in [PasswordMode::Skip, PasswordMode::Expire, PasswordMode::Mark] {
            for app in [&app, &vault] {
                assert_eq!(
                    verdict(TOKEN, app, mode),
                    Verdict::Copy {
                        keep_out_of_history: true
                    },
                    "{mode:?} {app}"
                );
                assert_eq!(verdict("plain words", app, mode), COPY, "{mode:?} {app}");
            }
        }
        assert_eq!(verdict(TOKEN, &app, PasswordMode::Off), COPY);
        assert_eq!(verdict(TOKEN, &vault, PasswordMode::Off), COPY);
    }

    #[test]
    fn a_secret_still_skips_for_every_reason_a_text_does() {
        let skipped = plain(
            TOKEN,
            on(),
            Current {
                same_text: true,
                kept: true,
            },
        );
        assert_eq!(skipped, Verdict::Skip(Skip::Same));
        let field = Selection {
            text: TOKEN,
            app: None,
            editability: Editability::Editable,
        };
        assert_eq!(
            decide(
                on(),
                &SelectAppRules::new(),
                &AppRules::new(),
                &field,
                PasswordMode::Skip,
                FREE
            ),
            Verdict::Skip(Skip::Field)
        );
    }

    /// The same text together with each other reason, then several reasons at once: the first
    /// in the documented order wins.
    #[test]
    fn same_text_with_every_other_reason_and_the_order_of_reasons() {
        let app = id("com.example.App");
        let own = id("org.toolcrab.Toolcrab");
        let off_rule = SelectAppRules::from([(app.clone(), SelectAppRule::Off)]);
        let never = AppRules::from([(app.clone(), AppRule::Never)]);
        let (none, no_clip) = (SelectAppRules::new(), AppRules::new());
        let same = Current {
            same_text: true,
            kept: true,
        };
        let same_not_kept = Current {
            same_text: true,
            kept: false,
        };
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        let base = |want| Case {
            switches: on(),
            select: &none,
            clip: &no_clip,
            app: &app,
            text: "words",
            editability: Editability::ReadOnly,
            current: same,
            want,
        };
        let cases = [
            Case {
                switches: SelectSwitches { on: false, ..on() },
                ..base(Skip::FeatureOff)
            },
            Case {
                app: &own,
                ..base(Skip::OwnApp)
            },
            Case {
                select: &off_rule,
                ..base(Skip::AppOff)
            },
            Case {
                clip: &never,
                ..base(Skip::ClipboardNever)
            },
            Case {
                text: " ",
                ..base(Skip::Blank)
            },
            Case {
                text: "a",
                ..base(Skip::TooShort)
            },
            Case {
                text: &long,
                ..base(Skip::TooLong)
            },
            Case {
                current: same_not_kept,
                ..base(Skip::Same)
            },
            Case {
                editability: Editability::Editable,
                ..base(Skip::Same)
            },
            Case {
                switches: SelectSwitches {
                    read_only: false,
                    ..on()
                },
                ..base(Skip::Same)
            },
            Case {
                switches: SelectSwitches {
                    on: false,
                    read_only: false,
                    fields_everywhere: false,
                },
                select: &off_rule,
                clip: &never,
                app: &own,
                text: " ",
                editability: Editability::Editable,
                current: same_not_kept,
                want: Skip::FeatureOff,
            },
            Case {
                select: &off_rule,
                clip: &never,
                text: "a",
                ..base(Skip::AppOff)
            },
            Case {
                clip: &never,
                text: &long,
                ..base(Skip::ClipboardNever)
            },
            Case {
                text: "\n",
                editability: Editability::Unknown,
                current: same_not_kept,
                ..base(Skip::Blank)
            },
            Case {
                text: "a",
                current: same_not_kept,
                ..base(Skip::TooShort)
            },
            Case {
                text: &long,
                current: same_not_kept,
                ..base(Skip::TooLong)
            },
            Case {
                current: Current {
                    same_text: false,
                    kept: false,
                },
                editability: Editability::Editable,
                ..base(Skip::ClipboardNotKept)
            },
        ];
        for case in &cases {
            case.check();
        }
    }

    #[test]
    fn presets_are_the_terminals_of_each_os_keyed_as_that_os_names_apps() {
        let kinds = |os: &OsWords| {
            presets(os)
                .keys()
                .map(|app| AppId::parse(app).kind)
                .collect::<std::collections::BTreeSet<_>>()
        };
        let mac = presets(&MACOS);
        assert_eq!(mac.len(), 9);
        assert!(mac.contains_key("com.apple.Terminal"));
        assert!(mac.contains_key("com.googlecode.iterm2"));
        assert_eq!(kinds(&MACOS), [AppIdKind::Bundle].into());
        let linux = presets(&LINUX);
        assert!(linux.contains_key("desktop:org.gnome.Terminal"));
        assert!(linux.contains_key("desktop:org.gnome.Ptyxis"));
        assert!(linux.contains_key("desktop:org.kde.konsole"));
        assert_eq!(kinds(&LINUX), [AppIdKind::Desktop].into());
        let windows = presets(&WINDOWS);
        assert!(windows.contains_key("aumid:Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"));
        assert!(windows.contains_key(r"exe:c:\windows\system32\conhost.exe"));
        assert_eq!(kinds(&WINDOWS), [AppIdKind::Aumid, AppIdKind::Exe].into());
        for os in [MACOS, LINUX, WINDOWS] {
            assert!(
                presets(&os).values().all(|word| word == "everywhere"),
                "{}",
                os.name
            );
            for app in presets(&os).keys() {
                assert_eq!(
                    &AppId::parse(app).to_string(),
                    app,
                    "{app} is its own text form"
                );
                if AppId::parse(app).kind == AppIdKind::Exe {
                    assert_eq!(app, &app.to_lowercase(), "exe ids are lower case");
                }
            }
        }
        let other = OsWords {
            name: "Plan 9",
            ..MACOS
        };
        assert!(presets(&other).is_empty());
    }

    #[test]
    fn an_absent_table_reads_as_the_presets_and_a_present_one_as_itself() {
        let as_text = |rules: SelectAppRules| {
            rules
                .into_iter()
                .map(|(app, rule)| (app.to_string(), rule.as_config().to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(as_text(rules_from_config(None, &MACOS)), presets(&MACOS));
        assert_eq!(as_text(rules_from_config(None, &LINUX)), presets(&LINUX));
        assert!(rules_from_config(Some(&BTreeMap::new()), &MACOS).is_empty());
        let table: BTreeMap<String, String> = [
            ("com.apple.Terminal", "off"),
            ("com.example.Editor", "everywhere"),
            ("com.example.Later", "sometimes"),
            ("com.example.Case", "Off"),
            ("desktop:org.b", "everywhere"),
        ]
        .into_iter()
        .map(|(app, word)| (app.to_string(), word.to_string()))
        .collect();
        assert_eq!(
            rules_from_config(Some(&table), &MACOS)
                .into_iter()
                .collect::<Vec<_>>(),
            [
                (id("com.apple.Terminal"), SelectAppRule::Off),
                (id("com.example.Editor"), SelectAppRule::Everywhere),
                (
                    AppId::new(AppIdKind::Desktop, "org.b"),
                    SelectAppRule::Everywhere
                ),
            ],
            "unknown words are left out, the presets are not added"
        );
    }

    #[test]
    fn a_moved_window_or_a_title_bar_never_presses_and_the_same_gesture_not_twice() {
        use PressWindow::{Content, Moved, TitleBar, Unknown};
        let cases = [
            (Moved, false, Some(NoPress::WindowMoved)),
            (Moved, true, Some(NoPress::WindowMoved)),
            (TitleBar, false, Some(NoPress::TitleBar)),
            (TitleBar, true, Some(NoPress::TitleBar)),
            (Content, false, None),
            (Content, true, Some(NoPress::Again)),
            (Unknown, false, None),
            (Unknown, true, Some(NoPress::Again)),
        ];
        for (window, again, expected) in cases {
            assert_eq!(
                gesture_may_press(window, again),
                expected,
                "{window:?} again {again}"
            );
        }
    }

    #[test]
    fn only_plain_text_without_files_or_an_image_is_a_copied_text() {
        let content = |content| PasteboardRead::Content {
            content,
            source_app: None,
            rich: toolcrab_platform::RichText::default(),
        };
        let text = content(PasteboardContent::Text("chat words".into()));
        assert_eq!(copied_text(&text), Some("chat words"));
        // A read gives files before an image before text: text beside files reads as files.
        let files = content(PasteboardContent::Files(vec!["/etc/hosts".into()]));
        assert_eq!(copied_text(&files), None);
        let image = content(PasteboardContent::Image(vec![137, 80, 78, 71]));
        assert_eq!(copied_text(&image), None);
        for read in [
            PasteboardRead::Empty,
            PasteboardRead::Concealed,
            PasteboardRead::Transient,
        ] {
            assert_eq!(copied_text(&read), None, "{read:?}");
        }
    }

    #[test]
    fn a_change_is_the_presss_only_when_nothing_tells_it_is_toolcrabs_or_the_users() {
        let none = ChangeSigns::default();
        assert_eq!(change_by(none), ChangeBy::Press);
        let user = [
            ChangeSigns {
                copy_key: true,
                ..none
            },
            ChangeSigns {
                gesture: true,
                ..none
            },
            ChangeSigns {
                other_app: true,
                ..none
            },
        ];
        for signs in user {
            assert_eq!(change_by(signs), ChangeBy::User, "{signs:?}");
        }
        let all = ChangeSigns {
            toolcrab: true,
            copy_key: true,
            gesture: true,
            other_app: true,
        };
        assert_eq!(
            change_by(all),
            ChangeBy::Toolcrab,
            "Toolcrab's own write wins"
        );
    }
}
