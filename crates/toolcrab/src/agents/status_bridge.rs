//! The bridge that shows Claude Code's usage and sessions in the Agents tab: Toolcrab's status line
//! (`toolcrab claude-status-line`) and four hooks (`toolcrab claude-hook` on SessionStart,
//! SessionEnd, SubagentStart, SubagentStop) in Claude Code's user settings, `settings.json` in
//! `$CLAUDE_CONFIG_DIR`, else `~/.claude`. [`status`] reads it; [`plan_install`] and
//! [`plan_remove`] give the whole text before and after, every other byte kept ([`jsonc`]). The
//! user's own status line is kept in Toolcrab's data folder ([`SAVED_FILE`]): the bridge runs it
//! and shows its text, and removal puts it back byte for byte. Pure but for [`check`], [`install`],
//! [`remove`] and [`remove_with`], which go through [`System`] and block.

use std::io;
use std::path::{Path, PathBuf};

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

use super::config_file::{self, Change, FileError, checked_splice, lookup};
use super::connect::Owner;
use super::jsonc::{self, Json, Kind, Lookup, Value};
use super::{AgentId, Os, System, config_env_dir, home};
use crate::settings_window::agent_rows::shell_quoted;

/// The `toolcrab` subcommand Claude Code runs as its status line.
pub const STATUS_LINE_ARG: &str = "claude-status-line";
/// The `toolcrab` subcommand Claude Code runs on each of [`EVENTS`].
pub const HOOK_ARG: &str = "claude-hook";
/// The hook events the bridge listens to.
pub const EVENTS: [&str; 4] = [
    "SessionStart",
    "SessionEnd",
    "SubagentStart",
    "SubagentStop",
];
/// The file in Toolcrab's data folder that keeps the user's status line while the bridge is on.
pub const SAVED_FILE: &str = "claude-status-line.json";

const STATUS_LINE: &str = "statusLine";
const HOOKS: &str = "hooks";
const COMMAND: &str = "command";

/// Whether the bridge is in Claude Code's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bridge {
    /// Nothing of it.
    Off,
    /// The status line and all four hooks, with this program's path.
    On,
    /// Part of it, or with another path (the app moved): installing again fixes it.
    Stale,
}

/// What [`status`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub bridge: Bridge,
    /// A status line of the user's own is set; the bridge would keep and run it.
    pub own_status_line: bool,
}

/// A planned install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub change: Change,
    /// The status line the bridge takes over, to keep in [`SAVED_FILE`] before the change is
    /// written: `Some(None)` when there was none. `None` when the bridge already holds it.
    pub keep: Option<Option<String>>,
}

/// Whether a command is this program's (`Current`), this program's in the bare form of 0.2.1
/// (`Bare`: on, rewritten by the next install) or Toolcrab's with another path (`Old`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Current,
    Bare,
    Old,
}

/// The commands that run `arg` of this program: [`command`]'s form and the bare one.
type Want<'a> = (&'a str, &'a str);

/// Claude Code's user settings file with `CLAUDE_CONFIG_DIR` applied; it may not exist yet.
pub fn settings_file(os: Os, system: &dyn System) -> Option<PathBuf> {
    let moved = AgentId::ClaudeCode
        .agent()
        .config_env
        .and_then(|name| config_env_dir(system, os, name));
    Some(
        moved
            .or_else(|| Some(home(system, os)?.join(".claude")))?
            .join("settings.json"),
    )
}

/// The shell command that runs `cli arg`. On macOS and Linux it does nothing and exits 0 once `cli`
/// is gone, so a removed app leaves no failing hook; it ends with ` arg` like the bare form, so
/// [`is_ours`] matches both. Windows keeps the bare form: it also runs where Claude Code uses no
/// POSIX shell, and the uninstaller removes it. The path is one POSIX word, with forward slashes on
/// Windows as Git Bash needs.
pub fn command(os: Os, cli: &str, arg: &str) -> String {
    if os == Os::Windows {
        return bare_command(os, cli, arg);
    }
    let path = quoted(os, cli);
    format!("[ ! -x {path} ] || exec {path} {arg}")
}

