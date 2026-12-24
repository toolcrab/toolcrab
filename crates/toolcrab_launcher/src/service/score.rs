//! How well a typed text matches an item.
//!
//! Every word of the query must match the title or a keyword, in any order. One word against
//! one text falls in the best [`Class`] that holds. A match on a keyword ranks just below the
//! same class on the title and above every lower class on the title: title whole, keyword
//! whole, title prefix, keyword prefix, and so on.

use super::Item;
use super::fold::{fold, is_separator, words};
use super::translit::{Translit, is_apostrophe};

/// Letters a query word needs before a typo in it is forgiven.
const MIN_TYPO_LETTERS: usize = 4;
/// A longer query word gets no typo check, which keeps the check cheap.
const MAX_TYPO_LETTERS: usize = 32;
/// Letters a query word needs to be read as initials.
const MIN_INITIALS: usize = 2;
/// The characters of a query that count; the rest is cut.
pub const MAX_QUERY_CHARS: usize = 256;

/// How well a query matches an item: larger is better. The query's worst word decides, then
/// the sum over its words. Only scores of the same query compare meaningfully.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Score {
    worst: u8,
    sum: u64,
}

/// How one query word matches one text, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// A word of the text, or its start, with one letter wrong or extra, or two neighbours
    /// swapped. (With one letter missing the query word is a `Subsequence`, but for a file.)
    Typo,
    /// All letters in order, with others between them.
    Subsequence,
    Substring,
    /// The first letters of the text's words, from the first word on.
    Initials,
    /// The start of a word.
    WordPrefix,
    /// The start of the text.
    Prefix,
    /// The whole text.
    Whole,
}

/// A typed text made ready to be matched with many items: the folded words of its first
/// [`MAX_QUERY_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    words: Vec<Word>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    text: String,
    /// Of the whole word as typed: that of `ob'yavlenie` for both `ob` and `yavlenie`.
    translit: Option<Translit>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let text = fold(&text.chars().take(MAX_QUERY_CHARS).collect::<String>());
        let typed = || text.split(|c| is_separator(c) && !is_apostrophe(c));
        let has_long =
            typed().any(|word| Translit::new(word).is_some_and(|word| word.may_lead_short()));
        let mut all: Vec<Word> = Vec::new();
        for typed in typed() {
            let short = || Translit::short(typed).filter(|_| has_long);
            let translit = Translit::new(typed).or_else(short);
            all.extend(words(typed).map(|word| Word {
                text: word.to_string(),
                translit: translit.clone(),
            }));
        }
        if all.is_empty() {
            // Only punctuation, such as "++": taken as typed, not as a blank query.
            all.extend(text.split_whitespace().map(|word| Word {
                text: word.to_string(),
                translit: None,
            }));
        }
        Self { words: all }
    }

    /// The folded words, which must all match.
    pub fn words(&self) -> impl ExactSizeIterator<Item = &str> {
        self.words.iter().map(|word| word.text.as_str())
    }
}

impl Score {
    /// Stands for "no match was made"; as low as that of a blank query.
    pub const NONE: Self = Self { worst: 0, sum: 0 };

    /// The score of a query from the [`level`]s of its words; `None` when a word has none.
    fn of(levels: impl IntoIterator<Item = Option<u8>>) -> Option<Self> {
        let mut total: Option<Self> = None;
        for level in levels {
            let level = level?;
            let one = Self {
                worst: level,
                sum: level.into(),
            };
            total = Some(total.map_or(one, |total| total.and(one)));
        }
        Some(total.unwrap_or(Self { worst: 0, sum: 0 }))
    }

    /// The score of the words of both; neither may be that of a blank query.
    pub fn and(self, other: Self) -> Self {
        Self {
            worst: self.worst.min(other.worst),
            sum: self.sum + other.sum,
        }
    }

    /// Whether every word of the query stands somewhere as typed or in the other script, or is made
    /// of initials. The match is weak when one of them has only its letters in order, with others
    /// between them, or has a typo. That of a blank query is not good.
    pub fn is_good(self) -> bool {
        self.worst >= across(level(Class::Substring, false))
    }
}

