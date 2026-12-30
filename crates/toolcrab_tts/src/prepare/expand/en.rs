//! English words for numbers, units and short forms (British: "and" after hundreds, "kilometre").

use super::Form::NomM;
use super::Gender::M;
use super::ShortKind::{Lead, Number, Plain};
use super::{
    Kind, Lang, Latin, Noun, Phrase, Run, Said, Shape, Short, Token, Value, Words, date, is, money,
    noun, one_by_one, shape, short,
};

const CENT: Noun = noun(&[], ["cent", "cents", "cent", "cents"], M);
const PENNY: Noun = noun(&[], ["penny", "pence", "penny", "pence"], M);
const KOPECK: Noun = noun(&[], ["kopeck", "kopecks", "kopeck", "kopecks"], M);

static UNITS: [Noun; 16] = [
    noun(&["%"], ["percent"; 4], M),
    noun(
        &["km"],
        ["kilometre", "kilometres", "kilometre", "kilometres"],
        M,
    ),
    noun(&["m"], ["metre", "metres", "metre", "metres"], M),
    noun(
        &["cm"],
        ["centimetre", "centimetres", "centimetre", "centimetres"],
        M,
    ),
    noun(
        &["mm"],
        ["millimetre", "millimetres", "millimetre", "millimetres"],
        M,
    ),
    noun(
        &["kg"],
        ["kilogram", "kilograms", "kilogram", "kilograms"],
        M,
    ),
    noun(&["g"], ["gram", "grams", "gram", "grams"], M),
    noun(&["l"], ["litre", "litres", "litre", "litres"], M),
    noun(&["h"], ["hour", "hours", "hour", "hours"], M),
    noun(&["min"], ["minute", "minutes", "minute", "minutes"], M),
    noun(&["s"], ["second", "seconds", "second", "seconds"], M),
    money(
        &["$", "USD"],
        ["dollar", "dollars", "dollar", "dollars"],
        M,
        &CENT,
    ),
    money(&["€", "EUR"], ["euro", "euros", "euro", "euros"], M, &CENT),
    money(
        &["£", "GBP"],
        ["pound", "pounds", "pound", "pounds"],
        M,
        &PENNY,
    ),
    money(
        &["₽", "RUB"],
        ["rouble", "roubles", "rouble", "roubles"],
        M,
        &KOPECK,
    ),
    money(
        &["₴", "UAH"],
        ["hryvnia", "hryvnias", "hryvnia", "hryvnias"],
        M,
        &KOPECK,
    ),
];

static SHORTS: [Short; 10] = [
    short("Dr.", "Doctor", Lead),
    short("Mr.", "Mister", Lead),
    short("Mrs.", "Missus", Lead),
    short("Ms.", "Miz", Lead),
    short("Prof.", "Professor", Lead),
    short("e.g.", "for example", Lead),
    short("i.e.", "that is", Lead),
    short("vs.", "versus", Lead),
    short("No.", "number", Number),
    short("etc.", "et cetera", Plain),
];

pub(super) static LANG: Lang = Lang {
    units: &UNITS,
    shorts: &SHORTS,
    genitive: &[],
    months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    years: &[],
    year_short: "",
    year_in: &[],
    year_few: "",
    year_ranges: &[],
    year_ranges_short: "",
    suffixes: &[("st", NomM), ("nd", NomM), ("rd", NomM), ("th", NomM)],
    words: Words::Latin(&LATIN),
};

static LATIN: Latin = Latin {
    say,
    decimal_comma: false,
    capital_nouns: false,
    rivals: &[],
    scales: &[],
    scales_written: &["thousand", "million", "billion", "trillion"],
    scale_links: &[],
    homonyms: &[],
    token: month_first,
    number: day_first,
};

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

/// 1–999, "and" after the hundreds.
fn below_thousand(n: u64) -> String {
    let (h, r) = ((n / 100) as usize, (n % 100) as usize);
    let rest = match r {
        0 => String::new(),
        1..=19 => ONES[r].to_owned(),
        _ if r.is_multiple_of(10) => TENS[r / 10].to_owned(),
        _ => format!("{}-{}", TENS[r / 10], ONES[r % 10]),
    };
    match (h, r) {
        (0, _) => rest,
        (_, 0) => format!("{} hundred", ONES[h]),
        _ => format!("{} hundred and {rest}", ONES[h]),
    }
}

