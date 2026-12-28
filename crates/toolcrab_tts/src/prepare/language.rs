//! The language of each sentence: its script first, then marker letters (Cyrillic) and a
//! detector (Latin).

use std::cmp::Ordering;

use whatlang::{Detector, Lang};

use super::{WIDE_UNITS, wide};

/// A language the text is spoken in. Ru, Uk, En, De, Es, Fr, It and Pt are expanded: numbers are
/// written as words. Ru, Uk and En are also budgeted: each piece has its own time budget. The
/// others go to the model as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Ru,
    Uk,
    En,
    De,
    Es,
    Fr,
    It,
    Pt,
    Tr,
    Ja,
    /// Any other language, or one the detector is not sure of.
    Other,
}

/// The seven Latin languages and their detector codes.
const LATIN: [(Language, Lang); 7] = [
    (Language::En, Lang::Eng),
    (Language::De, Lang::Deu),
    (Language::Es, Lang::Spa),
    (Language::Fr, Lang::Fra),
    (Language::It, Lang::Ita),
    (Language::Pt, Lang::Por),
    (Language::Tr, Lang::Tur),
];

/// What a sentence's letters say.
#[derive(Clone, Copy)]
enum Guess {
    Known(Language),
    /// Cyrillic without a letter only Russian or only Ukrainian has.
    Cyrillic,
    Latin,
    /// Mostly Han characters, no kana.
    Han,
    /// No letters.
    Unknown,
}

const UK_LETTERS: &str = "іїєґ";
const RU_LETTERS: &str = "ыэъё";
/// The letters, beyond Russian and Ukrainian ones, of the other Cyrillic languages the detector
/// knows: Belarusian, Bulgarian, Serbian and Macedonian.
const OTHER_KNOWN_CYRILLIC: &str = "ўѝђјљњћџѓѕќѐ";

/// Lower-case words that English writes and German does not.
const ENGLISH_WORDS: &[&str] = &[
    "the", "of", "and", "to", "after", "before", "with", "without", "from", "for", "at", "by",
    "than", "this", "that", "these", "your", "you", "my", "our", "their", "it", "is", "are", "be",
    "been", "has", "have", "not", "out", "off", "only", "gets", "ends", "starts", "costs", "takes",
    "seconds", "minutes", "hours", "days", "weeks", "months", "years", "times", "people",
    "percent", "dollars", "pounds", "meters", "metres", "miles", "feet", "degrees",
];
/// Lower-case words that German writes and English does not, or hardly.
const GERMAN_WORDS: &[&str] = &[
    "der", "die", "das", "dem", "des", "ein", "eine", "einen", "einem", "einer", "und", "oder",
    "ist", "sind", "hat", "haben", "wird", "werden", "wurde", "kostet", "von", "vom", "zu", "zum",
    "zur", "mit", "ohne", "für", "auf", "aus", "bei", "bis", "ab", "nach", "vor", "seit", "nicht",
    "nur", "noch", "ich", "wir", "sie", "er", "es", "im", "ihr", "wie", "als", "uhr",
];

/// Characters of a text [`text_language`] reads at most.
const TEXT_PREFIX_CHARS: usize = 2_000;

/// The ISO 639-1 code of each language the detector knows.
const ISO_639_1: [(Lang, &str); 70] = [
    (Lang::Epo, "eo"),
    (Lang::Eng, "en"),
    (Lang::Rus, "ru"),
    (Lang::Cmn, "zh"),
    (Lang::Spa, "es"),
    (Lang::Por, "pt"),
    (Lang::Ita, "it"),
    (Lang::Ben, "bn"),
    (Lang::Fra, "fr"),
    (Lang::Deu, "de"),
    (Lang::Ukr, "uk"),
    (Lang::Kat, "ka"),
    (Lang::Ara, "ar"),
    (Lang::Hin, "hi"),
    (Lang::Jpn, "ja"),
    (Lang::Heb, "he"),
    (Lang::Yid, "yi"),
    (Lang::Pol, "pl"),
    (Lang::Amh, "am"),
    (Lang::Jav, "jv"),
    (Lang::Kor, "ko"),
    (Lang::Nob, "no"),
    (Lang::Dan, "da"),
    (Lang::Swe, "sv"),
    (Lang::Fin, "fi"),
    (Lang::Tur, "tr"),
    (Lang::Nld, "nl"),
    (Lang::Hun, "hu"),
    (Lang::Ces, "cs"),
    (Lang::Ell, "el"),
    (Lang::Bul, "bg"),
    (Lang::Bel, "be"),
    (Lang::Mar, "mr"),
    (Lang::Kan, "kn"),
    (Lang::Ron, "ro"),
    (Lang::Slv, "sl"),
    (Lang::Hrv, "hr"),
    (Lang::Srp, "sr"),
    (Lang::Mkd, "mk"),
    (Lang::Lit, "lt"),
    (Lang::Lav, "lv"),
    (Lang::Est, "et"),
    (Lang::Tam, "ta"),
    (Lang::Vie, "vi"),
    (Lang::Urd, "ur"),
    (Lang::Tha, "th"),
    (Lang::Guj, "gu"),
    (Lang::Uzb, "uz"),
    (Lang::Pan, "pa"),
    (Lang::Aze, "az"),
    (Lang::Ind, "id"),
    (Lang::Tel, "te"),
    (Lang::Pes, "fa"),
    (Lang::Mal, "ml"),
    (Lang::Ori, "or"),
    (Lang::Mya, "my"),
    (Lang::Nep, "ne"),
    (Lang::Sin, "si"),
    (Lang::Khm, "km"),
    (Lang::Tuk, "tk"),
    (Lang::Aka, "ak"),
    (Lang::Zul, "zu"),
    (Lang::Sna, "sn"),
    (Lang::Afr, "af"),
    (Lang::Lat, "la"),
    (Lang::Slk, "sk"),
    (Lang::Cat, "ca"),
    (Lang::Tgl, "tl"),
    (Lang::Hye, "hy"),
    (Lang::Cym, "cy"),
];

