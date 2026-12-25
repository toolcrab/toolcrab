//! Finds a Cyrillic word typed in Latin letters and a Latin one typed in Cyrillic: `dogovor` and
//! `договор`. Russian and Ukrainian.

use std::{iter, mem};

use super::fold::is_separator;

/// Letters a query word needs to be looked for in the other script on its own.
const MIN_LETTERS: usize = 3;
/// Letters a query word needs before the short ones beside it are looked for: `lot no 7` is English.
const MIN_LEAD_LETTERS: usize = 4;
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
    /// How the texts are read; never [`Spelling::HardO`].
    spelling: Spelling,
    /// The forms of the word, of which a text must have one.
    forms: Vec<String>,
    /// The form if the last letter is the first half of a pair: that of `vozdukh` for `vozduk`.
    unfinished: Option<String>,
    /// One of fewer than [`MIN_LETTERS`] must be a whole word of the text.
    letters: usize,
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
        Self::of_any_length(word).filter(|word| !word.is_short())
    }

    /// For a word too short for [`Translit::new`]. It is found much too often on its own.
    pub fn short(word: &str) -> Option<Self> {
        Self::of_any_length(word).filter(|word| word.is_short())
    }

    fn is_short(&self) -> bool {
        self.letters < MIN_LETTERS
    }

    /// Whether a [`Translit::short`] word may be looked for beside this one.
    pub fn may_lead_short(&self) -> bool {
        self.letters >= MIN_LEAD_LETTERS
    }

    fn of_any_length(word: &str) -> Option<Self> {
        let script = word.chars().find_map(Script::of)?;
        let mut letters = 0;
        for c in word.chars().filter(|c| !is_apostrophe(*c)) {
            if Script::of(c) == Some(script) {
                letters += 1;
            } else if c.is_alphabetic() {
                return None;
            }
        }
        // A form of 1 or 2 letters is that of longer words too: `ooo` would be `o`.
        let min_form = MIN_LETTERS.min(letters);
        let mut form = Form::of(word, Spelling::Usual);
        if form.letters.len() < MIN_LETTERS || letters < MIN_LETTERS {
            form = Form::of(word, Spelling::Apart);
        }
        if form.letters.len() < min_form {
            return None;
        }
        let spelling = form.spelling;
        let first = form.letters.chars().next();
        let may_be_first = |c: &char| {
            let alone = Form::of(c.encode_utf8(&mut [0; 4]), spelling);
            let alone = alone.letters.chars().next();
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
        let hard = form
            .has_soft_o
            .then(|| Form::of(word, Spelling::HardO).letters);
        let unfinished = (script == Script::Latin && spelling == Spelling::Usual)
            .then(|| unfinished(&form))
            .flatten();
        Some(Self {
            script,
            spelling,
            forms: iter::once(form.letters).chain(hard).collect(),
            unfinished,
            letters,
            firsts,
        })
    }

    /// Whether the folded `text` is this word in the other script, and nothing else.
    pub fn is_whole(&self, text: &str) -> bool {
        Self::of_any_length(text).is_some_and(|text| {
            text.script != self.script && text.forms.iter().any(|form| self.forms.contains(form))
        })
    }

    /// Tells `found` where the folded `text` has a run of letters of the other script that starts
    /// with this word.
    pub fn starts_in(&self, text: &str, mut found: impl FnMut(usize)) {
        // By bytes and with one branch in the loop, which is much faster than by letters.
        let mut form = Form::new(self.spelling);
        let mut inside = false;
        match self.script {
            Script::Cyrillic => {
                for (at, byte) in text.bytes().enumerate() {
                    let is_letter = byte.is_ascii_lowercase();
                    let is_first = self.firsts & bit(byte.into()) != 0;
                    if is_letter & !inside & is_first && self.starts(text, at, &mut form) {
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
                    if is_letter & !inside & is_first && self.starts(text, at - 1, &mut form) {
                        found(at - 1);
                    }
                    inside = is_letter | (inside & (byte & 0xFE == 0xD0));
                    lead = byte;
                }
            }
        }
    }

    /// Whether the letters of the other script from `at` in `text` on are this word or, for one of
    /// [`MIN_PREFIX_LETTERS`], start with it. `form` is room to work in.
    fn starts(&self, text: &str, at: usize, form: &mut Form) -> bool {
        self.forms.iter().chain(&self.unfinished).any(|word| {
            form.restart(self.spelling);
            self.starts_as(word, text, at, form)
                || form.has_soft_o && {
                    form.restart(Spelling::HardO);
                    self.starts_as(word, text, at, form)
                }
        })
    }

    /// [`Translit::starts`] for one form of the word and one [`Spelling`] of the text.
    fn starts_as(&self, word: &str, text: &str, at: usize, form: &mut Form) -> bool {
        let (before, text) = text.split_at(at);
        let is_apart = self.spelling == Spelling::Apart;
        if is_apart && !(before.is_empty() || before.ends_with(is_separator)) {
            return false;
        }
        let may_go_on = !is_apart && word.len() >= MIN_PREFIX_LETTERS;
        // An `i` typed last is not the first half of `ya` or `yu`, but for an ending like `-aya`.
        let ends_open = word.strip_suffix('i').is_none_or(|start| {
            self.script == Script::Latin && start.ends_with(['a', 'e', 'o', 'u'])
        });
        let may_have_number = !self.is_short()
            && !before.ends_with(|c: char| c.is_ascii_digit())
            && !word.ends_with(|c: char| c.is_ascii_digit());
        let mut next = None;
        for (at, c) in text.char_indices() {
            if is_apostrophe(c) {
                // `ivan's` is also `ivan`.
                if self.script == Script::Cyrillic && form.letters == word {
                    return true;
                }
                continue;
            }
            if is_separator(c)
                || c.is_alphabetic() && Script::of(c).is_none_or(|s| s == self.script)
            {
                next = Some(c);
                break;
            }
            if may_have_number && c.is_ascii_digit() && form.letters == word {
                // With more after the number it is likely a piece of a random name.
                let rest = text[at..].trim_start_matches(|c: char| c.is_ascii_digit());
                return rest.is_empty() || rest.starts_with(is_separator);
            }
            form.push(c);
            let form = form.letters.as_bytes();
            let word = word.as_bytes();
            if may_go_on && (form == word || form.starts_with(word) && ends_open) {
                return true;
            }
            // A later letter changes no more than the last two.
            if !word.starts_with(&form[..form.len().saturating_sub(2)]) {
                return false;
            }
        }
        form.letters == word && (!self.is_short() || next.is_none_or(is_separator))
    }
}

/// The form of a Latin word typed one letter further, when that letter would change the last one.
fn unfinished(form: &Form) -> Option<String> {
    let mut last = form.letters.chars().rev();
    let next = match last.next()? {
        // `skh` would read as `sh`, `zkh` as `zh` and `ckh` as `ch`.
        'k' if matches!(last.next(), Some('s' | 'z' | 'c')) => return None,
        'k' | 'c' => 'h',
        't' => 's',
        'i' => 'e',
        _ => return None,
    };
    let mut longer = form.letters.clone();
    push_latin(&mut longer, next);
    (MIN_PREFIX_LETTERS..=form.letters.len())
        .contains(&longer.len())
        .then_some(longer)
}

/// Whether `c` only parts letters of one word, as in `Комп'ютер` and `pis'mo`.
pub fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '’' | 'ʼ')
}

