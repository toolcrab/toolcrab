//! The wire format: one JSON object per line, UTF-8.
//!
//! Request: `{ "version": 1, "command": "clipboard.list", "args": { ... }, "caller": "cli" }`
//! (`args` and `caller` may be left out; `caller` is `"cli"` or `"mcp"`, absent means `"cli"`,
//! so clients older than the field count as the CLI). An agent's request may add
//! `"agent": "<label>"` (`toolcrab mcp --agent`); absent means an unnamed agent. Unknown fields
//! are ignored, so an older app takes a request with `agent` as before. Response:
//! `{ "version": 1, "ok": true, "result": ... }` or
//! `{ "version": 1, "ok": false, "error": { "code": "...", "message": "..." } }`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toolcrab_core::{AgentLabel, Caller, CallerId, Command, CommandError};

/// Protocol version spoken by this build. A request with another version is refused.
pub const VERSION: u32 = 1;

/// Longest accepted request line, in bytes without the newline (1 MiB).
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Error codes added by the IPC layer, next to the command codes of `toolcrab_core::ErrorCode`.
pub mod codes {
    /// The line is not a valid request object.
    pub const BAD_REQUEST: &str = "bad_request";
    /// The request speaks another protocol version.
    pub const VERSION_MISMATCH: &str = "version_mismatch";
    /// The line is longer than `MAX_REQUEST_BYTES`.
    pub const REQUEST_TOO_LARGE: &str = "request_too_large";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    pub command: String,
    #[serde(default = "empty_object")]
    pub args: Value,
    /// Who sends it; `toolcrab mcp` sets `Caller::Mcp`. Believed only from toolcrab's own program,
    /// see `Caller`.
    #[serde(default)]
    pub caller: Caller,
    /// The label of the agent an MCP session serves; cut to `AgentLabel`'s form on arrival.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

fn empty_object() -> Value {
    json!({})
}

impl Request {
    /// A request of the current version from the CLI.
    pub fn new(command: &str, args: Value) -> Self {
        Self {
            version: VERSION,
            command: command.to_string(),
            args,
            caller: Caller::Cli,
            agent: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

impl Response {
    pub fn success(result: Value) -> Self {
        Self {
            version: VERSION,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(code: &str, message: impl Into<String>) -> Self {
        Self {
            version: VERSION,
            ok: false,
            result: None,
            error: Some(ErrorBody {
                code: code.to_string(),
                message: message.into(),
            }),
        }
    }
}

/// Turns one request line into a response, calling `handler` for a valid request.
pub fn answer(
    line: &[u8],
    handler: &dyn Fn(Command, CallerId) -> Result<Value, CommandError>,
) -> Response {
    let value: Value = match serde_json::from_slice(line) {
        Ok(value) => value,
        Err(error) => {
            return Response::failure(codes::BAD_REQUEST, format!("invalid JSON: {error}"));
        }
    };
    let Some(object) = value.as_object() else {
        return Response::failure(codes::BAD_REQUEST, "the request must be a JSON object");
    };
    // The version is checked before anything else, so a client of another version gets this
    // clear message instead of a confusing one about some field.
    match object.get("version").and_then(Value::as_u64) {
        Some(version) if version == u64::from(VERSION) => {}
        Some(version) => {
            return Response::failure(
                codes::VERSION_MISMATCH,
                format!(
                    "protocol version {version} is not supported, this app speaks version \
                     {VERSION}; use a CLI and an app from the same toolcrab build"
                ),
            );
        }
        None => {
            return Response::failure(codes::BAD_REQUEST, "missing or invalid `version` field");
        }
    }
    let request: Request = match serde_json::from_value(value) {
        Ok(request) => request,
        Err(error) => {
            return Response::failure(codes::BAD_REQUEST, format!("invalid request: {error}"));
        }
    };
    let command = Command {
        name: request.command,
        args: request.args,
    };
    let agent = match request.caller {
        Caller::Mcp => request.agent.as_deref().and_then(AgentLabel::new),
        Caller::Cli => None,
    };
    let caller = CallerId {
        kind: request.caller,
        agent,
    };
    match handler(command, caller) {
        Ok(result) => Response::success(result),
        Err(error) => Response::failure(error.code.as_str(), error.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::ErrorCode;

    fn echo(command: Command, caller: CallerId) -> Result<Value, CommandError> {
        if command.name == "fail" {
            return Err(CommandError::new(ErrorCode::Failed, "it failed"));
        }
        if command.name == "caller" {
            return Ok(json!(caller.kind));
        }
        if command.name == "agent" {
            return Ok(json!(caller.agent.as_ref().map(AgentLabel::as_str)));
        }
        Ok(json!({ "name": command.name, "args": command.args }))
    }

    fn answer_text(line: &str) -> Response {
        answer(line.as_bytes(), &echo)
    }

    fn error_code(response: &Response) -> &str {
        &response.error.as_ref().expect("an error response").code
    }

    #[test]
    fn valid_request_reaches_the_handler() {
        let response = answer_text(r#"{"version":1,"command":"a.b","args":{"x":"ü"}}"#);
        assert_eq!(
            response,
            Response::success(json!({ "name": "a.b", "args": { "x": "ü" } }))
        );
    }

    #[test]
    fn missing_args_become_an_empty_object() {
        let response = answer_text(r#"{"version":1,"command":"a.b"}"#);
        assert_eq!(response.result.unwrap()["args"], json!({}));
    }

    #[test]
    fn the_caller_is_passed_on_and_an_absent_one_is_the_cli() {
        let caller = |line: &str| answer_text(line).result;
        assert_eq!(
            caller(r#"{"version":1,"command":"caller"}"#),
            Some(json!("cli"))
        );
        assert_eq!(
            caller(r#"{"version":1,"command":"caller","caller":"cli"}"#),
            Some(json!("cli"))
        );
        assert_eq!(
            caller(r#"{"version":1,"command":"caller","caller":"mcp"}"#),
            Some(json!("mcp"))
        );
    }

    #[test]
    fn an_unknown_or_mistyped_caller_is_a_bad_request() {
        for caller in [r#""MCP""#, r#""agent""#, r#""""#, "1", "null", "true"] {
            let line = format!(r#"{{"version":1,"command":"caller","caller":{caller}}}"#);
            assert_eq!(
                error_code(&answer_text(&line)),
                codes::BAD_REQUEST,
                "{caller}"
            );
        }
    }

    #[test]
    fn an_agent_label_is_passed_on_cut_and_only_for_an_agent() {
        let agent = |line: &str| answer_text(line).result;
        let mcp = r#"{"version":1,"command":"agent","caller":"mcp""#;
        assert_eq!(agent(&format!("{mcp}}}")), Some(Value::Null));
        assert_eq!(
            agent(&format!(r#"{mcp},"agent":"codex"}}"#)),
            Some(json!("codex"))
        );
        assert_eq!(
            agent(&format!(r#"{mcp},"agent":"new agent/9"}}"#)),
            Some(json!("newagent9"))
        );
        assert_eq!(
            agent(&format!(r#"{mcp},"agent":"..."}}"#)),
            Some(Value::Null)
        );
        assert_eq!(
            agent(r#"{"version":1,"command":"agent","agent":"codex"}"#),
            Some(Value::Null)
        );
        let line = format!(r#"{mcp},"agent":7}}"#);
        assert_eq!(error_code(&answer_text(&line)), codes::BAD_REQUEST);
    }

    /// The request as apps before the `agent` field read it.
    #[derive(Debug, Deserialize)]
    struct OldRequest {
        command: String,
        #[serde(default)]
        caller: Caller,
    }

    #[test]
    fn old_and_new_peers_understand_each_other() {
        let mut request = Request::new("a.b", json!({}));
        request.caller = Caller::Mcp;
        request.agent = Some("codex".into());
        let old: OldRequest = serde_json::from_value(serde_json::to_value(&request).unwrap())
            .expect("an older app ignores the label");
        assert_eq!((old.command.as_str(), old.caller), ("a.b", Caller::Mcp));
        let from_old_shim = r#"{"version":1,"command":"caller","args":{},"caller":"mcp"}"#;
        assert_eq!(answer_text(from_old_shim).result, Some(json!("mcp")));
    }

    #[test]
    fn a_request_serializes_with_its_caller_and_new_requests_come_from_the_cli() {
        let mut request = Request::new("a.b", json!({}));
        assert_eq!(request.caller, Caller::Cli);
        request.caller = Caller::Mcp;
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "version": 1, "command": "a.b", "args": {}, "caller": "mcp" })
        );
    }

    #[test]
    fn non_object_args_are_passed_on_for_the_registry_to_reject() {
        let response = answer_text(r#"{"version":1,"command":"a.b","args":[1]}"#);
        assert_eq!(response.result.unwrap()["args"], json!([1]));
    }

    #[test]
    fn handler_error_keeps_code_and_message() {
        let response = answer_text(r#"{"version":1,"command":"fail"}"#);
        assert_eq!(response, Response::failure("failed", "it failed"));
    }

    #[test]
    fn other_versions_get_a_version_mismatch() {
        for version in ["0", "2", "999"] {
            let response = answer_text(&format!(r#"{{"version":{version},"command":"x"}}"#));
            assert_eq!(error_code(&response), codes::VERSION_MISMATCH, "{version}");
            let message = &response.error.unwrap().message;
            assert!(
                message.contains(&format!("version {version} is not supported")),
                "{message}"
            );
        }
    }

    #[test]
    fn version_mismatch_wins_over_other_problems() {
        let response = answer_text(r#"{"version":2,"cmd":42}"#);
        assert_eq!(error_code(&response), codes::VERSION_MISMATCH);
    }

    #[test]
    fn missing_or_invalid_version_is_a_bad_request() {
        for line in [
            r#"{"command":"x"}"#,
            r#"{"version":"1","command":"x"}"#,
            r#"{"version":-1,"command":"x"}"#,
            r#"{"version":1.5,"command":"x"}"#,
            r#"{"version":null,"command":"x"}"#,
        ] {
            assert_eq!(error_code(&answer_text(line)), codes::BAD_REQUEST, "{line}");
        }
    }

    #[test]
    fn malformed_json_is_a_bad_request() {
        for line in [
            "",
            "{",
            "not json",
            r#"{"version":1,"command":"x""#,
            "\u{feff}{}",
        ] {
            let response = answer_text(line);
            assert_eq!(error_code(&response), codes::BAD_REQUEST, "{line:?}");
            assert!(response.error.unwrap().message.starts_with("invalid JSON"));
        }
    }

    #[test]
    fn non_object_json_is_a_bad_request() {
        for line in ["[]", "1", "\"x\"", "null"] {
            assert_eq!(
                answer_text(line),
                Response::failure(codes::BAD_REQUEST, "the request must be a JSON object"),
                "{line}"
            );
        }
    }

    #[test]
    fn missing_or_wrong_command_is_a_bad_request() {
        for line in [r#"{"version":1}"#, r#"{"version":1,"command":7}"#] {
            let response = answer_text(line);
            assert_eq!(error_code(&response), codes::BAD_REQUEST, "{line}");
            assert!(
                response
                    .error
                    .unwrap()
                    .message
                    .starts_with("invalid request")
            );
        }
    }

    #[test]
    fn invalid_utf8_is_a_bad_request() {
        let response = answer(b"{\"version\":1,\"command\":\"\xff\"}", &echo);
        assert_eq!(error_code(&response), codes::BAD_REQUEST);
    }

    #[test]
    fn responses_serialize_without_empty_fields() {
        assert_eq!(
            serde_json::to_value(Response::success(json!([1]))).unwrap(),
            json!({ "version": 1, "ok": true, "result": [1] })
        );
        assert_eq!(
            serde_json::to_value(Response::failure("c", "m")).unwrap(),
            json!({ "version": 1, "ok": false, "error": { "code": "c", "message": "m" } })
        );
    }
}
