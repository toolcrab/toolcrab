//! Portuguese words for numbers, units and short forms: a decimal comma, dots or spaces between
//! digit groups ("1.250,50", "1 250"). The rules are those of [`romance`] over the tables here,
//! with the hour mark glued to an hour or spaced ("21h", "18h30", "18 h 30"), plus two Portuguese
//! shapes: "R$" before an amount and a Brazilian phone with its area code in brackets ("(11)
//! 98765-4321"). Every number word comes from CLDR, except the ordinals 1–10 of the table
//! (`spellout-numbering` for a bare number, a day, a digit and "por cento",
//! `spellout-numbering-year` for a year, `spellout-cardinal-masculine` / `-feminine` before a noun,
//! `-feminine` for a time's hour). The CLDR data is Brazilian
//! ("dezesseis", "um bilhão"); it is used for European Portuguese too.
//!
//! Invariants:
//! - Words go only into Portuguese-evident text: Portuguese has a join table, so the evidence rule
//!   of `prepare` holds for it (Portuguese must beat each of its rivals alone: English, German,
//!   Spanish, French and Italian).
//! - A number whose words depend on the gender of the noun after it ([`gendered`]: "um / uma",
//!   "dois / duas", also in 21, 22 …; a hundreds digit 2–9, "duzentos / duzentas"; the same in the
//!   thousands group, "duas mil") stays as written before an ordinary word and alone. It is said
//!   where the token fixes the gender: a currency, a unit or scale of the tables, "%", a year, a
//!   day before its month, a time or an hour (feminine), an ordinal mark. A decimal whose whole
//!   part depends on the gender stays as written before a feminine noun ("2,5 h").
//! - `None` from the CLDR rules leaves the token as written.
//! - Nine digits grouped like thousands ("912 345 678"), or with a word that may be a noun after
//!   them, are a phone only after "+351" or a cue word (`PHONE_CUES`) among the three words before.
//!
//! Words chosen: decimals "três vírgula cinco"; money "doze euros e cinquenta", "vinte reais";
//! ranges "três a cinco dias"; times on the 24-hour clock, "dezoito e trinta", and with the hour
//! mark "dezoito horas e trinta", "vinte e uma horas"; a day "um de maio", "1º de maio" "primeiro
//! de maio"; ordinals 1–10 by "º" / "ª", with or without a dot.
//! As written: the gender cases above, years outside a year context, a sign-first amount before a
//! scale word written out ("R$ 2 milhões", "R$ 5 mi"), an hour glued to "h" above 23 ("48h"),
//! a time with the hour mark before a unit or a range mark ("2h30 min", "às 18 h 30 min",
//! "9h-18h", "18 h 30-19 h"), a clock time or the hour mark before the hour noun ("às 14:30
//! horas", "às 21h horas"), "º" glued to a number before "C", "F" or a unit ("5º C"; "5ª C" is
//! "quinta C"), "Dr." / "Dra." (the model reads them better).
//! Centuries I–X take the masculine ordinal ("século quinto"), from XI the cardinal.
//! Known ceilings: ARCHITECTURE.md §8 and the test `known_ceilings`.

use super::super::split::Joins;
use super::Gender::{F, M, N};
use super::ShortKind::{Lead, Number, Plain};
use super::romance::{self, Marks, Phone, Romance, Time, cardinal, forms, phrase, plain_ordinal};
use super::{
    Case, Kind, Lang, Language, Latin, Noun, Phrase, Run, Said, Shape, Short, Token, Value, Words,
    is, money, noun, phone_end, shape, short, written, written_scale,
};

const CENT: Noun = noun(&[], forms("cêntimo", "cêntimos"), M);
const CENTAVO: Noun = noun(&[], forms("centavo", "centavos"), M);

