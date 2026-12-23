//! Finds a Cyrillic word typed in Latin letters and a Latin one typed in Cyrillic: `dogovor` and
//! `договор`. Russian and Ukrainian.

use super::fold::is_separator;

/// Letters a query word needs to be looked for in the other script, and letters its form needs.
const MIN_LETTERS: usize = 3;
/// Letters the form of a query word needs to find words that only start with it.
const MIN_PREFIX_LETTERS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Cyrillic,
}

impl Script {
    /// The script of a folded letter; `None` for what is no letter and for a letter that no
    /// spelling is known for.
    fn of(c: char) -> Option<Self> {
        match c {
            'a'..='z' => Some(Self::Latin),
            'а'..='я' | 'є' | 'і' | 'ї' => Some(Self::Cyrillic),
            _ => None,
        }
    }
}

/// A folded query word made ready to be looked for in texts of the other script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translit {
    script: Script,
    /// See [`push`].
    form: String,
    /// The [`bit`]s of the letters of the other script that this word can start with there.
    firsts: u64,
}

/// A bit of its own for each letter within one script.
fn bit(c: char) -> u64 {
    1 << (c as u32 % 64)
}

impl Translit {
    /// `None` for a word that is too short or has letters of more than one script.
    pub fn new(word: &str) -> Option<Self> {
        let script = word.chars().find_map(Script::of)?;
        let mut form = String::new();
        let mut letters = 0;
        for c in word.chars() {
            if Script::of(c) == Some(script) {
                letters += 1;
            } else if c.is_alphabetic() {
                return None;
            }
            push(&mut form, c);
        }
        if letters < MIN_LETTERS || form.len() < MIN_LETTERS {
            return None;
        }
        let first = form.chars().next();
        let may_be_first = |c: &char| {
            let mut alone = String::new();
            push(&mut alone, *c);
            let alone = alone.chars().next();
            // The second letter can still change the first one.
            alone == first
                || matches!(
                    (alone, first),
                    (Some('k'), Some('h')) | (Some('t'), Some('c')) | (Some('i'), Some('e'))
                )
        };
        let firsts = ('a'..='z')
            .chain('а'..='ї')
            .filter(|c| Script::of(*c).is_some_and(|other| other != script))
            .filter(may_be_first)
            .fold(0, |firsts, c| firsts | bit(c));
        Some(Self {
            script,
            form,
            firsts,
        })
    }

    /// Whether the folded `text` is this word in the other script, and nothing else.
    pub fn is_whole(&self, text: &str) -> bool {
        Self::new(text).is_some_and(|text| text.script != self.script && text.form == self.form)
    }

    /// Tells `found` where the folded `text` has a run of letters of the other script that starts
    /// with this word.
    pub fn starts_in(&self, text: &str, mut found: impl FnMut(usize)) {
        // By bytes and with one branch in the loop, which is much faster than by letters.
        let mut form = String::new();
        let mut inside = false;
        match self.script {
            Script::Cyrillic => {
                for (at, byte) in text.bytes().enumerate() {
                    let is_letter = byte.is_ascii_lowercase();
                    let is_first = self.firsts & bit(byte.into()) != 0;
                    if is_letter & !inside & is_first
                        && self.starts(&text[at..], Script::Latin, &mut form)
                    {
                        found(at);
                    }
                    inside = is_letter;
                }
            }
            Script::Latin if text.is_ascii() => {}
            Script::Latin => {
                // A small Cyrillic letter is 0xD0 or 0xD1 and a byte that ends in the same six
                // bits as the letter.
                let mut lead = 0;
                for (at, byte) in text.bytes().enumerate() {
                    let is_letter = lead & 0xFE == 0xD0;
                    let is_first = self.firsts & bit(byte.into()) != 0;
                    if is_letter & !inside & is_first
                        && self.starts(&text[at - 1..], Script::Cyrillic, &mut form)
                    {
                        found(at - 1);
                    }
                    inside = is_letter | (inside & (byte & 0xFE == 0xD0));
                    lead = byte;
                }
            }
        }
    }