/// Lowest detector confidence taken for Latin text, and by [`text_language`] for any text. On the
/// test corpus every wrong answer for one of the seven Latin languages was at most 0.29; for short
/// Russian and Ukrainian sentences at most 0.16.
const LATIN_CONFIDENCE: f64 = 0.35;
/// Lowest confidence of an assumed language other than En against En alone. On the test corpus,
/// of the English sentences German won this way all but one (0.43) were at most 0.03; German ones
/// at least 0.26.
const OVER_ENGLISH: f64 = 0.1;
/// The same bar, against each rival alone, for a sentence or a part of one that carries a number.
/// Measured with German against English only: German won on short non-German parts at up to 0.18
/// ("Gracias 20 veces.", "My sister is 30." 0.16, "August has 31 days." 0.15); on German ones from
/// 0.15 ("Es sind 10 Min.") to 1.0. Spanish, French, Italian and Portuguese against their rivals take
/// the same bar.
pub(super) const PART_OVER_RIVAL: f64 = 0.2;
/// The same bar for an unsure sentence that takes the language of all Latin sentences: the
/// sentence alone must pick that language over En at all; 0.1 lost a German sentence.
const WHOLE_OVER_ENGLISH: f64 = 0.0;
/// An unsure Latin sentence of fewer words and without a digit takes the assumed language
/// without asking the detector again.
const SHORT_WORDS: usize = 8;

/// The language of each of `sentences`.
///
/// Letters are weighed per script: a wide letter (kana, Han, Hangul, …) counts [`WIDE_UNITS`],
/// any other 1.
/// - Kana and Han outweighing Latin, Cyrillic and other letters: Ja when the sentence has kana,
///   else Ja when another sentence is Ja, else Other. Mostly letters of another script (Greek,
///   Arabic, Hangul, …): Other.
/// - Cyrillic: `і ї є ґ`: Uk; else `ы э ъ ё`: Ru; else the nearest sentence in Ru or Uk (earlier
///   first), else the side with more of these letters over the whole text, else `default` when
///   that is Ru or Uk, else Ru.
/// - Latin (more Latin than Cyrillic letters): the detector on the sentence when it is sure, else
///   on all Latin sentences joined when it is sure and, when that is not En, the sentence alone
///   still picks it over En (else Other); a sure answer outside the seven Latin languages is
///   Other. Else [`unsure_latin`].
/// - No letters: the nearest decided sentence, else `default`.
pub(super) fn resolve(sentences: &[String], default: Language) -> Vec<Language> {
    let guesses: Vec<Guess> = sentences.iter().map(|text| guess(text)).collect();
    let japanese = guesses
        .iter()
        .any(|guess| matches!(guess, Guess::Known(Language::Ja)));
    let latin_whole = {
        let parts: Vec<&str> = sentences
            .iter()
            .zip(&guesses)
            .filter(|(_, guess)| matches!(guess, Guess::Latin))
            .map(|(text, _)| text.as_str())
            .collect();
        latin(&parts.join(" "))
    };
    let cyrillic_whole = match uk_over_ru(&sentences.concat()) {
        Ordering::Greater => Some(Language::Uk),
        Ordering::Less => Some(Language::Ru),
        Ordering::Equal => None,
    }
    .unwrap_or(match default {
        Language::Ru | Language::Uk => default,
        _ => Language::Ru,
    });
    let ru_uk: Vec<Option<Language>> = guesses
        .iter()
        .map(|guess| match guess {
            Guess::Known(language @ (Language::Ru | Language::Uk)) => Some(*language),
            _ => None,
        })
        .collect();
    let decided: Vec<Option<Language>> = guesses
        .iter()
        .zip(sentences)
        .zip(nearest(&ru_uk))
        .map(|((guess, text), near)| match guess {
            Guess::Known(language) => Some(*language),
            Guess::Cyrillic => Some(near.unwrap_or(cyrillic_whole)),
            Guess::Latin => Some(latin(text).unwrap_or_else(|| match latin_whole {
                Some(whole) if over_english(text, whole, WHOLE_OVER_ENGLISH) => whole,
                Some(_) => Language::Other,
                None => unsure_latin(text, default),
            })),
            Guess::Han if japanese => Some(Language::Ja),
            Guess::Han => Some(Language::Other),
            Guess::Unknown => None,
        })
        .collect();
    decided
        .iter()
        .zip(nearest(&decided))
        .map(|(own, near)| own.or(near).unwrap_or(default))
        .collect()
}

/// The ISO 639-1 code of the language most of `text` is written in, or `None` when the detector
/// cannot tell for sure: no letters, a short or mixed text, a language without such a code. Reads
/// only the first [`TEXT_PREFIX_CHARS`] characters; never falls back to a default.
///
/// Kana: `ja`; Han without kana: `zh`. Cyrillic: the side with more of `і ї є ґ` or `ы э ъ ё`
/// unless the detector is sure of a third language (then `None`); with letters neither Russian
/// nor Ukrainian has (`ў ј љ …`) or a tie, the detector alone, never `ru` or `uk` in the first
/// case; with a letter that no Cyrillic language the detector knows has (Kazakh `ә қ ұ`, Mongolian
/// `ө ү`): `None`. Any other script: the detector when sure.
pub fn text_language(text: &str) -> Option<&'static str> {
    let prefix = text
        .char_indices()
        .nth(TEXT_PREFIX_CHARS)
        .map_or(text, |(end, _)| &text[..end]);
    let lang = match guess(prefix) {
        Guess::Known(Language::Ja) => Some(Lang::Jpn),
        Guess::Han => Some(Lang::Cmn),
        Guess::Known(Language::Ru | Language::Uk) | Guess::Cyrillic => cyrillic(prefix),
        Guess::Known(_) | Guess::Latin => sure(prefix),
        Guess::Unknown => None,
    }?;
    ISO_639_1
        .iter()
        .find(|(own, _)| *own == lang)
        .map(|&(_, code)| code)
}

