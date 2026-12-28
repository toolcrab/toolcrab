//! Removes what Whisper invents on silence or noise and joins the rest into a chunk's text;
//! [`join`] also puts a dictation's chunk texts together.

use std::cmp::Reverse;

use crate::engine::Segment;
use crate::{SAMPLE_RATE, Span};

/// Whisper's stock outputs on silence or noise, in [`normalize`] form.
const STOCK_PHRASES: [&str; 9] = [
    "субтитры создавал dimatorzok",
    "субтитры сделал dimatorzok",
    "продолжение следует",
    "thank you for watching",
    "thanks for watching",
    "i will see you in the next video",
    "see you in the next video",
    "дякую за перегляд",
    "спасибо за просмотр",
];

/// Less speech than this under a segment is weak evidence that it was said: 1 s. Ours.
pub const WEAK_SPEECH: u32 = SAMPLE_RATE;
/// A segment over weak speech with a token less likely than this is taken as invented. On the
/// synthetic fixtures (large-v3-turbo-q5_0) text invented from noise had 0.06–0.35, said words
/// 0.65 and more.
pub const WEAK_MIN_P: f32 = 0.4;
/// A draft whose tokens are this unlikely on average is no reading of its audio: invented drafts
/// had about 0.02, real ones 0.76 and more. Ours.
pub const DRAFT_MIN_MEAN_P: f32 = 0.3;
/// A unit of text repeated this many times in a row is a decoder loop, not speech. Ours.
pub const LOOP_REPS: usize = 5;
/// A unit this long (in characters) is a phrase: a loop already at fewer repeats ([`unloop`]).
pub const LONG_UNIT: usize = 20;
/// The longest unit looked for, in characters.
pub const MAX_UNIT: usize = 120;
/// Repeats of a phrase that make a loop in a final text and in a draft.
pub const FINAL_LONG_REPS: usize = 3;
pub const DRAFT_LONG_REPS: usize = 2;

/// The text of decoded `segments` without those that are, as a whole, a stock phrase (case,
/// punctuation, `ё` / `е` and apostrophe forms ignored) or a sound annotation (`[Music]`,
/// `*pain*`), each loop cut to one repeat ([`unloop`]) and those left without a letter or digit
/// dropped; the rest put together by [`join`]. The flag is `true` when a segment that was not blank
/// was dropped.
pub fn clean<S: AsRef<str>>(segments: &[S]) -> (String, bool) {
    let mut dropped = false;
    let kept: Vec<String> = segments
        .iter()
        .map(AsRef::as_ref)
        .filter_map(|s| {
            let text = unloop(s, FINAL_LONG_REPS);
            let keep =
                text.chars().any(char::is_alphanumeric) && !is_stock_phrase(s) && !is_annotation(s);
            dropped |= !keep && !s.trim().is_empty();
            // `unloop` trims: a leading space keeps the cut one apart from the one before.
            let text = if text == s.trim() {
                s.to_string()
            } else {
                format!(" {text}")
            };
            keep.then_some(text)
        })
        .collect();
    (join(&kept), dropped)
}

/// `segments` without those that look invented ([`invented`]); `speech` is the speech detected in
/// the decoded audio, in its samples.
pub fn heard<'a>(segments: &'a [Segment], speech: &[Span]) -> Vec<&'a Segment> {
    segments
        .iter()
        .filter(|s| !invented(s, speech_within(speech, s.span)))
        .collect()
}

/// A segment with `speech` samples of detected speech under it was invented, not heard: the speech
/// is weak evidence ([`WEAK_SPEECH`]) and one of its tokens is unlikely ([`WEAK_MIN_P`]). A short
/// word said clearly has likely tokens and stays.
pub fn invented(segment: &Segment, speech: u32) -> bool {
    speech < WEAK_SPEECH && segment.p_min < WEAK_MIN_P
}

