//! A release version: `major.minor.patch[-pre][+build]` read from a tag, ordered by
//! SemVer 2.0.0 section 11.

use std::cmp::Ordering;
use std::fmt;

/// A parsed version. Build metadata is dropped, so two versions that differ only in it are
/// equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Vec<Identifier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Identifier {
    Numeric(u64),
    Alphanumeric(String),
}

impl Version {
    /// Reads `1.2.3`, `v1.2.3`, `1.2.3-beta.2` or `1.2.3-beta.2+build.5`. Rejects anything that
    /// is not strict SemVer 2.0.0 (leading zeros, empty identifiers, other characters,
    /// surrounding spaces, a capital `V`), and numbers above `u64::MAX`.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let (text, build) = match text.split_once('+') {
            Some((text, build)) => (text, Some(build)),
            None => (text, None),
        };
        if let Some(build) = build
            && !build
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(identifier_byte))
        {
            return None;
        }
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut numbers = core.split('.').map(number);
        let (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) = (
            numbers.next(),
            numbers.next(),
            numbers.next(),
            numbers.next(),
        ) else {
            return None;
        };
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => pre.split('.').map(identifier).collect::<Option<Vec<_>>>()?,
        };
        Some(Version {
            major,
            minor,
            patch,
            pre,
        })
    }

    /// The version has a pre-release part (`-beta.1`).
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

/// A numeric part: digits only, no leading zero unless it is `0`.
fn number(text: &str) -> Option<u64> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    text.parse().ok()
}

fn identifier(text: &str) -> Option<Identifier> {
    if text.is_empty() || !text.bytes().all(identifier_byte) {
        return None;
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        number(text).map(Identifier::Numeric)
    } else {
        Some(Identifier::Alphanumeric(text.to_owned()))
    }
}

