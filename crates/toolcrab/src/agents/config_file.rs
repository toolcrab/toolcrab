//! Toolcrab's entry in the JSON config files of Claude Desktop (`claude_desktop_config.json`,
//! strict JSON: `mcpServers.toolcrab = {command, args}`) and OpenCode (`opencode.json[c]`, with
//! comments: `{type: "local", command: [...]}` under `mcp.servers.toolcrab` (2.x) or
//! `mcp.toolcrab` (1.x)). `status` reads it; `plan_add` and `plan_remove` give the whole text
//! before and after one change of only the entry's bytes, checked before it is offered; `apply`
//! keeps a backup and writes it safely. Pure but for `read` and `apply`, which go through
//! `System`; both block, so never on the UI thread.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use super::connect::{self, SERVER_ARG, SERVER_NAME, Status};
use super::jsonc::{self, Json, Kind, Lookup, PathError, Splice, Value};
use super::{AgentId, ReplaceError, System};

/// Appended to the config file's path for the copy kept before each write.
const BACKUP_SUFFIX: &str = ".toolcrab-backup";

const DESKTOP_PATHS: &[&[&str]] = &[&["mcpServers", SERVER_NAME]];
const OPENCODE_PATHS: &[&[&str]] = &[&["mcp", "servers", SERVER_NAME], &["mcp", SERVER_NAME]];

/// One planned change of a config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    /// The text read; `None` when the file does not exist yet.
    pub before: Option<String>,
    pub after: String,
}

/// Why a config file was not read or changed. The texts name the file and a line, never its
/// content: config files can hold tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// The file's place is unknown: there is no home folder.
    NoPath,
    /// The folder the file belongs in does not exist.
    NoFolder(PathBuf),
    Unreadable {
        path: PathBuf,
        reason: String,
    },
    NotUtf8(PathBuf),
    Syntax {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    /// `key` (dotted; empty for the top level) is not an object.
    NotObject {
        path: PathBuf,
        key: String,
    },
    /// `key` (dotted) is not an array.
    NotArray {
        path: PathBuf,
        key: String,
    },
    /// `key` (dotted) appears more than once in its object.
    Duplicate {
        path: PathBuf,
        key: String,
    },
    /// The planned text failed its own check; nothing was written.
    Unsafe(PathBuf),
    /// The file changed after it was read; nothing was written.
    Changed(PathBuf),
    Unwritable {
        path: PathBuf,
        reason: String,
    },
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let by_hand = "fix it or connect by hand";
        match self {
            FileError::NoPath => write!(
                f,
                "the config file cannot be found: the home folder is unknown"
            ),
            FileError::NoFolder(dir) => write!(
                f,
                "{} does not exist; start the agent once, then try again",
                dir.display()
            ),
            FileError::Unreadable { path, reason } => write!(
                f,
                "cannot read {}: {reason}; check its permissions",
                path.display()
            ),
            FileError::NotUtf8(path) => {
                write!(f, "{} is not UTF-8 text; {by_hand}", path.display())
            }
            FileError::Syntax { path, line, column } => write!(
                f,
                "{} has a syntax error at line {line}, column {column}; {by_hand}",
                path.display()
            ),
            FileError::NotObject { path, key } => {
                let key = if key.is_empty() { "the top level" } else { key };
                write!(
                    f,
                    "in {}, {key} is not an object; {by_hand}",
                    path.display()
                )
            }
            FileError::NotArray { path, key } => {
                write!(f, "in {}, {key} is not a list; {by_hand}", path.display())
            }
            FileError::Duplicate { path, key } => write!(
                f,
                "in {}, {key} appears more than once; remove the extra one or connect by hand",
                path.display()
            ),
            FileError::Unsafe(path) => write!(
                f,
                "Toolcrab could not plan a safe edit of {}; nothing was changed, connect by hand",
                path.display()
            ),
            FileError::Changed(path) => write!(
                f,
                "{} changed while Toolcrab was editing it; nothing was written, try again",
                path.display()
            ),
            FileError::Unwritable { path, reason } => write!(
                f,
                "cannot write {}: {reason}; check its permissions",
                path.display()
            ),
        }
    }
}

/// The text of the config file at `path`; `None` when it does not exist.
pub fn read(system: &dyn System, path: &Path) -> Result<Option<String>, FileError> {
    match system.read_file(path) {
        Ok(None) => Ok(None),
        Ok(Some(bytes)) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| FileError::NotUtf8(path.into())),
        Err(error) => Err(FileError::Unreadable {
            path: path.into(),
            reason: error.to_string(),
        }),
    }
}

/// Whether `text` (of `id`'s config file at `path`, `None`: no file) holds Toolcrab's entry with
/// the command `cli mcp`. With both OpenCode places filled it is connected only when both are.
/// Never `Status::Unknown`: what cannot be read is an error.
pub fn status(
    id: AgentId,
    path: &Path,
    text: Option<&str>,
    cli: &str,
) -> Result<Status, FileError> {
    let Some(root) = text
        .map(|text| parse(id, path, text))
        .transpose()?
        .flatten()
    else {
        return Ok(Status::NotConnected);
    };
    let entries = entries(id, path, &root)?;
    Ok(if entries.is_empty() {
        Status::NotConnected
    } else if entries.iter().all(|entry| is_ours(id, entry, cli)) {
        Status::Connected
    } else {
        Status::Stale
    })
}

