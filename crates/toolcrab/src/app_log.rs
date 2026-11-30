//! The app's log: a `log::Log` sink that writes `<state>/log/toolcrab.log` and mirrors every
//! line to stderr. Past `CAP` bytes the file becomes `toolcrab.log.1` (the older one goes) and a
//! new one starts. Each line is `2026-11-30T12:34:56Z LEVEL target: message`, every message line
//! through `crash::scrub`; continuation lines of a message are indented.
//!
//! Levels: Toolcrab's own targets from `Info`, others (GPUI, libraries) from `Warn`.
//! `TOOLCRAB_LOG=debug|trace` lowers Toolcrab's threshold; a `TOOLCRAB_DEBUG_*=1` switch lowers it
//! to `Debug`, so the output it gates comes through. Messages never carry user content
//! (clipboard, dictation, typed text, config values, window titles, tokens).

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::crash;

/// The log's folder, inside the state folder.
const FOLDER: &str = "log";
pub const FILE: &str = "toolcrab.log";
/// The file before the last rotation.
pub const OLD: &str = "toolcrab.log.1";
/// The size in bytes the file does not pass, but for a single line longer than this.
pub const CAP: u64 = 1024 * 1024;
/// The environment variable of Toolcrab's own threshold.
pub const ENV: &str = "TOOLCRAB_LOG";
/// How much of the end of the log `tail` reads, in bytes.
pub const TAIL_BYTES: usize = 16 * 1024;
/// The most lines `tail` gives.
pub const TAIL_LINES: usize = 100;

/// `<state>/log`; `None` without a home folder.
pub fn folder() -> Option<PathBuf> {
    toolcrab_platform::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join(FOLDER))
}

/// The log file's path.
pub fn path() -> Option<PathBuf> {
    folder().map(|folder| folder.join(FILE))
}

/// Installs the sink with the file, for the app and `toolcrab mcp`; stderr only when there is no
/// state folder.
pub fn init_file() {
    install(folder());
}

/// Logs where a run starts: version, OS and install kind, `mcp` for `toolcrab mcp`.
pub fn log_start(mcp: bool) {
    log::info!(
        "{}",
        start_line(
            mcp,
            env!("CARGO_PKG_VERSION"),
            &crate::doctor::this_os_text(),
            crash::install_word(&crate::update::this_install()),
        )
    );
}

/// `Toolcrab 0.1.2 started (macOS 15.1 (aarch64), app bundle)`; `MCP server started` for `mcp`.
pub fn start_line(mcp: bool, version: &str, os: &str, install: &str) -> String {
    let what = if mcp { "MCP server started" } else { "started" };
    format!("Toolcrab {version} {what} ({os}, {install})")
}

/// Installs the sink without the file, for one-shot commands.
pub fn init_stderr() {
    install(None);
}

fn install(folder: Option<PathBuf>) {
    let own = own_threshold(
        std::env::var(ENV).ok().as_deref(),
        debug_switch_on(std::env::vars_os()),
    );
    let sink = Sink {
        own,
        folder,
        home: std::env::home_dir()
            .and_then(|home| home.to_str().map(str::to_string))
            .unwrap_or_default(),
        file: Mutex::new(()),
    };
    if log::set_boxed_logger(Box::new(sink)).is_ok() {
        log::set_max_level(own);
    }
}

struct Sink {
    own: LevelFilter,
    /// `None`: stderr only.
    folder: Option<PathBuf>,
    home: String,
    /// One writer at a time, so a rotation never splits a line.
    file: Mutex<()>,
}

impl Log for Sink {
    fn enabled(&self, metadata: &Metadata) -> bool {
        accepts(metadata.target(), metadata.level(), self.own)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        let _ = writeln!(
            std::io::stderr().lock(),
            "{}",
            stderr_line(record.target(), &message)
        );
        let Some(folder) = &self.folder else {
            return;
        };
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let text = line(time, record.level(), record.target(), &message, &self.home);
        let _guard = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = write_line(folder, &text, CAP);
    }

    fn flush(&self) {}
}

/// Whether `target` is one of the workspace's crates.
fn is_own(target: &str) -> bool {
    target.starts_with("toolcrab") || target.starts_with("pulse_native")
}

