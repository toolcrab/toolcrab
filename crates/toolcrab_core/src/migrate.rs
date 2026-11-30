//! Config migrations. The top-level integer `config_version` counts the steps already applied
//! to the file; a missing key is 0. A file is migrated by running the steps after that count,
//! in order, then storing the new count. A file written by a newer app (a higher count) is
//! left as it is. A step must be idempotent: on a file it already converted it changes nothing.

/// One migration step: rewrites the raw config for one change of a released key.
pub type Step = fn(&mut toml::Table);

/// The top-level key that holds the number of applied steps.
pub const VERSION_KEY: &str = "config_version";

/// What `migrate` found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migrated {
    /// The version the table had before (0 when the key is missing or invalid).
    pub from: u32,
    /// Whether the steps changed the content (anything but `config_version`).
    pub altered: bool,
    /// Whether `config_version` was written, or removed as invalid, so the file needs a save.
    pub stamped: bool,
    /// One line when `config_version` is not a non-negative integer that fits `u32`; it is
    /// removed and the table is read as version 0.
    pub problems: Vec<String>,
}

/// Brings `table` up to `steps.len()`. Nothing changes when the table is already there or is
/// newer; a table without the key and no steps stays without it. An invalid `config_version`
/// is removed and the table is treated as version 0. A step must be idempotent.
pub fn migrate(table: &mut toml::Table, steps: &[Step]) -> Migrated {
    let before = table.get(VERSION_KEY).cloned();
    let mut problems = Vec::new();
    let from = match &before {
        None => 0,
        Some(value) => match value
            .as_integer()
            .and_then(|number| u32::try_from(number).ok())
        {
            Some(from) => from,
            None => {
                table.remove(VERSION_KEY);
                problems.push(format!("invalid `{VERSION_KEY}` in the config; read as 0"));
                0
            }
        },
    };
    let applied = usize::try_from(from).unwrap_or(usize::MAX);
    let mut altered = false;
    if applied < steps.len() {
        let content = |table: &toml::Table| {
            let mut content = table.clone();
            content.remove(VERSION_KEY);
            content
        };
        let content_before = content(table);
        for step in &steps[applied..] {
            step(table);
        }
        altered = content(table) != content_before;
        let version = i64::try_from(steps.len()).expect("a step list is short");
        table.insert(VERSION_KEY.to_string(), toml::Value::Integer(version));
    }
    Migrated {
        from,
        altered,
        stamped: table.get(VERSION_KEY) != before.as_ref(),
        problems,
    }
}