static UNITS: [Noun; 21] = [
    noun(&["%"], ["por cento"; 4], N),
    noun(
        &["km/h"],
        forms("quilómetro por hora", "quilómetros por hora"),
        M,
    ),
    noun(
        &["km²"],
        forms("quilómetro quadrado", "quilómetros quadrados"),
        M,
    ),
    noun(&["m²"], forms("metro quadrado", "metros quadrados"), M),
    noun(&["m³"], forms("metro cúbico", "metros cúbicos"), M),
    noun(&["km"], forms("quilómetro", "quilómetros"), M),
    noun(&["cm"], forms("centímetro", "centímetros"), M),
    noun(&["mm"], forms("milímetro", "milímetros"), M),
    noun(&["m"], forms("metro", "metros"), M),
    noun(&["kg"], forms("quilo", "quilos"), M),
    noun(&["g"], forms("grama", "gramas"), M),
    noun(&["ml"], forms("mililitro", "mililitros"), M),
    noun(&["l"], forms("litro", "litros"), M),
    noun(&["°C", "ºC", "º C"], forms("grau", "graus"), M),
    noun(&["h"], forms("hora", "horas"), F),
    noun(&["min"], forms("minuto", "minutos"), M),
    noun(&["s"], forms("segundo", "segundos"), M),
    money(&["€", "EUR"], forms("euro", "euros"), M, &CENT),
    money(&["$", "USD"], forms("dólar", "dólares"), M, &CENTAVO),
    money(&["R$", "BRL"], forms("real", "reais"), M, &CENTAVO),
    noun(&["£", "GBP"], forms("libra", "libras"), F),
];

static SCALES: [Noun; 3] = [
    noun(&[], forms("milhão", "milhões"), M),
    noun(&[], forms("bilhão", "bilhões"), M),
    noun(&[], forms("bilião", "biliões"), M),
];

static SHORTS: [Short; 9] = [
    short("n.º", "número", Number),
    short("nº", "número", Number),
    short("Sr.", "senhor", Lead),
    short("Sra.", "senhora", Lead),
    short("p. ex.", "por exemplo", Lead),
    short("etc.", "etcétera", Plain),
    short("pág.", "página", Lead),
    short("aprox.", "aproximadamente", Lead),
    short("Av.", "avenida", Lead),
];

/// Where a Portuguese sentence goes on after a dot: after the dotted pieces of the short forms
/// above and of "Dr." / "Dra." (but not after "etc."), never before one of `starts`, the
/// capitalised words that open a sentence and are no name.
pub(super) static JOINS: Joins = Joins {
    shorts: &[
        "n", "sr", "sra", "dr", "dra", "p", "ex", "pág", "aprox", "av",
    ],
    closers: &["etc"],
    endings: &[],
    starts: &[
        "O",
        "A",
        "Os",
        "As",
        "Um",
        "Uma",
        "Uns",
        "Umas",
        "Ao",
        "Aos",
        "À",
        "Às",
        "Do",
        "Da",
        "Dos",
        "Das",
        "No",
        "Na",
        "Nos",
        "Nas",
        "De",
        "Em",
        "Com",
        "Por",
        "Para",
        "Sem",
        "Sobre",
        "Entre",
        "Desde",
        "Até",
        "Após",
        "E",
        "Ou",
        "Mas",
        "Que",
        "Se",
        "Sim",
        "Não",
        "Nem",
        "Já",
        "Como",
        "Quando",
        "Onde",
        "Porque",
        "Embora",
        "Pois",
        "Logo",
        "Depois",
        "Antes",
        "Então",
        "Assim",
        "Além",
        "Também",
        "Hoje",
        "Ontem",
        "Amanhã",
        "Agora",
        "Aqui",
        "Ali",
        "Aí",
        "Sempre",
        "Nunca",
        "Todo",
        "Todos",
        "Toda",
        "Todas",
        "Cada",
        "Muito",
        "Muitos",
        "Muitas",
        "Mais",
        "Menos",
        "Pouco",
        "Alguns",
        "Algumas",
        "Outro",
        "Outra",
        "Outros",
        "Este",
        "Esta",
        "Isto",
        "Estes",
        "Estas",
        "Esse",
        "Essa",
        "Isso",
        "Esses",
        "Essas",
        "Aquele",
        "Aquela",
        "Meu",
        "Minha",
        "Meus",
        "Minhas",
        "Seu",
        "Sua",
        "Seus",
        "Suas",
        "Nosso",
        "Nossa",
        "Nossos",
        "Nossas",
        "Eu",
        "Tu",
        "Ele",
        "Ela",
        "Eles",
        "Elas",
        "Nós",
        "Você",
        "Vocês",
        "Me",
        "Te",
        "Lhe",
        "É",
        "Era",
        "Foi",
        "São",
        "Está",
        "Estão",
        "Há",
        "Tem",
        "Têm",
        "Quem",
        "Qual",
        "Quanto",
        "Obrigado",
        "Obrigada",
        "Bem",
        "Bom",
        "Claro",
        "Talvez",
        "Primeiro",
        "Finalmente",
        "Durante",
    ],
    ordinal_dot: false,
};

