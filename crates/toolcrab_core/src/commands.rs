//! Named commands that features offer to the CLI and to agents, and the argument check that
//! runs before a feature sees a command.
//!
//! A command's `params` is a small subset of JSON Schema:
//!
//! ```json
//! {
//!   "type": "object",
//!   "properties": {
//!     "entry": { "type": "string", "description": "Index or id" },
//!     "limit": { "type": "integer", "minimum": 1, "maximum": 1000 },
//!     "type":  { "type": "string", "enum": ["text", "image"] },
//!     "all":   { "type": "boolean" }
//!   },
//!   "required": ["entry"],
//!   "x-positional": ["entry"]
//! }
//! ```
//!
//! Supported per property: `type` (`string`, `integer`, `boolean`), `description`, `enum`
//! (strings), `minimum` / `maximum` (integers). A property without `type` takes any JSON value; its
//! description says which shapes, and the command checks them (the CLI sends it as text).
//! `x-positional` lists the properties the CLI takes as positional words, in order; other tools
//! ignore it. `"x-open-world": true` on the top level says the command may reach outside this
//! computer (MCP's `openWorldHint`). `"x-private-flag": "<property>"` on the top level says a
//! successful call with that boolean property `true` reads something private (the app logs an
//! agent's such read). Any other keyword is ignored.
//!
//! What the app does around a call is declared on the spec too, in [`Rules`] (not sent over the
//! socket).

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Settings;

/// Describes one command: its full name (`<feature id>.<command>`, e.g. `clipboard.list`), a
/// one-line description, the parameter schema described in this module's docs and what it does to
/// the user's computer and data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub params: Value,
    /// Absent in a spec from an older app: then the most careful class, `Destructive`.
    #[serde(default)]
    pub effect: Effect,
    /// Only the app that declares the command knows them; a spec read from the socket has none.
    #[serde(skip)]
    pub rules: Rules,
}

/// What the app does around a call of a command, declared next to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
    /// What an agent log row may show of the arguments; `None` (not declared) reads as
    /// [`LogArgs::Safe`].
    pub log: Option<LogArgs>,
    /// The switches an agent's call needs, checked in order.
    pub gates: Vec<Gate>,
    /// Before the call the app closes its panels and waits this long, so the command sees the
    /// screen without them (the color loupe).
    pub clear_screen: Option<Duration>,
    /// The capability the command needs beyond its feature's; where the session lacks it, the
    /// command is not offered.
    pub needs: Option<toolcrab_platform::Capability>,
    /// Its answer carries what the user copied or dictated (the clipboard history's entries), or
    /// it puts that on the clipboard, so an agent needs its own clipboard-reads permission.
    pub reads_content: bool,
    /// A call that gives this property reads like `reads_content` (a search whose answer quotes
    /// what the user wrote); [`CommandSpec::reads_content_in`].
    pub reads_content_with: Option<&'static str>,
    /// Only the user runs it (the CLI): it is left out of agents' tool lists, and the app refuses
    /// an agent's call.
    pub user_only: bool,
    /// A call that gives this property this value is run only by the user, as `user_only`; the
    /// command stays offered to agents.
    pub user_only_with: Option<(&'static str, &'static str)>,
}

/// What an agent log row shows of a call's arguments, cut short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogArgs {
    /// Flags, numbers and words of the schema's `enum`; no free text, list or object.
    Safe,
    /// Every argument but null.
    All,
    /// No argument: the command's name alone.
    Nothing,
    /// The setting the `key` property names, and the `value` property only for an
    /// [`Protection::Open`](crate::setting::Protection::Open) setting; nothing else.
    Setting {
        key: &'static str,
        value: Option<&'static str>,
    },
}

/// A switch the user turns on before an agent may make a call; the CLI never needs one.
#[derive(Debug, Clone, Copy)]
pub struct Gate {
    /// The switch's setting, as `section.key`; its label and place go into the refusal.
    pub switch: &'static str,
    /// Whether the switch is on; its owner reads it, so a broken section reads as off.
    pub on: fn(&Settings) -> bool,
    pub when: When,
    /// The refusal the agent gets, starting with `Refused:`; `{switch}` becomes the switch's
    /// label and place.
    pub refusal: &'static str,
}

