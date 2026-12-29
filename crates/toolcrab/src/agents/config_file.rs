//! Toolcrab's entry in the JSON config files of Claude Desktop (`claude_desktop_config.json`,
//! strict JSON: `mcpServers.toolcrab = {command, args}`) and OpenCode (`opencode.json[c]`, with
//! comments: `{type: "local", command: [...]}` under `mcp.servers.toolcrab` (2.x) or `mcp.toolcrab`
//! (1.x)). [`desktop_status`] and [`opencode_status`] read it; [`plan_add`], [`plan_turn_on`] and [`plan_remove_at`] give the whole
//! text before and after one change of only the entry's bytes, checked before it is offered;
//! [`apply`] keeps a backup and writes it safely. [`plan_remove_at`] also takes the entry out of Claude
//! Code's `.claude.json` and Codex' `config.toml`; [`codex_held`] and [`hermes_held`] only look. Pure but for [`read`] and [`apply`], which go through [`System`];
//! both block, so never on the UI thread.

use std::fmt;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use toolcrab_core::fault::Fault;

use super::connect::{self, SERVER_NAME, Status};
use super::jsonc::{self, Json, Kind, Lookup, PathError, Splice, Value};
use super::{AgentId, Os, ReplaceError, System, home};

/// Appended to the config file's path for the copy kept before each write.
const BACKUP_SUFFIX: &str = ".toolcrab-backup";

/// Where an agent's config file can hold Toolcrab's entry.
struct Place {
    /// The keys from the top level to the entry.
    keys: &'static [&'static str],
    /// `None` when the agent's entries have no switch.
    switch: Option<Switch>,
}

impl Place {
    /// Whether it is OpenCode's `mcp.servers`.
    fn in_servers(&self) -> bool {
        self.keys.contains(&"servers")
    }
}

/// The entry's member that turns it on or off; without it the entry is on.
struct Switch {
    key: &'static str,
    /// The JSON text of the value that means on.
    on: &'static str,
}

const DESKTOP_KEYS: &[&str] = &["mcpServers", SERVER_NAME];
static MCP_SERVERS_PLACES: [Place; 1] = [Place {
    keys: DESKTOP_KEYS,
    switch: None,
}];
static OPENCODE_PLACES: [Place; 2] = [
    Place {
        keys: &["mcp", "servers", SERVER_NAME],
        switch: Some(Switch {
            key: "disabled",
            on: "false",
        }),
    },
    Place {
        keys: &["mcp", SERVER_NAME],
        switch: Some(Switch {
            key: "enabled",
            on: "true",
        }),
    },
];

/// The keys from the top level of a config file to an entry of Toolcrab's.
pub type Keys = Vec<String>;

/// Where Claude Code's own file holds the entry of the local scope of the folder `home`: under the
/// path as it is and with `/` for each `\\`.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
pub(super) fn local_scope_keys(home: &Path) -> [Keys; 2] {
    let home = home.to_string_lossy();
    [home.to_string(), home.replace('\\', "/")].map(|folder| {
        ["projects", &folder, "mcpServers", SERVER_NAME]
            .map(String::from)
            .to_vec()
    })
}

/// Every place of `id`'s JSON config file that a removal looks at: for Claude Code the user scope and
/// the local scope of the home folder, an error when that folder is unknown. Codex' TOML file has one
/// place, which these keys do not tell.
pub fn removal_places(os: Os, system: &dyn System, id: AgentId) -> Result<Vec<Keys>, FileError> {
    let mut keys = fixed_places(id);
    if id == AgentId::ClaudeCode {
        let home = home(system, os).ok_or(FileError::NoPath)?;
        keys.extend(local_scope_keys(&home));
    }
    Ok(keys)
}

/// One planned change of a config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    /// The text read; `None` when the file does not exist yet.
    pub before: Option<String>,
    pub after: String,
}

/// Why a config file was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unwritten {
    /// The file is marked read-only; nothing was tried.
    ReadOnly,
    Failed(Fault),
}

impl Unwritten {
    /// The raw detail for the log and the terminal, never for the screen.
    pub fn detail(&self) -> &str {
        match self {
            Unwritten::ReadOnly => "the file is read-only",
            Unwritten::Failed(fault) => &fault.reason,
        }
    }
}

/// Why a config file was not read or changed. The texts name the file and a line, never its
/// content: config files can hold tokens.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// The file's place is unknown: there is no home folder.
    NoPath,
    /// The folder the file belongs in does not exist.
    NoFolder(PathBuf),
    Unreadable {
        path: PathBuf,
        fault: Fault,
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
        why: Unwritten,
    },
}

impl FileError {
    /// `path` could not be read.
    fn unreadable(path: &Path, error: io::Error) -> Self {
        FileError::Unreadable {
            path: path.into(),
            fault: Fault::of(&error.into()),
        }
    }

    /// `path` could not be written.
    pub(super) fn not_written(path: &Path, error: impl Into<anyhow::Error>) -> Self {
        FileError::Unwritable {
            path: path.into(),
            why: Unwritten::Failed(Fault::of(&error.into())),
        }
    }

    /// Logs the raw detail that the text for the screen leaves out; nothing for the other errors,
    /// whose text says all. For a caller that shows the error on a screen: a terminal gets the
    /// detail in the command's own line, and the log goes to its stderr.
    pub(crate) fn log(&self) {
        match self {
            FileError::Unreadable { path, fault } => {
                log::warn!("cannot read {}: {}", path.display(), fault.reason);
            }
            FileError::Unwritable { path, why } => {
                log::warn!("cannot write {}: {}", path.display(), why.detail());
            }
            _ => {}
        }
    }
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
            FileError::Unreadable { path, fault } => write!(
                f,
                "cannot read {}: {}; check its permissions",
                path.display(),
                fault.reason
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
            FileError::Unwritable { path, why } => write!(
                f,
                "cannot write {}: {}; check its permissions",
                path.display(),
                why.detail()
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
        Err(error) => Err(FileError::unreadable(path, error)),
    }
}

/// Which place of its config file a version of OpenCode takes Toolcrab's entry from.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reads {
    /// Only `mcp.<name>`: before [`SERVERS_SINCE`]. A file with an `mcp.servers` is refused whole.
    Flat,
    /// `mcp.<name>`, without one `mcp.servers.<name>`: 1.x since [`SERVERS_SINCE`].
    FlatFirst,
    /// `mcp.servers.<name>`, without a valid one `mcp.<name>`: 2.x.
    ServersFirst,
}

/// The first OpenCode version that reads `mcp.servers`.
pub const SERVERS_SINCE: &str = "1.18.24";

impl Reads {
    pub const ALL: [Reads; 3] = [Reads::Flat, Reads::FlatFirst, Reads::ServersFirst];

    /// What the OpenCode `version` does.
    pub fn of(version: Release) -> Reads {
        if version[0] >= 2 {
            Reads::ServersFirst
        } else if release(SERVERS_SINCE).is_some_and(|since| version >= since) {
            Reads::FlatFirst
        } else {
            Reads::Flat
        }
    }
}

/// The major, minor and patch number of a version.
pub type Release = [u32; 3];

/// The version a program's `--version` prints in `output`: its first word of the form
/// `v?<major>.<minor>.<patch><suffix>` (`1.19.6`, `opencode v2.6.7`), the suffix aside. `None`
/// without one and for the `0.0.0-…` of a snapshot.
pub fn release(output: &str) -> Option<Release> {
    let numbers = |word: &str| -> Option<Release> {
        let mut parts = word.strip_prefix('v').unwrap_or(word).splitn(3, '.');
        let (major, minor, rest) = (parts.next()?, parts.next()?, parts.next()?);
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (patch, suffix) = rest.split_at(end);
        if suffix.starts_with('.') {
            return None;
        }
        Some([
            major.parse().ok()?,
            minor.parse().ok()?,
            patch.parse().ok()?,
        ])
    };
    output
        .split_whitespace()
        .find_map(numbers)
        .filter(|version| *version != [0; 3])
}

/// Whether `text` (of Claude Desktop's config file at `path`, `None`: no file) holds Toolcrab's
/// entry for `cli`. Never [`Status::Unknown`]: what cannot be read is an error.
pub fn desktop_status(path: &Path, text: Option<&str>, cli: &str) -> Result<Status, FileError> {
    let id = AgentId::ClaudeDesktop;
    let Some(root) = parse(id, path, text.unwrap_or_default())? else {
        return Ok(Status::NotConnected);
    };
    Ok(match entries(id, path, &root)?.first() {
        Some((_, entry)) => connect::entry_status(is_ours(id, entry, cli), true),
        None => Status::NotConnected,
    })
}

