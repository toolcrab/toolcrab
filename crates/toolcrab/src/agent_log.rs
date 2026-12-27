//! What agents did in the app: each call an agent (`Caller::Mcp`) makes that changes something
//! or reads something private (`CommandSpec::reads_private`, such as a password reveal), and
//! each call the agent guard refuses, goes into a short log (`agents.log`), kept in the app's
//! state folder across restarts, and onto the closed island as a notice; calls in quick
//! succession share one notice. The CLI's
//! calls are the user's own and stay out. A summary carries only the arguments the command's
//! spec declares loggable (`CommandSpec::log_args`; undeclared: flags, numbers and schema
//! words), so no clipboard text and no value of a setting that is not `Protection::Open`. Each
//! row names the agent by the label its session claims (`CallerId::agent`). The command answers
//! in English; the Agents page and the notice use UI texts.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{App, Context, Global, Subscription};
use serde_json::{Value, json};
use toolcrab_core::notice::{Glyph, Label, Notice};
use toolcrab_core::setting::{self, Protection, SettingSpec};
use toolcrab_core::{
    AgentLabel, Caller, CallerId, Command, CommandError, CommandSpec, Effect, ErrorCode, LogArgs,
    validate_args,
};
use toolcrab_platform::owner_only;

use crate::agents::AgentId;
use crate::agents::once::{self, Call};
use crate::agents::permission::{self, Verdict};
use crate::{island, settings_commands};

pub const LOG: &str = "agents.log";
/// The kind of the island notice; a later one replaces the shown one in place.
pub const NOTICE: &str = "agents.changed";
/// Rows kept, in memory and in the file; the oldest goes first.
const CAPACITY: usize = 500;
/// Rows `agents.log` lists, newest first.
const LISTED: usize = 50;
/// The log's file in the app's state folder: one JSON row per line, oldest first.
const FILE_NAME: &str = "agents-log.jsonl";
/// Calls less than this apart share one notice.
const RUN_WINDOW: Duration = Duration::from_secs(2);
const NOTICE_DURATION: Duration = Duration::from_secs(3);
/// Highest count the notice shows; more reads as "99+".
const NOTICE_CAP: usize = 99;
/// Longest argument value a summary shows, in characters.
const MAX_VALUE_CHARS: usize = 32;
/// Longest argument name a summary shows, in characters.
const MAX_KEY_CHARS: usize = 32;
/// Most arguments a summary shows; more read as "…".
const MAX_ARGS_SHOWN: usize = 8;
/// Longest summary, in characters.
const MAX_SUMMARY_CHARS: usize = 256;
/// Longest undeclared command name a row shows, in characters.
const MAX_NAME_CHARS: usize = 64;
/// Every agent guard refusal starts so (`check_agent_command`, `setting::check_write`).
const REFUSED_PREFIX: &str = "Refused:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    /// The agent guard or the agent's permission said no.
    Refused,
    /// Any other error (bad arguments, a feature that is off, …): nothing changed.
    Failed,
}

impl Outcome {
    fn of(result: &Result<Value, CommandError>) -> Self {
        match result {
            Ok(_) => Outcome::Ok,
            Err(error)
                if matches!(
                    error.code,
                    ErrorCode::Failed
                        | ErrorCode::AgentNotAllowed
                        | ErrorCode::AgentDenied
                        | ErrorCode::ConfirmationNeeded
                ) && error.message.starts_with(REFUSED_PREFIX) =>
            {
                Outcome::Refused
            }
            Err(_) => Outcome::Failed,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Refused => "refused",
            Outcome::Failed => "failed",
        }
    }

    /// [`Self::word`] in the user's language.
    fn label(self) -> String {
        match self {
            Outcome::Ok => toolcrab_ui::t!("agent_log.outcome.ok"),
            Outcome::Refused => toolcrab_ui::t!("agent_log.outcome.refused"),
            Outcome::Failed => toolcrab_ui::t!("agent_log.outcome.failed"),
        }
    }
}

/// Whether a call with `args` is logged and shown on the island. `spec` is `None` for a
/// command that has no spec now (unknown, or its feature is off).
fn seen(caller: Caller, spec: Option<&CommandSpec>, args: &Value, outcome: Outcome) -> bool {
    match (caller, outcome) {
        (Caller::Cli, _) => false,
        (Caller::Mcp, Outcome::Refused) => true,
        (Caller::Mcp, Outcome::Ok) => {
            spec.is_some_and(|spec| spec.effect != Effect::ReadOnly || spec.reads_private(args))
        }
        (Caller::Mcp, Outcome::Failed) => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// Seconds since the Unix epoch.
    at: u64,
    /// The label the calling session claims; `None` for an unnamed agent.
    agent: Option<AgentLabel>,
    command: String,
    summary: String,
    outcome: Outcome,
}

/// What a seen call counts as in its notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Changed,
    /// A successful read of something private (`CommandSpec::reads_private`).
    Read,
    Refused,
}

impl Act {
    /// The act of a seen call of `spec` that came to `outcome`.
    fn of(spec: Option<&CommandSpec>, outcome: Outcome) -> Self {
        match outcome {
            Outcome::Refused => Act::Refused,
            _ if spec.is_some_and(|spec| spec.effect == Effect::ReadOnly) => Act::Read,
            _ => Act::Changed,
        }
    }
}

/// Calls that share one notice.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Run {
    /// When the newest call of the run came.
    last: Instant,
    changed: usize,
    refused: usize,
    read: usize,
}

#[derive(Default)]
struct AgentLog {
    /// Newest first, at most `CAPACITY`.
    rows: VecDeque<Row>,
    run: Option<Run>,
    /// Where rows are saved; `None` (the default, so in tests): in memory only.
    file: Option<LogFile>,
    /// Whether a disk error was reported in this run of the app.
    reported: bool,
}

impl Global for AgentLog {}

impl AgentLog {
    /// Adds `row` (the oldest row goes past `CAPACITY`), saves it, and returns the run it joins
    /// at `now`. A failed save is reported once and changes nothing else.
    fn add(&mut self, row: Row, act: Act, now: Instant) -> Run {
        let run = next_run(self.run, now, act);
        self.run = Some(run);
        self.rows.push_front(row);
        self.rows.truncate(CAPACITY);
        if let Some(file) = &mut self.file
            && let Err(error) = file.save(&self.rows)
        {
            self.report(error);
        }
        run
    }

    /// Logs `error` unless one was logged before in this run of the app.
    fn report(&mut self, error: anyhow::Error) {
        if !std::mem::replace(&mut self.reported, true) {
            log::warn!("agent log: {error:#}");
        }
    }
}

/// Makes the log global with the rows of its file in the app's state folder. When the folder
/// is unknown or the file cannot be read, the log stays in memory for this run.
pub fn init(cx: &mut App) {
    let mut log = AgentLog::default();
    match toolcrab_platform::app_dirs() {
        Ok(dirs) => {
            let path = dirs.state.join(FILE_NAME);
            match load(&path) {
                Ok((rows, lines, torn)) => {
                    log.rows = rows;
                    log.file = Some(LogFile { path, lines, torn });
                }
                Err(error) => {
                    log.report(anyhow::anyhow!("cannot read {}: {error}", path.display()))
                }
            }
        }
        Err(error) => log.report(error),
    }
    cx.set_global(log);
}

/// The log's file and how many lines it holds.
#[derive(Debug)]
struct LogFile {
    path: PathBuf,
    lines: usize,
    /// The file ends in a line without its `\n`, which the next append ends first.
    torn: bool,
}

impl LogFile {
    /// Appends the newest of `rows` (newest first); once the file holds more than twice
    /// `CAPACITY` lines, replaces it with `rows`.
    fn save(&mut self, rows: &VecDeque<Row>) -> anyhow::Result<()> {
        use anyhow::Context;

        let Some(newest) = rows.front() else {
            return Ok(());
        };
        append(&self.path, newest, self.torn)
            .with_context(|| format!("cannot write {}", self.path.display()))?;
        self.torn = false;
        self.lines += 1;
        if self.lines > 2 * CAPACITY {
            // Counted first, so a failed rewrite is tried again only `CAPACITY` rows later.
            self.lines = rows.len();
            rewrite(&self.path, rows)?;
        }
        Ok(())
    }
}

/// One file line for `row`: what `agents.log` lists of it, as JSON.
fn encode(row: &Row) -> String {
    entry(row).to_string()
}

/// The row a file line holds; `None` for a line that does not parse, has a control character
/// in its command or summary, or names its agent by a label that is not a valid `AgentLabel`.
fn decode(line: &str) -> Option<Row> {
    let value: Value = serde_json::from_str(line).ok()?;
    let text = |key: &str| {
        value[key]
            .as_str()
            .filter(|text| !text.chars().any(char::is_control))
            .map(str::to_string)
    };
    let agent = match &value["agent"] {
        Value::Null => None,
        Value::String(label) => {
            Some(AgentLabel::new(label).filter(|valid| valid.as_str() == label)?)
        }
        _ => return None,
    };
    let word = value["outcome"].as_str()?;
    Some(Row {
        at: value["at"].as_u64()?,
        agent,
        command: text("command")?,
        summary: text("summary")?,
        outcome: [Outcome::Ok, Outcome::Refused, Outcome::Failed]
            .into_iter()
            .find(|outcome| outcome.word() == word)?,
    })
}

/// The newest `CAPACITY` rows of the file at `path`, newest first, how many lines the file
/// holds and whether its last line lacks its `\n`. Lines that do not decode are skipped; a
/// missing file is an empty log.
fn load(path: &Path) -> io::Result<(VecDeque<Row>, usize, bool)> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((VecDeque::new(), 0, false));
        }
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(file);
    let (mut rows, mut lines, mut torn, mut line) = (VecDeque::new(), 0, false, Vec::new());
    while reader.read_until(b'\n', &mut line)? > 0 {
        lines += 1;
        torn = line.pop_if(|last| *last == b'\n').is_none();
        if let Some(row) = std::str::from_utf8(&line).ok().and_then(decode) {
            rows.push_front(row);
            rows.truncate(CAPACITY);
        }
        line.clear();
    }
    Ok((rows, lines, torn))
}

/// Adds `row` as the last line of the file at `path`, first ending a `torn` last line, creating
/// the file and its folder for the owner only.
fn append(path: &Path, row: &Row, torn: bool) -> io::Result<()> {
    let mut file = match OpenOptions::new().append(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                owner_only::create_dirs(dir)?;
            }
            owner_only::create_file(path)?
        }
        Err(error) => return Err(error),
    };
    let end = if torn { "\n" } else { "" };
    file.write_all(format!("{end}{}\n", encode(row)).as_bytes())
}

/// Replaces the file at `path` with `rows` (newest first), written oldest first.
fn rewrite(path: &Path, rows: &VecDeque<Row>) -> anyhow::Result<()> {
    let text: String = rows.iter().rev().map(|row| encode(row) + "\n").collect();
    owner_only::write_atomically(path, text.as_bytes())
}