/// The bare `cli arg` that 0.2.1 wrote everywhere and Windows still writes.
fn bare_command(os: Os, cli: &str, arg: &str) -> String {
    format!("{} {arg}", quoted(os, cli))
}

fn quoted(os: Os, cli: &str) -> String {
    if os == Os::Windows {
        shell_quoted(&cli.replace('\\', "/"))
    } else {
        shell_quoted(cli)
    }
}

/// Whether `line` runs a Toolcrab program's `arg`, whatever its path or form ([`command`], or the
/// bare `cli arg` 0.2.1 wrote).
fn is_ours(line: &str, arg: &str) -> bool {
    line.strip_suffix(arg)
        .is_some_and(|head| head.ends_with(' ') && head.to_ascii_lowercase().contains("toolcrab"))
}

fn mark(line: &str, arg: &str, (want, bare): Want) -> Option<Mark> {
    is_ours(line, arg).then_some(if line == want {
        Mark::Current
    } else if line == bare {
        Mark::Bare
    } else {
        Mark::Old
    })
}

/// The `command` string of an object.
fn command_of(value: &Value) -> Option<&str> {
    match &jsonc::field(value, COMMAND)?.kind {
        Kind::String(text) => Some(text),
        _ => None,
    }
}

/// The marks of Toolcrab's hooks in `groups` (the items of `hooks.<event>`), also of one that shares
/// its group with the user's.
fn hook_marks(groups: &[Value], want: Want) -> Vec<Mark> {
    groups
        .iter()
        .filter_map(|group| jsonc::field(group, HOOKS))
        .flat_map(jsonc::items)
        .filter_map(|hook| mark(command_of(hook)?, HOOK_ARG, want))
        .collect()
}

/// The top-level object; `None` for a blank text.
fn parse(path: &Path, text: &str) -> Result<Option<Value>, FileError> {
    config_file::parse(AgentId::ClaudeCode, path, text)
}

fn find<'a>(path: &Path, root: &'a Value, keys: &[&str]) -> Result<Option<&'a Value>, FileError> {
    Ok(match lookup(path, root, keys)? {
        Lookup::Found { object, index } => Some(&jsonc::members(object)[index].value),
        Lookup::Missing { .. } => None,
    })
}

/// The groups of `hooks.<event>`; none when it is missing.
fn groups<'a>(path: &Path, root: &'a Value, event: &str) -> Result<&'a [Value], FileError> {
    match find(path, root, &[HOOKS, event])? {
        None => Ok(&[]),
        Some(Value {
            kind: Kind::Array(items),
            ..
        }) => Ok(items),
        Some(_) => Err(FileError::NotArray {
            path: path.into(),
            key: format!("{HOOKS}.{event}"),
        }),
    }
}

/// Whether `text` (of the settings file at `path`; `None`: no file) holds the bridge for `cli`.
pub fn status(path: &Path, text: Option<&str>, os: Os, cli: &str) -> Result<Found, FileError> {
    let off = Found {
        bridge: Bridge::Off,
        own_status_line: false,
    };
    let Some(root) = text.map(|text| parse(path, text)).transpose()?.flatten() else {
        return Ok(off);
    };
    let (want_line, bare_line) = (
        command(os, cli, STATUS_LINE_ARG),
        bare_command(os, cli, STATUS_LINE_ARG),
    );
    let (want_hook, bare_hook) = (command(os, cli, HOOK_ARG), bare_command(os, cli, HOOK_ARG));
    let line = find(path, &root, &[STATUS_LINE])?;
    let line_mark = line.and_then(|value| {
        mark(
            command_of(value)?,
            STATUS_LINE_ARG,
            (&want_line, &bare_line),
        )
    });
    let mut marks = vec![line_mark];
    for event in EVENTS {
        let ours = hook_marks(groups(path, &root, event)?, (&want_hook, &bare_hook));
        marks.push(match ours.as_slice() {
            [] => None,
            [one] => Some(*one),
            _ => Some(Mark::Old),
        });
    }
    let bridge = if marks.iter().all(Option::is_none) {
        Bridge::Off
    } else if marks
        .iter()
        .all(|mark| matches!(mark, Some(Mark::Current | Mark::Bare)))
    {
        Bridge::On
    } else {
        Bridge::Stale
    };
    Ok(Found {
        bridge,
        own_status_line: line.is_some() && line_mark.is_none(),
    })
}