/// The language of a mostly Cyrillic `text`, as [`text_language`] decides it.
fn cyrillic(text: &str) -> Option<Lang> {
    let sure = sure(text);
    let ours = |lang: &Lang| matches!(lang, Lang::Rus | Lang::Ukr);
    let others: Vec<char> = text
        .to_lowercase()
        .chars()
        .filter(|&c| other_cyrillic(c))
        .collect();
    if others.iter().any(|&c| !OTHER_KNOWN_CYRILLIC.contains(c)) {
        return None;
    }
    if !others.is_empty() {
        return sure.filter(|lang| !ours(lang));
    }
    let marked = match uk_over_ru(text) {
        Ordering::Greater => Lang::Ukr,
        Ordering::Less => Lang::Rus,
        Ordering::Equal => return sure,
    };
    match sure {
        Some(lang) if !ours(&lang) => None,
        _ => Some(marked),
    }
}

/// Whether the lower-case `c` is a letter of the Cyrillic blocks (U+0400–U+052F) that neither the
/// Russian alphabet (`а`–`я`, `ё`) nor the Ukrainian one (`і ї є ґ`) has.
fn other_cyrillic(c: char) -> bool {
    matches!(c, '\u{0400}'..='\u{052F}')
        && c.is_alphabetic()
        && !matches!(c, 'а'..='я' | 'ё' | 'і' | 'ї' | 'є' | 'ґ')
}

/// The detector's language for `text` when its confidence reaches [`LATIN_CONFIDENCE`].
fn sure(text: &str) -> Option<Lang> {
    whatlang::detect(text)
        .filter(|info| info.confidence() >= LATIN_CONFIDENCE)
        .map(|info| info.lang())
}

/// The count of Ukrainian marker letters in `text` against that of Russian ones.
fn uk_over_ru(text: &str) -> Ordering {
    let text = text.to_lowercase();
    let count = |letters: &str| text.chars().filter(|c| letters.contains(*c)).count();
    count(UK_LETTERS).cmp(&count(RU_LETTERS))
}

/// The language of a Latin `text` when the detector is sure of it: one of the seven Latin
/// languages, or Other.
fn latin(text: &str) -> Option<Language> {
    let found = sure(text)?;
    Some(
        LATIN
            .iter()
            .find(|(_, lang)| *lang == found)
            .map_or(Language::Other, |(language, _)| *language),
    )
}

/// The detector's guess for `text` among the seven Latin languages, sure or not.
pub(super) fn likely(text: &str) -> Option<Language> {
    let lang = Detector::with_allowlist(LATIN.iter().map(|&(_, lang)| lang).collect())
        .detect_lang(text)?;
    LATIN
        .iter()
        .find(|(_, own)| *own == lang)
        .map(|(language, _)| *language)
}

/// A Latin sentence the detector is not sure of. The assumed language is `default` when that is
/// Latin, else En. Under [`SHORT_WORDS`] words and without a digit: the assumed language. Else
/// the assumed language only when the detector, without the other six Latin languages, ranks it
/// first at any confidence, and, when it is not En, also wins against En alone by at least
/// [`OVER_ENGLISH`]; else Other.
fn unsure_latin(text: &str, default: Language) -> Language {
    let assumed = if default.latin() {
        default
    } else {
        Language::En
    };
    let digit = text.chars().any(|c| c.is_ascii_digit());
    if !digit && text.split_whitespace().count() < SHORT_WORDS {
        return assumed;
    }
    let (own, others): (Vec<_>, Vec<_>) =
        LATIN.iter().partition(|(language, _)| *language == assumed);
    let own = own.first().map(|&&(_, lang)| lang);
    let others = others.into_iter().map(|&(_, lang)| lang).collect();
    let first = Detector::with_denylist(others).detect_lang(text);
    if first.is_some() && first == own && over_english(text, assumed, OVER_ENGLISH) {
        assumed
    } else {
        Language::Other
    }
}

/// Whether `text` has more words that only English writes than words that only German writes.
pub(super) fn more_english_than_german(text: &str) -> bool {
    let text = text.to_lowercase();
    let count = |list: &[&str]| {
        text.split(|c: char| !c.is_alphabetic())
            .filter(|word| list.contains(word))
            .count()
    };
    count(ENGLISH_WORDS) > count(GERMAN_WORDS)
}

/// Whether `language` is En, or a Latin language that wins against En alone on `text` with a
/// confidence of at least `bar`; false for a language outside the seven.
pub(super) fn over_english(text: &str, language: Language, bar: f64) -> bool {
    beats(text, language, Language::En, bar)
}

/// Whether `language` is `rival`, or wins against `rival` alone on `text` with a confidence of at
/// least `bar`; false when either is outside the seven Latin languages.
pub(super) fn beats(text: &str, language: Language, rival: Language, bar: f64) -> bool {
    let code = |language: Language| {
        LATIN
            .iter()
            .find(|(other, _)| *other == language)
            .map(|&(_, lang)| lang)
    };
    let (Some(own), Some(other)) = (code(language), code(rival)) else {
        return false;
    };
    own == other
        || Detector::with_allowlist(vec![other, own])
            .detect(text)
            .is_some_and(|info| info.lang() == own && info.confidence() >= bar)
}

