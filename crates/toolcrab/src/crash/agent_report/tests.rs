use std::cell::RefCell;

use super::*;

const HOME: &str = "/Users/alice";
const ENVIRONMENT: &str = "Toolcrab 0.1.3 (release)\nOS: macOS 15.1 (arm64)\nApp: running\n";

fn identity() -> Vec<String> {
    vec!["alice".into(), "Alice".into(), "Smithson".into()]
}

fn claude() -> Reporter {
    Reporter::of(Some("claude_code"))
}

const WHAT: &str = "What happened?";

fn details_of(text: &Text, log: &str) -> String {
    page(&claude(), text, ENVIRONMENT, log, HOME, &identity()).details
}

/// The text under `### heading` in `details` (`title`, `environment` and `WHAT` name theirs).
fn field(details: &str, heading: &str) -> Option<String> {
    let heading = match heading {
        "title" => "Title",
        "environment" => "Environment",
        other => other,
    };
    let start = details.find(&format!("### {heading}\n\n"))? + heading.len() + 6;
    let rest = &details[start..];
    Some(
        rest.find("\n\n### ")
            .map_or(rest, |end| &rest[..end])
            .trim_end()
            .to_string(),
    )
}

fn text<'a>(title: &'a str, details: &'a str) -> Text<'a> {
    Text {
        title,
        details,
        command: None,
    }
}

#[test]
fn the_report_is_the_blank_bug_form_and_copied_title_section_details_and_environment() {
    let filing = page(
        &claude(),
        &Text {
            title: "clipboard.list fails",
            details: "I ran clipboard.list and got: internal error.",
            command: Some("clipboard.list"),
        },
        ENVIRONMENT,
        "line one\nline two",
        HOME,
        &identity(),
    );
    assert_eq!(
        filing.url, "https://github.com/toolcrab/toolcrab/issues/new?template=bug.yml",
        "nothing the agent wrote is in the link"
    );
    let details = &filing.details;
    assert_eq!(field(details, "title").unwrap(), "clipboard.list fails");
    assert_eq!(
        field(details, WHAT).unwrap(),
        "Reported through an AI agent (Claude Code)\n\nCommand: clipboard.list\n\nI ran \
         clipboard.list and got: internal error."
    );
    assert_eq!(
        field(details, "environment").unwrap(),
        ENVIRONMENT.trim_end()
    );
    assert_eq!(
        field(details, "Last log lines").unwrap(),
        "line one\nline two"
    );
}

#[test]
fn the_section_names_the_agent_an_unnamed_one_or_the_command_line() {
    let section = |key: Option<&str>| Reporter::of(key).section;
    assert_eq!(
        section(Some("codex")),
        "Reported through an AI agent (Codex)"
    );
    assert_eq!(
        section(Some("unnamed")),
        "Reported through an AI agent (unnamed)"
    );
    assert_eq!(section(None), "Reported with the toolcrab command line");
    let details = page(
        &Reporter::of(Some("codex")),
        &text("t", "d"),
        ENVIRONMENT,
        "",
        HOME,
        &[],
    )
    .details;
    assert!(
        field(&details, WHAT)
            .unwrap()
            .starts_with("Reported through an AI agent (Codex)")
    );
}

#[test]
fn an_empty_or_blank_title_gets_the_fallback() {
    for title in ["", "   ", "\n\t"] {
        let url = details_of(&text(title, "details"), "");
        assert_eq!(field(&url, "title").unwrap(), FALLBACK_TITLE, "{title:?}");
    }
}

#[test]
fn a_title_at_the_cap_stays_whole_and_one_byte_over_is_cut() {
    let at_cap = "a".repeat(TITLE_MAX);
    assert_eq!(
        field(&details_of(&text(&at_cap, "d"), ""), "title").unwrap(),
        at_cap
    );
    let over = "a".repeat(TITLE_MAX + 1);
    let title = field(&details_of(&text(&over, "d"), ""), "title").unwrap();
    assert!(title.ends_with('…'), "{title}");
    assert!(
        encode(&title).len() <= TITLE_MAX,
        "{}",
        encode(&title).len()
    );
    assert!(title.len() > TITLE_MAX / 2, "only the end gives way");
}

#[test]
fn a_title_on_several_lines_becomes_one() {
    let title = field(&details_of(&text("one\ntwo", "d"), ""), "title").unwrap();
    assert_eq!(title, "one two");
}

