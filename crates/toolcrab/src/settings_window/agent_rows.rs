//! The rows of the Agents page's "Connect agents" group as plain data: what the page knows of an
//! agent goes in, its status word, button, note and the text "Show what will change" shows come
//! out, and its permission (`permission_row`) with what Connect and Disconnect store
//! (`before_run`, `after_run`), and the calls waiting for "Allow once" (`once_row`). No GPUI
//! and no OS access, so every state and route is tested.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Instant, SystemTime};

use toolcrab_clipboard::service::Entry;
use toolcrab_clipboard::ui::apps_logic::kind_label;
use toolcrab_clipboard::ui::row::{RowContent, row as entry_row};
use toolcrab_core::setting::{AgentPermission, Decision};
use toolcrab_platform::AppId;
use toolcrab_ui::settings_page::setting_label;
use toolcrab_ui::{i18n, key, t};

use crate::agents::config_file::{self, FileError};
use crate::agents::connect::{self, Error, Problem, Reason, RunError, Running, Status};
use crate::agents::detect::Detection;
use crate::agents::once::{Request, Rule};
use crate::agents::permission;
use crate::agents::{AgentId, Os, Route};

/// What a row's button asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Connect,
    /// Connect again over an entry with another path.
    Update,
    Disconnect,
}

/// What the page knows of one agent.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentState {
    pub id: AgentId,
    /// `None` while detection runs.
    pub detection: Option<Detection>,
    /// `None` while the status is read.
    pub status: Option<Result<Status, Error>>,
    /// The operation running now.
    pub working: Option<Action>,
    /// How the last operation ended, until the next one or a refresh.
    pub outcome: Option<Result<Action, Error>>,
    /// When the last operation ended: a Connect or Update had written the entry by then.
    pub ended: Option<SystemTime>,
    /// Whether Claude Desktop runs, read with its status and when the page or tab is shown;
    /// `None` for the other agents and before the first read.
    pub running: Option<Running>,
    /// The newest MCP call of this agent in this run.
    pub heard: Option<SystemTime>,
}

impl AgentState {
    /// Before anything is known.
    pub fn new(id: AgentId) -> Self {
        Self {
            id,
            detection: None,
            status: None,
            working: None,
            outcome: None,
            ended: None,
            running: None,
            heard: None,
        }
    }

    /// Installed per a finished detection.
    pub fn installed(&self) -> bool {
        self.detection
            .as_ref()
            .is_some_and(|detection| detection.installed)
    }

    /// Whether the row asks to restart the agent to load the entry Connect or Update just wrote
    /// (only Claude Desktop, which reads its config file at start), per `needs_restart`.
    pub fn asks_restart(&self) -> bool {
        self.id.agent().route == Route::ConfigMerge
            && matches!(self.outcome, Some(Ok(Action::Connect | Action::Update)))
            && self.status == Some(Ok(Status::Connected))
            && needs_restart(self.running, self.ended, self.heard)
    }

    /// Detection, a status check or an operation is running for it.
    pub fn busy(&self) -> bool {
        self.detection.is_none()
            || self.working.is_some()
            || (self.installed() && self.status.is_none())
    }
}

/// Whether an agent that runs as `running` has still to be restarted to load an entry written
/// at `written`: not when it does not run (it loads the entry at start) or started after the
/// write; when it started before. Without a start time (`running` unknown or not read yet, or
/// `written` unknown) only until its first call after the write (`heard`, the newest call).
pub fn needs_restart(
    running: Option<Running>,
    written: Option<SystemTime>,
    heard: Option<SystemTime>,
) -> bool {
    match (running, written) {
        (Some(Running::No), _) => false,
        (Some(Running::Since(start)), Some(written)) => start <= written,
        _ => !heard.is_some_and(|heard| written.is_none_or(|written| heard > written)),
    }
}

