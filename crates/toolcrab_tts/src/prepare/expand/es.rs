//! Spanish words for numbers, units and short forms, as in Spain: a decimal comma, dots between
//! digit groups ("1.250,50"). The rules are those of [`romance`] over the tables here; every
//! number word comes from CLDR, except the ordinals 1–10 of the table (`spellout-numbering` for
//! a bare number, a day, a digit and "por ciento", `spellout-numbering-year` for a year,
//! `spellout-cardinal-masculine` / `-feminine` before a noun).
//!
//! Invariants:
//! - Words go only into Spanish-evident text: Spanish has a join table, so the evidence rule of
//!   [`mod@crate::prepare`] holds for it (Spanish must beat each of its rivals alone: English,
//!   German, French, Italian and Portuguese). A sentence without a number needs no evidence, so its
//!   short forms are said; a sentence with a number that is not evident goes as written whole.
//! - A number whose words depend on the gender of the noun after it (a group ending in 1 but not
//!   11, "un / una"; a hundreds digit 2–9 below the millions, "doscientos / doscientas") stays as
//!   written before an ordinary word and alone. It is said where the token fixes the gender: a
//!   currency, a unit or scale of the tables (each with its gender), "%", a year, a day before its
//!   month, a time (feminine), an ordinal mark. A decimal whose whole part depends on the gender
//!   stays as written before a feminine noun ("1,5 h", "21,5 h"; "2,5 h" is "dos coma cinco
//!   horas"); money with cents takes the currency's gender ("1,50 £" is "una libra con
//!   cincuenta"). A number whose words do not depend on a gender is said everywhere ("siete
//!   libros"). "%" and the first end of a range of a masculine noun take the bare number
//!   ("veintiuno por ciento", "uno a dos euros").
//! - `None` from the CLDR rules leaves the token as written.
//! - Nine digits in one run or grouped like thousands ("912 345 678"), or with a word that may be
//!   a noun after them, are a phone only after "+34" or a cue word ([`PHONE_CUES`],
//!   [`DOUBTFUL_PHONE_CUES`]), as [`Phone`] says; with a unit, a currency or a scale word after them
//!   they are an amount; else as written.
//! - `H:MM` is a time only with a cue ([`TIME_BEFORE`], [`TIME_AFTER`], "de … a …") or a two-digit
//!   hour, never with a ratio or score word ([`RATIOS`]) among the three words before it ("venció
//!   por 21:15" stays).
//!
//! Words chosen: decimals "tres coma cinco" (1–2 decimals with no leading zero as a number, more
//! or a leading zero digit by digit: "cero coma cero cinco"); money "doce euros con cincuenta";
//! ranges "tres a cinco días" (no "de" added, so "de 3–5 días" says no "de" twice); times on the
//! 24-hour clock, "dieciocho treinta", "nueve cero cinco"; ordinals 1–10 only.
//! As written: the gender cases above, years outside a year context (a bare 1999, "de 1200 a 1500
//! personas"), "º" without a dot ("5º", "-3º", "25 º": may be a degree sign), "Carlos III", a
//! month-name date's other parts as they are (only the day and the year after "de" are said),
//! "1.º" / "3.º" before a word that may be a noun ("primer premio" or "primero también" cannot be
//! told apart; "1.er" says "primer"), round millions before a word that may be a noun (not one of
//! [`Romance::not_nouns`]: "1.000.000 personas", "1.000.000 PERSONAS"; "1.000.000 euros" is "un
//! millón de euros", "1.000.000 y más" "un millón y más"), a glued sign-first amount before a scale
//! word written out, in any case ("$5 mil", "€21 millones", "$5 MILLONES"; "€21 mill." is "veintiún
//! millones de euros"), a sign after a letter ("US$5"), spaced minutes after the hour mark ("a
//! las 18 h 30"), the hour noun after the mark ("a las 21 h horas").
//! Known ceilings: ARCHITECTURE.md §8 and this file's tests.

use super::super::split::Joins;
use super::Gender::{F, M, N};
use super::ShortKind::{Lead, Number, Plain};
use super::romance::{self, Marks, Ordinal, Phone, Romance, Time, cardinal, forms, phrase};
use super::{
    Lang, Language, Latin, Noun, Phrase, Run, Said, Short, Token, Words, money, noun, short,
};

const CENT: Noun = noun(&[], forms("céntimo", "céntimos"), M);
const CENTAVO: Noun = noun(&[], forms("centavo", "centavos"), M);
const PENNY: Noun = noun(&[], forms("penique", "peniques"), M);

static UNITS: [Noun; 20] = [
    noun(&["%"], ["por ciento"; 4], N),
    noun(
        &["km/h"],
        forms("kilómetro por hora", "kilómetros por hora"),
        M,
    ),
    noun(
        &["km²"],
        forms("kilómetro cuadrado", "kilómetros cuadrados"),
        M,
    ),
    noun(&["m²"], forms("metro cuadrado", "metros cuadrados"), M),
    noun(&["m³"], forms("metro cúbico", "metros cúbicos"), M),
    noun(&["km"], forms("kilómetro", "kilómetros"), M),
    noun(&["cm"], forms("centímetro", "centímetros"), M),
    noun(&["mm"], forms("milímetro", "milímetros"), M),
    noun(&["m"], forms("metro", "metros"), M),
    noun(&["kg"], forms("kilo", "kilos"), M),
    noun(&["g"], forms("gramo", "gramos"), M),
    noun(&["ml"], forms("mililitro", "mililitros"), M),
    noun(&["l"], forms("litro", "litros"), M),
    noun(&["°C", "ºC", "º C"], forms("grado", "grados"), M),
    noun(&["h"], forms("hora", "horas"), F),
    noun(&["min"], forms("minuto", "minutos"), M),
    noun(&["s"], forms("segundo", "segundos"), M),
    money(&["€", "EUR"], forms("euro", "euros"), M, &CENT),
    money(&["$", "USD"], forms("dólar", "dólares"), M, &CENTAVO),
    money(&["£", "GBP"], forms("libra", "libras"), F, &PENNY),
];

static SCALES: [Noun; 3] = [
    noun(&["mill."], forms("millón", "millones"), M),
    noun(&[], forms("millardo", "millardos"), M),
    noun(&[], forms("billón", "billones"), M),
];

static SHORTS: [Short; 17] = [
    short("n.º", "número", Number),
    short("nº", "número", Number),
    short("núm.", "número", Number),
    short("Sr.", "señor", Lead),
    short("Sra.", "señora", Lead),
    short("Srta.", "señorita", Lead),
    short("Dr.", "doctor", Lead),
    short("Dra.", "doctora", Lead),
    short("Ud.", "usted", Lead),
    short("Uds.", "ustedes", Lead),
    short("EE. UU.", "Estados Unidos", Plain),
    short("p. ej.", "por ejemplo", Lead),
    short("etc.", "etcétera", Plain),
    short("págs.", "páginas", Lead),
    short("pág.", "página", Lead),
    short("aprox.", "aproximadamente", Lead),
    short("tel.", "teléfono", Lead),
];

