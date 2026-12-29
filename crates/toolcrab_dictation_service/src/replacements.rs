//! The user's replacements for recognised words: pairs "heard → written" applied to every chunk
//! and draft text, and the pair learned from an edit of a dictation. Pure: entries are cleaned
//! and matched here, the controller writes the file.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use icu_normalizer::DecomposingNormalizerBorrowed;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};
use serde::{Deserialize, Serialize};

/// The longest `heard`, in characters after [`clean`].
pub const MAX_HEARD_CHARS: usize = 60;
/// The longest `written`, in characters after trimming.
pub const MAX_WRITTEN_CHARS: usize = 200;
/// The most words on either side of a learned pair ([`learn`]).
pub const MAX_LEARNED_WORDS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    /// As [`clean`] gives it, unique ignoring case.
    pub heard: String,
    /// Trimmed; empty removes the heard words.
    pub written: String,
}

/// Why a pair is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryError {
    /// `heard` is nothing but whitespace.
    Empty,
    /// `heard` is longer than [`MAX_HEARD_CHARS`] characters.
    HeardTooLong,
    /// `written` is longer than [`MAX_WRITTEN_CHARS`] characters.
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

/// Where [`add`] puts a pair of `heard`: the place of the entry with that `heard` (ignoring
/// case), or the end.
pub fn place(entries: &[Replacement], heard: &str) -> usize {
    let key = fold(heard);
    entries
        .iter()
        .position(|e| fold(&e.heard) == key)
        .unwrap_or(entries.len())
}

/// Adds `heard → written` at the end, or gives the entry with that `heard` (ignoring case) the
/// new pair in its place; the entry.
///
/// Decision record: `docs/adr/0082-dictation-user-lists.md`.
pub fn add(
    entries: &mut Vec<Replacement>,
    heard: &str,
    written: &str,
) -> Result<Replacement, EntryError> {
    let new = entry(heard, written)?;
    let at = place(entries, &new.heard);
    match entries.get_mut(at) {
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

/// A set of entries prepared for [`apply`].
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

    /// [`apply`] of the entries it was made from.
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
/// whitespace-separated words that changed (case counts), 1 to [`MAX_LEARNED_WORDS`] words before
/// and 0 to [`MAX_LEARNED_WORDS`] after, without the punctuation at its edges. `None` for no
/// change, an insertion, longer runs or changes in more than one place.
///
/// Decision record: `docs/adr/0082-dictation-user-lists.md`.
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
    if old.iter().any(|word| new.contains(word)) {
        return None;
    }
    let heard = old.join(" ").trim_matches(is_edge_mark).to_string();
    let written = new.join(" ").trim_matches(is_edge_mark).to_string();
    (!heard.is_empty() && heard != written).then_some((heard, written))
}

/// The least share of the words of the shorter of the texts before and after an action that the two
/// have aligned (ignoring case) for [`learned_names`] to learn from it, as a fraction
/// `numerator / denominator`.
pub const MIN_KEPT_SHARE: (usize, usize) = (3, 5);
/// The most pairs one result teaches ([`learned_names`]).
pub const MAX_LEARNED_NAMES: usize = 3;
/// The largest edit distance between the folded heard and written words of a learned name,
/// over the longer of them.
pub const MAX_NAME_DISTANCE: f64 = 0.5;
/// The fewest letters of the heard words of a learned name.
pub const MIN_NAME_LETTERS: usize = 3;
/// The largest word alignment [`learned_names`] makes, in old × new words between the common ends;
/// a larger change teaches nothing.
pub const MAX_ALIGN_CELLS: usize = 4_000_000;

/// A whitespace-separated word: as written, without its edge marks, that in lowercase, and
/// whether a line break is before it.
struct Token<'a> {
    raw: &'a str,
    key: &'a str,
    low: String,
    after_break: bool,
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut gap_breaks = false;
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                let raw = &text[s..i];
                let key = raw.trim_matches(is_edge_mark);
                out.push(Token {
                    raw,
                    key,
                    low: key.to_lowercase(),
                    after_break: gap_breaks,
                });
                gap_breaks = is_line_break(c);
                start = None;
            }
            (true, None) => gap_breaks |= is_line_break(c),
            (false, None) => start = Some(i),
            (false, Some(_)) => {}
        }
    }
    out
}

/// A changed run: the old tokens and the new ones that took their place.
type Run = (Range<usize>, Range<usize>);