impl PartialEq for Gate {
    fn eq(&self, other: &Self) -> bool {
        (self.switch, self.when, self.refusal) == (other.switch, other.when, other.refusal)
    }
}

/// Which agent calls need a [`Gate`]'s switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// Every call; while the switch is off agents are not offered the command at all.
    Always,
    /// A call that reads something private ([`CommandSpec::reads_private`]).
    ReadsPrivate,
    /// A call whose text property names something the app judges private (an entry of the
    /// clipboard history that is a likely password). The app pins the property to the
    /// entry's lasting name first, so the guard and the command mean the same entry.
    NamesPrivate(&'static str),
}

/// What running a command does, declared next to each command. MCP derives its tool
/// annotations from it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Only reads; changes nothing.
    ReadOnly,
    /// Sets something to the given value: the same call again changes nothing more.
    Idempotent,
    /// Changes something, and the same call again changes it again (toggles, adds, starts,
    /// works on an index that moves); loses nothing.
    Changes,
    /// May remove or end something that cannot be got back: delete, clear, reset, stop a
    /// process.
    #[default]
    Destructive,
}

impl Effect {
    /// `(read only, destructive, idempotent)`, as MCP's `readOnlyHint`, `destructiveHint` and
    /// `idempotentHint` mean them.
    pub fn hints(self) -> (bool, bool, bool) {
        match self {
            Effect::ReadOnly => (true, false, true),
            Effect::Idempotent => (false, false, true),
            Effect::Changes => (false, false, false),
            Effect::Destructive => (false, true, false),
        }
    }

    /// The word used in `toolcrab.capabilities` and the CLI help, e.g. `"read_only"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::ReadOnly => "read_only",
            Effect::Idempotent => "idempotent",
            Effect::Changes => "changes",
            Effect::Destructive => "destructive",
        }
    }
}

