//! Registers Toolcrab's MCP server in an agent, checks it and removes it, as `toolcrab` with the
//! command `<Toolcrab's CLI> mcp --agent <id>` (any entry whose first argument is `mcp` counts as
//! ours, so an older `mcp` or `mcp --full` stays as it is; for Hermes only these exact arguments
//! do), by the agent's route: its own CLI (Claude Code, Codex, Hermes), its config file (Claude
//! Desktop), or the CLI to add and the config file for the rest (OpenCode). Every run goes through [`System::run`] with a time limit, in the
//! user's home folder so that no agent writes a project-level config; every file edit goes through
//! [`config_file`].

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use toolcrab_platform::ProcessSample;

use super::config_file::{self, FileError};
use super::detect::Detection;
use super::{AgentId, Os, Ran, Route, System, home, is_absolute};

/// The name the server is registered under in every agent.
pub const SERVER_NAME: &str = "toolcrab";

/// The first argument of Toolcrab's CLI that makes it the MCP server.
pub const SERVER_ARG: &str = "mcp";

/// The arguments Connect registers for `id`: the server, labelled with the agent's stable id.
pub fn server_args(id: AgentId) -> [&'static str; 3] {
    [SERVER_ARG, crate::mcp::AGENT_FLAG, id.as_str()]
}

/// The time limit of a status run; assumed, not verified: Claude Code's `get` also starts the
/// server to check it.
const STATUS_TIMEOUT: Duration = Duration::from_secs(20);

/// The time limit of an add or remove run.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(15);

/// The time limit of Hermes' add, which starts the server and itself gives up on a silent one
/// after 30 s.
const HERMES_ADD_TIMEOUT: Duration = Duration::from_secs(45);

/// The first Hermes version whose `mcp get` exists.
const HERMES_NEEDS: &str = "1.0";

/// How many characters of a CLI's output an error keeps.
const OUTPUT_CAP: usize = 300;

/// What is asked of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Status,
    Remove,
}

/// Whether the server is registered in an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotConnected,
    /// Registered with Toolcrab's current CLI and its arguments.
    Connected,
    /// Registered with another command or other arguments, as after the app was moved.
    Stale,
    /// Registered as [`Status::Connected`] is, but turned off in the agent, which does not start
    /// it then. Told only by Hermes.
    Disabled,
    /// The CLI did not tell, or the config file could not be read.
    Unknown(Reason),
}

/// Why a status is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Run(RunError),
    File(FileError),
}

/// A vendor CLI run that went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    pub program: PathBuf,
    pub problem: Problem,
}

/// How a run went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// It did not start or did not end in time, or there is no home folder to run it in.
    NotRun(String),
    /// It ended without an error but its answer was not understood.
    NotUnderstood,
    /// It lacks a command Toolcrab uses; `needs` is the first version that has it.
    TooOld { needs: &'static str },
    /// It ended with an error.
    Failed {
        /// `None` when a signal ended it.
        code: Option<i32>,
        /// Its stderr, trimmed and capped at a few hundred characters.
        stderr: String,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = self.program.display();
        match &self.problem {
            Problem::NotRun(reason) => write!(f, "`{program}`: {reason}"),
            Problem::NotUnderstood => write!(
                f,
                "the answer of `{program}` was not understood; it may be a newer version"
            ),
            Problem::TooOld { needs } => {
                write!(
                    f,
                    "`{program}` is too old; version {needs} or newer is needed"
                )
            }
            Problem::Failed { code, stderr } => {
                match code {
                    Some(code) => write!(f, "`{program}` failed with exit code {code}")?,
                    None => write!(f, "`{program}` was ended by a signal")?,
                }
                if stderr.is_empty() {
                    Ok(())
                } else {
                    write!(f, ": {stderr}")
                }
            }
        }
    }
}

/// Why an operation did not end as asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The agent's CLI program was not found.
    NotInstalled,
    /// Toolcrab's own CLI path is not absolute (or not Unicode), so no agent could start it.
    CliUnknown,
    Run(RunError),
    /// The config file was not read or changed; nothing was written.
    File(FileError),
    /// The add ended without an error but the agent then reported `status`.
    NotConfirmed {
        status: Status,
        /// The agent's own reason, one line capped at a few hundred characters; empty when it
        /// gave none.
        said: String,
    },
    /// The removal ended without an error but the agent still has the entry.
    NotRemoved,
}

impl From<Reason> for Error {
    fn from(reason: Reason) -> Self {
        match reason {
            Reason::Run(error) => Error::Run(error),
            Reason::File(error) => Error::File(error),
        }
    }
}

impl From<FileError> for Error {
    fn from(error: FileError) -> Self {
        Error::File(error)
    }
}

/// The arguments of `id`'s CLI for `op`, with `cli` as the server's program; `None` when that
/// CLI cannot do it (its route edits the config file instead). Every argument is one list item,
/// so a path with spaces needs no quoting.
fn args(id: AgentId, op: Op, cli: &Path) -> Option<Vec<OsString>> {
    let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
    let with_cli = |head: &[&str], tail: &[&str]| {
        let mut line = words(head);
        line.push(cli.as_os_str().to_owned());
        line.extend(words(tail));
        line
    };
    let server = server_args(id);
    Some(match (id, op) {
        (AgentId::ClaudeCode, Op::Add) => with_cli(
            &["mcp", "add", "--scope", "user", SERVER_NAME, "--"],
            &server,
        ),
        (AgentId::ClaudeCode, Op::Status) => words(&["mcp", "get", SERVER_NAME]),
        (AgentId::ClaudeCode, Op::Remove) => {
            words(&["mcp", "remove", SERVER_NAME, "--scope", "user"])
        }
        (AgentId::Codex, Op::Add) => with_cli(&["mcp", "add", SERVER_NAME, "--"], &server),
        (AgentId::Codex, Op::Status) => words(&["mcp", "get", SERVER_NAME, "--json"]),
        (AgentId::Codex, Op::Remove) => words(&["mcp", "remove", SERVER_NAME]),
        (AgentId::OpenCode, Op::Add) => {
            with_cli(&["mcp", "add", "--global", SERVER_NAME, "--"], &server)
        }
        (AgentId::Hermes, Op::Add) => {
            with_cli(&["mcp", "add", SERVER_NAME, "--command"], &["--args"])
                .into_iter()
                .chain(words(&server))
                .collect()
        }
        (AgentId::Hermes, Op::Status) => words(&["mcp", "get", SERVER_NAME, "--json"]),
        (AgentId::Hermes, Op::Remove) => words(&["mcp", "remove", SERVER_NAME]),
        (AgentId::OpenCode, Op::Status | Op::Remove) | (AgentId::ClaudeDesktop, _) => {
            return None;
        }
    })
}

/// The arguments [`connect`] gives `id`'s CLI to add the server with `cli` as its program; `None`
/// for an agent whose route adds by editing its config file.
pub fn add_args(id: AgentId, cli: &Path) -> Option<Vec<OsString>> {
    args(id, Op::Add, cli)
}

/// The arguments [`connect`] and [`disconnect`] give `id`'s CLI to remove the server; `None` for an
/// agent whose route removes by editing its config file.
pub fn remove_args(id: AgentId, cli: &Path) -> Option<Vec<OsString>> {
    args(id, Op::Remove, cli)
}

/// What a status run of `id`'s CLI says, with `cli` as Toolcrab's command; `None` when the
/// output is not understood. A missing server is an error saying "No MCP server …".
/// Codex (verified on 0.172.0): `transport.command` and `transport.args` of `mcp get --json`.
/// Claude Code (assumed): `Command:` and `Args:` lines of `mcp get`.
/// Hermes (verified on 1.1.2): see [`hermes_status`].
fn parse_status(id: AgentId, cli: &Path, ran: &Ran) -> Option<Status> {
    let missing = || {
        format!("{}\n{}", ran.stdout, ran.stderr)
            .to_lowercase()
            .contains("no mcp server")
    };
    let ours = |ours: bool| {
        if ours {
            Status::Connected
        } else {
            Status::Stale
        }
    };
    match id {
        AgentId::Hermes => hermes_status(cli, ran),
        AgentId::ClaudeCode | AgentId::Codex if missing() => Some(Status::NotConnected),
        _ if ran.code != Some(0) => None,
        AgentId::ClaudeCode => {
            let field = |name: &str| {
                ran.stdout
                    .lines()
                    .find_map(|line| line.trim().strip_prefix(name))
                    .map(str::trim)
            };
            let command = field("Command:")?;
            let first_arg = field("Args:").and_then(|args| args.split_whitespace().next());
            Some(ours(
                Path::new(command) == cli && first_arg == Some(SERVER_ARG),
            ))
        }
        AgentId::Codex => {
            let json: serde_json::Value = serde_json::from_str(&ran.stdout).ok()?;
            let transport = json.get("transport")?;
            Some(ours(
                transport["command"].as_str().map(Path::new) == Some(cli)
                    && transport["args"][0].as_str() == Some(SERVER_ARG),
            ))
        }
        AgentId::OpenCode | AgentId::ClaudeDesktop => None,
    }
}

/// What Hermes' `mcp get --json` says, with `cli` as Toolcrab's command; `None` when it is not
/// understood, as for an entry that has no command or one whose differing command or argument
/// Hermes masked. A missing server is exit code 1 with a sentence on stdout.
fn hermes_status(cli: &Path, ran: &Ran) -> Option<Status> {
    match ran.code {
        Some(0) => {}
        Some(1) if ran.stdout.contains("not found in config") => {
            return Some(Status::NotConnected);
        }
        _ => return None,
    }
    let entry: HermesEntry = serde_json::from_str(&ran.stdout).ok()?;
    let ours =
        Path::new(&entry.command) == cli && entry.args == server_args(AgentId::Hermes).as_slice();
    if ours {
        return Some(if entry.enabled {
            Status::Connected
        } else {
            Status::Disabled
        });
    }
    let masked = std::iter::once(&entry.command)
        .chain(&entry.args)
        .any(|value| {
            ["...", "***", "«redacted"]
                .iter()
                .any(|mask| value.contains(mask))
        });
    (!masked).then_some(Status::Stale)
}

/// The parts of Hermes' `mcp get --json` that tell whose entry it is.
#[derive(serde::Deserialize)]
struct HermesEntry {
    enabled: bool,
    command: String,
    args: Vec<String>,
}

/// Whether a status run shows a Hermes without the `mcp get` command: a usage error (exit code 2)
/// that names `get` as unknown, in Hermes' own words or in those of Python's argparse.
fn hermes_lacks_get(ran: &Ran) -> bool {
    ran.code == Some(2)
        && [
            "'get' is not a `hermes mcp` command",
            "invalid choice: 'get'",
        ]
        .iter()
        .any(|error| ran.stderr.contains(error))
}

/// Why Hermes' `mcp add` saved nothing, from its stdout: the error it marks with `✗`, else that it
/// was cancelled. Either may follow a question on the same line. Empty when it says neither.
fn hermes_refusal(stdout: &str) -> String {
    let line_at = |at: usize| stdout[at..].lines().next().unwrap_or_default();
    let said = match stdout.split_once("  ✗ ") {
        Some((_, error)) => error.lines().next().unwrap_or_default(),
        None => stdout.rfind("  Cancelled").map(line_at).unwrap_or_default(),
    };
    capped(said)
}

