//! The app's log: a `log::Log` sink that writes `<state>/log/toolcrab.log` and mirrors every
//! line to stderr. Past `CAP` bytes the file becomes `toolcrab.log.1` (the older one goes) and a
//! new one starts. Each line is `2026-11-30T12:34:56Z LEVEL [thread] target: message (file.rs:12)`
//! (the thread when it is named and not `main`, the call site on warnings and errors), every
//! message line through `crash::scrub_uncapped`, cargo registry paths shortened, cut at
//! `LINE_CAP` characters; continuation lines of a message are indented.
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
/// The most characters of one message line in the file.
pub const LINE_CAP: usize = 2000;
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

/// Logs what the app started with: running features, tray, language, screens and permissions.
pub fn log_session(cx: &gpui::App) {
    let features: Vec<&str> = cx
        .global::<crate::features::Features>()
        .0
        .features()
        .into_iter()
        .filter(|feature| feature.running)
        .map(|feature| feature.id)
        .collect();
    log::info!(
        "{}",
        session_line(
            &features,
            crate::tray::has_icon(cx),
            &toolcrab_ui::i18n::locale(),
            cx.displays().len(),
        )
    );
    let permissions: Vec<(&str, toolcrab_platform::Permission)> = crate::permissions::entries(cx)
        .into_iter()
        .map(|entry| (entry.need.id(), entry.state))
        .collect();
    log::info!("{}", permissions_line(&permissions));
    log::info!(
        "{}",
        capabilities_line(&toolcrab_platform::capabilities().entries())
    );
}

/// `capabilities: absent color_pick, per_app_volume; limited tray (platform.limited.x)`: what
/// this session lacks.
pub fn capabilities_line(entries: &[(&str, toolcrab_platform::Support)]) -> String {
    use toolcrab_platform::Support;
    let absent: Vec<&str> = entries
        .iter()
        .filter(|(_, support)| *support == Support::Absent)
        .map(|(name, _)| *name)
        .collect();
    let limited: Vec<String> = entries
        .iter()
        .filter_map(|(name, support)| match support {
            Support::Limited(why) => Some(format!("{name} ({why})")),
            _ => None,
        })
        .collect();
    let mut parts = Vec::new();
    if !absent.is_empty() {
        parts.push(format!("absent {}", absent.join(", ")));
    }
    if !limited.is_empty() {
        parts.push(format!("limited {}", limited.join(", ")));
    }
    if parts.is_empty() {
        "capabilities: all available".to_string()
    } else {
        format!("capabilities: {}", parts.join("; "))
    }
}

/// `features clipboard, audio; tray icon; language uk; 2 screens`.
pub fn session_line(features: &[&str], tray: bool, language: &str, screens: usize) -> String {
    let features = if features.is_empty() {
        "none".to_string()
    } else {
        features.join(", ")
    };
    let tray = if tray { "tray icon" } else { "no tray icon" };
    let screens = match screens {
        1 => "1 screen".to_string(),
        count => format!("{count} screens"),
    };
    format!("features {features}; {tray}; language {language}; {screens}")
}

/// `permissions: accessibility granted, microphone missing`; one this OS does not ask for is
/// left out.
pub fn permissions_line(permissions: &[(&str, toolcrab_platform::Permission)]) -> String {
    use toolcrab_platform::Permission;
    let states: Vec<String> = permissions
        .iter()
        .filter_map(|(name, state)| match state {
            Permission::NotNeeded => None,
            Permission::Granted => Some(format!("{name} granted")),
            Permission::Missing { .. } => Some(format!("{name} missing")),
        })
        .collect();
    if states.is_empty() {
        "permissions: none asked on this OS".to_string()
    } else {
        format!("permissions: {}", states.join(", "))
    }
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
    let (home, identity) = user_identity();
    let sink = Sink {
        own,
        folder,
        home,
        identity,
        file: Mutex::new(()),
    };
    if log::set_boxed_logger(Box::new(sink)).is_ok() {
        log::set_max_level(own);
    }
}

/// The home folder ("" when unknown) and the user's names (`identity_words`) the log hides.
pub fn user_identity() -> (String, Vec<String>) {
    let home = std::env::home_dir()
        .and_then(|home| home.to_str().map(str::to_string))
        .unwrap_or_default();
    let identity = identity_words(
        &home,
        toolcrab_platform::user_name().as_deref(),
        toolcrab_platform::user_full_name().as_deref(),
    );
    (home, identity)
}