/// Whether a record of `level` from `target` is kept: Toolcrab's from `own`, others from `Warn`.
pub fn accepts(target: &str, level: Level, own: LevelFilter) -> bool {
    let threshold = if is_own(target) {
        own
    } else {
        LevelFilter::Warn
    };
    level <= threshold
}

/// Toolcrab's threshold: `Info`, lowered by `env` (`debug`, `trace`, any case) and to `Debug` by a
/// debug switch; any other `env` keeps `Info`.
pub fn own_threshold(env: Option<&str>, debug_switch: bool) -> LevelFilter {
    let from_env = match env.map(str::to_ascii_lowercase).as_deref() {
        Some("trace") => LevelFilter::Trace,
        Some("debug") => LevelFilter::Debug,
        _ => LevelFilter::Info,
    };
    if debug_switch {
        from_env.max(LevelFilter::Debug)
    } else {
        from_env
    }
}

/// Whether one of `vars` is a `TOOLCRAB_DEBUG_*` switch set to `1`.
fn debug_switch_on(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> bool {
    vars.into_iter().any(|(name, value)| {
        name.to_str()
            .is_some_and(|name| name.starts_with("TOOLCRAB_DEBUG_"))
            && value == "1"
    })
}

/// The terminal's line: `toolcrab: message` for Toolcrab's records, with the target for others.
fn stderr_line(target: &str, message: &str) -> String {
    if is_own(target) {
        format!("toolcrab: {message}")
    } else {
        format!("toolcrab: {target}: {message}")
    }
}

/// The file's text of one record at `time` (Unix seconds), `\n` ended: each line of `message`
/// through `crash::scrub` with `home`, empty lines dropped, the lines after the first indented.
pub fn line(time: u64, level: Level, target: &str, message: &str, home: &str) -> String {
    let mut lines = message
        .lines()
        .map(|line| crash::scrub(line, home))
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    let mut text = format!("{} {level} {target}: {first}\n", crash::utc_iso(time));
    for line in lines {
        text += "    ";
        text += &line;
        text += "\n";
    }
    text
}

/// Whether a file of `size` bytes is renamed before `len` more go in: when they would pass
/// `cap`, unless it is empty (a line longer than `cap` goes into a file of its own).
pub fn rotates(size: u64, len: u64, cap: u64) -> bool {
    size > 0 && size.saturating_add(len) > cap
}

/// Appends `text` to `folder/FILE` in one write, renaming the file to `OLD` first when
/// `rotates` says so.
fn write_line(folder: &Path, text: &str, cap: u64) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let path = folder.join(FILE);
    let size = std::fs::metadata(&path).map_or(0, |metadata| metadata.len());
    if rotates(size, text.len() as u64, cap) {
        // Another process holding the file may refuse it; the line then goes on the old file.
        let _ = std::fs::rename(&path, folder.join(OLD));
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(text.as_bytes())?;
    file.flush()
}

/// The last `TAIL_LINES` whole lines of the log, at most `TAIL_BYTES`; empty without a log.
pub fn tail() -> String {
    folder().map_or_else(String::new, |folder| {
        tail_in(&folder, TAIL_BYTES, TAIL_LINES)
    })
}

/// Whether the log has a byte in it, without reading it.
pub fn has_lines() -> bool {
    folder().is_some_and(|folder| has_lines_in(&folder))
}

fn has_lines_in(folder: &Path) -> bool {
    [FILE, OLD]
        .iter()
        .any(|name| std::fs::metadata(folder.join(name)).is_ok_and(|metadata| metadata.len() > 0))
}

/// The last whole lines in at most `max` bytes of `folder/OLD` then `folder/FILE`, at most
/// `lines` of them, invalid UTF-8 replaced, without the final line break.
pub fn tail_in(folder: &Path, max: usize, lines: usize) -> String {
    let (mut bytes, mut whole) = read_end(&folder.join(FILE), max);
    if whole && bytes.len() < max {
        let (mut old, old_whole) = read_end(&folder.join(OLD), max - bytes.len());
        old.append(&mut bytes);
        (bytes, whole) = (old, old_whole);
    }
    let text = String::from_utf8_lossy(&bytes);
    let text = if whole {
        &text[..]
    } else {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    };
    let text = text.trim_end_matches('\n');
    let Some(before) = lines.checked_sub(1) else {
        return String::new();
    };
    let start = text
        .rmatch_indices('\n')
        .nth(before)
        .map_or(0, |(at, _)| at + 1);
    text[start..].to_string()
}

/// The whole of `path` when it has at most `max` bytes (`true`), else its last `max` bytes after
/// the one before them (`false`), so a cut through the first line break starts a whole line. A
/// missing or unreadable file is empty and whole.
fn read_end(path: &Path, max: usize) -> (Vec<u8>, bool) {
    let read = || -> std::io::Result<(Vec<u8>, bool)> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        let whole = len <= max as u64;
        let start = if whole { 0 } else { len - max as u64 - 1 };
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok((bytes, whole))
    };
    read().unwrap_or((Vec::new(), true))
}

