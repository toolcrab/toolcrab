//! Numbers, dates, time, money and short forms written as words, one sentence at a time, in the
//! sentence's language. When a shape is not clearly known the token stays as written: a cardinal
//! glued to letters other than an ordinal suffix (`1st`; in ru / uk after a hyphen, `5-й`) or the
//! Italian "mila", a suffix not known (`5-летний`), a leading zero, more than 12 digits, versions,
//! IPs, phones (German, Spanish, Italian and Portuguese say one of a phone's shape digit by digit, the
//! Brazilian area code in brackets as a number, French in pairs), `1/2`, a score (`счёт 1:10`),
//! a short form that may be a unit (`10х15 см.`), a unit sign written before a number after a
//! letter (`US$5`, `Rabatt%20`; in German also `US$ 5`), a
//! currency sign's (in German also a code's) amount (the sign glued; in German also after a
//! space) before a scale word
//! written out, in any case (`$5 million`, `€ 21 Millionen`, `$5 MILLONES`). Russian and Ukrainian share one grammar
//! ([`slavic`]); English and German each have their own code ([`Latin`]); Spanish, French, Italian
//! and Portuguese take their number words from CLDR rules ([`rbnf`]) through the shared rules of
//! [`romance`].

mod de;
mod en;
mod es;
mod fr;
mod it;
mod pt;
mod rbnf;
mod romance;
mod ru;
mod slavic;
mod uk;

use super::split::Joins;
use super::{Language, Portuguese};

/// The languages whose sentences go on after some dots, and where.
pub(super) static JOINS: [(Language, &Joins); 5] = [
    (Language::De, &de::JOINS),
    (Language::Es, &es::JOINS),
    (Language::Fr, &fr::JOINS),
    (Language::It, &it::JOINS),
    (Language::Pt, &pt::JOINS),
];

/// The case of a cardinal: genitive after a word that takes it, accusative before the accusative
/// of a feminine noun of the tables ("одну минуту"; it differs from the nominative only there),
/// else nominative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Nom,
    Gen,
    Acc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gender {
    M,
    F,
    N,
}

/// The form of an ordinal: nominative of each gender, then masculine genitive, locative and
/// instrumental, feminine locative ("о чотирнадцятій"), masculine dative, plural nominative,
/// plural genitive ("девяностых"), feminine genitive ("до вісімнадцятої") and feminine
/// accusative ("на сьому"). English uses only `NomM`; German says no ordinal through it.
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
    GenF,
    AccF,
}

/// A noun counted by a number: a unit, a currency or a scale word.
struct Noun {
    /// What replaces the noun after a number: short forms and signs, case-sensitive; a key ending
    /// in a dot is a short form written with one, matched with or without it.
    short: &'static [&'static str],
    /// Nominative singular, after 2–4 (ru genitive singular, uk nominative plural), genitive
    /// singular, genitive plural; a Latin language uses the first and the last. Written out after
    /// a number, they stay as written and give the number its gender.
    forms: [&'static str; 4],
    gender: Gender,
    /// The hundredth part, for money.
    cents: Option<&'static Noun>,
}

impl Noun {
    /// The form for one of it, or for more: in a Latin language.
    fn counted(&self, one: bool) -> &'static str {
        if one { self.forms[0] } else { self.forms[3] }
    }

    /// Whether it is money: it has cents, or it is the pound of a language that gives it none.
    fn is_currency(&self) -> bool {
        self.cents.is_some() || self.short.contains(&"£")
    }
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
    /// A title before a name, or a form that leads into more: its dot ends the sentence only at
    /// the end of the text.
    Lead,
    /// Only before a number.
    Number,
    /// A form that leads into more, only at the start of a sentence or after `(`, `,` or `;`:
    /// elsewhere it may be a unit ("10х15 см.") and stays as written. Its dot never ends the
    /// sentence, not even at the end of the text.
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
    /// Month names: genitive for ru / uk, as written for a Latin language.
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
    words: Words,
}