impl CommandSpec {
    pub fn without_params(name: &str, description: &str, effect: Effect) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            params: json!({ "type": "object", "properties": {} }),
            effect,
            rules: Rules::default(),
        }
    }

    /// The parameter schemas by name (empty when the spec has none).
    pub fn properties(&self) -> Map<String, Value> {
        self.params["properties"]
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    pub fn required(&self) -> Vec<String> {
        string_list(&self.params["required"])
    }

    /// Names of the positional parameters, in CLI order.
    pub fn positional(&self) -> Vec<String> {
        string_list(&self.params["x-positional"])
    }

    /// Whether the command may reach outside this computer (`x-open-world`; absent: no).
    pub fn open_world(&self) -> bool {
        self.params["x-open-world"] == json!(true)
    }

    /// The same spec, declared as one that may reach outside this computer.
    pub fn reaching_out(mut self) -> Self {
        if let Some(params) = self.params.as_object_mut() {
            params.insert("x-open-world".into(), json!(true));
        }
        self
    }

    /// Whether a successful call with `args` reads something private, such as a password in
    /// full: its `x-private-flag` property is `true` in `args`.
    pub fn reads_private(&self, args: &Value) -> bool {
        self.params["x-private-flag"]
            .as_str()
            .is_some_and(|flag| args[flag] == json!(true))
    }

    /// The same spec, declared to read something private when its boolean property `flag` is
    /// true.
    pub fn private_when(mut self, flag: &str) -> Self {
        if let Some(params) = self.params.as_object_mut() {
            params.insert("x-private-flag".into(), json!(flag));
        }
        self
    }

    /// The same spec, declaring what an agent log row may show of its arguments.
    pub fn logs(mut self, log: LogArgs) -> Self {
        self.rules.log = Some(log);
        self
    }

    /// What an agent log row may show of the arguments: the declared [`LogArgs`], else
    /// [`LogArgs::Safe`].
    pub fn log_args(&self) -> LogArgs {
        self.rules.log.unwrap_or(LogArgs::Safe)
    }

    /// The same spec, with one more switch an agent's call needs.
    pub fn gated(mut self, gate: Gate) -> Self {
        self.rules.gates.push(gate);
        self
    }

    /// Whether agents are offered the command under `settings`: it is not [`Rules::user_only`] and
    /// every [`When::Always`] switch is on.
    pub fn offered_to_agents(&self, settings: &Settings) -> bool {
        !self.rules.user_only
            && self
                .rules
                .gates
                .iter()
                .all(|gate| gate.when != When::Always || (gate.on)(settings))
    }

    /// The same spec, run only by the user ([`Rules::user_only`]).
    pub fn user_only(mut self) -> Self {
        self.rules.user_only = true;
        self
    }

    /// The same spec, run only by the user when a call gives `property` the string `value`
    /// ([`Rules::user_only_with`]).
    pub fn user_only_with(mut self, property: &'static str, value: &'static str) -> Self {
        self.rules.user_only_with = Some((property, value));
        self
    }

    /// Whether only the user may make a call with `args`: always for [`Rules::user_only`], else
    /// when it gives the [`Rules::user_only_with`] value.
    pub fn user_only_in(&self, args: &Value) -> bool {
        self.rules.user_only
            || self
                .rules
                .user_only_with
                .is_some_and(|(property, value)| args[property].as_str() == Some(value))
    }

    /// The same spec, offered only where the session offers `capability` ([`Rules::needs`]).
    pub fn needs(mut self, capability: Option<toolcrab_platform::Capability>) -> Self {
        self.rules.needs = capability;
        self
    }

    /// Whether the session's `capabilities` offer what the command needs ([`Rules::needs`]).
    pub fn offered_on(&self, capabilities: &toolcrab_platform::Capabilities) -> bool {
        capabilities.offers(self.rules.needs)
    }

    /// The same spec, declared to answer with what the user copied ([`Rules::reads_content`]).
    pub fn reads_content(mut self) -> Self {
        self.rules.reads_content = true;
        self
    }

    /// The same spec, declared to read content when a call gives `property`
    /// ([`Rules::reads_content_with`]).
    pub fn reads_content_with(mut self, property: &'static str) -> Self {
        self.rules.reads_content_with = Some(property);
        self
    }

    /// Whether a call with `args` answers with content: always for [`Rules::reads_content`], else
    /// when it gives the [`Rules::reads_content_with`] property (not null).
    pub fn reads_content_in(&self, args: &Value) -> bool {
        self.rules.reads_content
            || self
                .rules
                .reads_content_with
                .is_some_and(|property| !args[property].is_null())
    }

    /// The same spec, declared to need a screen without the app's panels, `delay` after they
    /// close.
    pub fn clears_screen(mut self, delay: Duration) -> Self {
        self.rules.clear_screen = Some(delay);
        self
    }
}

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// `args` is a JSON object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub args: Value,
}

impl Command {
    pub fn new(name: &str, args: Value) -> Self {
        Self {
            name: name.to_string(),
            args,
        }
    }
}

thread_local! {
    static ACTING_AGENT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Runs `run` as a call of agent `agent` (its record key): meanwhile [`acting_agent`] names it
/// on this thread, so a feature's command can treat an agent's call apart from the user's.
pub fn as_agent<R>(agent: &str, run: impl FnOnce() -> R) -> R {
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTING_AGENT.set(self.0.take());
        }
    }
    let _restore = Restore(ACTING_AGENT.replace(Some(agent.to_string())));
    run()
}

/// The agent whose call runs on this thread ([`as_agent`]); `None` for the user's.
pub fn acting_agent() -> Option<String> {
    ACTING_AGENT.with_borrow(Clone::clone)
}

/// Who sent a request over the socket: the user's CLI or an agent through `toolcrab mcp`.
/// The client declares it; the server believes it only from toolcrab's own program, and any other
/// program counts as an unnamed agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Caller {
    /// The user at a terminal; also what a request without the field means.
    #[default]
    Cli,
    /// An agent, through the MCP server.
    Mcp,
}