/// What an OpenCode that `reads` so makes of Toolcrab's entry for `cli` in `text` (of its config
/// file at `path`, `None`: no file): the status of the entry it takes, another one aside. A switch
/// it cannot read counts as off. `Ok(None)`: it refuses the whole file, with or without an entry.
/// Never [`Status::Unknown`]: what cannot be read is an error.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn opencode_status(
    reads: Reads,
    path: &Path,
    text: Option<&str>,
    cli: &str,
) -> Result<Option<Status>, FileError> {
    let id = AgentId::OpenCode;
    let text = text.unwrap_or_default();
    let Some(root) = parse(id, path, text)? else {
        return Ok(Some(Status::NotConnected));
    };
    let entries = entries(id, path, &root)?;
    if reads == Reads::Flat && has_servers(path, &root)? {
        return Ok(None);
    }
    Ok(Some(match taken(reads, text, &entries) {
        Some((place, entry)) => connect::entry_status(
            is_ours(id, entry, cli),
            turned_off(reads, place, text, entry).is_none(),
        ),
        None => Status::NotConnected,
    }))
}

/// Whether `root` groups servers under `mcp.servers`, which may also be a server of that name.
fn has_servers(path: &Path, root: &Value) -> Result<bool, FileError> {
    Ok(match lookup(path, root, &["mcp", "servers"])? {
        Lookup::Found { object, index } => {
            let servers = &jsonc::members(object)[index].value;
            ["type", "enabled"]
                .iter()
                .all(|key| jsonc::field(servers, key).is_none())
        }
        Lookup::Missing { .. } => false,
    })
}

/// The one of `entries` that an OpenCode takes that `reads` so.
fn taken<'a>(
    reads: Reads,
    text: &str,
    entries: &[(&'static Place, &'a Value)],
) -> Option<(&'static Place, &'a Value)> {
    let at = |servers: bool| {
        entries
            .iter()
            .copied()
            .find(|(place, _)| place.in_servers() == servers)
    };
    let (servers, flat) = (at(true), at(false));
    match reads {
        Reads::Flat => flat,
        Reads::FlatFirst => flat.or(servers),
        Reads::ServersFirst => servers
            .filter(|(place, entry)| flat.is_none() || is_valid(place, text, entry))
            .or(flat),
    }
}

/// Whether OpenCode 2.x takes `entry` for a server; it drops another one.
fn is_valid(place: &Place, text: &str, entry: &Value) -> bool {
    let is_text = |value: &Value| matches!(value.kind, Kind::String(_));
    let runs = match jsonc::field(entry, "type").map(|value| &value.kind) {
        Some(Kind::String(kind)) if kind == "local" => jsonc::field(entry, "command").is_some_and(
            |command| matches!(&command.kind, Kind::Array(items) if items.iter().all(is_text)),
        ),
        Some(Kind::String(kind)) if kind == "remote" => {
            jsonc::field(entry, "url").is_some_and(is_text)
        }
        _ => false,
    };
    let switch = place
        .switch
        .as_ref()
        .and_then(|switch| last_member(text, entry, switch.key));
    runs && switch.is_none_or(|(_, value)| matches!(value, "true" | "false"))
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
    let keys = DESKTOP_KEYS;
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
    let status = desktop_status(path, Some(&after), cli);
    finish(path, before, after, status == Ok(Status::Connected))
}

/// OpenCode's config at `path` (text `before`) with Toolcrab's entries for `cli` turned on that are
/// off for an OpenCode that `reads` so: only the switch's value changes. An entry it does not take
/// that runs another command stays as it is. `None` when none is turned off.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn plan_turn_on(
    path: &Path,
    before: Option<String>,
    cli: &str,
    reads: Reads,
) -> Result<Option<Change>, FileError> {
    let id = AgentId::OpenCode;
    let Some(text) = before.as_deref() else {
        return Ok(None);
    };
    let mut after = text.to_string();
    loop {
        let Some(root) = parse(id, path, &after)? else {
            return Ok(None);
        };
        let entries = entries(id, path, &root)?;
        let taken = taken(reads, &after, &entries).map(|(_, entry)| entry);
        let off = entries
            .iter()
            .filter(|(_, entry)| {
                taken.is_some_and(|taken| std::ptr::eq(taken, *entry)) || is_ours(id, entry, cli)
            })
            .find_map(|(place, entry)| Some((entry, turned_off(reads, place, &after, entry)?)));
        let Some((entry, (member, on))) = off else {
            break;
        };
        let splices = jsonc::replace(&after, &root, entry, member, &Json::Raw(on));
        after = checked_splice(path, &after, &splices)?;
    }
    if after == text {
        return Ok(None);
    }
    let status = opencode_status(reads, path, Some(&after), cli);
    finish(path, before, after, status == Ok(Some(Status::Connected)))
}