#[cfg(test)]
mod tests {
    use toolcrab_core::testing::TempDir;

    use super::*;

    const HOME: &str = "/Users/alice";

    #[test]
    fn the_start_line_names_the_version_os_and_install_of_the_app_and_the_mcp_server() {
        assert_eq!(
            start_line(false, "0.1.2", "macOS 15.1 (aarch64)", "app bundle"),
            "Toolcrab 0.1.2 started (macOS 15.1 (aarch64), app bundle)"
        );
        assert_eq!(
            start_line(true, "0.1.2", "Linux unknown (x86_64)", "deb package"),
            "Toolcrab 0.1.2 MCP server started (Linux unknown (x86_64), deb package)"
        );
    }

    #[test]
    fn a_line_has_the_utc_time_level_and_target_and_keeps_its_lines_indented() {
        let text = line(
            1_000_000_000,
            Level::Warn,
            "toolcrab::tray",
            "first\nsecond\n\nthird",
            "",
        );
        assert_eq!(
            text,
            "2001-09-09T01:46:40Z WARN toolcrab::tray: first\n    second\n    third\n"
        );
        assert_eq!(
            line(0, Level::Info, "gpui", "", ""),
            "1970-01-01T00:00:00Z INFO gpui: \n"
        );
    }

    #[test]
    fn every_message_line_is_scrubbed() {
        let text = line(
            0,
            Level::Error,
            "toolcrab",
            "cannot read /Users/alice/x.toml: \"secret\"\nat /Volumes/b/Users/alice/y",
            HOME,
        );
        assert!(
            !text.contains("alice") && !text.contains("secret"),
            "{text}"
        );
        assert!(text.contains("cannot read ~/x.toml: \"…\""), "{text}");
        assert!(
            text.contains("\n    at /Volumes/b/Users/<user>/y\n"),
            "{text}"
        );
        let long = line(0, Level::Info, "toolcrab", &"a".repeat(1000), "");
        assert!(long.trim_end().ends_with('…'));
    }

    #[test]
    fn own_targets_log_from_info_and_others_from_warn() {
        let info = LevelFilter::Info;
        for own in [
            "toolcrab",
            "toolcrab::tray",
            "toolcrab_clipboard::store",
            "pulse_native",
        ] {
            assert!(accepts(own, Level::Info, info), "{own}");
            assert!(accepts(own, Level::Error, info), "{own}");
            assert!(!accepts(own, Level::Debug, info), "{own}");
        }
        for foreign in ["gpui", "gpui::window", "wgpu_core", "naga", ""] {
            assert!(accepts(foreign, Level::Warn, info), "{foreign}");
            assert!(accepts(foreign, Level::Error, info), "{foreign}");
            assert!(!accepts(foreign, Level::Info, info), "{foreign}");
            assert!(
                !accepts(foreign, Level::Debug, LevelFilter::Trace),
                "a lower own threshold leaves {foreign} at Warn"
            );
        }
        assert!(accepts("toolcrab", Level::Trace, LevelFilter::Trace));
    }