/// The agent a `toolcrab mcp` session says it serves (`--agent <id>`), cut to a safe form:
/// ASCII letters, digits, `_` and `-`, at most [`AgentLabel::MAX_CHARS`]. It is a claim by the
/// local program that started the session, not proof of who it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentLabel(String);

impl AgentLabel {
    pub const MAX_CHARS: usize = 32;

    /// `text` without its other characters and cut to [`AgentLabel::MAX_CHARS`]; `None` when
    /// nothing is left.
    pub fn new(text: &str) -> Option<Self> {
        let safe: String = text
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .take(Self::MAX_CHARS)
            .collect();
        (!safe.is_empty()).then_some(Self(safe))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Who sent a request: the kind of caller and, for an agent, the label its session claims
/// (`None`: an unnamed agent, or the CLI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerId {
    pub kind: Caller,
    pub agent: Option<AgentLabel>,
}

/// Why a command did not run or failed. Stable codes, shared by the CLI and agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// No feature has the id before the dot.
    UnknownFeature,
    /// The feature exists but is disabled or failed to start.
    FeatureNotRunning,
    /// The feature has no command with this name.
    UnknownCommand,
    /// The arguments do not match the command's schema.
    InvalidArgs,
    /// The command ran and failed (for example: no such entry).
    Failed,
    /// The command broke inside Toolcrab (a file or system call failed); not the caller's fault.
    Internal,
    /// The app could not answer in time.
    Unavailable,
    /// What was asked needs a capability this system does not offer
    /// ([`CommandError::unsupported`]).
    Unsupported,
    /// The calling agent waits for the user to allow it in Toolcrab; nothing ran.
    AgentNotAllowed,
    /// The user denied the calling agent in Toolcrab; nothing ran.
    AgentDenied,
    /// The call needs the user to allow it once in Toolcrab; nothing ran, the user was asked.
    ConfirmationNeeded,
}

