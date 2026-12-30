//! The rules of a language whose number words come from Unicode CLDR rules ([`rbnf`]), over a table
//! of its words and rules ([`Romance`]). Every number word comes from CLDR, except the ordinals
//! 1–10 of the table ([`Romance::ordinals`]); `None` from the rules leaves the token as written.
//! Examples below are Spanish. No word of one language is here; the data says where languages
//! differ: a linking word between a day and its month or none ([`Romance::date_of`]), the words for
//! day 1 ([`Romance::first_day_ordinal`]), phone groups of two digits as numbers ([`Phone::pairs`])
//! and the longest group ([`Phone::longest`]), the hour mark between an hour and its minutes or
//! glued after a bare hour ([`Time::mark_minutes`]), `H.MM` after a time cue ([`Time::dot`]),
//! ordinal marks of either gender ([`Marks::neutral`]) or only glued ([`Marks::glued`]), the year's
//! rule set ([`Romance::year_set`]), years left as written ([`Romance::written_years`]), the elided
//! [`Romance::of`] word ([`Romance::elision`]), words that elide before a 1 ([`Romance::elided`])
//! and the ordinal centuries ([`Romance::ordinal_centuries`]). A Roman numeral after a century word
//! ([`Romance::centuries`]) is read as a cardinal, or for I–X as the masculine ordinal by
//! [`Romance::ordinal_centuries`].
//!
//! Gender: a number whose words depend on the gender of the noun it counts ([`Romance::gendered`])
//! is said only where the token fixes the gender (a unit, a currency, a scale word, a date, a
//! year, a time, an ordinal mark), and stays as written before any other word or alone; a decimal
//! whose whole part is gendered stays as written before a feminine noun ("1,5 h"; "2,5 h" is
//! said), and money with cents takes the currency's gender. A noun of gender N takes the bare
//! number's words ("veintiuno por ciento"), as does the first end of a range of a masculine noun,
//! which does not stand right before it ("uno a dos euros"). A feminine noun after a gendered
//! thousands part takes the feminine words only where [`Romance::feminine_thousands`] says CLDR
//! inflects them.
//!
//! Shapes: a phone number ([`Phone`]) needs its country code, a cue word shortly before it or a
//! grouping unlike thousands; a unit, a currency or a scale word after its shape makes it an
//! amount, and with none of these it stays as written. `H:MM` is a time ([`Time`]) only with a cue
//! or a two-digit hour, never with a ratio word shortly before it; 4
//! digits after a word of [`Romance::year_after`], or after a link that follows such a year, are a
//! year unless a noun follows, also after a link to a second number ("de 1200 a 1500 personas");
//! an ordinal whose form before a noun differs stays as written before a word that may be a noun;
//! a mark of [`Marks::dotted`] is an ordinal's only after a dot.
//! Words that end in a scale word ("un millón", "dos millones" for "2 mill.") take
//! [`Romance::of`] before a unit with a gender after them, written out or a sign ("un millón de
//! euros", "€1 mill.": "un millón de euros"), none before a noun of gender N ("un millón por
//! ciento"), and stay as written before another word that may be a noun, also a capitalised one
//! ("1.000.000 Habitantes", "2 mill. personas"), unless the short form's dot ends the sentence (a
//! capitalised word after it: "2 mill. Ella": "dos millones. Ella").

use std::ops::RangeInclusive;

use super::{
    APOSTROPHES, Found, Gender, Kind, Lang, Noun, Phrase, Run, Said, Shape, Token, Value,
    after_hyphened_word, after_word, date, is, noun_at, one_by_one, phone_end, rbnf, said_once,
    shape, time_at, word_before, written,
};

/// The words of a language with CLDR number rules that the rules here put around the numbers.
pub(super) struct Romance {
    /// The CLDR language code of the rules.
    pub(super) code: &'static str,
    /// Whether the words for a number depend on the gender of the noun it counts.
    pub(super) gendered: fn(u64) -> bool,
    /// Whether CLDR's feminine words inflect the thousands too; when not, a feminine noun after a
    /// thousands part that is [`Romance::gendered`] leaves the number as written.
    pub(super) feminine_thousands: bool,
    /// Between the whole part and the decimals.
    pub(super) point: &'static str,
    /// Before a number with a minus glued to it.
    pub(super) minus: &'static str,
    /// For the `+` before a country code.
    pub(super) plus: &'static str,
    /// Between the ends of a range.
    pub(super) to: &'static str,
    /// Between the whole amount and its cents; empty for none.
    pub(super) cents_with: &'static str,
    /// The word between a scale word of the language's scales that ends the number and a unit with
    /// a gender that it counts, written out or a sign ("un millón de euros" for "1.000.000 euros"
    /// and "€1 mill."); none before a noun of gender N ("un millón por ciento").
    pub(super) of: &'static str,
    /// Between a day and its month ("5 de mayo"), and between the month and the year, empty for
    /// none: a day before it and a month is a day.
    pub(super) date_of: &'static str,
    /// Between the first and the last day of a range of days ("al").
    pub(super) day_until: &'static str,
    /// Words, lower case, after which 4 digits are a year.
    pub(super) year_after: &'static [&'static str],
    /// Words, lower case, between two numbers ("de 1200 a 1500"): a year before one is no year when
    /// a noun follows the second, and 4 digits after one that follows a year are a year too.
    pub(super) year_links: &'static [&'static str],
    /// Words, lower case, that are never a noun: one after an ordinal or a year shows that no
    /// noun follows it.
    pub(super) not_nouns: &'static [&'static str],
    /// The ordinals 1–10.
    pub(super) ordinals: [Ordinal; 10],
    /// The marks after an ordinal's digits, with or without a dot between.
    pub(super) marks: Marks,
    /// Words, lower case, before a Roman numeral that is a century.
    pub(super) centuries: &'static [&'static str],
    /// Whether a century I–X takes the masculine ordinal of [`Romance::ordinals`] ("século V":
    /// "século quinto"); else, and from XI, the cardinal.
    pub(super) ordinal_centuries: bool,
    /// When digits are a phone number, and how they are said.
    pub(super) phone: Phone,
    /// When digits are a time, and how it is said.
    pub(super) time: Time,
    /// The CLDR rule set for a year.
    pub(super) year_set: &'static str,
    /// The `of` word glued before a word that starts with one of the letters ("d'", "aeiou…"),
    /// or ("", "") for none.
    pub(super) elision: (&'static str, &'static str),
    /// Words, lower case, that elide before a vowel ("de", "que"): a number right after one whose
    /// words start with the words for 1 stays as written ("de 1 %"); empty for none.
    pub(super) elided: &'static [&'static str],
    /// Years that stay as written where a year stands (the model reads them itself); `1..=0`, an
    /// empty range, for none.
    pub(super) written_years: RangeInclusive<u64>,
    /// Whether day 1 of a month is said as the masculine ordinal ("primo maggio", "premier mai").
    pub(super) first_day_ordinal: bool,
}

