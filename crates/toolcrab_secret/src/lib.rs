//! Tells whether a copied text is likely a password, an API token or a private key: known
//! token shapes, a PEM header, and otherwise a random-looking mix judged by zxcvbn. Pure
//! string logic, no UI and no platform code.
//!
//! It is a guess: word passphrases, letters-only random strings and human-made passwords
//! ("Summer2024!") are missed, and dense code without spaces can be flagged; the tests list
//! both kinds of mistake that are accepted.

use zxcvbn::matching::patterns::MatchPattern;

/// What `classify` thinks of a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    No,
    Likely(Reason),
}

/// Why a text is likely secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    KnownToken(TokenKind),
    /// A PEM `-----BEGIN … PRIVATE KEY-----` header anywhere in the text.
    PrivateKey,
    /// A random-looking mix of character classes that zxcvbn finds hard to guess.
    HighEntropy,
}

/// The provider shapes recognised by prefix and length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    GitHub,
    /// `sk-…` keys (OpenAI, Anthropic and others).
    ApiKey,
    AwsAccessKey,
    Slack,
    Stripe,
    Jwt,
    Npm,
    GoogleApiKey,
}

/// Shorter or longer whitespace-free texts are not judged by entropy (tokens still are).
pub const MIN_CHARS: usize = 8;
pub const MAX_CHARS: usize = 64;

/// 10^8 guesses: what zxcvbn charges for 8 random characters, and its own "score 3" boundary.
pub const MIN_GUESSES: u64 = 100_000_000;

/// Percent of the characters zxcvbn must leave unexplained (no word, date or keyboard run), so
/// identifiers made of words (`getUser2ById`) are not taken for random.
pub const MIN_RANDOM_PERCENT: usize = 75;

/// The verdict on `text` (surrounding whitespace ignored).
pub fn classify(text: &str) -> Verdict {
    let text = text.trim();
    if text.is_empty() {
        return Verdict::No;
    }
    if has_private_key(text) {
        return Verdict::Likely(Reason::PrivateKey);
    }
    if text.contains(char::is_whitespace) {
        return Verdict::No;
    }
    if let Some(kind) = known_token(text) {
        return Verdict::Likely(Reason::KnownToken(kind));
    }
    let length = text.chars().count();
    if !(MIN_CHARS..=MAX_CHARS).contains(&length) || is_excluded(text) {
        return Verdict::No;
    }
    let classes = classes(text);
    if !(classes >= 3 || (length >= 16 && classes >= 2)) {
        return Verdict::No;
    }
    let estimate = zxcvbn::zxcvbn(text, &[]);
    let random: usize = estimate
        .sequence()
        .iter()
        .filter(|part| matches!(part.pattern, MatchPattern::BruteForce))
        .map(|part| part.token.chars().count())
        .sum();
    if estimate.guesses() >= MIN_GUESSES && random * 100 >= MIN_RANDOM_PERCENT * length {
        Verdict::Likely(Reason::HighEntropy)
    } else {
        Verdict::No
    }
}

/// A `-----BEGIN <label>-----` header on one line whose label names a private key.
fn has_private_key(text: &str) -> bool {
    const BEGIN: &str = "-----BEGIN ";
    text.match_indices(BEGIN).any(|(start, _)| {
        let rest = &text[start + BEGIN.len()..];
        rest.find("-----")
            .map(|end| &rest[..end])
            .is_some_and(|label| !label.contains('\n') && label.contains("PRIVATE KEY"))
    })
}

fn known_token(text: &str) -> Option<TokenKind> {
    let alnum = |tail: &str| tail.chars().all(|c| c.is_ascii_alphanumeric());
    let word = |tail: &str| {
        tail.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let has_digit = |tail: &str| tail.chars().any(|c| c.is_ascii_digit());
    let tail_of = |prefixes: &[&str]| prefixes.iter().find_map(|p| text.strip_prefix(p));

    if let Some(tail) = tail_of(&["ghp_", "gho_", "ghu_", "ghs_", "ghr_"])
        && tail.len() >= 30
        && alnum(tail)
    {
        return Some(TokenKind::GitHub);
    }
    if let Some(tail) = tail_of(&["github_pat_"])
        && tail.len() >= 40
        && word(tail)
    {
        return Some(TokenKind::GitHub);
    }
    if let Some(tail) = tail_of(&["sk-"])
        && tail.len() >= 20
        && word(tail)
        && has_digit(tail)
        && tail.chars().any(|c| c.is_ascii_alphabetic())
    {
        return Some(TokenKind::ApiKey);
    }
    if let Some(tail) = tail_of(&["AKIA", "ASIA"])
        && tail.len() == 16
        && tail
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Some(TokenKind::AwsAccessKey);
    }
    if let Some(tail) = tail_of(&["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"])
        && tail.len() >= 10
        && tail.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && has_digit(tail)
    {
        return Some(TokenKind::Slack);
    }
    if let Some(tail) = tail_of(&["sk_live_", "rk_live_", "sk_test_"])
        && tail.len() >= 16
        && alnum(tail)
    {
        return Some(TokenKind::Stripe);
    }
    if is_jwt(text) {
        return Some(TokenKind::Jwt);
    }
    if let Some(tail) = tail_of(&["npm_"])
        && tail.len() >= 30
        && alnum(tail)
    {
        return Some(TokenKind::Npm);
    }
    if let Some(tail) = tail_of(&["AIza"])
        && tail.len() == 35
        && word(tail)
    {
        return Some(TokenKind::GoogleApiKey);
    }
    None
}

