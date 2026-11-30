use super::*;
use toolcrab_core::testing::TempDir;

const ALICE: &str = "/Users/alice";

fn report(message: &str, backtrace: &str) -> Report {
    Report {
        id: "1000000000-42".into(),
        path: PathBuf::from("/tmp/1000000000-42.txt"),
        time: 1_000_000_000,
        version: "1.2.3-beta.1".into(),
        os: "macOS 15.1 (aarch64)".into(),
        install: "app bundle".into(),
        thread: "main".into(),
        location: "crates/toolcrab/src/x.rs:12:5".into(),
        message: message.into(),
        backtrace: backtrace.into(),
    }
}

/// The query parameters of `url`, decoded; `None` for a value that is not valid UTF-8.
fn query(url: &str) -> Vec<(String, Option<String>)> {
    let (_, query) = url.split_once('?').unwrap();
    query
        .split('&')
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap();
            (key.to_string(), decode(value))
        })
        .collect()
}

fn decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            out.push(u8::from_str_radix(value.get(at + 1..at + 3)?, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[test]
fn the_home_folder_becomes_a_tilde_at_the_start_in_the_middle_and_each_time() {
    assert_eq!(
        scrub("/Users/alice/notes.txt is gone", ALICE),
        "~/notes.txt is gone"
    );
    assert_eq!(
        scrub("cannot copy /Users/alice/a to /Users/alice/b", ALICE),
        "cannot copy ~/a to ~/b"
    );
    assert_eq!(scrub("in /Users/alice", ALICE), "in ~");
    assert_eq!(scrub("(/Users/alice)", ALICE), "(~)");
    assert_eq!(
        scrub("/home/bob/.config", "/home/bob/"),
        "~/.config",
        "a trailing /"
    );
}

#[test]
fn a_home_that_is_the_start_of_another_folder_leaves_that_folder() {
    let home = "/Users/al";
    assert_eq!(
        scrub("/Users/alice/x and /Users/al/y", home),
        "/Users/alice/x and ~/y"
    );
    assert_eq!(scrub("/Users/al-old/x", home), "/Users/al-old/x");
    assert_eq!(scrub("/Users/al_2/x", home), "/Users/al_2/x");
    assert_eq!(scrub("/Users/al.bak", home), "~.bak", "a dot ends a name");
}

#[test]
fn the_user_name_alone_becomes_user_only_as_a_whole_path_part() {
    assert_eq!(
        scrub(
            "/Volumes/Backup/Users/alice/f and /home/alice/.config",
            ALICE
        ),
        "/Volumes/Backup/Users/<user>/f and /home/<user>/.config"
    );
    assert_eq!(
        scrub("/Volumes/x/Users/alice", ALICE),
        "/Volumes/x/Users/<user>",
        "not the home: something goes before it"
    );
    assert_eq!(scrub("alice is here", ALICE), "alice is here");
    assert_eq!(scrub("/srv/malice/x", ALICE), "/srv/malice/x");
    assert_eq!(scrub("/srv/alicexyz", ALICE), "/srv/alicexyz");
    assert_eq!(scrub("/Users/Alice/x", ALICE), "~/x", "case is ignored");
}

#[test]
fn a_windows_home_matches_any_case_and_either_separator() {
    let home = r"C:\Users\Bob";
    assert_eq!(scrub(r"c:\users\bob\AppData\x", home), r"~\AppData\x");
    assert_eq!(scrub("C:/Users/BOB/x", home), "~/x");
    assert_eq!(scrub(r"D:\Users\bob\y", home), r"D:\Users\<user>\y");
    assert_eq!(scrub(r"C:\Users\Bobby\z", home), r"C:\Users\Bobby\z");
    assert_eq!(scrub(r"see C:\Users\Bob\", r"C:\Users\Bob\"), r"see ~\");
}

#[test]
fn without_a_named_home_paths_stay() {
    for home in ["", "/", r"C:\", "relative"] {
        assert_eq!(scrub("/Users/x/y", home), "/Users/x/y", "{home:?}");
    }
}

#[test]
fn the_message_is_capped_at_300_characters_on_a_character_boundary() {
    let exact = "a".repeat(MESSAGE_CAP);
    assert_eq!(scrub(&exact, ""), exact);
    let over = "a".repeat(MESSAGE_CAP + 1);
    let capped = scrub(&over, "");
    assert_eq!(capped.chars().count(), MESSAGE_CAP);
    assert_eq!(capped, format!("{}…", "a".repeat(MESSAGE_CAP - 1)));
    let wide = "é".repeat(MESSAGE_CAP + 1);
    assert_eq!(
        scrub(&wide, ""),
        format!("{}…", "é".repeat(MESSAGE_CAP - 1))
    );
    let emoji_at_the_cut = format!("{}🦀🦀🦀", "a".repeat(MESSAGE_CAP - 2));
    assert_eq!(
        scrub(&emoji_at_the_cut, ""),
        format!("{}🦀…", "a".repeat(MESSAGE_CAP - 2))
    );
    let shorter_after_the_home = format!("{ALICE}/{}", "b".repeat(MESSAGE_CAP - 5));
    assert_eq!(
        scrub(&shorter_after_the_home, ALICE).chars().count(),
        MESSAGE_CAP - 3,
        "measured after the scrub"
    );
}

#[test]
fn an_unwrapped_error_keeps_its_kind_and_drops_its_payload() {
    let cases = [
        (
            r#"called `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound, message: "No such file or directory" }"#,
            "called `Result::unwrap()` on an `Err` value: Os { kind: NotFound, … }",
        ),
        (
            r#"called `Result::unwrap()` on an `Err` value: "my secret text""#,
            "called `Result::unwrap()` on an `Err` value: …",
        ),
        (
            "called `Result::unwrap()` on an `Err` value: ParseIntError { kind: InvalidDigit }",
            "called `Result::unwrap()` on an `Err` value: ParseIntError { kind: InvalidDigit, … }",
        ),
        (
            "called `Result::unwrap()` on an `Err` value: Utf8Error { valid_up_to: 3, error_len: Some(1) }",
            "called `Result::unwrap()` on an `Err` value: Utf8Error …",
        ),
        (
            "called `Result::unwrap()` on an `Err` value: NotFound",
            "called `Result::unwrap()` on an `Err` value: NotFound",
        ),
        (
            "called `Result::unwrap()` on an `Err` value: cannot read /Users/alice/diary.txt",
            "called `Result::unwrap()` on an `Err` value: cannot …",
        ),
        (
            "called `Result::unwrap_err()` on an `Ok` value: 42",
            "called `Result::unwrap_err()` on an `Ok` value: …",
        ),
        (
            r#"cannot read the history: Error("expected value", line: 1, column: 1)"#,
            "cannot read the history: Error …",
        ),
        (
            r#"cannot open /Users/alice/x: Os { code: 13, kind: PermissionDenied, message: "Permission denied" }"#,
            "cannot open ~/x: Os { kind: PermissionDenied, … }",
        ),
    ];
    for (message, scrubbed) in cases {
        assert_eq!(scrub(message, ALICE), scrubbed, "{message}");
    }
}

#[test]
fn a_quoted_string_from_slicing_or_an_assertion_is_cut() {
    let cases = [
        (
            "byte index 3 is not a char boundary; it is inside 'é' (bytes 2..4) of `secret café text`",
            "byte index 3 is not a char boundary; it is inside '…' (bytes 2..4) of `…`",
        ),
        (
            "byte index 99 is out of range of `secret`[...]",
            "byte index 99 is out of range of `…`",
        ),
        (
            "begin <= end (4 <= 2) when slicing `secret`",
            "begin <= end (4 <= 2) when slicing `…`",
        ),
        (
            "assertion `left == right` failed: lengths\n  left: \"secret\"\n right: \"x\"",
            "assertion `left == right` failed: lengths",
        ),
        (
            "assertion `left == right` failed\n  left: 1\n right: 2",
            "assertion `left == right` failed",
        ),
        (r#"no rule for "com.secret.app""#, r#"no rule for "…""#),
        (r#"open "a \" b" and "c""#, r#"open "…" and "…""#),
        (r#"an open "quote to the end"#, r#"an open "…""#),
        ("a newline '\\n' here", "a newline '…' here"),
        (
            "called `Option::unwrap()` on a `None` value",
            "called `Option::unwrap()` on a `None` value",
        ),
        (
            "index out of bounds: the len is 3 but the index is 5",
            "index out of bounds: the len is 3 but the index is 5",
        ),
        ("can't open it, it's gone", "can't open it, it's gone"),
        ("two\nlines\r\nhere", "two lines here"),
    ];
    for (message, scrubbed) in cases {
        assert_eq!(scrub(message, ALICE), scrubbed, "{message}");
    }
}

#[test]
fn source_paths_read_as_in_their_repository() {
    let cases = [
        ("crates/toolcrab/src/x.rs", "crates/toolcrab/src/x.rs"),
        (r"crates\toolcrab\src\x.rs", "crates/toolcrab/src/x.rs"),
        (
            "/Users/alice/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/serde-1.0.219/src/de.rs",
            "serde-1.0.219/src/de.rs",
        ),
        (
            r"C:\Users\Bob\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\ureq-3.0.0\src\lib.rs",
            "ureq-3.0.0/src/lib.rs",
        ),
        (
            "/home/bob/.cargo/git/checkouts/zed-a1b2c3/0123abc/crates/gpui/src/app.rs",
            "zed-a1b2c3/crates/gpui/src/app.rs",
        ),
        (
            "/rustc/0ef1bc386/library/core/src/panicking.rs",
            "library/core/src/panicking.rs",
        ),
        (
            "/home/runner/work/toolcrab/toolcrab/crates/toolcrab/src/main.rs",
            "crates/toolcrab/src/main.rs",
        ),
        (
            r"D:\a\toolcrab\toolcrab\crates\toolcrab\src\main.rs",
            "crates/toolcrab/src/main.rs",
        ),
        ("./crates/toolcrab/src/x.rs", "crates/toolcrab/src/x.rs"),
        ("/opt/other/x.rs", "/opt/other/x.rs"),
        ("/.cargo/registry/src/index", "/.cargo/registry/src/index"),
    ];
    for (path, relative) in cases {
        assert_eq!(repo_relative(path), relative, "{path}");
    }
}

#[test]
fn the_backtrace_drops_the_panic_machinery_and_the_start_of_the_thread() {
    let backtrace = "   0: std::backtrace::Backtrace::force_capture
             at /rustc/abc/library/std/src/backtrace.rs:312:13
   1: toolcrab::crash::write_report
   2: std::panicking::rust_panic_with_hook
   3: __rustc::rust_begin_unwind
   4: core::panicking::panic_fmt
   5: core::result::unwrap_failed
   6: toolcrab::clipboard::load
             at ./crates/toolcrab/src/clipboard.rs:10:5
   7: toolcrab::main
   8: std::sys::backtrace::__rust_begin_short_backtrace
   9: std::rt::lang_start";
    assert_eq!(
        trim_frames(backtrace),
        "   6: toolcrab::clipboard::load
             at crates/toolcrab/src/clipboard.rs:10:5
   7: toolcrab::main"
    );
    assert_eq!(trim_frames("disabled backtrace"), "disabled backtrace");
    assert_eq!(trim_frames(""), "");
    let unknown = "   0: <unknown>\n   1: <unknown>";
    assert_eq!(trim_frames(unknown), unknown, "no names: all kept");
}

#[test]
fn a_short_report_fills_every_field_with_reserved_characters_escaped() {
    let message = "a & b # c + d = e? 100% é 🦀\nnext";
    let report = report(message, "   0: x::y\n   1: z");
    let url = issue_url(&report, "", URL_MAX);
    assert!(
        url.starts_with(
            "https://github.com/toolcrab/toolcrab/issues/new?template=crash.yml&title="
        ),
        "{url}"
    );
    assert!(!url.contains('#') && !url.contains('+') && !url.contains(' ') && !url.contains('\n'));
    let fields = query(&url);
    let keys: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "template",
            "title",
            "version",
            "environment",
            "error",
            "backtrace"
        ]
    );
    let value = |key: &str| {
        fields
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.clone())
            .unwrap()
    };
    assert_eq!(value("title"), format!("Error: {message}"));
    assert_eq!(value("version"), "1.2.3-beta.1");
    assert_eq!(
        value("environment"),
        "OS: macOS 15.1 (aarch64)\nInstall: app bundle"
    );
    assert_eq!(
        value("error"),
        format!(
            "Thread: main\nLocation: crates/toolcrab/src/x.rs:12:5\nTime: 2001-09-09 01:46:40 UTC\nMessage: {message}"
        )
    );
    assert_eq!(value("backtrace"), "   0: x::y\n   1: z");
    assert!(!url.contains("truncated"));
}

#[test]
fn the_link_is_cut_to_the_limit_exactly_and_marked() {
    let report = report("boom", &"   0: frame::name\n".repeat(200));
    let full = issue_url(&report, "", usize::MAX);
    assert!(full.len() > URL_MAX);
    assert_eq!(
        issue_url(&report, "", full.len()),
        full,
        "exactly at the limit"
    );
    let cut = issue_url(&report, "", full.len() - 1);
    assert!(cut.len() < full.len());
    assert!(cut.ends_with(&encode(TRUNCATED)), "{cut}");
    let at_max = issue_url(&report, "", URL_MAX);
    assert!(at_max.len() <= URL_MAX);
    assert!(at_max.len() > URL_MAX - 20, "the room is used");
    let backtrace = query(&at_max).pop().unwrap();
    assert_eq!(backtrace.0, "backtrace");
    assert!(
        backtrace
            .1
            .unwrap()
            .ends_with("\n(truncated — attach the file)")
    );
}

#[test]
fn a_cut_never_splits_an_escape_or_a_character() {
    let report = report("ü", &"é🦀a ".repeat(400));
    let full = issue_url(&report, "", usize::MAX);
    let start = issue_url(&report, "", 0).len();
    for max in start..full.len().min(start + 600) {
        let url = issue_url(&report, "", max);
        assert!(url.len() <= max, "{max}: {}", url.len());
        for (key, value) in query(&url) {
            assert!(value.is_some(), "{max}: {key} is broken UTF-8 or an escape");
        }
    }
}

#[test]
fn a_field_that_does_not_fit_leaves_out_the_fields_after_it() {
    let report = report(&"€".repeat(MESSAGE_CAP), "   0: never::shown");
    let url = issue_url(&report, "", 1500);
    assert!(url.len() <= 1500);
    let keys: Vec<String> = query(&url).into_iter().map(|(key, _)| key).collect();
    assert!(!keys.contains(&"backtrace".to_string()), "{keys:?}");
    assert!(url.ends_with(&encode(TRUNCATED)));
}

#[test]
fn below_the_bare_link_only_the_bare_link_is_left() {
    let report = report("boom", "x");
    assert_eq!(
        issue_url(&report, "", 10),
        "https://github.com/toolcrab/toolcrab/issues/new?template=crash.yml"
    );
}

#[test]
fn the_bug_page_carries_the_environment() {
    let url = bug_url("Toolcrab 1.2.3 (release)\nOS: Linux", "", URL_MAX);
    assert_eq!(
        query(&url),
        [
            (String::from("template"), Some(String::from("bug.yml"))),
            (
                String::from("environment"),
                Some(String::from("Toolcrab 1.2.3 (release)\nOS: Linux"))
            ),
        ]
    );
}

#[test]
fn the_log_tail_goes_after_the_last_field_and_its_newest_lines_fit_the_limit() {
    let environment = "Toolcrab 1.2.3 (release)";
    let log: String = (1..=500).map(|n| format!("line {n} & é\n")).collect();
    let url = bug_url(environment, &log, URL_MAX);
    assert!(url.len() <= URL_MAX);
    assert!(url.len() > URL_MAX - 40, "the room is used: {}", url.len());
    let field = query(&url).pop().unwrap().1.unwrap();
    let field = field
        .strip_suffix(LOG_HINT)
        .expect("a cut log ends with the hint");
    let (head, lines) = field.split_once("\n\nLast log lines:\n").unwrap();
    assert_eq!(head, environment);
    assert!(lines.ends_with("line 500 & é"), "the newest line is kept");
    assert!(!lines.contains("line 1 &"), "the oldest gave way");
    let first: u32 = lines["line ".len()..]
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        lines.starts_with(&format!("line {first} & é\n")),
        "whole lines only"
    );
    let all: String = (first..=500).map(|n| format!("\nline {n} & é")).collect();
    assert_eq!(format!("\n{lines}"), all, "no line in between is lost");

    let bare = bug_url(environment, "", URL_MAX);
    assert_eq!(
        bug_url(environment, "\n\n", URL_MAX),
        bare,
        "an empty log adds nothing"
    );
    let exact = bug_url(environment, "one", usize::MAX);
    assert_eq!(
        bug_url(environment, "one", exact.len()),
        exact,
        "exactly at the limit"
    );
    assert_eq!(
        bug_url(environment, "one", exact.len() - 1),
        bare,
        "one byte short, with no room for the hint either"
    );
}

#[test]
fn the_paste_hint_ends_the_link_exactly_when_log_lines_are_left_out() {
    let environment = "Toolcrab 1.2.3 (release)";
    let ends_with_hint = |url: &str| query(url).pop().unwrap().1.unwrap().ends_with(LOG_HINT);
    let short = "2026-11-30T12:00:00Z WARN toolcrab: lost the tray";
    let whole = bug_url(environment, short, URL_MAX);
    assert!(!ends_with_hint(&whole), "the whole log fits");
    assert!(whole.contains("Last%20log"));
    assert!(
        !ends_with_hint(&bug_url(environment, "", URL_MAX)),
        "no log"
    );
    assert!(
        !ends_with_hint(&bug_url(environment, "\n \n", URL_MAX)),
        "blank lines"
    );

    let many: String = (1..=300).map(|n| format!("line {n}\n")).collect();
    let some = bug_url(environment, &many, URL_MAX);
    assert!(some.len() <= URL_MAX, "{}", some.len());
    assert!(ends_with_hint(&some), "older lines left out");
    assert!(some.contains("Last%20log"), "the newest lines are kept");

    let huge = "x".repeat(URL_MAX);
    let none = bug_url(environment, &huge, URL_MAX);
    assert!(none.len() <= URL_MAX);
    assert!(ends_with_hint(&none), "the only line left out");
    assert!(!none.contains("Last%20log"), "no heading over no lines");
    assert_eq!(
        query(&none).pop().unwrap().1.unwrap(),
        format!("{environment}{LOG_HINT}")
    );

    let exact = bug_url(environment, &many, usize::MAX);
    assert!(!ends_with_hint(&exact));
    assert_eq!(
        bug_url(environment, &many, exact.len()),
        exact,
        "the log just fits"
    );
    assert!(
        ends_with_hint(&bug_url(environment, &many, exact.len() - 1)),
        "a byte over"
    );
}

#[test]
fn a_cut_field_makes_room_for_the_hint_and_the_bare_link_takes_none() {
    let long = report("boom", &"   0: frame::name\n".repeat(200));
    let log = "2026-11-30T12:00:00Z WARN toolcrab: lost the tray";
    let url = issue_url(&long, log, URL_MAX);
    assert!(url.len() <= URL_MAX, "{}", url.len());
    let (key, value) = query(&url).pop().unwrap();
    assert_eq!(key, "backtrace");
    assert!(
        value.unwrap().ends_with(&format!("{TRUNCATED}{LOG_HINT}")),
        "the cut backtrace, then the hint"
    );
    assert!(
        !issue_url(&long, "", URL_MAX).contains(&encode(LOG_HINT)),
        "no log, no hint"
    );
    let bare = "https://github.com/toolcrab/toolcrab/issues/new?template=crash.yml";
    assert_eq!(issue_url(&long, log, 10), bare, "below the bare link");
    assert_eq!(
        issue_url(&long, log, bare.len() + 50),
        issue_url(&long, "", bare.len() + 50),
        "no room for a field and the hint: the log takes no part"
    );
}

#[test]
fn the_log_gives_way_before_the_panic_part() {
    let long = report("boom", &"   0: frame::name\n".repeat(200));
    let log = "2026-11-30T12:00:00Z WARN toolcrab: lost the tray";
    let cut = issue_url(&long, log, URL_MAX);
    assert!(
        !cut.contains("Last%20log"),
        "no log when the backtrace is cut"
    );
    let short = report("boom", "   0: x::y");
    let url = issue_url(&short, log, URL_MAX);
    let (key, value) = query(&url).pop().unwrap();
    assert_eq!(key, "backtrace");
    assert_eq!(
        value.unwrap(),
        format!("   0: x::y\n\nLast log lines:\n{log}"),
        "the backtrace is whole, the log after it"
    );
}

/// The `id:` values of an issue form.
fn form_ids(form: &str) -> Vec<&str> {
    form.lines()
        .filter_map(|line| line.trim().strip_prefix("id:"))
        .map(str::trim)
        .collect()
}

#[test]
fn the_issue_forms_have_the_fields_the_links_fill() {
    let crash = include_str!("../../../../.github/ISSUE_TEMPLATE/crash.yml");
    let bug = include_str!("../../../../.github/ISSUE_TEMPLATE/bug.yml");
    assert_eq!(CRASH_TEMPLATE, "crash.yml");
    assert_eq!(BUG_TEMPLATE, "bug.yml");
    let ids = form_ids(crash);
    for field in CRASH_FIELDS {
        assert!(ids.contains(&field), "crash.yml has no {field}: {ids:?}");
    }
    assert!(form_ids(bug).contains(&BUG_FIELD));
    let config = include_str!("../../../../.github/ISSUE_TEMPLATE/config.yml");
    assert!(config.contains("blank_issues_enabled: false"));
    assert!(config.contains("SECURITY.md"));
}

#[test]
fn a_report_reads_back_from_its_text() {
    let written = report("a: b", "   0: x\n             at crates/a.rs:1:2");
    let text = written.text();
    assert!(
        text.starts_with("Toolcrab hit an error\nVersion: 1.2.3-beta.1\n"),
        "{text}"
    );
    assert!(text.contains("\nTime: 2001-09-09 01:46:40 UTC\n"));
    let read = parse(
        written.id.clone(),
        written.path.clone(),
        written.time,
        &text,
    );
    assert_eq!(read, Some(written.clone()));

    let parse = |text: &str| parse("1-1".into(), PathBuf::new(), 1, text);
    assert_eq!(
        parse(&text.replacen("Toolcrab hit an error", "Notes", 1)),
        None
    );
    assert_eq!(parse(&text.replace("\n\nBacktrace:\n", "\n")), None);
    assert_eq!(parse(&text.replace("Version: ", "Versions ")), None);
    assert_eq!(parse(""), None);
}

#[test]
fn times_read_as_utc() {
    assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
    assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
    assert_eq!(utc(1_000_000_000), "2001-09-09 01:46:40 UTC");
    assert_eq!(utc(86_399), "1970-01-01 23:59:59 UTC");
    assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_iso(951_782_400 - 1), "2000-02-28T23:59:59Z");
}

#[test]
fn only_report_names_have_an_order_key() {
    assert_eq!(
        order_key("1700000000-123.txt"),
        Some((1_700_000_000, 123, 1))
    );
    assert_eq!(
        order_key("1700000000-123-2.txt"),
        Some((1_700_000_000, 123, 2))
    );
    for name in [
        "1-2-1.txt",
        "1-2-0.txt",
        "+1-2.txt",
        "1--2.txt",
        "1-2.txt.tmp",
        "1-2",
        "a-b.txt",
        "1-2-3-4.txt",
        "1.txt",
        "-1-2.txt",
        "99999999999999999999999-1.txt",
        "notes.txt",
    ] {
        assert_eq!(order_key(name), None, "{name}");
    }
}

fn write(folder: &Path, name: &str, text: &str) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join(name), text).unwrap();
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn pending_lists_the_reports_newest_first_and_ignores_foreign_files() {
    let dir = TempDir::new("crash-pending");
    let text = report("boom", "x").text();
    write(&dir, "9-1.txt", &text);
    write(&dir, "10-1.txt", &text);
    write(&dir, "10-1-2.txt", &text);
    write(&dir, "10-2.txt", &text);
    write(&dir, "notes.txt", &text);
    write(&dir, "11-1.txt.tmp", &text);
    write(&dir, "12-1.txt", "not a report");
    std::fs::write(dir.join("13-1.txt"), [0xff, 0xfe, 0x00]).unwrap();
    std::fs::create_dir(dir.join("14-1.txt")).unwrap();
    let reports = pending_in(&dir);
    let ids: Vec<&str> = reports.iter().map(|report| report.id.as_str()).collect();
    assert_eq!(ids, ["10-2", "10-1-2", "10-1", "9-1"]);
    assert_eq!(reports[0].time, 10, "the time comes from the name");
    assert_eq!(reports[0].path, dir.join("10-2.txt"));
    assert_eq!(reports[0].message, "boom");
    assert!(pending_in(&dir.join("missing")).is_empty());
}

#[test]
fn prune_keeps_the_newest_ten_reports_and_every_foreign_file() {
    let dir = TempDir::new("crash-prune");
    for time in 1..=12 {
        write(&dir, &format!("{time}-7.txt"), "x");
    }
    write(&dir, "notes.txt", "x");
    write(&dir, "1-7.txt.tmp", "x");
    prune_in(&dir, KEEP);
    let mut expected: Vec<String> = (3..=12).map(|time| format!("{time}-7.txt")).collect();
    expected.extend(["1-7.txt.tmp".into(), "notes.txt".into()]);
    expected.sort();
    assert_eq!(names(&dir), expected);
    prune_in(&dir, KEEP);
    assert_eq!(names(&dir), expected, "ten or fewer: nothing goes");
    prune_in(&dir.join("missing"), KEEP);
}

#[test]
fn dismiss_deletes_one_report_and_refuses_other_names() {
    let dir = TempDir::new("crash-dismiss");
    write(&dir, "5-5.txt", "x");
    write(&dir, "6-6.txt", "x");
    write(&dir, "notes.txt", "x");
    dismiss_in(&dir, "5-5").unwrap();
    assert_eq!(names(&dir), ["6-6.txt", "notes.txt"]);
    dismiss_in(&dir, "5-5").unwrap();
    for id in ["notes", "../6-6", "6-6/../notes", "", "6-6.txt"] {
        let error = dismiss_in(&dir, id).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{id:?}");
    }
    assert_eq!(names(&dir), ["6-6.txt", "notes.txt"]);
}

#[cfg(unix)]
#[test]
fn a_report_that_cannot_be_deleted_stays_shown_as_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("crash-dismiss-fails");
    write(&dir, "7-7.txt", &report("boom", "x").text());
    let before = view::notice(&pending_in(&dir)).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = dismiss_in(&dir, "7-7");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(view::notice(&pending_in(&dir)), Some(before));
}