/// Where a Spanish sentence goes on after a dot: after the dotted pieces of the short forms and
/// scales above (but not after "etc."), never before one of `starts`. Spanish nouns have no
/// capital, so a capital after a short form is a name ("Sr. García") or a new sentence; `starts`
/// are the capitalised words that open one and are no name. A dot after digits never goes on: a
/// sentence ends at "el 5." and "1.º" has no space to split at.
pub(super) static JOINS: Joins = Joins {
    shorts: &[
        "n", "núm", "sr", "sra", "srta", "dr", "dra", "ud", "uds", "ee", "uu", "p", "ej", "pág",
        "págs", "aprox", "tel", "mill",
    ],
    closers: &["etc"],
    endings: &[],
    starts: &[
        "El",
        "La",
        "Los",
        "Las",
        "Lo",
        "Un",
        "Una",
        "Unos",
        "Unas",
        "Al",
        "Del",
        "A",
        "De",
        "En",
        "Con",
        "Por",
        "Para",
        "Sin",
        "Sobre",
        "Entre",
        "Desde",
        "Hasta",
        "Tras",
        "Y",
        "E",
        "O",
        "Pero",
        "Sino",
        "Que",
        "Si",
        "Sí",
        "No",
        "Ni",
        "Ya",
        "Como",
        "Cuando",
        "Donde",
        "Porque",
        "Aunque",
        "Pues",
        "Luego",
        "Después",
        "Antes",
        "Entonces",
        "Así",
        "Además",
        "También",
        "Tampoco",
        "Hoy",
        "Ayer",
        "Mañana",
        "Ahora",
        "Aquí",
        "Allí",
        "Ahí",
        "Siempre",
        "Nunca",
        "Todo",
        "Todos",
        "Toda",
        "Todas",
        "Cada",
        "Muy",
        "Más",
        "Menos",
        "Mucho",
        "Muchos",
        "Muchas",
        "Poco",
        "Algunos",
        "Algunas",
        "Otro",
        "Otra",
        "Otros",
        "Este",
        "Esta",
        "Esto",
        "Estos",
        "Estas",
        "Ese",
        "Esa",
        "Eso",
        "Esos",
        "Esas",
        "Aquel",
        "Aquella",
        "Mi",
        "Mis",
        "Tu",
        "Tus",
        "Su",
        "Sus",
        "Nuestro",
        "Nuestra",
        "Nuestros",
        "Nuestras",
        "Yo",
        "Tú",
        "Él",
        "Ella",
        "Ellos",
        "Ellas",
        "Nosotros",
        "Nosotras",
        "Vosotros",
        "Usted",
        "Ustedes",
        "Me",
        "Te",
        "Se",
        "Nos",
        "Le",
        "Les",
        "Es",
        "Era",
        "Fue",
        "Son",
        "Está",
        "Están",
        "Hay",
        "Ha",
        "Han",
        "Tiene",
        "Tienen",
        "Qué",
        "Cómo",
        "Cuándo",
        "Dónde",
        "Quién",
        "Cuál",
        "Cuánto",
        "Gracias",
        "Bueno",
        "Bien",
        "Vale",
        "Claro",
        "Quizá",
        "Quizás",
        "Primero",
        "Finalmente",
        "Durante",
        "Según",
    ],
    ordinal_dot: false,
};

const MONTHS: [&str; 12] = [
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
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
        Language::Fr,
        Language::It,
        Language::Pt,
    ],
    scales: &SCALES,
    scales_written: &["mil"],
    scale_links: &["de"],
    homonyms: &[],
    token,
    number,
};

const fn ordinal(
    masculine: &'static str,
    before_noun: &'static str,
    feminine: &'static str,
) -> Ordinal {
    Ordinal {
        masculine,
        before_noun,
        feminine,
    }
}

/// A group of the units or the thousands that ends in 1 but not 11 ("un / una"; the thousands'
/// lone 1 is "mil"), or has a hundreds digit 2–9 ("doscientos / doscientas"); the millions and up
/// agree with "millón".
fn gendered(n: u64) -> bool {
    romance::groups_gendered(n, 1..=1)
}

/// [`Phone::cues`] of nine digits.
const PHONE_CUES: &[&str] = &[
    "tel",
    "teléfono",
    "telf",
    "fax",
    "llámanos",
    "llámenos",
    "llámame",
    "llama gratis",
    "llame gratis",
];
/// [`Phone::doubtful_cues`]: "se llama Acme", "telefonía móvil", the company WhatsApp.
const DOUBTFUL_PHONE_CUES: &[&str] = &["móvil", "whatsapp", "llama", "llame", "llamen", "llamar"];
/// Words, lower case, right before a time ("a las 9:30", "desde las", "a la 1:30").
const TIME_BEFORE: &[&str] = &["la", "las"];
/// What may follow a time.
const TIME_AFTER: &[&str] = &["h", "horas", "a. m.", "p. m.", "a.m.", "p.m."];
/// Words, lower case, after which `H:MM` is a ratio or a score ("venció por 21:15").
const RATIOS: &[&str] = &[
    "escala",
    "proporción",
    "relación",
    "razón",
    "ratio",
    "resultado",
    "marcador",
    "ganó",
    "ganaron",
    "venció",
    "vencieron",
    "perdió",
    "perdieron",
    "empató",
    "empataron",
];

/// The hour in feminine words, "cero" before a minute below 10, the minutes, and the plural hour
/// noun after them (none after one o'clock sharp: "a la una").
fn time(r: &Romance, hour: u64, minute: u64, hours: Option<&Noun>) -> Option<String> {
    let hour_words = cardinal(r.code, hour, Some(F))?;
    let zero = if (1..10).contains(&minute) {
        cardinal(r.code, 0, None)?
    } else {
        String::new()
    };
    let minutes = if minute > 0 {
        cardinal(r.code, minute, None)?
    } else {
        String::new()
    };
    let noun = hours
        .filter(|_| hour != 1 || minute > 0)
        .map_or("", |noun| noun.counted(false));
    Some(phrase(&[&hour_words, &zero, &minutes, noun]))
}