/// The mark after a time or a bare hour that is the short form of the hour noun.
pub(super) const HOUR_MARK: &str = "h";

/// When `H:MM` is a time, and its words.
pub(super) struct Time {
    /// Words, lower case, right before a time ("las").
    pub(super) before: &'static [&'static str],
    /// The words around a range of times ("de 9:00 a 14:00"): both ends are times.
    pub(super) range: (&'static str, &'static str),
    /// What may follow a time, as written ("h", "p. m.").
    pub(super) after: &'static [&'static str],
    /// Words, lower case, after which `H:MM` is a ratio or a score, not a time: among the three
    /// words before it.
    pub(super) ratios: &'static [&'static str],
    /// The words for a time, also for a bare hour with the [`HOUR_MARK`] after a word of
    /// `before` ("a la 1 h") and a time around the mark of [`Time::mark_minutes`] ("18h30"): the
    /// hour, the minute, and the hour noun when the mark follows.
    pub(super) say: fn(&Romance, u64, u64, Option<&Noun>) -> Option<String>,
    /// Whether the hour mark also stands between an hour of 0–23 and two-digit minutes ("18h30",
    /// "18 h 30") and glued after a bare hour ("21h"): such a number is a time; then `H:MM` with
    /// the hour noun written out after it stays as written ("à 9:00 heures").
    pub(super) mark_minutes: bool,
    /// Whether `H.MM` (2 digits after the dot) is a time right after a word of `before`.
    pub(super) dot: bool,
}

/// An ordinal's words by gender; `before_noun` is the masculine form before a noun.
pub(super) struct Ordinal {
    pub(super) masculine: &'static str,
    pub(super) before_noun: &'static str,
    pub(super) feminine: &'static str,
}

/// The marks after an ordinal's digits, by the form they give.
pub(super) struct Marks {
    /// Marks of the masculine form.
    pub(super) masculine: &'static [&'static str],
    /// Marks that are an ordinal's only after a dot ("1.º"), or signs that never are ("°"): glued
    /// to the digits or after a space they may be a degree sign, and the number stays as written
    /// with the mark ("5º", "25 º").
    pub(super) dotted: &'static [&'static str],
    /// Marks of the feminine form.
    pub(super) feminine: &'static [&'static str],
    /// The mark of the masculine form before a noun; an ordinal whose form before a noun is its
    /// masculine form takes none.
    pub(super) before_noun: &'static [&'static str],
    /// Marks of either gender: an ordinal whose masculine and feminine words differ stays as
    /// written with one.
    pub(super) neutral: &'static [&'static str],
    /// Marks, also signs, that are an ordinal's only glued to the number and before a word that
    /// may be a noun, any case, and shows no degrees by `degree_words` or `degree_ends` ("3° piano",
    /// not "5º abaixo"), before a month ("1º de maio") or after a word of `singular` with no "0º"
    /// before it; else the number stays as written with the mark ("5°"), or starts a unit ("5°C").
    pub(super) glued: &'static [&'static str],
    /// Words, lower case, right before a number that show it counts nothing ("o 3º"); an elided
    /// one ends in "'" ("l'8º").
    pub(super) singular: &'static [&'static str],
    /// Words, lower case, beyond [`Romance::not_nouns`], right after a mark of `glued` that may
    /// show a temperature or an angle ("abaixo", "stasera", "norte"). A word that may also be the
    /// ordinal's noun belongs here: the number then stays as written.
    pub(super) degree_words: &'static [&'static str],
    /// Endings of a lower-case word that is no masculine singular noun, as the ordinal's noun must
    /// be ("5º negativos", "5º esterni", "5º aproximadamente").
    pub(super) degree_ends: &'static [&'static str],
}

/// The shape of a phone number: `digits` in all, in groups of 2 to `longest` digits or in one run,
/// the first digit one of `first`; `country`: the code after `+`. In one run, grouped like
/// thousands (spaces, then groups of 3), or with a word that may be a noun after it, it is a phone
/// only after the country code or with one of `cues` or `doubtful_cues` among the three words
/// before it; with no such noun and an end other than "000", also with one of `cues`, or of
/// `doubtful_cues` as `other_numbers` says, anywhere before it, up to another number or a semicolon.
pub(super) struct Phone {
    pub(super) country: &'static str,
    pub(super) digits: usize,
    pub(super) first: &'static str,
    /// Words, lower case, that always mean a phone; also two words with a hyphen or a space between
    /// ("ligue-me", "llama gratis").
    pub(super) cues: &'static [&'static str],
    /// Words, lower case, that may also mean another thing ("se llama", "a Liga", "telefonía
    /// móvil").
    pub(super) doubtful_cues: &'static [&'static str],
    /// `Some` only where no amount has a phone's shape, as its first digit is always 0: one of
    /// `doubtful_cues` then also counts anywhere before the number, unless "00" starts the number or
    /// one of these words, lower case, comes between them: things with such a number of their own
    /// ("la facture 0612345678").
    pub(super) other_numbers: Option<&'static [&'static str]>,
    /// Groups of two digits are said as a number, one with a leading zero digit by digit; else
    /// every group is said digit by digit. One run is cut into groups of two, else of three with
    /// what is left in the last.
    pub(super) pairs: bool,
    /// The most digits in a group.
    pub(super) longest: usize,
}

/// A noun's forms for one and for many, the same in every case.
pub(super) const fn forms(one: &'static str, many: &'static str) -> [&'static str; 4] {
    [one, many, one, many]
}

/// An ordinal whose form before a noun is its masculine form.
pub(super) const fn plain_ordinal(masculine: &'static str, feminine: &'static str) -> Ordinal {
    Ordinal {
        masculine,
        before_noun: masculine,
        feminine,
    }
}

/// The CLDR words for `n` in language `code`: before a noun of gender M or F, or as a bare number
/// (`None` or N; also a day or a digit). `None` when the rules give none.
pub(super) fn cardinal(code: &str, n: u64, gender: Option<Gender>) -> Option<String> {
    let set = match gender {
        None | Some(Gender::N) => "spellout-numbering",
        Some(Gender::F) => "spellout-cardinal-feminine",
        Some(Gender::M) => "spellout-cardinal-masculine",
    };
    rbnf::spell(code, set, n)
}

