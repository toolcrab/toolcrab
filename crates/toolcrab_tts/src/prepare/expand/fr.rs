//! French words for numbers, units and short forms, as in France: a decimal comma, spaces between
//! digit groups ("12 500", also no-break and narrow no-break spaces). The rules are those of
//! [`romance`] over the tables here; every number word comes from CLDR (`spellout-numbering` for
//! a bare number, a day, a year, a digit, a phone's pair of digits and "pour cent";
//! `spellout-cardinal-masculine` / `-feminine` before a noun and for a time's hour and minutes),
//! except the ordinals 1–10 of the table and a century's ordinal, which is the CLDR cardinal with
//! "ième" ("vingt-et-unième").
//!
//! Invariants:
//! - Words go only into French-evident text: French has a join table, so the evidence rule of
//!   [`mod@crate::prepare`] holds for it (French must beat each of its rivals alone: English,
//!   German, Spanish, Italian and Portuguese). A sentence without a number needs no evidence, so
//!   its short forms are said; a sentence with a number that is not evident goes as written whole.
//! - A number whose words depend on the gender of the noun after it (one that ends in 1 but not in
//!   11, 71 or 91: "un / une", "vingt-et-un / vingt-et-une", "deux cent un / une") stays as written
//!   before an ordinary word and alone; hundreds and thousands carry no gender ("vingt-et-un mille
//!   personnes"). It is said where the token fixes the gender: a currency, a unit or scale of the
//!   tables (each with its gender), "%", a year, a day before its month, a time (feminine), an
//!   ordinal mark. A decimal whose whole part depends on the gender stays as written before a
//!   feminine noun ("1,5 h"; "2,5 h" is "deux virgule cinq heures"); money with cents takes the
//!   currency's gender ("1,50 £" is "une livre cinquante").
//! - `None` from the CLDR rules leaves the token as written.
//! - Ten digits that start with 0 in groups of 2–3 ("06 12 34 56 78") are a phone; in one run, or
//!   with a word that may be a noun after them, only with a cue word ([`PHONE_CUES`],
//!   [`DOUBTFUL_PHONE_CUES`]), as [`Phone`] says. Two-digit groups are said as numbers ("zéro six,
//!   douze, trente-quatre").
//! - `H:MM` is a time only with a cue ([`TIME_BEFORE`], "de … à …", "h" after it) or a two-digit
//!   hour, never with a ratio or score word ([`RATIOS`]) among the three words before it. "18h30",
//!   "18 h 30" and "21h" are times; "21 h" is hours ("vingt-et-une heures"), never "ans".
//!
//! Words chosen: decimals "trois virgule cinq" (1–2 decimals with no leading zero as a number,
//! more or a leading zero digit by digit); money "douze euros cinquante"; ranges "trois à cinq
//! jours"; times "dix-huit heures trente", "vingt-et-une heures", "zéro heure trente"; years and
//! dates with the numbering words ("mille neuf cent quatre-vingt-dix-neuf", not "dix-neuf-cent");
//! day 1 "premier" ("le premier mai"); "un million d'euros", also for "1 M€", with "Md" / "Mds" for
//! "milliard" and "k" for thousands; "M." before a name "monsieur".
//! As written: the gender cases above, ordinals over 10 with digits ("21e"), "1e" (either
//! gender), "1ère", "M", "Md" or "k" after a number with no currency after it ("5 M") or with the
//! sign before the number ("€5 M"), "+33 6 12 34 56 78", "1 000 000 d'euros" (a written-out noun
//! with an elided "d'"), "9h-18h", "18h30min", "18 h 30-19 h", the hour mark before the hour noun
//! ("à 21h heures"), a sign-first amount said with "un" / "une" first after "de" or "que" ("de €1"), a
//! Roman numeral with a mark not right before "siècle".
//! Known ceilings: ARCHITECTURE.md §8 and this file's tests.

use super::super::split::Joins;
use super::Gender::{F, M, N};
use super::ShortKind::{Lead, Number, Plain};
use super::romance::{self, Marks, Phone, Romance, Time, cardinal, forms, phrase, plain_ordinal};
use super::{
    Case, Found, Kind, Lang, Language, Latin, Noun, Phrase, Run, Said, Shape, Short, Token, Value,
    Words, after_hyphened_word, group_space, is, money, named, noun, noun_at, said_once, shape,
    short, written,
};

const CENTIME: Noun = noun(&[], forms("centime", "centimes"), M);
const DOLLAR_CENT: Noun = noun(&[], forms("cent", "cents"), M);
const PENNY: Noun = noun(&[], forms("penny", "pence"), M);
const HOUR: Noun = noun(&["h"], forms("heure", "heures"), F);

static UNITS: [Noun; 20] = [
    noun(&["%"], ["pour cent"; 4], N),
    noun(
        &["km/h"],
        forms("kilomètre par heure", "kilomètres par heure"),
        M,
    ),
    noun(&["km²"], forms("kilomètre carré", "kilomètres carrés"), M),
    noun(&["m²"], forms("mètre carré", "mètres carrés"), M),
    noun(&["m³"], forms("mètre cube", "mètres cubes"), M),
    noun(&["km"], forms("kilomètre", "kilomètres"), M),
    noun(&["cm"], forms("centimètre", "centimètres"), M),
    noun(&["mm"], forms("millimètre", "millimètres"), M),
    noun(&["m"], forms("mètre", "mètres"), M),
    noun(&["kg"], forms("kilo", "kilos"), M),
    noun(&["g"], forms("gramme", "grammes"), M),
    noun(&["ml"], forms("millilitre", "millilitres"), M),
    noun(&["l"], forms("litre", "litres"), M),
    noun(&["°C"], forms("degré", "degrés"), M),
    HOUR,
    noun(&["min"], forms("minute", "minutes"), F),
    noun(&["s"], forms("seconde", "secondes"), F),
    money(&["€", "EUR"], forms("euro", "euros"), M, &CENTIME),
    money(&["$", "USD"], forms("dollar", "dollars"), M, &DOLLAR_CENT),
    money(&["£", "GBP"], forms("livre", "livres"), F, &PENNY),
];

static SCALES: [Noun; 3] = [
    noun(&[], forms("million", "millions"), M),
    noun(&[], forms("milliard", "milliards"), M),
    noun(&[], forms("billion", "billions"), M),
];

static SHORTS: [Short; 8] = [
    short("n°", "numéro", Number),
    short("Mme", "madame", Lead),
    short("p. ex.", "par exemple", Lead),
    short("c.-à-d.", "c'est-à-dire", Lead),
    short("env.", "environ", Lead),
    // Before "av." (avenue): "52 av. J.-C." is "before Christ".
    short("av. J.-C.", "avant Jésus-Christ", Plain),
    short("av.", "avenue", Lead),
    short("etc.", "et cetera", Plain),
];

