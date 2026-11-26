//! Chooses the language of each chunk of a dictation from its detection, borrowing from
//! confident chunks when a detection is weak.

use crate::LangCode;

/// A detection is confident from this raw winner probability up, inclusive.
pub const MIN_CONFIDENCE: f32 = 0.5;

/// A detected language with its raw probability.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub lang: LangCode,
    pub p: f32,
}

/// Where a chunk's language came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The chunk's own confident detection.
    Detected,
    /// The nearest confident chunk before it.
    Previous,
    /// The nearest confident chunk after it, when none is before.
    Next,
    /// The last confident language of an earlier dictation.
    Remembered,
    /// The language from settings.
    Fallback,
    /// The only language allowed; nothing was detected. `resolve` never gives it.
    Only,
}

/// The languages of a dictation's chunks.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// One entry per chunk, in order.
    pub chunks: Vec<(LangCode, Source)>,
    /// The language to pass as `remembered` to the next dictation: the last confident chunk's,
    /// else the `remembered` given.
    pub remember: Option<LangCode>,
}

/// The most probable of `among` (each a language and its index into `probabilities`), with its
/// raw probability, not renormalised over `among`. A tie goes to the earlier entry of `among`;
/// NaN and out-of-range indices are skipped. `None` when nothing is left.
pub fn pick(probabilities: &[f32], among: &[(LangCode, usize)]) -> Option<Detection> {
    let mut best: Option<Detection> = None;
    for (lang, i) in among {
        let Some(&p) = probabilities.get(*i) else {
            continue;
        };
        if !p.is_nan() && best.as_ref().is_none_or(|b| p > b.p) {
            best = Some(Detection {
                lang: lang.clone(),
                p,
            });
        }
    }
    best
}

/// The language of `d` when it is at least `MIN_CONFIDENCE` sure. `None` and a NaN probability
/// are weak.
pub fn confident(d: &Option<Detection>) -> Option<&LangCode> {
    d.as_ref()
        .filter(|d| d.p >= MIN_CONFIDENCE)
        .map(|d| &d.lang)
}