/// The spec of `agents.log`, for the command list and the MCP tools.
pub fn spec() -> CommandSpec {
    CommandSpec::without_params(
        LOG,
        "Show what agents changed in Toolcrab. Also the passwords they read \
         in full and the calls it refused. Newest first, at most 50: when, the command, a short summary \
         and ok or refused. Summaries never contain clipboard text or the value of a protected \
         setting.",
        Effect::ReadOnly,
    )
}

/// Runs a command that came over the socket (`settings_commands::dispatch_agent`) when the
/// agent's permission lets it (`permission::decide`; asking the user about an agent not asked
/// yet; a clipboard read the user may allow once goes on to the guard, which decides) and,
/// when `seen` says so, logs it with the caller's agent label and shows the island notice.
pub fn dispatch(command: Command, caller: CallerId, cx: &mut App) -> Result<Value, CommandError> {
    if caller.kind == Caller::Cli {
        return settings_commands::dispatch(command, caller.kind, cx);
    }
    if let Some(id) = permission::known(caller.agent.as_ref().map(AgentLabel::as_str))
        && let Some(model) = crate::settings_window::AgentsModel::existing(cx)
    {
        model.update(cx, |model, cx| model.heard(id, cx));
    }
    let (name, args) = (command.name.clone(), command.args.clone());
    let spec = command_spec(&name, cx);
    let key = permission::key(caller.agent.as_ref());
    let result = match verdict(&name, &args, &caller, cx) {
        Verdict::Run => settings_commands::dispatch_agent(command, Call { key, reads: None }, cx),
        Verdict::Confirm(error) => {
            let call = Call {
                key,
                reads: Some(error),
            };
            settings_commands::dispatch_agent(command, call, cx)
        }
        Verdict::Refuse(error) => Err(error),
        Verdict::Ask(error) => {
            permission::ask(key, cx);
            Err(error)
        }
    };
    let outcome = Outcome::of(&result);
    if seen(caller.kind, spec.as_ref(), &args, outcome) {
        let row = Row {
            at: unix_now(),
            agent: caller.agent,
            summary: call_summary(&name, &args, cx),
            command: logged_name(name),
            outcome,
        };
        record(row, Act::of(spec.as_ref(), outcome), Instant::now(), cx);
    }
    result
}

/// Whether the agent's permission lets a call of `name` with `args` by `caller` run now,
/// counting a grant to allow it once (`once::has_grant`, which uses nothing up).
pub fn permitted(name: &str, args: &Value, caller: &CallerId, cx: &App) -> bool {
    match verdict(name, args, caller, cx) {
        Verdict::Run => true,
        Verdict::Confirm(_) => once::has_grant(permission::key(caller.agent.as_ref()), name, cx),
        Verdict::Refuse(_) | Verdict::Ask(_) => false,
    }
}

/// The one line a row shows of a call of `name` with `args` (`summary`).
pub(crate) fn call_summary(name: &str, args: &Value, cx: &App) -> String {
    let spec = command_spec(name, cx);
    let name = logged_name(name.to_string());
    summary(
        &name,
        args,
        spec.as_ref(),
        logged_args(&name),
        &settings_commands::all_now(cx),
    )
}

fn verdict(name: &str, args: &Value, caller: &CallerId, cx: &App) -> Verdict {
    let key = permission::key(caller.agent.as_ref());
    let reads_content =
        settings_commands::declared(name).is_some_and(|spec| spec.reads_content_in(args));
    let permission = setting::agent_permission(crate::settings::get(cx), key);
    permission::decide(caller.kind, key, permission, reads_content)
}

/// `agents.log`.
pub fn run(command: &Command, cx: &mut App) -> Result<Value, CommandError> {
    validate_args(&spec(), &command.args)
        .map_err(|message| CommandError::new(ErrorCode::InvalidArgs, message))?;
    let now = unix_now();
    let rows: Vec<Row> = cx
        .default_global::<AgentLog>()
        .rows
        .iter()
        .take(LISTED)
        .cloned()
        .collect();
    Ok(listing(&rows, now))
}

/// Seconds since the Unix epoch; 0 for a clock before it.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The spec of `name` among the running features' and the app's commands.
fn command_spec(name: &str, cx: &App) -> Option<CommandSpec> {
    let mut specs = cx.global::<crate::Features>().0.commands();
    specs.extend(settings_commands::app_specs());
    specs.into_iter().find(|spec| spec.name == name)
}

fn record(row: Row, act: Act, now: Instant, cx: &mut App) {
    let run = cx.default_global::<AgentLog>().add(row, act, now);
    // With the island off nothing is connected and the notifier drops the notice.
    if let Some(notices) = cx.try_global::<island::Notices>() {
        notices.0.notice(notice(&run));
    }
}

/// The run a call at `now` belongs to: the current one while its newest call was less than
/// `RUN_WINDOW` before `now`, else a new run of this call alone.
fn next_run(run: Option<Run>, now: Instant, act: Act) -> Run {
    let (changed, refused, read) = (
        usize::from(act == Act::Changed),
        usize::from(act == Act::Refused),
        usize::from(act == Act::Read),
    );
    match run {
        Some(run) if now.saturating_duration_since(run.last) < RUN_WINDOW => Run {
            last: now,
            changed: run.changed + changed,
            refused: run.refused + refused,
            read: run.read + read,
        },
        _ => Run {
            last: now,
            changed,
            refused,
            read,
        },
    }
}

/// The island notice for `run`: "Agent" left of the notch, what happened right of it (short
/// enough for one ear).
fn notice(run: &Run) -> Notice {
    let total = run.changed + run.refused + run.read;
    let over = total > NOTICE_CAP;
    let shown = total.min(NOTICE_CAP) as u64;
    let (all_changed, all_refused) = (run.changed == total, run.refused == total);
    let detail = match total {
        1 if run.changed == 1 => Label::key("agent_log.notice.changed"),
        1 if run.refused == 1 => Label::key("agent_log.notice.blocked"),
        1 => Label::key("agent_log.notice.revealed"),
        _ if all_changed && over => Label::plural("agent_log.notice.changes_over", shown),
        _ if all_changed => Label::plural("agent_log.notice.changes", shown),
        _ if all_refused && over => Label::plural("agent_log.notice.blocked_over", shown),
        _ if all_refused => Label::plural("agent_log.notice.blocked_many", shown),
        _ if over => Label::plural("agent_log.notice.actions_over", shown),
        _ => Label::plural("agent_log.notice.actions", shown),
    };
    let title = Label::key("agent_log.notice.title");
    Notice {
        duration: NOTICE_DURATION,
        ..Notice::new(NOTICE, Glyph::Agent, title).detail(detail)
    }
}

/// What a row may show of a call of `name`, as its spec declares, running or not.
fn logged_args(name: &str) -> LogArgs {
    settings_commands::declared(name).map_or(LogArgs::Safe, CommandSpec::log_args)
}

/// One line about a call: the command and the first `MAX_ARGS_SHOWN` arguments `log` lets it
/// show, cut to `MAX_SUMMARY_CHARS`. `spec` (the running command's, `None` while its feature is
/// off) gives the schema words.
fn summary(
    name: &str,
    args: &Value,
    spec: Option<&CommandSpec>,
    log: LogArgs,
    settings: &[SettingSpec],
) -> String {
    let all = match log {
        LogArgs::Setting { key, value } => {
            let found = args[key]
                .as_str()
                .and_then(|key| setting::find(settings, key).ok());
            return match (found, value) {
                (Some(found), Some(value)) if found.protection == Protection::Open => {
                    format!("{name} {} = {}", found.name(), shown(&args[value]))
                }
                (Some(found), _) => format!("{name} {}", found.name()),
                (None, _) => name.to_string(),
            };
        }
        LogArgs::Safe => false,
        LogArgs::All => true,
        LogArgs::Nothing => return name.to_string(),
    };
    let listed = |key: &str, word: &str| {
        spec.and_then(|spec| spec.params["properties"][key]["enum"].as_array())
            .is_some_and(|words| words.iter().any(|known| known == word))
    };
    let mut parts = vec![name.to_string()];
    let safe = args
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, value)| match value {
            Value::Null => false,
            Value::Bool(_) | Value::Number(_) => true,
            Value::String(word) => all || listed(key, word),
            Value::Array(_) | Value::Object(_) => all,
        });
    for (shown_args, (key, value)) in safe.enumerate() {
        if shown_args == MAX_ARGS_SHOWN {
            parts.push("…".to_string());
            break;
        }
        parts.push(format!("{}={}", one_line(key, MAX_KEY_CHARS), shown(value)));
    }
    one_line(&parts.join(" "), MAX_SUMMARY_CHARS)
}

/// The command name a row shows: a declared one as is; any other (an agent's free text) on one
/// line, cut to `MAX_NAME_CHARS`, so it cannot forge rows.
fn logged_name(name: String) -> String {
    if settings_commands::declared(&name).is_some() {
        name
    } else {
        one_line(&name, MAX_NAME_CHARS)
    }
}

/// `value` on one line, cut to `MAX_VALUE_CHARS`.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => one_line(text, MAX_VALUE_CHARS),
        other => one_line(&other.to_string(), MAX_VALUE_CHARS),
    }
}

/// `text` with control characters as spaces, cut to `max` characters.
fn one_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max - 1).collect();
    format!("{cut}…")
}

/// `agents.log`'s answer: the rows (newest first) and the same as text lines for the CLI.
fn listing(rows: &[Row], now: u64) -> Value {
    let entries: Vec<Value> = rows.iter().map(entry).collect();
    let text = if rows.is_empty() {
        EMPTY_TEXT.to_string()
    } else {
        lines(rows, rows.len(), now).join("\n")
    };
    json!({ "entries": entries, "text": text })
}

/// `row` as one of `agents.log`'s entries.
fn entry(row: &Row) -> Value {
    json!({
        "at": row.at,
        "agent": row.agent.as_ref().map(AgentLabel::as_str),
        "command": row.command,
        "summary": row.summary,
        "outcome": row.outcome.word(),
    })
}

/// What `agents.log` says while no row is kept.
const EMPTY_TEXT: &str = "No agent changes yet.";

/// What the Agents page says while no row is kept, in the user's language.
pub fn empty_label() -> String {
    toolcrab_ui::t!("agent_log.empty")
}

/// The newest `limit` rows for the Agents page in the user's language, newest first: how long
/// ago (to the minute), the outcome and the summary.
pub fn recent_labels(limit: usize, cx: &App) -> Vec<String> {
    cx.try_global::<AgentLog>()
        .map_or_else(Vec::new, |log| labels(&log.rows, limit, unix_now()))
}

/// The first `limit` of `rows` (newest first) as Agents page rows at `now`.
fn labels<'a>(rows: impl IntoIterator<Item = &'a Row>, limit: usize, now: u64) -> Vec<String> {
    rows.into_iter()
        .take(limit)
        .map(|row| {
            toolcrab_ui::t!(
                "agent_log.row",
                when = toolcrab_ui::i18n::ago(now.saturating_sub(row.at)),
                agent = agent_name(row.agent.as_ref()),
                outcome = row.outcome.label(),
                summary = row.summary,
            )
        })
        .collect()
}

