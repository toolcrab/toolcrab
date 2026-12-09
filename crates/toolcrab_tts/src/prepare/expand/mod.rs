//! Numbers, dates, time, money and short forms written as words, one sentence at a time, in the
//! sentence's language. When a shape is not clearly known the token stays as written: a cardinal
//! glued to letters other than an ordinal suffix (`1st`; in ru / uk after a hyphen, `5-й`), a
//! suffix not known (`5-летний`), a leading zero, more than 12 digits, versions, IPs, phones,
//! `1/2`, a score (`счёт 1:10`), a short form that may be a unit (`10х15 см.`).

mod en;
mod ru;
mod slavic;
mod uk;

use super::Language;

/// The case of a cardinal: genitive after a word that takes it, else nominative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Nom,
    Gen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gender {
    M,
    F,
    N,
}

/// The form of an ordinal: nominative of each gender, then masculine genitive, locative and
/// instrumental, feminine locative ("о чотирнадцятій"), masculine dative, plural nominative and
/// plural genitive ("девяностых"). English has one form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    NomM,
    NomF,
    NomN,
    Gen,
    Loc,
    Instr,
    LocF,
    Dat,
    PlNom,
    PlGen,
}

/// A noun counted by a number: a unit, a currency or a scale word.
struct Noun {
    /// What replaces the noun after a number: short forms and signs, case-sensitive.
    short: &'static [&'static str],
    /// Nominative singular, after 2–4 (ru genitive singular, uk nominative plural), genitive
    /// singular, genitive plural; English uses the first and the last. Written out after a number,
    /// they stay as written and give the number its gender.
    forms: [&'static str; 4],
    gender: Gender,
    /// The hundredth part, for money.
    cents: Option<&'static Noun>,
}

const fn noun(short: &'static [&'static str], forms: [&'static str; 4], gender: Gender) -> Noun {
    Noun {
        short,
        forms,
        gender,
        cents: None,
    }
}

const fn money(
    short: &'static [&'static str],
    forms: [&'static str; 4],
    gender: Gender,
    cents: &'static Noun,
) -> Noun {
    Noun {
        short,
        forms,
        gender,
        cents: Some(cents),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShortKind {
    /// Its last dot may also end the sentence.
    Plain,
    /// Its dot never ends the sentence: a title before a name, or a form that leads into more.
    Lead,
    /// Only before a number.
    Number,
    /// Like `Lead`, but only at the start of a sentence or after `(`, `,` or `;`: elsewhere it
    /// may be a unit ("10х15 см.") and stays as written.
    Aside,
}

/// A short form and its words, matched as whole tokens; the first letter may be a capital.
struct Short {
    from: &'static str,
    to: &'static str,
    kind: ShortKind,
}

const fn short(from: &'static str, to: &'static str, kind: ShortKind) -> Short {
    Short { from, to, kind }
}

/// What the rules need of a language.
struct Lang {
    units: &'static [Noun],
    shorts: &'static [Short],
    /// Words, lower case, after which a cardinal is genitive.
    genitive: &'static [&'static str],
    /// Month names: genitive for ru / uk, as written for English.
    months: [&'static str; 12],
    /// The nouns after an ordinal year and the form each gives it.
    years: &'static [(&'static str, Form)],
    /// The short year noun, written with a dot; genitive unless after a word of `year_in`
    /// (locative).
    year_short: &'static str,
    year_in: &'static [&'static str],
    /// The year noun that also counts 2–4 years ("2 года"), or "".
    year_few: &'static str,
    /// The plural year nouns after a range of years and the form each gives its ends.
    year_ranges: &'static [(&'static str, Form)],
    /// The short plural year noun ("гг"), written with a dot.
    year_ranges_short: &'static str,
    /// Ordinal suffixes after a number (`5-й`, `1st`); in ru / uk only after a hyphen.
    suffixes: &'static [(&'static str, Form)],
    /// Russian and Ukrainian number words; English has its own code.
    numbers: Option<&'static slavic::Numbers>,
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Int(u64),
    /// The whole part and the digits after the decimal mark.
    Decimal(u64, String),
    Range(u64, u64),
}

