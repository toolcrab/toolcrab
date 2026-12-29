//! The rows of the Agents page's "Connect agents" group as plain data: what the page knows of an
//! agent goes in, its status word, button, note and the text "Show what will change" shows come
//! out, and its permission ([`permission_row`]) with what Connect and Disconnect store
//! ([`before_run`], [`after_run`]), and the calls waiting for "Allow once" ([`once_row`]). No GPUI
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
use crate::agents::connect::{
    self, Error, OpencodeAdd, Plan, Problem, Reason, RunError, Running, Seen, Server, Status,
};
use crate::agents::detect::Detection;
use crate::agents::once::{Request, Rule};
use crate::agents::permission;
use crate::agents::status_bridge::{self, Bridge};
use crate::agents::{AgentId, Os, Route};

/// What a row's button asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Connect,
    /// Connect again over an entry with another command or other arguments.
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
    /// How OpenCode adds the server, else why it cannot, as [`connect::check`] told it with
    /// `status`.
    pub add: Option<Result<OpencodeAdd, Error>>,
    /// The operation running now.
    pub working: Option<Action>,
    /// How the last operation ended, until the next one or a refresh.
    pub outcome: Option<Result<Action, Error>>,
    /// Why the last Disconnect could not read or remove Claude Code's usage bridge, until the next
    /// operation, a refresh or a read that finds no bridge.
    pub left: Option<FileError>,
    /// When the last operation ended: a Connect or Update had written the entry by then.
    pub ended: Option<SystemTime>,
    /// Whether Claude Desktop and its Toolcrab server run; `None` for the other agents, before
    /// the first read and when the process list cannot be read.
    pub seen: Option<Seen>,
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
            add: None,
            working: None,
            outcome: None,
            left: None,
            ended: None,
            seen: None,
            heard: None,
        }
    }

    /// Before a new check: nothing known again but this run's calls (`heard`), which a check
    /// cannot see.
    pub fn refreshed(&self) -> Self {
        Self {
            heard: self.heard,
            ..Self::new(self.id)
        }
    }

    /// Installed per a finished detection.
    pub fn installed(&self) -> bool {
        self.detection
            .as_ref()
            .is_some_and(|detection| detection.installed)
    }

    /// Whether the row asks to restart the agent to load its entry (only Claude Desktop, which
    /// reads its config file at start), per [`needs_restart`].
    pub fn asks_restart(&self) -> bool {
        self.id.agent().route == Route::ConfigMerge
            && matches!(self.status, Some(Ok(Status::Connected | Status::Stale)))
            && needs_restart(self.seen, self.written(), self.heard)
    }

    /// When this run's last Connect or Update wrote the entry.
    fn written(&self) -> Option<SystemTime> {
        self.ended
            .filter(|_| matches!(self.outcome, Some(Ok(Action::Connect | Action::Update))))
    }

    /// What the row offers, as [`offered`]; nothing that adds the server when OpenCode cannot.
    fn offered(&self) -> (Option<Action>, bool) {
        let Some(Ok(status)) = &self.status else {
            return (None, false);
        };
        let (button, disconnect) = offered(status);
        match self.add {
            Some(Err(_)) => (disconnect.then_some(Action::Disconnect), false),
            _ => (button, disconnect),
        }
    }

    /// The program whose server loads the entry: Toolcrab's own `cli` for a current entry,
    /// any for a [`Status::Stale`] one.
    pub fn server_program<'a>(&self, cli: &'a Path) -> Option<&'a Path> {
        (self.status != Some(Ok(Status::Stale))).then_some(cli)
    }

    /// Detection, a status check or an operation is running for it.
    pub fn busy(&self) -> bool {
        self.detection.is_none()
            || self.working.is_some()
            || (self.installed() && self.status.is_none())
    }
}