/// The CLDR words for the year `n` by [`Romance::year_set`].
fn year(r: &Romance, n: u64) -> Option<String> {
    rbnf::spell(r.code, r.year_set, n)
}

/// The words for day `n` of a month: the bare number, or the first ordinal for day 1 when
/// [`Romance::first_day_ordinal`].
fn day(r: &Romance, n: u64) -> Option<String> {
    if n == 1 && r.first_day_ordinal {
        return Some(r.ordinals[0].masculine.to_owned());
    }
    cardinal(r.code, n, None)
}

/// Whether the words for `n` depend on the gender, for a language whose units group or thousands
/// group takes a gender when it ends in a digit of `last` (not in 11–19), or has a hundreds digit
/// 2–9; the thousands' lone 1 takes none.
pub(super) fn groups_gendered(n: u64, last: RangeInclusive<u64>) -> bool {
    [n % 1000, n / 1000 % 1000]
        .into_iter()
        .enumerate()
        .any(|(k, group)| {
            last.contains(&(group % 10)) && group % 100 / 10 != 1 && !(k == 1 && group == 1)
                || (2..=9).contains(&(group / 100))
        })
}

/// `n` before a noun of `gender`, or with no gender when its words do not depend on one.
fn whole(r: &Romance, n: u64, gender: Option<Gender>) -> Option<String> {
    match gender {
        Some(Gender::F) if !r.feminine_thousands && (r.gendered)(n - n % 1000) => None,
        Some(_) => cardinal(r.code, n, gender),
        None if !(r.gendered)(n) => cardinal(r.code, n, None),
        None => None,
    }
}

/// The ASCII digits of `text` one by one, a comma between groups.
pub(super) fn digit_words(r: &Romance, text: &str) -> Option<String> {
    let ones: Vec<String> = (0..10)
        .map(|d| cardinal(r.code, d, None))
        .collect::<Option<_>>()?;
    let ones: Vec<&str> = ones.iter().map(String::as_str).collect();
    Some(one_by_one(text, &ones))
}

/// The digits after the decimal mark: 1–2 digits with no leading zero as a number, else one by one.
fn fraction(r: &Romance, digits: &str) -> Option<String> {
    if (1..=2).contains(&digits.len()) && !digits.starts_with('0') {
        cardinal(r.code, digits.parse().ok()?, None)
    } else {
        digit_words(r, digits)
    }
}

/// `parts` joined by spaces; empty parts drop out.
pub(super) fn phrase(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" ")
}

/// Whether the last word of `words` is a scale word ("un millón").
fn ends_with_scale(lang: &Lang, words: &str) -> bool {
    let last = words.rsplit(' ').next().unwrap_or("");
    (lang.scales().iter()).any(|scale| scale.forms.contains(&last))
}

/// `words` with the noun `unit` after them (its form for one when `one`), and the [`Romance::of`]
/// word between when the words end with a scale word and `unit` is a counted noun, one with a
/// gender ("un millón de euros"; "un millón por ciento").
fn with_unit(r: &Romance, lang: &Lang, words: String, unit: &Noun, one: bool) -> String {
    let counted = unit.counted(one);
    if unit.gender == Gender::N || !ends_with_scale(lang, &words) {
        return format!("{words} {counted}");
    }
    let (elided, letters) = r.elision;
    if counted.starts_with(|c| letters.contains(c)) {
        format!("{words} {elided}{counted}")
    } else {
        format!("{words} {} {counted}", r.of)
    }
}

/// `value` in words, of a noun of `gender` when the token fixes it, then `scale` and `unit`.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn amount(
    r: &Romance,
    lang: &Lang,
    value: Value,
    gender: Option<Gender>,
    scale: Option<&Noun>,
    unit: Option<&Noun>,
) -> Option<String> {
    let counted = |words: String, one: bool| {
        let words = match scale {
            Some(scale) => format!("{words} {}", scale.counted(one)),
            None => words,
        };
        match unit {
            Some(unit) => with_unit(r, lang, words, unit, one && scale.is_none()),
            None => words,
        }
    };
    match value {
        Value::Int(n) => Some(counted(whole(r, n, gender)?, n == 1)),
        Value::Range(a, b) if a < b => {
            let first = gender.map(|gender| match gender {
                Gender::M => Gender::N,
                other => other,
            });
            let words = phrase(&[&whole(r, a, first)?, r.to, &whole(r, b, gender)?]);
            Some(counted(words, false))
        }
        Value::Range(..) => None,
        Value::Decimal(n, digits)
            if digits.len() <= 2
                && scale.is_none()
                && let Some(unit) = unit
                && let Some(cents) = unit.cents =>
        {
            let main = with_unit(r, lang, whole(r, n, Some(unit.gender))?, unit, n == 1);
            super::with_cents(
                n,
                &digits,
                main,
                |part| {
                    let words = whole(r, part, Some(cents.gender))?;
                    Some(phrase(&[&words, cents.counted(part == 1)]))
                },
                |part| Some(phrase(&[r.cents_with, &cardinal(r.code, part, None)?])),
            )
        }
        Value::Decimal(_, digits)
            if unit.is_some_and(|unit| unit.cents.is_some()) && digits.len() > 2 =>
        {
            None
        }
        Value::Decimal(n, digits)
            if !(r.gendered)(n) || matches!(gender, Some(Gender::M | Gender::N)) =>
        {
            let words = phrase(&[&cardinal(r.code, n, None)?, r.point, &fraction(r, &digits)?]);
            Some(counted(words, false))
        }
        Value::Decimal(..) => None,
    }
}

/// Amounts only: the rest is said by [`number`].
pub(super) fn say(r: &Romance, lang: &Lang, phrase: Phrase) -> Option<String> {
    let Phrase::Amount {
        value, scale, unit, ..
    } = phrase
    else {
        return None;
    };
    let gender = scale.or(unit).map(|noun| noun.gender);
    amount(r, lang, value, gender, scale, unit)
}

/// Whether a space and a word that may be a noun come at `j`: lower case (or any case when
/// `capital`), not one of [`Romance::not_nouns`].
fn noun_follows(r: &Romance, t: &[Token], j: usize, capital: bool) -> bool {
    is(t.get(j), Kind::Space)
        && t.get(j + 1).is_some_and(|token| {
            token.kind == Kind::Word
                && (capital || token.text.chars().next().is_some_and(char::is_lowercase))
                && !r.not_nouns.contains(&token.text.to_lowercase().as_str())
        })
}