/// The newest `limit` calls of agent `id` for the Agents tab, newest first: how long ago, the
/// outcome and the summary `agents.log` shows (never content).
pub(crate) fn agent_calls(id: AgentId, limit: usize, cx: &App) -> Vec<String> {
    cx.try_global::<AgentLog>().map_or_else(Vec::new, |log| {
        agent_labels(&log.rows, id, limit, unix_now())
    })
}

/// The first `limit` of `rows` (newest first) whose session claims agent `id`, as Agents tab
/// lines at `now`.
fn agent_labels<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
    id: AgentId,
    limit: usize,
    now: u64,
) -> Vec<String> {
    rows.into_iter()
        .filter(|row| permission::known(row.agent.as_ref().map(AgentLabel::as_str)) == Some(id))
        .take(limit)
        .map(|row| {
            toolcrab_ui::t!(
                "agent_hub.call",
                when = toolcrab_ui::i18n::ago(now.saturating_sub(row.at)),
                outcome = row.outcome.label(),
                summary = row.summary,
            )
        })
        .collect()
}

/// Redraws the view of `cx` whenever a row is added.
pub(crate) fn observe<V: 'static>(cx: &mut Context<V>) -> Subscription {
    cx.observe_global::<AgentLog>(|_, cx| cx.notify())
}

/// The first `limit` of `rows` (newest first) as text lines at `now`.
fn lines<'a>(rows: impl IntoIterator<Item = &'a Row>, limit: usize, now: u64) -> Vec<String> {
    rows.into_iter()
        .take(limit)
        .map(|row| {
            format!(
                "{:<11} {:<8} {}: {}",
                ago(now.saturating_sub(row.at)),
                row.outcome.word(),
                agent_word(row.agent.as_ref()),
                row.summary
            )
        })
        .collect()
}

/// `agent` for `agents.log`: its name, or "Unnamed agent" / "Unknown agent (<label>)" for a
/// label this build does not know.
fn agent_word(agent: Option<&AgentLabel>) -> String {
    let label = agent.map(AgentLabel::as_str);
    match (permission::known(label), label) {
        (Some(id), _) => id.agent().name.to_string(),
        (None, Some(label)) => format!("Unknown agent ({label})"),
        (None, None) => "Unnamed agent".to_string(),
    }
}

/// [`agent_word`] in the user's language.
fn agent_name(agent: Option<&AgentLabel>) -> String {
    let label = agent.map(AgentLabel::as_str);
    match (permission::known(label), label) {
        (Some(id), _) => id.agent().name.to_string(),
        (None, Some(label)) => toolcrab_ui::t!("agent_log.agent.unknown", label = label),
        (None, None) => toolcrab_ui::t!("agent_log.agent.unnamed"),
    }
}

