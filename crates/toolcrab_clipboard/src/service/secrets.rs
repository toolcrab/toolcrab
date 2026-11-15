//! Heuristic check for copied text that looks like a secret (API token, private key,
//! password). Such copies are not stored. Pure string logic, no regex.
//!
//! It cannot catch a human-made password ("summer2024") and it can skip a harmless random
//! string; the tests list both kinds of mistake that are accepted.

/// Key names that, followed by `=` or `:` and a one-word value, mark a credential.
const CREDENTIAL_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "api_key",
    "api-key",
    "apikey",
    "access_key",
    "private_key",
];

/// Command-line flags whose next word is a credential.
const CREDENTIAL_FLAGS: &[&str] = &["--password", "--passwd", "--token", "--api-key", "--secret"];

/// True when `text` should not be stored because it looks like a secret.
pub fn looks_like_secret(text: &str) -> bool {
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return true;
    }
    text.lines().any(has_credential_assignment)
        || text.lines().any(has_credential_flag)
        || text.split_whitespace().any(word_is_secret)
}

/// One whitespace-free word: a known token format or a random-looking mix of characters.
fn word_is_secret(word: &str) -> bool {
    let word = word.trim_matches(|c: char| "\"'`,;()[]{}<>".contains(c));
    if is_url(word) || is_uuid(word) || is_email(word) {
        return false;
    }
    is_known_token(word) || is_random_mix(word)
}

fn is_known_token(word: &str) -> bool {
    let token_chars = |rest: &str, min_len: usize| {
        rest.len() >= min_len
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if let Some(rest) = word.strip_prefix("sk-") {
        return token_chars(rest, 20);
    }
    if let Some(rest) = word.strip_prefix("github_pat_") {
        return token_chars(rest, 20);
    }
    if let Some(rest) = word.strip_prefix("ghp_") {
        return token_chars(rest, 30);
    }
    if let Some(rest) = word.strip_prefix("xoxb-") {
        return token_chars(rest, 10);
    }
    if let Some(rest) = word.strip_prefix("AKIA") {
        return rest.len() == 16
            && rest
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    }
    is_jwt(word)
}

/// `eyJ…` header, three non-empty base64url parts separated by dots.
fn is_jwt(word: &str) -> bool {
    let parts: Vec<&str> = word.split('.').collect();
    word.starts_with("eyJ")
        && parts.len() == 3
        && parts.iter().all(|part| {
            part.len() >= 4
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '=')
        })
}

/// 20 to 160 characters that mix letters, digits and symbols. `-`, `_`, `.` and `/` do not
/// count as symbols, so identifiers, versions, file names and paths pass.
fn is_random_mix(word: &str) -> bool {
    let length = word.chars().count();
    let has_letter = word.chars().any(char::is_alphabetic);
    let has_digit = word.chars().any(|c| c.is_ascii_digit());
    let has_symbol = word
        .chars()
        .any(|c| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '.' | '/'));
    (20..=160).contains(&length) && has_letter && has_digit && has_symbol
}

/// `key=value`, `key: value`, `"key": "value"` where the value is the last word on the line.
/// Requiring the last word keeps prose like "password: click the link below" out.
fn has_credential_assignment(line: &str) -> bool {
    // ASCII lowercase keeps byte offsets equal to the original line.
    let lower = line.to_ascii_lowercase();
    CREDENTIAL_KEYS.iter().any(|key| {
        lower.match_indices(key).any(|(start, _)| {
            let before = lower[..start].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric()) {
                return false;
            }
            let after_key = lower[start + key.len()..].trim_start_matches(['"', '\'', ' ']);
            let Some(after_separator) = after_key
                .strip_prefix('=')
                .or_else(|| after_key.strip_prefix(':'))
            else {
                return false;
            };
            let value = after_separator
                .trim()
                .trim_matches(|c: char| "\"',;".contains(c));
            !value.is_empty() && !value.contains(char::is_whitespace)
        })
    })
}

/// `--password VALUE` on one line.
fn has_credential_flag(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.windows(2).any(|pair| {
        CREDENTIAL_FLAGS
            .iter()
            .any(|flag| pair[0].eq_ignore_ascii_case(flag))
    })
}

fn is_url(word: &str) -> bool {
    word.starts_with("http://") || word.starts_with("https://")
}

fn is_email(word: &str) -> bool {
    let Some((name, domain)) = word.split_once('@') else {
        return false;
    };
    let allowed = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    !name.is_empty()
        && domain.contains('.')
        && name.chars().all(allowed)
        && domain.chars().all(allowed)
}

