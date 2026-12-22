//! How well a typed text matches an item.
//!
//! Every word of the query must match the title or a keyword, in any order. One word against
//! one text falls in the best [`Class`] that holds. A match on a keyword ranks just below the
//! same class on the title and above every lower class on the title: title whole, keyword
//! whole, title prefix, keyword prefix, and so on.

use super::Item;
use super::fold::{fold, words};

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
    /// swapped. (With one letter missing the query word is a `Subsequence`.)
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
    words: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let text = fold(&text.chars().take(MAX_QUERY_CHARS).collect::<String>());
        let mut words: Vec<String> = words(&text).map(str::to_string).collect();
        if words.is_empty() {
            // Only punctuation, such as "++": taken as typed, not as a blank query.
            words = text.split_whitespace().map(str::to_string).collect();
        }
        Self { words }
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
    let mut total: Option<Score> = None;
    for word in &query.words {
        let on_title = classify(word, &title).map(|class| level(class, true));
        let on_keyword = keywords
            .iter()
            .filter_map(|keyword| classify(word, keyword))
            .max()
            .map(|class| level(class, false));
        let level = on_title.max(on_keyword)?;
        total = Some(match total {
            None => Score {
                worst: level,
                sum: level.into(),
            },
            Some(Score { worst, sum }) => Score {
                worst: worst.min(level),
                sum: sum + u64::from(level),
            },
        });
    }
    Some(total.unwrap_or(Score { worst: 0, sum: 0 }))
}

/// The place of a match in the one order of all matches, from 1.
fn level(class: Class, on_title: bool) -> u8 {
    class as u8 * 2 + 1 + u8::from(on_title)
}

/// The best class of the folded `query` word in the folded `text`.
fn classify(query: &str, text: &str) -> Option<Class> {
    if text == query {
        Some(Class::Whole)
    } else if text.starts_with(query) {
        Some(Class::Prefix)
    } else if words(text).any(|word| word.starts_with(query)) {
        Some(Class::WordPrefix)
    } else if is_initials(query, text) {
        Some(Class::Initials)
    } else if text.contains(query) {
        Some(Class::Substring)
    } else if is_subsequence(query, text) {
        Some(Class::Subsequence)
    } else if has_one_typo(query, text) {
        Some(Class::Typo)
    } else {
        None
    }
}

fn is_initials(query: &str, text: &str) -> bool {
    let mut initials = words(text).filter_map(|word| word.chars().next());
    query.chars().count() >= MIN_INITIALS && query.chars().all(|c| initials.next() == Some(c))
}

fn is_subsequence(query: &str, text: &str) -> bool {
    let mut letters = text.chars();
    query.chars().all(|c| letters.any(|letter| letter == c))
}

fn has_one_typo(query: &str, text: &str) -> bool {
    let query: Vec<char> = query.chars().take(MAX_TYPO_LETTERS + 1).collect();
    (MIN_TYPO_LETTERS..=MAX_TYPO_LETTERS).contains(&query.len())
        && words(text).any(|word| starts_with_one_typo(&query, word))
}

/// Whether `query` is the start of `word` (or all of it) but for one wrong, extra or swapped
/// letter. The edit can always be placed at the first letter that differs, so what follows it
/// must agree.
fn starts_with_one_typo(query: &[char], word: &str) -> bool {
    let word: Vec<char> = word.chars().take(query.len()).collect();
    let same = query.iter().zip(&word).take_while(|(a, b)| a == b).count();
    let (query, word) = (&query[same..], &word[same..]);
    match (query, word) {
        ([], _) => true,
        ([a, b, query @ ..], [c, d, word @ ..]) if a == d && b == c && word.starts_with(query) => {
            true
        }
        ([_, query @ ..], _) => {
            word.starts_with(query)
                || word
                    .split_first()
                    .is_some_and(|(_, word)| word.starts_with(query))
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
                .map(|word| word.chars().count())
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
}