/// Claude Desktop's config holding only Toolcrab's entry (`cli mcp --agent claude_desktop`): what
/// [`plan_add`] writes into a missing or empty file.
pub fn desktop_entry(cli: &str) -> String {
    let keys = DESKTOP_KEYS;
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
        let mut keys = DESKTOP_KEYS.to_vec();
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

/// The change from `before` to `after`, offered only when `after` reads back as `wanted`.
fn finish(
    path: &Path,
    before: Option<String>,
    after: String,
    wanted: bool,
) -> Result<Option<Change>, FileError> {
    if !wanted {
        return Err(FileError::Unsafe(path.into()));
    }
    Ok(Some(Change {
        path: path.into(),
        before,
        after,
    }))
}

/// `id`'s config at `path` (text `before`) without Toolcrab's entries at `places` that `takes` the
/// program of (`None`: the entry names none), whatever the rest of their command. An object that
/// held only the entry stays, empty. `None` when no entry goes. For Codex `places` does not count, and
/// an entry that names no program stays whatever `takes` says.
pub fn plan_remove_at(
    id: AgentId,
    path: &Path,
    before: Option<String>,
    places: &[Keys],
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<Option<Change>, FileError> {
    if id == AgentId::Codex {
        return plan_remove_codex(path, before, takes);
    }
    remove_where(id, path, before, places, &|_, program| takes(program))
}

/// OpenCode's config at `path` (text `before`) made ready for a new entry: without the one that an
/// OpenCode that `reads` so takes, and without any other that `takes` the program of. `None` when no
/// entry goes.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
pub fn plan_replace(
    path: &Path,
    before: Option<String>,
    reads: Reads,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<Option<Change>, FileError> {
    let id = AgentId::OpenCode;
    let text = before.as_deref().unwrap_or_default();
    let Some(root) = parse(id, path, text)? else {
        return Ok(None);
    };
    let used = taken(reads, text, &entries(id, path, &root)?).map(|(place, _)| place.keys);
    remove_where(id, path, before, &fixed_places(id), &|keys, program| {
        used.is_some_and(|used| keys == used) || takes(program)
    })
}

/// `id`'s config at `path` (text `before`) without the entries at `places` that `goes` tells by their
/// keys and program. `None` when no entry goes.
fn remove_where(
    id: AgentId,
    path: &Path,
    before: Option<String>,
    places: &[Keys],
    goes: &dyn Fn(&[String], Option<&str>) -> bool,
) -> Result<Option<Change>, FileError> {
    let Some(text) = before.as_deref() else {
        return Ok(None);
    };
    let mut after = text.to_string();
    for keys in places {
        let Some(root) = parse(id, path, &after)? else {
            return Ok(None);
        };
        if let Lookup::Found { object, index } = lookup(path, &root, keys)?
            && goes(keys, program(id, &jsonc::members(object)[index].value))
        {
            let splices = jsonc::remove(&after, object, index);
            after = checked_splice(path, &after, &splices)?;
        }
    }
    if after == text {
        return Ok(None);
    }
    if holds_where(id, path, &after, places, goes) != Ok(false) {
        return Err(FileError::Unsafe(path.into()));
    }
    Ok(Some(Change {
        path: path.into(),
        before,
        after,
    }))
}

/// [`holds_entry_at`] the places that are the same on every computer: for OpenCode both, for Claude
/// Code only the user scope.
pub fn holds_entry(
    id: AgentId,
    path: &Path,
    text: &str,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<bool, FileError> {
    holds_entry_at(id, path, text, &fixed_places(id), takes)
}

/// Whether `text` of `id`'s config at `path` holds an entry of Toolcrab's at `places` that `takes` the
/// program of. For Codex `places` does not count.
pub fn holds_entry_at(
    id: AgentId,
    path: &Path,
    text: &str,
    places: &[Keys],
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<bool, FileError> {
    if id == AgentId::Codex {
        let held = codex_held(path, text)?;
        return Ok(matches!(held, Held::Entry(program) if takes(program.as_deref())));
    }
    holds_where(id, path, text, places, &|_, program| takes(program))
}

/// Whether `text` holds an entry that [`remove_where`] would take out.
fn holds_where(
    id: AgentId,
    path: &Path,
    text: &str,
    places: &[Keys],
    goes: &dyn Fn(&[String], Option<&str>) -> bool,
) -> Result<bool, FileError> {
    let Some(root) = parse(id, path, text)? else {
        return Ok(false);
    };
    for keys in places {
        if let Some(program) = program_at(id, path, &root, keys)?
            && goes(keys, program.as_deref())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a config file that is not JSON holds of Toolcrab's entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    No,
    /// An entry that runs this program (`None`: it names none).
    Entry(Option<String>),
    /// The file names Toolcrab outside a comment; its format cannot be read here.
    Named,
}

/// The table of Codex' `config.toml` that holds its MCP servers.
const CODEX_SERVERS: &str = "mcp_servers";

fn codex_table(path: &Path, text: &str) -> Result<toml::Table, FileError> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    toml::from_str(text).map_err(|error: toml::de::Error| {
        let offset = error.span().map_or(0, |span| span.start);
        let (line, column) = jsonc::line_column(text, offset);
        FileError::Syntax {
            path: path.into(),
            line,
            column,
        }
    })
}

/// What Codex' `config.toml` at `path` with this `text` holds.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
pub fn codex_held(path: &Path, text: &str) -> Result<Held, FileError> {
    let entry = codex_table(path, text)?;
    let entry = entry
        .get(CODEX_SERVERS)
        .and_then(|servers| servers.get(SERVER_NAME));
    Ok(entry.map_or(Held::No, |entry| {
        let program = entry.get("command").and_then(toml::Value::as_str);
        Held::Entry(program.map(str::to_string))
    }))
}

/// [`plan_remove_at`] of Codex, refused unless the new text reads as the old one without the entry.
fn plan_remove_codex(
    path: &Path,
    before: Option<String>,
    takes: &dyn Fn(Option<&str>) -> bool,
) -> Result<Option<Change>, FileError> {
    let Some(text) = before.as_deref() else {
        return Ok(None);
    };
    match codex_held(path, text)? {
        Held::Entry(Some(program)) if takes(Some(&program)) => {}
        _ => return Ok(None),
    }
    let mut wanted = codex_table(path, text)?;
    if let Some(servers) = wanted
        .get_mut(CODEX_SERVERS)
        .and_then(toml::Value::as_table_mut)
    {
        servers.remove(SERVER_NAME);
    }
    let after = without_codex_entry(text).ok_or_else(|| FileError::Unsafe(path.into()))?;
    let mut left = codex_table(path, &after).map_err(|_| FileError::Unsafe(path.into()))?;
    left.entry(CODEX_SERVERS)
        .or_insert_with(|| toml::Table::new().into());
    finish(path, before, after, left == wanted)
}

/// `text` of Codex' `config.toml` without Toolcrab's entry, in whichever form TOML writes it; every
/// byte outside the entry stays: the header of a `mcp_servers` that is left empty, blank lines, and
/// comments but those between the entry's own lines. `None` when it is not TOML.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
fn without_codex_entry(text: &str) -> Option<String> {
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let bom = &text[..text.len() - body.len()];
    let mut left = body.to_string();
    loop {
        let document = toml_edit::Document::parse(left.as_str()).ok()?;
        let cuts = codex_entry_cuts(&left, &document)?;
        if cuts.is_empty() {
            return Some(format!("{bom}{left}"));
        }
        for cut in cuts.into_iter().rev() {
            left.replace_range(cut, "");
        }
    }
}

/// The parts of `text`, ascending, to cut next so that Toolcrab's entry goes from `document`, which
/// was parsed from it; of an entry inside an inline `mcp_servers` one member at a time. Empty when no
/// entry is there, `None` when its place cannot be told.
fn codex_entry_cuts(text: &str, document: &toml_edit::Document<&str>) -> Option<Vec<Range<usize>>> {
    let entry = match document.get(CODEX_SERVERS) {
        Some(toml_edit::Item::Table(servers)) => servers.get_key_value(SERVER_NAME),
        Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(servers))) => {
            return match servers.get_key_value(SERVER_NAME) {
                Some((key, member)) => member_cuts(text, key, member),
                None => Some(Vec::new()),
            };
        }
        _ => None,
    };
    let mut statements = Vec::new();
    if let Some((key, entry)) = entry {
        push_statements(key, entry, &mut statements)?;
    }
    statements.sort_by_key(|range| range.start);
    let mut cuts: Vec<Range<usize>> = Vec::new();
    for range in statements {
        let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
        let end = text[range.end..]
            .find('\n')
            .map_or(text.len(), |at| range.end + at + 1);
        match cuts.last_mut() {
            Some(last) if only_comments(&text[last.end..start]) => last.end = end,
            _ => cuts.push(start..end),
        }
    }
    Some(cuts)
}

/// Whether `lines` are blank or comments.
fn only_comments(lines: &str) -> bool {
    lines
        .lines()
        .map(str::trim_start)
        .all(|line| line.is_empty() || line.starts_with('#'))
}

/// Adds the place of every table header and every `key = value` that makes up `item` at `key`.
fn push_statements(
    key: &toml_edit::Key,
    item: &toml_edit::Item,
    out: &mut Vec<Range<usize>>,
) -> Option<()> {
    let tables: Vec<&toml_edit::Table> = match item {
        toml_edit::Item::None => Vec::new(),
        toml_edit::Item::Value(value) => {
            out.push(key.span()?.start..value.span()?.end);
            Vec::new()
        }
        toml_edit::Item::Table(table) => vec![table],
        toml_edit::Item::ArrayOfTables(tables) => tables.iter().collect(),
    };
    for table in tables {
        if !table.is_implicit() {
            out.push(table.span()?);
        }
        for (name, _) in table.iter() {
            let (key, item) = table.get_key_value(name)?;
            push_statements(key, item, out)?;
        }
    }
    Some(())
}

/// The cuts that take the member `key` = `member` out of its inline table in `text`, with one comma;
/// of a member written with dotted keys its first part.
fn member_cuts<'a>(
    text: &str,
    mut key: &'a toml_edit::Key,
    mut member: &'a toml_edit::Item,
) -> Option<Vec<Range<usize>>> {
    while let Some(table) = member.as_inline_table().filter(|table| table.is_dotted()) {
        let (name, _) = table.iter().next()?;
        (key, member) = table.get_key_value(name)?;
    }
    let before = key.leaf_decor().prefix()?.span()?;
    let (start, end) = (before.end, member.span()?.end);
    let after = skip_comments(text, end);
    let comma_before = text[..before.start].ends_with(',');
    let (cut, second) = if text[after..].starts_with(',') {
        let next = after + 1;
        let blank = text[next..].len() - text[next..].trim_start().len();
        if text[end..after].contains('#') {
            (start..end, Some(after..next))
        } else {
            (start..next + blank, None)
        }
    } else if !comma_before {
        (start..end, None)
    } else if text[before.clone()].contains('#') {
        (before.start - 1..before.start, Some(start..end))
    } else {
        (before.start - 1..end, None)
    };
    Some(std::iter::once(cut).chain(second).collect())
}

/// The first place in `text` from `at` on that is neither blank nor in a comment.
fn skip_comments(text: &str, at: usize) -> usize {
    let rest = text[at..].trim_start();
    let at = text.len() - rest.len();
    match rest.strip_prefix('#') {
        Some(comment) => {
            let line = comment.find('\n').unwrap_or(comment.len());
            skip_comments(text, at + 1 + line)
        }
        None => at,
    }
}

/// What Hermes' `config.yaml` with this `text` holds; never [`Held::Entry`].
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
pub fn hermes_held(text: &str) -> Held {
    let named = text
        .lines()
        .any(|line| !line.trim_start().starts_with('#') && line.contains(SERVER_NAME));
    if named { Held::Named } else { Held::No }
}

/// Writes `change`: first a copy of the current text to `<path>.toolcrab-backup` (none when the
/// file is new), then the new text through [`System::replace_file`], refused when the file no
/// longer holds `change.before`. A read-only file is refused before anything is written.
pub fn apply(system: &dyn System, change: &Change) -> Result<(), FileError> {
    let path = &change.path;
    if system.is_read_only(path) {
        return Err(FileError::Unwritable {
            path: path.clone(),
            why: Unwritten::ReadOnly,
        });
    }
    match &change.before {
        Some(before) => {
            let backup = backup_path(path);
            system
                .write_backup(&backup, before.as_bytes())
                .map_err(|error| FileError::not_written(&backup, error))?;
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
            ReplaceError::Io(error) => FileError::not_written(path, error),
        })
}

/// The backup's path: `<path>.toolcrab-backup`.
pub(crate) fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(BACKUP_SUFFIX);
    PathBuf::from(name)
}

fn places(id: AgentId) -> &'static [Place] {
    if id == AgentId::OpenCode {
        &OPENCODE_PLACES
    } else {
        &MCP_SERVERS_PLACES
    }
}