impl Language {
    /// One of the seven Latin languages.
    fn latin(self) -> bool {
        LATIN.iter().any(|(language, _)| *language == self)
    }
}

/// For each item, the value of the nearest other item before it that has one, else of the
/// nearest after it.
fn nearest<T: Copy>(values: &[Option<T>]) -> Vec<Option<T>> {
    let mut out = Vec::with_capacity(values.len());
    let mut last = None;
    for value in values {
        out.push(last);
        last = value.or(last);
    }
    let mut next = None;
    for (value, near) in values.iter().zip(&mut out).rev() {
        *near = near.or(next);
        next = value.or(next);
    }
    out
}

/// Whether `text` has more Latin letters than Cyrillic ones and is not mostly of another script.
pub(super) fn latin_script(text: &str) -> bool {
    matches!(guess(text), Guess::Latin)
}

/// Hiragana or katakana.
fn kana(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}')
}

/// A Han character (kanji), or the repeat mark `々`.
fn han(c: char) -> bool {
    matches!(
        c,
        '\u{3005}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{3FFFF}'
    )
}

fn latin_letter(c: char) -> bool {
    matches!(c, 'a'..='z' | 'A'..='Z' | '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}')
}

/// A letter of a script other than Latin ("я", "π", "ש"); Latin letters, their modifier and
/// phonetic forms, ligatures ("ﬁ"), full-width forms, "ª", "º", "µ", letter-like symbols and the
/// Greek "μ" and "Ω" (typed for micro and ohm: "50 μg", "5 Ω") are not. Styled Latin letters
/// (mathematical, circled: "𝐦", "Ⓜ") count as foreign.
pub(super) fn foreign_letter(c: char) -> bool {
    c.is_alphabetic()
        && !matches!(
            c,
            '\0'..='\u{02FF}'
                | '\u{1D00}'..='\u{1EFF}'
                | '\u{2070}'..='\u{218F}'
                | '\u{2C60}'..='\u{2C7F}'
                | '\u{A720}'..='\u{A7FF}'
                | '\u{AB30}'..='\u{AB6F}'
                | '\u{FB00}'..='\u{FB06}'
                | '\u{FF21}'..='\u{FF5A}'
                | 'μ'
                | 'Ω'
        )
}

fn guess(text: &str) -> Guess {
    let (mut cyrillic, mut latin, mut kanas, mut hans, mut other, mut uk, mut ru) =
        (0, 0, 0, 0, 0, 0, 0);
    for c in text.chars().flat_map(char::to_lowercase) {
        if UK_LETTERS.contains(c) {
            uk += 1;
        } else if RU_LETTERS.contains(c) {
            ru += 1;
        }
        if !c.is_alphabetic() {
            continue;
        }
        let weight = if wide(c) { WIDE_UNITS } else { 1 };
        if ('\u{0400}'..='\u{04FF}').contains(&c) {
            cyrillic += 1;
        } else if latin_letter(c) {
            latin += 1;
        } else if kana(c) {
            kanas += weight;
        } else if han(c) {
            hans += weight;
        } else {
            other += weight;
        }
    }
    let alphabets = latin.max(cyrillic);
    let east_asian = kanas + hans;
    if east_asian > alphabets && east_asian >= other {
        if kanas > 0 {
            Guess::Known(Language::Ja)
        } else {
            Guess::Han
        }
    } else if other > alphabets {
        Guess::Known(Language::Other)
    } else if latin > cyrillic {
        Guess::Latin
    } else if cyrillic == 0 {
        Guess::Unknown
    } else if uk > 0 {
        Guess::Known(Language::Uk)
    } else if ru > 0 {
        Guess::Known(Language::Ru)
    } else {
        Guess::Cyrillic
    }
}

#[cfg(test)]
mod corpus;

#[cfg(test)]
mod tests {
    use super::corpus::{
        CYRILLIC_SHORT, DIGITS_DE, DIGITS_EN, DIGITS_OTHER, LONG, PARAGRAPHS, SHORT,
    };
    use super::*;
    use Language::{De, En, Es, Fr, It, Ja, Other, Pt, Ru, Tr, Uk};

    fn langs(sentences: &[&str], default: Language) -> Vec<Language> {
        let sentences: Vec<String> = sentences.iter().map(|s| (*s).to_owned()).collect();
        resolve(&sentences, default)
    }

    /// The guess among the seven Latin languages only: Polish takes one of them.
    #[test]
    fn likely_guess() {
        let cases = [
            ("Wir fahren morgen mit dem Zug nach Hamburg.", Some(De)),
            ("We take the train to London tomorrow.", Some(En)),
            (
                "Sklep został otwarty w 2019 roku i szybko stał się popularny w okolicy.",
                Some(It),
            ),
            ("Jutro jedziemy pociągiem do Krakowa.", Some(Pt)),
            ("12 345", None),
            ("...", None),
            ("", None),
        ];
        for (text, expected) in cases {
            assert_eq!(likely(text), expected, "{text:?}");
        }
    }

    #[test]
    fn marker_letters() {
        let cases = [
            ("Привіт, як справи?", Uk),
            ("Ґанок", Uk),
            ("Её подъезд.", Ru),
            ("Это мы.", Ru),
            ("Hello there.", En),
            ("Мы используем Rust и cargo.", Ru),
            ("Ми використовуємо Rust і cargo.", Uk),
            ("We say «їжа» for food here.", En),
        ];
        for (text, expected) in cases {
            assert_eq!(langs(&[text], En), [expected], "{text}");
        }
    }

