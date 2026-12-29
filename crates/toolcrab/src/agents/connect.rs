//! Registers Toolcrab's MCP server in an agent, checks it and removes it, as `toolcrab` with the
//! command `<Toolcrab's CLI> mcp --agent <id>` ([`starts_server`] tells which other arguments count
//! as ours), by the agent's route: its own CLI (Claude Code, Codex, Hermes), its config file (Claude
//! Desktop), or the CLI to add and the config file for the rest (OpenCode). Every run goes through [`System::run`] with a time limit, in the
//! user's home folder so that no agent writes a project-level config; every file edit goes through
//! [`config_file`].

use std::cell::OnceCell;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use toolcrab_core::fault::Fault;
use toolcrab_platform::ProcessSample;

use super::config_file::{self, Change, FileError, Held, Reads, Release};
use super::detect::Detection;
use super::jsonc::Lookup;
use super::status_bridge::{self, Removed, Unreadable};
use super::{AgentId, Os, Ran, Route, System, home, is_absolute};

/// The name the server is registered under in every agent.
pub const SERVER_NAME: &str = "toolcrab";

/// The first argument of Toolcrab's CLI that makes it the MCP server.
pub const SERVER_ARG: &str = "mcp";

/// The arguments Connect registers for `id`: the server, labelled with the agent's stable id.
pub fn server_args(id: AgentId) -> [&'static str; 3] {
    [SERVER_ARG, crate::mcp::AGENT_FLAG, id.as_str()]
}

/// The argument a user adds by hand for one tool per command.
const FULL_FLAG: &str = "--full";

/// Whether `args`, all arguments of an entry that runs Toolcrab's CLI, start its server for `id`:
/// [`server_args`], for the agents but Hermes also these with `--full`, or without the agent's name
/// as before 0.1.0.
///
/// Decision record: `docs/adr/0125-hermes-status-and-confirmation.md`.
pub(super) fn starts_server(id: AgentId, args: &[&str]) -> bool {
    let [server, flag, name] = server_args(id);
    let others: [&[&str]; 4] = [
        &[server],
        &[server, FULL_FLAG],
        &[server, flag, name, FULL_FLAG],
        &[server, FULL_FLAG, flag, name],
    ];
    args == [server, flag, name] || (id != AgentId::Hermes && others.contains(&args))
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

/// The first OpenCode version whose `mcp add` takes the server as arguments.
const OPENCODE_NEEDS: &str = "1.17.0";

/// The form of OpenCode's `mcp add` that writes the user's global config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpencodeAdd {
    /// Without an option, which 1.x does not have. 2.x would write the project's file.
    Plain,
    /// With `--global`.
    Global,
}

/// How the OpenCode of `version` adds the server, else why it cannot: it is too old, or its version
/// is not known, with the problem of asking for it.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
fn opencode_add(version: &Result<Release, Problem>) -> Result<OpencodeAdd, Problem> {
    let version = version.clone()?;
    if config_file::release(OPENCODE_NEEDS).is_none_or(|needs| version < needs) {
        return Err(Problem::TooOld {
            needs: OPENCODE_NEEDS,
        });
    }
    Ok(if version[0] >= 2 {
        OpencodeAdd::Global
    } else {
        OpencodeAdd::Plain
    })
}

/// How many characters of a CLI's output an error keeps.
const OUTPUT_CAP: usize = 300;

/// What is asked of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    /// [`Op::Add`] of OpenCode.
    AddOpencode(OpencodeAdd),
    Status,
    Remove,
    /// [`Op::Add`] of Claude Code in the local scope of the home folder.
    AddLocal,
    /// [`Op::Remove`] of Claude Code from the local scope of the home folder.
    RemoveLocal,
}

/// Where Claude Code's own file holds an entry that a run in the home folder uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Local,
    User,
}

impl Scope {
    fn add(self) -> Op {
        match self {
            Scope::Local => Op::AddLocal,
            Scope::User => Op::Add,
        }
    }

