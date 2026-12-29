//! German words for numbers, units and short forms, as in Germany: a decimal comma, dots between
//! digit groups ("1.250,50"). Only what needs no choice of case or gender is written as words;
//! ordinals with a dot, dates, times, years and a 1 before a word stay as written, since the model
//! reads them itself. One case is sure and said: the days of "vom 5. bis 10. Mai" are dative.

use super::super::split::Joins;
use super::Gender::{F, M, N};
use super::ShortKind::{Lead, Number, Plain};
use super::{
    Found, Kind, Lang, Language, Latin, Noun, Phrase, Run, Said, Shape, Short, Token, Value, Words,
    after_hyphened_word, after_word, date, digits, dot_after, followed_by, is, money, noun,
    noun_at, one_by_one, phone_end, said_once, shape, short, word_before, written,
};

const CENT: Noun = noun(&[], ["Cent"; 4], M);
const PENNY: Noun = noun(&[], ["Penny", "Pence", "Penny", "Pence"], M);
const RAPPEN: Noun = noun(&[], ["Rappen"; 4], M);
const KOPEKE: Noun = noun(&[], ["Kopeke", "Kopeken", "Kopeke", "Kopeken"], F);

static UNITS: [Noun; 24] = [
    noun(&["%"], ["Prozent"; 4], N),
    noun(&["km/h"], ["Kilometer pro Stunde"; 4], M),
    noun(&["km²"], ["Quadratkilometer"; 4], M),
    noun(&["m²", "qm"], ["Quadratmeter"; 4], M),
    noun(&["m³"], ["Kubikmeter"; 4], M),
    noun(&["km"], ["Kilometer"; 4], M),
    noun(&["m"], ["Meter"; 4], M),
    noun(&["cm"], ["Zentimeter"; 4], M),
    noun(&["mm"], ["Millimeter"; 4], M),
    noun(&["kg"], ["Kilogramm"; 4], N),
    noun(&["g"], ["Gramm"; 4], N),
    noun(&["ml"], ["Milliliter"; 4], M),
    noun(&["l"], ["Liter"; 4], M),
    noun(&["°C"], ["Grad Celsius"; 4], N),
    noun(
        &["h", "Std."],
        ["Stunde", "Stunden", "Stunde", "Stunden"],
        F,
    ),
    noun(
        &["min", "Min."],
        ["Minute", "Minuten", "Minute", "Minuten"],
        F,
    ),
    noun(
        &["s", "Sek."],
        ["Sekunde", "Sekunden", "Sekunde", "Sekunden"],
        F,
    ),
    money(&["€", "EUR"], ["Euro"; 4], M, &CENT),
    money(&["$", "USD"], ["Dollar"; 4], M, &CENT),
    money(&["US-Dollar"], ["US-Dollar"; 4], M, &CENT),
    money(&["£", "GBP"], ["Pfund"; 4], N, &PENNY),
    money(&["CHF"], ["Franken"; 4], M, &RAPPEN),
    money(&["₽", "RUB"], ["Rubel"; 4], M, &KOPEKE),
    money(&["₴", "UAH"], ["Hrywnja"; 4], F, &KOPEKE),
];

static SCALES: [Noun; 3] = [
    noun(&["Tsd."], ["Tausend"; 4], N),
    noun(
        &["Mio."],
        ["Million", "Millionen", "Million", "Millionen"],
        F,
    ),
    noun(
        &["Mrd."],
        ["Milliarde", "Milliarden", "Milliarde", "Milliarden"],
        F,
    ),
];

/// German short forms and their words. Weekday short forms are not here and stay as written
/// ("Fr." is also "Frau").
static SHORTS: [Short; 24] = [
    short("z. B.", "zum Beispiel", Lead),
    short("d. h.", "das heißt", Lead),
    short("u. a.", "unter anderem", Lead),
    short("v. a.", "vor allem", Lead),
    short("z. T.", "zum Teil", Lead),
    short("usw.", "und so weiter", Plain),
    short("etc.", "et cetera", Plain),
    short("bzw.", "beziehungsweise", Lead),
    short("ca.", "circa", Lead),
    short("Dr.", "Doktor", Lead),
    short("Prof.", "Professor", Lead),
    short("Hr.", "Herr", Lead),
    short("Str.", "Straße", Lead),
    short("Tel.", "Telefon", Lead),
    short("inkl.", "inklusive", Lead),
    short("zzgl.", "zuzüglich", Lead),
    short("evtl.", "eventuell", Lead),
    short("ggf.", "gegebenenfalls", Lead),
    short("Nr.", "Nummer", Number),
    short("Mio.", "Millionen", Lead),
    short("Mrd.", "Milliarden", Lead),
    short("Tsd.", "Tausend", Lead),
    short("Jh.", "Jahrhundert", Lead),
    short("MwSt.", "Mehrwertsteuer", Lead),
];

/// The end of a street's name written short ("Goethestr.").
const STREET: &str = "str";

