//! What a phrase about files says: the kind and the time of the files, and the words left over
//! for the search in their names.
//! Pure; whole words of the text against the phrases of `understood.tsv`, in every language at
//! once. The file has one `lang<TAB>meaning<TAB>phrase` per line; `parse` knows the meanings.
//! `skip` is a glue word, which says nothing beside a kind, a time or words in quotes. One that
//! ends with an apostrophe (`d'`) is an elision: it is a word of its own also when the next one
//! follows without a blank, unless that begins with a consonant (`l'viv`). Of several kinds the
//! first counts, but a document gives way to a PDF, a spreadsheet or a presentation; of several
//! times the first.
//! A counted phrase has the place `{n}` for one number: digits, also inside a word (`{n}日前`), or a
//! word of `NUMBERS`. A phrase without the place wins over a counted one of as many words.
//! A weekday, the weekend or a year is a time only with a word that makes it one (`last friday`,
//! `on friday`, `from 2021`), and no phrase is a bare weekday, a year or a season: those are words
//! of names. `name` is a phrase that holds such a time but means another one (`antes de {n}`); it
//! stays in the name. A week begins on Monday in every language.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use toolcrab_core::calendar::{civil_from_days, days_from_civil};

use super::times::{Named, Period, Times};
use crate::service::files::kind::FileKind;
use crate::service::fold::{fold, is_separator};

const PHRASES: &str = include_str!("understood.tsv");

/// Where a counted phrase has its number.
const PLACE: &str = "{n}";

/// The words for 2 to 10 in the languages with blanks, each as [`key`] gives it.
const NUMBERS: [(u32, &str); 9] = [
    (
        2,
        "two два две двух дві двох zwei dos deux due dois duas iki",
    ),
    (3, "three три трех трьох drei tres trois tre uc"),
    (
        4,
        "four четыре четырех чотири чотирьох vier cuatro quatre quattro quatro dort",
    ),
    (
        5,
        "five пять пяти п'ять п'яти п'ятьох funf fuenf cinco cinq cinque bes",
    ),
    (6, "six шесть шести шість шістьох sechs seis sei alti"),
    (
        7,
        "seven семь семи сім сімох sieben siete sept sette sete yedi",
    ),
    (
        8,
        "eight восемь восьми вісім вісьмох acht ocho huit otto oito sekiz",
    ),
    (
        9,
        "nine девять девяти дев'ять дев'яти дев'ятьох neun nueve neuf nove dokuz",
    ),
    (10, "ten десять десяти десятьох zehn diez dix dieci dez on"),
];

/// 2 to 10 inside a Japanese word.
const KANJI: &str = "二三四五六七八九十";

/// A value and the words that said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<T> {
    pub value: T,
    /// The bytes of the text from the first of the words to the end of the last.
    pub range: Range<usize>,
}

/// A phrase about files, taken apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Understood {
    /// What to look for in the names. When words were left out: the others, as written, with one
    /// space between them. Else the whole text, without its outer blanks and its quote marks.
    pub name: String,
    /// Whether `name` lacks words of the text: those of the kind and the time, and glue.
    pub leaves_out: bool,
    pub kind: Option<Found<FileKind>>,
    /// Seen from the day of the `Times` it was understood with.
    pub time: Option<Found<Named>>,
}

/// What `text` says: the first kind and the first time in it, but a [`FileKind::Document`] gives
/// way to the first PDF, spreadsheet or presentation. Words that say the kind or the time again,
/// or a document beside one of those three, are left out of the name; those of another kind or
/// time stay in it, without the glue among them. A time that `times` do not name, as one before
/// 1970, counts as none.
/// Words in double quotes (`"…"`, `“…”`, `„…“`, `„…”`, `«…»`, `»…«`) or in `「…」` and `『…』` are
/// only ever a name; a quote that is not closed goes on to the end. So is a word that begins or
/// ends with a slash, or stands next to a lone one: it names a folder.
///
/// A text of one word between blanks says neither: the list must not turn to documents at the
/// `doc` of `docker`, and `documents` is the name of a folder too.
pub fn understand(text: &str, times: &Times) -> Understood {
    if text.split_whitespace().nth(1).is_none() {
        let (_, unquoted) = split(text);
        return Understood {
            name: unquoted.trim().to_string(),
            ..Understood::default()
        };
    }
    read(text, times)
}

/// [`understand`] for a text of any number of words.
fn read(text: &str, times: &Times) -> Understood {
    let (words, unquoted) = split(text);
    let mut kind: Option<Found<FileKind>> = None;
    let mut time: Option<Found<Named>> = None;
    let mut has_glue = false;
    let mut name: Vec<&str> = Vec::new();
    let mut rest = &words[..];
    while let Some(first) = rest.first() {
        let Some((count, meaning)) = phrase_at(rest, table()) else {
            name.push(first.written);
            rest = &rest[1..];
            continue;
        };
        let (said, after) = rest.split_at(count);
        rest = after;
        let range = first.range.start..said[count - 1].range.end;
        let is_used = match meaning {
            Meaning::Skip => {
                has_glue = true;
                true
            }
            Meaning::Kind(value) => match kind.as_ref().map(|found| found.value) {
                Some(known) if known == value || narrows(known, value) => true,
                Some(known) if !narrows(value, known) => false,
                _ => {
                    kind = Some(Found { value, range });
                    true
                }
            },
            Meaning::Name => false,
            Meaning::Time(when) => match (named(when, times), &time) {
                (None, _) => false,
                (Some(value), Some(known)) => value == known.value,
                (Some(value), None) => {
                    time = Some(Found { value, range });
                    true
                }
            },
        };
        if !is_used {
            for word in said {
                if word.is_glue() {
                    has_glue = true;
                } else {
                    name.push(word.written);
                }
            }
        }
    }
    let has_quoted = words.iter().any(|word| word.is_quoted);
    let leaves_out = kind.is_some() || time.is_some() || (has_glue && has_quoted);
    let name = match leaves_out {
        true => name.join(" "),
        false => unquoted.trim().to_string(),
    };
    Understood {
        name,
        leaves_out,
        kind,
        time,
    }
}

/// Whether `kind` is one that people also call `general`: a PDF is a document to them.
fn narrows(kind: FileKind, general: FileKind) -> bool {
    use FileKind::*;
    general == Document && matches!(kind, Pdf | Spreadsheet | Presentation)
}

/// `text` with the words of `range`, a range that [`understand`] found in it, in double quotes:
/// they are a part of the name from then on.
pub fn literal(text: &str, range: Range<usize>) -> String {
    let (before, said, after) = (
        &text[..range.start],
        &text[range.clone()],
        &text[range.end..],
    );
    format!("{before}\"{said}\"{after}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    Kind(FileKind),
    Time(When),
    Skip,
    /// Words that stay in the name, though they or a part of them would else say a time.
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    Today,
    Yesterday,
    PastWeek,
    LastMonth,
    /// The newest month of this number, 1 to 12.
    Month(i64),
    DayBeforeYesterday,
    /// Its Monday to today.
    ThisWeek,
    ThisMonth,
    ThisYear,
    LastYear,
    /// The newest Saturday and Sunday that are both before today.
    LastWeekend,
    /// The newest Saturday, which may be today, and the Sunday after it if that has begun.
    Weekend,
    /// The newest day before today that is this weekday, 1 (Monday) to 7.
    OnWeekday(i64),
    /// From the day of [`When::OnWeekday`] to today.
    SinceWeekday(i64),
    /// The one day that many days before today. This and the next four have the number 0 in the
    /// phrase file and that of the text once matched.
    DaysAgo(i64),
    /// From that many days before today to today.
    LastDays(i64),
    LastWeeks(i64),
    /// From the same day that many months back, or the last day of a shorter month, to today.
    LastMonths(i64),
    Year(i64),
}

impl Meaning {
    /// The meaning `key` of the phrase file.
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "folder" => Meaning::Kind(FileKind::Folder),
            "document" => Meaning::Kind(FileKind::Document),
            "pdf" => Meaning::Kind(FileKind::Pdf),
            "spreadsheet" => Meaning::Kind(FileKind::Spreadsheet),
            "presentation" => Meaning::Kind(FileKind::Presentation),
            "image" => Meaning::Kind(FileKind::Image),
            "audio" => Meaning::Kind(FileKind::Audio),
            "video" => Meaning::Kind(FileKind::Video),
            "archive" => Meaning::Kind(FileKind::Archive),
            "code" => Meaning::Kind(FileKind::Code),
            "today" => Meaning::Time(When::Today),
            "yesterday" => Meaning::Time(When::Yesterday),
            "past_week" => Meaning::Time(When::PastWeek),
            "last_month" => Meaning::Time(When::LastMonth),
            "day_before_yesterday" => Meaning::Time(When::DayBeforeYesterday),
            "this_week" => Meaning::Time(When::ThisWeek),
            "this_month" => Meaning::Time(When::ThisMonth),
            "this_year" => Meaning::Time(When::ThisYear),
            "last_year" => Meaning::Time(When::LastYear),
            "last_weekend" => Meaning::Time(When::LastWeekend),
            "weekend" => Meaning::Time(When::Weekend),
            "days_ago" => Meaning::Time(When::DaysAgo(0)),
            "last_days" => Meaning::Time(When::LastDays(0)),
            "last_weeks" => Meaning::Time(When::LastWeeks(0)),
            "last_months" => Meaning::Time(When::LastMonths(0)),
            "year" => Meaning::Time(When::Year(0)),
            "skip" => Meaning::Skip,
            "name" => Meaning::Name,
            _ => {
                let (name, number) = key.rsplit_once('_')?;
                let number = number.parse().ok()?;
                Meaning::Time(match (name, number) {
                    ("month", 1..=12) => When::Month(number),
                    ("on_weekday", 1..=7) => When::OnWeekday(number),
                    ("since_weekday", 1..=7) => When::SinceWeekday(number),
                    _ => return None,
                })
            }
        })
    }

    /// The meaning of a counted phrase with `number` in its place; `None` when it cannot have that
    /// one.
    fn with(self, number: Number) -> Option<Self> {
        let n = i64::from(number.value);
        let when = match self {
            Meaning::Time(When::Year(_)) | Meaning::Name if !number.is_year => return None,
            Meaning::Name => return Some(self),
            Meaning::Time(When::Year(_)) => When::Year(n),
            Meaning::Time(_) if n == 0 => return None,
            Meaning::Time(When::DaysAgo(_)) => When::DaysAgo(n),
            Meaning::Time(When::LastDays(_)) => When::LastDays(n),
            Meaning::Time(When::LastWeeks(_)) => When::LastWeeks(n),
            Meaning::Time(When::LastMonths(_)) => When::LastMonths(n),
            _ => return None,
        };
        Some(Meaning::Time(when))
    }
}

/// All of the time that `when` means, if `times` name it.
fn named(when: When, times: &Times) -> Option<Named> {
    let today = times.today();
    let (this_year, this_month, _) = civil_from_days(today);
    let period = match when {
        When::Today => Period::Today,
        When::Yesterday => Period::Yesterday,
        When::PastWeek => Period::PastWeek,
        When::LastMonth => {
            if this_month == 1 {
                Period::Month {
                    month: 12,
                    year: Some(this_year - 1),
                }
            } else {
                Period::Month {
                    month: this_month - 1,
                    year: None,
                }
            }
        }
        When::Month(number) => return times.newest_month(number),
        When::DayBeforeYesterday => return times.days(today - 2, today - 2),
        When::ThisWeek => return times.days(newest_weekday(1, today), today),
        When::ThisMonth => return times.newest_month(this_month),
        When::ThisYear => return times.year(this_year),
        When::LastYear => return times.year(this_year - 1),
        When::LastWeekend => {
            let sunday = newest_weekday(7, today - 1);
            return times.days(sunday - 1, sunday);
        }
        When::Weekend => {
            let saturday = newest_weekday(6, today);
            return times.days(saturday, saturday + 1);
        }
        When::OnWeekday(number) => {
            let day = newest_weekday(number, today - 1);
            return times.days(day, day);
        }
        When::SinceWeekday(number) => {
            return times.days(newest_weekday(number, today - 1), today);
        }
        When::DaysAgo(1) => Period::Yesterday,
        When::DaysAgo(number) => return times.days(today - number, today - number),
        When::LastDays(7) | When::LastWeeks(1) => Period::PastWeek,
        When::LastDays(number) => return times.days(today - number, today),
        When::LastWeeks(number) => return times.days(today - 7 * number, today),
        When::LastMonths(number) => return times.days(months_before(today, number), today),
        When::Year(number) => return times.year(number),
    };
    times.named(period)
}

/// The newest day up to the day `last` that is the weekday `number`, 1 (Monday) to 7; all are local
/// day numbers.
fn newest_weekday(number: i64, last: i64) -> i64 {
    // Day 0 was a Thursday.
    last - (last + 4 - number).rem_euclid(7)
}

/// The same day of the month `months` months before the day `today`, or the last day of that month
/// when it is shorter; both are local day numbers.
fn months_before(today: i64, months: i64) -> i64 {
    let (year, month, day) = civil_from_days(today);
    let first_of =
        |months: i64| days_from_civil(months.div_euclid(12), months.rem_euclid(12) + 1, 1);
    let months = year * 12 + month - 1 - months;
    (first_of(months) + day - 1).min(first_of(months + 1) - 1)
}

/// A number that a text has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Number {
    value: u32,
    /// Whether it is written as a year: with four digits.
    is_year: bool,
}

