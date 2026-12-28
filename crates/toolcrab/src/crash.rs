//! Error reports. A panic hook writes `<state>/crashes/<unix>-<pid>.txt`; `toolcrab report`
//! and the About page ([`view`]) file one ([`Filing`]): an empty GitHub issue form opens and the
//! report's details, or without one this system's details, go to the clipboard (printed by the
//! CLI) with the log's last lines ([`crate::app_log::tail`]). The app sends nothing itself: the
//! user pastes the details, reads them and submits. A panic in a thread does not end the
//! app, so the words are "Toolcrab hit an error", not "crashed".
//!
//! A report holds the version, OS and architecture, install kind, thread name, panic location,
//! the message through [`scrub`], a backtrace and the time; never user content (clipboard,
//! dictation text, config values, window titles). Only Rust panics are seen, not a crash inside
//! a C library.

use std::backtrace::Backtrace;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use toolcrab_update::install::Install;

pub mod agent_report;
pub mod view;

use crate::cli::{EXIT_COMMAND_ERROR, EXIT_OK};
use crate::doctor;

/// The folder of the reports, inside the state folder.
const FOLDER: &str = "crashes";
/// The first line of every report; a file without it is not ours.
const HEADER: &str = "Toolcrab hit an error";
/// How many reports [`prune`] keeps.
pub const KEEP: usize = 10;
/// The most characters [`scrub`] leaves in a message, its "…" included.
pub const MESSAGE_CAP: usize = 300;
const NEW_ISSUE: &str = "https://github.com/toolcrab/toolcrab/issues/new";
/// `.github/ISSUE_TEMPLATE/crash.yml` and `bug.yml`, the blank forms a report opens.
pub const CRASH_TEMPLATE: &str = "crash.yml";
pub const BUG_TEMPLATE: &str = "bug.yml";
/// The heading of the log's lines in the copied details.
const LOG_HEADING: &str = "Last log lines";

/// One report file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The file name without `.txt`: `<unix>-<pid>`, or `<unix>-<pid>-<n>` for the process's
    /// `n`-th error. What [`dismiss`] takes.
    pub id: String,
    pub path: PathBuf,
    /// When the error happened, in Unix seconds.
    pub time: u64,
    pub version: String,
    /// `macOS 15.1 (aarch64)`.
    pub os: String,
    /// `app bundle`, `AppImage`, … ([`install_word`]).
    pub install: String,
    pub thread: String,
    /// `crates/toolcrab/src/x.rs:12:5`, `unknown` when the panic had none.
    pub location: String,
    /// One line, through [`scrub`].
    pub message: String,
    /// Without the frames of the panic machinery, home folder as `~`.
    pub backtrace: String,
}

impl Report {
    /// The file's text; [`parse`] reads it back.
    pub fn text(&self) -> String {
        format!(
            "{HEADER}\nVersion: {}\nOS: {}\nInstall: {}\nThread: {}\nLocation: {}\nTime: {}\nMessage: {}\n\nBacktrace:\n{}\n",
            self.version,
            self.os,
            self.install,
            self.thread,
            self.location,
            utc(self.time),
            self.message,
            self.backtrace
        )
    }
}

/// Sets a panic hook that writes a report, then runs the hook that was set before (its printing
/// included). Writing never panics; when the folder cannot be made or written, no report is left
/// and nothing else changes.
pub fn install_hook() {
    if let Some(folder) = folder() {
        install_hook_in(folder);
    }
}

fn install_hook_in(folder: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if write_report(&folder, info).is_some() {
            WRITTEN.fetch_add(1, Ordering::Relaxed);
        }
        previous(info);
    }));
}

fn folder() -> Option<PathBuf> {
    toolcrab_platform::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join(FOLDER))
}

/// The reports, newest first; unreadable files and files that are not reports are left out.
pub fn pending() -> Vec<Report> {
    folder().map_or_else(Vec::new, |folder| pending_in(&folder))
}

/// Deletes the report `id`; an id that is no report's name is refused, a missing file is fine.
pub fn dismiss(id: &str) -> std::io::Result<()> {
    let folder = folder().ok_or_else(|| std::io::Error::other("no state folder"))?;
    dismiss_in(&folder, id)
}