/// Whether Claude Desktop, as its processes were `seen`, has still to be restarted to load its
/// entry: not when it does not run (it loads the entry at start) or its Toolcrab server runs;
/// when it runs without one. When the server's arguments could not be read, when it started
/// before this run's Connect or Update wrote the entry (at `written`). Without a process list
/// only after this run's write and until a call since (`heard`, the newest call).
pub fn needs_restart(
    seen: Option<Seen>,
    written: Option<SystemTime>,
    heard: Option<SystemTime>,
) -> bool {
    let unheard = written.is_some_and(|written| !heard.is_some_and(|heard| heard > written));
    let Some(seen) = seen else {
        return unheard;
    };
    match (seen.app, seen.server) {
        (Running::No, _) | (_, Server::Found) => false,
        (_, Server::Missing) => true,
        (Running::Since(start), Server::Unreadable) => {
            written.is_some_and(|written| start <= written)
        }
        (Running::Unknown, Server::Unreadable) => unheard,
    }
}

/// What a row offers for `status`: its button, and whether Disconnect stands beside it. Every
/// registered entry can be disconnected.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn offered(status: &Status) -> (Option<Action>, bool) {
    match status {
        Status::NotConnected => (Some(Action::Connect), false),
        Status::Connected | Status::Blocked(_) => (Some(Action::Disconnect), false),
        Status::Stale => (Some(Action::Update), true),
        Status::Disabled => (Some(Action::Connect), true),
        Status::Unknown(_) => (None, false),
    }
}

/// One row as shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub status: String,
    /// The button at the row's edge and whether it can be pressed now.
    pub button: Option<(Action, bool)>,
    /// Whether the Disconnect beside a `button` for something else can be pressed now; `None`
    /// without one.
    pub disconnect: Option<bool>,
    /// The last operation's error or what to do after it, else why the status is unknown.
    pub note: Option<String>,
    pub preview: Option<Preview>,
}