/// `n` (at most 999 999 999 999); "and" before a last part under 100 ("one thousand and five").
fn cardinal(n: u64) -> String {
    if n == 0 {
        return ONES[0].to_owned();
    }
    let mut words = Vec::new();
    for (k, scale) in ["thousand", "million", "billion"].iter().enumerate().rev() {
        let part = n / 1000u64.pow(k as u32 + 1) % 1000;
        if part > 0 {
            words.push(format!("{} {scale}", below_thousand(part)));
        }
    }
    let low = n % 1000;
    if low > 0 {
        let and = if n >= 1000 && low < 100 { "and " } else { "" };
        words.push(format!("{and}{}", below_thousand(low)));
    }
    words.join(" ")
}

fn ordinal(n: u64) -> String {
    let words = cardinal(n);
    let cut = words.rfind([' ', '-']).map_or(0, |i| i + 1);
    let (head, last) = words.split_at(cut);
    let last = match last {
        "one" => "first".to_owned(),
        "two" => "second".to_owned(),
        "three" => "third".to_owned(),
        "five" => "fifth".to_owned(),
        "eight" => "eighth".to_owned(),
        "nine" => "ninth".to_owned(),
        "twelve" => "twelfth".to_owned(),
        _ => match last.strip_suffix('y') {
            Some(stem) => format!("{stem}ieth"),
            None => format!("{last}th"),
        },
    };
    format!("{head}{last}")
}

/// 1100–2099 as a year ("twenty twenty-six", "two thousand five"), else a cardinal.
fn year(n: u64) -> String {
    if !(1100..=2099).contains(&n) {
        return cardinal(n);
    }
    let (high, low) = (cardinal(n / 100), n % 100);
    match low {
        _ if (2000..2010).contains(&n) => cardinal(n).replace(" and", ""),
        0 => format!("{high} hundred"),
        1..=9 => format!("{high} oh {}", ONES[low as usize]),
        _ => format!("{high} {}", cardinal(low)),
    }
}

fn time(hour: u64, minute: u64) -> String {
    match (hour, minute) {
        (12, 0) => return "twelve noon".to_owned(),
        (0, 0) => return "midnight".to_owned(),
        _ => {}
    }
    let twelve = cardinal(if hour.is_multiple_of(12) {
        12
    } else {
        hour % 12
    });
    let part = match hour {
        0 => "at night",
        1..=11 => "in the morning",
        12..=17 => "in the afternoon",
        _ => "in the evening",
    };
    match minute {
        0 => format!("{twelve} o'clock {part}"),
        30 => format!("half past {twelve} {part}"),
        1..=9 => format!("{twelve} oh {} {part}", ONES[minute as usize]),
        _ => format!("{twelve} {} {part}", cardinal(minute)),
    }
}

const SHORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The month 1–12 a word names: in full or a three-letter short form ("Sept" too).
fn month(word: &str) -> Option<usize> {
    let k = LANG
        .months
        .iter()
        .chain(&SHORT_MONTHS)
        .position(|name| *name == word)
        .map(|k| k % 12)
        .or_else(|| (word == "Sept").then_some(8))?;
    Some(k + 1)
}

/// The day number at `j` (an ordinal suffix may be glued) and the index after it.
fn day_at(t: &[Token], j: usize) -> Option<(u64, usize)> {
    let token = t
        .get(j)
        .filter(|token| token.kind == Kind::Num && token.text.len() <= 2)?;
    let day = token.text.parse().ok()?;
    match t.get(j + 1) {
        Some(next) if next.kind == Kind::Word => LANG
            .suffixes
            .iter()
            .any(|(suffix, _)| *suffix == next.text)
            .then_some((day, j + 2)),
        Some(next) if next.kind == Kind::Mark && is(t.get(j + 2), Kind::Num) => None,
        _ => Some((day, j + 1)),
    }
}

/// Whether a date ends before `j`: the end, punctuation, a 4-digit year or a word that joins
/// ("May 5 people" is a count).
fn date_ends(t: &[Token], j: usize) -> bool {
    match t.get(j) {
        None => true,
        Some(token) if token.kind == Kind::Mark => true,
        Some(token) if token.kind == Kind::Space => t.get(j + 1).is_some_and(|next| {
            next.kind == Kind::Num && next.text.len() == 4
                || ["at", "to", "and", "or", "until", "through", "–", "-"].contains(&next.text)
        }),
        _ => false,
    }
}