/// The text of a draft's `segments` ([`clean`], a phrase already a loop at [`DRAFT_LONG_REPS`]), or
/// `None` when it is not worth showing: a segment looks invented ([`invented`]), its tokens are
/// unlikely on the whole ([`DRAFT_MIN_MEAN_P`]) or nothing is left.
pub fn draft_text(segments: &[Segment], speech: &[Span]) -> Option<String> {
    let doubtful = segments
        .iter()
        .any(|s| s.p_mean < DRAFT_MIN_MEAN_P || invented(s, speech_within(speech, s.span)));
    let cut: Vec<String> = segments
        .iter()
        .map(|s| match unloop(&s.text, DRAFT_LONG_REPS) {
            t if t == s.text.trim() => s.text.clone(),
            t => format!(" {t}"),
        })
        .collect();
    let (text, _) = clean(&cut);
    (!doubtful && !text.is_empty()).then_some(text)
}

/// A new draft shorter than this share of the one shown is a worse reading of audio that only
/// grew: it does not replace it. Ours.
pub const DRAFT_KEEP_SHARE: f32 = 0.7;

/// The draft `new` takes the place of `shown` ([`DRAFT_KEEP_SHARE`], counted in characters).
pub fn replaces(shown: &str, new: &str) -> bool {
    new.chars().count() as f32 >= shown.chars().count() as f32 * DRAFT_KEEP_SHARE
}

/// The samples of `speech` inside `within`.
pub fn speech_within(speech: &[Span], within: Span) -> u32 {
    speech
        .iter()
        .map(|s| {
            s.end
                .min(within.end)
                .saturating_sub(s.start.max(within.start))
        })
        .sum()
}

/// `text`, trimmed, with each decoder loop cut to its unit once: a unit of up to [`MAX_UNIT`]
/// characters repeated right after itself [`LOOP_REPS`] times or more, or `long_reps` times when it
/// is [`LONG_UNIT`] long or more. Case is ignored; a unit of digits or blanks only is never a loop
/// ("100000" stays). The longest loop at a place wins, the shorter unit on a tie.
pub fn unloop(text: &str, long_reps: usize) -> String {
    // A space after the end lets the last repeat match a unit that ends with one.
    let src: Vec<char> = text.trim().chars().chain([' ']).collect();
    let low: Vec<char> = src
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let repeats = |i: usize, unit: usize| {
        1 + (1..)
            .take_while(|k| {
                let at = i + k * unit;
                at + unit <= low.len() && low[at..at + unit] == low[i..i + unit]
            })
            .count()
    };
    let (mut out, mut i) = (String::new(), 0);
    while i < src.len() {
        let best = (1..=MAX_UNIT.min((src.len() - i) / 2))
            .filter(|&unit| {
                low[i..i + unit]
                    .iter()
                    .any(|c| !c.is_whitespace() && !c.is_ascii_digit())
            })
            .map(|unit| (unit, repeats(i, unit)))
            .filter(|&(unit, reps)| {
                reps >= if unit < LONG_UNIT {
                    LOOP_REPS
                } else {
                    long_reps
                }
            })
            .max_by_key(|&(unit, reps)| (unit * reps, Reverse(unit)));
        let (unit, reps) = best.unwrap_or((1, 1));
        out.extend(&src[i..i + unit]);
        i += unit * reps;
    }
    out.trim().to_string()
}

/// `parts` joined as given, with one space added where neither side has whitespace, trimmed.
pub fn join<S: AsRef<str>>(parts: &[S]) -> String {
    let mut out = String::new();
    for s in parts {
        let s = s.as_ref();
        let glued = !s.starts_with(char::is_whitespace)
            && !out.is_empty()
            && !out.ends_with(char::is_whitespace);
        if glued {
            out.push(' ');
        }
        out.push_str(s);
    }
    out.trim().to_string()
}

fn is_stock_phrase(text: &str) -> bool {
    STOCK_PHRASES.contains(&normalize(text).as_str())
}

/// The whole segment is a note of a sound in brackets or stars (`[Music]`, `(laughs)`,
/// `*pain*`) or music marks: Whisper's subtitle habit, never dictated words.
fn is_annotation(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '!']);
    let wrapped = [('[', ']'), ('(', ')'), ('*', '*')]
        .iter()
        .any(|&(a, b)| t.len() > 1 && t.starts_with(a) && t.ends_with(b));
    wrapped || (!t.is_empty() && t.chars().all(|c| "♪♫♬♩ ".contains(c)))
}