const MONTHS: [&str; 12] = [
    "janeiro",
    "fevereiro",
    "março",
    "abril",
    "maio",
    "junho",
    "julho",
    "agosto",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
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
        Language::It,
    ],
    scales: &SCALES,
    scales_written: &["mil", "mi", "bi"],
    token,
    number,
};

/// A group of the units or the thousands that ends in 1 or 2 but not 11 or 12 ("um / uma",
/// "dois / duas"; the thousands' lone 1 is "mil"), or has a hundreds digit 2–9 ("duzentos /
/// duzentas"); the millions and up agree with "milhão".
fn gendered(n: u64) -> bool {
    romance::groups_gendered(n, 1..=2)
}

/// Words, lower case, one of which among the three words before nine digits grouped like
/// thousands, or with a word that may be a noun after them, makes them a phone number.
const PHONE_CUES: &[&str] = &[
    "tel",
    "telefone",
    "telemóvel",
    "celular",
    "fax",
    "whatsapp",
    "contacto",
    "contato",
    "ligue",
    "liga",
    "ligar",
];
/// Words, lower case, right before a time ("às 9:30", "à 1:30").
const TIME_BEFORE: &[&str] = &["às", "à", "as"];
/// What may follow a time.
const TIME_AFTER: &[&str] = &["h"];
/// Words, lower case, after which `H:MM` is a ratio or a score ("venceu por 21:15").
const RATIOS: &[&str] = &[
    "escala",
    "proporção",
    "relação",
    "razão",
    "rácio",
    "resultado",
    "placar",
    "marcador",
    "ganhou",
    "ganharam",
    "venceu",
    "venceram",
    "perdeu",
    "perderam",
    "empatou",
    "empataram",
];

/// The hour in feminine words, the hour noun when the hour mark is there, then "e" and the
/// minutes ("dezoito e trinta", "dezoito horas e trinta", "uma hora").
fn time(r: &Romance, hour: u64, minute: u64, hours: Option<&Noun>) -> Option<String> {
    let hour_words = cardinal(r.code, hour, Some(F))?;
    let noun = hours.map_or("", |noun| noun.counted(hour == 1));
    let minutes = if minute > 0 {
        format!("e {}", cardinal(r.code, minute, None)?)
    } else {
        String::new()
    };
    Some(phrase(&[&hour_words, noun, &minutes]))
}

static PT: Romance = Romance {
    code: "pt",
    gendered,
    feminine_thousands: true,
    point: "vírgula",
    minus: "menos",
    plus: "mais",
    to: "a",
    cents_with: "e",
    of: "de",
    date_of: "de",
    day_until: "a",
    year_after: &["em", "de", "desde", "até", "ano", "entre"],
    year_links: &["a", "até", "e", "ou"],
    not_nouns: &[
        "a", "à", "às", "ao", "aos", "de", "do", "da", "dos", "das", "em", "no", "na", "nos",
        "nas", "e", "ou", "nem", "que", "com", "por", "para", "pelo", "pela", "sem", "o", "os",
        "as", "um", "uma", "se", "me", "te", "lhe", "lhes", "é", "foi", "era", "são", "há", "já",
        "não", "sim", "mais", "menos", "quando", "como", "mas", "até", "desde", "entre", "sobre",
        "após", "durante", "meu", "teu", "seu", "este", "esta", "esse", "essa",
    ],
    ordinals: [
        plain_ordinal("primeiro", "primeira"),
        plain_ordinal("segundo", "segunda"),
        plain_ordinal("terceiro", "terceira"),
        plain_ordinal("quarto", "quarta"),
        plain_ordinal("quinto", "quinta"),
        plain_ordinal("sexto", "sexta"),
        plain_ordinal("sétimo", "sétima"),
        plain_ordinal("oitavo", "oitava"),
        plain_ordinal("nono", "nona"),
        plain_ordinal("décimo", "décima"),
    ],
    marks: Marks {
        masculine: &["º"],
        dotted: &[],
        feminine: &["ª"],
        before_noun: &[],
        neutral: &[],
        glued: &[],
    },
    centuries: &["século", "séculos"],
    ordinal_centuries: true,
    phone: Phone {
        country: "351",
        digits: 9,
        first: "29",
        cues: PHONE_CUES,
        pairs: false,
        longest: 3,
    },
    time: Time {
        before: TIME_BEFORE,
        range: ("das", "às"),
        after: TIME_AFTER,
        ratios: RATIOS,
        say: time,
        mark_minutes: true,
        dot: false,
    },
    year_set: "spellout-numbering-year",
    elision: ("", ""),
    elided: &[],
    #[allow(clippy::reversed_empty_ranges)]
    written_years: 1..=0,
    first_day_ordinal: false,
};

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    romance::say(&PT, lang, phrase)
}