    #[test]
    fn unknown_takes_a_neighbour() {
        assert_eq!(langs(&["Это так.", "Вода."], Uk), [Ru, Ru]);
        assert_eq!(langs(&["Вода.", "Це є так."], Ru), [Uk, Uk]);
        assert_eq!(langs(&["Это.", "Вода.", "Їжа."], En), [Ru, Ru, Uk]);
        assert_eq!(langs(&["Hello.", "Вода.", "Это."], Uk), [En, Ru, Ru]);
        assert_eq!(langs(&["Hello.", "2026.", "Это."], Uk), [En, En, Ru]);
        assert_eq!(langs(&["2026.", "Hello."], Uk), [En, En]);
    }

    #[test]
    fn whole_text_then_default() {
        assert_eq!(langs(&["Вода.", "The word «їжа»."], Ru), [Uk, En]);
        assert_eq!(langs(&["Вода.", "Мама."], Uk), [Uk, Uk]);
        assert_eq!(langs(&["Вода."], Ru), [Ru]);
        assert_eq!(langs(&["2026."], En), [En]);
        assert_eq!(langs(&["Вода.", "42"], Ru), [Ru, Ru]);
        assert_eq!(langs(&["2026."], De), [De]);
        assert_eq!(langs(&[], De), []);
    }

    #[test]
    fn cyrillic_without_markers_takes_a_ru_or_uk_default() {
        let ru = "Команда проверила каждую страницу магазина и исправила ошибки в корзине.";
        let uk = "Хочу подякувати вам за допомогу та роботу.";
        let unmarked = [
            "Спасибо за помощь. Доставка завтра, 25 штук.",
            "Сервер упал в 3 часа ночи. Перезапуск занял 20 минут.",
        ];
        for text in [ru, uk, unmarked[0], unmarked[1]] {
            assert_eq!(langs(&[text], Ru), [Ru], "{text}");
            assert_eq!(langs(&[text], Uk), [Uk], "{text}");
        }
        let sentences = ["Сервер упал в 3 часа ночи.", "Перезапуск занял 20 минут."];
        assert_eq!(langs(&sentences, Ru), [Ru, Ru]);
        assert_eq!(langs(&sentences, Uk), [Uk, Uk]);
        assert_eq!(langs(&[ru, "Ще є."], Ru), [Uk, Uk]);
        assert_eq!(langs(&[uk, "The word «ы»."], Uk), [Ru, En]);
        assert_eq!(langs(&[unmarked[0], "Всё."], Uk), [Ru, Ru]);
    }

    #[test]
    fn cyrillic_without_markers_and_another_default_gives_ru() {
        let inputs = [
            "Спасибо за помощь. Доставка завтра, 25 штук.",
            "Сервер упал в 3 часа ночи. Перезапуск занял 20 минут.",
            "Хочу подякувати вам за допомогу та роботу.",
        ];
        for default in [En, De, Ja, Other] {
            for text in inputs {
                assert_eq!(langs(&[text], default), [Ru], "{text}");
            }
            assert_eq!(langs(&["2026.", inputs[0], "42"], default), [Ru, Ru, Ru]);
            assert_eq!(langs(&["Вода."], default), [Ru]);
            let uk = "Дякую вам і всім за допомогу.";
            assert_eq!(langs(&[uk], default), [Uk]);
            assert_eq!(langs(&[inputs[2], uk], default), [Uk, Uk]);
        }
    }

    #[test]
    fn scripts() {
        let cases: [(&[&str], Language, &[Language]); 10] = [
            (&["今日は晴れです。"], En, &[Ja]),
            (&["カタカナだけ"], Ru, &[Ja]),
            (&["ｶﾀｶﾅ"], Ru, &[Ja]),
            (&["東京都。", "今日は晴れです。"], En, &[Ja, Ja]),
            (&["今天天气很好。"], En, &[Other]),
            (&["今天天气很好。", "Hello there."], En, &[Other, En]),
            (&["Καλημέρα σας.", "Γεια."], En, &[Other, Other]),
            (&["안녕하세요.", "123."], Ru, &[Other, Other]),
            (&["مرحبا بالعالم"], En, &[Other]),
            (&["שלום עולם"], Uk, &[Other]),
        ];
        for (sentences, default, expected) in cases {
            assert_eq!(langs(sentences, default), expected, "{sentences:?}");
        }
    }

    #[test]
    fn mixed_scripts_in_a_sentence() {
        let cases = [
            ("We say ありがとうございます.", Ja),
            ("Слово «ありがとう» значит спасибо.", Ru),
            ("Settingsを開いてModulesをクリックしてください。", Ja),
            ("GitHubでPull Requestを作成します。", Ja),
            ("Rustのcargo buildを実行してください。", Ja),
            ("Settings를 열고 Modules를 클릭하세요.", Other),
            ("Ну и ладно ¯\\_(ツ)_/¯ Встреча в 15:30, приходи.", Ru),
            ("Сервер упал (ノಠ益ಠ)ノ彡┻━┻ Перезапуск через 5 минут.", Ru),
            (
                "Well, whatever ¯\\_(ツ)_/¯ The meeting is at 3:30 tomorrow.",
                En,
            ),
            ("Rustは速い言語です。", Ja),
            ("The sign 東 means east in this old map of the city.", En),
            ("Иероглиф 東 значит восток.", Ru),
            ("Το Rust είναι γλώσσα.", Other),
            ("Rust and Go are languages (λ).", En),
            ("Ab вг", Ru),
            ("Abc вг", En),
        ];
        for (text, expected) in cases {
            assert_eq!(langs(&[text], Ru), [expected], "{text}");
        }
    }

