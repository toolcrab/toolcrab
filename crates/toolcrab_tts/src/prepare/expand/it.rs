//! Italian words for numbers, units and short forms: a decimal comma, dots between digit groups
//! ("1.250,50"). The rules are those of [`romance`] over the tables here; every number word comes
//! from CLDR, except the ordinals 1–10 of the table (`spellout-numbering` for a bare number, a
//! day, a digit and "per cento", `spellout-numbering-year` for a year, the same words in Italian,
//! `spellout-cardinal-masculine` / `-feminine` before a unit or a currency: "un euro", "una
//! sterlina"; `-feminine` for a time's hour; never the masculine set for a year, "duemilaun").
//!
//! Invariants:
//! - Words go only into Italian-evident text: Italian has a join table, so the evidence rule of
//!   [`mod@crate::prepare`] holds for it (Italian must beat each of its rivals alone: English,
//!   German, Spanish, French and Portuguese). A sentence without a number needs no evidence, so its
//!   short forms are said; a sentence with a number that is not evident goes as written whole.
//! - Only 1 depends on the gender of the noun it counts ("un / uno / una"); 21, 31, 1.001 … take
//!   the bare number's "ventuno", "milleuno", right for both genders, and hundreds and "mila" carry
//!   none. So a lone 1 stays as written before an ordinary word and alone ("1 sorella"); it is said
//!   where the token fixes the gender: a currency, a unit or scale of the tables, "%" ("uno per
//!   cento"), a day ("primo"), a time, an ordinal mark. A decimal whose whole part is 1 stays as
//!   written alone and before a feminine noun ("1,5", "1,5 h"). Italian elides "una" before a vowel
//!   ("un'ora", "all'una"), so a lone 1 before the hour noun ("1 h", "1 ora") and a time at hour 1
//!   ("alle 1:00", "alle 1 h") stay as written.
//! - Years 1900–2099 where a year stands stay as written: the model reads them itself, and its
//!   reading of long joined words ("duemilaventisei") was garbled. Older years are said. The ends
//!   of a range of years follow the same rule ("1990 a 1995").
//! - "il" and the prepositions joined with it elide before a number whose words start with a vowel
//!   ("l'otto dicembre", "dall'undici per cento"); "la" does not ("la otto").
//! - "mila" after 2–999, glued or after a space, is one word with the number ("ventunmila").
//! - `None` from the CLDR rules leaves the token as written.
//! - Ten digits in groups of 2–4 starting with 3 or 0 are a phone; in one run, grouped like
//!   thousands or with a word that may be a noun after them, only after "+39" or a cue word
//!   ([`PHONE_CUES`], [`DOUBTFUL_PHONE_CUES`]), as [`Phone`] says; with a unit, a currency or a scale
//!   word after them they are an amount.
//! - `H:MM` is a time only with a cue ([`TIME_BEFORE`], [`TIME_AFTER`], "dalle … alle …") or a
//!   two-digit hour, never with a ratio or score word ([`RATIOS`]) among the three words before it;
//!   `H.MM` only right after a word of [`TIME_BEFORE`] ("alle 21.00").
//!
//! Words chosen: decimals "tre virgola cinque" (1–2 decimals with no leading zero as a number, more
//! or a leading zero digit by digit); money "dodici euro e cinquanta"; ranges "tre a cinque giorni";
//! times on the 24-hour clock, "diciotto e trenta", "ventuno"; a date "otto dicembre 2026", day 1
//! "primo"; ordinals 1–10 by "º" (masculine, glued, before a word that may be a noun or after a
//! masculine singular article, "al 3º", "l'8º") and "ª" (feminine) only.
//! As written: the gender case above, years 1900–2099 where a year stands, a number with "°" (a
//! degree sign, never an ordinal mark: "3° piano", "3.°", "5° C"; "5°C" and "5 °C" are degrees),
//! the hour mark with spaced minutes or before the hour noun ("alle 18 h 30", "alle 21 h ore"),
//! "º" with neither a noun after it nor such an article before it ("3º", "arrivato 1º", "ai 5º":
//! may be a degree sign), before a word that may show degrees ("5º stasera") or before "C" or a
//! unit ("5º C"), a number after an elided article when its words start with a consonant
//! ("dell'1 maggio"), Roman numerals ("XXI secolo", "Carlo III": no CLDR ordinal words), ordinals
//! from 11.
//! Known ceilings: ARCHITECTURE.md §8.

use super::super::split::Joins;
use super::Gender::{F, M, N};
use super::ShortKind::{Lead, Number, Plain};
use super::romance::{self, Marks, Phone, Romance, Time, cardinal, forms, phrase, plain_ordinal};
use super::{
    Case, Found, Kind, Lang, Language, Latin, Noun, Phrase, Run, Said, Shape, Short, Token, Value,
    Words, after_hyphened_word, capitalised, is, money, noun, noun_at, said_once, shape, short,
    written,
};

const CENT: Noun = noun(&[], forms("centesimo", "centesimi"), M);
const PENNY: Noun = noun(&[], forms("penny", "pence"), M);

static UNITS: [Noun; 20] = [
    noun(&["%"], ["per cento"; 4], N),
    noun(&["km/h"], forms("chilometro orario", "chilometri orari"), M),
    noun(
        &["km²"],
        forms("chilometro quadrato", "chilometri quadrati"),
        M,
    ),
    noun(&["m²"], forms("metro quadrato", "metri quadrati"), M),
    noun(&["m³"], forms("metro cubo", "metri cubi"), M),
    noun(&["km"], forms("chilometro", "chilometri"), M),
    noun(&["cm"], forms("centimetro", "centimetri"), M),
    noun(&["mm"], forms("millimetro", "millimetri"), M),
    noun(&["m"], forms("metro", "metri"), M),
    noun(&["kg"], forms("chilo", "chili"), M),
    noun(&["g"], forms("grammo", "grammi"), M),
    noun(&["ml"], forms("millilitro", "millilitri"), M),
    noun(&["l"], forms("litro", "litri"), M),
    noun(&["°C", "ºC", "º C"], forms("grado", "gradi"), M),
    noun(&["h"], forms("ora", "ore"), F),
    noun(&["min"], forms("minuto", "minuti"), M),
    noun(&["s"], forms("secondo", "secondi"), M),
    money(&["€", "EUR"], forms("euro", "euro"), M, &CENT),
    money(&["$", "USD"], forms("dollaro", "dollari"), M, &CENT),
    money(&["£", "GBP"], forms("sterlina", "sterline"), F, &PENNY),
];