fn token(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    real(lang, t, i)
        .or_else(|| bracketed_phone(t, i))
        .or_else(|| romance::token(&PT, lang, t, i))
}

fn number(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    romance::number(&PT, lang, t, i, run)
}

/// "R$", an optional space and an amount ("R$ 12,50"): the amount in reais, or all of it as
/// written when a scale word written out follows, a letter is glued to it or it is no amount.
fn real(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    if t[i].text != "R" || t.get(i + 1)?.text != "$" {
        return None;
    }
    let at = i + 2 + usize::from(is(t.get(i + 2), Kind::Space));
    if !is(t.get(at), Kind::Num) {
        return None;
    }
    let run = super::run(t, at);
    let end = run.end;
    if let Some(after) = written_scale(lang, t, end) {
        return Some(written(t, i, after));
    }
    let value = match shape(lang, &run, true) {
        Some(Shape::Amount(value @ (Value::Int(_) | Value::Decimal(..))))
            if !is(t.get(end), Kind::Word) =>
        {
            value
        }
        _ => return Some(written(t, i, end)),
    };
    let phrase = Phrase::Amount {
        value,
        case: Case::Nom,
        gender: M,
        scale: None,
        unit: lang.units.iter().find(|noun| noun.short.contains(&"R$")),
    };
    Some(say(lang, phrase).map_or_else(|| written(t, i, end), |words| (words, end)))
}

/// A Brazilian phone, "(11) 98765-4321": a two-digit area code in brackets, a space, 4–5 digits,
/// a hyphen and 4 digits, no more digits after. The area code as a number ("onze"), the rest
/// digit by digit, a comma between groups.
fn bracketed_phone(t: &[Token], i: usize) -> Option<Said> {
    let text = |k: usize| t.get(k).map_or("", |token| token.text);
    let digits = |k: usize, lens: std::ops::RangeInclusive<usize>| {
        is(t.get(k), Kind::Num) && lens.contains(&text(k).len())
    };
    let shaped = text(i) == "("
        && digits(i + 1, 2..=2)
        && !text(i + 1).starts_with('0')
        && text(i + 2) == ")"
        && is(t.get(i + 3), Kind::Space)
        && digits(i + 4, 4..=5)
        && text(i + 5) == "-"
        && digits(i + 6, 4..=4);
    if !shaped || phone_end(t, i + 4) != i + 7 || is(t.get(i + 7), Kind::Word) {
        return None;
    }
    let area = cardinal(PT.code, text(i + 1).parse().ok()?, None)?;
    let rest = romance::digit_words(&PT, &format!("{} {}", text(i + 4), text(i + 6)))?;
    Some((format!("{area}, {rest}"), i + 7))
}

#[cfg(test)]
mod tests {
    use super::super::{as_written, check, sentence};
    use super::gendered;
    use crate::prepare::Language;

    #[test]
    fn the_gender_rule_at_its_boundaries() {
        let gendered_numbers = [
            1, 2, 21, 22, 31, 32, 91, 92, 101, 102, 121, 200, 201, 299, 300, 900, 999, 1001, 1002,
            1200, 2000, 2001, 21_000, 22_000, 32_000, 200_000, 999_000, 1_000_001, 1_000_002,
            1_002_000, 1_200_000, 3_400_000,
        ];
        let free = [
            0,
            3,
            10,
            11,
            12,
            13,
            19,
            20,
            23,
            30,
            100,
            103,
            111,
            112,
            113,
            150,
            199,
            1000,
            1011,
            1012,
            1100,
            1199,
            11_000,
            12_000,
            100_000,
            111_000,
            1_000_000,
            2_000_000,
            21_000_000,
            200_000_000,
            1_100_000,
        ];
        for n in gendered_numbers {
            assert!(gendered(n), "{n}");
        }
        for n in free {
            assert!(!gendered(n), "{n}");
        }
    }

