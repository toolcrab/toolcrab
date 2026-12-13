//! The migration steps of `config.toml` (see `toolcrab_core::migrate`). Steps are append-only:
//! never delete or reorder one, since a file's `config_version` counts the steps applied to it.
//! A rename, a removal, or a narrowed type or range of a released key needs one step. A step
//! must be idempotent: run on a file it already converted, it changes nothing. A step names its
//! keys as literals: they are what that release wrote, whatever the code calls them later.

use toolcrab_core::{move_key, remove_key};

pub(crate) const STEPS: &[toolcrab_core::Step] = &[selection_section];

/// 1: copy on select moved to `[selection]`. `copy_on_select` becomes `quick_action` (`true`:
/// `"copy"`, `false`: `"nothing"`, any other value is dropped); `select_read_only`,
/// `select_fields` and `[clipboard.select_apps]` become `read_only`, `fields` and
/// `[selection.apps]`. Each key moves alone; an absent one stays absent, a present new one wins.
/// A top-level `selection` that is not a table leaves every old key as it is.
fn selection_section(table: &mut toml::Table) {
    if table
        .get("selection")
        .is_some_and(|selection| !selection.is_table())
    {
        return;
    }
    let old = table
        .get("clipboard")
        .and_then(|clipboard| clipboard.get("copy_on_select"))
        .map(toml::Value::as_bool);
    match old {
        Some(Some(on)) => {
            let word = if on { "copy" } else { "nothing" };
            table["clipboard"]["copy_on_select"] = word.into();
        }
        Some(None) => {
            remove_key(table, ("clipboard", "copy_on_select"));
        }
        None => {}
    }
    for (old, new) in [
        ("copy_on_select", "quick_action"),
        ("select_read_only", "read_only"),
        ("select_fields", "fields"),
        ("select_apps", "apps"),
    ] {
        move_key(table, ("clipboard", old), ("selection", new));
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_core::migrate;

    use super::*;

    fn parse(text: &str) -> toml::Table {
        text.parse().unwrap()
    }

    fn stepped(text: &str) -> toml::Table {
        let mut table = parse(text);
        selection_section(&mut table);
        table
    }

    #[test]
    fn each_old_key_moves_alone() {
        for (old, new) in [
            (
                "[clipboard]\ncopy_on_select = true\n",
                "[selection]\nquick_action = \"copy\"\n",
            ),
            (
                "[clipboard]\ncopy_on_select = false\n",
                "[selection]\nquick_action = \"nothing\"\n",
            ),
            (
                "[clipboard]\nselect_read_only = false\n",
                "[selection]\nread_only = false\n",
            ),
            (
                "[clipboard]\nselect_fields = true\n",
                "[selection]\nfields = true\n",
            ),
            (
                "[clipboard.select_apps]\n\"com.a\" = \"off\"\n",
                "[selection.apps]\n\"com.a\" = \"off\"\n",
            ),
            ("[clipboard.select_apps]\n", "[selection.apps]\n"),
        ] {
            assert_eq!(stepped(old), parse(new), "{old}");
        }
    }

    #[test]
    fn all_keys_move_together_and_the_other_clipboard_keys_stay() {
        let old = "[clipboard]\nprivacy = true\ncopy_on_select = true\nselect_read_only = false\n\
                   select_fields = true\npaste_on_select = false\n\
                   [clipboard.apps]\n\"com.p\" = \"never\"\n\
                   [clipboard.select_apps]\n\"com.a\" = \"everywhere\"\n";
        let new = "[clipboard]\nprivacy = true\npaste_on_select = false\n\
                   [clipboard.apps]\n\"com.p\" = \"never\"\n\
                   [selection]\nquick_action = \"copy\"\nread_only = false\nfields = true\n\
                   [selection.apps]\n\"com.a\" = \"everywhere\"\n";
        assert_eq!(stepped(old), parse(new));
    }

    #[test]
    fn a_second_run_changes_nothing() {
        let once = stepped(
            "[clipboard]\ncopy_on_select = false\nselect_fields = true\n\
             [clipboard.select_apps]\n\"com.a\" = \"off\"\n",
        );
        let mut twice = once.clone();
        selection_section(&mut twice);
        assert_eq!(twice, once);

        let blocked = "selection = 3\n[clipboard]\ncopy_on_select = true\nselect_read_only = false\n\
                       select_fields = true\n\
                       [clipboard.select_apps]\n\"com.a\" = \"off\"\n";
        let once = stepped(blocked);
        assert_eq!(once, parse(blocked), "no key converted or moved");
        let mut twice = once.clone();
        selection_section(&mut twice);
        assert_eq!(twice, once);
    }

    #[test]
    fn a_present_new_key_wins_and_the_old_one_goes() {
        let old = "[clipboard]\ncopy_on_select = true\nselect_fields = true\n\
                   [clipboard.select_apps]\n\"com.a\" = \"off\"\n\
                   [selection]\nquick_action = \"nothing\"\nfields = false\n\
                   [selection.apps]\n\"com.b\" = \"everywhere\"\n";
        let new = "[selection]\nquick_action = \"nothing\"\nfields = false\n\
                   [selection.apps]\n\"com.b\" = \"everywhere\"\n";
        assert_eq!(stepped(old), parse(new));
    }

    #[test]
    fn absent_keys_stay_absent() {
        for text in ["", "theme = \"dark\"\n", "[clipboard]\nprivacy = true\n"] {
            assert_eq!(stepped(text), parse(text), "{text:?}");
        }
        assert!(
            !stepped("[clipboard]\nselect_fields = true\n")["selection"]
                .as_table()
                .unwrap()
                .contains_key("apps"),
            "an absent table still reads as the presets"
        );
    }

    #[test]
    fn a_copy_on_select_that_is_no_bool_is_dropped() {
        assert_eq!(
            stepped("[clipboard]\ncopy_on_select = \"yes\"\n"),
            parse("")
        );
        assert_eq!(
            stepped("[clipboard]\ncopy_on_select = 1\nprivacy = true\n"),
            parse("[clipboard]\nprivacy = true\n")
        );
    }

    #[test]
    fn the_step_is_version_1_and_runs_once() {
        let mut table = parse("[clipboard]\ncopy_on_select = true\n");
        let result = migrate(&mut table, STEPS);
        assert_eq!((result.from, result.altered), (0, true));
        assert_eq!(
            table,
            parse("config_version = 1\n[selection]\nquick_action = \"copy\"\n")
        );
        let before = table.clone();
        assert!(!migrate(&mut table, STEPS).altered);
        assert_eq!(table, before);
    }
}
