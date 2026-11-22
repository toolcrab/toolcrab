//! `toolcrab mcp`: a minimal MCP server over stdin / stdout (JSON-RPC 2.0, one message per
//! line) for desktop agents without a shell. It offers one tool per feature command and per
//! settings command and runs each call through the same socket as the CLI, marked as coming
//! from an agent (`Caller::Mcp`), so schemas, validation and errors match.
//!
//! Choices:
//! - Requests are served before `initialize` too (lenient: some clients probe `tools/list`),
//!   as for the newest protocol version.
//! - Every tool carries `annotations` derived from its command's `Effect`, and a `title`;
//!   both only for the protocol versions that know them (annotations since 2025-03-26, the
//!   tool's own `title` since 2025-06-18).
//! - A failing tool answers with a tool result with `isError: true` and one actionable text;
//!   JSON-RPC errors are only for malformed requests and unknown tools (MCP 2025-11-25,
//!   "Tools → Error Handling").
//! - Batches (JSON arrays) are refused with -32600; newer MCP revisions dropped them.
//! - stdout carries only protocol messages; diagnostics go to stderr.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Settings};
use toolcrab_ipc::lines::{Line, read_line, skip_rest_of_line};
use toolcrab_platform::Capabilities;

/// Protocol revisions this server can answer with, newest first.
pub const SUPPORTED_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Longest accepted message line, in bytes (1 MiB).
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Larger stored images are not embedded in a tool result; the result keeps the path.
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// The first protocol version with tool annotations, and the first with a tool `title`.
const ANNOTATIONS_SINCE: &str = "2025-03-26";
const TITLE_SINCE: &str = "2025-06-18";

/// What an agent gets when the app does not answer on its socket. It must not start the app.
pub const NOT_RUNNING: &str = "Toolcrab is not running, so this tool cannot reach it. Ask the \
    user to start the Toolcrab app, then try again. Do not start it yourself.";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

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

/// The real backend: the IPC socket of the running app and the local file system.
struct SocketBackend;

impl Backend for SocketBackend {
    fn run(&self, command: Command) -> Result<Value, String> {
        let endpoint = crate::ipc::endpoint().map_err(|error| unreachable_app(&error))?;
        let response = match toolcrab_ipc::send(&endpoint, &agent_request(command)) {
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
         the user to check that the Toolcrab app is running and responds."
    )
}

/// The text an agent gets for an error answer of the app (`code` as in the IPC protocol):
/// the app's message, plus the next step where the message does not say it.
pub fn agent_error(code: &str, message: &str) -> String {
    let message = message.trim_end_matches('.');
    match code {
        "invalid_args" => format!(
            "{message}. Check the arguments against this tool's input schema and call it again."
        ),
        "unknown_feature" | "unknown_command" => format!(
            "{message}. The running Toolcrab app does not have this tool; it may be an older \
             version. Ask the user to update or restart Toolcrab."
        ),
        // The message says whether the command ran, so a retry could do it twice.
        "unavailable" => {
            format!("{message}. If it keeps happening, ask the user to check the Toolcrab app.")
        }
        _ => format!("{message}."),
    }
}

/// The socket request for `command`, marked as coming from an agent.
fn agent_request(command: Command) -> toolcrab_ipc::Request {
    let mut request = toolcrab_ipc::Request::new(&command.name, command.args);
    request.caller = toolcrab_core::Caller::Mcp;
    request
}

/// Runs the server until stdin ends. Returns the exit code.
pub fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("toolcrab: `toolcrab mcp` takes no arguments");
        return crate::cli::EXIT_USAGE;
    }
    let settings = config().unwrap_or_default();
    let specs = tool_specs(&settings);
    let mut session = Session::new(&specs, instructions(&modules(&settings)));
    match serve(
        io::stdin().lock(),
        io::stdout().lock(),
        &mut session,
        &SocketBackend,
    ) {
        Ok(()) => crate::cli::EXIT_OK,
        Err(error) => {
            eprintln!("toolcrab mcp: {error}");
            crate::cli::EXIT_COMMAND_ERROR
        }
    }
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

/// The config file, read once at the start; `None` when it cannot be read.
fn config() -> Option<Settings> {
    let dirs = toolcrab_platform::app_dirs().ok()?;
    Settings::load(&dirs.config.join("config.toml")).ok()
}

/// `(name, on)` of every feature that offers agents a tool, in the app's order. The island
/// (no tools) is left out, so the notch, which only the app can see, does not matter.
fn modules(settings: &Settings) -> Vec<(&'static str, bool)> {
    modules_offered(settings, &toolcrab_platform::capabilities())
}