    #[test]
    fn wide_letters_weigh_three() {
        let with = |wide: &str, n: usize, letter: &str, letters: usize| {
            guess(&format!("{} {}", wide.repeat(n), letter.repeat(letters)))
        };
        for n in [1, 2, 5, 10] {
            assert!(matches!(with("ア", n, "a", 3 * n - 1), Guess::Known(Ja)));
            assert!(matches!(with("ア", n, "a", 3 * n), Guess::Latin));
            assert!(matches!(with("ア", n, "a", 3 * n + 1), Guess::Latin));
            assert!(matches!(with("ア", n, "д", 3 * n - 1), Guess::Known(Ja)));
            assert!(matches!(with("ア", n, "д", 3 * n), Guess::Cyrillic));
            assert!(matches!(with("東", n, "a", 3 * n - 1), Guess::Han));
            assert!(matches!(with("東", n, "a", 3 * n), Guess::Latin));
            assert!(matches!(with("한", n, "a", 3 * n - 1), Guess::Known(Other)));
            assert!(matches!(with("한", n, "a", 3 * n), Guess::Latin));
        }
        assert!(matches!(with("α", 2, "a", 1), Guess::Known(Other)));
        assert!(matches!(with("α", 2, "a", 2), Guess::Latin));
    }

    #[test]
    fn no_letters() {
        for default in [Ru, En, De, Ja, Other] {
            assert_eq!(langs(&["2026.", "42 %", "—"], default), [default; 3]);
        }
        assert_eq!(langs(&["今日は晴れです。", "2026。"], En), [Ja, Ja]);
        assert_eq!(langs(&["Γεια.", "42"], Ru), [Other, Other]);
    }

    /// The detector alone on each short sentence: right, wrong (another of the seven) and not
    /// sure or outside the seven, per language. Pinned, so a change of version or threshold shows.
    #[test]
    fn detector_on_short_sentences() {
        let mut table = Vec::new();
        for (language, sentences) in SHORT {
            let (mut right, mut wrong, mut other) = (0, 0, 0);
            for text in sentences {
                match latin(text) {
                    Some(found) if found == *language => right += 1,
                    Some(Other) | None => other += 1,
                    Some(_) => wrong += 1,
                }
            }
            table.push((*language, right, wrong, other));
        }
        assert_eq!(
            table,
            [
                (En, 6, 0, 4),
                (De, 5, 0, 5),
                (Es, 1, 0, 9),
                (Fr, 5, 0, 5),
                (It, 2, 0, 8),
                (Pt, 4, 0, 6),
                (Tr, 3, 0, 7),
            ]
        );
    }

    #[test]
    fn long_sentences_and_paragraphs_are_sure() {
        for (expected, text) in LONG.iter().chain(PARAGRAPHS) {
            assert_eq!(latin(text), Some(*expected), "{text}");
            for default in [En, De, Ru] {
                assert_eq!(langs(&[text], default), [*expected], "{text}");
            }
        }
    }

    #[test]
    fn short_sentences_take_the_selection() {
        for (expected, text) in PARAGRAPHS {
            let sentences: Vec<&str> = text.split_inclusive(". ").map(str::trim).collect();
            assert_eq!(sentences.len(), 3);
            for default in [En, Tr, Ru] {
                assert_eq!(langs(&sentences, default), [*expected; 3], "{text}");
            }
        }
        for (expected, sentences) in SHORT {
            assert_eq!(langs(sentences, Ru), [*expected; 10], "{expected:?}");
        }
    }

    /// Each short sentence alone, with its own language, En and Ru as the default: right, wrong
    /// (another of the seven) and Other. Pinned, so a change of version or rule shows.
    ///
    /// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
    #[test]
    fn short_sentences_alone() {
        let mut table = Vec::new();
        for default in [None, Some(En), Some(Ru)] {
            let (mut right, mut wrong, mut other) = (0, 0, 0);
            for (language, sentences) in SHORT {
                for text in sentences {
                    match langs(&[text], default.unwrap_or(*language))[0] {
                        found if found == *language => right += 1,
                        Other => other += 1,
                        _ => {
                            assert!(!text.contains(|c: char| c.is_ascii_digit()), "{text}");
                            wrong += 1;
                        }
                    }
                }
            }
            table.push((default, right, wrong, other));
        }
        assert_eq!(
            table,
            [
                (None, 61, 0, 9),
                (Some(En), 27, 24, 19),
                (Some(Ru), 27, 24, 19)
            ]
        );
    }