/// Where a German sentence goes on after a dot: after the dotted pieces of the short forms, the
/// scales and the time units above (but not after "usw.", "etc.", "km/h."), after the weekdays
/// Mo–Sa, after a word ending in "str", and after an ordinal ("am 8. Dezember"); never before one
/// of `starts`.
pub(super) static JOINS: Joins = Joins {
    shorts: &[
        "z", "d", "u", "v", "a", "h", "bzw", "ca", "dr", "prof", "hr", "str", "tel", "inkl",
        "zzgl", "evtl", "ggf", "nr", "mio", "mrd", "tsd", "jh", "mwst", "min", "std", "sek", "mo",
        "di", "mi", "do", "fr", "sa",
    ],
    closers: &["usw", "etc", "km/h"],
    endings: &[STREET],
    starts: &[
        "Der",
        "Die",
        "Das",
        "Den",
        "Dem",
        "Des",
        "Ein",
        "Eine",
        "Einen",
        "Einem",
        "Einer",
        "Kein",
        "Keine",
        "Mein",
        "Meine",
        "Sein",
        "Seine",
        "Unser",
        "Unsere",
        "Dies",
        "Diese",
        "Dieser",
        "Dieses",
        "Ich",
        "Du",
        "Er",
        "Es",
        "Wir",
        "Man",
        "Im",
        "In",
        "Am",
        "An",
        "Auf",
        "Aus",
        "Bei",
        "Mit",
        "Nach",
        "Von",
        "Vom",
        "Zum",
        "Zur",
        "Für",
        "Um",
        "Und",
        "Aber",
        "Oder",
        "Doch",
        "Denn",
        "Dann",
        "Danach",
        "Auch",
        "Noch",
        "So",
        "Nun",
        "Jetzt",
        "Hier",
        "Dort",
        "Da",
        "Wenn",
        "Als",
        "Weil",
        "Wie",
        "Was",
        "Wo",
        "Wer",
        "Warum",
        "Heute",
        "Leider",
        "Deshalb",
        "Trotzdem",
        "Außerdem",
        "Zudem",
        "Damit",
        "Viele",
        "Alle",
        "Einige",
        "Manche",
        "Beide",
        "Jeder",
        "Jede",
        "Jedes",
        "Niemand",
        "Jemand",
        "Nichts",
        "Gestern",
        "Bald",
        "Dabei",
        "Dazu",
        "Daher",
        "Darum",
        "Also",
        "Sonst",
        "Jedoch",
        "Allerdings",
        "Zuerst",
        "Später",
        "Seit",
        "Ab",
        "Vor",
        "Bis",
        "Ob",
        "Dass",
        "Obwohl",
        "Wann",
        "Welche",
        "Welcher",
        "Vielleicht",
        "Natürlich",
        "Nein",
    ],
    ordinal_dot: true,
};

const MONTHS: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

pub(super) static LANG: Lang = Lang {
    units: &UNITS,
    shorts: &SHORTS,
    genitive: &[],
    months: MONTHS,
    years: &[],
    year_short: "",
    year_in: &[],
    year_few: "",
    year_ranges: &[],
    year_ranges_short: "",
    suffixes: &[],
    words: Words::Latin(&LATIN),
};

static LATIN: Latin = Latin {
    say,
    decimal_comma: true,
    capital_nouns: true,
    rivals: &[Language::En],
    scales: &SCALES,
    scales_written: &[],
    scale_links: &[],
    homonyms: &[],
    token,
    number: rules,
};

const ONES: [&str; 20] = [
    "null",
    "eins",
    "zwei",
    "drei",
    "vier",
    "fünf",
    "sechs",
    "sieben",
    "acht",
    "neun",
    "zehn",
    "elf",
    "zwölf",
    "dreizehn",
    "vierzehn",
    "fünfzehn",
    "sechzehn",
    "siebzehn",
    "achtzehn",
    "neunzehn",
];
const TENS: [&str; 10] = [
    "", "", "zwanzig", "dreißig", "vierzig", "fünfzig", "sechzig", "siebzig", "achtzig", "neunzig",
];
/// Ordinal stems of 1–19, before an ending ("acht" + "en"); from 20 on, a cardinal + "st".
const ORDINALS: [&str; 20] = [
    "",
    "erst",
    "zweit",
    "dritt",
    "viert",
    "fünft",
    "sechst",
    "siebt",
    "acht",
    "neunt",
    "zehnt",
    "elft",
    "zwölft",
    "dreizehnt",
    "vierzehnt",
    "fünfzehnt",
    "sechzehnt",
    "siebzehnt",
    "achtzehnt",
    "neunzehnt",
];

/// A digit 1–9 at the front of a compound: "ein" for 1 ("einundzwanzig", "einhundert").
fn front(digit: usize) -> &'static str {
    if digit == 1 { "ein" } else { ONES[digit] }
}

/// 1–999 as one word. `lead`: nothing comes before it, so a 1 before "hundert" is dropped
/// ("hundert", "tausendeinhundert"); `before_scale`: a 1 at the end is "ein" ("hunderteintausend").
fn below_thousand(n: u64, lead: bool, before_scale: bool) -> String {
    let (h, r) = ((n / 100) as usize, (n % 100) as usize);
    let mut word = String::new();
    if h > 0 {
        if h > 1 || !lead {
            word.push_str(front(h));
        }
        word.push_str("hundert");
    }
    match r {
        0 => {}
        1 if before_scale => word.push_str("ein"),
        1..=19 => word.push_str(ONES[r]),
        _ => {
            if r % 10 > 0 {
                word.push_str(front(r % 10));
                word.push_str("und");
            }
            word.push_str(TENS[r / 10]);
        }
    }
    word
}

/// `n` (at most 999 999 999 999): below a million one word, "eine Million" and "Milliarden" apart.
fn cardinal(n: u64) -> String {
    if n == 0 {
        return ONES[0].to_owned();
    }
    let mut words = Vec::new();
    for (size, one, many) in [
        (1_000_000_000, "eine Milliarde", "Milliarden"),
        (1_000_000, "eine Million", "Millionen"),
    ] {
        match n / size % 1000 {
            0 => {}
            1 => words.push(one.to_owned()),
            k => words.push(format!(
                "{} {many}",
                below_thousand(k, words.is_empty(), true)
            )),
        }
    }
    let low = n % 1_000_000;
    if low > 0 {
        let lead = words.is_empty();
        let (thousands, rest) = (low / 1000, low % 1000);
        let mut word = String::new();
        if thousands > 0 {
            if thousands > 1 || !lead {
                word.push_str(&below_thousand(thousands, lead, true));
            }
            word.push_str("tausend");
        }
        if rest > 0 {
            word.push_str(&below_thousand(rest, lead && thousands == 0, false));
        }
        words.push(word);
    }
    words.join(" ")
}