/// [`score_prepared`] for one item.
pub fn score(query: &str, item: &Item) -> Option<Score> {
    score_prepared(&Query::new(query), item)
}

/// The score of `item` for `query`, or `None` when a word of the query matches nothing. A
/// blank query matches every item with the same score, below that of any real match.
pub fn score_prepared(query: &Query, item: &Item) -> Option<Score> {
    let title = fold(&item.title);
    let keywords: Vec<String> = item.keywords.iter().map(|word| fold(word)).collect();
    Score::of(query.words().map(|word| {
        let on_title = classify(word, &title).map(|class| level(class, true));
        let on_keyword = keywords
            .iter()
            .filter_map(|keyword| classify(word, keyword))
            .max()
            .map(|class| level(class, false));
        on_title.max(on_keyword)
    }))
}

/// [`score_prepared`] for the folded name of a file, but with less that counts as a match: a word
/// must stand in the name as it is or start a word there that is written in the other script,
/// Latin or Cyrillic (one of 1 or 2 letters must be that word, and needs a longer one beside it).
/// With `typos` it must instead stand there as it is or be the start of a word with one letter
/// wrong, extra, missing or swapped, but for a number. Initials and letters with others between
/// them are no match.
pub fn score_file(query: &Query, name: &str, typos: bool) -> Option<Score> {
    Score::of(
        query
            .words
            .iter()
            .map(|word| level_in_file(word, name, typos, true)),
    )
}

/// How well each word matches the folded name of a folder on the way to a file, by the rules of
/// [`score_file`]. `best` has one place for each word, 0 for no match yet; a better match
/// replaces what is there.
pub fn match_folder(query: &Query, name: &str, typos: bool, best: &mut [u8]) {
    for (word, best) in query.words.iter().zip(best) {
        if let Some(level) = level_in_file(word, name, typos, false) {
            *best = level.max(*best);
        }
    }
}

/// The score of a query from what [`match_folder`] found on the whole way.
pub fn score_folders(best: &[u8]) -> Option<Score> {
    Score::of(best.iter().map(|&level| (level > 0).then_some(level)))
}

/// The place of a match in the one order of all matches, from 2. The odd place below each is that
/// of the same match across scripts.
fn level(class: Class, on_title: bool) -> u8 {
    (class as u8 * 2 + 1 + u8::from(on_title)) * 2
}

/// The place of the same match across scripts.
fn across(level: u8) -> u8 {
    level - 1
}

/// The best class of the folded `query` word in the folded `text`.
fn classify(query: &str, text: &str) -> Option<Class> {
    if let Some(class) = classify_close(query, text) {
        Some(class)
    } else if is_subsequence(query, text) {
        Some(Class::Subsequence)
    } else if has_one_typo(query, text) {
        Some(Class::Typo)
    } else {
        None
    }
}

/// The [`level`] of the query word in the folded `text`, by the rules of [`score_file`].
fn level_in_file(word: &Word, text: &str, typos: bool, on_title: bool) -> Option<u8> {
    let query = word.text.as_str();
    let direct = if text.contains(query) {
        classify_close(query, text)
    } else {
        (typos && may_have_typo(query) && has_one_typo(query, text)).then_some(Class::Typo)
    };
    let in_other_script = (word.translit.as_ref())
        .filter(|_| !typos)
        .and_then(|translit| classify_across(translit, text));
    let direct = direct.map(|class| level(class, on_title));
    direct.max(in_other_script.map(|class| across(level(class, on_title))))
}

/// The best class of the query word in the parts of the folded `text` in the other script.
fn classify_across(query: &Translit, text: &str) -> Option<Class> {
    let class = |at: usize| match &text[..at] {
        "" if query.is_whole(text) => Class::Whole,
        "" => Class::Prefix,
        before if before.ends_with(is_separator) => Class::WordPrefix,
        _ => Class::Substring,
    };
    let mut best = None;
    query.starts_in(text, |at| best = best.max(Some(class(at))));
    best
}