/// Claude Desktop's config at `path` (text `before`) with the entry for `cli mcp`: added, with
/// `mcpServers` when missing. A stale entry that is an object gets only its `command` and `args`
/// set, its other members kept; any other stale value is replaced. `None` when it is already
/// there.
pub fn plan_add(
    path: &Path,
    before: Option<String>,
    cli: &str,
) -> Result<Option<Change>, FileError> {
    let id = AgentId::ClaudeDesktop;
    let keys = DESKTOP_PATHS[0];
    let fields = desktop_fields(cli);
    let entry = Json::Object(fields.to_vec());
    let root = before
        .as_deref()
        .map(|text| parse(id, path, text))
        .transpose()?
        .flatten();
    let after = match (&root, before.as_deref()) {
        (Some(root), Some(text)) => match lookup(path, root, keys)? {
            Lookup::Found { object, index } => {
                let value = &jsonc::members(object)[index].value;
                if is_ours(id, value, cli) {
                    return Ok(None);
                }
                if matches!(value.kind, Kind::Object(_)) {
                    set_fields(path, text, &fields)?
                } else {
                    let splices = jsonc::replace(text, root, object, index, &entry);
                    checked_splice(path, text, &splices)?
                }
            }
            Lookup::Missing { object, depth } => {
                let value = keys[depth + 1..]
                    .iter()
                    .rev()
                    .fold(entry, |inner, key| Json::Object(vec![(key, inner)]));
                let splices = jsonc::insert(text, root, object, keys[depth], &value);
                checked_splice(path, text, &splices)?
            }
        },
        _ => {
            let bom = if before
                .as_deref()
                .is_some_and(|text| text.starts_with('\u{FEFF}'))
            {
                "\u{FEFF}"
            } else {
                ""
            };
            format!("{bom}{}", desktop_entry(cli))
        }
    };
    finish(path, before, after, cli)
}

/// Claude Desktop's config holding only Toolcrab's entry (`cli mcp --agent claude_desktop`):
/// what `plan_add` writes into a missing or empty file, and the preview of a connection.
pub fn desktop_entry(cli: &str) -> String {
    let keys = DESKTOP_PATHS[0];
    let entry = Json::Object(desktop_fields(cli).to_vec());
    jsonc::document(&Json::Object(vec![(
        keys[0],
        Json::Object(vec![(keys[1], entry)]),
    )]))
}

