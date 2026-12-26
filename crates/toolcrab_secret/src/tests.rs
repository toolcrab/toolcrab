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
    assert_eq!(
        classify(&random(64)),
        Verdict::Likely(Reason::HighEntropy),
        "64 chars"
    );
    assert_eq!(
        classify(&random(65)),
        Verdict::Likely(Reason::RandomMix),
        "65 chars: past zxcvbn, still a random mix"
    );
    assert_eq!(
        classify(&random(160)),
        Verdict::Likely(Reason::RandomMix),
        "160"
    );
    assert_eq!(classify(&random(161)), Verdict::No, "161 chars");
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
    assert_token(&token(&["github", "_pat_"], 20), TokenKind::GitHub);
    assert_ne!(
        classify(&token(&["github", "_pat_"], 19)),
        Verdict::Likely(Reason::KnownToken(TokenKind::GitHub))
    );
    let with_symbol = format!("{}!", token(&["gh", "p_"], 36));
    assert_ne!(
        classify(&with_symbol),
        Verdict::Likely(Reason::KnownToken(TokenKind::GitHub))
    );
}

#[test]
fn sk_api_keys_need_a_tail_of_20() {
    assert_token(&token(&["sk", "-"], 48), TokenKind::ApiKey);
    assert_token(&token(&["sk", "-"], 20), TokenKind::ApiKey);
    assert_token(&format!("sk-proj-{}", tail(40)), TokenKind::ApiKey);
    assert_token(&format!("sk-ant-api03-{}", tail(60)), TokenKind::ApiKey);
    assert_no(&["sk-", "sk-learn"]);
    // Any 20 word characters count, so a long kebab name is a known false positive.
    assert_token("sk-this-is-a-long-kebab-name", TokenKind::ApiKey);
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
    assert_token("xoxb-abcdefghijklmnop", TokenKind::Slack);
    assert_ne!(
        classify("xoxb-abcdefghi"),
        Verdict::Likely(Reason::KnownToken(TokenKind::Slack)),
        "9 after the prefix"
    );
}

