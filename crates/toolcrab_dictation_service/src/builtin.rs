//! The built-in replacements: product and tool names as the speech model was seen to write
//! them from Russian, Ukrainian and English speech, plus their plain Russian and Ukrainian
//! spellings and frequent case forms, shipped in `starter.tsv` (one `heard<TAB>written` per
//! line). The user's own replacements win over them, and each can be switched off.

use std::sync::OnceLock;

use super::replacements::{self, Replacement};

const STARTER: &str = include_str!("starter.tsv");

/// How a built-in pair stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    On,
    /// Switched off by the user.
    Off,
    /// A replacement of the user has the same [`Replacement::heard`] (ignoring case).
    Overridden,
}

/// The pairs of `text`, one per non-empty line; the number of the first line that is not one.
fn parse(text: &str) -> Result<Vec<Replacement>, usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(i, line)| {
            let (heard, written) = line.split_once('\t').ok_or(i + 1)?;
            replacements::entry(heard, written).map_err(|_| i + 1)
        })
        .collect()
}

/// Every built-in pair, in the file's order.
pub fn all() -> &'static [Replacement] {
    static ALL: OnceLock<Vec<Replacement>> = OnceLock::new();
    ALL.get_or_init(|| parse(STARTER).expect("the built-in replacements parse"))
}

/// The built-in pair of `heard` (cleaned, ignoring case).
pub fn find(heard: &str) -> Option<&'static Replacement> {
    let key = replacements::fold(heard);
    all().iter().find(|e| replacements::fold(&e.heard) == key)
}

/// The built-in pairs that write `written` (cleaned, ignoring case), in the file's order.
pub fn named(written: &str) -> Vec<&'static Replacement> {
    let key = replacements::fold(written);
    all()
        .iter()
        .filter(|e| replacements::fold(&e.written) == key)
        .collect()
}

/// The built-in pairs that apply: none when `on` is false, else those whose folded
/// [`Replacement::heard`] is not in `off`.
pub fn enabled(on: bool, off: &[String]) -> impl Iterator<Item = &'static Replacement> + '_ {
    all()
        .iter()
        .filter(move |e| on && !off.contains(&replacements::fold(&e.heard)))
}

/// Each built-in pair with how it stands next to the user's `mine` and the folded `off`.
pub fn states<'a>(
    mine: &'a [Replacement],
    off: &'a [String],
) -> impl Iterator<Item = (&'static Replacement, State)> + 'a {
    all().iter().map(move |e| {
        let key = replacements::fold(&e.heard);
        let state = if mine.iter().any(|m| replacements::fold(&m.heard) == key) {
            State::Overridden
        } else if off.contains(&key) {
            State::Off
        } else {
            State::On
        };
        (e, state)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_shipped_list_is_clean() {
        let list = parse(STARTER).unwrap_or_else(|line| panic!("line {line} is not a pair"));
        assert!(list.len() > 100, "{}", list.len());
        assert_eq!(all(), list.as_slice());
        let mut seen = HashSet::new();
        for (line, e) in STARTER.lines().zip(&list) {
            let (heard, written) = line.split_once('\t').unwrap();
            assert_eq!(
                (heard, written),
                (e.heard.as_str(), e.written.as_str()),
                "stored as `entry` gives it"
            );
            assert!(!written.contains('\t'), "{line}");
            assert!(seen.insert(replacements::fold(heard)), "twice: {heard}");
            assert!(
                heard.contains(' ') || heard.chars().count() >= 4,
                "a single short word: {heard}"
            );
            assert_ne!(heard.to_lowercase(), written.to_lowercase(), "{heard}");
            assert!(!written.is_empty(), "{heard} removes nothing");
        }
    }

    #[test]
    fn the_shipped_list_stays_sorted_by_written_name() {
        let names: Vec<String> = all().iter().map(|e| e.written.to_lowercase()).collect();
        assert!(names.is_sorted(), "sorted by written, ignoring case");
    }

    #[test]
    fn plain_spellings_and_case_forms_are_written_as_the_name() {
        let apply = |text: &str| replacements::apply(text, all());
        assert_eq!(
            apply("клод код на гитхаб, спроси чат джипити"),
            "Claude Code на GitHub, спроси ChatGPT"
        );
        assert_eq!(
            apply("В клод коде из гитхаба, в гитхабе, чат джи пи ти"),
            "В Claude Code из GitHub, в GitHub, ChatGPT"
        );
        assert_eq!(
            apply("Гитхаб копайлот и майкрософт ворд"),
            "GitHub Copilot и Microsoft Word",
            "the longer name wins"
        );
        assert_eq!(apply("у гітхабі та в фігмі"), "у GitHub та в Figma");
        assert_eq!(
            apply("подгитхаб, гитхабовский, питон, клод"),
            "подгитхаб, гитхабовский, питон, клод",
            "whole words only, ordinary words left"
        );
    }

    #[test]
    fn parsing_names_the_first_bad_line() {
        assert_eq!(parse(""), Ok(Vec::new()));
        assert_eq!(parse("\n\n").map(|l| l.len()), Ok(0), "empty lines skip");
        assert_eq!(parse("a b\tAB\nno tab\nc\tC"), Err(2));
        assert_eq!(parse("a\tA\nкод\tкод"), Err(2), "heard as written");
        assert_eq!(parse(" \tX"), Err(1), "empty heard");
    }

    #[test]
    fn find_is_by_cleaned_heard_in_any_case() {
        let first = &all()[0];
        assert_eq!(find(&first.heard.to_uppercase()), Some(first));
        assert_eq!(find("  клод   кот "), find("клод кот"));
        assert!(find("клод кот").is_some());
        assert_eq!(find("not a built-in"), None);
        assert_eq!(find(""), None);
    }

    #[test]
    fn enabled_and_states_follow_the_switches_and_the_users_list() {
        let total = all().len();
        assert_eq!(enabled(true, &[]).count(), total);
        assert_eq!(enabled(false, &[]).count(), 0, "master off");
        let off = vec!["клод кот".to_string()];
        assert_eq!(enabled(true, &off).count(), total - 1);
        assert!(enabled(true, &off).all(|e| e.heard != "клод кот"));
        let mine = vec![replacements::entry("КЛОД КОТ", "cat").unwrap()];
        let state = |heard: &str, mine: &[Replacement], off: &[String]| {
            states(mine, off).find(|(e, _)| e.heard == heard).unwrap().1
        };
        assert_eq!(state("клод кот", &[], &[]), State::On);
        assert_eq!(state("клод кот", &[], &off), State::Off);
        assert_eq!(
            state("клод кот", &mine, &off),
            State::Overridden,
            "mine wins"
        );
        assert_eq!(state("cloudcode", &mine, &off), State::On);
    }

    #[test]
    fn named_gives_every_form_of_a_name_in_any_case() {
        let angular = named("Angular");
        assert!(angular.len() > 1, "{angular:?}");
        assert_eq!(angular[0].heard, "анголяр", "the file's order");
        assert!(angular.iter().all(|e| e.written == "Angular"));
        assert_eq!(named("  angular "), angular);
        assert!(named("Angula").is_empty(), "the whole name only");
        assert!(named("").is_empty());
        let names: HashSet<String> = all()
            .iter()
            .map(|e| replacements::fold(&e.written))
            .collect();
        let forms: usize = names.iter().map(|n| named(n).len()).sum();
        assert_eq!(forms, all().len(), "each pair under exactly one name");
    }
}