/// The number words of a language and the rules its family has.
enum Words {
    /// Russian and Ukrainian: one grammar over each language's tables.
    Slavic(&'static slavic::Numbers),
    /// A language with its own code for words and for the shapes only it writes.
    Latin(&'static Latin),
}

/// Words, and the index after the tokens they replace.
type Said = (String, usize);

/// What a language with its own code gives the shared rules.
struct Latin {
    say: fn(&Lang, Phrase) -> Option<String>,
    /// A decimal comma and dots between digit groups ("1.250,5"); else a decimal point and commas.
    decimal_comma: bool,
    /// Nouns start with a capital, so a capital after a dot inside a sentence does not end it.
    capital_nouns: bool,
    /// The languages that a part with a number must each beat alone for the part to be evident
    /// in this language ([`crate::prepare::evident`]).
    rivals: &'static [Language],
    /// Scale words after a number ("Mio."), like units.
    scales: &'static [Noun],
    /// Scale words and short forms, lower case, beyond the forms of `scales`; never said, only
    /// known by [`written_scale`] ("mil", "million", "md").
    scales_written: &'static [&'static str],
    /// The words, lower case, between a scale and the noun it counts ("5 millones de dólares");
    /// one that ends in "'" is glued to the noun ("5 millions d'euros").
    scale_links: &'static [&'static str],
    /// The names for more of a currency that also name another thing ("livres": pounds, books).
    homonyms: &'static [&'static str],
    /// The language's rules at any token, tried after short forms and before numbers.
    token: fn(&Lang, &[Token], usize) -> Option<Said>,
    /// The language's rules at a number with no sign before it, not after `+` or a letter: the
    /// number at `i` and its run. Tried before the shared rules.
    number: fn(&Lang, &[Token], usize, &Run) -> Option<Said>,
}

impl Lang {
    fn numbers(&self) -> Option<&'static slavic::Numbers> {
        match self.words {
            Words::Slavic(numbers) => Some(numbers),
            Words::Latin(_) => None,
        }
    }

    fn latin(&self) -> Option<&'static Latin> {
        match self.words {
            Words::Slavic(_) => None,
            Words::Latin(latin) => Some(latin),
        }
    }

    fn scales(&self) -> &'static [Noun] {
        match self.words {
            Words::Slavic(numbers) => &numbers.scales,
            Words::Latin(latin) => latin.scales,
        }
    }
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
    /// `form`: the day's (ru / uk; genitive unless a preposition asks for another).
    Date {
        day: u64,
        month: usize,
        year: Option<u64>,
        form: Form,
    },
    /// `before`: the word before the time; `noun`: whether a round hour takes its hour noun (ru /
    /// uk; not in "с 9:00 до 18:00", where only the last hour does).
    Time {
        hour: u64,
        minute: u64,
        before: &'a str,
        noun: bool,
    },
    Year(u64),
    /// From the first year to the second, bare (no year noun); `None` where the language says
    /// ranges otherwise.
    YearRange(u64, u64),
}

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    match lang.words {
        Words::Slavic(numbers) => slavic::say(lang, numbers, phrase),
        Words::Latin(latin) => (latin.say)(lang, phrase),
    }
}

/// The tables of `language`, when it has them.
const fn table(language: Language, portuguese: Portuguese) -> Option<&'static Lang> {
    match language {
        Language::Ru => Some(&ru::LANG),
        Language::Uk => Some(&uk::LANG),
        Language::En => Some(&en::LANG),
        Language::De => Some(&de::LANG),
        Language::Es => Some(&es::LANG),
        Language::Fr => Some(&fr::LANG),
        Language::It => Some(&it::LANG),
        Language::Pt => Some(match portuguese {
            Portuguese::Brazil => &pt::BRAZIL,
            Portuguese::Portugal => &pt::PORTUGAL,
        }),
        Language::Tr | Language::Ja | Language::Other => None,
    }
}

/// The languages that a part with a number must each beat alone for the part to be evident in
/// `language`; none for a language without Latin tables.
pub(super) fn rivals(language: Language) -> &'static [Language] {
    table(language, Portuguese::Brazil)
        .and_then(Lang::latin)
        .map_or(&[], |latin| latin.rivals)
}

/// Whether `language` has tables and starts its nouns with a capital.
pub(super) fn capital_nouns(language: Language) -> bool {
    table(language, Portuguese::Brazil)
        .and_then(Lang::latin)
        .is_some_and(|latin| latin.capital_nouns)
}

