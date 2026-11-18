//! Per-app rules for the history (`[clipboard] apps`), and the apps whose rule is confirmed
//! first. Pure functions.

use std::collections::BTreeMap;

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

/// Bundle id → rule.
pub type AppRules = BTreeMap<String, AppRule>;

/// The rules of a `[clipboard] apps` table. A word this version does not know is left out,
/// so that app is saved as usual (and the word stays in the file).
pub fn rules_from_config(apps: &BTreeMap<String, String>) -> AppRules {
    apps.iter()
        .filter_map(|(app, word)| Some((app.clone(), AppRule::parse(word)?)))
        .collect()
}

/// Whether a copy made in `source_app` is saved; a copy from an unknown app always is.
pub fn saves_from(rules: &AppRules, source_app: Option<&str>) -> bool {
    source_app.is_none_or(|app| rules.get(app) != Some(&AppRule::Never))
}

/// Whether a likely password copied in `source_app` is held back instead of saved.
pub fn holds_passwords(rules: &AppRules, source_app: Option<&str>) -> bool {
    source_app.is_some_and(|app| rules.get(app) == Some(&AppRule::Passwords))
}

/// Browsers, terminals and editors: most of what people copy comes from them, so "never save"
/// is confirmed first. Matched without regard to case.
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

/// True for an app in `PROTECTED_APPS` or under `PROTECTED_PREFIXES`. Only the exact id
/// counts: a helper such as `com.google.Chrome.helper` is not the browser.
pub fn is_protected(bundle_id: &str) -> bool {
    PROTECTED_APPS
        .iter()
        .any(|app| app.eq_ignore_ascii_case(bundle_id))
        || PROTECTED_PREFIXES.iter().any(|prefix| {
            bundle_id.len() > prefix.len()
                && bundle_id.is_char_boundary(prefix.len())
                && bundle_id[..prefix.len()].eq_ignore_ascii_case(prefix)
        })
}

/// Toolcrab's own bundle ids (the release and the dev build): never offered a rule.
pub fn is_own_app(bundle_id: &str) -> bool {
    matches!(
        bundle_id,
        "org.toolcrab.Toolcrab" | "org.toolcrab.Toolcrab.dev"
    )
}

/// The name shown for an app that is not installed: the last part of its bundle id.
pub fn fallback_name(bundle_id: &str) -> String {
    bundle_id
        .rsplit('.')
        .find(|part| !part.trim().is_empty())
        .unwrap_or(bundle_id)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
                ("com.a".to_string(), AppRule::Never),
                ("com.b".to_string(), AppRule::Passwords),
                ("com.d".to_string(), AppRule::Never)
            ]
        );
    }

    #[test]
    fn only_a_never_app_is_skipped_and_an_unknown_source_is_saved() {
        let rules = rules_from_config(&config(&[("com.banned", "never"), ("com.x", "later")]));
        assert!(!saves_from(&rules, Some("com.banned")));
        assert!(saves_from(&rules, Some("com.other")));
        assert!(
            saves_from(&rules, Some("com.x")),
            "an unknown rule word saves"
        );
        assert!(saves_from(&rules, None));
        assert!(
            saves_from(&rules, Some("com.BANNED")),
            "rule keys are exact"
        );
        assert!(saves_from(&AppRules::new(), Some("com.banned")));
    }

    #[test]
    fn a_passwords_app_is_saved_but_holds_its_passwords() {
        let rules = rules_from_config(&config(&[
            ("com.vault", "passwords"),
            ("com.banned", "never"),
        ]));
        assert!(saves_from(&rules, Some("com.vault")));
        assert!(holds_passwords(&rules, Some("com.vault")));
        assert!(!holds_passwords(&rules, Some("com.banned")));
        assert!(!holds_passwords(&rules, Some("com.other")));
        assert!(!holds_passwords(&rules, Some("com.VAULT")));
        assert!(!holds_passwords(&rules, None));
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
            assert!(is_protected(app), "{app}");
        }
        assert!(PROTECTED_APPS.iter().all(|app| is_protected(app)));
    }

    #[test]
    fn jetbrains_apps_are_protected_by_prefix_only_with_something_after_it() {
        for app in [
            "com.jetbrains.intellij",
            "com.jetbrains.rustrover",
            "com.jetbrains.x",
        ] {
            assert!(is_protected(app), "{app}");
        }
        for near in [
            "com.jetbrains",
            "com.jetbrains.",
            "com.jetbrainsx.idea",
            "jetbrains.idea",
        ] {
            assert!(!is_protected(near), "{near}");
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
            assert!(!is_protected(near), "{near:?}");
        }
        assert!(is_protected("com.apple.safari"));
        assert!(is_protected("COM.GOOGLE.CHROME"));
        assert!(is_protected("COM.JETBRAINS.goland"));
        assert!(
            !is_protected("com.jetbräins.idea"),
            "not ASCII: no match, no panic"
        );
        assert!(
            !is_protected("com.jetbrain€"),
            "a cut inside a character: no panic"
        );
    }

    #[test]
    fn only_toolcrabs_own_ids_are_its_own() {
        assert!(is_own_app("org.toolcrab.Toolcrab"));
        assert!(is_own_app("org.toolcrab.Toolcrab.dev"));
        for other in [
            "org.toolcrab",
            "org.toolcrab.Toolcrab.other",
            "org.toolcrab.toolcrab",
            "",
        ] {
            assert!(!is_own_app(other), "{other:?}");
        }
    }

    #[test]
    fn the_fallback_name_is_the_last_part_of_the_bundle_id() {
        assert_eq!(fallback_name("com.apple.Safari"), "Safari");
        assert_eq!(fallback_name("dev.warp.Warp-Stable"), "Warp-Stable");
        assert_eq!(fallback_name("single"), "single");
        assert_eq!(fallback_name("com.example."), "example", "a trailing dot");
        assert_eq!(fallback_name("com.example. "), "example");
        assert_eq!(fallback_name(""), "");
        assert_eq!(
            fallback_name("..."),
            "...",
            "nothing but dots: the id itself"
        );
        assert_eq!(fallback_name("org.пример.Программа"), "Программа");
    }
}