/// The reports the app shows, kept rather than read at each draw; process-wide because the About
/// page's groups are built without `cx`.
struct Shown {
    reports: Vec<Report>,
    /// [`WRITTEN`] when `reports` were read.
    written: u64,
    /// The newest report's id when the About page last showed it.
    seen: Option<String>,
}

/// `None` until [`load`], so tests and command-line runs never read the real folder.
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
/// Reports the hook wrote in this process.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

fn shown_state() -> MutexGuard<'static, Option<Shown>> {
    SHOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads the reports for the app to show.
pub fn load() {
    let written = WRITTEN.load(Ordering::Relaxed);
    let reports = pending();
    let mut state = shown_state();
    let seen = state.take().and_then(|shown| shown.seen);
    *state = Some(Shown {
        reports,
        written,
        seen,
    });
}

/// The reports as last read, newest first, read again when the hook wrote one since; empty
/// before [`load`].
pub fn shown() -> Vec<Report> {
    let mut state = shown_state();
    let Some(shown) = state.as_mut() else {
        return Vec::new();
    };
    let written = WRITTEN.load(Ordering::Relaxed);
    if shown.written != written {
        shown.written = written;
        shown.reports = pending();
    }
    shown.reports.clone()
}

/// Marks the newest report as seen, so its attention item goes; true when that changed it.
pub fn see() -> bool {
    let Some(newest) = view::notice(&shown()).map(|notice| notice.newest.id) else {
        return false;
    };
    let mut state = shown_state();
    let Some(shown) = state.as_mut() else {
        return false;
    };
    let changed = shown.seen.as_deref() != Some(newest.as_str());
    shown.seen = Some(newest);
    changed
}

/// The attention items now ([`view::attention_items`]).
pub fn attention_items() -> Vec<toolcrab_ui::attention::Item> {
    let reports = shown();
    let seen = shown_state().as_ref().and_then(|shown| shown.seen.clone());
    view::attention_items(&reports, seen.as_deref())
}

/// Deletes every shown report, then reads the folder again, so a report whose file could not
/// be deleted stays shown. The error is the first failure.
pub fn dismiss_shown() -> std::io::Result<()> {
    let result = shown()
        .iter()
        .map(|report| dismiss(&report.id))
        .fold(Ok(()), Result::and);
    load();
    result
}

/// Deletes all but the newest [`KEEP`] reports.
pub fn prune() {
    if let Some(folder) = folder() {
        prune_in(&folder, KEEP);
    }
}

fn write_report(folder: &Path, info: &PanicHookInfo) -> Option<()> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    let home = std::env::home_dir().unwrap_or_default();
    let report = build(PanicFacts {
        message,
        location: info
            .location()
            .map(|at| (at.file(), at.line(), at.column())),
        thread: std::thread::current().name(),
        backtrace: &Backtrace::force_capture().to_string(),
        home: home.to_str().unwrap_or_default(),
        time,
        install: install_word(&crate::update::this_install()),
    });
    static ERRORS: AtomicU32 = AtomicU32::new(1);
    save(folder, &report, ERRORS.fetch_add(1, Ordering::Relaxed))
}

/// Writes `report` as the `n`-th error of this process; `None` when the folder cannot be made
/// or written.
fn save(folder: &Path, report: &Report, n: u32) -> Option<()> {
    let name = report_name(report.time, std::process::id(), n);
    toolcrab_core::write_atomically(&folder.join(name), report.text().as_bytes()).ok()
}

/// What a panic hook sees, for [`build`].
struct PanicFacts<'a> {
    message: &'a str,
    location: Option<(&'a str, u32, u32)>,
    thread: Option<&'a str>,
    backtrace: &'a str,
    home: &'a str,
    time: u64,
    install: &'static str,
}

/// The report of a panic, its `id` and `path` still empty.
fn build(facts: PanicFacts) -> Report {
    let home = facts.home;
    Report {
        id: String::new(),
        path: PathBuf::new(),
        time: facts.time,
        version: env!("CARGO_PKG_VERSION").into(),
        os: doctor::this_os_text(),
        install: facts.install.into(),
        thread: one_line(&scrub_paths(facts.thread.unwrap_or("<unnamed>"), home)),
        location: facts.location.map_or_else(
            || "unknown".into(),
            |(file, line, column)| {
                format!(
                    "{}:{line}:{column}",
                    one_line(&scrub_paths(&repo_relative(file), home))
                )
            },
        ),
        message: scrub(facts.message, home),
        backtrace: scrub_paths(&trim_frames(facts.backtrace), home),
    }
}