/// Whether a unit, a scale word or a word that may be a noun follows the number that ends at `j`.
fn counted_at(r: &Romance, lang: &Lang, t: &[Token], j: usize) -> bool {
    noun_at(lang, lang.units, t, j).is_some()
        || noun_at(lang, lang.scales(), t, j).is_some()
        || noun_follows(r, t, j, false)
}

/// Whether `word` names a month (as listed or capitalised).
fn month(lang: &Lang, word: &str) -> Option<usize> {
    lang.months
        .iter()
        .position(|name| *name == word || super::capitalised(name) == word)
}

/// Whether [`Romance::date_of`] and a month come at `j` ("de mayo"), or a space and a month when it
/// is empty.
fn month_after(r: &Romance, lang: &Lang, t: &[Token], j: usize) -> bool {
    let k = if r.date_of.is_empty() {
        is(t.get(j), Kind::Space).then_some(j + 1)
    } else {
        after_word(t, j, r.date_of)
    };
    k.and_then(|k| t.get(k))
        .is_some_and(|token| month(lang, token.text).is_some())
}

/// Whether the number before `j` is a day: a month follows it, or [`Romance::day_until`], a day and
/// a month ("5 al 10 de mayo").
fn day_follows(r: &Romance, lang: &Lang, t: &[Token], j: usize) -> bool {
    month_after(r, lang, t, j)
        || after_word(t, j, r.day_until)
            .and_then(|k| super::day_at(t, k))
            .is_some_and(|(_, k)| month_after(r, lang, t, k))
}

/// A date in words: the day ([`day`]), [`Romance::date_of`], the month's name, and
/// [`Romance::date_of`] and the year (as written when of [`Romance::written_years`]); `None` for a
/// year outside 1000–2999.
fn date_words(r: &Romance, lang: &Lang, n: u64, month: usize, year: Option<u64>) -> Option<String> {
    if year.is_some_and(|year| !(1000..=2999).contains(&year)) {
        return None;
    }
    let month = lang.months.get(month.checked_sub(1)?)?;
    let year = match year {
        Some(year) if r.written_years.contains(&year) => year.to_string(),
        Some(year) => self::year(r, year)?,
        None => String::new(),
    };
    let of_year = if year.is_empty() { "" } else { r.date_of };
    Some(phrase(&[&day(r, n)?, r.date_of, month, of_year, &year]))
}

/// The rules at a number at `i` with its run, not after `+` or a letter. Always the number's
/// words or the number as written: a phone number, an ordinal with its mark, a bare hour, a time
/// around the hour mark, a date, a time, a year, a day before its month, and an amount with what
/// counts it.
pub(super) fn number(r: &Romance, lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    Some(elision(r, t, i, number_words(r, lang, t, i, run)?))
}

/// Whether a word of [`Romance::elided`] stands before `i`.
fn after_elided(r: &Romance, t: &[Token], i: usize) -> bool {
    r.elided
        .contains(&word_before(t, i).to_lowercase().as_str())
}

/// `said` for the number (or the sign before it) at `i`; as written up to the same end when a word
/// of [`Romance::elided`] stands before `i` and the words start with the words for 1 ("de 1 %").
pub(super) fn elision(r: &Romance, t: &[Token], i: usize, said: Said) -> Said {
    let first = said.0.split(' ').next().unwrap_or("");
    let one = [Gender::M, Gender::F].map(|gender| cardinal(r.code, 1, Some(gender)));
    if after_elided(r, t, i) && one.iter().flatten().any(|words| words == first) {
        return written(t, i, said.1);
    }
    said
}

/// [`number`] before the elision rule of [`Romance::elided`].
fn number_words(r: &Romance, lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    let end = run.end;
    if let Some(said) = phone(r, lang, t, i, false) {
        return Some(said);
    }
    if after_hyphened_word(t, i) {
        return Some(written(t, i, end));
    }
    if run.parts.len() == 1
        && let Some(said) = ordinal(r, lang, t, i, end)
            .or_else(|| doubled_hour(lang, t, i, end))
            .or_else(|| mark_time(r, lang, t, i, end))
            .or_else(|| spaced_minutes(r, lang, t, i, end))
            .or_else(|| hour(r, lang, t, i, end))
    {
        return Some(said);
    }
    let said = match run.marks.as_str() {
        "//" => slash_date(r, lang, run).map(|words| (words, end)),
        "." if let Some(at) = dot_time(r, t, i, run) => time(r, lang, t, i, run, at),
        _ => match shape(lang, run, false) {
            None => None,
            Some(Shape::Date(day, month, year)) => {
                date_words(r, lang, day, month, year).map(|words| (words, end))
            }
            Some(Shape::Time(hour, minute)) => time(r, lang, t, i, run, (hour, minute)),
            Some(Shape::Amount(_)) if is(t.get(end), Kind::Word) => None,
            Some(Shape::Amount(value)) => amount_at(r, lang, t, i, run, value),
        },
    };
    Some(said.unwrap_or_else(|| written(t, i, end)))
}

/// The hour and minute of `H.MM` at `i` right after a word of [`Time::before`], when
/// [`Time::dot`].
fn dot_time(r: &Romance, t: &[Token], i: usize, run: &Run) -> Option<(u64, u64)> {
    let [hour, minute] = run.parts.as_slice() else {
        return None;
    };
    let before = word_before(t, i).to_lowercase();
    if !r.time.dot || hour.text.len() > 2 || minute.text.len() != 2 {
        return None;
    }
    let (hour, minute) = (hour.text.parse().ok()?, minute.text.parse().ok()?);
    (r.time.before.contains(&before.as_str()) && hour <= 23 && minute <= 59)
        .then_some((hour, minute))
}

/// `d/m/yyyy` with 1–2 digits for the day and the month, a valid date.
fn slash_date(r: &Romance, lang: &Lang, run: &Run) -> Option<String> {
    let [day, month, year] = run.parts.as_slice() else {
        return None;
    };
    let short = |part: &Token| (1..=2).contains(&part.text.len());
    if !short(day) || !short(month) || year.text.len() != 4 {
        return None;
    }
    let Some(Shape::Date(day, month, year)) = date(
        day.text.parse().ok()?,
        month.text.parse().ok()?,
        year.text.parse().ok(),
    ) else {
        return None;
    };
    date_words(r, lang, day, month, year)
}

/// Whether one of `words` (lower case) is among the three words before `at`.
fn among_three_before(t: &[Token], at: usize, words: &[&str]) -> bool {
    t[..at]
        .iter()
        .rev()
        .filter(|token| token.kind == Kind::Word)
        .take(3)
        .any(|token| words.contains(&token.text.to_lowercase().as_str()))
}

