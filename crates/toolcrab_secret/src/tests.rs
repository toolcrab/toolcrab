use super::*;

// Token-shaped values are built from parts at run time, so no literal in this file looks like
// a real provider's token to a secret scanner. None of them carries a valid checksum.

const ALNUM: &str = "Fake0Fake1Fake2Fake3Fake4Fake5Fake6Fake7Fake8Fake9";

fn tail(len: usize) -> String {
    ALNUM.chars().cycle().take(len).collect()
}

fn token(prefix: &[&str], len: usize) -> String {
    format!("{}{}", prefix.concat(), tail(len))
}

fn likely(text: &str) -> bool {
    matches!(classify(text), Verdict::Likely(_))
}

fn assert_no(inputs: &[&str]) {
    for input in inputs {
        assert_eq!(classify(input), Verdict::No, "must be No: {input:?}");
    }
}

fn assert_entropy(inputs: &[&str]) {
    for input in inputs {
        assert_eq!(
            classify(input),
            Verdict::Likely(Reason::HighEntropy),
            "must be Likely(HighEntropy): {input:?}"
        );
    }
}

fn assert_token(input: &str, kind: TokenKind) {
    assert_eq!(
        classify(input),
        Verdict::Likely(Reason::KnownToken(kind)),
        "{input:?}"
    );
}

#[test]
fn empty_and_blank_are_no() {
    assert_no(&["", " ", "\n", "\t \r\n", "\u{00a0}\u{2003}"]);
}

#[test]
fn surrounding_whitespace_and_newlines_are_ignored() {
    for input in ["  Xk9#mP2$vL5q  ", "\nXk9#mP2$vL5q\n", "\tXk9#mP2$vL5q\r\n"] {
        assert_eq!(classify(input), classify("Xk9#mP2$vL5q"), "{input:?}");
        assert!(likely(input), "{input:?}");
    }
}

#[test]
fn whitespace_inside_is_no_even_around_a_random_word() {
    assert_no(&[
        "Xk9#mP2$ vL5q@nQ8",
        "my password is Xk9#mP2$vL5q",
        "Xk9#mP2$\nvL5q@nQ8",
        "Hello, world!",
        "Meeting at 10:30 in room 4B, bring the Q3-report.",
        "correct horse battery staple",
    ]);
}

#[test]
fn length_boundaries_7_8_64_65() {
    let random =
        |len: usize| -> String { "Xk9#mP2$vL5@nQ8&wR3!".chars().cycle().take(len).collect() };
    assert_eq!(classify(&random(7)), Verdict::No, "7 chars");
    assert!(likely(&random(8)), "8 chars");
    assert!(likely(&random(30)), "30 chars");
    assert!(likely(&random(64)), "64 chars");
    assert_eq!(classify(&random(65)), Verdict::No, "65 chars");
}

#[test]
fn length_counts_chars_not_bytes() {
    let eight = "Ж9#mP2$v";
    assert_eq!(eight.chars().count(), 8);
    assert!(eight.len() > 8);
    assert!(likely(eight));
    assert_eq!(classify("Ж9#mP2$"), Verdict::No, "7 chars, 8 bytes");
}

#[test]
fn private_keys_are_found_anywhere_even_multi_line() {
    let body = "\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\nAmFrZWJvZHlmYWtlYm9keQ==\n";
    for label in [
        "PRIVATE KEY",
        "RSA PRIVATE KEY",
        "EC PRIVATE KEY",
        "OPENSSH PRIVATE KEY",
        "ENCRYPTED PRIVATE KEY",
    ] {
        let pem = format!("-----BEGIN {label}-----{body}-----END {label}-----");
        assert_eq!(
            classify(&pem),
            Verdict::Likely(Reason::PrivateKey),
            "{label}"
        );
        let inside = format!("the key:\n\n  {pem}\n\nthanks");
        assert_eq!(classify(&inside), Verdict::Likely(Reason::PrivateKey));
    }
}

#[test]
fn other_pem_blocks_and_broken_headers_are_no() {
    assert_no(&[
        "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOC\n-----END PUBLIC KEY-----",
        "-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIE\n-----END CERTIFICATE-----",
        "-----BEGIN PRIVATE\nKEY-----\nabc",
        "-----BEGIN PRIVATE KEY",
        "BEGIN PRIVATE KEY",
        "talk about a PRIVATE KEY-----",
    ]);
}

