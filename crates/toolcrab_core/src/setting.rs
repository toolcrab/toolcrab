//! The settings registry: every user-facing setting declared once, with where it lives in
//! `config.toml`, its type, default, description, where the user changes it and whether an
//! agent may write it, plus the pure functions every writer uses (find, parse, validate, read,
//! write, the agent guard). Each feature crate declares its own settings next to its settings
//! struct; the app collects them. This module knows the types, not the features.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{Caller, Settings};

/// A check of a text setting: `Err` says what is wrong with the text.
pub type TextCheck = fn(&str) -> Result<(), String>;

/// The values a setting takes.
#[derive(Debug, Clone)]
pub enum Kind {
    Bool,
    /// A whole number in `min..=max`.
    Integer {
        min: i64,
        max: i64,
    },
    /// One of these words.
    Enum(Vec<&'static str>),
    /// Text that `check` accepts (`None`: any text).
    Text {
        check: Option<TextCheck>,
    },
    /// Distinct words, each one of `members` (`None`: any words). May be empty.
    List {
        members: Option<Vec<&'static str>>,
    },
    /// Distinct absolute paths of any system, kept exactly as given. May be empty. No refusal
    /// repeats a path.
    Paths,
    /// 1 to `max_items` distinct whole numbers in `min..=max`.
    Numbers {
        min: i64,
        max: i64,
        max_items: usize,
    },
    /// A table that only its own `command` changes; `settings.set` refuses it.
    Table {
        command: &'static str,
    },
}

/// Who may write a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// Agents may read and write it.
    Open,
    /// Weakens the protection of the user's data when changed: agents may read it, and write it
    /// only while `[agents] privacy_write` is on.
    Privacy,
    /// Decides what agents may do: agents may read it, never write it.
    AgentSwitch,
    /// The user's own decision (how Toolcrab updates itself, which folders it searches): agents
    /// may read it, never write it.
    UserOnly,
}

/// Where the user changes a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A control on this page of the Settings window (the control is the spec's `label`).
    Settings { page: &'static str },
    /// Somewhere else in the app, in a few words ("drag the tabs").
    Elsewhere(&'static str),
    /// Only in `config.toml` so far.
    ConfigFile,
}

#[derive(Debug, Clone)]
pub struct SettingSpec {
    /// Its `[section]` in `config.toml`; empty for a top-level key (`theme`).
    pub section: &'static str,
    pub key: &'static str,
    /// The control's label in the Settings window, or a short name where there is none.
    pub label: &'static str,
    pub kind: Kind,
    /// The value that applies while the key is absent; valid for `kind`.
    pub default: Value,
    /// One line of English.
    pub description: &'static str,
    pub place: Place,
    pub protection: Protection,
    /// For a change that does not apply at once: when it does ("after Toolcrab restarts").
    pub restart: Option<&'static str>,
}

impl SettingSpec {
    /// An [`Protection::Open`] setting that applies at once and lives only in `config.toml`; the
    /// builder methods change that.
    pub fn new(
        section: &'static str,
        key: &'static str,
        label: &'static str,
        kind: Kind,
        default: Value,
        description: &'static str,
    ) -> Self {
        Self {
            section,
            key,
            label,
            kind,
            default,
            description,
            place: Place::ConfigFile,
            protection: Protection::Open,
            restart: None,
        }
    }

    /// The control `label` on Settings page `page`.
    pub fn page(mut self, page: &'static str) -> Self {
        self.place = Place::Settings { page };
        self
    }

    pub fn elsewhere(mut self, place: &'static str) -> Self {
        self.place = Place::Elsewhere(place);
        self
    }

    pub fn privacy(mut self) -> Self {
        self.protection = Protection::Privacy;
        self
    }

    pub fn agent_switch(mut self) -> Self {
        self.protection = Protection::AgentSwitch;
        self
    }

    pub fn user_only(mut self) -> Self {
        self.protection = Protection::UserOnly;
        self
    }

    pub fn restart(mut self, when: &'static str) -> Self {
        self.restart = Some(when);
        self
    }

    /// `section.key`, or `key` for a top-level setting.
    pub fn name(&self) -> String {
        if self.section.is_empty() {
            self.key.to_string()
        } else {
            format!("{}.{}", self.section, self.key)
        }
    }

    /// Where the user changes it: "Settings → Clipboard → Privacy mode".
    pub fn place_text(&self) -> String {
        match self.place {
            Place::Settings { page } => format!("Settings → {page} → {}", self.label),
            Place::Elsewhere(place) => place.to_string(),
            Place::ConfigFile => "config.toml".to_string(),
        }
    }
}

/// The section of the switches about agents.
pub const AGENTS: &str = "agents";
pub const PRIVACY_WRITE: &str = "privacy_write";
pub const REVEAL_PASSWORDS: &str = "reveal_passwords";
/// The table of per-agent permissions, `[agents.permissions.<agent key>]`.
pub const PERMISSIONS: &str = "permissions";
/// The command that changes `[agents.permissions]`; agents may never run it.
pub const PERMIT: &str = "agents.permit";

/// The `[agents]` section of the config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AgentsSettings {
    /// Agents may change [`Protection::Privacy`] settings.
    pub privacy_write: bool,
    /// Agents may read likely passwords in full (`clipboard.get` with `reveal`).
    pub reveal_passwords: bool,
    /// Agent key (a known agent's id, or the shared key of unnamed agents) → its record.
    pub permissions: BTreeMap<String, AgentPermission>,
}

/// What the user decided about one agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allowed,
    Denied,
}

/// One agent's record in `[agents.permissions.<key>]`; the default is "not asked yet".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentPermission {
    /// `None`: the user has not decided yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// The agent may read the clipboard history's content.
    pub clipboard_reads: bool,
}