    #[test]
    fn gender_free_numbers_are_said_everywhere() {
        check(
            Language::Pt,
            &[
                ("0", "zero"),
                ("7 livros", "sete livros"),
                ("11 casas", "onze casas"),
                ("12 casas", "doze casas"),
                ("43 alunos", "quarenta e três alunos"),
                ("100 pessoas", "cem pessoas"),
                ("111 páginas", "cento e onze páginas"),
                ("1000", "mil"),
                ("1.100 pessoas", "mil e cem pessoas"),
                ("1 100 pessoas", "mil e cem pessoas"),
                ("1.000.000", "um milhão"),
                ("2.000.000 de pessoas", "dois milhões de pessoas"),
                ("12 045", "doze mil e quarenta e cinco"),
            ],
        );
    }

    /// Ends in 1 or 2 (not 11, 12) or a hundreds digit 2–9 below the millions: as written before
    /// an ordinary word and alone.
    #[test]
    fn gender_dependent_numbers_stay_before_a_word_and_alone() {
        as_written(
            Language::Pt,
            &[
                "1",
                "2",
                "22",
                "21 pessoas",
                "32 anos",
                "201 páginas",
                "350 lugares",
                "1.250 funcionários",
                "1 250 funcionários",
                "4500 habitantes",
                "12.500 pessoas",
                "2000 pessoas",
                "22.000",
                "3.400.000 habitantes",
                "Tenho 2 irmãs e 1 irmão.",
            ],
        );
    }

    #[test]
    fn a_unit_or_currency_fixes_the_gender() {
        check(
            Language::Pt,
            &[
                ("1 €", "um euro"),
                ("2 €", "dois euros"),
                ("22 €", "vinte e dois euros"),
                ("200 €", "duzentos euros"),
                ("1 euro", "um euro"),
                ("1 h", "uma hora"),
                ("2 h", "duas horas"),
                ("22 h", "vinte e duas horas"),
                ("200 h", "duzentas horas"),
                ("2 libras", "duas libras"),
                ("2000 h", "duas mil horas"),
                ("200.000 libras", "duzentas mil libras"),
                ("1.000.000 €", "um milhão de euros"),
                ("2.200.000 €", "dois milhões e duzentos mil euros"),
                ("21 %", "vinte e um por cento"),
                ("22 %", "vinte e dois por cento"),
                ("200 %", "duzentos por cento"),
                ("2 milhões", "dois milhões"),
                ("2 km", "dois quilómetros"),
            ],
        );
    }

    #[test]
    fn decimals_percent_units() {
        check(
            Language::Pt,
            &[
                ("3,5", "três vírgula cinco"),
                ("0,05", "zero vírgula zero cinco"),
                ("3,5 litros de água", "três vírgula cinco litros de água"),
                ("1,75 metro", "um vírgula setenta e cinco metro"),
                (
                    "2,5 milhões de euros",
                    "dois vírgula cinco milhões de euros",
                ),
                ("2,5 %", "dois vírgula cinco por cento"),
                ("23%", "vinte e três por cento"),
                ("120 km/h", "cento e vinte quilómetros por hora"),
                ("5 kg", "cinco quilos"),
                ("80 m²", "oitenta metros quadrados"),
                ("25 °C", "vinte e cinco graus"),
                ("25 ºC", "vinte e cinco graus"),
                ("-3 °C", "menos três graus"),
                ("2 l de leite", "dois litros de leite"),
                ("45 min a chegar", "quarenta e cinco minutos a chegar"),
                ("12 h.", "doze horas."),
                ("15 km pela serra", "quinze quilómetros pela serra"),
                ("-200 euros", "menos duzentos euros"),
                ("3,5 h", "três vírgula cinco horas"),
            ],
        );
        as_written(
            Language::Pt,
            &["1,5", "2,5 h", "1,5 h", "-21 pessoas", "5ºC", "5º C"],
        );
    }

