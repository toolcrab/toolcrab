//! Per-agent permission: whether the user allowed the agent a call's label names
//! (`[agents.permissions.<key>]`, [`setting::AgentPermission`]) and the question the app asks the
//! first time an agent it was not told about calls. The decision is pure ([`decide`]); the
//! questions waiting for an answer live in memory ([`Questions`]) and show as attention items that
//! open the Agents page, where the user answers. The label is the shim's claim, so this keeps
//! well-behaved agents apart; it is no boundary against a hostile local program.

use gpui::{App, Global};
use serde_json::{Value, json};
use toolcrab_core::setting::{self, AgentPermission, Decision};
use toolcrab_core::{AgentLabel, Caller, Command, CommandError, CommandSpec, ErrorCode};
use toolcrab_ui::attention::{Item, Target, Tone};
use toolcrab_ui::{key, t};

use super::{AGENTS, AgentId};

/// The one record every unnamed agent and every label this build does not know shares.
pub const UNNAMED: &str = "unnamed";
/// The attention source of the questions.
pub const SOURCE: &str = "agents";

/// The known agent `label` names; `None` for no label or one this build does not know (such
/// as [`UNNAMED`]). Every "known agent, else unnamed" choice goes through it.
pub fn known(label: Option<&str>) -> Option<AgentId> {
    label.and_then(AgentId::from_label)
}

/// The record key of a call labelled `label`: a known agent's id, else [`UNNAMED`].
pub fn key(label: Option<&AgentLabel>) -> &'static str {
    known(label.map(AgentLabel::as_str)).map_or(UNNAMED, AgentId::as_str)
}

/// Every record key: the known agents' ids, then [`UNNAMED`].
pub fn keys() -> impl Iterator<Item = &'static str> {
    AGENTS
        .iter()
        .map(|agent| agent.id.as_str())
        .chain([UNNAMED])
}

/// The English name of agent `key` for an agent's error text.
fn english_name(key: &str) -> String {
    match known(Some(key)) {
        Some(id) => id.agent().name.to_string(),
        None => "this unnamed agent".to_string(),
    }
}

/// The name of agent `key` in the user's language.
pub fn name(key: &str) -> String {
    name_in(key, &toolcrab_ui::i18n::locale())
}

pub fn name_in(key: &str, locale: &str) -> String {
    match known(Some(key)) {
        Some(id) => id.agent().name.to_string(),
        None => toolcrab_ui::i18n::text_in(locale, key!("settings.agents.permission.unnamed"), &[]),
    }
}

/// What happens to a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It goes on to the guard of the `[agents]` switches.
    Run,
    Refuse(CommandError),
    /// Refused, and the user is asked about the agent.
    Ask(CommandError),
    /// Refused unless the user allows this one call ([`super::once`]); the guard still applies.
    Confirm(CommandError),
}

/// The verdict on a call by `caller` from agent `key` with record `permission`, of a command whose
/// answer carries what the user copied (`reads_content`, [`toolcrab_core::Rules::reads_content`]).
pub fn decide(
    caller: Caller,
    key: &str,
    permission: AgentPermission,
    reads_content: bool,
) -> Verdict {
    if caller == Caller::Cli {
        return Verdict::Run;
    }
    let who = english_name(key);
    match permission.decision {
        None => Verdict::Ask(CommandError::new(
            ErrorCode::AgentNotAllowed,
            format!(
                "Refused: the user has not allowed {who} to use Toolcrab yet. Toolcrab now asks \
                 the user; once they allow it in Toolcrab (Settings → Agents), try again."
            ),
        )),
        Some(Decision::Denied) => Verdict::Refuse(CommandError::new(
            ErrorCode::AgentDenied,
            format!(
                "Refused: the user denied {who} in Toolcrab, so it may not use Toolcrab. Only \
                 the user can change that, in Toolcrab (Settings → Agents)."
            ),
        )),
        Some(Decision::Allowed) if reads_content && !permission.clipboard_reads => {
            Verdict::Confirm(CommandError::new(
                ErrorCode::Failed,
                format!(
                    "Refused: {who} may not read the clipboard history. Only the user can allow \
                     it, with “May read clipboard history” in its row in Toolcrab (Settings → \
                     Agents). Tell the user what you need and let them decide."
                ),
            ))
        }
        Some(Decision::Allowed) => Verdict::Run,
    }
}

