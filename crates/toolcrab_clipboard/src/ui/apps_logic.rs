//! "Never save from <App>" on an entry: when its button shows, the undo bar, the confirm
//! the settings page asks for a protected app, and how an entry's source app is named. Pure
//! functions, no GPUI.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::service::apps::{fallback_name, is_own_app, is_protected};
use crate::service::{AppRule, AppRules, EntryKind, copied_hint};

/// How long the undo bar stays; then the entry's files are deleted.
pub const UNDO_WINDOW: Duration = Duration::from_secs(6);

/// Height of the undo line above the history.
pub const UNDO_BAR_HEIGHT: f32 = 32.0;

/// The bar above the history, shared by every window that shows it. Each offers Undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Banner {
    /// "Never save": the entry is gone and the rule set; Undo brings both back while it shows.
    Undo { app: String, name: String },
    /// "Always delete passwords": the entry is gone and the `Passwords` rule set; Undo brings
    /// both back.
    PasswordsRule { app: String, name: String },
    /// A likely password from an app with the `Passwords` rule was not saved; Undo brings it
    /// back. It lasts `PASSWORD_UNDO_WINDOW`; `id` is the held copy's.
    Held {
        id: String,
        app: String,
        name: String,
    },
    /// A likely password was not saved (`PasswordMode::Skip`); Keep stores it. It lasts
    /// `PASSWORD_UNDO_WINDOW`.
    Skipped { id: String },
}

impl Banner {
    pub fn height(&self) -> f32 {
        UNDO_BAR_HEIGHT
    }

    /// The bar's sentence.
    pub fn text(&self) -> String {
        match self {
            Banner::Undo { name, .. } => undo_text(name),
            Banner::PasswordsRule { name, .. } => passwords_rule_undo_text(name),
            Banner::Held { name, .. } => held_text(name),
            Banner::Skipped { .. } => SKIPPED_TEXT.into(),
        }
    }

    /// The bar's button: Keep stores a skipped password, Undo reverts the rest.
    pub fn button(&self) -> &'static str {
        match self {
            Banner::Skipped { .. } => "Keep",
            _ => "Undo",
        }
    }

    /// The held copy the bar is about, if it is about one.
    pub fn held_id(&self) -> Option<&str> {
        match self {
            Banner::Held { id, .. } | Banner::Skipped { id } => Some(id),
            Banner::Undo { .. } | Banner::PasswordsRule { .. } => None,
        }
    }
}

/// The height the bar adds above the history (with its gap); 0 without one.
pub fn banner_height(banner: Option<&Banner>, gap: f32) -> f32 {
    banner.map_or(0.0, |banner| banner.height() + gap)
}

/// Whether an entry of `kind` from `source_app` shows the "Never save" button: only text
/// names its app. A protected app gets its rule only from the settings page, which confirms
/// first, so one click on a card never bans it.
pub fn shows_never_save_button(kind: &EntryKind, source_app: Option<&str>) -> bool {
    kind.is_text()
        && offers_never_save(source_app)
        && source_app.is_some_and(|app| !is_protected(app))
}

/// The label shown where a text entry shows its app: `Image`, `File`, `N files`; `None` for
/// text and links.
pub fn kind_label(kind: &EntryKind) -> Option<String> {
    match kind {
        EntryKind::Text { .. } | EntryKind::Link { .. } => None,
        EntryKind::Files { paths } if paths.len() == 1 => Some("File".into()),
        EntryKind::Image { .. } | EntryKind::Files { .. } => Some(copied_hint(kind)),
    }
}

/// Whether `source_app` can get a rule at all: it is named and it is not Toolcrab.
pub fn offers_never_save(source_app: Option<&str>) -> bool {
    source_app.is_some_and(|app| !app.trim().is_empty() && !is_own_app(app))
}

/// The name shown for an app: its installed name, else the last part of its bundle id.
pub fn app_name(app: &str, installed_name: Option<&str>) -> String {
    installed_name
        .filter(|name| !name.trim().is_empty())
        .map_or_else(|| fallback_name(app), str::to_string)
}

pub fn action_label(name: &str) -> String {
    format!("Never save from {name}")
}

pub fn confirm_title(name: &str) -> String {
    format!("Never save from {name}?")
}

pub fn confirm_text(name: &str) -> String {
    format!("Toolcrab will stop saving everything you copy in {name}.")
}

pub fn undo_text(name: &str) -> String {
    format!("Copies from {name} are no longer saved.")
}

pub fn passwords_rule_undo_text(name: &str) -> String {
    format!("Passwords from {name} will be deleted.")
}