    /// Whether the letters of `script` that `text` begins with are this word or, for one of
    /// [`MIN_PREFIX_LETTERS`], start with it. `form` is room to work in.
    fn starts(&self, text: &str, script: Script, form: &mut String) -> bool {
        let word = self.form.as_bytes();
        let may_go_on = word.len() >= MIN_PREFIX_LETTERS;
        form.clear();
        for c in text.chars() {
            if script == Script::Cyrillic && matches!(c, '\'' | '’' | 'ʼ') {
                continue;
            }
            if is_separator(c) || c.is_alphabetic() && Script::of(c) != Some(script) {
                break;
            }
            push(form, c);
            let form = form.as_bytes();
            // An `i` typed last is not the first half of `ya` or `yu`.
            if may_go_on && (form == word || form.starts_with(word) && !word.ends_with(b"i")) {
                return true;
            }
            // A later letter changes no more than the last two.
            if !word.starts_with(&form[..form.len().saturating_sub(2)]) {
                return false;
            }
        }
        form.as_bytes() == word
    }
}

/// The usual Latin spelling of a folded Cyrillic letter; one of several, as [`push_latin`] brings
/// them together.
fn latin(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'д' => "d",
        'е' | 'э' => "e",
        'ж' => "zh",
        'з' => "z",
        'и' | 'і' | 'й' | 'ы' => "i",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ъ' | 'ь' => "",
        'ю' => "yu",
        'я' => "ya",
        'є' => "ye",
        'ї' => "yi",
        _ => return None,
    })
}

/// Adds a folded letter to a form in which all usual spellings of a word are the same.
fn push(form: &mut String, c: char) {
    match latin(c) {
        Some(letters) => letters.chars().for_each(|c| push_latin(form, c)),
        None => push_latin(form, c),
    }
}

/// `y` and `j` are `i`; `g` and `kh` are `h`; `ts` is `c`; `sch` and `shch` are `sh`;
/// `x` is `ks`; `ye` and `yo` are `e`; a double letter is a single one,
/// but for the first `i`: `июля` is not `юля`.
fn push_latin(form: &mut String, c: char) {
    let c = match c {
        'y' | 'j' => 'i',
        'g' => 'h',
        'w' => 'v',
        'q' => 'k',
        'x' => {
            push_latin(form, 'k');
            's'
        }
        c => c,
    };
    let joined = match (form.chars().next_back(), c) {
        (Some(last), c) if last == c && c.is_ascii_lowercase() && form != "i" => return,
        (Some('k'), 'h') => 'h',
        (Some('t'), 's') => 'c',
        (Some('i'), 'e' | 'o') => 'e',
        (Some('c'), 'h') if form.ends_with("sc") || form.ends_with("shc") => 'h',
        _ => {
            form.push(c);
            return;
        }
    };
    form.pop();
    push_latin(form, joined);
}

#[cfg(test)]
mod tests {
    use super::super::fold::fold;
    use super::*;

    /// Whether `query` is, or starts, a word of `text` in the other script.
    fn finds(query: &str, text: &str) -> bool {
        let mut found = false;
        if let Some(query) = Translit::new(&fold(query)) {
            query.starts_in(&fold(text), |_| found = true);
        }
        found
    }