/// The agents asked about and not answered yet, oldest first; each at most once.
#[derive(Debug, Default)]
pub struct Questions(Vec<&'static str>);

impl Global for Questions {}

impl Questions {
    /// Asks about `key` unless it is asked already; true when it is new.
    pub fn raise(&mut self, key: &'static str) -> bool {
        if self.0.contains(&key) {
            return false;
        }
        self.0.push(key);
        true
    }

    pub fn forget(&mut self, key: &str) {
        self.0.retain(|asked| *asked != key);
    }

    pub fn asked(&self) -> &[&'static str] {
        &self.0
    }
}

/// Asks the user about agent `key` once: an attention item until it is answered.
pub fn ask(key: &'static str, cx: &mut App) {
    if cx.default_global::<Questions>().raise(key) {
        cx.refresh_windows();
    }
}

/// The agents waiting for an answer now: asked and still without a decision.
pub fn waiting(cx: &App) -> Vec<&'static str> {
    let settings = crate::settings::get(cx);
    cx.try_global::<Questions>()
        .map(|questions| questions.asked())
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|key| setting::agent_permission(settings, key).decision.is_none())
        .collect()
}

/// Stores the user's `permission` for agent `key` (`None` forgets the record) and drops its
/// question; a changed record also drops its "Allow once" requests. The user's path: no guard.
pub fn store(key: &str, permission: Option<AgentPermission>, cx: &mut App) {
    let before = setting::agent_permission(crate::settings::get(cx), key);
    crate::settings::update(cx, |settings| {
        setting::set_agent_permission(settings, key, permission);
    });
    if setting::agent_permission(crate::settings::get(cx), key) != before {
        cx.default_global::<super::once::Once>().forget(key);
    }
    cx.default_global::<Questions>().forget(key);
    cx.refresh_windows();
}

/// The attention items for the agents in `waiting`: "Allow `<agent>` to use Toolcrab?" (or the
/// question about unnamed agents), opening the Agents page.
pub fn attention_items(waiting: &[&'static str]) -> Vec<Item> {
    waiting
        .iter()
        .map(|&key| {
            let (id, text) = match known(Some(key)) {
                Some(_) => (
                    "agents.question",
                    t!("attention.agents.question", agent = name(key)),
                ),
                None => (
                    "agents.question_unnamed",
                    t!("attention.agents.question_unnamed"),
                ),
            };
            Item {
                source: SOURCE,
                id,
                count: None,
                file: None,
                agent: Some(key.to_string()),
                tone: Tone::Warning,
                text,
                target: Target::SettingsPage(crate::settings_window::SettingsPage::AGENTS.0),
                activity: None,
                action: None,
                dismissible: false,
                version: None,
            }
        })
        .collect()
}

/// The spec of `agents.permit`, the CLI's way to change a record; agents are refused it like any
/// change of a [`setting::Protection::AgentSwitch`] setting.
pub fn spec() -> CommandSpec {
    let keys: Vec<&str> = keys().collect();
    CommandSpec {
        name: setting::PERMIT.into(),
        description: "Allow or deny one agent in Toolcrab. Only the user may run it, never an \
                      agent."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "agent": {
                    "type": "string",
                    "enum": keys,
                    "description": "The agent's id, or unnamed for every agent without a known id.",
                },
                "decision": {
                    "type": "string",
                    "enum": ["allowed", "denied", "forget"],
                    "description": "allowed, denied, or forget (ask again at its next call).",
                },
                "clipboard_reads": {
                    "type": "boolean",
                    "description": "Whether an allowed agent may read the clipboard history (default false).",
                },
            },
            "required": ["agent", "decision"],
            "x-positional": ["agent", "decision"],
        }),
        effect: toolcrab_core::Effect::Idempotent,
        rules: Default::default(),
    }
    .logs(toolcrab_core::LogArgs::All)
    .user_only()
}

