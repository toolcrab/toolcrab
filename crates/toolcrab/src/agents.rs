//! The AI agents Toolcrab can register its MCP server in: who each one is, how it takes a server
//! ([`Route`]: its own CLI, a merge into its config file, or the CLI to add and the file to remove)
//! and where its config file lives. [`detect`] finds which of them are installed; [`connect`]
//! registers, checks and removes the server by that route ([`config_file`] edits JSON through the
//! byte-keeping [`jsonc`]). Every OS access (environment, files, the login shell, program runs)
//! goes through [`System`], so the rules are tested with a fake for macOS, Linux and Windows on any
//! machine.

pub mod backups;
pub mod config_file;
pub mod connect;
pub mod detect;
mod jsonc;
pub mod once;
pub mod permission;
pub mod status_bridge;

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use toolcrab_core::fault::Fault;
use toolcrab_platform::{Pid, ProcessSample};

/// One supported agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentId {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    OpenCode,
    Hermes,
}

impl AgentId {
    /// The stable id (`claude_code`, …), also the `toolcrab mcp --agent` label Connect registers.
    pub fn as_str(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "claude_code",
            AgentId::ClaudeDesktop => "claude_desktop",
            AgentId::Codex => "codex",
            AgentId::OpenCode => "opencode",
            AgentId::Hermes => "hermes",
        }
    }

    /// The agent whose stable id is `label`; `None` for any other text.
    pub fn from_label(label: &str) -> Option<AgentId> {
        AGENTS
            .iter()
            .map(|agent| agent.id)
            .find(|id| id.as_str() == label)
    }

    /// This agent's entry in [`AGENTS`].
    pub fn agent(self) -> &'static Agent {
        AGENTS
            .iter()
            .find(|agent| agent.id == self)
            .expect("every id is in AGENTS")
    }
}

/// How an agent takes Toolcrab's server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The agent's own CLI adds and removes it.
    Cli,
    /// Toolcrab merges an entry into the agent's config file and removes it there.
    ConfigMerge,
    /// The CLI adds it; it has no remove command, so the entry is deleted from the config file.
    CliAddFileRemove,
}

/// What Toolcrab knows of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    pub id: AgentId,
    /// English display name.
    pub name: &'static str,
    /// The CLI program's name without extension; `None` for an app without one.
    pub program: Option<&'static str>,
    pub route: Route,
    /// The environment variable that moves the config folder, as the agent reads it.
    pub config_env: Option<&'static str>,
}

/// Every supported agent, in the order the UI lists them.
pub static AGENTS: [Agent; 5] = [
    Agent {
        id: AgentId::ClaudeCode,
        name: "Claude Code",
        program: Some("claude"),
        route: Route::Cli,
        config_env: Some("CLAUDE_CONFIG_DIR"),
    },
    Agent {
        id: AgentId::ClaudeDesktop,
        name: "Claude Desktop",
        program: None,
        route: Route::ConfigMerge,
        config_env: None,
    },
    Agent {
        id: AgentId::Codex,
        name: "Codex",
        program: Some("codex"),
        route: Route::Cli,
        config_env: Some("CODEX_HOME"),
    },
    Agent {
        id: AgentId::OpenCode,
        name: "OpenCode",
        program: Some("opencode"),
        route: Route::CliAddFileRemove,
        config_env: Some("XDG_CONFIG_HOME"),
    },
    Agent {
        id: AgentId::Hermes,
        name: "Hermes Agent",
        program: Some("hermes"),
        route: Route::Cli,
        config_env: Some("HERMES_HOME"),
    },
];

/// The OS family whose rules apply; a parameter so every family is tested on any machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    /// The OS this build runs on (other Unix systems follow Linux).
    pub const CURRENT: Os = if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Linux
    };
}

