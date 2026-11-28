//! The user's replacements for recognised words: pairs "heard → written" applied to every chunk
//! and draft text, and the pair learned from an edit of a dictation. Pure: entries are cleaned
//! and matched here, the controller writes the file.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// The longest `heard`, in characters after `clean`.
pub const MAX_HEARD_CHARS: usize = 60;
/// The longest `written`, in characters after trimming.
pub const MAX_WRITTEN_CHARS: usize = 200;
/// The most words on either side of a learned pair (`learn`).
pub const MAX_LEARNED_WORDS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    /// As `clean` gives it, unique ignoring case.
    pub heard: String,
    /// Trimmed; empty removes the heard words.
    pub written: String,
}

/// Why a pair is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryError {
    /// `heard` is nothing but whitespace.
    Empty,
    /// `heard` is longer than `MAX_HEARD_CHARS` characters.
    HeardTooLong,
    /// `written` is longer than `MAX_WRITTEN_CHARS` characters.
    WrittenTooLong,
    /// `written` is exactly `heard`.
    Same,
}

/// `heard` trimmed, with each run of whitespace inside made one space.
pub fn clean(heard: &str) -> String {
    heard.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The form `heard`s are compared in.
pub fn fold(heard: &str) -> String {
    clean(heard).to_lowercase()
}

/// The pair `heard → written` cleaned, or why it is refused.
pub fn entry(heard: &str, written: &str) -> Result<Replacement, EntryError> {
    let heard = clean(heard);
    let written = written.trim();
    if heard.is_empty() {
        Err(EntryError::Empty)
    } else if heard.chars().count() > MAX_HEARD_CHARS {
        Err(EntryError::HeardTooLong)
    } else if written.chars().count() > MAX_WRITTEN_CHARS {
        Err(EntryError::WrittenTooLong)
    } else if heard == written {
        Err(EntryError::Same)
    } else {
        Ok(Replacement {
            heard,
            written: written.to_string(),
        })
    }
}

/// Adds `heard → written` at the end, or gives the entry with that `heard` (ignoring case) the
/// new pair in its place; the entry.
pub fn add(
    entries: &mut Vec<Replacement>,
    heard: &str,
    written: &str,
) -> Result<Replacement, EntryError> {
    let new = entry(heard, written)?;
    let key = fold(&new.heard);
    match entries.iter_mut().find(|e| fold(&e.heard) == key) {
        Some(old) => *old = new.clone(),
        None => entries.push(new.clone()),
    }
    Ok(new)
}

/// Removes the entry whose `heard` is `heard` (cleaned, ignoring case); the one removed.
pub fn remove(entries: &mut Vec<Replacement>, heard: &str) -> Option<Replacement> {
    let key = fold(heard);
    let i = entries.iter().position(|e| fold(&e.heard) == key)?;
    Some(entries.remove(i))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_line_break(c: char) -> bool {
    c == '\n' || c == '\r'
}

fn is_space(c: char) -> bool {
    c.is_whitespace() && !is_line_break(c)
}

/// The end of `token` (lowercase chars) read ignoring case from `text[at..]`.
fn token_end(text: &str, at: usize, token: &[char]) -> Option<usize> {
    let mut k = 0;
    for (i, c) in text[at..].char_indices() {
        for lower in c.to_lowercase() {
            if token.get(k) != Some(&lower) {
                return None;
            }
            k += 1;
        }
        if k == token.len() {
            return Some(at + i + c.len_utf8());
        }
    }
    None
}

fn is_dash(c: char) -> bool {
    matches!(c, '-' | '‐' | '‑' | '‒' | '–' | '—')
}

/// The end of `words` (each lowercase chars) read from `text[at..]`, ending on a word boundary
/// when the last word ends in a word character, and whether every gap was whitespace. Between
/// two words: any whitespace, one hyphen or dash, or nothing; the longest reading wins, then
/// the one with only whitespace gaps.
fn match_end(text: &str, at: usize, words: &[Vec<char>]) -> Option<(usize, bool)> {
    let (first, rest) = words.split_first()?;
    let end = token_end(text, at, first)?;
    if rest.is_empty() {
        let last = text[..end].chars().next_back()?;
        let after = text[end..].chars().next();
        return (!is_word(last) || !after.is_some_and(is_word)).then_some((end, true));
    }
    let tail = &text[end..];
    let space = tail.len() - tail.trim_start().len();
    let dash = tail
        .chars()
        .next()
        .filter(|&c| is_dash(c))
        .map_or(0, char::len_utf8);
    [(space, true), (dash, false)]
        .into_iter()
        .filter(|&(gap, _)| gap > 0)
        .chain([(0, false)])
        .filter_map(|(gap, spaced)| {
            let (end, exact) = match_end(text, end + gap, rest)?;
            Some((end, exact && spaced))
        })
        .max()
}

/// `entries` followed by those of `more` whose `heard` (ignoring case) none of `entries` has.
pub fn merged<'a>(
    entries: &[Replacement],
    more: impl IntoIterator<Item = &'a Replacement>,
) -> Vec<Replacement> {
    let taken: HashSet<String> = entries.iter().map(|e| fold(&e.heard)).collect();
    let mut all = entries.to_vec();
    all.extend(
        more.into_iter()
            .filter(|e| !taken.contains(&fold(&e.heard)))
            .cloned(),
    );
    all
}

/// A set of entries prepared for `apply`: each `heard` split into lowercase words once, and
/// indexed by its first lowercase char.
#[derive(Debug, Clone, Default)]
pub struct Matcher {
    /// The heard words of each entry, with its written text.
    patterns: Vec<(Vec<Vec<char>>, String)>,
    /// The indexes into `patterns` by the first char of their first word, in order.
    by_first: HashMap<char, Vec<usize>>,
}

impl Matcher {
    pub fn new(entries: &[Replacement]) -> Self {
        let mut matcher = Self::default();
        for e in entries {
            let words: Vec<Vec<char>> = e
                .heard
                .split_whitespace()
                .map(|w| w.chars().flat_map(char::to_lowercase).collect())
                .collect();
            let Some(&first) = words.first().and_then(|w| w.first()) else {
                continue;
            };
            matcher
                .by_first
                .entry(first)
                .or_default()
                .push(matcher.patterns.len());
            matcher.patterns.push((words, e.written.clone()));
        }
        matcher
    }

    /// `replacements::apply` of the entries it was made from.
    pub fn apply(&self, text: &str) -> String {
        if self.patterns.is_empty() {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        let mut before: Option<char> = None;
        while at < text.len() {
            let c = text[at..].chars().next().expect("a char at a boundary");
            let starts = !is_word(c) || !before.is_some_and(is_word);
            let best = starts
                .then(|| c.to_lowercase().next().and_then(|l| self.by_first.get(&l)))
                .flatten()
                .and_then(|candidates| {
                    candidates
                        .iter()
                        .filter_map(|&i| {
                            let (words, written) = &self.patterns[i];
                            let (end, exact) = match_end(text, at, words)?;
                            Some((end, exact, Reverse(i), written.as_str()))
                        })
                        .max_by_key(|&(end, exact, i, _)| (end, exact, i))
                        .map(|(end, .., written)| (end, written))
                });
            match best {
                Some((end, written)) => {
                    if written.is_empty() {
                        out.truncate(out.trim_end_matches(is_space).len());
                        if out.is_empty() || out.ends_with(is_line_break) {
                            let rest = &text[end..];
                            at = end + rest.len() - rest.trim_start_matches(is_space).len();
                        } else {
                            at = end;
                        }
                    } else {
                        out.push_str(written);
                        at = end;
                    }
                    before = text[..at].chars().next_back();
                }
                None => {
                    out.push(c);
                    at += c.len_utf8();
                    before = Some(c);
                }
            }
        }
        out
    }
}

/// `text` with each `heard` of `entries` (ignoring case, whole words, with any whitespace, one
/// hyphen or dash, or nothing between them) made its `written`, left to right in one pass, the
/// longest match winning at a place, then one read with only whitespace between its words, then
/// the earlier entry; a written text is never matched again. An empty `written` takes the words out with the
/// space before them, and the space after at the start of the text or of a line. Without a
/// match, `text` as it is.
pub fn apply(text: &str, entries: &[Replacement]) -> String {
    Matcher::new(entries).apply(text)
}

/// The plain form of `apply`, testing every entry at every place; the reference the
/// `Matcher` is checked against.
#[cfg(test)]
fn apply_plain(text: &str, entries: &[Replacement]) -> String {
    let patterns: Vec<(Vec<Vec<char>>, &str)> = entries
        .iter()
        .map(|e| {
            let words = e
                .heard
                .split_whitespace()
                .map(|w| w.chars().flat_map(char::to_lowercase).collect())
                .collect();
            (words, e.written.as_str())
        })
        .filter(|(words, _): &(Vec<Vec<char>>, _)| !words.is_empty())
        .collect();
    if patterns.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut before: Option<char> = None;
    while at < text.len() {
        let c = text[at..].chars().next().expect("a char at a boundary");
        let starts = !is_word(c) || !before.is_some_and(is_word);
        let best = starts
            .then(|| {
                patterns
                    .iter()
                    .enumerate()
                    .filter_map(|(i, (words, written))| {
                        let (end, exact) = match_end(text, at, words)?;
                        Some((end, exact, Reverse(i), *written))
                    })
                    .max_by_key(|&(end, exact, i, _)| (end, exact, i))
                    .map(|(end, .., written)| (end, written))
            })
            .flatten();
        match best {
            Some((end, written)) => {
                if written.is_empty() {
                    out.truncate(out.trim_end_matches(is_space).len());
                    if out.is_empty() || out.ends_with(is_line_break) {
                        let rest = &text[end..];
                        at = end + rest.len() - rest.trim_start_matches(is_space).len();
                    } else {
                        at = end;
                    }
                } else {
                    out.push_str(written);
                    at = end;
                }
                before = text[..at].chars().next_back();
            }
            None => {
                out.push(c);
                at += c.len_utf8();
                before = Some(c);
            }
        }
    }
    out
}

/// Punctuation that a learned pair loses at its edges.
fn is_edge_mark(c: char) -> bool {
    matches!(
        c,
        '.' | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | '…'
            | '"'
            | '\''
            | '«'
            | '»'
            | '“'
            | '”'
            | '„'
            | '‘'
            | '’'
            | '('
            | ')'
            | '['
            | ']'
            | '¿'
            | '¡'
            | '—'
            | '–'
            | '。'
            | '、'
            | '，'
            | '「'
            | '」'
    )
}

/// The pair `(heard, written)` an edit of `before` into `after` teaches: the one run of
/// whitespace-separated words that changed (case counts), 1 to `MAX_LEARNED_WORDS` words before
/// and 0 to `MAX_LEARNED_WORDS` after, without the punctuation at its edges. `None` for no
/// change, an insertion, longer runs or changes in more than one place.
pub fn learn(before: &str, after: &str) -> Option<(String, String)> {
    let old: Vec<&str> = before.split_whitespace().collect();
    let new: Vec<&str> = after.split_whitespace().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old = &old[prefix..old.len() - suffix];
    let new = &new[prefix..new.len() - suffix];
    if old.is_empty() || old.len() > MAX_LEARNED_WORDS || new.len() > MAX_LEARNED_WORDS {
        return None;
    }
    // A word kept inside the run splits it into separate changes.
    if old.iter().any(|word| new.contains(word)) {
        return None;
    }
    let heard = old.join(" ").trim_matches(is_edge_mark).to_string();
    let written = new.join(" ").trim_matches(is_edge_mark).to_string();
    (!heard.is_empty() && heard != written).then_some((heard, written))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(pairs: &[(&str, &str)]) -> Vec<Replacement> {
        pairs
            .iter()
            .map(|(heard, written)| entry(heard, written).unwrap())
            .collect()
    }

    fn run(text: &str, pairs: &[(&str, &str)]) -> String {
        apply(text, &list(pairs))
    }

    #[test]
    fn a_pair_is_cleaned_and_bounded() {
        let e = entry("  клод \t\n код ", "  Claude Code ").unwrap();
        assert_eq!(
            (e.heard.as_str(), e.written.as_str()),
            ("клод код", "Claude Code")
        );
        assert_eq!(entry(" \t ", "x"), Err(EntryError::Empty));
        assert_eq!(entry("", ""), Err(EntryError::Empty));
        assert_eq!(
            entry("эм", "").unwrap().written,
            "",
            "empty written removes"
        );
        assert_eq!(entry("код", "код"), Err(EntryError::Same));
        assert_eq!(
            entry(" код ", "код "),
            Err(EntryError::Same),
            "after cleaning"
        );
        assert!(entry("github", "GitHub").is_ok(), "case alone is a change");
        let heard = "я".repeat(MAX_HEARD_CHARS);
        assert!(entry(&heard, "x").is_ok());
        assert_eq!(
            entry(&format!("{heard}я"), "x"),
            Err(EntryError::HeardTooLong)
        );
        let written = "я".repeat(MAX_WRITTEN_CHARS);
        assert!(entry("x", &written).is_ok());
        assert_eq!(
            entry("x", &format!("{written}я")),
            Err(EntryError::WrittenTooLong)
        );
    }

    #[test]
    fn adding_an_existing_heard_in_any_case_replaces_it_in_place() {
        let mut entries = list(&[("one", "1"), ("клод код", "Claude")]);
        let e = add(&mut entries, " КЛОД   Код", "Claude Code").unwrap();
        assert_eq!(e.heard, "КЛОД Код");
        assert_eq!(entries, list(&[("one", "1"), ("КЛОД Код", "Claude Code")]));
        add(&mut entries, "two", "2").unwrap();
        assert_eq!(entries.len(), 3, "a new one goes last");
        assert_eq!(entries[2].heard, "two");
        assert_eq!(add(&mut entries, " ", "x"), Err(EntryError::Empty));
        assert_eq!(entries.len(), 3, "a refused pair changes nothing");
    }

    #[test]
    fn removing_finds_the_heard_ignoring_case_and_a_missing_one_is_none() {
        let mut entries = list(&[("клод код", "Claude Code"), ("one", "1")]);
        assert_eq!(remove(&mut entries, "nope"), None);
        assert_eq!(remove(&mut entries, ""), None);
        assert_eq!(entries.len(), 2);
        let gone = remove(&mut entries, "  КЛОД  код ").unwrap();
        assert_eq!(gone.written, "Claude Code");
        assert_eq!(entries, list(&[("one", "1")]));
        assert_eq!(remove(&mut entries, "клод код"), None, "twice is once");
    }

    #[test]
    fn matching_ignores_case_in_any_script() {
        let pairs = [("клод код", "Claude Code"), ("github", "GitHub")];
        assert_eq!(run("Клод КОД пишет", &pairs), "Claude Code пишет");
        assert_eq!(run("на GITHUB и Github", &pairs), "на GitHub и GitHub");
        assert_eq!(run("ЁЖ", &[("ёж", "hedgehog")]), "hedgehog");
    }

    #[test]
    fn only_whole_words_match() {
        let pairs = [("код", "code")];
        assert_eq!(
            run("кодекс", &pairs),
            "кодекс",
            "a longer word at its start"
        );
        assert_eq!(run("перекод", &pairs), "перекод", "at its end");
        assert_eq!(run("декодер", &pairs), "декодер", "inside");
        assert_eq!(
            run("код_1 1код", &pairs),
            "код_1 1код",
            "digits and _ are word"
        );
        assert_eq!(
            run("код-код", &pairs),
            "code-code",
            "a hyphen is a boundary"
        );
        assert_eq!(run("код", &pairs), "code");
        assert_eq!(run("c++ and c+", &[("c++", "C++")]), "C++ and c+");
    }

    #[test]
    fn several_heard_words_match_across_any_whitespace() {
        let pairs = [("клод код", "Claude Code")];
        assert_eq!(run("клод  код", &pairs), "Claude Code");
        assert_eq!(run("клод\tкод", &pairs), "Claude Code");
        assert_eq!(
            run("клод\nкод", &pairs),
            "Claude Code",
            "across a line break"
        );
        assert_eq!(run("клод кодекс", &pairs), "клод кодекс");
        assert_eq!(
            run("клод, код", &pairs),
            "клод, код",
            "punctuation is no gap"
        );
    }

    #[test]
    fn several_heard_words_match_joined_or_hyphenated_in_any_mix() {
        let pairs = [("клод код", "Claude Code")];
        assert_eq!(run("клодкод", &pairs), "Claude Code");
        assert_eq!(run("Клодкод.", &pairs), "Claude Code.");
        assert_eq!(run("КЛОД-КОД", &pairs), "Claude Code");
        assert_eq!(
            run("клод—код и клод–код", &pairs),
            "Claude Code и Claude Code"
        );
        assert_eq!(
            run("«клодкод», (клод-код)!", &pairs),
            "«Claude Code», (Claude Code)!"
        );
        assert_eq!(
            run("клодкодер", &pairs),
            "клодкодер",
            "inside a longer word"
        );
        assert_eq!(run("преклодкод", &pairs), "преклодкод");
        assert_eq!(run("клод--код", &pairs), "клод--код", "one dash at most");
        assert_eq!(
            run("клод - код", &pairs),
            "клод - код",
            "a dash between spaces"
        );
        assert_eq!(run("клод-\nкод", &pairs), "клод-\nкод");
        assert_eq!(run("код", &[("код", "code")]), "code", "one word as it was");
        let three = [("чат джи пи ти", "ChatGPT")];
        for (text, want) in [
            ("чатджипити", "ChatGPT"),
            ("чат джипити", "ChatGPT"),
            ("чат джи-пи-ти", "ChatGPT"),
            ("чат-джи пити", "ChatGPT"),
            ("Чат-джи-пи-ти?", "ChatGPT?"),
        ] {
            assert_eq!(run(text, &three), want, "{text:?}");
        }
        assert_eq!(run("чатджипитиш", &three), "чатджипитиш");
    }

    #[test]
    fn an_explicit_heard_beats_a_joined_one_and_the_earlier_entry_a_later_one() {
        let pairs = [("клод код", "Claude Code"), ("клодкод", "the explicit")];
        assert_eq!(
            run("клодкод", &pairs),
            "the explicit",
            "an explicit later one"
        );
        assert_eq!(run("клод код", &pairs), "Claude Code");
        assert_eq!(
            run("клод-код", &pairs),
            "Claude Code",
            "only one reads a dash"
        );
        let pairs = [("клод-код", "the explicit"), ("клод код", "Claude Code")];
        assert_eq!(run("клод-код", &pairs), "the explicit", "a hyphen in heard");
        let pairs = [("гит хаб", "first"), ("гитх аб", "second")];
        assert_eq!(run("гитхаб", &pairs), "first", "two joined: the earlier");
        let mine = list(&[("клодкод", "my Claude")]);
        let all = merged(&mine, &list(&[("клод код", "Claude Code")]));
        assert_eq!(apply("клодкод и клод код", &all), "my Claude и Claude Code");
    }

    #[test]
    fn the_longest_match_wins_and_nothing_cascades() {
        let pairs = [("клод", "Claude"), ("клод код", "Claude Code")];
        assert_eq!(run("клод код и клод", &pairs), "Claude Code и Claude");
        assert_eq!(run("клод-код-клод", &pairs), "Claude Code-Claude");
        let chain = [("a", "b"), ("b", "c")];
        assert_eq!(run("a b", &chain), "b c", "a written b is not read again");
        let joined = [("a b", "c d"), ("c d", "e")];
        assert_eq!(run("ab", &joined), "c d", "nor a joined one");
        assert_eq!(run("a", &[("a", "a a")]), "a a");
    }

    #[test]
    fn adjacent_matches_and_the_edges_of_the_text() {
        let pairs = [("клод код", "Claude Code")];
        assert_eq!(run("клод код клод код", &pairs), "Claude Code Claude Code");
        assert_eq!(run("клод код пишет", &pairs), "Claude Code пишет");
        assert_eq!(run("пишет клод код", &pairs), "пишет Claude Code");
        assert_eq!(run("one two", &[("one", "1"), ("two", "2")]), "1 2");
    }

    #[test]
    fn punctuation_around_a_match_stays() {
        let pairs = [("клод код", "Claude Code")];
        assert_eq!(run("клод код.", &pairs), "Claude Code.");
        assert_eq!(run("«клод код», да!", &pairs), "«Claude Code», да!");
        assert_eq!(run("(клод код)?", &pairs), "(Claude Code)?");
    }

    #[test]
    fn an_empty_written_leaves_no_double_space_or_space_before_punctuation() {
        let pairs = [("эм", "")];
        assert_eq!(run("я эм думаю", &pairs), "я думаю", "in the middle");
        assert_eq!(run("эм я думаю", &pairs), "я думаю", "at the start");
        assert_eq!(run("я думаю эм", &pairs), "я думаю", "at the end");
        assert_eq!(run("я думаю эм.", &pairs), "я думаю.", "before a full stop");
        assert_eq!(run("я эм, думаю", &pairs), "я, думаю", "before a comma");
        assert_eq!(run("я эм эм думаю", &pairs), "я думаю", "two in a row");
        assert_eq!(run("эм эм думаю", &pairs), "думаю", "two at the start");
        assert_eq!(run("эм", &pairs), "");
        assert_eq!(run("я\nэм думаю", &pairs), "я\nдумаю", "at a line's start");
        assert_eq!(run("я эм\nдумаю", &pairs), "я\nдумаю", "at a line's end");
        assert_eq!(run("я эмм думаю", &pairs), "я эмм думаю");
    }

    #[test]
    fn without_a_match_the_text_is_the_same() {
        let pairs = [("клод код", "Claude Code")];
        for text in [
            "",
            " ",
            "  два  пробела \n\t",
            "клод",
            "код клод",
            "Ünïcødé 🦀",
        ] {
            assert_eq!(run(text, &pairs), text);
            assert_eq!(run(text, &[]), text, "no entries");
        }
        assert_eq!(run("", &[("эм", "")]), "");
    }

    #[test]
    fn learning_takes_the_one_changed_run() {
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(learn("я пишу код", "я пишу code"), pair("код", "code"));
        assert_eq!(
            learn("клод код пишет", "Claude Code пишет"),
            pair("клод код", "Claude Code")
        );
        assert_eq!(learn("на github", "на GitHub"), pair("github", "GitHub"));
        assert_eq!(learn("эм я думаю", "я думаю"), pair("эм", ""), "removed");
        assert_eq!(
            learn("x a b c d y", "x A B C D y"),
            pair("a b c d", "A B C D"),
            "four words"
        );
        assert_eq!(learn("a b c d e", "A B C D E"), None, "five words");
        assert_eq!(learn("x a y", "x A B C D y"), pair("a", "A B C D"));
        assert_eq!(learn("x a y", "x A B C D E y"), None, "five new words");
        assert_eq!(learn("a b c d e", ""), None, "five removed");
    }

    #[test]
    fn learning_strips_edge_punctuation() {
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(
            learn("пишет клод код.", "пишет Claude Code."),
            pair("клод код", "Claude Code")
        );
        assert_eq!(
            learn("«гитхаб», да", "«GitHub», да"),
            pair("гитхаб", "GitHub")
        );
        assert_eq!(
            learn("a c++ b", "a C++ b"),
            pair("c++", "C++"),
            "only punctuation"
        );
        assert_eq!(learn("код.", "код!"), None, "only punctuation changed");
        assert_eq!(learn("a — b", "a b"), None, "a word of punctuation only");
    }

    #[test]
    fn learning_refuses_no_change_insertions_and_separate_edits() {
        assert_eq!(learn("я пишу код", "я пишу код"), None);
        assert_eq!(learn("я  пишу\nкод", "я пишу код"), None, "whitespace only");
        assert_eq!(learn("", ""), None);
        assert_eq!(learn("я код", "я пишу код"), None, "an insertion");
        assert_eq!(learn("", "код"), None);
        assert_eq!(learn("a b c d", "A b c D"), None, "two places");
        assert_eq!(learn("a b", "b c"), None, "a kept word splits the change");
    }

    #[test]
    fn merging_keeps_the_first_list_and_adds_only_new_heard_words() {
        let mine = list(&[("Клод Код", "my Claude"), ("эм", "")]);
        let more = list(&[
            ("клод код", "Claude Code"),
            ("гитхаб", "GitHub"),
            ("ЭМ", "um"),
        ]);
        let all = merged(&mine, &more);
        assert_eq!(
            all,
            list(&[("Клод Код", "my Claude"), ("эм", ""), ("гитхаб", "GitHub")]),
            "a heard of the first list in another case wins"
        );
        assert_eq!(apply("клод код на гитхаб эм", &all), "my Claude на GitHub");
        assert_eq!(merged(&[], &more), more);
        assert_eq!(merged(&mine, &[]), mine);
    }

    #[test]
    fn the_matcher_gives_what_testing_every_entry_everywhere_gives() {
        let entries = list(&[
            ("клод", "Claude"),
            ("клод код", "Claude Code"),
            ("код", "code"),
            ("эм", ""),
            ("c++", "C++"),
            ("c-sharp", "C#"),
            ("ёж", "hedgehog"),
            ("İstanbul", "Istanbul"),
            ("a", "b"),
            ("b", "c"),
            ("гідхаб копайлот", "GitHub Copilot"),
            ("копайлот", "Copilot"),
            ("сі плюс плюс", "C++"),
            ("🦀", "crab"),
        ]);
        let texts = [
            "",
            " ",
            "\n\n",
            "клод",
            "Клод КОД пишет код",
            "клод\nкод, код-код кодекс",
            "эм эм я эм думаю эм.",
            "эм\nэм",
            "c++ and c+ and C++",
            "C-SHARP c-sharpe",
            "ЁЖ ёжик",
            "İSTANBUL istanbul",
            "a b a-b ab",
            "Гідхаб  копайлот і копайлот",
            "сі плюс плюс, сі плюс",
            "🦀 crab🦀",
            "Ünïcødé текст без замен",
            "клодкод клод_код 1клод",
            "Клодкод. клод-код клод—код клодкодер клод--код клод - код",
            "сіплюсплюс сі-плюс плюс сі плюсплюс сіплюс",
            "гідхабкопайлот гідхаб-копайлот копайлот",
            "c-sharp csharp c—sharp",
        ];
        for text in texts {
            assert_eq!(
                Matcher::new(&entries).apply(text),
                apply_plain(text, &entries),
                "{text:?}"
            );
            assert_eq!(apply(text, &entries), apply_plain(text, &entries));
        }
        let shipped = crate::service::builtin::all();
        for text in texts.iter().chain(&[
            "пишу на пайтон в пайчарм, деплою на хироку и версел",
            "Кубернетис, кубернетіс; КЛИКХАУС!",
            "Клодкод и чатджипити на гитхаб, гитхабкопайлот, клод-код, чат джи-пи-ти",
            "гитхаб гит-хаб гитхабкопайлотер макос мак-ос",
        ]) {
            assert_eq!(
                Matcher::new(shipped).apply(text),
                apply_plain(text, shipped),
                "{text:?}"
            );
        }
        assert_eq!(Matcher::new(&[]).apply("клод"), "клод");
        assert_eq!(
            Matcher::new(shipped).apply("Клодкод и чатджипити на гитхаб"),
            "Claude Code и ChatGPT на GitHub"
        );
        assert_eq!(
            Matcher::new(shipped).apply("гитхабкопайлот, клод-код"),
            "GitHub Copilot, Claude Code"
        );
    }
}