/// How letters are brought to a [`Form`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spelling {
    /// All usual spellings of a word have one form; `ьо` is `yo`.
    Usual,
    /// As `Usual`, but `ьо` is `o`: `batalon`.
    HardO,
    /// Each letter for itself: `fio` is not `fe`.
    Apart,
}

/// A word in the letters that both scripts are compared in.
struct Form {
    letters: String,
    spelling: Spelling,
    is_soft: bool,
    /// Whether a `ьо` was read as `yo`.
    has_soft_o: bool,
}

impl Form {
    fn new(spelling: Spelling) -> Self {
        Self {
            letters: String::new(),
            spelling,
            is_soft: false,
            has_soft_o: false,
        }
    }

    fn of(word: &str, spelling: Spelling) -> Self {
        let mut form = Self::new(spelling);
        word.chars()
            .filter(|c| !is_apostrophe(*c))
            .for_each(|c| form.push(c));
        form
    }

    /// Empties it and keeps its memory.
    fn restart(&mut self, spelling: Spelling) {
        self.letters.clear();
        self.spelling = spelling;
        self.is_soft = false;
        self.has_soft_o = false;
    }

    /// Adds a folded letter.
    fn push(&mut self, c: char) {
        let was_soft = mem::replace(&mut self.is_soft, c == 'ь');
        if was_soft && c == 'о' && self.spelling == Spelling::Usual {
            self.has_soft_o = true;
            push_latin(&mut self.letters, 'y');
        }
        let push = match self.spelling {
            Spelling::Apart => push_apart,
            Spelling::Usual | Spelling::HardO => push_latin,
        };
        match latin(c) {
            Some(letters) => letters.chars().for_each(|c| push(&mut self.letters, c)),
            None => push(&mut self.letters, c),
        }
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

/// `y` and `j` are `i`, `g` is `h`, `w` is `v`, `q` is `k` and `x` is `ks`.
fn push_apart(form: &mut String, c: char) {
    match c {
        'x' => form.push_str("ks"),
        c => form.push(one_sound(c)),
    }
}

fn one_sound(c: char) -> char {
    match c {
        'y' | 'j' => 'i',
        'g' => 'h',
        'w' => 'v',
        'q' => 'k',
        c => c,
    }
}

/// As [`push_apart`], and `kh` is `h`; `ts` is `c`; `sch` and `shch` are `sh`; `ye` and `yo` are `e`; a double letter is a single one,
/// but for the first `i`: `июля` is not `юля`.
fn push_latin(form: &mut String, c: char) {
    let c = match c {
        'x' => {
            push_latin(form, 'k');
            's'
        }
        c => one_sound(c),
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
            ("Бульон", &["bulyon", "bulion", "bul'on", "bulon"]),
            ("Батальон", &["batalyon", "batalion", "batalon"]),
            ("Павильон", &["pavilion", "pavilyon", "pavil'on"]),
            ("Сьогодні", &["syohodni", "siohodni", "sohodni"]),
        ] {
            for spelling in spellings {
                assert!(finds(spelling, cyrillic), "{spelling} in {cyrillic}");
                assert!(finds(cyrillic, spelling), "{cyrillic} in {spelling}");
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
            let forms = [query, text].map(|word| Translit::new(word).unwrap().forms);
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