static SCALES: [Noun; 2] = [
    noun(&["mln"], forms("milione", "milioni"), M),
    noun(&["mld"], forms("miliardo", "miliardi"), M),
];

static SHORTS: [Short; 9] = [
    short("sig.ra", "signora", Lead),
    short("sig.", "signor", Lead),
    short("dott.", "dottor", Lead),
    short("prof.", "professor", Lead),
    short("ecc.", "eccetera", Plain),
    short("n.", "numero", Number),
    short("pag.", "pagina", Lead),
    short("p. es.", "per esempio", Lead),
    short("ca.", "circa", Lead),
];

/// Where an Italian sentence goes on after a dot: after the dotted pieces of the short forms
/// above (but not after "ecc."), never before one of `starts`. Italian nouns have no capital, so
/// a capital after a short form is a name ("sig. Rossi") or a new sentence; `starts` are the
/// capitalised words that open one and are no name.
pub(super) static JOINS: Joins = Joins {
    shorts: &["sig", "dott", "prof", "n", "pag", "p", "es", "ca"],
    closers: &["ecc"],
    endings: &[],
    starts: &[
        "Il", "Lo", "La", "I", "Gli", "Le", "L", "Un", "Uno", "Una", "Al", "Allo", "Alla", "Ai",
        "Agli", "Alle", "Del", "Della", "Dei", "Delle", "Dal", "Dalla", "Nel", "Nella", "Nei",
        "Sul", "Sulla", "A", "Ad", "Di", "Da", "In", "Con", "Su", "Per", "Tra", "Fra", "E", "Ed",
        "O", "Ma", "Però", "Che", "Se", "Sì", "No", "Non", "Già", "Come", "Quando", "Dove",
        "Perché", "Anche", "Poi", "Dopo", "Prima", "Allora", "Così", "Inoltre", "Oggi", "Ieri",
        "Domani", "Ora", "Adesso", "Qui", "Qua", "Lì", "Là", "Sempre", "Mai", "Tutto", "Tutti",
        "Tutte", "Ogni", "Molto", "Molti", "Molte", "Più", "Meno", "Questo", "Questa", "Questi",
        "Queste", "Quello", "Quella", "Quelli", "Mio", "Mia", "Tuo", "Tua", "Suo", "Sua", "Nostro",
        "Nostra", "Io", "Tu", "Lui", "Lei", "Noi", "Voi", "Loro", "Mi", "Ti", "Si", "Ci", "Vi",
        "Ne", "È", "Era", "Fu", "Sono", "Ha", "Hanno", "Ho", "Abbiamo", "C", "Cosa", "Chi",
        "Quanto", "Grazie", "Bene", "Va", "Certo", "Forse", "Infine", "Durante", "Secondo",
    ],
    ordinal_dot: false,
};

const MONTHS: [&str; 12] = [
    "gennaio",
    "febbraio",
    "marzo",
    "aprile",
    "maggio",
    "giugno",
    "luglio",
    "agosto",
    "settembre",
    "ottobre",
    "novembre",
    "dicembre",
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
    capital_nouns: false,
    rivals: &[
        Language::En,
        Language::De,
        Language::Es,
        Language::Fr,
        Language::Pt,
    ],
    scales: &SCALES,
    scales_written: &["mila"],
    scale_links: &["di", "d'"],
    homonyms: &[],
    token,
    number,
};

/// Only 1: "un / uno / una"; "ventuno" is right before a noun of either gender.
fn gendered(n: u64) -> bool {
    n == 1
}

/// [`Phone::cues`] of ten digits.
const PHONE_CUES: &[&str] = &["tel", "telefono", "cell", "fax", "chiamami", "chiamaci"];
/// [`Phone::doubtful_cues`]: "si chiama Acme", "le chiamate" (the calls), "telefonia cellulare", the
/// company WhatsApp.
const DOUBTFUL_PHONE_CUES: &[&str] = &["cellulare", "whatsapp", "chiama", "chiamate", "chiamare"];
/// Words, lower case, right before a time ("alle 9:30", "dalle 9.00", "ore 18:00").
const TIME_BEFORE: &[&str] = &["alle", "dalle", "ore", "le", "delle"];
/// What may follow a time.
const TIME_AFTER: &[&str] = &["h"];
/// Words, lower case, after which `H:MM` is a ratio or a score ("ha vinto 21:15").
const RATIOS: &[&str] = &[
    "scala",
    "proporzione",
    "rapporto",
    "risultato",
    "punteggio",
    "vinto",
    "vinse",
    "perso",
    "perse",
    "pareggiato",
    "battuto",
];

/// The hour in feminine words, then "e" and the minutes; no hour noun. `None` for hour 1, which
/// Italian elides ("all'una").
fn time(r: &Romance, hour: u64, minute: u64, _: Option<&Noun>) -> Option<String> {
    if hour == 1 {
        return None;
    }
    let hour = cardinal(r.code, hour, Some(F))?;
    if minute == 0 {
        return Some(hour);
    }
    Some(phrase(&[&hour, "e", &cardinal(r.code, minute, None)?]))
}