/// The program of the entry a status run of `id`'s CLI shows, read as [`parse_status`] reads it.
/// `None` when not told.
fn registered_program(id: AgentId, ran: &Ran) -> Option<String> {
    match id {
        AgentId::ClaudeCode => ran
            .stdout
            .lines()
            .find_map(|line| line.trim().strip_prefix("Command:"))
            .map(|command| command.trim().to_string()),
        AgentId::Codex => {
            let json: serde_json::Value = serde_json::from_str(&ran.stdout).ok()?;
            json["transport"]["command"].as_str().map(str::to_string)
        }
        AgentId::Hermes => serde_json::from_str(&ran.stdout)
            .ok()
            .map(|entry: HermesEntry| entry.command),
        AgentId::OpenCode | AgentId::ClaudeDesktop => None,
    }
}

/// Whether Claude Desktop runs, as this user's process list shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Running {
    No,
    /// Since the start of its oldest process (later ones are its helpers).
    Since(SystemTime),
    /// The list could not be read, or it gave no start time.
    Unknown,
}

/// Whether Toolcrab's MCP server for Claude Desktop runs, as this user's processes show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Server {
    Found,
    Missing,
    /// None was found, but the arguments of a process that may be it could not be read.
    Unreadable,
}

/// What one listing of this user's processes tells of Claude Desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub app: Running,
    pub server: Server,
}

/// What this user's processes on `os` tell of Claude Desktop and of the server it starts from
/// its entry, `program mcp --agent claude_desktop`; with `program` `None` (an entry with an old
/// path) a server of any Toolcrab program counts. `None` when the list cannot be read.
/// Blocking (one process listing and the arguments of Toolcrab's processes): never on the UI
/// thread.
pub fn desktop_seen(os: Os, system: &dyn System, program: Option<&Path>) -> Option<Seen> {
    let processes = system.processes()?;
    let starts: Vec<i64> = processes
        .iter()
        .filter(|process| is_claude_desktop(os, process))
        .map(|process| process.started_us)
        .collect();
    let app = match starts.iter().min() {
        None => Running::No,
        Some(&start) if start <= 0 => Running::Unknown,
        Some(&start) => Running::Since(UNIX_EPOCH + Duration::from_micros(start as u64)),
    };
    let program = program.map(|program| program.to_string_lossy());
    let mut server = Server::Missing;
    for process in processes
        .iter()
        .filter(|process| toolcrab_like(os, process))
    {
        match system.process_args(process.pid) {
            Some(args) if is_server(os, &args, process, program.as_deref()) => {
                server = Server::Found;
                break;
            }
            Some(_) => {}
            None => server = Server::Unreadable,
        }
    }
    Some(Seen { app, server })
}

/// Whether `process` may be Toolcrab: its program or name starts with `toolcrab` in any case
/// (an AppImage is named `Toolcrab-…`).
fn toolcrab_like(os: Os, process: &ProcessSample) -> bool {
    let file = process
        .path
        .as_deref()
        .map_or("", |path| file_name(os, path));
    [file, process.name.as_str()]
        .iter()
        .any(|name| name.to_ascii_lowercase().starts_with(SERVER_NAME))
}

fn file_name(os: Os, path: &str) -> &str {
    let separators: &[char] = if os == Os::Windows {
        &['\\', '/']
    } else {
        &['/']
    };
    path.rsplit(separators).next().unwrap_or(path)
}

/// Whether `process`, started with `args`, is Claude Desktop's server: `mcp --agent
/// claude_desktop` after the program, which is `program` (by the process's executable or its
/// first argument) when one is given.
fn is_server(os: Os, args: &[String], process: &ProcessSample, program: Option<&str>) -> bool {
    let wanted = server_args(AgentId::ClaudeDesktop);
    args.len() == wanted.len() + 1
        && args[1..] == wanted
        && program.is_none_or(|program| {
            [process.path.as_deref(), Some(args[0].as_str())]
                .into_iter()
                .flatten()
                .any(|path| same_program(os, path, program))
        })
}

