//! Likely passwords and privacy mode in the history views: how an entry's content is drawn,
//! the text it shows, its remaining time, the actions it offers, and the bar of a held
//! password. Pure functions, no GPUI.

use crate::service::{
    AppRules, Entry, EntryKind, HeldCopy, LIKELY_SECRET_LIFETIME_SECS, PasswordMode,
};
use toolcrab_core::selection::is_protected;

use super::apps_logic::{Banner, offers_never_save, shows_never_save_button};
use toolcrab_platform::AppId;
use toolcrab_ui::{t, tn};

/// Stands for a likely password's text, whatever its length.
pub const MASK: &str = crate::commands::MASK;

/// The settings choices for `[clipboard] passwords`, in order: mode, label, the line under the
/// select.
pub fn password_mode_choices() -> [(PasswordMode, String, String); 4] {
    PasswordMode::ALL.map(|mode| {
        let (label, description) = password_mode_texts(mode);
        (mode, label, description)
    })
}

/// The label and the description of `mode` in the settings.
pub fn password_mode_texts(mode: PasswordMode) -> (String, String) {
    match mode {
        PasswordMode::Skip => (
            t!("clipboard.settings.mode_skip"),
            t!("clipboard.settings.mode_skip_description"),
        ),
        PasswordMode::Expire => (
            t!("clipboard.settings.mode_expire"),
            t!("clipboard.settings.mode_expire_description"),
        ),
        PasswordMode::Mark => (
            t!("clipboard.settings.mode_mark"),
            t!("clipboard.settings.mode_mark_description"),
        ),
        PasswordMode::Off => (
            t!("clipboard.settings.mode_off"),
            t!("clipboard.settings.mode_off_description"),
        ),
    }
}

/// The likely password's "Always delete passwords from <App>" button.
pub fn passwords_rule_label(name: &str) -> String {
    t!("clipboard.password.always_delete", app = name)
}

/// How an entry's content (text, picture, file names, link) is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentLook {
    Shown,
    /// A likely password's dots (`MASK`).
    Masked,
    /// Privacy mode's neutral placeholder of the same size.
    Hidden,
}

/// The one decision of how an entry's content is drawn: with `privacy` mode on, whether the
/// pointer is on the entry (`hovered`), whether it is a likely password (`likely`) and whether
/// its eye button shows it (`revealed`, ignored unless `likely`). A likely password keeps its
/// dots until its eye shows it, whatever the pointer does; privacy mode then also needs the
/// pointer on it.
pub fn content_look(privacy: bool, hovered: bool, likely: bool, revealed: bool) -> ContentLook {
    if likely && !revealed {
        ContentLook::Masked
    } else if privacy && !hovered {
        ContentLook::Hidden
    } else {
        ContentLook::Shown
    }
}

/// The entry under the pointer after entry `id` reports the pointer entering (`entered`) or
/// leaving it, from `current`. A leave of another entry changes nothing, as the next entry's
/// enter can come before the previous one's leave.
pub fn hover_change(current: Option<String>, id: &str, entered: bool) -> Option<String> {
    match (entered, current) {
        (true, _) => Some(id.to_string()),
        (false, Some(current)) if current != id => Some(current),
        (false, _) => None,
    }
}

/// The text of a text or link entry as every view shows it (card, row, search): `MASK` for a
/// likely password unless `revealed`; `None` for images and files.
pub fn shown_text(entry: &Entry, revealed: bool) -> Option<&str> {
    let text = match &entry.kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => text.as_str(),
        EntryKind::Image { .. } | EntryKind::Files { .. } => return None,
    };
    Some(if entry.is_likely_secret() && !revealed {
        MASK
    } else {
        text
    })
}

/// "deleted in N m" (whole minutes left, rounded up) or "deleted soon" (under a minute, also
/// past due) for a likely password that auto delete will remove at `now` (Unix seconds);
/// `None` when it will not (auto delete off, pinned, not likely).
pub fn deletes_in(entry: &Entry, now: u64, auto_delete: bool) -> Option<String> {
    if !auto_delete || !entry.is_likely_secret() || entry.pinned {
        return None;
    }
    let left = (entry.created_at + LIKELY_SECRET_LIFETIME_SECS).saturating_sub(now);
    Some(if left < 60 {
        t!("clipboard.password.deleted_soon")
    } else {
        tn!("clipboard.password.deleted_in", left.div_ceil(60))
    })
}