/// `key` with [`PLACE`] for the one number in it, and that number.
fn counted(key: &str) -> Option<(String, Number)> {
    if let Some(&value) = table().numbers.get(key) {
        let is_year = false;
        return Some((PLACE.to_string(), Number { value, is_year }));
    }
    let digit = |c: char| match c {
        '０'..='９' => Some(u32::from(c) - u32::from('０')),
        _ => c.to_digit(10),
    };
    let is_part = |c: char| digit(c).is_some() || KANJI.contains(c);
    let (before, from) = key.split_at(key.find(is_part)?);
    let after = from.trim_start_matches(is_part);
    if after.contains(is_part) {
        return None;
    }
    let written = &from[..from.len() - after.len()];
    let mut chars = written.chars();
    let number = match (chars.next(), chars.next()) {
        (Some(one), None) if KANJI.contains(one) => Number {
            value: (2..).zip(KANJI.chars()).find(|(_, c)| *c == one)?.0,
            is_year: false,
        },
        _ => Number {
            value: written.chars().try_fold(0u32, |value, c| {
                value.checked_mul(10)?.checked_add(digit(c)?)
            })?,
            is_year: written.chars().count() == 4,
        },
    };
    Some((format!("{before}{PLACE}{after}"), number))
}

/// A part of the text between blanks and quote marks that has more than punctuation, or a slash.
/// An elision that such a part begins with is a word of its own.
struct Word<'t> {
    written: &'t str,
    /// Its bytes in the text without the punctuation around it, but with the apostrophe of an
    /// elision.
    range: Range<usize>,
    /// What phrases are compared with; punctuation inside it stays, so that a file name such as
    /// `march-report.pdf` is one word and says nothing. `None` for a word that is only ever a
    /// name: a quoted one, or one with a slash at its edge or next to a lone slash.
    key: Option<String>,
    /// [`counted`] of the key.
    counted: Option<(String, Number)>,
    is_quoted: bool,
}

impl<'t> Word<'t> {
    fn new(text: &'t str, whole: Range<usize>, is_quoted: bool) -> Option<Self> {
        let written = &text[whole.clone()];
        let bare = written.trim_start_matches(is_separator);
        let start = whole.end - bare.len();
        let bare = bare.trim_end_matches(is_separator);
        let range = start..start + bare.len();
        let has_edge_slash =
            text[whole.start..start].contains('/') || text[range.end..whole.end].contains('/');
        (!bare.is_empty() || has_edge_slash).then(|| {
            let key = (!is_quoted && !has_edge_slash).then(|| key(bare));
            Self {
                written,
                range,
                counted: key.as_deref().and_then(counted),
                key,
                is_quoted,
            }
        })
    }

    /// The words of this one, the part `whole` of `text`: itself, or an elision and the rest.
    fn cut(self, text: &'t str, whole: Range<usize>) -> impl Iterator<Item = Self> + use<'t> {
        let elision = match self.key {
            Some(_) => Self::elision(text, whole.start, self.range.start..whole.end),
            None => None,
        };
        let rest = match &elision {
            Some(elision) => Self::new(text, elision.range.end..whole.end, false),
            None => Some(self),
        };
        elision.into_iter().chain(rest)
    }

    /// The elision that `range` of `text` begins with, written from `start` on.
    fn elision(text: &'t str, start: usize, range: Range<usize>) -> Option<Self> {
        let (at, apostrophe) = text[range.clone()]
            .char_indices()
            .find(|(_, c)| matches!(c, '\'' | '’'))?;
        let end = range.start + at + apostrophe.len_utf8();
        let key = key(&text[range.start..end]);
        let is_elision = table().meanings.get(&key) == Some(&Meaning::Skip)
            && can_follow_elision(&text[end..range.end]);
        is_elision.then(|| Self {
            written: &text[start..end],
            range: range.start..end,
            key: Some(key),
            counted: None,
            is_quoted: false,
        })
    }

    /// Whether the word says nothing by itself.
    fn is_glue(&self) -> bool {
        let key = self.key.as_ref();
        key.is_some_and(|key| table().meanings.get(key) == Some(&Meaning::Skip))
    }

    fn is_lone_slash(&self) -> bool {
        self.written == "/" && !self.is_quoted
    }
}

/// Whether an apostrophe before `rest` may end an elision: not before a Latin consonant, as in
/// `Dell's` and `l'viv`. An `h` may be silent, and the name of a letter may begin with a vowel
/// (`l'SMS`).
fn can_follow_elision(rest: &str) -> bool {
    let is_vowel_or_h = |c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h');
    let begins_with_consonant =
        fold(rest).starts_with(|c: char| c.is_ascii_alphabetic() && !is_vowel_or_h(c));
    !begins_with_consonant || !rest.contains(char::is_lowercase)
}

/// The form in which one word of a text and of a phrase are compared. Each mark that a keyboard
/// gives for an apostrophe is `'`: the Ukrainian layouts of macOS type `ʼ`.
fn key(word: &str) -> String {
    fold(word).replace(['’', 'ʼ', '‘', 'ʻ', '`', '´'], "'")
}

/// The words of `text`, and `text` without its quote marks; one between two letters leaves a
/// space there, so that they do not become one word.
fn split(text: &str) -> (Vec<Word<'_>>, String) {
    let mut parts = Vec::new();
    let mut add = |whole: Range<usize>, is_quoted| {
        parts.extend(Word::new(text, whole.clone(), is_quoted).map(|word| (whole, word)));
    };
    let mut unquoted = String::with_capacity(text.len());
    // The marks that end the quote the scan is in.
    let mut closing: Option<&[char]> = None;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        let is_mark = match closing {
            Some(marks) => marks.contains(&c),
            None => closing_marks(c).is_some(),
        };
        if !is_mark {
            unquoted.push(c);
        }
        if !is_mark && !c.is_whitespace() {
            continue;
        }
        add(start..at, closing.is_some());
        start = at + c.len_utf8();
        if is_mark {
            closing = match closing {
                Some(_) => None,
                None => closing_marks(c),
            };
            if unquoted.ends_with(char::is_alphanumeric)
                && text[start..].starts_with(char::is_alphanumeric)
            {
                unquoted.push(' ');
            }
        }
    }
    add(start..text.len(), closing.is_some());

    for i in 0..parts.len() {
        if parts[i].1.is_lone_slash() {
            let end = parts.len().min(i + 2);
            for (_, word) in &mut parts[i.saturating_sub(1)..end] {
                word.key = None;
            }
        }
    }
    let words = parts
        .into_iter()
        .flat_map(|(whole, word)| word.cut(text, whole))
        .collect();
    (words, unquoted)
}

/// The marks that end a quote begun with `opening`; `None` when that begins no quote.
fn closing_marks(opening: char) -> Option<&'static [char]> {
    match opening {
        '"' => Some(&['"']),
        '“' => Some(&['”']),
        '„' => Some(&['“', '”']),
        '«' => Some(&['»']),
        '»' => Some(&['«']),
        '「' => Some(&['」']),
        '『' => Some(&['』']),
        _ => None,
    }
}

/// The phrase `words` begin with, as its number of words and its meaning: the longest one that is
/// not glue, else the longest glue.
fn phrase_at(words: &[Word], table: &Table) -> Option<(usize, Meaning)> {
    let mut joined = String::new();
    // `joined` with the place of a counted phrase for its first number.
    let mut with_place: Option<(String, Number)> = None;
    let mut found = None;
    for (i, word) in words.iter().enumerate() {
        let Some(key) = &word.key else { break };
        // Nothing stands between an elision and the rest of its part.
        let blank = match i > 0 && words[i - 1].range.end < word.range.start {
            true => " ",
            false => "",
        };
        if let Some((text, _)) = &mut with_place {
            text.push_str(blank);
            text.push_str(key);
        } else if let Some((masked, number)) = &word.counted {
            with_place = Some((format!("{joined}{blank}{masked}"), *number));
        }
        joined.push_str(blank);
        joined.push_str(key);
        let counted_len = with_place
            .as_ref()
            .map_or(usize::MAX, |(text, _)| text.len());
        if joined.len().min(counted_len) > table.longest {
            break;
        }
        let literal = table.meanings.get(&joined).copied();
        let counted = || {
            let (text, number) = with_place.as_ref()?;
            table.counted.get(text)?.with(*number)
        };
        let meaning = literal
            .filter(|meaning| *meaning != Meaning::Skip)
            .or_else(counted)
            .or(literal);
        match (meaning, found) {
            (None, _) => {}
            (Some(Meaning::Skip), Some((_, known))) if known != Meaning::Skip => {}
            (Some(meaning), _) => found = Some((i + 1, meaning)),
        }
    }
    found
}

struct Table {
    /// By the phrase, each word as [`key`] gives it.
    meanings: HashMap<String, Meaning>,
    /// The same for the phrases with [`PLACE`].
    counted: HashMap<String, Meaning>,
    /// By the words of [`NUMBERS`].
    numbers: HashMap<&'static str, u32>,
    /// The bytes of the longest phrase.
    longest: usize,
}

impl Table {
    /// That of the lines of `phrases`, which must parse.
    fn new(phrases: &str) -> Self {
        let mut meanings = HashMap::new();
        let mut counted = HashMap::new();
        let mut longest = 0;
        for (_, meaning, phrase) in parse(phrases).expect("the phrases parse") {
            let key = phrase_key(phrase);
            longest = longest.max(key.len());
            let phrases = match key.contains(PLACE) {
                true => &mut counted,
                false => &mut meanings,
            };
            let known = phrases.entry(key).or_insert(meaning);
            if *known == Meaning::Skip {
                *known = meaning;
            }
        }
        let numbers = NUMBERS.iter();
        Self {
            meanings,
            counted,
            numbers: numbers
                .flat_map(|(number, words)| words.split(' ').map(|word| (word, *number)))
                .collect(),
            longest,
        }
    }
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| Table::new(PHRASES))
}

fn phrase_key(phrase: &str) -> String {
    let words: Vec<String> = phrase.split_whitespace().map(key).collect();
    words.join(" ")
}