static IT: Romance = Romance {
    code: "it",
    gendered,
    // No effect: `gendered` never holds for whole thousands.
    feminine_thousands: false,
    point: "virgola",
    minus: "meno",
    plus: "più",
    to: "a",
    cents_with: "e",
    of: "di",
    date_of: "",
    day_until: "al",
    year_after: &[
        "nel",
        "del",
        "dal",
        "al",
        "il",
        "anno",
        "nell'anno",
        "dell'anno",
        "entro",
        "gennaio",
        "febbraio",
        "marzo",
        "aprile",
        "maggio",
        "giugno",
        "luglio",
        "agosto",
        "settembre",
        "ottobre",
        "novembre",
        "dicembre",
    ],
    year_links: &["a", "al", "e", "o"],
    not_nouns: &[
        "a", "ad", "al", "allo", "alla", "ai", "agli", "alle", "di", "del", "della", "dei",
        "degli", "delle", "da", "dal", "dalla", "dai", "in", "nel", "nella", "nei", "con", "su",
        "sul", "per", "tra", "fra", "e", "ed", "o", "che", "non", "è", "era", "fu", "sono", "ha",
        "hanno", "il", "lo", "la", "i", "gli", "le", "un", "uno", "una", "si", "mi", "ti", "ci",
        "vi", "ne", "ma", "se", "come", "quando", "più", "meno", "anche", "già", "poi", "fino",
        "dopo", "prima", "oggi", "ieri", "domani", "sotto", "sopra", "fuori", "dentro",
    ],
    ordinals: [
        plain_ordinal("primo", "prima"),
        plain_ordinal("secondo", "seconda"),
        plain_ordinal("terzo", "terza"),
        plain_ordinal("quarto", "quarta"),
        plain_ordinal("quinto", "quinta"),
        plain_ordinal("sesto", "sesta"),
        plain_ordinal("settimo", "settima"),
        plain_ordinal("ottavo", "ottava"),
        plain_ordinal("nono", "nona"),
        plain_ordinal("decimo", "decima"),
    ],
    marks: Marks {
        masculine: &["º"],
        dotted: &["°"],
        feminine: &["ª"],
        before_noun: &[],
        neutral: &[],
        glued: &["º"],
        singular: &[
            "il", "al", "dal", "del", "nel", "sul", "col", "un", "quel", "questo", "mio", "suo",
            "l'", "all'", "dall'", "dell'", "nell'", "sull'", "coll'", "quell'",
        ],
        degree_words: &[
            "dello",
            "dallo",
            "dagli",
            "dalle",
            "nello",
            "negli",
            "nelle",
            "sullo",
            "sulla",
            "sui",
            "sugli",
            "sulle",
            "col",
            "coi",
            "verso",
            "contro",
            "durante",
            "senza",
            "entro",
            "oltre",
            "presso",
            "rispetto",
            "questo",
            "questa",
            "quella",
            "stasera",
            "stanotte",
            "stamattina",
            "stamani",
            "stamane",
            "adesso",
            "ora",
            "ancora",
            "sempre",
            "mentre",
            "perché",
            "però",
            "quindi",
            "circa",
            "appena",
            "solo",
            "soltanto",
            "qui",
            "qua",
            "lì",
            "là",
            "sarà",
            "previsto",
            "negativo",
            "positivo",
            "sottozero",
            "minima",
            "massima",
            "celsius",
            "gradi",
            "centigrado",
            "centigradi",
            "fahrenheit",
            "nord",
            "sud",
            "est",
            "ovest",
            "n",
            "s",
            "w",
            "latitudine",
            "longitudine",
        ],
        degree_ends: &["i", "mente"],
    },
    centuries: &[],
    ordinal_centuries: false,
    phone: Phone {
        country: "39",
        digits: 10,
        first: "03",
        cues: PHONE_CUES,
        doubtful_cues: DOUBTFUL_PHONE_CUES,
        other_numbers: None,
        pairs: false,
        longest: 4,
    },
    time: Time {
        before: TIME_BEFORE,
        range: ("dalle", "alle"),
        after: TIME_AFTER,
        ratios: RATIOS,
        say: time,
        mark_minutes: false,
        dot: true,
    },
    year_set: "spellout-numbering-year",
    elision: ("", ""),
    elided: &[],
    written_years: 1900..=2099,
    first_day_ordinal: true,
};

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    romance::say(&IT, lang, phrase)
}

fn token(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    elided(lang, t, i).or_else(|| romance::token(&IT, lang, t, i))
}

/// The number's words, or as written after an elided article when they start with a consonant
/// ("dell'1 maggio": never "dell'primo").
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn number(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    let (words, next) = one_hour(lang, t, i, run)
        .or_else(|| thousands(lang, t, i, run))
        .or_else(|| romance::number(&IT, lang, t, i, run))?;
    if romance::after_elided_singular(&IT, t, i) && !starts_with_vowel(&words) {
        return Some(written(t, i, next));
    }
    Some((words, next))
}

fn starts_with_vowel(words: &str) -> bool {
    words.starts_with(['a', 'e', 'i', 'o', 'u'])
}

/// "il", "quel" and the prepositions joined with "il", and their forms before a vowel.
const ELIDED: [(&str, &str); 7] = [
    ("il", "l'"),
    ("al", "all'"),
    ("dal", "dall'"),
    ("del", "dell'"),
    ("nel", "nell'"),
    ("sul", "sull'"),
    ("quel", "quell'"),
];

/// A word of [`ELIDED`] at `i`, a space and a number whose words start with a vowel: both, elided
/// ("il 8 dicembre": "l'otto").
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn elided(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    let word = t[i].text;
    let form = ELIDED.iter().find_map(|&(full, form)| {
        if word == full {
            Some(form.to_owned())
        } else {
            (word == capitalised(full)).then(|| capitalised(form))
        }
    })?;
    if !is(t.get(i + 1), Kind::Space) || t.get(i + 2).is_none() {
        return None;
    }
    let (words, next) = super::number(lang, t, i + 2)?;
    starts_with_vowel(&words).then(|| (format!("{form}{words}"), next))
}

/// A number 2–999, or a range up to 999, and "mila" after it, glued or after a space: one word
/// ("ventunmila", "diecimila a quindicimila"), then the unit after it.
fn thousands(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    let at = run.end + usize::from(is(t.get(run.end), Kind::Space));
    if after_hyphened_word(t, i) || t.get(at)?.text != "mila" {
        return None;
    }
    let value = match shape(lang, run, false)? {
        Shape::Amount(Value::Int(n @ 2..=999)) => Value::Int(n * 1000),
        Shape::Amount(Value::Range(a, b @ 2..=999)) if a < b => Value::Range(a * 1000, b * 1000),
        _ => return None,
    };
    let (unit, next, dot) = match noun_at(lang, lang.units, t, at + 1) {
        Some(Found::Short(unit, next, dot)) => {
            let (unit, next, dot) = said_once(lang, t, &value, None, (unit, next, dot));
            (Some(unit), next, dot)
        }
        _ => (None, at + 1, false),
    };
    let words = say(
        lang,
        Phrase::Amount {
            value,
            case: Case::Nom,
            gender: M,
            scale: None,
            unit,
        },
    )?;
    Some((format!("{words}{}", if dot { "." } else { "" }), next))
}

/// A lone 1 before the hour noun, short or written out ("1 h", "1 ora"): as written, since
/// Italian elides it ("un'ora").
fn one_hour(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    if run.parts.len() != 1 || t[i].text != "1" {
        return None;
    }
    let (Found::Short(noun, ..) | Found::Written(noun)) = noun_at(lang, lang.units, t, run.end)?;
    noun.short
        .contains(&romance::HOUR_MARK)
        .then(|| written(t, i, run.end))
}