/// The OS as agents see it: the environment, the files, the login shell and program runs.
pub trait System {
    /// An environment variable; `None` when unset or not Unicode.
    fn env(&self, name: &str) -> Option<String>;
    /// Whether `path` is a file this user may run (on Windows: any file).
    fn is_program(&self, path: &Path) -> bool;
    /// Whether a file or folder is at `path`.
    fn exists(&self, path: &Path) -> bool;
    /// The folders right in `dir`, sorted; empty when it cannot be listed.
    fn folders(&self, dir: &Path) -> Vec<PathBuf>;
    /// When the file at `path` last changed; `None` when unknown.
    fn modified(&self, path: &Path) -> Option<SystemTime>;
    /// What `shell -lic script` prints on stdout, also when it exits with an error; `None` when it
    /// cannot start or does not end within [`detect::SHELL_TIMEOUT`].
    fn login_shell(&self, shell: &Path, script: &str) -> Option<String>;
    /// An agent's [`Agent::config_env`] variable as the user's login shell exports it, for one this
    /// process lacks (an app started from the Dock or a login item). Blocking: the first call of a
    /// run may wait up to [`detect::SHELL_TIMEOUT`] for the shell. `None` when it is unset there,
    /// is no `config_env` name or the shell fails.
    fn shell_env(&self, name: &str) -> Option<String>;
    /// Runs `program` with `args` in `dir`: arguments as a list, no shell (on Windows a `.cmd` or
    /// `.bat` runs through `cmd.exe` with std's argument escaping), `input` and then the end of
    /// input on stdin (at most [`INPUT_CAP`] bytes; empty: the null device), environment inherited
    /// with `PATH` led by [`run_path`]'s folders and the [`System::shell_env`] variables the process
    /// lacks. `Err` with the reason when it cannot start or does not end within `timeout`, or when
    /// `input` is too long.
    fn run(
        &self,
        program: &Path,
        args: &[OsString],
        dir: &Path,
        input: &[u8],
        timeout: Duration,
    ) -> Result<Ran, String>;
    /// [`System::run`] with the cause of its `Err`: `FileGone` when `program`, the interpreter it
    /// names or `dir` is not there, `NoPermission` when it may not be run, `TimedOut` when it did
    /// not end within `timeout`. The default knows no cause.
    fn run_or_fault(
        &self,
        program: &Path,
        args: &[OsString],
        dir: &Path,
        input: &[u8],
        timeout: Duration,
    ) -> Result<Ran, Fault> {
        self.run(program, args, dir, input, timeout)
            .map_err(Fault::other)
    }
    /// The bytes of the file at `path` (its target, when a link); `Ok(None)` when there is none.
    fn read_file(&self, path: &Path) -> io::Result<Option<Vec<u8>>>;
    /// Writes `bytes` to `path` as an owner-only file through a temp file and a rename; a link
    /// at `path` is replaced, not followed.
    fn write_backup(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()>;
    /// Removes the file at `path` (a link itself, not its target); `Ok(false)` when there is none.
    fn remove_file(&self, path: &Path) -> io::Result<bool>;
    /// The temp files that cut-off writes of Toolcrab left for the file at `path`
    /// ([`toolcrab_platform::owner_only::left_temps`]).
    fn left_temps(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
    /// Whether the file at `path` (its target, when a link) exists and is read-only.
    fn is_read_only(&self, path: &Path) -> bool;
    /// Replaces the file at `path` (its target, when a link) by `bytes`: a temp file in the same
    /// folder with the current file's permissions, then a rename. Just before the rename the
    /// file must still hold `expected` (`None`: no file), else nothing changes. A read-only file
    /// is refused.
    fn replace_file(
        &self,
        path: &Path,
        bytes: &[u8],
        expected: Option<&[u8]>,
    ) -> Result<(), ReplaceError>;
    /// This user's processes; `None` when the listing failed (it lacks Toolcrab itself).
    fn processes(&self) -> Option<Vec<ProcessSample>>;
    /// The arguments of this user's process `pid`, the program first; `None` when unreadable.
    fn process_args(&self, pid: Pid) -> Option<Vec<String>>;
}

/// Why [`System::replace_file`] did not replace.
#[derive(Debug)]
pub enum ReplaceError {
    /// The file no longer holds what was expected.
    Changed,
    Io(io::Error),
}

impl From<io::Error> for ReplaceError {
    fn from(error: io::Error) -> Self {
        ReplaceError::Io(error)
    }
}

/// What a finished program gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The exit code; `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The most bytes [`System::run`] gives a program on stdin; chosen to be below what any OS's pipe
/// holds unread.
pub const INPUT_CAP: usize = 512;

/// A stdin that gives `input`, then the end of input; the null device when `input` is empty.
/// Never waits for a reader. `Err` for more than [`INPUT_CAP`] bytes or when no pipe can be made.
///
/// Decision record: `docs/adr/0125-hermes-status-and-confirmation.md`.
fn stdin_of(input: &[u8]) -> Result<Stdio, Fault> {
    if input.is_empty() {
        return Ok(Stdio::null());
    }
    if input.len() > INPUT_CAP {
        let reason = format!("the input is longer than {INPUT_CAP} bytes");
        return Err(Fault::other(reason));
    }
    let filled = || {
        let (reader, mut writer) = io::pipe()?;
        writer.write_all(input)?;
        io::Result::Ok(reader)
    };
    filled()
        .map(Stdio::from)
        .map_err(|error| Fault::of(&anyhow::Error::from(error).context("cannot prepare its input")))
}

/// Runs `command` as [`System::run_or_fault`] does, with `input` on its stdin.
fn run_command(mut command: Command, input: &[u8], timeout: Duration) -> Result<Ran, Fault> {
    command.stdin(stdin_of(input)?);
    #[cfg(windows)]
    toolcrab_platform::no_console_window(&mut command);
    let output =
        toolcrab_platform::output_within(command, timeout).map_err(|error| Fault::of(&error))?;
    Ok(Ran {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// This machine.
pub struct RealSystem;

impl System for RealSystem {
    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn is_program(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        meta.is_file()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn folders(&self, dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut folders: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        folders.sort();
        folders
    }

    fn modified(&self, path: &Path) -> Option<SystemTime> {
        fs::metadata(path).ok()?.modified().ok()
    }

    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    fn login_shell(&self, shell: &Path, script: &str) -> Option<String> {
        let mut command = Command::new(shell);
        command.args(["-lic", script]).stdin(Stdio::null());
        let output = toolcrab_platform::output_within(command, detect::SHELL_TIMEOUT).ok()?;
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn shell_env(&self, name: &str) -> Option<String> {
        static FOUND: OnceLock<Vec<(String, String)>> = OnceLock::new();
        if !config_envs().any(|known| known == name) {
            return None;
        }
        let found = FOUND.get_or_init(|| {
            let missing: Vec<&str> = config_envs()
                .filter(|name| std::env::var_os(name).is_none())
                .collect();
            detect::login_shell_env(Os::CURRENT, self, &missing)
        });
        found
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.clone())
    }

    fn run(
        &self,
        program: &Path,
        args: &[OsString],
        dir: &Path,
        input: &[u8],
        timeout: Duration,
    ) -> Result<Ran, String> {
        self.run_or_fault(program, args, dir, input, timeout)
            .map_err(|fault| fault.reason)
    }

    fn run_or_fault(
        &self,
        program: &Path,
        args: &[OsString],
        dir: &Path,
        input: &[u8],
        timeout: Duration,
    ) -> Result<Ran, Fault> {
        let mut command = Command::new(program);
        command.args(args).current_dir(dir);
        if let Some(inherited) = std::env::var_os("PATH").unwrap_or_default().to_str() {
            let known = detect::known_dirs(Os::CURRENT, self);
            command.env("PATH", run_path(Os::CURRENT, program, &known, inherited));
        }
        for name in config_envs().filter(|name| std::env::var_os(name).is_none()) {
            if let Some(value) = self.shell_env(name) {
                command.env(name, value);
            }
        }
        run_command(command, input, timeout)
    }

    fn read_file(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn write_backup(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        toolcrab_platform::owner_only::write_atomically(path, bytes)
    }

    fn remove_file(&self, path: &Path) -> io::Result<bool> {
        match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn left_temps(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        toolcrab_platform::owner_only::left_temps(path)
    }

    fn is_read_only(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|meta| meta.permissions().readonly())
    }

    fn replace_file(
        &self,
        path: &Path,
        bytes: &[u8],
        expected: Option<&[u8]>,
    ) -> Result<(), ReplaceError> {
        match toolcrab_platform::owner_only::replace_if_unchanged(path, bytes, expected)? {
            true => Ok(()),
            false => Err(ReplaceError::Changed),
        }
    }

    fn processes(&self) -> Option<Vec<ProcessSample>> {
        let all = toolcrab_platform::user_processes();
        let me = Pid(std::process::id());
        all.iter().any(|process| process.pid == me).then_some(all)
    }

    fn process_args(&self, pid: Pid) -> Option<Vec<String>> {
        toolcrab_platform::process_args(pid)
    }
}

/// The `PATH` of a vendor run: `program`'s folder, then `known`, then `inherited`, each folder once
/// at its first place, empty entries dropped. A GUI app's `PATH` lacks the folders where a script's
/// interpreter (`#!/usr/bin/env node`) usually is.
fn run_path(os: Os, program: &Path, known: &[PathBuf], inherited: &str) -> String {
    let separator = if os == Os::Windows { ';' } else { ':' };
    let mut dirs: Vec<String> = Vec::new();
    let leading = program
        .parent()
        .into_iter()
        .chain(known.iter().map(PathBuf::as_path));
    for dir in leading
        .map(|dir| dir.to_string_lossy().into_owned())
        .chain(inherited.split(separator).map(str::to_string))
    {
        if !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(&separator.to_string())
}

/// Whether `path` is absolute by `os`'s rules (`/…`; on Windows `C:\…`, `C:/…` or `\\…`).
fn is_absolute(os: Os, path: &str) -> bool {
    match os {
        Os::Windows => {
            let bytes = path.as_bytes();
            path.starts_with(r"\\")
                || (bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && matches!(bytes[2], b'\\' | b'/'))
        }
        Os::Mac | Os::Linux => path.starts_with('/'),
    }
}

/// The folder in the environment variable `name`; unset, empty or relative is `None`.
fn env_dir(system: &dyn System, os: Os, name: &str) -> Option<PathBuf> {
    system
        .env(name)
        .filter(|value| is_absolute(os, value))
        .map(PathBuf::from)
}

fn config_envs() -> impl Iterator<Item = &'static str> {
    AGENTS.iter().filter_map(|agent| agent.config_env)
}

/// The folder in the config variable `name`: this process's, else the login shell's
/// ([`System::shell_env`]); unset, empty or relative is `None`.
fn config_env_dir(system: &dyn System, os: Os, name: &str) -> Option<PathBuf> {
    env_dir(system, os, name).or_else(|| {
        system
            .shell_env(name)
            .filter(|value| is_absolute(os, value))
            .map(PathBuf::from)
    })
}

/// The user's home folder: `HOME`, on Windows `USERPROFILE`.
fn home(system: &dyn System, os: Os) -> Option<PathBuf> {
    env_dir(
        system,
        os,
        if os == Os::Windows {
            "USERPROFILE"
        } else {
            "HOME"
        },
    )
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
fn xdg_config(system: &dyn System, os: Os) -> Option<PathBuf> {
    env_dir(system, os, "XDG_CONFIG_HOME").or_else(|| Some(home(system, os)?.join(".config")))
}

/// Claude Desktop's folder: `~/Library/Application Support/Claude` on macOS,
/// `$XDG_CONFIG_HOME/Claude` (else `~/.config/Claude`) on Linux, on Windows `%APPDATA%\Claude` or a
/// Store package's `%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude`, as
/// [`pick_desktop_dir`] chooses.
fn claude_desktop_dir(system: &dyn System, os: Os) -> Option<PathBuf> {
    match os {
        Os::Mac => Some(
            home(system, os)?
                .join("Library")
                .join("Application Support")
                .join("Claude"),
        ),
        Os::Windows => {
            let (classic, packaged) = windows_desktop_dirs(system)?;
            let facts = |dir: PathBuf| {
                let config = dir.join(CLAUDE_DESKTOP_CONFIG);
                DesktopDir {
                    exists: system.exists(&dir),
                    config: system.exists(&config),
                    modified: system.modified(&config),
                    dir,
                }
            };
            Some(pick_desktop_dir(
                facts(classic),
                packaged.into_iter().map(facts).collect(),
            ))
        }
        Os::Linux => Some(xdg_config(system, os)?.join("Claude")),
    }
}

/// Every folder Claude Desktop may use on Windows, existing or not: the classic one, then the
/// Store packages'. `None` when `%APPDATA%` is unknown.
fn windows_desktop_dirs(system: &dyn System) -> Option<(PathBuf, Vec<PathBuf>)> {
    let classic = env_dir(system, Os::Windows, "APPDATA")?.join("Claude");
    let packaged = env_dir(system, Os::Windows, "LOCALAPPDATA")
        .map(|local| system.folders(&local.join("Packages")))
        .unwrap_or_default()
        .into_iter()
        .filter(|package| {
            package
                .file_name()
                .and_then(|name| name.to_str()?.get(..7))
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Claude_"))
        })
        .map(|package| package.join("LocalCache").join("Roaming").join("Claude"))
        .collect();
    Some((classic, packaged))
}

const CLAUDE_DESKTOP_CONFIG: &str = "claude_desktop_config.json";

/// A folder Claude Desktop may keep its files in, and what is there.
#[derive(Debug, Clone)]
struct DesktopDir {
    dir: PathBuf,
    exists: bool,
    /// Whether it holds `claude_desktop_config.json`.
    config: bool,
    /// When that config last changed.
    modified: Option<SystemTime>,
}

/// The `classic` folder unless a `packaged` one exists. Then the newest of those holding a
/// config (a package's on a tie), else the first package folder that exists.
fn pick_desktop_dir(classic: DesktopDir, packaged: Vec<DesktopDir>) -> PathBuf {
    let packaged: Vec<DesktopDir> = packaged.into_iter().filter(|dir| dir.exists).collect();
    let Some(first) = packaged.first() else {
        return classic.dir;
    };
    std::iter::once(&classic)
        .chain(&packaged)
        .filter(|dir| dir.config)
        .max_by_key(|dir| dir.modified)
        .unwrap_or(first)
        .dir
        .clone()
}

impl Agent {
    /// The agent's config file with `config_env` applied; it may not exist yet. OpenCode's is
    /// `opencode.json`, or `opencode.jsonc` when only that one exists. `None` when the home
    /// folder (or on Windows `%APPDATA%` for Claude Desktop) is unknown.
    pub fn config_file(&self, os: Os, system: &dyn System) -> Option<PathBuf> {
        let moved = self
            .config_env
            .and_then(|name| config_env_dir(system, os, name));
        let in_home = |folder: &str| Some(home(system, os)?.join(folder));
        match self.id {
            AgentId::ClaudeCode => Some(moved.or_else(|| home(system, os))?.join(".claude.json")),
            AgentId::ClaudeDesktop => {
                Some(claude_desktop_dir(system, os)?.join(CLAUDE_DESKTOP_CONFIG))
            }
            AgentId::Codex => Some(moved.or_else(|| in_home(".codex"))?.join("config.toml")),
            AgentId::OpenCode => {
                let folder = moved.or_else(|| in_home(".config"))?.join("opencode");
                let (json, jsonc) = (folder.join("opencode.json"), folder.join("opencode.jsonc"));
                Some(if !system.exists(&json) && system.exists(&jsonc) {
                    jsonc
                } else {
                    json
                })
            }
            AgentId::Hermes => Some(moved.or_else(|| in_home(".hermes"))?.join("config.yaml")),
        }
    }

    /// Every file that may hold Toolcrab's entry, existing or not: [`Agent::config_file`], and also
    /// the ones it did not choose (OpenCode's other extension, Claude Desktop's other folders on
    /// Windows). Empty when it is `None`.
    ///
    /// Decision record: `docs/adr/0136-uninstall-leaves-no-entry-or-backup-unsaid.md`.
    pub fn config_files(&self, os: Os, system: &dyn System) -> Vec<PathBuf> {
        let Some(chosen) = self.config_file(os, system) else {
            return Vec::new();
        };
        match self.id {
            AgentId::OpenCode => ["json", "jsonc"]
                .map(|extension| chosen.with_extension(extension))
                .into(),
            AgentId::ClaudeDesktop if os == Os::Windows => windows_desktop_dirs(system)
                .into_iter()
                .flat_map(|(classic, packaged)| std::iter::once(classic).chain(packaged))
                .map(|dir| dir.join(CLAUDE_DESKTOP_CONFIG))
                .collect(),
            _ => vec![chosen],
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet, VecDeque};

    use super::*;

    /// One run: program, arguments, folder and time limit.
    pub(crate) type RunCall = (PathBuf, Vec<OsString>, PathBuf, Duration);

    /// Toolcrab's CLI as the tests install it, with a space in the path.
    pub(crate) const CLI: &str = "/Applications/Tool Crab.app/Contents/MacOS/toolcrab";

    /// A machine made of an environment, programs, other paths, files, a login shell's answer
    /// and the answers of program runs.
    #[derive(Default)]
    pub(crate) struct FakeSystem {
        pub env: HashMap<String, String>,
        pub programs: HashSet<PathBuf>,
        pub paths: HashSet<PathBuf>,
        pub shell_output: Option<String>,
        /// What `shell_env` gives per name.
        pub shell_env: HashMap<String, String>,
        /// Every `(shell, script)` the login shell was asked.
        pub shell_calls: RefCell<Vec<(PathBuf, String)>>,
        /// The answers to `run`, in order; a run with none left panics.
        pub replies: RefCell<VecDeque<Result<Ran, String>>>,
        /// Whether `run_or_fault` starts the program instead of taking a reply; for a program made
        /// by the test, with a home made by it too.
        pub starts_programs: bool,
        /// The answer to a `--version` run; `None`: that of OpenCode 2.4.0.
        pub version: Option<Result<Ran, String>>,
        /// Every `--version` run, in order.
        pub version_runs: RefCell<Vec<RunCall>>,
        /// Every other run, in order.
        pub runs: RefCell<Vec<RunCall>>,
        /// The stdin bytes of every run, in order.
        pub inputs: RefCell<Vec<Vec<u8>>>,
        /// The files, written ones included; a link is not modelled.
        pub files: RefCell<HashMap<PathBuf, Vec<u8>>>,
        /// Files whose reading fails.
        pub unreadable: HashSet<PathBuf>,
        /// A file every run writes, as an agent CLI that changes its config.
        pub run_writes: Option<(PathBuf, String)>,
        pub read_only: HashSet<PathBuf>,
        /// How every `write_backup` fails; `None`: it writes.
        pub no_backup: Option<io::ErrorKind>,
        /// Files whose removal fails, as in a read-only folder.
        pub unremovable: HashSet<PathBuf>,
        /// Folders that cannot be listed.
        pub unlisted: HashSet<PathBuf>,
        /// What another program writes to a file just before `replace_file` looks at it.
        pub meanwhile: HashMap<PathBuf, String>,
        /// What `processes` lists; `None`: the listing fails.
        pub processes: Option<Vec<ProcessSample>>,
        /// What `process_args` gives per pid; a pid not here is unreadable.
        pub args: HashMap<Pid, Vec<String>>,
        /// What `modified` gives per path.
        pub modified: HashMap<PathBuf, SystemTime>,
    }

    impl FakeSystem {
        pub fn env(mut self, name: &str, value: &str) -> Self {
            self.env.insert(name.into(), value.into());
            self
        }

        pub fn shell_var(mut self, name: &str, value: &str) -> Self {
            self.shell_env.insert(name.into(), value.into());
            self
        }

        pub fn program(mut self, path: impl Into<PathBuf>) -> Self {
            self.programs.insert(path.into());
            self
        }

        pub fn path(mut self, path: impl Into<PathBuf>) -> Self {
            self.paths.insert(path.into());
            self
        }

        pub fn file(self, path: impl Into<PathBuf>, text: &str) -> Self {
            self.files
                .borrow_mut()
                .insert(path.into(), text.as_bytes().to_vec());
            self
        }

        pub fn text(&self, path: &Path) -> Option<String> {
            let files = self.files.borrow();
            Some(String::from_utf8(files.get(path)?.clone()).unwrap())
        }
    }

    impl System for FakeSystem {
        fn env(&self, name: &str) -> Option<String> {
            self.env.get(name).cloned()
        }

        fn is_program(&self, path: &Path) -> bool {
            self.programs.contains(path)
        }

        fn exists(&self, path: &Path) -> bool {
            self.programs.contains(path)
                || self.paths.contains(path)
                || self.files.borrow().contains_key(path)
        }

        fn folders(&self, dir: &Path) -> Vec<PathBuf> {
            let mut folders: Vec<PathBuf> = self
                .paths
                .iter()
                .filter(|path| path.parent() == Some(dir))
                .cloned()
                .collect();
            folders.sort();
            folders
        }

        fn modified(&self, path: &Path) -> Option<SystemTime> {
            self.modified.get(path).copied()
        }

        fn login_shell(&self, shell: &Path, script: &str) -> Option<String> {
            self.shell_calls
                .borrow_mut()
                .push((shell.to_path_buf(), script.to_string()));
            self.shell_output.clone()
        }

        fn shell_env(&self, name: &str) -> Option<String> {
            self.shell_env.get(name).cloned()
        }

        fn run(
            &self,
            program: &Path,
            args: &[OsString],
            dir: &Path,
            input: &[u8],
            timeout: Duration,
        ) -> Result<Ran, String> {
            let call = (
                program.to_path_buf(),
                args.to_vec(),
                dir.to_path_buf(),
                timeout,
            );
            if args == ["--version"] {
                self.version_runs.borrow_mut().push(call);
                return self.version.clone().unwrap_or_else(|| {
                    Ok(Ran {
                        code: Some(0),
                        stdout: "opencode v2.4.0\n".into(),
                        stderr: String::new(),
                    })
                });
            }
            self.runs.borrow_mut().push(call);
            self.inputs.borrow_mut().push(input.to_vec());
            if let Some((path, text)) = &self.run_writes {
                self.files
                    .borrow_mut()
                    .insert(path.clone(), text.as_bytes().to_vec());
            }
            self.replies
                .borrow_mut()
                .pop_front()
                .expect("an unexpected run")
        }

        fn run_or_fault(
            &self,
            program: &Path,
            args: &[OsString],
            dir: &Path,
            input: &[u8],
            timeout: Duration,
        ) -> Result<Ran, Fault> {
            if self.starts_programs {
                let mut command = Command::new(program);
                command.args(args).current_dir(dir);
                return run_command(command, input, timeout);
            }
            self.run(program, args, dir, input, timeout)
                .map_err(Fault::other)
        }

        fn read_file(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
            if self.unreadable.contains(path) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(self.files.borrow().get(path).cloned())
        }

        fn write_backup(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
            if let Some(kind) = self.no_backup {
                let error = io::Error::new(kind, "raw detail");
                return Err(anyhow::Error::new(error).context("cannot write the copy"));
            }
            self.files
                .borrow_mut()
                .insert(path.to_path_buf(), bytes.to_vec());
            Ok(())
        }

        fn remove_file(&self, path: &Path) -> io::Result<bool> {
            if self.unremovable.contains(path) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(self.files.borrow_mut().remove(path).is_some())
        }

        fn left_temps(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                return Ok(Vec::new());
            };
            if self.unlisted.contains(dir) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let files = self.files.borrow();
            let is_temp = |file: &&PathBuf| {
                let temp = file.file_name();
                file.parent() == Some(dir)
                    && temp
                        .is_some_and(|temp| toolcrab_platform::owner_only::is_temp_of(name, temp))
            };
            let mut found: Vec<PathBuf> = files.keys().filter(is_temp).cloned().collect();
            found.sort();
            Ok(found)
        }

        fn is_read_only(&self, path: &Path) -> bool {
            self.read_only.contains(path)
        }

        fn replace_file(
            &self,
            path: &Path,
            bytes: &[u8],
            expected: Option<&[u8]>,
        ) -> Result<(), ReplaceError> {
            if self.read_only.contains(path) {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
            }
            let mut files = self.files.borrow_mut();
            if let Some(text) = self.meanwhile.get(path) {
                files.insert(path.to_path_buf(), text.as_bytes().to_vec());
            }
            if files.get(path).map(Vec::as_slice) != expected {
                return Err(ReplaceError::Changed);
            }
            files.insert(path.to_path_buf(), bytes.to_vec());
            Ok(())
        }

        fn processes(&self) -> Option<Vec<ProcessSample>> {
            self.processes.clone()
        }

        fn process_args(&self, pid: Pid) -> Option<Vec<String>> {
            self.args.get(&pid).cloned()
        }
    }

    fn config(id: AgentId, os: Os, system: &FakeSystem) -> Option<PathBuf> {
        id.agent().config_file(os, system)
    }

    /// A Unix machine whose home is `/home/me`.
    pub(crate) fn unix_home() -> FakeSystem {
        FakeSystem::default().env("HOME", "/home/me")
    }

    /// A Windows machine whose profile is `C:\Users\me`, with `%APPDATA%`.
    pub(crate) fn windows_home() -> FakeSystem {
        FakeSystem::default()
            .env("USERPROFILE", r"C:\Users\me")
            .env("APPDATA", r"C:\Users\me\AppData\Roaming")
    }

    pub(crate) fn under(base: &str, parts: &[&str]) -> PathBuf {
        parts
            .iter()
            .fold(PathBuf::from(base), |path, part| path.join(part))
    }

    #[test]
    fn the_table_has_unique_ids_and_a_program_for_every_cli_route() {
        let ids: HashSet<&str> = AGENTS.iter().map(|agent| agent.id.as_str()).collect();
        assert_eq!(ids.len(), AGENTS.len());
        assert_eq!(AgentId::from_label("Codex"), None, "ids are exact");
        for agent in AGENTS {
            let id = agent.id.as_str();
            assert_eq!(AgentId::from_label(id), Some(agent.id));
            let label = toolcrab_core::AgentLabel::new(id);
            assert_eq!(
                label.as_ref().map(|label| label.as_str()),
                Some(id),
                "a safe label"
            );
            assert_eq!(
                agent.program.is_some(),
                agent.route != Route::ConfigMerge,
                "{agent:?}"
            );
        }
    }

    #[test]
    fn default_config_files_on_macos_and_linux() {
        let home = unix_home();
        for os in [Os::Mac, Os::Linux] {
            assert_eq!(
                config(AgentId::ClaudeCode, os, &home),
                Some(under("/home/me", &[".claude.json"]))
            );
            assert_eq!(
                config(AgentId::Codex, os, &home),
                Some(under("/home/me", &[".codex", "config.toml"]))
            );
            assert_eq!(
                config(AgentId::OpenCode, os, &home),
                Some(under("/home/me", &[".config", "opencode", "opencode.json"]))
            );
            assert_eq!(
                config(AgentId::Hermes, os, &home),
                Some(under("/home/me", &[".hermes", "config.yaml"]))
            );
        }
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Mac, &home),
            Some(under(
                "/home/me",
                &[
                    "Library",
                    "Application Support",
                    "Claude",
                    "claude_desktop_config.json"
                ]
            ))
        );
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Linux, &home),
            Some(under(
                "/home/me",
                &[".config", "Claude", "claude_desktop_config.json"]
            ))
        );
    }

    fn desktop(dir: &str, exists: bool, modified: Option<u64>) -> DesktopDir {
        DesktopDir {
            dir: PathBuf::from(dir),
            exists,
            config: modified.is_some(),
            modified: modified.map(|secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
        }
    }

    #[test]
    fn the_classic_claude_desktop_folder_stays_without_a_package_folder() {
        for classic in [
            desktop("classic", false, None),
            desktop("classic", true, None),
            desktop("classic", true, Some(5)),
        ] {
            assert_eq!(
                pick_desktop_dir(classic.clone(), vec![]),
                Path::new("classic")
            );
            assert_eq!(
                pick_desktop_dir(classic, vec![desktop("package", false, None)]),
                Path::new("classic"),
                "a package without the inner folder"
            );
        }
    }

    #[test]
    fn a_package_folder_is_used_unless_only_the_classic_one_holds_the_config() {
        let pick = |classic, package| {
            pick_desktop_dir(classic, vec![package])
                .to_string_lossy()
                .into_owned()
        };
        let package = || desktop("package", true, None);
        assert_eq!(pick(desktop("classic", false, None), package()), "package");
        assert_eq!(pick(desktop("classic", true, None), package()), "package");
        assert_eq!(
            pick(desktop("classic", true, Some(1)), package()),
            "classic"
        );
        let configured = || desktop("package", true, Some(5));
        assert_eq!(
            pick(desktop("classic", true, None), configured()),
            "package"
        );
        assert_eq!(
            pick(desktop("classic", true, Some(4)), configured()),
            "package"
        );
        assert_eq!(
            pick(desktop("classic", true, Some(6)), configured()),
            "classic"
        );
        assert_eq!(
            pick(desktop("classic", true, Some(5)), configured()),
            "package",
            "a tie"
        );
        assert_eq!(
            pick(
                desktop("classic", true, Some(1)),
                DesktopDir {
                    modified: None,
                    ..configured()
                }
            ),
            "classic",
            "a config of unknown age loses"
        );
    }

    #[test]
    fn among_several_package_folders_the_newest_config_wins() {
        let classic = || desktop("classic", true, Some(3));
        let packages = vec![
            desktop("gone", false, Some(9)),
            desktop("empty", true, None),
            desktop("old", true, Some(2)),
            desktop("new", true, Some(7)),
            desktop("mid", true, Some(4)),
        ];
        assert_eq!(pick_desktop_dir(classic(), packages), Path::new("new"));
        let unconfigured = vec![
            desktop("gone", false, None),
            desktop("first", true, None),
            desktop("second", true, None),
        ];
        assert_eq!(
            pick_desktop_dir(desktop("classic", true, None), unconfigured),
            Path::new("first")
        );
    }

    #[test]
    fn a_store_claude_desktop_keeps_its_config_in_its_package() {
        let local = r"C:\Users\me\AppData\Local";
        let inner = ["LocalCache", "Roaming", "Claude"];
        let package = under(local, &["Packages", "claude_pzs8sxrjxfjjc"]);
        let config_in = |dir: &Path| dir.join("claude_desktop_config.json");
        let classic = under(r"C:\Users\me\AppData\Roaming", &["Claude"]);
        let mut home = windows_home()
            .env("LOCALAPPDATA", local)
            .path(under(local, &["Packages", "ClaudeHelper.Tool_abc"]))
            .path(under(local, &["Packages", "Other_Claude_abc"]))
            .path(package.clone());
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Windows, &home),
            Some(config_in(&classic)),
            "a package folder without the inner path"
        );
        let packaged = inner.iter().fold(package, |path, part| path.join(part));
        home = home.path(packaged.clone()).path(classic.clone());
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Windows, &home),
            Some(config_in(&packaged))
        );
        home = home.file(config_in(&classic), "{}");
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Windows, &home),
            Some(config_in(&classic)),
            "only the classic folder holds a config"
        );
        home = home.file(config_in(&packaged), "{}");
        home.modified
            .insert(config_in(&classic), SystemTime::UNIX_EPOCH);
        home.modified.insert(
            config_in(&packaged),
            SystemTime::UNIX_EPOCH + Duration::from_secs(1),
        );
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Windows, &home),
            Some(config_in(&packaged)),
            "the newer config"
        );
    }

    #[test]
    fn default_config_files_on_windows() {
        let home = windows_home();
        let os = Os::Windows;
        assert_eq!(
            config(AgentId::ClaudeCode, os, &home),
            Some(under(r"C:\Users\me", &[".claude.json"]))
        );
        assert_eq!(
            config(AgentId::ClaudeDesktop, os, &home),
            Some(under(
                r"C:\Users\me\AppData\Roaming",
                &["Claude", "claude_desktop_config.json"]
            ))
        );
        assert_eq!(
            config(AgentId::Codex, os, &home),
            Some(under(r"C:\Users\me", &[".codex", "config.toml"]))
        );
        assert_eq!(
            config(AgentId::OpenCode, os, &home),
            Some(under(
                r"C:\Users\me",
                &[".config", "opencode", "opencode.json"]
            ))
        );
        assert_eq!(
            config(AgentId::Hermes, os, &home),
            Some(under(r"C:\Users\me", &[".hermes", "config.yaml"]))
        );
        assert_eq!(
            config(AgentId::ClaudeCode, os, &unix_home()),
            None,
            "HOME is not the Windows home"
        );
    }

    #[test]
    fn environment_overrides_move_the_config() {
        let moved = unix_home()
            .env("CLAUDE_CONFIG_DIR", "/p/claude")
            .env("CODEX_HOME", "/p/codex")
            .env("XDG_CONFIG_HOME", "/p/xdg")
            .env("HERMES_HOME", "/p/hermes");
        let os = Os::Linux;
        assert_eq!(
            config(AgentId::ClaudeCode, os, &moved),
            Some(under("/p/claude", &[".claude.json"]))
        );
        assert_eq!(
            config(AgentId::Codex, os, &moved),
            Some(under("/p/codex", &["config.toml"]))
        );
        assert_eq!(
            config(AgentId::OpenCode, os, &moved),
            Some(under("/p/xdg", &["opencode", "opencode.json"]))
        );
        assert_eq!(
            config(AgentId::Hermes, os, &moved),
            Some(under("/p/hermes", &["config.yaml"]))
        );
        assert_eq!(
            config(AgentId::ClaudeDesktop, os, &moved),
            Some(under("/p/xdg", &["Claude", "claude_desktop_config.json"])),
            "Electron follows XDG_CONFIG_HOME on Linux"
        );
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Mac, &moved),
            Some(under(
                "/home/me",
                &[
                    "Library",
                    "Application Support",
                    "Claude",
                    "claude_desktop_config.json"
                ]
            )),
            "but not on macOS"
        );
        let windows = windows_home().env("CODEX_HOME", r"D:\codex");
        assert_eq!(
            config(AgentId::Codex, Os::Windows, &windows),
            Some(under(r"D:\codex", &["config.toml"]))
        );
    }

    #[test]
    fn empty_or_relative_overrides_are_ignored() {
        for value in ["", "relative/dir", "~/codex"] {
            let system = unix_home().env("CODEX_HOME", value);
            assert_eq!(
                config(AgentId::Codex, Os::Linux, &system),
                Some(under("/home/me", &[".codex", "config.toml"])),
                "{value:?}"
            );
        }
        let windows = windows_home().env("CODEX_HOME", r"codex");
        assert_eq!(
            config(AgentId::Codex, Os::Windows, &windows),
            Some(under(r"C:\Users\me", &[".codex", "config.toml"]))
        );
    }

    #[test]
    fn a_variable_only_the_login_shell_exports_moves_the_config() {
        let shell = unix_home()
            .shell_var("CLAUDE_CONFIG_DIR", "/s/claude")
            .shell_var("CODEX_HOME", "/s/codex")
            .shell_var("XDG_CONFIG_HOME", "/s/xdg")
            .shell_var("HERMES_HOME", "/s/hermes");
        let os = Os::Mac;
        assert_eq!(
            config(AgentId::ClaudeCode, os, &shell),
            Some(under("/s/claude", &[".claude.json"]))
        );
        assert_eq!(
            config(AgentId::Codex, os, &shell),
            Some(under("/s/codex", &["config.toml"]))
        );
        assert_eq!(
            config(AgentId::OpenCode, os, &shell),
            Some(under("/s/xdg", &["opencode", "opencode.json"]))
        );
        assert_eq!(
            config(AgentId::Hermes, os, &shell),
            Some(under("/s/hermes", &["config.yaml"]))
        );
        assert_eq!(
            config(AgentId::ClaudeDesktop, Os::Linux, &shell),
            Some(under(
                "/home/me",
                &[".config", "Claude", "claude_desktop_config.json"]
            )),
            "the desktop app does not start from the shell"
        );
    }

    #[test]
    fn the_process_variable_wins_and_a_bad_shell_value_is_ignored() {
        let both = unix_home()
            .env("CODEX_HOME", "/p/codex")
            .shell_var("CODEX_HOME", "/s/codex");
        assert_eq!(
            config(AgentId::Codex, Os::Linux, &both),
            Some(under("/p/codex", &["config.toml"]))
        );
        for value in ["", "relative/dir", "~/codex"] {
            let system = unix_home().shell_var("CODEX_HOME", value);
            assert_eq!(
                config(AgentId::Codex, Os::Linux, &system),
                Some(under("/home/me", &[".codex", "config.toml"])),
                "{value:?}"
            );
        }
    }

    #[test]
    fn without_a_home_only_an_override_gives_a_config() {
        let none = FakeSystem::default();
        for agent in AGENTS {
            assert_eq!(agent.config_file(Os::Linux, &none), None, "{agent:?}");
        }
        let moved = FakeSystem::default().env("CODEX_HOME", "/p/codex");
        assert_eq!(
            config(AgentId::Codex, Os::Linux, &moved),
            Some(under("/p/codex", &["config.toml"]))
        );
    }

    #[test]
    fn opencode_json_wins_over_jsonc_and_jsonc_alone_is_used() {
        let folder = under("/home/me", &[".config", "opencode"]);
        let (json, jsonc) = (folder.join("opencode.json"), folder.join("opencode.jsonc"));
        let both = unix_home().path(&json).path(&jsonc);
        assert_eq!(
            config(AgentId::OpenCode, Os::Linux, &both),
            Some(json.clone())
        );
        let only_jsonc = unix_home().path(&jsonc);
        assert_eq!(
            config(AgentId::OpenCode, Os::Linux, &only_jsonc),
            Some(jsonc)
        );
        let neither = unix_home();
        assert_eq!(config(AgentId::OpenCode, Os::Linux, &neither), Some(json));
    }

    #[test]
    fn every_file_an_entry_may_be_in_is_listed_also_the_ones_not_chosen() {
        let folder = under("/home/me", &[".config", "opencode"]);
        let both = vec![folder.join("opencode.json"), folder.join("opencode.jsonc")];
        for home in [unix_home(), unix_home().path(&both[1])] {
            let files = AgentId::OpenCode.agent().config_files(Os::Linux, &home);
            assert_eq!(files, both);
        }
        for id in [AgentId::ClaudeCode, AgentId::ClaudeDesktop, AgentId::Codex] {
            let home = unix_home();
            assert_eq!(
                id.agent().config_files(Os::Linux, &home),
                vec![config(id, Os::Linux, &home).unwrap()],
                "{id:?}"
            );
        }
        let local = r"C:\Users\me\AppData\Local";
        let package = under(local, &["Packages", "Claude_abc"]);
        let windows = windows_home()
            .env("LOCALAPPDATA", local)
            .path(package.clone());
        assert_eq!(
            AgentId::ClaudeDesktop
                .agent()
                .config_files(Os::Windows, &windows),
            vec![
                under(
                    r"C:\Users\me\AppData\Roaming",
                    &["Claude", CLAUDE_DESKTOP_CONFIG]
                ),
                ["LocalCache", "Roaming", "Claude", CLAUDE_DESKTOP_CONFIG]
                    .iter()
                    .fold(package, |path, part| path.join(part)),
            ]
        );
        for agent in AGENTS {
            let none = agent.config_files(Os::Windows, &FakeSystem::default());
            assert_eq!(none, Vec::<PathBuf>::new(), "{agent:?}");
        }
    }

    #[test]
    fn a_file_is_removed_once_and_a_folder_in_its_place_is_an_error() {
        let dir = toolcrab_core::testing::TempDir::new("agents-remove-file");
        let file = dir.path().join("a.toolcrab-backup");
        fs::write(&file, "{}").unwrap();
        assert!(RealSystem.remove_file(&file).unwrap());
        assert!(!RealSystem.remove_file(&file).unwrap(), "already gone");
        fs::create_dir(&file).unwrap();
        assert!(RealSystem.remove_file(&file).is_err());
        assert!(file.is_dir());
    }

    /// Runs `script` in `sh` with `input` as [`System::run`] gives it.
    #[cfg(unix)]
    fn sh(script: &str, input: &[u8]) -> std::process::Output {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).stdin(stdin_of(input).unwrap());
        toolcrab_platform::output_within(command, Duration::from_secs(20)).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_program_reads_exactly_the_input_and_then_its_end() {
        let longest = vec![b'x'; INPUT_CAP];
        for input in [b"\n".as_slice(), b"", b"no line end", &longest] {
            let output = sh("cat; echo end", input);
            assert_eq!(output.stdout, [input, b"end\n"].concat());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_never_reads_its_input_still_ends() {
        let output = sh("exec 0<&-; echo done; exit 3", &[b'x'; INPUT_CAP]);
        assert_eq!(output.stdout, b"done\n");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn an_input_that_may_not_fit_a_pipe_is_refused() {
        assert!(stdin_of(&[b'x'; INPUT_CAP]).is_ok());
        assert_eq!(
            stdin_of(&[b'x'; INPUT_CAP + 1]).unwrap_err(),
            Fault::other("the input is longer than 512 bytes")
        );
    }

    #[test]
    fn a_run_path_leads_with_the_program_folder_then_the_known_folders() {
        let known = [
            PathBuf::from("/home/me/.local/bin"),
            "/opt/homebrew/bin".into(),
        ];
        assert_eq!(
            run_path(
                Os::Mac,
                Path::new("/home/me/.nvm/versions/node/v22/bin/codex"),
                &known,
                "/usr/bin:/bin::/opt/homebrew/bin:/usr/bin"
            ),
            "/home/me/.nvm/versions/node/v22/bin:/home/me/.local/bin:/opt/homebrew/bin:/usr/bin:/bin"
        );
        assert_eq!(
            run_path(Os::Linux, Path::new("/opt/homebrew/bin/claude"), &known, ""),
            "/opt/homebrew/bin:/home/me/.local/bin"
        );
    }

    #[test]
    fn a_windows_run_path_uses_semicolons() {
        let npm = r"C:\Users\me\AppData\Roaming\npm";
        let known = [PathBuf::from(r"C:\Users\me\.local\bin"), PathBuf::from(npm)];
        let program = under(npm, &["codex.cmd"]);
        assert_eq!(
            run_path(
                Os::Windows,
                &program,
                &known,
                r"C:\Windows;C:\Program Files\nodejs;"
            ),
            format!(r"{npm};C:\Users\me\.local\bin;C:\Windows;C:\Program Files\nodejs")
        );
    }

    #[test]
    fn absolute_paths_follow_the_os_family() {
        assert!(is_absolute(Os::Linux, "/usr/bin"));
        assert!(!is_absolute(Os::Linux, r"C:\bin"));
        assert!(!is_absolute(Os::Mac, "bin"));
        assert!(is_absolute(Os::Windows, r"C:\bin"));
        assert!(is_absolute(Os::Windows, "c:/bin"));
        assert!(is_absolute(Os::Windows, r"\\server\share"));
        assert!(!is_absolute(Os::Windows, r"C:bin"));
        assert!(!is_absolute(Os::Windows, "/usr/bin"));
        assert!(!is_absolute(Os::Windows, ""));
    }
}