/// `sentence` with numbers, dates, time, money and short forms written as words in `language`;
/// as written in a language without tables.
pub(super) fn in_words(sentence: &str, language: Language, portuguese: Portuguese) -> String {
    let Some(lang) = table(language, portuguese) else {
        return sentence.to_owned();
    };
    let tokens = tokens(sentence);
    let mut out = String::with_capacity(sentence.len() * 2);
    let mut i = 0;
    while i < tokens.len() {
        let found = short_form(lang, &tokens, i)
            .or_else(|| {
                lang.latin()
                    .and_then(|latin| (latin.token)(lang, &tokens, i))
            })
            .or_else(|| number(lang, &tokens, i));
        match found {
            Some((words, next)) => {
                if let Some(numbers) = lang.numbers() {
                    lengthen_since(numbers, &mut out, &words);
                }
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

/// `out` with the first word of `since` it ends with, and a space, replaced by the form
/// [`slavic::since_before`] gives before `words` ("С 2 мая" → "Со второго мая").
fn lengthen_since(numbers: &slavic::Numbers, out: &mut String, words: &str) {
    let (short, long) = (numbers.since[0], slavic::since_before(numbers, words));
    if long == short {
        return;
    }
    for (from, to) in [
        (short.to_owned(), long.to_owned()),
        (capitalised(short), capitalised(long)),
    ] {
        let Some(head) = out.strip_suffix(&format!("{from} ")) else {
            continue;
        };
        if !head.chars().next_back().is_some_and(char::is_alphabetic) {
            *out = format!("{head}{to} ");
        }
        return;
    }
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

/// The ASCII digits of `text` one by one in `ones` (the words for 0–9), a comma where anything
/// else (a group space) breaks them.
fn one_by_one(text: &str, ones: &[&str]) -> String {
    let groups: Vec<String> = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|group| !group.is_empty())
        .map(|group| {
            let words: Vec<&str> = group.bytes().map(|d| ones[usize::from(d - b'0')]).collect();
            words.join(" ")
        })
        .collect();
    groups.join(", ")
}

/// Whether a dot before `j` also ends the sentence: nothing follows, or a capital where nouns
/// have none.
fn ends_sentence(lang: &Lang, t: &[Token], j: usize) -> bool {
    match t.get(j) {
        None => true,
        Some(token) if token.kind == Kind::Space => {
            !lang.latin().is_some_and(|latin| latin.capital_nouns)
                && t.get(j + 1)
                    .and_then(|next| next.text.chars().next())
                    .is_some_and(char::is_uppercase)
        }
        _ => false,
    }
}

/// The index after an optional dot at `j`, and whether that dot ends the sentence.
fn dot_after(lang: &Lang, t: &[Token], j: usize) -> (usize, bool) {
    if t.get(j).is_some_and(|token| token.text == ".") {
        (j + 1, ends_sentence(lang, t, j + 1))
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

/// Whether a hyphen glued to a word stands right before `i` ("a-5").
fn after_hyphened_word(t: &[Token], i: usize) -> bool {
    i >= 2 && t[i - 1].text == "-" && t[i - 2].kind == Kind::Word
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
            ShortKind::Plain if short.from.ends_with('.') && ends_sentence(lang, t, j) => {
                words.push('.');
            }
            ShortKind::Lead if short.from.ends_with('.') && j == t.len() => words.push('.'),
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
    let slavic = lang.numbers().is_some();
    let (group, point) = if lang.latin().is_some_and(|latin| latin.decimal_comma) {
        ('.', ',')
    } else {
        (',', '.')
    };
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
        marks if marks.len() == 1 && marks.starts_with(point) => {
            Some(Shape::Amount(Value::Decimal(int(0)?, d[1].clone())))
        }
        marks if !slavic && marks.starts_with(group) => {
            let groups = d.len() - usize::from(marks.ends_with(point));
            let between = marks.trim_end_matches(point);
            let valid = between.chars().all(|c| c == group)
                && between.len() == groups - 1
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

/// The noun of `nouns` at `j`, after at most one space: by a short form of up to three tokens
/// ("km/h", "°C", "m²"; a space only where the key has one, "º C"), or by a written form. A
/// short form ending in a letter takes a dot after it, unless nouns have capitals and its key has
/// no dot ("°C", "kg"): there the dot stays in the text.
fn noun_at(lang: &Lang, nouns: &'static [Noun], t: &[Token], j: usize) -> Option<Found> {
    let k = j + usize::from(is(t.get(j), Kind::Space));
    let token = t
        .get(k)
        .filter(|token| matches!(token.kind, Kind::Word | Kind::Mark))?;
    for len in (1..=3).rev() {
        let Some(parts) = t.get(k..k + len) else {
            continue;
        };
        let text: String = parts.iter().map(|part| part.text).collect();
        if let Some((noun, key)) = nouns.iter().find_map(|noun| {
            let key = noun
                .short
                .iter()
                .find(|key| key.strip_suffix('.').unwrap_or(key) == text)?;
            Some((noun, key))
        }) {
            let last = k + len - 1;
            let capital_nouns = lang.latin().is_some_and(|latin| latin.capital_nouns);
            let (next, dot) =
                if t[last].kind == Kind::Word && (key.ends_with('.') || !capital_nouns) {
                    dot_after(lang, t, last + 1)
                } else {
                    (last + 1, false)
                };
            return Some(Found::Short(noun, next, dot));
        }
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
    let (next, dot) = dot_after(lang, t, j + 2);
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

/// "-5", "−5" at the start or after a space or a bracket: `word` and the number's words; also
/// before a number that stays as written only when `before_written`, else `None` there.
fn minus(lang: &Lang, t: &[Token], i: usize, word: &str, before_written: bool) -> Option<Said> {
    let free = i
        .checked_sub(1)
        .is_none_or(|k| t[k].kind == Kind::Space || t[k].text == "(");
    if !["-", "−"].contains(&t[i].text) || !is(t.get(i + 1), Kind::Num) || !free {
        return None;
    }
    let (words, next) = number(lang, t, i + 1)?;
    if !before_written && words == written(t, i + 1, next).0 {
        return None;
    }
    Some((format!("{word} {words}"), next))
}

/// Money written with 1–2 decimals (one decimal counts tens of cents: "12,5" is 50): `main` (the
/// whole amount with its noun) when the cents are 0, `alone` of the cents when the whole is 0,
/// else `main` and `after` of the cents.
fn with_cents(
    whole: u64,
    digits: &str,
    main: String,
    alone: impl FnOnce(u64) -> Option<String>,
    after: impl FnOnce(u64) -> Option<String>,
) -> Option<String> {
    let part = digits.parse::<u64>().ok()? * if digits.len() == 1 { 10 } else { 1 };
    match (whole, part) {
        (_, 0) => Some(main),
        (0, _) => alone(part),
        _ => Some(format!("{main} {}", after(part)?)),
    }
}

/// `t[i..end]` as written and `end`.
fn written(t: &[Token], i: usize, end: usize) -> (String, usize) {
    (t[i..end].iter().map(|token| token.text).collect(), end)
}

/// The number that starts at `i` (a digit or a currency sign before one) in words, and the index
/// after all it took; as written when it stays.
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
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
    if before.is_some_and(|token| token.kind == Kind::Word) {
        return as_written(end);
    }
    if prefix.is_some()
        && let Some(after) = written_scale(lang, t, end)
    {
        return as_written(after);
    }
    if prefix.is_none()
        && let Some(said) = lang
            .latin()
            .and_then(|latin| (latin.number)(lang, t, i, &run))
    {
        return Some(said);
    }
    let scales = lang.scales();
    let counted = prefix.is_some()
        || noun_at(lang, lang.units, t, end).is_some()
        || noun_at(lang, scales, t, end).is_some();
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
            let form = lang
                .numbers()
                .map_or(Form::Gen, |numbers| day_form(numbers, &word.to_lowercase()));
            let words = say(
                lang,
                Phrase::Date {
                    day,
                    month,
                    year,
                    form,
                },
            )?;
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
            let until_time = lang.numbers().is_some_and(|numbers| {
                opens_range(numbers, &word.to_lowercase())
                    && after_word(t, end, numbers.until)
                        .is_some_and(|k| clock_at(lang, t, k, &numbers.hour.forms))
            });
            let phrase = Phrase::Time {
                hour,
                minute,
                before: word,
                noun: !until_time,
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
            Value::Int(n) => suffixed(lang, t, i, end, n)
                .or_else(|| year(lang, t, i, end, n, len(&run.parts[0]), word))
                .or_else(|| day(lang, t, end, n, len(&run.parts[0]), word))
                .or_else(|| hour(lang, t, i, end, n, word)),
            Value::Range(a, b) if len(&run.parts[0]) == 4 && len(&run.parts[1]) == 4 => {
                year_range(lang, t, end, (a, b), word)
            }
            Value::Range(a, b)
                if lang.numbers().is_some()
                    && (1..=2).contains(&len(&run.parts[0]))
                    && (1..=2).contains(&len(&run.parts[1]))
                    && date(a, 1, None).is_some()
                    && date(b, 1, None).is_some()
                    && month_after(lang, t, end) =>
            {
                day_range(lang, word, (a, ""), (b, t[end + 1].text)).map(|words| (words, end + 2))
            }
            _ => None,
        };
        if said.is_some() {
            return said;
        }
    }
    let lower = word.to_lowercase();
    let genitive_noun = |nouns: &'static [Noun]| match (noun_at(lang, nouns, t, end), &value) {
        (Some(Found::Written(noun)), Value::Int(n)) => {
            let k = end + usize::from(is(t.get(end), Kind::Space));
            t.get(k)
                .is_some_and(|word| word.text == slavic::counted(noun, *n, Case::Gen))
        }
        (found, _) => matches!(found, Some(Found::Written(_))),
    };
    let since = lang.numbers().is_some_and(|numbers| {
        numbers.since.contains(&lower.as_str())
            && (followed_by(t, end, numbers.until)
                || genitive_noun(lang.units)
                || genitive_noun(scales))
    });
    let mut case = if lang.genitive.contains(&lower.as_str()) || since {
        Case::Gen
    } else {
        Case::Nom
    };
    let (mut next, mut dot) = (end, false);
    let mut gender = prefix.map_or(Gender::M, |noun| noun.gender);
    let mut scale = None;
    match noun_at(lang, scales, t, next) {
        Some(Found::Short(noun, after, ends)) => {
            (scale, gender, next, dot) = (Some(noun), noun.gender, after, ends);
        }
        Some(Found::Written(noun)) => gender = noun.gender,
        None => {}
    }
    let mut unit = prefix;
    if prefix.is_none() {
        match noun_at(lang, lang.units, t, next) {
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
    if let Some(said) = unit {
        let (named, after, ends) = said_once(lang, t, &value, scale, (said, next, dot));
        (unit, next, dot) = (Some(named), after, ends);
    }
    let accusative = is(t.get(next), Kind::Space)
        && t.get(next + 1).is_some_and(|noun| {
            feminine_accusative(lang.units, noun.text) || feminine_accusative(scales, noun.text)
        });
    if case == Case::Nom
        && scale.is_none()
        && unit.is_none()
        && matches!(value, Value::Int(n) if slavic::one(n))
        && accusative
    {
        (case, gender) = (Case::Acc, Gender::F);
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

/// The currency `unit` to say after `value` and `scale`, the index after it and whether its dot ends
/// the sentence, when the amount so far ends at `next` with `dot`: the same currency
/// [`named_again`] there is taken with it. Not when `dot` ends the sentence, nor for a name of
/// [`Latin::homonyms`] after a link that does not belong to the number ("10 £ de livres", but
/// "1 000 000 £ de livres").
///
/// Decision record: `docs/adr/0127-currency-named-twice.md`.
fn said_once(
    lang: &Lang,
    t: &[Token],
    value: &Value,
    scale: Option<&Noun>,
    (unit, next, dot): (&'static Noun, usize, bool),
) -> (&'static Noun, usize, bool) {
    let round = match value {
        Value::Int(n) | Value::Range(_, n) => *n > 0 && n % 1_000_000 == 0,
        Value::Decimal(..) => false,
    };
    let other_thing = !round
        && scale.is_none()
        && link_at(lang, t, next)
        && lang
            .latin()
            .is_some_and(|latin| latin.homonyms.contains(&unit.counted(false)));
    let again = if dot || other_thing {
        None
    } else {
        named_again(lang, t, next, unit)
    };
    again.unwrap_or((unit, next, dot))
}

/// The name or sign of the currency `unit` at `j`, after an amount that already says `unit`, its
/// sign before the number or after it ("€21 Mio. Euro", "$5 USD", "$5 mill. de dólares",
/// "1 000 000 € d'euros"): the noun to say for both (`unit`, or a fuller name of it, "US-Dollar"),
/// the index after it and whether its dot ends the sentence. `None` for a unit that is no currency
/// ("10 h d'heures"), and where [`named`] finds another noun or none.
///
/// Decision record: `docs/adr/0127-currency-named-twice.md`.
fn named_again(
    lang: &Lang,
    t: &[Token],
    j: usize,
    unit: &'static Noun,
) -> Option<(&'static Noun, usize, bool)> {
    let (noun, next, dot) = named(lang, t, j).filter(|_| unit.is_currency())?;
    let fuller =
        (noun.forms[0].strip_suffix(unit.forms[0])).is_some_and(|lead| lead.ends_with('-'));
    (std::ptr::eq(noun, unit) || fuller).then_some((noun, next, dot))
}

/// [`Latin::scale_links`], or none.
fn scale_links(lang: &Lang) -> &'static [&'static str] {
    lang.latin().map_or(&[][..], |latin| latin.scale_links)
}

/// Whether a space, a word of [`Latin::scale_links`] and a space come at `j` (" de ").
fn link_at(lang: &Lang, t: &[Token], j: usize) -> bool {
    group_space(t.get(j))
        && t.get(j + 1)
            .is_some_and(|token| scale_links(lang).contains(&token.text))
        && is(t.get(j + 2), Kind::Space)
}

/// The unit at `j` that an amount before it counts, by its name or its sign, with or without a word
/// of [`Latin::scale_links`] before it ("euros", "de dólares", "d'euros"): the unit, the index after
/// it and whether its dot ends the sentence. `None` after a line break or a tab, for a part of a
/// compound ("Euro-Anleihen") and for a sign or a code that belongs to the next number ("€5 €6").
fn named(lang: &Lang, t: &[Token], j: usize) -> Option<(&'static Noun, usize, bool)> {
    let links = scale_links(lang);
    let linked = link_at(lang, t, j);
    let j = if linked { j + 2 } else { j };
    let spaced = is(t.get(j), Kind::Space);
    if spaced && !group_space(t.get(j)) {
        return None;
    }
    let elided = t
        .get(j + 1)
        .filter(|_| spaced && !linked)
        .and_then(|token| token.text.split_once(|c| APOSTROPHES.contains(c)))
        .filter(|(link, _)| links.contains(&format!("{link}'").as_str()))
        .and_then(|(_, name)| lang.units.iter().find(|noun| noun.forms.contains(&name)))
        .map(Found::Written);
    let (noun, next, dot) = match elided.or_else(|| noun_at(lang, lang.units, t, j))? {
        Found::Short(noun, next, dot) => {
            let k = next + usize::from(is(t.get(next), Kind::Space));
            if is(t.get(k), Kind::Num) {
                return None;
            }
            (noun, next, dot)
        }
        Found::Written(noun) => (noun, j + usize::from(spaced) + 1, false),
    };
    let compound =
        t.get(next).is_some_and(|token| token.text == "-") && is(t.get(next + 1), Kind::Word);
    (!compound).then_some((noun, next, dot))
}

/// The index after a scale word written out at `j`, after at most one space, in any case: a form
/// of the language's scales or a word of [`Latin::scales_written`] ("millones", "MILLONES",
/// "mil").
fn written_scale(lang: &Lang, t: &[Token], j: usize) -> Option<usize> {
    let k = j + usize::from(is(t.get(j), Kind::Space));
    let word = t.get(k).filter(|token| token.kind == Kind::Word)?;
    let word = word.text.to_lowercase();
    let more = lang.latin().map_or(&[][..], |latin| latin.scales_written);
    (lang.scales().iter())
        .flat_map(|noun| noun.forms)
        .chain(more.iter().copied())
        .any(|form| form.to_lowercase() == word)
        .then_some(k + 1)
}

/// `n` at `i..end` with an ordinal suffix: glued in a Latin language (`1st`), after a hyphen in
/// ru / uk (`5-й`, `1990-х`, `2-х`). A suffix not known, or one its words do not end with, leaves
/// the whole token as written.
fn suffixed(lang: &Lang, t: &[Token], i: usize, end: usize, n: u64) -> Option<(String, usize)> {
    let next = t.get(end)?;
    let Some(numbers) = lang.numbers() else {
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

/// `n` at `i..end` (`len` digits, 0 when grouped) as a year: before a year noun, bare (1100–2099)
/// where the language says a year (English), or in ru / uk after a day and a month name or as the
/// start of a range of years ("с 1990 до 2000 года").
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
                let one = slavic::one(n);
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
    if len != 4 || noun_at(lang, lang.units, t, end).is_some() {
        return None;
    }
    if lang.latin().is_some() {
        return (1100..=2099)
            .contains(&n)
            .then(|| Some((say(lang, Phrase::Year(n))?, end)))
            .flatten();
    }
    let numbers = lang.numbers()?;
    let range_start = opens_range(numbers, &before.to_lowercase())
        && after_word(t, end, numbers.until).is_some_and(|k| {
            t.get(k)
                .is_some_and(|token| token.kind == Kind::Num && token.text.len() == 4)
                && year_noun(lang, t, k + 1, numbers.until).is_some()
        });
    if range_start && (1000..=2999).contains(&n) {
        return Some((say(lang, Phrase::Ordinal(n, Form::Gen))?, end));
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

/// Whether a space and a month name come at `j`.
fn month_after(lang: &Lang, t: &[Token], j: usize) -> bool {
    is(t.get(j), Kind::Space)
        && t.get(j + 1)
            .is_some_and(|token| lang.months.contains(&token.text))
}

/// Whether a space and `word` (lower case or capitalised) come at `j`.
fn followed_by(t: &[Token], j: usize, word: &str) -> bool {
    is(t.get(j), Kind::Space)
        && t.get(j + 1)
            .is_some_and(|token| token.text == word || token.text == capitalised(word))
}

/// The index after a space, `word` and a space at `j` ("до" in "с 9 до 18").
fn after_word(t: &[Token], j: usize, word: &str) -> Option<usize> {
    (followed_by(t, j, word) && is(t.get(j + 2), Kind::Space)).then_some(j + 3)
}

/// Whether a clock hour starts at `j`: a time, or a number up to 24 before one of `nouns`.
fn clock_at(lang: &Lang, t: &[Token], j: usize, nouns: &[&str]) -> bool {
    time_at(lang, t, j)
        || t.get(j).is_some_and(|token| {
            token.kind == Kind::Num && token.text.parse().is_ok_and(|h: u64| h <= 24)
        }) && nouns.iter().any(|&noun| followed_by(t, j + 1, noun))
}

/// Whether a time (`H:MM`) starts at `j`.
fn time_at(lang: &Lang, t: &[Token], j: usize) -> bool {
    is(t.get(j), Kind::Num)
        && t.get(j + 1).is_some_and(|mark| mark.text == ":")
        && matches!(shape(lang, &run(t, j), false), Some(Shape::Time(..)))
}

/// A day of 1–2 digits at `j`: its number and the index after it.
fn day_at(t: &[Token], j: usize) -> Option<(u64, usize)> {
    let token = t
        .get(j)
        .filter(|token| token.kind == Kind::Num && token.text.len() <= 2)?;
    let n = token.text.parse().ok()?;
    date(n, 1, None).map(|_| (n, j + 1))
}

/// A dash at `j` (hyphen, en or em dash, spaces around or not) and a day after it.
fn dash_day(t: &[Token], j: usize) -> Option<(u64, usize)> {
    let k = j + usize::from(is(t.get(j), Kind::Space));
    if !t
        .get(k)
        .is_some_and(|token| ["-", "–", "—"].contains(&token.text))
    {
        return None;
    }
    let k = k + 1;
    day_at(t, k + usize::from(is(t.get(k), Kind::Space)))
}

/// The form of a ru / uk day after `before` (lower case): accusative after `through` or a word of
/// `accusative` ("по десятое мая"), dative after a word of `dative`, else genitive.
fn day_form(numbers: &slavic::Numbers, before: &str) -> Form {
    if before == numbers.through || numbers.accusative.contains(&before) {
        Form::NomN
    } else if numbers.dative.contains(&before) {
        Form::Dat
    } else {
        Form::Gen
    }
}

/// A ru / uk day before a month name, as an ordinal in the form [`day_form`] gives ("восьмого
/// декабря", "по десятое мая"). Also the first day of a range: "5 мая – 10 июня", "5 – 10 мая",
/// and, genitive, before "по" / "до" (after "с" also "на") and a day with its month ("с 5 по 10
/// мая", "с 2 на 3 мая").
fn day(
    lang: &Lang,
    t: &[Token],
    end: usize,
    n: u64,
    len: usize,
    word: &str,
) -> Option<(String, usize)> {
    let numbers = lang.numbers()?;
    if !(1..=2).contains(&len) || date(n, 1, None).is_none() {
        return None;
    }
    let (month, from) = if month_after(lang, t, end) {
        (t[end + 1].text, end + 2)
    } else {
        ("", end)
    };
    if let Some((last, k)) = dash_day(t, from).filter(|&(_, k)| month_after(lang, t, k)) {
        return day_range(lang, word, (n, month), (last, t[k + 1].text))
            .map(|words| (words, k + 2));
    }
    let form = if month.is_empty() {
        let since = numbers.since.contains(&word.to_lowercase().as_str());
        let mut between = vec![numbers.through, numbers.until];
        if since {
            between.push(numbers.accusative[0]);
        }
        let first = between.iter().any(|&between| {
            after_word(t, end, between)
                .and_then(|k| day_at(t, k))
                .is_some_and(|(_, k)| month_after(lang, t, k))
        });
        if !first {
            return None;
        }
        Form::Gen
    } else {
        day_form(numbers, &word.to_lowercase())
    };
    Some((say(lang, Phrase::Ordinal(n, form))?, end))
}

/// Whether a dash between days reads as "с … по …" after `before`: after a word of `since` or a
/// word that is no preposition of the word lists ("отдыхали 5–10 мая", not "на 5–10 мая").
fn ranges_days(lang: &Lang, numbers: &slavic::Numbers, before: &str) -> bool {
    let lists = [
        lang.genitive,
        lang.year_in,
        numbers.at,
        numbers.accusative,
        numbers.dative,
        numbers.other_prepositions,
    ];
    numbers.since.contains(&before)
        || before != numbers.through && !lists.iter().any(|list| list.contains(&before))
}

/// A ru / uk range of days, each with its month or the last one only: "с пятого (мая) по десятое
/// июня", no "с" when `before` already is one. After a preposition that keeps the dash, both days
/// take the form it asks for: "на пятое — десятое мая", "до пятого — десятого мая".
fn day_range(
    lang: &Lang,
    before: &str,
    (first, first_month): (u64, &str),
    (last, last_month): (u64, &str),
) -> Option<String> {
    let numbers = lang.numbers()?;
    let before = before.to_lowercase();
    let ranges = ranges_days(lang, numbers, &before);
    let (first_form, last_form) = if ranges {
        (Form::Gen, Form::NomN)
    } else {
        let form = day_form(numbers, &before);
        (form, form)
    };
    let first = say(lang, Phrase::Ordinal(first, first_form))?;
    let last = say(lang, Phrase::Ordinal(last, last_form))?;
    let first = if first_month.is_empty() {
        first
    } else {
        format!("{first} {first_month}")
    };
    if !ranges {
        return Some(format!("{first} — {last} {last_month}"));
    }
    let since = if numbers.since.contains(&before.as_str()) {
        String::new()
    } else {
        format!("{} ", slavic::since_before(numbers, &first))
    };
    Some(format!(
        "{since}{first} {} {last} {last_month}",
        numbers.through
    ))
}

/// A bare hour as an ordinal where hours are ordinals (uk), before its hour noun: after a word of
/// `at` ("о 9 годині"), or after a genitive word ("до 18 години"; 1 or 21 only as the end of a
/// range, since "до 1 години" may count hours). Also either end of a range of clock hours: "з 9
/// до 18 години", "з 9 до 18:00", "з 9:00 до 18".
fn hour(
    lang: &Lang,
    t: &[Token],
    i: usize,
    end: usize,
    n: u64,
    before: &str,
) -> Option<(String, usize)> {
    let numbers = lang.numbers()?;
    let nouns = numbers.ordinal_hours?;
    let before = before.to_lowercase();
    let (form, noun) = slavic::hour_form(lang, numbers, &before);
    let noun_at = |k: usize| followed_by(t, k, nouns[noun]);
    let clock = match form {
        Form::LocF => noun_at(end),
        Form::GenF => {
            let starts = opens_range(numbers, &before)
                && after_word(t, end, numbers.until)
                    .is_some_and(|k| clock_at(lang, t, k, &[nouns[noun]]));
            let ends = ends_hour_range(numbers, t, i, &before);
            starts || ends == Some(true) || noun_at(end) && (!slavic::one(n) || ends.is_some())
        }
        _ => false,
    };
    (n <= 24 && clock)
        .then(|| Some((say(lang, Phrase::Ordinal(n, form))?, end)))
        .flatten()
}

/// Whether `before` (lower case) opens a range of hours or years: a word of `since` or `from`.
fn opens_range(numbers: &slavic::Numbers, before: &str) -> bool {
    numbers.since.contains(&before) || before == numbers.from
}

/// Whether the number at `i`, after `before` (lower case), ends a range of hours ("з 9 до 1
/// години"): `Some(true)` when the range starts with a time ("з 9:00 до 18").
fn ends_hour_range(numbers: &slavic::Numbers, t: &[Token], i: usize, before: &str) -> Option<bool> {
    let last = i.checked_sub(4)?;
    let time = last >= 2 && t[last - 1].text == ":";
    let first = if time { last - 2 } else { last };
    let range = before == numbers.until
        && is(t.get(i - 3), Kind::Space)
        && t[last].kind == Kind::Num
        && t[first].kind == Kind::Num
        && t[first].text.parse().is_ok_and(|h: u64| h <= 24)
        && opens_range(numbers, &word_before(t, first).to_lowercase());
    range.then_some(time)
}

/// Whether `word` is the accusative of a feminine noun of `nouns` ("минуту", "тысячу"): its
/// nominative with -а / -я turned to -у / -ю.
fn feminine_accusative(nouns: &[Noun], word: &str) -> bool {
    nouns
        .iter()
        .filter(|noun| noun.gender == Gender::F)
        .any(|noun| {
            [("а", "у"), ("я", "ю")]
                .iter()
                .any(|(nominative, accusative)| {
                    noun.forms[0]
                        .strip_suffix(nominative)
                        .is_some_and(|stem| word.strip_suffix(accusative) == Some(stem))
                })
        })
}

/// A range of two years: bare in a Latin-script language whose [`Phrase::YearRange`] is not
/// `None` (English), before a plural year noun in ru / uk ("1941–1945 годах").
fn year_range(
    lang: &Lang,
    t: &[Token],
    end: usize,
    (a, b): (u64, u64),
    before: &str,
) -> Option<(String, usize)> {
    if lang.latin().is_some() {
        let years = 1100..=2099;
        if !years.contains(&a) || !years.contains(&b) || noun_at(lang, lang.units, t, end).is_some()
        {
            return None;
        }
        return Some((say(lang, Phrase::YearRange(a, b))?, end));
    }
    let years = 1000..=2999;
    if !years.contains(&a) || !years.contains(&b) || !is(t.get(end), Kind::Space) {
        return None;
    }
    let word = t.get(end + 1)?.text;
    let (form, next, dot) = match lang.year_ranges.iter().find(|(noun, _)| *noun == word) {
        Some(&(_, form)) => (form, end + 2, false),
        None if word == lang.year_ranges_short => {
            let (next, dot) = dot_after(lang, t, end + 2);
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

/// [`in_words`] with Brazilian Portuguese.
#[cfg(test)]
fn sentence(sentence: &str, language: Language) -> String {
    in_words(sentence, language, Portuguese::Brazil)
}

/// Cases in `language`: each input and its words.
#[cfg(test)]
fn check(language: Language, cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        assert_eq!(sentence(input, language), *expected, "{input}");
    }
}

/// Texts in `language` that stay as written.
#[cfg(test)]
fn as_written(language: Language, texts: &[&str]) {
    for text in texts {
        assert_eq!(sentence(text, language), *text, "{text}");
    }
}