#[cfg(test)]
mod tests {
    use super::super::{as_written, check, sentence};
    use crate::prepare::Language;

    /// Every number but 1 has words for both genders: said before any word and alone.
    #[test]
    fn numbers_but_one_are_said_everywhere() {
        check(
            Language::It,
            &[
                ("0", "zero"),
                ("2", "due"),
                ("7 libri", "sette libri"),
                ("11 case", "undici case"),
                ("21 persone", "ventuno persone"),
                ("31 anni", "trentuno anni"),
                ("42 studenti", "quarantadue studenti"),
                ("101 dalmata", "centouno dalmata"),
                ("201 pagine", "duecentouno pagine"),
                ("1.001 notti", "milleuno notti"),
                ("350 posti", "trecentocinquanta posti"),
                ("1000", "mille"),
                ("1.250 dipendenti", "milleduecentocinquanta dipendenti"),
                ("4500 abitanti", "quattromilacinquecento abitanti"),
                ("12.500 spettatori", "dodicimilacinquecento spettatori"),
                ("21.000", "ventunmila"),
                ("12 045", "dodicimilaquarantacinque"),
                (
                    "3.400.000 abitanti",
                    "tre milioni quattrocentomila abitanti",
                ),
                ("1.000.000", "un milione"),
                ("La 15 è mia.", "La quindici è mia."),
            ],
        );
    }

    /// A lone 1 needs the noun's gender ("un / uno / una"): as written before an ordinary word
    /// and alone.
    #[test]
    fn a_lone_one_stays_before_a_word_and_alone() {
        as_written(
            Language::It,
            &[
                "1",
                "1 sorella",
                "Ho solo 1 sorella e 1 fratello.",
                "1 dei bambini",
                "Ne ho 1.",
                "01",
            ],
        );
    }

    #[test]
    fn a_unit_or_currency_fixes_the_gender() {
        check(
            Language::It,
            &[
                ("1 €", "un euro"),
                ("1 euro", "un euro"),
                ("21 €", "ventun euro"),
                ("1 $", "un dollaro"),
                ("1 kg", "un chilo"),
                ("1 km", "un chilometro"),
                ("1 £", "una sterlina"),
                ("21 h", "ventuno ore"),
                ("1 %", "uno per cento"),
                ("21 %", "ventuno per cento"),
                ("1 mln", "un milione"),
                ("1.000.000 €", "un milione di euro"),
                ("2.000.000 €", "due milioni di euro"),
                ("1.000.000 euro", "un milione di euro"),
                ("1.000.000 di persone", "un milione di persone"),
                ("2 mln €", "due milioni di euro"),
                ("2 mld", "due miliardi"),
                ("1.000.000 %", "un milione per cento"),
            ],
        );
        as_written(Language::It, &["1.000.000 abitanti", "2.000.000 persone"]);
    }

    #[test]
    fn decimals_percent_units() {
        check(
            Language::It,
            &[
                ("3,5", "tre virgola cinque"),
                ("0,05", "zero virgola zero cinque"),
                ("3,141", "tre virgola uno quattro uno"),
                ("3,5 litri", "tre virgola cinque litri"),
                ("1,75 metri", "uno virgola settantacinque metri"),
                ("1,5 km", "uno virgola cinque chilometri"),
                ("2,5 h", "due virgola cinque ore"),
                ("2,5 milioni di euro", "due virgola cinque milioni di euro"),
                ("15 %", "quindici per cento"),
                ("22%", "ventidue per cento"),
                ("2,5 %", "due virgola cinque per cento"),
                ("130 km/h", "centotrenta chilometri orari"),
                ("5 kg", "cinque chili"),
                ("500 g", "cinquecento grammi"),
                ("80 m²", "ottanta metri quadrati"),
                ("357 km²", "trecentocinquantasette chilometri quadrati"),
                ("3 m³", "tre metri cubi"),
                ("25 °C", "venticinque gradi"),
                ("25 ºC", "venticinque gradi"),
                ("5°C", "cinque gradi"),
                ("-3 °C", "meno tre gradi"),
                ("(-1,5 °C)", "(meno uno virgola cinque gradi)"),
                ("2 l di latte", "due litri di latte"),
                ("250 ml", "duecentocinquanta millilitri"),
                ("45 min ad arrivare", "quarantacinque minuti ad arrivare"),
                ("12 h.", "dodici ore."),
                ("30 s", "trenta secondi"),
                ("15 km in montagna", "quindici chilometri in montagna"),
                ("5 cm", "cinque centimetri"),
                ("3 mm", "tre millimetri"),
                ("-200 euro", "meno duecento euro"),
                ("-21 persone", "meno ventuno persone"),
            ],
        );
        as_written(
            Language::It,
            &["1,5", "1,5 h", "1,5 tonnellate", "100km", "5x", "a-5", "-1"],
        );
    }

    #[test]
    fn money() {
        check(
            Language::It,
            &[
                ("2 €", "due euro"),
                ("12,50 €", "dodici euro e cinquanta"),
                ("12,50€", "dodici euro e cinquanta"),
                ("12,5 €", "dodici euro e cinquanta"),
                ("12,05 €", "dodici euro e cinque"),
                ("12,00 €", "dodici euro"),
                ("1,50 €", "un euro e cinquanta"),
                ("0,50 €", "cinquanta centesimi"),
                ("0,01 €", "un centesimo"),
                ("0,21 €", "ventun centesimi"),
                ("850 € al mese", "ottocentocinquanta euro al mese"),
                ("€15 a persona", "quindici euro a persona"),
                ("$20", "venti dollari"),
                ("20 $", "venti dollari"),
                ("25 EUR", "venticinque euro"),
                ("1.250,50 €", "milleduecentocinquanta euro e cinquanta"),
                ("0,50 £", "cinquanta pence"),
                ("1,50 £", "una sterlina e cinquanta"),
                ("1.000.000,50 €", "un milione di euro e cinquanta"),
            ],
        );
        as_written(
            Language::It,
            &["12,505 €", "€21 mila", "€2 milioni", "US$5"],
        );
    }

    #[test]
    fn ranges() {
        check(
            Language::It,
            &[
                ("3–5 giorni", "tre a cinque giorni"),
                ("6–10 anni", "sei a dieci anni"),
                ("10-15 %", "dieci a quindici per cento"),
                ("1-2 €", "uno a due euro"),
                ("1-2 h", "una a due ore"),
                ("20-21 persone", "venti a ventuno persone"),
                ("2-3", "due a tre"),
            ],
        );
        as_written(Language::It, &["5-3 giorni", "2-2", "1-2 persone", "0-1"]);
    }