impl AgentPermission {
    /// What a newly allowed agent gets: everything the `[agents]` switches allow but clipboard
    /// reads.
    pub const ALLOWED: Self = Self {
        decision: Some(Decision::Allowed),
        clipboard_reads: false,
    };
    pub const DENIED: Self = Self {
        decision: Some(Decision::Denied),
        clipboard_reads: false,
    };
}

/// `[agents] <name>`, raw; each key is read on its own so one bad value spoils only itself.
fn agents_value<'a>(settings: &'a Settings, name: &str) -> Option<&'a toml::Value> {
    settings.other.get(AGENTS)?.get(name)
}

/// The record of agent `key`; absent or unreadable, it is "not asked".
pub fn agent_permission(settings: &Settings, key: &str) -> AgentPermission {
    agents_value(settings, PERMISSIONS)
        .and_then(|records| records.get(key))
        .and_then(|record| record.clone().try_into().ok())
        .unwrap_or_default()
}

/// Stores `permission` as agent `key`'s record, replacing whatever the key held, or removes the
/// record (`None`), keeping every other key of `[agents]`. Not guarded: call it only for the user.
pub fn set_agent_permission(
    settings: &mut Settings,
    key: &str,
    permission: Option<AgentPermission>,
) {
    let mut table = match settings
        .other
        .get(AGENTS)
        .and_then(|agents| agents.get(PERMISSIONS))
    {
        Some(toml::Value::Table(table)) => table.clone(),
        _ => toml::Table::new(),
    };
    match permission.and_then(|permission| toml::Value::try_from(permission).ok()) {
        Some(record) => table.insert(key.to_string(), record),
        None => table.remove(key),
    };
    if table.is_empty() {
        if let Some(toml::Value::Table(agents)) = settings.other.get_mut(AGENTS) {
            agents.remove(PERMISSIONS);
            if agents.is_empty() {
                settings.other.remove(AGENTS);
            }
        }
    } else {
        settings.set_key(AGENTS, PERMISSIONS, toml::Value::Table(table));
    }
}

/// The Settings page that holds the switches about agents (`[agents]`,
/// `[processes] agent_stop`).
pub const AGENTS_PAGE: &str = "Agents";

/// The `[agents]` settings. They are part of the guard, so the core declares them.
pub fn agent_settings() -> Vec<SettingSpec> {
    vec![
        SettingSpec::new(
            AGENTS,
            PRIVACY_WRITE,
            "Agents may change privacy settings",
            Kind::Bool,
            json!(false),
            "Let MCP agents change privacy settings (passwords, privacy mode, capture, app rules, \
             the Island module).",
        )
        .page(AGENTS_PAGE)
        .agent_switch(),
        SettingSpec::new(
            AGENTS,
            REVEAL_PASSWORDS,
            "Agents may read passwords",
            Kind::Bool,
            json!(false),
            "Let MCP agents read likely passwords in the clipboard history in full. A copy you \
             keep with “Keep” is a normal entry, and agents can always read it.",
        )
        .page(AGENTS_PAGE)
        .agent_switch(),
        SettingSpec::new(
            AGENTS,
            PERMISSIONS,
            "Agent permissions",
            Kind::Table { command: PERMIT },
            json!({}),
            "Per agent: allowed or denied (absent: not asked yet), and whether it may read the \
             clipboard history. Unnamed agents share one record.",
        )
        .elsewhere("Settings → Agents, in the agent's row")
        .agent_switch(),
    ]
}

/// `[agents] privacy_write`; false when absent or broken.
pub fn privacy_write(settings: &Settings) -> bool {
    agents_switch(settings, PRIVACY_WRITE)
}

/// `[agents] reveal_passwords`; false when absent or broken.
pub fn reveal_passwords(settings: &Settings) -> bool {
    agents_switch(settings, REVEAL_PASSWORDS)
}

fn agents_switch(settings: &Settings, name: &str) -> bool {
    agents_value(settings, name).and_then(toml::Value::as_bool) == Some(true)
}

/// The distinct sections of `specs`, in their order (`""` for the top level).
pub fn sections(specs: &[SettingSpec]) -> Vec<&'static str> {
    let mut sections = Vec::new();
    for spec in specs {
        if !sections.contains(&spec.section) {
            sections.push(spec.section);
        }
    }
    sections
}

/// The setting called `name`: `section.key`, or `key` for a top-level one. The error says
/// what is wrong and what exists.
pub fn find<'a>(specs: &'a [SettingSpec], name: &str) -> Result<&'a SettingSpec, String> {
    if name.trim().is_empty() {
        return Err(
            "the setting name is empty; write `section.key`, such as `clipboard.privacy`".into(),
        );
    }
    let (section, key) = name.split_once('.').unwrap_or(("", name));
    if name.contains('.') && section.is_empty() {
        return Err(format!("`{name}` has no section before the dot"));
    }
    if name.contains('.') && key.is_empty() {
        return Err(format!("`{name}` has no key after the dot"));
    }
    if let Some(spec) = specs
        .iter()
        .find(|spec| spec.section == section && spec.key == key)
    {
        return Ok(spec);
    }
    let in_section: Vec<&str> = specs
        .iter()
        .filter(|spec| spec.section == section)
        .map(|spec| spec.key)
        .collect();
    if section.is_empty() {
        if let Some(first) = specs.iter().find(|spec| spec.section == key) {
            return Err(format!(
                "`{key}` is a section; name one of its settings, such as `{}`",
                first.name()
            ));
        }
        return Err(format!("unknown setting `{name}`; see `settings.list`"));
    }
    if in_section.is_empty() {
        let known: Vec<&str> = sections(specs)
            .into_iter()
            .filter(|section| !section.is_empty())
            .collect();
        return Err(format!(
            "unknown section `{section}`; sections: {}",
            known.join(", ")
        ));
    }
    Err(format!(
        "unknown setting `{name}`; [{section}] has: {}",
        in_section.join(", ")
    ))
}