pub const SKIPPED_TEXT: &str = "Password not saved";

pub fn held_text(name: &str) -> String {
    format!("Password from {name} deleted")
}

/// The settings page's confirm buttons, in order; the second is the one that goes on.
pub const CONFIRM_BUTTONS: [&str; 2] = ["Cancel", "Never save"];

/// The rules a row of the settings list can choose, with their labels.
pub const RULE_CHOICES: [(AppRule, &str); 2] = [
    (AppRule::Never, "Never save"),
    (AppRule::Passwords, "Delete passwords"),
];

pub fn rule_label(rule: AppRule) -> &'static str {
    RULE_CHOICES
        .iter()
        .find(|(choice, _)| *choice == rule)
        .map_or("", |(_, label)| label)
}

/// The rule "Add app…" gives `app`: "Delete passwords" for a protected app (no confirm), else
/// "Never save".
pub fn added_rule(app: &str) -> AppRule {
    if is_protected(app) {
        AppRule::Passwords
    } else {
        AppRule::Never
    }
}

/// Whether choosing `rule` for `app` asks first: "Never save" for a protected app.
pub fn needs_confirm(app: &str, rule: AppRule) -> bool {
    rule == AppRule::Never && is_protected(app)
}

/// The settings list without rules.
pub const EMPTY_RULES_TEXT: &str = "Toolcrab saves copies from every app.";

/// The "Add app…" menu without a running app to add.
pub const NO_APPS_TEXT: &str = "No other apps are running";