    /// Years 1900–2099 where a year stands stay as written; older years are said.
    #[test]
    fn years() {
        check(
            Language::It,
            &[
                ("nel 1875.", "nel milleottocentosettantacinque."),
                ("nel 1899", "nel milleottocentonovantanove"),
                ("nel 1000", "nel mille"),
                ("nel 999", "nel novecentonovantanove"),
                ("nel 2100", "nel duemilacento"),
                ("dell'anno 1492", "dell'anno millequattrocentonovantadue"),
                (
                    "dal 1875 al 1900",
                    "dal milleottocentosettantacinque al 1900",
                ),
                ("maggio 1875", "maggio milleottocentosettantacinque"),
                ("1999 persone", "millenovecentonovantanove persone"),
                ("nel 1999 km", "nel millenovecentonovantanove chilometri"),
                ("nel 2000 mln di euro", "nel duemila milioni di euro"),
            ],
        );
        as_written(
            Language::It,
            &[
                "Nel 1999 mi sono trasferito.",
                "nel 1900",
                "nel 2099",
                "Dal 2026 lavoro qui.",
                "nel 2001 a Bologna",
                "il 2026",
                "entro il 2030",
                "dal 2010 al 2021",
                "maggio 2026",
                "nel 2000 persone",
            ],
        );
    }

    #[test]
    fn dates_and_days() {
        check(
            Language::It,
            &[
                ("08/12/2026", "otto dicembre 2026"),
                ("8/12/1875", "otto dicembre milleottocentosettantacinque"),
                ("01/05/2026", "primo maggio 2026"),
                ("29/02/2024", "ventinove febbraio 2024"),
                ("08.12.2026", "otto dicembre 2026"),
                ("2026-12-08", "otto dicembre 2026"),
                ("l'8 dicembre 2026.", "l'otto dicembre 2026."),
                ("Il 1 maggio il negozio", "Il primo maggio il negozio"),
                ("il 21 giugno", "il ventuno giugno"),
                ("il 31 Dicembre", "il trentuno Dicembre"),
                ("dal 5 al 10 maggio.", "dal cinque al dieci maggio."),
                ("dal 1 al 21 maggio", "dal primo al ventuno maggio"),
                ("1 maggio 2026", "primo maggio 2026"),
            ],
        );
        as_written(
            Language::It,
            &[
                "31/04/2026",
                "08/12/0999",
                "08/13/2026",
                "8/12",
                "08/12/26",
                "24/7",
            ],
        );
        check(Language::It, &[("41 maggio", "quarantuno maggio")]);
    }

    #[test]
    fn times() {
        check(
            Language::It,
            &[
                ("alle 18:30.", "alle diciotto e trenta."),
                ("alle 21:00", "alle ventuno"),
                ("alle 9:05", "alle nove e cinque"),
                ("alle 0:30", "alle zero e trenta"),
                ("alle ore 10:15", "alle ore dieci e quindici"),
                ("alle 18:30 h", "alle diciotto e trenta"),
                ("alle 18 h", "alle diciotto"),
                ("dalle 9:00 alle 14:00", "dalle nove alle quattordici"),
                ("dalle 9 alle 14.", "dalle nove alle quattordici."),
                ("ore 18 davanti", "ore diciotto davanti"),
                ("18:30", "diciotto e trenta"),
                ("alle 21.00.", "alle ventuno."),
                ("Alle 21.00", "Alle ventuno"),
                (
                    "dalle 9.30 alle 14.00",
                    "dalle nove e trenta alle quattordici",
                ),
                ("ore 23.59", "ore ventitré e cinquantanove"),
                ("alle 0.00", "alle zero"),
                ("alle 1.250 persone", "alle milleduecentocinquanta persone"),
                ("21 h", "ventuno ore"),
                ("dalle 1:00 alle 3:00", "dalle 1:00 alle tre"),
                ("dalle 9 alle 1", "dalle nove alle 1"),
            ],
        );
        as_written(
            Language::It,
            &[
                "1 h",
                "1 ora",
                "alle 1:00",
                "alle 1:30",
                "alle 1 h",
                "alle 1.00",
                "ore 1",
            ],
        );
        as_written(
            Language::It,
            &[
                "9:30",
                "24:00",
                "18:60",
                "a scala 1:50",
                "ha vinto 21:15",
                "il risultato 2:1",
                "alle 24.00",
                "alle 21.60",
                "alle 9.5",
                "alle 123.45",
                "alle 012.30",
                "il 21.00",
                "21.00",
            ],
        );
    }

    #[test]
    fn ordinals_with_a_mark() {
        check(
            Language::It,
            &[
                ("al 3º piano", "al terzo piano"),
                ("3º posto stasera", "terzo posto stasera"),
                ("al 3º stasera", "al terzo stasera"),
                ("2º D'Angelo", "secondo D'Angelo"),
                ("Abito al 3.º piano.", "Abito al terzo piano."),
                ("Abito al 3.ª piano.", "Abito al terza piano."),
                ("il 1º premio", "il primo premio"),
                ("Il 1º maggio", "Il primo maggio"),
                ("10º piano", "decimo piano"),
                ("la 1ª volta", "la prima volta"),
                ("la 3ª elementare", "la terza elementare"),
                (
                    "arrivata 2ª in classifica",
                    "arrivata seconda in classifica",
                ),
                ("10ª", "decima"),
            ],
        );
        as_written(
            Language::It,
            &[
                "5°",
                "1°",
                "3º",
                "arrivato 1°.",
                "5° di temperatura",
                "Fa 5° oggi",
                "11° piano",
                "0° piano",
                "01° piano",
                "11ª",
                "-3°",
                "al 3° piano",
                "Il 1° maggio",
                "1° Maggio",
                "10° piano",
                "Hace 5 °.",
                "5° C",
                "3° verso destra",
                "8° gradi",
                "Abito al 3.° piano.",
                "3.°",
                "5.°C",
                "5º C",
                "5º km",
            ],
        );
    }