#[test]
fn each_error_of_a_process_gets_its_own_file_even_in_the_same_second() {
    assert_eq!(report_name(5, 9, 1), "5-9.txt");
    assert_eq!(report_name(5, 9, 2), "5-9-2.txt");
    assert_eq!(order_key(&report_name(5, 9, 1)), Some((5, 9, 1)));
    assert_eq!(order_key(&report_name(5, 9, 2)), Some((5, 9, 2)));
    let dir = TempDir::new("crash-count");
    let report = report("boom", "x");
    save(&dir, &report, 1).unwrap();
    save(&dir, &report, 2).unwrap();
    assert_eq!(pending_in(&dir).len(), 2);
}

#[test]
fn a_hook_that_cannot_make_its_folder_writes_nothing_and_does_not_panic() {
    let dir = TempDir::new("crash-blocked");
    write(&dir, "file", "x");
    let report = build(PanicFacts {
        message: "boom",
        location: None,
        thread: None,
        backtrace: "",
        home: "",
        time: 1,
        install: "app bundle",
    });
    assert_eq!(report.location, "unknown");
    assert_eq!(report.thread, "<unnamed>");
    let blocked = dir.join("file").join("crashes");
    assert_eq!(save(&blocked, &report, 1), None);
    assert!(!blocked.exists());
}