/// The pairs of tokens of `old` and `new` that a longest common subsequence of their keys, ignoring
/// case, aligns, in text order. `None` past [`MAX_ALIGN_CELLS`].
fn aligned(old: &[Token], new: &[Token]) -> Option<Vec<(usize, usize)>> {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(a, b)| a.low == b.low)
        .count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a.low == b.low)
        .count();
    let (a, b) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    let (n, m) = (a.len(), b.len());
    if n.saturating_mul(m) > MAX_ALIGN_CELLS {
        return None;
    }
    // lcs[i][j]: the common length of a[i..] and b[j..].
    let w = m + 1;
    let mut lcs = vec![0u32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * w + j] = if a[i].low == b[j].low {
                lcs[(i + 1) * w + j + 1] + 1
            } else {
                lcs[(i + 1) * w + j].max(lcs[i * w + j + 1])
            };
        }
    }
    let mut pairs: Vec<(usize, usize)> = (0..prefix).map(|k| (k, k)).collect();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i].low == b[j].low {
            pairs.push((prefix + i, prefix + j));
            i += 1;
            j += 1;
        } else if lcs[i * w + j + 1] >= lcs[(i + 1) * w + j] {
            j += 1;
        } else {
            i += 1;
        }
    }
    pairs.extend((0..suffix).map(|k| (old.len() - suffix + k, new.len() - suffix + k)));
    Some(pairs)
}

/// Whether a punctuation mark stands between token `at` of `tokens` and the one before it.
fn mark_before(tokens: &[Token], at: usize) -> bool {
    (1..tokens.len()).contains(&at)
        && (tokens[at - 1].raw.ends_with(is_edge_mark) || tokens[at].raw.starts_with(is_edge_mark))
}

/// The changed runs of `old` into `new`, in text order, given their [`aligned`] pairs: the words
/// between the kept ones. An aligned word is kept unless its case changed other than by the capital
/// of a sentence start; such a changed word joins the words next to it only with no punctuation
/// mark between them on either side, and never words that were only removed.
fn changed_runs(old: &[Token], new: &[Token], pairs: &[(usize, usize)]) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut start = (0, 0);
    let mut cut = |start: &mut (usize, usize), end: (usize, usize)| {
        if *start != end {
            runs.push((start.0..end.0, start.1..end.1));
        }
        *start = end;
    };
    let (mut last, mut last_changed) = ((0, 0), false);
    for &(i, j) in pairs {
        let (o, n) = (&old[i], &new[j]);
        let changed = o.key != n.key && !(starts_sentence(new, j) && capitalised(o.key, n.key));
        if (changed || last_changed) && j == last.1 && i > last.0 {
            cut(&mut start, last);
            cut(&mut start, (i, j));
        }
        (last, last_changed) = ((i + 1, j + 1), changed);
        if !changed {
            cut(&mut start, (i, j));
            start = last;
            continue;
        }
        if mark_before(old, i) || mark_before(new, j) {
            cut(&mut start, (i, j));
        }
        if mark_before(old, i + 1) || mark_before(new, j + 1) {
            cut(&mut start, last);
        }
    }
    if last_changed && new.len() == last.1 {
        cut(&mut start, last);
    }
    cut(&mut start, (old.len(), new.len()));
    runs
}

/// Whether token `at` of `tokens` starts a sentence: the first one, the first after a line
/// break, after a word that ends in `.`, `!`, `?`, `…` or `:` (closing quotes aside) or has no
/// letter or digit (a bullet, a dash), or one opening with a quote or bracket.
fn starts_sentence(tokens: &[Token], at: usize) -> bool {
    let token = &tokens[at];
    if at == 0 || token.after_break {
        return true;
    }
    if token
        .raw
        .starts_with(['"', '\'', '«', '“', '„', '‘', '(', '[', '¿', '¡', '「'])
    {
        return true;
    }
    let prev = tokens[at - 1]
        .raw
        .trim_end_matches(['"', '\'', '»', '”', '’', ')', ']', '」']);
    prev.ends_with(['.', '!', '?', '…', ':', '。'])
        || !tokens[at - 1].raw.chars().any(char::is_alphanumeric)
}

/// Whether `written` (starting with token `at` of `after`) has a capital that the sentence start
/// does not explain, against `heard`.
fn looks_like_name(written: &str, heard: &str, after: &[Token], at: usize) -> bool {
    let mut letters = written.chars().filter(|c| c.is_alphabetic());
    let Some(first) = letters.next() else {
        return false;
    };
    if letters.any(char::is_uppercase) {
        return true;
    }
    first.is_uppercase()
        && !starts_sentence(after, at)
        && heard.chars().find(|c| c.is_alphabetic()) != Some(first)
}