    /// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
    #[test]
    fn unsure_latin_falls_back() {
        assert_eq!(langs(&["Hello."], Tr), [Tr]);
        assert_eq!(langs(&["Hello."], Ru), [En]);
        assert_eq!(langs(&["Hello."], Ja), [En]);
        for text in [
            "I will call you back in about 10 minutes, after my next meeting.",
            "Click Settings, then Modules, then turn on Clipboard history 2 times.",
        ] {
            assert_eq!(latin(text), None, "{text}");
            assert_eq!(langs(&[text], En), [En], "{text}");
            assert_eq!(langs(&[text], Ru), [En], "{text}");
        }
        for text in [
            "Version 2 is out.",
            "We have 4 new users.",
            "Order 1234 shipped.",
        ] {
            assert_eq!(latin(text), None, "{text}");
            assert_eq!(langs(&[text], Ru), [En], "{text}");
        }
        for text in [
            "It costs 25 dollars.",
            "Call me at 5 pm.",
            "Chapter 5 starts here.",
            "Dr. Smith will see you at 10 am on Monday.",
        ] {
            assert_eq!(latin(text), None, "{text}");
            assert_eq!(langs(&[text], En), [Other], "{text}");
        }
        for text in [
            "Es kostet 25 Euro.",
            "Ik heb 3 boeken gekocht.",
            "Cuesta 25 euros.",
            "Stojí to 25 korun.",
            "Hoofdstuk 5 begint hier.",
            "Costa 25 euros al mes.",
            "Version 2 ist da.",
            "Tot morgen om 10 uur.",
        ] {
            assert_eq!(latin(text), None, "{text}");
            for default in [En, Ru, Uk] {
                assert_eq!(langs(&[text], default), [Other], "{text}");
            }
        }
        let seven = "Login, Logout, Settings, Profile, Dashboard, Export, Import.";
        let eight = "Login, Logout, Settings, Profile, Dashboard, Export, Import, Help.";
        assert_eq!((latin(seven), latin(eight)), (None, None));
        assert_eq!(langs(&[seven], De), [De]);
        assert_eq!(langs(&[eight], De), [Other]);
        let names = "Anna, Marco, Pierre, Hans, Jan, Olga, Mehmet, Sofia.";
        assert_eq!(latin(names), Some(Other));
        assert_eq!(langs(&[names], En), [Other]);
    }

    /// Each sentence with a digit alone, per default: how many of the English, German and other
    /// sentences take the default. Pinned, so a change of version or rule shows. A German default
    /// must not take English sentences, whose numbers it would say in German words.
    #[test]
    fn sentences_with_digits_per_default() {
        let mut table = Vec::new();
        for default in [En, De] {
            let count = |sentences: &[&str]| {
                sentences
                    .iter()
                    .filter(|text| langs(&[text], default) == [default])
                    .count()
            };
            table.push((
                default,
                count(&DIGITS_EN),
                count(&DIGITS_DE),
                count(&DIGITS_OTHER),
            ));
        }
        assert_eq!(table, [(En, 21, 0, 0), (De, 1, 30, 1)]);
        for text in [
            "I will call you back in about 10 minutes, after my next meeting.",
            "Buy 3, get 1 free.",
        ] {
            assert_eq!(latin(text), None, "{text}");
            assert_eq!(langs(&[text], De), [Other], "{text}");
            assert_eq!(langs(&[text], En), [En], "{text}");
        }
        assert_eq!(langs(&["Die Strecke ist 120 km lang."], De), [De]);
        assert_eq!(langs(&["Ruf mich um 5 an."], De), [De]);
    }

    #[test]
    fn mixed_selections() {
        let text = [
            "Мы обновили магазин.",
            "The release is on Tuesday.",
            "Всё готово.",
        ];
        assert_eq!(langs(&text, Ru), [Ru, En, Ru]);
        let (en, pl) = (PARAGRAPHS[0].1, PARAGRAPHS[7].1);
        assert_eq!(langs(&[en, pl], En), [En, Other]);
        assert_eq!(langs(&[PARAGRAPHS[1].1, en], En), [De, En]);
    }

    #[test]
    fn english_words_against_german_ones() {
        for (text, english) in [
            ("Turn left after 200 meters.", true),
            ("TURN LEFT AFTER 200 METERS!", true),
            ("Winner gets 500 dollars.", true),
            ("Die Firma Bed and Breakfast hat 20 Zimmer.", false),
            ("Der Film The 100.", false),
            ("Wir treffen uns after work um 18 Uhr.", false),
            ("Afterwork 18 Uhr.", false),
            ("Best in September 2026.", false),
            ("12 345", false),
            ("", false),
        ] {
            assert_eq!(more_english_than_german(text), english, "{text:?}");
        }
        for text in DIGITS_DE {
            assert!(!more_english_than_german(text), "{text}");
        }
    }

    /// Only letters of another script are foreign; Latin look-alikes and unit letters are not.
    #[test]
    fn foreign_letter_boundaries() {
        for c in [
            'ﬁ', 'Ｍ', 'ｍ', '\u{00B5}', '\u{03BC}', '\u{03A9}', '\u{2126}', 'Ⅻ', 'ñ', 'ß',
        ] {
            assert!(!foreign_letter(c), "{c:?}");
        }
        for c in ['π', 'ω', 'я', 'ש', '中', '𝐦', 'Ⓜ'] {
            assert!(foreign_letter(c), "{c:?}");
        }
    }

    const BULGARIAN: &str = "Магазинът отвори врати през 2019 година и бързо стана популярен в \
        квартала. Всеки ден идват много хора, които търсят хубав хляб. Собственикът казва, че \
        тайната е в доброто брашно. През лятото те отварят и малка градина отпред. Миналата \
        седмица там свири местен оркестър.";
    const SERBIAN: &str = "Продавница је отворена 2019. године и брзо је постала популарна у \
        крају. Сваког дана долази много људи који траже добар хлеб. Власник каже да је тајна у \
        добром брашну. Током лета отварају и малу башту испред. Прошле недеље је тамо свирао \
        локални оркестар.";
    const BELARUSIAN: &str = "Крама адкрылася ў 2019 годзе і хутка стала папулярнай у раёне. \
        Кожны дзень сюды прыходзіць шмат людзей, якія шукаюць добры хлеб. Уладальнік кажа, што \
        сакрэт у добрай муцэ. Улетку яны адкрываюць і маленькі сад перад крамай. На мінулым \
        тыдні там іграў мясцовы аркестр.";
    const RUSSIAN_QUOTING_UKRAINIAN: &str = "Мы долго спорили о том, как назвать новое кафе. В \
        итоге выбрали украинское слово «їжа», потому что оно короткое и звучит тепло. Хозяин \
        считает, что посетителям это понравится. Открытие назначено на следующую субботу.";