fn status_line_json(line: &str) -> Json<'_> {
    Json::Object(vec![
        ("type", Json::Str("command")),
        (COMMAND, Json::Str(line)),
    ])
}

fn group_json(hook: &str) -> Json<'_> {
    Json::Object(vec![(
        HOOKS,
        Json::Array(vec![Json::Object(vec![
            ("type", Json::Str("command")),
            (COMMAND, Json::Str(hook)),
        ])]),
    )])
}

fn hooks_json(hook: &str) -> Json<'_> {
    Json::Object(
        EVENTS
            .iter()
            .map(|event| (*event, Json::Array(vec![group_json(hook)])))
            .collect(),
    )
}

/// What the bridge adds to Claude Code's settings, as a document.
pub fn preview(os: Os, cli: &str) -> String {
    let (line, hook) = (
        command(os, cli, STATUS_LINE_ARG),
        command(os, cli, HOOK_ARG),
    );
    jsonc::document(&Json::Object(vec![
        (STATUS_LINE, status_line_json(&line)),
        (HOOKS, hooks_json(&hook)),
    ]))
}

/// The settings at `path` (text `before`) with the bridge for `cli`: the status line set (only
/// its `command` when it is an object that has one, so `padding` and the like stay), a group
/// with the hook appended to each event's list, an older path of Toolcrab's replaced; a hook of the
/// user's in the same group as Toolcrab's stays. `None` when it is all there.
pub fn plan_install(
    path: &Path,
    before: Option<String>,
    os: Os,
    cli: &str,
) -> Result<Option<Install>, FileError> {
    let want_line = command(os, cli, STATUS_LINE_ARG);
    let want_hook = command(os, cli, HOOK_ARG);
    let bare_hook = bare_command(os, cli, HOOK_ARG);
    let blank = match before.as_deref() {
        Some(text) => parse(path, text)?.is_none(),
        None => true,
    };
    if blank {
        let bom = if before
            .as_deref()
            .is_some_and(|text| text.starts_with('\u{FEFF}'))
        {
            "\u{FEFF}"
        } else {
            ""
        };
        let after = format!("{bom}{}", preview(os, cli));
        return finish(path, before, after, os, cli, Some(None)).map(Some);
    }
    let mut after = before.clone().unwrap_or_default();
    let reparse = |text: &str| parse(path, text)?.ok_or(FileError::Unsafe(path.into()));

    let root = reparse(&after)?;
    let mut keep = None;
    let splices = match lookup(path, &root, &[STATUS_LINE])? {
        Lookup::Missing { object, .. } => {
            keep = Some(None);
            jsonc::insert(
                &after,
                &root,
                object,
                STATUS_LINE,
                &status_line_json(&want_line),
            )
        }
        Lookup::Found { object, index } => {
            let value = &jsonc::members(object)[index].value;
            let ours = command_of(value).is_some_and(|line| is_ours(line, STATUS_LINE_ARG));
            if !ours {
                keep = Some(Some(jsonc::source(&after, value).to_string()));
            }
            match lookup(path, &root, &[STATUS_LINE, COMMAND]) {
                _ if ours && command_of(value) == Some(want_line.as_str()) => Vec::new(),
                Ok(Lookup::Found { object, index })
                    if matches!(jsonc::members(object)[index].value.kind, Kind::String(_)) =>
                {
                    jsonc::replace(&after, &root, object, index, &Json::Str(&want_line))
                }
                _ => jsonc::replace(&after, &root, object, index, &status_line_json(&want_line)),
            }
        }
    };
    after = checked_splice(path, &after, &splices)?;

    let root = reparse(&after)?;
    match lookup(path, &root, &[HOOKS])? {
        Lookup::Missing { object, .. } => {
            let splices = jsonc::insert(&after, &root, object, HOOKS, &hooks_json(&want_hook));
            after = checked_splice(path, &after, &splices)?;
        }
        Lookup::Found { .. } => {
            for event in EVENTS {
                let root = reparse(&after)?;
                let marks = hook_marks(groups(path, &root, event)?, (&want_hook, &bare_hook));
                if marks == [Mark::Current] {
                    continue;
                }
                after = without_hooks(path, after, event, &|_| true)?;
                let root = reparse(&after)?;
                let mut kept: Vec<Json> = groups(path, &root, event)?
                    .iter()
                    .map(|group| Json::Raw(jsonc::source(&after, group)))
                    .collect();
                kept.push(group_json(&want_hook));
                let splices = match lookup(path, &root, &[HOOKS, event])? {
                    Lookup::Found { object, index } => {
                        jsonc::replace(&after, &root, object, index, &Json::Array(kept))
                    }
                    Lookup::Missing { object, .. } => {
                        jsonc::insert(&after, &root, object, event, &Json::Array(kept))
                    }
                };
                after = checked_splice(path, &after, &splices)?;
            }
        }
    }
    if before.as_deref() == Some(after.as_str()) {
        return Ok(None);
    }
    finish(path, before, after, os, cli, keep).map(Some)
}