/// The only test that sets the process's panic hook; it puts the default one back.
#[test]
fn a_panic_in_a_thread_writes_a_scrubbed_report_and_the_program_goes_on() {
    let dir = TempDir::new("crash-hook");
    let folder = dir.join("crashes");
    let home = std::env::home_dir().unwrap_or_default();
    let home = home.to_string_lossy().into_owned();
    install_hook_in(folder.clone());
    let message = format!("cannot open {home}/secret.txt: \"the clipboard text\"");
    let thread = std::thread::Builder::new()
        .name("crash-test".into())
        .spawn(move || panic!("{message}"))
        .unwrap();
    assert!(thread.join().is_err());
    drop(std::panic::take_hook());

    let reports = pending_in(&folder);
    let report = reports
        .iter()
        .find(|report| report.thread == "crash-test")
        .expect("a report of the thread");
    assert_eq!(report.version, env!("CARGO_PKG_VERSION"));
    assert!(
        report
            .location
            .starts_with("crates/toolcrab/src/crash/tests.rs:"),
        "{}",
        report.location
    );
    assert!(
        report.message.ends_with("/secret.txt: \"…\""),
        "{}",
        report.message
    );
    assert!(
        report.backtrace.contains("crash::tests"),
        "{}",
        report.backtrace
    );
    assert!(!report.backtrace.contains("rust_begin_unwind"));
    let text = std::fs::read_to_string(&report.path).unwrap();
    assert!(!text.contains("the clipboard text"));
    if home.len() > 1 {
        assert!(
            report.message.starts_with("cannot open ~/secret.txt"),
            "{}",
            report.message
        );
        assert!(!text.contains(&home), "the home folder in:\n{text}");
        assert_eq!(
            scrub(&text, &home),
            scrub(&text, ""),
            "nothing left to scrub"
        );
    }
}
