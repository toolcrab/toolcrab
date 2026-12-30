//! The rows of the Agents page's "Connect agents" group as plain data: what the page knows of an
//! agent goes in, its status word, button, note and the text "Show what will change" shows come
//! out, and its permission ([`permission_row`]) with what Connect and Disconnect store
//! ([`before_run`], [`after_run`]), and the calls waiting for "Allow once" ([`once_row`]). No GPUI
//! and no OS access, so every state and route is tested.

use std::ffi::OsString;
use std::fmt::Display;
use std::path::Path;
use std::time::{Instant, SystemTime};

use toolcrab_clipboard::service::Entry;
use toolcrab_clipboard::ui::apps_logic::kind_label;
use toolcrab_clipboard::ui::row::{RowContent, row as entry_row};
use toolcrab_core::fault::Cause;
use toolcrab_core::setting::{AgentPermission, Decision};
use toolcrab_platform::AppId;
use toolcrab_ui::i18n::text_in;
use toolcrab_ui::settings_page::setting_label;
use toolcrab_ui::{fault, i18n, key, t};

use crate::agents::config_file::{self, FileError, Unwritten};
use crate::agents::connect::{
    self, Error, OpencodeAdd, Plan, Problem, Reason, RunError, Running, Said, Scope, Seen, Server,
    Status,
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
    /// The scope Update replaces Claude Code's entry in, as [`connect::check`] told it with `status`.
    pub scope: Option<Scope>,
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
            scope: None,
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
    row.preview = preview(detection, os, cli, plan, opencode, state.scope);
    row.note = match &state.outcome {
        Some(Err(error)) => Some(error_note(state.id, error)),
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
                row.note.get_or_insert_with(|| {
                    let said = Said {
                        agent: state.id,
                        words: reason.clone(),
                    };
                    blocked_text(&i18n::locale(), &said, Reader::Screen)
                });
            }
            t!(
                "settings.agents.connect.turned_off",
                name = state.id.agent().name
            )
        }
        Some(Ok(Status::Unknown(reason))) => {
            row.note
                .get_or_insert_with(|| reason_text(state.id, reason));
            t!("settings.agents.connect.unknown")
        }
        Some(Err(error)) => {
            row.note.get_or_insert_with(|| error_note(state.id, error));
            t!("settings.agents.connect.unknown")
        }
    };
    if let Some(Err(error)) = &state.add {
        row.note.get_or_insert_with(|| error_note(state.id, error));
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
/// for an OpenCode whose form of the add (`opencode`) is not known, when it takes one, and for a
/// [`Plan::Replace`] of Claude Code without the `scope` of its entry.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
fn preview(
    detection: &Detection,
    os: Os,
    cli: &str,
    plan: Option<Plan>,
    opencode: Option<OpencodeAdd>,
    scope: Option<Scope>,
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
    let scope = if replaces && detection.id == AgentId::ClaudeCode {
        scope?
    } else {
        Scope::User
    };
    let add = connect::add_args(detection.id, opencode, scope, Path::new(cli)).map(line)?;
    let remove = connect::remove_args(detection.id, scope, Path::new(cli))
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

/// Who reads a failure.
#[derive(Clone, Copy)]
enum Reader {
    /// The person at the app: a cause in the app's language, no raw detail.
    Screen,
    /// `toolcrab …` in a terminal: English, with the system's own words too.
    Terminal,
}

impl Reader {
    /// The language of every sentence for this reader.
    fn locale(self) -> String {
        match self {
            Reader::Screen => i18n::locale(),
            Reader::Terminal => "en".into(),
        }
    }
}

/// `error` of the agent `id` as a short sentence for its row.
pub fn error_note(id: AgentId, error: &Error) -> String {
    error_for(id.agent().name, error, Reader::Screen)
}

/// [`error_note`] for a terminal, with the raw detail of a run that did not start or end and of a
/// file that was not read or written.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub fn error_text(id: AgentId, error: &Error) -> String {
    error_for(id.agent().name, error, Reader::Terminal)
}

/// `error` of the agent called `name`.
fn error_for(name: &str, error: &Error, reader: Reader) -> String {
    match error {
        Error::NotInstalled => not_installed_text(&reader.locale(), name),
        Error::CliUnknown => text_in(
            &reader.locale(),
            key!("settings.agents.connect.error.cli_unknown"),
            &[],
        ),
        Error::Run(error) => run_text(&reader.locale(), name, error, reader),
        Error::File(error) => file_for(name, error, reader),
        Error::Removal(error) => with_removal(name, error, reader, Leftover::Entry),
        Error::Bridge(error) => bridge_removal_for(error, reader),
        Error::EntryLeft(path) => entry_left_in(&reader.locale(), name, &path.display()),
        Error::MayBeLeft(path) => may_be_left_in(&reader.locale(), name, &path.display()),
        Error::Blocked(said) => blocked_text(&reader.locale(), said, reader),
        Error::NotConfirmed { status, said } => {
            not_confirmed_text(&reader.locale(), status, said, reader)
        }
        Error::NotRemoved => not_removed_text(&reader.locale(), name),
    }
}

/// That the entry of the agent called `name` stays in `path`, as it names no program, and what to
/// delete by hand, in the language `locale`.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn entry_left_in(locale: &str, name: &str, path: &dyn Display) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.error.entry_left"),
        &[("name", &name), ("path", path)],
    )
}

/// That the entry of the agent called `name` may still be in `path`, whose format is not read, and
/// what to delete by hand, in the language `locale`.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn may_be_left_in(locale: &str, name: &str, path: &dyn Display) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.error.may_be_left"),
        &[("name", &name), ("path", path)],
    )
}

/// That the program of the agent called `name` was not found, in the language `locale`.
fn not_installed_text(locale: &str, name: &str) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.error.not_installed"),
        &[("name", &name)],
    )
}

/// That the agent called `name` still has the entry after a removal, in the language `locale`.
fn not_removed_text(locale: &str, name: &str) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.error.not_removed"),
        &[("name", &name)],
    )
}

/// That the agent keeps the entry off, in the language `locale`, with its own reason.
fn blocked_text(locale: &str, said: &Said, reader: Reader) -> String {
    let name = said.agent.agent().name;
    let text = text_in(
        locale,
        key!("settings.agents.connect.error.blocked"),
        &[("name", &name)],
    );
    with_excerpt(locale, text, name, &said.words, reader)
}