/// Where a French sentence goes on after a dot: after the dotted pieces of the short forms above
/// (but not after "etc."), never before one of `starts`. French nouns have no capital, so a
/// capital after a short form is a name ("av. Victor-Hugo") or a new sentence; `starts` are the
/// capitalised words (up to an apostrophe: "L'", "C'") that open one and are no name. A dot after
/// digits never goes on.
pub(super) static JOINS: Joins = Joins {
    shorts: &["env", "av", "p", "ex", "c", "d", "j"],
    closers: &["etc"],
    endings: &[],
    starts: &[
        "Le",
        "La",
        "Les",
        "L",
        "Un",
        "Une",
        "Des",
        "Du",
        "De",
        "D",
        "Au",
        "Aux",
        "À",
        "En",
        "Il",
        "Elle",
        "Ils",
        "Elles",
        "On",
        "Nous",
        "Vous",
        "Je",
        "Tu",
        "Ce",
        "Cet",
        "Cette",
        "Ces",
        "C",
        "Ça",
        "Mais",
        "Et",
        "Ou",
        "Donc",
        "Or",
        "Car",
        "Puis",
        "Alors",
        "Ensuite",
        "Enfin",
        "Si",
        "S",
        "Quand",
        "Comme",
        "Que",
        "Qu",
        "Qui",
        "Pour",
        "Par",
        "Dans",
        "Sur",
        "Sous",
        "Avec",
        "Sans",
        "Chez",
        "Entre",
        "Après",
        "Avant",
        "Depuis",
        "Pendant",
        "Aujourd",
        "Hier",
        "Demain",
        "Maintenant",
        "Ici",
        "Merci",
        "Oui",
        "Non",
        "Mon",
        "Ma",
        "Mes",
        "Ton",
        "Ta",
        "Tes",
        "Son",
        "Sa",
        "Ses",
        "Notre",
        "Nos",
        "Votre",
        "Vos",
        "Leur",
        "Leurs",
        "Tout",
        "Tous",
        "Toute",
        "Toutes",
        "Chaque",
        "Plusieurs",
        "Voici",
        "Voilà",
        "Où",
        "Comment",
        "Pourquoi",
        "Combien",
        "Est",
        "Ne",
        "Y",
        "Très",
        "Plus",
        "Moins",
        "Aussi",
        "Encore",
        "Toujours",
        "Jamais",
        "Bien",
        "Bon",
        "Peut",
        "Selon",
    ],
    ordinal_dot: false,
};

const MONTHS: [&str; 12] = [
    "janvier",
    "février",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "août",
    "septembre",
    "octobre",
    "novembre",
    "décembre",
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
        Language::It,
        Language::Pt,
    ],
    scales: &SCALES,
    scales_written: &["mille", "m", "md", "mds", "mm", "k"],
    scale_links: &["de", "d'"],
    homonyms: &["livres"],
    token,
    number,
};

/// A number that ends in 1 but not in 11, 71 or 91 ("un / une", "quatre-vingt-un / -une").
fn gendered(n: u64) -> bool {
    n % 10 == 1 && !matches!(n % 100, 11 | 71 | 91)
}

/// [`Phone::cues`] of ten digits.
const PHONE_CUES: &[&str] = &[
    "tél",
    "téléphone",
    "fax",
    "appelle-moi",
    "appelle-nous",
    "appelez-moi",
    "appelez-nous",
    "rappelle-moi",
    "rappelle-nous",
    "rappelez-moi",
    "rappelez-nous",
];
/// [`Phone::doubtful_cues`]: "un ordinateur portable", "le numéro de dossier", "ce que l'on appelle",
/// "je rappelle que", "joindre une facture", the company WhatsApp.
const DOUBTFUL_PHONE_CUES: &[&str] = &[
    "portable", "mobile", "numéro", "whatsapp", "appelle", "appelez", "appeler", "rappelle",
    "rappelez", "rappeler", "joindre",
];
/// [`Phone::other_numbers`] of ten digits that may start with 0.
const OTHER_NUMBERS: &[&str] = &[
    "référence",
    "réf",
    "dossier",
    "facture",
    "commande",
    "contrat",
    "compte",
    "colis",
    "suivi",
    "série",
    "matricule",
    "isbn",
];
/// Words, lower case, right before a time ("à 9:30").
const TIME_BEFORE: &[&str] = &["à", "vers", "dès"];
/// What may follow a time.
const TIME_AFTER: &[&str] = &["h"];
/// Words, lower case, after which `H:MM` is a ratio or a score ("battu 21:15").
const RATIOS: &[&str] = &[
    "échelle",
    "rapport",
    "ratio",
    "proportion",
    "score",
    "résultat",
    "battu",
    "battus",
    "gagné",
    "perdu",
    "remporté",
    "victoire",
    "défaite",
];

/// The hour in feminine words, the hour noun (singular for 0 and 1), and the minutes in feminine
/// words when there are any.
fn time(r: &Romance, hour: u64, minute: u64, _: Option<&Noun>) -> Option<String> {
    let hour_words = cardinal(r.code, hour, Some(F))?;
    let minutes = if minute > 0 {
        cardinal(r.code, minute, Some(F))?
    } else {
        String::new()
    };
    Some(phrase(&[&hour_words, HOUR.counted(hour <= 1), &minutes]))
}

static FR: Romance = Romance {
    code: "fr",
    gendered,
    // No effect: `gendered` never holds for whole thousands.
    feminine_thousands: false,
    point: "virgule",
    minus: "moins",
    plus: "plus",
    to: "à",
    cents_with: "",
    of: "de",
    date_of: "",
    day_until: "au",
    year_after: &[
        "en",
        "de",
        "depuis",
        "dès",
        "année",
        "entre",
        "jusqu'en",
        "jusqu’en",
        "l'an",
        "l’an",
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ],
    year_links: &["à", "au", "et", "ou"],
    not_nouns: &[
        "à",
        "au",
        "aux",
        "de",
        "du",
        "des",
        "en",
        "et",
        "ou",
        "ni",
        "que",
        "qui",
        "avec",
        "par",
        "pour",
        "sans",
        "sur",
        "sous",
        "dans",
        "chez",
        "vers",
        "le",
        "la",
        "les",
        "un",
        "une",
        "se",
        "ne",
        "est",
        "sont",
        "a",
        "ont",
        "était",
        "fut",
        "y",
        "plus",
        "moins",
        "quand",
        "comme",
        "mais",
        "donc",
        "car",
        "puis",
        "entre",
        "selon",
        "pendant",
        "depuis",
        "mon",
        "ton",
        "son",
        "ma",
        "ta",
        "sa",
        "ce",
        "cet",
        "cette",
        "ces",
        "il",
        "elle",
        "on",
        "nous",
        "vous",
        "je",
        "tu",
        "déjà",
        "aussi",
        "encore",
        "seulement",
    ],
    ordinals: [
        plain_ordinal("premier", "première"),
        plain_ordinal("deuxième", "deuxième"),
        plain_ordinal("troisième", "troisième"),
        plain_ordinal("quatrième", "quatrième"),
        plain_ordinal("cinquième", "cinquième"),
        plain_ordinal("sixième", "sixième"),
        plain_ordinal("septième", "septième"),
        plain_ordinal("huitième", "huitième"),
        plain_ordinal("neuvième", "neuvième"),
        plain_ordinal("dixième", "dixième"),
    ],
    marks: Marks {
        masculine: &["er"],
        dotted: &[],
        feminine: &["re"],
        before_noun: &[],
        neutral: &["e", "ème"],
        glued: &[],
        singular: &[],
        degree_words: &[],
        degree_ends: &[],
    },
    centuries: &[],
    ordinal_centuries: false,
    phone: Phone {
        country: "33",
        digits: 10,
        first: "0",
        cues: PHONE_CUES,
        doubtful_cues: DOUBTFUL_PHONE_CUES,
        other_numbers: Some(OTHER_NUMBERS),
        pairs: true,
        longest: 3,
    },
    time: Time {
        before: TIME_BEFORE,
        range: ("de", "à"),
        after: TIME_AFTER,
        ratios: RATIOS,
        say: time,
        mark_minutes: true,
        dot: false,
    },
    year_set: "spellout-numbering",
    elision: ("d'", "aeiouyhàâéèêëîïôûü"),
    elided: &["de", "que"],
    #[expect(
        clippy::reversed_empty_ranges,
        reason = "an empty range on purpose: French leaves no year as written"
    )]
    written_years: 1..=0,
    first_day_ordinal: true,
};

fn say(lang: &Lang, phrase: Phrase) -> Option<String> {
    romance::say(&FR, lang, phrase)
}

fn token(lang: &Lang, t: &[Token], i: usize) -> Option<Said> {
    century(t, i)
        .or_else(|| monsieur(t, i))
        .or_else(|| romance::token(&FR, lang, t, i))
}

fn number(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    multiple(lang, t, i, run).or_else(|| romance::number(&FR, lang, t, i, run))
}

