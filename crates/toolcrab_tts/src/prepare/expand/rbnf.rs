//! Whole numbers as words from Unicode CLDR spellout rules (RBNF, UTS #35 "Rule-Based Number
//! Formatting"). The rules are vendored in `data/rbnf/<lang>.txt` (see the README there) and parsed
//! once, on first use.
//!
//! Contract:
//! - For the shipped rule text the words equal ICU's: compared with ICU on about two million
//!   numbers, every base value times k ± 1 among them, and pinned by the per-language tables in
//!   the tests. One rule of pt-PT is not CLDR's: 10^9 is "mil milhões", where ICU says "um mil
//!   milhões".
//! - The loader accepts only a small closed grammar, the constructs the shipped data uses, and
//!   rejects a language whole on anything else (its rule sets use each other), so new syntax in a
//!   data update fails the test that loads every shipped language instead of reaching a user. Rule
//!   text outside the shipped data is not claimed to match ICU.
//! - For any rule text and any `u64`, [`spell`] gives the words for the whole number or `None`,
//!   never part of the words and never a panic. `None` when the language or rule set is not
//!   shipped, when the number is below the set's first base value or beyond the rules (they hand
//!   it to a digit pattern such as `=#,##0=`, from 10^18 on in every shipped language), or when the
//!   rules loop or take more than [`STEPS`] rules. Each rule applied spends one of [`STEPS`] and a
//!   rule's text is fixed, so one call costs at most [`STEPS`] times the longest rule.
//!
//! Accepted: blank lines and lines starting with `#` (skipped); base values with an optional
//! `/radix` (radix 2 … 2^31 − 1), strictly rising within a set, from 10^15 on only a power of the
//! radix up to 10^18; set names of ASCII letters, digits and `-`; after the colon, space, tab, form
//! feed or line breaks; substitutions `<<`, `>>`, `>>>`, `<%set<`, `>%set>`, `=%set=`, and a digit
//! pattern (`=#,##0=`, which gives `None`); one optional text `[…]` or `[…|…]` (plain text after
//! the `|`) per rule; a leading `'`; one `$(cardinal,…)$` plural per rule with categories from
//! `icu_plurals`. Rejected: everything else, such as special rules (`-x`, `x.x`), `>` after a base
//! value, ordinal plurals, nested brackets, more than two substitutions or two of one kind, syntax
//! characters (`'` among them) in plain text or a plural form, and the shapes [`check`] names.

use std::sync::LazyLock;

use icu_plurals::{PluralCategory, PluralRules, PluralRulesPreferences};

const SOURCES: [(&str, &str); 7] = [
    ("es", include_str!("../../../data/rbnf/es.txt")),
    ("fr", include_str!("../../../data/rbnf/fr.txt")),
    ("it", include_str!("../../../data/rbnf/it.txt")),
    ("pt", include_str!("../../../data/rbnf/pt.txt")),
    ("pt-PT", include_str!("../../../data/rbnf/pt_PT.txt")),
    ("tr", include_str!("../../../data/rbnf/tr.txt")),
    ("ja", include_str!("../../../data/rbnf/ja.txt")),
];

/// Rules one number may apply; more is a loop or a blow-up in the rules and gives `None`. It
/// bounds both the time and the stack depth of one call.
const STEPS: u16 = 256;

static LANGUAGES: LazyLock<Vec<(&str, Result<Rules, String>)>> = LazyLock::new(|| {
    SOURCES
        .iter()
        .map(|&(code, text)| (code, Rules::parse(code, text)))
        .collect()
});

/// The words for `n` in `language` (es, fr, it, pt, pt-PT, tr, ja) by the public rule set
/// `set` (a CLDR name without `%`, such as `spellout-cardinal-feminine`), or `None`; see the module
/// doc for when.
pub(super) fn spell(language: &str, set: &str, n: u64) -> Option<String> {
    let (_, rules) = LANGUAGES.iter().find(|(code, _)| *code == language)?;
    rules.as_ref().ok()?.words(set, n)
}

struct Rules {
    /// Kept instead of the `PluralRules`, which may not be shared between threads.
    plurals: PluralRulesPreferences,
    sets: Vec<Set>,
}

struct Set {
    /// With its `%` (public) or `%%` (private).
    name: String,
    /// By ascending base value.
    rules: Vec<Rule>,
}

struct Rule {
    base: u64,
    /// The highest power of the radix not above the base value.
    divisor: u64,
    body: Vec<Part>,
}

enum Part {
    Text(String),
    Sub(Take, Use),
    /// The first parts when the number is not a multiple of the divisor, else the second.
    Optional(Vec<Part>, Vec<Part>),
    /// A word chosen by the plural category of the number divided by the divisor.
    Plural(Vec<(PluralCategory, String)>),
}

#[derive(Clone, Copy, PartialEq)]
enum Take {
    Quotient,
    Remainder,
    Whole,
}

#[derive(Clone, Copy)]
enum Use {
    /// The rule a rule set picks for the value.
    Set(usize),
    /// The rule before this one in its set (`>>>`).
    Previous,
    Digits,
}

