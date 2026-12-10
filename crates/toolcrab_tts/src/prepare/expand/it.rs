//! Italian words for numbers, units and short forms: a decimal comma, dots between digit groups
//! ("1.250,50"). The rules are those of [`romance`] over the tables here; every number word comes
//! from CLDR, except the ordinals 1–10 of the table (`spellout-numbering` for a bare number, a
//! day, a digit and "per cento", `spellout-numbering-year` for a year, the same words in Italian,
//! `spellout-cardinal-masculine` / `-feminine` before a unit or a currency: "un euro", "una ora";
//! never the masculine set for a year, "duemilaun").
//!
//! Invariants:
//! - Words go only into Italian-evident text: Italian has a join table, so the evidence rule of
//!   `prepare` holds for it (Italian must beat each of its rivals, English, German and Spanish,
//!   alone). A sentence without a number needs no evidence, so its short forms are said; a
//!   sentence with a number that is not evident goes as written whole.
//! - Only 1 depends on the gender of the noun it counts ("un / uno / una"); 21, 31 … take the bare
//!   number's "ventuno", right for both genders, and hundreds and "mila" carry none. So a lone 1
//!   stays as written before an ordinary word and alone ("1 sorella"); it is said where the token
//!   fixes the gender: a currency, a unit or scale of the tables, "%" ("uno per cento"), a day
//!   ("primo"), a time ("una"), an ordinal mark. A decimal whose whole part is 1 stays as
//!   written alone and before a feminine noun ("1,5", "1,5 h").
//! - Years 1900–2099 where a year stands stay as written: the model reads them itself, and its
//!   reading of long joined words ("duemilaventisei") was garbled. Older years are said.
//! - `None` from the CLDR rules leaves the token as written.
//! - Ten digits in groups of 2–4 starting with 3 or 0 are a phone; grouped like thousands or with
//!   a word that may be a noun after them, only after "+39" or a cue word (`PHONE_CUES`) among the
//!   three words before; with a unit, a currency or a scale word after them they are an amount.
//! - `H:MM` is a time only with a cue (`TIME_BEFORE`, `TIME_AFTER`, "dalle … alle …") or a
//!   two-digit hour, never with a ratio or score word (`RATIOS`) among the three words before it;
//!   `H.MM` only right after a word of `TIME_BEFORE` ("alle 21.00").
//!
//! Words chosen: decimals "tre virgola cinque" (1–2 decimals with no leading zero as a number, more
//! or a leading zero digit by digit); money "dodici euro e cinquanta"; ranges "tre a cinque giorni";
//! times on the 24-hour clock, "diciotto e trenta", "ventuno"; a date "otto dicembre 2026", day 1
//! "primo"; ordinals 1–10 by "°", "º" (masculine, glued, before a word that may be a noun) and "ª"
//! (feminine) only.
//! As written: the gender case above, years 1900–2099 where a year stands, "°" / "º" with no word
//! that may be a noun after them ("5°", "arrivato 1°"), Roman numerals ("XXI secolo", "Carlo III":
//! no CLDR ordinal words), ordinals from 11.
//! Known ceilings: the test `known_ceilings`.

use super::super::split::Joins;
use super::Gender::{F, M, N};
use super::ShortKind::{Lead, Number, Plain};
use super::romance::{self, Marks, Ordinal, Phone, Romance, Time, cardinal, phrase};
use super::{
    Lang, Language, Latin, Noun, Phrase, Run, Said, Short, Token, Words, money, noun, short,
};

const fn forms(one: &'static str, many: &'static str) -> [&'static str; 4] {
    [one, many, one, many]
}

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
    rivals: &[Language::En, Language::De, Language::Es],
    scales: &SCALES,
    scales_written: &["mila"],
    token,
    number,
};

const fn ordinal(masculine: &'static str, feminine: &'static str) -> Ordinal {
    Ordinal {
        masculine,
        before_noun: masculine,
        feminine,
    }
}

/// Only 1: "un / uno / una"; "ventuno" is right before a noun of either gender.
fn gendered(n: u64) -> bool {
    n == 1
}

/// Words, lower case, one of which among the three words before ten digits grouped like
/// thousands, or with a word that may be a noun after them, makes them a phone number.
const PHONE_CUES: &[&str] = &[
    "tel",
    "telefono",
    "cell",
    "cellulare",
    "fax",
    "whatsapp",
    "chiama",
    "chiamami",
    "chiamaci",
    "chiamate",
    "chiamare",
];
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