struct Sink {
    own: LevelFilter,
    /// `None`: stderr only.
    folder: Option<PathBuf>,
    home: String,
    /// The user's names (`identity_words`), never written.
    identity: Vec<String>,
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
        let target = target_of(record.target(), record.module_path(), record.file());
        let _ = writeln!(
            std::io::stderr().lock(),
            "{}",
            stderr_line(target, &message)
        );
        let Some(folder) = &self.folder else {
            return;
        };
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let thread = std::thread::current();
        let origin = Origin {
            target,
            thread: thread_label(thread.name()),
            site: call_site(record.level(), record.file(), record.line()),
        };
        let text = line(
            time,
            record.level(),
            &origin,
            &message,
            &self.home,
            &self.identity,
        );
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

/// Where a record comes from.
pub struct Origin<'a> {
    pub target: &'a str,
    /// The thread's name, `None` for `main` and an unnamed thread (`thread_label`).
    pub thread: Option<&'a str>,
    /// The call site's file name and line (`call_site`).
    pub site: Option<(&'a str, u32)>,
}

/// The record's target; when it is empty its module path, else its file name, else `-`.
pub fn target_of<'a>(target: &'a str, module: Option<&'a str>, file: Option<&'a str>) -> &'a str {
    [Some(target), module, file.map(file_name)]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .unwrap_or("-")
}

/// A thread's name for the line: `None` for `main` and an unnamed thread.
pub fn thread_label(name: Option<&str>) -> Option<&str> {
    name.filter(|name| !name.is_empty() && *name != "main")
}