/// `8-4-4-4-12` hex digits.
fn is_uuid(word: &str) -> bool {
    let groups: Vec<&str> = word.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.chars().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_secret(inputs: &[&str]) {
        for input in inputs {
            assert!(looks_like_secret(input), "must be caught: {input:?}");
        }
    }

    fn assert_not_secret(inputs: &[&str]) {
        for input in inputs {
            assert!(!looks_like_secret(input), "must pass: {input:?}");
        }
    }

    #[test]
    fn ordinary_text_passes() {
        assert_not_secret(&[
            "",
            "   ",
            "\n\t",
            "a",
            "Hello, world!",
            "Привет, мир! 👋 Ça va?",
            "Meeting at 10:30 in room 4B, bring the Q3-report.",
            "fn main() { println!(\"hi\"); }",
        ]);
    }

    #[test]
    fn pem_private_key_is_caught() {
        assert_secret(&[
            "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\n-----END PRIVATE KEY-----",
            "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n",
        ]);
    }

    #[test]
    fn pem_public_key_passes() {
        assert_not_secret(&[
            "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOC\n-----END PUBLIC KEY-----",
        ]);
    }

    #[test]
    fn openai_style_sk_token_is_caught() {
        assert_secret(&[
            "sk-abcdefghijklmnopqrstuvwxyz012345",
            "sk-proj-AbCdEf0123456789_xyzXYZ",
            "export KEY sk-abcdefghijklmnopqrst",
        ]);
    }

    #[test]
    fn sk_prefix_in_prose_or_short_passes() {
        assert_not_secret(&[
            "we use sk-learn for that",
            "sk-",
            "sk-abcdefghijklmnopqrs", // 19 chars after the prefix
            "the sk-tokens are rotated weekly",
        ]);
    }

    #[test]
    fn github_tokens_are_caught() {
        assert_secret(&[
            "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789",
            "github_pat_11ABCDEFG0123456789_abcdefghijklmnop",
        ]);
    }

    #[test]
    fn github_prefix_without_token_body_passes() {
        assert_not_secret(&["ghp_", "ghp_short", "github_pat_", "see github_pat_docs"]);
    }

    #[test]
    fn aws_access_key_id_is_caught_only_at_exact_length() {
        assert_secret(&["AKIAIOSFODNN7EXAMPLE"]);
        assert_not_secret(&[
            "AKIAIOSFODNN7EXAMPL",   // 15 after prefix
            "AKIAIOSFODNN7EXAMPLE1", // 17 after prefix
            "AKIAiosfodnn7example",  // lowercase
            "AKIA",
        ]);
    }

    #[test]
    fn slack_bot_token_is_caught() {
        assert_secret(&["xoxb-1234567890-abcdefghij"]);
        assert_not_secret(&["xoxb-", "xoxb-123"]);
    }

    #[test]
    fn jwt_is_caught() {
        assert_secret(&[
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            "Authorization: Bearer eyJhbGci.eyJzdWIi.c2lnbmF0",
        ]);
    }

    #[test]
    fn jwt_lookalikes_pass() {
        assert_not_secret(&[
            "eyJhbGci",             // one part
            "eyJhbGci.eyJzdWIi",    // two parts
            "eyJhbGci.eyJzdWIi.ab", // last part too short
            "eyJ.a.b",              // parts too short
            "abc.def.ghi",          // no eyJ header
            "eyJhbGci..c2lnbmF0",   // empty middle part
        ]);
    }

    #[test]
    fn credential_assignments_are_caught() {
        assert_secret(&[
            "password=hunter2",
            "PASSWORD=hunter2",
            "Password: hunter2",
            "password = hunter2",
            "db_password=hunter2",
            "GITHUB_TOKEN=abc123",
            "token: abc",
            "api_key=\"abc\"",
            "API-KEY: abc",
            "apikey=xyz",
            "\"token\": \"abc123\",",
            "user=bob\npassword=hunter2\nhost=db",
            "secret: s3cr3t",
            "pwd=x",
        ]);
    }

    #[test]
    fn prose_mentioning_credentials_passes() {
        assert_not_secret(&[
            "I forgot my password again",
            "Reset your password: click the link below",
            "password:",
            "password =",
            "password=\"\"",
            "Tokens: see the docs for details",
            "passwordless login is enabled",
            "the token is valid for 1 hour",
            "mytoken=abc", // key glued to a word
        ]);
    }

    #[test]
    fn credential_flags_are_caught() {
        assert_secret(&[
            "mysql -u root --password hunter2",
            "cli login --TOKEN abc123",
            "deploy --api-key xyz --verbose",
            "tool --password=hunter2",
        ]);
    }

    #[test]
    fn credential_flag_without_value_passes() {
        assert_not_secret(&["mysql -u root --password", "--token", "the password flag"]);
    }

    #[test]
    fn random_mix_word_is_caught_from_20_to_160_chars() {
        let word = |length: usize| {
            let mut word = String::from("a1!");
            word.push_str(&"x".repeat(length - 3));
            word
        };
        assert!(!looks_like_secret(&word(19)), "19 chars");
        assert!(looks_like_secret(&word(20)), "20 chars");
        assert!(looks_like_secret(&word(90)), "90 chars");
        assert!(looks_like_secret(&word(160)), "160 chars");
        assert!(!looks_like_secret(&word(161)), "161 chars");
    }

    #[test]
    fn random_mix_length_counts_chars_not_bytes() {
        // 20 chars but 34 bytes: must be judged as 20 chars.
        let word = format!("ж1!{}", "ж".repeat(17));
        assert_eq!(word.chars().count(), 20);
        assert!(looks_like_secret(&word));
        // 19 chars, more than 20 bytes.
        let word = format!("ж1!{}", "ж".repeat(16));
        assert!(!looks_like_secret(&word));
    }

    #[test]
    fn random_mix_needs_letters_digits_and_symbols() {
        assert_secret(&["Xk9#mP2$vL5@nQ8&wR3!", "  Xk9#mP2$vL5@nQ8&wR3!  "]);
        assert_not_secret(&[
            "abcdefghijklmnopqrstuvwxy",                // 25 letters only
            "1234567890123456789012345",                // digits only
            "!@#$%^&*()!@#$%^&*()!@#$%",                // symbols only
            "abcdefghij1234567890abcde",                // letters + digits
            "abcdefghij!@#$%^&*()abcde",                // letters + symbols
            "da39a3ee5e6b4b0d3255bfef95601890afd80709", // git SHA-1
            "my_variable_name_2024_final",              // `_` is not a symbol
            "gpui-pre-0.3.12-beta.4-macos",             // version string
            "report-2024-11-15.final.pdf",              // file name
        ]);
    }

    #[test]
    fn exempt_word_shapes_pass_even_when_they_mix_characters() {
        assert_not_secret(&[
            "https://example.com/callback?code=Xk9mP2vL5nQ8wR3&state=a1!b2",
            "http://localhost:8080/api/v1/items?id=42&sort=desc",
            "550e8400-e29b-41d4-a716-446655440000",
            "550E8400-E29B-41D4-A716-446655440000",
            "/Users/me/projects/rust2/toolcrab/Cargo.toml",
            "~/Library/Application Support/toolcrab2/config.toml",
            "./target/debug/build/gpui-pre-9ada2f862dd02f93",
            "alex.sample2024@example.com",
        ]);
    }

    #[test]
    fn uuid_lookalikes_are_not_exempt() {
        // Wrong group sizes, so it is judged as a plain word: letters + digits + `#`.
        assert_secret(&["550e8400-e29b-41d4-a716-44665544#000"]);
    }

    #[test]
    fn secret_anywhere_in_longer_text_is_caught() {
        assert_secret(&[
            "Here is the key: ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789 thanks",
            "line one\nline two\nAKIAIOSFODNN7EXAMPLE\nline four",
        ]);
    }

    #[test]
    fn accepted_false_positives() {
        // Known mistakes we accept: rare in normal copies, hard to tell apart from secrets.
        assert_secret(&[
            "C:\\Users\\me\\Projects2\\toolcrab", // Windows path: `\` and `:` are symbols
            "foo(bar1,baz2)+qux3*quux4",          // dense code expression without spaces
            "use the --password flag",            // a flag followed by any word
            // Base64 lines with `+` (certificates, public keys) mix letters, digits, symbols.
            "-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIE3x9Q\n-----END CERTIFICATE-----",
        ]);
    }

    #[test]
    fn accepted_misses() {
        // Known secrets we do not catch.
        assert_not_secret(&[
            "summer2024",                         // human-made password
            "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9",        // random key without symbols
            "please use hunter2 as the password", // password inside prose
        ]);
    }
}