/// "8 December", "8th Dec" at `i` → "the eighth of December", and the index after the month;
/// only where `run` is a whole number.
fn day_first(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    if !matches!(shape(lang, run, false), Some(Shape::Amount(Value::Int(_)))) {
        return None;
    }
    let (day, k) = day_at(t, i)?;
    let month = month(t.get(k + 1).filter(|_| is(t.get(k), Kind::Space))?.text)?;
    date(day, month as u64, None)?;
    if !date_ends(t, k + 2) {
        return None;
    }
    let words = format!("the {} of {}", ordinal(day), LANG.months[month - 1]);
    Some((words, k + 2))
}

/// "December 8", "Dec 8th" at `i` → "December eighth", and the index after the day.
fn month_first(_: &Lang, t: &[Token], i: usize) -> Option<Said> {
    if t[i].kind != Kind::Word || !is(t.get(i + 1), Kind::Space) {
        return None;
    }
    let month = month(t[i].text)?;
    let (day, next) = day_at(t, i + 2)?;
    date(day, month as u64, None)?;
    if !date_ends(t, next) {
        return None;
    }
    Some((format!("{} {}", LANG.months[month - 1], ordinal(day)), next))
}

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    Some(match phrase {
        Phrase::Amount { value, unit, .. } => {
            let (words, one) = match value {
                Value::Int(n) => (cardinal(n), n == 1),
                Value::Range(a, b) => (format!("{} to {}", cardinal(a), cardinal(b)), false),
                Value::Decimal(whole, digits)
                    if digits.len() == 2 && unit.is_some_and(|unit| unit.cents.is_some()) =>
                {
                    let unit = unit?;
                    let cents = unit.cents?;
                    let part: u64 = digits.parse().ok()?;
                    let mut words = Vec::new();
                    if whole > 0 || part == 0 {
                        words.push(format!("{} {}", cardinal(whole), unit.counted(whole == 1)));
                    }
                    if part > 0 {
                        words.push(format!("{} {}", cardinal(part), cents.counted(part == 1)));
                    }
                    return Some(words.join(" "));
                }
                Value::Decimal(whole, digits) if digits == "5" && whole > 0 => {
                    (format!("{} and a half", cardinal(whole)), false)
                }
                Value::Decimal(whole, digits) => {
                    let point = one_by_one(&digits, &ONES);
                    (format!("{} point {point}", cardinal(whole)), false)
                }
            };
            match unit {
                Some(unit) => format!("{words} {}", unit.counted(one)),
                None => words,
            }
        }
        Phrase::Ordinal(n, _) => ordinal(n),
        Phrase::Date {
            day, month, year, ..
        } => {
            let date = format!("the {} of {}", ordinal(day), lang.months[month - 1]);
            match year {
                Some(n) => format!("{date} {}", self::year(n)),
                None => date,
            }
        }
        Phrase::Time { hour, minute, .. } => time(hour, minute),
        Phrase::Year(n) => year(n),
        Phrase::YearRange(a, b) => format!("{} to {}", year(a), year(b)),
    })
}

#[cfg(test)]
mod tests {
    use super::super::{check, sentence};
    use crate::prepare::Language;

    #[test]
    fn cardinals() {
        check(
            Language::En,
            &[
                ("0", "zero"),
                ("1", "one"),
                ("2", "two"),
                ("11", "eleven"),
                ("12", "twelve"),
                ("13", "thirteen"),
                ("14", "fourteen"),
                ("15", "fifteen"),
                ("16", "sixteen"),
                ("17", "seventeen"),
                ("18", "eighteen"),
                ("19", "nineteen"),
                ("21", "twenty-one"),
                ("100", "one hundred"),
                ("101", "one hundred and one"),
                ("1,000", "one thousand"),
                ("1,001", "one thousand and one"),
                ("1 250", "one thousand two hundred and fifty"),
                ("1,250", "one thousand two hundred and fifty"),
                ("2,000", "two thousand"),
                ("5,000", "five thousand"),
                ("21,000", "twenty-one thousand"),
                ("1,000,000", "one million"),
                (
                    "999,999,999,999",
                    "nine hundred and ninety-nine billion nine hundred and ninety-nine million \
                 nine hundred and ninety-nine thousand nine hundred and ninety-nine",
                ),
            ],
        );
    }

