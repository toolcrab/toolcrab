//! `toolcrab mcp`: a minimal MCP server over stdin / stdout (JSON-RPC 2.0, one message per
//! line) for desktop agents without a shell. It offers one tool per feature command and per
//! settings command and runs each call through the same socket as the CLI, marked as coming
//! from an agent (`Caller::Mcp`), so schemas, validation and errors match.
//!
//! Choices:
//! - Requests are served before `initialize` too (lenient: some clients probe `tools/list`).
//! - Batches (JSON arrays) are refused with -32600; newer MCP revisions dropped them.
//! - stdout carries only protocol messages; diagnostics go to stderr.

use std::io::{self, BufRead, Write};
use std::path::Path;

use base64::Engine;
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec};
use toolcrab_ipc::lines::{Line, read_line, skip_rest_of_line};

/// Protocol revisions this server can answer with, newest first.
pub const SUPPORTED_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Longest accepted message line, in bytes (1 MiB).
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Larger stored images are not embedded in a tool result; the result keeps the path.
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// What the protocol handling needs from the outside world.
pub trait Backend {
    /// Runs a command in the app. `Err` carries the message shown to the agent.
    fn run(&self, command: Command) -> Result<Value, String>;
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>>;

    /// Waits between two asks of a pending command (see `poll`).
    fn wait(&self, every: std::time::Duration) {
        std::thread::sleep(every);
    }
}

/// The real backend: the IPC socket of the running app and the local file system.
struct SocketBackend;

impl Backend for SocketBackend {
    fn run(&self, command: Command) -> Result<Value, String> {
        let socket = crate::ipc::socket_path().map_err(|error| format!("{error:#}"))?;
        let response = toolcrab_ipc::send(&socket, &agent_request(command))
            .map_err(|error| format!("{error:#}"))?;
        if response.ok {
            return Ok(response.result.unwrap_or(Value::Null));
        }
        Err(response.error.map_or_else(
            || "toolcrab answered with an error but no message".into(),
            |e| e.message,
        ))
    }

    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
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
    let specs = tool_specs(agents_may_stop());
    match serve(
        io::stdin().lock(),
        io::stdout().lock(),
        &specs,
        &SocketBackend,
    ) {
        Ok(()) => crate::cli::EXIT_OK,
        Err(error) => {
            eprintln!("toolcrab mcp: {error}");
            crate::cli::EXIT_COMMAND_ERROR
        }
    }
}

/// Command specs of every feature and the settings commands, whether or not the app runs:
/// tools are known up front. `processes.stop` is among them only when `agent_stop`
/// (`[processes] agent_stop`).
fn tool_specs(agent_stop: bool) -> Vec<CommandSpec> {
    crate::all_features()
        .features
        .iter()
        .flat_map(|feature| feature.commands())
        .chain(crate::settings_commands::specs())
        .filter(|spec| agent_stop || spec.name != toolcrab_processes::STOP)
        .collect()
}

/// `[processes] agent_stop` in the config file; false when it cannot be read.
fn agents_may_stop() -> bool {
    let Ok(dir) = toolcrab_platform::app_data_dir() else {
        return false;
    };
    toolcrab_core::Settings::load(&dir.join("config.toml"))
        .and_then(|settings| {
            settings.section::<toolcrab_processes::ProcessesSettings>(toolcrab_processes::ID)
        })
        .is_ok_and(|settings| settings.agent_stop)
}

/// Reads messages from `input` until it ends and writes one line per response to `output`.
/// Blank lines are skipped; a `\r` before the newline is ignored.
pub fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    specs: &[CommandSpec],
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
                Ok(line) => respond(line.trim_end_matches('\r'), specs, backend),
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
pub fn respond(line: &str, specs: &[CommandSpec], backend: &dyn Backend) -> Option<Value> {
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
        "initialize" => success(id, initialize(&params)),
        "ping" => success(id, json!({})),
        "tools/list" => success(id, json!({ "tools": tools(specs) })),
        "tools/call" => match call(&params, specs, backend) {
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

/// Answers with the client's protocol version when supported, else with the newest one.
fn initialize(params: &Value) -> Value {
    let asked = params["protocolVersion"].as_str();
    let version = SUPPORTED_VERSIONS
        .into_iter()
        .find(|version| Some(*version) == asked)
        .unwrap_or(SUPPORTED_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "toolcrab", "version": env!("CARGO_PKG_VERSION") },
    })
}

/// `clipboard.list` → `clipboard_list` (some clients refuse dots in tool names).
fn tool_name(command: &str) -> String {
    command.replace('.', "_")
}