impl Ord for Identifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Identifier::Numeric(a), Identifier::Numeric(b)) => a.cmp(b),
            (Identifier::Numeric(_), Identifier::Alphanumeric(_)) => Ordering::Less,
            (Identifier::Alphanumeric(_), Identifier::Numeric(_)) => Ordering::Greater,
            (Identifier::Alphanumeric(a), Identifier::Alphanumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for Identifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `1.2.3` or `1.2.3-beta.2`: no leading `v` and no build metadata, as in the asset names.
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (i, part) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match part {
                Identifier::Numeric(n) => write!(f, "{n}")?,
                Identifier::Alphanumeric(s) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("must parse: {text:?}"))
    }

    #[test]
    fn parses_our_tags_with_and_without_v() {
        assert_eq!(v("v0.1.0-beta.1"), v("0.1.0-beta.1"));
        assert_eq!(v("v1.2.3").to_string(), "1.2.3");
        assert_eq!(v("0.1.0-beta.1").to_string(), "0.1.0-beta.1");
        assert_eq!(
            (
                v("10.20.30").major,
                v("10.20.30").minor,
                v("10.20.30").patch
            ),
            (10, 20, 30)
        );
        assert_eq!(v("0.0.0").to_string(), "0.0.0");
    }

    #[test]
    fn rejects_junk() {
        for text in [
            "",
            "v",
            "vv1.2.3",
            "V1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "1",
            "1.2",
            "1.2.3.4",
            "1..3",
            "a.b.c",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "-1.2.3",
            "1.2.3-",
            "1.2.3-beta..1",
            "1.2.3-beta.01",
            "1.2.3-be_ta",
            "1.2.3+",
            "1.2.3+a..b",
            "1.2.3-beta+",
            "1.2.3-é",
            "1.2.3\n",
            "18446744073709551616.0.0",
            "1.2.3-18446744073709551616",
            "latest",
            "nightly",
        ] {
            assert_eq!(Version::parse(text), None, "must be rejected: {text:?}");
        }
    }

    #[test]
    fn largest_numbers_parse() {
        assert_eq!(v("18446744073709551615.0.0").major, u64::MAX);
        assert!(v("1.0.0-18446744073709551615").is_prerelease());
    }

    #[test]
    fn prerelease_and_build_metadata() {
        assert!(v("1.0.0-beta.1").is_prerelease());
        assert!(v("1.0.0-0").is_prerelease());
        assert!(!v("1.0.0").is_prerelease());
        assert!(!v("1.0.0+build.7").is_prerelease());
        assert_eq!(v("1.0.0+build.7"), v("1.0.0"));
        assert_eq!(v("1.0.0-rc.1+abc"), v("1.0.0-rc.1"));
        assert_eq!(v("1.0.0+abc").to_string(), "1.0.0");
        assert_eq!(
            v("1.0.0-rc.1+001").cmp(&v("1.0.0-rc.1+002")),
            Ordering::Equal
        );
    }

    #[test]
    fn orders_by_section_11() {
        let ordered = [
            "0.0.1",
            "0.1.0-beta.1",
            "0.1.0-beta.2",
            "0.1.0-beta.11",
            "0.1.0",
            "1.0.0-0",
            "1.0.0-1",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "1.10.0",
            "2.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn alphanumeric_identifiers_compare_in_ascii_order() {
        assert!(v("1.0.0-Beta") < v("1.0.0-alpha"));
        assert!(v("1.0.0-a-b") < v("1.0.0-ab"));
        assert!(v("1.0.0-rc9") > v("1.0.0-rc10"));
    }

    fn generated() -> Vec<String> {
        let cores = [
            "0.0.0", "0.0.1", "0.1.0", "1.0.0", "1.0.10", "1.2.3", "2.0.0", "10.0.0",
        ];
        let pres = [
            "",
            "0",
            "1",
            "2",
            "11",
            "alpha",
            "alpha.0",
            "alpha.1",
            "alpha.beta",
            "alpha.1.2",
            "beta",
            "beta.2",
            "beta.11",
            "Beta",
            "rc.1",
            "rc1",
            "a-b",
            "-",
            "1a",
            "x.7.z.92",
        ];
        let builds = ["", "+1", "+build.5"];
        let mut out = Vec::new();
        for core in cores {
            for pre in pres {
                for build in builds {
                    let pre = if pre.is_empty() {
                        String::new()
                    } else {
                        format!("-{pre}")
                    };
                    out.push(format!("{core}{pre}{build}"));
                }
            }
        }
        out
    }

    #[test]
    fn order_matches_the_semver_crate() {
        let list = generated();
        let ours: Vec<Version> = list.iter().map(|t| v(t)).collect();
        let theirs: Vec<semver::Version> = list
            .iter()
            .map(|t| semver::Version::parse(t).unwrap())
            .collect();
        for i in 0..list.len() {
            for j in 0..list.len() {
                assert_eq!(
                    ours[i].cmp(&ours[j]),
                    theirs[i].cmp_precedence(&theirs[j]),
                    "{} vs {}",
                    list[i],
                    list[j]
                );
            }
        }
    }

    #[test]
    fn acceptance_matches_the_semver_crate() {
        let mut texts = generated();
        texts.extend(
            [
                "01.0.0",
                "1.0",
                "1.0.0-",
                "1.0.0-01",
                "1.0.0-a..b",
                "1.0.0+",
                "1.0.0-a_b",
                "1.0.0-0a",
                "1.0.0-00a",
                "1.0.0+00",
                "1.0.0+a.",
                "1.0.0-a+b+c",
                "1.0.0 ",
            ]
            .map(String::from),
        );
        for text in &texts {
            assert_eq!(
                Version::parse(text).is_some(),
                semver::Version::parse(text).is_ok(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn display_round_trips() {
        for text in generated() {
            let version = v(&text);
            assert_eq!(v(&version.to_string()), version, "{text}");
        }
    }

    #[test]
    fn a_numeric_part_is_digits_only() {
        assert_eq!(number("0"), Some(0));
        assert_eq!(number("7"), Some(7));
        assert_eq!(number("10"), Some(10));
        for text in ["", "+", "+1", "-1", "00", "07", "1a", "a", " 1", "1_0", "٣"] {
            assert_eq!(number(text), None, "must be rejected: {text:?}");
        }
        for text in ["+1.2.3", "1.+2.3", "1.2.+3"] {
            assert_eq!(Version::parse(text), None, "must be rejected: {text:?}");
        }
    }

    #[test]
    fn numeric_identifiers_sort_before_words_and_by_value() {
        let word = |text: &str| Identifier::Alphanumeric(text.to_owned());
        let ordered = [
            Identifier::Numeric(0),
            Identifier::Numeric(2),
            Identifier::Numeric(11),
            Identifier::Numeric(u64::MAX),
            word("-"),
            word("1a"),
            word("Beta"),
            word("beta"),
        ];
        for (i, a) in ordered.iter().enumerate() {
            for (j, b) in ordered.iter().enumerate() {
                assert_eq!(a.partial_cmp(b), Some(i.cmp(&j)), "{a:?} vs {b:?}");
            }
        }
        assert!(ordered[1] < ordered[2]);
    }

    #[test]
    fn versions_are_equal_exactly_when_neither_is_newer() {
        let versions: Vec<Version> = generated().iter().map(|text| v(text)).collect();
        for a in &versions {
            for b in &versions {
                assert_eq!(a == b, a.cmp(b) == Ordering::Equal, "{a} vs {b}");
            }
        }
    }
}