    #[test]
    fn an_ordinal_after_a_singular_article_needs_no_noun() {
        check(
            Language::It,
            &[
                ("Il 3º", "Il terzo"),
                ("il 1º", "il primo"),
                ("al 10º", "al decimo"),
                ("dal 1º al 3º", "dal primo al terzo"),
                ("del 5º", "del quinto"),
                ("nel 5º", "nel quinto"),
                ("sul 5º", "sul quinto"),
                ("col 5º", "col quinto"),
                ("un 5º", "un quinto"),
                ("quel 5º", "quel quinto"),
                ("questo 5º", "questo quinto"),
                ("il mio 2º", "il mio secondo"),
                ("il suo 2º", "il suo secondo"),
                ("Abito al 3º.", "Abito al terzo."),
                ("Prima il 2º, poi il 3º.", "Prima il secondo, poi il terzo."),
                ("Ciao, il 3º", "Ciao, il terzo"),
                ("(il 3º)", "(il terzo)"),
                ("al 3º del mese", "al terzo del mese"),
                (
                    "Fermati al 3º e suona il campanello.",
                    "Fermati al terzo e suona il campanello.",
                ),
                ("la 3ª", "la terza"),
                ("Scendo alla 3ª.", "Scendo alla terza."),
            ],
        );
    }

    #[test]
    fn an_ordinal_after_an_elided_article() {
        check(
            Language::It,
            &[
                ("l'8º", "l'ottavo"),
                ("L'8º", "L'ottavo"),
                ("l’8º", "l’ottavo"),
                ("all'8º", "all'ottavo"),
                ("dall'8º al 10º", "dall'ottavo al decimo"),
                ("dell'8º", "dell'ottavo"),
                ("nell'8º", "nell'ottavo"),
                ("sull'8º", "sull'ottavo"),
                ("coll'8º", "coll'ottavo"),
                ("quell'8º", "quell'ottavo"),
                ("Abito all'8º.", "Abito all'ottavo."),
                ("all'8º piano", "all'ottavo piano"),
                ("al 8º", "all'ottavo"),
                ("Il 8º", "L'ottavo"),
                ("l'8ª", "l'ottava"),
                ("all'8ª fermata", "all'ottava fermata"),
                ("un'8ª", "un'ottava"),
            ],
        );
    }

    #[test]
    fn a_bare_mark_that_may_be_a_degree_stays() {
        as_written(
            Language::It,
            &[
                "i 5º",
                "ai 5º",
                "sotto i 5º",
                "dai 5º ai 10º",
                "gli 8º",
                "agli 8º",
                "le 5º",
                "la 3º",
                "25 º",
                "al 5 º",
                "l' 8º",
                "al 0º",
                "al 11º",
                "al 5º C",
                "al 5ºC",
                "Oggi 5º.",
                "Ci sono 5º fuori.",
                "5º sotto zero",
                "5º stasera",
                "5º stasera.",
                "Sono previsti 5º stasera a Milano.",
                "5º Stamattina",
                "5º nelle ore notturne",
                "5º all'ombra",
                "5º all’ombra",
                "5º esterni",
                "5º centigradi",
                "5º Centigradi",
                "5º gradi",
                "5º Gradi",
                "5º GRADI",
                "5º circa",
                "5º leggermente ventosi",
                "5º nord",
                "5º N",
                "5º sopra lo zero",
                "minima di 5º e massima di 10º",
                "dallo 0º al 5º",
            ],
        );
    }

    /// Never "dell'primo": the elided article is already said when the number comes.
    #[test]
    fn a_consonant_after_an_elided_article_stays() {
        as_written(
            Language::It,
            &[
                "dell'1 maggio",
                "l'1 maggio",
                "dell'1º maggio",
                "dell’1º",
                "l'3º piano",
                "l'3.º",
                "dell'1ª",
            ],
        );
        check(
            Language::It,
            &[
                ("dell'8 maggio", "dell'otto maggio"),
                ("dell'11 marzo", "dell'undici marzo"),
                ("con l'1%", "con l'uno per cento"),
                ("nell'800", "nell'ottocento"),
            ],
        );
    }

    #[test]
    fn a_currency_named_again_after_di_is_said_once() {
        check(
            Language::It,
            &[
                ("€1.000.000 di euro", "un milione di euro"),
                ("$5 mln di dollari.", "cinque milioni di dollari."),
                ("£2 mld di sterline", "due miliardi di sterline"),
                (
                    "Ha speso €2.000.000 di euro in un anno.",
                    "Ha speso due milioni di euro in un anno.",
                ),
                ("€5 mln d'euro", "cinque milioni di euro"),
                ("€5 mln d’euro.", "cinque milioni di euro."),
                (
                    "Ha speso €5 mln d'euro in un anno.",
                    "Ha speso cinque milioni di euro in un anno.",
                ),
                ("€5 mln d'aiuti", "cinque milioni di euro d'aiuti"),
                ("$5 mln d'euro", "cinque milioni di dollari d'euro"),
                ("€5 mln di aiuti", "cinque milioni di euro di aiuti"),
                ("€5 mln di dollari", "cinque milioni di euro di dollari"),
            ],
        );
        as_written(Language::It, &["€5 milioni di euro"]);
    }

    #[test]
    fn a_currency_named_again_after_its_sign_is_said_once() {
        check(
            Language::It,
            &[
                ("5 mln € di euro", "cinque milioni di euro"),
                ("5 mln € di euro.", "cinque milioni di euro."),
                ("5 mln € d'euro", "cinque milioni di euro"),
                ("5 mila € d'euro", "cinquemila euro"),
                ("1.000.000 € di euro", "un milione di euro"),
                ("5 € euro", "cinque euro"),
                ("5 mila € di euro", "cinquemila euro"),
                (
                    "Ha speso 2 mld $ di dollari in un anno.",
                    "Ha speso due miliardi di dollari in un anno.",
                ),
                ("5 mln € di aiuti", "cinque milioni di euro di aiuti"),
                ("5 mln € di dollari", "cinque milioni di euro di dollari"),
                ("5 mila € di aiuti", "cinquemila euro di aiuti"),
                ("5 € €6", "cinque euro sei euro"),
            ],
        );
    }

    /// No CLDR ordinal words: Roman numerals stay as written.
    #[test]
    fn roman_numerals_stay() {
        as_written(
            Language::It,
            &[
                "nel XXI secolo.",
                "secolo XXI",
                "Carlo III fu re",
                "il X secolo",
            ],
        );
    }