/// The buttons an entry shows besides Delete, which every entry has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntryActions {
    pub pin: bool,
    /// The eye that shows a likely password's text.
    pub reveal: bool,
    /// "Keep": the entry is not a password.
    pub keep: bool,
    /// "Always delete passwords from <App>".
    pub passwords_rule: bool,
    /// "Never save from <App>".
    pub never_save: bool,
}

/// The actions of `entry` among `entries` (the whole history) with `rules` in `mode`: a likely
/// password trades pin for reveal and Keep, and offers the app buttons by its own rules ("Always
/// delete passwords" only where likely passwords are saved at all).
pub fn entry_actions(
    entry: &Entry,
    entries: &[Entry],
    rules: &AppRules,
    mode: PasswordMode,
) -> EntryActions {
    if entry.is_likely_secret() {
        return EntryActions {
            pin: false,
            reveal: true,
            keep: true,
            passwords_rule: mode.saves_marked()
                && shows_passwords_rule_button(&entry.kind, entry.app(), rules),
            never_save: shows_never_save_for_likely(entry, entries),
        };
    }
    EntryActions {
        pin: true,
        never_save: shows_never_save_button(&entry.kind, entry.app()),
        ..EntryActions::default()
    }
}

/// Whether a likely password of `kind` from `source_app` offers "Always delete passwords from
/// <App>": a text from a named app that is not Toolcrab, not protected and has no rule yet.
pub fn shows_passwords_rule_button(
    kind: &EntryKind,
    source_app: Option<&AppId>,
    rules: &AppRules,
) -> bool {
    kind.is_text()
        && offers_never_save(source_app)
        && source_app.is_some_and(|app| !is_protected(app) && !rules.contains_key(app))
}

/// How many of an app's newest text entries must all be likely passwords for a likely entry to
/// offer "Never save from <App>", and the fewest other entries that withdraw it.
pub const NEVER_SAVE_STREAK: usize = 3;

/// Whether likely password `entry` offers "Never save from <App>": the app could get the button
/// at all, its `NEVER_SAVE_STREAK` newest entries in `entries` are likely passwords, and it has
/// fewer than `NEVER_SAVE_STREAK` other entries (an app mostly used for passwords).
pub fn shows_never_save_for_likely(entry: &Entry, entries: &[Entry]) -> bool {
    let Some(app) = entry
        .app()
        .filter(|app| shows_never_save_button(&entry.kind, Some(app)))
    else {
        return false;
    };
    let mut own: Vec<&Entry> = entries.iter().filter(|e| e.app() == Some(app)).collect();
    own.sort_by_key(|e| std::cmp::Reverse(e.created_at));
    let streak = own
        .iter()
        .take(NEVER_SAVE_STREAK)
        .filter(|e| e.is_likely_secret())
        .count();
    let others = own.iter().filter(|e| !e.is_likely_secret()).count();
    streak == NEVER_SAVE_STREAK && others < NEVER_SAVE_STREAK
}

/// What the bar does after a history change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldBar {
    /// Show the bar of this held copy (it replaces any other bar: the service ended that undo
    /// when it held the copy).
    Show(HeldCopy),
    /// The held copy's undo is over.
    Clear,
    Keep,
}