/// Whether `new` is `old` with its first letter made a capital.
fn capitalised(old: &str, new: &str) -> bool {
    let mut chars = new.chars();
    chars.next().is_some_and(|first| {
        first.is_uppercase() && first.to_lowercase().chain(chars).eq(old.chars())
    })
}

/// A rough Latin spelling of a letter of the Russian, Ukrainian or Belarusian alphabet, lowercase
/// and without its accent (`и` for `й`).
fn latin_of_cyrillic(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' | 'ґ' => "g",
        'д' => "d",
        'е' | 'э' | 'є' => "e",
        'ж' => "zh",
        'з' => "z",
        'и' | 'і' | 'ы' => "i",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' => "u",
        'ф' => "f",
        'х' => "h",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "sch",
        'ъ' | 'ь' => "",
        'ю' => "yu",
        'я' => "ya",
        _ => return None,
    })
}

/// The ASCII spelling of a lowercase Latin letter that is no ASCII letter with an accent.
fn ascii_of_latin(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'þ' => "th",
        'ł' => "l",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'ħ' => "h",
        'ı' => "i",
        _ => return None,
    })
}

/// `text`'s letters in rough Latin, lowercase and without accents, `c` and `q` as `k`, without
/// anything else. A Latin or Cyrillic letter that neither [`ascii_of_latin`] nor
/// [`latin_of_cyrillic`] knows stays itself. `None` when it has a letter of another script.
///
/// Decision record: `docs/adr/0122-learned-names-rough-latin.md`.
fn latin_fold(text: &str) -> Option<String> {
    let category = CodePointMapData::<GeneralCategory>::new();
    let script = CodePointMapData::<Script>::new();
    let lower = text.to_lowercase();
    let plain = DecomposingNormalizerBorrowed::new_nfd().normalize(&lower);
    let mut out = String::new();
    for c in plain.chars() {
        if !c.is_alphabetic() || GeneralCategoryGroup::Mark.contains(category.get(c)) {
            continue;
        }
        if let Some(latin) = ascii_of_latin(c).or_else(|| latin_of_cyrillic(c)) {
            out.push_str(latin);
            continue;
        }
        match script.get(c) {
            Script::Latin | Script::Cyrillic => out.push(c),
            Script::Common | Script::Inherited => {}
            _ => return None,
        }
    }
    Some(out.replace(['c', 'q'], "k"))
}

/// The Levenshtein distance of `a` and `b` over the longer one; 1 when both are empty.
fn distance_share(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longer = a.len().max(b.len());
    if longer == 0 {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diagonal + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()] as f64 / longer as f64
}

/// Whether a word of `text` has a capital past its first letter (GitHub, MacBook).
fn inner_capital(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        word.chars()
            .filter(|c| c.is_alphabetic())
            .skip(1)
            .any(char::is_uppercase)
    })
}