/// The hour in feminine words ("una"), then "e" and the minutes; no hour noun.
fn time(r: &Romance, hour: u64, minute: u64, _: Option<&Noun>) -> Option<String> {
    let hour = cardinal(r.code, hour, Some(F))?;
    if minute == 0 {
        return Some(hour);
    }
    Some(phrase(&[&hour, "e", &cardinal(r.code, minute, None)?]))
}

/// "otto dicembre 2026": the day ("primo" for 1), the month, and the year in words unless the
/// model reads it itself (`written_years`).
fn date(r: &Romance, day: u64, month: &str, year: Option<u64>) -> Option<String> {
    let day = romance::day(r, day)?;
    let year = match year {
        Some(n) if r.written_years.contains(&n) => n.to_string(),
        Some(n) => romance::year(r, n)?,
        None => String::new(),
    };
    Some(phrase(&[&day, month, &year]))
}

static IT: Romance = Romance {
    code: "it",
    gendered,
    // Italian thousands carry no gender ("ventunmila").
    feminine_thousands: true,
    point: "virgola",
    minus: "meno",
    plus: "più",
    to: "a",
    cents_with: "e",
    of: "di",
    date_of: "",
    date,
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
        "dopo", "prima", "oggi", "ieri", "domani",
    ],
    ordinals: [
        ordinal("primo", "prima"),
        ordinal("secondo", "seconda"),
        ordinal("terzo", "terza"),
        ordinal("quarto", "quarta"),
        ordinal("quinto", "quinta"),
        ordinal("sesto", "sesta"),
        ordinal("settimo", "settima"),
        ordinal("ottavo", "ottava"),
        ordinal("nono", "nona"),
        ordinal("decimo", "decima"),
    ],
    marks: Marks {
        masculine: &["°", "º"],
        dotted: &[],
        feminine: &["ª"],
        before_noun: &[],
        glued: &["°", "º"],
        neutral: &[],
    },
    centuries: &[],
    phone: Phone {
        country: "39",
        digits: 10,
        first: "03",
        cues: PHONE_CUES,
        longest: 4,
        pairs: false,
    },
    time: Time {
        before: TIME_BEFORE,
        range: ("dalle", "alle"),
        after: TIME_AFTER,
        ratios: RATIOS,
        hour_mark: "h",
        say: time,
        dot: true,
        mark_minutes: false,
    },
    written_years: 1900..=2099,
    first_day_ordinal: true,
    year_set: "spellout-numbering-year",
    first_day: None,
    elision: ("", ""),
};

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    romance::say(&IT, lang, phrase)
}

fn token(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    romance::token(&IT, lang, t, i)
}

fn number(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    romance::number(&IT, lang, t, i, run)
}

#[cfg(test)]
mod tests {
    use super::super::{check, sentence};
    use crate::prepare::Language;

    fn written(texts: &[&str]) {
        for text in texts {
            assert_eq!(sentence(text, Language::It), *text);
        }
    }

    fn said(cases: &[(&str, &str)]) {
        check(Language::It, cases);
    }

    /// Every number but 1 has words for both genders: said before any word and alone.
    #[test]
    fn numbers_but_one_are_said_everywhere() {
        said(&[
            ("0", "zero"),
            ("2", "due"),
            ("7 libri", "sette libri"),
            ("11 case", "undici case"),
            ("21 persone", "ventuno persone"),
            ("31 anni", "trentuno anni"),
            ("42 studenti", "quarantadue studenti"),
            ("101 dalmata", "centouno dalmata"),
            ("201 pagine", "duecentouno pagine"),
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
        ]);
    }

    /// A lone 1 needs the noun's gender ("un / uno / una"): as written before an ordinary word
    /// and alone.
    #[test]
    fn a_lone_one_stays_before_a_word_and_alone() {
        written(&[
            "1",
            "1 sorella",
            "Ho solo 1 sorella e 1 fratello.",
            "1 dei bambini",
            "Ne ho 1.",
            "01",
        ]);
    }

    #[test]
    fn a_unit_or_currency_fixes_the_gender() {
        said(&[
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
        ]);
        written(&["1.000.000 abitanti", "2.000.000 persone"]);
    }

    #[test]
    fn decimals_percent_units() {
        said(&[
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
        ]);
        written(&["1,5", "1,5 h", "1,5 tonnellate", "100km", "5x", "a-5", "-1"]);
    }