/// What a number says, for a language to put in words.
enum Phrase<'a> {
    Amount {
        value: Value,
        case: Case,
        gender: Gender,
        scale: Option<&'static Noun>,
        unit: Option<&'static Noun>,
    },
    Ordinal(u64, Form),
    /// Month 1–12.
    Date {
        day: u64,
        month: usize,
        year: Option<u64>,
    },
    /// `before`: the word before the time.
    Time {
        hour: u64,
        minute: u64,
        before: &'a str,
    },
    Year(u64),
}

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    match lang.numbers {
        Some(numbers) => slavic::say(lang, numbers, phrase),
        None => en::say(lang, phrase),
    }
}

/// `sentence` with numbers, dates, time, money and short forms written as words in `language`;
/// as written in a language without tables.
pub(super) fn sentence(sentence: &str, language: Language) -> String {
    let lang = match language {
        Language::Ru => &ru::LANG,
        Language::Uk => &uk::LANG,
        Language::En => &en::LANG,
        Language::De
        | Language::Es
        | Language::Fr
        | Language::It
        | Language::Pt
        | Language::Tr
        | Language::Ja
        | Language::Other => return sentence.to_owned(),
    };
    let tokens = tokens(sentence);
    let mut out = String::with_capacity(sentence.len() * 2);
    let mut i = 0;
    while i < tokens.len() {
        let found = short_form(lang, &tokens, i)
            .or_else(|| en::month_first(lang, &tokens, i))
            .or_else(|| number(lang, &tokens, i));
        match found {
            Some((words, next)) => {
                out.push_str(&words);
                i = next;
            }
            None => {
                out.push_str(tokens[i].text);
                i += 1;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Num,
    Space,
    Mark,
}

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    start: usize,
}

const APOSTROPHES: &str = "'’ʼ";
/// Spaces between digit groups: plain, no-break, thin, narrow no-break.
const GROUP_SPACES: [&str; 4] = [" ", "\u{A0}", "\u{2009}", "\u{202F}"];

fn kind_of(c: char) -> Kind {
    if c.is_ascii_digit() {
        Kind::Num
    } else if c.is_alphabetic() {
        Kind::Word
    } else if c.is_whitespace() {
        Kind::Space
    } else {
        Kind::Mark
    }
}

/// Words (an apostrophe between letters inside), digit runs, single spaces and single marks.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let kind = kind_of(c);
        let mut end = start + c.len_utf8();
        while let Some(&(i, next)) = chars.peek() {
            let after = i + next.len_utf8();
            let joins = match kind {
                Kind::Num => kind_of(next) == Kind::Num,
                Kind::Word => {
                    kind_of(next) == Kind::Word
                        || APOSTROPHES.contains(next)
                            && text[after..]
                                .chars()
                                .next()
                                .is_some_and(char::is_alphabetic)
                }
                _ => false,
            };
            if !joins {
                break;
            }
            end = after;
            chars.next();
        }
        out.push(Token {
            kind,
            text: &text[start..end],
            start,
        });
    }
    merge_groups(text, out)
}

fn is(token: Option<&Token>, kind: Kind) -> bool {
    token.is_some_and(|token| token.kind == kind)
}

fn group_space(token: Option<&Token>) -> bool {
    token.is_some_and(|token| GROUP_SPACES.contains(&token.text))
}

/// Digit groups split by spaces ("1 250", "12 500 000") as one number token. Not after "+" or
/// another number, nor before another number: those are phones and lists.
fn merge_groups<'a>(text: &'a str, tokens: Vec<Token<'a>>) -> Vec<Token<'a>> {
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let first = tokens[i];
        let after_number =
            out.len() >= 2 && is(out.last(), Kind::Space) && is(out.get(out.len() - 2), Kind::Num);
        let lead = first.kind == Kind::Num
            && first.text.len() <= 3
            && !first.text.starts_with('0')
            && !after_number
            && out.last().is_none_or(|last| last.text != "+");
        let mut end = i;
        while lead
            && group_space(tokens.get(end + 1))
            && tokens
                .get(end + 2)
                .is_some_and(|next| next.kind == Kind::Num && next.text.len() == 3)
        {
            end += 2;
        }
        let list = group_space(tokens.get(end + 1)) && is(tokens.get(end + 2), Kind::Num);
        if end > i && !list {
            let last = tokens[end];
            out.push(Token {
                kind: Kind::Num,
                text: &text[first.start..last.start + last.text.len()],
                start: first.start,
            });
            i = end + 1;
        } else {
            out.push(first);
            i += 1;
        }
    }
    out
}