/// The members of Claude Desktop's entry for `cli mcp --agent claude_desktop`.
fn desktop_fields(cli: &str) -> [(&str, Json<'_>); 2] {
    [
        ("command", Json::Str(cli)),
        (
            "args",
            Json::Strs(connect::server_args(AgentId::ClaudeDesktop).to_vec()),
        ),
    ]
}

/// Claude Desktop's `text` with each of `fields` set in the existing entry object: a member
/// already holding exactly that value is left, another value is replaced, a missing one added.
fn set_fields(path: &Path, text: &str, fields: &[(&str, Json)]) -> Result<String, FileError> {
    let mut after = text.to_string();
    for (key, value) in fields {
        let root =
            parse(AgentId::ClaudeDesktop, path, &after)?.ok_or(FileError::Unsafe(path.into()))?;
        let mut keys = DESKTOP_PATHS[0].to_vec();
        keys.push(key);
        let splices = match lookup(path, &root, &keys)? {
            Lookup::Found { object, index } => {
                let old = &jsonc::members(object)[index].value;
                if holds(old, value) {
                    continue;
                }
                jsonc::replace(&after, &root, object, index, value)
            }
            Lookup::Missing { object, depth } if depth + 1 == keys.len() => {
                jsonc::insert(&after, &root, object, key, value)
            }
            Lookup::Missing { .. } => return Err(FileError::Unsafe(path.into())),
        };
        after = checked_splice(path, &after, &splices)?;
    }
    Ok(after)
}

/// Whether `old` is exactly `value`: a string, or an array of strings.
fn holds(old: &Value, value: &Json) -> bool {
    let is_text =
        |value: &Value, want: &str| matches!(&value.kind, Kind::String(text) if text == want);
    match (&old.kind, value) {
        (_, Json::Str(want)) => is_text(old, want),
        (Kind::Array(items), Json::Strs(want)) => {
            items.len() == want.len()
                && items
                    .iter()
                    .zip(want)
                    .all(|(item, want)| is_text(item, want))
        }
        _ => false,
    }
}

/// The change from `before` to `after`, offered only when `after` reads back connected.
fn finish(
    path: &Path,
    before: Option<String>,
    after: String,
    cli: &str,
) -> Result<Option<Change>, FileError> {
    if status(AgentId::ClaudeDesktop, path, Some(&after), cli) != Ok(Status::Connected) {
        return Err(FileError::Unsafe(path.into()));
    }
    Ok(Some(Change {
        path: path.into(),
        before,
        after,
    }))
}

/// `id`'s config at `path` (text `before`) without Toolcrab's entries that `takes` the program
/// of (`None`: the entry names none), whatever the rest of their command; for OpenCode from
/// both places. An object that held only the entry stays, empty. `None` when no entry goes.
pub fn plan_remove(
    id: AgentId,
    path: &Path,
    before: Option<String>,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<Option<Change>, FileError> {
    let Some(text) = before.as_deref() else {
        return Ok(None);
    };
    let mut after = text.to_string();
    for keys in paths(id) {
        let Some(root) = parse(id, path, &after)? else {
            return Ok(None);
        };
        if let Lookup::Found { object, index } = lookup(path, &root, keys)?
            && takes(program(id, &jsonc::members(object)[index].value))
        {
            let splices = jsonc::remove(&after, object, index);
            after = checked_splice(path, &after, &splices)?;
        }
    }
    if after == text {
        return Ok(None);
    }
    let left = parse(id, path, &after).and_then(|root| match root {
        Some(root) => Ok(entries(id, path, &root)?
            .iter()
            .any(|entry| takes(program(id, entry)))),
        None => Ok(false),
    });
    if left != Ok(false) {
        return Err(FileError::Unsafe(path.into()));
    }
    Ok(Some(Change {
        path: path.into(),
        before,
        after,
    }))
}

/// Writes `change`: first a copy of the current text to `<path>.toolcrab-backup` (none when
/// the file is new), then the new text through `System::replace_file`, refused when the file
/// no longer holds `change.before`. A read-only file is refused before anything is written.
pub fn apply(system: &dyn System, change: &Change) -> Result<(), FileError> {
    let path = &change.path;
    let unwritable = |path: &Path, error: io::Error| FileError::Unwritable {
        path: path.into(),
        reason: error.to_string(),
    };
    if system.is_read_only(path) {
        return Err(unwritable(path, io::Error::other("the file is read-only")));
    }
    match &change.before {
        Some(before) => {
            let backup = backup_path(path);
            system
                .write_backup(&backup, before.as_bytes())
                .map_err(|error| unwritable(&backup, error))?;
        }
        None => {
            if let Some(dir) = path.parent()
                && !system.exists(dir)
            {
                return Err(FileError::NoFolder(dir.into()));
            }
        }
    }
    system
        .replace_file(
            path,
            change.after.as_bytes(),
            change.before.as_deref().map(str::as_bytes),
        )
        .map_err(|error| match error {
            ReplaceError::Changed => FileError::Changed(path.clone()),
            ReplaceError::Io(error) => unwritable(path, error),
        })
}

/// The backup's path: `<path>.toolcrab-backup`.
pub(super) fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(BACKUP_SUFFIX);
    PathBuf::from(name)
}

fn paths(id: AgentId) -> &'static [&'static [&'static str]] {
    if id == AgentId::ClaudeDesktop {
        DESKTOP_PATHS
    } else {
        OPENCODE_PATHS
    }
}

/// The top-level object of `text`; `None` when the text is blank (taken as an empty config).
/// Claude Desktop's must also be strict JSON.
pub(super) fn parse(id: AgentId, path: &Path, text: &str) -> Result<Option<Value>, FileError> {
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if body.trim().is_empty() {
        return Ok(None);
    }
    let syntax = |line, column| FileError::Syntax {
        path: path.into(),
        line,
        column,
    };
    if id == AgentId::ClaudeDesktop
        && let Err(error) = serde_json::from_str::<serde_json::Value>(body)
    {
        return Err(syntax(error.line(), error.column()));
    }
    let root = jsonc::parse(text).map_err(|error| {
        let (line, column) = jsonc::line_column(text, error.offset);
        syntax(line, column)
    })?;
    if !matches!(root.kind, Kind::Object(_)) {
        return Err(FileError::NotObject {
            path: path.into(),
            key: String::new(),
        });
    }
    Ok(Some(root))
}

pub(super) fn lookup<'a>(
    path: &Path,
    root: &'a Value,
    keys: &[&str],
) -> Result<Lookup<'a>, FileError> {
    jsonc::lookup(root, keys).map_err(|error| match error {
        PathError::NotObject(depth) => FileError::NotObject {
            path: path.into(),
            key: keys[..depth].join("."),
        },
        PathError::Duplicate(depth) => FileError::Duplicate {
            path: path.into(),
            key: keys[..depth].join("."),
        },
    })
}

/// Every entry of Toolcrab's in `root`.
fn entries<'a>(id: AgentId, path: &Path, root: &'a Value) -> Result<Vec<&'a Value>, FileError> {
    let mut found = Vec::new();
    for keys in paths(id) {
        if let Lookup::Found { object, index } = lookup(path, root, keys)? {
            found.push(&jsonc::members(object)[index].value);
        }
    }
    Ok(found)
}