    fn remove(self) -> Op {
        match self {
            Scope::Local => Op::RemoveLocal,
            Scope::User => Op::Remove,
        }
    }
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
    /// it then. Told only by Codex, Hermes and OpenCode.
    Disabled,
    /// Registered as [`Status::Connected`] is, but kept off by a rule of the agent and not by the
    /// switch of the entry: the agent's own reason, trimmed and capped at a few hundred characters.
    /// Told only by Codex.
    Blocked(String),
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
    /// There is no home folder to run it in; nothing was started.
    NoHome,
    /// It did not start, or did not end in time (`TimedOut`), as [`System::run_or_fault`] tells.
    NotRun(Fault),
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

impl RunError {
    /// Logs the raw detail of a run that did not start or end; nothing for the other problems, whose
    /// text for the screen says all. For the operations of a screen, as [`FileError::log`].
    fn log(&self) {
        if matches!(self.problem, Problem::NotRun(_)) {
            log::warn!("{self}");
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = self.program.display();
        match &self.problem {
            Problem::NoHome => write!(f, "`{program}`: the home folder is unknown"),
            Problem::NotRun(fault) => write!(f, "`{program}`: {}", fault.reason),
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

/// The own reason of `agent`, trimmed and capped at a few hundred characters; `words` is empty when
/// it gave none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub agent: AgentId,
    pub words: String,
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
    /// As [`Error::File`], from a removal: the entry may still be in a config file.
    Removal(FileError),
    /// A removal did not read or change Claude Code's settings: its usage bridge may still be there.
    Bridge(FileError),
    /// The agent's CLI was not found, and the entry in this config file names no program, so Toolcrab
    /// left it.
    EntryLeft(PathBuf),
    /// The agent's CLI was not found, and this config file, which Toolcrab cannot read, names
    /// Toolcrab: the entry may still be there.
    MayBeLeft(PathBuf),
    /// The agent keeps the entry off, as [`Status::Blocked`] with this reason; Connect cannot
    /// change that.
    Blocked(Said),
    /// The add ended without an error but the agent then reported `status`.
    NotConfirmed {
        status: Status,
        said: Said,
    },
    /// The removal ended without an error but the agent still has the entry.
    NotRemoved,
}

impl Error {
    fn log_run(&self) {
        if let Error::Run(error) = self {
            error.log();
        }
    }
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
    let scope = match op {
        Op::AddLocal | Op::RemoveLocal => "local",
        _ => "user",
    };
    Some(match (id, op) {
        (AgentId::ClaudeCode, Op::Add | Op::AddLocal) => with_cli(
            &["mcp", "add", "--scope", scope, SERVER_NAME, "--"],
            &server,
        ),
        (AgentId::ClaudeCode, Op::Status) => words(&["mcp", "get", SERVER_NAME]),
        (AgentId::ClaudeCode, Op::Remove | Op::RemoveLocal) => {
            words(&["mcp", "remove", SERVER_NAME, "--scope", scope])
        }
        (AgentId::Codex, Op::Add) => with_cli(&["mcp", "add", SERVER_NAME, "--"], &server),
        (AgentId::Codex, Op::Status) => words(&["mcp", "get", SERVER_NAME, "--json"]),
        (AgentId::Codex, Op::Remove) => words(&["mcp", "remove", SERVER_NAME]),
        (AgentId::OpenCode, Op::AddOpencode(OpencodeAdd::Global)) => {
            with_cli(&["mcp", "add", "--global", SERVER_NAME, "--"], &server)
        }
        (AgentId::OpenCode, Op::AddOpencode(OpencodeAdd::Plain)) => {
            with_cli(&["mcp", "add", SERVER_NAME, "--"], &server)
        }
        (AgentId::Hermes, Op::Add) => {
            with_cli(&["mcp", "add", SERVER_NAME, "--command"], &["--args"])
                .into_iter()
                .chain(words(&server))
                .collect()
        }
        (AgentId::Hermes, Op::Status) => words(&["mcp", "get", SERVER_NAME, "--json"]),
        (AgentId::Hermes, Op::Remove) => words(&["mcp", "remove", SERVER_NAME]),
        (AgentId::OpenCode, Op::Add | Op::Status | Op::Remove)
        | (AgentId::ClaudeDesktop, _)
        | (_, Op::AddOpencode(_) | Op::AddLocal | Op::RemoveLocal) => return None,
    })
}

/// The arguments [`connect`] gives `id`'s CLI to add the server with `cli` as its program; `None`
/// for an agent whose route adds by editing its config file, and for OpenCode without the
/// `opencode` form that [`check`] told. `scope` is Claude Code's; the other agents have only
/// [`Scope::User`].
pub fn add_args(
    id: AgentId,
    opencode: Option<OpencodeAdd>,
    scope: Scope,
    cli: &Path,
) -> Option<Vec<OsString>> {
    args(id, opencode.map_or(scope.add(), Op::AddOpencode), cli)
}

/// The arguments [`connect`] and [`disconnect`] give `id`'s CLI to remove the server from `scope`, as
/// in [`add_args`]; `None` for an agent whose route removes by editing its config file.
pub fn remove_args(id: AgentId, scope: Scope, cli: &Path) -> Option<Vec<OsString>> {
    args(id, scope.remove(), cli)
}

/// What a status run of `id`'s CLI says, with `cli` as Toolcrab's command; `None` when the
/// output is not understood. A missing server is an error saying "No MCP server …".
/// Codex (verified on 0.172.0): `transport.command`, `transport.args`, `enabled` (on when absent) and,
/// when off, `disabled_reason` of `mcp get --json`.
/// Claude Code (assumed): `Command:` and `Args:` lines of `mcp get`.
/// Hermes (verified on 1.1.2): see [`hermes_status`].
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
/// Decision record: `docs/adr/0133-known-limit-claude-code-off-for-home-folder.md`.
fn parse_status(id: AgentId, cli: &Path, ran: &Ran) -> Option<Status> {
    let missing = || {
        format!("{}\n{}", ran.stdout, ran.stderr)
            .to_lowercase()
            .contains("no mcp server")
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
            let args: Vec<&str> = field("Args:")
                .unwrap_or_default()
                .split_whitespace()
                .collect();
            let ours = Path::new(command) == cli && starts_server(id, &args);
            Some(entry_status(ours, true))
        }
        AgentId::Codex => {
            let json: serde_json::Value = serde_json::from_str(&ran.stdout).ok()?;
            let transport = json.get("transport")?;
            let enabled = json
                .get("enabled")
                .map_or(Some(true), serde_json::Value::as_bool)?;
            let rule = match json.get("disabled_reason") {
                Some(reason) if !enabled && !reason.is_null() => Some(capped(reason.as_str()?)),
                _ => None,
            };
            let ours = transport["command"].as_str().map(Path::new) == Some(cli)
                && transport["args"].as_array().is_some_and(|args| {
                    args.iter()
                        .map(serde_json::Value::as_str)
                        .collect::<Option<Vec<_>>>()
                        .is_some_and(|args| starts_server(id, &args))
                });
            Some(match (entry_status(ours, enabled), rule) {
                (Status::Disabled, Some(rule)) => Status::Blocked(rule),
                (status, _) => status,
            })
        }
        AgentId::OpenCode | AgentId::ClaudeDesktop => None,
    }
}

/// The status of a registered entry: `ours` when it runs Toolcrab's current CLI with its arguments,
/// `enabled` when its switch is on.
pub(super) fn entry_status(ours: bool, enabled: bool) -> Status {
    match (ours, enabled) {
        (false, _) => Status::Stale,
        (true, true) => Status::Connected,
        (true, false) => Status::Disabled,
    }
}

/// What Hermes' `mcp get --json` says, with `cli` as Toolcrab's command; `None` when it is not
/// understood, as for an entry that has no command or one whose differing command or argument
/// Hermes masked. A missing server is exit code 1 with a sentence on stdout.
///
/// Decision record: `docs/adr/0117-known-limit-hermes-broken-config.md`.
/// Decision record: `docs/adr/0118-known-limit-hermes-masked-path.md`.
/// Decision record: `docs/adr/0125-hermes-status-and-confirmation.md`.
fn hermes_status(cli: &Path, ran: &Ran) -> Option<Status> {
    match ran.code {
        Some(0) => {}
        Some(1) if ran.stdout.contains("not found in config") => {
            return Some(Status::NotConnected);
        }
        _ => return None,
    }
    let entry: HermesEntry = serde_json::from_str(&ran.stdout).ok()?;
    let args: Vec<&str> = entry.args.iter().map(String::as_str).collect();
    let ours = Path::new(&entry.command) == cli && starts_server(AgentId::Hermes, &args);
    let masked = std::iter::once(&entry.command)
        .chain(&entry.args)
        .any(|value| {
            ["...", "***", "«redacted"]
                .iter()
                .any(|mask| value.contains(mask))
        });
    (ours || !masked).then(|| entry_status(ours, entry.enabled))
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
///
/// Decision record: `docs/adr/0116-known-limit-hermes-before-1-0.md`.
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
/// its entry, `program mcp --agent claude_desktop`; with `program` `None` (a
/// [`Status::Stale`] entry) a server of any Toolcrab program counts. `None` when the list cannot be read.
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
/// Toolcrab's own CLI program (absolute). Blocking (one run, up to [`STATUS_TIMEOUT`], a file read,
/// or for OpenCode both): never on the UI thread.
pub fn status(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<Status, Error> {
    check(os, system, detection, cli).0
}

/// What [`check`] tells, in its order.
pub type Checked = (
    Result<Status, Error>,
    Option<Result<OpencodeAdd, Error>>,
    Option<Scope>,
);

/// [`status`], and for an OpenCode that Connect or Update would add the server to
/// ([`Status::NotConnected`], [`Status::Stale`]) how it does that, else why it cannot. Last, for a
/// Claude Code entry that needs an update, the scope Update replaces it in; `None` when Update would
/// change nothing, as no scope here holds the entry or the config file cannot be read, which Update
/// then tells. Logs a run that did not start or end, and that file when it cannot be read. Blocking,
/// as [`status`], with one more file read for such an entry.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn check(os: Os, system: &dyn System, detection: &Detection, cli: &Path) -> Checked {
    let version = Version::of(os, system, detection);
    let registered = registration(os, system, detection, cli, &version);
    let scope = match &registered {
        Ok((status, program))
            if detection.id == AgentId::ClaudeCode
                && plan(detection.id, status) == Some(Plan::Replace) =>
        {
            replaced_scope(os, system, program.as_deref())
                .inspect_err(FileError::log)
                .unwrap_or_default()
        }
        _ => None,
    };
    let status = registered.map(|(status, _)| status);
    let adds = detection.id == AgentId::OpenCode
        && matches!(status, Ok(Status::NotConnected | Status::Stale));
    let add = adds.then(|| version.read(opencode_add));
    match &status {
        Ok(Status::Unknown(Reason::Run(error))) => error.log(),
        Ok(_) => {}
        Err(error) => error.log_run(),
    }
    if let Some(Err(error)) = &add {
        error.log_run();
    }
    (status, add, scope)
}

/// The version of the installed OpenCode, asked of its program at most once and only when read.
struct Version<'a> {
    os: Os,
    system: &'a dyn System,
    program: Option<&'a Path>,
    answer: OnceCell<Result<Release, Problem>>,
}

impl<'a> Version<'a> {
    fn of(os: Os, system: &'a dyn System, detection: &'a Detection) -> Self {
        Self {
            os,
            system,
            program: detection.program.as_ref().map(|found| found.path.as_path()),
            answer: OnceCell::new(),
        }
    }

    /// What `read` makes of the version, or of the problem of asking for it. Blocking (one run at
    /// the first call).
    fn read<T>(
        &self,
        read: impl FnOnce(&Result<Release, Problem>) -> Result<T, Problem>,
    ) -> Result<T, Error> {
        let program = self.program.ok_or(Error::NotInstalled)?;
        let answer = self.answer.get_or_init(|| {
            let step = Step {
                program,
                args: vec![OsString::from("--version")],
                input: b"",
                timeout: STATUS_TIMEOUT,
            };
            let ran = run(self.os, self.system, &step).map_err(|error| error.problem)?;
            (ran.code == Some(0))
                .then(|| config_file::release(&ran.stdout))
                .flatten()
                .ok_or_else(|| failed(program, &ran).problem)
        });
        read(answer).map_err(|problem| {
            Error::Run(RunError {
                program: program.into(),
                problem,
            })
        })
    }
}

/// [`status`], with the program the entry runs as the agent's CLI tells it (`None` for a config
/// file route, or when not told).
fn registration(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    version: &Version,
) -> Result<(Status, Option<String>), Error> {
    let cli_text = cli_text(os, cli)?;
    if detection.id.agent().route != Route::Cli {
        return match file_status(os, system, detection, cli_text, version) {
            Ok(status) => Ok((status, None)),
            Err(Error::File(error)) => Ok((Status::Unknown(Reason::File(error)), None)),
            Err(Error::Run(error)) => Ok((Status::Unknown(Reason::Run(error)), None)),
            Err(error) => Err(error),
        };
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

/// How [`connect`] gets an agent connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Adds the entry.
    Add,
    /// Removes the entry, then adds it.
    Replace,
    /// Turns the entry on in the agent's config file and keeps the rest of it.
    TurnOn,
}

/// What [`connect`] does to `id`, an agent whose CLI adds the server, in `status`; `None` when it
/// changes nothing, as the server is connected, the agent keeps it off or the status is unknown.
/// It does not cover Claude Desktop, whose config file [`config_file::plan_add`] merges.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn plan(id: AgentId, status: &Status) -> Option<Plan> {
    match status {
        Status::Connected | Status::Blocked(_) | Status::Unknown(_) => None,
        Status::NotConnected => Some(Plan::Add),
        Status::Disabled if id == AgentId::OpenCode => Some(Plan::TurnOn),
        Status::Stale | Status::Disabled => Some(Plan::Replace),
    }
}

/// Registers the server in the agent, idempotently: nothing changes when it is already there
/// with this command; an entry turned off in OpenCode is turned on in its config file, the rest of
/// it kept; another command or one turned off elsewhere is removed first, and stays removed when
/// the add then fails. An OpenCode whose version cannot add the server, or is not known, stays as
/// it is. A [`Status::Blocked`] entry stays as it is ([`Error::Blocked`]). Claude Code's entry is
/// replaced in the scope Claude Code uses it from, other scopes kept; one from a file Toolcrab does
/// not change stays ([`Error::NotConfirmed`]). OpenCode's is replaced in the place OpenCode takes it
/// from; in the other place of that file an entry goes only when [`Owner::This`] of `cli` takes it. All but
/// Claude Desktop's is confirmed by a status. Logs a run that did not start or end.
/// Blocking (up to four runs, or file reads and writes): never on the UI thread.
pub fn connect(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<(), Error> {
    add_or_update(os, system, detection, cli).inspect_err(Error::log_run)
}

/// [`connect`] without its log line.
fn add_or_update(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<(), Error> {
    if detection.id.agent().route == Route::ConfigMerge {
        let cli = cli_text(os, cli)?;
        edit_config(os, system, detection.id, |path, before| {
            config_file::plan_add(path, before, cli)
        })?;
        return Ok(());
    }
    if detection.program.is_none() {
        return Err(Error::NotInstalled);
    }
    let said = |words| Said {
        agent: detection.id,
        words,
    };
    let version = Version::of(os, system, detection);
    let status = || registration(os, system, detection, cli, &version);
    let (before, program) = status()?;
    let plan = plan(detection.id, &before);
    let scope = match plan {
        Some(Plan::Replace) if detection.id == AgentId::ClaudeCode => {
            replaced_scope(os, system, program.as_deref())?.ok_or_else(|| Error::NotConfirmed {
                status: before.clone(),
                said: said(String::new()),
            })?
        }
        _ => Scope::User,
    };
    match before {
        Status::Unknown(reason) => return Err(reason.into()),
        Status::Blocked(reason) => return Err(Error::Blocked(said(reason))),
        Status::NotConnected | Status::Connected | Status::Stale | Status::Disabled => {}
    }
    let refusal = match plan {
        None => return Ok(()),
        Some(Plan::TurnOn) => {
            turn_on(os, system, detection, cli, &version)?;
            String::new()
        }
        Some(plan @ (Plan::Add | Plan::Replace)) => {
            let op = match detection.id {
                AgentId::OpenCode => Op::AddOpencode(version.read(opencode_add)?),
                _ => scope.add(),
            };
            let add = prepare(detection, op, cli)?;
            match (plan, detection.id) {
                (Plan::Replace, AgentId::OpenCode) => {
                    let reads = version.read(|version| version.clone().map(Reads::of))?;
                    edit_config(os, system, detection.id, |path, before| {
                        config_file::plan_replace(path, before, reads, &|program| {
                            Owner::This(cli).takes(os, system, program)
                        })
                    })?;
                }
                (Plan::Replace, _) => {
                    remove(os, system, detection, cli, scope)?;
                }
                _ => {}
            }
            let added = change(os, system, &add)?;
            match detection.id {
                AgentId::Hermes => hermes_refusal(&added.stdout),
                _ => String::new(),
            }
        }
    };
    match status()?.0 {
        Status::Connected => Ok(()),
        Status::Unknown(reason) => Err(reason.into()),
        Status::Blocked(reason) => Err(Error::Blocked(said(reason))),
        status => Err(Error::NotConfirmed {
            status,
            said: said(refusal),
        }),
    }
}

/// Turns on Toolcrab's entries that are turned off in OpenCode's config file.
fn turn_on(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    version: &Version,
) -> Result<(), Error> {
    let cli = cli_text(os, cli)?;
    let path = config_path(os, system, detection.id)?;
    let text = config_file::read(system, &path)?;
    let reads = opencode_reads(version, &path, text.as_deref(), cli)?;
    if let Some(change) = config_file::plan_turn_on(&path, text, cli, reads)? {
        config_file::apply(system, &change)?;
    }
    Ok(())
}

/// Removes the server from the agent, idempotently: nothing more happens when it is not there. For
/// Hermes, whose removal ends without an error whatever it did, a status confirms it. Without the
/// agent's CLI its config file is looked at: Claude Code's entries, of the user scope and of the home
/// folder's local scope, and Codex' are taken out of it, Hermes' is an error that names the file, and
/// [`Error::NotInstalled`] means that none is there.
/// Of several entries of one agent, those [`Owner::This`] of `cli` takes go and another copy's stay;
/// another copy's goes only when there is no such entry.
/// Blocking (up to three runs, or file reads and a write): never on the UI thread.
pub fn disconnect(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
) -> Result<(), Error> {
    let own = Owner::This(cli);
    let owner = if holds_taken(os, system, detection.id, own).unwrap_or(true) {
        own
    } else {
        Owner::Any
    };
    disconnect_owned(os, system, detection, cli, owner).map(drop)
}

/// Whether one of `id`'s places holds an entry that `owner` takes; `false` for an agent with only
/// one place.
fn holds_taken(os: Os, system: &dyn System, id: AgentId, owner: Owner) -> Result<bool, FileError> {
    let takes = |program: Option<&str>| owner.takes(os, system, program);
    match id {
        AgentId::Codex | AgentId::Hermes => return Ok(false),
        AgentId::ClaudeCode => {
            let entries = claude_file_entries(os, system)?;
            return Ok(entries.iter().any(|(_, program)| takes(program.as_deref())));
        }
        AgentId::ClaudeDesktop | AgentId::OpenCode => {}
    }
    for path in id.agent().config_files(os, system) {
        if let Some(text) = config_file::read(system, &path)?
            && config_file::holds_entry(id, &path, &text, &takes)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The entries of Claude Code's own file that a run in the home folder uses, the one that wins
/// first, each with its program (`None`: it names none).
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
fn claude_file_entries(
    os: Os,
    system: &dyn System,
) -> Result<Vec<(Scope, Option<String>)>, FileError> {
    let id = AgentId::ClaudeCode;
    let path = config_path(os, system, id)?;
    let text = config_file::read(system, &path)?.unwrap_or_default();
    let Some(root) = config_file::parse(id, &path, &text)? else {
        return Ok(Vec::new());
    };
    let home = home(system, os).ok_or(FileError::NoPath)?;
    let [native, slashed] = config_file::local_scope_keys(&home);
    let user = ["mcpServers", SERVER_NAME].map(String::from).to_vec();
    let mut entries = Vec::new();
    for (scope, keys) in [
        (Scope::Local, native),
        (Scope::Local, slashed),
        (Scope::User, user),
    ] {
        if entries.iter().all(|(held, _)| *held != scope)
            && let Some(program) = config_file::program_at(id, &path, &root, &keys)?
        {
            entries.push((scope, program));
        }
    }
    Ok(entries)
}

/// [`claude_file_entries`], given the program `shown` by Claude Code: it stands in for a program
/// that is missing or has a variable in it, and for the user scope when the file holds no entry.
fn claude_entries(
    os: Os,
    system: &dyn System,
    shown: Option<&str>,
) -> Result<Vec<(Scope, Option<String>)>, FileError> {
    let shown = shown.map(str::to_string);
    let mut entries = claude_file_entries(os, system)?;
    if entries.is_empty() {
        entries.push((Scope::User, shown.clone()));
    }
    for (_, program) in &mut entries {
        if program
            .as_ref()
            .is_none_or(|program| program.contains("${"))
        {
            program.clone_from(&shown);
        }
    }
    Ok(entries)
}

/// The scope that holds the entry whose program Claude Code has `shown`; `None` when none here does,
/// as for the entry of a project's file.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
fn replaced_scope(
    os: Os,
    system: &dyn System,
    shown: Option<&str>,
) -> Result<Option<Scope>, FileError> {
    Ok(claude_entries(os, system, shown)?
        .into_iter()
        .find(|(_, held)| held.as_deref() == shown)
        .map(|(scope, _)| scope))
}

/// Removes the entries `owner` takes from Claude Code, each by its CLI from its own scope. The one
/// that Claude Code has `shown` counts also when no scope here holds it: [`Error::NotRemoved`] when
/// `owner` takes it, else an entry that stays. A run that fails does not stop the rest; the first error is given.
fn disconnect_claude(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    owner: Owner,
    shown: Option<String>,
) -> Result<Entry, Error> {
    let takes = |program: &Option<String>| owner.takes(os, system, program.as_deref());
    let entries = claude_entries(os, system, shown.as_deref()).map_err(Error::Removal)?;
    let results: Vec<_> = entries
        .iter()
        .map(|(scope, program)| {
            if takes(program) {
                remove(os, system, detection, cli, *scope)
            } else {
                Ok(Entry::OtherCopy)
            }
        })
        .collect();
    let done = Entry::of_all(results)?;
    if entries.iter().any(|(_, program)| *program == shown) {
        return Ok(done);
    }
    if takes(&shown) {
        return Err(Error::NotRemoved);
    }
    Ok(done.and(Entry::OtherCopy))
}

/// [`disconnect`], then for Claude Code the removal of its usage bridge
/// ([`status_bridge::remove`] with `saved`). `Ok(Some(error))`: the agent is
/// disconnected, but the bridge could not be read or removed, so it may still be in Claude Code's
/// settings. Logs a run that did not start or end. Blocking.
pub fn disconnect_with_bridge(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    saved: Result<PathBuf, FileError>,
) -> Result<Option<FileError>, Error> {
    disconnect(os, system, detection, cli).inspect_err(Error::log_run)?;
    if detection.id != AgentId::ClaudeCode {
        return Ok(None);
    }
    let removed = saved.and_then(|saved| status_bridge::remove(os, system, &saved, Owner::Any));
    Ok(removed.err())
}

/// What a removal found of Toolcrab's entry in an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    NotThere,
    Removed,
    /// It runs a program that the [`Owner`] does not take, so it stays.
    OtherCopy,
    /// One was removed, and another stays as in [`Entry::OtherCopy`].
    RemovedBesideOther,
}

impl Entry {
    /// What was found in two places together.
    fn and(self, other: Entry) -> Entry {
        match (self, other) {
            (Entry::NotThere, one) | (one, Entry::NotThere) => one,
            (one, same) if one == same => one,
            _ => Entry::RemovedBesideOther,
        }
    }

    /// What was found in all places together, or the first error.
    fn of_all<E>(results: Vec<Result<Entry, E>>) -> Result<Entry, E> {
        results
            .into_iter()
            .try_fold(Entry::NotThere, |all, one| Ok(all.and(one?)))
    }
}

/// [`disconnect`] of the entries `owner` takes; another entry stays.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
fn disconnect_owned(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    owner: Owner,
) -> Result<Entry, Error> {
    if detection.id.agent().route != Route::Cli {
        return take_from_files(os, system, detection.id, owner);
    }
    if detection.program.is_none() {
        return match take_from_files(os, system, detection.id, owner)? {
            Entry::NotThere => Err(Error::NotInstalled),
            entry => Ok(entry),
        };
    }
    match registration(
        os,
        system,
        detection,
        cli,
        &Version::of(os, system, detection),
    )? {
        (Status::NotConnected, _) => Ok(Entry::NotThere),
        (Status::Connected | Status::Stale, program) if detection.id == AgentId::ClaudeCode => {
            disconnect_claude(os, system, detection, cli, owner, program)
        }
        (Status::Connected | Status::Stale | Status::Disabled | Status::Blocked(_), program) => {
            if !owner.takes(os, system, program.as_deref()) {
                return Ok(Entry::OtherCopy);
            }
            let removed = remove(os, system, detection, cli, Scope::User)?;
            if detection.id != AgentId::Hermes {
                return Ok(removed);
            }
            match status(os, system, detection, cli)? {
                Status::NotConnected => Ok(removed),
                Status::Unknown(reason) => Err(reason.into()),
                Status::Connected | Status::Stale | Status::Disabled | Status::Blocked(_) => {
                    Err(Error::NotRemoved)
                }
            }
        }
        (Status::Unknown(reason), _) => Err(reason.into()),
    }
}

/// Takes the entries `owner` takes out of every config file of `id`, or for Hermes only looks. A file
/// that fails does not stop the rest; the first error is given.
fn take_from_files(os: Os, system: &dyn System, id: AgentId, owner: Owner) -> Result<Entry, Error> {
    let files = id.agent().config_files(os, system);
    if files.is_empty() {
        return Err(Error::Removal(FileError::NoPath));
    }
    let take = |path: &PathBuf| match id {
        AgentId::Hermes => look(system, path),
        AgentId::Codex if names_no_program(system, path).map_err(Error::Removal)? => {
            Err(Error::EntryLeft(path.into()))
        }
        AgentId::Codex | AgentId::ClaudeCode | AgentId::ClaudeDesktop | AgentId::OpenCode => {
            remove_from(os, system, id, path, owner).map_err(Error::Removal)
        }
    };
    Entry::of_all(files.iter().map(take).collect())
}

/// Whether Codex' config file at `path` holds an entry that names no program: no removal edits it.
///
/// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
pub fn names_no_program(system: &dyn System, path: &Path) -> Result<bool, FileError> {
    let text = config_file::read(system, path)?.unwrap_or_default();
    Ok(config_file::codex_held(path, &text)? == Held::Entry(None))
}

/// Whether Hermes' config file at `path`, which Toolcrab does not edit, may hold an entry: that is
/// an error.
fn look(system: &dyn System, path: &Path) -> Result<Entry, Error> {
    let text = config_file::read(system, path).map_err(Error::Removal)?;
    match config_file::hermes_held(&text.unwrap_or_default()) {
        Held::No => Ok(Entry::NotThere),
        Held::Entry(_) | Held::Named => Err(Error::MayBeLeft(path.into())),
    }
}

/// Whether `id`'s CLI may tell another entry than the agent's own config file holds, so that the
/// file cannot tell what [`disconnect_each`] does: another file or scope has a say, or the entry is
/// written in a way that the CLI may show otherwise. `true` also when that cannot be read, `false`
/// for an agent without such a CLI. Runs nothing. Blocking.
///
/// Decision record: `docs/adr/0137-uninstall-one-plan-one-executor.md`.
pub fn cli_may_differ(os: Os, system: &dyn System, id: AgentId) -> bool {
    match id {
        AgentId::ClaudeCode => claude_may_differ(os, system),
        AgentId::Codex => codex_may_differ(os, system),
        AgentId::Hermes | AgentId::ClaudeDesktop | AgentId::OpenCode => Ok(false),
    }
    .unwrap_or(true)
}

/// [`cli_may_differ`] of Claude Code: an administrator's file, a project's `.mcp.json`, the local
/// scope of the home folder, or an entry with no program or with a variable in it.
fn claude_may_differ(os: Os, system: &dyn System) -> Result<bool, FileError> {
    let id = AgentId::ClaudeCode;
    let managed = match os {
        Os::Mac => "/Library/Application Support/ClaudeCode/managed-mcp.json",
        Os::Linux => "/etc/claude-code/managed-mcp.json",
        Os::Windows => "C:\\Program Files\\ClaudeCode\\managed-mcp.json",
    };
    if system.exists(Path::new(managed)) {
        return Ok(true);
    }
    let home = home(system, os).ok_or(FileError::NoPath)?;
    for folder in home.ancestors() {
        let path = folder.join(".mcp.json");
        if let Some(text) = config_file::read(system, &path)?
            && config_file::holds_entry(id, &path, &text, &|_| true)?
        {
            return Ok(true);
        }
    }
    let path = config_path(os, system, id)?;
    let Some(text) = config_file::read(system, &path)? else {
        return Ok(false);
    };
    let unclear = |program: Option<&str>| program.is_none_or(|program| program.contains("${"));
    if config_file::holds_entry(id, &path, &text, &unclear)? {
        return Ok(true);
    }
    let Some(root) = config_file::parse(id, &path, &text)? else {
        return Ok(false);
    };
    for folder in home.ancestors() {
        let folder = folder.to_string_lossy();
        for folder in [folder.to_string(), folder.replace('\\', "/")] {
            let keys = ["projects", &folder, "mcpServers", SERVER_NAME];
            if let Lookup::Found { .. } = config_file::lookup(&path, &root, &keys)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// [`cli_may_differ`] of Codex: a file for the whole computer, or an entry with no program.
fn codex_may_differ(os: Os, system: &dyn System) -> Result<bool, FileError> {
    let held = |path: &Path| {
        let text = config_file::read(system, path)?.unwrap_or_default();
        config_file::codex_held(path, &text)
    };
    for path in ["/etc/codex/config.toml", "/etc/codex/managed_config.toml"] {
        if held(Path::new(path))? != Held::No {
            return Ok(true);
        }
    }
    Ok(held(&config_path(os, system, AgentId::Codex)?)? == Held::Entry(None))
}

/// What [`disconnect_each`] did in one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disconnected {
    pub id: AgentId,
    /// Claude Code's usage bridge; `None` for an agent that has none.
    pub bridge: Option<Result<Removed, FileError>>,
    /// The agent's MCP entry; [`Error::NotInstalled`] when its CLI was not found and its config file
    /// holds none.
    pub entry: Result<Entry, Error>,
}

/// Removes this copy of Toolcrab from every agent of `detections`, Claude Code's usage bridge first
/// ([`status_bridge::remove_with`] with `saved` and `unreadable`, also when its CLI is missing): the
/// entries that [`Owner::This`] of `cli` takes, so another copy's stay. A failure does not stop the
/// rest. Blocking.
pub fn disconnect_each(
    os: Os,
    system: &dyn System,
    detections: &[Detection],
    cli: &Path,
    saved: &Path,
    unreadable: Unreadable,
) -> Vec<Disconnected> {
    let owner = Owner::This(cli);
    detections
        .iter()
        .map(|detection| Disconnected {
            id: detection.id,
            bridge: (detection.id == AgentId::ClaudeCode)
                .then(|| status_bridge::remove_with(os, system, saved, owner, unreadable)),
            entry: disconnect_owned(os, system, detection, cli, owner),
        })
        .collect()
}

/// [`disconnect_each`] that leaves the usage bridge when the user's own status line cannot be read
/// ([`Unreadable::Refuse`]). Each agent's result, the bridge's error before the entry's;
/// [`Error::NotInstalled`] for an agent whose CLI was not found and whose config file holds no entry.
/// Blocking.
pub fn disconnect_all(
    os: Os,
    system: &dyn System,
    detections: &[Detection],
    cli: &Path,
    saved: &Path,
) -> Vec<(AgentId, Result<(), Error>)> {
    disconnect_each(os, system, detections, cli, saved, Unreadable::Refuse)
        .into_iter()
        .map(|done| {
            let bridge = done.bridge.unwrap_or(Ok(Removed::NOTHING));
            let result = bridge.map_err(Error::Bridge).and(done.entry).map(drop);
            (done.id, result)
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

/// Removes the entry by the agent's CLI, whatever its command, Claude Code's from `scope`.
fn remove(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &Path,
    scope: Scope,
) -> Result<Entry, Error> {
    let step = prepare(detection, scope.remove(), cli)?;
    change(os, system, &step).map(|_| Entry::Removed)
}

/// Removes the entries `owner` takes from `id`'s config file at `path`.
fn remove_from(
    os: Os,
    system: &dyn System,
    id: AgentId,
    path: &Path,
    owner: Owner,
) -> Result<Entry, FileError> {
    let takes = |program: Option<&str>| owner.takes(os, system, program);
    let Some(before) = config_file::read(system, path)? else {
        return Ok(Entry::NotThere);
    };
    let places = config_file::removal_places(os, system, id)?;
    let stays = |program: Option<&str>| !takes(program);
    let left = if config_file::holds_entry_at(id, path, &before, &places, &stays)? {
        Entry::OtherCopy
    } else {
        Entry::NotThere
    };
    match config_file::plan_remove_at(id, path, Some(before), &places, &takes)? {
        Some(change) => config_file::apply(system, &change).map(|()| left.and(Entry::Removed)),
        None => Ok(left),
    }
}

/// Applies the change that `plan` makes of `id`'s config file, given its path and its text (`None`:
/// no file). Nothing is written when `plan` gives no change.
fn edit_config(
    os: Os,
    system: &dyn System,
    id: AgentId,
    plan: impl FnOnce(&Path, Option<String>) -> Result<Option<Change>, FileError>,
) -> Result<(), FileError> {
    let path = config_path(os, system, id)?;
    let before = config_file::read(system, &path)?;
    match plan(&path, before)? {
        Some(change) => config_file::apply(system, &change),
        None => Ok(()),
    }
}

/// The agent's config file now: OpenCode's may have become `.jsonc` since detection.
fn config_path(os: Os, system: &dyn System, id: AgentId) -> Result<PathBuf, FileError> {
    id.agent().config_file(os, system).ok_or(FileError::NoPath)
}

fn file_status(
    os: Os,
    system: &dyn System,
    detection: &Detection,
    cli: &str,
    version: &Version,
) -> Result<Status, Error> {
    let path = config_path(os, system, detection.id)?;
    let text = config_file::read(system, &path)?;
    let text = text.as_deref();
    if detection.id == AgentId::ClaudeDesktop {
        return Ok(config_file::desktop_status(&path, text, cli)?);
    }
    let reads = opencode_reads(version, &path, text, cli)?;
    match config_file::opencode_status(reads, &path, text, cli)? {
        Some(status) => Ok(status),
        None => version.read(|_| {
            Err(Problem::TooOld {
                needs: config_file::SERVERS_SINCE,
            })
        }),
    }
}

/// How the installed OpenCode reads its config file at `path` with this `text`. Its version is
/// asked (one run) only when the versions would make a different status of `text`.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
fn opencode_reads(
    version: &Version,
    path: &Path,
    text: Option<&str>,
    cli: &str,
) -> Result<Reads, Error> {
    let [flat, flat_first, servers_first] =
        Reads::ALL.map(|reads| config_file::opencode_status(reads, path, text, cli));
    let newest = servers_first?;
    if flat? == newest && flat_first? == newest {
        return Ok(Reads::ServersFirst);
    }
    version.read(|version| version.clone().map(Reads::of))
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
///
/// Decision record: `docs/adr/0125-hermes-status-and-confirmation.md`.
fn prepare<'a>(detection: &'a Detection, op: Op, cli: &Path) -> Result<Step<'a>, Error> {
    let args = args(detection.id, op, cli).expect("a CLI step of an agent whose route has it");
    let program = detection.program.as_ref().ok_or(Error::NotInstalled)?;
    let (input, timeout): (&[u8], _) = match (detection.id, op) {
        (AgentId::Hermes, Op::Add) => (b"\n", HERMES_ADD_TIMEOUT),
        (_, Op::Status) => (b"", STATUS_TIMEOUT),
        (_, Op::Add | Op::AddOpencode(_) | Op::Remove | Op::AddLocal | Op::RemoveLocal) => {
            (b"", CHANGE_TIMEOUT)
        }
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
    let not_run = |problem| RunError {
        program: step.program.to_path_buf(),
        problem,
    };
    let home = home(system, os).ok_or_else(|| not_run(Problem::NoHome))?;
    system
        .run_or_fault(step.program, &step.args, &home, step.input, step.timeout)
        .map_err(|fault| not_run(Problem::NotRun(fault)))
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

/// `text` trimmed, its line breaks kept. Of a text longer than [`OUTPUT_CAP`] characters, the whole
/// words within them and "…"; when the last of these words ends in the first half, or there is no
/// space, as many characters as fit, none cut off from its accents or emoji parts.
fn capped(text: &str) -> String {
    let text = text.trim();
    let Some((limit, _)) = text.char_indices().nth(OUTPUT_CAP) else {
        return text.to_string();
    };
    let starts = || text.char_indices().take(OUTPUT_CAP + 1);
    let cut = starts()
        .skip(OUTPUT_CAP / 2)
        .filter(|(at, c)| c.is_whitespace() && !text[..*at].ends_with(char::is_whitespace))
        .last()
        .or_else(|| starts().filter(|(at, _)| !splits(text, *at)).last())
        .map_or(limit, |(at, _)| at);
    format!("{}…", text[..cut].trim_end())
}

/// Whether a cut of `text` at the character boundary `at` takes an accent, an emoji part or half a
/// flag off the character before it; true at the start.
fn splits(text: &str, at: usize) -> bool {
    const JOINER: char = '\u{200D}';
    let is_flag_half = |c: &char| ('\u{1F1E6}'..='\u{1F1FF}').contains(c);
    let (before, after) = text.split_at(at);
    let (Some(last), Some(next)) = (before.chars().next_back(), after.chars().next()) else {
        return at == 0;
    };
    let is_skin_tone = ('\u{1F3FB}'..='\u{1F3FF}').contains(&next);
    let is_mark = next.escape_debug().to_string().starts_with("\\u");
    let flag_halves = before.chars().rev().take_while(is_flag_half).count();
    last == JOINER || is_skin_tone || is_mark || (is_flag_half(&next) && flag_halves % 2 == 1)
}

#[cfg(test)]
mod tests {
    use super::super::detect::{Found, Source};
    use super::super::tests::{CLI, FakeSystem, under, unix_home, windows_home};
    use super::*;

    use toolcrab_core::testing::{capture_logs, logged_here};
    #[cfg(unix)]
    use toolcrab_core::{
        fault::Cause,
        testing::{TempDir, set_mode},
    };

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
            line(AgentId::OpenCode, Op::AddOpencode(OpencodeAdd::Plain)),
            Some(os_args(&[
                "mcp", "add", "toolcrab", "--", CLI, "mcp", "--agent", "opencode"
            ]))
        );
        assert_eq!(line(AgentId::OpenCode, Op::Add), None);
        assert_eq!(
            line(AgentId::OpenCode, Op::AddOpencode(OpencodeAdd::Global)),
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

    /// Codex 0.172.0's `mcp get toolcrab --json` with the member `enabled` as given.
    fn codex_get(command: &str, args: &str, enabled: &str) -> Ran {
        ran(
            0,
            &format!(
                r#"{{
  "name": "toolcrab",{enabled}
  "disabled_reason": null,
  "transport": {{
    "type": "stdio",
    "command": "{command}",
    "args": {args},
    "env": null,
    "env_vars": [],
    "cwd": null
  }},
  "enabled_tools": null,
  "disabled_tools": null,
  "startup_timeout_sec": null,
  "tool_timeout_sec": null
}}"#
            ),
            "",
        )
    }

    const CODEX_ON: &str = r#""enabled": true,"#;
    const CODEX_OFF: &str = r#""enabled": false,"#;

    #[test]
    fn codex_status_reads_the_switch() {
        let parse = |command: &str, args: &str, enabled: &str| {
            let ran = codex_get(command, args, enabled);
            parse_status(AgentId::Codex, Path::new(CLI), &ran)
        };
        let ours = r#"["mcp", "--agent", "codex"]"#;
        assert_eq!(parse(CLI, ours, CODEX_ON), Some(Status::Connected));
        assert_eq!(parse(CLI, ours, CODEX_OFF), Some(Status::Disabled));
        assert_eq!(parse(CLI, r#"["mcp"]"#, CODEX_OFF), Some(Status::Disabled));
        assert_eq!(parse(CLI, ours, ""), Some(Status::Connected));
        for wrong in [r#""false""#, "0", "null", "[]", "{}"] {
            let enabled = format!(r#""enabled": {wrong},"#);
            assert_eq!(parse(CLI, ours, &enabled), None, "{wrong}");
        }
        for enabled in [CODEX_ON, CODEX_OFF, ""] {
            assert_eq!(
                parse("/old/toolcrab", ours, enabled),
                Some(Status::Stale),
                "another command: {enabled}"
            );
            assert_eq!(
                parse(CLI, r#"["serve"]"#, enabled),
                Some(Status::Stale),
                "other arguments: {enabled}"
            );
        }
    }

    #[test]
    fn connect_replaces_a_turned_off_codex_entry() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let cli = Path::new(CLI);
        let ours = r#"["mcp", "--agent", "codex"]"#;
        let system = machine(vec![
            Ok(codex_get(CLI, ours, CODEX_OFF)),
            Ok(ok()),
            Ok(ok()),
            Ok(codex_get(CLI, ours, CODEX_ON)),
        ]);
        assert_eq!(connect(Os::Linux, &system, &codex, cli), Ok(()));
        let line = |op| args(AgentId::Codex, op, cli).unwrap();
        assert_eq!(
            run_args(&system),
            [
                line(Op::Status),
                line(Op::Remove),
                line(Op::Add),
                line(Op::Status)
            ]
        );

        let still_off = machine(vec![
            Ok(codex_get(CLI, ours, CODEX_OFF)),
            Ok(ok()),
            Ok(ok()),
            Ok(codex_get(CLI, ours, CODEX_OFF)),
        ]);
        assert_eq!(
            connect(Os::Linux, &still_off, &codex, cli),
            Err(Error::NotConfirmed {
                status: Status::Disabled,
                said: said(AgentId::Codex, ""),
            })
        );
        assert_eq!(still_off.runs.borrow().len(), 4, "tried once");
    }

    /// What Codex 0.180.0 on Linux printed for `mcp get toolcrab --json` with a rule against the
    /// entry in `/etc/codex/requirements.toml`; exit code 0, nothing on stderr.
    ///
    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    const CODEX_BLOCKED: &str = r#"{
  "name": "toolcrab",
  "enabled": false,
  "disabled_reason": "requirements (/etc/codex/requirements.toml)",
  "transport": {
    "type": "stdio",
    "command": "/usr/bin/toolcrab-cli",
    "args": [
      "mcp",
      "--agent",
      "codex"
    ],
    "env": null,
    "env_vars": [],
    "cwd": null
  },
  "enabled_tools": null,
  "disabled_tools": null,
  "startup_timeout_sec": null,
  "tool_timeout_sec": null
}
"#;

    const RULE: &str = "requirements (/etc/codex/requirements.toml)";

    fn said(agent: AgentId, words: &str) -> Said {
        Said {
            agent,
            words: words.into(),
        }
    }

    /// [`CODEX_BLOCKED`] with another command, member `enabled` and JSON of `disabled_reason`.
    fn codex_blocked(command: &str, enabled: &str, reason: &str) -> Ran {
        let mut answer = CODEX_BLOCKED.to_owned();
        for (seen, wanted) in [
            ("/usr/bin/toolcrab-cli", command),
            (CODEX_OFF, enabled),
            (&rule_json(), reason),
        ] {
            assert_eq!(answer.matches(seen).count(), 1, "{seen}");
            answer = answer.replace(seen, wanted);
        }
        ran(0, &answer, "")
    }

    fn rule_json() -> String {
        serde_json::to_string(RULE).unwrap()
    }

    #[test]
    fn codex_status_tells_a_rule_from_the_switch() {
        let parse = |command: &str, enabled: &str, reason: &str| {
            let ran = codex_blocked(command, enabled, reason);
            parse_status(AgentId::Codex, Path::new(CLI), &ran)
        };
        let blocked = Some(Status::Blocked(RULE.into()));
        assert_eq!(
            parse_status(
                AgentId::Codex,
                Path::new("/usr/bin/toolcrab-cli"),
                &ran(0, CODEX_BLOCKED, "")
            ),
            blocked,
            "as Codex printed it"
        );
        assert_eq!(parse(CLI, CODEX_OFF, &rule_json()), blocked);
        for command in ["/old/toolcrab", "/usr/bin/other"] {
            let by_switch = codex_get(command, r#"["mcp"]"#, CODEX_OFF);
            let status = parse(command, CODEX_OFF, &rule_json());
            assert_eq!(status, Some(Status::Stale), "{command}");
            assert_eq!(
                status,
                parse_status(AgentId::Codex, Path::new(CLI), &by_switch),
                "as without a rule: {command}"
            );
        }
        for enabled in [CODEX_ON, ""] {
            assert_eq!(
                parse(CLI, enabled, &rule_json()),
                Some(Status::Connected),
                "a reason counts only for an entry that is off: {enabled}"
            );
        }
        assert_eq!(parse(CLI, CODEX_OFF, "null"), Some(Status::Disabled));
        for wrong in ["0", "true", "[]", "{}"] {
            assert_eq!(parse(CLI, CODEX_OFF, wrong), None, "{wrong}");
        }
        let long = serde_json::to_string(&"x".repeat(OUTPUT_CAP + 1)).unwrap();
        assert_eq!(
            parse(CLI, CODEX_OFF, &long),
            Some(Status::Blocked(format!("{}…", "x".repeat(OUTPUT_CAP))))
        );
    }

    #[test]
    fn connect_leaves_a_codex_entry_that_a_rule_turned_off() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let blocked = codex_blocked(CLI, CODEX_OFF, &rule_json());
        let system = machine(vec![Ok(blocked)]);
        assert_eq!(
            connect(Os::Linux, &system, &codex, Path::new(CLI)),
            Err(Error::Blocked(said(AgentId::Codex, RULE)))
        );
        assert_eq!(system.runs.borrow().len(), 1, "only the status ran");
    }

    #[test]
    fn update_replaces_an_old_codex_entry_that_a_rule_turned_off() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let cli = Path::new(CLI);
        let line = |op| args(AgentId::Codex, op, cli).unwrap();
        for (after, result) in [
            (codex_blocked(CLI, CODEX_ON, "null"), Ok(())),
            (
                codex_blocked(CLI, CODEX_OFF, &rule_json()),
                Err(Error::Blocked(said(AgentId::Codex, RULE))),
            ),
        ] {
            let system = machine(vec![
                Ok(codex_blocked("/old/toolcrab", CODEX_OFF, &rule_json())),
                Ok(ok()),
                Ok(ok()),
                Ok(after),
            ]);
            assert_eq!(connect(Os::Linux, &system, &codex, cli), result);
            assert_eq!(
                run_args(&system),
                [
                    line(Op::Status),
                    line(Op::Remove),
                    line(Op::Add),
                    line(Op::Status)
                ]
            );
        }
    }

    #[test]
    fn a_codex_that_turns_the_added_entry_off_by_a_rule_says_why() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let system = machine(vec![
            Ok(ran(1, "", "Error: No MCP server named 'toolcrab' found.\n")),
            Ok(ok()),
            Ok(codex_blocked(CLI, CODEX_OFF, &rule_json())),
        ]);
        assert_eq!(
            connect(Os::Linux, &system, &codex, Path::new(CLI)),
            Err(Error::Blocked(said(AgentId::Codex, RULE)))
        );
    }

    #[test]
    fn disconnect_removes_a_codex_entry_that_a_rule_turned_off() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let blocked = codex_blocked(CLI, CODEX_OFF, &rule_json());
        let system = machine(vec![Ok(blocked), Ok(ok())]);
        assert_eq!(
            disconnect(Os::Linux, &system, &codex, Path::new(CLI)),
            Ok(())
        );
        assert_eq!(
            run_args(&system)[1],
            os_args(&["mcp", "remove", "toolcrab"])
        );
    }

    #[test]
    fn disconnect_removes_a_turned_off_codex_entry() {
        let codex = detection(AgentId::Codex, Some("/usr/local/bin/codex"));
        let system = machine(vec![Ok(codex_get(CLI, r#"["mcp"]"#, CODEX_OFF)), Ok(ok())]);
        assert_eq!(
            disconnect(Os::Linux, &system, &codex, Path::new(CLI)),
            Ok(())
        );
        assert_eq!(
            run_args(&system)[1],
            os_args(&["mcp", "remove", "toolcrab"])
        );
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

    const HERMES_NO_PROGRAM: &str = "\n  Connecting to 'toolcrab'...\n  ✗ Failed to connect: missing executable '/home/me/nowhere/toolcrab'\n  Install that command, or set mcp_servers.toolcrab.command in ~/.hermes/config.yaml to its full path.\n  Save config anyway (you can test later)? [y/N]: ";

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
                "Failed to connect: missing executable '/home/me/nowhere/toolcrab'".into(),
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
                    said: Said {
                        agent: AgentId::Hermes,
                        words: said,
                    },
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
            assert_eq!(said.agent, AgentId::Hermes);
            assert!(
                said.words
                    .starts_with("Failed to connect: missing executable")
            );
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
        for after in [
            hermes_get(CLI, true),
            hermes_get(CLI, false),
            hermes_get("/opt/old/toolcrab", true),
            hermes_get("/opt/old/toolcrab", false),
        ] {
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
        let unread = [
            (
                Err("timed out after 20 s".to_string()),
                Problem::NotRun(Fault::other("timed out after 20 s")),
            ),
            (Ok(ran(0, "{}", "")), Problem::NotUnderstood),
            (
                Ok(ran(3, "", "Traceback\n")),
                Problem::Failed {
                    code: Some(3),
                    stderr: "Traceback".into(),
                },
            ),
        ];
        for (after, problem) in unread {
            let system = machine(vec![
                Ok(hermes_get(CLI, true)),
                Ok(ran(0, HERMES_REMOVED, "")),
                after,
            ]);
            assert_eq!(
                disconnect(Os::Mac, &system, &hermes(), Path::new(CLI)),
                Err(Error::Run(RunError {
                    program: HERMES.into(),
                    problem,
                }))
            );
            assert_eq!(steps(&system), [get.clone(), remove.clone(), get.clone()]);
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
                problem: Problem::NotRun(Fault::other(timeout)),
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
    fn a_text_up_to_the_cap_stays_whole_and_a_longer_one_ends_after_a_whole_word() {
        let words = |count: usize| "word ".repeat(count);
        let exact = format!("{}words", words(59));
        assert_eq!(exact.chars().count(), OUTPUT_CAP);
        for whole in ["", "a", &exact[1..], &exact, "one\ntwo\r\n\r\nthree"] {
            assert_eq!(capped(whole), whole);
            assert_eq!(capped(&format!(" \n{whole}\r\n ")), whole, "trimmed first");
        }
        let kept = |text: &str| capped(text).strip_suffix('…').map(str::to_string);
        let before_the_last = words(59).trim_end().to_string();
        assert_eq!(
            kept(&format!("{exact}s")),
            Some(before_the_last.clone()),
            "301 characters, the cap inside the last word"
        );
        assert_eq!(kept(&format!("{exact} s")), Some(exact.clone()));
        assert_eq!(kept(&format!("{exact}\nnext line")), Some(exact));
        assert_eq!(
            kept(&format!("{before_the_last} \r\n\t {}", "x".repeat(400))),
            Some(before_the_last),
            "no space before the mark"
        );
        assert_eq!(
            kept(&"é日 ".repeat(150)),
            Some("é日 ".repeat(100).trim_end().to_string())
        );
        assert_eq!(
            kept(&"one\ntwo ".repeat(50)),
            Some(format!("{}one", "one\ntwo ".repeat(37))),
            "line breaks stay"
        );
    }

    #[test]
    fn a_long_text_whose_last_space_is_in_the_first_half_is_cut_at_the_cap() {
        const HALF: usize = OUTPUT_CAP / 2;
        for c in ["x", "日", "🦀"] {
            let text = |before: usize, all: usize| {
                format!("{} {}", c.repeat(before), c.repeat(all - before - 1))
            };
            let at_the_cap = |before| format!("{}…", text(before, OUTPUT_CAP));
            for all in [OUTPUT_CAP + 1, 700] {
                for before in [1, 4, HALF - 1] {
                    assert_eq!(capped(&text(before, all)), at_the_cap(before), "{before}");
                }
                for before in [HALF, HALF + 1] {
                    let word = format!("{}…", c.repeat(before));
                    assert_eq!(capped(&text(before, all)), word, "{before}");
                }
            }
            for before in [1, HALF - 1, HALF, HALF + 1] {
                let whole = text(before, OUTPUT_CAP);
                assert_eq!(capped(&whole), whole, "{before}");
            }
        }
        let wide = format!("a{}", " ".repeat(HALF + 10));
        let rest = OUTPUT_CAP - wide.len();
        assert_eq!(
            capped(&format!("{wide}{}", "x".repeat(400))),
            format!("{wide}{}…", "x".repeat(rest)),
            "a wide gap that starts in the first half"
        );
        for joined in ["🇺🇦", "👩\u{200D}🚀", "e\u{301}"] {
            let length = joined.chars().count();
            for inside in 1..length {
                let head = format!("one {}", "x".repeat(OUTPUT_CAP - 4 - inside));
                let cut = capped(&format!("{head}{joined}{joined}"));
                assert_eq!(cut, format!("{head}…"), "{inside} of {joined:?}");
            }
            let fits = format!("one {}{joined}", "x".repeat(OUTPUT_CAP - 4 - length));
            assert_eq!(capped(&format!("{fits}{joined}")), format!("{fits}…"));
        }
    }

    #[test]
    fn a_long_text_without_a_space_is_cut_at_the_cap_between_whole_characters() {
        for c in ["x", "é", "日", "。", "🦀"] {
            assert_eq!(capped(&c.repeat(OUTPUT_CAP - 1)), c.repeat(OUTPUT_CAP - 1));
            assert_eq!(capped(&c.repeat(OUTPUT_CAP)), c.repeat(OUTPUT_CAP));
            for count in [OUTPUT_CAP + 1, 400] {
                let cut = format!("{}…", c.repeat(OUTPUT_CAP));
                assert_eq!(capped(&c.repeat(count)), cut, "{count} {c}");
            }
        }
        for joined in [
            "👍\u{1F3FD}",
            "❤\u{FE0F}",
            "1\u{FE0F}\u{20E3}",
            "👩\u{200D}🚀",
            "👩\u{1F3FD}\u{200D}🚀",
            "🇺🇦",
            "e\u{301}",
            "e\u{301}\u{323}",
            "か\u{3099}",
            "ก\u{E34}",
        ] {
            let length = joined.chars().count();
            for inside in 1..length {
                let head = "x".repeat(OUTPUT_CAP - inside);
                let cut = capped(&format!("{head}{joined}"));
                assert_eq!(cut, format!("{head}…"), "{inside} of {joined:?}");
            }
            let head = "x".repeat(OUTPUT_CAP - length);
            let fits = format!("{head}{joined}");
            assert_eq!(capped(&fits), fits);
            assert_eq!(capped(&format!("{fits}x")), format!("{fits}…"));
        }
        let flags = "🇺🇦".repeat(200);
        assert_eq!(capped(&flags), format!("{}…", "🇺🇦".repeat(150)));
        let odd = capped(&format!("x{flags}"));
        assert_eq!(odd, format!("x{}…", "🇺🇦".repeat(149)));
        let one = format!("e{}", "\u{301}".repeat(400));
        assert_eq!(
            capped(&one).chars().count(),
            OUTPUT_CAP + 1,
            "one endless character is cut at the cap"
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
                said: said(AgentId::ClaudeCode, ""),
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
            matches!(results[0], (AgentId::ClaudeCode, Err(Error::Bridge(_)))),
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

    const OTHER_COPY: &str = "/Other/Toolcrab.app/Contents/MacOS/toolcrab";
    const GONE_COPY: &str = "/Gone/toolcrab";

    /// Claude Code with these programs in the local scope of the home folder and in the user scope,
    /// and the answers to its runs. [`OTHER_COPY`] exists, [`GONE_COPY`] does not.
    fn scoped_claude(
        local: Option<&str>,
        user: Option<&str>,
        replies: Vec<Ran>,
    ) -> (FakeSystem, Detection) {
        let servers = |program: Option<&str>| match program {
            Some(program) => serde_json::json!({
                "toolcrab": {"type": "stdio", "command": program, "args": ["mcp"]}
            }),
            None => serde_json::json!({}),
        };
        let file = serde_json::json!({
            "mcpServers": servers(user),
            "projects": {"/home/me": {"mcpServers": servers(local)}},
        });
        let system = machine(replies.into_iter().map(Ok).collect())
            .program(OTHER_COPY)
            .file("/home/me/.claude.json", &file.to_string());
        (system, detection(AgentId::ClaudeCode, Some(CLAUDE)))
    }

    /// The scopes that the remove runs of `system` named, in order.
    fn removed_scopes(system: &FakeSystem) -> Vec<String> {
        run_args(system)
            .iter()
            .filter(|args| args[1] == "remove")
            .map(|args| args[4].to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_removal_takes_only_the_scopes_of_claude_code_that_hold_our_entry() {
        let cli = Path::new(CLI);
        let (ours, other, gone) = (Some(CLI), Some(OTHER_COPY), Some(GONE_COPY));
        let own = Ok(Entry::Removed);
        let both = Ok(Entry::RemovedBesideOther);
        for (local, user, scopes, entry, button) in [
            (ours, other, &["local"][..], both.clone(), &["local"][..]),
            (other, ours, &["user"], both.clone(), &["user"]),
            (
                ours,
                ours,
                &["local", "user"],
                own.clone(),
                &["local", "user"],
            ),
            (ours, None, &["local"], own.clone(), &["local"]),
            (None, ours, &["user"], own, &["user"]),
            (gone, other, &["local"], both.clone(), &["local"]),
            (other, gone, &["user"], both, &["user"]),
            (other, None, &[], Ok(Entry::OtherCopy), &["local"]),
            (None, other, &[], Ok(Entry::OtherCopy), &["user"]),
            (other, other, &[], Ok(Entry::OtherCopy), &["local", "user"]),
        ] {
            let machine = || {
                let shown = assumed_claude_get(local.or(user).unwrap());
                scoped_claude(local, user, vec![shown, ok(), ok()])
            };
            let (system, claude) = machine();
            let done = disconnect_owned(Os::Mac, &system, &claude, cli, Owner::This(cli));
            assert_eq!(done, entry, "{local:?} {user:?}");
            assert_eq!(removed_scopes(&system), scopes, "{local:?} {user:?}");

            let (system, claude) = machine();
            assert_eq!(disconnect(Os::Mac, &system, &claude, cli), Ok(()));
            assert_eq!(
                removed_scopes(&system),
                button,
                "button: {local:?} {user:?}"
            );
        }
    }

    #[test]
    fn a_removal_leaves_claude_code_alone_when_our_entry_is_in_no_scope_it_can_change() {
        let cli = Path::new(CLI);
        let (system, claude) = scoped_claude(None, Some(OTHER_COPY), vec![assumed_claude_get(CLI)]);
        assert_eq!(
            disconnect_owned(Os::Mac, &system, &claude, cli, Owner::This(cli)),
            Err(Error::NotRemoved),
            "ours is in a project's file"
        );
        assert_eq!(system.runs.borrow().len(), 1);

        let (system, claude) = scoped_claude(None, None, vec![assumed_claude_get(CLI)]);
        let system = system.file("/home/me/.claude.json", "{ \"mcpServers\": ");
        for owner in [Owner::This(cli), Owner::Any] {
            system.replies.borrow_mut().clear();
            system
                .replies
                .borrow_mut()
                .push_back(Ok(assumed_claude_get(CLI)));
            let done = disconnect_owned(Os::Mac, &system, &claude, cli, owner);
            assert!(
                matches!(done, Err(Error::Removal(FileError::Syntax { .. }))),
                "{done:?}"
            );
        }
        assert!(removed_scopes(&system).is_empty());
    }

    #[test]
    fn another_copys_entry_that_only_claude_code_shows_is_told_beside_our_removed_one() {
        let cli = Path::new(CLI);
        let replies = vec![assumed_claude_get(OTHER_COPY), ok()];
        let (system, claude) = scoped_claude(None, Some(CLI), replies);
        assert_eq!(
            disconnect_owned(Os::Mac, &system, &claude, cli, Owner::This(cli)),
            Ok(Entry::RemovedBesideOther),
            "the other one is in a project's file"
        );
        assert_eq!(removed_scopes(&system), ["user"]);
    }

    #[test]
    fn what_was_found_in_several_places_tells_the_removed_and_the_kept() {
        use Entry::{NotThere, OtherCopy, Removed, RemovedBesideOther};
        for (places, all) in [
            (&[][..], NotThere),
            (&[NotThere, NotThere], NotThere),
            (&[NotThere, Removed, NotThere], Removed),
            (&[Removed, Removed], Removed),
            (&[NotThere, OtherCopy, NotThere], OtherCopy),
            (&[OtherCopy, OtherCopy], OtherCopy),
            (&[Removed, OtherCopy], RemovedBesideOther),
            (&[OtherCopy, Removed], RemovedBesideOther),
            (&[Removed, NotThere, OtherCopy], RemovedBesideOther),
            (&[OtherCopy, NotThere, Removed], RemovedBesideOther),
            (&[RemovedBesideOther, NotThere], RemovedBesideOther),
            (&[Removed, OtherCopy, Removed], RemovedBesideOther),
            (&[OtherCopy, Removed, OtherCopy], RemovedBesideOther),
        ] {
            let results = places.iter().copied().map(Ok::<_, ()>).collect();
            assert_eq!(Entry::of_all(results), Ok(all), "{places:?}");
        }
        let failed = vec![Ok(Removed), Err("first"), Ok(OtherCopy), Err("second")];
        assert_eq!(Entry::of_all(failed), Err("first"));
    }

    #[test]
    fn a_failed_removal_from_one_scope_does_not_stop_the_other() {
        let cli = Path::new(CLI);
        let replies = vec![assumed_claude_get(CLI), ran(1, "", "boom"), ok()];
        let (system, claude) = scoped_claude(Some(CLI), Some(CLI), replies);
        let done = disconnect(Os::Mac, &system, &claude, cli);
        assert!(matches!(done, Err(Error::Run(_))), "{done:?}");
        assert_eq!(removed_scopes(&system), ["local", "user"]);
    }

    #[test]
    fn a_variable_in_claude_codes_file_is_read_as_claude_code_shows_it() {
        let cli = Path::new(CLI);
        for (shown, entry) in [(OTHER_COPY, Entry::OtherCopy), (CLI, Entry::Removed)] {
            let replies = vec![assumed_claude_get(shown), ok()];
            let (system, claude) = scoped_claude(None, Some("${APPS}/toolcrab"), replies);
            let done = disconnect_owned(Os::Mac, &system, &claude, cli, Owner::This(cli));
            assert_eq!(done, Ok(entry), "{shown}");
        }
    }

    #[test]
    fn claude_codes_local_scope_is_found_under_both_windows_spellings_of_the_home_folder() {
        let home = home(&windows_home(), Os::Windows).unwrap();
        let home = home.to_string_lossy();
        for folder in [home.to_string(), home.replace('\\', "/")] {
            let entry = serde_json::json!({"toolcrab": {"command": CLI, "args": ["mcp"]}});
            let mut projects = serde_json::Map::new();
            projects.insert(folder.clone(), serde_json::json!({"mcpServers": entry}));
            let file = serde_json::json!({"projects": projects}).to_string();
            let path = AgentId::ClaudeCode
                .agent()
                .config_file(Os::Windows, &windows_home())
                .unwrap();
            let system = windows_home().file(&path, &file);
            assert_eq!(
                claude_file_entries(Os::Windows, &system),
                Ok(vec![(Scope::Local, Some(CLI.to_string()))]),
                "{folder}"
            );
            let cli = Path::new(CLI);
            let absent = detection(AgentId::ClaudeCode, None);
            assert_eq!(
                disconnect_owned(Os::Windows, &system, &absent, cli, Owner::This(cli)),
                Ok(Entry::Removed),
                "{folder}"
            );
            assert_eq!(claude_file_entries(Os::Windows, &system), Ok(Vec::new()));
        }
    }

    #[test]
    fn without_its_cli_our_entries_leave_both_scopes_of_claude_code() {
        let cli = Path::new(CLI);
        let (ours, other, gone) = (Some(CLI), Some(OTHER_COPY), Some(GONE_COPY));
        let removed = Ok(Entry::Removed);
        let both = Ok(Entry::RemovedBesideOther);
        let kept = Ok(Entry::OtherCopy);
        for (local, user, entry, left, button_left) in [
            (ours, None, &removed, [None, None], [None, None]),
            (None, ours, &removed, [None, None], [None, None]),
            (ours, ours, &removed, [None, None], [None, None]),
            (ours, other, &both, [None, other], [None, other]),
            (other, ours, &both, [other, None], [other, None]),
            (gone, other, &both, [None, other], [None, other]),
            (other, None, &kept, [other, None], [None, None]),
            (None, other, &kept, [None, other], [None, None]),
            (other, other, &kept, [other, other], [None, None]),
            (
                None,
                None,
                &Err(Error::NotInstalled),
                [None, None],
                [None, None],
            ),
        ] {
            let absent = detection(AgentId::ClaudeCode, None);
            let held = |[local, user]: [Option<&str>; 2]| {
                [(Scope::Local, local), (Scope::User, user)]
                    .into_iter()
                    .filter_map(|(scope, program)| Some((scope, Some(program?.to_string()))))
                    .collect::<Vec<_>>()
            };
            let (system, _) = scoped_claude(local, user, Vec::new());
            let done = disconnect_owned(Os::Mac, &system, &absent, cli, Owner::This(cli));
            assert_eq!(&done, entry, "{local:?} {user:?}");
            assert_eq!(
                claude_file_entries(Os::Mac, &system),
                Ok(held(left)),
                "{local:?} {user:?}"
            );

            let (system, _) = scoped_claude(local, user, Vec::new());
            assert_eq!(
                disconnect(Os::Mac, &system, &absent, cli),
                entry.clone().map(drop)
            );
            assert_eq!(
                claude_file_entries(Os::Mac, &system),
                Ok(held(button_left)),
                "button: {local:?} {user:?}"
            );
            assert!(system.runs.borrow().is_empty());
        }
    }

    #[test]
    fn the_local_scope_is_edited_out_of_claude_codes_file_with_every_other_byte_kept() {
        let cli = Path::new(CLI);
        let path = "/home/me/.claude.json";
        let entry = format!(r#", "toolcrab": {{"command": "{CLI}", "args": ["mcp"]}}"#);
        let text = |entry: &str| {
            format!(
                "{{\r\n  // mine\r\n  \"projects\": {{\r\n    \"/home/me\": {{\"mcpServers\": {{\"a\": {{\"command\": \"x\"}}{entry}}}, \"n\" : 1}}, /* home */\r\n    \"/work\": {{\"mcpServers\": {{}}}},\r\n  }},\r\n  \"mcpServers\": {{\"toolcrab\": {{\"command\": \"{OTHER_COPY}\"}}}} // theirs\r\n}}"
            )
        };
        let system = machine(Vec::new())
            .program(OTHER_COPY)
            .file(path, &text(&entry));
        let absent = detection(AgentId::ClaudeCode, None);
        assert_eq!(
            disconnect_owned(Os::Mac, &system, &absent, cli, Owner::This(cli)),
            Ok(Entry::RemovedBesideOther)
        );
        assert_eq!(system.text(Path::new(path)), Some(text("")));
        assert_eq!(
            system.text(&config_file::backup_path(Path::new(path))),
            Some(text(&entry))
        );
    }

    #[test]
    fn a_lone_surrogate_in_claude_codes_file_stops_nothing_and_stays_as_written() {
        let cli = Path::new(CLI);
        let path = Path::new("/home/me/.claude.json");
        for cut in [
            r"hi \ud83d",
            r"\ude00 hi",
            r"\ud83d\u0041",
            r"\ud83d\ud83d\ude00",
        ] {
            let entry = |program: &str| {
                format!(r#", "toolcrab": {{"command": "{program}", "args": ["mcp"]}}"#)
            };
            let text = |entry: &str| {
                format!(
                    "{{\n  \"tip\": \"{cut}\",\n  \"mcpServers\": {{\"a\": {{\"command\": \"{cut}\"}}{entry}}},\n  \"projects\": {{\"/work\": {{\"history\": [\"{cut}\"]}}}}\n}}\n"
                )
            };
            let (ours, stale) = (text(&entry(CLI)), text(&entry(GONE_COPY)));
            let absent = detection(AgentId::ClaudeCode, None);
            let present = detection(AgentId::ClaudeCode, Some(CLAUDE));
            let edited = machine(Vec::new()).file(path, &ours);
            let removing = machine(vec![Ok(assumed_claude_get(CLI)), Ok(ok())]).file(path, &ours);
            let updating = machine(vec![
                Ok(assumed_claude_get(GONE_COPY)),
                Ok(ok()),
                Ok(ok()),
                Ok(assumed_claude_get(CLI)),
            ])
            .file(path, &stale);
            assert_eq!(
                [
                    disconnect(Os::Mac, &edited, &absent, cli),
                    disconnect(Os::Mac, &removing, &present, cli),
                    connect(Os::Mac, &updating, &present, cli),
                ],
                [Ok(()), Ok(()), Ok(())],
                "{cut}"
            );
            assert_eq!(edited.text(path), Some(text("")), "{cut}");
            assert_eq!(
                edited.text(&config_file::backup_path(path)),
                Some(ours.clone()),
                "{cut}"
            );
            for (system, before) in [(&removing, &ours), (&updating, &stale)] {
                assert_eq!(removed_scopes(system), ["user"], "{cut}");
                assert_eq!(system.text(path).as_ref(), Some(before), "{cut}");
            }

            let system = machine(vec![Ok(assumed_claude_get(CLI))]).file(path, &ours);
            assert_eq!(
                status(Os::Mac, &system, &present, cli),
                Ok(Status::Connected),
                "{cut}"
            );
            assert_eq!(claude_may_differ(Os::Mac, &system), Ok(false), "{cut}");
        }
    }

    #[test]
    fn a_lone_surrogate_in_opencodes_file_does_not_hide_the_status() {
        let cli = Path::new(CLI);
        let path = opencode_file();
        let text = opencode_entry(CLI).replacen('{', r#"{"tip": "hi \ud83d", "#, 1);
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let mut system = machine(Vec::new()).file(&path, &text);
        system.version = version("opencode v2.4.0\n");
        assert_eq!(
            status(Os::Mac, &system, &opencode, cli),
            Ok(Status::Connected)
        );
        assert_eq!(disconnect(Os::Mac, &system, &opencode, cli), Ok(()));
        let left = system.text(&path).unwrap();
        assert!(left.contains(r#""tip": "hi \ud83d""#), "{left}");
        assert!(!left.contains("toolcrab"), "{left}");
    }

    #[test]
    fn claude_codes_file_that_cannot_be_edited_is_named_and_left_alone() {
        let cli = Path::new(CLI);
        let path = under("/home/me", &[".claude.json"]);
        let named = path.display().to_string();
        let absent = detection(AgentId::ClaudeCode, None);
        let fails = |system: &FakeSystem| {
            let before = system.text(&path);
            let done = disconnect_owned(Os::Mac, system, &absent, cli, Owner::This(cli));
            assert_eq!(
                disconnect(Os::Mac, system, &absent, cli),
                done.clone().map(drop)
            );
            assert_eq!(system.text(&path), before);
            let Err(Error::Removal(error)) = done else {
                panic!("{done:?}");
            };
            assert!(error.to_string().contains(&named), "{error}");
            error
        };
        let (mut system, _) = scoped_claude(Some(CLI), None, Vec::new());
        system.unreadable.insert(path.clone());
        assert!(matches!(fails(&system), FileError::Unreadable { .. }));
        let (mut system, _) = scoped_claude(Some(CLI), None, Vec::new());
        system.read_only.insert(path.clone());
        assert!(matches!(fails(&system), FileError::Unwritable { .. }));
        for text in ["{ \"projects\": ", r#"{"projects": []}"#] {
            let system = machine(Vec::new()).file(&path, text);
            assert!(matches!(
                fails(&system),
                FileError::Syntax { .. } | FileError::NotObject { .. }
            ));
        }
    }

    #[test]
    fn a_backup_stays_while_the_local_scope_holds_an_entry() {
        use super::super::backups::{self, Outcome};
        let cli = Path::new(CLI);
        let backup = config_file::backup_path(Path::new("/home/me/.claude.json"));
        let absent = detection(AgentId::ClaudeCode, None);
        for (local, outcome) in [
            (Some(OTHER_COPY), Outcome::OtherCopy),
            (None, Outcome::Removed),
        ] {
            let (system, _) = scoped_claude(local, Some(CLI), Vec::new());
            let owner = Owner::This(cli);
            disconnect_owned(Os::Mac, &system, &absent, cli, owner).unwrap();
            let done = backups::clear(Os::Mac, &system, Path::new("/data/line.json"), owner);
            let found = done.iter().find(|one| one.path == backup).unwrap();
            assert_eq!(found.outcome, outcome, "{local:?}");
        }
    }

    #[test]
    fn opencodes_update_keeps_another_copys_entry_in_the_place_it_does_not_take() {
        let cli = Path::new(CLI);
        let path = opencode_file();
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let entry =
            |program: &str| format!(r#"{{"type": "local", "command": ["{program}", "mcp"]}}"#);
        let text = |servers: &str, flat: &str| {
            format!(
                "{{\n  // mine\n  \"mcp\": {{\n    \"servers\": {{\"toolcrab\": {}}}, /* 2.x */\n    \"toolcrab\": {}, // 1.x\n  }},\n}}\n",
                entry(servers),
                entry(flat)
            )
        };
        let left = |system: &FakeSystem| {
            let text = system.text(&path).unwrap();
            for comment in ["// mine", "/* 2.x */", "// 1.x"] {
                assert!(text.contains(comment), "{text}");
            }
            let root = config_file::parse(AgentId::OpenCode, &path, &text)
                .unwrap()
                .unwrap();
            [&["mcp", "servers", "toolcrab"][..], &["mcp", "toolcrab"]].map(|keys| {
                let keys: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
                config_file::program_at(AgentId::OpenCode, &path, &root, &keys)
                    .unwrap()
                    .flatten()
            })
        };
        let (v1, v2) = ("1.19.6\n", "opencode v2.6.7\n");
        let other = Some(OTHER_COPY);
        for (output, servers, flat, kept) in [
            (v2, GONE_COPY, OTHER_COPY, [None, other]),
            (v1, OTHER_COPY, GONE_COPY, [other, None]),
            (v2, OTHER_COPY, GONE_COPY, [None, None]),
            (v1, GONE_COPY, OTHER_COPY, [None, None]),
            (v2, GONE_COPY, GONE_COPY, [None, None]),
            (v1, GONE_COPY, GONE_COPY, [None, None]),
            (v2, OTHER_COPY, OTHER_COPY, [None, other]),
            (v1, OTHER_COPY, OTHER_COPY, [other, None]),
        ] {
            let before = text(servers, flat);
            let mut system = machine(vec![Ok(ok())])
                .program(OTHER_COPY)
                .file(&path, &before);
            system.version = version(output);
            let done = connect(Os::Mac, &system, &opencode, cli);
            assert!(matches!(done, Err(Error::NotConfirmed { .. })), "{done:?}");
            assert_eq!(system.runs.borrow().len(), 1);
            assert_eq!(
                left(&system),
                kept.map(|program| program.map(str::to_string)),
                "{output} {servers} {flat}"
            );
            assert_eq!(system.text(&config_file::backup_path(&path)), Some(before));
        }
        for (output, servers, flat, written) in [
            (v2, GONE_COPY, OTHER_COPY, text(CLI, OTHER_COPY)),
            (v1, OTHER_COPY, GONE_COPY, text(OTHER_COPY, CLI)),
        ] {
            let mut system = machine(vec![Ok(ok())])
                .program(OTHER_COPY)
                .file(&path, &text(servers, flat));
            system.version = version(output);
            system.run_writes = Some((path.clone(), written));
            assert_eq!(connect(Os::Mac, &system, &opencode, cli), Ok(()));
        }
        let mut unreadable = machine(Vec::new()).file(&path, &text(GONE_COPY, OTHER_COPY));
        unreadable.unreadable.insert(path.clone());
        assert!(matches!(
            connect(Os::Mac, &unreadable, &opencode, cli),
            Err(Error::File(FileError::Unreadable { .. }))
        ));
        assert!(unreadable.runs.borrow().is_empty());
    }

    #[test]
    fn connect_replaces_claude_codes_entry_in_its_own_scope() {
        let cli = Path::new(CLI);
        for (local, user, op) in [
            (Some(GONE_COPY), Some(OTHER_COPY), Scope::Local),
            (Some(OTHER_COPY), Some(CLI), Scope::Local),
            (None, Some(GONE_COPY), Scope::User),
        ] {
            let shown = assumed_claude_get(local.or(user).unwrap());
            let replies = vec![shown, ok(), ok(), assumed_claude_get(CLI)];
            let (system, claude) = scoped_claude(local, user, replies);
            assert_eq!(connect(Os::Mac, &system, &claude, cli), Ok(()));
            let line = |op| args(AgentId::ClaudeCode, op, cli).unwrap();
            assert_eq!(
                run_args(&system)[1..3],
                [line(op.remove()), line(op.add())],
                "{local:?} {user:?}"
            );
        }
        let (system, claude) = scoped_claude(None, Some(CLI), vec![assumed_claude_get(OTHER_COPY)]);
        assert_eq!(
            connect(Os::Mac, &system, &claude, cli),
            Err(Error::NotConfirmed {
                status: Status::Stale,
                said: said(AgentId::ClaudeCode, ""),
            }),
            "a project's file wins"
        );
        assert_eq!(system.runs.borrow().len(), 1, "nothing is changed");
    }

    /// The row that `check` of the old Claude Code entry `shown` gives, and how Update then ends with
    /// the command lines it gave the CLI to change the entry.
    fn previewed_and_run(
        system: &FakeSystem,
        claude: &Detection,
        shown: &str,
    ) -> (
        crate::settings_window::agent_rows::Row,
        Result<(), Error>,
        Vec<String>,
    ) {
        use crate::settings_window::agent_rows::{self, AgentState, command_line};
        let get = || Ok(assumed_claude_get(shown));
        let added = Ok(assumed_claude_get(CLI));
        let replies = [get(), get(), Ok(ok()), Ok(ok()), added];
        *system.replies.borrow_mut() = replies.into();
        let (status, add, scope) = check(Os::Mac, system, claude, Path::new(CLI));
        assert_eq!(status, Ok(Status::Stale), "{shown}");
        let state = AgentState {
            detection: Some(claude.clone()),
            status: Some(status),
            add,
            scope,
            ..AgentState::new(AgentId::ClaudeCode)
        };
        let row = agent_rows::row(&state, Os::Mac, CLI);
        let done = connect(Os::Mac, system, claude, Path::new(CLI));
        let ran = run_args(system)
            .iter()
            .filter(|args| args[1] != "get")
            .map(|args| command_line(Os::Mac, &OsString::from(CLAUDE), args))
            .collect();
        (row, done, ran)
    }

    #[test]
    fn the_preview_of_claude_codes_update_shows_the_scope_it_runs_in() {
        for (local, user, shown, scope) in [
            (None, Some(GONE_COPY), GONE_COPY, "user"),
            (Some(GONE_COPY), None, GONE_COPY, "local"),
            (Some(GONE_COPY), Some(OTHER_COPY), GONE_COPY, "local"),
            (Some(OTHER_COPY), Some(CLI), OTHER_COPY, "local"),
            (None, None, GONE_COPY, "user"),
        ] {
            let (system, claude) = scoped_claude(local, user, Vec::new());
            let (row, done, ran) = previewed_and_run(&system, &claude, shown);
            assert_eq!(done, Ok(()));
            assert_eq!(ran.len(), 2, "{ran:?}");
            let named = format!(" --scope {scope}");
            assert!(ran.iter().all(|line| line.contains(&named)), "{ran:?}");
            let text = row.preview.and_then(|preview| preview.text);
            assert_eq!(text, Some(ran.join("\n")), "{local:?} {user:?}");
        }
    }

    #[test]
    fn an_update_of_claude_code_that_would_refuse_previews_no_command() {
        let path = "/home/me/.claude.json";
        let project = || scoped_claude(None, Some(CLI), Vec::new()).0;
        let mut unreadable = scoped_claude(Some(GONE_COPY), None, Vec::new()).0;
        unreadable.unreadable.insert(path.into());
        let broken = project().file(path, "{\"mcpServers\": {,}}");
        let claude = detection(AgentId::ClaudeCode, Some(CLAUDE));
        for (system, in_a_file) in [(project(), false), (unreadable, true), (broken, true)] {
            let (row, done, ran) = previewed_and_run(&system, &claude, GONE_COPY);
            match done {
                Err(Error::File(_)) => assert!(in_a_file),
                Err(Error::NotConfirmed { .. }) => assert!(!in_a_file),
                done => panic!("{done:?}"),
            }
            assert_eq!(ran, [""; 0]);
            assert_eq!(row.preview, None);
            assert_eq!(row.status, "Needs update: registered with another command");
            let update = crate::settings_window::agent_rows::Action::Update;
            assert_eq!(row.button, Some((update, true)));
            assert_eq!((row.disconnect, row.note), (Some(true), None));
        }
    }

    #[test]
    fn a_check_reads_claude_codes_file_only_for_its_entry_that_needs_an_update() {
        let path = under("/home/me", &[".claude.json"]);
        let named = path.display().to_string();
        capture_logs();
        for (id, program, answer, expected, reads) in [
            (
                AgentId::ClaudeCode,
                CLAUDE,
                assumed_claude_get(GONE_COPY),
                Status::Stale,
                1,
            ),
            (
                AgentId::ClaudeCode,
                CLAUDE,
                assumed_claude_get_args(CLI, "mcp --agent claude_code"),
                Status::Connected,
                0,
            ),
            (
                AgentId::ClaudeCode,
                CLAUDE,
                assumed_claude_missing(),
                Status::NotConnected,
                0,
            ),
            (
                AgentId::Codex,
                "/bin/codex",
                codex_get(GONE_COPY, "[]", ""),
                Status::Stale,
                0,
            ),
            (
                AgentId::Hermes,
                "/bin/hermes",
                hermes_get(GONE_COPY, true),
                Status::Stale,
                0,
            ),
        ] {
            let mut system = machine(vec![Ok(answer)]);
            system.unreadable.insert(path.clone());
            let found = detection(id, Some(program));
            let before = logged_here().len();
            let (status, _, scope) = check(Os::Mac, &system, &found, Path::new(CLI));
            assert_eq!((status, scope), (Ok(expected.clone()), None), "{id:?}");
            let failed_reads = logged_here().split_off(before);
            assert_eq!(failed_reads.len(), reads, "{id:?} {expected:?}");
            assert!(
                failed_reads.iter().all(|line| line.contains(&named)),
                "{failed_reads:?}"
            );
        }
    }

    #[test]
    fn disconnect_takes_only_our_entry_of_opencodes_two_files() {
        let cli = Path::new(CLI);
        let json = opencode_file();
        let jsonc = json.with_extension("jsonc");
        let opencode = detection(AgentId::OpenCode, None);
        for (ours, others) in [(&json, &jsonc), (&jsonc, &json)] {
            let other = opencode_entry(OTHER_COPY);
            let system = machine(Vec::new())
                .program(OTHER_COPY)
                .file(ours, &opencode_entry(CLI))
                .file(others, &other);
            assert_eq!(disconnect(Os::Mac, &system, &opencode, cli), Ok(()));
            assert!(!system.text(ours).unwrap().contains("toolcrab"));
            assert_eq!(system.text(others), Some(other));
            assert_eq!(disconnect(Os::Mac, &system, &opencode, cli), Ok(()));
            assert!(
                !system.text(others).unwrap().contains("toolcrab"),
                "alone, the user's Disconnect takes it"
            );
        }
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
            Err(Error::Removal(syntax))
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
        assert_eq!(run_args(&system), [opencode_add_line(true)]);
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
    fn connect_turns_an_opencode_entry_on_in_its_file_and_runs_nothing() {
        let path = opencode_file();
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        let with = |text: String, switch: &str| {
            text.replace(
                "\"mcp\"]",
                &format!("\"mcp\"], {switch}, \"environment\": {{\"A\": \"b\"}}"),
            )
        };
        for (entry, off, on) in [
            (
                opencode_entry(CLI),
                r#""disabled": true"#,
                r#""disabled": false"#,
            ),
            (
                opencode_v1_entry(CLI),
                r#""enabled": false"#,
                r#""enabled": true"#,
            ),
        ] {
            let before = with(entry.clone(), off);
            let system = machine(Vec::new()).file(&path, &before);
            assert_eq!(
                status(Os::Mac, &system, &opencode, cli),
                Ok(Status::Disabled)
            );
            assert_eq!(connect(Os::Mac, &system, &opencode, cli), Ok(()));
            assert_eq!(system.text(&path), Some(with(entry, on)));
            assert_eq!(system.text(&config_file::backup_path(&path)), Some(before));
            assert_eq!(
                status(Os::Mac, &system, &opencode, cli),
                Ok(Status::Connected)
            );
            assert!(system.runs.borrow().is_empty());
        }
    }

    fn version(output: &str) -> Option<Result<Ran, String>> {
        Some(Ok(ran(0, output, "")))
    }

    /// OpenCode's config with our entry on in the 2.x place and off in the 1.x place.
    fn opencode_on_and_off() -> String {
        format!(
            r#"{{"mcp": {{"servers": {{"toolcrab": {{"type": "local", "command": ["{CLI}", "mcp"]}}}}, "toolcrab": {{"type": "local", "command": ["{CLI}", "mcp"], "enabled": false}}}}}}"#
        )
    }

    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    #[test]
    fn opencode_status_follows_the_installed_version() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        for (output, both, servers) in [
            ("opencode v2.4.0\n", Status::Connected, Status::Connected),
            ("1.19.6\n", Status::Disabled, Status::Connected),
        ] {
            for (text, expected) in [
                (opencode_on_and_off(), both),
                (opencode_entry(CLI), servers),
            ] {
                let mut system = machine(Vec::new()).file(opencode_file(), &text);
                system.version = version(output);
                assert_eq!(
                    status(Os::Mac, &system, &opencode, Path::new(CLI)),
                    Ok(expected),
                    "{output} {text}"
                );
                assert_eq!(
                    *system.version_runs.borrow(),
                    [(
                        PathBuf::from(OPENCODE),
                        os_args(&["--version"]),
                        PathBuf::from("/home/me"),
                        STATUS_TIMEOUT
                    )]
                );
            }
        }
    }

    #[test]
    fn an_opencode_that_refuses_the_file_is_too_old() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let too_old = RunError {
            program: OPENCODE.into(),
            problem: Problem::TooOld { needs: "1.18.24" },
        };
        for text in [opencode_entry(CLI), opencode_on_and_off()] {
            let mut system = machine(Vec::new()).file(opencode_file(), &text);
            system.version = version("1.18.23\n");
            let cli = Path::new(CLI);
            assert_eq!(
                status(Os::Mac, &system, &opencode, cli),
                Ok(Status::Unknown(Reason::Run(too_old.clone())))
            );
            assert_eq!(
                connect(Os::Mac, &system, &opencode, cli),
                Err(Error::Run(too_old.clone()))
            );
            assert_eq!(system.text(&opencode_file()), Some(text));
        }
    }

    #[test]
    fn an_unknown_opencode_version_is_never_taken_for_connected_and_changes_nothing() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        for answer in [
            Err("timed out".to_string()),
            Ok(ran(1, "2.4.0", "broken")),
            Ok(ran(0, "local\n", "")),
        ] {
            for text in [opencode_entry(CLI), opencode_on_and_off()] {
                let mut system = machine(Vec::new()).file(opencode_file(), &text);
                system.version = Some(answer.clone());
                assert!(matches!(
                    status(Os::Mac, &system, &opencode, cli),
                    Ok(Status::Unknown(Reason::Run(_)))
                ));
                assert!(matches!(
                    connect(Os::Mac, &system, &opencode, cli),
                    Err(Error::Run(_))
                ));
                assert_eq!(system.text(&opencode_file()), Some(text));
                assert!(system.runs.borrow().is_empty());
            }
        }
        let system = machine(Vec::new()).file(opencode_file(), &opencode_entry(CLI));
        assert_eq!(
            status(Os::Mac, &system, &detection(AgentId::OpenCode, None), cli),
            Err(Error::NotInstalled)
        );
    }

    fn too_old(needs: &'static str) -> Problem {
        Problem::TooOld { needs }
    }

    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    #[test]
    fn the_opencode_version_tells_the_command_that_adds() {
        let old = || Err(too_old("1.17.0"));
        for (version, expected) in [
            ("0.15.31", old()),
            ("1.16.2", old()),
            ("1.16.99", old()),
            ("1.17.0", Ok(OpencodeAdd::Plain)),
            ("1.17.0-beta.1", Ok(OpencodeAdd::Plain)),
            ("1.18.23", Ok(OpencodeAdd::Plain)),
            ("1.18.24", Ok(OpencodeAdd::Plain)),
            ("1.19.6", Ok(OpencodeAdd::Plain)),
            ("1.99.0", Ok(OpencodeAdd::Plain)),
            ("2.0.0-beta.1", Ok(OpencodeAdd::Global)),
            ("2.0.0", Ok(OpencodeAdd::Global)),
            ("2.6.7", Ok(OpencodeAdd::Global)),
            ("3.0.0", Ok(OpencodeAdd::Global)),
        ] {
            let release = config_file::release(version).ok_or(Problem::NotUnderstood);
            assert_eq!(opencode_add(&release), expected, "{version}");
        }
        for unknown in [
            Problem::NotUnderstood,
            Problem::NotRun(Fault::other("timed out")),
        ] {
            assert_eq!(opencode_add(&Err(unknown.clone())), Err(unknown));
        }
    }

    /// The add arguments that OpenCode's CLI must get, with `--global` or without.
    fn opencode_add_line(global: bool) -> Vec<OsString> {
        let mut words = vec!["mcp", "add"];
        words.extend(global.then_some("--global"));
        words.extend(["toolcrab", "--", CLI, "mcp", "--agent", "opencode"]);
        os_args(&words)
    }

    #[test]
    fn connect_runs_the_command_of_the_opencode_version_and_reads_what_it_writes() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        let flat = opencode_v1_entry(CLI);
        let servers = opencode_entry(CLI);
        for (output, global, written) in [
            ("1.17.0\n", false, &flat),
            ("1.18.23\n", false, &flat),
            ("1.18.24\n", false, &flat),
            ("1.19.6\n", false, &flat),
            ("opencode v2.0.0\n", true, &servers),
            ("opencode v2.6.7\n", true, &servers),
        ] {
            for before in [None, Some(opencode_v1_entry("/Old/toolcrab"))] {
                let mut system = machine(vec![Ok(ok())]);
                if let Some(before) = &before {
                    system = system.file(opencode_file(), before);
                }
                system.version = version(output);
                system.run_writes = Some((opencode_file(), written.clone()));
                let (_, add, _) = check(Os::Mac, &system, &opencode, cli);
                let add = add.and_then(Result::ok);
                let shown = add_args(AgentId::OpenCode, add, Scope::User, cli);
                assert_eq!(system.version_runs.borrow().len(), 1, "one check asks once");
                assert_eq!(
                    connect(Os::Mac, &system, &opencode, cli),
                    Ok(()),
                    "{output}"
                );
                assert_eq!(run_args(&system), [opencode_add_line(global)], "{output}");
                assert_eq!(shown, Some(opencode_add_line(global)), "{output}");
                assert_eq!(
                    system.version_runs.borrow().len(),
                    2,
                    "one connect asks once"
                );
                assert_eq!(
                    status(Os::Mac, &system, &opencode, cli),
                    Ok(Status::Connected)
                );
            }
        }
    }

    #[test]
    fn an_opencode_that_cannot_add_is_told_and_nothing_runs_or_changes() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        let stale = opencode_v1_entry("/Old/toolcrab");
        for (answer, problem) in [
            (Ok(ran(0, "1.16.2\n", "")), too_old("1.17.0")),
            (Ok(ran(0, "local\n", "")), Problem::NotUnderstood),
            (Ok(ran(0, "", "")), Problem::NotUnderstood),
            (
                Err("timed out".into()),
                Problem::NotRun(Fault::other("timed out")),
            ),
            (
                Ok(ran(1, "1.19.6\n", "broken")),
                Problem::Failed {
                    code: Some(1),
                    stderr: "broken".into(),
                },
            ),
        ] {
            let error = Error::Run(RunError {
                program: OPENCODE.into(),
                problem,
            });
            for (text, expected) in [("{}", Status::NotConnected), (&stale, Status::Stale)] {
                let mut system = machine(Vec::new()).file(opencode_file(), text);
                system.version = Some(answer.clone());
                assert_eq!(
                    check(Os::Mac, &system, &opencode, cli),
                    (Ok(expected), Some(Err(error.clone())), None)
                );
                assert_eq!(
                    connect(Os::Mac, &system, &opencode, cli),
                    Err(error.clone())
                );
                assert_eq!(system.text(&opencode_file()).as_deref(), Some(text));
                assert!(system.runs.borrow().is_empty());
            }
        }
    }

    #[test]
    fn an_opencode_1_that_refuses_the_servers_of_others_needs_1_18_24() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        let others = r#"{"mcp": {"servers": {"other": {"type": "local", "command": ["x"]}}}}"#;
        for output in ["1.16.2", "1.17.0", "1.18.23"] {
            let mut system = machine(Vec::new()).file(opencode_file(), others);
            system.version = version(output);
            let error = RunError {
                program: OPENCODE.into(),
                problem: too_old("1.18.24"),
            };
            assert_eq!(
                check(Os::Mac, &system, &opencode, cli),
                (Ok(Status::Unknown(Reason::Run(error.clone()))), None, None)
            );
            assert_eq!(
                connect(Os::Mac, &system, &opencode, cli),
                Err(Error::Run(error))
            );
            assert!(system.runs.borrow().is_empty());
        }
    }

    #[test]
    fn the_opencode_version_is_asked_only_when_it_matters() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let off = opencode_v1_entry(CLI).replace("\"mcp\"]", "\"mcp\"], \"enabled\": false");
        for (text, expected) in [
            (opencode_v1_entry(CLI), Status::Connected),
            (off, Status::Disabled),
        ] {
            let mut system = machine(Vec::new()).file(opencode_file(), &text);
            system.version = Some(Err("timed out".into()));
            assert_eq!(
                check(Os::Mac, &system, &opencode, Path::new(CLI)),
                (Ok(expected), None, None),
                "{text}"
            );
            assert!(system.version_runs.borrow().is_empty(), "{text}");
        }
    }

    #[test]
    fn connect_turns_on_the_entry_opencode_1_takes() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let mut system = machine(Vec::new()).file(opencode_file(), &opencode_on_and_off());
        system.version = version("1.19.6");
        let cli = Path::new(CLI);
        assert_eq!(connect(Os::Mac, &system, &opencode, cli), Ok(()));
        assert_eq!(
            system.text(&opencode_file()),
            Some(opencode_on_and_off().replace("false", "true"))
        );
        assert!(system.runs.borrow().is_empty());
    }

    /// Decision record: `docs/adr/0125-hermes-status-and-confirmation.md`.
    #[test]
    fn claude_code_and_codex_entries_are_ours_by_every_argument() {
        let cli = Path::new(CLI);
        for (id, name, other) in [
            (AgentId::ClaudeCode, "claude_code", "codex"),
            (AgentId::Codex, "codex", "claude_code"),
        ] {
            let read = |program: &str, args: &str| {
                let ran = if id == AgentId::Codex {
                    let args: Vec<&str> = args.split_whitespace().collect();
                    let args = serde_json::to_string(&args).unwrap();
                    codex_get(program, &args, r#""enabled": true,"#)
                } else {
                    assumed_claude_get_args(program, args)
                };
                parse_status(id, cli, &ran)
            };
            for ours in [
                format!("mcp --agent {name}"),
                "mcp".into(),
                "mcp --full".into(),
                format!("mcp --agent {name} --full"),
                format!("mcp --full --agent {name}"),
            ] {
                assert_eq!(read(CLI, &ours), Some(Status::Connected), "{ours}");
                assert_eq!(read("/opt/other", &ours), Some(Status::Stale), "{ours}");
            }
            for foreign in [
                String::new(),
                format!("mcp --agent {other}"),
                "mcp --agent".into(),
                "mcp --other".into(),
                "mcp serve".into(),
                "mcp --full --full".into(),
                format!("mcp --agent {name} extra"),
                "--full mcp".into(),
            ] {
                assert_eq!(read(CLI, &foreign), Some(Status::Stale), "{id:?} {foreign}");
            }
        }
        let number = codex_get(CLI, r#"["mcp", 1]"#, r#""enabled": true,"#);
        assert_eq!(
            parse_status(AgentId::Codex, cli, &number),
            Some(Status::Stale)
        );
    }

    #[test]
    fn only_a_turned_off_opencode_entry_is_turned_on_in_place() {
        let unknown = Status::Unknown(Reason::File(FileError::NoPath));
        for id in [
            AgentId::ClaudeCode,
            AgentId::Codex,
            AgentId::OpenCode,
            AgentId::Hermes,
        ] {
            let turned_off = match id {
                AgentId::OpenCode => Plan::TurnOn,
                _ => Plan::Replace,
            };
            for (status, expected) in [
                (&Status::NotConnected, Some(Plan::Add)),
                (&Status::Connected, None),
                (&Status::Stale, Some(Plan::Replace)),
                (&Status::Disabled, Some(turned_off)),
                (&unknown, None),
            ] {
                assert_eq!(plan(id, status), expected, "{id:?} {status:?}");
            }
        }
    }

    #[test]
    fn a_read_only_opencode_file_stays_turned_off() {
        let path = opencode_file();
        let off = opencode_entry(CLI).replace("\"mcp\"]", "\"mcp\"], \"disabled\": true");
        let mut system = machine(Vec::new()).file(&path, &off);
        system.read_only.insert(path.clone());
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        assert!(matches!(
            connect(Os::Mac, &system, &opencode, Path::new(CLI)),
            Err(Error::File(FileError::Unwritable { .. }))
        ));
        assert_eq!(system.text(&path), Some(off));
        assert!(system.runs.borrow().is_empty());
    }

    #[test]
    fn disconnect_removes_a_turned_off_opencode_entry() {
        let path = opencode_file();
        let off = opencode_entry(CLI).replace("\"mcp\"]", "\"mcp\"], \"disabled\": true");
        let system = machine(Vec::new()).file(&path, &off);
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let cli = Path::new(CLI);
        assert_eq!(disconnect(Os::Mac, &system, &opencode, cli), Ok(()));
        assert_eq!(
            status(Os::Mac, &system, &opencode, cli),
            Ok(Status::NotConnected)
        );
    }

    #[test]
    fn opencode_add_that_does_not_show_up_is_not_confirmed() {
        let system = machine(vec![Ok(ok())]);
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        assert_eq!(
            connect(Os::Mac, &system, &opencode, Path::new(CLI)),
            Err(Error::NotConfirmed {
                status: Status::NotConnected,
                said: said(AgentId::OpenCode, ""),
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
        let no_home = RunError {
            program: "/usr/local/bin/codex".into(),
            problem: Problem::NoHome,
        };
        assert_eq!(
            no_home.to_string(),
            "`/usr/local/bin/codex`: the home folder is unknown"
        );
        assert_eq!(
            status(Os::Linux, &homeless, &codex, Path::new(CLI)),
            Ok(Status::Unknown(Reason::Run(no_home)))
        );
    }

    /// A computer whose home is `home` and that starts the programs the test made there.
    #[cfg(unix)]
    fn starting(home: &TempDir) -> FakeSystem {
        let mut system = FakeSystem::default().env("HOME", home.path().to_str().unwrap());
        system.starts_programs = true;
        system
    }

    /// The program `name` in `home`, made of `script`. `cp` writes it, so this process never holds
    /// it open for writing and no start finds it busy.
    #[cfg(unix)]
    fn program(home: &TempDir, name: &str, script: &str) -> PathBuf {
        let (draft, program) = (home.join("draft"), home.join(name));
        std::fs::write(&draft, script).unwrap();
        let copied = std::process::Command::new("/bin/cp")
            .args([&draft, &program])
            .status();
        assert!(copied.unwrap().success());
        set_mode(&program, 0o755);
        program
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_did_not_start_or_end_names_its_cause() {
        let home = TempDir::new("agent-run-causes");
        let system = starting(&home);
        let locked = program(&home, "locked", "#!/bin/sh\n");
        set_mode(&locked, 0o644);
        let quick = program(&home, "quick", "#!/bin/sh\n");
        let slow = program(&home, "slow", "#!/bin/sh\nexec sleep 30\n");
        let orphan = program(&home, "orphan", "#!/nonexistent/interpreter\n");
        let long = Duration::from_secs(20);
        for (program, arg, timeout, cause, detail) in [
            (home.join("gone"), "", long, Cause::FileGone, "os error 2"),
            (orphan, "", long, Cause::FileGone, "os error 2"),
            (locked, "", long, Cause::NoPermission, "os error 13"),
            (quick, "a\0b", long, Cause::Other, "cannot start"),
            (
                slow,
                "",
                Duration::from_millis(200),
                Cause::TimedOut,
                "`slow` did not end within 200ms",
            ),
        ] {
            let step = Step {
                program: &program,
                args: os_args(&[arg]),
                input: b"",
                timeout,
            };
            let error = run(Os::CURRENT, &system, &step).unwrap_err();
            assert_eq!(error.program, program);
            let text = error.to_string();
            let Problem::NotRun(fault) = error.problem else {
                panic!("{text}");
            };
            assert_eq!(fault.cause, cause, "{text}");
            assert!(fault.reason.contains(detail), "{text}");
            assert!(text.ends_with(&fault.reason), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_ends_with_an_error_keeps_the_words_of_the_program() {
        let home = TempDir::new("agent-run-words");
        let system = starting(&home);
        for (script, code, said) in [
            (
                "echo secret; echo ' bad config' >&2; exit 3",
                Some(3),
                "bad config",
            ),
            ("exit 4", Some(4), ""),
            ("echo dying >&2; kill -9 $$", None, "dying"),
        ] {
            let codex = program(&home, "codex", &format!("#!/bin/sh\n{script}\n"));
            let found = detection(AgentId::Codex, codex.to_str());
            assert_eq!(
                status(Os::CURRENT, &system, &found, Path::new(CLI)),
                Ok(Status::Unknown(Reason::Run(RunError {
                    program: codex,
                    problem: Problem::Failed {
                        code,
                        stderr: said.into(),
                    },
                })))
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_screen_logs_a_run_that_did_not_start_once_and_a_terminal_command_does_not() {
        let home = TempDir::new("agent-run-logged");
        let system = starting(&home);
        let cli = Path::new(CLI);
        capture_logs();
        let logged_by = |act: &dyn Fn()| {
            let before = logged_here().len();
            act();
            logged_here().split_off(before)
        };
        let saved = || Ok(home.join("saved.json"));
        let screens = |system: &FakeSystem, found: &Detection| {
            [
                logged_by(&|| drop(check(Os::CURRENT, system, found, cli))),
                logged_by(&|| {
                    connect(Os::CURRENT, system, found, cli).unwrap_err();
                }),
                logged_by(&|| {
                    disconnect_with_bridge(Os::CURRENT, system, found, cli, saved()).unwrap_err();
                }),
            ]
        };

        let gone = home.join("gone");
        let missing = detection(AgentId::Codex, gone.to_str());
        for lines in screens(&system, &missing) {
            let [line] = lines.as_slice() else {
                panic!("{lines:?}");
            };
            let start = format!("`{}`: cannot start `gone`: ", gone.display());
            assert!(line.starts_with(&start), "{line}");
            assert!(line.contains("os error 2"), "{line}");
        }
        let terminal = logged_by(&|| {
            let results = disconnect_all(
                Os::CURRENT,
                &system,
                std::slice::from_ref(&missing),
                cli,
                &home.join("saved.json"),
            );
            let Err(Error::Run(error)) = &results[0].1 else {
                panic!("{results:?}");
            };
            assert!(error.to_string().contains("os error 2"), "{error}");
        });
        assert_eq!(terminal, [""; 0]);

        let failing = program(&home, "codex", "#!/bin/sh\necho a secret >&2; exit 3\n");
        let failing = detection(AgentId::Codex, failing.to_str());
        assert_eq!(screens(&system, &failing).concat(), [""; 0]);
        let homeless = FakeSystem {
            starts_programs: true,
            ..FakeSystem::default()
        };
        assert_eq!(screens(&homeless, &missing).concat(), [""; 0]);
    }

    #[test]
    fn an_opencode_version_that_was_not_told_is_logged_once() {
        let opencode = detection(AgentId::OpenCode, Some(OPENCODE));
        let mut system = machine(Vec::new()).file(opencode_file(), "{}");
        system.version = Some(Err("raw detail".into()));
        capture_logs();
        let before = logged_here().len();
        let (status, add, _) = check(Os::Mac, &system, &opencode, Path::new(CLI));
        assert_eq!(status, Ok(Status::NotConnected));
        assert!(matches!(add, Some(Err(Error::Run(_)))), "{add:?}");
        let expected = format!("`{OPENCODE}`: raw detail");
        assert_eq!(logged_here().split_off(before), [expected]);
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