/// The language of each chunk of one dictation, from its detection (`None`: cannot tell). A
/// confident chunk keeps its own; a weak one takes the previous confident chunk's, else the next
/// one's, else `remembered`, else `fallback`.
pub fn resolve(
    chunks: &[Option<Detection>],
    remembered: Option<&LangCode>,
    fallback: &LangCode,
) -> Resolved {
    let resolved = chunks
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (lang, source) = if let Some(l) = confident(d) {
                (l, Source::Detected)
            } else if let Some(l) = chunks[..i].iter().rev().find_map(confident) {
                (l, Source::Previous)
            } else if let Some(l) = chunks[i + 1..].iter().find_map(confident) {
                (l, Source::Next)
            } else if let Some(l) = remembered {
                (l, Source::Remembered)
            } else {
                (fallback, Source::Fallback)
            };
            (lang.clone(), source)
        })
        .collect();
    let remember = chunks
        .iter()
        .rev()
        .find_map(confident)
        .or(remembered)
        .cloned();
    Resolved {
        chunks: resolved,
        remember,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(s: &str) -> LangCode {
        LangCode(s.to_string())
    }

    fn det(lang: &str, p: f32) -> Option<Detection> {
        Some(Detection {
            lang: code(lang),
            p,
        })
    }

    fn run(chunks: &[Option<Detection>], remembered: Option<&str>, fallback: &str) -> Resolved {
        resolve(chunks, remembered.map(code).as_ref(), &code(fallback))
    }

    fn langs(r: &Resolved) -> Vec<(&str, Source)> {
        r.chunks.iter().map(|(l, s)| (l.0.as_str(), *s)).collect()
    }

    fn among(langs: &[(&str, usize)]) -> Vec<(LangCode, usize)> {
        langs.iter().map(|&(l, i)| (code(l), i)).collect()
    }

    #[test]
    fn pick_ignores_a_winner_outside_the_subset_and_keeps_the_raw_probability() {
        let probs = [0.40, 0.25, 0.20, 0.15];
        let got = pick(&probs, &among(&[("uk", 1), ("ru", 2), ("en", 3)]));
        assert_eq!(got, det("uk", 0.25));
        assert!(confident(&got).is_none());
    }

    #[test]
    fn pick_of_one_language_returns_it_even_when_unlikely() {
        assert_eq!(pick(&[0.9, 0.01], &among(&[("uk", 1)])), det("uk", 0.01));
    }

    #[test]
    fn pick_tie_goes_to_the_earlier_entry() {
        let probs = [0.3, 0.3, 0.4];
        assert_eq!(
            pick(&probs, &among(&[("ru", 1), ("uk", 0)])),
            det("ru", 0.3)
        );
        assert_eq!(
            pick(&probs, &among(&[("uk", 0), ("ru", 1)])),
            det("uk", 0.3)
        );
        let zeros = [0.0, 0.0];
        assert_eq!(
            pick(&zeros, &among(&[("en", 1), ("uk", 0)])),
            det("en", 0.0)
        );
    }

    #[test]
    fn pick_skips_nan_and_out_of_range() {
        let probs = [f32::NAN, 0.2];
        assert_eq!(
            pick(&probs, &among(&[("uk", 0), ("ru", 1)])),
            det("ru", 0.2)
        );
        assert_eq!(
            pick(&probs, &among(&[("ru", 1), ("uk", 0)])),
            det("ru", 0.2)
        );
        assert_eq!(pick(&probs, &among(&[("uk", 0)])), None);
        assert_eq!(
            pick(&probs, &among(&[("uk", 2), ("ru", 1)])),
            det("ru", 0.2)
        );
    }

    #[test]
    fn pick_of_nothing_is_none() {
        assert_eq!(pick(&[0.5, 0.5], &[]), None);
        assert_eq!(pick(&[], &among(&[("uk", 0)])), None);
    }

    #[test]
    fn threshold_is_inclusive_and_length_does_not_matter() {
        let one = |d, want: (&str, Source)| {
            let (l, s) = run(&[d], None, "ru").chunks.remove(0);
            assert_eq!((l.0.as_str(), s), want);
        };
        one(det("uk", 0.5), ("uk", Source::Detected));
        one(det("uk", 0.4999), ("ru", Source::Fallback));
        one(det("uk", 0.5001), ("uk", Source::Detected));
        one(det("uk", 0.0), ("ru", Source::Fallback));
        one(det("uk", f32::NAN), ("ru", Source::Fallback));
        one(None, ("ru", Source::Fallback));
    }

    #[test]
    fn a_short_command_with_a_high_probability_keeps_its_language() {
        let got = run(&[det("ru", 0.9), det("en", 0.9)], None, "uk");
        assert_eq!(
            langs(&got),
            [("ru", Source::Detected), ("en", Source::Detected)]
        );
    }

    #[test]
    fn previous_confident_chunk_first_then_the_next() {
        let o = [
            None,
            det("uk", 0.2),
            det("ru", 0.9),
            det("en", 0.3),
            None,
            det("uk", 0.8),
            det("en", 0.1),
            None,
        ];
        let got = run(&o, Some("en"), "en");
        assert_eq!(
            langs(&got),
            [
                ("ru", Source::Next),
                ("ru", Source::Next),
                ("ru", Source::Detected),
                ("ru", Source::Previous),
                ("ru", Source::Previous),
                ("uk", Source::Detected),
                ("uk", Source::Previous),
                ("uk", Source::Previous),
            ]
        );
        assert_eq!(got.remember, Some(code("uk")));
    }

    #[test]
    fn a_weak_chunk_between_two_languages_takes_the_previous_even_when_the_next_is_closer() {
        let o = [
            det("uk", 0.9),
            det("uk", 0.1),
            None,
            det("uk", 0.1),
            det("en", 0.95),
        ];
        let got = run(&o, Some("ru"), "ru");
        assert_eq!(
            langs(&got),
            [
                ("uk", Source::Detected),
                ("uk", Source::Previous),
                ("uk", Source::Previous),
                ("uk", Source::Previous),
                ("en", Source::Detected),
            ]
        );
        assert_eq!(got.remember, Some(code("en")));
    }

    #[test]
    fn all_weak_without_a_remembered_language_uses_the_fallback() {
        let o = [None, det("ru", 0.1), det("ru", 0.4999)];
        let got = run(&o, None, "uk");
        assert_eq!(langs(&got), [("uk", Source::Fallback); 3]);
        assert_eq!(got.remember, None);
    }

    #[test]
    fn all_weak_with_a_remembered_language_uses_it_and_keeps_it() {
        let o = [det("en", 0.3), None];
        let got = run(&o, Some("ru"), "uk");
        assert_eq!(langs(&got), [("ru", Source::Remembered); 2]);
        assert_eq!(got.remember, Some(code("ru")));
    }

    #[test]
    fn a_confident_chunk_beats_the_remembered_language_and_replaces_it() {
        let o = [None, det("en", 0.7)];
        let got = run(&o, Some("ru"), "uk");
        assert_eq!(
            langs(&got),
            [("en", Source::Next), ("en", Source::Detected)]
        );
        assert_eq!(got.remember, Some(code("en")));
    }

    #[test]
    fn all_confident_is_plain_detection() {
        let o = [det("uk", 0.6), det("ru", 0.99), det("en", 0.5)];
        let got = run(&o, Some("ru"), "uk");
        assert_eq!(
            langs(&got),
            [
                ("uk", Source::Detected),
                ("ru", Source::Detected),
                ("en", Source::Detected)
            ]
        );
        assert_eq!(got.remember, Some(code("en")));
    }

    #[test]
    fn no_chunks() {
        let got = run(&[], Some("ru"), "uk");
        assert!(got.chunks.is_empty());
        assert_eq!(got.remember, Some(code("ru")));
        assert_eq!(run(&[], None, "uk").remember, None);
    }
}