static ES: Romance = Romance {
    code: "es",
    gendered,
    feminine_thousands: false,
    point: "coma",
    minus: "menos",
    plus: "más",
    to: "a",
    cents_with: "con",
    of: "de",
    date_of: "de",
    day_until: "al",
    year_after: &["en", "de", "del", "desde", "hasta", "año", "entre"],
    year_links: &["a", "al", "hasta", "o", "y"],
    not_nouns: &[
        "a", "al", "de", "del", "en", "y", "e", "o", "u", "ni", "que", "con", "por", "para", "sin",
        "el", "la", "los", "las", "lo", "un", "una", "se", "me", "te", "nos", "le", "les", "es",
        "fue", "era", "son", "hay", "ha", "ya", "no", "sí", "más", "menos", "cuando", "como",
        "pero", "hasta", "desde", "entre", "sobre", "tras", "ante", "según", "durante", "mi", "tu",
        "su", "este", "esta", "ese", "esa",
    ],
    ordinals: [
        ordinal("primero", "primer", "primera"),
        ordinal("segundo", "segundo", "segunda"),
        ordinal("tercero", "tercer", "tercera"),
        ordinal("cuarto", "cuarto", "cuarta"),
        ordinal("quinto", "quinto", "quinta"),
        ordinal("sexto", "sexto", "sexta"),
        ordinal("séptimo", "séptimo", "séptima"),
        ordinal("octavo", "octavo", "octava"),
        ordinal("noveno", "noveno", "novena"),
        ordinal("décimo", "décimo", "décima"),
    ],
    marks: Marks {
        masculine: &["º"],
        dotted: &["º"],
        feminine: &["ª"],
        before_noun: &["er"],
        neutral: &[],
        glued: &[],
        singular: &[],
        degree_words: &[],
        degree_ends: &[],
    },
    centuries: &["siglo", "siglos"],
    ordinal_centuries: false,
    phone: Phone {
        country: "34",
        digits: 9,
        first: "6789",
        cues: PHONE_CUES,
        doubtful_cues: DOUBTFUL_PHONE_CUES,
        other_numbers: None,
        pairs: false,
        longest: 3,
    },
    time: Time {
        before: TIME_BEFORE,
        range: ("de", "a"),
        after: TIME_AFTER,
        ratios: RATIOS,
        say: time,
        mark_minutes: false,
        dot: false,
    },
    year_set: "spellout-numbering-year",
    elision: ("", ""),
    elided: &[],
    #[expect(
        clippy::reversed_empty_ranges,
        reason = "an empty range on purpose: Spanish leaves no year as written"
    )]
    written_years: 1..=0,
    first_day_ordinal: false,
};

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    romance::say(&ES, lang, phrase)
}

fn token(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    romance::token(&ES, lang, t, i)
}

fn number(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    romance::number(&ES, lang, t, i, run)
}

#[cfg(test)]
mod tests {
    use super::super::{as_written, check, sentence};
    use crate::prepare::Language;

    #[test]
    fn gender_free_numbers_are_said_everywhere() {
        check(
            Language::Es,
            &[
                ("0", "cero"),
                ("7 libros", "siete libros"),
                ("11 casas", "once casas"),
                ("20 personas", "veinte personas"),
                ("42 alumnos", "cuarenta y dos alumnos"),
                ("100 personas", "cien personas"),
                ("111 páginas", "ciento once páginas"),
                ("199 personas", "ciento noventa y nueve personas"),
                ("1000", "mil"),
                ("1.100 personas", "mil cien personas"),
                ("1.000.000", "un millón"),
                ("2.000.000 de personas", "dos millones de personas"),
                ("12 045", "doce mil cuarenta y cinco"),
                ("La 15 es mía.", "La quince es mía."),
            ],
        );
    }

    /// A group ending in 1 (not 11) or a hundreds digit 2–9 below the millions needs the noun's
    /// gender: as written before an ordinary word and alone.
    #[test]
    fn gender_dependent_numbers_stay_before_a_word_and_alone() {
        as_written(
            Language::Es,
            &[
                "1",
                "21",
                "21 personas",
                "31 años",
                "101 dálmatas",
                "200 personas",
                "201 páginas",
                "211 casas",
                "350 asientos",
                "1001 noches",
                "1.250 empleados",
                "4500 vecinos",
                "12.500 personas",
                "21 000 personas",
                "21.000",
                "1.200.000 personas",
                "3.400.000 habitantes",
                "Tengo 1.",
            ],
        );
    }

    #[test]
    fn a_unit_or_currency_fixes_the_gender() {
        check(
            Language::Es,
            &[
                ("1 €", "un euro"),
                ("21 €", "veintiún euros"),
                ("200 €", "doscientos euros"),
                ("201 €", "doscientos un euros"),
                ("850 € al mes", "ochocientos cincuenta euros al mes"),
                ("1 euro", "un euro"),
                ("21 euros", "veintiún euros"),
                ("300 dólares", "trescientos dólares"),
                ("1 h", "una hora"),
                ("21 h", "veintiuna horas"),
                ("200 h", "doscientas horas"),
                ("1 £", "una libra"),
                ("21 horas", "veintiuna horas"),
                ("1.000.000 €", "un millón de euros"),
                ("2.000.000 €", "dos millones de euros"),
                ("1.200.000 €", "un millón doscientos mil euros"),
                ("21 000 €", "veintiún mil euros"),
                ("21 %", "veintiuno por ciento"),
                ("el 1 %", "el uno por ciento"),
                ("101 %", "ciento uno por ciento"),
                ("200 %", "doscientos por ciento"),
                ("200 km", "doscientos kilómetros"),
                ("1 km", "un kilómetro"),
                ("21 millones", "veintiún millones"),
                ("200 millones de euros", "doscientos millones de euros"),
                ("2000 h", "dos mil horas"),
                ("201 h", "doscientas una horas"),
                ("200.000 €", "doscientos mil euros"),
            ],
        );
    }

    /// CLDR's feminine words do not inflect a gendered thousands part: before a feminine noun it
    /// stays as written; a thousands part that is not gendered is said.
    #[test]
    fn a_feminine_noun_after_gendered_thousands_stays() {
        as_written(
            Language::Es,
            &["200.000 libras", "21 000 libras", "21.000 h", "1.201.000 h"],
        );
        check(
            Language::Es,
            &[
                ("2.000 libras", "dos mil libras"),
                ("1.001.000 h", "un millón mil horas"),
            ],
        );
    }

    /// A glued sign-first amount before a scale word written out, in any case, stays as written
    /// whole; a short scale is said ("€21 mill.").
    #[test]
    fn a_sign_before_an_amount_with_a_scale_word() {
        check(
            Language::Es,
            &[
                ("€21 mill.", "veintiún millones de euros."),
                ("€5", "cinco euros"),
                (
                    "10 $ 5 millones de veces",
                    "diez dólares cinco millones de veces",
                ),
            ],
        );
        as_written(
            Language::Es,
            &[
                "€1,5 millones",
                "€21 millones",
                "€1 millón",
                "$200 millones de dólares",
                "Costó €21 millones.",
                "$5 MILLONES",
                "$5 Millones",
                "$5 millones",
                "-$5 millones",
                "$5 mil",
                "€21 mil",
                "$5 MIL",
                "US$5 millones",
                "US$5",
            ],
        );
    }