/// That the agent reported `status` after an add, in the language `locale`, with its own reason.
fn not_confirmed_text(locale: &str, status: &Status, said: &Said, reader: Reader) -> String {
    let name = said.agent.agent().name;
    let key = match status {
        Status::Disabled => key!("settings.agents.connect.error.still_off"),
        _ => key!("settings.agents.connect.error.not_confirmed"),
    };
    let text = text_in(locale, key, &[("name", &name)]);
    with_excerpt(locale, text, name, &said.words, reader)
}

/// Why the status of the agent `id` is unknown, as a short sentence.
pub fn reason_text(id: AgentId, reason: &Reason) -> String {
    match reason {
        Reason::Run(error) => run_text(&i18n::locale(), id.agent().name, error, Reader::Screen),
        Reason::File(error) => file_for(id.agent().name, error, Reader::Screen),
    }
}

/// A failed vendor CLI run in the language `locale`: the sentence names the program that was run, the
/// quote of its stderr excerpt the agent called `name`. The excerpt is shown, never logged. For a
/// terminal, why a run did not start or end is the raw detail in English.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn run_text(locale: &str, name: &str, error: &RunError, reader: Reader) -> String {
    let program = error
        .program
        .file_name()
        .unwrap_or(error.program.as_os_str())
        .to_string_lossy();
    let named = |key| text_in(locale, key, &[("program", &program)]);
    let not_run = |reason: String| {
        text_in(
            locale,
            key!("settings.agents.connect.error.not_run"),
            &[("program", &program), ("reason", &reason)],
        )
    };
    match (&error.problem, reader) {
        (Problem::NoHome, Reader::Terminal) => {
            format!("{program} did not run: the home folder is unknown.")
        }
        (Problem::NotRun(fault), Reader::Terminal) => {
            format!("{program} did not run: {}.", fault.reason)
        }
        (Problem::NoHome, Reader::Screen) => {
            not_run(named(key!("settings.agents.connect.error.no_home")))
        }
        (Problem::NotRun(fault), Reader::Screen) => match fault.cause {
            Cause::TimedOut => named(key!("settings.agents.connect.error.timed_out")),
            Cause::FileGone => not_run(named(key!("settings.agents.connect.error.program_gone"))),
            Cause::Busy => not_run(named(key!("settings.agents.connect.error.program_busy"))),
            cause @ (Cause::NoPermission | Cause::DiskFull | Cause::Other) => {
                not_run(fault::reason_in(locale, cause))
            }
        },
        (Problem::NotUnderstood, _) => named(key!("settings.agents.connect.error.not_understood")),
        (Problem::TooOld { needs }, _) => text_in(
            locale,
            key!("settings.agents.connect.error.too_old"),
            &[("program", &program), ("version", needs)],
        ),
        (Problem::Failed { code, stderr }, _) => {
            let failed = match code {
                Some(code) => text_in(
                    locale,
                    key!("settings.agents.connect.error.failed"),
                    &[("program", &program), ("code", code)],
                ),
                None => named(key!("settings.agents.connect.error.signal")),
            };
            with_excerpt(locale, failed, name, stderr, reader)
        }
    }
}

/// `text`, then what the agent's CLI `said`, when it said anything, whole and unchanged: on a screen
/// as a quote of `speaker`; bare in a terminal.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn with_excerpt(locale: &str, text: String, speaker: &str, said: &str, reader: Reader) -> String {
    if said.is_empty() {
        return text;
    }
    match reader {
        Reader::Terminal => format!("{text} {said}"),
        Reader::Screen => format!("{text} {}", quote_in(locale, speaker, said)),
    }
}

/// What the agent called `speaker` `said`, as a marked quote in the language `locale`. For a screen
/// only, never for the log.
pub fn quote_in(locale: &str, speaker: &str, said: &str) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.error.said"),
        &[("program", &speaker), ("said", &said)],
    )
}

/// A file of Claude Code that was not read or changed by a check or an install of its usage bridge,
/// with what to do; names the file, never its content.
pub fn file_text(error: &FileError) -> String {
    file_for(bridge_agent(), error, Reader::Screen)
}

/// The display name of the only agent with a usage bridge.
fn bridge_agent() -> &'static str {
    AgentId::ClaudeCode.agent().name
}

/// A config file of the agent called `name` that was not read or changed by a check or a Connect,
/// with what to do; names the file, never its content.
fn file_for(name: &str, error: &FileError, reader: Reader) -> String {
    let reason = file_reason_of(name, error, reader);
    match error {
        FileError::NotUtf8(_)
        | FileError::Syntax { .. }
        | FileError::NotObject { .. }
        | FileError::NotArray { .. }
        | FileError::Duplicate { .. }
        | FileError::Unsafe(_) => {
            let by_hand = text_in(
                &reader.locale(),
                key!("settings.agents.connect.file.connect_by_hand"),
                &[],
            );
            format!("{reason} {by_hand}")
        }
        FileError::NoPath
        | FileError::NoFolder(_)
        | FileError::Unreadable { .. }
        | FileError::Changed(_)
        | FileError::Unwritable { .. } => reason,
    }
}

/// [`file_text`] for a failed removal of Claude Code's usage bridge: it says what to delete by hand.
pub fn bridge_removal_text(error: &FileError) -> String {
    bridge_removal_for(error, Reader::Screen)
}

fn bridge_removal_for(error: &FileError, reader: Reader) -> String {
    with_removal(bridge_agent(), error, reader, Leftover::Bridge)
}

/// What a failed removal may have left in the agent's file.
#[derive(Clone, Copy)]
enum Leftover {
    Entry,
    Bridge,
}

/// The text of `error`, then what to delete by hand from the file of the agent called `name`.
fn with_removal(name: &str, error: &FileError, reader: Reader, leftover: Leftover) -> String {
    let reason = file_reason_of(name, error, reader);
    let says_try_again = match error {
        FileError::NoPath | FileError::NoFolder(_) | FileError::Changed(_) => return reason,
        FileError::Unreadable { .. } | FileError::Unwritable { .. } => {
            matches!(reader, Reader::Screen)
        }
        _ => false,
    };
    let by_hand = by_hand_in(&reader.locale(), name, leftover, says_try_again);
    format!("{reason} {by_hand}")
}

/// What to delete by hand from the file of the agent called `name` after a failed removal, in the
/// language `locale`: as the other way out when the text before it `says_try_again`, else after
/// "fix this and try again".
fn by_hand_in(locale: &str, name: &str, leftover: Leftover, says_try_again: bool) -> String {
    let key = match (leftover, says_try_again) {
        (Leftover::Entry, false) => key!("settings.agents.connect.file.remove_by_hand"),
        (Leftover::Entry, true) => key!("settings.agents.connect.file.or_remove_by_hand"),
        (Leftover::Bridge, false) => key!("settings.agents.connect.file.bridge_by_hand"),
        (Leftover::Bridge, true) => key!("settings.agents.connect.file.or_bridge_by_hand"),
    };
    text_in(locale, key, &[("name", &name)])
}