    #[test]
    fn usual_spellings_find_the_word_and_the_other_way_round() {
        for (cyrillic, spellings) in [
            ("Договор", &["dogovor", "DOGOVOR", "dohovor"][..]),
            ("Харків", &["kharkiv", "harkiv"]),
            ("Гривня", &["hryvnia", "hryvnya", "grivnya", "gryvnja"]),
            ("Юлия", &["yuliya", "yulia", "iuliia", "julia", "julija"]),
            ("Борщ", &["borshch", "borsch", "borsh"]),
            ("Щастя", &["shchastya", "schastia", "shchastja"]),
            ("Счёт", &["schet", "schyot"]),
            ("Отчёт", &["otchet", "otchyot", "otchjot"]),
            ("Цветы", &["tsvety", "cvety", "tsveti"]),
            ("Детский", &["detskiy", "detskij", "detsky", "detski"]),
            ("Письмо", &["pismo", "pysmo"]),
            ("Объявление", &["obyavlenie", "obiavlenie", "objavlenije"]),
            ("Подъезд", &["podezd", "podyezd"]),
            ("Дмитрий", &["dmitriy", "dmitry", "dmitrii", "dmitri"]),
            ("Соловьёв", &["solovyov", "solovyev", "soloviev", "solovev"]),
            ("Этаж", &["etazh"]),
            ("Мышь", &["mysh", "mish"]),
            ("Їжак", &["yizhak", "jizhak"]),
            ("Євген", &["yevhen", "ievgen", "evgen"]),
            ("Ґанок", &["ganok", "hanok"]),
            ("Комп'ютер", &["kompyuter", "kompiuter"]),
            ("Сім’я", &["simya", "simia"]),
            ("Анна", &["anna", "ana"]),
            ("Максим", &["maksim", "maksym", "maxim"]),
            ("И\u{306}огурт", &["yogurt", "jogurt", "iohurt"]),
        ] {
            for spelling in spellings {
                assert!(finds(spelling, cyrillic), "{spelling} in {cyrillic}");
                // The user's own `'` splits the typed word.
                if !cyrillic.contains(['\'', '’']) {
                    assert!(finds(cyrillic, spelling), "{cyrillic} in {spelling}");
                }
            }
        }
    }

    #[test]
    fn different_words_stay_different() {
        for (query, text) in [
            ("iyul", "Юля"),
            ("yuliya", "июля"),
            ("otchet", "отсчёт"),
            ("dogovor", "доктор"),
            ("sok", "шок"),
            ("zaba", "жаба"),
        ] {
            assert!(!finds(query, text), "{query} in {text}");
        }
    }

    #[test]
    fn one_script_never_matches_itself() {
        // Each pair has one form.
        for (query, text) in [
            ("yulia", "iulia"),
            ("kharkiv", "harkiv"),
            ("tsar", "car"),
            ("счет", "щет"),
            ("детский", "децкий"),
            ("мир", "мыр"),
        ] {
            let forms = [query, text].map(|word| Translit::new(word).unwrap().form);
            assert_eq!(forms[0], forms[1]);
            for (query, text) in [(query, text), (text, query), (query, query)] {
                assert!(!finds(query, text), "{query} in {text}");
            }
        }
    }

    #[test]
    fn a_short_word_must_be_whole_or_is_not_looked_for() {
        for (query, text, found) in [
            ("da", "да", false),
            ("да", "da", false),
            ("щи", "shchi", false),
            ("mir", "мир", true),
            ("mir", "Мир.txt", true),
            ("mir", "мираж", false),
            ("парк", "park_2024", true),
            ("парк", "parking", false),
            ("dogov", "договор", false),
            ("dogovo", "договор", true),
            ("догово", "dogovor", true),
        ] {
            assert_eq!(finds(query, text), found, "{query} in {text}");
        }
    }

    #[test]
    fn a_last_i_is_not_half_a_letter() {
        assert!(!finds("pottery", "потерять"));
        assert!(finds("istoriy", "история"));
        assert!(finds("istoriya", "история"));
    }

    #[test]
    fn only_letters_of_the_other_script_count() {
        for (query, text, found) in [
            ("otchet", "videoотчёт", true),
            ("otchet", "2024отчёт.pdf", true),
            ("otchet2024", "отчёт2024", true),
            ("отчет", "мой otchet.pdf", true),
            ("отчет", "отчotchet", true),
            ("otchet", "отchet", false),
            ("отчет", "otчет", false),
            ("отchet", "otchet", false),
            ("отchet", "отчет", false),
            ("dogovor", "дог.овор", false),
            ("dogovor", "мойдоговор", false),
            ("dogovor", "ђоговор", false),
            ("δογοβορ", "dogovor", false),
        ] {
            assert_eq!(finds(query, text), found, "{query} in {text}");
        }
    }
}
