//! The app's settings registry (each module's declarations, collected here), the
//! `settings.list`, `settings.get`, `settings.set` and `settings.reset` commands and
//! `toolcrab.capabilities` for the CLI and agents. A change is checked, stored and applied at
//! once (`change`); the Settings window writes through the same path (`change_by_user`). Writes from
//! an agent pass the guard of `toolcrab_core::setting::check_write`, also for the commands
//! that edit a protected table; any other call of an agent needs the switches its command's
//! spec declares (`CommandSpec::gated`, checked in `check_agent_call`).

use std::time::Instant;

use gpui::{App, BorrowAppContext};
use serde_json::{Value, json};
use toolcrab_core::setting::{self, Kind, SettingSpec};
use toolcrab_core::{
    COMMANDS_COMMAND, Caller, Command, CommandError, CommandSpec, Effect, ErrorCode, FeatureInfo,
    LogArgs, Settings, When, validate_args,
};
use toolcrab_platform::Capability;
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::sortable::merge_shown;

use crate::agents::once::{self, Call, Once, Rule};
use crate::{Features, island, settings};

pub const LIST: &str = "settings.list";
pub const GET: &str = "settings.get";
pub const SET: &str = "settings.set";
pub const RESET: &str = "settings.reset";
pub const CAPABILITIES: &str = "toolcrab.capabilities";

/// The `[features]` section: one switch per feature.
const FEATURES: &str = "features";

/// Every setting of the app, grouped by section.
pub fn all(features: &[FeatureInfo]) -> Vec<SettingSpec> {
    let mut specs = vec![crate::theme::setting()];
    for feature in features {
        let default = Settings::default().feature_enabled(feature.id);
        let spec = SettingSpec::new(
            FEATURES,
            feature.id,
            feature.name,
            Kind::Bool,
            json!(default),
            feature.description,
        )
        .page("Modules");
        specs.push(if feature.private_switch {
            spec.privacy()
        } else {
            spec
        });
    }
    specs.push(crate::capture::setting());
    specs.push(crate::tabs::setting());
    specs.push(crate::language::setting());
    specs.extend(crate::theme::name_settings());
    specs.extend(crate::backdrop::settings());
    specs.push(crate::tray::setting());
    specs.push(crate::login_item::setting());
    specs.extend(crate::update::settings());
    specs.push(crate::move_app::setting());
    specs.push(crate::quick::setting(crate::quick::Place::Popover));
    specs.push(crate::popover::setting());
    specs.extend(toolcrab_island::settings(&crate::popover::section_ids()));
    specs.push(crate::quick::setting(crate::quick::Place::Island));
    specs.extend(crate::widgets::settings(crate::widgets::Place::Island));
    specs.extend(crate::widgets::settings(crate::widgets::Place::Home));
    let mut features = feature_settings(&crate::features::uis());
    // The pill's keys follow the clipboard's in `[selection]`.
    let after_selection = features
        .iter()
        .rposition(|spec| spec.section == toolcrab_clipboard::SELECTION)
        .map_or(features.len(), |at| at + 1);
    features.splice(
        after_selection..after_selection,
        crate::pill::settings::settings(),
    );
    specs.extend(features);
    specs.extend(setting::agent_settings());
    specs
}

/// The features' own settings, in the order of their settings pages (a feature without a page
/// last).
fn feature_settings(uis: &UiRegistry) -> Vec<SettingSpec> {
    let mut uis: Vec<_> = uis.iter().collect();
    uis.sort_by_key(|ui| ui.settings_page().map_or(u32::MAX, |page| page.rank));
    uis.iter().flat_map(|ui| ui.settings()).collect()
}

/// The settings commands and `toolcrab.capabilities`, for the command list and the MCP tools.
pub fn specs() -> Vec<CommandSpec> {
    let name = json!({
        "type": "string",
        "description": "The setting as section.key, such as clipboard.privacy (theme has no section)",
    });
    let one = |command: &str, description: &str, effect: Effect| CommandSpec {
        name: command.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": { "key": name },
            "required": ["key"],
            "x-positional": ["key"],
        }),
        effect,
        rules: Default::default(),
    };
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List Toolcrab's settings with their current values. Each also has its type, \
                          default, description and whether agents may change it."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "section": { "type": "string", "description": "Only this section, such as clipboard" },
                },
                "x-positional": ["section"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        one(
            GET,
            "Show one setting with its value and what it may be.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: SET.into(),
            description: "Change one Toolcrab setting. It applies at once, like in the Settings window. \
                          Agents may not change privacy settings unless the user allows it, nor \
                          the switches about agents."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "key": name,
                    // No `type`: an agent may send the JSON type itself (see the description).
                    "value": {
                        "description": "The new value, as the setting's type (see settings.list): \
                                        true or false, a whole number, a word, or a list of words or \
                                        numbers. Text works too: \"true\", \"800\", or a list as \
                                        comma-separated words (\"gpu,cpu\"). Not null and not an object.",
                    },
                },
                "required": ["key", "value"],
                "x-positional": ["key", "value"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::Setting {
            key: "key",
            value: Some("value"),
        }),
        one(
            RESET,
            "Reset one setting to its default.",
            Effect::Destructive,
        )
        .logs(LogArgs::Setting {
            key: "key",
            value: None,
        }),
        CommandSpec::without_params(
            CAPABILITIES,
            "Describe everything Toolcrab offers in one answer. It holds the app version, which modules are on, \
             every command with its parameters and annotations, and every setting with its \
             value and allowed values. Contains no clipboard content.",
            Effect::ReadOnly,
        ),
    ]
}

/// The commands the app itself runs, next to the features': the settings commands,
/// `toolcrab.capabilities`, the commands for its windows (`ui_commands`), `agents.log`,
/// `events.list` and `report.open`, whatever this system offers.
pub fn app_specs() -> Vec<CommandSpec> {
    app_specs_on(&toolcrab_platform::Capabilities::ALL)
}

/// `app_specs` where the session offers `capabilities` (`ui_commands::specs_on`): what the app
/// offers the CLI and agents.
pub fn app_specs_on(capabilities: &toolcrab_platform::Capabilities) -> Vec<CommandSpec> {
    let mut all = specs();
    all.extend(crate::ui_commands::specs_on(capabilities));
    all.push(crate::agent_log::spec());
    all.push(crate::events::spec());
    all.push(crate::agents::permission::spec());
    all.extend(crate::update::specs());
    all.push(crate::crash::agent_report::spec());
    all
}

/// Runs a command that arrived over the socket: the settings and window commands here, every
/// other one through the feature registry. `commands` lists both. The CLI's path; an allowed
/// agent's call goes through [`dispatch_agent`].
pub fn dispatch(command: Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    dispatch_as(command, caller, None, cx)
}

/// [`dispatch`] for an allowed agent's `call`, whose guard is [`check_agent_call`].
pub fn dispatch_agent(command: Command, call: Call, cx: &mut App) -> Result<Value, CommandError> {
    dispatch_as(command, Caller::Mcp, Some(call), cx)
}

fn dispatch_as(
    command: Command,
    caller: Caller,
    call: Option<Call>,
    cx: &mut App,
) -> Result<Value, CommandError> {
    match caller {
        Caller::Cli => run_as(command, caller, call, cx),
        Caller::Mcp => {
            toolcrab_ui::opener::run_for_agent(cx, |cx| run_as(command, caller, call, cx))
        }
    }
}

fn run_as(
    command: Command,
    caller: Caller,
    call: Option<Call>,
    cx: &mut App,
) -> Result<Value, CommandError> {
    if command.name == COMMANDS_COMMAND {
        let mut list = cx.global_mut::<Features>().0.dispatch(command)?;
        if let Value::Array(items) = &mut list {
            let offered = app_specs_on(&toolcrab_platform::capabilities());
            items.extend(offered.iter().map(|spec| json!(spec)));
        }
        return Ok(list);
    }
    if command.name == CAPABILITIES {
        let spec = specs().into_iter().find(|spec| spec.name == CAPABILITIES);
        validate_args(&spec.expect("declared above"), &command.args).map_err(invalid)?;
        let registry = &cx.global::<Features>().0;
        let offered = toolcrab_platform::capabilities();
        let mut commands = registry.commands();
        commands.extend(app_specs_on(&offered));
        let lacks = crate::settings_window::setting_lacks(&offered);
        let settings = list(&all_now(cx), None, settings::get(cx), &lacks, &offered)?;
        return Ok(capabilities(
            &registry.features(),
            &offered,
            &commands,
            settings,
        ));
    }
    if command.name.starts_with("settings.") {
        return run(command, caller, cx);
    }
    if command.name == crate::agent_log::LOG {
        return crate::agent_log::run(&command, cx);
    }
    if command.name == crate::events::LIST {
        let clipboard = match &call {
            Some(call) => setting::agent_permission(settings::get(cx), call.key).clipboard_reads,
            None => caller == Caller::Cli,
        };
        return crate::events::run(&command, clipboard, cx);
    }
    if command.name == setting::PERMIT {
        return crate::agents::permission::run(&command, caller, &all_now(cx), cx);
    }
    if command.name == crate::crash::agent_report::OPEN {
        return crate::crash::agent_report::run(&command, call.map(|call| call.key), cx);
    }
    if crate::ui_commands::handles(&command.name) {
        return crate::ui_commands::run(command, caller, cx);
    }
    if crate::update::handles(&command.name) {
        if caller != Caller::Cli
            && let Some(refusal) = user_only_refusal(declared(&command.name), &command.args)
        {
            return Err(failed(refusal));
        }
        return crate::update::run(&command, cx);
    }
    if let Some(error) = unsupported(&command.name, &toolcrab_platform::capabilities()) {
        return Err(error);
    }
    let spec = declared(&command.name);
    let clipboard = cx
        .try_global::<toolcrab_clipboard::ui::contract::ClipboardUi>()
        .map(|ui| ui.0.read(cx).handle().clone());
    let sent = command.args.clone();
    let command = match (&clipboard, names_entry(spec)) {
        (Some(clipboard), Some(arg)) => by_lasting_name(command, arg, &clipboard.entries())?,
        _ => command,
    };
    let names_private = |wanted: &str| {
        clipboard
            .as_ref()
            .is_some_and(|c| c.names_likely_password(wanted))
    };
    let specs = all_now(cx);
    let Some(call) = call else {
        // Only the CLI comes here today; the guard stays for any other caller.
        check_agent_command(
            &specs,
            spec,
            &command,
            caller,
            settings::get(cx),
            &names_private,
        )
        .map_err(failed)?;
        return cx.global_mut::<Features>().0.dispatch(command);
    };
    let agent = call.key;
    let running = command
        .name
        .split_once('.')
        .is_some_and(|(feature, _)| cx.global::<Features>().0.is_running(feature));
    let (checked, recorded) = cx.update_default_global::<Once, _>(|once, cx| {
        let cx: &App = cx;
        let compared = || {
            let entries = clipboard.as_ref().map(|clipboard| clipboard.entries());
            compared_args(spec, &command, running, entries.as_deref())
        };
        let summary = || crate::agent_log::call_summary(&command.name, &sent, cx);
        let before = once.recorded();
        let asking = Asking {
            call,
            compared: &compared,
            summary: &summary,
            now: Instant::now(),
        };
        let checked = check_agent_call(
            &specs,
            spec,
            &command,
            settings::get(cx),
            &names_private,
            asking,
            once,
        );
        (checked, once.recorded() != before)
    });
    if recorded {
        once::redraw_now_and_at_expiry(cx);
    }
    let mut command = command;
    if let Some(granted) = checked? {
        command.args = granted;
    }
    // An agent's clipboard deletes are held so the user can bring them back; its dictation
    // stops and retries never press Enter.
    toolcrab_core::as_agent(agent, || cx.global_mut::<Features>().0.dispatch(command))
}

/// Why feature command `name` cannot run where the session offers `capabilities`: its feature
/// or the command needs what the session lacks (the registry's own answer, given before the
/// agent guard so it never names a switch this system hides); `None` otherwise.
fn unsupported(name: &str, capabilities: &toolcrab_platform::Capabilities) -> Option<CommandError> {
    let (feature, _) = name.split_once('.')?;
    let lacking = |needs: Option<toolcrab_platform::Capability>| {
        needs.filter(|capability| !capabilities.offers(Some(*capability)))
    };
    if let Some(capability) = lacking(crate::features::needs(feature)) {
        return Some(CommandError::unsupported(
            &format!("feature `{feature}`"),
            capability,
        ));
    }
    let capability = lacking(declared(name)?.rules.needs)?;
    Some(CommandError::unsupported(
        &format!("command `{name}`"),
        capability,
    ))
}

/// The spec of `name` among every feature's commands, running or not, and the app's.
pub(crate) fn declared(name: &str) -> Option<&'static CommandSpec> {
    static ALL: std::sync::OnceLock<Vec<CommandSpec>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .chain(app_specs())
            .collect()
    })
    .iter()
    .find(|spec| spec.name == name)
}

/// The property of a command whose entry the guard judges (`When::NamesPrivate`).
fn names_entry(spec: Option<&CommandSpec>) -> Option<&'static str> {
    spec?.rules.gates.iter().find_map(|gate| match gate.when {
        When::NamesPrivate(arg) => Some(arg),
        _ => None,
    })
}

/// `command` with the clipboard entry its `arg` names in `entries` given by its lasting name,
/// so the guard and the handler, each with its own look at the history, mean the same entry.
fn by_lasting_name(
    command: Command,
    arg: &str,
    entries: &[toolcrab_clipboard::service::Entry],
) -> Result<Command, CommandError> {
    let mut command = command;
    if let Some(wanted) = command.args[arg].as_str() {
        let name = toolcrab_clipboard::lasting_name(entries, wanted)
            .map_err(|error| failed(format!("{error:#}")))?;
        command.args[arg] = json!(name);
    }
    Ok(command)
}

/// The property whose clipboard entry a grant to allow a call once is matched by: the one the
/// guard judges, else the `entry` of a command that reads the history.
pub(crate) fn compared_entry(spec: Option<&CommandSpec>) -> Option<&'static str> {
    let reads_entry = spec.is_some_and(|spec| {
        spec.rules.reads_content && spec.params["properties"].get("entry").is_some()
    });
    names_entry(spec).or(reads_entry.then_some("entry"))
}

/// `command`'s arguments as a grant is matched, over the clipboard `entries` (`None`: the
/// clipboard is not running); `None` (nothing to ask) when its entry is gone or its feature is
/// not `running`. `command` already names the entry `names_entry` judges by its lasting name.
fn compared_args(
    spec: Option<&CommandSpec>,
    command: &Command,
    running: bool,
    entries: Option<&[toolcrab_clipboard::service::Entry]>,
) -> Option<Value> {
    if !running {
        return None;
    }
    match (entries, compared_entry(spec)) {
        (Some(entries), Some(arg)) if names_entry(spec).is_none() => {
            by_lasting_name(command.clone(), arg, entries)
                .ok()
                .map(|command| command.args)
        }
        _ => Some(command.args.clone()),
    }
}

/// The guard for an agent's call of a feature command (the CLI passes): every switch `spec`
/// declares (`CommandSpec::gated`) that the call needs must be on, and a command that edits a
/// protected table passes `check_write`. `names_private` says whether a text argument names
/// something private (a likely password in the clipboard history). A refusal says what, why
/// and where the user allows it.
fn check_agent_command(
    specs: &[SettingSpec],
    spec: Option<&CommandSpec>,
    command: &Command,
    caller: Caller,
    settings: &Settings,
    names_private: &dyn Fn(&str) -> bool,
) -> Result<(), String> {
    if caller == Caller::Cli {
        return Ok(());
    }
    if let Some(refusal) = user_only_refusal(spec, &command.args) {
        return Err(refusal);
    }
    if let Some((_, refusal)) = refused_gates(specs, spec, command, settings, names_private)
        .into_iter()
        .next()
    {
        return Err(refusal);
    }
    check_table_command(
        specs,
        &command.name,
        Caller::Mcp,
        setting::privacy_write(settings),
    )
}

/// The refusal of an agent's call of a `user_only` feature command (`dictation.start`), or
/// of one whose `args` make it the user's (`CommandSpec::user_only_in`): no switch and no grant
/// lets it run.
fn user_only_refusal(spec: Option<&CommandSpec>, args: &Value) -> Option<String> {
    let spec = spec.filter(|spec| spec.user_only_in(args))?;
    let what = match spec.rules.user_only_with {
        Some((property, value)) if !spec.rules.user_only => {
            format!("`{}` with {property} {value}", spec.name)
        }
        _ => format!("`{}`", spec.name),
    };
    Some(format!(
        "Refused: only the user runs {what}, never an agent. Tell the user what you need and let \
         them do it."
    ))
}

/// The switches of `spec`'s gates the agent's `command` needs and finds off, each with its
/// refusal, in the order declared.
fn refused_gates(
    specs: &[SettingSpec],
    spec: Option<&CommandSpec>,
    command: &Command,
    settings: &Settings,
    names_private: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let mut refused = Vec::new();
    for gate in spec.iter().flat_map(|spec| &spec.rules.gates) {
        let needed = match gate.when {
            When::Always => true,
            When::ReadsPrivate => spec.is_some_and(|spec| spec.reads_private(&command.args)),
            When::NamesPrivate(arg) => {
                names_private(command.args[arg].as_str().unwrap_or_default())
            }
        };
        if needed && !(gate.on)(settings) {
            let switch = setting::find(specs, gate.switch).expect("a declared switch");
            let named = format!("“{}” ({})", switch.label, switch.place_text());
            refused.push((gate.switch, gate.refusal.replace("{switch}", &named)));
        }
    }
    refused
}

/// What [`check_agent_call`] needs to allow a call once or ask the user to.
struct Asking<'a> {
    call: Call,
    /// The call's arguments as a grant is matched (`compared_args`); `None` asks nothing.
    compared: &'a dyn Fn() -> Option<Value>,
    /// The agent log's line for the call, for a new request.
    summary: &'a dyn Fn() -> String,
    now: Instant,
}

/// [`check_agent_command`] for an allowed agent's call where the clipboard-reads refusal
/// (`asking.call.reads`) and the switches may be set aside once: a call refused only by them
/// runs on the user's grant in `once` (used up) with the compared arguments it returns, else it
/// is refused and becomes a request. `Ok(None)`: no grant was needed.
fn check_agent_call(
    specs: &[SettingSpec],
    spec: Option<&CommandSpec>,
    command: &Command,
    settings: &Settings,
    names_private: &dyn Fn(&str) -> bool,
    asking: Asking,
    once: &mut Once,
) -> Result<Option<Value>, CommandError> {
    if let Some(refusal) = user_only_refusal(spec, &command.args) {
        return Err(failed(refusal));
    }
    let gates = refused_gates(specs, spec, command, settings, names_private);
    let table = check_table_command(
        specs,
        &command.name,
        Caller::Mcp,
        setting::privacy_write(settings),
    );
    let mut rules: Vec<Rule> = asking
        .call
        .reads
        .iter()
        .map(|_| Rule::ClipboardReads)
        .collect();
    rules.extend(gates.iter().map(|(switch, _)| Rule::Switch(switch)));
    let first_gate = gates.into_iter().next().map(|(_, refusal)| failed(refusal));
    let Some(refusal) = asking.call.reads.or(first_gate) else {
        return table.map(|()| None).map_err(failed);
    };
    let only_these =
        table.is_ok() && spec.is_some_and(|spec| validate_args(spec, &command.args).is_ok());
    let Some(args) = only_these.then(asking.compared).flatten() else {
        return Err(refusal);
    };
    let key = asking.call.key;
    if once.take_grant(asking.now, key, &command.name, &args, &rules) {
        return Ok(Some(args));
    }
    let asked = once.ask(asking.now, key, &command.name, args, rules, asking.summary);
    Err(once::refusal(refusal, asked))
}

