//! The language of each sentence, by its letters.

/// A language the text is spoken in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Ru,
    Uk,
    En,
}

/// What a sentence's letters say.
#[derive(Clone, Copy)]
enum Guess {
    Known(Language),
    /// Cyrillic without a letter only Russian or only Ukrainian has.
    Cyrillic,
    /// No letters.
    Unknown,
}

const UK_LETTERS: &str = "іїєґ";
const RU_LETTERS: &str = "ыэъё";

/// The language of each of `sentences`. More Latin than Cyrillic letters: En; else `і ї є ґ`: Uk;
/// else `ы э ъ ё`: Ru. Cyrillic without these takes the nearest sentence in Ru or Uk (earlier
/// first), else the side with more of these letters over the whole text, else `default`. A
/// sentence without letters takes the nearest decided sentence, else `default`.
pub(super) fn resolve(sentences: &[String], default: Language) -> Vec<Language> {
    let guesses: Vec<Guess> = sentences.iter().map(|text| guess(text)).collect();
    let whole = {
        let all: String = sentences.concat().to_lowercase();
        let uk = all.chars().filter(|c| UK_LETTERS.contains(*c)).count();
        let ru = all.chars().filter(|c| RU_LETTERS.contains(*c)).count();
        match uk.cmp(&ru) {
            std::cmp::Ordering::Greater => Some(Language::Uk),
            std::cmp::Ordering::Less => Some(Language::Ru),
            std::cmp::Ordering::Equal => None,
        }
    };
    let ru_uk: Vec<Option<Language>> = guesses
        .iter()
        .map(|guess| match guess {
            Guess::Known(language @ (Language::Ru | Language::Uk)) => Some(*language),
            _ => None,
        })
        .collect();
    let decided: Vec<Option<Language>> = guesses
        .iter()
        .zip(nearest(&ru_uk))
        .map(|(guess, near)| match guess {
            Guess::Known(language) => Some(*language),
            Guess::Cyrillic => Some(near.or(whole).unwrap_or(default)),
            Guess::Unknown => None,
        })
        .collect();
    decided
        .iter()
        .zip(nearest(&decided))
        .map(|(own, near)| own.or(near).unwrap_or(default))
        .collect()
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

fn guess(text: &str) -> Guess {
    let (mut cyrillic, mut latin, mut uk, mut ru) = (0, 0, 0, 0);
    for c in text.chars().flat_map(char::to_lowercase) {
        if UK_LETTERS.contains(c) {
            uk += 1;
        } else if RU_LETTERS.contains(c) {
            ru += 1;
        }
        if ('\u{0400}'..='\u{04FF}').contains(&c) {
            cyrillic += 1;
        } else if c.is_alphabetic() {
            latin += 1;
        }
    }
    if latin > cyrillic {
        Guess::Known(Language::En)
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
mod tests {
    use super::*;
    use Language::{En, Ru, Uk};

    fn langs(sentences: &[&str], default: Language) -> Vec<Language> {
        let sentences: Vec<String> = sentences.iter().map(|s| (*s).to_owned()).collect();
        resolve(&sentences, default)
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
        // Earlier first.
        assert_eq!(langs(&["Это.", "Вода.", "Їжа."], En), [Ru, Ru, Uk]);
        // English is not a Cyrillic neighbour.
        assert_eq!(langs(&["Hello.", "Вода.", "Это."], Uk), [En, Ru, Ru]);
        // No letters: any decided neighbour.
        assert_eq!(langs(&["Hello.", "2026.", "Это."], Uk), [En, En, Ru]);
        assert_eq!(langs(&["2026.", "Hello."], Uk), [En, En]);
    }

    #[test]
    fn whole_text_then_default() {
        // Only an English sentence holds a Ukrainian letter.
        assert_eq!(langs(&["Вода.", "The word «їжа»."], Ru), [Uk, En]);
        assert_eq!(langs(&["Вода.", "Мама."], Uk), [Uk, Uk]);
        assert_eq!(langs(&["Вода."], Ru), [Ru]);
        assert_eq!(langs(&["2026."], En), [En]);
        assert_eq!(langs(&["Вода.", "42"], Ru), [Ru, Ru]);
    }
}