/// The best class from `Substring` up.
fn classify_close(query: &str, text: &str) -> Option<Class> {
    if text == query {
        Some(Class::Whole)
    } else if text.starts_with(query) {
        Some(Class::Prefix)
    } else if starts_a_word(query, text) {
        Some(Class::WordPrefix)
    } else if is_initials(query, text) {
        Some(Class::Initials)
    } else if text.contains(query) {
        Some(Class::Substring)
    } else {
        None
    }
}

/// The same as whether one of the [`words`] of `text` starts with `query`, but faster.
fn starts_a_word(query: &str, text: &str) -> bool {
    !query.starts_with(is_separator)
        && text
            .match_indices(query)
            .any(|(at, _)| at == 0 || text[..at].ends_with(is_separator))
}

fn is_initials(query: &str, text: &str) -> bool {
    let mut initials = words(text).filter_map(|word| word.chars().next());
    query.chars().count() >= MIN_INITIALS && query.chars().all(|c| initials.next() == Some(c))
}

fn is_subsequence(query: &str, text: &str) -> bool {
    let mut letters = text.chars();
    query.chars().all(|c| letters.any(|letter| letter == c))
}

/// Whether a typo in this query word is forgiven in the name of a file. In a number it is not:
/// `report 2025` is not `report 2024`.
pub fn may_have_typo(word: &str) -> bool {
    has_typo_length(word) && !word.chars().all(char::is_numeric)
}

fn has_typo_length(word: &str) -> bool {
    let letters = word.chars().take(MAX_TYPO_LETTERS + 1).count();
    (MIN_TYPO_LETTERS..=MAX_TYPO_LETTERS).contains(&letters)
}

fn has_one_typo(query: &str, text: &str) -> bool {
    has_typo_length(query) && words(text).any(|word| starts_with_one_typo(query, word))
}