fn digits(token: &Token) -> String {
    token.text.chars().filter(char::is_ascii_digit).collect()
}

/// Whether a dot before `j` also ends the sentence: nothing or a capital follows.
fn ends_sentence(t: &[Token], j: usize) -> bool {
    match t.get(j) {
        None => true,
        Some(token) if token.kind == Kind::Space => t
            .get(j + 1)
            .and_then(|next| next.text.chars().next())
            .is_some_and(char::is_uppercase),
        _ => false,
    }
}

/// The index after an optional dot at `j`, and whether that dot ends the sentence.
fn dot_after(t: &[Token], j: usize) -> (usize, bool) {
    if t.get(j).is_some_and(|token| token.text == ".") {
        (j + 1, ends_sentence(t, j + 1))
    } else {
        (j, false)
    }
}

/// The word before `i`, at most one space between.
fn word_before<'a>(t: &[Token<'a>], i: usize) -> &'a str {
    let j = if i > 0 && t[i - 1].kind == Kind::Space {
        i - 1
    } else {
        i
    };
    match j.checked_sub(1).map(|k| t[k]) {
        Some(token) if token.kind == Kind::Word => token.text,
        _ => "",
    }
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The short form of `lang` that starts at `i`: its words and the index after it.
fn short_form(lang: &Lang, t: &[Token], i: usize) -> Option<(String, usize)> {
    if t[i].kind != Kind::Word {
        return None;
    }
    lang.shorts.iter().find_map(|short| {
        let mut j = i;
        let mut capital = false;
        let pattern = tokens(short.from);
        for (n, part) in pattern.iter().filter(|p| p.kind != Kind::Space).enumerate() {
            if n > 0 && is(t.get(j), Kind::Space) {
                j += 1;
            }
            let token = t.get(j)?;
            if token.text != part.text {
                if n == 0 && token.text == capitalised(part.text) {
                    capital = true;
                } else {
                    return None;
                }
            }
            j += 1;
        }
        let mut words = if capital {
            capitalised(short.to)
        } else {
            short.to.to_owned()
        };
        match short.kind {
            ShortKind::Number => {
                let next = j + usize::from(is(t.get(j), Kind::Space));
                if !is(t.get(next), Kind::Num) {
                    return None;
                }
                if next == j {
                    words.push(' ');
                }
            }
            ShortKind::Plain if short.from.ends_with('.') && ends_sentence(t, j) => {
                words.push('.');
            }
            ShortKind::Aside => {
                let opens = t[..i]
                    .iter()
                    .rfind(|token| token.kind != Kind::Space)
                    .is_none_or(|token| ["(", ",", ";"].contains(&token.text));
                if !opens {
                    return None;
                }
            }
            _ => {}
        }
        Some((words, j))
    })
}

/// A number and the marks between its parts: `08.12.2026`, `14:30`, `2–3`, `1,250.5`.
struct Run<'a> {
    parts: Vec<Token<'a>>,
    marks: String,
    end: usize,
}

fn run<'a>(t: &[Token<'a>], at: usize) -> Run<'a> {
    let mut run = Run {
        parts: vec![t[at]],
        marks: String::new(),
        end: at + 1,
    };
    while let (Some(mark), true) = (t.get(run.end), is(t.get(run.end + 1), Kind::Num)) {
        if mark.kind != Kind::Mark || !".,:/-–—".contains(mark.text) {
            break;
        }
        run.marks.push_str(mark.text);
        run.parts.push(t[run.end + 1]);
        run.end += 2;
    }
    run
}

enum Shape {
    Amount(Value),
    Date(u64, usize, Option<u64>),
    Time(u64, u64),
}