/// Moves `[section] old` to `new`. When `new` is already set it wins and `old` is removed. A
/// missing section or key changes nothing. An empty `section` means a top-level key.
pub fn rename_key(table: &mut toml::Table, section: &str, old: &str, new: &str) {
    let table = if section.is_empty() {
        table
    } else {
        match table.get_mut(section) {
            Some(toml::Value::Table(table)) => table,
            _ => return,
        }
    };
    if let Some(value) = table.remove(old) {
        table.entry(new.to_string()).or_insert(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> toml::Table {
        text.parse().unwrap()
    }

    fn step_a(table: &mut toml::Table) {
        rename_key(table, "clipboard", "old", "new");
    }

    fn step_b(table: &mut toml::Table) {
        table.insert("b".into(), toml::Value::Boolean(true));
    }

    fn step_log(table: &mut toml::Table) {
        let seen = table.get("order").and_then(|v| v.as_str()).unwrap_or("");
        let seen = format!("{seen}l");
        table.insert("order".into(), seen.into());
    }

    #[test]
    fn no_steps_and_no_key_changes_nothing_and_adds_no_key() {
        let mut table = parse("theme = \"dark\"\n");
        let result = migrate(&mut table, &[]);
        assert_eq!(
            result,
            Migrated {
                from: 0,
                altered: false,
                stamped: false,
                problems: vec![]
            }
        );
        assert_eq!(table, parse("theme = \"dark\"\n"));
    }

    #[test]
    fn one_step_runs_from_version_0_and_sets_the_version() {
        let mut table = parse("[clipboard]\nold = 1\n");
        let result = migrate(&mut table, &[step_a]);
        assert_eq!(
            (result.from, result.altered, result.stamped),
            (0, true, true)
        );
        assert_eq!(table, parse("config_version = 1\n[clipboard]\nnew = 1\n"));
    }

    #[test]
    fn a_file_at_the_last_version_is_untouched() {
        let mut table = parse("config_version = 1\n[clipboard]\nold = 1\n");
        let before = table.clone();
        let result = migrate(&mut table, &[step_a]);
        assert_eq!(
            (result.from, result.altered, result.stamped),
            (1, false, false)
        );
        assert_eq!(table, before, "step must not run again");
    }

    #[test]
    fn two_steps_run_from_each_start_version() {
        let steps: &[Step] = &[step_a, step_b];
        let mut zero = parse("[clipboard]\nold = 1\n");
        let result = migrate(&mut zero, steps);
        assert_eq!((result.from, result.altered), (0, true));
        assert_eq!(
            zero,
            parse("config_version = 2\nb = true\n[clipboard]\nnew = 1\n")
        );

        let mut one = parse("config_version = 1\n[clipboard]\nold = 1\n");
        let result = migrate(&mut one, steps);
        assert_eq!((result.from, result.altered), (1, true));
        assert_eq!(
            one,
            parse("config_version = 2\nb = true\n[clipboard]\nold = 1\n"),
            "only step b runs"
        );

        let mut two = parse("config_version = 2\n");
        let before = two.clone();
        let result = migrate(&mut two, steps);
        assert!(!result.altered && !result.stamped);
        assert_eq!(two, before);
    }

    #[test]
    fn steps_run_in_order() {
        let mut table = toml::Table::new();
        migrate(&mut table, &[step_log, step_log, step_log]);
        assert_eq!(table["order"].as_str(), Some("lll"));
        assert_eq!(table["config_version"].as_integer(), Some(3));
    }

    #[test]
    fn a_newer_file_is_untouched_byte_for_byte_after_a_round_trip() {
        let text = "config_version = 7\ntheme = \"dark\"\n\n[clipboard]\nold = 1\n";
        let mut table = parse(text);
        let result = migrate(&mut table, &[step_a, step_b]);
        assert_eq!(
            (result.from, result.altered, result.stamped),
            (7, false, false)
        );
        assert!(result.problems.is_empty());
        assert_eq!(toml::to_string(&table).unwrap(), text);
    }

    #[test]
    fn a_bad_version_is_removed_reported_without_the_value_and_read_as_0() {
        for text in [
            "config_version = -1",
            "config_version = \"secret\"",
            "config_version = 1.5",
            "config_version = true",
            "config_version = [1]",
            "config_version = 99999999999",
        ] {
            let mut table = parse(text);
            let result = migrate(&mut table, &[step_b]);
            assert_eq!(result.from, 0, "{text}");
            assert!(result.altered && result.stamped, "{text}");
            assert_eq!(table, parse("config_version = 1\nb = true\n"), "{text}");
            assert_eq!(
                result.problems,
                ["invalid `config_version` in the config; read as 0"],
                "{text}"
            );

            let mut table = parse(text);
            let result = migrate(&mut table, &[]);
            assert!(!result.altered && result.stamped, "{text}: removed alone");
            assert!(table.is_empty(), "{text}");
        }
    }

    #[test]
    fn steps_that_change_nothing_only_stamp() {
        fn nothing(table: &mut toml::Table) {
            rename_key(table, "clipboard", "old", "new");
        }
        let mut table = parse("theme = \"dark\"\n");
        let result = migrate(&mut table, &[nothing]);
        assert_eq!(
            (result.from, result.altered, result.stamped),
            (0, false, true)
        );
        assert_eq!(table, parse("config_version = 1\ntheme = \"dark\"\n"));
    }

    #[test]
    fn a_step_keeps_unknown_keys_and_sections() {
        let mut table = parse(
            "future = 1\n[clipboard]\nold = 1\nfuture_key = [1, 2]\n[future_table]\nx = \"y\"\n",
        );
        migrate(&mut table, &[step_a]);
        assert_eq!(table["future"].as_integer(), Some(1));
        assert_eq!(
            table["clipboard"]["future_key"].as_array().unwrap().len(),
            2
        );
        assert_eq!(table["future_table"]["x"].as_str(), Some("y"));
        assert_eq!(table["clipboard"]["new"].as_integer(), Some(1));
    }

    #[test]
    fn rename_moves_the_value() {
        let mut table = parse("[s]\nold = \"v\"\nother = 1\n");
        rename_key(&mut table, "s", "old", "new");
        assert_eq!(table, parse("[s]\nnew = \"v\"\nother = 1\n"));
    }

    #[test]
    fn rename_with_both_keys_present_keeps_the_new_one() {
        let mut table = parse("[s]\nold = 1\nnew = 2\n");
        rename_key(&mut table, "s", "old", "new");
        assert_eq!(table, parse("[s]\nnew = 2\n"));
    }

    #[test]
    fn rename_with_a_missing_section_or_key_is_a_no_op() {
        let mut table = parse("[s]\nother = 1\n");
        let before = table.clone();
        rename_key(&mut table, "missing", "old", "new");
        rename_key(&mut table, "s", "old", "new");
        assert_eq!(table, before);

        let mut empty = toml::Table::new();
        rename_key(&mut empty, "s", "old", "new");
        assert!(empty.is_empty(), "no section is created");

        let mut not_a_table = parse("s = 3\n");
        rename_key(&mut not_a_table, "s", "old", "new");
        assert_eq!(not_a_table, parse("s = 3\n"));
    }

    #[test]
    fn rename_with_an_empty_section_means_a_top_level_key() {
        let mut table = parse("old = 1\n[s]\nold = 2\n");
        rename_key(&mut table, "", "old", "new");
        assert_eq!(table, parse("new = 1\n[s]\nold = 2\n"));
    }
}
