//! Text preparation: input text (plain or markdown) to the pieces the model speaks, each with its
//! own time budget in a prepared language. Pure and synchronous. Order: clean → paragraphs and
//! sentences → language per sentence → expand (when `PrepareOptions::expand`) → syllables →
//! pieces → budgets; the limits and budgets see the text the model gets.

mod clean;
mod expand;
mod language;
mod split;

use std::ops::Range;

use crate::engine::{MAX_DURATION_SECS, MAX_TEXT_CHARS};
use clean::{Ch, LINK};

pub use language::Language;

/// How `prepare` cuts and budgets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrepareOptions {
    /// The language of sentences that neither their letters nor the rest of the text decide.
    pub default_language: Language,
    /// The speed the model speaks at: 1.0, or 1.5 on a slow machine. Clamped to [0.5, 2.0]; a
    /// value that is not finite counts as 1.0. Not the listener's speed setting, which the player
    /// applies.
    pub model_speed: f64,
    /// Numbers, dates and short forms are written as words. Off: the text goes to the model as
    /// written; cleaning, the cut into pieces and the budgets still run.
    pub expand: bool,
}

/// One piece of text for one engine call.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// What the model gets: 1..=[`MAX_TEXT_CHARS`] characters, never blank.
    pub text: String,
    pub language: Language,
    /// The time budget in seconds, in (0, [`MAX_DURATION_SECS`]]. `None` in a language that is
    /// not prepared: the engine estimates it.
    pub duration: Option<f64>,
    /// The last piece of its paragraph.
    pub paragraph_end: bool,
    /// Bytes of the input this piece covers, from the start of its first sentence to the end of
    /// its last; may include removed markdown. Pieces' ranges are ordered and do not overlap.
    pub source: Range<usize>,
}

/// Seconds of pause in a budget per sentence end mark and per clause mark.
const END_PAUSE: f64 = 0.30;
const CLAUSE_PAUSE: f64 = 0.12;
/// Seconds added to every budget, so the end of a short piece is not cut.
const TAIL: f64 = 0.45;
const MIN_DURATION: f64 = 0.6;

const END_MARKS: [char; 4] = ['.', '!', '?', '…'];
/// Japanese and Chinese sentence end marks; a sentence ends after them with or without a space.
const WIDE_END_MARKS: [char; 3] = ['。', '！', '？'];
/// Japanese and Chinese closing brackets, kept with the end mark before them.
const WIDE_CLOSING: &str = "」』）";
const CLAUSE_MARKS: [char; 4] = [',', ';', ':', '—'];
/// Japanese and Chinese marks a long sentence is cut after.
const WIDE_CLAUSE_MARKS: [char; 2] = ['、', '，'];
const VOWELS: &str = "аеёиоуыэюяіїєaeiouy";

/// Length units per piece of a language without our own budget: a digit or a [`wide`] letter
/// counts [`WIDE_UNITS`], any other character 1; about 18 s in the engine's own estimate at its
/// default pace.
const PASS_UNITS: usize = 300;
/// The weight of a [`wide`] letter against a letter of an alphabet: in length units, and in the
/// count of letters that picks a sentence's script.
const WIDE_UNITS: usize = 3;

/// Syllables per second of pure speech at model speed 1.0, for a prepared language. Calibrated for
/// ru only; uk and en reuse the ru value.
const fn syllables_per_second(language: Language) -> Option<f64> {
    match language {
        Language::Ru | Language::Uk | Language::En => Some(5.29),
        Language::De
        | Language::Es
        | Language::Fr
        | Language::It
        | Language::Pt
        | Language::Tr
        | Language::Ja
        | Language::Other => None,
    }
}