impl Rules {
    fn parse(code: &str, text: &str) -> Result<Self, String> {
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        let names: Vec<&str> = lines
            .iter()
            .filter(|line| line.starts_with('%'))
            .filter_map(|line| line.strip_suffix(':'))
            .collect();
        let mut sets: Vec<Set> = Vec::new();
        for line in lines {
            if line.starts_with('%') {
                let name = line
                    .strip_suffix(':')
                    .filter(|name| {
                        let bare = name.strip_prefix("%%").or(name.strip_prefix('%'));
                        bare.is_some_and(|bare| {
                            !bare.is_empty()
                                && bare.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                        })
                    })
                    .ok_or(format!("rule set line {line}"))?;
                sets.push(Set {
                    name: name.to_string(),
                    rules: Vec::new(),
                });
                continue;
            }
            let at = sets
                .len()
                .checked_sub(1)
                .ok_or("a rule before any rule set")?;
            let rule = rule(line, at, &names).map_err(|e| format!("{line}: {e}"))?;
            let rules = &mut sets[at].rules;
            if rules.last().is_some_and(|last| last.base >= rule.base) {
                return Err(format!("{line}: base values not ascending"));
            }
            rules.push(rule);
        }
        for set in &sets {
            check(&set.rules).map_err(|e| format!("{}: {e}", set.name))?;
        }
        let locale = code.parse().map_err(|_| format!("locale {code}"))?;
        let prefs = PluralRulesPreferences::from_locale_strict(&locale).unwrap_or_else(|p| p);
        PluralRules::try_new_cardinal(prefs).map_err(|e| e.to_string())?;
        Ok(Self {
            plurals: prefs,
            sets,
        })
    }

    fn words(&self, set: &str, n: u64) -> Option<String> {
        let set = self
            .sets
            .iter()
            .position(|s| s.name.strip_prefix('%') == Some(set) && !set.starts_with('%'))?;
        let (mut out, mut steps) = (String::new(), STEPS);
        self.set(set, n, &mut steps, &mut out)?;
        Some(out)
    }

    fn set(&self, set: usize, n: u64, steps: &mut u16, out: &mut String) -> Option<()> {
        let at = self.sets[set]
            .rules
            .partition_point(|rule| rule.base <= n)
            .checked_sub(1)?;
        self.rule(set, at, n, steps, out)
    }

    fn rule(&self, set: usize, at: usize, n: u64, steps: &mut u16, out: &mut String) -> Option<()> {
        *steps = steps.checked_sub(1)?;
        let rule = &self.sets[set].rules[at];
        self.parts(&rule.body, (set, at), n, steps, out)
    }

    fn parts(
        &self,
        parts: &[Part],
        here: (usize, usize),
        n: u64,
        steps: &mut u16,
        out: &mut String,
    ) -> Option<()> {
        let (set, at) = here;
        let divisor = self.sets[set].rules[at].divisor;
        for part in parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Optional(some, none) => {
                    let parts = if n.is_multiple_of(divisor) {
                        none
                    } else {
                        some
                    };
                    self.parts(parts, here, n, steps, out)?;
                }
                Part::Plural(forms) => {
                    let rules = PluralRules::try_new_cardinal(self.plurals).ok()?;
                    let category = rules.category_for(n / divisor);
                    let form = forms.iter().find(|(c, _)| *c == category);
                    let form =
                        form.or_else(|| forms.iter().find(|(c, _)| *c == PluralCategory::Other))?;
                    out.push_str(&form.1);
                }
                Part::Sub(take, to) => {
                    let value = match take {
                        Take::Quotient => n / divisor,
                        Take::Remainder => n % divisor,
                        Take::Whole => n,
                    };
                    match to {
                        Use::Set(other) => self.set(*other, value, steps, out)?,
                        Use::Previous => self.rule(set, at.checked_sub(1)?, value, steps, out)?,
                        Use::Digits => return None,
                    }
                }
            }
        }
        Some(())
    }
}

/// Rejects the rule set shapes known to be said differently by ICU. ICU splits a rule with `[…]`
/// into one without the bracket at the base value and one with it from the next number on, and
/// for a multiple of the divisor it takes the rule before one with a `>` substitution whose base
/// value is no multiple. So a bracket needs a divisor above 1, a base value that is a multiple of
/// it, a `>` substitution and room after the base value; a `>` substitution in a rule whose base
/// value is no multiple needs a range with no multiple; `>>>` needs a rule before it, one without
/// brackets; a plural needs a quotient below 2^31.
///
/// Decision record: `docs/adr/0092-rbnf-refuses-where-icu-differs.md`.
fn check(rules: &[Rule]) -> Result<(), String> {
    let bracket = |rule: &Rule| rule.body.iter().any(|p| matches!(p, Part::Optional(..)));
    for (i, rule) in rules.iter().enumerate() {
        let subs = subs(&rule.body);
        let modulus = subs.iter().any(|(take, _)| *take == Take::Remainder);
        let aligned = rule.base.is_multiple_of(rule.divisor);
        let end = rules.get(i + 1).map_or(u64::MAX, |next| next.base - 1);
        if bracket(rule) && !(rule.divisor > 1 && aligned && modulus && end > rule.base) {
            return Err(format!("{}: […] not supported here", rule.base));
        }
        if !aligned && modulus && (rule.base / rule.divisor + 1) <= end / rule.divisor {
            return Err(format!("{}: a > substitution says a multiple", rule.base));
        }
        let previous = subs.iter().any(|(_, to)| matches!(to, Use::Previous));
        if previous && i == 0 {
            return Err(format!("{}: >>> with no rule before it", rule.base));
        }
        if previous && bracket(&rules[i - 1]) {
            return Err(format!("{}: >>> into […]", rule.base));
        }
        let plural = all(&rule.body).iter().any(|p| matches!(p, Part::Plural(_)));
        if plural && end / rule.divisor > i32::MAX as u64 {
            return Err(format!("{}: plural of a quotient beyond 2^31", rule.base));
        }
    }
    Ok(())
}

/// `parts` with those in brackets in place of the brackets.
fn all(parts: &[Part]) -> Vec<&Part> {
    parts
        .iter()
        .flat_map(|part| match part {
            Part::Optional(some, none) => [all(some), all(none)].concat(),
            _ => vec![part],
        })
        .collect()
}

/// The substitutions of `parts`, those in brackets included.
fn subs(parts: &[Part]) -> Vec<(Take, Use)> {
    all(parts)
        .into_iter()
        .filter_map(|part| match part {
            Part::Sub(take, to) => Some((*take, *to)),
            _ => None,
        })
        .collect()
}