/// One row as shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub status: String,
    /// The button and whether it can be pressed now.
    pub button: Option<(Action, bool)>,
    /// The last operation's error or what to do after it, else why the status is unknown.
    pub note: Option<String>,
    pub preview: Option<Preview>,
}

/// What Connect will do, shown without doing it.
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    /// The command line or the config entry, for copying.
    pub text: String,
    /// Which file it lands in, in words; `None` when that is unknown or not ours to say.
    pub place: Option<String>,
}

/// What the user can press about an agent's permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    /// Removes the record (only for the shared record of unnamed agents).
    Forget,
}

/// An agent's permission as shown under its row.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRow {
    /// "Asks to use Toolcrab" or "Denied"; `None` for an allowed agent.
    pub status: Option<String>,
    pub answers: Vec<Answer>,
    /// The "May read clipboard history" switch and its state, for an allowed agent.
    pub clipboard_reads: Option<bool>,
}

/// The permission of an agent with record `permission`, `asked` when its question waits for an
/// answer; `forgettable` adds Forget to a stored record. `None` while there is nothing to show
/// (never asked, nothing stored).
pub fn permission_row(
    permission: AgentPermission,
    asked: bool,
    forgettable: bool,
) -> Option<PermissionRow> {
    let mut row = match permission.decision {
        None if asked => PermissionRow {
            status: Some(t!("settings.agents.permission.asks")),
            answers: vec![Answer::Allow, Answer::Deny],
            clipboard_reads: None,
        },
        None => return None,
        Some(Decision::Denied) => PermissionRow {
            status: Some(t!("settings.agents.permission.denied")),
            answers: vec![Answer::Allow],
            clipboard_reads: None,
        },
        Some(Decision::Allowed) => PermissionRow {
            status: None,
            answers: Vec::new(),
            clipboard_reads: Some(permission.clipboard_reads),
        },
    };
    if forgettable && permission.decision.is_some() {
        row.answers.push(Answer::Forget);
    }
    Some(row)
}

/// The record `answer` stores in place of `permission` (`None`: no record).
pub fn answered(answer: Answer, permission: AgentPermission) -> Option<AgentPermission> {
    match answer {
        Answer::Allow if permission.decision == Some(Decision::Allowed) => Some(permission),
        Answer::Allow => Some(AgentPermission::ALLOWED),
        Answer::Deny => Some(AgentPermission::DENIED),
        Answer::Forget => None,
    }
}

/// A call waiting for the user's "Allow once", as its row shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct OnceRow {
    pub id: u64,
    pub agent: String,
    /// The request's summary: the command and the arguments the agent log shows, nothing more.
    pub call: String,
    /// The clipboard entry the call names, masked as the clipboard windows show it, or that it
    /// is gone; `None` for a call that names no entry. Shown only in the user's window.
    pub entry: Option<String>,
    /// That the call asks to show a likely password in full (`reveal`).
    pub reveal: Option<String>,
    /// Why it waits for the user: a line per rule it would pass once.
    pub why: Vec<String>,
    /// When the agent asked: "Asked 2 min ago".
    pub asked: String,
    /// "Allow once" can help: false when the entry the call names is gone.
    pub allowable: bool,
}

/// The clipboard history as the Agents page sees it when drawn.
pub struct History<'a> {
    pub entries: &'a [Entry],
    /// Unix seconds now.
    pub now: u64,
    /// An app's name as the clipboard windows show it.
    pub app_name: &'a dyn Fn(&AppId) -> String,
}

/// Characters of an entry's text a request's row shows.
const ENTRY_CHARS: usize = 40;