/// The tokens before `at`, after the last number or semicolon there.
fn clause_before<'a, 't>(t: &'a [Token<'t>], at: usize) -> &'a [Token<'t>] {
    let start = t[..at]
        .iter()
        .rposition(|token| token.kind == Kind::Num || token.text == ";")
        .map_or(0, |k| k + 1);
    &t[start..at]
}

/// Whether one of `words` (lower case), a word or two with a hyphen or a space between, is in
/// [`clause_before`] `at`.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn in_clause_before(t: &[Token], at: usize, words: &[&str]) -> bool {
    let clause = clause_before(t, at);
    let listed = |tokens: &[Token]| {
        let text: String = tokens.iter().map(|token| token.text).collect();
        words.contains(&text.to_lowercase().as_str())
    };
    clause.iter().any(|token| listed(&[*token])) || clause.windows(3).any(listed)
}

/// Whether one of [`Phone::doubtful_cues`] is in [`clause_before`] `at` and counts there by
/// [`Phone::other_numbers`].
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn doubtful_in_clause_before(r: &Romance, t: &[Token], at: usize) -> bool {
    let Some(others) = r.phone.other_numbers else {
        return false;
    };
    !t[at].text.starts_with("00")
        && clause_before(t, at)
            .iter()
            .rev()
            .map(|token| token.text.to_lowercase())
            .take_while(|word| !others.contains(&word.as_str()))
            .any(|word| r.phone.doubtful_cues.contains(&word.as_str()))
}

/// Whether one of `cues` (as written) starts at `j`, not glued to a letter after it.
fn starts_with_cue(t: &[Token], j: usize, cues: &[&str]) -> bool {
    let ahead: String = t.iter().skip(j).take(6).map(|token| token.text).collect();
    cues.iter().any(|cue| {
        ahead
            .strip_prefix(cue)
            .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
    })
}

/// `H:MM` at `i` as a time, by [`Time`]: a two-digit hour, or a cue before or after it; never with
/// a ratio word among the three words before it. The [`HOUR_MARK`] after it is taken and
/// gives the hour noun; with [`Time::mark_minutes`], the hour noun written out after it leaves
/// both as written ("à 9:00 heures").
fn time(
    r: &Romance,
    lang: &Lang,
    t: &[Token],
    i: usize,
    run: &Run,
    at: (u64, u64),
) -> Option<Said> {
    let (end, time) = (run.end, &r.time);
    let before = word_before(t, i).to_lowercase();
    if among_three_before(t, i, time.ratios) {
        return None;
    }
    let k = end + usize::from(is(t.get(end), Kind::Space));
    if time.mark_minutes
        && let Some(after) = hour_noun(lang, t, end)
    {
        return Some(written(t, i, after));
    }
    // "de H:MM a " before `i`: the hour of the first end is 6 tokens back.
    let range_end = before == time.range.1
        && i >= 6
        && is(t.get(i - 3), Kind::Space)
        && time_at(lang, t, i - 6)
        && word_before(t, i - 6).to_lowercase() == time.range.0;
    let range_start = before == time.range.0
        && after_word(t, end, time.range.1).is_some_and(|j| time_at(lang, t, j));
    let cue = run.parts[0].text.len() == 2
        || time.before.contains(&before.as_str())
        || range_start
        || range_end
        || starts_with_cue(t, k, time.after);
    if !cue {
        return None;
    }
    let hours = hours_at(lang, t, k);
    let words = (time.say)(r, at.0, at.1, hours)?;
    if hours.is_some() {
        return Some((words, k + 1));
    }
    (!is(t.get(end), Kind::Word)).then_some((words, end))
}

/// A number at `i..end` with a mark of [`Marks::dotted`] after it, glued or after a space, or one
/// of [`Marks::glued`] after a space or with nothing that shows an ordinal: as written with the mark,
/// or `None` when the mark starts a unit ("º C"). An ordinal mark that is degree-like ("º", "°")
/// glued to the number before a unit or a "C" / "F", glued or after a space, leaves all of them as written
/// ("5º C"). Else a number of 1–2
/// digits with an ordinal mark after it, glued or after a dot ("1.º", "3ª", "1.er"): 1–10 in
/// words. The masculine mark before a word that may be a noun (any case) stays as written when
/// the form before a noun differs ("1.º premio"), else gives the masculine; the mark of the form
/// before a noun gives that form ("1.er premio"); a mark of [`Marks::neutral`] gives the masculine
/// when it equals the feminine. A number with a dot and a word glued after it
/// that has no words stays as written with them ("11.º", "1.os", "5.abc"). `None` when no word is
/// glued after the number or its dot, or a word glued to the number with no dot is no mark.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn ordinal(r: &Romance, lang: &Lang, t: &[Token], i: usize, end: usize) -> Option<Said> {
    let k = end + usize::from(is(t.get(end), Kind::Space));
    if t.get(k).is_some_and(|token| {
        r.marks.dotted.contains(&token.text) || k > end && r.marks.glued.contains(&token.text)
    }) {
        return noun_at(lang, lang.units, t, end)
            .is_none()
            .then(|| written(t, i, k + 1));
    }
    let marks = &r.marks;
    let glued = |token: &Token| marks.glued.contains(&token.text);
    let lists = [
        marks.masculine,
        marks.feminine,
        marks.before_noun,
        marks.neutral,
        marks.glued,
    ];
    let degree = |token: &Token| {
        ["º", "°"].contains(&token.text) && lists.iter().any(|list| list.contains(&token.text))
    };
    if t.get(end).is_some_and(degree)
        && let Some(after) = degree_unit(lang, t, end + 1)
    {
        return Some(written(t, i, after));
    }
    let shown = || {
        noun_follows(r, t, end + 1, true) && !degrees_shown(r, t, end + 1)
            || month_after(r, lang, t, end + 1)
            || !after_zero_degrees(r, t, i)
                && (marks
                    .singular
                    .contains(&word_before(t, i).to_lowercase().as_str())
                    || after_elided_singular(r, t, i))
    };
    if t.get(end).is_some_and(glued) && !shown() {
        return noun_at(lang, lang.units, t, end)
            .is_none()
            .then(|| written(t, i, end + 1));
    }
    let dot = t.get(end).is_some_and(|token| token.text == ".");
    let at = end + usize::from(dot);
    let mark = t
        .get(at)
        .filter(|token| {
            token.kind == Kind::Word || glued(token) || marks.dotted.contains(&token.text)
        })?
        .text;
    let known = lists[..4].iter().any(|list| list.contains(&mark));
    if !dot && !known {
        return None;
    }
    let text = t[i].text;
    let row = text
        .parse::<usize>()
        .ok()
        .filter(|_| !text.starts_with('0'))
        .and_then(|n| r.ordinals.get(n.checked_sub(1)?));
    let words = row.and_then(|row| {
        if marks.feminine.contains(&mark) {
            Some(row.feminine)
        } else if marks.before_noun.contains(&mark) {
            (row.before_noun != row.masculine).then_some(row.before_noun)
        } else if marks.masculine.contains(&mark) {
            let noun = noun_follows(r, t, at + 1, true);
            (!noun || row.before_noun == row.masculine).then_some(row.masculine)
        } else if marks.neutral.contains(&mark) {
            (row.masculine == row.feminine).then_some(row.masculine)
        } else {
            None
        }
    });
    Some(words.map_or_else(|| written(t, i, at + 1), |words| (words.to_owned(), at + 1)))
}

