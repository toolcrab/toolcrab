//! "Never save from `<App>`" on an entry: when its button shows, the undo bar, the confirm
//! the settings page asks for a protected app, and how an entry's source app is named. Pure
//! functions, no GPUI.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::service::apps::fallback_name;
use crate::service::{AgentDelete, AppRule, EntryKind, SelectAppRule};
use toolcrab_core::selection::{is_own_app, is_protected};
use toolcrab_platform::AppId;
use toolcrab_ui::{t, tn};

/// How long the undo bar stays; then the entry's files are deleted.
pub const UNDO_WINDOW: Duration = Duration::from_secs(6);

/// Height of the undo line above the history.
pub const UNDO_BAR_HEIGHT: f32 = 32.0;

/// The bar above the history, shared by every window that shows it. Each offers Undo or Keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Banner {
    /// "Never save": the entry is gone and the rule set; Undo brings both back while it shows.
    Undo { app: String, name: String },
    /// "Always delete passwords": the entry is gone and the [`AppRule::Passwords`] rule set; Undo
    /// brings both back.
    PasswordsRule { app: String, name: String },
    /// A likely password from an app with the [`AppRule::Passwords`] rule was not saved; Undo
    /// brings it back. It lasts [`crate::service::PASSWORD_UNDO_WINDOW`]; `id` is the held copy's.
    Held {
        id: String,
        app: String,
        name: String,
    },
    /// A likely password was not saved ([`crate::service::PasswordMode::Skip`]); Keep stores it. It
    /// lasts [`crate::service::PASSWORD_UNDO_WINDOW`].
    Skipped { id: String },
    /// Entries agent `agent` (its settings key) deleted are held until `until`; Undo brings
    /// them back. `name`: the agent's display name, `None` for an unnamed agent. `saving_off`: see
    /// [`deletion_text`].
    AgentDelete {
        agent: String,
        name: Option<String>,
        count: usize,
        until: Instant,
        saving_off: bool,
    },
}

impl Banner {
    pub fn height(&self) -> f32 {
        UNDO_BAR_HEIGHT
    }

    pub fn text(&self) -> String {
        match self {
            Banner::Undo { name, .. } => undo_text(name),
            Banner::PasswordsRule { name, .. } => passwords_rule_undo_text(name),
            Banner::Held { name, .. } => held_text(name),
            Banner::Skipped { .. } => t!("clipboard.banner.skipped"),
            Banner::AgentDelete {
                name,
                count,
                saving_off,
                ..
            } => deletion_text(agent_deleted_text(name.as_deref(), *count), *saving_off),
        }
    }

    /// The bar's button: Keep stores a skipped password, Undo reverts the rest.
    pub fn button(&self) -> String {
        match self {
            Banner::Skipped { .. } => t!("clipboard.banner.keep"),
            _ => t!("clipboard.banner.undo"),
        }
    }

    /// The held copy the bar is about, if it is about one.
    pub fn held_id(&self) -> Option<&str> {
        match self {
            Banner::Held { id, .. } | Banner::Skipped { id } => Some(id),
            Banner::Undo { .. } | Banner::PasswordsRule { .. } | Banner::AgentDelete { .. } => None,
        }
    }
}

/// The bar for what an agent's deletes hold at `now`; none once its `until` has passed.
/// `name` gives an agent key's display name, `None` for an unnamed agent.
pub fn agent_banner(
    held: Option<&AgentDelete>,
    saving_off: bool,
    now: Instant,
    name: impl Fn(&str) -> Option<String>,
) -> Option<Banner> {
    held.filter(|held| held.count > 0 && now < held.until)
        .map(|held| Banner::AgentDelete {
            agent: held.agent.clone(),
            name: name(&held.agent),
            count: held.count,
            until: held.until,
            saving_off,
        })
}