/// The pieces to speak for `text`, in order; empty when it has nothing to say. The first sentence
/// is a piece alone, so speech starts fast; after it, pieces of two sentences, never across a
/// paragraph or a change of language; an odd last sentence of a paragraph joins the pair before
/// it when it fits. A sentence over a limit is cut after a Japanese or Chinese end mark inside it,
/// else at a clause mark, else between words, else between characters.
pub fn prepare(text: &str, options: &PrepareOptions) -> Vec<Piece> {
    let speed = if options.model_speed.is_finite() {
        options.model_speed.clamp(0.5, 2.0)
    } else {
        1.0
    };
    let mut sentences: Vec<(usize, Vec<Ch>)> = Vec::new();
    for (paragraph, chars) in clean::paragraphs(text).iter().enumerate() {
        for sentence in split::sentences(chars) {
            if sentence.iter().any(|ch| says_something(ch.c)) {
                sentences.push((paragraph, sentence.to_vec()));
            }
        }
    }
    let texts: Vec<String> = sentences
        .iter()
        .map(|(_, chars)| clean::text(chars))
        .collect();
    let languages = language::resolve(&texts, options.default_language);

    let mut pieces = Vec::new();
    let mut first = true;
    let mut rest = sentences.into_iter().zip(languages).peekable();
    while let Some(((paragraph, _), _)) = rest.peek() {
        let paragraph = *paragraph;
        let mut items = Vec::new();
        while let Some(((_, chars), language)) = rest.next_if(|((index, _), _)| *index == paragraph)
        {
            let chars = clean::name_links(&chars, language);
            let written = clean::text(&chars);
            let spoken = if options.expand {
                expand::sentence(&written, language)
            } else {
                written
            };
            items.extend(cut(&spoken, language, &chars, first, speed));
            first = false;
        }
        group(items, speed, &mut pieces);
    }
    pieces
}

/// A letter from U+2E80 up: kana, Han, Hangul and the like.
fn wide(c: char) -> bool {
    c >= '\u{2E80}' && c.is_alphabetic()
}

/// A letter, a digit or a link: what makes a sentence or a part of one worth speaking.
fn says_something(c: char) -> bool {
    c == LINK || c.is_alphanumeric()
}

/// A sentence or a part of one, on its way to a piece.
struct Item {
    text: String,
    language: Language,
    source: Range<usize>,
    /// May join a neighbour: a whole sentence, not the first of the text.
    open: bool,
}

/// What a budget is made of.
#[derive(Default, Clone, Copy)]
struct Measure {
    chars: usize,
    units: usize,
    syllables: usize,
    ends: usize,
    clauses: usize,
    last: char,
}

impl Measure {
    fn of(text: &str) -> Self {
        let mut measure = Self::default();
        text.chars().for_each(|c| measure.add(c));
        measure
    }

    fn add(&mut self, c: char) {
        self.chars += 1;
        self.units += if c.is_numeric() || wide(c) {
            WIDE_UNITS
        } else {
            1
        };
        if c.to_lowercase().any(|c| VOWELS.contains(c)) {
            self.syllables += 1;
        }
        if END_MARKS.contains(&c) && !END_MARKS.contains(&self.last) {
            self.ends += 1;
        }
        if CLAUSE_MARKS.contains(&c) {
            self.clauses += 1;
        }
        self.last = c;
    }

    /// The budget in seconds before the floor and the ceiling; `None` when `language` is not
    /// prepared.
    fn seconds(&self, language: Language, speed: f64) -> Option<f64> {
        let rate = syllables_per_second(language)?;
        Some(
            (self.syllables as f64 / rate
                + END_PAUSE * self.ends as f64
                + CLAUSE_PAUSE * self.clauses as f64)
                / speed
                + TAIL,
        )
    }

    fn fits(&self, language: Language, speed: f64) -> bool {
        self.chars <= MAX_TEXT_CHARS
            && self
                .seconds(language, speed)
                .map_or(self.units <= PASS_UNITS, |s| s <= MAX_DURATION_SECS)
    }
}

/// `text`, the sentence to speak (expanded when `expand` is on), as items within the limits. A part
/// with nothing to say joins the part before it when they fit together, else is dropped. `chars` is
/// the sentence before expansion, if any; a part's source is mapped through it by its share of the
/// characters.
fn cut(text: &str, language: Language, chars: &[Ch], first: bool, speed: f64) -> Vec<Item> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    for part in self::parts(text, language, speed) {
        if text[part.clone()].chars().any(says_something) {
            parts.push(part);
        } else if let Some(last) = parts.last_mut()
            && Measure::of(&text[last.start..part.end]).fits(language, speed)
        {
            last.end = part.end;
        }
    }
    let whole = parts.len() == 1;
    let total = text.chars().count().max(1);
    let source_at = |byte: usize| {
        if byte >= text.len() {
            return chars[chars.len() - 1].end;
        }
        let index = text[..byte].chars().count() * chars.len() / total;
        chars[index].start
    };
    parts
        .into_iter()
        .map(|part| Item {
            text: text[part.clone()].to_owned(),
            language,
            source: source_at(part.start)..source_at(part.end),
            open: whole && !first,
        })
        .collect()
}

