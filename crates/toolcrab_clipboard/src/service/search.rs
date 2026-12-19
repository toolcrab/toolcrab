//! Text search over history entries, shared by `clipboard.list --query` and the popover.
//!
//! Rules: the query is trimmed and split on whitespace; every word must appear (in any order)
//! as a case-insensitive substring of the entry's text, URL or file paths. Case-insensitive
//! means Unicode lowercase on both sides (`to_lowercase`), not full case folding: `"ß"` does
//! not match `"SS"`. The combining dot that `"İ"` (dotted capital I) lowercases to is dropped,
//! so `"istanbul"` and `"İstanbul"` find each other. Images have no text and
//! match only the empty query; the source app is not searched (bundle ids such as
//! `com.apple.Notes` would make `"apple"` match almost everything).

use super::history::{Entry, EntryKind};

/// The test of whether an entry matches `query` (an empty or blank query matches everything).
/// The query is normalized once, here, for all the entries the test is run on.
pub fn matches(query: &str) -> impl Fn(&Entry) -> bool + use<> {
    let words = words(query);
    move |entry| matches_words(entry, &words)
}

/// `matches`, where an entry marked as a likely password matches only a blank query, so a
/// search cannot probe its hidden text.
pub fn matches_shown(query: &str) -> impl Fn(&Entry) -> bool + use<> {
    let words = words(query);
    move |entry| matches_words(entry, &words) && (!entry.is_likely_secret() || words.is_empty())
}

/// The normalized words of `query`.
fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(normalize).collect()
}

/// True when every one of `words` is in `entry`'s text.
fn matches_words(entry: &Entry, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let haystack = match &entry.kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => normalize(text),
        EntryKind::Files { paths } => paths
            .iter()
            .map(|path| normalize(&path.to_string_lossy()))
            .collect::<Vec<_>>()
            .join("\n"),
        EntryKind::Image { .. } => return false,
    };
    words.iter().all(|word| haystack.contains(word.as_str()))
}

/// Lowercase without the combining dot above (U+0307) that `İ` turns into.
fn normalize(text: &str) -> String {
    text.to_lowercase().replace('\u{307}', "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn matches(entry: &Entry, query: &str) -> bool {
        super::matches(query)(entry)
    }

    fn matches_shown(entry: &Entry, query: &str) -> bool {
        super::matches_shown(query)(entry)
    }

    fn entry(kind: EntryKind) -> Entry {
        Entry {
            id: "x".into(),
            kind,
            created_at: 1,
            pinned: false,
            source_app: Some("com.apple.Notes".into()),
            rich: None,
            secret: None,
            origin: None,
        }
    }

    fn text(text: &str) -> Entry {
        entry(EntryKind::Text { text: text.into() })
    }

    fn files(paths: &[&str]) -> Entry {
        entry(EntryKind::Files {
            paths: paths.iter().map(PathBuf::from).collect(),
        })
    }

    fn image() -> Entry {
        entry(EntryKind::Image {
            file: "x.png".into(),
            sha256: "h".into(),
            width: Some(1),
            height: Some(1),
        })
    }

    #[test]
    fn empty_or_blank_query_matches_everything() {
        for query in ["", " ", "\t\n "] {
            assert!(matches(&text("anything"), query), "{query:?}");
            assert!(matches(&image(), query), "{query:?}");
            assert!(matches(&text(""), query), "{query:?}");
        }
    }

    #[test]
    fn substring_case_insensitive_and_trimmed() {
        let entry = text("Hello World");
        for query in ["hello", "WORLD", "lo wo", "  ello  ", "o W"] {
            assert!(matches(&entry, query), "{query:?}");
        }
        for query in ["hello!", "worlds", "xyz"] {
            assert!(!matches(&entry, query), "{query:?}");
        }
    }

    #[test]
    fn all_words_must_match_in_any_order() {
        let entry = text("the quick brown fox");
        assert!(matches(&entry, "fox quick"));
        assert!(matches(&entry, "brown   the"));
        assert!(!matches(&entry, "fox cat"));
        assert!(
            matches(&entry, "o o o"),
            "a repeated word is checked, not counted"
        );
    }

    #[test]
    fn cyrillic_and_emoji() {
        let entry = text("Привет, Мир! 🦀 краб");
        for query in ["привет", "МИР", "ПрИвЕт мир", "🦀", "краб привет"]
        {
            assert!(matches(&entry, query), "{query:?}");
        }
        assert!(!matches(&entry, "пока"));
    }

    #[test]
    fn dotted_capital_i_and_sharp_s_edge_cases() {
        // "İ".to_lowercase() is "i" + U+0307; the dot is dropped, so both directions match.
        assert!(matches(&text("İstanbul"), "istanbul"));
        assert!(matches(&text("İstanbul"), "İSTANBUL"));
        assert!(matches(&text("istanbul"), "İstanbul"));
        assert!(matches(&text("ISTANBUL"), "i̇stanbul"));
        // No full case folding: ß stays ß.
        assert!(matches(&text("Straße"), "STRAßE"));
        assert!(!matches(&text("Straße"), "strasse"));
        assert!(!matches(&text("STRASSE"), "straße"));
    }

    #[test]
    fn links_match_on_the_url() {
        let entry = entry(EntryKind::Link {
            url: "https://Example.com/Docs?q=1".into(),
        });
        assert!(matches(&entry, "example.com docs"));
        assert!(!matches(&entry, "github"));
    }

    #[test]
    fn files_match_on_names_and_directories() {
        let entry = files(&["/Users/me/Reports/Q3 Summary.pdf", "/tmp/фото.png"]);
        for query in [
            "summary",
            "reports",
            "q3 pdf",
            "фото",
            "/tmp",
            "users summary",
        ] {
            assert!(matches(&entry, query), "{query:?}");
        }
        assert!(!matches(&entry, "q4"));
    }

    #[test]
    fn images_never_match_a_word() {
        for query in ["x", "png", "image", "apple", "1x1"] {
            assert!(!matches(&image(), query), "{query:?}");
        }
    }

    #[test]
    fn source_app_is_not_searched() {
        assert!(!matches(&text("plain"), "apple"));
        assert!(!matches(&text("plain"), "notes"));
    }

    #[test]
    fn multiline_text_matches_across_lines() {
        let entry = text("first line\nsecond line");
        assert!(matches(&entry, "first second"));
        // A newline in the query separates words like a space.
        assert!(matches(&entry, "line\nsecond"));
        assert!(!matches(&entry, "first\nthird"));
    }

    #[test]
    fn a_likely_password_matches_only_a_blank_query_when_shown() {
        use crate::service::SecretMark;
        let marked = |mark| Entry {
            secret: mark,
            ..text("hunter2 secret words")
        };
        let likely = marked(Some(SecretMark::Likely));
        assert!(matches(&likely, "hunter"), "the raw match still sees it");
        for query in ["hunter", "h", "secret words", "•"] {
            assert!(!matches_shown(&likely, query), "{query:?}");
        }
        for blank in ["", "  ", "\n"] {
            assert!(matches_shown(&likely, blank), "{blank:?}");
        }
        for mark in [None, Some(SecretMark::Kept)] {
            assert!(matches_shown(&marked(mark), "hunter"), "{mark:?}");
            assert!(!matches_shown(&marked(mark), "nothing"), "{mark:?}");
        }
    }
}
