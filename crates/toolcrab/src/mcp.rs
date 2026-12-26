//! `toolcrab mcp`: a minimal MCP server over stdin / stdout (JSON-RPC 2.0, one message per
//! line) for desktop agents without a shell. By default ([`Mode::Compact`]) it offers three
//! tools that list and run the commands; with `--full` ([`Mode::Full`]) one tool per feature
//! command and per settings command. Either way each call runs through the same socket as the
//! CLI, marked as coming from an agent (`Caller::Mcp`), so schemas, validation and errors match.
//! `--agent <id>` names the agent the session serves; every request carries that label.
//!
//! Choices:
//! - Two protocol eras, chosen per request: one whose `params._meta` names
//!   `io.modelcontextprotocol/protocolVersion` is served statelessly as MCP 2026-07-28
//!   (`server/discover`, `tools/list`, `tools/call`, `prompts/list`, `prompts/get`); every other
//!   one as the `initialize` handshake era ([`SUPPORTED_VERSIONS`]), which is unchanged.
//! - Legacy requests are served before `initialize` too (lenient: some clients probe
//!   `tools/list`), as for the newest legacy protocol version.
//! - Every `--full` tool carries `annotations` derived from its command's `Effect`, and a
//!   `title`; the compact tools carry fixed ones. Both only for the protocol versions that
//!   know them (annotations since 2025-03-26, the tool's own `title` since 2025-06-18).
//! - A successful tool result carries one JSON object twice, as text and as `structuredContent`:
//!   an object payload as is, any other as `{"result": <value>}`; no tool declares an
//!   `outputSchema`. Protocol versions before 2025-06-18 get the same text only. A result with
//!   an embedded image has no `structuredContent`.
//! - A failing tool answers with a tool result with `isError: true` and one actionable text;
//!   JSON-RPC errors are only for malformed requests, unknown tools and an unsupported
//!   protocol version (MCP 2025-11-25, "Tools → Error Handling").
//! - Batches (JSON arrays) are refused with -32600; newer MCP revisions dropped them.
//! - stdout carries only protocol messages; diagnostics go to stderr.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::{Value, json};
use toolcrab_core::{AgentLabel, Command, CommandSpec, Effect, Settings};
use toolcrab_ipc::lines::{Line, read_line, skip_rest_of_line};
use toolcrab_platform::Capabilities;

/// Protocol revisions `initialize` can agree, newest first.
pub const SUPPORTED_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The stateless protocol revision, served to requests that claim it in `params._meta`.
pub const MODERN_VERSION: &str = "2026-07-28";

/// The `params._meta` keys of a modern request, and the `result._meta` key of its answer.
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_INFO_KEY: &str = "io.modelcontextprotocol/clientInfo";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// How long a modern client may cache `server/discover` and `tools/list`, in milliseconds.
const CACHE_TTL_MS: u64 = 300_000;

/// Longest accepted message line, in bytes (1 MiB).
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Larger stored images are not embedded in a tool result; the result keeps the path.
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// The first protocol version with tool annotations.
const ANNOTATIONS_SINCE: &str = "2025-03-26";
/// The first protocol version with a tool `title`.
const TITLE_SINCE: &str = "2025-06-18";
/// The first protocol version with `structuredContent` in a tool result.
const STRUCTURED_SINCE: &str = "2025-06-18";

/// What an agent gets when the app does not answer on its socket. It must not start the app.
pub const NOT_RUNNING: &str = "Toolcrab is not running, so this tool cannot reach it. Ask the \
    user to start the Toolcrab app, then try again. Do not start it yourself.";

/// The tools of [`Mode::Compact`].
const LIST_COMMANDS: &str = "list_commands";
const RUN_READONLY: &str = "run_readonly";
const RUN_CHANGE: &str = "run_change";
const RUN_ACTION: &str = "run_action";

/// The keys of `list_commands`' arguments, of the run tools' arguments, and the values of
/// `list_commands`' `detail`.
const LIST_KEYS: [&str; 2] = ["group", "detail"];
const RUN_KEYS: [&str; 2] = ["command", "args"];
const LIST_DETAILS: [&str; 3] = ["names", "brief", "schema"];

/// How `tools/list` offers the commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Four tools: `list_commands`, `run_readonly`, `run_change` and `run_action`.
    Compact,
    /// One tool per command (`toolcrab mcp --full`).
    Full,
}

/// The flag of `toolcrab mcp` whose value labels the session's agent (`agents::AgentId`'s ids).
pub const AGENT_FLAG: &str = "--agent";

/// The end `agent_error` gives an `invalid_args` answer; compact mode tells argument errors
/// apart by it.
const CHECK_ARGS: &str = "Check the arguments against this tool's input schema and call it again.";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_VERSION: i64 = -32022;

/// What the protocol handling needs from the outside world.
pub trait Backend {
    /// Runs a command in the app. `Err` carries the message shown to the agent.
    fn run(&self, command: Command) -> Result<Value, String>;
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Where the clipboard stores its PNGs; `None` when the app data dir is unknown.
    fn images_dir(&self) -> Option<PathBuf>;

    /// Waits between two asks of a pending command (see `poll`).
    fn wait(&self, every: std::time::Duration) {
        std::thread::sleep(every);
    }
}

/// The real backend: the IPC socket of the running app and the local file system. `agent` is
/// the session's label (`--agent`), sent with every request.
struct SocketBackend {
    agent: Option<AgentLabel>,
}

impl Backend for SocketBackend {
    fn run(&self, command: Command) -> Result<Value, String> {
        let endpoint = crate::ipc::endpoint().map_err(|error| unreachable_app(&error))?;
        let request = agent_request(command, self.agent.as_ref());
        let response = match toolcrab_ipc::send(&endpoint, &request) {
            Ok(response) => response,
            Err(error) if error.is::<toolcrab_ipc::NotRunning>() => return Err(NOT_RUNNING.into()),
            Err(error) => return Err(unreachable_app(&error)),
        };
        if response.ok {
            return Ok(response.result.unwrap_or(Value::Null));
        }
        Err(match response.error {
            Some(error) => agent_error(&error.code, &error.message),
            None => agent_error("failed", "Toolcrab answered with an error but no message"),
        })
    }

    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn images_dir(&self) -> Option<PathBuf> {
        toolcrab_clipboard::images_dir().ok()
    }
}

/// The socket exists but the talk failed (no answer in time, a broken reply).
fn unreachable_app(error: &anyhow::Error) -> String {
    format!(
        "Cannot talk to Toolcrab: {error:#}. Try again in a moment; if it keeps failing, ask \
         the user to check that the Toolcrab app is running and responds.\n{BUG_HINT}"
    )
}

/// The last line of an error that may be Toolcrab's own bug (`internal`, `unavailable`, a broken
/// talk with the app, no final answer); never of a refusal, bad arguments, an unknown command or
/// an app that is not running.
pub const BUG_HINT: &str = "If this looks like a Toolcrab bug, ask the user whether to report \
                            it; if yes, run report.open with a title and details.";

/// The text an agent gets for an error answer of the app (`code` as in the IPC protocol):
/// the app's message, plus the next step where the message does not say it.
pub fn agent_error(code: &str, message: &str) -> String {
    let message = message.trim_end_matches('.');
    match code {
        "invalid_args" => format!("{message}. {CHECK_ARGS}"),
        "unknown_feature" | "unknown_command" => format!(
            "{message}. The running Toolcrab app does not have this tool; it may be an older \
             version. Ask the user to update or restart Toolcrab."
        ),
        // The message says whether the command ran, so a retry could do it twice.
        "unavailable" => format!(
            "{message}. If it keeps happening, ask the user to check the Toolcrab app.\n{BUG_HINT}"
        ),
        "internal" => format!("{message}.\n{BUG_HINT}"),
        _ => format!("{message}."),
    }
}

/// The socket request for `command`, marked as coming from an agent with the label `agent`.
fn agent_request(command: Command, agent: Option<&AgentLabel>) -> toolcrab_ipc::Request {
    let mut request = toolcrab_ipc::Request::new(&command.name, command.args);
    request.caller = toolcrab_core::Caller::Mcp;
    request.agent = agent.map(|agent| agent.as_str().to_string());
    request
}

/// Runs the server until stdin ends. Returns the exit code.
pub fn run(args: &[String]) -> i32 {
    let Some((mode, agent)) = options(args) else {
        eprintln!("toolcrab: `toolcrab mcp` takes only `--full` and `--agent <id>`");
        return crate::cli::EXIT_USAGE;
    };
    let settings = config().unwrap_or_default();
    let specs = tool_specs(&settings);
    let mut session = Session::new(
        &specs,
        mode,
        instructions(
            &modules(&settings),
            &toolcrab_platform::capabilities(),
            mode,
        ),
    );
    match serve(
        io::stdin().lock(),
        io::stdout().lock(),
        &mut session,
        &SocketBackend { agent },
    ) {
        Ok(()) => crate::cli::EXIT_OK,
        Err(error) => {
            log::error!("mcp: {error}");
            crate::cli::EXIT_COMMAND_ERROR
        }
    }
}

/// The mode and agent label `toolcrab mcp`'s arguments ask for: `--full` and `--agent <id>`,
/// each at most once, in any order. Any `<id>` is taken, cut to `AgentLabel`'s form (an id this
/// build does not know may come from a newer app); `None` for any other argument, a repeated
/// flag or a missing value.
fn options(args: &[String]) -> Option<(Mode, Option<AgentLabel>)> {
    let (mut mode, mut agent) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--full" if mode.is_none() => mode = Some(Mode::Full),
            AGENT_FLAG if agent.is_none() => {
                let value = args.next().filter(|value| !value.starts_with("--"))?;
                agent = Some(AgentLabel::new(value));
            }
            _ => return None,
        }
    }
    Some((mode.unwrap_or(Mode::Compact), agent.flatten()))
}

/// Command specs of every feature and of the app (`settings_commands::app_specs`),
/// whether or not the app runs: tools are known up front, those of features this OS cannot run
/// left out. A command that always needs a switch
/// (`processes.stop`: `[processes] agent_stop`) is among them only while the switch is on in
/// `settings` (`CommandSpec::offered_to_agents`); the app checks it again on each call.
fn tool_specs(settings: &Settings) -> Vec<CommandSpec> {
    tool_specs_on(settings, &toolcrab_platform::capabilities())
}

/// `tool_specs` where the session offers `capabilities`: no command of a feature, and no
/// command or argument word, that needs what it lacks.
fn tool_specs_on(settings: &Settings, capabilities: &Capabilities) -> Vec<CommandSpec> {
    crate::all_features()
        .features
        .iter()
        .filter(|feature| capabilities.offers(feature.needs()))
        .flat_map(|feature| feature.commands())
        .filter(|spec| spec.offered_on(capabilities))
        .chain(crate::settings_commands::app_specs_on(capabilities))
        .filter(|spec| spec.offered_to_agents(settings))
        .collect()
}

/// The config file, read once at the start and migrated in memory only; `None` when it cannot
/// be read.
fn config() -> Option<Settings> {
    let dirs = toolcrab_platform::app_dirs().ok()?;
    Settings::load_with(
        &dirs.config.join("config.toml"),
        crate::config_migrations::STEPS,
    )
    .ok()
    .map(|loaded| loaded.settings)
}

/// `(id, name, on)` of every feature that offers agents a command, in the app's order. The
/// island (no commands) is left out, so the notch, which only the app can see, does not matter.
fn modules(settings: &Settings) -> Vec<(&'static str, &'static str, bool)> {
    modules_offered(settings, &toolcrab_platform::capabilities())
}

/// `modules` where the session offers `capabilities`.
fn modules_offered(
    settings: &Settings,
    capabilities: &Capabilities,
) -> Vec<(&'static str, &'static str, bool)> {
    crate::all_features()
        .features
        .iter()
        .filter(|feature| capabilities.offers(feature.needs()) && !feature.commands().is_empty())
        .map(|feature| {
            let on = settings.feature_enabled(feature.id());
            (feature.id(), feature.name(), on)
        })
        .collect()
}

/// What a module lets an agent do, in the user's words, by feature id; `None` for an id
/// without one.
fn module_phrase(id: &str) -> Option<&'static str> {
    Some(match id {
        "clipboard" => "clipboard history",
        "audio" => "per-app volume and mute, the output device, microphone mute",
        "awake" => "keeping the computer awake",
        "color" => "a colour picker",
        "monitor" => "a CPU and memory monitor",
        "processes" => "processes and ports",
        "homebrew" => "outdated Homebrew packages",
        "dictation" => "dictations (agents never start one)",
        "timer" => "timers",
        "media" => "media play, pause and next",
        _ => return None,
    })
}

/// A privacy setting agents cannot switch on by default, so the text sends the user to it.
const COPY_ON_SELECT: &str = " Clipboard history can also copy on select; only the user turns \
                              that on, in Settings → Selection.";

/// The `instructions` of `initialize` and `server/discover`: a short map of the app for an agent
/// (under 1500 characters), for the tools of `mode`. The first 512 characters stand alone: what the
/// app does with the modules that are on (`modules`: id, name and on / off) and how to start.
/// `capabilities` are this session's: a feature this OS lacks is not named.
pub fn instructions(
    modules: &[(&str, &str, bool)],
    capabilities: &Capabilities,
    mode: Mode,
) -> String {
    let phrases: Vec<&str> = modules
        .iter()
        .filter(|(_, _, on)| *on)
        .filter_map(|(id, _, _)| module_phrase(id))
        .collect();
    let clipboard_on = modules.iter().any(|(id, _, on)| *id == "clipboard" && *on);
    // Not in "It covers": the first 512 characters have no room left.
    let copy_on_select = if clipboard_on
        && capabilities.offers(Some(toolcrab_platform::Capability::SelectionCopy))
    {
        COPY_ON_SELECT
    } else {
        ""
    };
    let on: Vec<&str> = modules
        .iter()
        .filter(|(_, _, on)| *on)
        .map(|(_, name, _)| *name)
        .collect();
    let can = if phrases.is_empty() {
        "its own windows and settings".to_string()
    } else {
        format!("{}, and its own windows and settings", phrases.join(", "))
    };
    let on = if on.is_empty() {
        "none".to_string()
    } else {
        on.join(", ")
    };
    let (start, discover) = match mode {
        Mode::Compact => (
            "Start with list_commands, then run_readonly (reads), run_change (no deletes) or \
             run_action (deletes).",
            "Run settings.list to see every option and its allowed values, or \
             toolcrab.capabilities for everything at once.",
        ),
        Mode::Full => (
            "Each command is a tool: its name with _ for the dot (clipboard.list is \
             clipboard_list).",
            "Call settings_list to see every option and its allowed values, or \
             toolcrab_capabilities for everything at once.",
        ),
    };
    format!(
        "Toolcrab is a desktop app on the user's own computer; these tools act in the running \
         app. It covers {can}. {start} Modules on: {on}. The user turns modules on and off in \
         Settings → Modules.{copy_on_select} {discover} By default agents cannot change privacy \
         settings, read likely passwords in full or stop processes; only the user can allow \
         these, in Toolcrab's Settings. The user can see what you change and each password you read in \
         full. Never ask the user for a password. If a tool says Toolcrab is not running, ask \
         the user to start it."
    )
}

/// One server run: its commands and how it offers them, the `instructions` for `initialize`
/// and `server/discover`, and the legacy protocol version `initialize` agreed (the newest
/// until then; modern requests never read it).
pub struct Session<'a> {
    specs: &'a [CommandSpec],
    mode: Mode,
    instructions: String,
    version: &'static str,
}

impl<'a> Session<'a> {
    pub fn new(specs: &'a [CommandSpec], mode: Mode, instructions: String) -> Self {
        Self {
            specs,
            mode,
            instructions,
            version: SUPPORTED_VERSIONS[0],
        }
    }
}