/// What Connect will do, shown without doing it.
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    /// The command line or the config entry, for copying; `None` when there is none, and `place`
    /// tells the whole change.
    pub text: Option<String>,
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
        disconnect: None,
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
    let plan = match &state.status {
        Some(Ok(status)) => connect::plan(detection.id, status),
        _ => None,
    };
    let opencode = state
        .add
        .as_ref()
        .and_then(|add| add.as_ref().ok())
        .copied();
    row.preview = preview(detection, os, cli, plan, opencode);
    row.note = match &state.outcome {
        Some(Err(error)) => Some(error_text(error)),
        _ if let Some(error) = &state.left => Some(t!(
            "settings.agents.bridge.left",
            reason = bridge_removal_text(error)
        )),
        _ if state.working.is_none() && state.asks_restart() => Some(t!(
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
        let (button, disconnect) = state.offered();
        row.button = Some((button.filter(|_| disconnect).unwrap_or(action), false));
        row.disconnect = disconnect.then_some(false);
        return row;
    }
    row.status = match &state.status {
        None => return row,
        Some(Ok(Status::NotConnected)) => t!("settings.agents.connect.not_connected"),
        Some(Ok(Status::Connected)) => t!("settings.agents.connect.connected"),
        Some(Ok(Status::Stale)) => t!("settings.agents.connect.stale"),
        Some(Ok(status @ (Status::Disabled | Status::Blocked(_)))) => {
            if let Status::Blocked(reason) = status {
                row.note.get_or_insert_with(|| blocked_text(reason));
            }
            t!(
                "settings.agents.connect.turned_off",
                name = state.id.agent().name
            )
        }
        Some(Ok(Status::Unknown(reason))) => {
            row.note.get_or_insert_with(|| reason_text(reason));
            t!("settings.agents.connect.unknown")
        }
        Some(Err(error)) => {
            row.note.get_or_insert_with(|| error_text(error));
            t!("settings.agents.connect.unknown")
        }
    };
    if let Some(Err(error)) = &state.add {
        row.note.get_or_insert_with(|| error_text(error));
    }
    let (button, disconnect) = state.offered();
    row.button = button.map(|action| (action, true));
    row.disconnect = disconnect.then_some(true);
    row
}

/// What Connect or Update also changes in Claude Code's `settings.json` for its usage (the
/// status line and hooks, [`status_bridge::preview`]): for Claude Code while it offers Connect, or
/// Update with a [`Bridge::Stale`] bridge, and the press touches the bridge (`with_bridge`), else
/// `None`.
pub fn connect_bridge(
    state: &AgentState,
    os: Os,
    cli: &str,
    with_bridge: bool,
    bridge: Option<Bridge>,
) -> Option<String> {
    let touched = match state.status {
        Some(Ok(Status::NotConnected)) => true,
        Some(Ok(Status::Stale)) => bridge == Some(Bridge::Stale),
        _ => false,
    };
    (with_bridge && state.id == AgentId::ClaudeCode && touched)
        .then(|| status_bridge::preview(os, cli))
}

/// What Connect does for the detected agent: the CLI's command line, or Claude Desktop's entry.
/// A [`Plan::Replace`] of the CLI routes first removes the old entry: its command line before, or
/// for OpenCode (which removes by editing its file) a sentence naming the file. A [`Plan::TurnOn`]
/// is only a sentence naming the file. Without a `plan` it is what adding the entry takes. `None`
/// for an OpenCode whose form of the add (`opencode`) is not known, when it takes one.
fn preview(
    detection: &Detection,
    os: Os,
    cli: &str,
    plan: Option<Plan>,
    opencode: Option<OpencodeAdd>,
) -> Option<Preview> {
    let agent = detection.id.agent();
    let place = |key: &str| {
        detection
            .config
            .as_ref()
            .map(|path| t!(key, path = path.display()))
    };
    if plan == Some(Plan::TurnOn) {
        return Some(Preview {
            text: None,
            place: place(key!("settings.agents.connect.turns_on")),
        });
    }
    let replaces = plan == Some(Plan::Replace);
    let program = detection.program.as_ref().map_or_else(
        || OsString::from(agent.program.unwrap_or_default()),
        |found| found.path.clone().into_os_string(),
    );
    let line = |args: Vec<OsString>| command_line(os, &program, &args);
    if agent.route == Route::ConfigMerge {
        return Some(Preview {
            text: Some(config_file::desktop_entry(cli)),
            place: place(key!("settings.agents.connect.entry_in")),
        });
    }
    let add = connect::add_args(detection.id, opencode, Path::new(cli)).map(line)?;
    let remove = connect::remove_args(detection.id, Path::new(cli))
        .filter(|_| replaces)
        .map(line);
    Some(Preview {
        text: Some(match remove {
            Some(remove) => format!("{remove}\n{add}"),
            None => add,
        }),
        place: match agent.route {
            Route::CliAddFileRemove if replaces => {
                place(key!("settings.agents.connect.removes_then_command"))
            }
            Route::CliAddFileRemove => place(key!("settings.agents.connect.command_writes")),
            Route::Cli | Route::ConfigMerge => None,
        },
    })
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
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn error_text(error: &Error) -> String {
    match error {
        Error::NotInstalled => t!("settings.agents.connect.error.not_installed"),
        Error::CliUnknown => t!("settings.agents.connect.error.cli_unknown"),
        Error::Run(error) => run_text(error),
        Error::File(error) => file_text(error),
        Error::Removal(error) => removal_text(error),
        Error::Bridge(error) => bridge_removal_text(error),
        Error::EntryLeft(path) => t!(
            "settings.agents.connect.error.entry_left",
            path = path.display()
        ),
        Error::MayBeLeft(path) => t!(
            "settings.agents.connect.error.may_be_left",
            path = path.display()
        ),
        Error::Blocked(reason) => blocked_text(reason),
        Error::NotConfirmed { status, said } => {
            let text = match status {
                Status::Disabled => t!("settings.agents.connect.error.still_off"),
                _ => t!("settings.agents.connect.error.not_confirmed"),
            };
            with_excerpt(text, said)
        }
        Error::NotRemoved => t!("settings.agents.connect.error.not_removed"),
    }
}

/// That the agent keeps the entry off, with its own `reason`.
fn blocked_text(reason: &str) -> String {
    t!("settings.agents.connect.error.blocked", reason = reason)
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
        Problem::TooOld { needs } => (
            t!(
                "settings.agents.connect.error.too_old",
                program = program,
                version = needs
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
    with_excerpt(text, stderr)
}

/// `text`, then what the agent's CLI said, when it said anything.
fn with_excerpt(text: String, said: &str) -> String {
    if said.is_empty() {
        text
    } else {
        format!("{text} {said}")
    }
}

/// A config file that was not read or changed by a check or a Connect, with what to do; names the
/// file, never its content.
pub fn file_text(error: &FileError) -> String {
    let reason = file_reason(error);
    match error {
        FileError::NotUtf8(_)
        | FileError::Syntax { .. }
        | FileError::NotObject { .. }
        | FileError::NotArray { .. }
        | FileError::Duplicate { .. }
        | FileError::Unsafe(_) => {
            format!(
                "{reason} {}",
                t!("settings.agents.connect.file.connect_by_hand")
            )
        }
        FileError::NoPath
        | FileError::NoFolder(_)
        | FileError::Unreadable { .. }
        | FileError::Changed(_)
        | FileError::Unwritable { .. } => reason,
    }
}

/// [`file_text`] for a failed removal of the MCP entry: it says what to delete by hand.
pub fn removal_text(error: &FileError) -> String {
    with_removal(error, t!("settings.agents.connect.file.remove_by_hand"))
}

/// [`file_text`] for a failed removal of Claude Code's usage bridge: it says what to delete by hand.
pub fn bridge_removal_text(error: &FileError) -> String {
    with_removal(error, t!("settings.agents.connect.file.bridge_by_hand"))
}

fn with_removal(error: &FileError, by_hand: String) -> String {
    let reason = file_reason(error);
    match error {
        FileError::NoPath | FileError::NoFolder(_) | FileError::Changed(_) => reason,
        _ => format!("{reason} {by_hand}"),
    }
}

/// Why a config file was not read or changed, as one or two sentences without a way to finish by
/// hand; names the file, never its content.
pub fn file_reason(error: &FileError) -> String {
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

    fn seen(app: Running, server: Server) -> Option<Seen> {
        Some(Seen { app, server })
    }

    fn since(seconds: u64) -> Running {
        Running::Since(at(seconds))
    }

    /// Every way the write and the calls may have gone: none in this run, before and after.
    fn histories() -> Vec<(Option<SystemTime>, Option<SystemTime>)> {
        let written = [None, Some(at(WRITTEN))];
        let heard = [None, Some(at(WRITTEN - 1)), Some(at(WRITTEN + 1))];
        written
            .into_iter()
            .flat_map(|written| heard.map(|heard| (written, heard)))
            .collect()
    }

    #[test]
    fn without_claude_desktop_nothing_asks_for_a_restart() {
        for server in [Server::Found, Server::Missing, Server::Unreadable] {
            for (written, heard) in histories() {
                assert!(!needs_restart(seen(Running::No, server), written, heard));
            }
        }
    }

    #[test]
    fn its_server_running_settles_it_whatever_else_is_known() {
        for app in [since(WRITTEN - 60), since(WRITTEN + 60), Running::Unknown] {
            for (written, heard) in histories() {
                assert!(!needs_restart(seen(app, Server::Found), written, heard));
            }
        }
    }

    #[test]
    fn claude_desktop_without_its_server_asks_also_after_toolcrab_restarted() {
        for app in [since(WRITTEN - 60), since(WRITTEN + 60), Running::Unknown] {
            for (written, heard) in histories() {
                assert!(
                    needs_restart(seen(app, Server::Missing), written, heard),
                    "{app:?} {written:?} {heard:?}"
                );
            }
        }
    }

    #[test]
    fn unreadable_arguments_fall_back_to_the_start_time() {
        let written = Some(at(WRITTEN));
        let unreadable = |app| seen(app, Server::Unreadable);
        assert!(needs_restart(unreadable(since(WRITTEN - 1)), written, None));
        assert!(
            needs_restart(unreadable(since(WRITTEN)), written, None),
            "same instant"
        );
        assert!(!needs_restart(
            unreadable(since(WRITTEN + 1)),
            written,
            None
        ));
        assert!(
            !needs_restart(unreadable(since(0)), None, None),
            "no write in this run: nothing to compare"
        );
        assert!(needs_restart(unreadable(Running::Unknown), written, None));
        assert!(!needs_restart(
            unreadable(Running::Unknown),
            written,
            Some(at(WRITTEN + 1))
        ));
    }

    #[test]
    fn without_a_process_list_only_this_run_s_write_asks_until_a_call() {
        assert!(!needs_restart(None, None, None), "no Connect in this run");
        assert!(!needs_restart(None, None, Some(at(1))));
        let written = Some(at(WRITTEN));
        assert!(needs_restart(None, written, None));
        assert!(
            needs_restart(None, written, Some(at(WRITTEN - 1))),
            "a call before"
        );
        assert!(
            needs_restart(None, written, Some(at(WRITTEN))),
            "the same instant"
        );
        assert!(!needs_restart(None, written, Some(at(WRITTEN + 1))));
    }

    /// Claude Desktop with `status`, its processes `seen`, nothing done in this run.
    fn desktop(status: Status, seen: Option<Seen>) -> AgentState {
        AgentState {
            detection: Some(Detection {
                id: AgentId::ClaudeDesktop,
                installed: true,
                program: None,
                config: Some("/home/u/claude_desktop_config.json".into()),
                chatgpt_app: false,
            }),
            status: Some(Ok(status)),
            seen,
            ..AgentState::new(AgentId::ClaudeDesktop)
        }
    }

    fn note(state: &AgentState) -> Option<String> {
        row(state, Os::Mac, "/bin/toolcrab").note
    }

    #[test]
    fn the_row_asks_for_a_restart_from_the_processes_alone() {
        let restart = Some("Restart Claude Desktop to load it.".to_string());
        let missing = seen(since(1), Server::Missing);
        let found = seen(since(1), Server::Found);
        for status in [Status::Connected, Status::Stale] {
            assert_eq!(
                note(&desktop(status.clone(), missing)),
                restart,
                "{status:?}"
            );
            assert_eq!(note(&desktop(status.clone(), found)), None, "{status:?}");
            assert_eq!(note(&desktop(status.clone(), None)), None, "{status:?}");
        }
        assert_eq!(note(&desktop(Status::NotConnected, missing)), None);

        let mut connected = desktop(Status::Connected, None);
        connected.outcome = Some(Ok(Action::Connect));
        connected.ended = Some(at(WRITTEN));
        assert_eq!(note(&connected), restart, "no list after a Connect");
        connected.heard = Some(at(WRITTEN + 5));
        assert_eq!(note(&connected), None, "it called since");
        connected.outcome = Some(Ok(Action::Disconnect));
        connected.heard = None;
        assert_eq!(note(&connected), None, "a Disconnect wrote no entry");

        let mut failed = desktop(Status::Connected, missing);
        failed.outcome = Some(Err(Error::CliUnknown));
        assert_eq!(
            note(&failed),
            Some("Connecting needs the installed app.".into())
        );
        let mut working = desktop(Status::Connected, missing);
        working.working = Some(Action::Disconnect);
        assert_eq!(note(&working), None, "not while it changes");

        let mut code = desktop(Status::Connected, missing);
        code.id = AgentId::ClaudeCode;
        assert!(!code.asks_restart(), "an agent with a CLI loads it itself");
    }

    #[test]
    fn a_stale_entry_is_loaded_by_any_toolcrab_server() {
        let cli = Path::new("/bin/toolcrab");
        assert_eq!(
            desktop(Status::Connected, None).server_program(cli),
            Some(cli)
        );
        assert_eq!(desktop(Status::Stale, None).server_program(cli), None);
        assert_eq!(
            desktop(Status::NotConnected, None).server_program(cli),
            Some(cli)
        );
    }

    #[test]
    fn an_agent_not_installed_shows_its_status_word() {
        let mut state = AgentState::new(AgentId::Codex);
        state.detection = Some(Detection {
            id: AgentId::Codex,
            installed: false,
            program: None,
            config: None,
            chatgpt_app: false,
        });
        let shown = row(&state, Os::Mac, "/bin/toolcrab");
        assert_eq!(shown.status, "Not installed");
        assert_eq!(
            (shown.button, shown.note, shown.preview),
            (None, None, None)
        );
    }
}