/// Lowercase, `ё` → `е`, apostrophes unified, other non-alphanumerics to spaces, words joined by
/// one space; apostrophes survive only inside words.
fn normalize(s: &str) -> String {
    let mapped: String = s
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'ё' => 'е',
            '’' | 'ʼ' | '‘' | '`' | 'ʹ' => '\'',
            c if c.is_alphanumeric() || c == '\'' => c,
            _ => ' ',
        })
        .collect();
    mapped
        .split_whitespace()
        .map(|w| w.trim_matches('\''))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_in_normal_form() {
        assert!(STOCK_PHRASES.iter().all(|p| normalize(p) == *p));
    }

    #[test]
    fn normalize_keeps_inner_apostrophes_and_unifies_yo() {
        assert_eq!(normalize("Перевірка зв’язку."), "перевірка зв'язку");
        assert_eq!(normalize("«Ещё» — 'её'!"), "еще ее");
        assert_eq!(normalize("  ...  "), "");
    }

    #[test]
    fn stock_phrase_ignores_case_punctuation_and_spaces() {
        assert!(is_stock_phrase(" Субтитры создавал DimaTorzok"));
        assert!(is_stock_phrase("Thank you for watching!"));
        assert!(is_stock_phrase("...Продолжение следует..."));
        assert!(is_stock_phrase("I will see you in the next video."));
        assert!(is_stock_phrase("  THANKS   for\twatching ?! "));
        assert!(is_stock_phrase("Спасибо за просмотр."));
        assert!(is_stock_phrase("Дякую за перегляд!"));
        assert!(is_stock_phrase("субтитры сделал dimatorzok"));
        assert!(is_stock_phrase("Продолжение следует…"));
    }

    #[test]
    fn stock_phrase_must_be_the_whole_segment() {
        assert!(!is_stock_phrase("Thank you for watching the build."));
        assert!(!is_stock_phrase("Thank you"));
        assert!(!is_stock_phrase("So, thank you for watching."));
        assert!(!is_stock_phrase("Продолжение следует завтра."));
        assert!(!is_stock_phrase("Thank you for watch"));
        assert!(!is_stock_phrase(""));
        assert!(!is_stock_phrase("..."));
    }

    #[test]
    fn clean_drops_only_the_stock_segments() {
        let got = clean(&[" Today I check.", " I will see you in the next video."]);
        assert_eq!(got, ("Today I check.".into(), true));
        let got = clean(&[" Thanks for watching.", " Hm."]);
        assert_eq!(got, ("Hm.".into(), true));
        let got = clean(&[" Начало.", " Субтитры создавал DimaTorzok", " Конец."]);
        assert_eq!(got, ("Начало. Конец.".into(), true));
    }

    #[test]
    fn clean_keeps_real_text_untouched() {
        assert_eq!(clean(&[" Привет."]), ("Привет.".into(), false));
        let got = clean(&[" I will see you in the next video call.", " Okay."]);
        assert_eq!(
            got,
            ("I will see you in the next video call. Okay.".into(), false)
        );
    }

    #[test]
    fn clean_adds_a_space_only_where_segments_would_glue() {
        assert_eq!(clean(&["One.", "Two."]), ("One. Two.".into(), false));
        assert_eq!(clean(&["One.", " Two."]), ("One. Two.".into(), false));
        assert_eq!(clean(&["One. ", "Two."]), ("One. Two.".into(), false));
        assert_eq!(clean(&["One.\n", "Two."]), ("One.\nTwo.".into(), false));
        assert_eq!(
            clean(&["Thanks for watching", "One.", "Two."]),
            ("One. Two.".into(), true)
        );
    }

    #[test]
    fn clean_of_nothing_or_only_stock_is_empty() {
        assert_eq!(clean::<&str>(&[]), (String::new(), false));
        assert_eq!(
            clean(&[" Thank you for watching!", " Продолжение следует..."]),
            (String::new(), true)
        );
        assert_eq!(clean(&["   "]), (String::new(), false));
    }

    #[test]
    fn join_keeps_stock_phrases_and_glues_like_clean() {
        assert_eq!(
            join(&["Thanks for watching", "One."]),
            "Thanks for watching One."
        );
        assert_eq!(join(&["One.", " Two. ", "Three."]), "One. Two. Three.");
        assert_eq!(join::<&str>(&[]), "");
        assert_eq!(join(&["", "One."]), "One.");
    }

    const S: u32 = SAMPLE_RATE;

    fn seg(text: &str, end: u32, p_min: f32, p_mean: f32) -> Segment {
        Segment {
            p_min,
            p_mean,
            ..Segment::sure(text, Span { start: 0, end })
        }
    }

    fn speech(start: u32, end: u32) -> Vec<Span> {
        vec![Span { start, end }]
    }

    #[test]
    fn a_unit_repeated_five_times_is_a_loop_four_is_speech() {
        assert_eq!(unloop("П П П П П", 3), "П");
        assert_eq!(unloop("П П П П", 3), "П П П П");
        assert_eq!(unloop("да, да, да, да", 3), "да, да, да, да");
        assert_eq!(unloop("нет нет нет нет нет нет", 3), "нет");
        assert_eq!(unloop(r#"and then, " " " " " " " "#, 3), r#"and then, ""#);
        assert_eq!(unloop("дома........", 3), "дома.");
        assert_eq!(unloop("дома...", 3), "дома...");
        assert_eq!(unloop("and, and, And, and, AND, and,", 3), "and,");
        assert_eq!(unloop("and, and, And, and, AND, and", 3), "and, and");
        assert_eq!(unloop("a-n-n-n-n-n", 3), "a-n");
        assert_eq!(unloop("V.S. D.A. D.A. D.A. D.A. D.A.", 3), "V.S. D.A.");
    }

    #[test]
    fn a_phrase_loops_at_fewer_repeats() {
        let phrase = "Напомни мне позвонить. ";
        assert!(phrase.chars().count() >= LONG_UNIT);
        let twice = phrase.repeat(2);
        let thrice = phrase.repeat(3);
        assert_eq!(unloop(&twice, FINAL_LONG_REPS), twice.trim());
        assert_eq!(unloop(&thrice, FINAL_LONG_REPS), phrase.trim());
        assert_eq!(unloop(&twice, DRAFT_LONG_REPS), phrase.trim());
        let short = "Ну да. Ну да. ";
        assert!(short.chars().count() < LONG_UNIT);
        assert_eq!(
            unloop(short, DRAFT_LONG_REPS),
            short.trim(),
            "a short unit needs five"
        );
    }

    #[test]
    fn numbers_blanks_and_plain_text_never_loop() {
        assert_eq!(unloop("100000 и 1111111", 2), "100000 и 1111111");
        assert_eq!(unloop("a      b", 2), "a      b");
        let text = "The weather is nice today and I want to go for a long walk.";
        assert_eq!(unloop(text, 2), text);
        assert_eq!(unloop("", 2), "");
        assert_eq!(unloop("  x  ", 2), "x");
    }

    #[test]
    fn sound_notes_are_annotations_words_in_brackets_inside_a_sentence_are_not() {
        for note in ["*pain*", " [Music]", "(смеётся)", "*repeat*.", "♪ ♪", "♫"] {
            assert!(is_annotation(note), "{note}");
        }
        for text in ["Hello (world) there.", "*", "(1) first", "Да.", "", "2 * 3"] {
            assert!(!is_annotation(text), "{text}");
        }
    }

    #[test]
    fn clean_cuts_loops_and_drops_notes_and_bare_punctuation() {
        assert_eq!(clean(&[" Да.", " *pain*"]), ("Да.".into(), true));
        assert_eq!(clean(&[" ."]), (String::new(), true));
        assert_eq!(
            clean(&[" Конец", r#", " " " " " " " " ""#]),
            ("Конец".into(), true)
        );
        assert_eq!(
            clean(&[" Нет нет нет нет нет нет.", " Конец."]),
            ("Нет нет. Конец.".into(), false)
        );
        assert_eq!(clean(&[r#" " " " " ""#]), (String::new(), true));
    }

    #[test]
    fn weak_speech_with_an_unlikely_token_is_invented() {
        let thanks = seg(" Thank you.", 2 * S, 0.24, 0.73);
        assert!(invented(&thanks, 0));
        assert!(invented(&thanks, WEAK_SPEECH - 1));
        assert!(
            !invented(&thanks, WEAK_SPEECH),
            "a second of speech is heard"
        );
        let said = seg(" Thank you.", 2 * S, WEAK_MIN_P, 0.9);
        assert!(!invented(&said, 0), "exactly at the threshold is said");
        assert!(invented(&seg(" Да.", S, WEAK_MIN_P - 0.01, 0.9), S / 2));
        assert!(
            !invented(&seg(" Да.", S, 0.9, 0.95), S / 3),
            "a short clear word stays"
        );
    }

    #[test]
    fn heard_counts_only_the_speech_under_each_segment() {
        let words = Segment {
            span: Span {
                start: 0,
                end: 3 * S,
            },
            ..seg(" Напомни мне позвонить сестре.", 0, 0.2, 0.8)
        };
        let tail = Segment {
            span: Span {
                start: 3 * S,
                end: 5 * S,
            },
            ..seg(" Thank you.", 0, 0.2, 0.7)
        };
        let spans = [
            Span {
                start: 0,
                end: 3 * S,
            },
            Span {
                start: 4 * S,
                end: 4 * S + S / 3,
            },
        ];
        let segments = [words, tail];
        let got = heard(&segments, &spans)
            .into_iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(got, [" Напомни мне позвонить сестре."]);
    }

    #[test]
    fn speech_within_clips_to_the_range() {
        let spans = [Span { start: 0, end: 10 }, Span { start: 20, end: 30 }];
        assert_eq!(speech_within(&spans, Span { start: 5, end: 25 }), 10);
        assert_eq!(speech_within(&spans, Span { start: 10, end: 20 }), 0);
        assert_eq!(
            speech_within(
                &spans,
                Span {
                    start: 0,
                    end: u32::MAX
                }
            ),
            20
        );
        assert_eq!(speech_within(&[], Span { start: 0, end: 9 }), 0);
    }

    #[test]
    fn a_draft_is_shown_only_when_it_reads_its_audio() {
        let two = speech(0, 2 * S);
        let ok = seg(" Сегодня хорошая погода.", 2 * S, 0.24, 0.87);
        assert_eq!(
            draft_text(&[ok], &two).as_deref(),
            Some("Сегодня хорошая погода.")
        );
        let unlikely = seg(" 's", 2 * S, 0.5, DRAFT_MIN_MEAN_P - 0.01);
        assert_eq!(draft_text(&[unlikely], &two), None);
        let at = seg(" 's", 2 * S, 0.5, DRAFT_MIN_MEAN_P);
        assert_eq!(draft_text(&[at], &two).as_deref(), Some("'s"));
        let looping = seg(" Потом я куплю хлеб. Потом я куплю хлеб.", 2 * S, 0.9, 0.98);
        assert_eq!(
            draft_text(&[looping], &two).as_deref(),
            Some("Потом я куплю хлеб.")
        );
        let quotes = seg(r#" Дома " " " " " " ""#, 2 * S, 0.5, 0.84);
        assert_eq!(draft_text(&[quotes], &two).as_deref(), Some(r#"Дома ""#));
        let weak = seg(" of", S, 0.3, 0.9);
        assert_eq!(draft_text(&[weak], &speech(0, S - 1)), None);
        assert_eq!(
            draft_text(&[seg(" Продолжение следует.", S, 1.0, 1.0)], &two),
            None
        );
        assert_eq!(draft_text(&[], &two), None);
    }

    #[test]
    fn a_much_shorter_draft_never_replaces_the_one_shown() {
        assert!(replaces("", "and"));
        assert!(replaces("", ""));
        assert!(replaces("0123456789", "0123456"), "exactly 70 %");
        assert!(!replaces("0123456789", "012345"));
        assert!(!replaces("Потом я куплю хлеб и молоко.", "and"));
        assert!(replaces("Потом я", "Потом я куплю хлеб"));
        assert!(replaces("ёёёёёёёёёё", "aaaaaaa"), "characters, not bytes");
    }
}