/// The install from `before` to `after`, offered only when `after` reads back as on.
fn finish(
    path: &Path,
    before: Option<String>,
    after: String,
    os: Os,
    cli: &str,
    keep: Option<Option<String>>,
) -> Result<Install, FileError> {
    if status(path, Some(&after), os, cli)?.bridge != Bridge::On {
        return Err(FileError::Unsafe(path.into()));
    }
    Ok(Install {
        change: Change {
            path: path.into(),
            before,
            after,
        },
        keep,
    })
}

/// The settings at `path` (text `before`) without the bridge, whatever its path, but for a
/// command whose program (`None`: not read) `takes` refuses: Toolcrab's status line replaced by
/// `kept` (the user's, byte for byte) or removed, Toolcrab's hooks removed from every event, a
/// group, an event list or the `hooks` object they leave empty removed too. A hook of the user's
/// stays, also one in the same group as Toolcrab's, and so does a status line the user set after the
/// install. `None` when nothing of the bridge goes. [`FileError::Unsafe`] when a command to take
/// stands where no hook belongs, so that it is never left without a word.
///
/// Decision record: `docs/adr/0135-uninstall-takes-the-whole-bridge.md`.
pub fn plan_remove(
    path: &Path,
    before: Option<String>,
    kept: Option<&str>,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<Option<Change>, FileError> {
    let Some(text) = before.as_deref() else {
        return Ok(None);
    };
    let Some(root) = parse(path, text)? else {
        return Ok(None);
    };
    let mut after = text.to_string();
    let reparse = |text: &str| parse(path, text)?.ok_or(FileError::Unsafe(path.into()));

    if let Lookup::Found { object, index } = lookup(path, &root, &[STATUS_LINE])? {
        let value = &jsonc::members(object)[index].value;
        if command_of(value).is_some_and(|line| taken(line, STATUS_LINE_ARG, takes)) {
            let splices = match kept.filter(|kept| jsonc::parse(kept).is_ok()) {
                Some(kept) => jsonc::replace(&after, &root, object, index, &Json::Raw(kept)),
                None => jsonc::remove(&after, object, index),
            };
            after = checked_splice(path, &after, &splices)?;
        }
    }

    let mut emptied = false;
    for event in events_to_clear(path, &reparse(&after)?, takes)? {
        after = without_hooks(path, after, &event, takes)?;
        let root = reparse(&after)?;
        if let Lookup::Found { object, index } = lookup(path, &root, &[HOOKS, &event])?
            && groups(path, &root, &event)?.is_empty()
        {
            emptied = true;
            let splices = jsonc::remove(&after, object, index);
            after = checked_splice(path, &after, &splices)?;
        }
    }
    if emptied {
        let root = reparse(&after)?;
        if let Lookup::Found { object, index } = lookup(path, &root, &[HOOKS])?
            && jsonc::members(&jsonc::members(object)[index].value).is_empty()
            && matches!(jsonc::members(object)[index].value.kind, Kind::Object(_))
        {
            let splices = jsonc::remove(&after, object, index);
            after = checked_splice(path, &after, &splices)?;
        }
    }
    if holds(path, &after, takes)? {
        return Err(FileError::Unsafe(path.into()));
    }
    if after == text {
        return Ok(None);
    }
    Ok(Some(Change {
        path: path.into(),
        before,
        after,
    }))
}

/// Whether `line` is Toolcrab's command of `arg` whose program `takes` takes.
fn taken(line: &str, arg: &str, takes: &dyn Fn(Option<&str>) -> bool) -> bool {
    is_ours(line, arg) && takes(program(line, arg).as_deref())
}

/// `text` without the hooks of `event` that `takes` takes: a group that holds nothing else goes
/// whole, any other keeps the rest of its bytes. An event list left empty stays.
fn without_hooks(
    path: &Path,
    text: String,
    event: &str,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<String, FileError> {
    let goes = |hook: &Value| command_of(hook).is_some_and(|line| taken(line, HOOK_ARG, takes));
    let mut after = text;
    loop {
        let root = parse(path, &after)?.ok_or(FileError::Unsafe(path.into()))?;
        let groups = groups(path, &root, event)?;
        let found = groups.iter().enumerate().find_map(|(at, group)| {
            let list = jsonc::field(group, HOOKS)?;
            let hooks = jsonc::items(list);
            let hook = hooks.iter().position(goes)?;
            Some((at, list, hook, hooks.iter().all(goes)))
        });
        let (array, index) = match found {
            None => return Ok(after),
            Some((_, list, hook, false)) => (list, hook),
            Some((at, _, _, true)) => {
                let list = find(path, &root, &[HOOKS, event])?;
                (list.ok_or(FileError::Unsafe(path.into()))?, at)
            }
        };
        let splices = jsonc::remove_item(&after, array, index);
        after = checked_splice(path, &after, &splices)?;
    }
}

/// The events of `root`'s hooks with a command that `takes` takes: those of [`EVENTS`] and any other
/// the user copied Toolcrab's hook to. An error when the list of one of [`EVENTS`] is no list.
fn events_to_clear(
    path: &Path,
    root: &Value,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<Vec<String>, FileError> {
    for event in EVENTS {
        groups(path, root, event)?;
    }
    let Some(hooks) = find(path, root, &[HOOKS])? else {
        return Ok(Vec::new());
    };
    Ok(jsonc::members(hooks)
        .iter()
        .filter(|member| {
            commands(&member.value)
                .iter()
                .any(|line| taken(line, HOOK_ARG, takes))
        })
        .map(|member| member.key.clone())
        .collect())
}

/// Every `command` string in `value`, at any depth and also of a repeated key.
fn commands(value: &Value) -> Vec<&str> {
    let mut lines = Vec::new();
    for member in jsonc::members(value) {
        match &member.value.kind {
            Kind::String(text) if member.key == COMMAND => lines.push(text.as_str()),
            _ => lines.extend(commands(&member.value)),
        }
    }
    lines.extend(jsonc::items(value).iter().flat_map(commands));
    lines
}

/// Whether the status line in `root` is Toolcrab's and `takes` takes its program.
fn line_taken(
    path: &Path,
    root: &Value,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<bool, FileError> {
    Ok(find(path, root, &[STATUS_LINE])?
        .and_then(command_of)
        .is_some_and(|line| taken(line, STATUS_LINE_ARG, takes)))
}

/// Whether `text` holds a command of Toolcrab's that `takes` takes, wherever it stands under
/// `statusLine` or `hooks`.
pub(crate) fn holds(
    path: &Path,
    text: &str,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<bool, FileError> {
    let Some(root) = parse(path, text)? else {
        return Ok(false);
    };
    let line = find(path, &root, &[STATUS_LINE])?.is_some_and(|value| {
        commands(value)
            .iter()
            .any(|line| taken(line, STATUS_LINE_ARG, takes))
    });
    Ok(line || !events_to_clear(path, &root, takes)?.is_empty())
}

/// The program of Toolcrab's command `line` of `arg`: the last shell word before ` arg`, in the
/// forms [`command`] and [`bare_command`] write. `None` when the words do not parse.
fn program(line: &str, arg: &str) -> Option<String> {
    let head = line.strip_suffix(arg)?;
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = head.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_with(String::new).push(chars.next()?),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words.pop()
}

/// The text of [`SAVED_FILE`] keeping `previous` (the status line's JSON text; `None`: none).
pub fn saved_text(previous: Option<&str>) -> String {
    serde_json::json!({ "previous": previous }).to_string()
}

/// The status line's JSON text kept in `text`, [`SAVED_FILE`]'s at `path`; `None` when it says
/// there was none. An error for any text [`saved_text`] does not write for a JSON status line.
pub fn saved_previous(path: &Path, text: &str) -> Result<Option<String>, FileError> {
    serde_json::from_str::<Saved>(text)
        .map(|saved| saved.previous)
        .map_err(|error| FileError::Syntax {
            path: path.into(),
            line: error.line(),
            column: error.column(),
        })
}

/// The content of [`SAVED_FILE`].
#[derive(Deserialize)]
struct Saved {
    #[serde(deserialize_with = "status_line_text")]
    previous: Option<String>,
}

/// A JSON text that [`jsonc`] can read, or null.
fn status_line_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let line = Option::<String>::deserialize(deserializer)?;
    match &line {
        Some(line) if jsonc::parse(line).is_err() => Err(D::Error::custom("not a JSON text")),
        _ => Ok(line),
    }
}

/// The command of the status line kept in [`SAVED_FILE`]'s `text`: what the bridge runs.
pub fn saved_command(text: &str) -> Option<String> {
    let previous = saved_previous(Path::new(SAVED_FILE), text).ok()??;
    let value = jsonc::parse(&previous).ok()?;
    command_of(&value)
        .filter(|line| !line.trim().is_empty() && !is_ours(line, STATUS_LINE_ARG))
        .map(str::to_string)
}

fn read(os: Os, system: &dyn System) -> Result<(PathBuf, Option<String>), FileError> {
    let path = settings_file(os, system).ok_or(FileError::NoPath)?;
    let text = config_file::read(system, &path)?;
    Ok((path, text))
}

/// Reads whether the bridge for `cli` is on. Blocking.
pub fn check(os: Os, system: &dyn System, cli: &str) -> Result<Found, FileError> {
    let (path, text) = read(os, system)?;
    status(&path, text.as_deref(), os, cli)
}

/// Installs the bridge for `cli`, keeping the user's status line in `saved` first. Blocking.
pub fn install(os: Os, system: &dyn System, cli: &str, saved: &Path) -> Result<(), FileError> {
    let (path, before) = read(os, system)?;
    let Some(plan) = plan_install(&path, before, os, cli)? else {
        return Ok(());
    };
    if let Some(keep) = &plan.keep {
        system
            .write_backup(saved, saved_text(keep.as_deref()).as_bytes())
            .map_err(|error: io::Error| FileError::Unwritable {
                path: saved.into(),
                reason: error.to_string(),
            })?;
    }
    config_file::apply(system, &plan.change)
}

/// What a removal does when the user's status line kept in [`SAVED_FILE`] is needed but cannot be
/// read.
///
/// Decision record: `docs/adr/0135-uninstall-takes-the-whole-bridge.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// Changes nothing and fails with an error that names the file: the program stays, and a later
    /// removal can put the line back.
    Refuse,
    /// Removes the status line without a successor, and leaves the file as it is: the program goes,
    /// and nothing could repair it later.
    Drop,
}

/// What [`remove_with`] did to Claude Code's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub line: Line,
    /// Hooks of Toolcrab's were taken out.
    pub hooks: bool,
    /// A status line or hooks of another copy of Toolcrab, which the owner does not take, stay.
    pub other_copy: bool,
}

impl Removed {
    /// There was nothing of the bridge.
    pub const NOTHING: Self = Self {
        line: Line::NotThere,
        hooks: false,
        other_copy: false,
    };
}

/// What became of Toolcrab's status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// There was none to take.
    NotThere,
    /// Replaced by the user's own.
    PutBack,
    /// Removed; the user had none before.
    Removed,
    /// Removed; the user's own could not be read. `why` names the file that keeps it, which is
    /// still there.
    Dropped { kept: PathBuf, why: FileError },
}

/// Removes the bridge (the commands `owner` takes), putting back the status line kept in
/// `saved` (none when that file does not exist). When the kept line is needed but `saved` cannot be
/// read or is broken, nothing is changed and the error names `saved`. Blocking.
///
/// Decision record: `docs/adr/0129-status-line-put-back-or-left.md`.
pub fn remove(os: Os, system: &dyn System, saved: &Path, owner: Owner) -> Result<(), FileError> {
    remove_with(os, system, saved, owner, Unreadable::Refuse).map(drop)
}

/// [`remove`], with `unreadable` for a kept line that cannot be read, and telling what it did.
/// After an error nothing is changed. Blocking.
pub fn remove_with(
    os: Os,
    system: &dyn System,
    saved: &Path,
    owner: Owner,
    unreadable: Unreadable,
) -> Result<Removed, FileError> {
    let (path, before) = read(os, system)?;
    let takes = |program: Option<&str>| owner.takes(os, system, program);
    let root = match before.as_deref() {
        Some(text) => parse(&path, text)?,
        None => None,
    };
    let Some(root) = root else {
        return Ok(Removed::NOTHING);
    };
    let hooks = !events_to_clear(&path, &root, &takes)?.is_empty();
    let (kept, line) = if line_taken(&path, &root, &takes)? {
        match (kept_line(system, saved), unreadable) {
            (Ok(Some(kept)), _) => (Some(kept), Line::PutBack),
            (Ok(None), _) => (None, Line::Removed),
            (Err(why), Unreadable::Refuse) => return Err(why),
            (Err(why), Unreadable::Drop) => {
                let kept = saved.into();
                (None, Line::Dropped { kept, why })
            }
        }
    } else {
        (None, Line::NotThere)
    };
    let change = plan_remove(&path, before.clone(), kept.as_deref(), &takes)?;
    let after = match &change {
        Some(change) => Some(&change.after),
        None => before.as_ref(),
    };
    let other_copy = match after {
        Some(after) => holds(&path, after, &|_| true)?,
        None => false,
    };
    if let Some(change) = &change {
        config_file::apply(system, change)?;
    }
    Ok(Removed {
        line,
        hooks,
        other_copy,
    })
}

/// The user's status line kept in the file `saved`; `None` when there was none.
pub(crate) fn kept_line(system: &dyn System, saved: &Path) -> Result<Option<String>, FileError> {
    let text = config_file::read(system, saved)?;
    let line = text.map(|text| saved_previous(saved, &text)).transpose()?;
    Ok(line.flatten())
}

#[cfg(test)]
mod tests;
