//! Text preparation: input text (plain or markdown) to the pieces the model speaks, each with its
//! own time budget in a budgeted language. Pure and synchronous. Order: clean → paragraphs and
//! sentences → language per sentence → expand (when [`PrepareOptions::expand`]) → syllables →
//! pieces → budgets; the limits and budgets see the text the model gets.

mod clean;
mod expand;
mod language;
mod split;

use std::ops::Range;

use crate::engine::{MAX_DURATION_SECS, MAX_TEXT_CHARS};
use clean::{Ch, LINK};

pub use language::{Language, text_language};

/// How [`prepare`] cuts and budgets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrepareOptions {
    /// The language of sentences that neither their letters nor the rest of the text decide.
    pub default_language: Language,
    /// Numbers, dates and short forms are written as words. Off: the text goes to the model as
    /// written; cleaning, the cut into pieces and the budgets still run.
    pub expand: bool,
    /// Whose number words a Portuguese sentence takes.
    pub portuguese: Portuguese,
}

/// A country's Portuguese number words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Portuguese {
    /// "dezesseis", "um bilhão" for 10^9.
    Brazil,
    /// "dezasseis", "mil milhões" for 10^9: the European norm.
    Portugal,
}

/// One piece of text for one engine call.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// What the model gets: 1..=[`MAX_TEXT_CHARS`] characters, never blank.
    pub text: String,
    /// Whose words the text is expanded with and whose budget it has; Other when not sure.
    pub language: Language,
    /// Whose voice reads it: `language`, or for Other that of the nearest sentence in another one
    /// (earlier first); Other when the text has none.
    ///
    /// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
    pub voice_language: Language,
    /// The time budget in seconds, in (0, [`MAX_DURATION_SECS`]]. `None` in a language that is
    /// not budgeted: the engine estimates it.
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
/// Length units of a short sentence at most: a word or two, under a second of speech. Alone, it
/// sounds abrupt and plays out before the model voices the next piece.
const SHORT_UNITS: usize = 12;

/// Syllables per second of pure speech, for a budgeted language. Calibrated for ru only; uk and en
/// reuse the ru value.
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
/// is a piece alone, so speech starts fast, unless it is short: then it joins the next one. A first
/// sentence with a clause mark that [`split::first_clause`] takes is cut after that mark instead:
/// its first part is a piece never joined to another, its rest is grouped as any later sentence is
/// (a short sentence after it may join it). After it, pieces of two sentences, never across a
/// paragraph or a change of language; an odd last sentence of a paragraph joins the pair before it
/// when it fits. A short ([`SHORT_UNITS`]) sentence is never alone in a paragraph with others: it
/// joins the next sentence, the last one of a paragraph the one before, when they fit together. A
/// sentence over a limit is cut after a Japanese or Chinese end mark inside it, else at a clause
/// mark, else between words, else between characters.
pub fn prepare(text: &str, options: &PrepareOptions) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut first = true;
    let paragraphs = clean::paragraphs(text);
    let sentences = sentences(&paragraphs, options.default_language, &expand::JOINS);
    let evident: Vec<Option<Language>> = (sentences.iter())
        .map(|(_, _, language)| Some(*language).filter(|own| *own != Language::Other))
        .collect();
    let around = language::nearest(&evident);
    let mut rest = sentences.into_iter().zip(around).peekable();
    while let Some(((paragraph, _, _), _)) = rest.peek() {
        let paragraph = *paragraph;
        let mut items = Vec::new();
        while let Some(((_, chars, language), around)) =
            rest.next_if(|((index, _, _), _)| *index == paragraph)
        {
            let voice_language = match language {
                Language::Other => around.unwrap_or(Language::Other),
                own => own,
            };
            let chars = clean::name_links(&chars, language);
            let clause = first.then(|| split::first_clause(&chars)).flatten();
            let halves = match clause {
                Some((end, rest)) => vec![&chars[..end], &chars[rest..]],
                None => vec![&chars[..]],
            };
            for chars in halves {
                let written = clean::text(chars);
                let spoken = if options.expand {
                    expand::in_words(&written, language, options.portuguese)
                } else {
                    written
                };
                let mut parts = cut(&spoken, language, chars, first);
                for part in &mut parts {
                    part.voice_language = voice_language;
                    part.whole &= clause.is_none();
                }
                items.extend(parts);
            }
            first = false;
        }
        group(items, &mut pieces);
    }
    pieces
}

/// A paragraph and a range of it: a part, or a whole joined sentence.
type Span = (usize, Range<usize>);

/// The sentences [`split::sentences`] gives in `paragraphs` (the parts), their text and whether
/// each says something.
struct Parts<'a> {
    paragraphs: &'a [Vec<Ch>],
    spans: Vec<Span>,
    texts: Vec<String>,
    speaks: Vec<bool>,
}

impl<'a> Parts<'a> {
    fn new(paragraphs: &'a [Vec<Ch>]) -> Self {
        let spans: Vec<Span> = paragraphs
            .iter()
            .enumerate()
            .flat_map(|(paragraph, chars)| {
                split::sentences(chars)
                    .into_iter()
                    .map(move |range| (paragraph, range))
            })
            .collect();
        let mut parts = Self {
            paragraphs,
            spans,
            texts: Vec::new(),
            speaks: Vec::new(),
        };
        parts.texts = parts
            .spans
            .iter()
            .map(|span| clean::text(parts.chars(span)))
            .collect();
        parts.speaks = (parts.spans.iter())
            .map(|span| parts.chars(span).iter().any(|ch| says_something(ch.c)))
            .collect();
        parts
    }

    fn chars(&self, (paragraph, range): &Span) -> &'a [Ch] {
        &self.paragraphs[*paragraph][range.clone()]
    }

    /// The span from the first part of `run` to the end of its last.
    fn whole(&self, run: &[usize]) -> Span {
        let (paragraph, first) = &self.spans[run[0]];
        (
            *paragraph,
            first.start..self.spans[run[run.len() - 1]].1.end,
        )
    }

    /// One table's runs over the parts not `taken`: a taken part ends the run before it.
    fn runs_of(&self, joins: &split::Joins, taken: &[bool]) -> Vec<Vec<usize>> {
        let mut runs: Vec<Vec<usize>> = Vec::new();
        let mut open = false;
        for (k, part) in self.spans.iter().enumerate() {
            if taken[k] {
                open = false;
                continue;
            }
            let goes_on = open
                && runs.last().and_then(|run| run.last()).is_some_and(|&last| {
                    let before = &self.spans[last];
                    before.0 == part.0
                        && before.1.end + 1 >= part.1.start
                        && split::goes_on(self.chars(before), self.chars(part), joins)
                });
            if let Some(run) = runs.last_mut().filter(|_| goes_on) {
                run.push(k);
            } else if self.speaks[k] {
                runs.push(vec![k]);
                open = true;
            }
        }
        runs
    }
}

/// What the tables' passes decided so far, by part: taken into a kept chain, the kept chains with
/// their language, and the chains no part set apart but not kept.
struct Choice {
    taken: Vec<bool>,
    kept: Vec<(Vec<usize>, Language)>,
    unsure: Vec<Vec<usize>>,
}

/// The sentences of `paragraphs` that say something, with their paragraph and language. Each
/// sentence [`split::sentences`] gives (a part) takes the language it has alone, or Other (as
/// written) when it is not [`evident`] in it.
///
/// Parts that a language's [`split::Joins`] in `tables` goes on between, in one paragraph, are a
/// chain of that table; each table's chains are judged on their own, in the order of `tables`, over
/// the parts no earlier table kept. A chain is kept as one sentence in its table's language when no
/// part alone is in a language other than that one and Other, the joined text is in it and each
/// part is [`evident`]. A chain that no part alone sets apart but that is not kept is one sentence
/// as Other, unless a later table keeps one of its parts (the first table's such chain wins). So a
/// text that only one table's language is in reads as with that table alone.
fn sentences(
    paragraphs: &[Vec<Ch>],
    default: Language,
    tables: &[(Language, &split::Joins)],
) -> Vec<(usize, Vec<Ch>, Language)> {
    let parts = Parts::new(paragraphs);
    let count = parts.spans.len();
    let listed: Vec<usize> = (0..count).filter(|&k| parts.speaks[k]).collect();
    let mut alone = vec![Language::Other; count];
    let resolved = language::resolve(
        &listed
            .iter()
            .map(|&k| parts.texts[k].clone())
            .collect::<Vec<_>>(),
        default,
    );
    for (&k, language) in listed.iter().zip(resolved) {
        alone[k] = language;
    }
    let mut choice = Choice {
        taken: vec![false; count],
        kept: Vec::new(),
        unsure: Vec::new(),
    };
    for &(language, joins) in tables {
        table_pass(&parts, (language, joins), default, &alone, &mut choice);
    }
    let Choice {
        mut taken,
        mut kept,
        unsure,
    } = choice;
    for run in unsure {
        if run.iter().all(|&k| !taken[k]) {
            for &k in &run {
                taken[k] = true;
            }
            kept.push((run, Language::Other));
        }
    }
    for k in (0..count).filter(|&k| !taken[k] && parts.speaks[k]) {
        let own = alone[k];
        let own = if evident(&parts.texts[k], own) {
            own
        } else {
            Language::Other
        };
        kept.push((vec![k], own));
    }
    kept.sort_by_key(|(run, _)| run[0]);
    kept.into_iter()
        .map(|(run, language)| {
            let (paragraph, range) = parts.whole(&run);
            (paragraph, paragraphs[paragraph][range].to_vec(), language)
        })
        .collect()
}

/// One table's pass over the parts not yet taken: a chain with a part `alone` in another language
/// is left to its parts (each judged alone later); one whose joined text is in the table's
/// language and whose parts are [`evident`] is kept; any other chain is unsure.
///
/// Decision record: `docs/adr/0115-known-limit-german-dots-join-spanish.md`.
fn table_pass(
    parts: &Parts,
    (language, joins): (Language, &split::Joins),
    default: Language,
    alone: &[Language],
    choice: &mut Choice,
) {
    let runs = parts.runs_of(joins, &choice.taken);
    if runs.iter().all(|run| run.len() == 1) {
        return;
    }
    let mut cut: Vec<&[usize]> = (choice.kept.iter())
        .map(|(run, _)| run.as_slice())
        .chain(runs.iter().map(Vec::as_slice))
        .collect();
    cut.sort_by_key(|run| run[0]);
    let cut_texts: Vec<String> = cut
        .iter()
        .map(|run| {
            let (paragraph, range) = parts.whole(run);
            clean::text(&parts.paragraphs[paragraph][range])
        })
        .collect();
    let joined: Vec<(usize, &String, Language)> = cut
        .iter()
        .zip(&cut_texts)
        .zip(language::resolve(&cut_texts, default))
        .map(|((run, text), joined)| (run[0], text, joined))
        .collect();
    for run in runs.into_iter().filter(|run| run.len() > 1) {
        if run
            .iter()
            .any(|&k| alone[k] != language && alone[k] != Language::Other)
        {
            continue;
        }
        let joined = joined.iter().find(|(first, ..)| *first == run[0]);
        if joined.is_some_and(|(_, whole, joined)| {
            *joined == language
                && run
                    .iter()
                    .all(|&k| evident_in(&parts.texts[k], whole, language))
        }) {
            for &k in &run {
                choice.taken[k] = true;
            }
            choice.kept.push((run, language));
        } else {
            choice.unsure.push(run);
        }
    }
}

/// Words with a letter that the text [`without_names`] must keep for a language whose nouns are
/// lower-case to be [`evident`].
const WORDS_LEFT: usize = 2;

/// Words with a letter up to which a part of a sentence may take the sign that it is German from
/// the whole sentence: "Der 3." and "1234567 erreichbar." have no room for one.
const NO_ROOM_FOR_A_SIGN: usize = 2;

/// Whether the sentence `text` is [`evident_in`] `language` by itself.
fn evident(text: &str, language: Language) -> bool {
    evident_in(text, text, language)
}

/// Whether a sentence or a part of one, `text`, may be expanded in `language`: `language` joins
/// none in [`expand::JOINS`], or `text` has no ASCII digit and none of `€ $ £ % ° ² ³`, or it is
/// Latin text that passes the check: the detector guesses it as `language`, and `language` beats
/// each of its [`expand::rivals`] alone by [`language::PART_OVER_RIVAL`]. Of another script it may
/// hold one quoted word or name, which is left out of the check
/// ([`language::without_quoted_word`]). For a language whose nouns are lower-case (not [`expand::capital_nouns`]) `text` [`without_names`] must pass
/// too and keep at least [`WORDS_LEFT`] words with a letter, so a foreign sentence full of names or
/// in Title Case is not evident in it. For German, `text` must show it
/// ([`language::shows_german`]) and not be [`language::more_english_than_german`]; a `text` of at
/// most [`NO_ROOM_FOR_A_SIGN`] words may show it by `whole`, the sentence it is a part of.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn evident_in(text: &str, whole: &str, language: Language) -> bool {
    let passes = |judged: &str| {
        language::likely(judged) == Some(language)
            && (expand::rivals(language).iter())
                .all(|&rival| language::beats(judged, language, rival, language::PART_OVER_RIVAL))
    };
    let words = |text: &str| {
        text.split_whitespace()
            .filter(|word| word.chars().any(char::is_alphabetic))
            .count()
    };
    let names_aside = |text: &str| {
        let rest = without_names(text);
        words(&rest) >= WORDS_LEFT && passes(&rest)
    };
    let shows_german = |text: &str| {
        language::shows_german(text)
            || words(text) <= NO_ROOM_FOR_A_SIGN && language::shows_german(whole)
    };
    !expand::JOINS
        .iter()
        .any(|(joining, _)| *joining == language)
        || !text.chars().any(number_mark)
        || language::latin_script(text)
            && language::without_quoted_word(text).is_some_and(|text| {
                passes(&text)
                    && if expand::capital_nouns(language) {
                        shows_german(&text) && !language::more_english_than_german(&text)
                    } else {
                        names_aside(&text)
                    }
            })
}