#[test]
fn details_at_the_cap_stay_whole_one_over_end_with_the_marker() {
    let section = "Reported through an AI agent (Claude Code)\n\n";
    let middle = "a".repeat(DETAILS_MAX / 2);
    assert_eq!(
        field(&details_of(&text("t", &middle), ""), WHAT).unwrap(),
        format!("{section}{middle}")
    );
    let at_cap = "a".repeat(DETAILS_MAX);
    assert_eq!(
        field(&details_of(&text("t", &at_cap), ""), WHAT).unwrap(),
        format!("{section}{at_cap}")
    );
    let over = "a".repeat(DETAILS_MAX + 1);
    let what = field(&details_of(&text("t", &over), ""), WHAT).unwrap();
    let details = what.strip_prefix(section).unwrap();
    assert!(details.ends_with(CUT), "{details}");
    assert_eq!(
        encode(details).len(),
        DETAILS_MAX,
        "the cut fills the cap exactly"
    );
}

#[test]
fn multi_byte_text_is_cut_between_characters() {
    // "я" is two bytes, six once encoded; "🦀" four and twelve.
    for (letter, width) in [("я", 6), ("🦀", 12)] {
        let details = letter.repeat(DETAILS_MAX);
        let what = field(&details_of(&text(letter, &details), ""), WHAT).unwrap();
        let kept = what
            .split_once("\n\n")
            .unwrap()
            .1
            .strip_suffix(CUT)
            .unwrap();
        assert!(kept.chars().all(|c| c.to_string() == letter), "{kept}");
        assert_eq!(
            kept.chars().count(),
            (DETAILS_MAX - encode(CUT).len()) / width
        );
        let title = field(&details_of(&text(&letter.repeat(100), "d"), ""), "title").unwrap();
        assert!(
            title
                .strip_suffix('…')
                .unwrap()
                .chars()
                .all(|c| c.to_string() == letter)
        );
    }
}

#[test]
fn the_home_folder_and_the_users_names_are_hidden_everywhere() {
    let url = details_of(
        &Text {
            title: "Alice sees an error in /Users/alice/Library",
            details: "Path /Users/alice/Library/x failed for alice (SMITHSON).\nSecond line by \
                      alice.",
            command: Some("clipboard.list /users/ALICE"),
        },
        "",
    );
    let decoded = format!(
        "{}\n{}",
        field(&url, "title").unwrap(),
        field(&url, WHAT).unwrap()
    );
    let lower = decoded.to_lowercase();
    assert!(
        !lower.contains("alice") && !lower.contains("smithson"),
        "{decoded}"
    );
    assert!(decoded.contains("~/Library/x"), "{decoded}");
    assert!(
        decoded.contains("\nSecond line by <user>."),
        "line breaks stay: {decoded}"
    );
}

#[test]
fn the_command_is_cut_to_its_cap() {
    let long = "c".repeat(COMMAND_MAX + 10);
    let what = field(
        &details_of(
            &Text {
                title: "t",
                details: "d",
                command: Some(&long),
            },
            "",
        ),
        WHAT,
    )
    .unwrap();
    let line = what
        .lines()
        .find(|line| line.starts_with("Command: "))
        .unwrap();
    assert_eq!(line.chars().count(), "Command: ".len() + COMMAND_MAX);
    assert!(line.ends_with('…'));
    let blank = details_of(
        &Text {
            title: "t",
            details: "d",
            command: Some("  "),
        },
        "",
    );
    assert!(!field(&blank, WHAT).unwrap().contains("Command:"));
}

#[test]
fn long_text_is_capped_and_the_system_details_always_follow() {
    let log: String = (0..200)
        .map(|n| format!("log line {n} with some words\n"))
        .collect();
    let cases = [
        ("a".repeat(5000), "b".repeat(5000)),
        ("я".repeat(5000), "🦀".repeat(5000)),
        ("short".into(), "short".into()),
        (" ".repeat(3000), "%&?=#".repeat(1000)),
    ];
    for (title, details) in &cases {
        let copied = details_of(
            &Text {
                title,
                details,
                command: Some(&"x".repeat(500)),
            },
            &log,
        );
        assert!(
            encode(&field(&copied, "title").unwrap()).len() <= TITLE_MAX,
            "{title:.10}"
        );
        assert_eq!(
            field(&copied, "environment").unwrap(),
            ENVIRONMENT.trim_end()
        );
        assert_eq!(
            field(&copied, "Last log lines").unwrap().lines().count(),
            200,
            "every log line"
        );
    }
}