#[test]
fn github_tokens_positive_bare_prefix_and_near_misses() {
    for prefix in ["ghp", "gho", "ghu", "ghs", "ghr"] {
        assert_token(&token(&[prefix, "_"], 36), TokenKind::GitHub);
        assert_token(&token(&[prefix, "_"], 30), TokenKind::GitHub);
        assert_no(&[&token(&[prefix, "_"], 0)]);
        assert_ne!(
            classify(&token(&[prefix, "_"], 29)),
            Verdict::Likely(Reason::KnownToken(TokenKind::GitHub)),
            "29 chars after {prefix}_"
        );
    }
    assert_token(&token(&["github", "_pat_"], 82), TokenKind::GitHub);
    assert_token(
        &format!("github_pat_11{}_{}", tail(20), tail(30)),
        TokenKind::GitHub,
    );
    assert_no(&["github_pat_", "see_github_pat_docs"]);
    assert_ne!(
        classify(&token(&["github", "_pat_"], 39)),
        Verdict::Likely(Reason::KnownToken(TokenKind::GitHub))
    );
    let with_symbol = format!("{}!", token(&["gh", "p_"], 36));
    assert_ne!(
        classify(&with_symbol),
        Verdict::Likely(Reason::KnownToken(TokenKind::GitHub))
    );
}

#[test]
fn sk_api_keys_need_a_long_mixed_tail() {
    assert_token(&token(&["sk", "-"], 48), TokenKind::ApiKey);
    assert_token(&format!("sk-proj-{}", tail(40)), TokenKind::ApiKey);
    assert_token(&format!("sk-ant-api03-{}", tail(60)), TokenKind::ApiKey);
    assert_no(&["sk-", "sk-learn", "sk-this-is-a-long-kebab-name"]);
    assert_ne!(
        classify(&token(&["sk", "-"], 19)),
        Verdict::Likely(Reason::KnownToken(TokenKind::ApiKey)),
        "19 chars after sk-"
    );
}

#[test]
fn aws_access_key_ids_are_exactly_16_upper_alnum_after_the_prefix() {
    let body = "FAKEFAKEFAKE0000";
    for prefix in ["AK", "AS"] {
        let id = format!("{prefix}IA{body}");
        assert_token(&id, TokenKind::AwsAccessKey);
        assert_ne!(
            classify(&format!("{id}1")),
            classify(&id),
            "17 after the prefix"
        );
        assert_ne!(classify(&id[..19]), classify(&id), "15 after the prefix");
    }
    assert_ne!(
        classify(&format!("AKIA{}", body.to_lowercase())),
        Verdict::Likely(Reason::KnownToken(TokenKind::AwsAccessKey))
    );
    assert_no(&["AKIA", "ASIA"]);
}

#[test]
fn slack_tokens_by_each_letter() {
    for letter in ["b", "a", "p", "r", "s"] {
        assert_token(
            &format!("xox{letter}-{}-{}", "1234567890", tail(24)),
            TokenKind::Slack,
        );
        assert_no(&[&format!("xox{letter}-"), &format!("xox{letter}-123")]);
    }
    assert_ne!(
        classify(&format!("xoxz-1234567890-{}", tail(24))),
        Verdict::Likely(Reason::KnownToken(TokenKind::Slack)),
        "not a Slack letter"
    );
    assert_ne!(
        classify("xoxb-abcdefghijklmnop"),
        Verdict::Likely(Reason::KnownToken(TokenKind::Slack)),
        "no digit"
    );
}

#[test]
fn stripe_keys_live_and_test() {
    for prefix in [["sk", "_live_"], ["rk", "_live_"], ["sk", "_test_"]] {
        assert_token(&token(&prefix, 24), TokenKind::Stripe);
        assert_token(&token(&prefix, 16), TokenKind::Stripe);
        assert_ne!(
            classify(&token(&prefix, 15)),
            Verdict::Likely(Reason::KnownToken(TokenKind::Stripe))
        );
        assert_no(&[&prefix.concat()]);
    }
    assert_ne!(
        classify(&token(&["pk", "_live_"], 24)),
        Verdict::Likely(Reason::KnownToken(TokenKind::Stripe)),
        "a publishable key is not secret"
    );
}