    #[test]
    fn the_environment_lowers_only_toolcrabs_threshold() {
        assert_eq!(own_threshold(None, false), LevelFilter::Info);
        assert_eq!(own_threshold(Some("debug"), false), LevelFilter::Debug);
        assert_eq!(own_threshold(Some("TRACE"), false), LevelFilter::Trace);
        for kept in ["", "info", "warn", "off", "verbose"] {
            assert_eq!(
                own_threshold(Some(kept), false),
                LevelFilter::Info,
                "{kept}"
            );
        }
        assert_eq!(own_threshold(None, true), LevelFilter::Debug);
        assert_eq!(
            own_threshold(Some("trace"), true),
            LevelFilter::Trace,
            "a debug switch never raises the threshold"
        );
        let var = |name: &str, value: &str| (name.into(), value.into());
        assert!(debug_switch_on([var("TOOLCRAB_DEBUG_TIMING", "1")]));
        assert!(!debug_switch_on([var("TOOLCRAB_DEBUG_TIMING", "0")]));
        assert!(!debug_switch_on([
            var("TOOLCRAB_LOG", "1"),
            var("DEBUG_X", "1")
        ]));
    }

    #[test]
    fn the_terminal_line_keeps_the_toolcrab_prefix() {
        assert_eq!(
            stderr_line("toolcrab::tray", "no tray"),
            "toolcrab: no tray"
        );
        assert_eq!(stderr_line("gpui", "lost"), "toolcrab: gpui: lost");
    }

    #[test]
    fn the_file_rotates_only_when_a_line_would_pass_the_cap() {
        assert!(!rotates(90, 10, 100), "exactly at the cap");
        assert!(!rotates(89, 10, 100), "just under");
        assert!(rotates(91, 10, 100), "just over");
        assert!(!rotates(0, 500, 100), "a long line into an empty file");
        assert!(rotates(1, 500, 100), "a long line after others");
        assert!(rotates(u64::MAX, 1, 100));
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    #[test]
    fn a_full_file_becomes_the_old_one_replacing_it() {
        let dir = TempDir::new("app-log-rotate");
        let folder = dir.join("log");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(OLD), "oldest\n").unwrap();
        write_line(&folder, "12345\n", 12).unwrap();
        write_line(&folder, "abcde\n", 12).unwrap();
        assert_eq!(read(&folder, FILE), "12345\nabcde\n", "exactly at the cap");
        assert_eq!(read(&folder, OLD), "oldest\n");
        write_line(&folder, "x\n", 12).unwrap();
        assert_eq!(read(&folder, FILE), "x\n");
        assert_eq!(
            read(&folder, OLD),
            "12345\nabcde\n",
            "the old file was replaced"
        );
        let long = "y".repeat(40) + "\n";
        write_line(&folder, &long, 12).unwrap();
        assert_eq!(
            read(&folder, FILE),
            long,
            "a line over the cap stands alone"
        );
        assert_eq!(read(&folder, OLD), "x\n");
    }

    #[test]
    fn the_folder_is_made_when_missing() {
        let dir = TempDir::new("app-log-new");
        let folder = dir.join("state").join("log");
        write_line(&folder, "one\n", CAP).unwrap();
        assert_eq!(read(&folder, FILE), "one\n");
    }

    #[test]
    fn the_tail_of_a_missing_or_empty_log_is_empty() {
        let dir = TempDir::new("app-log-tail-empty");
        assert_eq!(tail_in(&dir.join("none"), 100, 10), "");
        std::fs::write(dir.join(FILE), "").unwrap();
        assert_eq!(tail_in(&dir, 100, usize::MAX), "");
        assert_eq!(tail_in(&dir, 0, usize::MAX), "");
    }

    #[test]
    fn the_tail_keeps_whole_lines_and_reaches_into_the_old_file() {
        let dir = TempDir::new("app-log-tail");
        std::fs::write(dir.join(FILE), "c\nd\n").unwrap();
        assert_eq!(tail_in(&dir, 100, usize::MAX), "c\nd", "the whole file");
        assert_eq!(
            tail_in(&dir, 3, usize::MAX),
            "d",
            "a cut first line is dropped"
        );
        std::fs::write(dir.join(OLD), "a\nb\n").unwrap();
        assert_eq!(tail_in(&dir, 100, usize::MAX), "a\nb\nc\nd");
        assert_eq!(
            tail_in(&dir, 6, usize::MAX),
            "b\nc\nd",
            "cut inside the old file"
        );
        assert_eq!(
            tail_in(&dir, 4, usize::MAX),
            "c\nd",
            "the new file alone fills it"
        );
    }