/// `toolcrab.capabilities`: the app version, the features `offered` (on or off), the `commands` with
/// their annotations and the `settings` (as `settings.list` shows them). Nothing else is read,
/// so no clipboard content and no key outside the registry is in it.
fn capabilities(
    features: &[FeatureInfo],
    offered: &toolcrab_platform::Capabilities,
    commands: &[CommandSpec],
    settings: Value,
) -> Value {
    let features: Vec<Value> = features
        .iter()
        .filter(|feature| offered.offers(feature.needs))
        .map(|feature| {
            json!({
                "id": feature.id,
                "name": feature.name,
                "description": feature.description,
                "on": feature.running,
            })
        })
        .collect();
    let commands: Vec<Value> = commands
        .iter()
        .map(|spec| {
            let mut item = json!(spec);
            item["annotations"] = crate::mcp::annotations(spec);
            item
        })
        .collect();
    json!({
        "app": "Toolcrab",
        "version": env!("CARGO_PKG_VERSION"),
        "features": features,
        "commands": commands,
        "settings": settings,
    })
}

/// The guard for a command that edits a table setting (`clipboard.app_rule` edits
/// `[clipboard.apps]`): the table's class decides, as for `settings.set`.
pub(crate) fn check_table_command(
    specs: &[SettingSpec],
    command: &str,
    caller: Caller,
    privacy_write: bool,
) -> Result<(), String> {
    let table = specs
        .iter()
        .find(|spec| matches!(spec.kind, Kind::Table { command: edits } if edits == command));
    match table {
        Some(spec) => setting::check_write(spec, caller, privacy_write),
        None => Ok(()),
    }
}

/// Every setting with the defaults of this machine.
pub(crate) fn all_now(cx: &App) -> Vec<SettingSpec> {
    all(&cx.global::<Features>().0.features())
}

fn invalid(message: String) -> CommandError {
    CommandError::new(ErrorCode::InvalidArgs, message)
}

fn failed(message: String) -> CommandError {
    CommandError::new(ErrorCode::Failed, message)
}

fn run(command: Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    let Some(spec) = specs().into_iter().find(|spec| spec.name == command.name) else {
        return Err(CommandError::new(
            ErrorCode::UnknownCommand,
            format!("unknown command `{}`", command.name),
        ));
    };
    validate_args(&spec, &command.args).map_err(invalid)?;
    let specs = all_now(cx);
    let capabilities = toolcrab_platform::capabilities();
    let lacks = crate::settings_window::setting_lacks(&capabilities);
    let text = |key: &str| command.args[key].as_str().unwrap_or_default().to_string();
    if command.name == LIST {
        let section = command.args["section"].as_str();
        return list(&specs, section, settings::get(cx), &lacks, &capabilities);
    }
    let found = offered(&specs, &text("key"), &lacks)?;
    let name = found.name();
    let mut answer = match command.name.as_str() {
        GET => return Ok(shown(found, settings::get(cx), &capabilities)),
        SET => {
            let value = set_value(found, &command.args["value"]).map_err(invalid)?;
            let stored = setting::read(settings::get(cx), found);
            let value = with_hidden_words(found, value, &stored, &capabilities)?;
            guarded_store(found, value, caller, cx)?
        }
        _ => change(found, found.default.clone(), caller, cx)?,
    };
    for field in ["value", "previous"] {
        answer[field] = offered_words(&name, &answer[field], &capabilities);
    }
    Ok(answer)
}

/// The value `settings.set` stores for `given`: text is read like the CLI's text, a boolean,
/// number or list is taken as it is (then `validate` checks it). Null and objects are refused.
fn set_value(spec: &SettingSpec, given: &Value) -> Result<Value, String> {
    let name = spec.name();
    match given {
        Value::String(text) => setting::parse_text(spec, text),
        Value::Bool(_) | Value::Number(_) | Value::Array(_) => Ok(given.clone()),
        Value::Null => Err(format!(
            "`value` is null; give `{name}` a value, or use `settings.reset` for its default"
        )),
        Value::Object(_) => Err(format!(
            "`value` is an object; `{name}` takes true or false, a number, a word or a list \
             (see `settings.get {name}`)"
        )),
    }
}

/// What a registry setting needs that this system lacks (`settings_window::setting_lacks`).
type Lacks<'a> = &'a dyn Fn(&SettingSpec) -> Option<Capability>;

/// Setting `name` among `specs`, if this system offers it (`lacks`): one it does not is
/// `unsupported`, naming the capability.
fn offered<'a>(
    specs: &'a [SettingSpec],
    name: &str,
    lacks: Lacks,
) -> Result<&'a SettingSpec, CommandError> {
    let found = setting::find(specs, name).map_err(invalid)?;
    match lacks(found) {
        Some(capability) => Err(CommandError::unsupported(
            &format!("setting `{}`", found.name()),
            capability,
        )),
        None => Ok(found),
    }
}

/// `settings.list`: every setting this system offers (`lacks`), or those of `section`, each as
/// `shown` with `capabilities`. A section with none of them offered is `unsupported`.
fn list(
    specs: &[SettingSpec],
    section: Option<&str>,
    settings: &Settings,
    lacks: Lacks,
    capabilities: &toolcrab_platform::Capabilities,
) -> Result<Value, CommandError> {
    let (listed, hidden): (Vec<&SettingSpec>, Vec<&SettingSpec>) =
        specs.iter().partition(|spec| lacks(spec).is_none());
    if let Some(section) = section
        && !listed.iter().any(|spec| spec.section == section)
    {
        if let Some(capability) = hidden
            .iter()
            .find(|spec| spec.section == section)
            .and_then(|spec| lacks(spec))
        {
            let what = format!("settings section `{section}`");
            return Err(CommandError::unsupported(&what, capability));
        }
        let mut known: Vec<&str> = Vec::new();
        for spec in &listed {
            if !spec.section.is_empty() && !known.contains(&spec.section) {
                known.push(spec.section);
            }
        }
        return Err(invalid(format!(
            "unknown section `{section}`; sections: {}",
            known.join(", ")
        )));
    }
    Ok(listed
        .iter()
        .filter(|spec| section.is_none_or(|section| spec.section == section))
        .map(|spec| shown(spec, settings, capabilities))
        .collect())
}

/// The feature a word of list setting `name` stands for, in the lists whose words come and go
/// with a feature: a tab (`general.tab_order`, `island.sections`), a quick-strip item, a
/// widget; `None` for a word of any other list.
fn word_feature(name: &str, word: &str) -> Option<&'static str> {
    use crate::widgets::{Place, Widget};
    let named = |section: &str, key: &str| name == format!("{section}.{key}");
    let tabs =
        named(crate::tabs::SECTION, crate::tabs::KEY) || named(toolcrab_island::ID, "sections");
    if tabs {
        return crate::popover::section_ids()
            .into_iter()
            .find(|id| *id == word);
    }
    let quick = [crate::quick::Place::Popover, crate::quick::Place::Island]
        .iter()
        .any(|place| named(place.section(), crate::quick::KEY));
    if quick {
        let uis = crate::features::uis();
        return uis.owner_of_quick(word).map(|ui| ui.id());
    }
    let widgets = [Place::Island, Place::Home].iter().any(|place| {
        named(place.section(), place.list_key()) || named(place.section(), place.wide_key())
    });
    if widgets {
        return Widget::from_name(word).map(Widget::feature);
    }
    None
}

/// The capability word `word` of list setting `name` needs that `capabilities` lacks.
fn word_lacks(
    name: &str,
    word: &str,
    capabilities: &toolcrab_platform::Capabilities,
) -> Option<Capability> {
    crate::features::lacking_need(Some(word_feature(name, word)?), word, capabilities)
}

