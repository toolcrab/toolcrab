//! Sentences of a cleaned paragraph, and the tables that keep a language's sentence going after a
//! dot the split took for an end.

use std::ops::Range;

use super::clean::{Ch, LINK};
use super::{END_MARKS, WIDE_END_MARKS, says_something, wide};

/// Words that end with a dot inside a sentence: lower case, without the dot. Single letters are
/// the ends of "т. д.", "т. п.", "т. е.", "т. к.", "т. ч.", "г.", "р.", "e.g.", "i.e."; an upper-case
/// single letter is an initial. "etc." is not here: before a lower-case word it never splits.
/// "no." is one only before a digit ("No. 5").
const ABBREVIATIONS: &[&str] = &[
    "т", "д", "п", "е", "к", "ч", "г", "р", "e", "g", "i", "тыс", "млн", "млрд", "руб", "коп",
    "грн", "ул", "см", "напр", "тис", "вул", "див", "mr", "mrs", "ms", "dr", "prof", "jr", "st",
    "vs",
];

/// The sentences of `chars`, a cleaned paragraph, as ranges of it. A sentence ends at a run of `. ! ? …` (closing
/// quotes and brackets kept) before a space and an upper-case letter, digit, opening quote or
/// bracket, or a link, or at the end. A lone dot after an abbreviation does not end one. A run
/// that ends with one of [`WIDE_END_MARKS`] ends a sentence unless closing brackets after it are
/// followed directly by a [`wide`] letter (`「はい。」と言った`).
pub(super) fn sentences(chars: &[Ch]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        if !end_mark(chars[i].c) {
            i += 1;
            continue;
        }
        let marks = i;
        while chars.get(i).is_some_and(|ch| end_mark(ch.c)) {
            i += 1;
        }
        let lone_dot = i - marks == 1 && chars[marks].c == '.';
        let wide_end = WIDE_END_MARKS.contains(&chars[i - 1].c);
        let closing = i;
        while chars
            .get(i)
            .is_some_and(|ch| "\"'»”)]」』）".contains(ch.c))
        {
            i += 1;
        }
        let ends = match chars.get(i) {
            None => true,
            Some(ch) if wide_end => i == closing || !wide(ch.c),
            Some(ch) if ch.c == ' ' => chars.get(i + 1).is_some_and(|next| {
                starts_sentence(next.c) && !(lone_dot && abbreviation(&chars[start..marks], next.c))
            }),
            Some(_) => false,
        };
        if ends {
            out.push(start..i);
            start = i + usize::from(chars.get(i).is_some_and(|ch| ch.c == ' '));
        }
    }
    if start < chars.len() {
        out.push(start..chars.len());
    }
    out
}

/// Words before the mark [`first_clause`] cuts at: fewer sound clipped and voice no faster, as
/// the fixed part of a unit's voicing outweighs its length up to about 3 s of speech (measured
/// where read aloud states its fixed voicing time); more leave too little to gain.
const HEAD_WORDS: std::ops::RangeInclusive<usize> = 3..=12;
/// Words after that mark at least: by that same measurement, less than about 3 s of speech left
/// after it gains nothing heard.
const REST_WORDS: usize = 6;