pub(crate) fn install_word(install: &Install) -> &'static str {
    match install {
        Install::WindowsInstaller => "Windows installer",
        Install::AppImage(_) => "AppImage",
        Install::Deb => "deb package",
        Install::MacApp(_) => "app bundle",
        Install::Unmanaged => "development or source build",
    }
}

/// The file name of the `n`-th error (from 1) of process `pid`, at `time`. A count, not a look
/// at the folder: threads that panic at once must not pick the same name.
fn report_name(time: u64, pid: u32, n: u32) -> String {
    match n {
        1 => format!("{time}-{pid}.txt"),
        n => format!("{time}-{pid}-{n}.txt"),
    }
}

/// `(unix, pid, n)` of a report file name, for the order; `None` for any other name.
fn order_key(file_name: &str) -> Option<(u64, u32, u32)> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let parts: Vec<&str> = file_name.strip_suffix(".txt")?.split('-').collect();
    if !parts.iter().all(|part| digits(part)) {
        return None;
    }
    match parts[..] {
        [time, pid] => Some((time.parse().ok()?, pid.parse().ok()?, 1)),
        [time, pid, n] => {
            Some((time.parse().ok()?, pid.parse().ok()?, n.parse().ok()?)).filter(|key| key.2 >= 2)
        }
        _ => None,
    }
}

/// The report files in `folder`, newest first, with their keys.
fn report_files(folder: &Path) -> Vec<((u64, u32, u32), PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| Some((order_key(entry.file_name().to_str()?)?, entry.path())))
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    files
}

fn pending_in(folder: &Path) -> Vec<Report> {
    report_files(folder)
        .into_iter()
        .filter_map(|((time, _, _), path)| {
            let id = path.file_stem()?.to_str()?.to_string();
            let text = std::fs::read_to_string(&path).ok()?;
            parse(id, path, time, &text)
        })
        .collect()
}