#[test]
fn jwts_have_three_long_base64url_parts() {
    let jwt = format!("eyJ{}.eyJ{}.{}", tail(20), tail(30), tail(43));
    assert_token(&jwt, TokenKind::Jwt);
    assert_token(
        &format!("eyJhbGci.eyJzdWIi.{}-_x", tail(10)),
        TokenKind::Jwt,
    );
    assert_no(&["eyJhbGci", "eyJhbGci.eyJzdWIi", "eyJ.a.b"]);
    for near in [
        format!("eyJ{}.eyJ{}", tail(20), tail(30)),
        format!("eyJ{}.eyJ{}.abc", tail(20), tail(30)),
        format!("abc{}.eyJ{}.{}", tail(20), tail(30), tail(43)),
        format!("eyJ{}..{}", tail(20), tail(43)),
        format!("eyJ{}.eyJ{}.{}.{}", tail(20), tail(30), tail(10), tail(10)),
    ] {
        assert_ne!(
            classify(&near),
            Verdict::Likely(Reason::KnownToken(TokenKind::Jwt)),
            "{near}"
        );
    }
}

#[test]
fn npm_and_google_keys() {
    assert_token(&token(&["np", "m_"], 36), TokenKind::Npm);
    assert_no(&["npm_", "npm_install"]);
    assert_ne!(
        classify(&token(&["np", "m_"], 29)),
        Verdict::Likely(Reason::KnownToken(TokenKind::Npm))
    );
    assert_token(&token(&["AI", "za"], 35), TokenKind::GoogleApiKey);
    assert_token(&format!("AIza{}-_", tail(33)), TokenKind::GoogleApiKey);
    for len in [34, 36] {
        assert_ne!(
            classify(&token(&["AI", "za"], len)),
            Verdict::Likely(Reason::KnownToken(TokenKind::GoogleApiKey)),
            "{len} after AIza"
        );
    }
    assert_no(&["AIza"]);
}

#[test]
fn tokens_win_over_the_length_limit() {
    let long = token(&["github", "_pat_"], 82);
    assert!(long.chars().count() > MAX_CHARS);
    assert!(likely(&long));
}

#[test]
fn generated_passwords_of_several_styles_are_likely() {
    assert_entropy(&[
        "q9WmZr4T7xKp",                     // 12, letters + digits
        "wX3$kL9@pQ7!",                     // 12, with symbols
        "vQ8nRt2LmX4pK7sB",                 // 16, letters + digits
        "h7K#p2Qx9Lm!4Wv8",                 // 16, with symbols
        "h7Kp2Qx9Lm4Wv8Rt3Ny6",             // 20
        "T6&rq!Vz2#mWx8@Lb4^n",             // 20, with symbols
        "Gm4pXz8Qr2Lw6Nt9Bv3Hk7Jd5Fs1Yc0a", // 32
        "e8#Qk2!vB7$mZ4^pW9&tL3*rN6@xC1%h", // 32, with symbols
        "zP4wL8nK",                         // 8
    ]);
}

#[test]
fn one_password_style_groups_are_likely() {
    // `xxxxxx-xxxxxx-xxxxxx` with digits and both cases: what 1Password generates by default.
    assert_entropy(&[
        "fUwq3k-Xbzr7d-mPq2Tn",
        "k7Ghzr-fUbqe2-wonzyX",
        "R9mvTq-8dHkwz-Lp3Xne",
    ]);
}

#[test]
fn recovery_codes_are_likely() {
    assert_entropy(&["a1b2-c3d4-e5f6", "8f3k-2m9x-q7w4", "k3p9-x2m7"]);
    // Without the dashes it mixes two classes in fewer than 16 characters: a known miss.
    assert_eq!(classify("x7q2m9k4p1"), Verdict::No);
}

