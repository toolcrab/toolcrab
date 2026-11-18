//! "Never save from <App>" on an entry: when it is offered, the confirm for a protected app,
//! the undo bar, and how an entry's source app is named. Pure functions, no GPUI.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::service::AppRules;
use crate::service::apps::{fallback_name, is_own_app, is_protected};

/// How long the undo bar stays; then the entry's files are deleted.
pub const UNDO_WINDOW: Duration = Duration::from_secs(6);

/// Heights of the bar above the history: the undo line, and the confirm (title, two lines of
/// text, the buttons).
pub const UNDO_BAR_HEIGHT: f32 = 32.0;
pub const CONFIRM_BAR_HEIGHT: f32 = 92.0;

/// The bar above the history, shared by every window that shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Banner {
    /// A protected app: nothing changed yet; "Never save" goes on, Cancel drops it.
    Confirm {
        entry_id: String,
        app: String,
        name: String,
    },
    /// The entry is gone and the rule set; Undo brings both back while it shows.
    Undo { app: String, name: String },
}

impl Banner {
    pub fn height(&self) -> f32 {
        match self {
            Banner::Confirm { .. } => CONFIRM_BAR_HEIGHT,
            Banner::Undo { .. } => UNDO_BAR_HEIGHT,
        }
    }
}

/// The height the bar adds above the history (with its gap); 0 without one.
pub fn banner_height(banner: Option<&Banner>, gap: f32) -> f32 {
    banner.map_or(0.0, |banner| banner.height() + gap)
}

/// What the action starts with for an entry from `app`: the confirm for a protected app,
/// else the change at once (`None`).
pub fn first_step(entry_id: &str, app: &str, name: &str) -> Option<Banner> {
    is_protected(app).then(|| Banner::Confirm {
        entry_id: entry_id.to_string(),
        app: app.to_string(),
        name: name.to_string(),
    })
}

/// Whether an entry from `source_app` offers the action: it has a source app, not Toolcrab.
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

/// The confirm's buttons, in order; the second is the one that goes on.
pub const CONFIRM_BUTTONS: [&str; 2] = ["Cancel", "Never save"];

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

    #[test]
    fn only_protected_apps_ask_first() {
        assert_eq!(
            first_step("e1", "com.apple.Safari", "Safari"),
            Some(Banner::Confirm {
                entry_id: "e1".into(),
                app: "com.apple.Safari".into(),
                name: "Safari".into(),
            })
        );
        assert_eq!(
            first_step("e1", "com.jetbrains.goland", "GoLand").map(|b| b.height()),
            Some(CONFIRM_BAR_HEIGHT)
        );
        assert_eq!(first_step("e1", "com.apple.Notes", "Notes"), None);
        assert_eq!(first_step("e1", "com.google.Chrome.helper", "Chrome"), None);
    }

    #[test]
    fn the_action_is_offered_for_other_apps_only() {
        assert!(offers_never_save(Some("com.apple.Notes")));
        assert!(
            offers_never_save(Some("com.apple.Safari")),
            "protected: offered, then asked"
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
    fn the_bar_adds_its_height_and_the_gap_only_while_shown() {
        let undo = Banner::Undo {
            app: "a".into(),
            name: "A".into(),
        };
        assert_eq!(banner_height(None, 8.0), 0.0);
        assert_eq!(banner_height(Some(&undo), 8.0), UNDO_BAR_HEIGHT + 8.0);
        let confirm = first_step("e", "com.apple.Terminal", "Terminal").unwrap();
        assert_eq!(banner_height(Some(&confirm), 0.0), CONFIRM_BAR_HEIGHT);
        assert!(UNDO_WINDOW >= Duration::from_secs(5) && UNDO_WINDOW <= Duration::from_secs(10));
    }
}