/// A day 1–31 in the dative: "fünften", "einunddreißigsten".
fn dative_day(n: u64) -> String {
    match ORDINALS.get(n as usize) {
        Some(stem) => format!("{stem}en"),
        None => format!("{}sten", cardinal(n)),
    }
}

/// A day 1–31 at `j` with its dot after it ("8."): the day and the index of the dot.
fn dotted_day(t: &[Token], j: usize) -> Option<(u64, usize)> {
    let token = t
        .get(j)
        .filter(|token| token.kind == Kind::Num && token.text.len() <= 2)?;
    let n = token.text.parse().ok()?;
    let dot = t.get(j + 1).is_some_and(|token| token.text == ".");
    (dot && date(n, 1, None).is_some()).then_some((n, j + 1))
}

/// The month a word at `j`, after a space, names: 1–12.
fn month_at(t: &[Token], j: usize) -> Option<u64> {
    if !is(t.get(j), Kind::Space) {
        return None;
    }
    let word = t.get(j + 1)?.text;
    let k = MONTHS.iter().position(|name| *name == word)?;
    Some(k as u64 + 1)
}

/// "vom 5. bis 10. Mai", "vom 5. bis zum 10. Mai", "vom 5.–10. Mai" at the first day `i`: both
/// days are dative ("vom fünften bis zehnten"). The words, and the index after the last dot.
fn day_range(t: &[Token], i: usize) -> Option<Said> {
    if !word_before(t, i).eq_ignore_ascii_case("vom") {
        return None;
    }
    let (first, dot) = dotted_day(t, i)?;
    let space = |k: usize| k + usize::from(is(t.get(k), Kind::Space));
    let (joiner, k) = match t.get(space(dot + 1))?.text {
        "-" | "–" => ("bis", space(space(dot + 1) + 1)),
        "bis" => {
            let k = after_word(t, dot + 1, "bis")?;
            match after_word(t, k - 1, "zum") {
                Some(k) => ("bis zum", k),
                None => ("bis", k),
            }
        }
        _ => return None,
    };
    let (last, last_dot) = dotted_day(t, k)?;
    let month = month_at(t, last_dot + 1)?;
    date(first, month, None)?;
    date(last, month, None)?;
    let words = format!("{} {joiner} {}", dative_day(first), dative_day(last));
    Some((words, last_dot + 1))
}

/// The digits of a phone number at `i`, one by one, a comma between groups, its brackets kept: an
/// area code of 3–6 digits with a leading zero, more groups after it, 6 digits or more, no "Uhr"
/// after ("030 1234567", "(030) 123 456"). Groups after a first one of 2 digits or more with a
/// leading zero that miss one of these stay as written ("0800 1").
fn phone(t: &[Token], i: usize) -> Option<Said> {
    let first = t[i].text;
    let end = phone_end(t, i);
    if first.len() < 2 || !first.starts_with('0') || end == i + 1 {
        return None;
    }
    let count: usize = t[i..end].iter().map(|token| digits(token).len()).sum();
    if !(3..=6).contains(&first.len()) || count < 6 || followed_by(t, end, "Uhr") {
        return Some(written(t, i, end));
    }
    let mut words = String::new();
    let mut open = "";
    for token in &t[i..end] {
        match token.text {
            ")" => words.push(')'),
            "(" => open = "(",
            _ if token.kind == Kind::Num => {
                if !words.is_empty() {
                    words.push_str(", ");
                }
                words.push_str(open);
                words.push_str(&one_by_one(token.text, &ONES));
                open = "";
            }
            _ => {}
        }
    }
    Some((words, end))
}

/// The index after ",-", ",–" or ",—" at `j` (an amount with no cents, "100,– €"), else `j`.
fn no_cents(t: &[Token], j: usize) -> usize {
    let comma = t.get(j).is_some_and(|token| token.text == ",");
    let dash = t
        .get(j + 1)
        .is_some_and(|token| ["-", "–", "—"].contains(&token.text));
    if comma && dash { j + 2 } else { j }
}

/// `run`, a whole number, and the currency at `j` in words ("hundert Euro").
fn whole_amount(lang: &Lang, t: &[Token], run: &Run, j: usize) -> Option<Said> {
    let Some(Found::Short(unit, next, dot)) = noun_at(lang, &UNITS, t, j) else {
        return None;
    };
    let Some(Shape::Amount(value @ Value::Int(_))) = shape(lang, run, true) else {
        return None;
    };
    unit.cents?;
    let (unit, next, dot) = said_once(lang, t, &value, None, (unit, next, dot));
    amount(lang, value, unit, None, (next, dot))
}

/// `value` of currency `unit`, with an optional `scale`, in words, then a dot when `dot` (the
/// scale's or unit's dot ends the sentence); `next` is the token where the words stop.
fn amount(
    lang: &Lang,
    value: Value,
    unit: &'static Noun,
    scale: Option<&'static Noun>,
    (next, dot): (usize, bool),
) -> Option<Said> {
    let phrase = Phrase::Amount {
        value,
        case: super::Case::Nom,
        gender: unit.gender,
        scale,
        unit: Some(unit),
    };
    let dot = if dot { "." } else { "" };
    Some((format!("{}{dot}", say(lang, phrase)?), next))
}