    fn iso(lang: Lang) -> &'static str {
        ISO_639_1.iter().find(|(own, _)| *own == lang).unwrap().1
    }

    /// The code of one of the seven Latin languages.
    fn latin_code(language: Language) -> &'static str {
        iso(LATIN.iter().find(|(own, _)| *own == language).unwrap().1)
    }

    #[test]
    fn text_language_of_long_sentences_and_paragraphs() {
        let mut others = ["pl", "nl", "pl", "nl", "sv"].into_iter();
        for (language, text) in LONG.iter().chain(PARAGRAPHS) {
            let expected = if *language == Other {
                others.next().unwrap()
            } else {
                latin_code(*language)
            };
            assert_eq!(text_language(text), Some(expected), "{text}");
        }
        assert_eq!(others.next(), None);
    }

    /// Short sentences: a sure answer is always right; how many are sure is pinned.
    #[test]
    fn text_language_of_short_sentences_is_never_wrong() {
        let latin = SHORT
            .iter()
            .map(|(language, sentences)| (latin_code(*language), sentences));
        let cyrillic = CYRILLIC_SHORT
            .iter()
            .map(|(code, sentences)| (*code, sentences));
        let mut table = Vec::new();
        for (code, sentences) in latin.chain(cyrillic) {
            let mut sure = 0;
            for text in sentences {
                if let Some(found) = text_language(text) {
                    assert_eq!(found, code, "{text}");
                    sure += 1;
                }
            }
            table.push((code, sure));
        }
        assert_eq!(
            table,
            [
                ("en", 6),
                ("de", 5),
                ("es", 1),
                ("fr", 5),
                ("it", 2),
                ("pt", 4),
                ("tr", 3),
                ("ru", 7),
                ("uk", 8),
            ]
        );
    }

    #[test]
    fn text_language_of_cyrillic() {
        let cases = [
            ("Отправь мне отчёт до пятницы.", Some("ru")),
            ("Надішли мені звіт до п'ятниці.", Some("uk")),
            (RUSSIAN_QUOTING_UKRAINIAN, Some("ru")),
            ("Мы используем Rust и cargo.", Some("ru")),
            ("Завтра будет солнечно.", None),
            (BULGARIAN, None),
            (SERBIAN, Some("sr")),
            (BELARUSIAN, Some("be")),
            ("Мъжът чете книга.", Some("ru")),
            (
                "Біз ертең Алматыға пойызбен барамыз, ол жерде қар жауып тұр.",
                None,
            ),
            (
                "Эртең биз Бишкекке поезд менен барабыз, ал жерде кар жаап жатат, күн суук.",
                None,
            ),
            (
                "Эртага биз Тошкентга поездда борамиз, у ерда қор ёғяпти, ҳаво совуқ.",
                None,
            ),
            (
                "Утре одиме во Скопје со воз, таму паѓа снег и ќе биде многу студено цел ден.",
                Some("mk"),
            ),
            (
                "Гэтая кніга называецца «Война и мир», яе напісаў вядомы рускі пісьменнік Талстой.",
                Some("be"),
            ),
            (
                "Гэты горад завецца Қарағанды, ён знаходзіцца далёка ад нашай вёскі.",
                None,
            ),
            (
                "Өнөөдөр бид Улаанбаатар руу галт тэргээр явна, тэнд цас орж байна.",
                None,
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(text_language(text), expected, "{text}");
        }
    }

    #[test]
    fn text_language_of_other_scripts_and_no_letters() {
        let cases = [
            ("Jutro jedziemy pociągiem do Krakowa.", Some("pl")),
            (
                "Το κατάστημα άνοιξε πέρυσι και έγινε γρήγορα δημοφιλές.",
                Some("el"),
            ),
            (
                "افتتح المتجر في العام الماضي وأصبح مشهورا بسرعة.",
                Some("ar"),
            ),
            ("明日は東京へ行きます。", Some("ja")),
            ("我们明天去北京。", Some("zh")),
            ("12 345", None),
            ("", None),
            ("— … —", None),
        ];
        for (text, expected) in cases {
            assert_eq!(text_language(text), expected, "{text}");
        }
    }

    #[test]
    fn text_language_reads_a_prefix() {
        let russian: String = "Ещё немного, и мы приедем. "
            .chars()
            .cycle()
            .take(TEXT_PREFIX_CHARS)
            .collect();
        let english: String = "We take the train to London tomorrow. "
            .chars()
            .cycle()
            .take(50_000)
            .collect();
        assert_eq!(text_language(&(russian.clone() + &english)), Some("ru"));
        assert_eq!(text_language(&format!("a{russian}")), Some("ru"));
        let split = format!("a{}", "ы".repeat(3 * TEXT_PREFIX_CHARS / 2));
        assert!(!split.is_char_boundary(TEXT_PREFIX_CHARS));
        assert_eq!(text_language(&split), Some("ru"));
        assert_eq!(text_language(&"😀".repeat(3 * TEXT_PREFIX_CHARS)), None);
    }

    #[test]
    fn iso_table() {
        for (lang, code) in ISO_639_1 {
            assert!(
                code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase()),
                "{lang:?}"
            );
            assert_eq!(
                ISO_639_1.iter().filter(|(own, _)| *own == lang).count(),
                1,
                "{lang:?}"
            );
        }
        assert_eq!(Lang::all().len(), ISO_639_1.len());
    }
}