/// Whether `query` is the start of `word` (or all of it) but for one wrong, extra, missing or
/// swapped letter. The edit can always be placed at the first letter that differs, so what
/// follows it must agree.
fn starts_with_one_typo(query: &str, word: &str) -> bool {
    let (mut query, mut word) = (query.chars(), word.chars());
    loop {
        let (query_rest, word_rest) = (query.as_str(), word.as_str());
        match (query.next(), word.next()) {
            (None, _) => return true,
            (Some(a), Some(b)) if a == b => {}
            (Some(a), b) => {
                let (query, word) = (query.as_str(), word.as_str());
                let swapped = || {
                    let query = b.and_then(|b| query.strip_prefix(b));
                    let word = word.strip_prefix(a);
                    query.zip(word).is_some_and(|(q, w)| w.starts_with(q))
                };
                let extra = word_rest.starts_with(query);
                let wrong = b.is_some() && word.starts_with(query);
                let missing = word.starts_with(query_rest);
                return extra || wrong || missing || swapped();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::tests::item;

    /// The class of a one-word query on a title alone.
    fn class(query: &str, title: &str) -> Option<Class> {
        classify(&fold(query), &fold(title))
    }

    fn titled(query: &str, title: &str) -> Option<Score> {
        score(query, &item("k", title, &[]))
    }

    #[test]
    fn a_blank_query_matches_everything_with_one_score_below_any_match() {
        let blank = titled("", "Slack").unwrap();
        for query in ["", " ", "\t\n ", "\u{a0}"] {
            assert_eq!(titled(query, "Slack"), Some(blank), "{query:?}");
            assert_eq!(titled(query, ""), Some(blank), "{query:?}");
            assert_eq!(score(query, &item("k", "", &["x"])), Some(blank));
        }
        let weakest = score("salck", &item("k", "", &["Slack"])).unwrap();
        assert!(weakest > blank);
    }

    #[test]
    fn one_letter_matches_by_place_and_never_as_initials() {
        assert_eq!(class("v", "V"), Some(Class::Whole));
        assert_eq!(class("v", "Visual Studio"), Some(Class::Prefix));
        assert_eq!(class("s", "Visual Studio"), Some(Class::WordPrefix));
        assert_eq!(class("d", "Visual Studio"), Some(Class::Substring));
        assert_eq!(class("x", "Visual Studio"), None);
        assert!(!is_initials("v", "visual studio"));
    }

    #[test]
    fn a_query_longer_than_the_title() {
        assert_eq!(class("slackbot", "Slack"), None);
        assert_eq!(class("slackk", "Slack"), Some(Class::Typo));
        assert_eq!(class("slackkk", "Slack"), None);
        assert_eq!(titled("slack bot", "Slack"), None);
        assert_eq!(titled("a", ""), None);
        assert_eq!(titled("aaaa", ""), None);
    }

    #[test]
    fn cyrillic_yo_and_mixed_case() {
        assert_eq!(class("КАЛЬК", "Калькулятор"), Some(Class::Prefix));
        assert_eq!(class("клькулятор", "Калькулятор"), Some(Class::Subsequence));
        assert_eq!(class("кальуклятор", "Калькулятор"), Some(Class::Typo));
        assert_eq!(class("ЯМ", "Яндекс Музыка"), Some(Class::Initials));
        assert_eq!(class("елка", "Ёлка"), Some(Class::Whole));
        assert_eq!(class("ёлка", "Елка"), Some(Class::Whole));
        assert_eq!(class("SLaCK", "sLAck"), Some(Class::Whole));
        assert_eq!(class("é", "Café"), Some(Class::Substring));
        assert_eq!(class("muller", "Müller"), Some(Class::Whole));
    }

    #[test]
    fn words_match_in_any_order_and_all_must() {
        let both = titled("visual code", "Visual Studio Code").unwrap();
        assert_eq!(titled("code visual", "Visual Studio Code"), Some(both));
        assert_eq!(titled("  CODE-visual ", "Visual Studio Code"), Some(both));
        assert_eq!(titled("visual slack", "Visual Studio Code"), None);
        assert_eq!(titled("slack visual", "Visual Studio Code"), None);
    }

    #[test]
    fn one_word_may_match_the_title_and_another_a_keyword() {
        let files = item("k", "Файлы", &["Nautilus", "folder manager"]);
        assert!(score("файлы manager", &files).is_some());
        assert!(score("nautilus файлы", &files).is_some());
        assert_eq!(score("файлы slack", &files), None);
        assert!(
            score("nautilus folder", &files).is_some(),
            "words of two different keywords"
        );
    }

    #[test]
    fn an_app_is_not_found_across_scripts() {
        for (query, name) in [("dogovor", "Договор"), ("договор", "Dogovor")] {
            assert_eq!(titled(query, name), None, "{query}");
            assert_eq!(score(query, &item("k", "Zzz", &[name])), None, "{query}");
            assert!(titled(name, name).is_some());
        }
        assert_eq!(titled("dogovor na dom", "Договор на дом"), None);
    }

    #[test]
    fn a_typo_in_a_number_of_an_app_is_forgiven() {
        assert_eq!(class("2025", "Office 2024"), Some(Class::Typo));
    }

    #[test]
    fn initials_start_at_the_first_word_and_need_two_letters() {
        for query in ["vs", "vsc", "VSC"] {
            assert_eq!(class(query, "Visual Studio Code"), Some(Class::Initials));
        }
        assert_eq!(class("sc", "Visual Studio Code"), Some(Class::Subsequence));
        assert_eq!(class("vscx", "Visual Studio Code"), None);
        assert_eq!(class("vc", "visual-studio_code"), Some(Class::Subsequence));
        assert_eq!(class("vsc", "visual-studio_code"), Some(Class::Initials));
    }

    #[test]
    fn each_kind_of_typo_at_the_first_a_middle_and_the_last_letter() {
        for (query, expected) in [
            ("xirefox", Class::Typo),
            ("firxfox", Class::Typo),
            ("firefoz", Class::Typo),
            ("xfirefox", Class::Typo),
            ("firxefox", Class::Typo),
            ("firefoxx", Class::Typo),
            ("ifrefox", Class::Typo),
            ("fierfox", Class::Typo),
            ("firefxo", Class::Typo),
            ("irefox", Class::Substring),
            ("firfox", Class::Subsequence),
            ("firefo", Class::WordPrefix),
        ] {
            assert_eq!(class(query, "My Firefox"), Some(expected), "{query}");
        }
    }

    #[test]
    fn a_typo_is_forgiven_in_the_start_of_a_word() {
        assert_eq!(class("fierf", "Mozilla Firefox"), Some(Class::Typo));
        assert_eq!(class("visaul", "Visual Studio"), Some(Class::Typo));
        assert_eq!(class("tudoi", "Visual Studio"), None, "not inside a word");
    }

    #[test]
    fn a_typo_needs_four_letters_and_there_may_be_only_one() {
        for query in ["sla", "slx", "xla", "lsa", "zoo"] {
            let expected = (query == "sla").then_some(Class::Prefix);
            assert_eq!(class(query, "Slack"), expected, "{query}");
        }
        assert_eq!(class("zomo", "Zoom"), Some(Class::Typo), "4 letters");
        assert_eq!(
            class("ёлкк", "Ёлка"),
            Some(Class::Typo),
            "letters, not bytes"
        );
        assert_eq!(class("ёлк", "Ёжик"), None);
        for query in ["zxxm", "xoox", "ozmo", "zmxo"] {
            assert_eq!(class(query, "Zoom"), None, "{query}");
        }
    }

    #[test]
    fn the_typo_check_stops_above_its_cap() {
        let typo = |letters: usize| format!("x{}", "a".repeat(letters - 1));
        let title = "a".repeat(100);
        assert_eq!(class(&typo(MAX_TYPO_LETTERS), &title), Some(Class::Typo));
        assert_eq!(class(&typo(MAX_TYPO_LETTERS + 1), &title), None);
    }

    #[test]
    fn each_class_beats_the_next_and_a_keyword_sits_between() {
        let steps = [
            ("Code", Class::Whole),
            ("Codespace", Class::Prefix),
            ("Visual Code", Class::WordPrefix),
            ("Cloud Office Desk Editor", Class::Initials),
            ("Xcode", Class::Substring),
            ("Chronodex", Class::Subsequence),
            ("Coed", Class::Typo),
        ];
        let mut scores = Vec::new();
        for (text, expected) in steps {
            assert_eq!(class("code", text), Some(expected), "{text}");
            scores.push((text, "title", titled("code", text).unwrap()));
            let keyword = score("code", &item("k", "Zzz", &["other", text])).unwrap();
            scores.push((text, "keyword", keyword));
        }
        for pair in scores.windows(2) {
            assert!(pair[0].2 > pair[1].2, "{pair:?}");
        }
    }

    #[test]
    fn the_better_of_title_and_keywords_counts() {
        let on_title = titled("code", "Code").unwrap();
        assert_eq!(score("code", &item("k", "Code", &["Code"])), Some(on_title));
        let on_keyword = score("code", &item("k", "Xcode", &["Code"])).unwrap();
        assert!(on_keyword < on_title && on_keyword > titled("code", "Xcode").unwrap());
    }

    #[test]
    fn the_worst_word_decides_before_the_sum() {
        // A prefix and a substring have the higher sum, but lose to initials twice.
        let mixed = titled("ab abc", "Abzabc").unwrap();
        let even = titled("ab abc", "Apple Big Car").unwrap();
        assert!(mixed.sum > even.sum && even > mixed);
        // The same worst word: the sum decides.
        let first = titled("app tor", "App Torrent").unwrap();
        let later = titled("app tor", "My App Torrent").unwrap();
        assert!(first.worst == later.worst && first > later);
    }

    #[test]
    fn a_query_of_punctuation_is_not_a_blank_one() {
        assert_eq!(titled("++", "Slack"), None);
        assert_eq!(class("++", "Notepad ++"), Some(Class::Substring));
        assert!(titled("++", "Notepad++").is_some());
        assert!(titled("notepad++", "Notepad++").is_some());
    }

    #[test]
    fn only_the_first_256_characters_of_a_query_count() {
        // Two bytes each, so a cut in bytes would differ.
        let kept = "ж".repeat(MAX_QUERY_CHARS);
        assert!(titled(&kept, &kept).is_some());
        assert_eq!(Query::new(&format!("{kept}x")), Query::new(&kept));
        assert_eq!(titled(&format!("{kept}x"), &kept), titled(&kept, &kept));
        let last = format!("{}x", "ж".repeat(MAX_QUERY_CHARS - 1));
        assert_eq!(titled(&last, &kept), None, "the 256th counts");
        for huge in ["ё".repeat(500_000), "ab ".repeat(350_000)] {
            let letters: usize = Query::new(&huge)
                .words
                .iter()
                .map(|word| word.text.chars().count())
                .sum();
            assert!((1..=MAX_QUERY_CHARS).contains(&letters), "{letters}");
        }
    }

    #[test]
    fn long_and_odd_texts_do_not_panic() {
        let long = "ё".repeat(200_000);
        let spaced = "ab ".repeat(50_000);
        assert_eq!(titled(&long, "Slack"), None);
        assert_eq!(titled("slack", &long), None);
        assert!(titled(&long, &long).is_some());
        assert!(titled(&spaced, "abc").is_some());
        assert!(titled("ba", &spaced).is_some());
        for odd in ["🦀", "\u{0}", "\u{301}", "👩‍💻👩‍💻", "\u{307}"] {
            let _ = titled(odd, "🦀 Crab");
            let _ = titled("crab", odd);
        }
        assert!(titled("🦀", "Crab 🦀").is_some());
    }

    #[test]
    fn a_match_is_good_from_the_weakest_substring_up() {
        use Class::*;
        for class in [
            Typo,
            Subsequence,
            Substring,
            Initials,
            WordPrefix,
            Prefix,
            Whole,
        ] {
            for on_title in [false, true] {
                let level = level(class, on_title);
                for level in [across(level), level] {
                    let score = |levels: &[u8]| Score::of(levels.iter().copied().map(Some));
                    let good = class >= Substring;
                    let alone = score(&[level]).unwrap();
                    assert_eq!(alone.is_good(), good, "{class:?} {on_title}");
                    let best = super::level(Whole, true);
                    let beside_the_best = score(&[best, level, best]).unwrap();
                    assert_eq!(beside_the_best.is_good(), good, "{class:?} {on_title}");
                }
            }
        }
        assert!(!titled("", "Slack").unwrap().is_good());
    }

    #[test]
    fn the_worst_word_must_stand_in_the_text_for_a_good_match() {
        let is_good = |query, title| titled(query, title).expect(query).is_good();
        for (query, title) in [
            ("safari", "Safari"),
            ("saf", "Safari"),
            ("code", "Visual Studio Code"),
            ("vsc", "Visual Studio Code"),
            ("dio", "Visual Studio Code"),
            ("dio isu", "Visual Studio Code"),
        ] {
            assert!(is_good(query, title), "{query}");
        }
        for (query, title) in [
            ("sfr", "Safari"),
            ("safsri", "Safari"),
            ("visual studio code vsl", "Visual Studio Code"),
        ] {
            assert!(!is_good(query, title), "{query}");
        }
        let keyword = |query| score(query, &item("k", "Zed", &["editor"])).expect(query);
        assert!(keyword("dit").is_good() && !keyword("edtr").is_good());
        let otchet = Query::new("otchet");
        let in_name = score_file(&otchet, "мой отчет", false);
        assert!(in_name.expect("in the other script").is_good());
        let mut best = [0];
        match_folder(&otchet, "xотчет", false, &mut best);
        let inside_a_folder = score_folders(&best).expect("in the other script");
        assert!(inside_a_folder.is_good(), "the weakest good one");
    }
}