/// The German rules at a number at `i`, before the shared ones. In words: a phone number, a day
/// range after "vom", a range 1–N before a word ("ein bis zwei Tage"), a whole amount with no
/// cents before a currency ("100,– €"); in a range of two years ("1990 bis 1995", "1990 bis 95")
/// only the dash becomes "bis", the years stay as written. As written: a number after a hyphen glued to a letter
/// ("a-5"), a 1 before a hyphen and a word ("1-Zimmer"), a dash range whose first number is not the
/// smaller ("2-1"), and what needs a case, a gender or a year's reading.
fn rules(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    let end = run.end;
    if let Some(said) = phone(t, i).or_else(|| day_range(t, i)) {
        return Some(said);
    }
    if after_hyphened_word(t, i) {
        return Some(written(t, i, end));
    }
    let after = no_cents(t, end);
    if after > end {
        return Some(whole_amount(lang, t, run, after).unwrap_or_else(|| written(t, i, after)));
    }
    let uhr = |j: usize| followed_by(t, j, "Uhr");
    let time = uhr(end)
        || after_word(t, end, "bis")
            .is_some_and(|k| is(t.get(k), Kind::Num) && uhr(super::run(t, k).end));
    let word_after = is(t.get(end), Kind::Space) && is(t.get(end + 1), Kind::Word);
    let counted = noun_at(lang, &UNITS, t, end).or_else(|| noun_at(lang, &SCALES, t, end));
    let short = matches!(counted, Some(Found::Short(..)));
    let years = 1100..=2099;
    let year =
        |part: &Token| part.text.len() == 4 && part.text.parse().is_ok_and(|n| years.contains(&n));
    let keep = match shape(lang, run, false) {
        _ if time => true,
        Some(Shape::Date(..) | Shape::Time(..)) => true,
        Some(Shape::Amount(Value::Int(n))) if run.parts.len() == 1 => {
            let digits = run.parts[0].text.len();
            let dot = t.get(end).is_some_and(|token| token.text == ".");
            let hyphen_word =
                t.get(end).is_some_and(|token| token.text == "-") && is(t.get(end + 1), Kind::Word);
            digits <= 3 && dot
                || n == 1 && (word_after && !short || hyphen_word)
                || year(&run.parts[0]) && counted.is_none()
        }
        Some(Shape::Amount(Value::Range(a, b)))
            if year(&run.parts[0])
                && counted.is_none()
                && (a < b || run.parts[1].text.len() < 4) =>
        {
            let words = format!("{} bis {}", run.parts[0].text, run.parts[1].text);
            return Some((words, end));
        }
        Some(Shape::Amount(Value::Range(a, b))) if a >= b => true,
        Some(Shape::Amount(Value::Range(1, last))) if word_after && !short => {
            return Some((format!("ein bis {}", cardinal(last)), end));
        }
        _ => false,
    };
    keep.then(|| written(t, i, end))
}

/// Before the shared rules at any token: a currency sign or code before an amount ("€ 25",
/// "CHF 25,50"), a minus glued to a number ("-5 °C"), a street ("Goethestr.").
fn token(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    sign_first(lang, t, i)
        .or_else(|| super::minus(lang, t, i, "minus", true))
        .or_else(|| street(lang, t, i))
}

/// A currency sign or code, a space and an amount ("€ 25", "€ 100,–"): the amount in words; as
/// written whole before a scale word written out ("€ 21 Millionen"), and up to the end of the
/// number when the sign is glued to a letter before it ("US$ 5": another currency).
///
/// Decision record: `docs/adr/0127-currency-named-twice.md`.
fn sign_first(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    let unit = UNITS
        .iter()
        .find(|noun| noun.cents.is_some() && noun.short.contains(&t[i].text))?;
    let code = t[i].kind == Kind::Word;
    let at = i + 1 + usize::from(is(t.get(i + 1), Kind::Space));
    if at == i + 1 && !code || !is(t.get(at), Kind::Num) {
        return None;
    }
    let run = super::run(t, at);
    if !code && i > 0 && t[i - 1].kind == Kind::Word {
        return Some(written(t, i, run.end));
    }
    let Some(Shape::Amount(value @ (Value::Int(_) | Value::Decimal(..)))) = shape(lang, &run, true)
    else {
        return None;
    };
    let end = match value {
        Value::Int(_) => no_cents(t, run.end),
        _ => run.end,
    };
    if is(t.get(end), Kind::Word) {
        return None;
    }
    if let Some(after) = super::written_scale(lang, t, end) {
        return Some(written(t, i, after));
    }
    let (scale, next, dot) = match noun_at(lang, &SCALES, t, end) {
        Some(Found::Short(scale, next, dot)) => (Some(scale), next, dot),
        _ => (None, end, false),
    };
    let (unit, next, dot) = said_once(lang, t, &value, scale, (unit, next, dot));
    amount(lang, value, unit, scale, (next, dot))
}

/// A word ending in "str." ("Goethestr.") with "straße" for it.
fn street(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    let stem = t[i]
        .text
        .strip_suffix(STREET)
        .filter(|stem| !stem.is_empty())?;
    if t[i].kind != Kind::Word || !t.get(i + 1).is_some_and(|token| token.text == ".") {
        return None;
    }
    let (next, dot) = dot_after(lang, t, i + 1);
    Some((format!("{stem}straße{}", if dot { "." } else { "" }), next))
}

