//! Reads a `SHA256SUMS` file as `sha256sum` writes it: `<64 hex digits>  <name>` per line, or
//! `<hex> *<name>` in binary mode.

use std::collections::BTreeMap;
use std::fmt;

/// Why a checksum list cannot be read; `line` counts from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No hash, separator and name.
    Malformed { line: usize },
    /// The hash is not 64 hex digits.
    BadHash { line: usize },
    /// A name is listed twice.
    Duplicate { name: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Malformed { line } => write!(f, "SHA256SUMS line {line} is not `hash  name`"),
            Error::BadHash { line } => write!(f, "SHA256SUMS line {line} has no SHA-256 hash"),
            Error::Duplicate { name } => write!(f, "SHA256SUMS lists {name} twice"),
        }
    }
}

impl std::error::Error for Error {}

/// The SHA-256 of each listed file name. Accepts `\r\n` line ends, upper and lower case hex and
/// blank lines; the name is taken as written (spaces inside it included).
pub fn parse(text: &str) -> Result<BTreeMap<String, [u8; 32]>, Error> {
    let mut sums = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        if line.trim().is_empty() {
            continue;
        }
        let Some((hash, rest)) = line.split_once(' ') else {
            return Err(Error::Malformed { line: line_no });
        };
        let name = rest.strip_prefix([' ', '*']).unwrap_or_default();
        if name.is_empty() {
            return Err(Error::Malformed { line: line_no });
        }
        let hash = digest(hash).ok_or(Error::BadHash { line: line_no })?;
        if sums.insert(name.to_owned(), hash).is_some() {
            return Err(Error::Duplicate {
                name: name.to_owned(),
            });
        }
    }
    Ok(sums)
}

fn digest(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; 32];
    for (byte, i) in out.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&hex[i..i + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const B: &str = "00FF00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff0001";

    #[test]
    fn reads_text_and_binary_lines() {
        let text =
            format!("{A}  Toolcrab-1.0.0-linux-amd64.deb\n{B} *Toolcrab-1.0.0-macos-arm64.zip\n");
        let sums = parse(&text).unwrap();
        assert_eq!(sums.len(), 2);
        let a = sums["Toolcrab-1.0.0-linux-amd64.deb"];
        assert_eq!((a[0], a[1], a[30], a[31]), (0xe3, 0xb0, 0xb8, 0x55));
        let b = sums["Toolcrab-1.0.0-macos-arm64.zip"];
        assert_eq!(
            (b[0], b[1], b[31]),
            (0x00, 0xff, 0x01),
            "upper and lower case hex"
        );
    }

    #[test]
    fn crlf_blank_lines_and_no_final_newline() {
        let text = format!("\r\n{A}  one\r\n\r\n   \r\n{B}  two");
        let sums = parse(&text).unwrap();
        assert_eq!(sums.keys().collect::<Vec<_>>(), ["one", "two"]);
    }

    #[test]
    fn empty_text_is_an_empty_list() {
        assert!(parse("").unwrap().is_empty());
        assert!(parse("\n\n").unwrap().is_empty());
    }

    #[test]
    fn names_keep_their_spaces() {
        let sums = parse(&format!("{A}  my file.txt \n")).unwrap();
        assert!(sums.contains_key("my file.txt "));
        let sums = parse(&format!("{A}   lead\n")).unwrap();
        assert!(
            sums.contains_key(" lead"),
            "only one separator after the space is taken"
        );
    }

    #[test]
    fn malformed_lines() {
        for (text, line) in [
            (A.to_owned(), 1),
            (format!("{A} "), 1),
            (format!("{A}  "), 1),
            (format!("{A} *"), 1),
            (format!("{A}\tname"), 1),
            (format!("{A} name"), 1),
            (format!("{A}  ok\nnot a line"), 2),
        ] {
            assert_eq!(parse(&text), Err(Error::Malformed { line }), "{text:?}");
        }
    }

    #[test]
    fn bad_hashes() {
        for (hash, why) in [
            (&A[..63], "63 digits"),
            (&format!("{A}0")[..], "65 digits"),
            (&A[..62], "62 digits"),
            ("", "empty"),
            (&format!("g{}", &A[1..])[..], "not hex"),
            (&format!("+{}", &A[1..])[..], "a sign"),
            (&format!("é{}", &A[2..])[..], "not ASCII"),
        ] {
            let text = format!("{hash}  name\n");
            assert_eq!(parse(&text), Err(Error::BadHash { line: 1 }), "{why}");
        }
        assert_eq!(
            parse(&format!("{A}  a\n\n{}  b", &A[..10])),
            Err(Error::BadHash { line: 3 })
        );
    }

    #[test]
    fn a_duplicate_name_is_an_error() {
        let text = format!("{A}  same\n{B} *same\n");
        assert_eq!(
            parse(&text),
            Err(Error::Duplicate {
                name: "same".into()
            })
        );
        let same_hash = format!("{A}  same\n{A}  same\n");
        assert_eq!(
            parse(&same_hash),
            Err(Error::Duplicate {
                name: "same".into()
            })
        );
    }
}