    #[test]
    fn phones() {
        check(
            Language::It,
            &[
                (
                    "Chiamami al 345 678 9012 stasera.",
                    "Chiamami al tre quattro cinque, sei sette otto, nove zero uno due stasera.",
                ),
                (
                    "+39 345 678 9012",
                    "più tre nove, tre quattro cinque, sei sette otto, nove zero uno due",
                ),
                (
                    "345 678 9012",
                    "tre quattro cinque, sei sette otto, nove zero uno due",
                ),
                (
                    "06 1234 5678",
                    "zero sei, uno due tre quattro, cinque sei sette otto",
                ),
                (
                    "tel. 345-678-9012",
                    "tel. tre quattro cinque, sei sette otto, nove zero uno due",
                ),
                (
                    "345 678 901",
                    "trecentoquarantacinque milioni seicentosettantottomilanovecentouno",
                ),
            ],
        );
        as_written(
            Language::It,
            &[
                "345 678 9012 stasera",
                "512 345 6789",
                "345 678 90123",
                "345 6789012",
                "+44 345 678 9012",
            ],
        );
    }

    /// A cue that always means a phone counts anywhere before it in the clause; one with another
    /// meaning ("si chiama", "telefonia cellulare") only among the three words before the number.
    #[test]
    fn a_phone_far_from_its_cue() {
        const DIGITS: &str = "tre quattro cinque, sei sette otto, nove zero uno due";
        for (before, after) in [
            ("Il telefono di casa di mia madre è", "."),
            ("Chiamami pure dopo le lezioni al", " domani."),
            ("Chiama subito il", "."),
        ] {
            assert_eq!(
                sentence(&format!("{before} 3456789012{after}"), Language::It),
                format!("{before} {DIGITS}{after}")
            );
        }
        as_written(
            Language::It,
            &[
                "La società si chiama Acme e quest'anno ha fatturato 3456789012, un record.",
                "Le chiamate dei clienti quest'anno sono state 3456789012.",
                "Si farà chiamare Acme e quest'anno ha fatturato 3456789012.",
                "La telefonia cellulare quest'anno ha fatturato 3456789012.",
                "WhatsApp nel suo primo anno ha fatturato 3456789012.",
                "Il telefono squilla; la società ha fatturato 3456789012.",
            ],
        );
    }

    /// Ten digits in one run are a phone after "+39" or a cue; else they stay as written, unless
    /// they are an amount.
    #[test]
    fn phones_in_one_run() {
        check(
            Language::It,
            &[
                (
                    "Chiamami al 3456789012 stasera.",
                    "Chiamami al tre quattro cinque, sei sette otto, nove zero uno due stasera.",
                ),
                (
                    "tel. 0612345678",
                    "tel. zero sei uno, due tre quattro, cinque sei sette otto",
                ),
                (
                    "+39 3456789012",
                    "più tre nove, tre quattro cinque, sei sette otto, nove zero uno due",
                ),
                (
                    "3456789012 €",
                    "tre miliardi quattrocentocinquantasei milioni settecentottantanovemiladodici \
                     euro",
                ),
                ("3000000000 di euro", "tre miliardi di euro"),
                (
                    "345678901",
                    "trecentoquarantacinque milioni seicentosettantottomilanovecentouno",
                ),
            ],
        );
        as_written(
            Language::It,
            &[
                "3456789012",
                "3456789012 stasera",
                "codice 3456789012.",
                "0612345678",
                "tel. 3456789012x",
            ],
        );
    }

    #[test]
    fn mila_joins_the_number_before_it() {
        check(
            Language::It,
            &[
                ("21 mila", "ventunmila"),
                ("2 mila persone", "duemila persone"),
                ("100 mila euro", "centomila euro"),
                ("100mila euro", "centomila euro"),
                ("999 mila.", "novecentonovantanovemila."),
                ("50 mila €", "cinquantamila euro"),
                ("10-15 mila euro", "diecimila a quindicimila euro"),
                ("1-2 mila", "mille a duemila"),
                ("da 10 a 15 mila", "da dieci a quindicimila"),
                ("-21 mila", "meno ventunmila"),
                ("2,5 mila", "due virgola cinque mila"),
                ("5 Mila", "cinque Mila"),
            ],
        );
        as_written(Language::It, &["1 mila", "€21 mila", "a-5 mila", "1mila"]);
    }

    /// Each end of a range of years is said as a single year is.
    #[test]
    fn year_ranges() {
        check(
            Language::It,
            &[
                ("1990-1995", "1990 a 1995"),
                ("(1915–1918)", "(1915 a 1918)"),
                ("nel 2020-2021 circa", "nel 2020 a 2021 circa"),
                ("1899-1900", "milleottocentonovantanove a 1900"),
                (
                    "1875-1890",
                    "milleottocentosettantacinque a milleottocentonovanta",
                ),
                ("1990-2099", "1990 a 2099"),
                ("1990-2100", "millenovecentonovanta a duemilacento"),
                (
                    "1990-1995 persone",
                    "millenovecentonovanta a millenovecentonovantacinque persone",
                ),
                (
                    "1990-1995 €",
                    "millenovecentonovanta a millenovecentonovantacinque euro",
                ),
            ],
        );
        as_written(Language::It, &["1995-1990", "1990-1990", "1990-95"]);
    }

    /// "il" and its prepositions elide before "otto", "undici", "uno" …; other articles do not.
    #[test]
    fn the_article_elides_before_a_vowel() {
        check(
            Language::It,
            &[
                ("il 08/12/2026", "l'otto dicembre 2026"),
                ("Il 8 dicembre", "L'otto dicembre"),
                ("il 11 marzo", "l'undici marzo"),
                ("dal 8 al 11 maggio", "dall'otto all'undici maggio"),
                ("Dal 11.11.2026", "Dall'undici novembre 2026"),
                ("quel 8 maggio", "quell'otto maggio"),
                ("il 80 %", "l'ottanta per cento"),
                ("del 1,5 %", "dell'uno virgola cinque per cento"),
                ("sul 8º piano", "sull'ottavo piano"),
                ("nel 800", "nell'ottocento"),
                ("il 8 e il 9 maggio", "l'otto e il nove maggio"),
                ("il 18 maggio", "il diciotto maggio"),
                ("il 1 maggio", "il primo maggio"),
                ("il 10 maggio", "il dieci maggio"),
                ("le 8 case", "le otto case"),
                ("alle 11 di sera", "alle undici di sera"),
                ("la 8", "la otto"),
            ],
        );
        as_written(Language::It, &["il 8/12", "il 1980", "il 1", "il  8/12"]);
    }