/// The row of `request` at `now`, its clipboard entry looked up in `history`.
pub fn once_row(request: &Request, now: Instant, history: &History) -> OnceRow {
    let spec = crate::settings_commands::declared(&request.command);
    let named =
        crate::settings_commands::compared_entry(spec).and_then(|arg| request.args()[arg].as_str());
    let found = named.map(|name| toolcrab_clipboard::named_entry(history.entries, name));
    OnceRow {
        id: request.id,
        agent: permission::name(request.agent),
        call: request.summary.clone(),
        entry: found.map(|found| match found {
            Some(entry) => t!(
                "settings.agents.once.entry",
                entry = entry_line(entry, history)
            ),
            None => t!("settings.agents.once.entry_gone"),
        }),
        reveal: (request.args()["reveal"] == true).then(|| t!("settings.agents.once.reveal")),
        allowable: !matches!(found, Some(None)),
        why: request
            .rules
            .iter()
            .map(|rule| match rule {
                Rule::ClipboardReads => t!("settings.agents.once.clipboard_reads"),
                Rule::Switch(name) => {
                    t!(
                        "settings.agents.once.switch_off",
                        switch = setting_label(name)
                    )
                }
            })
            .collect(),
        asked: t!(
            "settings.agents.once.asked",
            when = i18n::ago(now.saturating_duration_since(request.asked).as_secs())
        ),
    }
}

/// `entry` in one line: its kind, its content as the clipboard row shows it (a likely password as
/// dots) cut short, its app and its age.
fn entry_line(entry: &Entry, history: &History) -> String {
    let row = entry_row(entry, None, history.now, false);
    let short = |text: &str| match text.char_indices().nth(ENTRY_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    };
    let (kind, content) = match row.content {
        RowContent::Text(text) => (
            t!("clipboard.notice.text"),
            Some(format!("“{}”", short(&text))),
        ),
        RowContent::Link(text) => (
            t!("clipboard.notice.link"),
            Some(format!("“{}”", short(&text))),
        ),
        RowContent::Image { size, .. } => (kind_label(&entry.kind).unwrap_or_default(), size),
        RowContent::Files(names) => (
            kind_label(&entry.kind).unwrap_or_default(),
            Some(short(&names)),
        ),
    };
    let age =
        (entry.created_at != 0).then(|| i18n::ago(history.now.saturating_sub(entry.created_at)));
    std::iter::once(kind)
        .chain(content)
        .chain(row.source_app.as_ref().map(history.app_name))
        .chain(age)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// An agent's record at the press of its button and what the page stored then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    pub before: AgentPermission,
    /// The record to store at the press; `None`: the press stores nothing.
    pub stored: Option<AgentPermission>,
}

/// The press of `action` on an agent whose record is `now`: Connect and Update are the user
/// allowing it, so an agent not allowed yet is stored as allowed with the defaults (an allowed
/// one keeps its switch); Disconnect stores nothing.
pub fn before_run(action: Action, now: AgentPermission) -> Press {
    Press {
        before: now,
        stored: match action {
            Action::Connect | Action::Update => answered(Answer::Allow, now),
            Action::Disconnect => None,
        },
    }
}

/// What to store after `action` ended (`ok`) with the record `now`: `Some(record)` stores it
/// (`None` inside forgets the record), `None` leaves the record alone. A failed Connect or
/// Update puts back the record from before the press, a successful Disconnect forgets it; each
/// only while the record is still what the press left, so a newer decision is kept.
pub fn after_run(
    action: Action,
    ok: bool,
    press: Press,
    now: AgentPermission,
) -> Option<Option<AgentPermission>> {
    let unchanged = now == press.stored.unwrap_or(press.before);
    match (action, ok) {
        (Action::Connect | Action::Update, false) if unchanged && now != press.before => {
            Some(Some(press.before).filter(|before| *before != AgentPermission::default()))
        }
        (Action::Disconnect, true) if unchanged && now != AgentPermission::default() => Some(None),
        _ => None,
    }
}