/// A number at `i` and a short form of thousands, millions or milliards after it: with a currency
/// after that, by its sign or its name, the amount in words ("5 M€", "2,5 Md d'euros", "1,5 k€":
/// "mille cinq cents euros"); with none, both as written ("5 M", "3 K"). Also as written: another
/// short form of one or two letters with a currency sign glued to it ("5 MM€", "5 m€"). `None`
/// for every other word, and for "M." that is [`monsieur`].
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn multiple(lang: &Lang, t: &[Token], i: usize, run: &Run) -> Option<Said> {
    let at = run.end + usize::from(group_space(t.get(run.end)));
    let short = t.get(at).filter(|token| token.kind == Kind::Word)?.text;
    if after_hyphened_word(t, i) || monsieur(t, at).is_some() {
        return None;
    }
    let sign = t.get(at + 1).is_some_and(|sign| {
        (UNITS.iter()).any(|n| n.is_currency() && n.short.contains(&sign.text))
    });
    let scale = match short {
        "M" => Some(&SCALES[0]),
        "Md" | "Mds" => Some(&SCALES[1]),
        "k" | "K" => None,
        _ if sign && short.chars().count() <= 2 => return Some(written(t, i, at + 2)),
        _ => return None,
    };
    let Some(first) = currency(lang, t, at + 1) else {
        return Some(written(t, i, at + 1));
    };
    let words = || {
        let Some(Shape::Amount(value)) = shape(lang, run, true) else {
            return None;
        };
        let value = if scale.is_some() {
            value
        } else {
            thousands(value)?
        };
        let (unit, next, dot) = said_once(lang, t, &value, scale, first);
        let phrase = Phrase::Amount {
            value,
            case: Case::Nom,
            gender: unit.gender,
            scale,
            unit: Some(unit),
        };
        let words = say(lang, phrase)?;
        Some((format!("{words}{}", if dot { "." } else { "" }), next))
    };
    Some(words().map_or_else(
        || written(t, i, first.1),
        |said| romance::elision(&FR, t, i, said),
    ))
}

/// The currency at `j` after a short form of a multiple ("€", " €", " d'euros"): the noun, the index after it and whether its dot ends the sentence.
/// `None` for a sign glued to a number after it ("5 M €6").
fn currency(lang: &Lang, t: &[Token], j: usize) -> Option<(&'static Noun, usize, bool)> {
    let by_sign = match noun_at(lang, lang.units, t, j) {
        Some(Found::Short(unit, next, dot))
            if !is(t.get(j), Kind::Space) || group_space(t.get(j)) =>
        {
            (!is(t.get(next), Kind::Num)).then_some((unit, next, dot))
        }
        _ => named(lang, t, j),
    };
    by_sign.filter(|(unit, ..)| unit.is_currency())
}

/// `value` times 1000; `None` with more than 3 decimals.
fn thousands(value: Value) -> Option<Value> {
    Some(match value {
        Value::Int(n) => Value::Int(n.checked_mul(1000)?),
        Value::Range(a, b) => Value::Range(a.checked_mul(1000)?, b.checked_mul(1000)?),
        Value::Decimal(n, digits) if digits.len() <= 3 => {
            let part: u64 = format!("{digits:0<3}").parse().ok()?;
            Value::Int(n.checked_mul(1000)?.checked_add(part)?)
        }
        Value::Decimal(..) => return None,
    })
}

/// A Roman numeral 1–30 with a mark glued ("XXIe", "Ier", "XIXème"), a space and "siècle" or
/// "siècles" after it: the ordinal's words ("vingt-et-unième").
fn century(t: &[Token], i: usize) -> Option<Said> {
    let n = ["ème", "er", "e"]
        .iter()
        .find_map(|mark| t[i].text.strip_suffix(mark).and_then(romance::roman))?;
    let century = is(t.get(i + 1), Kind::Space)
        && t.get(i + 2)
            .is_some_and(|word| ["siècle", "siècles"].contains(&word.text.to_lowercase().as_str()));
    if !century {
        return None;
    }
    let words = match FR.ordinals.get(usize::try_from(n).ok()? - 1) {
        Some(row) => row.masculine.to_owned(),
        None => {
            let cardinal = cardinal(FR.code, n, None)?;
            let stem = if let Some(head) = cardinal.strip_suffix("cinq") {
                format!("{head}cinqu")
            } else if let Some(head) = cardinal.strip_suffix("neuf") {
                format!("{head}neuv")
            } else {
                cardinal.strip_suffix('e').unwrap_or(&cardinal).to_owned()
            };
            format!("{stem}ième")
        }
    };
    Some((words, i + 1))
}

/// Capitalised words that may stand before "M." and are no first name, beyond [`Joins::starts`]:
/// greetings, adverbs, prepositions, determiners, days, verbs and forms of address to the reader. Not a title: after
/// "Monsieur" or "Docteur" the "M." is an initial.
const BEFORE_MONSIEUR: &[&str] = &[
    "Bonjour",
    "Bonsoir",
    "Salut",
    "Coucou",
    "Allô",
    "Allo",
    "Cher",
    "Bienvenue",
    "Félicitations",
    "Bravo",
    "Adieu",
    "Désolé",
    "Désolée",
    "Pardon",
    "Attention",
    "Ainsi",
    "Certes",
    "Cependant",
    "Pourtant",
    "Toutefois",
    "Néanmoins",
    "Désormais",
    "Finalement",
    "Heureusement",
    "Malheureusement",
    "Parfois",
    "Souvent",
    "Récemment",
    "Actuellement",
    "Soudain",
    "Hélas",
    "Lorsque",
    "Puisque",
    "Quoique",
    "Ni",
    "Soit",
    "Contre",
    "Vers",
    "Dès",
    "Devant",
    "Derrière",
    "Malgré",
    "Parmi",
    "Outre",
    "Sauf",
    "Hormis",
    "Excepté",
    "Envers",
    "Concernant",
    "Suivant",
    "Lundi",
    "Mardi",
    "Mercredi",
    "Jeudi",
    "Vendredi",
    "Samedi",
    "Dimanche",
    "Appelez",
    "Contactez",
    "Demandez",
    "Prévenez",
    "Remerciez",
    "Voyez",
    "Appeler",
    "Contacter",
    "Demander",
    "Prévenir",
    "Remercier",
    "Voir",
    "Était",
    "Sont",
    "Bientôt",
    "Aussitôt",
    "Tantôt",
    "Autrefois",
    "Jadis",
    "Auparavant",
    "Dernièrement",
    "Prochainement",
    "Immédiatement",
    "Soudainement",
    "Évidemment",
    "Effectivement",
    "Apparemment",
    "Naturellement",
    "Certainement",
    "Probablement",
    "Justement",
    "Également",
    "Notamment",
    "Seulement",
    "Généralement",
    "Habituellement",
    "Officiellement",
    "Personnellement",
    "Premièrement",
    "Deuxièmement",
    "Autrement",
    "Sinon",
    "Bref",
    "Ailleurs",
    "Partout",
    "Là",
    "Même",
    "Seul",
    "Quel",
    "Aucun",
    "Dont",
    "Jusque",
    "Hors",
    "Via",
    "Moyennant",
    "Nonobstant",
    "Signé",
    "Saluez",
    "Félicitez",
    "Accueillez",
    "Accompagnez",
    "Rencontrez",
    "Suivez",
    "Écoutez",
    "Regardez",
    "Informez",
    "Rappelez",
    "Rejoignez",
    "Invitez",
    "Attendez",
    "Consultez",
    "Interrogez",
    "Aidez",
    "Laissez",
    "Excusez",
    "Saluons",
    "Remercions",
    "Félicitons",
    "Accueillons",
    "Écoutons",
    "Rencontrer",
    "Rappeler",
    "Informer",
    "Saluer",
    "Inviter",
    "Étaient",
    "Seront",
];

/// Whether `word` is capitalised and may be a first name: no word that opens a sentence
/// ([`Joins::starts`], [`BEFORE_MONSIEUR`]) and no lower-case word after an elision ("D'après").
fn first_name(word: &Token) -> bool {
    let elided = word
        .text
        .split_once(['\'', '’', 'ʼ'])
        .is_some_and(|(_, rest)| rest.starts_with(char::is_lowercase));
    word.kind == Kind::Word
        && word.text.starts_with(char::is_uppercase)
        && !elided
        && !JOINS.starts.contains(&word.text)
        && !BEFORE_MONSIEUR.contains(&word.text)
}