/// The bar's next state from the one shown and the copy held now
/// (`ClipboardHandle::held_password`).
pub fn held_bar(current: Option<&Banner>, held: Option<&HeldCopy>) -> HeldBar {
    let shown = current.and_then(Banner::held_id);
    match held {
        Some(held) if shown == Some(held.id.as_str()) => HeldBar::Keep,
        Some(held) => HeldBar::Show(held.clone()),
        None if shown.is_some() => HeldBar::Clear,
        None => HeldBar::Keep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{AppRule, SecretMark};
    use std::path::PathBuf;

    const NOW: u64 = 1_800_000_000;
    const NOTES: &str = "com.apple.Notes";
    const SAFARI: &str = "com.apple.Safari";
    const OWN: &str = "org.toolcrab.Toolcrab";

    fn text(text: &str) -> EntryKind {
        EntryKind::Text { text: text.into() }
    }

    fn link() -> EntryKind {
        EntryKind::Link {
            url: "https://a.b/c".into(),
        }
    }

    fn image() -> EntryKind {
        EntryKind::Image {
            file: "a.png".into(),
            sha256: String::new(),
            width: None,
            height: None,
        }
    }

    fn files() -> EntryKind {
        EntryKind::Files {
            paths: vec![PathBuf::from("/tmp/a")],
        }
    }

    fn entry(id: &str, kind: EntryKind, app: Option<&str>, mark: Option<SecretMark>) -> Entry {
        Entry {
            id: id.into(),
            kind,
            created_at: NOW,
            pinned: false,
            source_app: app.map(AppId::from),
            rich: None,
            secret: mark,
            origin: None,
        }
    }

    fn likely(id: &str, app: &str, created_at: u64) -> Entry {
        Entry {
            created_at,
            ..entry(id, text("pw"), Some(app), Some(SecretMark::Likely))
        }
    }

    fn plain(id: &str, app: &str, created_at: u64) -> Entry {
        Entry {
            created_at,
            ..entry(id, text(id), Some(app), None)
        }
    }

    #[test]
    fn content_look_over_every_combination() {
        use ContentLook::{Hidden, Masked, Shown};
        // (privacy, hovered, likely, revealed) → look
        let table = [
            ((false, false, false, false), Shown),
            ((false, false, false, true), Shown),
            ((false, true, false, false), Shown),
            ((false, true, false, true), Shown),
            ((false, false, true, false), Masked),
            ((false, false, true, true), Shown),
            ((false, true, true, false), Masked),
            ((false, true, true, true), Shown),
            ((true, false, false, false), Hidden),
            ((true, false, false, true), Hidden),
            ((true, true, false, false), Shown),
            ((true, true, false, true), Shown),
            ((true, false, true, false), Masked),
            ((true, false, true, true), Hidden),
            ((true, true, true, false), Masked),
            ((true, true, true, true), Shown),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for ((privacy, hovered, likely, revealed), want) in table {
            assert!(seen.insert((privacy, hovered, likely, revealed)));
            assert_eq!(
                content_look(privacy, hovered, likely, revealed),
                want,
                "privacy {privacy} hovered {hovered} likely {likely} revealed {revealed}"
            );
        }
        assert_eq!(seen.len(), 16, "every combination once");
    }

    #[test]
    fn hover_never_shows_a_password_and_privacy_never_shows_an_unpointed_entry() {
        for (privacy, likely, revealed) in [false, true]
            .into_iter()
            .flat_map(|a| [false, true].map(|b| (a, b)))
            .flat_map(|(a, b)| [false, true].map(|c| (a, b, c)))
        {
            let still = content_look(privacy, false, likely, revealed);
            let pointed = content_look(privacy, true, likely, revealed);
            if likely && !revealed {
                assert_eq!((still, pointed), (ContentLook::Masked, ContentLook::Masked));
            }
            if privacy {
                assert_ne!(still, ContentLook::Shown, "{likely} {revealed}");
            }
        }
    }

    #[test]
    fn hover_follows_enter_and_leave_in_either_order() {
        let some = |id: &str| Some(id.to_string());
        assert_eq!(hover_change(None, "a", true), some("a"));
        assert_eq!(hover_change(some("a"), "a", false), None);
        assert_eq!(hover_change(None, "a", false), None, "a stray leave");
        assert_eq!(
            hover_change(some("a"), "b", true),
            some("b"),
            "enter b first"
        );
        assert_eq!(
            hover_change(some("b"), "a", false),
            some("b"),
            "then a's late leave"
        );
        assert_eq!(hover_change(some("a"), "a", true), some("a"), "enter twice");
        assert_eq!(hover_change(some("b"), "b", false), None);
    }

    #[test]
    fn shown_text_hides_only_an_unrevealed_likely_text() {
        let secret = "line one\nline two of a long token-ish thing";
        let likely = entry("l", text(secret), None, Some(SecretMark::Likely));
        assert_eq!(shown_text(&likely, false), Some(MASK));
        assert_eq!(shown_text(&likely, true), Some(secret));
        let short = entry("s", text("a"), None, Some(SecretMark::Likely));
        assert_eq!(
            shown_text(&short, false),
            Some(MASK),
            "same mask for any length"
        );
        assert_eq!(MASK.chars().count(), 8);
        let link = entry("k", link(), None, Some(SecretMark::Likely));
        assert_eq!(shown_text(&link, false), Some(MASK));
        assert_eq!(shown_text(&link, true), Some("https://a.b/c"));
        for revealed in [false, true] {
            let kept = entry("k", text("kept"), None, Some(SecretMark::Kept));
            assert_eq!(shown_text(&kept, revealed), Some("kept"));
            let normal = entry("n", text("normal"), None, None);
            assert_eq!(shown_text(&normal, revealed), Some("normal"));
            for kind in [image(), files()] {
                let marked = entry("i", kind.clone(), None, Some(SecretMark::Likely));
                assert_eq!(shown_text(&marked, revealed), None);
                assert_eq!(shown_text(&entry("i", kind, None, None), revealed), None);
            }
        }
    }

    #[test]
    fn the_remaining_time_counts_whole_minutes_up_and_says_soon_in_the_last_one() {
        let at = |age: u64| {
            let mut entry = likely("l", NOTES, NOW);
            entry.created_at = NOW - age;
            deletes_in(&entry, NOW, true)
        };
        assert_eq!(at(0).as_deref(), Some("deleted in 5 m"), "0 s");
        assert_eq!(
            at(59).as_deref(),
            Some("deleted in 5 m"),
            "59 s: 4 m 1 s left"
        );
        assert_eq!(at(60).as_deref(), Some("deleted in 4 m"), "60 s");
        assert_eq!(at(61).as_deref(), Some("deleted in 4 m"));
        assert_eq!(
            at(4 * 60).as_deref(),
            Some("deleted in 1 m"),
            "a minute left"
        );
        assert_eq!(at(4 * 60 + 1).as_deref(), Some("deleted soon"));
        assert_eq!(at(4 * 60 + 59).as_deref(), Some("deleted soon"), "4 m 59 s");
        assert_eq!(at(5 * 60).as_deref(), Some("deleted soon"), "5 m: due");
        assert_eq!(at(60 * 60).as_deref(), Some("deleted soon"), "past due");
        let future = likely("l", NOTES, NOW + 30);
        assert_eq!(
            deletes_in(&future, NOW, true).as_deref(),
            Some("deleted in 6 m"),
            "a clock behind the copy"
        );
    }

    #[test]
    fn the_remaining_minutes_read_as_one_text_for_any_count() {
        for (count, want) in [
            (0, "deleted in 0 m"),
            (1, "deleted in 1 m"),
            (2, "deleted in 2 m"),
            (5, "deleted in 5 m"),
            (120, "deleted in 120 m"),
        ] {
            assert_eq!(
                toolcrab_ui::i18n::plural_in("en", "clipboard.password.deleted_in", count, &[]),
                want
            );
        }
        assert_eq!(
            passwords_rule_label("Notes"),
            "Always delete passwords from Notes"
        );
    }

    #[test]
    fn no_remaining_time_without_auto_delete_or_for_pinned_kept_and_plain() {
        let likely = likely("l", NOTES, NOW);
        assert_eq!(deletes_in(&likely, NOW, false), None, "auto delete off");
        let pinned = Entry {
            pinned: true,
            ..likely.clone()
        };
        assert_eq!(deletes_in(&pinned, NOW, true), None);
        let kept = entry("k", text("x"), Some(NOTES), Some(SecretMark::Kept));
        assert_eq!(deletes_in(&kept, NOW, true), None);
        assert_eq!(deletes_in(&plain("p", NOTES, NOW), NOW, true), None);
    }

    #[test]
    fn the_passwords_rule_button_over_the_whole_grid() {
        let ruled = |rule| -> AppRules {
            [(AppId::from(NOTES), rule), (AppId::from(SAFARI), rule)]
                .into_iter()
                .collect()
        };
        for (rules, has_rule) in [
            (AppRules::new(), false),
            (ruled(AppRule::Never), true),
            (ruled(AppRule::Passwords), true),
        ] {
            for kind in [text("x"), link(), image(), files()] {
                for app in [None, Some(""), Some(NOTES), Some(SAFARI), Some(OWN)] {
                    let want = kind.is_text() && app == Some(NOTES) && !has_rule;
                    assert_eq!(
                        shows_passwords_rule_button(&kind, app.map(AppId::from).as_ref(), &rules),
                        want,
                        "{kind:?} {app:?} rule {has_rule}"
                    );
                }
            }
        }
        let other: AppRules = [(AppId::from("com.other"), AppRule::Never)]
            .into_iter()
            .collect();
        assert!(
            shows_passwords_rule_button(&text("x"), Some(&AppId::from(NOTES)), &other),
            "another app's rule does not count"
        );
    }

    #[test]
    fn entry_actions_over_kind_source_protection_own_app_rule_and_mark() {
        use SecretMark::{Kept, Likely};
        let ruled: AppRules = [(AppId::from(NOTES), AppRule::Passwords)]
            .into_iter()
            .collect();
        for (rules, mode) in [AppRules::new(), ruled]
            .into_iter()
            .flat_map(|rules| PasswordMode::ALL.map(|mode| (rules.clone(), mode)))
        {
            for kind in [text("x"), link(), image(), files()] {
                for app in [None, Some(NOTES), Some(SAFARI), Some(OWN)] {
                    for mark in [None, Some(Kept), Some(Likely)] {
                        let one = entry("e", kind.clone(), app, mark);
                        let got = entry_actions(&one, std::slice::from_ref(&one), &rules, mode);
                        let named_text = kind.is_text() && app.is_some();
                        let ordinary_app = named_text && app == Some(NOTES);
                        let case = format!("{kind:?} {app:?} {mark:?} {rules:?} {mode:?}");
                        if mark == Some(Likely) {
                            assert_eq!(
                                got,
                                EntryActions {
                                    pin: false,
                                    reveal: true,
                                    keep: true,
                                    passwords_rule: ordinary_app
                                        && rules.is_empty()
                                        && mode.saves_marked(),
                                    never_save: false,
                                },
                                "{case}: one likely entry is no streak"
                            );
                        } else {
                            assert_eq!(
                                got,
                                EntryActions {
                                    pin: true,
                                    never_save: ordinary_app,
                                    ..EntryActions::default()
                                },
                                "{case}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn never_save_on_a_likely_entry_needs_three_likely_in_a_row() {
        let streak = |count: usize| -> Vec<Entry> {
            (0..count)
                .map(|i| likely(&format!("l{i}"), NOTES, NOW - i as u64))
                .collect()
        };
        for (count, want) in [(1, false), (2, false), (3, true), (4, true)] {
            let entries = streak(count);
            assert_eq!(
                shows_never_save_for_likely(&entries[0], &entries),
                want,
                "{count} likely"
            );
        }
        let mut broken = streak(3);
        broken.insert(1, plain("p", NOTES, NOW - 1));
        broken[2].created_at = NOW - 2;
        broken[3].created_at = NOW - 3;
        assert!(
            !shows_never_save_for_likely(&broken[0], &broken),
            "a plain copy among the newest 3"
        );
        let mut older_plain = streak(3);
        for i in 0..2 {
            older_plain.push(plain(&format!("p{i}"), NOTES, NOW - 100 - i));
        }
        assert!(
            shows_never_save_for_likely(&older_plain[0], &older_plain),
            "2 older plain copies"
        );
        older_plain.push(plain("p2", NOTES, NOW - 200));
        assert!(
            !shows_never_save_for_likely(&older_plain[0], &older_plain),
            "3 plain copies: the app is used for more than passwords"
        );
        let mut kept = streak(3);
        kept[2].secret = Some(SecretMark::Kept);
        assert!(
            !shows_never_save_for_likely(&kept[0], &kept),
            "a kept one breaks the streak"
        );
    }

    #[test]
    fn other_apps_interleaved_do_not_count_and_protected_apps_never_get_it() {
        let entries = vec![
            likely("a1", NOTES, NOW),
            plain("o1", "com.other", NOW - 1),
            plain("o2", "com.other", NOW - 2),
            likely("a2", NOTES, NOW - 3),
            plain("o3", "com.other", NOW - 4),
            likely("a3", NOTES, NOW - 5),
            likely("x", "com.other", NOW - 6),
        ];
        assert!(shows_never_save_for_likely(&entries[0], &entries));
        assert!(
            !shows_never_save_for_likely(&entries[6], &entries),
            "the other app: 1 likely, 3 plain"
        );
        let protected: Vec<Entry> = (0..4)
            .map(|i| likely(&format!("s{i}"), SAFARI, NOW - i))
            .collect();
        assert!(!shows_never_save_for_likely(&protected[0], &protected));
        let own: Vec<Entry> = (0..4)
            .map(|i| likely(&format!("t{i}"), OWN, NOW - i))
            .collect();
        assert!(!shows_never_save_for_likely(&own[0], &own));
        let unnamed = entry("u", text("pw"), None, Some(SecretMark::Likely));
        assert!(!shows_never_save_for_likely(
            &unnamed,
            &[unnamed.clone(), unnamed.clone(), unnamed.clone()]
        ));
        let mut pinned_first = vec![likely("pin", NOTES, NOW - 50)];
        pinned_first[0].pinned = true;
        pinned_first.extend([
            likely("n1", NOTES, NOW),
            likely("n3", NOTES, NOW - 20),
            plain("n2", NOTES, NOW - 10),
        ]);
        assert!(
            !shows_never_save_for_likely(&pinned_first[1], &pinned_first),
            "newest by copy time, not by list order"
        );
    }

    #[test]
    fn every_mode_has_its_own_label_and_description() {
        let choices = password_mode_choices();
        let labels: std::collections::BTreeSet<&str> =
            choices.iter().map(|(_, label, _)| label.as_str()).collect();
        assert_eq!(labels.len(), PasswordMode::ALL.len());
        assert_eq!(choices.map(|(mode, ..)| mode), PasswordMode::ALL);
        for (mode, label, description) in password_mode_choices() {
            assert_eq!(password_mode_texts(mode), (label, description));
        }
        for mode in PasswordMode::ALL {
            let (label, description) = password_mode_texts(mode);
            assert!(!label.is_empty() && !description.is_empty(), "{mode:?}");
        }
        assert_eq!(password_mode_texts(PasswordMode::Skip).0, "Don't save it");
        assert_eq!(
            password_mode_texts(PasswordMode::Expire).0,
            "Save, delete after 5 minutes"
        );
        assert_eq!(
            password_mode_texts(PasswordMode::Mark).0,
            "Save and mark it"
        );
        assert_eq!(
            password_mode_texts(PasswordMode::Off).0,
            "Save like any text"
        );
        assert!(
            password_mode_texts(PasswordMode::Off)
                .1
                .contains("saves passwords and tokens like any other text")
        );
    }

    #[test]
    fn the_held_bar_shows_follows_and_ends_with_the_hold() {
        let copy = |id: &str, skipped| HeldCopy {
            id: id.into(),
            app: Some("com.v".into()),
            skipped,
        };
        let held = |id: &str| Banner::Held {
            id: id.into(),
            app: "com.v".into(),
            name: "V".into(),
        };
        let skipped = |id: &str| Banner::Skipped { id: id.into() };
        let undo = Banner::Undo {
            app: "a".into(),
            name: "A".into(),
        };
        assert_eq!(held_bar(None, None), HeldBar::Keep);
        assert_eq!(
            held_bar(None, Some(&copy("1", false))),
            HeldBar::Show(copy("1", false))
        );
        assert_eq!(
            held_bar(Some(&held("1")), Some(&copy("1", false))),
            HeldBar::Keep
        );
        assert_eq!(
            held_bar(Some(&skipped("1")), Some(&copy("1", true))),
            HeldBar::Keep
        );
        assert_eq!(
            held_bar(Some(&skipped("1")), Some(&copy("2", true))),
            HeldBar::Show(copy("2", true)),
            "a second copy replaced the hold: its own bar and window"
        );
        assert_eq!(held_bar(Some(&held("1")), None), HeldBar::Clear, "ended");
        assert_eq!(held_bar(Some(&skipped("1")), None), HeldBar::Clear);
        assert_eq!(held_bar(Some(&undo), None), HeldBar::Keep);
        assert_eq!(
            held_bar(Some(&undo), Some(&copy("1", true))),
            HeldBar::Show(copy("1", true)),
            "the hold ended that undo"
        );
        assert_eq!(held("1").text(), "Password from V deleted");
        assert_eq!(held("1").button(), "Undo");
        assert_eq!(skipped("1").text(), "Password not saved");
        assert_eq!(skipped("1").button(), "Keep");
        assert_eq!(undo.button(), "Undo");
    }
}