/// The one bar shown: a never-save or password bar, which lasts seconds, wins; the agent's
/// bar shows before and after it.
pub fn shown_banner<'a>(
    short: Option<&'a Banner>,
    agent: Option<&'a Banner>,
) -> Option<&'a Banner> {
    short.or(agent)
}

/// `text` about deleting entries, saying too that a restart may undo it while `saving_off`
/// ([`crate::ClipboardHandle::saving_off`]).
///
/// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
pub fn deletion_text(text: String, saving_off: bool) -> String {
    if saving_off {
        format!("{text} · {}", t!("clipboard.saving_off"))
    } else {
        text
    }
}

/// `text` about clearing the history, saying too that `damaged` files kept aside go with it
/// ([`crate::ClipboardHandle::damaged_files`]).
///
/// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
pub fn clear_text(text: String, damaged: usize) -> String {
    if damaged > 0 {
        let files = tn!("clipboard.section.clear_damaged", damaged as u64);
        format!("{text} · {files}")
    } else {
        text
    }
}

/// "Codex deleted 3 entries"; a neutral subject without `name`.
pub fn agent_deleted_text(name: Option<&str>, count: usize) -> String {
    match name {
        Some(name) => tn!(
            "clipboard.banner.agent_deleted.agent",
            count as u64,
            agent = name
        ),
        None => tn!("clipboard.banner.agent_deleted", count as u64),
    }
}

/// The height the bar adds above the history (with its gap); 0 without one.
pub fn banner_height(banner: Option<&Banner>, gap: f32) -> f32 {
    banner.map_or(0.0, |banner| banner.height() + gap)
}

/// Whether an entry of `kind` from `source_app` shows the "Never save" button: only text
/// names its app. A protected app gets its rule only from the settings page, which confirms
/// first, so one click on a card never bans it.
pub fn shows_never_save_button(kind: &EntryKind, source_app: Option<&AppId>) -> bool {
    kind.is_text()
        && offers_never_save(source_app)
        && source_app.is_some_and(|app| !is_protected(app))
}

/// The label shown where a text entry shows its app: `Image`, `File`, `N files`; `None` for
/// text and links.
pub fn kind_label(kind: &EntryKind) -> Option<String> {
    match kind {
        EntryKind::Text { .. } | EntryKind::Link { .. } => None,
        EntryKind::Files { paths } if paths.len() == 1 => Some(t!("clipboard.kind.file")),
        EntryKind::Image { .. } => Some(t!("clipboard.kind.image")),
        EntryKind::Files { paths } => Some(tn!("clipboard.kind.files", paths.len() as u64)),
    }
}

/// Whether `source_app` can get a rule at all: it is named and it is not Toolcrab.
pub fn offers_never_save(source_app: Option<&AppId>) -> bool {
    source_app.is_some_and(|app| !app.value.trim().is_empty() && !is_own_app(app))
}

/// The name shown for an app: its installed name, else the last part of its id.
pub fn app_name(app: &AppId, installed_name: Option<&str>) -> String {
    installed_name
        .filter(|name| !name.trim().is_empty())
        .map_or_else(|| fallback_name(app), str::to_string)
}

pub fn action_label(name: &str) -> String {
    t!("clipboard.entry.never_save", app = name)
}

pub fn confirm_title(name: &str) -> String {
    t!("clipboard.settings.confirm_title", app = name)
}

pub fn confirm_text(name: &str) -> String {
    t!("clipboard.settings.confirm_text", app = name)
}

pub fn undo_text(name: &str) -> String {
    t!("clipboard.banner.never_saved", app = name)
}

pub fn passwords_rule_undo_text(name: &str) -> String {
    t!("clipboard.banner.passwords_rule", app = name)
}

pub fn held_text(name: &str) -> String {
    t!("clipboard.banner.held", app = name)
}

/// The settings page's confirm buttons, in order; the second is the one that goes on.
pub fn confirm_buttons() -> [String; 2] {
    [
        t!("clipboard.settings.confirm_cancel"),
        t!("clipboard.settings.confirm_never_save"),
    ]
}

