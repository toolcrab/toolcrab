//! CLI client mode: `toolcrab <feature> <command> [positional...] [--key value] [--flag]`.
//! It asks the running app for its command specs, builds a [`Command`] from argv with them,
//! sends it over the socket and prints the result. It never starts GPUI.
//!
//! Rules (all derived from the specs, nothing per command):
//! - `--key value` or `--key=value`; `-` in a key stands for `_` in the parameter name.
//! - A boolean parameter is a bare `--flag` (or `--flag=true|false`).
//! - Words that are not options fill the spec's `x-positional` parameters in order.
//! - A value may start with a single `-` (e.g. `-5`); a value starting with `--` must be
//!   written as `--key=--value`. Everything after a lone `--` is positional.
//! - `--json`, `--out <path>`, `--help` and a lone `--version` / `-V` belong to the CLI itself.
//!
//! Exit codes: 0 ok, 1 command error, 2 usage error, 3 app not running.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use toolcrab_core::{COMMANDS_COMMAND, Command, CommandSpec};

use crate::agents::detect::{self, Detection};
use crate::agents::{Os, RealSystem, connect, status_bridge};
use crate::settings_commands::CAPABILITIES;
use crate::uninstall::{self, Stopped};
use toolcrab_ipc::{Endpoint, NotRunning, Request, Response};

pub const EXIT_OK: i32 = 0;
pub const EXIT_COMMAND_ERROR: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_RUNNING: i32 = 3;

/// The flag of a start at login: the app starts with its tray icon only, and a start while it
/// runs already ends quietly instead of opening its window.
pub const BACKGROUND: &str = "--background";

/// How `args` start the app, when they start it rather than run a CLI command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Opens the main window, or asks the running app to.
    Window,
    /// [`BACKGROUND`]: opens no window.
    Background,
    /// [`toolcrab_update::service::AFTER_UPDATE_ARG`], the new version started by the old one: like
    /// `Window`, after waiting for the old instance to quit ([`crate::ipc::start_when_free`]).
    AfterUpdate,
}

/// `Some` for no arguments or only one of the start flags; anything else is a CLI call.
pub fn app_start(args: &[String]) -> Option<Start> {
    match args {
        [] => Some(Start::Window),
        [flag] if flag == BACKGROUND => Some(Start::Background),
        [flag] if flag == toolcrab_update::service::AFTER_UPDATE_ARG => Some(Start::AfterUpdate),
        _ => None,
    }
}

/// One parsed CLI call.
#[derive(Debug, PartialEq)]
pub struct Invocation {
    pub command: Command,
    /// Print the raw JSON result.
    pub json: bool,
    /// Write the result's file (`path`) or `text` to this path.
    pub out: Option<PathBuf>,
}

/// Runs the CLI with `args` (without the program name) and returns the exit code.
pub fn run(args: &[String]) -> i32 {
    if version_call(args) {
        return print_text(&version_text()).err().unwrap_or(EXIT_OK);
    }
    if let Some(call) = doctor_call(args) {
        return run_local(call, crate::doctor::run);
    }
    if let Some(call) = report_call(args) {
        return run_local(call, crate::crash::run_cli);
    }
    if let Some(call) = disconnect_agents_call(args) {
        return run_local(call.map(|()| false), |_| disconnect_agents());
    }
    if let Some(call) = uninstall::call(args) {
        return run_local(call, uninstall_here);
    }
    let endpoint = match crate::ipc::endpoint() {
        Ok(endpoint) => endpoint,
        Err(error) => {
            eprintln!("toolcrab: {error:#}");
            return EXIT_COMMAND_ERROR;
        }
    };
    let specs = fetch_specs(&endpoint);
    if let Some(topic) = help_topic(args) {
        return print_help(&topic, specs.as_deref().ok());
    }
    let specs = match specs {
        Ok(specs) => specs,
        Err(failure) => return fail(failure),
    };
    let invocation = match parse(args, &specs) {
        Ok(invocation) => invocation,
        Err(message) => {
            eprintln!("toolcrab: {message}\nRun `toolcrab --help` for usage.");
            return EXIT_USAGE;
        }
    };
    let mut run_command = |command: Command| run_one(&endpoint, &command);
    let result = run_command(invocation.command.clone()).and_then(|first| {
        crate::poll::follow(first, &mut run_command, &mut std::thread::sleep, || {
            Failure {
                exit: EXIT_COMMAND_ERROR,
                message: "no answer in time; the command may still finish in the app".into(),
            }
        })
    });
    match result {
        Ok(result) => print_result(&invocation, &result, &specs),
        Err(failure) => fail(failure),
    }
}

/// Runs a call answered without the app with its flags, or explains its misuse.
fn run_local<Flags>(call: Result<Flags, String>, run: fn(Flags) -> i32) -> i32 {
    match call {
        Ok(flags) => run(flags),
        Err(message) => {
            eprintln!("toolcrab: {message}");
            EXIT_USAGE
        }
    }
}

/// Runs one command; an error answer becomes a [`Failure`] with its exit code.
fn run_one(endpoint: &Endpoint, command: &Command) -> Result<Value, Failure> {
    answer_of(send(endpoint, command)?)
}

/// The result of an answer; an error answer becomes a [`Failure`] with its exit code.
fn answer_of(response: Response) -> Result<Value, Failure> {
    match response {
        Response {
            ok: true, result, ..
        } => Ok(result.unwrap_or(Value::Null)),
        Response { error, .. } => {
            let error = error.unwrap_or(toolcrab_ipc::ErrorBody {
                code: "unknown".into(),
                message: "toolcrab answered with an error but no message".into(),
            });
            Err(Failure {
                exit: exit_code_for(&error.code),
                message: error.message,
            })
        }
    }
}

fn fail(failure: Failure) -> i32 {
    eprintln!("toolcrab: {}", failure.message);
    failure.exit
}

/// Why the CLI stops early: what to print and the exit code.
struct Failure {
    exit: i32,
    message: String,
}

fn send(endpoint: &Endpoint, command: &Command) -> Result<Response, Failure> {
    toolcrab_ipc::send(endpoint, &Request::new(&command.name, command.args.clone())).map_err(
        |error| {
            let exit = if error.is::<NotRunning>() {
                EXIT_NOT_RUNNING
            } else {
                EXIT_COMMAND_ERROR
            };
            Failure {
                exit,
                message: format!("{error:#}"),
            }
        },
    )
}

/// The specs of every available command, asked from the running app.
fn fetch_specs(endpoint: &Endpoint) -> Result<Vec<CommandSpec>, Failure> {
    specs_of(send(
        endpoint,
        &Command::new(COMMANDS_COMMAND, Value::Object(Map::new())),
    )?)
}

/// The command list in the app's answer; an error answer says the app's own error.
fn specs_of(response: Response) -> Result<Vec<CommandSpec>, Failure> {
    serde_json::from_value(answer_of(response)?).map_err(|_| Failure {
        exit: EXIT_COMMAND_ERROR,
        message: "the app sent an invalid command list".into(),
    })
}

/// Errors that mean the call itself was wrong get the usage exit code.
fn exit_code_for(code: &str) -> i32 {
    match code {
        "unknown_feature" | "unknown_command" | "invalid_args" => EXIT_USAGE,
        _ => EXIT_COMMAND_ERROR,
    }
}

/// Whether the call is only `--version` or `-V`, answered here without the app.
pub fn version_call(args: &[String]) -> bool {
    matches!(args, [flag] if flag == "--version" || flag == "-V")
}

/// The answer to [`version_call`]: `toolcrab <version>` and a newline.
pub fn version_text() -> String {
    format!("toolcrab {}\n", env!("CARGO_PKG_VERSION"))
}

/// `Some(Ok(json))` for `toolcrab doctor [--json]`, which runs here without the app; `Some(Err)`
/// for any other word after `doctor`.
pub fn doctor_call(args: &[String]) -> Option<Result<bool, String>> {
    local_call(args, "doctor", "--json")
}

/// `Some(Ok(print))` for `toolcrab report [--print]`, which runs here without the app;
/// `Some(Err)` for any other word after `report`.
pub fn report_call(args: &[String]) -> Option<Result<bool, String>> {
    local_call(args, "report", "--print")
}

/// `Some(Ok(()))` for `toolcrab disconnect-agents`, which runs here without the app;
/// `Some(Err)` for any word after it.
pub fn disconnect_agents_call(args: &[String]) -> Option<Result<(), String>> {
    let (first, rest) = args.split_first()?;
    (first == DISCONNECT_AGENTS).then(|| match rest {
        [] => Ok(()),
        _ => Err(format!(
            "`toolcrab {DISCONNECT_AGENTS}` takes no arguments, not `{}`",
            rest.join(" ")
        )),
    })
}

const DISCONNECT_AGENTS: &str = "disconnect-agents";

/// Takes this copy of Toolcrab out of every agent on this computer
/// ([`crate::agents::connect::disconnect_all`]: another copy's entries stay) and puts Claude Code's
/// own status line back. One line per agent ([`disconnect_report`]); exit 1 when one failed.
fn disconnect_agents() -> i32 {
    with_agents(|os, detections, cli, saved| {
        let results = connect::disconnect_all(os, &RealSystem, detections, cli, saved);
        disconnect_report(&results, &mut io::stdout(), &mut io::stderr())
    })
}