/// The keys of [`places`].
fn fixed_places(id: AgentId) -> Vec<Keys> {
    places(id)
        .iter()
        .map(|place| place.keys.iter().copied().map(String::from).collect())
        .collect()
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
    keys: &[impl AsRef<str>],
) -> Result<Lookup<'a>, FileError> {
    let keys: Vec<&str> = keys.iter().map(AsRef::as_ref).collect();
    jsonc::lookup(root, &keys).map_err(|error| match error {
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

/// The program of the entry of `id` at `keys` in `root` (`Some(None)`: it names none); `None` when no
/// entry is there.
pub(super) fn program_at(
    id: AgentId,
    path: &Path,
    root: &Value,
    keys: &[String],
) -> Result<Option<Option<String>>, FileError> {
    Ok(match lookup(path, root, keys)? {
        Lookup::Found { object, index } => {
            Some(program(id, &jsonc::members(object)[index].value).map(str::to_string))
        }
        Lookup::Missing { .. } => None,
    })
}

/// Every entry of Toolcrab's in `root`, with its place.
fn entries<'a>(
    id: AgentId,
    path: &Path,
    root: &'a Value,
) -> Result<Vec<(&'static Place, &'a Value)>, FileError> {
    let mut found = Vec::new();
    for place in places(id) {
        if let Lookup::Found { object, index } = lookup(path, root, place.keys)? {
            found.push((place, &jsonc::members(object)[index].value));
        }
    }
    Ok(found)
}

/// The index of the member of `entry` (at `place` in `text`) that turns it off for an OpenCode that
/// `reads` so, with the value that turns it on; `None` when it is on. Of a repeated member the last
/// one counts.
fn turned_off(
    reads: Reads,
    place: &Place,
    text: &str,
    entry: &Value,
) -> Option<(usize, &'static str)> {
    let switch = place.switch.as_ref()?;
    if reads != Reads::FlatFirst {
        let (index, value) = last_member(text, entry, switch.key)?;
        return (value != switch.on).then_some((index, switch.on));
    }
    let disabled = last_member(text, entry, "disabled");
    if let Some((index, value)) = disabled
        && place.in_servers()
        && !matches!(value, "true" | "false")
    {
        return Some((index, "false"));
    }
    match (last_member(text, entry, "enabled"), disabled) {
        (Some((index, value)), _) => (value != "true").then_some((index, "true")),
        (None, Some((index, value))) => (value == "true").then_some((index, "false")),
        (None, None) => None,
    }
}

/// The last member `key` of `entry` in `text`: its index and the source of its value.
fn last_member<'a>(text: &'a str, entry: &Value, key: &str) -> Option<(usize, &'a str)> {
    let members = jsonc::members(entry);
    let index = members.iter().rposition(|member| member.key == key)?;
    Some((index, jsonc::source(text, &members[index].value)))
}

/// The program `entry` runs: the first item of OpenCode's `command`, any other agent's `command`.
fn program(id: AgentId, entry: &Value) -> Option<&str> {
    let command = &jsonc::field(entry, "command")?.kind;
    let command = match (id, command) {
        (AgentId::OpenCode, Kind::Array(items)) => &items.first()?.kind,
        (AgentId::OpenCode, _) => return None,
        (_, command) => command,
    };
    match command {
        Kind::String(text) => Some(text),
        _ => None,
    }
}