/// The row of `state` on `os`, with `cli` as Toolcrab's own program.
pub fn row(state: &AgentState, os: Os, cli: &str) -> Row {
    let mut row = Row {
        status: t!("settings.agents.connect.checking"),
        button: None,
        note: None,
        preview: None,
    };
    let Some(detection) = &state.detection else {
        return row;
    };
    if !detection.installed {
        row.status = t!("settings.agents.connect.not_installed");
        return row;
    }
    let stale = state.status == Some(Ok(Status::Stale));
    row.preview = Some(preview(detection, os, cli, stale));
    row.note = match &state.outcome {
        Some(Err(error)) => Some(error_text(error)),
        Some(Ok(Action::Connect | Action::Update)) if state.asks_restart() => Some(t!(
            "settings.agents.connect.restart",
            name = state.id.agent().name
        )),
        _ => None,
    };
    if let Some(action) = state.working {
        row.status = match action {
            Action::Connect | Action::Update => t!("settings.agents.connect.connecting"),
            Action::Disconnect => t!("settings.agents.connect.disconnecting"),
        };
        row.button = Some((action, false));
        return row;
    }
    let (status, action) = match &state.status {
        None => return row,
        Some(Ok(Status::NotConnected)) => (
            t!("settings.agents.connect.not_connected"),
            Some(Action::Connect),
        ),
        Some(Ok(Status::Connected)) => (
            t!("settings.agents.connect.connected"),
            Some(Action::Disconnect),
        ),
        Some(Ok(Status::Stale)) => (t!("settings.agents.connect.stale"), Some(Action::Update)),
        Some(Ok(Status::Unknown(reason))) => {
            row.note.get_or_insert_with(|| reason_text(reason));
            (t!("settings.agents.connect.unknown"), None)
        }
        Some(Err(error)) => {
            row.note.get_or_insert_with(|| error_text(error));
            (t!("settings.agents.connect.unknown"), None)
        }
    };
    row.status = status;
    row.button = action.map(|action| (action, true));
    row
}

/// What Connect does for the detected agent: the CLI's command line, or Claude Desktop's entry.
/// For a `stale` entry the CLI routes first remove the old one: its command line before, or
/// for OpenCode (which removes by editing its file) a sentence naming the file.
fn preview(detection: &Detection, os: Os, cli: &str, stale: bool) -> Preview {
    let agent = detection.id.agent();
    let place = |key: &str| {
        detection
            .config
            .as_ref()
            .map(|path| t!(key, path = path.display()))
    };
    let program = detection.program.as_ref().map_or_else(
        || OsString::from(agent.program.unwrap_or_default()),
        |found| found.path.clone().into_os_string(),
    );
    let line = |args: Vec<OsString>| command_line(os, &program, &args);
    let Some(add) = connect::add_args(detection.id, Path::new(cli)).map(line) else {
        return Preview {
            text: config_file::desktop_entry(cli),
            place: place(key!("settings.agents.connect.entry_in")),
        };
    };
    let remove = connect::remove_args(detection.id, Path::new(cli))
        .filter(|_| stale)
        .map(line);
    Preview {
        text: match remove {
            Some(remove) => format!("{remove}\n{add}"),
            None => add,
        },
        place: match agent.route {
            Route::CliAddFileRemove if stale => {
                place(key!("settings.agents.connect.removes_then_command"))
            }
            Route::CliAddFileRemove => place(key!("settings.agents.connect.command_writes")),
            Route::Cli | Route::ConfigMerge => None,
        },
    }
}