/// Runs `toolcrab uninstall`: [`uninstall::dry_run`] or [`uninstall::remove`], once
/// [`uninstall::may_start`] agrees.
fn uninstall_here(flags: uninstall::Flags) -> i32 {
    let (scope, terminal) = (flags.scope, io::stdin().is_terminal());
    let (os, uid) = (Os::CURRENT, toolcrab_platform::current_uid());
    let allowed = uninstall::may_start(
        flags,
        os,
        uid,
        terminal,
        &mut io::stdin().lock(),
        &mut io::stderr(),
    );
    if let Err(Stopped { exit, why }) = allowed {
        eprintln!("toolcrab: {why}");
        return exit;
    }
    let endpoint = match crate::ipc::endpoint() {
        Ok(endpoint) => endpoint,
        Err(error) => {
            eprintln!("toolcrab: {error:#}");
            return EXIT_COMMAND_ERROR;
        }
    };
    with_agents(|os, detections, cli, saved| {
        let mut real = uninstall::Real {
            os,
            system: &RealSystem,
            detections,
            cli,
            saved,
            outside: &uninstall::Here { endpoint },
        };
        if flags.dry_run {
            uninstall::dry_run(scope, &real, &mut io::stdout())
        } else {
            uninstall::remove(scope, &mut real, &mut io::stdout(), &mut io::stderr())
        }
    })
}

/// Runs `run` with this system, the agents found on it, this program's path and the file that keeps
/// the user's status line ([`status_bridge::SAVED_FILE`]).
fn with_agents(run: impl FnOnce(Os, &[Detection], &Path, &Path) -> i32) -> i32 {
    let os = Os::CURRENT;
    let saved = match toolcrab_platform::app_dirs() {
        Ok(dirs) => dirs.data.join(status_bridge::SAVED_FILE),
        Err(error) => {
            eprintln!("toolcrab: {error:#}");
            return EXIT_COMMAND_ERROR;
        }
    };
    let cli = Path::new(crate::settings_window::agents_page::cli_path());
    run(os, &detect::detect(os, &RealSystem), cli, &saved)
}

/// Writes one line per agent of `results`: `<agent>: disconnected` or `not installed` to `out`,
/// `<agent>: <why>` to `err` for a failure. [`EXIT_COMMAND_ERROR`] when one failed, else [`EXIT_OK`].
fn disconnect_report(
    results: &[(
        crate::agents::AgentId,
        Result<(), crate::agents::connect::Error>,
    )],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    use crate::agents::connect::Error;
    let mut code = EXIT_OK;
    for (id, done) in results {
        let name = id.agent().name;
        let _ = match done {
            Ok(()) => writeln!(out, "{name}: disconnected"),
            Err(Error::NotInstalled) => writeln!(out, "{name}: not installed"),
            Err(error) => {
                code = EXIT_COMMAND_ERROR;
                writeln!(
                    err,
                    "{name}: {}",
                    crate::settings_window::agent_rows::error_text(*id, error)
                )
            }
        };
    }
    code
}

/// `Some(Ok(flag given))` when `args` are `word` and at most its one `flag`.
fn local_call(args: &[String], word: &str, flag: &str) -> Option<Result<bool, String>> {
    let (first, rest) = args.split_first()?;
    if first != word {
        return None;
    }
    Some(match rest {
        [] => Ok(false),
        [given] if given == flag => Ok(true),
        _ => Err(format!(
            "`toolcrab {word}` takes only `{flag}`, not `{}`",
            rest.join(" ")
        )),
    })
}

/// `Some(topic words)` when the call asks for help (`--help` / `-h` before any lone `--`).
pub fn help_topic(args: &[String]) -> Option<Vec<String>> {
    let options = args.iter().take_while(|arg| *arg != "--");
    if !options.clone().any(|arg| arg == "--help" || arg == "-h") {
        return None;
    }
    Some(
        args.iter()
            .take_while(|arg| !arg.starts_with('-'))
            .cloned()
            .collect(),
    )
}

/// Builds the [`Command`] for `args` using the specs. When no spec has the name (unknown or
/// disabled feature, unknown command), the command is sent without arguments so the app can
/// say exactly what is wrong.
pub fn parse(args: &[String], specs: &[CommandSpec]) -> Result<Invocation, String> {
    let (name, rest) = command_name(args, specs)?;
    let spec = specs.iter().find(|spec| spec.name == name);
    let properties = spec.map(CommandSpec::properties).unwrap_or_default();
    let mut positional = spec
        .map(CommandSpec::positional)
        .unwrap_or_default()
        .into_iter();
    let mut values = Map::new();
    let mut json = false;
    let mut out = None;
    let mut only_positional = false;
    let mut words = rest.iter();

    while let Some(word) = words.next() {
        if only_positional || !word.starts_with("--") {
            if spec.is_none() {
                continue;
            }
            let Some(key) = positional.next() else {
                return Err(format!("unexpected argument `{word}`"));
            };
            let value = convert(&key, &properties[&key], word)?;
            insert(&mut values, &key, value)?;
            continue;
        }
        if word == "--" {
            only_positional = true;
            continue;
        }
        let (flag, inline_value) = match word.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (word.as_str(), None),
        };
        match flag {
            "--json" => {
                if json {
                    return Err("`--json` given twice".into());
                }
                if inline_value.is_some() {
                    return Err("`--json` takes no value".into());
                }
                json = true;
            }
            "--out" => {
                if out.is_some() {
                    return Err("`--out` given twice".into());
                }
                out = Some(PathBuf::from(option_value(flag, inline_value, &mut words)?));
            }
            _ if spec.is_none() => {}
            _ => {
                let key = flag.trim_start_matches("--").replace('-', "_");
                let Some(schema) = properties.get(&key) else {
                    return Err(format!(
                        "unknown option `{flag}` for `{}`",
                        cli_words(&name)
                    ));
                };
                let value = if schema["type"] == "boolean" && inline_value.is_none() {
                    Value::Bool(true)
                } else {
                    let text = option_value(flag, inline_value, &mut words)?;
                    convert(&key, schema, &text)?
                };
                insert(&mut values, &key, value)?;
            }
        }
    }
    Ok(Invocation {
        command: Command::new(&name, Value::Object(values)),
        json,
        out,
    })
}

/// The command name and the words after it: `commands …` or `<feature> <command> …`. A
/// command word may use `-` for `_` (`mic-mute`). A feature with a `set` command takes its
/// value right after the feature (`awake on`, or just `awake` to toggle) when it is a switch.
fn command_name<'a>(
    args: &'a [String],
    specs: &[CommandSpec],
) -> Result<(String, &'a [String]), String> {
    let Some(first) = args.first() else {
        return Err("missing command".into());
    };
    if first.starts_with('-') {
        return Err(format!("expected a command, got `{first}`"));
    }
    if first == COMMANDS_COMMAND {
        return Ok((first.clone(), &args[1..]));
    }
    if first == "capabilities" {
        return Ok((CAPABILITIES.to_string(), &args[1..]));
    }
    let known = |name: &str| specs.iter().any(|spec| spec.name == name);
    let set = format!("{first}.set");
    let switch = specs
        .iter()
        .find(|spec| spec.name == set)
        .is_some_and(|spec| {
            let properties = spec.properties();
            spec.positional()
                .first()
                .is_some_and(|key| properties[key]["type"] == "boolean")
        });
    match args.get(1) {
        Some(command) if !command.starts_with('-') => {
            let word = command.replace('-', "_");
            let name = format!("{first}.{word}");
            if !known(&name) && switch {
                return Ok((set, &args[1..]));
            }
            let setter = format!("{first}.set_{word}");
            if !known(&name) && known(&setter) {
                return Ok((setter, &args[2..]));
            }
            Ok((name, &args[2..]))
        }
        _ if switch => Ok((set, &args[1..])),
        _ if known(&format!("{first}.status")) => Ok((format!("{first}.status"), &args[1..])),
        _ if known(&format!("{first}.list")) => Ok((format!("{first}.list"), &args[1..])),
        _ => Err(format!(
            "missing command after `{first}`; see `toolcrab {first} --help`"
        )),
    }
}

/// The value of `--flag`: written inline (`--flag=value`) or the next word.
fn option_value<'a>(
    flag: &str,
    inline_value: Option<String>,
    words: &mut impl Iterator<Item = &'a String>,
) -> Result<String, String> {
    if let Some(value) = inline_value {
        return Ok(value);
    }
    match words.next() {
        Some(value) if !value.starts_with("--") => Ok(value.clone()),
        _ => Err(format!("missing value for `{flag}`")),
    }
}

/// Converts a word to the parameter's JSON type. Range and enum checks happen in the app.
fn convert(key: &str, schema: &Value, text: &str) -> Result<Value, String> {
    let flag = format!("--{}", key.replace('_', "-"));
    match schema["type"].as_str() {
        Some("integer") => text
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| format!("`{flag}` expects an integer, got `{text}`")),
        Some("boolean") => match text {
            "true" | "on" => Ok(Value::Bool(true)),
            "false" | "off" => Ok(Value::Bool(false)),
            _ => Err(format!(
                "`{flag}` expects true or false (on or off), got `{text}`"
            )),
        },
        _ => Ok(Value::String(text.to_string())),
    }
}

fn insert(values: &mut Map<String, Value>, key: &str, value: Value) -> Result<(), String> {
    if values.insert(key.to_string(), value).is_some() {
        return Err(format!("`{}` given twice", key.replace('_', "-")));
    }
    Ok(())
}

/// `clipboard.list` → `clipboard list`.
fn cli_words(name: &str) -> String {
    name.replacen('.', " ", 1)
}

fn print_result(invocation: &Invocation, result: &Value, specs: &[CommandSpec]) -> i32 {
    if let Some(out) = &invocation.out
        && let Err(message) = write_out(result, out)
    {
        eprintln!("toolcrab: {message}");
        return EXIT_COMMAND_ERROR;
    }
    let text = if invocation.json {
        format!(
            "{}\n",
            serde_json::to_string_pretty(result).expect("plain JSON")
        )
    } else if invocation.command.name == COMMANDS_COMMAND {
        command_list(specs)
    } else if invocation.command.name == CAPABILITIES {
        capabilities_text(result)
    } else {
        format!("{}\n", render(result))
    };
    print_text(&text).err().unwrap_or(EXIT_OK)
}