/// Where `chars`, the first sentence of a text, is cut so its start is voiced and heard sooner:
/// after the first clause mark that has [`HEAD_WORDS`] words before it and [`REST_WORDS`] after
/// it. A clause mark is `,`, `;` or `:` before a space, or a dash (`—`, `–`, `-`) with a space on
/// each side; never one inside quotes or brackets (`¿…?` and `¡…!` count as brackets), or between
/// digits ("10, 20"). Gives the end of the first part (after the mark) and the start of the
/// rest; `None` when no mark fits, or the sentence holds a [`wide`] letter.
pub(super) fn first_clause(chars: &[Ch]) -> Option<(usize, usize)> {
    if chars.iter().any(|ch| wide(ch.c)) {
        return None;
    }
    let total = words(chars);
    let (mut brackets, mut inverted, mut quoted) = (0usize, 0usize, false);
    for (i, ch) in chars.iter().enumerate() {
        match ch.c {
            '(' | '[' | '{' | '«' => brackets += 1,
            ')' | ']' | '}' | '»' => brackets = brackets.saturating_sub(1),
            '¿' | '¡' => inverted += 1,
            '?' | '!' => inverted = inverted.saturating_sub(1),
            '"' | '“' => quoted = !quoted,
            '„' => quoted = true,
            '”' => quoted = false,
            _ => {}
        }
        let spaced = |k: usize| chars.get(k).is_some_and(|ch| ch.c == ' ');
        let mark = match ch.c {
            ',' | ';' | ':' => spaced(i + 1),
            '—' | '–' | '-' => i > 0 && spaced(i - 1) && spaced(i + 1),
            _ => false,
        };
        if !mark || brackets > 0 || inverted > 0 || quoted {
            continue;
        }
        let head = words(&chars[..=i]);
        if head > *HEAD_WORDS.end() {
            return None;
        }
        let digits = i > 0
            && chars[i - 1].c.is_numeric()
            && chars.get(i + 2).is_some_and(|ch| ch.c.is_numeric());
        if HEAD_WORDS.contains(&head) && total - head >= REST_WORDS && !digits {
            let rest = i + 1 + chars[i + 1..].iter().take_while(|ch| ch.c == ' ').count();
            return Some((i + 1, rest));
        }
    }
    None
}

/// Words of `chars` that say something.
fn words(chars: &[Ch]) -> usize {
    chars
        .split(|ch| ch.c == ' ')
        .filter(|word| word.iter().any(|ch| says_something(ch.c)))
        .count()
}

fn end_mark(c: char) -> bool {
    END_MARKS.contains(&c) || WIDE_END_MARKS.contains(&c)
}

fn starts_sentence(c: char) -> bool {
    c.is_uppercase() || c.is_numeric() || c == LINK || "\"'«“„(".contains(c)
}

/// Whether `before`, the text up to a dot with `next` after the space, ends with an abbreviation.
fn abbreviation(before: &[Ch], next: char) -> bool {
    let word = word_before(before);
    let initial = word.chars().count() == 1 && before.last().is_some_and(|ch| ch.c.is_uppercase());
    initial || ABBREVIATIONS.contains(&word.as_str()) || word == "no" && next.is_ascii_digit()
}

/// Whether `chars` ends with `form`, lower case, and no letter or digit comes before it.
fn ends_with_form(chars: &[Ch], form: &str) -> bool {
    let Some(head) = chars.len().checked_sub(form.chars().count()) else {
        return false;
    };
    let tail: String = chars[head..]
        .iter()
        .flat_map(|ch| ch.c.to_lowercase())
        .collect();
    tail == form
        && head
            .checked_sub(1)
            .is_none_or(|k| !chars[k].c.is_alphanumeric())
}

/// The letters `chars` ends with, lower case.
fn word_before(chars: &[Ch]) -> String {
    let letters = chars
        .iter()
        .rev()
        .take_while(|ch| ch.c.is_alphabetic())
        .count();
    chars[chars.len() - letters..]
        .iter()
        .flat_map(|ch| ch.c.to_lowercase())
        .collect()
}

/// Where a language's sentence goes on after a lone dot that [`sentences`] took for an end.
pub(super) struct Joins {
    /// Short forms, lower case, without the dot.
    pub shorts: &'static [&'static str],
    /// Short forms, lower case, without the dot, that close a clause: their dot ends the sentence.
    pub closers: &'static [&'static str],
    /// Ends of words, lower case, that make a word a short form ("Goethestr.").
    pub endings: &'static [&'static str],
    /// Words, as written, that open a sentence: a dot before one of them ends the sentence.
    pub starts: &'static [&'static str],
    /// Whether a dot after 1–3 digits is an ordinal's ("am 8. Dezember").
    pub ordinal_dot: bool,
}