/// Three base64url parts of 8+ characters, the header starting with `eyJ` (`{"`).
fn is_jwt(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    text.starts_with("eyJ")
        && parts.len() == 3
        && parts.iter().all(|part| {
            part.len() >= 8
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='))
        })
}

/// Shapes that mix characters but are rarely secret.
fn is_excluded(text: &str) -> bool {
    is_url(text)
        || is_email(text)
        || is_path(text)
        || is_numeric(text)
        || is_uuid(text)
        || is_hex(text)
        || is_colour(text)
        || is_identifier(text)
        || is_name_and_number(text)
        || is_file_name(text)
        || is_domain(text)
}

fn is_url(text: &str) -> bool {
    text.contains("://") || text.to_ascii_lowercase().starts_with("www.")
}

fn is_email(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "._%+-".contains(c))
        && is_domain(domain)
}

fn is_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    drive || ["/", "~/", "./", "../"].iter().any(|p| text.starts_with(p))
}

/// Digits with separators: phone numbers, dates, times, IPv4, versions (also `v1.2.3`).
fn is_numeric(text: &str) -> bool {
    let rest = text.strip_prefix(['v', 'V']).unwrap_or(text);
    rest.starts_with(|c: char| c.is_ascii_digit() || "+(".contains(c))
        && rest.chars().any(|c| c.is_ascii_digit())
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || "+-./:()_,#".contains(c))
}

/// `8-4-4-4-12` hex digits.
fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Hashes and commit ids (7 to 64 hex digits, also after `0x`), and IPv6 addresses.
fn is_hex(text: &str) -> bool {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    let hash = (7..=64).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_hexdigit());
    let ipv6 =
        text.matches(':').count() >= 2 && text.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    hash || ipv6
}

/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`.
fn is_colour(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|hex| {
        [3, 4, 6, 8].contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// Letters only, or letters joined by `_`, `-`, `.`: words, camelCase, snake_case, kebab-case,
/// dotted.names.
fn is_identifier(text: &str) -> bool {
    text.chars().any(char::is_alphabetic)
        && text
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, '_' | '-' | '.'))
}

/// A name then a number or version: `JIRA-4521`, `toolcrab-0.1.0`, `TLSv1.3`, `node@18.17.1`.
fn is_name_and_number(text: &str) -> bool {
    let Some(split) = text.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let (name, number) = text.split_at(split);
    name.chars().any(char::is_alphabetic)
        && name
            .chars()
            .all(|c| c.is_alphabetic() || "-_.@:".contains(c))
        && number
            .chars()
            .all(|c| c.is_ascii_digit() || "-_.".contains(c))
}

/// `stem.ext`: a plain stem and a 1–5 character extension in one case (`README.md`, `IMG.JPG`).
fn is_file_name(text: &str) -> bool {
    let Some((stem, extension)) = text.rsplit_once('.') else {
        return false;
    };
    let one_case = extension
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        || extension
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    !stem.is_empty()
        && stem
            .chars()
            .all(|c| c.is_alphanumeric() || "_-.".contains(c))
        && (1..=5).contains(&extension.len())
        && extension.starts_with(|c: char| c.is_ascii_alphabetic())
        && one_case
}

/// Two or more dot-separated labels ending in a letters-only top-level label in one case.
fn is_domain(text: &str) -> bool {
    let labels: Vec<&str> = text.split('.').collect();
    let Some(top) = labels.last() else {
        return false;
    };
    let top_ok = top.len() >= 2
        && (top.chars().all(|c| c.is_ascii_lowercase())
            || top.chars().all(|c| c.is_ascii_uppercase()));
    labels.len() >= 2
        && top_ok
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// How many of lower, upper, digit and symbol (anything else) appear.
fn classes(text: &str) -> usize {
    let (mut lower, mut upper, mut digit, mut symbol) = (false, false, false, false);
    for c in text.chars() {
        if c.is_lowercase() {
            lower = true;
        } else if c.is_uppercase() {
            upper = true;
        } else if c.is_numeric() {
            digit = true;
        } else {
            symbol = true;
        }
    }
    [lower, upper, digit, symbol]
        .into_iter()
        .filter(|&b| b)
        .count()
}

#[cfg(test)]
mod tests;