/// "M." before a capitalised word that does not open a sentence ([`Joins::starts`]), not after an
/// initial or a [`first_name`] ("J. M. Dupont", "J.-M. Dupont", "Pierre M. Dupont"; "Selon M.
/// Martin" and "Bonjour M. Martin" are "monsieur"): "monsieur".
///
/// Decision record: `docs/adr/0103-tts-numbers-only-when-sure.md`.
fn monsieur(t: &[Token], i: usize) -> Option<Said> {
    let initial = i >= 1 && t[i - 1].text == "-"
        || i >= 2
            && t[i - 1].kind == Kind::Space
            && (t[i - 2].text == "." || first_name(&t[i - 2]));
    let name = t.get(i + 1).is_some_and(|dot| dot.text == ".")
        && is(t.get(i + 2), Kind::Space)
        && t.get(i + 3).is_some_and(|word| {
            word.kind == Kind::Word
                && word.text.starts_with(char::is_uppercase)
                && !JOINS.starts.contains(&word.text)
        });
    (t[i].text == "M" && name && !initial).then(|| ("monsieur".to_owned(), i + 2))
}

#[cfg(test)]
mod tests {
    use super::super::{as_written, check, sentence};
    use crate::prepare::Language;

    #[test]
    fn gender_free_numbers_are_said_everywhere() {
        check(
            Language::Fr,
            &[
                ("0", "zéro"),
                ("7 livres", "sept livres"),
                ("11 maisons", "onze maisons"),
                ("20 personnes", "vingt personnes"),
                ("71 ans", "soixante-et-onze ans"),
                ("80 ans", "quatre-vingts ans"),
                ("91 ans", "quatre-vingt-onze ans"),
                ("100 personnes", "cent personnes"),
                ("111 pages", "cent onze pages"),
                ("200 pages", "deux cents pages"),
                ("350 places", "trois cent cinquante places"),
                ("1000", "mille"),
                ("1 250 salariés", "mille deux cent cinquante salariés"),
                ("4500 habitants", "quatre mille cinq cents habitants"),
                ("12 500 personnes", "douze mille cinq cents personnes"),
                ("12\u{202F}500", "douze mille cinq cents"),
                ("12\u{A0}500", "douze mille cinq cents"),
                ("21 000 personnes", "vingt-et-un mille personnes"),
                ("21 000", "vingt-et-un mille"),
                (
                    "3 400 000 habitants",
                    "trois millions quatre cent mille habitants",
                ),
                ("1 000 000", "un million"),
                ("2 000 000 de personnes", "deux millions de personnes"),
                ("Le bus 91 passe.", "Le bus quatre-vingt-onze passe."),
            ],
        );
    }

    /// A number that ends in 1 but not in 11, 71 or 91 needs the noun's gender: as written before
    /// an ordinary word and alone.
    #[test]
    fn gender_dependent_numbers_stay_before_a_word_and_alone() {
        as_written(
            Language::Fr,
            &[
                "1",
                "21",
                "21 filles",
                "31 ans",
                "61 filles",
                "81 personnes",
                "101 dalmatiens",
                "201 pages",
                "1001 nuits",
                "1 251 salariés",
                "1 000 001",
                "J'en ai 1.",
            ],
        );
    }

    #[test]
    fn a_unit_or_currency_fixes_the_gender() {
        check(
            Language::Fr,
            &[
                ("1 €", "un euro"),
                ("21 €", "vingt-et-un euros"),
                ("201 €", "deux cent un euros"),
                ("1 euro", "un euro"),
                ("21 euros", "vingt-et-un euros"),
                ("1 h", "une heure"),
                ("21 h", "vingt-et-une heures"),
                ("201 h", "deux cent une heures"),
                ("21 min", "vingt-et-une minutes"),
                ("1 £", "une livre"),
                ("21 heures", "vingt-et-une heures"),
                ("21 %", "vingt-et-un pour cent"),
                ("101 %", "cent un pour cent"),
                ("1 km", "un kilomètre"),
                ("81 km", "quatre-vingt-un kilomètres"),
                ("21 millions", "vingt-et-un millions"),
                ("21 000 €", "vingt-et-un mille euros"),
                ("21 000 livres", "vingt-et-un mille livres"),
                ("1 001 000 h", "un million mille heures"),
            ],
        );
    }