/// Whether `before`, a sentence that ends with a lone dot, goes on into `after`, the next one, by
/// `joins`. With [`Joins::ordinal_dot`], a dot after 1–3 digits not after a letter, `:` or `,`
/// goes on before a letter ("am 8. Dezember").
pub(super) fn goes_on(before: &[Ch], after: &[Ch], joins: &Joins) -> bool {
    let [.., last_but_one, last] = before else {
        return false;
    };
    let first = after.first().map(|ch| ch.c);
    if last.c != '.' || end_mark(last_but_one.c) || !first.is_some_and(char::is_alphanumeric) {
        return false;
    }
    let next: String = after
        .iter()
        .map(|ch| ch.c)
        .take_while(|c| c.is_alphabetic())
        .collect();
    if joins.starts.contains(&next.as_str()) {
        return false;
    }
    let before = &before[..before.len() - 1];
    if joins
        .closers
        .iter()
        .any(|form| ends_with_form(before, form))
    {
        return false;
    }
    let digits = before
        .iter()
        .rev()
        .take_while(|ch| ch.c.is_ascii_digit())
        .count();
    if digits > 0 {
        if !joins.ordinal_dot {
            return false;
        }
        // After `:` or `,` it is a time or a decimal, after a letter a code.
        let lead = (before.len() - digits).checked_sub(1).map(|k| before[k].c);
        let free = lead.is_none_or(|c| !c.is_alphanumeric() && !":,".contains(c));
        return digits <= 3 && free && !next.is_empty();
    }
    let word = word_before(before);
    joins.shorts.contains(&word.as_str())
        || joins
            .endings
            .iter()
            .any(|end| word.len() > end.len() && word.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::super::clean::text;
    use super::*;

    fn chars(text: &str) -> Vec<Ch> {
        text.char_indices()
            .map(|(i, c)| Ch {
                c,
                start: i,
                end: i + c.len_utf8(),
                escaped: false,
            })
            .collect()
    }

    fn split(input: &str) -> Vec<String> {
        let chars = chars(input);
        sentences(&chars)
            .into_iter()
            .map(|range| text(&chars[range]))
            .collect()
    }

    #[test]
    fn sentence_ends() {
        let cases: [(&str, &[&str]); 13] = [
            ("Раз. Два.", &["Раз.", "Два."]),
            ("Правда?! Да.", &["Правда?!", "Да."]),
            ("Ну... Ладно", &["Ну...", "Ладно"]),
            ("Ну… Ладно…", &["Ну…", "Ладно…"]),
            (
                "Он сказал «Нет.» Потом ушёл.",
                &["Он сказал «Нет.»", "Потом ушёл."],
            ),
            ("Конец. «Начало» тут.", &["Конец.", "«Начало» тут."]),
            ("В 2026 году. 15 человек.", &["В 2026 году.", "15 человек."]),
            ("Без точки в конце", &["Без точки в конце"]),
            ("Раз. два. Три!", &["Раз. два.", "Три!"]),
            ("Это был я. Потом ушли.", &["Это был я.", "Потом ушли."]),
            (
                "Так воно і є. Далі пішли.",
                &["Так воно і є.", "Далі пішли."],
            ),
            ("Раз. \u{E000} тут.", &["Раз.", "\u{E000} тут."]),
            (
                "He said no. Then he left.",
                &["He said no.", "Then he left."],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(split(text), expected, "{text:?}");
        }
    }

    #[test]
    fn no_split_inside() {
        for text in [
            "Купили яблоки, груши и т. д. Всё свежее.",
            "Купили яблоки и т.п. Всё свежее.",
            "То есть т. е. Москва.",
            "Около 5 тыс. Человек пришло.",
            "Это 2 млн. Рублей.",
            "Стоит 100 руб. Или 40 грн. Или так.",
            "Это было в 1999 г. Тогда же.",
            "Живу на ул. Ленина.",
            "Подробнее см. Главу два.",
            "Есть варианты, напр. Москва.",
            "Це 5 тис. Гривень.",
            "Живу на вул. Шевченка.",
            "Це було у 2020 р. Тоді.",
            "Mr. Smith met Mrs. Jones and Dr. Who.",
            "Fruits, e.g. Apples, i.e. Red ones.",
            "Rust vs. Go here.",
            "See No. 5 here.",
            "Pens, paper etc. are here.",
            "Поэт А. С. Пушкин родился.",
            "Едем, т. к. Надо.",
            "Цена 12.5 рубля, дата 08.12.2026, файл main.rs тут.",
        ] {
            assert_eq!(split(text), [text], "{text:?}");
        }
    }

    #[test]
    fn wide_end_marks() {
        let cases: [(&str, &[&str]); 11] = [
            (
                "今日は晴れです。明日は雨です。",
                &["今日は晴れです。", "明日は雨です。"],
            ),
            ("本当？はい！そうです", &["本当？", "はい！", "そうです"]),
            ("本当？！ はい。", &["本当？！", "はい。"]),
            // A quote that the sentence goes on after does not end it.
            (
                "始め。「行こう。」と彼は言った。",
                &["始め。", "「行こう。」と彼は言った。"],
            ),
            (
                "彼は「はい。」って言った。",
                &["彼は「はい。」って言った。"],
            ),
            // Closing brackets stay with their sentence.
            ("「行こう。」 次。", &["「行こう。」", "次。"]),
            ("「行こう。」「はい。」", &["「行こう。」", "「はい。」"]),
            ("（はい。）", &["（はい。）"]),
            ("「はい。」OK.", &["「はい。」", "OK."]),
            ("終わり。", &["終わり。"]),
            // Mixed with Latin: a Latin mark still needs a capital after it.
            ("OK. はい。done. Next", &["OK. はい。", "done.", "Next"]),
        ];
        for (text, expected) in cases {
            assert_eq!(split(text), expected, "{text:?}");
        }
    }

    #[test]
    fn where_a_table_goes_on() {
        const JOINS: Joins = Joins {
            shorts: &["xy", "h"],
            closers: &["km/h", "etc"],
            endings: &["str"],
            starts: &["Then"],
            ordinal_dot: true,
        };
        let goes = |before: &str, after: &str| goes_on(&chars(before), &chars(after), &JOINS);
        for (before, after) in [
            ("am 8.", "Dezember"),
            ("8.", "Dezember"),
            ("am 123.", "Mal"),
            ("am 24.12.", "Geburtstag"),
            ("ab XY.", "Morgen"),
            ("ab xy.", "5"),
            ("Goethestr.", "12"),
            ("d. h.", "Wichtig"),
            ("5 h.", "Fußweg"),
            ("Grkm/h.", "Viele"),
        ] {
            assert!(goes(before, after), "{before} {after}");
        }
        for (before, after) in [
            ("am 8.", "Then"),
            ("ab xy.", "Then"),
            ("am 1000.", "Mal"),
            ("um 10:30.", "Dann"),
            ("es sind 1,5.", "Dann"),
            ("Format A4.", "Dann"),
            ("am 8.", "5"),
            ("am 8!", "Dezember"),
            ("am 8..", "Dezember"),
            ("ab xy.", "«Dann»"),
            ("str.", "12"),
            ("ab yz.", "Morgen"),
            (".", "Morgen"),
            ("50 km/h.", "Viele"),
            ("km/h.", "Viele"),
            ("Äpfel etc.", "Birnen"),
            ("Äpfel etc.", "5"),
        ] {
            assert!(!goes(before, after), "{before} {after}");
        }
        let plain = Joins {
            ordinal_dot: false,
            ..JOINS
        };
        let plain_goes = |before: &str, after: &str| goes_on(&chars(before), &chars(after), &plain);
        assert!(!plain_goes("am 5.", "Dezember"));
        assert!(!plain_goes("5.", "Mai"));
        assert!(plain_goes("ab xy.", "Morgen"));
        assert!(plain_goes("Goethestr.", "12"));
    }

    #[test]
    fn etc_ends_a_sentence_before_a_capital() {
        assert_eq!(
            split("Pens, paper etc. The rest is here."),
            ["Pens, paper etc.", "The rest is here."]
        );
    }
}