/// The file name (no folders, either separator) and line of a warning's or an error's call site.
pub fn call_site(level: Level, file: Option<&str>, line: Option<u32>) -> Option<(&str, u32)> {
    if level > Level::Warn {
        return None;
    }
    Some((file_name(file?), line?)).filter(|(file, _)| !file.is_empty())
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The shortest name `scrub_identity` replaces; a shorter one is often part of plain words.
pub const NAME_MIN: usize = 3;

/// The words that name the user: the home folder's last part, the login name and each word of
/// the full name, those of at least `NAME_MIN` characters, each once (any case).
pub fn identity_words(home: &str, login: Option<&str>, full: Option<&str>) -> Vec<String> {
    let last = home
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next();
    let mut words: Vec<String> = Vec::new();
    let names = [last, login].into_iter().flatten().chain(
        full.into_iter()
            .flat_map(|full| full.split(|c: char| !c.is_alphanumeric())),
    );
    for name in names {
        let name = name.trim();
        if name.chars().count() >= NAME_MIN && !words.iter().any(|w| same_text(w, name)) {
            words.push(name.to_string());
        }
    }
    words
}

fn same_char(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn same_text(a: &str, b: &str) -> bool {
    a.chars().count() == b.chars().count() && a.chars().zip(b.chars()).all(|(a, b)| same_char(a, b))
}

/// `text` with each of `words` that stands as a whole word (no letter or digit next to it), in
/// any case, as `<user>`.
pub fn scrub_identity(text: &str, words: &[String]) -> String {
    if words.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut prev: Option<char> = None;
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let starts_word = !prev.is_some_and(char::is_alphanumeric);
        let found = starts_word
            .then(|| words.iter().find_map(|word| whole_word_len(rest, word)))
            .flatten();
        if let Some(len) = found {
            out += "<user>";
            prev = rest[..len].chars().last();
            at += len;
            continue;
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        prev = Some(c);
        at += c.len_utf8();
    }
    out
}

/// The byte length of `word` at the start of `text` when it is there in any case and no letter
/// or digit follows it.
fn whole_word_len(text: &str, word: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    for expected in word.chars() {
        let (_, c) = chars.next()?;
        if !same_char(c, expected) {
            return None;
        }
    }
    let len = chars.next().map_or(text.len(), |(at, c)| {
        if c.is_alphanumeric() { usize::MAX } else { at }
    });
    (len != usize::MAX).then_some(len)
}

const REGISTRY: &str = ".cargo/registry/src/";

/// Each cargo registry path in `text` from the crate's folder on, `\` separators as `/`:
/// `~/.cargo/registry/src/index.crates.io-<hash>/gpui-0.3.1/src/x.rs` becomes
/// `gpui-0.3.1/src/x.rs`. The index folder is the part after `src` that starts with `index.`
/// or `github.com-`; a `.cargo` that does not start a path part (`my.cargo/…`) stays.
pub fn shorten_registry_paths(text: &str) -> String {
    let unified = text.replace('\\', "/");
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    let mut from = 0;
    while let Some(found) = unified[from..].find(REGISTRY) {
        let at = from + found;
        from = at + REGISTRY.len();
        let before = &unified[..at];
        if !(before.is_empty()
            || before.ends_with(['/', '~'])
            || before.ends_with(char::is_whitespace))
        {
            continue;
        }
        let start = before
            .rfind(|c: char| c.is_whitespace() || "(\"'=".contains(c))
            .map_or(0, |at| at + 1);
        let mut rest = from;
        if let Some(end) = unified[rest..].find('/') {
            let part = &unified[rest..rest + end];
            if part.starts_with("index.") || part.starts_with("github.com-") {
                rest += end + 1;
            }
        }
        let end = unified[rest..]
            .find(char::is_whitespace)
            .map_or(unified.len(), |space| rest + space);
        out += &text[done..start];
        out += &unified[rest..end];
        done = end;
        from = end;
    }
    out += &text[done..];
    out
}

/// The file's text of one record at `time` (Unix seconds), `\n` ended: each line of `message`
/// through `crash::scrub_uncapped` with `home` and `scrub_identity` with `identity`, registry
/// paths shortened, cut at `LINE_CAP`, empty lines dropped, the lines after the first indented;
/// the call site ends the first line.
pub fn line(
    time: u64,
    level: Level,
    origin: &Origin,
    message: &str,
    home: &str,
    identity: &[String],
) -> String {
    let mut lines = message
        .lines()
        .map(|line| {
            let scrubbed = scrub_identity(&crash::scrub_uncapped(line, home), identity);
            crash::cap(&shorten_registry_paths(&scrubbed), LINE_CAP)
        })
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    let thread = origin
        .thread
        .map(|name| format!(" [{name}]"))
        .unwrap_or_default();
    let site = origin
        .site
        .map(|(file, line)| format!(" ({file}:{line})"))
        .unwrap_or_default();
    let target = origin.target;
    let mut text = format!(
        "{} {level}{thread} {target}: {first}{site}\n",
        crash::utc_iso(time)
    );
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
    fn the_session_line_lists_features_tray_language_and_screens() {
        assert_eq!(
            session_line(&["clipboard", "audio"], true, "uk", 2),
            "features clipboard, audio; tray icon; language uk; 2 screens"
        );
        assert_eq!(
            session_line(&[], false, "en", 1),
            "features none; no tray icon; language en; 1 screen"
        );
        assert!(session_line(&[], false, "en", 0).ends_with("; 0 screens"));
    }

    #[test]
    fn the_permissions_line_leaves_out_what_this_os_does_not_ask() {
        use toolcrab_platform::Permission;
        let missing = Permission::Missing { can_request: true };
        assert_eq!(
            permissions_line(&[
                ("accessibility", Permission::Granted),
                ("microphone", missing),
                ("launch_at_login", Permission::NotNeeded),
            ]),
            "permissions: accessibility granted, microphone missing"
        );
        assert_eq!(
            permissions_line(&[("microphone", Permission::NotNeeded)]),
            "permissions: none asked on this OS"
        );
    }

    #[test]
    fn the_capabilities_line_names_what_is_absent_or_limited() {
        use toolcrab_platform::Support;
        assert_eq!(
            capabilities_line(&[("tray", Support::Available)]),
            "capabilities: all available"
        );
        assert_eq!(
            capabilities_line(&[
                ("tray", Support::Limited("platform.limited.x")),
                ("color_pick", Support::Absent),
                ("keep_awake", Support::Available),
                ("per_app_volume", Support::Absent),
            ]),
            "capabilities: absent color_pick, per_app_volume; limited tray (platform.limited.x)"
        );
        assert_eq!(
            capabilities_line(&[("tray", Support::Limited("k"))]),
            "capabilities: limited tray (k)"
        );
    }

    fn origin(target: &str) -> Origin<'_> {
        Origin {
            target,
            thread: None,
            site: None,
        }
    }

    #[test]
    fn a_line_has_the_utc_time_level_and_target_and_keeps_its_lines_indented() {
        let text = line(
            1_000_000_000,
            Level::Warn,
            &origin("toolcrab::tray"),
            "first\nsecond\n\nthird",
            "",
            &[],
        );
        assert_eq!(
            text,
            "2001-09-09T01:46:40Z WARN toolcrab::tray: first\n    second\n    third\n"
        );
        assert_eq!(
            line(0, Level::Info, &origin("gpui"), "", "", &[]),
            "1970-01-01T00:00:00Z INFO gpui: \n"
        );
    }

    #[test]
    fn the_thread_follows_the_level_and_the_call_site_ends_the_first_line() {
        let full = Origin {
            target: "toolcrab_dictation_service::worker",
            thread: Some("dictation"),
            site: Some(("worker.rs", 42)),
        };
        assert_eq!(
            line(0, Level::Error, &full, "failed\nbecause", "", &[]),
            "1970-01-01T00:00:00Z ERROR [dictation] toolcrab_dictation_service::worker: failed \
             (worker.rs:42)\n    because\n"
        );
    }

    #[test]
    fn the_target_falls_back_to_the_module_then_the_file_then_a_dash() {
        assert_eq!(target_of("gpui", Some("m"), Some("f.rs")), "gpui");
        assert_eq!(
            target_of("", Some("gpui::window"), Some("a/b.rs")),
            "gpui::window"
        );
        assert_eq!(target_of("", None, Some("/src/x/window.rs")), "window.rs");
        assert_eq!(target_of("", Some(""), Some(r"C:\src\w.rs")), "w.rs");
        assert_eq!(target_of("", None, None), "-");
        assert_eq!(
            target_of("", Some(""), Some("dir/")),
            "-",
            "a file without a name"
        );
    }

    #[test]
    fn only_warnings_and_errors_carry_the_call_site_as_a_file_name() {
        let file = Some("/Users/alice/.cargo/registry/src/x/gpui-0.3/src/window.rs");
        assert_eq!(
            call_site(Level::Error, file, Some(2136)),
            Some(("window.rs", 2136))
        );
        assert_eq!(
            call_site(Level::Warn, Some(r"src\a.rs"), Some(1)),
            Some(("a.rs", 1))
        );
        assert_eq!(
            call_site(Level::Warn, Some("a.rs"), Some(0)),
            Some(("a.rs", 0))
        );
        for level in [Level::Info, Level::Debug, Level::Trace] {
            assert_eq!(call_site(level, file, Some(1)), None, "{level}");
        }
        assert_eq!(call_site(Level::Error, None, Some(1)), None, "no file");
        assert_eq!(call_site(Level::Error, file, None), None, "no line");
        assert_eq!(
            call_site(Level::Error, Some("src/"), Some(1)),
            None,
            "no name"
        );
    }

    #[test]
    fn a_named_thread_shows_but_main_and_an_unnamed_one_do_not() {
        assert_eq!(thread_label(Some("dictation")), Some("dictation"));
        assert_eq!(thread_label(Some("main")), None);
        assert_eq!(thread_label(Some("")), None);
        assert_eq!(thread_label(None), None);
        assert_eq!(thread_label(Some("mainloop")), Some("mainloop"));
    }

    #[test]
    fn every_message_line_is_scrubbed() {
        let text = line(
            0,
            Level::Error,
            &origin("toolcrab"),
            "cannot read /Users/alice/x.toml: \"secret\"\nat /Volumes/b/Users/alice/y",
            HOME,
            &[],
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
    }

    fn message_of(text: &str) -> &str {
        text.trim_end_matches('\n')
            .split_once(": ")
            .map_or("", |(_, message)| message)
    }

    #[test]
    fn a_message_line_is_cut_at_the_line_cap_on_a_character() {
        let at = |message: &str| line(0, Level::Info, &origin("t"), message, "", &[]);
        let exact = "a".repeat(LINE_CAP);
        assert_eq!(message_of(&at(&exact)), exact, "exactly at the cap");
        let over = at(&"a".repeat(LINE_CAP + 1));
        let over = message_of(&over);
        assert_eq!(over.chars().count(), LINE_CAP);
        assert!(over.ends_with("a…"), "one over");
        let crabs = at(&"\u{1F980}".repeat(LINE_CAP + 5));
        let crabs = message_of(&crabs);
        assert_eq!(crabs.chars().count(), LINE_CAP);
        assert_eq!(
            crabs,
            "\u{1F980}".repeat(LINE_CAP - 1) + "…",
            "multi-byte at the cut"
        );
        assert!(
            crash::scrub(&"a".repeat(LINE_CAP), "").chars().count() == crash::MESSAGE_CAP,
            "error reports keep their own cap"
        );
    }

    #[test]
    fn the_long_gpui_error_keeps_its_useful_part() {
        let message = "handling move: RefCell already borrowed: attempted mutable App borrow at \
            /Users/alice/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-pre-0.3.12/src/\
            window.rs:2136:22; existing mutable borrow group began at /Users/alice/.cargo/registry/\
            src/index.crates.io-1949cf8c6b5b557f/gpui-pre-0.3.12/src/app.rs:10:5";
        let text = line(0, Level::Error, &origin("-"), message, HOME, &[]);
        assert!(
            text.ends_with(
                "borrow at gpui-pre-0.3.12/src/window.rs:2136:22; existing mutable borrow group \
                 began at gpui-pre-0.3.12/src/app.rs:10:5\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn registry_paths_start_at_the_crate_folder() {
        let short = shorten_registry_paths;
        assert_eq!(
            short(
                "at ~/.cargo/registry/src/index.crates.io-6f17d22bba15001f/serde-1.0.1/src/de.rs:9 x"
            ),
            "at serde-1.0.1/src/de.rs:9 x"
        );
        assert_eq!(
            short("/home/a/.cargo/registry/src/serde-1.0.1/src/de.rs"),
            "serde-1.0.1/src/de.rs",
            "without an index folder"
        );
        assert_eq!(
            short("(~/.cargo/registry/src/github.com-1ecc6299db9ec823/log-0.4.0/src/lib.rs)"),
            "(log-0.4.0/src/lib.rs)"
        );
        assert_eq!(
            short(r"at C:\Users\a\.cargo\registry\src\index.crates.io-abc\gpui-0.3.1\src\w.rs:1"),
            "at gpui-0.3.1/src/w.rs:1",
            "Windows separators"
        );
        assert_eq!(
            short(
                "a .cargo/registry/src/index.x/c-1/src/a.rs and ~/.cargo/registry/src/index.y/d-2/b.rs"
            ),
            "a c-1/src/a.rs and d-2/b.rs",
            "two paths"
        );
        for untouched in [
            "/tmp/my.cargo/registry/src/index.x/c-1/a.rs",
            "~/.cargo/registry/srcs/index.x/c-1/a.rs",
            "~/.cargo/git/checkouts/c-1/a.rs",
            "registry/src/c-1/a.rs",
            "",
        ] {
            assert_eq!(short(untouched), untouched);
        }
    }

    #[test]
    fn the_user_names_come_from_the_home_login_and_full_name() {
        let words = identity_words("/Users/alice/", Some("Alice"), Some("Alice Mary O'Neil-Ng"));
        assert_eq!(
            words,
            ["alice", "Mary", "Neil"],
            "once each, short words skipped"
        );
        assert_eq!(
            identity_words(r"C:\Users\bob\", None, None),
            ["bob"],
            "exactly the minimum"
        );
        assert_eq!(
            identity_words(r"C:\Users\al", None, None),
            Vec::<String>::new(),
            "short"
        );
        assert_eq!(identity_words("", Some("Олена"), None), ["Олена"]);
        assert_eq!(identity_words("/", None, Some("  ")), Vec::<String>::new());
    }

    #[test]
    fn user_names_become_user_only_as_whole_words() {
        let words = vec!["alice".to_string(), "Олена".to_string()];
        let scrub = |text: &str| scrub_identity(text, &words);
        assert_eq!(scrub("Alice's AirPods"), "<user>'s AirPods");
        assert_eq!(
            scrub("/Volumes/x/ALICE/y"),
            "/Volumes/x/<user>/y",
            "inside a path"
        );
        assert_eq!(scrub("by alice"), "by <user>", "at the end");
        assert_eq!(
            scrub("malice aliced alice1"),
            "malice aliced alice1",
            "part of a word"
        );
        assert_eq!(
            scrub("олена: ОЛЕНА-телефон"),
            "<user>: <user>-телефон",
            "non-ASCII"
        );
        assert_eq!(scrub("Оленам"), "Оленам");
        assert_eq!(scrub("alic"), "alic");
        assert_eq!(scrub_identity("Alice", &[]), "Alice");
        let text = line(0, Level::Warn, &origin("t"), "Alice's Mac", "", &words);
        assert!(text.ends_with(": <user>'s Mac\n"), "{text}");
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