/// Checks `value` against the spec's kind. The one check every writer uses.
pub fn validate(spec: &SettingSpec, value: &Value) -> Result<(), String> {
    let name = spec.name();
    match &spec.kind {
        Kind::Bool => {
            if !value.is_boolean() {
                return Err(format!("`{name}` must be true or false"));
            }
        }
        Kind::Integer { min, max } => {
            let Some(number) = value.as_i64() else {
                return Err(format!("`{name}` must be a whole number"));
            };
            check_range(&name, number, *min, *max)?;
        }
        Kind::Enum(words) => {
            if !value.as_str().is_some_and(|word| words.contains(&word)) {
                return Err(format!("`{name}` must be one of: {}", words.join(", ")));
            }
        }
        Kind::Text { check } => {
            let Some(text) = value.as_str() else {
                return Err(format!("`{name}` must be text"));
            };
            if let Some(check) = check {
                check(text).map_err(|problem| format!("`{name}`: {problem}"))?;
            }
        }
        Kind::List { members } => {
            let not_words = || format!("`{name}` must be a list of words");
            let items = value.as_array().ok_or_else(not_words)?;
            let mut seen: Vec<&str> = Vec::new();
            for item in items {
                let word = item.as_str().ok_or_else(not_words)?;
                if let Some(members) = members
                    && !members.contains(&word)
                {
                    return Err(format!(
                        "`{name}`: unknown `{word}`; known: {}",
                        members.join(", ")
                    ));
                }
                if seen.contains(&word) {
                    return Err(format!("`{name}` lists `{word}` twice"));
                }
                seen.push(word);
            }
        }
        Kind::Paths => {
            let not_paths = || format!("`{name}` must be a list of paths");
            let items = value.as_array().ok_or_else(not_paths)?;
            let mut seen: Vec<&str> = Vec::new();
            for item in items {
                let path = item.as_str().ok_or_else(not_paths)?;
                if !is_absolute_path(path) {
                    return Err(format!("`{name}` takes only absolute paths"));
                }
                if seen.contains(&path) {
                    return Err(format!("`{name}` lists a path twice"));
                }
                seen.push(path);
            }
        }
        Kind::Numbers {
            min,
            max,
            max_items,
        } => {
            let not_numbers = || format!("`{name}` must be a list of whole numbers");
            let items = value.as_array().ok_or_else(not_numbers)?;
            if items.is_empty() {
                return Err(format!("`{name}` needs at least one number"));
            }
            if items.len() > *max_items {
                return Err(format!("`{name}` takes at most {max_items} numbers"));
            }
            let mut seen: Vec<i64> = Vec::new();
            for item in items {
                let number = item.as_i64().ok_or_else(not_numbers)?;
                check_range(&name, number, *min, *max)?;
                if seen.contains(&number) {
                    return Err(format!("`{name}` lists {number} twice"));
                }
                seen.push(number);
            }
        }
        Kind::Table { command } => {
            return Err(format!(
                "`{name}` is a table; change it with the `{command}` command"
            ));
        }
    }
    Ok(())
}

/// Whether `path` is absolute on macOS and Linux (`/a`) or on Windows (`C:\a`, `\\server\share`),
/// whatever system this is: a config file may come from another one.
fn is_absolute_path(path: &str) -> bool {
    let is_separator = |byte: &u8| matches!(byte, b'/' | b'\\');
    match path.as_bytes() {
        [b'/', ..] | [b'\\', b'\\', ..] => true,
        [drive, b':', separator, ..] => drive.is_ascii_alphabetic() && is_separator(separator),
        _ => false,
    }
}

fn check_range(name: &str, number: i64, min: i64, max: i64) -> Result<(), String> {
    if number < min {
        return Err(format!("`{name}` must be at least {min}"));
    }
    if number > max {
        return Err(format!("`{name}` must be at most {max}"));
    }
    Ok(())
}

/// Reads a value typed as text (the CLI, `settings.set`) as the spec's JSON type: `true` / `false`
/// (or `on` / `off`), a whole number, a word, or a list as comma-separated words or JSON
/// (`["a", "b"]`). For [`Kind::Paths`] text that is not JSON is one path, whatever characters it
/// holds. The result still has to pass [`validate`].
pub fn parse_text(spec: &SettingSpec, text: &str) -> Result<Value, String> {
    let name = spec.name();
    match &spec.kind {
        Kind::Bool => match text.trim() {
            "true" | "on" => Ok(json!(true)),
            "false" | "off" => Ok(json!(false)),
            _ => Err(format!("`{name}` must be true or false, got `{text}`")),
        },
        Kind::Integer { .. } => text
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| format!("`{name}` must be a whole number, got `{text}`")),
        Kind::Enum(_) | Kind::Text { .. } => Ok(Value::String(text.to_string())),
        Kind::Paths if text.trim().is_empty() => Ok(json!([])),
        Kind::Paths if text.trim_start().starts_with('[') => serde_json::from_str(text)
            .map_err(|_| format!("`{name}` must be one path or a JSON list of paths")),
        Kind::Paths => Ok(json!([text])),
        Kind::List { .. } | Kind::Numbers { .. } => {
            let text = text.trim();
            if text.starts_with('[') {
                return serde_json::from_str(text)
                    .map_err(|_| format!("`{name}`: `{text}` is not a JSON list"));
            }
            let words = text
                .split(',')
                .map(str::trim)
                .filter(|word| !word.is_empty());
            if matches!(spec.kind, Kind::List { .. }) {
                return Ok(words.map(Value::from).collect());
            }
            words
                .map(|word| {
                    word.parse::<i64>().map(Value::from).map_err(|_| {
                        format!("`{name}` must be a list of whole numbers, got `{word}`")
                    })
                })
                .collect()
        }
        Kind::Table { .. } => validate(spec, &Value::Null).map(|()| Value::Null),
    }
}