/// The rules a row of the settings list can choose, with their labels.
pub fn rule_choices() -> [(AppRule, String); 2] {
    [AppRule::Never, AppRule::Passwords].map(|rule| (rule, rule_label(rule)))
}

/// The copy-on-select rules a row of the settings list can choose, with their labels.
pub fn select_rule_choices() -> [(SelectAppRule, String); 2] {
    [SelectAppRule::Everywhere, SelectAppRule::Off].map(|rule| (rule, select_rule_label(rule)))
}

pub fn select_rule_label(rule: SelectAppRule) -> String {
    match rule {
        SelectAppRule::Everywhere => t!("clipboard.settings.select_everywhere"),
        SelectAppRule::Off => t!("clipboard.settings.select_off"),
    }
}

pub fn rule_label(rule: AppRule) -> String {
    match rule {
        AppRule::Never => t!("clipboard.settings.rule_never"),
        AppRule::Passwords => t!("clipboard.settings.rule_passwords"),
    }
}

/// The rule "Add app…" gives `app`: "Delete passwords" for a protected app (no confirm), else
/// "Never save".
pub fn added_rule(app: &AppId) -> AppRule {
    if is_protected(app) {
        AppRule::Passwords
    } else {
        AppRule::Never
    }
}

/// Whether choosing `rule` for `app` asks first: "Never save" for a protected app.
pub fn needs_confirm(app: &AppId, rule: AppRule) -> bool {
    rule == AppRule::Never && is_protected(app)
}

/// The settings list without rules.
pub fn empty_rules_text() -> String {
    t!("clipboard.settings.empty_rules")
}

/// The copy-on-select list without apps.
pub fn empty_select_text() -> String {
    t!("clipboard.settings.select_empty")
}

/// The "Add app…" menu without a running app to add.
pub fn no_apps_text() -> String {
    t!("clipboard.settings.no_apps")
}

