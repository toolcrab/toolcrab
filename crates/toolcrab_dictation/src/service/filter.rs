//! Which dictations a `dictation.list` with filters gives, and the bit of text shown around a
//! search's match. Pure.

use super::Error;
use super::dictation::Dictation;
use super::tags::{self, Tag};

/// The characters of a snippet, without the `…` marks.
pub const SNIPPET_CHARS: usize = 80;

/// Every field that is set must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Names or ids; a dictation needs all of them.
    pub tags: Vec<String>,
    /// Only dictations without a (known) tag; refused together with `tags`.
    pub untagged: bool,
    /// Started at or after, unix ms.
    pub since: Option<u64>,
    /// Started before, unix ms.
    pub until: Option<u64>,
    /// The app id, ignoring case.
    pub app: Option<String>,
    /// Each whitespace-separated word occurs in the text or in a tag name, ignoring case.
    pub query: Option<String>,
    /// At most this many, after the rest.
    pub limit: Option<usize>,
}

/// The dictations `filter` lets through, newest first. A tag no tag has is
/// `Error::UnknownTag`.
pub fn filter<'a>(
    dictations: &'a [Dictation],
    tags: &[Tag],
    filter: &Filter,
) -> Result<Vec<&'a Dictation>, Error> {
    if filter.untagged && !filter.tags.is_empty() {
        return Err(Error::UntaggedWithTags);
    }
    let wanted: Vec<&str> = filter
        .tags
        .iter()
        .map(|name| {
            tags::resolve(tags, name)
                .map(|tag| tag.id.as_str())
                .ok_or_else(|| Error::UnknownTag(name.clone()))
        })
        .collect::<Result<_, _>>()?;
    let words = filter.query.as_deref().map(words).unwrap_or_default();
    let app = filter.app.as_deref().map(str::to_lowercase);
    let mut found: Vec<&Dictation> = dictations
        .iter()
        .filter(|d| wanted.iter().all(|id| d.labels.iter().any(|l| l == id)))
        .filter(|d| !filter.untagged || tags::of(tags, d).is_empty())
        .filter(|d| filter.since.is_none_or(|since| d.started_at >= since))
        .filter(|d| filter.until.is_none_or(|until| d.started_at < until))
        .filter(|d| {
            app.as_ref().is_none_or(|app| {
                d.app
                    .as_ref()
                    .is_some_and(|id| id.to_string().to_lowercase() == *app)
            })
        })
        .filter(|d| {
            if words.is_empty() {
                return true;
            }
            let text = d.text.to_lowercase();
            let names: Vec<String> = tags::of(tags, d)
                .iter()
                .map(|tag| tag.name.to_lowercase())
                .collect();
            words.iter().all(|word| {
                text.contains(word.as_str())
                    || names.iter().any(|name| name.contains(word.as_str()))
            })
        })
        .collect();
    found.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    if let Some(limit) = filter.limit {
        found.truncate(limit);
    }
    Ok(found)
}