fn dismiss_in(folder: &Path, id: &str) -> std::io::Result<()> {
    let name = format!("{id}.txt");
    if order_key(&name).is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a report id",
        ));
    }
    match std::fs::remove_file(folder.join(name)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

fn prune_in(folder: &Path, keep: usize) {
    for (_, path) in report_files(folder).into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

/// Reads [`Report::text`] back; `None` when `text` is not a report.
fn parse(id: String, path: PathBuf, time: u64, text: &str) -> Option<Report> {
    let (head, backtrace) = text.split_once("\n\nBacktrace:\n")?;
    let mut lines = head.lines();
    if lines.next()? != HEADER {
        return None;
    }
    let fields: Vec<(&str, &str)> = lines.filter_map(|line| line.split_once(": ")).collect();
    let field = |key: &str| {
        fields
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
    };
    Some(Report {
        id,
        path,
        time,
        version: field("Version")?,
        os: field("OS").unwrap_or_default(),
        install: field("Install").unwrap_or_default(),
        thread: field("Thread").unwrap_or_default(),
        location: field("Location")?,
        message: field("Message")?,
        backtrace: backtrace.trim_end().to_string(),
    })
}

/// `2026-11-29 10:00:00 UTC`.
fn utc(time: u64) -> String {
    let (date, clock) = utc_parts(time);
    format!("{date} {clock} UTC")
}

/// `2026-11-29T10:00:00Z`.
pub fn utc_iso(time: u64) -> String {
    let (date, clock) = utc_parts(time);
    format!("{date}T{clock}Z")
}

/// `("2026-11-29", "10:00:00")` of `time` in Unix seconds.
fn utc_parts(time: u64) -> (String, String) {
    let seconds = i64::try_from(time).unwrap_or(i64::MAX);
    let (year, month, day) = toolcrab_core::calendar::civil_from_days(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!(
            "{:02}:{:02}:{:02}",
            of_day / 3600,
            of_day / 60 % 60,
            of_day % 60
        ),
    )
}

/// A panic message made safe to show and send. `home` is the user's home folder (empty: none).
///
/// In this order:
/// 1. Data a std message quotes is cut: an assertion's `left:` / `right:` values; the string
///    after "of `" or "slicing `" (str slicing errors quote the string): the message ends
///    "of `…`"; the value after "called `Result::…` on an `Err` value: " and a Debug value after
///    ": " that starts with a type name and ` {` or `(` (`expect` on a `Result`) shrink to that
///    type name and a `kind: X` field when it has one (`Os { kind: NotFound, … }`), and to "…"
///    when the value does not start with a name.
/// 2. Every double-quoted string (`"…"`) and one-character literal (`'…'`) left is emptied.
/// 3. Paths: `home` becomes `~` where a name does not go on after it (`/Users/al` stays in
///    `/Users/alice`); its last part, the user name, becomes `<user>` wherever it is a whole
///    path part (`/Volumes/x/Users/<user>/`). Both match without regard to case (a different
///    case is over-scrubbed, never leaked); a Windows home (`C:\…`) also matches `\` against `/`.
/// 4. Line breaks become spaces, and more than [`MESSAGE_CAP`] characters are cut to
///    one fewer and "…".
///
/// Plain text a panic formats in by itself (`panic!("{text}")`) stays beyond these rules.
pub fn scrub(text: &str, home: &str) -> String {
    cap(&scrub_uncapped(text, home), MESSAGE_CAP)
}

/// [`scrub`] without rule 4's cut, for a caller with a cap of its own.
pub fn scrub_uncapped(text: &str, home: &str) -> String {
    let text = blank_literals(&cut_payload(text));
    one_line(&scrub_paths(&text, home))
}

fn cut_payload(message: &str) -> String {
    let mut text = message
        .find("\n  left: ")
        .map_or(message, |at| &message[..at])
        .to_string();
    let quoted = ["of `", "slicing `"]
        .iter()
        .filter_map(|marker| Some((text.find(marker)?, *marker)))
        .min();
    if let Some((at, marker)) = quoted {
        text = format!("{}{marker}…`", &text[..at]);
    }
    let unwrapped = text
        .starts_with("called `Result::")
        .then(|| text.find("` value: "))
        .flatten()
        .map(|at| at + "` value: ".len());
    let debug = || {
        text.match_indices(": ")
            .map(|(at, _)| at + 2)
            .find(|&at| starts_debug_value(&text[at..]))
    };
    if let Some(at) = unwrapped.or_else(debug) {
        text = format!("{}{}", &text[..at], error_kind(&text[at..]));
    }
    text
}

/// The leading `Name`, `Name::Path` or `name` of `text`.
fn leading_name(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(text.len());
    &text[..end]
}

/// Whether `text` starts like `Name {` or `Name(`, a Debug value of a struct or enum.
fn starts_debug_value(text: &str) -> bool {
    let name = leading_name(text);
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && (text[name.len()..].starts_with(" {") || text[name.len()..].starts_with('('))
}

fn error_kind(value: &str) -> String {
    let name = leading_name(value.trim_start());
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return "…".into();
    }
    let kind = value
        .find("kind: ")
        .map(|at| leading_name(&value[at + "kind: ".len()..]))
        .filter(|kind| !kind.is_empty());
    match kind {
        Some(kind) => format!("{name} {{ kind: {kind}, … }}"),
        None if value.trim() == name => name.to_string(),
        None => format!("{name} …"),
    }
}

/// `"…"` for each double-quoted string (escapes followed; an open one runs to the end) and
/// `'…'` for each character literal.
fn blank_literals(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c == '"' {
            at += 1;
            while at < chars.len() && chars[at] != '"' {
                at += if chars[at] == '\\' { 2 } else { 1 };
            }
            out.push_str("\"…\"");
            at += 1;
            continue;
        }
        if c == '\'' {
            let end = match chars.get(at + 1) {
                Some('\\') => (at + 2..chars.len().min(at + 12)).find(|&i| chars[i] == '\''),
                Some(&next) if next != '\'' => (chars.get(at + 2) == Some(&'\'')).then_some(at + 2),
                _ => None,
            };
            if let Some(end) = end {
                out.push_str("'…'");
                at = end + 1;
                continue;
            }
        }
        out.push(c);
        at += 1;
    }
    out
}

fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// `home` as `~` and the user name as `<user>` (rule 3 of [`scrub`]).
fn scrub_paths(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(is_separator);
    let Some((_, user)) = home.rsplit_once(is_separator) else {
        return text.to_string();
    };
    if user.is_empty() {
        return text.to_string();
    }
    let windows = home.contains('\\') || home.chars().nth(1) == Some(':');
    let text = replace_whole(text, home, "~", windows, |before| {
        !before.is_some_and(|c| is_name_char(c) || is_separator(c))
    });
    replace_whole(&text, user, "<user>", windows, |before| {
        before.is_some_and(is_separator)
    })
}

/// `text` with `pattern` replaced where `before_ok` takes the character before it and no name
/// character follows it.
fn replace_whole(
    text: &str,
    pattern: &str,
    with: &str,
    windows: bool,
    before_ok: impl Fn(Option<char>) -> bool,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if before_ok(before)
            && let Some(len) = match_len(rest, pattern, windows)
            && !rest[len..].chars().next().is_some_and(is_name_char)
        {
            out.push_str(with);
            before = pattern.chars().last();
            rest = &rest[len..];
            continue;
        }
        out.push(c);
        before = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The byte length of the start of `text` that matches `pattern`.
fn match_len(text: &str, pattern: &str, windows: bool) -> Option<usize> {
    let mut chars = text.char_indices();
    for expected in pattern.chars() {
        let (_, c) = chars.next()?;
        let same = c.to_lowercase().eq(expected.to_lowercase())
            || windows && is_separator(c) && is_separator(expected);
        if !same {
            return None;
        }
    }
    Some(chars.next().map_or(text.len(), |(at, _)| at))
}

fn one_line(text: &str) -> String {
    text.split(['\r', '\n'])
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` cut to `max` characters, the last one "…" when it was longer.
pub fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A source path as in the repository it comes from: the workspace's `crates/…`, a crate from
/// crates.io as `serde-1.0.0/src/…`, a git dependency as `<checkout>/crates/…`, the standard
/// library as `library/…`; `/` as the separator.
fn repo_relative(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path).to_string();
    let after = |marker: &str, skip: usize| {
        let at = path.find(marker)? + marker.len();
        let mut parts = path[at..].splitn(skip + 1, '/');
        let skipped: Vec<&str> = parts.by_ref().take(skip).collect();
        Some((skipped, parts.next()?.to_string()))
    };
    if let Some((_, rest)) = after(".cargo/registry/src/", 1) {
        return rest;
    }
    if let Some((skipped, rest)) = after(".cargo/git/checkouts/", 2) {
        return format!("{}/{rest}", skipped[0]);
    }
    if let Some((_, rest)) = after("/rustc/", 1) {
        return rest;
    }
    match path.find("/crates/") {
        Some(at) if path.starts_with('/') || path.chars().nth(1) == Some(':') => {
            path[at + 1..].to_string()
        }
        _ => path,
    }
}

/// The backtrace without the frames above the panicking function (the hook, the panic
/// machinery) and below the thread's or `main`'s start; source paths [`repo_relative`].
fn trim_frames(backtrace: &str) -> String {
    let mut frames: Vec<Vec<String>> = Vec::new();
    for line in backtrace.lines() {
        let line = match line.trim_start().strip_prefix("at ") {
            Some(path) => format!(
                "{}at {}",
                &line[..line.len() - line.trim_start().len()],
                repo_relative(path)
            ),
            None => line.to_string(),
        };
        match frames.last_mut() {
            Some(frame) if frame_name(&line).is_none() => frame.push(line),
            _ => frames.push(vec![line]),
        }
    }
    let name = |frame: &Vec<String>| {
        frame
            .first()
            .and_then(|line| frame_name(line))
            .unwrap_or_default()
            .to_string()
    };
    let machinery = |frame: &Vec<String>| is_machinery(&name(frame));
    let start = frames.iter().position(machinery).map_or(0, |first| {
        first + frames[first..].iter().take_while(|f| machinery(f)).count()
    });
    let end = frames[start..]
        .iter()
        .position(|frame| name(frame).contains("__rust_begin_short_backtrace"))
        .map_or(frames.len(), |at| start + at);
    frames[start..end]
        .iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

/// The function of a frame's first line (`  12: name`).
fn frame_name(line: &str) -> Option<&str> {
    let (number, name) = line.trim_start().split_once(": ")?;
    (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())).then_some(name)
}

fn is_machinery(name: &str) -> bool {
    name.starts_with("std::panicking::")
        || name.starts_with("core::panicking::")
        || name.contains("rust_begin_unwind")
        || name.contains("__rust_end_short_backtrace")
        || [
            "core::result::unwrap_failed",
            "core::option::unwrap_failed",
            "core::option::expect_failed",
        ]
        .contains(&name)
}

/// A report to file: the blank issue form to open and the details the user pastes into it.
/// Nothing of the details is in the link, so nothing leaves the computer before the user has
/// read them and pressed Submit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filing {
    pub url: String,
    pub details: String,
}

impl Filing {
    /// Copies the details to the clipboard, then opens the form in the browser.
    pub fn file(&self, cx: &mut gpui::App) -> anyhow::Result<()> {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(self.details.clone()));
        toolcrab_platform::open_url(&self.url)
    }
}

/// The blank new-issue form `template`.
pub fn form_url(template: &str) -> String {
    format!("{NEW_ISSUE}?template={template}")
}

/// The `crash.yml` filing for `report`, with the lines of `log`.
pub fn issue_filing(report: &Report, log: &str) -> Filing {
    let title = format!("Error: {}", cap(&report.message, 80));
    let environment = format!("OS: {}\nInstall: {}", report.os, report.install);
    let error = format!(
        "Thread: {}\nLocation: {}\nTime: {}\nMessage: {}",
        report.thread,
        report.location,
        utc(report.time),
        report.message
    );
    Filing {
        url: form_url(CRASH_TEMPLATE),
        details: details(
            &[
                ("Title", &title),
                ("Version", &report.version),
                ("Environment", &environment),
                ("Error", &error),
                ("Backtrace", &report.backtrace),
            ],
            log,
        ),
    }
}

/// The `bug.yml` filing with `before` (heading, text), then `environment`
/// ([`doctor::summary`]), then the lines of `log`.
pub fn bug_filing(before: &[(&str, &str)], environment: &str, log: &str) -> Filing {
    let mut sections = before.to_vec();
    sections.push(("Environment", environment));
    Filing {
        url: form_url(BUG_TEMPLATE),
        details: details(&sections, log),
    }
}

/// The bug filing with this system's details (`app` as given) and the log's last lines.
pub fn bug_page(app: doctor::AppState) -> Filing {
    let summary = doctor::summary(&doctor::facts(app));
    bug_filing(&[], &summary, &crate::app_log::tail())
}

/// Text to paste into an issue form: each non-blank section under `### <heading>`, then the
/// non-blank lines of `log` under [`LOG_HEADING`].
fn details(sections: &[(&str, &str)], log: &str) -> String {
    let lines: Vec<&str> = log.lines().filter(|line| !line.trim().is_empty()).collect();
    let log = lines.join("\n");
    sections
        .iter()
        .copied()
        .chain((!lines.is_empty()).then_some((LOG_HEADING, log.as_str())))
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(heading, text)| format!("### {heading}\n\n{}\n", text.trim_end()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Percent-encoding of `text` as UTF-8, all but `A-Z a-z 0-9 - . _ ~` escaped.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `toolcrab report [--print]`: prints the details of the newest report, or this system's when
/// there is none, and opens the empty issue form for them (`--print`: prints its link).
pub fn run_cli(print: bool) -> i32 {
    let newest = pending().into_iter().next();
    let filing = match &newest {
        Some(report) => issue_filing(report, &crate::app_log::tail()),
        None => bug_page(doctor::app_state()),
    };
    if let Err(code) = crate::cli::print_text(&format!("{}\n", filing.details)) {
        return code;
    }
    if print {
        return crate::cli::print_text(&format!("Issue form:\n{}\n", filing.url))
            .err()
            .unwrap_or(EXIT_OK);
    }
    if let Err(error) = toolcrab_platform::open_url(&filing.url) {
        eprintln!(
            "toolcrab: cannot open the browser ({error:#}); open this form:\n{}",
            filing.url
        );
        return EXIT_COMMAND_ERROR;
    }
    let what = match &newest {
        Some(report) => format!("the error of {}", utc(report.time)),
        None => "this system".to_string(),
    };
    crate::cli::print_text(&format!(
        "Opened an empty issue form; nothing was sent. Copy the details of {what} above into its \
         Details field, read them and remove anything private, then submit.\n"
    ))
    .err()
    .unwrap_or(EXIT_OK)
}

#[cfg(test)]
mod tests;