/// One line `base[/radix]: body;` of rule set `set`; `names` are all rule set names with their `%`.
///
/// Decision record: `docs/adr/0092-rbnf-refuses-where-icu-differs.md`.
fn rule(line: &str, set: usize, names: &[&str]) -> Result<Rule, String> {
    let (head, body) = line.split_once(':').ok_or("no colon")?;
    let body = body
        .strip_suffix(';')
        .ok_or("no closing semicolon")?
        .trim_start_matches(|c: char| c.is_ascii_whitespace());
    if body.starts_with(|c: char| c.is_whitespace() || matches!(c, '\u{200E}' | '\u{200F}')) {
        return Err("after the colon only space, tab, form feed or line breaks".into());
    }
    let mut body = body.strip_prefix('\'').unwrap_or(body);
    let (base, radix) = head.split_once('/').unwrap_or((head, "10"));
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
            .ok_or(format!("base value {head} not supported"))
    };
    let (base, radix) = (number(base)?, number(radix)?);
    if !(2..=i32::MAX as u64).contains(&radix) {
        return Err("radix below 2 or above 2^31 - 1".into());
    }
    let mut divisor = 1u64;
    while let Some(next) = divisor.checked_mul(radix).filter(|&next| next <= base) {
        divisor = next;
    }
    if base >= 10u64.pow(15) && (base != divisor || base > 10u64.pow(18)) {
        return Err("a base value from 10^15 on that is no power of the radix up to 10^18".into());
    }
    let (body, _) = parts(&mut body, set, names, false)?;
    let subs = subs(&body);
    let kinds = [Take::Quotient, Take::Remainder, Take::Whole];
    if subs.len() > 2
        || kinds
            .iter()
            .any(|kind| subs.iter().filter(|(take, _)| take == kind).count() > 1)
    {
        return Err("more than two substitutions, or two of one kind".into());
    }
    if body
        .iter()
        .filter(|p| matches!(p, Part::Optional(..)))
        .count()
        > 1
    {
        return Err("more than one […]".into());
    }
    if all(&body)
        .iter()
        .filter(|p| matches!(p, Part::Plural(_)))
        .count()
        > 1
    {
        return Err("more than one $(…)$".into());
    }
    Ok(Rule {
        base,
        divisor,
        body,
    })
}

/// Parts up to the end of `src`, or inside a bracket (`optional`) up to `|` or `]`, which it
/// returns.
fn parts(
    src: &mut &str,
    set: usize,
    names: &[&str],
    optional: bool,
) -> Result<(Vec<Part>, Option<char>), String> {
    let mut list = Vec::new();
    while let Some(c) = src.chars().next() {
        *src = &src[c.len_utf8()..];
        match c {
            '|' | ']' if optional => return Ok((list, Some(c))),
            '[' if !optional => {
                let (some, end) = parts(src, set, names, true)?;
                let none = match end {
                    Some('|') => match parts(src, set, names, true)? {
                        (none, Some(']'))
                            if !none
                                .iter()
                                .any(|p| matches!(p, Part::Sub(..) | Part::Plural(_))) =>
                        {
                            none
                        }
                        _ => return Err("bad […|…]".into()),
                    },
                    _ => Vec::new(),
                };
                list.push(Part::Optional(some, none));
            }
            '<' | '>' | '=' => list.push(sub(c, src, set, names)?),
            '$' => list.push(plural(src)?),
            '[' | ']' | '|' | '%' | '#' | ';' | '\'' | '{' | '}' | '(' | ')' => {
                return Err(format!("{c} in text not supported"));
            }
            _ => match list.last_mut() {
                Some(Part::Text(text)) => text.push(c),
                _ => list.push(Part::Text(c.to_string())),
            },
        }
    }
    if optional {
        return Err("unclosed [".into());
    }
    Ok((list, None))
}

/// A substitution whose opening `c` is already taken from `src`.
fn sub(c: char, src: &mut &str, set: usize, names: &[&str]) -> Result<Part, String> {
    let end = src.find(c).ok_or(format!("unclosed {c}"))?;
    let name = &src[..end];
    *src = &src[end + c.len_utf8()..];
    let take = match c {
        '<' => Take::Quotient,
        '>' => Take::Remainder,
        _ => Take::Whole,
    };
    let to = if name.is_empty() && c == '>' && src.starts_with('>') {
        *src = &src[1..];
        Use::Previous
    } else if name.is_empty() && c != '=' {
        Use::Set(set)
    } else if name.starts_with('%') {
        Use::Set(
            names
                .iter()
                .position(|n| *n == name)
                .ok_or(format!("no rule set {name}"))?,
        )
    } else if name.starts_with(['#', '0']) && name.chars().all(|c| "#0,.".contains(c)) {
        Use::Digits
    } else {
        return Err(format!("substitution {c}{name}{c} not supported"));
    };
    Ok(Part::Sub(take, to))
}

/// `(cardinal,one{…}other{…})$` after a `$` already taken from `src`.
fn plural(src: &mut &str) -> Result<Part, String> {
    let inner = src.strip_prefix('(').ok_or("$ without (")?;
    let end = inner.find(")$").ok_or("unclosed $(")?;
    let (kind, mut rest) = inner[..end].split_once(',').ok_or("plural without forms")?;
    *src = &inner[end + 2..];
    if kind != "cardinal" {
        return Err(format!("{kind} plurals not supported"));
    }
    let mut forms = Vec::new();
    while !rest.is_empty() {
        let (key, after) = rest.split_once('{').ok_or("plural form without {")?;
        let (word, after) = after.split_once('}').ok_or("unclosed plural form")?;
        let category = match key {
            "zero" => PluralCategory::Zero,
            "one" => PluralCategory::One,
            "two" => PluralCategory::Two,
            "few" => PluralCategory::Few,
            "many" => PluralCategory::Many,
            "other" => PluralCategory::Other,
            _ => return Err(format!("plural category {key}")),
        };
        if word.contains(['{', '<', '>', '=', '%', '$', '[', ']', '#', '|', ';', '\'']) {
            return Err(format!("plural form {word} not supported"));
        }
        forms.push((category, word.to_string()));
        rest = after;
    }
    if !forms.iter().any(|(c, _)| *c == PluralCategory::Other) {
        return Err("plural without other".into());
    }
    Ok(Part::Plural(forms))
}