/// The value in `settings` as JSON, or the spec's default while the key is absent. A stored
/// value is given as it is, valid or not.
pub fn read(settings: &Settings, spec: &SettingSpec) -> Value {
    let stored = match (spec.section, spec.key) {
        ("", "theme") => serde_json::to_value(settings.theme).ok(),
        ("features", id) => settings.features.get(id).map(|on| json!(on)),
        ("", key) => settings.other.get(key).and_then(to_json),
        (section, key) => settings
            .other
            .get(section)
            .and_then(|table| table.get(key))
            .and_then(to_json),
    };
    stored.unwrap_or_else(|| spec.default.clone())
}

fn to_json(value: &toml::Value) -> Option<Value> {
    serde_json::to_value(value).ok()
}

/// Validates `value` and stores it in `settings`, keeping every other key.
pub fn write(settings: &mut Settings, spec: &SettingSpec, value: &Value) -> Result<(), String> {
    validate(spec, value)?;
    put(settings, spec, value)
}

/// Stores `value`, which the caller has checked, in `settings`, keeping every other key; fails
/// only when it cannot be stored as TOML.
pub fn put(settings: &mut Settings, spec: &SettingSpec, value: &Value) -> Result<(), String> {
    let stored = |value: &Value| {
        toml::Value::try_from(value)
            .map_err(|error| format!("cannot store `{}`: {error}", spec.name()))
    };
    match (spec.section, spec.key) {
        ("", "theme") => {
            settings.theme = serde_json::from_value(value.clone())
                .map_err(|error| format!("cannot store `theme`: {error}"))?;
        }
        ("features", id) => {
            settings
                .features
                .insert(id.to_string(), value.as_bool().unwrap_or(true));
        }
        ("", key) => {
            settings.other.insert(key.to_string(), stored(value)?);
        }
        (section, key) => settings.set_key(section, key, stored(value)?),
    }
    Ok(())
}

/// Whether an agent may write `spec` now (`privacy_write`: `[agents] privacy_write`).
pub fn agent_writable(spec: &SettingSpec, privacy_write: bool) -> bool {
    match spec.protection {
        Protection::Open => true,
        Protection::Privacy => privacy_write,
        Protection::AgentSwitch | Protection::UserOnly => false,
    }
}

/// The guard: the CLI may write everything; an agent ([`Caller::Mcp`]) only what [`agent_writable`]
/// allows. A refusal says what, why and where the user changes it.
pub fn check_write(spec: &SettingSpec, caller: Caller, privacy_write: bool) -> Result<(), String> {
    if caller == Caller::Cli || agent_writable(spec, privacy_write) {
        return Ok(());
    }
    let (name, label, place) = (spec.name(), spec.label, spec.place_text());
    Err(match spec.protection {
        Protection::AgentSwitch => format!(
            "Refused: agents may not change `{name}` (“{label}”). It decides what agents may \
             do, so only the user can change it, in {place}. Tell the user what you need and \
             let them decide."
        ),
        Protection::UserOnly => format!(
            "Refused: agents may not change `{name}` (“{label}”). This is the user's own \
             decision, made in {place}. Tell the user what you suggest and let them decide."
        ),
        Protection::Open | Protection::Privacy => {
            let switch = agent_settings()
                .into_iter()
                .find(|spec| spec.key == PRIVACY_WRITE)
                .expect("the privacy switch is declared");
            format!(
                "Refused: `{name}` (“{label}”) is a privacy setting, and agents may change \
                 privacy settings only when the user allows it. Ask the user to change it \
                 ({place}), or to turn on “{}” ({}).",
                switch.label,
                switch.place_text()
            )
        }
    })
}

/// What `settings.list` and `settings.get` show about one setting.
pub fn describe(spec: &SettingSpec, settings: &Settings) -> Value {
    let mut object = Map::new();
    object.insert("name".into(), json!(spec.name()));
    object.extend(kind_fields(&spec.kind));
    object.insert("value".into(), read(settings, spec));
    object.insert("default".into(), spec.default.clone());
    object.insert("description".into(), json!(spec.description));
    object.insert("place".into(), json!(spec.place_text()));
    let protection = match spec.protection {
        Protection::Open => "open",
        Protection::Privacy => "privacy",
        Protection::AgentSwitch => "agent_switch",
        Protection::UserOnly => "user_only",
    };
    object.insert("protection".into(), json!(protection));
    object.insert(
        "agent_writable".into(),
        json!(agent_writable(spec, privacy_write(settings))),
    );
    if let Some(restart) = spec.restart {
        object.insert("applies".into(), json!(restart));
    }
    Value::Object(object)
}