/// Reads messages from `input` until it ends and writes one line per response to `output`.
/// Blank lines are skipped; a `\r` before the newline is ignored.
pub fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    session: &mut Session,
    backend: &dyn Backend,
) -> io::Result<()> {
    loop {
        let response = match read_line(&mut input, MAX_LINE_BYTES)? {
            Line::End => return Ok(()),
            Line::TooLong => {
                skip_rest_of_line(&mut input);
                let message = format!("a message may have at most {MAX_LINE_BYTES} bytes");
                Some(error(Value::Null, INVALID_REQUEST, message))
            }
            Line::Request(bytes) => match String::from_utf8(bytes) {
                Ok(line) if line.trim().is_empty() => None,
                Ok(line) => respond(line.trim_end_matches('\r'), session, backend),
                Err(_) => Some(error(Value::Null, PARSE_ERROR, "the message is not UTF-8")),
            },
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
}

/// The response to one message, or `None` for notifications and client responses.
pub fn respond(line: &str, session: &mut Session, backend: &dyn Backend) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(problem) => {
            return Some(error(
                Value::Null,
                PARSE_ERROR,
                format!("invalid JSON: {problem}"),
            ));
        }
    };
    if message.is_array() {
        return Some(error(
            Value::Null,
            INVALID_REQUEST,
            "batch requests are not supported",
        ));
    }
    let Some(object) = message.as_object() else {
        return Some(error(
            Value::Null,
            INVALID_REQUEST,
            "a message must be a JSON object",
        ));
    };
    let method = object.get("method").and_then(Value::as_str);
    let id = match object.get("id") {
        // A notification never gets an answer, not even an error.
        None => return None,
        Some(id @ (Value::String(_) | Value::Number(_))) => id.clone(),
        Some(_) => {
            return Some(error(
                Value::Null,
                INVALID_REQUEST,
                "`id` must be a string or a number",
            ));
        }
    };
    if method.is_none() && (object.contains_key("result") || object.contains_key("error")) {
        // A response from the client; this server sends no requests, so there is nothing to do.
        return None;
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error(id, INVALID_REQUEST, "`jsonrpc` must be \"2.0\""));
    }
    let Some(method) = method else {
        return Some(error(id, INVALID_REQUEST, "missing `method`"));
    };
    let params = match object.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(params @ Value::Object(_)) => params.clone(),
        Some(_) => return Some(error(id, INVALID_PARAMS, "`params` must be an object")),
    };
    if let Some(meta) = params["_meta"]
        .as_object()
        .filter(|meta| meta.contains_key(VERSION_KEY))
    {
        return Some(respond_modern(id, method, &params, meta, session, backend));
    }
    Some(match method {
        "initialize" => success(id, initialize(&params, session)),
        "ping" => success(id, json!({})),
        "tools/list" => success(
            id,
            json!({ "tools": listed_tools(session, session.version) }),
        ),
        "prompts/list" => success(id, list_prompts()),
        "prompts/get" => match get_prompt(&params, session.mode) {
            Ok(prompt) => success(id, prompt),
            Err(message) => error(id, INVALID_PARAMS, message),
        },
        "tools/call" => match logged_call(&params, session.specs, session.mode, backend) {
            Ok(mut result) => {
                if let Some(fields) = result.as_object_mut()
                    && session.version < STRUCTURED_SINCE
                {
                    fields.remove("structuredContent");
                }
                success(id, result)
            }
            Err(message) => error(id, INVALID_PARAMS, message),
        },
        other => error(id, METHOD_NOT_FOUND, format!("unknown method `{other}`")),
    })
}

/// The response to a request that claims a protocol version in `meta` (its `params._meta`):
/// served as [`MODERN_VERSION`], whatever earlier requests agreed.
fn respond_modern(
    id: Value,
    method: &str,
    params: &Value,
    meta: &serde_json::Map<String, Value>,
    session: &Session,
    backend: &dyn Backend,
) -> Value {
    let malformed =
        |key: &str| format!("request _meta is missing or has malformed required fields: {key}");
    let Some(version) = meta.get(VERSION_KEY).and_then(Value::as_str) else {
        return error(id, INVALID_PARAMS, malformed(VERSION_KEY));
    };
    if version != MODERN_VERSION {
        let supported: Vec<&str> = std::iter::once(MODERN_VERSION)
            .chain(SUPPORTED_VERSIONS)
            .collect();
        let mut response = error(id, UNSUPPORTED_VERSION, "Unsupported protocol version");
        response["error"]["data"] = json!({ "supported": supported, "requested": version });
        return response;
    }
    if !meta.get(CAPABILITIES_KEY).is_some_and(Value::is_object) {
        return error(id, INVALID_PARAMS, malformed(CAPABILITIES_KEY));
    }
    if meta
        .get(CLIENT_INFO_KEY)
        .is_some_and(|info| !info.is_object())
    {
        return error(id, INVALID_PARAMS, malformed(CLIENT_INFO_KEY));
    }
    if method == "server/discover" {
        let info = meta.get(CLIENT_INFO_KEY).unwrap_or(&Value::Null);
        log::info!("{}", client_line(info, MODERN_VERSION));
    }
    let mut result = match method {
        "server/discover" => json!({
            "supportedVersions": [MODERN_VERSION],
            "capabilities": { "tools": {}, "prompts": {} },
            "instructions": session.instructions,
            "ttlMs": CACHE_TTL_MS,
            "cacheScope": "private",
        }),
        "tools/list" if params.get("cursor").is_some() => {
            return error(
                id,
                INVALID_PARAMS,
                "invalid cursor: the tool list has one page",
            );
        }
        "tools/list" => json!({
            "tools": listed_tools(session, SUPPORTED_VERSIONS[0]),
            "ttlMs": CACHE_TTL_MS,
            "cacheScope": "private",
        }),
        "prompts/list" => list_prompts(),
        "prompts/get" => match get_prompt(params, session.mode) {
            Ok(prompt) => prompt,
            Err(message) => return error(id, INVALID_PARAMS, message),
        },
        "tools/call" => match logged_call(params, session.specs, session.mode, backend) {
            Ok(result) => result,
            Err(message) => return error(id, INVALID_PARAMS, message),
        },
        other => return error(id, METHOD_NOT_FOUND, format!("unknown method `{other}`")),
    };
    result["resultType"] = json!("complete");
    result["_meta"][SERVER_INFO_KEY] = server_info();
    success(id, result)
}

/// The ready-made requests of `prompts/list`: name, title, description and the text `prompts/get`
/// sends as a user message; `{discover}` and `{settings}` in a text are the calls that list the
/// commands and the settings in the session's mode.
const PROMPTS: [(&str, &str, &str, &str); 2] = [
    (
        "tour",
        "What Toolcrab can do",
        "A short tour of what Toolcrab can do on this computer, with example requests to try.",
        "Show me what you can do with Toolcrab on this computer. First find out which modules \
         are on and which tools you have: use the instructions you already got and {discover}. \
         Then give a short overview grouped by module, one line each, only for the modules that \
         are on. Then suggest 5 example requests I could type next: at least one that changes a \
         setting (for example the dictation shortcut) and one that does something visible at \
         once (for example a timer). Answer in my language. During this tour change nothing and \
         read no clipboard content.",
    ),
    (
        "shortcuts",
        "Show and change Toolcrab's shortcuts",
        "List Toolcrab's keyboard shortcuts and change one after asking which keys to use.",
        "List Toolcrab's current keyboard shortcuts, the hotkey settings ({settings}), and say \
         what each one does. Then ask me which shortcut I want to change and to which keys, and \
         change it only after I answer. If Toolcrab refuses a key combination or it is already \
         taken, tell me and ask for another one.",
    ),
];

fn list_prompts() -> Value {
    let prompts: Vec<Value> = PROMPTS
        .iter()
        .map(|(name, title, description, _)| {
            json!({ "name": name, "title": title, "description": description })
        })
        .collect();
    json!({ "prompts": prompts })
}

/// The `prompts/get` result for `params.name`; an unknown or missing name is an error message.
fn get_prompt(params: &Value, mode: Mode) -> Result<Value, String> {
    let name = params["name"]
        .as_str()
        .ok_or("`name` must be the name of a prompt")?;
    let (_, _, description, text) = PROMPTS
        .iter()
        .find(|prompt| prompt.0 == name)
        .ok_or_else(|| format!("unknown prompt `{name}`"))?;
    let (discover, settings) = match mode {
        Mode::Compact => (
            "list_commands, or run_readonly with toolcrab.capabilities",
            "run_readonly with settings.list",
        ),
        Mode::Full => ("toolcrab_capabilities", "settings_list"),
    };
    Ok(json!({
        "description": description,
        "messages": [{
            "role": "user",
            "content": { "type": "text", "text": text.replace("{discover}", discover).replace("{settings}", settings) },
        }],
    }))
}

/// The tools of the session's mode, shaped for protocol `version`.
fn listed_tools(session: &Session, version: &str) -> Vec<Value> {
    match session.mode {
        Mode::Compact => compact_tools(version),
        Mode::Full => tools(session.specs, version),
    }
}

fn server_info() -> Value {
    json!({ "name": "toolcrab", "version": env!("CARGO_PKG_VERSION") })
}

fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

/// Answers with the client's protocol version when supported, else with the newest one, and
/// keeps it for the session.
fn initialize(params: &Value, session: &mut Session) -> Value {
    let asked = params["protocolVersion"].as_str();
    session.version = SUPPORTED_VERSIONS
        .into_iter()
        .find(|version| Some(*version) == asked)
        .unwrap_or(SUPPORTED_VERSIONS[0]);
    log::info!("{}", client_line(&params["clientInfo"], session.version));
    json!({
        "protocolVersion": session.version,
        "capabilities": { "tools": {}, "prompts": {} },
        "serverInfo": server_info(),
        "instructions": session.instructions,
    })
}

/// `clipboard.list` → `clipboard_list` (some clients refuse dots in tool names).
pub fn tool_name(command: &str) -> String {
    command.replace('.', "_")
}

/// `clipboard.app_rule` → `Clipboard: app rule`; `commands` → `Commands`.
fn title(command: &str) -> String {
    let (feature, action) = command.split_once('.').unwrap_or((command, ""));
    let feature = feature.replace('_', " ");
    let mut letters = feature.chars();
    let feature: String = letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default();
    if action.is_empty() {
        return feature;
    }
    format!("{feature}: {}", action.replace('_', " "))
}

/// The MCP tool annotations of `spec`, from its `Effect`; open-world only when the spec says
/// it may reach outside this Mac (`x-open-world`).
pub fn annotations(spec: &CommandSpec) -> Value {
    effect_annotations(&title(&spec.name), spec.effect, spec.open_world())
}

/// The MCP tool annotations of a tool titled `title` with `effect`.
fn effect_annotations(title: &str, effect: Effect, open_world: bool) -> Value {
    let (read_only, destructive, idempotent) = effect.hints();
    json!({
        "title": title,
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": open_world,
    })
}

/// The parameter schema of `spec` as an agent gets it.
fn input_schema(spec: &CommandSpec) -> Value {
    let mut schema = spec.params.clone();
    if let Some(schema) = schema.as_object_mut() {
        // Hints for the CLI, the annotations and the agent log; not for the agent.
        schema.remove("x-positional");
        schema.remove("x-open-world");
        schema.remove("x-private-flag");
    }
    schema
}

/// A tool with the `title` and `annotations` protocol `version` knows.
fn tool(name: &str, description: &str, schema: Value, annotations: Value, version: &str) -> Value {
    let mut tool = json!({ "name": name, "description": description, "inputSchema": schema });
    if version >= TITLE_SINCE {
        tool["title"] = annotations["title"].clone();
    }
    if version >= ANNOTATIONS_SINCE {
        tool["annotations"] = annotations;
    }
    tool
}

/// The tool list of [`Mode::Full`] for protocol `version`.
fn tools(specs: &[CommandSpec], version: &str) -> Vec<Value> {
    specs
        .iter()
        .map(|spec| {
            let name = tool_name(&spec.name);
            tool(
                &name,
                &spec.description,
                input_schema(spec),
                annotations(spec),
                version,
            )
        })
        .collect()
}

/// The tool list of [`Mode::Compact`] for protocol `version`.
fn compact_tools(version: &str) -> Vec<Value> {
    let run_schema = |example: &str| {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": format!("The command's name from list_commands, such as {example}."),
                },
                "args": {
                    "type": "object",
                    "description": "The command's arguments, as its input schema in list_commands (detail schema) describes; omit for none.",
                },
            },
            "required": ["command"],
            "additionalProperties": false,
        })
    };
    // The run tools are open-world: the Homebrew reads may download its index.
    vec![
        tool(
            LIST_COMMANDS,
            "List the Toolcrab commands by group. A group is the part of a name before the dot. \
             detail: names, brief (the default: each name with the \
             first sentence of its description, and its effect in brackets when it is not \
             read-only) or schema (the full description, the effect and the input schema). Run \
             a read-only command with run_readonly, an idempotent or changes one with \
             run_change, a destructive one with run_action.",
            json!({
                "type": "object",
                "properties": {
                    "group": {
                        "type": "string",
                        "description": "Only the commands of this group, such as clipboard.",
                    },
                    "detail": { "type": "string", "enum": LIST_DETAILS },
                },
                "additionalProperties": false,
            }),
            effect_annotations("List commands", Effect::ReadOnly, false),
            version,
        ),
        tool(
            RUN_READONLY,
            "Run a read-only Toolcrab command (effect read_only in list_commands). Others are \
             refused.",
            run_schema("clipboard.list"),
            effect_annotations("Run a read-only command", Effect::ReadOnly, true),
            version,
        ),
        tool(
            RUN_CHANGE,
            "Run a Toolcrab command that changes something but destroys nothing (effect \
             idempotent, changes or read_only). Destructive ones are refused.",
            run_schema("awake.set"),
            effect_annotations("Run a change", Effect::Changes, true),
            version,
        ),
        tool(
            RUN_ACTION,
            "Run any Toolcrab command. Meant for those that delete, clear, reset, cancel or \
             stop; other changes go through run_change.",
            run_schema("timer.start"),
            effect_annotations("Run a command", Effect::Destructive, true),
            version,
        ),
    ]
}

/// The most characters of a client's name or version in the log.
const CLIENT_TEXT_MAX: usize = 40;

/// `mcp: client claude-code 1.2.0 connected (protocol 2025-06-18)` from `initialize`'s
/// `clientInfo`; a missing part reads `?`.
fn client_line(info: &Value, version: &str) -> String {
    let part = |key: &str| {
        info[key]
            .as_str()
            .filter(|text| !text.is_empty())
            .map_or("?".to_string(), |text| {
                text.chars()
                    .filter(|c| !c.is_control())
                    .take(CLIENT_TEXT_MAX)
                    .collect()
            })
    };
    format!(
        "mcp: client {} {} connected (protocol {version})",
        part("name"),
        part("version")
    )
}

/// `call`, logged by `call_line`.
fn logged_call(
    params: &Value,
    specs: &[CommandSpec],
    mode: Mode,
    backend: &dyn Backend,
) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let result = call(params, specs, mode, backend);
    log::info!(
        "{}",
        call_line(params, specs, &result, started.elapsed().as_millis())
    );
    result
}

/// `mcp: run_action timer.start ok in 12 ms`: the tool and, for the compact tools, the command,
/// each only when known (never the arguments or the result). `refused`: the call itself was
/// wrong (`Err`); `failed`: the command answered an error.
fn call_line(
    params: &Value,
    specs: &[CommandSpec],
    result: &Result<Value, String>,
    ms: u128,
) -> String {
    let known = |name: &str| {
        specs
            .iter()
            .any(|spec| spec.name == name || tool_name(&spec.name) == name)
    };
    let tool = params["name"].as_str().unwrap_or_default();
    let tool =
        if known(tool) || [LIST_COMMANDS, RUN_READONLY, RUN_CHANGE, RUN_ACTION].contains(&tool) {
            tool
        } else {
            "an unknown tool"
        };
    let what = match params["arguments"]["command"].as_str().filter(|c| known(c)) {
        Some(command) => format!("{tool} {command}"),
        None => tool.to_string(),
    };
    let outcome = match result {
        Err(_) => "refused",
        Ok(value) if value["isError"] == true => "failed",
        Ok(_) => "ok",
    };
    format!("mcp: {what} {outcome} in {ms} ms")
}

/// A `tools/call` of a tool of `mode`. `Err` is a protocol-level problem with the params
/// (including an unknown tool); command failures come back as `Ok` results with `isError: true`.
fn call(
    params: &Value,
    specs: &[CommandSpec],
    mode: Mode,
    backend: &dyn Backend,
) -> Result<Value, String> {
    let Some(name) = params["name"].as_str() else {
        return Err("`name` must be a string".into());
    };
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(arguments @ Value::Object(_)) => arguments.clone(),
        Some(_) => return Err("`arguments` must be an object".into()),
    };
    if mode == Mode::Compact {
        return match name {
            // JSON without whitespace: the list is long and read by a model, not a person.
            LIST_COMMANDS => Ok(list_commands(&arguments, specs)
                .map_or_else(tool_error, |list| tool_success(list, false))),
            RUN_READONLY | RUN_CHANGE | RUN_ACTION => {
                Ok(run_compact(name, &arguments, specs, backend))
            }
            _ => Err(format!("Unknown tool: {name}")),
        };
    }
    let Some(spec) = specs.iter().find(|spec| tool_name(&spec.name) == name) else {
        return Err(format!("Unknown tool: {name}"));
    };
    Ok(match run_command(spec, arguments, backend) {
        Ok(result) => tool_result(result, backend),
        Err(message) => tool_error(message),
    })
}

/// Runs `spec`'s command with `arguments` in the app and follows a pending answer to the end.
fn run_command(
    spec: &CommandSpec,
    arguments: Value,
    backend: &dyn Backend,
) -> Result<Value, String> {
    backend
        .run(Command::new(&spec.name, arguments))
        .and_then(|first| {
            crate::poll::follow(
                first,
                &mut |command| backend.run(command),
                &mut |every| backend.wait(every),
                || {
                    format!(
                        "Toolcrab gave no final answer within 2 minutes; the action may still \
                         finish in the app. Check its state with the matching list or status \
                         tool before trying again.\n{BUG_HINT}"
                    )
                },
            )
        })
}

/// The group of a command: the part of its name before the dot.
fn group(command: &str) -> &str {
    command.split_once('.').map_or(command, |(group, _)| group)
}

/// The groups of `specs`, in their order.
fn groups(specs: &[CommandSpec]) -> Vec<&str> {
    let mut groups: Vec<&str> = Vec::new();
    for spec in specs {
        if !groups.contains(&group(&spec.name)) {
            groups.push(group(&spec.name));
        }
    }
    groups
}

/// The description up to the end of its first sentence.
fn first_sentence(description: &str) -> &str {
    description
        .match_indices(". ")
        .find(|(at, _)| !description[at + 2..].starts_with(|next: char| next.is_ascii_lowercase()))
        .map_or(description, |(at, _)| &description[..=at])
}