/// Whether two paths name the same program on `os`: on Windows without the `\\?\` prefix
/// (`\\?\UNC\server\share` is `\\server\share`), with either slash and in any case.
fn same_program(os: Os, a: &str, b: &str) -> bool {
    match os {
        Os::Windows => {
            let plain = |path: &str| {
                let path = path.replace('/', r"\").to_lowercase();
                match path.strip_prefix(r"\\?\") {
                    Some(rest) => rest
                        .strip_prefix(r"unc\")
                        .map_or_else(|| rest.to_string(), |unc| format!(r"\\{unc}")),
                    None => path,
                }
            };
            plain(a) == plain(b)
        }
        Os::Mac | Os::Linux => a == b,
    }
}

/// Whether `process` is Claude Desktop's: its app's program on macOS, `claude.exe` from its
/// install folder on Windows (not Claude Code's `claude.exe`), a `claude-desktop` build on Linux.
fn is_claude_desktop(os: Os, process: &ProcessSample) -> bool {
    let path = process.path.as_deref().unwrap_or_default();
    match os {
        Os::Mac => path.ends_with("/Claude.app/Contents/MacOS/Claude"),
        Os::Windows => {
            let path = path.to_ascii_lowercase();
            path.ends_with(r"\claude.exe")
                && (path.contains(r"\anthropicclaude\") || path.contains(r"\windowsapps\"))
        }
        Os::Linux => process.name == "claude-desktop" || path.contains("/claude-desktop/"),
    }
}

/// Whether the server is registered in the agent, by its CLI or its config file; `cli` is
/// Toolcrab's own CLI program (absolute). Blocking (one run, up to [`STATUS_TIMEOUT`], or a file
/// read): never on the UI thread.
pub fn status(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<Status, Error> {
    registration(os, system, detection, cli).map(|(status, _)| status)
}

/// [`status`], with the program the entry runs as the agent's CLI tells it (`None` for a config
/// file route, or when not told).
fn registration(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<(Status, Option<String>), Error> {
    let cli_text = cli_text(os, cli)?;
    if detection.id.agent().route != Route::Cli {
        let status = file_status(os, system, detection.id, cli_text)
            .unwrap_or_else(|error| Status::Unknown(Reason::File(error)));
        return Ok((status, None));
    }
    let step = prepare(detection, Op::Status, cli)?;
    Ok(match run(os, system, &step) {
        Ok(ran) => match parse_status(detection.id, cli, &ran) {
            Some(status) => (status, registered_program(detection.id, &ran)),
            None if detection.id == AgentId::Hermes && hermes_lacks_get(&ran) => {
                let error = RunError {
                    program: step.program.to_path_buf(),
                    problem: Problem::TooOld {
                        needs: HERMES_NEEDS,
                    },
                };
                (Status::Unknown(Reason::Run(error)), None)
            }
            None => (
                Status::Unknown(Reason::Run(failed(step.program, &ran))),
                None,
            ),
        },
        Err(error) => (Status::Unknown(Reason::Run(error)), None),
    })
}

/// Registers the server in the agent, idempotently: nothing changes when it is already there
/// with this command; another command or one turned off is removed first, and stays removed when
/// the add then fails; a CLI add is confirmed by a status.
/// Blocking (up to four runs, or file reads and writes): never on the UI thread.
pub fn connect(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<(), Error> {
    if detection.id.agent().route == Route::ConfigMerge {
        let cli = cli_text(os, cli)?;
        let path = config_path(os, system, detection.id)?;
        let before = config_file::read(system, &path)?;
        if let Some(change) = config_file::plan_add(&path, before, cli)? {
            config_file::apply(system, &change)?;
        }
        return Ok(());
    }
    let add = prepare(detection, Op::Add, cli)?;
    match status(os, system, detection, cli)? {
        Status::Connected => return Ok(()),
        Status::NotConnected => {}
        Status::Stale | Status::Disabled => remove(os, system, detection, cli, Owner::Any)?,
        Status::Unknown(reason) => return Err(reason.into()),
    }
    let added = change(os, system, &add)?;
    match status(os, system, detection, cli)? {
        Status::Connected => Ok(()),
        Status::Unknown(reason) => Err(reason.into()),
        status => Err(Error::NotConfirmed {
            status,
            said: match detection.id {
                AgentId::Hermes => hermes_refusal(&added.stdout),
                _ => String::new(),
            },
        }),
    }
}

/// Removes the server from the agent, idempotently: nothing more happens when it is not there. For
/// Hermes, whose removal ends without an error whatever it did, a status confirms it.
/// Blocking (up to three runs, or file reads and a write): never on the UI thread.
pub fn disconnect(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<(), Error> {
    disconnect_owned(os, system, detection, cli, Owner::Any)
}

/// [`disconnect`], then for Claude Code the removal of its usage bridge
/// ([`crate::agents::status_bridge::remove`] with `saved`). `Ok(Some(error))`: the agent is
/// disconnected, but the bridge could not be read or removed, so it may still be in Claude Code's
/// settings. Blocking.
pub fn disconnect_with_bridge(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    saved: Result<PathBuf, FileError>,
) -> Result<Option<FileError>, Error> {
    disconnect(os, system, detection, cli)?;
    if detection.id != AgentId::ClaudeCode {
        return Ok(None);
    }
    let removed =
        saved.and_then(|saved| super::status_bridge::remove(os, system, &saved, Owner::Any));
    Ok(removed.err())
}

/// [`disconnect`] of the entries `owner` takes; another entry stays.
fn disconnect_owned(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    owner: Owner,
) -> Result<(), Error> {
    if detection.id.agent().route != Route::Cli {
        return remove(os, system, detection, cli, owner);
    }
    match registration(os, system, detection, cli)? {
        (Status::NotConnected, _) => Ok(()),
        (Status::Connected | Status::Stale | Status::Disabled, program) => {
            if !owner.takes(os, system, program.as_deref()) {
                return Ok(());
            }
            remove(os, system, detection, cli, owner)?;
            if detection.id != AgentId::Hermes {
                return Ok(());
            }
            match status(os, system, detection, cli)? {
                Status::NotConnected => Ok(()),
                Status::Unknown(reason) => Err(reason.into()),
                Status::Connected | Status::Stale | Status::Disabled => Err(Error::NotRemoved),
            }
        }
        (Status::Unknown(reason), _) => Err(reason.into()),
    }
}

/// Removes this copy of Toolcrab from every agent of `detections`, Claude Code's usage bridge first
/// ([`crate::agents::status_bridge::remove`] with `saved`, also when its CLI is missing): the
/// entries that [`Owner::This`] of `cli` takes, so another copy's stay. Each agent's result;
/// [`Error::NotInstalled`] for an agent whose CLI was not found. Blocking.
pub fn disconnect_all(
    os: Os,
    system: &dyn System,
    detections: &[Detection],
    cli: &Path,
    saved: &Path,
) -> Vec<(AgentId, Result<(), Error>)> {
    let owner = Owner::This(cli);
    detections
        .iter()
        .map(|detection| {
            let bridge = if detection.id == AgentId::ClaudeCode {
                super::status_bridge::remove(os, system, saved, owner)
            } else {
                Ok(())
            };
            let done = disconnect_owned(os, system, detection, cli, owner);
            (detection.id, bridge.map_err(Error::File).and(done))
        })
        .collect()
}

/// Which of Toolcrab's entries a removal takes, by the program an entry runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner<'a> {
    /// Every one, whatever it runs.
    Any,
    /// One that runs this program (Toolcrab's CLI), or no existing file by an absolute path:
    /// another copy of Toolcrab keeps its entries.
    This(&'a Path),
}

impl Owner<'_> {
    /// Whether the entry that runs `program` (`None`: not told) is taken.
    pub fn takes(self, os: Os, system: &dyn System, program: Option<&str>) -> bool {
        let (Owner::This(cli), Some(program)) = (self, program) else {
            return true;
        };
        same_program(os, program, &cli.to_string_lossy())
            || !is_absolute(os, program)
            || !system.exists(Path::new(program))
    }
}

/// Removes the entry: by the CLI, whatever its command, or from the config file the entries
/// `owner` takes (a no-op when none is there).
fn remove(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    owner: Owner,
) -> Result<(), Error> {
    if detection.id.agent().route == Route::Cli {
        let step = prepare(detection, Op::Remove, cli)?;
        return change(os, system, &step).map(drop);
    }
    let path = config_path(os, system, detection.id)?;
    let before = config_file::read(system, &path)?;
    let takes = |program: Option<&str>| owner.takes(os, system, program);
    if let Some(change) = config_file::plan_remove(detection.id, &path, before, &takes)? {
        config_file::apply(system, &change)?;
    }
    Ok(())
}

/// The agent's config file now: OpenCode's may have become `.jsonc` since detection.
fn config_path(os: Os, system: &dyn System, id: AgentId) -> Result<PathBuf, FileError> {
    id.agent().config_file(os, system).ok_or(FileError::NoPath)
}

fn file_status(os: Os, system: &dyn System, id: AgentId, cli: &str) -> Result<Status, FileError> {
    let path = config_path(os, system, id)?;
    let text = config_file::read(system, &path)?;
    config_file::status(id, &path, text.as_deref(), cli)
}

/// `cli` as text, so a config file can hold it; [`Error::CliUnknown`] unless it is absolute and
/// Unicode.
fn cli_text(os: Os, cli: &Path) -> Result<&str, Error> {
    cli.to_str()
        .filter(|cli| is_absolute(os, cli))
        .ok_or(Error::CliUnknown)
}

/// One run of an agent's CLI.
struct Step<'a> {
    program: &'a Path,
    args: Vec<OsString>,
    /// As [`System::run`] takes it.
    input: &'static [u8],
    timeout: Duration,
}

/// The run of the agent's program for the CLI step `op`. Hermes' add asks whether to enable the
/// server's tools and gets one line end, the default answer: yes there, no to its other questions.
fn prepare<'a>(detection: &'a Detection, op: Op, cli: &Path) -> Result<Step<'a>, Error> {
    let args = args(detection.id, op, cli).expect("a CLI step of an agent whose route has it");
    let program = detection.program.as_ref().ok_or(Error::NotInstalled)?;
    let (input, timeout): (&[u8], _) = match (detection.id, op) {
        (AgentId::Hermes, Op::Add) => (b"\n", HERMES_ADD_TIMEOUT),
        (_, Op::Status) => (b"", STATUS_TIMEOUT),
        (_, Op::Add | Op::Remove) => (b"", CHANGE_TIMEOUT),
    };
    Ok(Step {
        program: &program.path,
        args,
        input,
        timeout,
    })
}

/// Runs `step` in the user's home folder.
fn run(os: Os, system: &dyn System, step: &Step) -> Result<Ran, RunError> {
    let not_run = |reason: String| RunError {
        program: step.program.to_path_buf(),
        problem: Problem::NotRun(reason),
    };
    let home = home(system, os).ok_or_else(|| not_run("the home folder is unknown".into()))?;
    system
        .run(step.program, &step.args, &home, step.input, step.timeout)
        .map_err(not_run)
}

/// Runs an add or remove; a non-zero exit is an error.
fn change(os: Os, system: &dyn System, step: &Step) -> Result<Ran, Error> {
    let ran = run(os, system, step).map_err(Error::Run)?;
    if ran.code == Some(0) {
        Ok(ran)
    } else {
        Err(Error::Run(failed(step.program, &ran)))
    }
}

/// `ran` as an error: not understood when it exited 0. Only stderr is kept: stdout may print the
/// agent's config.
fn failed(program: &Path, ran: &Ran) -> RunError {
    let problem = if ran.code == Some(0) {
        Problem::NotUnderstood
    } else {
        Problem::Failed {
            code: ran.code,
            stderr: capped(&ran.stderr),
        }
    };
    RunError {
        program: program.to_path_buf(),
        problem,
    }
}

/// `text` trimmed, cut after [`OUTPUT_CAP`] characters.
fn capped(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(OUTPUT_CAP) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::detect::{Found, Source};
    use super::super::tests::{CLI, FakeSystem, unix_home, windows_home};
    use super::*;

    const CLAUDE: &str = "/opt/homebrew/bin/claude";

    fn os_args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn ran(code: i32, stdout: &str, stderr: &str) -> Ran {
        Ran {
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    fn detection(id: AgentId, program: Option<&str>) -> Detection {
        Detection {
            id,
            installed: program.is_some(),
            program: program.map(|path| Found {
                path: path.into(),
                source: Source::Path,
            }),
            config: None,
            chatgpt_app: false,
        }
    }

    fn machine(replies: Vec<Result<Ran, String>>) -> FakeSystem {
        let system = unix_home();
        system.replies.borrow_mut().extend(replies);
        system
    }

    /// Claude Code's `mcp get` as assumed, not verified.
    fn assumed_claude_get(command: &str) -> Ran {
        assumed_claude_get_args(command, "mcp")
    }

    fn assumed_claude_get_args(command: &str, args: &str) -> Ran {
        ran(
            0,
            &format!(
                "toolcrab:\n  Scope: User config (available in all your projects)\n  Status: ✓ Connected\n  Type: stdio\n  Command: {command}\n  Args: {args}\n  Environment:\n\nTo remove this server, run: claude mcp remove \"toolcrab\" -s user\n"
            ),
            "",
        )
    }

    fn assumed_claude_missing() -> Ran {
        ran(1, "", "No MCP server found with name: toolcrab\n")
    }

    fn ok() -> Ran {
        ran(0, "Added stdio MCP server toolcrab\n", "")
    }

    fn run_args(system: &FakeSystem) -> Vec<Vec<OsString>> {
        system
            .runs
            .borrow()
            .iter()
            .map(|(_, args, _, _)| args.clone())
            .collect()
    }

    #[test]
    fn command_lines_of_every_agent() {
        let cli = Path::new(CLI);
        let line = |id, op| args(id, op, cli);
        assert_eq!(
            line(AgentId::ClaudeCode, Op::Add),
            Some(os_args(&[
                "mcp",
                "add",
                "--scope",
                "user",
                "toolcrab",
                "--",
                CLI,
                "mcp",
                "--agent",
                "claude_code"
            ]))
        );
        assert_eq!(
            line(AgentId::ClaudeCode, Op::Status),
            Some(os_args(&["mcp", "get", "toolcrab"]))
        );
        assert_eq!(
            line(AgentId::ClaudeCode, Op::Remove),
            Some(os_args(&["mcp", "remove", "toolcrab", "--scope", "user"]))
        );
        assert_eq!(
            line(AgentId::Codex, Op::Add),
            Some(os_args(&[
                "mcp", "add", "toolcrab", "--", CLI, "mcp", "--agent", "codex"
            ]))
        );
        assert_eq!(
            line(AgentId::Codex, Op::Status),
            Some(os_args(&["mcp", "get", "toolcrab", "--json"]))
        );
        assert_eq!(
            line(AgentId::Codex, Op::Remove),
            Some(os_args(&["mcp", "remove", "toolcrab"]))
        );
        assert_eq!(
            line(AgentId::OpenCode, Op::Add),
            Some(os_args(&[
                "mcp", "add", "--global", "toolcrab", "--", CLI, "mcp", "--agent", "opencode"
            ]))
        );
        assert_eq!(line(AgentId::OpenCode, Op::Status), None);
        assert_eq!(line(AgentId::OpenCode, Op::Remove), None);
        assert_eq!(
            line(AgentId::Hermes, Op::Add),
            Some(os_args(&[
                "mcp",
                "add",
                "toolcrab",
                "--command",
                CLI,
                "--args",
                "mcp",
                "--agent",
                "hermes"
            ]))
        );
        assert_eq!(
            line(AgentId::Hermes, Op::Status),
            Some(os_args(&["mcp", "get", "toolcrab", "--json"]))
        );
        assert_eq!(
            line(AgentId::Hermes, Op::Remove),
            Some(os_args(&["mcp", "remove", "toolcrab"]))
        );
        for op in [Op::Add, Op::Status, Op::Remove] {
            assert_eq!(line(AgentId::ClaudeDesktop, op), None);
        }
    }

    #[test]
    fn a_windows_path_is_one_argument() {
        let cli = r"C:\Program Files\Toolcrab\toolcrab.exe";
        assert_eq!(
            args(AgentId::Codex, Op::Add, Path::new(cli)),
            Some(os_args(&[
                "mcp", "add", "toolcrab", "--", cli, "mcp", "--agent", "codex"
            ]))
        );
    }

    #[test]
    fn claude_code_status_output() {
        let cli = Path::new(CLI);
        let parse = |ran: &Ran| parse_status(AgentId::ClaudeCode, cli, ran);
        assert_eq!(parse(&assumed_claude_get(CLI)), Some(Status::Connected));
        assert_eq!(
            parse(&assumed_claude_get(
                "/Old/Toolcrab.app/Contents/MacOS/toolcrab"
            )),
            Some(Status::Stale)
        );
        assert_eq!(parse(&assumed_claude_missing()), Some(Status::NotConnected));
        let get = |args: &str| parse(&assumed_claude_get_args(CLI, args));
        assert_eq!(get("mcp --full"), Some(Status::Connected));
        assert_eq!(get("serve mcp"), Some(Status::Stale));
        assert_eq!(get(""), Some(Status::Stale));
        let http = ran(
            0,
            "toolcrab:\n  Scope: User config\n  Type: http\n  URL: http://localhost:1/mcp\n",
            "",
        );
        assert_eq!(parse(&http), None, "no command to compare");
        assert_eq!(parse(&ran(1, "", "Error: config is broken")), None);
    }

    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    #[test]
    fn codex_status_json() {
        let cli = Path::new(CLI);
        let parse = |ran: &Ran| parse_status(AgentId::Codex, cli, ran);
        let get = |command: &str, args: &str| {
            ran(
                0,
                &format!(
                    r#"{{
  "name": "toolcrab",
  "enabled": true,
  "transport": {{
    "type": "stdio",
    "command": "{command}",
    "args": {args},
    "env": null,
    "env_vars": [],
    "cwd": null
  }},
  "startup_timeout_sec": null,
  "tool_timeout_sec": null
}}"#
                ),
                "",
            )
        };
        assert_eq!(parse(&get(CLI, r#"["mcp"]"#)), Some(Status::Connected));
        assert_eq!(
            parse(&get("/usr/local/bin/toolcrab", r#"["mcp"]"#)),
            Some(Status::Stale)
        );
        assert_eq!(
            parse(&get(CLI, r#"["mcp", "--full"]"#)),
            Some(Status::Connected)
        );
        assert_eq!(
            parse(&get(CLI, r#"["--full", "mcp"]"#)),
            Some(Status::Stale)
        );
        assert_eq!(parse(&get(CLI, "[]")), Some(Status::Stale));
        let missing = ran(1, "", "Error: No MCP server named 'toolcrab' found.\n");
        assert_eq!(parse(&missing), Some(Status::NotConnected));
        assert_eq!(parse(&ran(0, "toolcrab\n  command: x", "")), None);
        assert_eq!(parse(&ran(2, "", "error: unexpected argument")), None);
    }

    const HERMES: &str = "/home/me/.local/bin/hermes";

    /// Hermes 1.1.2's `mcp get toolcrab --json` of an entry with `command` and `args`.
    fn hermes_get_args(command: &str, args: &[&str], enabled: bool) -> Ran {
        let command = serde_json::to_string(command).unwrap();
        let args = match args {
            [] => "[]".to_string(),
            args => {
                let lines: Vec<String> = args.iter().map(|arg| format!("    \"{arg}\"")).collect();
                format!("[\n{}\n  ]", lines.join(",\n"))
            }
        };
        ran(
            0,
            &format!(
                "{{\n  \"name\": \"toolcrab\",\n  \"transport\": \"stdio\",\n  \"enabled\": {enabled},\n  \"url\": null,\n  \"command\": {command},\n  \"args\": {args},\n  \"tools\": null\n}}\n"
            ),
            "",
        )
    }

    fn hermes_get(command: &str, enabled: bool) -> Ran {
        hermes_get_args(command, &["mcp", "--agent", "hermes"], enabled)
    }

    fn hermes_missing() -> Ran {
        ran(1, "  ✗ Server 'toolcrab' not found in config.\n", "")
    }

    /// Hermes 0.23.6, whose parser lacks `mcp get`.
    fn hermes_too_old() -> Ran {
        ran(
            2,
            "",
            "hermes mcp: 'get' is not a `hermes mcp` command.\nRun `hermes mcp --help` to see all commands.\n",
        )
    }

    const HERMES_SAVED: &str = "\n  Connecting to 'toolcrab'...\n\n  ✓ Connected! Found 2 tool(s) from 'toolcrab':\n\n    list_commands                            Test tool list_commands\n    run_readonly                             Test tool run_readonly\n\n  Enable all 2 tools? [Y/n/select]: \n  ✓ Saved 'toolcrab' to ~/.hermes/config.yaml (2/2 tools enabled)\n  Open sessions reconcile MCP server changes automatically.\n";

    const HERMES_CANCELLED: &str = "\n  Connecting to 'toolcrab'...\n\n  ✓ Connected! Found 2 tool(s) from 'toolcrab':\n\n    list_commands                            Test tool list_commands\n    run_readonly                             Test tool run_readonly\n\n  Enable all 2 tools? [Y/n/select]: \n  Cancelled.\n";

    const HERMES_NO_PROGRAM: &str = "\n  Connecting to 'toolcrab'...\n  ✗ Failed to connect: missing executable '/home/oleksandr-kever/hermes-test/nowhere/toolcrab'\n  Install that command, or set mcp_servers.toolcrab.command in ~/.hermes/config.yaml to its full path.\n  Save config anyway (you can test later)? [y/N]: ";

    const HERMES_REMOVED: &str = "  Remove server 'toolcrab'? [Y/n]: \n  ✓ Removed 'toolcrab' from config\n  ✓ Cleaned up OAuth tokens\n";

    fn hermes() -> Detection {
        detection(AgentId::Hermes, Some(HERMES))
    }

    /// The arguments and stdin of every run of `system`.
    fn steps(system: &FakeSystem) -> Vec<(Vec<OsString>, Vec<u8>)> {
        run_args(system)
            .into_iter()
            .zip(system.inputs.borrow().clone())
            .collect()
    }

    /// Hermes' status, remove and add runs as [`steps`] gives them.
    fn hermes_steps() -> [(Vec<OsString>, Vec<u8>); 3] {
        let line = |op| args(AgentId::Hermes, op, Path::new(CLI)).unwrap();
        [
            (line(Op::Status), Vec::new()),
            (line(Op::Remove), Vec::new()),
            (line(Op::Add), b"\n".to_vec()),
        ]
    }

    #[test]
    fn hermes_status_compares_the_command_every_argument_and_the_switch() {
        let parse = |ran: &Ran| parse_status(AgentId::Hermes, Path::new(CLI), ran);
        assert_eq!(parse(&hermes_get(CLI, true)), Some(Status::Connected));
        assert_eq!(parse(&hermes_get(CLI, false)), Some(Status::Disabled));
        for enabled in [true, false] {
            for other in ["/opt/old/toolcrab", "toolcrab", &CLI[..CLI.len() - 1]] {
                assert_eq!(
                    parse(&hermes_get(other, enabled)),
                    Some(Status::Stale),
                    "{other} {enabled}"
                );
            }
            for args in [
                &[][..],
                &["mcp"],
                &["mcp", "--agent"],
                &["mcp", "--agent", "codex"],
                &["mcp", "--agent", "hermes", "--full"],
                &["--agent", "hermes", "mcp"],
            ] {
                assert_eq!(
                    parse(&hermes_get_args(CLI, args, enabled)),
                    Some(Status::Stale),
                    "{args:?} {enabled}"
                );
            }
        }
    }

    #[test]
    fn hermes_status_reads_windows_and_long_paths_whole() {
        for cli in [
            r"C:\Program Files\Toolcrab\toolcrab.exe",
            "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
            "/usr/bin/toolcrab",
            "/home/me/Програми/tool \"crab\"",
        ] {
            let parse = |ran: &Ran| parse_status(AgentId::Hermes, Path::new(cli), ran);
            assert_eq!(parse(&hermes_get(cli, true)), Some(Status::Connected));
            assert_eq!(parse(&hermes_get(CLI, true)), Some(Status::Stale));
        }
    }

    #[test]
    fn hermes_says_not_found_in_config_with_exit_code_1() {
        let parse = |ran: &Ran| parse_status(AgentId::Hermes, Path::new(CLI), ran);
        let not_found = "  ✗ Server 'toolcrab' not found in config.\n";
        let others = format!("{not_found}  Available servers: github\n");
        assert_eq!(parse(&hermes_missing()), Some(Status::NotConnected));
        assert_eq!(parse(&ran(1, &others, "")), Some(Status::NotConnected));
        assert_eq!(
            parse(&ran(1, "not found in config", "")),
            Some(Status::NotConnected),
            "the part of the sentence that counts"
        );
        for code in [0, 2, 3] {
            assert_eq!(parse(&ran(code, not_found, "")), None, "exit code {code}");
        }
        assert_eq!(parse(&ran(1, "", not_found)), None, "on stderr");
        assert_eq!(
            parse(&ran(1, "", "Traceback (most recent call last):\n")),
            None
        );
    }

    #[test]
    fn a_hermes_answer_of_another_shape_is_not_understood() {
        let entry = hermes_get(CLI, true).stdout;
        let without = |line: &str| {
            assert!(entry.contains(line), "{line}");
            entry.replace(line, "")
        };
        let http = entry
            .replace(&format!("\"command\": \"{CLI}\""), "\"command\": null")
            .replace("\"url\": null", "\"url\": \"https://example.com/mcp\"");
        for stdout in [
            String::new(),
            "\n".into(),
            "[]\n".into(),
            format!("[{entry}]"),
            "{}".into(),
            "null".into(),
            "toolcrab: enabled\n".into(),
            entry[..entry.len() / 2].into(),
            format!("{entry}{entry}"),
            without("  \"enabled\": true,\n"),
            without(&format!("  \"command\": \"{CLI}\",\n")),
            entry.replace("\"enabled\": true", "\"enabled\": \"yes\""),
            entry.replace("\"mcp\"", "7"),
            http,
        ] {
            assert_eq!(
                parse_status(AgentId::Hermes, Path::new(CLI), &ran(0, &stdout, "")),
                None,
                "{stdout:?}"
            );
        }
    }

    #[test]
    fn a_hermes_value_that_was_masked_is_not_understood() {
        for masked in [
            "/opt/sk-abc...3456/toolcrab",
            "/opt/API_KEY=***",
            "/Users/+491****5678/toolcrab",
            "/opt/«redacted:ghp_…»/toolcrab",
        ] {
            let parse = |ran: &Ran| parse_status(AgentId::Hermes, Path::new(CLI), ran);
            assert_eq!(parse(&hermes_get(masked, true)), None, "{masked}");
            assert_eq!(parse(&hermes_get(masked, false)), None, "{masked}");
            let args = ["mcp", masked];
            assert_eq!(parse(&hermes_get_args(CLI, &args, true)), None, "{masked}");
        }
        let dots = "/opt/a...b/toolcrab";
        assert_eq!(
            parse_status(AgentId::Hermes, Path::new(dots), &hermes_get(dots, true)),
            Some(Status::Connected),
            "our own path as it is"
        );
    }

    #[test]
    fn a_hermes_without_mcp_get_is_too_old() {
        let argparse = ran(
            2,
            "",
            "usage: hermes mcp [-h]\n                  {add,remove,rm,list,ls,test,configure,config,login,reauth,picker,catalog,install} ...\nhermes mcp: error: argument mcp_action: invalid choice: 'get' (choose from 'add', 'remove', 'rm', 'list', 'ls', 'test', 'configure', 'config', 'login', 'reauth', 'picker', 'catalog', 'install')\n",
        );
        let cli = Path::new(CLI);
        for answer in [hermes_too_old(), argparse] {
            let too_old = RunError {
                program: HERMES.into(),
                problem: Problem::TooOld { needs: "1.0" },
            };
            let system = machine(vec![Ok(answer.clone()), Ok(answer.clone()), Ok(answer)]);
            assert_eq!(
                status(Os::Mac, &system, &hermes(), cli),
                Ok(Status::Unknown(Reason::Run(too_old.clone())))
            );
            assert_eq!(
                connect(Os::Mac, &system, &hermes(), cli),
                Err(Error::Run(too_old.clone()))
            );
            assert_eq!(
                disconnect(Os::Mac, &system, &hermes(), cli),
                Err(Error::Run(too_old))
            );
            let [get, ..] = hermes_steps();
            assert_eq!(steps(&system), vec![get; 3], "nothing is changed");
        }
    }

    #[test]
    fn another_usage_error_of_hermes_is_not_called_too_old() {
        let other = "usage: hermes [-h]\nhermes: error: unrecognized arguments: --jsonx\n";
        for (code, stderr) in [(2, other), (2, ""), (1, &hermes_too_old().stderr)] {
            let system = machine(vec![Ok(ran(code, "", stderr))]);
            assert_eq!(
                status(Os::Mac, &system, &hermes(), Path::new(CLI)),
                Ok(Status::Unknown(Reason::Run(RunError {
                    program: HERMES.into(),
                    problem: Problem::Failed {
                        code: Some(code),
                        stderr: stderr.trim().into(),
                    },
                })))
            );
        }
    }

    #[test]
    fn a_hermes_answer_that_is_not_understood_changes_nothing() {
        let cli = Path::new(CLI);
        for odd in [
            ran(0, "", ""),
            ran(0, "[]\n", ""),
            hermes_get("/opt/sk-abc...3456/toolcrab", true),
        ] {
            let system = machine(vec![Ok(odd.clone()), Ok(odd)]);
            let not_understood = Err(Error::Run(RunError {
                program: HERMES.into(),
                problem: Problem::NotUnderstood,
            }));
            assert_eq!(
                connect(Os::Mac, &system, &hermes(), cli),
                not_understood.clone()
            );
            assert_eq!(disconnect(Os::Mac, &system, &hermes(), cli), not_understood);
            let [get, ..] = hermes_steps();
            assert_eq!(steps(&system), vec![get; 2]);
        }
    }

    #[test]
    fn hermes_add_gets_one_line_end_and_is_confirmed() {
        let system = machine(vec![
            Ok(hermes_missing()),
            Ok(ran(0, HERMES_SAVED, "")),
            Ok(hermes_get(CLI, true)),
        ]);
        assert_eq!(connect(Os::Mac, &system, &hermes(), Path::new(CLI)), Ok(()));
        let [get, _, add] = hermes_steps();
        assert_eq!(steps(&system), vec![get.clone(), add, get]);
        let limits: Vec<Duration> = system.runs.borrow().iter().map(|run| run.3).collect();
        assert_eq!(limits, [STATUS_TIMEOUT, HERMES_ADD_TIMEOUT, STATUS_TIMEOUT]);
        assert!(
            HERMES_ADD_TIMEOUT > Duration::from_secs(36),
            "Hermes needs 36 s to report a server that never answers"
        );
    }

    #[test]
    fn only_hermes_add_gets_an_input() {
        for id in [AgentId::ClaudeCode, AgentId::Codex, AgentId::Hermes] {
            let detection = detection(id, Some("/bin/agent"));
            for op in [Op::Add, Op::Status, Op::Remove] {
                let step = prepare(&detection, op, Path::new(CLI)).unwrap();
                let wanted: &[u8] = match (id, op) {
                    (AgentId::Hermes, Op::Add) => b"\n",
                    _ => b"",
                };
                assert_eq!(step.input, wanted, "{id:?} {op:?}");
            }
        }
    }

    #[test]
    fn a_hermes_add_that_saved_nothing_shows_its_reason() {
        let slow = "\n  Connecting to 'toolcrab'...\n  ✗ Failed to connect: Connecting to MCP server 'toolcrab' timed out after 30s (bounded by connect_timeout; an OAuth login also by oauth.timeout); CancelledError\n  Check the server is running and the URL/command in its config, then run: hermes mcp test toolcrab\n  Save config anyway (you can test later)? [y/N]: ";
        let long = format!("  ✗ {}\n", "é".repeat(OUTPUT_CAP + 1));
        for (stdout, said) in [
            (HERMES_CANCELLED, "Cancelled.".to_string()),
            (
                HERMES_NO_PROGRAM,
                "Failed to connect: missing executable '/home/oleksandr-kever/hermes-test/nowhere/toolcrab'".into(),
            ),
            (
                slow,
                "Failed to connect: Connecting to MCP server 'toolcrab' timed out after 30s (bounded by connect_timeout; an OAuth login also by oauth.timeout); CancelledError".into(),
            ),
            (
                "  Server 'toolcrab' already exists. Overwrite? [y/N]:   Cancelled.\n",
                "Cancelled.".into(),
            ),
            (&long, format!("{}…", "é".repeat(OUTPUT_CAP))),
            ("something new\n", String::new()),
            ("", String::new()),
        ] {
            let system = machine(vec![
                Ok(hermes_missing()),
                Ok(ran(0, stdout, "")),
                Ok(hermes_missing()),
            ]);
            assert_eq!(
                connect(Os::Mac, &system, &hermes(), Path::new(CLI)),
                Err(Error::NotConfirmed {
                    status: Status::NotConnected,
                    said,
                }),
                "{stdout:?}"
            );
        }
    }

    #[test]
    fn connect_replaces_an_old_or_turned_off_hermes_entry() {
        for before in [
            hermes_get("/opt/old/toolcrab", true),
            hermes_get_args(CLI, &["mcp"], true),
            hermes_get(CLI, false),
        ] {
            let system = machine(vec![
                Ok(before),
                Ok(ran(0, HERMES_REMOVED, "")),
                Ok(ran(0, HERMES_SAVED, "")),
                Ok(hermes_get(CLI, true)),
            ]);
            assert_eq!(connect(Os::Mac, &system, &hermes(), Path::new(CLI)), Ok(()));
            let [get, remove, add] = hermes_steps();
            assert_eq!(steps(&system), vec![get.clone(), remove, add, get]);
        }
    }

    #[test]
    fn a_hermes_add_that_fails_after_the_removal_leaves_no_entry_and_says_why() {
        for before in [
            hermes_get("/opt/old/toolcrab", true),
            hermes_get(CLI, false),
        ] {
            let system = machine(vec![
                Ok(before),
                Ok(ran(0, HERMES_REMOVED, "")),
                Ok(ran(0, HERMES_NO_PROGRAM, "")),
                Ok(hermes_missing()),
            ]);
            let Err(Error::NotConfirmed { status, said }) =
                connect(Os::Mac, &system, &hermes(), Path::new(CLI))
            else {
                panic!("the add did not save");
            };
            assert_eq!(status, Status::NotConnected);
            assert!(said.starts_with("Failed to connect: missing executable"));
            assert_eq!(system.runs.borrow().len(), 4);
        }
    }

    #[test]
    fn disconnect_removes_every_hermes_entry_it_reads() {
        let [get, remove, _] = hermes_steps();
        for entry in [
            hermes_get(CLI, true),
            hermes_get(CLI, false),
            hermes_get("/opt/old/toolcrab", true),
        ] {
            let system = machine(vec![
                Ok(entry),
                Ok(ran(0, HERMES_REMOVED, "")),
                Ok(hermes_missing()),
            ]);
            let cli = Path::new(CLI);
            assert_eq!(disconnect(Os::Mac, &system, &hermes(), cli), Ok(()));
            assert_eq!(steps(&system), [get.clone(), remove.clone(), get.clone()]);
        }
        let kept = "  Remove server 'toolcrab'? [Y/n]: \n  Cancelled.\n";
        for after in [hermes_get(CLI, true), hermes_get(CLI, false)] {
            let system = machine(vec![
                Ok(hermes_get(CLI, true)),
                Ok(ran(0, kept, "")),
                Ok(after),
            ]);
            assert_eq!(
                disconnect(Os::Mac, &system, &hermes(), Path::new(CLI)),
                Err(Error::NotRemoved)
            );
        }
        let system = machine(vec![Ok(hermes_missing())]);
        assert_eq!(
            disconnect(Os::Mac, &system, &hermes(), Path::new(CLI)),
            Ok(())
        );
        assert_eq!(steps(&system), [get]);
    }

    /// Claude Code connected with its usage bridge in `~/.claude/settings.json`, and the run
    /// answers of one Disconnect.
    fn bridged_claude() -> (FakeSystem, PathBuf, PathBuf) {
        let settings = PathBuf::from("/home/me/.claude/settings.json");
        let saved = PathBuf::from("/data/claude-status-line.json");
        let system = machine(vec![
            Ok(assumed_claude_get(CLI)),
            Ok(ran(0, "Removed MCP server toolcrab\n", "")),
        ])
        .path("/home/me/.claude")
        .file(&settings, "{}");
        super::super::status_bridge::install(Os::Mac, &system, CLI, &saved).unwrap();
        (system, settings, saved)
    }

    #[test]
    fn a_disconnect_takes_the_usage_bridge_out() {
        let (system, settings, saved) = bridged_claude();
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let cli = Path::new(CLI);
        assert_eq!(
            disconnect_with_bridge(Os::Mac, &system, &claude, cli, Ok(saved)),
            Ok(None)
        );
        assert!(!system.text(&settings).unwrap().contains("toolcrab"));
    }

    #[test]
    fn a_disconnect_tells_why_the_usage_bridge_may_be_left() {
        let (system, settings, saved) = bridged_claude();
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let cli = Path::new(CLI);
        let broken = "{ \"statusLine\": ";
        let system = system.file(&settings, broken);
        let left = disconnect_with_bridge(Os::Mac, &system, &claude, cli, Ok(saved)).unwrap();
        assert!(matches!(left, Some(FileError::Syntax { .. })), "{left:?}");
        assert_eq!(system.text(&settings).as_deref(), Some(broken));
        assert_eq!(run_args(&system).len(), 2, "the server itself is removed");

        let (system, settings, _) = bridged_claude();
        let before = system.text(&settings);
        assert_eq!(
            disconnect_with_bridge(Os::Mac, &system, &claude, cli, Err(FileError::NoPath)),
            Ok(Some(FileError::NoPath))
        );
        assert_eq!(system.text(&settings), before);
    }

    #[test]
    fn a_failed_disconnect_leaves_the_usage_bridge() {
        let (system, settings, saved) = bridged_claude();
        system.replies.borrow_mut().clear();
        system
            .replies
            .borrow_mut()
            .push_back(Ok(ran(3, "", "boom")));
        let before = system.text(&settings);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let done = disconnect_with_bridge(Os::Mac, &system, &claude, Path::new(CLI), Ok(saved));
        assert!(matches!(done, Err(Error::Run(_))), "{done:?}");
        assert_eq!(system.text(&settings), before);
    }

    #[test]
    fn only_claude_code_has_a_usage_bridge_to_leave() {
        let system = machine(Vec::new()).path(desktop_file().parent().unwrap());
        let desktop = detection(AgentId::ClaudeDesktop, None);
        assert_eq!(
            disconnect_with_bridge(
                Os::Mac,
                &system,
                &desktop,
                Path::new(CLI),
                Err(FileError::NoPath)
            ),
            Ok(None)
        );
    }

    #[test]
    fn status_runs_the_found_program_in_home_with_a_limit() {
        let system = machine(vec![Ok(assumed_claude_get(CLI))]);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        assert_eq!(
            status(Os::Mac, &system, &claude, Path::new(CLI)),
            Ok(Status::Connected)
        );
        assert_eq!(
            *system.runs.borrow(),
            vec![(
                PathBuf::from(CLAUDE),
                os_args(&["mcp", "get", "toolcrab"]),
                PathBuf::from("/home/me"),
                STATUS_TIMEOUT
            )]
        );
    }

    #[test]
    fn a_failed_or_timed_out_status_is_unknown_with_the_reason() {
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let timeout = "`claude` did not end within 20s".to_string();
        let system = machine(vec![Err(timeout.clone())]);
        assert_eq!(
            status(Os::Mac, &system, &claude, Path::new(CLI)),
            Ok(Status::Unknown(Reason::Run(RunError {
                program: CLAUDE.into(),
                problem: Problem::NotRun(timeout),
            })))
        );
        let system = machine(vec![Ok(ran(3, "secret config", "  bad config\n"))]);
        let Ok(Status::Unknown(Reason::Run(error))) =
            status(Os::Mac, &system, &claude, Path::new(CLI))
        else {
            panic!("not unknown");
        };
        assert_eq!(
            error.to_string(),
            "`/opt/homebrew/bin/claude` failed with exit code 3: bad config"
        );
    }

    #[test]
    fn a_status_answer_that_is_not_understood_says_so() {
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let system = machine(vec![Ok(ran(0, "something new\n", ""))]);
        let Ok(Status::Unknown(Reason::Run(error))) =
            status(Os::Mac, &system, &claude, Path::new(CLI))
        else {
            panic!("not unknown");
        };
        assert_eq!(error.problem, Problem::NotUnderstood);
        assert_eq!(
            error.to_string(),
            "the answer of `/opt/homebrew/bin/claude` was not understood; it may be a newer version"
        );
    }

    #[test]
    fn connect_when_already_connected_runs_only_the_status() {
        let system = machine(vec![Ok(assumed_claude_get(CLI))]);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        assert_eq!(connect(Os::Mac, &system, &claude, Path::new(CLI)), Ok(()));
        assert_eq!(system.runs.borrow().len(), 1);
    }

    #[test]
    fn connect_adds_then_confirms() {
        let system = machine(vec![
            Ok(assumed_claude_missing()),
            Ok(ok()),
            Ok(assumed_claude_get(CLI)),
        ]);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        assert_eq!(connect(Os::Mac, &system, &claude, Path::new(CLI)), Ok(()));
        let add = args(AgentId::ClaudeCode, Op::Add, Path::new(CLI)).unwrap();
        let get = os_args(&["mcp", "get", "toolcrab"]);
        assert_eq!(run_args(&system), vec![get.clone(), add, get]);
        assert_eq!(system.runs.borrow()[1].3, CHANGE_TIMEOUT);
    }

    #[test]
    fn connect_replaces_a_stale_path() {
        let system = machine(vec![
            Ok(assumed_claude_get("/Old/toolcrab")),
            Ok(ok()),
            Ok(ok()),
            Ok(assumed_claude_get(CLI)),
        ]);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        assert_eq!(connect(Os::Mac, &system, &claude, Path::new(CLI)), Ok(()));
        let cli = Path::new(CLI);
        let get = os_args(&["mcp", "get", "toolcrab"]);
        assert_eq!(
            run_args(&system),
            vec![
                get.clone(),
                args(AgentId::ClaudeCode, Op::Remove, cli).unwrap(),
                args(AgentId::ClaudeCode, Op::Add, cli).unwrap(),
                get
            ]
        );
    }

    #[test]
    fn connect_reports_a_failed_add_with_capped_stderr() {
        let long = "x".repeat(OUTPUT_CAP + 50);
        let system = machine(vec![
            Ok(ran(1, "", "Error: No MCP server named 'toolcrab' found.")),
            Ok(ran(1, "", &format!("\n{long}\n"))),
        ]);
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        assert_eq!(
            connect(Os::Linux, &system, &codex, Path::new(CLI)),
            Err(Error::Run(RunError {
                program: "/usr/local/bin/codex".into(),
                problem: Problem::Failed {
                    code: Some(1),
                    stderr: format!("{}…", &long[..OUTPUT_CAP]),
                },
            }))
        );
    }

    #[test]
    fn connect_fails_when_the_add_does_not_show_up() {
        let system = machine(vec![
            Ok(assumed_claude_missing()),
            Ok(ok()),
            Ok(assumed_claude_missing()),
        ]);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        assert_eq!(
            connect(Os::Mac, &system, &claude, Path::new(CLI)),
            Err(Error::NotConfirmed {
                status: Status::NotConnected,
                said: String::new(),
            })
        );
    }

    #[test]
    fn connect_stops_when_the_status_times_out() {
        let system = machine(vec![Err("`claude` did not end within 20s".into())]);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        assert!(matches!(
            connect(Os::Mac, &system, &claude, Path::new(CLI)),
            Err(Error::Run(RunError {
                problem: Problem::NotRun(_),
                ..
            }))
        ));
        assert_eq!(system.runs.borrow().len(), 1);
    }

    #[test]
    fn disconnect_is_idempotent() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let missing = ran(1, "", "Error: No MCP server named 'toolcrab' found.");
        let system = machine(vec![Ok(missing)]);
        assert_eq!(
            disconnect(Os::Linux, &system, &codex, Path::new(CLI)),
            Ok(())
        );
        assert_eq!(system.runs.borrow().len(), 1);

        let stale = ran(
            0,
            r#"{"name":"toolcrab","transport":{"type":"stdio","command":"/old","args":["mcp"]}}"#,
            "",
        );
        let system = machine(vec![Ok(stale), Ok(ran(0, "Removed", ""))]);
        assert_eq!(
            disconnect(Os::Linux, &system, &codex, Path::new(CLI)),
            Ok(())
        );
        assert_eq!(
            run_args(&system)[1],
            os_args(&["mcp", "remove", "toolcrab"])
        );
    }

    const OPENCODE: &str = "/opt/homebrew/bin/opencode";

    fn desktop_file() -> PathBuf {
        PathBuf::from("/home/me/Library/Application Support/Claude/claude_desktop_config.json")
    }

    fn opencode_file() -> PathBuf {
        PathBuf::from("/home/me/.config/opencode/opencode.json")
    }

    /// What `opencode mcp add --global` writes, as verified on OpenCode 2.4.0.
    fn opencode_entry(command: &str) -> String {
        format!(
            "{{\n  \"mcp\": {{\n    \"servers\": {{\n      \"toolcrab\": {{\"type\": \"local\", \"command\": [\"{command}\", \"mcp\"]}}\n    }}\n  }}\n}}\n"
        )
    }

    /// The OpenCode 1.x shape.
    fn opencode_v1_entry(command: &str) -> String {
        format!(
            "{{\n  \"mcp\": {{\n    \"toolcrab\": {{\"type\": \"local\", \"command\": [\"{command}\", \"mcp\"]}}\n  }}\n}}\n"
        )
    }

    #[test]
    fn claude_desktop_is_connected_and_disconnected_by_its_file() {
        let path = desktop_file();
        let system = machine(Vec::new()).path(path.parent().unwrap());
        let desktop = detection(AgentId::ClaudeDesktop, None);
        let cli = Path::new(CLI);
        assert_eq!(
            status(Os::Mac, &system, &desktop, cli),
            Ok(Status::NotConnected)
        );
        assert_eq!(connect(Os::Mac, &system, &desktop, cli), Ok(()));
        assert_eq!(
            status(Os::Mac, &system, &desktop, cli),
            Ok(Status::Connected)
        );
        let written = system.text(&path).unwrap();
        assert_eq!(connect(Os::Mac, &system, &desktop, cli), Ok(()));
        assert_eq!(
            system.text(&path).unwrap(),
            written,
            "already connected: no write"
        );
        assert_eq!(
            status(Os::Mac, &system, &desktop, Path::new("/Old/toolcrab")),
            Ok(Status::Stale)
        );
        assert_eq!(disconnect(Os::Mac, &system, &desktop, cli), Ok(()));
        assert_eq!(system.text(&path).unwrap(), "{\n  \"mcpServers\": {}\n}\n");
        assert_eq!(system.text(&config_file::backup_path(&path)), Some(written));
        assert_eq!(disconnect(Os::Mac, &system, &desktop, cli), Ok(()));
        assert!(system.runs.borrow().is_empty());
    }

    #[test]
    fn disconnect_all_removes_every_entry_and_claude_codes_bridge_even_without_its_cli() {
        let cli = Path::new(CLI);
        let settings = PathBuf::from("/home/me/.claude/settings.json");
        let saved = Path::new("/data/claude-status-line.json");
        let users = "{\"statusLine\": {\"type\": \"command\", \"command\": \"line.sh\"}}";
        let mut system = machine(vec![
            Ok(assumed_claude_get(CLI)),
            Ok(ran(0, "Removed MCP server toolcrab\n", "")),
        ])
        .path("/home/me/.claude")
        .path(desktop_file().parent().unwrap())
        .file(&settings, users);
        super::super::status_bridge::install(Os::Mac, &system, CLI, saved).unwrap();
        let desktop = detection(AgentId::ClaudeDesktop, None);
        connect(Os::Mac, &system, &desktop, cli).unwrap();
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let results = disconnect_all(
            Os::Mac,
            &system,
            &[claude.clone(), desktop.clone()],
            cli,
            saved,
        );
        assert_eq!(
            results,
            vec![
                (AgentId::ClaudeCode, Ok(())),
                (AgentId::ClaudeDesktop, Ok(()))
            ]
        );
        assert_eq!(
            system.text(&settings).as_deref(),
            Some(users),
            "their line is back"
        );
        assert_eq!(
            run_args(&system),
            vec![
                os_args(&["mcp", "get", "toolcrab"]),
                os_args(&["mcp", "remove", "toolcrab", "--scope", "user"])
            ]
        );
        assert_eq!(
            status(Os::Mac, &system, &desktop, cli),
            Ok(Status::NotConnected)
        );

        super::super::status_bridge::install(Os::Mac, &system, CLI, saved).unwrap();
        let missing = detection(AgentId::ClaudeCode, None);
        let results = disconnect_all(Os::Mac, &system, &[missing], cli, saved);
        assert_eq!(
            results,
            vec![(AgentId::ClaudeCode, Err(Error::NotInstalled))]
        );
        assert_eq!(
            system.text(&settings).as_deref(),
            Some(users),
            "the bridge goes without Claude Code's CLI"
        );
        assert_eq!(system.runs.borrow().len(), 2, "nothing more is run");

        system.unreadable.insert(settings.clone());
        system
            .replies
            .borrow_mut()
            .push_back(Ok(assumed_claude_missing()));
        let results = disconnect_all(Os::Mac, &system, &[claude, desktop], cli, saved);
        assert!(
            matches!(results[0], (AgentId::ClaudeCode, Err(Error::File(_)))),
            "{results:?}"
        );
        assert_eq!(
            results[1],
            (AgentId::ClaudeDesktop, Ok(())),
            "the rest still run"
        );
    }

    #[test]
    fn this_copy_takes_its_own_and_gone_programs_but_not_another_existing_copy() {
        let cli = Path::new(r"C:\Users\me\AppData\Local\Programs\Toolcrab\toolcrab.exe");
        let other = r"D:\Tools\Toolcrab\toolcrab.exe";
        let system = windows_home().path(other);
        let owner = Owner::This(cli);
        let takes = |program| owner.takes(Os::Windows, &system, program);
        for own in [
            r"C:\Users\me\AppData\Local\Programs\Toolcrab\toolcrab.exe",
            "c:/users/ME/appdata/local/programs/toolcrab/TOOLCRAB.EXE",
            r"\\?\C:\Users\me\AppData\Local\Programs\Toolcrab\toolcrab.exe",
        ] {
            assert!(takes(Some(own)), "{own}");
        }
        assert!(!takes(Some(other)), "another copy's stays");
        assert!(takes(Some(r"E:\Gone\toolcrab.exe")), "its file is gone");
        assert!(takes(Some("toolcrab")), "no absolute path");
        assert!(takes(None), "not told");
        assert!(Owner::Any.takes(Os::Windows, &system, Some(other)));

        let mac = unix_home().program("/Other/toolcrab");
        let takes = |program| Owner::This(Path::new(CLI)).takes(Os::Mac, &mac, program);
        assert!(takes(Some(CLI)));
        assert!(!takes(Some("/Other/toolcrab")));
        assert!(
            takes(Some("/other/toolcrab")),
            "case counts on macOS and Linux"
        );
    }

    #[test]
    fn disconnect_all_keeps_the_entries_of_another_existing_copy() {
        const OTHER: &str = "/Other/Toolcrab.app/Contents/MacOS/toolcrab";
        let cli = Path::new(CLI);
        let saved = Path::new("/data/claude-status-line.json");
        let desktop_path = desktop_file();
        let other_entry = config_file::desktop_entry(OTHER);
        let system = machine(vec![Ok(assumed_claude_get(OTHER))])
            .program(OTHER)
            .path(desktop_path.parent().unwrap())
            .file(&desktop_path, &other_entry);
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        let desktop = detection(AgentId::ClaudeDesktop, None);
        let both = [claude.clone(), desktop.clone()];
        assert_eq!(
            disconnect_all(Os::Mac, &system, &both, cli, saved),
            vec![
                (AgentId::ClaudeCode, Ok(())),
                (AgentId::ClaudeDesktop, Ok(()))
            ]
        );
        assert_eq!(
            run_args(&system),
            vec![os_args(&["mcp", "get", "toolcrab"])]
        );
        assert_eq!(system.text(&desktop_path), Some(other_entry.clone()));

        let gone = machine(vec![
            Ok(assumed_claude_get(OTHER)),
            Ok(ran(0, "Removed MCP server toolcrab\n", "")),
        ])
        .path(desktop_path.parent().unwrap())
        .file(&desktop_path, &other_entry);
        assert_eq!(
            disconnect_all(Os::Mac, &gone, &both, cli, saved),
            vec![
                (AgentId::ClaudeCode, Ok(())),
                (AgentId::ClaudeDesktop, Ok(()))
            ]
        );
        assert_eq!(
            run_args(&gone)[1],
            os_args(&["mcp", "remove", "toolcrab", "--scope", "user"]),
            "a program that is gone goes"
        );
        assert_eq!(
            status(Os::Mac, &gone, &desktop, cli),
            Ok(Status::NotConnected)
        );

        let own = machine(Vec::new())
            .program(OTHER)
            .path(desktop_path.parent().unwrap())
            .file(&desktop_path, &config_file::desktop_entry(CLI));
        assert_eq!(
            disconnect_all(Os::Mac, &own, std::slice::from_ref(&desktop), cli, saved),
            vec![(AgentId::ClaudeDesktop, Ok(()))]
        );
        assert_eq!(
            status(Os::Mac, &own, &desktop, cli),
            Ok(Status::NotConnected)
        );

        let kept = machine(vec![
            Ok(assumed_claude_get(OTHER)),
            Ok(ran(0, "Removed MCP server toolcrab\n", "")),
        ])
        .program(OTHER)
        .path(desktop_path.parent().unwrap())
        .file(&desktop_path, &other_entry);
        assert_eq!(disconnect(Os::Mac, &kept, &claude, cli), Ok(()));
        assert_eq!(disconnect(Os::Mac, &kept, &desktop, cli), Ok(()));
        assert_eq!(run_args(&kept).len(), 2, "Disconnect in Settings takes any");
        assert_eq!(
            status(Os::Mac, &kept, &desktop, cli),
            Ok(Status::NotConnected)
        );
    }

    #[test]
    fn the_program_of_each_cli_entry() {
        let claude = assumed_claude_get("/Other/My Apps/toolcrab");
        assert_eq!(
            registered_program(AgentId::ClaudeCode, &claude).as_deref(),
            Some("/Other/My Apps/toolcrab")
        );
        let codex = ran(
            0,
            r#"{"name": "toolcrab", "transport": {"type": "stdio", "command": "C:\\T\\toolcrab.exe", "args": ["mcp"]}}"#,
            "",
        );
        assert_eq!(
            registered_program(AgentId::Codex, &codex).as_deref(),
            Some(r"C:\T\toolcrab.exe")
        );
        assert_eq!(
            registered_program(
                AgentId::Hermes,
                &hermes_get("/Other/My Apps/toolcrab", true)
            )
            .as_deref(),
            Some("/Other/My Apps/toolcrab")
        );
        assert_eq!(registered_program(AgentId::Hermes, &hermes_missing()), None);
        assert_eq!(
            registered_program(AgentId::ClaudeCode, &assumed_claude_missing()),
            None
        );
    }

    #[test]
    fn a_broken_config_file_is_unknown_and_left_alone() {
        let path = desktop_file();
        let system = machine(Vec::new()).file(&path, "{\"mcpServers\": {,}}");
        let desktop = detection(AgentId::ClaudeDesktop, None);
        let cli = Path::new(CLI);
        let syntax = FileError::Syntax {
            path: path.clone(),
            line: 1,
            column: 17,
        };
        assert_eq!(
            status(Os::Mac, &system, &desktop, cli),
            Ok(Status::Unknown(Reason::File(syntax.clone())))
        );
        assert_eq!(
            connect(Os::Mac, &system, &desktop, cli),
            Err(Error::File(syntax.clone()))
        );
        assert_eq!(
            disconnect(Os::Mac, &system, &desktop, cli),
            Err(Error::File(syntax))
        );
        assert_eq!(system.files.borrow().len(), 1, "no write, no backup");
    }

    #[test]
    fn opencode_adds_by_cli_and_confirms_in_the_file() {
        let path = opencode_file();
        let mut system = machine(vec![Ok(ok())]);
        system.run_writes = Some((path.clone(), opencode_entry(CLI)));
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        assert_eq!(connect(Os::Mac, &system, &opencode, cli), Ok(()));
        assert_eq!(
            run_args(&system),
            vec![args(AgentId::OpenCode, Op::Add, cli).unwrap()]
        );
        assert_eq!(connect(Os::Mac, &system, &opencode, cli), Ok(()));
        assert_eq!(system.runs.borrow().len(), 1, "already connected: no run");
    }

    #[test]
    fn opencode_removes_a_stale_entry_from_the_file_before_the_add() {
        let path = opencode_file();
        let mut system = machine(vec![Ok(ok())]).file(&path, &opencode_v1_entry("/Old/toolcrab"));
        system.run_writes = Some((path.clone(), opencode_entry(CLI)));
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        assert_eq!(connect(Os::Mac, &system, &opencode, Path::new(CLI)), Ok(()));
        assert_eq!(
            system.text(&config_file::backup_path(&path)),
            Some(opencode_v1_entry("/Old/toolcrab"))
        );
        assert_eq!(system.runs.borrow().len(), 1);
    }

    #[test]
    fn opencode_add_that_does_not_show_up_is_not_confirmed() {
        let system = machine(vec![Ok(ok())]);
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        assert_eq!(
            connect(Os::Mac, &system, &opencode, Path::new(CLI)),
            Err(Error::NotConfirmed {
                status: Status::NotConnected,
                said: String::new(),
            })
        );
    }

    #[test]
    fn opencode_disconnect_edits_the_file_and_runs_nothing() {
        let path = opencode_file();
        let system = machine(Vec::new()).file(&path, &opencode_entry(CLI));
        let opencode = detection(AgentId::OpenCode, None);
        assert_eq!(
            disconnect(Os::Mac, &system, &opencode, Path::new(CLI)),
            Ok(())
        );
        assert_eq!(
            system.text(&path).unwrap(),
            "{\n  \"mcp\": {\n    \"servers\": {}\n  }\n}\n"
        );
        assert_eq!(
            disconnect(Os::Mac, &system, &opencode, Path::new(CLI)),
            Ok(())
        );
        assert!(system.runs.borrow().is_empty());
        assert_eq!(
            connect(Os::Mac, &system, &opencode, Path::new(CLI)),
            Err(Error::NotInstalled),
            "the add needs the CLI"
        );
    }

    #[test]
    fn missing_program_relative_cli_or_home_runs_nothing() {
        let system = machine(Vec::new());
        let absent = detection(AgentId::Codex, None);
        assert_eq!(
            connect(Os::Linux, &system, &absent, Path::new(CLI)),
            Err(Error::NotInstalled)
        );
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        assert_eq!(
            connect(Os::Linux, &system, &codex, Path::new("toolcrab")),
            Err(Error::CliUnknown)
        );
        assert_eq!(
            connect(Os::Windows, &system, &codex, Path::new(CLI)),
            Err(Error::CliUnknown),
            "a Unix path is not absolute on Windows"
        );
        assert!(system.runs.borrow().is_empty());
        let desktop = detection(AgentId::ClaudeDesktop, None);
        assert_eq!(
            status(Os::Mac, &system, &desktop, Path::new("toolcrab")),
            Err(Error::CliUnknown)
        );
        let homeless = FakeSystem::default();
        assert!(matches!(
            status(Os::Linux, &homeless, &codex, Path::new(CLI)),
            Ok(Status::Unknown(Reason::Run(RunError {
                problem: Problem::NotRun(_),
                ..
            })))
        ));
    }

    #[test]
    fn windows_runs_in_the_user_profile() {
        let system = FakeSystem::default().env("USERPROFILE", r"C:\Users\me");
        system.replies.borrow_mut().push_back(Ok(ran(
            1,
            "",
            "Error: No MCP server named 'toolcrab' found.",
        )));
        let codex = detection(
            AgentId::Codex,
            Some(r"C:\Users\me\AppData\Roaming\npm\codex.cmd"),
        );
        let cli = Path::new(r"C:\Program Files\Toolcrab\toolcrab.exe");
        assert_eq!(disconnect(Os::Windows, &system, &codex, cli), Ok(()));
        assert_eq!(system.runs.borrow()[0].2, PathBuf::from(r"C:\Users\me"));
    }

    fn process(name: &str, path: Option<&str>, started_us: i64) -> ProcessSample {
        ProcessSample {
            pid: toolcrab_platform::Pid(1),
            ppid: toolcrab_platform::Pid(0),
            uid: 501,
            name: name.into(),
            path: path.map(str::to_string),
            started_us,
            cpu_ns: None,
            resident: 0,
        }
    }

    fn running(os: Os, processes: Option<Vec<ProcessSample>>) -> Running {
        let system = FakeSystem {
            processes,
            ..FakeSystem::default()
        };
        desktop_seen(os, &system, None).map_or(Running::Unknown, |seen| seen.app)
    }

    const APP: &str = "/Applications/Claude.app/Contents/MacOS/Claude";
    const OLD: &str = "/Users/me/Downloads/Toolcrab.app/Contents/MacOS/toolcrab";

    /// Claude Desktop and, with pids from 10, `processes` as (path, arguments; `None`:
    /// unreadable), as `desktop_seen` finds the server of `program` on macOS.
    fn server(processes: &[(&str, Option<&[&str]>)], program: Option<&str>) -> Server {
        let mut system = FakeSystem {
            processes: Some(vec![process("Claude", Some(APP), 5)]),
            ..FakeSystem::default()
        };
        for (index, (path, args)) in processes.iter().enumerate() {
            let pid = toolcrab_platform::Pid(10 + index as u32);
            let name = path.rsplit('/').next().unwrap();
            let listed = ProcessSample {
                pid,
                ..process(name, Some(path), 7)
            };
            system.processes.as_mut().unwrap().push(listed);
            if let Some(args) = args {
                system
                    .args
                    .insert(pid, args.iter().map(|arg| arg.to_string()).collect());
            }
        }
        let seen = desktop_seen(Os::Mac, &system, program.map(Path::new)).unwrap();
        assert_eq!(
            seen.app,
            Running::Since(UNIX_EPOCH + Duration::from_micros(5))
        );
        seen.server
    }

    #[test]
    fn claude_desktop_s_server_is_our_program_with_its_agent() {
        let ours: &[&str] = &[CLI, "mcp", "--agent", "claude_desktop"];
        assert_eq!(server(&[(CLI, Some(ours))], Some(CLI)), Server::Found);
        assert_eq!(server(&[], Some(CLI)), Server::Missing, "none at all");
        let disclaimer = "/Applications/Claude.app/Contents/Helpers/disclaimer";
        let wrapped: &[&str] = &[
            disclaimer,
            "--pgroup",
            "--",
            CLI,
            "mcp",
            "--agent",
            "claude_desktop",
        ];
        assert_eq!(
            server(&[(disclaimer, Some(wrapped))], Some(CLI)),
            Server::Missing,
            "the wrapper alone is not the server"
        );
        assert_eq!(
            server(&[(disclaimer, Some(wrapped)), (CLI, Some(ours))], Some(CLI)),
            Server::Found,
            "the child of the wrapper is"
        );
    }

    #[test]
    fn a_look_alike_process_is_no_server() {
        let code: &[&str] = &[CLI, "mcp", "--agent", "claude_code"];
        let app: &[&str] = &[CLI];
        let full: &[&str] = &[CLI, "mcp", "--agent", "claude_desktop", "--full"];
        let bare: &[&str] = &[CLI, "mcp"];
        for args in [code, app, full, bare] {
            assert_eq!(
                server(&[(CLI, Some(args))], Some(CLI)),
                Server::Missing,
                "{args:?}"
            );
        }
        let other = "/Users/other/Applications/Toolcrab.app/Contents/MacOS/toolcrab";
        let theirs: &[&str] = &[other, "mcp", "--agent", "claude_desktop"];
        assert_eq!(
            server(&[(other, Some(theirs))], Some(CLI)),
            Server::Missing,
            "another Toolcrab's server does not load this entry"
        );
        let node: &[&str] = &["node", "mcp", "--agent", "claude_desktop"];
        assert_eq!(
            server(
                &[("/usr/bin/node", Some(node)), ("/usr/bin/node", None)],
                Some(CLI)
            ),
            Server::Missing,
            "the arguments of a process that is no Toolcrab are not read"
        );
    }

    #[test]
    fn after_an_update_only_a_server_of_the_new_path_counts() {
        let old: &[&str] = &[OLD, "mcp", "--agent", "claude_desktop"];
        let new: &[&str] = &[CLI, "mcp", "--agent", "claude_desktop"];
        assert_eq!(server(&[(OLD, Some(old))], Some(CLI)), Server::Missing);
        assert_eq!(
            server(&[(OLD, Some(old)), (CLI, Some(new))], Some(CLI)),
            Server::Found
        );
        assert_eq!(
            server(&[(OLD, Some(old))], None),
            Server::Found,
            "a stale entry is loaded by the old path's server"
        );
        assert_eq!(
            server(&[(OLD, Some(new))], Some(CLI)),
            Server::Found,
            "the first argument names the program when the executable is another"
        );
    }

    #[test]
    fn an_unreadable_toolcrab_process_leaves_the_server_unknown() {
        let ours: &[&str] = &[CLI, "mcp", "--agent", "claude_desktop"];
        assert_eq!(server(&[(CLI, None)], Some(CLI)), Server::Unreadable);
        assert_eq!(
            server(&[(CLI, None), (CLI, Some(ours))], Some(CLI)),
            Server::Found,
            "a server found settles it"
        );
        assert_eq!(
            server(&[(CLI, Some(ours)), (CLI, None)], Some(CLI)),
            Server::Found
        );
    }

    #[test]
    fn without_claude_desktop_its_server_is_still_reported_and_no_list_is_none() {
        let ours = vec![
            CLI.to_string(),
            "mcp".into(),
            "--agent".into(),
            "claude_desktop".into(),
        ];
        let pid = toolcrab_platform::Pid(10);
        let system = FakeSystem {
            processes: Some(vec![ProcessSample {
                pid,
                ..process("toolcrab", Some(CLI), 7)
            }]),
            args: [(pid, ours)].into(),
            ..FakeSystem::default()
        };
        assert_eq!(
            desktop_seen(Os::Mac, &system, Some(Path::new(CLI))),
            Some(Seen {
                app: Running::No,
                server: Server::Found
            })
        );
        assert_eq!(desktop_seen(Os::Mac, &FakeSystem::default(), None), None);
    }

    #[test]
    fn windows_paths_match_without_the_verbatim_prefix_and_in_any_case() {
        let cli = r"\\?\C:\Users\me\AppData\Local\Toolcrab\toolcrab.exe";
        for path in [
            r"C:\Users\me\AppData\Local\Toolcrab\toolcrab.exe",
            r"c:\users\ME\AppData\Local\Toolcrab\Toolcrab.exe",
            "C:/Users/me/AppData/Local/Toolcrab/toolcrab.exe",
            cli,
        ] {
            assert!(same_program(Os::Windows, path, cli), "{path}");
        }
        assert!(!same_program(Os::Windows, r"D:\Toolcrab\toolcrab.exe", cli));
        let share = r"\\?\UNC\server\share\Toolcrab\toolcrab.exe";
        for path in [
            r"\\server\share\Toolcrab\toolcrab.exe",
            r"\\SERVER\share\toolcrab\TOOLCRAB.EXE",
            "//server/share/Toolcrab/toolcrab.exe",
            r"\\?\unc\server\share\Toolcrab\toolcrab.exe",
            share,
        ] {
            assert!(same_program(Os::Windows, path, share), "{path}");
            assert!(
                same_program(Os::Windows, share, path),
                "{path}, the other way"
            );
        }
        for path in [
            r"\\other\share\Toolcrab\toolcrab.exe",
            r"\\?\server\share\Toolcrab\toolcrab.exe",
            r"\server\share\Toolcrab\toolcrab.exe",
            r"C:\server\share\Toolcrab\toolcrab.exe",
        ] {
            assert!(!same_program(Os::Windows, path, share), "{path}");
        }
        assert!(
            !same_program(Os::Mac, "/A/Toolcrab", "/A/toolcrab"),
            "case counts"
        );
        let listed = process("Toolcrab.exe", Some(r"C:\T\Toolcrab.exe"), 1);
        assert!(toolcrab_like(Os::Windows, &listed));
        assert!(!toolcrab_like(
            Os::Windows,
            &process("claude.exe", Some(r"C:\toolcrab\claude.exe"), 1)
        ));
        let appimage = process(
            "Toolcrab-x86_64",
            Some("/home/me/Toolcrab-0.2.0-x86_64.AppImage"),
            1,
        );
        assert!(toolcrab_like(Os::Linux, &appimage));
    }

    #[test]
    fn claude_desktop_runs_since_its_oldest_process() {
        let app = "/Applications/Claude.app/Contents/MacOS/Claude";
        let helper = "/Applications/Claude.app/Contents/Frameworks/Claude Helper.app/Contents/MacOS/Claude Helper";
        let since = |us: u64| Running::Since(UNIX_EPOCH + Duration::from_micros(us));
        let list = vec![
            process("Claude Helper", Some(helper), 1_000),
            process("Claude", Some(app), 5_000_000),
            process("claude", Some("/opt/homebrew/bin/claude"), 10),
        ];
        assert_eq!(
            running(Os::Mac, Some(list.clone())),
            since(5_000_000),
            "the app, not its helper nor Claude Code"
        );
        let mut two = list.clone();
        two.push(process("Claude", Some(app), 7_000_000));
        assert_eq!(running(Os::Mac, Some(two)), since(5_000_000), "the oldest");
        assert_eq!(running(Os::Mac, Some(list[2..].to_vec())), Running::No);
        assert_eq!(running(Os::Mac, Some(Vec::new())), Running::No);
        assert_eq!(running(Os::Mac, None), Running::Unknown, "no listing");
        assert_eq!(
            running(Os::Mac, Some(vec![process("Claude", Some(app), 0)])),
            Running::Unknown,
            "no start time"
        );
    }

    #[test]
    fn claude_desktop_is_told_from_claude_code_on_windows_and_linux() {
        let at = |path: &str| vec![process("claude.exe", Some(path), 42)];
        let since = Running::Since(UNIX_EPOCH + Duration::from_micros(42));
        for path in [
            r"C:\Users\me\AppData\Local\AnthropicClaude\app-0.9.3\claude.exe",
            r"C:\Program Files\WindowsApps\Claude_1.0.0.0_x64__abc\app\Claude.exe",
        ] {
            assert_eq!(running(Os::Windows, Some(at(path))), since, "{path}");
        }
        for path in [
            r"C:\Users\me\.local\bin\claude.exe",
            r"C:\Users\me\AppData\Local\AnthropicClaude\Update.exe",
        ] {
            assert_eq!(running(Os::Windows, Some(at(path))), Running::No, "{path}");
        }
        let linux = |name: &str, path: &str| Some(vec![process(name, Some(path), 42)]);
        assert_eq!(
            running(
                Os::Linux,
                linux("electron", "/usr/lib/claude-desktop/electron")
            ),
            since
        );
        assert_eq!(
            running(Os::Linux, linux("claude-desktop", "/opt/x/run")),
            since
        );
        assert_eq!(
            running(Os::Linux, linux("claude", "/home/me/.local/bin/claude")),
            Running::No
        );
    }

    /// Changes the named agent's real configuration: for a hand check only.
    #[test]
    #[ignore = "runs an agent's CLI and edits its real config"]
    fn this_machine_round_trip() {
        let var = |name: &str| std::env::var(name).ok();
        let agent = var("TOOLCRAB_HAND_AGENT").and_then(|id| {
            super::super::AGENTS
                .iter()
                .find(|agent| agent.id.as_str() == id)
        });
        let op = var("TOOLCRAB_HAND_OP")
            .filter(|op| ["status", "connect", "disconnect"].contains(&op.as_str()));
        let cli = var("TOOLCRAB_HAND_CLI").map(PathBuf::from);
        let (Some(agent), Some(op), Some(cli)) = (agent, op, cli) else {
            println!(
                "needs TOOLCRAB_HAND_AGENT (claude_code, claude_desktop, codex, opencode, hermes), \
                 TOOLCRAB_HAND_OP (status, connect, disconnect) and TOOLCRAB_HAND_CLI \
                 (toolcrab's absolute path); did nothing"
            );
            return;
        };
        let system = super::super::RealSystem;
        let detection = super::super::detect::detect(Os::CURRENT, &system)
            .into_iter()
            .find(|detection| detection.id == agent.id)
            .unwrap();
        println!("{}: installed {}", agent.name, detection.installed);
        match &detection.program {
            Some(found) => println!("program: {} ({:?})", found.path.display(), found.source),
            None => println!("program: none"),
        }
        match &detection.config {
            Some(path) => println!("config: {}", path.display()),
            None => println!("config: none"),
        }
        let started = std::time::Instant::now();
        let outcome = match op.as_str() {
            "status" => format!("{:?}", status(Os::CURRENT, &system, &detection, &cli)),
            "connect" => format!("{:?}", connect(Os::CURRENT, &system, &detection, &cli)),
            _ => format!("{:?}", disconnect(Os::CURRENT, &system, &detection, &cli)),
        };
        println!("{op}: {outcome} in {:?}", started.elapsed());
    }
}