/// `list` without the words of list setting `name` this system lacks.
fn offered_words(
    name: &str,
    list: &Value,
    capabilities: &toolcrab_platform::Capabilities,
) -> Value {
    match list {
        Value::Array(words) => Value::Array(
            words
                .iter()
                .filter(|word| {
                    word.as_str()
                        .is_none_or(|word| word_lacks(name, word, capabilities).is_none())
                })
                .cloned()
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `spec` as this system offers it: a list's members and default without the words of what
/// `capabilities` lacks. Every other setting is as declared.
fn narrowed(spec: &SettingSpec, capabilities: &toolcrab_platform::Capabilities) -> SettingSpec {
    let mut spec = spec.clone();
    let name = spec.name();
    if let Kind::List {
        members: Some(members),
    } = &mut spec.kind
    {
        members.retain(|word| word_lacks(&name, word, capabilities).is_none());
    }
    spec.default = offered_words(&name, &spec.default, capabilities);
    spec
}

/// The defaults that came with the `<key>_offered` records or later: a saved list without a
/// record was offered every other default.
const NEW_WITH_THE_RECORDS: [&str; 6] = [
    "launcher.window",
    "dictation",
    "dictation.dictate",
    "agent_hub",
    "read_aloud.read_selection",
    "read_aloud.read_clipboard",
];

/// Defaults that are never added to a saved list: a list saved before they became defaults
/// stays as its owner left it.
const NEVER_OFFERED: [&str; 1] = ["clipboard"];

/// Adds to each saved list whose new defaults are offered once (`[island] sections`,
/// `[island] quick`, `[popover] quick`) the defaults `capabilities` offers that it was not
/// offered yet (`choice::with_new_defaults`), and records them in `<key>_offered` beside it.
/// Whether a saved list changed.
pub(crate) fn offer_new_defaults(
    settings: &mut Settings,
    capabilities: &toolcrab_platform::Capabilities,
) -> bool {
    use crate::quick::{Place, setting as quick_setting};
    let island_sections = toolcrab_island::settings(&crate::popover::section_ids())
        .into_iter()
        .find(|spec| spec.key == "sections");
    let specs = [
        Some(quick_setting(Place::Popover)),
        Some(quick_setting(Place::Island)),
    ];
    let mut changed = false;
    for spec in specs.into_iter().chain([island_sections]).flatten() {
        let spec = narrowed(&spec, capabilities);
        let record_key = format!("{}_offered", spec.key);
        let stored = |key: &str| {
            let list = settings.other.get(spec.section)?.get(key)?.as_array()?;
            Some(
                list.iter()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect::<Vec<String>>(),
            )
        };
        let (saved, record) = (stored(spec.key), stored(&record_key));
        let defaults: Vec<&str> = spec
            .default
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let order = match &spec.kind {
            Kind::List {
                members: Some(members),
            } => members.clone(),
            _ => Vec::new(),
        };
        let mut offered = record.clone().unwrap_or_else(|| {
            defaults
                .iter()
                .filter(|id| !NEW_WITH_THE_RECORDS.contains(id))
                .map(|id| id.to_string())
                .collect()
        });
        for id in NEVER_OFFERED {
            if defaults.contains(&id) && !offered.iter().any(|known| known == id) {
                offered.push(id.to_string());
            }
        }
        let (list, offered) =
            toolcrab_core::choice::with_new_defaults(saved.as_deref(), &offered, &defaults, &order);
        if let Some(list) = list.filter(|list| Some(list) != saved.as_ref()) {
            settings.set_key(spec.section, spec.key, list);
            changed = true;
        }
        if record.as_ref() != Some(&offered) {
            settings.set_key(spec.section, &record_key, offered);
        }
    }
    changed
}

/// What `settings.list` and `settings.get` show of `spec` with `settings`: a stored list
/// without the words of what `capabilities` lacks (they stay in the file, for a system that
/// has them).
fn shown(
    spec: &SettingSpec,
    settings: &Settings,
    capabilities: &toolcrab_platform::Capabilities,
) -> Value {
    let mut described = setting::describe(&narrowed(spec, capabilities), settings);
    described["value"] = offered_words(&spec.name(), &described["value"], capabilities);
    described
}

/// The value `given` for `spec` checked as the caller sent it (a word of a list this system
/// lacks is `unsupported`, then `validate`), with the words of `stored` this system lacks kept
/// as they are, in their places (`merge_shown`).
fn with_hidden_words(
    spec: &SettingSpec,
    given: Value,
    stored: &Value,
    capabilities: &toolcrab_platform::Capabilities,
) -> Result<Value, CommandError> {
    let name = spec.name();
    let hidden = |word: &Value| {
        word.as_str()
            .is_some_and(|word| word_lacks(&name, word, capabilities).is_some())
    };
    for word in given
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some(capability) = word_lacks(&name, word, capabilities) {
            let what = format!("`{word}` in setting `{name}`");
            return Err(CommandError::unsupported(&what, capability));
        }
    }
    setting::validate(spec, &given).map_err(invalid)?;
    match (&given, stored) {
        (Value::Array(words), Value::Array(kept)) => {
            Ok(Value::Array(merge_shown(kept, words, hidden)))
        }
        _ => Ok(given),
    }
}

/// Checks, guards, stores and applies one value, then redraws every window.
pub(crate) fn change(
    spec: &SettingSpec,
    value: Value,
    caller: Caller,
    cx: &mut App,
) -> Result<Value, CommandError> {
    setting::validate(spec, &value).map_err(invalid)?;
    guarded_store(spec, value, caller, cx)
}

/// `change` of a value already checked: the agent guard, then `store`.
fn guarded_store(
    spec: &SettingSpec,
    value: Value,
    caller: Caller,
    cx: &mut App,
) -> Result<Value, CommandError> {
    let privacy_write = setting::privacy_write(settings::get(cx));
    setting::check_write(spec, caller, privacy_write).map_err(failed)?;
    store(spec, value, cx)
}

/// The user's change of setting `name` in the Settings window: `change` without the agent
/// guard, which is only for agents.
pub(crate) fn change_by_user(
    name: &str,
    value: Value,
    cx: &mut App,
) -> Result<Value, CommandError> {
    let specs = all_now(cx);
    let spec = setting::find(&specs, name).map_err(invalid)?;
    setting::validate(spec, &value).map_err(invalid)?;
    store(spec, value, cx)
}

/// Stores and applies a checked value (not checked again: hidden words kept as stored stay),
/// then redraws every window.
fn store(spec: &SettingSpec, value: Value, cx: &mut App) -> Result<Value, CommandError> {
    let previous = setting::read(settings::get(cx), spec);
    if spec.section == FEATURES {
        let on = value.as_bool().unwrap_or(true);
        crate::set_feature_enabled(spec.key, on, cx).map_err(|detail| {
            failed(format!(
                "`{}` did not start and stays off: {detail}",
                spec.name()
            ))
        })?;
    } else {
        let apply = live(spec.section, spec.key).ok_or_else(|| {
            failed(format!(
                "`{}` cannot be applied by a command yet",
                spec.name()
            ))
        })?;
        let value = crate::backdrop::stored(spec.section, spec.key, value);
        let mut stored = Ok(());
        settings::update(cx, |settings| stored = setting::put(settings, spec, &value));
        stored.map_err(failed)?;
        apply(cx);
    }
    cx.refresh_windows();
    let saved = settings::saved(cx);
    let note = note(spec.restart, saved, settings::held(cx));
    let note = crate::backdrop::with_reason(spec.section, spec.key, note, saved, cx);
    Ok(json!({
        "name": spec.name(),
        "value": setting::read(settings::get(cx), spec),
        "previous": previous,
        "note": note,
    }))
}

/// The answer's note for a change that takes effect at `restart` (`None`: at once), `saved` to
/// the config file or for this session only: because saving is `held` since the start, or else
/// because the write failed.
fn note(restart: Option<&str>, saved: bool, held: Option<settings::Held>) -> String {
    if saved {
        return match restart {
            Some(when) => format!("Saved; takes effect {when}."),
            None => "Saved and applied.".to_string(),
        };
    }
    let untouched = "so it is kept untouched until the user chooses what to do with it in Toolcrab";
    let why = match held {
        None => "the config file could not be written".to_string(),
        Some(settings::Held::Unreadable) => {
            format!("the config file could not be read, {untouched}")
        }
        Some(settings::Held::Unfit) => format!(
            "the config file has values that do not fit and no copy of it could be kept, {untouched}"
        ),
    };
    match restart {
        Some(when) => format!(
            "Not saved: {why}; this change would take effect {when}, so it is lost when Toolcrab quits."
        ),
        None => format!("Applied for this session only: {why}."),
    }
}

/// What applies a stored change of `[section] key` live, for a command and the Settings window
/// alike: the app's own sections here, a feature's sections by its `FeatureUi::live`. `None`: no
/// apply function is known (a new setting without one; a test keeps this from happening).
/// `[features]` goes through `set_feature_enabled` instead.
pub(crate) fn live(section: &str, key: &str) -> Option<fn(&mut App)> {
    let nothing: fn(&mut App) = |_| {};
    Some(match (section, key) {
        // `settings::update` applies a new theme; every window is redrawn after a change,
        // which applies the capture mode and the tab order.
        ("", "theme") | ("general", "hide_from_capture" | "tab_order") => nothing,
        // Read when the popover opens, at each notice, at each request, or at a (MCP) start.
        ("popover", "quick" | "section")
        | ("island", "notify_copy" | "notify_volume")
        | ("agents", _) => nothing,
        ("general" | "island", "hotkey") => crate::tray::rebind_hotkeys,
        ("general", "language") => crate::language::apply,
        ("general", "launch_at_login") => crate::login_item::apply,
        (crate::update::SECTION, _) => crate::update::apply,
        ("general", "theme_light" | "theme_dark") => crate::theme::apply,
        ("general", "window_background" | "window_opacity") => crate::theme::reshow,
        ("island", "open_on_hover" | "open_delay_ms") => island::apply_open_on_hover,
        ("island", "close_on_leave" | "close_delay_ms") => island::apply_close_on_leave,
        ("island", "hover_modifier") => island::apply_hover_modifier,
        ("island", "show_activities" | "activities_in") => island::apply_show_activities,
        ("island", "tray_attention") => crate::tray::update_mark,
        ("island", "strip_thickness") => island::apply_strip_thickness,
        ("island", "pulse_for_attention") => island::apply_pulse_for_attention,
        ("island", "sections" | "quick") => island::reload,
        ("island", "widgets" | "wide_widgets") => {
            |cx| crate::widgets::apply(crate::widgets::Place::Island, cx)
        }
        ("window", "home_widgets" | "home_wide_widgets") => {
            |cx| crate::widgets::apply(crate::widgets::Place::Home, cx)
        }
        (toolcrab_clipboard::SELECTION, "buttons" | "button_size" | "pinned") => crate::pill::apply,
        // The clipboard runs the quick action Copy, the pill Read aloud.
        (toolcrab_clipboard::SELECTION, "quick_action") => |cx| {
            if let Some(apply) = crate::features::uis()
                .get("clipboard")
                .and_then(|clipboard| clipboard.live("quick_action"))
            {
                apply(cx);
            }
            crate::pill::apply(cx);
        },
        // The clipboard owns the rest of `[selection]`: the quick action's gates.
        (toolcrab_clipboard::SELECTION, key) => {
            return crate::features::uis().get("clipboard")?.live(key);
        }
        (feature, key) => return crate::features::uis().get(feature)?.live(key),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use toolcrab_core::setting::{Place, Protection};
    use toolcrab_core::testing::field_names;

    fn feature_infos() -> Vec<FeatureInfo> {
        crate::all_features()
            .features
            .iter()
            .map(|feature| FeatureInfo::of(feature.as_ref(), false))
            .collect()
    }

    pub(crate) fn registry() -> Vec<SettingSpec> {
        all(&feature_infos())
    }

    #[test]
    fn the_note_says_saved_only_when_the_write_worked() {
        assert_eq!(note(None, true, None), "Saved and applied.");
        assert_eq!(
            note(Some("after Toolcrab restarts"), true, None),
            "Saved; takes effect after Toolcrab restarts."
        );
        assert_eq!(
            note(None, false, None),
            "Applied for this session only: the config file could not be written."
        );
        assert_eq!(
            note(Some("after Toolcrab restarts"), false, None),
            "Not saved: the config file could not be written; this change would take effect \
             after Toolcrab restarts, so it is lost when Toolcrab quits."
        );
    }

    #[test]
    fn while_saving_is_held_the_note_names_the_unread_file_not_a_failed_write() {
        use settings::Held;
        assert_eq!(
            note(None, false, Some(Held::Unreadable)),
            "Applied for this session only: the config file could not be read, so it is kept \
             untouched until the user chooses what to do with it in Toolcrab."
        );
        let lost = note(
            Some("after Toolcrab restarts"),
            false,
            Some(Held::Unreadable),
        );
        assert!(
            lost.starts_with(
                "Not saved: the config file could not be read, so it is kept untouched"
            ) && lost.ends_with("after Toolcrab restarts, so it is lost when Toolcrab quits."),
            "{lost}"
        );
        let unfit = note(None, false, Some(Held::Unfit));
        assert!(
            unfit.starts_with("Applied for this session only: the config file has values that do not fit and no copy")
                && unfit.contains("kept untouched until the user chooses"),
            "{unfit}"
        );
        for held in [Held::Unreadable, Held::Unfit] {
            for restart in [None, Some("after Toolcrab restarts")] {
                let text = note(restart, false, Some(held));
                assert!(!text.contains("could not be written"), "{text}");
            }
        }
    }

    fn names(specs: &[SettingSpec]) -> BTreeSet<String> {
        specs.iter().map(SettingSpec::name).collect()
    }

    fn named(name: &str) -> SettingSpec {
        setting::find(&registry(), name).unwrap().clone()
    }

    fn key_name(section: &str, key: &str) -> String {
        if section.is_empty() {
            key.to_string()
        } else {
            format!("{section}.{key}")
        }
    }

    /// Keys the code reads by hand from `Settings::other`, not through a settings struct.
    const HAND_READ: [&str; 17] = [
        "general.hide_from_capture",
        "general.tab_order",
        "general.language",
        "general.theme_light",
        "general.theme_dark",
        "general.window_background",
        "general.window_opacity",
        "general.hotkey",
        "general.launch_at_login",
        "popover.quick",
        "island.quick",
        "island.widgets",
        "island.wide_widgets",
        "window.home_widgets",
        "window.home_wide_widgets",
        "agent_hub.claude_usage",
        "agent_hub.try_asking",
    ];

    /// Read only as a fallback for an earlier dev build; never offered or written.
    const LEGACY: [&str; 2] = [
        "clipboard.detect_passwords",
        "clipboard.password_auto_delete",
    ];

    /// In the registry so `settings.list` shows them, but not kept in config.toml.
    const NOT_IN_CONFIG: [&str; 1] = ["audio.volumes"];

    /// Settings without a control in the Settings window (changed where they are used, or
    /// only in config.toml).
    const NO_SETTINGS_CONTROL: [&str; 17] = [
        "agents.permissions",
        "agent_hub.claude_usage",
        "agent_hub.try_asking",
        "general.tab_order",
        "popover.section",
        "island.widgets",
        "island.wide_widgets",
        "window.home_widgets",
        "window.home_wide_widgets",
        "monitor.cards",
        "monitor.wide",
        "processes.view",
        "processes.sort",
        "audio.device_controls_open",
        "audio.strip_selected",
        "update.move_declined",
        "text.translate_to",
    ];

    /// Every key a settings struct of a section reads.
    fn struct_keys() -> BTreeSet<String> {
        let sections: [(&str, &[&str]); 18] = [
            (
                crate::update::SECTION,
                field_names::<crate::update::UpdateSettings>(),
            ),
            (
                crate::update::SECTION,
                field_names::<crate::move_app::MoveSettings>(),
            ),
            (
                "clipboard",
                field_names::<toolcrab_clipboard::ClipboardSettings>(),
            ),
            (
                toolcrab_clipboard::SELECTION,
                field_names::<toolcrab_clipboard::SelectionSettings>(),
            ),
            (
                toolcrab_clipboard::SELECTION,
                field_names::<crate::pill::settings::PillSettings>(),
            ),
            (
                toolcrab_launcher::ID,
                field_names::<toolcrab_launcher::LauncherSettings>(),
            ),
            ("audio", field_names::<toolcrab_audio::AudioSettings>()),
            ("island", field_names::<toolcrab_island::IslandSettings>()),
            ("timer", field_names::<toolcrab_timer::TimerSettings>()),
            (
                toolcrab_dictation::ID,
                field_names::<toolcrab_dictation::DictationSettings>(),
            ),
            (
                toolcrab_read_aloud::ID,
                field_names::<toolcrab_read_aloud::ReadAloudSettings>(),
            ),
            (
                toolcrab_text::ID,
                field_names::<toolcrab_text::TextSettings>(),
            ),
            ("color", field_names::<toolcrab_color::ColorSettings>()),
            (
                "monitor",
                field_names::<toolcrab_monitor::MonitorSettings>(),
            ),
            (
                "processes",
                field_names::<toolcrab_processes::ProcessesSettings>(),
            ),
            (
                "homebrew",
                field_names::<toolcrab_homebrew::HomebrewSettings>(),
            ),
            ("popover", field_names::<crate::popover::PopoverSettings>()),
            (setting::AGENTS, field_names::<setting::AgentsSettings>()),
        ];
        sections
            .iter()
            .flat_map(|(section, keys)| keys.iter().map(move |key| key_name(section, key)))
            .collect()
    }

    #[test]
    fn the_hand_read_list_matches_the_constants_the_code_uses() {
        use crate::quick::Place as Strip;
        use crate::widgets::Place as Panel;
        let mut used = vec![
            key_name(crate::capture::SECTION, crate::capture::KEY),
            key_name(crate::tabs::SECTION, crate::tabs::KEY),
            key_name(crate::language::SECTION, crate::language::KEY),
            key_name(crate::theme::SECTION, crate::theme::LIGHT_KEY),
            key_name(crate::theme::SECTION, crate::theme::DARK_KEY),
            key_name(crate::backdrop::SECTION, crate::backdrop::KIND_KEY),
            key_name(crate::backdrop::SECTION, crate::backdrop::OPACITY_KEY),
            key_name(crate::tray::SECTION, crate::tray::KEY),
            key_name(crate::login_item::SECTION, crate::login_item::KEY),
        ];
        for place in [Strip::Popover, Strip::Island] {
            used.push(key_name(place.section(), crate::quick::KEY));
        }
        for place in [Panel::Island, Panel::Home] {
            used.push(key_name(place.section(), place.list_key()));
            used.push(key_name(place.section(), place.wide_key()));
        }
        used.push(key_name(crate::agent_hub::ID, crate::agent_hub::USAGE));
        used.push(key_name(crate::agent_hub::ID, crate::agent_hub::TRY_ASKING));
        assert_eq!(used, HAND_READ);
    }

    #[test]
    fn every_key_the_code_reads_is_in_the_registry_and_every_entry_is_read() {
        let mut read: BTreeSet<String> = struct_keys();
        read.extend(HAND_READ.map(String::from));
        read.insert("theme".into());
        for feature in feature_infos() {
            read.insert(key_name(FEATURES, feature.id));
        }
        for legacy in LEGACY {
            assert!(
                read.remove(legacy),
                "{legacy} is no longer read; drop it from LEGACY"
            );
        }
        let mut declared = names(&registry());
        for name in NOT_IN_CONFIG {
            assert!(declared.remove(name), "{name}");
        }
        let missing: Vec<_> = read.difference(&declared).collect();
        let unread: Vec<_> = declared.difference(&read).collect();
        assert!(
            missing.is_empty(),
            "read but not in the registry: {missing:?}"
        );
        assert!(
            unread.is_empty(),
            "in the registry but read nowhere: {unread:?}"
        );
    }

    #[test]
    fn no_setting_is_declared_twice() {
        let specs = registry();
        assert_eq!(names(&specs).len(), specs.len());
    }

    #[test]
    fn every_default_is_valid_for_its_own_type() {
        for spec in registry() {
            if matches!(spec.kind, Kind::Table { .. }) {
                assert!(
                    setting::validate(&spec, &spec.default).is_err(),
                    "{}",
                    spec.name()
                );
                continue;
            }
            assert_eq!(
                setting::validate(&spec, &spec.default),
                Ok(()),
                "{}",
                spec.name()
            );
        }
    }

    /// The settings after writing every registry default of `section`.
    fn registry_defaults(section: &str) -> Settings {
        let mut settings = Settings::default();
        for spec in registry().iter().filter(|spec| spec.section == section) {
            if !matches!(spec.kind, Kind::Table { .. }) {
                setting::write(&mut settings, spec, &spec.default).unwrap();
            }
        }
        settings
    }

    fn read_section<T: serde::de::DeserializeOwned + Default>(section: &str) -> T {
        registry_defaults(section).section::<T>(section).unwrap()
    }

    #[test]
    fn the_registry_defaults_read_like_the_struct_defaults() {
        use toolcrab_monitor::service::layout::{card_order, wide_cards};
        use toolcrab_processes::service::list::Sort;
        use toolcrab_processes::ui::logic::View;

        assert_eq!(
            read_section::<toolcrab_timer::TimerSettings>("timer"),
            Default::default()
        );
        assert_eq!(
            read_section::<toolcrab_homebrew::HomebrewSettings>("homebrew"),
            Default::default()
        );
        assert_eq!(
            read_section::<setting::AgentsSettings>(setting::AGENTS),
            Default::default()
        );

        let clipboard = read_section::<toolcrab_clipboard::ClipboardSettings>("clipboard");
        let default = toolcrab_clipboard::ClipboardSettings::default();
        assert_eq!(
            toolcrab_clipboard::ClipboardSettings {
                passwords: None,
                ..clipboard.clone()
            },
            default
        );
        assert_eq!(clipboard.secret_settings(), default.secret_settings());
        assert_eq!(
            read_section::<toolcrab_clipboard::SelectionSettings>(toolcrab_clipboard::SELECTION),
            Default::default()
        );
        assert_eq!(
            read_section::<crate::pill::settings::PillSettings>(toolcrab_clipboard::SELECTION),
            Default::default()
        );

        let audio = read_section::<toolcrab_audio::AudioSettings>("audio");
        let default = toolcrab_audio::AudioSettings::default();
        assert_eq!(
            (audio.sort_mode(), &audio.order),
            (default.sort_mode(), &default.order)
        );

        let island = read_section::<toolcrab_island::IslandSettings>("island");
        let default = toolcrab_island::IslandSettings::default();
        assert_eq!(
            toolcrab_island::IslandSettings {
                sections: None,
                ..island.clone()
            },
            default
        );
        let sections = |settings: &toolcrab_island::IslandSettings| {
            toolcrab_island::shown_sections(
                settings.sections.as_deref(),
                &crate::popover::section_ids(),
            )
        };
        assert_eq!(sections(&island), sections(&default));

        let color = read_section::<toolcrab_color::ColorSettings>("color");
        let default = toolcrab_color::ColorSettings::default();
        assert_eq!(
            toolcrab_color::ColorSettings {
                formats: None,
                ..color.clone()
            },
            default
        );
        assert_eq!(color.formats(), default.formats());

        let monitor = read_section::<toolcrab_monitor::MonitorSettings>("monitor");
        let default = toolcrab_monitor::MonitorSettings::default();
        assert_eq!(monitor.models, default.models);
        assert_eq!(
            card_order(monitor.cards.as_deref()),
            card_order(default.cards.as_deref())
        );
        assert_eq!(
            wide_cards(monitor.wide.as_deref()),
            wide_cards(default.wide.as_deref())
        );

        let processes = read_section::<toolcrab_processes::ProcessesSettings>("processes");
        let default = toolcrab_processes::ProcessesSettings::default();
        assert_eq!(processes.agent_stop, default.agent_stop);
        assert_eq!(
            View::parse(processes.view.as_deref()),
            View::parse(default.view.as_deref())
        );
        let sort = |text: Option<&str>| text.and_then(Sort::parse).unwrap_or_default();
        assert_eq!(
            sort(processes.sort.as_deref()),
            sort(default.sort.as_deref())
        );
    }

    #[test]
    fn the_defaults_of_hand_read_and_app_keys_match_their_readers() {
        let list =
            |name: &str| -> Vec<String> { serde_json::from_value(named(name).default).unwrap() };
        assert_eq!(list("popover.quick"), crate::quick::defaults());
        assert_eq!(list("island.quick"), crate::quick::defaults());
        let tabs = list("general.tab_order");
        assert_eq!(
            toolcrab_core::choice::ordered(Some(&tabs), &crate::popover::section_ids()),
            toolcrab_core::choice::ordered(None, &crate::popover::section_ids())
        );
        for (place, key) in [
            (crate::widgets::Place::Island, "island"),
            (crate::widgets::Place::Home, "window"),
        ] {
            let widgets = list(&key_name(key, place.list_key()));
            assert_eq!(place.list(Some(&widgets)), place.list(None), "{key}");
            assert!(list(&key_name(key, place.wide_key())).is_empty(), "{key}");
        }
        let capture = registry_defaults("general");
        assert_eq!(
            crate::capture::mode_of(&capture, true),
            crate::capture::CaptureMode::default()
        );
        assert_eq!(
            crate::language::chosen_of(&capture),
            crate::language::chosen_of(&Settings::default())
        );
        assert_eq!(
            registry_defaults("").theme,
            toolcrab_core::ThemeMode::default()
        );
        for mode in [
            gpui_component::ThemeMode::Light,
            gpui_component::ThemeMode::Dark,
        ] {
            assert_eq!(crate::theme::chosen_of(&capture, mode), "", "{mode:?}");
            assert_eq!(crate::theme::chosen_of(&Settings::default(), mode), "");
        }
        assert_eq!(
            named("popover.section").default,
            crate::popover::section_ids()[0],
            "absent, the popover opens on the first tab of the default order"
        );
        for feature in feature_infos() {
            let spec = named(&key_name(FEATURES, feature.id));
            assert_eq!(spec.default, true, "{} is on by default", feature.id);
        }
    }

    #[test]
    fn every_enum_word_round_trips_with_the_module_parser() {
        use toolcrab_clipboard::service::PasswordMode;
        use toolcrab_color::service::format::Format;
        use toolcrab_processes::service::list::Sort;
        use toolcrab_processes::ui::logic::View;
        for spec in registry() {
            let Kind::Enum(words) = &spec.kind else {
                continue;
            };
            let name = spec.name();
            for word in words {
                let back: Option<String> = match name.as_str() {
                    "theme" => {
                        let mut settings = Settings::default();
                        setting::write(&mut settings, &spec, &json!(word)).unwrap();
                        serde_json::to_value(settings.theme)
                            .ok()
                            .and_then(|value| value.as_str().map(String::from))
                    }
                    "general.hide_from_capture" => {
                        crate::capture::CaptureMode::parse(word).map(|mode| mode.as_config().into())
                    }
                    "general.language" => {
                        use toolcrab_ui::i18n::{available, resolve};
                        let mut settings = Settings::default();
                        setting::write(&mut settings, &spec, &json!(word)).unwrap();
                        let chosen = crate::language::chosen_of(&settings);
                        let no_system: [&str; 0] = [];
                        // A code must show that very language, whatever the Mac prefers.
                        (chosen == crate::language::SYSTEM
                            || resolve(chosen, &no_system, &available()) == chosen)
                            .then(|| chosen.to_string())
                    }
                    "popover.section" => crate::popover::section_ids()
                        .contains(word)
                        .then(|| word.to_string()),
                    "island.hover_modifier" => {
                        let settings = toolcrab_island::IslandSettings {
                            hover_modifier: word.to_string(),
                            ..Default::default()
                        };
                        // Only "none" means no key; every other word must name one.
                        (settings.hover_modifier().is_some() != (*word == "none"))
                            .then(|| word.to_string())
                    }
                    "island.activities_in" => {
                        let settings = toolcrab_island::IslandSettings {
                            activities_in: word.to_string(),
                            ..Default::default()
                        };
                        Some(
                            if settings.activities_in_island() {
                                "island"
                            } else {
                                "tray"
                            }
                            .into(),
                        )
                    }
                    "clipboard.passwords" => {
                        PasswordMode::parse(word).map(|mode| mode.as_config().into())
                    }
                    "audio.sort" => Some(
                        toolcrab_audio::SortMode::from_config(word)
                            .as_config()
                            .into(),
                    ),
                    "audio.layout" => Some(
                        toolcrab_audio::MixerLayout::from_config(word)
                            .as_config()
                            .into(),
                    ),
                    "color.copy_format" => Format::from_name(word).map(|f| f.name().into()),
                    "processes.view" => Some(View::parse(Some(word)).name().into()),
                    "processes.sort" => Sort::parse(word).map(|sort| sort.name().into()),
                    "dictation.fallback_language" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            languages: vec![word.to_string()],
                            fallback_language: word.to_string(),
                            ..Default::default()
                        };
                        Some(
                            settings
                                .fallback()
                                .map_or(toolcrab_dictation::AUTO.into(), |code| code.0),
                        )
                    }
                    "dictation.translate_to" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            translate_to: word.to_string(),
                            ..Default::default()
                        };
                        (*word == toolcrab_dictation::AUTO)
                            .then(|| toolcrab_dictation::AUTO.to_string())
                            .or_else(|| settings.translate_target(None))
                    }
                    "dictation.model" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            model: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.model().id.into())
                    }
                    "dictation.audio_days" => {
                        toolcrab_dictation_service::AudioDays::from_config(word)
                            .map(|days| days.as_config().into())
                    }
                    "dictation.prompt_days" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            prompt_days: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.prompt_days().as_config().into())
                    }
                    "dictation.after_stop" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            after_stop: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.after_stop().as_config().into())
                    }
                    "dictation.review_hotkey" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            review_hotkey: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.review_hotkey().as_config().into())
                    }
                    "dictation.panel_place" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            panel_place: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.panel_place().as_config().into())
                    }
                    "text.model" => {
                        let settings = toolcrab_text::TextSettings {
                            model: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.model().id().into())
                    }
                    "text.keep" => {
                        let settings = toolcrab_text::TextSettings {
                            keep: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.keep().as_config().into())
                    }
                    "text.translate_to" => {
                        let settings = toolcrab_text::TextSettings {
                            translate_to: word.to_string(),
                            ..Default::default()
                        };
                        (*word == "auto")
                            .then(|| "auto".to_string())
                            .or_else(|| settings.translate_to().map(Into::into))
                    }
                    "read_aloud.keep" => {
                        let settings = toolcrab_read_aloud::ReadAloudSettings {
                            keep: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.keep().as_config().into())
                    }
                    "read_aloud.default_language" => {
                        let settings = toolcrab_read_aloud::ReadAloudSettings {
                            default_language: word.to_string(),
                            ..Default::default()
                        };
                        Some(
                            settings
                                .chosen_language()
                                .unwrap_or(toolcrab_read_aloud::AUTO)
                                .into(),
                        )
                    }
                    voice if voice.starts_with("read_aloud.voice_") => {
                        let code = &voice["read_aloud.voice_".len()..];
                        let field = format!("voice_{code}");
                        let settings: toolcrab_read_aloud::ReadAloudSettings =
                            serde_json::from_value(json!({ &field: word })).unwrap();
                        assert_eq!(
                            serde_json::to_value(&settings).unwrap()[&field],
                            json!(word),
                            "{name}: no field {field}"
                        );
                        assert_eq!(settings.voice_word(code), *word, "{name}");
                        Some(
                            settings
                                .chosen_voice(code)
                                .map_or(toolcrab_read_aloud::AUTO, |voice| voice.id)
                                .into(),
                        )
                    }
                    "timer.keep_done" => {
                        let settings = toolcrab_timer::TimerSettings {
                            keep_done: word.to_string(),
                            ..Default::default()
                        };
                        Some(settings.keep_done().as_config().into())
                    }
                    "selection.quick_action" => {
                        let settings: toolcrab_clipboard::SelectionSettings =
                            serde_json::from_value(json!({ "quick_action": word })).unwrap();
                        Some(settings.quick_action.as_config().into())
                    }
                    "selection.button_size" => {
                        let settings: crate::pill::settings::PillSettings =
                            serde_json::from_value(json!({ "button_size": word })).unwrap();
                        Some(settings.button_size.as_config().into())
                    }
                    "general.window_background" => toolcrab_ui::glass::Backdrop::parse(word)
                        .map(|kind| kind.as_config().into()),
                    other => panic!("no parser known for the enum `{other}`; add it here"),
                };
                assert_eq!(back.as_deref(), Some(*word), "{name}: {word}");
            }
        }
    }

    #[test]
    fn every_list_member_is_known_to_its_parser() {
        use toolcrab_color::service::format::Format;
        use toolcrab_monitor::service::layout::CardId;
        for spec in registry() {
            let Kind::List {
                members: Some(members),
            } = &spec.kind
            else {
                continue;
            };
            let name = spec.name();
            for member in members {
                let known = match name.as_str() {
                    "general.tab_order" | "island.sections" => {
                        crate::popover::section_ids().contains(member)
                    }
                    "popover.quick" | "island.quick" => {
                        crate::quick::items().iter().any(|item| item.id == *member)
                    }
                    "selection.pinned" => crate::features::uis()
                        .selection_actions()
                        .iter()
                        .any(|action| action.id == *member),
                    "island.widgets"
                    | "island.wide_widgets"
                    | "window.home_widgets"
                    | "window.home_wide_widgets" => crate::widgets::Widget::from_name(member)
                        .is_some_and(|widget| widget.name() == *member),
                    "monitor.cards" | "monitor.wide" => {
                        CardId::from_name(member).is_some_and(|card| card.name() == *member)
                    }
                    "color.formats" => {
                        Format::from_name(member).is_some_and(|format| format.name() == *member)
                    }
                    "dictation.languages" => {
                        let settings = toolcrab_dictation::DictationSettings {
                            languages: vec![member.to_string()],
                            ..Default::default()
                        };
                        settings
                            .languages()
                            .iter()
                            .map(|code| code.0.as_str())
                            .eq([*member])
                    }
                    other => panic!("no parser known for the list `{other}`; add it here"),
                };
                assert!(known, "{name}: {member}");
            }
        }
    }

    #[test]
    fn every_setting_applies_live_or_is_a_feature_switch_or_a_table() {
        for spec in registry() {
            if spec.section == FEATURES || matches!(spec.kind, Kind::Table { .. }) {
                continue;
            }
            assert!(live(spec.section, spec.key).is_some(), "{}", spec.name());
        }
        assert!(live("island", "nope").is_none());
        assert!(live("nope", "x").is_none());
        assert!(live(toolcrab_clipboard::SELECTION, "apps").is_none());
    }

    /// The English names of the Settings window's pages: the `page` its settings name.
    fn window_pages() -> Vec<String> {
        crate::settings_window::SettingsPage::all()
            .into_iter()
            .map(|page| page.label())
            .collect()
    }

    #[test]
    fn every_setting_has_a_settings_control_except_the_known_ones() {
        let pages = window_pages();
        let without: BTreeSet<String> = registry()
            .into_iter()
            .filter(|spec| !matches!(spec.place, Place::Settings { page } if pages.iter().any(|p| p == page)))
            .map(|spec| spec.name())
            .collect();
        assert_eq!(without, NO_SETTINGS_CONTROL.map(String::from).into());
    }

    /// The settings a row of the Settings window shows or changes: its control's setting or a
    /// setting label (a read-only or hand-drawn row), on every declared page with the given
    /// settings and their opposite, plus the Modules and Agents switches.
    fn shown_by_a_row() -> BTreeSet<String> {
        let island = toolcrab_island::IslandSettings::default();
        let mut flipped = Settings::default();
        flipped.set_key("island", "open_on_hover", !island.open_on_hover);
        flipped.set_key("island", "close_on_leave", !island.close_on_leave);
        let mut review = Settings::default();
        review.set_key("dictation", "after_stop", "review");
        let mut sending = Settings::default();
        sending.set_key("dictation", "after_stop", "paste_and_send");
        sending.set_key("dictation", "auto_actions", vec!["clean_up"]);
        let mut selecting = Settings::default();
        selecting.set_key(toolcrab_clipboard::SELECTION, "quick_action", "copy");
        let mut rows = Settings::default();
        rows.set_key("audio", "layout", "rows");
        let mut names = BTreeSet::new();
        for settings in [
            Settings::default(),
            flipped,
            review,
            sending,
            selecting,
            rows,
        ] {
            for page in crate::settings_window::declared_pages() {
                let described = page.describe(&settings);
                for group in described["groups"].as_array().unwrap() {
                    for row in group["rows"].as_array().unwrap() {
                        for name in [&row["control"]["setting"], &row["label"]["setting_label"]] {
                            if let Some(name) = name.as_str() {
                                names.insert(name.to_string());
                            }
                        }
                    }
                }
            }
        }
        names.extend(
            registry()
                .into_iter()
                .filter(|spec| {
                    spec.section == FEATURES
                        || matches!(spec.place, Place::Settings { page } if page == setting::AGENTS_PAGE)
                })
                .map(|spec| spec.name()),
        );
        names
    }

    #[test]
    fn every_setting_has_a_declared_row_or_is_listed_as_having_none() {
        let registry = names(&registry());
        let shown = shown_by_a_row();
        let unknown: Vec<&String> = shown.difference(&registry).collect();
        assert!(
            unknown.is_empty(),
            "rows of no registry setting: {unknown:?}"
        );
        let without: BTreeSet<String> = registry.difference(&shown).cloned().collect();
        // Its row is left out where the system never tells it apart: no dead switch there.
        let hidden_here =
            (!toolcrab_platform::selection_tells_editability()).then_some("selection.read_only");
        assert_eq!(
            without,
            NO_SETTINGS_CONTROL
                .into_iter()
                .chain(hidden_here)
                .map(String::from)
                .collect(),
            "a new setting needs a row on its feature's page, or a place in NO_SETTINGS_CONTROL"
        );
    }

    #[test]
    fn every_settings_page_in_the_registry_exists_and_the_agents_page_holds_the_agent_switches() {
        let pages = window_pages();
        let mut agents_page = BTreeSet::new();
        for spec in registry() {
            let Place::Settings { page } = spec.place else {
                continue;
            };
            assert!(
                pages.iter().any(|p| p == page),
                "{}: no page `{page}`",
                spec.name()
            );
            if page == setting::AGENTS_PAGE {
                agents_page.insert(spec.name());
            }
        }
        let switches: BTreeSet<String> = registry()
            .into_iter()
            .filter(|spec| spec.protection == Protection::AgentSwitch)
            .filter(|spec| !matches!(spec.kind, Kind::Table { .. }))
            .map(|spec| spec.name())
            .collect();
        assert_eq!(agents_page, switches, "every agent switch, and only those");
        assert_eq!(agents_page.len(), 3);
    }

    #[test]
    fn the_protection_classes_are_as_reviewed() {
        let of = |protection: Protection| -> BTreeSet<String> {
            registry()
                .into_iter()
                .filter(|spec| spec.protection == protection)
                .map(|spec| spec.name())
                .collect()
        };
        let privacy = [
            "features.clipboard",
            "features.island",
            "general.hide_from_capture",
            "clipboard.passwords",
            "clipboard.password_signal",
            "clipboard.privacy",
            "clipboard.apps",
            "selection.quick_action",
            "selection.read_only",
            "selection.fields",
            "selection.apps",
            "selection.buttons",
        ];
        assert_eq!(of(Protection::Privacy), privacy.map(String::from).into());
        let switches = [
            "processes.agent_stop",
            "agents.privacy_write",
            "agents.reveal_passwords",
            "agents.permissions",
        ];
        assert_eq!(
            of(Protection::AgentSwitch),
            switches.map(String::from).into()
        );
        let user_only = [
            "update.check",
            "update.check_every_hours",
            "update.automatic",
            "update.move_declined",
            "launcher.files",
            "launcher.folders",
            "launcher.recent",
        ];
        assert_eq!(of(Protection::UserOnly), user_only.map(String::from).into());
    }

    #[test]
    fn an_agent_cannot_turn_off_the_island_that_shows_its_changes() {
        let island = named("features.island");
        let error = setting::check_write(&island, Caller::Mcp, false).unwrap_err();
        assert!(error.starts_with("Refused:"), "{error}");
        assert_eq!(setting::check_write(&island, Caller::Mcp, true), Ok(()));
        assert_eq!(setting::check_write(&island, Caller::Cli, false), Ok(()));
        for open in [
            "features.timer",
            "island.notify_copy",
            "island.show_activities",
        ] {
            assert_eq!(
                setting::check_write(&named(open), Caller::Mcp, false),
                Ok(()),
                "{open}: the agent notice shows whatever it says"
            );
        }
        // That the agent notice shows with every switch off: agent_log's notice test.
    }

    #[test]
    fn agents_are_refused_protected_writes_and_the_cli_never_is() {
        for spec in registry() {
            let name = spec.name();
            let refused = setting::check_write(&spec, Caller::Mcp, false);
            match spec.protection {
                Protection::Open => {
                    assert_eq!(refused, Ok(()), "{name}");
                    continue;
                }
                Protection::Privacy => assert_eq!(
                    setting::check_write(&spec, Caller::Mcp, true),
                    Ok(()),
                    "{name} with the switch on"
                ),
                Protection::AgentSwitch | Protection::UserOnly => assert!(
                    setting::check_write(&spec, Caller::Mcp, true).is_err(),
                    "{name} with the switch on"
                ),
            }
            let message = refused.unwrap_err();
            assert!(message.contains(&format!("`{name}`")), "{message}");
            assert!(message.contains(&spec.place_text()), "{message}");
            assert!(message.contains(spec.label), "{message}");
            for privacy_write in [false, true] {
                assert_eq!(
                    setting::check_write(&spec, Caller::Cli, privacy_write),
                    Ok(()),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn an_agent_reads_the_searched_folders_and_never_writes_them() {
        let specs = registry();
        let mut settings = Settings::default();
        settings.set_key("launcher", "folders", vec!["/Users/a/Docs".to_string()]);
        let all = toolcrab_platform::Capabilities::ALL;
        let listed = toolcrab_core::as_agent("claude", || {
            list(&specs, Some("launcher"), &settings, &|_| None, &all).unwrap()
        });
        for (name, value) in [
            ("launcher.files", json!(false)),
            ("launcher.folders", json!(["/Users/a/Docs"])),
            ("launcher.recent", json!(true)),
        ] {
            let rows = listed.as_array().unwrap();
            let row = rows.iter().find(|row| row["name"] == name).unwrap();
            assert_eq!(row["value"], value);
            assert_eq!(row["agent_writable"], false);
            let spec = named(name);
            for privacy_write in [false, true] {
                let refused = setting::check_write(&spec, Caller::Mcp, privacy_write);
                assert!(refused.unwrap_err().starts_with("Refused:"), "{name}");
                let user = setting::check_write(&spec, Caller::Cli, privacy_write);
                assert_eq!(user, Ok(()), "{name}");
            }
        }
    }

    #[test]
    fn folder_paths_go_through_settings_set_and_the_config_file_unchanged() {
        let dir = toolcrab_core::testing::TempDir::new("settings-commands-folders");
        let path = dir.join("config.toml");
        let spec = named("launcher.folders");
        let all = toolcrab_platform::Capabilities::ALL;
        let (unix, windows) = ("/Users/a/Мої файли, 2026", r"C:\Users\Олена\My files, old");
        for (given, expected) in [
            (json!(unix), vec![unix]),
            (json!(windows), vec![windows]),
            (json!([unix, windows]), vec![unix, windows]),
            (
                json!(json!([unix, windows]).to_string()),
                vec![unix, windows],
            ),
        ] {
            let value = set_value(&spec, &given).unwrap();
            let value = with_hidden_words(&spec, value, &json!(["/old"]), &all).unwrap();
            let mut settings = Settings::default();
            setting::put(&mut settings, &spec, &value).unwrap();
            settings.save(&path).unwrap();
            let loaded = Settings::load(&path).unwrap();
            assert_eq!(setting::describe(&spec, &loaded)["value"], json!(expected));
            let section: toolcrab_launcher::LauncherSettings = loaded.section("launcher").unwrap();
            let folders = section.folders.unwrap();
            assert!(
                folders
                    .iter()
                    .map(|path| path.to_str().unwrap())
                    .eq(expected)
            );
        }
        for relative in [json!("Docs"), json!(["/a", "Docs"]), json!("~/Docs")] {
            let refused = set_value(&spec, &relative)
                .map_err(invalid)
                .and_then(|value| with_hidden_words(&spec, value, &json!([]), &all));
            assert!(refused.is_err(), "{relative}");
        }
    }

    #[test]
    fn a_refused_privacy_write_names_its_settings_place_and_the_switch() {
        let message =
            setting::check_write(&named("clipboard.passwords"), Caller::Mcp, false).unwrap_err();
        assert!(
            message.contains("Settings → Clipboard → When a password is copied"),
            "{message}"
        );
        assert!(
            message.contains("“Agents may change privacy settings”"),
            "{message}"
        );
        assert!(
            message.contains("Settings → Agents → Agents may change privacy settings"),
            "{message}"
        );
        let message =
            setting::check_write(&named("processes.agent_stop"), Caller::Mcp, true).unwrap_err();
        assert!(
            message.contains("Settings → Agents → Let agents stop processes (MCP)"),
            "{message}"
        );
        assert!(!message.contains("config.toml"), "{message}");
    }

    #[test]
    fn a_command_that_edits_a_protected_table_is_guarded_like_settings_set() {
        let specs = registry();
        let app_rule = toolcrab_clipboard::APP_RULE;
        assert!(check_table_command(&specs, app_rule, Caller::Mcp, false).is_err());
        assert_eq!(
            check_table_command(&specs, app_rule, Caller::Mcp, true),
            Ok(())
        );
        assert_eq!(
            check_table_command(&specs, app_rule, Caller::Cli, false),
            Ok(())
        );
        assert_eq!(
            check_table_command(&specs, toolcrab_audio::SET, Caller::Mcp, false),
            Ok(()),
            "saved volumes are open"
        );
        assert_eq!(
            check_table_command(&specs, toolcrab_clipboard::APPS, Caller::Mcp, false),
            Ok(()),
            "reading the rules is not a write"
        );
    }

    #[test]
    fn no_agent_may_allow_itself_or_its_clipboard_reads_and_the_cli_may() {
        use crate::agents::permission;
        let specs = registry();
        for privacy_write in [false, true] {
            let refusal = check_table_command(&specs, setting::PERMIT, Caller::Mcp, privacy_write)
                .unwrap_err();
            assert!(
                refusal.starts_with("Refused: agents may not change `agents.permissions`"),
                "{refusal}"
            );
            assert!(
                check_table_command(&specs, setting::PERMIT, Caller::Cli, privacy_write).is_ok()
            );
        }
        let table = setting::find(&specs, "agents.permissions").unwrap();
        let mine = json!({ "codex": { "decision": "allowed", "clipboard_reads": true } });
        assert!(
            setting::validate(table, &mine).is_err(),
            "settings.set refuses the table"
        );
        assert!(
            !permission::spec().offered_to_agents(&Settings::default()),
            "never offered"
        );
        let declared = declared(setting::PERMIT).expect("the CLI finds it");
        assert_eq!(declared.effect, Effect::Idempotent);
    }

    #[test]
    fn only_the_history_reads_and_a_dictations_copy_need_an_agents_clipboard_permission() {
        use toolcrab_dictation::commands::{COPY, GET, PASTE, RETRY};
        let mut reads: Vec<String> = crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .chain(app_specs())
            .filter(|spec| spec.rules.reads_content)
            .inspect(|spec| {
                let puts_on_the_clipboard = [COPY, PASTE, RETRY].contains(&spec.name.as_str());
                let effect = if puts_on_the_clipboard {
                    Effect::Changes
                } else {
                    Effect::ReadOnly
                };
                assert_eq!(spec.effect, effect, "{}", spec.name);
            })
            .map(|spec| spec.name)
            .collect();
        reads.sort();
        assert_eq!(
            reads,
            [
                toolcrab_clipboard::GET,
                toolcrab_clipboard::LIST,
                COPY,
                GET,
                PASTE,
                RETRY
            ]
        );
    }

    #[test]
    fn a_dictations_copy_paste_and_retry_need_the_permission_dictation_get_needs() {
        use crate::agents::permission::{Verdict, decide};
        use toolcrab_core::setting::AgentPermission;
        use toolcrab_dictation::commands::{COPY, GET, PASTE, RETRY};
        for clipboard_reads in [false, true] {
            let permission = AgentPermission {
                clipboard_reads,
                ..AgentPermission::ALLOWED
            };
            for name in [GET, COPY, PASTE, RETRY] {
                let reads = declared(name)
                    .unwrap()
                    .reads_content_in(&json!({ "id": "x" }));
                assert_eq!(
                    decide(Caller::Mcp, "codex", permission, reads) == Verdict::Run,
                    clipboard_reads,
                    "{name}, reads {clipboard_reads}"
                );
                assert_eq!(
                    decide(Caller::Cli, "codex", permission, reads),
                    Verdict::Run,
                    "{name}: the user's own CLI"
                );
            }
        }
    }

    #[test]
    fn a_dictation_search_needs_the_permission_dictation_get_needs() {
        use crate::agents::permission::{Verdict, decide};
        use toolcrab_core::setting::AgentPermission;
        use toolcrab_dictation::commands::{GET, LIST};
        let (list, get) = (declared(LIST).unwrap(), declared(GET).unwrap());
        for clipboard_reads in [false, true] {
            let permission = AgentPermission {
                clipboard_reads,
                ..AgentPermission::ALLOWED
            };
            let verdict =
                |reads: bool| decide(Caller::Mcp, "codex", permission, reads) == Verdict::Run;
            let get_runs = verdict(get.reads_content_in(&json!({ "id": "x" })));
            assert_eq!(get_runs, clipboard_reads);
            let search = json!({ "query": "milk", "tag": "work" });
            assert_eq!(
                verdict(list.reads_content_in(&search)),
                get_runs,
                "{clipboard_reads}"
            );
            let plain = json!({ "tag": "work", "since": "2026-11-26" });
            assert!(
                verdict(list.reads_content_in(&plain)),
                "no text, no permission"
            );
        }
    }

    #[test]
    fn an_allowed_agent_still_meets_the_agent_switches() {
        use crate::agents::permission::{Verdict, decide};
        use toolcrab_core::setting::AgentPermission;
        let specs = registry();
        let get = declared(toolcrab_clipboard::GET).unwrap();
        let reveal = Command::new(
            toolcrab_clipboard::GET,
            json!({ "entry": "id-1", "reveal": true }),
        );
        for clipboard_reads in [false, true] {
            for reveal_passwords in [false, true] {
                let permission = AgentPermission {
                    clipboard_reads,
                    ..AgentPermission::ALLOWED
                };
                let mut settings = Settings::default();
                settings.set_key(setting::AGENTS, setting::REVEAL_PASSWORDS, reveal_passwords);
                let verdict = decide(Caller::Mcp, "codex", permission, get.rules.reads_content);
                let guard = check_agent_command(
                    &specs,
                    Some(get),
                    &reveal,
                    Caller::Mcp,
                    &settings,
                    &|_| false,
                );
                assert_eq!(
                    verdict == Verdict::Run && guard.is_ok(),
                    clipboard_reads && reveal_passwords,
                    "{clipboard_reads} {reveal_passwords}"
                );
            }
        }
    }

    #[test]
    fn every_table_names_a_real_command() {
        let commands: Vec<String> = crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .chain(app_specs())
            .map(|spec| spec.name)
            .collect();
        for spec in registry() {
            if let Kind::Table { command } = spec.kind {
                assert!(
                    commands.iter().any(|name| name == command),
                    "{}",
                    spec.name()
                );
            }
        }
    }

    /// `settings.set` then `settings.get` and `settings.reset`, the way `change` stores them
    /// (parse, validate, write, describe), through a config file in a temporary directory.
    #[test]
    fn set_get_and_reset_round_trip_one_key_of_each_type() {
        let dir = toolcrab_core::testing::TempDir::new("settings-commands-round-trip");
        let path = dir.join("config.toml");
        let cases = [
            ("theme", "dark", json!("dark")),
            ("features.timer", "off", json!(false)),
            ("clipboard.privacy", "true", json!(true)),
            ("color.history_limit", "500", json!(500)),
            ("clipboard.passwords", "mark", json!("mark")),
            ("island.hotkey", "ctrl+opt+cmd+i", json!("ctrl+opt+cmd+i")),
            ("general.hotkey", "super+shift+t", json!("super+shift+t")),
            ("monitor.cards", "gpu, cpu", json!(["gpu", "cpu"])),
            ("timer.presets", "3, 1440", json!([3, 1440])),
        ];
        let specs = registry();
        let mut settings = Settings::default();
        for (name, text, value) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            let parsed = setting::parse_text(spec, text).unwrap();
            assert_eq!(&parsed, value, "{name}");
            setting::write(&mut settings, spec, &parsed).unwrap();
        }
        settings.save(&path).unwrap();
        let mut loaded = Settings::load(&path).unwrap();
        for (name, _, value) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            assert_eq!(&setting::describe(spec, &loaded)["value"], value, "{name}");
        }
        for (name, _, _) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            setting::write(&mut loaded, spec, &spec.default).unwrap();
        }
        loaded.save(&path).unwrap();
        let reset = Settings::load(&path).unwrap();
        for (name, _, value) in &cases {
            let spec = setting::find(&specs, name).unwrap();
            let shown = setting::describe(spec, &reset);
            assert_eq!(shown["value"], spec.default, "{name} reset");
            assert_ne!(
                &shown["value"], value,
                "{name}: the case must differ from the default"
            );
        }
    }

    #[test]
    fn values_are_checked_at_the_boundaries_of_the_real_settings() {
        let check = |name: &str, value: Value| setting::validate(&named(name), &value);
        for (name, min, max) in [
            ("color.history_limit", 1, 500),
            ("island.open_delay_ms", 100, 3000),
            ("island.close_delay_ms", 200, 5000),
            ("timer.default_minutes", 1, 1440),
            ("homebrew.check_every_hours", 0, 168),
        ] {
            assert!(check(name, json!(min - 1)).is_err(), "{name} min - 1");
            assert_eq!(check(name, json!(min)), Ok(()), "{name} min");
            assert_eq!(check(name, json!(max)), Ok(()), "{name} max");
            assert!(check(name, json!(max + 1)).is_err(), "{name} max + 1");
        }
        assert_eq!(
            check("clipboard.passwords", json!("never")),
            Err("`clipboard.passwords` must be one of: skip, expire, mark, off".into())
        );
        assert!(
            check("clipboard.privacy", json!("true")).is_err(),
            "wrong JSON type"
        );
        assert!(
            check("color.history_limit", json!(50.5)).is_err(),
            "wrong JSON type"
        );
        assert!(
            check("monitor.cards", json!(["cpu", "swap"])).is_err(),
            "unknown member"
        );
        assert!(
            check("monitor.cards", json!(["cpu", "cpu"])).is_err(),
            "duplicate"
        );
        assert!(
            check("island.quick", json!(["timer", "timer"])).is_err(),
            "duplicate"
        );
        assert!(
            check("timer.presets", json!([1, 2, 3, 4, 5, 6, 7, 8])).is_ok(),
            "8 presets"
        );
        assert!(
            check("timer.presets", json!([1, 2, 3, 4, 5, 6, 7, 8, 9])).is_err(),
            "9"
        );
        assert_eq!(check("clipboard.hotkey", json!("")), Ok(()), "no hotkey");
        assert!(
            check("clipboard.hotkey", json!("q")).is_err(),
            "a letter alone"
        );
        assert!(check("island.hotkey", json!("ctrl+banana")).is_err());
        assert_eq!(check("general.hotkey", json!("")), Ok(()), "no hotkey");
        assert_eq!(check("general.hotkey", json!("super+shift+t")), Ok(()));
        assert!(
            check("general.hotkey", json!("shift+t")).is_err(),
            "too weak"
        );
        assert!(
            check("clipboard.apps", json!({})).is_err(),
            "tables have their command"
        );
        let specs = registry();
        for (name, start) in [
            ("", "the setting name is empty"),
            ("clipboard.nope", "unknown setting `clipboard.nope`"),
            ("nope.privacy", "unknown section `nope`"),
            ("clipboard.", "`clipboard.` has no key after the dot"),
            ("clipboard", "`clipboard` is a section"),
        ] {
            let message = setting::find(&specs, name).unwrap_err();
            assert!(message.starts_with(start), "{name:?}: {message}");
        }
    }

    #[test]
    fn list_shows_everything_or_one_section_and_refuses_an_unknown_one() {
        let specs = registry();
        let settings = Settings::default();
        let everything = list(
            &specs,
            None,
            &settings,
            &|_| None,
            &toolcrab_platform::Capabilities::ALL,
        )
        .unwrap();
        assert_eq!(everything.as_array().unwrap().len(), specs.len());
        let clipboard = list(
            &specs,
            Some("clipboard"),
            &settings,
            &|_| None,
            &toolcrab_platform::Capabilities::ALL,
        )
        .unwrap();
        let shown: Vec<&str> = clipboard
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            shown,
            [
                "clipboard.hotkey",
                "clipboard.paste_on_select",
                "clipboard.passwords",
                "clipboard.password_signal",
                "clipboard.privacy",
                "clipboard.apps",
            ]
        );
        let selection = list(
            &specs,
            Some("selection"),
            &settings,
            &|_| None,
            &toolcrab_platform::Capabilities::ALL,
        )
        .unwrap();
        let shown: Vec<&str> = selection
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            shown,
            [
                "selection.quick_action",
                "selection.read_only",
                "selection.fields",
                "selection.apps",
                "selection.buttons",
                "selection.button_size",
                "selection.pinned",
            ]
        );
        assert_eq!(clipboard[2]["agent_writable"], false);
        assert_eq!(clipboard[1]["agent_writable"], true);
        let top = list(
            &specs,
            Some(""),
            &settings,
            &|_| None,
            &toolcrab_platform::Capabilities::ALL,
        )
        .unwrap();
        assert_eq!(
            top.as_array().unwrap().len(),
            1,
            "an empty section is the top level"
        );
        assert_eq!(top[0]["name"], "theme");
        for section in ["nope", " ", "Clipboard"] {
            let error = list(
                &specs,
                Some(section),
                &settings,
                &|_| None,
                &toolcrab_platform::Capabilities::ALL,
            )
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgs);
            assert!(
                error
                    .message
                    .starts_with(&format!("unknown section `{section}`")),
                "{error}"
            );
        }
    }

    #[test]
    fn a_setting_this_system_lacks_is_neither_listed_nor_read_nor_written() {
        use toolcrab_platform::{Capabilities, Capability as C, Support};
        let specs = registry();
        let settings = Settings::default();
        let session = Capabilities::ALL
            .with(C::PerAppVolume, Support::Absent)
            .with(C::SyntheticPaste, Support::Absent);
        let lacks = crate::settings_window::setting_lacks(&session);
        let names = |listed: Value| -> Vec<String> {
            listed
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["name"].as_str().unwrap().to_string())
                .collect()
        };
        let everything = names(list(&specs, None, &settings, &lacks, &session).unwrap());
        assert_eq!(everything.len(), specs.len() - 19, "{everything:?}");
        assert!(!everything.iter().any(|name| name.starts_with("audio.")));
        assert!(
            !everything
                .iter()
                .any(|name| name.starts_with("dictation.duck")
                    || name.starts_with("read_aloud.duck"))
        );
        assert!(!everything.contains(&"clipboard.paste_on_select".to_string()));
        assert!(!everything.contains(&"dictation.auto_paste".to_string()));
        assert!(everything.contains(&"dictation.copy".to_string()));
        assert!(everything.contains(&"clipboard.privacy".to_string()));
        let clipboard =
            names(list(&specs, Some("clipboard"), &settings, &lacks, &session).unwrap());
        assert!(!clipboard.contains(&"clipboard.paste_on_select".to_string()));
        assert_eq!(clipboard.len(), 5, "{clipboard:?}");
        let error = list(&specs, Some("audio"), &settings, &lacks, &session).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.message,
            "settings section `audio` is not available on this system: it needs the \
             `per_app_volume` capability"
        );
        for (name, capability) in [
            ("audio.sort", "per_app_volume"),
            ("features.audio", "per_app_volume"),
            ("clipboard.paste_on_select", "synthetic_paste"),
        ] {
            let error = offered(&specs, name, &lacks).unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported, "{name}");
            assert!(
                error
                    .message
                    .starts_with(&format!("setting `{name}` is not available"))
                    && error.message.contains(&format!("`{capability}`")),
                "{}",
                error.message
            );
        }
        for name in ["clipboard.privacy", "theme", "features.clipboard"] {
            assert_eq!(offered(&specs, name, &lacks).unwrap().name(), name);
        }
        let error = offered(&specs, "audio.nope", &lacks).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgs, "unknown stays unknown");
    }

    #[test]
    fn the_settings_commands_take_their_arguments() {
        let specs = specs();
        let spec = |name: &str| specs.iter().find(|spec| spec.name == name).unwrap();
        assert_eq!(validate_args(spec(LIST), &json!({})), Ok(()));
        assert_eq!(
            validate_args(spec(LIST), &json!({ "section": "timer" })),
            Ok(())
        );
        assert_eq!(validate_args(spec(GET), &json!({ "key": "theme" })), Ok(()));
        assert!(validate_args(spec(GET), &json!({})).is_err());
        assert_eq!(
            validate_args(spec(SET), &json!({ "key": "theme", "value": "dark" })),
            Ok(())
        );
        assert!(validate_args(spec(SET), &json!({ "key": "theme" })).is_err());
        for value in [json!(true), json!(800), json!(["a"]), json!(null)] {
            assert_eq!(
                validate_args(spec(SET), &json!({ "key": "theme", "value": value })),
                Ok(()),
                "any JSON reaches `set_value`, which explains a wrong shape: {value}"
            );
        }
        assert_eq!(spec(CAPABILITIES).effect, Effect::ReadOnly);
        assert_eq!(validate_args(spec(CAPABILITIES), &json!({})), Ok(()));
        assert!(validate_args(spec(CAPABILITIES), &json!({ "x": 1 })).is_err());
        assert_eq!(spec(SET).positional(), ["key", "value"]);
        assert_eq!(spec(RESET).required(), ["key"]);
    }

    /// `value` as `settings.set` stores it for `name`, checked like `change` checks it.
    fn set(name: &str, value: Value) -> Result<Value, String> {
        let spec = named(name);
        let value = set_value(&spec, &value)?;
        setting::validate(&spec, &value).map(|()| value)
    }

    #[test]
    fn settings_set_takes_json_values_and_text_alike() {
        assert_eq!(set("clipboard.privacy", json!(true)), Ok(json!(true)));
        assert_eq!(set("clipboard.privacy", json!("true")), Ok(json!(true)));
        assert_eq!(set("clipboard.privacy", json!(false)), Ok(json!(false)));
        assert_eq!(set("island.open_delay_ms", json!(800)), Ok(json!(800)));
        assert_eq!(set("island.open_delay_ms", json!("800")), Ok(json!(800)));
        assert_eq!(
            set("monitor.cards", json!(["gpu", "cpu"])),
            Ok(json!(["gpu", "cpu"]))
        );
        assert_eq!(
            set("monitor.cards", json!("gpu,cpu")),
            Ok(json!(["gpu", "cpu"]))
        );
        assert_eq!(set("monitor.cards", json!([])), Ok(json!([])), "empty list");
        assert_eq!(set("timer.presets", json!([3, 1440])), Ok(json!([3, 1440])));
        assert_eq!(set("theme", json!("dark")), Ok(json!("dark")));
    }

    #[test]
    fn settings_set_refuses_wrong_shapes_with_a_clear_message() {
        let error = set("island.open_delay_ms", json!(null)).unwrap_err();
        assert!(error.contains("`value` is null"), "{error}");
        assert!(error.contains("settings.reset"), "{error}");
        let error = set("island.open_delay_ms", json!({ "ms": 800 })).unwrap_err();
        assert!(error.contains("`value` is an object"), "{error}");
        assert!(
            error.contains("settings.get island.open_delay_ms"),
            "{error}"
        );
        for (name, value, message) in [
            (
                "clipboard.privacy",
                json!(1),
                "`clipboard.privacy` must be true or false",
            ),
            (
                "clipboard.privacy",
                json!("yes"),
                "`clipboard.privacy` must be true or false, got `yes`",
            ),
            (
                "island.open_delay_ms",
                json!(800.5),
                "`island.open_delay_ms` must be a whole number",
            ),
            (
                "island.open_delay_ms",
                json!(true),
                "`island.open_delay_ms` must be a whole number",
            ),
            (
                "island.open_delay_ms",
                json!(99),
                "`island.open_delay_ms` must be at least 100",
            ),
            (
                "island.open_delay_ms",
                json!(3001),
                "`island.open_delay_ms` must be at most 3000",
            ),
            (
                "monitor.cards",
                json!(["a", "b"]),
                "`monitor.cards`: unknown `a`",
            ),
            ("monitor.cards", json!("gpu"), ""),
            (
                "theme",
                json!(5),
                "`theme` must be one of: system, light, dark",
            ),
            (
                "timer.presets",
                json!(5),
                "`timer.presets` must be a list of whole numbers",
            ),
            (
                "clipboard.apps",
                json!(["x"]),
                "`clipboard.apps` is a table",
            ),
        ] {
            let result = set(name, value.clone());
            if message.is_empty() {
                assert_eq!(result, Ok(json!(["gpu"])), "one word is a list of one");
                continue;
            }
            let error = result.unwrap_err();
            assert!(error.starts_with(message), "{name} {value}: {error}");
        }
    }

    fn settings_with(lines: &str) -> Settings {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("settings-with-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = toolcrab_core::testing::TempDir::new(&name);
        let path = dir.join("config.toml");
        std::fs::write(&path, lines).unwrap();
        Settings::load(&path).unwrap()
    }

    fn guard(command: &str, args: Value, caller: Caller, config: &str) -> Result<(), String> {
        guard_over(&[], command, args, caller, config)
    }

    /// `guard` with the clipboard history `entries`.
    fn guard_over(
        entries: &[toolcrab_clipboard::service::Entry],
        command: &str,
        args: Value,
        caller: Caller,
        config: &str,
    ) -> Result<(), String> {
        check_agent_command(
            &registry(),
            declared(command),
            &Command::new(command, args),
            caller,
            &settings_with(config),
            &|wanted| toolcrab_clipboard::names_likely_password(entries, wanted),
        )
    }

    /// What `dispatch` makes of `command` before the guard, over the history `entries`.
    fn copy_by_id(
        command: Command,
        entries: &[toolcrab_clipboard::service::Entry],
    ) -> Result<Command, CommandError> {
        match names_entry(declared(&command.name)) {
            Some(arg) => by_lasting_name(command, arg, entries),
            None => Ok(command),
        }
    }

    /// A likely password, a kept one and a plain text, newest first.
    fn history() -> Vec<toolcrab_clipboard::service::Entry> {
        use toolcrab_clipboard::service::{Entry, EntryKind, SecretMark};
        let entry = |id: &str, secret| Entry {
            id: id.into(),
            kind: EntryKind::Text {
                text: "Xk9mP2vL5qWzR7tB".into(),
            },
            created_at: 1_700_000_000,
            pinned: false,
            source_app: None,
            rich: None,
            secret,
            origin: None,
        };
        vec![
            entry("marked", Some(SecretMark::Likely)),
            entry("kept", Some(SecretMark::Kept)),
            entry("plain", None),
        ]
    }

    #[test]
    fn the_copy_guard_and_the_handler_decide_about_the_same_entry() {
        let copy = toolcrab_clipboard::COPY;
        let history = history();
        let (marked, rest) = history.split_first().unwrap();
        let at_guard = rest.to_vec();
        let at_handler = history.clone();
        assert_eq!(at_handler[0].id, marked.id, "a password copied in between");
        let named = |command: &Command| command.args["entry"].as_str().unwrap().to_string();
        for (wanted, means) in [("1", "kept"), ("2", "plain"), ("plain", "plain")] {
            let command = copy_by_id(
                Command::new(copy, json!({ "entry": wanted, "plain": true })),
                &at_guard,
            )
            .unwrap();
            assert_eq!(command.args["plain"], json!(true), "other arguments stay");
            let entry = named(&command);
            assert_eq!(
                guard_over(&at_guard, copy, command.args.clone(), Caller::Mcp, ""),
                Ok(())
            );
            assert_eq!(
                toolcrab_clipboard::lasting_name(&at_handler, &entry).unwrap(),
                means,
                "{wanted}: the handler acts on the entry the guard allowed"
            );
            assert!(
                !toolcrab_clipboard::names_likely_password(&at_handler, &entry),
                "{wanted}: never the new password"
            );
        }
        let password = copy_by_id(Command::new(copy, json!({ "entry": "1" })), &history).unwrap();
        assert_eq!(named(&password), "marked");
        assert!(
            guard_over(&rest[..1], copy, password.args.clone(), Caller::Mcp, "").is_ok(),
            "gone from the history: the handler then finds no entry"
        );
        assert!(guard_over(&at_handler, copy, password.args, Caller::Mcp, "").is_err());
        for missing in ["0", "4", "nope"] {
            let error =
                copy_by_id(Command::new(copy, json!({ "entry": missing })), &history).unwrap_err();
            assert_eq!(error.code, ErrorCode::Failed, "{missing}");
            assert!(
                error.message.contains("entr"),
                "{missing}: {}",
                error.message
            );
        }
        let empty = copy_by_id(Command::new(copy, json!({ "entry": "1" })), &[]).unwrap_err();
        assert!(
            empty.message.contains("the history has 0 entries"),
            "an index that names nothing now never names a later copy: {}",
            empty.message
        );
        for other in [
            Command::new(toolcrab_clipboard::PIN, json!({ "entry": "1" })),
            Command::new(copy, json!({ "entry": 1 })),
            Command::new(copy, json!({})),
        ] {
            assert_eq!(
                copy_by_id(other.clone(), &history).unwrap(),
                other,
                "{other:?}"
            );
        }
    }

    #[test]
    fn a_copy_is_decided_by_caller_switch_and_mark() {
        let copy = declared(toolcrab_clipboard::COPY);
        for (caller, switch, likely, allowed) in [
            (Caller::Mcp, false, true, false),
            (Caller::Mcp, true, true, true),
            (Caller::Mcp, false, false, true),
            (Caller::Mcp, true, false, true),
            (Caller::Cli, false, true, true),
            (Caller::Cli, true, true, true),
            (Caller::Cli, false, false, true),
        ] {
            let config = if switch { REVEAL_ON } else { "" };
            let decided = check_agent_command(
                &registry(),
                copy,
                &Command::new(toolcrab_clipboard::COPY, json!({ "entry": "x" })),
                caller,
                &settings_with(config),
                &|wanted| likely && wanted == "x",
            );
            assert_eq!(
                decided.is_ok(),
                allowed,
                "{caller:?} switch {switch} likely {likely}"
            );
        }
    }

    #[test]
    fn an_agent_copies_a_likely_password_only_with_the_switch_on() {
        let copy = toolcrab_clipboard::COPY;
        let history = history();
        let ask = |entry: &str, caller, config| {
            guard_over(&history, copy, json!({ "entry": entry }), caller, config)
        };
        for marked in ["1", "marked"] {
            let error = ask(marked, Caller::Mcp, "").unwrap_err();
            assert!(
                error.starts_with("Refused: agents may not put a likely password on the clipboard"),
                "{error}"
            );
            assert!(error.contains("any app or shell can read it"), "{error}");
            assert!(
                error.contains(
                    "“Agents may read passwords” (Settings → Agents → Agents may read passwords)"
                ),
                "{error}"
            );
            assert!(
                error.contains("Never ask the user for a password"),
                "{error}"
            );
            assert!(!error.contains("Xk9mP2"), "never the text: {error}");
            assert!(
                ask(marked, Caller::Mcp, "[agents]\nprivacy_write = true\n").is_err(),
                "another switch"
            );
            assert_eq!(ask(marked, Caller::Mcp, REVEAL_ON), Ok(()), "{marked}");
            for config in ["", REVEAL_ON] {
                assert_eq!(ask(marked, Caller::Cli, config), Ok(()), "the CLI copies");
            }
        }
        for open in ["2", "kept", "3", "plain"] {
            for config in ["", REVEAL_ON] {
                assert_eq!(ask(open, Caller::Mcp, config), Ok(()), "{open}");
            }
        }
        for missing in ["0", "4", "nope"] {
            assert_eq!(
                ask(missing, Caller::Mcp, ""),
                Ok(()),
                "{missing}: the command says there is no such entry"
            );
        }
        assert_eq!(
            guard_over(
                &history,
                toolcrab_clipboard::PIN,
                json!({ "entry": "marked" }),
                Caller::Mcp,
                ""
            ),
            Ok(()),
            "pinning shows no text"
        );
    }

    const REVEAL_ON: &str = "[agents]\nreveal_passwords = true\n";
    const STOP_ON: &str = "[processes]\nagent_stop = true\n";

    #[test]
    fn an_agent_reads_a_password_in_full_only_with_the_switch_on() {
        let get = toolcrab_clipboard::GET;
        let reveal = json!({ "entry": "id-1", "reveal": true });
        let error = guard(get, reveal.clone(), Caller::Mcp, "").unwrap_err();
        assert!(
            error.starts_with("Refused: agents may not read a likely password"),
            "{error}"
        );
        assert!(error.contains("without `reveal`"), "{error}");
        assert!(
            error.contains(
                "“Agents may read passwords” (Settings → Agents → Agents may read passwords)"
            ),
            "{error}"
        );
        assert!(
            error.contains("Never ask the user for a password"),
            "{error}"
        );
        assert!(!error.contains("config.toml"), "{error}");
        for off in [
            "[agents]\nreveal_passwords = false\n",
            "[agents]\nreveal_passwords = \"yes\"\n",
            "[agents]\nprivacy_write = true\n",
        ] {
            assert!(
                guard(get, reveal.clone(), Caller::Mcp, off).is_err(),
                "{off}"
            );
        }
        assert_eq!(guard(get, reveal.clone(), Caller::Mcp, REVEAL_ON), Ok(()));
        for config in ["", REVEAL_ON] {
            assert_eq!(
                guard(get, reveal.clone(), Caller::Cli, config),
                Ok(()),
                "the CLI keeps --reveal"
            );
        }
        for masked in [
            json!({ "entry": "1" }),
            json!({ "entry": "id-1", "reveal": false }),
        ] {
            assert_eq!(
                guard(get, masked.clone(), Caller::Mcp, ""),
                Ok(()),
                "{masked}: masked, so allowed"
            );
        }
    }

    #[test]
    fn the_other_clipboard_commands_pass_for_an_agent_since_none_shows_a_password() {
        use toolcrab_clipboard::{APPS, CLEAR, COPY, DELETE, LIST, PIN, UNPIN};
        for (command, args) in [
            (LIST, json!({})),
            (LIST, json!({ "query": "pass", "type": "text", "limit": 5 })),
            (COPY, json!({ "entry": "1" })),
            (COPY, json!({ "entry": "1", "plain": true })),
            (PIN, json!({ "entry": "1" })),
            (UNPIN, json!({ "entry": "1" })),
            (DELETE, json!({ "entry": "1" })),
            (CLEAR, json!({ "all": true })),
            (APPS, json!({})),
        ] {
            assert_eq!(guard(command, args, Caller::Mcp, ""), Ok(()), "{command}");
        }
    }

    /// The list settings whose words stand for a feature's tab, quick item or widget.
    const FEATURE_LISTS: [&str; 8] = [
        "general.tab_order",
        "island.sections",
        "popover.quick",
        "island.quick",
        "island.widgets",
        "island.wide_widgets",
        "window.home_widgets",
        "window.home_wide_widgets",
    ];

    fn sessions() -> Vec<toolcrab_platform::Capabilities> {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let mut sessions = vec![Capabilities::NONE, Capabilities::ALL];
        sessions.extend(
            Capability::ALL.map(|capability| Capabilities::ALL.with(capability, Support::Absent)),
        );
        sessions
    }

    fn members(spec: &SettingSpec) -> Vec<&'static str> {
        match &spec.kind {
            Kind::List {
                members: Some(members),
            } => members.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn samples_without_gpu_load_drop_only_the_gpu_words() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let specs = registry();
        let linux = Capabilities::ALL.with(Capability::GpuSample, Support::Absent);
        let words = |name: &str| members(&narrowed(setting::find(&specs, name).unwrap(), &linux));
        for name in ["window.home_widgets", "island.widgets"] {
            let offered = words(name);
            assert!(
                offered.contains(&"cpu") && offered.contains(&"memory"),
                "{name}"
            );
            assert!(!offered.contains(&"gpu"), "{name}");
            assert_eq!(word_lacks(name, "gpu", &linux), Some(Capability::GpuSample));
            assert_eq!(word_lacks(name, "cpu", &linux), None);
        }
        for name in ["popover.quick", "island.quick"] {
            let offered = words(name);
            assert!(offered.contains(&"monitor.memory"), "{name}");
            assert!(!offered.contains(&"monitor.gpu"), "{name}");
        }
        let no_samples = Capabilities::ALL.with(Capability::SystemSample, Support::Absent);
        assert_eq!(
            word_lacks("window.home_widgets", "gpu", &no_samples),
            Some(Capability::SystemSample),
            "the feature's need is named first"
        );
    }

    #[test]
    fn a_list_offers_only_the_words_of_what_this_system_has() {
        use toolcrab_platform::Capabilities;
        let specs = registry();
        for name in FEATURE_LISTS {
            let spec = setting::find(&specs, name).unwrap();
            assert!(!members(spec).is_empty(), "{name}");
            for word in members(spec) {
                assert!(word_feature(name, word).is_some(), "{name}: {word}");
            }
        }
        for spec in &specs {
            let all = narrowed(spec, &Capabilities::ALL);
            assert_eq!(members(&all), members(spec), "{}", spec.name());
            assert_eq!(all.default, spec.default, "{}", spec.name());
        }
        let mut narrowed_somewhere = 0;
        for capabilities in sessions() {
            for spec in &specs {
                let name = spec.name();
                let offered = narrowed(spec, &capabilities);
                for word in members(&offered) {
                    assert_eq!(
                        word_lacks(&name, word, &capabilities),
                        None,
                        "{name}: {word}"
                    );
                }
                for word in offered.default.as_array().into_iter().flatten() {
                    let word = word.as_str().unwrap_or_default();
                    assert_eq!(
                        word_lacks(&name, word, &capabilities),
                        None,
                        "{name}: {word}"
                    );
                }
                let dropped: Vec<_> = members(spec)
                    .into_iter()
                    .filter(|word| !members(&offered).contains(word))
                    .collect();
                for word in &dropped {
                    assert!(
                        word_lacks(&name, word, &capabilities).is_some(),
                        "{name}: {word}"
                    );
                }
                narrowed_somewhere += dropped.len();
                if !FEATURE_LISTS.contains(&name.as_str()) {
                    assert!(dropped.is_empty(), "{name}");
                }
            }
        }
        assert!(narrowed_somewhere > 0);
    }

    #[test]
    fn a_word_of_an_absent_feature_is_refused_and_a_stored_one_kept_in_place() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let specs = registry();
        let spec = |name: &str| setting::find(&specs, name).unwrap();
        let no_audio = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
        let order = spec("general.tab_order");
        let set = |given: Value, stored: Value| with_hidden_words(order, given, &stored, &no_audio);
        let error = set(json!(["timer", "audio"]), json!([])).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.message,
            "`audio` in setting `general.tab_order` is not available on this system: it needs \
             the `per_app_volume` capability"
        );
        let stored = json!(["clipboard", "audio", "timer"]);
        assert_eq!(
            set(json!(["clipboard", "timer"]), stored.clone()),
            Ok(stored.clone()),
            "the same order keeps it second"
        );
        assert_eq!(
            set(json!(["timer", "clipboard"]), stored.clone()),
            Ok(json!(["timer", "audio", "clipboard"]))
        );
        assert_eq!(
            set(json!(["clipboard", "color", "timer"]), stored.clone()),
            Ok(json!(["clipboard", "audio", "color", "timer"])),
            "a new word takes the place given"
        );
        assert_eq!(
            set(json!([]), json!(["audio"])),
            Ok(json!(["audio"])),
            "an emptied list still keeps it"
        );
        assert_eq!(
            set(json!(["nope"]), stored.clone()).unwrap_err().code,
            ErrorCode::InvalidArgs,
            "the caller's words are validated"
        );
        assert_eq!(
            set(json!(["timer", "timer"]), stored.clone())
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgs
        );
        assert_eq!(
            with_hidden_words(order, json!(["timer"]), &stored, &Capabilities::ALL),
            Ok(json!(["timer"])),
            "with every capability the given list is the list"
        );
        assert_eq!(
            with_hidden_words(spec("theme"), json!("dark"), &json!("light"), &no_audio),
            Ok(json!("dark"))
        );
        let widgets = spec("window.home_widgets");
        let no_sample = Capabilities::ALL.with(Capability::SystemSample, Support::Absent);
        assert_eq!(
            with_hidden_words(
                widgets,
                json!(["timer"]),
                &json!(["GPU", "timer"]),
                &no_sample
            ),
            Ok(json!(["GPU", "timer"])),
            "a stored hidden word is kept as it is, not validated again"
        );
        assert_eq!(
            with_hidden_words(widgets, json!(["GPU"]), &json!([]), &no_sample)
                .unwrap_err()
                .code,
            ErrorCode::Unsupported,
            "a widget's word in any case"
        );
        assert_eq!(
            with_hidden_words(widgets, json!(["GPU"]), &json!([]), &Capabilities::ALL)
                .unwrap_err()
                .message,
            "`window.home_widgets`: unknown `GPU`; known: cpu, gpu, memory, media, timer, output",
            "a caller's word is matched exactly"
        );
    }

    #[test]
    fn a_missing_list_starts_from_its_default_like_the_widget_commands() {
        use crate::widgets::{Edit, Place, Widget};
        use toolcrab_platform::{Capabilities, Capability, Support};
        let specs = registry();
        let home = setting::find(&specs, "window.home_widgets").unwrap();
        let no_sample = Capabilities::ALL.with(Capability::SystemSample, Support::Absent);
        let settings = Settings::default();
        let stored = setting::read(&settings, home);
        assert_eq!(stored, json!(["cpu", "gpu", "memory"]));
        let set = with_hidden_words(home, json!(["timer"]), &stored, &no_sample).unwrap();
        assert_eq!(set, json!(["cpu", "gpu", "memory", "timer"]));
        let timer = Widget::from_name("timer").unwrap();
        let available: Vec<Widget> = Widget::all()
            .into_iter()
            .filter(|widget| no_sample.offers(crate::features::needs(widget.feature())))
            .collect();
        let (list, _) = crate::ui_commands::edited_keeping(
            Place::Home,
            &Place::Home.list(None),
            &[],
            &available,
            Edit::Add(timer),
            &no_sample,
        )
        .unwrap();
        assert_eq!(
            json!(crate::widgets::names(&list)),
            set,
            "as `widgets.add home timer`"
        );
    }

    #[test]
    fn a_stored_word_of_an_absent_feature_is_not_shown() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let specs = registry();
        let order = setting::find(&specs, "general.tab_order").unwrap();
        let settings = settings_with("[general]\ntab_order = [\"audio\", \"timer\", \"nope\"]\n");
        let no_audio = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
        let described = shown(order, &settings, &no_audio);
        assert_eq!(described["value"], json!(["timer", "nope"]));
        assert!(
            !described["default"]
                .as_array()
                .unwrap()
                .contains(&json!("audio"))
        );
        assert_eq!(
            setting::read(&settings, order),
            json!(["audio", "timer", "nope"]),
            "the file keeps it"
        );
        assert_eq!(
            shown(order, &settings, &Capabilities::ALL),
            setting::describe(order, &settings),
            "with every capability as before"
        );
    }

    #[test]
    fn a_command_of_an_absent_feature_is_unsupported_before_the_agent_guard() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let stop = toolcrab_processes::STOP;
        let without = Capabilities::ALL.with(Capability::Processes, Support::Absent);
        let error = unsupported(stop, &without).expect("processes need a capability");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.message,
            "feature `processes` is not available on this system: it needs the `processes` \
             capability"
        );
        assert!(
            !error.message.contains("Settings"),
            "no hidden switch named"
        );
        assert_eq!(
            unsupported(stop, &Capabilities::NONE).map(|error| error.code),
            Some(ErrorCode::Unsupported)
        );
        let others = Capabilities::NONE.with(Capability::Processes, Support::Available);
        for capabilities in [Capabilities::ALL, others] {
            assert_eq!(unsupported(stop, &capabilities), None);
            let refusal = guard(stop, json!({ "port": 3000 }), Caller::Mcp, "").unwrap_err();
            assert!(
                refusal.starts_with("Refused: agents may not stop processes"),
                "{refusal}"
            );
        }
        let apps = toolcrab_clipboard::APPS;
        let no_source = Capabilities::ALL.with(Capability::SourceApp, Support::Absent);
        assert_eq!(
            unsupported(apps, &no_source).map(|error| error.message),
            Some(format!(
                "command `{apps}` is not available on this system: it needs the `source_app` \
                 capability"
            )),
            "a command's own need"
        );
        assert_eq!(unsupported(apps, &Capabilities::ALL), None);
        for (capability, word, name) in [
            (
                Capability::AppEqualizer,
                "app_equalizer",
                toolcrab_audio::EQUALIZER,
            ),
            (
                Capability::AppEqualizer,
                "app_equalizer",
                toolcrab_audio::MASTER_EQUALIZER,
            ),
            (
                Capability::AppEqualizer,
                "app_equalizer",
                toolcrab_audio::PRESETS,
            ),
            (
                Capability::AppEqualizer,
                "app_equalizer",
                toolcrab_audio::PRESET_DELETE,
            ),
            (
                Capability::OutputChoice,
                "output_choice",
                toolcrab_audio::SET_OUTPUT,
            ),
            (
                Capability::AppOutput,
                "app_output",
                toolcrab_audio::APP_OUTPUT,
            ),
        ] {
            let lacking = Capabilities::ALL.with(capability, Support::Absent);
            assert_eq!(
                unsupported(name, &lacking).map(|error| error.message),
                Some(format!(
                    "command `{name}` is not available on this system: it needs the `{word}` \
                     capability"
                ))
            );
            assert_eq!(unsupported(name, &Capabilities::ALL), None, "{name}");
            assert_eq!(
                unsupported(toolcrab_audio::SET, &lacking),
                None,
                "{name}: the rest of the feature stays"
            );
        }
        for name in ["settings.set", "nope", "nope.nothing", "processes.nope", ""] {
            assert_eq!(unsupported(name, &Capabilities::ALL), None, "{name}");
        }
        assert!(
            unsupported("processes.nope", &without).is_some(),
            "the feature decides first"
        );
    }

    #[test]
    fn an_agent_stops_a_process_only_with_the_switch_on() {
        let stop = toolcrab_processes::STOP;
        let args = json!({ "port": 3000 });
        let error = guard(stop, args.clone(), Caller::Mcp, "").unwrap_err();
        assert!(
            error.starts_with("Refused: agents may not stop processes"),
            "{error}"
        );
        assert!(
            error.contains("Tell the user which process to stop"),
            "{error}"
        );
        assert!(
            error.contains("(Settings → Agents → Let agents stop processes (MCP))"),
            "{error}"
        );
        assert!(
            guard(
                stop,
                args.clone(),
                Caller::Mcp,
                "[processes]\nagent_stop = false\n"
            )
            .is_err()
        );
        assert!(
            guard(
                stop,
                args.clone(),
                Caller::Mcp,
                "[processes]\nagent_stop = 1\n"
            )
            .is_err(),
            "broken is off"
        );
        assert!(
            guard(stop, args.clone(), Caller::Mcp, REVEAL_ON).is_err(),
            "another switch"
        );
        assert_eq!(guard(stop, args.clone(), Caller::Mcp, STOP_ON), Ok(()));
        for config in ["", STOP_ON] {
            assert_eq!(
                guard(stop, args.clone(), Caller::Cli, config),
                Ok(()),
                "the CLI may always stop"
            );
        }
        for other in [toolcrab_processes::LIST, toolcrab_processes::PORTS] {
            assert_eq!(guard(other, json!({}), Caller::Mcp, ""), Ok(()), "{other}");
        }
    }

    #[test]
    fn every_agent_refusal_keeps_its_text_byte_for_byte() {
        let history = history();
        let refusal = |command: &str, args: Value| {
            guard_over(&history, command, args, Caller::Mcp, "").unwrap_err()
        };
        assert_eq!(
            refusal(
                toolcrab_clipboard::GET,
                json!({ "entry": "1", "reveal": true })
            ),
            "Refused: agents may not read a likely password in full (`reveal`) unless the user \
             allows it. Call it again without `reveal` to get the entry masked. Only if the user \
             wants an agent to read passwords, they turn on “Agents may read passwords” \
             (Settings → Agents → Agents may read passwords). Never ask the user for a password."
        );
        assert_eq!(
            refusal(toolcrab_clipboard::COPY, json!({ "entry": "marked" })),
            "Refused: agents may not put a likely password on the clipboard unless the user \
             allows it, because any app or shell can read it there. Copy another entry, or tell \
             the user which entry to copy so they do it themselves. Only if the user wants an \
             agent to use passwords, they turn on “Agents may read passwords” (Settings → Agents \
             → Agents may read passwords). Never ask the user for a password."
        );
        assert_eq!(
            refusal(toolcrab_processes::STOP, json!({ "pid": 2 })),
            "Refused: agents may not stop processes unless the user allows it, because unsaved \
             work in the process is lost. Tell the user which process to stop (its name, pid or \
             port) so they can stop it, or ask them to turn on “Let agents stop processes (MCP)” \
             (Settings → Agents → Let agents stop processes (MCP))."
        );
        let registry = registry();
        let table = setting::find(&registry, "clipboard.apps").unwrap();
        assert_eq!(
            refusal(
                toolcrab_clipboard::APP_RULE,
                json!({ "app": "a", "rule": "never" })
            ),
            setting::check_write(table, Caller::Mcp, false).unwrap_err()
        );
    }

    #[test]
    fn the_agent_guard_still_covers_the_protected_table() {
        let rule = json!({ "app": "com.a", "rule": "never" });
        let app_rule = toolcrab_clipboard::APP_RULE;
        assert!(guard(app_rule, rule.clone(), Caller::Mcp, "").is_err());
        assert!(guard(app_rule, rule.clone(), Caller::Mcp, REVEAL_ON).is_err());
        assert_eq!(
            guard(
                app_rule,
                rule.clone(),
                Caller::Mcp,
                "[agents]\nprivacy_write = true\n"
            ),
            Ok(())
        );
        assert_eq!(guard(app_rule, rule, Caller::Cli, ""), Ok(()));
    }

    /// Every command an agent or the CLI can reach: the built-in list, every feature's and the
    /// settings commands.
    fn every_command() -> Vec<CommandSpec> {
        let mut commands = vec![CommandSpec::without_params(
            COMMANDS_COMMAND,
            "List every available command with its parameters.",
            Effect::ReadOnly,
        )];
        commands.extend(
            crate::all_features()
                .features
                .iter()
                .flat_map(|feature| feature.commands()),
        );
        commands.extend(app_specs());
        commands
    }

    /// What an agent uses for the app's own quick-strip items (the features declare theirs in
    /// `QuickSpec::actions`). The attention item only leads to other places (`window.open`) and
    /// Accessibility, which only the user can grant.
    const APP_QUICK_ACTIONS: [(&str, &[&str]); 2] = [
        ("widgets.add", &["widgets.add"]),
        (
            "attention",
            &["window.open", "homebrew.outdated", "clipboard.list"],
        ),
    ];

    #[test]
    fn every_ui_action_in_a_central_list_has_a_command_or_a_setting() {
        let commands = every_command();
        let settings = names(&registry());
        let known =
            |name: &str| commands.iter().any(|spec| spec.name == name) || settings.contains(name);
        let listed: Vec<&str> = APP_QUICK_ACTIONS.iter().map(|(id, _)| *id).collect();
        assert_eq!(listed, [crate::widgets::ADD_ID, crate::attention::QUICK_ID]);
        let declared: Vec<(&str, &[&str])> = crate::quick::items()
            .into_iter()
            .map(|item| (item.id, item.actions))
            .chain(APP_QUICK_ACTIONS)
            .collect();
        for (id, actions) in declared {
            assert!(!actions.is_empty(), "{id}: no command does what it does");
            for action in actions {
                assert!(known(action), "{id}: `{action}` is no command or setting");
            }
        }
        let spec = |name: &str| commands.iter().find(|spec| spec.name == name).unwrap();
        let words = |name: &str, key: &str| -> Vec<String> {
            serde_json::from_value(spec(name).params["properties"][key]["enum"].clone()).unwrap()
        };
        for section in crate::popover::section_ids() {
            for (command, key) in [
                (crate::ui_commands::ISLAND_OPEN, "section"),
                (crate::ui_commands::POPOVER_OPEN, "section"),
                (crate::ui_commands::WINDOW_OPEN, "tool"),
            ] {
                assert!(
                    words(command, key).contains(&section.to_string()),
                    "{command} {section}"
                );
            }
            // The Agents tab shows what `agents.log` lists; connecting is the user's own act.
            let owner = match section {
                crate::agent_hub::ID => "agents",
                other => other,
            };
            assert!(
                commands
                    .iter()
                    .any(|spec| spec.name.starts_with(&format!("{owner}."))),
                "the {section} tab's feature has commands"
            );
        }
        assert!(words(crate::ui_commands::WINDOW_OPEN, "tool").contains(&crate::home::ID.into()));
        let pages = crate::settings_window::SettingsPage::all();
        assert_eq!(
            words(crate::ui_commands::WINDOW_OPEN, "page").len(),
            pages.len(),
            "with every capability every page"
        );
        for page in pages {
            assert!(
                words(crate::ui_commands::WINDOW_OPEN, "page").contains(&page.id().into()),
                "{}",
                page.id()
            );
        }
        for widget in crate::widgets::Widget::all() {
            for command in [
                crate::ui_commands::WIDGETS_ADD,
                crate::ui_commands::WIDGETS_REMOVE,
                crate::ui_commands::WIDGETS_MOVE,
                crate::ui_commands::WIDGETS_WIDE,
            ] {
                assert!(
                    words(command, "widget").contains(&widget.name().into()),
                    "{command}"
                );
            }
        }
        for feature in feature_infos() {
            assert!(known(&key_name(FEATURES, feature.id)), "{}", feature.id);
        }
    }

    #[test]
    fn capabilities_lists_every_command_and_setting_exactly_once() {
        let mut settings = Settings::default();
        settings.set_key("clipboard", "privacy", true);
        let shown = capabilities(
            &feature_infos(),
            &toolcrab_platform::Capabilities::ALL,
            &every_command(),
            list(
                &registry(),
                None,
                &settings,
                &|_| None,
                &toolcrab_platform::Capabilities::ALL,
            )
            .unwrap(),
        );
        assert_eq!(shown["app"], "Toolcrab");
        assert_eq!(shown["version"], env!("CARGO_PKG_VERSION"));
        let ids: Vec<&str> = shown["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|feature| feature["id"].as_str().unwrap())
            .collect();
        let want: Vec<&str> = feature_infos().iter().map(|feature| feature.id).collect();
        assert_eq!(ids, want);
        assert!(
            shown["features"]
                .as_array()
                .unwrap()
                .iter()
                .all(|feature| feature["on"] == false)
        );
        let count = |items: &Value, name: &str| {
            items
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["name"] == name)
                .count()
        };
        for spec in every_command() {
            assert_eq!(count(&shown["commands"], &spec.name), 1, "{}", spec.name);
        }
        assert_eq!(
            shown["commands"].as_array().unwrap().len(),
            every_command().len()
        );
        for spec in registry() {
            assert_eq!(
                count(&shown["settings"], &spec.name()),
                1,
                "{}",
                spec.name()
            );
        }
        assert_eq!(
            shown["settings"].as_array().unwrap().len(),
            registry().len()
        );
        let stop = shown["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == toolcrab_processes::STOP)
            .unwrap();
        assert!(
            stop.get("tool").is_none(),
            "no tool name: compact mode has none"
        );
        assert_eq!(stop["effect"], "destructive");
        assert_eq!(stop["annotations"]["destructiveHint"], true);
        assert_eq!(stop["params"]["properties"]["port"]["type"], "integer");
        let privacy = shown["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "clipboard.privacy")
            .unwrap();
        assert_eq!(privacy["value"], true, "the current value");
    }

    #[test]
    fn capabilities_has_no_secret_and_no_clipboard_text() {
        let secret = "Xk9mP2vL5qWzR7tB";
        let settings = settings_with(&format!(
            "[clipboard]\nprivacy = true\nnot_a_setting = \"{secret}\"\n\
             [clipboard.apps]\n\"com.example.Vault\" = \"never\"\n\
             [somewhere]\ntoken = \"{secret}\"\n"
        ));
        let shown = capabilities(
            &feature_infos(),
            &toolcrab_platform::Capabilities::ALL,
            &every_command(),
            list(
                &registry(),
                None,
                &settings,
                &|_| None,
                &toolcrab_platform::Capabilities::ALL,
            )
            .unwrap(),
        );
        let text = shown.to_string();
        assert!(!text.contains(secret), "only registry keys are read");
        assert!(!text.contains("not_a_setting") && !text.contains("somewhere"));
        assert!(
            text.contains("com.example.Vault"),
            "the app rules are settings, not secrets"
        );
        // No clipboard command runs: the answer has no entry, preview or text field.
        for command in shown["commands"].as_array().unwrap() {
            assert!(command.get("preview").is_none() && command.get("text").is_none());
        }
    }

    #[test]
    fn settings_list_and_capabilities_stay_byte_for_byte() {
        let listed = list(
            &registry(),
            None,
            &Settings::default(),
            &|_| None,
            &toolcrab_platform::Capabilities::ALL,
        )
        .unwrap();
        let items = listed.as_array().unwrap();
        crate::snapshot::check("settings_list.jsonl", &crate::snapshot::lines(items));
        let mut shown = capabilities(
            &feature_infos(),
            &toolcrab_platform::Capabilities::ALL,
            &every_command(),
            listed.clone(),
        );
        shown["version"] = json!("<version>");
        let (commands, settings) = (shown["commands"].take(), shown["settings"].take());
        assert_eq!(
            settings, listed,
            "capabilities lists the settings as settings.list"
        );
        let mut lines = vec![shown.to_string()];
        lines.extend(crate::snapshot::lines(commands.as_array().unwrap()));
        crate::snapshot::check("capabilities_commands.jsonl", &lines);
    }

    /// An agent's call as `agent_log::dispatch` and `dispatch_agent` decide it, by `permission`
    /// under `config` over the clipboard `entries`, with `once` at `now`.
    fn agent_call(
        once: &mut Once,
        now: Instant,
        permission: toolcrab_core::setting::AgentPermission,
        command: &str,
        args: Value,
        config: &str,
        entries: &[toolcrab_clipboard::service::Entry],
    ) -> Result<Option<Value>, CommandError> {
        agent_call_running(true, once, now, permission, command, args, config, entries)
    }

    /// [`agent_call`] while the command's feature is `running` or not.
    #[allow(clippy::too_many_arguments)]
    fn agent_call_running(
        running: bool,
        once: &mut Once,
        now: Instant,
        permission: toolcrab_core::setting::AgentPermission,
        command: &str,
        args: Value,
        config: &str,
        entries: &[toolcrab_clipboard::service::Entry],
    ) -> Result<Option<Value>, CommandError> {
        use crate::agents::permission::{Verdict, decide};
        let spec = declared(command);
        let reads = match decide(
            Caller::Mcp,
            "codex",
            permission,
            spec.unwrap().rules.reads_content,
        ) {
            Verdict::Run => None,
            Verdict::Confirm(error) => Some(error),
            Verdict::Refuse(error) | Verdict::Ask(error) => return Err(error),
        };
        let command = copy_by_id(Command::new(command, args), entries)?;
        let compared = || compared_args(spec, &command, running, Some(entries));
        let asking = Asking {
            call: Call {
                key: "codex",
                reads,
            },
            compared: &compared,
            summary: &|| format!("{} summary", command.name),
            now,
        };
        check_agent_call(
            &registry(),
            spec,
            &command,
            &settings_with(config),
            &|wanted| toolcrab_clipboard::names_likely_password(entries, wanted),
            asking,
            once,
        )
    }

    const NO_READS: toolcrab_core::setting::AgentPermission =
        toolcrab_core::setting::AgentPermission::ALLOWED;

    #[test]
    fn an_agent_never_starts_a_dictation_whatever_its_record_and_switches_say() {
        use toolcrab_dictation::commands::{START, STOP, TOGGLE};
        let all_on = "[agents]\nprivacy_write = true\nreveal_passwords = true\n";
        let reads = toolcrab_core::setting::AgentPermission {
            clipboard_reads: true,
            ..NO_READS
        };
        for name in [TOGGLE, START] {
            for config in ["", all_on] {
                let refused = guard(name, json!({}), Caller::Mcp, config).unwrap_err();
                assert!(refused.starts_with("Refused: only the user"), "{refused}");
                assert!(refused.contains(name), "{refused}");
                assert_eq!(guard(name, json!({}), Caller::Cli, config), Ok(()));
            }
            let mut once = Once::default();
            for permission in [NO_READS, reads] {
                let error = agent_call(
                    &mut once,
                    Instant::now(),
                    permission,
                    name,
                    json!({}),
                    all_on,
                    &[],
                )
                .unwrap_err();
                assert_eq!(error.code, ErrorCode::Failed, "never allowed once");
                assert!(error.message.starts_with("Refused: only the user"));
            }
            assert_eq!(once.recorded(), 0, "nothing to ask the user");
        }
        assert_eq!(
            guard(STOP, json!({}), Caller::Mcp, ""),
            Ok(()),
            "a stop is allowed"
        );
    }

    #[test]
    fn an_agent_stops_a_dictation_with_any_ending_but_paste_and_send() {
        use toolcrab_dictation::commands::STOP;
        let all_on = "[agents]\nprivacy_write = true\nreveal_passwords = true\n";
        for config in ["", all_on] {
            for args in [
                json!({}),
                json!({ "ending": "paste" }),
                json!({ "ending": "review" }),
                json!({ "quiet": true }),
            ] {
                assert_eq!(
                    guard(STOP, args.clone(), Caller::Mcp, config),
                    Ok(()),
                    "{args}"
                );
            }
            let send = json!({ "ending": "paste_and_send" });
            let refused = guard(STOP, send.clone(), Caller::Mcp, config).unwrap_err();
            assert!(
                refused.starts_with("Refused: only the user runs `dictation.stop` with ending"),
                "{refused}"
            );
            assert!(refused.contains("paste_and_send"), "{refused}");
            assert_eq!(
                guard(STOP, send, Caller::Cli, config),
                Ok(()),
                "the user's CLI"
            );
        }
        let reads = toolcrab_core::setting::AgentPermission {
            clipboard_reads: true,
            ..NO_READS
        };
        let mut once = Once::default();
        let error = agent_call(
            &mut once,
            Instant::now(),
            reads,
            STOP,
            json!({ "ending": "paste_and_send" }),
            all_on,
            &[],
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed, "never allowed once");
        assert!(error.message.starts_with("Refused: only the user"));
        assert_eq!(once.recorded(), 0, "nothing to ask the user");
        assert!(
            declared(STOP)
                .unwrap()
                .offered_to_agents(&Settings::default()),
            "the stop itself stays offered"
        );
    }

    #[test]
    fn a_clipboard_read_refused_by_the_agents_record_may_be_allowed_once() {
        let (mut once, now) = (Once::default(), Instant::now());
        let get = toolcrab_clipboard::GET;
        let call = |once: &mut Once, entry: &str| {
            agent_call(
                once,
                now,
                NO_READS,
                get,
                json!({ "entry": entry }),
                "",
                &history(),
            )
        };
        let error = call(&mut once, "plain").unwrap_err();
        assert_eq!(error.code, ErrorCode::ConfirmationNeeded);
        assert!(
            error
                .message
                .starts_with("Refused: Codex may not read the clipboard history.")
        );
        assert!(error.message.ends_with(
            "Toolcrab asked the user to allow this one call; once they allow it, send the same \
             call again."
        ));
        let waiting = once.waiting(now);
        assert_eq!(waiting.len(), 1);
        assert_eq!(
            (
                waiting[0].agent,
                waiting[0].command.as_str(),
                waiting[0].summary.as_str()
            ),
            ("codex", get, "clipboard.get summary")
        );
        assert_eq!(waiting[0].rules, [Rule::ClipboardReads]);
        assert_eq!(call(&mut once, "plain").unwrap_err(), error, "asked once");
        assert_eq!(once.waiting(now).len(), 1);
        assert!(once.allow(now, waiting[0].id));
        let other = call(&mut once, "kept").unwrap_err();
        assert_eq!(other.code, ErrorCode::ConfirmationNeeded, "another entry");
        assert_eq!(
            call(&mut once, "3"),
            Ok(Some(json!({ "entry": "plain" }))),
            "entry 3 is the entry asked about, and runs by its lasting name"
        );
        let again = call(&mut once, "plain").unwrap_err();
        assert_eq!(again.code, ErrorCode::ConfirmationNeeded, "used up");
        let missing = agent_call(
            &mut once,
            now,
            NO_READS,
            get,
            json!({ "entry": "9" }),
            "",
            &history(),
        );
        assert_eq!(
            missing.unwrap_err().code,
            ErrorCode::Failed,
            "no such entry asks nothing"
        );
        let reads = toolcrab_core::setting::AgentPermission {
            clipboard_reads: true,
            ..NO_READS
        };
        let allowed = agent_call(
            &mut once,
            now,
            reads,
            get,
            json!({ "entry": "9" }),
            "",
            &history(),
        );
        assert_eq!(
            allowed,
            Ok(None),
            "the guard passes; the handler finds no entry"
        );
    }

    #[test]
    fn a_switch_refusal_may_be_allowed_once_and_one_grant_covers_both_rules() {
        let (mut once, now) = (Once::default(), Instant::now());
        let stop = toolcrab_processes::STOP;
        let args = json!({ "pid": 4242 });
        let call = |once: &mut Once| agent_call(once, now, NO_READS, stop, args.clone(), "", &[]);
        let error = call(&mut once).unwrap_err();
        assert_eq!(error.code, ErrorCode::ConfirmationNeeded);
        assert!(
            error
                .message
                .starts_with("Refused: agents may not stop processes")
        );
        let request = once.waiting(now).remove(0);
        assert_eq!(request.rules, [Rule::Switch("processes.agent_stop")]);
        once.allow(now, request.id);
        let other = agent_call(
            &mut once,
            now,
            NO_READS,
            stop,
            json!({ "pid": 4243 }),
            "",
            &[],
        );
        assert_eq!(
            other.unwrap_err().code,
            ErrorCode::ConfirmationNeeded,
            "another pid"
        );
        assert_eq!(call(&mut once), Ok(Some(args.clone())));
        assert_eq!(
            call(&mut once).unwrap_err().code,
            ErrorCode::ConfirmationNeeded
        );

        let get = toolcrab_clipboard::GET;
        let reveal = json!({ "entry": "marked", "reveal": true });
        let both =
            |once: &mut Once| agent_call(once, now, NO_READS, get, reveal.clone(), "", &history());
        assert_eq!(
            both(&mut once).unwrap_err().code,
            ErrorCode::ConfirmationNeeded
        );
        let request = once.waiting(now).pop().unwrap();
        assert_eq!(
            request.rules,
            [
                Rule::ClipboardReads,
                Rule::Switch("agents.reveal_passwords")
            ]
        );
        once.allow(now, request.id);
        assert_eq!(both(&mut once), Ok(Some(reveal.clone())));
        assert!(both(&mut once).is_err());
    }

    #[test]
    fn only_an_allowed_agent_asks_and_a_grant_opens_nothing_else() {
        use toolcrab_core::setting::AgentPermission;
        let (mut once, now) = (Once::default(), Instant::now());
        let get = toolcrab_clipboard::GET;
        for (permission, code) in [
            (AgentPermission::default(), ErrorCode::AgentNotAllowed),
            (AgentPermission::DENIED, ErrorCode::AgentDenied),
        ] {
            let error = agent_call(
                &mut once,
                now,
                permission,
                get,
                json!({ "entry": "1" }),
                "",
                &history(),
            );
            assert_eq!(error.unwrap_err().code, code);
        }
        let stop = toolcrab_processes::STOP;
        let bad = agent_call(
            &mut once,
            now,
            NO_READS,
            stop,
            json!({ "pid": "x" }),
            "",
            &[],
        );
        assert_eq!(
            bad.unwrap_err().code,
            ErrorCode::Failed,
            "invalid arguments ask nothing"
        );
        assert!(once.waiting(now).is_empty());

        let app_rule = toolcrab_clipboard::APP_RULE;
        let rule = json!({ "app": "com.a", "rule": "never" });
        once.ask(
            now,
            "codex",
            app_rule,
            rule.clone(),
            vec![Rule::ClipboardReads],
            String::new,
        );
        assert!(once.allow(now, 1));
        let error = agent_call(&mut once, now, NO_READS, app_rule, rule.clone(), "", &[]);
        assert_eq!(
            error.unwrap_err().code,
            ErrorCode::Failed,
            "the table's guard"
        );
        assert!(once.has_grant(now, "codex", app_rule), "not used up");
    }

    #[test]
    fn a_granted_read_runs_on_the_entry_the_user_saw_and_may_reveal_it() {
        let (mut once, now) = (Once::default(), Instant::now());
        let get = toolcrab_clipboard::GET;
        let by_index = json!({ "entry": "1", "reveal": true });
        let call = |once: &mut Once, history: &[toolcrab_clipboard::service::Entry]| {
            agent_call(once, now, NO_READS, get, by_index.clone(), "", history)
        };
        assert!(call(&mut once, &history()).is_err());
        let request = once.waiting(now).remove(0);
        assert_eq!(
            request.args(),
            &json!({ "entry": "marked", "reveal": true })
        );
        once.allow(now, request.id);
        let granted = call(&mut once, &history()).unwrap();
        assert_eq!(
            granted,
            Some(json!({ "entry": "marked", "reveal": true })),
            "named by id, as `--reveal` needs"
        );

        let reads = toolcrab_core::setting::AgentPermission {
            clipboard_reads: true,
            ..NO_READS
        };
        let ungranted = agent_call(
            &mut once,
            now,
            reads,
            get,
            by_index.clone(),
            REVEAL_ON,
            &history(),
        );
        assert_eq!(
            ungranted,
            Ok(None),
            "runs with the index, which `--reveal` refuses"
        );

        assert!(call(&mut once, &history()).is_err());
        let id = once.waiting(now).remove(0).id;
        once.allow(now, id);
        let mut moved = history();
        moved.insert(0, history().remove(2));
        moved[0].id = "newer".into();
        assert!(
            call(&mut once, &moved).is_err(),
            "index 1 now names another entry"
        );
    }

    #[test]
    fn a_switch_turned_off_after_the_request_is_not_opened_by_its_grant() {
        let (mut once, now) = (Once::default(), Instant::now());
        let get = toolcrab_clipboard::GET;
        let reveal = json!({ "entry": "marked", "reveal": true });
        let reads = toolcrab_core::setting::AgentPermission {
            clipboard_reads: true,
            ..NO_READS
        };
        let call = |once: &mut Once, permission, config| {
            agent_call(
                once,
                now,
                permission,
                get,
                reveal.clone(),
                config,
                &history(),
            )
        };
        assert!(call(&mut once, NO_READS, REVEAL_ON).is_err());
        let request = once.waiting(now).remove(0);
        assert_eq!(request.rules, [Rule::ClipboardReads]);
        once.allow(now, request.id);
        let error = call(&mut once, NO_READS, "").unwrap_err();
        assert_eq!(error.code, ErrorCode::ConfirmationNeeded, "asks anew");
        let request = once.waiting(now).remove(0);
        assert_eq!(
            request.rules,
            [
                Rule::ClipboardReads,
                Rule::Switch("agents.reveal_passwords")
            ]
        );
        assert_eq!(
            call(&mut once, reads, REVEAL_ON),
            Ok(None),
            "no grant needed, none used"
        );
    }

    #[test]
    fn a_call_to_a_feature_that_is_not_running_is_refused_without_a_request() {
        let (mut once, now) = (Once::default(), Instant::now());
        let get = toolcrab_clipboard::GET;
        let args = json!({ "entry": "plain" });
        let error = agent_call_running(false, &mut once, now, NO_READS, get, args, "", &history())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        assert!(!error.message.contains("Toolcrab asked the user"));
        assert!(once.waiting(now).is_empty());
    }
    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    /// `[section] key` of `settings` as words; `None` when absent.
    fn stored(settings: &Settings, section: &str, key: &str) -> Option<Vec<String>> {
        let list = settings.other.get(section)?.get(key)?.as_array()?;
        Some(
            list.iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect(),
        )
    }

    /// A config saved before the records: the lists of a real one.
    fn saved_before_the_records() -> Settings {
        let mut settings = Settings::default();
        settings.set_key(
            "island",
            "quick",
            words(&[
                "audio.output_mute",
                "audio.mic_mute",
                "awake.keep",
                "color.pick",
                "monitor.gpu",
                "monitor.memory",
            ]),
        );
        settings.set_key(
            "island",
            "sections",
            words(&["audio", "clipboard", "monitor", "color"]),
        );
        settings.set_key(
            "popover",
            "quick",
            words(&[
                "audio.output_mute",
                "awake.keep",
                "audio.mic_mute",
                "monitor.gpu",
                "monitor.memory",
                "clipboard.privacy",
            ]),
        );
        settings
    }

    #[test]
    fn a_list_saved_before_the_records_gets_the_new_buttons_once_at_their_rank() {
        let all = toolcrab_platform::Capabilities::ALL;
        let mut settings = saved_before_the_records();
        assert!(offer_new_defaults(&mut settings, &all));
        assert_eq!(
            stored(&settings, "popover", "quick").unwrap(),
            words(&[
                "launcher.window",
                "audio.output_mute",
                "awake.keep",
                "audio.mic_mute",
                "dictation.dictate",
                "read_aloud.read_selection",
                "read_aloud.read_clipboard",
                "monitor.gpu",
                "monitor.memory",
                "clipboard.privacy",
            ]),
            "before the first saved item ranked after it"
        );
        assert_eq!(
            stored(&settings, "island", "quick").unwrap(),
            words(&[
                "launcher.window",
                "audio.output_mute",
                "audio.mic_mute",
                "awake.keep",
                "dictation.dictate",
                "read_aloud.read_selection",
                "read_aloud.read_clipboard",
                "color.pick",
                "monitor.gpu",
                "monitor.memory",
            ])
        );
        assert_eq!(
            stored(&settings, "island", "sections").unwrap(),
            words(&[
                "audio",
                "clipboard",
                "monitor",
                "color",
                "dictation",
                "agent_hub"
            ])
        );
        assert_eq!(
            stored(&settings, "island", "sections_offered").unwrap(),
            words(&["clipboard", "audio", "dictation", "agent_hub"])
        );
        let mut offered = stored(&settings, "popover", "quick_offered").unwrap();
        let mut defaults = words(&crate::quick::defaults());
        offered.sort();
        defaults.sort();
        assert_eq!(offered, defaults);
        let once = settings.clone();
        assert!(!offer_new_defaults(&mut settings, &all), "the next load");
        assert_eq!(settings, once);
    }

    #[test]
    fn a_saved_quick_strip_gets_the_launcher_button_first_and_once() {
        let all = toolcrab_platform::Capabilities::ALL;
        for section in ["popover", "island"] {
            let mut settings = Settings::default();
            let saved = ["monitor.gpu", "awake.keep", "audio.output_mute"];
            settings.set_key(section, "quick", words(&saved));
            let offered = &crate::quick::defaults()[1..];
            settings.set_key(section, "quick_offered", words(offered));
            assert!(offer_new_defaults(&mut settings, &all));
            assert_eq!(
                stored(&settings, section, "quick").unwrap(),
                words(&[&["launcher.window"], &saved[..]].concat()),
                "{section}: the rest keeps its order"
            );
            settings.set_key(section, "quick", words(&saved));
            assert!(!offer_new_defaults(&mut settings, &all));
            assert_eq!(
                stored(&settings, section, "quick").unwrap(),
                words(&saved),
                "{section}: removed after the add stays removed"
            );
        }
    }

    #[test]
    fn clipboard_becoming_a_default_section_leaves_saved_lists_alone() {
        let all = toolcrab_platform::Capabilities::ALL;
        for saved in [&["audio", "dictation"][..], &["audio"], &[]] {
            let mut settings = Settings::default();
            settings.set_key("island", "sections", words(saved));
            settings.set_key(
                "island",
                "sections_offered",
                words(&["audio", "dictation", "agent_hub"]),
            );
            offer_new_defaults(&mut settings, &all);
            assert_eq!(
                stored(&settings, "island", "sections").unwrap(),
                words(saved),
                "{saved:?}"
            );
            let once = settings.clone();
            offer_new_defaults(&mut settings, &all);
            assert_eq!(settings, once, "{saved:?}: the next load");
        }
    }

    #[test]
    fn dictation_removed_after_the_add_stays_removed() {
        let all = toolcrab_platform::Capabilities::ALL;
        let mut settings = saved_before_the_records();
        offer_new_defaults(&mut settings, &all);
        settings.set_key("island", "sections", words(&["audio"]));
        settings.set_key("popover", "quick", Vec::<String>::new());
        let removed = settings.clone();
        for _ in 0..2 {
            assert!(!offer_new_defaults(&mut settings, &all));
            assert_eq!(settings, removed);
        }
    }

    #[test]
    fn a_saved_island_list_gets_the_agents_tab_once() {
        let all = toolcrab_platform::Capabilities::ALL;
        let mut settings = Settings::default();
        settings.set_key(
            "island",
            "sections",
            words(&["dictation", "clipboard", "audio"]),
        );
        settings.set_key(
            "island",
            "sections_offered",
            words(&["clipboard", "audio", "dictation"]),
        );
        assert!(offer_new_defaults(&mut settings, &all));
        assert_eq!(
            stored(&settings, "island", "sections").unwrap(),
            words(&["dictation", "clipboard", "audio", "agent_hub"]),
            "at its rank: no saved tab ranks after it"
        );
        assert_eq!(
            stored(&settings, "island", "sections_offered").unwrap(),
            words(&["clipboard", "audio", "dictation", "agent_hub"])
        );
        let once = settings.clone();
        assert!(!offer_new_defaults(&mut settings, &all), "the next load");
        assert_eq!(settings, once);
        settings.set_key("island", "sections", words(&["dictation", "audio"]));
        let removed = settings.clone();
        assert!(!offer_new_defaults(&mut settings, &all));
        assert_eq!(settings, removed, "removed after the add stays removed");
    }

    #[test]
    fn a_list_that_has_the_new_defaults_or_is_absent_is_left_as_it_is() {
        let all = toolcrab_platform::Capabilities::ALL;
        let mut settings = Settings::default();
        settings.set_key(
            "island",
            "sections",
            words(&["dictation", "agent_hub", "audio"]),
        );
        assert!(!offer_new_defaults(&mut settings, &all));
        assert_eq!(
            stored(&settings, "island", "sections").unwrap(),
            words(&["dictation", "agent_hub", "audio"]),
            "not duplicated"
        );
        assert_eq!(
            stored(&settings, "popover", "quick"),
            None,
            "absent stays absent"
        );
        assert_eq!(stored(&settings, "island", "quick"), None);
        let island = Settings::default()
            .section::<toolcrab_island::IslandSettings>("island")
            .unwrap();
        assert_eq!(
            toolcrab_island::shown_sections(
                island.sections.as_deref(),
                &crate::popover::section_ids()
            ),
            ["dictation", "agent_hub", "clipboard", "audio"],
            "the defaults, in the island's own order"
        );
        assert!(crate::quick::defaults().contains(&"dictation.dictate"));
    }

    #[test]
    fn a_default_of_a_feature_this_system_lacks_is_neither_added_nor_recorded() {
        use toolcrab_platform::{Capabilities, Support};
        let mut settings = Settings::default();
        let recorded: Vec<String> = crate::quick::defaults()
            .into_iter()
            .filter(|id| *id != "audio.output_mute")
            .map(String::from)
            .collect();
        settings.set_key("popover", "quick", words(&["x.unknown"]));
        settings.set_key("popover", "quick_offered", recorded.clone());
        let without = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
        assert!(!offer_new_defaults(&mut settings, &without));
        assert_eq!(
            stored(&settings, "popover", "quick").unwrap(),
            words(&["x.unknown"]),
            "an unknown id stays, nothing is added"
        );
        assert_eq!(
            stored(&settings, "popover", "quick_offered").unwrap(),
            recorded
        );
        assert!(
            offer_new_defaults(&mut settings, &Capabilities::ALL),
            "once it has it"
        );
        assert_eq!(
            stored(&settings, "popover", "quick").unwrap(),
            words(&["x.unknown", "audio.output_mute"]),
            "an unknown id has no rank: the end"
        );
    }

    const READ_SELECTION: &str = "read_aloud.read_selection";
    const READ_CLIPBOARD: &str = "read_aloud.read_clipboard";

    /// A `[popover]` as 0.2.2 saved it: a chosen list and the record of every default it had,
    /// dictation's button among them, before Read aloud's buttons existed.
    fn saved_by_0_2_2() -> Settings {
        let mut settings = Settings::default();
        settings.set_key(
            "popover",
            "quick",
            words(&[
                "awake.keep",
                "audio.output_mute",
                "dictation.dictate",
                "monitor.gpu",
                "clipboard.privacy",
            ]),
        );
        let recorded: Vec<String> = crate::quick::defaults()
            .into_iter()
            .filter(|id| ![READ_SELECTION, READ_CLIPBOARD].contains(id))
            .map(String::from)
            .collect();
        assert!(recorded.iter().any(|id| id == "dictation.dictate"));
        settings.set_key("popover", "quick_offered", recorded);
        settings
    }

    #[test]
    fn a_0_2_2_list_gets_both_read_buttons_once_and_a_removal_stays() {
        let all = toolcrab_platform::Capabilities::ALL;
        let mut settings = saved_by_0_2_2();
        assert!(offer_new_defaults(&mut settings, &all));
        assert_eq!(
            stored(&settings, "popover", "quick").unwrap(),
            words(&[
                "awake.keep",
                "audio.output_mute",
                "dictation.dictate",
                READ_SELECTION,
                READ_CLIPBOARD,
                "monitor.gpu",
                "clipboard.privacy",
            ]),
            "after dictation, before the first saved item ranked after them"
        );
        let record = stored(&settings, "popover", "quick_offered").unwrap();
        assert!(record.iter().any(|id| id == READ_SELECTION));
        assert!(record.iter().any(|id| id == READ_CLIPBOARD));
        let once = settings.clone();
        assert!(!offer_new_defaults(&mut settings, &all), "the next load");
        assert_eq!(settings, once);
        settings.set_key(
            "popover",
            "quick",
            words(&["awake.keep", "dictation.dictate", READ_CLIPBOARD]),
        );
        let removed = settings.clone();
        for restart in 0..3 {
            assert!(!offer_new_defaults(&mut settings, &all), "{restart}");
            assert_eq!(settings, removed, "removed by the user stays removed");
        }
    }

    #[test]
    fn without_the_model_gpu_the_read_buttons_are_neither_added_nor_recorded() {
        use toolcrab_platform::{Capabilities, Support};
        let without = Capabilities::ALL.with(Capability::ModelGpu, Support::Absent);
        let mut settings = saved_by_0_2_2();
        let before = settings.clone();
        offer_new_defaults(&mut settings, &without);
        assert_eq!(
            stored(&settings, "popover", "quick"),
            stored(&before, "popover", "quick")
        );
        let record = stored(&settings, "popover", "quick_offered").unwrap();
        for id in [READ_SELECTION, READ_CLIPBOARD] {
            assert!(!record.iter().any(|known| known == id), "{id}");
        }
        assert!(
            offer_new_defaults(&mut settings, &Capabilities::ALL),
            "once it has it"
        );
        let list = stored(&settings, "popover", "quick").unwrap();
        assert!(list.iter().any(|id| id == READ_SELECTION));
        assert!(list.iter().any(|id| id == READ_CLIPBOARD));
    }

    #[test]
    fn without_selection_copy_only_read_clipboard_is_added_and_selection_waits_for_it() {
        use toolcrab_platform::{Capabilities, Support};
        let without = Capabilities::ALL.with(Capability::SelectionCopy, Support::Absent);
        let mut settings = saved_by_0_2_2();
        assert!(offer_new_defaults(&mut settings, &without));
        let list = stored(&settings, "popover", "quick").unwrap();
        assert!(list.iter().any(|id| id == READ_CLIPBOARD));
        assert!(!list.iter().any(|id| id == READ_SELECTION));
        let record = stored(&settings, "popover", "quick_offered").unwrap();
        assert!(record.iter().any(|id| id == READ_CLIPBOARD), "offered");
        assert!(
            !record.iter().any(|id| id == READ_SELECTION),
            "only what was offered is recorded, so it is not lost for good"
        );
        let once = settings.clone();
        assert!(
            !offer_new_defaults(&mut settings, &without),
            "the next load"
        );
        assert_eq!(settings, once);
        assert!(offer_new_defaults(&mut settings, &Capabilities::ALL));
        assert_eq!(
            stored(&settings, "popover", "quick").unwrap(),
            words(&[
                "awake.keep",
                "audio.output_mute",
                "dictation.dictate",
                READ_SELECTION,
                READ_CLIPBOARD,
                "monitor.gpu",
                "clipboard.privacy",
            ]),
            "offered once the session can copy a selection, at its place"
        );
    }

    #[test]
    fn an_emptied_list_with_a_record_stays_empty() {
        let all = toolcrab_platform::Capabilities::ALL;
        let mut settings = saved_before_the_records();
        offer_new_defaults(&mut settings, &all);
        for (section, key) in [
            ("island", "sections"),
            ("island", "quick"),
            ("popover", "quick"),
        ] {
            settings.set_key(section, key, Vec::<String>::new());
        }
        assert!(!offer_new_defaults(&mut settings, &all));
        for (section, key) in [
            ("island", "sections"),
            ("island", "quick"),
            ("popover", "quick"),
        ] {
            assert_eq!(
                stored(&settings, section, key),
                Some(Vec::new()),
                "{section}.{key}"
            );
        }
    }
}