    #[test]
    fn money() {
        check(
            Language::Pt,
            &[
                ("12,50 €", "doze euros e cinquenta"),
                ("0,50 €", "cinquenta cêntimos"),
                ("850 € por mês", "oitocentos e cinquenta euros por mês"),
                ("€15 por pessoa", "quinze euros por pessoa"),
                ("$20", "vinte dólares"),
                ("R$ 20", "vinte reais"),
                ("R$20", "vinte reais"),
                ("R$ 1", "um real"),
                ("R$ 12,50", "doze reais e cinquenta"),
                ("R$ 1.500,00", "mil e quinhentos reais"),
                ("R$ 0,01", "um centavo"),
                ("R$ 22,00", "vinte e dois reais"),
                ("20 R$", "vinte reais"),
                ("custa R$ 20.", "custa vinte reais."),
            ],
        );
        as_written(
            Language::Pt,
            &[
                "R$ 2 milhões",
                "R$ 5 mi",
                "R$ 10-20",
                "R$ 12,505",
                "R$ 20abc",
                "R$",
                "R$ x",
                "12,505 €",
            ],
        );
    }

    #[test]
    fn ranges() {
        check(
            Language::Pt,
            &[
                ("3–5 dias", "três a cinco dias"),
                ("6–10 anos", "seis a dez anos"),
                ("10-15 %", "dez a quinze por cento"),
                ("1-2 h", "uma a duas horas"),
                ("1-2 €", "um a dois euros"),
            ],
        );
        as_written(Language::Pt, &["5-3 dias", "1-2 pessoas", "20-22 pessoas"]);
    }

    #[test]
    fn years_only_in_a_year_context() {
        check(
            Language::Pt,
            &[
                (
                    "Em 1999, mudei-me",
                    "Em mil novecentos e noventa e nove, mudei-me",
                ),
                (
                    "Em 1999 me mudei",
                    "Em mil novecentos e noventa e nove me mudei",
                ),
                ("em 1875.", "em mil oitocentos e setenta e cinco."),
                ("Desde 2026 não", "Desde dois mil e vinte e seis não"),
                ("em 2001 no Porto", "em dois mil e um no Porto"),
                (
                    "de 2010 a 2021",
                    "de dois mil e dez a dois mil e vinte e um",
                ),
                (
                    "entre 2001 e 2005",
                    "entre dois mil e um e dois mil e cinco",
                ),
                ("até 1999", "até mil novecentos e noventa e nove"),
            ],
        );
        as_written(
            Language::Pt,
            &[
                "1999",
                "Vieram 1999 pessoas.",
                "em 2500",
                "de 1200 a 1500 pessoas",
                "Em 1999 mudei-me",
                "Desde 2026 trabalho",
            ],
        );
    }

    #[test]
    fn dates_and_days() {
        check(
            Language::Pt,
            &[
                (
                    "a 8 de dezembro de 2026",
                    "a oito de dezembro de dois mil e vinte e seis",
                ),
                (
                    "em 8 de dezembro de 2026",
                    "em oito de dezembro de dois mil e vinte e seis",
                ),
                ("08/12/2026", "oito de dezembro de dois mil e vinte e seis"),
                ("No dia 1 de maio", "No dia um de maio"),
                ("No dia 1º de maio", "No dia primeiro de maio"),
                ("No dia 1.º de maio", "No dia primeiro de maio"),
                ("2 de maio", "dois de maio"),
                ("de 5 a 10 de maio", "de cinco a dez de maio"),
                ("de 1 a 2 de maio", "de um a dois de maio"),
                ("22 de Junho", "vinte e dois de Junho"),
            ],
        );
        as_written(
            Language::Pt,
            &["31/04/2026", "08/13/2026", "41 de maio", "1 de abriu"],
        );
    }

