//! Per-app rules for the history (`[clipboard] apps`), and the apps whose rule is confirmed
//! first. Pure functions.

use std::collections::BTreeMap;

use toolcrab_platform::{AppId, AppIdKind};

/// What happens to copies made in one app. Written in the config as a lowercase word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRule {
    /// Nothing copied in the app is saved.
    Never,
    /// A copy that looks like a password is not saved (it can still be undone for a while);
    /// other copies are.
    Passwords,
}

impl AppRule {
    /// The rule for a config word; `None` for a word this version does not know.
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "never" => Some(Self::Never),
            "passwords" => Some(Self::Passwords),
            _ => None,
        }
    }

    /// The word in the config.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Passwords => "passwords",
        }
    }
}

/// App → rule.
pub type AppRules = BTreeMap<AppId, AppRule>;

/// The rules of a `[clipboard] apps` table, keyed by `AppId` text (a bare bundle id on macOS).
/// A word this version does not know is left out, so that app is saved as usual (and the word
/// stays in the file).
pub fn rules_from_config(apps: &BTreeMap<String, String>) -> AppRules {
    apps.iter()
        .filter_map(|(app, word)| Some((AppId::parse(app), AppRule::parse(word)?)))
        .collect()
}

/// The rule for a copy that any of `apps` may have made: the strictest of their rules, `Never`
/// over `Passwords` over none. An unknown app (`None`) has no rule.
pub fn strictest_rule(rules: &AppRules, apps: &[Option<&AppId>]) -> Option<AppRule> {
    let any = |rule| {
        apps.iter()
            .flatten()
            .any(|app| rules.get(*app) == Some(&rule))
    };
    [AppRule::Never, AppRule::Passwords]
        .into_iter()
        .find(|rule| any(*rule))
}

/// The rule for a copy from `apps` on a system that tells (`sources_known`) or not which app
/// made a copy. Where it cannot tell, the app rules cannot pick out an app, so they fail
/// closed: the strictest rule of the table applies to every copy whose app is unknown (one
/// `Never` rule keeps every such copy out of the history).
pub fn rule_for_copy(
    rules: &AppRules,
    apps: &[Option<&AppId>],
    sources_known: bool,
) -> Option<AppRule> {
    if !app_unknown(apps, sources_known) {
        return strictest_rule(rules, apps);
    }
    [AppRule::Never, AppRule::Passwords]
        .into_iter()
        .find(|rule| rules.values().any(|have| have == rule))
}

/// Whether a copy from `apps` has no app the rules can pick out: the system does not tell
/// (`sources_known`) and none of them is named.
pub fn app_unknown(apps: &[Option<&AppId>], sources_known: bool) -> bool {
    !sources_known && apps.iter().all(Option::is_none)
}

/// Browsers, terminals and editors by macOS bundle id: most of what people copy comes from
/// them, so "never save" is confirmed first. Matched without regard to case.
pub const PROTECTED_APPS: &[&str] = &[
    "com.apple.Safari",
    "com.apple.SafariTechnologyPreview",
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.dev",
    "com.google.Chrome.canary",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "company.thebrowser.Browser",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "com.operasoftware.Opera",
    "com.vivaldi.Vivaldi",
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "dev.warp.Warp-Stable",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "com.apple.TextEdit",
    "com.microsoft.VSCode",
    "com.apple.dt.Xcode",
    "dev.zed.Zed",
    "dev.zed.Zed-Preview",
    "com.sublimetext.4",
    "com.sublimetext.3",
    "com.panic.Nova",
];

/// Every app whose bundle id starts with one of these (with something after it) is protected.
pub const PROTECTED_PREFIXES: &[&str] = &["com.jetbrains."];

/// The same kinds of apps on Linux, by desktop entry id (the `.desktop` file name without it):
/// distribution packages, Flatpak and Snap.
pub const PROTECTED_DESKTOP_IDS: &[&str] = &[
    "firefox",
    "firefox-esr",
    "firefox_firefox",
    "org.mozilla.firefox",
    "google-chrome",
    "google-chrome-beta",
    "google-chrome-unstable",
    "com.google.Chrome",
    "chromium",
    "chromium-browser",
    "chromium_chromium",
    "org.chromium.Chromium",
    "brave-browser",
    "com.brave.Browser",
    "microsoft-edge",
    "com.microsoft.Edge",
    "vivaldi-stable",
    "opera",
    "org.gnome.Epiphany",
    "org.gnome.Terminal",
    "org.gnome.Console",
    "org.gnome.Ptyxis",
    "app.devsuite.Ptyxis",
    "org.kde.konsole",
    "xfce4-terminal",
    "com.gexperts.Tilix",
    "terminator",
    "kitty",
    "Alacritty",
    "org.wezfurlong.wezterm",
    "com.mitchellh.ghostty",
    "foot",
    "code",
    "code-url-handler",
    "code_code",
    "com.visualstudio.code",
    "dev.zed.Zed",
    "dev.zed.Zed-Preview",
    "org.gnome.TextEditor",
    "org.gnome.gedit",
    "org.kde.kate",
    "org.kde.kwrite",
    "sublime_text",
];