    #[test]
    fn known_ceilings() {
        check(
            Language::Es,
            &[
                ("1,01 €", "un euro con uno"),
                ("1 millón de €", "un millón de €"),
                ("60 l/m²", "sesenta litros/m²"),
                ("siglo IX-X", "siglo nueve-X"),
                ("$ 5", "$ cinco"),
                ("$ 5 millones", "$ cinco millones"),
                ("EUR 21 millones", "EUR veintiún millones"),
                ("29/02/2023", "veintinueve de febrero de dos mil veintitrés"),
                (
                    "España se impuso a Francia por 21:18",
                    "España se impuso a Francia por veintiuna dieciocho",
                ),
                ("terminó 21:19", "terminó veintiuna diecinueve"),
            ],
        );
    }

    #[test]
    fn a_currency_named_again_is_said_once() {
        check(
            Language::Es,
            &[
                ("$5 mill. de dólares", "cinco millones de dólares"),
                ("€2,5 mill. de euros.", "dos coma cinco millones de euros."),
                ("€1.000.000 de euros", "un millón de euros"),
                ("$5 mill. dólares", "cinco millones de dólares"),
                ("€5 euros", "cinco euros"),
                ("1.000.000 € de euros.", "un millón de euros."),
                ("5 mill. $ de dólares", "cinco millones de dólares"),
                ("5 € de dólares", "cinco euros de dólares"),
                ("€5 mill. de dólares", "cinco millones de euros de dólares"),
                ("$5 mill. de ayuda", "cinco millones de dólares de ayuda"),
                ("$5 mill. de", "cinco millones de dólares de"),
                (
                    "$5 mill.\nde dólares",
                    "cinco millones de dólares\nde dólares",
                ),
            ],
        );
    }

    /// Round millions and a short scale ("mill.") take "de" before a counted unit after them, none
    /// before "%"; before another word that may be a noun, also capitalised, they stay as written,
    /// unless the short form's dot ends the sentence (a capitalised word after it).
    #[test]
    fn round_millions_before_a_word() {
        check(
            Language::Es,
            &[
                ("1.000.000 euros", "un millón de euros"),
                ("21.000.000 libras", "veintiún millones de libras"),
                ("1.000.000 €", "un millón de euros"),
                ("1.000.000 de euros", "un millón de euros"),
                ("1.000.000 y más", "un millón y más"),
                ("1.000.000.", "un millón."),
                ("2.000.000 km", "dos millones de kilómetros"),
                ("1.000.000 %", "un millón por ciento"),
                ("10.000.000 %", "diez millones por ciento"),
                ("1,3 mill. %", "uno coma tres millones por ciento"),
                ("2 mill. euros", "dos millones de euros"),
                ("1 mill. euros", "un millón de euros"),
                ("2 mill. de personas", "dos millones de personas"),
                ("2 mill. €", "dos millones de euros"),
                ("1,3 mill. km", "uno coma tres millones de kilómetros"),
                ("2 mill. %", "dos millones por ciento"),
                (
                    "Ganó 2 mill. Ella sonrió.",
                    "Ganó dos millones. Ella sonrió.",
                ),
            ],
        );
        as_written(
            Language::Es,
            &[
                "2 mill. personas",
                "5 mill. habitantes",
                "2,5 mill. personas",
                "1.000.000 personas",
                "2.000.000 personas",
                "21.000.000 personas",
                "1.200.000 personas",
                "1.000.000 PERSONAS",
                "1.000.000 Habitantes",
                "1.000.000 Seat Ibiza",
                "3.000.000 EUROS",
            ],
        );
    }