/// That the config folder `dir` of the agent called `name` is not there and what to do, in the
/// language `locale`.
fn no_folder_in(locale: &str, name: &str, dir: &Path) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.file.no_folder"),
        &[("name", &name), ("path", &dir.display())],
    )
}

/// That `path` was not read, why and what to do, in the language `locale`.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn unreadable_in(locale: &str, path: &Path, cause: Cause) -> String {
    text_in(
        locale,
        key!("settings.agents.connect.file.unreadable"),
        &[
            ("path", &path.display()),
            ("reason", &fault::reason_in(locale, cause)),
        ],
    )
}

/// That `path` was not written, why and what to do, in the language `locale`.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn unwritable_in(locale: &str, path: &Path, why: &Unwritten) -> String {
    let reason = match why {
        Unwritten::ReadOnly => text_in(locale, key!("settings.agents.connect.file.read_only"), &[]),
        Unwritten::Failed(fault) => fault::reason_in(locale, fault.cause),
    };
    text_in(
        locale,
        key!("settings.agents.connect.file.unwritable"),
        &[("path", &path.display()), ("reason", &reason)],
    )
}

/// Why a config file was not read or changed, for a terminal: one or two sentences with the raw
/// detail, without a way to finish by hand; names the file, never its content.
pub fn file_reason(error: &FileError) -> String {
    let reader = FileReader::Agents {
        name: None,
        reader: Reader::Terminal,
    };
    file_reason_for(error, reader)
}

/// Why a config file of the agent called `name` was not read or changed.
fn file_reason_of(name: &str, error: &FileError, reader: Reader) -> String {
    let name = Some(name);
    file_reason_for(error, FileReader::Agents { name, reader })
}

/// Why a config file was not read or changed, for the result window of the removal watcher: one or
/// two sentences that never offer a second try; names the file, never its content.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn file_reason_in_watcher(error: &FileError, words: WatcherWords) -> String {
    file_reason_for(error, FileReader::Watcher(words))
}

/// How the result window of the removal watcher writes.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Clone, Copy)]
pub struct WatcherWords<'a> {
    pub locale: &'a str,
    /// A path for the screen.
    pub shown: fn(&Path) -> String,
    /// A cause in the language given, as a sentence of its own.
    pub cause: fn(&str, Cause) -> String,
}

/// Who reads why a config file was not read or changed.
#[derive(Clone, Copy)]
enum FileReader<'a> {
    /// The agent called `name`, when it is known, is the one to start for a folder that is not
    /// there.
    Agents {
        name: Option<&'a str>,
        reader: Reader,
    },
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Watcher(WatcherWords<'a>),
}

