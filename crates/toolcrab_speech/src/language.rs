//! Chooses the language of each chunk of a dictation from its detection, borrowing from
//! confident chunks when a detection is weak.

use crate::{LangCode, SAMPLE_RATE};

/// A detection is confident from this raw winner probability up, inclusive.
pub const MIN_CONFIDENCE: f32 = 0.5;
/// A language outside the chosen ones is suggested from this raw probability up, inclusive: above
/// [`MIN_CONFIDENCE`], since a wrong suggestion costs the user more than a missed one. Ours.
pub const HINT_CONFIDENCE: f32 = 0.7;
/// ... and only from a chunk with at least this much speech, inclusive: 2 s. Ours.
pub const HINT_SPEECH: u32 = SAMPLE_RATE * 2;

/// A detected language with its raw probability.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub lang: LangCode,
    pub p: f32,
}

/// What one detection pass over a piece of audio tells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detected {
    /// The most likely of the languages asked for ([`pick`]); `None`: cannot tell.
    pub among: Option<Detection>,
    /// The most likely of all offered languages ([`crate::languages::LANGUAGES`]); `None`: cannot
    /// tell.
    pub any: Option<Detection>,
}

/// The language to suggest from `any` ([`Detected::any`]) of a chunk with `speech` samples of
/// speech: one outside `chosen`, at least [`HINT_CONFIDENCE`] sure, over at least [`HINT_SPEECH`].
pub fn hint(any: Option<&Detection>, speech: u32, chosen: &[LangCode]) -> Option<LangCode> {
    any.filter(|d| d.p >= HINT_CONFIDENCE && speech >= HINT_SPEECH && !chosen.contains(&d.lang))
        .map(|d| d.lang.clone())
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
    /// The language from settings, or the first chosen language when nothing else tells.
    Fallback,
    /// A weak detection, the chunk's own or else the nearest one, without a fallback language.
    Weak,
    /// The only language allowed; nothing was detected. [`resolve`] never gives it.
    Only,
}

/// The languages of a dictation's chunks.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// One entry per chunk, in order.
    pub chunks: Vec<(LangCode, Source)>,
    /// The language to remember for the next dictation: the last confident chunk's, else the
    /// remembered one given.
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

/// The language of `d` when it is at least [`MIN_CONFIDENCE`] sure. `None` and a NaN probability
/// are weak.
pub fn confident(d: &Option<Detection>) -> Option<&LangCode> {
    d.as_ref()
        .filter(|d| d.p >= MIN_CONFIDENCE)
        .map(|d| &d.lang)
}

/// The language of `d`, however weak; `None` and a NaN probability tell nothing.
fn detected(d: &Option<Detection>) -> Option<&LangCode> {
    d.as_ref().filter(|d| !d.p.is_nan()).map(|d| &d.lang)
}

/// The language of each chunk of one dictation, from its detection (`None`: cannot tell). A
/// confident chunk keeps its own; a weak one takes the previous confident chunk's, else the next
/// one's, else `remembered`, else `fallback`. Without a `fallback` it takes its own weak
/// detection, else the nearest weak one before it, else after it, else `first`.
pub fn resolve(
    chunks: &[Option<Detection>],
    remembered: Option<&LangCode>,
    fallback: Option<&LangCode>,
    first: &LangCode,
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
            } else if let Some(l) = fallback {
                (l, Source::Fallback)
            } else if let Some(l) = detected(d)
                .or_else(|| chunks[..i].iter().rev().find_map(detected))
                .or_else(|| chunks[i + 1..].iter().find_map(detected))
            {
                (l, Source::Weak)
            } else {
                (first, Source::Fallback)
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
        resolve(
            chunks,
            remembered.map(code).as_ref(),
            Some(&code(fallback)),
            &code("de"),
        )
    }

    /// `resolve` without a fallback language; `de` is the first chosen language.
    fn run_auto(chunks: &[Option<Detection>], remembered: Option<&str>) -> Resolved {
        resolve(chunks, remembered.map(code).as_ref(), None, &code("de"))
    }

    fn langs(r: &Resolved) -> Vec<(&str, Source)> {
        r.chunks.iter().map(|(l, s)| (l.0.as_str(), *s)).collect()
    }

    fn among(langs: &[(&str, usize)]) -> Vec<(LangCode, usize)> {
        langs.iter().map(|&(l, i)| (code(l), i)).collect()
    }

    #[test]
    fn a_hint_needs_a_sure_language_outside_the_chosen_over_enough_speech() {
        let chosen = [code("en")];
        let at = |lang: &str, p: f32, speech: u32| hint(det(lang, p).as_ref(), speech, &chosen);
        let below = |x: f32| f32::from_bits(x.to_bits() - 1);
        assert_eq!(at("de", 0.95, 10 * SAMPLE_RATE), Some(code("de")));
        assert_eq!(
            at("de", HINT_CONFIDENCE, HINT_SPEECH),
            Some(code("de")),
            "both inclusive"
        );
        assert_eq!(at("de", below(HINT_CONFIDENCE), HINT_SPEECH), None);
        assert_eq!(at("de", HINT_CONFIDENCE, HINT_SPEECH - 1), None);
        assert_eq!(at("de", 1.0, 0), None);
        assert_eq!(at("en", 0.99, 10 * SAMPLE_RATE), None, "a chosen language");
        assert_eq!(at("de", f32::NAN, HINT_SPEECH), None);
        assert_eq!(hint(None, HINT_SPEECH, &chosen), None);
        assert_eq!(
            hint(det("de", 0.9).as_ref(), HINT_SPEECH, &[]),
            Some(code("de"))
        );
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

    #[test]
    fn without_a_fallback_a_weak_chunk_keeps_its_own_weak_detection() {
        let o = [det("ru", 0.1), det("uk", 0.4999), det("en", 0.0)];
        let got = run_auto(&o, None);
        assert_eq!(
            langs(&got),
            [
                ("ru", Source::Weak),
                ("uk", Source::Weak),
                ("en", Source::Weak)
            ]
        );
        assert_eq!(got.remember, None, "a weak detection is never remembered");
    }

    #[test]
    fn without_a_fallback_an_undetected_chunk_takes_the_nearest_weak_one_before_then_after() {
        let o = [None, det("uk", 0.2), None, None, det("ru", 0.3), None];
        let got = run_auto(&o, None);
        assert_eq!(
            langs(&got),
            [
                ("uk", Source::Weak),
                ("uk", Source::Weak),
                ("uk", Source::Weak),
                ("uk", Source::Weak),
                ("ru", Source::Weak),
                ("ru", Source::Weak),
            ]
        );
    }

    #[test]
    fn without_a_fallback_nothing_detected_or_only_nan_takes_the_first_language() {
        let none = run_auto(&[None, None], None);
        assert_eq!(langs(&none), [("de", Source::Fallback); 2]);
        let nan = run_auto(&[det("uk", f32::NAN)], None);
        assert_eq!(langs(&nan), [("de", Source::Fallback)]);
    }

    #[test]
    fn without_a_fallback_confident_neighbours_and_the_remembered_language_still_come_first() {
        let o = [det("uk", 0.2), det("en", 0.5), det("ru", 0.1)];
        let got = run_auto(&o, Some("ru"));
        assert_eq!(
            langs(&got),
            [
                ("en", Source::Next),
                ("en", Source::Detected),
                ("en", Source::Previous)
            ]
        );
        let remembered = run_auto(&[det("uk", 0.2)], Some("ru"));
        assert_eq!(langs(&remembered), [("ru", Source::Remembered)]);
    }
}