/// `list_commands`: the commands of every group, or of `group`, at `detail`.
fn list_commands(arguments: &Value, specs: &[CommandSpec]) -> Result<Value, String> {
    let unknown = unknown_keys(arguments, &LIST_KEYS);
    if !unknown.is_empty() {
        return Err(format!(
            "Unknown argument {unknown}. {LIST_COMMANDS} takes only: {}.",
            LIST_KEYS.join(", ")
        ));
    }
    let detail = match &arguments["detail"] {
        Value::Null => "brief",
        Value::String(detail) if LIST_DETAILS.contains(&detail.as_str()) => detail,
        other => {
            return Err(format!(
                "`detail` must be names, brief or schema, not {other}."
            ));
        }
    };
    let all = groups(specs);
    let shown = match &arguments["group"] {
        Value::Null => all.clone(),
        Value::String(wanted) if all.contains(&wanted.as_str()) => vec![wanted.as_str()],
        other => {
            return Err(format!(
                "No group {other}. The groups are: {}.",
                all.join(", ")
            ));
        }
    };
    let listed = shown
        .into_iter()
        .map(|shown| {
            let commands: Vec<Value> = specs
                .iter()
                .filter(|spec| group(&spec.name) == shown)
                .map(|spec| match detail {
                    "names" => json!(spec.name),
                    "brief" if spec.effect == Effect::ReadOnly => json!(format!(
                        "{}: {}",
                        spec.name,
                        first_sentence(&spec.description)
                    )),
                    "brief" => json!(format!(
                        "{} ({}): {}",
                        spec.name,
                        spec.effect.as_str(),
                        first_sentence(&spec.description)
                    )),
                    _ => json!({
                        "name": spec.name,
                        "description": spec.description,
                        "effect": spec.effect.as_str(),
                        "inputSchema": input_schema(spec),
                    }),
                })
                .collect();
            json!({ "group": shown, "commands": commands })
        })
        .collect();
    Ok(Value::Array(listed))
}