fn tools(specs: &[CommandSpec]) -> Vec<Value> {
    specs
        .iter()
        .map(|spec| {
            let mut schema = spec.params.clone();
            if let Some(schema) = schema.as_object_mut() {
                // CLI-only hint; not part of the schema an agent needs.
                schema.remove("x-positional");
            }
            json!({ "name": tool_name(&spec.name), "description": spec.description, "inputSchema": schema })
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
                || "no answer in time; the command may still finish in the app".to_string(),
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
/// desktop agent cannot open the path; when that is not possible a `note` says why.
fn tool_result(mut result: Value, backend: &dyn Backend) -> Value {
    let image_path = (result["type"] == "image")
        .then(|| result["path"].as_str().map(str::to_string))
        .flatten();
    let mut image = None;
    if let Some(path) = image_path {
        match backend.read_file(Path::new(&path)) {
            Ok(png) if png.len() <= MAX_IMAGE_BYTES => {
                image = Some(base64::engine::general_purpose::STANDARD.encode(png));
            }
            Ok(png) => {
                result["note"] = json!(format!(
                    "image not embedded: {} bytes is over the {MAX_IMAGE_BYTES}-byte limit; read it from `path`",
                    png.len()
                ));
            }
            Err(problem) => {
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
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::PathBuf;

    /// Answers commands from a table and records every command it ran.
    #[derive(Default)]
    struct FakeBackend {
        results: HashMap<String, Result<Value, String>>,
        files: HashMap<PathBuf, Vec<u8>>,
        ran: RefCell<Vec<Command>>,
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
    }

    /// The real feature specs, as `toolcrab mcp` sees them.
    fn specs() -> Vec<CommandSpec> {
        tool_specs(false)
    }

    fn ask(message: Value, backend: &FakeBackend) -> Option<Value> {
        respond(&message.to_string(), &specs(), backend)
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

    #[test]
    fn the_stop_tool_is_offered_only_with_the_agent_switch_on() {
        let names = |agent_stop: bool| -> Vec<String> {
            tool_specs(agent_stop)
                .iter()
                .map(|spec| tool_name(&spec.name))
                .collect()
        };
        let off = names(false);
        let on = names(true);
        assert_eq!((off.len(), on.len()), (52, 53));
        assert!(off.contains(&"processes_list".into()) && off.contains(&"processes_ports".into()));
        assert!(!off.contains(&"processes_stop".into()));
        assert!(on.contains(&"processes_stop".into()));
        let stop = tool_specs(true)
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
    fn the_settings_tools_take_text_values() {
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
        assert_eq!(set["inputSchema"]["properties"]["value"]["type"], "string");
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
            52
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
                error_of(respond(line, &specs(), &FakeBackend::default())),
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
                error_of(respond(line, &specs(), &FakeBackend::default())),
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
            ]
        );
        assert!(
            tools
                .iter()
                .all(|tool| tool["inputSchema"].get("x-positional").is_none())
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

    fn image_backend(size: usize) -> FakeBackend {
        let mut backend = FakeBackend::answering(
            "clipboard.get",
            Ok(json!({ "type": "image", "path": "/img/a.png", "width": 1, "height": 1 })),
        );
        backend.files.insert("/img/a.png".into(), vec![7; size]);
        backend
    }

    #[test]
    fn image_result_embeds_the_png() {
        let result = call_tool("clipboard_get", json!({ "entry": "1" }), &image_backend(10));
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        let data = base64::engine::general_purpose::STANDARD
            .decode(content[1]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(data, vec![7; 10]);
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["path"], "/img/a.png");
        assert!(text.get("note").is_none());
    }

    #[test]
    fn image_at_the_limit_is_embedded_one_byte_over_is_not() {
        let at = call_tool(
            "clipboard_get",
            json!({ "entry": "1" }),
            &image_backend(MAX_IMAGE_BYTES),
        );
        assert_eq!(at["content"].as_array().unwrap().len(), 2);

        let over = call_tool(
            "clipboard_get",
            json!({ "entry": "1" }),
            &image_backend(MAX_IMAGE_BYTES + 1),
        );
        let content = over["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["path"], "/img/a.png");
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
    fn missing_image_file_keeps_the_path_with_a_note() {
        let backend = FakeBackend::answering(
            "clipboard.get",
            Ok(json!({ "type": "image", "path": "/gone.png", "width": null, "height": null })),
        );
        let result = call_tool("clipboard_get", json!({ "entry": "1" }), &backend);
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["path"], "/gone.png");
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
        serve(input, &mut output, &specs(), backend).unwrap();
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
}