/// The "Add app…" choices from the running apps `(app, name)`: each app once, without
/// Toolcrab and the apps that have a rule in `rules`, by name (case does not matter), then app.
pub fn add_choices<R>(
    running: Vec<(AppId, String)>,
    rules: &BTreeMap<AppId, R>,
) -> Vec<(AppId, String)> {
    let mut seen = BTreeSet::new();
    let mut choices: Vec<(AppId, String)> = running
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

    fn id(text: &str) -> AppId {
        AppId::parse(text)
    }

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
            assert!(shows_never_save_button(&text(), Some(&id(app))), "{app}");
            assert!(shows_never_save_button(&link, Some(&id(app))), "{app}");
            assert!(!shows_never_save_button(&image(), Some(&id(app))), "{app}");
            assert!(!shows_never_save_button(&files(1), Some(&id(app))), "{app}");
            assert!(!shows_never_save_button(&files(3), Some(&id(app))), "{app}");
        }
        for protected in [
            "com.google.Chrome",
            "com.apple.Safari",
            "COM.GOOGLE.CHROME",
            "com.jetbrains.goland",
            "com.apple.Terminal",
        ] {
            assert!(
                !shows_never_save_button(&text(), Some(&id(protected))),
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
            assert!(
                !shows_never_save_button(&text(), other.map(id).as_ref()),
                "{other:?}"
            );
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
        assert!(offers_never_save(Some(&id("com.apple.Notes"))));
        assert!(
            offers_never_save(Some(&id("com.apple.Safari"))),
            "protected: from the settings page"
        );
        assert!(!offers_never_save(None));
        assert!(!offers_never_save(Some(&id(""))));
        assert!(!offers_never_save(Some(&id("  "))));
        assert!(!offers_never_save(Some(&id("org.toolcrab.Toolcrab"))));
        assert!(!offers_never_save(Some(&id("org.toolcrab.Toolcrab.dev"))));
    }

    #[test]
    fn a_missing_app_is_named_by_the_end_of_its_bundle_id() {
        assert_eq!(app_name(&id("com.apple.Safari"), Some("Safari")), "Safari");
        assert_eq!(app_name(&id("com.gone.OldEditor"), None), "OldEditor");
        assert_eq!(app_name(&id("com.gone.OldEditor"), Some("")), "OldEditor");
        assert_eq!(app_name(&id("com.gone.OldEditor"), Some("  ")), "OldEditor");
        assert_eq!(app_name(&id("noDots"), None), "noDots");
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
        assert_eq!(
            passwords_rule_undo_text("Notes"),
            "Passwords from Notes will be deleted."
        );
        assert_eq!(held_text("Notes"), "Password from Notes deleted");
        assert_eq!(confirm_buttons(), ["Cancel", "Never save"]);
        assert_eq!(empty_rules_text(), "Toolcrab saves copies from every app.");
        assert_eq!(no_apps_text(), "No other apps are running");
    }

    #[test]
    fn each_bar_says_what_happened_and_offers_its_button() {
        let (app, name) = ("com.apple.Notes".to_string(), "Notes".to_string());
        let undo = Banner::Undo {
            app: app.clone(),
            name: name.clone(),
        };
        let rule = Banner::PasswordsRule {
            app: app.clone(),
            name: name.clone(),
        };
        let held = Banner::Held {
            id: "1".into(),
            app,
            name,
        };
        let skipped = Banner::Skipped { id: "2".into() };
        assert_eq!(undo.text(), "Copies from Notes are no longer saved.");
        assert_eq!(rule.text(), "Passwords from Notes will be deleted.");
        assert_eq!(held.text(), "Password from Notes deleted");
        assert_eq!(skipped.text(), "Password not saved");
        for banner in [&undo, &rule, &held] {
            assert_eq!(banner.button(), "Undo", "{banner:?}");
        }
        assert_eq!(skipped.button(), "Keep");
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(AppId, String)> {
        list.iter()
            .map(|(app, name)| (id(app), name.to_string()))
            .collect()
    }

    #[test]
    fn add_choices_are_sorted_once_each_without_toolcrab_or_ruled_apps() {
        let rules: crate::service::AppRules =
            [(id("com.ruled"), AppRule::Never)].into_iter().collect();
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
        let choices = rule_choices();
        assert_eq!(
            choices.each_ref().map(|(rule, _)| *rule),
            [AppRule::Never, AppRule::Passwords]
        );
        for (rule, label) in choices {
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
            assert_eq!(
                added_rule(&id(protected)),
                AppRule::Passwords,
                "{protected}"
            );
            assert!(needs_confirm(&id(protected), AppRule::Never), "{protected}");
            assert!(
                !needs_confirm(&id(protected), AppRule::Passwords),
                "{protected}"
            );
        }
        for ordinary in ["com.apple.Notes", "com.google.Chrome.helper"] {
            assert_eq!(added_rule(&id(ordinary)), AppRule::Never, "{ordinary}");
            assert!(!needs_confirm(&id(ordinary), AppRule::Never));
            assert!(!needs_confirm(&id(ordinary), AppRule::Passwords));
        }
    }

    fn agent_held(count: usize, until: Instant) -> AgentDelete {
        AgentDelete {
            agent: "codex".into(),
            count,
            until,
        }
    }

    fn codex(key: &str) -> Option<String> {
        (key == "codex").then(|| "Codex".to_string())
    }

    #[test]
    fn an_agent_hold_shows_its_bar_until_it_ends() {
        let now = Instant::now();
        let until = now + Duration::from_secs(300);
        let bar = agent_banner(Some(&agent_held(3, until)), false, now, codex).unwrap();
        assert_eq!(
            bar,
            Banner::AgentDelete {
                agent: "codex".into(),
                name: Some("Codex".into()),
                count: 3,
                until,
                saving_off: false,
            }
        );
        assert_eq!(bar.text(), "Codex deleted 3 entries");
        assert_eq!(bar.button(), "Undo");
        assert_eq!(bar.held_id(), None);
        assert_eq!(agent_banner(None, false, now, codex), None, "no hold");
        assert_eq!(
            agent_banner(Some(&agent_held(3, until)), false, until, codex),
            None,
            "its time is up"
        );
        assert_eq!(
            agent_banner(Some(&agent_held(0, until)), false, now, codex),
            None
        );
        let unnamed = AgentDelete {
            agent: "unnamed".into(),
            ..agent_held(1, until)
        };
        let bar = agent_banner(Some(&unnamed), false, now, codex).unwrap();
        assert_eq!(bar.text(), "An agent deleted 1 entry");
    }

    #[test]
    fn the_agent_bar_counts_its_entries_in_each_language() {
        assert_eq!(
            agent_deleted_text(Some("Codex"), 1),
            "Codex deleted 1 entry"
        );
        assert_eq!(agent_deleted_text(None, 21), "An agent deleted 21 entries");
        let uk = |name: Option<&str>, count: u64| match name {
            Some(name) => toolcrab_ui::i18n::plural_in(
                "uk",
                "clipboard.banner.agent_deleted.agent",
                count,
                &[("agent", &name)],
            ),
            None => {
                toolcrab_ui::i18n::plural_in("uk", "clipboard.banner.agent_deleted", count, &[])
            }
        };
        assert_eq!(uk(Some("Codex"), 1), "Codex видалив 1 запис");
        assert_eq!(uk(Some("Codex"), 3), "Codex видалив 3 записи");
        assert_eq!(uk(None, 5), "Агент видалив 5 записів");
        let ru = toolcrab_ui::i18n::plural_in(
            "ru",
            "clipboard.banner.agent_deleted.agent",
            2,
            &[("agent", &"Codex")],
        );
        assert_eq!(ru, "Codex удалил 2 записи");
    }

    #[test]
    fn a_text_about_a_deletion_names_the_restart_only_while_saving_is_off() {
        let text = || "Delete".to_string();
        assert_eq!(deletion_text(text(), false), "Delete");
        assert_eq!(
            deletion_text(text(), true),
            "Delete · a restart may undo this: saving is off"
        );
        let now = Instant::now();
        let held = agent_held(3, now + AGENT_WINDOW);
        let bar = agent_banner(Some(&held), true, now, codex).unwrap();
        assert_eq!(
            bar.text(),
            "Codex deleted 3 entries · a restart may undo this: saving is off"
        );
        assert_eq!(bar.button(), "Undo");
    }

    #[test]
    fn a_text_about_a_clear_names_the_damaged_files_that_go_with_it() {
        let text = |damaged| clear_text("Clear unpinned entries".to_string(), damaged);
        assert_eq!(text(0), "Clear unpinned entries");
        assert_eq!(
            text(1),
            "Clear unpinned entries · 1 damaged history file will be deleted too"
        );
        assert_eq!(
            text(3),
            "Clear unpinned entries · 3 damaged history files will be deleted too"
        );
    }

    #[test]
    fn a_short_bar_shows_first_and_the_agent_bar_before_and_after_it() {
        let now = Instant::now();
        let agent = agent_banner(Some(&agent_held(2, now + AGENT_WINDOW)), false, now, codex);
        let held = Banner::Held {
            id: "1".into(),
            app: "a".into(),
            name: "A".into(),
        };
        assert_eq!(shown_banner(None, None), None);
        assert_eq!(shown_banner(None, agent.as_ref()), agent.as_ref());
        assert_eq!(shown_banner(Some(&held), agent.as_ref()), Some(&held));
        assert_eq!(shown_banner(Some(&held), None), Some(&held));
    }

    const AGENT_WINDOW: Duration = crate::service::AGENT_UNDO_WINDOW;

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