/// The words of a query, in the form they are compared in.
fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// About `SNIPPET_CHARS` characters of `text` around the first place a word of `query` occurs
/// (the start when none does), with `…` where it is cut.
pub fn snippet(text: &str, query: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    // Each byte of the lower-case text points back at the character it came from: lower case
    // may change the length of a character.
    let mut lower = String::new();
    let mut origin = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        for l in c.to_lowercase() {
            lower.push(l);
            origin.resize(lower.len(), i);
        }
    }
    let hit = words(query)
        .iter()
        .filter_map(|word| {
            let at = lower.find(word.as_str())?;
            let end = origin[at + word.len() - 1] + 1;
            Some((origin[at], end))
        })
        .min();
    let (from, to) = hit.unwrap_or((0, 0));
    let (start, end) = if to - from >= SNIPPET_CHARS {
        (from, to)
    } else {
        let start = from.saturating_sub((SNIPPET_CHARS - (to - from)) / 2);
        let end = (start + SNIPPET_CHARS).min(chars.len());
        (end.saturating_sub(SNIPPET_CHARS).min(start), end)
    };
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::State;
    use crate::service::dictation::tests::in_state;
    use toolcrab_platform::AppId;

    fn tag(id: &str, name: &str) -> Tag {
        Tag {
            id: id.into(),
            name: name.into(),
            created_at: 0,
        }
    }

    fn tags() -> Vec<Tag> {
        vec![
            tag("t0001", "Работа"),
            tag("t0002", "ideas"),
            tag("t0003", "unused"),
        ]
    }

    fn d(id: &str, at: u64, text: &str, labels: &[&str], app: Option<&str>) -> Dictation {
        let mut d = in_state(State::Done);
        d.id = id.into();
        d.started_at = at;
        d.text = text.into();
        d.labels = labels.iter().map(|l| l.to_string()).collect();
        d.app = app.map(AppId::bundle);
        d
    }

    /// Oldest first, as the controller holds them.
    fn all() -> Vec<Dictation> {
        vec![
            d(
                "a",
                100,
                "Buy milk and bread",
                &["t0001"],
                Some("com.apple.TextEdit"),
            ),
            d(
                "b",
                200,
                "Привет, Мир: новая идея",
                &["t0001", "t0002"],
                None,
            ),
            d(
                "c",
                300,
                "Call the bank tomorrow",
                &[],
                Some("com.apple.Notes"),
            ),
            d(
                "d",
                400,
                "Plan the trip",
                &["t0002", "gone"],
                Some("com.apple.textedit"),
            ),
            d("e", 500, "", &["gone"], None),
        ]
    }

    fn ids(found: &[&Dictation]) -> Vec<String> {
        found.iter().map(|d| d.id.clone()).collect()
    }

    fn run(filter: Filter) -> Vec<String> {
        ids(&super::filter(&all(), &tags(), &filter).unwrap())
    }

    #[test]
    fn no_filter_gives_everything_newest_first() {
        assert_eq!(run(Filter::default()), ["e", "d", "c", "b", "a"]);
        assert!(
            super::filter(&[], &[], &Filter::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn tags_by_name_or_id_must_all_match() {
        let by = |names: &[&str]| {
            run(Filter {
                tags: names.iter().map(|n| n.to_string()).collect(),
                ..Filter::default()
            })
        };
        assert_eq!(by(&["работа"]), ["b", "a"], "a name ignoring case");
        assert_eq!(by(&["t0002"]), ["d", "b"], "an id");
        assert_eq!(by(&["Работа", "t0002"]), ["b"], "both");
        assert_eq!(by(&["unused"]), Vec::<String>::new(), "a tag nobody has");
        assert_eq!(
            super::filter(
                &all(),
                &tags(),
                &Filter {
                    tags: vec!["gone".into()],
                    ..Filter::default()
                }
            ),
            Err(Error::UnknownTag("gone".into())),
            "an id only a dictation file names is no tag"
        );
    }

    #[test]
    fn untagged_counts_only_known_tags_and_refuses_tags_beside_it() {
        let untagged = Filter {
            untagged: true,
            ..Filter::default()
        };
        assert_eq!(run(untagged.clone()), ["e", "c"]);
        let both = Filter {
            tags: vec!["ideas".into()],
            ..untagged
        };
        assert_eq!(
            super::filter(&all(), &tags(), &both),
            Err(Error::UntaggedWithTags)
        );
    }

    #[test]
    fn since_is_inclusive_and_until_exclusive() {
        let window = |since, until| {
            run(Filter {
                since,
                until,
                ..Filter::default()
            })
        };
        assert_eq!(window(Some(200), None), ["e", "d", "c", "b"]);
        assert_eq!(window(None, Some(200)), ["a"]);
        assert_eq!(window(Some(200), Some(400)), ["c", "b"]);
        assert_eq!(window(Some(201), Some(300)), Vec::<String>::new());
        assert_eq!(
            window(Some(300), Some(300)),
            Vec::<String>::new(),
            "empty window"
        );
        assert_eq!(window(Some(0), Some(u64::MAX)).len(), 5);
    }

    #[test]
    fn the_app_matches_ignoring_case_and_never_a_dictation_without_one() {
        let app = |app: &str| {
            run(Filter {
                app: Some(app.into()),
                ..Filter::default()
            })
        };
        assert_eq!(app("COM.APPLE.TEXTEDIT"), ["d", "a"]);
        assert_eq!(app("com.apple.Notes"), ["c"]);
        assert_eq!(
            app("com.apple"),
            Vec::<String>::new(),
            "the whole id, not a part"
        );
    }

    #[test]
    fn every_query_word_occurs_in_the_text_or_a_tag_name() {
        let query = |query: &str| {
            run(Filter {
                query: Some(query.into()),
                ..Filter::default()
            })
        };
        assert_eq!(query("milk"), ["a"]);
        assert_eq!(query("MILK BREAD"), ["a"], "two words of the text");
        assert_eq!(query("ideas"), ["d", "b"], "a tag name");
        assert_eq!(query("trip idea"), ["d"], "one in the text, one in a tag");
        assert_eq!(query("мир"), ["b"], "Cyrillic ignoring case");
        assert_eq!(query("РАБОТА"), ["b", "a"]);
        assert_eq!(query("the"), ["d", "c"]);
        assert_eq!(
            query("milk trip"),
            Vec::<String>::new(),
            "words in two dictations"
        );
        assert_eq!(query("nothing"), Vec::<String>::new());
        assert_eq!(
            query("gone"),
            Vec::<String>::new(),
            "not the id of an unknown tag"
        );
        assert_eq!(query("   ").len(), 5, "no words, no filter");
    }

    #[test]
    fn the_limit_applies_after_the_rest() {
        let limit = |limit| {
            run(Filter {
                tags: vec!["t0001".into()],
                limit: Some(limit),
                ..Filter::default()
            })
        };
        assert_eq!(limit(0), Vec::<String>::new());
        assert_eq!(limit(1), ["b"], "the newest of the matching");
        assert_eq!(limit(2), ["b", "a"]);
        assert_eq!(limit(99), ["b", "a"]);
    }

    #[test]
    fn fields_combine() {
        let found = run(Filter {
            tags: vec!["ideas".into()],
            since: Some(100),
            until: Some(450),
            app: Some("com.apple.TextEdit".into()),
            query: Some("plan".into()),
            ..Filter::default()
        });
        assert_eq!(found, ["d"]);
    }

    #[test]
    fn a_snippet_shows_the_whole_short_text() {
        assert_eq!(snippet("Buy milk", "milk"), "Buy milk");
        assert_eq!(snippet("", "milk"), "");
        assert_eq!(snippet("Buy milk", "nothing"), "Buy milk");
    }

    fn long() -> String {
        (0..40)
            .map(|i| format!("w{i:02}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_snippet_is_cut_around_the_first_match() {
        let text = long();
        assert_eq!(text.chars().count(), 159);
        let start = snippet(&text, "w00");
        assert!(start.starts_with("w00 ") && start.ends_with('…'), "{start}");
        assert_eq!(start.chars().count(), SNIPPET_CHARS + 1);
        let middle = snippet(&text, "W20");
        assert!(middle.starts_with('…') && middle.ends_with('…'), "{middle}");
        assert_eq!(middle.chars().count(), SNIPPET_CHARS + 2);
        let at = middle.find("w20").unwrap();
        let before = middle[..at].chars().count();
        assert!((35..=45).contains(&before), "centred: {before} {middle}");
        let end = snippet(&text, "w39");
        assert!(end.starts_with('…') && end.ends_with("w39"), "{end}");
        assert_eq!(end.chars().count(), SNIPPET_CHARS + 1);
        let earliest = snippet(&text, "w30 w05");
        assert!(
            earliest.starts_with("w00"),
            "the earlier of two words: {earliest}"
        );
        let none = snippet(&text, "zzz");
        assert!(none.starts_with("w00") && none.ends_with('…'));
    }

    #[test]
    fn a_snippet_cuts_on_characters_in_any_script() {
        let text = "Привет ".repeat(30);
        let cut = snippet(&text, "ПРИВЕТ");
        assert_eq!(cut.chars().count(), SNIPPET_CHARS + 1);
        let emoji = format!("{}🦀 match {}", "ж".repeat(100), "🦀".repeat(100));
        let cut = snippet(&emoji, "MATCH");
        assert!(cut.contains("🦀 match 🦀"), "{cut}");
        assert_eq!(cut.chars().count(), SNIPPET_CHARS + 2);
        // `İ` turns into two characters in lower case.
        let turkish = format!("{}İstanbul end", "x".repeat(100));
        let cut = snippet(&turkish, "end");
        assert!(cut.ends_with("end"), "{cut}");
        let long_word = "a".repeat(200);
        assert_eq!(
            snippet(&long_word, &long_word).chars().count(),
            200,
            "longer than the window"
        );
    }
}