impl ErrorCode {
    /// The code as written in the protocol, e.g. `"unknown_feature"`.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::UnknownFeature => "unknown_feature",
            ErrorCode::FeatureNotRunning => "feature_not_running",
            ErrorCode::UnknownCommand => "unknown_command",
            ErrorCode::InvalidArgs => "invalid_args",
            ErrorCode::Failed => "failed",
            ErrorCode::Internal => "internal",
            ErrorCode::Unavailable => "unavailable",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::AgentNotAllowed => "agent_not_allowed",
            ErrorCode::AgentDenied => "agent_denied",
            ErrorCode::ConfirmationNeeded => "confirmation_needed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
    logged: bool,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            logged: false,
        }
    }

    /// What a feature's own `error` is to the caller: [`ErrorCode::Internal`] when an IO error (a
    /// file or system call failed) caused it, else [`ErrorCode::Failed`].
    pub(crate) fn of_feature(error: &anyhow::Error) -> Self {
        let logged = error.downcast_ref::<Logged>();
        let cause = logged.map_or(error, |logged| &logged.0);
        let by_io = cause.chain().any(|cause| cause.is::<std::io::Error>());
        let code = if by_io {
            ErrorCode::Internal
        } else {
            ErrorCode::Failed
        };
        Self {
            code,
            message: format!("{error:#}"),
            logged: logged.is_some(),
        }
    }

    /// Whether the log already has the detail of this failure ([`Logged`]).
    ///
    /// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
    pub fn is_logged(&self) -> bool {
        self.logged
    }

    /// `what` (`feature \`audio\``) does not exist on this system, as it needs `capability`.
    pub fn unsupported(what: &str, capability: toolcrab_platform::Capability) -> Self {
        Self::new(
            ErrorCode::Unsupported,
            format!(
                "{what} is not available on this system: it needs the `{}` capability",
                capability.name()
            ),
        )
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CommandError {}

/// An error of [`crate::Feature::handle`] whose detail is already in the log, so nobody logs it
/// again ([`CommandError::is_logged`]). It reads as the error it holds, but hides that error's
/// type from a downcast.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug)]
pub struct Logged(anyhow::Error);

impl Logged {
    /// `error` as one that the feature, or what it called, has logged.
    pub fn mark(error: anyhow::Error) -> anyhow::Error {
        Self(error).into()
    }
}

impl std::fmt::Display for Logged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for Logged {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// Checks `args` against `spec.params`: an object, no unknown keys, every required key, and
/// each value of the declared type, inside its `enum` and `minimum` / `maximum`.
/// The error message names the offending parameter.
pub fn validate_args(spec: &CommandSpec, args: &Value) -> Result<(), String> {
    let Some(args) = args.as_object() else {
        return Err("arguments must be a JSON object".to_string());
    };
    let properties = spec.properties();
    for key in args.keys() {
        if !properties.contains_key(key) {
            return Err(format!("unknown parameter `{key}`"));
        }
    }
    for key in spec.required() {
        if !args.contains_key(&key) {
            return Err(format!("missing required parameter `{key}`"));
        }
    }
    for (key, value) in args {
        check_value(key, &properties[key], value)?;
    }
    Ok(())
}

fn check_value(key: &str, schema: &Value, value: &Value) -> Result<(), String> {
    match schema["type"].as_str() {
        Some("string") => {
            let Some(text) = value.as_str() else {
                return Err(format!("`{key}` must be a string"));
            };
            if let Some(allowed) = schema["enum"].as_array()
                && !allowed.iter().any(|option| option.as_str() == Some(text))
            {
                let options: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
                return Err(format!("`{key}` must be one of: {}", options.join(", ")));
            }
        }
        Some("integer") => {
            let Some(number) = value.as_i64() else {
                return Err(format!("`{key}` must be an integer"));
            };
            if let Some(minimum) = schema["minimum"].as_i64()
                && number < minimum
            {
                return Err(format!("`{key}` must be at least {minimum}"));
            }
            if let Some(maximum) = schema["maximum"].as_i64()
                && number > maximum
            {
                return Err(format!("`{key}` must be at most {maximum}"));
            }
        }
        Some("boolean") => {
            if !value.is_boolean() {
                return Err(format!("`{key}` must be true or false"));
            }
        }
        None if schema.get("type").is_none() => {}
        _ => return Err(format!("`{key}` has an unsupported schema type")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_value_makes_a_call_the_users_and_the_command_stays_offered() {
        let spec = spec().user_only_with("kind", "image");
        assert!(spec.user_only_in(&json!({ "kind": "image" })));
        for args in [
            json!({ "kind": "text" }),
            json!({}),
            json!({ "kind": null }),
            json!({ "kind": "IMAGE" }),
            json!({ "kind": ["image"] }),
            json!({ "entry": "image" }),
        ] {
            assert!(!spec.user_only_in(&args), "{args}");
        }
        assert!(spec.offered_to_agents(&Settings::default()));
        let whole = spec.user_only();
        assert!(
            whole.user_only_in(&json!({ "kind": "text" })),
            "user_only wins"
        );
        assert!(!whole.offered_to_agents(&Settings::default()));
        assert!(
            !self::spec().user_only_in(&json!({ "kind": "image" })),
            "no rule"
        );
    }

    #[test]
    fn an_agent_label_keeps_only_safe_characters_and_32_of_them() {
        let label = |text: &str| AgentLabel::new(text).map(|label| label.as_str().to_string());
        assert_eq!(label("claude_code"), Some("claude_code".into()));
        assert_eq!(label("my-agent 2.0\n"), Some("my-agent20".into()));
        assert_eq!(label(&"a".repeat(40)), Some("a".repeat(32)));
        for nothing in ["", " ", "日本", "../;"] {
            assert_eq!(label(nothing), None, "{nothing:?}");
        }
    }

    fn spec() -> CommandSpec {
        CommandSpec {
            name: "demo.run".into(),
            description: "Demo".into(),
            params: json!({
                "type": "object",
                "properties": {
                    "entry": { "type": "string" },
                    "kind": { "type": "string", "enum": ["text", "image"] },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000 },
                    "offset": { "type": "integer" },
                    "all": { "type": "boolean" },
                    "weird": { "type": "number" },
                },
                "required": ["entry"],
                "x-positional": ["entry"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        }
    }

    fn check(args: Value) -> Result<(), String> {
        validate_args(&spec(), &args)
    }

    #[test]
    fn valid_args_pass() {
        assert_eq!(check(json!({ "entry": "1" })), Ok(()));
        assert_eq!(
            check(
                json!({ "entry": "ж👋", "kind": "image", "limit": 5, "offset": -3, "all": false })
            ),
            Ok(())
        );
    }

    #[test]
    fn args_must_be_an_object() {
        for args in [json!(null), json!([]), json!("x"), json!(1)] {
            assert_eq!(
                check(args.clone()),
                Err("arguments must be a JSON object".into()),
                "{args}"
            );
        }
    }

    #[test]
    fn unknown_key_is_rejected() {
        assert_eq!(
            check(json!({ "entry": "1", "Limit": 5 })),
            Err("unknown parameter `Limit`".into())
        );
    }

    #[test]
    fn missing_required_key_is_rejected() {
        assert_eq!(
            check(json!({ "limit": 5 })),
            Err("missing required parameter `entry`".into())
        );
        assert_eq!(
            check(json!({})),
            Err("missing required parameter `entry`".into())
        );
    }

    #[test]
    fn wrong_types_are_rejected() {
        for (args, message) in [
            (json!({ "entry": 1 }), "`entry` must be a string"),
            (json!({ "entry": null }), "`entry` must be a string"),
            (
                json!({ "entry": "1", "limit": "5" }),
                "`limit` must be an integer",
            ),
            (
                json!({ "entry": "1", "limit": 5.5 }),
                "`limit` must be an integer",
            ),
            (
                json!({ "entry": "1", "limit": 5.0 }),
                "`limit` must be an integer",
            ),
            (
                json!({ "entry": "1", "all": "true" }),
                "`all` must be true or false",
            ),
            (
                json!({ "entry": "1", "all": 1 }),
                "`all` must be true or false",
            ),
        ] {
            assert_eq!(check(args.clone()), Err(message.into()), "{args}");
        }
    }

    #[test]
    fn integer_beyond_i64_is_rejected() {
        assert_eq!(
            check(json!({ "entry": "1", "offset": u64::MAX })),
            Err("`offset` must be an integer".into())
        );
    }

    #[test]
    fn integer_bounds_are_inclusive() {
        let limit = |n: i64| check(json!({ "entry": "1", "limit": n }));
        assert_eq!(limit(0), Err("`limit` must be at least 1".into()));
        assert_eq!(limit(1), Ok(()));
        assert_eq!(limit(500), Ok(()));
        assert_eq!(limit(1000), Ok(()));
        assert_eq!(limit(1001), Err("`limit` must be at most 1000".into()));
        assert_eq!(limit(i64::MIN), Err("`limit` must be at least 1".into()));
    }

    #[test]
    fn integer_without_bounds_accepts_extremes() {
        for n in [i64::MIN, -1, 0, i64::MAX] {
            assert_eq!(check(json!({ "entry": "1", "offset": n })), Ok(()), "{n}");
        }
    }

    #[test]
    fn enum_values_are_exact() {
        let kind = |k: &str| check(json!({ "entry": "1", "kind": k }));
        assert_eq!(kind("text"), Ok(()));
        for bad in ["Text", "", "text ", "video"] {
            assert_eq!(
                kind(bad),
                Err("`kind` must be one of: text, image".into()),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn unsupported_schema_type_is_rejected_not_ignored() {
        assert_eq!(
            check(json!({ "entry": "1", "weird": 1.5 })),
            Err("`weird` has an unsupported schema type".into())
        );
    }

    #[test]
    fn spec_without_params_accepts_only_empty_object() {
        let spec = CommandSpec::without_params("demo.ping", "Ping", Effect::ReadOnly);
        assert_eq!(validate_args(&spec, &json!({})), Ok(()));
        assert_eq!(
            validate_args(&spec, &json!({ "x": 1 })),
            Err("unknown parameter `x`".into())
        );
        assert!(spec.required().is_empty());
        assert!(spec.positional().is_empty());
        assert!(!spec.open_world());
    }

    #[test]
    fn open_world_is_declared_on_the_top_level_and_needs_true() {
        let spec = CommandSpec::without_params("demo.fetch", "Fetch", Effect::ReadOnly);
        assert!(spec.clone().reaching_out().open_world());
        assert_eq!(
            validate_args(&spec.clone().reaching_out(), &json!({})),
            Ok(()),
            "not a parameter"
        );
        for value in [json!(false), json!("true"), json!(1), json!(null)] {
            let mut odd = spec.clone();
            odd.params["x-open-world"] = value.clone();
            assert!(!odd.open_world(), "{value}");
        }
    }

    #[test]
    fn a_private_read_is_declared_by_a_flag_and_needs_it_true() {
        let plain = spec();
        let private = spec().private_when("all");
        assert_eq!(validate_args(&private, &json!({ "entry": "1" })), Ok(()));
        assert!(private.reads_private(&json!({ "entry": "1", "all": true })));
        for args in [
            json!({ "entry": "1" }),
            json!({ "entry": "1", "all": false }),
            json!({ "entry": "1", "all": "true" }),
            json!({ "entry": "1", "all": 1 }),
            json!({ "entry": "1", "all": null }),
            json!({ "entry": "1", "limit": true }),
            Value::Null,
        ] {
            assert!(!private.reads_private(&args), "{args}");
        }
        assert!(!plain.reads_private(&json!({ "entry": "1", "all": true })));
        let mut odd = spec();
        odd.params["x-private-flag"] = json!(true);
        assert!(!odd.reads_private(&json!({ "true": true })), "not a name");
    }

    const GATE: Gate = Gate {
        switch: "agents.demo",
        on: |settings| settings.features.get("demo") == Some(&true),
        when: When::Always,
        refusal: "Refused: turn on {switch}.",
    };

    #[test]
    fn an_undeclared_log_reads_as_safe_and_the_last_declaration_wins() {
        assert_eq!(spec().rules, Rules::default());
        assert_eq!(spec().log_args(), LogArgs::Safe);
        assert_eq!(spec().logs(LogArgs::All).log_args(), LogArgs::All);
        let setting = LogArgs::Setting {
            key: "key",
            value: None,
        };
        assert_eq!(spec().logs(LogArgs::All).logs(setting).log_args(), setting);
        assert_eq!(spec().logs(LogArgs::Safe).rules.log, Some(LogArgs::Safe));
    }

    #[test]
    fn only_an_always_switch_that_is_off_hides_a_command_from_agents() {
        let mut on = Settings::default();
        on.features.insert("demo".into(), true);
        let off = Settings::default();
        assert!(spec().offered_to_agents(&off), "no switch");
        let always = spec().gated(GATE);
        assert!(!always.offered_to_agents(&off));
        assert!(always.offered_to_agents(&on));
        for when in [When::ReadsPrivate, When::NamesPrivate("entry")] {
            let sometimes = spec().gated(Gate { when, ..GATE });
            assert!(
                sometimes.offered_to_agents(&off),
                "{when:?}: checked per call"
            );
        }
        let both = spec()
            .gated(Gate {
                when: When::ReadsPrivate,
                ..GATE
            })
            .gated(GATE);
        assert_eq!(both.rules.gates.len(), 2, "in order");
        assert_eq!(both.rules.gates[1], GATE);
        assert!(!both.offered_to_agents(&off));
    }

    #[test]
    fn rules_stay_in_the_app_and_out_of_the_wire_format() {
        let plain = spec();
        let ruled = spec()
            .logs(LogArgs::All)
            .gated(GATE)
            .clears_screen(Duration::from_millis(200));
        assert_eq!(ruled.rules.clear_screen, Some(Duration::from_millis(200)));
        assert_eq!(plain.rules.clear_screen, None);
        assert_eq!(
            serde_json::to_value(&ruled).unwrap(),
            serde_json::to_value(&plain).unwrap()
        );
        let read: CommandSpec =
            serde_json::from_value(serde_json::to_value(&ruled).unwrap()).unwrap();
        assert_eq!(read, plain, "a spec read from the socket has no rules");
        assert_ne!(read, ruled);
    }

    #[test]
    fn spec_accessors_read_the_schema() {
        let spec = spec();
        assert_eq!(spec.required(), ["entry"]);
        assert_eq!(spec.positional(), ["entry"]);
        let mut keys: Vec<_> = spec.properties().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["all", "entry", "kind", "limit", "offset", "weird"]);
    }

    #[test]
    fn a_property_without_a_type_takes_any_json_value() {
        let spec = CommandSpec {
            params: json!({
                "type": "object",
                "properties": { "value": { "description": "Any shape." } },
                "required": ["value"],
            }),
            ..spec()
        };
        for value in [
            json!(true),
            json!(800),
            json!(-1.5),
            json!("text"),
            json!(["a", "b"]),
            json!(null),
            json!({ "a": 1 }),
        ] {
            assert_eq!(
                validate_args(&spec, &json!({ "value": value })),
                Ok(()),
                "{value}"
            );
        }
        assert_eq!(
            validate_args(&spec, &json!({})),
            Err("missing required parameter `value`".into()),
            "still required"
        );
    }

    #[test]
    fn effects_give_coherent_hints_and_a_missing_one_reads_as_destructive() {
        assert_eq!(Effect::ReadOnly.hints(), (true, false, true));
        assert_eq!(Effect::Idempotent.hints(), (false, false, true));
        assert_eq!(Effect::Changes.hints(), (false, false, false));
        assert_eq!(Effect::Destructive.hints(), (false, true, false));
        for effect in [
            Effect::ReadOnly,
            Effect::Idempotent,
            Effect::Changes,
            Effect::Destructive,
        ] {
            assert_eq!(
                serde_json::to_value(effect).unwrap(),
                json!(effect.as_str())
            );
        }
        let old: CommandSpec = serde_json::from_value(
            json!({ "name": "a.b", "description": "", "params": { "type": "object" } }),
        )
        .unwrap();
        assert_eq!(old.effect, Effect::Destructive);
    }

    #[test]
    fn a_marked_error_reads_as_before_and_only_it_is_logged() {
        let errors: [(fn() -> anyhow::Error, _, _); 4] = [
            (|| anyhow::anyhow!("no"), ErrorCode::Failed, "no"),
            (
                || anyhow::anyhow!("raw").context("cannot start"),
                ErrorCode::Failed,
                "cannot start: raw",
            ),
            (
                || std::io::Error::other("disk gone").into(),
                ErrorCode::Internal,
                "disk gone",
            ),
            (
                || anyhow::Error::from(std::io::Error::other("disk gone")).context("cannot write"),
                ErrorCode::Internal,
                "cannot write: disk gone",
            ),
        ];
        for (error, code, message) in errors {
            let plain = CommandError::of_feature(&error());
            assert_eq!(plain, CommandError::new(code, message));
            assert!(!plain.is_logged(), "{message}");
            let marked = CommandError::of_feature(&Logged::mark(error()));
            assert_eq!((marked.code, marked.message.as_str()), (code, message));
            assert!(marked.is_logged(), "{message}");
        }
        let io = std::io::Error::other("disk gone").into();
        let within = CommandError::of_feature(&Logged::mark(io).context("cannot save"));
        assert_eq!(within.code, ErrorCode::Internal);
        assert_eq!(within.message, "cannot save: disk gone");
        assert!(within.is_logged(), "a context added later keeps the mark");
    }

    #[test]
    fn error_codes_serialize_as_protocol_strings() {
        for code in [
            ErrorCode::UnknownFeature,
            ErrorCode::FeatureNotRunning,
            ErrorCode::UnknownCommand,
            ErrorCode::InvalidArgs,
            ErrorCode::Failed,
            ErrorCode::Internal,
            ErrorCode::Unavailable,
            ErrorCode::Unsupported,
            ErrorCode::ConfirmationNeeded,
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), json!(code.as_str()));
        }
    }
}