/// The program `entry` runs: Claude Desktop's `command`, the first item of OpenCode's.
fn program(id: AgentId, entry: &Value) -> Option<&str> {
    let command = &jsonc::field(entry, "command")?.kind;
    let command = match (id, command) {
        (AgentId::ClaudeDesktop, command) => command,
        (_, Kind::Array(items)) => &items.first()?.kind,
        _ => return None,
    };
    match command {
        Kind::String(text) => Some(text),
        _ => None,
    }
}

/// Whether `entry` runs `cli mcp`, further arguments and other fields aside.
fn is_ours(id: AgentId, entry: &Value, cli: &str) -> bool {
    let is_text = |value: Option<&Value>, want: &str| matches!(value.map(|value| &value.kind), Some(Kind::String(text)) if text == want);
    let starts_with = |value: Option<&Value>, want: &[&str]| match value.map(|value| &value.kind) {
        Some(Kind::Array(items)) => {
            items.len() >= want.len()
                && items
                    .iter()
                    .zip(want)
                    .all(|(item, want)| matches!(&item.kind, Kind::String(text) if text == want))
        }
        _ => false,
    };
    if id == AgentId::ClaudeDesktop {
        is_text(jsonc::field(entry, "command"), cli)
            && starts_with(jsonc::field(entry, "args"), &[SERVER_ARG])
    } else {
        is_text(jsonc::field(entry, "type"), "local")
            && starts_with(jsonc::field(entry, "command"), &[cli, SERVER_ARG])
    }
}