/// Whether the word after a space at `j` shows that a mark of [`Marks::glued`] before it may be a
/// degree sign: one of [`Marks::degree_words`], or a lower-case word with an ending of
/// [`Marks::degree_ends`] or an elided word in front ("all'ombra").
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn degrees_shown(r: &Romance, t: &[Token], j: usize) -> bool {
    t.get(j + 1).is_some_and(|token| {
        let word = token.text;
        r.marks.degree_words.contains(&word.to_lowercase().as_str())
            || word.starts_with(char::is_lowercase)
                && (word.contains(|c| APOSTROPHES.contains(c))
                    || r.marks.degree_ends.iter().any(|end| word.ends_with(end)))
    })
}

/// Whether an elided word of [`Marks::singular`] is glued before `i`, with any apostrophe ("l'8º").
pub(super) fn after_elided_singular(r: &Romance, t: &[Token], i: usize) -> bool {
    let Some([word, apostrophe]) = i.checked_sub(2).and_then(|k| t.get(k..i)) else {
        return false;
    };
    word.kind == Kind::Word
        && APOSTROPHES.contains(apostrophe.text)
        && r.marks
            .singular
            .contains(&format!("{}'", word.text.to_lowercase()).as_str())
}

/// Whether a 0 with a mark of [`Marks::glued`] comes before `i`: a range of temperatures, since no
/// ordinal is 0 ("do 0º ao 5º").
fn after_zero_degrees(r: &Romance, t: &[Token], i: usize) -> bool {
    t[..i]
        .windows(2)
        .any(|pair| pair[0].text == "0" && r.marks.glued.contains(&pair[1].text))
}

/// The index after a unit's short form or a "C" / "F" at `j`, glued or after one space: after a
/// degree-like mark glued to a number they show a degree sign, not an ordinal ("5º C").
fn degree_unit(lang: &Lang, t: &[Token], j: usize) -> Option<usize> {
    let k = j + usize::from(is(t.get(j), Kind::Space));
    match noun_at(lang, lang.units, t, j) {
        Some(Found::Short(_, next, _)) => Some(next),
        _ => t
            .get(k)
            .filter(|token| token.text == "C" || token.text == "F")
            .map(|_| k + 1),
    }
}

/// A bare hour of 1–2 digits up to 24 after a word of [`Time::before`], with the
/// [`HOUR_MARK`] after it ("a la 1 h"): said by [`Time::say`] with the mark taken.
fn hour(r: &Romance, lang: &Lang, t: &[Token], i: usize, end: usize) -> Option<Said> {
    let hour: u64 = t[i].text.parse().ok().filter(|&n| n <= 24)?;
    let k = end + 1;
    let hours = hours_at(lang, t, k).filter(|_| is(t.get(end), Kind::Space))?;
    let before = word_before(t, i).to_lowercase();
    if t[i].text.len() > 2 || !r.time.before.contains(&before.as_str()) {
        return None;
    }
    Some(((r.time.say)(r, hour, 0, Some(hours))?, k + 1))
}

/// A number at `i..end` and the [`HOUR_MARK`], glued or after a space, with the hour noun
/// written out after the mark ("21h heures", "a las 21 h horas"): as written.
fn doubled_hour(lang: &Lang, t: &[Token], i: usize, end: usize) -> Option<Said> {
    let k = end + usize::from(is(t.get(end), Kind::Space));
    hours_at(lang, t, k)?;
    hour_noun(lang, t, k + 1).map(|after| written(t, i, after))
}

/// A number of 1–2 digits at `i..end`, a space, the [`HOUR_MARK`], a space and two digits
/// that [`mark_time`] did not take ("18 h 30", "a las 9 h 10,5 km"): as written up to the end of
/// the number after the mark and a unit's short form after it, as the glued shape ("18h30") stays.
/// `None` for a duration with no word of [`Time::before`] before it: a lone number and a unit's
/// short form after the mark ("2 h 30 min").
fn spaced_minutes(r: &Romance, lang: &Lang, t: &[Token], i: usize, end: usize) -> Option<Said> {
    let k = end + 1;
    let minutes = t.get(k + 2).filter(|token| token.kind == Kind::Num);
    let shape = t[i].text.len() <= 2
        && is(t.get(end), Kind::Space)
        && hours_at(lang, t, k).is_some()
        && is(t.get(k + 1), Kind::Space)
        && minutes.is_some_and(|token| token.text.len() == 2);
    if !shape {
        return None;
    }
    let run = super::run(t, k + 2);
    let unit = match noun_at(lang, lang.units, t, run.end) {
        Some(Found::Short(_, next, _)) => Some(next),
        _ => None,
    };
    let cue = r
        .time
        .before
        .contains(&word_before(t, i).to_lowercase().as_str());
    if !cue && run.parts.len() == 1 && unit.is_some() {
        return None;
    }
    Some(written(t, i, unit.unwrap_or(run.end)))
}

/// The index after the hour noun written out at `j`, after at most one space ("heures"), when it
/// repeats the [`HOUR_MARK`] or a clock time before it.
fn hour_noun(lang: &Lang, t: &[Token], j: usize) -> Option<usize> {
    let k = j + usize::from(is(t.get(j), Kind::Space));
    let word = t
        .get(k)
        .filter(|token| token.kind == Kind::Word)?
        .text
        .to_lowercase();
    (lang.units.iter())
        .any(|noun| noun.short.contains(&HOUR_MARK) && noun.forms.contains(&word.as_str()))
        .then_some(k + 1)
}