    #[test]
    fn decimals_percent_units() {
        check(
            Language::Es,
            &[
                ("3,5", "tres coma cinco"),
                ("0,05", "cero coma cero cinco"),
                ("3,141", "tres coma uno cuatro uno"),
                ("3,50", "tres coma cincuenta"),
                ("3,5 litros", "tres coma cinco litros"),
                ("1,75 metros", "uno coma setenta y cinco metros"),
                ("1,5 km", "uno coma cinco kilómetros"),
                ("21,5 %", "veintiuno coma cinco por ciento"),
                (
                    "1.250,5 km",
                    "mil doscientos cincuenta coma cinco kilómetros",
                ),
                ("2,5 millones de euros", "dos coma cinco millones de euros"),
                ("2,5 mill. €", "dos coma cinco millones de euros"),
                ("15 %", "quince por ciento"),
                ("15%", "quince por ciento"),
                ("2,5 %", "dos coma cinco por ciento"),
                ("120 km/h", "ciento veinte kilómetros por hora"),
                ("5 kg", "cinco kilos"),
                ("500 g", "quinientos gramos"),
                ("80 m²", "ochenta metros cuadrados"),
                (
                    "357 km²",
                    "trescientos cincuenta y siete kilómetros cuadrados",
                ),
                ("3 m³", "tres metros cúbicos"),
                ("25 °C", "veinticinco grados"),
                ("25 ºC", "veinticinco grados"),
                ("25 º C", "veinticinco grados"),
                ("-3 ºC", "menos tres grados"),
                ("21 º C", "veintiún grados"),
                ("2 l de leche", "dos litros de leche"),
                ("250 ml", "doscientos cincuenta mililitros"),
                ("45 min en llegar", "cuarenta y cinco minutos en llegar"),
                ("12 h.", "doce horas."),
                ("30 s", "treinta segundos"),
                ("15 km por el monte", "quince kilómetros por el monte"),
                ("5 cm", "cinco centímetros"),
                ("3 mm", "tres milímetros"),
                ("-3 °C", "menos tres grados"),
                ("-200 euros", "menos doscientos euros"),
                ("(-1,5 °C)", "(menos uno coma cinco grados)"),
                ("2,5 h", "dos coma cinco horas"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "1,5",
                "1,5 toneladas",
                "200,5 toneladas",
                "1,5 h",
                "21,5 h",
                "-21 personas",
                "100km",
                "5x",
                "a-5",
            ],
        );
    }

    #[test]
    fn money() {
        check(
            Language::Es,
            &[
                ("2 €", "dos euros"),
                ("12,50 €", "doce euros con cincuenta"),
                ("12,50€", "doce euros con cincuenta"),
                ("12,5 €", "doce euros con cincuenta"),
                ("12,05 €", "doce euros con cinco"),
                ("12,00 €", "doce euros"),
                ("1,50 €", "un euro con cincuenta"),
                ("0,50 €", "cincuenta céntimos"),
                ("0,01 €", "un céntimo"),
                ("0,21 €", "veintiún céntimos"),
                ("€15 por persona", "quince euros por persona"),
                ("$20", "veinte dólares"),
                ("20 $", "veinte dólares"),
                ("25 EUR", "veinticinco euros"),
                ("1.250,50 €", "mil doscientos cincuenta euros con cincuenta"),
                ("1 £", "una libra"),
                ("0,50 £", "cincuenta peniques"),
                ("1,50 £", "una libra con cincuenta"),
                ("1.000.000,50 €", "un millón de euros con cincuenta"),
            ],
        );
        as_written(Language::Es, &["12,505 €"]);
    }

    #[test]
    fn ranges() {
        check(
            Language::Es,
            &[
                ("3–5 días", "tres a cinco días"),
                ("6–10 años", "seis a diez años"),
                ("10-15 %", "diez a quince por ciento"),
                ("1-2 h", "una a dos horas"),
                ("21-31 h", "veintiuna a treinta y una horas"),
                ("20-21 €", "veinte a veintiún euros"),
                ("1-2 €", "uno a dos euros"),
                ("21-30 €", "veintiuno a treinta euros"),
                ("201-300 km", "doscientos uno a trescientos kilómetros"),
                ("2-3", "dos a tres"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "5-3 días",
                "2-2",
                "1-2 personas",
                "20-21 personas",
                "200-300 personas",
                "1990-1995",
                "Ganó 2-1.",
            ],
        );
    }

    #[test]
    fn years_only_in_a_year_context() {
        check(
            Language::Es,
            &[
                (
                    "En 1999 me mudé.",
                    "En mil novecientos noventa y nueve me mudé.",
                ),
                ("en 1875.", "en mil ochocientos setenta y cinco."),
                ("en 2001 en Bilbao", "en dos mil uno en Bilbao"),
                ("desde 1990, nada", "desde mil novecientos noventa, nada"),
                ("hasta 1999", "hasta mil novecientos noventa y nueve"),
                ("en 1001", "en mil uno"),
                ("en 2091", "en dos mil noventa y uno"),
                ("el año 1492", "el año mil cuatrocientos noventa y dos"),
                (
                    "Desde 2026 trabajo aquí.",
                    "Desde dos mil veintiséis trabajo aquí.",
                ),
                (
                    "en 1999 km",
                    "en mil novecientos noventa y nueve kilómetros",
                ),
                (
                    "de 1999 a 2005.",
                    "de mil novecientos noventa y nueve a dos mil cinco.",
                ),
                (
                    "desde 1875 hasta 1900, nada",
                    "desde mil ochocientos setenta y cinco hasta mil novecientos, nada",
                ),
                ("de 1200 a 1500 libras", "de 1200 a mil quinientas libras"),
                ("de 2010 a 2021", "de dos mil diez a dos mil veintiuno"),
                ("del 2000 al 2021.", "del dos mil al dos mil veintiuno."),
                ("entre 2001 y 2005", "entre dos mil uno y dos mil cinco"),
                (
                    "entre 1500 y 2000 personas",
                    "entre 1500 y dos mil personas",
                ),
                ("vimos 2010 a 2021", "vimos dos mil diez a 2021"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "1999",
                "Vinieron 1999 personas.",
                "de 1900 personas",
                "en 1500 casas",
                "en 999",
                "en 2101",
                "en 2500",
                "en 1.999",
                "de 1200 a 1500 personas",
                "desde 1200 hasta 1500 plazas",
                "en 1200 o 1300 casas",
                "en 1900 y 1950 casas",
                "a 2021",
                "de 1200 a 2021 personas",
                "entre 2001 y 2021 personas",
            ],
        );
    }

    #[test]
    fn dates_and_days() {
        check(
            Language::Es,
            &[
                ("08/12/2026", "ocho de diciembre de dos mil veintiséis"),
                ("8/12/2026", "ocho de diciembre de dos mil veintiséis"),
                (
                    "29/02/2024",
                    "veintinueve de febrero de dos mil veinticuatro",
                ),
                ("08.12.2026", "ocho de diciembre de dos mil veintiséis"),
                ("2026-12-08", "ocho de diciembre de dos mil veintiséis"),
                (
                    "el 8 de diciembre de 2026",
                    "el ocho de diciembre de dos mil veintiséis",
                ),
                ("El 1 de mayo", "El uno de mayo"),
                ("el 21 de junio", "el veintiuno de junio"),
                ("el 31 de Diciembre", "el treinta y uno de Diciembre"),
                ("del 5 al 10 de mayo", "del cinco al diez de mayo"),
                ("del 1 al 21 de mayo", "del uno al veintiuno de mayo"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "31/04/2026",
                "08/12/0999",
                "08-12-2026",
                "1-2-3",
                "08/13/2026",
                "8/12",
                "08/12/26",
                "1/2",
                "24/7",
                "41 de mayo",
                "1 de los niños",
                "21 de ellos",
            ],
        );
    }

    #[test]
    fn times() {
        check(
            Language::Es,
            &[
                ("a las 18:30 h.", "a las dieciocho treinta horas."),
                ("a las 18:30h", "a las dieciocho treinta horas"),
                ("a las 21:00.", "a las veintiuna."),
                ("de 9:00 a 14:00", "de nueve a catorce"),
                ("a las 10:15", "a las diez quince"),
                ("a la 1:00", "a la una"),
                ("a la 1:00 h", "a la una"),
                ("a las 13:00 h", "a las trece horas"),
                ("a las 9:05", "a las nueve cero cinco"),
                ("a las 0:30", "a las cero treinta"),
                ("a las 21:01", "a las veintiuna cero uno"),
                ("a la 1:30 h", "a la una treinta horas"),
                ("de 9:00 a 9:30", "de nueve a nueve treinta"),
                ("a las 9:30 p. m.", "a las nueve treinta p. m."),
                ("Llegó 9:30 h", "Llegó nueve treinta horas"),
                ("abrimos 18:30", "abrimos dieciocho treinta"),
                ("Son las 9:45.", "Son las nueve cuarenta y cinco."),
                ("a la 1 h", "a la una"),
                ("a la 1 h.", "a la una."),
                ("a las 18 h", "a las dieciocho horas"),
                ("a las 21 h", "a las veintiuna horas"),
                ("dura 1 h", "dura una hora"),
                (
                    "el resultado se sabrá a las 18:30",
                    "el resultado se sabrá a las dieciocho treinta",
                ),
                ("Pasaré por las 18:30", "Pasaré por las dieciocho treinta"),
                (
                    "por la tarde 16:30 h",
                    "por la tarde dieciséis treinta horas",
                ),
            ],
        );
        as_written(
            Language::Es,
            &[
                "24:00",
                "18:60",
                "18:30hs",
                "14:30:00",
                "1:2",
                "a escala 1:50",
                "una proporción de 1:10",
                "en relación 3:20 con",
                "el marcador 10:15",
                "una proporción de 10:30",
                "el marcador final: 12:10",
                "el resultado fue 12:10",
                "venció por 21:15",
                "ganó 21:15",
                "ganó a las 21:15",
                "perdió 18:21 ayer",
                "empataron 21:21",
                "Llegó 9:30",
                "9:30",
            ],
        );
    }

    #[test]
    fn ordinals_with_a_mark() {
        check(
            Language::Es,
            &[
                ("la 3.ª planta", "la tercera planta"),
                ("en 2.º lugar", "en segundo lugar"),
                ("la 1.ª vez", "la primera vez"),
                ("el 1.er premio", "el primer premio"),
                ("el 3.er piso", "el tercer piso"),
                ("Llegó 1.º.", "Llegó primero."),
                ("Llegó 3.º", "Llegó tercero"),
                ("el 1.º de la lista", "el primero de la lista"),
                ("quedó 3.º, y", "quedó tercero, y"),
                ("el 2.º premio", "el segundo premio"),
                ("3ª planta", "tercera planta"),
                ("10.ª", "décima"),
                ("1.º", "primero"),
                ("3.º", "tercero"),
                ("10.º", "décimo"),
                ("1er premio", "primer premio"),
                ("el 7.º día", "el séptimo día"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "el 1.º premio",
                "el 1º premio",
                "1.º Premio",
                "el 3.º piso",
                "1.º también",
                "11.º",
                "11.ª planta",
                "0.º",
                "01.º",
                "2.er",
                "1.os",
                "1.as",
                "1.e",
            ],
        );
    }

    /// "º" glued to a number or after a space, without a dot, may be a degree sign: as written.
    #[test]
    fn a_mark_without_a_dot_may_be_a_degree() {
        check(
            Language::Es,
            &[
                ("Hace 5 ºC.", "Hace cinco grados."),
                ("5 º C", "cinco grados"),
                ("la 3ª planta", "la tercera planta"),
                ("Vive en la 2ª C", "Vive en la segunda C"),
                ("La 2ª F", "La segunda F"),
                ("Es el 1er C", "Es el primer C"),
                ("Es la 1ª h", "Es la primera h"),
                ("Hace 20°C", "Hace veinte grados"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "1º",
                "solo 5º de temperatura",
                "hasta los 3º",
                "Hace 5º en Burgos.",
                "Estamos a -3º.",
                "Gira 5º a la derecha.",
                "25 º",
                "Vive en el 5º piso.",
                "Hace 5º grados.",
                "5º Grados",
                "5º centígrados",
                "5º Centígrados",
                "5º C",
                "5ºC",
                "5º km",
                "5º F",
            ],
        );
    }

    #[test]
    fn centuries_and_kings() {
        check(
            Language::Es,
            &[
                ("siglo XXI", "siglo veintiuno"),
                ("en pleno siglo XXI.", "en pleno siglo veintiuno."),
                ("el Siglo XIX", "el Siglo diecinueve"),
                ("siglos XV", "siglos quince"),
                ("siglo IV", "siglo cuatro"),
                ("siglo I", "siglo uno"),
                ("siglo XXX", "siglo treinta"),
            ],
        );
        as_written(
            Language::Es,
            &[
                "Carlos III",
                "siglo IIII",
                "siglo XXXI",
                "siglo XL",
                "siglo xxi",
                "Felipe VI",
            ],
        );
    }

    #[test]
    fn phones() {
        check(
            Language::Es,
            &[
                (
                    "Llámanos al 912 345 678 esta tarde",
                    "Llámanos al nueve uno dos, tres cuatro cinco, seis siete ocho esta tarde",
                ),
                (
                    "móvil: 612 345 678",
                    "móvil: seis uno dos, tres cuatro cinco, seis siete ocho",
                ),
                (
                    "WhatsApp 612 345 678.",
                    "WhatsApp seis uno dos, tres cuatro cinco, seis siete ocho.",
                ),
                (
                    "912 34 56 78",
                    "nueve uno dos, tres cuatro, cinco seis, siete ocho",
                ),
                (
                    "712 500 000 €",
                    "setecientos doce millones quinientos mil euros",
                ),
                ("900 000 000 €", "novecientos millones de euros"),
                (
                    "612 345 678 km",
                    "seiscientos doce millones trescientos cuarenta y cinco mil seiscientos \
                     setenta y ocho kilómetros",
                ),
                (
                    "91 234 56 78",
                    "nueve uno, dos tres cuatro, cinco seis, siete ocho",
                ),
                (
                    "600-123-456",
                    "seis cero cero, uno dos tres, cuatro cinco seis",
                ),
                (
                    "+34 912 345 678",
                    "más tres cuatro, nueve uno dos, tres cuatro cinco, seis siete ocho",
                ),
                (
                    "Llame al 900 100 100 hoy mismo…",
                    "Llame al nueve cero cero, uno cero cero, uno cero cero hoy mismo…",
                ),
                (
                    "Llama gratis ya al 900 100 100.",
                    "Llama gratis ya al nueve cero cero, uno cero cero, uno cero cero.",
                ),
                (
                    "llame al 600 000 000 hoy",
                    "llame al seis cero cero, cero cero cero, cero cero cero hoy",
                ),
                (
                    "Llame al 612 345 678 personas",
                    "Llame al seis uno dos, tres cuatro cinco, seis siete ocho personas",
                ),
                (
                    "Llame al 700 000 000 €",
                    "Llame al setecientos millones de euros",
                ),
            ],
        );
        as_written(
            Language::Es,
            &[
                "al 912 345 678 esta tarde",
                "812 300 450 habitantes",
                "…el número gratuito 900 100 100 está disponible…",
                "912 345 678",
                "600 100 100 personas",
                "600 000 000 de euros",
                "Llame al +34  y espere.",
                "+34 ",
                "+34",
                "912345678",
                "512 345 678",
                "912 345 67",
                "912 345 6789",
                "+44 912 345 678",
                "+34 512 345 678",
                "(91) 234 56 78",
                "Tengo 2 3",
            ],
        );
    }

    /// A cue that always means a phone counts anywhere before it in the clause; one with another
    /// meaning ("se llama", "telefonía móvil") only among the three words before the number.
    #[test]
    fn a_phone_far_from_its_cue() {
        const DIGITS: &str = "seis uno dos, tres cuatro cinco, seis siete ocho";
        for (before, after) in [
            ("El teléfono de la casa de mi madre es el", "."),
            ("Llámanos para reservar mesa al", " esta tarde."),
            ("Llámame mejor después de comer al", ""),
            ("Llama ya al", "."),
            ("Llame gratis ahora mismo y sin esperas al", "."),
        ] {
            for phone in ["612 345 678", "612345678"] {
                let text = format!("{before} {phone}{after}");
                assert_eq!(
                    sentence(&text, Language::Es),
                    format!("{before} {DIGITS}{after}")
                );
            }
        }
        as_written(
            Language::Es,
            &[
                "Llama la atención que la empresa factura este año 612 345 678.",
                "La empresa se llama Acme y este año factura 612 345 678, un récord.",
                "La empresa se llama Acme y este año factura 612345678, un récord.",
                "Aunque la empresa se llame Acme, este año factura 612 345 678.",
                "Aunque se llamen Acme y Beta, este año facturan 612 345 678.",
                "Se va a llamar Acme y este año factura 612 345 678.",
                "El negocio móvil de Acme facturó este año 612 345 678.",
                "WhatsApp ingresó el año pasado 612 345 678, un récord.",
                "El teléfono sonó; la empresa factura este año 612 345 678.",
                "El teléfono de la empresa generó este año 612 345 000.",
            ],
        );
    }

    /// Nine digits in one run are a phone after "+34" or a cue.
    #[test]
    fn phones_in_one_run() {
        check(
            Language::Es,
            &[
                (
                    "Llame al 912345678 hoy",
                    "Llame al nueve uno dos, tres cuatro cinco, seis siete ocho hoy",
                ),
                (
                    "+34 912345678",
                    "más tres cuatro, nueve uno dos, tres cuatro cinco, seis siete ocho",
                ),
                ("600000000 de euros", "seiscientos millones de euros"),
            ],
        );
        as_written(Language::Es, &["934567890", "+44 912345678"]);
    }

    #[test]
    fn short_forms() {
        check(
            Language::Es,
            &[
                ("calle Mayor, n.º 5.", "calle Mayor, número cinco."),
                ("nº 5", "número cinco"),
                ("núm. 12", "número doce"),
                ("El Sr. García", "El señor García"),
                ("La Sra. López", "La señora López"),
                ("la Srta. Ruiz", "la señorita Ruiz"),
                ("El Dr. Pérez", "El doctor Pérez"),
                ("la Dra. Gil", "la doctora Gil"),
                ("pan, etc.", "pan, etcétera."),
                ("pan, etc. y más", "pan, etcétera y más"),
                ("p. ej. manzanas", "por ejemplo manzanas"),
                ("viajamos a EE. UU.", "viajamos a Estados Unidos."),
                ("en EE. UU. hay", "en Estados Unidos hay"),
                ("¿Puede Ud. esperar?", "¿Puede usted esperar?"),
                ("Uds. saben", "ustedes saben"),
                ("la pág. 12 del libro", "la página doce del libro"),
                ("págs. 3 a 5", "páginas tres a cinco"),
                ("aprox. 300 personas", "aproximadamente 300 personas"),
                ("aprox. 20 personas", "aproximadamente veinte personas"),
                (
                    "Tel. 912 345 678",
                    "Teléfono nueve uno dos, tres cuatro cinco, seis siete ocho",
                ),
            ],
        );
        as_written(Language::Es, &["n.º uno", "Sr"]);
        check(Language::Es, &[("c/ Mayor 5", "c/ Mayor cinco")]);
    }

    /// The dot of each short form and scale lets the sentence go on, unless it closes a clause.
    #[test]
    fn every_dotted_short_form_goes_on() {
        use super::{JOINS, SCALES, SHORTS};
        let shorts = SHORTS.iter().flat_map(|short| {
            let pieces: Vec<&str> = short.from.split('.').collect();
            pieces[..pieces.len() - 1].to_vec()
        });
        let scales = SCALES
            .iter()
            .flat_map(|noun| noun.short.iter().copied())
            .filter_map(|key| key.strip_suffix('.'));
        for piece in shorts.chain(scales).map(str::trim) {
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
            Language::Es,
            &[
                (
                    "Ayer compré 7 libros nuevos.",
                    "Ayer compré siete libros nuevos.",
                ),
                (
                    "En nuestra clase hay 42 alumnos.",
                    "En nuestra clase hay cuarenta y dos alumnos.",
                ),
                (
                    "El estadio pequeño tiene 350 asientos.",
                    "El estadio pequeño tiene 350 asientos.",
                ),
                (
                    "La empresa tiene ya 1.250 empleados.",
                    "La empresa tiene ya 1.250 empleados.",
                ),
                (
                    "En el pueblo viven unos 4500 vecinos.",
                    "En el pueblo viven unos 4500 vecinos.",
                ),
                (
                    "La ciudad tiene 3.400.000 habitantes.",
                    "La ciudad tiene 3.400.000 habitantes.",
                ),
                (
                    "La obra costó 2,5 millones de euros.",
                    "La obra costó dos coma cinco millones de euros.",
                ),
                (
                    "El depósito tiene 3,5 litros de agua.",
                    "El depósito tiene tres coma cinco litros de agua.",
                ),
                (
                    "Mi hijo ya mide 1,75 metros.",
                    "Mi hijo ya mide uno coma setenta y cinco metros.",
                ),
                (
                    "El saldo de la cuenta es de -200 euros.",
                    "El saldo de la cuenta es de menos doscientos euros.",
                ),
                (
                    "A la reunión vinieron 21 personas.",
                    "A la reunión vinieron 21 personas.",
                ),
                ("El libro tiene 201 páginas.", "El libro tiene 201 páginas."),
                (
                    "Al concierto fueron 12.500 personas.",
                    "Al concierto fueron 12.500 personas.",
                ),
                (
                    "Mi abuela cumple hoy 31 años.",
                    "Mi abuela cumple hoy 31 años.",
                ),
                (
                    "Al acto asistieron 500 personas.",
                    "Al acto asistieron 500 personas.",
                ),
                ("El café cuesta aquí 2 €.", "El café cuesta aquí dos euros."),
                (
                    "El libro cuesta solo 12,50 €.",
                    "El libro cuesta solo doce euros con cincuenta.",
                ),
                ("El pan cuesta solo 1 euro.", "El pan cuesta solo un euro."),
                (
                    "El alquiler sube a 850 € al mes.",
                    "El alquiler sube a ochocientos cincuenta euros al mes.",
                ),
                (
                    "La entrada cuesta $20.",
                    "La entrada cuesta veinte dólares.",
                ),
                (
                    "El menú cuesta €15 por persona.",
                    "El menú cuesta quince euros por persona.",
                ),
                (
                    "Los precios subieron un 15 %.",
                    "Los precios subieron un quince por ciento.",
                ),
                (
                    "El IVA general es del 21 %.",
                    "El IVA general es del veintiuno por ciento.",
                ),
                (
                    "La inflación fue del 2,5 % este año.",
                    "La inflación fue del dos coma cinco por ciento este año.",
                ),
                (
                    "En la autopista se puede ir a 120 km/h.",
                    "En la autopista se puede ir a ciento veinte kilómetros por hora.",
                ),
                (
                    "Mi maleta pesa solo 5 kg.",
                    "Mi maleta pesa solo cinco kilos.",
                ),
                (
                    "El piso nuevo tiene 80 m².",
                    "El piso nuevo tiene ochenta metros cuadrados.",
                ),
                (
                    "Mañana tendremos 25 °C en Sevilla.",
                    "Mañana tendremos veinticinco grados en Sevilla.",
                ),
                (
                    "Esta noche hará -3 °C en Burgos.",
                    "Esta noche hará menos tres grados en Burgos.",
                ),
                (
                    "Compra 2 l de leche, por favor.",
                    "Compra dos litros de leche, por favor.",
                ),
                (
                    "El autobús tarda 45 min en llegar.",
                    "El autobús tarda cuarenta y cinco minutos en llegar.",
                ),
                (
                    "El vuelo a Lima dura 12 h.",
                    "El vuelo a Lima dura doce horas.",
                ),
                (
                    "Ayer caminamos 15 km por el monte.",
                    "Ayer caminamos quince kilómetros por el monte.",
                ),
                (
                    "En 1999 me mudé a Madrid.",
                    "En mil novecientos noventa y nueve me mudé a Madrid.",
                ),
                (
                    "Desde 2026 trabajo en esta empresa.",
                    "Desde dos mil veintiséis trabajo en esta empresa.",
                ),
                (
                    "La casa se construyó en 1875.",
                    "La casa se construyó en mil ochocientos setenta y cinco.",
                ),
                (
                    "Mi hermano nació en 2001 en Bilbao.",
                    "Mi hermano nació en dos mil uno en Bilbao.",
                ),
                (
                    "Nos vemos el 8 de diciembre de 2026.",
                    "Nos vemos el ocho de diciembre de dos mil veintiséis.",
                ),
                (
                    "La nueva cita es el 08/12/2026.",
                    "La nueva cita es el ocho de diciembre de dos mil veintiséis.",
                ),
                (
                    "El 1 de mayo la tienda está cerrada.",
                    "El uno de mayo la tienda está cerrada.",
                ),
                (
                    "La feria dura del 5 al 10 de mayo.",
                    "La feria dura del cinco al diez de mayo.",
                ),
                (
                    "El tren sale a las 18:30 h.",
                    "El tren sale a las dieciocho treinta horas.",
                ),
                (
                    "La tienda cierra a las 21:00.",
                    "La tienda cierra a las veintiuna.",
                ),
                ("Abrimos de 9:00 a 14:00.", "Abrimos de nueve a catorce."),
                (
                    "La reunión empieza a las 10:15.",
                    "La reunión empieza a las diez quince.",
                ),
                (
                    "Mi oficina está en la 3.ª planta.",
                    "Mi oficina está en la tercera planta.",
                ),
                (
                    "Nuestro equipo quedó en 2.º lugar.",
                    "Nuestro equipo quedó en segundo lugar.",
                ),
                (
                    "Es la 1.ª vez que vengo aquí.",
                    "Es la primera vez que vengo aquí.",
                ),
                (
                    "El 1.er premio es un viaje a Roma.",
                    "El primer premio es un viaje a Roma.",
                ),
                (
                    "Vivimos en pleno siglo XXI.",
                    "Vivimos en pleno siglo veintiuno.",
                ),
                (
                    "Carlos III fue rey de España.",
                    "Carlos III fue rey de España.",
                ),
                (
                    "El envío tarda 3–5 días laborables.",
                    "El envío tarda tres a cinco días laborables.",
                ),
                (
                    "Los precios bajan un 10-15 % en enero.",
                    "Los precios bajan un diez a quince por ciento en enero.",
                ),
                (
                    "Los niños tienen 6–10 años.",
                    "Los niños tienen seis a diez años.",
                ),
                (
                    "Llámame al 912 345 678 esta tarde.",
                    "Llámame al nueve uno dos, tres cuatro cinco, seis siete ocho esta tarde.",
                ),
                (
                    "Vive en la calle Mayor, n.º 5.",
                    "Vive en la calle Mayor, número cinco.",
                ),
                (
                    "El Sr. García llega mañana.",
                    "El señor García llega mañana.",
                ),
                (
                    "La Sra. López es mi vecina.",
                    "La señora López es mi vecina.",
                ),
                (
                    "El Dr. Pérez trabaja en este hospital.",
                    "El doctor Pérez trabaja en este hospital.",
                ),
                (
                    "Compramos fruta, verdura, pan, etc.",
                    "Compramos fruta, verdura, pan, etcétera.",
                ),
                (
                    "Trae algo de fruta, p. ej. manzanas.",
                    "Trae algo de fruta, por ejemplo manzanas.",
                ),
                (
                    "Este verano viajamos a EE. UU.",
                    "Este verano viajamos a Estados Unidos.",
                ),
                (
                    "¿Puede Ud. esperar un momento?",
                    "¿Puede usted esperar un momento?",
                ),
                ("Lee la pág. 12 del libro.", "Lee la página doce del libro."),
                (
                    "Vinieron aprox. 300 personas.",
                    "Vinieron aproximadamente 300 personas.",
                ),
            ],
        );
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
        as_written(
            Language::Es,
            &["a las 21.00", "1 mayo", "llame al 612 3456 78"],
        );
    }

    /// No minutes after the hour mark in Spanish; the hour noun after a time is said once.
    #[test]
    fn the_hour_mark_and_noun_after_a_time() {
        check(
            Language::Es,
            &[
                ("a las 14:30 horas", "a las catorce treinta horas"),
                ("a las 14:30 h", "a las catorce treinta horas"),
                ("a las 18 h", "a las dieciocho horas"),
            ],
        );
        as_written(Language::Es, &["a las 18 h 30", "a las 9 h 05"]);
    }

    /// The hour mark, a space and two digits stay as written up to the end of the whole number
    /// and its unit, with or without a cue, as the glued "18h30" does; a duration with no cue is
    /// said. The hour noun written out after the mark stays as written with it.
    #[test]
    fn spaced_minutes_and_the_hour_noun_after_the_mark() {
        as_written(
            Language::Es,
            &[
                "a las 9 h 10,5 km",
                "a las 9 h 10:30",
                "a las 9 h 30 min",
                "Abre 18 h 30",
                "Abre de 18 h 30-19 h",
                "a las 21 h horas",
                "a las 21h horas",
                "Dura 3 h horas",
            ],
        );
        check(
            Language::Es,
            &[
                ("a las 9 h 10,5 km hoy", "a las 9 h 10,5 km hoy"),
                ("Tardó 5 h 20 min", "Tardó cinco horas veinte minutos"),
                ("a las 9 h 5", "a las nueve horas cinco"),
                ("Son 18 h 305", "Son dieciocho horas 305"),
                ("a las 21 h hoy", "a las veintiuna horas hoy"),
            ],
        );
    }
}