/// Byte ranges of `text` that each fit the limits: all of it when it fits, else cut at the last
/// of [`WIDE_END_MARKS`] (with the closing brackets after it) that keeps a part within them, else
/// at the last clause mark, else at the last space, else inside the word.
fn parts(text: &str, language: Language, speed: f64) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let rest = &text[start..];
        let mut measure = Measure::default();
        let (mut wide_end, mut clause, mut space, mut hard) = (None, None, None, None);
        let mut previous = ' ';
        let mut over = false;
        for (i, c) in rest.char_indices() {
            measure.add(c);
            if !measure.fits(language, speed) {
                over = true;
                break;
            }
            let after = i + c.len_utf8();
            if c == ' ' {
                space = Some(i);
                if CLAUSE_MARKS.contains(&previous) {
                    clause = Some(i);
                }
            } else if WIDE_CLAUSE_MARKS.contains(&c) {
                clause = Some(after);
            } else if WIDE_END_MARKS.contains(&c)
                || (WIDE_CLOSING.contains(c) && wide_end == Some(i))
            {
                wide_end = Some(after);
            }
            hard = Some(after);
            previous = c;
        }
        if !over {
            parts.push(start..text.len());
            break;
        }
        let first_char = rest.chars().next().map_or(1, char::len_utf8);
        let end = wide_end.or(clause).or(space).or(hard).unwrap_or(first_char);
        parts.push(start..start + rest[..end].trim_end().len());
        start += end + (rest.len() - end - rest[end..].trim_start().len());
    }
    parts
}

/// The items of one paragraph grouped into pieces, appended to `pieces`.
fn group(items: Vec<Item>, speed: f64, pieces: &mut Vec<Piece>) {
    let mut drafts: Vec<Item> = Vec::new();
    let mut items = items.into_iter().peekable();
    while let Some(item) = items.next() {
        if item.open {
            if let Some(pair) = items.peek().and_then(|next| join(&item, next, speed)) {
                items.next();
                drafts.push(pair);
                continue;
            }
            if items.peek().is_none()
                && let Some(previous) = drafts.last_mut().filter(|draft| draft.open)
                && let Some(longer) = join(previous, &item, speed)
            {
                *previous = longer;
                continue;
            }
        }
        drafts.push(item);
    }
    let last = drafts.len().saturating_sub(1);
    pieces.extend(drafts.into_iter().enumerate().map(|(i, draft)| {
        Piece {
            duration: Measure::of(&draft.text)
                .seconds(draft.language, speed)
                .map(|seconds| seconds.clamp(MIN_DURATION, MAX_DURATION_SECS)),
            text: draft.text,
            language: draft.language,
            paragraph_end: i == last,
            source: draft.source,
        }
    }));
}