    #[test]
    fn times() {
        check(
            Language::Pt,
            &[
                ("às 18:30", "às dezoito e trinta"),
                ("às 10:15", "às dez e quinze"),
                ("às 21:00.", "às vinte e uma."),
                ("à 1:00", "à uma"),
                ("às 9:05", "às nove e cinco"),
                ("às 18:30 h", "às dezoito horas e trinta"),
                ("às 18h30", "às dezoito horas e trinta"),
                ("às 18:30h", "às dezoito horas e trinta"),
                ("às 21:01", "às vinte e uma e um"),
                ("às 21h", "às vinte e uma horas"),
                ("às 22h.", "às vinte e duas horas."),
                ("à 1h", "à uma hora"),
                ("0h30", "zero horas e trinta"),
                ("23h59", "vinte e três horas e cinquenta e nove"),
                ("das 9h às 14h", "das nove horas às catorze horas"),
                ("das 9:00 às 14:00", "das nove às catorze"),
                ("às 21 h", "às vinte e uma horas"),
                ("dura 12h", "dura doze horas"),
                ("às 18 h 30", "às dezoito horas e trinta"),
                ("às 18 h 21", "às dezoito horas e vinte e um"),
                ("18 h 30", "dezoito horas e trinta"),
                ("às 0 h 05", "às zero horas e cinco"),
            ],
        );
        for (spaced, glued) in [
            ("às 18 h 30", "às 18h30"),
            ("às 18 h 21", "às 18h21"),
            ("às 9 h 01", "às 9h01"),
            ("às 23 h 59", "às 23h59"),
            ("Aberto 18 h 30", "Aberto 18h30"),
        ] {
            assert_eq!(
                sentence(spaced, Language::Pt),
                sentence(glued, Language::Pt),
                "{spaced}"
            );
        }
        as_written(
            Language::Pt,
            &[
                "24h",
                "48h",
                "21hs",
                "18h60",
                "18h3",
                "18h300",
                "18h30min",
                "2h30 min",
                "9h-18h",
                "007h",
                "1,5h",
                "123h",
                "9:30",
                "a escala 1:50",
                "venceu por 21:15",
                // Spaced minutes before a unit, an hour above 23, the hour noun after a clock time.
                "às 18 h 30 min",
                "às 24 h 30",
                "às 14:30 horas",
                "às 9:00 hora",
                // Spaced minutes the time rule does not take: as written up to the end of the
                // whole number and its unit, as the glued shape; the hour noun after the mark.
                "às 9 h 10,5 km",
                "às 9 h 10:30",
                "Aberto 18 h 30-19 h",
                "Aberto 18h30-19h",
                "18 h 60",
                "às 21h horas",
                "às 21 h horas",
                "às 21h Horas",
            ],
        );
        check(
            Language::Pt,
            &[("às 21h hoje", "às vinte e uma horas hoje")],
        );
    }

    #[test]
    fn ordinals_with_a_mark() {
        check(
            Language::Pt,
            &[
                ("no 3.º andar", "no terceiro andar"),
                ("no 3º andar", "no terceiro andar"),
                ("a 1.ª vez", "a primeira vez"),
                ("a 1ª vez", "a primeira vez"),
                ("o 1.º prémio", "o primeiro prémio"),
                ("10.ª", "décima"),
                ("Chegou 2º.", "Chegou segundo."),
                // Only "º" / "°" glued before "C", "F" or a unit is a degree sign.
                ("5ª C", "quinta C"),
                ("a 2ª F", "a segunda F"),
            ],
        );
        as_written(
            Language::Pt,
            &[
                "11.º", "11º", "0º", "1.os", "1.e", "5º C", "5ºC", "3º F", "2º km",
            ],
        );
    }

    #[test]
    fn centuries_and_kings() {
        check(
            Language::Pt,
            &[
                ("século XXI", "século vinte e um"),
                ("séculos XV", "séculos quinze"),
                ("O século V.", "O século quinto."),
                ("século I", "século primeiro"),
                ("século III", "século terceiro"),
                ("século X", "século décimo"),
                ("século XI", "século onze"),
                ("Século IX", "Século nono"),
            ],
        );
        as_written(Language::Pt, &["D. João VI", "século XL"]);
    }

    #[test]
    fn phones() {
        check(
            Language::Pt,
            &[
                (
                    "telefone 912 345 678",
                    "telefone nove um dois, três quatro cinco, seis sete oito",
                ),
                (
                    "+351 912 345 678",
                    "mais três cinco um, nove um dois, três quatro cinco, seis sete oito",
                ),
                (
                    "Me liga no (11) 98765-4321 hoje",
                    "Me liga no onze, nove oito sete seis cinco, quatro três dois um hoje",
                ),
                (
                    "(21) 2345-6789.",
                    "vinte e um, dois três quatro cinco, seis sete oito nove.",
                ),
            ],
        );
        as_written(Language::Pt, &["912 345 678", "(01) 98765-4321"]);
    }