/// The language, the meaning and the phrase of each line of `text`, empty lines skipped; the
/// number of the first line that is not `lang<TAB>meaning<TAB>phrase` with a known meaning.
fn parse(text: &str) -> Result<Vec<(&str, Meaning, &str)>, usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(i, line)| {
            let fields: Vec<&str> = line.split('\t').collect();
            match (
                &fields[..],
                fields.get(1).and_then(|key| Meaning::from_key(key)),
            ) {
                (&[lang, _, phrase], Some(meaning))
                    if !lang.is_empty() && !phrase.trim().is_empty() =>
                {
                    Ok((lang, meaning, phrase))
                }
                _ => Err(i + 1),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use toolcrab_core::calendar::days_from_civil;

    use super::*;
    use crate::service::files::find::Between;
    use crate::ui::times::{Name, days_text};

    const LANGS: [&str; 10] = ["en", "uk", "ru", "de", "es", "fr", "it", "ja", "pt", "tr"];

    const KINDS: [FileKind; 10] = [
        FileKind::Folder,
        FileKind::Document,
        FileKind::Pdf,
        FileKind::Spreadsheet,
        FileKind::Presentation,
        FileKind::Image,
        FileKind::Audio,
        FileKind::Video,
        FileKind::Archive,
        FileKind::Code,
    ];

    /// The periods seen from noon of a day.
    fn seen_from(year: i64, month: i64, day: i64) -> Times {
        let noon = days_from_civil(year, month, day) * 86_400 + 43_200;
        Times::at(noon as u64, |_| 0)
    }

    fn times() -> Times {
        seen_from(2026, 12, 24)
    }

    fn month(month: i64) -> Period {
        Period::Month { month, year: None }
    }

    fn month_of(year: i64, month: i64) -> Period {
        let year = Some(year);
        Period::Month { month, year }
    }

    type Said<'t, T> = Option<(T, &'t str)>;

    /// The name, and the kind and the period of the time, each with the words at its range; also
    /// those that one word alone would say.
    fn said<'t>(text: &'t str, times: &Times) -> (String, Said<'t, FileKind>, Said<'t, Period>) {
        let read = read(text, times);
        if text.split_whitespace().count() > 1 {
            assert_eq!(understand(text, times), read, "{text:?}");
        }
        let Understood {
            name, kind, time, ..
        } = read;
        (
            name,
            kind.map(|found| (found.value, &text[found.range])),
            time.map(|found| match found.value.name {
                Name::Period(period) => (period, &text[found.range]),
                Name::Days { .. } => panic!("{text:?} names days"),
            }),
        )
    }

    #[track_caller]
    fn check(text: &str, name: &str, kind: Said<FileKind>, time: Said<Period>) {
        assert_eq!(said(text, &times()), (name.into(), kind, time), "{text:?}");
    }

    #[track_caller]
    fn check_plain(text: &str, name: &str) {
        check(text, name, None, None);
    }

    #[test]
    fn a_text_of_one_word_is_only_a_name() {
        let times = times();
        let plain = |name: &str| Understood {
            name: name.into(),
            ..Understood::default()
        };
        for text in ["", "pdf", "documents", "yesterday", "may", "код", "(pdf)"] {
            assert_eq!(understand(text, &times), plain(text));
        }
        assert_eq!(understand(" pdf ", &times), plain("pdf"));
        assert_eq!(understand("\"pdf\"", &times), plain("pdf"));

        for (word, says) in [
            ("docker", "doc"),
            ("photoshop", "photo"),
            ("maybe", "may"),
            ("кодекс", "код"),
        ] {
            let alone = read(says, &times);
            assert!(alone.kind.is_some() || alone.time.is_some(), "{says}");
            for (at, c) in word.char_indices() {
                let typed = &word[..at + c.len_utf8()];
                assert_eq!(understand(typed, &times), plain(typed));
            }
        }
        for text in [
            "all photos",
            "my pdfs",
            "files from yesterday",
            "last week",
            "pdf invoice",
        ] {
            let Understood { kind, time, .. } = understand(text, &times);
            assert!(kind.is_some() || time.is_some(), "{text}");
        }
    }

    #[test]
    fn a_kind_a_time_and_a_name_are_told_apart_in_each_language() {
        use FileKind::*;
        let week = Period::PastWeek;
        for (text, name, kind, time) in [
            (
                "pdf from last week about the invoice",
                "invoice",
                (Pdf, "pdf"),
                (week, "last week"),
            ),
            (
                "show me all my photos of Anna from the last 7 days",
                "Anna",
                (Image, "photos"),
                (week, "last 7 days"),
            ),
            (
                "yesterday's slide deck called Q3 Plan",
                "Q3 Plan",
                (Presentation, "slide deck"),
                (Period::Yesterday, "yesterday's"),
            ),
            (
                "pdf за минулий тиждень про рахунок",
                "рахунок",
                (Pdf, "pdf"),
                (week, "минулий тиждень"),
            ),
            (
                "знайди мені таблиці з минулого тижня під назвою Бюджет",
                "Бюджет",
                (Spreadsheet, "таблиці"),
                (week, "минулого тижня"),
            ),
            (
                "вчорашні картинки з Києва",
                "Києва",
                (Image, "картинки"),
                (Period::Yesterday, "вчорашні"),
            ),
            (
                "pdf за прошлую неделю про счёт",
                "счёт",
                (Pdf, "pdf"),
                (week, "прошлую неделю"),
            ),
            (
                "покажи фотографии с прошлой недели из Львова",
                "Львова",
                (Image, "фотографии"),
                (week, "прошлой недели"),
            ),
            (
                "презентации за неделю для клиента",
                "клиента",
                (Presentation, "презентации"),
                (week, "за неделю"),
            ),
            (
                "PDF von letzter Woche über die Rechnung",
                "Rechnung",
                (Pdf, "PDF"),
                (week, "letzter Woche"),
            ),
            (
                "muéstrame las fotos de Ana de la semana pasada",
                "Ana",
                (Image, "fotos"),
                (week, "semana pasada"),
            ),
            (
                "les présentations d'hier pour le client",
                "client",
                (Presentation, "présentations"),
                (Period::Yesterday, "d'hier"),
            ),
            (
                "trova le immagini della settimana scorsa chiamate Roma",
                "Roma",
                (Image, "immagini"),
                (week, "settimana scorsa"),
            ),
            (
                "昨日 の PDF 請求書",
                "請求書",
                (Pdf, "PDF"),
                (Period::Yesterday, "昨日"),
            ),
            (
                "planilhas da semana passada sobre o orçamento",
                "orçamento",
                (Spreadsheet, "planilhas"),
                (week, "semana passada"),
            ),
            (
                "geçen haftaki fatura PDF'leri",
                "fatura",
                (Pdf, "PDF'leri"),
                (week, "geçen haftaki"),
            ),
        ] {
            check(text, name, Some(kind), Some(time));
        }
    }

    #[test]
    fn an_everyday_request_leaves_only_its_subject_in_the_name() {
        use FileKind::*;
        let (today, yesterday, week) = (Period::Today, Period::Yesterday, Period::PastWeek);
        let last_month = month(11);
        let mut wrong = Vec::new();
        for (lang, text, name, kind, period) in [
            ("en", "photos taken yesterday", "", Image, yesterday),
            (
                "en",
                "I want to see photos from yesterday",
                "",
                Image,
                yesterday,
            ),
            ("en", "pdf over the last 7 days", "", Pdf, week),
            (
                "en",
                "Can you open the documents we edited last week?",
                "",
                Document,
                week,
            ),
            (
                "en",
                "I need the spreadsheets I received yesterday",
                "",
                Spreadsheet,
                yesterday,
            ),
            (
                "en",
                "I'm looking for the videos we recorded over the past week",
                "",
                Video,
                week,
            ),
            (
                "en",
                "bring up the presentations that Anna sent me last month",
                "Anna",
                Presentation,
                last_month,
            ),
            ("uk", "фото, зроблені вчора", "", Image, yesterday),
            (
                "uk",
                "покажи, будь ласка, документи, які я редагував минулого тижня",
                "",
                Document,
                week,
            ),
            (
                "uk",
                "хочу побачити відео, зняті вчора",
                "",
                Video,
                yesterday,
            ),
            (
                "uk",
                "відкрий таблиці, що ми отримали сьогодні",
                "",
                Spreadsheet,
                today,
            ),
            (
                "uk",
                "мені потрібні презентації, які Анна надіслала минулого місяця",
                "Анна",
                Presentation,
                last_month,
            ),
            ("ru", "фото сделанные вчера", "", Image, yesterday),
            (
                "ru",
                "можешь показать документы, которые я редактировал на прошлой неделе",
                "",
                Document,
                week,
            ),
            (
                "ru",
                "хочу посмотреть видео, снятые вчера",
                "",
                Video,
                yesterday,
            ),
            (
                "ru",
                "открой таблицы, что мы получили сегодня",
                "",
                Spreadsheet,
                today,
            ),
            (
                "ru",
                "мне нужны презентации, которые Анна прислала в прошлом месяце",
                "Анна",
                Presentation,
                last_month,
            ),
            (
                "de",
                "ich möchte die Fotos von gestern sehen",
                "",
                Image,
                yesterday,
            ),
            (
                "de",
                "Kannst du mir die Dokumente zeigen, die wir letzte Woche geschrieben haben?",
                "",
                Document,
                week,
            ),
            (
                "de",
                "öffne die Tabellen, die ich heute erhalten habe",
                "",
                Spreadsheet,
                today,
            ),
            (
                "de",
                "suche nach Videos, die ich während der letzten 7 Tage heruntergeladen habe",
                "",
                Video,
                week,
            ),
            (
                "de",
                "ich brauche die Präsentationen, die Anna mir letzten Monat geschickt hat",
                "Anna",
                Presentation,
                last_month,
            ),
            ("es", "las fotos que hice ayer", "", Image, yesterday),
            (
                "es",
                "¿Puedes mostrarme los documentos que modificamos la semana pasada?",
                "",
                Document,
                week,
            ),
            (
                "es",
                "necesito las hojas de cálculo que recibí ayer",
                "",
                Spreadsheet,
                yesterday,
            ),
            (
                "es",
                "abre los videos descargados durante los últimos 7 días",
                "",
                Video,
                week,
            ),
            (
                "es",
                "me gustaría ver las presentaciones que Ana me envió el mes pasado",
                "Ana",
                Presentation,
                last_month,
            ),
            (
                "fr",
                "je voudrais voir les photos que nous avons prises hier",
                "",
                Image,
                yesterday,
            ),
            (
                "fr",
                "Peux-tu ouvrir les documents que j'ai reçus la semaine dernière ?",
                "",
                Document,
                week,
            ),
            (
                "fr",
                "j'ai besoin des tableaux téléchargés aujourd'hui",
                "",
                Spreadsheet,
                today,
            ),
            (
                "fr",
                "montrez-moi les vidéos filmées pendant les 7 derniers jours",
                "",
                Video,
                week,
            ),
            (
                "it",
                "puoi mostrarmi le foto che abbiamo scattato ieri",
                "",
                Image,
                yesterday,
            ),
            (
                "it",
                "ho bisogno dei documenti ricevuti la settimana scorsa",
                "",
                Document,
                week,
            ),
            (
                "it",
                "apri i video registrati durante gli ultimi 7 giorni",
                "",
                Video,
                week,
            ),
            (
                "it",
                "fammi vedere le presentazioni scaricate oggi",
                "",
                Presentation,
                today,
            ),
            (
                "ja",
                "昨日 撮った 写真 を 見せてください",
                "",
                Image,
                yesterday,
            ),
            ("ja", "先週 私が 書いた 書類を 開いて", "", Document, week),
            (
                "ja",
                "今日 ダウンロードした 動画を 見たい",
                "",
                Video,
                today,
            ),
            (
                "ja",
                "先月 受け取った エクセルを 探してください",
                "",
                Spreadsheet,
                last_month,
            ),
            (
                "pt",
                "Mostra-me as fotos da semana passada",
                "",
                Image,
                week,
            ),
            (
                "pt",
                "você pode abrir os documentos que recebi ontem?",
                "",
                Document,
                yesterday,
            ),
            (
                "pt",
                "preciso das planilhas baixadas durante os últimos 7 dias",
                "",
                Spreadsheet,
                week,
            ),
            (
                "pt",
                "gostaria de ver os vídeos que gravamos na semana passada",
                "",
                Video,
                week,
            ),
            ("tr", "geçen haftaki PDF dosyalarını göster", "", Pdf, week),
            (
                "tr",
                "geçen haftaki düğün fotoğraflarını göster",
                "düğün",
                Image,
                week,
            ),
            (
                "tr",
                "geçen ayki toplantı sunumlarını görmek istiyorum",
                "toplantı",
                Presentation,
                last_month,
            ),
            (
                "tr",
                "dün indirdiğim proje belgelerini açar mısın",
                "proje",
                Document,
                yesterday,
            ),
            (
                "tr",
                "son 7 gün içinde kaydettiğimiz tatil videolarını bulabilir misin",
                "tatil",
                Video,
                week,
            ),
        ] {
            let (left, found, time) = said(text, &times());
            let read = (
                left.as_str(),
                found.map(|(kind, _)| kind),
                time.map(|(period, _)| period),
            );
            if read != (name, Some(kind), Some(period)) {
                wrong.push(format!("{lang} {text:?}: {read:?}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    /// A line of the phrase file with a number in its place, if it has one.
    fn with_number(meaning: Meaning, phrase: &str) -> (Meaning, String) {
        if !phrase.contains(PLACE) {
            return (meaning, phrase.to_string());
        }
        let is_year = matches!(meaning, Meaning::Time(When::Year(_)) | Meaning::Name);
        let value = if is_year { 2021 } else { 5 };
        let meaning = meaning.with(Number { value, is_year });
        let meaning = meaning.unwrap_or_else(|| panic!("{phrase} has no number"));
        (meaning, phrase.replace(PLACE, &value.to_string()))
    }

    #[test]
    fn every_phrase_of_the_file_says_its_meaning_alone_and_between_other_words() {
        let times = times();
        let mut kinds = HashSet::new();
        let mut whens = Vec::new();
        for (lang, meaning, phrase) in parse(PHRASES).unwrap() {
            let (meaning, phrase) = with_number(meaning, phrase);
            let phrase = &*phrase;
            let between = format!("Zed, {phrase}. Quux");
            let kind = match meaning {
                Meaning::Kind(kind) => {
                    kinds.insert((lang, kind));
                    Some((kind, phrase))
                }
                Meaning::Time(when) => {
                    whens.push((lang, when));
                    let named = named(when, &times).expect("each is named on any day");
                    for (text, name) in [(phrase, ""), (&*between, "Zed, Quux")] {
                        let read = read(text, &times);
                        assert_eq!((&*read.name, &read.kind), (name, &None), "{text:?}");
                        let time = read.time.map(|found| (found.value, &text[found.range]));
                        assert_eq!(time, Some((named, phrase)), "{text:?}");
                    }
                    continue;
                }
                Meaning::Skip => {
                    check_plain(phrase, phrase);
                    check_plain(&between, &between);
                    let beside = format!("pdf Zed {phrase} Quux");
                    let kind = Some((FileKind::Pdf, "pdf"));
                    check(&beside, "Zed Quux", kind, None);
                    continue;
                }
                Meaning::Name => {
                    check_plain(phrase, phrase);
                    check_plain(&between, &between);
                    continue;
                }
            };
            check(phrase, "", kind, None);
            check(&between, "Zed, Quux", kind, None);
        }
        for lang in LANGS {
            for kind in KINDS {
                assert!(kinds.contains(&(lang, kind)), "{lang} {kind:?}");
            }
            let named = [
                When::Today,
                When::Yesterday,
                When::PastWeek,
                When::LastMonth,
                When::DayBeforeYesterday,
                When::ThisWeek,
                When::ThisMonth,
                When::ThisYear,
                When::LastYear,
                When::LastWeekend,
                When::Weekend,
                When::DaysAgo(5),
                When::LastDays(5),
                When::LastWeeks(5),
                When::LastMonths(5),
                When::Year(2021),
            ];
            let weekdays = (1..=7).flat_map(|day| [When::OnWeekday(day), When::SinceWeekday(day)]);
            let named = named.into_iter().chain(weekdays);
            for when in named.chain((1..=12).map(When::Month)) {
                assert!(whens.contains(&(lang, when)), "{lang} {when:?}");
            }
        }
    }

    #[test]
    fn each_time_is_its_period() {
        for (texts, period) in [
            (
                [
                    "today",
                    "сьогодні",
                    "сегодня",
                    "heute",
                    "hoy",
                    "aujourd'hui",
                    "oggi",
                    "今日",
                    "hoje",
                    "bugün",
                ],
                Period::Today,
            ),
            (
                [
                    "yesterday",
                    "учора",
                    "вчера",
                    "gestern",
                    "ayer",
                    "hier",
                    "ieri",
                    "昨日",
                    "ontem",
                    "dün",
                ],
                Period::Yesterday,
            ),
            (
                [
                    "past week",
                    "минулому тижні",
                    "прошлой неделе",
                    "letzten 7 Tagen",
                    "últimos 7 días",
                    "7 derniers jours",
                    "ultimi 7 giorni",
                    "先週",
                    "últimos 7 dias",
                    "son 7 gün",
                ],
                Period::PastWeek,
            ),
            (
                [
                    "last month",
                    "минулого місяця",
                    "прошлом месяце",
                    "letzten Monat",
                    "mes pasado",
                    "mois dernier",
                    "mese scorso",
                    "先月",
                    "mês passado",
                    "geçen ay",
                ],
                month(11),
            ),
            (
                [
                    "january",
                    "січень",
                    "январь",
                    "Januar",
                    "enero",
                    "janvier",
                    "gennaio",
                    "1月",
                    "janeiro",
                    "ocak",
                ],
                month(1),
            ),
            (
                [
                    "february",
                    "лютого",
                    "февраля",
                    "Februar",
                    "febrero",
                    "février",
                    "febbraio",
                    "2月",
                    "fevereiro",
                    "şubatta",
                ],
                month(2),
            ),
            (
                [
                    "march",
                    "березні",
                    "марте",
                    "März",
                    "marzo",
                    "mars",
                    "marzo",
                    "3月",
                    "março",
                    "marttan",
                ],
                month(3),
            ),
            (
                [
                    "april",
                    "квітень",
                    "апрель",
                    "April",
                    "abril",
                    "avril",
                    "aprile",
                    "4月",
                    "abril",
                    "nisandaki",
                ],
                month(4),
            ),
            (
                [
                    "may",
                    "травня",
                    "мая",
                    "Mai",
                    "mayo",
                    "mai",
                    "maggio",
                    "5月",
                    "maio",
                    "mayıs ayında",
                ],
                month(5),
            ),
            (
                [
                    "june",
                    "червні",
                    "июне",
                    "Juni",
                    "junio",
                    "juin",
                    "giugno",
                    "6月",
                    "junho",
                    "haziran",
                ],
                month(6),
            ),
            (
                [
                    "july",
                    "липень",
                    "июль",
                    "Juli",
                    "julio",
                    "juillet",
                    "luglio",
                    "7月",
                    "julho",
                    "temmuzda",
                ],
                month(7),
            ),
            (
                [
                    "august",
                    "серпня",
                    "августа",
                    "August",
                    "agosto",
                    "août",
                    "agosto",
                    "8月",
                    "agosto",
                    "ağustos",
                ],
                month(8),
            ),
            (
                [
                    "september",
                    "вересні",
                    "сентябре",
                    "September",
                    "septiembre",
                    "septembre",
                    "settembre",
                    "9月",
                    "setembro",
                    "eylülde",
                ],
                month(9),
            ),
            (
                [
                    "october",
                    "жовтень",
                    "октябрь",
                    "Oktober",
                    "octubre",
                    "octobre",
                    "ottobre",
                    "10月",
                    "outubro",
                    "ekim",
                ],
                month(10),
            ),
            (
                [
                    "november",
                    "листопада",
                    "ноября",
                    "November",
                    "noviembre",
                    "novembre",
                    "novembre",
                    "11月",
                    "novembro",
                    "kasım",
                ],
                month(11),
            ),
            (
                [
                    "december",
                    "грудні",
                    "декабре",
                    "Dezember",
                    "diciembre",
                    "décembre",
                    "dicembre",
                    "12月",
                    "dezembro",
                    "aralık ayı",
                ],
                month(12),
            ),
        ] {
            for text in texts {
                check(text, "", None, Some((period, text)));
            }
        }
    }

    #[test]
    fn a_month_is_the_newest_one_there_is() {
        let january = seen_from(2027, 1, 20);
        for (text, period) in [
            ("last month", month_of(2026, 12)),
            ("december", month_of(2026, 12)),
            ("february", month_of(2026, 2)),
            ("january", month(1)),
        ] {
            let (_, _, time) = said(text, &january);
            assert_eq!(time, Some((period, text)));
        }
    }

    #[test]
    fn a_month_that_has_just_begun_is_understood() {
        let early = seen_from(2026, 12, 3);
        assert_eq!(early.span(month(12)), None);
        let pdf = Some((FileKind::Pdf, "pdf"));
        for (text, name, kind, words) in [
            ("pdf from december", "", pdf, "december"),
            ("pdf за грудень", "", pdf, "грудень"),
            ("pdf за декабрь", "", pdf, "декабрь"),
            ("the report from december", "report", None, "december"),
            ("december pdf of yesterday", "yesterday", pdf, "december"),
        ] {
            let time = Some((month(12), words));
            assert_eq!(said(text, &early), (name.into(), kind, time), "{text}");
        }
    }

    #[test]
    fn a_time_is_understood_with_all_that_its_words_mean() {
        let day = |year, month, day| days_from_civil(year, month, day) * 86_400;
        let between = |first, after: i64| {
            let last = after - 1;
            Some(Between { first, last })
        };
        let november = between(day(2026, 11, 1), day(2026, 12, 1));
        for (today, text, period, expected) in [
            (
                (2026, 12, 24),
                "pdf from december",
                month(12),
                between(day(2026, 12, 1), day(2026, 12, 26)),
            ),
            (
                (2026, 12, 24),
                "photos from the last 7 days",
                Period::PastWeek,
                between(day(2026, 12, 17), day(2026, 12, 26)),
            ),
            (
                (2026, 12, 3),
                "pdf from december",
                month(12),
                between(day(2026, 12, 1), day(2026, 12, 5)),
            ),
            ((2026, 12, 3), "pdf from last month", month(11), november),
            ((2026, 12, 20), "pdf from last month", month(11), None),
            ((2027, 1, 20), "last month", month_of(2026, 12), None),
            (
                (2026, 12, 24),
                "pdf from yesterday",
                Period::Yesterday,
                None,
            ),
        ] {
            let times = seen_from(today.0, today.1, today.2);
            let named = Named {
                name: Name::Period(period),
                between: expected,
            };
            let time = read(text, &times).time.map(|found| found.value);
            assert_eq!(time, Some(named), "{text:?} on {today:?}");
        }
    }

    #[test]
    fn a_time_that_is_not_named_is_not_understood() {
        let plain = |text: &str| (text.to_string(), None, None);
        let pdf = Some((FileKind::Pdf, "pdf"));
        assert_eq!(
            said("pdf за неделю", &Times::default()),
            ("неделю".into(), pdf, None),
            "its glue word is still glue"
        );
        assert_eq!(said("last month", &Times::default()), plain("last month"));
    }

    #[test]
    fn the_first_kind_and_the_first_time_win() {
        check(
            "photos and videos",
            "videos",
            Some((FileKind::Image, "photos")),
            None,
        );
        check(
            "yesterday or last week in today",
            "or last week today",
            None,
            Some((Period::Yesterday, "yesterday")),
        );
        check(
            "pdf сегодня документы за неделю",
            "неделю",
            Some((FileKind::Pdf, "pdf")),
            Some((Period::Today, "сегодня")),
        );
        let image = Some((FileKind::Image, "image"));
        check("image file word cloud", "word cloud", image, None);
        let unnamed = said("\"Anna\" за неделю", &Times::default());
        assert_eq!(unnamed, ("Anna неделю".into(), None, None));
    }

    #[test]
    fn a_second_word_for_the_kind_says_nothing() {
        use FileKind::*;
        for (text, name, kind, said) in [
            ("excel spreadsheets", "", Spreadsheet, "excel"),
            (
                "powerpoint presentation about sales",
                "sales",
                Presentation,
                "powerpoint",
            ),
            ("таблиця excel", "", Spreadsheet, "таблиця"),
            ("photos and pictures of Anna", "Anna", Image, "photos"),
            ("pdf documents", "", Pdf, "pdf"),
            // Whole phrases of the French list.
            ("documents pdf", "", Pdf, "documents pdf"),
            ("documents excel", "", Spreadsheet, "documents excel"),
            ("docs pdf", "", Pdf, "pdf"),
            ("documents and pdf", "", Pdf, "pdf"),
            ("документы pdf", "", Pdf, "pdf"),
            ("excel documents", "", Spreadsheet, "excel"),
            ("docs excel", "", Spreadsheet, "excel"),
            ("documents powerpoint", "", Presentation, "powerpoint"),
            ("docs pdf docs", "", Pdf, "pdf"),
            ("docs pdf excel", "excel", Pdf, "pdf"),
            ("pdf docs excel", "excel", Pdf, "pdf"),
            ("word docs", "", Document, "word docs"),
            ("word files", "", Document, "word files"),
            ("файли word", "", Document, "файли word"),
            ("вордовские файлы", "", Document, "вордовские файлы"),
            ("word report pdf", "word report", Pdf, "pdf"),
            ("photos and videos", "videos", Image, "photos"),
            ("photos documents pdf", "documents pdf", Image, "photos"),
            ("documents photos pdf", "photos", Pdf, "pdf"),
            ("\"pdf\" documents", "pdf", Document, "documents"),
            ("documents \"pdf\"", "pdf", Document, "documents"),
            ("pdf \"documents\"", "documents", Pdf, "pdf"),
            ("Dokumente PDF", "", Pdf, "PDF"),
            ("PDF Dokumente", "", Pdf, "PDF Dokumente"),
            ("Excel Dokumente", "", Spreadsheet, "Excel"),
            ("documentos pdf", "", Pdf, "documentos pdf"),
            ("pdf documentos", "", Pdf, "pdf"),
            ("documentos excel", "", Spreadsheet, "excel"),
            (
                "présentation powerpoint",
                "",
                Presentation,
                "présentation powerpoint",
            ),
            ("powerpoint présentation", "", Presentation, "powerpoint"),
            (
                "documents powerpoint du client",
                "client",
                Presentation,
                "powerpoint",
            ),
            ("documenti powerpoint", "", Presentation, "powerpoint"),
            ("pdf documenti", "", Pdf, "pdf"),
            ("apresentação powerpoint", "", Presentation, "apresentação"),
            ("excel planilhas", "", Spreadsheet, "excel"),
            ("belgeler pdf", "", Pdf, "pdf"),
            ("pdf belgeler", "", Pdf, "pdf"),
            ("書類 PDF", "", Pdf, "PDF"),
            ("PDF の 書類 請求書", "請求書", Pdf, "PDF"),
        ] {
            check(text, name, Some((kind, said)), None);
            let dated = format!("{text} from yesterday");
            let yesterday = Some((Period::Yesterday, "yesterday"));
            check(&dated, name, Some((kind, said)), yesterday);
        }
        let week = Some((Period::PastWeek, "last week"));
        check("pdf documents from last week", "", Some((Pdf, "pdf")), week);
        check(
            "word docs from last week",
            "",
            Some((Document, "word docs")),
            week,
        );
        check(
            "word files from last week",
            "",
            Some((Document, "word files")),
            week,
        );
        let sheet = Some((Spreadsheet, "таблиця"));
        check(
            "таблиця excel за вчора",
            "",
            sheet,
            Some((Period::Yesterday, "вчора")),
        );
        let sheets = Some((Spreadsheet, "documentos de excel"));
        check(
            "documentos de excel de ayer",
            "",
            sheets,
            Some((Period::Yesterday, "ayer")),
        );
    }

    #[test]
    fn the_same_time_again_says_nothing() {
        let yesterday = Some((Period::Yesterday, "yesterday"));
        check("yesterday files from yesterday", "", None, yesterday);
        check("yesterday вчорашні звіти", "звіти", None, yesterday);
        let last = Some((month(11), "last month"));
        check("last month in november", "", None, last);
        check("last month in october", "october", None, last);
    }

    #[test]
    fn each_case_of_a_time_is_understood() {
        let pdf = Some((FileKind::Pdf, "pdf"));
        for (period, phrases) in [
            (
                Period::PastWeek,
                &[
                    "за минулий тиждень",
                    "з минулого тижня",
                    "на минулому тижні",
                    "за попередній тиждень",
                    "від попереднього тижня",
                    "на попередньому тижні",
                    "за останній тиждень",
                    "із останнього тижня",
                    "на останньому тижні",
                    "за останні 7 днів",
                    "з останніх 7 днів",
                    "за останні сім днів",
                    "з останніх семи днів",
                    "за останніх сім днів",
                    "за минулі 7 днів",
                    "з минулих 7 днів",
                    "за минулі сім днів",
                    "з минулих семи днів",
                    "за минулих сім днів",
                    "за прошлую неделю",
                    "с прошлой недели",
                    "на прошлой неделе",
                    "за предыдущую неделю",
                    "от предыдущей недели",
                    "на предыдущей неделе",
                    "за последнюю неделю",
                    "из последней недели",
                    "на последней неделе",
                    "за последние 7 дней",
                    "из последних 7 дней",
                    "за последние семь дней",
                    "из последних семи дней",
                    "за прошлые 7 дней",
                    "из прошлых 7 дней",
                    "за прошлые семь дней",
                    "из прошлых семи дней",
                ][..],
            ),
            (
                month(11),
                &[
                    "за минулий місяць",
                    "з минулого місяця",
                    "у минулому місяці",
                    "за попередній місяць",
                    "від попереднього місяця",
                    "в попередньому місяці",
                    "за прошлый месяц",
                    "с прошлого месяца",
                    "в прошлом месяце",
                    "за предыдущий месяц",
                    "от предыдущего месяца",
                    "в предыдущем месяце",
                ][..],
            ),
        ] {
            for phrase in phrases {
                let (_, time) = phrase.split_once(' ').unwrap();
                check(&format!("pdf {phrase}"), "", pdf, Some((period, time)));
            }
        }
    }

    #[test]
    fn a_text_with_no_kind_and_no_time_stays_as_it_is() {
        for text in [
            "",
            "the invoice for my files",
            "звіт про все",
            "файлы для  Анны",
            "draw.io,  C++ (beta) – 2",
            "2025",
            "monday",
        ] {
            check_plain(text, text);
        }
        check_plain("  all of the files\t", "all of the files");
    }

    /// What the chip of the time in `text` shows for days and years, and its words.
    fn dates<'t>(text: &'t str, times: &Times) -> Option<(String, &'t str)> {
        let found = read(text, times).time?;
        let shown = match found.value.name {
            Name::Days { first, last } => days_text(first, last),
            Name::Period(Period::Year(year)) => year.to_string(),
            Name::Period(period) => format!("{period:?}"),
        };
        Some((shown, &text[found.range]))
    }

    type Date = (i64, i64, i64);

    /// The first day of a time and the first day after it.
    type Days = (Date, Date);

    #[test]
    fn a_time_of_days_has_its_first_and_its_last_second_and_its_dates() {
        let start = |(year, month, day)| days_from_civil(year, month, day) * 86_400;
        let monday = (2026, 12, 21);
        let thursday = (2026, 12, 24);
        let saturday = (2026, 12, 26);
        let sunday = (2026, 12, 27);
        let new_year = (2027, 1, 1);
        let cases: &[(Date, &str, &str, Days)] = &[
            // The day it is seen from, the text, what the chip shows, the days.
            (
                thursday,
                "day before yesterday",
                "2026-12-22",
                ((2026, 12, 22), (2026, 12, 23)),
            ),
            (
                new_year,
                "day before yesterday",
                "2026-12-30",
                ((2026, 12, 30), (2026, 12, 31)),
            ),
            // A time that reaches today ends with tomorrow.
            (
                thursday,
                "this week",
                "2026-12-21 – 2026-12-24",
                (monday, (2026, 12, 26)),
            ),
            (monday, "this week", "2026-12-21", (monday, (2026, 12, 23))),
            (
                sunday,
                "this week",
                "2026-12-21 – 2026-12-27",
                (monday, (2026, 12, 29)),
            ),
            (
                new_year,
                "this week",
                "2026-12-28 – 2027-01-01",
                ((2026, 12, 28), (2027, 1, 3)),
            ),
            (
                thursday,
                "this year",
                "2026",
                ((2026, 1, 1), (2026, 12, 26)),
            ),
            (new_year, "this year", "2027", ((2027, 1, 1), (2027, 1, 3))),
            (thursday, "last year", "2025", ((2025, 1, 1), (2026, 1, 1))),
            (new_year, "last year", "2026", ((2026, 1, 1), (2027, 1, 1))),
            (
                monday,
                "last weekend",
                "2026-12-19 – 2026-12-20",
                ((2026, 12, 19), (2026, 12, 21)),
            ),
            (
                saturday,
                "last weekend",
                "2026-12-19 – 2026-12-20",
                ((2026, 12, 19), (2026, 12, 21)),
            ),
            (
                sunday,
                "last weekend",
                "2026-12-19 – 2026-12-20",
                ((2026, 12, 19), (2026, 12, 21)),
            ),
            (
                monday,
                "this weekend",
                "2026-12-19 – 2026-12-20",
                ((2026, 12, 19), (2026, 12, 21)),
            ),
            (
                new_year,
                "this weekend",
                "2026-12-26 – 2026-12-27",
                (saturday, (2026, 12, 28)),
            ),
            (
                saturday,
                "this weekend",
                "2026-12-26",
                (saturday, (2026, 12, 28)),
            ),
            (
                sunday,
                "this weekend",
                "2026-12-26 – 2026-12-27",
                (saturday, (2026, 12, 29)),
            ),
            (
                thursday,
                "on thursday",
                "2026-12-17",
                ((2026, 12, 17), (2026, 12, 18)),
            ),
            (
                thursday,
                "on wednesday",
                "2026-12-23",
                ((2026, 12, 23), (2026, 12, 24)),
            ),
            (
                thursday,
                "on friday",
                "2026-12-18",
                ((2026, 12, 18), (2026, 12, 19)),
            ),
            (
                monday,
                "on sunday",
                "2026-12-20",
                ((2026, 12, 20), (2026, 12, 21)),
            ),
            (sunday, "on monday", "2026-12-21", (monday, (2026, 12, 22))),
            (
                new_year,
                "on thursday",
                "2026-12-31",
                ((2026, 12, 31), new_year),
            ),
            (
                thursday,
                "since thursday",
                "2026-12-17 – 2026-12-24",
                ((2026, 12, 17), (2026, 12, 26)),
            ),
            (
                saturday,
                "since friday",
                "2026-12-25 – 2026-12-26",
                ((2026, 12, 25), (2026, 12, 28)),
            ),
            (
                thursday,
                "3 days ago",
                "2026-12-21",
                (monday, (2026, 12, 22)),
            ),
            (
                new_year,
                "10 days ago",
                "2026-12-22",
                ((2026, 12, 22), (2026, 12, 23)),
            ),
            (
                thursday,
                "last 1 day",
                "2026-12-23 – 2026-12-24",
                ((2026, 12, 23), (2026, 12, 26)),
            ),
            (
                thursday,
                "last 14 days",
                "2026-12-10 – 2026-12-24",
                ((2026, 12, 10), (2026, 12, 26)),
            ),
            (
                thursday,
                "past 2 weeks",
                "2026-12-10 – 2026-12-24",
                ((2026, 12, 10), (2026, 12, 26)),
            ),
            (
                thursday,
                "last 1 month",
                "2026-11-24 – 2026-12-24",
                ((2026, 11, 24), (2026, 12, 26)),
            ),
            (
                thursday,
                "past 12 months",
                "2025-12-24 – 2026-12-24",
                ((2025, 12, 24), (2026, 12, 26)),
            ),
            (
                (2026, 12, 31),
                "last 3 months",
                "2026-09-30 – 2026-12-31",
                ((2026, 9, 30), (2027, 1, 2)),
            ),
            (
                (2027, 3, 31),
                "last 1 month",
                "2027-02-28 – 2027-03-31",
                ((2027, 2, 28), (2027, 4, 2)),
            ),
            (
                (2028, 3, 31),
                "last 1 month",
                "2028-02-29 – 2028-03-31",
                ((2028, 2, 29), (2028, 4, 2)),
            ),
            (thursday, "from 2021", "2021", ((2021, 1, 1), (2022, 1, 1))),
            (thursday, "in 2025", "2025", ((2025, 1, 1), (2026, 1, 1))),
            (thursday, "in 2026", "2026", ((2026, 1, 1), (2026, 12, 26))),
            (thursday, "from 1970", "1970", ((1970, 1, 1), (1971, 1, 1))),
        ];
        for &(today, text, shown, (first, after)) in cases {
            let times = seen_from(today.0, today.1, today.2);
            assert_eq!(dates(text, &times), Some((shown.into(), text)), "{today:?}");
            let expected = Between {
                first: start(first),
                last: start(after) - 1,
            };
            let between = read(text, &times).time.unwrap().value.between;
            assert_eq!(between, Some(expected), "{text:?} on {today:?}");
        }
        let times = seen_from(2026, 12, 24);
        let this_month = read("this month", &times).time.unwrap().value;
        assert_eq!(Some(this_month), times.newest_month(12));
        assert!(this_month.between.is_some());
    }

    #[test]
    fn a_day_before_1970_is_no_time() {
        let first_day = seen_from(1970, 1, 1);
        for text in [
            "report day before yesterday",
            "report this week",
            "report last year",
            "report last weekend",
            "report this weekend",
            "report since friday",
            "report 1 day ago",
            "report last 3 days",
            "report last 2 weeks",
            "report last 1 month",
            "report from 1971",
        ] {
            check_none(text, &first_day);
        }
        for text in [
            "report 30000 days ago",
            "report last 30000 days",
            "report last 3000 weeks",
            "report last 700 months",
            "report 4294967295 days ago",
            "report last 4294967295 weeks",
            "report last 4294967295 months",
            "report last 99999999999999999999 days",
            "report from 2027",
        ] {
            check_none(text, &times());
        }
        check_none("report last 3 days", &Times::default());
        check_none("report from 2021", &Times::default());
        assert_eq!(
            dates("report this year", &first_day),
            Some(("1970".into(), "this year"))
        );
        check_none("report this year", &Times::default());
        check_none("report this month", &Times::default());
    }

    #[track_caller]
    fn check_none(text: &str, times: &Times) {
        let understood = understand(text, times);
        assert_eq!((&*understood.name, understood.time), (text, None));
    }

    #[test]
    fn each_language_says_each_time_of_days() {
        const FRIDAY: &str = "2026-12-18";
        const SINCE_FRIDAY: &str = "2026-12-18 – 2026-12-24";
        const WEEK: &str = "2026-12-21 – 2026-12-24";
        const WEEKEND: &str = "2026-12-19 – 2026-12-20";
        // By the languages of `LANGS`.
        for (shown, texts) in [
            (
                "2026-12-22",
                [
                    "the day before yesterday",
                    "за позавчора",
                    "позавчерашние",
                    "von vorgestern",
                    "de antes de ayer",
                    "d'avant-hier",
                    "dell'altro ieri",
                    "一昨日の",
                    "de anteontem",
                    "önceki gün",
                ],
            ),
            (
                WEEK,
                [
                    "from this week",
                    "на цьому тижні",
                    "за эту неделю",
                    "in dieser Woche",
                    "de esta semana",
                    "de cette semaine",
                    "di questa settimana",
                    "今週の",
                    "desta semana",
                    "bu haftaki",
                ],
            ),
            (
                "Month { month: 12, year: None }",
                [
                    "from this month",
                    "цього місяця",
                    "в этом месяце",
                    "von diesem Monat",
                    "de este mes",
                    "de ce mois-ci",
                    "di questo mese",
                    "今月",
                    "deste mês",
                    "bu ay",
                ],
            ),
            (
                "2026",
                [
                    "from this year",
                    "цього року",
                    "за этот год",
                    "aus diesem Jahr",
                    "de este año",
                    "de cette année",
                    "di quest'anno",
                    "今年の",
                    "neste ano",
                    "bu yılki",
                ],
            ),
            (
                "2025",
                [
                    "from last year",
                    "торішні",
                    "прошлогодние",
                    "vom letzten Jahr",
                    "del año pasado",
                    "de l'année dernière",
                    "dell'anno scorso",
                    "去年の",
                    "do ano passado",
                    "geçen seneki",
                ],
            ),
            (
                WEEKEND,
                [
                    "from last weekend",
                    "за минулі вихідні",
                    "за прошлые выходные",
                    "vom letzten Wochenende",
                    "del fin de semana pasado",
                    "du week-end dernier",
                    "dello scorso fine settimana",
                    "先週末の",
                    "do fim de semana passado",
                    "geçen hafta sonundan",
                ],
            ),
            (
                WEEKEND,
                [
                    "from the weekend",
                    "за вихідні",
                    "на выходных",
                    "vom Wochenende",
                    "del fin de semana",
                    "du week-end",
                    "del weekend",
                    "週末に",
                    "do final de semana",
                    "hafta sonundan",
                ],
            ),
            (
                FRIDAY,
                [
                    "from friday",
                    "у п’ятницю",
                    "в пятницу",
                    "am Freitag",
                    "del viernes",
                    "de vendredi",
                    "di venerdì",
                    "金曜日に",
                    "na sexta-feira",
                    "cuma günü",
                ],
            ),
            (
                FRIDAY,
                [
                    "from last friday",
                    "за минулу п'ятницю",
                    "в прошлую пятницу",
                    "vom letzten Freitag",
                    "del viernes pasado",
                    "de vendredi dernier",
                    "di venerdì scorso",
                    "この前の金曜日の",
                    "da sexta-feira passada",
                    "geçen cuma",
                ],
            ),
            (
                SINCE_FRIDAY,
                [
                    "since friday",
                    "з п'ятниці",
                    "с пятницы",
                    "seit Freitag",
                    "desde el viernes",
                    "depuis vendredi",
                    "da venerdì",
                    "金曜日から",
                    "desde sexta-feira",
                    "cumadan beri",
                ],
            ),
            (
                SINCE_FRIDAY,
                [
                    "since last friday",
                    "з минулої п'ятниці",
                    "с прошлой пятницы",
                    "seit dem letzten Freitag",
                    "desde el pasado viernes",
                    "depuis vendredi dernier",
                    "dallo scorso venerdì",
                    "金曜日以降の",
                    "desde a última sexta-feira",
                    "geçen cumadan beri",
                ],
            ),
            (
                SINCE_FRIDAY,
                [
                    "since friday",
                    "з пʼятниці",
                    "с пятницы",
                    "seit Freitag",
                    "desde el viernes",
                    "depuis vendredi",
                    "da venerdì",
                    "金曜日から",
                    "desde sexta-feira",
                    "cuma gününden itibaren",
                ],
            ),
            (
                "2026-12-19",
                [
                    "from 5 days ago",
                    "5 днів тому",
                    "5 дней назад",
                    "von vor 5 Tagen",
                    "de hace 5 días",
                    "d'il y a 5 jours",
                    "di 5 giorni fa",
                    "5日前の",
                    "de há 5 dias",
                    "5 gün önceki",
                ],
            ),
            (
                "2026-12-21",
                [
                    "from three days ago",
                    "три дні тому",
                    "три дня назад",
                    "vor drei Tagen",
                    "hace tres días",
                    "il y a trois jours",
                    "tre giorni fa",
                    "三日前",
                    "há três dias",
                    "üç gün önce",
                ],
            ),
            (
                "2026-12-10 – 2026-12-24",
                [
                    "from the last 14 days",
                    "за останні 14 днів",
                    "за последние 14 дней",
                    "aus den letzten 14 Tagen",
                    "de los últimos 14 días",
                    "des 14 derniers jours",
                    "degli ultimi 14 giorni",
                    "過去１４日間の",
                    "dos últimos 14 dias",
                    "son 14 gündeki",
                ],
            ),
            (
                "2026-12-10 – 2026-12-24",
                [
                    "from the past two weeks",
                    "за останні два тижні",
                    "за последние две недели",
                    "der letzten zwei Wochen",
                    "de las últimas dos semanas",
                    "des deux dernières semaines",
                    "delle ultime due settimane",
                    "過去二週間の",
                    "das últimas duas semanas",
                    "son iki haftadaki",
                ],
            ),
            (
                "2026-09-24 – 2026-12-24",
                [
                    "during the last 3 months",
                    "за останні 3 місяці",
                    "за последние 3 месяца",
                    "in den letzten 3 Monaten",
                    "de los últimos 3 meses",
                    "des 3 derniers mois",
                    "degli ultimi 3 mesi",
                    "直近3か月の",
                    "nos últimos 3 meses",
                    "son 3 ayın",
                ],
            ),
            (
                "2021",
                [
                    "from 2021",
                    "за 2021 рік",
                    "за 2021 год",
                    "aus dem Jahr 2021",
                    "del año 2021",
                    "de l'année 2021",
                    "dell'anno 2021",
                    "2021年の",
                    "do ano de 2021",
                    "2021 yılından",
                ],
            ),
            (
                "2021",
                [
                    "taken in 2021",
                    "з 2021 року",
                    "2021 года",
                    "von 2021",
                    "en 2021",
                    "de 2021",
                    "nel 2021",
                    "２０２１年",
                    "de 2021",
                    "2021’deki",
                ],
            ),
            (
                "2021",
                [
                    "from the year 2021",
                    "у 2021",
                    "из 2021",
                    "im Jahr 2021",
                    "de 2021",
                    "en 2021",
                    "del 2021",
                    "2021年に",
                    "em 2021",
                    "2021 yılı",
                ],
            ),
            (
                "2026-12-21 – 2026-12-24",
                [
                    "since the start of the week",
                    "з початку тижня",
                    "с начала недели",
                    "seit Wochenbeginn",
                    "desde el principio de la semana",
                    "depuis le début de la semaine",
                    "dall'inizio della settimana",
                    "週の初めから",
                    "desde o início da semana",
                    "haftanın başından beri",
                ],
            ),
            (
                "Month { month: 12, year: None }",
                [
                    "from the beginning of the month",
                    "з початку місяця",
                    "с начала месяца",
                    "seit Monatsanfang",
                    "desde principios de mes",
                    "depuis le début du mois",
                    "dall'inizio del mese",
                    "月初から",
                    "desde o começo do mês",
                    "ay başından beri",
                ],
            ),
            (
                "2026",
                [
                    "since the beginning of this year",
                    "з початку року",
                    "с начала этого года",
                    "seit Anfang des Jahres",
                    "desde el inicio del año",
                    "depuis le début de l'année",
                    "da inizio anno",
                    "年初からの",
                    "desde o início do ano",
                    "yılbaşından bu yana",
                ],
            ),
        ] {
            for (lang, text) in LANGS.into_iter().zip(texts) {
                let text = format!("pdf Zed {text}");
                let times = times();
                let found = dates(&text, &times).map(|(shown, _)| shown);
                assert_eq!(found.as_deref(), Some(shown), "{lang}: {text}");
                assert_eq!(read(&text, &times).name, "Zed", "{lang}: {text}");
            }
        }
    }

    #[test]
    fn each_weekday_is_the_newest_before_today_in_each_language() {
        // From Monday to Sunday; the 24th is a Thursday.
        let dates_of = [21, 22, 23, 17, 18, 19, 20];
        for days in [
            "monday tuesday wednesday thursday friday saturday sunday",
            "понеділок вівторок середу четвер п'ятницю суботу неділю",
            "понедельник вторник среду четверг пятницу субботу воскресенье",
            "Montag Dienstag Mittwoch Donnerstag Freitag Sonnabend Sonntag",
            "lunes martes miércoles jueves viernes sábado domingo",
            "lundi mardi mercredi jeudi vendredi samedi dimanche",
            "lunedì martedì mercoledì giovedì venerdì sabato domenica",
            "月曜日 火曜日 水曜日 木曜日 金曜日 土曜日 日曜日",
            "segunda-feira terça-feira quarta-feira quinta-feira sexta-feira sábado domingo",
            "pazartesi salı çarşamba perşembe cuma cumartesi pazar",
        ]
        .into_iter()
        .zip(LANGS)
        {
            let (days, lang) = days;
            for (day, date) in days.split(' ').zip(dates_of) {
                let text = match lang {
                    "en" => format!("last {day}"),
                    "uk" | "ru" => format!("за {day}"),
                    "de" => format!("letzten {day}"),
                    "es" => format!("el {day}"),
                    "fr" => format!("de {day}"),
                    "it" => format!("di {day}"),
                    "ja" => format!("{day}に"),
                    "pt" => format!("de {day}"),
                    _ => format!("{day} günü"),
                };
                let shown = format!("2026-12-{date}");
                assert_eq!(dates(&text, &times()), Some((shown, &*text)), "{lang}");
            }
        }
    }

    #[test]
    fn a_counted_time_that_has_a_name_is_that_time() {
        let times = times();
        let value = |text: &str| read(text, &times).time.map(|found| found.value);
        for (counted, named) in [
            ("1 day ago", "yesterday"),
            ("1 день назад", "yesterday"),
            ("2 days ago", "day before yesterday"),
            ("two days ago", "day before yesterday"),
            ("the last 7 days", "last week"),
            ("ces 7 derniers jours", "last week"),
            ("last 1 week", "last week"),
        ] {
            assert!(value(counted).is_some(), "{counted}");
            assert_eq!(value(counted), value(named), "{counted}");
            let text = format!("Zed {counted} {named}");
            assert_eq!(read(&text, &times).name, "Zed", "said twice: {text}");
        }
        let week = Some((Period::PastWeek, "last 7 days"));
        check("the last 7 days", "", None, week);
    }

    #[test]
    fn the_words_around_a_counted_time_are_told_apart() {
        for (text, name, shown, words) in [
            ("pdf from 2 days ago", "", "2026-12-22", "2 days ago"),
            (
                "report 7 from 3 days ago",
                "report 7",
                "2026-12-21",
                "3 days ago",
            ),
            ("report v2 (from 2021).", "report v2", "2021", "from 2021"),
            (
                "fotos de los dos últimos días",
                "",
                "2026-12-22 – 2026-12-24",
                "los dos últimos días",
            ),
            (
                "fotos de los 2 últimos días",
                "",
                "2026-12-22 – 2026-12-24",
                "los 2 últimos días",
            ),
            (
                "pdf en los dos últimos meses",
                "",
                "2026-10-24 – 2026-12-24",
                "los dos últimos meses",
            ),
            (
                "pdf de las dos últimas semanas",
                "",
                "2026-12-10 – 2026-12-24",
                "las dos últimas semanas",
            ),
            ("скан за 2022 год", "скан", "2022", "за 2022 год"),
            ("from 2019 to 2021", "2021", "2019", "from 2019"),
            (
                "last 3 days from 2021",
                "2021",
                "2026-12-21 – 2026-12-24",
                "last 3 days",
            ),
        ] {
            let found = dates(text, &times());
            assert_eq!(found, Some((shown.into(), words)), "{text}");
            assert_eq!(read(text, &times()).name, name, "{text}");
        }
        // The word after the year belongs to the next ones.
        let year = |words| Some((Period::Year(2021), words));
        let photos = Some((FileKind::Image, "photos"));
        let text = "photos from 2021 on the beach";
        check(text, "beach", photos, year("from 2021"));
        let text = "Briefe von 2021 an Anna";
        check(text, "Briefe Anna", None, year("von 2021"));
        for (text, name) in [
            ("pdf бюджет на 2022 год", "бюджет 2022 год"),
            ("pdf по 2021 год", "2021 год"),
            ("pdf по 2021 рік", "2021 рік"),
            ("pdf с 2019 по 2021 год", "2019 2021 год"),
            ("pdf from 12 to 15", "12 15"),
            ("pdf from 2050", "2050"),
            ("pdf 2021", "2021"),
            ("pdf dos últimos dias", "últimos dias"),
            ("pdf \"from 2021\"", "from 2021"),
        ] {
            check(text, name, Some((FileKind::Pdf, "pdf")), None);
        }
    }

    #[test]
    fn of_two_times_of_days_the_first_counts_and_the_same_again_says_nothing() {
        let times = times();
        for (text, shown, name) in [
            ("report on friday last friday", "2026-12-18", "report"),
            (
                "report this week last year",
                "2026-12-21 – 2026-12-24",
                "report last year",
            ),
            ("report last year this week", "2025", "report this week"),
            (
                "report from friday or from monday",
                "2026-12-18",
                "report or monday",
            ),
        ] {
            let understood = understand(text, &times);
            assert_eq!(understood.name, name, "{text}");
            assert_eq!(dates(text, &times).unwrap().0, shown, "{text}");
        }
    }

    #[test]
    fn the_clips_and_the_decks_are_kinds_only_as_whole_phrases() {
        for (text, name, kind, words) in [
            (
                "pitch deck Zed",
                "Zed",
                FileKind::Presentation,
                "pitch deck",
            ),
            ("video clips Zed", "Zed", FileKind::Video, "video clips"),
            ("ролики Zed", "Zed", FileKind::Video, "ролики"),
            ("снимки Zed", "Zed", FileKind::Image, "снимки"),
            ("знімки Zed", "Zed", FileKind::Image, "знімки"),
        ] {
            check(text, name, Some((kind, words)), None);
        }
        for text in ["screenshot Zed", "Screenshot 2026-12-24", "скриншоты Zed"] {
            check_plain(text, text);
        }
    }

    #[test]
    fn the_name_of_a_file_says_no_kind_and_no_time() {
        for text in [
            "invoice 2023",
            "2022 summary final",
            "2024-05 budget",
            "план 2025 черновик",
            "кошторис 2024 остаточний",
            "Steuer 2023 Entwurf",
            "wednesday sync agenda",
            "friday night playlist",
            "sunday roast recipe",
            "monday.com export",
            "пятница отчет",
            "планёрка понедельник",
            "п'ятниця розклад",
            "неділя меню",
            "Freitag Protokoll",
            "Sonntag Rezept",
            "lundi matin",
            "segunda versão contrato",
            "quarta edição",
            "na sexta edição",
            "TAG Heuer Rechnung",
            "pazar listesi",
            "金曜日 メモ",
            "winter tires receipt",
            "summer camp packing",
            "зимняя резина чек",
            "літній табір",
            "Winterreifen Rechnung",
            "weekend getaway budget",
            "выходные данные",
            "вихідні плани",
            "Wochenende Einkauf",
            "deck stain colors",
            "binder clips",
            "final cut clips",
            "clip art",
            "week 12 schedule",
            "year end summary",
            "недельный отчет",
            "річний звіт",
            "Jahresbericht Entwurf",
        ] {
            check_plain(text, text);
        }
    }

    #[test]
    fn a_number_or_a_year_without_a_word_of_time_is_a_part_of_the_name() {
        for text in [
            // A year alone.
            "report 2021 v2",
            "2019 taxes scan",
            "best of 2021",
            "budget for 2022",
            "итоги 2022",
            "план на 2022",
            "підсумки 2022",
            "Bilanz 2020",
            "Haushalt 2021 Entwurf",
            "2021 bilanço",
            // A number and a unit.
            "5 days in rome",
            "3 months plan",
            "2 weeks notice",
            "две недели отпуска",
            "5 дней в горах",
            "за 3 дня до свадьбы",
            "7 днів до нового року",
            "два тижні в Карпатах",
            "30 Tage Challenge",
            "in 80 Tagen um die Welt",
            "zwei Wochen Urlaub",
            "3 jours à Paris",
            "7日間 ダイエット",
            // Numbers that are no time.
            "windows 10 iso",
            "chapter 3 draft",
            "last 5 minutes",
            "version 2 from 3",
            "останні 5 хвилин",
            "die letzten 5 Minuten",
            "last 0 days",
            "0 days ago",
            "last 1.5 days",
            "2-3 days ago",
            "last v2 days",
            // No year that has been.
            "from 12 to 15",
            "room 2050 plan",
            "from 2050",
            "from 1969",
            "from 02021",
            "from ten",
            "5 год обучения",
            "за 12 рік",
            "aus 12",
            // Before, after or for a year.
            "since 2021",
            "before 2021",
            "seit 2021",
            "vor 2021",
            "бюджет на 2022 год",
            "договор с 2021 года",
            "договоры до 2021 года",
            "после 2021 года",
            "бюджет на 2022 рік",
            "до 2021 року",
            "після 2021 року",
            "antes de 2021",
            "después de 2021",
            "depois de 2021",
            "à partir de 2021",
            "2021 yılından beri",
            // Before, after, until or since a year: English.
            "taxes until 2021",
            "taxes up to 2021",
            "taxes by 2021",
            "taxes after 2021",
            "taxes prior to 2021",
            "taxes before the year 2021",
            "taxes after the year 2021",
            "taxes until the year 2021",
            "taxes since the year 2021",
            "taxes by the year 2021",
            "taxes from 2021 onward",
            "taxes from 2021 onwards",
            "taxes from the year 2021 onward",
            "taxes from the year 2021 onwards",
            "taxes starting from 2021",
            "taxes starting in 2021",
            "taxes from 2021 and earlier",
            "taxes from 2021 and later",
            "taxes from 2021 or earlier",
            "taxes from 2021 or later",
            // Before, after, until or since a year: Ukrainian.
            "договори до 2021",
            "договори після 2021",
            "договори раніше 2021",
            "договори раніше 2021 року",
            "договори пізніше 2021",
            "договори пізніше 2021 року",
            "договори раніше за 2021",
            "договори раніше за 2021 рік",
            "договори пізніше за 2021",
            "договори пізніше за 2021 рік",
            "договори раніше ніж у 2021 році",
            "договори пізніше ніж у 2021 році",
            "договори перед 2021 роком",
            "договори по 2021",
            "договори по 2021 рік",
            "договори починаючи з 2021",
            "договори починаючи з 2021 року",
            "договори починаючи із 2021 року",
            "договори починаючи від 2021 року",
            // Before, after, until or since a year: Russian.
            "договоры до 2021",
            "договоры раньше 2021",
            "договоры раньше 2021 года",
            "договоры ранее 2021 года",
            "договоры позже 2021 года",
            "договоры позднее 2021 года",
            "договоры раньше чем в 2021 году",
            "договоры позже чем в 2021 году",
            "договоры перед 2021 годом",
            "договоры по 2021",
            "договоры по 2021 год",
            "договоры с 2021",
            "договоры начиная с 2021",
            "договоры начиная с 2021 года",
            "договоры к 2021",
            "договоры к 2021 году",
            // Before, after, until or since a year: German.
            "Verträge vor dem Jahr 2021",
            "Verträge nach 2021",
            "Verträge nach dem Jahr 2021",
            "Verträge bis 2021",
            "Verträge bis zum Jahr 2021",
            "Verträge bis ins Jahr 2021",
            "Verträge bis einschließlich 2021",
            "Verträge seit dem Jahr 2021",
            "Verträge ab 2021",
            "Verträge ab dem Jahr 2021",
            "Verträge von 2021 ab",
            "Verträge vom Jahr 2021 ab",
            "Verträge früher als 2021",
            "Verträge später als 2021",
            "Verträge spätestens 2021",
            "Verträge spätestens in 2021",
            "Verträge spätestens im Jahr 2021",
            // Before, after, until or since a year: Spanish.
            "facturas antes del 2021",
            "facturas antes del año 2021",
            "facturas después del 2021",
            "facturas después del año 2021",
            "facturas luego de 2021",
            "facturas luego del 2021",
            "facturas luego del año 2021",
            "facturas tras 2021",
            "facturas tras el año 2021",
            "facturas anteriores a 2021",
            "facturas posteriores al 2021",
            "facturas hasta 2021",
            "facturas hasta el 2021",
            "facturas hasta el año 2021",
            "facturas desde 2021",
            "facturas desde el 2021",
            "facturas desde el año 2021",
            "facturas a partir de 2021",
            "facturas a partir del 2021",
            "facturas a partir del año 2021",
            "facturas de 2021 en adelante",
            "facturas del 2021 en adelante",
            "facturas del año 2021 en adelante",
            "facturas para 2021",
            "facturas para el año 2021",
            "facturas a más tardar en 2021",
            // Before, after, until or since a year: French.
            "factures avant 2021",
            "factures avant l'année 2021",
            "factures avant l'an 2021",
            "factures après 2021",
            "factures après l'année 2021",
            "factures après l'an 2021",
            "factures jusqu'en 2021",
            "factures jusqu'à 2021",
            "factures jusqu'à l'année 2021",
            "factures jusqu'à l'an 2021",
            "factures depuis 2021",
            "factures depuis l'année 2021",
            "factures depuis l'an 2021",
            "factures dès 2021",
            "factures dès l'année 2021",
            "factures à partir de l'année 2021",
            "factures à partir de l'an 2021",
            "factures à compter de 2021",
            "factures à compter de l'année 2021",
            "factures à compter de l'an 2021",
            "factures au-delà de 2021",
            "factures d'ici 2021",
            "factures d'ici à 2021",
            "factures d'ici l'année 2021",
            "factures au plus tard en 2021",
            // Before, after, until or since a year: Italian.
            "fatture prima del 2021",
            "fatture prima dell'anno 2021",
            "fatture dopo 2021",
            "fatture dopo il 2021",
            "fatture dopo del 2021",
            "fatture dopo l'anno 2021",
            "fatture precedenti al 2021",
            "fatture fino al 2021",
            "fatture fino all'anno 2021",
            "fatture dal 2021",
            "fatture dal 2021 in poi",
            "fatture dall'anno 2021",
            "fatture dall'anno 2021 in poi",
            "fatture a partire dal 2021",
            "fatture a partire dall'anno 2021",
            "fatture entro il 2021",
            "fatture entro l'anno 2021",
            "fatture al più tardi nel 2021",
            // Before, after, until or since a year: Japanese.
            "2021年以前 請求書",
            "2021年以降 請求書",
            "2021年以降の 請求書",
            "2021年以後 請求書",
            "2021年より前 請求書",
            "2021年より後 請求書",
            "2021年まで 請求書",
            "2021年までの 請求書",
            "2021年までに 請求書",
            "2021年から 請求書",
            "2021年からの 請求書",
            "2021年 以前 請求書",
            "2021年 以前の 請求書",
            "2021年 以降 請求書",
            "2021年 以降の 請求書",
            "2021年 以後 請求書",
            "2021年 以後の 請求書",
            "2021年 より前 請求書",
            "2021年 より前の 請求書",
            "2021年 より後 請求書",
            "2021年 より後の 請求書",
            "2021年 まで 請求書",
            "2021年 までの 請求書",
            "2021年 までに 請求書",
            "2021年 から 請求書",
            "2021年 からの 請求書",
            // Before, after, until or since a year: Portuguese.
            "faturas antes do ano 2021",
            "faturas antes do ano de 2021",
            "faturas depois do ano 2021",
            "faturas depois do ano de 2021",
            "faturas após 2021",
            "faturas após o ano 2021",
            "faturas após o ano de 2021",
            "faturas anteriores a 2021",
            "faturas anteriores ao ano de 2021",
            "faturas posteriores ao ano de 2021",
            "faturas até 2021",
            "faturas até o ano 2021",
            "faturas até o ano de 2021",
            "faturas até ao ano de 2021",
            "faturas desde 2021",
            "faturas desde o ano 2021",
            "faturas desde o ano de 2021",
            "faturas a partir de 2021",
            "faturas a partir do ano 2021",
            "faturas a partir do ano de 2021",
            "faturas de 2021 em diante",
            "faturas do ano 2021 em diante",
            "faturas do ano de 2021 em diante",
            "faturas de 2021 para cá",
            "faturas para o ano de 2021",
            "faturas o mais tardar em 2021",
            // Before, after, until or since a year: Turkish.
            "2021'den önce faturalar",
            "2021'den önceki faturalar",
            "2021'den öncesi faturalar",
            "2021'den sonra faturalar",
            "2021'den sonraki faturalar",
            "2021'den sonrası faturalar",
            "2021'den itibaren faturalar",
            "2010'dan önce faturalar",
            "2003'ten sonra faturalar",
            "2021 yılından önce faturalar",
            "2021 yılından önceki faturalar",
            "2021 yılından sonra faturalar",
            "2021 yılından sonraki faturalar",
            "2021 yılından itibaren faturalar",
            "2021 senesinden önce faturalar",
            "2021 yılı öncesi faturalar",
            "2021 yılı sonrası faturalar",
            "2021 senesi öncesi faturalar",
            "2021 yılı ve öncesi faturalar",
            "2021 yılı ve sonrası faturalar",
            "2021 yılı itibarıyla faturalar",
            "2021 yılı itibariyle faturalar",
            "2021 öncesi faturalar",
            "2021 sonrası faturalar",
            "2021'e kadar faturalar",
            "2021 yılına kadar faturalar",
            "2021'den bu yana faturalar",
            "договори пізніше ніж в 2021",
            "договоры позже чем в 2021",
            // "Of the" in Portuguese, "two" in Spanish.
            "viagem dos últimos dias",
            "relatórios dos últimos meses",
            // The place of a number in the phrase file.
            "last {n} days",
            "過去{n}日間 Zed",
        ] {
            check_plain(text, text);
        }
        for (text, name, word) in [
            ("top 10 songs", "top 10", "songs"),
            ("last 10 songs", "last 10", "songs"),
            ("последние 10 песен", "последние 10", "песен"),
        ] {
            check(text, name, Some((FileKind::Audio, word)), None);
        }
    }

    #[test]
    fn the_words_left_over_are_as_written_with_one_space_between() {
        let pdf = Some((FileKind::Pdf, "pdf"));
        check(
            " (pdf),  Draw.io -  C++  Їжак ",
            "Draw.io C++ Їжак",
            pdf,
            None,
        );
        check("december 2025", "2025", None, Some((month(12), "december")));
    }

    #[test]
    fn the_longest_phrase_wins() {
        let document = Some((FileKind::Document, "word document"));
        check("word document plan", "plan", document, None);
        let code = Some((FileKind::Code, "source code"));
        check("source code", "", code, None);
        let week = Some((Period::PastWeek, "за тиждень"));
        check("звіт за тиждень", "звіт", None, week);
    }

    #[test]
    fn a_kind_or_a_time_wins_over_glue() {
        let table = Table::new("en\tskip\tpdf of\nen\tpdf\tpdf\nuk\tskip\tmay\nen\tmonth_5\tmay");
        let at = |text| phrase_at(&split(text).0, &table);
        let pdf = Meaning::Kind(FileKind::Pdf);
        assert_eq!(at("pdf of"), Some((1, pdf)), "also over a longer one");
        assert_eq!(at("may"), Some((1, Meaning::Time(When::Month(5)))));
    }

    #[test]
    fn quoted_words_are_only_a_name() {
        let pdf = Some((FileKind::Pdf, "pdf"));
        for quoted in [
            "\"the photos  yesterday\"",
            "“the photos yesterday”",
            "„the photos yesterday“",
            "«the photos yesterday»",
            "„the photos yesterday”",
            "»the photos yesterday«",
            "\"the photos yesterday",
            "“the photos yesterday",
            "„the photos yesterday",
            "«the photos yesterday",
            "»the photos yesterday",
        ] {
            let text = format!("pdf from {quoted}");
            check(&text, "the photos yesterday", pdf, None);
        }
        let gestern = Some((Period::Yesterday, "gestern"));
        for text in ["»Rechnung« PDF von gestern", "„Rechnung” PDF von gestern"] {
            check(text, "Rechnung", Some((FileKind::Pdf, "PDF")), gestern);
        }
        check("«за вчора» pdf", "за вчора", pdf, None);
        check("pdf «photos« today", "photos« today", pdf, None);
        check("pdf »photos» today", "photos» today", pdf, None);
        check_plain("the \"pdf\" «за вчора»", "pdf за вчора");
        check_plain("c\"pdf\"b", "c pdf b");
        check_plain("last \"week\"", "last week");
        check_plain("\"\" \"", "");
        check(
            "„the“ pdf “my” last week «files»",
            "the my files",
            pdf,
            Some((Period::PastWeek, "last week")),
        );
    }

    #[test]
    fn glue_is_left_out_beside_words_in_quotes() {
        for (text, name, leaves_out) in [
            ("report from \"yesterday\"", "report yesterday", true),
            ("all \"pdf\"", "pdf", true),
            ("files from \"yesterday\"", "yesterday", true),
            ("звіт про «за вчора»", "звіт за вчора", true),
            // An inch mark opens a quote that goes on to the end.
            ("the 2\" pipe", "2 pipe", true),
            ("\"pdf\" report", "pdf report", false),
            ("«за вчора» звіт", "за вчора звіт", false),
            ("\"from me\"", "from me", false),
            ("\"yesterday\"", "yesterday", false),
            ("report from me", "report from me", false),
            ("report from \"", "report from", false),
        ] {
            let expected = Understood {
                name: name.into(),
                leaves_out,
                ..Understood::default()
            };
            assert_eq!(understand(text, &times()), expected, "{text:?}");
        }
    }

    #[test]
    fn a_literal_reading_leaves_the_other_words_understood() {
        let times = times();
        let text = "invoice (pdf) from last week";
        let Understood { kind, time, .. } = understand(text, &times);

        let no_kind = literal(text, kind.unwrap().range);
        assert_eq!(no_kind, "invoice (\"pdf\") from last week");
        let week = Some((Period::PastWeek, "last week"));
        check(&no_kind, "invoice pdf", None, week);

        let no_time = literal(text, time.unwrap().range);
        assert_eq!(no_time, "invoice (pdf) from \"last week\"");
        let pdf = Some((FileKind::Pdf, "pdf"));
        check(&no_time, "invoice last week", pdf, None);

        let range = understand(&no_kind, &times).time.unwrap().range;
        check_plain(&literal(&no_kind, range), "invoice pdf last week");
        assert_eq!(literal("pdf invoice", 0..3), "\"pdf\" invoice");

        let text = "docs pdf";
        let no_pdf = literal(text, understand(text, &times).kind.unwrap().range);
        assert_eq!(no_pdf, "docs \"pdf\"");
        let document = Some((FileKind::Document, "docs"));
        check(&no_pdf, "pdf", document, None);
    }

    #[test]
    fn a_word_with_a_slash_at_its_edge_is_only_a_name() {
        let pdf = Some((FileKind::Pdf, "pdf"));
        for text in [
            "photos/ anna",
            "music/ demo",
            "/pdf report",
            "(photos/) anna",
            "last week/",
            "last / week",
            "the photos/",
            "Photos / Anna",
            "Documents / report",
            "pdf / report",
            "Photos  /  d'Anna",
            "d'Anna / yesterday",
        ] {
            check_plain(text, text);
        }
        for (text, name) in [
            ("pdf Work / Reports", "Work / Reports"),
            ("pdf photos/anna", "photos/anna"),
            ("pdf photos/ the anna", "photos/ anna"),
            ("pdf Work / the photos", "Work / the photos"),
            ("pdf d'Anna / d'Yves", "d'Anna / d'Yves"),
            ("pdf \"Work\" / photos", "Work / photos"),
            ("\"Work /\" pdf", "Work /"),
            ("pdf report /", "report /"),
            ("pdf d'Anna/ - x", "d'Anna/ x"),
            ("pdf \"photos\"/ anna", "photos / anna"),
        ] {
            check(text, name, pdf, None);
        }
        check_plain("\"photos\"/ anna", "photos/ anna");
    }

    #[test]
    fn an_elision_is_glue_and_the_rest_a_word() {
        use FileKind::*;
        let hier = Some((Period::Yesterday, "d'hier"));
        let ieri = Some((Period::Yesterday, "ieri"));
        let pdf = Some((Pdf, "pdf"));
        for (text, name, kind, time) in [
            (
                "les photos d'Anna d'hier",
                "Anna",
                Some((Image, "photos")),
                hier,
            ),
            ("le pdf de l'entreprise", "entreprise", pdf, None),
            ("pdf à propos d'Anna", "Anna", pdf, None),
            ("pdf s'il te plaît", "", pdf, None),
            (
                "le foto dell'azienda di ieri",
                "azienda",
                Some((Image, "foto")),
                ieri,
            ),
            ("pdf sull'offerta di ieri", "offerta", pdf, ieri),
            ("pdf un'idea", "idea", pdf, None),
            ("l'excel d'hier", "", Some((Spreadsheet, "excel")), hier),
            ("l'image d'hier", "", Some((Image, "l'image")), hier),
            (
                "l'ultima settimana dell'idea",
                "idea",
                None,
                Some((Period::PastWeek, "l'ultima settimana")),
            ),
            // The rest begins a phrase of more words.
            (
                "pdf quell'ultima settimana",
                "",
                pdf,
                Some((Period::PastWeek, "ultima settimana")),
            ),
            ("pdf l'image", "image", pdf, None),
            ("pdf d' Anna", "Anna", pdf, None),
            ("pdf (d'Anna) l'.", "Anna)", pdf, None),
            // No elision of the lists.
            ("pdf don't", "don't", pdf, None),
            // A consonant follows, so it is none.
            ("pdf Dell's", "Dell's", pdf, None),
            ("pdf C'deki", "C'deki", pdf, None),
            ("photos l'viv", "l'viv", Some((Image, "photos")), None),
            ("pdf l'ß", "l'ß", pdf, None),
            ("pdf d'Yves", "Yves", pdf, None),
            ("pdf l'hôtel", "hôtel", pdf, None),
            ("pdf l'œuvre", "œuvre", pdf, None),
            ("pdf l'Æon", "Æon", pdf, None),
            ("pdf l'8 marzo", "8", pdf, Some((month(3), "marzo"))),
            ("pdf dell'FBI", "FBI", pdf, None),
            ("pdf l'SMS", "SMS", pdf, None),
            ("pdf Ankara'dan", "Ankara'dan", pdf, None),
            ("fatura PDF'leri", "fatura", Some((Pdf, "PDF'leri")), None),
            ("pdf \"d'hier\"", "d'hier", pdf, None),
        ] {
            check(text, name, kind, time);
        }
        for text in ["d'Anna", "rapport d'Anna", "d’Élodie  l'été"] {
            check_plain(text, text);
        }
        check_plain("rapport d'\"Anna\"", "rapport Anna");
    }

    #[test]
    fn a_phrase_with_an_apostrophe_before_a_consonant_is_found() {
        let table = Table::new("fr\timage\tl'photo\nfr\timage\tl'photo de");
        let image = Meaning::Kind(FileKind::Image);
        for (text, count) in [("l'photo", 1), ("L’Photo de Anna", 2)] {
            assert_eq!(phrase_at(&split(text).0, &table), Some((count, image)));
        }
    }

    #[test]
    fn an_elision_is_cut_at_the_borders_of_letters() {
        let pdf = Some((FileKind::Pdf, "pdf"));
        for (text, name) in [
            ("pdf D'Anna", "Anna"),
            ("pdf L’Entreprise", "Entreprise"),
            ("pdf d'Élodie", "Élodie"),
            ("pdf D’Élodie", "Élodie"),
            ("pdf d'E\u{301}lodie", "E\u{301}lodie"),
            ("pdf d’写真集", "写真集"),
            ("pdf L’Şişli", "L’Şişli"),
            ("pdf l’s\u{327}is\u{327}li", "l’s\u{327}is\u{327}li"),
        ] {
            check(text, name, pdf, None);
        }
        let excel = Some((FileKind::Spreadsheet, "Excel"));
        let hier = Some((Period::Yesterday, "D’HIER"));
        check("L’Excel D’HIER", "", excel, hier);

        for (text, no_kind) in [
            ("L’viv PDF", "L’viv \"PDF\""),
            ("Dell's (PDF)", "Dell's (\"PDF\")"),
        ] {
            let kind = understand(text, &times()).kind.unwrap();
            assert_eq!(literal(text, kind.range), no_kind);
        }
    }

    #[test]
    fn a_literal_reading_begins_after_the_elision() {
        let text = "l'excel d'hier";
        let Understood { kind, time, .. } = understand(text, &times());
        let no_kind = literal(text, kind.unwrap().range);
        assert_eq!(no_kind, "l'\"excel\" d'hier");
        let hier = Some((Period::Yesterday, "d'hier"));
        check(&no_kind, "excel", None, hier);

        let no_time = literal(text, time.unwrap().range);
        assert_eq!(no_time, "l'excel \"d'hier\"");
        let excel = Some((FileKind::Spreadsheet, "excel"));
        check(&no_time, "d'hier", excel, None);
    }

    #[test]
    fn the_marks_of_spanish_and_japanese_are_marks() {
        use FileKind::*;
        let ayer = Some((Period::Yesterday, "ayer"));
        check("¿fotos de ayer?", "", Some((Image, "fotos")), ayer);
        check(
            "¡muéstrame los pdf de Ana!",
            "Ana!",
            Some((Pdf, "pdf")),
            None,
        );
        let pdf = Some((Pdf, "PDF"));
        let yesterday = Some((Period::Yesterday, "昨日"));
        for text in ["昨日 の PDF。", "昨日、 の PDF！", "（昨日） の PDF？"] {
            check(text, "", pdf, yesterday);
        }
        for text in ["昨日 の 「PDF」 請求書", "昨日 の 『PDF』 請求書"] {
            check(text, "PDF 請求書", None, yesterday);
        }
        check("昨日 の 「PDF 請求書", "PDF 請求書", None, yesterday);
    }

    #[test]
    fn a_part_of_a_longer_word_says_nothing() {
        for text in [
            "pdfx",
            "картинка2",
            "2pdf",
            "mypdf",
            "report.pdf",
            "march-report_today",
            "todays",
            "вчерашка",
        ] {
            check_plain(text, text);
        }
    }

    #[test]
    fn case_accents_and_apostrophes_do_not_matter() {
        let image = |text| Some((FileKind::Image, text));
        let pdf = |text| Some((FileKind::Pdf, text));
        check("PDF", "", pdf("PDF"), None);
        check("Pdf-Файлы Ёлка", "Ёлка", pdf("Pdf-Файлы"), None);
        check("Vidéo", "", Some((FileKind::Video, "Vidéo")), None);
        check("Сьогодні", "", None, Some((Period::Today, "Сьогодні")));
        check("фото моё", "", image("фото"), None);
        check("фото мое", "", image("фото"), None);
        for text in ["Today's", "Today’s"] {
            check(text, "", None, Some((Period::Today, text)));
        }
        let decomposed = "Сегодняшнии\u{306}";
        check(decomposed, "", None, Some((Period::Today, decomposed)));

        let times = times();
        for text in [
            "фото в п'ятницю",
            "фото з п'ятниці Zed",
            "фото за останні п'ять днів",
            "фото за останні дев'ять днів",
            "фото останніх п'яти днів",
        ] {
            let plain = read(text, &times);
            assert!(plain.time.is_some(), "{text}");
            for mark in ['’', 'ʼ', '‘', 'ʻ', '`', '´'] {
                let typed = text.replace('\'', &mark.to_string());
                let read = read(&typed, &times);
                assert_eq!(read.name, plain.name, "{typed}");
                let values = |read: &Understood| {
                    let kind = read.kind.as_ref().map(|found| found.value);
                    (kind, read.time.as_ref().map(|found| found.value))
                };
                assert_eq!(values(&read), values(&plain), "{typed}");
            }
        }
        // The name keeps the mark, and a word with it is not cut.
        check("фото Соловʼїна", "Соловʼїна", image("фото"), None);
    }

    #[test]
    fn the_letters_of_each_script_are_folded_as_in_the_search() {
        use FileKind::*;
        for (text, kind) in [
            ("PRÄSENTATION", Presentation),
            ("Prasentation", Presentation),
            ("IMÁGENES", Image),
            ("imagenes", Image),
            ("RÉPERTOIRE", Folder),
            ("repertoire", Folder),
            ("L’image", Image),
            ("planilha", Spreadsheet),
            ("ARŞİV", Archive),
            ("arsiv", Archive),
            ("FOTOĞRAFLARI", Image),
            ("fotograflari", Image),
            ("PDF’leri", Pdf),
            ("ＰＤＦ", Pdf),
            ("フォルタ\u{3099}", Folder),
        ] {
            check(text, "", Some((kind, text)), None);
        }
        for (text, period) in [
            ("MÄRZ", month(3)),
            ("Marz", month(3)),
            ("Août", month(8)),
            ("ÚLTIMA SEMANA", Period::PastWeek),
            ("KASIM", month(11)),
            ("kasim", month(11)),
            ("GEÇEN AY", month(11)),
            ("１２月", month(12)),
        ] {
            check(text, "", None, Some((period, text)));
        }
        let pdf = Some((Pdf, "PDF"));
        check("PDF das heißt Straße", "Straße", pdf, None);
        check("PDF DAS HEISST Straße", "Straße", pdf, None);
        assert_eq!(key("ＰＤＦ"), "ｐｄｆ", "full width is a letter of its own");
    }

    #[test]
    fn japanese_is_understood_only_between_blanks() {
        let pdf = Some((FileKind::Pdf, "PDF"));
        for (text, time) in [
            ("昨日 の PDF 請求書", "昨日"),
            ("昨日　の　PDF　請求書", "昨日"),
            ("昨日の PDF 請求書", "昨日の"),
        ] {
            let time = Some((Period::Yesterday, time));
            check(text, "請求書", pdf, time);
        }
        for text in ["昨日のPDF", "先週の写真 京都"] {
            check_plain(text, text);
        }
    }

    #[test]
    fn the_phrase_file_is_clean() {
        let lines =
            parse(PHRASES).unwrap_or_else(|line| panic!("line {line} is not a phrase line"));
        let mut seen = HashSet::new();
        for (lang, meaning, phrase) in lines {
            assert!(LANGS.contains(&lang), "{lang}");
            assert_eq!(
                phrase.split_whitespace().collect::<Vec<_>>().join(" "),
                phrase,
                "spaced once, trimmed"
            );
            // An elision, alone or as the last word of the glue.
            let elision = phrase.rsplit(' ').next().filter(|last| {
                meaning == Meaning::Skip
                    && last.ends_with('\'')
                    && table().meanings.get(&key(last)) == Some(&Meaning::Skip)
            });
            for word in phrase.split(' ') {
                let word = match elision {
                    Some(elision) if word == elision => word.trim_end_matches('\''),
                    _ => word,
                };
                let word = &*word.replace(PLACE, "5");
                assert_eq!(
                    word.trim_matches(is_separator),
                    word,
                    "never found: {phrase}"
                );
            }
            assert!(seen.insert((lang, phrase_key(phrase))), "twice: {phrase}");
            let is_counted = matches!(
                meaning,
                Meaning::Time(
                    When::DaysAgo(_)
                        | When::LastDays(_)
                        | When::LastWeeks(_)
                        | When::LastMonths(_)
                        | When::Year(_)
                )
            );
            let places = phrase.matches(PLACE).count();
            match meaning {
                Meaning::Name => assert!(places <= 1, "{phrase}"),
                _ => assert_eq!(places, usize::from(is_counted), "{phrase}"),
            }
        }
        let words: Vec<&str> = NUMBERS
            .iter()
            .flat_map(|(_, words)| words.split(' '))
            .collect();
        assert!(words.iter().all(|word| key(word) == *word));
        assert_eq!(table().numbers.len(), words.len(), "no word is two numbers");
        for broken in [
            "en\tpdf",
            "en\tpdf\t ",
            "\tpdf\tpdf",
            "en\tother\tthing",
            "en\tmonth_13\tundecimber",
            "en\tpdf\tpdf\tpdf",
        ] {
            assert_eq!(
                parse(&format!("en\tpdf\tpdf\n\n{broken}")),
                Err(3),
                "{broken}"
            );
        }
    }

    #[test]
    fn a_phrase_means_one_thing_in_every_language() {
        // A phrase that may differ, with the reason.
        const ALLOWED: [(&str, &str); 0] = [];
        let mut meanings = HashMap::new();
        for (lang, meaning, phrase) in parse(PHRASES).unwrap() {
            let key = phrase_key(phrase);
            let first = *meanings.entry(key.clone()).or_insert(meaning);
            assert!(
                first == meaning || ALLOWED.iter().any(|(allowed, _)| *allowed == key),
                "{lang} {phrase}: {first:?} and {meaning:?}"
            );
        }
    }
}