/// Desktop ids of JetBrains IDEs: the Toolbox's `jetbrains-idea`, Flatpak's `com.jetbrains.…`.
pub const PROTECTED_DESKTOP_PREFIXES: &[&str] = &["jetbrains-", "com.jetbrains."];

/// The same kinds of apps on Windows, by the file name of their program.
pub const PROTECTED_EXE_NAMES: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "WindowsTerminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "conhost.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "Code.exe",
    "Code - Insiders.exe",
    "zed.exe",
    "notepad.exe",
    "notepad++.exe",
    "sublime_text.exe",
    "devenv.exe",
    "idea64.exe",
    "pycharm64.exe",
    "webstorm64.exe",
    "clion64.exe",
    "goland64.exe",
    "rustrover64.exe",
    "rider64.exe",
    "phpstorm64.exe",
    "datagrip64.exe",
];

/// True for an app in its kind's list or under its prefixes, by the exact id (of an exe, its
/// file name), without regard to case: a helper such as `com.google.Chrome.helper` is not the
/// browser. No AUMID is protected: no platform names an app by one.
pub fn is_protected(app: &AppId) -> bool {
    let (apps, prefixes, id): (&[&str], &[&str], &str) = match app.kind {
        AppIdKind::Bundle => (PROTECTED_APPS, PROTECTED_PREFIXES, &app.value),
        AppIdKind::Desktop => (
            PROTECTED_DESKTOP_IDS,
            PROTECTED_DESKTOP_PREFIXES,
            &app.value,
        ),
        AppIdKind::Exe => (
            PROTECTED_EXE_NAMES,
            &[],
            app.value.rsplit(['/', '\\']).next().unwrap_or_default(),
        ),
        AppIdKind::Aumid => return false,
    };
    apps.iter().any(|app| app.eq_ignore_ascii_case(id))
        || prefixes.iter().any(|prefix| {
            id.len() > prefix.len()
                && id.is_char_boundary(prefix.len())
                && id[..prefix.len()].eq_ignore_ascii_case(prefix)
        })
}

/// Toolcrab's own ids (the release and the dev build), as each OS names it.
const OWN_APPS: [(AppIdKind, &str); 4] = [
    (AppIdKind::Bundle, "org.toolcrab.Toolcrab"),
    (AppIdKind::Bundle, "org.toolcrab.Toolcrab.dev"),
    (AppIdKind::Desktop, "org.toolcrab.Toolcrab"),
    (AppIdKind::Desktop, "org.toolcrab.Toolcrab.dev"),
];

/// Whether `app` is Toolcrab itself (`OWN_APPS`): never offered a rule.
pub fn is_own_app(app: &AppId) -> bool {
    OWN_APPS
        .iter()
        .any(|(kind, id)| app.kind == *kind && app.value == *id)
}