    #[test]
    fn the_tail_keeps_at_most_the_newest_lines_asked_for() {
        let dir = TempDir::new("app-log-tail-lines");
        std::fs::write(dir.join(OLD), "a\nb\n").unwrap();
        std::fs::write(dir.join(FILE), "c\nd\ne\n").unwrap();
        let all = usize::MAX;
        assert_eq!(tail_in(&dir, all, 5), "a\nb\nc\nd\ne", "exactly as many");
        assert_eq!(
            tail_in(&dir, all, 6),
            "a\nb\nc\nd\ne",
            "more than there are"
        );
        assert_eq!(tail_in(&dir, all, 4), "b\nc\nd\ne", "one fewer");
        assert_eq!(tail_in(&dir, all, 3), "c\nd\ne", "the new file alone");
        assert_eq!(tail_in(&dir, all, 1), "e");
        assert_eq!(tail_in(&dir, all, 0), "");
        assert_eq!(
            tail_in(&dir, 5, 100),
            "d\ne",
            "the byte cap wins over the lines"
        );
    }

    #[test]
    fn the_byte_cap_keeps_a_line_that_fits_exactly_and_drops_one_a_byte_over() {
        let dir = TempDir::new("app-log-tail-cap");
        std::fs::write(dir.join(FILE), "1234\nabcd\n").unwrap();
        assert_eq!(
            tail_in(&dir, 10, 100),
            "1234\nabcd",
            "the whole file at the cap"
        );
        assert_eq!(
            tail_in(&dir, 9, 100),
            "abcd",
            "one byte short drops the first line"
        );
        assert_eq!(
            tail_in(&dir, 5, 100),
            "abcd",
            "the last line with its break"
        );
        assert_eq!(tail_in(&dir, 4, 100), "", "the last line a byte over");
        std::fs::write(dir.join(FILE), "\u{1F980}x\n\u{e9}\u{e9}\n").unwrap();
        for max in 1..=10 {
            let tail = tail_in(&dir, max, 100);
            assert!(!tail.contains('\u{FFFD}'), "{max}: {tail:?}");
            assert!(tail.len() <= max, "{max}: {tail:?}");
        }
        assert_eq!(
            tail_in(&dir, 6, 100),
            "\u{e9}\u{e9}",
            "a cut inside the crab"
        );
        assert_eq!(tail_in(&dir, 11, 100), "\u{1F980}x\n\u{e9}\u{e9}");
    }

    #[test]
    fn a_log_has_lines_when_either_file_has_a_byte() {
        let dir = TempDir::new("app-log-has-lines");
        assert!(!has_lines_in(&dir.join("none")), "no folder");
        assert!(!has_lines_in(&dir), "no files");
        std::fs::write(dir.join(FILE), "").unwrap();
        assert!(!has_lines_in(&dir), "an empty file");
        std::fs::write(dir.join(OLD), "a\n").unwrap();
        assert!(has_lines_in(&dir), "the old file alone");
        std::fs::remove_file(dir.join(OLD)).unwrap();
        std::fs::write(dir.join(FILE), "\n").unwrap();
        assert!(has_lines_in(&dir));
    }

    #[test]
    fn the_tail_of_a_huge_file_is_its_end_and_reads_bad_bytes() {
        let dir = TempDir::new("app-log-tail-huge");
        let mut text: Vec<u8> = "line\n".repeat(100_000).into_bytes();
        text.extend_from_slice(b"bad \xFF\xFE byte\nlast\n");
        std::fs::write(dir.join(FILE), &text).unwrap();
        let tail = tail_in(&dir, TAIL_BYTES, usize::MAX);
        assert!(tail.len() <= TAIL_BYTES + 8, "{}", tail.len());
        assert!(
            tail.ends_with("bad \u{FFFD}\u{FFFD} byte\nlast"),
            "{tail:?}"
        );
        assert!(tail.starts_with("line\n"));
        std::fs::write(dir.join(FILE), "x".repeat(1000)).unwrap();
        assert_eq!(
            tail_in(&dir, 10, usize::MAX),
            "",
            "one line longer than the tail"
        );
        std::fs::write(dir.join(FILE), "\u{e9}\u{e9}\n\u{e9}\n").unwrap();
        assert_eq!(
            tail_in(&dir, 4, usize::MAX),
            "\u{e9}",
            "a cut inside a character"
        );
    }
}