fn fake_page(text: &Text) -> Filing {
    Filing {
        url: format!("https://example.test/{}", text.title),
        details: format!("details of {}", text.title),
    }
}

/// Runs `open` with a fake browser; the links it opened go to `opens`.
fn call(
    args: Value,
    key: &str,
    opened: &mut Opened,
    now: Instant,
    opens: &RefCell<Vec<String>>,
) -> Result<Value, CommandError> {
    open(
        &args,
        &Reporter::of(Some(key)),
        opened,
        now,
        fake_page,
        |filing| {
            opens.borrow_mut().push(filing.url.clone());
            Ok(())
        },
    )
}

fn args(title: &str) -> Value {
    json!({ "title": title, "details": "d" })
}

#[test]
fn one_page_per_agent_a_minute() {
    let opens = RefCell::new(Vec::new());
    let mut opened = Opened::default();
    let start = Instant::now();
    let first = call(args("one"), "codex", &mut opened, start, &opens).unwrap();
    assert_eq!(first["opened"], true);
    assert_eq!(first["tell_user"], TELL_USER);
    assert_eq!(first["url"], "https://example.test/one");

    let within = start + WINDOW - Duration::from_millis(1);
    let second = call(args("two"), "codex", &mut opened, within, &opens).unwrap();
    assert_eq!(second["opened"], false);
    assert_eq!(
        second["url"], "https://example.test/one",
        "the same link as the first"
    );
    assert!(
        second["tell_user"]
            .as_str()
            .unwrap()
            .contains("already open")
    );
    assert_eq!(opens.borrow().len(), 1, "no second tab");

    let after = start + WINDOW;
    let third = call(args("three"), "codex", &mut opened, after, &opens).unwrap();
    assert_eq!(third["opened"], true);
    assert_eq!(
        *opens.borrow(),
        ["https://example.test/one", "https://example.test/three"]
    );
}

#[test]
fn two_agents_have_their_own_minute() {
    let opens = RefCell::new(Vec::new());
    let mut opened = Opened::default();
    let now = Instant::now();
    call(args("a"), "codex", &mut opened, now, &opens).unwrap();
    let other = call(args("b"), "claude_code", &mut opened, now, &opens).unwrap();
    assert_eq!(other["opened"], true);
    assert_eq!(opens.borrow().len(), 2);
}

#[test]
fn a_browser_that_does_not_open_counts_no_page_and_gives_the_link() {
    let mut opened = Opened::default();
    let now = Instant::now();
    let failed = open(&args("a"), &claude(), &mut opened, now, fake_page, |_| {
        Err(anyhow::anyhow!("no browser"))
    })
    .unwrap_err();
    assert_eq!(failed.code, ErrorCode::Failed);
    assert!(
        failed.message.contains("https://example.test/a"),
        "{}",
        failed.message
    );
    let opens = RefCell::new(Vec::new());
    let retry = call(args("a"), "claude_code", &mut opened, now, &opens).unwrap();
    assert_eq!(retry["opened"], true);
}

#[test]
fn bad_arguments_open_nothing() {
    let opens = RefCell::new(Vec::new());
    let mut opened = Opened::default();
    for bad in [
        json!({ "title": "t" }),
        json!({ "details": "d" }),
        json!({ "title": 1, "details": "d" }),
        json!({ "title": "t", "details": "d", "extra": true }),
    ] {
        let error = call(bad.clone(), "codex", &mut opened, Instant::now(), &opens).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs, "{bad}");
    }
    assert!(opens.borrow().is_empty());
}

#[test]
fn the_spec_is_an_open_world_change_whose_text_is_never_logged() {
    let spec = spec();
    assert_eq!(spec.effect, Effect::Changes);
    assert!(spec.open_world());
    assert_eq!(
        spec.rules.log,
        Some(LogArgs::Safe),
        "no free text in the agent log"
    );
    let first = spec.description.split(". ").next().unwrap();
    assert!(first.contains("only if the user said yes"), "{first}");
    for word in ["clipboard", "dictated", "secrets", "Nothing is sent"] {
        assert!(spec.description.contains(word), "{word}");
    }
}