/// Why a config file was not read or changed: the sentence of each [`FileError`] for each reader.
fn file_reason_for(error: &FileError, reader: FileReader) -> String {
    let (locale, shown): (String, fn(&Path) -> String) = match reader {
        FileReader::Agents { reader, .. } => (reader.locale(), |path| path.display().to_string()),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        FileReader::Watcher(words) => (words.locale.into(), words.shown),
    };
    let locale = &locale;
    let text = |key, args: &[(&str, &dyn Display)]| text_in(locale, key, args);
    let with_path = |key, path: &Path| text(key, &[("path", &shown(path))]);
    let with_key =
        |key, path: &Path, at: &String| text(key, &[("path", &shown(path)), ("key", at)]);
    match error {
        FileError::NoPath => text(key!("settings.agents.connect.file.no_path"), &[]),
        FileError::NoFolder(dir) => match reader {
            FileReader::Agents {
                name: Some(name), ..
            } => no_folder_in(locale, name, dir),
            FileReader::Agents { name: None, .. } => {
                with_path(key!("removal_result.no_folder"), dir)
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            FileReader::Watcher(_) => with_path(key!("removal_result.no_folder"), dir),
        },
        FileError::Unreadable { path, fault } => match reader {
            FileReader::Agents {
                reader: Reader::Screen,
                ..
            } => unreadable_in(locale, path, fault.cause),
            FileReader::Agents {
                reader: Reader::Terminal,
                ..
            } => format!(
                "Cannot read {}: {}. Check its permissions.",
                path.display(),
                fault.reason
            ),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            FileReader::Watcher(words) => {
                let unreadable = with_path(key!("removal_result.unreadable"), path);
                format!("{unreadable} {}", (words.cause)(locale, fault.cause))
            }
        },
        FileError::NotUtf8(path) => with_path(key!("settings.agents.connect.file.not_utf8"), path),
        FileError::Syntax { path, line, column } => text(
            key!("settings.agents.connect.file.syntax"),
            &[("path", &shown(path)), ("line", line), ("column", column)],
        ),
        FileError::NotObject { path, key } if key.is_empty() => {
            with_path(key!("settings.agents.connect.file.top_not_object"), path)
        }
        FileError::NotObject { path, key } => {
            with_key(key!("settings.agents.connect.file.not_object"), path, key)
        }
        FileError::NotArray { path, key } => {
            with_key(key!("settings.agents.connect.file.not_array"), path, key)
        }
        FileError::Duplicate { path, key } => {
            with_key(key!("settings.agents.connect.file.duplicate"), path, key)
        }
        FileError::Unsafe(path) => with_path(key!("settings.agents.connect.file.unsafe"), path),
        FileError::Changed(path) => {
            let key = match reader {
                FileReader::Agents { .. } => key!("settings.agents.connect.file.changed"),
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                FileReader::Watcher(_) => key!("removal_result.changed"),
            };
            with_path(key, path)
        }
        FileError::Unwritable { path, why } => match reader {
            FileReader::Agents {
                reader: Reader::Screen,
                ..
            } => unwritable_in(locale, path, why),
            FileReader::Agents {
                reader: Reader::Terminal,
                ..
            } => format!(
                "Cannot write {}: {}. Check its permissions.",
                path.display(),
                why.detail()
            ),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            FileReader::Watcher(words) => {
                let unwritable = with_path(key!("removal_result.unwritable"), path);
                let why = match why {
                    Unwritten::ReadOnly => text(key!("removal_result.read_only"), &[]),
                    Unwritten::Failed(fault) => (words.cause)(locale, fault.cause),
                };
                format!("{unwritable} {why}")
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::agents::AGENTS;
    use toolcrab_core::fault::Fault;

    #[test]
    fn a_config_file_failure_says_each_cause_in_each_language() {
        let path = Path::new("/home/me/c.json");
        let raw = "raw (os error 13)";
        let failed = |cause| {
            Unwritten::Failed(Fault {
                cause,
                reason: raw.into(),
            })
        };
        let texts_in = |code: &str| -> Vec<String> {
            let read = Cause::ALL.map(|cause| unreadable_in(code, path, cause));
            let write = Cause::ALL.map(|cause| unwritable_in(code, path, &failed(cause)));
            let read_only = unwritable_in(code, path, &Unwritten::ReadOnly);
            read.into_iter().chain(write).chain([read_only]).collect()
        };
        let english = texts_in("en");
        for language in i18n::LANGUAGES {
            let code = language.code;
            let texts = texts_in(code);
            for (n, cause) in Cause::ALL.into_iter().enumerate() {
                let reason = fault::reason_in(code, cause);
                assert!(texts[n].ends_with(&reason), "{code}: {}", texts[n]);
                let write = &texts[Cause::ALL.len() + n];
                assert!(write.ends_with(&reason), "{code}: {write}");
            }
            for (n, text) in texts.iter().enumerate() {
                assert!(text.contains("/home/me/c.json"), "{code}: {text}");
                assert!(text.ends_with(['.', '。']), "{code}: {text}");
                assert!(!text.contains("%{"), "{code}: {text}");
                assert!(!text.contains("settings.agents"), "{code}: {text}");
                assert!(!text.contains("os error"), "{code}: {text}");
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != english[n],
                    "{text} untranslated in {code}"
                );
            }
        }
    }

    fn run_error(problem: Problem) -> RunError {
        RunError {
            program: "/opt/bin/codex".into(),
            problem,
        }
    }

    #[test]
    fn a_run_that_did_not_start_or_end_says_each_cause_in_each_language() {
        let not_run = Cause::ALL.map(|cause| {
            Problem::NotRun(Fault {
                cause,
                reason: "raw (os error 13)".into(),
            })
        });
        let problems: Vec<Problem> = not_run.into_iter().chain([Problem::NoHome]).collect();
        let texts_in = |code: &str, reader| -> Vec<String> {
            let text =
                |problem: &Problem| run_text(code, "Codex", &run_error(problem.clone()), reader);
            problems.iter().map(text).collect()
        };
        let english = texts_in("en", Reader::Screen);
        for language in i18n::LANGUAGES {
            let code = language.code;
            let texts = texts_in(code, Reader::Screen);
            for (n, text) in texts.iter().enumerate() {
                let problem = &problems[n];
                assert!(text.contains("codex"), "{code}: {text}");
                assert!(text.ends_with(['.', '。']), "{code}: {text}");
                assert!(!text.contains(".."), "{code}: {text}");
                assert!(!text.contains("%{"), "{code}: {text}");
                assert!(!text.contains("settings.agents"), "{code}: {text}");
                assert!(!text.contains("raw"), "{code}: {text}");
                assert!(!text.contains("os error"), "{code}: {text}");
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != english[n],
                    "{text} untranslated in {code}"
                );
                let Problem::NotRun(fault) = problem else {
                    continue;
                };
                assert_eq!(
                    text.ends_with(&fault::reason_in(code, fault.cause)),
                    matches!(
                        fault.cause,
                        Cause::NoPermission | Cause::DiskFull | Cause::Other
                    ),
                    "{code}: {text}"
                );
            }
        }
    }

    #[test]
    fn what_an_agent_said_is_a_marked_quote_byte_for_byte_after_the_sentence_in_each_language() {
        let long = format!("{}…", "word ".repeat(60).trim_end());
        for language in i18n::LANGUAGES {
            let code = language.code;
            let (open, close) = match code {
                "de" => ("„", "“"),
                "fr-CA" => ("«\u{a0}", "\u{a0}»"),
                "fr-FR" => ("«\u{202f}", "\u{202f}»"),
                "ja" => ("「", "」"),
                "ru" | "uk" => ("«", "»"),
                _ => ("“", "”"),
            };
            let failed = |exit: Option<i32>, said: &str, reader| {
                let stderr = said.into();
                run_text(
                    code,
                    "Codex",
                    &run_error(Problem::Failed { code: exit, stderr }),
                    reader,
                )
            };
            let hermes = |words: &str| Said {
                agent: AgentId::Hermes,
                words: words.into(),
            };
            let exits = |said: &str, reader| {
                let refused =
                    |status: Status| not_confirmed_text(code, &status, &hermes(said), reader);
                [
                    (failed(Some(3), said, reader), "Codex"),
                    (failed(Some(-1), said, reader), "Codex"),
                    (failed(None, said, reader), "Codex"),
                    (blocked_text(code, &hermes(said), reader), "Hermes Agent"),
                    (refused(Status::Disabled), "Hermes Agent"),
                    (refused(Status::NotConnected), "Hermes Agent"),
                ]
            };
            let alone = exits("", Reader::Screen);
            for (sentence, _) in &alone {
                assert!(sentence.ends_with(['.', '。']), "{code}: {sentence}");
                assert!(!sentence.contains(open), "{sentence}: no empty quote");
                assert!(!sentence.contains("%{"), "{code}: {sentence}");
            }
            for said in [
                "bad config",
                "two\nlines",
                "a \"b\" “c” «d»\t%{program} %{code} %{said} $1 \\n é 日本",
                ".",
                &long,
            ] {
                for ((sentence, _), (whole, names)) in alone.iter().zip(exits(said, Reader::Screen))
                {
                    let rest = whole.strip_prefix(sentence.as_str()).unwrap_or_else(|| {
                        panic!("{code}: {whole} does not start with {sentence}")
                    });
                    let quote = format!("{open}{said}{close}");
                    let lead = rest
                        .strip_suffix(&quote)
                        .unwrap_or_else(|| panic!("{code}: {whole} does not end with {quote}"));
                    assert!(!lead.trim().is_empty(), "{code}: {whole}");
                    assert!(lead.contains(names), "{code}: {whole}");
                    assert!(!lead.contains("settings.agents"), "{code}: {whole}");
                    assert!(
                        code == "en" || !lead.contains(" said:"),
                        "{whole} untranslated in {code}"
                    );
                }
                for ((sentence, _), (whole, _)) in alone.iter().zip(exits(said, Reader::Terminal)) {
                    assert_eq!(whole, format!("{sentence} {said}"), "{code}");
                }
            }
        }
    }

    /// "The agent" in the language `code`, in lower case, without its ending.
    fn nameless(code: &str) -> &'static str {
        match code {
            "en" | "de" | "fr-CA" | "fr-FR" | "it" | "es-419" | "es-ES" | "pt-BR" => "agent",
            "ja" => "エージェント",
            "ru" | "uk" => "агент",
            "tr" => "ajan",
            _ => panic!("no word for {code}"),
        }
    }

    #[test]
    fn a_refusal_names_the_agent_as_its_row_does_in_each_language() {
        let words = "a rule of its own";
        for language in i18n::LANGUAGES {
            let code = language.code;
            for agent in &AGENTS {
                let texts_in = |code: &str, words: &str, reader| {
                    let said = Said {
                        agent: agent.id,
                        words: words.into(),
                    };
                    [
                        blocked_text(code, &said, reader),
                        not_confirmed_text(code, &Status::Disabled, &said, reader),
                        not_confirmed_text(code, &Status::Stale, &said, reader),
                    ]
                };
                let alone = texts_in(code, "", Reader::Screen);
                let english = texts_in("en", "", Reader::Screen);
                for (n, text) in alone.iter().enumerate() {
                    assert!(text.contains(agent.name), "{code}: {text}");
                    let rest = text.replace(agent.name, "").to_lowercase();
                    assert!(!rest.contains(nameless(code)), "{code}: {text}");
                    assert!(!text.contains("%{"), "{code}: {text}");
                    assert!(!text.contains("settings.agents"), "{code}: {text}");
                    assert!(!alone[..n].contains(text), "{code}: {text} twice");
                    assert!(
                        code == "en" || *text != english[n],
                        "{text} untranslated in {code}"
                    );
                }
                for (text, whole) in alone.iter().zip(texts_in(code, words, Reader::Screen)) {
                    let quote = whole.strip_prefix(text.as_str()).unwrap();
                    assert!(quote.contains(agent.name), "{code}: {whole}");
                    assert!(quote.contains(words), "{code}: {whole}");
                }
                for (text, whole) in alone.iter().zip(texts_in(code, words, Reader::Terminal)) {
                    assert_eq!(whole, format!("{text} {words}"), "{code}");
                }
            }
        }
    }

    #[test]
    fn an_agent_not_found_or_not_removed_is_named_as_in_its_row_in_each_language() {
        for language in i18n::LANGUAGES {
            let code = language.code;
            for agent in &AGENTS {
                let texts_in = |code: &str| {
                    [
                        not_installed_text(code, agent.name),
                        not_removed_text(code, agent.name),
                    ]
                };
                for (text, english) in texts_in(code).iter().zip(texts_in("en")) {
                    assert_eq!(text.matches(agent.name).count(), 1, "{code}: {text}");
                    let rest = text.replace(agent.name, "").to_lowercase();
                    assert!(!rest.contains(nameless(code)), "{code}: {text}");
                    assert!(text.ends_with(['.', '。']), "{code}: {text}");
                    assert!(!text.contains("%{"), "{code}: {text}");
                    assert!(!text.contains("settings.agents"), "{code}: {text}");
                    assert!(
                        code == "en" || *text != english,
                        "{text} untranslated in {code}"
                    );
                }
            }
        }
        for agent in &AGENTS {
            for (error, rest) in [
                (Error::NotInstalled, "'s program was not found."),
                (
                    Error::NotRemoved,
                    " still lists Toolcrab after the removal; try again or remove it by hand.",
                ),
            ] {
                let text = format!("{}{rest}", agent.name);
                assert_eq!(error_note(agent.id, &error), text);
                assert_eq!(error_text(agent.id, &error), text);
            }
        }
    }

    #[test]
    fn a_text_about_the_agents_file_names_the_agent_once_in_each_language() {
        let path = Path::new("/home/me/c.toml");
        for language in i18n::LANGUAGES {
            let code = language.code;
            for agent in &AGENTS {
                let name = agent.name;
                let texts_in = |code: &str| {
                    [
                        entry_left_in(code, name, &path.display()),
                        may_be_left_in(code, name, &path.display()),
                        no_folder_in(code, name, path),
                        by_hand_in(code, name, Leftover::Entry, false),
                        by_hand_in(code, name, Leftover::Entry, true),
                    ]
                };
                for (n, (text, english)) in texts_in(code).iter().zip(texts_in("en")).enumerate() {
                    assert_eq!(text.matches(name).count(), 1, "{code}: {text}");
                    assert_eq!(text.contains("/home/me/c.toml"), n < 3, "{code}: {text}");
                    let rest = text.replace(name, "").to_lowercase();
                    assert!(!rest.contains(nameless(code)), "{code}: {text}");
                    assert!(text.ends_with(['.', '。']), "{code}: {text}");
                    assert!(!text.contains("%{"), "{code}: {text}");
                    assert!(!text.contains("settings.agents"), "{code}: {text}");
                    assert!(
                        code == "en" || *text != english,
                        "{text} untranslated in {code}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_row_and_the_terminal_name_their_own_agent_in_each_text_about_its_file() {
        let path = || "/home/me/c.toml".into();
        for agent in &AGENTS {
            let name = agent.name;
            for (error, part) in [
                (
                    Error::EntryLeft(path()),
                    format!("{name}'s program was not found, and the server toolcrab in"),
                ),
                (
                    Error::MayBeLeft(path()),
                    format!("{name}'s program was not found, and Toolcrab cannot read"),
                ),
                (
                    Error::File(FileError::NoFolder(path())),
                    format!("/home/me/c.toml does not exist; start {name} once, then try again."),
                ),
                (
                    Error::Removal(FileError::NotUtf8(path())),
                    format!("Fix this and try again, or delete the server toolcrab from {name}'s"),
                ),
            ] {
                for text in [error_note(agent.id, &error), error_text(agent.id, &error)] {
                    assert!(text.contains(&part), "{text}");
                }
            }
            let reason = Reason::File(FileError::NoFolder(path()));
            assert!(reason_text(agent.id, &reason).contains(&format!("start {name} once")));
        }
        let no_folder = FileError::NoFolder(path());
        assert!(file_text(&no_folder).contains("start Claude Code once"));
        assert_eq!(file_reason(&no_folder), "/home/me/c.toml does not exist.");
    }

    #[test]
    fn an_uninstall_names_the_agent_whose_entry_it_leaves() {
        use crate::agents::tests::{CLI, unix_home};
        use crate::uninstall::{Real, Scope, entry_tests::Computer, remove};
        let codex = "/home/me/.codex/config.toml";
        let hermes = "/home/me/.hermes/config.yaml";
        for (id, path, text, start) in [
            (
                AgentId::Codex,
                codex,
                "[mcp_servers.toolcrab]\nurl = \"x\"\n".to_string(),
                "Codex's program was not found, and the server toolcrab in",
            ),
            (
                AgentId::Hermes,
                hermes,
                format!("mcp_servers:\n  toolcrab:\n    command: {CLI}\n"),
                "Hermes Agent's program was not found, and Toolcrab cannot read the format of",
            ),
        ] {
            let system = unix_home().file(path, &text);
            let detections = [Detection {
                id,
                installed: true,
                program: None,
                config: None,
                chatgpt_app: false,
            }];
            let computer = Computer::new(None, || panic!("an entry of the OS was removed"));
            let mut real = Real {
                os: Os::Linux,
                system: &system,
                detections: &detections,
                cli: Path::new(CLI),
                saved: Path::new("/data/claude-status-line.json"),
                outside: &computer,
            };
            let (mut out, mut err) = (Vec::new(), Vec::new());
            remove(Scope::Integrations, &mut real, &mut out, &mut err);
            let err = String::from_utf8(err).unwrap().replace('\\', "/");
            assert!(err.contains(&format!("{start} {path}")), "{err}");
            assert!(!err.contains("The agent"), "{err}");
        }
    }

    #[test]
    fn a_failed_run_names_the_program_and_quotes_the_agent_in_each_language() {
        let words = "bad config";
        for language in i18n::LANGUAGES {
            let locale = language.code;
            for agent in &AGENTS {
                for code in [Some(3), None] {
                    let text = |stderr: &str, reader| {
                        let error = RunError {
                            program: "/opt/bin/started-file".into(),
                            problem: Problem::Failed {
                                code,
                                stderr: stderr.into(),
                            },
                        };
                        run_text(locale, agent.name, &error, reader)
                    };
                    let sentence = text("", Reader::Screen);
                    assert!(sentence.contains("started-file"), "{locale}: {sentence}");
                    assert!(!sentence.contains(agent.name), "{locale}: {sentence}");
                    let whole = text(words, Reader::Screen);
                    let quote = whole.strip_prefix(sentence.as_str()).unwrap();
                    assert!(quote.contains(agent.name), "{locale}: {whole}");
                    assert!(quote.contains(words), "{locale}: {whole}");
                    assert!(!quote.contains("started-file"), "{locale}: {whole}");
                    assert_eq!(
                        text(words, Reader::Terminal),
                        format!("{sentence} {words}"),
                        "{locale}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_row_quotes_its_own_agent_wherever_the_failed_run_was_found() {
        for agent in &AGENTS {
            let error = run_error(Problem::Failed {
                code: Some(3),
                stderr: "bad config".into(),
            });
            let detected = || AgentState {
                detection: Some(Detection {
                    id: agent.id,
                    installed: true,
                    program: None,
                    config: None,
                    chatgpt_app: false,
                }),
                ..AgentState::new(agent.id)
            };
            let failed = || Some(Err(Error::Run(error.clone())));
            for state in [
                AgentState {
                    outcome: Some(Err(Error::Run(error.clone()))),
                    ..detected()
                },
                AgentState {
                    status: failed(),
                    ..detected()
                },
                AgentState {
                    status: Some(Ok(Status::Unknown(Reason::Run(error.clone())))),
                    ..detected()
                },
                AgentState {
                    status: Some(Ok(Status::Connected)),
                    add: Some(Err(Error::Run(error.clone()))),
                    ..detected()
                },
            ] {
                assert_eq!(
                    row(&state, Os::Linux, "/usr/bin/toolcrab").note,
                    Some(format!(
                        "codex failed with exit code 3. {} said: “bad config”",
                        agent.name
                    ))
                );
            }
        }
    }

    /// How the texts of the language `code` say "try again", in lower case.
    fn try_again(code: &str) -> &'static [&'static str] {
        match code {
            "en" => &["try again"],
            "de" => &["erneut"],
            "es-419" | "es-ES" => &["intentarlo", "inténtalo"],
            "fr-CA" | "fr-FR" => &["réessayez"],
            "it" => &["riprova"],
            "ja" => &["もう一度"],
            "pt-BR" => &["tente de novo"],
            "ru" => &["попробуйте ещё раз"],
            "tr" => &["yeniden deneyin"],
            "uk" => &["спробуйте ще раз"],
            _ => panic!("no words for {code}"),
        }
    }

    #[test]
    fn a_failed_removal_says_try_again_once_in_each_language() {
        let path = Path::new("/home/me/c.json");
        for language in i18n::LANGUAGES {
            let code = language.code;
            let times = |text: &str| -> usize {
                let text = text.to_lowercase();
                let count = |words: &&str| text.matches(*words).count();
                try_again(code).iter().map(count).sum()
            };
            let failed = Cause::ALL.map(|cause| {
                Unwritten::Failed(Fault {
                    cause,
                    reason: "raw".into(),
                })
            });
            let reasons: Vec<String> = Cause::ALL
                .map(|cause| unreadable_in(code, path, cause))
                .into_iter()
                .chain(failed.iter().map(|why| unwritable_in(code, path, why)))
                .chain([unwritable_in(code, path, &Unwritten::ReadOnly)])
                .collect();
            for leftover in [Leftover::Entry, Leftover::Bridge] {
                let alone = by_hand_in(code, "Codex", leftover, false);
                assert_eq!(times(&alone), 1, "{code}: {alone}");
                let other_way = by_hand_in(code, "Codex", leftover, true);
                assert!(!other_way.contains("settings.agents"), "{other_way}");
                assert!(
                    code == "en" || other_way != by_hand_in("en", "Codex", leftover, true),
                    "{other_way} untranslated in {code}"
                );
                for reason in &reasons {
                    let text = format!("{reason} {other_way}");
                    assert_eq!(times(&text), 1, "{code}: {text}");
                }
            }
        }
    }

    #[test]
    fn a_failed_removal_joins_the_way_out_that_fits_its_reader() {
        let error = FileError::Unwritable {
            path: "/home/me/c.json".into(),
            why: Unwritten::Failed(Fault {
                cause: Cause::DiskFull,
                reason: "raw".into(),
            }),
        };
        let entry = Error::Removal(error.clone());
        let screen =
            "Cannot write /home/me/c.json: the disk is full. Free some space, then try again.";
        assert_eq!(
            error_note(AgentId::Codex, &entry),
            format!("{screen} Or delete the server toolcrab from Codex's config file by hand.")
        );
        assert_eq!(
            bridge_removal_text(&error),
            format!(
                "{screen} Or delete Toolcrab's status line and hooks from Claude Code's \
                 settings.json by hand."
            )
        );
        assert_eq!(
            error_text(AgentId::Codex, &entry),
            "Cannot write /home/me/c.json: raw. Check its permissions. Fix this and try again, or \
             delete the server toolcrab from Codex's config file by hand."
        );
        let broken = Error::Removal(FileError::NotUtf8("/home/me/c.json".into()));
        assert_eq!(
            error_note(AgentId::Codex, &broken),
            "/home/me/c.json is not UTF-8 text. Fix this and try again, or delete the server \
             toolcrab from Codex's config file by hand."
        );
    }

    /// The file of the errors of [`next_file_error`] and [`next_error`].
    const FILE: &str = "/home/me/c.toml";

    /// The file error after `last`, from the first for `None`: each variant at least once.
    fn next_file_error(last: Option<&FileError>) -> Option<FileError> {
        let path = || FILE.into();
        let key = || "mcp_servers.toolcrab".to_string();
        let fault = || Fault {
            cause: Cause::NoPermission,
            reason: "raw (os error 13)".into(),
        };
        let Some(last) = last else {
            return Some(FileError::NoPath);
        };
        Some(match last {
            FileError::NoPath => FileError::NoFolder(path()),
            FileError::NoFolder(_) => FileError::Unreadable {
                path: path(),
                fault: fault(),
            },
            FileError::Unreadable { .. } => FileError::NotUtf8(path()),
            FileError::NotUtf8(_) => FileError::Syntax {
                path: path(),
                line: 3,
                column: 7,
            },
            FileError::Syntax { .. } => FileError::NotObject {
                path: path(),
                key: String::new(),
            },
            FileError::NotObject { key: top, .. } if top.is_empty() => FileError::NotObject {
                path: path(),
                key: key(),
            },
            FileError::NotObject { .. } => FileError::NotArray {
                path: path(),
                key: key(),
            },
            FileError::NotArray { .. } => FileError::Duplicate {
                path: path(),
                key: key(),
            },
            FileError::Duplicate { .. } => FileError::Unsafe(path()),
            FileError::Unsafe(_) => FileError::Changed(path()),
            FileError::Changed(_) => FileError::Unwritable {
                path: path(),
                why: Unwritten::ReadOnly,
            },
            FileError::Unwritable { why, .. } => match why {
                Unwritten::ReadOnly => FileError::Unwritable {
                    path: path(),
                    why: Unwritten::Failed(fault()),
                },
                Unwritten::Failed(_) => return None,
            },
        })
    }

    /// The run problem after `last`, from the first for `None`: each variant at least once.
    fn next_problem(last: Option<&Problem>) -> Option<Problem> {
        let Some(last) = last else {
            return Some(Problem::NoHome);
        };
        Some(match last {
            Problem::NoHome => Problem::NotRun(Fault {
                cause: Cause::FileGone,
                reason: "raw (os error 2)".into(),
            }),
            Problem::NotRun(_) => Problem::NotUnderstood,
            Problem::NotUnderstood => Problem::TooOld { needs: "1.0" },
            Problem::TooOld { .. } => Problem::Failed {
                code: Some(3),
                stderr: "bad config".into(),
            },
            Problem::Failed { code: Some(_), .. } => Problem::Failed {
                code: None,
                stderr: String::new(),
            },
            Problem::Failed { code: None, .. } => return None,
        })
    }

    /// The error of Codex after `last`, from the first for `None`: each variant at least once, and
    /// each file error and run problem in every variant that holds one.
    fn next_error(last: Option<&Error>) -> Option<Error> {
        let said = |words: &str| Said {
            agent: AgentId::Codex,
            words: words.into(),
        };
        let first_file = || next_file_error(None).unwrap();
        let Some(last) = last else {
            return Some(Error::NotInstalled);
        };
        Some(match last {
            Error::NotInstalled => Error::CliUnknown,
            Error::CliUnknown => Error::Run(run_error(next_problem(None).unwrap())),
            Error::Run(run) => match next_problem(Some(&run.problem)) {
                Some(problem) => Error::Run(run_error(problem)),
                None => Error::File(first_file()),
            },
            Error::File(file) => match next_file_error(Some(file)) {
                Some(file) => Error::File(file),
                None => Error::Removal(first_file()),
            },
            Error::Removal(file) => match next_file_error(Some(file)) {
                Some(file) => Error::Removal(file),
                None => Error::Bridge(first_file()),
            },
            Error::Bridge(file) => match next_file_error(Some(file)) {
                Some(file) => Error::Bridge(file),
                None => Error::EntryLeft(FILE.into()),
            },
            Error::EntryLeft(_) => Error::MayBeLeft(FILE.into()),
            Error::MayBeLeft(_) => Error::Blocked(said("bad rule")),
            Error::Blocked(_) => Error::NotConfirmed {
                status: Status::Disabled,
                said: said(""),
            },
            Error::NotConfirmed {
                status: Status::Disabled,
                ..
            } => Error::NotConfirmed {
                status: Status::Stale,
                said: said("bad config"),
            },
            Error::NotConfirmed { .. } => Error::NotRemoved,
            Error::NotRemoved => return None,
        })
    }

    /// The whole text of `error` in a terminal, where `folder_hint` follows a missing folder.
    fn english_file_reason(error: &FileError, folder_hint: &str) -> String {
        match error {
            FileError::NoPath => {
                "The config file cannot be found: the home folder is unknown.".into()
            }
            FileError::NoFolder(_) => format!("/home/me/c.toml does not exist{folder_hint}."),
            FileError::Unreadable { .. } => {
                "Cannot read /home/me/c.toml: raw (os error 13). Check its permissions.".into()
            }
            FileError::NotUtf8(_) => "/home/me/c.toml is not UTF-8 text.".into(),
            FileError::Syntax { .. } => {
                "/home/me/c.toml has a syntax error at line 3, column 7.".into()
            }
            FileError::NotObject { key, .. } if key.is_empty() => {
                "The top level of /home/me/c.toml is not an object.".into()
            }
            FileError::NotObject { .. } => {
                "In /home/me/c.toml, mcp_servers.toolcrab is not an object.".into()
            }
            FileError::NotArray { .. } => {
                "In /home/me/c.toml, mcp_servers.toolcrab is not a list.".into()
            }
            FileError::Duplicate { .. } => {
                "In /home/me/c.toml, mcp_servers.toolcrab appears more than once.".into()
            }
            FileError::Unsafe(_) => "Toolcrab could not plan a safe edit of /home/me/c.toml; \
                                     nothing was changed."
                .into(),
            FileError::Changed(_) => "/home/me/c.toml changed while Toolcrab was editing it; \
                                      nothing was written, try again."
                .into(),
            FileError::Unwritable { why, .. } => match why {
                Unwritten::ReadOnly => "Cannot write /home/me/c.toml: the file is read-only. \
                                        Check its permissions."
                    .into(),
                Unwritten::Failed(_) => {
                    "Cannot write /home/me/c.toml: raw (os error 13). Check its permissions.".into()
                }
            },
        }
    }

    /// The whole text of an error of [`next_error`] in a terminal.
    fn english_error(error: &Error) -> String {
        let of_file = |file: &FileError, name: &str, by_hand: &str| {
            let reason = english_file_reason(file, &format!("; start {name} once, then try again"));
            let ends_there = match file {
                FileError::NoPath | FileError::NoFolder(_) | FileError::Changed(_) => true,
                FileError::Unreadable { .. } | FileError::Unwritable { .. } => {
                    matches!(error, Error::File(_))
                }
                FileError::NotUtf8(_)
                | FileError::Syntax { .. }
                | FileError::NotObject { .. }
                | FileError::NotArray { .. }
                | FileError::Duplicate { .. }
                | FileError::Unsafe(_) => false,
            };
            if ends_there {
                reason
            } else {
                format!("{reason} {by_hand}")
            }
        };
        match error {
            Error::NotInstalled => "Codex's program was not found.".into(),
            Error::CliUnknown => "Connecting needs the installed app.".into(),
            Error::Run(run) => match &run.problem {
                Problem::NoHome => "codex did not run: the home folder is unknown.",
                Problem::NotRun(_) => "codex did not run: raw (os error 2).",
                Problem::NotUnderstood => {
                    "The answer of codex was not understood; it may be a newer version."
                }
                Problem::TooOld { .. } => {
                    "This codex is too old; update it to version 1.0 or newer."
                }
                Problem::Failed { code: Some(_), .. } => {
                    "codex failed with exit code 3. bad config"
                }
                Problem::Failed { code: None, .. } => "codex was ended by a signal.",
            }
            .into(),
            Error::File(file) => of_file(file, "Codex", "Fix this or connect by hand."),
            Error::Removal(file) => of_file(
                file,
                "Codex",
                "Fix this and try again, or delete the server toolcrab from Codex's config file \
                 by hand.",
            ),
            Error::Bridge(file) => of_file(
                file,
                "Claude Code",
                "Fix this and try again, or delete Toolcrab's status line and hooks from Claude \
                 Code's settings.json by hand.",
            ),
            Error::EntryLeft(_) => "Codex's program was not found, and the server toolcrab in \
                                    /home/me/c.toml does not say which program it starts, so \
                                    Toolcrab left it there. Delete the table \
                                    [mcp_servers.toolcrab] and every table whose name starts with \
                                    mcp_servers.toolcrab there by hand."
                .into(),
            Error::MayBeLeft(_) => "Codex's program was not found, and Toolcrab cannot read the \
                                    format of /home/me/c.toml, which names Toolcrab. If the \
                                    server toolcrab is still under mcp_servers there, delete it \
                                    by hand."
                .into(),
            Error::Blocked(_) => "Codex itself keeps Toolcrab turned off. bad rule".into(),
            Error::NotConfirmed {
                status: Status::Disabled,
                ..
            } => "Toolcrab is registered, but Codex still keeps it turned off. Another config \
                  file of Codex, such as an administrator's, may do this."
                .into(),
            Error::NotConfirmed { .. } => "Codex did not confirm the connection; try again or \
                                           connect by hand. bad config"
                .into(),
            Error::NotRemoved => "Codex still lists Toolcrab after the removal; try again or \
                                  remove it by hand."
                .into(),
        }
    }

    /// What stays in Latin letters in the text of an error of [`next_error`] in every language.
    const NOT_TRANSLATED: [&str; 13] = [
        FILE,
        "mcp_servers.toolcrab",
        "mcp_servers",
        "settings.json",
        "Claude Code",
        "Toolcrab",
        "toolcrab",
        "Codex",
        "codex",
        "UTF-8",
        "1.0",
        "bad config",
        "bad rule",
    ];

    /// Sets the language of the whole process, so each language runs in a process of its own.
    #[test]
    fn a_terminal_reads_english_and_a_row_the_apps_language() {
        const APP_LANGUAGE: &str = "TOOLCRAB_TEST_APP_LANGUAGE";
        let Ok(code) = std::env::var(APP_LANGUAGE) else {
            let (_, module) = module_path!().split_once("::").unwrap();
            let test = format!("{module}::a_terminal_reads_english_and_a_row_the_apps_language");
            for code in ["uk", "ja"] {
                let run = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([test.as_str(), "--exact"])
                    .env(APP_LANGUAGE, code)
                    .output()
                    .unwrap();
                let said = String::from_utf8_lossy(&run.stdout);
                let failed = String::from_utf8_lossy(&run.stderr);
                assert!(run.status.success(), "{code}: {said}{failed}");
                assert!(said.contains("1 passed"), "{code}: {said}");
            }
            return;
        };
        i18n::set_locale(&code);
        let files =
            std::iter::successors(next_file_error(None), |last| next_file_error(Some(last)));
        for error in files {
            let text = file_reason(&error);
            assert_eq!(text, english_file_reason(&error, ""));
            assert!(text.is_ascii(), "{text}");
        }
        for error in std::iter::successors(next_error(None), |last| next_error(Some(last))) {
            let text = error_text(AgentId::Codex, &error);
            assert_eq!(text, english_error(&error));
            assert!(text.is_ascii(), "{text}");
            let shown = AgentState {
                detection: Some(Detection {
                    id: AgentId::Codex,
                    installed: true,
                    program: None,
                    config: None,
                    chatgpt_app: false,
                }),
                outcome: Some(Err(error)),
                ..AgentState::new(AgentId::Codex)
            };
            let note = row(&shown, Os::Linux, "/usr/bin/toolcrab").note.unwrap();
            let translated = NOT_TRANSLATED
                .iter()
                .fold(note.clone(), |text, part| text.replace(part, ""));
            assert!(!translated.is_ascii(), "{code}: {note}");
            assert!(
                !translated.contains(|c: char| c.is_ascii_alphabetic()),
                "{code}: {note}"
            );
        }
    }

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