    #[test]
    fn money() {
        said(&[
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
        ]);
        written(&["12,505 €", "€21 mila", "€2 milioni", "US$5"]);
    }

    #[test]
    fn ranges() {
        said(&[
            ("3–5 giorni", "tre a cinque giorni"),
            ("6–10 anni", "sei a dieci anni"),
            ("10-15 %", "dieci a quindici per cento"),
            ("1-2 €", "uno a due euro"),
            ("1-2 h", "una a due ore"),
            ("20-21 persone", "venti a ventuno persone"),
            ("2-3", "due a tre"),
        ]);
        written(&["5-3 giorni", "2-2", "1-2 persone", "0-1"]);
    }

    /// Years 1900–2099 where a year stands stay as written; older years are said.
    #[test]
    fn years() {
        said(&[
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
        ]);
        written(&[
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
        ]);
    }

    #[test]
    fn dates_and_days() {
        said(&[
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
        ]);
        written(&[
            "31/04/2026",
            "08/12/0999",
            "08/13/2026",
            "8/12",
            "08/12/26",
            "24/7",
        ]);
    }

    #[test]
    fn times() {
        said(&[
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
        ]);
        written(&[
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
        ]);
    }

    #[test]
    fn ordinals_with_a_mark() {
        said(&[
            ("al 3° piano", "al terzo piano"),
            ("il 1º premio", "il primo premio"),
            ("Il 1° maggio", "Il primo maggio"),
            ("1° Maggio", "primo Maggio"),
            ("10° piano", "decimo piano"),
            ("la 1ª volta", "la prima volta"),
            ("la 3ª elementare", "la terza elementare"),
            (
                "arrivata 2ª in classifica",
                "arrivata seconda in classifica",
            ),
            ("10ª", "decima"),
        ]);
        written(&[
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
        ]);
    }

    /// The shared rules that Italian's data turns on stay off for Spanish.
    #[test]
    fn shared_rules_stay_off_for_spanish() {
        check(
            Language::Es,
            &[
                ("El 1 de mayo", "El uno de mayo"),
                ("en 1999", "en mil novecientos noventa y nueve"),
                ("08/12/2026", "ocho de diciembre de dos mil veintiséis"),
                ("el 3° piso", "el tres° piso"),
            ],
        );
        for text in ["a las 21.00", "1 mayo", "llame al 612 3456 78"] {
            assert_eq!(sentence(text, Language::Es), text);
        }
    }

    /// No CLDR ordinal words: Roman numerals stay as written.
    #[test]
    fn roman_numerals_stay() {
        written(&[
            "nel XXI secolo.",
            "secolo XXI",
            "Carlo III fu re",
            "il X secolo",
        ]);
    }

    #[test]
    fn phones() {
        said(&[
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
        ]);
        written(&[
            "345 678 9012 stasera",
            "512 345 6789",
            "345 678 90123",
            "345 6789012",
            "+44 345 678 9012",
        ]);
    }

    #[test]
    fn short_forms() {
        said(&[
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
        ]);
        written(&["n. uno", "sig"]);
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

    /// The known ceilings, as they are said.
    #[test]
    fn known_ceilings() {
        said(&[
            // No elision: "un'ora", "all'una", "l'otto".
            ("1 h", "una ora"),
            ("alle 1:00", "alle una"),
            ("il 08/12/2026", "il otto dicembre 2026"),
            // Gender only for a lone 1: "mille e una notte".
            ("1.001 notti", "milleuno notti"),
            // A written-out "mila" after the number is not joined to it ("ventunmila").
            ("21 mila", "ventuno mila"),
            // A run of digits with no spaces is a number, also when it is a phone.
            (
                "3456789012",
                "tre miliardi quattrocentocinquantasei milioni settecentottantanovemiladodici",
            ),
            // A range of years is no year: said as numbers.
            (
                "1990-1995",
                "millenovecentonovanta a millenovecentonovantacinque",
            ),
            // A count of a month name.
            ("41 maggio", "quarantuno maggio"),
            ("Hace 5 °.", "Hace cinque °."),
        ]);
    }

    /// The sentences of the measurement (as written) and what they say.
    #[test]
    fn measured_sentences() {
        said(&[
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
                "Il primo maggio il negozio è chiuso.",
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
                "Il mio ufficio è al terzo piano.",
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
        ]);
    }
}