/// Whether `entry` runs `cli` as [`connect::starts_server`] takes its arguments, its other fields
/// aside.
fn is_ours(id: AgentId, entry: &Value, cli: &str) -> bool {
    let texts = |key: &str| match jsonc::field(entry, key).map(|value| &value.kind) {
        Some(Kind::Array(items)) => items
            .iter()
            .map(|item| match &item.kind {
                Kind::String(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let is_text = |key: &str, want: &str| matches!(jsonc::field(entry, key).map(|value| &value.kind), Some(Kind::String(text)) if text == want);
    if id == AgentId::ClaudeDesktop {
        is_text("command", cli)
            && texts("args").is_some_and(|args| connect::starts_server(id, &args))
    } else {
        is_text("type", "local")
            && texts("command").is_some_and(|command| {
                command.split_first().is_some_and(|(program, args)| {
                    *program == cli && connect::starts_server(id, args)
                })
            })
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
    use super::super::tests::{CLI, FakeSystem, unix_home};
    use super::*;
    use toolcrab_core::fault::Cause;
    use toolcrab_core::testing::{capture_logs, logged_here};
    const DESKTOP: &str = "/home/me/.config/Claude/claude_desktop_config.json";
    const OPENCODE: &str = "/home/me/.config/opencode/opencode.jsonc";

    fn desktop_status(text: Option<&str>) -> Result<Status, FileError> {
        super::desktop_status(Path::new(DESKTOP), text, CLI)
    }

    fn opencode_status(text: &str) -> Result<Status, FileError> {
        read_by(Reads::ServersFirst, text).map(Option::unwrap)
    }

    fn read_by(reads: Reads, text: &str) -> Result<Option<Status>, FileError> {
        super::opencode_status(reads, Path::new(OPENCODE), Some(text), CLI)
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
        plan_remove_at(
            id,
            Path::new(path),
            Some(before.into()),
            &fixed_places(id),
            &|_| true,
        )
        .map(|change| change.map(|c| c.after))
    }

    fn ours() -> String {
        format!(r#"{{"command": "{CLI}", "args": ["mcp"]}}"#)
    }

    #[test]
    fn claude_codes_entry_goes_and_every_other_byte_stays() {
        let head = "{\r\n  \"oauth\": {\"x\" : [1,2]},\r\n  \"mcpServers\": {\r\n    \"a\": {\"command\":\"a\"}";
        let tail = "\r\n  },\r\n  \"projects\": {\"/p\": {\"mcpServers\": {}}}\r\n}";
        let entry = format!(
            ",\r\n    \"toolcrab\": {{\"type\": \"stdio\", \"command\": \"{CLI}\", \"args\": [\"mcp\"], \"env\": {{}}}}"
        );
        let path = Path::new("/home/me/.claude.json");
        let change = |text: String| {
            let id = AgentId::ClaudeCode;
            plan_remove_at(id, path, Some(text), &fixed_places(id), &|program| {
                program == Some(CLI)
            })
            .map(|change| change.map(|change| change.after))
        };
        assert_eq!(
            change(format!("{head}{entry}{tail}")),
            Ok(Some(format!("{head}{tail}")))
        );
        assert_eq!(change(format!("{head}{tail}")), Ok(None));
        let other = entry.replace(CLI, "/other/toolcrab");
        assert_eq!(change(format!("{head}{other}{tail}")), Ok(None));
    }

    #[test]
    fn codex_config_tells_the_entry_and_its_program_in_every_toml_form() {
        let held = |text: &str| codex_held(Path::new("/c/config.toml"), text);
        let runs = |program: &str| Ok(Held::Entry(Some(program.into())));
        for text in [
            "[mcp_servers.toolcrab]\ncommand = \"/a\"\nargs = [\"mcp\"]\n",
            "\u{FEFF}[mcp_servers.\"toolcrab\"]\r\ncommand = '/a'\r\n",
            "mcp_servers.toolcrab.command = \"/a\"",
            "mcp_servers = { toolcrab = { command = \"/a\" } }",
            "[mcp_servers.toolcrab.env]\nA = \"1\"\n[mcp_servers.toolcrab]\ncommand = \"/a\"",
        ] {
            assert_eq!(held(text), runs("/a"), "{text}");
        }
        for text in [
            "",
            "model = \"toolcrab\"",
            "# [mcp_servers.toolcrab]",
            "[mcp_servers.toolcrab-notes]\ncommand = \"/a\"",
            "[projects.toolcrab]\ncommand = \"/a\"",
            "mcp_servers = 1",
        ] {
            assert_eq!(held(text), Ok(Held::No), "{text}");
        }
        assert_eq!(
            held("[mcp_servers.toolcrab]\nurl = \"x\""),
            Ok(Held::Entry(None))
        );
        let broken = held("model = \"m\"\n[mcp_servers.toolcrab\n");
        assert!(
            matches!(broken, Err(FileError::Syntax { line: 2, .. })),
            "{broken:?}"
        );
    }

    /// `text` of Codex' config without the entry that runs `/a`.
    fn codex_without(text: &str) -> Result<Option<String>, FileError> {
        let path = Path::new("/c/config.toml");
        let change = plan_remove_at(AgentId::Codex, path, Some(text.into()), &[], &|program| {
            program == Some("/a")
        })?;
        Ok(change.map(|change| {
            assert_eq!(change.before.as_deref(), Some(text));
            change.after
        }))
    }

    #[test]
    fn codexs_entry_goes_in_every_toml_form_and_every_other_byte_stays() {
        let table = "[mcp_servers.toolcrab]\ncommand = \"/a\"\nargs = [\n  \"mcp\", # it\n]\n";
        let env = "[mcp_servers.toolcrab.env]\nA = \"1\"\n";
        let head =
            "# mine\nmodel  =  'm' # keep\n\n[mcp_servers.a] # a\ncommand = \"a\"\n# of a\n\n";
        let tail = "\n# of b\n[mcp_servers.b]\ncommand=\"b\"\n[projects.\"/p\"]\ntrust = 1";
        for (name, text, left) in [
            ("alone", table.into(), String::new()),
            ("first", format!("{table}{tail}"), tail.into()),
            ("last", format!("{head}{table}"), head.into()),
            ("between", format!("{head}{table}{tail}"), format!("{head}{tail}")),
            (
                "no final newline",
                format!("{head}{}", table.trim_end()),
                head.into(),
            ),
            (
                "sub-table right after",
                format!("{head}{table}\n# our env\n{env}{tail}"),
                format!("{head}{tail}"),
            ),
            (
                "sub-table first, another server between",
                format!("{env}{tail}\n{table}"),
                format!("{tail}\n"),
            ),
            (
                "comments inside",
                format!("{head}[mcp_servers.toolcrab] # ours\n# in\n\n  command = \"/a\" # x\n# after\n{tail}"),
                format!("{head}# after\n{tail}"),
            ),
            (
                "quoted keys and spaces",
                "x = 1\n  [ mcp_servers . \"toolcrab\" ]\n\t'command' = '/a'\n".into(),
                "x = 1\n".into(),
            ),
            (
                "a string that looks like a table",
                format!("n = \"\"\"\n{table}\"\"\"\n{table}"),
                format!("n = \"\"\"\n{table}\"\"\"\n"),
            ),
            (
                "the user's own header",
                format!("[mcp_servers]\n{table}"),
                "[mcp_servers]\n".into(),
            ),
            (
                "a member of the user's table",
                "[mcp_servers]\na = {}\ntoolcrab = { command = \"/a\" } # x\nb = {}\n".into(),
                "[mcp_servers]\na = {}\nb = {}\n".into(),
            ),
            (
                "dotted at the top",
                "mcp_servers.toolcrab.command = \"/a\"\nmodel = 1\nmcp_servers.toolcrab.args = []\nmcp_servers.b.command = \"b\"\n".into(),
                "model = 1\nmcp_servers.b.command = \"b\"\n".into(),
            ),
            (
                "dotted in the table",
                "[mcp_servers]\ntoolcrab.command = \"/a\"\ntoolcrab.env.A = \"1\"\nb.command = \"b\"\n".into(),
                "[mcp_servers]\nb.command = \"b\"\n".into(),
            ),
        ] {
            assert_eq!(codex_without(&text), Ok(Some(left.clone())), "{name}");
            let (dos, dos_left) = (text.replace('\n', "\r\n"), left.replace('\n', "\r\n"));
            assert_eq!(codex_without(&dos), Ok(Some(dos_left)), "{name}, CRLF");
            let bom = |text: &str| format!("\u{FEFF}{text}");
            assert_eq!(codex_without(&bom(&text)), Ok(Some(bom(&left))), "{name}, BOM");
            assert_eq!(codex_without(&left), Ok(None), "{name}, again");
        }
        assert_eq!(
            codex_without(&format!("a = 1\r\nb = 2\n{table}[c]\r\nd = 1\n")),
            Ok(Some("a = 1\r\nb = 2\n[c]\r\nd = 1\n".into()))
        );
    }

    #[test]
    fn codexs_entry_goes_from_an_inline_table_with_one_comma() {
        let ours = "toolcrab = { command = \"/a\", args = [\"mcp\"] }";
        for (inside, left) in [
            (format!(" {ours} "), "  "),
            (ours.into(), ""),
            (
                format!(" {ours}, b = {{ command = \"b\" }} "),
                " b = { command = \"b\" } ",
            ),
            (format!(" b = {{}}, {ours} "), " b = {} "),
            (format!("b={{}},{ours}"), "b={}"),
            (format!(" b = {{}}, {ours} , c = {{}} "), " b = {}, c = {} "),
            (
                " toolcrab.command = \"/a\", b.x = 1, toolcrab.args = [], toolcrab.env.A = \"1\" "
                    .into(),
                " b.x = 1 ",
            ),
            (
                format!("\n  b = {{}}, # of b\n  {ours}\n"),
                "\n  b = {} # of b\n  \n",
            ),
            (
                format!("\n  {ours}, # ours\n  b = {{}},\n"),
                "\n  # ours\n  b = {},\n",
            ),
            (
                format!("\n  {ours} # ours\n  , b = {{}}\n"),
                "\n   # ours\n   b = {}\n",
            ),
        ] {
            let text = |inside: &str| format!("x = 1\nmcp_servers = {{{inside}}} # end\ny = 2");
            assert_eq!(
                codex_without(&text(&inside)),
                Ok(Some(text(left))),
                "{inside}"
            );
        }
    }

    #[test]
    fn a_codex_config_without_an_entry_to_take_is_not_edited() {
        for text in [
            "",
            "# [mcp_servers.toolcrab]\n",
            "[mcp_servers.b]\ncommand = \"/a\"\n",
            "[mcp_servers.toolcrab]\ncommand = \"/other\"\n",
            "[mcp_servers.toolcrab]\nurl = \"x\"\n",
            "[[mcp_servers.toolcrab]]\ncommand = \"/a\"\n",
            "mcp_servers = 1\n",
        ] {
            assert_eq!(codex_without(text), Ok(None), "{text}");
        }
        let untold = "[mcp_servers.toolcrab]\nurl = \"x\"\n";
        let all = |text: &str| {
            let path = Path::new("/c/config.toml");
            plan_remove_at(AgentId::Codex, path, Some(text.into()), &[], &|_| true)
        };
        assert_eq!(all(untold), Ok(None), "no program is told");
        for (text, line) in [
            (
                "[mcp_servers.toolcrab]\ncommand = \"/a\"\ncommand = \"/a\"\n",
                3,
            ),
            (
                "[mcp_servers.toolcrab]\ncommand = \"/a\"\n[mcp_servers.toolcrab]\n",
                3,
            ),
            ("[mcp_servers.toolcrab]\ncommand = \"/a\"\nargs = [\n", 3),
            ("[mcp_servers.toolcrab]\ncommand = \"/a\"\nx = {\"\n", 3),
        ] {
            let error = codex_without(text);
            assert!(
                matches!(error, Err(FileError::Syntax { line: at, .. }) if at == line),
                "{text}: {error:?}"
            );
        }
    }

    #[test]
    fn hermes_config_is_named_unless_toolcrab_is_only_in_comments() {
        for text in [
            "mcp_servers:\n  toolcrab:\n    command: /a\n",
            "mcp_servers: {toolcrab: {command: /a}}",
            "mcp_servers:\r\n  \"toolcrab\": # ours\r\n",
        ] {
            assert_eq!(hermes_held(text), Held::Named, "{text}");
        }
        for text in [
            "",
            "mcp_servers: {}\n",
            "  # toolcrab:\n#toolcrab\nmodel: x\n",
        ] {
            assert_eq!(hermes_held(text), Held::No, "{text}");
        }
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
        let status = super::desktop_status(Path::new(DESKTOP), Some(&after), cli);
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
        assert_eq!(opencode_status(&both(&local, old)), Ok(Status::Connected));
        assert_eq!(opencode_status(&both(old, &local)), Ok(Status::Stale));
        assert_eq!(
            opencode_status(r#"{"mcp": "x"}"#),
            Err(FileError::NotObject {
                path: OPENCODE.into(),
                key: "mcp".into()
            })
        );
    }

    const LOCAL: &str = r#""type": "local", "command": ["CLI", "mcp"]"#;

    /// OpenCode's config with an entry of `members` in the 2.x place.
    fn opencode_v2(members: &str) -> String {
        format!(r#"{{"mcp": {{"servers": {{"toolcrab": {{{members}}}}}}}}}"#).replace("CLI", CLI)
    }

    /// OpenCode's config with an entry of `members` in the 1.x place.
    fn opencode_v1(members: &str) -> String {
        format!(r#"{{"mcp": {{"toolcrab": {{{members}}}}}}}"#).replace("CLI", CLI)
    }

    fn turn_on(before: &str) -> Result<Option<String>, FileError> {
        turn_on_by(Reads::ServersFirst, before)
    }

    fn turn_on_by(reads: Reads, before: &str) -> Result<Option<String>, FileError> {
        plan_turn_on(Path::new(OPENCODE), Some(before.into()), CLI, reads)
            .map(|change| change.map(|change| change.after))
    }

    #[test]
    fn opencode_status_reads_the_switch_of_each_place() {
        let v2 = |switch: &str| opencode_status(&opencode_v2(&format!("{LOCAL}{switch}")));
        let v1 = |switch: &str| opencode_status(&opencode_v1(&format!("{LOCAL}{switch}")));
        assert_eq!(v2(""), Ok(Status::Connected));
        assert_eq!(v2(r#", "disabled": false"#), Ok(Status::Connected));
        assert_eq!(v2(r#", "disabled": true"#), Ok(Status::Disabled));
        assert_eq!(v1(""), Ok(Status::Connected));
        assert_eq!(v1(r#", "enabled": true"#), Ok(Status::Connected));
        assert_eq!(v1(r#", "enabled": false"#), Ok(Status::Disabled));
        assert_eq!(
            v2(r#", "enabled": false"#),
            Ok(Status::Connected),
            "OpenCode ignores the 1.x switch in the 2.x place"
        );
        assert_eq!(
            v1(r#", "disabled": true"#),
            Ok(Status::Connected),
            "and the 2.x switch in the 1.x place"
        );
        assert_eq!(
            v2(r#", "disabled": true, "disabled": false"#),
            Ok(Status::Connected),
            "the last one counts"
        );
        assert_eq!(
            v2(r#", "disabled": false, "disabled": true"#),
            Ok(Status::Disabled)
        );
        for wrong in [r#""false""#, r#""true""#, "0", "1", "null", "[]", "{}"] {
            assert_eq!(
                v2(&format!(r#", "disabled": {wrong}"#)),
                Ok(Status::Disabled),
                "{wrong}"
            );
            assert_eq!(
                v1(&format!(r#", "enabled": {wrong}"#)),
                Ok(Status::Disabled),
                "{wrong}"
            );
        }
    }

    #[test]
    fn an_opencode_entry_with_another_command_is_stale_whatever_its_switch() {
        for switch in ["", r#", "disabled": true"#, r#", "disabled": false"#] {
            for command in [r#"["/old/toolcrab", "mcp"]"#, r#"["CLI", "serve"]"#] {
                let members = format!(r#""type": "local", "command": {command}{switch}"#);
                let text = opencode_v2(&members);
                assert_eq!(opencode_status(&text), Ok(Status::Stale), "{text}");
                let text = opencode_v1(&members.replace("disabled", "enabled"));
                assert_eq!(opencode_status(&text), Ok(Status::Stale), "{text}");
            }
        }
        let off = opencode_v2(r#""type": "local", "command": ["/old", "mcp"], "disabled": true"#);
        assert_eq!(turn_on(&off), Err(FileError::Unsafe(OPENCODE.into())));
    }

    /// OpenCode's config with an entry of these members in the 2.x place and in the 1.x place.
    fn opencode_both(servers: &str, flat: &str) -> String {
        format!(
            r#"{{"mcp": {{"servers": {{"toolcrab": {{{servers}}}}}, "toolcrab": {{{flat}}}}}}}"#
        )
        .replace("CLI", CLI)
    }

    #[test]
    fn with_both_places_filled_the_one_the_version_takes_decides() {
        let (on2, off2) = (r#", "disabled": false"#, r#", "disabled": true"#);
        let (on1, off1) = (r#", "enabled": true"#, r#", "enabled": false"#);
        let (on, off) = (Status::Connected, Status::Disabled);
        for (servers, flat, by_servers, by_flat) in [
            (on2, on1, &on, &on),
            ("", "", &on, &on),
            (on2, off1, &on, &off),
            (off2, on1, &off, &on),
            (off2, off1, &off, &off),
        ] {
            let text = opencode_both(&format!("{LOCAL}{servers}"), &format!("{LOCAL}{flat}"));
            for (reads, expected) in [
                (Reads::ServersFirst, Some(by_servers)),
                (Reads::FlatFirst, Some(by_flat)),
                (Reads::Flat, None),
            ] {
                let read = read_by(reads, &text).unwrap();
                assert_eq!(read.as_ref(), expected, "{reads:?} {text}");
                if expected == Some(&off) {
                    let turned_on =
                        opencode_both(&format!("{LOCAL}{on2}"), &format!("{LOCAL}{on1}"));
                    assert_eq!(turn_on_by(reads, &text), Ok(Some(turned_on)), "{reads:?}");
                }
            }
        }
    }

    #[test]
    fn one_filled_place_is_read_by_the_versions_that_know_it() {
        let flat = opencode_v1(LOCAL);
        let servers = opencode_v2(LOCAL);
        for reads in Reads::ALL {
            assert_eq!(read_by(reads, &flat), Ok(Some(Status::Connected)));
            assert_eq!(read_by(reads, "{}"), Ok(Some(Status::NotConnected)));
        }
        assert_eq!(
            read_by(Reads::FlatFirst, &servers),
            Ok(Some(Status::Connected))
        );
        assert_eq!(read_by(Reads::Flat, &servers), Ok(None));
    }

    #[test]
    fn an_old_opencode_refuses_a_file_with_grouped_servers_but_not_a_server_named_so() {
        let with = |servers: &str| {
            format!(r#"{{"mcp": {{"servers": {servers}, "toolcrab": {{{LOCAL}}}}}}}"#)
                .replace("CLI", CLI)
        };
        for grouped in ["{}", r#"{"other": {"type": "local", "command": ["x"]}}"#] {
            assert_eq!(read_by(Reads::Flat, &with(grouped)), Ok(None), "{grouped}");
        }
        for server in [
            r#"{"type": "local", "command": ["x"]}"#,
            r#"{"enabled": false}"#,
        ] {
            assert_eq!(
                read_by(Reads::Flat, &with(server)),
                Ok(Some(Status::Connected)),
                "{server}"
            );
        }
        let others = r#"{"mcp": {"servers": {"other": {}}}}"#;
        assert_eq!(
            read_by(Reads::Flat, others),
            Ok(None),
            "refused without an entry of ours too"
        );
        for reads in [Reads::FlatFirst, Reads::ServersFirst] {
            assert_eq!(read_by(reads, others), Ok(Some(Status::NotConnected)));
        }
    }

    #[test]
    fn opencode_2_falls_back_to_the_old_place_when_it_drops_the_new_entry() {
        for dropped in [
            r#""type": "local", "command": ["CLI", "mcp"], "disabled": "no""#,
            r#""command": ["CLI", "mcp"]"#,
            r#""type": "local", "command": ["CLI", 1]"#,
            r#""type": "local", "command": "CLI""#,
            r#""type": "remote""#,
        ] {
            let text = opencode_both(dropped, LOCAL);
            assert_eq!(opencode_status(&text), Ok(Status::Connected), "{dropped}");
            let off = opencode_both(dropped, &format!(r#"{LOCAL}, "enabled": false"#));
            assert_eq!(opencode_status(&off), Ok(Status::Disabled), "{dropped}");
        }
        let remote = opencode_both(r#""type": "remote", "url": "http://x""#, LOCAL);
        assert_eq!(opencode_status(&remote), Ok(Status::Stale));
    }

    #[test]
    fn opencode_1_reads_either_switch_in_either_place() {
        let by = |text: String| read_by(Reads::FlatFirst, &text).unwrap().unwrap();
        let (on, off) = (Status::Connected, Status::Disabled);
        for (switch, flat, servers) in [
            ("", &on, &on),
            (r#", "enabled": true"#, &on, &on),
            (r#", "enabled": false"#, &off, &off),
            (r#", "enabled": "true""#, &off, &off),
            (r#", "disabled": false"#, &on, &on),
            (r#", "disabled": true"#, &off, &off),
            (r#", "disabled": "no""#, &on, &off),
            (r#", "disabled": true, "enabled": true"#, &on, &on),
            (r#", "disabled": false, "enabled": false"#, &off, &off),
            (r#", "disabled": 0, "enabled": false"#, &off, &off),
        ] {
            let members = format!("{LOCAL}{switch}");
            for (text, expected) in [
                (opencode_v1(&members), flat),
                (opencode_v2(&members), servers),
            ] {
                assert_eq!(&by(text.clone()), expected, "{text}");
                let turned_on = turn_on_by(Reads::FlatFirst, &text).unwrap();
                assert_eq!(turned_on.is_some(), expected == &off, "{text}");
                if let Some(turned_on) = turned_on {
                    assert_eq!(by(turned_on), on, "{text}");
                }
            }
        }
    }

    #[test]
    fn turning_on_leaves_another_command_in_the_place_that_is_not_taken() {
        let other = r#""type": "local", "command": ["/old/toolcrab", "mcp"], "enabled": false"#;
        let before = opencode_both(&format!(r#"{LOCAL}, "disabled": true"#), other);
        let after = opencode_both(&format!(r#"{LOCAL}, "disabled": false"#), other);
        assert_eq!(turn_on(&before), Ok(Some(after)));
    }

    #[test]
    fn the_version_tells_how_opencode_reads() {
        for (output, expected) in [
            ("opencode v2.4.0\n", Some(Reads::ServersFirst)),
            ("opencode v2.6.7", Some(Reads::ServersFirst)),
            ("2.0.0", Some(Reads::ServersFirst)),
            ("2.0.0-beta.1", Some(Reads::ServersFirst)),
            ("10.0.0", Some(Reads::ServersFirst)),
            ("1.19.6\n", Some(Reads::FlatFirst)),
            ("1.18.24", Some(Reads::FlatFirst)),
            ("1.18.23", Some(Reads::Flat)),
            ("1.9.30", Some(Reads::Flat)),
            ("0.15.31", Some(Reads::Flat)),
            ("0.0.0-next-202606270058", None),
            ("local", None),
            ("2.4", None),
            ("2.4.0.1", None),
            ("2.x.0", None),
            ("", None),
        ] {
            assert_eq!(release(output).map(Reads::of), expected, "{output:?}");
        }
    }

    #[test]
    fn a_version_is_read_in_both_forms_opencode_prints() {
        for (output, expected) in [
            ("1.19.6", Some([1, 19, 6])),
            ("1.19.6\n", Some([1, 19, 6])),
            ("v1.19.6\r\n", Some([1, 19, 6])),
            ("opencode v2.6.7", Some([2, 6, 7])),
            ("opencode v2.6.7\n", Some([2, 6, 7])),
            ("open code cli 2.6.7\n", Some([2, 6, 7])),
            ("\nA note.\nopencode v2.6.7\n", Some([2, 6, 7])),
            ("1.19.6\nUpdate available: 2.6.7\n", Some([1, 19, 6])),
            ("2.0.0-beta.1", Some([2, 0, 0])),
            ("1.17.0+build.5", Some([1, 17, 0])),
            ("1.17.0rc1 (abc)", Some([1, 17, 0])),
            ("", None),
            ("\n", None),
            ("opencode", None),
            ("v", None),
            ("1.19", None),
            ("1.19.", None),
            ("1.19.x", None),
            ("1..6", None),
            ("1.2.3.4", None),
            ("99999999999.0.0", None),
            ("0.0.0-next-202606270058\nUpdate available: 2.6.7", None),
        ] {
            assert_eq!(release(output), expected, "{output:?}");
        }
    }

    #[test]
    fn ours_is_told_by_every_argument() {
        for (args, desktop, opencode) in [
            (r#""mcp""#, true, true),
            (r#""mcp", "--full""#, true, true),
            (r#""mcp", "--agent", "claude_desktop""#, true, false),
            (r#""mcp", "--agent", "opencode""#, false, true),
            (r#""mcp", "--agent", "opencode", "--full""#, false, true),
            (r#""mcp", "--agent""#, false, false),
            (r#""mcp", "--other""#, false, false),
            (r#""mcp", 1"#, false, false),
        ] {
            let text = format!(
                r#"{{"mcpServers": {{"toolcrab": {{"command": "{CLI}", "args": [{args}]}}}}}}"#
            );
            let expected = |ours| Ok(connect::entry_status(ours, true));
            assert_eq!(desktop_status(Some(&text)), expected(desktop), "{args}");
            let text = opencode_v2(&format!(r#""type": "local", "command": ["CLI", {args}]"#));
            assert_eq!(opencode_status(&text), expected(opencode), "{args}");
        }
    }

    #[test]
    fn turning_on_changes_only_the_switch() {
        let before = "{\n  // mine\n  \"theme\": \"x\",\n  \"mcp\": {\n    \"servers\": {\n      \"toolcrab\": {\n        \"type\": \"local\",\n        \"command\": [\"CLI\", \"mcp\", \"--full\"],\n        \"disabled\": true, // for now\n        \"environment\": { \"A\" :  \"b\" },\n        \"timeout\": {\"startup\": 9000},\n      },\n      \"other\": {\"type\": \"local\", \"command\": [\"x\"], \"disabled\": true},\n    },\n  },\n}\n"
            .replace("CLI", CLI);
        let after = turn_on(&before).unwrap().unwrap();
        assert_eq!(
            after,
            before.replace(
                "\"disabled\": true, // for now",
                "\"disabled\": false, // for now"
            )
        );
        assert_eq!(opencode_status(&after), Ok(Status::Connected));
        assert_eq!(turn_on(&after), Ok(None), "already on");

        let wrong = opencode_v1(&format!(r#""enabled": "no", {LOCAL}, "cwd": "/w""#));
        assert_eq!(
            turn_on(&wrong),
            Ok(Some(wrong.replace(r#""no""#, "true"))),
            "a switch that is no boolean"
        );
        let twice = opencode_v2(&format!(r#""disabled": true, {LOCAL}, "disabled": true"#));
        assert_eq!(
            opencode_status(&turn_on(&twice).unwrap().unwrap()),
            Ok(Status::Connected)
        );
    }

    #[test]
    fn turning_on_without_a_turned_off_entry_plans_nothing() {
        for text in ["", "{}", r#"{"mcp": {}}"#, &opencode_v2(LOCAL)] {
            assert_eq!(turn_on(text), Ok(None), "{text}");
        }
        for reads in Reads::ALL {
            assert_eq!(
                plan_turn_on(Path::new(OPENCODE), None, CLI, reads),
                Ok(None)
            );
        }
        assert!(matches!(turn_on("{"), Err(FileError::Syntax { .. })));
    }

    #[test]
    fn claude_desktop_has_no_switch() {
        for member in [r#""disabled": true"#, r#""enabled": false"#] {
            let text = format!(
                r#"{{"mcpServers": {{"toolcrab": {{"command": "{CLI}", "args": ["mcp"], {member}}}}}}}"#
            );
            assert_eq!(
                desktop_status(Some(&text)),
                Ok(Status::Connected),
                "{member}"
            );
        }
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
            plan_remove_at(
                AgentId::OpenCode,
                Path::new(OPENCODE),
                None,
                &fixed_places(AgentId::OpenCode),
                &|_| true
            ),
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
                why: Unwritten::ReadOnly
            })
        );
        assert_eq!(system.text(&backup_path(path)), None, "no backup written");
        assert_eq!(system.text(path).as_deref(), Some("{}"));
    }

    /// The lines about `path` that this test logged so far.
    fn logged_about(path: &Path) -> Vec<String> {
        logged_here()
            .into_iter()
            .filter(|line| line.contains(&*path.to_string_lossy()))
            .collect()
    }

    #[test]
    fn a_failed_read_or_write_keeps_its_cause_and_logs_the_detail_once() {
        use std::io::ErrorKind;
        capture_logs();
        for (n, (kind, cause)) in [
            (ErrorKind::PermissionDenied, Cause::NoPermission),
            (ErrorKind::ReadOnlyFilesystem, Cause::NoPermission),
            (ErrorKind::StorageFull, Cause::DiskFull),
            (ErrorKind::NotFound, Cause::FileGone),
            (ErrorKind::ResourceBusy, Cause::Busy),
            (ErrorKind::TimedOut, Cause::TimedOut),
            (ErrorKind::IsADirectory, Cause::Other),
        ]
        .into_iter()
        .enumerate()
        {
            let raw = || io::Error::new(kind, "raw detail");
            let fault = Fault {
                cause,
                reason: "raw detail".into(),
            };
            let path = PathBuf::from(format!("/home/me/cause-{n}.json"));
            let unread = FileError::unreadable(&path, raw());
            assert_eq!(
                unread,
                FileError::Unreadable {
                    path: path.clone(),
                    fault: fault.clone()
                }
            );
            let unwritten = FileError::not_written(&path, raw());
            assert_eq!(
                unwritten,
                FileError::Unwritable {
                    path: path.clone(),
                    why: Unwritten::Failed(fault)
                }
            );
            assert_eq!(
                logged_about(&path),
                [""; 0],
                "a terminal tells it in its own line"
            );
            unread.log();
            let read = format!("cannot read {}: raw detail", path.display());
            assert_eq!(logged_about(&path), [read.as_str()]);
            unwritten.log();
            let write = format!("cannot write {}: raw detail", path.display());
            assert_eq!(logged_about(&path), [read, write]);
        }
    }

    #[test]
    fn an_error_whose_text_says_all_is_not_logged() {
        capture_logs();
        let path = PathBuf::from("/home/me/says-all.json");
        for error in [
            FileError::NoFolder(path.clone()),
            FileError::NotUtf8(path.clone()),
            FileError::Unsafe(path.clone()),
            FileError::Changed(path.clone()),
        ] {
            error.log();
        }
        assert_eq!(logged_about(&path), [""; 0]);
    }

    #[test]
    fn a_failed_backup_names_its_cause_on_the_screen_and_its_detail_in_the_log() {
        use crate::agents::status_bridge;
        use crate::settings_window::agent_rows::file_text;
        use std::io::ErrorKind;
        capture_logs();
        let path = Path::new(DESKTOP);
        let settings = "/home/me/.claude/settings.json";
        let saved = Path::new("/data/claude-status-line.json");
        let own_line = r#"{"statusLine": {"command": "line.sh"}}"#;
        for (n, (kind, cause)) in [
            (ErrorKind::PermissionDenied, Cause::NoPermission),
            (ErrorKind::ReadOnlyFilesystem, Cause::NoPermission),
            (ErrorKind::StorageFull, Cause::DiskFull),
            (ErrorKind::NotFound, Cause::FileGone),
            (ErrorKind::ResourceBusy, Cause::Busy),
            (ErrorKind::TimedOut, Cause::TimedOut),
            (ErrorKind::IsADirectory, Cause::Other),
        ]
        .into_iter()
        .enumerate()
        {
            let mut system = unix_home().file(path, "{}").file(settings, own_line);
            system.no_backup = Some(kind);
            let change = plan_add(path, Some("{}".into()), CLI).unwrap().unwrap();
            let entry = apply(&system, &change).unwrap_err();
            let bridge = status_bridge::install(Os::Linux, &system, CLI, saved).unwrap_err();
            for (m, (error, copy)) in [(entry, backup_path(path)), (bridge, saved.into())]
                .into_iter()
                .enumerate()
            {
                let copy = copy.display();
                assert_eq!(
                    file_text(&error),
                    format!("Cannot write {copy}: {}", toolcrab_ui::fault::reason(cause)),
                    "{kind:?}"
                );
                error.log();
                let logged = logged_here();
                assert_eq!(logged.len(), 2 * n + m + 1, "{logged:?}");
                assert_eq!(
                    logged.last().unwrap(),
                    &format!("cannot write {copy}: cannot write the copy: raw detail")
                );
            }
            assert_eq!(system.text(path).as_deref(), Some("{}"), "{kind:?}");
            assert_eq!(system.text(Path::new(settings)).as_deref(), Some(own_line));
        }
    }

    #[test]
    fn a_terminal_command_tells_a_failed_read_in_its_own_line_only() {
        use crate::agents::detect::Detection;
        use crate::settings_window::agent_rows::error_text;
        use crate::uninstall::{Real, Scope, entry_tests::Computer, remove};
        capture_logs();
        let saved = Path::new("/data/claude-status-line.json");
        let mut system = unix_home().file(DESKTOP, &desktop_entry(CLI));
        system.unreadable.insert(DESKTOP.into());
        let detections = [Detection {
            id: AgentId::ClaudeDesktop,
            installed: true,
            program: None,
            config: None,
            chatgpt_app: false,
        }];
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        let detail = format!("Cannot read {DESKTOP}: {denied}. Check its permissions.");

        let computer = Computer::new(None, || panic!("an entry of the OS was removed"));
        let mut real = Real {
            os: Os::Linux,
            system: &system,
            detections: &detections,
            cli: Path::new(CLI),
            saved,
            outside: &computer,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        remove(Scope::Integrations, &mut real, &mut out, &mut err);
        let err = String::from_utf8(err).unwrap().replace('\\', "/");
        assert_eq!(
            err,
            format!(
                "Claude Desktop MCP server: failed: {detail} To finish by hand, delete the \
                 `toolcrab` server in {DESKTOP}.\n"
            )
        );

        let done = connect::disconnect_all(Os::Linux, &system, &detections, Path::new(CLI), saved);
        let told: Vec<String> = done
            .iter()
            .filter_map(|(_, result)| result.as_ref().err())
            .map(|error| error_text(AgentId::ClaudeDesktop, error).replace('\\', "/"))
            .filter(|text| text.contains(&detail))
            .collect();
        assert_eq!(told.len(), 1, "{done:?}");
        assert_eq!(logged_here(), [""; 0], "the log goes to stderr too");
    }

    #[test]
    fn a_read_only_file_is_logged_once() {
        capture_logs();
        let path = Path::new("/home/me/read-only-once.json");
        let mut system = FakeSystem::default().file(path, "{}");
        system.read_only.insert(path.into());
        let change = plan_add(path, Some("{}".into()), CLI).unwrap().unwrap();
        apply(&system, &change).unwrap_err().log();
        assert_eq!(
            logged_about(path),
            ["cannot write /home/me/read-only-once.json: the file is read-only"]
        );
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
            let again = plan_remove_at(
                AgentId::ClaudeDesktop,
                &path,
                read(&RealSystem, &path).unwrap(),
                &fixed_places(AgentId::ClaudeDesktop),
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
            let change = plan_remove_at(
                AgentId::OpenCode,
                &path,
                read(&RealSystem, &path).unwrap(),
                &fixed_places(AgentId::OpenCode),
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

        #[cfg(unix)]
        #[test]
        fn a_missing_file_folder_and_a_refused_one_are_told_apart() {
            let dir = TempDir::new("agents-config-causes");
            let file = dir.join("config.json");
            assert_eq!(read(&RealSystem, &file), Ok(None), "no file is no failure");
            let folder = dir.join("gone");
            let nested = folder.join("config.json");
            let change = plan_add(&nested, None, CLI).unwrap().unwrap();
            assert_eq!(
                apply(&RealSystem, &change),
                Err(FileError::NoFolder(folder))
            );

            fs::write(&file, "{}").unwrap();
            set_mode(&file, 0o000);
            let Err(FileError::Unreadable { fault, .. }) = read(&RealSystem, &file) else {
                panic!("read");
            };
            assert_eq!(fault.cause, Cause::NoPermission);
            assert!(fault.reason.contains("os error 13"), "{}", fault.reason);
            let Err(FileError::Unreadable { fault, .. }) = read(&RealSystem, dir.path()) else {
                panic!("a folder is no config file");
            };
            assert_eq!(fault.cause, Cause::Other);

            let locked = dir.join("locked");
            fs::create_dir(&locked).unwrap();
            set_mode(&locked, 0o500);
            let change = plan_add(&locked.join("config.json"), None, CLI)
                .unwrap()
                .unwrap();
            let refused = apply(&RealSystem, &change);
            set_mode(&locked, 0o700);
            let Err(FileError::Unwritable {
                why: Unwritten::Failed(fault),
                ..
            }) = refused
            else {
                panic!("{refused:?}");
            };
            assert_eq!(fault.cause, Cause::NoPermission);
        }

        #[cfg(unix)]
        #[test]
        fn a_refused_backup_of_an_existing_file_says_no_permission() {
            let dir = TempDir::new("agents-config-backup-refused");
            let path = dir.join("config.json");
            fs::write(&path, "{}").unwrap();
            let change = plan_add(&path, Some("{}".into()), CLI).unwrap().unwrap();
            set_mode(dir.path(), 0o500);
            let refused = apply(&RealSystem, &change);
            set_mode(dir.path(), 0o700);
            let Err(FileError::Unwritable {
                path: copy,
                why: Unwritten::Failed(fault),
            }) = refused
            else {
                panic!("{refused:?}");
            };
            assert_eq!(copy, backup_path(&path));
            assert_eq!(fault.cause, Cause::NoPermission);
            assert!(fault.reason.contains("os error 13"), "{}", fault.reason);
            assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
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