/// The name shown for an app that is not installed: the last part of its id (of an exe path,
/// the file name).
pub fn fallback_name(app: &AppId) -> String {
    let id = app.value.as_str();
    let parts: &[char] = match app.kind {
        AppIdKind::Exe => &['/', '\\'],
        AppIdKind::Bundle | AppIdKind::Desktop | AppIdKind::Aumid => &['.'],
    };
    id.rsplit(parts)
        .find(|part| !part.trim().is_empty())
        .unwrap_or(id)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> AppId {
        AppId::parse(text)
    }

    fn config(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(app, word)| (app.to_string(), word.to_string()))
            .collect()
    }

    #[test]
    fn every_rule_round_trips_through_its_word_and_unknown_words_are_none() {
        for rule in [AppRule::Never, AppRule::Passwords] {
            assert_eq!(AppRule::parse(rule.as_config()), Some(rule));
        }
        for unknown in [
            "",
            "Never",
            "NEVER",
            " never",
            "save",
            "Passwords",
            "password",
            "passwords ",
            "always",
        ] {
            assert_eq!(AppRule::parse(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn config_rules_keep_known_words_only() {
        assert!(rules_from_config(&config(&[])).is_empty());
        let rules = rules_from_config(&config(&[
            ("com.a", "never"),
            ("com.b", "passwords"),
            ("com.c", "Never"),
            ("com.d", "never"),
            ("com.e", "later"),
        ]));
        assert_eq!(
            rules.into_iter().collect::<Vec<_>>(),
            [
                (id("com.a"), AppRule::Never),
                (id("com.b"), AppRule::Passwords),
                (id("com.d"), AppRule::Never)
            ]
        );
    }

    #[test]
    fn one_app_has_its_own_rule_and_an_unknown_app_none() {
        let rules = rules_from_config(&config(&[
            ("com.banned", "never"),
            ("com.vault", "passwords"),
            ("com.x", "later"),
        ]));
        let rule = |app: Option<&str>| strictest_rule(&rules, &[app.map(id).as_ref()]);
        assert_eq!(rule(Some("com.banned")), Some(AppRule::Never));
        assert_eq!(rule(Some("com.vault")), Some(AppRule::Passwords));
        assert_eq!(rule(Some("com.other")), None);
        assert_eq!(rule(Some("com.x")), None, "an unknown rule word saves");
        assert_eq!(rule(Some("com.BANNED")), None, "rule keys are exact");
        assert_eq!(rule(Some("com.VAULT")), None);
        assert_eq!(
            rule(Some("desktop:com.banned")),
            None,
            "the kind is part of the app"
        );
        assert_eq!(rule(None), None);
        assert_eq!(
            strictest_rule(&AppRules::new(), &[Some(&id("com.banned"))]),
            None
        );
        assert_eq!(strictest_rule(&rules, &[]), None);
    }

    #[test]
    fn where_the_system_cannot_tell_the_app_the_rules_fail_closed() {
        let table = |pairs: &[(&str, AppRule)]| -> AppRules {
            pairs.iter().map(|(app, rule)| (id(app), *rule)).collect()
        };
        let never = table(&[("com.a", AppRule::Passwords), ("org.vault", AppRule::Never)]);
        let passwords = table(&[("com.a", AppRule::Passwords)]);
        assert_eq!(
            rule_for_copy(&never, &[None, None], false),
            Some(AppRule::Never),
            "one never rule: no unknown copy is kept"
        );
        assert_eq!(
            rule_for_copy(&passwords, &[None], false),
            Some(AppRule::Passwords)
        );
        assert_eq!(
            rule_for_copy(&AppRules::new(), &[None], false),
            None,
            "no rules"
        );
        assert_eq!(
            rule_for_copy(&never, &[None, None], true),
            None,
            "where it can tell, an unknown app keeps having no rule, as before"
        );
        assert_eq!(
            rule_for_copy(&never, &[Some(&id("com.a")), None], false),
            Some(AppRule::Passwords),
            "a named app gets its own rule"
        );
        assert_eq!(
            rule_for_copy(&never, &[Some(&id("org.vault"))], true),
            Some(AppRule::Never)
        );
    }

    #[test]
    fn an_app_is_unknown_only_where_the_system_cannot_tell_and_none_is_named() {
        let app = id("com.a");
        assert!(app_unknown(&[None, None], false));
        assert!(app_unknown(&[], false));
        assert!(!app_unknown(&[None, Some(&app)], false));
        assert!(!app_unknown(&[Some(&app), None], false));
        assert!(!app_unknown(&[None, None], true));
        assert!(!app_unknown(&[Some(&app)], true));
    }

    #[test]
    fn of_two_apps_the_strictest_rule_wins_in_either_order() {
        let rules = rules_from_config(&config(&[
            ("com.banned", "never"),
            ("com.vault", "passwords"),
        ]));
        let (banned, vault, other) = (id("com.banned"), id("com.vault"), id("com.other"));
        let (never, vault, plain) = (Some(&banned), Some(&vault), Some(&other));
        for (a, b, want) in [
            (never, vault, Some(AppRule::Never)),
            (never, plain, Some(AppRule::Never)),
            (never, None, Some(AppRule::Never)),
            (vault, plain, Some(AppRule::Passwords)),
            (vault, None, Some(AppRule::Passwords)),
            (plain, None, None),
            (None, None, None),
            (never, never, Some(AppRule::Never)),
            (vault, vault, Some(AppRule::Passwords)),
            (plain, plain, None),
        ] {
            assert_eq!(strictest_rule(&rules, &[a, b]), want, "{a:?} then {b:?}");
            assert_eq!(strictest_rule(&rules, &[b, a]), want, "{b:?} then {a:?}");
        }
    }

    #[test]
    fn each_protected_family_is_protected() {
        for app in [
            "com.apple.Safari",
            "com.google.Chrome",
            "org.mozilla.firefox",
            "company.thebrowser.Browser",
            "com.microsoft.edgemac",
            "com.brave.Browser",
            "com.operasoftware.Opera",
            "com.vivaldi.Vivaldi",
            "com.apple.Terminal",
            "com.googlecode.iterm2",
            "com.mitchellh.ghostty",
            "dev.warp.Warp-Stable",
            "net.kovidgoyal.kitty",
            "org.alacritty",
            "com.github.wez.wezterm",
            "com.apple.TextEdit",
            "com.microsoft.VSCode",
            "com.apple.dt.Xcode",
            "dev.zed.Zed",
            "com.sublimetext.4",
            "com.panic.Nova",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        assert!(PROTECTED_APPS.iter().all(|app| is_protected(&id(app))));
    }

    #[test]
    fn jetbrains_apps_are_protected_by_prefix_only_with_something_after_it() {
        for app in [
            "com.jetbrains.intellij",
            "com.jetbrains.rustrover",
            "com.jetbrains.x",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        for near in [
            "com.jetbrains",
            "com.jetbrains.",
            "com.jetbrainsx.idea",
            "jetbrains.idea",
        ] {
            assert!(!is_protected(&id(near)), "{near}");
        }
    }

    #[test]
    fn near_misses_are_not_protected_and_case_does_not_matter() {
        for near in [
            "com.google.Chrome.helper",
            "com.google.Chrom",
            "com.apple.Safari ",
            " com.apple.Safari",
            "com.apple.SafariX",
            "com.apple.Notes",
            "",
            "Safari",
        ] {
            assert!(!is_protected(&id(near)), "{near:?}");
        }
        assert!(is_protected(&id("com.apple.safari")));
        assert!(is_protected(&id("COM.GOOGLE.CHROME")));
        assert!(is_protected(&id("COM.JETBRAINS.goland")));
        assert!(
            !is_protected(&id("com.jetbräins.idea")),
            "not ASCII: no match, no panic"
        );
        assert!(
            !is_protected(&id("com.jetbrain€")),
            "a cut inside a character: no panic"
        );
        for kind in [AppIdKind::Desktop, AppIdKind::Aumid, AppIdKind::Exe] {
            assert!(
                !is_protected(&AppId::new(kind, "com.apple.Safari")),
                "{kind:?}: a bundle id is not another kind's id"
            );
        }
        for app in ["firefox", "jetbrains-idea", "chrome.exe"] {
            assert!(!is_protected(&id(app)), "{app}: not a bundle id");
        }
    }

    #[test]
    fn linux_browsers_terminals_and_editors_are_protected_by_desktop_id() {
        for app in [
            "desktop:firefox",
            "desktop:firefox_firefox",
            "desktop:org.mozilla.firefox",
            "desktop:google-chrome",
            "desktop:chromium",
            "desktop:brave-browser",
            "desktop:microsoft-edge",
            "desktop:org.gnome.Terminal",
            "desktop:org.gnome.Console",
            "desktop:org.gnome.Ptyxis",
            "desktop:org.kde.konsole",
            "desktop:kitty",
            "desktop:Alacritty",
            "desktop:alacritty",
            "desktop:org.wezfurlong.wezterm",
            "desktop:com.mitchellh.ghostty",
            "desktop:code",
            "desktop:code_code",
            "desktop:dev.zed.Zed",
            "desktop:org.gnome.TextEditor",
            "desktop:org.gnome.gedit",
            "desktop:jetbrains-idea",
            "desktop:com.jetbrains.IntelliJ-IDEA-Community",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        for app in PROTECTED_DESKTOP_IDS {
            assert!(is_protected(&AppId::new(AppIdKind::Desktop, *app)), "{app}");
        }
        for near in [
            "desktop:firefox.desktop",
            "desktop:firefox ",
            "desktop:firefo",
            "desktop:codex",
            "desktop:org.gnome.Nautilus",
            "desktop:jetbrains-",
            "desktop:jetbrains",
            "desktop:com.jetbrains.",
            "desktop:",
            "desktop:org.mozilla.firefox.helper",
        ] {
            assert!(!is_protected(&id(near)), "{near:?}");
        }
    }

    #[test]
    fn windows_browsers_terminals_and_editors_are_protected_by_program_file_name() {
        for app in [
            r"exe:c:\program files\google\chrome\application\chrome.exe",
            r"exe:c:\program files (x86)\microsoft\edge\application\msedge.exe",
            r"exe:c:\program files\mozilla firefox\firefox.exe",
            r"exe:c:\program files\windowsapps\microsoft.windowsterminal_1.21_x64__8wekyb3d8bbwe\windowsterminal.exe",
            r"exe:c:\windows\system32\windowspowershell\v1.0\powershell.exe",
            r"exe:c:\program files\powershell\7\pwsh.exe",
            r"exe:c:\windows\system32\cmd.exe",
            r"exe:c:\users\me\appdata\local\programs\microsoft vs code\code.exe",
            r"exe:c:\users\me\appdata\local\programs\microsoft vs code insiders\code - insiders.exe",
            r"exe:c:\windows\system32\notepad.exe",
            r"exe:c:\program files\jetbrains\rustrover\bin\rustrover64.exe",
            r"exe:C:\Windows\System32\CMD.EXE",
            "exe:cmd.exe",
        ] {
            assert!(is_protected(&id(app)), "{app}");
        }
        assert!(
            PROTECTED_EXE_NAMES
                .iter()
                .all(|name| is_protected(&AppId::new(AppIdKind::Exe, *name)))
        );
        for near in [
            r"exe:c:\windows\system32\cmd",
            r"exe:c:\cmd.exe\other.exe",
            r"exe:c:\tools\chrome.exe.bak",
            r"exe:c:\tools\mychrome.exe",
            r"exe:c:\program files\google\chrome\application\chrome_proxy.exe",
            "exe:/usr/bin/firefox",
            "exe:",
            "exe:\\",
            "aumid:Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            "aumid:MSEdge",
            "aumid:chrome.exe",
        ] {
            assert!(!is_protected(&id(near)), "{near:?}");
        }
    }

    #[test]
    fn the_macos_list_is_unchanged() {
        assert_eq!(PROTECTED_APPS.len(), 29);
        assert_eq!(PROTECTED_PREFIXES, ["com.jetbrains."]);
    }

    #[test]
    fn only_toolcrabs_own_ids_are_its_own() {
        for own in [
            "org.toolcrab.Toolcrab",
            "org.toolcrab.Toolcrab.dev",
            "desktop:org.toolcrab.Toolcrab",
            "desktop:org.toolcrab.Toolcrab.dev",
        ] {
            assert!(is_own_app(&id(own)), "{own:?}");
        }
        for other in [
            "org.toolcrab",
            "org.toolcrab.Toolcrab.other",
            "org.toolcrab.toolcrab",
            "desktop:org.toolcrab.toolcrab",
            "desktop:org.toolcrab.Toolcrab.desktop",
            "desktop:",
            "aumid:org.toolcrab.Toolcrab",
            "exe:org.toolcrab.Toolcrab",
            "exe:/usr/bin/org.toolcrab.Toolcrab",
            " org.toolcrab.Toolcrab",
            "",
        ] {
            assert!(!is_own_app(&id(other)), "{other:?}");
        }
    }

    #[test]
    fn the_fallback_name_is_the_last_part_of_the_bundle_id() {
        let name = |text: &str| fallback_name(&id(text));
        assert_eq!(name("com.apple.Safari"), "Safari");
        assert_eq!(name("dev.warp.Warp-Stable"), "Warp-Stable");
        assert_eq!(name("single"), "single");
        assert_eq!(name("com.example."), "example", "a trailing dot");
        assert_eq!(name("com.example. "), "example");
        assert_eq!(name(""), "");
        assert_eq!(name("..."), "...", "nothing but dots: the id itself");
        assert_eq!(name("org.пример.Программа"), "Программа");
        assert_eq!(name("desktop:org.gnome.Nautilus"), "Nautilus", "no prefix");
        assert_eq!(name("exe:/usr/bin/foot"), "foot");
        assert_eq!(name(r"exe:C:\Program Files\App\app.exe"), "app.exe");
        assert_eq!(name("exe:/opt/a.b/run"), "run", "dots in a folder");
        assert_eq!(name("exe:/"), "/");
    }
}