#[test]
fn hashes_ids_and_numbers_are_no() {
    assert_no(&[
        "da39a3ee",                                                         // short commit
        "da39a3ee5e6b4b0d3255bfef95601890afd80709",                         // SHA-1
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", // SHA-256
        "0x52908400098527886E0F7030069857D2E4169EE7",                       // 0x address
        "550e8400-e29b-41d4-a716-446655440000",                             // UUID
        "550E8400-E29B-41D4-A716-446655440000",
        "#a1b2c3d4",
        "1.20.300",
        "v10.20.30",
        "+1-555-123-4567",
        "(555)123-4567",
        "2026-11-18",
        "18.11.2026",
        "11/18/2026",
        "12:30:45",
        "192.168.100.200",
        "fe80::1ff:fe23:4567:890a",
        "12345678901234567890",
    ]);
}

#[test]
fn links_paths_and_mail_are_no() {
    assert_no(&[
        "https://example.com/cb?code=Xk9mP2&s=a1!",
        "ftp://files.example.org/a1B2",
        "www.Example.com/a1B2",
        "/Users/me/Projects2/Cargo.toml",
        "~/Library/toolcrab2/config.toml",
        "./target/debug/gpui-pre-9ada2f862dd02f93",
        "../src/Main2.rs",
        "C:\\Users\\me\\Projects2",
        "alex.sample2024@example.com",
        "First.Last+tag@Mail.Example.org",
    ]);
}

#[test]
fn words_identifiers_and_file_names_are_no() {
    assert_no(&[
        "hello",
        "Strawberry",
        "Antidisestablishment",
        "myVariableName",
        "getElementById",
        "XMLHttpRequest",
        "snake_case_name",
        "__init__",
        "kebab-case-name",
        "com.apple.Notes",
        "README.md",
        "Cargo.toml",
        "photo_001.JPG",
        "report-2024-11-15.final.pdf",
        "x86_64-apple-darwin.tar.gz",
        "example.com",
        "api.GitHub.com",
        "JIRA-4521",
        "toolcrab-0.1.0",
        "gpui-pre-0.3.12",
        "Ubuntu-22.04",
        "node@18.17.1",
        "TLSv1.3",
        "Windows11",
    ]);
}

#[test]
fn identifiers_made_of_words_are_no_thanks_to_zxcvbn() {
    assert_no(&[
        "getUser2ById",
        "base64Encode",
        "MacBookPro2023",
        "iPhone15Pro",
        "handleClick1",
        "useEffect2",
        "user_id_2",
        "Hello-World2!",
        "x86_64-apple-darwin",
        "nginx:1.25-alpine",
        "my-post-2024-11-18",
        "H264-1080p",
    ]);
}

#[test]
fn human_and_weak_passwords_are_no() {
    // Known misses: zxcvbn finds them easy to guess, or they mix too few classes.
    assert_no(&[
        "Password1!",
        "P@ssw0rd",
        "Summer2024!",
        "hunter22",
        "correcthorse1A",
        "qwertyuiopasdfgh",
        "abcdefgh12345678",
        "Ghzrtnkw3",
        "aBcDeFgHiJkLmNoP", // random letters only: read as one word
        "abcdef-ghijkl-mnopqr",
    ]);
}

#[test]
fn unicode_text() {
    assert_no(&[
        "Привет",
        "日本語のテキスト",
        "Grüße-aus-Köln",
        "Ünïcödé_Straße",
        "Привет, мир! 👋",
        "日本語テキスト12",
    ]);
    // zxcvbn knows no CJK words, so this mix reads as random; the year in the other is seen.
    assert!(likely("密码Ab12!x9q"));
    assert_eq!(classify("Пароль2024!"), Verdict::No);
}

#[test]
fn accepted_false_positives() {
    // Dense code without spaces mixes every class and holds no dictionary word.
    for input in ["foo(bar1,baz2)", "my_func(x1)", "arm64-v8a"] {
        assert!(likely(input), "{input}");
    }
}

#[test]
fn the_class_rule_at_its_boundaries() {
    assert_eq!(classes("abcdefgh"), 1);
    assert_eq!(classes("abcDEF12"), 3);
    assert_eq!(classes("aB3!"), 4);
    assert_eq!(classes("Ж1!"), 3);
    // Two classes: only from 16 characters on.
    assert_eq!(
        classify("q9wmzr4t7xkp3vn"),
        Verdict::No,
        "15 chars, 2 classes"
    );
    assert!(likely("q9wmzr4t7xkp3vnb"), "16 chars, 2 classes");
}