#[test]
fn stripe_keys_live_and_test() {
    for prefix in [
        ["sk", "_live_"],
        ["rk", "_live_"],
        ["sk", "_test_"],
        ["rk", "_test_"],
        ["wh", "sec_"],
    ] {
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

// The cases of the filter that used to drop such copies before they were stored; each one it
// caught is now Likely.

fn assert_likely(inputs: &[&str]) {
    for input in inputs {
        assert!(likely(input), "must be Likely: {input:?}");
    }
}

fn assert_reason(input: &str, reason: Reason) {
    assert_eq!(classify(input), Verdict::Likely(reason), "{input:?}");
}

#[test]
fn old_filter_ordinary_text_is_no() {
    assert_no(&[
        "",
        "   ",
        "\n\t",
        "a",
        "Hello, world!",
        "Привет, мир! 👋 Ça va?",
        "Meeting at 10:30 in room 4B, bring the Q3-report.",
        "fn main() { println!(\"hi\"); }",
        "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOC\n-----END PUBLIC KEY-----",
    ]);
}

#[test]
fn old_filter_private_keys() {
    for pem in [
        "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\n-----END PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n",
    ] {
        assert_reason(pem, Reason::PrivateKey);
    }
}

#[test]
fn old_filter_sk_tokens_alone_and_in_a_sentence() {
    assert_token(&token(&["sk", "-"], 32), TokenKind::ApiKey);
    assert_token(&format!("sk-proj-{}_xyz", tail(16)), TokenKind::ApiKey);
    assert_token("sk-abcdefghijklmnopqrst", TokenKind::ApiKey);
    assert_reason(
        "export KEY sk-abcdefghijklmnopqrst",
        Reason::EmbeddedToken(TokenKind::ApiKey),
    );
    assert_no(&[
        "we use sk-learn for that",
        "sk-",
        "sk-abcdefghijklmnopqrs",
        "the sk-tokens are rotated weekly",
    ]);
}

#[test]
fn old_filter_github_aws_slack_and_jwt() {
    assert_token(&token(&["gh", "p_"], 36), TokenKind::GitHub);
    assert_token(
        &format!("github_pat_11{}_{}", tail(9), tail(16)),
        TokenKind::GitHub,
    );
    assert_no(&["ghp_", "ghp_short", "github_pat_", "see github_pat_docs"]);
    let aws = format!("AK{}", "IAFAKEFAKEFAKE0000");
    assert_token(&aws, TokenKind::AwsAccessKey);
    assert_ne!(
        classify(&aws[..19]),
        Verdict::Likely(Reason::KnownToken(TokenKind::AwsAccessKey))
    );
    assert_no(&["AKIA"]);
    assert_token(
        &format!("xo{}", "xb-1234567890-abcdefghij"),
        TokenKind::Slack,
    );
    assert_no(&["xoxb-", "xoxb-123"]);
    assert_token(&format!("eyJhbGci.eyJzdWIi.{}", tail(40)), TokenKind::Jwt);
    assert_reason(
        "Authorization: Bearer eyJhbGci.eyJzdWIi.c2lnbmF0",
        Reason::EmbeddedToken(TokenKind::Jwt),
    );
    assert_no(&[
        "eyJhbGci",
        "eyJhbGci.eyJzdWIi",
        "eyJhbGci.eyJzdWIi.ab",
        "eyJ.a.b",
        "abc.def.ghi",
    ]);
    assert_ne!(
        classify("eyJhbGci..c2lnbmF0"),
        Verdict::Likely(Reason::KnownToken(TokenKind::Jwt)),
        "an empty part"
    );
}

#[test]
fn old_filter_credential_assignments() {
    for input in [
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
    ] {
        assert_reason(input, Reason::CredentialAssignment);
    }
    assert_no(&[
        "I forgot my password again",
        "Reset your password: click the link below",
        "password:",
        "password =",
        "password=\"\"",
        "Tokens: see the docs for details",
        "passwordless login is enabled",
        "the token is valid for 1 hour",
        "mytoken=abc",
    ]);
}

#[test]
fn old_filter_credential_flags() {
    for input in [
        "mysql -u root --password hunter2",
        "cli login --TOKEN abc123",
        "deploy --api-key xyz --verbose",
    ] {
        assert_reason(input, Reason::CredentialFlag);
    }
    assert_reason("tool --password=hunter2", Reason::CredentialAssignment);
    assert_no(&["mysql -u root --password", "--token", "the password flag"]);
}

#[test]
fn old_filter_random_mix_from_20_to_160_chars() {
    let word = |length: usize| format!("a1!{}", "x".repeat(length - 3));
    assert_eq!(classify(&word(19)), Verdict::No, "19 chars");
    for length in [20, 90, 160] {
        assert_reason(&word(length), Reason::RandomMix);
    }
    assert_eq!(classify(&word(161)), Verdict::No, "161 chars");
    let twenty = format!("ж1!{}", "ж".repeat(17));
    assert_eq!(twenty.chars().count(), 20);
    assert_reason(&twenty, Reason::RandomMix);
    assert_eq!(classify(&format!("ж1!{}", "ж".repeat(16))), Verdict::No);
    assert_likely(&["Xk9#mP2$vL5@nQ8&wR3!", "  Xk9#mP2$vL5@nQ8&wR3!  "]);
    assert_no(&[
        "abcdefghijklmnopqrstuvwxy",
        "1234567890123456789012345",
        "!@#$%^&*()!@#$%^&*()!@#$%",
        "abcdefghij1234567890abcde",
        "abcdefghij!@#$%^&*()abcde",
        "da39a3ee5e6b4b0d3255bfef95601890afd80709",
        "report-2024-11-15.final.pdf",
    ]);
}

#[test]
fn a_retina_mark_before_an_extension_is_no_symbol() {
    for text in [
        "assets/v3/images/header-logo@2x.png",
        "assets/v3/images/header-logo@3x.png",
        "assets/v3/images/header-logo@1.5x.png",
        "assets/v3/images/header-logo@10x.png",
        "assets/v3/images/header-logo@2x.PNG",
        "assets/v3/images/header-logo@2x.webp",
        "header_logo-v3-large@2x.svg",
        "see assets/v3/images/header-logo@2x.png.",
        "(assets/v3/images/header-logo@2x.png), then",
        "cp \"assets/v3/images/header-logo@2x.png\" out",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        // Another symbol.
        "assets/v3/images/header#logo@2x.png",
        "assets/v3@4/images/header-logo@2x.png",
        "assets/v3/images/header-logo@2x.png?v=3",
        // No scale.
        "assets/v3/images/header-logo@x.png",
        "assets/v3/images/header-logo@.2x.png",
        "assets/v3/images/header-logo@a2x.png",
        "assets/v3/images/header-logo@2ax.png",
        "assets/v3/images/header-logo@2.png",
        // No extension of 3 to 5 characters.
        "assets/v3/images/header-logo@2x",
        "assets/v3/images/header-logo@2x.",
        "assets/v3/images/header-logo@2x.pn",
        "assets/v3/images/header-logo@2x.pngpng",
        "assets/v3/images/header-logo@2x.p-g",
        "user:pa55@word.x/Yabcdef",
        "see xK9@mP2qL8vN4wR7tY1z now",
    ] {
        assert_steady(text, Verdict::Likely(Reason::RandomMix));
    }
    assert_steady("xK9@mP2qL8vN4wR7tY1z", Verdict::Likely(Reason::HighEntropy));
}

#[test]
fn old_filter_exempt_shapes_stay_no() {
    assert_no(&[
        "https://example.com/callback?code=Xk9mP2vL5nQ8wR3&state=a1!b2",
        "http://localhost:8080/api/v1/items?id=42&sort=desc",
        "550e8400-e29b-41d4-a716-446655440000",
        "550E8400-E29B-41D4-A716-446655440000",
        "/Users/me/projects/rust2/toolcrab/Cargo.toml",
        "~/Library/Application Support/toolcrab2/config.toml",
        "./target/debug/build/gpui-pre-9ada2f862dd02f93",
        "alex.sample2024@example.com",
    ]);
    assert_likely(&["550e8400-e29b-41d4-a716-44665544#000"]);
}

#[test]
fn a_sentence_with_a_token_is_likely_and_an_ordinary_one_is_not() {
    let github = token(&["gh", "p_"], 36);
    assert_reason(
        &format!("Here is the key: {github} thanks"),
        Reason::EmbeddedToken(TokenKind::GitHub),
    );
    let aws = format!("AK{}", "IAFAKEFAKEFAKE0000");
    assert_reason(
        &format!("line one\nline two\n{aws}\nline four"),
        Reason::EmbeddedToken(TokenKind::AwsAccessKey),
    );
    assert_reason(
        &format!("see (\"{github}\")"),
        Reason::EmbeddedToken(TokenKind::GitHub),
    );
    assert_no(&[
        "Here is the key to the office, thanks",
        "Please review the pull request by Friday.",
    ]);
}

#[test]
fn old_filter_accepted_false_positives_and_misses() {
    assert_likely(&[
        "foo(bar1,baz2)+qux3*quux4",
        "use the --password flag",
        "-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIE3x9Q\n-----END CERTIFICATE-----",
    ]);
    // A Windows path is a path now, also inside text: the old filter caught it.
    assert_no(&["C:\\Users\\me\\Projects2\\toolcrab"]);
    // A random key without symbols was missed; zxcvbn finds it now.
    assert_reason("aB3dE5gH7jK9mN1pQ3sT5vW7yZ9", Reason::HighEntropy);
    assert_no(&["summer2024", "please use hunter2 as the password"]);
}

#[test]
fn a_password_in_a_link_is_a_credential_assignment() {
    for input in [
        "postgres://app:S3cr3t-P4ss@db.internal:5432/prod",
        "mysql://root:hunter2@127.0.0.1:3306/app",
        "mongodb+srv://admin:Xy7pq2@cluster0.example.mongodb.net/test?retryWrites=true",
        "redis://:hunter2@cache:6379/0",
        "amqp://guest:pw@mq.example.com/vhost",
        "smtp://mailer:p@mail.example.com:587",
        "ftp://u:p@files.example.org",
        "https://bob:x@example.com/",
        "postgres://app:p%40ss@db/prod",
        "https://me@mail.com:pw@example.com/",
        "http://user:pw@[::1]:8080/",
        "jdbc:postgresql://app:hunter2@db/prod",
        "DATABASE_URL=postgres://u:p4ssW0rd@h/db",
        "\"url\": \"postgres://u:p4ssW0rd@h/db\",",
        "Connect with mongodb+srv://admin:Xy7pq2@cluster0.example.net/test then seed it.",
        "host: db\nurl: mysql://root:hunter2@db/app\nport: 3306",
        "https://example.com/login?password=hunter2 is what the form sent",
        "curl https://api.example.com/v1?access_token=abc123 -o out.json",
        "open https://example.com/cb#access_token=abc123&state=x now",
        "see https://example.com/?X-Api-Key=abc123 here",
    ] {
        assert_reason(input, Reason::CredentialAssignment);
    }
}

#[test]
fn a_known_token_in_a_link_is_an_embedded_token() {
    let github = token(&["gh", "p_"], 36);
    let sk = token(&["sk", "-"], 40);
    for input in [
        format!("https://{github}@github.com/org/repo.git"),
        format!("https://oauth2:{github}@gitlab.example.com/org/repo.git"),
        format!("[remote \"origin\"]\n\turl = https://{github}@github.com/org/repo.git"),
        format!("git clone https://{github}@github.com/org/repo.git && cd repo"),
        format!("https://hooks.example.com/notify/{github}"),
        format!("curl https://api.example.com/v1?token={github} -o out.json"),
        format!("https://api.example.com/v1?q=1&key={github}#top"),
    ] {
        assert_reason(&input, Reason::EmbeddedToken(TokenKind::GitHub));
    }
    assert_reason(
        &format!("call https://api.example.com/v1?k={sk} later"),
        Reason::EmbeddedToken(TokenKind::ApiKey),
    );
    // As the last word of its line a credential key wins first, as for any `key: value` line.
    assert_reason(
        &format!("https://api.example.com/v1?token={github}"),
        Reason::CredentialAssignment,
    );
    assert_reason(
        &format!("https://x-access-token:{github}@github.com/org/repo.git"),
        Reason::CredentialAssignment,
    );
}

#[test]
fn a_random_userinfo_is_high_entropy_and_a_plain_one_is_not() {
    assert_reason("https://Xk9mP2vL5qR7@example.com/", Reason::HighEntropy);
    assert_no(&[
        "https://git@github.com/org/repo.git",
        "ssh://git@host.example.com/repo.git",
        "https://user@example.com/",
        "https://john.doe2024@example.com/",
        "https://@example.com/",
    ]);
}

#[test]
fn plain_links_stay_no() {
    assert_no(&[
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s",
        "https://youtu.be/dQw4w9WgXcQ",
        "https://example.com/items/550e8400-e29b-41d4-a716-446655440000",
        "https://github.com/org/repo/commit/da39a3ee5e6b4b0d3255bfef95601890afd80709",
        "https://bucket.s3.amazonaws.com/uploads/2024/a1B2c3D4e5F6g7H8i9J0.png",
        "https://shop.example.com/p?id=Xk9mP2vL5q&utm_source=news&utm_campaign=q4_2024",
        "https://example.com/?fbclid=IwAR2xYz9KpQ7mN3vL5wR8tB1cD4eF6gH",
        "https://example.com/a?token_type=bearer&expires_in=3600",
        "mailto:user@example.com",
        "user@example.com",
        "http://localhost:3000/a@b",
        "http://[::1]:8080/",
        "http://[fe80::1]:8080/a?b=c",
        "https://medium.com/@name/post-1a2b3c",
        "https://x.com/?q=a@b",
        "https://x.com?q=a@b",
        "read https://medium.com/@name/post and https://youtu.be/dQw4w9WgXcQ today",
        "://user:pw@host",
        "1http://user:pw@host",
    ]);
}

#[test]
fn an_empty_or_placeholder_password_in_a_link_is_no() {
    assert_no(&[
        "postgres://user:@host/db",
        "postgres://user:<password>@host:5432/db",
        "mysql://root:${DB_PASS}@db/app",
        "redis://:$REDIS_PASSWORD@cache:6379",
        "amqp://guest:****@mq/",
        "smtp://me:xxx@mail.example.com",
        "ftp://u:%s@h/",
        "mongodb://admin:%MONGO_PW%@db/",
        "https://example.com/login?password=",
        "https://example.com/login?token={{token}}&page=1 is the template",
        "see https://example.com/login?password=<password>&next=/ in the docs",
        "https://example.com/login?password=<password>",
    ]);
    // Placeholder shapes at their edges are values.
    assert_reason("postgres://u:xx@h/db", Reason::CredentialAssignment);
    assert_reason("postgres://u:<>@h/db", Reason::CredentialAssignment);
    assert_reason("postgres://u:$lower@h/db", Reason::CredentialAssignment);
    assert_reason("postgres://u:changeme@h/db", Reason::CredentialAssignment);
}

#[test]
fn a_placeholder_value_after_a_credential_key_is_no() {
    assert_no(&[
        "password=<password>",
        "DB_PASSWORD=${DB_PASSWORD}",
        "token: $GITHUB_TOKEN",
        "password=****",
        "api_key=xxxx",
        "password=%s",
        "password=%DB_PASS%",
        "\"token\": \"{{token}}\",",
    ]);
    for input in [
        "password=xx",
        "password=<>",
        "password=$lower",
        "password=*a",
    ] {
        assert_reason(input, Reason::CredentialAssignment);
    }
}

#[test]
fn credential_keys_end_the_query_key() {
    for key in [
        "token",
        "access_token",
        "X-Api-Key",
        "apikey",
        "client_secret",
        "pwd",
    ] {
        assert!(is_credential_name(key), "{key}");
    }
    for key in ["mytoken", "token_type", "id", "", "keys"] {
        assert!(!is_credential_name(key), "{key}");
    }
}

#[test]
fn link_accepted_false_positives_and_misses() {
    // A long kebab name after `sk-` reads as a key, in a link as anywhere else.
    assert_reason(
        "https://pypi.org/project/sk-this-is-a-long-kebab-name/",
        Reason::EmbeddedToken(TokenKind::ApiKey),
    );
    // Missed: a webhook path is no known token shape, and an unencoded `/` or `#` in a password
    // ends the userinfo before the `@`.
    assert_no(&[
        "https://hooks.example.com/services/T0FAKE000/B0FAKE000/FakeFakeFakeFakeFake1234",
        "postgres://app:pa/ss@db/prod",
        "postgres://app:pa#ss@db/prod",
    ]);
}

#[test]
fn a_default_inside_a_variable_is_a_secret() {
    for input in [
        "password: ${DB_PASS:Xk9#mP2q}",
        "PG_PASSWORD=${PG_PW:-hunter}",
        "PG_PASSWORD=${PG_PW-hunter}",
        "token=${TOKEN:=abc123}",
        "token=${TOKEN:?abc123}",
        "token=${TOKEN:+abc123}",
        "postgres://u:${DB_PASS:Xk9mP2q}@h/db",
        "postgres://u:${PG_PW:-hunter}@h/db",
        "postgres://u:${PG_PW-hunter}@h/db",
        "postgres://u:${PW:=hunter}@h/db",
        "postgres://u:${PW:+hunter}@h/db",
        "see https://example.com/?password=${PW:-hunter}&next=1 in the docs",
        "see https://example.com/?token=${PW:?hunter}&next=1 in the docs",
    ] {
        assert_likely(&[input]);
    }
}

#[test]
fn markup_or_data_in_brackets_is_a_secret() {
    for input in [
        "Password: <b>Xk9#mP2q</b>",
        "secret={\"k\":\"v\"}",
        "password=<a<b>",
        "password=<b>x</b>",
        "password=<p@ss>",
        "password={p@ss}",
        "password={{p@ss}}",
        "password={{}}",
        "password={}",
        "password=${}",
        "postgres://u:<p@ss>@h/db",
        "postgres://u:{p@ss}@h/db",
        "postgres://u:<a<b>@h/db",
        "see https://example.com/?password={\"k\":\"v\"}&next=1 in the docs",
        "see https://example.com/?password=<b>Xk9mP2q</b>&next=1 in the docs",
        "see https://example.com/?password={}&next=1 in the docs",
    ] {
        assert_reason(input, Reason::CredentialAssignment);
    }
}

#[test]
fn a_plain_name_in_brackets_stays_a_placeholder() {
    assert_no(&[
        "password=<password>",
        "token=<your-token>",
        "\"api_key\": \"<API KEY>\"",
        "password=${DB_PASS}",
        "password=${db.pass}",
        "datasource.password: ${spring.datasource.password}",
        "token={{token}}",
        "token={{ token }}",
        "password={password}",
        "token=$TOKEN",
        "password=%DB_PASS%",
        "password=%s",
        "password=****",
        "password=xxx",
        "postgres://u:<password>@h/db",
        "postgres://u:<your-token>@h/db",
        "postgres://u:${DB_PASS}@h/db",
        "postgres://u:${db.pass}@h/db",
        "postgres://u:{password}@h/db",
        "postgres://u:{{token}}@h/db",
        "postgres://u:$TOKEN@h/db",
        "postgres://u:%s@h/db",
        "postgres://u:****@h/db",
        "postgres://u:xxx@h/db",
        "see https://example.com/?token={{token}}&next=1 in the docs",
        "see https://example.com/?password=${db.pass}&next=1 in the docs",
    ]);
}

#[test]
fn a_placeholder_inside_a_one_line_mapping_stays_a_placeholder() {
    assert_no(&[
        r#"{"api_key": "${API_KEY}"}"#,
        r#"{"token": "{{token}}"}"#,
        "env: {DB_PASSWORD: ${DB_PASSWORD}}",
        "[password: ${DB_PASS}]",
        "password: ${{secrets.DB_PASSWORD}}",
        "token: ${{github.token}}",
        // Only stray closers, or one more than the value opens.
        "password=}",
        "password=\"}",
        "password={{a}}}",
        "password={name}",
    ]);
    for input in [
        r#"{"api_key": "sk-live-9f8a7b6c5d4e3f2a1b0c"}"#,
        r#"{"password": "hunter2secret"}"#,
        "password=${VAR:default}",
        "password=<b>x</b>",
        // A colon inside `${…}` is a default or a scheme, so it is no plain name; accepted.
        "password=${env:DB_PASSWORD}",
        "password={}",
        "password=${}}",
        "password=abc}",
    ] {
        assert_reason(input, Reason::CredentialAssignment);
    }
}

#[test]
fn a_placeholder_is_no_password_wherever_it_ends() {
    for placeholder in [
        "${TOKEN}",
        "{token}",
        "<token>",
        "<password>",
        "$TOKEN",
        "%TOKEN%",
        "{{ token }}",
        "{{token}}",
        "****",
    ] {
        for (before, after) in [
            ("https://example.com/?token=", ""),
            ("https://example.com/?token=", "&page=1"),
            ("https://example.com/?token=", "#top"),
            ("https://example.com/?token=", ";page=1"),
            ("see https://example.com/?token=", " in the docs"),
            ("see https://example.com/?token=", "."),
            ("see https://example.com/?token=", ", then go on"),
            ("(see https://example.com/?token=", ")"),
            ("(https://example.com/?token=", "). Then go on"),
            ("<https://example.com/?token=", "> is the link"),
            ("{\"url\":\"https://example.com/?token=", "\"}"),
            ("token=", ""),
            ("token=", "."),
            ("set token=", "."),
            ("(set token=", ")"),
            ("(set token=", ")."),
            ("set `token=", "`."),
            ("set token=", ". Then go on"),
            ("the token: ", "."),
        ] {
            assert_steady(&format!("{before}{placeholder}{after}"), Verdict::No);
        }
    }
    for text in [
        // Nothing but punctuation in a link.
        "see (https://example.com/?token=) now",
        "see https://example.com/?token={} now",
        "see https://example.com/?token=... now",
        "https://example.com/?token=&page=1",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_value_that_only_resembles_a_placeholder_is_a_password() {
    for value in [
        // Never closed.
        "${abc123XYZ",
        "<abc",
        "%ABC",
        // The marks stand inside.
        "hun$ter2",
        "hun{ter2}",
        "hun<ter>",
        "100%sure",
        // More than a name.
        "$hunter2",
        "$HUNTER!",
        "${PW:-hunter}",
        "<b>x</b>",
        "<p@ss>",
    ] {
        for (before, after) in [
            ("https://example.com/?token=", ""),
            ("see https://example.com/?token=", " in the docs"),
            ("(see https://example.com/?token=", ")."),
            ("set token=", ""),
            ("(set token=", ")."),
        ] {
            assert_steady(
                &format!("{before}{value}{after}"),
                Verdict::Likely(Reason::CredentialAssignment),
            );
        }
    }
    for text in ["password=...", "password=)))", "password={}"] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_variable_ends_where_its_name_ends() {
    for text in [
        "password=$ABC",
        // The end of a sentence or of a bracket.
        "password=$ABC.",
        "password: $SUMMER)",
        "jdbc:sqlserver://h:1433;user=sa;password=$ABC",
        "jdbc:sqlserver://h:1433;user=sa;password=$ABC;encrypt=no",
        "jdbc:sqlserver://h:1433;user=sa;password=",
        // In a query `#` starts the fragment.
        "https://example.com/?token=$ABC#9x",
        "https://example.com/?token=#abc9",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        "password=$ABC#9x",
        "password=$ABC.x",
        "password=$ABC!",
        // Only `;` ends a value of a connection string.
        "jdbc:sqlserver://h:1433;user=sa;password=$ABC#9x",
        "jdbc:sqlserver://h:1433;user=sa;password=$ABC&9x",
        "jdbc:sqlserver://h:1433;user=sa;password=#abc9",
        "jdbc:sqlserver://h:1433;user=sa;password=#abc9;encrypt=no",
        "jdbc:sqlserver://h:1433;password_2=#abc9",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn only_the_brackets_a_value_opens_stay_at_its_end() {
    for (text, kept) in [
        ("{a}", "{a}"),
        ("{a}}", "{a}"),
        ("{{a}", "{{a}"),
        ("{{a}}).", "{{a}}"),
        ("<a>>", "<a>"),
        ("{<a>}>}", "{<a>}"),
        ("{<a}>", "{<a}>"),
        // Another mark ends the run, and a bracket closed inside is used up.
        ("{a)}", "{a"),
        ("{a}b}", "{a}b"),
        ("<a>b>", "<a>b"),
        // Only the value after the last `=` opens brackets.
        ("{x=a}", "{x=a"),
        ("x={a}}", "x={a}"),
        ("[a]", "[a"),
        ("}}", ""),
        ("", ""),
    ] {
        assert_eq!(without_closers(text), kept, "{text}");
    }
}

#[test]
fn only_the_brackets_a_value_does_not_open_are_dropped() {
    for (text, kept) in [
        ("{a}", "{a}"),
        ("{a}}", "{a}"),
        ("{a}}}", "{a}"),
        ("[a]]", "[a]"),
        ("a}]}", "a"),
        ("{a}]}", "{a}"),
        ("a\"}'\"]", "a"),
        // Quotes go only together with a bracket.
        ("a\"", "a\""),
        ("{a}\"", "{a}\""),
        ("a}b", "a}b"),
        ("a}b}", "a}b"),
        ("{a}b}", "{a}b"),
        ("a>}", "a>"),
        ("}}", ""),
        ("", ""),
    ] {
        assert_eq!(drop_unopened_closers(text), kept, "{text}");
    }
}

/// The verdict on a long text, found in linear time. In a debug build linear work takes
/// under a twentieth of the limit and quadratic work several times the limit, so a busy machine
/// changes neither side.
fn assert_linear(text: &str, verdict: Verdict) {
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
    let start = std::time::Instant::now();
    assert_eq!(classify(text), verdict);
    let taken = start.elapsed();
    let shown: String = text.chars().take(30).collect();
    assert!(taken < LIMIT, "{shown}… took {taken:?}");
}

#[test]
fn many_closing_brackets_take_linear_time() {
    const COUNT: usize = 100_000;
    let (open, close) = ("{".repeat(COUNT), "}".repeat(COUNT));
    assert_linear(&format!("{open}a{close}"), Verdict::No);
    assert_linear(&format!("https://h/{open}a{close}"), Verdict::No);
    assert_linear(&format!("password={close}"), Verdict::No);
    let password = Verdict::Likely(Reason::CredentialAssignment);
    assert_linear(&format!("password={open}a{close}"), password);
}

#[test]
fn a_bare_variable_needs_a_letter() {
    for input in [
        "password=$_",
        "password=$__1",
        "password=%_1%",
        "password=$",
    ] {
        assert_reason(input, Reason::CredentialAssignment);
    }
    assert_no(&["password=$_TOKEN", "password=$DB_PASS2"]);
}

// Each exempt shape against random text that comes close to it: a password must not pass for an
// address, a path, a colour or a file name.

#[test]
fn a_password_around_an_at_sign_is_no_mail_address() {
    assert_no(&["Xk9mP2vL5q@example.com", "Xk9.mP2_vL5q@Mail.example.org"]);
    assert_entropy(&[
        "Xk9#mP2vL5qR7tZ4wN8bQcH3xG6@x.org", // `#` is no part of a mail name
        "Xk9mP2vL5q@Qn8",                    // no domain after the `@`
        "Xk9mP2vL5q@Qn8.wR3",
    ]);
}

#[test]
fn a_password_with_a_backslash_or_a_colon_is_no_windows_path() {
    assert_no(&["C:\\9mP2$vL5q", "k:\\9mP2$vL5q"]);
    assert_entropy(&["Xk\\9mP2$vL5q", "k:9mP2$vL5q", "9:\\mP2$vL5q"]);
}

#[test]
fn long_numbers_are_no_but_digits_with_password_symbols_are_likely() {
    assert_no(&[
        "4971-8317-2946-5520",
        "+4971-8317-2946-5520",
        "(4971)8317-2946-5520",
        "4971/8317/2946/5520",
        "4971,8317,2946,5520",
        "v8317.2946.5520.7163",
        "V8317.2946.5520.7163",
    ]);
    assert_entropy(&[
        "8317!2946$5520&71",
        "4971-8317-2946-55!0",
        "$8317-2946-5520-71",
    ]);
}

#[test]
fn hex_with_colons_is_no_but_a_password_with_colons_is_likely() {
    assert_no(&["9fB3:e7C1:42Ad::8E", "2A07:9fB3::e7C1"]);
    assert_entropy(&[
        "Xk9:mP2:vL5q",   // two colons, not hex
        "9fB3:e7C142Ad6", // hex, one colon
    ]);
}

#[test]
fn a_colour_has_3_4_6_or_8_hex_digits() {
    assert_no(&["#7Ec94bA2", "#9fB3e7C1", "#7Ec94b", "#7Ec9", "#7Ec"]);
    assert_entropy(&[
        "#7Ec94b2",   // 7 digits
        "#7Ec94bA2f", // 9 digits
        "#aB9k2Qx7",  // 8 characters, not hex
    ]);
}

#[test]
fn a_password_with_a_dot_is_no_file_name() {
    assert_no(&[
        "Xk9mP2vL5q.mp4",
        "Xk9mP2vL5q.MP4",
        "Xk9_mP2-vL5q.mp4",
        "Xk9mP2vL5qR7.h2k9w",
    ]);
    assert_entropy(&[
        "Xk9mP2vL5q.Mp4",      // both cases in the extension
        "Xk9mP2vL5q.7z",       // the extension starts with a digit
        "Xk9mP2vL5qR7.h2k9w4", // 6 characters after the dot
        "Xk9mP2v.L5qRt8Zw",
        "Xk9#mP2vL5q.mp4", // `#` in the stem
        "Xk9#mP2v.L5q",
        ".Xk9mP2vL5q",
    ]);
}

#[test]
fn a_password_with_a_dot_is_no_domain() {
    assert_no(&[
        "Xk9mP2vL5qR7tZ4wN8bQcH3xG6.online",
        "Xk9mP2vL5qR7tZ4wN8bQcH3xG6.ONLINE",
        "Xk9mP2vL5q-R7tZ4wN8bQcH3xG6.online",
    ]);
    assert_entropy(&[
        "Xk9mP2vL5qR7tZ4wN8bQcH3xG6.onLine", // both cases in the top label
        "Xk9#mP2vL5qR7tZ4wN8bQcH3xG6.online",
        "-Xk9mP2vL5qR7tZ4wN8bQcH3xG6.online",
        "Xk9mP2vL5qR7tZ4wN8bQcH3xG6-.online",
        "Xk9mP2vL5q..R7tZ4wN8bQcH3xG6.online",
        "Xk9mP2.vL5q",
    ]);
}

// One text, one verdict. A copy that is judged twice must not be hidden once and shown once.

/// Ordinary names of 10 to 64 characters, on both sides of `PIECE_CHARS` and of the 20 or so
/// characters where zxcvbn's guess count saturates.
const ORDINARY_NAMES: &[&str] = &[
    // Branches.
    "feat/cart-2",
    "fix/cart-page-v2",
    "bugfix/cart-drawer-v2",
    "fix/ui-v2-nav-tab-3",
    "chore/upgrade-node-20-lts",
    "fix/issue-204-null-pointer",
    "feature/JIRA-4521-fix-login",
    "hotfix/2024-11-release-notes",
    "feature/checkout-page-2024-redesign",
    "dependabot/npm_and_yarn/lodash-4.17.21",
    "feature/PROJ-1234_add-new-payment-method",
    // Releases and builds.
    "v1.2.3-x86_64",
    "release/2.14.0-rc.1",
    "win32-x64-msvc-14.38",
    "app-v1.2.3-rc.1-arm64",
    "python-3.11.4-macos11",
    "node-v18.17.1-linux-x64",
    "gpui-pre-0.3.12-beta.4-macos",
    "ubuntu-22.04.3-desktop-amd64",
    "toolcrab_1.4.2_windows_x64_setup",
    "toolcrab-0.2.0-beta.3-x86_64-linux-gnu",
    "release-2024-11-15-build-77-macos-arm64",
    // Paths with a version.
    "src/v2/db2.rs",
    "src/ui/v2/api/db2.rs",
    "packages/ui-v2/src/button.tsx",
    "docs/2024/release-notes-v1.4.md",
    "src/components/Header2/index.tsx",
    "templates/product.alternate-2.json",
    "crates/toolcrab_secret/src/lib2.rs",
    "node_modules/react-dom/18.2.0/index.js",
    // Images with a size.
    "logo-512x512@2x-v3",
    "thumb-300x300-q80",
    "hero-banner-1920x1080",
    "product-image-800x600-white",
    "user_profile_picture_512x512",
    "summer-sale-banner-1200x628-final",
    "assets/v3/images/header-logo-2x.png",
    "my-shop-theme-v2-homepage-banner-1920x1080",
    "my-shop-theme-v2-homepage-banner-for-black-friday-2024-1920x1080",
    // Identifiers with a year or a number.
    "report_2024",
    "utf8_to_utf16_v2",
    "sha256_checksum_2024",
    "backup_2024_11_15_database",
    "total_sales_2024_by_region",
    "my_variable_name_2024_final",
    "annual_report_2023_final_v2",
    "section-header-2024-black-friday",
    "getUserProfileById2FromCache",
    "myVariableName2024FinalVersion",
];

/// Random texts of 12 to 64 characters.
const RANDOM_TEXTS: &[&str] = &[
    "q9WmZr4T7xKp",
    "Ty1LlnkmkQRfT",
    "8fRWq1NkRu9teIPxQ5c",
    "BORiNmFt!KI=Jzl@tsP",
    "EmQMYi7GqGWoIYpfOiqu",
    "*DYANZi8UPGx3RFVeh5O",
    "CCYWfcfuTAZyIFKHA2z1ostxsjv",
    "icH*b1ZYLI5WVObYc97ivDq^B5r",
    "l0dh0fdp7bJ9SFdl6vYtg3lhjXGW",
    "k%@%NG66W0tRky^txq4RKDrFmNEI",
    "DemnyNKZELvWDS3j3c7lk0mU0oaor",
    "N8EQHEL8+KdES?LCUD$YQjkT45T58",
    "KApcgkHb9X3XtOYI1eLQxm6TWRMnwj8hP1H4nHqN",
    "VuJ%5KuKsWcjE9aF$!!r&DSmoRwDzRw1DG8W=h7*",
    "xtmE1VYQVpPkI0W2a8r4RiJeGHHVNpV61CXO6uKmkaxM39XENciQkvPrB9mPhoB7",
    "Lz9DBI3t#?D%oJobqT0s^aTx0&LrHjAm3MsPmDZEu@oemJ13%8mKU3YXusMm8bsc",
    // One joiner inside.
    "KY6X5-43CO4cqeQlMs6z",
    "x4hKXLqhPwV_uWqRZPKT",
    "wQv9jQJp9i3jUoA-A73KgBqzdt4",
    "nyh8rimD22OukXOKbnUk_uPfRkg",
    "4JW95LoRo-Uw7GKCpOCWp6E39sRL",
    "6I4Zz6a_Quiim6Zz1knshtw8Equf",
    "vdADGBDT-1u38i9J5jWscyez01yBg",
    "pMbqr5lgRjeisbYm_FMf5Oo4VSUZ9",
    "2kOrBrxTh-djPxskDEQjZOh8xqcvkruX4D8kMEz9",
    "s1abSqeUDS1l_mP5SfoMYibkMXbCYfLSKKxQYLcm",
    "haUOWeKab2zuWx91hxk1AbgOpBadqvLX2YuUIjf7lBmX2mnryXs-3yQpzKCwVMyH",
    "F6ziw8qDY9QLlrkkzPMhGNPNS9_ve8QWICvP4jDhUOLyfPuf4FYNNBCjxfAtJs54",
    // Base64 and base64url of 15, 20, 30 and 48 random bytes.
    "Fus3EfYNn0tPC5i/YwGX",
    "Fus3EfYNn0tPC5i_YwGX",
    "npxI9GfZIsrEodqEfylJhSqLyyo=",
    "Z5QMCg71LLrZMSoRrbuENcaagO9ONWxCLjtpUTpa",
    "rzGVkMeZ6ZvdF/i7UDCJ8H8KZjQGTzIpJOBT5CbyzQqP7APKo8wyQUPPpRo0G1Sl",
    "rzGVkMeZ6ZvdF_i7UDCJ8H8KZjQGTzIpJOBT5CbyzQqP7APKo8wyQUPPpRo0G1Sl",
    // A random stem before a word.
    "Xk9mP2vL5qR7tZ4wN8bQ-.online",
];

/// `classify(text)` is `verdict` in 400 calls for every text; the texts are shared by threads.
fn assert_always(texts: &[&str], verdict: Verdict) {
    std::thread::scope(|scope| {
        for share in texts.chunks(texts.len().div_ceil(8)) {
            scope.spawn(move || {
                for text in share {
                    let same = (0..400).filter(|_| classify(text) == verdict).count();
                    assert_eq!(same, 400, "calls that say {verdict:?}: {text:?}");
                }
            });
        }
    });
}

#[test]
fn an_ordinary_name_is_no_in_every_call() {
    assert_always(ORDINARY_NAMES, Verdict::No);
}

#[test]
fn a_random_text_is_likely_in_every_call() {
    assert_always(RANDOM_TEXTS, Verdict::Likely(Reason::HighEntropy));
}

#[test]
fn a_text_of_13_characters_is_cut_at_its_joiners() {
    // Whole, a short name with three technical parts is an accepted false positive.
    assert_entropy(&["src/v2/db.rs"]);
    assert_no(&["src/v2/db2.rs"]);
}

#[test]
fn a_cut_text_needs_10_random_characters() {
    // The random part has 9 characters in the first text and 10 in the second.
    assert_no(&["v2-1.0-Xk9mP2vL5"]);
    assert_entropy(&["v2-1.0-Xk9mP2vL5q"]);
}

#[test]
fn a_random_password_of_12_to_17_characters_may_have_joiners() {
    assert_entropy(&[
        // 0, 1, 2 and 3 joiners in 12, 13, 16 and 17 characters.
        "q9WmZr4T7#Kp",
        "q9WmZ-r4T7#K",
        "q9W-mZr4_T7#",
        "q9W-mZ_r4.T#",
        "q9WmZr4T7#KpL",
        "q9WmZ-r4T7#Kp",
        "q9W-mZr4_T7#K",
        "q9W-mZ_r4.T7#",
        "q9WmZr4T7#KpLv8N",
        "q9WmZ-r4T7#KpLv8",
        "q9W-mZr4_T7#KpLv",
        "q9W-mZ_r4.T7#KpL",
        "q9WmZr4T7#KpLv8Nd",
        "q9WmZ-r4T7#KpLv8N",
        "q9W-mZr4_T7#KpLv8",
        "q9W-mZ_r4.T7#KpLv",
        // Generated.
        "e;.-.xNEK3Fxr",
        "En!*_4Ln8l-nA",
        // No symbol but the joiners.
        "_yW/CFKZj-k_H",
        "Flz_Rp8-xOp_o",
        "PV_F-mxB_0Cl-RvJ",
    ]);
}

#[test]
fn a_name_with_joiners_and_a_capital_or_a_plus_inside_is_no() {
    assert_no(&[
        "OpenSSL_1_1_1w",
        "GitHub-CLI_2.40.1",
        "PostgreSQL-16.1",
        "iPhone_15-Pro_v2",
        "userId_2-db_v3",
        "feat/JIRA-12_v2-fix",
        "2024-01-15_v2-final",
        "UIKit/UIView.h",
        "iconBg-24@2x.png",
        "ash-0.38.0+1.3.281",
        "libstdc++.so.6",
        "UTC+11.30.png",
        // Small letters and digits between the joiners are no random characters.
        "RelNotes/1.7.6.1.adoc",
    ]);
}

#[test]
fn a_text_unlike_a_name_needs_more_than_three_quarters_random_characters() {
    // Beside `theme`: 15 of 20 characters, then 16 of 21.
    assert_no(&["q9W-mZrB_T7_Lk-theme"]);
    assert_entropy(&["q9W-mZrB_T7x_Lk-theme"]);
}

#[test]
fn few_random_passwords_with_two_joiners_are_missed() {
    // xorshift64 with a fixed seed.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) % limit
    };
    let passwords: Vec<String> = std::iter::repeat_with(|| {
        (0..13)
            .map(|_| char::from(b'!' + below(94) as u8))
            .collect::<String>()
    })
    .filter(|password| password.matches(is_joiner).count() == 2)
    .take(300)
    .collect();
    let missed = passwords.iter().filter(|password| !likely(password));
    // About 6% are missed: they hold a word, a date or a sequence.
    assert!(missed.count() <= 30);
}

#[test]
fn a_cut_text_needs_three_quarters_random_characters() {
    // 12 random characters beside words of 4 and of 5.
    assert_entropy(&["q9WmZr4T7xKp-shop"]);
    assert_no(&["q9WmZr4T7xKp-theme"]);
}

#[test]
fn parts_of_one_or_two_characters_do_not_count() {
    // 12 random characters stay enough beside many short parts; short parts alone never are.
    assert_entropy(&["v2-11-a-q9WmZr4T7xKp-x-7z"]);
    assert_no(&["k3-X9-p2-M7-w4-Q8", "k3_X9.p2/M7-w4_Q8.r5/T6"]);
    // Three characters count: these are five random parts.
    assert_entropy(&["k3X-9pM-7wQ-8rT-6vZ", "K3X-9PM-7WQ-8RT-6VZ"]);
}

#[test]
fn a_short_group_of_digits_is_no_date_but_a_long_one_is() {
    // Each group reads as day, month and year.
    assert_entropy(&["8317-2946-5520-a!", "11126-21126-31126-a!"]);
    assert_no(&["181126-191126-ab"]);
}

#[test]
fn a_random_uuid_is_no_but_one_wrong_group_makes_it_a_random_text() {
    assert_no(&[
        "3f9c7b2e-8d4a-4e6b-9a1c-b7d25e8f0c3a",
        "3F9C7B2E-8D4A-4E6B-9A1C-B7D25E8F0C3A",
        "see 3f9c7b2e-8d4a-4e6b-9a1c-b7d25e8f0c3a",
    ]);
    assert_entropy(&[
        "3f9c7b2e-8d4a-4e6b-9a1c-b7d25e8f0c3", // 11 digits in the last group
        "3f9c7b2e-8d4a-4e6b-9a1c-b7d25e8f0c3a-7d9e", // six groups
        "3f9c7b2e-8d4a-4e6b-9a1c-b7d25e8f0k3a", // `k` is not hex
    ]);
}

/// `classify(text)` is `verdict` in 100 calls.
fn assert_steady(text: &str, verdict: Verdict) {
    for _ in 0..100 {
        assert_eq!(classify(text), verdict, "{text:?}");
    }
}

/// Made-up tokens: one of every kind, and one of every prefix with a shape of its own.
fn one_token_of_each_kind() -> [(String, TokenKind); 13] {
    [
        (token(&["gh", "p_"], 36), TokenKind::GitHub),
        (token(&["sk", "-"], 40), TokenKind::ApiKey),
        (
            format!("AK{}", "IAFAKEFAKEFAKE0000"),
            TokenKind::AwsAccessKey,
        ),
        (
            format!("xo{}", "xb-1234567890-abcdefghij"),
            TokenKind::Slack,
        ),
        (token(&["sk", "_test_"], 24), TokenKind::Stripe),
        (format!("eyJhbGci.eyJzdWIi.{}", tail(40)), TokenKind::Jwt),
        (token(&["np", "m_"], 36), TokenKind::Npm),
        (token(&["AI", "za"], 35), TokenKind::GoogleApiKey),
        (token(&["rk", "_test_"], 24), TokenKind::Stripe),
        (token(&["wh", "sec_"], 32), TokenKind::Stripe),
        (
            format!("xa{}", "pp-1-A0FAKE0FAKE-1234567890-abcdefghij"),
            TokenKind::Slack,
        ),
        (token(&["gl", "pat-"], 20), TokenKind::GitLab),
        (
            format!("{}.01.fake0fake", token(&["gl", "pat-"], 40)),
            TokenKind::GitLab,
        ),
    ]
}

#[test]
fn a_token_is_found_with_punctuation_quotes_or_brackets_around_it() {
    for (token, kind) in one_token_of_each_kind() {
        for (before, after) in [
            ("", ""),
            ("", "."),
            ("", "..."),
            ("", "…"),
            ("", ","),
            ("", ";"),
            ("", ":"),
            ("", "!"),
            ("", "?"),
            ("", ")"),
            ("", "]"),
            ("", "\""),
            ("", "'"),
            ("(", ")."),
            ("[", "],"),
            ("{", "}"),
            ("<", ">."),
            ("\"", "\"."),
            ("\"", ".\""),
            ("'", "';"),
            ("`", "`."),
            ("(\"", "\")."),
            ("“", ".”"),
            ("‘", "’,"),
            ("«", "»."),
            ("„", "“."),
        ] {
            assert_steady(
                &format!("the value is {before}{token}{after}"),
                Verdict::Likely(Reason::EmbeddedToken(kind)),
            );
        }
        assert_steady(
            &format!("It is {token}. Please keep it safe."),
            Verdict::Likely(Reason::EmbeddedToken(kind)),
        );
        assert_steady(
            &format!("see https://example.com/cb?code={token}."),
            Verdict::Likely(Reason::EmbeddedToken(kind)),
        );
    }
}

#[test]
fn a_token_copied_with_the_dot_after_it_is_likely() {
    for (token, _) in one_token_of_each_kind() {
        assert_likely(&[&format!("{token}."), &format!("({token}).")]);
    }
}

#[test]
fn a_token_like_word_at_the_end_of_a_sentence_is_no() {
    let short_github = token(&["gh", "p_"], 29);
    let long_aws = format!("AK{}", "IAFAKEFAKEFAKE00001");
    for text in [
        "we use sk-1.2.3.",
        "sk-1.2.3.",
        "update to sk-1.2.3-beta.build.20.",
        "see sk-tokens.example.com.",
        "we use sk-learn.",
        "the prefix is ghp_.",
        "the prefix is \"sk-\".",
        "see eyJhbGci.eyJzdWIi.",
        "see eyJhbGci.eyJzdWIi.ab.",
        "see eyJhbGci.eyJzdWIi..",
        "cd ./sk-this-is-a-long-kebab-name",
        "cd .sk-this-is-a-long-kebab-name",
        &format!("the value is {short_github}."),
        &format!("the value is {long_aws}."),
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_tab_a_walrus_or_an_arrow_separates_a_key_from_its_value() {
    for text in [
        "password\t=\thunter2",
        "password\t:\thunter2",
        "password:\thunter2",
        "password \t = \t hunter2",
        "password\u{a0}= hunter2",
        "password := \"hunter2\"",
        "password := hunter2",
        "password:=hunter2",
        "PASSWORD\t:=\thunter2",
        "'password' => 'hunter2'",
        "'password' => 'hunter2',",
        "'password'=>'hunter2'",
        "\"api_key\"\t=>\t\"abc\"",
        ":password => 'hunter2'",
        "'password' => $lower",
        "\"password\": \"hunter2\"",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
    for text in [
        "password\thunter2",
        "password\t=\t",
        "password :=",
        "password := \"\"",
        "password := $DB_PASSWORD",
        "password := click the link",
        "'password' =>",
        "'password' => ''",
        "'password' => '<password>'",
        "'password' => $DB_PASSWORD",
        "token => token.trim()",
        "password => hunter2",
        "const id = tokens.map(token => token.id)",
        "'passwordless' => 'hunter2'",
        "mytoken\t:=\tabc",
        "password != hunter2",
        "password -> hunter2",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_credential_is_found_when_more_follows_it_on_the_line() {
    for text in [
        // `key=value` and `--flag=value` without spaces: whatever follows.
        "tool --password=hunter2 --verbose",
        "tool --token=abc123 --verbose",
        "tool --API-KEY=abc123 build",
        "tool --password='two words' --verbose",
        "docker run -e DB_PASSWORD=hunter2 -p 80:80 image",
        "psql password=hunter2 host=db",
        "password=hunter2 # local",
        "password=hunter2 and more words",
        "password=\"hunter2 host=db",
        "Server=db;Password=hunter2;Database=my shop",
        "GET /login?token=abc&page=1 HTTP/1.1",
        "curl www.example.com/?token=abc -o out.json",
        "url=\"https://example.com\" password=hunter2 host=db",
        "{\"url\":\"https://example.com\",\"password\":\"two words\"}",
        "password={\"k\":\"v\",\"n\":1} host=db",
        "password=${PW:-hunter} host=db",
        "password=none1 host=db",
        // A quoted value, with or without spaces.
        "password = \"two words\"",
        "password = 'two words';",
        "password: \"two words\"",
        "password := \"two words\"",
        "password = \"say \\\" twice\"",
        "password= \"two words\"",
        "password = \"hunter2\" # local",
        "password: \"hunter2\" //local",
        "{ password: \"hunter2\", host: \"db\" }",
        "{\"password\": \"hunter2\", \"host\": \"db\"}",
        "[{\"password\": \"hunter2\"}, {\"id\": 1}]",
        "{ \"password\": \"hunter2\" }",
        "curl -d '{\"password\": \"hunter2\"}' -o out.json",
        "'password' => 'hunter2', 'host' => 'db'",
        // A word with spaces before it: a comment or another pair must follow.
        "password = hunter2 # local",
        "password = hunter2 #local",
        "password = hunter2 // local",
        "password = hunter2, host = db",
        "password = hunter2; db.host = x",
        "password: hunter2 # local",
        "password: hunter2 #",
        "password: hunter2, // local",
        "password\t=\thunter2\t# local",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_line_that_only_looks_like_a_credential_with_more_after_it_is_no() {
    for text in [
        // Other keys.
        "tool --passwordless=1 --verbose",
        "tool --token-file=/etc/x --verbose",
        "export PATH=/usr/bin # no secret",
        "mytoken=abc host=db",
        // No value.
        "password= # local",
        "tool --password= --verbose --dry-run",
        "password= host=db user=bob",
        "password=\"\" host=db",
        "password=\" \" host=db",
        "password = '' # local",
        "Server=db;Password=;Database=my shop",
        "GET /login?token=&page=1 HTTP/1.1",
        "password=... and so on",
        // Placeholders, expressions and constants.
        "tool --password=<password> --verbose",
        "tool --password=\"$DB_PASS\" --verbose",
        "tool --token={{ token }} --verbose",
        "password=<your password> host=db",
        "set (password=<password>) in the file",
        "set TOKEN=$TOKEN. Then run it",
        "see https://example.com/?token={{token}}&next=1 in the docs",
        "export TOKEN=$(gh auth token)",
        "export TOKEN=`gh auth token`",
        "export TOKEN=\"$(gh auth token)\"",
        "token: \"${{ secrets.DEPLOY }}\"",
        "token: [\"a\", \"b\"]",
        "secret={ key: 1 }",
        "Password: <input type=\"text\" name=\"p\">",
        "Password: <input type=\"text",
        "def connect(host, password=None, port=1):",
        "f(token=true) # on",
        "\"token\": null, \"x\": 1",
        // Comparisons, functions and types.
        "if password == \"two words\"",
        "if (password==secret) return 1",
        "tokens.map(token=>call(token, 1))",
        "fn f(token: &str, name: &str) -> bool {",
        "token = \"Bearer\" + token",
        "password = \"hunter2\" == x",
        // Prose.
        "my password is hunter2 and I like it",
        "password = click the link",
        "password = = hunter2",
        "password = hunter2, a == b",
        "password = hunter2 = x",
        "password: see #123",
        "password: see //server/share",
        "Password: \"hunter2\" is weak",
        "Reset your password: add reset=1 to the link",
        "Password: yes, note: it expires",
        "password = \"two words",
    ] {
        assert_steady(text, Verdict::No);
    }
}

/// Spellings whose last words name a credential.
const CREDENTIAL_NAMES: &[&str] = &[
    "password",
    "Password",
    "PassWord",
    "passwd",
    "pwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "APIKey",
    "ApiKey",
    "api_key",
    "api-key",
    "api.key",
    "SECRET_KEY",
    "secret_key",
    "secretKey",
    "private-key",
    "privateKey",
    "access-key",
    "aws_secret_access_key",
    "client_key",
    "auth-key",
    "client_secret",
    "clientSecret",
    "accessToken",
    "my_token",
    "myToken",
    "spring.datasource.password",
    "éToken",
    // No border before the word: only the longest words count then.
    "PGPASSWORD",
    "DBPassword",
    "dbpassword",
    "mypassword",
    "rootpassword",
    "épassword",
    "vncpasswd",
    "sshpassphrase",
    "casinopassword",
    // `key` and its kind in one word.
    "secretkey",
    "SECRETKEY",
    "privatekey",
    "accesskey",
    // A digit is a border.
    "oauth2Token",
    "oauth2token",
    "s3secret",
    "v2ApiKey",
    // A number at the end.
    "API_KEY_2",
    "TOKEN_1",
    "token-10",
    "password.2",
    "password2",
    "secretKey2",
    "PGPASSWORD_2",
    // More kinds of keys.
    "encryption_key",
    "ENCRYPTION_KEY",
    "encryptionKey",
    "signing_key",
    "signing-key",
];

/// Look-alikes: another last word, no border before it, or a `key` of no secret kind.
const OTHER_NAMES: &[&str] = &[
    "mytoken",
    "mysecret",
    "mypwd",
    "mysecretkey",
    "nopassword",
    "NOPASSWD",
    "hockey",
    "sort_key_2",
    "page_2",
    "mytoken_2",
    "2",
    "_2",
    // More than one number, or no number.
    "token_2_3",
    "token__2",
    "token_2a",
    "token_v2",
    "api_key_",
    "passwordless",
    "PASSWORD_LENGTH",
    "étoken",
    "MYTOKEN",
    "tokenizer",
    "tokens",
    "token_",
    "keyboard",
    "secretary",
    "key-file",
    "keyFile",
    "monkey",
    "key",
    "Key",
    "sort_key",
    "primary_key",
    "primaryKey",
    "public_key",
    "publicKey",
    "myapi_key",
    "myapiKey",
    "api__key",
    "secret_monkey",
    "token_count",
    "tokenCount",
    "password_hint",
    "passwordHint",
    "secret_santa",
];

#[test]
fn a_key_is_judged_by_its_last_words() {
    for name in CREDENTIAL_NAMES {
        for text in [
            format!("{name}=abc123"),
            format!("{name}: abc123"),
            format!("\"{name}\": \"abc123\", \"host\": \"db\""),
            format!("tool --{name}=abc123 --verbose"),
            format!("see https://example.com/?a=1&{name}=abc123&b=2 here"),
        ] {
            assert_steady(&text, Verdict::Likely(Reason::CredentialAssignment));
        }
    }
    for name in OTHER_NAMES {
        for text in [
            format!("set {name}=abc"),
            format!("set {name}: abc"),
            format!("\"{name}\": \"abc\", \"host\": \"db\""),
            format!("tool --{name}=abc --verbose"),
            format!("see https://example.com/?a=1&{name}=abc&b=2 here"),
        ] {
            assert_steady(&text, Verdict::No);
        }
    }
    for text in [
        "secretary: Ann",
        "--key-file=/etc/x",
        "api key: abc",
        "deploy ALL=(ALL) NOPASSWD: ALL",
        "%admin ALL=(ALL) NOPASSWD:ALL",
        // The key's own name, with its number.
        "token1 = token1",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_flag_is_judged_by_its_last_words() {
    for name in CREDENTIAL_NAMES {
        assert_steady(
            &format!("tool --{name} abc --verbose"),
            Verdict::Likely(Reason::CredentialFlag),
        );
    }
    for name in OTHER_NAMES {
        assert_steady(&format!("tool --{name} abc --verbose"), Verdict::No);
    }
    for text in [
        "tool --client-secret",
        "tool -token abc",
        "tool -- token abc",
        // The credential word is the value of the flag.
        "curl --header=token abc",
        "tool --type=password abc",
        // "Never ask for a password".
        "psql --no-password mydb",
        "psql --NO-PASSWORD mydb",
    ] {
        assert_steady(text, Verdict::No);
    }
    assert_steady(
        "tool --nopal-password abc",
        Verdict::Likely(Reason::CredentialFlag),
    );
}

#[test]
fn gitlab_and_slack_app_tokens_at_their_edges() {
    let gitlab = |tail: &str| format!("the value is gl{}{tail} now", "pat-");
    let slack = |tail: &str| format!("the value is xa{}{tail} now", "pp-");
    for tail in ["abcdefghij_klmn-0123", "abcdefghij_klmn-0123.01.x"] {
        assert_steady(
            &gitlab(tail),
            Verdict::Likely(Reason::EmbeddedToken(TokenKind::GitLab)),
        );
    }
    for tail in [
        "",
        "token",
        "abcdefghij_klmn-012",
        "abcdefghij_klmn-012.01.fake0fake",
        "abcdefghij_klmn/0123",
        "abcdefghij_klmn-0123.01.fake/fake",
    ] {
        assert_steady(&gitlab(tail), Verdict::No);
    }
    for tail in ["1-A0FAKE-0", "1-A0FAKE-0123-abc"] {
        assert_steady(
            &slack(tail),
            Verdict::Likely(Reason::EmbeddedToken(TokenKind::Slack)),
        );
    }
    for tail in [
        "",
        "1-A0FAKE-",
        "1-A0FAKE/0123",
        // Names, not tokens: the version number comes first in a token.
        "gtk3-module-common",
        "symbolic-icons",
    ] {
        assert_steady(&slack(tail), Verdict::No);
    }
}

#[test]
fn a_stripe_like_word_in_a_sentence_is_no() {
    for prefix in [["rk", "_test_"], ["wh", "sec_"]] {
        for text in [
            format!("the value is {} now", token(&prefix, 15)),
            format!("the value is {}_{} now", token(&prefix, 10), tail(10)),
            format!("the prefix is {}.", prefix.concat()),
        ] {
            assert_steady(&text, Verdict::No);
        }
        assert_steady(
            &format!("the value is {} now", token(&prefix, 16)),
            Verdict::Likely(Reason::EmbeddedToken(TokenKind::Stripe)),
        );
    }
}

#[test]
fn an_empty_value_does_not_take_the_next_word() {
    for text in [
        // The next pair on the line.
        "password= host=db",
        "password= host=db;",
        "password=\tdb.host=x",
        "\"password\"= host=db",
        "password:= host=db",
        "password= host=\"db\"",
        "password= host=db # local",
        // A space ends the argument of a flag.
        "tool --password= --verbose",
        "tool --password= build",
        "tool --db-password= hunter2 # local",
        // A space ends a link.
        "see https://example.com/?token= now",
        "see https://example.com/?a=1&token= now",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        // Config files drop the space before a value.
        "password= hunter2",
        "password=\thunter2",
        "password= hunter2 # local",
        "password= hunter2 // local",
        "password= hunter2, host=db",
        "- password= hunter2",
        // No pair: a key in quotes has none after it, and base64 ends in `=`.
        "password= \"a=b\"",
        "password= aGVsbG8=",
        "password= aGVsbG9vbw==",
        // Quoted, so not empty, wherever it stands.
        "tool --password= \"hunter2\"",
        // A space before the separator is there on purpose.
        "password = hunter2",
        "password: hunter2",
        "password = host=db",
        "password: host=db",
        "tool --password = hunter2",
        "tool --password=hunter2",
        "see https://example.com/?token=abc",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_flag_or_link_goes_on_over_several_keys_to_a_space_or_quote() {
    for text in [
        "--token:null,token= hunter2",
        "--token:null,a,token:null,token= hunter2",
        "https://h/?token=<a>&token= now",
        "https://h/?token=<a>&token=<b>&token= now",
        // The link starts after the first key.
        "token:null,https://h/?token= now",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        "--token:null token= hunter2",
        "--token:null\u{3000}token= hunter2",
        "--token:null,\"a,token= hunter2",
        "--token:null,'a,token= hunter2",
        "https://h/?token=<a> token= hunter2",
        "https://h/?token=<a>&b=\"token= hunter2",
        // `--` inside an argument starts no flag.
        "token:null,--token= hunter2",
        // Nor is `:/` a link.
        "token:null,h:/token= hunter2",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn the_last_word_may_have_marks_and_spaces_around_it() {
    for text in [
        "password: hunter2",
        "password: hunter2;  ",
        "password:\u{3000}hunter2\u{3000}",
        "password: ',hunter2',;",
        "token:null, password: hunter2",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
    for text in [
        "password: hunter2 ;",
        "password: hunter2\u{3000}now",
        "password: , hunter2",
        "password: ,;",
        "password: ; ;",
        "password:",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn many_keys_without_a_password_take_linear_time() {
    const CHARS: usize = 200_000;
    for part in [
        "token:null,",
        "this.token=e.token;",
        "--token:null;",
        "https://h/?token=<a>&",
    ] {
        assert_linear(&part.repeat(CHARS / part.len()), Verdict::No);
    }
    let half = "token:null,".repeat(CHARS / 22);
    assert_linear(&(half + &",".repeat(CHARS / 2)), Verdict::No);
    let values = "token:a;".repeat(CHARS / 8);
    assert_linear(&(values + " x"), Verdict::No);
}

#[test]
fn a_link_with_many_values_ends_each_at_its_semicolon_in_linear_time() {
    const CHARS: usize = 200_000;
    let link = |part: &str, end: &str| {
        format!(
            "jdbc:sqlserver://h:1433;{}{end}",
            part.repeat(CHARS / part.len())
        )
    };
    let password = Verdict::Likely(Reason::CredentialAssignment);
    // `#` and `&` belong to a value after `;`, and the placeholders before it are no password.
    for end in ["password=#abc9;encrypt=no", "password=$ABC&9x;encrypt=no"] {
        assert_linear(&link("password=$ABC;", end), password);
        assert_linear(&link("user=sa;", end), password);
    }
    assert_linear(&link("password=$ABC;", "encrypt=no"), Verdict::No);
    // Nothing ends these values, and the link is not the last word.
    assert_linear(&link("token:a:", " x"), Verdict::No);
}

#[test]
fn a_password_that_looks_like_a_pair_after_an_empty_value_is_missed() {
    // By shape `hunter=2` is as good a pair as `port=5432`; hiding every such line is worse.
    for text in [
        "password= hunter=2",
        "password= port=5432",
        "password= sslmode=require",
        "password= x=1",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        // Random, but nothing after the `=` that a setting could not hold.
        "password= pool_size=20",
        "password= charset=utf8mb4",
        "password= env=prod01, x=1",
        "password= X9BSA=z1l5",
        "password= host=\"db1.prod7\"",
        // A symbol in an address.
        "password= addr=10.0.0.5:80",
        "password= user=bob@shop.com;",
        // A symbol, but too short to be judged: 7 characters.
        "password= X9B=z}1",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        // The same with 8 characters, and longer ones.
        "password= X9B=z}1^",
        "password= X9BSA=z}1^l5",
        "password= X9BSA=z}1^l5, host=db",
        "password= ZRu=|6DaI4_n)|PI",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
    for text in [
        // Only a space right after the `=` of the key leaves the value empty.
        "password=hunter=2",
        "password = hunter=2",
        "password: hunter=2",
        "password= \"hunter=2\"",
        // No name stands before the inner `=`.
        "password= hunt&er=2",
        "password= =hunter2",
        "password= hunter==2",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_value_that_is_code_is_no_password() {
    for text in [
        // Constants.
        "showPassword: false",
        "show_password=false",
        "rememberPassword: true",
        "nextPageToken: null",
        "password=None",
        "password=NULL",
        "password: undefined,",
        "password = nil",
        "def f(token=None):",
        "f(ready, token=true,x=1)",
        "tool --show-password=false",
        // Types.
        "accessToken: string;",
        "password: string; // the password",
        "password: String,",
        "var token: String?",
        "fn login(password: &str)",
        "def login(password: str)",
        "password: number",
        "int token = int",
        "secret: bool,",
        "secret: boolean;",
        "pub token: Option<String>,",
        "token: Option<&str>,",
        "token: Optional[str]",
        // The name of the key itself.
        "this.accessToken = accessToken;",
        "f(token=token, x=1)",
        "f(x=1, token=token)",
        "api_key = api_key",
        // Calls.
        "const accessToken = getToken();",
        "token := getToken()",
        "token = getToken()",
        "token=getToken(a, b)",
        "token=get(user1(2), 3) # on",
        "let token = String::new();",
        "let token = env::var(\"TOKEN\").unwrap();",
        // Members.
        "self.token = config.token",
        "f(x=1, token=config.token)",
        "f(g(token=getToken()))",
        "const token = process.env.API_TOKEN;",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_call_or_a_member_is_code_only_with_a_sign_of_code() {
    for text in [
        // The value starts at an object that only code has.
        "token: this.token",
        "password = config.get(...)",
        "password = config.get(key)",
        "password=os.environ.get(\"X\")",
        "password: settings.DB_PASS,",
        // It ends in the name of the key.
        "password: req.body.password,",
        "accessToken: data.accessToken",
        // A path, a quoted argument or a list of them.
        "token = Uuid::from(raw)",
        "password = System.getenv(\"DB\")",
        "password = Input('Enter it: ')",
        "password = Hash(raw, 10)",
        // Nothing between the brackets of a name of several words.
        "token = get_token()",
        "token = uuid.hex()",
        "password = password.trim()",
        // The key is declared, or a member of the object itself.
        "let token = data.value;",
        "let mut token = data.value;",
        "export const token = Data.Value;",
        "var token = decrypt(raw)",
        "\tself.token = data.value",
        "(this.token = data.value)",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        // Prose.
        "Password: Welcome.Home",
        "Login: bob\nPassword: Sunny.Day",
        "Password: Иван.Петров",
        "Password: Welcome(1)",
        "password: aBcDe(9x!2)",
        "password: _B(\\Bl9$a&_5ZN)>",
        "token: AbCdEfGhIjKl.MnOpQrStUvWx",
        // Lines of an env file.
        "DB_PASSWORD=foo_bar.baz",
        "client_secret=abc_DEF.ghi_JKL",
        "password=correct.horse",
        "password=hunter(two)",
        // A connection string.
        "User ID=sa;Password=abc.def;Database=x",
        "User ID=sa;Password=abc(def);Database=x",
        // No such object, or not at the start.
        "password=thisone.token",
        "password=Config.home",
        "password=my.config",
        "password=config(1)",
        // The name of the key is not the last word, or the first is a capital.
        "password=password.home",
        "password=my.passwords",
        "Password: My.Password",
        // Brackets with one plain argument, an open quote, no space or a phrase.
        "password=getLucky(7)",
        "password=ab('cd)",
        "password=ab(c,d)",
        "password=sunshine(all lower, one word)",
        // Nothing between the brackets of one word, or after a capital.
        "password=welcome()",
        "password=WelcomeHome()",
        // Neither declared nor a member of the object itself.
        "spring.datasource.password=foo.bar",
        "outlet password = foo.bar",
        "myself.password = foo.bar",
        "let.password = foo.bar",
        "let the password = foo.bar",
        // A sign of code, but neither a call nor a member.
        "this.password=hunter",
        "this.password=ab:cd.ef",
        "this.password=.a.b",
        "this.password=a..b",
        "this.password=a.b1",
        "this.password=a.b.c.d",
        "this.password=abc(def",
        "this.password=abc(def)9",
        "this.password=P(ass)word",
        "this.password=a..b(c)",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_password_that_is_exactly_a_constant_a_type_or_its_own_name_is_given_up() {
    for text in [
        "password=true",
        "password=false",
        "password=null",
        "password=string",
        "password=password",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_password_that_reads_as_code_is_given_up() {
    for text in [
        "Password: config.home",
        "password=my.password",
        "password=getLost()",
        "password=hunter(two, three)",
        "password=hunter('two')",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn a_value_that_only_resembles_code_is_a_password() {
    for text in [
        "password: hunter2",
        "password=Tr0ub4dor&3",
        "accessToken: \"eyJhbGciOi\"",
        "token = abc123def456",
        // More than the bare word.
        "password=true1234",
        "password: None1",
        "password=true!",
        "password=true,x9",
        "api_key=string123",
        "password=strings",
        "password=password1",
        "password=trueabc=1",
        // A literal in quotes.
        "password=\"true\"",
        "password: \"string\"",
        "password: \"password\"",
        // Another name, or the same in other letters.
        "POSTGRES_PASSWORD=password",
        "password=Password",
        "api-key=key",
        // Neither calls nor members.
        "password=hunter2(two)",
        "password=P(ass)word",
        "password=(abc)",
        "password=abc)",
        "password=abc(def",
        "password=abc(def)9",
        "password=.a.b",
        "password=a..b",
        "password=a.b.",
        "password=a.b1",
        "password=ab:cd.ef",
        "password=hunter",
        "password=correct.horse.battery.staple",
        // A flag takes text, not code.
        "tool --password=correct.horse",
        "tool --token=token",
        "tool --password=string",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_quoted_sentence_is_no_password() {
    for text in [
        "\"password\": \"Enter your password\"",
        "\"token\": \"Your session token has expired\"",
        "\"password\": \"Enter your password\", \"host\": \"db\"",
        "password: \"Please choose a password\"",
        "'secret' => 'This is a secret message'",
        "password = 'Enter your password'; // label",
        "\"password\": \"Введите ваш пароль\"",
        // One small word after the capital is enough.
        "\"api_key\": \"Your API Key is INVALID\"",
        // A mark at the end makes a sentence without a capital, or with many.
        "\"password\": \"enter your password...\"",
        "\"password\": \"enter your password…\"",
        "\"password\": \"enter your password:\"",
        "\"password\": \"forgot your password?\"",
        "\"password\": \"Enter Your Password!\"",
        "\"password\": \" enter your password. \"",
    ] {
        assert_steady(text, Verdict::No);
    }
}

#[test]
fn quoted_words_that_may_be_a_passphrase_are_a_password() {
    for text in [
        "\"password\": \"correct horse battery staple\"",
        "\"password\": \"Correct Horse Battery Staple\"",
        "\"password\": \"CORRECT HORSE BATTERY\"",
        "\"password\": \"correct Horse battery\"",
        // Fewer than three words.
        "password: \"two words\"",
        "password: \"Two words.\"",
        "password: \"Two  words\"",
        "\"password\": \"Hunter.\"",
        // A digit or a symbol inside.
        "\"password\": \"Tr0ub4dor &3 x\"",
        "\"password\": \"hunter2 is here\"",
        "\"password\": \"Hunter2 is here.\"",
        "\"password\": \"My dog, is cute\"",
        "\"password\": \"My dog is cute!x\"",
        // A flag takes a password, not a label.
        "tool --password=\"My dog is cute\"",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}

#[test]
fn a_comment_after_the_separator_is_no_value() {
    for text in [
        "password= #",
        "password: //",
        "password = //\tlater",
        "password: # todo",
        "'password' => # local",
        // Several words after `#` are no value either.
        "password= #local only",
        "token= // later",
        "password= # local",
        "password = # hunter2",
    ] {
        assert_steady(text, Verdict::No);
    }
    for text in [
        // Without a space before it, `#` belongs to the value.
        "password=#hunter2",
        "password=#local",
        "password:#local",
        "password=//local",
        // A value stands before the comment.
        "password= hunter2 # local",
        "password= hunter2 #local",
        // Quoted.
        "password: \"#local\"",
        "password = '//local'",
        // `#` with a word right behind it may start a password.
        "Password: #Sunshine",
        "Password: #Winter!",
        "password = #hunter",
        "password= #local",
        "password: #todo",
        "password:\t#todo:",
        "password= //later",
        "'password' => #local",
        "password= #hunter2",
        "password: #Xk9#mP2q",
        "password: #loc@l",
        "password: //server/share",
        "password= /local",
        // `;` starts no comment here.
        "password= ;none",
    ] {
        assert_steady(text, Verdict::Likely(Reason::CredentialAssignment));
    }
}