#[cfg(test)]
mod tests {
    use super::{LANGUAGES, Rules, SOURCES, spell};

    /// The public rule sets shipped per language; every one covers 0 to 10^18 − 1.
    const SETS: [(&str, &[&str]); 7] = [
        (
            "es",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal-masculine",
                "spellout-cardinal-feminine",
            ],
        ),
        (
            "fr",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal-masculine",
                "spellout-cardinal-feminine",
            ],
        ),
        (
            "it",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal-masculine",
                "spellout-cardinal-feminine",
            ],
        ),
        (
            "pt",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal-masculine",
                "spellout-cardinal-feminine",
            ],
        ),
        (
            "pt-PT",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal-masculine",
                "spellout-cardinal-feminine",
            ],
        ),
        (
            "tr",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal",
            ],
        ),
        (
            "ja",
            &[
                "spellout-numbering-year",
                "spellout-numbering",
                "spellout-cardinal",
            ],
        ),
    ];
    const LIMIT: u64 = 1_000_000_000_000_000_000;

    fn all_sets() -> impl Iterator<Item = (&'static str, &'static str)> {
        SETS.iter()
            .flat_map(|(code, sets)| sets.iter().map(move |set| (*code, *set)))
    }

    fn test_rules(code: &str, text: &str) -> Rules {
        Rules::parse(code, text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn every_shipped_rule_parses_with_no_unsupported_construct() {
        assert_eq!(LANGUAGES.len(), SOURCES.len());
        for (code, rules) in LANGUAGES.iter() {
            let rules = rules.as_ref().unwrap_or_else(|e| panic!("{code}: {e}"));
            let public: Vec<&str> = rules
                .sets
                .iter()
                .filter_map(|s| s.name.strip_prefix('%').filter(|n| !n.starts_with('%')))
                .collect();
            let (_, want) = SETS.iter().find(|(c, _)| c == code).unwrap();
            assert_eq!(&public, want, "{code}");
        }
    }

    const NUMBERS: [u64; 52] = [
        0,
        1,
        2,
        10,
        11,
        15,
        16,
        17,
        19,
        20,
        21,
        22,
        23,
        28,
        30,
        31,
        70,
        71,
        77,
        80,
        81,
        90,
        91,
        99,
        100,
        101,
        110,
        180,
        199,
        200,
        201,
        500,
        999,
        1_000,
        1_001,
        1_003,
        1_100,
        1_984,
        2_000,
        2_021,
        10_000,
        21_000,
        100_000,
        999_999,
        1_000_000,
        1_000_001,
        1_200_000,
        2_000_000,
        1_000_000_000,
        2_000_000_000,
        1_000_000_000_000,
        1_000_000_000_000_000,
    ];
    #[rustfmt::skip]
    const MAIN: [(&str, &str, [&str; 52]); 7] = [
        ("es", "spellout-cardinal-masculine", [
            "cero", "un", "dos", "diez", "once", "quince", "dieciséis", "diecisiete", "diecinueve",
            "veinte", "veintiún", "veintidós", "veintitrés", "veintiocho", "treinta",
            "treinta y un", "setenta", "setenta y un", "setenta y siete", "ochenta", "ochenta y un",
            "noventa", "noventa y un", "noventa y nueve", "cien", "ciento un", "ciento diez",
            "ciento ochenta", "ciento noventa y nueve", "doscientos", "doscientos un", "quinientos",
            "novecientos noventa y nueve", "mil", "mil un", "mil tres", "mil cien",
            "mil novecientos ochenta y cuatro", "dos mil", "dos mil veintiún", "diez mil",
            "veintiún mil", "cien mil",
            "novecientos noventa y nueve mil novecientos noventa y nueve", "un millón",
            "un millón un", "un millón doscientos mil", "dos millones", "mil millones",
            "dos mil millones", "un billón", "mil billones",
        ]),
        ("fr", "spellout-cardinal-masculine", [
            "zéro", "un", "deux", "dix", "onze", "quinze", "seize", "dix-sept", "dix-neuf", "vingt",
            "vingt-et-un", "vingt-deux", "vingt-trois", "vingt-huit", "trente", "trente-et-un",
            "soixante-dix", "soixante-et-onze", "soixante-dix-sept", "quatre-vingts",
            "quatre-vingt-un", "quatre-vingt-dix", "quatre-vingt-onze", "quatre-vingt-dix-neuf",
            "cent", "cent un", "cent dix", "cent quatre-vingts", "cent quatre-vingt-dix-neuf",
            "deux cents", "deux cent un", "cinq cents", "neuf cent quatre-vingt-dix-neuf", "mille",
            "mille un", "mille trois", "mille cent", "mille neuf cent quatre-vingt-quatre",
            "deux mille", "deux mille vingt-et-un", "dix mille", "vingt-et-un mille", "cent mille",
            "neuf cent quatre-vingt-dix-neuf mille neuf cent quatre-vingt-dix-neuf", "un million",
            "un million un", "un million deux cent mille", "deux millions", "un milliard",
            "deux milliards", "un billion", "un billiard",
        ]),
        ("it", "spellout-cardinal-masculine", [
            "zero", "un", "due", "dieci", "undici", "quindici", "sedici", "diciassette",
            "diciannove", "venti", "ventun", "ventidue", "ventitré", "ventotto", "trenta",
            "trentun", "settanta", "settantun", "settantasette", "ottanta", "ottantun", "novanta",
            "novantun", "novantanove", "cento", "centouno", "centodieci", "centottanta",
            "centonovantanove", "duecento", "duecentouno", "cinquecento", "novecentonovantanove",
            "mille", "milleun", "milletre", "millecento", "millenovecentottantaquattro", "duemila",
            "duemilaventun", "diecimila", "ventunmila", "centomila",
            "novecentonovantanovemilanovecentonovantanove", "un milione", "un milione un",
            "un milione duecentomila", "due milioni", "un miliardo", "due miliardi", "un bilione",
            "un biliardo",
        ]),
        ("pt", "spellout-cardinal-masculine", [
            "zero", "um", "dois", "dez", "onze", "quinze", "dezesseis", "dezessete", "dezenove",
            "vinte", "vinte e um", "vinte e dois", "vinte e três", "vinte e oito", "trinta",
            "trinta e um", "setenta", "setenta e um", "setenta e sete", "oitenta", "oitenta e um",
            "noventa", "noventa e um", "noventa e nove", "cem", "cento e um", "cento e dez",
            "cento e oitenta", "cento e noventa e nove", "duzentos", "duzentos e um", "quinhentos",
            "novecentos e noventa e nove", "mil", "mil e um", "mil e três", "mil e cem",
            "mil novecentos e oitenta e quatro", "dois mil", "dois mil e vinte e um", "dez mil",
            "vinte e um mil", "cem mil",
            "novecentos e noventa e nove mil novecentos e noventa e nove", "um milhão",
            "um milhão e um", "um milhão e duzentos mil", "dois milhões", "um bilhão",
            "dois bilhões", "um trilhão", "um quatrilhão",
        ]),
        ("pt-PT", "spellout-cardinal-masculine", [
            "zero", "um", "dois", "dez", "onze", "quinze", "dezasseis", "dezassete", "dezanove",
            "vinte", "vinte e um", "vinte e dois", "vinte e três", "vinte e oito", "trinta",
            "trinta e um", "setenta", "setenta e um", "setenta e sete", "oitenta", "oitenta e um",
            "noventa", "noventa e um", "noventa e nove", "cem", "cento e um", "cento e dez",
            "cento e oitenta", "cento e noventa e nove", "duzentos", "duzentos e um", "quinhentos",
            "novecentos e noventa e nove", "mil", "mil e um", "mil e três", "mil e cem",
            "mil novecentos e oitenta e quatro", "dois mil", "dois mil e vinte e um", "dez mil",
            "vinte e um mil", "cem mil",
            "novecentos e noventa e nove mil novecentos e noventa e nove", "um milhão",
            "um milhão e um", "um milhão e duzentos mil", "dois milhões", "mil milhões",
            "dois mil milhões", "um bilião", "um mil biliões",
        ]),
        ("tr", "spellout-cardinal", [
            "sıfır", "bir", "iki", "on", "on bir", "on beş", "on altı", "on yedi", "on dokuz",
            "yirmi", "yirmi bir", "yirmi iki", "yirmi üç", "yirmi sekiz", "otuz", "otuz bir",
            "yetmiş", "yetmiş bir", "yetmiş yedi", "seksen", "seksen bir", "doksan", "doksan bir",
            "doksan dokuz", "yüz", "yüz bir", "yüz on", "yüz seksen", "yüz doksan dokuz", "iki yüz",
            "iki yüz bir", "beş yüz", "dokuz yüz doksan dokuz", "bin", "bin bir", "bin üç",
            "bin yüz", "bin dokuz yüz seksen dört", "iki bin", "iki bin yirmi bir", "on bin",
            "yirmi bir bin", "yüz bin", "dokuz yüz doksan dokuz bin dokuz yüz doksan dokuz",
            "bir milyon", "bir milyon bir", "bir milyon iki yüz bin", "iki milyon", "bir milyar",
            "iki milyar", "bir trilyon", "bir katrilyon",
        ]),
        ("ja", "spellout-cardinal", [
            "〇", "一", "二", "十", "十一", "十五", "十六", "十七", "十九", "二十", "二十一", "二十二", "二十三", "二十八",
            "三十", "三十一", "七十", "七十一", "七十七", "八十", "八十一", "九十", "九十一", "九十九", "百", "百一", "百十",
            "百八十", "百九十九", "二百", "二百一", "五百", "九百九十九", "千", "千一", "千三", "千百", "千九百八十四", "二千",
            "二千二十一", "一万", "二万千", "十万", "九十九万九千九百九十九", "百万", "百万一", "百二十万", "二百万", "十億", "二十億",
            "一兆", "千兆",
        ]),
    ];

    #[test]
    fn main_cardinals_from_zero_to_a_quadrillion() {
        for (code, set, words) in MAIN {
            for (n, want) in NUMBERS.iter().zip(words) {
                assert_eq!(spell(code, set, *n).as_deref(), Some(want), "{code} {n}");
            }
        }
    }

    #[test]
    fn gender_numbering_and_year_forms() {
        let cases = [
            ("es", "spellout-cardinal-feminine", 1, "una"),
            ("es", "spellout-cardinal-feminine", 21, "veintiuna"),
            ("es", "spellout-cardinal-feminine", 31, "treinta y una"),
            ("es", "spellout-cardinal-feminine", 101, "ciento una"),
            ("es", "spellout-cardinal-feminine", 200, "doscientas"),
            ("es", "spellout-cardinal-feminine", 201, "doscientas una"),
            ("es", "spellout-cardinal-feminine", 600, "seiscientas"),
            (
                "es",
                "spellout-cardinal-feminine",
                2_021,
                "dos mil veintiuna",
            ),
            ("es", "spellout-cardinal-feminine", 21_000, "veintiún mil"),
            (
                "es",
                "spellout-cardinal-feminine",
                201_000,
                "doscientos un mil",
            ),
            (
                "es",
                "spellout-cardinal-feminine",
                2_000_000,
                "dos millones",
            ),
            ("es", "spellout-numbering", 1, "uno"),
            ("es", "spellout-numbering", 21, "veintiuno"),
            ("es", "spellout-numbering", 101, "ciento uno"),
            ("es", "spellout-numbering", 2_021, "dos mil veintiuno"),
            ("es", "spellout-numbering", 21_000, "veintiún mil"),
            ("es", "spellout-numbering-year", 2_021, "dos mil veintiuno"),
            ("fr", "spellout-cardinal-feminine", 1, "une"),
            ("fr", "spellout-cardinal-feminine", 21, "vingt-et-une"),
            ("fr", "spellout-cardinal-feminine", 71, "soixante-et-onze"),
            ("fr", "spellout-cardinal-feminine", 81, "quatre-vingt-une"),
            ("fr", "spellout-cardinal-feminine", 201, "deux cent une"),
            (
                "fr",
                "spellout-cardinal-feminine",
                21_000,
                "vingt-et-un mille",
            ),
            ("fr", "spellout-numbering", 81, "quatre-vingt-un"),
            (
                "fr",
                "spellout-numbering-year",
                999,
                "neuf cent quatre-vingt-dix-neuf",
            ),
            ("fr", "spellout-numbering-year", 1_000, "mille"),
            (
                "fr",
                "spellout-numbering-year",
                1_099,
                "mille quatre-vingt-dix-neuf",
            ),
            ("fr", "spellout-numbering-year", 1_100, "onze-cents"),
            ("fr", "spellout-numbering-year", 1_101, "onze-cent un"),
            (
                "fr",
                "spellout-numbering-year",
                1_984,
                "dix-neuf-cent quatre-vingt-quatre",
            ),
            (
                "fr",
                "spellout-numbering-year",
                1_999,
                "dix-neuf-cent quatre-vingt-dix-neuf",
            ),
            ("fr", "spellout-numbering-year", 2_000, "deux mille"),
            (
                "fr",
                "spellout-numbering-year",
                2_021,
                "deux mille vingt-et-un",
            ),
            ("it", "spellout-cardinal-feminine", 1, "una"),
            ("it", "spellout-cardinal-feminine", 21, "ventuno"),
            ("it", "spellout-cardinal-feminine", 1_000_000, "un milione"),
            ("it", "spellout-numbering", 1, "uno"),
            ("it", "spellout-numbering", 1_001, "milleuno"),
            ("it", "spellout-numbering", 1_000_001, "un milione uno"),
            ("it", "spellout-numbering", 21_000_000, "ventun milioni"),
            ("it", "spellout-numbering-year", 2_021, "duemilaventuno"),
            ("pt", "spellout-cardinal-feminine", 1, "uma"),
            ("pt", "spellout-cardinal-feminine", 2, "duas"),
            ("pt", "spellout-cardinal-feminine", 22, "vinte e duas"),
            ("pt", "spellout-cardinal-feminine", 200, "duzentas"),
            ("pt", "spellout-cardinal-feminine", 1_002, "mil e duas"),
            ("pt", "spellout-cardinal-feminine", 1_200, "mil e duzentas"),
            ("pt", "spellout-cardinal-feminine", 2_000, "duas mil"),
            (
                "pt",
                "spellout-cardinal-feminine",
                22_000,
                "vinte e duas mil",
            ),
            (
                "pt",
                "spellout-cardinal-feminine",
                2_200_000,
                "dois milhões e duzentas mil",
            ),
            ("pt", "spellout-numbering", 2, "dois"),
            (
                "pt-PT",
                "spellout-numbering-year",
                1_916,
                "mil novecentos e dezasseis",
            ),
            (
                "pt-PT",
                "spellout-cardinal-feminine",
                1_000_000_002,
                "mil milhões e duas",
            ),
            (
                "pt-PT",
                "spellout-cardinal-feminine",
                2_000_000_000,
                "dois mil milhões",
            ),
            (
                "pt",
                "spellout-numbering-year",
                2_021,
                "dois mil e vinte e um",
            ),
            (
                "tr",
                "spellout-numbering",
                1_984,
                "bin dokuz yüz seksen dört",
            ),
            ("tr", "spellout-numbering-year", 2_021, "iki bin yirmi bir"),
            ("ja", "spellout-numbering", 1_984, "千九百八十四"),
            ("ja", "spellout-numbering-year", 0, "〇"),
            ("ja", "spellout-numbering-year", 1, "元"),
            ("ja", "spellout-numbering-year", 999, "九百九十九"),
            ("ja", "spellout-numbering-year", 1_000, "一〇〇〇"),
            ("ja", "spellout-numbering-year", 2_000, "二〇〇〇"),
            ("ja", "spellout-numbering-year", 2_021, "二〇二一"),
            ("ja", "spellout-numbering-year", 9_999, "九九九九"),
            ("ja", "spellout-numbering-year", 10_000, "一万"),
            (
                "ja",
                "spellout-numbering-year",
                12_345,
                "一万二千三百四十五",
            ),
        ];
        for (code, set, n, want) in cases {
            assert_eq!(
                spell(code, set, n).as_deref(),
                Some(want),
                "{code} {set} {n}"
            );
        }
    }

    #[test]
    fn the_two_portuguese_at_the_edges_of_their_scales() {
        let cases = [
            (14, "catorze", "catorze"),
            (15, "quinze", "quinze"),
            (16, "dezesseis", "dezasseis"),
            (17, "dezessete", "dezassete"),
            (18, "dezoito", "dezoito"),
            (19, "dezenove", "dezanove"),
            (20, "vinte", "vinte"),
            (116, "cento e dezesseis", "cento e dezasseis"),
            (1_016, "mil e dezesseis", "mil e dezasseis"),
            (16_000, "dezesseis mil", "dezasseis mil"),
            (
                19_017,
                "dezenove mil e dezessete",
                "dezanove mil e dezassete",
            ),
            (
                999_999_999,
                "novecentos e noventa e nove milhões novecentos e noventa e nove mil novecentos e \
                 noventa e nove",
                "novecentos e noventa e nove milhões novecentos e noventa e nove mil novecentos e \
                 noventa e nove",
            ),
            (1_000_000_000, "um bilhão", "mil milhões"),
            (1_000_000_001, "um bilhão e um", "mil milhões e um"),
            (
                1_016_000_000,
                "um bilhão e dezesseis milhões",
                "mil milhões e dezasseis milhões",
            ),
            (
                1_999_999_999,
                "um bilhão novecentos e noventa e nove milhões novecentos e noventa e \
                 nove mil novecentos e noventa e nove",
                "mil milhões novecentos e noventa e nove \
                 milhões novecentos e noventa e nove mil novecentos e noventa e nove",
            ),
            (2_000_000_000, "dois bilhões", "dois mil milhões"),
            (
                21_000_000_000,
                "vinte e um bilhões",
                "vinte e um mil milhões",
            ),
            (1_000_000_000_000, "um trilhão", "um bilião"),
            (
                1_001_000_000_000,
                "um trilhão e um bilhão",
                "um bilião e mil milhões",
            ),
            (2_000_000_000_000, "dois trilhões", "dois biliões"),
        ];
        for (n, brazil, portugal) in cases {
            let said = |code| spell(code, "spellout-cardinal-masculine", n);
            assert_eq!(said("pt").as_deref(), Some(brazil), "{n}");
            assert_eq!(said("pt-PT").as_deref(), Some(portugal), "{n}");
        }
    }

    #[test]
    fn the_last_covered_number_is_said_and_the_next_is_none() {
        assert_eq!(
            spell("ja", "spellout-cardinal", LIMIT - 1).as_deref(),
            Some("九十九京九千九百九十九兆九千九百九十九億九千九百九十九万九千九百九十九")
        );
        assert_eq!(
            spell("it", "spellout-numbering", LIMIT - 1).as_deref(),
            Some(
                "novecentonovantanove biliardi novecentonovantanove bilioni \
                 novecentonovantanove miliardi novecentonovantanove milioni \
                 novecentonovantanovemilanovecentonovantanove"
            )
        );
        for (code, set) in all_sets() {
            assert!(spell(code, set, LIMIT - 1).is_some(), "{code} {set}");
            for n in [LIMIT, LIMIT + 1, u64::MAX] {
                assert_eq!(spell(code, set, n), None, "{code} {set} {n}");
            }
        }
    }

    #[test]
    fn an_unknown_language_or_rule_set_is_none() {
        for (code, set) in [
            ("de", "spellout-numbering"),
            ("", "spellout-numbering"),
            ("ES", "spellout-numbering"),
            ("es", ""),
            ("es", "%spellout-numbering"),
            ("es", "spellout-ordinal-masculine"),
            ("fr", "et-un"),
            ("fr", "%et-un"),
            ("fr", "%%et-un"),
            ("ja", "spellout-cardinal-financial"),
        ] {
            assert_eq!(spell(code, set, 1), None, "{code} {set}");
        }
    }

    #[test]
    fn random_numbers_give_whole_words_or_none() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let n = next() >> (next() % 64);
            for (code, set) in all_sets() {
                let words = spell(code, set, n);
                assert_eq!(words.is_some(), n < LIMIT, "{code} {set} {n}");
                let Some(words) = words else { continue };
                assert!(
                    !words.is_empty() && words.trim() == words && !words.contains("  "),
                    "{code} {n}: {words:?}"
                );
                assert!(
                    !words.contains(|c: char| c.is_ascii_digit() || "<>=%$[]|;#'{}\u{AD}".contains(c)),
                    "{code} {set} {n}: {words}"
                );
            }
        }
    }

    #[test]
    fn unsupported_constructs_reject_the_rules() {
        for text in [
            "%a:\n-x: minus >>;",
            "%a:\nx.x: << point >>;",
            "%a:\nInf: infinity;",
            "%a:\n10>: ten;",
            "%a:\n+1: one;",
            "%a:\n1/1: one;",
            "%a:\n0: zero",
            "%a:\n0 zero;",
            "0: zero;",
            "%a:\n1: one;\n1: uno;",
            "%a:\n2: two;\n1: one;",
            "%a:\n0: =%b=;",
            "%a:\n0: ==;",
            "%a:\n0: =0.0#x=;",
            "%a:\n0: <<;\n10: [a[b]];",
            "%a:\n10: ten[ >>;",
            "%a:\n10: ten >>];",
            "%a:\n10: ten[a|b|c];",
            "%a:\n0: 100%;",
            "%a:\n0: a'b;",
            "%a:\n0: a$b;",
            "%a:\n1000: $(ordinal,one{st}other{th})$;",
            "%a:\n1000: $(cardinal,one{k}few{ks})$;",
            "%a:\n1000: $(cardinal,one{k}lots{ks}other{ks})$;",
            "%a:\n1000: $(cardinal,one{k}other{ks});",
            "%a:\n1000: $(cardinal,one{k<<}other{ks})$;",
            "%a:\n1000: $(cardinal,one{# k}other{# ks})$;\n10000: x;",
            "%a:\n1000: $(cardinal,one{a|b}other{c})$;\n10000: x;",
            "%a:\n0: zero;\n10: <<$(cardinal,one{ k}other{ ks})$;",
            "%a:\n0: zero;\n100: cent[s];\n1000: mille;",
            "%a:\n0: zero;\n100: cent[x|s];\n1000: mille;",
            "%a:\n0: a[b];",
            "%a:\n0: zero;\n10: ten;\n13: teen[s];\n30: thirty;",
            "%a:\n0: zero;\n5: five[ >>];\n10: ten;",
            "%a:\n0: zero;\n10: ten[ >>];\n100: <<>>>;",
            "%a:\n0: zero;\n100: cent[ >>];\n101: x;",
            "%a:\n0: zero;\n100: cent[x|>>];\n1000: x;",
            "%a:\n0: zero;\n100: cent[ >>|$(cardinal,one{s}other{s})$];\n1000: x;",
            "%a:\n1000: <<$(cardinal,one{ l'a}other{ ks})$;\n1000000: m;",
            "%a:\n0: zero;\n13: teen>>;",
            "%a:\n0: zero;\n13: teen>>;\n21: x;",
            "%a:\n0: zero;\n21/20: score>>;\n100: x;",
            "%a:\n0: zero;\n10: <<-<<-<<;\n100: x;",
            "%a:\n0: zero;\n10: <<-<<;\n100: x;",
            "%a:\n0: zero;\n10: >>->>;\n100: x;",
            "%a:\n0: zero;\n10: >>->>>;\n100: x;",
            "%a:\n0: zero;\n10: =%a= =%a=;\n100: x;",
            "%a:\n0: zero;\n10: <<->>-=%a=;\n100: x;",
            "%a:\n0: zero;\n10: ten[a >>][b];\n20: x;",
            "%a:\n0:\u{a0}x;",
            "%a:\n0:\u{3000}x;",
            "%a:\n0: \u{2028}x;",
            "%a:\n0:\u{200E}x;",
            "%a:\n0:\u{b}x;",
            "%a:\n0: zero;\n13: teen[ >>];\n20: x;",
            "%a:\n1000: <<$(cardinal,one{ k}other{ ks})$$(cardinal,one{ a}other{ b})$;\n1000000: m;",
            "%a:\n1000: <<$(cardinal,one{ k}other{ ks})$[ >>|$(cardinal,one{!}other{?})$];\n1000000: m;",
            "%a:\n1000: <<$(cardinal,one{ a;b}other{ c;d})$;\n1000000: m;",
            "%a:\n0: zero;\n100: >%q]r> c[ y];\n1000: m;\n%q]r:\n0: Q;",
            "%a:\n0: zero;\n100: c[ >%q|r>|s];\n1000: m;\n%q|r:\n0: Q;",
            "%a:\n0: zero;\n100: >%q;r> c;\n%q;r:\n0: Q;",
            "%a:\n0: =%q:r=;\n%q:r:\n0: Q;",
            "%a:\n0: =%[q=;\n%[q:\n0: Q;",
            "%:\n0: zero;",
            "%%%a:\n0: zero;",
            "%a:\n0: zero;\n9223372036854775808: x;",
            "%a:\n0: zero;\n100/2147483648: x;",
            "%a:\n0: zero;\n9999999999999999: <<x;\n10000000000000000: y;",
            "%a:\n0: zero;\n2000000000000000000: <<x;",
            "%a:\n0: zero;\n4611686018427387904/2: <<x>>;",
            "%a:\n0: zero;\n10000000000000000000: x;",
            "%first:\n0: x>>>;",
        ] {
            assert!(Rules::parse("fr", text).is_err(), "{text}");
        }
        for text in [
            "%a:\n0: zero;\n100/2147483647: x;",
            "%a:\n0: zero;\n999999999999999: <<x;\n1000000000000000: y;",
            "%a:\n0: zero;\n1000000000000000: <<x>>;\n1000000000000000000: =#,##0=;",
            "%%a-1:\n0: zero;",
        ] {
            assert!(Rules::parse("fr", text).is_ok(), "{text}");
        }
    }

    #[test]
    /// Expectations checked against ICU 78 on the same rules.
    fn supported_constructs_follow_icu() {
        let rules = test_rules(
            "fr",
            "%a:\n0: zero;\n1: one;\n2: two;\n10: ten;\n13: teen>>;\n20/20: score[ and >>|s];\n\
             100: <<[ >%b>];\n1000: ' =%b=;\n10000: <<$(cardinal,one{ k}other{ ks})$[ >>];\n\
             10000000: x;\n%b:\n0: '-;\n1: =%a=;\n10: <<>>>;",
        );
        for (n, want) in [
            (0, "zero"),
            (2, "two"),
            (13, "teentwo"),
            (14, "teentwo"),
            (20, "scores"),
            (21, "score and one"),
            (100, "one"),
            (101, "one one"),
            (1_000, " onezerozerozero"),
            (1_012, " onezeroonetwo"),
            (10_000, "one k"),
            (20_001, "two ks one"),
            (1_000_000, "one ks"),
        ] {
            assert_eq!(rules.words("a", n).as_deref(), Some(want), "{n}");
        }
    }

    #[test]
    fn loops_digit_patterns_and_gaps_give_none() {
        let rules = test_rules(
            "es",
            "%loop:\n0: =%loop=;\n%down:\n0: <<;\n%digits:\n0: =#,##0=;\n%gap:\n5: five;\n\
             %deep:\n0: a=%deep2=;\n%deep2:\n0: b=%deep=;",
        );
        for (set, n) in [
            ("loop", 7),
            ("down", 7),
            ("digits", 7),
            ("gap", 4),
            ("deep", 1),
        ] {
            assert_eq!(rules.words(set, n), None, "{set} {n}");
        }
        assert_eq!(rules.words("gap", 5).as_deref(), Some("five"));
        assert_eq!(rules.words("gap", u64::MAX).as_deref(), Some("five"));
    }
}