/// `text` with `splices`, refused unless every byte outside them is unchanged.
pub(super) fn checked_splice(
    path: &Path,
    text: &str,
    splices: &[Splice],
) -> Result<String, FileError> {
    let after = jsonc::splice(text, splices);
    let (Some(first), Some(last)) = (splices.first(), splices.last()) else {
        return Ok(after);
    };
    let (head, tail) = (&text[..first.range.start], &text[last.range.end..]);
    if after.len() < head.len() + tail.len() || !after.starts_with(head) || !after.ends_with(tail) {
        return Err(FileError::Unsafe(path.into()));
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{CLI, FakeSystem};
    use super::*;
    const DESKTOP: &str = "/home/me/.config/Claude/claude_desktop_config.json";
    const OPENCODE: &str = "/home/me/.config/opencode/opencode.jsonc";

    fn desktop_status(text: Option<&str>) -> Result<Status, FileError> {
        status(AgentId::ClaudeDesktop, Path::new(DESKTOP), text, CLI)
    }

    fn opencode_status(text: &str) -> Result<Status, FileError> {
        status(AgentId::OpenCode, Path::new(OPENCODE), Some(text), CLI)
    }

    fn add(before: Option<&str>) -> Result<Option<String>, FileError> {
        plan_add(Path::new(DESKTOP), before.map(str::to_string), CLI)
            .map(|change| change.map(|change| change.after))
    }

    fn remove(id: AgentId, before: &str) -> Result<Option<String>, FileError> {
        let path = if id == AgentId::ClaudeDesktop {
            DESKTOP
        } else {
            OPENCODE
        };
        plan_remove(id, Path::new(path), Some(before.into()), &|_| true)
            .map(|change| change.map(|c| c.after))
    }

    fn ours() -> String {
        format!(r#"{{"command": "{CLI}", "args": ["mcp"]}}"#)
    }

    #[test]
    fn desktop_status_reads_the_entry() {
        assert_eq!(desktop_status(None), Ok(Status::NotConnected));
        assert_eq!(desktop_status(Some("")), Ok(Status::NotConnected));
        assert_eq!(
            desktop_status(Some("\u{FEFF} \n")),
            Ok(Status::NotConnected)
        );
        assert_eq!(desktop_status(Some("{}")), Ok(Status::NotConnected));
        assert_eq!(
            desktop_status(Some(r#"{"mcpServers": {"other": {"command": "x"}}}"#)),
            Ok(Status::NotConnected)
        );
        let with = |entry: &str| format!(r#"{{"mcpServers": {{"toolcrab": {entry}}}}}"#);
        assert_eq!(desktop_status(Some(&with(&ours()))), Ok(Status::Connected));
        let env = format!(r#"{{"command": "{CLI}", "args": ["mcp"], "env": {{}}}}"#);
        assert_eq!(
            desktop_status(Some(&with(&env))),
            Ok(Status::Connected),
            "other fields aside"
        );
        let full = format!(r#"{{"command": "{CLI}", "args": ["mcp", "--full"]}}"#);
        assert_eq!(desktop_status(Some(&with(&full))), Ok(Status::Connected));
        assert_eq!(add(Some(&with(&full))), Ok(None), "kept as it is");
        let unnamed = format!(r#"{{"command": "{CLI}", "args": ["mcp"]}}"#);
        assert_eq!(
            add(Some(&with(&unnamed))),
            Ok(None),
            "an entry from before --agent is kept"
        );
        for stale in [
            r#"{"command": "/old/toolcrab", "args": ["mcp"]}"#.to_string(),
            format!(r#"{{"command": "{CLI}", "args": ["--full", "mcp"]}}"#),
            format!(r#"{{"command": "{CLI}", "args": []}}"#),
            format!(r#"{{"command": "{CLI}"}}"#),
            r#"{"url": "http://localhost:1"}"#.to_string(),
            "true".to_string(),
        ] {
            assert_eq!(
                desktop_status(Some(&with(&stale))),
                Ok(Status::Stale),
                "{stale}"
            );
        }
    }

    #[test]
    fn desktop_refuses_what_it_cannot_read_safely() {
        let path = PathBuf::from(DESKTOP);
        assert_eq!(
            desktop_status(Some("{\n  \"a\": 1,\n  \"b\" 2\n}")),
            Err(FileError::Syntax {
                path: path.clone(),
                line: 3,
                column: 7
            })
        );
        assert!(matches!(
            desktop_status(Some("{ // no comments in strict JSON\n}")),
            Err(FileError::Syntax { line: 1, .. })
        ),);
        assert!(matches!(
            desktop_status(Some("{\"a\": 1,}")),
            Err(FileError::Syntax { .. })
        ));
        assert_eq!(
            desktop_status(Some("[]")),
            Err(FileError::NotObject {
                path: path.clone(),
                key: String::new()
            })
        );
        assert_eq!(
            desktop_status(Some(r#"{"mcpServers": []}"#)),
            Err(FileError::NotObject {
                path: path.clone(),
                key: "mcpServers".into()
            })
        );
        let twice = format!(
            r#"{{"mcpServers": {{"toolcrab": {0}, "toolcrab": {0}}}}}"#,
            ours()
        );
        assert_eq!(
            desktop_status(Some(&twice)),
            Err(FileError::Duplicate {
                path: path.clone(),
                key: "mcpServers.toolcrab".into()
            })
        );
        assert_eq!(
            add(Some(&twice)),
            Err(FileError::Duplicate {
                path,
                key: "mcpServers.toolcrab".into()
            })
        );
        assert!(matches!(
            remove(AgentId::ClaudeDesktop, "{"),
            Err(FileError::Syntax { .. })
        ));
    }

    #[test]
    fn error_texts_name_the_place_not_the_content() {
        let error = desktop_status(Some("{\"token\": \"secret\" x}")).unwrap_err();
        let text = error.to_string();
        assert_eq!(
            text,
            format!("{DESKTOP} has a syntax error at line 1, column 20; fix it or connect by hand")
        );
        assert!(!text.contains("secret"));
    }

    #[test]
    fn desktop_add_to_a_missing_or_empty_file_writes_a_new_document() {
        let new = format!(
            "{{\n  \"mcpServers\": {{\n    \"toolcrab\": {{\n      \"command\": \"{CLI}\",\n      \"args\": [\"mcp\", \"--agent\", \"claude_desktop\"]\n    }}\n  }}\n}}\n"
        );
        assert_eq!(add(None), Ok(Some(new.clone())));
        assert_eq!(add(Some("")), Ok(Some(new.clone())));
        assert_eq!(add(Some("\u{FEFF}\n")), Ok(Some(format!("\u{FEFF}{new}"))));
    }

    #[test]
    fn desktop_add_creates_mcp_servers_and_keeps_the_rest() {
        let before = "{\n  \"globalShortcut\": \"Ctrl+Space\"\n}\n";
        let after = add(Some(before)).unwrap().unwrap();
        assert_eq!(
            after,
            format!(
                "{{\n  \"globalShortcut\": \"Ctrl+Space\",\n  \"mcpServers\": {{\n    \"toolcrab\": {{\n      \"command\": \"{CLI}\",\n      \"args\": [\"mcp\", \"--agent\", \"claude_desktop\"]\n    }}\n  }}\n}}\n"
            )
        );
        assert_eq!(add(Some(&after)), Ok(None), "already there");
        let removed = remove(AgentId::ClaudeDesktop, &after).unwrap().unwrap();
        assert_eq!(
            removed, "{\n  \"globalShortcut\": \"Ctrl+Space\",\n  \"mcpServers\": {}\n}\n",
            "the object Toolcrab made stays, empty"
        );
        assert_eq!(remove(AgentId::ClaudeDesktop, &removed), Ok(None));
    }

    #[test]
    fn desktop_add_then_remove_gives_back_the_bytes() {
        for before in [
            "{\r\n\t\"mcpServers\": {\r\n\t\t\"github\": {\r\n\t\t\t\"command\": \"npx\"\r\n\t\t}\r\n\t}\r\n}",
            "\u{FEFF}{\"mcpServers\":{\"a\":{\"command\":\"x\"}}}",
            "{\n  \"mcpServers\": {}\n}\n",
        ] {
            let after = add(Some(before)).unwrap().unwrap();
            assert_eq!(desktop_status(Some(&after)), Ok(Status::Connected));
            assert_eq!(
                remove(AgentId::ClaudeDesktop, &after),
                Ok(Some(before.to_string()))
            );
        }
    }

    /// `add` of `before`, checked to read back connected and to be already there.
    fn corrected(before: &str) -> String {
        let after = add(Some(before)).unwrap().unwrap();
        assert_eq!(desktop_status(Some(&after)), Ok(Status::Connected));
        assert_eq!(add(Some(&after)), Ok(None));
        after
    }

    #[test]
    fn desktop_add_corrects_a_stale_entry_in_place() {
        let before = "{\n  \"mcpServers\": {\n    \"toolcrab\": {\"command\": \"/old\", \"args\": [\"mcp\"]},\n    \"b\": {}\n  }\n}";
        assert_eq!(
            corrected(before),
            format!(
                "{{\n  \"mcpServers\": {{\n    \"toolcrab\": {{\"command\": \"{CLI}\", \"args\": [\"mcp\", \"--agent\", \"claude_desktop\"]}},\n    \"b\": {{}}\n  }}\n}}"
            )
        );
    }

    #[test]
    fn desktop_add_keeps_the_other_members_of_a_stale_entry() {
        let entry = |command: &str, args: &str| {
            format!(
                "{{\n  \"mcpServers\": {{\n    \"toolcrab\": {{\n      \"command\": \"{command}\",\n      \"args\": {args},\n      \"env\": {{ \"TOKEN\" :  \"x\" }}\n    }}\n  }}\n}}\n"
            )
        };
        assert_eq!(
            corrected(&entry("/old/toolcrab", "[ \"mcp\" ]")),
            entry(CLI, r#"["mcp", "--agent", "claude_desktop"]"#)
        );
    }

    #[test]
    fn desktop_add_sets_missing_or_wrong_args() {
        let missing = r#"{"mcpServers": {"toolcrab": {"command": "/old", "env": {}}}}"#;
        assert_eq!(
            corrected(missing),
            format!(
                r#"{{"mcpServers": {{"toolcrab": {{"command": "{CLI}", "env": {{}}, "args": ["mcp", "--agent", "claude_desktop"]}}}}}}"#
            )
        );
        let wrong = format!(
            r#"{{"mcpServers": {{"toolcrab": {{"args": ["--full", "mcp"], "command": "{CLI}"}}}}}}"#
        );
        assert_eq!(
            corrected(&wrong),
            format!(
                r#"{{"mcpServers": {{"toolcrab": {{"args": ["mcp", "--agent", "claude_desktop"], "command": "{CLI}"}}}}}}"#
            )
        );
        let neither = r#"{"mcpServers": {"toolcrab": {}}}"#;
        assert_eq!(
            corrected(neither),
            format!(
                "{{\"mcpServers\": {{\"toolcrab\": {{\n  \"command\": \"{CLI}\",\n  \"args\": [\"mcp\", \"--agent\", \"claude_desktop\"]\n}}}}}}"
            )
        );
    }

    #[test]
    fn desktop_add_replaces_a_stale_value_that_is_no_object() {
        assert_eq!(
            corrected("{\"mcpServers\": {\"toolcrab\": true, \"b\": 1}}"),
            format!(
                "{{\"mcpServers\": {{\"toolcrab\": {{\"command\": \"{CLI}\", \"args\": [\"mcp\", \"--agent\", \"claude_desktop\"]}}, \"b\": 1}}}}"
            )
        );
    }

    #[test]
    fn windows_paths_are_escaped() {
        let cli = r"C:\Program Files\Toolcrab\toolcrab.exe";
        let after = plan_add(Path::new(DESKTOP), None, cli)
            .unwrap()
            .unwrap()
            .after;
        assert!(after.contains(r#""command": "C:\\Program Files\\Toolcrab\\toolcrab.exe""#));
        let status = status(
            AgentId::ClaudeDesktop,
            Path::new(DESKTOP),
            Some(&after),
            cli,
        );
        assert_eq!(status, Ok(Status::Connected));
    }

    #[test]
    fn opencode_reads_both_shapes() {
        let local = format!(r#"{{"type": "local", "command": ["{CLI}", "mcp"]}}"#);
        let old = r#"{"type": "local", "command": ["/old/toolcrab", "mcp"]}"#;
        let v2 = |entry: &str| {
            format!("{{\n  // 2.x\n  \"mcp\": {{\"servers\": {{\"toolcrab\": {entry},}}}},\n}}")
        };
        let v1 = |entry: &str| format!("{{\n  /* 1.x */ \"mcp\": {{\"toolcrab\": {entry}}}\n}}");
        assert_eq!(opencode_status("{}"), Ok(Status::NotConnected));
        assert_eq!(opencode_status(&v2(&local)), Ok(Status::Connected));
        assert_eq!(opencode_status(&v1(&local)), Ok(Status::Connected));
        assert_eq!(opencode_status(&v2(old)), Ok(Status::Stale));
        assert_eq!(opencode_status(&v1(old)), Ok(Status::Stale));
        let full = format!(r#"{{"type": "local", "command": ["{CLI}", "mcp", "--full"]}}"#);
        assert_eq!(opencode_status(&v2(&full)), Ok(Status::Connected));
        let bare = format!(r#"{{"type": "local", "command": ["{CLI}"]}}"#);
        assert_eq!(opencode_status(&v2(&bare)), Ok(Status::Stale));
        let remote = r#"{"type": "remote", "url": "http://x"}"#;
        assert_eq!(opencode_status(&v1(remote)), Ok(Status::Stale));
        let both = |one: &str, two: &str| {
            format!("{{\"mcp\": {{\"servers\": {{\"toolcrab\": {one}}}, \"toolcrab\": {two}}}}}")
        };
        assert_eq!(
            opencode_status(&both(&local, &local)),
            Ok(Status::Connected)
        );
        assert_eq!(opencode_status(&both(&local, old)), Ok(Status::Stale));
        assert_eq!(
            opencode_status(r#"{"mcp": "x"}"#),
            Err(FileError::NotObject {
                path: OPENCODE.into(),
                key: "mcp".into()
            })
        );
    }

    #[test]
    fn opencode_remove_takes_both_shapes_and_keeps_comments() {
        let before = "{\n  // keep me\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"mcp\": {\n    \"servers\": {\n      \"toolcrab\": {\"type\": \"local\", \"command\": [\"/a\", \"mcp\"]}, // ours\n      \"other\": {\"type\": \"local\", \"command\": [\"x\"]},\n    },\n    \"toolcrab\": {\"type\": \"local\", \"command\": [\"/b\", \"mcp\"]},\n  },\n}\n";
        let after = remove(AgentId::OpenCode, before).unwrap().unwrap();
        assert_eq!(
            after,
            "{\n  // keep me\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"mcp\": {\n    \"servers\": { // ours\n      \"other\": {\"type\": \"local\", \"command\": [\"x\"]},\n    },\n  },\n}\n"
        );
        assert_eq!(opencode_status(&after), Ok(Status::NotConnected));
        assert_eq!(remove(AgentId::OpenCode, &after), Ok(None));
        assert_eq!(remove(AgentId::OpenCode, ""), Ok(None));
        assert_eq!(
            plan_remove(AgentId::OpenCode, Path::new(OPENCODE), None, &|_| true),
            Ok(None)
        );
    }

    #[test]
    fn apply_backs_up_then_replaces() {
        let path = Path::new(DESKTOP);
        let system = FakeSystem::default().file(path, "{}");
        let change = plan_add(path, read(&system, path).unwrap(), CLI)
            .unwrap()
            .unwrap();
        apply(&system, &change).unwrap();
        assert_eq!(system.text(path), Some(change.after.clone()));
        assert_eq!(system.text(&backup_path(path)).as_deref(), Some("{}"));
        assert_eq!(
            backup_path(path),
            PathBuf::from(format!("{DESKTOP}.toolcrab-backup"))
        );
    }

    #[test]
    fn apply_creates_a_missing_file_only_in_an_existing_folder() {
        let path = Path::new(DESKTOP);
        let change = plan_add(path, None, CLI).unwrap().unwrap();
        let empty = FakeSystem::default();
        assert_eq!(
            apply(&empty, &change),
            Err(FileError::NoFolder(path.parent().unwrap().into()))
        );
        assert!(empty.files.borrow().is_empty());
        let folder = FakeSystem::default().path(path.parent().unwrap());
        apply(&folder, &change).unwrap();
        assert_eq!(folder.text(path), Some(change.after));
        assert_eq!(folder.text(&backup_path(path)), None, "nothing to back up");
    }

    #[test]
    fn apply_refuses_a_file_changed_meanwhile() {
        let path = Path::new(DESKTOP);
        let system = FakeSystem::default().file(path, "{}");
        let change = plan_add(path, Some("{}".into()), CLI).unwrap().unwrap();
        system
            .files
            .borrow_mut()
            .insert(path.into(), b"{\"theme\": \"dark\"}".to_vec());
        assert_eq!(
            apply(&system, &change),
            Err(FileError::Changed(path.into()))
        );
        assert_eq!(system.text(path).as_deref(), Some("{\"theme\": \"dark\"}"));
        let created = FakeSystem::default()
            .path(path.parent().unwrap())
            .file(path, "{}");
        let change = plan_add(path, None, CLI).unwrap().unwrap();
        assert_eq!(
            apply(&created, &change),
            Err(FileError::Changed(path.into()))
        );
    }

    #[test]
    fn apply_refuses_a_read_only_file_before_the_backup() {
        let path = Path::new(DESKTOP);
        let mut system = FakeSystem::default().file(path, "{}");
        system.read_only.insert(path.into());
        let change = plan_add(path, Some("{}".into()), CLI).unwrap().unwrap();
        assert_eq!(
            apply(&system, &change),
            Err(FileError::Unwritable {
                path: path.into(),
                reason: "the file is read-only".into()
            })
        );
        assert_eq!(system.text(&backup_path(path)), None, "no backup written");
        assert_eq!(system.text(path).as_deref(), Some("{}"));
    }

    #[test]
    fn read_reports_unreadable_and_non_utf8_files() {
        let path = Path::new(DESKTOP);
        let mut system = FakeSystem::default();
        system.unreadable.insert(path.into());
        assert!(matches!(
            read(&system, path),
            Err(FileError::Unreadable { .. })
        ));
        let binary = FakeSystem::default();
        binary
            .files
            .borrow_mut()
            .insert(path.into(), vec![b'{', 0xFF, b'}']);
        assert_eq!(read(&binary, path), Err(FileError::NotUtf8(path.into())));
        assert_eq!(read(&FakeSystem::default(), path), Ok(None));
    }

    /// The real file system, in a temporary folder.
    mod real {
        use super::*;
        use crate::agents::RealSystem;
        use std::fs;
        use toolcrab_core::testing::{TempDir, assert_mode, set_mode};

        #[test]
        fn apply_writes_atomically_with_a_backup_and_no_temp_left() {
            let dir = TempDir::new("agents-config-apply");
            let path = dir.join("claude_desktop_config.json");
            fs::write(&path, "{\"a\": 1}\n").unwrap();
            let before = read(&RealSystem, &path).unwrap();
            let change = plan_add(&path, before, CLI).unwrap().unwrap();
            apply(&RealSystem, &change).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), change.after);
            assert_eq!(
                fs::read_to_string(backup_path(&path)).unwrap(),
                "{\"a\": 1}\n"
            );
            assert_mode(&backup_path(&path), 0o600);
            let mut names: Vec<String> = fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert_eq!(
                names,
                [
                    "claude_desktop_config.json",
                    "claude_desktop_config.json.toolcrab-backup"
                ]
            );
            let again = plan_remove(
                AgentId::ClaudeDesktop,
                &path,
                read(&RealSystem, &path).unwrap(),
                &|_| true,
            )
            .unwrap()
            .unwrap();
            apply(&RealSystem, &again).unwrap();
            assert_eq!(
                fs::read_to_string(backup_path(&path)).unwrap(),
                change.after,
                "overwritten"
            );
        }

        #[test]
        fn apply_keeps_the_permissions() {
            let dir = TempDir::new("agents-config-mode");
            let path = dir.join("opencode.json");
            fs::write(&path, r#"{"mcp": {"toolcrab": {}}}"#).unwrap();
            set_mode(&path, 0o640);
            let change = plan_remove(
                AgentId::OpenCode,
                &path,
                read(&RealSystem, &path).unwrap(),
                &|_| true,
            )
            .unwrap()
            .unwrap();
            apply(&RealSystem, &change).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"mcp": {}}"#);
            assert_mode(&path, 0o640);
        }

        #[cfg(unix)]
        #[test]
        fn apply_edits_a_links_target_and_keeps_the_link() {
            let dir = TempDir::new("agents-config-link");
            let target = dir.join("dotfiles-config.json");
            let link = dir.join("claude_desktop_config.json");
            fs::write(&target, "{}").unwrap();
            toolcrab_core::testing::symlink(&target, &link);
            let change = plan_add(&link, read(&RealSystem, &link).unwrap(), CLI)
                .unwrap()
                .unwrap();
            apply(&RealSystem, &change).unwrap();
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read_to_string(&target).unwrap(), change.after);
        }

        #[cfg(unix)]
        #[test]
        fn apply_refuses_a_read_only_file() {
            let dir = TempDir::new("agents-config-read-only");
            let path = dir.join("claude_desktop_config.json");
            fs::write(&path, "{}").unwrap();
            set_mode(&path, 0o444);
            let change = plan_add(&path, read(&RealSystem, &path).unwrap(), CLI)
                .unwrap()
                .unwrap();
            assert!(matches!(
                apply(&RealSystem, &change),
                Err(FileError::Unwritable { .. })
            ));
            assert!(matches!(
                RealSystem.replace_file(&path, b"mine", Some(b"{}")),
                Err(ReplaceError::Io(error)) if error.kind() == std::io::ErrorKind::PermissionDenied
            ));
            assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
            assert_mode(&path, 0o444);
            assert_eq!(
                fs::read_dir(dir.path()).unwrap().count(),
                1,
                "no backup, no temp"
            );
        }

        #[test]
        fn replace_refuses_a_changed_or_appeared_file() {
            let dir = TempDir::new("agents-config-changed");
            let path = dir.join("config.json");
            fs::write(&path, "new").unwrap();
            let refused = RealSystem.replace_file(&path, b"mine", Some(b"old"));
            assert!(matches!(refused, Err(ReplaceError::Changed)));
            let refused = RealSystem.replace_file(&path, b"mine", None);
            assert!(matches!(refused, Err(ReplaceError::Changed)));
            assert_eq!(fs::read_to_string(&path).unwrap(), "new");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no temp left");
            RealSystem
                .replace_file(&path, b"mine", Some(b"new"))
                .unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        }
    }
}