/// Amounts only: dates, times, ordinals and years stay as written ([`rules`]). A 1 counted by a
/// unit or a scale stays a digit ("1 Euro"): its article would need the case.
fn say(_: &Lang, phrase: Phrase) -> Option<String> {
    let Phrase::Amount {
        value, scale, unit, ..
    } = phrase
    else {
        return None;
    };
    let counted_by = scale.or(unit).is_some();
    let first = |n: u64| {
        if n == 1 && counted_by {
            "1".to_owned()
        } else {
            cardinal(n)
        }
    };
    let (words, single) = match value {
        Value::Int(n) => (first(n), n == 1),
        Value::Range(a, b) => {
            let a = if a == 1 && counted_by {
                front(1).to_owned()
            } else {
                cardinal(a)
            };
            (format!("{a} bis {}", cardinal(b)), false)
        }
        Value::Decimal(whole, digits)
            if digits.len() <= 2
                && scale.is_none()
                && let Some(unit) = unit
                && let Some(cents) = unit.cents =>
        {
            let whole_words = format!("{} {}", first(whole), unit.counted(whole == 1));
            return super::with_cents(
                whole,
                &digits,
                whole_words,
                |part| Some(format!("{} {}", first(part), cents.counted(part == 1))),
                |part| Some(cardinal(part)),
            );
        }
        Value::Decimal(whole, digits) => (
            format!("{} Komma {}", cardinal(whole), one_by_one(&digits, &ONES)),
            false,
        ),
    };
    let mut words = words;
    if let Some(scale) = scale {
        words = format!("{words} {}", scale.counted(single));
    }
    if let Some(unit) = unit {
        words = format!("{words} {}", unit.counted(single && scale.is_none()));
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::super::{as_written, check, sentence};
    use crate::prepare::Language;

    #[test]
    fn cardinals() {
        check(
            Language::De,
            &[
                ("0", "null"),
                ("1", "eins"),
                ("11", "elf"),
                ("16", "sechzehn"),
                ("17", "siebzehn"),
                ("20", "zwanzig"),
                ("21", "einundzwanzig"),
                ("30", "dreißig"),
                ("99", "neunundneunzig"),
                ("100", "hundert"),
                ("101", "hunderteins"),
                ("111", "hundertelf"),
                ("350", "dreihundertfünfzig"),
                ("1000", "tausend"),
                ("1.000", "tausend"),
                ("1001", "tausendeins"),
                ("1.100", "tausendeinhundert"),
                ("1.250", "tausendzweihundertfünfzig"),
                ("12 500", "zwölftausendfünfhundert"),
                ("21.000", "einundzwanzigtausend"),
                ("101.000", "hunderteintausend"),
                ("1 000 000", "eine Million"),
                ("1.000.001", "eine Million eins"),
                ("1.001.000", "eine Million eintausend"),
                ("3 400 000", "drei Millionen vierhunderttausend"),
                ("1.000.000.000", "eine Milliarde"),
                (
                    "999.999.999.999",
                    "neunhundertneunundneunzig Milliarden neunhundertneunundneunzig Millionen \
                     neunhundertneunundneunzigtausendneunhundertneunundneunzig",
                ),
                ("1.000.000.000.000", "1.000.000.000.000"),
                ("1000000000000", "1000000000000"),
                ("Seite 1", "Seite eins"),
                ("Es kamen 42 Leute", "Es kamen zweiundvierzig Leute"),
            ],
        );
    }

    #[test]
    fn decimals_percent_units() {
        check(
            Language::De,
            &[
                ("3,5", "drei Komma fünf"),
                ("0,05", "null Komma null fünf"),
                ("3,5 Liter", "drei Komma fünf Liter"),
                ("1,5 l", "eins Komma fünf Liter"),
                ("1.250,5", "tausendzweihundertfünfzig Komma fünf"),
                ("15 %", "fünfzehn Prozent"),
                ("5%", "fünf Prozent"),
                ("12,5 %", "zwölf Komma fünf Prozent"),
                ("5 km", "fünf Kilometer"),
                ("5 kg", "fünf Kilogramm"),
                ("250 ml", "zweihundertfünfzig Milliliter"),
                ("50 km/h", "fünfzig Kilometer pro Stunde"),
                ("20 m²", "zwanzig Quadratmeter"),
                ("60 l/m²", "sechzig Liter/m²"),
                ("357 km²", "dreihundertsiebenundfünfzig Quadratkilometer"),
                ("3 m³", "drei Kubikmeter"),
                ("20 °C", "zwanzig Grad Celsius"),
                ("-5 °C", "minus fünf Grad Celsius"),
                ("bei −5°C", "bei minus fünf Grad Celsius"),
                ("(-3,5 °C)", "(minus drei Komma fünf Grad Celsius)"),
                ("10 Min. Fußweg", "zehn Minuten Fußweg"),
                ("Es dauert 10 Min.", "Es dauert zehn Minuten."),
                ("10 Min Fußweg", "zehn Minuten Fußweg"),
                ("5 Mio Euro", "fünf Millionen Euro"),
                ("2 Std. Arbeit", "zwei Stunden Arbeit"),
                ("30 Sek.", "dreißig Sekunden."),
                ("3 Mio.", "drei Millionen."),
                ("2,5 Mio. Euro", "zwei Komma fünf Millionen Euro"),
                ("80 Mrd. Euro", "achtzig Milliarden Euro"),
                ("5 Tsd. Euro", "fünf Tausend Euro"),
                ("in Mio. Euro", "in Millionen Euro"),
                ("6–10 Jahre", "sechs bis zehn Jahre"),
                ("10-15", "zehn bis fünfzehn"),
                ("3 bis 5 Tage", "drei bis fünf Tage"),
                ("5-10", "fünf bis zehn"),
            ],
        );
    }

    #[test]
    fn a_sign_leaves_the_dot_after_it() {
        check(
            Language::De,
            &[
                (
                    "Die Temperaturen steigen auf bis zu 25 °C. Am Abend ziehen Wolken auf.",
                    "Die Temperaturen steigen auf bis zu fünfundzwanzig Grad Celsius. Am Abend ziehen Wolken auf.",
                ),
                (
                    "Heute 18 °C. Morgen 21 °C. Übermorgen 19 °C.",
                    "Heute achtzehn Grad Celsius. Morgen einundzwanzig Grad Celsius. Übermorgen neunzehn Grad Celsius.",
                ),
                (
                    "Für den Teig brauchst du 500 g. Zucker und Butter kommen später dazu.",
                    "Für den Teig brauchst du fünfhundert Gramm. Zucker und Butter kommen später dazu.",
                ),
                ("Wir brauchen 5 kg.", "Wir brauchen fünf Kilogramm."),
                ("5 kg Mehl", "fünf Kilogramm Mehl"),
                (
                    "Es sind 5 km. Dann links.",
                    "Es sind fünf Kilometer. Dann links.",
                ),
                ("Es sind 10 Min. Fußweg.", "Es sind zehn Minuten Fußweg."),
            ],
        );
    }

    #[test]
    fn money() {
        check(
            Language::De,
            &[
                ("5 €", "fünf Euro"),
                ("25 EUR", "fünfundzwanzig Euro"),
                ("€ 25", "fünfundzwanzig Euro"),
                ("$20", "zwanzig Dollar"),
                ("EUR 25", "fünfundzwanzig Euro"),
                ("12,50 €", "zwölf Euro fünfzig"),
                ("25,00 €", "fünfundzwanzig Euro"),
                ("2,5 €", "zwei Euro fünfzig"),
                ("0,50 €", "fünfzig Cent"),
                ("1.250,50 €", "tausendzweihundertfünfzig Euro fünfzig"),
                (
                    "€ 2,5 Mio. jährlich",
                    "zwei Komma fünf Millionen Euro jährlich",
                ),
                ("5 Mio. €", "fünf Millionen Euro"),
                ("0,50 £", "fünfzig Pence"),
                ("CHF 25", "fünfundzwanzig Franken"),
                ("0,20 CHF", "zwanzig Rappen"),
                ("EUR25", "fünfundzwanzig Euro"),
                ("100,– €", "hundert Euro"),
                ("Preis 100,- € pro Monat", "Preis hundert Euro pro Monat"),
                ("€ 100,–", "hundert Euro"),
                ("1,– €", "1 Euro"),
                ("100,–", "100,–"),
                ("100,– Liter", "100,– Liter"),
                ("Preis 100,— €", "Preis hundert Euro"),
                ("€ 100,—", "hundert Euro"),
                ("€1,5 Millionen", "€1,5 Millionen"),
                ("€21 Millionen", "€21 Millionen"),
                ("€ 21 Millionen", "€ 21 Millionen"),
                ("€ 21 MILLIONEN", "€ 21 MILLIONEN"),
                ("CHF 2 Milliarden", "CHF 2 Milliarden"),
                ("€21 Millionen Euro", "€21 Millionen Euro"),
                ("€2 Milliarden jährlich", "€2 Milliarden jährlich"),
                (
                    "$2 Milliarden in Dollar-Anleihen",
                    "$2 Milliarden in Dollar-Anleihen",
                ),
                ("US$5 Millionen", "US$5 Millionen"),
                ("US$ 5 kostet es.", "US$ 5 kostet es."),
                ("€5 Mio.", "fünf Millionen Euro."),
                ("€21 Mio. Euro", "einundzwanzig Millionen Euro"),
                (
                    "Preis: 5 €\n2 Millionen Besucher kamen.",
                    "Preis: fünf Euro\nzwei Millionen Besucher kamen.",
                ),
                (
                    "Kosten 5€ 3 Millionen Nutzer.",
                    "Kosten fünf Euro drei Millionen Nutzer.",
                ),
                (
                    "Er zahlte 50 € 2 Millionen Mal",
                    "Er zahlte fünfzig Euro zwei Millionen Mal",
                ),
                ("5 € 2 Millionen", "fünf Euro zwei Millionen"),
                ("1/2 € 3 Millionen", "1/2 € 3 Millionen"),
                ("€ 5 € 2 Millionen", "fünf Euro € 2 Millionen"),
            ],
        );
    }

    /// A currency named again after an amount that starts with its sign or code is said once.
    #[test]
    fn a_currency_named_again_is_said_once() {
        check(
            Language::De,
            &[
                (
                    "Es kostet €21 Mio. Euro im Jahr.",
                    "Es kostet einundzwanzig Millionen Euro im Jahr.",
                ),
                ("€ 21 Mio. Euro", "einundzwanzig Millionen Euro"),
                ("€ 21 Mio Euro", "einundzwanzig Millionen Euro"),
                ("EUR 21 Mio. Euro", "einundzwanzig Millionen Euro"),
                ("€21 Mio.\u{A0}EUR", "einundzwanzig Millionen Euro"),
                ("€5 Euro", "fünf Euro"),
                ("5 € Euro", "fünf Euro"),
                ("5 Mio. € Euro.", "fünf Millionen Euro."),
                ("100,– € Euro", "hundert Euro"),
                ("5 $ US-Dollar", "fünf US-Dollar"),
                ("5 € Dollar", "fünf Euro Dollar"),
                ("5 € Euro-Anleihen", "fünf Euro Euro-Anleihen"),
                (
                    "Es kostet 21 Mio. € Euro im Jahr.",
                    "Es kostet einundzwanzig Millionen Euro im Jahr.",
                ),
                ("€ 5 Euro", "fünf Euro"),
                ("€1 Euro", "1 Euro"),
                ("€5,50 Euro", "fünf Euro fünfzig"),
                ("$5 USD.", "fünf Dollar."),
                ("$5 US-Dollar", "fünf US-Dollar"),
                ("$5 Mio. US-Dollar.", "fünf Millionen US-Dollar."),
                ("$ 5 Mio. US-Dollar", "fünf Millionen US-Dollar"),
                ("USD 5 Mio. US-Dollar", "fünf Millionen US-Dollar"),
                ("$5,50 US-Dollar", "fünf US-Dollar fünfzig"),
                ("€5 US-Dollar", "fünf Euro US-Dollar"),
                ("$5 US-Dollar-Anleihen", "fünf Dollar US-Dollar-Anleihen"),
                ("5 Mio. US-Dollar", "fünf Millionen US-Dollar"),
                ("5 US-Dollar", "fünf US-Dollar"),
                ("5,50 US-Dollar", "fünf US-Dollar fünfzig"),
                ("€5 Mio. Dollar", "fünf Millionen Euro Dollar"),
                ("€5 Mio. Euro-Anleihen", "fünf Millionen Euro Euro-Anleihen"),
                ("€5\nEuro sind viel.", "fünf Euro\nEuro sind viel."),
                ("€5 €6", "fünf Euro sechs Euro"),
                ("EUR 5 EUR 6", "fünf Euro sechs Euro"),
                ("5 Mio. Euro", "fünf Millionen Euro"),
            ],
        );
    }

    /// A sign glued to a letter is another currency: as written, glued to the number or not.
    #[test]
    fn a_sign_after_a_letter_stays() {
        as_written(
            Language::De,
            &[
                "US$5",
                "US$ 5",
                "US$ 5,50",
                "US$ 1.250",
                "A$ 5 Millionen",
                "US$ 5-10",
                "US$\u{A0}5",
            ],
        );
        check(
            Language::De,
            &[
                ("US$ 5 Mio.", "US$ 5 Millionen."),
                ("(US) $ 5", "(US) fünf Dollar"),
                ("Nur $ 5", "Nur fünf Dollar"),
                ("Nur CHF 5", "Nur fünf Franken"),
            ],
        );
    }

    #[test]
    fn one_counted_stays_a_digit() {
        check(
            Language::De,
            &[
                ("1 Euro", "1 Euro"),
                ("1 Hund", "1 Hund"),
                ("für 1 Person", "für 1 Person"),
                ("1 kleiner Hund", "1 kleiner Hund"),
                ("1 oder 2", "1 oder zwei"),
                ("1 €", "1 Euro"),
                ("1 km", "1 Kilometer"),
                ("1 Mio. Euro", "1 Million Euro"),
                ("€1 Million", "€1 Million"),
                ("1,01 €", "1 Euro eins"),
                ("1,50 €", "1 Euro fünfzig"),
                ("0,01 €", "1 Cent"),
                ("21 Euro", "einundzwanzig Euro"),
                ("1–2 Tage", "ein bis zwei Tage"),
                ("in 1–2 Wochen", "in ein bis zwei Wochen"),
                ("1–2 Min.", "ein bis zwei Minuten."),
                ("1–2", "eins bis zwei"),
            ],
        );
    }

    #[test]
    fn day_ranges_after_vom() {
        check(
            Language::De,
            &[
                ("vom 5. bis 10. Mai", "vom fünften bis zehnten Mai"),
                ("vom 5. bis zum 10. Mai", "vom fünften bis zum zehnten Mai"),
                ("Vom 1.–3. März", "Vom ersten bis dritten März"),
                ("vom 5.-10. Mai", "vom fünften bis zehnten Mai"),
                ("vom 5. – 10. Juni", "vom fünften bis zehnten Juni"),
                (
                    "vom 20. bis 31. Dezember 2026",
                    "vom zwanzigsten bis einunddreißigsten Dezember 2026",
                ),
                (
                    "vom 19. bis 21. Juli",
                    "vom neunzehnten bis einundzwanzigsten Juli",
                ),
                ("vom 5. bis 31. April", "vom 5. bis 31. April"),
                ("von 5. bis 10. Mai", "von 5. bis 10. Mai"),
                ("vom 5. bis 10.", "vom 5. bis 10."),
                ("vom 5. bis 10. Platz", "vom 5. bis 10. Platz"),
            ],
        );
    }

    #[test]
    fn short_forms() {
        check(
            Language::De,
            &[
                ("z. B. Äpfel", "zum Beispiel Äpfel"),
                ("z.B. Äpfel", "zum Beispiel Äpfel"),
                ("Z. B. hier", "Zum Beispiel hier"),
                ("d. h. morgen", "das heißt morgen"),
                ("u. a. hier", "unter anderem hier"),
                ("Äpfel, Birnen usw.", "Äpfel, Birnen und so weiter."),
                ("Äpfel usw. und Birnen", "Äpfel und so weiter und Birnen"),
                ("bzw. Birnen", "beziehungsweise Birnen"),
                ("ca. 5 km", "circa fünf Kilometer"),
                ("Dr. Müller", "Doktor Müller"),
                ("Berliner Str. 12", "Berliner Straße zwölf"),
                ("Goethestr. 12", "Goethestraße zwölf"),
                ("in der Hauptstr.", "in der Hauptstraße."),
                ("inkl. MwSt.", "inklusive Mehrwertsteuer."),
                (
                    "Alle Preise verstehen sich inkl. MwSt.",
                    "Alle Preise verstehen sich inklusive Mehrwertsteuer.",
                ),
                ("aus dem 19. Jh.", "aus dem 19. Jahrhundert."),
                (
                    "inkl. MwSt. und Versand",
                    "inklusive Mehrwertsteuer und Versand",
                ),
                ("(inkl. MwSt.)", "(inklusive Mehrwertsteuer)"),
                ("Nr. 5", "Nummer fünf"),
                ("Nr. Eins", "Nr. Eins"),
                ("am Fr. Abend", "am Fr. Abend"),
                ("Mo.–Fr. geöffnet", "Mo.–Fr. geöffnet"),
                ("Fr. Müller", "Fr. Müller"),
            ],
        );
    }

    #[test]
    fn phones() {
        check(
            Language::De,
            &[
                (
                    "Tel. 030 1234567",
                    "Telefon null drei null, eins zwei drei vier fünf sechs sieben",
                ),
                (
                    "0151-123 45",
                    "null eins fünf eins, eins zwei drei, vier fünf",
                ),
                (
                    "Rufen Sie uns bitte unter der Nummer (030) 123 456 an, wir sind für Sie da.",
                    "Rufen Sie uns bitte unter der Nummer (null drei null), eins zwei drei, vier \
                     fünf sechs an, wir sind für Sie da.",
                ),
                (
                    "0151-123 456",
                    "null eins fünf eins, eins zwei drei, vier fünf sechs",
                ),
                (
                    "0151 – 123 456",
                    "null eins fünf eins, eins zwei drei, vier fünf sechs",
                ),
                (
                    "0151\u{A0}123\u{2009}456",
                    "null eins fünf eins, eins zwei drei, vier fünf sechs",
                ),
                (
                    "0151-12 007",
                    "null eins fünf eins, eins zwei, null null sieben",
                ),
                (
                    "(030) 1234567",
                    "(null drei null), eins zwei drei vier fünf sechs sieben",
                ),
                (
                    "0151 (123) 456",
                    "null eins fünf eins, (eins zwei drei), vier fünf sechs",
                ),
                ("0800 12", "null acht null null, eins zwei"),
                ("0800 1", "0800 1"),
                ("01 23456", "01 23456"),
                ("0151234 567", "0151234 567"),
                (
                    "151 123456",
                    "hunderteinundfünfzig hundertdreiundzwanzigtausendvierhundertsechsundfünfzig",
                ),
            ],
        );
        for text in [
            "Geöffnet 08-18 Uhr",
            "Sprechstunde 09–12 Uhr",
            "Die Kinder sind 06-10 Jahre alt.",
            "Zimmer 01-05",
            "01-05-2026",
            "0151-123456 Uhr",
            "a-5",
            "B-52",
        ] {
            assert_eq!(sentence(text, Language::De), text);
        }
    }

    /// The dot of each short form, scale and time unit lets the sentence go on, unless the form
    /// closes a clause; a capital letter alone is an initial, which never ends a sentence.
    #[test]
    fn every_dotted_short_form_goes_on() {
        use super::{JOINS, SCALES, SHORTS, UNITS};
        let shorts = SHORTS
            .iter()
            .flat_map(|short| short.from.split_terminator('.'));
        let units = UNITS
            .iter()
            .chain(&SCALES)
            .flat_map(|noun| noun.short.iter().copied())
            .filter_map(|key| key.strip_suffix('.'));
        for piece in shorts.chain(units).map(str::trim) {
            let lower = piece.to_lowercase();
            let initial = piece.chars().count() == 1 && piece.chars().all(char::is_uppercase);
            let listed = JOINS.shorts.contains(&lower.as_str());
            assert!(
                initial || listed || JOINS.closers.contains(&lower.as_str()),
                "{piece}"
            );
        }
    }

    /// What needs a case, a gender or a year's reading, and what the model reads itself.
    #[test]
    fn left_as_written() {
        for text in [
            "am 8. Dezember 2026",
            "Am 3. Mai",
            "08.12.2026",
            "am 24.12. Geburtstag",
            "Zu meinem 18. Geburtstag",
            "die Schüler der 3. Klasse",
            "den 1. Platz",
            "im 21. Jahrhundert",
            "Er ist 8.",
            "Ab 1. Juli",
            "um 9:30 Uhr",
            "14:30",
            "18 Uhr",
            "14.45 Uhr",
            "von 9 bis 18 Uhr",
            "9–18 Uhr",
            "1999",
            "im Jahr 2026",
            "Es kamen 1999 Teilnehmer",
            "1990 bis 1995",
            "Mo.–Fr. 9–18 Uhr",
            "+49 30 12345678",
            "030/123456",
            "007",
            "1.2.3",
            "Version 1.2",
            "192.168.0.1",
            "3D",
            "A4",
            "v2.0",
            "1,25.5",
            "100km",
            "5er",
            "1/2",
            "24/7",
            "08.12",
            "14:30:00",
            "Bayern gewann 2-1 gegen Dortmund.",
            "Es stand 1-0 zur Pause.",
            "0-0",
            "Es stand 3-3.",
            "1995-1990",
            "ein 1-Euro-Job",
            "1-Zimmer-Apartment",
            "1-mal",
            "1-fache",
            "1-jähriges",
        ] {
            assert_eq!(sentence(text, Language::De), text);
        }
        check(
            Language::De,
            &[
                ("1990–1995", "1990 bis 1995"),
                ("1990-95", "1990 bis 95"),
                ("0-1", "null bis eins"),
                ("2-3 Tage", "zwei bis drei Tage"),
                ("1-2 Tage", "ein bis zwei Tage"),
                ("eine 3-Zimmer-Wohnung", "eine drei-Zimmer-Wohnung"),
                ("2-Euro-Stück", "zwei-Euro-Stück"),
                ("1500 Euro", "tausendfünfhundert Euro"),
                ("2026 km", "zweitausendsechsundzwanzig Kilometer"),
            ],
        );
    }
}