/// With [`Time::mark_minutes`], an hour of 1–2 digits up to 23 at `i..end` and the
/// [`HOUR_MARK`], glued or after a space, then two-digit minutes up to 59, glued or after a
/// space ("18h30", "18 h 30"); or the mark glued to the hour and no minutes ("21h"): said by
/// [`Time::say`], the mark and the minutes taken. `None` when a unit follows the minutes
/// ("2 h 30 min"), when a glued word or a mark before a number follows the time ("9h-18h",
/// "18h30min"), or the minutes have another shape.
fn mark_time(r: &Romance, lang: &Lang, t: &[Token], i: usize, end: usize) -> Option<Said> {
    if !r.time.mark_minutes || t[i].text.len() > 2 {
        return None;
    }
    let hour: u64 = t[i].text.parse().ok().filter(|&n| n <= 23)?;
    let spaced = is(t.get(end), Kind::Space);
    let k = end + usize::from(spaced);
    let hours = hours_at(lang, t, k)?;
    let m = k + 1 + usize::from(is(t.get(k + 1), Kind::Space) && is(t.get(k + 2), Kind::Num));
    let (minute, next) = match t.get(m) {
        Some(token) if token.kind == Kind::Num => {
            let minute =
                (token.text.parse().ok()).filter(|&n: &u64| n <= 59 && token.text.len() == 2)?;
            if noun_at(lang, lang.units, t, m + 1).is_some() {
                return None;
            }
            (minute, m + 1)
        }
        _ if spaced => return None,
        _ => (0, k + 1),
    };
    let goes_on = t.get(next).is_some_and(|token| {
        token.kind == Kind::Word || ".,:/-–—".contains(token.text) && is(t.get(next + 1), Kind::Num)
    });
    if goes_on {
        return None;
    }
    Some(((r.time.say)(r, hour, minute, Some(hours))?, next))
}

/// The unit noun whose short form is the [`HOUR_MARK`], when that mark is at `k`.
fn hours_at(lang: &Lang, t: &[Token], k: usize) -> Option<&'static Noun> {
    t.get(k).filter(|token| token.text == HOUR_MARK)?;
    lang.units
        .iter()
        .find(|noun| noun.short.contains(&HOUR_MARK))
}

/// Whether 4 digits at `i` can be a year (1000–2099) by their value and the word before them: one
/// of [`Romance::year_after`], or a link of [`Romance::year_links`] after another such year ("de
/// 2010 a 2021").
fn year_shape(r: &Romance, t: &[Token], i: usize, paired: bool) -> bool {
    let text = t[i].text;
    let before = word_before(t, i).to_lowercase();
    let after_year = paired
        && r.year_links.contains(&before.as_str())
        && i >= 4
        && is(t.get(i - 1), Kind::Space)
        && is(t.get(i - 3), Kind::Space)
        && t[i - 4].kind == Kind::Num
        && year_shape(r, t, i - 4, false);
    text.len() == 4
        && text.bytes().all(|b| b.is_ascii_digit())
        && text.parse().is_ok_and(|n: u64| (1000..=2099).contains(&n))
        && (r.year_after.contains(&before.as_str()) || after_year)
}

/// The range `a`–`b` at `i`, two years of 4 digits (1000–2099) in order, at least one of them of
/// [`Romance::written_years`], with [`Romance::to`] between: each end as a single year is said, in
/// digits or in words. `None` before a word that may be a noun ("1990-1995 persone"), unless the
/// word before the range shows a year ("nel 1990-1995 circa").
fn year_range(r: &Romance, t: &[Token], i: usize, run: &Run, (a, b): (u64, u64)) -> Option<String> {
    let years = 1000..=2099;
    let four_digits = run.parts.iter().all(|part| part.text.len() == 4);
    let left_written = [a, b].iter().any(|n| r.written_years.contains(n));
    if !four_digits
        || !years.contains(&a)
        || !years.contains(&b)
        || a >= b
        || !left_written
        || noun_follows(r, t, run.end, false) && !year_shape(r, t, i, true)
    {
        return None;
    }
    let end = |n: u64| {
        if r.written_years.contains(&n) {
            Some(n.to_string())
        } else {
            year(r, n)
        }
    };
    Some(phrase(&[&end(a)?, r.to, &end(b)?]))
}

/// An amount at `i` with its run: a year ([`year_shape`]) with nothing counted after it, nor after
/// a link and a second number; 4 digits of [`Romance::written_years`] with a year's shape and no
/// unit or scale word after them, as written; a range of years ([`year_range`]); a day before its
/// month; else the amount with the scale and the unit after it, a currency named again after its
/// sign said once ([`said_once`]). A unit or scale word written out fixes the gender and stays.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn amount_at(
    r: &Romance,
    lang: &Lang,
    t: &[Token],
    i: usize,
    run: &Run,
    value: Value,
) -> Option<Said> {
    let end = run.end;
    let units = noun_at(lang, lang.units, t, end);
    let scales = noun_at(lang, lang.scales(), t, end);
    if let Value::Int(n) = value
        && run.parts.len() == 1
    {
        let linked = r
            .year_links
            .iter()
            .find_map(|link| after_word(t, end, link))
            .filter(|&k| is(t.get(k), Kind::Num))
            .is_some_and(|k| counted_at(r, lang, t, super::run(t, k).end));
        let year_like = year_shape(r, t, i, true) && units.is_none() && scales.is_none();
        if year_like && r.written_years.contains(&n) {
            return Some(written(t, i, end));
        }
        if year_like && !noun_follows(r, t, end, false) && !linked {
            return Some((self::year(r, n)?, end));
        }
        if t[i].text.len() <= 2 && date(n, 1, None).is_some() && day_follows(r, lang, t, end) {
            return Some((day(r, n)?, end));
        }
    }
    if let Value::Range(a, b) = value
        && units.is_none()
        && scales.is_none()
        && let Some(words) = year_range(r, t, i, run, (a, b))
    {
        return Some((words, end));
    }
    let written_noun = |found: &Option<Found>| match found {
        Some(Found::Written(noun)) => Some(noun.gender),
        _ => None,
    };
    let written = written_noun(&scales).or_else(|| written_noun(&units));
    let (scale, mut next, mut dot) = match scales {
        Some(Found::Short(noun, after, ends)) => (Some(noun), after, ends),
        _ => (None, end, false),
    };
    let after_scale = if scale.is_some() {
        noun_at(lang, lang.units, t, next)
    } else {
        units
    };
    let mut unit = match after_scale {
        Some(Found::Short(noun, after, ends)) => {
            (next, dot) = (after, ends);
            Some(noun)
        }
        _ => None,
    };
    if let Some(said) = unit {
        let (named, after, ends) = said_once(lang, t, &value, scale, (said, next, dot));
        (unit, next, dot) = (Some(named), after, ends);
    }
    let gender = scale.or(unit).map(|noun| noun.gender).or(written);
    let mut words = amount(r, lang, value, gender, scale, unit)?;
    if !dot && ends_with_scale(lang, &words) {
        match noun_at(lang, lang.units, t, next) {
            Some(Found::Written(noun)) => {
                words = with_unit(r, lang, words, noun, false);
                next += usize::from(is(t.get(next), Kind::Space)) + 1;
            }
            _ if noun_follows(r, t, next, true) => return None,
            _ => {}
        }
    }
    Some((format!("{words}{}", if dot { "." } else { "" }), next))
}