/// A character that a language's words may replace: an ASCII digit or one of `€ $ £ % ° ² ³`.
fn number_mark(c: char) -> bool {
    c.is_ascii_digit() || "€$£%°²³".contains(c)
}

/// `text` without its capitalised words: words whose first letter is upper-case and that have a
/// lower-case letter ("García", "¿Dónde"; not "ONU", "5"). The first word that has a letter is
/// kept, whatever marks ("¿", "«", "1.") come before it.
fn without_names(text: &str) -> String {
    let mut first = true;
    text.split_whitespace()
        .filter(|word| {
            let mut letters = word.chars().filter(|c| c.is_alphabetic());
            let Some(lead) = letters.next() else {
                return true;
            };
            let kept = std::mem::take(&mut first);
            kept || !(lead.is_uppercase() && letters.any(char::is_lowercase))
        })
        .collect::<Vec<_>>()
        .join(" ")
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
    voice_language: Language,
    source: Range<usize>,
    /// May pair with a neighbour in [`group`]: a whole sentence, not the first of the text.
    open: bool,
    /// Whole sentences, not a part of one.
    whole: bool,
}

impl Item {
    fn short(&self) -> bool {
        self.whole && Measure::of(&self.text).units <= SHORT_UNITS
    }
}

/// What a budget is made of.
#[derive(Default, Clone, Copy)]
struct Measure {
    chars: usize,
    units: usize,
    /// Vowel letters.
    syllables: usize,
    /// Syllables the letter names of the finished [`Word::spelled`] words add to their vowels.
    spelled: usize,
    /// The word being read, its letters so far.
    word: Word,
    /// A lower-case letter seen: without one the text is shouted and no word is spelled.
    lowercase: bool,
    ends: usize,
    clauses: usize,
    last: char,
}

/// The letters of one word, as [`Measure`] reads them.
#[derive(Default, Clone, Copy)]
struct Word {
    letters: usize,
    vowels: usize,
    last_vowel: bool,
    /// A letter that is not a capital.
    mixed: bool,
    /// Two consonants or two vowels in a row.
    clustered: bool,
}

impl Word {
    /// Syllables added when the word is spoken as letter names, one per letter: all capitals, 2
    /// to 5 letters, and two consonants or two vowels in a row (`ФСБ`, `США`, `FBI`, `CIA`); a
    /// word that alternates them (`NASA`, `НАТО`, `ВУЗ`) reads as a word.
    fn spelled(&self) -> usize {
        if !self.mixed && (2..=5).contains(&self.letters) && self.clustered {
            self.letters - self.vowels
        } else {
            0
        }
    }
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
        let vowel = c.to_lowercase().any(|c| VOWELS.contains(c));
        if vowel {
            self.syllables += 1;
        }
        if c.is_alphabetic() {
            let word = &mut self.word;
            word.clustered |= word.letters > 0 && vowel == word.last_vowel;
            word.letters += 1;
            word.vowels += usize::from(vowel);
            word.last_vowel = vowel;
            word.mixed |= !c.is_uppercase();
            self.lowercase |= c.is_lowercase();
        } else {
            self.spelled += self.word.spelled();
            self.word = Word::default();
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
    /// budgeted.
    fn seconds(&self, language: Language) -> Option<f64> {
        let rate = syllables_per_second(language)?;
        Some(
            self.spoken_syllables() as f64 / rate
                + END_PAUSE * self.ends as f64
                + CLAUSE_PAUSE * self.clauses as f64
                + TAIL,
        )
    }

    /// The vowels and, unless the text is shouted, the letter names of spelled words.
    fn spoken_syllables(&self) -> usize {
        if self.lowercase {
            self.syllables + self.spelled + self.word.spelled()
        } else {
            self.syllables
        }
    }

    fn fits(&self, language: Language) -> bool {
        self.chars <= MAX_TEXT_CHARS
            && self
                .seconds(language)
                .map_or(self.units <= PASS_UNITS, |s| s <= MAX_DURATION_SECS)
    }
}

/// `text`, the sentence to speak (expanded when [`PrepareOptions::expand`] is on), as items within
/// the limits. A part with nothing to say joins the part before it when they fit together, else is
/// dropped. `chars` is the sentence before expansion, if any; a part's source is mapped through it
/// by its share of the characters.
fn cut(text: &str, language: Language, chars: &[Ch], first: bool) -> Vec<Item> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    for part in self::parts(text, language) {
        if text[part.clone()].chars().any(says_something) {
            parts.push(part);
        } else if let Some(last) = parts.last_mut()
            && Measure::of(&text[last.start..part.end]).fits(language)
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
            voice_language: language,
            source: source_at(part.start)..source_at(part.end),
            open: whole && !first,
            whole,
        })
        .collect()
}

/// Byte ranges of `text` that each fit the limits: all of it when it fits, else cut at the last
/// of [`WIDE_END_MARKS`] (with the closing brackets after it) that keeps a part within them, else
/// at the last clause mark, else at the last space, else inside the word.
fn parts(text: &str, language: Language) -> Vec<Range<usize>> {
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
            if !measure.fits(language) {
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
fn group(items: Vec<Item>, pieces: &mut Vec<Piece>) {
    let mut drafts: Vec<Item> = Vec::new();
    let mut items = without_lone_short(items).into_iter().peekable();
    while let Some(item) = items.next() {
        if item.open {
            if let Some(pair) = items.peek().and_then(|next| join(&item, next)) {
                items.next();
                drafts.push(pair);
                continue;
            }
            if items.peek().is_none()
                && let Some(previous) = drafts.last_mut().filter(|draft| draft.open)
                && let Some(longer) = join(previous, &item)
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
                .seconds(draft.language)
                .map(|seconds| seconds.clamp(MIN_DURATION, MAX_DURATION_SECS)),
            text: draft.text,
            language: draft.language,
            voice_language: draft.voice_language,
            paragraph_end: i == last,
            source: draft.source,
        }
    }));
}

/// The items of one paragraph with each [`Item::short`] one joined to the item after it, else
/// to the one before, where they [`merge`].
fn without_lone_short(items: Vec<Item>) -> Vec<Item> {
    let mut kept: Vec<Item> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(last) = kept.last_mut().filter(|last| last.short())
            && let Some(both) = merge(last, &item)
        {
            *last = both;
        } else {
            kept.push(item);
        }
    }
    let mut i = 1;
    while i < kept.len() {
        if kept[i].short()
            && let Some(both) = merge(&kept[i - 1], &kept[i])
        {
            kept[i - 1] = both;
            kept.remove(i);
        } else {
            i += 1;
        }
    }
    kept
}

/// `a` and `b` as one item, when both may join, share a language and fit the limits together.
fn join(a: &Item, b: &Item) -> Option<Item> {
    if !(a.open && b.open) {
        return None;
    }
    merge(a, b)
}