    /// Round millions take "de" before a counted unit, "d'" before a vowel or a mute h, none before
    /// "%"; before another word that may be a noun they stay as written.
    #[test]
    fn round_millions_before_a_word() {
        check(
            Language::Fr,
            &[
                ("1 000 000 €", "un million d'euros"),
                ("1 000 000 euros", "un million d'euros"),
                ("2 000 000 €", "deux millions d'euros"),
                ("1 000 000 h", "un million d'heures"),
                ("1 000 000 litres", "un million de litres"),
                ("3 000 000 dollars", "trois millions de dollars"),
                ("1 000 000 000 €", "un milliard d'euros"),
                ("1 000 000 %", "un million pour cent"),
                ("1 200 000 €", "un million deux cent mille euros"),
                ("€1 000 000", "un million d'euros"),
                ("1 000 000 de personnes", "un million de personnes"),
                ("1 000 000 et plus", "un million et plus"),
                ("1 000 000.", "un million."),
                ("2,5 millions d'euros", "deux virgule cinq millions d'euros"),
                ("1 million d'euros", "un million d'euros"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "1 000 000 habitants",
                "1 000 000 Habitants",
                "1 000 000 années",
                "€5 millions",
                "$5 millions",
                "US$5",
            ],
        );
    }

    #[test]
    fn a_currency_named_again_is_said_once() {
        check(
            Language::Fr,
            &[
                ("€1 000 000 d'euros", "un million d'euros"),
                ("€1 000 000 d’euros.", "un million d'euros."),
                ("€2.000.000 d'euros", "deux millions d'euros"),
                (
                    "Il a payé €3 000 000 d'euros en mai.",
                    "Il a payé trois millions d'euros en mai.",
                ),
                ("$1 000 000 de dollars", "un million de dollars"),
                ("€1 000 000 euros", "un million d'euros"),
                ("€1 000 000 d'aide", "un million d'euros d'aide"),
                ("$1 000 000 d'euros", "un million de dollars d'euros"),
                (
                    "€1 000 000 d'euros-obligations",
                    "un million d'euros d'euros-obligations",
                ),
                ("€1 000 000\nd'euros", "un million d'euros\nd'euros"),
                ("£10 de livres", "dix livres de livres"),
                ("£12,50 de livres", "douze livres cinquante de livres"),
                (
                    "J'ai acheté £10 de livres d'occasion.",
                    "J'ai acheté dix livres de livres d'occasion.",
                ),
                ("£1 000 000 de livres", "un million de livres"),
                ("£10 livres", "dix livres"),
            ],
        );
        as_written(Language::Fr, &["€1 million d'euros", "€5 millions d'euros"]);
    }

    #[test]
    fn a_currency_named_again_after_its_sign_is_said_once() {
        check(
            Language::Fr,
            &[
                ("1 000 000 € d'euros", "un million d'euros"),
                ("1 000 000 € d’euros.", "un million d'euros."),
                ("5 € euros", "cinq euros"),
                ("5 £ livres", "cinq livres"),
                ("1 000 000 £ de livres", "un million de livres"),
                ("10 £ de livres", "dix livres de livres"),
                ("0 £ de livres", "zéro livres de livres"),
                (
                    "1 500 000 £ de livres",
                    "un million cinq cent mille livres de livres",
                ),
                ("12,50 £ de livres", "douze livres cinquante de livres"),
                ("5 € EUR", "cinq euros"),
                ("12,50 € euros", "douze euros cinquante"),
                (
                    "Il a payé 3 000 000 € d'euros en mai.",
                    "Il a payé trois millions d'euros en mai.",
                ),
                ("1 000 000 € d'aide", "un million d'euros d'aide"),
                ("1 000 000 € de dollars", "un million d'euros de dollars"),
                (
                    "1 000 000 € d'euros-obligations",
                    "un million d'euros d'euros-obligations",
                ),
                ("1 000 000 €\nd'euros", "un million d'euros\nd'euros"),
                ("5 € €6", "cinq euros six euros"),
                ("5 € 6 €", "cinq euros six euros"),
                (
                    "10 h d'heures supplémentaires",
                    "dix heures d'heures supplémentaires",
                ),
            ],
        );
    }

    #[test]
    fn multiples_of_a_currency() {
        check(
            Language::Fr,
            &[
                ("5 M€", "cinq millions d'euros"),
                ("5 M€.", "cinq millions d'euros."),
                ("5M€", "cinq millions d'euros"),
                ("5 M €", "cinq millions d'euros"),
                ("5\u{A0}M\u{202F}€", "cinq millions d'euros"),
                ("5 M EUR.", "cinq millions d'euros."),
                ("1 M€", "un million d'euros"),
                ("21 M€", "vingt-et-un millions d'euros"),
                ("2,5 M€", "deux virgule cinq millions d'euros"),
                ("5-10 M€", "cinq à dix millions d'euros"),
                ("-5 M€", "moins cinq millions d'euros"),
                ("5 M$", "cinq millions de dollars"),
                ("5 M£", "cinq millions de livres"),
                ("5 M d'euros", "cinq millions d'euros"),
                ("5 M de dollars", "cinq millions de dollars"),
                ("5 M€ d'euros", "cinq millions d'euros"),
                ("2 k€ d'euros", "deux mille euros"),
                ("2 k£ de livres", "deux mille livres de livres"),
                ("1,5 k£ de livres", "mille cinq cents livres de livres"),
                ("2 k£ livres", "deux mille livres"),
                ("1000 k£ de livres", "un million de livres"),
                ("5 M£ de livres", "cinq millions de livres"),
                ("2,5 M£ de livres", "deux virgule cinq millions de livres"),
                (
                    "La bibliothèque a acheté 2 k£ de livres.",
                    "La bibliothèque a acheté deux mille livres de livres.",
                ),
                ("5 M€ 2024", "cinq millions d'euros deux mille vingt-quatre"),
                ("3 Md€", "trois milliards d'euros"),
                ("3 Mds €", "trois milliards d'euros"),
                ("2,5 Mds d'euros", "deux virgule cinq milliards d'euros"),
                ("1 k€", "mille euros"),
                ("200 k€", "deux cent mille euros"),
                ("1,5 k€", "mille cinq cents euros"),
                ("5-10 K€", "cinq mille à dix mille euros"),
                (
                    "Le chantier a coûté 12,3 M€ en 2019, dont 800 k€ de retard.",
                    "Le chantier a coûté douze virgule trois millions d'euros en deux mille \
                     dix-neuf, dont huit cent mille euros de retard.",
                ),
                ("Les 5 M. Martin", "Les cinq monsieur Martin"),
                ("5 m", "cinq mètres"),
                ("5 M €6", "5 M six euros"),
            ],
        );
    }

    /// With no currency after it, or with the sign before the number, a short form of a multiple
    /// may be another thing: the number stays with it.
    #[test]
    fn an_unsure_multiple_stays_whole() {
        as_written(
            Language::Fr,
            &[
                "5 M",
                "5 M.",
                "2,5 M",
                "5 Md",
                "5 k",
                "5 K",
                "2 M de personnes",
                "2 M d'abonnés",
                "5 MM€",
                "5 m€",
                "5 M€6",
                "€5 M",
                "€5 M d'euros",
                "€5 M€",
                "€5 Md",
                "€5 Mds",
                "€5 k",
                "$5 M",
                "a-5 M€",
                "1,2345 k€",
                "10-5 M€",
                "un budget de 1 M€",
                "Il a payé €5 M en mai.",
            ],
        );
    }

    #[test]
    fn decimals_percent_units() {
        check(
            Language::Fr,
            &[
                ("3,5", "trois virgule cinq"),
                ("0,05", "zéro virgule zéro cinq"),
                ("3,141", "trois virgule un quatre un"),
                ("3,50", "trois virgule cinquante"),
                ("3,5 litres", "trois virgule cinq litres"),
                ("1,75 mètre", "un virgule soixante-quinze mètre"),
                ("1,5 km", "un virgule cinq kilomètres"),
                ("2,5 h", "deux virgule cinq heures"),
                ("21,5 %", "vingt-et-un virgule cinq pour cent"),
                (
                    "1 250,5 km",
                    "mille deux cent cinquante virgule cinq kilomètres",
                ),
                ("15 %", "quinze pour cent"),
                ("15\u{202F}%", "quinze pour cent"),
                ("2,5 %", "deux virgule cinq pour cent"),
                ("130 km/h", "cent trente kilomètres par heure"),
                ("5 kg", "cinq kilos"),
                ("500 g", "cinq cents grammes"),
                ("80 m²", "quatre-vingts mètres carrés"),
                ("357 km²", "trois cent cinquante-sept kilomètres carrés"),
                ("3 m³", "trois mètres cubes"),
                ("25 °C", "vingt-cinq degrés"),
                ("-3 °C", "moins trois degrés"),
                ("(-1,5 °C)", "(moins un virgule cinq degrés)"),
                ("2 l de lait", "deux litres de lait"),
                ("250 ml", "deux cent cinquante millilitres"),
                ("45 min", "quarante-cinq minutes"),
                ("7 h", "sept heures"),
                ("48 h", "quarante-huit heures"),
                ("30 s", "trente secondes"),
                ("5 cm", "cinq centimètres"),
                ("3 mm", "trois millimètres"),
                ("15 km", "quinze kilomètres"),
                ("-200 euros", "moins deux cents euros"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "1,5",
                "1,5 h",
                "21,5 h",
                "1,5 min",
                "-21 personnes",
                "100km",
                "5x",
                "a-5",
            ],
        );
    }

    #[test]
    fn money() {
        check(
            Language::Fr,
            &[
                ("2 €", "deux euros"),
                ("12,50 €", "douze euros cinquante"),
                ("12,50€", "douze euros cinquante"),
                ("12,50\u{A0}€", "douze euros cinquante"),
                ("12,5 €", "douze euros cinquante"),
                ("12,05 €", "douze euros cinq"),
                ("12,00 €", "douze euros"),
                ("1,50 €", "un euro cinquante"),
                ("0,50 €", "cinquante centimes"),
                ("0,01 €", "un centime"),
                ("0,21 €", "vingt-et-un centimes"),
                ("850 €", "huit cent cinquante euros"),
                ("€15", "quinze euros"),
                ("$20", "vingt dollars"),
                ("20 $", "vingt dollars"),
                ("25 EUR", "vingt-cinq euros"),
                ("1 250,50 €", "mille deux cent cinquante euros cinquante"),
                ("1,50 £", "une livre cinquante"),
                ("0,50 £", "cinquante pence"),
                ("1 000 000,50 €", "un million d'euros cinquante"),
            ],
        );
        as_written(Language::Fr, &["12,505 €"]);
    }

    #[test]
    fn ranges() {
        check(
            Language::Fr,
            &[
                ("3–5 jours", "trois à cinq jours"),
                ("6–10 ans", "six à dix ans"),
                ("10-15 %", "dix à quinze pour cent"),
                ("1-2 h", "une à deux heures"),
                ("21-31 h", "vingt-et-une à trente-et-une heures"),
                ("20-21 €", "vingt à vingt-et-un euros"),
                ("1-2 €", "un à deux euros"),
                ("200-300 personnes", "deux cents à trois cents personnes"),
                ("2-3", "deux à trois"),
            ],
        );
        as_written(
            Language::Fr,
            &["5-3 jours", "2-2", "1-2 personnes", "20-21 personnes"],
        );
    }

    /// Years take the numbering words; one whose words depend on a gender is said only in a year
    /// context.
    #[test]
    fn years() {
        check(
            Language::Fr,
            &[
                (
                    "En 1999, j'ai déménagé.",
                    "En mille neuf cent quatre-vingt-dix-neuf, j'ai déménagé.",
                ),
                ("en 1875", "en mille huit cent soixante-quinze"),
                ("en 2001 à Nantes", "en deux mille un à Nantes"),
                ("en 2021", "en deux mille vingt-et-un"),
                ("en 1981", "en mille neuf cent quatre-vingt-un"),
                ("depuis 2001, rien", "depuis deux mille un, rien"),
                ("l'an 2001", "l'an deux mille un"),
                ("jusqu'en 2021", "jusqu'en deux mille vingt-et-un"),
                ("décembre 2021", "décembre deux mille vingt-et-un"),
                (
                    "de 2010 à 2021",
                    "de deux mille dix à deux mille vingt-et-un",
                ),
                (
                    "entre 2001 et 2005",
                    "entre deux mille un et deux mille cinq",
                ),
                ("1999", "mille neuf cent quatre-vingt-dix-neuf"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "2001",
                "2021 personnes",
                "en 2001 personnes",
                "en 2101",
                "entre 2001 et 2021 personnes",
            ],
        );
    }

    #[test]
    fn dates_and_days() {
        check(
            Language::Fr,
            &[
                ("08/12/2026", "huit décembre deux mille vingt-six"),
                ("8/12/2026", "huit décembre deux mille vingt-six"),
                ("01/05/2026", "premier mai deux mille vingt-six"),
                ("1/5/2021", "premier mai deux mille vingt-et-un"),
                ("29/02/2024", "vingt-neuf février deux mille vingt-quatre"),
                ("08.12.2026", "huit décembre deux mille vingt-six"),
                ("2026-12-08", "huit décembre deux mille vingt-six"),
                (
                    "le 8 décembre 2026",
                    "le huit décembre deux mille vingt-six",
                ),
                ("le 1 mai", "le premier mai"),
                ("Le 1 mai", "Le premier mai"),
                ("le 1er mai", "le premier mai"),
                ("le 21 mai", "le vingt-et-un mai"),
                ("le 31 Décembre", "le trente-et-un Décembre"),
                ("du 5 au 10 mai", "du cinq au dix mai"),
                ("du 1 au 21 mai", "du premier au vingt-et-un mai"),
                ("du 1er au 5 mai", "du premier au cinq mai"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "31/04/2026",
                "08/12/0999",
                "08-12-2026",
                "08/13/2026",
                "8/12",
                "08/12/26",
                "1/2",
                "24/7",
                "41 mai",
                "21 de mai",
            ],
        );
    }

    #[test]
    fn times() {
        check(
            Language::Fr,
            &[
                ("à 18:30", "à dix-huit heures trente"),
                ("à 18:30 h", "à dix-huit heures trente"),
                ("à 21:00.", "à vingt-et-une heures."),
                ("de 9:00 à 14:00", "de neuf heures à quatorze heures"),
                ("à 1:00", "à une heure"),
                ("à 2:00", "à deux heures"),
                ("à 0:30", "à zéro heure trente"),
                ("à 9:05", "à neuf heures cinq"),
                ("à 21:01", "à vingt-et-une heures une"),
                ("18:30", "dix-huit heures trente"),
                ("à 18 h 30", "à dix-huit heures trente"),
                ("à 18h30", "à dix-huit heures trente"),
                ("18h30", "dix-huit heures trente"),
                ("18h 30", "dix-huit heures trente"),
                ("18 h30", "dix-huit heures trente"),
                ("18h05", "dix-huit heures cinq"),
                ("23h59", "vingt-trois heures cinquante-neuf"),
                ("10h15", "dix heures quinze"),
                ("1h30", "une heure trente"),
                ("à 0 h 30", "à zéro heure trente"),
                ("à 21h", "à vingt-et-une heures"),
                ("21h.", "vingt-et-une heures."),
                ("5h ce matin", "cinq heures ce matin"),
                ("à 21 h", "à vingt-et-une heures"),
                ("à 1 h", "à une heure"),
                ("de 9 h à 14 h", "de neuf heures à quatorze heures"),
                ("de 9h à 18h", "de neuf heures à dix-huit heures"),
                ("2 h 30 min", "deux heures trente minutes"),
                ("à 18 h 30 ce soir", "à dix-huit heures trente ce soir"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "9:30",
                "24:00",
                "18:60",
                "14:30:00",
                "le score 21:15",
                "battu 21:15",
                "à l'échelle 1:50",
                "gagné 3:1",
                "24h",
                "18h60",
                "18h5",
                "123h30",
                "007h30",
                "2h30min",
                "18h30min",
                "18h30x",
                "9h-18h",
                "18h30-19h30",
            ],
        );
        for text in ["a las 18h30", "21h"] {
            assert_eq!(sentence(text, Language::Es), text);
        }
    }

    #[test]
    fn ordinals_with_a_mark() {
        check(
            Language::Fr,
            &[
                ("au 3e étage", "au troisième étage"),
                ("fini 2e du tournoi", "fini deuxième du tournoi"),
                ("la 1re fois", "la première fois"),
                ("le 1er prix", "le premier prix"),
                ("1er", "premier"),
                ("1re", "première"),
                ("2ème", "deuxième"),
                ("3ème étage", "troisième étage"),
                ("10e", "dixième"),
            ],
        );
        as_written(
            Language::Fr,
            &["1e", "1e fois", "1ème", "11e", "21e", "0e", "01e", "1ère"],
        );
    }

    #[test]
    fn centuries() {
        check(
            Language::Fr,
            &[
                ("au XXIe siècle", "au vingt-et-unième siècle"),
                ("XIXe siècle", "dix-neuvième siècle"),
                ("XXVe siècle", "vingt-cinquième siècle"),
                ("XIIIe siècle", "treizième siècle"),
                ("XXe siècle", "vingtième siècle"),
                ("XXème siècle", "vingtième siècle"),
                ("XXXe siècle", "trentième siècle"),
                ("Ier siècle", "premier siècle"),
                ("IIe siècle", "deuxième siècle"),
                ("XVIe siècles", "seizième siècles"),
                ("XXIe Siècle", "vingt-et-unième Siècle"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "XXIe",
                "XXIe et",
                "XXXIe siècle",
                "xxie siècle",
                "XXI siècle",
                "Louis XIV",
                "siècle XXI",
            ],
        );
    }

    /// A cue that always means a phone counts anywhere before it in the clause; one with another
    /// meaning does too, but not over a thing with its own number ("l'on appelle le dossier").
    #[test]
    fn a_phone_far_from_its_cue() {
        const PAIRS: &str = "zéro six, douze, trente-quatre, cinquante-six, soixante-dix-huit";
        for before in [
            "Le téléphone de la maison de ma mère est le",
            "Appelez-nous dès demain matin au",
            "Appelle vite le",
            "Appelez notre service client au",
            "Vous pouvez joindre toute notre équipe au",
            "Le numéro de ma mère à Lyon est le",
            "Pour une facture, appelez notre service client au",
            "Le numéro de dossier manque, appelez le service client au",
        ] {
            for phone in ["0612345678", "06 12 34 56 78", "06-12-34-56-78"] {
                assert_eq!(
                    sentence(&format!("{before} {phone}."), Language::Fr),
                    format!("{before} {PAIRS}."),
                    "{before} {phone}"
                );
            }
        }
        as_written(
            Language::Fr,
            &[
                "Ce que l'on appelle le dossier Martin est le 0612345678.",
                "Il faut joindre au dossier la facture 0612345678.",
                "Cet ordinateur portable porte la référence 0612345678.",
                "Le numéro ISBN de ce livre est le 0306406152.",
                "Appelez notre service client ; le code est 0612345678.",
            ],
        );
        check(
            Language::Fr,
            &[(
                "Appelez les 3 clients de la liste au 0612345678.",
                "Appelez les trois clients de la liste au 0612345678.",
            )],
        );
    }

    /// A cue with another meaning far from a number that has no phone's shape changes nothing.
    #[test]
    fn no_phone_far_from_a_doubtful_cue() {
        for number in [
            "061234567",
            "06123456789",
            "0012345678",
            "0612345678 €",
            "0612345678 euros",
            "06.12.34.56.78",
            "+33 6 12 34 56 78",
            "+33612345678",
            "0033612345678",
            "0612",
        ] {
            as_written(
                Language::Fr,
                &[&format!("Appelez notre service client au {number}")],
            );
        }
        check(
            Language::Fr,
            &[
                ("numéro 5", "numéro cinq"),
                ("Il appelle 3 amis", "Il appelle trois amis"),
                (
                    "Il appelle tous les jours 3 amis",
                    "Il appelle tous les jours trois amis",
                ),
            ],
        );
    }

    /// Ten digits in one run after a cue are said in pairs.
    #[test]
    fn phones_in_one_run() {
        check(
            Language::Fr,
            &[(
                "Appelez le 0612345678",
                "Appelez le zéro six, douze, trente-quatre, cinquante-six, soixante-dix-huit",
            )],
        );
        as_written(Language::Fr, &["Le 0612345678", "+33 612345678"]);
    }

    #[test]
    fn phones() {
        check(
            Language::Fr,
            &[
                (
                    "Appelle-moi au 06 12 34 56 78 ce soir.",
                    "Appelle-moi au zéro six, douze, trente-quatre, cinquante-six, \
                     soixante-dix-huit ce soir.",
                ),
                (
                    "01 23 45 67 89",
                    "zéro un, vingt-trois, quarante-cinq, soixante-sept, quatre-vingt-neuf",
                ),
                (
                    "06-12-34-56-78",
                    "zéro six, douze, trente-quatre, cinquante-six, soixante-dix-huit",
                ),
                (
                    "01 00 00 00 00",
                    "zéro un, zéro zéro, zéro zéro, zéro zéro, zéro zéro",
                ),
                (
                    "06 123 456 78",
                    "zéro six, un deux trois, quatre cinq six, soixante-dix-huit",
                ),
                (
                    "appelez le 06 12 34 56 78 personnes",
                    "appelez le zéro six, douze, trente-quatre, cinquante-six, \
                     soixante-dix-huit personnes",
                ),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "06 12 34 56 78 personnes",
                "06 12 34 56 78 €",
                "06.12.34.56.78",
                "0612345678",
                "06 12 34 56",
                "06 12 34 56 78 90",
                "16 12 34 56 78",
                "+33 6 12 34 56 78",
            ],
        );
    }

    #[test]
    fn short_forms() {
        check(
            Language::Fr,
            &[
                ("au n° 5 de la rue", "au numéro cinq de la rue"),
                ("n°5", "numéro cinq"),
                ("N° 12", "Numéro douze"),
                ("M. Dupont arrive", "monsieur Dupont arrive"),
                ("(M. Dupont)", "(monsieur Dupont)"),
                ("Mme Martin", "madame Martin"),
                (
                    "des fruits, p. ex. des pommes",
                    "des fruits, par exemple des pommes",
                ),
                ("P. ex. des pommes", "Par exemple des pommes"),
                (
                    "complet, c.-à-d. on attend",
                    "complet, c'est-à-dire on attend",
                ),
                ("env. 300 personnes", "environ trois cents personnes"),
                ("au 12 av. Victor-Hugo", "au douze avenue Victor-Hugo"),
                ("en 52 av. J.-C.", "en cinquante-deux avant Jésus-Christ."),
                ("du pain, etc.", "du pain, et cetera."),
                ("du pain, etc. et plus", "du pain, et cetera et plus"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "n° un",
                "J. M. Dupont",
                "J.-M. Dupont",
                "Pierre M. Dupont",
                "Je prends la taille M. Merci beaucoup pour votre aide.",
                "Prenez la ligne M. Ensuite descendez à la gare.",
                "Cette robe existe en taille S, M. Elle coûte cher.",
                "la lettre M.",
                "M. dupont",
                "M.Dupont",
                "M: Dupont",
                "mme Martin",
                "Le Dr Leroy",
            ],
        );
    }

    /// The dot of each short form lets the sentence go on, unless it closes a clause.
    #[test]
    fn every_dotted_short_form_goes_on() {
        use super::{JOINS, SHORTS};
        let pieces = SHORTS.iter().flat_map(|short| {
            let parts: Vec<&str> = short.from.split('.').collect();
            parts[..parts.len() - 1].to_vec()
        });
        for piece in pieces {
            let letters: String = piece
                .chars()
                .rev()
                .take_while(|c| c.is_alphabetic())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let lower = letters.to_lowercase();
            assert!(
                JOINS.shorts.contains(&lower.as_str()) || JOINS.closers.contains(&lower.as_str()),
                "{piece}"
            );
        }
    }

    #[test]
    fn known_ceilings() {
        check(
            Language::Fr,
            &[
                ("1,01 €", "un euro un"),
                ("0 h", "zéro heures"),
                ("24h/24", "24h/vingt-quatre"),
                ("XVe et XVIe siècles", "XVe et seizième siècles"),
                ("18 h 30 personnes", "dix-huit heures trente personnes"),
                ("$ 5", "$ cinq"),
                ("2er", "deuxième"),
                (
                    "1990-1995",
                    "mille neuf cent quatre-vingt-dix à mille neuf cent quatre-vingt-quinze",
                ),
                ("vimos 2010 à 2021", "vimos deux mille dix à 2021"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "1 000 000 d'euros",
                "+33 1 23 45 67 89",
                "1ère",
                "21e siècle",
            ],
        );
    }

    /// The sentences of the measurement (as written) and what they say.
    #[test]
    fn measured_sentences() {
        check(
            Language::Fr,
            &[
                (
                    "J'ai acheté 7 nouveaux livres hier.",
                    "J'ai acheté sept nouveaux livres hier.",
                ),
                (
                    "Le petit stade compte 350 places.",
                    "Le petit stade compte trois cent cinquante places.",
                ),
                (
                    "Le village compte environ 4500 habitants.",
                    "Le village compte environ quatre mille cinq cents habitants.",
                ),
                (
                    "Plus de 12 500 personnes sont venues.",
                    "Plus de douze mille cinq cents personnes sont venues.",
                ),
                (
                    "La ville compte 3 400 000 habitants.",
                    "La ville compte trois millions quatre cent mille habitants.",
                ),
                (
                    "Le chantier a coûté 2,5 millions d'euros.",
                    "Le chantier a coûté deux virgule cinq millions d'euros.",
                ),
                (
                    "Le solde du compte est de -200 euros.",
                    "Le solde du compte est de moins deux cents euros.",
                ),
                (
                    "Il y a 21 filles dans l'équipe.",
                    "Il y a 21 filles dans l'équipe.",
                ),
                ("Le livre compte 201 pages.", "Le livre compte 201 pages."),
                (
                    "Nous avons invité 81 personnes.",
                    "Nous avons invité 81 personnes.",
                ),
                (
                    "Le bus 91 passe devant chez moi.",
                    "Le bus quatre-vingt-onze passe devant chez moi.",
                ),
                (
                    "Ce livre coûte 12,50 €.",
                    "Ce livre coûte douze euros cinquante.",
                ),
                ("Le billet coûte 20 $.", "Le billet coûte vingt dollars."),
                (
                    "L'inflation a atteint 2,5 % cette année.",
                    "L'inflation a atteint deux virgule cinq pour cent cette année.",
                ),
                (
                    "Demain, il fera 25 °C à Lyon.",
                    "Demain, il fera vingt-cinq degrés à Lyon.",
                ),
                (
                    "Le vol pour Montréal dure 7 h.",
                    "Le vol pour Montréal dure sept heures.",
                ),
                (
                    "La maison a été construite en 1875.",
                    "La maison a été construite en mille huit cent soixante-quinze.",
                ),
                (
                    "Le nouveau rendez-vous est le 08/12/2026.",
                    "Le nouveau rendez-vous est le huit décembre deux mille vingt-six.",
                ),
                (
                    "Le 1er mai, le magasin est fermé.",
                    "Le premier mai, le magasin est fermé.",
                ),
                (
                    "Le train part à 18 h 30.",
                    "Le train part à dix-huit heures trente.",
                ),
                (
                    "Le magasin ferme à 21 h.",
                    "Le magasin ferme à vingt-et-une heures.",
                ),
                (
                    "La réunion commence à 10h15.",
                    "La réunion commence à dix heures quinze.",
                ),
                (
                    "C'est la 1re fois que je viens ici.",
                    "C'est la première fois que je viens ici.",
                ),
                (
                    "Nous vivons au XXIe siècle.",
                    "Nous vivons au vingt-et-unième siècle.",
                ),
                (
                    "Louis XIV a fait construire Versailles.",
                    "Louis XIV a fait construire Versailles.",
                ),
                (
                    "La livraison prend 3–5 jours.",
                    "La livraison prend trois à cinq jours.",
                ),
                (
                    "Elle habite au n° 5 de la rue.",
                    "Elle habite au numéro cinq de la rue.",
                ),
                ("M. Dupont arrive demain.", "monsieur Dupont arrive demain."),
                (
                    "Il y avait env. 300 personnes.",
                    "Il y avait environ trois cents personnes.",
                ),
                (
                    "J'habite au 12 av. Victor-Hugo.",
                    "J'habite au douze avenue Victor-Hugo.",
                ),
            ],
        );
    }

    /// The hour mark with spaced minutes says what the glued form says, also after a time cue.
    #[test]
    fn spaced_minutes_say_what_glued_ones_say() {
        for (spaced, glued) in [
            ("à 18 h 05", "à 18h05"),
            ("à 9 h 01", "à 9h01"),
            ("à 18 h 21", "à 18h21"),
            ("à 0 h 00", "à 0h00"),
            ("à 23 h 59", "à 23h59"),
            ("vers 9 h 01 du matin", "vers 9h01 du matin"),
        ] {
            assert_eq!(
                sentence(spaced, Language::Fr),
                sentence(glued, Language::Fr),
                "{spaced}"
            );
        }
        check(
            Language::Fr,
            &[
                (
                    "Le train part à 18 h 05.",
                    "Le train part à dix-huit heures cinq.",
                ),
                ("à 9 h 01", "à neuf heures une"),
                ("à 18 h 5", "à dix-huit heures cinq"),
            ],
        );
        as_written(Language::Fr, &["à 18 h 30 min", "à 24 h 30"]);
    }

    /// Spaced minutes the time rule does not take stay as written up to the end of the whole
    /// number and its unit, as the glued shape does; the hour noun written out after the hour mark
    /// stays as written with it.
    #[test]
    fn spaced_minutes_and_the_hour_noun_after_the_mark() {
        as_written(
            Language::Fr,
            &[
                "à 9 h 10:30",
                "à 9 h 10,5 km",
                "Ouvert de 18 h 30-19 h",
                "Ouvert de 18h30-19h",
                "à 21h heures",
                "à 21 h heures",
                "à 21 h heure",
                "Ouvert 21 h heures",
                "à 21 h Heures",
            ],
        );
        check(
            Language::Fr,
            &[
                ("Ouvert 18 h 30", "Ouvert dix-huit heures trente"),
                ("Ouvert 18h30", "Ouvert dix-huit heures trente"),
                ("à 21h", "à vingt-et-une heures"),
                ("à 21 h demain", "à vingt-et-une heures demain"),
                ("à 21 h heureusement", "à vingt-et-une heures heureusement"),
                ("à 21h horaire", "à vingt-et-une heures horaire"),
                ("Il dure 2 h 30 min", "Il dure deux heures trente minutes"),
            ],
        );
    }

    /// Only "º" / "°" glued before "C", "F" or a unit's short form is a degree sign, not "er" or
    /// "e".
    #[test]
    fn an_ordinal_mark_before_a_unit_is_no_degree() {
        check(
            Language::Fr,
            &[
                ("dès le 1er € d'achat", "dès le premier € d'achat"),
                ("au 5e s.", "au cinquième s."),
                ("2e C", "deuxième C"),
            ],
        );
    }

    /// A clock time with the hour noun written out after it stays as written whole.
    #[test]
    fn a_clock_time_before_the_hour_noun_stays() {
        as_written(
            Language::Fr,
            &[
                "à 9:00 heures",
                "à 18:30 heures précises",
                "à 21:00 heure",
                "18:30 heures",
            ],
        );
        check(Language::Fr, &[("à 18:30 h", "à dix-huit heures trente")]);
    }

    /// After "de" or "que", a number said with "un" / "une" first stays as written: French elides
    /// them ("d'un").
    #[test]
    fn one_after_an_eliding_word_stays() {
        as_written(
            Language::Fr,
            &[
                "augmenté de 1 %",
                "repoussée de 1 h",
                "plus de 1 000 000 €",
                "de 1-2 %",
                "De 1 %",
                "plus que 1 €",
                "QUE 1 heure",
                "Une baisse de €1",
                "de $1",
                "de £1",
                "Plus que €1",
                "de €1,50",
            ],
        );
        check(
            Language::Fr,
            &[
                ("de 2 %", "de deux pour cent"),
                ("de 21 %", "de vingt-et-un pour cent"),
                ("de 11 %", "de onze pour cent"),
                ("à 1 %", "à un pour cent"),
                ("dé 1 %", "dé un pour cent"),
                ("de €2", "de deux euros"),
                ("Une baisse de €21", "Une baisse de vingt-et-un euros"),
                ("€1 de plus", "un euro de plus"),
                ("à €1", "à un euro"),
            ],
        );
    }

    /// "M." is "monsieur" only before a name: a capitalised word that does not open a sentence.
    #[test]
    fn monsieur_only_before_a_name() {
        check(
            Language::Fr,
            &[
                ("M. Dupont arrive.", "monsieur Dupont arrive."),
                (
                    "La station de métro M. Dupont est fermée.",
                    "La station de métro monsieur Dupont est fermée.",
                ),
                ("Selon M. Martin", "Selon monsieur Martin"),
                ("Pour M. Martin", "Pour monsieur Martin"),
                ("Bonjour M. Dupont", "Bonjour monsieur Dupont"),
                (
                    "Bonsoir M. Dupont, entrez.",
                    "Bonsoir monsieur Dupont, entrez.",
                ),
                ("Cher M. Dupont,", "Cher monsieur Dupont,"),
                ("Contactez M. Dupont", "Contactez monsieur Dupont"),
                ("D'après M. Dupont", "D'après monsieur Dupont"),
                ("Aujourd’hui M. Dupont", "Aujourd’hui monsieur Dupont"),
                (
                    "Bientôt M. Dupont partira.",
                    "Bientôt monsieur Dupont partira.",
                ),
                (
                    "Évidemment M. Dupont le savait.",
                    "Évidemment monsieur Dupont le savait.",
                ),
                ("Même M. Dupont est venu.", "Même monsieur Dupont est venu."),
                (
                    "Seul M. Dupont a répondu.",
                    "Seul monsieur Dupont a répondu.",
                ),
                ("Quel M. Dupont ?", "Quel monsieur Dupont ?"),
                (
                    "Rappelez M. Dupont demain.",
                    "Rappelez monsieur Dupont demain.",
                ),
                ("Saluons M. Dupont !", "Saluons monsieur Dupont !"),
                ("Signé M. Dupont", "Signé monsieur Dupont"),
            ],
        );
        as_written(
            Language::Fr,
            &[
                "la taille M. Elle",
                "la taille M. Le",
                "Pierre M. Dupont",
                "Bonjour Pierre M. Dupont",
                "Docteur M. Dupont",
                "Maître M. Dupont",
                "Juste M. Dupont",
                "Constant M. Dupont",
                "O'Neil M. Dupont",
                "Bonjour M. dupont",
                "Bonjour M. Merci",
            ],
        );
    }
}
