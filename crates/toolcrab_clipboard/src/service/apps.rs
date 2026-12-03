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
    if sources_known || apps.iter().any(Option::is_some) {
        return strictest_rule(rules, apps);
    }
    [AppRule::Never, AppRule::Passwords]
        .into_iter()
        .find(|rule| rules.values().any(|have| have == rule))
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

/// True for a bundle id in `PROTECTED_APPS` or under `PROTECTED_PREFIXES`. Only the exact id
/// counts: a helper such as `com.google.Chrome.helper` is not the browser. The other kinds
/// have no list yet, so none of them is protected.
pub fn is_protected(app: &AppId) -> bool {
    match app.kind {
        AppIdKind::Bundle => is_protected_bundle(&app.value),
        AppIdKind::Desktop | AppIdKind::Aumid | AppIdKind::Exe => false,
    }
}

fn is_protected_bundle(bundle_id: &str) -> bool {
    PROTECTED_APPS
        .iter()
        .any(|app| app.eq_ignore_ascii_case(bundle_id))
        || PROTECTED_PREFIXES.iter().any(|prefix| {
            bundle_id.len() > prefix.len()
                && bundle_id.is_char_boundary(prefix.len())
                && bundle_id[..prefix.len()].eq_ignore_ascii_case(prefix)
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
            for app in ["com.apple.Safari", "com.jetbrains.intellij"] {
                assert!(!is_protected(&AppId::new(kind, app)), "{kind:?} {app}");
            }
        }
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