    #[test]
    fn short_forms() {
        check(
            Language::Pt,
            &[
                ("Rua Augusta, n.º 5.", "Rua Augusta, número cinco."),
                ("nº 1000", "número mil"),
                ("O Sr. Silva", "O senhor Silva"),
                ("A Sra. Costa", "A senhora Costa"),
                ("pão, etc.", "pão, etcétera."),
                ("p. ex. maçãs", "por exemplo maçãs"),
                ("a pág. 12 do livro", "a página doze do livro"),
                ("aprox. 30 pessoas", "aproximadamente trinta pessoas"),
                ("Av. Paulista", "avenida Paulista"),
            ],
        );
        as_written(Language::Pt, &["O Dr. Pereira", "A Dra. Lima"]);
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
        check(
            Language::Pt,
            &[
                // Brazilian CLDR data, also for European text ("dezasseis").
                ("A Maria tem 16 anos.", "A Maria tem dezesseis anos."),
                ("1.000.000.000 €", "um bilhão de euros"),
                // "º" without a unit after it may be a degree.
                ("Estão 5º lá fora.", "Estão quinto lá fora."),
                ("25 º", "vinte e cinco º"),
                // Nine digits with no cue among the three words before stay.
                (
                    "Ligue-me para o 912 345 678 esta tarde.",
                    "Ligue-me para o 912 345 678 esta tarde.",
                ),
                ("1,50 £", "1,50 £"),
                ("12,50 £", "doze vírgula cinquenta libras"),
                ("R$ 1.500,00 mil", "R$ 1.500,00 mil"),
                ("BR$ 20", "BR$ vinte"),
                // Not a phone's shape: a bracketed number is a number.
                ("(11) 98765-43210", "(onze) 98765-43210"),
                ("(11) 987-4321", "(onze) 987-4321"),
                ("(11) 98765-4321 5", "(onze) 98765-4321 cinco"),
                ("(11) 98765-4321x", "(onze) 98765-4321x"),
                ("(11)98765-4321", "(onze)98765-4321"),
                ("(11)/98765-4321", "(onze)/98765-4321"),
            ],
        );
    }

    /// The sentences of the measurement (as written) and what they say.
    #[test]
    fn measured_sentences() {
        check(
            Language::Pt,
            &[
                (
                    "Ontem comprei 7 livros novos.",
                    "Ontem comprei sete livros novos.",
                ),
                (
                    "A empresa já tem 1.250 funcionários.",
                    "A empresa já tem 1.250 funcionários.",
                ),
                (
                    "A obra custou 2,5 milhões de euros.",
                    "A obra custou dois vírgula cinco milhões de euros.",
                ),
                (
                    "O saldo da conta é de -200 euros.",
                    "O saldo da conta é de menos duzentos euros.",
                ),
                (
                    "Vieram 21 pessoas à reunião.",
                    "Vieram 21 pessoas à reunião.",
                ),
                ("O café aqui custa 2 €.", "O café aqui custa dois euros."),
                (
                    "A televisão custa R$ 1.500,00.",
                    "A televisão custa mil e quinhentos reais.",
                ),
                (
                    "O livro custa R$ 12,50.",
                    "O livro custa doze reais e cinquenta.",
                ),
                (
                    "A taxa normal do IVA é de 23%.",
                    "A taxa normal do IVA é de vinte e três por cento.",
                ),
                (
                    "Esta noite vai fazer -3 °C em Bragança.",
                    "Esta noite vai fazer menos três graus em Bragança.",
                ),
                (
                    "Vemo-nos a 8 de dezembro de 2026.",
                    "Vemo-nos a oito de dezembro de dois mil e vinte e seis.",
                ),
                (
                    "No dia 1º de maio a loja está fechada.",
                    "No dia primeiro de maio a loja está fechada.",
                ),
                (
                    "O trem sai às 18h30.",
                    "O trem sai às dezoito horas e trinta.",
                ),
                ("A loja fecha às 21h.", "A loja fecha às vinte e uma horas."),
                (
                    "Abrimos das 9h às 14h.",
                    "Abrimos das nove horas às catorze horas.",
                ),
                (
                    "O comboio parte às 18:30.",
                    "O comboio parte às dezoito e trinta.",
                ),
                ("Vivemos no século XXI.", "Vivemos no século vinte e um."),
                (
                    "Mora na Av. Paulista, nº 1000.",
                    "Mora na avenida Paulista, número mil.",
                ),
                (
                    "Vieram aprox. 300 pessoas.",
                    "Vieram aproximadamente 300 pessoas.",
                ),
                (
                    "O Dr. Pereira trabalha neste hospital.",
                    "O Dr. Pereira trabalha neste hospital.",
                ),
            ],
        );
    }
}