/// The "Add app…" choices from the running apps `(bundle id, name)`: each app once, without
/// Toolcrab and the apps that have a rule, by name (case does not matter), then bundle id.
pub fn add_choices(running: Vec<(String, String)>, rules: &AppRules) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut choices: Vec<(String, String)> = running
        .into_iter()
        .filter(|(app, _)| offers_never_save(Some(app)) && !rules.contains_key(app))
        .filter(|(app, _)| seen.insert(app.clone()))
        .map(|(app, name)| {
            let name = app_name(&app, Some(&name));
            (app, name)
        })
        .collect();
    choices.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    choices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text() -> EntryKind {
        EntryKind::Text { text: "x".into() }
    }

    fn image() -> EntryKind {
        EntryKind::Image {
            file: "a.png".into(),
            sha256: String::new(),
            width: None,
            height: None,
        }
    }

    fn files(count: usize) -> EntryKind {
        EntryKind::Files {
            paths: (0..count).map(|i| format!("/tmp/{i}").into()).collect(),
        }
    }

    #[test]
    fn the_button_shows_for_text_from_ordinary_apps_only() {
        let link = EntryKind::Link {
            url: "https://a.b".into(),
        };
        for app in [
            "com.apple.Notes",
            "com.google.Chrome.helper",
            "com.jetbrains",
        ] {
            assert!(shows_never_save_button(&text(), Some(app)), "{app}");
            assert!(shows_never_save_button(&link, Some(app)), "{app}");
            assert!(!shows_never_save_button(&image(), Some(app)), "{app}");
            assert!(!shows_never_save_button(&files(1), Some(app)), "{app}");
            assert!(!shows_never_save_button(&files(3), Some(app)), "{app}");
        }
        for protected in [
            "com.google.Chrome",
            "com.apple.Safari",
            "COM.GOOGLE.CHROME",
            "com.jetbrains.goland",
            "com.apple.Terminal",
        ] {
            assert!(
                !shows_never_save_button(&text(), Some(protected)),
                "{protected}"
            );
        }
        for other in [
            None,
            Some(""),
            Some("  "),
            Some("org.toolcrab.Toolcrab"),
            Some("org.toolcrab.Toolcrab.dev"),
        ] {
            assert!(!shows_never_save_button(&text(), other), "{other:?}");
        }
    }

    #[test]
    fn images_and_files_show_their_kind_and_text_shows_none() {
        assert_eq!(kind_label(&text()), None);
        assert_eq!(
            kind_label(&EntryKind::Link {
                url: "https://a.b".into()
            }),
            None
        );
        assert_eq!(kind_label(&image()).as_deref(), Some("Image"));
        assert_eq!(kind_label(&files(1)).as_deref(), Some("File"));
        assert_eq!(kind_label(&files(2)).as_deref(), Some("2 files"));
        assert_eq!(kind_label(&files(100)).as_deref(), Some("100 files"));
        assert_eq!(kind_label(&files(0)).as_deref(), Some("0 files"));
    }

    #[test]
    fn every_named_app_but_toolcrab_can_get_a_rule() {
        assert!(offers_never_save(Some("com.apple.Notes")));
        assert!(
            offers_never_save(Some("com.apple.Safari")),
            "protected: from the settings page"
        );
        assert!(!offers_never_save(None));
        assert!(!offers_never_save(Some("")));
        assert!(!offers_never_save(Some("  ")));
        assert!(!offers_never_save(Some("org.toolcrab.Toolcrab")));
        assert!(!offers_never_save(Some("org.toolcrab.Toolcrab.dev")));
    }

    #[test]
    fn a_missing_app_is_named_by_the_end_of_its_bundle_id() {
        assert_eq!(app_name("com.apple.Safari", Some("Safari")), "Safari");
        assert_eq!(app_name("com.gone.OldEditor", None), "OldEditor");
        assert_eq!(app_name("com.gone.OldEditor", Some("")), "OldEditor");
        assert_eq!(app_name("com.gone.OldEditor", Some("  ")), "OldEditor");
        assert_eq!(app_name("noDots", None), "noDots");
    }

    #[test]
    fn texts_name_the_app() {
        assert_eq!(action_label("Notes"), "Never save from Notes");
        assert_eq!(confirm_title("Safari"), "Never save from Safari?");
        assert_eq!(
            confirm_text("Safari"),
            "Toolcrab will stop saving everything you copy in Safari."
        );
        assert_eq!(undo_text("Notes"), "Copies from Notes are no longer saved.");
        assert_eq!(CONFIRM_BUTTONS, ["Cancel", "Never save"]);
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(app, name)| (app.to_string(), name.to_string()))
            .collect()
    }

    #[test]
    fn add_choices_are_sorted_once_each_without_toolcrab_or_ruled_apps() {
        let rules: AppRules = [("com.ruled".to_string(), crate::service::AppRule::Never)]
            .into_iter()
            .collect();
        let running = pairs(&[
            ("com.zed", "zed"),
            ("com.apple.Notes", "Notes"),
            ("org.toolcrab.Toolcrab.dev", "Toolcrab"),
            ("com.ruled", "Ruled"),
            ("com.apple.Notes", "Notes"),
            ("com.b.Same", "Same"),
            ("com.a.Same", "Same"),
            ("com.blank", " "),
            ("", "No id"),
        ]);
        assert_eq!(
            add_choices(running, &rules),
            pairs(&[
                ("com.blank", "blank"),
                ("com.apple.Notes", "Notes"),
                ("com.a.Same", "Same"),
                ("com.b.Same", "Same"),
                ("com.zed", "zed"),
            ])
        );
        assert_eq!(add_choices(Vec::new(), &rules), []);
        assert_eq!(add_choices(pairs(&[("com.ruled", "Ruled")]), &rules), []);
    }

    #[test]
    fn each_rule_choice_round_trips_and_protected_apps_default_to_passwords() {
        for (rule, label) in RULE_CHOICES {
            assert_eq!(rule_label(rule), label);
            assert_eq!(AppRule::parse(rule.as_config()), Some(rule));
        }
        assert_eq!(rule_label(AppRule::Never), "Never save");
        assert_eq!(rule_label(AppRule::Passwords), "Delete passwords");
        for protected in [
            "com.apple.Safari",
            "COM.GOOGLE.CHROME",
            "com.apple.Terminal",
        ] {
            assert_eq!(added_rule(protected), AppRule::Passwords, "{protected}");
            assert!(needs_confirm(protected, AppRule::Never), "{protected}");
            assert!(!needs_confirm(protected, AppRule::Passwords), "{protected}");
        }
        for ordinary in ["com.apple.Notes", "com.google.Chrome.helper"] {
            assert_eq!(added_rule(ordinary), AppRule::Never, "{ordinary}");
            assert!(!needs_confirm(ordinary, AppRule::Never));
            assert!(!needs_confirm(ordinary, AppRule::Passwords));
        }
    }

    #[test]
    fn the_bar_adds_its_height_and_the_gap_only_while_shown() {
        let undo = Banner::Undo {
            app: "a".into(),
            name: "A".into(),
        };
        assert_eq!(banner_height(None, 8.0), 0.0);
        assert_eq!(banner_height(Some(&undo), 8.0), UNDO_BAR_HEIGHT + 8.0);
        assert_eq!(banner_height(Some(&undo), 0.0), UNDO_BAR_HEIGHT);
        assert!(UNDO_WINDOW >= Duration::from_secs(5) && UNDO_WINDOW <= Duration::from_secs(10));
    }
}