/// `run`, the digits of a phone number with nothing between, cut as [`Phone::pairs`] says.
fn cut<'a>(r: &Romance, run: &'a str) -> Vec<&'a str> {
    let size = if r.phone.pairs { 2 } else { 3 };
    let mut groups = Vec::new();
    let mut rest = run;
    while rest.len() >= 2 * size
        && let Some((group, more)) = rest.split_at_checked(size)
    {
        groups.push(group);
        rest = more;
    }
    groups.push(rest);
    groups
}

/// The digits of a phone number at `at` ([`Phone`]; `coded`: after the country code), one by one,
/// a comma between groups. With a phone's shape: `None` when a unit, a currency or a scale word
/// follows (an amount); as written when neither the country code nor a cue is there and it is one
/// run, grouped like thousands, or a word that may be a noun follows. `None` for one run that is
/// part of a longer number ("3456789012,5"), or that ends in "000" with no country code and no
/// cue. As written when two numbers or more with only spaces between have no phone's shape. `None`
/// when no number is at `at`.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn phone(r: &Romance, lang: &Lang, t: &[Token], at: usize, coded: bool) -> Option<Said> {
    if !is(t.get(at), Kind::Num) {
        return None;
    }
    let end = phone_end(t, at);
    let mut groups = Vec::new();
    for token in &t[at..end] {
        match token.kind {
            Kind::Num => groups.extend(
                token
                    .text
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|group| !group.is_empty()),
            ),
            Kind::Space => {}
            _ if token.text == "-" => {}
            _ => return None,
        }
    }
    let count: usize = groups.iter().map(|group| group.len()).sum();
    let spaced = t[at..end].iter().all(|token| token.text != "-");
    let one_run = groups.len() == 1;
    if one_run && (super::run(t, at).end > end || is(t.get(end), Kind::Word)) {
        return None;
    }
    let valid = count == r.phone.digits
        && (one_run
            || groups
                .iter()
                .all(|group| (2..=r.phone.longest).contains(&group.len())))
        && groups[0].starts_with(|c| r.phone.first.contains(c));
    if valid
        && (noun_at(lang, lang.units, t, end).is_some()
            || noun_at(lang, lang.scales(), t, end).is_some())
    {
        return None;
    }
    let thousands = spaced && groups.iter().skip(1).all(|group| group.len() == 3);
    let counted = noun_follows(r, t, end, false);
    let sure = coded
        || among_three_before(t, at, r.phone.cues)
        || among_three_before(t, at, r.phone.doubtful_cues)
        || !counted
            && !groups.last().is_some_and(|group| group.ends_with("000"))
            && (in_clause_before(t, at, r.phone.cues) || doubtful_in_clause_before(r, t, at));
    if one_run && !sure && groups[0].ends_with("000") {
        return None;
    }
    if valid && !sure && (thousands || counted) {
        return Some(written(t, at, end));
    }
    if !valid {
        let numbers = t[at..end]
            .iter()
            .filter(|token| token.kind == Kind::Num)
            .count();
        return (numbers >= 2 && spaced).then(|| written(t, at, end));
    }
    if one_run {
        groups = cut(r, groups[0]);
    }
    let words: Vec<String> = groups
        .iter()
        .map(|group| match group.parse() {
            Ok(n) if r.phone.pairs && group.len() == 2 && !group.starts_with('0') => {
                cardinal(r.code, n, None)
            }
            _ => digit_words(r, group),
        })
        .collect::<Option<_>>()?;
    Some((words.join(", "), end))
}

/// Before the shared rules at any token: a minus glued to a number ("-3 °C"), a country code
/// before a phone number ("+34 912 345 678"), a Roman numeral after a century word ("siglo XXI"),
/// a currency sign before a number after a word that elides ([`sign_first`]).
pub(super) fn token(r: &Romance, lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    super::minus(lang, t, i, r.minus, false)
        .or_else(|| country(r, lang, t, i))
        .or_else(|| century(r, t, i))
        .or_else(|| sign_first(r, lang, t, i))
}

/// A currency sign and the number after it, after a word of [`Romance::elided`]: the shared
/// words, by [`elision`] ("de €1" stays as written).
fn sign_first(r: &Romance, lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    if t[i].kind == Kind::Num || !after_elided(r, t, i) {
        return None;
    }
    Some(elision(r, t, i, super::number(lang, t, i)?))
}

/// `+`, the country code and a space before a phone number: all of it in words.
fn country(r: &Romance, lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    let code = t.get(i + 1)?;
    if t[i].text != "+" || code.text != r.phone.country || !is(t.get(i + 2), Kind::Space) {
        return None;
    }
    let (words, next) = phone(r, lang, t, i + 3, true)?;
    if words == written(t, i + 3, next).0 {
        return None;
    }
    let code = digit_words(r, code.text)?;
    Some((format!("{} {code}, {words}", r.plus), next))
}

/// A Roman numeral 1–30 after a word of [`Romance::centuries`] and a space, as the number's words,
/// or as the masculine ordinal by [`Romance::ordinal_centuries`].
fn century(r: &Romance, t: &[Token], i: usize) -> Option<Said> {
    let after = i >= 2
        && t[i - 1].kind == Kind::Space
        && r.centuries.contains(&t[i - 2].text.to_lowercase().as_str());
    if !after || t[i].kind != Kind::Word {
        return None;
    }
    let n = roman(t[i].text)?;
    let ordinal = r
        .ordinals
        .get(usize::try_from(n).ok()? - 1)
        .filter(|_| r.ordinal_centuries);
    match ordinal {
        Some(row) => Some((row.masculine.to_owned(), i + 1)),
        None => Some((cardinal(r.code, n, None)?, i + 1)),
    }
}

/// The value of a Roman numeral 1–30 in capitals.
pub(super) fn roman(text: &str) -> Option<u64> {
    const TENS: [&str; 4] = ["", "X", "XX", "XXX"];
    const ONES: [&str; 10] = ["", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX"];
    (1..=30)
        .find(|&n| format!("{}{}", TENS[n / 10], ONES[n % 10]) == text)
        .map(|n| n as u64)
}