/// The record `agents.permit` with `args` (already checked against [`spec`]) stores.
fn permitted(args: &Value) -> Result<(&'static str, Option<AgentPermission>), String> {
    let wanted = args["agent"].as_str().unwrap_or_default();
    let key = keys()
        .find(|key| *key == wanted)
        .ok_or_else(|| format!("unknown agent `{wanted}`"))?;
    let clipboard_reads = args["clipboard_reads"].as_bool().unwrap_or(false);
    let permission = match args["decision"].as_str() {
        Some("allowed") => Some(AgentPermission {
            clipboard_reads,
            ..AgentPermission::ALLOWED
        }),
        Some("denied") if clipboard_reads => {
            return Err("a denied agent cannot read the clipboard history".into());
        }
        Some("denied") => Some(AgentPermission::DENIED),
        Some("forget") => None,
        other => return Err(format!("unknown decision `{}`", other.unwrap_or_default())),
    };
    Ok((key, permission))
}

/// Runs `agents.permit` for `caller` (the guard refuses an agent before anything changes).
pub fn run(
    command: &Command,
    caller: Caller,
    specs: &[setting::SettingSpec],
    cx: &mut App,
) -> Result<Value, CommandError> {
    let invalid = |message: String| CommandError::new(ErrorCode::InvalidArgs, message);
    toolcrab_core::validate_args(&spec(), &command.args).map_err(invalid)?;
    crate::settings_commands::check_table_command(
        specs,
        setting::PERMIT,
        caller,
        setting::privacy_write(crate::settings::get(cx)),
    )
    .map_err(|message| CommandError::new(ErrorCode::Failed, message))?;
    let (key, permission) = permitted(&command.args).map_err(invalid)?;
    store(key, permission, cx);
    Ok(json!({
        "agent": key,
        "decision": permission.and_then(|p| p.decision),
        "clipboard_reads": permission.is_some_and(|p| p.clipboard_reads),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str) -> Option<AgentLabel> {
        AgentLabel::new(text)
    }

    #[test]
    fn a_known_label_is_its_own_key_and_every_other_shares_one() {
        assert_eq!(key(label("codex").as_ref()), "codex");
        assert_eq!(key(label("claude_code").as_ref()), "claude_code");
        assert_eq!(key(None), UNNAMED);
        assert_eq!(key(label("future-agent").as_ref()), UNNAMED);
        assert_eq!(key(label(UNNAMED).as_ref()), UNNAMED);
        assert_eq!(keys().count(), AGENTS.len() + 1);
    }

    #[test]
    fn the_decision_covers_every_caller_record_and_command_class() {
        let records = [
            None,
            Some((Decision::Allowed, false)),
            Some((Decision::Allowed, true)),
            Some((Decision::Denied, false)),
            Some((Decision::Denied, true)),
        ];
        for key in ["codex", UNNAMED] {
            for record in records {
                let permission = AgentPermission {
                    decision: record.map(|(decision, _)| decision),
                    clipboard_reads: record.is_some_and(|(_, reads)| reads),
                };
                for reads_content in [false, true] {
                    let cli = decide(Caller::Cli, key, permission, reads_content);
                    assert_eq!(cli, Verdict::Run, "the CLI is never asked");
                    let verdict = decide(Caller::Mcp, key, permission, reads_content);
                    let code = |verdict: &Verdict| match verdict {
                        Verdict::Run => None,
                        Verdict::Refuse(error) | Verdict::Ask(error) | Verdict::Confirm(error) => {
                            assert!(error.message.starts_with("Refused: "), "{error:?}");
                            Some(error.code)
                        }
                    };
                    let want = match record {
                        None => Some(ErrorCode::AgentNotAllowed),
                        Some((Decision::Denied, _)) => Some(ErrorCode::AgentDenied),
                        Some((Decision::Allowed, reads)) if reads_content && !reads => {
                            Some(ErrorCode::Failed)
                        }
                        Some((Decision::Allowed, _)) => None,
                    };
                    assert_eq!(code(&verdict), want, "{key} {record:?} {reads_content}");
                    assert_eq!(
                        matches!(verdict, Verdict::Ask(_)),
                        record.is_none(),
                        "only an agent not asked yet is asked about"
                    );
                    assert_eq!(
                        matches!(verdict, Verdict::Confirm(_)),
                        want == Some(ErrorCode::Failed),
                        "only a clipboard read may be allowed once"
                    );
                }
            }
        }
    }

    #[test]
    fn the_refusals_name_the_agent_and_where_the_user_decides() {
        let ask = decide(Caller::Mcp, "codex", AgentPermission::default(), false);
        let Verdict::Ask(error) = ask else {
            panic!("{ask:?}")
        };
        assert_eq!(
            error.message,
            "Refused: the user has not allowed Codex to use Toolcrab yet. Toolcrab now asks the \
             user; once they allow it in Toolcrab (Settings → Agents), try again."
        );
        let denied = decide(Caller::Mcp, UNNAMED, AgentPermission::DENIED, false);
        let Verdict::Refuse(error) = denied else {
            panic!("{denied:?}")
        };
        assert_eq!(
            error.message,
            "Refused: the user denied this unnamed agent in Toolcrab, so it may not use \
             Toolcrab. Only the user can change that, in Toolcrab (Settings → Agents)."
        );
    }

    #[test]
    fn a_question_is_raised_once_per_key_until_it_is_dropped() {
        let mut questions = Questions::default();
        assert!(questions.raise("codex"));
        assert!(!questions.raise("codex"), "a second call asks nothing new");
        assert!(questions.raise(UNNAMED));
        assert!(!questions.raise(UNNAMED));
        assert_eq!(questions.asked(), ["codex", UNNAMED]);
        questions.forget("codex");
        assert_eq!(questions.asked(), [UNNAMED]);
        assert!(questions.raise("codex"), "asked again after it was dropped");
    }

    #[test]
    fn each_waiting_agent_is_one_item_that_opens_the_agents_page() {
        let items = attention_items(&["codex", UNNAMED]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "Allow Codex to use Toolcrab?");
        assert_eq!(items[1].text, "Allow unnamed agents to use Toolcrab?");
        assert_eq!(items[0].id, "agents.question");
        assert_eq!(items[1].id, "agents.question_unnamed");
        for item in &items {
            assert_eq!(item.source, SOURCE);
            assert_eq!(
                item.target,
                Target::SettingsPage(crate::settings_window::SettingsPage::AGENTS.0)
            );
        }
        assert!(attention_items(&[]).is_empty());
    }

    #[test]
    fn the_english_listing_names_the_agent_in_english_whatever_the_ui_language() {
        let mut attention = toolcrab_ui::attention::Attention::default();
        let ukrainian = attention_items(&["codex", UNNAMED])
            .into_iter()
            .map(|item| Item {
                text: crate::attention::text_in(&item, "uk"),
                ..item
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ukrainian[1].agent.as_deref(),
            Some(UNNAMED),
            "the key, not a name"
        );
        assert_eq!(
            ukrainian[1].text,
            "Дозволити агентам без назви користуватися Toolcrab?"
        );
        attention.set(SOURCE, ukrainian);
        let listing = crate::attention::listing(&attention);
        assert_eq!(listing["items"][0]["text"], "Allow Codex to use Toolcrab?");
        assert_eq!(
            listing["items"][1]["text"],
            "Allow unnamed agents to use Toolcrab?"
        );
        assert_eq!(name_in(UNNAMED, "uk"), "Агенти без назви");
    }

    #[test]
    fn permit_reads_its_arguments_into_a_record() {
        let read = |args: Value| permitted(&args);
        assert_eq!(
            read(json!({ "agent": "codex", "decision": "allowed" })),
            Ok(("codex", Some(AgentPermission::ALLOWED)))
        );
        assert_eq!(
            read(json!({ "agent": UNNAMED, "decision": "allowed", "clipboard_reads": true })),
            Ok((
                UNNAMED,
                Some(AgentPermission {
                    clipboard_reads: true,
                    ..AgentPermission::ALLOWED
                })
            ))
        );
        assert_eq!(
            read(json!({ "agent": "codex", "decision": "denied" })),
            Ok(("codex", Some(AgentPermission::DENIED)))
        );
        assert_eq!(
            read(json!({ "agent": "codex", "decision": "forget" })),
            Ok(("codex", None))
        );
        assert!(
            read(json!({ "agent": "codex", "decision": "denied", "clipboard_reads": true }))
                .is_err()
        );
        assert!(read(json!({ "agent": "nope", "decision": "allowed" })).is_err());
    }
}