fn date(day: u64, month: u64, year: Option<u64>) -> Option<Shape> {
    const DAYS: [u64; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let days = *DAYS.get(usize::try_from(month).ok()?.checked_sub(1)?)?;
    (1..=days)
        .contains(&day)
        .then_some(Shape::Date(day, month as usize, year))
}

/// What a run is, or `None` when it stays as written. `counted`: a currency sign comes before
/// it or a noun after it, so ru / uk `dd.mm` is a decimal, not a date.
fn shape(lang: &Lang, run: &Run, counted: bool) -> Option<Shape> {
    let d: Vec<String> = run.parts.iter().map(digits).collect();
    let len = |k: usize| d[k].len();
    let int = |k: usize| -> Option<u64> {
        let s = &d[k];
        if s.len() > 12 || s.len() > 1 && s.starts_with('0') {
            return None;
        }
        s.parse().ok()
    };
    let num = |k: usize| d[k].parse::<u64>().ok();
    let slavic = lang.numbers.is_some();
    match run.marks.as_str() {
        "" => int(0).map(|n| Shape::Amount(Value::Int(n))),
        ".." if len(0) <= 2 && len(1) <= 2 && len(2) == 4 => date(num(0)?, num(1)?, num(2)),
        "--" if len(0) == 4 && len(1) == 2 && len(2) == 2 => date(num(2)?, num(1)?, num(0)),
        ":" if len(0) <= 2 && len(1) == 2 => {
            let (hour, minute) = (num(0)?, num(1)?);
            (hour <= 23 && minute <= 59).then_some(Shape::Time(hour, minute))
        }
        "-" | "–" | "—" => Some(Shape::Amount(Value::Range(int(0)?, int(1)?))),
        "." | "," if slavic => {
            let day_month = !counted && run.marks == "." && len(0) == 2 && len(1) == 2;
            day_month
                .then(|| date(num(0)?, num(1)?, None))
                .flatten()
                .or_else(|| Some(Shape::Amount(Value::Decimal(int(0)?, d[1].clone()))))
        }
        "." => Some(Shape::Amount(Value::Decimal(int(0)?, d[1].clone()))),
        marks if !slavic && marks.starts_with(',') => {
            let groups = d.len() - usize::from(marks.ends_with('.'));
            let commas = marks.trim_end_matches('.');
            let valid = commas.chars().all(|c| c == ',')
                && commas.len() == groups - 1
                && (1..=3).contains(&len(0))
                && !d[0].starts_with('0')
                && (1..groups).all(|k| len(k) == 3);
            let whole = d[..groups].concat();
            if !valid || whole.len() > 12 {
                return None;
            }
            let whole = whole.parse().ok()?;
            Some(Shape::Amount(if groups < d.len() {
                Value::Decimal(whole, d[groups].clone())
            } else {
                Value::Int(whole)
            }))
        }
        _ => None,
    }
}

/// The end of a phone number whose digits start at `at`: digits with spaces, hyphens and
/// brackets between.
fn phone_end(t: &[Token], at: usize) -> usize {
    let mut end = at + 1;
    loop {
        let mut k = end;
        while k < end + 3
            && t.get(k).is_some_and(|token| {
                token.kind == Kind::Space || ["-", "–", "(", ")"].contains(&token.text)
            })
        {
            k += 1;
        }
        if !is(t.get(k), Kind::Num) {
            return end;
        }
        end = k + 1;
    }
}

/// A noun of `nouns` after a number.
enum Found {
    /// A short form at the number or after one space: the index after it and whether its dot
    /// ends the sentence.
    Short(&'static Noun, usize, bool),
    /// Written out: stays.
    Written(&'static Noun),
}

fn noun_at(nouns: &'static [Noun], t: &[Token], j: usize) -> Option<Found> {
    let k = j + usize::from(is(t.get(j), Kind::Space));
    let token = t
        .get(k)
        .filter(|token| matches!(token.kind, Kind::Word | Kind::Mark))?;
    if let Some(noun) = nouns.iter().find(|noun| noun.short.contains(&token.text)) {
        let (next, dot) = if token.kind == Kind::Word {
            dot_after(t, k + 1)
        } else {
            (k + 1, false)
        };
        return Some(Found::Short(noun, next, dot));
    }
    nouns
        .iter()
        .find(|noun| noun.forms.contains(&token.text))
        .map(Found::Written)
}

fn in_year(lang: &Lang, before: &str) -> bool {
    lang.year_in.contains(&before.to_lowercase().as_str())
}

/// The year noun after a year at `j`: the form it gives, the index after it, whether its dot
/// ends the sentence, and the noun when written out (not the short form).
fn year_noun(
    lang: &Lang,
    t: &[Token],
    j: usize,
    before: &str,
) -> Option<(Form, usize, bool, Option<&'static str>)> {
    if !is(t.get(j), Kind::Space) {
        return None;
    }
    let word = t.get(j + 1).filter(|token| token.kind == Kind::Word)?;
    if let Some(&(noun, form)) = lang.years.iter().find(|(noun, _)| *noun == word.text) {
        return Some((form, j + 2, false, Some(noun)));
    }
    if word.text != lang.year_short {
        return None;
    }
    let form = if in_year(lang, before) {
        Form::Loc
    } else {
        Form::Gen
    };
    let (next, dot) = dot_after(t, j + 2);
    (next > j + 2).then_some((form, next, dot, None))
}

fn year_word(lang: &Lang, form: Form) -> &'static str {
    lang.years
        .iter()
        .find(|(_, f)| *f == form)
        .map_or("", |(noun, _)| noun)
}

/// Words, lower case, after which `H:MM` is a score or a ratio, not a time.
const SCORES: &[&str] = &[
    "счёт",
    "счет",
    "счётом",
    "счетом",
    "соотношение",
    "соотношением",
    "рахунок",
    "рахунком",
    "співвідношення",
    "співвідношенням",
    "ratio",
    "score",
];

/// `t[i..end]` as written and `end`.
fn written(t: &[Token], i: usize, end: usize) -> (String, usize) {
    (t[i..end].iter().map(|token| token.text).collect(), end)
}

/// The number that starts at `i` (a digit or a currency sign before one) in words, and the index
/// after all it took; as written when it stays.
fn number(lang: &Lang, t: &[Token], i: usize) -> Option<(String, usize)> {
    let prefix = match t[i].kind {
        Kind::Num => None,
        Kind::Mark if is(t.get(i + 1), Kind::Num) => Some(lang.units.iter().find(|noun| {
            noun.short.contains(&t[i].text) && !t[i].text.chars().any(char::is_alphabetic)
        })?),
        _ => return None,
    };
    let at = i + usize::from(prefix.is_some());
    let as_written = |end: usize| Some(written(t, i, end));
    let before = i.checked_sub(1).map(|j| t[j]);
    if before.is_some_and(|token| token.text == "+") {
        return as_written(phone_end(t, at));
    }
    let run = run(t, at);
    let end = run.end;
    if prefix.is_none() && before.is_some_and(|token| token.kind == Kind::Word) {
        return as_written(end);
    }
    let scales = lang.numbers.map_or(&[][..], |numbers| &numbers.scales[..]);
    let counted = prefix.is_some()
        || noun_at(lang.units, t, end).is_some()
        || noun_at(scales, t, end).is_some();
    let Some(shape) = shape(lang, &run, counted) else {
        return as_written(end);
    };
    let int = matches!(shape, Shape::Amount(Value::Int(_)));
    let glued = is(t.get(end), Kind::Word);
    let amount = matches!(shape, Shape::Amount(_));
    if glued && (prefix.is_some() || !int) || prefix.is_some() && !amount {
        return as_written(end);
    }
    let word = word_before(t, i);
    let value = match shape {
        Shape::Date(day, month, year) => {
            let (mut next, mut dot) = (end, false);
            if year.is_some()
                && let Some((_, after, ends, _)) = year_noun(lang, t, end, word)
            {
                (next, dot) = (after, ends);
            }
            let words = say(lang, Phrase::Date { day, month, year })?;
            return Some((format!("{words}{}", if dot { "." } else { "" }), next));
        }
        Shape::Time(hour, minute) => {
            let after = t
                .get(end + 1)
                .filter(|_| is(t.get(end), Kind::Space))
                .map_or(String::new(), |token| token.text.to_lowercase());
            if SCORES.contains(&word.to_lowercase().as_str()) || SCORES.contains(&after.as_str()) {
                return as_written(end);
            }
            let phrase = Phrase::Time {
                hour,
                minute,
                before: word,
            };
            return Some((say(lang, phrase)?, end));
        }
        Shape::Amount(value) => value,
    };
    if prefix.is_none() {
        let len = |part: &Token| {
            let all_digits = part.text.bytes().all(|b| b.is_ascii_digit());
            if all_digits { part.text.len() } else { 0 }
        };
        let said = match value {
            Value::Int(n) => en::day_first(lang, t, i)
                .or_else(|| suffixed(lang, t, i, end, n))
                .or_else(|| year(lang, t, i, end, n, len(&run.parts[0]), word))
                .or_else(|| day(lang, t, end, n, len(&run.parts[0]))),
            Value::Range(a, b) if len(&run.parts[0]) == 4 && len(&run.parts[1]) == 4 => {
                year_range(lang, t, end, (a, b), word)
            }
            Value::Range(a, b) if (1..=2).contains(&len(&run.parts[0])) => {
                day(lang, t, end, b, len(&run.parts[1]))
                    .filter(|_| date(a, 1, None).is_some())
                    .and_then(|(last, next)| {
                        let first = say(lang, Phrase::Ordinal(a, Form::Gen))?;
                        Some((format!("{first} — {last}"), next))
                    })
            }
            _ => None,
        };
        if said.is_some() {
            return said;
        }
    }
    let case = if lang.genitive.contains(&word.to_lowercase().as_str()) {
        Case::Gen
    } else {
        Case::Nom
    };
    let (mut next, mut dot) = (end, false);
    let mut gender = prefix.map_or(Gender::M, |noun| noun.gender);
    let mut scale = None;
    match noun_at(scales, t, next) {
        Some(Found::Short(noun, after, ends)) => {
            (scale, gender, next, dot) = (Some(noun), noun.gender, after, ends);
        }
        Some(Found::Written(noun)) => gender = noun.gender,
        None => {}
    }
    let mut unit = prefix;
    if prefix.is_none() {
        match noun_at(lang.units, t, next) {
            Some(Found::Short(noun, after, ends)) => {
                (unit, next, dot) = (Some(noun), after, ends);
                if scale.is_none() {
                    gender = noun.gender;
                }
            }
            Some(Found::Written(noun)) if scale.is_none() => gender = noun.gender,
            _ => {}
        }
    }
    let phrase = Phrase::Amount {
        value,
        case,
        gender,
        scale,
        unit,
    };
    let Some(words) = say(lang, phrase) else {
        return as_written(end);
    };
    Some((format!("{words}{}", if dot { "." } else { "" }), next))
}

/// `n` at `i..end` with an ordinal suffix: glued in English (`1st`), after a hyphen in ru / uk
/// (`5-й`, `1990-х`, `2-х`). A suffix not known, or one its words do not end with, leaves the
/// whole token as written.
fn suffixed(lang: &Lang, t: &[Token], i: usize, end: usize, n: u64) -> Option<(String, usize)> {
    let next = t.get(end)?;
    let Some(numbers) = lang.numbers else {
        if next.kind != Kind::Word {
            return None;
        }
        let form = lang.suffixes.iter().find(|(s, _)| *s == next.text);
        return Some(match form {
            Some(&(_, form)) => (say(lang, Phrase::Ordinal(n, form))?, end + 1),
            None => written(t, i, end),
        });
    };
    if next.kind == Kind::Word {
        return Some(written(t, i, end));
    }
    let suffix = t.get(end + 1).filter(|token| {
        next.text == "-"
            && token.kind == Kind::Word
            && token
                .text
                .chars()
                .all(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
    })?;
    let plural = match t.get(end + 2) {
        None => true,
        Some(token) if token.kind == Kind::Mark => true,
        Some(token) if token.kind == Kind::Space => t.get(end + 3).is_some_and(|noun| {
            lang.year_ranges
                .iter()
                .any(|(plural, _)| *plural == noun.text)
        }),
        _ => false,
    };
    let said = slavic::suffixed(lang, numbers, n, suffix.text, plural);
    Some(said.map_or_else(|| written(t, i, end + 2), |words| (words, end + 2)))
}

/// `n` at `i..end` (`len` digits, 0 when grouped) as a year: before a year noun, bare in English,
/// or in ru / uk after a day and a month name.
fn year(
    lang: &Lang,
    t: &[Token],
    i: usize,
    end: usize,
    n: u64,
    len: usize,
    before: &str,
) -> Option<(String, usize)> {
    if let Some((form, next, dot, full)) = year_noun(lang, t, end, before) {
        let year = match full {
            Some(noun) => {
                let one = n % 10 == 1 && n % 100 != 11;
                let few = (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100));
                let counts = one || few && noun == lang.year_few;
                len > 0 && (1..=2999).contains(&n) && (n >= 1000 || !counts)
            }
            None => (3..=4).contains(&len) && in_year(lang, before) || (1000..=2100).contains(&n),
        };
        if !year {
            let unit = lang
                .units
                .iter()
                .any(|noun| noun.short.contains(&lang.year_short));
            return (full.is_none() && !unit).then(|| written(t, i, end));
        }
        let words = say(lang, Phrase::Ordinal(n, form))?;
        let dot = if dot { "." } else { "" };
        return Some((format!("{words} {}{dot}", year_word(lang, form)), next));
    }
    if len != 4 || noun_at(lang.units, t, end).is_some() {
        return None;
    }
    if lang.numbers.is_none() {
        return (1100..=2099)
            .contains(&n)
            .then(|| Some((say(lang, Phrase::Year(n))?, end)))
            .flatten();
    }
    let after_date = i >= 4
        && is(t.get(i - 1), Kind::Space)
        && lang.months.contains(&t[i - 2].text)
        && is(t.get(i - 3), Kind::Space)
        && t[i - 4].kind == Kind::Num
        && t[i - 4].text.len() <= 2;
    if !after_date || !(1000..=2999).contains(&n) {
        return None;
    }
    let words = say(lang, Phrase::Ordinal(n, Form::Gen))?;
    Some((format!("{words} {}", year_word(lang, Form::Gen)), end))
}

/// A ru / uk day before a month name, as a genitive ordinal ("восьмого декабря").
fn day(lang: &Lang, t: &[Token], end: usize, n: u64, len: usize) -> Option<(String, usize)> {
    let month = lang.numbers.is_some()
        && (1..=2).contains(&len)
        && is(t.get(end), Kind::Space)
        && t.get(end + 1)
            .is_some_and(|token| lang.months.contains(&token.text))
        && date(n, 1, None).is_some();
    month
        .then(|| Some((say(lang, Phrase::Ordinal(n, Form::Gen))?, end)))
        .flatten()
}

/// A range of two years: bare in English, before a plural year noun in ru / uk ("1941–1945
/// годах").
fn year_range(
    lang: &Lang,
    t: &[Token],
    end: usize,
    (a, b): (u64, u64),
    before: &str,
) -> Option<(String, usize)> {
    if lang.numbers.is_none() {
        let years = 1100..=2099;
        if !years.contains(&a) || !years.contains(&b) || noun_at(lang.units, t, end).is_some() {
            return None;
        }
        let (first, last) = (say(lang, Phrase::Year(a))?, say(lang, Phrase::Year(b))?);
        return Some((format!("{first} to {last}"), end));
    }
    let years = 1000..=2999;
    if !years.contains(&a) || !years.contains(&b) || !is(t.get(end), Kind::Space) {
        return None;
    }
    let word = t.get(end + 1)?.text;
    let (form, next, dot) = match lang.year_ranges.iter().find(|(noun, _)| *noun == word) {
        Some(&(_, form)) => (form, end + 2, false),
        None if word == lang.year_ranges_short => {
            let (next, dot) = dot_after(t, end + 2);
            let form = if in_year(lang, before) {
                Form::Loc
            } else {
                Form::NomM
            };
            (form, next, dot)
        }
        None => return None,
    };
    if next == end + 2 && word == lang.year_ranges_short {
        return None;
    }
    let noun = lang.year_ranges.iter().find(|(_, f)| *f == form)?.0;
    let (first, last) = (
        say(lang, Phrase::Ordinal(a, form))?,
        say(lang, Phrase::Ordinal(b, form))?,
    );
    let dot = if dot { "." } else { "" };
    Some((format!("{first} — {last} {noun}{dot}"), next))
}

/// Cases in `language`: each input and its words.
#[cfg(test)]
fn check(language: Language, cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        assert_eq!(sentence(input, language), *expected, "{input}");
    }
}