/// `program` and `args` as one line for the user's shell on `os`: POSIX shell words, or on
/// Windows PowerShell's (the shell Windows Terminal opens), led by `&` when the program is quoted.
pub fn command_line(os: Os, program: &OsString, args: &[OsString]) -> String {
    let line = std::iter::once(program)
        .chain(args)
        .map(|word| {
            let word = word.to_string_lossy();
            match os {
                Os::Windows => powershell_quoted(&word),
                Os::Mac | Os::Linux => shell_quoted(&word),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    match os {
        Os::Windows if line.starts_with('\'') => format!("& {line}"),
        _ => line,
    }
}

/// `text` as one POSIX shell word: as it is when it holds only characters no shell treats
/// specially, else in single quotes.
pub fn shell_quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%=".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `text` as one PowerShell word: as it is when it holds only characters PowerShell takes
/// literally, else in single quotes (no expansion) with each single quote doubled; PowerShell
/// also reads the typographic single quotes as quotes. `--` is quoted too, as Windows
/// PowerShell drops a bare `--` before running a program.
pub fn powershell_quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "\\/._-:".contains(c);
    if !text.is_empty() && text != "--" && text.chars().all(plain) {
        return text.to_string();
    }
    let mut quoted = String::from("'");
    for c in text.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// `error` as a short sentence for the row.
pub fn error_text(error: &Error) -> String {
    match error {
        Error::NotInstalled => t!("settings.agents.connect.error.not_installed"),
        Error::CliUnknown => t!("settings.agents.connect.error.cli_unknown"),
        Error::Run(error) => run_text(error),
        Error::File(error) => file_text(error),
        Error::NotConfirmed(_) => t!("settings.agents.connect.error.not_confirmed"),
    }
}

/// Why a status is unknown, as a short sentence.
pub fn reason_text(reason: &Reason) -> String {
    match reason {
        Reason::Run(error) => run_text(error),
        Reason::File(error) => file_text(error),
    }
}

/// A failed vendor CLI run; its stderr excerpt is shown, never logged.
fn run_text(error: &RunError) -> String {
    let program = error
        .program
        .file_name()
        .unwrap_or(error.program.as_os_str())
        .to_string_lossy();
    let (text, stderr) = match &error.problem {
        Problem::NotRun(reason) => (
            t!(
                "settings.agents.connect.error.not_run",
                program = program,
                reason = reason
            ),
            "",
        ),
        Problem::NotUnderstood => (
            t!(
                "settings.agents.connect.error.not_understood",
                program = program
            ),
            "",
        ),
        Problem::Failed {
            code: Some(code),
            stderr,
        } => (
            t!(
                "settings.agents.connect.error.failed",
                program = program,
                code = code
            ),
            stderr.as_str(),
        ),
        Problem::Failed { code: None, stderr } => (
            t!("settings.agents.connect.error.signal", program = program),
            stderr.as_str(),
        ),
    };
    if stderr.is_empty() {
        text
    } else {
        format!("{text} {stderr}")
    }
}

/// A config file that was not read or changed; names the file, never its content.
pub fn file_text(error: &FileError) -> String {
    match error {
        FileError::NoPath => t!("settings.agents.connect.file.no_path"),
        FileError::NoFolder(dir) => {
            t!(
                "settings.agents.connect.file.no_folder",
                path = dir.display()
            )
        }
        FileError::Unreadable { path, reason } => t!(
            "settings.agents.connect.file.unreadable",
            path = path.display(),
            reason = reason
        ),
        FileError::NotUtf8(path) => {
            t!(
                "settings.agents.connect.file.not_utf8",
                path = path.display()
            )
        }
        FileError::Syntax { path, line, column } => t!(
            "settings.agents.connect.file.syntax",
            path = path.display(),
            line = line,
            column = column
        ),
        FileError::NotObject { path, key } if key.is_empty() => t!(
            "settings.agents.connect.file.top_not_object",
            path = path.display()
        ),
        FileError::NotObject { path, key } => t!(
            "settings.agents.connect.file.not_object",
            path = path.display(),
            key = key
        ),
        FileError::NotArray { path, key } => t!(
            "settings.agents.connect.file.not_array",
            path = path.display(),
            key = key
        ),
        FileError::Duplicate { path, key } => t!(
            "settings.agents.connect.file.duplicate",
            path = path.display(),
            key = key
        ),
        FileError::Unsafe(path) => {
            t!("settings.agents.connect.file.unsafe", path = path.display())
        }
        FileError::Changed(path) => {
            t!(
                "settings.agents.connect.file.changed",
                path = path.display()
            )
        }
        FileError::Unwritable { path, reason } => t!(
            "settings.agents.connect.file.unwritable",
            path = path.display(),
            reason = reason
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    /// Seconds after an arbitrary start.
    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
    }

    /// The entry was written at 100 s.
    const WRITTEN: u64 = 100;

    #[test]
    fn not_running_needs_no_restart_whatever_else_is_known() {
        for written in [None, Some(at(WRITTEN))] {
            for heard in [None, Some(at(50)), Some(at(150))] {
                assert!(!needs_restart(Some(Running::No), written, heard));
            }
        }
    }

    #[test]
    fn a_start_after_the_write_needs_none_and_one_before_or_at_it_does() {
        let written = Some(at(WRITTEN));
        let started = |seconds| Some(Running::Since(at(seconds)));
        assert!(!needs_restart(started(WRITTEN + 1), written, None));
        assert!(!needs_restart(started(WRITTEN + 3600), written, None));
        assert!(needs_restart(started(WRITTEN - 1), written, None));
        assert!(needs_restart(started(0), written, None), "long before");
        assert!(
            needs_restart(started(WRITTEN), written, None),
            "the same instant"
        );
        assert!(
            needs_restart(started(WRITTEN - 1), written, Some(at(WRITTEN + 5))),
            "a known start outranks a call"
        );
    }

    #[test]
    fn without_a_start_time_the_first_call_after_the_write_settles_it() {
        let written = Some(at(WRITTEN));
        for running in [Some(Running::Unknown), None] {
            assert!(
                needs_restart(running, written, None),
                "{running:?}: no call yet"
            );
            assert!(
                needs_restart(running, written, Some(at(WRITTEN - 1))),
                "{running:?}: a call before the write"
            );
            assert!(needs_restart(running, written, Some(at(WRITTEN))));
            assert!(!needs_restart(running, written, Some(at(WRITTEN + 1))));
        }
        let start = Some(Running::Since(at(WRITTEN + 1)));
        assert!(
            needs_restart(start, None, None),
            "no write time: the start tells nothing"
        );
        assert!(!needs_restart(start, None, Some(at(1))), "any call then");
        assert!(!needs_restart(Some(Running::Unknown), None, Some(at(1))));
    }

    /// Claude Desktop after `action` ended at `WRITTEN`, its process `running`, `heard` last.
    fn desktop(action: Action, running: Option<Running>, heard: Option<SystemTime>) -> AgentState {
        AgentState {
            detection: Some(Detection {
                id: AgentId::ClaudeDesktop,
                installed: true,
                program: None,
                config: Some("/home/u/claude_desktop_config.json".into()),
                chatgpt_app: false,
            }),
            status: Some(Ok(Status::Connected)),
            outcome: Some(Ok(action)),
            ended: Some(at(WRITTEN)),
            running,
            heard,
            ..AgentState::new(AgentId::ClaudeDesktop)
        }
    }

    #[test]
    fn the_row_asks_for_a_restart_after_connect_and_update_alike() {
        let note = |state: &AgentState| row(state, Os::Mac, "/bin/toolcrab").note;
        let restart = Some("Restart Claude Desktop to load it.".to_string());
        let unknown = Some(Running::Unknown);
        for action in [Action::Connect, Action::Update] {
            let before = Some(Running::Since(at(WRITTEN - 60)));
            let after = Some(Running::Since(at(WRITTEN + 60)));
            assert_eq!(note(&desktop(action, before, None)), restart, "{action:?}");
            assert_eq!(note(&desktop(action, after, None)), None, "{action:?}");
            assert_eq!(note(&desktop(action, Some(Running::No), None)), None);
            assert_eq!(note(&desktop(action, unknown, None)), restart);
            let called = Some(at(WRITTEN + 5));
            assert_eq!(
                note(&desktop(action, unknown, called)),
                None,
                "it called since"
            );
        }
        assert!(!desktop(Action::Disconnect, unknown, None).asks_restart());
        let mut code = desktop(Action::Connect, unknown, None);
        code.id = AgentId::ClaudeCode;
        assert!(!code.asks_restart(), "an agent with a CLI loads it itself");
    }
}
