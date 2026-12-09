//! Sentences of a cleaned paragraph.

use super::clean::{Ch, LINK};
use super::{END_MARKS, WIDE_END_MARKS, wide};

/// Words that end with a dot inside a sentence: lower case, without the dot. Single letters are
/// the ends of "т. д.", "т. п.", "т. е.", "т. к.", "т. ч.", "г.", "р.", "e.g.", "i.e."; an upper-case
/// single letter is an initial. "etc." is not here: before a lower-case word it never splits.
/// "no." is one only before a digit ("No. 5").
const ABBREVIATIONS: &[&str] = &[
    "т", "д", "п", "е", "к", "ч", "г", "р", "e", "g", "i", "тыс", "млн", "млрд", "руб", "коп",
    "грн", "ул", "см", "напр", "тис", "вул", "див", "mr", "mrs", "ms", "dr", "prof", "jr", "st",
    "vs",
];

/// The sentences of `chars`, a cleaned paragraph. A sentence ends at a run of `. ! ? …` (closing
/// quotes and brackets kept) before a space and an upper-case letter, digit, opening quote or
/// bracket, or a link, or at the end. A lone dot after an abbreviation does not end one. A run
/// that ends with one of [`WIDE_END_MARKS`] ends a sentence unless closing brackets after it are
/// followed directly by a [`wide`] letter (`「はい。」と言った`).
pub(super) fn sentences(chars: &[Ch]) -> Vec<&[Ch]> {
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
            out.push(&chars[start..i]);
            start = i + usize::from(chars.get(i).is_some_and(|ch| ch.c == ' '));
        }
    }
    if start < chars.len() {
        out.push(&chars[start..]);
    }
    out
}

fn end_mark(c: char) -> bool {
    END_MARKS.contains(&c) || WIDE_END_MARKS.contains(&c)
}

fn starts_sentence(c: char) -> bool {
    c.is_uppercase() || c.is_numeric() || c == LINK || "\"'«“„(".contains(c)
}

/// Whether `before`, the text up to a dot with `next` after the space, ends with an abbreviation.
fn abbreviation(before: &[Ch], next: char) -> bool {
    let letters = before
        .iter()
        .rev()
        .take_while(|ch| ch.c.is_alphabetic())
        .count();
    let word: String = before[before.len() - letters..]
        .iter()
        .flat_map(|ch| ch.c.to_lowercase())
        .collect();
    let initial = letters == 1 && before[before.len() - 1].c.is_uppercase();
    initial || ABBREVIATIONS.contains(&word.as_str()) || word == "no" && next.is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::super::clean::text;
    use super::*;

    fn split(input: &str) -> Vec<String> {
        let chars: Vec<Ch> = input
            .char_indices()
            .map(|(i, c)| Ch {
                c,
                start: i,
                end: i + c.len_utf8(),
                escaped: false,
            })
            .collect();
        sentences(&chars)
            .iter()
            .map(|sentence| text(sentence))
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
    fn etc_ends_a_sentence_before_a_capital() {
        assert_eq!(
            split("Pens, paper etc. The rest is here."),
            ["Pens, paper etc.", "The rest is here."]
        );
    }
}