/// `a` and `b` as one item, when they share a language and fit the limits together; it may join
/// a neighbour when both may.
fn merge(a: &Item, b: &Item) -> Option<Item> {
    if a.language != b.language {
        return None;
    }
    let space = match b.text.chars().next() {
        Some(c) if wide(c) || "「『（".contains(c) => "",
        _ => " ",
    };
    let text = format!("{}{space}{}", a.text, b.text);
    let fits = Measure::of(&text).fits(a.language);
    fits.then_some(Item {
        text,
        language: a.language,
        voice_language: a.voice_language,
        source: a.source.start..b.source.end,
        open: a.open && b.open,
        whole: a.whole && b.whole,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::{Unit, Voice};

    pub(crate) const RU: PrepareOptions = PrepareOptions {
        default_language: Language::Ru,
        expand: true,
        portuguese: Portuguese::Brazil,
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
            let budgeted = matches!(piece.language, Language::Ru | Language::Uk | Language::En);
            assert_eq!(piece.duration.is_some(), budgeted, "{piece:?}");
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
    fn budget(syllables: f64, ends: f64, clauses: f64) -> f64 {
        syllables / 5.29 + 0.30 * ends + 0.12 * clauses + 0.45
    }

    #[test]
    fn portuguese_number_words_follow_the_option_and_other_languages_do_not() {
        let said = |text, portuguese, expand| -> String {
            let options = PrepareOptions {
                default_language: Language::Pt,
                expand,
                portuguese,
            };
            let pieces = prepared(text, &options);
            let texts: Vec<_> = pieces.iter().map(|piece| piece.text.as_str()).collect();
            texts.join(" ")
        };
        let portuguese = "A minha irmã Maria tem 16 anos e vive em Lisboa.";
        let spanish = "Mi hermana tiene 16 años y vive en Sevilla con sus hijos.";
        for (variant, words) in [
            (Portuguese::Brazil, "dezesseis"),
            (Portuguese::Portugal, "dezasseis"),
        ] {
            assert_eq!(
                said(portuguese, variant, true),
                portuguese.replace("16", words)
            );
            assert_eq!(said(portuguese, variant, false), portuguese);
            assert_eq!(
                said(spanish, variant, true),
                spanish.replace("16", "dieciséis")
            );
        }
    }

    #[test]
    fn two_paragraphs_pieces_and_budgets() {
        let text = format!("{}\n\n{}", S.join(" "), P2.join(" "));
        let pieces = prepared(&text, &RU);
        let expected = [
            // Syllables per sentence: S 13 38 5 32 24, P2 15 25 8 21.
            (S[0].to_owned(), budget(13.0, 1.0, 0.0), false),
            (format!("{} {}", S[1], S[2]), budget(43.0, 2.0, 2.0), false),
            (format!("{} {}", S[3], S[4]), budget(56.0, 2.0, 2.0), true),
            (
                format!("{} {}", P2[0], P2[1]),
                budget(40.0, 2.0, 1.0),
                false,
            ),
            (format!("{} {}", P2[2], P2[3]), budget(29.0, 2.0, 2.0), true),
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

    #[test]
    fn grouping_and_left_over() {
        let long = |text: &str| text.replace('.', " — это фраза.");
        let cases: [(&str, &[&str]); 6] = [
            ("Раз.", &["Раз."]),
            ("Раз. Два.", &["Раз.", "Два."]),
            ("Раз. Два. Три.", &["Раз.", "Два. Три."]),
            ("Раз. Два. Три. Четыре.", &["Раз.", "Два. Три. Четыре."]),
            (
                "Раз. Два. Три. Четыре. Пять.",
                &["Раз.", "Два. Три.", "Четыре. Пять."],
            ),
            ("Раз.\n\nДва. Три. Четыре.", &["Раз.", "Два. Три. Четыре."]),
        ];
        for (text, expected) in cases {
            let expected: Vec<String> = expected.iter().map(|piece| long(piece)).collect();
            assert_eq!(texts(&prepared(&long(text), &RU)), expected, "{text}");
        }
        let flags: Vec<bool> = prepared(&long("Раз. Два.\n\nТри. Четыре. Пять. Шесть."), &RU)
            .iter()
            .map(|piece| piece.paragraph_end)
            .collect();
        assert_eq!(flags, [false, true, false, true]);
    }

    #[test]
    fn a_short_sentence_joins_a_neighbour_in_its_paragraph() {
        let (a, b, c) = (
            "Это первая длинная фраза.",
            "Это вторая длинная фраза.",
            "Это третья длинная фраза.",
        );
        let cases: [(String, &[&str]); 9] = [
            (
                "Привет! Вот так звучит мой голос.".into(),
                &["Привет! Вот так звучит мой голос."],
            ),
            (format!("{a} Конец."), &["Это первая длинная фраза. Конец."]),
            (
                format!("{a} {b} Да. {c}"),
                &[a, "Это вторая длинная фраза. Да. Это третья длинная фраза."],
            ),
            (
                format!("{a} Да. Нет. {b}"),
                &[a, "Да. Нет. Это вторая длинная фраза."],
            ),
            ("Да. Нет. Ага.".into(), &["Да. Нет. Ага."]),
            (format!("Привет!\n\n{a}"), &["Привет!", a]),
            (format!("{a}\n\nДа.\n\n{b}"), &[a, "Да.", b]),
            (
                format!("Ну и что же? {a}"),
                &["Ну и что же? Это первая длинная фраза."],
            ),
            (format!("Ну и что это? {a}"), &["Ну и что это?", a]),
        ];
        for (text, expected) in cases {
            assert_eq!(texts(&prepared(&text, &RU)), expected, "{text}");
        }
        let pieces = prepared("はい。これは長い文です。", &JA);
        assert_eq!(texts(&pieces), ["はい。これは長い文です。"]);
        let pieces = prepared("そうですね。これは長い文です。", &JA);
        assert_eq!(texts(&pieces), ["そうですね。", "これは長い文です。"]);
        assert_eq!(Measure::of("Ну и что же?").units, SHORT_UNITS);
        assert_eq!(Measure::of("Ну и что это?").units, SHORT_UNITS + 1);
    }

    #[test]
    fn the_first_sentence_is_cut_after_its_first_clause() {
        let cases: [(&str, &[&str]); 21] = [
            (
                "Утром мы проверили новую сборку, и почти все функции заработали без ошибки. Потом все ушли домой.",
                &[
                    "Утром мы проверили новую сборку,",
                    "и почти все функции заработали без ошибки.",
                    "Потом все ушли домой.",
                ],
            ),
            (
                "After a long week of careful testing, the team finally shipped the new version.",
                &[
                    "After a long week of careful testing,",
                    "the team finally shipped the new version.",
                ],
            ),
            (
                "Новая версия приложения — это большой шаг вперёд для всей нашей команды.",
                &[
                    "Новая версия приложения —",
                    "это большой шаг вперёд для всей нашей команды.",
                ],
            ),
            (
                "We checked three things: the cart, the checkout and the emails for buyers.",
                &[
                    "We checked three things:",
                    "the cart, the checkout and the emails for buyers.",
                ],
            ),
            (
                "Утром кто-то из нас проверил новую сборку и почти все функции заработали.",
                &["Утром кто-то из нас проверил новую сборку и почти все функции заработали."],
            ),
            (
                "Да, мы проверили новую сборку и все функции заработали без ошибки.",
                &["Да, мы проверили новую сборку и все функции заработали без ошибки."],
            ),
            (
                "Ну вот, мы проверили новую сборку и все функции заработали без ошибки.",
                &["Ну вот, мы проверили новую сборку и все функции заработали без ошибки."],
            ),
            (
                "Да, когда солнце поднялось над холмами, деревня медленно проснулась и наполнилась голосами.",
                &[
                    "Да, когда солнце поднялось над холмами,",
                    "деревня медленно проснулась и наполнилась голосами.",
                ],
            ),
            (
                "Утром мы проверили, и почти все функции заработали без ошибки.",
                &[
                    "Утром мы проверили,",
                    "и почти все функции заработали без ошибки.",
                ],
            ),
            (
                "Мы долго и очень внимательно проверяли каждую новую страницу большого интернет магазина, а потом ушли домой отдыхать до утра.",
                &[
                    "Мы долго и очень внимательно проверяли каждую новую страницу большого интернет магазина,",
                    "а потом ушли домой отдыхать до утра.",
                ],
            ),
            (
                "Мы долго и очень внимательно проверяли каждую новую страницу большого интернет магазина вчера, а потом ушли домой отдыхать до утра.",
                &[
                    "Мы долго и очень внимательно проверяли каждую новую страницу большого интернет магазина вчера, а потом ушли домой отдыхать до утра.",
                ],
            ),
            (
                "Утром мы проверили новую сборку, и всё сразу заработало хорошо.",
                &["Утром мы проверили новую сборку, и всё сразу заработало хорошо."],
            ),
            (
                "Он сказал «мы придём завтра, если будет хорошая погода» и ушёл домой без лишних слов.",
                &[
                    "Он сказал «мы придём завтра, если будет хорошая погода» и ушёл домой без лишних слов.",
                ],
            ),
            (
                "She wrote “we will come tomorrow, if the weather is good” and left the office early.",
                &[
                    "She wrote “we will come tomorrow, if the weather is good” and left the office early.",
                ],
            ),
            (
                "Новая версия (она вышла вчера, поздно вечером) работает быстрее всех прошлых версий.",
                &[
                    "Новая версия (она вышла вчера, поздно вечером) работает быстрее всех прошлых версий.",
                ],
            ),
            (
                "¿Sabes lo que pasó ayer en la oficina, cuando llegó el nuevo jefe del equipo?",
                &["¿Sabes lo que pasó ayer en la oficina, cuando llegó el nuevo jefe del equipo?"],
            ),
            (
                "Мы ждали 10, 20 или даже 30 гостей на этом большом празднике в субботу.",
                &[
                    "Мы ждали десять, двадцать или даже тридцать гостей на этом большом празднике в субботу.",
                ],
            ),
            (
                "Привет!\n\nУтром мы проверили новую сборку, и почти все функции заработали без ошибки.",
                &[
                    "Привет!",
                    "Утром мы проверили новую сборку, и почти все функции заработали без ошибки.",
                ],
            ),
            (
                "Коли ми закінчили роботу ввечері, усі пішли додому та добре відпочили.",
                &[
                    "Коли ми закінчили роботу ввечері,",
                    "усі пішли додому та добре відпочили.",
                ],
            ),
            (
                "Als wir gestern Abend fertig waren, gingen alle zufrieden nach Hause zurück.",
                &[
                    "Als wir gestern Abend fertig waren,",
                    "gingen alle zufrieden nach Hause zurück.",
                ],
            ),
            (
                "Quand nous avons fini le travail, tout le monde est rentré à la maison.",
                &[
                    "Quand nous avons fini le travail,",
                    "tout le monde est rentré à la maison.",
                ],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(texts(&prepared(text, &RU)), expected, "{text}");
        }
        for (text, head, rest) in [
            (
                "Cuando terminamos el trabajo anoche, todos volvieron a casa muy contentos.",
                "Cuando terminamos el trabajo anoche,",
                "todos volvieron a casa muy contentos.",
            ),
            (
                "Quando abbiamo finito il lavoro ieri, tutti sono tornati a casa contenti.",
                "Quando abbiamo finito il lavoro ieri,",
                "tutti sono tornati a casa contenti.",
            ),
            (
                "Quando terminamos o trabalho ontem, todos voltaram para casa muito felizes.",
                "Quando terminamos o trabalho ontem,",
                "todos voltaram para casa muito felizes.",
            ),
        ] {
            assert_eq!(texts(&prepared(text, &RU)), [head, rest], "{text}");
        }
    }

    #[test]
    fn each_clause_mark_cuts_and_six_words_after_it_are_the_least() {
        let whole = |text| (text, vec![text]);
        let cases = [
            (
                "We tested the new build all morning; nearly every feature worked without errors.",
                vec![
                    "We tested the new build all morning;",
                    "nearly every feature worked without errors.",
                ],
            ),
            (
                "The new version of the app – a big step forward for the whole team.",
                vec![
                    "The new version of the app –",
                    "a big step forward for the whole team.",
                ],
            ),
            (
                "The new version of the app - a big step forward for the whole team.",
                vec![
                    "The new version of the app -",
                    "a big step forward for the whole team.",
                ],
            ),
            whole(
                "Er sagte „wir kommen morgen, wenn das Wetter gut ist“ und ging ohne viele Worte nach Hause.",
            ),
            whole(
                "¡Qué bien salió todo ayer en la oficina, cuando llegó el nuevo jefe del equipo!",
            ),
            (
                "Er sagte „wir kommen“ am Abend, und alle gingen dann sehr zufrieden nach Hause.",
                vec![
                    "Er sagte „wir kommen“ am Abend,",
                    "und alle gingen dann sehr zufrieden nach Hause.",
                ],
            ),
            whole("We checked the new build carefully, and every feature worked fine."),
            (
                "We checked the new build carefully, and every single feature worked fine.",
                vec![
                    "We checked the new build carefully,",
                    "and every single feature worked fine.",
                ],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(texts(&prepared(text, &RU)), expected, "{text}");
        }
    }

    #[test]
    fn the_first_clause_is_a_piece_of_its_own() {
        let text = "Утром мы проверили новую сборку, и почти все функции заработали сразу. Да.\n\nВторой абзац.";
        let pieces = prepared(text, &RU);
        assert_eq!(
            texts(&pieces),
            [
                "Утром мы проверили новую сборку,",
                "и почти все функции заработали сразу. Да.",
                "Второй абзац.",
            ]
        );
        assert_eq!(
            &text[pieces[0].source.clone()],
            "Утром мы проверили новую сборку,"
        );
        assert_eq!(
            &text[pieces[1].source.clone()],
            "и почти все функции заработали сразу. Да."
        );
        let ends: Vec<bool> = pieces.iter().map(|piece| piece.paragraph_end).collect();
        assert_eq!(ends, [false, true, true]);
        assert!((pieces[0].duration.unwrap() - budget(12.0, 0.0, 1.0)).abs() < 1e-9);
        let pieces = prepared("そうですね、これは長い文ですが、まだ続きます。", &JA);
        assert_eq!(pieces.len(), 1);
        let as_written = PrepareOptions {
            expand: false,
            ..RU
        };
        for text in [
            "В среднем 1,5 человека на каждую задачу работали над этим проектом весь год.",
            "About 10,000 people visited the new store during its very first week open.",
        ] {
            assert_eq!(texts(&prepared(text, &as_written)), [text]);
        }
    }

    #[test]
    fn a_short_sentence_stays_alone_when_a_join_is_over_a_limit() {
        let long = format!("{}.", words("встр", 100));
        assert_eq!(long.chars().count(), MAX_TEXT_CHARS);
        let pieces = prepared(&format!("Да. {long}"), &RU);
        assert_eq!(texts(&pieces), ["Да.", long.as_str()]);
        let pieces = prepared(&format!("Вот начало текста. Да. {long}"), &RU);
        assert_eq!(texts(&pieces), ["Вот начало текста. Да.", long.as_str()]);
        let pieces = prepared(&format!("{long} Да. {long}"), &RU);
        assert_eq!(texts(&pieces), [long.as_str(), "Да.", long.as_str()]);
    }

    #[test]
    fn languages_do_not_share_a_piece() {
        let pieces = prepared("Раз. Два. Hello there. Три.", &RU);
        assert_eq!(texts(&pieces), ["Раз. Два.", "Hello there.", "Три."]);
        let languages: Vec<Language> = pieces.iter().map(|piece| piece.language).collect();
        assert_eq!(languages, [Language::Ru, Language::En, Language::Ru]);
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
            let pieces = prepared(&format!("Вот начало текста. {one} {one}"), &RU);
            assert_eq!(
                texts(&pieces),
                ["Вот начало текста.", one.as_str(), one.as_str()]
            );
        }
    }

    #[test]
    fn one_sentence_over_a_limit_is_cut() {
        let (head, long) = (words("слово", 30), vec!["слово"; 30].join(" "));
        let text = format!("Вот начало текста. {head}, {long}; {long}.");
        let pieces = prepared(&text, &RU);
        assert_eq!(
            texts(&pieces),
            [
                "Вот начало текста.".to_owned(),
                format!("{head}, {long};"),
                format!("{long}."),
            ]
        );
        assert!(
            pieces[1..]
                .iter()
                .all(|piece| piece.language == Language::Ru)
        );

        let text = format!("Вот начало текста. {}", sentence(200));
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
        let long = words("встр", 100);
        for tail in ["—", "👍"] {
            let pieces = prepared(&format!("Вот начало текста. {long} {tail}"), &RU);
            assert_eq!(
                texts(&pieces),
                ["Вот начало текста.", long.as_str()],
                "{tail}"
            );
        }
        let pieces = prepared(
            &format!("Вот начало текста. Слово, 👍 {}", "ж".repeat(600)),
            &RU,
        );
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
    fn a_short_form_at_the_text_end_keeps_its_dot() {
        assert_eq!(
            spoken("Мы живём на ул.", Language::Ru),
            "Мы живём на улица."
        );
        assert_eq!(spoken("Ask Mr.", Language::En), "Ask Mister.");
    }

    #[test]
    fn budgets_follow_the_spoken_words() {
        let text = "Телефон стоит 12 500 руб.";
        let pieces = prepared(text, &RU);
        assert_eq!(
            texts(&pieces),
            ["Телефон стоит двенадцать тысяч пятьсот рублей."]
        );
        let written = Measure::of(text).seconds(Language::Ru).unwrap();
        assert!(pieces[0].duration.unwrap() > written + 1.0, "{pieces:?}");
    }

    #[test]
    fn a_spelled_capital_word_gets_its_letter_names() {
        let cases = [
            ("ФСБ и МВД РФ сообщили", 13),
            ("в США", 3),
            ("The FBI said", 6),
            ("вот FBI", 4),
            ("МВД-шник", 4),
            ("NASA said", 4),
            ("НАТО и ВУЗ", 4),
            ("Москва", 2),
            ("Hello", 2),
            ("STOP THE WAR", 3),
            ("Press STOP now", 6),
            ("Я", 1),
            ("I am", 2),
            ("ФСБшник", 1),
            ("РФ и", 3),
            ("БВГДЖ и", 6),
            ("БВГДЖЗ и", 1),
            ("ЮНЕСКО и", 4),
        ];
        for (text, syllables) in cases {
            assert_eq!(Measure::of(text).spoken_syllables(), syllables, "{text:?}");
            assert!(syllables >= Measure::of(text).syllables, "{text:?}");
        }
        let text = "ФСБ и МВД РФ сообщили.";
        let pieces = prepared(text, &RU);
        assert_eq!(texts(&pieces), [text]);
        let vowels =
            Measure::of(text).syllables as f64 / syllables_per_second(Language::Ru).unwrap();
        assert!(
            pieces[0].duration.unwrap() > vowels + END_PAUSE + TAIL + 1.0,
            "{pieces:?}"
        );
    }

    /// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
    #[test]
    fn an_unsure_sentence_has_the_voice_of_the_nearest_sure_one() {
        use Language::{De, En, Es, Other, Ru};
        const DE1: &str = "Die Mannschaft ist sehr gut und hat eine neue Trainerin.";
        const DE2: &str = "Danach war sie wieder in Berlin.";
        const UNSURE: &str = "Angela Merkel besuchte 2019 Frankreichs Hauptstadt Paris.";
        const ES: &str = "La reunión de mañana será en la oficina nueva del centro.";
        const ES_UNSURE: &str = "Ayer compré 7 libros nuevos.";
        const RU1: &str = "Мы закончили большую работу над этим проектом.";
        type Case<'a> = (String, &'a [(Language, Language)]);
        let cases: [Case; 8] = [
            (
                format!("{DE1} {UNSURE} {DE2}"),
                &[(De, De), (Other, De), (De, De)],
            ),
            (format!("{UNSURE} {DE1}"), &[(Other, De), (De, De)]),
            (format!("{DE1}\n\n{UNSURE}"), &[(De, De), (Other, De)]),
            (
                format!("{DE1} {UNSURE} {ES}"),
                &[(De, De), (Other, De), (Es, Es)],
            ),
            (
                format!("{ES} {ES_UNSURE} {DE1}"),
                &[(Es, Es), (Other, Es), (De, De)],
            ),
            (
                format!("{RU1} {DE1} {UNSURE}"),
                &[(Ru, Ru), (De, De), (Other, De)],
            ),
            (UNSURE.to_owned(), &[(Other, Other)]),
            (format!("{UNSURE}\n\n{UNSURE}"), &[(Other, Other); 2]),
        ];
        for (text, expected) in cases {
            for default in [En, Ru] {
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                let pieces = prepared(&text, &options);
                let languages: Vec<_> = (pieces.iter())
                    .map(|piece| (piece.language, piece.voice_language))
                    .collect();
                assert_eq!(languages, expected, "{text:?} {default:?}");
                assert_eq!(
                    texts(&pieces).join(" "),
                    text.replace("\n\n", " "),
                    "the digits stay"
                );
            }
        }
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
        let long = format!("{}。", "あ".repeat(250));
        let pieces = prepared(&long, &JA);
        let lengths: Vec<usize> = pieces.iter().map(|p| p.text.chars().count()).collect();
        assert_eq!(lengths, [100, 100, 51]);
        assert_eq!(texts(&pieces).concat(), long);

        let clause = "これは長い文の一部です、";
        let text = format!("これが始めの文です。{}終わり。", clause.repeat(20));
        let pieces = prepared(&text, &JA);
        assert!(pieces.len() > 3, "{pieces:?}");
        for piece in &pieces[1..pieces.len() - 1] {
            assert!(piece.text.ends_with('、'), "{piece:?}");
            assert_eq!(piece.text.chars().count() % clause.chars().count(), 0);
        }
        assert_eq!(
            texts(&pieces[1..]).concat(),
            &text["これが始めの文です。".len()..]
        );

        let quote = "彼は「はい。」と言った";
        let text = format!("これが始めの文です。{}。", quote.repeat(80));
        let pieces = prepared(&text, &JA);
        assert!(pieces.len() > 3, "{pieces:?}");
        for (i, piece) in pieces[1..pieces.len() - 1].iter().enumerate() {
            assert!(piece.text.ends_with("。」"), "{piece:?}");
            let start = if i == 0 { "彼は「" } else { "と言った" };
            assert!(piece.text.starts_with(start), "{piece:?}");
            assert!(Measure::of(&piece.text).units <= PASS_UNITS, "{piece:?}");
        }
        assert!(pieces.last().unwrap().text.ends_with("と言った。"));
        assert_eq!(
            texts(&pieces[1..]).concat(),
            &text["これが始めの文です。".len()..]
        );
        for unit in ["「ああ。」いい、", "『ああ？』いい、", "（ああ！）いい、"]
        {
            let text = format!("これが始めの文です。{}", unit.repeat(60));
            let pieces = prepared(&text, &JA);
            assert!(pieces.len() > 2, "{pieces:?}");
            let close = unit.chars().nth(4).unwrap();
            for piece in &pieces[1..pieces.len() - 1] {
                assert!(piece.text.ends_with(close), "{piece:?}");
            }
            assert_eq!(
                texts(&pieces[1..]).concat(),
                &text["これが始めの文です。".len()..]
            );
        }

        let digits = prepared(&format!("番号{}。", "７".repeat(300)), &JA);
        assert!(digits.iter().all(|p| p.text.chars().count() <= 100));
    }

    #[test]
    fn german_is_expanded_without_a_budget() {
        let text = "Der Laden hat seit dem 08.12.2026 genau 1.250 Artikel und gibt 12,5 % Rabatt bis 14:30 Uhr.";
        let said = "Der Laden hat seit dem 08.12.2026 genau tausendzweihundertfünfzig Artikel und gibt zwölf Komma fünf Prozent Rabatt bis 14:30 Uhr.";
        for options in [RU, DE] {
            let pieces = prepared(text, &options);
            assert_eq!(texts(&pieces), [said]);
            assert_eq!(
                (pieces[0].language, pieces[0].duration),
                (Language::De, None)
            );
        }
        let pl = "Sklep został otwarty w 2019 roku i szybko stał się popularny w okolicy.";
        let pieces = prepared(pl, &RU);
        assert_eq!(texts(&pieces), [pl]);
        assert_eq!(
            (pieces[0].language, pieces[0].duration),
            (Language::Other, None)
        );
    }

    #[test]
    fn german_paragraph_in_words() {
        let text = "Der Termin ist um 14:30 Uhr im dritten Stock. Bitte überweisen Sie 25,50 € für 1 Person. Der Kurs dauert 6–10 Wochen und ist 120 km entfernt, in der Goethestraße 12 in Berlin.";
        let said = "Der Termin ist um 14:30 Uhr im dritten Stock. Bitte überweisen Sie 25,50 € für 1 Person. Der Kurs dauert sechs bis zehn Wochen und ist hundertzwanzig Kilometer entfernt, in der Goethestraße zwölf in Berlin.";
        let joined = "Der Termin ist am 8. Dezember um 14:30 Uhr im 3. Stock. Bitte überweisen Sie bis zum 15. Januar 25,50 €, d. h. den Betrag für 1 Person.";
        for default in [Language::De, Language::Ru, Language::En] {
            let options = PrepareOptions {
                default_language: default,
                ..RU
            };
            assert_eq!(spoken(text, default), said);
            let pieces = prepared(text, &options);
            let languages: Vec<_> = pieces.iter().map(|piece| piece.language).collect();
            assert_eq!(languages, [Language::De, Language::Other, Language::De]);
            assert!(pieces.iter().all(|piece| piece.duration.is_none()));
            let pieces = prepared(joined, &options);
            assert_eq!(texts(&pieces).join(" "), joined);
            for piece in &pieces {
                assert_eq!(piece.language, Language::Other);
            }
        }
    }

    #[test]
    fn german_and_russian_sentences() {
        let text = "Мы открылись 8 декабря в 10:00. Unser Geschäft hat seit dem 8. Dezember wieder von 10 bis 18 Uhr geöffnet und hat 1.250 Artikel. Заходите.";
        let pieces = prepared(text, &RU);
        assert_eq!(
            texts(&pieces),
            [
                "Мы открылись восьмого декабря в десять часов.",
                "Unser Geschäft hat seit dem 8. Dezember wieder von 10 bis 18 Uhr geöffnet und hat tausendzweihundertfünfzig Artikel.",
                "Заходите."
            ]
        );
        let languages: Vec<Language> = pieces.iter().map(|piece| piece.language).collect();
        assert_eq!(languages, [Language::Ru, Language::De, Language::Ru]);
        assert_eq!(pieces[1].duration, None);
        assert!(pieces[0].duration.is_some() && pieces[2].duration.is_some());
    }

    #[test]
    fn german_expansion_over_the_limit_is_cut() {
        let numbers = ["777.777.777"; 8].join(", ");
        let sentence = format!("Die Zahlen lauten heute: {numbers}.");
        assert!(Measure::of(&sentence).units <= PASS_UNITS);
        let text = format!("Wir haben geöffnet. {sentence}");
        let off = PrepareOptions {
            expand: false,
            ..DE
        };
        assert_eq!(texts(&prepared(&text, &off))[1..], [sentence.as_str()]);
        let pieces = prepared(&text, &DE);
        for piece in &pieces {
            assert_eq!((piece.language, piece.duration), (Language::De, None));
        }
        let n = "siebenhundertsiebenundsiebzig Millionen siebenhundertsiebenundsiebzigtausendsiebenhundertsiebenundsiebzig";
        let pair = format!("{n}, {n},");
        assert_eq!(
            texts(&pieces),
            [
                "Wir haben geöffnet.",
                &format!("Die Zahlen lauten heute: {pair}"),
                &pair,
                &pair,
                &format!("{n}, {n}."),
            ]
        );
    }

    /// The sentences of `text` with `default`, as [`prepare`] cuts them, and their languages.
    fn sentences_of(text: &str, default: Language) -> Vec<(String, Language)> {
        sentences_by(text, default, &expand::JOINS)
    }

    fn sentences_by(
        text: &str,
        default: Language,
        tables: &[(Language, &split::Joins)],
    ) -> Vec<(String, Language)> {
        sentences(&clean::paragraphs(text), default, tables)
            .into_iter()
            .map(|(_, chars, language)| (clean::text(&chars), language))
            .collect()
    }

    /// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
    #[test]
    fn sentences_go_on_only_where_a_join_table_says() {
        use Language::{De, En, Other, Ru};
        type Case<'a> = (&'a str, Language, &'a [(&'a str, Language)]);
        let cases: [Case; 19] = [
            (
                "I am 17. My parents live in Berlin.",
                En,
                &[("I am 17.", Other), ("My parents live in Berlin.", En)],
            ),
            (
                "The car drove at 100 km/h. Then it stopped.",
                En,
                &[("The car drove at 100 km/h.", En), ("Then it stopped.", En)],
            ),
            (
                "I love u. See you tomorrow.",
                En,
                &[("I love u.", En), ("See you tomorrow.", En)],
            ),
            (
                "We need plan b. Then we go home.",
                En,
                &[("We need plan b.", En), ("Then we go home.", En)],
            ),
            (
                "From a to z. Then it was over.",
                En,
                &[("From a to z.", En), ("Then it was over.", En)],
            ),
            (
                "He finished 1. April came soon after that.",
                En,
                &[
                    ("He finished 1.", Other),
                    ("April came soon after that.", En),
                ],
            ),
            (
                "Ему 8. Потом он вырос.",
                Ru,
                &[("Ему 8.", Ru), ("Потом он вырос.", Ru)],
            ),
            (
                "Скорость 60 km/h. Потом мы остановились.",
                Ru,
                &[("Скорость 60 km/h.", Ru), ("Потом мы остановились.", Ru)],
            ),
            (
                "Вариант b. Потом другой.",
                De,
                &[("Вариант b.", Ru), ("Потом другой.", Ru)],
            ),
            (
                "Der Umsatz stieg auf 5 Mio. Im Vorjahr waren es 4 Mio. Das ist ein gutes Ergebnis.",
                De,
                &[
                    ("Der Umsatz stieg auf 5 Mio.", De),
                    ("Im Vorjahr waren es 4 Mio.", De),
                    ("Das ist ein gutes Ergebnis.", De),
                ],
            ),
            (
                "Wir verkaufen Äpfel, Birnen usw. Der nächste Markt ist am Montag.",
                De,
                &[
                    ("Wir verkaufen Äpfel, Birnen usw.", De),
                    ("Der nächste Markt ist am Montag.", De),
                ],
            ),
            (
                "Fahren Sie hier 50 km/h. Danach links abbiegen.",
                De,
                &[
                    ("Fahren Sie hier 50 km/h.", De),
                    ("Danach links abbiegen.", De),
                ],
            ),
            (
                "Ich wohne seit vielen Jahren in Berlin und arbeite dort sehr gern. I am 17. My parents live in London and I visit them every summer.",
                En,
                &[
                    (
                        "Ich wohne seit vielen Jahren in Berlin und arbeite dort sehr gern.",
                        De,
                    ),
                    ("I am 17.", Other),
                    (
                        "My parents live in London and I visit them every summer.",
                        En,
                    ),
                ],
            ),
            (
                "Ab 1. Juli ist alles anders.",
                De,
                &[("Ab 1. Juli ist alles anders.", Other)],
            ),
            (
                "Wir kaufen Obst usw. Gemüse gibt es auch im Laden.",
                De,
                &[
                    ("Wir kaufen Obst usw.", De),
                    ("Gemüse gibt es auch im Laden.", De),
                ],
            ),
            (
                "Wir verkaufen Obst, Gemüse usw. Viele Kunden kommen jeden Tag.",
                De,
                &[
                    ("Wir verkaufen Obst, Gemüse usw.", De),
                    ("Viele Kunden kommen jeden Tag.", De),
                ],
            ),
            (
                "In der Stadt gilt 50 km/h. Viele fahren trotzdem schneller.",
                De,
                &[
                    ("In der Stadt gilt 50 km/h.", De),
                    ("Viele fahren trotzdem schneller.", De),
                ],
            ),
            (
                "Ab 1. Juli ist alles anders.",
                Ru,
                &[("Ab 1.", Other), ("Juli ist alles anders.", En)],
            ),
            (
                "8. Dezember 2026: Wir eröffnen unser neues Geschäft in der Stadt.",
                De,
                &[(
                    "8. Dezember 2026: Wir eröffnen unser neues Geschäft in der Stadt.",
                    Other,
                )],
            ),
        ];
        for (text, default, expected) in cases {
            let expected: Vec<(String, Language)> = expected
                .iter()
                .map(|&(sentence, language)| (sentence.to_owned(), language))
                .collect();
            assert_eq!(sentences_of(text, default), expected, "{text:?}");
        }
        for (text, language) in [
            ("Wir kommen am 8. Dezember 2026 in Berlin an.", Other),
            ("Zu meinem 18. Geburtstag kamen alle meine Freunde.", De),
            ("Wir kaufen z. B. Äpfel und Birnen auf dem Markt.", De),
            ("Das ist d. h. Wichtig für uns alle hier.", De),
            ("Es sind nur 10 Min. Fußweg bis zum Bahnhof.", Other),
            (
                "Wir feiern am 24.12. Geburtstag mit der ganzen Familie.",
                Other,
            ),
            ("Das Büro ist in der Goethestr. 12 in Berlin.", Other),
            ("Wir sehen uns am Fr. Abend im Kino in der Stadt.", De),
            ("Die Schüler der 3. Klasse machen einen Ausflug.", De),
        ] {
            for default in [De, Ru, En] {
                assert_eq!(
                    sentences_of(text, default),
                    [(text.to_owned(), language)],
                    "{text:?} {default:?}"
                );
            }
        }
        for (text, de, ru) in [
            (
                "Der Umsatz lag bei 5 Mio. Euro im letzten Jahr.",
                De,
                [
                    ("Der Umsatz lag bei 5 Mio.", Other),
                    ("Euro im letzten Jahr.", En),
                ],
            ),
            (
                "Rufen Sie uns unter Tel. 030 1234567 an, bitte.",
                Other,
                [
                    ("Rufen Sie uns unter Tel.", En),
                    ("030 1234567 an, bitte.", Other),
                ],
            ),
        ] {
            assert_eq!(sentences_of(text, De), [(text.to_owned(), de)], "{text:?}");
            let ru: Vec<(String, Language)> = ru
                .iter()
                .map(|&(part, language)| (part.to_owned(), language))
                .collect();
            assert_eq!(sentences_of(text, Ru), ru, "{text:?}");
        }
    }

    #[test]
    fn a_join_puts_no_german_word_into_another_language() {
        use Language::{De, En, Fr, Other, Ru, Uk};
        const M: &str = "Wir treffen uns morgen früh mit allen Kollegen aus der Abteilung am 8.";
        const ALL: &[Language] = &[De, Ru, En];
        type Case<'a> = (&'a str, &'a [Language], &'a [(&'a str, Language)]);
        let cases: [Case; 47] = [
            (
                "Our team has 12 people and 3 interns, we meet in room 4. Frau Schmidt leitet das Treffen.",
                ALL,
                &[
                    ("Our team has 12 people and 3 interns,", Other),
                    ("we meet in room 4. Frau Schmidt leitet das Treffen.", Other),
                ],
            ),
            (
                "Der Kunde schrieb uns gestern eine kurze Nachricht. We need 2 more boxes by Friday, ideally 3. Herr Müller hat sofort geantwortet.",
                ALL,
                &[
                    ("Der Kunde schrieb uns gestern eine kurze Nachricht.", De),
                    (
                        "We need 2 more boxes by Friday, ideally 3. Herr Müller hat sofort geantwortet.",
                        Other,
                    ),
                ],
            ),
            (
                "{M} I have 2 dogs and 25 cats and my sister has 3. Hunde haben wir auch noch.",
                ALL,
                &[(
                    "{M} I have 2 dogs and 25 cats and my sister has 3. Hunde haben wir auch noch.",
                    Other,
                )],
            ),
            ("{M} It costs 5 €.", ALL, &[("{M} It costs 5 €.", Other)]),
            ("{M} Buy 3 now.", ALL, &[("{M} Buy 3 now.", Other)]),
            ("{M} Merci 20 fois.", ALL, &[("{M} Merci 20 fois.", Other)]),
            (
                "{M} Gracias 20 veces.",
                ALL,
                &[("{M} Gracias 20 veces.", Other)],
            ),
            (
                "{M} Dziękuję 20 razy.",
                ALL,
                &[("{M} Dziękuję 20 razy.", Other)],
            ),
            (
                "{M} Bedankt 20 keer.",
                ALL,
                &[("{M} Bedankt 20 keer.", Other)],
            ),
            ("{M} OK 25 %.", ALL, &[("{M} OK 25 %.", Other)]),
            ("{M} Total 25 Euro.", ALL, &[("{M} Total 25 Euro.", Other)]),
            (
                "{M} August has 31 days.",
                ALL,
                &[("{M} August has 31 days.", Other)],
            ),
            (
                "{M} My sister is 30.",
                ALL,
                &[("{M} My sister is 30.", Other)],
            ),
            (
                "{M} I have 25 cats.",
                ALL,
                &[("{M} I have 25 cats.", Other)],
            ),
            (
                "{M} My son is 12 years old.",
                ALL,
                &[("{M} My son is 12 years old.", Other)],
            ),
            (
                "{M} Buy 3, get 1 free.",
                ALL,
                &[("{M} Buy 3, get 1 free.", Other)],
            ),
            (
                "{M} Grazie per i 20 euro.",
                ALL,
                &[("{M} Grazie per i 20 euro.", Other)],
            ),
            (
                "Der Umsatz stieg auf 5 Mio. Buy 3 now.",
                ALL,
                &[("Der Umsatz stieg auf 5 Mio. Buy 3 now.", Other)],
            ),
            (
                "Il prezzo è 25 euro per 3. Kinder zahlen nichts.",
                &[De],
                &[("Il prezzo è 25 euro per 3. Kinder zahlen nichts.", Other)],
            ),
            (
                "Il prezzo è 25 euro per 3. Kinder zahlen nichts.",
                &[Ru, En],
                &[
                    ("Il prezzo è 25 euro per 3.", Other),
                    ("Kinder zahlen nichts.", En),
                ],
            ),
            (
                "I am 8. August has 31 days.",
                ALL,
                &[("I am 8. August has 31 days.", Other)],
            ),
            (
                "Seite 12. September starts school for 3 kids.",
                &[De],
                &[("Seite 12. September starts school for 3 kids.", Other)],
            ),
            (
                "Seite 12. September starts school for 3 kids.",
                &[Ru, En],
                &[
                    ("Seite 12.", Other),
                    ("September starts school for three kids.", En),
                ],
            ),
            (
                "I am 25. My sister is 30.",
                ALL,
                &[("I am 25. My sister is 30.", Other)],
            ),
            (
                "Der Zug fährt von Gleis 4. The trip takes 3 hours.",
                ALL,
                &[("Der Zug fährt von Gleis 4. The trip takes 3 hours.", Other)],
            ),
            (
                "Die Konferenz beginnt am 5. We expect 200 guests.",
                ALL,
                &[("Die Konferenz beginnt am 5. We expect 200 guests.", Other)],
            ),
            (
                "{M} Спасибо за 20 долларов.",
                ALL,
                &[("{M}", De), ("Спасибо за двадцать долларов.", Ru)],
            ),
            (
                "{M} Дякуємо за 20 доларів.",
                ALL,
                &[("{M}", De), ("Дякуємо за двадцять доларів.", Uk)],
            ),
            (
                "{M} Please bring 3 copies of the report.",
                ALL,
                &[
                    ("{M}", De),
                    ("Please bring three copies of the report.", En),
                ],
            ),
            (
                "{M} Merci beaucoup pour votre aide précieuse.",
                ALL,
                &[
                    ("{M}", De),
                    ("Merci beaucoup pour votre aide précieuse.", Fr),
                ],
            ),
            (
                "{M} Ευχαριστώ πολύ για όλα.",
                ALL,
                &[("{M} Ευχαριστώ πολύ για όλα.", De)],
            ),
            (
                "Ему 8. Morgen fährt er mit 25 Freunden nach Berlin.",
                ALL,
                &[
                    ("Ему восемь.", Ru),
                    (
                        "Morgen fährt er mit fünfundzwanzig Freunden nach Berlin.",
                        De,
                    ),
                ],
            ),
            (
                "Das kostet ca. 500 €.",
                &[De],
                &[("Das kostet ca. 500 €.", Other)],
            ),
            (
                "Das kostet ca. 500 €.",
                &[Ru, En],
                &[("Das kostet ca.", En), ("five hundred euros.", En)],
            ),
            (
                "Die Reparatur kostet ca. 500 € und dauert zwei Tage.",
                &[De],
                &[(
                    "Die Reparatur kostet circa fünfhundert Euro und dauert zwei Tage.",
                    De,
                )],
            ),
            (
                "Die Reparatur kostet ca. 500 € und dauert zwei Tage.",
                &[Ru, En],
                &[
                    ("Die Reparatur kostet ca.", En),
                    ("500 € und dauert zwei Tage.", Other),
                ],
            ),
            (
                "Wir haben 2 Mrd. Gewinn gemacht.",
                ALL,
                &[("Wir haben zwei Milliarden Gewinn gemacht.", De)],
            ),
            (
                "Der Termin ist am 8. Dezember.",
                &[De],
                &[("Der Termin ist am 8. Dezember.", Other)],
            ),
            (
                "Der Termin ist am 8. Dezember.",
                &[Ru, En],
                &[("Der Termin ist am 8.", Other), ("Dezember.", En)],
            ),
            (
                "Wir sehen uns am 8. Dezember wieder.",
                ALL,
                &[("Wir sehen uns am 8. Dezember wieder.", De)],
            ),
            (
                "Zu meinem 18. Geburtstag kamen 25 Gäste.",
                ALL,
                &[("Zu meinem 18. Geburtstag kamen fünfundzwanzig Gäste.", De)],
            ),
            (
                "Es sind 10 Min. Fußweg.",
                ALL,
                &[("Es sind 10 Min. Fußweg.", Other)],
            ),
            (
                "Am 8. Dezember 2026 kostet das Ticket 1.250 €.",
                ALL,
                &[("Am 8. Dezember 2026 kostet das Ticket 1.250 €.", Other)],
            ),
            (
                "Bitte bringen Sie ggf. Ihre Unterlagen mit.",
                &[De],
                &[("Bitte bringen Sie gegebenenfalls Ihre Unterlagen mit.", De)],
            ),
            (
                "Bitte bringen Sie ggf. Ihre Unterlagen mit.",
                &[Ru, En],
                &[("Bitte bringen Sie ggf.", En), ("Ihre Unterlagen mit.", De)],
            ),
            (
                "Die 2. Bitte des Kunden wurde abgelehnt.",
                &[De],
                &[("Die 2. Bitte des Kunden wurde abgelehnt.", De)],
            ),
            (
                "Die 2. Bitte des Kunden wurde abgelehnt.",
                &[Ru, En],
                &[("Die 2.", Other), ("Bitte des Kunden wurde abgelehnt.", En)],
            ),
        ];
        for (text, defaults, expected) in cases {
            let text = text.replace("{M}", M);
            let expected: Vec<(String, Language)> = expected
                .iter()
                .map(|&(piece, language)| (piece.replace("{M}", M), language))
                .collect();
            for &default in defaults {
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                let said: Vec<(String, Language)> = prepared(&text, &options)
                    .into_iter()
                    .map(|piece| (piece.text, piece.language))
                    .collect();
                assert_eq!(said, expected, "{text:?} {default:?}");
            }
        }
    }

    #[test]
    fn evidence_of_a_part() {
        for (text, evident) in [
            ("Gewinn gemacht.", true),
            ("Спасибо.", true),
            ("Wir haben 2 Mrd.", true),
            ("Geburtstag kamen 25 Gäste.", true),
            ("It costs 5 €.", false),
            ("August has 31 days.", false),
            ("My sister is 30.", false),
            ("Gracias 20 veces.", false),
            ("Es sind 10 Min.", false),
            ("Dezember 2026 kostet es 1.250 €.", false),
            ("Спасибо за 20 долларов.", false),
            ("500 €.", false),
            ("%", false),
            ("€", false),
            ("m²", false),
            ("Alle Angaben in % und ohne Gewähr.", true),
            ("Wir haben heute 5 Kisten gekauft.", true),
            (
                "Wir haben heute 5 Kisten gekauft カタカナカタカナカタカナ.",
                false,
            ),
        ] {
            assert_eq!(super::evident(text, Language::De), evident, "{text:?}");
        }
        assert_eq!(
            language::likely("Wir haben heute 5 Kisten gekauft カタカナカタカナカタカナ."),
            Some(Language::De)
        );
        assert_eq!(language::likely("Спасибо за 20 долларов."), None);
        let near = "Ich bin 30 Jahre alt.";
        assert!(super::evident(near, Language::De));
        assert!(language::over_english(
            near,
            Language::De,
            language::PART_OVER_RIVAL
        ));
        assert!(!language::over_english(near, Language::De, 0.25));
        for (text, language) in [("Es sind 10 Min.", Language::Ru), ("5 €.", Language::En)] {
            assert!(super::evident(text, language), "{text:?}");
        }
    }

    #[test]
    fn only_evident_sentences_with_a_number_get_german_words() {
        use Language::{De, En, Other, Ru};
        const GERMAN: &str = "Wir haben das Lager gestern aufgeräumt und alle Kisten neu sortiert.";
        for english in [
            "Call me after 5 pm.",
            "Meeting at 3 pm.",
            "Back in 10 minutes.",
            "Order now and get 10 % off.",
            "Only 5 left in stock.",
            "See you at 8 pm.",
            "Turn left after 200 meters.",
            "Winter ends in 30 days.",
            "Winner gets 500 dollars.",
        ] {
            for default in [De, Ru, En] {
                let after = format!("{GERMAN} {english}");
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                let pieces: Vec<_> = prepared(&after, &options)
                    .into_iter()
                    .map(|piece| (piece.text, piece.language))
                    .collect();
                assert_eq!(
                    pieces,
                    [(GERMAN.to_owned(), De), (english.to_owned(), Other)],
                    "{default:?}"
                );
                assert_eq!(spoken(&after, default), after);
                assert_eq!(spoken(english, default), english);
                assert_eq!(prepared(english, &options)[0].language, Other);
            }
        }
        assert_eq!(
            sentences_of("Es kostet 25 Euro.", De),
            [("Es kostet 25 Euro.".to_owned(), Other)]
        );
        assert_eq!(
            sentences_of("Das Wetter ist schön.", De),
            [("Das Wetter ist schön.".to_owned(), De)]
        );
        for (text, said) in [
            (
                "Bitte überweisen Sie den Betrag von 25,50 € bis Ende der Woche auf unser Konto.",
                "Bitte überweisen Sie den Betrag von fünfundzwanzig Euro fünfzig bis Ende der Woche auf unser Konto.",
            ),
            (
                "Unser Geschäft hat heute geöffnet und verkauft 40 Sorten frisches Brot.",
                "Unser Geschäft hat heute geöffnet und verkauft vierzig Sorten frisches Brot.",
            ),
            (
                "In unserer Firma arbeiten inzwischen 250 Menschen aus mehr als 30 Ländern.",
                "In unserer Firma arbeiten inzwischen zweihundertfünfzig Menschen aus mehr als dreißig Ländern.",
            ),
        ] {
            for default in [De, Ru, En] {
                assert_eq!(
                    sentences_of(text, default),
                    [(text.to_owned(), De)],
                    "{default:?}"
                );
                assert_eq!(spoken(text, default), said);
            }
        }
    }

    /// Spanish words go only into Spanish-evident sentences: sentences in another language with
    /// numbers, before and after a Spanish one, stay as written whatever the default.
    #[test]
    fn only_evident_sentences_with_a_number_get_spanish_words() {
        use Language::{De, En, Es, Ru};
        const SPANISH: &str = "La inflación fue del 2,5 % este año y los precios suben.";
        const SAID: &str =
            "La inflación fue del dos coma cinco por ciento este año y los precios suben.";
        for foreign in [
            "Turn left after 200 meters.",
            "We sold 21 cars in 2024 for 12,500 dollars.",
            "The price is 2 € per kilo.",
            "It costs $20 and takes 45 min.",
            "Order now and get 10 % off.",
            "Es kostet 25 Euro und dauert 3 Stunden.",
            "Le train part à 18 h 30 et coûte 12,50 €.",
            "Nous avons 21 filles et 80 garçons.",
            "Il y a 350 places dans le stade.",
            "Le prix a augmenté de 15 % en 2025.",
            "Il treno parte alle 18:30 e costa 12,50 €.",
            "Abbiamo venduto 200 auto nel 2024.",
            "Il prezzo è salito del 15 % nel 2025.",
            "O comboio parte às 18:30 e custa 12,50 €.",
            "Temos 21 alunos e 3 professores.",
            "O preço subiu 15 % em 2025.",
        ] {
            for default in [Es, En, De, Ru] {
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                for text in [
                    format!("{SPANISH} {foreign}"),
                    format!("{foreign} {SPANISH}"),
                ] {
                    let spanish: Vec<_> = prepared(&text, &options)
                        .into_iter()
                        .filter(|piece| piece.language == Es)
                        .map(|piece| piece.text)
                        .collect();
                    assert_eq!(spanish, [SAID], "{text} {default:?}");
                }
                let alone = prepared(foreign, &options);
                assert!(alone.iter().all(|piece| piece.language != Es), "{foreign}");
            }
        }
    }

    /// A Spanish sentence goes on after its short forms, a German one after its own.
    #[test]
    fn spanish_sentences_go_on_after_their_short_forms() {
        use Language::{De, Es};
        for (text, said) in [
            (
                "El Sr. García llega mañana.",
                "El señor García llega mañana.",
            ),
            (
                "Este verano viajamos a EE. UU. con toda la familia.",
                "Este verano viajamos a Estados Unidos con toda la familia.",
            ),
            (
                "Vinieron aprox. 20 personas a la fiesta de la empresa.",
                "Vinieron aproximadamente veinte personas a la fiesta de la empresa.",
            ),
            (
                "Por favor, lea la pág. 12 del libro antes de la clase.",
                "Por favor, lea la página doce del libro antes de la clase.",
            ),
        ] {
            assert_eq!(sentences_of(text, Es), [(text.to_owned(), Es)]);
            assert_eq!(spoken(text, Es), said);
        }
        assert_eq!(
            sentences_of("Viajamos a EE. UU. Luego volvimos a casa.", Es),
            [
                ("Viajamos a EE. UU.".to_owned(), Es),
                ("Luego volvimos a casa.".to_owned(), Es),
            ]
        );
        let german = "Sie erreichen unser Büro jederzeit unter der Tel. 030 1234567 am Vormittag.";
        let spanish = "Llame a nuestra oficina al tel. 912 345 678 por la mañana.";
        for default in [De, Es] {
            assert_eq!(sentences_of(german, default), [(german.to_owned(), De)]);
            assert_eq!(sentences_of(spanish, default), [(spanish.to_owned(), Es)]);
        }
        assert_eq!(
            spoken(spanish, Es),
            "Llame a nuestra oficina al teléfono nueve uno dos, tres cuatro cinco, seis siete ocho \
             por la mañana."
        );
    }

    /// Short Spanish sentences with a number that the detector does not rate Spanish over English
    /// by the evidence margin stay as written (known ceiling).
    #[test]
    fn short_spanish_sentences_with_a_number_may_lack_evidence() {
        use Language::{Es, Other};
        for text in ["Ayer compré 7 libros nuevos.", "Mi maleta pesa solo 5 kg."] {
            assert_eq!(sentences_of(text, Es), [(text.to_owned(), Other)]);
            assert_eq!(spoken(text, Es), text);
        }
        for text in [
            "En Barcelona hace 25 °C y en Sevilla 30 °C.",
            "Plaza Mayor 5, Madrid.",
            "Real Madrid 3, Barcelona 1.",
        ] {
            assert_eq!(sentences_of(text, Es), [(text.to_owned(), Other)]);
            assert_eq!(spoken(text, Es), text);
        }
        let text = "Mañana tendremos 25 °C en Sevilla.";
        assert_eq!(sentences_of(text, Es), [(text.to_owned(), Es)]);
        assert_eq!(
            spoken(text, Es),
            "Mañana tendremos veinticinco grados en Sevilla."
        );
    }

    /// Italian words go only into Italian-evident sentences: sentences in another language with
    /// numbers, before and after an Italian one, stay as written whatever the default.
    #[test]
    fn only_evident_sentences_with_a_number_get_italian_words() {
        use Language::{De, En, Es, It, Ru};
        const ITALIAN: &str = "Il treno parte alle 18:30 e costa 12,50 €.";
        const SAID: &str = "Il treno parte alle diciotto e trenta e costa dodici euro e cinquanta.";
        for foreign in [
            "Turn left after 200 meters.",
            "We sold 21 cars in 2024 for 12,500 dollars.",
            "It costs $20 and takes 45 min.",
            "Es kostet 25 Euro und dauert 3 Stunden.",
            "La inflación fue del 2,5 % este año y los precios suben.",
            "El tren sale a las 18:30 y cuesta 12,50 €.",
            "Le train part à 18 h 30 et coûte 12,50 €.",
            "Il y a 350 places dans le stade.",
            "Temos 21 alunos e 3 professores.",
        ] {
            for default in [It, Es, En, De, Ru] {
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                for text in [
                    format!("{ITALIAN} {foreign}"),
                    format!("{foreign} {ITALIAN}"),
                ] {
                    let italian: Vec<_> = prepared(&text, &options)
                        .into_iter()
                        .filter(|piece| piece.language == It)
                        .map(|piece| piece.text)
                        .collect();
                    assert_eq!(italian, [SAID], "{text} {default:?}");
                }
                let alone = prepared(foreign, &options);
                assert!(alone.iter().all(|piece| piece.language != It), "{foreign}");
            }
        }
    }

    /// An Italian sentence goes on after its short forms, not after "ecc." before a capital.
    #[test]
    fn italian_sentences_go_on_after_their_short_forms() {
        use Language::It;
        for (text, said) in [
            (
                "Il sig. Rossi arriva domani mattina con il treno delle nove.",
                "Il signor Rossi arriva domani mattina con il treno delle nove.",
            ),
            (
                "Il dott. Ferri lavora in questo ospedale da molti anni.",
                "Il dottor Ferri lavora in questo ospedale da molti anni.",
            ),
            (
                "Per favore, leggete la pag. 12 del libro prima della lezione.",
                "Per favore, leggete la pagina dodici del libro prima della lezione.",
            ),
        ] {
            assert_eq!(sentences_of(text, It), [(text.to_owned(), It)]);
            assert_eq!(spoken(text, It), said);
        }
        assert_eq!(
            sentences_of(
                "Abbiamo comprato pane, latte ecc. Poi siamo tornati a casa.",
                It
            ),
            [
                ("Abbiamo comprato pane, latte ecc.".to_owned(), It),
                ("Poi siamo tornati a casa.".to_owned(), It),
            ]
        );
    }

    /// Short Italian sentences with a number that the detector does not rate Italian over each
    /// rival by the evidence margin stay as written (known ceiling).
    #[test]
    fn short_italian_sentences_with_a_number_may_lack_evidence() {
        use Language::{It, Other};
        for text in [
            "Ieri ho comprato 7 libri nuovi.",
            "L'azienda ha ormai 1.250 dipendenti.",
            "La fiera dura dal 5 al 10 maggio.",
        ] {
            assert_eq!(sentences_of(text, It), [(text.to_owned(), Other)]);
            assert_eq!(spoken(text, It), text);
        }
        let text = "Il libro costa solo 12,50 €.";
        assert_eq!(sentences_of(text, It), [(text.to_owned(), It)]);
        assert_eq!(
            spoken(text, It),
            "Il libro costa solo dodici euro e cinquanta."
        );
    }

    /// Known ceilings with an Italian default: a Latin sentence, and a Portuguese one on which the
    /// detector rates Italian over Portuguese, get Italian words. Other Portuguese beats Italian
    /// (a rival) and stays as written.
    #[test]
    fn italian_default_ceilings() {
        use Language::It;
        for (text, said) in [
            (
                "O museu abre às 10 h e custa 15 €.",
                "O museu abre às dieci ore e custa quindici euro.",
            ),
            (
                "O comboio parte às 18:30 e custa 12,50 €.",
                "O comboio parte às 18:30 e custa 12,50 €.",
            ),
            ("A loja fecha às 21:00.", "A loja fecha às 21:00."),
            (
                "Roma condita est anno 753 ante Christum.",
                "Roma condita est anno settecentocinquantatré ante Christum.",
            ),
        ] {
            assert_eq!(spoken(text, It), said);
        }
    }

    /// A Russian or Ukrainian sentence joined to a Spanish or German one after a short form, and a
    /// number next to a word of another script, stay as written; Greek "μ" / "Ω" typed as units
    /// are no such letter.
    #[test]
    fn a_number_near_another_script_stays_as_written() {
        use Language::{De, En, Es, Ru};
        for text in [
            "Встреча в 2020 г. La reunión fue el 5 de mayo de 2020 en Madrid.",
            "Купил 3 кг яблок и т. д. Compré 3 kg de manzanas y 2 litros de leche.",
            "Зарплата 100 тыс. La empresa pagó 3.000 euros a cada empleado.",
            "Компания заработала $5 млн. La empresa ganó 3 millones de euros en 2024.",
            "Компанія заробила 5 млн. La empresa ganó 3 millones de euros en 2024.",
            "El símbolo π vale 3,14.",
            "Модель BMW 3 GT стоит дорого и т. д. Das neue Auto gefällt unserer Familie sehr gut.",
            "Wir haben in Москва 3 Tage verbracht.",
            "Wir kaufen heute 3 кг Äpfel auf dem Markt.",
            "Купил 3 кг яблок и т. д. Ich kaufte 3 kg Äpfel und 2 Liter Milch.",
            "Зарплата 100 тыс. Die Firma zahlte 3.000 Euro an jeden Mitarbeiter.",
        ] {
            for default in [Ru, En, Es, De] {
                assert_eq!(spoken(text, default), text, "{default:?}");
            }
        }
        assert_eq!(
            spoken("La 2.ª edición reunió a 15.000 asistentes.", Es),
            "La segunda edición reunió a quince mil asistentes."
        );
        assert_eq!(
            spoken(
                "La dosis diaria recomendada es de 50 μg para los adultos.",
                Es
            ),
            "La dosis diaria recomendada es de cincuenta μg para los adultos."
        );
        assert_eq!(
            spoken(
                "La resistencia del circuito es de 5 Ω y la corriente es baja.",
                Es
            ),
            "La resistencia del circuito es de cinco Ω y la corriente es baja."
        );
        assert_eq!(
            spoken("Der Wirkstoff wird mit 50 μg am Tag dosiert.", De),
            "Der Wirkstoff wird mit fünfzig μg am Tag dosiert."
        );
    }

    /// One quoted word or name of another script does not cost a sentence its language.
    #[test]
    fn a_quoted_word_of_another_script_keeps_the_language() {
        use Language::{De, En, Es, Ru};
        for (text, said) in [
            (
                "Die Zahl π ist ungefähr 3,14.",
                "Die Zahl π ist ungefähr drei Komma eins vier.",
            ),
            (
                "Das Wort «мир» hat 3 Buchstaben.",
                "Das Wort «мир» hat drei Buchstaben.",
            ),
            (
                "Die Stadt Қарағанды hat 500.000 Einwohner.",
                "Die Stadt Қарағанды hat fünfhunderttausend Einwohner.",
            ),
            (
                "Der Name 김민준 hat 3 Silben und klingt schön.",
                "Der Name 김민준 hat drei Silben und klingt schön.",
            ),
            (
                "La palabra «мир» tiene 3 letras.",
                "La palabra «мир» tiene tres letras.",
            ),
        ] {
            for default in [Ru, En, Es, De] {
                assert_eq!(spoken(text, default), said, "{default:?}");
            }
        }
    }

    /// English that the detector rates German has no sign of German: no German number words,
    /// alone or after a German sentence.
    #[test]
    fn english_without_a_sign_of_german_gets_no_german_words() {
        use Language::{De, En, Ru};
        for text in [
            "Water freezes under 32 Fahrenheit.",
            "Internet users reached 5 billion.",
            "Garden center sells 40 kinds.",
            "Newer version needs 16 GB.",
            "Der Spiegel and Die Zeit have 5 million readers.",
            "Von der Leyen received 5 votes.",
        ] {
            assert!(!super::evident(text, De), "{text}");
            for before in ["", "Der Umsatz stieg auf 5 Mio. "] {
                for default in [De, Ru, En] {
                    let whole = format!("{before}{text}");
                    assert!(
                        sentences_of(&whole, default)
                            .iter()
                            .all(|(said, own)| *own != De || !said.contains(text)),
                        "{whole} {default:?}"
                    );
                }
            }
        }
        for text in [
            "Restlaufzeit 20 Minuten.",
            "Regen, Wind, 12 Grad.",
            "Polizei stoppt Fahrer mit 180 km/h.",
        ] {
            assert!(super::evident(text, De), "{text}");
        }
    }

    /// A part of one or two words may take the sign of German from its whole sentence, a longer
    /// one may not.
    #[test]
    fn a_short_part_takes_the_sign_from_its_sentence() {
        use Language::De;
        let whole = "Der 3. Oktober ist ein Feiertag.";
        assert!(super::evident_in("Der 3.", whole, De));
        assert!(!super::evident("Der 3.", De));
        assert!(!super::evident_in("Der 3.", "Der 3. Winter", De));
        assert!(!super::evident_in(
            "Water freezes under 32 Fahrenheit.",
            whole,
            De
        ));
        for (part, evident) in [
            ("Kinderbetten 40.", true),
            ("Kinderbetten Kinderbetten Kinderbetten 40.", false),
        ] {
            assert!(language::beats(
                part,
                De,
                Language::En,
                language::PART_OVER_RIVAL
            ));
            assert_eq!(super::evident_in(part, whole, De), evident, "{part}");
        }
    }

    /// Known ceilings with a Spanish default: a Spanish first word, Spanish names that leave German
    /// words looking Spanish and Esperanto give the sentence Spanish words. Catalan after a Spanish
    /// sentence and Galician are not Spanish-evident (a Romance rival beats Spanish on them) and
    /// stay as written.
    #[test]
    fn spanish_default_ceilings() {
        use Language::Es;
        assert_eq!(spoken("Begoña has 3 kids.", Es), "Begoña has tres kids.");
        assert_eq!(
            spoken(
                "Me llamo Carlos y tengo 30 años. La botiga tanca a les 19:30.",
                Es
            ),
            "Me llamo Carlos y tengo treinta años. La botiga tanca a les 19:30."
        );
        assert_eq!(
            spoken("A tenda pecha ás 19:30.", Es),
            "A tenda pecha ás 19:30."
        );
        assert_eq!(
            spoken("La trajno foriras je la 18:30 de la centra stacidomo.", Es),
            "La trajno foriras je la dieciocho treinta de la centra stacidomo."
        );
        assert_eq!(
            spoken("Die Casa de los Tiros liegt 200 m von der Plaza Nueva.", Es),
            "Die Casa de los Tiros liegt doscientos metros von der Plaza Nueva."
        );
    }

    /// French words go only into French-evident sentences: sentences in another language with
    /// numbers, before and after a French one, stay as written whatever the default.
    #[test]
    fn only_evident_sentences_with_a_number_get_french_words() {
        use Language::{De, En, Es, Fr, Ru};
        const FRENCH: &str = "Le train part à 18 h 30 et coûte 12,50 €.";
        const SAID: &str = "Le train part à dix-huit heures trente et coûte douze euros cinquante.";
        for foreign in [
            "Turn left after 200 meters.",
            "We sold 21 cars in 2024 for 12,500 dollars.",
            "The price is 2 € per kilo.",
            "Es kostet 25 Euro und dauert 3 Stunden.",
            "La inflación fue del 2,5 % este año y los precios suben.",
            "El tren sale a las 18:30 y cuesta 12,50 €.",
            "Il treno parte alle 18:30 e costa 12,50 €.",
            "Abbiamo venduto 200 auto nel 2024.",
            "O comboio parte às 18:30 e custa 12,50 €.",
            "Temos 21 alunos e 3 professores.",
        ] {
            for default in [Fr, En, De, Es, Ru] {
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                for text in [format!("{FRENCH} {foreign}"), format!("{foreign} {FRENCH}")] {
                    let french: Vec<_> = prepared(&text, &options)
                        .into_iter()
                        .filter(|piece| piece.language == Fr)
                        .map(|piece| piece.text)
                        .collect();
                    assert_eq!(french, [SAID], "{text} {default:?}");
                }
                let alone = prepared(foreign, &options);
                assert!(alone.iter().all(|piece| piece.language != Fr), "{foreign}");
            }
        }
    }

    /// A French sentence goes on after its short forms; "etc." closes one.
    #[test]
    fn french_sentences_go_on_after_their_short_forms() {
        use Language::Fr;
        for (text, said) in [
            (
                "Il y avait env. 300 personnes à la fête de l'entreprise hier soir.",
                "Il y avait environ trois cents personnes à la fête de l'entreprise hier soir.",
            ),
            (
                "La ville fut fondée en 52 av. J.-C. par les Romains.",
                "La ville fut fondée en cinquante-deux avant Jésus-Christ par les Romains.",
            ),
        ] {
            assert_eq!(sentences_of(text, Fr), [(text.to_owned(), Fr)]);
            assert_eq!(spoken(text, Fr), said);
        }
        assert_eq!(
            sentences_of(
                "On achète des fruits, du pain, etc. Puis on rentre à la maison.",
                Fr
            ),
            [
                ("On achète des fruits, du pain, etc.".to_owned(), Fr),
                ("Puis on rentre à la maison.".to_owned(), Fr),
            ]
        );
    }

    /// French sentences with a number that the detector does not rate French over a rival by the
    /// evidence margin stay as written (known ceiling), also when a short part before a short form
    /// lacks it.
    #[test]
    fn short_french_sentences_with_a_number_may_lack_evidence() {
        use Language::{Fr, Other};
        for text in [
            "Ce roman fait 200 pages.",
            "Le bus met 45 min pour arriver.",
            "J'habite au 12 av. Victor-Hugo depuis le début de l'année dernière.",
        ] {
            assert_eq!(sentences_of(text, Fr), [(text.to_owned(), Other)]);
            assert_eq!(spoken(text, Fr), text);
        }
    }

    /// Known ceilings: an English sentence the detector takes for French, also against English
    /// alone (0.5, over the rival bar), gets French words under every default; Catalan after a
    /// French sentence gets French words.
    #[test]
    fn french_ceilings() {
        use Language::{De, En, Es, Fr, It, Pt, Ru, Uk};
        for default in [En, Fr, Es, It, Pt, De, Ru, Uk] {
            assert_eq!(
                spoken("Our sales grew by 12 percent in 2025.", default),
                "Our sales grew by douze percent in deux mille vingt-cinq.",
                "{default:?}"
            );
        }
        assert_eq!(
            spoken(
                "Le train part à 18 h 30 et coûte 12,50 €. El partit comença a les 20:00.",
                Fr
            ),
            "Le train part à dix-huit heures trente et coûte douze euros cinquante. El partit \
             comença a les vingt heures."
        );
    }

    /// German needs to beat English only: German that does not beat Spanish keeps its German
    /// label and words whatever the default.
    #[test]
    fn german_beats_english_only() {
        use Language::{De, En, Ru, Uk};
        for default in [De, En, Ru, Uk] {
            let text = "Der 3. Oktober ist ein Feiertag.";
            assert_eq!(sentences_of(text, default), [(text.to_owned(), De)]);
        }
        let text = "Das dauert 10 Min.";
        assert_eq!(sentences_of(text, De), [(text.to_owned(), De)]);
        assert_eq!(spoken(text, De), "Das dauert zehn Minuten.");
        assert_eq!(
            spoken(
                "Der Umsatz stieg auf 5 Mio. Im Vorjahr waren es 4 Mio. Das ist ein gutes Ergebnis.",
                De
            ),
            "Der Umsatz stieg auf fünf Millionen. Im Vorjahr waren es vier Millionen. Das ist ein \
             gutes Ergebnis."
        );
    }

    /// Names are not evidence for Spanish: a German or English sentence with Spanish names, or in
    /// Title Case, gets no Spanish words whatever the default, while Spanish sentences with names,
    /// in capitals or after "¿" still get Spanish words.
    #[test]
    fn names_are_not_evidence_for_spanish() {
        use Language::{De, En, Es, Ru};
        for (text, english) in [
            (
                "Die Plaza de España ist 5 km vom Hotel Reina Victoria entfernt.",
                None,
            ),
            ("Im Restaurante El Rincón de Pepe zahlten wir 85 €.", None),
            (
                "The Plaza de España is 5 km from the Hotel Reina Victoria.",
                Some("The Plaza de España is five kilometres from the Hotel Reina Victoria."),
            ),
            (
                "El Niño brought 30 % more rain to Los Andes in 1998.",
                Some(
                    "El Niño brought thirty percent more rain to Los Andes in nineteen \
                     ninety-eight.",
                ),
            ),
        ] {
            for default in [Es, De, En, Ru] {
                let options = PrepareOptions {
                    default_language: default,
                    ..RU
                };
                assert!(
                    prepared(text, &options)
                        .iter()
                        .all(|piece| piece.language != Es),
                    "{text} {default:?}"
                );
                let said = english
                    .filter(|_| matches!(default, En | Ru))
                    .unwrap_or(text);
                assert_eq!(spoken(text, default), said, "{default:?}");
            }
        }
        let spanish = [
            "cuarenta", "mil", "setenta", "nueve", "ochenta", "cinco", "tres", "quince",
        ];
        for text in [
            "Del Mar Racetrack Draws 40.000 Fans.",
            "La Quinta Inn Rooms From 79 $.",
            "Los Angeles: Die Stadt Hat 4 Mio. Einwohner.",
            "La Palma Hat 85.000 Einwohner Und 3 Vulkane.",
            "El Paso Police Report 15 % Drop In Crime.",
        ] {
            for default in [Es, De, En, Ru] {
                for text in [text.to_owned(), format!("Luego nos fuimos a casa. {text}")] {
                    let said = spoken(&text, default);
                    assert!(
                        !said.split_whitespace().any(|word| spanish.contains(&word)),
                        "{text} {default:?}: {said}"
                    );
                }
            }
        }
        assert_eq!(spoken("Precio: 25 €", Es), "Precio: 25 €");
        for (text, said) in [
            (
                "El Sr. García pagó 85 € en Madrid.",
                "El señor García pagó ochenta y cinco euros en Madrid.",
            ),
            (
                "José Luis García, 45 años.",
                "José Luis García, cuarenta y cinco años.",
            ),
            (
                "¿Cuánto cuesta? Cuesta 12,50 € en Zara.",
                "¿Cuánto cuesta? Cuesta doce euros con cincuenta en Zara.",
            ),
            (
                "EL TREN SALE A LAS 18:30 Y CUESTA 12,50 €.",
                "EL TREN SALE A LAS dieciocho treinta Y CUESTA doce euros con cincuenta.",
            ),
        ] {
            assert_eq!(spoken(text, Es), said);
        }
        assert_eq!(
            super::without_names("¿Dónde está la Plaza Mayor? ONU 5"),
            "¿Dónde está la ONU 5"
        );
        assert_eq!(super::without_names("« 1. El Sr. García"), "« 1. El");
    }

    /// A number gets a table's words only where its language beats each of its rivals alone:
    /// Spanish beats English and German, German beats English only. German words read as Spanish
    /// with a Spanish default stay as written; German that does not beat Spanish is still German.
    #[test]
    fn evidence_beats_each_rival() {
        use Language::{De, Es, Other};
        for (text, language, evident) in [
            (
                "La inflación fue del 2,5 % este año y los precios suben.",
                Es,
                true,
            ),
            ("Der Umsatz stieg auf 5 Mio.", De, true),
            ("für 1 €", Es, false),
            ("Im Vorjahr waren es 4 Mio.", De, true),
            ("Das dauert 10 Min.", De, true),
        ] {
            assert_eq!(super::evident(text, language), evident, "{text:?}");
        }
        assert!(language::over_english(
            "für 1 €",
            Es,
            language::PART_OVER_RIVAL
        ));
        assert!(!language::beats(
            "für 1 €",
            Es,
            De,
            language::PART_OVER_RIVAL
        ));
        assert_eq!(sentences_of("für 1 €", Es), [("für 1 €".to_owned(), Other)]);
        assert_eq!(spoken("für 1 €", Es), "für 1 €");
    }

    /// Each table's joins are judged on their own: text in one table's language reads as with
    /// that table alone, and a join is kept in a language only where the joined text is in it.
    #[test]
    fn each_table_joins_on_its_own() {
        use Language::{De, Es, Other};
        let only = |language: Language| -> Vec<(Language, &split::Joins)> {
            expand::JOINS
                .iter()
                .filter(|(own, _)| *own == language)
                .copied()
                .collect()
        };
        let german_paragraph = "Unser Büro ist unter Tel. 030 1234567 erreichbar. Herr Dr. Weber \
                                kommt um 9 Uhr. Es kostet ca. 20 Euro.";
        let spanish_paragraph = "La oficina abre a las 9:00. El Sr. García atiende al tel. \
                                 912 345 678 por la mañana. Cuesta aprox. 20 euros.";
        type Case<'a> = (&'a str, Language, &'a [(&'a str, Language)]);
        let cases: [Case; 11] = [
            (
                "Unter Tel. 030 1234567 erfahren Sie mehr über die 5 Mill. Euro Förderung.",
                De,
                &[
                    (
                        "Unter Tel. 030 1234567 erfahren Sie mehr über die 5 Mill.",
                        De,
                    ),
                    ("Euro Förderung.", De),
                ],
            ),
            (
                "Die Stadt wurde 500 n. Chr. gegründet und hat ca. 20 Tsd. Einwohner.",
                De,
                &[
                    ("Die Stadt wurde 500 n.", De),
                    ("Chr. gegründet und hat ca. 20 Tsd. Einwohner.", Other),
                ],
            ),
            (
                "Das Projekt kostet 4 Mill. Euro bzw. 5 Mill. Franken.",
                De,
                &[
                    ("Das Projekt kostet 4 Mill.", Other),
                    ("Euro bzw. 5 Mill.", Other),
                    ("Franken.", De),
                ],
            ),
            (
                "Die Kosten betragen 2 Mill. Euro, mehr unter Tel. 030 123456.",
                De,
                &[
                    ("Die Kosten betragen 2 Mill.", De),
                    ("Euro, mehr unter Tel. 030 123456.", Other),
                ],
            ),
            (
                "El viaje dura 12 h. Luego nos recoge el Sr. García en la estación.",
                Es,
                &[
                    ("El viaje dura 12 h.", Other),
                    ("Luego nos recoge el Sr. García en la estación.", Es),
                ],
            ),
            (
                "Tardamos 45 min. Después llegó la Sra. López con las maletas.",
                Es,
                &[
                    ("Tardamos 45 min.", Other),
                    ("Después llegó la Sra. López con las maletas.", Es),
                ],
            ),
            (
                german_paragraph,
                De,
                &[
                    ("Unser Büro ist unter Tel. 030 1234567 erreichbar.", De),
                    ("Herr Dr. Weber kommt um 9 Uhr.", De),
                    ("Es kostet ca. 20 Euro.", Other),
                ],
            ),
            (
                spanish_paragraph,
                Es,
                &[
                    ("La oficina abre a las 9:00.", Es),
                    (
                        "El Sr. García atiende al tel. 912 345 678 por la mañana.",
                        Es,
                    ),
                    ("Cuesta aprox. 20 euros.", Other),
                ],
            ),
            (
                "Rufen Sie uns unter Tel. 030 1234567 an. Llame al tel. 912 345 678 y pregunte \
                 por el Sr. García.",
                De,
                &[
                    ("Rufen Sie uns unter Tel. 030 1234567 an.", Other),
                    (
                        "Llame al tel. 912 345 678 y pregunte por el Sr. García.",
                        Es,
                    ),
                ],
            ),
            (
                "Hotline Tel. 030 1234567.",
                De,
                &[("Hotline Tel. 030 1234567.", Other)],
            ),
            (
                "Hotline Tel. 030 1234567.",
                Es,
                &[("Hotline Tel. 030 1234567.", Other)],
            ),
        ];
        for (text, default, expected) in cases {
            let expected: Vec<(String, Language)> = expected
                .iter()
                .map(|&(sentence, language)| (sentence.to_owned(), language))
                .collect();
            assert_eq!(sentences_of(text, default), expected, "{text:?}");
        }
        for (text, language) in [
            (cases[0].0, De),
            (cases[1].0, De),
            (cases[2].0, De),
            (cases[3].0, De),
            (german_paragraph, De),
            ("Hotline Tel. 030 1234567.", De),
            (cases[4].0, Es),
            (cases[5].0, Es),
            (spanish_paragraph, Es),
        ] {
            assert_eq!(
                sentences_of(text, language),
                sentences_by(text, language, &only(language)),
                "{text:?}"
            );
        }
        for (text, default, said) in [
            (
                cases[0].0,
                De,
                "Unter Telefon null drei null, eins zwei drei vier fünf sechs sieben erfahren Sie \
                 mehr über die fünf Mill. Euro Förderung.",
            ),
            (
                cases[0].0,
                Es,
                "Unter Telefon null drei null, eins zwei drei vier fünf sechs sieben erfahren Sie \
                 mehr über die fünf Mill. Euro Förderung.",
            ),
            (
                cases[4].0,
                Es,
                "El viaje dura 12 h. Luego nos recoge el señor García en la estación.",
            ),
            (
                cases[5].0,
                Es,
                "Tardamos 45 min. Después llegó la señora López con las maletas.",
            ),
            (
                cases[8].0,
                Es,
                "Rufen Sie uns unter Tel. 030 1234567 an. Llame al teléfono nueve uno dos, tres \
                 cuatro cinco, seis siete ocho y pregunte por el señor García.",
            ),
        ] {
            assert_eq!(spoken(text, default), said, "{text:?} {default:?}");
        }
        assert_eq!(
            sentences_of(cases[2].0, Es),
            [
                ("Das Projekt kostet 4 Mill. Euro bzw.".to_owned(), Other),
                ("5 Mill. Franken.".to_owned(), Other),
            ]
        );
        assert_eq!(
            sentences_of(cases[3].0, Es),
            [(cases[3].0.to_owned(), Other)]
        );
        let text = "Son 2 h. Vale 5 euros.";
        assert_eq!(sentences_of(text, Es), [(text.to_owned(), Other)]);
        assert_eq!(
            sentences_by(text, Es, &only(Es)),
            [
                ("Son 2 h.".to_owned(), Other),
                ("Vale 5 euros.".to_owned(), Other)
            ]
        );
        assert_eq!(spoken(text, Es), text);
    }

    #[test]
    fn a_chain_with_a_part_in_another_language_is_not_joined() {
        use Language::{De, En, Other, Ru};
        let text = "Der Kurs beginnt am 8. Мы придём в 9. Januar ist gut.";
        for (default, last) in [(De, De), (Ru, En), (En, En)] {
            assert_eq!(
                sentences_of(text, default),
                [
                    ("Der Kurs beginnt am 8.".to_owned(), Other),
                    ("Мы придём в 9.".to_owned(), Ru),
                    ("Januar ist gut.".to_owned(), last),
                ],
                "{default:?}"
            );
        }
    }

    #[test]
    fn long_latin_pass_through_is_cut_between_words() {
        let sentence = format!(
            "{}.",
            ["Der Laden hat heute geöffnet und verkauft frisches Brot"; 12].join(" und ")
        );
        let text = format!("Here the text starts. {sentence}");
        let pieces = prepared(&text, &DE);
        assert!(pieces.len() > 3, "{pieces:?}");
        for piece in &pieces[1..] {
            assert_eq!(piece.language, Language::De);
            assert!(piece.text.chars().count() <= PASS_UNITS, "{piece:?}");
        }
        assert_eq!(texts(&pieces[1..]).join(" "), sentence);
        let half = format!("{}.", ["Der Laden hat heute geöffnet"; 6].join(" und "));
        let pieces = prepared(&format!("Here the text starts. {half} {half}"), &DE);
        assert_eq!(texts(&pieces)[1..], [half.as_str(), half.as_str()]);
    }

    #[test]
    fn joined_sentences_keep_their_spacing() {
        let en = PrepareOptions {
            default_language: Language::En,
            ..RU
        };
        let pieces = prepared("Here the text starts. Really？ Yes. Ok！ Fine.", &en);
        assert_eq!(
            texts(&pieces),
            ["Here the text starts.", "Really？ Yes. Ok！ Fine."]
        );
        let pieces = prepared("始め。「行こう。」と彼は言った。それで？「はい。」", &JA);
        assert_eq!(
            texts(&pieces),
            ["始め。「行こう。」と彼は言った。", "それで？「はい。」"]
        );
    }

    /// Portuguese words go only into Portuguese-evident sentences: sentences in another language
    /// with numbers, before and after a Portuguese one, stay as written whatever the default.
    #[test]
    fn only_evident_sentences_with_a_number_get_portuguese_words() {
        use Language::{De, En, Es, Pt, Ru};
        const PORTUGUESE: &str = "A inflação foi de 2,5 % este ano e os preços não param de subir.";
        const SAID: &str = "A inflação foi de dois vírgula cinco por cento este ano e os preços não param de subir.";
        for foreign in [
            "The price rose 15 % in 2025.",
            "We have 21 students and 3 teachers.",
            "Der Zug fährt um 18:30 und kostet 12,50 €.",
            "El tren sale a las 18:30 y cuesta 12,50 €.",
            "Tenemos 21 alumnos y 3 profesores.",
            "Il prezzo è salito del 15 % nel 2025.",
            "Abbiamo 21 studenti e 3 professori.",
            "Le prix a augmenté de 15 % en 2025.",
            "El tren surt a les 18:30 i costa 12,50 €.",
        ] {
            // Words of no other language with tables here or planned (not "quinze", "cento").
            const WORDS: [&str; 8] = [
                "três",
                "vírgula",
                "vinte",
                "dezoito",
                "trinta",
                "doze",
                "cinquenta",
                "dois",
            ];
            for default in [Pt, Es, En, De, Ru] {
                for text in [
                    foreign.to_owned(),
                    format!("{PORTUGUESE} {foreign}"),
                    format!("{foreign} {PORTUGUESE}"),
                ] {
                    let spoken = spoken(&text, default);
                    let rest = spoken.replace(SAID, " ");
                    assert_eq!(
                        text.contains(PORTUGUESE),
                        rest != spoken,
                        "{default:?} {text}"
                    );
                    let leaked = rest.split_whitespace().find(|word| WORDS.contains(word));
                    assert_eq!(leaked, None, "{default:?} {text}");
                    assert!(!rest.contains("por cento"), "{default:?} {text}");
                }
            }
        }
    }

    /// A Portuguese sentence goes on after its short forms, also after "Dr.", which it keeps.
    #[test]
    fn portuguese_sentences_go_on_after_their_short_forms() {
        use Language::Pt;
        for (text, said) in [
            ("O Sr. Silva chega amanhã.", "O senhor Silva chega amanhã."),
            (
                "A Sra. Costa é a minha vizinha.",
                "A senhora Costa é a minha vizinha.",
            ),
            (
                "O Dr. Pereira trabalha neste hospital.",
                "O Dr. Pereira trabalha neste hospital.",
            ),
            (
                "Traga fruta, p. ex. maçãs.",
                "Traga fruta, por exemplo maçãs.",
            ),
            (
                "Comprámos fruta, legumes, pão, etc.",
                "Comprámos fruta, legumes, pão, etcétera.",
            ),
        ] {
            assert_eq!(sentences_of(text, Pt), [(text.to_owned(), Pt)]);
            assert_eq!(spoken(text, Pt), said);
        }
        assert_eq!(
            sentences_of("Comprámos pão, etc. Depois fomos para casa.", Pt),
            [
                ("Comprámos pão, etc.".to_owned(), Pt),
                ("Depois fomos para casa.".to_owned(), Pt),
            ]
        );
    }

    /// Measured Portuguese sentences with a number that the detector does not rate Portuguese
    /// over its rivals by the evidence margin stay as written (known ceiling).
    #[test]
    fn short_portuguese_sentences_with_a_number_may_lack_evidence() {
        use Language::{Other, Pt};
        for text in [
            "O livro custa R$ 12,50.",
            "A loja fecha às 21h.",
            "No dia 1º de maio a loja está fechada.",
            "Me liga no (11) 98765-4321 hoje à noite.",
            "Mora na Av. Paulista, nº 1000.",
        ] {
            assert_eq!(sentences_of(text, Pt), [(text.to_owned(), Other)]);
            assert_eq!(spoken(text, Pt), text);
        }
    }

    /// Known ceilings with a Portuguese default: Galician and Catalan next to a Portuguese
    /// sentence, and Spanish without a number, get Portuguese words.
    #[test]
    fn portuguese_default_ceilings() {
        use Language::Pt;
        assert_eq!(
            spoken("Temos 21 alumnos e 3 profesores.", Pt),
            "Temos 21 alumnos e três profesores."
        );
        assert_eq!(
            spoken(
                "Tenim 21 alumnes i 3 professors. A inflação foi de 2,5 % este ano e os preços \
                 não param de subir.",
                Pt
            ),
            "Tenim 21 alumnes i três professors. A inflação foi de dois vírgula cinco por cento \
             este ano e os preços não param de subir."
        );
        assert_eq!(
            spoken("El Sr. García llega mañana.", Pt),
            "El senhor García llega mañana."
        );
    }
}