/// `modules` where the session offers `capabilities`.
fn modules_offered(settings: &Settings, capabilities: &Capabilities) -> Vec<(&'static str, bool)> {
    crate::all_features()
        .features
        .iter()
        .filter(|feature| capabilities.offers(feature.needs()) && !feature.commands().is_empty())
        .map(|feature| {
            let on = crate::island::feature_enabled(settings, feature.id(), false);
            (feature.name(), on)
        })
        .collect()
}

/// The `instructions` of `initialize`: a short map of the app for an agent (under 1200
/// bytes), naming the modules that are on (`modules`: name and on / off).
pub fn instructions(modules: &[(&str, bool)]) -> String {
    let on: Vec<&str> = modules
        .iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect();
    let on = if on.is_empty() {
        "none".to_string()
    } else {
        on.join(", ")
    };
    format!(
        "Toolcrab is a macOS menu-bar app with small everyday tools; these tools act in the \
         running app on the user's Mac. Modules on: {on}. The user turns modules on and off in \
         Settings → Modules. Tool names are the command names with _ for the dot \
         (clipboard.list is clipboard_list). Call settings_list to see every option and its \
         allowed values, or toolcrab_capabilities for everything at once. By default agents \
         cannot change privacy settings, read likely passwords in full or stop processes; \
         only the user can allow these, in Toolcrab's Settings. The user can see what you \
         change and each password you read in full. Never ask the user for a password. If a tool says Toolcrab is not running, \
         ask the user to start it."
    )
}

/// One server run: its tools, the `instructions` for `initialize`, and the protocol version
/// agreed there (the newest until then).
pub struct Session<'a> {
    specs: &'a [CommandSpec],
    instructions: String,
    version: &'static str,
}

impl<'a> Session<'a> {
    pub fn new(specs: &'a [CommandSpec], instructions: String) -> Self {
        Self {
            specs,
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
    Some(match method {
        "initialize" => success(id, initialize(&params, session)),
        "ping" => success(id, json!({})),
        "tools/list" => success(
            id,
            json!({ "tools": tools(session.specs, session.version) }),
        ),
        "tools/call" => match call(&params, session.specs, backend) {
            Ok(result) => success(id, result),
            Err(message) => error(id, INVALID_PARAMS, message),
        },
        other => error(id, METHOD_NOT_FOUND, format!("unknown method `{other}`")),
    })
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
    json!({
        "protocolVersion": session.version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "toolcrab", "version": env!("CARGO_PKG_VERSION") },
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
    let (read_only, destructive, idempotent) = spec.effect.hints();
    json!({
        "title": title(&spec.name),
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": spec.open_world(),
    })
}

/// The tool list for protocol `version`.
fn tools(specs: &[CommandSpec], version: &str) -> Vec<Value> {
    specs
        .iter()
        .map(|spec| {
            let mut schema = spec.params.clone();
            if let Some(schema) = schema.as_object_mut() {
                // Hints for the CLI, the annotations and the agent log; not for the agent.
                schema.remove("x-positional");
                schema.remove("x-open-world");
                schema.remove("x-private-flag");
            }
            let mut tool = json!({
                "name": tool_name(&spec.name),
                "description": spec.description,
                "inputSchema": schema,
            });
            if version >= TITLE_SINCE {
                tool["title"] = json!(title(&spec.name));
            }
            if version >= ANNOTATIONS_SINCE {
                tool["annotations"] = annotations(spec);
            }
            tool
        })
        .collect()
}

/// A `tools/call`. `Err` is a protocol-level problem with the params (including an unknown
/// tool); command failures come back as `Ok` results with `isError: true`.
fn call(params: &Value, specs: &[CommandSpec], backend: &dyn Backend) -> Result<Value, String> {
    let Some(name) = params["name"].as_str() else {
        return Err("`name` must be a string".into());
    };
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(arguments @ Value::Object(_)) => arguments.clone(),
        Some(_) => return Err("`arguments` must be an object".into()),
    };
    let Some(spec) = specs.iter().find(|spec| tool_name(&spec.name) == name) else {
        return Err(format!("Unknown tool: {name}"));
    };
    let answer = backend
        .run(Command::new(&spec.name, arguments))
        .and_then(|first| {
            crate::poll::follow(
                first,
                &mut |command| backend.run(command),
                &mut |every| backend.wait(every),
                || {
                    "Toolcrab gave no final answer within 2 minutes; the action may still finish \
                     in the app. Check its state with the matching list or status tool before \
                     trying again."
                        .to_string()
                },
            )
        });
    Ok(match answer {
        Ok(result) => tool_result(result, backend),
        Err(message) => tool_error(message),
    })
}

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// The result as pretty JSON text. An image result also gets the PNG itself, because a
/// desktop agent cannot open the path; when that is not possible a `note` says why. Only a
/// file inside the clipboard images dir is read, whatever else a result names.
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
    let text = serde_json::to_string_pretty(&result).expect("plain JSON");
    let mut content = vec![json!({ "type": "text", "text": text })];
    if let Some(data) = image {
        content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
    }
    json!({ "content": content, "isError": false })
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
    fn modules(settings: &Settings) -> Vec<(&'static str, bool)> {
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
                            capabilities.offers(crate::features::needs(feature)),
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
        assert!(no_source.contains(&"clipboard.list".to_string()));
        assert_eq!(no_source.len(), all.len() - 2);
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
                .map(|(name, _)| *name)
                .collect::<Vec<_>>(),
            modules(&settings)
                .iter()
                .map(|(name, _)| *name)
                .filter(|name| *name == "Timer")
                .collect::<Vec<_>>()
        );
        let linux_like = Capabilities::NONE
            .with(Capability::Tray, Support::Available)
            .with(Capability::Homebrew, Support::Available);
        let tray_only = names(&linux_like);
        assert_eq!(
            tray_only.len(),
            26,
            "a session with only the tray (Linux today): {tray_only:?}"
        );
        assert!(
            tray_only.iter().all(|name| {
                [
                    "homebrew.",
                    "timer.",
                    "settings.",
                    "toolcrab.",
                    "popover.",
                    "window.",
                    "attention.",
                    "widgets.",
                    "agents.",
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
    use toolcrab_core::Effect;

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
        Session::new(specs, "Test instructions.".into())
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
    fn initialize_reports_tools_capability_and_server_info() {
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
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "toolcrab", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Test instructions.",
                },
            })
        );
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
        assert_eq!((off.len(), on.len()), (68, 69));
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
        let request = agent_request(Command::new("settings.set", json!({ "key": "theme" })));
        assert_eq!(request.caller, toolcrab_core::Caller::Mcp);
        assert_eq!(request.command, "settings.set");
        assert_eq!(request.args, json!({ "key": "theme" }));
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
            68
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
                "audio_list",
                "audio_set",
                "audio_balance",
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
                "timer_start",
                "timer_list",
                "timer_pause",
                "timer_resume",
                "timer_add",
                "timer_restart",
                "timer_cancel",
                "timer_dismiss",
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
                "window_open",
                "window_close",
                "attention_list",
                "widgets_list",
                "widgets_add",
                "widgets_remove",
                "widgets_move",
                "widgets_wide",
                "agents_log",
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
        let parsed: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed, json!([{ "index": 1, "preview": "日本 👋" }]));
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
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["path"], json!(images.images.join("a.png")));
        assert!(text.get("note").is_none());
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