/// `seconds` as "now", "12 s ago", "5 min ago", "3 h ago" or "2 d ago", for `agents.log`.
fn ago(seconds: u64) -> String {
    match seconds {
        0 => "now".into(),
        1..60 => format!("{seconds} s ago"),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::FeatureInfo;
    use toolcrab_core::testing::TempDir;

    fn registry() -> Vec<SettingSpec> {
        let features: Vec<FeatureInfo> = crate::all_features()
            .features
            .iter()
            .map(|feature| FeatureInfo::of(feature.as_ref(), false))
            .collect();
        settings_commands::all(&features)
    }

    fn every_spec() -> Vec<CommandSpec> {
        let mut specs: Vec<CommandSpec> = crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .collect();
        specs.extend(settings_commands::app_specs());
        specs
    }

    fn sum(name: &str, args: Value) -> String {
        let specs = every_spec();
        let spec = specs.iter().find(|spec| spec.name == name);
        summary(name, &args, spec, logged_args(name), &registry())
    }

    #[test]
    fn the_decision_covers_every_caller_effect_and_outcome() {
        use Effect::{Changes, Destructive, Idempotent, ReadOnly};
        let effects = [
            None,
            Some(ReadOnly),
            Some(Idempotent),
            Some(Changes),
            Some(Destructive),
        ];
        for effect in effects {
            for outcome in [Outcome::Ok, Outcome::Refused, Outcome::Failed] {
                let want = match outcome {
                    Outcome::Ok => effect.is_some() && effect != Some(ReadOnly),
                    Outcome::Refused => true,
                    Outcome::Failed => false,
                };
                let spec = effect.map(|effect| CommandSpec::without_params("demo.run", "", effect));
                let args = json!({});
                assert_eq!(
                    seen(Caller::Mcp, spec.as_ref(), &args, outcome),
                    want,
                    "{effect:?} {outcome:?}"
                );
                assert!(
                    !seen(Caller::Cli, spec.as_ref(), &args, outcome),
                    "the CLI: {effect:?} {outcome:?}"
                );
            }
        }
    }

    #[test]
    fn a_password_reveal_is_seen_and_an_ordinary_read_is_not() {
        let specs = every_spec();
        let spec = |name: &str| specs.iter().find(|spec| spec.name == name);
        let get = spec(toolcrab_clipboard::GET);
        assert_eq!(get.unwrap().effect, Effect::ReadOnly, "still a read");
        let reveal = json!({ "entry": "id-1", "reveal": true });
        assert!(seen(Caller::Mcp, get, &reveal, Outcome::Ok));
        assert!(
            !seen(Caller::Cli, get, &reveal, Outcome::Ok),
            "the user's own"
        );
        assert!(
            !seen(Caller::Mcp, get, &reveal, Outcome::Failed),
            "a reveal by index fails and shows nothing"
        );
        assert!(
            !seen(Caller::Mcp, None, &reveal, Outcome::Ok),
            "the feature is off"
        );
        for masked in [
            json!({ "entry": "id-1" }),
            json!({ "entry": "id-1", "reveal": false }),
        ] {
            assert!(!seen(Caller::Mcp, get, &masked, Outcome::Ok), "{masked}");
        }
        for name in [toolcrab_clipboard::LIST, toolcrab_clipboard::APPS, LOG] {
            assert!(
                !seen(
                    Caller::Mcp,
                    spec(name),
                    &json!({ "reveal": true }),
                    Outcome::Ok
                ),
                "{name}"
            );
        }
        let private: Vec<&str> = specs
            .iter()
            .filter(|spec| spec.params.get("x-private-flag").is_some())
            .map(|spec| spec.name.as_str())
            .collect();
        assert_eq!(
            private,
            [toolcrab_clipboard::GET],
            "the only private read today"
        );
        let row = sum(toolcrab_clipboard::GET, reveal);
        assert_eq!(row, "clipboard.get reveal=true", "no entry, no text");
    }

    #[test]
    fn only_a_guard_refusal_counts_as_refused() {
        let error = |code, message: &str| Err(CommandError::new(code, message));
        assert_eq!(Outcome::of(&Ok(json!({}))), Outcome::Ok);
        assert_eq!(
            Outcome::of(&error(
                ErrorCode::Failed,
                "Refused: agents may not stop processes"
            )),
            Outcome::Refused
        );
        assert_eq!(
            Outcome::of(&error(ErrorCode::Failed, "no entry 6")),
            Outcome::Failed
        );
        assert_eq!(
            Outcome::of(&error(ErrorCode::InvalidArgs, "Refused: looks alike")),
            Outcome::Failed,
            "only the guard's code"
        );
        assert_eq!(
            Outcome::of(&error(ErrorCode::Failed, "refused: lower case")),
            Outcome::Failed
        );
        let real = setting::check_write(
            setting::find(&registry(), "clipboard.privacy").unwrap(),
            Caller::Mcp,
            false,
        )
        .unwrap_err();
        assert_eq!(
            Outcome::of(&error(ErrorCode::Failed, &real)),
            Outcome::Refused,
            "the real guard's text"
        );
    }

    #[test]
    fn calls_within_the_window_share_one_run() {
        let start = Instant::now();
        let first = next_run(None, start, Act::Changed);
        assert_eq!((first.changed, first.refused), (1, 0));
        let at = |after: Duration| start + after;
        let near = next_run(
            Some(first),
            at(RUN_WINDOW - Duration::from_millis(1)),
            Act::Refused,
        );
        assert_eq!((near.changed, near.refused), (1, 1), "just inside");
        let exact = next_run(Some(first), at(RUN_WINDOW), Act::Changed);
        assert_eq!(
            (exact.changed, exact.refused),
            (1, 0),
            "the window's end starts anew"
        );
        let late = next_run(Some(first), at(RUN_WINDOW * 5), Act::Refused);
        assert_eq!((late.changed, late.refused), (0, 1));
        let same = next_run(Some(first), start, Act::Changed);
        assert_eq!(same.changed, 2, "at the same instant");
        // The window slides: each call keeps the run open for another window.
        let mut run = first;
        for step in 1..=5u32 {
            run = next_run(Some(run), at(RUN_WINDOW / 2 * step), Act::Changed);
        }
        assert_eq!(run.changed, 6);
        assert_eq!(run.last, at(RUN_WINDOW / 2 * 5));
        let earlier = next_run(Some(run), start, Act::Changed);
        assert_eq!(
            earlier.changed, 7,
            "a clock that goes back counts as no time"
        );
    }

    #[test]
    fn the_notice_says_what_happened_and_collapses_a_run() {
        let detail = |changed, refused| {
            let notice = notice(&Run {
                last: Instant::now(),
                changed,
                refused,
                read: 0,
            });
            assert_eq!((notice.kind, notice.glyph), (NOTICE, Glyph::Agent));
            assert_eq!(notice.text, Label::key("agent_log.notice.title"));
            assert_eq!(toolcrab_island::ui::label_text(&notice.text), "Agent");
            assert_eq!(notice.duration, NOTICE_DURATION);
            let all_off = toolcrab_island::IslandSettings {
                notify_copy: false,
                notify_volume: false,
                show_activities: false,
                ..Default::default()
            };
            assert_eq!(notice.island_switch, None);
            assert!(all_off.allows(&notice), "agent notices always show");
            match notice.detail {
                Some(toolcrab_core::notice::Detail::Text(text)) => {
                    assert!(matches!(text, Label::Key { .. }), "{text:?}");
                    toolcrab_island::ui::label_text(&text)
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(detail(1, 0), "changed");
        assert_eq!(detail(0, 1), "blocked");
        assert_eq!(detail(0, 0), "0 changes", "no call reads as a count");
        assert_eq!(detail(2, 0), "2 changes");
        assert_eq!(detail(5, 0), "5 changes");
        assert_eq!(detail(21, 0), "21 changes");
        assert_eq!(detail(0, 2), "2 blocked");
        assert_eq!(detail(0, 21), "21 blocked");
        assert_eq!(detail(1, 1), "2 actions");
        assert_eq!(detail(2, 3), "5 actions");
        assert_eq!(detail(20, 1), "21 actions");
        assert_eq!(detail(99, 0), "99 changes", "the cap itself");
        assert_eq!(detail(0, 99), "99 blocked");
        assert_eq!(detail(98, 1), "99 actions");
        assert_eq!(detail(100, 0), "99+ changes", "one past the cap");
        assert_eq!(detail(0, 100), "99+ blocked");
        assert_eq!(detail(99, 1), "99+ actions");
        assert_eq!(detail(0, 250), "99+ blocked");
        assert_eq!(detail(60, 60), "99+ actions");
    }

    #[test]
    fn a_password_reveal_reads_as_revealed_and_never_as_a_change() {
        let detail = |changed, refused, read| {
            let notice = notice(&Run {
                last: Instant::now(),
                changed,
                refused,
                read,
            });
            match notice.detail {
                Some(toolcrab_core::notice::Detail::Text(text)) => {
                    toolcrab_island::ui::label_text(&text)
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(detail(0, 0, 1), "revealed");
        assert_eq!(detail(0, 0, 2), "2 actions", "never \"changes\"");
        assert_eq!(detail(1, 0, 1), "2 actions");
        assert_eq!(detail(0, 1, 1), "2 actions", "not all blocked");
        assert_eq!(detail(0, 0, 100), "99+ actions");
        assert_eq!(detail(98, 0, 1), "99 actions");
        let specs = every_spec();
        let get = specs
            .iter()
            .find(|spec| spec.name == toolcrab_clipboard::GET);
        let set = specs
            .iter()
            .find(|spec| spec.name == settings_commands::SET);
        assert_eq!(Act::of(get, Outcome::Ok), Act::Read);
        assert_eq!(Act::of(get, Outcome::Refused), Act::Refused);
        assert_eq!(Act::of(set, Outcome::Ok), Act::Changed);
        assert_eq!(Act::of(set, Outcome::Refused), Act::Refused);
        assert_eq!(Act::of(None, Outcome::Refused), Act::Refused);
        let start = Instant::now();
        let run = next_run(None, start, Act::Read);
        assert_eq!((run.changed, run.refused, run.read), (0, 0, 1));
        let run = next_run(Some(run), start, Act::Changed);
        assert_eq!((run.changed, run.refused, run.read), (1, 0, 1));
        let run = next_run(Some(run), start + RUN_WINDOW, Act::Read);
        assert_eq!((run.changed, run.refused, run.read), (0, 0, 1), "a new run");
    }

    #[test]
    fn the_notice_counts_read_as_english_plurals() {
        for key in [
            "agent_log.notice.changes",
            "agent_log.notice.blocked_many",
            "agent_log.notice.actions",
        ] {
            let text = |count| toolcrab_ui::i18n::plural_in("en", key, count, &[]);
            let word = text(2).split_once(' ').unwrap().1.to_string();
            for count in [0, 2, 5, 21, 99, 100] {
                assert_eq!(text(count), format!("{count} {word}"), "{key} {count}");
            }
            assert_eq!(
                text(1),
                format!("1 {}", word.trim_end_matches('s')),
                "{key}"
            );
            let over = format!("{}_over", key.trim_end_matches("_many"));
            let over = |count| toolcrab_ui::i18n::plural_in("en", &over, count, &[]);
            assert_eq!(over(99), format!("99+ {word}"), "{key}");
            assert_eq!(over(1), format!("1+ {word}"), "{key}: more than one");
        }
    }

    #[test]
    fn every_agent_notice_fits_its_ears_untruncated() {
        use toolcrab_island::service::geometry::{EarContent, Rect, Screen, ear_side};
        use toolcrab_island::service::tuning::*;
        // As the island's password-notice test: 0.75 em per character is above the font's
        // average advance.
        let wide = |text: &str| text.chars().count() as f32 * 0.75 * NOTICE_TEXT_SIZE;
        let screen = |notch| Screen {
            frame: Rect {
                x: 0.0,
                y: 0.0,
                width: 1512.0,
                height: 982.0,
            },
            menu_bar_height: 37.0,
            notch,
            centre_x: None,
            over_foreign_content: false,
            strip_thickness: DEFAULT_STRIP_THICKNESS as f32,
        };
        for (changed, refused) in [
            (1, 0),
            (0, 1),
            (99, 0),
            (0, 99),
            (98, 1),
            (500, 0),
            (0, 500),
            (300, 300),
        ] {
            let notice = notice(&Run {
                last: Instant::now(),
                changed,
                refused,
                read: 0,
            });
            let Some(toolcrab_core::notice::Detail::Text(detail)) = &notice.detail else {
                panic!("a text detail");
            };
            let detail = toolcrab_island::ui::label_text(detail);
            let content = EarContent {
                left: GLYPH_SIZE + GLYPH_GAP + wide(&toolcrab_island::ui::label_text(&notice.text)),
                right: wide(&detail),
            };
            assert!(
                {
                    let sides = ear_side(&screen(Some((185.0, 32.0))), content);
                    sides.left.max(sides.right) < MAX_EAR_WIDTH
                },
                "{detail} is cut on a notch"
            );
            assert!(
                ear_side(&screen(None), content).left < (MAX_CAPSULE_WIDTH - CAPSULE_WIDTH) / 2.0,
                "{detail} is cut in a capsule"
            );
        }
    }

    #[test]
    fn settings_set_shows_the_value_only_of_an_open_setting() {
        let secret = "Xk9mP2vL5qWzR7tB";
        let registry = registry();
        let protection = |name: &str| setting::find(&registry, name).unwrap().protection;
        assert_eq!(protection("island.open_delay_ms"), Protection::Open);
        assert_eq!(
            sum(
                "settings.set",
                json!({ "key": "island.open_delay_ms", "value": 800 })
            ),
            "settings.set island.open_delay_ms = 800"
        );
        assert_eq!(
            sum(
                "settings.set",
                json!({ "key": "monitor.cards", "value": ["gpu", "cpu"] })
            ),
            "settings.set monitor.cards = [\"gpu\",\"cpu\"]"
        );
        assert_eq!(protection("theme"), Protection::Open);
        assert_eq!(
            sum("settings.set", json!({ "key": "theme", "value": "dark" })),
            "settings.set theme = dark",
            "a key without a section"
        );
        assert_eq!(protection("clipboard.privacy"), Protection::Privacy);
        assert_eq!(
            sum(
                "settings.set",
                json!({ "key": "clipboard.privacy", "value": secret })
            ),
            "settings.set clipboard.privacy"
        );
        assert_eq!(
            protection("agents.reveal_passwords"),
            Protection::AgentSwitch
        );
        assert_eq!(
            sum(
                "settings.set",
                json!({ "key": "agents.reveal_passwords", "value": true })
            ),
            "settings.set agents.reveal_passwords"
        );
        for spec in &registry {
            let text = sum(
                "settings.set",
                json!({ "key": spec.name(), "value": secret }),
            );
            assert_eq!(
                text.contains(secret),
                spec.protection == Protection::Open,
                "{}: {text}",
                spec.name()
            );
            assert!(text.starts_with(&format!("settings.set {}", spec.name())));
        }
        assert_eq!(
            sum("settings.set", json!({ "key": secret, "value": secret })),
            "settings.set",
            "a key outside the registry is the agent's text"
        );
        assert_eq!(sum("settings.set", json!({})), "settings.set");
        assert_eq!(
            sum("settings.reset", json!({ "key": "clipboard.privacy" })),
            "settings.reset clipboard.privacy"
        );
        assert_eq!(
            sum(
                "settings.reset",
                json!({ "key": "island.open_delay_ms", "value": secret })
            ),
            "settings.reset island.open_delay_ms",
            "reset never shows a value"
        );
    }

    #[test]
    fn a_clipboard_summary_never_shows_an_entry_or_a_query() {
        let password = "hunter2-Xk9mP2vL5q";
        for name in [
            "clipboard.copy",
            "clipboard.get",
            "clipboard.pin",
            "clipboard.unpin",
            "clipboard.delete",
            "clipboard.list",
        ] {
            let text = sum(
                name,
                json!({ "entry": password, "query": password, "reveal": true }),
            );
            assert!(!text.contains(password), "{name}: {text}");
            assert!(text.starts_with(name), "{text}");
        }
        assert_eq!(
            sum(
                "clipboard.get",
                json!({ "entry": password, "reveal": true })
            ),
            "clipboard.get reveal=true"
        );
        assert_eq!(
            sum("clipboard.delete", json!({ "entry": "3", "all": true })),
            "clipboard.delete all=true"
        );
        assert_eq!(
            sum("clipboard.list", json!({ "type": "link", "limit": 5 })),
            "clipboard.list type=link limit=5",
            "a word of the schema and a number"
        );
        assert_eq!(
            sum("clipboard.copy", json!({ "entry": ["a", password] })),
            "clipboard.copy"
        );
        assert_eq!(
            sum(
                "clipboard.app_rule",
                json!({ "app": "com.example.Vault", "rule": "never" })
            ),
            "clipboard.app_rule rule=never"
        );
        assert_eq!(
            sum("clipboard.list", json!({ "type": password })),
            "clipboard.list",
            "a word outside the schema"
        );
    }

    #[test]
    fn other_commands_show_their_arguments_on_one_short_line() {
        assert_eq!(
            sum("audio.set", json!({ "app": "Music", "volume": 50 })),
            "audio.set app=Music volume=50"
        );
        assert_eq!(sum("island.close", json!({})), "island.close");
        assert_eq!(sum("island.close", Value::Null), "island.close");
        assert_eq!(
            sum(
                "timer.start",
                json!({ "label": "Tea\nand\tcake", "skip": null })
            ),
            "timer.start label=Tea and cake"
        );
        let exact = "x".repeat(MAX_VALUE_CHARS);
        assert_eq!(
            sum("timer.start", json!({ "label": exact })),
            format!("timer.start label={exact}"),
            "the longest value that is kept whole"
        );
        let long = format!("{exact}y");
        let cut = sum("timer.start", json!({ "label": long }));
        assert_eq!(
            cut,
            format!("timer.start label={}…", "x".repeat(MAX_VALUE_CHARS - 1))
        );
        assert_eq!(
            shown(&json!("ж".repeat(MAX_VALUE_CHARS + 5)))
                .chars()
                .count(),
            MAX_VALUE_CHARS,
            "cut by characters, not bytes"
        );
    }

    #[test]
    fn the_log_lists_rows_newest_first_with_their_age_and_agent() {
        let row = |at, outcome| Row {
            at,
            agent: AgentLabel::new(if at == 100 { "codex" } else { "next_agent" }),
            command: "settings.set".into(),
            summary: "settings.set theme = dark".into(),
            outcome,
        };
        let empty = listing(&[], 100);
        assert_eq!(empty["entries"], json!([]));
        assert_eq!(empty["text"], EMPTY_TEXT);
        let shown = listing(&[row(100, Outcome::Ok), row(40, Outcome::Refused)], 100);
        assert_eq!(
            shown["entries"][1],
            json!({
                "at": 40,
                "agent": "next_agent",
                "command": "settings.set",
                "summary": "settings.set theme = dark",
                "outcome": "refused",
            })
        );
        assert_eq!(
            shown["text"],
            "now         ok       Codex: settings.set theme = dark\n\
             1 min ago   refused  Unknown agent (next_agent): settings.set theme = dark"
        );
        assert_eq!(
            listing(&[row(200, Outcome::Ok)], 100)["text"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .next(),
            Some("now"),
            "a row from a clock that went back"
        );
    }

    #[test]
    fn recent_lines_keep_the_newest_rows_up_to_the_limit() {
        let rows: Vec<Row> = (0..7)
            .map(|n| Row {
                at: 100 - n,
                agent: None,
                command: "timer.start".into(),
                summary: format!("timer.start #{n}"),
                outcome: Outcome::Ok,
            })
            .collect();
        let summaries = |limit| -> Vec<String> {
            lines(&rows, limit, 100)
                .iter()
                .map(|line| line.rsplit(": ").next().unwrap().to_string())
                .collect()
        };
        assert!(lines(&rows, 0, 100).is_empty(), "a limit of 0");
        assert_eq!(summaries(1), ["timer.start #0"], "the newest only");
        assert_eq!(
            summaries(5),
            (0..5)
                .map(|n| format!("timer.start #{n}"))
                .collect::<Vec<_>>()
        );
        assert_eq!(summaries(7).len(), 7, "exactly all");
        assert_eq!(summaries(50).len(), 7, "a limit past the rows");
        assert!(lines(&[], 5, 100).is_empty(), "no rows");
        assert!(lines(&rows, 1, 100)[0].starts_with("now "));
    }

    #[test]
    fn page_rows_keep_the_newest_up_to_the_limit_with_a_minute_age() {
        let row = |at, summary: &str, outcome| Row {
            at,
            agent: AgentLabel::new("claude_desktop"),
            command: "timer.start".into(),
            summary: summary.into(),
            outcome,
        };
        const NOW: u64 = 10_000;
        let long = format!("timer.start label={}…", "x".repeat(MAX_VALUE_CHARS - 1));
        let rows = [
            row(10_000, "island.close", Outcome::Ok),
            row(9_941, "settings.set clipboard.privacy", Outcome::Refused),
            row(9_940, &long, Outcome::Ok),
            row(10_000 - 3600, "", Outcome::Ok),
            row(50_000, "island.open", Outcome::Ok),
        ];
        let shown = labels(&rows, rows.len(), NOW);
        assert_eq!(
            shown,
            [
                "just now · Claude Desktop · ok · island.close".to_string(),
                "just now · Claude Desktop · refused · settings.set clipboard.privacy".into(),
                format!("1 min ago · Claude Desktop · ok · {long}"),
                "1 h ago · Claude Desktop · ok · ".into(),
                "just now · Claude Desktop · ok · island.open".into(),
            ],
            "59 s is still now, a clock that went back too"
        );
        assert!(labels(&rows, 0, NOW).is_empty(), "a limit of 0");
        assert_eq!(labels(&rows, 1, NOW).len(), 1);
        assert_eq!(labels(&rows, 50, NOW).len(), rows.len(), "past the rows");
        assert!(labels(&[], 5, NOW).is_empty(), "no rows");
        assert_eq!(
            empty_label(),
            EMPTY_TEXT,
            "the page says what the command says"
        );
        assert_eq!(Outcome::Failed.label(), Outcome::Failed.word());
    }

    #[test]
    fn an_agents_calls_are_its_own_newest_rows_with_refusals_and_no_other_agent() {
        let row = |at, agent: Option<&str>, summary: &str, outcome| Row {
            at,
            agent: agent.and_then(AgentLabel::new),
            command: summary.split(' ').next().unwrap_or_default().into(),
            summary: summary.into(),
            outcome,
        };
        const NOW: u64 = 10_000;
        let rows = [
            row(10_000, Some("codex"), "timer.start minutes=5", Outcome::Ok),
            row(9_990, Some("claude_code"), "island.open", Outcome::Ok),
            row(9_900, None, "audio.set_volume", Outcome::Ok),
            row(9_880, Some("Codex"), "island.close", Outcome::Ok),
            row(
                9_400,
                Some("codex"),
                "settings.set clipboard.privacy",
                Outcome::Refused,
            ),
            row(
                6_400,
                Some("codex"),
                "clipboard.get reveal=true",
                Outcome::Ok,
            ),
            row(5_000, Some("codex"), "island.close", Outcome::Ok),
        ];
        let codex = |limit| agent_labels(&rows, AgentId::Codex, limit, NOW);
        assert_eq!(
            codex(3),
            [
                "just now · ok · timer.start minutes=5",
                "10 min ago · refused · settings.set clipboard.privacy",
                "1 h ago · ok · clipboard.get reveal=true",
            ],
            "only its own label (not another agent's, an unnamed one or a look-alike), newest \
             first, cut at the limit"
        );
        assert_eq!(codex(50).len(), 4, "past its rows");
        assert_eq!(codex(1), [codex(3)[0].clone()], "a limit of 1");
        assert!(codex(0).is_empty(), "a limit of 0");
        assert!(
            agent_labels(&rows, AgentId::Hermes, 3, NOW).is_empty(),
            "no call yet"
        );
        assert!(
            agent_labels(&[], AgentId::Codex, 3, NOW).is_empty(),
            "an empty log"
        );
    }

    #[test]
    fn a_row_names_a_known_agent_unknown_for_another_label_and_unnamed_without() {
        for (label, want) in [
            (Some("claude_code"), "Claude Code"),
            (Some("hermes"), "Hermes Agent"),
            (Some("Codex"), "Unknown agent (Codex)"),
            (Some("future"), "Unknown agent (future)"),
            (None, "Unnamed agent"),
        ] {
            let label = label.and_then(AgentLabel::new);
            assert_eq!(agent_word(label.as_ref()), want);
            assert_eq!(agent_name(label.as_ref()), want, "the page says it too");
        }
    }

    #[test]
    fn ages_change_unit_at_their_boundaries() {
        for (seconds, want) in [
            (0, "now"),
            (1, "1 s ago"),
            (59, "59 s ago"),
            (60, "1 min ago"),
            (3599, "59 min ago"),
            (3600, "1 h ago"),
            (86_399, "23 h ago"),
            (86_400, "1 d ago"),
            (u64::MAX, &format!("{} d ago", u64::MAX / 86_400)),
        ] {
            assert_eq!(ago(seconds), want, "{seconds}");
        }
    }

    /// The audio module with its real commands and one ready answer to each call.
    #[cfg(target_os = "macos")]
    struct Answers(Result<Value, &'static str>);

    #[cfg(target_os = "macos")]
    impl toolcrab_core::Feature for Answers {
        fn id(&self) -> &'static str {
            "audio"
        }

        fn start(&mut self) -> anyhow::Result<()> {
            Ok(())
        }

        fn stop(&mut self) {}

        fn commands(&self) -> Vec<CommandSpec> {
            toolcrab_audio::AudioFeature::default().commands()
        }

        fn handle(&mut self, _: Command) -> anyhow::Result<Value> {
            self.0.clone().map_err(anyhow::Error::msg)
        }
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_preset_stored_by_an_agent_leaves_a_row_even_when_it_does_not_play(
        cx: &mut gpui::TestAppContext,
    ) {
        let note = json!({ "why": "there is no audio output device", "in_use": true });
        let stored = json!({ "name": "Night", "bands": [1], "not_playing": note });
        let args = json!({ "name": "Night", "app": "Music" });
        let row = "audio.preset_save name=Night app=Music";
        for (answer, rows) in [(Ok(stored), vec![row]), (Err("nothing to save"), vec![])] {
            cx.update(|cx| {
                gpui_component::init(cx);
                let mut settings = toolcrab_core::Settings::default();
                let allowed = Some(setting::AgentPermission::ALLOWED);
                setting::set_agent_permission(&mut settings, "codex", allowed);
                crate::settings::store_for_test(cx, settings);
                let mut registry = toolcrab_core::Registry::default();
                registry.register(Box::new(Answers(answer.clone())));
                assert!(registry.sync(&|_| true).is_empty());
                cx.set_global(crate::Features(registry));
                cx.set_global(AgentLog::default());

                let caller = CallerId {
                    kind: Caller::Mcp,
                    agent: AgentLabel::new("codex"),
                };
                let command = Command::new(toolcrab_audio::PRESET_SAVE, args.clone());
                let given = dispatch(command, caller, cx).map_err(|error| error.message);
                assert_eq!(given, answer.map_err(String::from));
                let logged = cx.global::<AgentLog>().rows.iter();
                let logged: Vec<_> = logged
                    .map(|row| (row.summary.as_str(), row.outcome))
                    .collect();
                let rows: Vec<_> = rows.into_iter().map(|row| (row, Outcome::Ok)).collect();
                assert_eq!(logged, rows);
            });
        }
    }

    #[test]
    fn the_log_keeps_the_newest_rows_up_to_its_capacity_and_counts_the_run() {
        let start = Instant::now();
        let row = |at, outcome| Row {
            at,
            agent: None,
            command: "island.close".into(),
            summary: "island.close".into(),
            outcome,
        };
        let mut log = AgentLog::default();
        let first = log.add(row(0, Outcome::Ok), Act::Changed, start);
        assert_eq!((first.changed, first.refused), (1, 0));
        let second = log.add(
            row(1, Outcome::Refused),
            Act::Refused,
            start + Duration::from_millis(10),
        );
        assert_eq!((second.changed, second.refused), (1, 1));
        assert_eq!(log.run, Some(second));
        for at in 2..(CAPACITY as u64 - 1) {
            log.add(row(at, Outcome::Ok), Act::Changed, start);
        }
        assert_eq!(log.rows.len(), CAPACITY - 1, "one below the capacity");
        log.add(row(CAPACITY as u64 - 1, Outcome::Ok), Act::Changed, start);
        assert_eq!(log.rows.len(), CAPACITY, "full");
        assert_eq!(log.rows.back().unwrap().at, 0);
        for at in CAPACITY as u64..(CAPACITY as u64 + 7) {
            log.add(row(at, Outcome::Ok), Act::Changed, start);
        }
        assert_eq!(log.rows.len(), CAPACITY);
        assert_eq!(
            log.rows.front().unwrap().at,
            CAPACITY as u64 + 6,
            "newest first"
        );
        assert_eq!(log.rows.back().unwrap().at, 7, "the oldest went");
        let fresh = log.add(
            row(99, Outcome::Refused),
            Act::Refused,
            start + RUN_WINDOW * 3,
        );
        assert_eq!(
            (fresh.changed, fresh.refused),
            (0, 1),
            "a pause starts a new run"
        );
    }

    fn file_row(at: u64) -> Row {
        Row {
            at,
            agent: AgentLabel::new("claude_code"),
            command: "timer.start".into(),
            summary: format!("timer.start #{at}"),
            outcome: Outcome::Ok,
        }
    }

    fn file_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_row_survives_a_file_line_unchanged() {
        for (agent, outcome) in [
            (AgentLabel::new("claude_code"), Outcome::Ok),
            (AgentLabel::new("next-agent_2"), Outcome::Refused),
            (None, Outcome::Failed),
        ] {
            let row = Row {
                at: 1_750_000_000,
                agent,
                command: "settings.set".into(),
                summary: "settings.set theme = \"dark\" ü…".into(),
                outcome,
            };
            let line = encode(&row);
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(decode(&line), Some(row), "{line}");
        }
        assert_eq!(
            encode(&file_row(7)),
            r#"{"at":7,"agent":"claude_code","command":"timer.start","summary":"timer.start #7","outcome":"ok"}"#,
            "the fields agents.log lists, no more"
        );
    }

    #[test]
    fn a_row_with_a_label_that_is_not_an_agent_label_is_skipped() {
        let line = |agent: Value| {
            json!({ "at": 1, "agent": agent, "command": "c", "summary": "s", "outcome": "ok" })
                .to_string()
        };
        assert_eq!(decode(&line(Value::Null)).unwrap().agent, None, "unnamed");
        for bad in [
            json!("has space"),
            json!(""),
            json!("x".repeat(33)),
            json!(7),
        ] {
            assert_eq!(decode(&line(bad.clone())), None, "{bad}");
        }
        let forged =
            json!({ "at": 1, "agent": null, "command": "c", "summary": "a\nb", "outcome": "ok" });
        assert_eq!(decode(&forged.to_string()), None, "a row on two lines");
        let outcome =
            json!({ "at": 1, "agent": null, "command": "c", "summary": "s", "outcome": "maybe" });
        assert_eq!(decode(&outcome.to_string()), None);
    }

    #[test]
    fn load_skips_broken_lines_and_reads_a_missing_file_as_empty() {
        let dir = TempDir::new("agent-log-broken");
        let path = dir.join(FILE_NAME);
        assert_eq!(load(&path).unwrap(), (VecDeque::new(), 0, false), "no file");
        let mut text = format!("{}\n", encode(&file_row(1)));
        text.push_str("not json\n{\"at\":2}\n");
        text.push_str(&format!("{}\n", encode(&file_row(3))));
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(b"\xff\xfe\n");
        bytes.extend_from_slice(format!("{}\n", encode(&file_row(4))).as_bytes());
        bytes.extend_from_slice(b"{\"at\":5,\"agent\""); // a line cut off by a crash
        std::fs::write(&path, bytes).unwrap();
        let (rows, lines, torn) = load(&path).unwrap();
        assert_eq!(
            rows,
            [file_row(4), file_row(3), file_row(1)],
            "newest first"
        );
        assert_eq!(lines, 7);
        assert!(torn, "the last line lacks its end");
    }

    #[test]
    fn load_keeps_the_newest_rows_up_to_the_capacity() {
        let dir = TempDir::new("agent-log-load-cap");
        let path = dir.join(FILE_NAME);
        let total = CAPACITY as u64 + 20;
        let text: String = (0..total).map(|at| encode(&file_row(at)) + "\n").collect();
        std::fs::write(&path, text).unwrap();
        let (rows, lines, torn) = load(&path).unwrap();
        assert_eq!(lines, total as usize);
        assert!(!torn);
        assert_eq!(rows.len(), CAPACITY);
        assert_eq!(rows.front(), Some(&file_row(total - 1)), "the newest first");
        assert_eq!(rows.back(), Some(&file_row(20)), "the oldest kept");
    }

    #[test]
    fn an_appended_row_loads_back_and_the_file_is_trimmed_past_twice_the_capacity() {
        let dir = TempDir::new("agent-log-append");
        let path = dir.join("state").join(FILE_NAME);
        append(&path, &file_row(1), false).unwrap();
        assert_eq!(
            load(&path).unwrap(),
            (VecDeque::from([file_row(1)]), 1, false)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }

        std::fs::remove_file(&path).unwrap();
        let mut log = AgentLog {
            file: Some(LogFile {
                path: path.clone(),
                lines: 0,
                torn: false,
            }),
            ..AgentLog::default()
        };
        let start = Instant::now();
        for at in 0..2 * CAPACITY as u64 {
            log.add(file_row(at), Act::Changed, start);
        }
        assert_eq!(file_lines(&path).len(), 2 * CAPACITY, "not yet past twice");
        log.add(file_row(2 * CAPACITY as u64), Act::Changed, start);
        let lines = file_lines(&path);
        assert_eq!(lines.len(), CAPACITY, "rewritten to the capacity");
        assert_eq!(
            lines[0],
            encode(&file_row(CAPACITY as u64 + 1)),
            "oldest first"
        );
        assert_eq!(lines[CAPACITY - 1], encode(&file_row(2 * CAPACITY as u64)));
        assert_eq!(log.file.as_ref().unwrap().lines, CAPACITY);
        log.add(file_row(9_999), Act::Changed, start);
        assert_eq!(file_lines(&path).len(), CAPACITY + 1, "appends again");
        let (rows, ..) = load(&path).unwrap();
        assert_eq!(rows, log.rows, "the file gives back what memory holds");
        assert!(!log.reported);
    }

    #[test]
    fn an_append_after_a_torn_last_line_ends_it_first() {
        let dir = TempDir::new("agent-log-torn");
        let path = dir.join(FILE_NAME);
        let text = format!("{}\n{{\"at\":2,\"agent\"", encode(&file_row(1)));
        std::fs::write(&path, text).unwrap();
        let (_, lines, torn) = load(&path).unwrap();
        assert!(torn);
        let mut file = LogFile { path, lines, torn };
        file.save(&VecDeque::from([file_row(3)])).unwrap();
        file.save(&VecDeque::from([file_row(4)])).unwrap();
        let (rows, lines, torn) = load(&file.path).unwrap();
        assert_eq!(rows, [file_row(4), file_row(3), file_row(1)]);
        assert_eq!((lines, torn), (4, false), "one end added, no empty line");
    }

    #[test]
    fn a_failed_write_is_reported_once_and_keeps_the_row_in_memory() {
        let dir = TempDir::new("agent-log-fails");
        let blocker = dir.join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let mut log = AgentLog {
            file: Some(LogFile {
                path: blocker.join(FILE_NAME),
                lines: 0,
                torn: false,
            }),
            ..AgentLog::default()
        };
        log.add(file_row(1), Act::Changed, Instant::now());
        log.add(file_row(2), Act::Changed, Instant::now());
        assert!(log.reported);
        assert_eq!(log.rows, [file_row(2), file_row(1)]);
    }

    /// A value for every property of `spec`: the first schema word, the lowest number, `true`,
    /// and for free text and untyped values a marker that names the property.
    fn sample_args(spec: &CommandSpec) -> Value {
        let mut args = serde_json::Map::new();
        for (key, schema) in spec.properties() {
            let value = match (schema["type"].as_str(), schema["enum"].get(0)) {
                (_, Some(word)) => word.clone(),
                (Some("integer"), _) => json!(schema["minimum"].as_i64().unwrap_or(7)),
                (Some("boolean"), _) => json!(true),
                (Some("string"), _) => json!(format!("<{key}>")),
                _ => json!(["<a>", "<b>"]),
            };
            args.insert(key, value);
        }
        Value::Object(args)
    }

    /// The row and the notice of each logged command, called by an agent with `sample_args`
    /// (`name: notice | summary`) and with arguments the schema would refuse (`name odd:`),
    /// then `settings.set` and `settings.reset` of each kind of key.
    const LOGGED: &str = r#"clipboard.get: revealed | clipboard.get reveal=true
clipboard.get odd: clipboard.get x_number=1.5
clipboard.copy: changed | clipboard.copy plain=true
clipboard.copy odd: clipboard.copy x_number=1.5
clipboard.pin: changed | clipboard.pin
clipboard.pin odd: clipboard.pin x_number=1.5
clipboard.unpin: changed | clipboard.unpin
clipboard.unpin odd: clipboard.unpin x_number=1.5
clipboard.delete: changed | clipboard.delete
clipboard.delete odd: clipboard.delete x_number=1.5
clipboard.clear: changed | clipboard.clear all=true
clipboard.clear odd: clipboard.clear x_number=1.5
clipboard.app_rule: changed | clipboard.app_rule rule=never
clipboard.app_rule odd: clipboard.app_rule x_number=1.5
clipboard.select_app: changed | clipboard.select_app rule=everywhere
clipboard.select_app odd: clipboard.select_app x_number=1.5
launcher.open: changed | launcher.open app=<app>
launcher.open odd: launcher.open app=<app> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.set: changed | audio.set app=<app> volume=0
audio.set odd: audio.set app=<app> volume=<volume> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.balance: changed | audio.balance app=<app> balance=-100
audio.balance odd: audio.balance app=<app> balance=<balance> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.equalizer: changed | audio.equalizer app=<app> preset=flat saved=<saved> bands=["<a>","<b>"] points=["<a>","<b>"]
audio.equalizer odd: audio.equalizer app=<app> preset=<preset> saved=<saved> bands=<bands> points=<points> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.master_equalizer: changed | audio.master_equalizer preset=flat saved=<saved> bands=["<a>","<b>"] points=["<a>","<b>"]
audio.master_equalizer odd: audio.master_equalizer preset=<preset> saved=<saved> bands=<bands> points=<points> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.preset_save: changed | audio.preset_save name=<name> app=<app> master=true bands=["<a>","<b>"] points=["<a>","<b>"] replace=true
audio.preset_save odd: audio.preset_save name=<name> app=<app> master=<master> bands=<bands> points=<points> replace=<replace> x_list=["<a>"] x_object={"a":"<b>"} …
audio.preset_rename: changed | audio.preset_rename preset=<preset> name=<name>
audio.preset_rename odd: audio.preset_rename preset=<preset> name=<name> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.preset_delete: changed | audio.preset_delete preset=<preset>
audio.preset_delete odd: audio.preset_delete preset=<preset> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.mute: changed | audio.mute app=<app> muted=true
audio.mute odd: audio.mute app=<app> muted=<muted> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.mute_all: changed | audio.mute_all muted=true
audio.mute_all odd: audio.mute_all muted=<muted> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.mic_mute: changed | audio.mic_mute muted=true
audio.mic_mute odd: audio.mic_mute muted=<muted> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.device_balance: changed | audio.device_balance balance=-100
audio.device_balance odd: audio.device_balance balance=<balance> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.set_output: changed | audio.set_output device=<device>
audio.set_output odd: audio.set_output device=<device> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.app_output: changed | audio.app_output app=<app> device=<device>
audio.app_output odd: audio.app_output app=<app> device=<device> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
audio.reset: changed | audio.reset app=<app>
audio.reset odd: audio.reset app=<app> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
awake.set: changed | awake.set on=true
awake.set odd: awake.set on=<on> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
color.pick: changed | color.pick
color.pick odd: color.pick x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
color.clear: changed | color.clear
color.clear odd: color.clear x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
color.set: changed | color.set color=<color>
color.set odd: color.set color=<color> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
color.remove: changed | color.remove color=<color>
color.remove odd: color.remove color=<color> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
color.copy: changed | color.copy format=hex
color.copy odd: color.copy format=<format> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
processes.stop: changed | processes.stop pid=2 port=0 started_us=7 force=true
processes.stop odd: processes.stop pid=<pid> port=<port> started_us=<started_us> force=<force> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
text.model_download: changed | text.model_download id=<id>
text.model_download odd: text.model_download id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
text.model_cancel: changed | text.model_cancel
text.model_cancel odd: text.model_cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
text.model_delete: changed | text.model_delete id=<id>
text.model_delete odd: text.model_delete id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.toggle: changed | dictation.toggle
dictation.toggle odd: dictation.toggle x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.start: changed | dictation.start
dictation.start odd: dictation.start x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.stop: changed | dictation.stop quiet=true ending=review
dictation.stop odd: dictation.stop quiet=<quiet> ending=<ending> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.discard: changed | dictation.discard
dictation.discard odd: dictation.discard x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.pause: changed | dictation.pause
dictation.pause odd: dictation.pause x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.resume: changed | dictation.resume
dictation.resume odd: dictation.resume x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.note_close: changed | dictation.note_close
dictation.note_close odd: dictation.note_close x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.copy: changed | dictation.copy id=<id>
dictation.copy odd: dictation.copy id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.paste: changed | dictation.paste id=<id>
dictation.paste odd: dictation.paste id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.retry: changed | dictation.retry id=<id>
dictation.retry odd: dictation.retry id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.delete: changed | dictation.delete id=<id>
dictation.delete odd: dictation.delete id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.edit: changed | dictation.edit
dictation.edit odd: dictation.edit x_number=1.5
dictation.play: changed | dictation.play id=<id> from_ms=0
dictation.play odd: dictation.play id=<id> from_ms=<from_ms> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.play_stop: changed | dictation.play_stop
dictation.play_stop odd: dictation.play_stop x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.model_download: changed | dictation.model_download
dictation.model_download odd: dictation.model_download x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.model_cancel: changed | dictation.model_cancel
dictation.model_cancel odd: dictation.model_cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.model_delete: changed | dictation.model_delete id=<id>
dictation.model_delete odd: dictation.model_delete id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.text_model_download: changed | dictation.text_model_download id=<id>
dictation.text_model_download odd: dictation.text_model_download id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.text_model_cancel: changed | dictation.text_model_cancel
dictation.text_model_cancel odd: dictation.text_model_cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.text_model_delete: changed | dictation.text_model_delete id=<id>
dictation.text_model_delete odd: dictation.text_model_delete id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.tag_add: changed | dictation.tag_add id=<id> tag=<tag>
dictation.tag_add odd: dictation.tag_add id=<id> tag=<tag> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.tag_remove: changed | dictation.tag_remove id=<id> tag=<tag>
dictation.tag_remove odd: dictation.tag_remove id=<id> tag=<tag> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.tag_rename: changed | dictation.tag_rename tag=<tag> name=<name>
dictation.tag_rename odd: dictation.tag_rename tag=<tag> name=<name> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.tag_delete: changed | dictation.tag_delete tag=<tag>
dictation.tag_delete odd: dictation.tag_delete tag=<tag> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.replacement_add: changed | dictation.replacement_add heard=<heard> written=<written>
dictation.replacement_add odd: dictation.replacement_add heard=<heard> written=<written> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.replacement_remove: changed | dictation.replacement_remove heard=<heard>
dictation.replacement_remove odd: dictation.replacement_remove heard=<heard> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.replacement_builtin: changed | dictation.replacement_builtin heard=<heard> written=<written> on=true
dictation.replacement_builtin odd: dictation.replacement_builtin heard=<heard> written=<written> on=<on> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.voice_phrase_add: changed | dictation.voice_phrase_add command=stop phrase=<phrase>
dictation.voice_phrase_add odd: dictation.voice_phrase_add command=<command> phrase=<phrase> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.voice_phrase_remove: changed | dictation.voice_phrase_remove command=stop phrase=<phrase>
dictation.voice_phrase_remove odd: dictation.voice_phrase_remove command=<command> phrase=<phrase> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.voice_command_add: changed | dictation.voice_command_add effect=insert ending=as_set
dictation.voice_command_add odd: dictation.voice_command_add x_number=1.5
dictation.voice_command_update: changed | dictation.voice_command_update effect=insert ending=as_set
dictation.voice_command_update odd: dictation.voice_command_update x_number=1.5
dictation.voice_command_remove: changed | dictation.voice_command_remove id=<id>
dictation.voice_command_remove odd: dictation.voice_command_remove id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.delete_prompts: changed | dictation.delete_prompts
dictation.delete_prompts odd: dictation.delete_prompts x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.dismiss_language_hint: changed | dictation.dismiss_language_hint
dictation.dismiss_language_hint odd: dictation.dismiss_language_hint x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.probe_start: changed | dictation.probe_start
dictation.probe_start odd: dictation.probe_start x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.probe_stop: changed | dictation.probe_stop
dictation.probe_stop odd: dictation.probe_stop x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.probe_cancel: changed | dictation.probe_cancel
dictation.probe_cancel odd: dictation.probe_cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.review_paste: changed | dictation.review_paste send=true
dictation.review_paste odd: dictation.review_paste x_number=1.5
dictation.review_copy: changed | dictation.review_copy
dictation.review_copy odd: dictation.review_copy x_number=1.5
dictation.review_close: changed | dictation.review_close
dictation.review_close odd: dictation.review_close x_number=1.5
dictation.review_hold: changed | dictation.review_hold id=<id>
dictation.review_hold odd: dictation.review_hold id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.review_continue: changed | dictation.review_continue at=0
dictation.review_continue odd: dictation.review_continue x_number=1.5
dictation.action_run: changed | dictation.action_run to=es
dictation.action_run odd: dictation.action_run x_number=1.5
dictation.action_cancel: changed | dictation.action_cancel
dictation.action_cancel odd: dictation.action_cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.undo: changed | dictation.undo id=<id>
dictation.undo odd: dictation.undo id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.action_add: changed | dictation.action_add
dictation.action_add odd: dictation.action_add x_number=1.5
dictation.action_update: changed | dictation.action_update
dictation.action_update odd: dictation.action_update x_number=1.5
dictation.action_reset: changed | dictation.action_reset action=<action>
dictation.action_reset odd: dictation.action_reset action=<action> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
dictation.action_remove: changed | dictation.action_remove action=<action>
dictation.action_remove odd: dictation.action_remove action=<action> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.model_download: changed | read_aloud.model_download
read_aloud.model_download odd: read_aloud.model_download x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.model_cancel: changed | read_aloud.model_cancel
read_aloud.model_cancel odd: read_aloud.model_cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.model_delete: changed | read_aloud.model_delete
read_aloud.model_delete odd: read_aloud.model_delete x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.read_clipboard: changed | read_aloud.read_clipboard
read_aloud.read_clipboard odd: read_aloud.read_clipboard x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.read_selection: changed | read_aloud.read_selection
read_aloud.read_selection odd: read_aloud.read_selection x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.stop: changed | read_aloud.stop
read_aloud.stop odd: read_aloud.stop
read_aloud.pause: changed | read_aloud.pause
read_aloud.pause odd: read_aloud.pause x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.resume: changed | read_aloud.resume
read_aloud.resume odd: read_aloud.resume x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.previous: changed | read_aloud.previous
read_aloud.previous odd: read_aloud.previous x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.repeat: changed | read_aloud.repeat
read_aloud.repeat odd: read_aloud.repeat x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
read_aloud.seek: changed | read_aloud.seek
read_aloud.seek odd: read_aloud.seek
read_aloud.play_sample: changed | read_aloud.play_sample language=en voice=<voice>
read_aloud.play_sample odd: read_aloud.play_sample language=<language> voice=<voice> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.start: changed | timer.start duration=<duration> label=<label>
timer.start odd: timer.start duration=<duration> label=<label> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.pause: changed | timer.pause id=1
timer.pause odd: timer.pause id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.resume: changed | timer.resume id=1
timer.resume odd: timer.resume id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.add: changed | timer.add id=1 duration=<duration>
timer.add odd: timer.add id=<id> duration=<duration> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.restart: changed | timer.restart id=1
timer.restart odd: timer.restart id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.cancel: changed | timer.cancel id=1
timer.cancel odd: timer.cancel id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.dismiss: changed | timer.dismiss id=1
timer.dismiss odd: timer.dismiss id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.pin: changed | timer.pin id=1
timer.pin odd: timer.pin id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
timer.unpin: changed | timer.unpin id=1
timer.unpin odd: timer.unpin id=<id> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
media.play_pause: changed | media.play_pause
media.play_pause odd: media.play_pause x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
media.next: changed | media.next
media.next odd: media.next x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
media.previous: changed | media.previous
media.previous odd: media.previous x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
settings.set: changed | settings.set
settings.set odd: settings.set
settings.reset: changed | settings.reset
settings.reset odd: settings.reset
island.open: changed | island.open section=clipboard
island.open odd: island.open section=<section> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
island.close: changed | island.close
island.close odd: island.close x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
popover.open: changed | popover.open section=clipboard
popover.open odd: popover.open section=<section> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
popover.close: changed | popover.close
popover.close odd: popover.close x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
launcher_window.open: changed | launcher_window.open
launcher_window.open odd: launcher_window.open x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
launcher_window.close: changed | launcher_window.close
launcher_window.close odd: launcher_window.close x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
window.open: changed | window.open tool=home page=general
window.open odd: window.open tool=<tool> page=<page> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
window.close: changed | window.close window=main
window.close odd: window.close window=<window> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
widgets.add: changed | widgets.add place=island widget=cpu
widgets.add odd: widgets.add place=<place> widget=<widget> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
widgets.remove: changed | widgets.remove place=island widget=cpu
widgets.remove odd: widgets.remove place=<place> widget=<widget> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
widgets.move: changed | widgets.move place=island widget=cpu position=1
widgets.move odd: widgets.move place=<place> widget=<widget> position=<position> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
widgets.wide: changed | widgets.wide place=island widget=cpu on=true
widgets.wide odd: widgets.wide place=<place> widget=<widget> on=<on> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
agents.permit: changed | agents.permit agent=claude_code decision=allowed clipboard_reads=true
agents.permit odd: agents.permit agent=<agent> decision=<decision> clipboard_reads=<clipboard_reads> x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
update.install: changed | update.install
update.install odd: update.install x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
update.skip: changed | update.skip
update.skip odd: update.skip x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
update.later: changed | update.later
update.later odd: update.later x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
update.restart: changed | update.restart
update.restart odd: update.restart x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
update.cancel: changed | update.cancel
update.cancel odd: update.cancel x_list=["<a>"] x_object={"a":"<b>"} x_number=1.5
report.open: changed | report.open
report.open odd: report.open x_number=1.5
settings.set: settings.set island.open_delay_ms = 800
settings.reset: settings.reset island.open_delay_ms
settings.set: settings.set theme = dark
settings.reset: settings.reset theme
settings.set: settings.set monitor.cards = ["gpu","cpu"]
settings.reset: settings.reset monitor.cards
settings.set: settings.set clipboard.privacy
settings.reset: settings.reset clipboard.privacy
settings.set: settings.set agents.reveal_passwords
settings.reset: settings.reset agents.reveal_passwords
settings.set: settings.set
settings.reset: settings.reset
refused: blocked"#;

    #[test]
    fn every_logged_command_keeps_its_row_and_notice_byte_for_byte() {
        let notice_of = |act| {
            let run = next_run(None, Instant::now(), act);
            match notice(&run).detail {
                Some(toolcrab_core::notice::Detail::Text(text)) => {
                    toolcrab_island::ui::label_text(&text)
                }
                other => panic!("{other:?}"),
            }
        };
        let mut lines = Vec::new();
        for spec in every_spec() {
            let args = sample_args(&spec);
            if !seen(Caller::Mcp, Some(&spec), &args, Outcome::Ok) {
                assert!(
                    spec.effect == Effect::ReadOnly,
                    "{}: only reads stay out",
                    spec.name
                );
                continue;
            }
            let row = summary(&spec.name, &args, Some(&spec), spec.log_args(), &registry());
            let act = notice_of(Act::of(Some(&spec), Outcome::Ok));
            lines.push(format!("{}: {act} | {row}", spec.name));
            // A refused call may carry what the schema would refuse: words outside it, any
            // shape, unknown keys.
            let mut odd: serde_json::Map<String, Value> = spec
                .properties()
                .keys()
                .map(|key| (key.clone(), json!(format!("<{key}>"))))
                .collect();
            odd.insert("x_list".into(), json!(["<a>"]));
            odd.insert("x_object".into(), json!({ "a": "<b>" }));
            odd.insert("x_null".into(), Value::Null);
            odd.insert("x_number".into(), json!(1.5));
            let odd = Value::Object(odd);
            let row = summary(&spec.name, &odd, Some(&spec), spec.log_args(), &registry());
            lines.push(format!("{} odd: {row}", spec.name));
        }
        for (key, value) in [
            ("island.open_delay_ms", json!(800)),
            ("theme", json!("dark")),
            ("monitor.cards", json!(["gpu", "cpu"])),
            ("clipboard.privacy", json!(true)),
            ("agents.reveal_passwords", json!(true)),
            ("no.such", json!(1)),
        ] {
            let args = json!({ "key": key, "value": value });
            for name in [settings_commands::SET, settings_commands::RESET] {
                lines.push(format!("{name}: {}", sum(name, args.clone())));
            }
        }
        lines.push(format!(
            "refused: {}",
            notice_of(Act::of(None, Outcome::Refused))
        ));
        let text = lines.join("\n");
        assert_eq!(text, LOGGED, "\n{text}\n");
    }

    #[test]
    fn every_command_the_log_can_show_declares_what_its_row_shows() {
        use toolcrab_core::When;
        let mut declared: Vec<String> = Vec::new();
        for spec in every_spec() {
            let logged =
                spec.effect != Effect::ReadOnly || spec.params.get("x-private-flag").is_some();
            if !logged {
                continue;
            }
            let Some(log) = spec.rules.log else {
                panic!(
                    "{}: a command an agent's call of is logged must say what its row shows \
                     (`CommandSpec::logs`): `Safe` for anything private, `All` only when every \
                     argument is harmless to show",
                    spec.name
                );
            };
            if let LogArgs::Setting { key, value } = log {
                let properties = spec.properties();
                assert!(properties.contains_key(key), "{}: {key}", spec.name);
                assert!(
                    value.is_none_or(|value| properties.contains_key(value)),
                    "{}",
                    spec.name
                );
            }
            if log != LogArgs::All {
                declared.push(format!("{} {log:?}", spec.name));
            }
        }
        assert_eq!(
            declared,
            [
                "clipboard.get Safe",
                "clipboard.copy Safe",
                "clipboard.pin Safe",
                "clipboard.unpin Safe",
                "clipboard.delete Safe",
                "clipboard.clear Safe",
                "clipboard.app_rule Safe",
                "clipboard.select_app Safe",
                "dictation.edit Safe",
                "dictation.voice_command_add Safe",
                "dictation.voice_command_update Safe",
                "dictation.review_paste Safe",
                "dictation.review_copy Safe",
                "dictation.review_close Safe",
                "dictation.review_continue Safe",
                "dictation.action_run Safe",
                "dictation.action_add Safe",
                "dictation.action_update Safe",
                "read_aloud.stop Nothing",
                "read_aloud.seek Nothing",
                "settings.set Setting { key: \"key\", value: Some(\"value\") }",
                "settings.reset Setting { key: \"key\", value: None }",
                "report.open Safe",
            ],
            "every other logged command shows all its arguments, as reviewed"
        );
        let registry = registry();
        let mut gated = Vec::new();
        for spec in every_spec() {
            for gate in &spec.rules.gates {
                gated.push(format!("{} {:?} {}", spec.name, gate.when, gate.switch));
                let switch = setting::find(&registry, gate.switch).unwrap();
                assert_eq!(switch.protection, Protection::AgentSwitch, "{}", spec.name);
                assert!(gate.refusal.starts_with("Refused: "), "{}", spec.name);
                assert_eq!(gate.refusal.matches("{switch}").count(), 1, "{}", spec.name);
                match gate.when {
                    When::ReadsPrivate => {
                        assert!(spec.params.get("x-private-flag").is_some(), "{}", spec.name)
                    }
                    When::NamesPrivate(arg) => {
                        assert_eq!(spec.properties()[arg]["type"], "string", "{}", spec.name)
                    }
                    When::Always => {}
                }
            }
        }
        assert_eq!(
            gated,
            [
                "clipboard.get ReadsPrivate agents.reveal_passwords",
                "clipboard.copy NamesPrivate(\"entry\") agents.reveal_passwords",
                "processes.stop Always processes.agent_stop",
            ],
            "the switches agents need, as reviewed"
        );
    }

    #[test]
    fn an_undeclared_command_shows_only_flags_numbers_and_schema_words() {
        let spec = CommandSpec {
            params: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["a", "b"] },
                    "text": { "type": "string" },
                },
            }),
            ..CommandSpec::without_params("demo.add", "", Effect::Changes)
        };
        let args = json!({
            "kind": "a",
            "text": "Xk9mP2vL5q",
            "on": true,
            "n": 3,
            "list": ["Xk9mP2vL5q"],
            "object": { "a": "Xk9mP2vL5q" },
            "none": null,
        });
        assert_eq!(spec.log_args(), LogArgs::Safe);
        let row = summary(&spec.name, &args, Some(&spec), spec.log_args(), &[]);
        assert_eq!(row, "demo.add kind=a on=true n=3");
        assert_eq!(
            summary(&spec.name, &args, None, spec.log_args(), &[]),
            "demo.add on=true n=3",
            "no schema, no word"
        );
        assert_eq!(
            summary(
                &spec.name,
                &json!({ "kind": "c" }),
                Some(&spec),
                LogArgs::Safe,
                &[]
            ),
            "demo.add",
            "a word outside the schema"
        );
        assert_eq!(logged_args("demo.add"), LogArgs::Safe, "unknown: safe");
    }

    #[test]
    fn an_undeclared_command_name_is_logged_short_and_on_one_line() {
        let forged = "x\n1 min ago   ok       Codex: settings.set agents.privacy_write = true";
        let logged = logged_name(forged.to_string());
        assert!(!logged.contains('\n'), "{logged}");
        assert!(logged.chars().count() <= MAX_NAME_CHARS, "{logged}");
        let row = Row {
            at: 0,
            agent: None,
            summary: logged.clone(),
            command: logged,
            outcome: Outcome::Refused,
        };
        assert_eq!(lines([&row], 1, 0).len(), 1);
        assert_eq!(lines([&row], 1, 0)[0].lines().count(), 1);

        let huge = logged_name("a".repeat(1 << 20));
        assert_eq!(huge.chars().count(), MAX_NAME_CHARS);
        assert!(huge.ends_with('…'));

        let declared = every_spec()[0].name.to_string();
        assert_eq!(logged_name(declared.clone()), declared);
    }

    #[test]
    fn every_row_of_a_hostile_call_decodes_from_its_file_line() {
        let hostile = "a\u{0}b\nc\r\u{1b}[2J\u{7f}\u{85}\u{2028}d";
        let mut args = serde_json::Map::new();
        args.insert(hostile.into(), json!(hostile));
        args.insert("k".repeat(1 << 20), json!(1));
        for n in 0..20 {
            args.insert(format!("{hostile}{n}\n"), json!({ hostile: [hostile] }));
        }
        let args = Value::Object(args);
        let name = format!("{hostile}{}", "n".repeat(1 << 16));
        for log in [LogArgs::Safe, LogArgs::All] {
            let command = logged_name(name.clone());
            let row = Row {
                at: 1,
                agent: None,
                summary: summary(&command, &args, None, log, &[]),
                command,
                outcome: Outcome::Refused,
            };
            let line = encode(&row);
            assert_eq!(decode(&line), Some(row.clone()), "{log:?}: {line}");
            assert_eq!(lines([&row], 1, 0)[0].lines().count(), 1, "{line}");
        }
    }

    #[test]
    fn a_summary_caps_its_keys_its_arguments_and_its_length() {
        let key = "k".repeat(MAX_KEY_CHARS + 10);
        assert_eq!(
            summary("demo", &json!({ key: 1 }), None, LogArgs::Safe, &[]),
            format!("demo {}…=1", "k".repeat(MAX_KEY_CHARS - 1))
        );

        let numbered = |count: usize| {
            let args: serde_json::Map<String, Value> =
                (0..count).map(|n| (format!("a{n:02}"), json!(n))).collect();
            summary("demo", &Value::Object(args), None, LogArgs::Safe, &[])
        };
        let first: Vec<String> = (0..MAX_ARGS_SHOWN)
            .map(|n| format!("a{n:02}={n}"))
            .collect();
        assert_eq!(
            numbered(MAX_ARGS_SHOWN),
            format!("demo {}", first.join(" "))
        );
        assert_eq!(
            numbered(MAX_ARGS_SHOWN + 3),
            format!("demo {} …", first.join(" "))
        );

        let long: serde_json::Map<String, Value> = (0..MAX_ARGS_SHOWN)
            .map(|n| {
                (
                    format!("{n}{}", "k".repeat(MAX_KEY_CHARS)),
                    json!("v".repeat(99)),
                )
            })
            .collect();
        let row = summary("demo", &Value::Object(long), None, LogArgs::All, &[]);
        assert_eq!(row.chars().count(), MAX_SUMMARY_CHARS, "{row}");
        assert!(row.ends_with('…'));
    }

    #[test]
    fn the_log_command_is_read_only_and_takes_no_arguments() {
        let spec = spec();
        assert!(
            spec.description.contains(&format!("at most {LISTED}")),
            "the description names LISTED"
        );
        assert_eq!(spec.effect, Effect::ReadOnly);
        assert_eq!(validate_args(&spec, &json!({})), Ok(()));
        assert!(validate_args(&spec, &json!({ "limit": 5 })).is_err());
        assert!(
            settings_commands::app_specs()
                .iter()
                .any(|spec| spec.name == LOG),
            "listed with the app's commands"
        );
    }
}