fn kind_fields(kind: &Kind) -> Map<String, Value> {
    let value = match kind {
        Kind::Bool => json!({ "type": "boolean" }),
        Kind::Integer { min, max } => json!({ "type": "integer", "min": min, "max": max }),
        Kind::Enum(words) => json!({ "type": "enum", "choices": words }),
        Kind::Text { .. } => json!({ "type": "string" }),
        Kind::List { members: None } => json!({ "type": "list" }),
        Kind::List {
            members: Some(members),
        } => json!({ "type": "list", "choices": members }),
        Kind::Paths => json!({ "type": "path_list" }),
        Kind::Numbers {
            min,
            max,
            max_items,
        } => json!({ "type": "integer_list", "min": min, "max": max, "max_items": max_items }),
        Kind::Table { command } => json!({ "type": "table", "command": command }),
    };
    match value {
        Value::Object(object) => object,
        _ => unreachable!("a JSON object literal"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn even(text: &str) -> Result<(), String> {
        if text.len().is_multiple_of(2) {
            Ok(())
        } else {
            Err("needs an even length".into())
        }
    }

    /// One setting of each kind, in a made-up `[demo]` section, plus the top level and
    /// `[features]`.
    fn specs() -> Vec<SettingSpec> {
        let spec =
            |key, kind, default| SettingSpec::new("demo", key, "Demo", kind, default, "Demo.");
        let mut specs = vec![
            SettingSpec::new(
                "",
                "theme",
                "Theme",
                Kind::Enum(vec!["system", "light", "dark"]),
                json!("system"),
                "Theme.",
            )
            .page("General"),
            SettingSpec::new("features", "demo", "Demo", Kind::Bool, json!(true), "On."),
            spec("on", Kind::Bool, json!(false)),
            spec("count", Kind::Integer { min: 1, max: 10 }, json!(5)),
            spec("mode", Kind::Enum(vec!["a", "b"]), json!("a")),
            spec("text", Kind::Text { check: None }, json!("")),
            spec("even", Kind::Text { check: Some(even) }, json!("")),
            spec(
                "cards",
                Kind::List {
                    members: Some(vec!["cpu", "gpu"]),
                },
                json!(["cpu"]),
            ),
            spec("apps", Kind::List { members: None }, json!([])),
            spec("folders", Kind::Paths, json!([])),
            spec(
                "presets",
                Kind::Numbers {
                    min: 1,
                    max: 100,
                    max_items: 3,
                },
                json!([5]),
            ),
            spec(
                "rules",
                Kind::Table {
                    command: "demo.rule",
                },
                json!({}),
            ),
        ];
        specs.extend(agent_settings());
        specs
    }

    fn spec(key: &str) -> SettingSpec {
        specs().into_iter().find(|spec| spec.key == key).unwrap()
    }

    fn check(key: &str, value: Value) -> Result<(), String> {
        validate(&spec(key), &value)
    }

    #[test]
    fn find_names_top_level_section_and_feature_settings() {
        let specs = specs();
        assert_eq!(find(&specs, "theme").unwrap().key, "theme");
        assert_eq!(find(&specs, "demo.count").unwrap().key, "count");
        assert_eq!(find(&specs, "features.demo").unwrap().section, "features");
        assert_eq!(
            find(&specs, "agents.privacy_write").unwrap().key,
            PRIVACY_WRITE
        );
    }

    #[test]
    fn find_explains_every_wrong_name() {
        let specs = specs();
        let error = |name: &str| find(&specs, name).unwrap_err();
        for empty in ["", " ", "\t"] {
            assert!(
                error(empty).starts_with("the setting name is empty"),
                "{empty:?}"
            );
        }
        assert_eq!(error("demo."), "`demo.` has no key after the dot");
        assert_eq!(error(".count"), "`.count` has no section before the dot");
        assert_eq!(
            error("nope.count"),
            "unknown section `nope`; sections: features, demo, agents"
        );
        assert!(
            error("demo.nope").starts_with("unknown setting `demo.nope`; [demo] has: on, count"),
            "{}",
            error("demo.nope")
        );
        assert_eq!(
            error("demo"),
            "`demo` is a section; name one of its settings, such as `demo.on`"
        );
        assert_eq!(error("nope"), "unknown setting `nope`; see `settings.list`");
        assert!(
            error("Demo.count").starts_with("unknown section `Demo`"),
            "case-sensitive"
        );
        assert!(error("demo.count.x").starts_with("unknown setting `demo.count.x`"));
    }

    #[test]
    fn integers_are_checked_at_both_bounds() {
        assert_eq!(
            check("count", json!(0)),
            Err("`demo.count` must be at least 1".into())
        );
        assert_eq!(check("count", json!(1)), Ok(()));
        assert_eq!(check("count", json!(5)), Ok(()));
        assert_eq!(check("count", json!(10)), Ok(()));
        assert_eq!(
            check("count", json!(11)),
            Err("`demo.count` must be at most 10".into())
        );
        assert!(check("count", json!(i64::MIN)).is_err());
        for wrong in [
            json!(5.5),
            json!(5.0),
            json!("5"),
            json!(true),
            json!(null),
            json!(u64::MAX),
        ] {
            assert_eq!(
                check("count", wrong.clone()),
                Err("`demo.count` must be a whole number".into()),
                "{wrong}"
            );
        }
    }

    #[test]
    fn wrong_json_types_are_refused_for_every_kind() {
        assert_eq!(
            check("on", json!("true")),
            Err("`demo.on` must be true or false".into())
        );
        assert!(check("on", json!(1)).is_err());
        assert!(check("on", json!(null)).is_err());
        assert!(check("mode", json!(1)).is_err());
        assert_eq!(
            check("text", json!(5)),
            Err("`demo.text` must be text".into())
        );
        assert_eq!(
            check("cards", json!("cpu")),
            Err("`demo.cards` must be a list of words".into())
        );
        assert_eq!(
            check("cards", json!([1])),
            Err("`demo.cards` must be a list of words".into())
        );
        assert!(check("presets", json!(5)).is_err());
        assert!(check("presets", json!(["5"])).is_err());
        assert!(check("presets", json!([5.5])).is_err());
    }

    #[test]
    fn enum_words_are_exact() {
        assert_eq!(check("mode", json!("a")), Ok(()));
        assert_eq!(check("mode", json!("b")), Ok(()));
        for wrong in ["A", "", "a ", "c"] {
            assert_eq!(
                check("mode", json!(wrong)),
                Err("`demo.mode` must be one of: a, b".into()),
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn text_goes_through_its_check() {
        assert_eq!(check("text", json!("anything at all")), Ok(()));
        assert_eq!(check("even", json!("ab")), Ok(()));
        assert_eq!(check("even", json!("")), Ok(()));
        assert_eq!(
            check("even", json!("abc")),
            Err("`demo.even`: needs an even length".into())
        );
    }

    #[test]
    fn lists_refuse_unknown_and_repeated_members() {
        assert_eq!(check("cards", json!([])), Ok(()), "empty");
        assert_eq!(check("cards", json!(["gpu", "cpu"])), Ok(()), "any order");
        assert_eq!(
            check("cards", json!(["cpu", "ram"])),
            Err("`demo.cards`: unknown `ram`; known: cpu, gpu".into())
        );
        assert!(check("cards", json!(["CPU"])).is_err(), "case-sensitive");
        assert_eq!(
            check("cards", json!(["cpu", "cpu"])),
            Err("`demo.cards` lists `cpu` twice".into())
        );
        assert_eq!(
            check("apps", json!(["com.a", "anything"])),
            Ok(()),
            "free words"
        );
        assert!(check("apps", json!(["com.a", "com.a"])).is_err());
    }

    /// With a space, a comma, Cyrillic letters, both kinds of brackets and a trailing space.
    const ODD_PATHS: [&str; 5] = [
        "/Users/a/Мої файли, 2026",
        r"C:\Users\Олена\My files, old",
        r"\\server\share\[x]",
        "d:/data",
        "/ends in a space ",
    ];

    #[test]
    fn paths_are_kept_as_given_and_must_be_absolute() {
        let folders = spec("folders");
        assert_eq!(check("folders", json!(ODD_PATHS)), Ok(()));
        for path in ODD_PATHS {
            assert_eq!(parse_text(&folders, path), Ok(json!([path])), "one path");
        }
        let list = json!(ODD_PATHS);
        assert_eq!(parse_text(&folders, &list.to_string()), Ok(list));
        for nothing in ["", "  ", "[]"] {
            assert_eq!(parse_text(&folders, nothing), Ok(json!([])));
        }
        for relative in [
            "secret",
            "./secret",
            "~/secret",
            r"\secret",
            "C:secret",
            "é:/secret",
            "",
        ] {
            let refused = check("folders", json!(["/a", relative])).unwrap_err();
            assert_eq!(refused, "`demo.folders` takes only absolute paths");
        }
        for (value, why) in [
            (json!(["/secret", "/secret"]), "lists a path twice"),
            (json!("/secret"), "must be a list of paths"),
            (json!(["/secret", 1]), "must be a list of paths"),
        ] {
            let refused = check("folders", value).unwrap_err();
            assert_eq!(refused, format!("`demo.folders` {why}"));
        }
        let broken = parse_text(&folders, r#"["/secret"#).unwrap_err();
        assert!(!broken.contains("secret"), "{broken}");
    }

    #[test]
    fn number_lists_are_checked_for_length_range_and_repeats() {
        assert_eq!(check("presets", json!([1])), Ok(()));
        assert_eq!(
            check("presets", json!([1, 50, 100])),
            Ok(()),
            "at the item limit"
        );
        assert_eq!(
            check("presets", json!([1, 2, 3, 4])),
            Err("`demo.presets` takes at most 3 numbers".into())
        );
        assert_eq!(
            check("presets", json!([])),
            Err("`demo.presets` needs at least one number".into())
        );
        assert_eq!(
            check("presets", json!([0])),
            Err("`demo.presets` must be at least 1".into())
        );
        assert_eq!(
            check("presets", json!([101])),
            Err("`demo.presets` must be at most 100".into())
        );
        assert_eq!(
            check("presets", json!([5, 5])),
            Err("`demo.presets` lists 5 twice".into())
        );
    }

    #[test]
    fn tables_are_never_set_directly() {
        let message = "`demo.rules` is a table; change it with the `demo.rule` command";
        for value in [json!({}), json!({ "a": "b" }), json!(null)] {
            assert_eq!(check("rules", value), Err(message.into()));
        }
        assert_eq!(parse_text(&spec("rules"), "x"), Err(message.into()));
    }

    #[test]
    fn text_input_becomes_the_spec_type() {
        let parse = |key: &str, text: &str| parse_text(&spec(key), text);
        assert_eq!(parse("on", "true"), Ok(json!(true)));
        assert_eq!(parse("on", "off"), Ok(json!(false)));
        assert_eq!(parse("on", " on "), Ok(json!(true)));
        assert_eq!(
            parse("on", "yes"),
            Err("`demo.on` must be true or false, got `yes`".into())
        );
        assert_eq!(
            parse("on", "1"),
            Err("`demo.on` must be true or false, got `1`".into())
        );
        assert_eq!(parse("count", "-3"), Ok(json!(-3)));
        assert_eq!(
            parse("count", "3.5"),
            Err("`demo.count` must be a whole number, got `3.5`".into())
        );
        assert_eq!(
            parse("count", ""),
            Err("`demo.count` must be a whole number, got ``".into())
        );
        assert_eq!(parse("mode", "b"), Ok(json!("b")));
        assert_eq!(
            parse("text", " a, b "),
            Ok(json!(" a, b ")),
            "text is kept as typed"
        );
        assert_eq!(parse("cards", "gpu, cpu"), Ok(json!(["gpu", "cpu"])));
        assert_eq!(parse("cards", " gpu ,, "), Ok(json!(["gpu"])));
        assert_eq!(parse("cards", ""), Ok(json!([])));
        assert_eq!(
            parse("cards", r#"["cpu", "gpu"]"#),
            Ok(json!(["cpu", "gpu"]))
        );
        assert!(parse("cards", "[cpu").is_err());
        assert_eq!(parse("presets", "5, 10"), Ok(json!([5, 10])));
        assert_eq!(parse("presets", "[5,10]"), Ok(json!([5, 10])));
        assert_eq!(
            parse("presets", "5, x"),
            Err("`demo.presets` must be a list of whole numbers, got `x`".into())
        );
    }

    #[test]
    fn write_then_read_round_trips_through_the_config_file_for_every_kind() {
        let dir = crate::test_dir("setting-round-trip");
        let path = dir.join("config.toml");
        let cases = [
            ("theme", json!("dark")),
            ("demo", json!(false)),
            ("on", json!(true)),
            ("count", json!(10)),
            ("mode", json!("b")),
            ("text", json!("ctrl+opt+cmd+v")),
            ("cards", json!(["gpu", "cpu"])),
            ("apps", json!([])),
            ("folders", json!(ODD_PATHS)),
            ("presets", json!([25, 5])),
        ];
        let mut settings = Settings::default();
        settings.set_key("demo", "future", 7);
        for (key, value) in &cases {
            let spec = spec(key);
            assert_eq!(read(&settings, &spec), spec.default, "{key} before");
            write(&mut settings, &spec, value).unwrap();
        }
        settings.save(&path).unwrap();
        let mut loaded = Settings::load(&path).unwrap();
        for (key, value) in &cases {
            assert_eq!(&read(&loaded, &spec(key)), value, "{key}");
        }
        assert_eq!(
            loaded.other["demo"]["future"].as_integer(),
            Some(7),
            "other keys stay"
        );
        for (key, _) in &cases {
            let spec = spec(key);
            write(&mut loaded, &spec, &spec.default.clone()).unwrap();
            assert_eq!(read(&loaded, &spec), spec.default, "{key} reset");
        }
    }

    #[test]
    fn write_refuses_an_invalid_value_and_changes_nothing() {
        let mut settings = Settings::default();
        assert!(write(&mut settings, &spec("count"), &json!(11)).is_err());
        assert!(write(&mut settings, &spec("theme"), &json!("purple")).is_err());
        assert!(write(&mut settings, &spec("rules"), &json!({})).is_err());
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn read_gives_a_stored_value_as_it_is() {
        let mut settings = Settings::default();
        settings.set_key("demo", "count", "many");
        assert_eq!(read(&settings, &spec("count")), json!("many"));
        settings
            .other
            .insert("demo".into(), toml::Value::Integer(1));
        assert_eq!(
            read(&settings, &spec("count")),
            json!(5),
            "a broken section reads as absent"
        );
    }

    fn with_privacy_write(on: bool) -> Settings {
        let mut settings = Settings::default();
        settings.set_key(AGENTS, PRIVACY_WRITE, on);
        settings
    }

    #[test]
    fn the_privacy_switch_is_off_unless_set_to_true() {
        assert!(!privacy_write(&Settings::default()));
        assert!(privacy_write(&with_privacy_write(true)));
        assert!(!privacy_write(&with_privacy_write(false)));
        let mut broken = Settings::default();
        broken.set_key(AGENTS, PRIVACY_WRITE, "yes");
        assert!(!privacy_write(&broken), "a broken value is off");
    }

    #[test]
    fn the_reveal_switch_is_off_unless_set_to_true() {
        let with = |value: toml::Value| {
            let mut settings = Settings::default();
            settings.set_key(AGENTS, REVEAL_PASSWORDS, value);
            settings
        };
        assert!(!reveal_passwords(&Settings::default()));
        assert!(reveal_passwords(&with(true.into())));
        assert!(!reveal_passwords(&with(false.into())));
        assert!(
            !reveal_passwords(&with("true".into())),
            "a broken value is off"
        );
        assert!(
            !privacy_write(&with(true.into())),
            "one switch does not turn on the other"
        );
    }

    #[test]
    fn the_agent_switches_live_on_the_agents_page() {
        for spec in agent_settings() {
            if spec.key == PERMISSIONS {
                assert_eq!(spec.place_text(), "Settings → Agents, in the agent's row");
                continue;
            }
            assert_eq!(
                spec.place_text(),
                format!("Settings → Agents → {}", spec.label)
            );
        }
    }

    #[test]
    fn a_user_only_setting_is_read_by_agents_and_written_only_by_the_user() {
        let spec = SettingSpec::new("demo", "auto", "Auto", Kind::Bool, json!(false), "Auto.")
            .user_only()
            .page("About");
        assert_eq!(spec.protection, Protection::UserOnly);
        for privacy_write in [false, true] {
            assert_eq!(check_write(&spec, Caller::Cli, privacy_write), Ok(()));
            assert!(!agent_writable(&spec, privacy_write));
            let refusal = check_write(&spec, Caller::Mcp, privacy_write).unwrap_err();
            assert!(refusal.starts_with("Refused:"), "{refusal}");
            assert!(refusal.contains("`demo.auto`"), "{refusal}");
            assert!(refusal.contains("Settings → About → Auto"), "{refusal}");
            assert!(
                !refusal.contains("privacy"),
                "not the privacy switch: {refusal}"
            );
        }
        let described = describe(&spec, &Settings::default());
        assert_eq!(described["protection"], json!("user_only"));
        assert_eq!(described["agent_writable"], json!(false));
        assert_eq!(described["value"], json!(false), "agents still read it");
    }

    #[test]
    fn agent_permissions_are_readable_by_all_and_writable_only_by_the_user() {
        let spec = agent_settings()
            .into_iter()
            .find(|spec| spec.key == PERMISSIONS)
            .unwrap();
        assert_eq!(spec.protection, Protection::AgentSwitch);
        assert!(matches!(spec.kind, Kind::Table { command: PERMIT }));
        for privacy_write in [false, true] {
            assert!(check_write(&spec, Caller::Cli, privacy_write).is_ok());
            let refusal = check_write(&spec, Caller::Mcp, privacy_write).unwrap_err();
            assert!(refusal.starts_with("Refused:"), "{refusal}");
            assert!(refusal.contains("Settings → Agents"), "{refusal}");
        }
        let mut settings = Settings::default();
        set_agent_permission(&mut settings, "codex", Some(AgentPermission::ALLOWED));
        assert_eq!(
            describe(&spec, &settings)["value"],
            json!({ "codex": { "decision": "allowed", "clipboard_reads": false } })
        );
    }

    #[test]
    fn an_agent_record_round_trips_and_keeps_the_switches() {
        let mut settings: Settings =
            toml::from_str("[agents]\nprivacy_write = true\nfuture = 1\n").unwrap();
        assert_eq!(
            agent_permission(&settings, "codex"),
            AgentPermission::default()
        );
        let reads = AgentPermission {
            clipboard_reads: true,
            ..AgentPermission::ALLOWED
        };
        set_agent_permission(&mut settings, "codex", Some(reads));
        set_agent_permission(&mut settings, "unnamed", Some(AgentPermission::DENIED));
        let text = toml::to_string(&settings).unwrap();
        assert!(
            text.contains(
                "[agents.permissions.codex]\nclipboard_reads = true\ndecision = \"allowed\""
            ),
            "{text}"
        );
        let again: Settings = toml::from_str(&text).unwrap();
        assert_eq!(agent_permission(&again, "codex"), reads);
        assert_eq!(agent_permission(&again, "unnamed"), AgentPermission::DENIED);
        assert!(privacy_write(&again));
        set_agent_permission(&mut settings, "codex", None);
        set_agent_permission(&mut settings, "unnamed", None);
        let text = toml::to_string(&settings).unwrap();
        assert!(!text.contains("permissions"), "an empty table goes: {text}");
        assert!(text.contains("future = 1"), "{text}");
    }

    #[test]
    fn one_bad_agents_value_spoils_only_itself() {
        let text = "[other]\nkept = \"as is\"\n\n[agents]\nprivacy_write = \"yes\"\n\
                    reveal_passwords = true\n\n[agents.permissions.codex]\ndecision = \"allow\"\n\n\
                    [agents.permissions.cursor]\ndecision = \"allowed\"\n\n\
                    [agents.permissions.unnamed]\ndecision = \"denied\"\n";
        let mut settings: Settings = toml::from_str(text).unwrap();
        assert_eq!(
            agent_permission(&settings, "codex"),
            AgentPermission::default()
        );
        assert_eq!(
            agent_permission(&settings, "cursor"),
            AgentPermission::ALLOWED
        );
        assert_eq!(
            agent_permission(&settings, "unnamed"),
            AgentPermission::DENIED
        );
        assert!(!privacy_write(&settings), "a bad switch is off");
        assert!(
            reveal_passwords(&settings),
            "the good switch next to it reads"
        );

        set_agent_permission(&mut settings, "codex", Some(AgentPermission::ALLOWED));
        let again: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(agent_permission(&again, "codex"), AgentPermission::ALLOWED);
        assert_eq!(agent_permission(&again, "cursor"), AgentPermission::ALLOWED);
        assert_eq!(
            again.other["agents"]["privacy_write"].as_str(),
            Some("yes"),
            "a value Toolcrab does not read is kept"
        );
        assert_eq!(again.other["other"], settings.other["other"]);
    }

    #[test]
    fn the_guard_follows_caller_class_and_switch() {
        let open = spec("on");
        let privacy = spec("on").privacy();
        let switch = spec(PRIVACY_WRITE);
        for privacy_write in [false, true] {
            assert!(check_write(&open, Caller::Mcp, privacy_write).is_ok());
            for spec in [&open, &privacy, &switch] {
                assert!(
                    check_write(spec, Caller::Cli, privacy_write).is_ok(),
                    "the CLI may"
                );
            }
            assert!(
                check_write(&switch, Caller::Mcp, privacy_write).is_err(),
                "never"
            );
        }
        assert!(check_write(&privacy, Caller::Mcp, false).is_err());
        assert!(check_write(&privacy, Caller::Mcp, true).is_ok());
    }

    #[test]
    fn refusals_name_the_setting_and_where_the_user_changes_it() {
        let privacy = spec("on").privacy().page("Demo page");
        let message = check_write(&privacy, Caller::Mcp, false).unwrap_err();
        assert!(message.contains("`demo.on`"), "{message}");
        assert!(message.contains("Settings → Demo page → Demo"), "{message}");
        assert!(
            message.contains("“Agents may change privacy settings”"),
            "{message}"
        );
        let switch = spec(PRIVACY_WRITE);
        let message = check_write(&switch, Caller::Mcp, true).unwrap_err();
        assert!(message.contains("`agents.privacy_write`"), "{message}");
        assert!(message.contains("only the user can change it"), "{message}");
    }

    #[test]
    fn agent_writable_follows_the_class() {
        assert!(agent_writable(&spec("on"), false));
        assert!(!agent_writable(&spec("on").privacy(), false));
        assert!(agent_writable(&spec("on").privacy(), true));
        assert!(!agent_writable(&spec(PRIVACY_WRITE), true));
    }

    #[test]
    fn describe_gives_type_value_default_and_agent_access() {
        let mut settings = with_privacy_write(true);
        settings.set_key("demo", "count", 7);
        let shown = describe(&spec("count"), &settings);
        assert_eq!(shown["name"], "demo.count");
        assert_eq!(shown["type"], "integer");
        assert_eq!(
            (shown["min"].clone(), shown["max"].clone()),
            (json!(1), json!(10))
        );
        assert_eq!(shown["value"], 7);
        assert_eq!(shown["default"], 5);
        assert_eq!(shown["protection"], "open");
        assert_eq!(shown["agent_writable"], true);
        assert!(shown.get("applies").is_none());
        let privacy = describe(
            &spec("cards").privacy().restart("after a restart"),
            &settings,
        );
        assert_eq!(privacy["choices"], json!(["cpu", "gpu"]));
        assert_eq!(privacy["agent_writable"], true, "the switch is on");
        assert_eq!(privacy["applies"], "after a restart");
        let off = describe(&spec("cards").privacy(), &Settings::default());
        assert_eq!(off["agent_writable"], false);
        assert_eq!(describe(&spec("rules"), &settings)["command"], "demo.rule");
        assert_eq!(
            describe(&spec("theme"), &settings)["place"],
            "Settings → General → Theme"
        );
    }

    #[test]
    fn every_demo_default_is_valid() {
        for spec in specs()
            .iter()
            .filter(|spec| !matches!(spec.kind, Kind::Table { .. }))
        {
            assert_eq!(validate(spec, &spec.default), Ok(()), "{}", spec.name());
        }
    }
}