/// `a` and `b` as one item, when both may join, share a language and fit the limits together.
fn join(a: &Item, b: &Item, speed: f64) -> Option<Item> {
    if !(a.open && b.open && a.language == b.language) {
        return None;
    }
    // Japanese and Chinese put no space between sentences.
    let space = match b.text.chars().next() {
        Some(c) if wide(c) || "「『（".contains(c) => "",
        _ => " ",
    };
    let text = format!("{}{space}{}", a.text, b.text);
    let fits = Measure::of(&text).fits(a.language, speed);
    fits.then_some(Item {
        text,
        language: a.language,
        source: a.source.start..b.source.end,
        open: true,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::{Unit, Voice};

    pub(crate) const RU: PrepareOptions = PrepareOptions {
        default_language: Language::Ru,
        model_speed: 1.0,
        expand: true,
    };

    /// `prepare` with checks every result must pass: the engine accepts each piece, sources are
    /// ordered, disjoint and inside the input, the last piece ends a paragraph.
    pub(crate) fn prepared(text: &str, options: &PrepareOptions) -> Vec<Piece> {
        let pieces = prepare(text, options);
        let voice = Voice {
            path: "v.rvq".into(),
            text: String::new(),
        };
        let mut end = 0;
        for piece in &pieces {
            let unit = Unit {
                duration: piece.duration,
                ..Unit::new(piece.text.clone(), voice.clone())
            };
            assert!(unit.check().is_ok(), "{piece:?}");
            assert!(
                piece.duration.is_none_or(|d| d >= MIN_DURATION),
                "{piece:?}"
            );
            let prepared = matches!(piece.language, Language::Ru | Language::Uk | Language::En);
            assert_eq!(piece.duration.is_some(), prepared, "{piece:?}");
            if piece.duration.is_none() {
                assert!(Measure::of(&piece.text).units <= PASS_UNITS, "{piece:?}");
            }
            assert!(end <= piece.source.start, "{piece:?}");
            assert!(text.get(piece.source.clone()).is_some(), "{piece:?}");
            end = piece.source.end;
        }
        assert!(pieces.last().is_none_or(|piece| piece.paragraph_end));
        pieces
    }

    fn texts(pieces: &[Piece]) -> Vec<&str> {
        pieces.iter().map(|piece| piece.text.as_str()).collect()
    }

    const S: [&str; 5] = [
        "Вчера мы закончили большую работу.",
        "Команда проверила все страницы магазина, исправила ошибки в корзине и обновила тексты на главной странице.",
        "Да, всё готово.",
        "Клиент попросил добавить новый блок с отзывами, поэтому релиз перенесли на следующий вторник.",
        "После этого мы вместе посмотрим на результаты и решим, что делать дальше.",
    ];
    const P2: [&str; 4] = [
        "На следующей неделе начнётся второй этап.",
        "Мы подключим оплату, настроим доставку и проверим письма для покупателей.",
        "Нет, сроки не меняются.",
        "Если всё пройдёт хорошо, магазин откроется в начале месяца.",
    ];

    /// The budget formula by hand: syllables, sentence end marks, clause marks.
    fn budget(syllables: f64, ends: f64, clauses: f64, speed: f64) -> f64 {
        (syllables / 5.29 + 0.30 * ends + 0.12 * clauses) / speed + 0.45
    }

    #[test]
    fn two_paragraphs_pieces_and_budgets() {
        let text = format!("{}\n\n{}", S.join(" "), P2.join(" "));
        for speed in [1.0, 1.5] {
            let options = PrepareOptions {
                model_speed: speed,
                ..RU
            };
            let pieces = prepared(&text, &options);
            let expected = [
                // Syllables per sentence: S 13 38 5 32 24, P2 15 25 8 21.
                (S[0].to_owned(), budget(13.0, 1.0, 0.0, speed), false),
                (
                    format!("{} {}", S[1], S[2]),
                    budget(43.0, 2.0, 2.0, speed),
                    false,
                ),
                (
                    format!("{} {}", S[3], S[4]),
                    budget(56.0, 2.0, 2.0, speed),
                    true,
                ),
                (
                    format!("{} {}", P2[0], P2[1]),
                    budget(40.0, 2.0, 1.0, speed),
                    false,
                ),
                (
                    format!("{} {}", P2[2], P2[3]),
                    budget(29.0, 2.0, 2.0, speed),
                    true,
                ),
            ];
            assert_eq!(pieces.len(), expected.len());
            for (piece, (text, duration, end)) in pieces.iter().zip(expected) {
                assert_eq!(piece.text, text);
                assert!(
                    (piece.duration.unwrap() - duration).abs() < 1e-9,
                    "{piece:?}"
                );
                assert_eq!(piece.paragraph_end, end, "{piece:?}");
                assert_eq!(piece.language, Language::Ru);
            }
        }
    }

    #[test]
    fn grouping_and_left_over() {
        let cases: [(&str, &[&str]); 6] = [
            ("Раз.", &["Раз."]),
            ("Раз. Два.", &["Раз.", "Два."]),
            ("Раз. Два. Три.", &["Раз.", "Два. Три."]),
            ("Раз. Два. Три. Четыре.", &["Раз.", "Два. Три. Четыре."]),
            (
                "Раз. Два. Три. Четыре. Пять.",
                &["Раз.", "Два. Три.", "Четыре. Пять."],
            ),
            // Only the first sentence of the whole text stands alone.
            ("Раз.\n\nДва. Три. Четыре.", &["Раз.", "Два. Три. Четыре."]),
        ];
        for (text, expected) in cases {
            assert_eq!(texts(&prepared(text, &RU)), expected, "{text}");
        }
        let flags: Vec<bool> = prepared("Раз. Два.\n\nТри. Четыре. Пять. Шесть.", &RU)
            .iter()
            .map(|piece| piece.paragraph_end)
            .collect();
        assert_eq!(flags, [false, true, false, true]);
    }

    #[test]
    fn languages_do_not_share_a_piece() {
        let pieces = prepared("Раз. Два. Hello there. Три.", &RU);
        assert_eq!(texts(&pieces), ["Раз.", "Два.", "Hello there.", "Три."]);
        let languages: Vec<Language> = pieces.iter().map(|piece| piece.language).collect();
        assert_eq!(
            languages,
            [Language::Ru, Language::Ru, Language::En, Language::Ru]
        );
    }

    #[test]
    fn nothing_to_say() {
        for text in ["", " \n\t ", "...", "* — !", "```\ncode\n```", "---\n\n***"] {
            assert!(prepared(text, &RU).is_empty(), "{text:?}");
        }
    }

    #[test]
    fn floor_on_short_budgets() {
        let pieces = prepared("Хм", &RU);
        assert_eq!(pieces[0].duration, Some(MIN_DURATION));
    }

    /// `count` copies of `word`, the first capitalised.
    fn words(word: &str, count: usize) -> String {
        let mut text = vec![word; count].join(" ");
        let first = text.chars().next().unwrap();
        text.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
        text
    }

    /// A sentence of `count` words "слово" (2 syllables each).
    fn sentence(count: usize) -> String {
        format!("{}.", words("слово", count))
    }

    #[test]
    fn pairs_over_a_limit_stay_apart() {
        // "аура" × 30: 150 characters, 90 syllables, 17.8 s; two: 301 characters but over 30 s.
        // "встр" × 60: 300 characters, no syllables; two: within 30 s but 601 characters.
        for (word, count) in [("аура", 30), ("встр", 60)] {
            let one = format!("{}.", words(word, count));
            let pieces = prepared(&format!("Старт. {one} {one}"), &RU);
            assert_eq!(texts(&pieces), ["Старт.", one.as_str(), one.as_str()]);
        }
    }

    #[test]
    fn one_sentence_over_a_limit_is_cut() {
        let (head, long) = (words("слово", 30), vec!["слово"; 30].join(" "));
        let text = format!("Старт. {head}, {long}; {long}.");
        let pieces = prepared(&text, &RU);
        assert_eq!(
            texts(&pieces),
            [
                "Старт.".to_owned(),
                format!("{head}, {long};"),
                format!("{long}."),
            ]
        );
        assert!(
            pieces[1..]
                .iter()
                .all(|piece| piece.language == Language::Ru)
        );

        // No clause mark: cut between words, at the last that fits.
        let text = format!("Старт. {}", sentence(200));
        let pieces = prepared(&text, &RU);
        assert!(pieces.len() > 2);
        for piece in &pieces[1..] {
            let word = |word: &str| matches!(word.trim_end_matches('.'), "слово" | "Слово");
            assert!(piece.text.split(' ').all(word), "{piece:?}");
        }
        let joined: Vec<&str> = pieces[1..].iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined.join(" "), sentence(200));
    }

    #[test]
    fn odd_model_speeds() {
        let text = format!("{} {}", S.join(" "), P2.join(" "));
        let at = |speed: f64| {
            let options = PrepareOptions {
                model_speed: speed,
                ..RU
            };
            prepared(&text, &options)
        };
        for (speed, counts_as) in [
            (0.0, 0.5),
            (f64::NAN, 1.0),
            (-1.0, 0.5),
            (f64::INFINITY, 1.0),
            (f64::NEG_INFINITY, 1.0),
            (0.001, 0.5),
            (9.0, 2.0),
        ] {
            assert_eq!(at(speed), at(counts_as), "{speed}");
        }
    }

    #[test]
    fn runs_of_end_marks_count_once() {
        let pieces = prepared(&format!("Ура{}", "!".repeat(200)), &RU);
        assert_eq!(texts(&pieces), ["Ура!"]);
        assert!(pieces[0].duration.unwrap() < 2.0, "{pieces:?}");
        let duration = |text: &str| prepared(text, &RU)[0].duration;
        assert_eq!(duration("Ну..."), duration("Ну…"));
        assert_eq!(duration("Ну?!"), duration("Ну?"));
    }

    #[test]
    fn no_piece_of_marks_only() {
        // 499 characters: with the tail the sentence is over the limit, cut at the last space.
        let long = words("встр", 100);
        for tail in ["—", "👍"] {
            let pieces = prepared(&format!("Старт. {long} {tail}"), &RU);
            assert_eq!(texts(&pieces), ["Старт.", long.as_str()], "{tail}");
        }
        // A tail that fits joins the part before it.
        let pieces = prepared(&format!("Старт. Слово, 👍 {}", "ж".repeat(600)), &RU);
        assert_eq!(pieces[1].text, "Слово, 👍");
    }

    #[test]
    fn long_inputs() {
        let count = 200_000 / 6;
        let pieces = prepared(&"2026. ".repeat(count), &RU);
        assert!(pieces.iter().all(|piece| piece.language == Language::Ru));
        let said = "две тысячи двадцать шесть.";
        let sentences: usize = pieces.iter().map(|p| p.text.matches(said).count()).sum();
        assert_eq!(sentences, count);

        let text = "[a](".repeat(50_000);
        let pieces = prepared(&text, &RU);
        assert_eq!(texts(&pieces).concat(), text);
    }

    #[test]
    fn huge_word_is_cut_hard() {
        let word = "ж".repeat(1_200);
        let pieces = prepared(&word, &RU);
        let lengths: Vec<usize> = pieces.iter().map(|p| p.text.chars().count()).collect();
        assert_eq!(lengths, [MAX_TEXT_CHARS, MAX_TEXT_CHARS, 200]);
        assert_eq!(texts(&pieces).concat(), word);
        assert_eq!(pieces[0].source, 0..MAX_TEXT_CHARS * 2);
        assert_eq!(pieces[2].source.end, word.len());
    }

    #[test]
    fn sources_cover_their_sentences() {
        let text = "# Заголовок\n\nПервое **важное** предложение. Второе, [со ссылкой](https://example.com/a).\n\n- Пункт списка один.\n- Пункт два? Да!";
        let pieces = prepared(text, &RU);
        assert_eq!(
            texts(&pieces),
            [
                "Заголовок",
                "Первое важное предложение. Второе, со ссылкой.",
                "Пункт списка один.",
                "Пункт два? Да!",
            ]
        );
        for piece in &pieces {
            let slice = &text[piece.source.clone()];
            for word in piece.text.split(' ') {
                let word = word.trim_matches(|c: char| !c.is_alphanumeric());
                assert!(slice.contains(word), "{word} in {slice:?}");
            }
        }
        assert_eq!(&text[pieces[0].source.clone()], "Заголовок");
        assert_eq!(&text[pieces[3].source.clone()], "Пункт два? Да!");
    }

    /// The joined text of the pieces, with whitespace made uniform.
    fn spoken(text: &str, language: Language) -> String {
        let options = PrepareOptions {
            default_language: language,
            ..RU
        };
        let pieces = prepared(text, &options);
        let joined = texts(&pieces).join(" ");
        joined.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn russian_paragraph_in_words() {
        let text = "В магазине было 1 250 товаров, а скидка составила 12,5%. Заказ оформили 08.12.2026 в 14:30, и он стоил 3 480 руб. Доставка занимает 2–3 дня, то есть около 5 тыс. км, и т. д.";
        let said = "В магазине было тысяча двести пятьдесят товаров, а скидка составила двенадцать с половиной процентов. Заказ оформили восьмого декабря две тысячи двадцать шестого года в четырнадцать тридцать, и он стоил три тысячи четыреста восемьдесят рублей. Доставка занимает два-три дня, то есть около пяти тысяч километров, и так далее.";
        assert_eq!(spoken(text, Language::Ru), said);
    }

    #[test]
    fn ukrainian_paragraph_in_words() {
        let text = "У магазині було 1 250 товарів, а знижка склала 12,5%. Замовлення оформили 08.12.2026 о 14:30, і воно коштувало 3 480 грн. Доставка займає 2–3 дні, тобто близько 5 тис. км, і т. д.";
        let said = "У магазині було тисяча двісті п'ятдесят товарів, а знижка склала дванадцять з половиною відсотків. Замовлення оформили восьмого грудня дві тисячі двадцять шостого року о чотирнадцятій тридцять, і воно коштувало три тисячі чотириста вісімдесят гривень. Доставка займає два-три дні, тобто близько п'яти тисяч кілометрів, і так далі.";
        assert_eq!(spoken(text, Language::Uk), said);
    }

    #[test]
    fn english_paragraph_in_words() {
        let text = "The shop had 1,250 items, and the discount was 12.5%. The order was placed on 08.12.2026 at 14:30 and cost $3,480. Dr. Smith said delivery covers about 5 km, e.g. the city centre.";
        let said = "The shop had one thousand two hundred and fifty items, and the discount was twelve and a half percent. The order was placed on the eighth of December twenty twenty-six at half past two in the afternoon and cost three thousand four hundred and eighty dollars. Doctor Smith said delivery covers about five kilometres, for example the city centre.";
        assert_eq!(spoken(text, Language::En), said);
    }

    #[test]
    fn budgets_follow_the_spoken_words() {
        let text = "Телефон стоит 12 500 руб.";
        let pieces = prepared(text, &RU);
        assert_eq!(
            texts(&pieces),
            ["Телефон стоит двенадцать тысяч пятьсот рублей."]
        );
        let written = Measure::of(text).seconds(Language::Ru, 1.0).unwrap();
        assert!(pieces[0].duration.unwrap() > written + 1.0, "{pieces:?}");
    }

    #[test]
    fn expansion_can_be_off() {
        let text = "Телефон стоит 12 500 руб.";
        let off = PrepareOptions {
            expand: false,
            ..RU
        };
        assert_eq!(texts(&prepared(text, &off)), [text]);
        assert_eq!(
            texts(&prepared(text, &RU)),
            ["Телефон стоит двенадцать тысяч пятьсот рублей."]
        );
    }

    #[test]
    fn expansion_over_the_limit_is_cut() {
        let numbers = vec!["777 777 777"; 30].join(", ");
        let text = format!("Старт. Числа: {numbers}.");
        assert!(text.chars().count() < MAX_TEXT_CHARS);
        let pieces = prepared(&text, &RU);
        assert!(pieces.len() > 2, "{pieces:?}");
        assert!(
            pieces[1..]
                .iter()
                .all(|piece| piece.text.contains("семьсот"))
        );
    }

    const DE: PrepareOptions = PrepareOptions {
        default_language: Language::De,
        ..RU
    };
    const JA: PrepareOptions = PrepareOptions {
        default_language: Language::Ja,
        ..RU
    };

    #[test]
    fn japanese_is_split_and_passed_through() {
        let text = "今日は晴れです。明日は雨が降るでしょう！本当？はい、２０２６年です。";
        for options in [RU, JA] {
            let pieces = prepared(text, &options);
            assert_eq!(
                texts(&pieces),
                [
                    "今日は晴れです。",
                    "明日は雨が降るでしょう！本当？はい、２０２６年です。"
                ]
            );
            for piece in &pieces {
                assert_eq!((piece.language, piece.duration), (Language::Ja, None));
            }
            assert_eq!(
                &text[pieces[1].source.clone()],
                &text[pieces[0].source.end..]
            );
        }
    }

    #[test]
    fn long_japanese_is_cut() {
        // No mark: 100 kana per piece (3 units each), cut between characters.
        let long = format!("{}。", "あ".repeat(250));
        let pieces = prepared(&long, &JA);
        let lengths: Vec<usize> = pieces.iter().map(|p| p.text.chars().count()).collect();
        assert_eq!(lengths, [100, 100, 51]);
        assert_eq!(texts(&pieces).concat(), long);

        // Cut after the last 、 that fits.
        let clause = "これは長い文の一部です、";
        let text = format!("始め。{}終わり。", clause.repeat(20));
        let pieces = prepared(&text, &JA);
        assert!(pieces.len() > 3, "{pieces:?}");
        for piece in &pieces[1..pieces.len() - 1] {
            assert!(piece.text.ends_with('、'), "{piece:?}");
            assert_eq!(piece.text.chars().count() % clause.chars().count(), 0);
        }
        assert_eq!(texts(&pieces[1..]).concat(), &text["始め。".len()..]);

        // Quoted speech is one sentence: cut after `。」`, never inside the quote.
        let quote = "彼は「はい。」と言った";
        let text = format!("始め。{}。", quote.repeat(80));
        let pieces = prepared(&text, &JA);
        assert!(pieces.len() > 3, "{pieces:?}");
        for (i, piece) in pieces[1..pieces.len() - 1].iter().enumerate() {
            assert!(piece.text.ends_with("。」"), "{piece:?}");
            let start = if i == 0 { "彼は「" } else { "と言った" };
            assert!(piece.text.starts_with(start), "{piece:?}");
            assert!(Measure::of(&piece.text).units <= PASS_UNITS, "{piece:?}");
        }
        assert!(pieces.last().unwrap().text.ends_with("と言った。"));
        assert_eq!(texts(&pieces[1..]).concat(), &text["始め。".len()..]);
        // An end mark beats a later clause mark; `？` and `』` count too.
        for unit in ["「ああ。」いい、", "『ああ？』いい、", "（ああ！）いい、"]
        {
            let text = format!("始め。{}", unit.repeat(60));
            let pieces = prepared(&text, &JA);
            assert!(pieces.len() > 2, "{pieces:?}");
            let close = unit.chars().nth(4).unwrap();
            for piece in &pieces[1..pieces.len() - 1] {
                assert!(piece.text.ends_with(close), "{piece:?}");
            }
            assert_eq!(texts(&pieces[1..]).concat(), &text["始め。".len()..]);
        }

        // Digits weigh like kana: 100 per piece.
        let digits = prepared(&format!("番号{}。", "７".repeat(300)), &JA);
        assert!(digits.iter().all(|p| p.text.chars().count() <= 100));
    }

    #[test]
    fn other_languages_are_passed_through() {
        let text = "Der Laden hat seit dem 08.12.2026 genau 1.250 Artikel und gibt 12,5 % Rabatt bis 14:30 Uhr.";
        let pieces = prepared(text, &RU);
        assert_eq!(texts(&pieces), [text]);
        assert_eq!(
            (pieces[0].language, pieces[0].duration),
            (Language::De, None)
        );
        // Polish is not one of ours: as written too.
        let pl = "Sklep został otwarty w 2019 roku i szybko stał się popularny w okolicy.";
        let pieces = prepared(pl, &RU);
        assert_eq!(texts(&pieces), [pl]);
        assert_eq!(
            (pieces[0].language, pieces[0].duration),
            (Language::Other, None)
        );
    }

    #[test]
    fn long_latin_pass_through_is_cut_between_words() {
        let sentence = format!(
            "{}.",
            ["Der Laden hat heute geöffnet und verkauft frisches Brot"; 12].join(" und ")
        );
        let text = format!("Start. {sentence}");
        let pieces = prepared(&text, &DE);
        assert!(pieces.len() > 3, "{pieces:?}");
        for piece in &pieces[1..] {
            assert_eq!(piece.language, Language::De);
            assert!(piece.text.chars().count() <= PASS_UNITS, "{piece:?}");
        }
        assert_eq!(texts(&pieces[1..]).join(" "), sentence);
        // Two sentences that fit alone but not together stay apart.
        let half = format!("{}.", ["Der Laden hat heute geöffnet"; 6].join(" und "));
        let pieces = prepared(&format!("Start. {half} {half}"), &DE);
        assert_eq!(texts(&pieces)[1..], [half.as_str(), half.as_str()]);
    }

    #[test]
    fn joined_sentences_keep_their_spacing() {
        let en = PrepareOptions {
            default_language: Language::En,
            ..RU
        };
        let pieces = prepared("Start. Really？ Yes. Ok！ Fine.", &en);
        assert_eq!(texts(&pieces), ["Start.", "Really？ Yes.", "Ok！ Fine."]);
        let pieces = prepared("始め。「行こう。」と彼は言った。それで？「はい。」", &JA);
        assert_eq!(
            texts(&pieces),
            ["始め。", "「行こう。」と彼は言った。それで？「はい。」"]
        );
    }
}