/// Writes `text` to stdout: `Err` with the exit code when that failed (said on stderr). A reader
/// that left early (`| head -1`) is a normal end, not an error.
pub(crate) fn print_text(text: &str) -> Result<(), i32> {
    exit_of(write_text(&mut io::stdout().lock(), text))
}

fn write_text(out: &mut impl Write, text: &str) -> io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn exit_of(written: io::Result<()>) -> Result<(), i32> {
    match written {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("toolcrab: cannot write the output: {error}");
            Err(EXIT_COMMAND_ERROR)
        }
        _ => Ok(()),
    }
}

/// `--out`: copy the file at `result.path`, or write `result.text`.
fn write_out(result: &Value, out: &Path) -> Result<(), String> {
    if let Some(path) = result["path"].as_str() {
        fs::copy(path, out)
            .map_err(|error| format!("cannot copy {path} to {}: {error}", out.display()))?;
    } else if let Some(text) = result["text"].as_str() {
        fs::write(out, text).map_err(|error| format!("cannot write {}: {error}", out.display()))?;
    } else {
        return Err("this result has no file or text to write with `--out`".into());
    }
    Ok(())
}

/// Human-readable result: a `text` field as is, lists one line per item (its well-known
/// fields only; an item with none of them as JSON), other objects as `key: value` lines in the
/// app's field order (serde_json keeps insertion order in this build: gpui enables
/// `preserve_order`).
pub fn render(result: &Value) -> String {
    match result {
        Value::String(text) => text.clone(),
        Value::Array(items) if items.is_empty() => "(none)".into(),
        Value::Array(items) => items.iter().map(summary).collect::<Vec<_>>().join("\n"),
        Value::Object(object) => {
            if let Some(text) = object.get("text").and_then(Value::as_str) {
                return text.to_string();
            }
            object
                .iter()
                .map(|(key, value)| match value {
                    Value::Bool(false) if key == "written" => NOT_WRITTEN.to_string(),
                    Value::Object(note) if key == "not_playing" => not_playing(note),
                    Value::Array(items) => {
                        let lines: Vec<String> = items
                            .iter()
                            .map(|item| format!("  {}", scalar(item)))
                            .collect();
                        format!("{key}:\n{}", lines.join("\n"))
                    }
                    _ => format!("{key}: {}", scalar(value)),
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        other => scalar(other),
    }
}

/// `"written": false` of a command in plain words.
const NOT_WRITTEN: &str =
    "The change could not be saved to disk, so a restart of Toolcrab may undo it.";

/// `not_playing` of `audio.preset_save` in plain words.
fn not_playing(note: &serde_json::Map<String, Value>) -> String {
    let why = note.get("why").map(scalar).unwrap_or_default();
    let choice = if note.get("in_use") == Some(&Value::Bool(true)) {
        "It is chosen there and plays once it can."
    } else {
        "It is not chosen there."
    };
    format!("The preset is saved, but does not play at its source: {why}. {choice}")
}

fn summary(item: &Value) -> String {
    let Some(object) = item.as_object() else {
        return scalar(item);
    };
    let mut parts = Vec::new();
    if let Some(index) = object.get("index") {
        parts.push(format!("{:>3}", scalar(index)));
    }
    if let Some(kind) = object.get("type") {
        parts.push(format!("{:<6}", scalar(kind)));
    }
    if object.get("pinned") == Some(&Value::Bool(true)) {
        parts.push("📌".into());
    }
    match object.get("playing") {
        Some(Value::Bool(true)) => parts.push("▶".into()),
        Some(Value::Bool(false)) => parts.push(" ".into()),
        _ => {}
    }
    if let Some(name) = object.get("name") {
        parts.push(scalar(name));
    }
    if let Some(apps) = object.get("used_by").and_then(Value::as_array) {
        let kind = ["bands", "points"]
            .into_iter()
            .find(|kind| object.contains_key(*kind));
        parts.extend(kind.map(String::from));
        let mut users: Vec<String> = apps.iter().map(scalar).collect();
        if object.get("master") == Some(&Value::Bool(true)) {
            users.push("master".into());
        }
        if !users.is_empty() {
            parts.push(format!("used by {}", users.join(", ")));
        }
    }
    if let Some(value) = object.get("value") {
        parts.push(format!("= {}", scalar(value)));
    }
    if let Some(volume) = object.get("volume").and_then(Value::as_u64)
        && volume != 100
    {
        parts.push(format!("{volume}%"));
    }
    if object.get("muted") == Some(&Value::Bool(true)) {
        parts.push("muted".into());
    }
    if let Some(preview) = object.get("preview") {
        parts.push(scalar(preview));
    }
    if parts.is_empty() {
        return serde_json::to_string(item).expect("plain JSON");
    }
    parts.join("  ")
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "-".into(),
        other => other.to_string(),
    }
}

fn print_help(topic: &[String], specs: Option<&[CommandSpec]>) -> i32 {
    let Some(specs) = specs else {
        return print_text(&general_help(None)).err().unwrap_or(EXIT_OK);
    };
    let text = match topic {
        [] => general_help(Some(specs)),
        [feature] => match feature_help(feature, specs) {
            Some(text) => text,
            None => {
                eprintln!("toolcrab: no commands for `{feature}` (unknown or disabled feature)");
                return EXIT_USAGE;
            }
        },
        [feature, command, ..] => {
            let name = format!("{feature}.{command}");
            match specs.iter().find(|spec| spec.name == name) {
                Some(spec) => command_help(spec),
                None => {
                    eprintln!(
                        "toolcrab: no command `{}` (unknown, or its feature is disabled)",
                        cli_words(&name)
                    );
                    return EXIT_USAGE;
                }
            }
        }
    };
    print_text(&text).err().unwrap_or(EXIT_OK)
}

/// The general usage; `{tray}` is where the tray icon sits, as [`usage`] writes it.
const USAGE: &str = "\
Toolcrab: {tray} utilities with a command interface for scripts and agents.

Usage:
  toolcrab                                  start the app ({tray} icon)
  toolcrab --background                     start it without opening its window (at login)
  toolcrab <feature> <command> [args...]    run a command in the running app
  toolcrab commands [--json]                list every command (--json: with parameter schemas)
  toolcrab capabilities [--json]            modules, commands with what they change, settings
  toolcrab mcp [--full] [--agent <id>]      MCP server on stdin/stdout for desktop agents
                                            (--full: one tool per command; --agent: the
                                            agent it serves, e.g. claude_code, codex)
  toolcrab doctor [--json]                  what this system supports, for bug reports
  toolcrab report [--print]                 print the last error's details, open an issue form
                                            (--print: show the report and the link)
  toolcrab disconnect-agents                take Toolcrab out of every agent, without the app
  toolcrab uninstall [--integrations-only] [--dry-run] [--yes]
                                            take Toolcrab off this computer: out of every
                                            agent (Claude Code's status line goes also when
                                            your own cannot be put back), quit it, remove its
                                            entries in the system, its downloaded models and
                                            updates and, if it is a Mac app or an AppImage,
                                            the program; your settings, history and
                                            recordings stay
                                            (--integrations-only: only out of the agents, the
                                            app runs on; --dry-run: only show what would be
                                            done; --yes: do not ask)
  toolcrab --version                        the version (also -V), without the app
  toolcrab <feature> --help                 commands of one feature
  toolcrab <feature> <command> --help       parameters of one command

Options for every command:
  --json          print the raw JSON result
  --out <path>    write the result's file or text to <path>

Exit codes: 0 ok, 1 command failed, 2 usage error, 3 app not running.
";

fn usage() -> String {
    USAGE.replace("{tray}", toolcrab_ui::i18n::english("menu-bar", "%{tray}"))
}

/// General usage, plus the command list when the app is running.
pub fn general_help(specs: Option<&[CommandSpec]>) -> String {
    match specs {
        Some(specs) => format!("{}\nCommands:\n{}", usage(), command_list(specs)),
        None => format!(
            "{}\nThe command list comes from the running app: start it with `toolcrab`, \
             then run `toolcrab --help` again.\n",
            usage()
        ),
    }
}

/// One line per command: usage and description.
pub fn command_list(specs: &[CommandSpec]) -> String {
    specs
        .iter()
        .map(|spec| format!("  {}\n      {}\n", usage_line(spec), spec.description))
        .collect()
}

/// `toolcrab.capabilities` as text: the version, the modules (on / off), each command with
/// what it changes, and each setting with its value and where it is changed.
pub fn capabilities_text(result: &Value) -> String {
    let list = |key: &str| result[key].as_array().cloned().unwrap_or_default();
    let mut text = format!("Toolcrab {}\n\nModules:\n", scalar(&result["version"]));
    for feature in list("features") {
        let on = if feature["on"] == Value::Bool(true) {
            "on "
        } else {
            "off"
        };
        text.push_str(&format!(
            "  {on}  {:<10} {}\n",
            scalar(&feature["id"]),
            scalar(&feature["name"])
        ));
    }
    text.push_str("\nCommands:\n");
    for command in list("commands") {
        let Ok(spec) = serde_json::from_value::<CommandSpec>(command) else {
            continue;
        };
        text.push_str(&format!(
            "  {}\n      {} [{}]\n",
            usage_line(&spec),
            spec.description,
            spec.effect.as_str().replace('_', " ")
        ));
    }
    text.push_str("\nSettings (name = value; default; where to change it):\n");
    for setting in list("settings") {
        let access = if setting["agent_writable"] == Value::Bool(true) {
            ""
        } else {
            "; agents may not change it"
        };
        text.push_str(&format!(
            "  {} = {}  (default {}; {}{access})\n      {}\n",
            scalar(&setting["name"]),
            compact(&setting["value"]),
            compact(&setting["default"]),
            scalar(&setting["place"]),
            scalar(&setting["description"])
        ));
    }
    text
}

/// A value on one line: text as is, anything else as JSON.
fn compact(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The commands of one feature, or `None` when it has none.
pub fn feature_help(feature: &str, specs: &[CommandSpec]) -> Option<String> {
    let prefix = format!("{feature}.");
    let own: Vec<CommandSpec> = specs
        .iter()
        .filter(|spec| spec.name.starts_with(&prefix))
        .cloned()
        .collect();
    (!own.is_empty()).then(|| format!("Commands of `{feature}`:\n{}", command_list(&own)))
}

/// Usage line, description and one line per parameter.
pub fn command_help(spec: &CommandSpec) -> String {
    let mut text = format!("Usage: {}\n\n{}\n", usage_line(spec), spec.description);
    let properties = spec.properties();
    if !properties.is_empty() {
        text.push_str("\nParameters:\n");
    }
    let required = spec.required();
    for (key, schema) in &properties {
        let mut notes = vec![value_hint(schema)];
        if required.contains(key) {
            notes.push("required".into());
        }
        if let Some(minimum) = schema["minimum"].as_i64() {
            notes.push(format!("min {minimum}"));
        }
        if let Some(maximum) = schema["maximum"].as_i64() {
            notes.push(format!("max {maximum}"));
        }
        let description = schema["description"].as_str().unwrap_or_default();
        text.push_str(&format!(
            "  {:<12} {} ({})\n",
            key.replace('_', "-"),
            description,
            notes.join(", ")
        ));
    }
    text
}

/// `toolcrab clipboard get <entry> [--type <text|image>] [--flag]`.
pub fn usage_line(spec: &CommandSpec) -> String {
    let mut line = format!("toolcrab {}", cli_words(&spec.name));
    let positional = spec.positional();
    let required = spec.required();
    let properties = spec.properties();
    for key in &positional {
        if required.contains(key) {
            line.push_str(&format!(" <{key}>"));
        } else {
            line.push_str(&format!(" [{key}]"));
        }
    }
    for (key, schema) in &properties {
        if positional.contains(key) {
            continue;
        }
        let flag = format!("--{}", key.replace('_', "-"));
        let part = if schema["type"] == "boolean" {
            flag
        } else {
            format!("{flag} {}", value_hint(schema))
        };
        if required.contains(key) {
            line.push_str(&format!(" {part}"));
        } else {
            line.push_str(&format!(" [{part}]"));
        }
    }
    line
}

fn value_hint(schema: &Value) -> String {
    if let Some(options) = schema["enum"].as_array() {
        let options: Vec<&str> = options.iter().filter_map(Value::as_str).collect();
        return format!("<{}>", options.join("|"));
    }
    format!("<{}>", schema["type"].as_str().unwrap_or("value"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use toolcrab_core::Effect;

    fn specs() -> Vec<CommandSpec> {
        vec![
            CommandSpec::without_params("commands", "List commands.", Effect::ReadOnly),
            CommandSpec {
                name: "clipboard.list".into(),
                description: "List entries.".into(),
                params: json!({
                    "type": "object",
                    "properties": {
                        "type": { "type": "string", "enum": ["text", "image"], "description": "Only this type." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 1000 },
                        "source_app": { "type": "string" },
                        "pinned": { "type": "boolean" },
                    },
                }),
                effect: Effect::ReadOnly,
                rules: Default::default(),
            },
            CommandSpec {
                name: "clipboard.get".into(),
                description: "Get one entry.".into(),
                params: json!({
                    "type": "object",
                    "properties": { "entry": { "type": "string", "description": "Index or id." } },
                    "required": ["entry"],
                    "x-positional": ["entry"],
                }),
                effect: Effect::ReadOnly,
                rules: Default::default(),
            },
        ]
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// The real awake and audio specs, for the `set` alias and the `-` names.
    fn feature_specs() -> Vec<CommandSpec> {
        use toolcrab_core::Feature;
        let mut specs = toolcrab_awake::AwakeFeature::default().commands();
        specs.extend(toolcrab_audio::AudioFeature::default().commands());
        specs
    }

    fn parse_with(words: &[&str], specs: &[CommandSpec]) -> (String, Value) {
        let invocation = parse(&args(words), specs).unwrap_or_else(|e| panic!("{words:?}: {e}"));
        (
            invocation.command.name.clone(),
            invocation.command.args.clone(),
        )
    }

    #[test]
    fn a_feature_with_a_set_command_takes_its_value_right_after_the_feature() {
        let specs = feature_specs();
        assert_eq!(
            parse_with(&["awake", "on"], &specs),
            ("awake.set".into(), json!({ "on": true }))
        );
        assert_eq!(
            parse_with(&["awake", "off"], &specs),
            ("awake.set".into(), json!({ "on": false }))
        );
        assert_eq!(
            parse_with(&["awake"], &specs),
            ("awake.set".into(), json!({})),
            "toggle"
        );
        assert_eq!(
            parse_with(&["awake", "status"], &specs),
            ("awake.status".into(), json!({}))
        );
        assert!(
            parse(&args(&["awake", "maybe"]), &specs).is_err(),
            "not a boolean"
        );
    }

    #[test]
    fn dictation_commands_take_their_words_and_the_bare_feature_shows_the_status() {
        let specs = toolcrab_dictation::commands::specs();
        assert_eq!(
            parse_with(&["dictation", "toggle"], &specs),
            ("dictation.toggle".into(), json!({}))
        );
        assert_eq!(
            parse_with(&["dictation"], &specs),
            ("dictation.status".into(), json!({}))
        );
        assert_eq!(
            parse_with(&["dictation", "list"], &specs),
            ("dictation.list".into(), json!({}))
        );
        assert_eq!(
            parse_with(&["dictation", "status", "--call", "3"], &specs),
            ("dictation.status".into(), json!({ "call": 3 }))
        );
        assert_eq!(
            parse_with(&["dictation", "get", "20261126-101500-1a2b"], &specs),
            (
                "dictation.get".into(),
                json!({ "id": "20261126-101500-1a2b" })
            )
        );
        assert_eq!(
            parse_with(&["dictation", "model-download"], &specs),
            ("dictation.model_download".into(), json!({}))
        );
    }

    #[test]
    fn command_words_may_use_dashes_and_booleans_on_and_off() {
        let specs = feature_specs();
        assert_eq!(
            parse_with(&["audio", "mic-mute", "on"], &specs),
            ("audio.mic_mute".into(), json!({ "muted": true }))
        );
        assert_eq!(
            parse_with(&["audio", "mic-mute"], &specs),
            ("audio.mic_mute".into(), json!({}))
        );
        assert_eq!(
            parse_with(&["audio", "mute-all"], &specs),
            ("audio.mute_all".into(), json!({}))
        );
        assert_eq!(
            parse_with(&["audio"], &specs),
            ("audio.status".into(), json!({})),
            "no set command: a bare feature shows its status"
        );
    }

    fn parse_ok(words: &[&str]) -> Invocation {
        parse(&args(words), &specs()).unwrap_or_else(|e| panic!("{words:?}: {e}"))
    }

    fn parse_err(words: &[&str]) -> String {
        parse(&args(words), &specs()).expect_err(&format!("{words:?} must fail"))
    }

    fn command(name: &str, args: Value) -> Invocation {
        Invocation {
            command: Command::new(name, args),
            json: false,
            out: None,
        }
    }

    #[test]
    fn feature_and_command_become_a_dotted_name() {
        assert_eq!(
            parse_ok(&["clipboard", "list"]),
            command("clipboard.list", json!({}))
        );
    }

    #[test]
    fn a_bare_feature_with_a_status_command_shows_its_status() {
        let specs = toolcrab_clipboard_specs();
        let name = |words: &[&str]| parse(&args(words), &specs).map(|i| i.command.name);
        assert_eq!(name(&["monitor"]), Ok("monitor.status".to_string()));
        assert_eq!(
            name(&["monitor", "status"]),
            Ok("monitor.status".to_string())
        );
        let json = parse(&args(&["monitor", "--json"]), &specs).unwrap();
        assert_eq!(
            (json.command.name.as_str(), json.json),
            ("monitor.status", true)
        );
        assert_eq!(
            name(&["awake"]),
            Ok("awake.set".to_string()),
            "a switch still toggles"
        );
        assert!(
            name(&["color"]).is_err(),
            "no status command: the command is missing"
        );
    }

    #[test]
    fn the_processes_words_list_show_ports_and_stop() {
        let specs = toolcrab_clipboard_specs();
        let parsed =
            |words: &[&str]| parse(&args(words), &specs).map(|i| (i.command.name, i.command.args));
        assert_eq!(
            parsed(&["processes"]),
            Ok(("processes.list".to_string(), json!({})))
        );
        assert_eq!(
            parsed(&["processes", "list", "memory", "--limit", "5"]),
            Ok((
                "processes.list".to_string(),
                json!({ "sort": "memory", "limit": 5 })
            ))
        );
        assert_eq!(
            parsed(&["processes", "ports"]),
            Ok(("processes.ports".to_string(), json!({})))
        );
        assert_eq!(
            parsed(&["processes", "ports", "30"]),
            Ok(("processes.ports".to_string(), json!({ "filter": "30" })))
        );
        assert_eq!(
            parsed(&["processes", "stop", "--port", "3000"]),
            Ok(("processes.stop".to_string(), json!({ "port": 3000 })))
        );
        assert_eq!(
            parsed(&["processes", "stop", "12345", "--force"]),
            Ok((
                "processes.stop".to_string(),
                json!({ "pid": 12345, "force": true })
            ))
        );
        assert!(
            parsed(&["processes", "stop", "node"]).is_err(),
            "never by name"
        );
    }

    #[test]
    fn a_word_without_its_own_command_may_name_a_setter() {
        let specs = toolcrab_clipboard_specs();
        let parsed =
            |words: &[&str]| parse(&args(words), &specs).map(|i| (i.command.name, i.command.args));
        assert_eq!(
            parsed(&["audio", "output", "Desk"]),
            Ok(("audio.set_output".to_string(), json!({ "device": "Desk" })))
        );
        assert_eq!(
            parsed(&["audio", "outputs"]).unwrap().0,
            "audio.outputs",
            "its own command wins"
        );
        assert_eq!(
            parsed(&["audio", "app-output", "Music", "default"]),
            Ok((
                "audio.app_output".to_string(),
                json!({ "app": "Music", "device": "default" })
            ))
        );
        assert_eq!(
            parsed(&["audio"]).unwrap().0,
            "audio.status",
            "the bare rule is unchanged"
        );
    }

    #[test]
    fn an_app_balance_takes_a_negative_number_as_a_positional_value() {
        let specs = toolcrab_clipboard_specs();
        let parsed =
            |words: &[&str]| parse(&args(words), &specs).map(|i| (i.command.name, i.command.args));
        assert_eq!(
            parsed(&["audio", "balance", "Music", "-30"]),
            Ok((
                "audio.balance".to_string(),
                json!({ "app": "Music", "balance": -30 })
            ))
        );
        assert_eq!(
            parsed(&["audio", "balance", "Music", "--balance", "100"]),
            Ok((
                "audio.balance".to_string(),
                json!({ "app": "Music", "balance": 100 })
            ))
        );
        assert!(parsed(&["audio", "balance", "Music", "left"]).is_err());
    }

    #[test]
    fn an_app_equalizer_takes_a_preset_id_as_a_positional_value() {
        let specs = toolcrab_clipboard_specs();
        let parsed =
            |words: &[&str]| parse(&args(words), &specs).map(|i| (i.command.name, i.command.args));
        assert_eq!(
            parsed(&["audio", "equalizer", "Music", "bass_boost"]),
            Ok((
                "audio.equalizer".to_string(),
                json!({ "app": "Music", "preset": "bass_boost" })
            ))
        );
        assert_eq!(
            parsed(&["audio", "equalizer", "Music", "--preset", "flat"]),
            Ok((
                "audio.equalizer".to_string(),
                json!({ "app": "Music", "preset": "flat" })
            ))
        );
        assert_eq!(
            parsed(&[
                "audio",
                "equalizer",
                "Music",
                "custom",
                "--bands",
                "-12,0,0,0,0,0,0,0,3,12"
            ]),
            Ok((
                "audio.equalizer".to_string(),
                json!({ "app": "Music", "preset": "custom", "bands": "-12,0,0,0,0,0,0,0,3,12" })
            )),
            "the app checks the bands"
        );
        assert_eq!(
            parsed(&["audio", "equalizer", "Music", "--bands=1,2,3"]),
            Ok((
                "audio.equalizer".to_string(),
                json!({ "app": "Music", "bands": "1,2,3" })
            ))
        );
        assert_eq!(
            parsed(&["audio", "equalizer", "Music", "default"]),
            Ok((
                "audio.equalizer".to_string(),
                json!({ "app": "Music", "preset": "default" })
            ))
        );
        assert_eq!(
            parsed(&["audio", "master-equalizer", "rock"]),
            Ok((
                "audio.master_equalizer".to_string(),
                json!({ "preset": "rock" })
            ))
        );
        assert_eq!(
            parsed(&["audio", "master-equalizer", "--bands", "1,2,3"]),
            Ok((
                "audio.master_equalizer".to_string(),
                json!({ "bands": "1,2,3" })
            ))
        );
        assert_eq!(
            parsed(&[
                "audio",
                "equalizer",
                "Music",
                "--points",
                "100:3:1.0,2500:-4:2.0"
            ]),
            Ok((
                "audio.equalizer".to_string(),
                json!({ "app": "Music", "points": "100:3:1.0,2500:-4:2.0" })
            )),
            "the app checks the points"
        );
        assert_eq!(
            parsed(&[
                "audio",
                "master-equalizer",
                "points",
                "--points=60:5:0.7:low_shelf"
            ]),
            Ok((
                "audio.master_equalizer".to_string(),
                json!({ "preset": "points", "points": "60:5:0.7:low_shelf" })
            ))
        );
    }

    #[test]
    fn preset_commands_take_names_as_positional_values() {
        let specs = toolcrab_clipboard_specs();
        let parsed =
            |words: &[&str]| parse(&args(words), &specs).map(|i| (i.command.name, i.command.args));
        for (words, name, args) in [
            (&["audio", "presets"][..], "audio.presets", json!({})),
            (
                &["audio", "preset-save", "Late night", "--app", "Music"],
                "audio.preset_save",
                json!({ "name": "Late night", "app": "Music" }),
            ),
            (
                &["audio", "preset-save", "Night", "--master", "--replace"],
                "audio.preset_save",
                json!({ "name": "Night", "master": true, "replace": true }),
            ),
            (
                &[
                    "audio",
                    "preset-save",
                    "Night",
                    "--bands",
                    "-3,0,0,0,0,0,0,0,0,2",
                ],
                "audio.preset_save",
                json!({ "name": "Night", "bands": "-3,0,0,0,0,0,0,0,0,2" }),
            ),
            (
                &["audio", "preset-rename", "Night", "Desk"],
                "audio.preset_rename",
                json!({ "preset": "Night", "name": "Desk" }),
            ),
            (
                &["audio", "preset-delete", "Night"],
                "audio.preset_delete",
                json!({ "preset": "Night" }),
            ),
            (
                &["audio", "equalizer", "Music", "--saved", "Night"],
                "audio.equalizer",
                json!({ "app": "Music", "saved": "Night" }),
            ),
            (
                &["audio", "master-equalizer", "--saved=Night"],
                "audio.master_equalizer",
                json!({ "saved": "Night" }),
            ),
        ] {
            assert_eq!(parsed(words), Ok((name.to_string(), args)), "{words:?}");
        }
    }

    #[test]
    fn media_commands_take_dashes() {
        let specs = toolcrab_clipboard_specs();
        let name = |words: &[&str]| parse(&args(words), &specs).map(|i| i.command.name);
        assert_eq!(
            name(&["media", "play-pause"]),
            Ok("media.play_pause".to_string())
        );
        assert_eq!(name(&["media", "next"]), Ok("media.next".to_string()));
        assert_eq!(
            name(&["media", "previous"]),
            Ok("media.previous".to_string())
        );
        assert!(
            name(&["media"]).is_err(),
            "no status or list: name the command"
        );
    }

    #[test]
    fn copy_plain_is_a_flag_of_the_real_copy_spec() {
        let specs = toolcrab_clipboard_specs();
        let parse_copy = |words: &[&str]| parse(&args(words), &specs).unwrap().command.args;
        assert_eq!(
            parse_copy(&["clipboard", "copy", "2", "--plain"]),
            json!({ "entry": "2", "plain": true })
        );
        assert_eq!(
            parse_copy(&["clipboard", "copy", "2"]),
            json!({ "entry": "2" })
        );
        assert_eq!(
            parse_copy(&["clipboard", "copy", "--plain=false", "2"]),
            json!({ "entry": "2", "plain": false })
        );
    }

    /// The specs the app really offers (the clipboard one is the point here).
    fn toolcrab_clipboard_specs() -> Vec<CommandSpec> {
        crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .collect()
    }

    #[test]
    fn builtin_commands_has_no_feature_word() {
        assert_eq!(parse_ok(&["commands"]), command("commands", json!({})));
        let invocation = parse_ok(&["commands", "--json"]);
        assert!(invocation.json);
    }

    #[test]
    fn options_with_space_or_equals() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--type", "image", "--limit=5"]),
            command("clipboard.list", json!({ "type": "image", "limit": 5 }))
        );
    }

    #[test]
    fn dash_in_option_means_underscore_in_parameter() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--source-app", "com.apple.Notes"]),
            command("clipboard.list", json!({ "source_app": "com.apple.Notes" }))
        );
        assert_eq!(
            parse_err(&[
                "clipboard",
                "list",
                "--source_app",
                "x",
                "--source-app",
                "y"
            ]),
            "`source-app` given twice"
        );
    }

    #[test]
    fn boolean_flag_bare_or_with_value() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--pinned"]).command.args,
            json!({ "pinned": true })
        );
        assert_eq!(
            parse_ok(&["clipboard", "list", "--pinned=false"])
                .command
                .args,
            json!({ "pinned": false })
        );
        assert_eq!(
            parse_err(&["clipboard", "list", "--pinned=yes"]),
            "`--pinned` expects true or false (on or off), got `yes`"
        );
    }

    #[test]
    fn bare_boolean_does_not_eat_the_next_word() {
        assert_eq!(
            parse_err(&["clipboard", "list", "--pinned", "true"]),
            "unexpected argument `true`"
        );
    }

    #[test]
    fn positional_fills_x_positional() {
        assert_eq!(
            parse_ok(&["clipboard", "get", "3"]),
            command("clipboard.get", json!({ "entry": "3" }))
        );
        assert_eq!(
            parse_ok(&["clipboard", "get", "--entry", "abc"]),
            command("clipboard.get", json!({ "entry": "abc" }))
        );
    }

    #[test]
    fn positional_and_option_for_the_same_parameter_is_repeated() {
        assert_eq!(
            parse_err(&["clipboard", "get", "3", "--entry", "4"]),
            "`entry` given twice"
        );
    }

    #[test]
    fn too_many_positionals() {
        assert_eq!(
            parse_err(&["clipboard", "get", "1", "2"]),
            "unexpected argument `2`"
        );
        assert_eq!(
            parse_err(&["clipboard", "list", "x"]),
            "unexpected argument `x`"
        );
    }

    #[test]
    fn missing_value() {
        assert_eq!(
            parse_err(&["clipboard", "list", "--type"]),
            "missing value for `--type`"
        );
        assert_eq!(
            parse_err(&["clipboard", "list", "--type", "--json"]),
            "missing value for `--type`"
        );
        assert_eq!(
            parse_err(&["clipboard", "get", "1", "--out"]),
            "missing value for `--out`"
        );
    }

    #[test]
    fn empty_inline_value_is_a_value() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--type="]).command.args,
            json!({ "type": "" })
        );
    }

    #[test]
    fn value_starting_with_dashes_needs_equals() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--type=--x"]).command.args,
            json!({ "type": "--x" })
        );
    }

    #[test]
    fn single_dash_value_is_taken() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--limit", "-5"])
                .command
                .args,
            json!({ "limit": -5 })
        );
        assert_eq!(
            parse_ok(&["clipboard", "get", "-1"]).command.args,
            json!({ "entry": "-1" })
        );
    }

    #[test]
    fn unknown_option() {
        assert_eq!(
            parse_err(&["clipboard", "list", "--colour", "red"]),
            "unknown option `--colour` for `clipboard list`"
        );
        assert_eq!(
            parse_ok(&["clipboard", "list", "--"]).command.args,
            json!({})
        );
    }

    #[test]
    fn repeated_options() {
        assert_eq!(
            parse_err(&["clipboard", "list", "--limit", "1", "--limit", "2"]),
            "`limit` given twice"
        );
        assert_eq!(
            parse_err(&["clipboard", "list", "--json", "--json"]),
            "`--json` given twice"
        );
        assert_eq!(
            parse_err(&["clipboard", "get", "1", "--out", "a", "--out=b"]),
            "`--out` given twice"
        );
    }

    #[test]
    fn json_takes_no_value() {
        assert_eq!(
            parse_err(&["clipboard", "list", "--json=true"]),
            "`--json` takes no value"
        );
    }

    #[test]
    fn integer_parsing() {
        let limit = |text: &str| parse(&args(&["clipboard", "list", "--limit", text]), &specs());
        assert_eq!(limit("0").unwrap().command.args, json!({ "limit": 0 }));
        assert_eq!(limit("+7").unwrap().command.args, json!({ "limit": 7 }));
        assert_eq!(
            limit("9223372036854775807").unwrap().command.args,
            json!({ "limit": i64::MAX })
        );
        assert_eq!(
            limit("-9223372036854775808").unwrap().command.args,
            json!({ "limit": i64::MIN })
        );
        for bad in [
            "9223372036854775808",
            "abc",
            "1.5",
            "1e3",
            "",
            " 1",
            "５",
            "0x10",
        ] {
            assert_eq!(
                limit(bad).unwrap_err(),
                format!("`--limit` expects an integer, got `{bad}`"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn range_is_left_to_the_app() {
        assert_eq!(
            parse_ok(&["clipboard", "list", "--limit", "5000"])
                .command
                .args,
            json!({ "limit": 5000 })
        );
    }

    #[test]
    fn double_dash_makes_the_rest_positional() {
        assert_eq!(
            parse_ok(&["clipboard", "get", "--", "--weird-id"])
                .command
                .args,
            json!({ "entry": "--weird-id" })
        );
        assert_eq!(
            parse_ok(&["clipboard", "get", "--json", "--", "--json"]),
            Invocation {
                command: Command::new("clipboard.get", json!({ "entry": "--json" })),
                json: true,
                out: None
            }
        );
    }

    #[test]
    fn unicode_values_pass_unchanged() {
        assert_eq!(
            parse_ok(&["clipboard", "get", "ид-👋"]).command.args,
            json!({ "entry": "ид-👋" })
        );
        assert_eq!(
            parse_ok(&["clipboard", "get", "1", "--out", "/tmp/файл.png"]).out,
            Some(PathBuf::from("/tmp/файл.png"))
        );
    }

    #[test]
    fn client_flags_anywhere_after_the_command() {
        let invocation = parse_ok(&["clipboard", "get", "--json", "2", "--out=/tmp/x"]);
        assert_eq!(
            invocation,
            Invocation {
                command: Command::new("clipboard.get", json!({ "entry": "2" })),
                json: true,
                out: Some(PathBuf::from("/tmp/x")),
            }
        );
    }

    #[test]
    fn missing_or_flag_like_command_words() {
        assert_eq!(parse_err(&[]), "missing command");
        assert_eq!(parse_err(&["--json"]), "expected a command, got `--json`");
        assert_eq!(
            parse_err(&["nope"]),
            "missing command after `nope`; see `toolcrab nope --help`"
        );
        assert_eq!(
            parse_err(&["nope", "--json"]),
            "missing command after `nope`; see `toolcrab nope --help`"
        );
        assert_eq!(
            parse_ok(&["clipboard"]).command.name,
            "clipboard.list",
            "a feature with a list and no status shows its list"
        );
    }

    #[test]
    fn unknown_command_is_sent_bare_for_the_app_to_explain() {
        for words in [
            &["clipboard", "nope"][..],
            &["clipboard", "nope", "--anything", "x", "extra"],
            &["audio", "list", "--json"],
        ] {
            let invocation = parse_ok(words);
            assert_eq!(invocation.command.args, json!({}), "{words:?}");
            assert_eq!(
                invocation.command.name,
                format!("{}.{}", words[0], words[1])
            );
        }
        assert!(parse_ok(&["audio", "list", "--json"]).json);
    }

    #[test]
    fn required_parameters_are_left_to_the_app() {
        assert_eq!(parse_ok(&["clipboard", "get"]).command.args, json!({}));
    }

    #[test]
    fn help_topic_detection() {
        let topic = |words: &[&str]| help_topic(&args(words));
        assert_eq!(topic(&["--help"]), Some(vec![]));
        assert_eq!(topic(&["-h"]), Some(vec![]));
        assert_eq!(topic(&["clipboard", "--help"]), Some(args(&["clipboard"])));
        assert_eq!(
            topic(&["clipboard", "list", "--help"]),
            Some(args(&["clipboard", "list"]))
        );
        assert_eq!(
            topic(&["clipboard", "list", "--limit", "3", "-h"]),
            Some(args(&["clipboard", "list"]))
        );
        assert_eq!(topic(&["clipboard", "list"]), None);
        assert_eq!(
            topic(&["clipboard", "get", "--", "--help"]),
            None,
            "after -- it is a value"
        );
        assert_eq!(topic(&["clipboard", "get", "--help=x"]), None);
    }

    #[test]
    fn exit_codes_for_app_errors() {
        for (code, exit) in [
            ("unknown_feature", EXIT_USAGE),
            ("unknown_command", EXIT_USAGE),
            ("invalid_args", EXIT_USAGE),
            ("feature_not_running", EXIT_COMMAND_ERROR),
            ("failed", EXIT_COMMAND_ERROR),
            ("internal", EXIT_COMMAND_ERROR),
            ("unavailable", EXIT_COMMAND_ERROR),
            ("unsupported", EXIT_COMMAND_ERROR),
            ("version_mismatch", EXIT_COMMAND_ERROR),
            ("something_new", EXIT_COMMAND_ERROR),
        ] {
            assert_eq!(exit_code_for(code), exit, "{code}");
        }
    }

    #[test]
    fn usage_lines_come_from_the_specs() {
        let specs = specs();
        assert_eq!(usage_line(&specs[0]), "toolcrab commands");
        assert_eq!(
            usage_line(&specs[1]),
            "toolcrab clipboard list [--type <text|image>] [--limit <integer>] [--source-app <string>] [--pinned]"
        );
        assert_eq!(usage_line(&specs[2]), "toolcrab clipboard get <entry>");
    }

    #[test]
    fn command_help_lists_parameters() {
        assert_eq!(
            command_help(&specs()[2]),
            "Usage: toolcrab clipboard get <entry>\n\nGet one entry.\n\nParameters:\n  entry        Index or id. (<string>, required)\n"
        );
        let list_help = command_help(&specs()[1]);
        assert!(
            list_help.contains("  limit         (<integer>, min 1, max 1000)\n"),
            "{list_help}"
        );
        assert!(
            list_help.contains("  type         Only this type. (<text|image>)\n"),
            "{list_help}"
        );
    }

    #[test]
    fn feature_help_lists_only_that_feature() {
        let text = feature_help("clipboard", &specs()).unwrap();
        assert!(text.starts_with("Commands of `clipboard`:\n"));
        assert!(text.contains("toolcrab clipboard list"));
        assert!(text.contains("toolcrab clipboard get <entry>"));
        assert!(!text.contains("toolcrab commands"));
        assert_eq!(feature_help("audio", &specs()), None);
        assert_eq!(
            feature_help("clip", &specs()),
            None,
            "prefix of a feature id"
        );
    }

    #[test]
    fn only_no_arguments_or_a_lone_start_flag_start_the_app() {
        let start = |words: &[&str]| app_start(&args(words));
        assert_eq!(start(&[]), Some(Start::Window));
        assert_eq!(start(&["--background"]), Some(Start::Background));
        assert_eq!(start(&["--after-update"]), Some(Start::AfterUpdate));
        for call in [
            &["--background", "--background"][..],
            &["--after-update", "--background"],
            &["--after-update", "clipboard", "list"],
            &["--after-update="],
            &["--background", "doctor"],
            &["doctor", "--background"],
            &["--Background"],
            &["--background="],
            &["-b"],
            &["--help"],
            &["--version"],
            &["clipboard", "list"],
        ] {
            assert_eq!(start(call), None, "{call:?} is a CLI call");
        }
        assert!(USAGE.contains("toolcrab --background "), "in the usage");
    }

    #[test]
    fn disconnect_agents_runs_here_and_takes_no_arguments() {
        let call = |words: &[&str]| disconnect_agents_call(&args(words));
        assert_eq!(call(&["disconnect-agents"]), Some(Ok(())));
        for extra in [
            &["disconnect-agents", "--json"][..],
            &["disconnect-agents", "codex"],
        ] {
            assert!(
                matches!(call(extra), Some(Err(message)) if message.contains("no arguments")),
                "{extra:?}"
            );
        }
        for other in [
            &[][..],
            &["--json", "disconnect-agents"],
            &["agents", "disconnect-agents"],
            &["disconnect-agent"],
        ] {
            assert_eq!(call(other), None, "{other:?}");
        }
        assert_eq!(app_start(&args(&["disconnect-agents"])), None);
        assert!(
            USAGE.contains("toolcrab disconnect-agents "),
            "in the usage"
        );
    }

    #[test]
    fn disconnect_agents_exits_1_only_when_an_agent_failed_and_names_it_on_stderr() {
        use crate::agents::AgentId;
        use crate::agents::config_file::{FileError, Unwritten};
        use crate::agents::connect::Error;
        use toolcrab_core::fault::{Cause, Fault};
        let report = |results: &[(AgentId, Result<(), Error>)]| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = disconnect_report(results, &mut out, &mut err);
            let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
            (code, text(out), text(err))
        };
        assert_eq!(report(&[]), (EXIT_OK, String::new(), String::new()));
        assert_eq!(
            report(&[
                (AgentId::ClaudeCode, Ok(())),
                (AgentId::Codex, Err(Error::NotInstalled)),
            ]),
            (
                EXIT_OK,
                "Claude Code: disconnected\nCodex: not installed\n".into(),
                String::new()
            )
        );
        let unwritable = Error::File(FileError::Unwritable {
            path: PathBuf::from("/home/me/.claude/settings.json"),
            why: Unwritten::Failed(Fault {
                cause: Cause::DiskFull,
                reason: "No space left on device (os error 28)".into(),
            }),
        });
        let (code, out, err) = report(&[
            (AgentId::ClaudeCode, Err(unwritable)),
            (AgentId::Codex, Ok(())),
            (AgentId::ClaudeDesktop, Err(Error::CliUnknown)),
        ]);
        assert_eq!(code, EXIT_COMMAND_ERROR);
        assert_eq!(out, "Codex: disconnected\n");
        let lines: Vec<&str> = err.lines().collect();
        assert_eq!(lines.len(), 2, "{err}");
        assert_eq!(
            lines[0],
            "Claude Code: Cannot write /home/me/.claude/settings.json: No space left on device \
             (os error 28). Check its permissions."
        );
        assert!(lines[1].starts_with("Claude Desktop: "), "{err}");
        assert_eq!(
            report(&[(AgentId::Hermes, Err(Error::CliUnknown))]).0,
            EXIT_COMMAND_ERROR,
            "one failure is enough"
        );
    }

    #[test]
    fn uninstall_runs_here_and_wrong_use_exits_2_before_anything_is_looked_at() {
        assert!(
            USAGE.contains("toolcrab uninstall [--integrations-only] [--dry-run] [--yes]"),
            "in the usage"
        );
        let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
        for told in [
            "its downloaded models and updates",
            "your settings, history and recordings stay",
        ] {
            assert!(usage.contains(told), "the usage says: {told}");
        }
        assert_eq!(app_start(&args(&["uninstall"])), None);
        for wrong in [
            &["uninstall", "--bogus"][..],
            &["uninstall", "--integrations-only", "--yes", "--bogus"],
            &["uninstall", "--integrations-only", "--dry-run", "--bogus"],
        ] {
            assert_eq!(run(&args(wrong)), EXIT_USAGE, "{wrong:?}");
        }
    }

    #[test]
    fn doctor_runs_here_with_only_an_optional_json_flag() {
        let call = |words: &[&str]| doctor_call(&args(words));
        assert_eq!(call(&["doctor"]), Some(Ok(false)));
        assert_eq!(call(&["doctor", "--json"]), Some(Ok(true)));
        assert_eq!(
            call(&["doctor", "--bogus"]),
            Some(Err(
                "`toolcrab doctor` takes only `--json`, not `--bogus`".into()
            ))
        );
        assert!(matches!(
            call(&["doctor", "--json", "--json"]),
            Some(Err(_))
        ));
        assert!(matches!(call(&["doctor", "--help"]), Some(Err(_))));
        assert!(matches!(call(&["doctor", "extra"]), Some(Err(_))));
        assert_eq!(call(&[]), None);
        assert_eq!(
            call(&["clipboard", "doctor"]),
            None,
            "only as the first word"
        );
        assert_eq!(call(&["--json", "doctor"]), None);
    }

    #[test]
    fn report_runs_here_with_only_an_optional_print_flag() {
        let call = |words: &[&str]| report_call(&args(words));
        assert_eq!(call(&["report"]), Some(Ok(false)));
        assert_eq!(call(&["report", "--print"]), Some(Ok(true)));
        assert_eq!(
            call(&["report", "--json"]),
            Some(Err(
                "`toolcrab report` takes only `--print`, not `--json`".into()
            ))
        );
        assert!(matches!(
            call(&["report", "--print", "--print"]),
            Some(Err(_))
        ));
        assert_eq!(call(&["doctor"]), None);
        assert_eq!(call(&["--print", "report"]), None);
        assert_eq!(call(&["clipboard", "report"]), None);
        assert!(USAGE.contains("toolcrab report [--print] "), "in the usage");
    }

    #[test]
    fn only_a_lone_version_flag_asks_for_the_version() {
        let call = |words: &[&str]| version_call(&args(words));
        assert!(call(&["--version"]));
        assert!(call(&["-V"]));
        for words in [
            &[][..],
            &["-v"],
            &["--Version"],
            &["--version="],
            &["--version", "--version"],
            &["--version", "--json"],
            &["clipboard", "--version"],
            &["--", "--version"],
        ] {
            assert!(!call(words), "{words:?} is not a version call");
        }
        assert!(USAGE.contains("toolcrab --version "), "in the usage");
    }

    #[test]
    fn the_version_text_is_the_program_name_and_the_workspace_version() {
        let manifest = include_str!("../../../Cargo.toml");
        let workspace = manifest
            .split("[workspace.package]")
            .nth(1)
            .and_then(|section| section.lines().find(|line| line.starts_with("version")))
            .and_then(|line| line.split('"').nth(1))
            .expect("version in [workspace.package]");
        assert_eq!(version_text(), format!("toolcrab {workspace}\n"));
        assert_eq!(env!("CARGO_PKG_VERSION"), workspace);
    }

    #[test]
    fn the_version_flags_exit_ok_without_the_app() {
        assert_eq!(run(&args(&["--version"])), EXIT_OK);
        assert_eq!(run(&args(&["-V"])), EXIT_OK);
    }

    #[test]
    fn a_wrong_doctor_call_exits_with_the_usage_code_without_the_app() {
        assert_eq!(run(&args(&["doctor", "--bogus"])), EXIT_USAGE);
    }

    #[test]
    fn the_command_list_answer_says_the_apps_own_error() {
        let failure = |response| match specs_of(response) {
            Err(Failure { exit, message }) => (exit, message),
            Ok(specs) => panic!("{} specs", specs.len()),
        };
        let refused = Response::failure("permission_denied", "an agent may not list commands");
        assert_eq!(
            failure(refused),
            (EXIT_COMMAND_ERROR, "an agent may not list commands".into())
        );
        let no_message = Response {
            error: None,
            ..Response::failure("x", "")
        };
        assert_eq!(
            failure(no_message).1,
            "toolcrab answered with an error but no message"
        );
        for broken in [json!({ "not": "a list" }), json!([1, 2]), Value::Null] {
            assert_eq!(
                failure(Response::success(broken.clone())),
                (
                    EXIT_COMMAND_ERROR,
                    "the app sent an invalid command list".into()
                ),
                "{broken}"
            );
        }
        let listed = serde_json::to_value(specs()).unwrap();
        assert_eq!(
            specs_of(Response::success(listed)).ok().map(|s| s.len()),
            Some(specs().len())
        );
        assert_eq!(
            specs_of(Response::success(json!([]))).ok().map(|s| s.len()),
            Some(0),
            "an empty list is a list"
        );
    }

    #[test]
    fn general_help_with_and_without_the_app() {
        let running = general_help(Some(&specs()));
        assert!(running.starts_with(&usage()));
        assert!(running.contains("toolcrab clipboard get <entry>\n      Get one entry."));
        let stopped = general_help(None);
        assert!(stopped.starts_with(&usage()));
        for help in [&running, &stopped] {
            assert!(help.contains("\n  toolcrab doctor [--json]  "), "{help}");
        }
        assert!(stopped.contains("start it with `toolcrab`"));
        assert!(!stopped.contains("clipboard"));
    }

    #[test]
    fn the_usage_names_where_the_tray_icon_sits_on_this_os() {
        let usage = usage();
        assert!(
            !usage.contains("{tray}") && !usage.contains("%{"),
            "{usage}"
        );
        let tray = toolcrab_ui::i18n::english("menu-bar", "%{tray}");
        assert!(
            usage.starts_with(&format!("Toolcrab: {tray} utilities ")),
            "{usage}"
        );
        assert!(
            usage.contains(&format!("start the app ({tray} icon)\n")),
            "{usage}"
        );
    }

    #[test]
    fn render_text_result_as_is() {
        assert_eq!(
            render(&json!({ "type": "text", "text": "a\nb 👋" })),
            "a\nb 👋"
        );
    }

    #[test]
    fn render_list_one_line_per_item() {
        let result = json!([
            { "index": 1, "type": "text", "pinned": true, "preview": "hello" },
            { "index": 12, "type": "image", "pinned": false, "preview": "2x1 image" },
        ]);
        assert_eq!(
            render(&result),
            "  1  text    📌  hello\n 12  image   2x1 image"
        );
    }

    #[test]
    fn render_empty_list() {
        assert_eq!(render(&json!([])), "(none)");
    }

    #[test]
    fn render_object_as_key_value_lines() {
        assert_eq!(
            render(&json!({ "type": "image", "path": "/x.png", "width": 2, "height": null })),
            "type: image\npath: /x.png\nwidth: 2\nheight: -"
        );
        assert_eq!(
            render(&json!({ "type": "files", "paths": ["/a", "/b"] })),
            "type: files\npaths:\n  /a\n  /b"
        );
    }

    #[test]
    fn render_a_stored_preset_with_what_went_wrong_in_plain_words() {
        let saved = |in_use| {
            let note = json!({ "why": "there is no audio output device", "in_use": in_use });
            render(&json!({ "name": "Night", "points": [], "not_playing": note }))
        };
        let start = "name: Night\npoints:\n\nThe preset is saved, but does not play at its \
                     source: there is no audio output device. ";
        let chosen = "It is chosen there and plays once it can.";
        assert_eq!(saved(true), format!("{start}{chosen}"));
        assert_eq!(saved(false), format!("{start}It is not chosen there."));

        assert_eq!(
            render(&json!({ "deleted": "Night", "master": false, "written": false })),
            "deleted: Night\nmaster: false\nThe change could not be saved to disk, so a restart \
             of Toolcrab may undo it."
        );
        assert_eq!(
            render(&json!({ "removed": 3, "written": false })),
            "removed: 3\nThe change could not be saved to disk, so a restart of Toolcrab may undo it."
        );
        assert_eq!(render(&json!({ "written": "Claude" })), "written: Claude");
    }

    #[test]
    fn render_presets_with_their_kind_and_who_uses_them() {
        let result = json!([
            { "name": "Night", "bands": [1, 2], "used_by": ["com.apple.Music", "com.spotify.client"], "master": true },
            { "name": "Desk", "points": [], "used_by": ["com.apple.Music"], "master": false },
            { "name": "Loud", "bands": [3], "used_by": [], "master": true },
            { "name": "Free", "points": [], "used_by": [], "master": false },
        ]);
        assert_eq!(
            render(&result),
            "Night  bands  used by com.apple.Music, com.spotify.client, master\n\
             Desk  points  used by com.apple.Music\n\
             Loud  bands  used by master\n\
             Free  points"
        );
    }

    #[test]
    fn render_scalars_and_unknown_items() {
        assert_eq!(render(&json!(null)), "-");
        assert_eq!(render(&json!(42)), "42");
        assert_eq!(render(&json!("plain")), "plain");
        assert_eq!(render(&json!([1, "a", { "x": 1 }])), "1\na\n{\"x\":1}");
    }

    #[test]
    fn write_out_copies_a_file_or_writes_text() {
        let dir = toolcrab_core::testing::TempDir::new("cli-out");
        let source = dir.join("source.png");
        fs::write(&source, [1, 2, 3]).unwrap();

        let copied = dir.join("copy.png");
        write_out(&json!({ "path": source }), &copied).unwrap();
        assert_eq!(fs::read(&copied).unwrap(), [1, 2, 3]);

        let text = dir.join("text.txt");
        write_out(&json!({ "type": "text", "text": "héllo" }), &text).unwrap();
        assert_eq!(fs::read_to_string(&text).unwrap(), "héllo");

        let error =
            write_out(&json!({ "type": "files", "paths": [] }), &dir.join("x")).unwrap_err();
        assert_eq!(
            error,
            "this result has no file or text to write with `--out`"
        );

        let missing =
            write_out(&json!({ "path": dir.join("gone.png") }), &dir.join("y")).unwrap_err();
        assert!(missing.starts_with("cannot copy"), "{missing}");

        let bad_target =
            write_out(&json!({ "text": "x" }), &dir.join("no-dir").join("t.txt")).unwrap_err();
        assert!(bad_target.starts_with("cannot write"), "{bad_target}");
    }

    #[test]
    fn render_audio_list_marks_playing_apps() {
        let result = json!([
            { "name": "Browser", "bundle_id": "com.example.Browser", "pid": 1, "playing": true, "volume": 100, "muted": false },
            { "name": "Музыка", "bundle_id": null, "pid": 2, "playing": false, "volume": 100, "muted": false },
        ]);
        assert_eq!(render(&result), "▶  Browser\n   Музыка");
        let changed = json!([{ "name": "Music", "playing": false, "volume": 20, "muted": true }]);
        assert_eq!(render(&changed), "   Music  20%  muted");
    }

    #[test]
    fn capabilities_is_a_word_of_its_own_and_reads_as_text() {
        let mut specs = specs();
        specs.push(CommandSpec::without_params(
            CAPABILITIES,
            "Everything.",
            Effect::ReadOnly,
        ));
        assert_eq!(
            parse_with(&["capabilities"], &specs),
            (CAPABILITIES.to_string(), json!({}))
        );
        let invocation = parse(&args(&["capabilities", "--json"]), &specs).unwrap();
        assert!(invocation.json);
        let mut destructive = specs[2].clone();
        destructive.name = "clipboard.delete".into();
        destructive.effect = Effect::Destructive;
        let result = json!({
            "app": "Toolcrab",
            "version": "9.9.9",
            "features": [
                { "id": "clipboard", "name": "Clipboard history", "on": true },
                { "id": "processes", "name": "Processes", "on": false },
            ],
            "commands": [specs[2], destructive, { "name": "broken" }],
            "settings": [
                { "name": "clipboard.privacy", "value": true, "default": false,
                  "place": "Settings → Clipboard → Privacy mode", "description": "Hide.",
                  "agent_writable": false },
                { "name": "monitor.cards", "value": ["gpu", "cpu"], "default": ["cpu"],
                  "place": "config.toml", "description": "Cards.", "agent_writable": true },
            ],
        });
        let text = capabilities_text(&result);
        assert!(text.starts_with("Toolcrab 9.9.9\n"), "{text}");
        assert!(
            text.contains("  on   clipboard  Clipboard history\n"),
            "{text}"
        );
        assert!(text.contains("  off  processes  Processes\n"), "{text}");
        assert!(
            text.contains("  toolcrab clipboard get <entry>\n      Get one entry. [read only]\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "  toolcrab clipboard delete <entry>\n      Get one entry. [destructive]\n"
            ),
            "{text}"
        );
        assert!(!text.contains("broken"), "a malformed command is skipped");
        assert!(text.contains(
            "  clipboard.privacy = true  (default false; Settings → Clipboard → Privacy mode; agents may not change it)\n"
        ), "{text}");
        assert!(
            text.contains(
                "  monitor.cards = [\"gpu\",\"cpu\"]  (default [\"cpu\"]; config.toml)\n"
            ),
            "{text}"
        );
        assert_eq!(
            capabilities_text(&json!({})),
            "Toolcrab -\n\nModules:\n\nCommands:\n\nSettings (name = value; default; where to change it):\n"
        );
    }

    /// Takes `room` bytes, then fails every write with `kind`.
    struct Closing {
        taken: Vec<u8>,
        room: usize,
        kind: io::ErrorKind,
    }

    impl Closing {
        fn new(room: usize, kind: io::ErrorKind) -> Self {
            Self {
                taken: Vec::new(),
                room,
                kind,
            }
        }
    }

    impl Write for Closing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let free = self.room - self.taken.len();
            if free == 0 {
                return Err(self.kind.into());
            }
            let n = bytes.len().min(free);
            self.taken.extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_reader_that_left_before_the_first_byte_is_a_quiet_end() {
        let mut out = Closing::new(0, io::ErrorKind::BrokenPipe);
        assert_eq!(exit_of(write_text(&mut out, "line\n")), Ok(()));
        assert!(out.taken.is_empty());
    }

    #[test]
    fn a_reader_that_left_in_the_middle_of_a_long_text_is_a_quiet_end() {
        let text = "a line of output\n".repeat(10_000);
        let mut out = Closing::new(4096, io::ErrorKind::BrokenPipe);
        assert_eq!(exit_of(write_text(&mut out, &text)), Ok(()));
        assert_eq!(out.taken, text.as_bytes()[..4096]);
    }

    #[test]
    fn another_write_error_is_a_command_error() {
        for room in [0, 3] {
            let mut out = Closing::new(room, io::ErrorKind::Other);
            assert_eq!(
                exit_of(write_text(&mut out, "line\n")),
                Err(EXIT_COMMAND_ERROR),
                "{room}"
            );
        }
        let mut out = Closing::new(usize::MAX, io::ErrorKind::Other);
        struct FailingFlush;
        impl Write for FailingFlush {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::Other.into())
            }
        }
        assert_eq!(
            exit_of(write_text(&mut FailingFlush, "line")),
            Err(EXIT_COMMAND_ERROR),
            "a failed flush"
        );
        assert_eq!(
            exit_of(write_text(&mut out, "")),
            Ok(()),
            "nothing to write"
        );
    }

    #[test]
    fn a_working_writer_gets_the_exact_bytes() {
        for text in [
            "",
            "no newline",
            "one line\n",
            "two\nlines\n\n",
            "ünïcode ✓\n",
        ] {
            let mut out = Vec::new();
            assert_eq!(exit_of(write_text(&mut out, text)), Ok(()), "{text:?}");
            assert_eq!(out, text.as_bytes(), "{text:?}");
        }
    }
}