/// The names a text action corrected when it turned `before` into `after`: each changed run of
/// words (a case change counts, edge marks do not) of 1 to [`MAX_LEARNED_WORDS`] words on both
/// sides whose written side has a capital the sentence start does not explain, whose heard side has
/// at least [`MIN_NAME_LETTERS`] letters, and whose two sides are at most [`MAX_NAME_DISTANCE`] apart
/// in rough Latin; a pair with a letter of a script other than Latin and Cyrillic is taught at any
/// distance. A run that only changed case
/// teaches only with at least two words or a capital inside a word: one capitalised word may be an
/// ordinary one. Nothing unless the two texts align [`MIN_KEPT_SHARE`] of the words of the shorter.
/// Each pair passes [`entry`], once per folded heard (the first), at most [`MAX_LEARNED_NAMES`], in
/// text order.
pub fn learned_names(before: &str, after: &str) -> Vec<(String, String)> {
    let (old, new) = (tokens(before), tokens(after));
    let Some(pairs) = aligned(&old, &new) else {
        return Vec::new();
    };
    let (num, den) = MIN_KEPT_SHARE;
    let shorter = old.len().min(new.len());
    if shorter == 0 || pairs.len() * den < shorter * num {
        return Vec::new();
    }
    let join = |run: &[Token]| {
        let words: Vec<&str> = run.iter().map(|t| t.raw).collect();
        words.join(" ").trim_matches(is_edge_mark).to_string()
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (o, n) in changed_runs(&old, &new, &pairs) {
        let words = 1..=MAX_LEARNED_WORDS;
        if !words.contains(&o.len()) || !words.contains(&n.len()) {
            continue;
        }
        let (at, count) = (n.start, n.len());
        let (heard, written) = (join(&old[o]), join(&new[n]));
        if heard.chars().filter(|c| c.is_alphabetic()).count() < MIN_NAME_LETTERS
            || written.is_empty()
            || !looks_like_name(&written, &heard, &new, at)
        {
            continue;
        }
        if heard.to_lowercase() == written.to_lowercase() && count < 2 && !inner_capital(&written) {
            continue;
        }
        if let (Some(h), Some(w)) = (latin_fold(&heard), latin_fold(&written))
            && distance_share(&h, &w) > MAX_NAME_DISTANCE
        {
            continue;
        }
        let Ok(e) = entry(&heard, &written) else {
            continue;
        };
        if seen.insert(fold(&e.heard)) {
            out.push((e.heard, e.written));
            if out.len() == MAX_LEARNED_NAMES {
                break;
            }
        }
    }
    out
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
        assert_eq!(place(&entries, "one"), 0, "first");
        assert_eq!(
            place(&entries, " КЛОД   Код"),
            1,
            "last, in any case and spacing"
        );
        assert_eq!(place(&entries, "two"), 2, "a new one: the end");
        assert_eq!(place(&[], "two"), 0, "an empty list");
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

    fn names(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(h, w)| (h.to_string(), w.to_string()))
            .collect()
    }

    #[test]
    fn a_clean_up_that_fixes_a_name_teaches_it() {
        assert_eq!(
            learned_names(
                "ну я открыл клод код и эм написал тест для нового модуля сегодня утром",
                "Я открыл Claude Code и написал тест для нового модуля сегодня утром."
            ),
            names(&[("клод код", "Claude Code")]),
            "fillers gone and punctuation added elsewhere"
        );
        assert_eq!(
            learned_names(
                "я храню код на github и в облаке",
                "Я храню код на GitHub и в облаке."
            ),
            names(&[("github", "GitHub")])
        );
        assert_eq!(
            learned_names(
                "на github лежит весь код проекта",
                "На GitHub лежит весь код проекта."
            ),
            names(&[("github", "GitHub")]),
            "the capital of the sentence start next to it is no part of it"
        );
        assert_eq!(
            learned_names(
                "明日 とうきょう に 行きます よ",
                "明日 Tokyo に 行きます よ"
            ),
            names(&[("とうきょう", "Tokyo")]),
            "another script skips the similarity check"
        );
    }

    #[test]
    fn real_clean_ups_teach_their_names() {
        type Case<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
        let cases: [Case; 8] = [
            (
                "ну типа я поставил оламу и скачал модель джемма на MacBook",
                "Я поставил Ollama и скачал модель Gemma на MacBook.",
                &[("оламу", "Ollama"), ("джемма", "Gemma")],
            ),
            (
                "я использую тайлвинд и некст джей эс для фронтенда ну и Postgres",
                "Я использую Tailwind и Next.js для фронтенда, ну и Postgres.",
                &[("тайлвинд", "Tailwind")],
            ),
            (
                "um so i pushed the branch to github and opened a pull request in bitbucket you know",
                "I pushed the branch to GitHub and opened a pull request in Bitbucket.",
                &[("github", "GitHub")],
            ),
            (
                "so like we use kubernetes and terraform and the logs go to datadog",
                "We use Kubernetes and Terraform, and the logs go to Datadog.",
                &[],
            ),
            (
                "встреча с анной петровой в берлине перенесена на вторник ну то есть на среду",
                "Встреча с Анной Петровой в Берлине перенесена на среду.",
                &[("анной петровой", "Анной Петровой")],
            ),
            (
                "напиши саше кеверу и марку цукербергу что встреча в четверг",
                "Напиши Саше, Кеверу и Марку Цукербергу, что встреча в четверг.",
                &[("марку цукербергу", "Марку Цукербергу")],
            ),
            (
                "ну короче я вчера открыл проект в курсоре и попросил клода переписать модуль",
                "Я вчера открыл проект в Cursor и попросил Claude переписать модуль.",
                &[("курсоре", "Cursor"), ("клода", "Claude")],
            ),
            (
                "ну я відкрив проєкт у вебштормі і запустив тести через джест",
                "Я відкрив проєкт у WebStorm і запустив тести через Jest.",
                &[("вебштормі", "WebStorm"), ("джест", "Jest")],
            ),
        ];
        for (before, after, expected) in cases {
            assert_eq!(learned_names(before, after), names(expected), "{before:?}");
        }
    }

    #[test]
    fn a_case_only_change_teaches_two_words_or_an_inner_capital() {
        for (before, after) in [
            (
                "вчера мне клод помог с кодом",
                "Вчера мне Клод помог с кодом.",
            ),
            ("i saw will at the station", "I saw Will at the station."),
            (
                "i work on macbook every day",
                "I work on Macbook every day.",
            ),
        ] {
            assert!(learned_names(before, after).is_empty(), "{before:?}");
        }
        assert_eq!(
            learned_names(
                "i work on macbook every day",
                "I work on MacBook every day."
            ),
            names(&[("macbook", "MacBook")]),
            "a capital inside the word"
        );
        assert_eq!(
            learned_names(
                "я видел анну петрову вчера вечером",
                "Я видел Анну Петрову вчера вечером."
            ),
            names(&[("анну петрову", "Анну Петрову")]),
            "two words"
        );
        assert!(
            learned_names(
                "я видел анну петрову вчера вечером",
                "Я видел Анну, Петрову вчера вечером."
            )
            .is_empty(),
            "a comma splits them into single words"
        );
        assert_eq!(
            learned_names("я видел клод код вчера", "Я видел Claude Code вчера."),
            names(&[("клод код", "Claude Code")]),
            "a change beyond case keeps the name rule"
        );
    }

    #[test]
    fn a_capital_the_sentence_start_explains_teaches_nothing() {
        assert!(
            learned_names(
                "я пришёл домой привет сказал я",
                "Я пришёл домой. Привет, сказал я."
            )
            .is_empty(),
            "after a new full stop"
        );
        assert!(learned_names("список\nкупить хлеб", "Список\nКупить хлеб").is_empty());
        assert!(learned_names("- купить молоко", "- Купить молоко").is_empty());
        assert!(learned_names("он сказал «привет» мне", "он сказал «Привет» мне").is_empty());
        assert!(learned_names("он сказал: привет всем", "он сказал: Привет всем").is_empty());
        assert!(
            learned_names("мой Клод тут", "мой Клода тут").is_empty(),
            "the heard had the capital already"
        );
    }

    #[test]
    fn fillers_translations_and_numbers_teach_nothing() {
        assert!(
            learned_names("ну эм я думаю что это хорошо", "Я думаю, что это хорошо.").is_empty()
        );
        assert!(
            learned_names(
                "длина пять метра и ширина два метра",
                "длина пять meters и ширина два метра"
            )
            .is_empty(),
            "lowercase only"
        );
        assert!(learned_names("у меня три кота дома", "у меня 3 кота дома").is_empty());
        assert!(
            learned_names(
                "я запустил эту штуку в контейнере сегодня",
                "я запустил эту Docker в контейнере сегодня"
            )
            .is_empty(),
            "not like the heard words"
        );
        assert!(
            learned_names("я люблю ии очень сильно", "я люблю AI очень сильно").is_empty(),
            "two letters heard"
        );
        assert_eq!(
            learned_names("я люблю гпт очень сильно", "я люблю GPT очень сильно"),
            names(&[("гпт", "GPT")]),
            "three letters heard"
        );
    }

    #[test]
    fn a_rewrite_that_keeps_too_few_words_teaches_nothing() {
        assert_eq!(
            learned_names("мой друг клод пишет код", "мой друг Claude пишет программы"),
            names(&[("клод", "Claude")]),
            "three of five words kept is enough"
        );
        assert!(
            learned_names(
                "мой друг клод пишет код",
                "мой приятель Claude пишет программы"
            )
            .is_empty(),
            "two of five"
        );
        assert!(learned_names("клод", "Claude").is_empty(), "nothing kept");
        assert_eq!(
            learned_names("ну эм вот мой клод пишет код", "Мой Claude пишет код сам."),
            names(&[("клод", "Claude")]),
            "three of the five words of the shorter text is enough"
        );
        assert!(
            learned_names(
                "ну эм вот мой клод пишет код дома",
                "Мой Claude пишет код дома очень быстро."
            )
            .is_empty(),
            "four of seven"
        );
        assert_eq!(
            learned_names("ну эм мой клод пишет код", "Мой Claude пишет код."),
            names(&[("клод", "Claude")]),
            "removed fillers do not count against a short text"
        );
    }

    #[test]
    fn every_latin_and_cyrillic_letter_is_folded_or_kept() {
        for (text, folded) in [
            ("", ""),
            ("42 · —", ""),
            ("Quick Cafe", "kuikkkafe"),
            ("Łódź", "lodz"),
            ("Erdős", "erdos"),
            ("Straße STRAẞE", "strassestrasse"),
            ("İzmir Işık", "izmirisik"),
            ("Ærø Œuvre Þór Đà Garður Ħal", "aerooeuvrethordagardurhal"),
            ("Быкаў", "bikau"),
            ("Ёжик їй ґ", "ezhikiig"),
            ("e\u{301} и\u{306}", "ei"),
            ("сімʼя сім'я", "simyasimya"),
            ("ŋə қә", "ŋəқә"),
        ] {
            assert_eq!(latin_fold(text).as_deref(), Some(folded), "{text:?}");
        }
        for text in ["Ωmega", "東京", "クロード", "clod 클로드", "שלום"] {
            assert_eq!(latin_fold(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_name_with_letters_past_the_common_ones_is_taught_only_when_it_sounds_alike() {
        for (heard, written) in [
            ("лодзь", "Łódź"),
            ("эрдош", "Erdős"),
            ("штрассе", "Straße"),
            ("быкаў", "Bykaŭ"),
            ("лодзь", "Łóna"),
            ("қазақстан", "Qazaqstan"),
        ] {
            assert_eq!(
                learned_names(
                    &format!("вчера мы говорили про {heard} весь вечер дома"),
                    &format!("вчера мы говорили про {written} весь вечер дома")
                ),
                names(&[(heard, written)]),
                "{heard}"
            );
        }
        for (heard, written) in [
            ("лодзь", "Łuna"),
            ("город", "Łódź"),
            ("учёный", "Erdős"),
            ("дорога", "Straße"),
            ("быкаў", "Minsk"),
            ("қала", "Berlin"),
        ] {
            assert_eq!(
                learned_names(
                    &format!("вчера мы говорили про {heard} весь вечер дома"),
                    &format!("вчера мы говорили про {written} весь вечер дома")
                ),
                [],
                "{heard} is not {written}"
            );
        }
    }

    #[test]
    fn a_name_has_at_most_four_words_on_either_side() {
        assert_eq!(
            learned_names(
                "мы ставим визуал студио код инсайдерс на все машины в офисе сегодня",
                "мы ставим Visual Studio Code Insiders на все машины в офисе сегодня"
            ),
            names(&[("визуал студио код инсайдерс", "Visual Studio Code Insiders")])
        );
        assert!(
            learned_names(
                "мы ставим визуал студио код инсайдерс эдишн на все машины в офисе сегодня",
                "мы ставим Visual Studio Code Insiders Edition на все машины в офисе сегодня"
            )
            .is_empty()
        );
        assert!(
            learned_names(
                "мы ставим визуалстудио на все машины в офисе сегодня",
                "мы ставим Visual Studio Code Insiders Edition на все машины в офисе сегодня"
            )
            .is_empty(),
            "five written words"
        );
    }

    #[test]
    fn several_names_are_taught_in_order_once_each_and_at_most_three() {
        assert_eq!(
            learned_names(
                "клод код пишет и всё лежит на github как обычно у нас",
                "Claude Code пишет, и всё лежит на GitHub, как обычно у нас."
            ),
            names(&[("клод код", "Claude Code"), ("github", "GitHub")])
        );
        assert_eq!(
            learned_names(
                "i use github and youtube and linkedin and macbook every single day at home",
                "i use GitHub and YouTube and LinkedIn and MacBook every single day at home"
            ),
            names(&[
                ("github", "GitHub"),
                ("youtube", "YouTube"),
                ("linkedin", "LinkedIn")
            ])
        );
        assert_eq!(
            learned_names(
                "github here and github there and some more words",
                "GitHub here and GitHUB there and some more words"
            ),
            names(&[("github", "GitHub")]),
            "the first of one heard"
        );
    }

    #[test]
    fn empty_and_unchanged_texts_teach_nothing() {
        for (before, after) in [
            ("", ""),
            ("", "Claude Code"),
            ("клод код", ""),
            ("  \n ", "Claude"),
            ("я открыл клод код", "я открыл клод код"),
            ("я открыл клод код", "я открыл клод код."),
        ] {
            assert!(
                learned_names(before, after).is_empty(),
                "{before:?} → {after:?}"
            );
        }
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
        let shipped = crate::builtin::all();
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