/// The keys of the object `arguments` that are not in `valid`, as `` `a`, `b` ``; empty when
/// there are none.
fn unknown_keys(arguments: &Value, valid: &[&str]) -> String {
    arguments
        .as_object()
        .into_iter()
        .flat_map(|arguments| arguments.keys())
        .filter(|key| !valid.contains(&key.as_str()))
        .map(|key| format!("`{key}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `run_readonly`, `run_change` and `run_action` (`run_tool`): run the command `arguments`
/// name, as its own tool in [`Mode::Full`] would, when `run_tool` takes its effect (a refusal
/// names [`run_tool_for`] it). Past that, every run tool sends the same request. An argument error,
/// and a key beside `command` and `args`, get the command's input schema appended; for such a key
/// nothing reaches the app.
fn run_compact(
    run_tool: &str,
    arguments: &Value,
    specs: &[CommandSpec],
    backend: &dyn Backend,
) -> Value {
    let Some(name) = arguments["command"].as_str() else {
        return tool_error("`command` must be a command name, such as clipboard.list.".into());
    };
    let Some(spec) = specs
        .iter()
        .find(|spec| spec.name == name || tool_name(&spec.name) == name)
    else {
        return tool_error(unknown_command(name, specs));
    };
    let with_schema = |problem: &str| {
        format!(
            "{problem} Fix the arguments to match the input schema of `{}` and call it again: {}",
            spec.name,
            input_schema(spec)
        )
    };
    let unknown = unknown_keys(arguments, &RUN_KEYS);
    if !unknown.is_empty() {
        return tool_error(with_schema(&format!(
            "Unknown argument {unknown}: {run_tool} takes only `command` and `args`, and the \
             parameters of `{}` go inside `args`.",
            spec.name
        )));
    }
    let refused = match run_tool {
        RUN_READONLY => spec.effect != Effect::ReadOnly,
        RUN_CHANGE => spec.effect == Effect::Destructive,
        _ => false,
    };
    if refused {
        return tool_error(format!(
            "`{}` has effect {}; run it with {}.",
            spec.name,
            spec.effect.as_str(),
            run_tool_for(spec.effect)
        ));
    }
    let args = match &arguments["args"] {
        Value::Null => json!({}),
        args @ Value::Object(_) => args.clone(),
        _ => return tool_error(with_schema("`args` must be an object.")),
    };
    match run_command(spec, args, backend) {
        Ok(result) => tool_result(result, backend),
        Err(message) => match message.strip_suffix(CHECK_ARGS) {
            Some(problem) => tool_error(with_schema(problem.trim_end())),
            None => tool_error(message),
        },
    }
}

/// The narrowest compact run tool that takes a command of `effect`.
fn run_tool_for(effect: Effect) -> &'static str {
    match effect {
        Effect::ReadOnly => RUN_READONLY,
        Effect::Idempotent | Effect::Changes => RUN_CHANGE,
        Effect::Destructive => RUN_ACTION,
    }
}

/// The error for a command `name` that is not offered: the commands of its group, else the
/// groups.
fn unknown_command(name: &str, specs: &[CommandSpec]) -> String {
    let wanted = name.split(['.', '_']).next().unwrap_or(name);
    let same: Vec<&str> = specs
        .iter()
        .filter(|spec| group(&spec.name) == wanted)
        .map(|spec| spec.name.as_str())
        .collect();
    if same.is_empty() {
        return format!(
            "No command `{name}`. The groups are: {}. Call {LIST_COMMANDS} to see their commands.",
            groups(specs).join(", ")
        );
    }
    format!(
        "No command `{name}`. The commands of `{wanted}` are: {}.",
        same.join(", ")
    )
}

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// The result as pretty JSON text and `structuredContent` ([`tool_success`]). An image result
/// also gets the PNG itself, because a desktop agent cannot open the path; when that is not
/// possible a `note` says why. Only a file inside the clipboard images dir is read, whatever
/// else a result names. Nothing may live only in `content`: a result with the PNG has no
/// `structuredContent`, since some clients keep only that.
fn tool_result(mut result: Value, backend: &dyn Backend) -> Value {
    let image_path = (result["type"] == "image")
        .then(|| result["path"].as_str().map(str::to_string))
        .flatten();
    let mut image = None;
    if let Some(path) = image_path {
        let path = Path::new(&path);
        let stored = backend
            .images_dir()
            .is_some_and(|dir| toolcrab_clipboard::is_stored_image(&dir, path));
        match stored.then(|| backend.read_file(path)) {
            None => {
                result["note"] =
                    json!("image not embedded: `path` is not a file in the clipboard images folder")
            }
            Some(Ok(png)) if png.len() <= MAX_IMAGE_BYTES => {
                image = Some(base64::engine::general_purpose::STANDARD.encode(png));
            }
            Some(Ok(png)) => {
                result["note"] = json!(format!(
                    "image not embedded: {} bytes is over the {MAX_IMAGE_BYTES}-byte limit; read it from `path`",
                    png.len()
                ));
            }
            Some(Err(problem)) => {
                result["note"] = json!(format!("image not embedded: cannot read it: {problem}"))
            }
        }
    }
    let mut success = tool_success(result, true);
    if let (Some(data), Value::Object(fields)) = (image, &mut success) {
        fields.remove("structuredContent");
        if let Some(Value::Array(content)) = fields.get_mut("content") {
            content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
        }
    }
    success
}

/// A successful result: `structuredContent` is `payload` when an object, else
/// `{"result": payload}`, and the one text block is that same JSON, pretty or compact.
fn tool_success(payload: Value, pretty: bool) -> Value {
    let structured = if payload.is_object() {
        payload
    } else {
        json!({ "result": payload })
    };
    let text = if pretty {
        serde_json::to_string_pretty(&structured).expect("plain JSON")
    } else {
        structured.to_string()
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tools of every feature, whatever this OS offers, so the tests and the golden file
    /// read the same on every OS.
    fn tool_specs(settings: &Settings) -> Vec<CommandSpec> {
        tool_specs_on(settings, &Capabilities::ALL)
    }

    /// The modules of every feature, whatever this OS offers.
    fn modules(settings: &Settings) -> Vec<(&'static str, &'static str, bool)> {
        modules_offered(settings, &Capabilities::ALL)
    }

    #[test]
    fn no_tool_or_argument_word_needs_what_the_session_lacks() {
        use toolcrab_platform::{Capability, Support};
        let settings = Settings::default();
        let names = |capabilities: &Capabilities| -> Vec<String> {
            tool_specs_on(&settings, capabilities)
                .into_iter()
                .map(|spec| spec.name)
                .collect()
        };
        let all = names(&Capabilities::ALL);
        let mut sessions = vec![Capabilities::NONE, Capabilities::ALL];
        sessions.extend(
            Capability::ALL.map(|capability| Capabilities::ALL.with(capability, Support::Absent)),
        );
        for capabilities in &sessions {
            for spec in tool_specs_on(&settings, capabilities) {
                let feature = spec.name.split('.').next().unwrap();
                assert!(spec.offered_on(capabilities), "{}", spec.name);
                assert!(
                    capabilities.offers(crate::features::needs(feature)),
                    "{} of an absent feature",
                    spec.name
                );
                let words_of_features = crate::ui_commands::handles(&spec.name);
                for words in spec.params["properties"]
                    .as_object()
                    .filter(|_| words_of_features)
                    .into_iter()
                    .flat_map(|properties| properties.values())
                    .filter_map(|property| property["enum"].as_array())
                {
                    for word in words.iter().filter_map(Value::as_str) {
                        let feature = match word {
                            "island" => toolcrab_island::ID,
                            _ => crate::widgets::Widget::from_name(word)
                                .map_or(word, |widget| widget.feature()),
                        };
                        assert!(
                            capabilities.offers(crate::settings_window::section_needs(feature)),
                            "{}: `{word}`",
                            spec.name
                        );
                    }
                }
            }
            assert!(
                names(capabilities).iter().all(|name| all.contains(name)),
                "never more than with every capability"
            );
        }
        let without = |capability| names(&Capabilities::ALL.with(capability, Support::Absent));
        assert!(
            !without(Capability::MediaKeys)
                .iter()
                .any(|name| name.starts_with("media."))
        );
        let no_source = without(Capability::SourceApp);
        assert!(!no_source.contains(&"clipboard.app_rule".to_string()));
        assert!(!no_source.contains(&"clipboard.apps".to_string()));
        assert!(no_source.contains(&"clipboard.select_app".to_string()));
        assert!(no_source.contains(&"clipboard.list".to_string()));
        assert_eq!(no_source.len(), all.len() - 2);
        let no_selection = without(Capability::SelectionCopy);
        assert!(!no_selection.contains(&"clipboard.select_app".to_string()));
        assert_eq!(no_selection.len(), all.len() - 1);
        let equalizers = [
            toolcrab_audio::EQUALIZER,
            toolcrab_audio::MASTER_EQUALIZER,
            toolcrab_audio::PRESETS,
            toolcrab_audio::PRESET_SAVE,
            toolcrab_audio::PRESET_RENAME,
            toolcrab_audio::PRESET_DELETE,
        ];
        assert!(
            equalizers
                .iter()
                .all(|name| all.contains(&name.to_string()))
        );
        let no_equalizer = without(Capability::AppEqualizer);
        assert!(
            !equalizers
                .iter()
                .any(|name| no_equalizer.contains(&name.to_string()))
        );
        assert!(no_equalizer.contains(&toolcrab_audio::SET_OUTPUT.to_string()));
        assert_eq!(no_equalizer.len(), all.len() - equalizers.len());
        for (capability, name) in [
            (Capability::OutputChoice, toolcrab_audio::SET_OUTPUT),
            (Capability::AppOutput, toolcrab_audio::APP_OUTPUT),
        ] {
            assert!(all.contains(&name.to_string()), "{name}");
            let lacking = without(capability);
            assert!(!lacking.contains(&name.to_string()), "{name}");
            assert!(lacking.contains(&toolcrab_audio::SET.to_string()), "{name}");
        }
        let no_island = without(Capability::OverlayWindows);
        assert!(!no_island.iter().any(|name| name.starts_with("island.")));
        assert!(no_island.contains(&"widgets.add".to_string()));
        let no_tray = without(Capability::Tray);
        assert!(!no_tray.iter().any(|name| name.starts_with("popover.")));
        let no_homebrew = without(Capability::Homebrew);
        assert!(!no_homebrew.iter().any(|name| name.starts_with("homebrew.")));
        assert!(all.iter().any(|name| name.starts_with("homebrew.")));
        assert!(no_homebrew.contains(&"timer.list".to_string()));
        assert_eq!(
            modules_offered(&settings, &Capabilities::NONE)
                .iter()
                .map(|(_, name, _)| *name)
                .collect::<Vec<_>>(),
            modules(&settings)
                .iter()
                .map(|(_, name, _)| *name)
                .filter(|name| ["Text", "Dictation", "Timer"].contains(name))
                .collect::<Vec<_>>()
        );
        let linux_like = Capabilities::NONE
            .with(Capability::Tray, Support::Available)
            .with(Capability::Homebrew, Support::Available);
        let tray_only = names(&linux_like);
        assert_eq!(
            tray_only.len(),
            74,
            "a session with only the tray (Linux today): {tray_only:?}"
        );
        assert!(
            tray_only.iter().all(|name| {
                [
                    "homebrew.",
                    "text.",
                    "dictation.",
                    "timer.",
                    "settings.",
                    "toolcrab.",
                    "popover.",
                    "window.",
                    "attention.",
                    "widgets.",
                    "agents.",
                    "events.",
                    "update.",
                    "report.",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            }),
            "{tray_only:?}"
        );
    }

    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::PathBuf;

    /// Answers commands from a table and records every command it ran.
    #[derive(Default)]
    struct FakeBackend {
        results: HashMap<String, Result<Value, String>>,
        files: HashMap<PathBuf, Vec<u8>>,
        ran: RefCell<Vec<Command>>,
        /// The clipboard images dir; `None`: the app data dir is unknown.
        images: Option<PathBuf>,
    }

    impl FakeBackend {
        fn answering(name: &str, result: Result<Value, String>) -> Self {
            let mut backend = Self::default();
            backend.results.insert(name.into(), result);
            backend
        }
    }

    impl Backend for FakeBackend {
        fn run(&self, command: Command) -> Result<Value, String> {
            self.ran.borrow_mut().push(command.clone());
            self.results
                .get(&command.name)
                .cloned()
                .unwrap_or_else(|| Err("toolcrab is not running".into()))
        }

        fn wait(&self, _: std::time::Duration) {}

        fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.files
                .get(path)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No such file"))
        }

        fn images_dir(&self) -> Option<PathBuf> {
            self.images.clone()
        }
    }

    /// The real feature specs, as `toolcrab mcp` sees them.
    fn specs() -> Vec<CommandSpec> {
        tool_specs(&stop_switch(false))
    }

    fn session(specs: &[CommandSpec]) -> Session<'_> {
        Session::new(specs, Mode::Full, "Test instructions.".into())
    }

    fn ask(message: Value, backend: &FakeBackend) -> Option<Value> {
        let specs = specs();
        respond(&message.to_string(), &mut session(&specs), backend)
    }

    fn request(id: Value, method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn call_tool(name: &str, arguments: Value, backend: &FakeBackend) -> Value {
        let response = ask(
            request(
                json!(1),
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            ),
            backend,
        );
        response.unwrap()["result"].clone()
    }

    fn error_of(response: Option<Value>) -> (Value, i64) {
        let response = response.expect("a response");
        (
            response["id"].clone(),
            response["error"]["code"].as_i64().expect("an error"),
        )
    }

    #[test]
    fn initialize_echoes_a_supported_version() {
        for version in SUPPORTED_VERSIONS {
            let response = ask(
                request(
                    json!(1),
                    "initialize",
                    json!({ "protocolVersion": version }),
                ),
                &FakeBackend::default(),
            );
            assert_eq!(response.unwrap()["result"]["protocolVersion"], version);
        }
    }

    #[test]
    fn initialize_with_unknown_or_missing_version_offers_the_newest() {
        for params in [
            json!({ "protocolVersion": "1999-01-01" }),
            json!({ "protocolVersion": 5 }),
            json!({}),
        ] {
            let response = ask(
                request(json!(1), "initialize", params.clone()),
                &FakeBackend::default(),
            );
            assert_eq!(
                response.unwrap()["result"]["protocolVersion"],
                SUPPORTED_VERSIONS[0],
                "{params}"
            );
        }
    }

    #[test]
    fn initialize_reports_tools_and_prompts_capabilities_and_server_info() {
        let response = ask(
            request(
                json!(7),
                "initialize",
                json!({ "protocolVersion": "2025-06-18" }),
            ),
            &FakeBackend::default(),
        );
        assert_eq!(
            response.unwrap(),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "tools": {}, "prompts": {} },
                    "serverInfo": { "name": "toolcrab", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Test instructions.",
                },
            })
        );
    }

    fn prompt_text(mode: Mode, name: &str) -> Value {
        let specs = specs();
        let mut session = Session::new(&specs, mode, String::new());
        let message = request(json!(1), "prompts/get", json!({ "name": name }));
        let response = respond(&message.to_string(), &mut session, &FakeBackend::default());
        response.unwrap()["result"].clone()
    }

    #[test]
    fn prompts_list_offers_tour_and_shortcuts() {
        let response = ask(
            request(json!(1), "prompts/list", json!({ "cursor": "x" })),
            &FakeBackend::default(),
        );
        let result = response.unwrap()["result"].clone();
        let prompts = result["prompts"].as_array().unwrap();
        let names: Vec<_> = prompts.iter().map(|prompt| &prompt["name"]).collect();
        assert_eq!(names, ["tour", "shortcuts"]);
        for prompt in prompts {
            for key in ["title", "description"] {
                assert!(!prompt[key].as_str().unwrap().is_empty(), "{prompt}");
            }
        }
    }

    #[test]
    fn prompts_get_returns_one_user_text_message() {
        for (name, tools) in [
            ("tour", ["toolcrab_capabilities", "list_commands"]),
            (
                "shortcuts",
                ["settings_list", "run_readonly with settings.list"],
            ),
        ] {
            for (mode, tool) in [(Mode::Full, tools[0]), (Mode::Compact, tools[1])] {
                let result = prompt_text(mode, name);
                let messages = result["messages"].as_array().unwrap();
                assert_eq!(messages.len(), 1);
                assert_eq!(messages[0]["role"], "user");
                assert_eq!(messages[0]["content"]["type"], "text");
                let text = messages[0]["content"]["text"].as_str().unwrap();
                assert!(text.contains(tool), "{name} {mode:?}: {text}");
                assert!(!text.contains('{'), "{text}");
                assert!(!result["description"].as_str().unwrap().is_empty());
            }
        }
    }

    #[test]
    fn an_unknown_or_missing_prompt_is_invalid_params() {
        let ask_for = |params: Value| {
            ask(
                request(json!(3), "prompts/get", params),
                &FakeBackend::default(),
            )
        };
        let unknown = ask_for(json!({ "name": "nope" }));
        assert_eq!(
            unknown.clone().unwrap()["error"]["message"],
            "unknown prompt `nope`"
        );
        assert_eq!(error_of(unknown), (json!(3), INVALID_PARAMS));
        assert_eq!(error_of(ask_for(json!({}))), (json!(3), INVALID_PARAMS));
    }

    #[test]
    fn ping_returns_an_empty_result() {
        let response = ask(
            json!({ "jsonrpc": "2.0", "id": "p", "method": "ping" }),
            &FakeBackend::default(),
        );
        assert_eq!(
            response.unwrap(),
            json!({ "jsonrpc": "2.0", "id": "p", "result": {} })
        );
    }

    #[test]
    fn notifications_never_get_a_reply() {
        let backend = FakeBackend::default();
        for message in [
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }),
            json!({ "jsonrpc": "2.0", "method": "no/such/method" }),
            json!({ "jsonrpc": "2.0", "method": "tools/call", "params": { "name": "clipboard_list" } }),
            json!({ "jsonrpc": "1.0", "method": "x" }),
            json!({ "jsonrpc": "2.0" }),
        ] {
            assert_eq!(ask(message.clone(), &backend), None, "{message}");
        }
        assert!(
            backend.ran.borrow().is_empty(),
            "a notification ran a command"
        );
    }

    #[test]
    fn client_responses_get_no_reply() {
        let backend = FakeBackend::default();
        assert_eq!(
            ask(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }), &backend),
            None
        );
        assert_eq!(
            ask(
                json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": 1, "message": "x" } }),
                &backend
            ),
            None
        );
    }

    /// Settings with `[processes] agent_stop` on or off.
    fn stop_switch(on: bool) -> Settings {
        let mut settings = Settings::default();
        settings.set_key("processes", "agent_stop", on);
        settings
    }

    #[test]
    fn the_stop_tool_is_offered_only_with_the_agent_switch_on() {
        let names = |agent_stop: bool| -> Vec<String> {
            tool_specs(&stop_switch(agent_stop))
                .iter()
                .map(|spec| tool_name(&spec.name))
                .collect()
        };
        let off = names(false);
        let on = names(true);
        assert_eq!((off.len(), on.len()), (131, 132));
        assert!(off.contains(&"processes_list".into()) && off.contains(&"processes_ports".into()));
        assert!(!off.contains(&"processes_stop".into()));
        assert!(on.contains(&"processes_stop".into()));
        let mut broken = stop_switch(true);
        broken.set_key("processes", "view", 3);
        assert!(
            !tool_specs(&broken)
                .iter()
                .any(|spec| spec.name == toolcrab_processes::STOP),
            "a broken section reads as off"
        );
        assert_eq!(
            tool_specs(&Settings::default()).len(),
            off.len(),
            "absent is off"
        );
        let stop = tool_specs(&stop_switch(true))
            .into_iter()
            .find(|spec| spec.name == toolcrab_processes::STOP)
            .unwrap();
        assert!(
            stop.description
                .contains("Unsaved work in that process is lost")
        );
        let backend = FakeBackend::answering(toolcrab_processes::STOP, Ok(json!({})));
        let refused = ask(
            request(
                json!(1),
                "tools/call",
                json!({ "name": "processes_stop", "arguments": { "port": 3000 } }),
            ),
            &backend,
        )
        .unwrap();
        assert!(
            refused.get("error").is_some() || refused["result"]["isError"] == true,
            "{refused}"
        );
        assert!(backend.ran.borrow().is_empty(), "nothing reached the app");
    }

    #[test]
    fn requests_to_the_app_say_they_come_from_an_agent() {
        let command = || Command::new("settings.set", json!({ "key": "theme" }));
        let request = agent_request(command(), None);
        assert_eq!(request.caller, toolcrab_core::Caller::Mcp);
        assert_eq!(request.agent, None);
        assert_eq!(request.command, "settings.set");
        assert_eq!(request.args, json!({ "key": "theme" }));
        let label = AgentLabel::new("codex");
        let named = agent_request(command(), label.as_ref());
        assert_eq!(named.agent.as_deref(), Some("codex"));
    }

    #[test]
    fn the_settings_set_value_takes_any_json_shape_described_in_text() {
        let response = ask(
            request(json!(1), "tools/list", json!({})),
            &FakeBackend::default(),
        )
        .unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        let set = tools
            .iter()
            .find(|tool| tool["name"] == "settings_set")
            .unwrap();
        assert_eq!(set["inputSchema"]["required"], json!(["key", "value"]));
        let value = &set["inputSchema"]["properties"]["value"];
        assert!(value.get("type").is_none(), "{value}");
        let described = value["description"].as_str().unwrap();
        for shape in [
            "true or false",
            "whole number",
            "list",
            "\"800\"",
            "Not null",
        ] {
            assert!(described.contains(shape), "{shape}: {described}");
        }
    }

    #[test]
    fn requests_before_initialize_are_served() {
        let response = ask(
            request(json!(1), "tools/list", json!({})),
            &FakeBackend::default(),
        );
        assert_eq!(
            response.unwrap()["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            131
        );
    }

    #[test]
    fn a_pending_tool_answer_is_followed_until_the_final_one() {
        let mut backend = FakeBackend::answering(
            "color.pick",
            Ok(
                json!({ "pick": 1, "poll": { "command": "color.pick_status", "args": { "pick": 1 } } }),
            ),
        );
        backend
            .results
            .insert("color.pick_status".into(), Ok(json!({ "cancelled": true })));
        let result = call_tool("color_pick", json!({}), &backend);
        assert_eq!(result["isError"], json!(false));
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("cancelled")
        );
        let ran: Vec<String> = backend
            .ran
            .borrow()
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(ran, ["color.pick", "color.pick_status"]);
    }

    #[test]
    fn ids_are_echoed_exactly() {
        let long = "x".repeat(10_000);
        for id in [
            json!(0),
            json!(-1),
            json!(i64::MAX),
            json!(1.5),
            json!(""),
            json!("abc"),
            json!("ид 👋"),
            json!(long),
        ] {
            let response = ask(
                request(id.clone(), "ping", json!({})),
                &FakeBackend::default(),
            );
            assert_eq!(response.unwrap()["id"], id, "{id}");
        }
    }

    #[test]
    fn invalid_ids_are_invalid_requests_with_null_id() {
        for id in [json!(null), json!(true), json!([1]), json!({ "a": 1 })] {
            assert_eq!(
                error_of(ask(
                    request(id.clone(), "ping", json!({})),
                    &FakeBackend::default()
                )),
                (Value::Null, INVALID_REQUEST),
                "{id}"
            );
        }
    }

    #[test]
    fn malformed_json_is_a_parse_error() {
        for line in ["{", "not json", "{\"jsonrpc\":\"2.0\",", "'single'"] {
            assert_eq!(
                error_of(respond(
                    line,
                    &mut session(&specs()),
                    &FakeBackend::default()
                )),
                (Value::Null, PARSE_ERROR),
                "{line}"
            );
        }
    }

    #[test]
    fn batches_and_non_objects_are_invalid_requests() {
        for line in [
            "[]",
            "[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]",
            "1",
            "\"x\"",
            "null",
        ] {
            assert_eq!(
                error_of(respond(
                    line,
                    &mut session(&specs()),
                    &FakeBackend::default()
                )),
                (Value::Null, INVALID_REQUEST),
                "{line}"
            );
        }
    }

    #[test]
    fn missing_method_or_wrong_jsonrpc_keeps_the_id() {
        let backend = FakeBackend::default();
        assert_eq!(
            error_of(ask(json!({ "jsonrpc": "2.0", "id": 3 }), &backend)),
            (json!(3), INVALID_REQUEST)
        );
        assert_eq!(
            error_of(ask(
                json!({ "jsonrpc": "2.0", "id": 3, "method": 5 }),
                &backend
            )),
            (json!(3), INVALID_REQUEST)
        );
        assert_eq!(
            error_of(ask(json!({ "id": 3, "method": "ping" }), &backend)),
            (json!(3), INVALID_REQUEST)
        );
        assert_eq!(
            error_of(ask(
                json!({ "jsonrpc": "1.0", "id": 3, "method": "ping" }),
                &backend
            )),
            (json!(3), INVALID_REQUEST)
        );
    }

    #[test]
    fn unknown_method_is_method_not_found() {
        let response = ask(
            request(json!("m"), "resources/list", json!({})),
            &FakeBackend::default(),
        );
        assert_eq!(
            response.clone().unwrap()["error"]["message"],
            "unknown method `resources/list`"
        );
        assert_eq!(error_of(response), (json!("m"), METHOD_NOT_FOUND));
    }

    #[test]
    fn non_object_params_are_invalid_params() {
        for params in [json!([1]), json!("x"), json!(1)] {
            assert_eq!(
                error_of(ask(
                    request(json!(1), "tools/list", params.clone()),
                    &FakeBackend::default()
                )),
                (json!(1), INVALID_PARAMS),
                "{params}"
            );
        }
        let ok = ask(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping", "params": null }),
            &FakeBackend::default(),
        );
        assert!(ok.unwrap()["result"].is_object());
    }

    #[test]
    fn tools_list_has_one_tool_per_feature_command_without_x_positional() {
        let response = ask(
            request(json!(1), "tools/list", json!({})),
            &FakeBackend::default(),
        )
        .unwrap();
        let tools = response["result"]["tools"].as_array().unwrap().clone();
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "clipboard_list",
                "clipboard_get",
                "clipboard_copy",
                "clipboard_pin",
                "clipboard_unpin",
                "clipboard_delete",
                "clipboard_clear",
                "clipboard_apps",
                "clipboard_app_rule",
                "clipboard_select_app",
                "launcher_list",
                "audio_list",
                "audio_set",
                "audio_balance",
                "audio_equalizer",
                "audio_master_equalizer",
                "audio_presets",
                "audio_preset_save",
                "audio_preset_rename",
                "audio_preset_delete",
                "audio_mute",
                "audio_mute_all",
                "audio_mic_mute",
                "audio_device_balance",
                "audio_status",
                "audio_outputs",
                "audio_set_output",
                "audio_app_output",
                "audio_reset",
                "awake_set",
                "awake_status",
                "color_pick",
                "color_pick_status",
                "color_current",
                "color_history",
                "color_convert",
                "color_contrast",
                "color_clear",
                "color_set",
                "color_remove",
                "color_copy",
                "monitor_status",
                "processes_list",
                "processes_ports",
                "homebrew_outdated",
                "homebrew_refresh",
                "text_status",
                "text_model_download",
                "text_model_cancel",
                "text_model_delete",
                "dictation_stop",
                "dictation_discard",
                "dictation_pause",
                "dictation_status",
                "dictation_list",
                "dictation_get",
                "dictation_copy",
                "dictation_paste",
                "dictation_retry",
                "dictation_delete",
                "dictation_edit",
                "dictation_play",
                "dictation_play_stop",
                "dictation_model_download",
                "dictation_model_cancel",
                "dictation_model_delete",
                "dictation_text_model_download",
                "dictation_text_model_cancel",
                "dictation_text_model_delete",
                "dictation_tags",
                "dictation_tag_add",
                "dictation_tag_remove",
                "dictation_tag_rename",
                "dictation_tag_delete",
                "dictation_replacements",
                "dictation_replacement_add",
                "dictation_replacement_remove",
                "dictation_replacement_builtin",
                "dictation_voice_phrases",
                "dictation_voice_phrase_add",
                "dictation_voice_phrase_remove",
                "dictation_voice_commands",
                "dictation_voice_command_add",
                "dictation_voice_command_update",
                "dictation_voice_command_remove",
                "dictation_delete_prompts",
                "dictation_dismiss_language_hint",
                "dictation_actions",
                "read_aloud_status",
                "read_aloud_model_download",
                "read_aloud_model_cancel",
                "read_aloud_model_delete",
                "read_aloud_stop",
                "timer_start",
                "timer_list",
                "timer_pause",
                "timer_resume",
                "timer_add",
                "timer_restart",
                "timer_cancel",
                "timer_dismiss",
                "timer_pin",
                "timer_unpin",
                "media_play_pause",
                "media_next",
                "media_previous",
                "settings_list",
                "settings_get",
                "settings_set",
                "settings_reset",
                "toolcrab_capabilities",
                "island_open",
                "island_close",
                "island_status",
                "popover_open",
                "popover_close",
                "launcher_window_open",
                "launcher_window_close",
                "window_open",
                "window_close",
                "attention_list",
                "widgets_list",
                "widgets_add",
                "widgets_remove",
                "widgets_move",
                "widgets_wide",
                "agents_log",
                "events_list",
                "update_status",
                "update_check",
                "report_open",
            ]
        );
        assert!(
            tools
                .iter()
                .all(|tool| tool["inputSchema"].get("x-positional").is_none()
                    && tool["inputSchema"].get("x-open-world").is_none()
                    && tool["inputSchema"].get("x-private-flag").is_none())
        );
        let get = &tools[1];
        assert_eq!(get["description"], specs()[1].description);
        assert_eq!(get["inputSchema"]["required"], json!(["entry"]));
        assert_eq!(
            get["inputSchema"]["properties"],
            specs()[1].params["properties"]
        );
        assert!(get["inputSchema"].get("x-positional").is_none());
        assert_eq!(get["inputSchema"]["type"], "object");
        let copy = tools
            .iter()
            .find(|tool| tool["name"] == "clipboard_copy")
            .unwrap();
        assert_eq!(
            copy["inputSchema"]["properties"]["plain"]["type"],
            "boolean"
        );
        assert_eq!(
            copy["inputSchema"]["required"],
            json!(["entry"]),
            "plain is optional"
        );
    }

    #[test]
    fn tool_call_runs_the_command_with_the_arguments() {
        let backend = FakeBackend::answering(
            "clipboard.list",
            Ok(json!([{ "index": 1, "preview": "日本 👋" }])),
        );
        let result = call_tool(
            "clipboard_list",
            json!({ "type": "text", "limit": 3 }),
            &backend,
        );
        assert_eq!(
            *backend.ran.borrow(),
            [Command::new(
                "clipboard.list",
                json!({ "type": "text", "limit": 3 })
            )]
        );
        assert_eq!(result["isError"], false);
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(
            structured_text(&result),
            json!({ "result": [{ "index": 1, "preview": "日本 👋" }] })
        );
    }

    #[test]
    fn text_result_stays_json() {
        let backend =
            FakeBackend::answering("clipboard.get", Ok(json!({ "type": "text", "text": "hi" })));
        let result = call_tool("clipboard_get", json!({ "entry": "1" }), &backend);
        assert_eq!(
            result["content"][0]["text"],
            serde_json::to_string_pretty(&json!({ "type": "text", "text": "hi" })).unwrap()
        );
        assert_eq!(
            structured_text(&result),
            json!({ "type": "text", "text": "hi" })
        );
    }

    #[test]
    fn missing_arguments_become_an_empty_object() {
        let backend = FakeBackend::answering("clipboard.list", Ok(json!([])));
        for params in [
            json!({ "name": "clipboard_list" }),
            json!({ "name": "clipboard_list", "arguments": null }),
        ] {
            ask(request(json!(1), "tools/call", params), &backend);
        }
        assert_eq!(
            *backend.ran.borrow(),
            [
                Command::new("clipboard.list", json!({})),
                Command::new("clipboard.list", json!({}))
            ]
        );
    }

    #[test]
    fn bad_call_params_are_invalid_params() {
        let backend = FakeBackend::default();
        for params in [
            json!({}),
            json!({ "name": 5 }),
            json!({ "name": "clipboard_list", "arguments": [1] }),
            json!({ "name": "clipboard_list", "arguments": "x" }),
        ] {
            assert_eq!(
                error_of(ask(
                    request(json!(1), "tools/call", params.clone()),
                    &backend
                )),
                (json!(1), INVALID_PARAMS),
                "{params}"
            );
        }
        assert!(backend.ran.borrow().is_empty());
    }

    #[test]
    fn unknown_tool_is_invalid_params() {
        let backend = FakeBackend::default();
        for name in [
            "clipboard_nope",
            "clipboard.list",
            "commands",
            "",
            "Clipboard_list",
        ] {
            let response = ask(
                request(
                    json!(4),
                    "tools/call",
                    json!({ "name": name, "arguments": {} }),
                ),
                &backend,
            )
            .unwrap();
            assert_eq!(
                response,
                json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "error": { "code": INVALID_PARAMS, "message": format!("Unknown tool: {name}") },
                }),
                "{name:?}"
            );
        }
        assert!(backend.ran.borrow().is_empty());
    }

    #[test]
    fn command_errors_are_tool_errors_with_the_apps_message() {
        for message in [
            "missing required parameter `entry`",
            "`limit` must be at most 1000",
            "feature `clipboard` is disabled or not running",
            "toolcrab is not running (start it by running `toolcrab` without arguments)",
        ] {
            let backend = FakeBackend::answering("clipboard.list", Err(message.into()));
            let result = call_tool("clipboard_list", json!({}), &backend);
            assert_eq!(result["isError"], true, "{message}");
            assert_eq!(result["content"][0]["text"], message);
            assert!(result.get("structuredContent").is_none(), "{message}");
        }
    }

    /// The parsed text of `result`, after checking that `structuredContent` is the same JSON.
    fn structured_text(result: &Value) -> Value {
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(result["structuredContent"], text, "{result}");
        text
    }

    #[test]
    fn every_success_text_is_the_json_of_its_structured_content() {
        let specs = specs();
        let same = |result: &Value, case: &str| {
            let text: Value = serde_json::from_str(text_of(result)).unwrap();
            assert_eq!(text, result["structuredContent"], "{case}");
            assert!(text.is_object(), "{case}");
        };
        for payload in [
            json!({ "n": 1 }),
            json!([1, "a"]),
            json!(3),
            json!("ok"),
            json!(true),
            Value::Null,
        ] {
            let backend = FakeBackend::answering("clipboard.list", Ok(payload.clone()));
            let full = call_tool("clipboard_list", json!({}), &backend);
            same(&full, &format!("full {payload}"));
            let wrapped = if payload.is_object() {
                payload.clone()
            } else {
                json!({ "result": payload })
            };
            assert_eq!(full["structuredContent"], wrapped, "{payload}");
            for tool in [RUN_READONLY, RUN_ACTION] {
                let run = compact(tool, json!({ "command": "clipboard.list" }), &backend);
                same(&run, &format!("{tool} {payload}"));
            }
            let call = modern(json!(1), "tools/call", json!({ "name": "clipboard_list" }));
            let stateless = respond(&call.to_string(), &mut session(&specs), &backend).unwrap();
            same(&stateless["result"], &format!("stateless {payload}"));
        }
        let listed = compact(LIST_COMMANDS, json!({}), &FakeBackend::default());
        same(&listed, LIST_COMMANDS);
    }

    #[test]
    fn structured_content_needs_protocol_2025_06_18() {
        let specs = specs();
        let backend = FakeBackend::answering("clipboard.list", Ok(json!({ "n": 1 })));
        for version in SUPPORTED_VERSIONS {
            let mut session = session(&specs);
            let init = request(
                json!(0),
                "initialize",
                json!({ "protocolVersion": version }),
            );
            respond(&init.to_string(), &mut session, &backend);
            let call = request(json!(1), "tools/call", json!({ "name": "clipboard_list" }));
            let result =
                respond(&call.to_string(), &mut session, &backend).unwrap()["result"].clone();
            let structured = result.get("structuredContent");
            assert_eq!(
                structured.is_some(),
                version >= STRUCTURED_SINCE,
                "{version}"
            );
            assert_eq!(
                result["content"][0]["text"], "{\n  \"n\": 1\n}",
                "{version}"
            );
        }
    }

    /// A temp clipboard images dir holding `a.png`, and a secret PNG outside it.
    struct Images {
        _dir: toolcrab_core::testing::TempDir,
        images: PathBuf,
        outside: PathBuf,
    }

    fn images(name: &str) -> Images {
        let dir = toolcrab_core::testing::TempDir::new(name);
        let images = dir.join("clipboard").join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("a.png"), b"png").unwrap();
        let outside = dir.join("secret.png");
        std::fs::write(&outside, b"secret").unwrap();
        Images {
            _dir: dir,
            images,
            outside,
        }
    }

    /// `clipboard.get` answering an image at `path`, whose bytes the backend reads as `png`.
    fn image_at(images: &Images, path: &Path, png: Vec<u8>) -> FakeBackend {
        let mut backend = FakeBackend::answering(
            "clipboard.get",
            Ok(json!({ "type": "image", "path": path, "width": 1, "height": 1 })),
        );
        backend.files.insert(path.into(), png);
        backend.images = Some(images.images.clone());
        backend
    }

    fn image_backend(images: &Images, size: usize) -> FakeBackend {
        image_at(images, &images.images.join("a.png"), vec![7; size])
    }

    #[test]
    fn only_a_file_inside_the_clipboard_images_dir_is_embedded() {
        let images = images("mcp-image-escape");
        let dir = &images.images;
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("b.png"), b"png").unwrap();
        #[cfg(unix)]
        toolcrab_core::testing::symlink(&images.outside, dir.join("evil.png"));
        for path in [
            dir.join("..").join("..").join("secret.png"),
            images.outside.clone(),
            dir.join("evil.png"),
            dir.join("sub").join("b.png"),
            dir.join("gone.png"),
            PathBuf::new(),
        ] {
            let backend = image_at(&images, &path, b"secret".to_vec());
            let result = call_tool("clipboard_get", json!({ "entry": "1" }), &backend);
            let content = result["content"].as_array().unwrap();
            assert_eq!(content.len(), 1, "{}", path.display());
            let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(text["path"], json!(path), "the text still names it");
            assert_eq!(
                text["note"],
                "image not embedded: `path` is not a file in the clipboard images folder"
            );
            assert_eq!(result["isError"], false);
        }
    }

    #[test]
    fn no_image_is_embedded_when_the_images_dir_is_unknown() {
        let images = images("mcp-image-no-dir");
        let mut backend = image_backend(&images, 10);
        backend.images = None;
        let result = call_tool("clipboard_get", json!({ "entry": "1" }), &backend);
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn image_result_embeds_the_png() {
        let images = images("mcp-image-embed");
        let result = call_tool(
            "clipboard_get",
            json!({ "entry": "1" }),
            &image_backend(&images, 10),
        );
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        let data = base64::engine::general_purpose::STANDARD
            .decode(content[1]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(data, vec![7; 10]);
        let text: Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(text["path"], json!(images.images.join("a.png")));
        assert!(text.get("note").is_none());
        assert!(
            result.get("structuredContent").is_none(),
            "the image must not be lost to a client that keeps only structuredContent"
        );
    }

    #[test]
    fn image_at_the_limit_is_embedded_one_byte_over_is_not() {
        let images = images("mcp-image-limit");
        let at = call_tool(
            "clipboard_get",
            json!({ "entry": "1" }),
            &image_backend(&images, MAX_IMAGE_BYTES),
        );
        assert_eq!(at["content"].as_array().unwrap().len(), 2);
        assert!(at.get("structuredContent").is_none());

        let over = call_tool(
            "clipboard_get",
            json!({ "entry": "1" }),
            &image_backend(&images, MAX_IMAGE_BYTES + 1),
        );
        let content = over["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        let text = structured_text(&over);
        assert_eq!(text["path"], json!(images.images.join("a.png")));
        assert_eq!(
            text["note"],
            format!(
                "image not embedded: {} bytes is over the {MAX_IMAGE_BYTES}-byte limit; read it from `path`",
                MAX_IMAGE_BYTES + 1
            )
        );
        assert_eq!(over["isError"], false);
    }

    #[test]
    fn unreadable_image_file_keeps_the_path_with_a_note() {
        let images = images("mcp-image-unreadable");
        let mut backend = image_backend(&images, 10);
        backend.files.clear();
        let result = call_tool("clipboard_get", json!({ "entry": "1" }), &backend);
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["path"], json!(images.images.join("a.png")));
        assert_eq!(
            text["note"],
            "image not embedded: cannot read it: No such file"
        );
    }

    #[test]
    fn only_image_results_read_files() {
        let mut backend = FakeBackend::answering(
            "clipboard.get",
            Ok(json!({ "type": "files", "path": "/x" })),
        );
        backend.files.insert("/x".into(), vec![1]);
        let result = call_tool("clipboard_get", json!({ "entry": "1" }), &backend);
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
    }

    /// Feeds `input` to `serve` and returns the output lines parsed as JSON.
    fn serve_text(input: &[u8], backend: &FakeBackend) -> Vec<Value> {
        let mut output = Vec::new();
        serve(input, &mut output, &mut session(&specs()), backend).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).expect("every output line is JSON"))
            .collect()
    }

    #[test]
    fn serve_answers_each_request_line_in_order_and_skips_blank_lines() {
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n\
            \n   \n\r\n\
            {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
            {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}";
        let ids: Vec<Value> = serve_text(input, &FakeBackend::default())
            .iter()
            .map(|r| r["id"].clone())
            .collect();
        assert_eq!(ids, [json!(1), json!(2)]);
    }

    #[test]
    fn serve_ends_quietly_on_empty_input() {
        assert_eq!(
            serve_text(b"", &FakeBackend::default()),
            Vec::<Value>::new()
        );
    }

    #[test]
    fn serve_answers_a_too_long_line_and_carries_on() {
        let mut input = vec![b'x'; MAX_LINE_BYTES + 1];
        input.extend(b"\n{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n");
        let responses = serve_text(&input, &FakeBackend::default());
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["error"]["code"], INVALID_REQUEST);
        assert_eq!(responses[0]["id"], Value::Null);
        assert_eq!(responses[1]["id"], 9);
    }

    #[test]
    fn serve_accepts_a_line_at_the_limit() {
        let prefix = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"pad":""#;
        let suffix = r#""}}"#;
        let line = format!(
            "{prefix}{}{suffix}",
            "a".repeat(MAX_LINE_BYTES - prefix.len() - suffix.len())
        );
        assert_eq!(line.len(), MAX_LINE_BYTES);
        let responses = serve_text(format!("{line}\n").as_bytes(), &FakeBackend::default());
        assert_eq!(responses[0]["result"], json!({}));
    }

    #[test]
    fn serve_reports_non_utf8_as_parse_error() {
        let responses = serve_text(b"\xff\xfe\n", &FakeBackend::default());
        assert_eq!(responses[0]["error"]["code"], PARSE_ERROR);
    }

    #[test]
    fn unicode_arguments_reach_the_command_unchanged() {
        let backend = FakeBackend::answering(
            "clipboard.get",
            Ok(json!({ "type": "text", "text": "ответ 🦀" })),
        );
        let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"clipboard_get\",\"arguments\":{\"entry\":\"ид-🦀\"}}}\n";
        let responses = serve_text(input.as_bytes(), &backend);
        assert_eq!(backend.ran.borrow()[0].args, json!({ "entry": "ид-🦀" }));
        let text: Value = serde_json::from_str(
            responses[0]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(text["text"], "ответ 🦀");
    }

    /// Every tool in the newest protocol version.
    fn listed(version: &str) -> Vec<Value> {
        let specs = tool_specs(&stop_switch(true));
        let mut session = session(&specs);
        let backend = FakeBackend::default();
        let init = request(
            json!(1),
            "initialize",
            json!({ "protocolVersion": version }),
        );
        respond(&init.to_string(), &mut session, &backend).unwrap();
        let list = request(json!(2), "tools/list", json!({}));
        let response = respond(&list.to_string(), &mut session, &backend).unwrap();
        response["result"]["tools"].as_array().unwrap().clone()
    }

    /// The reviewed effect of every command an agent may get, by tool name.
    const EFFECTS: [(&str, Effect); 132] = {
        use Effect::{Changes, Destructive, Idempotent, ReadOnly};
        [
            ("clipboard_list", ReadOnly),
            ("clipboard_get", ReadOnly),
            ("clipboard_copy", Idempotent),
            ("clipboard_pin", Changes),
            ("clipboard_unpin", Changes),
            ("clipboard_delete", Destructive),
            ("clipboard_clear", Destructive),
            ("clipboard_apps", ReadOnly),
            ("clipboard_app_rule", Idempotent),
            ("clipboard_select_app", Idempotent),
            ("launcher_list", ReadOnly),
            ("audio_list", ReadOnly),
            ("audio_set", Idempotent),
            ("audio_balance", Idempotent),
            ("audio_equalizer", Idempotent),
            ("audio_master_equalizer", Idempotent),
            ("audio_presets", ReadOnly),
            ("audio_preset_save", Idempotent),
            ("audio_preset_rename", Idempotent),
            ("audio_preset_delete", Destructive),
            ("audio_mute", Idempotent),
            ("audio_mute_all", Changes),
            ("audio_mic_mute", Changes),
            ("audio_device_balance", Idempotent),
            ("audio_status", ReadOnly),
            ("audio_outputs", ReadOnly),
            ("audio_set_output", Idempotent),
            ("audio_app_output", Idempotent),
            ("audio_reset", Destructive),
            ("awake_set", Changes),
            ("awake_status", ReadOnly),
            ("color_pick", Changes),
            ("color_pick_status", ReadOnly),
            ("color_current", ReadOnly),
            ("color_history", ReadOnly),
            ("color_convert", ReadOnly),
            ("color_contrast", ReadOnly),
            ("color_clear", Destructive),
            ("color_set", Idempotent),
            ("color_remove", Destructive),
            ("color_copy", Idempotent),
            ("monitor_status", ReadOnly),
            ("processes_list", ReadOnly),
            ("processes_ports", ReadOnly),
            ("processes_stop", Destructive),
            ("homebrew_outdated", ReadOnly),
            ("homebrew_refresh", ReadOnly),
            ("text_status", ReadOnly),
            ("text_model_download", Changes),
            ("text_model_cancel", Changes),
            ("text_model_delete", Destructive),
            ("dictation_stop", Changes),
            ("dictation_discard", Destructive),
            ("dictation_pause", Idempotent),
            ("dictation_status", ReadOnly),
            ("dictation_list", ReadOnly),
            ("dictation_get", ReadOnly),
            ("dictation_copy", Changes),
            ("dictation_paste", Changes),
            ("dictation_retry", Changes),
            ("dictation_delete", Destructive),
            ("dictation_edit", Idempotent),
            ("dictation_play", Changes),
            ("dictation_play_stop", Idempotent),
            ("dictation_model_download", Changes),
            ("dictation_model_cancel", Changes),
            ("dictation_model_delete", Destructive),
            ("dictation_text_model_download", Changes),
            ("dictation_text_model_cancel", Changes),
            ("dictation_text_model_delete", Destructive),
            ("dictation_tags", ReadOnly),
            ("dictation_tag_add", Idempotent),
            ("dictation_tag_remove", Idempotent),
            ("dictation_tag_rename", Idempotent),
            ("dictation_tag_delete", Destructive),
            ("dictation_replacements", ReadOnly),
            ("dictation_replacement_add", Idempotent),
            ("dictation_replacement_remove", Destructive),
            ("dictation_replacement_builtin", Idempotent),
            ("dictation_voice_phrases", ReadOnly),
            ("dictation_voice_phrase_add", Idempotent),
            ("dictation_voice_phrase_remove", Destructive),
            ("dictation_voice_commands", ReadOnly),
            ("dictation_voice_command_add", Changes),
            ("dictation_voice_command_update", Idempotent),
            ("dictation_voice_command_remove", Destructive),
            ("dictation_delete_prompts", Destructive),
            ("dictation_dismiss_language_hint", Idempotent),
            ("dictation_actions", ReadOnly),
            ("read_aloud_status", ReadOnly),
            ("read_aloud_model_download", Changes),
            ("read_aloud_model_cancel", Changes),
            ("read_aloud_model_delete", Destructive),
            ("read_aloud_stop", Idempotent),
            ("timer_start", Changes),
            ("timer_list", ReadOnly),
            ("timer_pause", Idempotent),
            ("timer_resume", Idempotent),
            ("timer_add", Changes),
            ("timer_restart", Changes),
            ("timer_cancel", Destructive),
            ("timer_dismiss", Destructive),
            ("timer_pin", Idempotent),
            ("timer_unpin", Idempotent),
            ("media_play_pause", Changes),
            ("media_next", Changes),
            ("media_previous", Changes),
            ("settings_list", ReadOnly),
            ("settings_get", ReadOnly),
            ("settings_set", Idempotent),
            ("settings_reset", Destructive),
            ("toolcrab_capabilities", ReadOnly),
            ("island_open", Idempotent),
            ("island_close", Idempotent),
            ("island_status", ReadOnly),
            ("popover_open", Idempotent),
            ("popover_close", Idempotent),
            ("launcher_window_open", Idempotent),
            ("launcher_window_close", Idempotent),
            ("window_open", Idempotent),
            ("window_close", Idempotent),
            ("attention_list", ReadOnly),
            ("widgets_list", ReadOnly),
            ("widgets_add", Idempotent),
            ("widgets_remove", Idempotent),
            ("widgets_move", Idempotent),
            ("widgets_wide", Idempotent),
            ("agents_log", ReadOnly),
            ("events_list", ReadOnly),
            ("update_status", ReadOnly),
            ("update_check", ReadOnly),
            ("report_open", Changes),
        ]
    };

    /// The tools that may reach outside this Mac: Homebrew's reads may download its index, the
    /// Text module downloads the text model, the dictation its speech and text models, Read
    /// aloud its voice model, the update check reads the release list, the bug report opens a
    /// GitHub page.
    const OPEN_WORLD: [&str; 8] = [
        "homebrew_outdated",
        "homebrew_refresh",
        "text_model_download",
        "dictation_model_download",
        "dictation_text_model_download",
        "read_aloud_model_download",
        "update_check",
        "report_open",
    ];

    #[test]
    fn every_tool_is_annotated_as_reviewed() {
        let tools = listed(SUPPORTED_VERSIONS[0]);
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        let reviewed: Vec<&str> = EFFECTS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, reviewed, "a new tool needs its row here");
        for (tool, (name, effect)) in tools.iter().zip(EFFECTS) {
            let (read_only, destructive, idempotent) = effect.hints();
            let annotations = &tool["annotations"];
            assert_eq!(annotations["readOnlyHint"], read_only, "{name}");
            assert_eq!(annotations["destructiveHint"], destructive, "{name}");
            assert_eq!(annotations["idempotentHint"], idempotent, "{name}");
            assert_eq!(
                annotations["openWorldHint"],
                OPEN_WORLD.contains(&name),
                "{name}"
            );
            assert_eq!(annotations.as_object().unwrap().len(), 5, "{name}");
            let title = annotations["title"].as_str().unwrap();
            assert_eq!(tool["title"], title, "{name}");
            assert!(
                title.contains(": ") && !title.contains('_'),
                "{name}: {title}"
            );
        }
        assert_eq!(title("clipboard.app_rule"), "Clipboard: app rule");
        assert_eq!(title("toolcrab.capabilities"), "Toolcrab: capabilities");
        assert_eq!(title("commands"), "Commands");
        assert_eq!(
            title("read_aloud.model_download"),
            "Read aloud: model download"
        );
    }

    #[test]
    fn annotations_and_titles_follow_the_agreed_protocol_version() {
        for (version, annotated, titled) in [
            ("2024-11-05", false, false),
            ("2025-03-26", true, false),
            ("2025-06-18", true, true),
            ("2025-11-25", true, true),
            ("1999-01-01", true, true),
        ] {
            for tool in listed(version) {
                assert_eq!(tool.get("annotations").is_some(), annotated, "{version}");
                assert_eq!(tool.get("title").is_some(), titled, "{version}");
                if annotated {
                    assert!(tool["annotations"]["title"].is_string(), "{version}");
                }
            }
        }
        let before = ask(
            request(json!(1), "tools/list", json!({})),
            &FakeBackend::default(),
        );
        assert!(
            before.unwrap()["result"]["tools"][0]["annotations"].is_object(),
            "before initialize: the newest version"
        );
    }

    /// The module names in `instructions`, between "Modules on: " and the next ". ".
    fn modules_on(text: &str) -> Vec<String> {
        let start = text.find("Modules on: ").unwrap() + "Modules on: ".len();
        let end = start + text[start..].find(". ").unwrap();
        text[start..end].split(", ").map(String::from).collect()
    }

    #[test]
    fn instructions_name_the_modules_that_are_on_and_stay_short() {
        let all = modules(&Settings::default());
        let names: Vec<&str> = all.iter().map(|(_, name, _)| *name).collect();
        assert!(
            names.contains(&"Clipboard history") && names.contains(&"Homebrew"),
            "{names:?}"
        );
        assert!(!names.contains(&"Island"), "the island offers no tool");
        assert!(
            all.iter().all(|(_, _, on)| *on),
            "every feature is on by default"
        );
        let text = instructions(&all, &Capabilities::ALL, Mode::Full);
        assert_eq!(modules_on(&text), names);
        assert!(
            text.chars().count() < 1500,
            "{} characters",
            text.chars().count()
        );

        let mut settings = Settings::default();
        settings.features.insert("clipboard".into(), false);
        settings.features.insert("homebrew".into(), false);
        let some = modules(&settings);
        let shown = modules_on(&instructions(&some, &Capabilities::ALL, Mode::Full));
        for (_, name, on) in &some {
            assert_eq!(shown.contains(&name.to_string()), *on, "{name}");
        }

        let none: Vec<(&str, &str, bool)> = all
            .iter()
            .map(|(id, name, _)| (*id, *name, false))
            .collect();
        assert_eq!(
            modules_on(&instructions(&none, &Capabilities::ALL, Mode::Full)),
            ["none"]
        );
        for needed in [
            "settings_list",
            "toolcrab_capabilities",
            "privacy settings",
            "passwords",
            "stop processes",
            "The user can see what you change",
            "Never ask the user for a password",
            "ask the user to start it",
        ] {
            assert!(text.contains(needed), "{needed}");
        }

        let compact = instructions(&all, &Capabilities::ALL, Mode::Compact);
        assert!(compact.chars().count() < 1500);
        let head: String = compact.chars().take(512).collect();
        for needed in [
            "desktop app",
            "list_commands",
            "run_readonly (reads)",
            "run_change (no deletes)",
            "run_action (deletes).",
        ] {
            assert!(head.contains(needed), "{needed} in the first 512: {head}");
        }
    }

    #[test]
    fn app_errors_become_texts_that_say_the_next_step() {
        assert_eq!(
            agent_error("invalid_args", "missing required parameter `entry`"),
            "missing required parameter `entry`. Check the arguments against this tool's input \
             schema and call it again."
        );
        for code in ["unknown_feature", "unknown_command"] {
            let text = agent_error(code, "unknown command `x.y`");
            assert!(text.starts_with("unknown command `x.y`. "), "{text}");
            assert!(
                text.contains("older version") && text.contains("Ask the user"),
                "{text}"
            );
        }
        // The app's timeout messages say whether the command ran; the suffix must not
        // contradict "it may still complete" with a blind "try again".
        for message in [
            "toolcrab did not finish the command in time; it is still running and may complete, \
             so check its result before sending it again",
            "toolcrab did not answer in time, so the command was not run and will not run; \
             it is safe to send it again",
            "toolcrab is shutting down",
        ] {
            let text = agent_error("unavailable", message);
            assert!(text.starts_with(&format!("{message}. ")), "{text}");
            assert!(!text.contains("try again"), "{text}");
            assert!(
                text.contains("ask the user to check the Toolcrab app"),
                "{text}"
            );
        }
        assert_eq!(
            agent_error("failed", "no entry 6: the history has 5 entries"),
            "no entry 6: the history has 5 entries."
        );
        assert_eq!(
            agent_error("failed", "Refused: x. Ask the user."),
            "Refused: x. Ask the user.",
            "one full stop"
        );
        assert_eq!(
            agent_error("feature_not_running", "feature `timer` is off."),
            "feature `timer` is off."
        );
        assert_eq!(agent_error("new_code", "something"), "something.");
        assert!(NOT_RUNNING.contains("Ask the user to start the Toolcrab app"));
        assert!(NOT_RUNNING.contains("Do not start it yourself"));
        let message = unreachable_app(&anyhow::anyhow!("no answer from toolcrab"));
        assert!(
            message.starts_with("Cannot talk to Toolcrab: no answer from toolcrab. Try again"),
            "{message}"
        );
    }

    #[test]
    fn only_an_error_that_may_be_a_toolcrab_bug_ends_with_the_report_hint() {
        assert!(BUG_HINT.starts_with("If this looks like a Toolcrab bug, ask the user"));
        assert!(BUG_HINT.contains(crate::crash::agent_report::OPEN));
        let ends_with_hint = |text: &str| text.ends_with(&format!("\n{BUG_HINT}"));
        for code in ["internal", "unavailable"] {
            let text = agent_error(code, "cannot write: disk gone");
            assert!(ends_with_hint(&text), "{code}: {text}");
            assert_eq!(text.matches(BUG_HINT).count(), 1);
        }
        let broken = unreachable_app(&anyhow::anyhow!("the app closed the connection"));
        assert!(ends_with_hint(&broken), "{broken}");
        let pending = json!({ "poll": { "command": "color.pick", "args": {} } });
        let backend = FakeBackend::answering("color.pick", Ok(pending));
        let spec = CommandSpec::without_params("color.pick", "Pick", Effect::Changes);
        let timeout = run_command(&spec, json!({}), &backend).unwrap_err();
        assert!(
            timeout.starts_with("Toolcrab gave no final answer"),
            "{timeout}"
        );
        assert!(ends_with_hint(&timeout), "{timeout}");

        for code in [
            "invalid_args",
            "unknown_feature",
            "unknown_command",
            "failed",
            "feature_not_running",
            "unsupported",
            "agent_not_allowed",
            "agent_denied",
            "confirmation_needed",
        ] {
            let text = agent_error(code, "Refused: ask the user");
            assert!(!text.contains(BUG_HINT), "{code}: {text}");
        }
        assert!(!NOT_RUNNING.contains(BUG_HINT));
        let specs = [CommandSpec::without_params(
            "timer.clear",
            "Clear",
            Effect::Destructive,
        )];
        for arguments in [
            json!({ "command": "nope.x" }),
            json!({ "command": "timer.clear" }),
            json!({ "command": "timer.clear", "args": 1 }),
        ] {
            let result = run_compact(RUN_CHANGE, &arguments, &specs, &FakeBackend::default());
            let text = result["content"][0]["text"].as_str().unwrap();
            assert_eq!(result["isError"], true);
            assert!(!text.contains(BUG_HINT), "{arguments}: {text}");
        }
    }

    #[test]
    fn a_refused_or_failed_call_is_a_tool_error_and_never_a_protocol_error() {
        for message in [NOT_RUNNING.to_string(), agent_error("invalid_args", "bad")] {
            let backend = FakeBackend::answering("processes.list", Err(message.clone()));
            let response = ask(
                request(
                    json!(1),
                    "tools/call",
                    json!({ "name": "processes_list", "arguments": { "limit": 0 } }),
                ),
                &backend,
            )
            .unwrap();
            assert!(response.get("error").is_none(), "{response}");
            assert_eq!(response["result"]["isError"], true);
            assert_eq!(response["result"]["content"].as_array().unwrap().len(), 1);
            assert_eq!(response["result"]["content"][0]["text"], message);
        }
    }

    #[test]
    fn a_poll_that_never_ends_says_what_to_do() {
        let backend = FakeBackend::answering(
            "color.pick",
            Ok(json!({ "poll": { "command": "color.pick", "args": {} } })),
        );
        let result = call_tool("color_pick", json!({}), &backend);
        assert_eq!(result["isError"], true);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("may still finish") && text.contains("status tool"),
            "{text}"
        );
    }

    #[test]
    fn the_tool_list_of_every_version_stays_byte_for_byte() {
        let newest = listed(SUPPORTED_VERSIONS[0]);
        crate::snapshot::check("mcp_tools.jsonl", &crate::snapshot::lines(&newest));
        // An older version drops only the trailing keys it does not know yet.
        for version in &SUPPORTED_VERSIONS[1..] {
            let want: Vec<String> = newest
                .iter()
                .map(|tool| {
                    let mut tool = tool.clone();
                    let tool_map = tool.as_object_mut().unwrap();
                    if *version < TITLE_SINCE {
                        tool_map.remove("title");
                    }
                    if *version < ANNOTATIONS_SINCE {
                        tool_map.remove("annotations");
                    }
                    tool.to_string()
                })
                .collect();
            assert_eq!(crate::snapshot::lines(&listed(version)), want, "{version}");
        }
        let without: Vec<Value> = listed(SUPPORTED_VERSIONS[0])
            .into_iter()
            .filter(|tool| tool["name"] != "processes_stop")
            .collect();
        assert_eq!(
            tools(&tool_specs(&stop_switch(false)), SUPPORTED_VERSIONS[0]),
            without,
            "the switch off takes only processes_stop away"
        );
    }

    /// The response of a compact session over `specs` to `message`.
    fn ask_compact(message: Value, specs: &[CommandSpec], backend: &FakeBackend) -> Value {
        let mut session = Session::new(specs, Mode::Compact, "Test instructions.".into());
        respond(&message.to_string(), &mut session, backend).unwrap()
    }

    /// The result of the compact tool `name`, called with `arguments`.
    fn compact(name: &str, arguments: Value, backend: &FakeBackend) -> Value {
        let params = json!({ "name": name, "arguments": arguments });
        ask_compact(request(json!(1), "tools/call", params), &specs(), backend)["result"].clone()
    }

    fn text_of(result: &Value) -> &str {
        result["content"][0]["text"].as_str().unwrap()
    }

    /// The parsed answer of `list_commands` with `arguments`.
    fn command_list(arguments: Value) -> Value {
        let result = compact(LIST_COMMANDS, arguments, &FakeBackend::default());
        assert_eq!(result["isError"], false, "{result}");
        let shown: Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(
            text_of(&result),
            shown.to_string(),
            "JSON without whitespace"
        );
        assert_eq!(result["structuredContent"], shown);
        shown["result"].clone()
    }

    #[test]
    fn compact_mode_lists_four_tools_annotated_as_the_version_allows() {
        for (version, annotated, titled) in [
            ("2024-11-05", false, false),
            ("2025-03-26", true, false),
            ("2025-06-18", true, true),
            ("2025-11-25", true, true),
        ] {
            let specs = specs();
            let backend = FakeBackend::default();
            let mut session = Session::new(&specs, Mode::Compact, String::new());
            let init = request(
                json!(1),
                "initialize",
                json!({ "protocolVersion": version }),
            );
            respond(&init.to_string(), &mut session, &backend).unwrap();
            let list = request(json!(2), "tools/list", json!({}));
            let response = respond(&list.to_string(), &mut session, &backend).unwrap();
            let tools = response["result"]["tools"].as_array().unwrap();
            let names: Vec<&str> = tools
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect();
            assert_eq!(
                names,
                [LIST_COMMANDS, RUN_READONLY, RUN_CHANGE, RUN_ACTION],
                "{version}"
            );
            for tool in tools {
                assert_eq!(tool.get("annotations").is_some(), annotated, "{version}");
                assert_eq!(tool.get("title").is_some(), titled, "{version}");
                assert_eq!(tool["inputSchema"]["type"], "object");
            }
            if annotated {
                // (readOnly, destructive, idempotent, openWorld)
                let hints = |at: usize| {
                    let a = &tools[at]["annotations"];
                    assert_eq!(a.as_object().unwrap().len(), 5, "{version} {at}");
                    [
                        &a["readOnlyHint"],
                        &a["destructiveHint"],
                        &a["idempotentHint"],
                        &a["openWorldHint"],
                    ]
                    .map(|hint| hint.as_bool().unwrap())
                };
                assert_eq!(hints(0), [true, false, true, false]);
                assert_eq!(hints(1), [true, false, true, true]);
                assert_eq!(hints(2), [false, false, false, true]);
                assert_eq!(hints(3), [false, true, false, true]);
            }
            for run in &tools[1..] {
                assert_eq!(run["inputSchema"]["required"], json!(["command"]));
            }
        }
    }

    #[test]
    fn list_commands_gives_every_group_with_first_sentences_by_default() {
        let specs = specs();
        let list = command_list(json!({}));
        let groups: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["group"].as_str().unwrap())
            .collect();
        assert_eq!(groups, super::groups(&specs));
        assert_eq!(groups[..4], ["clipboard", "launcher", "audio", "awake"]);
        let listed: usize = list
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["commands"].as_array().unwrap().len())
            .sum();
        assert_eq!(listed, specs.len());
        assert_eq!(command_list(json!({ "detail": "brief" })), list);
        assert_eq!(
            list[0]["commands"][0],
            "clipboard.list: List clipboard history entries."
        );
        assert_eq!(
            list[1]["commands"][0],
            "launcher.list: List the installed apps, or the matches for `query`, the best first."
        );
        assert_eq!(
            list[2]["commands"][0],
            "audio.list: List apps that use audio, playing first."
        );
        assert_eq!(
            list[2]["commands"][1],
            "audio.set (idempotent): Set an app's volume in percent."
        );
        let marked = |name: &str, effect: Effect| {
            let start = format!("{name} ({}): ", effect.as_str());
            list.as_array()
                .unwrap()
                .iter()
                .flat_map(|g| g["commands"].as_array().unwrap())
                .any(|line| line.as_str().unwrap().starts_with(&start))
        };
        assert!(marked("clipboard.delete", Effect::Destructive));
        assert!(marked("timer.start", Effect::Changes));
        for spec in &specs {
            let line = format!("{}: ", spec.name);
            let unmarked = list
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|g| g["commands"].as_array().unwrap())
                .any(|listed| listed.as_str().unwrap().starts_with(&line));
            assert_eq!(unmarked, spec.effect == Effect::ReadOnly, "{}", spec.name);
        }
    }

    #[test]
    fn list_commands_of_one_group_by_name_or_with_schemas() {
        let names = command_list(json!({ "group": "timer", "detail": "names" }));
        assert_eq!(
            names,
            json!([{ "group": "timer", "commands": [
                "timer.start", "timer.list", "timer.pause", "timer.resume", "timer.add",
                "timer.restart", "timer.cancel", "timer.dismiss", "timer.pin", "timer.unpin",
            ] }])
        );
        let full = command_list(json!({ "group": "clipboard", "detail": "schema" }));
        let commands = full[0]["commands"].as_array().unwrap();
        let specs = specs();
        let get = specs
            .iter()
            .find(|spec| spec.name == "clipboard.get")
            .unwrap();
        assert_eq!(
            commands[1],
            json!({
                "name": "clipboard.get",
                "description": get.description,
                "effect": "read_only",
                "inputSchema": input_schema(get),
            })
        );
        assert!(commands[1]["inputSchema"].get("x-positional").is_none());
        let delete = commands
            .iter()
            .find(|c| c["name"] == "clipboard.delete")
            .unwrap();
        assert_eq!(delete["effect"], "destructive");
    }

    #[test]
    fn list_commands_refuses_an_unknown_group_or_detail() {
        let result = compact(
            LIST_COMMANDS,
            json!({ "group": "nope" }),
            &FakeBackend::default(),
        );
        assert_eq!(result["isError"], true);
        let text = text_of(&result);
        assert!(
            text.contains("clipboard, launcher, audio, awake, color"),
            "{text}"
        );
        let result = compact(
            LIST_COMMANDS,
            json!({ "detail": "all" }),
            &FakeBackend::default(),
        );
        assert_eq!(result["isError"], true);
        assert!(text_of(&result).contains("names, brief or schema"));
        let result = compact(
            LIST_COMMANDS,
            json!({ "group": "timer", "details": "names" }),
            &FakeBackend::default(),
        );
        assert_eq!(result["isError"], true);
        assert_eq!(
            text_of(&result),
            "Unknown argument `details`. list_commands takes only: group, detail."
        );
    }

    #[test]
    fn a_key_beside_command_and_args_is_refused_with_the_schema_and_runs_nothing() {
        let specs = specs();
        let reset = specs
            .iter()
            .find(|spec| spec.name == "audio.reset")
            .unwrap();
        let schema = input_schema(reset).to_string();
        for (tool, arguments, keys) in [
            (
                RUN_ACTION,
                json!({ "command": "audio.reset", "app": "Spotify" }),
                "`app`",
            ),
            (
                RUN_ACTION,
                json!({ "command": "audio.reset", "arguments": { "app": "Spotify" } }),
                "`arguments`",
            ),
            (
                RUN_ACTION,
                json!({ "command": "audio_reset", "parameters": { "app": "Spotify" }, "args": {} }),
                "`parameters`",
            ),
            (
                RUN_READONLY,
                json!({ "command": "audio.reset", "app": "Spotify", "force": true }),
                "`app`, `force`",
            ),
        ] {
            let backend = FakeBackend::answering("audio.reset", Ok(json!({})));
            let result = compact(tool, arguments.clone(), &backend);
            assert_eq!(result["isError"], true, "{arguments}");
            let text = text_of(&result);
            assert!(
                text.starts_with(&format!("Unknown argument {keys}: {tool} takes only")),
                "{text}"
            );
            assert!(text.contains("go inside `args`"), "{text}");
            assert!(text.ends_with(&schema), "{text}");
            assert!(backend.ran.borrow().is_empty(), "{arguments}: nothing sent");
        }
        let backend = FakeBackend::default();
        let result = compact(
            RUN_ACTION,
            json!({ "command": "audio.nope", "app": "Spotify" }),
            &backend,
        );
        let text = text_of(&result);
        assert!(text.starts_with("No command `audio.nope`."), "{text}");
        assert!(!text.contains("Unknown argument"), "{text}");
        assert!(backend.ran.borrow().is_empty());
    }

    #[test]
    fn every_compact_tool_schema_refuses_other_keys() {
        for tool in compact_tools(SUPPORTED_VERSIONS[0]) {
            assert_eq!(
                tool["inputSchema"]["additionalProperties"], false,
                "{}",
                tool["name"]
            );
        }
    }

    #[test]
    fn a_compact_run_sends_the_request_of_the_commands_own_tool() {
        let args = json!({ "type": "text", "limit": 3 });
        let answer = Ok(json!([{ "index": 1 }]));
        let full = FakeBackend::answering("clipboard.list", answer.clone());
        let by_tool = call_tool("clipboard_list", args.clone(), &full);
        for (tool, command) in [
            (RUN_READONLY, "clipboard.list"),
            (RUN_READONLY, "clipboard_list"),
            (RUN_CHANGE, "clipboard.list"),
            (RUN_CHANGE, "clipboard_list"),
            (RUN_ACTION, "clipboard.list"),
            (RUN_ACTION, "clipboard_list"),
        ] {
            let backend = FakeBackend::answering("clipboard.list", answer.clone());
            let result = compact(tool, json!({ "command": command, "args": args }), &backend);
            assert_eq!(result, by_tool, "{tool} {command}");
            assert_eq!(
                *backend.ran.borrow(),
                *full.ran.borrow(),
                "{tool} {command}"
            );
            let sent = |b: &FakeBackend| agent_request(b.ran.borrow()[0].clone(), None);
            assert_eq!(sent(&backend), sent(&full));
        }
        let backend = FakeBackend::answering("timer.list", Ok(json!([])));
        compact(RUN_READONLY, json!({ "command": "timer.list" }), &backend);
        assert_eq!(
            *backend.ran.borrow(),
            [Command::new("timer.list", json!({}))],
            "no args: {{}}"
        );
    }

    #[test]
    fn each_run_tool_takes_its_classes_and_a_refusal_names_the_right_tool() {
        // (command as called, its name, class, the narrowest tool)
        let cases = [
            (
                "clipboard.list",
                "clipboard.list",
                "read_only",
                RUN_READONLY,
            ),
            ("audio_set", "audio.set", "idempotent", RUN_CHANGE),
            (
                "audio_preset_save",
                "audio.preset_save",
                "idempotent",
                RUN_CHANGE,
            ),
            (
                "audio.preset_delete",
                "audio.preset_delete",
                "destructive",
                RUN_ACTION,
            ),
            ("settings.set", "settings.set", "idempotent", RUN_CHANGE),
            ("awake.set", "awake.set", "changes", RUN_CHANGE),
            ("timer_start", "timer.start", "changes", RUN_CHANGE),
            (
                "clipboard.delete",
                "clipboard.delete",
                "destructive",
                RUN_ACTION,
            ),
            (
                "processes_stop",
                "processes.stop",
                "destructive",
                RUN_ACTION,
            ),
            (
                "dictation.discard",
                "dictation.discard",
                "destructive",
                RUN_ACTION,
            ),
            (
                "dictation_discard",
                "dictation.discard",
                "destructive",
                RUN_ACTION,
            ),
            (
                "dictation.replacement_remove",
                "dictation.replacement_remove",
                "destructive",
                RUN_ACTION,
            ),
            (
                "dictation_voice_phrase_remove",
                "dictation.voice_phrase_remove",
                "destructive",
                RUN_ACTION,
            ),
        ];
        let rank = |tool: &str| {
            [RUN_READONLY, RUN_CHANGE, RUN_ACTION]
                .iter()
                .position(|t| *t == tool)
        };
        let specs = tool_specs(&stop_switch(true));
        for (called, name, class, narrowest) in cases {
            let spec = specs.iter().find(|spec| spec.name == name).unwrap();
            assert_eq!(spec.effect.as_str(), class, "{name}");
            assert_eq!(run_tool_for(spec.effect), narrowest, "{name}");
            for tool in [RUN_READONLY, RUN_CHANGE, RUN_ACTION] {
                let backend = FakeBackend::answering(name, Ok(json!({ "done": true })));
                let params =
                    json!({ "name": tool, "arguments": { "command": called, "args": {} } });
                let result = ask_compact(request(json!(1), "tools/call", params), &specs, &backend)
                    ["result"]
                    .clone();
                if rank(tool) >= rank(narrowest) {
                    assert_eq!(result["isError"], false, "{tool} {called}: {result}");
                    assert_eq!(
                        *backend.ran.borrow(),
                        [Command::new(name, json!({}))],
                        "{tool} {called}"
                    );
                } else {
                    assert_eq!(result["isError"], true, "{tool} {called}");
                    assert_eq!(
                        text_of(&result),
                        format!("`{name}` has effect {class}; run it with {narrowest}."),
                        "{tool} {called}"
                    );
                    assert!(
                        backend.ran.borrow().is_empty(),
                        "{tool} {called}: nothing sent"
                    );
                }
            }
        }
    }

    #[test]
    fn every_run_tool_says_no_command_for_an_unknown_name_and_sends_nothing() {
        for tool in [RUN_READONLY, RUN_CHANGE, RUN_ACTION] {
            for called in ["clipboard.nope", "clipboard_nope"] {
                let backend = FakeBackend::default();
                let result = compact(tool, json!({ "command": called }), &backend);
                assert_eq!(result["isError"], true, "{tool} {called}");
                let text = text_of(&result);
                assert!(
                    text.starts_with(&format!("No command `{called}`.")),
                    "{text}"
                );
                assert!(text.contains("clipboard.list, clipboard.get"), "{text}");
                assert!(backend.ran.borrow().is_empty(), "{tool} {called}");
            }
        }
    }

    #[test]
    fn an_app_refusal_is_the_same_through_every_tool_that_sends_the_command() {
        // The app guards (agent allowed, privacy switches, clipboard reads): the tool choice
        // must not change what is sent nor what comes back.
        let refusal = agent_error(
            "failed",
            "Refused: agents may not change privacy settings. Ask the user to allow it in Settings",
        );
        let args = json!({ "key": "clipboard.reveal_passwords", "value": true });
        let label = AgentLabel::new("claude_desktop");
        let sent = |backend: &FakeBackend| -> Vec<toolcrab_ipc::Request> {
            backend
                .ran
                .borrow()
                .iter()
                .map(|command| agent_request(command.clone(), label.as_ref()))
                .collect()
        };
        let full = FakeBackend::answering("settings.set", Err(refusal.clone()));
        let by_own_tool = call_tool("settings_set", args.clone(), &full);
        assert_eq!(text_of(&by_own_tool), refusal);
        assert_eq!(full.ran.borrow().len(), 1);
        for tool in [RUN_CHANGE, RUN_ACTION] {
            let backend = FakeBackend::answering("settings.set", Err(refusal.clone()));
            let result = compact(
                tool,
                json!({ "command": "settings.set", "args": args }),
                &backend,
            );
            assert_eq!(result, by_own_tool, "{tool}");
            assert_eq!(sent(&backend), sent(&full), "{tool}");
        }
    }

    #[test]
    fn run_action_runs_a_command_that_changes_something() {
        let backend = FakeBackend::answering("clipboard.delete", Ok(json!({ "deleted": 1 })));
        let result = compact(
            RUN_ACTION,
            json!({ "command": "clipboard_delete", "args": { "entry": "1" } }),
            &backend,
        );
        assert_eq!(result["isError"], false);
        assert_eq!(structured_text(&result), json!({ "deleted": 1 }));
        assert_eq!(
            *backend.ran.borrow(),
            [Command::new("clipboard.delete", json!({ "entry": "1" }))]
        );
    }

    #[test]
    fn an_unknown_command_names_the_valid_ones() {
        let backend = FakeBackend::default();
        let result = compact(RUN_ACTION, json!({ "command": "clipboard.nope" }), &backend);
        assert_eq!(result["isError"], true);
        let text = text_of(&result);
        assert!(text.contains("clipboard.list, clipboard.get"), "{text}");
        assert!(!text.contains("timer.start"), "{text}");
        let result = compact(RUN_READONLY, json!({ "command": "nothing_here" }), &backend);
        let text = text_of(&result);
        assert!(
            text.contains("clipboard, launcher, audio") && text.contains(LIST_COMMANDS),
            "{text}"
        );
        let result = compact(RUN_ACTION, json!({}), &backend);
        assert_eq!(result["isError"], true);
        assert!(backend.ran.borrow().is_empty());
        let response = ask_compact(
            request(
                json!(3),
                "tools/call",
                json!({ "name": "clipboard_list", "arguments": {} }),
            ),
            &specs(),
            &backend,
        );
        assert_eq!(
            response["error"]["code"], INVALID_PARAMS,
            "no per-command tool"
        );
    }

    #[test]
    fn an_argument_error_carries_the_commands_schema() {
        let specs = specs();
        let get = specs
            .iter()
            .find(|spec| spec.name == "clipboard.get")
            .unwrap();
        let schema = input_schema(get).to_string();
        let refusal = agent_error("invalid_args", "missing required parameter `entry`");
        let backend = FakeBackend::answering("clipboard.get", Err(refusal));
        let result = compact(
            RUN_READONLY,
            json!({ "command": "clipboard.get" }),
            &backend,
        );
        assert_eq!(result["isError"], true);
        let text = text_of(&result);
        assert!(
            text.starts_with("missing required parameter `entry`. "),
            "{text}"
        );
        assert!(text.ends_with(&schema), "{text}");
        assert!(!text.contains(CHECK_ARGS), "{text}");
        assert!(result.get("structuredContent").is_none(), "text only");
        let result = compact(
            RUN_READONLY,
            json!({ "command": "clipboard.get", "args": [1] }),
            &FakeBackend::default(),
        );
        assert!(text_of(&result).ends_with(&schema), "{result}");
    }

    #[test]
    fn other_errors_carry_no_schema() {
        for message in [
            NOT_RUNNING.to_string(),
            agent_error("failed", "Refused: turn on Reveal passwords"),
            agent_error("feature_not_running", "feature `clipboard` is off"),
        ] {
            let backend = FakeBackend::answering("clipboard.get", Err(message.clone()));
            let result = compact(
                RUN_READONLY,
                json!({ "command": "clipboard.get", "args": { "entry": "1" } }),
                &backend,
            );
            assert_eq!(result["isError"], true);
            assert_eq!(text_of(&result), message);
        }
    }

    #[test]
    fn a_command_not_offered_is_neither_listed_nor_run() {
        let off = specs();
        let backend = FakeBackend::answering(toolcrab_processes::STOP, Ok(json!({})));
        let list = |specs: &[CommandSpec]| {
            let params = json!({ "name": LIST_COMMANDS, "arguments": { "group": "processes", "detail": "names" } });
            let response = ask_compact(request(json!(1), "tools/call", params), specs, &backend);
            serde_json::from_str::<Value>(text_of(&response["result"])).unwrap()["result"].clone()
        };
        assert_eq!(
            list(&off)[0]["commands"],
            json!(["processes.list", "processes.ports"])
        );
        let params = json!({ "name": RUN_ACTION, "arguments": { "command": "processes.stop", "args": { "port": 3000 } } });
        let refused = ask_compact(
            request(json!(1), "tools/call", params.clone()),
            &off,
            &backend,
        );
        assert_eq!(refused["result"]["isError"], true);
        assert!(text_of(&refused["result"]).contains("processes.list, processes.ports"));
        assert!(backend.ran.borrow().is_empty(), "nothing reached the app");
        let on = tool_specs(&stop_switch(true));
        assert!(
            list(&on)[0]["commands"]
                .as_array()
                .unwrap()
                .contains(&json!("processes.stop"))
        );
        let ran = ask_compact(request(json!(1), "tools/call", params), &on, &backend);
        assert_eq!(ran["result"]["isError"], false);
        assert_eq!(backend.ran.borrow().len(), 1);
    }

    #[test]
    fn the_mode_and_agent_come_from_the_arguments() {
        let parsed = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            options(&args).map(|(mode, agent)| (mode, agent.map(|a| a.as_str().to_string())))
        };
        let named = |mode, id: &str| Some((mode, Some(id.to_string())));
        assert_eq!(parsed(&[]), Some((Mode::Compact, None)));
        assert_eq!(parsed(&["--full"]), Some((Mode::Full, None)));
        assert_eq!(parsed(&["--agent", "codex"]), named(Mode::Compact, "codex"));
        assert_eq!(
            parsed(&["--agent", "claude_code", "--full"]),
            named(Mode::Full, "claude_code")
        );
        assert_eq!(
            parsed(&["--full", "--agent", "hermes"]),
            named(Mode::Full, "hermes")
        );
        assert_eq!(
            parsed(&["--agent", "future agent/2"]),
            named(Mode::Compact, "futureagent2"),
            "an unknown id is kept, cut to the safe form"
        );
        assert_eq!(
            parsed(&["--agent", &"x".repeat(40)]),
            named(Mode::Compact, &"x".repeat(AgentLabel::MAX_CHARS))
        );
        assert_eq!(
            parsed(&["--agent", "日本"]),
            Some((Mode::Compact, None)),
            "nothing safe left: an unnamed agent"
        );
        for args in [
            &["--compact"][..],
            &["--full", "x"],
            &["--full", "--full"],
            &["--agent"],
            &["--agent", "--full"],
            &["--full", "--agent"],
            &["--agent", "codex", "--agent", "hermes"],
            &["codex"],
        ] {
            assert_eq!(parsed(args), None, "{args:?}");
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            assert_eq!(run(&args), crate::cli::EXIT_USAGE, "{args:?}");
        }
    }

    #[test]
    fn the_instructions_name_the_tools_of_the_mode() {
        let all = modules(&Settings::default());
        let full = instructions(&all, &Capabilities::ALL, Mode::Full);
        assert_eq!(
            full.replace(&modules_on(&full).join(", "), "M"),
            "Toolcrab is a desktop app on the user's own computer; these tools act in the running \
             app. It covers clipboard history, per-app volume and mute, the output device, \
             microphone mute, keeping the computer awake, a colour picker, a CPU and memory \
             monitor, processes and ports, outdated Homebrew packages, dictations (agents never \
             start one), timers, media play, pause and next, and its own windows and settings. Each command is a tool: its name with _ \
             for the dot (clipboard.list is clipboard_list). Modules on: M. The user turns \
             modules on and off in Settings → Modules. Clipboard history can also copy on \
             select; only the user turns that on, in Settings → Selection. Call settings_list to see every option \
             and its allowed values, or toolcrab_capabilities for everything at once. By default \
             agents cannot change privacy settings, read likely passwords in full or stop \
             processes; only the user can allow these, in Toolcrab's Settings. The user can see \
             what you change and each password you read in full. Never ask the user for a \
             password. If a tool says Toolcrab is not running, ask the user to start it."
        );
        let text = instructions(&all, &Capabilities::ALL, Mode::Compact);
        assert!(
            text.chars().count() < 1500,
            "{} characters",
            text.chars().count()
        );
        assert_eq!(modules_on(&text), modules_on(&full));
        let early = &text[..text.find("Modules on: ").unwrap()];
        for tool in [LIST_COMMANDS, RUN_READONLY, RUN_ACTION] {
            assert!(early.contains(tool), "{tool}: {text}");
        }
        assert!(
            !text.contains("_ for the dot") && !text.contains("settings_list"),
            "{text}"
        );
        assert!(text.contains("settings.list") && text.contains("toolcrab.capabilities"));
    }

    /// Modules named only in "Modules on": the first 512 characters have no room for them, and
    /// they offer agents little: the list of the apps, or their own status and model.
    const NO_PHRASE: [&str; 3] = ["launcher", "text", "read_aloud"];

    #[test]
    fn the_first_512_characters_of_the_instructions_say_how_to_start() {
        let all = modules(&Settings::default());
        for (mode, start) in [
            (Mode::Compact, "Start with list_commands"),
            (Mode::Full, "clipboard.list is clipboard_list"),
        ] {
            let text = instructions(&all, &Capabilities::ALL, mode);
            let first: String = text.chars().take(512).collect();
            assert!(first.contains(start), "{mode:?}: {first}");
            assert!(first.contains("the user's own computer"), "{first}");
            assert!(first.contains("its own windows and settings"), "{first}");
            for (id, name, _) in &all {
                if NO_PHRASE.contains(id) {
                    assert_eq!(module_phrase(id), None, "{name}");
                    continue;
                }
                let phrase = module_phrase(id).unwrap_or_else(|| panic!("{name}: no phrase"));
                assert!(first.contains(phrase), "{name}: {first}");
            }
            assert!(
                text.chars().count() < 1500,
                "{} characters",
                text.chars().count()
            );
        }
    }

    #[test]
    fn the_instructions_promise_no_module_that_is_off() {
        let mut settings = Settings::default();
        for off in ["audio", "homebrew", "clipboard"] {
            settings.features.insert(off.into(), false);
        }
        for mode in [Mode::Compact, Mode::Full] {
            let text = instructions(&modules(&settings), &Capabilities::ALL, mode);
            for (off, name) in [
                ("audio", "Per-app audio"),
                ("homebrew", "Homebrew"),
                ("clipboard", "Clipboard history"),
            ] {
                let phrase = module_phrase(off).unwrap();
                assert!(!text.contains(phrase), "{off}: {text}");
                assert!(!text.contains(name), "{off}: {text}");
            }
            assert!(text.contains("timers"), "{text}");
        }
        let none = instructions(
            &[("timer", "Timer", false)],
            &Capabilities::ALL,
            Mode::Compact,
        );
        assert!(
            none.contains("It covers its own windows and settings. "),
            "{none}"
        );
    }

    #[test]
    fn the_instructions_name_copy_on_select_only_where_it_exists_and_the_clipboard_is_on() {
        use toolcrab_platform::{Capability, Support};
        let all = modules(&Settings::default());
        let absent = Capabilities::ALL.with(Capability::SelectionCopy, Support::Absent);
        let mut settings = Settings::default();
        settings.features.insert("clipboard".into(), false);
        let clipboard_off = modules(&settings);
        for mode in [Mode::Compact, Mode::Full] {
            let text = instructions(&all, &Capabilities::ALL, mode);
            assert!(
                text.contains(
                    "Settings → Modules. Clipboard history can also copy on select; only the \
                     user turns that on, in Settings → Selection. "
                ),
                "{mode:?}: {text}"
            );
            assert!(text.chars().count() < 1500, "{}", text.chars().count());

            let without = instructions(&all, &absent, mode);
            assert!(!without.contains("copy on select"), "{mode:?}: {without}");
            assert_eq!(text.replace(COPY_ON_SELECT, ""), without);
            assert_eq!(
                text.chars().take(512).collect::<String>(),
                without.chars().take(512).collect::<String>(),
                "the first 512 characters do not change"
            );

            let off = instructions(&clipboard_off, &Capabilities::ALL, mode);
            assert!(!off.contains("copy on select"), "{mode:?}: {off}");
            assert!(!off.contains("Clipboard history"), "{off}");
        }
        let only_clipboard = instructions(
            &[("clipboard", "Clipboard history", true)],
            &Capabilities::ALL,
            Mode::Compact,
        );
        assert!(only_clipboard.contains(COPY_ON_SELECT), "{only_clipboard}");
        let only_timer = instructions(&[("timer", "Timer", true)], &Capabilities::ALL, Mode::Full);
        assert!(!only_timer.contains("copy on select"), "{only_timer}");
        let nothing_offered = instructions(&all, &Capabilities::NONE, Mode::Full);
        assert!(
            !nothing_offered.contains("copy on select"),
            "{nothing_offered}"
        );
    }

    #[test]
    fn every_command_description_starts_with_a_short_sentence() {
        let specs: Vec<CommandSpec> = crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .chain(crate::settings_commands::app_specs_on(&Capabilities::ALL))
            .collect();
        assert!(specs.len() > 60, "{}", specs.len());
        for spec in &specs {
            let first = first_sentence(&spec.description);
            assert!(first.ends_with('.'), "{}: no sentence end", spec.name);
            let length = first.chars().count();
            assert!(length <= 80, "{}: {length} characters: {first}", spec.name);
        }
    }

    /// A valid 2026-07-28 `params._meta`.
    fn modern_meta() -> Value {
        json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": { "name": "c", "version": "1" },
            "io.modelcontextprotocol/clientCapabilities": {},
        })
    }

    /// The `_meta` of every modern result.
    fn server_meta() -> Value {
        json!({
            "io.modelcontextprotocol/serverInfo": {
                "name": "toolcrab",
                "version": env!("CARGO_PKG_VERSION"),
            },
        })
    }

    /// A request carrying `meta` as its `params._meta`.
    fn with_meta(id: Value, method: &str, mut params: Value, meta: Value) -> Value {
        params["_meta"] = meta;
        request(id, method, params)
    }

    fn modern(id: Value, method: &str, params: Value) -> Value {
        with_meta(id, method, params, modern_meta())
    }

    /// The `server/discover` result for a [`session`].
    fn discover_result() -> Value {
        json!({
            "resultType": "complete",
            "supportedVersions": ["2026-07-28"],
            "capabilities": { "tools": {}, "prompts": {} },
            "instructions": "Test instructions.",
            "ttlMs": 300000,
            "cacheScope": "private",
            "_meta": server_meta(),
        })
    }

    #[test]
    fn a_modern_client_gets_stateless_answers() {
        let specs = specs();
        let backend = FakeBackend::answering("clipboard.list", Ok(json!([])));
        let mut session = session(&specs);
        let mut answer =
            |message: Value| respond(&message.to_string(), &mut session, &backend).unwrap();

        assert_eq!(
            answer(modern(json!(1), "server/discover", json!({}))),
            success(json!(1), discover_result())
        );
        let prompts = answer(modern(json!(8), "prompts/list", json!({})));
        assert_eq!(prompts["result"]["resultType"], "complete");
        assert_eq!(prompts["result"]["prompts"], list_prompts()["prompts"]);
        assert_eq!(
            answer(modern(json!(9), "resources/list", json!({})))["error"]["code"],
            METHOD_NOT_FOUND
        );
        assert_eq!(
            answer(modern(json!(2), "tools/list", json!({}))),
            success(
                json!(2),
                json!({
                    "resultType": "complete",
                    "tools": tools(&specs, SUPPORTED_VERSIONS[0]),
                    "ttlMs": 300000,
                    "cacheScope": "private",
                    "_meta": server_meta(),
                })
            )
        );
        let call = |id: i64, name: &str| {
            modern(
                json!(id),
                "tools/call",
                json!({ "name": name, "arguments": {} }),
            )
        };
        assert_eq!(
            answer(call(3, "clipboard_list")),
            success(
                json!(3),
                json!({
                    "resultType": "complete",
                    "content": [{ "type": "text", "text": "{\n  \"result\": []\n}" }],
                    "structuredContent": { "result": [] },
                    "isError": false,
                    "_meta": server_meta(),
                })
            )
        );
        assert_eq!(
            answer(call(4, "settings_list")),
            success(
                json!(4),
                json!({
                    "resultType": "complete",
                    "content": [{ "type": "text", "text": "toolcrab is not running" }],
                    "isError": true,
                    "_meta": server_meta(),
                })
            )
        );
        assert_eq!(
            answer(call(5, "nope")),
            error(json!(5), INVALID_PARAMS, "Unknown tool: nope")
        );
        let unsupported = json!({
            "io.modelcontextprotocol/protocolVersion": "2099-01-01",
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        assert_eq!(
            answer(with_meta(json!(6), "tools/list", json!({}), unsupported)),
            json!({ "jsonrpc": "2.0", "id": 6, "error": {
                "code": -32022,
                "message": "Unsupported protocol version",
                "data": {
                    "supported": ["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"],
                    "requested": "2099-01-01",
                },
            } })
        );
        let no_capabilities = json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28" });
        assert_eq!(
            answer(with_meta(
                json!(7),
                "tools/list",
                json!({}),
                no_capabilities
            )),
            error(
                json!(7),
                INVALID_PARAMS,
                "request _meta is missing or has malformed required fields: \
                 io.modelcontextprotocol/clientCapabilities"
            )
        );
        for (id, method) in [
            (8, "ping"),
            (9, "initialize"),
            (10, "logging/setLevel"),
            (11, "subscriptions/listen"),
            (12, "no/such/method"),
        ] {
            let response = answer(modern(json!(id), method, json!({})));
            assert_eq!(response["id"], id, "{method}");
            assert_eq!(response["error"]["code"], METHOD_NOT_FOUND, "{method}");
            assert!(response.get("result").is_none(), "{method}");
        }
        let params = json!({ "name": LIST_COMMANDS, "arguments": { "detail": "names" } });
        let listed = ask_compact(modern(json!(13), "tools/call", params), &specs, &backend);
        let list: Value = serde_json::from_str(text_of(&listed["result"])).unwrap();
        assert_eq!(listed["result"]["structuredContent"], list);
    }

    #[test]
    fn a_malformed_modern_meta_is_invalid_params() {
        let meta = |key: &str, value: Value| {
            let mut meta = modern_meta();
            meta[key] = value;
            meta
        };
        for (bad, key) in [
            (meta(VERSION_KEY, json!(20260728)), VERSION_KEY),
            (meta(VERSION_KEY, Value::Null), VERSION_KEY),
            (meta(CAPABILITIES_KEY, json!([])), CAPABILITIES_KEY),
            (meta(CLIENT_INFO_KEY, json!("c 1")), CLIENT_INFO_KEY),
        ] {
            let response = ask(
                with_meta(json!(1), "server/discover", json!({}), bad.clone()),
                &FakeBackend::default(),
            )
            .unwrap();
            assert_eq!(response["error"]["code"], INVALID_PARAMS, "{bad}");
            let message = response["error"]["message"].as_str().unwrap();
            assert!(message.ends_with(key), "{message}");
        }
    }

    #[test]
    fn the_modern_tool_list_is_the_newest_legacy_list_in_one_page() {
        let specs = specs();
        let backend = FakeBackend::default();
        for mode in [Mode::Compact, Mode::Full] {
            let mut session = Session::new(&specs, mode, String::new());
            let mut tools_of = |message: Value| {
                respond(&message.to_string(), &mut session, &backend).unwrap()["result"]["tools"]
                    .clone()
            };
            let legacy = tools_of(request(json!(1), "tools/list", json!({})));
            let modern_tools = tools_of(modern(json!(2), "tools/list", json!({})));
            assert_eq!(modern_tools, legacy, "{mode:?}");
            for tool in legacy.as_array().unwrap() {
                assert!(tool.get("execution").is_none(), "{tool}");
            }
        }
        let paged = ask(
            modern(json!(3), "tools/list", json!({ "cursor": "x" })),
            &backend,
        );
        assert_eq!(error_of(paged), (json!(3), INVALID_PARAMS));
    }

    #[test]
    fn legacy_requests_answer_as_before_around_modern_ones() {
        let specs = specs();
        let backend = FakeBackend::answering("clipboard.list", Ok(json!([])));
        let mut session = session(&specs);
        let mut answer = |message: Value| respond(&message.to_string(), &mut session, &backend);
        let old = "2024-11-05";
        let init = request(json!(0), "initialize", json!({ "protocolVersion": old }));
        assert_eq!(answer(init).unwrap()["result"]["protocolVersion"], old);
        let legacy_list =
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "tools": tools(&specs, old) } });
        assert_eq!(
            answer(request(json!(1), "tools/list", json!({}))),
            Some(legacy_list.clone())
        );

        let modern_list = answer(modern(json!(2), "tools/list", json!({}))).unwrap();
        assert_eq!(
            modern_list["result"]["tools"],
            json!(tools(&specs, SUPPORTED_VERSIONS[0])),
            "not the version initialize agreed"
        );
        assert_eq!(
            answer(modern(json!(3), "server/discover", json!({}))).unwrap()["result"]["supportedVersions"],
            json!(["2026-07-28"])
        );
        let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized",
            "params": { "_meta": modern_meta() } });
        assert_eq!(answer(notification), None);

        assert_eq!(
            answer(request(json!(1), "tools/list", json!({}))),
            Some(legacy_list)
        );
        assert_eq!(
            answer(json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" })),
            Some(json!({ "jsonrpc": "2.0", "id": 4, "result": {} }))
        );
        let called = answer(request(
            json!(5),
            "tools/call",
            json!({ "name": "clipboard_list" }),
        ));
        assert_eq!(
            called.unwrap()["result"],
            json!({ "content": [{ "type": "text", "text": "{\n  \"result\": []\n}" }], "isError": false })
        );
        // Without a claim, `server/discover` is a legacy request; modern clients fall back on it.
        let probe = request(json!(6), "server/discover", json!({}));
        assert_eq!(error_of(answer(probe)), (json!(6), METHOD_NOT_FOUND));
    }

    #[test]
    fn a_legacy_initialize_never_agrees_the_modern_version() {
        let response = ask(
            request(
                json!(1),
                "initialize",
                json!({ "protocolVersion": MODERN_VERSION }),
            ),
            &FakeBackend::default(),
        );
        assert_eq!(
            response.unwrap()["result"]["protocolVersion"],
            SUPPORTED_VERSIONS[0]
        );
    }

    #[test]
    fn the_opencode_probe_gets_a_full_discover_result() {
        let probe = r#"{"jsonrpc":"2.0","id":"server-discover-probe-1","method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"opencode","version":"2.4.0"},"io.modelcontextprotocol/clientCapabilities":{"elicitation":{},"roots":{}}}}}"#;
        let specs = specs();
        let response = respond(probe, &mut session(&specs), &FakeBackend::default());
        assert_eq!(
            response,
            Some(success(json!("server-discover-probe-1"), discover_result()))
        );
    }

    #[test]
    fn the_client_line_has_the_name_and_version_cut_and_without_control_characters() {
        let info = json!({ "name": "claude-code", "version": "1.2.0" });
        assert_eq!(
            client_line(&info, "2025-06-18"),
            "mcp: client claude-code 1.2.0 connected (protocol 2025-06-18)"
        );
        assert_eq!(
            client_line(&Value::Null, "v"),
            "mcp: client ? ? connected (protocol v)"
        );
        let long = json!({ "name": "x".repeat(CLIENT_TEXT_MAX + 1), "version": "a\nb" });
        let line = client_line(&long, "v");
        assert!(
            line.contains(&format!(" {} ab ", "x".repeat(CLIENT_TEXT_MAX))),
            "{line}"
        );
    }

    #[test]
    fn the_call_line_names_known_tools_and_commands_never_the_arguments() {
        let specs = specs();
        let ok = Ok(json!({ "content": [] }));
        let failed = Ok(json!({ "isError": true }));
        let refused: Result<Value, String> = Err("bad".into());
        let full = json!({ "name": "clipboard_list", "arguments": { "query": "my secret" } });
        let line = call_line(&full, &specs, &ok, 7);
        assert_eq!(line, "mcp: clipboard_list ok in 7 ms");
        let compact = json!({ "name": RUN_ACTION, "arguments": { "command": "clipboard.list" } });
        assert_eq!(
            call_line(&compact, &specs, &failed, 0),
            "mcp: run_action clipboard.list failed in 0 ms"
        );
        let typed = json!({ "name": RUN_ACTION, "arguments": { "command": "my secret" } });
        assert_eq!(
            call_line(&typed, &specs, &failed, 1),
            "mcp: run_action failed in 1 ms",
            "an unknown command is not written"
        );
        let unknown = json!({ "name": "my secret tool" });
        assert_eq!(
            call_line(&unknown, &specs, &refused, 2),
            "mcp: an unknown tool refused in 2 ms"
        );
    }
}