        let over = call_tool(
            "clipboard_get",
            json!({ "entry": "1" }),
            &image_backend(&images, MAX_IMAGE_BYTES + 1),
        );
        let content = over["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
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
    const EFFECTS: [(&str, Effect); 69] = {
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
            ("audio_list", ReadOnly),
            ("audio_set", Idempotent),
            ("audio_balance", Idempotent),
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
            ("timer_start", Changes),
            ("timer_list", ReadOnly),
            ("timer_pause", Idempotent),
            ("timer_resume", Idempotent),
            ("timer_add", Changes),
            ("timer_restart", Changes),
            ("timer_cancel", Destructive),
            ("timer_dismiss", Destructive),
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
            ("window_open", Idempotent),
            ("window_close", Idempotent),
            ("attention_list", ReadOnly),
            ("widgets_list", ReadOnly),
            ("widgets_add", Idempotent),
            ("widgets_remove", Idempotent),
            ("widgets_move", Idempotent),
            ("widgets_wide", Idempotent),
            ("agents_log", ReadOnly),
        ]
    };

    /// The tools that may reach outside this Mac: Homebrew's reads may download its index.
    const OPEN_WORLD: [&str; 2] = ["homebrew_outdated", "homebrew_refresh"];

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
        let names: Vec<&str> = all.iter().map(|(name, _)| *name).collect();
        assert!(
            names.contains(&"Clipboard history") && names.contains(&"Homebrew"),
            "{names:?}"
        );
        assert!(!names.contains(&"Island"), "the island offers no tool");
        assert!(
            all.iter().all(|(_, on)| *on),
            "every feature is on by default"
        );
        let text = instructions(&all);
        assert_eq!(modules_on(&text), names);
        assert!(text.len() < 1200, "{} bytes", text.len());

        let mut settings = Settings::default();
        settings.features.insert("clipboard".into(), false);
        settings.features.insert("homebrew".into(), false);
        let some = modules(&settings);
        let text = instructions(&some);
        let shown = modules_on(&text);
        for (name, on) in &some {
            assert_eq!(shown.contains(&name.to_string()), *on, "{name}");
        }
        assert!(!text.contains("Clipboard history") && !text.contains("Homebrew"));

        let none: Vec<(&str, bool)> = names.iter().map(|name| (*name, false)).collect();
        assert_eq!(modules_on(&instructions(&none)), ["none"]);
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
}