    #[test]
    fn short_forms() {
        check(
            Language::It,
            &[
                ("Il sig. Rossi", "Il signor Rossi"),
                ("La sig.ra Bianchi", "La signora Bianchi"),
                ("Il dott. Ferri", "Il dottor Ferri"),
                ("Il prof. Verdi", "Il professor Verdi"),
                ("Sig. Rossi", "Signor Rossi"),
                ("pane ecc.", "pane eccetera."),
                ("pane ecc. e altro", "pane eccetera e altro"),
                ("via Roma, n. 5.", "via Roma, numero cinque."),
                ("la pag. 12 del libro", "la pagina dodici del libro"),
                ("p. es. mele", "per esempio mele"),
                ("ca. 300 persone", "circa trecento persone"),
            ],
        );
        as_written(Language::It, &["n. uno", "sig"]);
    }

    /// The dot of each short form lets the sentence go on, unless it closes a clause.
    #[test]
    fn every_dotted_short_form_goes_on() {
        use super::{JOINS, SHORTS};
        let pieces = SHORTS.iter().flat_map(|short| {
            let pieces: Vec<&str> = short.from.split('.').collect();
            pieces[..pieces.len() - 1].to_vec()
        });
        for piece in pieces.map(str::trim) {
            let lower = piece.to_lowercase();
            assert!(
                JOINS.shorts.contains(&lower.as_str()) || JOINS.closers.contains(&lower.as_str()),
                "{piece}"
            );
        }
    }

    /// The sentences of the measurement (as written) and what they say.
    #[test]
    fn measured_sentences() {
        check(
            Language::It,
            &[
                (
                    "Ieri ho comprato 7 libri nuovi.",
                    "Ieri ho comprato sette libri nuovi.",
                ),
                (
                    "Il piccolo stadio ha 350 posti.",
                    "Il piccolo stadio ha trecentocinquanta posti.",
                ),
                (
                    "L'azienda ha ormai 1.250 dipendenti.",
                    "L'azienda ha ormai milleduecentocinquanta dipendenti.",
                ),
                (
                    "L'opera è costata 2,5 milioni di euro.",
                    "L'opera è costata due virgola cinque milioni di euro.",
                ),
                (
                    "Il saldo del conto è di -200 euro.",
                    "Il saldo del conto è di meno duecento euro.",
                ),
                (
                    "Alla riunione sono venute 21 persone.",
                    "Alla riunione sono venute ventuno persone.",
                ),
                ("Il libro ha 201 pagine.", "Il libro ha duecentouno pagine."),
                (
                    "Ho solo 1 sorella e 1 fratello.",
                    "Ho solo 1 sorella e 1 fratello.",
                ),
                (
                    "Il libro costa solo 12,50 €.",
                    "Il libro costa solo dodici euro e cinquanta.",
                ),
                ("Il pane costa solo 1 euro.", "Il pane costa solo un euro."),
                (
                    "Il menù costa €15 a persona.",
                    "Il menù costa quindici euro a persona.",
                ),
                (
                    "L'IVA ordinaria è del 22%.",
                    "L'IVA ordinaria è del ventidue per cento.",
                ),
                (
                    "In autostrada si va a 130 km/h.",
                    "In autostrada si va a centotrenta chilometri orari.",
                ),
                (
                    "Domani avremo 25 °C a Napoli.",
                    "Domani avremo venticinque gradi a Napoli.",
                ),
                (
                    "Il volo per Lima dura 12 h.",
                    "Il volo per Lima dura dodici ore.",
                ),
                (
                    "Nel 1999 mi sono trasferito a Milano.",
                    "Nel 1999 mi sono trasferito a Milano.",
                ),
                (
                    "Dal 2026 lavoro in questa azienda.",
                    "Dal 2026 lavoro in questa azienda.",
                ),
                (
                    "La casa è stata costruita nel 1875.",
                    "La casa è stata costruita nel milleottocentosettantacinque.",
                ),
                (
                    "Ci vediamo l'8 dicembre 2026.",
                    "Ci vediamo l'otto dicembre 2026.",
                ),
                (
                    "Il 1° maggio il negozio è chiuso.",
                    "Il 1° maggio il negozio è chiuso.",
                ),
                (
                    "La fiera dura dal 5 al 10 maggio.",
                    "La fiera dura dal cinque al dieci maggio.",
                ),
                (
                    "Il negozio chiude alle 21.00.",
                    "Il negozio chiude alle ventuno.",
                ),
                (
                    "Apriamo dalle 9 alle 14.",
                    "Apriamo dalle nove alle quattordici.",
                ),
                (
                    "Appuntamento ore 18 davanti al cinema.",
                    "Appuntamento ore diciotto davanti al cinema.",
                ),
                (
                    "Il mio ufficio è al 3° piano.",
                    "Il mio ufficio è al 3° piano.",
                ),
                (
                    "Abbiamo vinto il 1º premio.",
                    "Abbiamo vinto il primo premio.",
                ),
                ("Viviamo nel XXI secolo.", "Viviamo nel XXI secolo."),
                (
                    "I prezzi calano del 10-15 % a gennaio.",
                    "I prezzi calano del dieci a quindici per cento a gennaio.",
                ),
                (
                    "Abita in via Roma, n. 5.",
                    "Abita in via Roma, numero cinque.",
                ),
                (
                    "Sono arrivate ca. 300 persone.",
                    "Sono arrivate circa trecento persone.",
                ),
            ],
        );
    }

    /// Time cues before `H.MM`, the hour mark with spaced minutes, the hour noun after a time.
    #[test]
    fn time_cues_and_the_hour_mark() {
        check(
            Language::It,
            &[
                ("le 10.30", "le dieci e trenta"),
                ("Le 10.30 sono passate.", "Le dieci e trenta sono passate."),
                ("alle 18 h", "alle diciotto"),
                ("alle 14:30 ore", "alle quattordici e trenta ore"),
            ],
        );
        as_written(
            Language::It,
            &[
                "alle 18 h 30",
                "alle 9 h 05",
                "le 10.3",
                "10.30",
                "alle 9 h 10,5 km",
                "alle 9 h 10:30",
                "Aperto 18 h 30-19 h",
                "Aperto 18 h 30",
                "alle 21 h ore",
            ],
        );
        check(
            Language::It,
            &[
                ("alle 21 h", "alle ventuno"),
                ("alle 21 ore", "alle ventuno ore"),
                ("Dura 2 h 30 min", "Dura due ore trenta minuti"),
            ],
        );
    }
}
