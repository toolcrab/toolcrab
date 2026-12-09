//! Number words for Russian and Ukrainian: one grammar over each language's tables.

use super::{Case, Form, Gender, Lang, Noun, Phrase, Value};

/// How a counted noun agrees with its number.
#[derive(Clone, Copy)]
enum Count {
    One,
    Few,
    Many,
    /// After a fraction.
    Part,
}

/// The number words of one language. Word arrays are indexed by case (nominative, genitive),
/// then by digit. Ordinal stems carry the index of their ending set in `endings`.
pub(super) struct Numbers {
    /// 0–9, masculine.
    pub units: [[&'static str; 10]; 2],
    /// By case, then gender (masculine, feminine, neuter).
    pub one: [[&'static str; 3]; 2],
    /// Feminine two, nominative.
    pub two_f: &'static str,
    pub teens: [[&'static str; 10]; 2],
    /// 20–90 at 2–9.
    pub tens: [[&'static str; 10]; 2],
    /// 100–900 at 1–9.
    pub hundreds: [[&'static str; 10]; 2],
    /// Thousand, million, billion.
    pub scales: [Noun; 3],
    pub unit_stems: [(&'static str, usize); 10],
    pub teen_stems: [&'static str; 10],
    pub ten_stems: [(&'static str, usize); 10],
    pub hundred_stems: [&'static str; 10],
    pub scale_stems: [&'static str; 3],
    /// Ending sets, each indexed by `Form`.
    pub endings: [[&'static str; 10]; 3],
    /// "целая".
    pub whole: Noun,
    /// Tenths, hundredths, thousandths.
    pub parts: [Noun; 3],
    /// "с половиной".
    pub half: &'static str,
    pub hour: Noun,
    /// Words, lower case, after which a time's hour is a feminine locative ordinal.
    pub at: &'static [&'static str],
}

fn count(n: u64) -> Count {
    match (n % 10, n % 100) {
        (_, 11..=14) => Count::Many,
        (1, _) => Count::One,
        (2..=4, _) => Count::Few,
        _ => Count::Many,
    }
}

fn form(noun: &Noun, count: Count, case: Case) -> &'static str {
    let index = match (case, count) {
        (Case::Nom, Count::One) => 0,
        (Case::Nom, Count::Few) => 1,
        (_, Count::Part) | (Case::Gen, Count::One) => 2,
        _ => 3,
    };
    noun.forms[index]
}

/// `n` (at most 999 999 999 999) in `case`; `gender` is for a 1 or 2 at the end. A thousand or
/// million that leads the number has no "one" ("тысяча двести", "миллиард один миллион").
pub(super) fn cardinal(t: &Numbers, n: u64, case: Case, gender: Gender) -> String {
    if n == 0 {
        return t.units[case as usize][0].to_owned();
    }
    let mut words = Vec::new();
    for (k, scale) in t.scales.iter().enumerate().rev() {
        let size = 1000u64.pow(k as u32 + 1);
        let group = n / size % 1000;
        if group > 1 || group == 1 && n / size >= 1000 {
            below_thousand(t, group, case, scale.gender, &mut words);
        }
        if group > 0 {
            words.push(form(scale, count(group), case));
        }
    }
    below_thousand(t, n % 1000, case, gender, &mut words);
    words.join(" ")
}

fn below_thousand(t: &Numbers, n: u64, case: Case, gender: Gender, words: &mut Vec<&str>) {
    let c = case as usize;
    let (h, r) = ((n / 100) as usize, (n % 100) as usize);
    if h > 0 {
        words.push(t.hundreds[c][h]);
    }
    let unit = match r {
        10..=19 => {
            words.push(t.teens[c][r - 10]);
            0
        }
        20.. => {
            words.push(t.tens[c][r / 10]);
            r % 10
        }
        _ => r,
    };
    match unit {
        0 => {}
        1 => words.push(t.one[c][gender as usize]),
        2 if gender == Gender::F && case == Case::Nom => words.push(t.two_f),
        _ => words.push(t.units[c][unit]),
    }
}

/// `n` as an ordinal: the last word takes `form`, the words before it stay cardinal; a round
/// thousand or million is one word ("двухтысячного").
pub(super) fn ordinal(t: &Numbers, n: u64, form: Form) -> String {
    let ending = |(stem, set): (&str, usize)| format!("{stem}{}", t.endings[set][form as usize]);
    let low = n % 1000;
    let mut words = Vec::new();
    if n == 0 {
        words.push(ending(t.unit_stems[0]));
    } else if low > 0 {
        if n >= 1000 {
            words.push(cardinal(t, n - low, Case::Nom, Gender::M));
        }
        let (h, r) = ((low / 100) as usize, (low % 100) as usize);
        let stem = match r {
            0 => (t.hundred_stems[h], 0),
            _ => {
                if h > 0 {
                    words.push(t.hundreds[0][h].to_owned());
                }
                match r {
                    1..=9 => t.unit_stems[r],
                    10..=19 => (t.teen_stems[r - 10], 0),
                    _ if r.is_multiple_of(10) => t.ten_stems[r / 10],
                    _ => {
                        words.push(t.tens[0][r / 10].to_owned());
                        t.unit_stems[r % 10]
                    }
                }
            }
        };
        words.push(ending(stem));
    } else {
        let (mut scale, mut m) = (0, n / 1000);
        while m.is_multiple_of(1000) {
            m /= 1000;
            scale += 1;
        }
        let k = m % 1000;
        let rest = n - k * 1000u64.pow(scale as u32 + 1);
        if rest > 0 {
            words.push(cardinal(t, rest, Case::Nom, Gender::M));
        }
        let head = if k == 1 {
            String::new()
        } else {
            cardinal(t, k, Case::Gen, Gender::M).replace(' ', "")
        };
        words.push(format!("{head}{}", ending((t.scale_stems[scale], 0))));
    }
    words.join(" ")
}

/// `n` with `suffix`, written after a hyphen: a genitive cardinal ("5-ти", "2-х"), or an ordinal
/// in the suffix's form. `plural`: nothing or a plural year noun follows, so a round ten with
/// "-е" is plural ("90-е"). `None` when the words do not end with the suffix.
pub(super) fn suffixed(
    lang: &Lang,
    t: &Numbers,
    n: u64,
    suffix: &str,
    plural: bool,
) -> Option<String> {
    let ends = |words: String| words.ends_with(suffix).then_some(words);
    let plural = plural && n >= 20 && n.is_multiple_of(10) && suffix == "е";
    let words = match suffix {
        "ти" => cardinal(t, n, Case::Gen, Gender::M),
        "х" if matches!(count(n), Count::Few) => cardinal(t, n, Case::Gen, Gender::M),
        _ => {
            if let Some(words) = plural.then(|| ends(ordinal(t, n, Form::PlNom))).flatten() {
                return Some(words);
            }
            let &(_, form) = lang.suffixes.iter().find(|(s, _)| *s == suffix)?;
            ordinal(t, n, form)
        }
    };
    ends(words)
}

pub(super) fn say(lang: &Lang, t: &Numbers, phrase: Phrase) -> Option<String> {
    match phrase {
        Phrase::Amount {
            value,
            case,
            gender,
            scale,
            unit,
        } => {
            let mut words = Vec::new();
            let mut counted = match value {
                Value::Int(n) => {
                    words.push(cardinal(t, n, case, gender));
                    count(n)
                }
                Value::Range(a, b) => {
                    let first = cardinal(t, a, case, gender);
                    words.push(format!("{first}-{}", cardinal(t, b, case, gender)));
                    count(b)
                }
                Value::Decimal(whole, digits)
                    if digits.len() == 2
                        && scale.is_none()
                        && unit.is_some_and(|u| u.cents.is_some()) =>
                {
                    let unit = unit?;
                    let cents = unit.cents?;
                    let part: u64 = digits.parse().ok()?;
                    if whole > 0 || part == 0 {
                        words.push(cardinal(t, whole, case, unit.gender));
                        words.push(form(unit, count(whole), case).to_owned());
                    }
                    if part > 0 {
                        words.push(cardinal(t, part, case, cents.gender));
                        words.push(form(cents, count(part), case).to_owned());
                    }
                    return Some(words.join(" "));
                }
                Value::Decimal(whole, digits) if digits == "5" && whole > 1 => {
                    words.push(format!("{} {}", cardinal(t, whole, case, gender), t.half));
                    match count(whole) {
                        Count::One => Count::Part,
                        counted => counted,
                    }
                }
                Value::Decimal(whole, digits) => {
                    let part = t.parts.get(digits.len().checked_sub(1)?)?;
                    let numerator: u64 = digits.parse().ok()?;
                    words.push(cardinal(t, whole, case, t.whole.gender));
                    words.push(form(&t.whole, count(whole), case).to_owned());
                    words.push(cardinal(t, numerator, case, part.gender));
                    words.push(form(part, count(numerator), case).to_owned());
                    Count::Part
                }
            };
            if let Some(scale) = scale {
                words.push(form(scale, counted, case).to_owned());
                counted = Count::Many;
            }
            if let Some(unit) = unit {
                words.push(form(unit, counted, case).to_owned());
            }
            Some(words.join(" "))
        }
        Phrase::Ordinal(n, form) => Some(ordinal(t, n, form)),
        Phrase::Date { day, month, year } => {
            let mut words = format!("{} {}", ordinal(t, day, Form::Gen), lang.months[month - 1]);
            if let Some(year) = year {
                let noun = super::year_word(lang, Form::Gen);
                words = format!("{words} {} {noun}", ordinal(t, year, Form::Gen));
            }
            Some(words)
        }
        Phrase::Time {
            hour,
            minute,
            before,
        } => {
            let before = before.to_lowercase();
            let case = if lang.genitive.contains(&before.as_str()) {
                Case::Gen
            } else {
                Case::Nom
            };
            let hour = if t.at.contains(&before.as_str()) {
                ordinal(t, hour, Form::LocF)
            } else if minute == 0 {
                let noun = form(&t.hour, count(hour), case);
                format!("{} {noun}", cardinal(t, hour, case, t.hour.gender))
            } else {
                cardinal(t, hour, case, Gender::M)
            };
            Some(match minute {
                0 => hour,
                1..=9 => format!(
                    "{hour} {} {}",
                    t.units[0][0],
                    cardinal(t, minute, case, Gender::F)
                ),
                _ => format!("{hour} {}", cardinal(t, minute, case, Gender::F)),
            })
        }
        Phrase::Year(_) => None,
    }
}