    #[test]
    fn units_decimals_money() {
        check(
            Language::En,
            &[
                ("1 km", "one kilometre"),
                ("5 km", "five kilometres"),
                ("5 km. Then", "five kilometres. Then"),
                ("2 kg", "two kilograms"),
                ("10 min", "ten minutes"),
                ("12.5%", "twelve and a half percent"),
                ("12.3", "twelve point three"),
                ("1.05 m", "one point zero five metres"),
                ("1,250.5", "one thousand two hundred and fifty and a half"),
                ("$3,480", "three thousand four hundred and eighty dollars"),
                ("$1", "one dollar"),
                ("$3.50", "three dollars fifty cents"),
                ("$0.01", "one cent"),
                ("£2.50", "two pounds fifty pence"),
                ("100 EUR", "one hundred euros"),
                ("2–3 days", "two to three days"),
                ("21 million dollars", "twenty-one million dollars"),
                ("$5 a month", "five dollars a month"),
                (
                    "Tickets cost 20 $ 3 thousand fans came.",
                    "Tickets cost twenty dollars three thousand fans came.",
                ),
                ("$ 5 million", "$ five million"),
            ],
        );
    }

    #[test]
    fn dates_years_time_ordinals() {
        check(
            Language::En,
            &[
                ("08.12.2026", "the eighth of December twenty twenty-six"),
                ("2026-12-08", "the eighth of December twenty twenty-six"),
                ("on 01.05.2005", "on the first of May two thousand five"),
                ("in 2026", "in twenty twenty-six"),
                ("in 1905", "in nineteen oh five"),
                ("in 1900", "in nineteen hundred"),
                ("2026 km", "two thousand and twenty-six kilometres"),
                ("2,026", "two thousand and twenty-six"),
                ("at 14:30", "at half past two in the afternoon"),
                ("14:00", "two o'clock in the afternoon"),
                ("9:15", "nine fifteen in the morning"),
                ("20:05", "eight oh five in the evening"),
                ("12:00", "twelve noon"),
                ("00:00", "midnight"),
                ("12:30", "half past twelve in the afternoon"),
                ("00:15", "twelve fifteen at night"),
                ("00:30", "half past twelve at night"),
                ("ratio 1:10", "ratio 1:10"),
                ("score 2:10", "score 2:10"),
                (
                    "8 December 2026",
                    "the eighth of December twenty twenty-six",
                ),
                ("December 8, 2026", "December eighth, twenty twenty-six"),
                ("December 8", "December eighth"),
                ("on Dec 8th", "on December eighth"),
                ("Sept 3", "September third"),
                ("8th Jan", "the eighth of January"),
                ("May 5", "May fifth"),
                ("in May", "in May"),
                ("May 5 people came.", "May five people came."),
                ("I tried March 3 times.", "I tried March three times."),
                ("in May 2 years later", "in May two years later"),
                ("8 March", "the eighth of March"),
                ("on December 8 at 5", "on December eighth at five"),
                (
                    "See No.5 and No.12 here.",
                    "See number five and number twelve here.",
                ),
                ("a 1:10 ratio", "a 1:10 ratio"),
                ("December 32", "December thirty-two"),
                ("1990-1995", "nineteen ninety to nineteen ninety-five"),
                ("5–10 May", "five to ten May"),
                ("on 5–10 May", "on five to ten May"),
                (
                    "1-3 January 2027",
                    "one to three January twenty twenty-seven",
                ),
                (
                    "Open 21–23 September in London.",
                    "Open twenty-one to twenty-three September in London.",
                ),
                ("1st", "first"),
                ("2nd", "second"),
                ("3rd", "third"),
                ("12th", "twelfth"),
                ("21st", "twenty-first"),
                ("40th", "fortieth"),
            ],
        );
    }

    #[test]
    fn short_forms() {
        check(
            Language::En,
            &[
                ("Dr. Smith", "Doctor Smith"),
                ("Mr. and Mrs. Jones", "Mister and Missus Jones"),
                ("Ms. Lee and Prof. Kim", "Miz Lee and Professor Kim"),
                ("e.g. the city", "for example the city"),
                ("i.e. red", "that is red"),
                ("Rust vs. Go", "Rust versus Go"),
                ("pens etc.", "pens et cetera."),
                ("No. 5", "number five"),
                ("No. Never", "No. Never"),
            ],
        );
    }

    #[test]
    fn left_alone() {
        for text in [
            "007",
            "08.12",
            "+1 555 123 4567",
            "1.2.3",
            "192.168.0.1",
            "v2",
            "x86",
            "h264",
            "1/2",
            "24/7",
            "0xFF",
            "1,25",
            "2:30pm",
            "US$5 million",
            "US$5",
            "$21 million",
            "$1 million",
            "$1.5 million",
            "$1.50 million",
            "$5 thousand",
            "$5 MILLION",
            "$5 Million",
            "$21 million dollars",
            "$2 billion in dollar bonds",
            "$5 million-dollar deal",
            "-$5 million",
        ] {
            assert_eq!(sentence(text, Language::En), text);
        }
    }
}
